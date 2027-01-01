//! Steps about tethers. No level has one and the editor can't make one, so these find what the game finds on an object
//! without one: it holds nobody, and there is nothing to change. (See `scripts` for how these files work.)

use echo_script::{Act, Event, HostStep, Value};

use super::*;

const NUMBERS: &[&str] = &[
    "actorname", "componentname", "newlen", "newinitangl", "newconangle", "newcontime", "changelen", "changeinitangl", "changeconangl", "changecontime",
    "changejntoffset", "newjntoffset.x", "newjntoffset.y", "newjntoffset.z",
];

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::ask("R15NetTetherExpression", "hastarget", &["actor", "component"], |_, _| Value::Flag(false)),
        HostStep::ask("R15NetTetherExpression", "target", &["actor", "component"], |_, _| Value::Symbol(Event::NOBODY)),
        HostStep::act("R15NetTetherChangeParametersNode", NUMBERS, |_, _| Act::Done),
    ]
}
