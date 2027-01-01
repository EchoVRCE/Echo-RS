//! Objects that go along a straight way by themselves while a script has one
//! of their motions switched on (the game's platform component): doors,
//! lifts, boxes on a path. No server ever sends where such an object is.
//! Every game works it out from the moment its script begins the motion, and
//! so does this server, by the same rule. (See `steps_objects`.)

use std::ops::Range;

use echo_server_map::Repeat;

use super::objects::{self, Place, V3, about, both};

struct Motion {
    actor: u64,
    row: u16,
    part: u64,
    from: V3,
    way: V3,
    /// Parts of the way a second.
    pace: f64,
    repeat: Repeat,
    /// Its own event for the end of a way that isn't repeated.
    says: Option<u64>,
    /// `from` and `way` are to go along with what the object hangs on, and do.
    with_parent: bool,
    under_parent: bool,
    turns_only: bool,
    /// At its end it goes on standing there and says so in every frame.
    stays_on: bool,
    wait: f64,
    axis: V3,
    /// Radians a second about `axis`.
    turns: f32,
    running: bool,
    /// Its place changes by itself, not by scripts alone.
    goes: bool,
    /// How much of the way is behind it, 0 to 1.
    done: f64,
    /// `done` when its object was last put there.
    shown: f64,
    back: bool,
    still_waits: f64,
    /// The script frame up to which it has gone.
    frame: u64,
}

impl Motion {
    /// Goes on for `seconds`. Where its object is now and how far it turned, if it moved, whether that was the end, and
    /// where it turned round.
    fn go(&mut self, seconds: f64) -> (Option<(Option<V3>, f32)>, bool, Option<Turned>) {
        if self.turns_only {
            return ((self.turns != 0.0).then_some((None, self.turns * seconds as f32)), false, None);
        }
        if self.still_waits > 0.0 {
            self.still_waits = (self.still_waits - seconds).max(0.0);
        } else if self.goes {
            self.done += if self.back { -seconds } else { seconds } * self.pace;
        }
        let (mut ended, mut turned) = (false, None);
        if self.done > 1.0 {
            match self.repeat {
                Repeat::Once => (self.done, ended) = (1.0, !self.stays_on),
                Repeat::BackAndForth => (self.done, self.back, turned) = (1.0, true, Some(Turned::AtTheEnd)),
                Repeat::Again => (self.done, self.still_waits) = (0.0, self.wait),
            }
        } else if self.done < 0.0 && self.repeat == Repeat::Once {
            self.done = 0.0;
        } else if self.done < 0.0 {
            (self.done, self.back, self.still_waits, turned) = (0.0, false, self.wait, Some(Turned::AtTheStart));
        }
        if self.done == self.shown && self.turns == 0.0 {
            return (None, ended, turned);
        }
        self.shown = self.done;
        let at = std::array::from_fn(|k| self.from[k] + self.way[k] * self.done as f32);
        (Some((Some(at), self.turns * seconds as f32)), ended, turned)
    }
}

#[derive(Default)]
pub struct Motions {
    /// By object: those of one object stand side by side.
    all: Vec<Motion>,
    /// The numbers of those that run, in the order in which they were switched on.
    running: Vec<u16>,
}

/// What a motion did to its object.
pub struct Step {
    pub row: usize,
    pub actor: u64,
    pub part: u64,
    /// Where it is now, if it went anywhere, and how it turned.
    pub went: Option<(Option<V3>, objects::Turn)>,
    /// That is under what the object hangs on, not in the level.
    pub under_parent: bool,
    pub ended: bool,
    /// The motion's own event, if it is at its end.
    pub says: Option<u64>,
    pub turned: Option<Turned>,
}

/// Where a motion that goes back and forth has just turned round.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turned {
    AtTheStart,
    AtTheEnd,
}

impl Motions {
    pub fn new(motions: &[echo_server_map::Motion], row: impl Fn(u64) -> Option<usize>) -> Motions {
        let mut all: Vec<Motion> = Vec::with_capacity(motions.len());
        for m in motions {
            let Some(row) = row(m.object.actor) else { continue };
            let way: [f64; 3] = std::array::from_fn(|k| m.to[k] - m.from[k]);
            let spin = m.spin.map(|x| (x as f32).to_radians());
            all.push(Motion {
                actor: m.object.actor,
                row: row as u16,
                part: m.part,
                from: m.from.map(|x| x as f32),
                way: way.map(|x| x as f32),
                pace: m.speed_mps / way.iter().map(|x| x * x).sum::<f64>().sqrt(),
                repeat: m.repeat,
                says: m.says,
                with_parent: m.with_parent,
                under_parent: false,
                turns_only: m.turns_only,
                stays_on: m.stays_on,
                wait: f64::from(m.wait_ms) / 1000.0,
                axis: spin,
                turns: objects::dot(spin, spin).sqrt(),
                running: m.on,
                goes: true,
                done: m.begins_at,
                shown: m.begins_at,
                back: false,
                still_waits: f64::from(m.wait_ms) / 1000.0,
                frame: 0,
            });
        }
        all.sort_by_key(|m| m.actor);
        let running = (0..).zip(&all).filter(|(_, m)| m.running).map(|(i, _)| i).collect();
        Motions { all, running }
    }

    /// Lets the ways that go along with a parent do so. `parent`: where the parent of a row's object is now.
    pub fn hang(&mut self, parent: impl Fn(usize) -> Option<Place>) {
        for m in self.all.iter_mut().filter(|m| m.with_parent) {
            let Some(parent) = parent(m.row.into()) else { continue };
            let from = parent.inward(m.from);
            m.way = objects::sub(parent.inward(objects::add(m.from, m.way)), from);
            (m.from, m.under_parent) = (from, true);
        }
    }

    pub fn at_rest(&self) -> bool {
        self.running.is_empty()
    }

    /// The motions of an object: all, or the one with this name.
    pub fn of(&self, actor: u64, part: Option<u64>) -> impl Iterator<Item = u64> + '_ {
        self.all[self.range(actor)].iter().map(|m| m.part).filter(move |p| part.is_none_or(|part| *p == part))
    }

    fn named(&mut self, actor: u64, part: Option<u64>) -> impl Iterator<Item = &mut Motion> {
        let range = self.range(actor);
        self.all[range].iter_mut().filter(move |m| part.is_none_or(|part| m.part == part))
    }

    /// In m/s, backwards if negative, for the motions of an object: all, or the one with this name.
    pub fn set_speed(&mut self, actor: u64, part: Option<u64>, speed: f32) {
        for m in self.named(actor, part) {
            let length = objects::dot(m.way, m.way).sqrt();
            if length > 0.0 {
                m.pace = f64::from(speed / length);
            }
        }
    }

    /// Where on its way it is, 0 to 1. Its object goes there with the motion's next frame.
    pub fn set_place(&mut self, actor: u64, part: Option<u64>, place: f32) {
        for m in self.named(actor, part) {
            m.done = place.into();
        }
    }

    /// Whether its place changes by itself. If not, its object still goes where a script puts it.
    pub fn set_goes(&mut self, actor: u64, part: Option<u64>, goes: bool) {
        for m in self.named(actor, part) {
            m.goes = goes;
        }
    }

    /// Which way it goes from now on.
    pub fn set_back(&mut self, actor: u64, part: Option<u64>, back: bool) {
        for m in self.named(actor, part) {
            m.back = back;
        }
    }

    /// The point of a motion's way that is nearest to `to`, and how much of the way is behind it there. `parent`: as for
    /// [`Motions::hang`].
    pub fn nearest(&self, actor: u64, part: Option<u64>, to: V3, parent: impl Fn(usize) -> Option<Place>) -> Option<(f32, V3)> {
        let m = self.all[self.range(actor)].iter().find(|m| part.is_none_or(|part| m.part == part))?;
        let parent = parent(m.row.into()).filter(|_| m.under_parent).unwrap_or_default();
        let to = parent.inward(to);
        let length = objects::dot(m.way, m.way);
        let t = if length > 0.0 { (objects::dot(objects::sub(to, m.from), m.way) / length).clamp(0.0, 1.0) } else { 0.0 };
        Some((t, parent.outward(objects::add(m.from, m.way.map(|x| t * x)))))
    }

    fn range(&self, actor: u64) -> Range<usize> {
        let from = self.all.partition_point(|m| m.actor < actor);
        from..from + self.all[from..].iter().take_while(|m| m.actor == actor).count()
    }

    /// Switched off it stops where it is, and goes on from there when it is switched on again.
    pub fn switch(&mut self, actor: u64, part: u64, on: bool, frame: u64) {
        let range = self.range(actor);
        let Some(i) = range.into_iter().find(|i| self.all[*i].part == part) else { return };
        let motion = &mut self.all[i];
        if motion.running == on {
            return;
        }
        (motion.running, motion.frame) = (on, frame);
        if on {
            self.running.push(i as u16);
        } else {
            self.running.retain(|r| usize::from(*r) != i);
        }
    }

    /// Moves on what runs, up to a script frame of which `hz` go into a second. `of`: only this object's. `is_off`: the
    /// object of this row is switched off, and its motions stand still.
    pub fn go(&mut self, frame: u64, hz: u64, of: Option<u64>, is_off: impl Fn(usize) -> bool, mut tell: impl FnMut(Step)) {
        let all = &mut self.all;
        self.running.retain(|i| {
            let m = &mut all[usize::from(*i)];
            if of.is_some_and(|actor| m.actor != actor) {
                return true;
            }
            let frames = frame.saturating_sub(std::mem::replace(&mut m.frame, frame));
            if frames == 0 || is_off(m.row.into()) {
                return true;
            }
            let (went, ended, turned) = m.go(frames as f64 / hz as f64);
            if ended {
                (m.running, m.done, m.shown, m.still_waits) = (false, 0.0, 0.0, 0.0);
            }
            let says = m.says.filter(|_| ended || m.stays_on && m.done >= 1.0);
            if went.is_some() || ended || turned.is_some() || says.is_some() {
                let went = went.map(|(at, angle)| (at, about(m.axis, angle)));
                tell(Step { row: m.row.into(), actor: m.actor, part: m.part, went, under_parent: m.under_parent, ended, says, turned });
            }
            !ended
        });
    }
}

impl Step {
    /// The object's place after it, `now` and the answer both where `under_parent` says.
    pub fn place(&self, now: &Place) -> Place {
        self.went.map_or(*now, |(at, turned)| Place { at: at.unwrap_or(now.at), turn: objects::whole_turn(both(now.turn, turned)), ..*now })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_nearest_point_stays_on_the_way() {
        let motions = Motions::new(&[motion(7, 1, 10.0, 1.0)], |_| Some(0));
        let near = |x: f32| motions.nearest(7, None, [x, 3.0, 0.0], |_| None);
        assert_eq!([near(5.0), near(99.0)], [Some((0.5, [5.0, 0.0, 0.0])), Some((1.0, [10.0, 0.0, 0.0]))]);
        assert_eq!(motions.nearest(8, None, [0.0; 3], |_| None), None);
    }

    use super::*;
    use echo_server_map::MapObject;

    fn motion(actor: u64, part: u64, to: f64, speed_mps: f64) -> echo_server_map::Motion {
        echo_server_map::Motion {
            target: "box".into(),
            object: MapObject { actor, level: 0, handle: None },
            part,
            from: [0.0; 3],
            to: [to, 0.0, 0.0],
            speed_mps,
            repeat: Repeat::Once,
            wait_ms: 0,
            spin: [0.0; 3],
            ..Default::default()
        }
    }

    /// Guards a platform that a script moves by its place alone: it stands still by itself and still goes there.
    #[test]
    fn a_script_sets_speed_and_place() {
        let mut m = Motions::new(&[motion(1, 5, 10.0, 1.0)], |_| Some(0));
        m.switch(1, 5, true, 0);
        m.set_speed(1, None, 0.0);
        assert_eq!(play(&mut m, 1.0, -1.0), -1.0);
        m.set_place(1, Some(5), 0.5);
        assert_eq!(play(&mut m, 2.0, -1.0), 5.0);
        m.set_place(1, Some(6), 0.9);
        m.set_speed(1, Some(5), 2.0);
        assert!((play(&mut m, 3.0, -1.0) - 7.0).abs() < 0.05);
        m.set_goes(1, None, false);
        assert_eq!(play(&mut m, 4.0, -1.0), -1.0);
        m.set_place(1, None, 0.5);
        assert_eq!(play(&mut m, 5.0, -1.0), 5.0, "a script still puts it somewhere");
        m.set_goes(1, None, true);
        m.set_speed(1, None, -2.0);
        assert!((play(&mut m, 6.0, -1.0) - 3.0).abs() < 0.05);
        assert_eq!(play(&mut m, 9.0, -1.0), 0.0, "backwards it stops at the start");
    }

    /// Goes on frame by frame to `until` seconds; where it is then along x.
    fn play(m: &mut Motions, until: f64, last: f32) -> f32 {
        let mut x = last;
        let first = m.running.first().map_or(0, |i| m.all[usize::from(*i)].frame);
        for frame in first + 1..=(until * 120.0).round() as u64 {
            m.go(frame, 120, None, |_| false, |step| x = step.went.and_then(|w| w.0).map_or(x, |at| at[0]));
        }
        x
    }

    /// Guards the game's three ways to repeat, its wait, and that one that ended goes again from the start.
    #[test]
    fn it_goes_as_in_the_game() {
        let row = |_| Some(0);
        let mut once = Motions::new(&[motion(7, 1, 4.0, 2.0)], row);
        once.switch(7, 1, true, 0);
        assert!((play(&mut once, 1.0, 0.0) - 2.0).abs() < 1e-4);
        once.switch(7, 1, false, 120);
        assert_eq!(play(&mut once, 1.5, 2.0), 2.0, "switched off it stands");
        once.switch(7, 1, true, 180);
        assert!((play(&mut once, 3.0, 2.0) - 4.0).abs() < 1e-4 && once.at_rest());
        once.switch(7, 1, true, 360);
        assert!((play(&mut once, 3.5, 4.0) - 1.0).abs() < 1e-4);

        let mut again = [motion(7, 1, 4.0, 2.0)];
        (again[0].repeat, again[0].wait_ms, again[0].on) = (Repeat::Again, 500, true);
        let mut again = Motions::new(&again, row);
        assert_eq!(play(&mut again, 0.4, 0.0), 0.0);
        assert!((play(&mut again, 2.0, 0.0) - 3.0).abs() < 0.02);
        assert!((play(&mut again, 4.0, 3.0) - 2.0).abs() < 0.06, "back at the start at 2.5 s, off again at 3 s");

        let mut both_ways = [motion(7, 1, 4.0, 2.0)];
        (both_ways[0].repeat, both_ways[0].on) = (Repeat::BackAndForth, true);
        let mut both_ways = Motions::new(&both_ways, row);
        assert!((play(&mut both_ways, 3.0, 0.0) - 2.0).abs() < 0.03);
        assert!((play(&mut both_ways, 5.0, 2.0) - 2.0).abs() < 0.06);
    }

    /// Guards the four things a map can say of a motion beyond its way.
    #[test]
    fn a_motion_can_spin_stay_begin_later_and_go_along() {
        const THERE: u64 = 9;
        let one = |change: fn(&mut echo_server_map::Motion)| {
            let mut m = echo_server_map::Motion { on: true, says: Some(THERE), ..motion(7, 1, 4.0, 2.0) };
            change(&mut m);
            Motions::new(&[m], |_| Some(0))
        };
        let steps = |m: &mut Motions, seconds: u64| {
            let mut steps = Vec::new();
            (1..=seconds).for_each(|k| m.go(k * 120, 120, None, |_| false, |step| steps.push(step)));
            steps
        };
        let told = steps(&mut one(|m| (m.turns_only, m.spin) = (true, [0.0, 90.0, 0.0])), 5);
        assert!(told.len() == 5 && told.iter().all(|s| s.went.is_some_and(|w| w.0.is_none()) && !s.ended && s.says.is_none()), "it only turns");

        let mut stays = one(|m| m.stays_on = true);
        let told: Vec<_> = steps(&mut stays, 5).iter().map(|s| (s.ended, s.says)).collect();
        assert_eq!(told[2..], [(false, Some(THERE)); 3], "there after 2 s, and it goes on saying so");
        assert!(!stays.at_rest());

        let mut later = one(|m| (m.repeat, m.begins_at) = (Repeat::Again, 0.5));
        assert!((play(&mut later, 0.5, 0.0) - 3.0).abs() < 1e-3);
        assert!((play(&mut later, 1.5, 3.0) - 1.0).abs() < 0.05, "the next round takes the whole way");

        let parent = Place { at: [1.0, 0.0, 0.0], ..Place::default() };
        let mut along = one(|m| m.with_parent = true);
        along.hang(|_| Some(parent));
        let told = steps(&mut along, 1);
        assert!(told[0].under_parent && told[0].went.unwrap().0 == Some([1.0, 0.0, 0.0]), "2 m along the level is 1 m under it");
        let moved = Place { at: [1.0, 5.0, 0.0], ..Place::default() };
        assert_eq!(along.nearest(7, None, [2.0, 9.0, 0.0], |_| Some(moved)), Some((0.5, [2.0, 5.0, 0.0])));
    }

    /// Guards the frame: what a moving object costs, and that others of the map cost nothing.
    #[test]
    #[ignore = "a measurement"]
    fn what_a_motion_costs() {
        let list: Vec<_> = (0..1000).map(|i| motion(i, 1, 1000.0, 0.001)).collect();
        let mut m = Motions::new(&list, |a| Some(a as usize));
        (0..100).for_each(|i| m.switch(i, 1, true, 0));
        let began = std::time::Instant::now();
        let mut sum = 0.0;
        for frame in 1..=10_000 {
            m.go(frame, 120, None, |_| false, |s| sum += s.went.and_then(|w| w.0).map_or(0.0, |at| at[0]));
        }
        println!("{:.1} ns each ({sum})", began.elapsed().as_nanos() as f64 / 1e6);
    }
}
