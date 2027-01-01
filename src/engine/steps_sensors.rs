//! Steps about an object's sensor, plugs in sockets, and who holds an objective. (See `scripts` for how these files work.)
//!
//! A ping grows from a sensor's inner radius to its outer one; players it reaches are detected until it ends. Every game
//! works that out itself in the original, the server too: its scripts go by it.

use echo_script::{Act, Call, Event, HostStep, Value, symbol};
use echo_server_map::{Field, SetValue, Values};

use super::steps_objects::objects::off;
use super::steps_objects::{is_nobody, own_if_unset, slot_in, switch_object, vector};
use super::*;
use crate::engine::gear::{Out, SENSOR_TRIGGERED, To};
use crate::engine::msg::SENSOR_PING;

const MOST_SENSORS: usize = 256;
const MOST_LINKS: usize = 256;
const PART: &[&str] = &["actor", "component"];
const PING: u64 = symbol("delegate_TriggeredPing");
const PING_OVER: u64 = symbol("delegate_FinishedPing");
const FOUND: u64 = symbol("delegate_Detected");
const LOST: u64 = symbol("delegate_DetectionLost");

#[derive(Default)]
pub struct State {
    sensors: Vec<Sensor>,
    links: Vec<Link>,
}

struct Sensor {
    object: u64,
    part: u64,
    /// Always on, at its outer radius.
    stays: bool,
    since: Option<Instant>,
    /// The players it detects, a bit for each slot.
    seen: u32,
}

/// An object's part, or 0 for none named.
type Part = (u64, u64);

struct Link {
    plug: Part,
    socket: Part,
}

impl State {
    pub fn of_file(values: &Values) -> State {
        let stays = values.parts(Field::SensorStays).filter(|(_, _, v)| matches!(v, SetValue::Int(on) if *on != 0));
        let sensors = stays.map(|(object, part, _)| Sensor { object, part, stays: true, since: None, seen: 0 }).take(MOST_SENSORS).collect();
        State { sensors, links: Vec::new() }
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::act("R15NetSensorPingNode", PART, ping).price(1),
        HostStep::act("R15NetSensorReportTriggerNode", &["pos.x", "pos.y", "pos.z"], |s, c| {
            let at: Vec<u8> = (0..3).flat_map(|k| c.real(k).to_le_bytes()).collect();
            send(s, SENSOR_TRIGGERED, at);
            Act::Done
        })
        .price(1),
        HostStep::ask("R15NetSensorRadiusExpression", "output", &["actor", "magazinecomponent"], |s, c| {
            let (object, part) = part_in(c, 0, 1);
            let sensor = s.scripts.state.sensors.sensors.iter().find(|x| (x.object, x.part) == (object, part));
            let (stays, since) = sensor.map_or((false, None), |x| (x.stays, x.since));
            Value::Real(radius(s, object, part, stays, since))
        }),
        HostStep::ask("R15NetSensorTargetIsDetectedExpression", "output", PART, |s, c| {
            let slot = slot_in(own_if_unset(c, 0));
            Value::Flag(slot.is_some_and(|slot| s.scripts.state.sensors.sensors.iter().any(|x| x.seen >> slot & 1 == 1)))
        }),
        HostStep::ask("R15IsSocketLinkedExpression", "output", PART, |s, c| Value::Real(if plug_in(s, c).is_some() { 1.0 } else { 0.0 })),
        HostStep::ask("R15SocketLinkedObjectNodeIDExpression", "output", PART, |s, c| Value::Symbol(plug_in(s, c).unwrap_or(Event::NOBODY))),
        HostStep::ask("R15IsNetSocketLinkedExpression", "output", PART, |s, c| Value::Flag(plug_in(s, c).is_some())),
        HostStep::ask("R15NetSocketLinkedObjectNodeIDExpression", "output", PART, |s, c| Value::Symbol(plug_in(s, c).unwrap_or(Event::NOBODY))),
        // Not to be seen it also isn't to be touched.
        HostStep::act("R15SocketSetPlugVisibleNode", &["actor", "component", "arg1"], |s, c| {
            if let Some(plug) = plug_in(s, c) {
                for what in [off::PHYSICS, off::WALLS] {
                    switch_object(s, plug, what, c.flag(2));
                }
            }
            Act::Done
        }),
        HostStep::act("R15LinkNetSocketNode", NET_LINK, |s, c| {
            let plug = c.symbol(2);
            let done = link(s, c);
            if !c.flag(4) && !is_nobody(plug) {
                let spin = vector(c, 9).map(|x| x * c.real(13).to_radians());
                s.set_speed(plug, Some(vector(c, 5)), Some(spin));
            }
            done
        })
        .price(4),
        HostStep::act("R15LinkSocketNode", &["socketactor", "socketcomponent", "socketplugactor", "socketplugcomponent", "link"], link).price(4),
        HostStep::ask("R15IsSocketPlugLinkedExpression", "output", PART, |s: &mut Session, c| {
            let plug = part_in(c, 0, 1);
            Value::Int(s.scripts.state.sensors.links.iter().any(|l| l.plug == plug).into())
        })
        .price(4),
        HostStep::ask("R15NetTouchInteractObjectiveHoldersExpression", "holderscount", &["actor", "component", "alignment"], |s, c| {
            let touch = s.touched(c);
            let who = s.slot_addr.get((touch.owner & 0xffff) as usize).copied().flatten().filter(|_| touch.held && touch.owner != u32::MAX);
            let side = c.int(2);
            // As in the original, who may not take part in objectives doesn't count.
            let counts = who.is_some_and(|a| (side < 0 || side == i32::from(touch.team)) && !s.gear.immune(&a, "disable_objectives"));
            Value::Int(counts.into())
        }),
    ]
}

fn part_in(c: &Call, object: usize, part: usize) -> Part {
    (own_if_unset(c, object), Some(c.symbol(part)).filter(|p| !is_nobody(*p)).unwrap_or(0))
}

fn send(s: &mut Session, ty: u64, body: Vec<u8>) {
    if !s.scripts.silent
        && let Some(anyone) = s.slot_addr.iter().flatten().next().copied()
    {
        s.send_gear(anyone, Out::new(To::All, ty, body));
    }
}

fn number(s: &Session, object: u64, part: u64, field: Field) -> f32 {
    steps_values::real_of(s, object, Some(part).filter(|p| *p != 0), field).map_or(0.0, |x| x.clamp(0.0, 10_000.0))
}

fn radius(s: &Session, object: u64, part: u64, stays: bool, since: Option<Instant>) -> f32 {
    let [near, far, grows] = [Field::SensorNear, Field::SensorFar, Field::SensorGrows].map(|field| number(s, object, part, field));
    match since {
        _ if stays => far,
        Some(since) if grows > 0.0 => {
            let way = s.scripts.frame_time().saturating_duration_since(since).as_secs_f32() / grows;
            near + (far - near) * way.min(1.0)
        }
        _ => near,
    }
}

fn ping(s: &mut Session, c: &Call) -> Act {
    let ((object, part), now) = (part_in(c, 0, 1), s.scripts.frame_time());
    // The game does nothing either for an object without a sensor.
    if !has(s, object, Field::SensorFar) {
        return Act::Done;
    }
    let sensors = &mut s.scripts.state.sensors.sensors;
    match sensors.iter().position(|x| (x.object, x.part) == (object, part)) {
        Some(k) => sensors[k].since = Some(now),
        None if sensors.len() >= MOST_SENSORS => return Act::Dropped,
        None => sensors.push(Sensor { object, part, stays: false, since: Some(now), seen: 0 }),
    }
    send(s, SENSOR_PING, [s.gear.space(), object.to_le_bytes()].concat());
    s.tell_scripts(Event { module: c.symbol(1), ..Event::about(PING, object) });
    Act::Done
}

pub fn settled(s: &Session) -> bool {
    s.scripts.state.sensors.sensors.iter().all(|x| !x.stays && x.since.is_none())
}

pub fn before(s: &mut Session) {
    for k in 0..s.scripts.state.sensors.sensors.len() {
        let Sensor { object, part, stays, since, seen } = s.scripts.state.sensors.sensors[k];
        if !stays && since.is_none() {
            continue;
        }
        let grown = since.is_some_and(|t| s.scripts.frame_time().saturating_duration_since(t).as_secs_f32() >= number(s, object, part, Field::SensorGrows));
        let now = if grown && !stays { 0 } else { reached(s, object, radius(s, object, part, stays, since)) };
        for (slots, event) in [(now & !seen, FOUND), (seen & !now, LOST)] {
            for slot in (0..MAX_SLOTS).filter(|slot| slots >> slot & 1 == 1) {
                let Some(who) = s.slot_addr.get(slot).copied().flatten() else { continue };
                let player = s.actor_of(s.gear.slot_of(&who));
                s.tell_scripts(Event::about(event, player));
            }
        }
        let sensor = &mut s.scripts.state.sensors.sensors[k];
        sensor.seen = now;
        if grown {
            sensor.since = None;
            s.tell_scripts(Event { module: if part == 0 { Event::NOBODY } else { part }, ..Event::about(PING_OVER, object) });
        }
    }
}

/// The players within `radius` whom this object's sensor looks for: the other side's, or everybody if it has no side.
fn reached(s: &mut Session, object: u64, radius: f32) -> u32 {
    let at = s.scripts.state.objects.place(object).at;
    let own = match [Field::Team, Field::PlainTeam].into_iter().find_map(|field| steps_values::value_of(s, object, None, field)) {
        Some(SetValue::Int(teams)) => teams & 3,
        _ => slot_in(object).and_then(|slot| s.gear.teams.get(&(*s.slot_addr.get(slot)?)?)).map_or(0, |t| 1 << (t & 3) & 3),
    };
    let near = |who: SocketAddr| {
        let side = s.gear.teams.get(&who).copied().unwrap_or(u8::MAX);
        side < 2
            && own >> side & 1 == 0
            && s.gear.alive(who)
            && !s.gear.immune(&who, "scan_imm")
            && s.gear.body_pos(who).is_some_and(|p| (0..3).map(|i| (p[i] - at[i]).powi(2)).sum::<f32>() < radius * radius)
    };
    let slots = s.slot_addr.iter().enumerate().take(MAX_SLOTS);
    slots.filter(|(_, who)| who.is_some_and(near)).fold(0, |bits, (slot, _)| bits | 1 << slot)
}

fn has(s: &Session, object: u64, field: Field) -> bool {
    steps_values::values(s).is_some_and(|v| v.has(object, field))
}

const NET_LINK: &[&str] = &[
    "socketactor",
    "socketcomponent",
    "socketplugactor",
    "socketplugcomponent",
    "link",
    "unsocketplugworldvelocity",
    "unsocketplugworldvelocity.x",
    "unsocketplugworldvelocity.y",
    "unsocketplugworldvelocity.z",
    "unsocketplugangularvelocityaxis",
    "unsocketplugangularvelocityaxis.x",
    "unsocketplugangularvelocityaxis.y",
    "unsocketplugangularvelocityaxis.z",
    "unsocketplugangularvelocityangle",
];

/// The object in the socket that inputs 0 and 1 name.
fn plug_in(s: &Session, c: &Call) -> Option<u64> {
    let socket = part_in(c, 0, 1);
    s.scripts.state.sensors.links.iter().find(|l| l.socket == socket).map(|l| l.plug.0)
}

/// Puts a plug into a socket or takes it out. A socket or plug that is taken stays as it is. To take it out, one of the
/// two is enough.
fn link(s: &mut Session, c: &Call) -> Act {
    let (mut socket, mut plug) = (part_in(c, 0, 1), part_in(c, 2, 3));
    let [is_socket, is_net] = [Field::SocketLinked, Field::NetSocket].map(|field| has(s, socket.0, field));
    let is_pair = is_socket && has(s, plug.0, Field::PlugLinked) || is_net && has(s, plug.0, Field::NetPlug);
    let is_socket = is_socket || is_net;
    let links = &mut s.scripts.state.sensors.links;
    if c.flag(4) {
        if !is_pair || links.iter().any(|l| l.plug == plug || l.socket == socket) {
            return Act::Done;
        }
        if links.len() >= MOST_LINKS {
            return Act::Dropped;
        }
        links.push(Link { plug, socket });
        let place = s.scripts.state.objects.place(socket.0);
        s.scripts.state.objects.stand(plug.0, place.at, place.turn);
    } else {
        let Some(k) = links.iter().position(|l| if is_socket { l.socket == socket } else { l.plug == plug }) else { return Act::Done };
        let link = links.swap_remove(k);
        (socket, plug) = (link.socket, link.plug);
    }
    let fields = if c.flag(4) { [Field::SocketLinked, Field::PlugLinked] } else { [Field::SocketFreed, Field::PlugFreed] };
    for ((object, part), field) in [socket, plug].into_iter().zip(fields) {
        // Their names are the map's own.
        if let Some(SetValue::Symbol(name)) = steps_values::value_of(s, object, Some(part).filter(|p| *p != 0), field) {
            s.pass_to_scripts(Event { module: if part == 0 { Event::NOBODY } else { part }, ..Event::about(name, object) });
        }
    }
    Act::Done
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_players::tests::{actor, answers, run};
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;

    const OBJECT: u64 = 0x4b1d_77aa_93c0_5e21;
    const OTHER: u64 = 0x9c02_5be1_0f7d_3a46;

    #[test]
    fn a_ping_finds_who_it_reaches() {
        let fields = json!({"minradius": {"r": 0.0}, "maxradius": {"r": 10.0}, "growthduration": {"r": 2.0}});
        let mut s = match_with_values("mpl_values_sensor", json!([
            row(OBJECT, "R14NetSensor", "eye", fields),
            row(OBJECT, "R15Team", "side", json!({"teammembership": {"i": 1}})),
        ]));
        s.scripts.map = None;
        for (slot, x) in [(0, 1.0), (1, 6.0)] {
            let who = s.slot_addr[slot].unwrap();
            s.gear.put_body(who, [x, 0.0, 0.0]);
        }
        let began = Instant::now();
        s.scripts.clock = Some(began);
        run(&mut s, "R15NetSensorPingNode", &format!(r#"{{"actor": {{"s": "{OBJECT:016x}"}}}}"#));
        let mut at = |ms: u64| {
            s.scripts.clock = Some(began + Duration::from_millis(ms));
            before(&mut s);
            [0, 1].map(|slot| {
                let q = format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, actor(slot));
                answers(&mut s, &[("R15NetSensorTargetIsDetectedExpression", "output", &q)])[0].flag()
            })
        };
        assert_eq!(at(1000), [false, false]);
        assert_eq!(at(1500), [false, true], "the other side's player only");
        assert_eq!(at(2100), [false, false]);
        assert!(settled(&s) && [PING, FOUND, LOST, PING_OVER].iter().all(|e| s.scripts.heard.iter().any(|h| h.name == *e)));

        let on = format!(r#"{{"actor": {{"s": "{OBJECT:016x}"}}}}"#);
        run(&mut s, "R15NetSensorPingNode", &on);
        s.scripts.clock = s.scripts.clock.map(|t| t + Duration::from_secs(1));
        let radius = answers(&mut s, &[("R15NetSensorRadiusExpression", "real output", &on)])[0].real();
        assert!((radius - 5.0).abs() < 0.01, "{radius}: halfway from 0 to 10 m");
    }

    #[test]
    fn a_trigger_is_reported_where_it_was() {
        let mut s = match_with_values("mpl_values_trigger", json!([row(OBJECT, "R14NetSensor", "eye", json!({"maxradius": {"r": 10.0}}))]));
        run(&mut s, "R15NetSensorReportTriggerNode", r#"{"pos.x": {"r": 1.0}, "pos.y": {"r": -2.0}, "pos.z": {"r": 3.5}}"#);
        for who in s.slot_addr.iter().flatten() {
            let sent: Vec<_> = s.peers[who].t.queued_reliable.iter().filter(|m| m.0 == SENSOR_TRIGGERED).map(|m| m.1.clone()).collect();
            assert_eq!(sent, [[1.0f32, -2.0, 3.5].map(f32::to_le_bytes).concat()]);
        }
    }

    #[test]
    fn a_plug_goes_into_one_socket_and_out() {
        let done = symbol("plugged_in_here");
        let mut s = match_with_values("mpl_values_socket", json!([
            row(OBJECT, "R14Socket", "socket", json!({"unlinkevent": {"s": format!("{done:016x}")}})),
            row(OTHER, "R14SocketPlug", "plug", json!({"linkevent": {"s": format!("{done:016x}")}})),
        ]));
        s.scripts.map = None;
        let step = |on: bool| format!(r#"{{"socketactor": {{"s": "{OBJECT:016x}"}}, "socketplugactor": {{"s": "{OTHER:016x}"}}, "link": {{"b": {on}}}}}"#);
        let ask = |s: &mut Session| answers(s, &[("R15IsSocketPlugLinkedExpression", "output", &format!(r#"{{"actor": {{"s": "{OTHER:016x}"}}}}"#))])[0].int();
        run(&mut s, "R15LinkSocketNode", &step(true));
        assert_eq!(ask(&mut s), 1);
        assert!(s.scripts.heard.iter().any(|e| e.name == done && e.object == OTHER));
        run(&mut s, "R15LinkSocketNode", &step(false));
        assert_eq!(ask(&mut s), 0);
    }

    #[test]
    fn a_plug_is_hidden_and_thrown_out_of_a_net_socket() {
        let mut s = match_with_values("mpl_values_net_plug", json!([
            row(OBJECT, "R14NetSocket", "socket", json!({"linkevent": {"s": "ffffffffffffffff"}})),
            row(OTHER, "R14NetSocketPlug", "plug", json!({"linkevent": {"s": "ffffffffffffffff"}})),
        ]));
        let pair = format!(r#""socketactor": {{"s": "{OBJECT:016x}"}}, "socketplugactor": {{"s": "{OTHER:016x}"}}"#);
        run(&mut s, "R15LinkNetSocketNode", &format!(r#"{{{pair}, "link": {{"b": true}}}}"#));
        let mut is_off = |visible: bool| {
            run(&mut s, "R15SocketSetPlugVisibleNode", &format!(r#"{{"actor": {{"s": "{OBJECT:016x}"}}, "arg1": {{"b": {visible}}}}}"#));
            let state = &s.scripts.state.objects;
            state.objects.get(state.row(OTHER).unwrap()).unwrap().off & (off::PHYSICS | off::WALLS)
        };
        assert_eq!([is_off(false), is_off(true)], [off::PHYSICS | off::WALLS, 0]);
        let throw = r#""unsocketplugworldvelocity": {"v": [0, 0, 3]}, "unsocketplugangularvelocityaxis": {"v": [0, 1, 0]}, "unsocketplugangularvelocityangle": {"r": 180}"#;
        run(&mut s, "R15LinkNetSocketNode", &format!(r#"{{{pair}, "link": {{"b": false}}, {throw}}}"#));
        let state = &s.scripts.state.objects;
        let plug = state.objects.get(state.row(OTHER).unwrap()).unwrap();
        assert_eq!((plug.speed, plug.spin), ([0.0, 0.0, 3.0], [0.0, std::f32::consts::PI, 0.0]));
    }
}
