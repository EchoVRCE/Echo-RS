//! Which named events a player's game may tell the scripts. Not a question of trust in one player: in the original, only
//! the machine that runs the rules sends the others.

use std::collections::HashSet;
use std::sync::LazyLock;

use echo_script::symbol;
use echo_server_map::name_hash_after;

use super::Kind;
use crate::engine::map_file::has_own_data;
use crate::engine::session::MAX_SLOTS;

/// All that players' games send to the scripts of the game's own levels.
const PLAYERS: &[&str] = &[
    // Buttons and levers: launch tubes, launchers, the lobby's things.
    "nevt_launch_catapult",
    "nevt_launch_sequence",
    "nevt_return_sequence",
    "nevent_launch_catapult",
    "nevt_stuck_actor_grabbed",
    "nevt_stuck_actor_released",
    "evt_net_trigger_pressed",
    "evt_net_trigger_released",
    // His own gear.
    "nevt_to_server_orb_activated",
    "nevt_to_server_ability_gear_light_on",
    "nevt_to_server_ability_gear_light_off",
    // Every machine says this one, each for what it shows itself.
    "nevt_all_update_target",
    // Only players' games answer it. `steps_payload::refuses` knows when it is due.
    "nevt_to_all_payload_delivered",
];
/// Each player's gun, by his slot.
const PLAYERS_GUN: [&str; 2] = ["nevt_wpn_overheated_user_", "nevt_wpn_cooled_user_"];

/// The buttons of a private match: its terminals and the podium after it. In other matches nobody can press them.
const PRIVATE_MATCH: &[&str] = &[
    "nevt_blue_team_ready",
    "nevt_red_team_ready",
    "nevt_blue_team_request_restart",
    "nevt_red_team_request_restart",
    "nevt_pause_game_blue",
    "nevt_pause_game_orange",
    "nevt_match_restart_request",
    "nevt_return_to_lobby_request",
    "nevt_increment_round_time_minutes",
    "nevt_decrement_round_time_minutes",
    "nevt_increment_round_time_seconds",
    "nevt_decrement_round_time_seconds",
    "nevt_increment_initial_blue_score",
    "nevt_decrement_initial_blue_score",
    "nevt_increment_initial_red_score",
    "nevt_decrement_initial_red_score",
];

/// Names the game or the server gives to what only the server decides. No player is believed on any map, because a map's
/// maker can use the game's rules scripts and listens to the server's own events.
const SERVERS: &[&str] = &[
    // Score.
    "nevt_increment_score_blue",
    "nevt_increment_score_red",
    "nevt_game_score",
    "nevt_enable_scoring",
    "nevt_update_initial_blue_score",
    "nevt_update_initial_red_score",
    "nevt_cbt_win_blue",
    "nevt_cbt_win_orange",
    "force_possession_blue",
    "force_possession_orange",
    "capture_point_activated",
    "evt_cbt_obj_complete",
    "evt_cbt_objective_element_complete",
    "evt_cbt_net_set_incomplete",
    "nevt_to_all_payload_progress_marker_passed",
    "nevt_to_all_payload_progress_marker_updated",
    "nevt_all_major_checkpoint_1_reached",
    "nevt_all_major_checkpoint_2_reached",
    "ext_major_checkpoint_1_reached",
    "ext_major_checkpoint_1_passed",
    "ext_major_checkpoint_2_reached",
    "checkpoint_1_reached_load_immediate",
    "checkpoint_2_reached_load_immediate",
    "end_checkpoint_on_start",
    "section02_largedoor_countdown_start",
    "section02_largedoor_countdown_stop",
    "section02_largedoor_countdown_completed",
    // Rounds, the clock and the match.
    "nevt_match_ready",
    "nevt_match_not_ready",
    "nevt_unready_teams",
    "nevt_match_over",
    "nevt_match_midgame_restart_request",
    "nevt_game_restart_request",
    "nevt_game_restart_confirmed",
    "nevt_game_over",
    "nevt_game_restart",
    "nevt_game_paused",
    "nevt_cbt_game_win_blue",
    "nevt_cbt_game_win_orange",
    "nevt_cbt_round_win_blue",
    "nevt_cbt_round_win_orange",
    "nevt_new_round_started",
    "nevt_round_start",
    "nevt_round_over",
    "nevt_round_reset",
    "nevt_round_restart",
    "nevt_force_start_round",
    "nevt_force_start_end",
    "nevt_force_end_round",
    "nevt_overtime_started",
    "nevt_update_round_time",
    "nevt_to_all_round_time_expired",
    "nevt_to_all_team_room_wait_enter",
    "nevt_to_all_pre_launch_enter",
    "nevt_open_team_doors",
    "nevt_close_team_doors",
    "evt_cbt_round_time_expired",
    "evt_new_round_started",
    "evt_round_start",
    "evt_restart_disc",
    "nevt_restart_goals",
    "nevt_disable_local_disc",
    "evt_global_freeze_clock",
    "evt_global_unfreeze_clock",
    "evt_global_freeze_overtime",
    "evt_global_unfreeze_overtime",
    "evt_global_reset_overtime",
    "ResetMatchVariables",
    "event_choose_round_over",
    "event_set_blue_to_winner",
    // The game's own spelling.
    "event_set_oranage_to_winner",
    "event_play_match_winner",
    "event_play_round_winner",
    "event_play_overtime_round",
    "nevt_return_to_lobby",
    // Where players are.
    "nevt_force_respawn",
    "nevt_to_all_respawn",
    "evt_cbt_player_respawn",
    "evt_teleport_player",
    "evt_on_teleport_finished",
    "nevt_teleport_to_celebration",
    // Awards, and what counts for them.
    "nevt_post_match_celebration_personal_stats",
    "evt_mpl_start_postmatch_celebration",
    "evt_mpl_restart_postmatch_celebration",
    "dbg_celebration",
    "dbg_display_all_awards",
    "nevt_player_save",
    "nevt_player_punched",
    "nevt_rampage",
    "nevt_disc_stolen",
    "nevt_disc_hit_post",
    "nevt_blue_intercepted",
    "nevt_orange_intercepted",
    "nevt_generic_intercepted",
    "nevt_blue_cleared_disc",
    "nevt_orange_cleared_disc",
    "nevt_blue_gains_possession",
    "nevt_orange_gains_possession",
    // What the server sees for itself (`tell_scripts`): goals, zones, hits, hands on things, who is here.
    "delegate_OnFlagBaseEnter",
    "delegate_OnFlagBaseScore",
    "delegate_OnEnter",
    "delegate_OnExit",
    "delegate_PlayerEntered",
    "delegate_PlayerExited",
    "delegate_OnPossessionChanged",
    "delegate_OnLocked",
    "delegate_OnUnlocked",
    "delegate_OnClaimCountsChanged",
    "delegate_OnFurthestDistanceChanged",
    "delegate_OnReturnedToCheckpoint",
    "delegate_OnReachedFinalDestination",
    "delegate_OnDamaged",
    "delegate_OnShieldsDestroyed",
    "delegate_OnDeath",
    "delegate_OnRespawn",
    "ondamaged",
    "onkilled",
    "delegate_OnHit",
    "delegate_OnStun",
    "delegate_OnBoostStarted",
    "delegate_OnBoostStopped",
    "delegate_OnBrakeStarted",
    "delegate_OnBrakeStopped",
    "delegate_OnRightPunchPressed",
    "delegate_OnRightPunchReleased",
    "delegate_OnLeftPunchPressed",
    "delegate_OnLeftPunchReleased",
    "delegate_OnBlockPressed",
    "delegate_OnBlockReleased",
    "delegate_OnLeftHandAttachedToRemotePlayer",
    "delegate_OnLeftHandDetachedFromPlayer",
    "delegate_OnRightHandAttachedToRemotePlayer",
    "delegate_OnRightHandDetachedFromPlayer",
    "delegate_OnLeftHandAttachedToGeo",
    "delegate_OnLeftHandDetachedFromGeo",
    "delegate_OnRightHandAttachedToGeo",
    "delegate_OnRightHandDetachedFromGeo",
    "delegate_LeftThrusterOn",
    "delegate_LeftThrusterOff",
    "delegate_RightThrusterOn",
    "delegate_RightThrusterOff",
    "delegate_OnPointScoreZoneChanged",
    "delegate_OneWayEnd",
    "delegate_BounceBegin",
    "delegate_BounceEnd",
    "delegate_onactorenabled",
    "delegate_onactorteleported",
    "delegate_PlayerHit",
    "delegate_NothingHit",
    "delegate_Activated",
    "delegate_Inactivated",
    "delegate_OnBubbleEntered",
    "delegate_OnBubbleExited",
    "delegate_OnEnteredBubble",
    "delegate_OnExitedBubble",
    "delegate_Added",
    "delegate_Removed",
    "delegate_WeaponChanged",
    "delegate_WeaponArmChanged",
    "delegate_AbilityChanged",
    "delegate_OnSpawnedRemote",
    "delegate_OnStateChanged",
    "delegate_OnDeposited",
    "delegate_OwnerConnected",
    "delegate_OwnerDisconnected",
    "delegate_Fired",
    "delegate_TriggeredPing",
    "delegate_FinishedPing",
    "delegate_Detected",
    "delegate_DetectionLost",
    "delegate_TargetAcquired",
    "delegate_TargetLost",
    "delegate_BulletFired",
    "delegate_ongamespaceenabled",
    "delegate_OnNetTouchGrab",
    "delegate_OnNetTouchRelease",
    "delegate_OnNetTouchOwnershipTransfer",
    "delegate_onnetvarchanged",
    "delegate_onuisettingschanged",
    "delegate_onlobbymemberjoined",
    "delegate_onlobbymemberleft",
    "delegate_onlobbymemberteamchanged",
    "delegate_onlobbymemberalignmentchanged",
    "delegate_onlobbymemberspawned",
    "delegate_onlobbymemberactorchanged",
    "delegate_OnBlackboardFlagChanged",
    "delegate_BitFieldDisabled",
    "delegate_BitFieldEnabled",
    "delegate_OnClear",
    "delegate_OnItemAdded",
    "delegate_OnItemRemoved",
    "delegate_OnBlackboardIntegerChanged",
    "delegate_OnBlackboardRealChanged",
    "delegate_OnBlackboardSymbolChanged",
    "delegate_OnBlackboardActorChanged",
    "delegate_OnBlackboardStringChanged",
    "delegate_OnBlackboardReal2Changed",
    "delegate_OnBlackboardReal3Changed",
    "delegate_OnBlackboardReal4Changed",
    "delegate_OnBlackboardRotationChanged",
];

fn hashes(names: &[&str]) -> HashSet<u64> {
    names.iter().map(|name| symbol(name)).collect()
}

/// Whether only the server may say this, on every map.
pub fn only_the_server_says(name: u64) -> bool {
    static NAMES: LazyLock<HashSet<u64>> = LazyLock::new(|| hashes(SERVERS));
    NAMES.contains(&name)
}

/// Whether the scripts are to hear this from a player's game, in a match of this kind on this level. A map of somebody's
/// own may have events of its own, so there everything goes that isn't the server's or a private match's button. The
/// game's own levels are known.
pub fn a_player_may_say(name: u64, level: u64, kind: Kind) -> bool {
    static ALWAYS: LazyLock<HashSet<u64>> = LazyLock::new(|| {
        let guns = PLAYERS_GUN.iter().flat_map(|gun| (0..MAX_SLOTS).map(|slot| name_hash_after(symbol(gun), &slot.to_string())));
        hashes(PLAYERS).into_iter().chain(guns).collect()
    });
    static IN_PRIVATE: LazyLock<HashSet<u64>> = LazyLock::new(|| hashes(PRIVATE_MATCH));
    if IN_PRIVATE.contains(&name) {
        return kind.is(Kind::PRIVATE);
    }
    if has_own_data(level) { ALWAYS.contains(&name) } else { !only_the_server_says(name) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::combat::{LEVEL_COMBUSTION, LEVEL_DYSON, LEVEL_FISSION, LEVEL_GAUSS};
    use crate::engine::msg::{LEVEL_ARENA, LEVEL_SOCIAL};
    use crate::engine::session::scripts::hostile_tests::listener_for;

    /// Guards public matches against a player whose game gives his team points or ends the match for everybody. With
    /// ERS_HEARD_EVENTS, a file with one event name in each line, the same for all of them.
    #[test]
    fn a_players_game_is_heard_only_with_what_a_real_one_sends() {
        let more = std::env::var("ERS_HEARD_EVENTS").map(|path| std::fs::read_to_string(path).unwrap()).unwrap_or_default();
        let guns = ["nevt_wpn_overheated_user_0", "nevt_wpn_cooled_user_15"];
        let names: HashSet<&str> = more.lines().chain([PLAYERS, PRIVATE_MATCH, SERVERS, &guns, &["event of the map's maker"]].concat()).collect();
        let keys: Vec<u64> = names.iter().map(|name| symbol(name)).collect();
        let mut s = listener_for(&keys);
        let matches = [
            (LEVEL_ARENA, ["echo_arena", "echo_arena_private", "echo_arena_public_ai", "echo_arena_private_ai", "echo_arena_tournament"]),
            (LEVEL_DYSON, ["echo_combat", "echo_combat_private", "echo_combat_public_ai", "echo_combat_private_ai", "echo_combat_tournament"]),
            (LEVEL_COMBUSTION, ["echo_combat", "echo_combat_private", "echo_combat_public_ai", "echo_combat_private_ai", "echo_combat_tournament"]),
            (LEVEL_FISSION, ["echo_combat", "echo_combat_private", "echo_combat_public_ai", "echo_combat_private_ai", "echo_combat_tournament"]),
            (LEVEL_GAUSS, ["echo_combat", "echo_combat_private", "echo_combat_public_ai", "echo_combat_private_ai", "echo_combat_tournament"]),
            (LEVEL_SOCIAL, ["social_2.0", "social_2.0_private", "social_2.0", "social_2.0_private", "social_2.0_npe"]),
            (s.info.level, ["echo_arena", "echo_arena_private", "echo_combat", "echo_arena_private_ai", "echo_combat_tournament"]),
        ];
        for (level, modes) in matches {
            for mode in modes {
                (s.info.level, s.info.mode) = (level, symbol(mode));
                let private = Kind::of(s.info.mode).is(Kind::PRIVATE);
                for (name, key) in names.iter().zip(&keys) {
                    let expected = match has_own_data(level) {
                        _ if PRIVATE_MATCH.contains(name) => private,
                        true => PLAYERS.contains(name) || name.starts_with("nevt_wpn_"),
                        false => !SERVERS.contains(name),
                    };
                    assert_eq!(s.hears_from_player(*key), expected, "{name} in {mode} on {level:#x}");
                }
            }
        }
    }
}
