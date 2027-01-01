//! Changes good programs at random and runs what still loads. Nothing may panic or do more work than allowed.
//!
//! The seed is fixed, so a failure happens again. DAMAGED_SECONDS=600 goes on for ten minutes with new changes.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unnecessary_to_owned
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use echo_script::{Act, Call, Event, Host, HostStep, Limits, Map, Program, Row, Text, Value};

/// One step of each kind, with values of each kind.
const EVERYTHING: &str = r#"{"program":1,"name":"everything","threads":24,
"vars":[{"name":"i","type":"int","hash":"00000000000000a1"},{"name":"r","type":"real","start":"000000003f800000"},{"name":"b","type":"flag"},
 {"name":"s","type":"symbol","start":"00000000000000e1"},{"name":"a","type":"actor","hash":"00000000000000a2"},{"name":"t","type":"string","start":"abc","hash":"00000000000000a3"},
 {"name":"v","type":"real3","hash":"00000000000000a4","starts":["3f8000003f800000","000000003f800000"]}],
"starts":[{"on":"init","step":0},{"on":"start","step":10},{"on":"event","event":"00000000000000e1","step":20,"limit":{"i":3},"shouldexecute":{"x":6}},
 {"on":"event","event":"00000000000000e2","step":25,"actor":{"x":4},"component":{"s":"0000000000000009"},"once":{"b":true}}],
"functions":[{"name":"f","hash":"00000000000000f1","alias":"00000000000000f2","step":30,"params":["int","string"]}],
"values":[["var",0],["var",1],["var",2],["var",3],["var",4],["var",5],["op","LessInteger",{"a":{"x":0},"b":{"i":500}}],["var",6],["lane",7,1],
 ["param",0],["param",1],["out","4",0],["op","RandomInteger",{"low":{"i":-5},"high":{"i":5}}],["op","realtostring",{"value_in":{"x":8},"precision":{"i":3},"minimumcharacters":{"i":9}}],
 ["op","ConcatenateText",{"a":{"x":5},"b":{"x":13}}],["op","PartOfText",{"text":{"x":14},"start":{"i":1},"length":{"x":0}}],["op","AddIntegers",{"a":{"x":0},"b":{"i":1}}],
 ["ask","Number","out",{"n":{"x":16}}],["ask","Name","out",{"n":{"x":0}}],["ask","ExternalScriptIntExpression","output",{"actor":{"a":"0000000000000065"},"name":{"s":"00000000000000a1"}}],
 ["ask","ExternalScriptStringExpression","output",{"actor":{"a":"0000000000000064"},"name":{"s":"00000000000000a3"}}],["op","SineNumber",{"value":{"x":1}}],["op","AcosExpression",{"value":{"x":21}}],
 ["op","PowerNumber",{"a":{"x":1},"b":{"x":0}}],["op","DivideIntegers",{"a":{"i":-2147483648},"b":{"x":0}}],["op","NumberToInteger",{"value":{"x":17}}],
 ["op","SelectVector3",{"condition":{"x":6},"if true":{"x":7},"if false":{"v":[1,2,3]}}],["op","TimeSinceThreadStart",{}],["op","ForLoopIndex",{}],
 ["op","ShiftLeftInteger",{"a":{"x":0},"b":{"x":24}}],["op","RoundNumber",{"a":{"x":23},"b":{"x":0}}],["op","inttostring",{"value_in":{"x":29},"numleadingzeros":{"x":0}}]],
"steps":[{"id":"1","do":"SetVariable","var":0,"in":{"value":{"x":16}},"next":[1]},{"id":"2","do":"Branch","in":{"condition":{"x":6}},"next":[2,3]},
 {"id":"3","do":"DelayNode","in":{"time":{"r":0.02}},"next":[0]},{"id":"4","do":"CallFunction","fn":0,"in":{"p0":{"x":0},"p1":{"x":14}},"next":[4]},
 {"id":"5","do":"Say","in":{"n":{"x":11},"text":{"x":13},"place":{"x":26}},"next":[5]},{"id":"6","do":"SetVariable","var":5,"in":{"value":{"x":15}},"next":[6]},
 {"id":"7","do":"RandomDelayNode","in":{"time.l":{"r":0.0},"time.h":{"r":0.1}},"next":[7]},{"id":"8","do":"SetVariable","var":6,"in":{"value.x":{"x":22},"value.z":{"x":1}},"next":[8]},
 {"id":"9","do":"Switch","in":{"value":{"x":3}},"cases":[["00000000000000e1",0],["ffffffffffffffff",1]],"next":[9,-1]},{"id":"10","do":"WaitAFrameNode","next":[0]},
 {"id":"11","do":"ForLoop","in":{"count":{"i":3}},"next":[12,11]},{"id":"12","do":"Repeat","in":{"value":{"i":4}},"next":[13,15]},
 {"id":"13","do":"Fork","next":[14,17]},{"id":"14","do":"Shuffle","next":[14,16,17]},{"id":"15","do":"Say","in":{"n":{"x":28},"text":{"x":31}},"next":[]},
 {"id":"16","do":"PlayTimeline","clips":[[0,20,14],[10,50,16],[30,40,17]],"next":[18]},{"id":"17","do":"Toggle","next":[14,-1]},{"id":"18","do":"Join","in":{"count":{"i":2}},"next":[14,-1]},
 {"id":"19","do":"CallExternalFunction","in":{"actor":{"a":"0000000000000065"},"function":{"s":"00000000000000f1"},"p0":{"x":12},"p1":{"x":5}},"next":[19]},{"id":"20","do":"Random","next":[10,18,21]},
 {"id":"21","do":"SendEvent","in":{"event":{"s":"00000000000000e2"},"actor":{"x":4}},"next":[21]},{"id":"22","do":"SendEventGlobalNode","in":{"name":{"s":"00000000000000e2"}},"next":[22]},
 {"id":"23","do":"SetExternalScriptInt","in":{"actor":{"a":"0000000000000065"},"name":{"s":"00000000000000a1"},"value":{"x":19}},"next":[23]},{"id":"24","do":"SetExternalScriptString","in":{"actor":{"a":"0000000000000064"},"name":{"s":"00000000000000a3"},"value":{"x":20}},"next":[24]},
 {"id":"25","do":"WaitUntil","in":{"condition":{"x":6}},"next":[-1]},{"id":"26","do":"WaitForEvent","in":{"event":{"s":"00000000000000e1"}},"next":[26]},
 {"id":"27","do":"While","in":{"condition":{"x":2}},"next":[14,27]},{"id":"28","do":"SendEventNode","in":{"name":{"s":"00000000000000e1"},"actor":{"x":4}},"next":[28]},
 {"id":"29","do":"SetExternalScriptVector","in":{"actor":{"a":"0000000000000065"},"name":{"s":"00000000000000a4"},"value.y":{"x":30}},"next":[29]},{"id":"30","do":"End"},
 {"id":"31","do":"SetFunctionOutput","param":1,"in":{"value":{"x":10}},"next":[31]},{"id":"32","do":"SetFunctionOutput","param":0,"in":{"value":{"x":9}},"next":[-1]}]}"#;

/// What a stranger would put in place of a number or a hash.
const NUMBERS: [&str; 16] = [
    "0",
    "1",
    "2",
    "3",
    "-1",
    "11",
    "12",
    "63",
    "64",
    "1024",
    "2147483647",
    "-2147483648",
    "4294967296",
    "0.5",
    "3e38",
    "1e-45",
];

struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides.max(1)
    }
}

/// A server that answers and acts at random, with the values that are hardest to work with.
struct Chaos(Dice);

impl Host for Chaos {
    fn steps() -> &'static [HostStep<Self>] {
        const {
            &[
                HostStep::act("Say", &["n", "text", "place"], Chaos::say).price(3),
                HostStep::ask("Number", "out", &["n"], Chaos::number),
                HostStep::ask_text("Name", "out", &["n"], |c, _| {
                    Text::new(&"\u{20ac}x".repeat(c.0.throw(30)))
                }),
            ]
        }
    }

    fn out_of_time(&mut self) -> bool {
        self.0.throw(500) == 0
    }
}

impl Chaos {
    fn say(&mut self, call: &Call) -> Act {
        assert!(call.text(1).len() <= Text::MAX);
        match self.0.throw(3000) {
            0 => Act::Dropped,
            1..=50 => Act::Wait,
            51..=100 => Act::Exit(9),
            _ => Act::Done,
        }
    }

    fn number(&mut self, _: &Call) -> Value {
        let reals = [
            f32::NAN,
            f32::INFINITY,
            f32::MIN,
            1e-45,
            -0.0,
            2_147_483_648.0,
        ];
        let ints = [i32::MIN, i32::MAX, -1, 0, 7, 64];
        match self.0.throw(5) {
            0 => Value::Real(reals[self.0.throw(6)]),
            1 => Value::Symbol(u64::MAX),
            2 => Value::Vector([f32::NAN; 4]),
            _ => Value::Int(ints[self.0.throw(6)]),
        }
    }
}

/// The places of all numbers, words and names in a program: what lies between brackets, commas and colons.
fn words(text: &str) -> Vec<(usize, usize)> {
    let mut words = Vec::new();
    let mut from = 0;
    for (k, c) in text.char_indices() {
        if "[]{},: \n".contains(c) {
            if k > from {
                words.push((from, k));
            }
            from = k + 1;
        }
    }
    words
}

fn damage(text: &str, dice: &mut Dice) -> String {
    let mut text = text.to_string();
    for _ in 0..=dice.throw(4) {
        let words = words(&text);
        if words.is_empty() {
            return text;
        }
        let (from, to) = words[dice.throw(words.len())];
        let (other, end) = words[dice.throw(words.len())];
        match dice.throw(12) {
            0..=5 => {
                let same_kind = |w: &&(usize, usize)| {
                    let digit = |k: usize| {
                        text.as_bytes()[k].is_ascii_digit() || text.as_bytes()[k] == b'-'
                    };
                    digit(w.0) == digit(from)
                };
                let alike: Vec<_> = words.iter().filter(same_kind).collect();
                let new = alike[dice.throw(alike.len())];
                let new = text[new.0..new.1].to_string();
                text.replace_range(from..to, &new);
            }
            6..=8 => {
                let new = NUMBERS[dice.throw(NUMBERS.len())];
                if text[from..to].starts_with(|c: char| c.is_ascii_digit() || c == '-') {
                    text.replace_range(from..to, new);
                }
            }
            9 => text = text.replacen("\"000000", "\"ffffff", 1),
            // A piece doubled, or left out.
            10 if other > to => text.insert_str(end, &text[from..end].to_string()),
            _ if dice.throw(10) == 0 => text.truncate(from),
            _ => {}
        }
        text.truncate(
            (0..=text.len().min(60_000))
                .rev()
                .find(|n| text.is_char_boundary(*n))
                .unwrap_or(0),
        );
    }
    text
}

#[test]
fn damaged_programs_never_panic_or_go_over_the_limits() {
    let good = [
        EVERYTHING,
        EVERYTHING,
        include_str!("../examples/king_of_the_hill.json"),
        include_str!("../examples/infection.json"),
        include_str!("../examples/gun_game.json"),
    ];
    let limits = Limits {
        allow_missing_steps: true,
        ..Limits::default()
    };
    let undamaged =
        Program::<Chaos>::load(EVERYTHING, &Limits::default()).unwrap_or_else(|p| panic!("{p:#?}"));
    let undamaged = Arc::new(undamaged);

    let time = std::env::var("DAMAGED_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .map(Duration::from_secs);
    let began = Instant::now();
    let (mut rounds, mut loaded, mut acted, mut dearest) = (0u64, 0u64, 0u64, 0);
    while time.map_or(rounds < 4000, |time| began.elapsed() < time) {
        rounds += 1;
        let mut dice = Dice(0x5eed_0000 + rounds);
        let text = damage(good[dice.throw(good.len())], &mut dice);
        let Ok(program) = Program::<Chaos>::load(&text, &limits) else {
            continue;
        };
        loaded += 1;
        let rows = vec![
            Row::new(Arc::new(program), 0x64, 1),
            Row::new(undamaged.clone(), 0x65, 9).optional(),
        ];
        let mut map = Map::new(rows, rounds, limits).unwrap();
        let mut host = Chaos(Dice(rounds));
        for frame in 1..=40 {
            for name in [0xe1, 0xe2] {
                map.event(Event {
                    name,
                    object: dice.throw(3) as u64,
                    module: 9,
                    sender: Event::NOBODY,
                });
                map.player_event(Event::about(name, Event::NOBODY));
            }
            let end = map.frame(frame * 8333, &mut host);
            assert!(
                map.work() <= 330_000,
                "round {rounds}: {} units",
                map.work()
            );
            dearest = dearest.max(map.work());
            acted += u64::from(map.work() > 300);
            if end.is_some() {
                break;
            }
        }
    }
    println!(
        "{rounds} programs, {loaded} loaded, {acted} frames with work, dearest {dearest} units"
    );
    assert!(
        loaded * 4 > rounds && acted > loaded,
        "too few of them ran: {loaded} of {rounds}"
    );
}
