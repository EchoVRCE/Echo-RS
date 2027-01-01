//! More steps about players: heals, shields, damage and stuns by a script, hits among teammates, whole teams, and where
//! somebody's head is. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value};

use super::steps_damage::{broken_or_not, change, life, most_health, most_shield};
use super::steps_objects::objects::{to_angles, turn};
use super::steps_objects::{four, numbers, own_if_unset};
use super::steps_players::{in_seat, player_input, side, team_size};
use super::*;
use crate::engine::gear::{Harm, Out, ScriptLife, To};
use crate::engine::replay::{Body, decode_body, decode_pose};

const REMOVE_STUN: u64 = symbol("SR15RemoveStun");

#[derive(Default)]
pub struct State {
    /// The players' guns hurt teammates too.
    pub friendly_fire: bool,
    /// By slot: whom a script put on which sides, and his team then.
    sides: [Option<(u32, u8, u8)>; MAX_SLOTS],
}

impl State {
    /// Until he changes teams.
    pub fn sides_of(&self, id: u32, team: u8) -> Option<u8> {
        let set = self.sides.get(id as usize & 0xffff).copied().flatten();
        set.filter(|s| (s.0, s.1) == (id, team)).map(|s| s.2)
    }
}

/// Which side hits and questions take a player for. His team stays. All bits: both sides.
fn set_side(s: &mut Session, c: &Call) -> Act {
    let sides = match c.int(1) {
        0 => 1,
        1 => 2,
        0xffff | -1 => 3,
        _ => return Act::Done,
    };
    let Some(user) = player_input(s, c, 0) else { return Act::Done };
    if let Some(set) = s.scripts.state.more_players.sides.get_mut(user.slot) {
        *set = Some((user.id, user.team, sides));
    }
    s.scripts.state.players.read_in = u64::MAX;
    Act::Done
}

impl Session {
    /// Whoever is on both sides can be hurt by everyone, as one without a team.
    pub(in crate::engine::session) fn take_script_sides(&mut self) {
        if self.scripts.silent || self.scripts.state.more_players.sides.iter().all(Option::is_none) {
            return;
        }
        for (addr, p) in &self.peers {
            let Some(slot) = p.slot else { continue };
            let id = u32::from(p.generation.unwrap_or(p.genidx)) << 16 | slot as u32;
            match self.scripts.state.more_players.sides_of(id, p.team) {
                Some(3) => drop(self.gear.teams.remove(addr)),
                Some(sides) => drop(self.gear.teams.insert(*addr, sides - 1)),
                None => {}
            }
        }
    }
}

/// The scripts' clock at something that was `since` seconds ago; 0: never.
fn clock_then(c: &Call, since: Option<f32>) -> Value {
    Value::Real(since.map_or(0.0, |since| (c.now_us as f64 / 1e6 - f64::from(since)) as f32))
}

pub fn steps() -> Vec<HostStep<Session>> {
    const DAMAGEABLE: &[&str] = &["actor", "component"];
    const PLAYER: &[&str] = &["actor"];
    let mut rows = vec![
        HostStep::act("R15NetDamageableHealNode", &["actor", "component", "healamt", "healer"], heal).price(4),
        HostStep::act("R15NetDamageableSetCurrentShieldNode", &["actor", "arg1", "component"], |s, c| {
            let shield = c.real(1);
            change(s, c, |gear, who| gear.script_set_shield(who, shield), |_, _| Some(Vec::new()))
        })
        .price(4),
        HostStep::act("R15NetDamageableDealDamageNode", &["actor", "bodypart", "componentname", "damageamount", "damagesource"], deal_damage).price(4),
        HostStep::act("R15NetPunchableRemoveStunNode", DAMAGEABLE, remove_stun).price(4),
        HostStep::act("R15NetEnableFriendlyFireNode", &["enable"], |s, c| {
            s.scripts.state.more_players.friendly_fire = c.flag(0);
            Act::Done
        }),
        HostStep::act("RemoveTagNode", &["actorname", "componentname", "tag"], |s, c| {
            let tag = (c.symbol(2), own_if_unset(c, 0));
            s.scripts.state.expr.tags.remove(&tag);
            Act::Done
        }),
        HostStep::ask("R15NetDamageableExpression", "currenthealth", DAMAGEABLE, |s, c| Value::Real(life(s, c).map_or(0.0, |l| l.health))),
        HostStep::ask("R15NetDamageableExpression", "currentshield", DAMAGEABLE, |s, c| Value::Real(life(s, c).map_or(0.0, |l| l.shield))),
        HostStep::ask("R15NetDamageableExpression", "maxhealth", DAMAGEABLE, |s, c| {
            Value::Real(broken_or_not(s, c).map_or_else(|| most_health(s, c), |(_, max)| max))
        }),
        HostStep::ask("R15NetDamageableExpression", "maxshield", DAMAGEABLE, |s, c| {
            Value::Real(most_shield(s, c))
        }),
        HostStep::ask("R15NetDamageableExpression", "dead", DAMAGEABLE, |s, c| Value::Flag(life(s, c).is_some_and(|l| l.dead))),
        // Of the three times one is how long ago, and the other when, as in the game.
        HostStep::ask("R15NetDamageableExpression", "lasthittime", DAMAGEABLE, |s, c| {
            let since = life(s, c).and_then(|l| l.since_hit);
            Value::Real(since.unwrap_or((c.now_us as f64 / 1e6) as f32))
        }),
        HostStep::ask("R15NetDamageableExpression", "lastdeathtime", DAMAGEABLE, |s, c| {
            let since = life(s, c).and_then(|l| l.since_death);
            clock_then(c, since)
        }),
        HostStep::ask("R15NetDamageableExpression", "respawning", DAMAGEABLE, |s, c| Value::Flag(life(s, c).is_some_and(|l| l.respawning))),
        HostStep::ask("R15NetDamageableLastHitGunTypeExpression", "output", DAMAGEABLE, |s, c| Value::Symbol(life(s, c).map_or(0, |l| l.gun))),
        HostStep::act("R15NetSetTeamNode", &["actor", "team", "componentname"], set_side),
        // It leaves by how the player died on whose body the script sits. A map's own object is nobody's body, and there
        // the game never goes on (`CR15DeathReasonSwitchNode` answers -1).
        HostStep::act("R15DeathReasonSwitchNode", &[], |_, _| Act::Wait),
        HostStep::ask("R15NetTeamCountExpression", "teamcount", &["teamid"], |s, c| Value::Int(team_size(s, c.int(0)))),
        HostStep::ask("R15NetTeamExpression", "teamcount", &["teamid"], |s, c| Value::Int(team_size(s, c.int(0)))),
        HostStep::ask("R15NetTeamExpression", "teamalignment", &["teamid"], side),
        HostStep::ask("R15NetTeamIndexToUserIdExpression", "userid", &["teamid", "teamidx"], in_seat),
    ];
    rows.push(HostStep::ask("R15NetPlayerExpression", "arena", PLAYER, |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| !u.combat_body))));
    for step in ["R15NetPlayerExpression", "R15NetPlayerByUserIdExpression"] {
        let who = if step == "R15NetPlayerExpression" { PLAYER } else { &["userid"] };
        rows.push(HostStep::ask(step, "invulnerable", who, invulnerable));
    }
    rows.extend([
        HostStep::ask(BY_ID, "valid", &["userid"], |s, c| Value::Flag(player_input(s, c, 0).is_some())),
        HostStep::ask(BY_ID, "stunned", &["userid"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| u.stunned()))),
        HostStep::ask(BY_ID, "blocking", &["userid"], |s, c| Value::Flag(player_input(s, c, 0).is_some_and(|u| u.blocks()))),
        HostStep::act("R15SetPlayerInvulnerableNode", &["actor", "component", "arg1"], |s, c| {
            let on = c.flag(2);
            change(s, c, |gear, who| gear.script_protect(who, on), |_, _| Some(Vec::new()))
        })
        .price(4),
        HostStep::act("R15ResetPlayerShieldsNode", DAMAGEABLE, |s, c| {
            change(s, c, |gear, who| gear.script_set_shield(who, ScriptLife::MAX_SHIELD), |_, _| Some(Vec::new()))
        })
        .price(4),
    ]);
    player_numbers!(rows, "headpos", head);
    player_numbers!(rows, "velocity", |s, c| body(s, c).map_or([0.0; 3], |b| b.vel));
    player_numbers!(rows, "headori", |s, c| body(s, c).map_or([0.0; 3], |b| to_angles(b.ori)));
    player_numbers!(rows, "bodyup", body_up);
    rows
}

const BY_ID: &str = "R15NetPlayerByUserIdExpression";

/// The same three numbers of a player by his object and by his user id.
macro_rules! player_numbers {
    ($rows:ident, $output:literal, $answer:expr) => {{
        const ANSWER: fn(&mut Session, &Call) -> [f32; 3] = $answer;
        $rows.extend(numbers!("R15NetPlayerExpression", $output, &["actor"], |s: &mut Session, c: &Call| ANSWER(s, c)));
        $rows.extend(numbers!("R15NetPlayerByUserIdExpression", $output, &["userid"], |s: &mut Session, c: &Call| ANSWER(s, c)));
    }};
}
use player_numbers;

fn head(s: &mut Session, c: &Call) -> [f32; 3] {
    body(s, c).map_or([0.0; 3], |b| b.pos)
}

fn body_up(s: &mut Session, c: &Call) -> [f32; 3] {
    let slot = player_input(s, c, 0).map(|u| u.slot);
    let peer = slot.and_then(|slot| s.peers.get(s.slot_addr.get(slot)?.as_ref()?));
    let pose = peer.and_then(|p| decode_pose(p.tape_pose.as_deref()?));
    pose.map_or([0.0; 3], |p| turn(p.body_ori, [0.0, 1.0, 0.0]))
}

/// By a script. What protects a player otherwise shows in his game.
fn invulnerable(s: &mut Session, c: &Call) -> Value {
    let addr = player_input(s, c, 0).and_then(|u| s.slot_addr.get(u.slot).copied().flatten());
    Value::Flag(addr.is_some_and(|a| s.gear.is_protected(&a)))
}

/// From the last state the player's own game sent. Its place is the head's.
fn body(s: &mut Session, c: &Call) -> Option<Body> {
    let slot = player_input(s, c, 0)?.slot;
    let peer = s.peers.get(s.slot_addr.get(slot)?.as_ref()?)?;
    decode_body(peer.tape_body.as_deref()?)
}

/// Health first, then the shield. It brings nobody back to life.
fn heal(s: &mut Session, c: &Call) -> Act {
    let amount = c.real(2);
    if amount.is_nan() || amount < 0.0 {
        return Act::Dropped;
    }
    let healer = player_input(s, c, 3).and_then(|u| s.slot_addr.get(u.slot).copied().flatten());
    change(
        s,
        c,
        |gear, who| gear.script_heal(who, amount, healer),
        |gear, wall| match gear.barrier_life(wall) {
            Some((health, _)) if health > 0.0 => gear.script_barrier_health(wall, health + amount),
            _ => Some(Vec::new()),
        },
    )
}

/// No player's doing: nobody gets the kill, and it asks for no team.
fn deal_damage(s: &mut Session, c: &Call) -> Act {
    let (part, amount, source) = (c.int(1) as u32, c.real(3), c.symbol(4));
    if amount.is_nan() || amount <= 0.0 {
        return Act::Done;
    }
    let at = body(s, c).map_or([0.0; 3], |b| b.pos);
    change(
        s,
        c,
        |gear, who| gear.hurt(who, amount, Harm::Shot(part), at, source.to_le_bytes(), None),
        |gear, wall| match gear.barrier_life(wall) {
            Some((health, _)) if health > 0.0 => gear.script_barrier_health(wall, health - amount),
            _ => Some(Vec::new()),
        },
    )
}

fn remove_stun(s: &mut Session, c: &Call) -> Act {
    let Some(player) = player_input(s, c, 0).filter(|u| u.stunned() && !s.scripts.silent) else {
        return Act::Done;
    };
    let Some(addr) = s.slot_addr.get(player.slot).copied().flatten() else {
        return Act::Done;
    };
    let mut message = s.info.level.to_le_bytes().to_vec();
    message.extend(u64::from(player.id).to_le_bytes());
    s.send_gear(addr, Out::new(To::All, REMOVE_STUN, message));
    Act::Done
}

#[cfg(test)]
mod tests {
    use super::super::steps_damage::tests::own_map;
    use super::super::steps_players::tests::{actor, answers, match_with, play, program, run};
    use super::*;

    fn on(slot: usize, more: &str) -> String {
        format!(r#"{{"actor": {{"s": "{:016x}"}}{more}}}"#, actor(slot))
    }

    #[test]
    fn a_protected_player_takes_no_damage_and_shields_come_back() {
        let (mut s, _, _) = own_map("mpl_own_protected_test");
        let protect = |on: bool| on_player(&format!(r#", "arg1": {{"b": {on}}}"#));
        let hit = on_player(r#", "damageamount": {"r": 5.0}"#);
        run(&mut s, "R15SetPlayerInvulnerableNode", &protect(true));
        run(&mut s, "R15NetDamageableDealDamageNode", &hit);
        let whole = life_of(&mut s, 0);
        let who = on_player("");
        assert_eq!(answers(&mut s, &[("R15NetPlayerExpression", "invulnerable", &who)]), [Value::Flag(true)]);
        run(&mut s, "R15SetPlayerInvulnerableNode", &protect(false));
        run(&mut s, "R15NetDamageableDealDamageNode", &hit);
        assert_ne!(life_of(&mut s, 0), whole);
        run(&mut s, "R15ResetPlayerShieldsNode", &who);
        assert_eq!(life_of(&mut s, 0), whole);
    }

    fn on_player(more: &str) -> String {
        on(0, more)
    }

    fn life_of(s: &mut Session, slot: usize) -> Vec<Value> {
        let who = on(slot, "");
        s.scripts.state.damage = Default::default();
        answers(s, &["currenthealth", "currentshield", "dead"].map(|output| ("R15NetDamageableExpression", output, who.as_str())))
    }

    /// Guards the order in which damage and heals go through shield and health, and that the dead stay dead.
    #[test]
    fn a_script_hurts_and_heals() {
        let (mut s, _, _) = own_map("mpl_more_damage_test");
        let (health, shield) = (ScriptLife::MAX_HEALTH, ScriptLife::MAX_SHIELD);
        let full = [Value::Real(health), Value::Real(shield), Value::Flag(false)];
        assert_eq!(life_of(&mut s, 0), full);
        run(&mut s, "R15NetDamageableSetCurrentShieldNode", &on(0, r#", "arg1": {"r": 10.0}"#));
        assert_eq!(life_of(&mut s, 0), [Value::Real(health), Value::Real(10.0), Value::Flag(false)]);
        run(&mut s, "R15NetDamageableDealDamageNode", &on(0, r#", "damageamount": {"r": 12.0}"#));
        assert_eq!(life_of(&mut s, 0), [Value::Real(health), Value::Real(0.0), Value::Flag(false)], "the shield takes the hit that breaks it");
        run(&mut s, "R15NetDamageableDealDamageNode", &on(0, r#", "damageamount": {"r": 2.0}"#));
        assert_eq!(life_of(&mut s, 0), [Value::Real(health - 2.0), Value::Real(0.0), Value::Flag(false)]);
        run(&mut s, "R15NetDamageableHealNode", &on(0, r#", "healamt": {"r": 5.0}"#));
        assert_eq!(life_of(&mut s, 0), [Value::Real(health), Value::Real(3.0), Value::Flag(false)]);
        run(&mut s, "R15NetDamageableDealDamageNode", &on(0, r#", "damageamount": {"r": 500.0}"#));
        run(&mut s, "R15NetDamageableHealNode", &on(0, r#", "healamt": {"r": 500.0}"#));
        assert_eq!(life_of(&mut s, 0), [Value::Real(0.0), Value::Real(0.0), Value::Flag(true)]);
        assert_eq!(life_of(&mut s, 1), full);
    }

    /// Guards a script's hits and heals on a wall that breaks: never above its own full health, and a broken one stays broken.
    #[test]
    fn a_script_hurts_and_heals_a_wall() {
        let (mut s, _, _) = own_map("mpl_more_wall_test");
        let map = s.map.clone().unwrap();
        let wall = map.object_at(map.map().target("wall")[0]).unwrap();
        let on_wall = |more: &str| format!(r#"{{"actor": {{"s": "{wall:016x}"}}{more}}}"#);
        let mut after = |step: &str, more: &str| {
            run(&mut s, step, &on_wall(more));
            answers(&mut s, &[("R15NetDamageableExpression", "currenthealth", &on_wall(""))])[0].real()
        };
        assert_eq!(after("R15NetDamageableDealDamageNode", r#", "damageamount": {"r": 30.0}"#), 20.0);
        assert_eq!(after("R15NetDamageableHealNode", r#", "healamt": {"r": 5.0}"#), 25.0);
        assert_eq!(after("R15NetDamageableHealNode", r#", "healamt": {"r": 500.0}"#), 50.0);
        assert_eq!(after("R15NetDamageableDealDamageNode", r#", "damageamount": {"r": 50.0}"#), 0.0);
        assert_eq!(after("R15NetDamageableHealNode", r#", "healamt": {"r": 5.0}"#), 0.0);
    }

    /// Guards what a script asks of one player's body, takes off him or ends for him: the other player's stays.
    #[test]
    fn a_players_body_tags_and_stun() {
        let (mut s, players, _) = own_map("mpl_more_body_test");
        for (k, player) in (0..).zip(players) {
            let mut body = vec![0; 64];
            crate::engine::replay::encode_body(&mut body, [k as f32, 2.0, 3.0], [0.0, 0.0, 0.0, 1.0], [0.0, 4.0 + k as f32, 0.0]);
            s.peers.get_mut(&player).unwrap().tape_body = Some(body);
        }
        const STUNNED_AT: usize = 260;
        let mut pose = vec![0; 64];
        pose[STUNNED_AT / 8] = 1 << (STUNNED_AT % 8);
        s.peers.get_mut(&players[1]).unwrap().tape_pose = Some(pose);

        let who = on(1, "");
        let got = answers(&mut s, &["headpos.x", "headpos.z", "velocity.y"].map(|output| ("R15NetPlayerExpression", output, who.as_str())));
        for (value, expected) in got.iter().zip([1.0, 3.0, 5.0]) {
            assert!((value.real() - expected).abs() < 0.01, "{got:?}");
        }

        let tag = |slot: usize, field: &str| format!(r#"{{"{field}": {{"s": "{:016x}"}}, "tag": {{"s": "00000000000000e5"}}}}"#, actor(slot));
        run(&mut s, "AddTagNode", &tag(0, "actorname"));
        run(&mut s, "AddTagNode", &tag(1, "actorname"));
        run(&mut s, "RemoveTagNode", &tag(1, "actorname"));
        let asked = [0, 1].map(|slot| tag(slot, "actor"));
        let got = answers(&mut s, &[("ActorHasTagExpression", "output", &asked[0]), ("ActorHasTagExpression", "output", &asked[1])]);
        assert_eq!(got, [Value::Flag(true), Value::Flag(false)]);

        let ended = |s: &mut Session, slot: usize| {
            run(s, "R15NetPunchableRemoveStunNode", &on(slot, ""));
            let sent = std::mem::take(&mut s.peers.get_mut(&players[0]).unwrap().t.queued_reliable);
            sent.into_iter().filter(|m| m.0 == REMOVE_STUN).count()
        };
        assert_eq!([ended(&mut s, 0), ended(&mut s, 1)], [0, 1], "only who is stunned");
    }

    /// Guards what a script asks about a player's hands and boosters. Bug: on a map without a disc nobody was ever stunned
    /// or blocking, because his state wasn't kept there.
    #[test]
    fn what_a_player_does_is_known_without_a_disc() {
        let (mut s, players, _) = own_map("mpl_deeds_test");
        s.follows_disc = false;
        let mut stamp = 0u64;
        let mut asks = |s: &mut Session, flags: u32, held: [u32; 2], output: &str| {
            stamp += 1;
            let mut pose = vec![0; 64];
            pose[..4].copy_from_slice(&1u32.to_le_bytes());
            pose[8..16].copy_from_slice(&stamp.to_le_bytes());
            pose[32..36].copy_from_slice(&(flags << 4).to_le_bytes());
            pose[36..40].copy_from_slice(&held[0].to_le_bytes());
            pose[40..44].copy_from_slice(&held[1].to_le_bytes());
            s.on_mailbox(players[1], PLAYER_STATE, 1, &pose);
            let (who, id) = (on(1, ""), r#"{"userid": {"s": "0000000000000001"}}"#);
            s.scripts.frames += 1;
            let got = answers(s, &[("R15NetPlayerExpression", output, &who), ("R15NetPlayerByUserIdExpression", output, id)]);
            assert_eq!(got[0], got[1], "{output}");
            got[0] == Value::Flag(true)
        };
        const NOBODY: [u32; 2] = [u32::MAX; 2];
        let bits = [("stunned", 0), ("lefthandpunching", 1), ("righthandpunching", 2), ("handattachedstaticleft", 5), ("handattachedstaticright", 6)];
        for (output, bit) in bits.into_iter().chain([("boosting", 8), ("braking", 9), ("leftthrusting", 10), ("rightthrusting", 11), ("blocking", 12)]) {
            assert!(asks(&mut s, 1 << bit, NOBODY, output), "{output}");
            assert!(!asks(&mut s, !(1 << bit) & 0x0fff_8fff, NOBODY, output), "{output} by another bit");
        }
        let hands = ["handattachedplayerleft", "handattachedplayerright"];
        assert_eq!(hands.map(|h| asks(&mut s, 0, [0, u32::MAX], h)), [true, false], "player 0 by the left hand");
        assert_eq!(hands.map(|h| asks(&mut s, 0, [7, 1], h)), [false; 2], "nobody in slot 7, and himself");
    }

    /// Guards maps whose scripts wait for what a player does: they never heard of it. Once for each change, about him and the
    /// part of him it belongs to.
    #[test]
    fn what_a_player_begins_and_stops_is_told() {
        let (mut s, players, _) = own_map("mpl_begins_test");
        s.peers.get_mut(&players[1]).unwrap().equipment = Some(Default::default());
        s.told_to_scripts();
        let who = s.scripts.deeds[1].map(|(actor, _)| actor);
        assert_eq!(who, None, "no pose yet");
        let mut stamp = 0u64;
        let mut pose = |s: &mut Session, flags: u32, left: u32| {
            stamp += 1;
            let mut pose = vec![0; 64];
            pose[..4].copy_from_slice(&1u32.to_le_bytes());
            pose[8..16].copy_from_slice(&stamp.to_le_bytes());
            pose[32..36].copy_from_slice(&(flags << 4).to_le_bytes());
            pose[36..40].copy_from_slice(&left.to_le_bytes());
            pose[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
            s.on_mailbox(players[1], PLAYER_STATE, 1, &pose);
            let told = s.told_to_scripts();
            let part = symbol("R14RemotePlayer");
            assert!(told.iter().all(|e| (e.object, e.module, e.sender) == (player_actor(1, 0), part, Event::NOBODY)), "{told:x?}");
            told.iter().map(|e| e.name).collect::<Vec<_>>()
        };
        let names = |names: &[&str]| names.iter().map(|name| symbol(name)).collect::<Vec<_>>();
        let nobody = u32::MAX;
        assert_eq!(pose(&mut s, 0, nobody), [0u64; 0]);
        let all = 1 << 1 | 1 << 2 | 1 << 5 | 1 << 8 | 1 << 9 | 1 << 10 | 1 << 11 | 1 << 13;
        let begins = [
            "delegate_OnBoostStarted",
            "delegate_OnBrakeStarted",
            "delegate_OnRightPunchPressed",
            "delegate_OnLeftPunchPressed",
            "delegate_OnBlockPressed",
            "delegate_OnLeftHandAttachedToGeo",
            "delegate_LeftThrusterOn",
            "delegate_RightThrusterOn",
        ];
        assert_eq!(pose(&mut s, all, nobody), names(&begins));
        assert_eq!(pose(&mut s, all, nobody), [0u64; 0], "still the same");
        let ends = names(&["delegate_OnBoostStopped", "delegate_OnLeftHandAttachedToRemotePlayer"]);
        assert_eq!(pose(&mut s, all & !(1 << 8), 0), ends);
        assert_eq!(pose(&mut s, all & !(1 << 8 | 1 << 5), 0), [0u64; 0], "a wall doesn't count while he holds somebody");
        assert_eq!(pose(&mut s, all & !(1 << 8 | 1 << 5), nobody), names(&["delegate_OnLeftHandDetachedFromPlayer"]));

        let stun = [1u32, 0, 1.0f32.to_bits(), 0].map(u32::to_le_bytes).concat();
        s.note_stun(&stun);
        s.note_stun(&stun);
        s.note_stun(&[7, 0, 0, 0]);
        let told: Vec<_> = s.told_to_scripts().iter().map(|e| (e.name, e.object, e.module)).collect();
        assert_eq!(told, ["delegate_OnHit", "delegate_OnStun"].map(|name| (symbol(name), player_actor(1, 0), symbol("R14NetPunchable"))));
    }

    /// Guards a map with "free for all": shots hurt teammates while its script says so, explosions don't, and only then.
    #[test]
    fn shots_among_teammates() {
        let harms = [Harm::Shot(0), Harm::Shot(2), Harm::Shot(4), Harm::Shot(5), Harm::Blast(4)];
        let (mut s, [first, second], _) = own_map("mpl_more_friendly_fire_test");
        s.gear.teams.insert(first, 0);
        s.gear.teams.insert(second, 0);
        let hits = |s: &mut Session| {
            steps_damage::before(s);
            harms.map(|harm| !s.gear.hurt(second, 1.0, harm, [0.0; 3], [0; 8], Some(first)).is_empty())
        };
        assert_eq!(hits(&mut s), [false; 5]);
        run(&mut s, "R15NetEnableFriendlyFireNode", r#"{"enable": {"b": true}}"#);
        assert!(!steps_damage::settled(&s));
        assert_eq!(hits(&mut s), [true, true, true, true, false]);
        run(&mut s, "R15NetEnableFriendlyFireNode", r#"{"enable": {"b": false}}"#);
        assert_eq!(hits(&mut s), [false; 5]);
    }

    /// On a map's own object the game never leaves this step.
    #[test]
    fn nothing_follows_the_death_reason_of_an_object() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let steps = r#"{"id": "1", "do": "R15DeathReasonSwitchNode", "in": {}, "next": [1]}, {"id": "2", "do": "SetVariable", "var": 0, "in": {"value": {"b": true}}, "next": []}"#;
        let map = play(&mut s, &program(r#"{"name": "went_on", "type": "flag"}"#, steps, "", vec!["R15DeathReasonSwitchNode"]));
        assert_eq!(map.variable(0, "went_on"), Value::Flag(false));
    }

    /// Guards what a script asks after a hit, a death and a respawn, and a side that a script gave him.
    #[test]
    fn a_hit_is_remembered_and_a_side_counts() {
        const GUN: u64 = 0x1122_3344_5566_7788;
        let (mut s, [first, second], _) = own_map("mpl_more_last_hit_test");
        let who = on(1, "");
        let ask = |s: &mut Session| {
            let q = |output| ("R15NetDamageableExpression", output, who.as_str());
            let got = answers(s, &[q("lasthittime"), q("lastdeathtime"), q("respawning"), ("R15NetDamageableLastHitGunTypeExpression", "output", &who)]);
            (got[0].real() < 0.5, got[1].real() > 0.0, got[2], got[3])
        };
        s.gear.hurt(second, 1000.0, Harm::Shot(0), [0.0; 3], GUN.to_le_bytes(), Some(first));
        assert_eq!(ask(&mut s), (true, true, Value::Flag(false), Value::Symbol(GUN)));
        s.gear.script_respawn(second);
        assert_eq!(ask(&mut s), (true, true, Value::Flag(true), Value::Symbol(GUN)));

        let side = |s: &mut Session| {
            s.gear.teams = [(first, 0), (second, 1)].into();
            s.take_script_sides();
            (answers(s, &[("R15NetAlignmentExpression", "output", &who)])[0], s.gear.teams.get(&second).copied())
        };
        for (team, expected) in [(0, (0, Some(0))), (0xffff, (0, None)), (1, (1, Some(1)))] {
            run(&mut s, "R15NetSetTeamNode", &on(1, &format!(r#", "team": {{"i": {team}}}"#)));
            assert_eq!(side(&mut s), (Value::Int(expected.0), expected.1), "{team}");
        }
    }

    /// Guards the questions about teams against a team that doesn't exist.
    #[test]
    fn teams_as_a_whole() {
        let (mut s, _, _) = own_map("mpl_more_teams_test");
        let seat = |team: i32, seat: i32| format!(r#"{{"teamid": {{"i": {team}}}, "teamidx": {{"i": {seat}}}}}"#);
        let (there, empty) = (seat(1, 0), seat(1, 3));
        let got = answers(&mut s, &[("R15NetTeamIndexToUserIdExpression", "userid", &there), ("R15NetTeamIndexToUserIdExpression", "userid", &empty)]);
        assert_eq!(got, [Value::Symbol(1), super::super::steps_players::NOBODY]);
        assert_eq!([0, 1, 2, 9, -1, i32::MAX].map(|team| team_size(&mut s, team)), [1, 1, 0, 0, 0, 0]);
    }

    /// Guards maps that open and shut a goal by switching its object: it scored on while it was off.
    #[test]
    fn a_goal_that_is_off_takes_nothing() {
        let (mut s, _, _) = own_map("mpl_more_goal_off_test");
        s.arena.phase = Phase::Playing;
        s.arena.goals_armed = true;
        let goal = s.arena.goals[0].object;
        for on in [false, true] {
            run(&mut s, "EnableActorNode", &format!(r#"{{"actor": {{"s": "{goal:016x}"}}, "enable": {{"b": {on}}}}}"#));
            assert_eq!([s.goal_takes(0, [0; 3]), s.goal_takes(1, [0; 3])], [on, true]);
        }
    }
}
