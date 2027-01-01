//! More steps that only work something out from their inputs: angles, turned vectors, curves and cones. (See `scripts` for
//! how these files work.)

use echo_script::{Call, HostStep, Value};

use super::steps_objects::objects::{self, V3};
use super::steps_objects::{four, numbers, rotation, vector};
use super::*;

const ANGLE: &[&str] = &["input", "indegrees"];
const POINT: &[&str] = &["input", "input.x", "input.y", "input.z", "degrees"];
const BALL: &[&str] = &["radius", "theta", "phi", "degrees"];
const TURNED: &[&str] = &["vector", "vector.x", "vector.y", "vector.z", "eulerangles", "eulerangles.x", "eulerangles.y", "eulerangles.z"];
const CURVE: &[&str] = &[
    "t", "p0", "p0.x", "p0.y", "p0.z", "p1", "p1.x", "p1.y", "p1.z", "p2", "p2.x", "p2.y", "p2.z", "p3", "p3.x", "p3.y", "p3.z", "usearclength",
];
const CONE: &[&str] = &[
    "point", "point.x", "point.y", "point.z", "tippos", "tippos.x", "tippos.y", "tippos.z", "direction", "direction.x", "direction.y", "direction.z",
    "direction.w", "radius", "length",
];
/// The game measures a curve in this many pieces.
const PIECES: usize = 16;

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::ask("CosExpression", "output", ANGLE, |_, c| Value::Real(radians(c.real(0), c.flag(1)).cos())),
        HostStep::ask("SinExpression", "output", ANGLE, |_, c| Value::Real(radians(c.real(0), c.flag(1)).sin())),
        HostStep::ask("CartesianToSphericalCoordinatesExpression", "radius", POINT, |_, c| Value::Real(spherical(vector(c, 0), c.flag(4))[0])),
        HostStep::ask("CartesianToSphericalCoordinatesExpression", "theta", POINT, |_, c| Value::Real(spherical(vector(c, 0), c.flag(4))[1])),
        HostStep::ask("CartesianToSphericalCoordinatesExpression", "phi", POINT, |_, c| Value::Real(spherical(vector(c, 0), c.flag(4))[2])),
        HostStep::ask("PointInConeExpression", "output", CONE, |_, c| Value::Flag(in_cone(c))),
    ];
    rows.extend(numbers!("SphericalToCartesianCoordinatesExpression", "output", BALL, |_: &mut Session, c: &Call| {
        cartesian(c.real(0), radians(c.real(1), c.flag(3)), radians(c.real(2), c.flag(3)))
    }));
    rows.extend(numbers!("RotateVectorExpression", "output", TURNED, |_: &mut Session, c: &Call| {
        objects::turn(objects::from_angles(vector(c, 4)), vector(c, 0))
    }));
    rows.extend(numbers!("Real3BezierExpression", "output", CURVE, |_: &mut Session, c: &Call| {
        let points = [1, 5, 9, 13].map(|k| vector(c, k));
        on_curve(points, if c.flag(17) { share_by_length(points, c.real(0)) } else { c.real(0) })
    }));
    rows
}

fn radians(angle: f32, in_degrees: bool) -> f32 {
    if in_degrees { angle.to_radians() } else { angle }
}

/// Radius, the angle round about y from x to z, and the angle from straight up.
fn spherical(p: V3, in_degrees: bool) -> V3 {
    let radius = objects::dot(p, p).sqrt();
    let from_up = if radius > 0.0 { p[1] / radius } else { 0.0 };
    let angles = [p[2].atan2(p[0]), from_up.clamp(-1.0, 1.0).acos()].map(|a| if in_degrees { a.to_degrees() } else { a });
    [radius, angles[0], angles[1]]
}

fn cartesian(radius: f32, theta: f32, phi: f32) -> V3 {
    let flat = phi.sin() * radius;
    [flat * theta.cos(), phi.cos() * radius, flat * theta.sin()]
}

fn on_curve(points: [V3; 4], t: f32) -> V3 {
    let u = 1.0 - t;
    let shares = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    std::array::from_fn(|k| points.iter().zip(shares).map(|(p, share)| p[k] * share).sum())
}

/// The `t` at which a share of the curve's length lies behind it. As in the game the last piece isn't measured: the whole
/// length ends one piece before the end.
fn share_by_length(points: [V3; 4], share: f32) -> f32 {
    if share <= 0.0 || share >= 1.0 {
        return share;
    }
    let mut behind = [0.0; PIECES];
    let mut last = points[0];
    for k in 1..PIECES {
        let at = on_curve(points, k as f32 / PIECES as f32);
        let step = objects::sub(at, last);
        behind[k] = behind[k - 1] + objects::dot(step, step).sqrt();
        last = at;
    }
    let target = behind[PIECES - 1] * share;
    let next = behind.partition_point(|length| *length <= target).clamp(1, PIECES - 1);
    let piece = behind[next] - behind[next - 1];
    let part = if piece > 0.0 { (target - behind[next - 1]) / piece } else { 0.0 };
    ((next - 1) as f32 + part) / PIECES as f32
}

/// `direction` is a turn: the cone opens along its z.
fn in_cone(c: &Call) -> bool {
    let (radius, length) = (c.real(13), c.real(14));
    let way = objects::sub(vector(c, 0), vector(c, 4));
    let away = objects::dot(way, way).sqrt();
    let along = objects::dot(way, objects::turn(rotation(c, 8), [0.0, 0.0, 1.0]));
    away <= length && along >= away * length / radius.hypot(length)
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with};
    use super::*;

    fn numbers_of(questions: &[(&str, &str, &str)]) -> Vec<f32> {
        answers(&mut match_with(&[(0, 0)]), questions).iter().map(|v| (v.real() * 1000.0).round() / 1000.0).collect()
    }

    /// Guards the game's own rule that these two take radians unless told otherwise.
    #[test]
    fn angles_and_points_turn_as_in_the_game() {
        let up = r#"{"input": {"v": [0, 2, 0]}, "degrees": {"b": true}}"#;
        let side = r#"{"radius": {"r": 2}, "theta": {"r": 90}, "phi": {"r": 90}, "degrees": {"b": true}}"#;
        let turned = r#"{"vector": {"v": [0, 0, 1]}, "eulerangles": {"v": [0, 90, 0]}}"#;
        let got = numbers_of(&[
            ("CosExpression", "output", r#"{"input": {"r": 180}, "indegrees": {"b": true}}"#),
            ("SinExpression", "output", r#"{"input": {"r": 1.5707964}}"#),
            ("CartesianToSphericalCoordinatesExpression", "radius", up),
            ("CartesianToSphericalCoordinatesExpression", "phi", up),
            ("SphericalToCartesianCoordinatesExpression", "output.x", side),
            ("SphericalToCartesianCoordinatesExpression", "output.z", side),
        ]);
        assert_eq!(got, [-1.0, 1.0, 2.0, 0.0, 0.0, 2.0]);
        let expected = objects::turn(objects::from_angles([0.0, 90.0, 0.0]), [0.0, 0.0, 1.0]);
        assert_eq!(numbers_of(&[("RotateVectorExpression", "output.x", turned)]), [expected[0].round()]);
    }

    #[test]
    fn a_share_of_a_curves_length_is_not_its_t() {
        // Slow at first, fast at the end.
        let points = [[0.0; 3], [0.0; 3], [0.0; 3], [8.0, 0.0, 0.0]];
        assert_eq!(on_curve(points, 0.5), [1.0, 0.0, 0.0]);
        let half = on_curve(points, share_by_length(points, 0.5))[0];
        let whole = on_curve(points, 15.0 / 16.0)[0];
        assert!((half - whole / 2.0).abs() < 0.05, "{half} of {whole}");
        assert_eq!([0.0, 1.0].map(|t| share_by_length(points, t)), [0.0, 1.0]);
    }

    #[test]
    fn a_cone_ends_at_its_length_and_its_edge() {
        let at = |x: f32, z: f32| {
            let asked = format!(
                r#"{{"point": {{"v": [{x}, 0, {z}]}}, "tippos": {{"v": [0, 0, 0]}}, "direction": {{"v": [0, 0, 0, 1]}}, "radius": {{"r": 1}}, "length": {{"r": 2}}}}"#
            );
            answers(&mut match_with(&[(0, 0)]), &[("PointInConeExpression", "output", &asked)])[0]
        };
        assert_eq!([at(0.0, 1.0), at(0.4, 1.0), at(0.6, 1.0), at(0.0, 2.1), at(0.0, -1.0)], [true, true, false, false, false].map(Value::Flag));
    }
}
