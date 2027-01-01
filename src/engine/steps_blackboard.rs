//! Steps about an object's blackboard: named values that several scripts share. (See `scripts` for how these files work.)
//!
//! Only values that the level gives the blackboard can be written, and only as the type they have there; the map file
//! brings them (`scripts.blackboards`). An object it lists no board for, as in older files, takes any, and one nobody has
//! written yet is no, 0 or empty.

use echo_script::{Act, Call, HostStep, Text, Value, symbol};

use echo_server_map::{ServerMap, SetValue};

use super::steps_lists::value_of_file;
use super::steps_maths::lanes;
use super::steps_objects::objects::{Turn, about, from_angles, whole_turn};
use super::steps_objects::{four, numbers, own_if_unset};
use super::steps_values::part;
use super::*;

/// Values a match keeps, at most.
const MOST: usize = 4096;
const OF_VALUE: &[&str] = &["actor", "component", "valuename"];

const EDIT: &[&str] = &[
    "actor", "component", "valuename", "valtype", "flagval", "intval", "realval", "symbolval", "actorval", "stringval", "real2val", "real2val.x",
    "real2val.y", "real3val", "real3val.x", "real3val.y", "real3val.z", "real4val", "real4val.x", "real4val.y", "real4val.z", "real4val.w",
    "rotation", "rotation.x", "rotation.y", "rotation.z", "rotation.w", "axis", "axis.x", "axis.y", "axis.z", "angle", "pitch", "yaw", "roll",
    "rotationmode",
];

/// What `valtype` says, the value among the inputs, and the event all scripts hear of a change.
const TYPES: [(u64, fn(&Call) -> Value, u64); 10] = [
    (symbol("FLAG"), |c| c.input(4), symbol("delegate_OnBlackboardFlagChanged")),
    (symbol("INT"), |c| c.input(5), symbol("delegate_OnBlackboardIntegerChanged")),
    (symbol("REAL"), |c| c.input(6), symbol("delegate_OnBlackboardRealChanged")),
    (symbol("SYMBOL"), |c| c.input(7), symbol("delegate_OnBlackboardSymbolChanged")),
    (symbol("ACTOR"), |c| c.input(8), symbol("delegate_OnBlackboardActorChanged")),
    (symbol("STRING"), |c| c.input(9), symbol("delegate_OnBlackboardStringChanged")),
    (symbol("REAL2"), |c| Value::Vector(four(&lanes::<2>(c, 10))), symbol("delegate_OnBlackboardReal2Changed")),
    (symbol("REAL3"), |c| Value::Vector(four(&lanes::<3>(c, 13))), symbol("delegate_OnBlackboardReal3Changed")),
    (symbol("REAL4"), |c| Value::Vector(lanes(c, 17)), symbol("delegate_OnBlackboardReal4Changed")),
    (symbol("ROTATION"), |c| Value::Vector(turn(c)), symbol("delegate_OnBlackboardRotationChanged")),
];

#[derive(Default)]
pub struct State {
    /// By object, board and name.
    values: HashMap<(u64, u64, u64), Entry>,
    /// The boards of an object that the map file lists, in the level's order.
    boards: HashMap<u64, Vec<u64>>,
    unwritten_said: bool,
}

struct Entry {
    /// Its `valtype`.
    kind: u64,
    value: Value,
    text: Text,
    fixed: bool,
}

impl State {
    pub fn of_file(map: &ServerMap) -> State {
        let mut state = State::default();
        for board in &map.scripts.blackboards {
            state.boards.entry(board.object).or_default().push(board.component);
            for v in &board.values {
                let text = if let SetValue::Text(text) = &v.start { Text::new(text) } else { Text::EMPTY };
                state.values.insert((board.object, board.component, v.name), Entry { kind: v.kind, value: value_of_file(&v.start), text, fixed: v.fixed });
            }
        }
        state
    }

    /// The board a step means: the named one, else the object's first. All boards of an object without a list are one.
    fn board(&self, object: u64, named: Option<u64>) -> u64 {
        self.boards.get(&object).map_or(Event::NOBODY, |boards| named.unwrap_or(boards[0]))
    }

    fn key(&self, c: &Call) -> (u64, u64, u64) {
        let object = own_if_unset(c, 0);
        (object, self.board(object, part(c, 1)), c.symbol(2))
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::act("EditBlackboardValueNode", EDIT, edit).price(1),
        HostStep::ask("BlackboardValueExistsExpression", "valueexists", &["actor", "component", "valuename", "valuetype"], |s, c| {
            let board = &s.scripts.state.blackboard;
            let entry = board.values.get(&board.key(c));
            Value::Flag(entry.is_some_and(|e| e.kind == c.symbol(3)))
        }),
        HostStep::ask("BlackboardFlagExpression", "flagval", OF_VALUE, |s, c| Value::Flag(value(s, c).flag())),
        HostStep::ask("BlackboardIntExpression", "intval", OF_VALUE, |s, c| Value::Int(value(s, c).int())),
        HostStep::ask("BlackboardRealExpression", "realval", OF_VALUE, |s, c| Value::Real(value(s, c).real())),
        HostStep::ask("BlackboardSymbolExpression", "symbolval", OF_VALUE, |s, c| match value(s, c) {
            Value::None => Value::Symbol(Event::NOBODY),
            value => Value::Symbol(value.symbol()),
        }),
        HostStep::ask("BlackboardActorExpression", "actorval", OF_VALUE, |s, c| match value(s, c) {
            Value::None => Value::Symbol(Event::NOBODY),
            value => Value::Symbol(value.symbol()),
        }),
        // Which value the event is about.
        HostStep::ask("BlackboardDelegateValueNameExpression", "output", &[], |_, c| Value::Symbol(c.sender)),
        HostStep::ask_text("BlackboardStringExpression", "stringval", OF_VALUE, |s, c| entry(s, c).map_or(Text::EMPTY, |e| e.text)),
    ];
    rows.extend(numbers!("BlackboardReal2Expression", "real2val", OF_VALUE, |s: &mut Session, c: &Call| several(s, c), 0 "x", 1 "y"));
    rows.extend(numbers!("BlackboardReal3Expression", "real3val", OF_VALUE, |s: &mut Session, c: &Call| several(s, c)));
    rows.extend(numbers!("BlackboardReal4Expression", "real4val", OF_VALUE, |s: &mut Session, c: &Call| several(s, c), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows
}

/// A turn as it is given: whole, about an axis (radians), or by its angles (degrees).
fn turn(c: &Call) -> Turn {
    let given = |inputs: std::ops::Range<usize>| inputs.into_iter().any(|k| c.input(k) != Value::None);
    if given(22..27) {
        whole_turn(lanes(c, 22))
    } else if given(27..32) {
        about(lanes(c, 27), c.real(31))
    } else {
        from_angles([c.real(32), c.real(33), c.real(34)])
    }
}

fn several(s: &mut Session, c: &Call) -> [f32; 4] {
    if let Value::Vector(v) = value(s, c) { v } else { [0.0; 4] }
}

fn edit(s: &mut Session, c: &Call) -> Act {
    let Some((kind, given, event)) = TYPES.iter().find(|t| t.0 == c.symbol(3)) else { return Act::Done };
    let state = &mut s.scripts.state.blackboard;
    let key = state.key(c);
    let (object, board, _) = key;
    let listed = state.boards.contains_key(&object);
    if listed && state.values.get(&key).is_none_or(|e| e.fixed || e.kind != *kind) {
        return Act::Done;
    }
    if state.values.len() >= MOST && !state.values.contains_key(&key) {
        return Act::Dropped;
    }
    state.values.insert(key, Entry { kind: *kind, value: given(c), text: Text::new(c.text(9)), fixed: false });
    s.tell_scripts(Event { module: if listed { board } else { c.symbol(1) }, sender: c.symbol(2), ..Event::about(*event, object) });
    Act::Done
}

fn value(s: &mut Session, c: &Call) -> Value {
    entry(s, c).map_or(Value::None, |e| e.value)
}

fn entry<'s>(s: &'s mut Session, c: &Call) -> Option<&'s Entry> {
    let state = &mut s.scripts.state.blackboard;
    let found = state.values.get(&state.key(c));
    if found.is_none() && !std::mem::replace(&mut state.unwritten_said, true) {
        warn!(script = c.script, name = format_args!("{:016x}", c.symbol(2)), "a script asks a blackboard for a value nobody has written: it is 0 or empty (said once)");
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::super::steps_values::tests::match_with_file;
    use serde_json::json;
    use super::*;

    #[test]
    fn a_value_on_a_blackboard_stays_for_other_scripts() {
        let mut s = match_with(&[(0, 0)]);
        let of = |name: &str| format!(r#"{{"valuename": {{"s": "{name}"}}}}"#);
        let ask = |s: &mut Session, name: &str| answers(s, &[("BlackboardIntExpression", "intval", &of(name))])[0];
        assert_eq!(ask(&mut s, "00000000000000aa"), Value::Int(0));
        run(&mut s, "EditBlackboardValueNode", &format!(r#"{{"valuename": {{"s": "00000000000000aa"}}, "valtype": {{"s": "{:016x}"}}, "intval": {{"i": 7}}}}"#, symbol("INT")));
        assert_eq!(ask(&mut s, "00000000000000aa"), Value::Int(7));
        assert_eq!(ask(&mut s, "00000000000000bb"), Value::Int(0));
    }

    /// Guards what the level put on a blackboard, and that scripts change only that.
    #[test]
    fn a_blackboard_begins_as_the_file_says() {
        const OBJECT: u64 = 0x77;
        let value = |name: &str, kind: &str, start: serde_json::Value, fixed: bool| json!({"name": name, "type": format!("{:016x}", symbol(kind)), "start": start, "fixed": fixed});
        let board = json!([{"object": format!("{OBJECT:016x}"), "component": "00000000000000b0", "values": [
            value("00000000000000aa", "REAL", json!({"r": 2.5}), false), value("00000000000000bb", "INT", json!({"i": 3}), true), value("00000000000000cc", "STRING", json!({"t": "Hill"}), false)]}]);
        let mut s = match_with_file("mpl_a_blackboard_lis", |file| file["scripts"]["blackboards"] = board);
        s.scripts.heard.clear();
        let on = |name: &str| format!(r#""actor": {{"a": "{OBJECT:016x}"}}, "valuename": {{"s": "00000000000000{name}"}}"#);
        for (name, kind, given) in [("aa", "REAL", r#""realval": {"r": 7.5}"#), ("aa", "INT", r#""intval": {"i": 1}"#), ("bb", "INT", r#""intval": {"i": 9}"#), ("dd", "INT", r#""intval": {"i": 9}"#)] {
            run(&mut s, "EditBlackboardValueNode", &format!(r#"{{{}, "valtype": {{"s": "{:016x}"}}, {given}}}"#, on(name), symbol(kind)));
        }
        let of = |name: &str| format!("{{{}}}", on(name));
        let got = answers(&mut s, &[("BlackboardRealExpression", "realval", &of("aa")), ("BlackboardIntExpression", "intval", &of("bb")), ("BlackboardIntExpression", "intval", &of("dd"))]);
        assert_eq!(got, [Value::Real(7.5), Value::Int(3), Value::Int(0)], "changed; can't be changed; isn't there");
        let told: Vec<_> = s.scripts.heard.drain(..).map(|e| (e.object, e.module, e.sender)).collect();
        assert_eq!(told, [(OBJECT, 0xb0, 0xaa)]);
        let text = s.scripts.state.blackboard.values[&(OBJECT, 0xb0, 0xcc)].text;
        assert_eq!(text, Text::new("Hill"));
    }

    #[test]
    fn values_of_several_numbers_stay_too() {
        let mut s = match_with(&[(0, 0)]);
        let edit = |kind: &str, more: &str| format!(r#"{{"valuename": {{"s": "00000000000000aa"}}, "valtype": {{"s": "{:016x}"}}, {more}}}"#, symbol(kind));
        let there = |kind: &str| format!(r#"{{"valuename": {{"s": "00000000000000aa"}}, "valuetype": {{"s": "{:016x}"}}}}"#, symbol(kind));
        let of = r#"{"valuename": {"s": "00000000000000aa"}}"#;
        run(&mut s, "EditBlackboardValueNode", &edit("REAL3", r#""real3val.x": {"r": 1.0}, "real3val.z": {"r": 3.0}"#));
        let exists = "BlackboardValueExistsExpression";
        let got = answers(&mut s, &[("BlackboardReal3Expression", "real real3val.z", of), (exists, "valueexists", &there("REAL3")), (exists, "valueexists", &there("REAL2"))]);
        assert_eq!(got, [Value::Real(3.0), Value::Flag(true), Value::Flag(false)]);
        run(&mut s, "EditBlackboardValueNode", &edit("REAL2", r#""real2val.y": {"r": 5.0}"#));
        assert_eq!(answers(&mut s, &[("BlackboardReal2Expression", "real real2val.y", of)]), [Value::Real(5.0)]);
        run(&mut s, "EditBlackboardValueNode", &edit("ROTATION", r#""yaw": {"r": 180.0}"#));
        let turned = answers(&mut s, &[("BlackboardReal4Expression", "real real4val.y", of)])[0].real();
        assert!((turned - 1.0).abs() < 1e-5, "{turned}");
    }
}
