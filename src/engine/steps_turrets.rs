//! Turrets that stand in a map, and the steps that set them. (See `scripts` for how these files work.)
//!
//! Every player's game runs each turret itself: it aims, turns and shows the shots, and no message is about that. The server
//! runs them too, for the damage: once for each shot, whatever the games report (`Gear::is_turret_report`).

use echo_script::{Act, Call, Event, HostStep, symbol};
use echo_server_map::{Field, SetValue, Values};

use super::steps_objects::objects::{self, V3};
use super::steps_objects::{own_if_unset, slot_in};
use super::*;
use crate::engine::gear::{Shot as Meets, TurretBody};

const MOST_TURRETS: usize = 64;
const MOST_SHOTS: usize = 512;
/// What a bullet does whose object the file says nothing of: as most of the game's.
const BULLET_FLIES: f32 = 125.0;
const BULLET_LASTS: f32 = 2.0;
/// Scripts may set no more, in metres, seconds and the like.
const MOST: f32 = 10_000.0;
/// A turret does nothing for the rest of a frame that took longer, in seconds.
const LONGEST_FRAME: f32 = 0.25;
const SET: &[&str] = &["actor", "component", "arg1"];
const FOUND: u64 = symbol("delegate_TargetAcquired");
const LOST: u64 = symbol("delegate_TargetLost");
const FIRED: u64 = symbol("delegate_BulletFired");

#[derive(Default)]
pub struct State {
    turrets: Vec<Turret>,
    shots: Vec<Shot>,
    last: Option<Instant>,
}

struct Turret {
    body: TurretBody,
    part: u64,
    range: f32,
    /// Seconds between two shots.
    every: f32,
    damage: f32,
    /// As in the game, 0 until a script sets it, whatever the file says.
    speed: f32,
    flies: f32,
    lasts: f32,
    waited: f32,
    target: Option<SocketAddr>,
}

struct Shot {
    of: TurretBody,
    at: V3,
    dir: V3,
    speed: f32,
    damage: f32,
    /// Metres and seconds it has left.
    flies: f32,
    lasts: f32,
}

impl State {
    /// `breakable`: the handle of an object that has health.
    pub fn of_file(values: &Values, breakable: impl Fn(u64) -> Option<u16>) -> State {
        let real = |object, part, field| match values.one(object, part, field) {
            Some(SetValue::Real(x)) if x.is_finite() => Some(x.clamp(0.0, MOST)),
            _ => None,
        };
        let turret = |object, part| {
            let bullet = match values.one(object, Some(part), Field::TurretBullet) {
                Some(SetValue::Symbol(bullet)) => *bullet,
                _ => Event::NOBODY,
            };
            Some(Turret {
                body: TurretBody { object, breakable: breakable(object) },
                part,
                range: real(object, Some(part), Field::TurretRange)?,
                every: real(object, Some(part), Field::TurretRate)?,
                damage: real(object, Some(part), Field::TurretDamage)?,
                speed: 0.0,
                flies: real(bullet, None, Field::BulletFlies).unwrap_or(BULLET_FLIES),
                lasts: real(bullet, None, Field::BulletLasts).unwrap_or(BULLET_LASTS),
                waited: 0.0,
                target: None,
            })
        };
        let mut turrets: Vec<Turret> = values.parts(Field::TurretRange).filter_map(|(object, part, _)| turret(object, part)).collect();
        turrets.sort_by_key(|t| (t.body.object, t.part));
        if turrets.len() > MOST_TURRETS {
            warn!("more than {MOST_TURRETS} turrets in this map: the rest is left out");
            turrets.truncate(MOST_TURRETS);
        }
        let shots = Vec::with_capacity(if turrets.is_empty() { 0 } else { MOST_SHOTS });
        State { turrets, shots, last: None }
    }

    pub fn any(&self) -> bool {
        !self.turrets.is_empty()
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::act("R15NetAutoTargetSetBulletDamageNode", SET, |s, c| set(s, c, |t, x| t.damage = x)),
        HostStep::act("R15NetAutoTargetSetBulletSpeedNode", SET, |s, c| set(s, c, |t, x| t.speed = x)),
        HostStep::act("R15NetAutoTargetSetFireRateNode", SET, |s, c| set(s, c, |t, x| t.every = x)),
        HostStep::act("R15NetAutoTargetSetMaxTargetDistanceNode", SET, |s, c| set(s, c, |t, x| t.range = x)),
    ]
}

fn set(s: &mut Session, c: &Call, change: impl Fn(&mut Turret, f32)) -> Act {
    let (object, part, x) = (own_if_unset(c, 0), steps_values::part(c, 1), c.real(2));
    let turret = s.scripts.state.turrets.turrets.iter_mut().find(|t| t.body.object == object && part.is_none_or(|part| part == t.part));
    if let Some(turret) = turret.filter(|_| x.is_finite()) {
        change(turret, x.clamp(0.0, MOST));
    }
    Act::Done
}

/// Whether `before` has nothing to do.
pub fn settled(s: &Session) -> bool {
    !s.scripts.state.turrets.any()
}

pub fn before(s: &mut Session) {
    if settled(s) || s.scripts.silent {
        return;
    }
    let now = s.scripts.frame_time();
    let mut state = std::mem::take(&mut s.scripts.state.turrets);
    let passed = state.last.replace(now).map_or(0.0, |last| now.saturating_duration_since(last).as_secs_f32()).min(LONGEST_FRAME);
    s.gear.map_turrets.clear();
    for turret in &state.turrets {
        let at = s.scripts.state.objects.place(turret.body.object).at;
        s.gear.map_turrets.push(at);
    }
    let mut k = 0;
    while let Some(shot) = state.shots.get_mut(k) {
        if fly(s, shot, passed) {
            k += 1;
        } else {
            state.shots.swap_remove(k);
        }
    }
    for turret in &mut state.turrets {
        if let Some(shot) = run(s, turret, passed)
            && state.shots.len() < MOST_SHOTS
        {
            state.shots.push(shot);
        }
    }
    s.scripts.state.turrets = state;
}

/// Whether the shot is still on its way after this frame.
fn fly(s: &mut Session, shot: &mut Shot, passed: f32) -> bool {
    let time = passed.min(shot.lasts);
    let far = (shot.speed * time).min(shot.flies);
    let way = shot.dir.map(|x| x * far);
    match s.gear.turret_shot(shot.of, shot.at, way) {
        Meets::Flies => {
            shot.at = objects::add(shot.at, way);
            shot.flies -= far;
            shot.lasts -= time;
            shot.flies > 0.0 && shot.lasts > 0.0
        }
        Meets::Ends => false,
        Meets::Hits(who) => {
            for message in s.gear.turret_hurts(who, shot.damage, shot.dir) {
                s.send_gear(who, message);
            }
            false
        }
    }
}

/// A turret aims, and shoots if it is time.
fn run(s: &mut Session, t: &mut Turret, passed: f32) -> Option<Shot> {
    let objects = &mut s.scripts.state.objects;
    let object = t.body.object;
    if objects.is_switched_off(object) || !objects.objects.part_is_on(object, t.part) {
        return None;
    }
    let from = objects.place(object).at;
    let had = t.target;
    t.target = s.gear.turret_target(t.body, from, t.range, had);
    if had != t.target {
        for event in [had.map(|_| LOST), t.target.map(|_| FOUND)].into_iter().flatten() {
            tell(s, t, event);
        }
    }
    let who = t.target?;
    t.waited += passed;
    if t.waited < t.every {
        return None;
    }
    t.waited = 0.0;
    let slot = slot_in(s.actor_of(s.gear.slot_of(&who)));
    let speed = slot.and_then(|slot| s.scripts.state.objects.objects.get(slot)).map_or([0.0; 3], |player| player.speed);
    let dir = s.gear.turret_dir(from, &who, speed)?;
    tell(s, t, FIRED);
    Some(Shot { of: t.body, at: from, dir, speed: t.speed, damage: t.damage, flies: t.flies, lasts: t.lasts })
}

fn tell(s: &mut Session, t: &Turret, event: u64) {
    s.tell_scripts(Event { module: if t.part == 0 { Event::NOBODY } else { t.part }, ..Event::about(event, t.body.object) });
}

#[cfg(test)]
mod tests {
    use echo_server_map::{Body, BodyObject, Collision, MapObject};
    use serde_json::json;

    use super::super::steps_damage::tests::own_map_with;
    use super::super::steps_players::tests::run as step;
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;
    use crate::engine::gear::BULLET_COLLISION;
    use crate::engine::walls::doors::MapWalls;

    const OBJECT: u64 = 0x4b1d_77aa_93c0_5e21;
    const BULLET: u64 = 0x2f60_18d4_c7be_a935;

    fn turret(name: &str) -> Session {
        let fields = json!({"maxtargetdistance": {"r": 20.0}, "firerate": {"r": 0.5}, "damage": {"r": 3.0}, "bulletinstance": {"s": format!("{BULLET:016x}")}});
        let mut s = match_with_values(name, json!([
            row(OBJECT, "R15NetAutoTarget", "turret", fields),
            row(BULLET, "R14NetBullet", "bullet", json!({"distance": {"r": 60.0}, "lifetime": {"r": 1.0}})),
            row(OBJECT, "R15Team", "side", json!({"teammembership": {"i": 1}})),
        ]));
        s.scripts.clock = Some(Instant::now());
        before(&mut s);
        s
    }

    fn set_to(s: &mut Session, what: &str, x: f32) {
        step(s, &format!("R15NetAutoTargetSet{what}Node"), &format!(r#"{{"actor": {{"s": "{OBJECT:016x}"}}, "arg1": {{"r": {x:?}}}}}"#));
    }

    fn put(s: &mut Session, at: [V3; 2]) {
        for (slot, at) in at.into_iter().enumerate() {
            let who = s.slot_addr[slot].unwrap();
            s.gear.put_body(who, at);
        }
    }

    /// Runs the turret for so many seconds: the shots it fires, and how often each player was hit.
    fn after(s: &mut Session, seconds: u32) -> (usize, [f32; 2]) {
        let life = |s: &Session| [0, 1].map(|slot| s.gear.script_life(&s.slot_addr[slot].unwrap())).map(|l| l.health + l.shield);
        let (had, began) = (life(s), s.scripts.clock.unwrap_or_else(Instant::now));
        s.scripts.heard.clear();
        for frame in 1..=seconds * 128 {
            s.scripts.clock = Some(began + Duration::from_secs(1) * frame / 128);
            before(s);
        }
        let now = life(s);
        (s.scripts.heard.iter().filter(|e| e.name == FIRED && e.object == OBJECT).count(), [0, 1].map(|k| ((had[k] - now[k]) / 3.0).round()))
    }

    /// A plate of 2 x 2 m across the way at `x` centimetres.
    fn plate(x: i16, of: Option<u64>) -> Body {
        let object = of.map(|actor| BodyObject { target: "own".into(), object: MapObject { actor, level: 0, handle: None }, on: true });
        Body { vertices: vec![[x, -100, -100], [x, 100, -100], [x, 100, 100], [x, -100, 100]], triangles: vec![[0, 1, 2], [0, 2, 3]], objects_pass: false, object }
    }

    #[test]
    fn it_hits_who_is_in_range_and_in_sight() {
        let mut s = turret("mpl_turret_range");
        put(&mut s, [[30.0, 0.3, 0.0], [10.0, 0.3, 0.0]]);
        assert_eq!(after(&mut s, 2), (4, [0.0, 0.0]), "a turret whose bullets no script has given a speed");
        set_to(&mut s, "BulletSpeed", 70.0);
        let (fired, hits) = after(&mut s, 2);
        assert_eq!((fired, hits[0]), (4, 0.0), "one player is out of range");
        assert!((3.0..=4.0).contains(&hits[1]), "{hits:?}");

        let wall = |body| Some(Box::new(MapWalls::new(&Collision { bodies: vec![body], triangles: 2, grid_entries: 0 })));
        s.gear.map_walls = wall(plate(500, None));
        assert_eq!(after(&mut s, 2), (0, [0.0, 0.0]), "behind a wall");
        s.gear.map_walls = wall(plate(20, Some(OBJECT)));
        assert_eq!(after(&mut s, 2).0, 4, "its own walls aren't in its way");
    }

    /// The object is of one side, but as in the game the turret shoots at both, the nearer first, until he is dead.
    #[test]
    fn it_shoots_at_both_sides_until_they_are_dead() {
        let mut s = turret("mpl_turret_side");
        set_to(&mut s, "BulletSpeed", 70.0);
        put(&mut s, [[5.0, 0.3, 0.0], [0.0, 0.3, 10.0]]);
        let (_, hits) = after(&mut s, 2);
        assert!(hits[0] >= 3.0 && hits[1] == 0.0, "{hits:?}");
        assert!(s.scripts.heard.iter().any(|e| e.name == FIRED && e.module == symbol("turret")));
        set_to(&mut s, "BulletDamage", 1000.0);
        let (_, hits) = after(&mut s, 2);
        assert!(hits.iter().all(|h| *h > 0.0), "{hits:?}");
        assert!([0, 1].iter().all(|k| s.gear.script_life(&s.slot_addr[*k].unwrap()).dead));
        let fired = after(&mut s, 1).0;
        assert_eq!(fired, 0, "nobody left");
    }

    #[test]
    fn scripts_change_what_it_does() {
        let mut s = turret("mpl_turret_steps");
        put(&mut s, [[90.0, 0.3, 0.0], [10.0, 0.3, 0.0]]);
        assert_eq!(after(&mut s, 3).0, 6);
        set_to(&mut s, "FireRate", 0.1);
        assert!((27..=30).contains(&after(&mut s, 3).0));
        set_to(&mut s, "BulletSpeed", 70.0);
        set_to(&mut s, "FireRate", 0.5);
        set_to(&mut s, "BulletDamage", 6.0);
        let (fired, hits) = after(&mut s, 2);
        assert!(fired == 4 && hits[1] >= 6.0, "twice the damage: {hits:?}");
        set_to(&mut s, "MaxTargetDistance", 5.0);
        after(&mut s, 1);
        assert_eq!(after(&mut s, 2), (0, [0.0, 0.0]));
        s.scripts.state.objects.switch(OBJECT, objects::off::OBJECT, false);
        set_to(&mut s, "MaxTargetDistance", 20.0);
        assert_eq!(after(&mut s, 2).0, 0, "switched off");
    }

    /// A turret has no health of its own: its object is a breakable of the map. Its own box lets its shots out, and as in
    /// the game a broken one shoots on until a script switches it off.
    #[test]
    fn one_with_health_is_shot_and_stopped_by_a_script() {
        let mut s = own_map_with("mpl_turret_health", |_| ()).0;
        let map = s.map.clone().unwrap();
        let handle = map.map().target("wall")[0];
        let object = map.object_at(handle).unwrap();
        let fields = json!({"maxtargetdistance": {"r": 20.0}, "firerate": {"r": 0.5}, "damage": {"r": 3.0}});
        let rows = json!([row(object, "R15NetAutoTarget", "turret", fields)]);
        s = own_map_with("mpl_turret_health", |file| file["scripts"]["values"] = rows).0;
        s.tell_gear_who_plays();
        step(&mut s, "R15NetAutoTargetSetBulletSpeedNode", &format!(r#"{{"actor": {{"s": "{object:016x}"}}, "arg1": {{"r": 70.0}}}}"#));
        put(&mut s, [[90.0, 0.3, 0.0], [10.0, 0.3, 0.0]]);
        assert!(after(&mut s, 2).1[1] >= 3.0, "through its own box");

        let mut shot = vec![0; 64];
        shot[32] = 105;
        shot[36] = 1;
        shot[40..44].copy_from_slice(&map.map().level.to_le_bytes()[..4]);
        shot[44..48].copy_from_slice(&30f32.to_le_bytes());
        shot[48] = 6;
        let shooter = s.slot_addr[1].unwrap();
        for _ in 0..20 {
            s.gear.on_message(shooter, BULLET_COLLISION, &shot, Instant::now());
        }
        assert_eq!(s.gear.barrier_life(handle).unwrap().0, 0.0);
        s.scripts.heard.clear();
        s.fixtures_frame();
        assert!(s.scripts.heard.iter().any(|e| e.name == symbol("delegate_OnDeath") && e.object == object));
        assert!(after(&mut s, 2).1[1] >= 3.0, "broken, and no script has stopped it");
        s.scripts.state.objects.switch(object, objects::off::OBJECT, false);
        after(&mut s, 1);
        assert_eq!(after(&mut s, 2).1, [0.0, 0.0]);
    }

    /// Every game reports the same shot: only the server's own count hurts. Without turrets in the map nothing changes.
    #[test]
    fn what_games_report_of_it_counts_no_more() {
        let reported = |s: &mut Session, dir: V3| {
            put(s, [[5.0, 0.3, 0.0], [10.0, 0.3, 0.0]]);
            let (from, hit) = (s.slot_addr[0].unwrap(), s.slot_addr[1].unwrap());
            let mut d = vec![0xff; 64];
            d[20..32].fill(0);
            for (k, x) in dir.into_iter().enumerate() {
                d[8 + 4 * k..12 + 4 * k].copy_from_slice(&x.to_le_bytes());
            }
            d[20..24].copy_from_slice(&10.0f32.to_le_bytes());
            let id = s.gear.net_id(&hit);
            d[32..40].copy_from_slice(&id);
            d[40..44].copy_from_slice(&[0x8e, 0xc2, 0x1d, 0x00]);
            d[44..48].copy_from_slice(&3.0f32.to_le_bytes());
            d[48..56].fill(0);
            s.gear.on_message(from, BULLET_COLLISION, &d, Instant::now()).len()
        };
        let mut s = turret("mpl_turret_reports");
        before(&mut s);
        assert_eq!(reported(&mut s, [1.0, 0.0, 0.0]), 0);
        assert!(reported(&mut s, [0.0, 0.0, 1.0]) > 0, "a shot from elsewhere");
        let mut s = match_with_values("mpl_no_turret_reports", json!([row(OBJECT, "R15Team", "side", json!({"teammembership": {"i": 1}}))]));
        before(&mut s);
        assert!(reported(&mut s, [1.0, 0.0, 0.0]) > 0);
    }
}
