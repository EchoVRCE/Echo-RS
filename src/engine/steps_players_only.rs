//! More steps that do nothing on this server, each with why. The log names those a map uses. (See `steps_elsewhere`.)

use echo_script::{Event, HostStep, Value};

use super::*;

type Rows = &'static [(&'static str, &'static [&'static str])];

pub fn steps() -> Vec<HostStep<Session>> {
    let mut steps: Vec<HostStep<Session>> = [ACTS, NOT_YET].concat().into_iter().map(|step| HostStep::not_here(step, "", &[], Value::None)).collect();
    for (rows, answer) in [(NOTHING, Value::None), (NOT_KNOWN, Value::None), (NAMES, Value::Symbol(Event::NOBODY))] {
        steps.extend(rows.iter().flat_map(|(step, outputs)| outputs.iter().map(move |o| HostStep::not_here(step, o, &[], answer))));
    }
    steps
}

/// Pictures, sounds, captions, controllers and the log.
const ACTS: &[&str] = &[
    "ClosedCaptionEventNode",
    "ControllerShakeNode",
    "DebugPrintListNode",
    "JointSetPositionNode",
    "JointSetRotationNode",
    "OverrideColorMaskNode",
    "ParticleSetLifeScaleNode",
    "ParticleSetLocalForceScaleNode",
    "SendAmbientSoundActionNode",
    "SetInstanceModelMaterialPropertyNode",
];

/// The server doesn't keep what these change.
const NOT_YET: &[&str] = &[
    "R15NetGrenadeResetNode",
    "R15NetSetMagazinePouchSpawnType",
    "R15OrientationConstraintSetMaxLocalAngularVelocityNode",
    "R15PlatformSetIsBoosterNode",
    "R15RotationConstraintLockToOriNode",
    "R15RotationConstraintSetLockedNode",
    "RxSetDeathEventNode",
    "SetShapePositionNode",
    "SetShapeRotationNode",
    "SetShapeScaleNode",
];

/// About a picture, or about the player at a headset.
const NOTHING: Rows = &[
    ("AnimExpression", &["currentframe", "totalframes", "progress", "islooping"]),
    ("AnimTriggerExpression", &["valid", "active", "hasfired", "juststarted", "justfinished", "justchanged", "progress"]),
    ("CanvasPositionExpression", &["output", "output.x", "output.y", "output.z"]),
    ("CurrentBlenderValueExpression", &["output"]),
    ("CurrentLightIntensityExpression", &["output"]),
    ("LookupStringExpression", &["valid", "outstr"]),
    ("ModelVisibleExpression", &["output"]),
    ("ParticleForceHeightExpression", &["output"]),
    ("ParticleForceKillRadiusExpression", &["output"]),
    ("ParticleForceMagnitudeExpression", &["output"]),
    ("ParticleForceRadiusExpression", &["output"]),
    ("R15CameraLookingAtShapeExpression", &["output"]),
    ("R15DistanceFromNearestHandToJointExpression", &["output"]),
    ("R15NetLocalPlayerMatchStatExpression", &["intval", "realval"]),
    ("R15NetLocalPlayerPingExpression", &["ping"]),
    ("SimpleAnimationRealExpression", &["output"]),
];

/// The map file doesn't say it, or no object that scripts can name here is a gun, a bullet or a pouch.
const NOT_KNOWN: Rows = &[
    ("LevelHasSceneSetExpression", &["output"]),
    ("R15DampeningExpression", &["output"]),
    ("R15GunSpreadExpression", &["output"]),
    ("R15NetBulletCollisionNormalExpression", &["output", "output.x", "output.y", "output.z"]),
    ("R15NetBulletMovementDirExpression", &["output", "output.x", "output.y", "output.z"]),
    ("R15NetDamageableRegenRateExpression", &["output"]),
    ("R15NetGunIsOwnerDeadExpression", &["output"]),
    ("R15NetMagazinePouchIsCooldownActiveExpression", &["cdactive"]),
    ("R15NetMaxMagazinesExpression", &["output"]),
    (
        "RefPointExpression",
        &[
            "valid", "position", "position.x", "position.y", "position.z", "rotation", "rotation.x", "rotation.y", "rotation.z", "rotation.w", "scale",
            "scale.x", "scale.y", "scale.z", "right", "right.x", "right.y", "right.z", "up", "up.x", "up.y", "up.z", "forward", "forward.x", "forward.y",
            "forward.z",
        ],
    ),
    ("ScriptRunningExpression", &["output"]),
    (
        "ShapeBoxExpression",
        &[
            "center", "center.x", "center.y", "center.z", "orientation", "orientation.x", "orientation.y", "orientation.z", "orientation.w", "extends",
            "extends.x", "extends.y", "extends.z",
        ],
    ),
    ("ShapePointExpression", &["point", "point.x", "point.y", "point.z"]),
    ("ShapeSphereExpression", &["radius", "center", "center.x", "center.y", "center.z"]),
    (
        "ShapeTransformExpression",
        &["scale", "position", "position.x", "position.y", "position.z", "rotation", "rotation.x", "rotation.y", "rotation.z", "rotation.w"],
    ),
];

const NAMES: Rows = &[
    ("AnimExpression", &["animset", "animname"]),
    ("ModelAssetNameExpression", &["output"]),
    ("R15NetBulletGunTypeExpression", &["output"]),
    ("R15NetBulletLastDamageTypeExpression", &["output"]),
    ("R15NetGameIdsExpression", &["arena", "combat"]),
    ("R15NetPlayerEquipmentWeaponActorExpression", &["weapon"]),
];
