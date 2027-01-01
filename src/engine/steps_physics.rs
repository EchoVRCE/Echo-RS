//! Steps about the disc, grabbing, and loose and spawned objects. (See
//! `scripts` for how these files work.)
//!
//! The disc is the one moving object of a map the server can take, place and
//! throw. Speeds given to other objects are kept for the questions about
//! them, but nothing flies on the server by them.

use echo_script::{Act, Call, HostStep, Value};

use super::steps_objects::objects::{self, V3, off};
use super::steps_objects::{four, is_nobody, numbers, own_if_unset, slot_in, switch_object, vector};
use super::*;
use crate::engine::body::{Body, STILL};
use crate::engine::props;
use crate::engine::walls::doors::MAIN_DISC;

#[path = "pool.rs"]
mod pool;

#[derive(Default)]
pub struct State {
    /// Where the disc last went into a goal.
    pub(super) scored: V3,
    pool: pool::State,
    /// The disc and the loose objects no player may take: those with a priority above his.
    out_of_reach: Vec<u64>,
    pub(super) sent: Option<Sent>,
    /// In which frame scripts last put bodies somewhere at once, and which.
    warped: (u64, Vec<u64>),
}

/// What a script has sent somewhere by its speed: where to, how it moved before, and in which frame.
pub(super) struct Sent {
    pub actor: u64,
    pub to: V3,
    pub speed: V3,
    pub spin: V3,
    pub frame: u64,
}

/// Until a script takes it back. Only the disc and loose objects move against walls here.
fn keep_apart(s: &mut Session, c: &Call, apart: bool) -> Act {
    let (object, other) = (own_if_unset(c, 0), c.symbol(1));
    if is_nobody(other) || object == other || s.scripts.silent {
        return Act::Done;
    }
    let [a, b] = [object, other].map(|actor| if s.is_disc(actor) { MAIN_DISC } else { actor });
    let kept = s.gear.map_walls.as_mut().is_none_or(|walls| walls.keep_apart(a, b, apart));
    if kept { Act::Done } else { Act::Dropped }
}

/// Its body didn't move there, it was put there. Known until the next frame, as in the game until its physics go on.
pub(super) fn note_warp(s: &mut Session, actor: u64) {
    let frame = s.scripts.frames;
    let warped = &mut s.scripts.state.physics.warped;
    if warped.0 != frame {
        *warped = (frame, Vec::new());
    }
    if warped.1.len() < MOST_WARPED && !warped.1.contains(&actor) {
        warped.1.push(actor);
    }
}

/// The game puts the body where its object has been set. Here the two are never apart, except that something that flies
/// is sent to a new place by its speed: it is put there at once, and flies on as before.
fn warp_in_place(s: &mut Session, c: &Call) -> Act {
    let (actor, frame) = (own_if_unset(c, 0), s.scripts.frames);
    note_warp(s, actor);
    if let Some(sent) = s.scripts.state.physics.sent.take_if(|sent| sent.actor == actor && sent.frame == frame) {
        s.flying_put(actor, sent.to);
        s.flying_throw(actor, sent.speed, sent.spin);
    }
    Act::Done
}

/// `space` of `PhysicsExpression`: the object's own.
const OWN: i32 = 0;
/// The fastest the disc's message can carry (m/s, each axis).
const DISC_SPEED_MAX: f32 = 78.0;
const DISC_SPIN_MAX: f32 = 140.0;
/// What a player's grab has in the game. It is refused for an object with more.
const HAND_PRIORITY: f32 = 5.0;
/// Bodies a frame that are remembered as put somewhere at once.
const MOST_WARPED: usize = 256;
/// Objects whose priority a script may ask for after it was set.
const MOST_PRIORITIES: usize = 1024;

const SPEED_OF: &[&str] = &["actor", "component", "space", "tfcomponent", "angvelrep"];
const SET_SPEED: &[&str] = &["actor", "component", "allownonintegrating", "velocity", "velocity.x", "velocity.y", "velocity.z"];
const SET_SPIN: &[&str] = &["actorname", "component", "allownonintegrating", "useradians", "angle", "axis", "axis.x", "axis.y", "axis.z"];
const THROW: &[&str] = &["actor", "component", "arg1", "arg1.x", "arg1.y", "arg1.z", "arg2", "arg2.x", "arg2.y", "arg2.z"];
const CHANGE_GRABBABLE: &[&str] = &[
    "actor",
    "component",
    "enable",
    "targetbodies",
    "bodytargets.used",
    "bodytargets.padding",
    "bodytargets.0",
    "bodytargets.1",
    "bodytargets.2",
    "bodytargets.3",
    "bodytargets.4",
    "bodytargets.5",
    "bodytargets.6",
    "bodytargets.7",
    "bodytargets.8",
    "bodytargets.9",
    "bodytargets.10",
    "bodytargets.11",
    "bodytargets.12",
    "bodytargets.13",
    "bodytargets.14",
    "bodytargets.15",
];

/// Whether scripts took the object from the pool.
pub(super) fn is_pooled(s: &Session, object: u64) -> bool {
    s.scripts.state.physics.pool.holds(object)
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::act("R15SetFrisbeeVelocityNode", THROW, |s: &mut Session, c| {
            s.set_speed(own_if_unset(c, 0), Some(vector(c, 2)), Some(vector(c, 6)));
            Act::Done
        }),
        HostStep::act("PhysicsSetWorldVelocityNode", SET_SPEED, |s, c| {
            s.set_speed(own_if_unset(c, 0), Some(vector(c, 3)), None);
            Act::Done
        }),
        HostStep::act("PhysicsSetLocalVelocityNode", SET_SPEED, |s, c| {
            let actor = own_if_unset(c, 0);
            let speed = objects::turn(s.scripts.state.objects.place(actor).turn, vector(c, 3));
            s.set_speed(actor, Some(speed), None);
            Act::Done
        }),
        HostStep::act("PhysicsSetWorldAngularVelocityNode", SET_SPIN, |s, c| {
            s.set_speed(own_if_unset(c, 0), None, Some(spin(c)));
            Act::Done
        }),
        HostStep::act("PhysicsSetLocalAngularVelocityNode", SET_SPIN, |s, c| {
            let actor = own_if_unset(c, 0);
            let spin = objects::turn(s.scripts.state.objects.place(actor).turn, spin(c));
            s.set_speed(actor, None, Some(spin));
            Act::Done
        }),
        HostStep::act("AddCollisionExclusionNode", &["actornodeid", "otheractornodeid", "component", "othercomponent", "recoverable", "distance"], |s, c| keep_apart(s, c, true)),
        HostStep::act("RemoveCollisionExclusionNode", &["actornodeid", "otheractornodeid", "component", "othercomponent"], |s, c| keep_apart(s, c, false)),
        HostStep::act("PhysicsWarpInPlaceNode", &["actor", "component", "freeze"], warp_in_place),
        HostStep::act("R15NetTransferOwnershipNode", &["actorname", "componentname", "toownerid"], |s, c| {
            // Back to the server. A player takes an object with his own hand alone.
            if c.int(2) == -1 {
                s.flying_take(own_if_unset(c, 0));
            }
            Act::Done
        }),
        HostStep::act("R15NetResetTimeSinceHeldNode", &["actorname", "componentname"], |s, c| {
            s.flying_untouched(own_if_unset(c, 0));
            Act::Done
        }),
        HostStep::ask("PhysicsExpression", "warped", SPEED_OF, |s, c| {
            let (frame, bodies) = &s.scripts.state.physics.warped;
            Value::Flag(*frame == s.scripts.frames && bodies.contains(&own_if_unset(c, 0)))
        }),
        HostStep::ask("R15HeldObjectActorNodeIdExpression", "actornodeid", &["playeractor", "armidx"], held_by),
        // A question about the player at this computer: a server has none.
        HostStep::ask("R15IsPlayerGrabbingActorExpression", "output", &["actor", "arm"], |_, _| Value::Flag(false)),
        // Each player's own game knows what his fingers press; a script there has to say so.
        HostStep::ask("R15ButtonInteractExpression", "maxpressdistancepercent", &["actor", "component"], |_, _| Value::Real(0.0)),
        HostStep::ask("R15ButtonInteractExpression", "requiredpressdistancepercent", &["actor", "component"], |_, _| Value::Real(0.0)),
        HostStep::ask("R15ButtonInteractExpression", "pressingarm", &["actor", "component"], |_, _| Value::Int(0)),
        // Only in each player's own game: his hands, and what is seen.
        HostStep::act("R15ButtonInteractSetLockedDownNode", &["actor", "arg1", "component"], |_, _| Act::Done),
        HostStep::act("R15NetChangeGrabbableNode", CHANGE_GRABBABLE, |_, _| Act::Done),
        HostStep::act("R15ForceHoldReleaseNode", &["hand", "allowregrab"], |_, _| Act::Done),
        HostStep::act("SetPhysicsPriorityNode", &["actor", "component", "priority"], |s, c| {
            let (object, priority) = (own_if_unset(c, 0), c.real(2));
            let set = &mut s.scripts.state.values.priorities;
            if set.len() < MOST_PRIORITIES || set.contains_key(&object) {
                set.insert(object, priority);
            }
            s.set_priority(object, priority);
            Act::Done
        }),
        HostStep::act("R15SetFrisbeeSlowOnGrabNode", &["actor", "arg1", "component"], |_, _| Act::Done),
        HostStep::act("R15FrisbeeSetLightIntensityNode", &["actor", "arg1", "component"], |_, _| Act::Done),
        HostStep::act("R15FrisbeeSetLightColorNode", &["actor", "component", "arg1", "arg1.x", "arg1.y", "arg1.z"], |_, _| Act::Done),
        HostStep::act("EnableIntegrationNode", &["actor", "enable"], |s, c| {
            switch_object(s, own_if_unset(c, 0), off::INTEGRATION, c.flag(1));
            s.scripts.state.places.set_integrates(own_if_unset(c, 0), c.flag(1));
            Act::Done
        }),
    ];
    rows.extend(pool::steps());
    rows.extend(numbers!("PhysicsExpression", "linearvelocity", SPEED_OF, |s: &mut Session, c: &Call| s.speed_of(c, |o| o.speed)));
    rows.extend(numbers!("PhysicsExpression", "angularvelocity", SPEED_OF, |s: &mut Session, c: &Call| s.speed_of(c, |o| o.spin)));
    rows.extend(numbers!("R15ButtonInteractExpression", "notpressedpos", &["actor", "component"], |s: &mut Session, c: &Call| {
        let state = &s.scripts.state.objects;
        state.row(own_if_unset(c, 0)).and_then(|r| state.objects.get(r)).map_or([0.0; 3], |o| o.rest)
    }));
    rows.extend(numbers!("R15FrisbeeExpression", "positionscored", &["actorname"], |s: &mut Session, _: &Call| s.scripts.state.physics.scored));
    rows.extend(numbers!("R15FrisbeeExpression", "spawnposition", &["actorname"], |s: &mut Session, c: &Call| {
        s.other_disc_home(own_if_unset(c, 0)).unwrap_or_else(|| metres(s.disc_home()))
    }));
    rows
}

/// No created object has to be sent to anybody, now or when he comes.
pub fn settled(s: &Session) -> bool {
    s.scripts.state.physics.pool.is_empty()
}

pub fn before(s: &mut Session) {
    s.scripts.state.physics.pool.new_frame();
    if let Some(at) = s.arena.frozen {
        s.scripts.state.physics.scored = metres(at);
    }
}

pub fn after(s: &mut Session) {
    pool::catch_up(s);
}

fn metres((x, y, z): (i32, i32, i32)) -> V3 {
    [x, y, z].map(|mm| mm as f32 / 1000.0)
}

/// A turn about an axis in a second, as a vector (rad/s).
fn spin(c: &Call) -> V3 {
    let speed = if c.flag(3) { c.real(4) } else { c.real(4).to_radians() };
    objects::unit(vector(c, 5)).map_or([0.0; 3], |axis| axis.map(|x| x * speed))
}

/// What a player holds. The touch messages don't say with which hand, so both answer the same.
pub(super) fn held_by(s: &mut Session, c: &Call) -> Value {
    let state = &s.scripts.state.objects;
    let touch = state.disc_touch;
    let holds = touch.held && slot_in(c.symbol(0)).is_some() && s.actor_of(touch.owner) == c.symbol(0);
    let disc = state.disc.filter(|_| holds).and_then(|row| state.objects.get(row));
    if disc.is_none() && slot_in(c.symbol(0)).is_some() {
        return Value::Symbol(s.other_disc_held_by(c.symbol(0)).unwrap_or(Event::NOBODY));
    }
    Value::Symbol(disc.map_or(Event::NOBODY, |o| o.actor))
}

impl Session {
    pub(super) fn is_disc(&self, actor: u64) -> bool {
        let state = &self.scripts.state.objects;
        state.disc.is_some() && state.row(actor) == state.disc
    }

    pub(super) fn set_priority(&mut self, actor: u64, priority: f32) {
        let within_reach = HAND_PRIORITY >= priority;
        let named = self.is_disc(actor) || self.script_match.loose.iter().any(|o| o.actor == Some(actor));
        let list = &mut self.scripts.state.physics.out_of_reach;
        list.retain(|a| *a != actor);
        if named && !within_reach {
            list.push(actor);
        }
    }

    pub(super) fn disc_out_of_reach(&self) -> bool {
        let state = &self.scripts.state;
        state.physics.out_of_reach.iter().any(|actor| self.is_disc(*actor)) || state.objects.disc_is_off()
    }

    /// Whether the map's scripts keep players from taking this loose object now.
    pub(in crate::engine::session) fn loose_locked(&self, set: u32, entry: u32) -> bool {
        if self.fixtures.as_ref().is_some_and(|f| f.loose.is_off(set, entry)) {
            return true;
        }
        let locks = &self.script_match.loose;
        if locks.is_empty() || self.scripts.silent {
            return false;
        }
        let Some(level) = self.fixtures.as_ref().and_then(|f| f.level_of(set, entry)) else { return false };
        locks.iter().find(|o| (o.level, o.entry) == (level, entry)).is_some_and(|o| {
            o.when.as_ref().is_some_and(|when| when.holds(self.scripts.vars.values()))
                || o.actor.is_some_and(|actor| self.scripts.state.physics.out_of_reach.contains(&actor))
        })
    }

    fn speed_of(&self, c: &Call, of: impl Fn(&objects::Object) -> V3) -> V3 {
        let state = &self.scripts.state.objects;
        let object = state.row(own_if_unset(c, 0)).and_then(|r| state.objects.get(r));
        object.map_or([0.0; 3], |o| if c.int(2) == OWN { objects::turn_back(o.world.turn, of(o)) } else { of(o) })
    }

    /// Gives an object a speed (m/s) and spin (rad/s), in the world; none: as it is. The disc flies on by it.
    pub(super) fn set_speed(&mut self, actor: u64, speed: Option<V3>, spin: Option<V3>) {
        // A player's body is moved by his own game alone.
        if slot_in(actor).is_some() || speed.iter().chain(&spin).flatten().any(|x| !x.is_finite()) {
            return;
        }
        let state = &mut self.scripts.state.objects;
        let Some(row) = state.row_or_new(actor) else { return };
        let Some(o) = state.objects.get_mut(row) else { return };
        (o.speed, o.spin) = (speed.unwrap_or(o.speed), spin.unwrap_or(o.spin));
        let (speed, spin) = (o.speed, o.spin);
        self.flying_throw(actor, speed, spin);
    }

    /// Where the disc is and how it moves, whoever has it.
    pub(super) fn disc_body(&self) -> Body {
        let a = &self.arena;
        let still = |p: V3, q: objects::Turn| Body { p, v: [0.0; 3], q, w: [0.0; 3] };
        if a.server_disc {
            let turn = a.parked_turn.map_or(objects::NO_TURN, |t| t.0);
            return a.sim.unwrap_or(still(metres(a.server_disc_pos()), turn));
        }
        let mut body = a.holder_state.as_deref().and_then(props::first_body).unwrap_or(still([0.0; 3], objects::NO_TURN));
        if let Some([x, y, z]) = a.disc_at {
            body.p = metres((x, y, z));
        }
        body
    }

    /// A disc of the server's that rests where a wall now goes is set moving.
    pub(in crate::engine::session) fn push_resting_disc(&mut self) {
        if !self.arena.server_disc || self.arena.parked.is_none() {
            return;
        }
        let mut disc = self.disc_body();
        let walls = crate::engine::walls::doors::for_disc(self.gear.map_walls.as_deref(), self.info.level);
        if disc.make_way(walls, crate::engine::body::disc()) || disc.depth(walls, crate::engine::body::disc()) > 0.0 {
            (self.arena.sim, self.arena.sim_at) = (Some(disc), Instant::now());
        }
    }

    /// Whose the disc is, and whether he has it in his hand.
    pub(super) fn disc_touched(&self) -> (u32, bool) {
        if self.arena.server_disc {
            return (u32::MAX, false);
        }
        let held = self.touch.get(&(u64::from(msg::DISC_OBJECT_ID), 0)).is_some_and(|t| t.held && t.owner != u32::MAX);
        (self.arena.disc_owner, held)
    }

    /// The server takes the disc and holds it at `at`, free to grab.
    pub(super) fn put_disc(&mut self, at: V3) {
        if self.scripts.silent {
            return;
        }
        // The object message carries places up to 250 m from the middle.
        let [x, y, z] = at.map(|x| (x.clamp(-250.0, 250.0) * 1000.0).round() as i32);
        let a = &mut self.arena;
        let live = a.disc_live;
        a.take_disc();
        (a.disc_live, a.parked) = (live, Some((x, y, z)));
        // Nobody has had it since: who takes it next steals from no one.
        (a.sim, a.shot, a.disc_owner, a.holder_state) = (None, None, u32::MAX, None);
        a.tracker.reset();
    }

    /// The server takes the disc where it is and throws it. It stays the last holder's shot.
    pub(super) fn throw_disc(&mut self, speed: V3, spin: V3) {
        if self.scripts.silent {
            return;
        }
        let body = self.disc_body();
        let a = &mut self.arena;
        let handle = if a.granted != u32::MAX { a.granted } else { a.disc_owner };
        let shot = a.shot.take().unwrap_or_else(|| FlownShot { tracker: a.tracker.take(), handle });
        self.put_disc(body.p);
        self.arena.shot = Some(shot);
        let v = speed.map(|x| x.clamp(-DISC_SPEED_MAX, DISC_SPEED_MAX));
        let w = spin.map(|x| x.clamp(-DISC_SPIN_MAX, DISC_SPIN_MAX));
        self.arena.parked_turn = Some((body.q, w));
        self.arena.sim = (objects::dot(v, v).sqrt() >= STILL).then_some(Body { v, w, ..body });
        self.arena.sim_at = Instant::now();
    }
}
