//! Map files made before the section `match` was there. Their matches run by the game's own scripts, so what the section
//! would say is known. The only place where this server knows those scripts' names; a file with the section never gets here.

use echo_server_map::{Against, Lock, Match, ServerMap, Teams, Test, VarType, When};

use super::msg::{
    ST_MATCH_END, ST_PLAYING, ST_PRE_MATCH, VAR_BLUE_ROUND_SCORE, VAR_BLUE_SCORE, VAR_GAME_CLOCK, VAR_GAME_STATE, VAR_RED_ROUND_SCORE, VAR_RED_SCORE,
    VAR_TOTAL_ROUNDS,
};
use super::session::scripts::Kind;
use crate::sns::symbol;

const SELF_GOALING: &str = "net_self_goaling";

fn state_is(values: &[u64]) -> Test {
    Test { key: VAR_GAME_STATE, mask: u64::MAX, against: Against::Is(values.to_vec()) }
}

fn state_is_not(values: &[u64]) -> Test {
    Test { against: Against::IsNot(values.to_vec()), ..state_is(&[]) }
}

/// `arena_rules`: the arena's rules script runs in this mode.
pub fn facts(map: &ServerMap, kind: Kind, arena_rules: bool) -> Match {
    let var = |key: u64| map.streams.iter().flatten().find(|v| v.key == key);
    let plays = || vec![state_is(&[ST_PLAYING])];
    let own_goals: Option<When> =
        var(symbol(SELF_GOALING)).filter(|v| v.ty == VarType::Bool).map(|v| vec![Test { key: v.key, mask: 0xff, against: Against::IsNot(vec![0]) }]);
    if arena_rules {
        let private = kind.is(Kind::PRIVATE);
        // The states before the first round. A public match counts down in the last.
        let before = [0, symbol("pre_match_enter"), symbol("pre_match_wait_for_ready_enter"), ST_PRE_MATCH];
        let free = if private { [&before[..], &[ST_PLAYING]].concat() } else { vec![ST_PLAYING] };
        // The scripts ask for the rewards after every round: before overtime, and in a private match between rounds.
        let undecided = Test { key: VAR_BLUE_SCORE, mask: 0xffff_ffff, against: Against::Unlike(VAR_RED_SCORE) };
        return Match {
            waits: Some(vec![state_is(&before)]),
            plays: Some(plays()),
            over: Some(if private { vec![state_is(&ST_MATCH_END[2..])] } else { vec![state_is(&ST_MATCH_END), undecided] }),
            state: Some(VAR_GAME_STATE),
            clock: Some(VAR_GAME_CLOCK),
            score: Some(Teams { blue: VAR_BLUE_SCORE, orange: VAR_RED_SCORE }),
            rounds: Some(Teams { blue: VAR_BLUE_ROUND_SCORE, orange: VAR_RED_ROUND_SCORE }),
            rounds_played: Some(VAR_TOTAL_ROUNDS),
            own_goals,
            rules_screen: private.then(|| vec![state_is(&[ST_PRE_MATCH])]),
            goal_for: Some(Teams { blue: symbol("nevt_increment_score_blue"), orange: symbol("nevt_increment_score_red") }),
            locks: vec![Lock { object: "disc".into(), when: vec![state_is_not(&free)], loose_after: Some(plays()) }],
            ..Match::default()
        };
    }
    let plays = var(VAR_GAME_STATE).map(|_| plays());
    if kind.is(Kind::COMBAT) {
        return Match {
            plays,
            over: Some(vec![state_is(&ST_MATCH_END[2..])]),
            own_goals,
            won_by: Some(Teams { blue: symbol("nevt_cbt_game_win_blue"), orange: symbol("nevt_cbt_game_win_orange") }),
            over_event: Some(symbol("nevt_game_over")),
            restart_event: Some(symbol("nevt_game_restart")),
            ..Match::default()
        };
    }
    Match { plays, own_goals, ..Match::default() }
}
