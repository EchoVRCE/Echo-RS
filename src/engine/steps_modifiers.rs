//! Steps about modifiers: numbers and tags that change an object or a player for a while. (See `scripts` for how these
//! files work.)
//!
//! A few names are the game's own. The server itself goes by those that change damage, healing and immunity; the speed is
//! up to the player's game, which hears of a modifier when the script says so.

use echo_script::{Act, Call, Event, HostStep, Value, symbol};

use super::steps_objects::{own_if_unset, slot_in};
use super::*;
use crate::engine::gear::{Changes, Out, PROPERTY_MODIFIERS_ADD, To};

const MOST_MODIFIERS: usize = 1024;
const ADDED: u64 = symbol("delegate_Added");
const REMOVED: u64 = symbol("delegate_Removed");
const DAMAGE: u64 = symbol("Damage Mod");
const RESISTANCE: u64 = symbol("Damage Resistance");
const HEAL: u64 = symbol("Heal Mod");
/// What each keeps from its player, in the words of [`Gear::immune`](crate::engine::gear::Gear::immune).
const TAGS: [(u64, &str); 5] = [
    (symbol("Stun Immunity"), "stun_imm"),
    (symbol("Explosion Immunity"), "exp_imm"),
    (symbol("Scan Immunity"), "scan_imm"),
    (symbol("Wraith"), "dmg_imm"),
    (symbol("Disable Objectives"), "disable_objectives"),
];

/// How a value goes with those before it.
const TIMES: i32 = 0;
const PLUS: i32 = 1;
const AT_MOST: i32 = 2;
const AT_LEAST: i32 = 3;
const TAG: i32 = 4;

#[derive(Default)]
pub struct State {
    all: Vec<Modifier>,
    last_id: i32,
}

struct Modifier {
    object: u64,
    part: u64,
    id: i32,
    ty: u64,
    value: f32,
    how: i32,
    ends: Option<Instant>,
    /// It goes when this player leaves or changes sides.
    owner: Option<(SocketAddr, u8)>,
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::act(
            "R15NetPropertyModifierAddNode",
            &["actor", "componentname", "modtype", "val", "combotype", "hasduration", "duration", "hasowner", "owner", "network", "outscriptvarname"],
            |s, c| {
                let time = c.flag(5).then(|| c.real(6));
                let id = add(s, c, c.symbol(2), c.real(3), c.int(4), time, c.flag(7).then(|| c.symbol(8)), c.flag(9));
                id.map_or(Act::Dropped, |id| Act::Set(c.symbol(10), id))
            },
        )
        .price(1),
        HostStep::act("R15NetAddModifierTagNode", &["actor", "componentname", "modifiername", "duration", "hasowner", "owner", "network"], |s, c| {
            let time = Some(c.real(3)).filter(|t| *t >= 0.0);
            add(s, c, c.symbol(2), 0.0, TAG, time, c.flag(4).then(|| c.symbol(5)), c.flag(6)).map_or(Act::Dropped, |_| Act::Done)
        })
        .price(1),
        HostStep::act("R15NetPropertyModifierRemoveNode", &["actor", "componentname", "modtype", "modhandle"], |s, c| {
            let (object, ty, id) = (own_if_unset(c, 0), c.symbol(2), c.int(3));
            remove(s, |m| m.object == object && m.id == id && (ty == Event::NOBODY || m.ty == ty));
            Act::Done
        })
        .price(4),
        HostStep::act("R15NetPropertyModifierMutateNode", &["actorname", "componentname", "modtype", "modhandle", "newval"], |s: &mut Session, c: &Call| {
            let (object, ty, id) = (own_if_unset(c, 0), c.symbol(2), c.int(3));
            let any = matches!(ty, 0 | Event::NOBODY);
            let mut all = s.scripts.state.modifiers.all.iter_mut();
            if let Some(m) = all.find(|m| m.object == object && m.id == id && (any || m.ty == ty)) {
                m.value = c.real(4);
                give_to_rules(s, object);
            }
            Act::Done
        })
        .price(4),
        HostStep::ask("R15NetPropertyModifierValueExpression", "output", &["actor", "component", "modtype", "defaultval"], |s, c| {
            Value::Real(value(s, own_if_unset(c, 0), c.symbol(2), c.real(3)))
        })
        .price(4),
        HostStep::ask("R15NetPropertyModifierHasTypeExpression", "output", &["actor", "component", "modifier"], |s, c| {
            Value::Flag(has(s, own_if_unset(c, 0), c.symbol(2)))
        })
        .price(4),
    ]
}

fn has(s: &Session, object: u64, ty: u64) -> bool {
    s.scripts.state.modifiers.all.iter().any(|m| m.object == object && m.ty == ty)
}

/// The first one's value, changed by those after it.
fn value(s: &Session, object: u64, ty: u64, default: f32) -> f32 {
    let mut of_type = s.scripts.state.modifiers.all.iter().filter(|m| m.object == object && m.ty == ty);
    let Some(first) = of_type.next() else { return default };
    of_type.fold(first.value, |x, m| match m.how {
        TIMES => x * m.value,
        PLUS => x + m.value,
        AT_MOST => x.min(m.value),
        AT_LEAST => x.max(m.value),
        _ => x,
    })
}

#[allow(clippy::too_many_arguments)]
fn add(s: &mut Session, c: &Call, ty: u64, value: f32, how: i32, seconds: Option<f32>, owner: Option<u64>, network: bool) -> Option<i32> {
    if s.scripts.state.modifiers.all.len() >= MOST_MODIFIERS {
        return None;
    }
    let (object, part, now) = (own_if_unset(c, 0), c.symbol(1), s.scripts.frame_time());
    let owner = owner.and_then(slot_in).and_then(|slot| *s.slot_addr.get(slot)?);
    let owner = owner.and_then(|a| Some((a, *s.gear.teams.get(&a)?)));
    let seconds = seconds.map(|t| if t > 0.0 { t.min(1e6) } else { 0.0 });
    let ends = seconds.map(|t| now + Duration::from_secs_f32(t));
    let value = if value.is_finite() { value } else { 0.0 };
    let state = &mut s.scripts.state.modifiers;
    state.last_id = state.last_id.wrapping_add(1).max(1);
    let id = state.last_id;
    state.all.push(Modifier { object, part, id, ty, value, how, ends, owner });
    // In the original one without an end stays with whoever runs the script, too.
    let player = slot_in(object).and_then(|slot| *s.slot_addr.get(slot)?);
    if let (Some(seconds), Some(player)) = (seconds.filter(|_| network && !s.scripts.silent), player) {
        let net_id = |s: &Session, a: Option<SocketAddr>| a.map_or([0xff; 8], |a| s.gear.net_id(&a));
        let mut body = vec![0; 32];
        body.extend_from_slice(&value.to_le_bytes());
        body.extend_from_slice(&how.to_le_bytes());
        body.extend_from_slice(&seconds.to_le_bytes());
        body.extend_from_slice(&owner.map_or(u32::from(u16::MAX), |o| u32::from(o.1)).to_le_bytes());
        body.extend_from_slice(&net_id(s, owner.map(|o| o.0)));
        body.extend_from_slice(&(id as u64).to_le_bytes());
        body.extend_from_slice(&ty.to_le_bytes());
        body.extend_from_slice(&net_id(s, Some(player)));
        body.extend_from_slice(&s.gear.space());
        s.send_gear(player, Out::new(To::All, PROPERTY_MODIFIERS_ADD, body));
    }
    s.tell_scripts(Event { module: part, ..Event::about(ADDED, object) });
    give_to_rules(s, object);
    Some(id)
}

fn remove(s: &mut Session, goes: impl Fn(&Modifier) -> bool) {
    let mut k = 0;
    while let Some(m) = s.scripts.state.modifiers.all.get(k) {
        if !goes(m) {
            k += 1;
            continue;
        }
        let m = s.scripts.state.modifiers.all.remove(k);
        s.tell_scripts(Event { module: m.part, ..Event::about(REMOVED, m.object) });
        give_to_rules(s, m.object);
    }
}

/// What the server's own rules go by for a player.
fn give_to_rules(s: &mut Session, object: u64) {
    if s.scripts.silent {
        return;
    }
    let Some(who) = slot_in(object).and_then(|slot| *s.slot_addr.get(slot)?) else { return };
    let immune = TAGS.map(|(ty, what)| has(s, object, ty).then_some(what));
    let changes = Changes {
        damage: value(s, object, DAMAGE, 1.0).max(0.0),
        resistance: value(s, object, RESISTANCE, 0.0).min(1.0),
        heal: value(s, object, HEAL, 1.0).max(0.0),
        immune,
    };
    if changes == Changes::default() {
        s.gear.changes.remove(&who);
    } else {
        s.gear.changes.insert(who, changes);
    }
}

/// A frame without a script finds nothing to do here only while none can end.
pub fn settled(s: &Session) -> bool {
    s.scripts.state.modifiers.all.iter().all(|m| m.ends.is_none() && m.owner.is_none())
}

pub fn before(s: &mut Session) {
    let now = s.scripts.frame_time();
    let gone = |s: &Session, m: &Modifier| {
        m.ends.is_some_and(|t| t <= now) || m.owner.is_some_and(|(a, side)| s.gear.teams.get(&a) != Some(&side) || !s.peers.contains_key(&a))
    };
    // One in a pass is the rule, so the ids needn't be kept.
    while let Some(id) = s.scripts.state.modifiers.all.iter().find(|m| gone(s, m)).map(|m| m.id) {
        remove(s, |m| m.id == id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, answers, match_with, play, program, run};
    use super::*;

    /// The names as the game itself has them, by their hashes.
    #[test]
    fn the_names_are_the_games_own() {
        let game = [
            ("Damage Mod", 0x8dfc_1120_355e_a10c),
            ("Damage Resistance", 0x6d25_483a_ece7_e70b),
            ("Heal Mod", 0x3ee8_951b_69f2_8b62),
            ("Wraith", 0x41d2_d02f_1b2a_1316),
            ("Stun Immunity", 0x7782_2505_56b5_6f25),
            ("Scan Immunity", 0x121c_264b_deaa_1ae3),
            ("Explosion Immunity", 0x80b9_82a6_a216_490f),
            ("Disable Objectives", 0x0673_a431_88ec_b475),
        ];
        for (name, hash) in game {
            assert_eq!(symbol(name), hash, "{name}");
        }
        assert!([DAMAGE, RESISTANCE, HEAL].into_iter().chain(TAGS.map(|t| t.0)).all(|ty| game.iter().any(|g| g.1 == ty)));
    }

    /// 20 of an explosion, doubled by the one and a quarter taken off by the other; then half as much healing.
    #[test]
    fn damage_and_healing_go_by_them() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        let [by, who] = [0, 1].map(|slot| s.slot_addr[slot].unwrap());
        for (slot, ty, value) in [(0, "Damage Mod", 2.0), (1, "Damage Resistance", 0.25), (1, "Heal Mod", 0.5)] {
            let inputs = format!(r#"{{"actor": {{"s": "{:016x}"}}, "modtype": {{"s": "{:016x}"}}, "val": {{"r": {value:.2}}}}}"#, actor(slot), symbol(ty));
            run(&mut s, "R15NetPropertyModifierAddNode", &inputs);
        }
        let all = |s: &Session| {
            let life = s.gear.script_life(&who);
            life.health + life.shield
        };
        let full = all(&s);
        s.gear.hurt(who, 20.0, crate::engine::gear::HURT_EXPLOSION, [0.0; 3], [0; 8], Some(by));
        assert_eq!(all(&s), full - 30.0);
        s.gear.script_heal(who, 10.0, None);
        assert_eq!(all(&s), full - 25.0);
    }

    /// Guards the way of a modifier's number into the script's variable, by which the script takes it off again.
    #[test]
    fn a_script_keeps_the_number_of_its_modifier() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let step = "R15NetPropertyModifierAddNode";
        let add = |id: u32, next: &str| format!(r#"{{"id": "{id}", "do": "{step}", "in": {{"outscriptvarname": {{"s": "00000000000000ab"}}}}, "next": [{next}]}}"#);
        let steps = [add(1, "1"), add(2, "")].join(", ");
        let map = play(&mut s, &program(r#"{"name": "number", "type": "int", "hash": "00000000000000ab"}"#, &steps, "", vec![step]));
        assert_eq!(map.variable(0, "number"), Value::Int(2));
        assert_eq!(s.scripts.state.modifiers.all.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 2]);
    }

    /// The same shot in a leg, an arm, the torso and the head, and a blast. Only the blast asks for immunity to blasts.
    #[test]
    fn every_body_part_takes_a_shot_alike() {
        use crate::engine::gear::{HURT_EXPLOSION, Harm};
        const PARTS: [Harm; 5] = [Harm::Shot(0), Harm::Shot(2), Harm::Shot(4), Harm::Shot(5), HURT_EXPLOSION];
        let taken = |changes: &[(usize, &str, f32)], immune: Option<&str>| {
            PARTS.map(|harm| {
                let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
                let [by, who] = [0, 1].map(|slot| s.slot_addr[slot].unwrap());
                for (slot, ty, value) in changes {
                    let inputs = format!(r#"{{"actor": {{"s": "{:016x}"}}, "modtype": {{"s": "{:016x}"}}, "val": {{"r": {value:.2}}}}}"#, actor(*slot), symbol(ty));
                    run(&mut s, "R15NetPropertyModifierAddNode", &inputs);
                }
                if let Some(tag) = immune {
                    let inputs = format!(r#"{{"actor": {{"s": "{:016x}"}}, "modifiername": {{"s": "{:016x}"}}, "duration": {{"r": 3.0}}}}"#, actor(1), symbol(tag));
                    run(&mut s, "R15NetAddModifierTagNode", &inputs);
                }
                let life = |s: &Session| s.gear.script_life(&who).health + s.gear.script_life(&who).shield;
                let full = life(&s);
                s.gear.hurt(who, 20.0, harm, [0.0; 3], [0; 8], Some(by));
                full - life(&s)
            })
        };
        assert_eq!(taken(&[], None), [20.0; 5]);
        assert_eq!(taken(&[(1, "Damage Resistance", 0.25)], None), [15.0; 5]);
        assert_eq!(taken(&[(0, "Damage Mod", 2.0)], None), [40.0; 5]);
        assert_eq!(taken(&[], Some("Explosion Immunity")), [20.0, 20.0, 20.0, 20.0, 0.0]);
        assert_eq!(taken(&[], Some("Wraith")), [0.0, 0.0, 0.0, 0.0, 20.0]);
    }

    #[test]
    fn values_add_up_change_the_rules_and_end() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        let began = Instant::now();
        s.scripts.clock = Some(began);
        let who = s.slot_addr[0].unwrap();
        let on = |ty: &str, rest: &str| format!(r#"{{"actor": {{"s": "{:016x}"}}, "modtype": {{"s": "{:016x}"}}{rest}}}"#, actor(0), symbol(ty));
        let ask = |s: &mut Session| {
            let q = on("Damage Mod", r#", "defaultval": {"r": 7.0}"#);
            answers(s, &[("R15NetPropertyModifierValueExpression", "output", &q)])[0].real()
        };
        assert_eq!(ask(&mut s), 7.0);
        run(&mut s, "R15NetPropertyModifierAddNode", &on("Damage Mod", r#", "val": {"r": 2.0}"#));
        let more = r#", "val": {"r": 0.5}, "combotype": {"i": 1}, "hasduration": {"b": true}, "duration": {"r": 3.0}, "network": {"b": true}"#;
        run(&mut s, "R15NetPropertyModifierAddNode", &on("Damage Mod", more));
        assert_eq!((ask(&mut s), s.gear.changes[&who].damage), (2.5, 2.5));
        let sent = &s.peers[&who].t.queued_reliable;
        assert_eq!(sent.iter().filter(|m| m.0 == PROPERTY_MODIFIERS_ADD).map(|m| m.1.len()).collect::<Vec<_>>(), [88]);
        let tag = format!(r#"{{"actor": {{"s": "{:016x}"}}, "modifiername": {{"s": "{:016x}"}}, "duration": {{"r": 3.0}}}}"#, actor(0), symbol("Stun Immunity"));
        run(&mut s, "R15NetAddModifierTagNode", &tag);
        assert!(s.gear.immune(&who, "stun_imm") && !s.gear.immune(&who, "exp_imm"));
        s.scripts.clock = Some(began + Duration::from_secs(4));
        before(&mut s);
        assert_eq!((ask(&mut s), s.gear.immune(&who, "stun_imm")), (2.0, false));
        run(&mut s, "R15NetPropertyModifierRemoveNode", &on("Damage Mod", r#", "modhandle": {"i": 1}"#));
        assert_eq!((ask(&mut s), s.gear.changes.len()), (7.0, 0));
    }
}
