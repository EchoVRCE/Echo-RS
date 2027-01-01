//! Steps about turns: from a direction, as angles, between two of them, and those of an object. (See `scripts` for how
//! these files work.) A turn is a quaternion x, y, z, w. The first ones only work something out from their inputs.

use echo_script::{Call, HostStep, Value};

use super::steps_maths::lanes;
use super::steps_objects::objects::{NO_TURN, Turn, V3, both, cross, dot, inverse, to_angles, unit, whole_turn};
use super::steps_objects::{four, numbers, own_if_unset};
use super::*;

const DIRECTION: &[&str] = &["dirvec", "dirvec.x", "dirvec.y", "dirvec.z"];
const TWO_DIRECTIONS: &[&str] = &["base", "base.x", "base.y", "base.z", "goal", "goal.x", "goal.y", "goal.z"];
const ONE: &[&str] = &["rotation", "rotation.x", "rotation.y", "rotation.z", "rotation.w"];
const TWO: &[&str] = &["from", "from.x", "from.y", "from.z", "from.w", "to", "to.x", "to.y", "to.z", "to.w"];
const PLACE: &[&str] = &["actor", "component"];
const WITHIN: &[&str] = &["actor", "component", "offset", "offset.x", "offset.y", "offset.z", "offset.w"];
const SPRING: &[&str] = &[
    "smoothtime", "deltatime", "current", "current.x", "current.y", "current.z", "current.w", "velocity", "velocity.x", "velocity.y",
    "velocity.z", "velocity.w", "target", "target.x", "target.y", "target.z", "target.w",
];

const FORWARD: V3 = [0.0, 0.0, 1.0];
/// Less than this counts as none, as in the game.
const NONE: f32 = 4.0 * f32::EPSILON;

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows: Vec<HostStep<Session>> = vec![
        HostStep::ask("RotationToAngleAxisExpression", "angle", ONE, |_, c| Value::Real(angle_and_axis(lanes(c, 0)).0)),
        HostStep::ask("RotationAngularDistanceExpression", "angle", TWO, |_, c| Value::Real(distance(lanes(c, 0), lanes(c, 5)))),
        HostStep::ask("DistanceFromOriginExpression", "output", &["actor"], |s, c| {
            let at = s.scripts.state.objects.place(own_if_unset(c, 0)).at;
            Value::Real(dot(at, at).sqrt())
        }),
    ];
    rows.extend(numbers!("RotationToAngleAxisExpression", "axis", ONE, |_: &mut Session, c: &Call| angle_and_axis(lanes(c, 0)).1));
    rows.extend(numbers!("RotationFromForwardExpression", "rotation", DIRECTION, |_: &mut Session, c: &Call| along(FORWARD, lanes(c, 0)), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!("RotationFromForwardEulerExpression", "value_out", DIRECTION, |_: &mut Session, c: &Call| {
        let [pitch, yaw, roll] = to_angles(along(FORWARD, lanes(c, 0)));
        [yaw, pitch, roll]
    }));
    rows.extend(numbers!("EulerRotationFromVectorsExpression", "output", TWO_DIRECTIONS, |_: &mut Session, c: &Call| to_angles(along(lanes(c, 0), lanes(c, 4)))));
    rows.extend(numbers!("TransformLocalToWorldExpression", "position", PLACE, |s: &mut Session, c: &Call| s.scripts.state.objects.place(own_if_unset(c, 0)).at));
    rows.extend(numbers!("TransformLocalToWorldExpression", "rotation", PLACE, |s: &mut Session, c: &Call| turn_of(s, c), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!("RotationLocalToWorldExpression", "output", WITHIN, |s: &mut Session, c: &Call| both(turn_of(s, c), whole_turn(lanes(c, 2))), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!("RotationWorldToLocalExpression", "output", WITHIN, |s: &mut Session, c: &Call| both(inverse(turn_of(s, c)), whole_turn(lanes(c, 2))), 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!("CDSpringRotationExpression", "out_current", SPRING, |_: &mut Session, c: &Call| spring_of(c).0, 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!("CDSpringRotationExpression", "out_velocity", SPRING, |_: &mut Session, c: &Call| spring_of(c).1, 0 "x", 1 "y", 2 "z", 3 "w"));
    rows
}

fn turn_of(s: &mut Session, c: &Call) -> Turn {
    s.scripts.state.objects.place(own_if_unset(c, 0)).turn
}

/// The shortest turn from one direction to another. As in the game, straight back is no turn.
fn along(from: V3, to: V3) -> Turn {
    let (Some(from), Some(to)) = (unit(from), unit(to)) else { return NO_TURN };
    let double_w = (2.0 + 2.0 * dot(from, to).clamp(-0.99999, 1.0)).sqrt();
    let [x, y, z] = cross(from, to).map(|v| v / double_w);
    whole_turn([x, y, z, double_w / 2.0])
}

/// In radians.
fn angle_and_axis(q: Turn) -> (f32, V3) {
    match unit([q[0], q[1], q[2]]) {
        Some(axis) if q[0] * q[0] + q[1] * q[1] + q[2] * q[2] > f32::EPSILON => (2.0 * q[3].clamp(-1.0, 1.0).acos(), axis),
        _ => (0.0, [1.0, 0.0, 0.0]),
    }
}

/// In radians, the short way round.
fn distance(a: Turn, b: Turn) -> f32 {
    let along = lanes_dot(a, b);
    if (1.0 - along * along).abs().sqrt() < NONE { 0.0 } else { 2.0 * along.abs().min(1.0).acos() }
}

fn lanes_dot(a: Turn, b: Turn) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn spring_of(c: &Call) -> (Turn, Turn) {
    let or_none = |q: Turn| if lanes_dot(q, q) < f32::EPSILON { NO_TURN } else { q };
    let [current, velocity, target] = [2, 7, 12].map(|k| or_none(lanes(c, k)));
    let (current, velocity) = spring(c.real(0), c.real(1), current, velocity, target);
    let finite = |q: Turn, otherwise: Turn| if q.iter().all(|x| x.is_finite()) { q } else { otherwise };
    (finite(current, target), finite(velocity, NO_TURN))
}

/// Turns `current` towards `target` like a spring that doesn't swing over. The speed is a turn too, one second's worth.
/// Close to the target the game replaces the powers of turns by straight lines, so this does as well.
fn spring(smooth: f32, dt: f32, current: Turn, velocity: Turn, target: Turn) -> (Turn, Turn) {
    if smooth == 0.0 {
        return (target, NO_TURN);
    }
    let pull = 2.0 / smooth;
    let x = pull * dt;
    let fade = 1.0 / (1.0 + x + x * x * (0.48 + 0.235 * x));
    let toward = lanes_dot(current, target);
    let away = both(inverse(target), current);
    let away = if toward <= 0.0 { away.map(|n| -n) } else { away };
    if toward.abs() < 0.3 {
        let sped = both(velocity, power(away, pull));
        let left = both(away, power(sped, dt));
        return (both(target, power(left, fade)), power(both(inverse(power(sped, x)), velocity), fade));
    }
    let blend = |from: Turn, to: Turn, share: f32| -> Turn { std::array::from_fn(|k| from[k] + share * (to[k] - from[k])) };
    let sped = whole_turn(blend(velocity, both(velocity, away), pull));
    let left = whole_turn(blend(away, both(away, sped), dt));
    let new = whole_turn(blend(target, both(target, left), fade));
    let slower = if sped[3] < 0.0 { x } else { -x };
    let slower = [slower * sped[0], slower * sped[1], slower * sped[2], 1.0 + slower * (sped[3] - 1.0)];
    let rest = both(slower, velocity);
    let share = if rest[3] < 0.0 { -fade } else { fade };
    (new, [share * rest[0], share * rest[1], share * rest[2], 1.0 + share * (rest[3] - 1.0)])
}

/// The same axis, `share` times the angle.
fn power(q: Turn, share: f32) -> Turn {
    let half = if q[3].abs() < 1.0 { q[3].acos() } else { 0.0 };
    let sine = half.sin();
    let long = if sine.abs() >= NONE { half / sine } else { 1.0 };
    let v = [q[0], q[1], q[2]].map(|x| x * long * share);
    let angle = dot(v, v).sqrt();
    let short = if angle.sin().abs() >= NONE { angle.sin() / angle } else { 1.0 };
    [v[0] * short, v[1] * short, v[2] * short, angle.cos()]
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;

    use super::super::steps_players::tests::{answers, match_with};
    use super::super::steps_objects::objects::{Objects, about};
    use super::*;

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn directions_become_turns_and_angles() {
        let mut s = match_with(&[]);
        let right = r#"{"dirvec": {"v": [2.0, 0.0, 0.0]}}"#;
        let quarter = r#"{"rotation.y": {"r": 0.70710677}, "rotation.w": {"r": 0.70710677}}"#;
        let apart = r#"{"from.w": {"r": 1.0}, "to.y": {"r": 0.70710677}, "to.w": {"r": 0.70710677}}"#;
        let up = r#"{"base.z": {"r": 1.0}, "goal.x": {"r": 3.0}}"#;
        let got = answers(
            &mut s,
            &[
                ("RotationFromForwardExpression", "real rotation.y", right),
                ("RotationFromForwardEulerExpression", "real value_out.x", right),
                ("RotationToAngleAxisExpression", "real angle", quarter),
                ("RotationToAngleAxisExpression", "real axis.y", quarter),
                ("RotationAngularDistanceExpression", "real angle", apart),
                ("EulerRotationFromVectorsExpression", "real output.y", up),
                ("RotationFromForwardExpression", "real rotation.w", r#"{"dirvec.z": {"r": -1.0}}"#),
                ("CDSpringRotationExpression", "real out_current.y", r#"{"target.y": {"r": 1.0}}"#),
                ("CDSpringRotationExpression", "real out_velocity.w", r#"{"target.y": {"r": 1.0}}"#),
            ],
        );
        let got: Vec<f32> = got.into_iter().map(Value::real).collect();
        assert!(close(&got, &[0.70710677, 90.0, PI / 2.0, 1.0, PI / 2.0, 90.0, 1.0, 1.0, 1.0]), "{got:?}");
    }

    #[test]
    fn an_objects_own_turn_counts() {
        let mut s = match_with(&[]);
        let actor = 0x77u64;
        s.scripts.state.objects.objects = Objects::new(MAX_SLOTS, &[actor], 1).unwrap();
        s.scripts.state.objects.stand(actor, [3.0, 4.0, 0.0], about([0.0, 1.0, 0.0], PI / 2.0));
        let on = format!(r#"{{"actor": {{"s": "{actor:016x}"}}, "offset.w": {{"r": 1.0}}}}"#);
        let of = format!(r#"{{"actor": {{"s": "{actor:016x}"}}}}"#);
        let got = answers(
            &mut s,
            &[
                ("RotationLocalToWorldExpression", "real output.y", &on),
                ("RotationWorldToLocalExpression", "real output.y", &on),
                ("TransformLocalToWorldExpression", "real rotation.w", &of),
                ("TransformLocalToWorldExpression", "real position.y", &of),
                ("DistanceFromOriginExpression", "real output", &of),
            ],
        );
        let got: Vec<f32> = got.into_iter().map(Value::real).collect();
        assert!(close(&got, &[0.70710677, -0.70710677, 0.70710677, 4.0, 5.0]), "{got:?}");
    }

    /// Guards both ways of the spring: it arrives from near and from far and doesn't swing past.
    #[test]
    fn the_spring_arrives() {
        for degrees in [20.0f32, 80.0, 160.0, 175.0] {
            let target = about([0.0, 1.0, 0.0], degrees.to_radians());
            let (mut at, mut speed, mut before) = (NO_TURN, NO_TURN, degrees.to_radians());
            for _ in 0..200 {
                (at, speed) = spring(0.2, 0.01, at, speed, target);
                let left = distance(at, target);
                assert!(left < before + 2e-3, "{degrees}: {left} after {before}");
                before = left;
            }
            assert!(before < 0.01 && close(&speed, &NO_TURN), "{degrees}: {before} {speed:?}");
        }
        assert_eq!(spring(0.0, 0.1, NO_TURN, NO_TURN, about([1.0, 0.0, 0.0], 1.0)).1, NO_TURN);
    }
}
