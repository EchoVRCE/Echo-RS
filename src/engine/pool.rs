//! Objects that scripts take from a level's pool while the match runs: a
//! mine, a pickup, an effect. The server only announces them; each player's
//! game makes its own copy and runs its scripts.
//!
//! A script asks for a number, gives values under that number, and creates
//! the object with it in the same frame; the values go out with the create.
//!
//! Every game that runs the create makes an object of its own, so the script
//! has to ask first whether it runs on the server. Where it doesn't, the map
//! file marks the step as `unasked`, and this server leaves it out.
//!
//! The server keeps each object it created until it is removed: players who
//! join later are told of it, and the walls the map file has for its template
//! stand where it was created.

use echo_script::{Act, Call, HostStep, Value};
use tracing::warn;

use super::super::steps_objects::objects::{self, Place};
use super::super::steps_objects::{is_nobody, own_if_unset, slot_in, vector};
use super::*;

/// The game's own limits for one frame.
const MOST_CREATES: usize = 16;
const MOST_PARAMS: usize = 128;
/// Past this the oldest are forgotten: no walls, and nothing for players who join later.
const MOST_KEPT: usize = 256;
/// Creates a late player is sent in one frame. His game takes 16 in one of its own, which may last longer than ours.
const CATCH_UP: usize = 2;

/// Kinds of a parameter, in the step and in the message.
const VEC4: i32 = 0;
const VEC3: i32 = 1;
const INT: i32 = 2;
const SYMBOL: i32 = 3;
const REAL: i32 = 4;
const FLAG: i32 = 5;

const CREATE: &[&str] =
    &["createnodeid", "gamespace", "id", "owner", "orient", "orient.x", "orient.y", "orient.z", "pos", "pos.x", "pos.y", "pos.z", "unasked"];
const PARAM: &[&str] = &[
    "id",
    "key",
    "type",
    "flagparam",
    "intparam",
    "symbolparam",
    "realparam",
    "vec3param",
    "vec3param.x",
    "vec3param.y",
    "vec3param.z",
    "vec4param.x",
    "vec4param.y",
    "vec4param.z",
    "vec4param.w",
    // Which level's pool. All levels of a map draw from one row of numbers here, so the number is enough.
    "gamespace",
];

struct Created {
    /// Counts up from 0 in a match.
    number: u64,
    id: u64,
    template: u64,
    message: Vec<u8>,
}

/// A player whose game has loaded the level. He knows of every object before `next`.
struct Told {
    addr: SocketAddr,
    entrant: Uuid,
    next: u64,
}

#[derive(Default)]
pub struct State {
    last_number: i32,
    created: usize,
    /// By the number of the object they are for.
    waiting: Vec<(i32, [u8; 32])>,
    /// The objects there are now, oldest first.
    kept: Vec<Created>,
    next: u64,
    told: Vec<Told>,
    told_unasked: bool,
    told_owner: bool,
    told_full: bool,
    told_no_room: bool,
}

impl State {
    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    pub fn holds(&self, object: u64) -> bool {
        self.kept.iter().any(|o| o.id == object)
    }

    pub fn new_frame(&mut self) {
        self.created = 0;
        self.waiting.clear();
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::ask("R15NetPooledActorGenerateIdExpression", "output", &["gamespace"], |s, _| {
            let pool = &mut s.scripts.state.physics.pool;
            let number = pool.last_number;
            pool.last_number = if number == i32::MAX { 0 } else { number + 1 };
            Value::Int(number)
        }),
        HostStep::ask("R15NetPooledActorGamespaceExpression", "output", &["nodeid"], |s, c| {
            let there = s.scripts.state.objects.row(c.symbol(0)).is_some();
            Value::Symbol(if there { s.info.level } else { Event::NOBODY })
        }),
        HostStep::act("R15NetPooledActorCustomParamNode", PARAM, |s, c| {
            let pool = &mut s.scripts.state.physics.pool;
            match param(c) {
                Some(param) if c.int(0) >= 0 && pool.waiting.len() < MOST_PARAMS => pool.waiting.push((c.int(0), param)),
                _ => return Act::Dropped,
            }
            Act::Done
        }),
        HostStep::act("R15NetPooledActorCreateNode", CREATE, create).price(8),
        // It goes through all that were created, and all their walls.
        HostStep::act("R15NetPooledActorDestroyNode", &["actorname", "componentname"], destroy).price(32),
        HostStep::act("FreePooledActorNode", &["scriptactor"], free).price(32),
    ]
}

fn create(s: &mut Session, c: &Call) -> Act {
    let script = format_args!("{:016x}", c.actor);
    let level = if is_nobody(c.symbol(1)) { s.info.level } else { c.symbol(1) };
    let pool = &mut s.scripts.state.physics.pool;
    if c.flag(12) {
        if !std::mem::replace(&mut pool.told_unasked, true) {
            warn!(object = script, "a script creates an object without asking whether it runs on the server: left out, or players would see it several times");
        }
        return Act::Done;
    }
    if !is_nobody(c.symbol(3)) && !std::mem::replace(&mut pool.told_owner, true) {
        warn!(object = script, "a script gave a created object an owner; this server doesn't pass owners on yet");
    }
    if pool.created == MOST_CREATES {
        return Act::Dropped;
    }
    pool.created += 1;
    // A run for comparison tells nobody.
    if s.scripts.silent {
        return Act::Done;
    }

    let place = Place { at: vector(c, 8), turn: objects::from_angles(vector(c, 4)), size: [1.0; 3] };
    let (template, id) = (c.symbol(0), rand::random());
    let mut message = Vec::with_capacity(64 + 32 * 4);
    message.extend(place.turn.into_iter().chain(place.at).chain([1.0]).flat_map(f32::to_le_bytes));
    for name in [template, level, id, u64::MAX] {
        message.extend(name.to_le_bytes());
    }
    for (_, param) in pool.waiting.iter().filter(|(number, _)| *number == c.int(2)) {
        message.extend(param);
    }

    if pool.kept.len() == MOST_KEPT {
        if !std::mem::replace(&mut pool.told_full, true) {
            warn!(object = script, most = MOST_KEPT, "scripts have created more objects than the server keeps: the oldest have no walls now, and players who join later aren't told of them");
        }
        let oldest = pool.kept.remove(0).id;
        s.take_walls_of(&[oldest]);
    }
    if !s.put_walls_of(template, id, &place) {
        if !std::mem::replace(&mut s.scripts.state.physics.pool.told_no_room, true) {
            warn!(object = script, template = format_args!("{template:016x}"), "a script creates more walls than a match can have at once: such objects aren't created until others are gone (said once)");
        }
        return Act::Done;
    }
    meet_players(s);
    let pool = &mut s.scripts.state.physics.pool;
    let number = pool.next;
    pool.next += 1;
    // The others are still being told of older ones; this one comes to them in its turn.
    for player in pool.told.iter_mut().filter(|t| t.next == number) {
        player.next = pool.next;
        if let Some(p) = s.peers.get_mut(&player.addr) {
            p.t.queue_reliable(ACTOR_CREATE, &message);
        }
    }
    pool.kept.push(Created { number, id, template, message });
    Act::Done
}

/// Scripts never learn the id of what they created. Naming the template removes every object made from it.
fn destroy(s: &mut Session, c: &Call) -> Act {
    let object = own_if_unset(c, 0);
    // A template's own script means the copy it runs in, and only the players' games have those.
    if object != c.actor && remove(s, |o| o.template == object) || remove(s, |o| o.id == object) {
        return Act::Done;
    }
    // One that a player's game created. A map's own object is in no pool.
    if slot_in(object).is_none() && !s.scripts.state.objects.knows(object) && !s.scripts.silent {
        let body = [s.info.level.to_le_bytes(), object.to_le_bytes()].concat();
        for to in s.peer_addrs() {
            s.reliable_to(to, ACTOR_DESTROY, &body);
        }
    }
    Act::Done
}

/// The server's own copy goes. As in the game nobody is told: each player's game frees his copy by the same step.
fn free(s: &mut Session, c: &Call) -> Act {
    let object = own_if_unset(c, 0);
    let kept = &mut s.scripts.state.physics.pool.kept;
    if let Some(k) = kept.iter().position(|o| o.id == object) {
        kept.remove(k);
        s.take_walls_of(&[object]);
    }
    Act::Done
}

/// Takes the objects away for everyone who knows of them. False: there was none.
fn remove(s: &mut Session, gone: impl Fn(&Created) -> bool) -> bool {
    let pool = &mut s.scripts.state.physics.pool;
    let removed: Vec<Created> = pool.kept.extract_if(.., |o| gone(o)).collect();
    for object in &removed {
        for player in pool.told.iter().filter(|t| t.next > object.number) {
            if let Some(p) = s.peers.get_mut(&player.addr) {
                p.t.queue_reliable(ACTOR_DESTROY, &object.message[40..56]);
            }
        }
    }
    let ids: Vec<u64> = removed.iter().map(|o| o.id).collect();
    if !ids.is_empty() {
        s.take_walls_of(&ids);
    }
    !ids.is_empty()
}

/// Brings `told` up to date with who is in the match.
fn meet_players(s: &mut Session) {
    let pool = &mut s.scripts.state.physics.pool;
    let peers = &s.peers;
    let ready = |p: &Peer| p.stage == Stage::Joined && p.rep_ready;
    pool.told.retain(|t| peers.get(&t.addr).is_some_and(|p| ready(p) && p.entrant_id == t.entrant));
    let first = pool.kept.first().map_or(pool.next, |o| o.number);
    for (addr, p) in peers.iter().filter(|(_, p)| ready(p)) {
        if !pool.told.iter().any(|t| t.addr == *addr) {
            pool.told.push(Told { addr: *addr, entrant: p.entrant_id, next: first });
        }
    }
}

/// Tells players who came later of the objects there are, a few in each frame.
pub fn catch_up(s: &mut Session) {
    if s.scripts.state.physics.pool.kept.is_empty() {
        return;
    }
    meet_players(s);
    let pool = &mut s.scripts.state.physics.pool;
    for player in pool.told.iter_mut().filter(|t| t.next < pool.next) {
        let Some(p) = s.peers.get_mut(&player.addr) else { continue };
        let from = pool.kept.partition_point(|o| o.number < player.next);
        for object in pool.kept[from..].iter().take(CATCH_UP) {
            p.t.queue_reliable(ACTOR_CREATE, &object.message);
        }
        player.next = pool.kept.get(from + CATCH_UP).map_or(pool.next, |o| o.number);
    }
}

impl Session {
    /// A player's game says that an object is gone: a pickup he took, a mine that went off. One that the scripts here
    /// created then goes for everyone; false for all others. The message has only the object, and an honest one may lie
    /// far from the player (its time was up), so nothing but their number tells a player who removes them out of malice.
    pub(in crate::engine::session) fn created_object_is_gone(&mut self, from: SocketAddr, d: &[u8]) -> bool {
        let Ok(names) = <[u8; 16]>::try_from(d) else { return false };
        let id = (u128::from_le_bytes(names) >> 64) as u64;
        // The other games say the same of an object that went by itself: that costs a player nothing.
        if !self.scripts.state.physics.pool.kept.iter().any(|o| o.id == id) {
            return false;
        }
        let now = self.scripts.now();
        let heard = self.peers.get_mut(&from).is_some_and(|p| p.stage == Stage::Joined && p.said.takes(ACTOR_DESTROY, now));
        heard && remove(self, |o| o.id == id)
    }
}

/// Its key at 0, the value at 8 and what kind it is at 24.
fn param(c: &Call) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    let mut put = |at: usize, bytes: &[u8]| out[at..at + bytes.len()].copy_from_slice(bytes);
    let mut kind = c.int(2);
    match kind {
        VEC4 => (0..4).for_each(|k| put(8 + 4 * k, &c.real(11 + k).to_le_bytes())),
        VEC3 => vector(c, 7).iter().enumerate().for_each(|(k, x)| put(8 + 4 * k, &x.to_le_bytes())),
        INT => put(8, &i64::from(c.int(4)).to_le_bytes()),
        // The games drop a parameter of kind symbol on arrival. They read an integer's 8 bytes the same way.
        SYMBOL => {
            put(8, &c.symbol(5).to_le_bytes());
            kind = INT;
        }
        REAL => put(8, &c.real(6).to_le_bytes()),
        FLAG => put(8, &u32::from(c.flag(3)).to_le_bytes()),
        _ => return None,
    }
    put(0, &c.symbol(1).to_le_bytes());
    put(24, &kind.to_le_bytes());
    Some(out)
}
