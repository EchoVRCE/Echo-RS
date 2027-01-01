//! Steps about damage: health, death, the last hit, respawns, punches. Players
//! have health here, and the breakables of the map's file: about any other
//! object the answers are 0 and no, and changing it does nothing. (See
//! `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value};
use echo_server_map::Field;

use super::steps_objects::own_if_unset;
use super::steps_players::{self, NOBODY, player_input};
use super::*;
use crate::engine::gear::{Gear, Out, STUN_PLAYER_MSG, ScriptLife, To, Told};

/// The longest stun a script may ask for.
pub const LONGEST_STUN: f32 = 60.0;
/// The part of a player that has the health: what the events about it name.
const DAMAGEABLE: u64 = symbol("R14NetDamageable");
/// A yes-or-no variable of the map. While a script has it on, players of one team can hurt each other.
const TEAM_DAMAGE: u64 = symbol("team_damage");

#[derive(Default)]
pub struct State {
    /// The scripts' frame `lives` was read in. Only maps that ask have it read.
    read_in: u64,
    lives: [Option<ScriptLife>; MAX_SLOTS],
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::ask("R15CurrentHealthExpression", "output", &["actor", "component"], |s, c| Value::Real(life(s, c).map_or(0.0, |l| l.health))),
        HostStep::ask("R15MaxHealthExpression", "output", &["actor", "component"], |s, c| {
            Value::Real(broken_or_not(s, c).map_or_else(|| most_health(s, c), |(_, max)| max))
        }),
        HostStep::ask("R15CurrentShieldExpression", "output", &["actor", "component"], |s, c| Value::Real(life(s, c).map_or(0.0, |l| l.shield))),
        HostStep::ask("R15MaxShieldExpression", "output", &["actor", "component"], |s, c| Value::Real(most_shield(s, c))),
        HostStep::ask("R15NetDamageableIsDeadExpression", "output", &["actor", "component"], |s, c| Value::Flag(life(s, c).is_some_and(|l| l.dead))),
        HostStep::ask("R15NetDamageableLastHitShooterExpression", "output", &["actor", "component"], last_shooter),
        // Hits a player's own game counts for its own show: a server has none.
        HostStep::ask("R15NetDamageableDequeueLocalHitInfoExpression", "index", &["actor", "component"], |_, _| Value::Int(-1)),
        HostStep::ask("R15NetDamageableLocalHitInfoExpression", "damage", &["actor", "component", "index"], |_, _| Value::Real(0.0)),
        HostStep::ask("R15NetDamageableLocalHitInfoExpression", "killed", &["actor", "component", "index"], |_, _| Value::Flag(false)),
        HostStep::ask("R15NetDamageableLocalHitInfoExpression", "position", &["actor", "component", "index"], |_, _| Value::Vector([0.0; 4])),
        HostStep::act("R15NetDamageableSetCurrentHealthNode", &["actor", "arg1", "component"], set_health).price(4),
        // `hold` is known to this server only: the player stays dead until the same step runs without it.
        HostStep::act("R15DamageableRespawnNode", &["actorname", "componentname", "hold"], |s, c| {
            let hold = c.flag(2);
            change(s, c, if hold { Gear::script_hold } else { Gear::script_respawn }, |gear, wall| gear.script_barrier_back(wall, hold))
        })
        .price(4),
        // Switches of a player's own game, where the script runs too: nothing goes over the network for them.
        HostStep::act("R15NetPunchEnablePunchingNode", &["actor", "arg1", "component"], |_, _| Act::Done),
        HostStep::act("R15NetPunchEnableBlockingNode", &["actor", "arg1", "component"], |_, _| Act::Done),
        HostStep::act("R15NetPunchableStunNode",&["actor", "stunlength", "stunner", "componentname"], stun).price(4),
    ]
}

/// Whether `before` has nothing to do.
pub fn settled(s: &Session) -> bool {
    s.gear.told.is_empty() && s.gear.team_damage == team_damage(s) && s.gear.team_shots == team_shots(s)
}

fn team_damage(s: &Session) -> bool {
    !s.scripts.silent && s.scripts.vars.get(TEAM_DAMAGE).is_some_and(|v| v != 0)
}

fn team_shots(s: &Session) -> bool {
    !s.scripts.silent && s.scripts.state.more_players.friendly_fire
}

/// Tells the scripts what happened to players since they last ran, component by component as native does, and the two
/// global events. Those name the player here too; whom native names isn't known.
pub fn before(s: &mut Session) {
    s.gear.team_shots = team_shots(s);
    s.gear.team_damage = team_damage(s);
    let mut told = std::mem::take(&mut s.gear.told);
    for (who, what) in told.drain(..) {
        let Some(player) = s.peers.get(&who) else { continue };
        let Some(slot) = player.slot else { continue };
        let actor = player_actor(slot, player.generation.unwrap_or(player.genidx));
        tell(s, actor, what);
        let global = match what {
            Told::Damaged => Some(symbol("ondamaged")),
            Told::Killed => Some(symbol("onkilled")),
            Told::ShieldGone | Told::Respawned => None,
        };
        if let Some(global) = global {
            s.tell_scripts(Event::about(global, actor));
        }
    }
    s.gear.told = told;
}

/// The event of the object's own part.
pub fn tell(s: &mut Session, actor: u64, what: Told) {
    let name = match what {
        Told::Damaged => symbol("delegate_OnDamaged"),
        Told::ShieldGone => symbol("delegate_OnShieldsDestroyed"),
        Told::Killed => symbol("delegate_OnDeath"),
        Told::Respawned => symbol("delegate_OnRespawn"),
    };
    s.tell_scripts(Event { module: DAMAGEABLE, ..Event::about(name, actor) });
}

pub fn after(_: &mut Session) {}

/// The breakable in input 0, or else the one the script sits on.
fn breakable(s: &Session, c: &Call) -> Option<u16> {
    s.fixtures.as_ref()?;
    s.breakable(own_if_unset(c, 0))
}

/// Its health and the most it can have.
pub fn broken_or_not(s: &Session, c: &Call) -> Option<(f32, f32)> {
    s.gear.barrier_life(breakable(s, c)?)
}

/// Of a player, or of an object that this server gives no health: what its level says.
pub fn most_health(s: &mut Session, c: &Call) -> f32 {
    match life(s, c) {
        Some(_) => ScriptLife::MAX_HEALTH,
        None => steps_values::real_of(s, own_if_unset(c, 0), steps_values::part(c, 1), Field::MaxHealth).unwrap_or(0.0),
    }
}

/// A player's shield, or what the object's level says. The server gives walls none.
pub fn most_shield(s: &mut Session, c: &Call) -> f32 {
    if breakable(s, c).is_none() && life(s, c).is_some() {
        return ScriptLife::MAX_SHIELD;
    }
    steps_values::real_of(s, own_if_unset(c, 0), steps_values::part(c, 1), Field::MaxShield).unwrap_or(0.0)
}

/// The life of the player in input 0. All players' are read once in a frame, on the first question.
pub fn life(s: &mut Session, c: &Call) -> Option<ScriptLife> {
    if let Some(wall) = breakable(s, c) {
        let (health, _) = s.gear.barrier_life(wall)?;
        return Some(ScriptLife {
            health,
            shield: 0.0,
            dead: health <= 0.0,
            shooter: s.breakable_hit_by(wall),
            gun: 0,
            respawning: false,
            since_hit: None,
            since_death: None,
            hit: Default::default(),
        });
    }
    let slot = player_input(s, c, 0)?.slot;
    if s.scripts.state.damage.read_in != s.scripts.frames {
        let mut lives = [None; MAX_SLOTS];
        for (life, addr) in lives.iter_mut().zip(&s.slot_addr) {
            *life = addr.as_ref().map(|a| s.gear.script_life(a));
        }
        s.scripts.state.damage = State { read_in: s.scripts.frames, lives };
    }
    s.scripts.state.damage.lives.get(slot).copied().flatten()
}

/// Nobody if whoever hit them has left since.
fn last_shooter(s: &mut Session, c: &Call) -> Value {
    let shooter = life(s, c).map_or(u32::MAX, |l| l.shooter);
    steps_players::user_by_id(s, shooter).map_or(NOBODY, |u| u.id_value())
}

fn set_health(s: &mut Session, c: &Call) -> Act {
    let health = c.real(1);
    change(s, c, |gear, who| gear.script_set_health(who, health), |gear, wall| gear.script_barrier_health(wall, health))
}

pub fn change(s: &mut Session, c: &Call, how: impl FnOnce(&mut Gear, SocketAddr) -> Vec<Out>, wall: impl FnOnce(&mut Gear, u16) -> Option<Vec<Out>>) -> Act {
    if let Some(handle) = breakable(s, c).filter(|_| !s.scripts.silent) {
        let Some(messages) = wall(&mut s.gear, handle) else { return Act::Dropped };
        for o in messages {
            s.send_gear(SocketAddr::from(([0, 0, 0, 0], 0)), o);
        }
        return Act::Done;
    }
    let Some(player) = player_input(s, c, 0).filter(|_| !s.scripts.silent) else {
        return Act::Done;
    };
    let Some(addr) = s.slot_addr.get(player.slot).copied().flatten() else {
        return Act::Done;
    };
    for o in how(&mut s.gear, addr) {
        s.send_gear(addr, o);
    }
    s.scripts.state.damage.read_in = 0;
    Act::Done
}

/// As a punch would, but the length is the script's. Without a stunner it counts as the player's own doing.
fn stun(s: &mut Session, c: &Call) -> Act {
    let Some(victim) = player_input(s, c, 0).filter(|_| !s.scripts.silent) else {
        return Act::Done;
    };
    let stunner = player_input(s, c, 2).unwrap_or(victim);
    let secs = c.real(1);
    let Some(addr) = s.slot_addr.get(victim.slot).copied().flatten().filter(|_| secs > 0.0) else {
        return Act::Done;
    };
    let body = [victim.id, stunner.id, secs.min(LONGEST_STUN).to_bits(), 0].map(u32::to_le_bytes).concat();
    s.send_gear(addr, Out::new(To::All, STUN_PLAYER_MSG, body));
    Act::Done
}

#[cfg(test)]
pub mod tests {
    use serde_json::json;

    use super::super::steps_players::tests::{actor, answers, match_with, run};
    use super::*;
    use crate::engine::map_file::tests::custom_map;

    /// Stand A, stand B, the wall.
    const VARS: [u64; 3] = [0xe0_0001, 0xe0_0002, 0xe0_0003];
    const STAND: u64 = 0x0000_01dd_3f80_0000;
    const CRATE: u32 = 5;

    /// Two players on a made-up map with a gun stand, a wall that breaks and a crate, whose own script runs the match.
    pub fn own_map(name: &str) -> (Session, [SocketAddr; 2], u32) {
        own_map_with(name, |_| ())
    }

    pub fn own_map_with(name: &str, change: impl FnOnce(&mut serde_json::Value)) -> (Session, [SocketAddr; 2], u32) {
        let program = json!({"program": 1, "name": "own", "threads": 4, "vars": [], "functions": [], "starts": [{"on": "start", "step": 0}],
            "steps": [{"id": "1", "do": "While", "next": []}], "values": []});
        let level = custom_map(name, Some(program), |json| {
            json["requires"].as_array_mut().unwrap().push("objects/1".into());
            json["ids"]["targets"]["stand"] = "main/2".into();
            json["ids"]["targets"]["wall"] = "main/3".into();
            let vars = json["vars"]["streams"][0].as_array_mut().unwrap();
            for key in &VARS[..2] {
                // As in the game's files: nobody is named as its writer.
                vars.push(json!({"key": format!("{key:016x}"), "type": "raw", "raw": format!("{STAND:016x}"), "writer": "none"}));
            }
            vars.push(json!({"key": format!("{:016x}", VARS[2]), "type": "bool", "start": true, "writer": "mode"}));
            json["places"]["stations"] = json!([{"target": "stand", "kind": "gear", "keys": VARS[..2].iter().map(|k| format!("{k:016x}")).collect::<Vec<_>>()}]);
            json["places"]["breakables"] = json!([{"id": "wall", "slot": 105, "target": "wall", "health": 50, "key": format!("{:016x}", VARS[2]),
                "box": {"centre": [1, 0, 0], "half": [1, 1, 0.1]}}]);
            json["objects"] = json!({"loose": [{"id": "crate", "level": "main", "entry": CRATE, "places": [{"at": [1, 2, 3]}]}]});
            json["modes"] = json!([{"gametypes": ["echo_combat"], "flow": "scripts", "parts": ["gear", "breakables", "loose_objects"]}]);
            change(json);
        });
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        let peers = std::mem::take(&mut s.peers);
        let slots = std::mem::take(&mut s.slot_addr);
        s = Session::new(SessionInfo { level, mode: symbol("echo_combat"), ..s.info }, 1);
        (s.peers, s.slot_addr) = (peers, slots);
        for p in s.peers.values_mut() {
            p.joined_at = Some(Instant::now() - Duration::from_secs(120));
        }
        assert!(s.scripts.on);
        // As while they run: what they hear waits in `heard`.
        s.scripts.map = None;
        let players = [0, 1].map(|slot| s.slot_addr[slot].unwrap());
        (s, players, level as u32)
    }

    /// Guards a map by its own scripts against losing what the game's engine does: a gun taken is gone for everybody and
    /// comes back with its player's leaving, a wall breaks and returns, for the scripts and in the variables.
    #[test]
    fn stands_and_walls_of_a_map_by_its_own_scripts() {
        use crate::engine::{gear::SET_BITS, props::{STATION_TAKEN_A, STATION_TAKEN_B}};
        let (mut s, [first, _], _) = own_map("mpl_own_fixtures_test");
        let map = s.map.clone().unwrap();
        let [stand, wall] = ["stand", "wall"].map(|t| map.map().target(t)[0]);
        let vars = |s: &Session| VARS.map(|key| s.scripts.vars.get(key).unwrap());
        assert_eq!(vars(&s), [STAND, STAND, 1]);
        for name in [STATION_TAKEN_A, STATION_TAKEN_B] {
            s.on_client_event(first, &component_event(name, 0, stand, FILTER_ALL));
        }
        assert_eq!(vars(&s), [0x0000_01dd_0000_0000, 0x0000_01dd_0000_0000, 1], "taken");
        let mut sent = Vec::new();
        s.scripts.vars.changed_of(0, &mut sent);
        assert_eq!(sent.len(), 2, "both go out");
        s.send_gear(first, Out::new(To::All, SET_BITS, vec![0; 8]));
        assert_eq!(vars(&s), [STAND, STAND, 1], "its player left");

        let name = map.object_at(wall).unwrap();
        let respawn = |hold: bool| format!(r#"{{"actorname": {{"s": "{name:016x}"}}, "hold": {{"b": {hold}}}}}"#);
        let q = |s: &mut Session| {
            let who = format!(r#"{{"actor": {{"s": "{name:016x}"}}}}"#);
            answers(s, &["R15CurrentHealthExpression", "R15NetDamageableIsDeadExpression"].map(|step| (step, "output", who.as_str())))
        };
        assert_eq!(q(&mut s), [Value::Real(50.0), Value::Flag(false)]);
        s.scripts.heard.clear();
        let health = format!(r#"{{"actor": {{"s": "{name:016x}"}}, "arg1": {{"r": 0.0}}}}"#);
        run(&mut s, "R15NetDamageableSetCurrentHealthNode", &health);
        s.fixtures_frame();
        assert_eq!(vars(&s)[2], 0, "broken");
        assert_eq!(q(&mut s), [Value::Real(0.0), Value::Flag(true)]);
        let heard: Vec<_> = s.scripts.heard.drain(..).filter(|e| e.module == DAMAGEABLE).map(|e| (e.name, e.object)).collect();
        assert_eq!(heard, [(symbol("delegate_OnDamaged"), name), (symbol("delegate_OnDeath"), name)]);
        s.gear.due(Instant::now() + Duration::from_secs(31));
        s.fixtures_frame();
        assert_eq!(vars(&s)[2], 1, "back by itself after its 30 s");
        run(&mut s, "R15NetDamageableSetCurrentHealthNode", &health);
        run(&mut s, "R15DamageableRespawnNode", &respawn(true));
        s.gear.due(Instant::now() + Duration::from_secs(60));
        s.fixtures_frame();
        assert_eq!(vars(&s)[2], 0, "a script keeps it away");
        run(&mut s, "R15DamageableRespawnNode", &respawn(false));
        s.fixtures_frame();
        assert_eq!(vars(&s)[2], 1, "and brings it back");
    }

    /// Everybody, and the server's own scripts.
    fn send(event: u64) -> String {
        format!(r#"{{"name": {{"s": "{event:016x}"}}, "peer": {{"s": "5045455200000002"}}, "relay": {{"b": true}}, "teamid": {{"i": -1}}}}"#)
    }

    /// Bug: Dyson's walls that don't come back by time stayed broken for the rest of a match by its scripts.
    #[test]
    fn walls_are_whole_again_in_a_new_round() {
        let (mut s, [first, _], _) = own_map_with("mpl_own_new_round_test", |json| json["places"]["breakables"][0]["back_after_ms"] = 0.into());
        let map = s.map.clone().unwrap();
        let handle = map.map().target("wall")[0];
        let wall = map.object_at(handle).unwrap();
        let broken = format!(r#"{{"actor": {{"s": "{wall:016x}"}}, "arg1": {{"r": 0.0}}}}"#);
        let begin = Instant::now();
        s.scripts.clock = Some(begin);
        for (round, wait) in [0, 1000].into_iter().enumerate() {
            run(&mut s, "R15NetDamageableSetCurrentHealthNode", &broken);
            s.fixtures_frame();
            assert_eq!((s.gear.barrier_life(handle).unwrap().0, s.scripts.vars.get(VARS[2])), (0.0, Some(0)), "round {round}");
            for _ in 0..100 {
                run(&mut s, "R15NetSendEventNode", &send(symbol("nevt_round_restart")));
            }
            s.scripts.clock = Some(begin + Duration::from_millis(wait));
            s.peers.get_mut(&first).unwrap().t.queued_reliable.clear();
            s.fixtures_frame();
            assert_eq!((s.gear.barrier_life(handle).unwrap().0, s.scripts.vars.get(VARS[2])), (50.0, Some(1)), "round {round}");
            assert_eq!(s.peers[&first].t.queued_reliable.len(), 2, "its event and its health, once");
        }
    }

    /// Bug: Fission's pillars took half of a bullet's damage in a match by its scripts, broke like walls at the end of it,
    /// and their event had another sender than in the game. They are known by the variable they move by.
    #[test]
    fn a_pillar_of_a_map_by_its_own_scripts_moves_and_never_breaks() {
        let progress = symbol("net_target_progress");
        let (mut s, [first, _], _) = own_map_with("mpl_own_pillar_test", |json| {
            let handle = json["ids"]["levels"][0]["entries"][4]["handles"][0].as_str().and_then(|h| u16::from_str_radix(h, 16).ok()).unwrap();
            let key = echo_server_map::object_var_key(symbol("mpl_own_pillar_test"), handle, echo_server_map::FIRST_SCRIPT, progress);
            json["ids"]["targets"]["pillar"] = "main/4".into();
            json["vars"]["streams"][0].as_array_mut().unwrap().push(json!({"key": format!("{key:016x}"), "type": "real", "start": 1.0, "writer": "mode",
                "of": {"target": "pillar", "var": format!("{progress:016x}")}}));
            json["places"]["breakables"].as_array_mut().unwrap().push(json!({"id": "pillar", "slot": 3, "target": "pillar", "health": 1000,
                "box": {"centre": [9, 0, 0], "half": [1, 1, 0.1]}}));
        });
        let map = s.map.clone().unwrap();
        let [wall, pillar] = ["wall", "pillar"].map(|t| map.map().target(t)[0]);
        let file = s.fixtures.as_ref().unwrap().file.clone();
        assert_eq!((file.is_pillar(wall), file.is_pillar(pillar)), (false, true));

        let mut shot = vec![0; 64];
        shot[32] = 3;
        shot[36] = 1;
        shot[40..44].copy_from_slice(&map.map().level.to_le_bytes()[..4]);
        shot[44..48].copy_from_slice(&9f32.to_le_bytes());
        shot[48] = 6;
        s.gear.on_message(first, crate::engine::gear::BULLET_COLLISION, &shot, Instant::now());
        assert_eq!(s.gear.barrier_life(pillar), Some((991.0, 1000.0)), "a gun's plain damage");
        let object = map.object_at(pillar).unwrap();
        for (health, left) in [("0.0", 0.0), ("1000.0", 1000.0)] {
            run(&mut s, "R15NetDamageableSetCurrentHealthNode", &format!(r#"{{"actor": {{"s": "{object:016x}"}}, "arg1": {{"r": {health}}}}}"#));
            assert_eq!(s.gear.barrier_life(pillar), Some((left, 1000.0)));
            assert!(s.gear.due(Instant::now() + Duration::from_secs(60)).is_empty(), "no wall's break, no wall's return");
        }

        s.scripts.handles = vec![pillar];
        // As in every frame of the scripts: it sets how many events they may send.
        super::super::steps_own::before(&mut s);
        s.peers.get_mut(&first).unwrap().t.queued_reliable.clear();
        run(&mut s, "R15NetSendEventNode", &send(0xe1));
        let sent = std::mem::take(&mut s.peers.get_mut(&first).unwrap().t.queued_reliable);
        let native = component_event(0xe1, echo_server_map::FIRST_SCRIPT, pillar, FILTER_ALL | 8);
        assert_eq!(sent.iter().filter(|m| m.1 == native).count(), 2, "{sent:x?}");
    }

    /// Guards the players against a script that breaks a wall and brings it back without end: half of what that sends
    /// goes out a moment later, past the scripts' own limits.
    #[test]
    fn a_wall_breaks_and_returns_so_often_and_no_more() {
        let (mut s, _, _) = own_map("mpl_own_wall_flood_test");
        let map = s.map.clone().unwrap();
        let wall = map.object_at(map.map().target("wall")[0]).unwrap();
        let broken = format!(r#"{{"actor": {{"s": "{wall:016x}"}}, "arg1": {{"r": 0.0}}}}"#);
        let back = format!(r#"{{"actorname": {{"s": "{wall:016x}"}}, "hold": {{"b": false}}}}"#);
        let healed = broken.replace("0.0", "50.0");
        for (step, repair) in [("R15DamageableRespawnNode", &back), ("R15NetDamageableSetCurrentHealthNode", &healed)] {
            let mut sent_later = || {
                for _ in 0..1000 {
                    run(&mut s, "R15NetDamageableSetCurrentHealthNode", &broken);
                    run(&mut s, step, repair);
                }
                s.gear.due(Instant::now() + Duration::from_millis(500)).len()
            };
            let began = Instant::now();
            let sent = sent_later() + sent_later();
            let seconds = began.elapsed().as_secs() as usize + 1;
            assert!((256..=256 * seconds).contains(&sent), "{sent} sent in {seconds} s, not 64 rounds of 4 in each");
            std::thread::sleep(Duration::from_millis(1100));
        }
    }

    /// Guards the players against every other way to have messages sent after the scripts have run.
    #[test]
    fn what_scripts_cause_counts_as_theirs_when_it_goes_out_later() {
        let (mut s, [first, second], _) = own_map("mpl_own_late_messages_test");
        let batch = || (0..1000).map(|_| (first, Out::new(To::All, crate::engine::gear::SET_BITS, vec![1; 8]))).collect::<Vec<_>>();
        let queued = |s: &mut Session| std::mem::take(&mut s.peers.get_mut(&second).unwrap().t.queued_reliable).len();
        s.open_gate();
        let by_script = batch();
        s.close_gate();
        queued(&mut s);
        s.send_gear_due(by_script);
        assert_eq!(queued(&mut s), 256);
        s.send_gear_due(batch());
        assert_eq!(queued(&mut s), 1000, "the server's own rules have no such limit");
    }

    /// Guards the other players' events against one whose game takes a gun and puts it back without end.
    #[test]
    fn a_flood_at_a_gun_station_is_heard_in_part() {
        let (mut s, [first, _], _) = own_map("mpl_own_station_flood_test");
        s.scripts.heard.clear();
        let handle = s.fixtures.as_ref().unwrap().file.stand_handles().next().unwrap();
        for _ in 0..500 {
            s.fixture_event(first, crate::engine::props::STATION_TAKEN_A, handle);
            s.fixture_event(first, crate::engine::props::STATION_BACK_A, handle);
        }
        assert_eq!(s.scripts.heard.len(), 20);
        s.fixture_event(first, crate::engine::props::STATION_TAKEN_A, handle);
        assert_eq!(s.scripts.vars.get(VARS[0]).unwrap() as u32, 0, "it is gone for the others all the same");
    }

    /// Guards the loose objects of a map file: whoever touches one has it, only his game moves it, the others see that,
    /// and the server has it where he left it when he goes.
    #[test]
    fn a_crate_goes_from_hand_to_hand() {
        use crate::engine::props;
        let (mut s, [first, second], set) = own_map("mpl_own_crate_test");
        let sent = |s: &mut Session, to: SocketAddr| -> Vec<Vec<u8>> {
            let all = std::mem::take(&mut s.peers.get_mut(&to).unwrap().t.queued_mailbox);
            all.into_iter().filter(|m| m.0 == PHYSICS && m.2[4..8] == set.to_le_bytes()).map(|m| m.2).collect()
        };
        s.loose_frame(0, 1_000_000);
        assert_eq!(sent(&mut s, first).len(), 1);
        let mut state = sent(&mut s, second).pop().expect("the server's own");
        assert_eq!(state[..4], [0xff; 4]);
        let start = props::first_body(&state).unwrap().p;
        assert!((0..3).all(|k| (start[k] - [1.0, 2.0, 3.0][k]).abs() < 0.002), "{start:?}");

        state[..4].fill(0);
        // 4.096 m along x.
        state[24 + 87 / 8] ^= 1 << (87 % 8);
        s.on_mailbox(second, PHYSICS, 7, &state);
        assert!(sent(&mut s, first).is_empty(), "nobody gave it to him");
        let mut ask = [0u8; 0x30];
        ask[..4].copy_from_slice(&set.to_le_bytes());
        ask[4] = 1;
        ask[0x10..0x14].fill(0xff);
        ask[0x14] = CRATE as u8;
        ask[0x18..0x20].fill(0xff);
        ask[0x20] = 1;
        ask[0x28] = 1;
        s.on_touch(first, &ask);
        s.on_mailbox(first, PHYSICS, 7, &state);
        let seen = sent(&mut s, second).pop().expect("the other player sees it");
        let there = props::first_body(&seen).unwrap().p;
        assert!((there[0] - start[0]).abs() > 4.0);
        s.loose_frame(0, 1_100_000);
        assert!(sent(&mut s, second).is_empty(), "while he has it the server sends none");
        s.on_touch(second, &{
            let mut ask = ask;
            ask[8] = 1;
            ask[0x0c] = 1;
            ask
        });
        s.on_mailbox(second, PHYSICS, 7, &state);
        assert!(sent(&mut s, first).is_empty(), "he asked for it as nobody's, so he doesn't get it");
        s.drop_peer(first, None);
        s.loose_frame(0, 1_200_000);
        let left = sent(&mut s, second).pop().expect("the server's again");
        assert_eq!((left[..4].to_vec(), props::first_body(&left).unwrap().p), (vec![0xff; 4], there));
    }

    /// Guards taking a map's object from another player: his own request works at the first try, one in his name does not.
    #[test]
    fn a_crate_is_taken_from_another_player_at_the_first_try() {
        let (mut s, [first, second], set) = own_map("mpl_own_crate_taken_test");
        s.loose_frame(0, 1_000_000);
        let ask = |s: &mut Session, from: SocketAddr, who: u8, believed: u32| {
            let mut d = [0u8; 0x30];
            d[..4].copy_from_slice(&set.to_le_bytes());
            d[4] = 1;
            (d[8], d[0x0c]) = (who, who);
            d[0x10..0x14].copy_from_slice(&believed.to_le_bytes());
            d[0x14] = CRATE as u8;
            d[0x18..0x20].fill(0xff);
            d[0x20] = 1;
            s.on_touch(from, &d);
            s.touch[&(u64::from(set), u32::from(CRATE))].owner
        };
        assert_eq!(ask(&mut s, first, 0, u32::MAX), 0);
        s.possessions();
        assert_eq!(ask(&mut s, first, 1, 0), 0, "asked for by somebody else");
        assert_eq!(ask(&mut s, second, 1, 0), 1);
    }

    /// Bug: a zone that heals and the regeneration took turns with the regeneration flag, and each time the players' games
    /// started its sound again.
    #[test]
    fn a_script_that_heals_leaves_the_regeneration_flag_alone() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let who = s.slot_addr[0].unwrap();
        s.gear.hurt(who, 170.0, crate::engine::gear::HURT_EXPLOSION, [0.0; 3], [1; 8], None);
        let flag = |out: Vec<Out>| out[0].body[20] & 8 != 0;
        assert!(!flag(s.gear.script_set_health(who, 50.0)), "hurt just now");
        s.gear.regen_frame(Instant::now() + Duration::from_secs(30), false);
        assert!(flag(s.gear.script_set_health(who, 60.0)));
    }

    #[test]
    fn health_death_the_shooter_and_a_respawn() {
        let mut s = match_with(&[(0, TEAM_BLUE), (3, TEAM_ORANGE)]);
        let input = |player: usize| format!(r#""actor": {{"s": "{:016x}"}}"#, actor(player));
        let q = |s: &mut Session, player: usize| {
            let who = format!("{{{}}}", input(player));
            let steps = ["R15CurrentHealthExpression", "R15CurrentShieldExpression", "R15NetDamageableIsDeadExpression", "R15NetDamageableLastHitShooterExpression"];
            answers(s, &steps.map(|step| (step, "output", who.as_str())))
        };
        let whole = [Value::Real(7.0), Value::Real(112.0), Value::Flag(false), NOBODY];
        assert_eq!(q(&mut s, 0), whole);
        assert_eq!(q(&mut s, 9)[0], Value::Real(0.0), "nobody there");

        let set = |health: f32| format!(r#"{{{}, "arg1": {{"r": {health:?}}}}}"#, input(0));
        run(&mut s, "R15NetDamageableSetCurrentHealthNode", &set(3.0));
        assert_eq!(q(&mut s, 0)[..2], [Value::Real(3.0), Value::Real(112.0)]);
        run(&mut s, "R15NetDamageableSetCurrentHealthNode", &set(0.0));
        assert_eq!(q(&mut s, 0)[..3], [Value::Real(0.0), Value::Real(112.0), Value::Flag(false)], "not dead yet");
        let addr = s.slot_addr[0].unwrap();
        s.scripts.on = true;
        // One damage: the shield holds it off, but there is no health under it.
        assert!(!s.gear.hurt(addr, 1.0, crate::engine::gear::Harm::Shot(0), [0.0; 3], [0; 8], None).is_empty());
        s.scripts.state.damage.read_in = 0;
        assert_eq!(q(&mut s, 0)[..3], [Value::Real(0.0), Value::Real(0.0), Value::Flag(true)], "the next hit kills");
        before(&mut s);
        let heard = |s: &mut Session| s.scripts.heard.drain(..).map(|e| (e.name, e.object, e.module)).collect::<Vec<_>>();
        let (part, me) = (0xc9dc_08cf_c2f5_920f, actor(0));
        assert_eq!(
            heard(&mut s),
            [
                (0xd7c8_d476_f727_e09a, me, part),
                (symbol("ondamaged"), me, Event::NOBODY),
                (0xa4c9_beee_d373_373e, me, part),
                (symbol("onkilled"), me, Event::NOBODY),
            ]
        );
        run(&mut s, "R15NetDamageableSetCurrentHealthNode", &set(5.0));
        assert_eq!(q(&mut s, 0)[..3], [Value::Real(5.0), Value::Real(0.0), Value::Flag(false)], "alive again");
        before(&mut s);
        assert_eq!(heard(&mut s), [], "without a respawn");
        s.gear.hurt(addr, 9.0, crate::engine::gear::Harm::Shot(0), [0.0; 3], [0; 8], None);
        let respawn = |hold: bool| format!(r#"{{"actorname": {{"s": "{:016x}"}}, "hold": {{"b": {hold}}}}}"#, actor(0));
        run(&mut s, "R15DamageableRespawnNode", &respawn(true));
        let ask = [0; 16];
        assert!(s.gear.on_message(addr, crate::engine::gear::PLAYER_RESPAWN, &ask, Instant::now()).is_empty(), "his game's ask");
        s.gear.due(Instant::now() + Duration::from_secs(60));
        s.scripts.state.damage.read_in = 0;
        assert_eq!(q(&mut s, 0)[2], Value::Flag(true), "held");
        run(&mut s, "R15DamageableRespawnNode", &respawn(false));
        assert_eq!(q(&mut s, 0)[..3], whole[..3]);

        // A living player too, in a match as well.
        s.gear.set_match(1);
        before(&mut s);
        heard(&mut s);
        run(&mut s, "R15NetDamageableSetCurrentHealthNode", &set(2.0));
        run(&mut s, "R15DamageableRespawnNode", &respawn(false));
        assert_eq!(q(&mut s, 0)[..3], whole[..3]);
        before(&mut s);
        assert_eq!(heard(&mut s), [(0xd7de_d068_e621_f290, me, part)]);
        run(&mut s, "R15NetPunchableStunNode", &format!(r#"{{{}, "stunlength": {{"r": 2.0}}}}"#, input(3)));
    }
}
