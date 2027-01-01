//! What the answers of steps depend on. A script that only looks, round after round, sleeps until one of the sources it
//! read has changed ([`HostStep::reads`]). A step that isn't listed here keeps its script awake: that is always right,
//! only slower. So list a step only if nothing but its inputs and these sources can change its answer.

use echo_script::HostStep;
use echo_server_map::VarType;

use super::{steps_players, *};

/// The scripts' shared variables, by type: a clock that runs in one of them wakes nobody who waits for a flag.
const FLAGS: u8 = 0;
const INTS: u8 = 1;
const REALS: u8 = 2;
const SYMBOLS: u8 = 3;
/// The variables of the server's own rules.
const RULES: u8 = 4;
/// Who is here, with his name, team and seat.
const USERS: u8 = 5;
const BALANCE: u8 = 6;
/// Which objects there are, and which of them and of their parts are on.
const SWITCHES: u8 = 7;
/// Who has the disc.
const TOUCH: u8 = 8;
const LISTS: u8 = 9;

/// Where [`NetVars::versions`](super::NetVars) counts variables of this type. A raw one is nobody's.
pub fn of_type(ty: VarType) -> Option<usize> {
    let source = match ty {
        VarType::Bool => FLAGS,
        VarType::Int => INTS,
        VarType::Real => REALS,
        VarType::Hash => SYMBOLS,
        VarType::Raw => return None,
    };
    Some(source.into())
}

pub fn mark(step: HostStep<Session>) -> HostStep<Session> {
    match sources(step.name, step.output) {
        Some(sources) => step.reads(sources),
        None => step,
    }
}

fn sources(name: &str, output: &str) -> Option<&'static [u8]> {
    Some(match (name, output) {
        ("R15NetFlag" | "R15NetSetFlag", _) => &[FLAGS, RULES],
        ("R15NetInt" | "R15NetSetInt", _) => &[INTS, RULES],
        ("R15NetReal" | "R15NetSetReal", _) => &[REALS, RULES],
        ("R15NetSymbol" | "R15NetSetSymbol", _) => &[SYMBOLS, RULES],

        ("R15NetGameExpression", "blueteamcount" | "orangeteamcount" | "bluebotcount" | "orangebotcount" | "numberofrealusers") => &[USERS],
        (
            "R15NetUserExpression",
            "valid" | "isplayer" | "isspectator" | "isremote" | "isbot" | "teamid" | "teamidx" | "teamslot" | "userslot" | "alignment" | "xplatformid",
        ) => &[USERS],
        ("R15NetActorToUserIdExpression" | "R15NetUserIdToActorExpression" | "R15NetUserPeerExpression", _) => &[USERS],
        ("R15NetUserSlotToUserIdExpression" | "R15NetUserIndexToUserIdExpression" | "R15NetUserIdToUserIndexExpression", _) => &[USERS],
        ("R15NetTeamSlotToUserIdExpression" | "R15NetAlignmentExpression", _) => &[USERS],
        ("R15NetPlayerByUserIdExpression", "arena" | "combat" | "valid") => &[USERS],

        ("R15NetBalanceQueryExpression", _) => &[BALANCE],
        ("ComponentEnabledExpression", _) => &[SWITCHES],
        ("EnableComponentNode" | "EnableScriptActorComponentNode" | "R15ENABLEBUTTONINTERACTNODE", _) => &[SWITCHES],
        ("R15NetTouchInteractExpression", "held") => &[TOUCH],
        ("ListExpression" | "ListItemAtIndexExpression" | "ListContainsActorExpression", _) => &[LISTS],

        // The same for the whole match, or worked out from the inputs alone.
        ("R15NetGameExpression", "matchissocial" | "matchisarena" | "matchiscombat" | "matchisprivate") => &[],
        ("R15NetGameTypeExpression" | "R15NetMatchExpression" | "R15NetLobbyStatusExpression" | "R15NetPeerExpression", _) => &[],
        ("R15NetIsServerNode" | "R15NetIsDedicatedNode" | "R15NetTeamsExpression" | "R15NetAlignmentsExpression", _) => &[],
        ("ActorExpression", "nodeid") => &[],
        ("EqualExpression" | "secondstotime" | "IntToStringWithOrdinalSuffix", _) => &[],
        ("CosExpression" | "SinExpression" | "RotateVectorExpression" | "Real3BezierExpression" | "PointInConeExpression", _) => &[],
        ("CartesianToSphericalCoordinatesExpression" | "SphericalToCartesianCoordinatesExpression" | "R15NetGameModeExpression", _) => &[],
        ("CDSpringRealExpression" | "CDSpringReal2Expression" | "CDSpringReal3Expression", _) => &[],
        ("RotationFromForwardExpression" | "RotationFromForwardEulerExpression" | "EulerRotationFromVectorsExpression", _) => &[],
        ("RotationToAngleAxisExpression" | "RotationAngularDistanceExpression" | "CDSpringRotationExpression", _) => &[],
        ("SelectRealExpression" | "SelectReal2Expression" | "SelectReal3Expression" | "SelectReal4Expression", _) => &[],
        ("Real2BezierExpression" | "Real3ProjectOnPlaneExpression", _) => &[],
        ("ActorNodeIDExpression" | "NodeIDToActorExpression" | "ScriptComponentNameExpression" | "SymbolConcatExpression", _) => &[],
        _ => return None,
    })
}

/// Another number whenever the source may have changed.
pub fn version(s: &mut Session, source: u8) -> u64 {
    match source {
        USERS => steps_players::users_version(s),
        BALANCE => s.scripts.state.players.balance_version,
        SWITCHES => s.scripts.state.objects.objects.switched,
        TOUCH => s.scripts.state.objects.touch_version,
        LISTS => s.scripts.state.lists.version,
        RULES => s.scripts.rules_version,
        of_type => s.scripts.vars.versions.get(usize::from(of_type)).copied().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use echo_script::Host;

    use super::*;

    /// Guards against a list entry that no step has any more, after somebody has renamed the step.
    #[test]
    fn enough_steps_are_marked() {
        let marked = Session::steps().iter().filter(|s| sources(s.name, s.output).is_some()).count();
        assert!(marked >= 60, "{marked}");
    }
}
