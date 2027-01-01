//! Steps about lists on objects: values of one type in a row that several scripts share. (See `scripts` for how these
//! files work.)
//!
//! In the game a list's type, greatest length and first values are set in the level; the map file brings them
//! (`scripts.lists`). In an older file without them the first value added sets the type.

use echo_script::{Act, Call, HostStep, Value, symbol};
use echo_server_map::{ServerMap, SetValue};

use super::steps_objects::{four, numbers, own_if_unset};
use super::steps_players::user_in;
use super::*;

/// Lists of a match and values in all of them together, at most.
const MOST: usize = 4096;
const MOST_IN_ONE: usize = 1024;

const LIST: &[&str] = &["actor", "component"];
const ITEM: &[&str] = &["actor", "component", "index"];
const VALUE: &[&str] = &[
    "actor", "component", "index", "valtype", "flagval", "intval", "realval", "symbolval", "actorval", "real2val", "real2val.x", "real2val.y",
    "real3val", "real3val.x", "real3val.y", "real3val.z",
];

const FLAG: u64 = symbol("FLAG");
const INT: u64 = symbol("INT");
const REAL: u64 = symbol("REAL");
const SYMBOL: u64 = symbol("SYMBOL");
const ACTOR: u64 = symbol("ACTOR");
const REAL2: u64 = symbol("REAL2");
const REAL3: u64 = symbol("REAL3");

const ADDED: u64 = symbol("delegate_OnItemAdded");
const REMOVED: u64 = symbol("delegate_OnItemRemoved");
const CLEARED: u64 = symbol("delegate_OnClear");

#[derive(Default)]
pub struct State {
    /// By object and part.
    lists: HashMap<(u64, u64), List>,
    /// The list a step means that names none, by object.
    first: HashMap<u64, u64>,
    /// Of all lists.
    values: usize,
    pub version: u64,
}

struct List {
    kind: u64,
    values: Vec<Value>,
    /// Full with so many. `None`: the file doesn't say.
    most: Option<usize>,
}

impl State {
    pub fn of_file(map: &ServerMap) -> State {
        let mut state = State::default();
        for row in &map.scripts.lists {
            let values: Vec<Value> = row.start.iter().take(row.most).map(value_of_file).collect();
            state.first.entry(row.object).or_insert(row.component);
            state.values += values.len();
            state.lists.insert((row.object, row.component), List { kind: row.kind, values, most: Some(row.most) });
        }
        state
    }
}

pub(super) fn value_of_file(value: &SetValue) -> Value {
    match value {
        SetValue::Int(n) => Value::Int(*n),
        SetValue::Real(n) => Value::Real(*n),
        SetValue::Flag(b) => Value::Flag(*b),
        SetValue::Symbol(s) => Value::Symbol(*s),
        SetValue::Vector(v) => Value::Vector(*v),
        SetValue::Text(_) | SetValue::None => Value::None,
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::act("AddToListNode", VALUE, |s, c| add(s, c, usize::MAX)).price(4),
        HostStep::act("InsertIntoListNode", VALUE, |s, c| index(c).map_or(Act::Done, |at| add(s, c, at))).price(16),
        HostStep::act("OutputTaggedActorsToListNode", &["actor", "componentname", "tag"], add_tagged).price(64),
        HostStep::ask("ListContainsActorExpression", "contains", &["actor", "component", "actorval"], |s, c| {
            let wanted = Value::Symbol(own_if_unset(c, 2));
            Value::Flag(list(s, c).is_some_and(|l| l.kind == ACTOR && l.values.contains(&wanted)))
        }),
        HostStep::act("EditListItemNode", VALUE, edit).price(2),
        HostStep::act("RemoveIndexFromListNode", ITEM, |s, c| {
            let at = index(c);
            remove(s, c, |list| at.filter(|k| *k < list.values.len()))
        })
        .price(16),
        HostStep::act("RemoveValueFromListNode", VALUE, |s, c| {
            let wanted = value(c);
            remove(s, c, |list| list.values.iter().position(|v| Some((list.kind, *v)) == wanted))
        })
        .price(64),
        HostStep::act("ClearListNode", LIST, clear).price(2),
        HostStep::act("R15NetGetHumanOnlyUsersNode", &["actor", "componentname"], list_users).price(16),
        HostStep::ask("ListExpression", "size", LIST, |s, c| Value::Int(size(s, c))),
        HostStep::ask("ListExpression", "sizem1", LIST, |s, c| Value::Int((size(s, c) - 1).max(0))),
        HostStep::ask("ListExpression", "maxsize", LIST, |s, c| Value::Int(list(s, c).and_then(|l| l.most).map_or(-1, |n| n as i32))),
        HostStep::ask("ListExpression", "listtype", LIST, |s, c| Value::Symbol(list(s, c).map_or(Event::NOBODY, |l| l.kind))),
        HostStep::ask("ListItemAtIndexExpression", "flagval", ITEM, |s, c| Value::Flag(item(s, c, FLAG).flag())),
        HostStep::ask("ListItemAtIndexExpression", "intval", ITEM, |s, c| Value::Int(item(s, c, INT).int())),
        HostStep::ask("ListItemAtIndexExpression", "realval", ITEM, |s, c| Value::Real(item(s, c, REAL).real())),
        HostStep::ask("ListItemAtIndexExpression", "symbolval", ITEM, |s, c| name(item(s, c, SYMBOL))),
        HostStep::ask("ListItemAtIndexExpression", "actorval", ITEM, |s, c| name(item(s, c, ACTOR))),
    ];
    rows.extend(numbers!("ListItemAtIndexExpression", "real2val", ITEM, |s: &mut Session, c: &Call| vector(item(s, c, REAL2)), 0 "x", 1 "y"));
    rows.extend(numbers!("ListItemAtIndexExpression", "real3val", ITEM, |s: &mut Session, c: &Call| vector(item(s, c, REAL3))));
    rows
}

fn key(state: &State, c: &Call) -> (u64, u64) {
    let object = own_if_unset(c, 0);
    let part = match c.symbol(1) {
        Event::NOBODY | 0 => state.first.get(&object).copied().unwrap_or_default(),
        part => part,
    };
    (object, part)
}

fn index(c: &Call) -> Option<usize> {
    usize::try_from(c.int(2)).ok()
}

/// The type a step names, and its value of that type.
fn value(c: &Call) -> Option<(u64, Value)> {
    let kind = c.symbol(3);
    let value = match kind {
        FLAG => Value::Flag(c.flag(4)),
        INT => Value::Int(c.int(5)),
        REAL => Value::Real(c.real(6)),
        SYMBOL => Value::Symbol(c.symbol(7)),
        ACTOR => Value::Symbol(c.symbol(8)),
        REAL2 => Value::Vector(numbers_of::<2>(c, 9)),
        REAL3 => Value::Vector(numbers_of::<3>(c, 12)),
        _ => return None,
    };
    Some((kind, value))
}

fn numbers_of<const N: usize>(c: &Call, k: usize) -> [f32; 4] {
    match c.input(k) {
        Value::Vector(v) => four(&v[..N]),
        _ => four(&std::array::from_fn::<f32, N, _>(|i| c.real(k + 1 + i))),
    }
}

fn list<'s>(s: &'s Session, c: &Call) -> Option<&'s List> {
    let state = &s.scripts.state.lists;
    state.lists.get(&key(state, c))
}

fn size(s: &Session, c: &Call) -> i32 {
    list(s, c).map_or(0, |l| l.values.len() as i32)
}

/// Nothing if the list is shorter or holds another type.
fn item(s: &Session, c: &Call, kind: u64) -> Value {
    let list = list(s, c).filter(|l| l.kind == kind);
    list.zip(index(c)).and_then(|(l, k)| l.values.get(k)).copied().unwrap_or(Value::None)
}

fn name(value: Value) -> Value {
    if value == Value::None { Value::Symbol(Event::NOBODY) } else { value }
}

fn vector(value: Value) -> [f32; 4] {
    if let Value::Vector(v) = value { v } else { [0.0; 4] }
}

fn changed(s: &mut Session, c: &Call, event: u64) -> Act {
    s.scripts.state.lists.version += 1;
    let (object, part) = key(&s.scripts.state.lists, c);
    s.tell_scripts(Event { module: if part == 0 { Event::NOBODY } else { part }, ..Event::about(event, object) });
    Act::Done
}

/// `at`: before which value; past the last one it goes to the end.
fn add(s: &mut Session, c: &Call, at: usize) -> Act {
    value(c).map_or(Act::Done, |(kind, value)| push(s, c, at, kind, value))
}

/// The list holds all users' ids afterwards. Everybody here is a human: this server has no bots.
fn list_users(s: &mut Session, c: &Call) -> Act {
    let kind = list(s, c).map_or(INT, |l| l.kind);
    clear(s, c);
    for slot in 0..MAX_SLOTS {
        let Some(id) = user_in(s, slot) else { continue };
        let value = match kind {
            INT => Value::Int(id as i32),
            SYMBOL => Value::Symbol(id.into()),
            _ => return Act::Done,
        };
        push(s, c, usize::MAX, kind, value);
    }
    Act::Done
}

fn push(s: &mut Session, c: &Call, at: usize, kind: u64, value: Value) -> Act {
    let state = &mut s.scripts.state.lists;
    let key = key(state, c);
    if state.values >= MOST || (state.lists.len() >= MOST && !state.lists.contains_key(&key)) {
        return Act::Dropped;
    }
    let list = state.lists.entry(key).or_insert_with(|| List { kind, values: Vec::new(), most: None });
    if list.kind != kind || list.most.is_some_and(|most| list.values.len() >= most) {
        return Act::Done;
    }
    if list.values.len() >= MOST_IN_ONE {
        return Act::Dropped;
    }
    list.values.insert(at.min(list.values.len()), value);
    state.values += 1;
    changed(s, c, ADDED)
}

/// Adds every object that has the tag, one by one, until the list is full. What is in it already stays.
fn add_tagged(s: &mut Session, c: &Call) -> Act {
    let super::State { lists: state, expr, .. } = &mut s.scripts.state;
    let key = key(state, c);
    if state.lists.len() >= MOST && !state.lists.contains_key(&key) {
        return Act::Dropped;
    }
    let list = state.lists.entry(key).or_insert_with(|| List { kind: ACTOR, values: Vec::new(), most: None });
    if list.kind != ACTOR {
        return Act::Done;
    }
    let room = list.most.unwrap_or(MOST_IN_ONE).min(MOST_IN_ONE).saturating_sub(list.values.len()).min(MOST - state.values.min(MOST));
    let before = list.values.len();
    list.values.extend(expr.tagged(c.symbol(2)).take(room).map(Value::Symbol));
    let added = list.values.len() - before;
    state.values += added;
    for _ in 0..added {
        changed(s, c, ADDED);
    }
    Act::Done
}

/// The game sends no event for this.
fn edit(s: &mut Session, c: &Call) -> Act {
    let state = &mut s.scripts.state.lists;
    let key = key(state, c);
    if let (Some((kind, value)), Some(list), Some(k)) = (value(c), state.lists.get_mut(&key), index(c))
        && list.kind == kind
        && let Some(place) = list.values.get_mut(k)
    {
        *place = value;
        state.version += 1;
    }
    Act::Done
}

fn remove(s: &mut Session, c: &Call, which: impl FnOnce(&List) -> Option<usize>) -> Act {
    let state = &mut s.scripts.state.lists;
    let key = key(state, c);
    let Some(list) = state.lists.get_mut(&key) else { return Act::Done };
    let Some(k) = which(list) else { return Act::Done };
    list.values.remove(k);
    state.values -= 1;
    changed(s, c, REMOVED)
}

fn clear(s: &mut Session, c: &Call) -> Act {
    let state = &mut s.scripts.state.lists;
    let key = key(state, c);
    let Some(list) = state.lists.get_mut(&key) else { return Act::Done };
    state.values -= list.values.len();
    list.values.clear();
    changed(s, c, CLEARED)
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::*;

    #[test]
    fn a_list_grows_shrinks_and_keeps_its_type() {
        let mut s = match_with(&[(0, 0)]);
        let int = |n: i32| format!(r#"{{"valtype": {{"s": "{INT:016x}"}}, "intval": {{"i": {n}}}}}"#);
        let sizes = |s: &mut Session| answers(s, &[("ListExpression", "size", "{}"), ("ListExpression", "sizem1", "{}")]);
        let all = |s: &mut Session| -> Vec<i32> {
            let at = |k: i32| format!(r#"{{"index": {{"i": {k}}}}}"#);
            (0..4).map(|k| answers(s, &[("ListItemAtIndexExpression", "intval", &at(k))])[0].int()).collect()
        };
        assert_eq!(sizes(&mut s), [Value::Int(0), Value::Int(0)]);
        for n in [5, 7, 5] {
            run(&mut s, "AddToListNode", &int(n));
        }
        run(&mut s, "AddToListNode", &format!(r#"{{"valtype": {{"s": "{REAL:016x}"}}, "realval": {{"r": 1.5}}}}"#));
        assert_eq!((sizes(&mut s), all(&mut s)), (vec![Value::Int(3), Value::Int(2)], vec![5, 7, 5, 0]));

        run(&mut s, "RemoveValueFromListNode", &int(5));
        assert_eq!(all(&mut s), [7, 5, 0, 0], "only the first");
        run(&mut s, "EditListItemNode", &format!(r#"{{"index": {{"i": 1}}, "valtype": {{"s": "{INT:016x}"}}, "intval": {{"i": 9}}}}"#));
        run(&mut s, "RemoveIndexFromListNode", r#"{"index": {"i": 2}}"#);
        run(&mut s, "RemoveIndexFromListNode", r#"{"index": {"i": -1}}"#);
        assert_eq!(all(&mut s), [7, 9, 0, 0]);
        run(&mut s, "RemoveIndexFromListNode", r#"{"index": {"i": 0}}"#);
        assert_eq!(all(&mut s), [9, 0, 0, 0]);
        run(&mut s, "ClearListNode", "{}");
        assert_eq!((sizes(&mut s)[0], s.scripts.state.lists.values), (Value::Int(0), 0));
    }

    #[test]
    fn values_go_between_others_and_tagged_objects_at_the_end() {
        let mut s = match_with(&[(0, 0)]);
        let actor = |at: i32, a: u64| format!(r#"{{"index": {{"i": {at}}}, "valtype": {{"s": "{ACTOR:016x}"}}, "actorval": {{"s": "{a:016x}"}}}}"#);
        for (at, a) in [(0, 0xa1), (0, 0xa2), (1, 0xa3), (90, 0xa4), (-1, 0xa5)] {
            run(&mut s, "InsertIntoListNode", &actor(at, a));
        }
        s.scripts.state.expr.tags.extend([(9, 0xb1), (9, 0xb2), (8, 0xb3)]);
        run(&mut s, "OutputTaggedActorsToListNode", r#"{"tag": {"s": "0000000000000009"}}"#);
        let all: Vec<_> = (0..7).map(|k| answers(&mut s, &[("ListItemAtIndexExpression", "symbol actorval", &format!(r#"{{"index": {{"i": {k}}}}}"#))])[0].symbol()).collect();
        assert_eq!(all, [0xa2, 0xa3, 0xa1, 0xa4, 0xb1, 0xb2, Event::NOBODY]);
        let (has, of) = ("ListContainsActorExpression", |a: u64| format!(r#"{{"actorval": {{"s": "{a:016x}"}}}}"#));
        assert_eq!(answers(&mut s, &[(has, "contains", &of(0xb2)), (has, "contains", &of(0xb3))]), [Value::Flag(true), Value::Flag(false)]);
    }

    /// Guards that the ids are ones the questions about users take, and that a second fill doesn't add to the first.
    #[test]
    fn a_list_is_filled_with_the_users() {
        let mut s = match_with(&[(0, 0), (3, 1)]);
        for _ in 0..2 {
            run(&mut s, "R15NetGetHumanOnlyUsersNode", "{}");
        }
        let second = r#"{"index": {"i": 1}}"#;
        assert_eq!(answers(&mut s, &[("ListExpression", "size", "{}"), ("ListItemAtIndexExpression", "intval", second)]), [Value::Int(2), Value::Int(3)]);
    }

    /// Guards what the level put into a list, and its greatest length.
    #[test]
    fn a_list_begins_as_the_file_says() {
        let mut s = match_with(&[(0, 0)]);
        let object = 0x77;
        let state = &mut s.scripts.state.lists;
        state.first.insert(object, 5);
        state.lists.insert((object, 5), List { kind: INT, values: vec![Value::Int(4)], most: Some(2) });
        state.values = 1;
        let on = format!(r#""actor": {{"a": "{object:016x}"}}"#);
        for n in [6, 8] {
            run(&mut s, "AddToListNode", &format!(r#"{{{on}, "valtype": {{"s": "{INT:016x}"}}, "intval": {{"i": {n}}}}}"#));
        }
        let of = format!("{{{on}}}");
        let last = format!(r#"{{{on}, "index": {{"i": 1}}}}"#);
        let told = answers(&mut s, &[("ListExpression", "maxsize", &of), ("ListExpression", "size", &of), ("ListItemAtIndexExpression", "intval", &last)]);
        assert_eq!(told, [Value::Int(2), Value::Int(2), Value::Int(6)]);
    }

    /// The numbers under which the game sends them.
    #[test]
    fn events_have_the_games_names() {
        assert_eq!([ADDED, REMOVED], [0xC566_AA3E_C1FC_B7C0, 0x5855_9604_EE40_1940]);
    }
}
