//! Steps about objects and places: zones, positions, moving and switching
//! objects. (See `scripts` for how these files work.)
//!
//! What the server knows of an object is a row in one table (`objects.rs`):
//! the map file's objects, the players and the disc. Players' and the disc's
//! rows are brought up to date once a frame, before the scripts run; the
//! questions only read. The players' games move and switch their own copies
//! by the same scripts, so nothing here is sent.
//!
//! The server knows no skeletons and no parts within an object: what is asked
//! of or hung on a joint, a model or a part is asked of or hung on the whole
//! object.

use echo_script::{Act, Call, HostStep, Value, symbol};

use super::*;
use crate::engine::body::Body;
use crate::engine::{gear, props};

#[path = "objects.rs"]
pub mod objects;
#[path = "motions.rs"]
mod motions;
#[path = "zones.rs"]
mod zones;

use crate::engine::walls::doors::Frame;
use motions::Motions;
use objects::{Objects, Place, Turn, V3, off};
use zones::{Crossing, Zones};

/// In the flags of an object's transform: it comes loose when what it hangs on is switched off.
const DETACH_ON_PARENT_DISABLE: i32 = 0x10;

/// Component types that mean something on a server, by the game's names.
const TRANSFORM: u64 = 0xabfe_651c_8d26_0515;
const PHYSICS_PART: u64 = 0x5b8c_c538_e22a_d937;
/// The kind of part that a script is.
const SCRIPT_PART: u64 = 0x6aea_99ee_b2ba_b6c4;
const TRIGGER: u64 = 0x85d4_5832_e4bd_b196;
/// The plain zone's component, which the step `EnableEvent` is about.
const EVENT_VOLUME: u64 = symbol("ncaEvent");
const BUTTON: u64 = 0xf557_4a73_0bbb_0428;
const TOUCH: u64 = 0x2e40_1314_22f7_b1fc;
const VOLUME_QUERY: u64 = 0x56e2_37cf_e345_ffb5;
const CAPTURE_VOLUME: u64 = 0x5330_0ae1_bcf9_9b89;
/// `CPlatformCR` and `CR15PlatformCR`.
const PLATFORMS: [u64; 2] = [0xe282_1ac0_e8dc_978c, 0xd1b1_8a16_952c_6ec5];

/// A name every map's scripts may use for the object they sit on.
const SELF: u64 = 0xc8c3_3e48_2976_12b6;

/// `space` of the steps about places: under the parent. 1 is the level's and 2 the world's, the same here: all levels
/// of a map have one origin.
const UNDER_PARENT: i32 = 0;

/// Zone events told in one frame, at most.
const MOST_SAID: usize = 1024;

#[derive(Default)]
pub struct State {
    /// The map's table is made.
    pub on: bool,
    pub objects: Objects,
    pub(super) motions: Motions,
    zones: Zones,
    players: [Player; MAX_SLOTS],
    /// The discs and other loose objects that zones notice; none if no zone does.
    seen: Vec<Seen>,
    /// The disc's row, if the map file names its object.
    pub disc: Option<usize>,
    pub disc_touch: Touched,
    /// Counts what the disc's holder, owner and his team were.
    pub touch_version: u64,
    /// Objects that come loose when what they hang on is switched off.
    pub loose: Vec<u64>,
    /// Which levels are switched on, by name.
    levels: Vec<(u64, bool)>,
    /// For each wall of an object where the object stood when the map was loaded: from there and to there.
    wall_starts: Vec<(Frame, Frame)>,
    /// Objects whose walls were moved or switched in this frame.
    walls_changed: Vec<u16>,
    /// On their way to the scripts.
    said: Vec<Said>,
    told_of_zones: bool,
    told_of_hanging: bool,
    told_of_motions: bool,
}

/// A body that zones for discs notice.
struct Seen {
    actor: u64,
    row: usize,
    /// It is neither the main disc nor one of `more_discs`, which bring their places by themselves.
    loose: Option<crate::engine::props::loose::Place>,
    /// Where it was last looked up. None: it wasn't there.
    at: Option<V3>,
}

struct Said {
    crossing: Crossing,
    who: u64,
}

/// What every ordinary zone says, before its own event.
const ENTERED: u64 = symbol("delegate_OnEnter");
const LEFT: u64 = symbol("delegate_OnExit");
/// A motion came to its end, or turned round.
const ONE_WAY_END: u64 = symbol("delegate_OneWayEnd");
const BOUNCE_BEGIN: u64 = symbol("delegate_BounceBegin");
const BOUNCE_END: u64 = symbol("delegate_BounceEnd");
const ENABLED: u64 = symbol("delegate_onactorenabled");
const TELEPORTED: u64 = symbol("delegate_onactorteleported");
/// What a zone made for players says. Only such an event tells who it was.
const PLAYER_ENTERED: u64 = symbol("delegate_PlayerEntered");
const PLAYER_LEFT: u64 = symbol("delegate_PlayerExited");

#[derive(Clone, Copy, Default)]
struct Player {
    actor: u64,
    /// His game has sent where his body is.
    placed: bool,
    alive: bool,
    /// Moved, died or came back since his zones were last looked up.
    look: bool,
    /// Where his body went since the last frame, if objects hang on it: they follow once a frame, not with each message.
    went: Option<Place>,
}

/// Who has an object, as the touch messages say it.
#[derive(Clone, Copy, Debug)]
pub struct Touched {
    /// `slot | generation << 16`; all bits set: the server.
    pub owner: u32,
    pub held: bool,
    /// Its owner's team; 2: nobody's.
    pub team: u8,
    /// Seconds since it was last held; since the scripts began if it never was.
    pub free_for: f32,
    pub free_since: Option<Instant>,
    /// Its last owner's team, and where it was last held.
    pub last_team: u8,
    pub held_at: V3,
}

impl Default for Touched {
    fn default() -> Self {
        Touched { owner: u32::MAX, held: false, team: TEAM_SPECTATOR, free_for: 0.0, free_since: None, last_team: TEAM_SPECTATOR, held_at: [0.0; 3] }
    }
}

const PLACE_OF: &[&str] = &["actor", "component", "space"];
const SET_POSITION: &[&str] = &["actor", "space", "transform", "position", "position.x", "position.y", "position.z"];
const SET_SCALE: &[&str] = &["actor", "space", "transform", "nonuniform", "scale", "nuscale", "nuscale.x", "nuscale.y", "nuscale.z"];
const ZONE_SCALE: &[&str] = &["actor", "component", "nonuniform", "scale", "nuscale", "nuscale.x", "nuscale.y", "nuscale.z"];
const IN_VOLUME: &[&str] = &[
    "actor",
    "volume",
    "addvolumes_used",
    "addvolumes_0_value",
    "addvolumes_1_value",
    "addvolumes_2_value",
    "addvolumes_3_value",
    "addvolumes_4_value",
    "addvolumes_5_value",
    "addvolumes_6_value",
    "addvolumes_7_value",
    "addvolumes_8_value",
    "addvolumes_9_value",
    "addvolumes_padding",
];
const POINT_IN: &[&str] = &["volume", "point", "point.x", "point.y", "point.z"];
const DISTANCE: &[&str] = &[
    "actor",
    "targetactor",
    "usesquaredistance",
    "component",
    "targetcomponent",
    "sourcetype",
    "targettype",
    "sourcemodel",
    "targetmodel",
    "sourcejointorrefpoint",
    "targetjointorrefpoint",
];
const SWITCH: &[&str] = &["actor", "component", "type", "enable"];
const TELEPORT: &[&str] = &[
    "actor",
    "mode",
    "targetactor",
    "targetpos",
    "targetpos.x",
    "targetpos.y",
    "targetpos.z",
    "targetori",
    "targetori.x",
    "targetori.y",
    "targetori.z",
    "targetrot",
    "targetrot.x",
    "targetrot.y",
    "targetrot.z",
    "targetrot.w",
    "targettransform",
    "targetlocator",
];
const HANG: &[&str] = &[
    "actorname",
    "targetactorname",
    "transformoffsettype",
    "attachoffset",
    "attachoffset.x",
    "attachoffset.y",
    "attachoffset.z",
    "attachrotation",
    "attachrotation.x",
    "attachrotation.y",
    "attachrotation.z",
    "attachrotation.w",
    "componentname",
    "transformcomponentname",
    "ignorephysics",
    "parenttype",
    "jointcomponentname",
    "jointname",
    "jointoffsettype",
    "refpointcomponentname",
    "refpointname",
    "refpointoffsettype",
];
const SET_TURN: &[&str] = &[
    "actor",
    "actor.nodeid",
    "mode",
    "space",
    "transform",
    "pitch",
    "yaw",
    "roll",
    "angle",
    "axis",
    "axis.x",
    "axis.y",
    "axis.z",
    "rotation",
    "rotation.x",
    "rotation.y",
    "rotation.z",
    "rotation.w",
];
const TURN: &[&str] = &["rotation", "rotation.x", "rotation.y", "rotation.z", "rotation.w"];
const LOOK: &[&str] = &["forward", "forward.x", "forward.y", "forward.z", "up", "up.x", "up.y", "up.z"];
const STEP_TURN: &[&str] = &["in", "in.x", "in.y", "in.z", "in.w", "target", "target.x", "target.y", "target.z", "target.w", "step"];
const ANGLE_AXIS: &[&str] = &["angle", "axis", "axis.x", "axis.y", "axis.z"];
const OFFSET: &[&str] = &["actor", "actor.nodeid", "component", "offset", "offset.x", "offset.y", "offset.z"];
const TOUCHED: &[&str] = &["actor", "component"];
const LOAD_LEVEL: &[&str] = &[
    "levels.used",
    "levels.0.levelname",
    "levels.0.startdisabled",
    "levels.1.levelname",
    "levels.1.startdisabled",
    "levels.2.levelname",
    "levels.2.startdisabled",
    "levels.3.levelname",
    "levels.3.startdisabled",
    "levels.4.levelname",
    "levels.4.startdisabled",
    "levels.5.levelname",
    "levels.5.startdisabled",
    "levels.6.levelname",
    "levels.6.startdisabled",
    "levels.7.levelname",
    "levels.7.startdisabled",
    "levels.8.levelname",
    "levels.8.startdisabled",
    "levels.9.levelname",
    "levels.9.startdisabled",
    "levels.10.levelname",
    "levels.10.startdisabled",
    "levels.11.levelname",
    "levels.11.startdisabled",
    "levels.12.levelname",
    "levels.12.startdisabled",
    "levels.13.levelname",
    "levels.13.startdisabled",
    "levels.padding",
    "channel",
    "waitonload",
    "waitonactiveonly",
];

/// The rows of an answer of three or four numbers: whole, and each number by its letter.
macro_rules! numbers {
    ($step:literal, $output:literal, $inputs:expr, $answer:expr, $($k:literal $letter:literal),+) => {
        [
            HostStep::ask($step, $output, $inputs, |s, c| Value::Vector(four(&$answer(s, c)))),
            $(HostStep::ask($step, concat!($output, ".", $letter), $inputs, |s, c| Value::Real($answer(s, c)[$k]))),+
        ]
    };
    ($step:literal, $output:literal, $inputs:expr, $answer:expr) => {
        numbers!($step, $output, $inputs, $answer, 0 "x", 1 "y", 2 "z")
    };
}
pub(super) use numbers;

pub fn four(numbers: &[f32]) -> [f32; 4] {
    std::array::from_fn(|k| numbers.get(k).copied().unwrap_or(0.0))
}

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::act("TransformSetPositionNode", SET_POSITION, set_position),
        HostStep::act("TransformSetRotationNode", SET_TURN, set_rotation),
        HostStep::act("TransformSetScaleNode", SET_SCALE, set_scale),
        HostStep::act("TeleportNode", TELEPORT, teleport),
        HostStep::act("EventSetScaleNode", ZONE_SCALE, |s, c| {
            let size = if c.flag(2) { vector(c, 4) } else { [c.real(3); 3] };
            let part = c.symbol(1);
            if size.iter().all(|x| x.is_finite()) {
                s.scripts.state.objects.scale_zones(own_if_unset(c, 0), |name| is_nobody(part) || is_nobody(name) || name == part, size);
            }
            Act::Done
        }),
        HostStep::act("TransformSetParentNode", HANG, hang),
        HostStep::act("TransformDetachFromParentNode", &["actor", "actor.nodeid", "component", "ignorephysics"], let_go),
        HostStep::ask("DistanceExpression", "output", DISTANCE, distance),
        HostStep::ask("ActorInVolumeExpression", "output", IN_VOLUME, in_volumes),
        HostStep::ask("PointInVolumeExpression", "output", POINT_IN, |s, c| {
            let (state, point) = (&mut s.scripts.state.objects, vector(c, 1));
            Value::Flag(state.zones_of(c.symbol(0)).any(|z| state.zones.holds(z, point)))
        }),
        HostStep::ask("R15NetUserInVolumeExpression", "output", &["userid", "volume"], |s, c| {
            Value::Flag(s.scripts.state.objects.is_in(player_actor_in(c, 0), c.symbol(1)))
        }),
        HostStep::ask("R15NetVolumeUserInVolumeExpression", "output", &["input", "actor", "component"], |s, c| {
            Value::Flag(s.scripts.state.objects.is_in(player_actor_in(c, 0), own_if_unset(c, 1)))
        }),
        HostStep::ask("R15NetVolumeNumberOfPlayersInVolumeExpression", "output", &["actor", "component"], |s, c| {
            Value::Int(s.scripts.state.objects.who(own_if_unset(c, 0)).count_ones() as i32)
        }),
        HostStep::ask("R15NetVolumeUserIdAtIndexExpression", "output", &["actor", "component", "index"], |s, c| {
            let state = &mut s.scripts.state.objects;
            let mut who = state.who(own_if_unset(c, 0));
            for _ in 0..c.int(2).clamp(0, 32) {
                who &= who.wrapping_sub(1);
            }
            let player = state.players.get(who.trailing_zeros() as usize);
            steps_players::user_of(player.map_or(Event::NOBODY, |p| p.actor))
        }),
        HostStep::act("EnableActorNode", &["actor", "actor.nodeid", "enable"], |s, c| {
            switch_object(s, either(c, 0, 1), off::OBJECT, c.flag(2));
            Act::Done
        }),
        HostStep::act("EnableComponentNode", SWITCH, switch_part),
        HostStep::act("EnableScriptActorComponentNode", SWITCH, switch_part),
        // Scripts call the game's `EnableComponent` by this name too, and mean a zone unless they say otherwise.
        HostStep::act("EnableEventNode", SWITCH, |s, c| switch_kind(s, c, EVENT_VOLUME)),
        HostStep::act("R15NetRemoteVolumeQuerySetRadiusNode", &["actor", "component", "arg1"], |s, c| {
            let radius = c.real(2);
            if !radius.is_nan() {
                s.scripts.state.objects.set_zone_radius(own_if_unset(c, 0), c.symbol(1), radius.clamp(0.0, 10_000.0));
            }
            Act::Done
        }),
        HostStep::act("EnablePlatformNode", SWITCH, |s, c| switch_kind(s, c, PLATFORMS[0])),
        HostStep::act("R15ENABLEPLATFORMNODE", SWITCH, |s, c| switch_kind(s, c, PLATFORMS[1])),
        HostStep::act("R15ENABLEBUTTONINTERACTNODE", SWITCH, |s, c| switch_kind(s, c, BUTTON)),
        HostStep::act("R15ENABLETOUCHINTERACTNODE", SWITCH, |s, c| switch_kind(s, c, TOUCH)),
        HostStep::act("EnablePhysicsNode", SWITCH, |s, c| switch_kind(s, c, PHYSICS_PART)),
        HostStep::act("EnableCollisionNode", &["actor", "enable", "dynamics", "affectqueries", "statics", "model"], |s, c| {
            // What only concerns walls among themselves changes nothing for players, shots and loose objects.
            if c.flag(2) || c.flag(3) {
                s.scripts.state.objects.switch(own_if_unset(c, 0), off::WALLS, c.flag(1));
            }
            Act::Done
        }),
        HostStep::ask("ActorEnabledExpression", "output", &["actor"], |s, c| {
            let state = &s.scripts.state.objects;
            let object = state.row(own_if_unset(c, 0)).and_then(|r| state.objects.get(r));
            Value::Flag(object.is_none_or(|o| o.off & off::OBJECT == 0))
        }),
        HostStep::ask("ComponentEnabledExpression", "output", &["actor", "component", "type"], part_enabled),
        HostStep::ask("ComponentEnabledExpression", "output2", &["actor", "component", "type"], part_enabled),
        HostStep::ask("LevelEnabledExpression", "output", &["levelname"], |s, c| Value::Flag(s.scripts.state.objects.level_is_on(c.symbol(0)))),
        HostStep::ask("LevelVisibleExpression", "output", &["levelname"], |s, c| Value::Flag(s.scripts.state.objects.level_is_on(c.symbol(0)))),
        // Every level of the file is there from the start on a server. The game gives each of these answers twice, as a
        // flag and as a number.
        HostStep::ask("LevelLoadingExpression", "output", &["levelname"], |_, _| Value::Flag(false)),
        HostStep::ask("LevelLoadingExpression", "output2", &["levelname"], |_, _| Value::Flag(false)),
        HostStep::ask("LevelLoadedExpression", "output", &["levelname"], level_loaded),
        HostStep::ask("LevelLoadedExpression", "output2", &["levelname"], level_loaded),
        HostStep::ask("LevelEnabledExpression", "output2", &["levelname"], |s, c| Value::Flag(s.scripts.state.objects.level_is_on(c.symbol(0)))),
        HostStep::act("EnableLevelNode", &["levelname", "enable"], |s, c| {
            s.scripts.state.objects.switch_level(c.symbol(0), c.flag(1));
            Act::Done
        }),
        // There already, so there is nothing to wait for.
        HostStep::act("LoadLevelNode", LOAD_LEVEL, |s, c| {
            for k in 0..usize::try_from(c.int(0)).unwrap_or(0).min(14) {
                s.scripts.state.objects.switch_level(c.symbol(1 + 2 * k), !c.flag(2 + 2 * k));
            }
            Act::Done
        }),
        HostStep::ask("R15NetTouchInteractExpression", "held", TOUCHED, |s, c| Value::Flag(s.touched(c).held)),
        HostStep::ask("R15TouchInteractHeldExpression", "output", TOUCHED, |s, c| Value::Flag(s.touched(c).held)),
        HostStep::ask("R15NetTouchInteractExpression", "ownerid", TOUCHED, |s, c| Value::Int(s.touched(c).owner as i32)),
        HostStep::ask("R15NetTouchInteractExpression", "owneralignment", TOUCHED, |s, c| Value::Int(s.touched(c).team.into())),
        HostStep::ask("TransformExpression", "hasparent", PLACE_OF, |s, c| {
            let state = &s.scripts.state.objects;
            Value::Flag(state.row(own_if_unset(c, 0)).is_some_and(|r| state.objects.parent(r).is_some()))
        }),
        HostStep::ask("R15NetTouchInteractExpression", "lastowneralignment", TOUCHED, |s, c| Value::Int(s.touched(c).last_team.into())),
        // No hand is the server's own.
        HostStep::ask("R15NetTouchInteractExpression", "heldbylocal", TOUCHED, |_, _| Value::Flag(false)),
        HostStep::ask("R15NetTouchInteractExpression", "heldbyremote", TOUCHED, |s, c| Value::Flag(s.touched(c).held)),
        HostStep::ask("R15NetTouchInteractExpression", "timesincelastheld", TOUCHED, |s, c| Value::Real(s.touched(c).free_for)),
        // Only in each player's own game: seen there, or done with his own hands.
        HostStep::act("ShowLevelNode", &["levelname", "show", "recursive"], |_, _| Act::Done),
        // Read only in part: it chooses what a view shows and sends nothing.
        HostStep::act("EnableLevelSceneSetNode", &["behavior", "enable", "exclusive", "level", "name", "viewportmask"], |_, _| Act::Done),
        HostStep::act("R15EnableComponentGhostNode", SWITCH, |_, _| Act::Done),
        HostStep::act("SetTwoStatePositionBehaviorNode", &["actor", "behaviorname", "componentname", "elementname", "immediate", "on"], |_, _| Act::Done),
        HostStep::act("R15TouchInteractSetCantMovePlayerNode", &["actor", "arg1", "component"], |_, _| Act::Done),
        HostStep::act("R15EnableGrabNode", &["bodytype", "enable", "hand", "reason"], |_, _| Act::Done),
    ];
    rows.extend(numbers!("TransformExpression", "position", PLACE_OF, |s: &mut Session, c: &Call| s.asked_place(c).at));
    rows.extend(numbers!("TransformExpression", "forward", PLACE_OF, |s: &mut Session, c: &Call| {
        objects::turn(s.asked_place(c).turn, [0.0, 0.0, 1.0])
    }));
    rows.extend(numbers!("TransformExpression", "up", PLACE_OF, |s: &mut Session, c: &Call| {
        objects::turn(s.asked_place(c).turn, [0.0, 1.0, 0.0])
    }));
    rows.extend(numbers!("TransformExpression", "right", PLACE_OF, |s: &mut Session, c: &Call| {
        objects::turn(s.asked_place(c).turn, [1.0, 0.0, 0.0])
    }));
    rows.extend(numbers!("TransformExpression", "scale", PLACE_OF, |s: &mut Session, c: &Call| s.asked_place(c).size));
    rows.extend(numbers!("TransformExpression", "rotation", PLACE_OF, |s: &mut Session, c: &Call| s.asked_place(c).turn, 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!(
        "ForwardToEulerOrientationExpression",
        "output",
        &["forward", "forward.x", "forward.y", "forward.z"],
        |_: &mut Session, c: &Call| objects::angles_towards(vector(c, 0))
    ));
    rows.extend(numbers!("R15NetPhysicsExpression", "output", &["actor", "component"], |s: &mut Session, c: &Call| {
        s.scripts.state.objects.place(own_if_unset(c, 0)).at
    }));
    rows.extend(numbers!("RotationToEulerExpression", "euler", TURN, |_: &mut Session, c: &Call| objects::to_angles(rotation(c, 0))));
    rows.extend(numbers!(
        "BuildRotationExpression",
        "rotation",
        LOOK,
        |_: &mut Session, c: &Call| objects::looking(vector(c, 0), vector(c, 4)),
        0 "x", 1 "y", 2 "z", 3 "w"
    ));
    rows.extend(numbers!(
        "RotationFromAngleAxisExpression",
        "rotation",
        ANGLE_AXIS,
        |_: &mut Session, c: &Call| objects::about(vector(c, 1), c.real(0).to_radians()),
        0 "x", 1 "y", 2 "z", 3 "w"
    ));
    rows.extend(numbers!(
        "RotationStepToTargetExpression",
        "result",
        STEP_TURN,
        |_: &mut Session, c: &Call| objects::step_towards(rotation(c, 0), rotation(c, 5), c.real(10).to_radians()),
        0 "x", 1 "y", 2 "z", 3 "w"
    ));
    rows.extend(numbers!("Real3LocalToWorldExpression", "output", OFFSET, |s: &mut Session, c: &Call| {
        s.scripts.state.objects.place(either(c, 0, 1)).outward(vector(c, 3))
    }));
    rows.extend(numbers!("Real3WorldToLocalExpression", "output", OFFSET, |s: &mut Session, c: &Call| {
        s.scripts.state.objects.place(either(c, 0, 1)).inward(vector(c, 3))
    }));
    rows
}

/// A vector input: whole at `k`, or by its numbers right after it.
pub fn vector(c: &Call, k: usize) -> V3 {
    match c.input(k) {
        Value::Vector([x, y, z, _]) => [x, y, z],
        _ => std::array::from_fn(|i| c.real(k + 1 + i)),
    }
}

pub fn rotation(c: &Call, k: usize) -> Turn {
    objects::whole_turn(match c.input(k) {
        Value::Vector(q) => q,
        _ => std::array::from_fn(|i| c.real(k + 1 + i)),
    })
}

pub fn is_nobody(actor: u64) -> bool {
    matches!(actor, 0 | SELF | Event::NOBODY)
}

/// The object an input names; the script's own if it names none.
pub fn own_if_unset(c: &Call, k: usize) -> u64 {
    if is_nobody(c.symbol(k)) { c.actor } else { c.symbol(k) }
}

/// The object input `a` names, or else `b`, or else the script's own.
fn either(c: &Call, a: usize, b: usize) -> u64 {
    if is_nobody(c.symbol(a)) { own_if_unset(c, b) } else { c.symbol(a) }
}

/// The actor of the player whose user id or actor is input `k`.
fn player_actor_in(c: &Call, k: usize) -> u64 {
    match c.input(k) {
        Value::Int(id) => PLAYER | u64::from(id as u32),
        Value::Symbol(id) if id >> 32 == 0 => PLAYER | id,
        Value::Symbol(actor) => actor,
        _ => Event::NOBODY,
    }
}

/// The slot in an actor that is a player.
pub fn slot_in(actor: u64) -> Option<usize> {
    (actor >> 32 == PLAYER >> 32).then_some((actor & 0xffff) as usize)
}

/// A step that names a part of its object moves the object only by its own transform; the others are shown by the
/// players' games.
fn moves_all(part: u64) -> bool {
    is_nobody(part) || part == TRANSFORM
}

impl State {
    /// Is it one of the map's objects or a player?
    pub fn knows(&self, actor: u64) -> bool {
        self.row(actor).is_some()
    }

    pub fn is_switched_off(&self, actor: u64) -> bool {
        self.off(actor) & off::OBJECT != 0
    }

    /// How fast the object of a row flies, in m/s.
    pub fn speed(&self, row: Option<usize>) -> f32 {
        row.and_then(|r| self.objects.get(r)).map_or(0.0, |o| objects::dot(o.speed, o.speed).sqrt())
    }

    /// The map's main disc is switched off.
    pub fn disc_is_off(&self) -> bool {
        self.disc.and_then(|row| self.objects.get(row)).is_some_and(|o| o.off & off::OBJECT != 0)
    }

    fn off(&self, actor: u64) -> u8 {
        self.row(actor).and_then(|row| self.objects.get(row)).map_or(0, |o| o.off)
    }

    pub fn row(&self, actor: u64) -> Option<usize> {
        self.objects.row(actor, slot_in(actor))
    }

    pub fn row_or_new(&mut self, actor: u64) -> Option<usize> {
        if slot_in(actor).is_some() { self.row(actor) } else { self.objects.find_or_add(actor) }
    }

    pub fn place(&mut self, actor: u64) -> Place {
        self.object(actor).map_or_else(Place::default, |o| o.world)
    }

    /// The object, for a question about its place. One that nobody has placed yet is named in the log once.
    fn object(&mut self, actor: u64) -> Option<&objects::Object> {
        let object = self.row(actor).and_then(|r| self.objects.get_mut(r))?;
        if !object.placed {
            object.placed = true;
            warn!(object = format_args!("{actor:016x}"), "a script asks where this object is, but its map file doesn't say: it gets 0, 0, 0");
        }
        Some(object)
    }

    fn zones_of(&mut self, volume: u64) -> impl Iterator<Item = usize> + use<> {
        let (first, count) = self.row(volume).and_then(|r| self.objects.get(r)).map_or((0, 0), |o| o.zones);
        self.zones.work = self.zones.work.saturating_add(count.into());
        (usize::from(first)..).take(usize::from(count))
    }

    /// The players in an object's zones, one bit for each slot.
    fn who(&mut self, volume: u64) -> u32 {
        self.zones_of(volume).fold(0, |who, z| who | self.zones.who(z))
    }

    /// A player as he was looked up this frame, anything else where it stands now.
    pub(super) fn is_in(&mut self, actor: u64, volume: u64) -> bool {
        let Some(row) = self.row(actor) else { return false };
        if slot_in(actor).is_some() {
            return self.who(volume) >> row & 1 == 1;
        }
        let Some(at) = self.objects.get(row).map(|o| o.world.at) else { return false };
        self.zones_of(volume).any(|z| self.zones.holds(z, at))
    }

    fn player_is_at(&mut self, slot: usize, body: &Body) {
        let Some(player) = self.players.get_mut(slot) else { return };
        (player.placed, player.look) = (true, true);
        if let Some(o) = self.objects.get_mut(slot) {
            (o.speed, o.spin) = (body.v, body.w);
        }
        let place = Place { at: body.p, turn: objects::whole_turn(body.q), ..Place::default() };
        if self.objects.carries(slot) {
            player.went = Some(place);
        } else {
            self.put(slot, place, false);
        }
    }

    /// Units of work since the last call that no step's price covers.
    pub fn take_work(&mut self) -> u32 {
        std::mem::take(&mut self.objects.work).saturating_add(std::mem::take(&mut self.zones.work))
    }

    pub fn put(&mut self, row: usize, place: Place, under_parent: bool) {
        let State { objects, zones, walls_changed, .. } = self;
        objects.put(row, place, under_parent, |row, o| carry(zones, walls_changed, row, o));
    }

    /// Hangs an object on another where it is now. False: it would hang on itself, or too many on one another.
    pub(super) fn hang_on(&mut self, row: usize, parent: usize, script: usize) -> bool {
        let State { objects, zones, walls_changed, .. } = self;
        objects.hang(row, parent, None, Some(script), |row, o| carry(zones, walls_changed, row, o))
    }

    /// Gives an object's walls a size of their own, `about` a point of it.
    pub(super) fn size_walls(&mut self, actor: u64, size: f32, about: V3) {
        if let Some(row) = self.row(actor)
            && let Some(o) = self.objects.get_mut(row)
        {
            o.walls_size = Some((size, about));
            note_walls(&mut self.walls_changed, row, o);
        }
    }

    #[cfg(test)]
    pub(super) fn wall_for_tests(&mut self, actor: u64) {
        let row = self.row_or_new(actor).unwrap();
        let o = self.objects.get_mut(row).unwrap();
        o.walls = (0, 1);
        self.wall_starts = vec![o.world.frames()];
    }

    /// The server itself has moved this object.
    pub fn stand(&mut self, actor: u64, at: V3, turn: Turn) {
        let Some(row) = self.row_or_new(actor) else { return };
        let size = self.objects.get(row).map_or([1.0; 3], |o| o.world.size);
        self.put(row, Place { at, turn, size }, false);
    }

    /// Sets or takes away a reason for an object to be off, and its zones with it.
    pub fn switch(&mut self, actor: u64, reason: u8, on: bool) {
        let Some(row) = self.row_or_new(actor) else { return };
        if self.objects.switch(row, reason, on)
            && let Some(o) = self.objects.get(row)
        {
            for z in o.zones() {
                self.zones.switch_object(z, o.off & off::OBJECT == 0);
            }
            note_walls(&mut self.walls_changed, row, o);
            if reason == off::OBJECT && !on {
                self.shake_off(row);
            }
        }
    }

    fn shake_off(&mut self, parent: usize) {
        for k in 0..self.loose.len() {
            if let Some(row) = self.row(self.loose[k]).filter(|row| self.objects.parent(*row) == Some(parent)) {
                self.objects.let_go(row);
            }
        }
    }

    pub(super) fn let_go_of(&mut self, actor: u64) {
        if let Some(row) = self.row(actor) {
            self.objects.let_go(row);
        }
    }

    /// Moves an object that hangs on another to `at` there.
    pub(super) fn put_under_parent(&mut self, actor: u64, at: V3) {
        let Some(row) = self.row(actor).filter(|row| self.objects.parent(*row).is_some()) else { return };
        if let Some(local) = self.objects.get(row).map(|o| o.local) {
            self.put(row, Place { at, ..local }, true);
        }
    }

    pub(super) fn shift_zones(&mut self, actor: u64, which: impl Fn(u64) -> bool, change: impl Fn(&mut Place)) {
        if let Some(o) = self.row(actor).and_then(|row| self.objects.get(row)) {
            self.zones.shift(o.zones(), which, change, &o.world);
        }
    }

    /// Whether the line from `from` to `from + way` meets one of an object's zones.
    pub(super) fn sees(&mut self, volume: u64, from: V3, way: V3) -> bool {
        self.zones_of(volume).any(|z| self.zones.meets(z, from, way))
    }

    pub(super) fn share_of(&mut self, volume: u64, low: V3, high: V3) -> Option<f32> {
        self.zones_of(volume).find_map(|z| self.zones.share(z, low, high))
    }

    /// Switches those zones of an object whose component `which` picks by its name.
    fn switch_zones(&mut self, actor: u64, which: impl Fn(u64) -> bool, on: bool) {
        if let Some(o) = self.row(actor).and_then(|row| self.objects.get(row)) {
            self.zones.switch_parts(o.zones(), which, on);
        }
    }

    /// The radius of an object's player zone; a zone that is a box keeps its size.
    fn set_zone_radius(&mut self, actor: u64, part: u64, radius: f32) {
        if let Some(o) = self.row(actor).and_then(|row| self.objects.get(row)) {
            self.zones.set_radius(o.zones(), |name| is_nobody(part) || name == part, [PLAYER_ENTERED, PLAYER_LEFT], radius);
        }
    }

    fn scale_zones(&mut self, actor: u64, which: impl Fn(u64) -> bool, size: V3) {
        if let Some(o) = self.row(actor).and_then(|row| self.objects.get(row)) {
            self.zones.scale(o.zones(), which, size, &o.world);
        }
    }

    fn switch_level(&mut self, name: u64, on: bool) {
        if let Some(level) = self.levels.iter_mut().find(|l| l.0 == name) {
            level.1 = on;
        }
    }

    fn level_is_on(&self, name: u64) -> bool {
        self.levels.iter().any(|(level, on)| *level == name && *on)
    }

    pub fn touched(&self, c: &Call) -> Touched {
        let row = self.row(own_if_unset(c, 0));
        if row.is_some() && row == self.disc { self.disc_touch } else { Touched::default() }
    }
}

/// The zones and walls of an object that was moved go with it.
fn carry(zones: &mut Zones, walls_changed: &mut Vec<u16>, row: usize, o: &objects::Object) {
    for z in o.zones() {
        zones.put(z, &o.world);
    }
    note_walls(walls_changed, row, o);
}

fn note_walls(changed: &mut Vec<u16>, row: usize, o: &objects::Object) {
    if o.walls.1 > 0 && !changed.contains(&(row as u16)) {
        changed.push(row as u16);
    }
}

/// Before the first frame.
pub fn start(state: &mut State, map: &ServerMap) -> Result<(), String> {
    // Zones of one object stand side by side, so that its row can name them by the first and their number.
    let mut zones: Vec<&echo_server_map::Zone> = map.places.zones.iter().collect();
    zones.sort_by_key(|z| z.object.map_or(u64::MAX, |o| o.actor));
    // In the order of `MapWalls::doors`.
    let mut walls: Vec<_> = map.collision().into_iter().flat_map(|c| &c.bodies).filter_map(|b| b.object.as_ref()).collect();
    walls.sort_by_key(|b| b.object.actor);
    let entries = map.levels.iter().filter_map(|l| if let echo_server_map::Entries::Listed(list) = &l.entries { Some(list) } else { None });
    let entries: Vec<_> = entries.flatten().collect();

    let mut actors: Vec<u64> = zones.iter().filter_map(|z| z.object.map(|o| o.actor)).collect();
    actors.extend(walls.iter().map(|b| b.object.actor));
    actors.extend(map.scripts.run.iter().map(|r| r.object.actor));
    actors.extend(map.motions.iter().map(|m| m.object.actor));
    // Of two objects with one name the first counts.
    let mut starts: Vec<_> = entries.iter().map(|e| (e.name, &e.start)).chain(map.others.iter().map(|o| (o.name, &o.start))).collect();
    starts.sort_by_key(|s| s.0);
    starts.dedup_by_key(|s| s.0);
    actors.extend(starts.iter().map(|s| s.0));
    actors.retain(|a| !is_nobody(*a));
    actors.sort_unstable();
    actors.dedup();
    if let Some(taken) = actors.iter().find(|a| slot_in(**a).is_some()) {
        return Err(format!("an object is called {taken:016x}, a name this server gives to players"));
    }

    let mut objects = Objects::new(MAX_SLOTS, &actors, rand::random())?;
    for (actor, start) in &starts {
        if let (Some(row), Some(at)) = (objects.row(*actor, None), start.position) {
            let place = Place { at: at.map(|x| x as f32), turn: start.rotation.map(|x| x as f32), size: start.scale.map(|x| x as f32) };
            objects.put(row, place, false, |_, _| ());
        }
    }
    for (actor, start) in &starts {
        if let (Some(row), Some(parent)) = (objects.row(*actor, None), start.parent.and_then(|p| objects.row(p, None))) {
            objects.hang(row, parent, None, None, |_, _| ());
        }
    }
    for (actor, _) in &starts {
        if let Some(o) = objects.row(*actor, None).and_then(|row| objects.get_mut(row)) {
            (o.rest, o.start) = (o.local.at, Some(o.local));
        }
    }
    let mut table = Zones::new(zones.iter().copied(), MAX_SLOTS)?;
    for (z, zone) in zones.iter().enumerate() {
        let Some(row) = zone.object.and_then(|o| objects.row(o.actor, None)) else { continue };
        // Older files don't say where an object stands: then it is where its first zone is.
        if objects.get(row).is_some_and(|o| !o.placed) {
            objects.put(row, table.place(z), false, |_, _| ());
        }
        if let Some(o) = objects.get_mut(row) {
            table.hang(z, &o.world);
            if o.zones.1 == 0 {
                o.zones.0 = z as u16;
            }
            o.zones.1 += 1;
            // Scripts can ask whether the component is on.
            if let Some(component) = zone.component.filter(|_| !zone.on) {
                let actor = o.actor;
                objects.switch_part(actor, component, false);
            }
        }
    }
    let mut wall_starts = vec![Place::default().frames(); walls.len()];
    for ((w, body), start) in walls.iter().enumerate().zip(&mut wall_starts) {
        let Some(row) = objects.row(body.object.actor, None) else { continue };
        if !body.on {
            objects.switch(row, off::WALLS, false);
        }
        if let Some(o) = objects.get_mut(row) {
            if o.walls.1 == 0 {
                o.walls.0 = w as u16;
            }
            o.walls.1 += 1;
            *start = o.world.frames();
        }
    }

    // Older files don't name the disc's object: then it is the target "disc", or the one the arena's rules know as
    // "disc_fx", which is the disc too.
    let handle = map.target("disc").first().or(map.target("disc_fx").first());
    let by_target = || handle.and_then(|h| entries.iter().find(|e| e.handles.contains(h))).map(|e| e.name);
    let disc = map.disc_name.or_else(by_target).and_then(|name| objects.row(name, None));

    if let Some(row) = disc {
        objects.set_disc(row)?;
    }

    for motion in map.motions.iter().filter(|m| !m.on) {
        objects.switch_part(motion.object.actor, motion.part, false);
    }
    let mut motions = Motions::new(&map.motions, |actor| objects.row(actor, None));
    motions.hang(|row| objects.above(row));
    let flagged = map.scripts.values.parts(echo_server_map::Field::TransformFlags);
    let loose = flagged.filter(|(.., flags)| matches!(flags, echo_server_map::SetValue::Int(flags) if flags & DETACH_ON_PARENT_DISABLE != 0)).map(|(object, ..)| object).collect();

    let levels = map.levels.iter().map(|l| (l.level, true)).collect();
    let walls_changed = Vec::with_capacity(walls.len());
    *state = State { on: true, objects, motions, loose, zones: table, disc, levels, wall_starts, walls_changed, said: Vec::with_capacity(MOST_SAID), ..State::default() };
    Ok(())
}

/// Finds the discs that zones notice, once the match has its loose objects.
pub fn watch_discs(s: &mut Session) {
    let State { objects, zones, disc, seen, .. } = &mut s.scripts.state.objects;
    if !zones.notice_discs() {
        return;
    }
    if let Some((row, o)) = disc.and_then(|row| Some((row, objects.get(row)?))) {
        seen.push(Seen { actor: o.actor, row, loose: None, at: None });
    }
    for (actor, place, is_disc) in s.fixtures.iter().flat_map(|f| f.loose.seen_by_zones()) {
        if let Some(row) = objects.find_or_add(actor) {
            seen.push(Seen { actor, row, loose: (!is_disc).then_some(place), at: None });
        }
    }
    zones.watch_discs(seen.len());
}

/// Whether the map's file has a zone that raises this event. The server sees who is in it, so no player is asked.
pub fn a_zone_says(s: &Session, name: u64) -> bool {
    s.scripts.state.objects.zones.say(name)
}

/// Whether nobody can miss `before` in this frame if no script runs: no zone waits for somebody, nothing hangs on what
/// moves by itself, and the disc has changed hands no more than the scripts know.
pub fn settled(s: &mut Session) -> bool {
    let state = &s.scripts.state.objects;
    if !state.on {
        return true;
    }
    if !state.zones.is_empty() || state.objects.carried > 0 {
        return false;
    }
    if state.disc.is_none() {
        return true;
    }
    let (owner, held) = s.disc_touched();
    let peer = s.slot_addr.get((owner & 0xffff) as usize).copied().flatten().and_then(|a| s.peers.get(&a));
    let team = peer.map_or(TEAM_SPECTATOR, |p| p.team);
    let touch = &mut s.scripts.state.objects.disc_touch;
    if held {
        touch.free_since = Some(Instant::now());
    }
    (touch.owner, touch.held, touch.team) == (owner, held, team)
}

/// Where the players and the disc are now; whom the zones have gained and lost.
pub fn before(s: &mut Session) {
    if !s.scripts.state.objects.on {
        return;
    }
    let disc = s.scripts.state.objects.disc.map(|row| (row, s.disc_body(), s.disc_touched()));
    let mut others = more_discs::moved(s);
    if let Some(fixtures) = &s.fixtures {
        let loose = s.scripts.state.objects.seen.iter().filter_map(|b| Some((b.row, fixtures.loose.body_at(b.loose?))));
        others.extend(loose);
    }
    let owner_team = disc.and_then(|(_, _, (owner, _))| s.slot_addr.get((owner & 0xffff) as usize).copied().flatten());
    let owner_team = owner_team.and_then(|a| s.peers.get(&a)).map_or(TEAM_SPECTATOR, |p| p.team);
    let began = s.scripts.began;
    let State { objects, zones, players, seen, disc_touch, touch_version, walls_changed, said, .. } = &mut s.scripts.state.objects;
    let mut say = |crossing: Crossing, who: u64| {
        if said.len() < MOST_SAID {
            said.push(Said { crossing, who });
        }
    };

    for (slot, player) in players.iter_mut().enumerate() {
        if let Some(place) = player.went.take() {
            objects.put(slot, place, false, |row, o| carry(zones, walls_changed, row, o));
        }
    }
    let mut here = [false; MAX_SLOTS];
    for (addr, p) in s.peers.iter().filter(|(_, p)| p.stage == Stage::Joined) {
        let Some(slot) = p.slot.filter(|k| *k < MAX_SLOTS) else { continue };
        let actor = player_actor(slot, p.generation.unwrap_or(p.genidx));
        let alive = p.team != TEAM_SPECTATOR && s.gear.alive(*addr);
        let player = &mut players[slot];
        if player.actor != 0 && player.actor != actor {
            zones.look(slot, None, |crossing| say(crossing, player.actor));
            player.placed = false;
        }
        player.look |= player.actor != actor || player.alive != alive;
        (player.actor, player.alive, here[slot]) = (actor, alive, true);
        if let Some(o) = objects.get_mut(slot) {
            o.actor = actor;
        }
    }
    for (slot, player) in players.iter_mut().enumerate().filter(|(slot, p)| p.actor != 0 && !here[*slot]) {
        zones.look(slot, None, |crossing| say(crossing, player.actor));
        *player = Player::default();
        if let Some(o) = objects.get_mut(slot) {
            o.actor = Event::NOBODY;
        }
    }

    if let Some((row, body, (owner, held))) = disc {
        let free_since = if held { Some(Instant::now()) } else { disc_touch.free_since.or(began) };
        let free_for = free_since.map_or(0.0, |t| t.elapsed().as_secs_f32());
        *touch_version += u64::from((disc_touch.owner, disc_touch.held, disc_touch.team) != (owner, held, owner_team));
        *disc_touch = Touched {
            owner,
            held,
            team: owner_team,
            free_since,
            free_for: if held { 0.0 } else { free_for },
            last_team: if owner == u32::MAX { disc_touch.last_team } else { owner_team },
            held_at: if held { body.p } else { disc_touch.held_at },
        };
        if let Some(o) = objects.get_mut(row) {
            (o.speed, o.spin) = (body.v, body.w);
        }
        let place = Place { at: body.p, turn: objects::whole_turn(body.q), ..Place::default() };
        objects.put(row, place, false, |row, o| carry(zones, walls_changed, row, o));
    }
    for (row, body) in others {
        if let Some(o) = objects.get_mut(row) {
            (o.speed, o.spin) = (body.v, body.w);
        }
        let place = Place { at: body.p, turn: objects::whole_turn(body.q), ..Place::default() };
        objects.put(row, place, false, |row, o| carry(zones, walls_changed, row, o));
    }

    let all = std::mem::take(&mut zones.changed);
    if !zones.is_empty() {
        for (slot, player) in players.iter_mut().enumerate().filter(|(_, p)| p.actor != 0 && (all || p.look)) {
            let at = objects.get(slot).filter(|_| player.placed && player.alive).map(|o| o.world.at);
            zones.look(slot, at, |crossing| say(crossing, player.actor));
            player.look = false;
        }
    }
    for (i, body) in seen.iter_mut().enumerate() {
        let at = objects.get(body.row).filter(|o| o.off & off::OBJECT == 0).map(|o| o.world.at);
        if all || at != body.at {
            body.at = at;
            zones.look(MAX_SLOTS + i, at, |crossing| say(crossing, body.actor));
        }
    }
    let mut said = std::mem::take(said);
    for Said { crossing: Crossing { object, component, came_in, says }, who } in said.drain(..) {
        let tell = |s: &mut Session, name: u64, sender: u64| s.tell_scripts(Event { name, object, module: component, sender });
        if let Some(name) = says.filter(|name| matches!(*name, PLAYER_ENTERED | PLAYER_LEFT)) {
            tell(s, name, who);
            continue;
        }
        // The game gives the kind of player object here, which all players share. A mode must not work here and fail there.
        let is_player = slot_in(who).is_some();
        let sender = if is_player { Event::NOBODY } else { who };
        tell(s, if came_in { ENTERED } else { LEFT }, sender);
        if let Some(name) = says {
            s.pass_to_scripts(Event { name, object, module: component, sender });
            if is_player && !std::mem::replace(&mut s.scripts.state.objects.told_of_zones, true) {
                info!(lobby = %s.info.lobby, "a zone's event doesn't tell scripts which player it was, as in the game: ask R15NetUserInVolumeExpression for each player");
            }
        }
    }
    s.scripts.state.objects.said = said;
}

/// Moves on the objects whose motions run; `of`: only this one.
pub(super) fn move_on(s: &mut Session, of: Option<u64>) {
    let scripts = &mut s.scripts;
    let State { objects, motions, zones, walls_changed, told_of_motions, .. } = &mut scripts.state.objects;
    if motions.at_rest() {
        return;
    }
    // The map file is checked against this limit; its scripts can hang more on what moves.
    let mut moved = 0;
    // One object's motions may take turns within a frame, so the steps are gone through one after the other.
    let (mut steps, mut said) = (Vec::with_capacity(8), Vec::new());
    let is_off = |row| objects.get(row).is_none_or(|o| o.off & off::OBJECT != 0);
    motions.go(scripts.frames, frame_hz(), of, is_off, |step| steps.push(step));
    for step in steps {
        let goes = step.went.is_some() && moved <= echo_server_map::limits::MOVED_BY_MOTIONS;
        let now = objects.get(step.row).map(|o| if step.under_parent { o.local } else { o.world });
        if let Some(place) = now.map(|now| step.place(&now)).filter(|_| goes) {
            objects.put(step.row, place, step.under_parent, |row, o| {
                moved += 1;
                carry(zones, walls_changed, row, o);
            });
        }
        if step.ended {
            said.push((ONE_WAY_END, step.actor, step.part));
            said.extend(step.says.map(|own| (own, step.actor, step.part)));
            objects.switch_part(step.actor, step.part, false);
        }
        if let Some(turned) = step.turned {
            let name = if turned == motions::Turned::AtTheEnd { BOUNCE_END } else { BOUNCE_BEGIN };
            said.push((name, step.actor, step.part));
        }
    }
    if moved > echo_server_map::limits::MOVED_BY_MOTIONS && !std::mem::replace(told_of_motions, true) {
        warn!(lobby = %s.info.lobby, moved, "scripts hung too much on the objects that move: the rest of the map's motions stand still on the server (said once)");
    }
    for (name, object, module) in said {
        // A motion's own event has a name of the map's.
        s.pass_to_scripts(Event { name, object, module, sender: Event::NOBODY });
    }
}

/// The part of a frame that a match with sleeping scripts still needs.
pub fn move_and_carry(s: &mut Session, frames: u64) {
    move_on(s, None);
    if !walls_stand(s) || s.gear.map_walls.as_ref().is_some_and(|w| w.drifting()) {
        after(s, frames);
    }
}

/// Whether `after` has nothing to do.
pub fn walls_stand(s: &Session) -> bool {
    s.scripts.state.objects.walls_changed.is_empty()
}

/// The walls of the match follow the objects that moved or were switched in the last `frames` script frames.
pub fn after(s: &mut Session, frames: u64) {
    move_on(s, None);
    steps_places::hold(s);
    if let Some(walls) = &mut s.gear.map_walls {
        walls.settle();
    }
    let State { objects, wall_starts, walls_changed, .. } = &mut s.scripts.state.objects;
    if walls_changed.is_empty() {
        return;
    }
    if let Some(walls) = s.gear.map_walls.as_mut().filter(|_| !s.scripts.silent) {
        for o in walls_changed.iter().filter_map(|row| objects.get(usize::from(*row))) {
            let (out, back) = o.walls_place().frames();
            for w in (usize::from(o.walls.0)..).take(usize::from(o.walls.1)) {
                if let Some((from_start, to_start)) = wall_starts.get(w) {
                    let on = o.off & (off::OBJECT | off::WALLS) == 0;
                    walls.drift(w, on, out.after(to_start), from_start.after(&back), frame_hz() as f32 / frames as f32);
                }
            }
        }
    }
    walls_changed.clear();
}

impl Session {
    /// Copies the walls that the map file has for `template` to `place`, for the created object `id`. False: the match
    /// has no room for them.
    pub fn put_walls_of(&mut self, template: u64, id: u64, place: &Place) -> bool {
        let State { objects, wall_starts, .. } = &self.scripts.state.objects;
        let Some(walls) = self.gear.map_walls.as_mut() else { return true };
        let (first, count) = objects.row(template, None).and_then(|row| objects.get(row)).map_or((0, 0), |o| o.walls);
        if count == 0 {
            return true;
        }
        let (out, back) = place.frames();
        walls.copy(first.into()..usize::from(first) + usize::from(count), |w, door| {
            (door.actor, door.on) = (id, true);
            if let Some((from_start, to_start)) = wall_starts.get(w) {
                door.put(out.after(to_start), from_start.after(&back));
            }
        })
    }

    pub fn take_walls_of(&mut self, ids: &[u64]) {
        // The file's own come first and keep their places: `Object::walls` counts them.
        let of_file = self.scripts.state.objects.wall_starts.len();
        if let Some(walls) = self.gear.map_walls.as_mut() {
            walls.remove(of_file, |actor| ids.contains(&actor));
        }
    }

    /// A physics message from a player's game: where his body is.
    pub(in crate::engine::session) fn scripts_saw_physics(&mut self, from: SocketAddr, d: &[u8]) {
        if d.len() != 64 || d[4..8] != gear::BODY_OBJECT {
            return;
        }
        let slot = self.peers.get(&from).and_then(|p| p.slot).filter(|k| *k < MAX_SLOTS && *k == usize::from(u16_at(d, 0)));
        if let (Some(slot), Some(body)) = (slot, props::first_body(d)) {
            self.scripts.state.objects.player_is_at(slot, &body);
        }
    }

    fn asked_place(&mut self, c: &Call) -> Place {
        let object = self.scripts.state.objects.object(own_if_unset(c, 0));
        object.map_or_else(Place::default, |o| if c.int(2) == UNDER_PARENT { o.local } else { o.world })
    }

    /// Changes an object's place in the world or under its parent. Returns the new one in the world; the disc and loose
    /// objects are the caller's to move.
    pub(super) fn put_object(&mut self, actor: u64, under_parent: bool, change: impl FnOnce(&mut Place)) -> Option<Place> {
        // A player's body is moved by his own game alone.
        if slot_in(actor).is_some() {
            return None;
        }
        let state = &mut self.scripts.state.objects;
        let row = state.row_or_new(actor)?;
        let mut place = state.objects.get(row).map(|o| if under_parent { o.local } else { o.world })?;
        change(&mut place);
        if place.at.iter().chain(&place.turn).chain(&place.size).any(|x| !x.is_finite()) {
            return None;
        }
        state.put(row, place, under_parent);
        state.objects.get(row).map(|o| o.world)
    }
}

fn set_position(s: &mut Session, c: &Call) -> Act {
    if moves_all(c.symbol(2)) {
        let actor = own_if_unset(c, 0);
        if let Some(place) = s.put_object(actor, c.int(1) == UNDER_PARENT, |place| place.at = vector(c, 3)) {
            s.flying_place(actor, place.at);
        }
    }
    Act::Done
}

fn set_rotation(s: &mut Session, c: &Call) -> Act {
    if moves_all(c.symbol(4)) {
        let turn = match c.int(2) {
            0 => objects::from_angles([c.real(5), c.real(6), c.real(7)]),
            1 => objects::about(vector(c, 9), c.real(8).to_radians()),
            _ => rotation(c, 13),
        };
        let actor = either(c, 0, 1);
        if let Some(place) = s.put_object(actor, c.int(3) == UNDER_PARENT, |place| place.turn = turn) {
            s.flying_turn(actor, place.turn);
        }
    }
    Act::Done
}

fn set_scale(s: &mut Session, c: &Call) -> Act {
    if moves_all(c.symbol(2)) {
        let size = if c.flag(3) { vector(c, 5) } else { [c.real(4); 3] };
        s.put_object(own_if_unset(c, 0), c.int(1) == UNDER_PARENT, |place| place.size = size);
    }
    Act::Done
}

/// `mode` says to where. A place inside a model (0) is not in the map file: then nothing happens.
fn teleport(s: &mut Session, c: &Call) -> Act {
    let (at, turn) = match c.int(1) {
        1 if !is_nobody(c.symbol(2)) => {
            let to = s.scripts.state.objects.place(c.symbol(2));
            (to.at, to.turn)
        }
        2 | 3 => (vector(c, 3), objects::from_angles(vector(c, 7))),
        4 | 5 => (vector(c, 3), rotation(c, 11)),
        _ => return Act::Done,
    };
    let actor = own_if_unset(c, 0);
    if slot_in(actor).is_some() {
        steps_players::place(s, actor, at, turn);
        return Act::Done;
    }
    if let Some(place) = s.put_object(actor, false, |place| (place.at, place.turn) = (at, turn)) {
        s.flying_teleport(actor, place.at, place.turn);
        steps_physics::note_warp(s, actor);
        s.tell_scripts(Event::about(TELEPORTED, actor));
    }
    Act::Done
}

fn hang(s: &mut Session, c: &Call) -> Act {
    let (actor, parent) = (own_if_unset(c, 0), c.symbol(1));
    if !moves_all(c.symbol(12)) || slot_in(actor).is_some() {
        return Act::Done;
    }
    let offset = (c.int(2) == 0).then(|| Place { at: vector(c, 3), turn: rotation(c, 7), ..Place::default() });
    hang_on(s, c.script, actor, parent, offset);
    Act::Done
}

/// `offset`: its place under the parent. None: it keeps the place it has.
pub(super) fn hang_on(s: &mut Session, script: usize, actor: u64, parent: u64, offset: Option<Place>) {
    if slot_in(actor).is_some() {
        return;
    }
    let state = &mut s.scripts.state.objects;
    let (Some(row), Some(parent)) = (state.row_or_new(actor), state.row_or_new(parent)) else { return };
    let State { objects, zones, walls_changed, told_of_hanging, .. } = state;
    let hangs = objects.hang(row, parent, offset, Some(script), |row, o| carry(zones, walls_changed, row, o));
    if !hangs && !std::mem::replace(told_of_hanging, true) {
        warn!(script, object = format_args!("{actor:016x}"), "an object isn't hung on another: it would hang on itself, or too many would hang on one another or on the players and the disc (said once)");
    }
}

fn let_go(s: &mut Session, c: &Call) -> Act {
    let state = &mut s.scripts.state.objects;
    if moves_all(c.symbol(2))
        && let Some(row) = state.row(either(c, 0, 1))
    {
        state.objects.let_go(row);
    }
    Act::Done
}

fn distance(s: &mut Session, c: &Call) -> Value {
    let state = &mut s.scripts.state.objects;
    let away = objects::sub(state.place(own_if_unset(c, 0)).at, state.place(own_if_unset(c, 1)).at);
    let square = objects::dot(away, away);
    Value::Real(if c.flag(2) { square } else { square.sqrt() })
}

fn in_volumes(s: &mut Session, c: &Call) -> Value {
    let state = &mut s.scripts.state.objects;
    let actor = own_if_unset(c, 0);
    let more = usize::try_from(c.int(2)).unwrap_or(0).min(10);
    Value::Flag(state.is_in(actor, c.symbol(1)) || (3..3 + more).any(|k| state.is_in(actor, c.symbol(k))))
}

fn part_enabled(s: &mut Session, c: &Call) -> Value {
    let part = if is_nobody(c.symbol(1)) { c.symbol(2) } else { c.symbol(1) };
    Value::Flag(s.scripts.state.objects.objects.part_is_on(own_if_unset(c, 0), part))
}

fn level_loaded(s: &mut Session, c: &Call) -> Value {
    Value::Flag(s.scripts.state.objects.levels.iter().any(|l| l.0 == c.symbol(0)))
}

/// Switches a part of an object: by its type, what of the object it is on a server. No part and no type: all of them.
fn switch_part(s: &mut Session, c: &Call) -> Act {
    switch_parts(s, own_if_unset(c, 0), c.symbol(1), c.symbol(2), c.flag(3));
    Act::Done
}

/// For the steps that are named after one kind of part, which they mean if the script gives no type.
fn switch_kind(s: &mut Session, c: &Call, kind: u64) -> Act {
    let ty = if is_nobody(c.symbol(2)) { kind } else { c.symbol(2) };
    switch_parts(s, own_if_unset(c, 0), c.symbol(1), ty, c.flag(3));
    Act::Done
}

pub(super) fn switch_parts(s: &mut Session, actor: u64, part: u64, ty: u64, on: bool) {
    if is_nobody(ty) || PLATFORMS.contains(&ty) {
        switch_motions(s, actor, Some(part).filter(|p| !is_nobody(*p)), on);
    }
    match if is_nobody(ty) { part } else { ty } {
        PHYSICS_PART => switch_object(s, actor, off::WALLS | off::PHYSICS, on),
        TRIGGER | EVENT_VOLUME | VOLUME_QUERY | CAPTURE_VOLUME => {
            // Older files don't name a zone's component.
            let any = is_nobody(ty) || is_nobody(part);
            s.scripts.state.objects.switch_zones(actor, |name| any || is_nobody(name) || name == part, on);
        }
        none if is_nobody(none) => {
            switch_object(s, actor, off::WALLS | off::PHYSICS, on);
            s.scripts.state.objects.switch_zones(actor, |_| true, on);
        }
        name if is_nobody(ty) => s.scripts.state.objects.switch_zones(actor, |zone| zone == name, on),
        _ => {}
    }
    // The name of one script says nothing about the object's others.
    let ty = if ty == SCRIPT_PART && !is_nobody(part) { u64::MAX } else { ty };
    for name in [part, ty].into_iter().filter(|p| !is_nobody(*p)) {
        s.scripts.state.objects.objects.switch_part(actor, name, on);
    }
}

/// Turns something of an object on or off. One that flies stands still while its physics are off, and isn't there while it is off.
pub(super) fn switch_object(s: &mut Session, actor: u64, reason: u8, on: bool) {
    let before = s.scripts.state.objects.off(actor);
    s.scripts.state.objects.switch(actor, reason, on);
    let after = s.scripts.state.objects.off(actor);
    if (before ^ after) & off::OBJECT != 0 {
        s.flying_switch(actor, on);
        if on {
            s.tell_scripts(Event::about(ENABLED, actor));
        }
    }
    let holds = off::PHYSICS | off::INTEGRATION | off::FIXED | if s.is_disc(actor) { off::OBJECT } else { 0 };
    if (before & holds == 0) != (after & holds == 0) {
        s.flying_freeze(actor, after & holds != 0);
    }
}

pub(super) fn switch_motions(s: &mut Session, actor: u64, part: Option<u64>, on: bool) {
    let parts: Vec<u64> = s.scripts.state.objects.motions.of(actor, part).collect();
    if parts.is_empty() {
        return;
    }
    // What the object did until now comes first: after a late frame one motion may end and the next begin at once.
    move_on(s, Some(actor));
    let frame = s.scripts.frames;
    let State { objects, motions, .. } = &mut s.scripts.state.objects;
    for part in parts {
        motions.switch(actor, part, on, frame);
        objects.switch_part(actor, part, on);
    }
}

#[cfg(test)]
pub mod tests {
    use echo_script::{Program, Row};

    use super::super::steps_players::tests::{actor, match_with};
    use super::*;
    use crate::engine::walls::doors::{MapWalls, for_shots};

    const DISC: &str = "8744db71705ccae8";
    const BLUE_PLATE: &str = "6b2220308f79dc0f";
    const ORANGE_PLATE: &str = "47dae415ce633cd5";
    const DOOR: &str = "a726c4993cb3c6ef";
    const IN: u64 = 0xe1;
    const OUT: u64 = 0xe2;
    /// The name of the plates' zones on their objects.
    const PART: u64 = 0xe3;

    /// A made-up map: two plates (balls of 2 m, at 0 and at 10 m along x, the second 1 m above its object), a door that
    /// is open and the disc.
    fn map() -> ServerMap {
        let file = include_str!("../../crates/echo-server-map/cases/good/door.server.json");
        let (head, rest) = file.split_once(r#""places":"#).unwrap();
        let (_, tail) = rest.split_once(r#","collision":"#).unwrap();
        let plate = |name: &str, x: i32| {
            format!(
                r#"{{"id":"{name}","positions":[{{"sphere":{{"centre":[{x},0,0],"radius":2}}}}],"target":"{name}","component":"{PART:016x}","says":{{"enter":"{IN:016x}","leave":"{OUT:016x}"}}}}"#
            )
        };
        let head = head.replace(r#""rules":"main/0""#, r#""rules":"main/0","disc":"main/1","blue":"main/2","orange":"main/3""#);
        let head = head.replace(r#""handles":["001b"]"#, r#""handles":["001b"],"position":[0,0,-5]"#);
        let head = head.replace(r#""handles":["001e"]"#, r#""handles":["001e"],"position":[10,-1,0]"#);
        let file = format!(r#"{head}"places":{{"zones":[{},{}]}},"collision":{tail}"#, plate("orange", 10), plate("blue", 0));
        let have = ["ids/1", "vars/1", "events/1", "places/1", "collision/1"].map(|c| echo_server_map::Capability::parse(c).unwrap());
        let host = echo_server_map::Host { have: &have, stock: &[], allowed: &[] };
        echo_server_map::load(file.as_bytes(), &host).unwrap_or_else(|p| panic!("{p:?}")).map
    }

    /// A match on that map with a player in each of these slots.
    pub fn yard(players: &[(usize, u8)]) -> Session {
        let mut s = match_with(players);
        s.scripts.on = true;
        start(&mut s.scripts.state.objects, &map()).unwrap();
        before(&mut s);
        s
    }

    fn after(s: &mut Session) {
        super::after(s, 1);
    }

    /// Gives a match `count` objects with a wall of 2 m across x each, which go from x = 5 to 9 m and back at 2 m/s.
    pub fn put_moving_walls(s: &mut Session, count: u16, spin: [f64; 3]) {
        const START: Place = Place { at: [5.0, 0.0, 0.0], turn: objects::NO_TURN, size: [1.0; 3] };
        let objects = || (0..u64::from(count)).map(|i| echo_server_map::MapObject { actor: 0xb000 + i, level: 0, handle: None });
        let bodies = objects().map(|object| echo_server_map::Body {
            vertices: vec![[500, -100, -100], [500, 100, -100], [500, 100, 100], [500, -100, 100]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            objects_pass: false,
            object: Some(echo_server_map::BodyObject { target: "wall".into(), object, on: true }),
        });
        let walls = echo_server_map::Collision { bodies: bodies.collect(), triangles: 2 * usize::from(count), grid_entries: 0 };
        s.gear.map_walls = Some(Box::new(MapWalls::new(&walls)));
        let state = &mut s.scripts.state.objects;
        for (w, object) in (0..).zip(objects()) {
            let row = state.objects.find_or_add(object.actor).unwrap();
            state.objects.get_mut(row).unwrap().walls = (w, 1);
            state.objects.put(row, START, false, |_, _| ());
        }
        state.wall_starts = vec![START.frames(); count.into()];
        let motions: Vec<_> = objects().map(|object| echo_server_map::Motion {
            target: "wall".into(),
            object,
            part: 1,
            from: [5.0, 0.0, 0.0],
            to: [9.0, 0.0, 0.0],
            speed_mps: 2.0,
            repeat: echo_server_map::Repeat::BackAndForth,
            wait_ms: 0,
            spin,
            on: true,
            ..Default::default()
        }).collect();
        state.motions = Motions::new(&motions, |actor| state.objects.row(actor, None));
    }

    fn walk(s: &mut Session, slot: usize, x: f32) {
        let body = Body { p: [x, 0.0, 0.0], v: [1.0, 0.0, 0.0], q: objects::NO_TURN, w: [0.0; 3] };
        s.scripts.state.objects.player_is_at(slot, &body);
    }

    /// Runs a made-up script of one step on the door; `v` is what its variable holds afterwards.
    fn play(s: &mut Session, needs: &str, vars: &str, step: &str, values: &str) -> Value {
        play_steps(s, &format!(r#""{needs}""#), vars, &format!(r#"{{"id":"1",{step},"next":[]}}"#), values)
    }

    fn play_steps(s: &mut Session, needs: &str, vars: &str, steps: &str, values: &str) -> Value {
        let program = format!(
            r#"{{"program":1,"name":"t","threads":4,"vars":[{vars}],"starts":[{{"on":"start","step":0}}],"functions":[],"steps":[{steps}],"values":[{values}],"needs":[{needs}]}}"#
        );
        let program = Program::<Session>::load(&program, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}\n{program}"));
        assert_eq!(program.missing_steps(), &[] as &[String]);
        let door = u64::from_str_radix(DOOR, 16).unwrap();
        let mut map = Map::new(vec![Row::new(Arc::new(program), door, 8)], 1, Limits::default()).unwrap();
        assert_eq!((map.frame(8_000, s), map.fault(0)), (None, None));
        if vars.is_empty() { Value::None } else { map.variable(0, "v") }
    }

    /// Inputs in short: `actor s 47da.., enable b true, point v [1;2;3]`.
    fn inputs(short: &str) -> String {
        let one = |input: &str| {
            let words: Vec<&str> = input.split_whitespace().collect();
            let value = if words[1] == "s" { format!(r#""{}""#, words[2]) } else { words[2].replace(';', ",") };
            format!(r#""{}":{{"{}":{value}}}"#, words[0], words[1])
        };
        let list: Vec<String> = short.split(',').filter(|i| !i.trim().is_empty()).map(one).collect();
        format!("{{{}}}", list.join(","))
    }

    fn run(s: &mut Session, step: &str, short: &str) {
        play(s, step, "", &format!(r#""do":"{step}","in":{}"#, inputs(short)), "");
    }

    fn ask(s: &mut Session, ty: &str, step: &str, output: &str, short: &str) -> Value {
        let var = format!(r#"{{"name":"v","type":"{ty}","hash":"0000000000000001"}}"#);
        let value = format!(r#"["ask","{step}","{output}",{}]"#, inputs(short));
        play(s, step, &var, r#""do":"SetVariable","var":0,"in":{"value":{"x":0}}"#, &value)
    }

    fn close(value: Value, wanted: &[f32]) {
        let got = match value {
            Value::Real(x) => vec![x],
            Value::Vector(v) => v.to_vec(),
            other => panic!("{other:?}"),
        };
        assert!(got.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1e-3), "{got:?}, not {wanted:?}");
    }

    /// The plates' own events since the last look. Before each comes the one that every zone sends.
    fn heard(s: &mut Session) -> Vec<u64> {
        let events: Vec<_> = s.scripts.heard.drain(..).filter(|e| e.name != ENABLED).collect();
        let of_plates = |object: u64| [BLUE_PLATE, ORANGE_PLATE].contains(&format!("{object:016x}").as_str());
        let like_the_game = |e: &Event| of_plates(e.object) && (e.module, e.sender) == (PART, Event::NOBODY);
        assert!(events.iter().all(like_the_game), "whose zone it is and which part of it, not who came");
        let (all, own): (Vec<_>, Vec<_>) = events.chunks_exact(2).map(|pair| (pair[0].name, pair[1].name)).unzip();
        assert_eq!(all, own.iter().map(|name| if *name == IN { ENTERED } else { LEFT }).collect::<Vec<_>>());
        own
    }

    /// Checkpoints, capture zones and doors for two: how many stand on a plate, who, and each coming and going told once.
    #[test]
    fn who_is_in_a_zone() {
        let s = &mut yard(&[(0, TEAM_BLUE), (3, TEAM_ORANGE), (5, TEAM_BLUE)]);
        let count = |s: &mut Session, plate: &str| ask(s, "int", "R15NetVolumeNumberOfPlayersInVolumeExpression", "output", &format!("actor s {plate}"));
        assert_eq!(count(s, BLUE_PLATE), Value::Int(0), "nobody has sent a body yet");
        for (slot, x) in [(0, 1.0), (3, 0.0), (5, 10.0)] {
            walk(s, slot, x);
        }
        before(s);
        assert_eq!(heard(s), [IN; 3]);
        assert_eq!((count(s, BLUE_PLATE), count(s, ORANGE_PLATE)), (Value::Int(2), Value::Int(1)));
        let who = |s: &mut Session, k: i32| ask(s, "symbol", "R15NetVolumeUserIdAtIndexExpression", "output", &format!("actor s {BLUE_PLATE}, index i {k}"));
        assert_eq!([0, 1, 2].map(|k| who(s, k)), [Value::Symbol(0), Value::Symbol(3), steps_players::user_of(Event::NOBODY)]);
        let flag = |s: &mut Session, step: &str, short: String| ask(s, "bool", step, "output", &short);
        assert_eq!(flag(s, "R15NetUserInVolumeExpression", format!("userid s 0000000000000003, volume s {BLUE_PLATE}")), Value::Flag(true));
        assert_eq!(flag(s, "R15NetVolumeUserInVolumeExpression", format!("input s 0000000000000003, actor s {ORANGE_PLATE}")), Value::Flag(false));
        let either = format!("actor s {:016x}, volume s {ORANGE_PLATE}, addvolumes_used i 1, addvolumes_0_value s {BLUE_PLATE}", actor(3));
        assert_eq!(flag(s, "ActorInVolumeExpression", either), Value::Flag(true));
        assert_eq!(flag(s, "PointInVolumeExpression", format!("volume s {ORANGE_PLATE}, point v [9;0;0]")), Value::Flag(true));

        before(s);
        assert!(heard(s).is_empty(), "standing still says nothing");
        walk(s, 0, 5.0);
        let gone = s.slot_addr[3].take().unwrap();
        s.peers.remove(&gone);
        before(s);
        assert_eq!(heard(s), [OUT; 2], "one walked out, one left the game");
        assert_eq!(count(s, BLUE_PLATE), Value::Int(0));
    }

    #[test]
    fn who_and_what_is_in_a_zone() {
        const BOX: u64 = 0xb000;
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        let is_in = |s: &mut Session, who: u64| ask(s, "bool", "ActorInEventExpression", "output", &format!("actor s {who:016x}, eventactor s {BLUE_PLATE}"));
        for (x, inside) in [(0.0, true), (9.0, false), (0.0, true)] {
            walk(s, 0, x);
            s.put_object(BOX, false, |p| p.at = [x, 0.0, 0.0]);
            before(s);
            assert_eq!([actor(0), BOX].map(|who| is_in(s, who)), [Value::Flag(inside); 2], "{x}");
        }
    }

    #[test]
    fn a_zone_grows_and_the_time_without_a_hand_begins_again() {
        let s = &mut yard(&[]);
        let inside = |s: &mut Session| ask(s, "bool", "PointInVolumeExpression", "output", &format!("volume s {BLUE_PLATE}, point v [3;0;0]"));
        for (size, is_in) in [("1.0", false), ("2.0", true), ("0.5", false)] {
            run(s, "EventSetScaleNode", &format!("actor s {BLUE_PLATE}, scale r {size}"));
            assert_eq!(inside(s), Value::Flag(is_in), "{size}");
        }

        let free = |s: &mut Session| ask(s, "real", "R15TouchInteractTimeSinceLastHeldExpression", "output", &format!("actor s {DISC}")).real();
        s.scripts.state.objects.disc_touch.free_since = Instant::now().checked_sub(Duration::from_secs(9));
        before(s);
        assert!(free(s) >= 9.0);
        run(s, "R15NetResetTimeSinceHeldNode", &format!("actorname s {DISC}"));
        before(s);
        assert!(free(s) < 5.0);
        let held = |s: &mut Session| ask(s, "bool", "R15TouchInteractHeldExpression", "output", &format!("actor s {DISC}"));
        assert_eq!(held(s), Value::Flag(false));
        s.scripts.state.objects.disc_touch.held = true;
        assert_eq!(held(s), Value::Flag(true));
    }

    /// `EnableEvent` without a type or a name means the object's zone.
    #[test]
    fn enable_event_switches_a_zone() {
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        walk(s, 0, 0.0);
        before(s);
        assert_eq!(heard(s), [IN]);
        run(s, "EnableEventNode", &format!("actor s {BLUE_PLATE}, enable b false"));
        before(s);
        assert_eq!(heard(s), [OUT]);
        run(s, "EnableEventNode", &format!("actor s {BLUE_PLATE}, enable b true"));
        before(s);
        assert_eq!(heard(s), [IN]);
    }

    /// A name that stands for an object means another one after the step, for the steps behind it too.
    #[test]
    fn a_name_stands_for_another_object() {
        let s = &mut yard(&[]);
        let [blue, orange] = [BLUE_PLATE, ORANGE_PLATE].map(|plate| u64::from_str_radix(plate, 16).unwrap());
        let steps = |alias: &str| {
            let set = inputs(&format!("actor s {alias}, aliasedactor s {ORANGE_PLATE}"));
            let off = inputs(&format!("actor s {alias}, enable b false"));
            format!(r#"{{"id":"1","do":"ActorAliasSetActorNode","in":{set},"next":[1]}},{{"id":"2","do":"EnableActorNode","in":{off},"next":[]}}"#)
        };
        let needs = r#""ActorAliasSetActorNode","EnableActorNode""#;
        s.scripts.state.aliases = vec![(0xa11a5, Event::NOBODY)];
        play_steps(s, needs, "", &steps("00000000000a11a5"), "");
        let is_off = |s: &Session, object| s.scripts.state.objects.is_switched_off(object);
        assert!(is_off(s, orange));
        run(s, "EnableActorNode", &format!("actor s {ORANGE_PLATE}, enable b true"));
        play_steps(s, needs, "", &steps(BLUE_PLATE), "");
        assert!(is_off(s, blue) && !is_off(s, orange), "an object of its own is no such name");
    }

    #[test]
    fn a_body_is_warped_until_the_next_frame() {
        let s = &mut yard(&[]);
        let warped = |s: &mut Session| ask(s, "bool", "PhysicsExpression", "warped", &format!("actor s {BLUE_PLATE}"));
        assert_eq!(warped(s), Value::Flag(false));
        run(s, "PhysicsWarpInPlaceNode", &format!("actor s {BLUE_PLATE}"));
        assert_eq!(warped(s), Value::Flag(true));
        s.scripts.frames += 1;
        assert_eq!(warped(s), Value::Flag(false));
    }

    /// The server forgets its copy, and players aren't told.
    #[test]
    fn a_pooled_object_is_freed_without_a_word() {
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        let player = s.slot_addr[0].unwrap();
        s.peers.get_mut(&player).unwrap().rep_ready = true;
        run(s, "R15NetPooledActorCreateNode", &format!("createnodeid s {BLUE_PLATE}, id i 0, pos v [1;2;3]"));
        let sent = |s: &Session, ty: u64| s.peers[&player].t.queued_reliable.iter().filter(|m| m.0 == ty).map(|m| m.1.to_vec()).collect::<Vec<_>>();
        let object = u64::from_le_bytes(sent(s, ACTOR_CREATE)[0][48..56].try_into().unwrap());
        assert!(steps_physics::is_pooled(s, object));
        run(s, "FreePooledActorNode", &format!("scriptactor s {object:016x}"));
        assert!(!steps_physics::is_pooled(s, object) && sent(s, ACTOR_DESTROY).is_empty());
    }

    /// An object, or its zone alone, switched off and on.
    #[test]
    fn objects_and_their_parts_switch() {
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        walk(s, 0, 0.0);
        before(s);
        assert_eq!(heard(s), [IN]);
        let plate = format!("actor s {BLUE_PLATE}");
        let trigger = format!("{plate}, type s {TRIGGER:016x}");
        let flag = |s: &mut Session, step: &str, short: &str| ask(s, "bool", step, "output", short);
        let player_in = format!("actor s {:016x}, volume s {BLUE_PLATE}", actor(0));
        run(s, "EnableActorNode", &format!("{plate}, enable b false"));
        before(s);
        assert_eq!(flag(s, "ActorEnabledExpression", &plate), Value::Flag(false));
        assert_eq!((flag(s, "ActorInVolumeExpression", &player_in), heard(s)), (Value::Flag(false), vec![OUT]));
        run(s, "EnableComponentNode", &format!("{trigger}, enable b false"));
        run(s, "EnableActorNode", &format!("{plate}, enable b true"));
        before(s);
        assert_eq!(flag(s, "ActorEnabledExpression", &plate), Value::Flag(true));
        assert_eq!(flag(s, "ComponentEnabledExpression", &trigger), Value::Flag(false));
        assert_eq!(flag(s, "ActorInVolumeExpression", &player_in), Value::Flag(false), "its trigger is still off");
        run(s, "EnableComponentNode", &format!("{trigger}, enable b true"));
        before(s);
        assert_eq!((flag(s, "ActorInVolumeExpression", &player_in), heard(s)), (Value::Flag(true), vec![IN]));

        // The script's own object, by leaving `actor` out.
        run(s, "EnableActorNode", "enable b false");
        assert_eq!(flag(s, "ActorEnabledExpression", &format!("actor s {DOOR}")), Value::Flag(false));
        let level = "levelname s 8bc4e803aadc5006";
        run(s, "EnableLevelNode", &format!("{level}, enable b false"));
        assert_eq!(flag(s, "LevelEnabledExpression", level), Value::Flag(false));
        assert_eq!(flag(s, "LevelLoadedExpression", level), Value::Flag(true));
        run(s, "LoadLevelNode", "levels.used i 1, levels.0.levelname s 8bc4e803aadc5006");
        assert_eq!(flag(s, "LevelEnabledExpression", level), Value::Flag(true));
    }

    /// A box of a zone for players on `object`.
    fn box_of(object: Option<echo_server_map::MapObject>, id: &str, x: f64, component: u64, on: bool) -> echo_server_map::Zone {
        echo_server_map::Zone {
            id: id.into(),
            on,
            positions: vec![echo_server_map::Shape::Box(echo_server_map::Cuboid { centre: [x, 0.0, 0.0], ..Default::default() })],
            target: None,
            object,
            component: Some(component),
            says_enter: Some(IN),
            says_leave: Some(OUT),
            players: true,
            discs: false,
        }
    }

    /// Bug: a zone of several shapes told of leaving and entering at each seam, and one that starts off was on. Files from
    /// before had the shapes as zones of their own, with the same object and component, and play right too.
    #[test]
    fn a_zone_of_two_boxes_that_starts_off() {
        const OTHER: u64 = 0xe4;
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        let mut map = map();
        let blue = map.places.zones[1].object;
        let shape = |id: &str, x: f64, component: u64, on: bool| box_of(blue, id, x, component, on);
        map.places.zones = vec![shape("a", 0.0, PART, true), shape("b", 2.0, PART, true), shape("c", 20.0, OTHER, false)];
        start(&mut s.scripts.state.objects, &map).unwrap();
        for (x, told) in [(-3.0, vec![]), (0.0, vec![IN]), (1.0, vec![]), (2.5, vec![]), (3.5, vec![OUT]), (2.5, vec![IN]), (0.0, vec![]), (20.0, vec![OUT])] {
            walk(s, 0, x);
            before(s);
            assert_eq!(heard(s), told, "at {x}");
        }
        let named = |part: u64| format!("actor s {BLUE_PLATE}, component s {part:016x}, type s {TRIGGER:016x}");
        let is_on = |s: &mut Session, part: u64| ask(s, "bool", "ComponentEnabledExpression", "output", &named(part));
        assert_eq!((is_on(s, PART), is_on(s, OTHER)), (Value::Flag(true), Value::Flag(false)));
        run(s, "EnableComponentNode", &format!("{}, enable b true", named(OTHER)));
        before(s);
        let events: Vec<_> = s.scripts.heard.drain(..).filter(|e| e.name != ENABLED).map(|e| (e.name, e.module)).collect();
        assert_eq!((events, is_on(s, OTHER)), (vec![(ENTERED, OTHER), (IN, OTHER)], Value::Flag(true)));
        // The object off and on again keeps what is off of its components.
        run(s, "EnableComponentNode", &format!("{}, enable b false", named(PART)));
        run(s, "EnableActorNode", &format!("actor s {BLUE_PLATE}, enable b false"));
        run(s, "EnableActorNode", &format!("actor s {BLUE_PLATE}, enable b true"));
        walk(s, 0, 1.0);
        before(s);
        assert!(s.scripts.heard.drain(..).all(|e| e.name == ENABLED || e.module == OTHER && [LEFT, OUT].contains(&e.name)));
    }

    /// A player zone's ball grows over a player who stands still; an ordinary zone beside it keeps its size.
    #[test]
    fn a_player_zone_gets_another_radius() {
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        let mut map = map();
        let blue = map.places.zones[1].object;
        let ball = |events: [u64; 2]| echo_server_map::Zone {
            positions: vec![echo_server_map::Shape::Sphere { centre: [0.0; 3], radius: 2.0 }],
            says_enter: Some(events[0]),
            says_leave: Some(events[1]),
            ..box_of(blue, "ball", 0.0, PART, true)
        };
        map.places.zones = vec![ball([PLAYER_ENTERED, PLAYER_LEFT]), ball([IN, OUT])];
        start(&mut s.scripts.state.objects, &map).unwrap();
        walk(s, 0, 4.0);
        before(s);
        assert!(s.scripts.heard.drain(..).next().is_none());
        for (radius, told) in [("5", PLAYER_ENTERED), ("3", PLAYER_LEFT)] {
            run(s, "R15NetRemoteVolumeQuerySetRadiusNode", &format!("actor s {BLUE_PLATE}, component s {PART:016x}, arg1 r {radius}"));
            before(s);
            let names: Vec<_> = s.scripts.heard.drain(..).map(|e| e.name).collect();
            assert!(names.contains(&told) && !names.contains(&IN), "radius {radius}: {names:x?}");
        }
    }

    /// Moving, turning and hanging objects; a zone goes with its object.
    #[test]
    fn objects_move_with_their_zones() {
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        let place = |s: &mut Session, output: &str, of: &str| ask(s, "real3", "TransformExpression", output, &format!("actor s {of}, space i 2"));
        let blue = format!("actor s {BLUE_PLATE}");
        close(place(s, "position", ORANGE_PLATE), &[10.0, -1.0, 0.0]);
        close(place(s, "position", DOOR), &[0.0, 0.0, -5.0]);
        run(s, "TransformSetPositionNode", &format!("actor s {ORANGE_PLATE}, space i 2, position v [0;50;0]"));
        walk(s, 0, 10.0);
        before(s);
        assert!(heard(s).is_empty(), "the plate is gone from there");
        assert_eq!(ask(s, "bool", "PointInVolumeExpression", "output", &format!("volume s {ORANGE_PLATE}, point v [0;52.5;0]")), Value::Flag(true));

        // Yaw 90 degrees: forward, +Z, comes to look along +X, and right, +X, along -Z.
        run(s, "TeleportNode", &format!("{blue}, mode i 3, targetpos v [1;2;3], targetori v [0;90;0]"));
        close(place(s, "forward", BLUE_PLATE), &[1.0, 0.0, 0.0]);
        close(place(s, "right", BLUE_PLATE), &[0.0, 0.0, -1.0]);
        // A player to where the plate is now: his own game is told. Players are only read from the first frame on.
        s.scripts.frames = 1;
        run(s, "TeleportNode", &format!("actor s {:016x}, mode i 1, targetactor s {BLUE_PLATE}", actor(0)));
        let told = &s.peers[&s.slot_addr[0].unwrap()].t.queued_reliable;
        let body = &told.iter().find(|m| m.0 == gear::TELEPORT).expect("told").1;
        assert_eq!((body.len(), &body[..4], &body[20..32]), (36, &[0; 4][..], &[1.0, 2.0, 3.0f32].map(f32::to_le_bytes).concat()[..]));
        close(ask(s, "real3", "Real3LocalToWorldExpression", "output", &format!("{blue}, offset v [0;0;2]")), &[3.0, 2.0, 3.0]);
        close(ask(s, "real3", "Real3WorldToLocalExpression", "output", &format!("{blue}, offset v [3;2;3]")), &[0.0, 0.0, 2.0]);

        run(s, "TransformSetParentNode", &format!("actorname s {DOOR}, targetactorname s {BLUE_PLATE}, attachoffset v [0;0;2]"));
        close(place(s, "position", DOOR), &[3.0, 2.0, 3.0]);
        assert_eq!(ask(s, "bool", "TransformExpression", "hasparent", ""), Value::Flag(true));
        run(s, "TransformSetPositionNode", &format!("{blue}, space i 2, position v [1;2;13]"));
        close(place(s, "position", DOOR), &[3.0, 2.0, 13.0]);
        run(s, "TransformDetachFromParentNode", "");
        run(s, "TransformSetPositionNode", &format!("{blue}, space i 2, position v [0;0;0]"));
        let between = format!("actor s {DOOR}, targetactor s {BLUE_PLATE}, usesquaredistance b true");
        close(ask(s, "real", "DistanceExpression", "output", &between), &[182.0]);

        run(s, "TransformSetRotationNode", "mode i 0, space i 2, pitch r 0, yaw r 45, roll r 0");
        let half = std::f32::consts::FRAC_PI_8;
        close(ask(s, "rotation", "TransformExpression", "rotation", "space i 2"), &[0.0, half.sin(), 0.0, half.cos()]);
        run(s, "TransformSetScaleNode", "scale r 3");
        close(ask(s, "real3", "TransformExpression", "scale", ""), &[3.0, 3.0, 3.0]);
    }

    /// Guards a moving zone of two boxes: whoever is in either stays in the zone, and is told of once when it has gone from him.
    #[test]
    fn a_zone_of_two_boxes_moves_over_a_player() {
        let s = &mut yard(&[(0, TEAM_BLUE)]);
        let mut map = map();
        let blue = map.places.zones[1].object;
        map.places.zones = vec![box_of(blue, "a", 0.0, PART, true), box_of(blue, "b", 2.0, PART, true)];
        start(&mut s.scripts.state.objects, &map).unwrap();
        walk(s, 0, 0.0);
        before(s);
        assert_eq!(heard(s), [IN]);
        for (x, told) in [(-0.5, vec![]), (-1.0, vec![]), (-2.0, vec![]), (-6.0, vec![OUT]), (-2.0, vec![IN]), (0.0, vec![]), (6.0, vec![OUT])] {
            run(s, "TransformSetPositionNode", &format!("actor s {BLUE_PLATE}, space i 2, position v [{x};0;0]"));
            walk(s, 0, 0.0);
            before(s);
            assert_eq!(heard(s), told, "the zone's object at {x}");
        }
    }

    /// A door's wall stops shots and the disc while it is shut, where it stands; a run for comparison leaves it alone.
    #[test]
    fn a_door_is_a_wall_while_it_is_shut() {
        let s = &mut yard(&[]);
        let map = map();
        let collision = map.collision().unwrap();
        s.gear.map_walls = Some(Box::new(MapWalls::new(collision)));
        let body = collision.bodies.iter().find(|b| b.object.is_some()).unwrap();
        let [a, b, c] = body.triangles[0].map(|v| body.vertices[usize::from(v)].map(|cm| f32::from(cm) / 100.0));
        let middle = objects::add(objects::add(a, b), c).map(|x| x / 3.0);
        let across = objects::unit(objects::cross(objects::sub(b, a), objects::sub(c, a))).unwrap();
        let shut = |s: &Session, up: f32| {
            let at = objects::add(middle, [0.0, up, 0.0]);
            for_shots(s.gear.map_walls.as_deref(), 0).blocked(objects::sub(at, across), objects::add(at, across), 0.1)
        };
        let switch = |s: &mut Session, on: bool| {
            run(s, "EnableCollisionNode", &format!("enable b {on}, dynamics b true"));
            after(s);
        };
        assert!(!shut(s, 0.0), "the file has it open");
        switch(s, true);
        assert!(shut(s, 0.0));
        // The editor's doors open so: the wall off, then the motion (a platform) that shuts off and the one that opens on.
        switch(s, false);
        for (motion, on) in [("52cf6567aec114f1", false), ("226f59e3a6111642", true)] {
            run(s, "EnablePlatformNode", &format!("component s {motion}, type s e2821ac0e8dc978c, enable b {on}"));
        }
        after(s);
        assert!(!shut(s, 0.0), "a motion isn't a wall");
        switch(s, true);
        run(s, "TransformSetPositionNode", "space i 2, position v [0;30;-5]");
        after(s);
        assert_eq!((shut(s, 0.0), shut(s, 30.0)), (false, true));
        s.scripts.silent = true;
        switch(s, false);
        assert!(shut(s, 30.0));
    }

    /// Guards doors, lifts and boxes on a path whose script waits until they are there: it was never told.
    #[test]
    fn a_motion_says_that_it_is_there() {
        let s = &mut yard(&[]);
        let door = u64::from_str_radix(DOOR, 16).unwrap();
        const LAUNCHED: u64 = symbol("evt_there");
        let motion = |part, repeat| echo_server_map::Motion {
            target: "door".into(),
            object: echo_server_map::MapObject { actor: door, level: 0, handle: None },
            part,
            from: [0.0; 3],
            to: [1.0, 0.0, 0.0],
            speed_mps: 1.0,
            repeat,
            wait_ms: 0,
            spin: [0.0; 3],
            on: true,
            says: Some(LAUNCHED),
            ..Default::default()
        };
        let state = &mut s.scripts.state.objects;
        let row = state.row(door).unwrap();
        state.motions = Motions::new(&[motion(1, echo_server_map::Repeat::Once), motion(2, echo_server_map::Repeat::BackAndForth)], |_| Some(row));
        s.scripts.heard.clear();
        let mut told = |halves: u64| {
            s.scripts.frames = halves * frame_hz() / 2;
            move_on(s, None);
            s.scripts.heard.drain(..).map(|e| (e.name, e.object, e.module)).collect::<Vec<_>>()
        };
        assert_eq!(told(1), []);
        assert_eq!(told(3), [(ONE_WAY_END, door, 1), (LAUNCHED, door, 1), (BOUNCE_END, door, 2)]);
        assert_eq!(told(4), []);
        assert_eq!(told(6), [(BOUNCE_BEGIN, door, 2)]);
        run(s, "EnableActorNode", &format!("actor s {DOOR}, enable b false"));
        run(s, "EnableActorNode", &format!("actor s {DOOR}, enable b true"));
        run(s, "EnableActorNode", &format!("actor s {DOOR}, enable b true"));
        run(s, "TeleportNode", &format!("actor s {DOOR}, mode i 3, targetpos v [0;3;0], targetori v [0;0;0]"));
        let told: Vec<_> = s.scripts.heard.drain(..).map(|e| (e.name, e.object, e.module)).collect();
        assert_eq!(told, [(ENABLED, door, Event::NOBODY), (TELEPORTED, door, Event::NOBODY)], "on once, then somewhere else");
    }

    /// Guards the server's frame: scripts can hang more on moving objects than a map file may, and then some stand still.
    #[test]
    fn motions_move_only_so_many_objects_in_a_frame() {
        const HANGING: u64 = 2000;
        let s = &mut yard(&[]);
        let state = &mut s.scripts.state.objects;
        state.objects = Objects::new(0, &(1..=HANGING + 1).collect::<Vec<_>>(), 1).unwrap();
        assert!((1..=HANGING as usize).all(|row| state.objects.hang(row, 0, None, Some(0), |_, _| ())));
        let motions: Vec<_> = (0..200).map(|part| echo_server_map::Motion {
            target: "box".into(),
            object: echo_server_map::MapObject { actor: 1, level: 0, handle: None },
            part,
            from: [0.0; 3],
            to: [9.0, part as f64, 0.0],
            speed_mps: 2.0,
            repeat: echo_server_map::Repeat::BackAndForth,
            wait_ms: 0,
            on: true,
            ..Default::default()
        }).collect();
        state.motions = Motions::new(&motions, |_| Some(0));
        state.objects.work = 0;
        s.scripts.frames = 10;
        move_on(s, None);
        let state = &mut s.scripts.state.objects;
        let carried = (HANGING + 1) as usize;
        // Ten units of work for each.
        let moved = state.take_work() as usize / 10;
        let most = echo_server_map::limits::MOVED_BY_MOTIONS;
        assert!(state.told_of_motions && (most..=most + carried).contains(&moved), "{moved}");
    }

    /// Guards the disc against going through a moving box: one on a path is a wall where the players see it. The script is
    /// the one the editor writes for a path back and forth over three points; the places are those its preview shows.
    #[test]
    fn a_box_on_a_path_is_a_wall_where_it_is() {
        let s = &mut yard(&[]);
        let file = map();
        s.gear.map_walls = Some(Box::new(MapWalls::new(file.collision().unwrap())));
        let door = u64::from_str_radix(DOOR, 16).unwrap();
        let points: [V3; 3] = [[0.0; 3], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0]];
        let seconds = [2.0f32, 0.7];
        let ways = [(0, 1), (1, 2), (2, 1), (1, 0)];
        let took = [2.0f32, 0.7, 0.7, 2.0];
        let motions: Vec<_> = (1..).zip(ways).zip(took).map(|((part, (from, to)), took)| echo_server_map::Motion {
            target: "door".into(),
            object: echo_server_map::MapObject { actor: door, level: 0, handle: None },
            part,
            from: points[from].map(f64::from),
            to: points[to].map(f64::from),
            speed_mps: f64::from(objects::dot(objects::sub(points[to], points[from]), objects::sub(points[to], points[from])).sqrt() / took),
            repeat: echo_server_map::Repeat::Once,
            wait_ms: 0,
            ..Default::default()
        }).collect();
        let state = &mut s.scripts.state.objects;
        let row = state.row(door).unwrap();
        state.put(row, Place { at: [0.0; 3], ..Place::default() }, false);
        state.wall_starts = vec![Place::default().frames(); state.wall_starts.len()];
        state.switch(door, off::WALLS, true);
        state.motions = Motions::new(&motions, |_| Some(row));

        let steps: Vec<String> = (0..4).map(|leg| {
            let wait = took[leg] + 0.05;
            let on = format!(r#"{{"id":"{leg}","do":"EnablePlatformNode","in":{},"next":[{}]}}"#, inputs(&format!("component s {:016x}, type s e2821ac0e8dc978c, enable b true", leg + 1)), 2 * leg + 1);
            format!(r#"{on},{{"id":"1{leg}","do":"DelayNode","in":{{"time":{{"r":{wait}}}}},"next":[{}]}}"#, (2 * leg + 2) % 8)
        }).collect();
        let program = format!(r#"{{"program":1,"name":"path","threads":4,"vars":[],"starts":[{{"on":"start","step":0}}],"functions":[],"steps":[{}],"values":[],"needs":["EnablePlatformNode"]}}"#, steps.join(","));
        let program = Program::<Session>::load(&program, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
        let mut scripts = Map::new(vec![Row::new(Arc::new(program), door, 8)], 1, Limits::default()).unwrap();

        // As the map's editor shows it.
        let preview = |t: f32| {
            let there: f32 = seconds.iter().map(|s| s + 0.05).sum();
            let t = t % (2.0 * there);
            let back = t > there;
            let mut left = if back { 2.0 * there - t } else { t };
            for (leg, takes) in seconds.iter().enumerate() {
                if left < takes + 0.05 {
                    let part = ((if back { left - 0.05 } else { left }) / takes).clamp(0.0, 1.0);
                    return std::array::from_fn(|k| points[leg][k] + (points[leg + 1][k] - points[leg][k]) * part);
                }
                left -= takes + 0.05;
            }
            points[2]
        };
        let hz = frame_hz();
        let wall = s.gear.map_walls.as_ref().unwrap().doors[0].clone();
        // The first frame begins the script. After 11 s it is on its third trip.
        for frame in 1..=11 * hz {
            s.scripts.frames = frame;
            assert_eq!(scripts.frame((frame * 1_000_000 / hz) as i64, s), None);
            after(s);
            let wanted: V3 = preview((frame - 1) as f32 / hz as f32);
            let stands = s.scripts.state.objects.place(door).at;
            let off = objects::sub(stands, wanted);
            assert!(objects::dot(off, off).sqrt() < 0.01, "frame {frame}: {stands:?}, wanted {wanted:?}");
            let now = &s.gear.map_walls.as_ref().unwrap().doors[0];
            assert!((0..3).all(|k| (now.lo_for_tests()[k] - wall.lo_for_tests()[k] - stands[k]).abs() < 1e-3), "the wall goes with it");
        }
    }

    /// What the server logs while `f` runs.
    fn logged(f: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let log = Log::default();
        let to = log.clone();
        tracing::subscriber::with_default(tracing_subscriber::fmt().with_ansi(false).with_writer(move || to.clone()).finish(), f);
        let bytes = log.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    /// A create behind the question "am I the server?" gives one object, told to each player once, with its place and a
    /// value of each kind. One that the map file marks as `unasked` gives none, and one line in the log however often.
    #[test]
    fn a_created_object_reaches_each_player_once() {
        let s = &mut yard(&[(0, TEAM_BLUE), (3, TEAM_ORANGE)]);
        s.peers.values_mut().for_each(|p| p.rep_ready = true);
        let creates = |s: &Session| {
            let told = |slot: usize| s.peers[&s.slot_addr[slot].unwrap()].t.queued_reliable.iter().filter(|m| m.0 == ACTOR_CREATE).map(|m| m.1.to_vec()).collect::<Vec<_>>();
            let (a, b) = (told(0), told(3));
            assert_eq!(a, b);
            a
        };
        for (key, value) in [
            "type i 0, vec4param.x r 1, vec4param.y r 2, vec4param.z r 3, vec4param.w r 4",
            "type i 1, vec3param v [5;6;7]",
            "type i 2, intparam i -8, gamespace s 00000000000000bb",
            "type i 3, symbolparam s 00000000000000aa",
            "type i 4, realparam r 9",
            "type i 5, flagparam b true",
        ]
        .into_iter()
        .enumerate()
        {
            run(s, "R15NetPooledActorCustomParamNode", &format!("id i 4, key s {:016x}, {value}", key + 1));
        }
        run(s, "R15NetPooledActorCustomParamNode", "id i 5, key s 0000000000000009, type i 2, intparam i 1");
        let create = "createnodeid s 00000000000000cc, id i 4, orient v [0;90;0], pos v [1;2;3]";
        let log = logged(|| (0..3).for_each(|_| run(s, "R15NetPooledActorCreateNode", &format!("{create}, unasked b true"))));
        assert_eq!((creates(s).len(), log.matches("without asking whether it runs on the server").count()), (0, 1), "{log}");
        let asked = format!(
            r#"{{"id":"1","do":"R15NetIsServerNode","next":[-1,1]}},{{"id":"2","do":"R15NetPooledActorCreateNode","in":{},"next":[]}}"#,
            inputs(create)
        );
        play_steps(s, r#""R15NetIsServerNode","R15NetPooledActorCreateNode""#, "", &asked, "");
        let sent = creates(s);
        assert_eq!((sent.len(), sent[0].len()), (1, 64 + 6 * 32));
        let real = |at: usize| f32::from_le_bytes(sent[0][at..at + 4].try_into().unwrap());
        let word = |at: usize| u64::from_le_bytes(sent[0][at..at + 8].try_into().unwrap());
        let half = std::f32::consts::FRAC_1_SQRT_2;
        close(Value::Vector([0, 4, 8, 12].map(real)), &[0.0, half, 0.0, half]);
        assert_eq!([16, 20, 24, 28].map(real), [1.0, 2.0, 3.0, 1.0]);
        assert_eq!([32, 40, 56].map(word), [0xcc, s.info.level, u64::MAX]);
        let param = |k: usize| 64 + 32 * k;
        assert_eq!([0, 1, 2, 3, 4, 5].map(|k| (word(param(k)), sent[0][param(k) + 24])), [(1, 0), (2, 1), (3, 2), (4, 2), (5, 4), (6, 5)]);
        assert_eq!([0, 4, 8, 12].map(|k| real(param(0) + 8 + k)), [1.0, 2.0, 3.0, 4.0]);
        assert_eq!([0, 4, 8].map(|k| real(param(1) + 8 + k)), [5.0, 6.0, 7.0]);
        assert_eq!((word(param(2) + 8) as i64, word(param(3) + 8), real(param(4) + 8), word(param(5) + 8)), (-8, 0xaa, 9.0, 1));
    }

    /// Guards that all players see the same created objects: one whose game loads later is told of those there are, a
    /// removal reaches whoever knows of the object, and its walls come and go with it.
    #[test]
    fn a_late_player_sees_the_created_objects_there_are() {
        let s = &mut yard(&[(0, TEAM_BLUE), (3, TEAM_ORANGE)]);
        let map = map();
        s.gear.map_walls = Some(Box::new(MapWalls::new(map.collision().unwrap())));
        let [early, late] = [0, 3].map(|slot| s.slot_addr[slot].unwrap());
        let ids = |s: &Session, a: SocketAddr, ty: u64, at: usize| -> Vec<u64> {
            let sent = s.peers[&a].t.queued_reliable.iter().filter(|m| m.0 == ty);
            sent.map(|m| u64::from_le_bytes(m.1[at..at + 8].try_into().unwrap())).collect()
        };
        let made = |s: &Session, a| ids(s, a, ACTOR_CREATE, 48);
        let gone = |s: &Session, a| ids(s, a, ACTOR_DESTROY, 8);
        let frame = super::super::steps_physics::after;
        // The file has the door 5 m behind the middle; its wall comes to stand 30 m higher.
        let [a, b, c] = {
            let body = map.collision().unwrap().bodies.iter().find(|b| b.object.is_some()).unwrap();
            body.triangles[0].map(|v| body.vertices[usize::from(v)].map(|cm| f32::from(cm) / 100.0))
        };
        let middle = objects::add(objects::add(objects::add(a, b), c).map(|x| x / 3.0), [0.0, 30.0, 0.0]);
        let across = objects::unit(objects::cross(objects::sub(b, a), objects::sub(c, a))).unwrap();
        let wall = |s: &Session| for_shots(s.gear.map_walls.as_deref(), 0).blocked(objects::sub(middle, across), objects::add(middle, across), 0.1);

        s.peers.get_mut(&early).unwrap().rep_ready = true;
        assert!(!wall(s));
        run(s, "R15NetPooledActorCreateNode", &format!("createnodeid s {DOOR}, id i 0, pos v [0;30;-5]"));
        for _ in 0..3 {
            run(s, "R15NetPooledActorCreateNode", &format!("createnodeid s {BLUE_PLATE}, id i 0, pos v [1;2;3]"));
        }
        frame(s);
        assert!(wall(s));
        let all = made(s, early);
        assert_eq!((all.len(), made(s, late).len()), (4, 0));

        s.peers.get_mut(&late).unwrap().rep_ready = true;
        frame(s);
        assert_eq!(made(s, late), all[..2], "a few in each frame");
        run(s, "R15NetPooledActorDestroyNode", &format!("actorname s {BLUE_PLATE}"));
        frame(s);
        assert_eq!((gone(s, early), gone(s, late)), (all[1..].to_vec(), vec![all[1]]));
        assert_eq!(made(s, late), all[..2], "nothing of what is gone");

        let says_gone = |s: &mut Session, id: u64| {
            let data = [s.info.level.to_le_bytes(), id.to_le_bytes()].concat();
            s.on_message(late, DecodedMessage { size_bytes: 16, type_: ACTOR_DESTROY, mailbox: 0, data }, true);
        };
        says_gone(s, 77);
        assert!(wall(s));
        says_gone(s, all[0]);
        assert!(!wall(s));
        assert_eq!((gone(s, early).last(), gone(s, late).last()), (Some(&all[0]), Some(&all[0])));
        assert_eq!((gone(s, early).len(), made(s, early).len()), (4, 4));
    }

    /// Bug: one player's game could take away every object the scripts had created, all in one moment.
    #[test]
    fn a_player_removes_only_so_many_created_objects_a_second() {
        let s = &mut yard(&[(0, TEAM_BLUE), (3, TEAM_ORANGE)]);
        s.peers.values_mut().for_each(|p| p.rep_ready = true);
        let [one, other] = [0, 3].map(|slot| s.slot_addr[slot].unwrap());
        for _ in 0..2 {
            super::super::steps_physics::before(s);
            (0..15).for_each(|_| run(s, "R15NetPooledActorCreateNode", &format!("createnodeid s {BLUE_PLATE}, id i 0, pos v [1;2;3]")));
        }
        let ids = |s: &Session, ty: u64, at: usize| -> Vec<u64> {
            let sent = s.peers[&one].t.queued_reliable.iter().filter(|m| m.0 == ty);
            sent.map(|m| u64::from_le_bytes(m.1[at..at + 8].try_into().unwrap())).collect()
        };
        let all = ids(s, ACTOR_CREATE, 48);
        assert_eq!(all.len(), 30);
        let mut left = |from: SocketAddr| {
            for id in [&[77; 50], &all[..]].concat() {
                let data = [s.info.level.to_le_bytes(), id.to_le_bytes()].concat();
                s.on_message(from, DecodedMessage { size_bytes: 16, type_: ACTOR_DESTROY, mailbox: 0, data }, true);
            }
            all.len() - ids(s, ACTOR_DESTROY, 8).len()
        };
        assert_eq!((left(one), left(other)), (10, 0));
    }

    /// Times for a big made-up map: 16 players who move, 500 objects, 200 zones, 40 doors.
    #[test]
    #[ignore = "a measurement; run it alone, in a release build"]
    fn times_of_a_big_map() {
        let players: Vec<_> = (0..16).map(|k| (k, if k % 2 == 0 { TEAM_BLUE } else { TEAM_ORANGE })).collect();
        let s = &mut yard(&players);
        let mut map = map();
        let object = |k: u64| (k + 1) << 32 | 0xabc;
        map.others.extend((0..500).map(|k| echo_server_map::Other {
            name: object(k),
            level: map.levels[0].id.clone(),
            start: echo_server_map::Start { position: Some([k as f64 * 0.4 - 100.0, 0.0, 0.0]), rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], parent: None },
        }));
        map.places.zones.extend((0..200).map(|k| echo_server_map::Zone {
            id: format!("z{k}"),
            on: true,
            positions: vec![echo_server_map::Shape::Sphere { centre: [k as f64 - 100.0, 0.0, 0.0], radius: 2.0 }],
            target: None,
            object: Some(echo_server_map::MapObject { actor: object(k * 2), level: 0, handle: None }),
            component: Some(PART),
            says_enter: Some(IN),
            says_leave: Some(OUT),
            players: true,
            discs: false,
        }));
        s.scripts.state = Default::default();
        start(&mut s.scripts.state.objects, &map).unwrap();
        let mut walls = MapWalls::new(map.collision().unwrap());
        while walls.doors.len() < 40 {
            assert!(walls.copy(0..1, |_, _| ()));
        }
        s.gear.map_walls = Some(Box::new(walls));

        let mut time = |what: &str, per: u32, f: &mut dyn FnMut(&mut Session, usize)| {
            let began = Instant::now();
            for i in 0..20_000 {
                f(s, i);
            }
            println!("{what}: {:.3} us", began.elapsed().as_secs_f64() * 1e6 / 20_000.0 / f64::from(per));
        };
        let walk_all = |s: &mut Session, i: usize| {
            for slot in 0..16 {
                walk(s, slot, ((i + slot * 700) % 20_000) as f32 * 0.01 - 100.0);
            }
        };
        time("a frame, nobody moves", 1, &mut |s, _| {
            before(s);
            after(s);
            s.scripts.heard.clear();
        });
        time("a frame, 16 players move", 1, &mut |s, i| {
            walk_all(s, i);
            before(s);
            after(s);
            s.scripts.heard.clear();
        });
        time("a question about a zone", 1, &mut |s, i| {
            let state = &mut s.scripts.state.objects;
            std::hint::black_box(state.is_in(actor(i % 16), object((i as u64 % 200) * 2)));
        });
        time("a shot of 60 m past 40 shut doors", 1, &mut |s, i| {
            let y = (i % 100) as f32;
            std::hint::black_box(for_shots(s.gear.map_walls.as_deref(), 0).blocked([-30.0, y, 0.0], [30.0, y, 1.0], 0.1));
        });
        time("a frame, 16 players and 500 objects move", 1, &mut |s, i| {
            for k in 0..500 {
                let place = Place { at: [k as f32 * 0.4 - 100.0, (i % 7) as f32, 0.0], ..Place::default() };
                let state = &mut s.scripts.state.objects;
                let row = state.row(object(k)).unwrap();
                state.put(row, place, false);
            }
            walk_all(s, i);
            before(s);
            after(s);
            s.scripts.heard.clear();
        });
    }

    #[test]
    fn turns_are_worked_out() {
        let s = &mut yard(&[]);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        close(ask(s, "rotation", "RotationFromAngleAxisExpression", "rotation", "angle r 90, axis v [0;2;0]"), &[0.0, half, 0.0, half]);
        close(ask(s, "rotation", "BuildRotationExpression", "rotation", "forward v [1;0;0], up v [0;1;0]"), &[0.0, half, 0.0, half]);
        close(ask(s, "real3", "RotationToEulerExpression", "euler", "rotation v [0;0.70710678;0;0.70710678]"), &[0.0, 90.0, 0.0]);
        close(ask(s, "real3", "ForwardToEulerOrientationExpression", "output", "forward v [1;0;0]"), &[90f32.to_radians(), 0.0, 0.0]);
        close(ask(s, "real3", "ForwardToEulerOrientationExpression", "output", "forward v [0;1;1]"), &[0.0, -45f32.to_radians(), 0.0]);
        close(ask(s, "real3", "ForwardToEulerOrientationExpression", "output", "forward v [0;0;1]"), &[180f32.to_radians(), 0.0, 0.0]);
        let (step, turned) = ("in v [0;0;0;1], target v [0;0.70710678;0;0.70710678], step r 30", 15f32.to_radians());
        close(ask(s, "rotation", "RotationStepToTargetExpression", "result", step), &[0.0, turned.sin(), 0.0, turned.cos()]);
    }

    #[test]
    fn the_disc_passes_through_what_a_script_excepts() {
        let s = &mut yard(&[]);
        put_moving_walls(s, 1, [0.0; 3]);
        let pair = format!("actornodeid s {:016x}, otheractornodeid s {DISC}", 0xb000);
        let hit = |s: &Session| crate::engine::walls::doors::for_disc(s.gear.map_walls.as_deref(), s.info.level).first_hit([0.0; 3], [8.0, 0.0, 0.0]).map(|h| h.0);
        assert_eq!(hit(s), Some(0.625));
        run(s, "AddCollisionExclusionNode", &pair);
        assert_eq!(hit(s), None);
        run(s, "RemoveCollisionExclusionNode", &pair);
        assert_eq!(hit(s), Some(0.625));
    }

    /// The disc as an object: placed, thrown, held and given back by scripts.
    #[test]
    fn scripts_have_the_disc() {
        let s = &mut yard(&[(2, TEAM_ORANGE)]);
        let disc = format!("actor s {DISC}");
        run(s, "TransformSetPositionNode", &format!("{disc}, space i 2, position v [1;2;3]"));
        assert_eq!((s.arena.server_disc, s.arena.parked), (true, Some((1000, 2000, 3000))));
        run(s, "R15SetFrisbeeVelocityNode", &format!("{disc}, arg1 v [0;0;12], arg2 v [0;5;0]"));
        before(s);
        close(ask(s, "real3", "PhysicsExpression", "linearvelocity", &format!("{disc}, space i 2")), &[0.0, 0.0, 12.0]);
        close(ask(s, "real3", "PhysicsExpression", "angularvelocity", &format!("{disc}, space i 2")), &[0.0, 5.0, 0.0]);

        // Sent somewhere while it flies, and put there at once: it flies on as before.
        run(s, "TransformSetPositionNode", &format!("{disc}, space i 2, position v [1;2;20]"));
        run(s, "PhysicsWarpInPlaceNode", &disc);
        before(s);
        close(ask(s, "real3", "PhysicsExpression", "linearvelocity", &format!("{disc}, space i 2")), &[0.0, 0.0, 12.0]);
        assert!((s.disc_body().p[2] - 20.0).abs() < 1.0, "{:?}", s.disc_body().p);
        close(ask(s, "real3", "R15NetPhysicsExpression", "output", &format!("actor s {ORANGE_PLATE}")), &[10.0, -1.0, 0.0]);

        // Player 2 has grabbed it.
        (s.arena.server_disc, s.arena.parked, s.arena.sim, s.arena.disc_owner) = (false, None, None, 2);
        let touch = &mut s.scripts.state.objects.disc_touch;
        (touch.held, touch.owner, touch.team) = (true, 2, TEAM_ORANGE);
        let holders = |s: &mut Session| [-1, 0, 1].map(|side| ask(s, "int", "R15NetTouchInteractObjectiveHoldersExpression", "holderscount", &format!("{disc}, alignment i {side}")).int());
        assert_eq!(holders(s), [1, 0, 1]);
        let kept_out = echo_script::symbol("Disable Objectives");
        run(s, "R15NetAddModifierTagNode", &format!("actor s {:016x}, modifiername s {kept_out:016x}, duration r 9", actor(2)));
        assert_eq!(holders(s), [0; 3], "he may not take part in objectives");
        let holder = format!("playeractor s {:016x}", actor(2));
        let held = Value::Symbol(u64::from_str_radix(DISC, 16).unwrap());
        assert_eq!(ask(s, "symbol", "R15HeldObjectActorNodeIdExpression", "actornodeid", &holder), held);
        assert_eq!(ask(s, "bool", "R15NetTouchInteractExpression", "held", &disc), Value::Flag(true));
        s.scripts.state.expr.tags.insert((0xf1, held.symbol()));
        for (player, tag, has) in [(2, "f1", true), (2, "f2", false), (1, "f1", false)] {
            let asked = format!("actor s {:016x}, tagname s 00000000000000{tag}", actor(player));
            assert_eq!(ask(s, "bool", "R15HeldObjectHasTagExpression", "hastag", &asked), Value::Flag(has));
        }
        assert_eq!(ask(s, "real", "R15TouchInteractTimeSinceLastHeldExpression", "output", &disc), Value::Real(0.0));
        assert_eq!(ask(s, "int", "R15NetTouchInteractExpression", "ownerid", &disc), Value::Int(2));
        run(s, "R15NetTransferOwnershipNode", &format!("actorname s {DISC}, toownerid i -1"));
        before(s);
        assert!(s.arena.server_disc);
        assert_eq!(ask(s, "int", "R15NetTouchInteractExpression", "ownerid", &disc), Value::Int(-1));
        s.scripts.state.objects.disc_touch.free_since = Instant::now().checked_sub(Duration::from_secs(2));
        before(s);
        let free = ask(s, "real", "R15TouchInteractTimeSinceLastHeldExpression", "output", &disc).real();
        assert!((2.0..2.5).contains(&free), "{free}");

        // Beside the stock match, scripts change nothing in it.
        s.scripts.silent = true;
        run(s, "TransformSetPositionNode", &format!("{disc}, space i 2, position v [9;9;9]"));
        assert_ne!(s.arena.parked, Some((9000, 9000, 9000)));
    }

    /// A box of 12 by 2 by 2 m along x. The door looks along z from 5 m beside its middle.
    #[test]
    fn a_zone_is_seen_filled_and_turned_by_steps() {
        let s = &mut yard(&[]);
        let mut map = map();
        let mut beam = box_of(map.places.zones[1].object, "beam", 0.0, PART, true);
        beam.positions = vec![echo_server_map::Shape::Box(echo_server_map::Cuboid { half: [6.0, 1.0, 1.0], ..Default::default() })];
        map.places.zones = vec![beam];
        start(&mut s.scripts.state.objects, &map).unwrap();
        put_moving_walls(s, 1, [0.0; 3]);
        let share = |s: &mut Session, output: &str, ty: &str| {
            ask(s, ty, "ActorPhysicsBoundsPercentInVolumeExpression", output, &format!("actor s 000000000000b000, volume s {BLUE_PLATE}"))
        };
        assert_eq!(share(s, "intersect", "bool"), Value::Flag(true));
        close(Value::Real(share(s, "percent", "real").real() * 48e3), &[8.0]);

        let door = u64::from_str_radix(DOOR, 16).unwrap();
        s.scripts.state.objects.stand(door, [5.0, 0.0, -5.0], objects::NO_TURN);
        let seen = |s: &mut Session| ask(s, "real", "ActorLookingAtShapeExpression", "output", &format!("shapename s {BLUE_PLATE}"));
        assert_eq!(seen(s), Value::Real(1.0));
        let zone = format!("actor s {BLUE_PLATE}, component s {PART:016x}");
        for turn in ["mode i 1, angle r 90, axis v [0;1;0]", "mode i 0, yaw r 90"] {
            run(s, "EventSetRotationNode", &format!("{zone}, mode i 2, rotation v [0;0;0;1]"));
            assert_eq!(seen(s), Value::Real(1.0));
            run(s, "EventSetRotationNode", &format!("{zone}, {turn}"));
            assert_eq!((seen(s), share(s, "intersect", "bool")), (Value::Real(0.0), Value::Flag(false)));
        }
        let blue = s.scripts.state.objects.place(u64::from_str_radix(BLUE_PLATE, 16).unwrap()).at;
        run(s, "EventSetPositionNode", &format!("{zone}, position v [{};0;0]", 5.0 - blue[0]));
        assert_eq!(seen(s), Value::Real(1.0), "it lies along z now, before the door");
    }
}
