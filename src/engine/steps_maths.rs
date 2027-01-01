//! Steps that only work something out from their inputs: springs, curves, times as text. (See `scripts` for how these
//! files work.) They ask nothing of the match, so a script that waits on them sleeps.

use std::fmt::Write as _;

use echo_script::{Call, HostStep, Text, Value};

use super::steps_objects::{four, numbers};
use super::*;

const SPRING: &[&str] = &["smoothtime", "deltatime", "current", "velocity", "target"];
const SPRING2: &[&str] =
    &["smoothtime", "deltatime", "current", "current.x", "current.y", "velocity", "velocity.x", "velocity.y", "target", "target.x", "target.y"];
const SPRING3: &[&str] = &[
    "smoothtime", "deltatime", "current", "current.x", "current.y", "current.z", "velocity", "velocity.x", "velocity.y", "velocity.z", "target",
    "target.x", "target.y", "target.z",
];
/// The game's step doesn't look at `usearclength` either.
const CURVE: &[&str] = &["t", "p0", "p0.x", "p0.y", "p1", "p1.x", "p1.y", "p2", "p2.x", "p2.y", "p3", "p3.x", "p3.y", "usearclength"];
const PLANE: &[&str] = &["vector", "vector.x", "vector.y", "vector.z", "normal", "normal.x", "normal.y", "normal.z"];
const TIME: &[&str] = &["value_in", "showminutes", "showseconds", "showtenths", "showhundredths", "digital"];

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        // The game's answer is a number, not a yes or no.
        HostStep::ask("EqualExpression", "output", &["inputa", "inputb"], |_, c| Value::Real(equal(c.real(0), c.real(1)))),
        HostStep::ask_text("secondstotime", "value_out", TIME, |_, c| time_text(c.real(0), [1, 2, 3, 4, 5].map(|k| c.flag(k)))),
        HostStep::ask_text("IntToStringWithOrdinalSuffix", "value_out", &["value_in", "uppercase"], |_, c| ordinal(c.int(0), c.flag(1))),
        HostStep::ask("CDSpringRealExpression", "out_current", SPRING, |_, c| Value::Real(spring_of(c).0)),
        HostStep::ask("CDSpringRealExpression", "out_velocity", SPRING, |_, c| Value::Real(spring_of(c).1)),
    ];
    rows.extend(numbers!("CDSpringReal2Expression", "out_current", SPRING2, |_: &mut Session, c: &Call| springs::<2>(c).0, 0 "x", 1 "y"));
    rows.extend(numbers!("CDSpringReal2Expression", "out_velocity", SPRING2, |_: &mut Session, c: &Call| springs::<2>(c).1, 0 "x", 1 "y"));
    rows.extend(numbers!("CDSpringReal3Expression", "out_current", SPRING3, |_: &mut Session, c: &Call| springs::<3>(c).0));
    rows.extend(numbers!("CDSpringReal3Expression", "out_velocity", SPRING3, |_: &mut Session, c: &Call| springs::<3>(c).1));
    rows.extend(numbers!("Real2BezierExpression", "output", CURVE, |_: &mut Session, c: &Call| curve(c.real(0), [1, 4, 7, 10].map(|k| lanes(c, k))), 0 "x", 1 "y"));
    rows.extend(numbers!("Real3ProjectOnPlaneExpression", "output", PLANE, |_: &mut Session, c: &Call| on_plane(lanes(c, 0), lanes(c, 4))));
    rows
}

/// The numbers of input `k`, given as one or, in the inputs after it, one by one.
pub fn lanes<const N: usize>(c: &Call, k: usize) -> [f32; N] {
    match c.input(k) {
        Value::Vector(v) => std::array::from_fn(|i| v[i]),
        _ => std::array::from_fn(|i| c.real(k + 1 + i)),
    }
}

/// As in the game, "no number" equals everything.
pub fn equal(a: f32, b: f32) -> f32 {
    let differ = (a - b).abs() > f32::EPSILON;
    if differ { 0.0 } else { 1.0 }
}

/// Moves `current` towards `target` like a spring that doesn't swing over. Gives the new place and speed.
fn spring(smooth: f32, dt: f32, current: f32, velocity: f32, target: f32) -> (f32, f32) {
    const NONE: f32 = 4.0 * f32::EPSILON;
    if smooth.abs() <= NONE {
        return (target, 0.0);
    }
    if dt.abs() <= NONE {
        return (current, velocity);
    }
    let pull = 2.0 / smooth;
    let fade = 1.0 / (pull * dt).exp();
    let away = current - target;
    let step = (velocity + away * pull) * dt;
    (target + (away + step) * fade, (velocity - step * pull) * fade)
}

fn spring_of(c: &Call) -> (f32, f32) {
    spring(c.real(0), c.real(1), c.real(2), c.real(3), c.real(4))
}

fn springs<const N: usize>(c: &Call) -> ([f32; 4], [f32; 4]) {
    let [current, velocity, target] = [0, 1, 2].map(|k| lanes::<N>(c, 2 + k * (N + 1)));
    let new: [(f32, f32); N] = std::array::from_fn(|i| spring(c.real(0), c.real(1), current[i], velocity[i], target[i]));
    (four(&new.map(|n| n.0)), four(&new.map(|n| n.1)))
}

fn curve(t: f32, points: [[f32; 2]; 4]) -> [f32; 4] {
    let u = 1.0 - t;
    let shares = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let along = |i: usize| points.iter().zip(shares).map(|(p, share)| p[i] * share).sum();
    [along(0), along(1), 0.0, 0.0]
}

/// The game takes the normal as it is, whatever its length.
fn on_plane(v: [f32; 3], normal: [f32; 3]) -> [f32; 4] {
    let over = v[0] * normal[0] + v[1] * normal[1] + v[2] * normal[2];
    [v[0] - over * normal[0], v[1] - over * normal[1], v[2] - over * normal[2], 0.0]
}

/// Minutes, `:` seconds, `.` tenths and hundredths, as far as each is shown. `whole` counts a started second in full.
fn time_text(seconds: f32, [minutes, shown, tenths, hundredths, whole]: [bool; 5]) -> Text {
    let seconds = if whole { seconds.ceil() } else { seconds };
    let full_minutes = (seconds * (1.0 / 60.0)).trunc();
    let rest = seconds - full_minutes * 60.0;
    let tenth = rest.fract() * 10.0;
    let mut out = Text::EMPTY;
    let mut put = |on: bool, part: std::fmt::Arguments| {
        if on {
            let _ = out.write_fmt(part);
        }
    };
    put(minutes, format_args!("{:02}", full_minutes as u64));
    put(minutes && shown, format_args!(":"));
    put(shown, format_args!("{:02}", rest as u64));
    put(shown && tenths, format_args!("."));
    put(tenths, format_args!("{}", tenth as u64));
    put(hundredths, format_args!("{}", (tenth.fract() * 10.0) as u64));
    out
}

/// The game looks only at the last digit: 11 becomes "11st".
fn ordinal(n: i32, uppercase: bool) -> Text {
    let [small, large] = match n.unsigned_abs() % 10 {
        1 => ["st", "ST"],
        2 => ["nd", "ND"],
        3 => ["rd", "RD"],
        _ => ["th", "TH"],
    };
    let mut out = Text::EMPTY;
    let _ = write!(out, "{n}{}", if uppercase { large } else { small });
    out
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with};
    use super::*;

    #[test]
    fn what_the_steps_work_out() {
        for (seconds, shown, text) in [
            (75.0, [true, true, false, false, false], "01:15"),
            (75.25, [true, true, true, true, false], "01:15.25"),
            (59.5, [true, true, false, false, true], "01:00"),
            (9.5, [false, true, true, false, false], "09.5"),
            (-3.0, [true, true, false, false, false], "00:00"),
            (75.0, [false; 5], ""),
        ] {
            assert_eq!(time_text(seconds, shown).as_str(), text);
        }
        let names = [(1, false), (2, true), (3, false), (11, false), (20, true), (-1, false)].map(|(n, up)| ordinal(n, up));
        assert_eq!(names.each_ref().map(|t| t.as_str()), ["1st", "2ND", "3rd", "11st", "20TH", "-1st"]);
        assert_eq!([equal(1.0, 1.0), equal(1.0, 1.001), equal(f32::NAN, 1.0)], [1.0, 0.0, 1.0]);
        assert_eq!(on_plane([1.0, 2.0, 3.0], [0.0, 1.0, 0.0]), [1.0, 0.0, 3.0, 0.0]);
        let points = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
        assert_eq!([curve(0.0, points)[0], curve(0.5, points)[0], curve(0.5, points)[1], curve(1.0, points)[0]], [0.0, 0.5, 0.75, 1.0]);

        assert_eq!(spring(0.0, 0.1, 1.0, 5.0, 3.0), (3.0, 0.0));
        assert_eq!(spring(1.0, 0.0, 1.0, 5.0, 3.0), (1.0, 5.0));
        let (mut at, mut speed) = (0.0, 0.0);
        for _ in 0..100 {
            (at, speed) = spring(0.2, 0.05, at, speed, 10.0);
            assert!(at < 10.001);
        }
        assert!((at - 10.0).abs() < 0.001 && speed.abs() < 0.01);
    }

    /// Guards the order of the inputs, which the functions alone don't show.
    #[test]
    fn inputs_reach_the_right_place() {
        let mut s = match_with(&[]);
        let spring = r#"{"smoothtime": {"r": 0.0}, "deltatime": {"r": 0.1}, "current.y": {"r": 1.0}, "target.y": {"r": 4.0}, "target.x": {"r": 2.0}}"#;
        let plane = r#"{"vector.x": {"r": 5.0}, "vector.z": {"r": 7.0}, "normal.x": {"r": 1.0}}"#;
        let got = answers(
            &mut s,
            &[
                ("CDSpringReal3Expression", "out_current.y", spring),
                ("CDSpringReal2Expression", "out_current.x", spring),
                ("Real3ProjectOnPlaneExpression", "output.x", plane),
                ("Real3ProjectOnPlaneExpression", "output.z", plane),
            ],
        );
        assert_eq!(got, [4.0, 2.0, 0.0, 7.0].map(Value::Real));
    }
}
