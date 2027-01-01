//! Steps about a payload and the points of its track. (See `scripts` for how these files work.)
//!
//! As in the original, the server's engine sees who holds the payload, moves it and says which point it has reached, under
//! any rules. What a checkpoint is worth, when it waits and who wins is up to the scripts.

use echo_script::{Act, Call, Event, HostStep, Value, symbol};
use echo_server_map::ServerMap;

use super::steps_objects::own_if_unset;
use super::*;
use crate::engine::combat::cart::{Cart, Ran};

const PART: u64 = symbol("R15NetPayload");
const CLAIMS_CHANGED: u64 = symbol("delegate_OnClaimCountsChanged");
const FURTHER: u64 = symbol("delegate_OnFurthestDistanceChanged");
const RETURNED: u64 = symbol("delegate_OnReturnedToCheckpoint");
const HOME: u64 = symbol("delegate_OnReachedFinalDestination");
/// The answer of players' games to a payload at the goal. The game's rules end the round only when they hear it.
const DELIVERED: u64 = symbol("nevt_to_all_payload_delivered");
/// So long the scripts wait for it. Then the server's own word is enough: perhaps nobody is left to answer.
const ANSWER_WAIT: Duration = Duration::from_secs(1);
/// Scripts about objectives wait for it, about the point that is part of theirs.
const POINT_DONE: u64 = symbol("evt_cbt_objective_element_complete");
const FORWARD: u64 = symbol("forward");
const BACKWARD: u64 = symbol("backward");
const STILL: u64 = symbol("still");
/// After a stall no more than this counts.
const LONGEST_FRAME: f32 = 1.0;

#[derive(Default)]
pub struct State {
    payload: Option<Payload>,
}

struct Payload {
    actor: u64,
    cart: Cart,
    /// The track's points, from its start.
    points: Vec<Point>,
    ran: Option<Instant>,
    /// It is at the goal: when the scripts hear `DELIVERED` at the latest.
    delivered: Option<Instant>,
}

struct Point {
    actor: u64,
    metres: f32,
    /// The event scripts hear when the payload gets there for the first time.
    says: Option<u64>,
}

impl State {
    /// `object_at`: the name of the object with a network handle.
    pub fn of_file(map: &ServerMap, object_at: impl Fn(u16) -> Option<u64>) -> State {
        let (Some(&handle), Some(track)) = (map.target("payload").first(), map.places.track.as_ref()) else { return State::default() };
        let Some((actor, cart)) = object_at(handle).zip(Cart::of_file(map)) else {
            warn!(map = %map.name, "the payload stays where it is: its track leads nowhere, or its object isn't in the file");
            return State::default();
        };
        if !cart.seen() {
            warn!(map = %map.name, "no moving object stands at the start of the payload's track: players won't see the payload move");
        }
        let point = |p: &echo_server_map::TrackPoint| Point { actor: object_at(p.n).unwrap_or(Event::NOBODY), metres: p.m as f32, says: p.says };
        State { payload: Some(Payload { actor, cart, points: track.points.iter().map(point).collect(), ran: None, delivered: None }) }
    }

    pub fn is_there(&self) -> bool {
        self.payload.is_some()
    }

    pub fn is_near(&self, at: [f32; 3]) -> bool {
        self.payload.as_ref().is_some_and(|p| p.cart.near(at))
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    const PART: &[&str] = &["actor", "component"];
    const SET: &[&str] = &["actor", "component", "arg1"];
    vec![
        HostStep::ask("R15NetPayloadDistAlongTrackExpression", "output", PART, |s, c| Value::Real(cart(s, c).map_or(0.0, |p| p.dist()))),
        HostStep::ask("R15MoverDistanceFromOrigExpression", "output", PART, |s, c| Value::Real(distances(s, c)[0])),
        HostStep::ask("R15MoverDistanceToDestExpression", "output", PART, |s, c| Value::Real(distances(s, c)[1])),
        HostStep::ask("R15NetPayloadClaimStateExpression", "output", PART, |s, c| {
            Value::Symbol(cart(s, c).map_or(symbol("Unclaimed"), |p| p.claim_state()))
        }),
        HostStep::ask("R15NetPayloadNumAttackersClaimingExpression", "output", PART, |s, c| Value::Int(claims(s, c)[0].into())),
        HostStep::ask("R15NetPayloadNumDefendersClaimingExpression", "output", PART, |s, c| Value::Int(claims(s, c)[1].into())),
        HostStep::ask("R15NetPayloadCurrentDirectionExpression", "output", PART, |s, c| {
            Value::Symbol(if direction(s, c) < 0 { BACKWARD } else { FORWARD })
        }),
        HostStep::ask("R15NetPayloadDirectionMovementStateExpression", "output", PART, |s, c| {
            Value::Symbol(match direction(s, c) {
                0 => STILL,
                d if d < 0 => BACKWARD,
                _ => FORWARD,
            })
        }),
        HostStep::ask("R15NetPayloadIsAutodriveExpression", "output", PART, |s, c| Value::Flag(cart(s, c).is_some_and(|p| p.drives_itself()))),
        HostStep::ask("R15NetPayloadIsPausedExpression", "output", PART, |s, c| Value::Flag(cart(s, c).is_some_and(|p| p.paused()))),
        HostStep::ask("R15NetPayloadLockedExpression", "output", PART, |s, c| Value::Flag(cart(s, c).is_some_and(|p| p.locked()))),
        HostStep::act("R15NetPayloadSetPausedNode", SET, |s, c| change(s, c, |p, c| p.pause(c.flag(2)))),
        HostStep::act("R15NetPayloadSetLockedNode", SET, |s, c| change(s, c, |p, c| p.lock(c.flag(2)))),
        HostStep::act("R15NetPayloadSetIrreversibleNode", SET, |s, c| change(s, c, |p, c| p.one_way(c.flag(2)))),
        HostStep::act("R15NetPayloadSetMaxMPSNode", SET, |s, c| change(s, c, |p, c| p.set_speed(Some(c.real(2))))),
        HostStep::act("R15NetPayloadResetMaxMPSNode", PART, |s, c| change(s, c, |p, _| p.set_speed(None))),
        HostStep::act("R15NetPayloadSetSpoofedAttackersNode", SET, |s, c| change(s, c, |p, c| p.pretend(0, players(c)))),
        HostStep::act("R15NetPayloadSetSpoofedDefendersNode", SET, |s, c| change(s, c, |p, c| p.pretend(1, players(c)))),
        HostStep::act("R15NetPayloadSetAutoDriveNode", &["actor", "component", "arg1", "arg2"], |s, c| {
            let out = cart(s, c).and_then(|p| p.drive_itself(c.flag(2), c.real(3)));
            send(s, out.into_iter().collect());
            Act::Done
        })
        .price(16),
        HostStep::act("R15NetPayloadResetToStartNode", PART, |s, c| {
            let out = cart(s, c).map(|p| p.restart()).unwrap_or_default();
            if let Some(p) = &mut s.scripts.state.payload.payload {
                p.delivered = None;
            }
            send(s, out);
            show_place(s);
            Act::Done
        })
        .price(16),
        HostStep::ask("R15TrackPointDistanceAlongTrackExpression", "output", PART, |s: &mut Session, c| {
            let actor = own_if_unset(c, 0);
            let points = s.scripts.state.payload.payload.as_ref().map_or(&[][..], |p| &p.points);
            Value::Real(points.iter().find(|p| p.actor == actor).map_or(0.0, |p| p.metres))
        })
        .price(16),
        HostStep::ask("R15TrackPointTrackLengthExpression", "output", PART, |s: &mut Session, _| {
            Value::Real(s.scripts.state.payload.payload.as_ref().and_then(|p| p.points.last()).map_or(0.0, |p| p.metres))
        }),
    ]
}

pub fn before(s: &mut Session) {
    if s.scripts.state.payload.payload.is_none() {
        return;
    }
    let (mut holding, mut origin) = ([0u8; 2], u32::MAX);
    for (addr, p) in s.peers.iter().filter(|(_, p)| p.on_payload && p.stage == Stage::Joined) {
        // PHASE SHIFT's user can't take or hold the objective.
        if !s.gear.alive(*addr) || s.gear.immune(addr, "disable_objectives") {
            continue;
        }
        match p.team {
            TEAM_ORANGE => {
                holding[0] += 1;
                origin = origin.min(s.gear.slot_of(addr));
            }
            TEAM_BLUE => holding[1] += 1,
            _ => {}
        }
    }
    let playing = s.script_match.plays.as_ref().is_none_or(|plays| plays.holds(s.scripts.vars.values()));
    let now = s.scripts.frame_time();
    run_payload(s, now, holding, origin, playing);
}

/// Whether a player's game may not say this: the server knows better where its payload is.
pub fn refuses(s: &Session, name: u64) -> bool {
    let Some(p) = &s.scripts.state.payload.payload else { return false };
    match name {
        DELIVERED => p.delivered.is_none(),
        CLAIMS_CHANGED | FURTHER | RETURNED | HOME | POINT_DONE => true,
        _ => p.points.iter().any(|point| point.says == Some(name)),
    }
}

/// Whether this was the awaited answer to a payload at the goal. The scripts hear it in the next frame, from the server,
/// so that no flood of other events can swallow it.
pub fn answered(s: &mut Session, name: u64) -> bool {
    let now = s.scripts.now();
    let due = s.scripts.state.payload.payload.as_mut().filter(|_| name == DELIVERED).and_then(|p| p.delivered.as_mut());
    due.map(|due| *due = now.min(*due)).is_some()
}

/// `holding`: attackers and defenders with a hand on it; `origin`: the slot of one of those attackers.
/// `playing`: hands move it now.
fn run_payload(s: &mut Session, now: Instant, holding: [u8; 2], origin: u32, playing: bool) {
    let Some(p) = &mut s.scripts.state.payload.payload else { return };
    let dt = p.ran.replace(now).map_or(0.0, |ran| now.saturating_duration_since(ran).as_secs_f32().min(LONGEST_FRAME));
    let before = p.cart.dist();
    let Ran { claims_changed, further, returned, home, reached, out } = p.cart.run(dt, holding, origin, playing);
    let (actor, moved) = (p.actor, p.cart.dist() != before);
    if home {
        p.delivered = Some(now + ANSWER_WAIT);
    }
    let delivered = p.delivered.take_if(|due| now >= *due).is_some();
    if moved {
        show_place(s);
    }
    send(s, out);
    for (happened, name) in [(claims_changed, CLAIMS_CHANGED), (further, FURTHER), (returned, RETURNED)] {
        if happened {
            tell(s, name, actor);
        }
    }
    for at in reached {
        let points = s.scripts.state.payload.payload.as_ref().map_or(&[][..], |p| &p.points);
        let Some(&Point { actor: point, says, .. }) = points.get(at) else { continue };
        // As in the original, the end isn't one of these: it is told below.
        if at + 1 < points.len() {
            s.tell_scripts(Event::about(POINT_DONE, point));
        }
        if let Some(name) = says {
            s.pass_to_scripts(Event::about(name, point));
        }
    }
    if home {
        tell(s, HOME, actor);
    }
    if delivered {
        s.pass_to_scripts(Event { module: PART, ..Event::about(DELIVERED, actor) });
    }
}

fn tell(s: &mut Session, name: u64, actor: u64) {
    s.tell_scripts(Event { module: PART, ..Event::about(name, actor) });
}

fn send(s: &mut Session, out: Vec<crate::engine::combat::Out>) {
    if !s.scripts.silent && !out.is_empty() {
        s.combat_outs(out);
    }
}

/// Scripts find the object where it stands now.
fn show_place(s: &mut Session) {
    let Some(p) = &s.scripts.state.payload.payload else { return };
    let (at, turn) = p.cart.place();
    s.scripts.state.objects.stand(p.actor, at, turn);
}

/// The payload in input 0, or else the one the script sits on.
fn cart<'a>(s: &'a mut Session, c: &Call) -> Option<&'a mut Cart> {
    let actor = own_if_unset(c, 0);
    s.scripts.state.payload.payload.as_mut().filter(|p| p.actor == actor).map(|p| &mut p.cart)
}

/// How far the payload is from the start of its track, and from the end.
fn distances(s: &mut Session, c: &Call) -> [f32; 2] {
    let end = s.scripts.state.payload.payload.as_ref().and_then(|p| p.points.last()).map_or(0.0, |p| p.metres);
    cart(s, c).map_or([0.0; 2], |cart| [cart.dist(), (end - cart.dist()).max(0.0)])
}

fn change(s: &mut Session, c: &Call, how: impl FnOnce(&mut Cart, &Call)) -> Act {
    if let Some(p) = cart(s, c) {
        how(p, c);
    }
    Act::Done
}

fn claims(s: &mut Session, c: &Call) -> [u8; 2] {
    cart(s, c).map_or([0; 2], |p| p.claims())
}

fn direction(s: &mut Session, c: &Call) -> i8 {
    cart(s, c).map_or(0, |p| p.direction())
}

fn players(c: &Call) -> u8 {
    c.int(2).clamp(0, MAX_SLOTS as i32) as u8
}

impl Session {
    /// The number in touch messages of the payload that the map's scripts drive.
    pub(in crate::engine) fn scripts_payload_touch(&self) -> Option<u8> {
        self.scripts.state.payload.payload.as_ref().map(|p| p.cart.touch_entry())
    }

    /// Where that payload is, for players' games.
    pub(in crate::engine) fn scripts_payload_physics(&self, now_us: u64) -> Option<Vec<u8>> {
        self.scripts.state.payload.payload.as_ref().filter(|_| !self.scripts.silent)?.cart.physics(now_us)
    }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with, run};
    use super::*;
    use crate::engine::combat::{PAYLOAD_MISC, PAYLOAD_TRACKPOINT};
    use crate::engine::map_file::tests::combat_from_kits;

    const CART: u64 = symbol("cart");
    const CHECKPOINT: u64 = symbol("checkpoint reached");
    const TRACK: &str = r#"{"points": [{"n": 30, "m": 0, "at": [0, 0, 0]}, {"n": 31, "m": 4, "at": [4, 0, 0], "kind": "checkpoint", "says": "CHECKPOINT"},
        {"n": 32, "m": 7, "at": [7, 0, 0], "kind": "stop"}, {"n": 33, "m": 12, "at": [12, 0, 0], "kind": "end"}], "speed_mps": 2.0, "auto_mps": 0.5}"#;

    /// Guards a match against a player's game that claims a win, and against one that hangs because no game answers.
    #[test]
    fn a_payload_is_delivered_when_the_server_has_it_at_the_goal() {
        let mut s = match_with(&[(0, TEAM_ORANGE), (1, TEAM_BLUE)]);
        let track: serde_json::Value = serde_json::from_str(&TRACK.replace("CHECKPOINT", &format!("{CHECKPOINT:016x}"))).unwrap();
        let file = combat_from_kits("mpl_own_script_delivery_test", "payload", |json| json["places"]["track"] = track).unwrap();
        s.scripts.on = true;
        s.scripts.state.payload = State::of_file(file.map(), |h| Some(h.into()));
        let (cheat, other) = (s.slot_addr[0].unwrap(), s.slot_addr[1].unwrap());
        let clock = Instant::now();
        s.scripts.clock = Some(clock);
        let says = |s: &mut Session, name: u64| s.on_client_event(cheat, &component_event(name, PART, 1, FILTER_ALL_ALT));
        let passed_on = |s: &Session, name: u64| {
            s.peers[&other].t.queued_reliable.iter().filter(|m| m.0 == COMPONENT_EVENT && m.1.starts_with(&name.to_le_bytes())).count()
        };
        let mut at = 0;
        let mut push = |s: &mut Session, tenths: u64| {
            for _ in 0..tenths {
                at += 100;
                s.scripts.clock = Some(clock + Duration::from_millis(at));
                run_payload(s, clock + Duration::from_millis(at), [1, 0], 0, true);
            }
            s.scripts.heard.drain(..).filter(|e| matches!(e.name, HOME | DELIVERED)).map(|e| (e.name, e.sender)).collect::<Vec<_>>()
        };

        push(&mut s, 20);
        for name in [DELIVERED, HOME, POINT_DONE, CHECKPOINT, symbol("nevt_cbt_game_win_orange"), symbol("nevt_round_over")] {
            says(&mut s, name);
            assert_eq!(passed_on(&s, name), 0, "nor do the others' games hear it");
        }
        assert!(push(&mut s, 10).is_empty(), "it is on its way");

        let goal = (HOME, Event::NOBODY);
        let word = (DELIVERED, Event::NOBODY);
        let mut heard = Vec::new();
        while heard.is_empty() {
            heard = push(&mut s, 1);
        }
        assert_eq!(heard, [goal]);
        assert!(push(&mut s, 5).is_empty(), "waits for an answer");
        says(&mut s, DELIVERED);
        says(&mut s, DELIVERED);
        assert_eq!(push(&mut s, 30), [word], "once, however many answer");
        assert_eq!(passed_on(&s, DELIVERED), 2);
        says(&mut s, DELIVERED);
        assert!(push(&mut s, 5).is_empty(), "too late for this round");

        let payload = s.scripts.state.payload.payload.as_ref().unwrap().actor;
        run(&mut s, "R15NetPayloadResetToStartNode", &format!(r#"{{"actor": {{"s": "{payload:016x}"}}}}"#));
        says(&mut s, DELIVERED);
        assert!(push(&mut s, 10).is_empty(), "a new round begins at the start");
        assert_eq!(push(&mut s, 120), [goal, word], "nobody answers");
    }

    /// Guards payloads under a map's own scripts: attackers move it, defenders stop it, and scripts hear of a checkpoint
    /// once, can halt it there, and have it drive itself.
    #[test]
    fn scripts_drive_a_payload_along_its_track() {
        let mut s = match_with(&[(0, TEAM_ORANGE), (1, TEAM_BLUE)]);
        let track: serde_json::Value = serde_json::from_str(&TRACK.replace("CHECKPOINT", &format!("{CHECKPOINT:016x}"))).unwrap();
        let file = combat_from_kits("mpl_own_script_payload_test", "payload", |json| json["places"]["track"] = track).unwrap();
        let handle = file.map().target("payload")[0];
        let state = State::of_file(file.map(), |h| Some(if h == handle { CART } else { h.into() }));
        s.scripts.on = true;
        s.scripts.state.payload = state;
        let on = |more: &str| format!(r#"{{"actor": {{"s": "{CART:016x}"}}{more}}}"#);
        let start = Instant::now();
        let mut at = 0;
        let mut hold = |s: &mut Session, playing: bool, holding: [u8; 2], secs: u32| {
            for _ in 0..secs * 10 {
                run_payload(s, start + Duration::from_millis(at), holding, 0, playing);
                at += 100;
            }
            s.scripts.heard.drain(..).map(|e| e.name).filter(|n| *n != FURTHER).collect::<Vec<_>>()
        };
        let dist = |s: &mut Session| match answers(s, &[("R15NetPayloadDistAlongTrackExpression", "output", &on(""))])[..] {
            [Value::Real(m)] => m,
            ref other => panic!("{other:?}"),
        };
        let count = |s: &mut Session, ty: u64| {
            let addr = s.slot_addr[0].unwrap();
            std::mem::take(&mut s.peers.get_mut(&addr).unwrap().t.queued_reliable).iter().filter(|m| m.0 == ty).count()
        };

        assert_eq!(hold(&mut s, false, [1, 0], 2), [CLAIMS_CHANGED]);
        assert_eq!(dist(&mut s), 0.0, "the round hasn't begun");
        assert!(hold(&mut s, true, [1, 0], 1).is_empty());
        let pushed = dist(&mut s);
        assert!(pushed > 0.5);
        assert_eq!(hold(&mut s, true, [1, 1], 3), [CLAIMS_CHANGED]);
        assert_eq!(dist(&mut s), pushed, "contested");
        let ends = ["R15MoverDistanceFromOrigExpression", "R15MoverDistanceToDestExpression"].map(|step| (step, "output", on("")));
        let ends = answers(&mut s, &ends.each_ref().map(|(step, output, object)| (*step, *output, object.as_str())));
        assert_eq!(ends, [pushed, 12.0 - pushed].map(Value::Real));

        // Bug: the last speed went on being sent, and the players' games ran the payload on and pulled it back.
        let sent_speed = |s: &Session| s.scripts.state.payload.payload.as_ref().unwrap().cart.moved_at();
        assert_eq!(sent_speed(&s), 0.0, "it stands still");

        assert!(count(&mut s, PAYLOAD_MISC) > 0);
        assert_eq!(hold(&mut s, true, [1, 0], 3), [CLAIMS_CHANGED, POINT_DONE, CHECKPOINT]);
        assert_eq!(count(&mut s, PAYLOAD_TRACKPOINT), 1);
        let says = |s: &mut Session, step: &str| answers(s, &[(step, "output", &on(""))])[0].flag();
        let states = ["R15NetPayloadIsPausedExpression", "R15NetPayloadLockedExpression", "R15NetPayloadIsAutodriveExpression"];
        assert_eq!(states.map(|step| says(&mut s, step)), [false; 3]);
        run(&mut s, "R15NetPayloadSetPausedNode", &on(r#", "arg1": {"b": true}"#));
        run(&mut s, "R15NetPayloadSetLockedNode", &on(r#", "arg1": {"b": true}"#));
        assert_eq!(states.map(|step| says(&mut s, step)), [true, true, false]);
        run(&mut s, "R15NetPayloadSetLockedNode", &on(r#", "arg1": {"b": false}"#));
        assert_eq!(states.map(|step| says(&mut s, step)), [true, false, false]);
        let on_it = ["R15NetPayloadNumAttackersClaimingExpression", "R15NetPayloadNumDefendersClaimingExpression"].map(|step| answers(&mut s, &[(step, "int output", &on(""))])[0]);
        assert_eq!(on_it, [Value::Int(1), Value::Int(0)]);
        let end = s.scripts.state.payload.payload.as_ref().and_then(|p| p.points.last()).unwrap().actor;
        let along = ["R15TrackPointDistanceAlongTrackExpression", "R15TrackPointTrackLengthExpression"]
            .map(|step| answers(&mut s, &[(step, "real output", &format!(r#"{{"actor": {{"s": "{end:016x}"}}}}"#))])[0]);
        assert_eq!(along, [Value::Real(12.0); 2]);
        let halted = dist(&mut s);
        assert!(hold(&mut s, true, [1, 0], 2).is_empty());
        assert_eq!(dist(&mut s), halted);

        run(&mut s, "R15NetPayloadSetAutoDriveNode", &on(r#", "arg1": {"b": true}, "arg2": {"r": 0.5}"#));
        assert_eq!(hold(&mut s, true, [0, 1], 2), [CLAIMS_CHANGED]);
        assert!((dist(&mut s) - halted - 1.0).abs() < 0.01, "by itself, whoever holds it");
        assert!(says(&mut s, "R15NetPayloadIsAutodriveExpression"));
        assert_eq!(sent_speed(&s), 0.5);
        run(&mut s, "R15NetPayloadSetAutoDriveNode", &on(r#", "arg1": {"b": false}, "arg2": {"r": 0.5}"#));
        run(&mut s, "R15NetPayloadSetPausedNode", &on(r#", "arg1": {"b": false}"#));
        assert_eq!(hold(&mut s, true, [0, 1], 60), [RETURNED], "a defender rolls it back to the checkpoint and no further");
        assert!((dist(&mut s) - 4.0).abs() < 0.01);

        assert_eq!(hold(&mut s, true, [1, 0], 9), [CLAIMS_CHANGED, POINT_DONE, HOME, DELIVERED], "the end itself is no part of an objective");
        assert_eq!(dist(&mut s), 12.0);
        assert_eq!(sent_speed(&s), 0.0, "home");
        run(&mut s, "R15NetPayloadSetLockedNode", &on(r#", "arg1": {"b": true}"#));
        run(&mut s, "R15NetPayloadResetToStartNode", &on(""));
        assert_eq!(dist(&mut s), 0.0);
        assert_eq!(hold(&mut s, true, [1, 0], 4), [POINT_DONE, CHECKPOINT], "and a new round hears of it again");

        run(&mut s, "R15NetPayloadResetToStartNode", &on(""));
        run(&mut s, "R15NetPayloadSetAutoDriveNode", &on(r#", "arg1": {"b": true}, "arg2": {"r": 1e30}"#));
        run_payload(&mut s, start + Duration::from_millis(at - 80), [0; 2], 0, true);
        assert!((dist(&mut s) - 2.0).abs() < 0.01, "0.02 s at 100 m/s: no script gets it faster");
    }

    #[test]
    fn a_script_claims_slows_and_holds_the_payload() {
        use super::super::steps_table::{Is, check_in};
        let track: serde_json::Value = serde_json::from_str(&TRACK.replace("CHECKPOINT", &format!("{CHECKPOINT:016x}"))).unwrap();
        let file = combat_from_kits("mpl_own_script_payload_table", "payload", |json| json["places"]["track"] = track).unwrap();
        let clock = Instant::now();
        let fresh = || {
            let mut s = match_with(&[(0, TEAM_ORANGE), (1, TEAM_BLUE)]);
            s.scripts.on = true;
            s.scripts.state.payload = State::of_file(file.map(), |h| Some(h.into()));
            s
        };
        let cart = fresh().scripts.state.payload.payload.unwrap().actor;
        let part = format!("actor:x{cart:x}");
        let set = |s: &mut Session, step: &str, value: &str| run(s, step, &format!(r#"{{"actor": {{"s": "{cart:016x}"}}, "arg1": {value}}}"#));
        let is = |s: &mut Session, attackers: i32, defenders: i32, state: Is| {
            check_in(s, &[
                ("R15NetPayloadNumAttackersClaimingExpression", "output", &part, Is::I(attackers)),
                ("R15NetPayloadNumDefendersClaimingExpression", "output", &part, Is::I(defenders)),
                ("R15NetPayloadClaimStateExpression", "output", &part, state),
            ]);
        };
        let push = |s: &mut Session, from: u64, tenths: u64, claims: [u8; 2]| {
            for k in from..from + tenths {
                run_payload(s, clock + Duration::from_millis(100 * k), claims, 0, true);
            }
            s.scripts.state.payload.payload.as_ref().unwrap().cart.dist()
        };
        let mut s = fresh();
        is(&mut s, 0, 0, Is::S(symbol("Unclaimed")));
        check_in(&mut s, &[
            ("R15NetPayloadDirectionMovementStateExpression", "output", &part, Is::S(STILL)),
            ("R15NetPayloadCurrentDirectionExpression", "output", &part, Is::S(FORWARD)),
        ]);
        set(&mut s, "R15NetPayloadSetSpoofedAttackersNode", r#"{"i": 2}"#);
        set(&mut s, "R15NetPayloadSetSpoofedDefendersNode", r#"{"i": 1}"#);
        push(&mut s, 0, 1, [0, 0]);
        is(&mut s, 2, 1, Is::S(symbol("Contested")));


        let mut s = fresh();
        push(&mut s, 0, 1, [0, 0]);
        set(&mut s, "R15NetPayloadSetMaxMPSNode", r#"{"r": 0.5}"#);
        let slow = push(&mut s, 1, 20, [1, 0]);
        assert!(slow > 0.0 && slow <= 1.01, "{slow} m in 2 s");
        run(&mut s, "R15NetPayloadResetMaxMPSNode", &format!(r#"{{"actor": {{"s": "{cart:016x}"}}}}"#));
        let fast = push(&mut s, 21, 10, [1, 0]) - slow;
        assert!(fast > 0.6, "{fast} m in 1 s");
        set(&mut s, "R15NetPayloadSetIrreversibleNode", r#"{"b": true}"#);
        let there = push(&mut s, 31, 1, [0, 1]);
        assert!(push(&mut s, 32, 600, [0, 1]) >= there, "it never goes back");
    }
}
