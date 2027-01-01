//! What made-up modes cost per frame: `cargo run --release --example bench [frames]`.
//!
//! Twelve players walk through each mode. One unit is about one step, or one value a step works out. Every frame of the script is timed five times over, and the least counts.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::time::Instant;

use echo_script::{Act, Call, Event, Host, HostStep, Limits, Map, Program, Row, Value, symbol};

const RUNS: usize = 5;
const PLAYERS: i32 = 12;
const NOBODY: i32 = -1;

/// Name, program, on how many objects.
const MODES: [(&str, &str, u64); 6] = [
    ("tag", include_str!("modes/tag.json"), 1),
    ("race", include_str!("modes/race.json"), 1),
    ("door puzzle", include_str!("modes/door.json"), 1),
    ("infection", include_str!("modes/infection.json"), 1),
    ("500 objects", include_str!("modes/objects.json"), 500),
    ("1000 objects", include_str!("modes/objects.json"), 1000),
];

/// Players walk in circles, and numbers the scripts share are kept in a list.
#[derive(Default)]
struct Room {
    seconds: f32,
    shared: Vec<(u64, i32)>,
    calls: u64,
}

fn body_of(user: i32) -> u64 {
    0xb0d1_0000_0000_0000 | u64::from(user as u32)
}

impl Room {
    fn place(&self, user: i32) -> [f32; 3] {
        let angle = self.seconds * 0.3 + user as f32;
        [10.0 * angle.cos(), 0.0, 10.0 * angle.sin()]
    }

    fn user(&self, body: u64) -> i32 {
        let user = body as u32 as i32;
        if body == body_of(user) { user } else { NOBODY }
    }

    fn share(&mut self, call: &Call) -> Act {
        let (name, value) = (call.symbol(0), call.int(1));
        match self.shared.iter_mut().find(|s| s.0 == name) {
            Some(shared) => shared.1 = value,
            None => self.shared.push((name, value)),
        }
        Act::Done
    }

    /// Who stands in a zone, 4 m wide, somewhere on the players' circle.
    fn inside(&self, zone: u64) -> impl Iterator<Item = i32> {
        let angle = (zone % 7) as f32;
        let centre = [10.0 * angle.cos(), 10.0 * angle.sin()];
        (0..PLAYERS).filter(move |user| {
            let [x, _, z] = self.place(*user);
            (x - centre[0]).abs() < 2.0 && (z - centre[1]).abs() < 2.0
        })
    }
}

impl Host for Room {
    fn steps() -> &'static [HostStep<Self>] {
        const {
            &[
                HostStep::ask("R15NetInt", "value_out", &["name"], |s, c| {
                    let shared = s.shared.iter().find(|s| s.0 == c.symbol(0));
                    Value::Int(shared.map_or(0, |s| s.1))
                }),
                HostStep::ask("R15NetGameExpression", "numberofrealusers", &[], |_, _| {
                    Value::Int(PLAYERS)
                }),
                HostStep::ask(
                    "R15NetUserSlotToUserIdExpression",
                    "userid",
                    &["userslot"],
                    |_, c| {
                        let slot = c.int(0);
                        Value::Int(if (0..PLAYERS).contains(&slot) {
                            slot
                        } else {
                            NOBODY
                        })
                    },
                ),
                HostStep::ask("R15NetUserExpression", "isplayer", &["userid"], |_, c| {
                    Value::Flag(c.int(0) >= 0)
                }),
                HostStep::ask("R15NetUserExpression", "userslot", &["userid"], |_, c| {
                    Value::Int(c.int(0))
                }),
                HostStep::ask("R15NetUserExpression", "teamid", &["userid"], |_, c| {
                    Value::Int(c.int(0) & 1)
                }),
                HostStep::ask(
                    "R15NetUserIdToActorExpression",
                    "actor",
                    &["userid"],
                    |_, c| Value::Symbol(body_of(c.int(0))),
                ),
                HostStep::ask(
                    "R15NetActorToUserIdExpression",
                    "userid",
                    &["actor"],
                    |s, c| Value::Int(s.user(c.symbol(0))),
                ),
                HostStep::ask(
                    "NodeIDToActorExpression",
                    "actordata",
                    &["actor"],
                    |_, c| Value::Symbol(c.symbol(0)),
                ),
                HostStep::ask("ActorExpression", "nodeid", &["actor"], |_, c| {
                    Value::Symbol(c.symbol(0))
                }),
                HostStep::ask(
                    "DistanceExpression",
                    "output",
                    &["actor", "targetactor"],
                    |s, c| {
                        let [a, b] = [0, 1].map(|k| s.place(s.user(c.symbol(k))));
                        let squares = [0, 2].map(|k: usize| (a[k] - b[k]).powi(2));
                        Value::Real((squares[0] + squares[1]).sqrt())
                    },
                ),
                HostStep::ask(
                    "R15NetVolumeNumberOfPlayersInVolumeExpression",
                    "output",
                    &["actor"],
                    |s, c| Value::Int(s.inside(c.symbol(0)).count() as i32),
                ),
                HostStep::ask(
                    "R15NetVolumeUserIdAtIndexExpression",
                    "output",
                    &["actor", "index"],
                    |s, c| {
                        let mut inside = s.inside(c.symbol(0));
                        Value::Int(inside.nth(c.int(1).max(0) as usize).unwrap_or(NOBODY))
                    },
                ),
                HostStep::ask("TransformExpression", "position.x", &["actor"], |_, c| {
                    Value::Real(c.actor as u16 as f32)
                }),
                HostStep::ask("TransformExpression", "position.y", &["actor"], |_, _| {
                    Value::Real(1.0)
                }),
                HostStep::ask("TransformExpression", "position.z", &["actor"], |_, _| {
                    Value::Real(0.0)
                }),
                HostStep::act("R15NetSetInt", &["name", "value"], Room::share),
                HostStep::act("R15NetSetFlag", &["name", "value"], Room::share),
                HostStep::act(
                    "TransformSetPositionNode",
                    &["position.x", "position.y", "position.z"],
                    |s, _| {
                        s.calls += 1;
                        Act::Done
                    },
                ),
            ]
        }
    }
}

fn main() {
    let frames = std::env::args().nth(1).and_then(|n| n.parse().ok());
    let frames = frames.unwrap_or(7200);
    // The modes may do things this room doesn't know, such as showing an effect. They cost nothing here.
    let limits = Limits {
        allow_missing_steps: true,
        ..Limits::default()
    };
    println!(
        "mode              mean us  middle     99%  slowest   units a frame   ns a unit   KB running"
    );
    for (name, text, copies) in MODES {
        let program = Program::<Room>::load(text, &limits);
        let program = Arc::new(program.unwrap_or_else(|problems| panic!("{problems:#?}")));
        let bytes = program.running_bytes(&limits) * copies as usize;
        let mut times = vec![f64::MAX; frames];
        let mut units = 0u64;
        for _ in 0..RUNS {
            let rows = (0..copies).map(|k| Row::new(program.clone(), 0x0b_0000 + k, 2));
            let mut map = Map::new(rows.collect(), 77, limits).unwrap();
            let mut room = Room::default();
            units = 0;
            for (frame, least) in (1i64..).zip(&mut times) {
                room.seconds = frame as f32 / 120.0;
                if frame % 240 == 0 {
                    let user = (frame / 240 % i64::from(PLAYERS)) as i32;
                    let gate = format!("mpl_mode_race/race_gate_{}", frame / 240 % 3);
                    map.event(Event::about(symbol(&gate), body_of(user)));
                }
                let began = Instant::now();
                let end = map.frame(frame * 1_000_000 / 120, &mut room);
                *least = least.min(began.elapsed().as_secs_f64() * 1e6);
                assert_eq!(end, None, "{:?}", map.fault(0));
                units += u64::from(map.work());
            }
        }
        let whole: f64 = times.iter().sum();
        times.sort_by(f64::total_cmp);
        println!(
            "{name:<14} {:>10.3} {:>7.1} {:>7.1} {:>8.1} {:>15.1} {:>11.1} {:>12}",
            whole / frames as f64,
            times[frames / 2],
            times[frames * 99 / 100],
            times[frames - 1],
            units as f64 / frames as f64,
            whole * 1000.0 / units as f64,
            bytes / 1024,
        );
    }
}
