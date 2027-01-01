//! Programs that mean harm. Each test guards one limit and fails without it. Work is counted, not timed, so a busy
//! computer changes nothing; only what could hang has a time limit.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice
)]

use std::sync::{Arc, mpsc};
use std::time::Duration;

use echo_script::{
    Act, Call, End, Event, Host, HostStep, Limits, Map, ProblemKind, Program, Row, Text, Value,
};

const TICK: i64 = 1_000_000 / 120;
const E1: u64 = 0xe1;
/// A step may go over the limit by what it costs itself, never by more.
const MOST_WORK: u32 = 300_000 + 25_000 + 5_000;

/// A server that writes down what it is told, and whose clock runs by the questions it is asked.
#[derive(Default)]
struct Server {
    said: Vec<String>,
    asked: u32,
    /// Its time is used up after so many questions in one frame.
    patience: Option<u32>,
    extra: u32,
    /// What "Shown" answers, and how often that has changed.
    shown: (bool, u64),
}

impl Host for Server {
    fn steps() -> &'static [HostStep<Self>] {
        const {
            &[
                HostStep::act("Say", &["n", "text"], Server::say),
                HostStep::act("Full", &[], |_, _| Act::Dropped),
                HostStep::act("Unsent", &[], |_, _| Act::NotSent),
                HostStep::ask("Count", "out", &["n"], |server, call| {
                    let before = server.said.len() as i32;
                    server.said.push(call.int(0).to_string());
                    Value::Int(before)
                }),
                HostStep::act("Pair", &["a", "b"], |server, call| {
                    server
                        .said
                        .push(format!("pair {} {}", call.int(0), call.int(1)));
                    Act::Done
                }),
                HostStep::act("Tell", &["name"], |_, _| Act::Done).tells(0),
                HostStep::act("Search", &["units"], |server, call| {
                    server.asked += 1;
                    server.extra = call.int(0) as u32;
                    Act::Done
                }),
                HostStep::ask("Found", "out", &["units"], |server, call| {
                    server.asked += 1;
                    server.extra = call.int(0) as u32;
                    Value::Flag(true)
                }),
                HostStep::ask("Number", "out", &["n"], Server::number),
                HostStep::ask("Slow", "out", &["n"], |server, call| {
                    server.extra = 1_100;
                    server.number(call)
                }),
                HostStep::ask_text("Name", "out", &[], |_, _| Text::new("a name")),
                HostStep::ask("Shown", "out", &[], |server: &mut Server, _| {
                    server.asked += 1;
                    Value::Flag(server.shown.0)
                })
                .reads(&[3]),
            ]
        }
    }

    fn out_of_time(&mut self) -> bool {
        self.patience.is_some_and(|most| self.asked > most)
    }

    fn extra_work(&mut self) -> u32 {
        std::mem::take(&mut self.extra)
    }

    fn version(&mut self, source: u8) -> u64 {
        if source == 3 { self.shown.1 } else { 0 }
    }
}

impl Server {
    fn say(&mut self, call: &Call) -> Act {
        self.said.push(format!("{}{}", call.int(0), call.text(1)));
        Act::Done
    }

    fn number(&mut self, call: &Call) -> Value {
        self.asked += 1;
        Value::Int(call.int(0))
    }
}

fn load(text: &str) -> Result<Program<Server>, Vec<echo_script::Problem>> {
    Program::load(text, &Limits::default())
}

/// A program from its parts; the first step begins with the level unless `starts` says something else.
fn program(starts: &str, steps: &str, values: &str, more: &str) -> String {
    let starts = if starts.is_empty() {
        r#"{"on":"start","step":0}"#
    } else {
        starts
    };
    format!(
        r#"{{"program":1,"name":"bad","threads":1024,"starts":[{starts}],"steps":[{steps}],"values":[{values}]{more}}}"#
    )
}

struct Game {
    map: Map<Server>,
    server: Server,
    now: i64,
    most_work: u32,
}

impl Game {
    fn new(texts: &[String], limits: Limits) -> Game {
        let row = |(k, text): (usize, &String)| {
            let program = load(text).unwrap_or_else(|p| panic!("{p:?}"));
            Row::new(Arc::new(program), 100 + k as u64, 200 + k as u64)
        };
        let map = Map::new(texts.iter().enumerate().map(row).collect(), 7, limits).unwrap();
        Game {
            map,
            server: Server::default(),
            now: 0,
            most_work: 0,
        }
    }

    fn one(text: String) -> Game {
        Game::new(&[text], Limits::default())
    }

    fn frame(&mut self) -> Option<End> {
        self.now += TICK;
        self.server.asked = 0;
        let end = self.map.frame(self.now, &mut self.server);
        self.most_work = self.most_work.max(self.map.work());
        assert!(
            self.map.work() <= MOST_WORK,
            "{} units in one frame",
            self.map.work()
        );
        end
    }

    /// Frames until the match ends, at most `most`.
    fn play(&mut self, most: usize) -> Option<(usize, End)> {
        (1..=most).find_map(|n| self.frame().map(|end| (n, end)))
    }
}

/// Fails instead of hanging. The stack is a quarter of what a small server thread has.
fn on_small_stack(seconds: u64, test: impl FnOnce() + Send + 'static) {
    let (done, wait) = mpsc::channel();
    let run = move || {
        test();
        let _ = done.send(());
    };
    std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(run)
        .unwrap();
    assert_eq!(
        wait.recv_timeout(Duration::from_secs(seconds)),
        Ok(()),
        "it failed or never came back"
    );
}

#[test]
fn broken_files_are_refused_with_the_right_code() {
    use ProblemKind::{BadScript, NeedsStep, NotJson, TooBig};
    let step = |s: &str| program("", s, "", "");
    let value = |v: &str| program("", r#"{"id":"1","do":"End"}"#, v, "");
    let start = |s: &str| program(s, r#"{"id":"1","do":"End"}"#, "", "");
    let input = |i: &str| step(&format!(r#"{{"id":"1","do":"Say","in":{{"n":{i}}}}}"#));
    let many = |n: usize, row: &str| vec![row; n].join(",");
    let cases = [
        ("nothing", String::new(), NotJson),
        (
            "a key twice",
            r#"{"program":1,"program":1}"#.into(),
            NotJson,
        ),
        (
            "a key twice, once escaped",
            r#"{"program":1,"\u0070rogram":1}"#.into(),
            NotJson,
        ),
        ("too deep", "[".repeat(900_000), TooBig),
        (
            "too many parts",
            format!("[{}]", many(250_001, "0")),
            TooBig,
        ),
        ("too long", format!("\"{}\"", "a".repeat(1 << 20)), TooBig),
        ("a list instead of a program", "[1,2]".into(), BadScript),
        (
            "steps that are a number",
            r#"{"program":1,"steps":5}"#.into(),
            BadScript,
        ),
        ("a step that is a text", step(r#""End""#), BadScript),
        (
            "exits that are an object",
            step(r#"{"id":"1","do":"End","next":{}}"#),
            BadScript,
        ),
        (
            "inputs that are a list",
            step(r#"{"id":"1","do":"Say","in":[1]}"#),
            BadScript,
        ),
        (
            "operator inputs that are a list",
            value(r#"["op","Not",[1]]"#),
            BadScript,
        ),
        ("too many steps", step(&many(16_385, "{}")), TooBig),
        ("no thread", r#"{"program":1,"threads":0}"#.into(), TooBig),
        (
            "a thread too many",
            r#"{"program":1,"threads":1025}"#.into(),
            TooBig,
        ),
        (
            "less than no thread",
            r#"{"program":1,"threads":-1}"#.into(),
            TooBig,
        ),
        (
            "endlessly many threads",
            r#"{"program":1,"threads":1e300}"#.into(),
            TooBig,
        ),
        (
            "a jump past the end",
            step(r#"{"id":"1","do":"End","next":[1]}"#),
            BadScript,
        ),
        (
            "a jump to -2",
            step(r#"{"id":"1","do":"End","next":[-2]}"#),
            BadScript,
        ),
        (
            "a jump to one and a half",
            step(r#"{"id":"1","do":"End","next":[0.5]}"#),
            BadScript,
        ),
        (
            "two steps with one id",
            step(r#"{"id":"1","do":"End"},{"id":"1","do":"End"}"#),
            BadScript,
        ),
        (
            "a value that uses itself",
            value(r#"["op","Not",{"value":{"x":0}}]"#),
            BadScript,
        ),
        (
            "a circle of values",
            value(r#"["lane",1,0],["lane",0,0]"#),
            BadScript,
        ),
        ("no such variable", value(r#"["var",0]"#), BadScript),
        (
            "input 13 of a function",
            value(r#"["param",12]"#),
            BadScript,
        ),
        (
            "number 5 of a vector",
            value(r#"["param",0],["lane",0,4]"#),
            BadScript,
        ),
        (
            "the result of no call",
            value(r#"["out","1",0]"#),
            BadScript,
        ),
        (
            "no such operator",
            value(r#"["op","Explode",{}]"#),
            BadScript,
        ),
        (
            "no such input of an operator",
            value(r#"["op","Not",{"b":{"i":1}}]"#),
            BadScript,
        ),
        (
            "no such function",
            step(r#"{"id":"1","do":"CallFunction","fn":0}"#),
            BadScript,
        ),
        (
            "a shuffle with 31 exits",
            step(&format!(
                r#"{{"id":"1","do":"Shuffle","next":[{}]}}"#,
                many(31, "0")
            )),
            BadScript,
        ),
        (
            "a clip of more than an hour",
            step(r#"{"id":"1","do":"PlayTimeline","clips":[[0,3600001,0]]}"#),
            BadScript,
        ),
        (
            "a text of 64 bytes",
            input(&format!(r#"{{"t":"{}"}}"#, "a".repeat(64))),
            BadScript,
        ),
        (
            "an integer past 32 bits",
            input(r#"{"i":2147483648}"#),
            BadScript,
        ),
        ("a real past 32 bits", input(r#"{"r":1e39}"#), BadScript),
        ("a text for a number", input(r#"{"i":"5"}"#), BadScript),
        (
            "two kinds in one input",
            input(r#"{"i":5,"r":5}"#),
            BadScript,
        ),
        (
            "a start that leads nowhere",
            start(r#"{"on":"start","step":-1}"#),
            BadScript,
        ),
        (
            "a limit that is a flag",
            start(r#"{"on":"event","event":"0000000000000001","step":0,"limit":{"b":true}}"#),
            BadScript,
        ),
        (
            "once that is a number",
            start(r#"{"on":"event","event":"0000000000000001","step":0,"once":{"i":1}}"#),
            BadScript,
        ),
        (
            "a step the server lacks",
            step(r#"{"id":"1","do":"Fly"}"#),
            NeedsStep,
        ),
        (
            "an input the server doesn't know",
            step(r#"{"id":"1","do":"Say","in":{"loud":{"b":true}}}"#),
            NeedsStep,
        ),
    ];
    for (what, text, kind) in cases {
        match load(&text) {
            Ok(_) => panic!("{what}: loaded"),
            Err(problems) => assert_eq!(problems[0].kind, kind, "{what}: {}", problems[0]),
        }
    }
    assert!(load(&input(&format!(r#"{{"t":"{}"}}"#, "a".repeat(63)))).is_ok());
}

#[test]
fn a_file_cut_anywhere_is_refused() {
    let whole = include_str!("../examples/king_of_the_hill.json").trim_end();
    for end in (0..whole.len()).filter(|n| whole.is_char_boundary(*n)) {
        assert!(
            matches!(&Program::<Server>::load(&whole[..end], &Limits::default()), Err(p) if p[0].kind == ProblemKind::NotJson)
        );
    }
}

#[test]
fn all_missing_steps_are_named_at_once_but_never_endlessly() {
    let steps = |n: usize| {
        (0..n)
            .map(|k| format!(r#"{{"id":"{k}","do":"Fly{k}"}}"#))
            .collect::<Vec<_>>()
            .join(",")
    };
    let problems = load(&program("", &steps(300), "", "")).err().unwrap();
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].text.contains("Fly0 (step 0)")
            && problems[0].text.contains("Fly299 (step 299)")
    );
    let problems = load(&program("", &steps(16_000), "", "")).err().unwrap();
    assert!(problems[0].text.len() < 100_000 && problems[0].text.ends_with("and more"));

    let trying = Limits {
        allow_missing_steps: true,
        ..Limits::default()
    };
    let loaded = Program::<Server>::load(&program("", &steps(3), "", ""), &trying)
        .unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(loaded.missing_steps().len(), 3);
}

/// Looking through all keys of the file for each value would take 2.5 billion comparisons.
#[test]
fn many_unknown_keys_dont_make_loading_slow() {
    on_small_stack(4, || {
        let junk: Vec<String> = (0..70_000).map(|k| format!(r#""{k:x}":0"#)).collect();
        let values = vec![r#"["param",0]"#; 32_768].join(",");
        let text = format!(r#"{{{},"program":1,"values":[{values}]}}"#, junk.join(","));
        assert!(text.len() < 1 << 20 && load(&text).is_ok());
    });
}

#[test]
fn an_endless_script_is_stopped_and_named() {
    on_small_stack(60, || {
        let ring = program(
            "",
            r#"{"id":"left","do":"Toggle","next":[1,1]},{"id":"right","do":"Toggle","next":[0,0]}"#,
            "",
            "",
        );
        let mut game = Game::one(ring);
        assert_eq!(game.play(20), Some((10, End::Script(0))));
        assert!(game.most_work <= 200_005);
        assert!(
            game.map
                .fault(0)
                .unwrap()
                .contains("too much work in one frame, at step")
        );
        // Loops, calls, forks and events to itself, each without an end.
        for (steps, more) in [
            (
                r#"{"id":"1","do":"ForLoop","in":{"count":{"i":2147483647}},"next":[1,-1]},{"id":"2","do":"End"}"#,
                "",
            ),
            (
                r#"{"id":"1","do":"CallFunction","fn":0,"next":[0]},{"id":"2","do":"End"}"#,
                r#","functions":[{"step":1}]"#,
            ),
            (r#"{"id":"1","do":"Fork","next":[0,0]}"#, ""),
            (
                r#"{"id":"1","do":"SendEvent","in":{"event":{"s":"00000000000000e1"}},"next":[0]},{"id":"2","do":"End"}"#,
                "",
            ),
        ] {
            let starts =
                r#"{"on":"start","step":0},{"on":"event","event":"00000000000000e1","step":1}"#;
            let starts = if steps.contains("SendEvent") {
                starts
            } else {
                ""
            };
            assert_eq!(
                Game::one(program(starts, steps, "", more)).play(20),
                Some((10, End::Script(0))),
                "{steps}"
            );
        }
    });
}

#[test]
fn a_script_the_map_can_do_without_is_stopped_alone() {
    let endless = program(
        "",
        r#"{"id":"1","do":"WaitAFrameNode","next":[1]},{"id":"2","do":"Toggle","next":[1,1]}"#,
        "",
        r#","functions":[{"hash":"00000000000000f1","step":0}]"#,
    );
    let caller = r#"{"id":"1","do":"CallExternalFunction","in":{"actor":{"a":"0000000000000064"},"function":{"s":"00000000000000f1"}},"next":[1]},{"id":"2","do":"Say","in":{"n":{"i":1}}}"#;
    let row = |text: &str, actor| {
        Row::new(
            Arc::new(load(text).unwrap_or_else(|p| panic!("{p:?}"))),
            actor,
            1,
        )
    };
    let rows = vec![
        row(&endless, 100).optional(),
        row(&program("", caller, "", ""), 101),
    ];
    let mut game = Game::one(program("", "", "", "").replace(r#"{"on":"start","step":0}"#, ""));
    game.map = Map::new(rows, 7, Limits::default()).unwrap();
    assert_eq!(game.play(60), None);
    assert_eq!(
        game.server.said,
        ["1"],
        "who waits for a stopped script goes on"
    );
    assert_eq!(game.map.work(), 0);
}

/// Every value here uses the one before it twice.
#[test]
fn a_value_used_twice_is_worked_out_once() {
    on_small_stack(20, || {
        let mut values = vec![r#"["ask","Number","out",{"n":{"i":1}}]"#.to_string()];
        values.extend(
            (0..63).map(|k| format!(r#"["op","AddIntegers",{{"a":{{"x":{k}}},"b":{{"x":{k}}}}}]"#)),
        );
        let mut game = Game::one(program(
            "",
            r#"{"id":"1","do":"Say","in":{"n":{"x":30}}}"#,
            &values.join(","),
            "",
        ));
        assert_eq!(game.frame(), None);
        assert_eq!(
            (game.server.said[0].as_str(), game.server.asked),
            ("1073741824", 1)
        );
    });
}

/// The deepest value inside the deepest loops, in a debug build, on 256 KB.
#[test]
fn the_deepest_nesting_fits_a_small_stack() {
    on_small_stack(60, || {
        let name = r#"["ask","Name","out",{}]"#.to_string();
        let join =
            |k: usize| format!(r#"["op","ConcatenateText",{{"a":{{"x":{k}}},"b":{{"x":0}}}}]"#);
        let values = |n: usize| {
            std::iter::once(name.clone())
                .chain((0..n).map(join))
                .collect::<Vec<_>>()
                .join(",")
        };
        let loops = (1..=63).map(|k| format!(r#"{{"id":"w{k}","do":"While","next":[{}]}}"#, k + 1));
        let mut steps =
            vec![r#"{"id":"c","do":"CallFunction","fn":0,"in":{"p0":{"t":"abc"}}}"#.to_string()];
        steps.extend(loops);
        steps.push(r#"{"id":"s","do":"Say","in":{"text":{"x":63}},"next":[]}"#.into());
        let text = |n| {
            program(
                "",
                &steps.join(","),
                &values(n),
                r#","functions":[{"step":1}]"#,
            )
        };
        let mut game = Game::one(text(63));
        assert_eq!(game.play(20), None);
        assert_eq!(game.server.said[0].len(), 1 + 63);
        assert_eq!(
            load(&text(64)).err().unwrap()[0].kind,
            ProblemKind::BadScript,
            "65 values, one behind the other"
        );
    });
}

#[test]
fn a_function_that_calls_itself_stops_at_64() {
    on_small_stack(20, || {
        let steps = r#"{"id":"1","do":"Say","next":[1]},{"id":"2","do":"CallFunction","fn":0}"#;
        let limits = Limits {
            longest_match_us: 1_000_000,
            ..Limits::default()
        };
        let mut game = Game::new(
            &[program("", steps, "", r#","functions":[{"step":0}]"#)],
            limits,
        );
        // It stands still from there on and never does too much; so the longest match ends it.
        assert!(matches!(game.play(200), Some((122, End::TooLong))));
        assert_eq!(game.server.said.len(), 65);
    });
}

/// The server's clock is up after 100 questions.
#[test]
fn the_servers_clock_stops_loops_and_single_steps() {
    let clip = |values: usize| {
        let mut rows = (0..values)
            .map(|k| format!(r#"["ask","Number","out",{{"n":{{"i":{k}}}}}]"#))
            .collect::<Vec<_>>();
        rows.extend((0..values - 1).map(|k| {
            format!(
                r#"["op","AddIntegers",{{"a":{{"x":{}}},"b":{{"x":{}}}}}]"#,
                2 * k,
                2 * k + 1
            )
        }));
        rows.join(",")
    };
    let ring = program(
        "",
        r#"{"id":"1","do":"Branch","in":{"condition":{"x":0}},"next":[0,0]}"#,
        r#"["ask","Number","out",{}]"#,
        "",
    );
    // One step that asks 1,024 questions.
    let wide = program(
        "",
        r#"{"id":"1","do":"Say","in":{"n":{"x":2046}}}"#,
        &clip(1024),
        "",
    );
    for text in [ring, wide] {
        let mut game = Game::one(text);
        game.server.patience = Some(100);
        assert_eq!(game.play(20), None);
        assert!(
            game.server.asked <= 100 + 64,
            "{} questions",
            game.server.asked
        );
        assert_eq!(
            (game.map.fault(0), game.server.said.len()),
            (None, 0),
            "being late is no fault"
        );
    }
}

/// Guards the frame against steps that search what a map file made big: the script pays for what they did, and the clock
/// is asked after few of them, not after 64.
#[test]
fn a_step_that_searches_long_is_paid_for_and_timed() {
    let step =
        |n: u32| format!(r#"{{"id":"1","do":"Search","in":{{"units":{{"i":{n}}}}},"next":[0]}}"#);
    let question = |n: u32| {
        let ask = format!(r#"["ask","Found","out",{{"units":{{"i":{n}}}}}]"#);
        let ring = r#"{"id":"1","do":"Branch","in":{"condition":{"x":0}},"next":[0,0]}"#;
        program("", ring, &ask, "")
    };
    for text in [program("", &step(20_000), "", ""), question(20_000)] {
        let mut game = Game::one(text);
        game.frame();
        assert!(
            (10..=11).contains(&game.server.asked),
            "{} searches for 200,000 units",
            game.server.asked
        );
        assert!(matches!(game.play(20), Some((_, End::Script(0)))));
    }
    for text in [program("", &step(1_100), "", ""), question(1_100)] {
        let mut game = Game::one(text);
        game.server.patience = Some(5);
        assert_eq!(game.play(1), None);
        assert_eq!(game.server.asked, 6, "the time is up at the sixth");
        assert!(game.map.cut_off().is_some());
        assert_eq!(game.map.fault(0), None);
    }
}

/// Guards the match against work outside the scripts' frame: whoever caused it is stopped, not the first in the list.
#[test]
fn charged_work_is_blamed_on_its_script() {
    let idle = || program("", r#"{"id":"1","do":"Say","in":{"n":{"i":1}}}"#, "", "");
    let mut game = Game::new(&[idle(), idle(), idle()], Limits::default());
    let end = (0..600).find_map(|_| {
        game.map.charge(400_000, || Some(1));
        game.frame()
    });
    assert_eq!(end, Some(End::Script(1)));
    assert_eq!((game.map.fault(0), game.map.fault(2)), (None, None));
}

#[test]
fn an_event_reaches_all_its_listeners_even_when_time_runs_out() {
    let start = r#"{"on":"event","event":"00000000000000e1","step":0,"shouldexecute":{"x":0}}"#;
    let mut game = Game::one(program(
        &vec![start; 200].join(","),
        r#"{"id":"1","do":"Say"}"#,
        r#"["ask","Number","out",{"n":{"i":1}}]"#,
        "",
    ));
    game.frame();
    game.server.patience = Some(100);
    game.map.event(Event::about(E1, 1));
    game.play(3);
    game.server.patience = None;
    game.play(3);
    assert_eq!(game.server.said.len(), 200);
}

/// The game's own scripts repeat steps in every frame for a while, as in the countdown before a launch. The server's limits
/// bound the cost and the match goes on. But a script that never stops costs its host for ever.
#[test]
fn only_a_script_that_floods_for_long_is_stopped() {
    let full = |wait: &str| {
        let steps =
            format!(r#"{{"id":"1","do":"Full","next":[1]}},{{"id":"2",{wait},"next":[0]}}"#);
        Game::one(program("", &steps, "", ""))
    };
    let mut game = full(r#""do":"WaitAFrameNode""#);
    assert_eq!((game.play(1100), game.map.fault(0)), (None, None));
    let news = game.map.news();
    assert!(
        news.len() == 1 && news[0].contains("at step 1 (Full)"),
        "{news:?}"
    );
    assert!(matches!(game.play(300), Some((_, End::Script(0)))));
    let news = game.map.news();
    assert!(
        news.len() == 1 && news[0].contains("for 10 s without a pause"),
        "{news:?}"
    );

    // Messages that had no room don't end a match, however long it goes on.
    let steps = r#"{"id":"1","do":"Unsent","next":[1]},{"id":"2","do":"WaitAFrameNode","next":[0]}"#;
    let mut game = Game::one(program("", steps, "", ""));
    assert_eq!((game.play(5000), game.map.fault(0)), (None, None));
    assert_eq!(game.map.news().len(), 1);

    // Now and then too much is no flood.
    let mut game = full(r#""do":"DelayNode","in":{"time":{"r":0.5}}"#);
    assert_eq!((game.play(5000), game.map.fault(0)), (None, None));
}

#[test]
fn players_cant_stop_a_script_by_sending_much() {
    let starts = r#"{"on":"start","step":0},{"on":"event","event":"00000000000000e1","step":2}"#;
    let steps = r#"{"id":"1","do":"DelayNode","in":{"time":{"r":0.5}},"next":[1]},{"id":"2","do":"Say","next":[0]},{"id":"3","do":"End"}"#;
    // 1,000 starts that never fit make every event dear.
    let picky =
        r#",{"on":"event","event":"00000000000000e1","step":2,"actor":{"a":"0000000000000005"}}"#
            .repeat(1000);
    let mut game = Game::one(program(&format!("{starts}{picky}"), steps, "", ""));
    for _ in 0..600 {
        (0..2000).for_each(|_| game.map.player_event(Event::about(E1, 1)));
        assert_eq!(game.frame(), None);
    }
    assert_eq!((game.server.said.len(), game.map.fault(0)), (9, None));
    assert!(game.most_work < 40_000);
    let dropped = game.map.dropped_events();
    (0..2000).for_each(|_| game.map.player_event(Event::about(E1, 1)));
    assert!(
        game.map.dropped_events() - dropped >= 2000 - 256,
        "only 256 wait"
    );
}

/// 128 scripts send each other as many events and calls as they can.
#[test]
fn a_flood_between_scripts_ends_the_match() {
    on_small_stack(60, || {
        let starts =
            r#"{"on":"start","step":0},{"on":"event","event":"00000000000000e1","step":1}"#;
        let events = r#"{"id":"1","do":"SendEventGlobalNode","in":{"name":{"s":"00000000000000e1"}},"next":[0]},{"id":"2","do":"End"}"#;
        let calls = r#"{"id":"1","do":"Fork","next":[1,0]},{"id":"2","do":"CallExternalFunction","in":{"function":{"s":"00000000000000f1"}},"next":[1]},{"id":"3","do":"End"}"#;
        let flood =
            |text: String| Game::new(&vec![text.replace("1024", "64"); 128], Limits::default());
        assert!(matches!(
            flood(program(starts, events, "", "")).play(200),
            Some((_, End::Script(_)))
        ));
        // Whether this one ends the match doesn't matter: `frame` looks at the work.
        flood(program(
            "",
            calls,
            "",
            r#","functions":[{"hash":"00000000000000f1","step":2}]"#,
        ))
        .play(100);

        let starts = vec![r#"{"on":"start","step":0}"#; 40].join(",");
        let call = r#"{"id":"1","do":"CallExternalFunction","in":{"function":{"s":"00000000000000f1"}}},{"id":"2","do":"Say"}"#;
        let mut alone = Game::one(program(
            &starts,
            call,
            "",
            r#","functions":[{"hash":"00000000000000f1","step":1}]"#,
        ));
        alone.play(2);
        assert_eq!(alone.server.said.len(), 16, "calls out in one frame");
        let mut nobody_listens = Game::one(program("", events, "", ""));
        nobody_listens.frame();
        assert!(nobody_listens.map.dropped_events() > 0);
    });
}

/// 8,000 different texts turned into numbers and their sum: more than a script may do, for one step.
fn huge_value() -> String {
    let n = 8000;
    let mut rows = (0..n)
        .map(|k| format!(r#"["op","inttosymbol",{{"value_in":{{"i":{k}}}}}]"#))
        .collect::<Vec<_>>();
    rows.extend((0..n - 1).map(|k| {
        format!(
            r#"["op","AddIntegers",{{"a":{{"x":{}}},"b":{{"x":{}}}}}]"#,
            2 * k,
            2 * k + 1
        )
    }));
    let step = format!(
        r#"{{"id":"1","do":"Say","in":{{"n":{{"x":{}}}}}}}"#,
        2 * n - 2
    );
    program("", &step, &rows.join(","), "")
}

#[test]
fn one_huge_value_is_cut_off_without_a_clock() {
    let mut game = Game::one(huge_value());
    assert_eq!(game.play(20), Some((10, End::Script(0))));
    assert!(game.most_work <= 200_100 && game.server.said.is_empty());
}

/// For ever, once a frame: a step 4,000 times.
fn busy_loop(step: &str) -> String {
    let steps = format!(
        r#"{{"id":"1","do":"While","next":[1]}},{{"id":"2","do":"ForLoop","in":{{"count":{{"i":4000}}}},"next":[2]}},{{"id":"3",{step}}},{{"id":"4","do":"Branch"}}"#
    );
    program("", &steps, "", "").replace("1024", "8")
}

/// 172 scripts on one object, each with 1,024 functions of the same name, and 300 that call this name in a script that
/// isn't there.
fn lost_calls() -> Vec<String> {
    let function = r#"{"hash":"00000000000000f1","step":0}"#;
    let functions = vec![function; 1024].join(",");
    let more = format!(r#","functions":[{functions}]"#);
    let called = program("", r#"{"id":"1","do":"Branch"}"#, "", &more).replace("1024", "2");
    let call = r#"{"id":"1","do":"CallExternalFunction","in":{"actor":{"a":"0000000000000064"},"component":{"a":"0000000000000009"},"function":{"s":"00000000000000f1"}},"next":[0]}"#;
    let starts = vec![r#"{"on":"start","step":0}"#; 16].join(",");
    let calls = program(&starts, call, "", "").replace("1024", "16");
    [vec![called; 172], vec![calls; 300]].concat()
}

/// cargo test --release --test hostile -- --ignored --nocapture
#[test]
#[ignore = "measures, checks nothing"]
fn what_the_worst_maps_cost() {
    let global = r#"{"id":"1","do":"SendEventGlobalNode","in":{"name":{"s":"00000000000000e1"}},"next":[0]},{"id":"2","do":"End"}"#;
    let calls = r#"{"id":"1","do":"Fork","next":[1,0]},{"id":"2","do":"CallExternalFunction","in":{"function":{"s":"00000000000000f1"}},"next":[1]},{"id":"3","do":"End"}"#;
    let hears = r#"{"on":"start","step":0},{"on":"event","event":"00000000000000e1","step":1}"#;
    let waits = r#"{"id":"1","do":"WaitUntil","in":{"condition":{"b":false}}}"#;
    let picky = vec![
        r#"{"on":"event","event":"00000000000000e1","step":0,"actor":{"a":"0000000000000005"}}"#;
        1024
    ]
    .join(",");
    let few = |text: String| text.replace(r#""threads":1024"#, r#""threads":8"#);
    let send = r#""do":"SendEventGlobalNode","in":{"name":{"s":"00000000000000e1"}}"#;
    let set_far = r#""do":"SetExternalScriptStringNode","in":{"actor":{"a":"0000000000000064"},"variablename":{"s":"00000000000000aa"},"value":{"t":"some text that is copied each time it is written here"}}"#;
    let texts = r#""vars":[{"name":"t","hash":"00000000000000aa","type":"string"}],"values""#;
    let function = r#""functions":[{"hash":"00000000000000f1","step":3,"params":["string","string","string","string","string","string","string","string","string","string","string","string"]}],"values""#;
    let cases = [
        (
            "one endless ring",
            vec![program(
                "",
                r#"{"id":"1","do":"Toggle","next":[0,0]}"#,
                "",
                "",
            )],
        ),
        (
            "endless rings",
            vec![program("", r#"{"id":"1","do":"Toggle","next":[0,0]}"#, "", ""); 16],
        ),
        ("huge values", vec![huge_value(); 16]),
        (
            "forks",
            vec![program("", r#"{"id":"1","do":"Fork","next":[0,0]}"#, "", ""); 16],
        ),
        (
            "events to 128 scripts",
            vec![few(program(hears, global, "", "")); 128],
        ),
        (
            "events to 1,024 scripts",
            vec![few(program(hears, global, "", "")); 1024],
        ),
        (
            "calls between 128 scripts",
            vec![
                program(
                    "",
                    calls,
                    "",
                    r#","functions":[{"hash":"00000000000000f1","step":2}]"#
                )
                .replace("1024", "64");
                128
            ],
        ),
        (
            "256 events, 1,024 starts, 16 scripts",
            vec![program(&picky, waits, "", ""); 16],
        ),
        ("calls to a script that isn't there", lost_calls()),
        (
            "loops of cheap steps",
            vec![busy_loop(r#""do":"Branch""#); 3],
        ),
        ("loops that send events", vec![busy_loop(send); 3]),
        (
            "loops that set a text of another script",
            vec![busy_loop(set_far).replace("\"values\"", texts); 3],
        ),
        (
            "loops that call a function",
            vec![busy_loop(r#""do":"CallFunction","fn":0"#).replace("\"values\"", function); 3],
        ),
        (
            "loops that ask the server",
            vec![
                busy_loop(r#""do":"Say","in":{"n":{"x":0}}"#).replace(
                    "\"values\":[]",
                    r#""values":[["ask","Number","out",{"n":{"i":1}}]]"#
                );
                3
            ],
        ),
    ];
    let only = std::env::var("CASE").unwrap_or_default();
    for (what, texts) in cases.into_iter().filter(|c| c.0.contains(&only)) {
        let mut game = Game::new(&texts, Limits::default());
        let mut times = Vec::new();
        let mut units = 0.0;
        let mut spent = 0.0;
        for _ in 0..200 {
            (0..256).for_each(|_| game.map.event(Event::about(E1, 1)));
            let began = std::time::Instant::now();
            let end = game.frame();
            let ms = began.elapsed().as_secs_f64() * 1e3;
            times.push(ms);
            units += f64::from(game.map.work());
            spent += ms;
            if end.is_some() {
                break;
            }
        }
        let frames = times.len();
        times.sort_by(f64::total_cmp);
        println!(
            "{what}: {frames} frames, middle {:.2} ms, slowest {:.2} ms, {:.0} units a frame of {:.1} ns",
            times[frames / 2],
            times[frames - 1],
            units / frames as f64,
            spent * 1e6 / units
        );
    }
}

#[test]
fn memory_is_counted_before_it_is_taken() {
    let names_only = |text: String| text.replace(r#""threads":1024"#, r#""threads":1"#);
    let functions: Vec<String> = (0..1000)
        .map(|k| format!(r#"{{"hash":"{:016x}","step":-1}}"#, k + 1))
        .collect();
    let text = program(
        "",
        r#"{"id":"1","do":"End"}"#,
        "",
        &format!(r#","functions":[{}]"#, functions.join(",")),
    );
    let light = Arc::new(load(&names_only(text)).unwrap_or_else(|p| panic!("{p:?}")));
    let rows = (0..1000).map(|k| Row::new(light.clone(), k, 1)).collect();
    assert_eq!(
        Map::new(rows, 1, Limits::default()).err().unwrap().kind,
        ProblemKind::TooBig
    );

    let steps: Vec<String> = (0..16_000)
        .map(|k| format!(r#"{{"id":"{k}","do":"CallFunction","fn":0}}"#))
        .collect();
    // Each call keeps the function's outputs, up to the last one that anybody reads.
    let calls = program(
        "",
        &steps.join(","),
        r#"["param",11]"#,
        r#","functions":[{"step":-1}]"#,
    );
    assert_eq!(load(&calls).err().unwrap()[0].kind, ProblemKind::TooBig);

    // Names by which scripts find each other fill the memory too, though a script holds none of them.
    let functions: Vec<String> = (0..1000)
        .map(|k| {
            format!(
                r#"{{"hash":"{:016x}","alias":"{:016x}","step":-1}}"#,
                k + 1,
                k + 2000
            )
        })
        .collect();
    let names = program(
        "",
        r#"{"id":"1","do":"End"}"#,
        "",
        &format!(r#","functions":[{}]"#, functions.join(",")),
    );
    let named = Arc::new(load(&names).unwrap_or_else(|p| panic!("{p:?}")));
    let rows = |n: usize| {
        (0..n)
            .map(|k| Row::new(named.clone(), k as u64, 1))
            .collect()
    };
    assert!(Map::new(rows(10), 1, Limits::default()).is_ok());
    assert_eq!(
        Map::new(rows(1000), 1, Limits::default())
            .err()
            .unwrap()
            .kind,
        ProblemKind::TooBig
    );
    let small = Arc::new(
        load(&program("", r#"{"id":"1","do":"End"}"#, "", "").replace("1024", "1"))
            .unwrap_or_else(|p| panic!("{p:?}")),
    );
    let too_many = (0..1025).map(|k| Row::new(small.clone(), k, 1)).collect();
    assert_eq!(
        Map::new(too_many, 1, Limits::default()).err().unwrap().kind,
        ProblemKind::TooBig
    );
}

/// Both functions have the same name and sit on the same object.
#[test]
fn a_call_reaches_the_script_it_names() {
    let caller = |component: &str| {
        let step = format!(
            r#"{{"id":"1","do":"CallExternalFunction","in":{{"actor":{{"a":"0000000000000065"}},"function":{{"s":"00000000000000f1"}}{component}}}}}"#
        );
        program("", &step, "", "")
    };
    let owner = |n: i32| {
        let steps =
            format!(r#"{{"id":"1","do":"Say","in":{{"n":{{"i":{n}}}}}}},{{"id":"2","do":"End"}}"#);
        program(
            r#"{"on":"start","step":1}"#,
            &steps,
            "",
            r#","functions":[{"hash":"00000000000000f1","step":0}]"#,
        )
    };
    let said = |component: &str| {
        let rows = [
            (caller(component), 100, 1),
            (owner(1), 0x65, 8),
            (owner(2), 0x65, 9),
        ];
        let rows = rows
            .map(|(text, actor, module)| Row::new(Arc::new(load(&text).unwrap()), actor, module));
        let mut map = Map::new(rows.into(), 7, Limits::default()).unwrap();
        let mut server = Server::default();
        for n in 1..4 {
            map.frame(n * TICK, &mut server);
        }
        server.said
    };
    assert_eq!(said(r#","component":{"s":"0000000000000009"}"#), ["2"]);
    assert_eq!(said(""), ["1"]);
    assert_eq!(
        said(r#","component":{"s":"0000000000000007"}"#),
        ["1"],
        "the first, if none has that name"
    );
}

#[test]
fn a_text_from_another_script_is_a_copy() {
    let owner = program(
        "",
        r#"{"id":"1","do":"CallExternalFunction","in":{"actor":{"a":"0000000000000065"},"function":{"s":"00000000000000f1"},"wait":{"b":false},"p0":{"x":0}},"next":[1]},{"id":"2","do":"SetVariable","var":0,"in":{"value":{"t":"new"}}}"#,
        r#"["var",0]"#,
        r#","vars":[{"name":"t","type":"string","start":"old"}]"#,
    );
    let other = program(
        r#"{"on":"start","step":2}"#,
        r#"{"id":"1","do":"DelayNode","in":{"time":{"r":1.0}},"next":[1]},{"id":"2","do":"Say","in":{"text":{"x":0}}},{"id":"3","do":"End"}"#,
        r#"["param",0]"#,
        r#","functions":[{"hash":"00000000000000f1","step":0,"params":["string"]}]"#,
    );
    let mut game = Game::new(&[owner, other], Limits::default());
    game.play(200);
    assert_eq!(game.server.said, ["0old"]);
    assert_eq!(game.map.text(0, "t").as_str(), "new");
}

#[test]
fn a_call_to_another_script_brings_its_outputs_back() {
    let caller = program(
        "",
        r#"{"id":"1","do":"CallExternalFunction","in":{"actor":{"a":"0000000000000065"},"function":{"s":"00000000000000f1"},"p0":{"i":20}},"next":[1]},{"id":"2","do":"Say","in":{"text":{"x":0}},"next":[2]},{"id":"3","do":"Say","in":{"n":{"x":1}}}"#,
        r#"["out","1",2],["out","1",1]"#,
        "",
    );
    let owner = program(
        r#"{"on":"start","step":3}"#,
        r#"{"id":"1","do":"SetFunctionOutputInt","param":1,"in":{"value":{"x":1}},"next":[1]},{"id":"2","do":"SetFunctionOutputString","param":2,"in":{"value":{"x":2}},"next":[2]},{"id":"3","do":"SetVariable","var":0,"in":{"value":{"t":"new"}}},{"id":"4","do":"End"}"#,
        r#"["param",0],["op","AddIntegers",{"a":{"x":0},"b":{"i":3}}],["var",0]"#,
        r#","functions":[{"hash":"00000000000000f1","step":0,"params":["int","int","string"]}],"vars":[{"name":"t","type":"string","start":"old"}]"#,
    );
    let mut game = Game::new(&[caller, owner], Limits::default());
    game.play(5);
    assert_eq!(game.server.said, ["0old", "23"]);
}

/// As in the game: the second thread sees the function's inputs, but its loop number is 0; and the loop waits for it.
#[test]
fn a_fork_in_a_loop_in_a_function_keeps_the_inputs() {
    let steps = r#"{"id":"1","do":"CallFunction","fn":0,"in":{"p0":{"i":7}},"next":[6]},
        {"id":"2","do":"ForLoop","in":{"count":{"i":2}},"next":[2,-1]},
        {"id":"3","do":"Fork","next":[3,4]},
        {"id":"4","do":"Say","in":{"n":{"x":2}}},
        {"id":"5","do":"DelayNode","in":{"time":{"r":0.1}},"next":[5]},
        {"id":"6","do":"Say","in":{"n":{"x":2}}},
        {"id":"7","do":"Say","in":{"n":{"i":99}}}"#;
    let input_and_round =
        r#"["param",0],["op","ForLoopIndex",{}],["op","AddIntegers",{"a":{"x":0},"b":{"x":1}}]"#;
    let mut game = Game::one(program(
        "",
        steps,
        input_and_round,
        r#","functions":[{"step":1,"params":["int"]}]"#,
    ));
    game.play(60);
    assert_eq!(game.server.said, ["7", "7", "8", "7", "99"]);
}

#[test]
fn a_wait_hears_only_the_object_and_component_it_asks_for() {
    let heard = |more: &str, event: Event| {
        let steps = format!(
            r#"{{"id":"1","do":"WaitForEvent","in":{{"event":{{"s":"00000000000000e1"}}{more}}},"next":[1]}},{{"id":"2","do":"Say"}}"#
        );
        let mut game = Game::one(program("", &steps, "", ""));
        game.frame();
        game.map.event(event);
        game.play(2);
        game.server.said.len()
    };
    let event = Event {
        module: 9,
        ..Event::about(E1, 5)
    };
    assert_eq!(heard("", event), 1);
    assert_eq!(
        heard(
            r#","actor":{"a":"0000000000000005"},"component":{"s":"0000000000000009"}"#,
            event
        ),
        1
    );
    assert_eq!(heard(r#","actor":{"a":"0000000000000006"}"#, event), 0);
    assert_eq!(heard(r#","component":{"s":"0000000000000008"}"#, event), 0);
}

/// Two scripts listen; the event names an object neither of them sits on.
#[test]
fn a_sent_event_reaches_every_listener_and_names_its_object() {
    let sender = program(
        "",
        r#"{"id":"1","do":"SendEventNode","in":{"name":{"s":"00000000000000e1"},"actor":{"a":"0000000000000077"}}}"#,
        "",
        "",
    );
    let listener = program(
        r#"{"on":"event","event":"00000000000000e1","actor":{"a":"0000000000000077"},"step":0}"#,
        r#"{"id":"1","do":"Say"}"#,
        "",
        "",
    );
    let mut game = Game::new(&[sender, listener.clone(), listener], Limits::default());
    game.play(3);
    assert_eq!(game.server.said.len(), 2);
}

/// Read in the game: the goal scripts listen to the goal and compare the answer with the disc.
#[test]
fn the_activating_actor_is_the_sender_not_the_object() {
    let answer = |event: Event| {
        let mut game = Game::one(program(
            r#"{"on":"event","event":"00000000000000e1","step":0}"#,
            r#"{"id":"1","do":"Branch","in":{"condition":{"x":1}},"next":[1]},{"id":"2","do":"Say"}"#,
            r#"["ask","EventActivatingActorNodeIDExpression","nodeid",{}],["op","SameActor",{"a":{"x":0},"b":{"a":"0000000000000007"}}]"#,
            "",
        ));
        game.map.event(event);
        game.play(2);
        game.server.said.len()
    };
    let goal = Event {
        sender: 7,
        ..Event::about(E1, 5)
    };
    assert_eq!(answer(goal), 1);
    assert_eq!(answer(Event::about(E1, 7)), 0);
}

/// 0.0444444 s is 44,444.4 us: four frames of 11,111 us aren't enough. 0.1 s is 100,000 us, though the real is above 0.1.
#[test]
fn a_delay_ends_when_its_real_time_is_reached() {
    let frames = |seconds: &str, tick: i64| {
        let steps = format!(
            r#"{{"id":"1","do":"DelayNode","in":{{"time":{{"r":{seconds}}}}},"next":[1]}},{{"id":"2","do":"Say"}}"#
        );
        let mut game = Game::one(program("", &steps, "", ""));
        (0..)
            .find(|n| {
                game.map.frame(n * tick, &mut game.server);
                !game.server.said.is_empty()
            })
            .unwrap()
    };
    assert_eq!(frames("0.0444444", 11_111), 5);
    assert_eq!(frames("0.1", 10_000), 10);
}

/// Read from the game's own scripts.
#[test]
fn starts_listen_to_whom_the_game_lets_them() {
    let start =
        |more: &str| format!(r#"{{"on":"event","event":"00000000000000e1","step":0{more}}}"#);
    let heard = |more: &str, events: &[Event]| {
        let steps = r#"{"id":"1","do":"Fork","next":[1,2]},{"id":"2","do":"Say","next":[2]},{"id":"3","do":"WaitAFrameNode"}"#;
        let vars = r#","vars":[{"name":"unset","type":"actor","start":"ffffffffffffffff"},{"name":"zero","type":"actor"}]"#;
        let mut game = Game::one(program(&start(more), steps, r#"["var",0],["var",1]"#, vars));
        game.frame();
        for event in events {
            game.map.event(*event);
            game.play(4);
        }
        game.server.said.len()
    };
    let [five, six, nobody] = [5, 6, Event::NOBODY].map(|who| Event::about(E1, who));
    let events = [five, six, nobody, Event { module: 9, ..five }];
    assert_eq!(heard("", &events), 4);
    assert_eq!(heard(r#","actor":{"a":"0000000000000005"}"#, &events), 2);
    assert_eq!(
        heard(r#","actor":{"x":0}"#, &events),
        1,
        "a variable that isn't set is about nobody, not about anybody"
    );
    assert_eq!(heard(r#","actor":{"x":1}"#, &events), 0);
    assert_eq!(
        heard(r#","component":{"s":"0000000000000009"}"#, &events),
        1
    );
    assert_eq!(
        heard(
            r#","actor":{"a":"0000000000000006"},"component":{"s":"0000000000000009"}"#,
            &events
        ),
        0
    );
    assert_eq!(heard(r#","limit":{"i":0}"#, &events), 0);
    assert_eq!(
        heard(r#","limit":{"i":2}"#, &events),
        4,
        "ended threads don't count"
    );
    assert_eq!(
        heard(r#","limit":{"i":2},"once":{"b":true}"#, &events),
        2,
        "ended threads count, forks never do"
    );
}

const HEARS: &str = r#"{"on":"event","event":"00000000000000e1","step":0}"#;

#[test]
fn a_stopped_script_hears_nothing_more() {
    let ring = program(HEARS, r#"{"id":"1","do":"Toggle","next":[0,0]}"#, "", "");
    let row = Row::new(Arc::new(load(&ring).unwrap()), 1, 2).optional();
    let mut map = Map::new(vec![row], 7, Limits::default()).unwrap();
    map.event(Event::about(E1, 1));
    for n in 1..=20 {
        assert_eq!(map.frame(n * TICK, &mut Server::default()), None);
    }
    assert!(map.fault(0).is_some() && map.work() == 0);
    (0..1000).for_each(|_| map.event(Event::about(E1, 1)));
    assert_eq!(map.dropped_events(), 0, "nobody listens any more");
}

#[test]
fn the_servers_events_have_a_limit_for_each_frame() {
    let end = r#"{"id":"1","do":"End"}"#;
    let mut game = Game::new(&vec![program(HEARS, end, "", ""); 100], Limits::default());
    // The first 2,941 fit into 300,000 units, and of those 256 wait for each script.
    (0..4000).for_each(|_| game.map.event(Event::about(E1, 1)));
    assert_eq!(game.map.dropped_events(), (4000 - 256) * 100);
    game.frame();
    (0..200).for_each(|_| game.map.event(Event::about(E1, 1)));
    assert_eq!(game.map.dropped_events(), (4000 - 256) * 100);
}

#[test]
fn a_step_that_tells_the_scripts_costs_by_its_listeners() {
    let end = r#"{"id":"1","do":"End"}"#;
    let tell = |name: &str| {
        let step = format!(r#"{{"id":"1","do":"Tell","in":{{"name":{{"s":"{name}"}}}}}}"#);
        let mut texts = vec![program(HEARS, end, "", ""); 100];
        texts.push(program("", &step, "", ""));
        let mut game = Game::new(&texts, Limits::default());
        game.frame();
        game.map.work()
    };
    assert_eq!(tell("00000000000000e1") - tell("00000000000000e2"), 100);
}

#[test]
fn all_scripts_hear_an_event_before_the_first_goes_on() {
    let first = program(
        HEARS,
        r#"{"id":"1","do":"SetVariable","var":0,"in":{"value":{"b":true}}}"#,
        "",
        r#","vars":[{"name":"f","hash":"00000000000000aa","type":"flag"}]"#,
    );
    let start = r#"{"on":"event","event":"00000000000000e1","step":0,"shouldexecute":{"x":0}}"#;
    let flag = r#"["ask","ExternalScriptFlagExpression","output",{"actor":{"a":"0000000000000064"},"variablename":{"s":"00000000000000aa"}}]"#;
    let second = program(start, r#"{"id":"1","do":"Say"}"#, flag, "");
    let mut game = Game::new(&[first, second], Limits::default());
    game.map.event(Event::about(E1, 1));
    game.frame();
    assert_eq!(game.map.variable(0, "f"), Value::Flag(true));
    assert_eq!(game.server.said.len(), 0, "the flag was still down");
    game.map.event(Event::about(E1, 1));
    game.frame();
    assert_eq!(game.server.said.len(), 1);
}

#[test]
fn init_threads_run_before_start_threads_and_no_delay_holds_them_up() {
    let starts = r#"{"on":"start","step":0},{"on":"init","step":1}"#;
    let steps = r#"{"id":"1","do":"Say","in":{"n":{"i":1}}},{"id":"2","do":"DelayNode","in":{"time":{"r":5.0}},"next":[2]},{"id":"3","do":"Say","in":{"n":{"i":2}}}"#;
    let mut game = Game::one(program(starts, steps, "", ""));
    game.frame();
    assert_eq!(game.server.said, ["2", "1"]);
}

/// Work for a second's worth of frames may come at once, but not every second more than that.
#[test]
fn a_map_cant_stay_just_under_the_limit_of_a_frame() {
    let limits = Limits {
        second_work: 1_200_000,
        ..Limits::default()
    };
    let end = Game::new(&[busy_loop(r#""do":"Toggle""#)], limits).play(600);
    let (frames, end) = end.unwrap();
    assert!((10..60).contains(&frames), "{frames}");
    assert_eq!(end, End::Script(0));

    let now_and_then = r#"{"id":"1","do":"While","next":[1]},{"id":"2","do":"DelayNode","in":{"time":{"r":1.0}},"next":[2]},{"id":"3","do":"ForLoop","in":{"count":{"i":4000}},"next":[3]},{"id":"4","do":"Branch"}"#;
    let mut game = Game::new(&[program("", now_and_then, "", "")], limits);
    assert_eq!(game.play(600), None);
    assert!(game.most_work > 5 * 10_000);
}

/// Each script waits for the event of the step before it is asked about; the last one would miss it if events reached
/// scripts whose turn was put off.
#[test]
fn a_host_without_time_loses_no_match_and_no_event() {
    let ask = r#""do":"Branch","in":{"condition":{"x":0}},"next":[1,1]"#;
    let steps = format!(
        r#"{{"id":"1",{ask}}},{{"id":"2","do":"WaitForEvent","in":{{"event":{{"s":"00000000000000e1"}}}},"next":[2]}},{{"id":"3","do":"Say","in":{{"n":{{"i":7}}}}}}"#
    );
    let waits = program("", &steps, r#"["ask","Number","out",{"n":{"i":1}}]"#, "");
    let mut game = Game::new(&vec![waits; 200], Limits::default());
    game.server.patience = Some(0);
    game.frame();
    game.map.event(Event::about(E1, 1));
    assert_eq!(game.play(5_000), None);
    assert_eq!(game.server.said.len(), 200);
    assert_eq!((game.map.fault(0), game.map.dropped_events()), (None, 0));
}

/// The first script never gets done in time.
#[test]
fn a_slow_script_lets_the_others_go_on() {
    let ring = program(
        "",
        r#"{"id":"1","do":"Branch","in":{"condition":{"x":0}},"next":[0,0]}"#,
        r#"["ask","Number","out",{}]"#,
        "",
    );
    let counts = program(
        "",
        r#"{"id":"1","do":"Say"},{"id":"2","do":"WaitAFrameNode","next":[0]}"#,
        "",
        "",
    )
    .replace(r#""do":"Say"}"#, r#""do":"Say","next":[1]}"#);
    let mut game = Game::new(&[ring, counts], Limits::default());
    game.server.patience = Some(100);
    assert_eq!(game.play(300), None);
    assert!(game.server.said.len() >= 90, "{}", game.server.said.len());
}

#[test]
fn a_variables_name_cant_write_lines_into_the_log() {
    let program = load(&program("", r#"{"id":"1","do":"End"}"#, "", "")).unwrap();
    let name = format!("x\nERROR fake {}", "y".repeat(5000));
    let problem = Row::new(Arc::new(program), 1, 2).set(&name, Value::Int(1));
    let text = problem.unwrap_err().text;
    assert!(!text.contains('\n') && text.len() < 300, "{text}");
}

#[test]
fn questions_are_asked_in_the_files_order() {
    let ask = |n: i32| format!(r#"["ask","Count","out",{{"n":{{"i":{n}}}}}]"#);
    let play = |inputs: &str| {
        let add = format!(r#"["op","AddIntegers",{{{inputs}}}]"#);
        let start = r#"{"on":"start","step":0},{"on":"event","event":"00000000000000e1","step":0,"shouldexecute":{"x":2}}"#;
        let step = format!(r#"{{"id":"1","do":"Pair","in":{{{inputs}}}}}"#);
        let mut game = Game::one(program(start, &step, &[ask(1), ask(2), add].join(","), ""));
        game.frame();
        let step = std::mem::take(&mut game.server.said).join(" ");
        game.map.event(Event::about(E1, 1));
        game.frame();
        (step, game.server.said.join(" "))
    };
    // A step has its inputs laid out in a row, the condition of a start is worked out by itself.
    let (step, start) = play(r#""a":{"x":0},"b":{"x":1}"#);
    assert_eq!((&*step, start.starts_with("1 2 ")), ("1 2 pair 0 1", true));
    let (step, start) = play(r#""b":{"x":1},"a":{"x":0}"#);
    assert_eq!((&*step, start.starts_with("2 1 ")), ("2 1 pair 1 0", true));
}

/// With as many threads that want to begin something as there are threads, none of them could ever go on.
#[test]
fn a_full_table_of_threads_doesnt_stop_a_script() {
    let press = r#"{"on":"event","event":"00000000000000e1","step":0}"#;
    let say = r#"{"id":"9","do":"Say","in":{"n":{"i":1}}}"#;
    let twice = r#""do":"ForLoop","in":{"count":{"i":2}}"#;
    let cases = [
        (
            "a loop in a loop",
            format!(
                r#"{{"id":"1",{twice},"next":[1,-1]}},{{"id":"2",{twice},"next":[2,-1]}},{say}"#
            ),
            4,
        ),
        (
            "a call in a loop",
            format!(
                r#"{{"id":"1",{twice},"next":[1,-1]}},{{"id":"2","do":"CallFunction","fn":0}},{say}"#
            ),
            2,
        ),
        (
            "a loop that waits",
            format!(
                r#"{{"id":"1",{twice},"next":[1,-1]}},{{"id":"2","do":"WaitAFrameNode","next":[2]}},{say}"#
            ),
            2,
        ),
        (
            "clips",
            format!(
                r#"{{"id":"1","do":"PlayTimeline","clips":[[0,0,2],[0,0,2]]}},{{"id":"2","do":"End"}},{say}"#
            ),
            2,
        ),
    ];
    for threads in [1, 4] {
        for (what, steps, each) in &cases {
            let text = program(press, steps, "", r#","functions":[{"step":2}]"#)
                .replace("1024", &threads.to_string());
            let mut game = Game::new(&[text], Limits::default());
            for round in 1..=3 {
                for _ in 0..threads {
                    game.map.event(Event::about(E1, 5));
                }
                game.play(40);
                let said = game.server.said.len();
                assert_eq!(said, round * threads * each, "{what}, {threads} threads");
            }
        }
    }
}

#[test]
fn a_hash_has_16_small_digits() {
    let start = |hash: &str| format!(r#"{{"on":"event","event":"{hash}","step":0}}"#);
    let end = r#"{"id":"1","do":"End"}"#;
    assert!(load(&program(&start("00000000000000e1"), end, "", "")).is_ok());
    for hash in ["e1", "00000000000000E1", "000000000000000e1", ""] {
        assert!(load(&program(&start(hash), end, "", "")).is_err(), "{hash}");
        let named = format!(r#","functions":[{{"hash":"{hash}","step":0}}]"#);
        assert!(load(&program("", end, "", &named)).is_err(), "{hash}");
    }
    let nameless = r#","functions":[{"hash":"0","alias":"0","step":0}]"#;
    assert!(load(&program("", end, "", nameless)).is_ok());
}

/// Guards the lists that keep a frequent event from scripts whose conditions name another sender: whoever could begin
/// something still hears it, and the others cost nothing.
#[test]
fn only_scripts_that_want_the_sender_hear_an_event() {
    let sender = r#"["ask","R15NetVarNameExpression","varname",{}]"#;
    let is = |s: u32| format!(r#"["op","EqualSymbol",{{"a":{{"x":0}},"b":{{"s":"{s:016x}"}}}}]"#);
    let says = |n: u32, values: &str, gate: &str| {
        let start = format!(r#"{{"on":"event","event":"{E1:016x}","step":0{gate}}}"#);
        let say = format!(r#"{{"id":"1","do":"Say","in":{{"n":{{"i":{n}}}}}}}"#);
        program(&start, &say, values, "")
    };
    let gate = |x: u32| format!(r#","shouldexecute":{{"x":{x}}}"#);
    let either = r#"["op","SelectBool",{"condition":{"x":1},"if true":{"b":true},"if false":{"x":2}}]"#;
    let not = r#"["op","Not",{"value":{"x":1}}]"#;
    let mut game = Game::new(
        &[
            says(1, &format!("{sender},{}", is(5)), &gate(1)),
            says(2, &format!("{sender},{},{},{either}", is(6), is(7)), &gate(3)),
            says(3, &format!("{sender},{},{not}", is(6)), &gate(2)),
            says(4, "", ""),
        ],
        Limits::default(),
    );
    game.frame();
    for (from, heard) in [(5, "134"), (6, "24"), (7, "234"), (8, "34")] {
        game.server.said.clear();
        let event = Event { sender: from, ..Event::about(E1, 1) };
        assert!(game.map.hears(&event));
        game.map.event(event);
        game.frame();
        assert_eq!(game.server.said.concat(), heard, "from {from}");
    }
}

/// The first waits for the server, the second for the first, and the third looks in a loop while a delay runs.
#[test]
fn scripts_that_only_look_sleep_until_what_they_look_at_changes() {
    let shown = r#"["ask","Shown","out",{}]"#;
    let first = program(
        "",
        r#"{"id":"1","do":"WaitUntil","in":{"condition":{"x":0}},"next":[1]},{"id":"2","do":"SetVariable","var":0,"in":{"value":{"b":true}}}"#,
        shown,
        r#","vars":[{"name":"f","hash":"00000000000000aa","type":"flag"}]"#,
    );
    let second = program(
        "",
        r#"{"id":"1","do":"WaitUntil","in":{"condition":{"x":0}},"next":[1]},{"id":"2","do":"Say","in":{"n":{"i":1}}}"#,
        r#"["ask","ExternalScriptFlagExpression","output",{"actor":{"a":"0000000000000064"},"variablename":{"s":"00000000000000aa"}}]"#,
        "",
    );
    let third = program(
        "",
        r#"{"id":"1","do":"Fork","next":[1,3]},{"id":"2","do":"While","next":[2]},{"id":"3","do":"Branch","in":{"condition":{"x":0}},"next":[4]},{"id":"4","do":"DelayNode","in":{"time":{"r":0.1}},"next":[4]},{"id":"5","do":"Say","in":{"n":{"i":2}}}"#,
        shown,
        "",
    );
    let mut game = Game::new(&[first, second, third], Limits::default());
    game.play(5);
    for _ in 0..4 {
        game.frame();
        assert_eq!((game.map.work(), game.server.asked), (0, 0));
    }
    game.play(10);
    assert_eq!(game.server.said, ["2"], "a delay goes on by itself");
    game.server.shown = (true, 1);
    game.frame();
    assert_eq!(game.server.said, ["2", "1", "2"], "heard in the same frame");
}

/// The clock is asked after each "Slow", so the time can be up between any two inputs of a step. The step is then done
/// later: once, and with all its inputs.
#[test]
fn a_step_cut_off_while_it_asks_is_done_later_and_once() {
    let slow = |n: u32| format!(r#"["ask","Slow","out",{{"n":{{"i":{n}}}}}]"#);
    let first = program(
        r#"{"on":"start","step":0},{"on":"event","event":"00000000000000e1","step":9}"#,
        r#"{"id":"0","do":"ForLoop","in":{"count":{"x":0}},"next":[1,8]},
        {"id":"1","do":"SetVariable","var":0,"in":{"value":{"x":3}},"next":[2]},
        {"id":"2","do":"SetExternalScriptIntNode","in":{"actor":{"a":"0000000000000065"},"variablename":{"s":"00000000000000aa"},"value":{"x":3}},"next":[3]},
        {"id":"3","do":"Pair","in":{"a":{"x":1},"b":{"x":3}},"next":[4]},
        {"id":"4","do":"CallFunction","fn":0,"in":{"p0":{"x":3}},"next":[5]},
        {"id":"5","do":"Switch","in":{"value":{"x":4}},"cases":[["0000000000000002",0]],"next":[6]},
        {"id":"6","do":"SendEvent","in":{"event":{"s":"00000000000000e1"}},"next":[7]},
        {"id":"7","do":"CallExternalFunction","in":{"actor":{"a":"0000000000000065"},"function":{"s":"00000000000000f1"},"p0":{"x":3}}},
        {"id":"8","do":"Say","in":{"n":{"x":5}}},
        {"id":"9","do":"Say","in":{"n":{"x":6}}},
        {"id":"10","do":"Pair","in":{"a":{"x":7},"b":{"x":4}}}"#,
        &format!(
            r#"{},{},["var",0],["op","AddIntegers",{{"a":{{"x":2}},"b":{{"x":1}}}}],{},{},{},["param",0]"#,
            slow(3),
            slow(1),
            slow(2),
            slow(99),
            slow(50)
        ),
        r#","vars":[{"name":"v","hash":"00000000000000ab","type":"int"}],"functions":[{"step":10,"params":["int"]}]"#,
    );
    let second = program(
        r#"{"on":"event","event":"00000000000000e2","step":0}"#,
        r#"{"id":"0","do":"Pair","in":{"a":{"x":1},"b":{"x":3}}}"#,
        &format!(
            r#"["param",0],{},["var",0],["op","AddIntegers",{{"a":{{"x":0}},"b":{{"x":2}}}}]"#,
            slow(700)
        ),
        r#","vars":[{"name":"v","hash":"00000000000000aa","type":"int"}],"functions":[{"hash":"00000000000000f1","step":0,"params":["int"]}]"#,
    );
    // What is said when the time of frame `cut` is up after `questions`, and how much of it by the end of that frame.
    let play = |cut: usize, questions: u32| {
        let mut game = Game::new(&[first.clone(), second.clone()], Limits::default());
        let mut by_then = 0;
        for frame in 0..30 {
            game.server.patience = (frame == cut).then_some(questions);
            assert_eq!(game.frame(), None);
            assert!(frame == cut || game.map.cut_off().is_none());
            if frame == cut {
                by_then = game.server.said.len();
            }
        }
        assert_eq!((game.map.fault(0), game.map.fault(1), game.map.dropped_events()), (None, None, 0));
        (by_then, game.server.said)
    };
    for frame in 0..4 {
        let (whole, mut expected) = play(frame, u32::MAX);
        for said in ["pair 1 2", "pair 1 4", "pair 2 2", "pair 4 2", "pair 700 4", "pair 700 8", "99"] {
            assert_eq!(expected.iter().filter(|s| *s == said).count(), 1, "{said} of {expected:?}");
        }
        expected.sort();
        let mut cut_off = 0;
        for questions in 0..60 {
            let (by_then, mut said) = play(frame, questions);
            cut_off += usize::from(by_then < whole);
            said.sort();
            assert_eq!(said, expected, "frame {frame} ended after {questions} questions");
        }
        println!("frame {frame}: {cut_off} of 60 were cut off, {whole} said without");
        assert!(frame > 0 || cut_off > 5);
    }
}
