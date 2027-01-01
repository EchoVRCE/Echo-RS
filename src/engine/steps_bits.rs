//! The step that sets a bit of a bit field: up to 32 named flags on an object. (See `scripts` for how these files work.)
//!
//! The names stand in the level, so the map file brings them (`scripts.bits`). A field the file doesn't have changes
//! nothing, as in the game where the object has no such part.

use echo_server_map::ServerMap;
use echo_script::{Act, Call, HostStep, symbol, symbol_after, Value};

use super::steps_objects::own_if_unset;
use super::*;

const ALL_SET: u64 = symbol("delegate_BitFieldEnabled");
const NOT_ALL_SET: u64 = symbol("delegate_BitFieldDisabled");

#[derive(Default)]
pub struct State {
    /// By object and part.
    fields: HashMap<(u64, u64), Field>,
    /// The part a step means that names none, by object.
    first: HashMap<u64, u64>,
}

struct Field {
    /// Those without a name are set from the start.
    bits: u32,
    names: Box<[u64]>,
}

impl State {
    pub fn of_file(map: &ServerMap) -> State {
        let mut state = State::default();
        for row in &map.scripts.bits {
            state.first.entry(row.object).or_insert(row.component);
            let named = (1u64 << row.names.len().min(32)) - 1;
            state.fields.insert((row.object, row.component), Field { bits: !(named as u32), names: row.names.as_slice().into() });
        }
        state
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::act("BitFieldSetBitNode", &["actor", "componentname", "bitname", "bitindex", "enable"], set).price(4),
        // Only `CR15NetBitFieldCS::CanModify` asks for the owner, and nothing in the game calls that.
        HostStep::act("R15NetBitFieldSetOwnerNode", &["actor", "componentname", "ownerid"], |_, _| Act::Done),
        HostStep::ask("BitFieldGetBitExpression", "output", &["actor", "component", "bitname"], |s, c| Value::Flag(is_set(s, c))).price(1),
    ]
}

/// The part input 1 names, or else the object's first.
fn part_of(state: &State, object: u64, c: &Call) -> u64 {
    match c.symbol(1) {
        Event::NOBODY | 0 => state.first.get(&object).copied().unwrap_or_default(),
        part => part,
    }
}

fn is_set(s: &Session, c: &Call) -> bool {
    let (state, object) = (&s.scripts.state.bits, own_if_unset(c, 0));
    let Some(field) = state.fields.get(&(object, part_of(state, object, c))) else { return false };
    field.names.iter().take(32).position(|name| *name == c.symbol(2)).is_some_and(|k| field.bits >> k & 1 == 1)
}

fn set(s: &mut Session, c: &Call) -> Act {
    let object = own_if_unset(c, 0);
    let state = &mut s.scripts.state.bits;
    let part = part_of(state, object, c);
    let Some(field) = state.fields.get_mut(&(object, part)) else { return Act::Done };
    let k = match c.symbol(2) {
        Event::NOBODY | 0 => usize::try_from(c.int(3)).ok(),
        name => field.names.iter().position(|n| *n == name),
    };
    let Some((k, name)) = k.and_then(|k| Some((k, *field.names.get(k)?))) else { return Act::Done };
    let (on, before) = (c.flag(4), field.bits);
    field.bits = if on { before | 1 << k } else { before & !(1 << k) };
    let after = field.bits;
    if after == before {
        return Act::Done;
    }
    if (before == u32::MAX) != (after == u32::MAX) {
        let event = if after == u32::MAX { ALL_SET } else { NOT_ALL_SET };
        s.tell_scripts(Event { module: part, ..Event::about(event, object) });
    }
    let event = symbol_after(name, if on { "_bit_enabled" } else { "_bit_disabled" });
    s.pass_to_scripts(Event::about(event, object));
    Act::Done
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_named_bit_is_read() {
        const OBJECT: u64 = 0x3b1f_66d0_9ac4_7e25;
        let mut s = match_with(&[(0, 0)]);
        let bits = &mut s.scripts.state.bits;
        bits.first.insert(OBJECT, 9);
        bits.fields.insert((OBJECT, 9), Field { bits: 0b10, names: [symbol("red"), symbol("blue")].into() });
        let asked = |name| format!(r#"{{"actor": {{"a": "{OBJECT:016x}"}}, "bitname": {{"s": "{:016x}"}}}}"#, symbol(name));
        let got = ["red", "blue", "green"].map(|name| super::super::steps_players::tests::answers(&mut s, &[("BitFieldGetBitExpression", "output", &asked(name))])[0]);
        assert_eq!(got, [false, true, false].map(Value::Flag));
    }

    use super::super::steps_players::tests::{match_with, run};
    use super::*;

    /// Guards the names of the events: scripts hear a bit only by them.
    #[test]
    fn a_bit_is_heard_by_its_name_and_once() {
        let mut s = match_with(&[(0, 0)]);
        let names = [symbol("left"), symbol("right")];
        let field = Field { bits: !3, names: names.into() };
        s.scripts.state.bits.fields.insert((7, 8), field);
        s.scripts.state.bits.first.insert(7, 8);
        let mut set = |bit: &str, on: bool| {
            run(&mut s, "BitFieldSetBitNode", &format!(r#"{{"actor": {{"a": "0000000000000007"}}, {bit}, "enable": {{"b": {on}}}}}"#));
            s.scripts.state.bits.fields[&(7, 8)].bits
        };
        let left = format!(r#""bitname": {{"s": "{:016x}"}}"#, names[0]);
        assert_eq!([set(&left, true), set(&left, true), set(r#""bitindex": {"i": 1}"#, true)], [!2, !2, !0]);
        assert_eq!([set(r#""bitindex": {"i": 2}"#, false), set(&left, false)], [!0, !1], "a bit without a name can't change");
        assert_eq!(symbol_after(symbol("left"), "_bit_enabled"), symbol("left_bit_enabled"));
    }
}
