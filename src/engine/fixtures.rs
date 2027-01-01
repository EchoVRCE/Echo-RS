//! Gun stations, breakables and loose objects on a map whose own scripts run the match. The server does what the game's
//! engine does in every mode: a gun leaves its stand and comes back, a wall takes damage, breaks and returns, an object
//! goes from hand to hand. When, how many and what counts is up to the scripts: they hear of it, and may change it.

use std::collections::HashMap;
use std::sync::Arc;

use echo_script::{Event, symbol};
use echo_server_map::{FIRST_SCRIPT, Part, ServerMap};

use super::super::combat::{ABILITY_READY, ABILITY_USED, EV_GEAR_ACTIVE, EV_GEAR_SHOW, OBJECT_MODULE, course};
use super::super::gear::{Barrier, Told};
use super::super::props::loose::{self, Home, Loose};
use super::super::props::{self, ON_STAND, STATION_BACK_A, STATION_BACK_B, STATION_TAKEN_A, STATION_TAKEN_B};
use super::super::walls::doors::{Surfaces, for_objects};
use super::scripts::steps_damage;
use super::*;

/// The bits of a variable that the server writes: the high half of a raw one is its version.
const LOW_HALF: u64 = 0xffff_ffff;
const LOW_BYTE: u64 = 0xff;
/// How far an object that moves between two places is on its way.
const TARGET_PROGRESS: u64 = symbol("net_target_progress");
/// A script may ask for new rounds without end: all walls are sent each time.
const BETWEEN_REPAIRS: Duration = Duration::from_secs(1);

/// What a map file has of these, the same for every match on it.
pub struct Fixtures {
    /// The level the damage messages name.
    pub space: u64,
    pub barriers: Vec<Barrier>,
    breakables: Vec<Breakable>,
    /// Handle and both variables of each gun stand, in the order of their SetBits index.
    stands: Vec<(u16, u64, u64)>,
    abilities: Vec<(u16, u64)>,
    /// Told to show their guns when a player's gear is ready.
    gear: Vec<u16>,
    /// Players have guns.
    pub armed: bool,
    loose: Arc<[Home]>,
    /// How the file numbers the match's disc: the low half of its level's hash, and its entry there.
    disc: Option<(u32, u8)>,
}

struct Breakable {
    handle: u16,
    actor: u64,
    /// Its variable, and what is in it while it stands and while it is broken.
    var: Option<(u64, [u32; 2])>,
}

impl Fixtures {
    /// None: `parts` asks for nothing of it. `object_at`: the name of the object with a network handle.
    pub fn of_file(map: &ServerMap, parts: &[Part], object_at: impl Fn(u16) -> Option<u64>) -> Option<Fixtures> {
        let on = |part: Part, there: bool, name: &str| {
            let asked = parts.contains(&part);
            if there && !asked {
                tracing::warn!(map = %map.name, "the file has {name}, but the mode's `parts` doesn't switch them on: they do nothing");
            }
            asked
        };
        let armed = on(Part::Gear, !map.places.stations.is_empty(), "gun stations");
        let breaks = on(Part::Breakables, !map.places.breakables.is_empty(), "breakables");
        let moves = on(Part::LooseObjects, !map.loose.is_empty(), "loose objects");
        if !(armed || breaks || moves) {
            return None;
        }
        let (stands, abilities) = if armed { course::stations(map, |key| key) } else { Default::default() };
        let (mut barriers, mut breakables) = (Vec::new(), Vec::new());
        // Of all that can be hit, only what moves by its own first script shares such a variable: Fission's pillars.
        let moves_when_hit = |handle: u16, _| {
            let mut owned = map.streams.iter().flatten().filter_map(|v| v.of.as_ref());
            owned.any(|of| (of.handle, of.component, of.var) == (handle, FIRST_SCRIPT, TARGET_PROGRESS))
        };
        for (barrier, b) in if breaks { course::breakables(map, moves_when_hit) } else { Vec::new() } {
            let var = b.key.map(|key| (key, [b.up_raw as u32, b.down_raw as u32]));
            breakables.push(Breakable { handle: barrier.handle, actor: object_at(barrier.handle).unwrap_or(Event::NOBODY), var });
            barriers.push(barrier);
        }
        // The lobby's combat room is a level of its own, and so is the space all of its walls are in.
        let one_space = barriers.first().map(|b| b.space).filter(|space| barriers.iter().all(|b| b.space == *space));
        let space = one_space.map_or(map.level, u64::from_le_bytes);
        let loose = if moves { loose::homes(map) } else { Vec::new() };
        let disc = map.disc.as_ref().and_then(|d| Some((map.levels.iter().find(|l| l.id == d.level)?.level as u32, d.entry)));
        Some(Fixtures { space, barriers, breakables, stands, abilities, gear: course::gear(map), armed, loose: loose.into(), disc })
    }

    #[cfg(test)]
    pub fn stand_handles(&self) -> impl Iterator<Item = u16> + '_ {
        self.stands.iter().map(|s| s.0)
    }

    /// Whether the server writes this variable of the map.
    pub fn owns(&self, key: u64) -> bool {
        self.stands.iter().any(|s| key == s.1 || key == s.2)
            || self.abilities.iter().any(|a| a.1 == key)
            || self.breakables.iter().any(|b| b.var.is_some_and(|v| v.0 == key))
    }

    /// Whether the object with this handle moves when it is hit, and never breaks.
    pub fn is_pillar(&self, handle: u16) -> bool {
        self.barriers.iter().any(|b| b.handle == handle && b.pillar)
    }
}

/// The same in one match.
pub struct Live {
    pub file: Arc<Fixtures>,
    pub(super) loose: Loose,
    /// The guns' show event goes out again in the next frame, as native's does.
    show_again: bool,
    /// Who last hit a breakable, by its handle.
    hit_by: HashMap<u16, u32>,
    /// A script has begun a new round, and the walls aren't whole again yet.
    pub(super) new_round: bool,
    repaired: Option<Instant>,
}

impl Live {
    pub fn new(file: Arc<Fixtures>) -> Live {
        Live { loose: Loose::new(file.loose.clone()), file, show_again: false, hit_by: HashMap::new(), new_round: false, repaired: None }
    }

    /// The level a loose object is in. None: it isn't one of the map's.
    pub fn level_of(&self, set: u32, entry: u32) -> Option<u64> {
        self.loose.level_of(set, entry)
    }
}

impl Session {
    /// The walls its loose objects meet.
    fn loose_and_walls(&mut self) -> Option<(&mut Loose, Surfaces<'_>)> {
        let walls = for_objects(self.gear.map_walls.as_deref(), self.data);
        Some((&mut self.fixtures.as_mut()?.loose, walls))
    }

    /// A variable of the file that this server writes, not a script.
    pub(super) fn write_server_var(&mut self, key: u64, bits: u64, mask: u64) {
        if self.scripts.vars.put(key, bits, mask) {
            self.tell_var_changed(key);
        }
    }

    /// A player's game says what he did at a station, or that his gear is ready.
    pub(super) fn fixture_event(&mut self, from: SocketAddr, name: u64, handle: u16) {
        let Some(file) = self.fixtures.as_ref().map(|f| f.file.clone()) else { return };
        let stand = || file.stands.binary_search_by_key(&handle, |s| s.0).ok().map(|i| file.stands[i]);
        let ability = || file.abilities.iter().find(|a| a.0 == handle).map(|a| a.1);
        let (key, bits, mask) = match name {
            STATION_TAKEN_A => (stand().map(|s| s.1), 0, LOW_HALF),
            STATION_BACK_A => (stand().map(|s| s.1), ON_STAND.into(), LOW_HALF),
            STATION_TAKEN_B => (stand().map(|s| s.2), 0, LOW_HALF),
            STATION_BACK_B => (stand().map(|s| s.2), ON_STAND.into(), LOW_HALF),
            ABILITY_USED => (ability(), 0, LOW_BYTE),
            ABILITY_READY => (ability(), 1, LOW_BYTE),
            EV_GEAR_ACTIVE if !file.gear.is_empty() => {
                // Once a frame is enough: everybody gets the answer.
                if self.fixtures.as_mut().is_some_and(|f| !std::mem::replace(&mut f.show_again, true)) {
                    self.show_gear(from, &file.gear);
                }
                return;
            }
            _ => return,
        };
        let Some(key) = key else { return };
        let now = self.scripts.now();
        // Everybody sees each change. The scripts hear no more of them than of a player's other events.
        if self.scripts.vars.put(key, bits, mask) && self.peers.get_mut(&from).is_some_and(|p| p.said.takes(key, now)) {
            self.tell_var_changed(key);
        }
    }

    fn show_gear(&mut self, from: SocketAddr, handles: &[u16]) {
        for handle in handles {
            self.relay_reliable(from, COMPONENT_EVENT, &component_event(EV_GEAR_SHOW, OBJECT_MODULE, *handle, FILTER_ALL_ALT), true);
        }
    }

    /// Station `index`'s bit is cleared: its gun is on the stand again.
    pub(super) fn fixture_stand_freed(&mut self, index: u32) {
        let stand = self.fixtures.as_ref().and_then(|f| f.file.stands.get(index as usize)).copied();
        for key in stand.into_iter().flat_map(|s| [s.1, s.2]) {
            self.write_server_var(key, ON_STAND.into(), LOW_HALF);
        }
    }

    /// Before the scripts run: what happened to the breakables since, for them and in the variables.
    pub(super) fn fixtures_frame(&mut self) {
        let Some(live) = self.fixtures.as_mut() else { return };
        let (file, show) = (live.file.clone(), std::mem::take(&mut live.show_again));
        if show {
            self.show_gear(SocketAddr::from(([0, 0, 0, 0], 0)), &file.gear);
        }
        self.repair_for_new_round();
        let Some(mut told) = self.gear.told_barriers.take() else { return };
        for (handle, by, what) in told.drain(..) {
            let Some(b) = file.breakables.iter().find(|b| b.handle == handle) else { continue };
            let state = match what {
                Told::Killed => Some(1),
                Told::Respawned => Some(0),
                Told::Damaged | Told::ShieldGone => None,
            };
            if let Some(live) = self.fixtures.as_mut().filter(|_| state.is_none()) {
                live.hit_by.insert(handle, self.gear.slot_of(&by));
            }
            if let Some(((key, raw), state)) = b.var.zip(state) {
                self.write_server_var(key, raw[state].into(), LOW_HALF);
            }
            if b.actor != Event::NOBODY {
                steps_damage::tell(self, b.actor, what);
            }
        }
        self.gear.told_barriers = Some(told);
    }

    /// Every wall is whole again, as each does by its own script in the game.
    fn repair_for_new_round(&mut self) {
        let now = self.scripts.now();
        let due = |f: &&mut Live| f.new_round && f.repaired.is_none_or(|t| now.saturating_duration_since(t) >= BETWEEN_REPAIRS);
        let Some(live) = self.fixtures.as_mut().filter(due) else { return };
        (live.new_round, live.repaired) = (false, Some(now));
        for (from, o) in self.gear.restore_barriers() {
            self.send_gear(from, o);
        }
    }

    /// The handle of the breakable with this name, for the steps about damage.
    pub(super) fn breakable(&self, actor: u64) -> Option<u16> {
        let list = &self.fixtures.as_ref()?.file.breakables;
        list.iter().find(|b| b.actor == actor && actor != Event::NOBODY).map(|b| b.handle)
    }

    /// Who last hit it. All bits set: nobody yet.
    pub(super) fn breakable_hit_by(&self, handle: u16) -> u32 {
        self.fixtures.as_ref().and_then(|f| f.hit_by.get(&handle)).copied().unwrap_or(u32::MAX)
    }

    /// States of moving objects from a player's game. False: none of them is a loose object of the map file. As in the
    /// lobby only its owner's count, whatever generation they carry, and go on under the server's.
    pub(super) fn loose_objects(&mut self, from: SocketAddr, key: u64, d: &[u8]) -> bool {
        let Some(live) = self.fixtures.as_ref() else { return false };
        if d.get(..4).is_none_or(|o| o == [0xff; 4]) || live.file.loose.is_empty() {
            return false;
        }
        let set = u32_at(d, 4);
        let mut records = props::records(d);
        if !records.iter().any(|r| live.level_of(set, props::entry_of(r).into()).is_some()) {
            return false;
        }
        let Some(slot) = self.peers.get(&from).and_then(|p| p.slot) else { return true };
        let (before, now, mut stamped) = (records.len(), Instant::now(), false);
        records.retain_mut(|r| {
            let entry = u32::from(props::entry_of(r));
            if self.fixtures.as_ref().is_none_or(|f| f.level_of(set, entry).is_none()) {
                return true;
            }
            self.loose_taken_unasked(from, slot, set, r);
            let Some(touch) = self.touch.get(&(set.into(), entry)).copied() else { return false };
            let mine = touch.owner != u32::MAX && (touch.owner & 0xffff) as usize == slot && self.handle_present(touch.owner);
            if !mine {
                return false;
            }
            // As in the lobby: whether another player may take it depends on it.
            let now_us = self.frame_us;
            if let Some(touch) = self.touch.get_mut(&(set.into(), entry)) {
                touch.saw(d.get(8..16).map_or(0, |b| u64::from_le_bytes(b.try_into().expect("8"))), props::held(r), props::place(r), now_us);
            }
            stamped |= props::generation_of(r) != touch.generation;
            props::set_generation(r, touch.generation);
            if let Some((loose, walls)) = self.loose_and_walls() {
                loose.observe(from, set, r, walls, now);
            }
            self.other_disc_touched(set, entry, touch.owner, props::held(r));
            self.other_disc_state(set, entry, touch.owner, u32_at(d, 8));
            true
        });
        if records.is_empty() {
            return true;
        }
        // The disc goes out self-contained, alone (`on_disc_state`) or among others.
        let disc = self.fixtures.as_ref().and_then(|f| f.file.disc);
        let whole = records.iter().any(|r| disc == Some((set, props::entry_of(r))));
        if stamped || records.len() != before {
            self.relay_mailbox_mode(from, PHYSICS, key, &props::message_of(d, &records), whole);
        } else {
            self.relay_mailbox_mode(from, PHYSICS, key, d, whole);
        }
        true
    }

    /// The same on a map with the lobby's own rules, where this server moves none of the file's objects (`Fixtures`):
    /// it only keeps back what others than an object's owner send of it. Passed on, the states the owner before had on
    /// their way took it back out of the new one's hand in his own game.
    pub(super) fn lobby_map_objects(&mut self, from: SocketAddr, key: u64, d: &[u8]) -> bool {
        let Some(map) = self.map.as_ref().filter(|_| self.fixtures.is_none()) else { return false };
        let Some(slot) = self.peers.get(&from).and_then(|p| p.slot) else { return false };
        if d.get(..4).is_none_or(|o| o == [0xff; 4]) {
            return false;
        }
        let set = u32_at(d, 4);
        let all = props::records(d);
        let mut kept = all.clone();
        kept.retain_mut(|r| {
            let entry = u32::from(props::entry_of(r));
            let touch = self.touch.get(&(set.into(), entry)).filter(|t| t.owner != u32::MAX && self.handle_present(t.owner));
            let Some(touch) = touch.filter(|_| map.map().names_loose(set, entry)) else { return true };
            props::set_generation(r, touch.generation);
            (touch.owner & 0xffff) as usize == slot
        });
        if kept == all {
            return false;
        }
        if !kept.is_empty() {
            self.relay_mailbox(from, PHYSICS, key, &props::message_of(d, &kept));
        }
        true
    }

    /// A game moves only what it was granted. If nobody asked for this object and its sender was granted another one of its
    /// level, the grant was for a number the map file doesn't give it (`Alias`): the states go on to the others as they
    /// come, and he has it.
    fn loose_taken_unasked(&mut self, from: SocketAddr, slot: usize, set: u32, r: &props::Record) {
        let (entry, generation) = (u32::from(props::entry_of(r)), props::generation_of(r));
        let Some(p) = self.peers.get(&from) else { return };
        let sender = slot as u32 | u32::from(p.generation.unwrap_or(p.genidx)) << 16;
        let known = self.touch.get(&(set.into(), entry));
        if known.is_some_and(|t| !t.by_states || t.owner == sender) || self.loose_locked(set, entry) {
            return;
        }
        let granted = |((level, _), t): (&(u64, u32), &TouchEntry)| *level == u64::from(set) && t.owner == sender && !t.by_states;
        if !self.touch.iter().any(granted) {
            return;
        }
        self.touch.insert((set.into(), entry), TouchEntry { by_states: true, ..TouchEntry::new(sender, generation) });
        if let Some((loose, _)) = self.loose_and_walls() {
            loose.on_grant(from, set, entry, generation, Instant::now());
        }
    }

    /// The server's answer to a touch of a loose object was yes. `to`: its new owner, or None when he lets it go.
    pub(super) fn loose_granted(&mut self, from: SocketAddr, taken: bool, set: u32, entry: u32, generation: u8) {
        if self.fixtures.as_ref().is_none_or(|f| f.level_of(set, entry).is_none()) {
            return;
        }
        let owner = self.touch.get(&(set.into(), entry)).filter(|_| taken).map_or(u32::MAX, |t| t.owner);
        let Some((loose, walls)) = self.loose_and_walls() else { return };
        if taken {
            loose.on_grant(from, set, entry, generation, Instant::now());
        } else {
            loose.on_release(from, set, entry, generation, walls, Instant::now());
        }
        self.other_disc_touched(set, entry, owner, false);
    }

    pub(super) fn loose_forget(&mut self, who: SocketAddr) {
        if let Some((loose, walls)) = self.loose_and_walls() {
            loose.forget(who, walls, Instant::now());
        }
        self.loose_taken_back();
    }

    pub(super) fn loose_taken_back(&mut self) {
        let Some(live) = self.fixtures.as_mut() else { return };
        let back: Vec<_> = live.loose.take_back().collect();
        for (set, entry, generation) in back {
            let key = (set.into(), entry);
            let (seen, by_states) = self.touch.get(&key).map_or((u32::MAX, false), |t| (t.owner, t.by_states));
            self.touch.insert(key, TouchEntry { seen, by_states, ..TouchEntry::new(u32::MAX, generation) });
            self.other_disc_touched(set, entry, u32::MAX, false);
        }
    }

    /// Whether the disc or the payload in `body` goes out with the loose objects of its level.
    pub(super) fn loose_carries(&mut self, body: &[u8]) -> bool {
        let Some(live) = self.fixtures.as_mut() else { return false };
        match (u32_at(body, 4), live.file.disc) {
            (DISC_OBJECT_ID, Some((set, entry))) => live.loose.send_along(set, Some(entry), body),
            (DISC_OBJECT_ID, None) => false,
            (set, _) => live.loose.send_along(set, None, body),
        }
    }

    /// The loose objects nobody has: flown on, and sent like the lobby's.
    pub(super) fn loose_frame(&mut self, frame: u64, now_us: u64) {
        if self.fixtures.as_ref().is_none_or(|f| f.file.loose.is_empty()) {
            return;
        }
        let at = wire_instant(now_us);
        if let Some((loose, walls)) = self.loose_and_walls() {
            loose.step(walls, at, Instant::now(), PROP_TAKEBACK.load(std::sync::atomic::Ordering::Relaxed));
        }
        self.loose_taken_back();
        self.other_discs_fly();
        let slot = now_us * PROPS_HZ / 1_000_000;
        if self.props_slot.replace(slot) == Some(slot) {
            return;
        }
        let server_disc = self.arena.server_disc;
        let (Some(live), peers) = (self.fixtures.as_mut(), &mut self.peers) else { return };
        let disc_set = live.file.disc.filter(|_| server_disc).map(|(set, _)| set);
        live.loose.broadcast(frame, now_us, |key, body| {
            let whole = disc_set == Some(u32_at(body, 4));
            for p in peers.values_mut().filter(|p| p.stage == Stage::Joined) {
                if whole {
                    p.t.queue_mailbox_whole(PHYSICS, key, body);
                } else {
                    p.t.queue_mailbox(PHYSICS, key, body);
                }
            }
        });
    }
}

fn u32_at(d: &[u8], at: usize) -> u32 {
    d.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or_default()))
}
