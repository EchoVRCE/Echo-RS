//! Steps every script needs: whether it runs on the server, events to the
//! players' games, shared variables. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value};
use echo_server_map::{FIRST_SCRIPT, SetValue};

use super::*;

/// Events a player gets in a second from the map's scripts, at most, and how many more of those that came seldom.
const EVENTS_A_SECOND: u32 = 256;
const FOR_SELDOM: u32 = 64;
const SELDOM: u32 = 4;
/// The arena's scripts repeat events in every frame before a launch. Native sends those every other 120 Hz frame. The
/// first ones of each second all go out if they don't come in every frame.
const REPEATS_A_SECOND: u32 = 60;
const REPEATS_AT_ONCE: u32 = 16;
/// Different events counted in a second.
const MOST_KINDS: usize = 1024;

/// What `R15NetPeerExpression` answers for more than one player. Only ever compared or handed to a step here.
const ALL_PEERS: u64 = 0x5045_4552_0000_0001;
const ALL_PEERS_AND_SERVER: u64 = 0x5045_4552_0000_0002;
const SERVER: u64 = 0x5045_4552_0000_0003;

/// Variables of single objects a match keeps, and unknown ones named in the log, at most.
const MOST_LOCALS: usize = 4096;
const MOST_NAMED: usize = 64;

/// One event that scripts send, since `State::second`.
struct Repeat {
    sent: u32,
    /// The last frame a script asked for it, and whether one did in the frame before that too.
    asked: u64,
    in_every_frame: bool,
}

/// Two events with the same are the same to a player's game: name, module, handle, filter, to whom, and whom not.
type EventKind = (u64, u64, u16, u16, Option<usize>, Option<usize>);

#[derive(Default)]
pub struct State {
    /// Events each slot got since `second`.
    events: [u32; MAX_SLOTS],
    second: Option<Instant>,
    repeats: HashMap<EventKind, Repeat>,
    /// How often each of them may go out until now.
    most_repeats: u32,
    /// Writes to variables that aren't the scripts', named in the log once each.
    refused: Vec<u64>,
    /// Variables that objects have for themselves and scripts wrote, by object and name.
    locals: HashMap<(u64, u64), u64>,
    /// The players' cease fire variables that scripts have written, and all they may write now.
    pub holds: HashMap<u64, bool>,
    pub hold_vars: Vec<u64>,
    /// The arena's rules script waits for "ready", and has heard this match's own rules since.
    pub knows_rules: bool,
    /// The next time it waits, it is for another match.
    pub had_rules_screen: bool,
    /// The disc's lock held in the last frame, and its `loose_after`.
    pub disc_was: (bool, bool),
    /// Those the log said nothing is known about.
    unknown_locals: Vec<(u64, u64)>,
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        // The game itself does nothing with the `lifetime` of R15NetSetSymbol.
        // Exit 0 is "client" in the first and "dedicated" in the second.
        HostStep::act("R15NetIsServerNode", &[], |_, _| Act::Exit(1)),
        HostStep::act("R15NetIsDedicatedNode", &[], |_, _| Act::Done),
        HostStep::ask("R15NetPeerExpression", "allpeers", &[], |_, _| Value::Symbol(ALL_PEERS)),
        HostStep::ask("R15NetPeerExpression", "selfandallpeers", &[], |_, _| Value::Symbol(ALL_PEERS_AND_SERVER)),
        HostStep::ask("R15NetPeerExpression", "server", &[], |_, _| Value::Symbol(SERVER)),
        HostStep::ask("R15NetPeerExpression", "senderpeer", &[], |_, c| Value::Symbol(c.sender)),
        HostStep::ask("R15NetPeerExpression", "senderuserid", &[], |_, c| steps_players::user_of(c.sender)),
        HostStep::ask("EventActivatingActorNodeIDExpression", "output", &[], |_, c| Value::Symbol(c.object)),
        HostStep::ask("ActorExpression", "nodeid", &["actor"], |_, c| actor(c)),
        HostStep::ask("NodeIDToActorExpression", "actordata", &["actor"], |_, c| actor(c)),
        HostStep::act("R15NetSendEventNode", &["name", "peer", "excludepeer", "relay", "teamid"], send_event).price(1).tells(0),
        HostStep::ask("R15NetFlag", "value_out", &["name", "instanced", "localvars", "actorname"], |s, c| Value::Flag(s.var_bits(c, VarType::Bool) & 0xff != 0)),
        HostStep::ask("R15NetInt", "value_out", &["name", "instanced", "localvars", "actorname"], |s, c| Value::Int(s.var_bits(c, VarType::Int) as i32)),
        HostStep::ask("R15NetReal", "value_out", &["name", "instanced", "localvars", "actorname"], |s, c| Value::Real(f32::from_bits(s.var_bits(c, VarType::Real) as u32))),
        HostStep::ask("R15NetSymbol", "value_out", &["name", "instanced", "localvars", "actorname"], |s, c| Value::Symbol(s.var_bits(c, VarType::Hash))),
        HostStep::act("R15NetSetFlag", &["name", "value", "instanced", "localvars", "actorname"], |s, c| s.set_net_var(c, VarType::Bool, c.flag(1).into())),
        HostStep::act("R15NetSetInt", &["name", "value", "instanced", "localvars", "actorname"], |s, c| s.set_net_var(c, VarType::Int, u64::from(c.int(1) as u32))),
        HostStep::act("R15NetSetReal", &["name", "value", "instanced", "localvars", "actorname"], |s, c| s.set_net_var(c, VarType::Real, c.real(1).to_bits().into())),
        HostStep::act("R15NetSetSymbol", &["name", "value", "instanced", "localvars", "actorname", "lifetime"], |s, c| s.set_net_var(c, VarType::Hash, c.symbol(1))),
    ]
}

pub fn before(s: &mut Session) {
    let now = s.scripts.now();
    let own = &mut s.scripts.state.own;
    if own.second.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
        own.second = Some(now);
        own.events = [0; MAX_SLOTS];
        let frame = s.scripts.frames;
        own.repeats.retain(|_, r| {
            r.sent = 0;
            r.asked >= frame
        });
    }
    let since = own.second.map_or(0, |t| now.duration_since(t).as_millis() as u32);
    own.most_repeats = REPEATS_AT_ONCE + since * REPEATS_A_SECOND / 1000;
    if std::mem::take(&mut s.scripts.players_changed) {
        s.name_script_holds();
    }
}

pub fn after(_: &mut Session) {}

/// The object its input names, the script's own if it isn't set. An object and its name are the same thing here.
fn actor(c: &Call) -> Value {
    Value::Symbol(if c.symbol(0) == 0 { c.actor } else { c.symbol(0) })
}

/// An event to players' games, on the script's own object. With "me and everybody" the server's scripts and rules hear
/// it too.
fn send_event(s: &mut Session, c: &Call) -> Act {
    let (name, peer) = (c.symbol(0), c.symbol(1));
    let except = s.player_slot(c.symbol(2));
    // The low three bits are a team or "everyone"; `relay` only matters for an event a player's game sends.
    let team = match c.input(4) {
        Value::None | Value::Int(-1) => FILTER_ALL,
        team => (team.int() & 7) as u16,
    };
    let sends_all_home = name == EV_RETURN_TO_LOBBY && matches!(peer, 0 | ALL_PEERS | ALL_PEERS_AND_SERVER) && team == FILTER_ALL && except.is_none();
    if sends_all_home && !steps_players::ends_by_event(s, c) {
        return Act::Done;
    }
    if matches!(peer, ALL_PEERS_AND_SERVER | SERVER) {
        s.request(name);
        s.pass_to_scripts(Event { module: c.module, ..Event::about(name, c.actor) });
    }
    let only = s.player_slot(peer);
    if s.scripts.silent || only.is_none() && !matches!(peer, 0 | ALL_PEERS | ALL_PEERS_AND_SERVER) {
        return Act::Done;
    }
    let filter = if c.flag(3) { team | 8 } else { team };
    let handle = s.script_handle(c.script);
    let own = &mut s.scripts.state.own;
    let kind = (name, c.module, handle, filter, only, except);
    if own.repeats.len() >= MOST_KINDS && !own.repeats.contains_key(&kind) {
        return Act::Dropped;
    }
    let (frame, hz) = (s.scripts.frames, frame_hz());
    let repeat = own.repeats.entry(kind).or_insert(Repeat { sent: 0, asked: frame, in_every_frame: false });
    if repeat.asked != frame {
        repeat.in_every_frame = repeat.asked + 1 == frame;
        repeat.asked = frame;
    }
    let native_sends = frame * 60 / hz != frame.saturating_sub(1) * 60 / hz;
    if repeat.in_every_frame && !native_sends || repeat.sent >= own.most_repeats {
        return Act::Done;
    }
    repeat.sent += 1;
    let most = if repeat.sent <= SELDOM { EVENTS_A_SECOND + FOR_SELDOM } else { EVENTS_A_SECOND };
    // Native passes such an event on once more when it hears it itself, and names an object's first script `ncaScript`.
    // Only for these objects does the file say which script is the first.
    let pillar = s.fixtures.as_ref().is_some_and(|f| f.file.is_pillar(handle));
    let (module, times) = if pillar { (FIRST_SCRIPT, 1 + u32::from(c.flag(3) && peer == ALL_PEERS_AND_SERVER)) } else { (c.module, 1) };
    let body = component_event(name, module, handle, filter);
    let sent = &mut own.events;
    let mut dropped = false;
    for p in s.peers.values_mut().filter(|p| p.stage == Stage::Joined) {
        let Some(slot) = p.slot else { continue };
        if Some(slot) == except || only.is_some_and(|o| o != slot) {
            continue;
        }
        let Some(count) = sent.get_mut(slot) else { continue };
        if *count >= most {
            dropped = true;
            continue;
        }
        *count += times;
        let queued = p.t.queued_reliable.len();
        for _ in 0..times {
            p.t.queue_reliable(COMPONENT_EVENT, &body);
        }
        p.sent_home |= name == EV_RETURN_TO_LOBBY && team == FILTER_ALL && p.t.queued_reliable.len() > queued;
    }
    if dropped { Act::NotSent } else { Act::Done }
}

impl Session {
    /// The map's name of the variable input 0 names. If input `instanced` is set, it is the one that belongs to the
    /// script's own object; 0, which is no variable, if the file has none.
    fn key_of(&self, c: &Call, instanced: usize) -> u64 {
        let var = c.symbol(0);
        if c.flag(instanced) { self.scripts.vars.of_object(self.script_handle(c.script), var).unwrap_or(0) } else { var }
    }

    /// A shared variable as it is now: the scripts' own, else what the server's rules last sent, else its start value.
    fn net_var(&mut self, key: u64, ty: VarType) -> u64 {
        let unknown = unknown(&ty);
        self.scripts.vars.asked_as(key, ty);
        if let Some(own) = self.scripts.vars.get(key) {
            return own;
        }
        let (key, start) = self.scripts.vars.of_rules(key).unwrap_or((key, unknown));
        self.rules_vars.get(&key).or_else(|| self.combat_vars.get(&key)).copied().unwrap_or(start)
    }

    /// What the variable steps read: a shared variable, or with `localvars` one that the object `actorname` has for itself.
    fn var_bits(&mut self, c: &Call, ty: VarType) -> u64 {
        if !c.flag(2) {
            return self.net_var(self.key_of(c, 1), ty);
        }
        // Nobody counts changes of these, so whoever reads or writes them stays awake.
        self.scripts.rules_version += 1;
        let key = (steps_objects::own_if_unset(c, 3), c.symbol(0));
        if let Some(written) = self.scripts.state.own.locals.get(&key) {
            return *written;
        }
        let setting = Rules::named(key.1).map(|i| (self.arena.rules.v[i], RULES[i].default));
        let in_file = self.map.as_ref().and_then(|m| m.map().scripts.locals.get(&key));
        match (setting, in_file) {
            (Some((now, default)), start) if now != default || start.is_none() => u64::from(now as u32),
            (_, Some(SetValue::Int(n))) => u64::from(*n as u32),
            (_, Some(SetValue::Real(n))) => n.to_bits().into(),
            (_, Some(SetValue::Flag(b))) => (*b).into(),
            (_, Some(SetValue::Symbol(s))) => *s,
            _ => {
                let named = &mut self.scripts.state.own.unknown_locals;
                if named.len() < MOST_NAMED && !named.contains(&key) {
                    named.push(key);
                    let (object, name) = key;
                    warn!(script = c.script, object = format_args!("{object:016x}"), name = format_args!("{name:016x}"), "neither the map file nor this server knows the value of an object's own variable: a script gets 0, or no name");
                }
                unknown(&ty)
            }
        }
    }

    /// Scripts write one cease fire variable for each player, by the player's id. False: this is none of them.
    pub(super) fn set_script_hold(&mut self, key: u64, on: bool) -> bool {
        let own = &mut self.scripts.state.own;
        let known = own.hold_vars.contains(&key);
        if known && own.holds.insert(key, on) != Some(on) {
            self.scripts.rules_version += 1;
        }
        known
    }

    /// Only when somebody came, left or got another number: a script may write these as often as it has units for.
    fn name_script_holds(&mut self) {
        let joined = self.peers.values().filter(|p| p.stage == Stage::Joined);
        let vars = joined.filter_map(|p| msg::entrant_hold_var(p.generation.unwrap_or(p.genidx), p.slot?));
        let own = &mut self.scripts.state.own;
        own.hold_vars.clear();
        own.hold_vars.extend(vars);
        self.scripts.rules_version += 1;
    }

    /// Whether the map's scripts hold this player's fire: after an arena's goal, or outside of the lobby's brawler room.
    /// None: they never said.
    pub(in crate::engine::session) fn script_hold(&self, var: u64) -> Option<bool> {
        self.scripts.state.own.holds.get(&var).copied()
    }

    fn set_net_var(&mut self, c: &Call, ty: VarType, bits: u64) -> Act {
        if c.flag(3) {
            self.scripts.rules_version += 1;
            let key = (steps_objects::own_if_unset(c, 4), c.symbol(0));
            let locals = &mut self.scripts.state.own.locals;
            if locals.len() >= MOST_LOCALS && !locals.contains_key(&key) {
                return Act::Dropped;
            }
            locals.insert(key, bits);
            return Act::Done;
        }
        let key = self.key_of(c, 2);
        if ty == VarType::Bool && self.set_script_hold(key, bits & 0xff != 0) {
            return Act::Done;
        }
        let refused = &mut self.scripts.state.own.refused;
        match self.scripts.vars.set(key, ty, bits) {
            Some(true) => self.tell_var_changed(key),
            None if refused.len() < 64 && !refused.contains(&key) => {
                refused.push(key);
                warn!(script = c.script, key = format_args!("{key:016x}"), "a script writes a variable that isn't its own, or of another type: nothing happens");
            }
            _ => {}
        }
        Act::Done
    }
}

/// The game's answer about a variable nobody has made: 0, and for a name "no name".
fn unknown(ty: &VarType) -> u64 {
    if matches!(ty, VarType::Hash) { Event::NOBODY } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::map_file::tests::custom_map;
    use crate::engine::session::server_mute_tests::{disc_state, joined_peer};

    /// A public lobby by a script that does nothing, with two players who haven't been given a team.
    fn lobby(name: &str) -> (Session, [SocketAddr; 2]) {
        let idle = serde_json::json!({
            "program": 1, "name": "idle", "threads": 1, "vars": [], "functions": [], "values": [],
            "starts": [{"on": "event", "step": 0, "event": "00000000000000e1"}],
            "steps": [{"id": "1", "do": "R15NetIsServerNode", "next": []}]
        });
        let level = custom_map(name, Some(idle), |json| json["modes"] = serde_json::json!([{"gametypes": ["social_2.0"], "flow": "scripts", "parts": ["disc", "goals"]}]));
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("social_2.0"), level }, 1);
        let players = [0, 1].map(|slot| {
            let a: SocketAddr = format!("10.0.6.{}:1", slot + 1).parse().unwrap();
            let mut p = joined_peer(Uuid::from_u128(slot as u128 + 1));
            (p.slot, p.generation) = (Some(slot), Some(0));
            p.rep_ready = true;
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
            a
        });
        (s, players)
    }

    /// Bug: players of a lobby run by scripts were put on the blue and the orange team in turn.
    #[test]
    fn nobody_is_on_a_side_in_a_lobby_by_scripts() {
        let (mut s, players) = lobby("lobby_team_test");
        assert!(s.scripts.on && !s.social);
        for a in players {
            s.assign_team(a);
        }
        assert_eq!(players.map(|a| s.peers[&a].team), [TEAM_SOCIAL; 2]);
    }

    /// Bug: a goal on the lobby's disc court was nobody's, and the players' games weren't told of it.
    #[test]
    fn a_goal_in_a_lobby_is_the_throwers() {
        let (mut s, players) = lobby("lobby_goal_test");
        assert_eq!(s.arena.phase, Phase::Playing);
        for depth in [-30_000, -34_000, -38_000] {
            s.observe_disc(players[1], &disc_state(1, depth, 1));
        }
        let goal = s.arena.last_goal.expect("remembered");
        assert_eq!((goal.team, goal.scorer), (TEAM_ORANGE, 1));
        for a in players {
            let told = s.peers[&a].t.queued_reliable.iter().find(|m| m.0 == POST_SCORE).expect("told").1.clone();
            assert_eq!((told[0], told[2], told[6]), (TEAM_ORANGE, 2, 1), "team, points, scorer");
        }
    }

    /// Bug: a head on the disc was a grab for the scripts, and a hand wasn't.
    #[test]
    fn scripts_hear_of_a_grab_when_the_disc_is_in_a_hand() {
        let (mut s, [player, _]) = lobby("lobby_grab_test");
        s.scripts.map = None;
        s.arena.server_disc = false;
        s.peers.get_mut(&player).unwrap().generation = Some(0);
        let [grab, release] = ["delegate_OnNetTouchGrab", "delegate_OnNetTouchRelease"].map(symbol);
        let ask = |s: &mut Session, seq: u8, believed: u32, contact: bool| {
            let mut d = [0u8; 0x30];
            d[..4].copy_from_slice(&msg::DISC_OBJECT_ID.to_le_bytes());
            d[4] = seq;
            d[0x10..0x14].copy_from_slice(&believed.to_le_bytes());
            d[0x20] = 1;
            d[0x28] = contact.into();
            s.on_touch(player, &d);
            s.possessions();
            assert_eq!(s.arena.granted, 0);
        };
        let mut stamp = 0;
        let mut heard = |s: &mut Session, in_hand: bool| {
            stamp += 1000;
            let mut state = disc_state(0, 0, stamp);
            state[25] = if in_hand { 2 } else { 0 };
            s.on_mailbox(player, PHYSICS, 1, &state);
            s.scripts.heard.drain(..).map(|e| e.name).filter(|n| [grab, release].contains(n)).collect::<Vec<_>>()
        };
        ask(&mut s, 1, u32::MAX, true);
        assert!(heard(&mut s, false).is_empty(), "a head");
        ask(&mut s, 2, 0, false);
        assert_eq!(heard(&mut s, true), [grab]);
        assert!(heard(&mut s, true).is_empty());
        assert_eq!(heard(&mut s, false), [release]);
    }

    /// A lobby's disc stays with whoever had it last, however quiet his game is about it, and goes home five minutes after it
    /// left his hand.
    #[test]
    fn a_lobbys_disc_goes_home_five_minutes_after_it_was_let_go() {
        let (mut s, [player, _]) = lobby("lobby_disc_home_test");
        s.arena.server_disc = false;
        s.peers.get_mut(&player).unwrap().generation = Some(0);
        let home = s.arena.server_disc_pos();
        let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs));
        let mut state = disc_state(0, home.2 + 5_000, 1);
        for in_hand in [2, 0] {
            state[25] = in_hand;
            s.on_mailbox(player, PHYSICS, 1, &state);
        }
        s.arena.disc_heard = ago(200).unwrap();
        s.arena.let_go = ago(299);
        s.disc_frame(false);
        assert!(!s.arena.server_disc);
        s.arena.let_go = ago(300);
        s.disc_frame(false);
        assert!(s.arena.server_disc && s.arena.parked.is_none());
        assert_eq!(s.arena.server_disc_pos(), home);
        assert!(s.disc_touches().all(|e| e.owner == u32::MAX), "anybody may have it");
    }

    /// Bug: the script of the lobby's brawler room wrote who may punch, and the server refused it.
    #[test]
    fn a_lobbys_script_says_who_may_punch() {
        let (mut s, players) = lobby("lobby_cease_fire_test");
        s.next_script_frame();
        let vars = [0, 1].map(|slot| msg::entrant_hold_var(0, slot).unwrap());
        assert!(s.set_script_hold(vars[0], true) && s.set_script_hold(vars[1], true));
        assert_eq!(vars.map(|var| s.script_hold(var)), [Some(true), Some(true)]);
        assert!(s.set_script_hold(vars[1], false));
        assert_eq!(vars.map(|var| s.script_hold(var)), [Some(true), Some(false)]);
        s.replicate();
        let told = s.peers[&players[0]].t.queued_mailbox.iter().filter(|m| m.0 == REPLICATED_VARS).find_map(|m| msg::var_raw(&m.2, vars[1]));
        assert_eq!(told.map(|bits| bits & 0xff), Some(0), "the others' games know it too");
    }
}
