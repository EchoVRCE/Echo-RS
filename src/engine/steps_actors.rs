//! More steps about objects: all parts of a kind at once, platforms by their speed and place, objects of the pool, and
//! events for everything with a tag. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value};
use echo_server_map::{Field, SetValue, Values};

use super::steps_expr::is_there;
use super::steps_objects::{four, is_nobody, move_on, numbers, own_if_unset, switch_parts, vector};
use super::*;

/// Objects one step may send an event for.
const MOST_TAGGED: usize = 64;
/// m/s, either way: faster than anything a map needs, and nothing leaves the world by it in one frame.
const FASTEST: f32 = 1000.0;

const OF_KIND: &[&str] = &["actor", "type"];
const PLATFORM: &[&str] = &["actor", "component", "arg1"];
const POOLED: &[&str] = &["actor", "component"];
const QUERY: &[&str] = &[
    "actor", "component", "key", "type", "flagdef", "intdef", "symdef", "realdef", "vec3def", "vec3def.x", "vec3def.y", "vec3def.z", "vec4def",
    "vec4def.x", "vec4def.y", "vec4def.z", "vec4def.w",
];
const POOLED_QUERY: &str = "R15NetPooledActorQueryExpression";

/// The map's objects that only stand for another, and which one as the match begins.
pub fn aliases(values: &Values) -> Vec<(u64, u64)> {
    let object = |value: &SetValue| if let SetValue::Symbol(object) = value { *object } else { Event::NOBODY };
    values.parts(Field::AliasOf).map(|(alias, _, value)| (alias, object(value))).collect()
}

fn set_alias(s: &mut Session, c: &Call) -> Act {
    // The names themselves, not what they stand for now.
    let [alias, object] = [0, 1].map(|k| c.input(k).symbol());
    let alias = if is_nobody(alias) { c.actor } else { alias };
    if s.scripts.state.aliases.iter().any(|known| known.0 == alias) { Act::StandsFor(alias, object) } else { Act::Done }
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::ask("ActorExpression", "enabled", &["actor"], |s, c| {
            Value::Flag(is_there(s, c) && !s.scripts.state.objects.is_switched_off(own_if_unset(c, 0)))
        }),
        HostStep::ask("ActorExpression", "pooled", &["actor"], |s, c| Value::Flag(steps_physics::is_pooled(s, own_if_unset(c, 0)))),
        HostStep::ask("ActorExpression", "gamespace", &["actor"], |s, c| {
            let own = own_if_unset(c, 0) == c.actor;
            Value::Symbol(if own { s.script_level(c.script) } else { s.info.level })
        }),
        HostStep::act("ActorAliasSetActorNode", &["actor", "aliasedactor"], set_alias),
        // Needs a part that no map can give an object; without it the game goes straight on, too.
        HostStep::act("SyncNode", &["actor"], |_, _| Act::Done),
        HostStep::act("EnableComponentsNode", &["actor", "type", "enable"], switch_kind).price(4),
        HostStep::ask("FirstEnabledComponentExpression", "valid", OF_KIND, |s, c| Value::Flag(first_enabled(s, c).is_some())),
        HostStep::ask("FirstEnabledComponentExpression", "componentname", OF_KIND, |s, c| {
            Value::Symbol(first_enabled(s, c).unwrap_or(Event::NOBODY))
        }),
        HostStep::ask("ActorInEventExpression", "output", &["actor", "eventactor", "eventcomponent"], |s, c| {
            Value::Flag(s.scripts.state.objects.is_in(own_if_unset(c, 0), own_if_unset(c, 1)))
        }),
        HostStep::act("SendTaggedEventNode", &["event", "tag"], send_tagged).price(MOST_TAGGED as u32).tells(0),
        HostStep::act("PlatformSetSpeedNode", PLATFORM, set_speed).price(4),
        HostStep::act("R15PlatformSetSpeedNode", PLATFORM, set_speed).price(4),
        HostStep::act("PlatformSetTNode", PLATFORM, set_place).price(4),
        HostStep::act("R15PlatformSetTNode", &["actorname", "componentname", "t"], set_place).price(4),
        HostStep::act("R15PlatformEnableUpdateNode", &["actorname", "componentname", "enable"], |s, c| {
            let actor = own_if_unset(c, 0);
            move_on(s, Some(actor));
            s.scripts.state.objects.motions.set_goes(actor, part(c), c.flag(2));
            Act::Done
        })
        .price(4),
        // This server passes no owner on, and runs no scripts of the objects it creates: what it is asked about has
        // neither owner nor values, and the game then answers with the script's own.
        HostStep::ask("R15NetPooledActorOwnerExpression", "owner", POOLED, |_, _| Value::Symbol(Event::NOBODY)),
        HostStep::ask(POOLED_QUERY, "flagoutput", QUERY, |_, c| Value::Flag(c.flag(4))),
        HostStep::ask(POOLED_QUERY, "intoutput", QUERY, |_, c| Value::Int(c.int(5))),
        HostStep::ask(POOLED_QUERY, "symboloutput", QUERY, |_, c| Value::Symbol(c.symbol(6))),
        HostStep::ask(POOLED_QUERY, "realoutput", QUERY, |_, c| Value::Real(c.real(7))),
    ];
    rows.extend(numbers!("R15NetPooledActorQueryExpression", "vec3output", QUERY, |_: &mut Session, c: &Call| vector(c, 8)));
    rows.extend(numbers!("R15NetPooledActorQueryExpression", "vec4output", QUERY, |_: &mut Session, c: &Call| all_four(c, 12), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows
}

fn all_four(c: &Call, k: usize) -> [f32; 4] {
    match c.input(k) {
        Value::Vector(v) => v,
        _ => std::array::from_fn(|i| c.real(k + 1 + i)),
    }
}

fn part(c: &Call) -> Option<u64> {
    Some(c.symbol(1)).filter(|p| !is_nobody(*p))
}

/// Every part of this kind an object has.
fn switch_kind(s: &mut Session, c: &Call) -> Act {
    let (actor, kind, on) = (own_if_unset(c, 0), c.symbol(1), c.flag(2));
    if is_nobody(kind) {
        return Act::Done;
    }
    switch_parts(s, actor, Event::NOBODY, kind, on);
    let map = s.map.clone();
    let parts = map.as_ref().and_then(|m| m.map().scripts.parts.get(&actor));
    for (_, name) in parts.into_iter().flatten().filter(|(of, _)| *of == kind) {
        s.scripts.state.objects.objects.switch_part(actor, *name, on);
    }
    Act::Done
}

/// By the order in the map file.
fn first_enabled(s: &mut Session, c: &Call) -> Option<u64> {
    let (actor, kind) = (own_if_unset(c, 0), c.symbol(1));
    let parts = s.map.as_ref()?.map().scripts.parts.get(&actor)?;
    let objects = &s.scripts.state.objects.objects;
    parts.iter().find(|(of, name)| *of == kind && objects.part_is_on(actor, *name)).map(|(_, name)| *name)
}

/// To the level's objects with this tag and those scripts gave it to.
fn send_tagged(s: &mut Session, c: &Call) -> Act {
    let (event, tag) = (c.symbol(0), c.symbol(1));
    let mut tagged: Vec<u64> = s.scripts.state.expr.tagged(tag).take(MOST_TAGGED + 1).collect();
    let too_many = tagged.len() > MOST_TAGGED;
    tagged.truncate(MOST_TAGGED);
    for object in tagged {
        s.pass_to_scripts(Event::about(event, object));
    }
    if too_many { Act::NotSent } else { Act::Done }
}

fn set_speed(s: &mut Session, c: &Call) -> Act {
    let (actor, speed) = (own_if_unset(c, 0), c.real(2));
    if !speed.is_finite() {
        return Act::Dropped;
    }
    // Until now it went at the old speed.
    move_on(s, Some(actor));
    s.scripts.state.objects.motions.set_speed(actor, part(c), speed.clamp(-FASTEST, FASTEST));
    Act::Done
}

fn set_place(s: &mut Session, c: &Call) -> Act {
    let (actor, place) = (own_if_unset(c, 0), c.real(2));
    if !place.is_finite() {
        return Act::Dropped;
    }
    move_on(s, Some(actor));
    s.scripts.state.objects.motions.set_place(actor, part(c), place.clamp(0.0, 1.0));
    Act::Done
}

#[cfg(test)]
mod tests {
    use super::super::steps_damage::tests::own_map;
    use super::super::steps_players::tests::{answers, run};
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;

    /// Guards the way from the map file's tags to the events: the level's objects, less and more what scripts changed.
    #[test]
    fn an_event_by_tag_reaches_the_levels_objects() {
        const TWO_TAGS: u64 = 0x11d0_77aa_93c0_5e21;
        const PLAIN: u64 = 0x9c02_5be1_0f7d_3a46;
        const LOST: u64 = 0xa1b2_0000_0f7d_3a46;
        const OTHER: u64 = 0xb1b2_0000_0f7d_3a46;
        let tags = |names: &[&str]| {
            let list: Vec<_> = names.iter().map(|n| serde_json::json!({"s": format!("{:016x}", symbol(n))})).collect();
            serde_json::json!({ "tags": list })
        };
        let mut s = match_with_values("mpl_tagged_objects", serde_json::json!([
            row(TWO_TAGS, "R14Tag", "tags", tags(&["door", "hill"])),
            row(PLAIN, "tag", "tags", tags(&["door"])),
            row(LOST, "R14Tag", "tags", tags(&["door"])),
            row(OTHER, "R14Tag", "tags", tags(&["hill"])),
        ]));
        s.scripts.map = None;
        s.scripts.heard.clear();
        let door = |object: u64| format!(r#"{{"actorname": {{"s": "{object:016x}"}}, "tag": {{"s": "{:016x}"}}}}"#, symbol("door"));
        run(&mut s, "RemoveTagNode", &door(LOST));
        run(&mut s, "AddTagNode", &door(0x71));
        run(&mut s, "SendTaggedEventNode", &format!(r#"{{"event": {{"s": "{:016x}"}}, "tag": {{"s": "{:016x}"}}}}"#, symbol("open"), symbol("door")));
        assert_eq!(s.scripts.heard.iter().map(|e| e.object).collect::<Vec<_>>(), [0x71, TWO_TAGS, PLAIN]);
    }

    #[test]
    fn a_tag_brings_its_event_and_a_missing_parameter_the_scripts_own_value() {
        let (mut s, _, _) = own_map("mpl_own_tagged_test");
        let (tag, event) = (symbol("door"), symbol("open"));
        for object in [0x71, 0x72] {
            run(&mut s, "AddTagNode", &format!(r#"{{"actorname": {{"s": "{object:016x}"}}, "tag": {{"s": "{tag:016x}"}}}}"#));
        }
        s.scripts.heard.clear();
        run(&mut s, "SendTaggedEventNode", &format!(r#"{{"event": {{"s": "{event:016x}"}}, "tag": {{"s": "{tag:016x}"}}}}"#));
        let heard: Vec<_> = s.scripts.heard.iter().map(|e| (e.name, e.object)).collect();
        assert_eq!(heard, [(event, 0x71), (event, 0x72)]);
        let got = answers(&mut s, &[(POOLED_QUERY, "flagoutput", r#"{"flagdef": {"b": true}}"#), ("ActorExpression", "pooled", "{}")]);
        assert_eq!(got, [Value::Flag(true), Value::Flag(false)]);
    }
}
