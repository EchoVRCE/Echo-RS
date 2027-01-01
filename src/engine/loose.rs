//! The loose objects of a map file (F 9.3): like the lobby's, but as many and wherever the file says. The first touch
//! gets an object, its owner's game moves it, and the server has it whenever nobody does.

use std::sync::Arc;

use echo_server_map::ServerMap;

use super::*;
use crate::engine::walls::doors::Filter;

/// The mailbox keys of the lobby's third set; the disc's own (`msg::key_world_physics`) are below.
const FIRST_KEY: u64 = 0x4396;
/// From one set's keys to the next's, as in the lobby.
const KEYS_A_SET: u64 = 0x114b;
/// Set in every record of the native server's.
const ALWAYS_SET: usize = 43;
/// Three coordinates that were 0 in every record of an object at rest in its own space.
const REST_BIT: usize = 227;
const ZERO: u32 = 250_000;
/// As many as the game's largest set of its own, the christmas lobby's, which goes out in one message.
const MESSAGE_MAX: usize = 36;

/// A loose object as the match begins.
pub struct Home {
    /// The name scripts know it by; all bits set: none.
    pub actor: u64,
    /// More happens to it than to other objects (`more_discs`).
    disc: bool,
    seen_by_zones: bool,
    /// The hash of the level it is in.
    level: u64,
    record: Record,
    /// None: it doesn't fly, but rests where it was let go.
    shape: Option<Shape>,
    /// Untouched for this long it goes home. None: never.
    back_after: Option<Duration>,
    /// Let go of for this long it is the server's again. None: its last player's game keeps it.
    server_after: Option<Duration>,
}

impl Home {
    fn shape(&self) -> Option<&Shape> {
        self.shape.as_ref().or(self.disc.then(body::disc))
    }

    /// Let go of so long ago that it goes home, though its last player's game still has it.
    fn lost(&self, e: &Entry, now: Instant) -> bool {
        let_go_for(e, self.back_after, now) && !e.at_home()
    }
}

/// A player still has it, but not in his hand, for at least this long.
fn let_go_for(e: &Entry, time: Option<Duration>, now: Instant) -> bool {
    time.zip(e.loose).is_some_and(|(time, since)| now.saturating_duration_since(since) >= time)
}

/// Every loose object of the file, level by level. The payload isn't one: it follows its track (`steps_payload`).
pub fn homes(map: &ServerMap) -> Vec<Home> {
    let payload = crate::engine::combat::course::payload_entry(map).zip(map.levels.first().map(|l| &l.id));
    let mut all = Vec::with_capacity(map.loose.len());
    for level in &map.levels {
        for o in map.loose.iter().filter(|o| o.object.level == level.id && payload != Some((o.object.entry, &level.id))) {
            let Some((at, turn)) = o.places.first() else { continue };
            let hull: Vec<_> = o.hull.iter().map(|p| p.map(|x| x as f32)).collect();
            let shape = Shape::of_hull(hull);
            if shape.is_none() && !o.hull.is_empty() {
                tracing::warn!(map = %map.name, object = %o.id, "the hull of this loose object is flat: it rests where it is let go");
            }
            let after = |ms: u32| (ms > 0).then(|| Duration::from_millis(ms.into()));
            let actor = o.actor.map_or(u64::MAX, |a| a.actor);
            all.push(Home { actor, disc: o.disc, seen_by_zones: o.seen_by_zones, level: level.level, record: at_rest(o.object.entry, *at, *turn), shape, back_after: after(o.home_after_ms), server_after: after(o.server_after_ms) });
        }
    }
    all
}

fn at_rest(entry: u8, at: [f64; 3], turn: [f64; 4]) -> Record {
    let mut r = [0u8; RECORD_BYTES];
    set_bit(&mut r, ASLEEP, true);
    set_field(&mut r, ENTRY_BIT, ENTRY_BITS, entry.into());
    set_bit(&mut r, ALWAYS_SET, true);
    set_position(&mut r, at);
    set_rotation(&mut r, turn);
    set_velocity(&mut r, [0.0; 3]);
    set_spin(&mut r, [0.0; 3]);
    for k in 0..3 {
        set_field(&mut r, REST_BIT + 19 * k, 19, ZERO);
    }
    r
}

struct Thing {
    /// Its place in `homes`.
    home: usize,
    /// Its number among the discs.
    disc: Option<usize>,
    /// Held still by a script: since when, and the speed and spin it goes on with.
    still: Option<(Instant, [f32; 3], [f32; 3])>,
    /// Switched off by a script.
    off: bool,
    filter: Filter,
    e: Entry,
}

/// An object: its group, and its place in that.
pub type Place = (usize, usize);

impl Thing {
    /// The speed and spin it goes on with. None: nothing holds it still, or it was taken or went home since.
    fn held_still(&self) -> Option<([f32; 3], [f32; 3])> {
        self.still.filter(|(since, ..)| self.e.owner.is_none() && self.e.touched == *since).map(|(_, v, w)| (v, w))
    }
}

/// The objects of one level, which messages name by the low half of its hash.
struct Group {
    level: u64,
    things: Vec<Thing>,
    /// Which object the next message starts at.
    turn: usize,
}

impl Group {
    fn set(&self) -> u32 {
        self.level as u32
    }
}

pub struct Loose {
    homes: Arc<[Home]>,
    groups: Vec<Group>,
    /// Set and state of what moves by rules of its own, for the next message of its level.
    guests: Vec<(u32, Record)>,
    discs: Vec<Place>,
    /// The objects that scripts know by a name, sorted by it.
    names: Vec<(u64, Place)>,
    /// Taken back since `take_back`: set, entry, new generation.
    back: Vec<(u32, u32, u8)>,
    /// The message being written.
    body: Vec<u8>,
}

impl Loose {
    pub fn new(homes: Arc<[Home]>) -> Loose {
        let mut groups: Vec<Group> = Vec::new();
        let (mut discs, mut names) = (Vec::new(), Vec::new());
        for (home, h) in homes.iter().enumerate() {
            let thing = Thing { home, disc: h.disc.then_some(discs.len()), still: None, off: false, filter: Filter::default(), e: Entry::new(h.record, None) };
            match groups.last_mut().filter(|g| g.level == h.level) {
                Some(g) => g.things.push(thing),
                None => groups.push(Group { level: h.level, things: vec![thing], turn: 0 }),
            }
            let place = (groups.len() - 1, groups.last().map_or(0, |g| g.things.len() - 1));
            if h.disc {
                discs.push(place);
            }
            if h.actor != u64::MAX {
                names.push((h.actor, place));
            }
        }
        names.sort_unstable();
        Loose { homes, groups, guests: Vec::new(), discs, names, back: Vec::new(), body: Vec::new() }
    }

    pub fn discs(&self) -> impl Iterator<Item = &Home> {
        self.discs.iter().map(|(g, t)| &self.homes[self.groups[*g].things[*t].home])
    }

    /// What zones for discs notice of these objects: its name, its place and whether it is a disc.
    pub fn seen_by_zones(&self) -> impl Iterator<Item = (u64, Place, bool)> {
        let home = |(g, t): Place| &self.homes[self.groups[g].things[t].home];
        self.names.iter().filter(move |(_, place)| home(*place).seen_by_zones).map(move |(actor, place)| (*actor, *place, home(*place).disc))
    }

    /// The objects beside the discs that scripts know by a name: that, and how messages name them.
    pub fn named_objects(&self) -> impl Iterator<Item = (u64, (u32, u32))> {
        let others = self.names.iter().filter(|(_, (g, t))| self.groups[*g].things[*t].disc.is_none());
        others.map(|(actor, place)| (*actor, self.key(*place)))
    }

    /// The number of the disc that messages name like this.
    pub fn disc_at(&self, set: u32, entry: u32) -> Option<usize> {
        if self.discs.is_empty() {
            return None;
        }
        let g = self.groups.iter().find(|g| g.set() == set)?;
        g.things.iter().find(|t| u32::from(entry_of(&t.e.record)) == entry)?.disc
    }

    fn disc(&self, i: usize) -> &Entry {
        let (g, t) = self.discs[i];
        &self.groups[g].things[t].e
    }

    pub fn named(&self, actor: u64) -> Option<Place> {
        let i = self.names.binary_search_by_key(&actor, |n| n.0).ok()?;
        Some(self.names[i].1)
    }

    /// How messages name it.
    pub fn key(&self, (g, t): Place) -> (u32, u32) {
        (self.groups[g].set(), entry_of(&self.groups[g].things[t].e.record).into())
    }

    pub fn body_at(&self, (g, t): Place) -> Body {
        self.groups[g].things[t].e.body()
    }

    /// Which walls it goes through from now on.
    pub fn set_filter(&mut self, (g, t): Place, filter: Filter) {
        self.groups[g].things[t].filter = filter;
    }

    pub fn held(&self, (g, t): Place) -> bool {
        bit(&self.groups[g].things[t].e.record, HELD)
    }

    pub fn is_off(&self, set: u32, entry: u32) -> bool {
        let mut things = self.groups.iter().filter(|g| g.set() == set).flat_map(|g| &g.things);
        things.any(|t| t.off && u32::from(entry_of(&t.e.record)) == entry)
    }

    /// Whether the server flies disc `i` now, and a number that changes when the server puts it somewhere.
    pub fn glance(&self, i: usize) -> (bool, u8) {
        let e = self.disc(i);
        (e.owner.is_none() && e.sim.is_some(), field(&e.record, PUT_BIT, 4) as u8)
    }

    pub fn body(&self, i: usize) -> Body {
        self.disc(i).body()
    }

    /// As its player's game last said: in a hand, or hit by something else of his.
    pub fn touch(&self, i: usize) -> (bool, bool) {
        let r = &self.disc(i).record;
        (bit(r, HELD), bit(r, BY_CONTACT))
    }

    pub fn home(&self, i: usize) -> [f32; 3] {
        position(&self.disc(i).home).map(|x| x as f32)
    }

    /// The server's from now on, moving as it did.
    pub fn take(&mut self, (g, t): Place, now: Instant) {
        let set = self.groups[g].set();
        let thing = &mut self.groups[g].things[t];
        let e = &mut thing.e;
        if e.owner.is_some() {
            e.release();
            self.back.push((set, entry_of(&e.record).into(), generation_of(&e.record)));
            if self.homes[thing.home].shape().is_none() {
                e.rest(now);
            }
        }
    }

    pub fn put(&mut self, place: Place, at: [f32; 3], now: Instant) {
        self.take(place, now);
        let thing = &mut self.groups[place.0].things[place.1];
        let still = thing.held_still();
        thing.e.put_at(at.map(f64::from), now);
        thing.e.touched = now;
        thing.still = still.map(|(v, w)| (now, v, w));
    }

    /// One without a shape can't fly, nor one that is switched off.
    pub fn throw(&mut self, place: Place, speed: [f32; 3], spin: [f32; 3], now: Instant) {
        self.take(place, now);
        let thing = &mut self.groups[place.0].things[place.1];
        if thing.off || self.homes[thing.home].shape().is_none() {
            return;
        }
        let limit = |x: f32| x.clamp(-PROP_SPEED_MAX, PROP_SPEED_MAX);
        let (v, w) = (speed.map(limit), spin);
        if thing.held_still().is_some() {
            thing.still = Some((thing.e.touched, v, w));
            return;
        }
        let e = &mut thing.e;
        let b = Body { v, w, ..e.body() };
        e.write(&b);
        (e.sim, e.touched, e.awake_until) = (b.moving().then_some((b, now)), now, None);
    }

    /// The server takes it along a way of its own: it is there now, and players' games see it move at this speed.
    pub fn carry(&mut self, place: Place, at: [f32; 3], turn: [f32; 4], speed: [f32; 3], now: Instant) {
        self.take(place, now);
        let e = &mut self.groups[place.0].things[place.1].e;
        let was = e.body();
        e.write(&Body { p: at, q: turn, v: speed, w: [0.0; 3] });
        (e.sim, e.touched) = (None, now);
        if speed != [0.0; 3] {
            e.awake_until = None;
        } else if was.v != [0.0; 3] || (0..3).any(|k| (was.p[k] - at[k]).abs() > 0.005) {
            e.rest(now);
        }
    }

    /// Whether it moves by itself: nothing holds it still, and it can fly.
    pub fn is_free(&self, (g, t): Place) -> bool {
        let thing = &self.groups[g].things[t];
        !thing.off && thing.held_still().is_none() && self.homes[thing.home].shape().is_some()
    }

    /// One that stands goes on standing, turned like this.
    pub fn lay(&mut self, (g, t): Place, turn: [f32; 4], now: Instant) {
        let e = &mut self.groups[g].things[t].e;
        e.rest(now);
        set_rotation(&mut e.record, turn.map(f64::from));
    }

    pub fn freeze(&mut self, place: Place, still: bool, now: Instant) {
        let thing = &mut self.groups[place.0].things[place.1];
        let was = thing.held_still();
        if !still {
            thing.still = None;
            if let Some((v, w)) = was {
                self.throw(place, v, w, now);
            }
        } else if was.is_none() {
            let Body { v, w, .. } = thing.e.body();
            self.take(place, now);
            let thing = &mut self.groups[place.0].things[place.1];
            thing.e.rest(now);
            thing.e.touched = now;
            thing.still = Some((now, v, w));
        }
    }

    pub fn switch(&mut self, place: Place, on: bool, now: Instant) {
        self.take(place, now);
        let thing = &mut self.groups[place.0].things[place.1];
        if std::mem::replace(&mut thing.off, !on) == on {
            thing.e.rest(now);
        }
    }

    /// The hash of the level this object is in. None: it isn't one of the file's.
    pub fn level_of(&self, set: u32, entry: u32) -> Option<u64> {
        let g = self.groups.iter().find(|g| g.set() == set)?;
        g.things.iter().any(|t| u32::from(entry_of(&t.e.record)) == entry).then_some(g.level)
    }

    fn thing(&mut self, set: u32, entry: u32) -> Option<(&Home, &mut Entry)> {
        let g = self.groups.iter_mut().find(|g| g.set() == set)?;
        let t = g.things.iter_mut().find(|t| u32::from(entry_of(&t.e.record)) == entry)?;
        Some((&self.homes[t.home], &mut t.e))
    }

    pub fn on_grant(&mut self, to: SocketAddr, set: u32, entry: u32, generation: u8, now: Instant) {
        let Some((_, e)) = self.thing(set, entry) else { return };
        if e.owner != Some(to) {
            (e.owner, e.loose, e.held) = (Some(to), None, false);
            e.follow_from_here(now);
        }
        (e.heard, e.touched) = (Some(now), now);
        (e.sim, e.stale, e.awake_until) = (None, None, None);
        set_field(&mut e.record, 0, GEN_BITS, generation.into());
    }

    pub fn on_release(&mut self, from: SocketAddr, set: u32, entry: u32, generation: u8, walls: Surfaces, now: Instant) {
        if let Some((home, e)) = self.thing(set, entry).filter(|(_, e)| e.owner == Some(from)) {
            e.release_as(generation.into());
            settle(e, home, walls, now);
        }
    }

    /// A state that the object's owner sent. Whether he has it in a hand counts for the way home.
    pub fn observe(&mut self, from: SocketAddr, set: u32, record: &Record, walls: Surfaces, now: Instant) {
        let Some((home, e)) = self.thing(set, entry_of(record).into()).filter(|(_, e)| e.owner == Some(from)) else { return };
        let walls = walls.of(home.actor);
        e.loose = if bit(record, HELD) { None } else { e.loose.or(Some(now)) };
        e.record = *record;
        (e.heard, e.touched) = (Some(now), now);
        match home.shape() {
            Some(shape) => e.follow(walls, shape, now),
            None if !e.through(walls) => e.clear = position(&e.record),
            None => {}
        }
    }

    /// Takes back what a player who left had.
    pub fn forget(&mut self, who: SocketAddr, walls: Surfaces, now: Instant) {
        self.release(walls, now, |_, e| e.owner == Some(who));
    }

    fn release(&mut self, walls: Surfaces, now: Instant, which: impl Fn(&Home, &Entry) -> bool) {
        for g in &mut self.groups {
            let set = g.set();
            for t in g.things.iter_mut().filter(|t| t.e.owner.is_some()) {
                let home = &self.homes[t.home];
                if !which(home, &t.e) {
                    continue;
                }
                let lost = home.lost(&t.e, now);
                t.e.release();
                if lost {
                    t.e.go_home(now);
                } else {
                    settle(&mut t.e, home, walls, now);
                }
                self.back.push((set, entry_of(&t.e.record).into(), generation_of(&t.e.record)));
            }
        }
    }

    /// What the server took back since the last call: the next grant counts on from these generations.
    pub fn take_back(&mut self) -> std::vec::Drain<'_, (u32, u32, u8)> {
        self.back.drain(..)
    }

    /// Once in each server frame. `at`: the time its states are stamped with. `take_back`: from a player whose game went
    /// quiet about an object or has it jitter in a wall, too (`--prop-takeback`).
    pub fn step(&mut self, walls: Surfaces, at: Instant, now: Instant, take_back: bool) {
        self.release(walls, now, |home, e| {
            home.lost(e, now) || let_go_for(e, home.server_after, now) || take_back && (e.jammed || e.heard.is_none_or(|t| now.saturating_duration_since(t) > SILENCE))
        });
        for t in self.groups.iter_mut().flat_map(|g| &mut g.things).filter(|t| t.e.owner.is_none() && !t.off) {
            let (home, e) = (&self.homes[t.home], &mut t.e);
            // Without a look at the walls it would fly through them: it goes on in the next frame.
            if e.sim.is_some() && walls.used_up() {
                continue;
            }
            // One without a shape never flies: `settle` laid it down.
            e.fly(walls.of(home.actor).met_by(t.filter), home.shape().unwrap_or(body::disc()), at);
            let untouched = now.saturating_duration_since(e.touched);
            if e.sim.is_none() && home.back_after.is_some_and(|after| untouched >= after) && !e.at_home() {
                e.go_home(now);
            }
        }
    }

    /// The first object of `body` goes out with the next message of its level, as object `entry` of `set`: a game's server
    /// sends everything of a level in one. False: nothing of that level is loose.
    pub fn send_along(&mut self, set: u32, entry: Option<u8>, body: &[u8]) -> bool {
        let Some(mut record) = records(body).into_iter().next().filter(|_| self.groups.iter().any(|g| g.set() == set)) else { return false };
        if let Some(entry) = entry {
            set_field(&mut record, ENTRY_BIT, ENTRY_BITS, entry.into());
        }
        self.guests.retain(|(s, r)| (*s, entry_of(r)) != (set, entry_of(&record)));
        self.guests.push((set, record));
        true
    }

    /// The objects no player has, moving or not, one message a level at most. Of more than `MESSAGE_MAX` the moving ones go
    /// first, and the rest take turns.
    pub fn broadcast(&mut self, frame: u64, stamp: u64, mut send: impl FnMut(u64, &[u8])) {
        for (i, g) in self.groups.iter_mut().enumerate() {
            let set = g.set();
            let guests = self.guests.iter().filter(|guest| guest.0 == set).map(|(_, r)| r);
            let room = MESSAGE_MAX - guests.clone().count().min(MESSAGE_MAX);
            let (mut pick, mut n) = ([0; MESSAGE_MAX], 0);
            let (len, from) = (g.things.len(), g.turn);
            for hot in [true, false] {
                for k in (0..len).map(|k| (from + k) % len) {
                    let e = &g.things[k].e;
                    if n < room && e.owner.is_none() && e.sim.is_some() == hot && !g.things[k].off {
                        pick[n] = k;
                        n += 1;
                        g.turn = k + 1;
                    }
                }
            }
            let pick = &mut pick[..n];
            pick.sort_unstable();
            let (mut all, mut n) = ([&[0; RECORD_BYTES]; MESSAGE_MAX], 0);
            for (place, r) in all.iter_mut().zip(pick.iter().map(|k| &g.things[*k].e.record).chain(guests)) {
                *place = r;
                n += 1;
            }
            let all = &mut all[..n];
            if all.is_empty() {
                continue;
            }
            if all.len() > pick.len() {
                all.sort_by_key(|r| entry_of(r));
            }
            let mut head = [0u8; 16];
            head[..4].copy_from_slice(&[0xff; 4]);
            head[4..8].copy_from_slice(&set.to_le_bytes());
            head[8..16].copy_from_slice(&stamp.to_le_bytes());
            write_message(&mut self.body, &head, all.iter().copied());
            send(FIRST_KEY + i as u64 * KEYS_A_SET + (frame % 180) * 0x11, &self.body);
        }
        self.guests.clear();
    }
}

/// `message_of` into `b`, in place of what it had.
fn write_message<'a>(b: &mut Vec<u8>, head: &[u8], records: impl ExactSizeIterator<Item = &'a Record>) {
    b.clear();
    b.resize((HEAD * 8 + records.len() * RECORD_BITS).div_ceil(64) * 8, 0);
    b[..16].copy_from_slice(&head[..16]);
    b[16..20].copy_from_slice(&(records.len() as u32 * COUNT_UNIT).to_le_bytes());
    for (i, r) in records.enumerate() {
        // A record is 35 and a half bytes: every other one starts in the middle of one.
        let (at, shift) = (HEAD + i * RECORD_BITS / 8, i * RECORD_BITS % 8);
        for (k, byte) in r.iter().enumerate() {
            let bits = u16::from(if k + 1 == RECORD_BYTES { byte & 0x0f } else { *byte }) << shift;
            b[at + k] |= bits as u8;
            if bits > 0xff {
                b[at + k + 1] |= (bits >> 8) as u8;
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const LEVEL: u64 = 0x5e7;
    const AWAY: Duration = Duration::from_secs(10);

    /// What a player's game says of a disc of his.
    pub fn record(entry: u8, at: [f64; 3], speed: [f64; 3], held: bool) -> Record {
        let mut r = at_rest(entry, at, [0.0, 0.0, 0.0, 1.0]);
        set_velocity(&mut r, speed);
        set_bit(&mut r, ASLEEP, false);
        set_bit(&mut r, HELD, held);
        r
    }

    fn forty() -> Loose {
        let home = |entry| Home { actor: u64::MAX, disc: false, seen_by_zones: false, level: LEVEL, record: at_rest(entry, [f64::from(entry), 2.0, 3.0], [0.0, 0.0, 0.0, 1.0]), shape: None, back_after: Some(AWAY), server_after: (entry == 9).then_some(AWAY / 10) };
        Loose::new((0..40).map(home).collect())
    }

    /// An object stays its player's however quiet his game is about it, until so long after he let go of it that it goes home.
    #[test]
    fn an_object_stays_its_players_until_it_goes_home() {
        let (mut l, me, t0) = (forty(), SocketAddr::from(([10, 0, 0, 1], 1)), Instant::now());
        let step = |l: &mut Loose, secs: u64, take_back: bool| {
            let now = t0 + Duration::from_secs(secs);
            l.step(Surfaces::from(None), now, now, take_back);
            l.take_back().collect::<Vec<_>>()
        };
        let set = LEVEL as u32;
        let mut state = l.groups[0].things[7].e.record;
        set_position(&mut state, [20.0, 2.0, 3.0]);
        set_bit(&mut state, HELD, true);
        l.on_grant(me, set, 7, 1, t0);
        l.observe(me, set, &state, Surfaces::from(None), t0);
        assert!(step(&mut l, 100, false).is_empty(), "in his hand, however long");
        set_bit(&mut state, HELD, false);
        for secs in [100, 105] {
            l.observe(me, set, &state, Surfaces::from(None), t0 + Duration::from_secs(secs));
        }
        assert!(step(&mut l, 109, false).is_empty());
        assert_eq!(l.groups[0].things[7].e.owner, Some(me));
        assert_eq!(step(&mut l, 110, false).len(), 1, "counted from when he let go");
        let e = &l.groups[0].things[7].e;
        assert!(e.owner.is_none() && e.at_home());

        l.on_grant(me, set, 8, 1, t0);
        assert_eq!(step(&mut l, 3, true).len(), 1, "--prop-takeback: his game is quiet");

        // One with a time of its own is the server's again where it is, not at home.
        l.on_grant(me, set, 9, 1, t0);
        set_field(&mut state, ENTRY_BIT, ENTRY_BITS, 9);
        l.observe(me, set, &state, Surfaces::from(None), t0);
        assert!(step(&mut l, 0, false).is_empty());
        assert_eq!(step(&mut l, 1, false).len(), 1);
        let e = &l.groups[0].things[9].e;
        assert!(e.owner.is_none() && !e.at_home());
    }

    /// Everything nobody has is in every send, as native's; of more than fit the rest follows with the next.
    #[test]
    fn everything_nobody_has_goes_out_at_once_or_in_turns() {
        let mut l = forty();
        let mut sent = |frame: u64| {
            let mut entries = Vec::new();
            l.broadcast(frame, 7, |_, body| entries.extend(records(body).iter().map(entry_of)));
            entries
        };
        let (first, second) = (sent(0), sent(1));
        assert_eq!((first.len(), second.len()), (MESSAGE_MAX, MESSAGE_MAX));
        assert!((0..40).all(|entry| first.contains(&entry) || second.contains(&entry)));
    }

    /// Bug: the payload and the lobby's disc cost a message of their own 45 times a second.
    #[test]
    fn what_has_rules_of_its_own_goes_out_with_the_others_of_its_level() {
        let mut l = forty();
        let set = l.groups[0].set();
        let body = message_of(&[0xff; 16], &[at_rest(0, [1.0; 3], [0.0, 0.0, 0.0, 1.0])]);
        assert!(!l.send_along(set + 1, None, &body), "no message goes out for that level");
        assert!(l.send_along(set, Some(50), &body) && l.send_along(set, Some(50), &body));
        let mut sent = |frame: u64| {
            let mut all = Vec::new();
            l.broadcast(frame, 7, |_, body| all.push(records(body)));
            all
        };
        let first = sent(0);
        assert_eq!((first.len(), first[0].len()), (1, MESSAGE_MAX));
        assert_eq!(first[0].iter().filter(|r| entry_of(r) == 50).count(), 1);
        assert!(first[0].is_sorted_by_key(entry_of));
        assert!(sent(1)[0].iter().all(|r| entry_of(r) != 50), "only where it was told anew");
    }
}

/// The server's again: out of a wall it was pushed into, and at rest if it can't fly.
fn settle(e: &mut Entry, home: &Home, walls: Surfaces, now: Instant) {
    let walls = walls.of(home.actor);
    match home.shape() {
        Some(shape) => e.free(walls, shape, now),
        None => {
            if e.through(walls) {
                e.put_at(e.clear, now);
            }
            e.rest(now);
        }
    }
}
