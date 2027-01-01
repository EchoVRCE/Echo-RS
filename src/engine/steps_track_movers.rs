//! Loose objects that follow a track of points at the speed a script gives them. (See `scripts` for how these files work.)
//!
//! Only the server moves them; players' games see it in the states of loose objects. The payload has a track of its own
//! (`steps_payload`).

use std::collections::HashMap;

use echo_script::{Act, Call, HostStep};
use echo_server_map::{Field, SetValue, Values};

use super::steps_objects::objects::{self, Place, V3};
use super::steps_objects::own_if_unset;
use super::*;

const MOST_MOVERS: usize = 36;
/// m/s, either way.
const FASTEST: f32 = 1000.0;
/// They don't move for the rest of a frame that took longer, in seconds.
const LONGEST_FRAME: f32 = 0.25;
/// Metres that count as none.
const NOTHING: f32 = 4.8e-7;

/// What a point is, a bit for each.
const END: i32 = 16;
const CHECKPOINT: i32 = 32;
const MAJOR_CHECKPOINT: i32 = 64;

#[derive(Default)]
pub struct State {
    points: Vec<Point>,
    movers: Vec<Mover>,
    last: Option<Instant>,
}

struct Point {
    object: u64,
    next: Option<usize>,
    previous: Option<usize>,
    flags: i32,
    /// Where it stood when the match began: lengths go by that.
    at: V3,
}

struct Mover {
    object: u64,
    part: u64,
    speed: f32,
    from: usize,
    to: usize,
    /// Metres from the one and to the other.
    gone: f32,
    left: f32,
}

impl State {
    pub fn of_file(values: &Values) -> State {
        let mut rows: Vec<(u64, u64)> = values
            .parts(Field::TrackNext)
            .filter_map(|(object, _, next)| if let SetValue::Symbol(next) = next { Some((object, *next)) } else { None })
            .collect();
        rows.sort_unstable();
        rows.dedup_by_key(|row| row.0);
        let number: HashMap<u64, usize> = rows.iter().enumerate().map(|(k, row)| (row.0, k)).collect();
        let flags = |object| match values.one(object, None, Field::TrackFlags) {
            Some(SetValue::Int(flags)) => *flags,
            _ => 0,
        };
        let point = |&(object, next): &(u64, u64)| Point { object, next: number.get(&next).copied(), previous: None, flags: flags(object), at: [0.0; 3] };
        let mut points: Vec<Point> = rows.iter().map(point).collect();
        for k in 0..points.len() {
            if let Some(next) = points[k].next {
                points[next].previous.get_or_insert(k);
            }
        }
        let mover = |(object, part, start): (u64, u64, &SetValue)| {
            let SetValue::Symbol(start) = start else { return None };
            let from = *number.get(start)?;
            Some(Mover { object, part, speed: 0.0, from, to: points[from].next.unwrap_or(from), gone: 0.0, left: 0.0 })
        };
        let mut movers: Vec<Mover> = values.parts(Field::TrackStart).filter_map(mover).collect();
        movers.sort_unstable_by_key(|m| (m.object, m.part));
        if movers.len() > MOST_MOVERS {
            warn!("more than {MOST_MOVERS} objects follow a track in this map: the rest stands still");
            movers.truncate(MOST_MOVERS);
        }
        State { points, movers, last: None }
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![HostStep::act("R15NetTrackMoverSetSpeedNode", &["actor", "component", "arg1"], set_speed)]
}

fn set_speed(s: &mut Session, c: &Call) -> Act {
    let (object, part, speed) = (own_if_unset(c, 0), steps_values::part(c, 1), c.real(2));
    let mover = s.scripts.state.track_movers.movers.iter_mut().find(|m| m.object == object && part.is_none_or(|part| part == m.part));
    if let Some(mover) = mover.filter(|_| speed.is_finite()) {
        mover.speed = speed.clamp(-FASTEST, FASTEST);
    }
    Act::Done
}

/// Whether `before` has nothing to do.
pub fn settled(s: &Session) -> bool {
    s.scripts.state.track_movers.movers.is_empty()
}

pub fn before(s: &mut Session) {
    if settled(s) || s.scripts.silent {
        return;
    }
    let now = s.scripts.frame_time();
    let mut state = std::mem::take(&mut s.scripts.state.track_movers);
    if state.last.is_none() {
        for point in &mut state.points {
            point.at = s.scripts.state.objects.place(point.object).at;
        }
        for mover in &mut state.movers {
            mover.left = apart(&state.points, mover.from, mover.to);
            // At once, not only when the match is on, and a switched off one too.
            stand(s, &state.points, mover, 0.0);
        }
    }
    let passed = state.last.replace(now).map_or(0.0, |last| now.saturating_duration_since(last).as_secs_f32()).min(LONGEST_FRAME);
    if s.script_match.plays.as_ref().is_none_or(|plays| plays.holds(s.scripts.vars.values())) {
        for mover in &mut state.movers {
            run(s, &state.points, mover, passed);
        }
    }
    s.scripts.state.track_movers = state;
}

fn apart(points: &[Point], a: usize, b: usize) -> f32 {
    let way = objects::sub(points[b].at, points[a].at);
    objects::dot(way, way).sqrt()
}

/// One that a player has in his hand stays with him.
fn is_ours(s: &Session, object: u64) -> bool {
    !s.is_disc(object) && matches!(s.flying_owner(object), Some((u32::MAX, _)))
}

fn run(s: &mut Session, points: &[Point], mover: &mut Mover, passed: f32) {
    if !is_ours(s, mover.object) || s.scripts.state.objects.is_switched_off(mover.object) {
        return;
    }
    let had = (mover.from, mover.gone);
    mover.advance(points, mover.speed * passed);
    stand(s, points, mover, if had == (mover.from, mover.gone) { 0.0 } else { mover.speed });
}

/// Puts it where it is on its way.
fn stand(s: &mut Session, points: &[Point], mover: &Mover, speed: f32) {
    let object = mover.object;
    if !is_ours(s, object) {
        return;
    }
    let state = &mut s.scripts.state.objects;
    let [from, to] = [mover.from, mover.to].map(|k| state.place(points[k].object));
    let share = if mover.gone + mover.left > NOTHING { mover.gone / (mover.gone + mover.left) } else { 0.0 };
    let place = between(&from, &to, share);
    let speed = objects::unit(objects::sub(to.at, from.at)).map_or([0.0; 3], |way| way.map(|x| x * speed));
    if s.put_object(object, false, |p| (p.at, p.turn) = (place.at, place.turn)).is_some() {
        s.flying_carry(object, place.at, place.turn, speed);
    }
}

fn between(from: &Place, to: &Place, share: f32) -> Place {
    let turn = objects::between(from.turn, to.turn);
    let radians = objects::dot(turn, turn).sqrt() * share;
    Place {
        at: std::array::from_fn(|k| from.at[k] + (to.at[k] - from.at[k]) * share),
        turn: objects::step_towards(from.turn, to.turn, radians),
        ..Place::default()
    }
}

impl Mover {
    /// So many metres on, backwards if negative. As in the game a checkpoint and the end take what is left of this
    /// frame's way.
    fn advance(&mut self, points: &[Point], way: f32) {
        let (forward, mut way) = (way >= 0.0, way.abs());
        // No more pieces than the track has: points may stand on one another.
        for _ in 0..=points.len() {
            if way <= NOTHING {
                return;
            }
            let (left, reached) = if forward { (self.left, self.to) } else { (self.gone, self.from) };
            if way < left {
                let on = if forward { way } else { -way };
                self.gone += on;
                self.left -= on;
                return;
            }
            way -= left;
            let point = &points[reached];
            let further = if forward { point.next } else { point.previous }.unwrap_or(reached);
            let length = apart(points, reached, further);
            (self.from, self.to, self.gone, self.left) = if forward { (reached, further, 0.0, length) } else { (further, reached, length, 0.0) };
            let stops = CHECKPOINT | MAJOR_CHECKPOINT | if forward { END } else { 0 };
            if further == reached || point.flags & stops != 0 {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_damage::tests::own_map_with;
    use super::super::steps_players::tests::run as step;
    use super::super::steps_values::tests::row;
    use super::*;

    const CART: u64 = 0x6d02_51b7_e94c_38fa;
    const POINTS: [u64; 3] = [0x11d4_7a30_05be_9c61, 0x22c9_0e5f_7a13_b847, 0x33a8_64d1_f290_5bce];
    const PLACES: [V3; 3] = [[0.0, 5.0, 0.0], [10.0, 5.0, 0.0], [10.0, 5.0, 6.0]];

    fn track(name: &str) -> Session {
        let mut rows = vec![row(CART, "R15NetTrackMover", "mover", json!({"starttrackpoint": {"s": format!("{:016x}", POINTS[0])}}))];
        for (k, point) in POINTS.into_iter().enumerate() {
            let next = POINTS.get(k + 1).copied().unwrap_or(u64::MAX);
            let flags = if k == 2 { END } else { 0 };
            rows.push(row(point, "R15TrackPoint", "point", json!({"nexttrack": {"s": format!("{next:016x}")}, "flags": {"i": flags}})));
        }
        let mut s = own_map_with(name, |file| {
            file["objects"]["loose"][0]["target"] = format!("actor/{CART:016x}").into();
            file["scripts"]["values"] = rows.into();
        })
        .0;
        for (point, at) in POINTS.into_iter().zip(PLACES) {
            s.put_object(point, false, |p| p.at = at);
        }
        s.scripts.clock = Some(Instant::now());
        before(&mut s);
        s
    }

    fn play(s: &mut Session) {
        s.scripts.vars.put(msg::VAR_GAME_STATE, msg::ST_PLAYING, u64::MAX);
        assert!(s.script_match.plays.as_ref().is_some_and(|plays| plays.holds(s.scripts.vars.values())));
    }

    fn set_to(s: &mut Session, speed: f32) {
        step(s, "R15NetTrackMoverSetSpeedNode", &format!(r#"{{"actor": {{"s": "{CART:016x}"}}, "arg1": {{"r": {speed:?}}}}}"#));
    }

    /// Where it is after so many tenths of a second, as players are told.
    fn after(s: &mut Session, tenths: u32) -> V3 {
        for _ in 0..tenths {
            s.scripts.clock = s.scripts.clock.map(|t| t + Duration::from_millis(100));
            before(s);
        }
        s.flying_body(CART).unwrap().p
    }

    fn is_at(at: V3, wanted: V3) {
        assert!(at.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.02), "{at:?} instead of {wanted:?}");
    }

    /// Guards the whole way of one: it waits at its start point, goes round the corner, stops at the end and comes back.
    #[test]
    fn an_object_follows_its_track_both_ways() {
        let mut s = track("mpl_track_mover");
        play(&mut s);
        is_at(after(&mut s, 5), PLACES[0]);
        set_to(&mut s, 4.0);
        is_at(after(&mut s, 10), [4.0, 5.0, 0.0]);
        is_at(s.flying_body(CART).unwrap().v, [4.0, 0.0, 0.0]);
        is_at(after(&mut s, 20), [10.0, 5.0, 2.0]);
        is_at(after(&mut s, 30), PLACES[2]);
        assert_eq!(s.flying_body(CART).unwrap().v, [0.0; 3]);
        set_to(&mut s, -4.0);
        is_at(after(&mut s, 20), [8.0, 5.0, 0.0]);
        is_at(s.scripts.state.objects.place(CART).at, [8.0, 5.0, 0.0]);
        is_at(after(&mut s, 30), PLACES[0]);
    }

    /// A switched off one stands still, and so does every one while the match isn't on: at its start point from the
    /// first frame.
    #[test]
    fn it_stands_while_it_is_off() {
        let mut s = track("mpl_track_mover_off");
        let home = s.flying_body(CART).unwrap().p;
        is_at(home, PLACES[0]);
        set_to(&mut s, 4.0);
        is_at(after(&mut s, 10), home);
        play(&mut s);
        s.scripts.state.objects.switch(CART, objects::off::OBJECT, false);
        is_at(after(&mut s, 10), home);
        s.scripts.state.objects.switch(CART, objects::off::OBJECT, true);
        is_at(after(&mut s, 10), [4.0, 5.0, 0.0]);
    }
}
