//! Steps that push objects and put them back, and who holds them. (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value, symbol};
use echo_server_map::Field;

use super::steps_objects::objects::{V3, add, cross, dot, sub, unit};
use super::steps_objects::{own_if_unset, slot_in, vector};
use super::steps_values::{part, real_of};
use super::*;
use crate::engine::body;

const PUSH: &[&str] = &["actor", "component", "arg1", "arg1.x", "arg1.y", "arg1.z", "arg2", "arg2.x", "arg2.y", "arg2.z"];
const PUSH_BY: &[&str] =
    &["actor", "componentname", "position", "position.x", "position.y", "position.z", "impulse", "impulse.x", "impulse.y", "impulse.z"];
/// The game ignores a push whose square is less.
const WEAKEST: f32 = 9.5367e-7;
/// Of an object whose mass the map file doesn't say, in kg.
const UNKNOWN_MASS: f32 = 1.0;
const RESPAWN: u64 = symbol("RxRespawn");
const RESPAWNED: u64 = symbol("delegate_OnRespawn");

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        // Both alike: a place in the world and the push there.
        HostStep::act("ApplyRigidImpulseNode", PUSH, push).price(2),
        HostStep::act("ApplyRigidImpulseVectorNode", PUSH_BY, push).price(2),
        HostStep::ask("R15NetTouchInteractHoldersExpression", "holderscount", &["actor", "component", "alignment"], holders),
        HostStep::act("RxRespawnNode", &["actor", "component"], back_to_its_start).price(2),
    ]
}

fn push(s: &mut Session, c: &Call) -> Act {
    let (object, at, push) = (own_if_unset(c, 0), vector(c, 2), vector(c, 6));
    let state = &s.scripts.state.objects;
    let Some(row) = state.row(object).filter(|_| dot(push, push) >= WEAKEST) else { return Act::Done };
    let Some(o) = state.objects.get(row) else { return Act::Done };
    let (speed, spin, centre, is_disc) = (o.speed, o.spin, o.world.at, state.disc == Some(row));
    let mass = real_of(s, object, part(c, 1), Field::Mass).filter(|m| *m > 0.0).unwrap_or(UNKNOWN_MASS);
    let speed = add(speed, push.map(|p| p / mass));
    // The server knows the shape of the disc alone. For its spin it counts as a ball as wide as the disc is there.
    let arm = sub(at, centre);
    let spin = unit(arm).filter(|_| is_disc).map(|out| {
        let radius = s.disc_body().extent(body::disc(), out);
        add(spin, cross(arm, push).map(|turn: f32| turn / (0.4 * mass * radius * radius)))
    });
    s.set_speed(object, Some(speed), spin);
    Act::Done
}

/// How many players hold the object: of one team, or of both if `alignment` is none. An object has one holder at a time.
fn holders(s: &mut Session, c: &Call) -> Value {
    let (object, side) = (own_if_unset(c, 0), c.int(2));
    let main = s.scripts.state.objects.touched(c);
    let team = if main.held {
        Some(i32::from(main.team))
    } else {
        let mut here = s.peers.values().filter_map(|p| Some((p.slot?, p)));
        here.find(|(slot, p)| s.other_disc_held_by(player_actor(*slot, p.generation.unwrap_or(p.genidx))) == Some(object)).map(|(_, p)| i32::from(p.team))
    };
    Value::Int(team.is_some_and(|team| side < 0 || side == team).into())
}

/// Where it stood when the map was loaded. Places set for that in the level (`RxRespawnTarget`) aren't in the map file.
fn back_to_its_start(s: &mut Session, c: &Call) -> Act {
    let object = own_if_unset(c, 0);
    let state = &mut s.scripts.state.objects;
    let Some(row) = state.row(object).filter(|_| slot_in(object).is_none()) else { return Act::Done };
    let Some(start) = state.objects.get(row).and_then(|o| o.start) else { return Act::Done };
    if state.disc == Some(row) {
        let at: V3 = start.at;
        s.put_disc(at);
    } else {
        state.put(row, start, true);
    }
    s.tell_scripts(Event { module: part(c, 1).unwrap_or(RESPAWN), ..Event::about(RESPAWNED, object) });
    Act::Done
}

#[cfg(test)]
mod tests {
    use super::super::steps_objects::objects::{NO_TURN, Objects, Place};
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::*;

    #[test]
    fn a_push_adds_speed_and_a_respawn_puts_back() {
        let mut s = match_with(&[]);
        s.scripts.on = true;
        let object = 0x77u64;
        let state = &mut s.scripts.state.objects;
        state.objects = Objects::new(MAX_SLOTS, &[object], 1).unwrap();
        state.stand(object, [3.0, 4.0, 0.0], NO_TURN);
        let row = state.row(object).unwrap();
        state.objects.get_mut(row).unwrap().start = Some(Place { at: [0.0, 2.0, 0.0], ..Place::default() });
        let of = format!(r#"{{"actor": {{"s": "{object:016x}"}}}}"#);
        let on = format!(r#"{{"actor": {{"s": "{object:016x}"}}, "impulse.x": {{"r": 1.5}}}}"#);
        for _ in 0..2 {
            run(&mut s, "ApplyRigidImpulseVectorNode", &on);
        }
        run(&mut s, "ApplyRigidImpulseNode", &format!(r#"{{"actor": {{"s": "{object:016x}"}}, "arg2.y": {{"r": 2.0}}}}"#));
        let row = s.scripts.state.objects.objects.get(row).unwrap();
        assert_eq!(row.speed, [3.0, 2.0, 0.0]);
        run(&mut s, "RxRespawnNode", &of);
        assert_eq!(answers(&mut s, &[("DistanceFromOriginExpression", "real output", &of)]), [Value::Real(2.0)]);
        assert!(s.scripts.heard.iter().any(|e| (e.name, e.object, e.module) == (RESPAWNED, object, RESPAWN)));
        assert_eq!(answers(&mut s, &[("R15NetTouchInteractHoldersExpression", "int holderscount", &of)]), [Value::Int(0)]);
    }
}
