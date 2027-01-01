//! Plays a program with the events from an input file and prints what it does.
//!
//!     cargo run --example play examples/king_of_the_hill.json tests/data/king_of_the_hill.input.tsv
//!
//! Input lines: `<frame> <tab> <what> <tab> ...`, `#` for remarks.
//!   player <id> <team>     joins; 0 is blue, 1 orange
//!   enter <id>, leave <id> goes onto the hill, leaves it
//!   killed <id> <by>       dies; the event doesn't say who
//!   respawn <id>           lives again
//!   end
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use echo_script::{Act, Call, Event, Host, HostStep, Limits, Map, Program, Row, Value, symbol};

const NOBODY: u64 = 0xffff_ffff;

/// A server just big enough for the three examples. Writes down everything the scripts do.
#[derive(Default)]
struct Tape {
    teams: BTreeMap<u64, i32>,
    on_hill: BTreeSet<u64>,
    dead: BTreeSet<u64>,
    hits: BTreeMap<u64, u64>,
    shared: BTreeMap<u64, i32>,
    out: String,
}

impl Host for Tape {
    fn steps() -> &'static [HostStep<Self>] {
        const {
            &[
                HostStep::ask("R15NetInt", "value_out", &["name"], Tape::shared),
                HostStep::ask("R15NetUserExpression", "teamid", &["userid"], Tape::team),
                HostStep::ask(
                    "R15NetUserSlotToUserIdExpression",
                    "userid",
                    &["userslot"],
                    |t, c| t.nth_or_nobody(t.teams.keys().copied(), c.int(0)),
                ),
                HostStep::ask(
                    "R15NetUserIdToActorExpression",
                    "actor",
                    &["userid"],
                    |_, c| c.input(0),
                ),
                HostStep::ask(
                    "R15NetUserInVolumeExpression",
                    "output",
                    &["userid", "volume"],
                    |t, c| Value::Flag(t.on_hill.contains(&c.symbol(0))),
                ),
                HostStep::ask(
                    "R15NetDamageableIsDeadExpression",
                    "output",
                    &["actor"],
                    |t, c| Value::Flag(t.dead.contains(&c.symbol(0))),
                ),
                HostStep::ask("R15NetPeerExpression", "allpeers", &[], |_, _| Value::None),
                HostStep::ask("R15NetGameExpression", "blueteamcount", &[], |t, _| {
                    Value::Int(t.team_of(0).count() as i32)
                }),
                HostStep::ask("R15NetGameExpression", "orangeteamcount", &[], |t, _| {
                    Value::Int(t.team_of(1).count() as i32)
                }),
                HostStep::ask(
                    "R15NetTeamSlotToUserIdExpression",
                    "userid",
                    &["teamid", "teamslot"],
                    |t, c| t.nth_or_nobody(t.team_of(c.int(0)), c.int(1)),
                ),
                HostStep::ask(
                    "R15NetDamageableLastHitShooterExpression",
                    "output",
                    &["actor"],
                    Tape::shooter,
                ),
                HostStep::act("R15NetSetInt", &["name", "value"], Tape::set_shared),
                HostStep::act(
                    "R15NetChangeTeamNode",
                    &["userid", "newteamid"],
                    Tape::change_team,
                ),
                HostStep::act(
                    "R15NetSendEventNode",
                    &["name", "peer", "relay"],
                    Tape::note,
                ),
                HostStep::act(
                    "R15NetPlayerEquipmentSetWeaponSlotNode",
                    &["actor", "arg1"],
                    Tape::note,
                ),
                HostStep::act("R15NetReturnToLobbyNode", &[], Tape::note),
            ]
        }
    }

    fn sent(&mut self, event: &Event) {
        self.out += &format!("\tevent {:016x}\n", event.name);
    }
}

impl Tape {
    fn team_of(&self, team: i32) -> impl Iterator<Item = u64> {
        self.teams
            .iter()
            .filter(move |(_, t)| **t == team)
            .map(|(id, _)| *id)
    }

    fn nth_or_nobody(&self, mut ids: impl Iterator<Item = u64>, n: i32) -> Value {
        Value::Symbol(ids.nth(n as usize).unwrap_or(NOBODY))
    }

    fn shared(&mut self, call: &Call) -> Value {
        Value::Int(self.shared.get(&call.symbol(0)).copied().unwrap_or(0))
    }

    fn team(&mut self, call: &Call) -> Value {
        Value::Int(self.teams.get(&call.symbol(0)).copied().unwrap_or(-1))
    }

    fn shooter(&mut self, call: &Call) -> Value {
        Value::Symbol(self.hits.get(&call.symbol(0)).copied().unwrap_or(NOBODY))
    }

    fn set_shared(&mut self, call: &Call) -> Act {
        if self.shared.insert(call.symbol(0), call.int(1)) == Some(call.int(1)) {
            Act::Done
        } else {
            self.note(call)
        }
    }

    fn change_team(&mut self, call: &Call) -> Act {
        match self.teams.get_mut(&call.symbol(0)) {
            Some(team) if *team != call.int(1) => {
                *team = call.int(1);
                self.note(call)
            }
            _ => Act::Done,
        }
    }

    fn note(&mut self, call: &Call) -> Act {
        let step = &Tape::steps()[call.step];
        let inputs = step.inputs.iter().enumerate().filter_map(|(k, name)| {
            Some(match call.input(k) {
                Value::Int(i) => format!("{name}=i:{i}"),
                Value::Flag(b) => format!("{name}=b:{}", u8::from(b)),
                Value::Symbol(s) => format!("{name}=s:{s:016x}"),
                Value::None => return None,
                other => panic!("{other:?} isn't in these scripts"),
            })
        });
        let inputs = inputs.collect::<Vec<_>>().join(" ");
        self.out += &format!("{:.3}\t{}\t{inputs}\n", call.now_us as f64 / 1e6, step.name);
        Act::Done
    }
}

pub fn play(program: &str, input: &str) -> String {
    let limits = Limits::default();
    let program =
        Program::load(program, &limits).unwrap_or_else(|problems| panic!("{problems:#?}"));
    let mut map = Map::new(vec![Row::new(Arc::new(program), 1, 2)], 77, limits).unwrap();
    let mut tape = Tape::default();
    let mut frame = 0;
    for line in input.lines().filter(|l| !l.starts_with('#')) {
        let line: Vec<&str> = line.split('\t').collect();
        let number = |k: usize| line[k].parse::<u64>().unwrap();
        while frame < number(0) {
            frame += 1;
            assert_eq!(map.frame(frame as i64 * (1_000_000 / 120), &mut tape), None);
        }
        match line[1] {
            "player" => drop(tape.teams.insert(number(2), number(3) as i32)),
            "enter" => drop(tape.on_hill.insert(number(2))),
            "leave" => drop(tape.on_hill.remove(&number(2))),
            "killed" => {
                tape.dead.insert(number(2));
                tape.hits.insert(number(2), number(3));
                map.event(Event::about(symbol("onkilled"), number(2)));
            }
            "respawn" => {
                tape.dead.remove(&number(2));
                map.event(Event::about(symbol("delegate_OnRespawn"), number(2)));
            }
            _ => assert_eq!(line[1], "end"),
        }
    }
    assert_eq!((map.fault(0), map.dropped_events()), (None, 0));
    tape.out + "end\tfaults 0\n"
}

fn main() {
    let files: Vec<String> = std::env::args()
        .skip(1)
        .map(|f| std::fs::read_to_string(f).unwrap())
        .collect();
    let [program, input] = &files[..] else {
        panic!("play <program.json> <input.tsv>");
    };
    print!("{}", play(program, input));
}
