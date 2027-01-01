//! Small steps any script may use: prints, the value an event brought, sines, and what the server knows of an account
//! service it doesn't have. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Text, Value};

use super::steps_maths::lanes;
use super::steps_objects::{four, numbers};
use super::*;

pub fn steps() -> Vec<HostStep<Session>> {
    const CONFIG: &[&str] = &["type", "key", "defval"];
    let mut rows = vec![
        // The game writes the value in its log and hands it on. Here it is only handed on: any map could fill the log.
        HostStep::ask("PrintActorExpression", "value_out", &["scriptactor", "message"], |_, c| Value::Symbol(c.symbol(0))),
        HostStep::ask_text("PrintStringExpression", "output", &["input", "message"], |_, c| Text::new(c.text(0))),
        HostStep::ask("PrintReal2Expression", "output", PRINT_PAIR, |_, c| {
            let [x, y] = pair(c, 0);
            Value::Vector([x, y, 0.0, 0.0])
        }),
        HostStep::ask("PrintReal2Expression", "output.x", PRINT_PAIR, |_, c| Value::Real(pair(c, 0)[0])),
        HostStep::ask("PrintReal2Expression", "output.y", PRINT_PAIR, |_, c| Value::Real(pair(c, 0)[1])),
        // These hold their thread up for as long as the game shows them.
        HostStep::act("DebugPrintReal2Node", &["duration"], shown),
        HostStep::act("DebugPrintReal4Node", &["duration"], shown),
        // The first value of the event that began the thread.
        HostStep::ask("ThreadUserDataExpression", "symval", &[], |_, c| Value::Symbol(c.sender)),
        HostStep::ask("ThreadUserDataExpression", "intval", &[], |_, c| Value::Int(c.sender as i32)),
        HostStep::ask("SinDegreesExpression", "output", ANGLE, |_, c| Value::Real(angle(c).sin())),
        HostStep::ask("CosDegreesExpression", "output", ANGLE, |_, c| Value::Real(angle(c).cos())),
        // Without the service's files the game answers the same: nothing there, and the value the script brought.
        HostStep::ask("R15NetConfigIntExpression", "exists", CONFIG, |_, _| Value::Flag(false)),
        HostStep::ask("R15NetConfigIntExpression", "output", CONFIG, |_, c| Value::Int(c.int(2))),
        HostStep::ask("R15NetConfigStringExpression", "exists", CONFIG, |_, _| Value::Flag(false)),
        HostStep::ask_text("R15NetConfigStringExpression", "output", CONFIG, |_, c| Text::new(c.text(2))),
        HostStep::ask("R15NetConfigExpression", "received", &["type"], |_, _| Value::Flag(false)),
        HostStep::ask("R15NetConfigExpression", "refreshing", &["type"], |_, _| Value::Flag(false)),
        HostStep::ask_text("R15NetConfigExpression", "id", &["type"], |_, _| Text::EMPTY),
        HostStep::ask("R15NetConfigFlagExpression", "exists", CONFIG, |_, _| Value::Flag(false)),
        HostStep::ask("R15NetConfigFlagExpression", "output", CONFIG, |_, c| Value::Flag(c.flag(2))),
        HostStep::ask("R15NetConfigRealExpression", "exists", CONFIG, |_, _| Value::Flag(false)),
        HostStep::ask("R15NetConfigRealExpression", "output", CONFIG, |_, c| Value::Real(c.real(2))),
        HostStep::ask("R15NetConfigSymbolExpression", "exists", CONFIG, |_, _| Value::Flag(false)),
        HostStep::ask("R15NetConfigSymbolExpression", "output", CONFIG, |_, c| Value::Symbol(c.symbol(2))),
    ];
    rows.extend(numbers!("PrintReal3Expression", "output", PRINT_THREE, |_: &mut Session, c: &Call| lanes::<3>(c, 0)));
    rows.extend(numbers!("PrintReal4Expression", "output", PRINT_FOUR, |_: &mut Session, c: &Call| lanes::<4>(c, 0), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows
}

fn shown(_: &mut Session, c: &Call) -> Act {
    let left = (f64::from(c.real(0)) * 1e6) as i64 - c.in_step_us;
    if left > 0 { Act::Until(c.now_us.saturating_add(left)) } else { Act::Done }
}

const PRINT_PAIR: &[&str] = &["input", "input.x", "input.y", "message"];
const PRINT_THREE: &[&str] = &["input", "input.x", "input.y", "input.z", "message"];
const PRINT_FOUR: &[&str] = &["input", "input.x", "input.y", "input.z", "input.w", "message"];
const ANGLE: &[&str] = &["input", "indegrees"];

/// Two numbers, given as one input or as the two after it.
fn pair(c: &Call, k: usize) -> [f32; 2] {
    match c.input(k) {
        Value::Vector([x, y, ..]) => [x, y],
        _ => [c.real(k + 1), c.real(k + 2)],
    }
}

/// In radians. Degrees, unless the script says otherwise.
fn angle(c: &Call) -> f32 {
    let in_radians = matches!(c.input(1), Value::Flag(false));
    if in_radians { c.real(0) } else { c.real(0).to_radians() }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with};
    use super::*;

    #[test]
    fn prints_hand_on_and_missing_files_give_the_scripts_own_value() {
        let mut s = match_with(&[(0, 0)]);
        let got = answers(
            &mut s,
            &[
                ("PrintReal2Expression", "output.y", r#"{"input": {"v": [3, 4]}}"#),
                ("SinDegreesExpression", "output", r#"{"input": {"r": 30.0}}"#),
                ("CosDegreesExpression", "output", r#"{"input": {"r": 0.0}, "indegrees": {"b": false}}"#),
                ("R15NetConfigIntExpression", "output", r#"{"defval": {"i": 7}}"#),
                ("R15NetConfigIntExpression", "exists", r#"{"defval": {"i": 7}}"#),
                ("R15NetLobbyMemberFlagExpression", "output", r#"{"defval": {"b": true}}"#),
            ],
        );
        assert_eq!(got[0], Value::Real(4.0));
        assert!((got[1].real() - 0.5).abs() < 1e-5);
        assert_eq!(got[2..], [Value::Real(1.0), Value::Int(7), Value::Flag(false), Value::Flag(true)]);
        let own = r#"{"defval": {"r": 2.5}}"#;
        let got = answers(
            &mut s,
            &[
                ("PrintReal3Expression", "real output.z", r#"{"input": {"v": [1.0, 2.0, 3.0]}}"#),
                ("PrintReal4Expression", "real output.w", r#"{"input.w": {"r": 4.0}}"#),
                ("R15NetConfigRealExpression", "real output", own),
                ("R15NetConfigRealExpression", "exists", own),
                ("R15NetConfigFlagExpression", "output", r#"{"defval": {"b": true}}"#),
                ("R15NetConfigSymbolExpression", "symbol output", r#"{"defval": {"s": "00000000000000aa"}}"#),
            ],
        );
        assert_eq!(got, [Value::Real(3.0), Value::Real(4.0), Value::Real(2.5), Value::Flag(false), Value::Flag(true), Value::Symbol(0xaa)]);
    }

    #[test]
    fn a_debug_print_holds_its_thread_up() {
        use echo_script::{Limits, Map, Program, Row};

        let program = r#"{"program": 1, "name": "t", "threads": 4, "vars": [{"name": "v", "type": "int", "hash": "0000000000000001"}],
            "starts": [{"on": "start", "step": 0}], "functions": [], "values": [], "needs": ["DebugPrintReal2Node"], "steps": [
            {"id": "1", "do": "DebugPrintReal2Node", "in": {"duration": {"r": 0.5}}, "next": [1]},
            {"id": "2", "do": "SetVariable", "var": 0, "in": {"value": {"i": 1}}, "next": []}]}"#;
        let program = Program::<Session>::load(program, &Limits::default()).unwrap();
        let mut s = match_with(&[(0, 0)]);
        let mut map = Map::new(vec![Row::new(Arc::new(program), 7, 8)], 1, Limits::default()).unwrap();
        let mut at = |ms: i64| {
            map.frame(ms * 1000, &mut s);
            assert_eq!(map.fault(0), None);
            map.variable(0, "v")
        };
        assert_eq!([at(8), at(400), at(500), at(516)], [0, 0, 0, 1].map(Value::Int));
    }
}
