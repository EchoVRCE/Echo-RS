//! Steps that hang objects on one another, fix their bodies, look along them and turn their zones, and small facts about
//! the server itself. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value};
use echo_server_map::Field;

use super::steps_objects::objects::{self, Place, V3, off};
use super::steps_objects::{four, is_nobody, numbers, own_if_unset, rotation, switch_object, vector};
use super::steps_places::{bounds, is_static};
use super::steps_values::{part, real_of};
use super::*;

/// Numbers scripts may set, of each kind, at most.
const MOST_SET: usize = 1024;
/// How far an object looks (m).
const SIGHT: f32 = 200.0;
const DYNAMIC: i32 = 1;

const PART: &[&str] = &["actor", "component"];
const ATTACH: &[&str] = &[
    "actorname", "componentname", "targetactorname", "targetcomponentname", "attachtype", "enable", "offset", "offset.x", "offset.y", "offset.z",
];
const RIGID: &[&str] = &["attachto", "childactorname", "childcomponentname", "parentactorname", "parenttransformname", "parentphysicsname"];
const SET_ANGLES: &[&str] = &["actor", "component", "arg1", "arg1.x", "arg1.y", "arg1.z"];
const ZONE_AT: &[&str] = &["actor", "component", "position", "position.x", "position.y", "position.z"];
const ZONE_TURN: &[&str] = &[
    "actor", "component", "mode", "pitch", "yaw", "roll", "angle", "axis", "axis.x", "axis.y", "axis.z", "rotation", "rotation.x", "rotation.y",
    "rotation.z", "rotation.w",
];
const ABOVE: &[&str] = &["actor", "component", "jointname", "targetactor", "targetcomponent", "targetjointname", "angle"];
const LOOK: &[&str] = &["actor", "component", "jointname", "shapename"];
const IN_BOX: &[&str] = &["actor", "component", "volume"];
const CLOSEST: &[&str] = &["actor", "component", "pos", "pos.x", "pos.y", "pos.z"];

type Part = (u64, u64);

#[derive(Default)]
pub struct State {
    outputs: HashMap<Part, f32>,
    angles: HashMap<Part, V3>,
    /// Where rigid constraints hold their objects, as scripts set it.
    rigid: HashMap<u64, V3>,
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::act("ActorAttachNode", ATTACH, attach),
        HostStep::act("R15RigidConstraintAttachToParentNode", RIGID, attach_rigidly),
        HostStep::act("R15RigidConstraintSetLocalTransformNode", &["actorname", "componentname", "x", "y", "z"], set_rigid_place),
        HostStep::act("SetTransformDetachOnParentDisableNode", &["actor", "component", "detach", "ignorephysics"], |s, c| {
            comes_loose(s, own_if_unset(c, 0), c.flag(2))
        }),
        HostStep::act("ResetTransformDetachOnParentDisableNode", PART, |s, c| comes_loose(s, own_if_unset(c, 0), false)),
        HostStep::act("SetPhysicsBodyModeNode", &["actor", "physics", "mode"], |s, c| {
            let (object, loose) = (own_if_unset(c, 0), c.int(2) == DYNAMIC);
            if !s.scripts.state.places.set_static(object, !loose) {
                return Act::Dropped;
            }
            switch_object(s, object, off::FIXED, loose);
            Act::Done
        }),
        HostStep::ask("PhysicsIsDynamicExpression", "output", PART, |s, c| {
            Value::Real(if is_static(s, own_if_unset(c, 0), part(c, 1)) { 0.0 } else { 1.0 })
        }),
        HostStep::ask("PhysicsBoundingSphereExpression", "radius", PART, |s, c| {
            let size = bounds(s, c).1;
            Value::Real(objects::dot(size, size).sqrt() / 2.0)
        }),
        HostStep::ask("ActorPhysicsBoundsPercentInVolumeExpression", "intersect", IN_BOX, |s, c| Value::Flag(share_in_box(s, c).is_some())),
        HostStep::ask("ActorPhysicsBoundsPercentInVolumeExpression", "percent", IN_BOX, |s, c| Value::Real(share_in_box(s, c).unwrap_or(0.0))),
        HostStep::ask("IsAboveExpression", "output", ABOVE, is_above),
        HostStep::ask("ActorLookingAtShapeExpression", "output", LOOK, looks_at),
        HostStep::act("EventSetPositionNode", ZONE_AT, |s, c| {
            let at = vector(c, 2);
            change_zones(s, c, at.iter().all(|x| x.is_finite()), |place| place.at = at)
        }),
        HostStep::act("EventSetRotationNode", ZONE_TURN, |s, c| {
            let turn = match c.int(2) {
                0 => objects::from_angles([c.real(3), c.real(4), c.real(5)]),
                1 => objects::about(vector(c, 7), c.real(6).to_radians()),
                _ => rotation(c, 11),
            };
            change_zones(s, c, turn.iter().all(|x| x.is_finite()), |place| place.turn = turn)
        }),
        HostStep::act("PlatformSetDirectionNode", &["actor", "component", "arg1"], |s, c| {
            s.scripts.state.objects.motions.set_back(own_if_unset(c, 0), part(c, 1), c.int(2) != 0);
            Act::Done
        }),
        HostStep::ask("R15PlatformClosestPointExpression", "tval", CLOSEST, |s, c| Value::Real(closest(s, c).0)),
        HostStep::ask("OutputValueExpression", "output", PART, |s, c| {
            let (object, name) = key(c);
            let set = s.scripts.state.hold.outputs.get(&(object, name)).copied();
            Value::Real(set.or_else(|| real_of(s, object, part(c, 1), Field::Output)).unwrap_or(0.0))
        }),
        HostStep::act("SetOutputNode", &["actor", "component", "value"], |s, c| keep(&mut s.scripts.state.hold.outputs, key(c), c.real(2))),
        HostStep::act("R15OrientationConstraintSetAnglesNode", SET_ANGLES, |s, c| {
            keep(&mut s.scripts.state.hold.angles, key(c), vector(c, 2))
        }),
        HostStep::ask("R15TouchInteractTimeSinceLastHeldExpression", "output", PART, |s, c| Value::Real(s.touched(c).free_for)),
        HostStep::ask("R15HeldObjectHasTagExpression", "hastag", &["actor", "tagname"], |s, c| {
            let held = steps_physics::held_by(s, c).symbol();
            Value::Flag(!is_nobody(held) && steps_expr::is_tagged(s, held, c.symbol(1)))
        }),
        HostStep::ask("R15NetGameModeExpression", "mainmenu", &[], |_, _| Value::Flag(false)),
        HostStep::ask("R15NetGameModeExpression", "isauthority", &[], |_, _| Value::Flag(true)),
        HostStep::ask("R15NetGameModeExpression", "isheadless", &[], |_, _| Value::Flag(true)),
        HostStep::ask("R15NetGameModeExpression", "offlinemode", &[], |_, _| Value::Flag(false)),
        HostStep::ask("R15NetGameModeExpression", "spectatormode", &[], |_, _| Value::Flag(false)),
        HostStep::ask("GamespaceTimeExpression", "output", &["gsname"], |s, _| {
            Value::Real((s.scripts.frames as f64 / frame_hz() as f64) as f32)
        }),
        HostStep::ask("FrameNumberExpression", "output", &[], |s, _| Value::Int(s.scripts.frames as i32)),
    ];
    rows.extend(numbers!("PhysicsBoundingSphereExpression", "center", PART, |s: &mut Session, c: &Call| bounds(s, c).0));
    rows.extend(numbers!("R15PlatformClosestPointExpression", "outpos", CLOSEST, |s: &mut Session, c: &Call| closest(s, c).1));
    rows.extend(numbers!("R15OrientationConstraintAnglesExpression", "output", PART, |s: &mut Session, c: &Call| {
        s.scripts.state.hold.angles.get(&key(c)).copied().unwrap_or_default()
    }));
    rows
}

fn key(c: &Call) -> Part {
    (own_if_unset(c, 0), part(c, 1).unwrap_or(0))
}

fn keep<K: Eq + std::hash::Hash, V>(kept: &mut HashMap<K, V>, key: K, value: V) -> Act {
    if kept.len() >= MOST_SET && !kept.contains_key(&key) {
        return Act::Dropped;
    }
    kept.insert(key, value);
    Act::Done
}

/// What moves is the target. A joint or point of a model isn't known here: then the object itself counts.
fn attach(s: &mut Session, c: &Call) -> Act {
    let (carrier, target) = (own_if_unset(c, 0), c.symbol(2));
    if is_nobody(target) {
        return Act::Done;
    }
    if c.flag(5) {
        steps_objects::hang_on(s, c.script, target, carrier, Some(Place { at: vector(c, 6), ..Place::default() }));
    } else {
        s.scripts.state.objects.let_go_of(target);
    }
    Act::Done
}

/// Without a place of its own the object stays where it is, and goes with its parent from now on.
fn attach_rigidly(s: &mut Session, c: &Call) -> Act {
    let (child, parent) = (own_if_unset(c, 1), c.symbol(3));
    if is_nobody(parent) {
        s.scripts.state.objects.let_go_of(child);
        return Act::Done;
    }
    let place = s.scripts.state.hold.rigid.get(&child).map(|at| Place { at: *at, ..Place::default() });
    steps_objects::hang_on(s, c.script, child, parent, place);
    Act::Done
}

fn set_rigid_place(s: &mut Session, c: &Call) -> Act {
    let (object, at) = (own_if_unset(c, 0), [c.real(2), c.real(3), c.real(4)]);
    s.scripts.state.objects.put_under_parent(object, at);
    keep(&mut s.scripts.state.hold.rigid, object, at)
}

fn comes_loose(s: &mut Session, object: u64, on: bool) -> Act {
    let loose = &mut s.scripts.state.objects.loose;
    loose.retain(|o| *o != object);
    if !on {
        return Act::Done;
    }
    if loose.len() >= MOST_SET {
        return Act::Dropped;
    }
    loose.push(object);
    Act::Done
}

fn change_zones(s: &mut Session, c: &Call, valid: bool, change: impl Fn(&mut Place)) -> Act {
    if valid {
        let named = part(c, 1);
        s.scripts.state.objects.shift_zones(own_if_unset(c, 0), |name| named.is_none_or(|n| is_nobody(name) || n == name), change);
    }
    Act::Done
}

fn is_above(s: &mut Session, c: &Call) -> Value {
    let state = &mut s.scripts.state.objects;
    let (from, to) = (state.place(own_if_unset(c, 0)), state.place(own_if_unset(c, 3)).at);
    let up = objects::turn(from.turn, [0.0, 1.0, 0.0]);
    let way = objects::unit(objects::sub(to, from.at));
    let above = way.is_some_and(|way| objects::dot(way, up).clamp(-1.0, 1.0).acos().to_degrees() < c.real(6));
    Value::Real(if above { 1.0 } else { 0.0 })
}

fn looks_at(s: &mut Session, c: &Call) -> Value {
    let state = &mut s.scripts.state.objects;
    let from = state.place(own_if_unset(c, 0));
    let way = objects::turn(from.turn, [0.0, 0.0, SIGHT]);
    Value::Real(if state.sees(c.symbol(3), from.at, way) { 1.0 } else { 0.0 })
}

/// Which share of the box is taken up by the object. None: they don't touch.
fn share_in_box(s: &mut Session, c: &Call) -> Option<f32> {
    let (middle, size) = bounds(s, c);
    let end = |side: f32| std::array::from_fn(|k| middle[k] + side * size[k] / 2.0);
    s.scripts.state.objects.share_of(c.symbol(2), end(-1.0), end(1.0))
}

fn closest(s: &Session, c: &Call) -> (f32, V3) {
    let state = &s.scripts.state.objects;
    state.motions.nearest(own_if_unset(c, 0), part(c, 1), vector(c, 2), |row| state.objects.above(row)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_players::tests::{answers, match_with, run};
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;

    const CARRIER: u64 = 0x5d1c_0b7e_42a9_6f13;
    const CARRIED: u64 = 0x71e8_4c05_9d3b_2af6;

    /// A match whose map has a table of objects, with room for those a script names.
    fn with_objects(name: &str) -> Session {
        match_with_values(name, json!([row(CARRIER, "output", "lever", json!({"value": {"r": 0.0}}))]))
    }

    fn at(s: &mut Session, object: u64) -> V3 {
        s.scripts.state.objects.place(object).at.map(f32::round)
    }

    fn put(s: &mut Session, object: u64, at: V3) {
        s.scripts.state.objects.stand(object, at, objects::NO_TURN);
    }

    #[test]
    fn an_attached_object_goes_along_until_its_carrier_is_off() {
        let mut s = with_objects("mpl_hold_an_attached_");
        put(&mut s, CARRIER, [1.0, 0.0, 0.0]);
        put(&mut s, CARRIED, [9.0, 9.0, 9.0]);
        let pair = format!(r#""actorname": {{"s": "{CARRIER:016x}"}}, "targetactorname": {{"s": "{CARRIED:016x}"}}"#);
        run(&mut s, "ActorAttachNode", &format!(r#"{{{pair}, "enable": {{"b": true}}, "offset": {{"v": [0, 2, 0]}}}}"#));
        put(&mut s, CARRIER, [5.0, 0.0, 0.0]);
        assert_eq!(at(&mut s, CARRIED), [5.0, 2.0, 0.0]);

        run(&mut s, "SetTransformDetachOnParentDisableNode", &format!(r#"{{"actor": {{"a": "{CARRIED:016x}"}}, "detach": {{"b": true}}}}"#));
        switch_object(&mut s, CARRIER, off::OBJECT, false);
        put(&mut s, CARRIER, [7.0, 0.0, 0.0]);
        assert_eq!(at(&mut s, CARRIED), [5.0, 2.0, 0.0], "it came loose");
    }

    #[test]
    fn the_map_says_what_comes_loose() {
        let flags = |object, flags: i32| row(object, "ncaTransform", "transform", json!({"component_flags": {"i": flags}}));
        let mut s = match_with_values("mpl_hold_comes_loose", json!([flags(CARRIER, 0x20), flags(CARRIED, 0x10)]));
        assert_eq!(s.scripts.state.objects.loose, [CARRIED]);
        put(&mut s, CARRIED, [1.0, 0.0, 0.0]);
        let place = Place { at: [0.0, 2.0, 0.0], ..Place::default() };
        steps_objects::hang_on(&mut s, 0, CARRIED, CARRIER, Some(place));
        switch_object(&mut s, CARRIER, off::OBJECT, false);
        put(&mut s, CARRIER, [7.0, 0.0, 0.0]);
        assert_eq!(at(&mut s, CARRIED), [0.0, 2.0, 0.0]);
    }

    #[test]
    fn a_rigid_constraint_holds_its_object_where_a_script_says() {
        let mut s = with_objects("mpl_hold_a_rigid_cons");
        put(&mut s, CARRIER, [1.0, 0.0, 0.0]);
        put(&mut s, CARRIED, [2.0, 0.0, 0.0]);
        let pair = format!(r#"{{"childactorname": {{"s": "{CARRIED:016x}"}}, "parentactorname": {{"s": "{CARRIER:016x}"}}}}"#);
        run(&mut s, "R15RigidConstraintAttachToParentNode", &pair);
        put(&mut s, CARRIER, [4.0, 0.0, 0.0]);
        assert_eq!(at(&mut s, CARRIED), [5.0, 0.0, 0.0]);
        let place = format!(r#"{{"actorname": {{"s": "{CARRIED:016x}"}}, "x": {{"r": 0}}, "y": {{"r": 3}}, "z": {{"r": 0}}}}"#);
        run(&mut s, "R15RigidConstraintSetLocalTransformNode", &place);
        assert_eq!(at(&mut s, CARRIED), [4.0, 3.0, 0.0]);
    }

    #[test]
    fn a_body_is_fixed_and_loose_again() {
        let mut s = with_objects("mpl_hold_a_body_is_fi");
        put(&mut s, CARRIED, [0.0; 3]);
        let asked = format!(r#"{{"actor": {{"s": "{CARRIED:016x}"}}}}"#);
        let mut set = |mode: i32| {
            run(&mut s, "SetPhysicsBodyModeNode", &format!(r#"{{"actor": {{"a": "{CARRIED:016x}"}}, "mode": {{"i": {mode}}}}}"#));
            answers(&mut s, &[("PhysicsIsDynamicExpression", "output", &asked)])[0]
        };
        assert_eq!([set(0), set(1)], [0.0, 1.0].map(Value::Real));
    }

    #[test]
    fn above_goes_by_the_objects_own_up() {
        let mut s = with_objects("mpl_hold_above_goes_b");
        put(&mut s, CARRIED, [0.0, 3.0, 0.0]);
        let asked = format!(r#"{{"actor": {{"a": "{CARRIER:016x}"}}, "targetactor": {{"a": "{CARRIED:016x}"}}, "angle": {{"r": 30}}}}"#);
        let mut above = |turn| {
            s.scripts.state.objects.stand(CARRIER, [0.0; 3], turn);
            answers(&mut s, &[("IsAboveExpression", "output", &asked)])[0]
        };
        assert_eq!([above(objects::NO_TURN), above([1.0, 0.0, 0.0, 0.0])], [1.0, 0.0].map(Value::Real));
    }

    /// Guards the number a map begins with, and that a script's own counts from then on.
    #[test]
    fn an_output_keeps_its_number() {
        let mut s = match_with_values("mpl_values_output", json!([row(CARRIER, "output", "lever", json!({"value": {"r": 0.25}}))]));
        let asked = format!(r#"{{"actor": {{"a": "{CARRIER:016x}"}}, "component": {{"s": "{:016x}"}}}}"#, symbol("lever"));
        assert_eq!(answers(&mut s, &[("OutputValueExpression", "output", &asked)]), [Value::Real(0.25)]);
        run(&mut s, "SetOutputNode", &asked.replace("}}", r#"}, "value": {"r": 7}}"#));
        assert_eq!(answers(&mut s, &[("OutputValueExpression", "output", &asked)]), [Value::Real(7.0)]);
    }

    #[test]
    fn a_net_socket_holds_one_plug_until_it_is_taken_out() {
        let linked = json!({"linkevent": {"s": "ffffffffffffffff"}});
        let rows = json!([row(CARRIER, "R14NetSocket", "socket", linked.clone()), row(CARRIED, "R14NetSocketPlug", "plug", linked)]);
        let mut s = match_with_values("mpl_values_net_socket", rows);
        let asked = format!(r#"{{"actor": {{"s": "{CARRIER:016x}"}}, "component": {{"s": "{:016x}"}}}}"#, symbol("socket"));
        let mut link = |on: bool| {
            let pair = format!(
                r#"{{"socketactor": {{"s": "{CARRIER:016x}"}}, "socketcomponent": {{"s": "{:016x}"}}, "socketplugactor": {{"s": "{CARRIED:016x}"}}, "socketplugcomponent": {{"s": "{:016x}"}}, "link": {{"b": {on}}}}}"#,
                symbol("socket"),
                symbol("plug")
            );
            run(&mut s, "R15LinkNetSocketNode", &pair);
            let got = answers(&mut s, &[("R15IsNetSocketLinkedExpression", "output", &asked), ("R15NetSocketLinkedObjectNodeIDExpression", "output", &asked)]);
            (got[0], got[1])
        };
        assert_eq!(link(true), (Value::Flag(true), Value::Symbol(CARRIED)));
        assert_eq!(link(false), (Value::Flag(false), Value::Symbol(Event::NOBODY)));
    }

    #[test]
    fn a_working_modifier_changes_its_strength() {
        let mut s = match_with(&[(0, 0)]);
        let ty = format!(r#""modtype": {{"s": "{:016x}"}}"#, symbol("a modifier"));
        run(&mut s, "R15NetPropertyModifierAddNode", &format!(r#"{{"actor": {{"a": "{CARRIER:016x}"}}, {ty}, "val": {{"r": 2}}}}"#));
        let asked = format!(r#"{{"actor": {{"a": "{CARRIER:016x}"}}, {ty}, "defaultval": {{"r": 0}}}}"#);
        let value = |s: &mut Session| answers(s, &[("R15NetPropertyModifierValueExpression", "output", &asked)])[0].real();
        let before = value(&mut s);
        run(&mut s, "R15NetPropertyModifierMutateNode", &format!(r#"{{"actorname": {{"s": "{CARRIER:016x}"}}, {ty}, "modhandle": {{"i": 1}}, "newval": {{"r": 5}}}}"#));
        assert_eq!((before, value(&mut s)), (2.0, 5.0));
    }

    #[test]
    fn the_server_says_what_it_is() {
        let mut s = match_with(&[(0, 0)]);
        let got = answers(&mut s, &["mainmenu", "isauthority", "isheadless", "offlinemode"].map(|what| ("R15NetGameModeExpression", what, "{}")));
        assert_eq!(got, [false, true, true, false].map(Value::Flag));
    }

    #[test]
    fn an_object_stays_on_its_carrier_after_a_reset() {
        let mut s = with_objects("mpl_hold_an_object_st");
        put(&mut s, CARRIER, [0.0; 3]);
        put(&mut s, CARRIED, [1.0, 0.0, 0.0]);
        steps_objects::hang_on(&mut s, 0, CARRIED, CARRIER, None);
        let object = format!(r#"{{"actor": {{"a": "{CARRIED:016x}"}}, "detach": {{"b": true}}}}"#);
        run(&mut s, "SetTransformDetachOnParentDisableNode", &object);
        run(&mut s, "ResetTransformDetachOnParentDisableNode", &object.replace(r#", "detach": {"b": true}"#, ""));
        switch_object(&mut s, CARRIER, off::OBJECT, false);
        put(&mut s, CARRIER, [7.0, 0.0, 0.0]);
        assert_eq!(at(&mut s, CARRIED), [8.0, 0.0, 0.0]);
    }

    /// The object goes from x = 5 to 9 m; its wall is a plate of 2 by 2 m.
    #[test]
    fn a_platform_turns_round_and_has_a_nearest_point() {
        const PLATFORM: u64 = 0xb000;
        let mut s = with_objects("mpl_hold_a_platform_t");
        steps_objects::tests::put_moving_walls(&mut s, 1, [0.0; 3]);
        let near = format!(r#"{{"actor": {{"s": "{PLATFORM:016x}"}}, "pos": {{"v": [6, 3, 0]}}}}"#);
        let object = format!(r#"{{"actor": {{"s": "{PLATFORM:016x}"}}}}"#);
        let asked = [
            ("R15PlatformClosestPointExpression", "tval", near.as_str()),
            ("R15PlatformClosestPointExpression", "outpos.x", &near),
            ("PhysicsBoundingSphereExpression", "radius", &object),
            ("PhysicsBoundingSphereExpression", "center.x", &object),
        ];
        let got: Vec<_> = answers(&mut s, &asked).iter().map(|v| (v.real() * 100.0).round() / 100.0).collect();
        assert_eq!(got, [0.25, 6.0, 1.42, 5.0]);

        let after = |s: &mut Session, half_seconds: u64| {
            s.scripts.frames += half_seconds * frame_hz() / 2;
            steps_objects::after(s, 1);
            at(s, PLATFORM)[0]
        };
        assert_eq!(after(&mut s, 3), 8.0);
        run(&mut s, "PlatformSetDirectionNode", &format!(r#"{{"actor": {{"s": "{PLATFORM:016x}"}}, "arg1": {{"i": 1}}}}"#));
        assert_eq!(after(&mut s, 2), 6.0, "back again before its end");
    }

    #[test]
    fn angles_and_the_clock_are_kept() {
        let mut s = match_with(&[(0, 0)]);
        let object = format!(r#"{{"actor": {{"s": "{CARRIER:016x}"}}, "arg1": {{"v": [10, 20, 30]}}}}"#);
        run(&mut s, "R15OrientationConstraintSetAnglesNode", &object);
        let asked = object.replace(r#", "arg1": {"v": [10, 20, 30]}"#, "");
        let angles = ["output.x", "output.y", "output.z"].map(|o| ("R15OrientationConstraintAnglesExpression", o, asked.as_str()));
        assert_eq!(answers(&mut s, &angles), [10.0, 20.0, 30.0].map(Value::Real));

        s.scripts.frames = 3 * frame_hz() - 1;
        let clock = [("GamespaceTimeExpression", "output", "{}"), ("FrameNumberExpression", "output", "{}")];
        assert_eq!(answers(&mut s, &clock), [Value::Real(3.0), Value::Int(3 * frame_hz() as i32)]);
    }
}
