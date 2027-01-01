//! Whole matches by the server's own rules, seen through every value that goes out to the players.

use super::super::server_mute_tests::joined_peer;
use super::*;
use crate::engine::combat::{Phase as CombatPhase, Player};
use crate::engine::map_file::tests::{custom_arena, custom_combat, custom_combat_by_rules};
use crate::engine::msg::{REPLICATED_VARS, VAR_GAME_STATE, vars_of};

const PAYLOAD_MOTION: u64 = 0x70ab_e536_3113_cdf7;
const PAYLOAD_DIRECTION: u64 = 0xc78a_fe76_b073_4e3a;

/// Everything one player's game has been told of the shared variables, by stream and name.
#[derive(Default)]
struct Told {
    now: HashMap<(u8, u64), u64>,
    /// The value before the last change, and the frame of that change.
    before: HashMap<(u8, u64), (u64, u64)>,
    /// Variables that left a value and were back at it within a second: what two senders do to one.
    jumps: Vec<String>,
}

impl Told {
    fn hear(&mut self, s: &mut Session, who: SocketAddr, frame: u64) {
        for (_, _, body) in s.peers.get_mut(&who).unwrap().t.queued_mailbox.drain(..).filter(|m| m.0 == REPLICATED_VARS) {
            for (key, value) in vars_of(&body) {
                let key = (body[8], key);
                let Some(old) = self.now.insert(key, value).filter(|old| *old != value) else { continue };
                if let Some((_, at)) = self.before.insert(key, (old, frame)).filter(|(was, at)| *was == value && frame - at < frame_hz()) {
                    self.jumps.push(format!("{:016x}: {value:x}, {old:x} in frame {at}, {value:x} in frame {frame}", key.1));
                }
            }
        }
    }
}

fn join(s: &mut Session, slot: usize) -> SocketAddr {
    let a: SocketAddr = format!("10.0.7.{}:1", slot + 1).parse().unwrap();
    let mut p = joined_peer(Uuid::from_u128(slot as u128 + 1));
    (p.slot, p.team, p.rep_ready) = (Some(slot), slot as u8 % 2, true);
    s.slot_addr[slot] = Some(a);
    s.peers.insert(a, p);
    a
}

/// Plays `steps` tenths of a second by `rules` for two players who never confirm a full set. A third comes at `late`: what he
/// is told at once has to be what the first one knows, and a second later he knows everything. 0 for no third.
fn watch(s: &mut Session, steps: u64, late: u64, mut rules: impl FnMut(&mut Session)) -> Told {
    let players = [join(s, 0), join(s, 1)];
    let (mut told, mut third) = (Told::default(), None);
    for step in 1..=steps {
        rules(s);
        s.next_script_frame();
        if step == late {
            third = Some((join(s, 2), Told::default()));
        }
        s.frame = step * frame_hz() / 10;
        s.wire_frame = s.frame;
        s.replicate();
        told.hear(s, players[0], step * frame_hz() / 10);
        if let Some((third, knows)) = third.as_mut().filter(|_| step <= late + 10) {
            knows.hear(s, *third, 0);
            let other: Vec<_> = knows.now.iter().filter(|(key, value)| told.now.get(*key).is_some_and(|v| v != *value)).collect();
            assert!(other.is_empty(), "the late joiner is told something else: {other:x?}");
            // In the arena all of the rules' variables go out once a second, as in the original.
            if s.combat.is_some() || step == late + 10 {
                let untold: Vec<_> = told.now.keys().filter(|key| !knows.now.contains_key(*key)).collect();
                assert!(untold.is_empty(), "the late joiner is told {} variables, not these: {untold:x?}", knows.now.len());
            }
        }
        s.peers.values_mut().for_each(|p| p.t.queued_mailbox.clear());
    }
    told
}

fn combat_step(s: &mut Session, players: &[Player]) {
    let c = s.combat.as_mut().unwrap();
    c.set_payload_holders(players.iter().map(|p| p.3).collect());
    c.step(0.1, players);
}

/// Guards players against values that jump between the running and the start ones: a set goes out until it is confirmed.
#[test]
fn full_sets_hold_the_running_values_on_a_map_file_by_the_servers_rules() {
    use crate::engine::combat::LEVEL_DYSON;
    let combat = [
        (custom_combat_by_rules("mpl_own_capture_full_sets", "capture"), true),
        (custom_combat_by_rules("mpl_own_payload_full_sets", "payload"), true),
        (LEVEL_DYSON, false),
    ];
    for (level, has_file) in combat {
        for mode in ["echo_combat", "echo_combat_private"] {
            let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol(mode), level }, 1);
            assert_eq!((s.map.is_some(), s.scripts.on), (has_file, false));
            let late = if has_file { 700 } else { 0 };
            let told = watch(&mut s, 1200, late, |s| combat_step(s, &[(0, true, Some([500.0; 3]), 0), (1, true, Some([500.0; 3]), 1)]));
            assert!(told.jumps.is_empty(), "{mode} on {level:016x}: {:#?}", told.jumps);
            if has_file {
                assert_eq!(told.now[&(0, VAR_GAME_STATE)], s.combat.as_ref().unwrap().state, "{mode} on {level:016x}");
            }
        }
    }
    let level = custom_arena("mpl_own_arena_full_sets");
    for mode in ["echo_arena", "echo_arena_private"] {
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol(mode), level }, 1);
        let told = watch(&mut s, 1200, 700, |s| (0..frame_hz() / 10).for_each(|_| s.arena_rules()));
        assert!(told.jumps.is_empty(), "{mode}: {:#?}", told.jumps);
        assert_eq!(told.now[&(0, VAR_GAME_STATE)], s.arena.state, "{mode}");
    }
}

/// Guards what reads who has the disc from the game (overlays, stream tools): the game's program sends it in every match with
/// the disc, so a file whose scripts run the arena doesn't list it. Bug: then nobody was told.
#[test]
fn the_discs_owner_is_sent_without_a_row_in_the_file() {
    let program = serde_json::json!({
        "program": 1, "name": "rules", "threads": 1, "vars": [], "functions": [], "values": [],
        "starts": [{"on": "event", "step": 0, "event": "00000000000000e1"}],
        "steps": [{"id": "1", "do": "R15NetIsServerNode", "next": []}]});
    let level = crate::engine::map_file::tests::custom_map("mpl_own_disc_owner", Some(program), |json| {
        json["modes"] = serde_json::json!([{"gametypes": ["echo_arena"], "flow": "scripts", "parts": ["disc", "goals"]}]);
    });
    let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level }, 1);
    assert!(s.scripts.on && s.follows_disc);
    assert_eq!(s.scripts.vars.get(VAR_DISC_OWNER), None, "the file has no row for it");
    let player = join(&mut s, 0);
    // Before play the game doesn't send it either.
    s.scripts.vars.put(VAR_GAME_STATE, ST_PLAYING, u64::MAX);
    let mut owners = Vec::new();
    for frame in 1..=3 * frame_hz() {
        s.arena.server_disc = false;
        s.arena.disc_owner = if (frame_hz()..2 * frame_hz()).contains(&frame) { 0 } else { u32::MAX };
        s.next_script_frame();
        (s.frame, s.wire_frame) = (frame, frame);
        s.replicate();
        for (_, _, body) in s.peers.get_mut(&player).unwrap().t.queued_mailbox.drain(..).filter(|m| m.0 == REPLICATED_VARS) {
            owners.extend(vars_of(&body).into_iter().filter(|v| v.0 == VAR_DISC_OWNER).map(|v| v.1));
        }
    }
    owners.dedup();
    assert_eq!(owners, [0xffff_ffff, 0, 0xffff_ffff]);
}

/// Guards players against values that jump where a map's script writes what the server's rules write too: the rules' value is
/// the only one that goes out, to the end of the match, and the script reads it.
#[test]
fn a_variable_of_the_servers_rules_has_no_second_writer() {
    let name = |key: u64| serde_json::json!({"s": format!("{key:016x}")});
    let still = name(0xe32d_c7c9_cd86_48bc);
    let program = serde_json::json!({
        "program": 1, "name": "cart", "threads": 2, "vars": [], "functions": [], "values": [],
        "starts": [{"on": "start", "step": 0}],
        "steps": [
            {"id": "1", "do": "While", "next": [1]},
            {"id": "2", "do": "R15NetSetSymbol", "in": {"name": name(PAYLOAD_MOTION), "value": still}, "next": [2]},
            {"id": "3", "do": "R15NetSetSymbol", "in": {"name": name(PAYLOAD_DIRECTION), "value": still}, "next": []}]});
    let level = custom_combat("mpl_own_payload_two_writers", "payload", &program, &[PAYLOAD_MOTION, PAYLOAD_DIRECTION]);
    let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_combat"), level }, 1);
    assert!(s.scripts.on);
    let mut moved = false;
    let told = watch(&mut s, 3000, 700, |s| {
        combat_step(s, &[(1, true, Some([0.0; 3]), 1)]);
        let rules: HashMap<_, _> = s.combat.as_ref().unwrap().vars().into_iter().collect();
        moved |= rules[&PAYLOAD_MOTION].resolve(0) == 0x2fd1_808d_4975_458e;
    });
    assert!(moved, "the payload never drove");
    assert_eq!(s.combat.as_ref().unwrap().phase, CombatPhase::Over);
    assert!(told.jumps.is_empty(), "{:#?}", told.jumps);
    for (key, value) in s.combat.as_ref().unwrap().vars() {
        if [PAYLOAD_MOTION, PAYLOAD_DIRECTION].contains(&key) {
            assert_eq!(told.now[&(0, key)], value.resolve(0), "{key:016x} for the players");
            assert_eq!(s.scripts.vars.get(key), Some(value.resolve(0)), "{key:016x} for the scripts");
        }
    }
}

/// Guards players against the last match's values after a private restart: who won it and the rounds.
#[test]
fn a_private_restart_on_a_map_file_takes_the_last_matchs_values_back() {
    let players: [Player; 2] = [(0, true, Some([500.0; 3]), 0), (1, true, Some([500.0; 3]), 1)];
    let program = serde_json::json!({
        "program": 1, "name": "idle", "threads": 1, "vars": [], "functions": [], "values": [], "starts": [{"on": "start", "step": 0}],
        "steps": [{"id": "1", "do": "While", "next": []}]});
    let own = |objective: &str| custom_combat(&format!("mpl_own_{objective}_restart"), objective, &program, &[]);
    for (level, has_file) in [(own("capture"), true), (own("payload"), true), (crate::engine::combat::LEVEL_DYSON, false)] {
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_combat_private"), level }, 1);
        assert_eq!(s.map.is_some(), has_file);
        let first = [join(&mut s, 0), join(&mut s, 1)][0];
        let mut told = Told::default();
        // Plays until the match is in this phase, for a second at least.
        let mut until = |s: &mut Session, phase: CombatPhase| {
            for step in 1..20_000 {
                combat_step(s, &players);
                s.frame += frame_hz() / 10;
                s.wire_frame = s.frame;
                s.replicate();
                told.hear(s, first, s.frame);
                for p in s.peers.values_mut() {
                    p.t.queued_mailbox.clear();
                }
                if step >= 10 && s.combat.as_ref().unwrap().phase == phase {
                    return told.now.clone();
                }
            }
            panic!("{level:016x} never came to {phase:?}");
        };
        let before = until(&mut s, CombatPhase::Waiting);
        assert!(before.contains_key(&(0, VAR_GAME_STATE)), "{level:016x}: the players are told nothing");
        for team in 0..2 {
            assert_eq!(s.combat.as_mut().unwrap().team_ready(team), Some(true));
        }
        until(&mut s, CombatPhase::Playing);
        if s.combat.as_ref().unwrap().is_capture() {
            s.combat.as_mut().unwrap().request(symbol("nevt_cbt_round_win_orange"));
            until(&mut s, CombatPhase::Playing);
        }
        s.combat.as_mut().unwrap().request(symbol("nevt_cbt_game_win_orange"));
        while s.combat.as_mut().unwrap().rematch().is_empty() {
            until(&mut s, CombatPhase::Over);
        }
        let after = until(&mut s, CombatPhase::Waiting);
        let mut old: Vec<_> = after.iter().filter(|(key, value)| before.get(*key).copied().unwrap_or(0) != **value).map(|((_, k), v)| format!("{k:016x} {v:x}")).collect();
        // The sub-phase is unset only before the first match, afterwards `pre_match`.
        let sub_phase = format!("9de606e496cee8a3 {:x}", symbol("pre_match"));
        old.retain(|row| *row != sub_phase);
        old.sort();
        assert!(old.is_empty(), "{level:016x}, still from the last match: {old:#?}");
    }
}
