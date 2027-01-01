//! "Select ... by ...": the output beside the first entry of a list that equals the input. (See `scripts` for how these
//! files work.) They only work something out from their inputs. The editor turns a choice between plain values into simpler
//! operations where it can; the others come here.

use echo_script::{Call, HostStep, Value};

use super::steps_maths::equal;
use super::steps_objects::{four, numbers};
use super::*;

const ENTRIES: usize = 16;

// Where the inputs are, in the order of `inputs`.
const TYPE: usize = 0;
/// By type: the input that is looked for, how many entries count, and the first entry.
const ASKED: usize = 1;
const USED: usize = 4;
const LISTS: usize = 7;
const DEFAULT: usize = LISTS + 3 * ENTRIES;

/// A choice is by whole numbers, symbols or numbers, which `inputtype` says as 0, 1 or 2.
const TYPES: [&str; 3] = ["int", "symbol", "real"];

/// Made once, when the server puts its steps together.
fn inputs(letters: &[&str]) -> &'static [&'static str] {
    let mut names = vec!["inputtype".to_owned()];
    names.extend(TYPES.map(|t| format!("{t}input")));
    names.extend(TYPES.map(|t| format!("{t}array_used")));
    names.extend(TYPES.iter().flat_map(|t| (0..ENTRIES).map(move |k| format!("{t}array_{k}_value"))));
    let mut output = |name: String| {
        names.extend(letters.iter().map(|l| format!("{name}.{l}")));
        names.push(name);
    };
    output("dflt".to_owned());
    for k in 0..ENTRIES {
        output(format!("outputarray_{k}_value"));
    }
    // What the game's own form has besides.
    names.extend(["outputarray_used", "outputarray_padding", "intarray_padding", "symbolarray_padding", "realarray_padding"].map(str::to_owned));
    let names: Vec<&'static str> = names.into_iter().map(|n| &*Box::leak(n.into_boxed_str())).collect();
    names.leak()
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![HostStep::ask("SelectRealExpression", "output", inputs(&[]), |_, c| Value::Real(c.real(chosen(c, 0))))];
    rows.extend(numbers!("SelectReal2Expression", "output", inputs(&["x", "y"]), |_: &mut Session, c: &Call| output::<2>(c), 0 "x", 1 "y"));
    rows.extend(numbers!("SelectReal3Expression", "output", inputs(&["x", "y", "z"]), |_: &mut Session, c: &Call| output::<3>(c)));
    rows.extend(numbers!("SelectReal4Expression", "output", inputs(&["x", "y", "z", "w"]), |_: &mut Session, c: &Call| output::<4>(c), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows
}

/// The input that holds the chosen output, each of which has `letters` inputs of its own before it.
fn chosen(c: &Call, letters: usize) -> usize {
    let first = DEFAULT + letters;
    let Some(kind) = usize::try_from(c.int(TYPE)).ok().filter(|k| *k < TYPES.len()) else { return first };
    let used = usize::try_from(c.int(USED + kind)).unwrap_or(0).min(ENTRIES);
    let asked = ASKED + kind;
    let list = LISTS + kind * ENTRIES;
    let found = (0..used).find(|k| match kind {
        0 => c.int(list + k) == c.int(asked),
        1 => c.symbol(list + k) == c.symbol(asked),
        _ => equal(c.real(list + k), c.real(asked)) != 0.0,
    });
    found.map_or(first, |k| first + (k + 1) * (letters + 1))
}

fn output<const N: usize>(c: &Call) -> [f32; 4] {
    let whole = chosen(c, N);
    four(&match c.input(whole) {
        Value::Vector(v) => std::array::from_fn(|k| v[k]),
        _ => std::array::from_fn::<f32, N, _>(|k| c.real(whole - N + k)),
    })
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with};
    use super::*;

    #[test]
    fn the_first_equal_entry_gives_the_output() {
        let mut s = match_with(&[]);
        let by_int = |n: i32| {
            format!(
                r#"{{"intinput": {{"i": {n}}}, "intarray_used": {{"i": 3}}, "intarray_0_value": {{"i": 5}}, "intarray_1_value": {{"i": 7}}, "intarray_2_value": {{"i": 7}},
                "intarray_3_value": {{"i": 9}}, "outputarray_1_value.y": {{"r": 1.5}}, "outputarray_2_value.y": {{"r": 2.5}}, "outputarray_3_value.y": {{"r": 3.5}}, "dflt.y": {{"r": 8.0}}}}"#
            )
        };
        let by_symbol = r#"{"inputtype": {"i": 1}, "symbolinput": {"s": "00000000000000aa"}, "symbolarray_used": {"i": 1}, "symbolarray_0_value": {"s": "00000000000000aa"},
            "outputarray_0_value": {"v": [1.0, 2.0, 3.0, 4.0]}}"#;
        let by_real = r#"{"inputtype": {"i": 2}, "realinput": {"r": 0.5}, "realarray_used": {"i": 16}, "realarray_15_value": {"r": 0.5}, "outputarray_15_value": {"r": 6.0}}"#;
        let got = answers(
            &mut s,
            &[
                ("SelectReal3Expression", "real output.y", &by_int(7)),
                ("SelectReal2Expression", "real output.y", &by_int(9)),
                ("SelectReal4Expression", "real output.w", by_symbol),
                ("SelectRealExpression", "real output", by_real),
            ],
        );
        assert_eq!(got, [1.5, 8.0, 4.0, 6.0].map(Value::Real));
    }
}
