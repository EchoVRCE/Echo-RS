//! Questions after a value on an object's component, as the maker set it in the level. The map file brings these values
//! (`scripts.values`). What a script sets counts more, and an object the file doesn't list has none. (See `scripts` for
//! how these files work.)

use echo_script::{Act, Call, HostStep, Value};
use echo_server_map::{Field, SetValue, Values};

use super::steps_objects::{four, is_nobody, numbers, own_if_unset, vector};
use super::*;

/// Fields named in the log because the file has no value, and the values scripts may set, at most.
const MOST_NAMED: usize = 64;
const MOST_SET: usize = 1024;
const PART: &[&str] = &["actor", "component"];
const PHYSICS: &[&str] = &["actor", "component", "space", "tfcomponent", "angvelrep"];
const SET_OFFSET: &[&str] = &["actor", "component", "arg1", "arg1.x", "arg1.y", "arg1.z"];

#[derive(Default)]
pub struct State {
    unknown: Vec<Field>,
    /// What scripts set, by object, and by its component where that counts.
    offsets: HashMap<(u64, u64), [f32; 3]>,
    pub priorities: HashMap<u64, f32>,
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::ask("AmbientSoundExpression", "loddistance", PART, |s, c| Value::Real(real(s, c, Field::SoundDistance))),
        HostStep::ask("R15NetGunTypeExpression", "output", PART, |s, c| match asked(s, c, Field::GunType) {
            Some(SetValue::Symbol(ty)) => Value::Symbol(ty),
            _ => Value::Symbol(Event::NOBODY),
        }),
        HostStep::ask("ModelTransformShapeCountExpression", "transforms", PART, |s, c| match asked(s, c, Field::TransformShapes) {
            Some(SetValue::Int(count)) => Value::Int(count),
            _ => Value::Int(0),
        }),
        HostStep::ask("PhysicsExpression", "mass", PHYSICS, |s, c| {
            let object = own_if_unset(c, 0);
            let factor = if steps_places::is_static(s, object, part(c, 1)) { 1.0 } else { s.scripts.state.places.mass_factor(object) };
            Value::Real(real(s, c, Field::Mass) * factor)
        }),
        HostStep::ask("PhysicsExpression", "priority", PHYSICS, |s, c| {
            let set = s.scripts.state.values.priorities.get(&own_if_unset(c, 0)).copied();
            Value::Real(set.unwrap_or_else(|| real(s, c, Field::Priority)))
        }),
        // A script's object is in its new place at once here.
        HostStep::ask("PhysicsExpression", "anywarppending", PHYSICS, |_, _| Value::Flag(false)),
        HostStep::act("R15PositionConstraintSetParentToChildOffsetNode", SET_OFFSET, |s, c| {
            let key = (own_if_unset(c, 0), part(c, 1).unwrap_or(0));
            let offsets = &mut s.scripts.state.values.offsets;
            if offsets.len() >= MOST_SET && !offsets.contains_key(&key) {
                return Act::Dropped;
            }
            offsets.insert(key, vector(c, 2));
            s.scripts.state.places.set_offset(key.0, part(c, 1), vector(c, 2));
            Act::Done
        }),
    ];
    rows.extend(numbers!("R15PositionConstraintParentToChildOffsetExpression", "output", PART, |s: &mut Session, c: &Call| offset(s, c)));
    rows.extend([
        HostStep::ask("R15PositionConstraintParentToChildOffsetExpression", "x", PART, |s, c| Value::Real(offset(s, c)[0])),
        HostStep::ask("R15PositionConstraintParentToChildOffsetExpression", "y", PART, |s, c| Value::Real(offset(s, c)[1])),
        HostStep::ask("R15PositionConstraintParentToChildOffsetExpression", "z", PART, |s, c| Value::Real(offset(s, c)[2])),
    ]);
    rows
}

/// The component that input `k` names, if it names one.
pub fn part(c: &Call, k: usize) -> Option<u64> {
    Some(c.symbol(k)).filter(|name| !is_nobody(*name))
}

/// Everything the session's map file says about components.
pub fn values(s: &Session) -> Option<&Values> {
    s.map.as_ref().map(|m| &m.map().scripts.values)
}

/// None: the file doesn't say.
pub fn value_of(s: &Session, object: u64, component: Option<u64>, field: Field) -> Option<SetValue> {
    values(s)?.one(object, component, field).cloned()
}

pub fn real_of(s: &Session, object: u64, component: Option<u64>, field: Field) -> Option<f32> {
    match values(s)?.one(object, component, field) {
        Some(SetValue::Real(x)) => Some(*x),
        _ => None,
    }
}

/// The value of the object in input 0 and its component in input 1. The log names a field the file has no value for.
fn asked(s: &mut Session, c: &Call, field: Field) -> Option<SetValue> {
    let object = own_if_unset(c, 0);
    let value = value_of(s, object, part(c, 1), field);
    let unknown = &mut s.scripts.state.values.unknown;
    if value.is_none() && unknown.len() < MOST_NAMED && !unknown.contains(&field) {
        unknown.push(field);
        warn!(script = c.script, object = format_args!("{object:016x}"), ?field, "a script asks for a value of an object's component that the map file doesn't have: the answer is 0 or none");
    }
    value
}

fn real(s: &mut Session, c: &Call, field: Field) -> f32 {
    match asked(s, c, field) {
        Some(SetValue::Real(x)) => x,
        _ => 0.0,
    }
}

fn offset(s: &mut Session, c: &Call) -> [f32; 3] {
    let offsets = &s.scripts.state.values.offsets;
    if let Some(set) = offsets.get(&(own_if_unset(c, 0), part(c, 1).unwrap_or(0))) {
        return *set;
    }
    if let Some(held) = s.scripts.state.places.offset(own_if_unset(c, 0), part(c, 1)) {
        return held;
    }
    match asked(s, c, Field::ConstraintOffset) {
        Some(SetValue::Vector([x, y, z, _])) => [x, y, z],
        _ => [0.0; 3],
    }
}

#[cfg(test)]
pub mod tests {
    use serde_json::json;

    use super::super::steps_players::tests::{actor, answers, match_with, run};
    use super::*;
    use crate::engine::map_file;

    const OBJECT: u64 = 0x4b1d_77aa_93c0_5e21;
    const OTHER: u64 = 0x9c02_5be1_0f7d_3a46;

    /// A match on a map whose file has these rows in `scripts.values`.
    pub fn match_with_values(name: &str, rows: serde_json::Value) -> Session {
        match_with_file(name, |file| file["scripts"]["values"] = rows)
    }

    pub fn match_with_file(name: &str, change: impl FnOnce(&mut serde_json::Value)) -> Session {
        let program = json!({"program": 1, "name": "t", "threads": 1, "vars": [], "functions": [], "starts": [], "steps": [], "values": []});
        let level = map_file::tests::custom_map(name, Some(program), change);
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        s.info.level = level;
        s.map = map_file::for_match(s.info.mode, level);
        s.start_scripts();
        assert!(s.scripts.on);
        // Without scripts of the map's own, what they would hear stays in `heard`.
        s.scripts.map = None;
        // As every tick of the server does.
        s.gear.teams.extend(s.peers.iter().map(|(a, p)| (*a, p.team)));
        s.gear.slots.extend(s.peers.iter().filter_map(|(a, p)| p.slot.map(|slot| (*a, slot as u32))));
        s
    }

    pub fn row(object: u64, ty: &str, name: &str, fields: serde_json::Value) -> serde_json::Value {
        let hash = |n: u64| format!("{n:016x}");
        json!({"object": hash(object), "type": hash(symbol(ty)), "name": hash(symbol(name)), "fields": fields})
    }

    fn on(object: u64, rest: &str) -> String {
        format!(r#"{{"actor": {{"s": "{object:016x}"}}{rest}}}"#)
    }

    /// A script's own value counts more than the file's, that more than none, and a name picks among several components.
    #[test]
    fn a_script_gets_what_the_maker_set() {
        let mut s = match_with_values("mpl_values_asked", json!([
            row(OBJECT, "R14NetDamageable", "first", json!({"maxhealth": {"r": 70.0}})),
            row(OBJECT, "R14NetDamageable", "second", json!({"maxhealth": {"r": 30.0}, "maxshield": {"r": 5.0}})),
            row(OBJECT, "ncaPhysics", "body", json!({"initpriority": {"r": 4.0}})),
            row(OBJECT, "R14PositionConstraint", "hold", json!({"parenttochildoffset": {"v": [1.0, 2.0, 3.0]}})),
        ]));
        let second = format!(r#", "component": {{"s": "{:016x}"}}"#, symbol("second"));
        let mut ask = |inputs: &str, step: &str, output: &str| answers(&mut s, &[(step, output, inputs)])[0].real();
        assert_eq!(ask(&on(OBJECT, ""), "R15MaxHealthExpression", "output"), 70.0);
        assert_eq!(ask(&on(OBJECT, &second), "R15MaxHealthExpression", "output"), 30.0);
        assert_eq!(ask(&on(OBJECT, &second), "R15NetDamageableExpression", "maxshield"), 5.0);
        assert_eq!(ask(&on(OTHER, ""), "R15MaxHealthExpression", "output"), 0.0);
        assert_eq!(ask(&on(actor(0), ""), "R15MaxShieldExpression", "output"), 112.0, "a player's is the server's own");
        assert_eq!(ask(&on(OBJECT, ""), "PhysicsExpression", "priority"), 4.0);
        assert_eq!(ask(&on(OBJECT, ""), "R15PositionConstraintParentToChildOffsetExpression", "output.y"), 2.0);
        run(&mut s, "SetPhysicsPriorityNode", &on(OBJECT, r#", "priority": {"r": 9.0}"#));
        run(&mut s, "R15PositionConstraintSetParentToChildOffsetNode", &on(OBJECT, r#", "arg1": {"v": [0.0, 7.0, 0.0]}"#));
        let mut ask = |step: &str, output: &str| answers(&mut s, &[(step, output, &on(OBJECT, ""))])[0].real();
        assert_eq!(ask("PhysicsExpression", "priority"), 9.0);
        assert_eq!(ask("R15PositionConstraintParentToChildOffsetExpression", "output.y"), 7.0);
        assert_eq!(s.scripts.state.values.unknown, &[] as &[Field]);
        assert_eq!(answers(&mut s, &[("AmbientSoundExpression", "loddistance", &on(OTHER, ""))])[0].real(), 0.0);
        assert_eq!(s.scripts.state.values.unknown, [Field::SoundDistance], "named in the log");
    }

    #[test]
    fn objects_have_teams_and_tags() {
        let mut s = match_with_values("mpl_values_teams", json!([
            row(OBJECT, "R15Team", "side", json!({"teammembership": {"i": 2}})),
            row(OTHER, "team", "side", json!({"teammembership": {"i": 1}})),
            row(OBJECT, "R14Tag", "tags", json!({"tags": [{"s": format!("{:016x}", symbol("hill"))}, {"s": format!("{:016x}", symbol("goal"))}]})),
        ]));
        let mut sides = |object: u64| answers(&mut s, &[("R15NetAlignmentExpression", "output", &on(object, ""))])[0].int();
        assert_eq!([OBJECT, OTHER, 0x53, u64::MAX, actor(0), actor(1)].map(&mut sides), [1, 0, steps_players::NONE, steps_players::NONE, 0, 1]);
        let same = |b: u64| on(OBJECT, &format!(r#", "actorb": {{"s": "{b:016x}"}}"#));
        let tag = |name: &str| on(OBJECT, &format!(r#", "tag": {{"s": "{:016x}"}}"#, symbol(name)));
        let orange = on(OBJECT, r#", "teamselect": {"i": 1}"#);
        let mut flags = |step: &str, inputs: &[&str]| {
            let questions: Vec<_> = inputs.iter().map(|i| (step, "output", *i)).collect();
            answers(&mut s, &questions).into_iter().map(Value::flag).collect::<Vec<_>>()
        };
        assert_eq!(flags("R15NetOnSameAlignmentExpression", &[&same(actor(1)), &same(actor(0)), &same(OTHER)]), [true, false, false]);
        assert_eq!(flags("R15NetIsOnAlignmentExpression", &[&orange]), [true]);
        assert_eq!(flags("ActorHasTagExpression", &[&tag("hill"), &tag("goal"), &tag("door")]), [true, true, false]);
        let named = |name: &str| format!(r#"{{"actorname": {{"s": "{OBJECT:016x}"}}, "tag": {{"s": "{:016x}"}}}}"#, symbol(name));
        run(&mut s, "RemoveTagNode", &named("hill"));
        run(&mut s, "AddTagNode", &named("door"));
        let got = answers(&mut s, &["hill", "goal", "door"].map(tag).each_ref().map(|t| ("ActorHasTagExpression", "output", t.as_str())));
        assert_eq!(got.into_iter().map(Value::flag).collect::<Vec<_>>(), [false, true, true]);
    }
}
