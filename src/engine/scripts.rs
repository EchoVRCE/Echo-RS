//! A map file's scripts in the match loop (`crates/echo-script` runs them).
//!
//! A session without scripts pays one check a frame. With them, each frame:
//! what happened since the last one goes in as events, the scripts run, and
//! what they asked of the server's rules is done after they have finished.
//!
//! They run beside the server's built-in rules, in place of some of them, or
//! alone, as the map's mode says. With [`Scripts::silent`] they run on the
//! same events as the built-in rules and nothing of theirs reaches a player,
//! to compare the two.
//!
//! # Adding steps
//!
//! What scripts can do on this server is the sum of the `steps_*.rs` files,
//! one for each kind of thing. Each has these parts, or those of them it needs:
//!
//! - `steps()`: its rows, a name, the inputs in the order the method reads
//!   them, and the method. A step gets the whole [`Session`] and may send and
//!   change what it likes there, unless `silent`; it never waits, and never
//!   panics on an input. An input that isn't listed makes a file that sets
//!   it refused, so list only what the method honours.
//! - `State`: what it keeps between frames, in [`Scripts::state`]. Made for
//!   every session, so empty until used.
//! - `before`: what the server knows and the scripts are to hear
//!   ([`Session::tell_scripts`]), just before they run.
//! - `after`: what goes out once they have run.
//!
//! Players are actors to the scripts: [`player_actor`], [`Session::player_slot`].
//! What kind of match it is: [`Session::kind`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use echo_script::{Event, Host, HostStep, Limits, Map, symbol};
use echo_server_map::{ServerMap, VarType};
use tracing::{info, warn};

use super::super::map_file::{ScriptStart, one_line};
use super::super::script_gate::{self, Gate};
use super::*;

mod script_match;
mod combat_script;
mod event_senders;
mod flying;
mod more_discs;
mod requests;
mod script_events;
mod steps_actors;
mod steps_angles;
mod steps_bits;
mod steps_blackboard;
mod steps_guns;
mod steps_hold;
mod steps_left_out;
mod steps_players_only;
mod steps_lists;
mod steps_hits;
mod steps_lobby_member;
mod steps_lobby_owner;
mod steps_magazines;
mod steps_maths;
mod steps_more_match;
mod steps_more_players;
mod steps_capture;
mod steps_core;
pub(super) mod steps_damage;
mod steps_heal;
mod steps_modifiers;
mod steps_sensors;
mod steps_elsewhere;
mod steps_expr;
mod steps_objective;
mod steps_objects;
mod steps_own;
mod steps_payload;
mod steps_physics;
mod steps_places;
mod steps_players;
mod steps_pushes;
mod steps_select;
mod steps_sources;
#[cfg(test)]
mod steps_table;
mod steps_turns;
mod steps_tethers;
mod steps_track_movers;
mod steps_turrets;
mod steps_values;
mod steps_weapons;
#[cfg(test)]
mod whole_match;

pub use script_events::{InLevel, Noticed, Told};

/// The most a frame's scripts may take. The rest of their work waits for the next.
const FRAME_TIME: Duration = Duration::from_millis(4);
/// Units of work for each triangle or cell a search of the map's walls looks at.
const UNITS_A_LOOK: u32 = 2;
/// Events and requests that may wait while the scripts run.
const MOST_HEARD: usize = 1024;
const MOST_REQUESTS: usize = 64;
/// Told once for each level of the map, whose hash comes with it. A server has them all from the start.
const LEVEL_ON: u64 = symbol("delegate_ongamespaceenabled");

/// What the step files keep between frames.
#[derive(Default)]
pub struct State {
    own: steps_own::State,
    expr: steps_expr::State,
    blackboard: steps_blackboard::State,
    bits: steps_bits::State,
    lists: steps_lists::State,
    pub(super) players: steps_players::State,
    objects: steps_objects::State,
    physics: steps_physics::State,
    damage: steps_damage::State,
    weapons: steps_weapons::State,
    guns: steps_guns::State,
    magazines: steps_magazines::State,
    objective: steps_objective::State,
    discs: more_discs::State,
    combat: combat_script::State,
    capture: steps_capture::State,
    heal: steps_heal::State,
    modifiers: steps_modifiers::State,
    sensors: steps_sensors::State,
    payload: steps_payload::State,
    lobby_member: steps_lobby_member::State,
    turrets: steps_turrets::State,
    track_movers: steps_track_movers::State,
    /// The map's names that only stand for objects, and what each stands for as the match begins.
    aliases: Vec<(u64, u64)>,
    pub(super) lobby_owner: steps_lobby_owner::State,
    more_players: steps_more_players::State,
    values: steps_values::State,
    places: steps_places::State,
    hold: steps_hold::State,
}

#[derive(Default)]
pub struct Scripts {
    /// The map has scripts. The only thing looked at when it hasn't.
    pub on: bool,
    /// For comparison only: no step may send anything or change the match.
    pub silent: bool,
    /// Not here while they run: then what they cause waits in `heard` and `requests`.
    map: Option<Box<Map<Session>>>,
    /// Network handle of the object each row of scripts sits on.
    handles: Vec<u16>,
    levels: Vec<u64>,
    pub vars: NetVars,
    pub state: State,
    heard: Vec<Event>,
    /// What the players last did, by slot, and which slots were stunned since the scripts last ran.
    deeds: [Option<(u64, steps_players::Deeds)>; MAX_SLOTS],
    stunned: u32,
    /// The disc's zone for each goal.
    disc_zones: Vec<usize>,
    /// From players' games, to be handed out a few in each frame.
    said: VecDeque<Event>,
    said_too_much: bool,
    /// Events of the server's that players' games sent, named in the log once each.
    refused: Vec<u64>,
    gate: Gate,
    times: Times,
    /// Variables of the built-in rules that changed since the scripts last ran, by the session's names.
    pub of_rules: Vec<u64>,
    /// Counts new values of those, of objects' own variables and of who is held back.
    pub rules_version: u64,
    /// Somebody came, left, or has another name for the scripts.
    players_changed: bool,
    requests: Vec<u64>,
    players_back: Option<Instant>,
    /// When the arena's scoreboard gets its next numbers.
    stats_due: Option<Instant>,
    celebrates: Option<script_events::Celebration>,
    began: Option<Instant>,
    frames: u64,
    /// When this frame's scripts put the rest off to the next. It never ends a match: a busy PC is no fault of the map.
    until: Option<Instant>,
    late: Late,
    /// The time that this server frame's states are stamped with.
    pub(super) stamp: Option<Instant>,
    /// The time in a test that moves it on itself.
    #[cfg(test)]
    clock: Option<Instant>,
}

impl Scripts {
    pub(super) fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(clock) = self.clock {
            return clock;
        }
        Instant::now()
    }

    /// What moves by the clock is moved up to here, so that it fits the time its state is stamped with.
    pub(super) fn frame_time(&self) -> Instant {
        #[cfg(test)]
        if let Some(clock) = self.clock {
            return clock;
        }
        self.stamp.unwrap_or_else(Instant::now)
    }
}

/// `--script-times`.
static LOG_TIMES: AtomicBool = AtomicBool::new(false);

pub fn log_times(on: bool) {
    LOG_TIMES.store(on, Ordering::Relaxed);
}

/// What the scripts took since the last line in the log.
#[derive(Default)]
struct Times {
    since: Option<Instant>,
    frames: u32,
    all: Duration,
    longest: Duration,
}

/// The frames whose time wasn't enough for all scripts, since the last line in the log. The rest is said when the match ends.
#[derive(Default)]
struct Late {
    lobby: Uuid,
    frames: u32,
    longest: Duration,
    /// The one that was cut off in the longest of them.
    script: String,
    said: Option<Instant>,
}

impl Late {
    fn note(&mut self, lobby: Uuid, script: &str, took: Duration, now: Instant) {
        (self.lobby, self.frames) = (lobby, self.frames + 1);
        if took >= self.longest {
            (self.longest, self.script) = (took, crate::engine::map_file::one_line(script));
        }
        if self.said.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(60)) {
            self.say();
            self.said = Some(now);
        }
    }

    fn say(&mut self) {
        if self.frames > 0 {
            let ms = self.longest.as_secs_f32() * 1e3;
            warn!(lobby = %self.lobby, script = self.script, frames = self.frames, longest_ms = format_args!("{ms:.1}"), "no time for all of the map's scripts in one frame: this one was cut off, the rest runs in the next");
            (self.frames, self.longest) = (0, Duration::ZERO);
        }
    }
}

impl Drop for Late {
    fn drop(&mut self) {
        self.say();
    }
}

/// What a game type is, as the game itself answers it (`R15NetGameTypeExpression`): several of these at once, and none
/// for a game type it doesn't know. The same map plays by other rules in each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kind(u16);

impl Kind {
    pub const SOCIAL: u16 = 1;
    pub const ARENA: u16 = 1 << 1;
    pub const COMBAT: u16 = 1 << 2;
    pub const PUBLIC: u16 = 1 << 3;
    pub const PRIVATE: u16 = 1 << 4;
    /// Neither public nor private.
    pub const TOURNAMENT: u16 = 1 << 5;
    /// With computer players; one of the next three with it.
    pub const AI: u16 = 1 << 6;
    pub const PUBLIC_AI: u16 = 1 << 7;
    pub const PRACTICE_AI: u16 = 1 << 8;
    pub const PRIVATE_AI: u16 = 1 << 9;
    pub const FIRST_MATCH: u16 = 1 << 10;
    pub const TUTORIAL: u16 = 1 << 11;
    pub const DEMO: u16 = 1 << 12;

    pub fn of(mode: u64) -> Kind {
        const KINDS: [(u64, u16); 20] = [
            (symbol("echo_arena"), Kind::ARENA | Kind::PUBLIC),
            (symbol("echo_arena_private"), Kind::ARENA | Kind::PRIVATE),
            (symbol("echo_arena_tournament"), Kind::ARENA | Kind::TOURNAMENT),
            (symbol("echo_arena_public_ai"), Kind::ARENA | Kind::PUBLIC | Kind::AI | Kind::PUBLIC_AI),
            (symbol("echo_arena_practice_ai"), Kind::ARENA | Kind::AI | Kind::PRACTICE_AI),
            (symbol("echo_arena_private_ai"), Kind::ARENA | Kind::PRIVATE | Kind::AI | Kind::PRACTICE_AI | Kind::PRIVATE_AI),
            (symbol("echo_arena_first_match"), Kind::ARENA | Kind::AI | Kind::PRACTICE_AI | Kind::FIRST_MATCH),
            (symbol("echo_arena_npe"), Kind::ARENA | Kind::PRIVATE | Kind::TUTORIAL),
            (symbol("echo_demo"), Kind::ARENA | Kind::PRIVATE | Kind::DEMO),
            (symbol("echo_demo_public"), Kind::ARENA | Kind::PUBLIC | Kind::DEMO),
            (symbol("echo_combat"), Kind::COMBAT | Kind::PUBLIC),
            (symbol("echo_combat_private"), Kind::COMBAT | Kind::PRIVATE),
            (symbol("echo_combat_tournament"), Kind::COMBAT | Kind::TOURNAMENT),
            (symbol("echo_combat_public_ai"), Kind::COMBAT | Kind::PUBLIC | Kind::AI | Kind::PUBLIC_AI),
            (symbol("echo_combat_practice_ai"), Kind::COMBAT | Kind::AI | Kind::PRACTICE_AI),
            (symbol("echo_combat_private_ai"), Kind::COMBAT | Kind::PRIVATE | Kind::AI | Kind::PRACTICE_AI | Kind::PRIVATE_AI),
            (symbol("echo_combat_first_match"), Kind::COMBAT | Kind::AI | Kind::PRACTICE_AI | Kind::FIRST_MATCH),
            (symbol("social_2.0"), Kind::SOCIAL | Kind::PUBLIC),
            (symbol("social_2.0_private"), Kind::SOCIAL | Kind::PRIVATE),
            (symbol("social_2.0_npe"), Kind::SOCIAL | Kind::PUBLIC | Kind::TUTORIAL),
        ];
        Kind(KINDS.iter().find(|(m, _)| *m == mode).map_or(0, |k| k.1))
    }

    /// `what`: one of the constants.
    pub fn is(self, what: u16) -> bool {
        self.0 & what != 0
    }
}

/// So many scripts `--script-times` names each second.
const MOST_NAMED: usize = 12;

impl Host for Session {
    fn steps() -> &'static [HostStep<Session>] {
        static STEPS: OnceLock<Vec<HostStep<Session>>> = OnceLock::new();
        STEPS.get_or_init(|| {
            [
                steps_own::steps(),
                steps_expr::steps(),
                steps_elsewhere::steps(),
                steps_blackboard::steps(),
                steps_bits::steps(),
                steps_lists::steps(),
                steps_maths::steps(),
                steps_players::steps(),
                steps_objects::steps(),
                steps_physics::steps(),
                steps_damage::steps(),
                steps_weapons::steps(),
                steps_guns::steps(),
                steps_magazines::steps(),
                steps_objective::steps(),
                steps_capture::steps(),
                steps_heal::steps(),
                steps_modifiers::steps(),
                steps_sensors::steps(),
                steps_payload::steps(),
                steps_lobby_member::steps(),
                steps_tethers::steps(),
                steps_turrets::steps(),
                steps_track_movers::steps(),
                steps_lobby_owner::steps(),
                steps_hits::steps(),
                steps_pushes::steps(),
                steps_select::steps(),
                steps_turns::steps(),
                steps_more_players::steps(),
                steps_values::steps(),
                steps_places::steps(),
                steps_angles::steps(),
                steps_hold::steps(),
                steps_players_only::steps(),
                steps_more_match::steps(),
                steps_core::steps(),
                steps_actors::steps(),
            ]
            .into_iter()
            .flatten()
            .map(steps_sources::mark)
            .collect()
        })
    }

    fn version(&mut self, source: u8) -> u64 {
        steps_sources::version(self, source)
    }

    fn out_of_time(&mut self) -> bool {
        self.scripts.gate.sweep(&mut self.fleet_out);
        self.scripts.until.is_some_and(|t| self.scripts.now() >= t)
    }

    fn extra_work(&mut self) -> u32 {
        let looked = self.gear.map_walls.as_mut().map_or(0, |walls| walls.looked());
        self.scripts.state.objects.take_work().saturating_add(looked * UNITS_A_LOOK)
    }

    fn sent(&mut self, event: &Event) {
        self.request(event.name);
    }
}

/// `--script-steps`: one line for each step and answer, as the editor's list of servers has them. An input `*` stands for
/// any.
pub fn list_steps() -> String {
    let line = |s: &HostStep<Session>| {
        let any = s.takes_any_input().then_some("*");
        let inputs: Vec<_> = s.inputs.iter().copied().chain(any).collect();
        format!("{}\t{}\t{}\t{}\n", env!("CARGO_PKG_VERSION"), s.name, s.output, inputs.join(","))
    };
    let own = echo_script::OWN_STEPS.iter().map(|(name, output, inputs)| format!("{}\t{name}\t{output}\t{}\n", env!("CARGO_PKG_VERSION"), inputs.join(",")));
    Session::steps().iter().map(line).chain(own).collect()
}

const PLAYER: u64 = 0x504c_4159_0000_0000;

/// A player as the scripts see him: "PLAY", then the slot's generation and the slot, so that whoever takes his place
/// later is somebody else.
pub fn player_actor(slot: usize, generation: u16) -> u64 {
    PLAYER | u64::from(generation) << 16 | (slot as u64 & 0xffff)
}

impl Session {
    pub(super) fn kind(&self) -> Kind {
        Kind::of(self.info.mode)
    }

    /// The slot of the player `actor`, if he is still there.
    pub(super) fn player_slot(&self, actor: u64) -> Option<usize> {
        let slot = (actor & 0xffff) as usize;
        let player = self.peers.get(&self.slot_addr.get(slot).copied().flatten()?)?;
        (actor == player_actor(slot, player.generation.unwrap_or(player.genidx))).then_some(slot)
    }

    /// The actor a message means by `slot | generation << 16`.
    pub(super) fn actor_of(&self, origin: u32) -> u64 {
        if origin == u32::MAX { Event::NOBODY } else { PLAYER | u64::from(origin) }
    }

    /// Starts the scripts of the session's map file, if it has some for this game type, and forgets those of the level
    /// before.
    pub(super) fn start_scripts(&mut self) {
        self.scripts = Scripts::default();
        self.gear.map_turrets.clear();
        self.fixtures = self.map.as_ref().and_then(|m| m.fixtures(self.info.mode)).map(fixtures::Live::new);
        let Some(file) = self.map.clone() else { return };
        let Some(ScriptStart { rows, handles, levels, vars }) = file.scripts(self.info.mode) else { return };
        let (seed, count) = (rand::random::<u64>().max(1), rows.len());
        let mut state = State {
            bits: steps_bits::State::of_file(file.map()),
            lists: steps_lists::State::of_file(file.map()),
            expr: steps_expr::State::of_file(file.map()),
            sensors: steps_sensors::State::of_file(&file.map().scripts.values),
            track_movers: steps_track_movers::State::of_file(&file.map().scripts.values),
            aliases: steps_actors::aliases(&file.map().scripts.values),
            turrets: steps_turrets::State::of_file(&file.map().scripts.values, |object| self.breakable(object)),
            guns: steps_guns::State::of_file(&file.map().scripts.values),
            blackboard: steps_blackboard::State::of_file(file.map()),
            ..State::default()
        };
        let map = Map::new(rows, seed, Limits::default()).map_err(|p| p.text);
        match map.and_then(|map| steps_objects::start(&mut state.objects, file.map()).map(|()| map)) {
            Ok(mut map) => {
                state.aliases.iter().for_each(|(alias, object)| map.stands_for(*alias, *object));
                map.owns_the_end = file.flow(self.info.mode) == Some(Flow::Scripts);
                if map.owns_the_end {
                    state.capture = steps_capture::State::of_file(file.map(), |handle| file.object_at(handle));
                    state.payload = steps_payload::State::of_file(file.map(), |handle| file.object_at(handle));
                }
                info!(lobby = %self.info.lobby, scripts = count, seed, "the map's scripts start");
                for level in &file.map().levels {
                    map.event(Event::new(LEVEL_ON, level.level));
                }
                self.scripts = Scripts { on: true, map: Some(Box::new(map)), handles, levels, vars: NetVars::new(vars), state, ..Scripts::default() };
                self.begin_with_host_rules();
                more_discs::start(self);
                steps_objects::watch_discs(self);
                steps_places::start(self);
                steps_guns::start(self);
            }
            Err(problem) => warn!(lobby = %self.info.lobby, "the map's scripts can't start: {}", one_line(&problem)),
        }
    }

    /// An event of the server's own rules, for the scripts too: `module`, a part of the object with this handle, sent it.
    pub(super) fn tell_of_rules(&mut self, name: u64, handle: u16, module: u64) {
        if self.scripts.on {
            self.pass_to_scripts(Event { module, ..Event::about(name, self.object_at(handle)) });
        }
    }

    /// Something happened on the server that a script may listen to. The event has a name of the server's, one that no
    /// player's game can say.
    pub(super) fn tell_scripts(&mut self, event: Event) {
        debug_assert!(event_senders::only_the_server_says(event.name), "{:#018x} isn't in the list", event.name);
        self.pass_to_scripts(event);
    }

    /// The same for an event with a name of the map's or of its scripts.
    pub(super) fn pass_to_scripts(&mut self, event: Event) {
        if !self.scripts.on {
            return;
        }
        match &mut self.scripts.map {
            Some(map) => map.event(event),
            None if self.scripts.heard.len() < MOST_HEARD => self.scripts.heard.push(event),
            None => script_gate::event_dropped(),
        }
    }

    /// The same for an event a player's game sent: he is its sender. Whoever sends too many loses his own. False: it isn't
    /// his to say, and nobody else is to hear it.
    pub(super) fn tell_scripts_from_player(&mut self, from: SocketAddr, name: u64, handle: u16, module: u64) -> bool {
        if event_senders::only_the_server_says(name) || steps_payload::refuses(self, name) {
            if !self.scripts.refused.contains(&name) {
                self.scripts.refused.push(name);
                info!(lobby = %self.info.lobby, %from, name = format_args!("{name:#018x}"), "a player's game sends an event that only the server's own scripts may raise: ignored (said once for each event)");
            }
            return false;
        }
        if !event_senders::a_player_may_say(name, self.info.level, self.kind()) || steps_objects::a_zone_says(self, name) {
            // Other players' games may still want it: they show things the scripts here have no part in.
            return true;
        }
        if steps_payload::answered(self, name) {
            return true;
        }
        let object = self.object_at(handle);
        let Some(p) = self.peers.get_mut(&from) else { return true };
        let Some(slot) = p.slot else { return true };
        let event = Event { name, object, module, sender: player_actor(slot, p.generation.unwrap_or(p.genidx)) };
        if !self.scripts.map.as_ref().is_some_and(|map| map.hears(&event)) {
            return true;
        }
        if p.said.takes(name, self.scripts.now()) {
            in_turn(&mut self.scripts.said, event);
        } else if !std::mem::replace(&mut self.scripts.said_too_much, true) {
            warn!(lobby = %self.info.lobby, slot, "a player's game sends more events than the map's scripts hear from one: the rest is dropped");
        }
        true
    }

    /// What the scripts would hear in the next frame. They don't run after this.
    #[cfg(test)]
    pub(super) fn told_to_scripts(&mut self) -> Vec<Event> {
        self.scripts.map = None;
        script_events::before(self);
        std::mem::take(&mut self.scripts.heard)
    }

    /// One frame of the scripts on a clock of their own, however slow the PC is.
    #[cfg(test)]
    pub(super) fn next_script_frame(&mut self) {
        self.scripts.clock = Some(self.scripts.now() + Duration::from_micros(1_000_000 / frame_hz() + 1));
        self.new_looks();
        self.run_scripts();
    }

    /// The object with this network handle, as the scripts know it.
    pub(super) fn object_at(&self, handle: u16) -> u64 {
        self.map.as_ref().and_then(|m| m.object_at(handle)).unwrap_or(Event::NOBODY)
    }

    /// The handle of the object row `script` of the scripts sits on.
    pub(super) fn script_handle(&self, script: usize) -> u16 {
        self.scripts.handles.get(script).copied().unwrap_or(0x0fff)
    }

    /// The level that object lies in.
    pub(super) fn script_level(&self, script: usize) -> u64 {
        self.scripts.levels.get(script).copied().unwrap_or(Event::NOBODY)
    }

    /// A new frame for all searches of a custom map's walls.
    pub(super) fn new_looks(&mut self) {
        if self.gear.map_walls.as_mut().is_some_and(|walls| walls.new_frame()) {
            warn!(lobby = %self.info.lobby, "the map has more walls in one place than can be searched in a frame: shots and blasts pass through some, and the disc waits (said once)");
        }
    }

    /// The scripts' part of a server frame.
    pub(super) fn scripts_frame(&mut self) {
        if !LOG_TIMES.load(Ordering::Relaxed) {
            return self.run_scripts();
        }
        let began = Instant::now();
        self.run_scripts();
        let took = began.elapsed();
        let times = &mut self.scripts.times;
        times.frames += 1;
        times.all += took;
        times.longest = times.longest.max(took);
        if times.since.get_or_insert(began).elapsed() >= Duration::from_secs(1) {
            let us = |t: Duration| t.as_secs_f64() * 1e6;
            let (avg, max) = (us(times.all) / f64::from(times.frames), us(times.longest));
            info!("script times: session={} frames={} avg_us={avg:.2} max_us={max:.2} scripts={}", self.info.lobby, times.frames, self.scripts.handles.len());
            self.scripts.times = Times::default();
            for (name, row, turns, work) in self.scripts.map.as_mut().map_or_else(Vec::new, |map| map.busiest(MOST_NAMED)) {
                debug!("script work: session={} script={name} row={row} turns={turns} work={work}", self.info.lobby);
            }
        }
    }

    /// The frames due by the clock since the last call (at most a second's worth after a stall).
    pub(super) fn run_scripts(&mut self) {
        let Some(mut map) = self.scripts.map.take() else { return };
        let (now, hz) = (self.scripts.now(), frame_hz());
        let began = *self.scripts.began.get_or_insert(now);
        let due = now.duration_since(began).as_micros() as u64 * hz / 1_000_000 + 1;
        self.scripts.frames = self.scripts.frames.max(due.saturating_sub(hz));
        self.scripts.until = Some(now + FRAME_TIME);
        script_events::before(self);
        // What players' messages caused since the last frame isn't the scripts' doing.
        self.extra_work();
        let mut end = None;
        let calm = self.is_calm(due);
        let unseen = calm && steps_objects::settled(self);
        if calm {
            if !unseen {
                steps_objects::before(self);
            }
            if self.scripts_rest(&map, due) {
                let work = self.extra_work();
                map.charge(work, || self.scripts.state.objects.objects.who_hung_most());
                for event in self.scripts.heard.drain(..) {
                    map.event(event);
                }
                let last = std::mem::replace(&mut self.scripts.frames, due);
                steps_objects::move_and_carry(self, (due - last).max(1));
                end = map.frame((due * 1_000_000 / hz) as i64, self);
                self.note_late(&map, now);
                if end.is_none() {
                    self.scripts.map = Some(map);
                    self.follow_combat_script();
                    return;
                }
            }
        }
        if let Some(walls) = &mut self.gear.map_walls {
            walls.scripts_begin();
        }
        self.open_gate();
        steps_own::before(self);
        steps_players::before(self);
        if !calm || unseen {
            steps_objects::before(self);
        }
        steps_physics::before(self);
        steps_damage::before(self);
        steps_weapons::before(self);
        steps_objective::before(self);
        steps_capture::before(self);
        steps_modifiers::before(self);
        steps_heal::before(self);
        steps_sensors::before(self);
        steps_payload::before(self);
        steps_turrets::before(self);
        steps_track_movers::before(self);
        let work = self.extra_work();
        map.charge(work, || self.scripts.state.objects.objects.who_hung_most());
        let at_once = script_gate::said_in_a_frame(MAX_SLOTS, hz);
        let last = self.scripts.frames;
        while self.scripts.frames < due && end.is_none() {
            for event in self.scripts.heard.drain(..) {
                map.event(event);
            }
            let said = self.scripts.said.len().min(at_once);
            for event in self.scripts.said.drain(..said) {
                map.player_event(event);
            }
            self.scripts.frames += 1;
            end = map.frame((self.scripts.frames * 1_000_000 / hz) as i64, self);
            self.note_late(&map, now);
        }
        for event in self.scripts.heard.drain(..) {
            map.event(event);
        }
        for news in map.news() {
            let map = self.map.as_ref().map_or("", |m| m.map().name.as_str());
            warn!(lobby = %self.info.lobby, map, "{}", crate::engine::map_file::one_line(&news));
        }
        self.scripts.map = Some(map);
        if let Some(walls) = &mut self.gear.map_walls {
            walls.scripts_done();
        }
        for name in std::mem::take(&mut self.scripts.requests) {
            self.answer_request(name);
        }
        self.players_back();
        self.follow_script_match();
        self.follow_combat_script();
        steps_own::after(self);
        steps_players::after(self);
        steps_objects::after(self, (self.scripts.frames - last).max(1));
        steps_physics::after(self);
        steps_damage::after(self);
        steps_weapons::after(self);
        steps_objective::after(self);
        steps_lobby_owner::after(self);
        self.close_gate();
        if let Some(end) = end {
            warn!(lobby = %self.info.lobby, ?end, silent = self.scripts.silent, "the map's scripts can't go on");
            let silent = self.scripts.silent;
            steps_weapons::give_back(self);
            self.scripts = Scripts::default();
            if !silent {
                self.send_event(EV_RETURN_TO_LOBBY, MOD_MATCH);
                self.public_match_over();
            }
        } else if std::mem::take(&mut self.scripts.state.players.ends) {
            // Not from the step itself: what scripts sent before could have used up a player's share, and the event is lost.
            self.end_for_spectators(Instant::now());
        }
    }

    fn note_late(&mut self, map: &Map<Session>, began: Instant) {
        if let Some(script) = map.cut_off() {
            let now = self.scripts.now();
            self.scripts.late.note(self.info.lobby, script, now.saturating_duration_since(began), now);
        }
    }

    /// Whether nothing around the scripts has work in this frame, except that zones look for players.
    fn is_calm(&self, due: u64) -> bool {
        let scripts = &self.scripts;
        // The match reads their variables.
        !self.script_points
            // Who stands there, and where it rolls, is worked out in every frame.
            && !scripts.state.capture.is_there()
            && !scripts.state.payload.is_there()
            && due == scripts.frames + 1
            && !scripts.players_changed
            && scripts.said.is_empty()
            && scripts.requests.is_empty()
            && scripts.players_back.is_none()
            && !scripts.gate.has_waiting()
            && self.arena.frozen.is_none()
            && steps_damage::settled(self)
            && steps_players::settled(self)
            && steps_physics::settled(self)
            && steps_weapons::settled(self)
            && steps_modifiers::settled(self)
            && steps_heal::settled(self)
            && steps_sensors::settled(self)
            && steps_turrets::settled(self)
            && steps_track_movers::settled(self)
            && steps_lobby_owner::settled(self)
            && steps_objects::walls_stand(self)
    }

    /// Whether a calm frame at `due` would find every script asleep. Most maps spend most of their time so.
    fn scripts_rest(&mut self, map: &Map<Session>, due: u64) -> bool {
        if !steps_objects::walls_stand(self) || self.scripts.heard.iter().any(|event| map.hears(event)) {
            return false;
        }
        // What is read of the players now counts for the coming frame.
        self.scripts.frames = due;
        let rests = map.rests((due * 1_000_000 / frame_hz()) as i64, self);
        self.scripts.frames = due - 1;
        rests
    }

    /// From here to `close_gate` all that is sent is the scripts' doing.
    pub(super) fn open_gate(&mut self) {
        if self.scripts.gate.open(self.scripts.now(), &self.fleet_out) {
            for p in self.peers.values_mut() {
                p.t.queue_waiting_states();
            }
        }
    }

    pub(super) fn close_gate(&mut self) {
        let now = self.scripts.now();
        let gate = &mut self.scripts.gate;
        gate.sweep(&mut self.fleet_out);
        if gate.lock_is_due(now) {
            let code = if self.join_locked { pb::lobby_session_event_message::Code::Locked } else { pb::lobby_session_event_message::Code::Unlocked };
            self.fleet_out.push(env(Em::LobbySessionEvent(pb::LobbySessionEventMessage { lobby_session_id: self.info.lobby.to_string(), code: code as i32 })));
        }
        if let Some(dropped) = gate.close() {
            let map = self.map.as_ref().map_or("", |m| m.map().name.as_str());
            warn!(lobby = %self.info.lobby, map, ?dropped, "the map's scripts send more than a match may: the rest is dropped (said once)");
        }
    }
}

/// Puts a player's event where his turn comes: every other player's first waiting event goes before his second. A script
/// takes only as many events a frame as it has threads, and one player's flood isn't to use them all up.
fn in_turn(said: &mut VecDeque<Event>, event: Event) {
    let slot = |e: &Event| (e.sender & 0xffff) as usize;
    let turn = said.iter().filter(|e| slot(e) == slot(&event)).count();
    let mut turns = [0; MAX_SLOTS];
    let place = said.iter().position(|e| {
        turns[slot(e)] += 1;
        turns[slot(e)] > turn + 1
    });
    said.insert(place.unwrap_or(said.len()), event);
}

/// The variables a map's scripts own, worked out once for each map and game type and shared by its matches.
#[derive(Default)]
pub struct VarTable {
    rows: Vec<VarRow>,
    by_key: HashMap<u64, u16, BuildHasherDefault<KeyHasher>>,
    /// The same rows by the session's names.
    by_session_key: HashMap<u64, u16, BuildHasherDefault<KeyHasher>>,
    /// Of the map's other variables: the session's name and the start value.
    others: HashMap<u64, (u64, u64), BuildHasherDefault<KeyHasher>>,
    /// Of the same: from the session's name to the map's.
    map_names: HashMap<u64, u64, BuildHasherDefault<KeyHasher>>,
    /// Of variables that belong to one object: the map's name by the variable's plain name and the object's handle.
    of_objects: HashMap<(u64, u16), u64, BuildHasherDefault<KeyHasher>>,
}

struct VarRow {
    /// The session's name for it.
    key: u64,
    ty: VarType,
    stream: usize,
    start: u64,
}

impl VarTable {
    /// `full_sets`: this mode's start values as they go out, one row for each of the map's, by the session's names.
    /// `scripts_own` says which of the map's rows belong to the scripts in this mode.
    pub fn new(map: &ServerMap, full_sets: &[Vec<u8>], scripts_own: impl Fn(&echo_server_map::Var) -> bool) -> VarTable {
        let mut table = VarTable::default();
        for (stream, (vars, full)) in map.streams.iter().zip(full_sets).enumerate() {
            for (v, (key, start)) in vars.iter().zip(super::super::msg::vars_of(full)) {
                if let Some(of) = &v.of {
                    table.of_objects.insert((of.var, of.handle), v.key);
                }
                if scripts_own(v) {
                    table.by_key.insert(v.key, table.rows.len() as u16);
                    table.by_session_key.insert(key, table.rows.len() as u16);
                    table.rows.push(VarRow { key, ty: v.ty, stream, start });
                } else {
                    table.others.insert(v.key, (key, start));
                    table.map_names.insert(key, v.key);
                }
            }
        }
        table
    }

    /// The place of a variable among the scripts' values; one past all of them when it isn't theirs.
    pub fn place(&self, key: u64) -> usize {
        self.by_key.get(&key).map_or(usize::MAX, |row| usize::from(*row))
    }
}

/// A key is a hash already.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*b);
        }
    }

    fn write_u64(&mut self, key: u64) {
        self.0 = key;
    }
}

/// One match's values of a [`VarTable`].
#[derive(Default)]
pub struct NetVars {
    table: Arc<VarTable>,
    values: Vec<u64>,
    /// Every row that was ever changed.
    changed: Vec<u16>,
    /// Rows the server's own rules write in this match, see [`NetVars::follow`].
    of_server: HashSet<u16>,
    /// How often a variable of each type has changed (`steps_sources::of_type`).
    versions: [u64; 4],
}

impl NetVars {
    fn new(table: Arc<VarTable>) -> NetVars {
        let values = table.rows.iter().map(|r| r.start).collect();
        NetVars { table, values, ..NetVars::default() }
    }

    /// By `VarTable::place`.
    pub fn values(&self) -> &[u64] {
        &self.values
    }

    /// None: not one of the scripts'.
    pub fn get(&self, key: u64) -> Option<u64> {
        self.values.get(usize::from(*self.table.by_key.get(&key)?)).copied()
    }

    /// The map's name of the variable `var` that belongs to the object with this handle alone.
    fn of_object(&self, handle: u16, var: u64) -> Option<u64> {
        self.table.of_objects.get(&(var, handle)).copied()
    }

    /// The session's name and the start value of a variable the server's rules write.
    fn of_rules(&self, key: u64) -> Option<(u64, u64)> {
        self.table.others.get(&key).copied()
    }

    /// What a variable begins with in the file, whoever writes it.
    pub fn start_of(&self, key: u64) -> Option<u64> {
        self.get(key).or_else(|| self.of_rules(key).map(|(_, start)| start))
    }

    /// The map's name of a variable the server's rules write, which they know by the session's.
    fn map_name(&self, key: u64) -> Option<u64> {
        self.table.map_names.get(&key).copied()
    }

    /// What the server's own rules hold now, by the session's names. A variable they write is theirs from then on: the
    /// scripts read their value, and what a script writes there does nothing. Two writers would make it jump for players.
    pub fn follow<'a>(&mut self, of_rules: impl Iterator<Item = &'a (u64, u64)>) {
        let table = self.table.clone();
        for (key, bits) in of_rules {
            if let Some(&i) = table.by_session_key.get(key) {
                self.of_server.insert(i);
                self.write(i, *bits);
            }
        }
    }

    /// Writes the bits a variable of `ty` has and leaves the others. Whether that changed it; None: it isn't the
    /// scripts', or of another type.
    pub fn set(&mut self, key: u64, ty: VarType, bits: u64) -> Option<bool> {
        let i = *self.table.by_key.get(&key)?;
        let k = usize::from(i);
        let (row, value) = (self.table.rows.get(k)?, self.values.get(k)?);
        let mask = match ty {
            _ if row.ty != ty => return None,
            VarType::Raw => return None,
            VarType::Int | VarType::Real => 0xffff_ffff,
            VarType::Bool => 0xff,
            VarType::Hash => u64::MAX,
        };
        let new = *value & !mask | bits & mask;
        Some(!self.of_server.contains(&i) && self.write(i, new))
    }

    /// Writes the bits in `mask`, for the server itself: of any type, also a raw one. Whether that changed it.
    pub fn put(&mut self, key: u64, bits: u64, mask: u64) -> bool {
        let Some(&i) = self.table.by_key.get(&key) else { return false };
        let old = self.values.get(usize::from(i)).copied().unwrap_or_default();
        self.write(i, old & !mask | bits & mask)
    }

    /// Somebody reads `key` as `ty`. If it is of another type he hears nothing of its changes: he must not sleep.
    fn asked_as(&mut self, key: u64, ty: VarType) {
        if let Some(row) = self.table.by_key.get(&key).and_then(|i| self.table.rows.get(usize::from(*i)))
            && row.ty != ty
        {
            self.count_change(ty);
        }
    }

    fn count_change(&mut self, ty: VarType) {
        if let Some(count) = steps_sources::of_type(ty).and_then(|k| self.versions.get_mut(k)) {
            *count += 1;
        }
    }

    fn write(&mut self, i: u16, new: u64) -> bool {
        let Some(value) = self.values.get_mut(usize::from(i)) else { return false };
        let changed = new != *value;
        if changed {
            *value = new;
            if !self.changed.contains(&i) {
                self.changed.push(i);
            }
            if let Some(ty) = self.table.rows.get(usize::from(i)).map(|r| r.ty) {
                self.count_change(ty);
            }
        }
        changed
    }

    /// Adds to `out` every variable of `stream` that ever changed. Not those of the server's rules, which send them
    /// themselves.
    pub fn changed_of(&self, stream: usize, out: &mut Vec<(u64, u64)>) {
        let row = |i: u16| Some((self.table.rows.get(usize::from(i)).filter(|r| r.stream == stream)?.key, *self.values.get(usize::from(i))?));
        out.extend(self.changed.iter().filter(|i| !self.of_server.contains(i)).filter_map(|i| row(*i)));
    }
}

/// Map files made to do harm. Guards everybody else on the server: their accounts, the backend, the log and the memory.
#[cfg(test)]
pub(super) mod hostile_tests {
    use serde_json::{Value as Json, json};

    use super::steps_players::tests::actor;
    use super::super::server_mute_tests::joined_peer;
    use super::*;
    use crate::engine::map_file::tests::{NEW_OBJECT, SHARED_COUNT, custom_arena_with, custom_map};

    fn hash(x: u64) -> Json {
        json!({"s": format!("{x:016x}")})
    }

    /// A match of two on a map with this script.
    fn match_on(name: &str, starts: Json, steps: Json, values: Json) -> Session {
        let program = json!({"program": 1, "name": "bad", "threads": 4, "vars": [], "functions": [], "starts": starts, "steps": steps, "values": values});
        with_two(custom_arena_with(name, Some(program)))
    }

    fn with_two(level: u64) -> Session {
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level }, 1);
        assert!(s.scripts.on);
        for slot in 0..2 {
            let a = addr(slot);
            let mut p = joined_peer(Uuid::from_u128(slot as u128 + 1));
            (p.slot, p.team, p.xpid) = (Some(slot), slot as u8, Some([4, slot as u64 + 1]));
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
        }
        s
    }

    fn addr(slot: usize) -> SocketAddr {
        format!("10.0.4.{}:1", slot + 1).parse().unwrap()
    }

    /// The script does all of `steps` `times` times in every frame.
    fn flood(name: &str, times: i32, steps: &[(&str, Json)]) -> Session {
        let mut all = vec![json!({"id": "1", "do": "While", "next": [1]}), json!({"id": "2", "do": "ForLoop", "in": {"count": {"i": times}}, "next": [2]})];
        for (k, (step, inputs)) in steps.iter().enumerate() {
            let next = if k + 1 < steps.len() { json!([k + 3]) } else { json!([]) };
            all.push(json!({"id": format!("{:x}", k + 3), "do": step, "in": inputs, "next": next}));
        }
        match_on(name, json!([{"on": "start", "step": 0}]), all.into(), json!([]))
    }

    fn play(s: &mut Session, frames: u64) {
        let until = s.scripts.frames + frames;
        while s.scripts.frames < until {
            s.next_script_frame();
            assert!(s.scripts.on, "the match goes on");
        }
    }

    fn event(name: u64) -> (&'static str, Json) {
        ("R15NetSendEventNode", json!({"name": hash(name), "peer": hash(0), "teamid": {"i": -1}}))
    }

    /// How often the first player was sent this event.
    fn times_sent(s: &Session, name: u64) -> usize {
        s.peers[&addr(0)].t.queued_reliable.iter().filter(|m| m.0 == COMPONENT_EVENT && m.1.starts_with(&name.to_le_bytes())).count()
    }

    /// Guards maps whose own script on the server ends a round: only a player's game isn't believed when it says so.
    #[test]
    fn a_match_event_counts_from_the_maps_script_and_not_from_a_player() {
        const ROUND_OVER: u64 = symbol("nevt_round_over");
        const HEARD: u64 = 0x77;
        let steps = json!([
            {"id": "1", "do": "DelayNode", "in": {"time": {"r": 0.5}}, "next": [1]},
            {"id": "2", "do": "SendEventGlobalNode", "in": {"name": hash(ROUND_OVER)}, "next": []},
            {"id": "3", "do": event(HEARD).0, "in": event(HEARD).1, "next": []}]);
        let starts = json!([{"on": "start", "step": 0}, {"on": "event", "event": format!("{ROUND_OVER:016x}"), "step": 2}]);
        let mut s = match_on("mpl_own_round_over", starts, steps, json!([]));
        play(&mut s, 5);
        for _ in 0..2 {
            assert!(!s.tell_scripts_from_player(addr(1), ROUND_OVER, 0x0fff, 0), "nobody else hears it either");
        }
        assert_eq!(s.scripts.refused, [ROUND_OVER], "named once");
        play(&mut s, 20);
        assert_eq!(times_sent(&s, HEARD), 0, "from a player");
        play(&mut s, 80);
        assert_eq!(times_sent(&s, HEARD), 1, "from the map's own script");
    }

    /// Guards the frames in which nothing around the scripts has work: a script that is awake in them reads where the disc is
    /// now. `busy`: the same frames with work, which always read it.
    #[test]
    fn a_script_awake_in_a_quiet_frame_sees_where_the_disc_is() {
        let level = custom_arena_with("mpl_disc_watch_plain", None);
        let file = crate::engine::map_file::for_match(symbol("echo_arena"), level).unwrap();
        let handle = *file.map().target("disc").first().or(file.map().target("disc_fx").first()).unwrap();
        let disc = json!({"a": format!("{:016x}", file.object_at(handle).unwrap())});
        let steps = json!([
            {"id": "1", "do": "While", "next": [1]},
            {"id": "2", "do": "SetVariable", "var": 0, "in": {"value": {"x": 0}}, "next": []}]);
        let program = json!({
            "program": 1, "name": "watch", "threads": 4, "functions": [], "starts": [{"on": "start", "step": 0}], "steps": steps,
            "vars": [{"name": "z", "type": "real", "hash": "0000000000000001"}],
            "values": [["ask", "TransformExpression", "position.z", {"actor": disc, "space": {"i": 2}}]],
            "needs": ["TransformExpression"]});
        let level = custom_map("mpl_disc_watch", Some(program), |json| {
            json["modes"] = json!([{"gametypes": ["echo_arena"], "flow": "scripts", "parts": ["disc", "goals"]}]);
        });
        for busy in [true, false] {
            let mut s = with_two(level);
            play(&mut s, 20);
            for z in [10.0, 20.0, 30.0] {
                s.put_disc([0.0, 0.0, z]);
                for _ in 0..3 {
                    assert!(busy || s.is_calm(s.scripts.frames + 1), "a quiet frame");
                    s.scripts.players_changed |= busy;
                    s.next_script_frame();
                }
                let read = s.scripts.map.as_ref().unwrap().variable(0, "z").real();
                assert!((read - s.disc_body().p[2]).abs() < 0.01, "busy {busy}: the disc is at {:?}, the script reads {read}", s.disc_body().p);
            }
        }
    }

    /// A match with a script that listens to all of these.
    pub fn listener_for(names: &[u64]) -> Session {
        let starts: Vec<Json> = names.iter().map(|name| json!({"on": "event", "event": format!("{name:016x}"), "step": 0})).collect();
        match_on("mpl_listener", json!(starts), json!([{"id": "1", "do": "End"}]), json!([]))
    }

    impl Session {
        /// Whether the scripts are told when a player's game sends this now.
        pub fn hears_from_player(&mut self, name: u64) -> bool {
            self.scripts.clock = Some(self.scripts.now() + Duration::from_secs(1));
            self.scripts.said.clear();
            self.tell_scripts_from_player(addr(1), name, 0x0fff, 0);
            !self.scripts.said.is_empty()
        }
    }

    /// As the arena's rules script and the disc's do for the whole countdown before a launch.
    #[test]
    fn events_repeated_in_every_frame_go_out_as_often_as_native_sends_them() {
        let events = [EV_RESTART_DISC, EV_LIGHT_WHITE, EV_FX_WHITE];
        let mut s = flood("mpl_same_events", 1, &events.map(event));
        play(&mut s, 180);
        for name in events {
            let times = times_sent(&s, name);
            assert!((89..=92).contains(&times), "{times} in 1.5 s");
        }
    }

    /// A match whose script sleeps, with so many walls that go from x = 5 to 9 m and back at 2 m/s and turn as `spin` says.
    fn with_moving_walls(name: &str, count: u16, spin: [f64; 3]) -> Session {
        let steps = json!([{"id": "1", "do": "DelayNode", "in": {"time": {"r": 1000.0}}}]);
        let mut s = match_on(name, json!([{"on": "start", "step": 0}]), steps, json!([]));
        steps_objects::tests::put_moving_walls(&mut s, count, spin);
        s
    }

    fn wall_stops(s: &Session, from: [f32; 3], to: [f32; 3]) -> bool {
        crate::engine::walls::doors::for_objects(s.gear.map_walls.as_deref(), s.info.level).blocked(from, to, 0.0)
    }

    /// Guards the frames that are skipped because no script has work: what moves by itself goes on in them, with its wall,
    /// and wakes a disc that rests in its way.
    #[test]
    fn a_wall_moves_while_the_scripts_sleep_and_wakes_the_disc() {
        let mut s = with_moving_walls("mpl_sleeping_wall", 1, [0.0; 3]);
        (s.arena.server_disc, s.arena.parked, s.arena.sim) = (true, Some((7000, 100, 50)), None);
        let mut woken = None;
        for frame in 1..=frame_hz() * 3 / 2 {
            play(&mut s, 1);
            s.new_looks();
            assert!(frame < 3 || s.is_calm(s.scripts.frames + 1), "frame {frame} isn't one of those");
            if s.arena.sim.is_none() {
                s.push_resting_disc();
            }
            if let Some(mut disc) = s.arena.sim {
                woken.get_or_insert(frame);
                let walls = crate::engine::walls::doors::for_objects(s.gear.map_walls.as_deref(), s.info.level);
                disc.fly(walls, crate::engine::body::disc(), 1.0 / frame_hz() as f32);
                s.arena.sim = Some(disc);
            }
        }
        let woken = woken.expect("the disc lies there as if no wall had come");
        assert!((frame_hz() * 8 / 10..=frame_hz() + 5).contains(&woken), "in frame {woken}");
        let disc = s.arena.sim.unwrap();
        assert!(disc.v[0] > 1.9 && disc.p[0] > 8.0, "pushed on in front of the wall: {disc:?}");
        assert!(wall_stops(&s, [7.5, 0.0, 0.0], [8.5, 0.0, 0.0]) && !wall_stops(&s, [4.5, 0.0, 0.0], [5.5, 0.0, 0.0]), "it is at 8 m now");
    }

    /// Guards doors that turn as they go: their wall turns with them.
    #[test]
    fn a_wall_that_spins_stands_across() {
        let mut s = with_moving_walls("mpl_spinning_wall", 1, [0.0, 90.0, 0.0]);
        play(&mut s, frame_hz());
        // After a second it is 2 m on and lies along x.
        for x in [6.5, 7.5] {
            assert!(wall_stops(&s, [x, 0.0, -0.5], [x, 0.0, 0.5]), "at {x}");
        }
        assert!(!wall_stops(&s, [6.5, 0.0, 0.5], [7.5, 0.0, 0.5]));
    }

    /// What a moving wall costs the server in a frame, all in all.
    #[test]
    #[ignore = "a measurement"]
    fn what_a_moving_wall_costs() {
        let took = [0u16, 1, 64].map(|count| {
            let mut s = with_moving_walls(&format!("mpl_walls_{count}"), count, [0.0; 3]);
            play(&mut s, 10);
            let began = Instant::now();
            play(&mut s, 20_000);
            began.elapsed().as_nanos() as f64 / 20_000.0
        });
        println!("frame without {:.0} ns, one wall {:.0} ns, each of 64 {:.0} ns each", took[0], took[1] - took[0], (took[2] - took[0]) / 64.0);
    }

    /// Guards the frames that are skipped because no script has work: a delay still ends on time, and an event is still
    /// heard in the frame after it.
    #[test]
    fn quiet_frames_miss_neither_a_delay_nor_an_event() {
        const LATER: u64 = 0x77;
        const HEARD: u64 = 0x78;
        const CALL: u64 = 0x79;
        let say = |id: &str, name: u64| json!({"id": id, "do": event(name).0, "in": event(name).1});
        let steps = json!([{"id": "1", "do": "DelayNode", "in": {"time": {"r": 0.5}}, "next": [1]}, say("2", LATER), say("3", HEARD)]);
        let starts = json!([{"on": "start", "step": 0}, {"on": "event", "event": format!("{CALL:016x}"), "step": 2}]);
        let mut s = match_on("mpl_quiet_frames", starts, steps, json!([]));
        play(&mut s, 30);
        assert!(s.is_calm(s.scripts.frames + 1), "these frames are skipped");
        assert_eq!((times_sent(&s, LATER), times_sent(&s, HEARD)), (0, 0));
        s.pass_to_scripts(Event::about(CALL, 1));
        play(&mut s, 1);
        assert_eq!((times_sent(&s, LATER), times_sent(&s, HEARD)), (0, 1));
        play(&mut s, 28);
        assert_eq!(times_sent(&s, LATER), 0, "not before its time");
        play(&mut s, 4);
        assert_eq!((times_sent(&s, LATER), times_sent(&s, HEARD)), (1, 1));
    }

    #[test]
    fn a_seldom_event_gets_through_a_flood() {
        const GOAL: u64 = 0x77;
        let mut steps = vec![json!({"id": "1", "do": "While", "next": [1]}), json!({"id": "2", "do": "ForLoop", "in": {"count": {"i": 20}}, "next": [2]})];
        for k in 0..8 {
            let next = if k < 7 { json!([k + 3]) } else { json!([]) };
            steps.push(json!({"id": format!("{:x}", k + 3), "do": "R15NetSendEventNode", "in": event(0x100 + k).1, "next": next}));
        }
        steps.push(json!({"id": "b", "do": "DelayNode", "in": {"time": {"r": 0.8}}, "next": [11]}));
        steps.push(json!({"id": "c", "do": "R15NetSendEventNode", "in": event(GOAL).1, "next": []}));
        let mut s = match_on("mpl_event_flood", json!([{"on": "start", "step": 0}, {"on": "start", "step": 10}]), steps.into(), json!([]));
        play(&mut s, 114);
        let flood: usize = (0..8).map(|k| times_sent(&s, 0x100 + k)).sum();
        // Two seconds' worth at most, if this PC stood still for a moment.
        assert!((256..=512).contains(&flood), "{flood}");
        assert_eq!(times_sent(&s, GOAL), 1);
    }

    #[test]
    fn messages_to_players_have_a_budget() {
        let who = hash(actor(0));
        let team = |t: i32| ("R15NetChangeTeamNode", json!({"newteamid": {"i": t}, "userid": hash(0)}));
        let floods: [(&str, i32, Vec<(&str, Json)>); 5] = [
            ("mpl_bad_stun", 1500, vec![("R15NetPunchableStunNode", json!({"actor": who, "stunlength": {"r": 1.0}}))]),
            ("mpl_bad_reset", 1500, vec![("R15NetResetGameNode", json!({}))]),
            ("mpl_bad_team", 100, vec![team(1), team(0)]),
            ("mpl_bad_stats", 20, vec![("R15NetSendGameStatsToClientsNode", json!({}))]),
            ("mpl_bad_blast", 200, vec![("R15NetActivateExplosionNode", json!({"actor": hash(0x52)}))]),
        ];
        for (name, times, steps) in floods {
            let mut s = flood(name, times, &steps);
            play(&mut s, 60);
            let queued = &s.peers[&addr(0)].t.queued_reliable;
            let bytes: usize = queued.iter().map(|m| m.1.len()).sum();
            println!("{name}: {} messages, {bytes} bytes", queued.len());
            assert!((100..=1024).contains(&queued.len()), "{name}: {} messages", queued.len());
            assert!(bytes <= 256 * 1024, "{name}: {bytes} bytes");
        }
    }

    /// Guards a slow player against a script that changes health all the time: everyone's goes out once a frame, within what
    /// scripts may send, and what waited is dropped once the server itself says how things are.
    #[test]
    fn health_goes_out_once_a_frame_however_often_a_script_sets_it() {
        let set = json!({"actor": hash(actor(0)), "arg1": {"r": 3.0}});
        let mut s = flood("mpl_bad_health", 1000, &[("R15NetDamageableSetCurrentHealthNode", set)]);
        let lists = |s: &Session| s.peers[&addr(0)].t.queued_reliable.iter().filter(|m| m.0 == crate::engine::gear::HEALTH_BROADCAST).count();
        for frames in 1..=20 {
            play(&mut s, 1);
            s.send_health();
            assert_eq!(lists(&s), frames);
        }
        let blank = vec![0; 64];
        s.peers.get_mut(&addr(0)).unwrap().t.queued_reliable = vec![(0, blank); 2000];
        play(&mut s, 1);
        s.send_health();
        assert_eq!(lists(&s), 0, "his game doesn't answer: it waits");
        let mut out = s.gear.script_set_health(addr(0), 40.0).remove(0);
        out.by_script = false;
        s.send_gear(addr(0), out);
        s.send_health();
        assert_eq!(lists(&s), 1, "the server's own rules don't wait");
        s.peers.get_mut(&addr(0)).unwrap().t.queued_reliable.clear();
        s.open_gate();
        s.close_gate();
        assert_eq!(lists(&s), 0, "and nothing older follows");
    }

    #[test]
    fn a_lock_that_flickers_reaches_the_backend_once_a_second() {
        let lock = |on: bool| json!({"lock": {"b": on}});
        let mut s = flood("mpl_bad_lock", 3000, &[("R15NetUnLockLobbyNode", lock(false)), ("R15NetLockLobbyNode", lock(true))]);
        play(&mut s, 60);
        assert!((1..=2).contains(&s.fleet_out.len()), "{} messages", s.fleet_out.len());
        let locked = pb::lobby_session_event_message::Code::Locked as i32;
        assert!(s.fleet_out.iter().all(|e| matches!(&e.message, Some(Em::LobbySessionEvent(e)) if e.code == locked)), "as it is now");
    }

    #[test]
    fn accounts_get_a_match_once_and_only_when_it_is_over() {
        let mut s = flood("mpl_bad_rewards", 20, &[("R15NetProcessPostMatchRewardsNode", json!({}))]);
        let updates = |s: &Session| s.fleet_out.iter().filter(|e| matches!(e.message, Some(Em::UserServerProfileUpdateRequest(_)))).count();
        s.arena.phase = Phase::Over;
        play(&mut s, 5);
        assert_eq!(updates(&s), 0, "a custom map counts for nobody unless the host says so");
        // The game's own arena, by the same script.
        s.map = None;
        s.info.level = crate::engine::msg::LEVEL_ARENA;
        s.scripts.state.players.rewarded = None;
        s.arena.phase = Phase::Playing;
        play(&mut s, 5);
        assert_eq!(updates(&s), 0, "not over");
        s.arena.phase = Phase::Over;
        play(&mut s, 5);
        s.give_rewards();
        assert_eq!(updates(&s), 2, "one for each player, the built-in rules' own included");
    }

    /// Guards players from being cut off without a word, and matches from ending as they begin. The script sends the
    /// event itself first, as the game's own does, floods, and asks for the end in every frame.
    #[test]
    fn scripts_end_a_match_once_and_everybody_hears_of_it() {
        let program = json!({
            "program": 1, "name": "end", "threads": 4, "vars": [], "functions": [], "values": [],
            "starts": [{"on": "start", "step": 0}, {"on": "start", "step": 1}],
            "steps": [
                {"id": "1", "do": "R15NetSendEventNode", "in": {"name": hash(EV_RETURN_TO_LOBBY)}, "next": []},
                {"id": "2", "do": "While", "next": [2]},
                {"id": "3", "do": "ForLoop", "in": {"count": {"i": 200}}, "next": [3, 4]},
                {"id": "4", "do": "R15NetPunchableStunNode", "in": {"actor": hash(actor(0)), "stunlength": {"r": 1.0}}, "next": []},
                {"id": "5", "do": "R15NetReturnToLobbyNode", "next": []}]});
        let level = custom_map("mpl_own_end", Some(program), |json| json["modes"] = json!([{"gametypes": ["echo_arena"], "flow": "scripts"}]));
        let mut s = with_two(level);
        // One plays at the first look, the other doesn't: 15 s begin with the first whose game is in the level.
        play(&mut s, 20 * frame_hz());
        assert!(!s.closing(), "both still look at the loading screen");
        s.peers.get_mut(&addr(1)).unwrap().loaded_at = Instant::now().checked_sub(REVEAL_LOADED_WAIT);
        play(&mut s, 5 * frame_hz());
        let late = addr(2);
        let mut p = joined_peer(Uuid::from_u128(3));
        (p.slot, p.team) = (Some(2), TEAM_BLUE);
        s.slot_addr[2] = Some(late);
        s.peers.insert(late, p);
        let sent_home = |s: &Session| {
            let events = |p: &Peer| p.t.queued_reliable.iter().filter(|m| m.0 == COMPONENT_EVENT && m.1.starts_with(&EV_RETURN_TO_LOBBY.to_le_bytes())).count();
            [0, 1, 2].map(|slot| events(&s.peers[&addr(slot)]))
        };
        play(&mut s, 9 * frame_hz());
        assert!(!s.closing(), "it has only begun");
        assert_eq!(sent_home(&s), [0; 3], "a real game would leave a match that goes on");
        play(&mut s, 2 * frame_hz());
        assert!(s.closing() && !s.finished(), "they have time to leave");
        assert_eq!(sent_home(&s), [1; 3]);
        assert_eq!(s.fleet_out.len(), 1, "the backend sends nobody new");
    }

    /// Guards against a server and players who disagree. These two load slowly and leave on the event without asking, as the
    /// real game does; a made-up player who loads at once and stays hides both.
    #[test]
    fn players_who_load_slowly_and_leave_when_told_are_never_ahead_of_the_server() {
        let ends = |mode: &str, seconds_after_spawn: f32| {
            let program = json!({
                "program": 1, "name": "timed", "threads": 4, "vars": [], "functions": [], "values": [],
                "starts": [{"on": "event", "step": 0, "event": format!("{:016x}", symbol("delegate_onlobbymemberspawned"))}],
                "steps": [
                    {"id": "1", "do": "DelayNode", "in": {"time": {"r": seconds_after_spawn}}, "next": [1]},
                    {"id": "2", "do": event(EV_RETURN_TO_LOBBY).0, "in": event(EV_RETURN_TO_LOBBY).1, "next": []}]});
            let level = custom_map("mpl_own_slow", Some(program), |json| json["modes"] = json!([{"gametypes": ["echo_arena", "echo_arena_private"], "flow": "scripts"}]));
            let mut s = with_two(level);
            s.info.mode = symbol(mode);
            s.start_scripts();
            play(&mut s, 60 * frame_hz());
            assert_eq!(times_sent(&s, EV_RETURN_TO_LOBBY), 0, "nobody is in the level");
            s.peers.get_mut(&addr(0)).unwrap().equipment = Some(Default::default());
            for _ in 0..20 * frame_hz() {
                s.next_script_frame();
                let told = |p: &Peer| p.t.queued_reliable.iter().any(|m| m.0 == COMPONENT_EVENT && m.1.starts_with(&EV_RETURN_TO_LOBBY.to_le_bytes()));
                let leaves: Vec<SocketAddr> = s.peers.iter().filter(|(_, p)| told(p)).map(|(a, _)| *a).collect();
                assert!(leaves.is_empty() || leaves.len() == 2 && s.closing(), "they go and the match goes on");
                leaves.into_iter().for_each(|a| s.drop_peer(a, None));
            }
            s.tell_ended_once_empty();
            assert_eq!(s.backend_told_ended(), s.peers.is_empty());
            s.backend_told_ended()
        };
        assert!(ends("echo_arena", 16.0));
        assert!(!ends("echo_arena", 5.0), "a public match that has only begun: nobody is told to go");
        assert!(ends("echo_arena_private", 5.0));
    }

    /// Guards the host's time: explosions looked for in a loop are paid for in full, also while a disc that hangs in the
    /// same walls uses up all of its own looks.
    #[test]
    fn a_loop_of_blasts_is_stopped_beside_a_hanging_disc() {
        use crate::engine::{body, walls::doors};

        let of = |more: Json| {
            let mut inputs = json!({"actor": hash(NEW_OBJECT.0), "component": hash(5)});
            inputs.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            inputs
        };
        let steps = json!([
            {"id": "1", "do": "R15NetExplosionSetFarDamageRadiusNode", "in": of(json!({"arg1": {"r": 100.0}})), "next": [1]},
            {"id": "2", "do": "While", "next": [2]},
            {"id": "3", "do": "ForLoop", "in": {"count": {"i": 2000}}, "next": [3]},
            {"id": "4", "do": "R15NetQueryExplosionNode", "in": of(json!({})), "next": []}]);
        let mut s = match_on("mpl_blast_loop", json!([{"on": "start", "step": 0}]), steps, json!([]));
        s.gear.map_walls = Some(Box::new(doors::tests::thicket()));
        for slot in 0..2 {
            s.gear.stand(addr(slot), slot as u16, [5.045, 0.145, 1.0]);
        }
        let hanging = body::Body { p: [4.9, 0.1, 0.1], v: [10.0, 0.0, 0.0], q: [0.0, 0.0, 0.0, 1.0], w: [0.0; 3] };
        for _ in 0..20 {
            s.new_looks();
            let walls = doors::for_objects(s.gear.map_walls.as_deref(), 0);
            let mut disc = hanging;
            disc.fly(walls, body::disc(), 1.0 / 120.0);
            assert!(walls.used_up());
            s.scripts.clock = Some(s.scripts.now() + Duration::from_micros(1_000_000 / frame_hz() + 1));
            s.run_scripts();
        }
        assert!(!s.scripts.on, "the script goes on for ever");
    }

    #[test]
    fn a_player_who_floods_loses_his_own_events_only() {
        let button = symbol("own_button");
        let mut s = match_on(
            "mpl_flooded",
            json!([{"on": "event", "step": 0, "event": format!("{button:016x}")}]),
            json!([
                {"id": "1", "do": "ForLoop", "in": {"count": {"i": 200}}, "next": [1, 2]},
                {"id": "2", "do": "Branch", "next": []},
                {"id": "3", "do": "R15NetSetInt", "in": {"name": hash(SHARED_COUNT), "value": {"x": 1}}, "next": []}]),
            json!([["ask", "R15NetInt", "value_out", {"name": hash(SHARED_COUNT)}], ["op", "AddIntegers", {"a": {"x": 0}, "b": {"i": 1}}]]),
        );
        let press = component_event(button, 0xaa, NEW_OBJECT.1, FILTER_ALL);
        let count = |s: &Session| s.scripts.vars.get(SHARED_COUNT).unwrap();
        play(&mut s, 1);
        // As many in one frame as the script has threads: each then needs another one for its loop.
        for _ in 0..60 {
            for _ in 0..4 {
                s.on_client_event(addr(0), &press);
            }
            play(&mut s, 1);
        }
        play(&mut s, 5);
        let heard = count(&s);
        assert!((20..=40).contains(&heard), "20 a second: {heard}");
        s.on_client_event(addr(1), &press);
        play(&mut s, 2);
        assert_eq!(count(&s), heard + 1, "the other player is heard");

        play(&mut s, 2 * frame_hz());
        for slot in [0, 0, 0, 0, 0, 0, 1, 1, 0] {
            s.on_client_event(addr(slot), &press);
        }
        let senders: Vec<u64> = s.scripts.said.iter().map(|e| e.sender & 0xffff).collect();
        assert_eq!(senders, [0, 1, 0, 1, 0, 0, 0, 0, 0], "in turn");
    }
}
