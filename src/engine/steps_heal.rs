//! Steps about an object's heal bubble. (See `scripts` for how these files work.)
//!
//! As in the original the server does the healing: whoever of the bubble's team is inside gets the amount spread over its
//! duration. Players' games draw the bubble from the two messages that go out here.

use echo_script::{Act, Call, Event, HostStep, Value, symbol};
use echo_server_map::{Field, SetValue};

use super::steps_objects::{four, numbers, own_if_unset, slot_in};
use super::*;
use crate::engine::gear::{HEAL_BUBBLE_ACTIVATE, HEAL_BUBBLE_PARAMS, Out, To};

const MOST_BUBBLES: usize = 256;
const MOST: f32 = 10_000.0;
/// Health goes out this often at most.
const STEP: Duration = Duration::from_millis(16);
const PART: &[&str] = &["actor", "component"];
const SET: &[&str] = &["actor", "component", "arg1"];
const SLOT: &[&str] = &["selfactor", "component", "slot"];

const ON: u64 = symbol("delegate_Activated");
const OFF: u64 = symbol("delegate_Inactivated");
/// About the bubble's object, and about the player.
const ENTERED: [u64; 2] = [symbol("delegate_OnBubbleEntered"), symbol("delegate_OnEnteredBubble")];
const LEFT: [u64; 2] = [symbol("delegate_OnBubbleExited"), symbol("delegate_OnExitedBubble")];

#[derive(Default)]
pub struct State {
    bubbles: Vec<Bubble>,
    /// A player in several bubbles is healed by one only.
    alone: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Numbers {
    heal: f32,
    duration: f32,
    radius: f32,
    /// Factor for the player who carries the bubble.
    own: f32,
    /// All it may heal; 0 or less: no end.
    most: f32,
    /// The share it begins with, and the seconds until the whole; 0 or less: whole at once.
    least: f32,
    whole_after: f32,
}

struct Bubble {
    key: (u64, u64),
    numbers: Numbers,
    /// Players' games haven't got the numbers yet.
    changed: bool,
    since: Option<Instant>,
    last: Instant,
    healed: f32,
    /// Who is inside, `slot | generation << 16`, each in the place he got on entering.
    inside: [Option<u32>; MAX_SLOTS],
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::act("R15NetHealBubbleSetHealAmountNode", SET, |s, c| set(s, c, |n, x| n.heal = x)),
        HostStep::act("R15NetHealBubbleSetHealDurationNode", SET, |s, c| set(s, c, |n, x| n.duration = x)),
        HostStep::act("R15NetHealBubbleSetHealRadiusNode", SET, |s, c| set(s, c, |n, x| n.radius = x)),
        HostStep::act("R15NetHealBubbleSetSelfHealMultiplierNode", SET, |s, c| set(s, c, |n, x| n.own = x)),
        HostStep::act("R15NetHealBubbleSetMaxHealingNode", SET, |s, c| set(s, c, |n, x| n.most = x)),
        HostStep::act("R15NetHealBubbleSetMinHealAmountNode", SET, |s, c| set(s, c, |n, x| n.least = x)),
        HostStep::act("R15NetHealBubbleSetTimeToMaxHealNode", SET, |s, c| set(s, c, |n, x| n.whole_after = x)),
        // As in the original it counts for all bubbles of the match.
        HostStep::act("R15NetHealBubbleSetUniqueHealingOnlyNode", SET, |s, c| {
            s.scripts.state.heal.alone = c.flag(2);
            Act::Done
        }),
        HostStep::act("R15NetHealBubbleActivateNode", PART, activate).price(1),
        HostStep::ask("R15NetHealRadiusExpression", "output", PART, |s, c| {
            let key = key(c);
            Value::Real(find(s, key).map_or_else(|| of_level(s, key), |b| b.numbers).radius)
        }),
        HostStep::ask("R15NetHealBubbleExpression", "bubbleactive", PART, |s, c| {
            let key = key(c);
            Value::Flag(find(s, key).is_some_and(|b| b.since.is_some()))
        }),
        HostStep::ask("R15NetHealBubbleExpression", "radius", PART, |s, c| {
            let key = key(c);
            Value::Real(find(s, key).map_or_else(|| of_level(s, key), |b| b.numbers).radius)
        }),
        HostStep::ask("R15NetHealBubbleLinkExpression", "linkactive", SLOT, |s, c| Value::Flag(in_slot(s, c).is_some())),
        HostStep::ask("R15NetHealBubbleTargetExpression", "targetactivated", PART, |s, c| {
            let slot = slot_in(own_if_unset(c, 0));
            let inside = |b: &Bubble| slot.is_some_and(|slot| b.inside.iter().flatten().any(|who| (who & 0xffff) as usize == slot));
            Value::Flag(s.scripts.state.heal.bubbles.iter().any(inside))
        }),
        HostStep::ask("R15NetHealBubbleSlotActiveExpression", "isactive", SLOT, |s, c| Value::Flag(in_slot(s, c).is_some())),
    ];
    rows.extend(numbers!("R15NetHealBubbleLinkExpression", "targetposition", SLOT, |s: &mut Session, c: &Call| {
        in_slot(s, c).and_then(|who| s.gear.body_pos(who)).unwrap_or_default()
    }));
    rows.extend(numbers!("R15NetHealBubbleSlotPositionExpression", "slotposition", SLOT, |s: &mut Session, c: &Call| {
        in_slot(s, c).and_then(|who| s.gear.body_pos(who)).unwrap_or_default()
    }));
    rows
}

fn key(c: &Call) -> (u64, u64) {
    (own_if_unset(c, 0), steps_values::part(c, 1).unwrap_or(0))
}

fn find(s: &Session, key: (u64, u64)) -> Option<&Bubble> {
    s.scripts.state.heal.bubbles.iter().find(|b| b.key == key)
}

fn in_slot(s: &Session, c: &Call) -> Option<SocketAddr> {
    let who = (*find(s, key(c))?.inside.get(usize::try_from(c.int(2)).ok()?)?)?;
    *s.slot_addr.get((who & 0xffff) as usize)?
}

/// The bubble as the maker of the map set it.
fn of_level(s: &Session, (object, part): (u64, u64)) -> Numbers {
    let part = Some(part).filter(|part| *part != 0);
    let number = |field, or| steps_values::real_of(s, object, part, field).map_or(or, |x| x.clamp(-MOST, MOST));
    Numbers {
        heal: number(Field::BubbleHeal, 0.0),
        duration: number(Field::BubbleDuration, 0.0),
        radius: number(Field::BubbleRadius, 0.0),
        own: number(Field::BubbleOwnFactor, 1.0),
        most: 0.0,
        least: 0.0,
        whole_after: 0.0,
    }
}

fn change(s: &mut Session, key: (u64, u64), how: impl FnOnce(&mut Bubble)) -> Act {
    let place = match s.scripts.state.heal.bubbles.iter().position(|b| b.key == key) {
        Some(place) => place,
        // The game does nothing either for an object without a bubble.
        None if !steps_values::values(s).is_some_and(|v| v.has(key.0, Field::BubbleRadius)) => return Act::Done,
        None if s.scripts.state.heal.bubbles.len() >= MOST_BUBBLES => return Act::Dropped,
        None => {
            let (numbers, last) = (of_level(s, key), s.scripts.frame_time());
            let new = Bubble { key, numbers, changed: true, since: None, last, healed: 0.0, inside: [None; MAX_SLOTS] };
            s.scripts.state.heal.bubbles.push(new);
            s.scripts.state.heal.bubbles.len() - 1
        }
    };
    how(&mut s.scripts.state.heal.bubbles[place]);
    Act::Done
}

fn set(s: &mut Session, c: &Call, how: impl FnOnce(&mut Numbers, f32)) -> Act {
    let x = c.real(2);
    if x.is_nan() {
        return Act::Done;
    }
    change(s, key(c), |b| {
        let before = b.numbers;
        how(&mut b.numbers, x.clamp(-MOST, MOST));
        b.changed |= b.numbers != before;
    })
}

/// Begins anew if it is on already.
fn activate(s: &mut Session, c: &Call) -> Act {
    let (key, now) = (key(c), s.scripts.frame_time());
    let done = change(s, key, |b| (b.since, b.last, b.healed) = (Some(now), now, 0.0));
    if done == Act::Done && find(s, key).is_some() {
        tell_numbers(s, key);
        // A player's own bubble is his game's to announce.
        if slot_in(key.0).is_none() {
            send(s, HEAL_BUBBLE_ACTIVATE, [s.gear.space(), key.1.to_le_bytes(), key.0.to_le_bytes()].concat());
        }
        s.tell_scripts(Event { module: module(key), ..Event::about(ON, key.0) });
    }
    done
}

fn module(key: (u64, u64)) -> u64 {
    if key.1 == 0 { Event::NOBODY } else { key.1 }
}

fn send(s: &mut Session, ty: u64, body: Vec<u8>) {
    if !s.scripts.silent
        && let Some(anyone) = s.slot_addr.iter().flatten().next().copied()
    {
        s.send_gear(anyone, Out::new(To::All, ty, body));
    }
}

/// `[space 8][part 8][object 8]` and the numbers, in the order of the game's own message; 56 bytes.
fn tell_numbers(s: &mut Session, key: (u64, u64)) {
    let Some(b) = s.scripts.state.heal.bubbles.iter_mut().find(|b| b.key == key && b.changed) else { return };
    b.changed = false;
    let n = b.numbers;
    let mut body = [s.gear.space(), key.1.to_le_bytes(), key.0.to_le_bytes()].concat();
    for x in [n.least, n.whole_after, n.own, n.most, n.heal, n.duration, n.radius, 0.0] {
        body.extend_from_slice(&x.to_le_bytes());
    }
    send(s, HEAL_BUBBLE_PARAMS, body);
}

pub fn settled(s: &Session) -> bool {
    s.scripts.state.heal.bubbles.iter().all(|b| b.since.is_none() && !b.changed)
}

pub fn before(s: &mut Session) {
    if settled(s) {
        return;
    }
    let now = s.scripts.frame_time();
    let mut healed = s.scripts.state.heal.alone.then_some(0u32);
    for k in 0..s.scripts.state.heal.bubbles.len() {
        tell_numbers(s, s.scripts.state.heal.bubbles[k].key);
        run(s, k, now, &mut healed);
    }
}

/// The sides a bubble heals, a bit for each: its player's, or those of its object. An object without a side heals both.
fn sides(s: &Session, object: u64, owner: Option<SocketAddr>) -> u8 {
    if let Some(owner) = owner {
        return s.gear.teams.get(&owner).filter(|t| **t < 2).map_or(0, |t| 1 << t);
    }
    match [Field::Team, Field::PlainTeam].into_iter().find_map(|field| steps_values::value_of(s, object, None, field)) {
        Some(SetValue::Int(teams)) => (teams & 3) as u8,
        _ => 3,
    }
}

fn run(s: &mut Session, k: usize, now: Instant, healed: &mut Option<u32>) {
    let b = &s.scripts.state.heal.bubbles[k];
    let (Some(since), key, n) = (b.since, b.key, b.numbers) else { return };
    let ends = since + Duration::from_secs_f32(n.duration.max(0.0));
    let until = now.min(ends);
    let step = until.saturating_duration_since(b.last);
    if now < ends && step < STEP {
        return;
    }
    let owner = slot_in(key.0).and_then(|slot| *s.slot_addr.get(slot)?);
    let (sides, at) = (sides(s, key.0, owner), s.scripts.state.objects.place(key.0).at);
    let share = if n.whole_after > 0.0 {
        let way = (until.saturating_duration_since(since).as_secs_f32() / n.whole_after).min(1.0);
        n.least + (1.0 - n.least) * way
    } else {
        1.0
    };
    let amount = if n.duration > 0.0 { (n.heal * step.as_secs_f32() / n.duration * share).max(0.0) } else { 0.0 };
    let mut total = s.scripts.state.heal.bubbles[k].healed;
    let mut here = [None; MAX_SLOTS];
    for slot in 0..MAX_SLOTS {
        let Some(who) = s.slot_addr.get(slot).copied().flatten() else { continue };
        let side = s.gear.teams.get(&who).copied().unwrap_or(u8::MAX);
        if side > 1 || sides >> side & 1 == 0 || !s.gear.in_combat(&who) || !s.gear.alive(who) {
            continue;
        }
        let Some(p) = s.gear.body_pos(who) else { continue };
        if (0..3).map(|i| (p[i] - at[i]).powi(2)).sum::<f32>() >= n.radius.max(0.0).powi(2) {
            continue;
        }
        here[slot] = Some(s.gear.slot_of(&who));
        let left = if n.most > 0.0 { n.most - total } else { f32::MAX };
        let had = healed.as_ref().is_some_and(|had| had >> slot & 1 == 1);
        if had || left <= 0.0 || amount <= 0.0 || s.scripts.silent {
            continue;
        }
        let amount = if owner == Some(who) { amount * n.own } else { amount };
        let health = |s: &Session| {
            let life = s.gear.script_life(&who);
            life.health + life.shield
        };
        let before = health(s);
        for message in s.gear.script_heal(who, amount.min(left), owner) {
            s.send_gear(who, message);
        }
        let got = health(s) - before;
        total += got;
        if let Some(had) = healed.as_mut().filter(|_| got > 0.0) {
            *had |= 1 << slot;
        }
    }
    let over = now >= ends;
    if over {
        here = [None; MAX_SLOTS];
    }
    let b = &mut s.scripts.state.heal.bubbles[k];
    (b.last, b.healed) = (until, total);
    if over {
        b.since = None;
    }
    move_in_and_out(s, k, &here);
    if over {
        s.tell_scripts(Event { module: module(key), ..Event::about(OFF, key.0) });
    }
}

/// `here`: who is inside now, by slot.
fn move_in_and_out(s: &mut Session, k: usize, here: &[Option<u32>; MAX_SLOTS]) {
    let key = s.scripts.state.heal.bubbles[k].key;
    for place in 0..MAX_SLOTS {
        let inside = &mut s.scripts.state.heal.bubbles[k].inside;
        if let Some(who) = inside[place].filter(|_| !here.contains(&inside[place])) {
            inside[place] = None;
            tell_both(s, LEFT, key, who);
        }
    }
    for who in here.iter().flatten() {
        let inside = &mut s.scripts.state.heal.bubbles[k].inside;
        if !inside.contains(&Some(*who))
            && let Some(free) = inside.iter_mut().find(|p| p.is_none())
        {
            *free = Some(*who);
            tell_both(s, ENTERED, key, *who);
        }
    }
}

fn tell_both(s: &mut Session, [of_bubble, of_player]: [u64; 2], key: (u64, u64), who: u32) {
    let player = s.actor_of(who);
    s.tell_scripts(Event { module: module(key), ..Event::about(of_bubble, key.0) });
    s.tell_scripts(Event::about(of_player, player));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_players::tests::{answers, run as step};
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;

    const OBJECT: u64 = 0x4b1d_77aa_93c0_5e21;

    fn on(rest: &str) -> String {
        format!(r#"{{"actor": {{"s": "{OBJECT:016x}"}}, "component": {{"s": "{:016x}"}}{rest}}}"#, symbol("bubble"))
    }

    #[test]
    fn an_object_without_a_bubble_stays_without() {
        let mut s = match_with_values("mpl_values_no_bubble", json!([row(OBJECT, "R15Team", "side", json!({"teammembership": {"i": 1}}))]));
        step(&mut s, "R15NetHealBubbleSetMaxHealingNode", &on(r#", "arg1": {"r": 15.0}"#));
        step(&mut s, "R15NetHealBubbleActivateNode", &on(""));
        let who = s.slot_addr[0].unwrap();
        assert!(s.scripts.state.heal.bubbles.is_empty());
        assert!(!s.peers[&who].t.queued_reliable.iter().any(|m| [HEAL_BUBBLE_PARAMS, HEAL_BUBBLE_ACTIVATE].contains(&m.0)));
    }

    /// Two bubbles of 40 over 4 seconds at one place: both heal, or only one of them if a script wants that.
    #[test]
    fn one_bubble_heals_a_player_if_a_script_wants_that() {
        for (alone, healed) in [(false, 20.0), (true, 10.0)] {
            let fields = || json!({"healamount": {"r": 40.0}, "duration": {"r": 4.0}, "radius": {"r": 5.0}});
            let mut s = match_with_values("mpl_values_two_bubbles", json!([
                row(OBJECT, "R14NetHealBubble", "bubble", fields()),
                row(OBJECT, "R14NetHealBubble", "other", fields()),
            ]));
            let who = s.slot_addr[0].unwrap();
            s.gear.put_body(who, [1.0, 0.0, 0.0]);
            s.gear.hurt(who, 60.0, crate::engine::gear::HURT_EXPLOSION, [0.0; 3], [0; 8], s.slot_addr[1]);
            let life = |s: &Session| {
                let life = s.gear.script_life(&who);
                life.health + life.shield
            };
            let (hurt, began) = (life(&s), Instant::now());
            s.scripts.clock = Some(began);
            step(&mut s, "R15NetHealBubbleSetUniqueHealingOnlyNode", &on(&format!(r#", "arg1": {{"b": {alone}}}"#)));
            for name in ["bubble", "other"] {
                step(&mut s, "R15NetHealBubbleActivateNode", &format!(r#"{{"actor": {{"s": "{OBJECT:016x}"}}, "component": {{"s": "{:016x}"}}}}"#, symbol(name)));
            }
            s.scripts.clock = Some(began + Duration::from_secs(1));
            before(&mut s);
            assert_eq!((life(&s) - hurt).round(), healed);
        }
    }

    /// 40 over 4 seconds for the blue player inside, nothing for the orange one beside him, and it stops at its limit.
    #[test]
    fn a_bubble_heals_its_side_over_its_time() {
        let fields = json!({"healamount": {"r": 40.0}, "duration": {"r": 4.0}, "radius": {"r": 5.0}});
        let mut s = match_with_values("mpl_values_bubble", json!([
            row(OBJECT, "R14NetHealBubble", "bubble", fields),
            row(OBJECT, "R15Team", "side", json!({"teammembership": {"i": 1}})),
        ]));
        s.scripts.map = None;
        let who = [s.slot_addr[0].unwrap(), s.slot_addr[1].unwrap()];
        s.gear.set_match_with(s.info.level, Vec::new());
        for a in who {
            s.gear.put_body(a, [1.0, 0.0, 0.0]);
        }
        for (a, by) in [(who[0], who[1]), (who[1], who[0])] {
            s.gear.hurt(a, 60.0, crate::engine::gear::HURT_EXPLOSION, [0.0; 3], [0; 8], Some(by));
        }
        let life = |s: &Session| who.map(|a| s.gear.script_life(&a)).map(|life| life.health + life.shield);
        let hurt = life(&s);
        let began = Instant::now();
        s.scripts.clock = Some(began);
        let sent = |s: &Session| s.peers[&who[0]].t.queued_reliable.iter().filter(|m| [HEAL_BUBBLE_PARAMS, HEAL_BUBBLE_ACTIVATE].contains(&m.0)).map(|m| m.1.len()).collect::<Vec<_>>();
        step(&mut s, "R15NetHealBubbleActivateNode", &on(""));
        assert_eq!(sent(&s), [56, 24]);
        let to = |s: &mut Session, ms: u64| {
            s.scripts.clock = Some(began + Duration::from_millis(ms));
            before(s);
            let now = life(s);
            [0, 1].map(|k| (now[k] - hurt[k]).round())
        };
        assert_eq!(to(&mut s, 1000), [10.0, 0.0]);
        let slot = |s: &mut Session| answers(s, &[("R15NetHealBubbleSlotActiveExpression", "isactive", &on(r#", "slot": {"i": 0}"#).replace("actor", "selfactor"))])[0].flag();
        assert!(slot(&mut s));
        let (bubble, link) = (on(""), on(r#", "slot": {"i": 0}"#).replace("actor", "selfactor"));
        let player = [0, 1].map(|k| format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, super::super::steps_players::tests::actor(k)));
        let asked = [
            ("R15NetHealBubbleExpression", "bubbleactive", bubble.as_str()),
            ("R15NetHealBubbleExpression", "radius", &bubble),
            ("R15NetHealBubbleLinkExpression", "linkactive", &link),
            ("R15NetHealBubbleLinkExpression", "targetposition.x", &link),
            ("R15NetHealBubbleSlotPositionExpression", "real slotposition.x", &link),
            ("R15NetHealBubbleTargetExpression", "targetactivated", &player[0]),
            ("R15NetHealBubbleTargetExpression", "targetactivated", &player[1]),
        ];
        let yes = Value::Flag(true);
        assert_eq!(answers(&mut s, &asked), [yes, Value::Real(5.0), yes, Value::Real(1.0), Value::Real(1.0), yes, Value::Flag(false)]);
        step(&mut s, "R15NetHealBubbleSetMaxHealingNode", &on(r#", "arg1": {"r": 15.0}"#));
        assert_eq!(to(&mut s, 3000), [15.0, 0.0]);
        assert_eq!(to(&mut s, 9000), [15.0, 0.0]);
        assert!(settled(&s) && !slot(&mut s));
        assert!(s.scripts.heard.iter().any(|e| e.name == OFF && e.object == OBJECT && e.module == symbol("bubble")));
    }

    #[test]
    fn a_script_sets_a_bubbles_numbers() {
        type Read = fn(&Numbers) -> f32;
        let steps: [(&str, Read); 6] = [
            ("R15NetHealBubbleSetHealAmountNode", |n| n.heal),
            ("R15NetHealBubbleSetHealDurationNode", |n| n.duration),
            ("R15NetHealBubbleSetHealRadiusNode", |n| n.radius),
            ("R15NetHealBubbleSetMinHealAmountNode", |n| n.least),
            ("R15NetHealBubbleSetSelfHealMultiplierNode", |n| n.own),
            ("R15NetHealBubbleSetTimeToMaxHealNode", |n| n.whole_after),
        ];
        let fields = json!({"healamount": {"r": 40.0}, "duration": {"r": 4.0}, "radius": {"r": 5.0}});
        let mut s = match_with_values("mpl_values_bubble_set", json!([row(OBJECT, "R14NetHealBubble", "bubble", fields)]));
        for (k, (name, _)) in steps.iter().enumerate() {
            step(&mut s, name, &on(&format!(r#", "arg1": {{"r": {k}.5}}"#)));
        }
        let numbers = s.scripts.state.heal.bubbles[0].numbers;
        for (k, (name, read)) in steps.iter().enumerate() {
            assert_eq!(read(&numbers), k as f32 + 0.5, "{name}");
        }
        let place = format!("actor:x{OBJECT:x} component:s=bubble");
        super::super::steps_table::check_in(&mut s, &[("R15NetHealRadiusExpression", "output", &place, super::super::steps_table::Is::R(2.5))]);
    }
}
