//! More questions about the match: the last goal, the disc, how many fit in, team names, team statistics, and where a
//! running match stands in the game's lobby. (See `scripts` for how these files work.)

use echo_script::{Call, HostStep, Text, Value};

use super::steps_objects::{four, numbers, own_if_unset};
use super::steps_players::{self, NONE, name_of, player_input, stat_value};
use super::*;
use crate::engine::stats::GOAL_SELF;

const GAME: &str = "R15NetGameExpression";
/// Blue and orange.
const PLAYER_TEAMS: i32 = 2;
const TEAM_STAT: &[&str] = &["statname", "teamid"];
/// What a lobby is before and after its match.
const NOT_IN_A_MATCH: [&str; 12] = [
    "uninitialized",
    "menu",
    "registering",
    "finding",
    "joining",
    "starting",
    "completed",
    "terminated",
    "kicked",
    "idledout",
    "timedout",
    "disconnected",
];

/// A question about the last goal; `None`: there was none.
macro_rules! goal {
    ($output:literal, $answer:expr) => {
        HostStep::ask(GAME, $output, &[], |s: &mut Session, _| {
            let answer: fn(Option<LastGoal>) -> Value = $answer;
            answer(s.arena.last_goal)
        })
    };
}

/// Whether the number of an account's platform is this one.
macro_rules! platform {
    ($output:literal, $is:pat) => {
        HostStep::ask("R15NetUserPlatformsExpression", $output, &["platform"], |_, c| Value::Flag(matches!(c.int(0), $is)))
    };
}

pub fn steps() -> Vec<HostStep<Session>> {
    fn no(_: &mut Session, _: &Call) -> Value {
        Value::Flag(false)
    }
    let mut rows = vec![
        goal!("lastgoaldiscspeed", |g| Value::Real(g.map_or(0.0, |g| g.speed))),
        goal!("distancethrown", |g| Value::Real(g.map_or(0.0, |g| g.distance))),
        goal!("goaltime", |g| Value::Real(g.map_or(0.0, |g| g.time))),
        goal!("lastgoaltype", |g| Value::Int(g.map_or(0, |g| g.kind.into()))),
        goal!("lastpersontoscoreuserid", |g| Value::Int(g.map_or(u32::MAX, |g| g.scorer) as i32)),
        HostStep::ask_text(GAME, "lastpersontoscore", &[], |s, _| name_of(s, s.arena.last_goal.map(|g| g.scorer))),
        HostStep::ask_text(GAME, "assistplayername", &[], |s, _| name_of(s, s.arena.last_goal.map(|g| g.assister))),
        HostStep::ask(GAME, "discspeed", &[], |s, _| {
            let state = &s.scripts.state.objects;
            Value::Real(state.speed(state.disc))
        }),
        HostStep::ask("R15FrisbeeExpression", "speed", &["actorname"], |s, c| {
            let state = &s.scripts.state.objects;
            Value::Real(state.speed(state.row(own_if_unset(c, 0))))
        }),
        HostStep::ask_text("R15NetGoalTypeStringExpression", "goaltypestring", &["goaltype"], |s, _| {
            // As in the game it names the last goal's type, whatever `goaltype` says.
            Text::new(match s.arena.last_goal.map_or(0, |g| g.kind) {
                0 => "[NO GOAL]",
                t @ 1..=GOAL_SELF => goal_type_name(t, 0),
                _ => "[INVALID GOAL TYPE]",
            })
        }),
        HostStep::ask(GAME, "numberofusers", &[], |s, _| Value::Int(steps_players::user_count(s))),
        HostStep::ask(GAME, "maxusers", &[], |_, _| Value::Int(MAX_SLOTS as i32)),
        HostStep::ask(GAME, "maxrealusers", &[], |_, _| Value::Int(MAX_SLOTS as i32)),
        HostStep::ask(GAME, "maxplayerteams", &[], |_, _| Value::Int(PLAYER_TEAMS)),
        HostStep::ask_text(GAME, "blueteamname", &[], |_, _| team_name(0)),
        HostStep::ask_text(GAME, "orangeteamname", &[], |_, _| team_name(1)),
        HostStep::ask_text("R15NetTeamExpression", "teamname", &["teamid"], |_, c| team_name(c.int(0))),
        HostStep::ask(GAME, "ingame", &[], |_, _| Value::Flag(true)),
        // A match that runs has left the state "ready" behind.
        HostStep::ask("R15NetGameReadyToTransitionExpression", "output", &[], no),
        HostStep::ask_text("R15NetLobbyExpression", "id", &[], |s, _| {
            Text::new(s.info.lobby.hyphenated().encode_upper(&mut Uuid::encode_buffer()))
        }),
        HostStep::ask("R15NetLobbyExpression", "failedgametype", &[], |_, _| Value::Symbol(u64::MAX)),
        HostStep::ask("R15GameExpression", "ismultiplayerapp", &[], |_, _| Value::Flag(true)),
        HostStep::ask("R15NetAlignmentsExpression", "alignment2", &[], |_, _| Value::Int(NONE)),
        HostStep::ask("R15NetBodyTypesExpression", "arena", &[], |_, _| Value::Symbol(symbol("arena"))),
        HostStep::ask("R15NetBodyTypesExpression", "combat", &[], |_, _| Value::Symbol(symbol("combat"))),
        HostStep::ask_text("R15NetBodyTypeToStatGroupExpression", "statgroup", &["bodytype"], |_, c| {
            const ARENA: u64 = symbol("arena");
            const COMBAT: u64 = symbol("combat");
            Text::new(match c.symbol(0) {
                ARENA => "arena",
                COMBAT => "combat",
                _ => "",
            })
        }),
        HostStep::ask("R15NetPlayerMatchStatExpression", "realval", &["statname", "userid"], |s, c| {
            let user = player_input(s, c, 1);
            let peer = user.and_then(|u| s.peers.get(s.slot_addr.get(u.slot)?.as_ref()?));
            Value::Real(peer.map_or(0.0, |p| stat_value(p, c.symbol(0))))
        })
        .price(1),
        HostStep::ask("R15NetTeamMatchStatExpression", "intval", TEAM_STAT, |s, c| Value::Int(team_stat(s, c) as i32)).price(4),
        HostStep::ask("R15NetTeamMatchStatExpression", "realval", TEAM_STAT, |s, c| Value::Real(team_stat(s, c))).price(4),
        platform!("unknown", 0),
        platform!("steam", 1),
        platform!("playstation", 2),
        platform!("xbox", 3),
        platform!("oculus", 4 | 5),
        platform!("bot", 6),
    ];
    rows.extend(["mainmenu", "isspectatorstream", "loggingin", "error", "fatalerror", "matchmakerunavailable"].map(|o| HostStep::ask(GAME, o, &[], no)));
    rows.extend(numbers!("R15NetTouchInteractExpression", "lastheldposition", &["actor", "component"], |s: &mut Session, c: &Call| s.touched(c).held_at));
    rows.extend(["demo", "tutorial"].map(|o| HostStep::ask("R15GameExpression", o, &[], no)));
    rows.extend(NOT_IN_A_MATCH.map(|o| HostStep::ask("R15NetLobbyStatusExpression", o, &[], no)));
    rows
}

fn team_name(team: i32) -> Text {
    Text::new(match team {
        0 => "BLUE TEAM",
        1 => "ORANGE TEAM",
        _ => "",
    })
}

/// Of the players who are here now. As in the game, blue and orange only.
fn team_stat(s: &mut Session, c: &Call) -> f32 {
    let Some(team) = u8::try_from(c.int(1)).ok().filter(|t| matches!(*t, TEAM_BLUE | TEAM_ORANGE)) else { return 0.0 };
    let name = c.symbol(0);
    s.peers.values().filter(|p| p.stage == Stage::Joined && p.team == team).map(|p| stat_value(p, name)).sum()
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{answers, match_with};
    use super::*;
    use crate::engine::stats::{GOAL_LONG_SHOT, STAT_NAMES};

    /// Bug: disc speed, distance and time of a goal were 0 for every script.
    #[test]
    fn the_last_goal_and_the_teams_statistics() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_BLUE), (2, TEAM_ORANGE)]);
        let none = answers(&mut s, &[(GAME, "distancethrown", "{}"), (GAME, "lastpersontoscoreuserid", "{}")]);
        assert_eq!(none, [Value::Real(0.0), Value::Int(-1)]);
        s.arena.last_goal = Some(LastGoal { team: 0, points: 3, scorer: 1, assister: u32::MAX, speed: 12.5, distance: 14.0, kind: GOAL_LONG_SHOT, time: 33.0 });
        let points = STAT_NAMES.iter().position(|n| *n == "Points").unwrap();
        for p in s.peers.values_mut() {
            p.stats.v[points] = 3;
        }
        let of = |team: i32| format!(r#"{{"statname": {{"s": "{:016x}"}}, "teamid": {{"i": {team}}}}}"#, symbol("Points"));
        let (blue, spectators) = (of(0), of(2));
        let got = answers(
            &mut s,
            &[
                (GAME, "lastgoaldiscspeed", "{}"),
                (GAME, "distancethrown", "{}"),
                (GAME, "goaltime", "{}"),
                (GAME, "lastgoaltype", "{}"),
                (GAME, "lastpersontoscoreuserid", "{}"),
                (GAME, "numberofusers", "{}"),
                ("R15NetTeamMatchStatExpression", "intval", &blue),
                ("R15NetTeamMatchStatExpression", "intval", &spectators),
            ],
        );
        let goal = [Value::Real(12.5), Value::Real(14.0), Value::Real(33.0), Value::Int(3), Value::Int(1)];
        assert_eq!(got[..5], goal);
        assert_eq!(got[5..], [Value::Int(3), Value::Int(6), Value::Int(0)]);
    }
}
