//! The map a combat match runs on: which objects the rules send to, where the objective is and which variables follow it.
//! A stock map's come from this server's data, any other's from its map file, with as many of each as the file has.

use echo_server_map::{Breakable, Entries, LooseObject, ReflexOn, ServerMap, Shape as FileShape, StationKind, TrackKind};

use super::super::gear::{Barrier, barriers_of};
use super::super::msg;
use super::*;

/// The plain name of the variable that says whether an ability station is ready.
const ABILITY_VAR: u64 = 0x8fb7_fb27_ea21_4098;
/// How far the payload may stand from the start of its track.
const PAYLOAD_AT_START: f64 = 1.0;

pub struct Course {
    /// The stock map this one was made from, whose doors, lifts and pillars it has. 0: none.
    pub(super) made_from: u64,
    /// The hash of the level the players load, by which their games look its objects up.
    pub space: u64,
    pub barriers: Vec<Barrier>,
    /// Objects of `made_from` that this map lacks.
    gone: Vec<u16>,
    pub(super) match_handle: u16,
    pub(super) game_state: Option<u16>,
    pub(super) gear: Vec<u16>,
    /// From a map file, not one of the game's own maps.
    pub(super) of_file: bool,
    pub(super) capture: Option<Capture>,
    pub(super) payload: Option<(u16, Track)>,
    /// The payload's number in touch messages.
    pub(super) touch_entry: u8,
    pub(super) movers: Movers,
    /// Handle and both variables of each gear stand, by its SetBits index and by handle.
    pub(super) stands: Vec<(u16, u64, u64)>,
    /// Handle and variable of each ability station.
    pub(super) abilities: Vec<(u16, u64)>,
    pub(super) script: Script,
    pub(super) track_vars: Vec<(u16, u64, u64, u64)>,
}

/// Which of the level's moving objects the server sends.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Movers {
    None,
    /// All of the stock map's, as recorded.
    Stock,
    /// The payload alone, by its number among the level's moving objects.
    Payload(u8),
}

/// The game's maps have two or six.
const MOST_GEAR: usize = 64;

/// The objects of the `gear` list. Each time a player says that his is active, everybody is sent an event on all of them.
pub fn gear(map: &ServerMap) -> Vec<u16> {
    let all = map.target("gear");
    if all.len() > MOST_GEAR {
        tracing::warn!(map = %map.name, "more than {MOST_GEAR} objects in the list \"gear\": the rest is left out");
    }
    all.iter().copied().take(MOST_GEAR).collect()
}

impl Course {
    /// `components`: how many net components the level's IdsResponse has (the match script is the last, handles from 0x1b).
    pub fn stock(level: u64, components: usize) -> Option<Course> {
        if !LEVELS.contains(&level) {
            return None;
        }
        let (first_stand, stand_vars) = station_vars(level)?;
        let (ability, _) = ability_station(level)?;
        Some(Course {
            made_from: level,
            space: level,
            barriers: barriers_of(level.to_le_bytes()),
            gone: Vec::new(),
            match_handle: 0x1b + components.saturating_sub(1) as u16,
            game_state: game_state_handle(level),
            gear: gear_handles(level).to_vec(),
            of_file: false,
            capture: Capture::of(level),
            // The payload is the net component right after the track points.
            payload: Track::of(level).map(|track| (0x1b + track.points.len() as u16, track)),
            touch_entry: PAYLOAD_TOUCH,
            movers: Movers::Stock,
            stands: (first_stand..).zip(stand_vars).map(|(handle, &(a, b))| (handle, a, b)).collect(),
            abilities: (ability - 16..ability + 32).filter_map(|h| Some((h, ability_station_var(level, h)?))).collect(),
            script: Script::of(level),
            track_vars: track_vars(level),
        })
    }

    /// `nearest`: the stock map whose settings it gets. `is_stock`: whether the object with this handle is the one
    /// `nearest` has there. `key`: the session's name of one of the map's variables.
    pub fn of_file(map: &ServerMap, nearest: u64, is_stock: impl Fn(u16) -> bool, key: impl Fn(u64) -> u64) -> Result<Course, String> {
        if map.streams.is_empty() {
            return Err("the map has no table for shared variables, so no player would see the clock or the score: add \"Combat match\" from the Library".into());
        }
        let one = |target: &str| map.target(target).first().copied();
        let match_handle = one("match").ok_or("the map has no match rules: add \"Combat match\" from the Library")?;
        let places = &map.places;
        let capture = capture(map).map(|(_, point, _)| point);
        let payload = payload(map);
        if payload.is_none() && one("payload").is_some() && places.track.is_some() {
            return Err("the payload's track needs at least two points at different places".into());
        }
        if capture.is_none() && payload.is_none() {
            return Err("nothing decides this match: add a capture point, or a payload with its track, from the Library".into());
        }
        if places.capture.as_ref().is_some_and(|c| c.points_per_second != 1.0) || places.track.as_ref().is_some_and(|t| t.auto_mps != 0.15) {
            tracing::warn!(map = %map.name, "this server's combat rules don't read the file's points_per_second and auto_mps yet: the game's are used");
        }

        let objective = payload.as_ref().map(|p| p.0).or(capture.as_ref().map(|c| c.handle));
        let made_from = if objective.is_some_and(&is_stock) { nearest } else { 0 };
        let stock_ids = msg::ids_response(made_from, made_from, 0).filter(|_| made_from != 0).map(msg::ids_entries).unwrap_or_default();
        let gone = stock_ids.into_iter().map(|(_, handle)| handle).filter(|h| !is_stock(*h)).collect();
        let movers = movers(map, made_from, payload.as_ref().map(|p| &p.1));
        if payload.is_some() && movers == Movers::None {
            tracing::warn!(map = %map.name, "no moving object stands at the start of the payload's track: players won't see the payload move");
        }

        let vars = || map.streams.iter().flatten();
        let (stands, abilities) = stations(map, &key);

        let mut script = Script { reflexes: Vec::new(), barrier_vars: Vec::new(), set: Vec::new(), down: Vec::new() };
        let mut track_vars = Vec::new();
        for r in &map.events.reflexes {
            match r.on {
                ReflexOn::Event { symbol, module, handle: Some(handle), .. } => script.reflexes.push((symbol, module, handle, key(r.key), r.raw)),
                ReflexOn::Event { .. } => {}
                ReflexOn::TrackPoint(n) => {
                    let before = vars().find(|v| v.key == r.key).map_or(0, |v| v.raw);
                    track_vars.push((n, key(r.key), r.raw, before));
                }
            }
        }
        // The file has the track points that set an object's variable. Those that set one of the mode's come from the stock map.
        let of_mode = self::track_vars(made_from).into_iter().filter(|&(n, var, ..)| !track_vars.iter().any(|t| (t.0, t.1) == (n, var)));
        let of_mode: Vec<_> = of_mode.collect();
        track_vars.extend(of_mode);
        let mut barriers: Vec<Barrier> = Vec::new();
        let pillar = |handle: u16, level: usize| made_from == LEVEL_FISSION && level != 0 && FISSION_PILLAR_VARS.iter().any(|(h, _)| *h == handle);
        for (barrier, b) in breakables(map, pillar) {
            if let Some(var) = b.key.filter(|_| !barrier.pillar) {
                script.barrier_vars.push((barrier.handle, key(var), [b.up_raw as u32, b.down_raw as u32]));
            }
            barriers.push(barrier);
        }
        Ok(Course {
            made_from,
            space: map.level,
            barriers,
            gone,
            match_handle,
            game_state: one("game_state"),
            gear: gear(map),
            of_file: true,
            capture,
            payload,
            touch_entry: places.track.as_ref().map_or(PAYLOAD_TOUCH, |t| t.touch_entry),
            movers,
            stands,
            abilities,
            script,
            track_vars,
        })
    }

    /// Whether the map still has the object an event is for: the stock map's own doors may be gone.
    pub(super) fn has(&self, handle: u16) -> bool {
        !self.gone.contains(&handle)
    }

    pub(super) fn stand(&self, handle: u16) -> Option<(u64, u64)> {
        let at = self.stands.binary_search_by_key(&handle, |s| s.0).ok()?;
        Some((self.stands[at].1, self.stands[at].2))
    }
}

/// Handle and both variables of each gear stand, and handle and variable of each ability station. The stands have their
/// SetBits index in the order of their handles, as on the stock maps.
pub fn stations(map: &ServerMap, key: impl Fn(u64) -> u64) -> (Vec<(u16, u64, u64)>, Vec<(u16, u64)>) {
    let vars = map.streams.iter().flatten();
    let mut abilities: Vec<(u16, u64)> =
        vars.filter_map(|v| v.of.as_ref().filter(|of| of.var == ABILITY_VAR).map(|of| (of.handle, key(v.key)))).collect();
    let mut stands = Vec::new();
    for s in &map.places.stations {
        match (s.kind, map.target(&s.target).first().copied(), s.keys.as_slice()) {
            (StationKind::Gear, Some(h), &[a, b, ..]) => stands.push((h, key(a), key(b))),
            (StationKind::Ability, Some(h), &[a, ..]) if !abilities.iter().any(|(known, _)| *known == h) => abilities.push((h, key(a))),
            _ => {}
        }
    }
    stands.sort_unstable();
    (stands, abilities)
}

/// What can be broken, each with what the file says of it. `pillar`: whether the object with this handle, in this level of
/// the file, is one of Fission's.
pub fn breakables(map: &ServerMap, pillar: impl Fn(u16, usize) -> bool) -> Vec<(Barrier, &Breakable)> {
    let mut all: Vec<(Barrier, &Breakable)> = Vec::new();
    for b in &map.places.breakables {
        let Some(handle) = map.target(&b.target).first().copied() else { continue };
        if all.iter().any(|(other, _)| other.pool == u16::from(b.slot)) {
            tracing::warn!(map = %map.name, breakable = %b.id, "another breakable has the same slot: this one takes no damage");
            continue;
        }
        let level = b.level.as_ref().and_then(|id| map.levels.iter().position(|l| l.id == *id)).unwrap_or(0);
        let barrier = Barrier {
            space: map.levels[level].level.to_le_bytes(),
            pool: b.slot.into(),
            handle,
            max: b.health as f32,
            respawn: b.back_after_ms as f32 / 1000.0,
            pos: b.area.centre.map(|x| x as f32),
            rot: b.area.rotation.map(|x| x as f32),
            half: b.area.half.map(|x| x as f32),
            off_z: b.offset_z as f32,
            pillar: pillar(handle, level),
        };
        all.push((barrier, b));
    }
    all
}

/// The map's capture point: its handle, itself, and the seconds a team needs to take it.
pub fn capture(map: &ServerMap) -> Option<(u16, Capture, f32)> {
    let (&handle, c) = map.target("capture").first().zip(map.places.capture.as_ref())?;
    Some((handle, Capture::new(handle, c.shapes.iter().map(shape).collect()), c.convert_ms as f32 / 1000.0))
}

/// The map's payload: its handle and its track. None as well if the track leads nowhere.
pub(super) fn payload(map: &ServerMap) -> Option<(u16, Track)> {
    let (&handle, t) = map.target("payload").first().zip(map.places.track.as_ref())?;
    Some((handle, track(&t.points)?))
}

/// The payload's number among the moving objects of the map's first level.
pub fn payload_entry(map: &ServerMap) -> Option<u8> {
    match movers(map, 0, payload(map).as_ref().map(|p| &p.1)) {
        Movers::Payload(entry) => Some(entry),
        _ => None,
    }
}

fn shape(s: &FileShape) -> Shape {
    match s {
        FileShape::Sphere { centre, radius } => Shape::Sphere(centre.map(|x| x as f32), *radius as f32),
        FileShape::Box(b) => Shape::Box(b.centre.map(|x| x as f32), b.rotation.map(|x| x as f32), b.half.map(|x| x as f32)),
    }
}

/// A map file names no rotations of the track's points: there the payload faces the way it goes, always level. Where the
/// track goes up or down more than along, it keeps the way it faced.
fn level_turns(points: &[echo_server_map::TrackPoint]) -> Vec<[f32; 4]> {
    let mut yaw = None;
    let mut yaws: Vec<Option<f64>> = Vec::with_capacity(points.len());
    for pair in points.windows(2) {
        let [x, y, z] = [0, 1, 2].map(|k| pair[1].at[k] - pair[0].at[k]);
        if x * x + z * z > y * y {
            yaw = Some(x.atan2(z));
        }
        yaws.push(yaw);
    }
    yaws.push(yaw);
    let first = yaws.iter().flatten().next().copied().unwrap_or(0.0);
    yaws.into_iter().map(|yaw| (yaw.unwrap_or(first) / 2.0) as f32).map(|half| [0.0, half.sin(), 0.0, half.cos()]).collect()
}

/// None: it leads nowhere.
fn track(points: &[echo_server_map::TrackPoint]) -> Option<Track> {
    let at = |kind| points.iter().filter(move |p| p.kind == Some(kind)).map(|p| p.m as f32);
    let end = points.last().filter(|p| points.len() > 1 && p.m > 0.0)?.m as f32;
    Some(Track {
        points: points.iter().map(|p| (p.n, p.m as f32, p.at.map(|x| x as f32))).collect(),
        turns: level_turns(points),
        checkpoints: at(TrackKind::Checkpoint).chain([end]).collect(),
        autodrive: at(TrackKind::Stop).collect(),
    })
}

/// The recorded set names objects by their number in the level, so it only fits while none was added or taken out.
fn movers(map: &ServerMap, made_from: u64, track: Option<&Track>) -> Movers {
    let recorded = match made_from {
        LEVEL_DYSON | LEVEL_COMBUSTION => 3,
        LEVEL_GAUSS | LEVEL_FISSION => 4,
        _ => 0,
    };
    let loose: Vec<&LooseObject> = map.loose.iter().filter(|l| map.levels.first().is_some_and(|main| main.id == l.object.level)).collect();
    if recorded > 0 && loose.len() == recorded {
        return Movers::Stock;
    }
    let Some(start) = track.and_then(|t| t.points.first()).map(|p| p.2.map(f64::from)) else { return Movers::None };
    let from_start = |l: &LooseObject| l.places.first().map_or(f64::MAX, |(at, _)| (0..3).map(|k| (at[k] - start[k]).powi(2)).sum::<f64>().sqrt());
    let closest = loose.into_iter().min_by(|a, b| from_start(a).total_cmp(&from_start(b)));
    closest.filter(|l| from_start(l) <= PAYLOAD_AT_START).map_or(Movers::None, |l| Movers::Payload(l.object.entry))
}

/// The stock map that shares the most objects with `map`; the first of `levels` if none does.
pub fn nearest(map: &ServerMap, levels: &[u64], is_stock: impl Fn(u64, u16, u64) -> bool) -> u64 {
    let listed = map.levels.iter().filter_map(|l| if let Entries::Listed(list) = &l.entries { Some(list) } else { None });
    let objects: Vec<(u64, u16)> = listed.flatten().flat_map(|e| e.handles.iter().map(|h| (e.name, *h))).collect();
    let shared = |level: u64| objects.iter().filter(|(name, handle)| is_stock(level, *handle, *name)).count();
    // Of equals, `max_by_key` takes the last.
    levels.iter().copied().rev().max_by_key(|level| shared(*level)).unwrap_or_default()
}
