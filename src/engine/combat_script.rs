//! What the game's own program does beside a combat map's rules script: it counts damage, kills and the time on the
//! objective, sends everybody the numbers, and gives the awards. When a round runs, who won and when the match is over is
//! the script's word. Without the shared variable of the match's state a map is in play from its first frame.

use echo_script::symbol;

use super::*;
/// After a stall no more than this counts.
const LONGEST_FRAME: f32 = 1.0;

#[derive(Default)]
pub struct State {
    ran: Option<Instant>,
    /// A round has begun in this match.
    began: bool,
    playing: bool,
    pub over: bool,
    winner: Option<u8>,
}

impl Session {
    /// A combat match that the map's own scripts run.
    pub(in crate::engine::session) fn combat_script(&self) -> bool {
        self.scripts.on && self.combat.is_none() && self.kind().is(Kind::COMBAT)
    }

    /// The team that won, and whether the map has a capture point.
    pub(in crate::engine::session) fn combat_script_result(&self) -> (Option<u8>, bool) {
        (self.scripts.state.combat.winner, self.scripts.state.capture.is_there())
    }

    /// An event a script sends to the server too.
    pub(super) fn hear_of_match_end(&mut self, name: u64) {
        let (facts, own) = (&self.script_match, &mut self.scripts.state.combat);
        if let Some(team) = facts.won_by.and_then(|won| won.iter().position(|n| *n == name)) {
            own.winner = Some(team as u8);
        } else if facts.over_event == Some(name) {
            own.over = true;
        } else if facts.restart_event == Some(name) {
            *own = State::default();
        }
    }

    pub(in crate::engine::session) fn scripts_objective_at(&self, at: [f32; 3]) -> bool {
        self.scripts.state.capture.holds(at) || self.scripts.state.payload.is_near(at)
    }

    pub(super) fn follow_combat_script(&mut self) {
        if !self.combat_script() || self.scripts.silent {
            return;
        }
        let now = self.scripts.now();
        let own = &mut self.scripts.state.combat;
        let dt = own.ran.replace(now).map_or(0.0, |ran| now.saturating_duration_since(ran).as_secs_f32().min(LONGEST_FRAME));
        let playing = self.script_match.plays.as_ref().map_or(!own.over, |plays| plays.holds(self.scripts.vars.values()));
        if playing && !own.playing {
            (own.began, own.over, own.winner) = (true, false, None);
        }
        if !own.began {
            self.gear.credits.clear();
            return;
        }
        let stopped = std::mem::replace(&mut own.playing, playing) && !playing;
        let over = own.over;
        self.count_combat(playing, self.scripts.state.capture.owner(), dt, now);
        if stopped {
            self.send_combat_stats();
        } else if !over {
            self.send_combat_stats_in_time(dt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::match_with;
    use super::*;
    use crate::engine::gear::Credit;
    use crate::engine::match_facts::MatchFacts;

    const GAME_WIN: [u64; 2] = [symbol("nevt_cbt_game_win_blue"), symbol("nevt_cbt_game_win_orange")];
    const GAME_OVER: u64 = symbol("nevt_game_over");
    const GAME_RESTART: u64 = symbol("nevt_game_restart");

    fn facts() -> Arc<MatchFacts> {
        Arc::new(MatchFacts { won_by: Some(GAME_WIN), over_event: Some(GAME_OVER), restart_event: Some(GAME_RESTART), ..MatchFacts::default() })
    }

    /// Guards the agreement of server and players: a real game leaves on the event, whoever won and whatever kind of match
    /// it is. Bug: a private match, and one that nobody had won, went on without its players.
    #[test]
    fn a_match_ends_when_its_script_sends_everybody_to_the_lobby() {
        let hash = |name: u64| serde_json::json!({"s": format!("{name:016x}")});
        let program = serde_json::json!({
            "program": 1, "name": "home", "threads": 4, "vars": [], "functions": [], "values": [],
            "starts": [{"on": "start", "step": 0}],
            "steps": [
                {"id": "1", "do": "While", "next": [1]},
                {"id": "2", "do": "R15NetSendEventNode", "in": {"name": hash(EV_RETURN_TO_LOBBY), "peer": hash(0), "teamid": {"i": -1}}, "next": []}]});
        let level = crate::engine::map_file::tests::custom_map("mpl_combat_home_test", Some(program), |json| {
            json["modes"] = serde_json::json!([{"gametypes": ["echo_combat", "echo_combat_private", "echo_arena", "echo_arena_private"], "flow": "scripts"}]);
        });
        let ends = |mode: &str, over: bool| {
            let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol(mode), level }, 1);
            let players = std::mem::take(&mut match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]).peers);
            for (a, p) in players {
                s.slot_addr[p.slot.unwrap()] = Some(a);
                s.peers.insert(a, p);
            }
            for _ in 0..17 * frame_hz() {
                s.next_script_frame();
                s.scripts.state.combat.over = over;
            }
            assert!(s.scripts.on);
            s.closing()
        };
        assert!(ends("echo_combat", true));
        assert!(ends("echo_combat", false), "nobody has won yet, but all leave");
        assert!(ends("echo_combat_private", true));
        assert!(ends("echo_arena", false), "a gamemode of its own, neither the arena's rules nor combat's");
        assert!(ends("echo_arena_private", false));
    }

    /// Guards the players' accounts: by scripts the game's own levels give wins and XP as by the built-in rules, and a custom
    /// map gives none unless the host allows it.
    #[test]
    fn combat_by_scripts_gives_xp_on_the_games_own_levels_only() {
        let xp_and_wins = |level: u64| {
            let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
            (s.info.mode, s.info.level, s.arena_level, s.combat) = (symbol("echo_combat"), level, false, None);
            s.scripts.on = true;
            s.script_match = facts();
            let begin = Instant::now();
            for tenths in 0..100 {
                s.scripts.clock = Some(begin + Duration::from_millis(100 * tenths));
                s.follow_combat_script();
            }
            s.hear_of_match_end(GAME_WIN[1]);
            s.hear_of_match_end(GAME_OVER);
            s.give_rewards();
            let sent = s.fleet_out.iter().filter_map(|e| match &e.message {
                Some(Em::UserServerProfileUpdateRequest(m)) => Some(m.payload.clone()),
                _ => None,
            });
            let sent: Vec<String> = sent.collect();
            (sent.iter().filter(|p| p.contains("\"XP\"")).count(), sent.iter().filter(|p| p.contains("\"CombatWins\"")).count())
        };
        for name in ["mpl_combat_dyson", "mpl_combat_combustion", "mpl_combat_fission", "mpl_combat_gauss"] {
            assert_eq!(xp_and_wins(symbol(name)), (2, 1), "{name}");
        }
        assert_eq!(xp_and_wins(symbol("mpl_combat_not_the_games")), (0, 0));
    }

    /// What the backend and the players get in `minutes` from a script that says "won, over, rewards, rewards, again" every
    /// `pause` seconds: reports for accounts, award messages, matches it began again.
    fn greedy_match(level: u64, mode: &str, pause: f32, minutes: u64) -> (usize, usize, usize) {
        let step = |id: usize, what: &str, inputs: serde_json::Value| serde_json::json!({"id": format!("{id:x}"), "do": what, "in": inputs, "next": [id]});
        let hash = |name: &str| serde_json::json!({"s": format!("{:016x}", symbol(name))});
        let tell = |id: usize, name: &str| step(id, "R15NetSendEventNode", serde_json::json!({"name": hash(name), "peer": {"x": 0}, "teamid": {"i": -1}}));
        let mut steps = vec![
            serde_json::json!({"id": "1", "do": "While", "next": [1]}),
            step(2, "DelayNode", serde_json::json!({"time": {"r": pause}})),
            tell(3, "nevt_cbt_game_win_blue"),
            tell(4, "nevt_game_over"),
            // The server hears of both after the frame.
            step(5, "DelayNode", serde_json::json!({"time": {"r": 0.05}})),
            step(6, "R15NetProcessPostMatchRewardsNode", serde_json::json!({})),
            step(7, "R15NetProcessPostMatchRewardsNode", serde_json::json!({})),
            tell(8, "nevt_game_restart"),
        ];
        steps[7]["next"] = serde_json::json!([]);
        let program = serde_json::json!({
            "program": 1, "name": "greedy", "threads": 8, "vars": [], "functions": [], "starts": [{"on": "start", "step": 0}], "steps": steps,
            "values": [["ask", "R15NetPeerExpression", "selfandallpeers", {}]], "needs": ["R15NetPeerExpression"]});
        let map = crate::engine::map_file::tests::custom_map("mpl_combat_greedy", Some(program), |json| {
            json["modes"] = serde_json::json!([{"gametypes": ["echo_combat", "echo_combat_private"], "flow": "scripts"}]);
        });
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol(mode), level: map }, 1);
        for (a, p) in std::mem::take(&mut match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]).peers) {
            s.slot_addr[p.slot.unwrap()] = Some(a);
            s.peers.insert(a, p);
        }
        s.info.level = level;
        let (mut reports, mut awards, mut again) = (0, 0, 0);
        for _ in 0..minutes * 60 * frame_hz() {
            s.next_script_frame();
            reports += s.fleet_out.drain(..).filter(|e| matches!(&e.message, Some(Em::UserServerProfileUpdateRequest(_)))).count();
            for p in s.peers.values_mut() {
                let sent = p.t.queued_reliable.drain(..).fold((0, 0), |(a, r), m| (a + usize::from(m.0 == msg::TOP_AWARDS), r + usize::from(m.1.starts_with(&GAME_RESTART.to_le_bytes()))));
                (awards, again) = (awards + sent.0, again + sent.1);
                p.t.queued_mailbox.clear();
            }
            if !s.scripts.on || s.closing() {
                break;
            }
        }
        (reports, awards, again)
    }

    /// Guards the players' accounts against a script that asks for rewards all the time: in a public match they come once,
    /// in a private one again for each rematch of more than a minute, and on a custom map never.
    #[test]
    fn a_greedy_script_gets_no_more_rewards_than_matches() {
        let (dyson, custom) = (symbol("mpl_combat_dyson"), symbol("mpl_combat_greedy"));
        let (reports, awards, again) = greedy_match(dyson, "echo_combat", 12.0, 60);
        assert_eq!((reports, awards), (2, 2), "one for each player");
        assert!(again > 500, "it went on asking: {again}");
        assert_eq!(greedy_match(dyson, "echo_combat_private", 12.0, 60).0, 2, "rematches every 12 s");
        let (reports, awards, again) = greedy_match(dyson, "echo_combat_private", 70.0, 60);
        assert!(again > 90 && (reports, awards) == (again, again), "{reports} reports, {awards} award messages in {again}");
        for mode in ["echo_combat", "echo_combat_private"] {
            let (reports, awards, _) = greedy_match(custom, mode, 70.0, 60);
            assert!(reports == 0 && awards > 0, "{mode}: the awards are only shown");
        }
    }

    /// Alone, because the switch is the whole server's.
    #[test]
    #[ignore = "switches rewards on custom maps on for every test beside it"]
    fn the_hosts_switch_gives_rewards_on_custom_maps() {
        let custom = symbol("mpl_combat_greedy");
        let off = greedy_match(custom, "echo_combat", 12.0, 1);
        set_custom_map_rewards(true);
        let on = greedy_match(custom, "echo_combat", 12.0, 1);
        set_custom_map_rewards(false);
        println!("off {off:?}, on {on:?}");
        assert!(off.0 == 0 && on.0 > 0);
    }

    /// Guards the scoreboard and the awards of combat by a map's own scripts: nobody counted or sent anything there.
    #[test]
    fn a_combat_match_by_scripts_counts_sends_and_rewards() {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        (s.info.mode, s.arena_level, s.combat) = (symbol("echo_combat"), false, None);
        s.scripts.on = true;
        s.script_match = facts();
        let [blue, orange] = [0, 1].map(|slot| s.slot_addr[slot].unwrap());
        let begin = Instant::now();
        let mut at = 0;
        let mut play = |s: &mut Session, tenths: u64| {
            for _ in 0..tenths {
                at += 100;
                s.scripts.clock = Some(begin + Duration::from_millis(at));
                s.follow_combat_script();
            }
        };
        let sent = |s: &Session, ty: u64| s.peers[&blue].t.queued_reliable.iter().filter(|m| m.0 == ty).count();

        play(&mut s, 1);
        s.gear.credits.push(Credit::Damage { by: Some(blue), victim: orange, amount: 40.0 });
        s.gear.credits.push(Credit::Kill { by: Some(blue), victim: orange, head: false });
        play(&mut s, 28);
        assert_eq!(sent(&s, msg::STAT_UPDATE), 0);
        play(&mut s, 3);
        assert_eq!(sent(&s, msg::STAT_UPDATE), 2, "one for each player every 3 s");
        let (killer, victim) = (s.peers[&blue].cstats, s.peers[&orange].cstats);
        assert_eq!((killer.damage, killer.kills, victim.deaths), (40.0, 1, 1));
        assert!((killer.played - 3.1).abs() < 0.01);
        assert!(s.gear.credits.is_empty());

        assert!(!s.match_over());
        s.hear_of_match_end(GAME_WIN[0]);
        s.hear_of_match_end(GAME_OVER);
        assert!(s.match_over());
        assert_eq!(s.combat_script_result(), (Some(TEAM_BLUE), false));
        play(&mut s, 50);
        assert_eq!(sent(&s, msg::STAT_UPDATE), 4, "the last numbers, once");
        s.give_rewards();
        s.give_rewards();
        assert_eq!(sent(&s, msg::TOP_AWARDS), 1);
        s.hear_of_match_end(GAME_RESTART);
        assert!(!s.match_over());
    }
}
