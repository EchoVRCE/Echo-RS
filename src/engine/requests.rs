//! What the built-in rules do when a map's script asks for something by one of
//! the events the game's own rules listen to. For each it was read in the
//! arena rules' graph (script `08317e89cc3ae611`) what they do; combat's are in
//! `combat.rs`. Never answered for a player's game or for this server's own
//! events, some of which have the same names.

use echo_script::symbol;

use super::*;

const FORCE_END_ROUND: u64 = symbol("nevt_force_end_round");
const FORCE_START_ROUND: u64 = symbol("nevt_force_start_round");
const ROUND_RESTART: u64 = symbol("nevt_round_restart");
const MIDGAME_RESTART: u64 = symbol("nevt_match_midgame_restart_request");
const MATCH_RESTART: u64 = symbol("nevt_match_restart_request");
const SCORE_BLUE: u64 = symbol("nevt_increment_score_blue");
const SCORE_ORANGE: u64 = symbol("nevt_increment_score_red");
const START_SCORE_BLUE: u64 = symbol("nevt_update_initial_blue_score");
const START_SCORE_ORANGE: u64 = symbol("nevt_update_initial_red_score");
const ROUND_TIME: u64 = symbol("nevt_update_round_time");

const ARENA: [u64; 9] = [FORCE_END_ROUND, FORCE_START_ROUND, MIDGAME_RESTART, MATCH_RESTART, SCORE_BLUE, SCORE_ORANGE, START_SCORE_BLUE, START_SCORE_ORANGE, ROUND_TIME];

/// Combat's rules put the players back this long after `nevt_round_restart`, the arena's at once.
const COMBAT_RESTART_DELAY: Duration = Duration::from_secs(4);

impl Session {
    /// An event the game's own rules listen to, sent by a script. It is answered when all scripts have run.
    pub(super) fn request(&mut self, name: u64) {
        self.hear_of_match_end(name);
        if let Some(fixtures) = self.fixtures.as_mut().filter(|_| name == ROUND_RESTART && !self.scripts.silent) {
            fixtures.new_round = true;
        }
        let ours = if self.arena_level { ARENA.contains(&name) } else { crate::engine::combat::REQUESTS.contains(&name) };
        if !self.scripts.silent && (ours || name == ROUND_RESTART) && (self.arena_level || self.combat.is_some()) {
            if self.scripts.requests.len() < MOST_REQUESTS {
                self.scripts.requests.push(name);
            } else {
                script_gate::event_dropped();
            }
        }
    }

    pub(super) fn answer_request(&mut self, name: u64) {
        debug!(lobby = %self.info.lobby, name = format_args!("{name:016x}"), "a script asks the match's rules");
        if name == ROUND_RESTART {
            let delay = if self.arena_level { Duration::ZERO } else { COMBAT_RESTART_DELAY };
            self.scripts.players_back = Some(Instant::now() + delay);
            return;
        }
        if let Some(c) = self.combat.as_mut() {
            let outs = c.request(name);
            self.combat_outs(outs);
            return;
        }
        let a = &mut self.arena;
        let f = a.tick + 1;
        let waiting = a.private && a.phase == Phase::Waiting;
        match name {
            FORCE_END_ROUND if a.phase != Phase::Over => a.time_up(f),
            FORCE_START_ROUND => a.force_start(f),
            MIDGAME_RESTART if a.private => {
                a.paused = false;
                a.resume = 0.0;
                a.private_restart(f, false);
            }
            MATCH_RESTART if a.private && (a.state == ST_MATCH_END[3] || a.state == ST_MATCH_END[5]) => a.private_restart(f, true),
            SCORE_BLUE | SCORE_ORANGE if a.phase == Phase::Playing && a.state == ST_PLAYING => {
                a.end_disc();
                a.goal(a.tick, name == SCORE_BLUE, a.last_goal.map_or(0, |g| g.points));
                self.decide_by_score();
            }
            START_SCORE_BLUE if waiting => self.update_rule(2),
            START_SCORE_ORANGE if waiting => self.update_rule(3),
            ROUND_TIME if waiting => self.update_rule(0),
            _ => {}
        }
    }

    fn update_rule(&mut self, row: usize) {
        self.apply_rule(row);
        self.send_event(EV_SETTING_CHANGED, MOD_MATCH);
    }

    /// The engine's "reset game", once `nevt_round_restart` has waited long enough.
    pub(super) fn players_back(&mut self) {
        if self.scripts.players_back.is_some_and(|t| Instant::now() >= t) {
            self.scripts.players_back = None;
            self.send_event(EV_REALLY_RESTART, u64::MAX);
        }
    }
}
