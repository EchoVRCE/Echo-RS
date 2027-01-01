//! Script states, as `CScriptStateStackCS` of the game has them.

use std::sync::Arc;

use echo_script::{Act, Call, Host, HostStep, Limits, Map, Program, Row, Value};

const TICK: i64 = 10_000;

#[derive(Default)]
struct Server {
    said: Vec<i32>,
}

impl Host for Server {
    fn steps() -> &'static [HostStep<Self>] {
        const {
            &[HostStep::act("Say", &["n"], |server: &mut Server, call: &Call| {
                server.said.push(call.int(0));
                Act::Done
            })]
        }
    }
}

fn say(n: i32) -> String {
    format!(r#"{{"id":"{:x}","do":"Say","in":{{"n":{{"i":{n}}}}},"next":[]}}"#, 0x100 + n)
}

/// Two states of component 9 on object 1. "a" says 1 to 5 as it begins, ends, goes on, is covered and comes back; "b" 11
/// to 13, the first only after a tenth of a second. `steps` begin with the level, as steps 8 and on.
fn owner(steps: &str) -> String {
    let functions: Vec<_> = (0..8).map(|k| format!(r#"{{"hash":"{:016x}","step":{k}}}"#, 0xf0 + k)).collect();
    let late = r#"{"id":"20","do":"DelayNode","in":{"time":{"r":0.1}},"next":[8]}"#;
    let does = [say(1), say(2), say(3), say(4), say(5), late.into(), say(12), say(13), say(11)];
    format!(
        r#"{{"program":1,"name":"states","starts":[{{"on":"start","step":9}}],"steps":[{},{steps}],"values":[],
        "functions":[{}],
        "states":[
          {{"stack":"0000000000000009","name":"000000000000000a","enter":0,"exit":1,"update":2,"pause":3,"resume":4}},
          {{"stack":"0000000000000009","name":"000000000000000b","enter":5,"exit":6,"update":7}}]}}"#,
        does.join(","),
        functions.join(","),
    )
}

fn change(id: &str, step: &str, inputs: &str, next: i32) -> String {
    format!(r#"{{"id":"{id}","do":"{step}","in":{{{inputs}}},"next":[{next}]}}"#)
}

fn play(texts: &[String], frames: i64) -> (Map<Server>, Vec<i32>) {
    let row = |(k, text): (usize, &String)| {
        let program = Program::load(text, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
        Row::new(Arc::new(program), 1 + k as u64, 9 + k as u64)
    };
    let rows = texts.iter().enumerate().map(row).collect();
    let mut map = Map::new(rows, 7, Limits::default()).unwrap();
    let mut server = Server::default();
    for n in 1..=frames {
        assert_eq!(map.frame(n * TICK, &mut server), None);
    }
    (map, server.said)
}

/// Guards the order in which a stack's functions run, and that a step waits until they have ended.
#[test]
fn a_state_is_covered_and_comes_back() {
    let steps = [
        change("1", "TransitionStateNode", r#""statename":{"s":"000000000000000a"}"#, 10),
        change("2", "PushScriptStateNode", r#""statename":{"s":"000000000000000b"}"#, 11),
        change("3", "PopScriptStateNode", r#""statename":{"s":"000000000000000a"}"#, 12),
        change("4", "PopScriptStateNode", r#""statename":{"s":"000000000000000b"}"#, 13),
        say(99),
    ];
    let (map, said) = play(&[owner(&steps.join(","))], 40);
    assert_eq!(said[..6], [1, 4, 11, 12, 5, 99], "the first Pop expects another state and does nothing");
    assert!(said.len() > 20 && said[6..].iter().all(|n| *n == 3), "from then on the state goes on in every frame: {said:?}");
    assert_eq!(map.variable(0, "(state)"), Value::Symbol(0xa));
}

/// Guards that a script's own list begins only when another script runs it, that it can be stopped and run again, and
/// that a sub script gets its caller's objects and is waited for.
#[test]
fn a_script_runs_stops_and_waits_for_another() {
    let on = r#""actor":{"a":"0000000000000002"},"script":{"s":"000000000000000a"}"#;
    let sub = r#""component":{"s":"000000000000000a"},"actorname":{"a":"0000000000000002"},"condition":{"b":true}"#;
    let wait = |id: u32, next: i32| format!(r#"{{"id":"{id}","do":"DelayNode","in":{{"time":{{"r":0.1}}}},"next":[{next}]}}"#);
    let steps = [
        wait(1, 1),
        change("2", "RunScriptNode", on, 2),
        wait(3, 3),
        change("4", "StopScriptNode", on, 4),
        wait(5, 5),
        change("6", "SubScriptNode", sub, 6),
        say(50),
    ];
    let caller = format!(
        r#"{{"program":1,"name":"caller","starts":[{{"on":"start","step":0}}],"steps":[{}],
        "vars":[{{"name":"who","type":"actor","hash":"00000000000000a1","start":"0000000000000007"}}],"values":[]}}"#,
        steps.join(","),
    );
    // It says 1 at once and 2 after 0.15 s: later than the first Stop.
    let late = r#"{"id":"8","do":"DelayNode","in":{"time":{"r":0.15}},"next":[2]}"#;
    let said_first = r#"{"id":"9","do":"Say","in":{"n":{"i":1}},"next":[1]}"#;
    let called = format!(
        r#"{{"program":1,"name":"called","starts":[],"run":[{{"step":0}}],"steps":[{said_first},{late},{}],
        "vars":[{{"name":"who","type":"actor","hash":"00000000000000a1"}}],"values":[]}}"#,
        say(2),
    );
    let (map, said) = play(&[caller, called], 60);
    assert_eq!(said, [1, 1, 2, 50], "stopped before its first 2; then the caller waits for the whole of it");
    assert_eq!(map.variable(1, "who"), Value::Symbol(7));
}

/// Guards that a script is found by the name of its part as well as by its hash, and so are its events.
#[test]
fn a_script_goes_by_the_name_of_its_part() {
    let on = r#""actor":{"a":"0000000000000002"},"script":{"s":"00000000000000f1"}"#;
    let caller = format!(r#"{{"program":1,"name":"caller","starts":[{{"on":"start","step":0}}],"steps":[{}],"vars":[],"values":[]}}"#, [change("1", "RunScriptNode", on, 1), say(50)].join(","));
    let sends = r#"{"id":"3","do":"SendEventNode","in":{"name":{"s":"00000000000000e1"}},"next":[]}"#;
    let hears = |part: &str, step: u32| format!(r#"{{"on":"event","event":"00000000000000e1","component":{{"s":"{part}"}},"step":{step}}}"#);
    let called = format!(
        r#"{{"program":1,"name":"called","starts":[{},{}],"run":[{{"step":0}}],"steps":[{sends},{},{}],"vars":[],"values":[]}}"#,
        hears("00000000000000f1", 1), hears("00000000000000f2", 2), say(1), say(2),
    );
    let load = |text: &str| Arc::new(Program::load(text, &Limits::default()).unwrap());
    let rows = vec![Row::new(load(&caller), 1, 9), Row::new(load(&called), 2, 10).part(0xf1)];
    let (mut map, mut server) = (Map::new(rows, 7, Limits::default()).unwrap(), Server::default());
    (1..5).for_each(|n| assert_eq!(map.frame(n * TICK, &mut server), None));
    assert_eq!(server.said, [50, 1]);
}

/// Guards changes from another object's script, and that only one at a time changes a stack.
#[test]
fn another_script_changes_the_state_and_asks_for_it() {
    let on = r#""actor":{"a":"0000000000000001"},"componentname":{"s":"0000000000000009"}"#;
    let to = |state: &str, more: &str| format!(r#"{on},"statename":{{"s":"000000000000000{state}"}}{more}"#);
    let asked = r#"{"actor":{"a":"0000000000000001"},"component":{"s":"0000000000000009"}}"#;
    let steps = [
        change("1", "FullTransitionStateNode", &to("b", ""), 3),
        r#"{"id":"2","do":"DelayNode","in":{"time":{"r":0.05}},"next":[2]}"#.into(),
        r#"{"id":"3","do":"SetVariable","var":0,"in":{"value":{"x":1}},"next":[4]}"#.into(),
        change("4", "TransitionStateNode", &to("a", r#","expectedstatename":{"s":"000000000000000b"}"#), 5),
        change("5", "TransitionStateNode", &to("a", ""), 6),
        r#"{"id":"6","do":"SetVariable","var":1,"in":{"value":{"x":0}},"next":[]}"#.into(),
        r#"{"id":"7","do":"SetVariable","var":2,"in":{"value":{"b":true}},"next":[]}"#.into(),
    ];
    let other = format!(
        r#"{{"program":1,"name":"other","starts":[{{"on":"start","step":0}},{{"on":"start","step":1}}],"steps":[{}],
        "vars":[{{"name":"busy","type":"flag"}},{{"name":"after","type":"symbol"}},{{"name":"skipped","type":"flag"}}],
        "values":[["ask","CurrentStateExpression","output",{asked}],["ask","IsStateTransitioningExpression","output",{asked}]]}}"#,
        steps.join(","),
    );
    let (map, said) = play(&[owner(&say(98)), other], 60);
    assert_eq!(said[..4], [98, 11, 12, 1], "'b' begins, ends and makes room for 'a'");
    assert_eq!(map.variable(1, "busy"), Value::Flag(true), "'b' was still beginning");
    assert_eq!(map.variable(1, "skipped"), Value::Flag(true), "a second change meanwhile doesn't wait");
    assert_eq!(map.variable(1, "after"), Value::Symbol(0xa));
}
