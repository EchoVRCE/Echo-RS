//! A match that a map's own scripts run. What of it the server passes on or keeps to is in the map file (`match`,
//! `match_facts`): who may take the disc and when, the score, the clock, the end. The scripts decide all of it; the rest
//! of this server (awards, accounts, the session API, replays) reads it from `Arena`, so it is copied there.

use echo_script::{Event, Value, symbol};

use super::*;
use crate::engine::match_facts::Condition;

const SETTING_CHANGED: u64 = symbol("OnServerUISettingChanged");
const ANY_SETTING_CHANGED: u64 = symbol("delegate_onuisettingschanged");
/// A private session goes on with the next match. The state is the script's to write, so this keeps a hostile one from
/// ending a match in every other frame.
const BETWEEN_REWARDS: Duration = Duration::from_secs(60);

impl Session {
    fn holds(&self, condition: &Option<Condition>) -> Option<bool> {
        condition.as_ref().map(|c| c.holds(self.scripts.vars.values()))
    }

    pub(in crate::engine::session) fn script_waits(&self) -> bool {
        self.holds(&self.script_match.waits) == Some(true)
    }

    /// Goals count in no other state.
    pub(in crate::engine::session) fn script_plays(&self) -> bool {
        self.holds(&self.script_match.plays).unwrap_or_else(|| !self.script_waits())
    }

    /// Whether players may take the disc.
    pub(in crate::engine::session) fn disc_free(&self) -> bool {
        let a = &self.arena;
        if self.scripts.silent {
            return a.disc_free();
        }
        let free = match &self.script_match.disc {
            Some(lock) => a.frozen.is_none() && (a.disc_loose || !lock.when.holds(self.scripts.vars.values())),
            // By the server's own rules.
            None if !self.scripts.on || self.arena_level || self.combat.is_some() => a.disc_free(),
            None => a.frozen.is_none(),
        };
        free && !self.disc_out_of_reach()
    }

    /// As by the built-in rules, players may still take the disc after time ran out, until the scripts put it back.
    fn follow_disc_lock(&mut self) {
        let Some(lock) = &self.script_match.disc else { return };
        let values = self.scripts.vars.values();
        let now = (lock.when.holds(values), lock.loose_after.as_ref().is_some_and(|loose| loose.holds(values)));
        let (was_locked, was_loose) = std::mem::replace(&mut self.scripts.state.own.disc_was, now);
        if !now.0 {
            self.arena.disc_loose = false;
        } else if !was_locked {
            self.arena.disc_loose = was_loose && self.arena.frozen.is_none();
        }
    }

    /// The server holds a scored disc only until the scripts have heard of the goal. If they play on and leave it there,
    /// it flies on, as on a map whose scripts count no points.
    fn let_scored_disc_go(&mut self) {
        self.arena.scored_runs = self.arena.scored_runs.saturating_sub(1);
        let locked = self.script_match.disc.as_ref().is_some_and(|lock| lock.when.holds(self.scripts.vars.values()));
        if self.arena.frozen.is_none() || self.arena.scored_runs > 0 || locked || !self.script_plays() || self.disc_out_of_reach() {
            return;
        }
        let (speed, spin) = self.arena.scored_with;
        self.throw_disc(speed, spin);
        self.arena.disc_live = true;
    }

    pub(in crate::engine::session) fn script_over(&self) -> bool {
        self.scripts.state.combat.over || self.holds(&self.script_match.over) == Some(true)
    }

    pub(super) fn may_reward_again(&self, last: Instant) -> bool {
        self.kind().is(Kind::PRIVATE) && self.scripts.now().duration_since(last) >= BETWEEN_REWARDS
    }

    /// The scripts give the points.
    pub(in crate::engine::session) fn tell_scripts_of_goal(&mut self, blue_scored: bool) {
        self.scripts.state.discs.goal_told_in = Some(self.scripts.frames);
        if let Some([blue, orange]) = self.script_match.goal_for {
            self.tell_scripts(Event::new(if blue_scored { blue } else { orange }, Event::NOBODY));
        }
    }

    /// Row `i` of the RULES screen was changed.
    pub(in crate::engine::session) fn tell_scripts_of_rule(&mut self, i: usize) {
        self.give_rule_to_scripts(i);
        if let Some(map) = &mut self.scripts.map {
            map.call(SETTING_CHANGED, &[Value::Symbol(RULES[i].var)]);
        }
        self.tell_scripts(Event::new(ANY_SETTING_CHANGED, Event::NOBODY));
    }

    /// A variable the map file leaves to the scripts has the value there alone: what they write later holds, for late joiners
    /// too. The screen's others are the server's.
    fn give_rule_to_scripts(&mut self, i: usize) {
        let (key, value) = (RULES[i].var, self.arena.rules.s1_value(i));
        if let Some(old) = self.scripts.vars.get(key) {
            self.scripts.vars.put(key, value.resolve(old), u64::MAX);
            self.arena.vars1.retain(|(k, _)| *k != key);
        } else {
            self.arena.set_var1(key, value);
        }
    }

    /// A script may have changed a rule of its own since: the next press counts from there.
    pub(in crate::engine::session) fn take_rule_of_scripts(&mut self, i: usize) {
        if let Some(now) = self.scripts.vars.get(RULES[i].var) {
            let value = if RULES[i].boolean { i32::from(now as u8 != 0) } else { now as i32 };
            self.arena.rules.set(i, value);
        }
    }

    /// The host's own rules for private matches, before the scripts' first frame.
    pub(super) fn begin_with_host_rules(&mut self) {
        if self.script_points && self.arena.private {
            for (i, rule) in RULES.iter().enumerate() {
                // Where the file begins with the map's own value, the stock one may be the host's choice.
                let value = self.arena.rules.s1_value(i);
                let in_file = self.scripts.vars.start_of(rule.var).is_none_or(|start| value.resolve(start) == start);
                if self.arena.rules.v[i] != rule.default || !in_file {
                    self.give_rule_to_scripts(i);
                }
            }
        }
    }

    /// Before each match the script goes back to the values of the game's balance file, which has only some of the host's
    /// rules. The players' changes end with the match, as in the original: their games' RULES screens go back too.
    fn begin_rules_screen(&mut self) {
        let waits = self.arena.private && self.holds(&self.script_match.rules_screen) == Some(true);
        let own = &mut self.scripts.state.own;
        if std::mem::replace(&mut own.knows_rules, waits) || !waits {
            return;
        }
        let another_match = std::mem::replace(&mut own.had_rules_screen, true);
        for (i, rule) in RULES.iter().enumerate() {
            let start = self.private_defaults.v[i];
            let taken_back = another_match && self.arena.rules.set(i, start);
            let now = self.arena.rules.v[i];
            // A script's own variable changes by the players' choice alone.
            if taken_back || now != start || now != rule.default && self.scripts.vars.get(rule.var).is_none() {
                self.tell_scripts_of_rule(i);
            }
        }
        if another_match {
            for p in self.peers.values_mut() {
                p.rep.clear();
            }
        }
    }

    pub(super) fn follow_script_match(&mut self) {
        if self.scripts.silent {
            return;
        }
        self.follow_disc_lock();
        if !self.script_points {
            return;
        }
        let plays = self.script_plays();
        let (shown, values) = (&self.script_match.shown, self.scripts.vars.values());
        let raw = |place: usize| values.get(place).copied().unwrap_or(0);
        let a = &mut self.arena;
        a.state = shown.state.map_or(a.state, raw);
        let rounds_played = shown.rounds_played.map_or(0, |place| raw(place) as u32);
        let mut launch_due = rounds_played != a.total_rounds;
        a.total_rounds = rounds_played;
        if let Some(place) = shown.clock {
            let clock = f32::from_bits(raw(place) as u32);
            // It only goes up when a round is set up.
            launch_due |= clock > a.clock;
            if clock > a.clock || a.last_goal.is_none() && !plays {
                a.round_clock = clock;
            }
            a.clock = clock;
        }
        // The original counts a goal's time from here (`CR15NetGameplay::MainLoopEnterCB`), a frame before `plays`.
        let play_begins = plays || shown.state.is_some_and(|place| raw(place) == msg::ST_MAIN_LOOP_ENTER);
        // Play that stops is followed by a launch after a goal and before a round, not after a pause.
        if !play_begins && (self.scripts.state.discs.goal_told_in.take().is_some() || launch_due) {
            a.play_began = None;
        }
        let launched = play_begins && a.play_began.is_none();
        if launched {
            a.play_began = Some(Instant::now());
        }
        [a.blue, a.red] = shown.score.map(|place| raw(place) as u32);
        [a.blue_rounds, a.red_rounds] = shown.rounds.map_or([0; 2], |rounds| rounds.map(|place| raw(place) as u32));
        if launched {
            let between_teams = self.disc_home_set() == 2;
            let a = &mut self.arena;
            a.joust_open = between_teams;
            if a.server_disc {
                // The scripts may have put it anywhere.
                a.joust_open &= (a.server_disc_pos().2 - a.spawn_place(2).2).abs() <= JOUST_ZONE_MM;
                a.last_disc = None;
            }
        }
        let over = self.script_over();
        if over && self.arena.phase != Phase::Over {
            self.arena.phase = Phase::Over;
            self.arena.end_disc();
            self.send_stats();
            self.give_rewards();
        } else if !over && self.arena.phase == Phase::Over {
            self.arena.phase = Phase::Playing;
            self.arena.disc_loose = false;
        } else if self.arena.phase == Phase::Waiting && plays {
            self.arena.phase = Phase::Playing;
        }
        if !over && (self.arena.private || !self.script_waits()) {
            self.send_stats_every_3_s();
        }
        if !over {
            self.let_scored_disc_go();
        }
        self.begin_rules_screen();
    }

    /// These fill the scoreboard. In the original the program sends them; the script does so only after it has reset them.
    fn send_stats_every_3_s(&mut self) {
        let now = self.scripts.now();
        let asked = self.arena.stats_soon == 1;
        self.arena.stats_soon = self.arena.stats_soon.saturating_sub(1);
        if asked || self.scripts.stats_due.is_none_or(|due| now >= due) {
            self.scripts.stats_due = Some(now + Duration::from_secs(3));
            self.send_stats();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::super::server_mute_tests::{disc_state, grab, joined_peer};
    use super::*;
    use crate::engine::map_file::tests::custom_map;
    use crate::engine::msg::ST_MATCH_END;

    const SCORE_BLUE: u64 = symbol("nevt_increment_score_blue");
    const SCORE_ORANGE: u64 = symbol("nevt_increment_score_red");

    const HEARD: u64 = 0x77;
    const SHOWN: u64 = 0x78;

    /// Two players in a private match that a program with the number of the arena's rules script runs. Its one function
    /// sends `HEARD`. At the celebration it sends `SHOWN` and waits, as the game's own result does.
    fn private_match(name: &str) -> Session {
        match_of(name, "echo_arena_private")
    }

    fn match_of(name: &str, gametype: &str) -> Session {
        match_with(name, gametype, |_| {})
    }

    fn match_with(name: &str, gametype: &str, change: impl FnOnce(&mut serde_json::Value)) -> Session {
        let send = |id: &str, event: u64, next: &[u32]| {
            json!({"id": id, "do": "R15NetSendEventNode", "in": {"name": {"s": format!("{event:016x}")}, "peer": {"s": "0000000000000000"}, "teamid": {"i": -1}}, "next": next})
        };
        let hash = |name: &str| format!("{:016x}", symbol(name));
        let program = json!({
            "program": 1, "name": "rules", "threads": 2, "vars": [], "values": [],
            "starts": [{"on": "event", "event": hash("evt_mpl_start_postmatch_celebration"), "step": 1, "limit": {"i": 1}}],
            "functions": [{"hash": format!("{SETTING_CHANGED:016x}"), "step": 0}],
            "steps": [send("1", HEARD, &[]), send("2", SHOWN, &[2]),
                {"id": "3", "do": "WaitForEvent", "in": {"event": {"s": hash("evt_on_teleport_finished")}}, "next": []}]});
        let level = custom_map(name, Some(program), |json| {
            json["modes"] = json!([{"gametypes": [gametype], "flow": "scripts"}]);
            json["scripts"]["programs"][0]["from"] = json!({"script": format!("{:016x}", msg::MOD_MATCH), "changed": true});
            change(json);
        });
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol(gametype), level }, 1);
        assert!(s.script_points && !s.arena_level);
        for slot in 0..2 {
            let a: SocketAddr = format!("10.0.5.{}:1", slot + 1).parse().unwrap();
            let mut p = joined_peer(Uuid::from_u128(slot as u128 + 1));
            (p.slot, p.team, p.generation, p.xpid) = (Some(slot), slot as u8, Some(0), Some([4, slot as u64 + 1]));
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
        }
        s
    }

    fn set(s: &mut Session, key: u64, bits: u64) {
        s.scripts.vars.put(key, bits, u64::MAX);
        assert_eq!(s.scripts.vars.get(key), Some(bits), "{key:016x} is a variable of the file");
    }

    /// Guards goals on maps with the arena's rules script: it alone gives the points, so it has to hear of each goal.
    #[test]
    fn a_goal_is_told_to_the_rules_script_once() {
        let mut s = private_match("arena_script_goal");
        s.arena.tracker.sample(1, None, 0, TEAM_BLUE, [0, 0, 30_000], Some(true), false);
        assert!(!s.goal_takes(1, [0; 3]), "not in play");
        s.scripts.state.objective = Default::default();
        s.told_to_scripts();
        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        assert!(s.goal_takes(1, [0; 3]));
        s.score_goal(1, [0, 0, 36_000], 0, Some(TEAM_BLUE), true);
        assert!(!s.goal_takes(1, [0; 3]), "until the script opens it");
        let told = s.told_to_scripts();
        let times = |name| told.iter().filter(|e| e.name == name).count();
        assert_eq!((times(SCORE_BLUE), times(SCORE_ORANGE)), (1, 0));
        assert_eq!(s.arena.blue, 0, "the points are the script's to give");
    }

    /// Guards what the announcer's script says about play: the scripts never heard of a save, a steal, an interception, a
    /// clear, a disc picked up or a punch, and stuns weren't counted.
    #[test]
    fn what_the_engine_notices_is_told_to_scripts() {
        let mut s = private_match("arena_script_notices");
        let puncher: SocketAddr = "10.0.5.1:1".parse().unwrap();
        let play = |s: &mut Session| {
            let tracker = &mut s.arena.tracker;
            tracker.credits = vec![(0, Stat::Saves), (1, Stat::Steals), (0, Stat::Interceptions), (1, Stat::Catches)];
            tracker.clears = vec![1];
            s.apply_credits();
            s.arena.tracker.credits = vec![(1, Stat::Interceptions)];
            s.arena.tracker.pickups = vec![(1, TEAM_ORANGE)];
            s.apply_credits();
            for victim in [0, 1, 1] {
                let mut stun = [0u8; 16];
                stun[0] = victim;
                s.on_stun(puncher, &stun);
            }
            s.told_to_scripts().iter().map(|e| (e.name, e.object)).collect::<Vec<_>>()
        };
        set(&mut s, VAR_GAME_STATE, ST_ROUND_START);
        s.told_to_scripts();
        assert_eq!(play(&mut s), [], "not in play");
        assert_eq!(s.peers[&puncher].stats.get(Stat::Stuns), 0);

        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        let names = [
            "nevt_orange_cleared_disc",
            "nevt_player_save",
            "nevt_disc_stolen",
            "nevt_blue_intercepted",
            "nevt_orange_gains_possession",
            "nevt_player_punched",
        ];
        assert_eq!(play(&mut s), names.map(|name| (symbol(name), Event::NOBODY)));
        assert_eq!(s.peers[&puncher].stats.get(Stat::Stuns), 1, "neither himself nor the same punch twice");
    }

    /// Guards the announcer's and the scoreboard's scripts: they wait for the disc to come where a goal gives other points.
    #[test]
    fn the_disc_says_when_it_counts_differently() {
        // The arena's own zones: 8 m around a goal, and 250 m, which is everywhere else.
        let mut s = match_with("arena_script_zones", "echo_arena_private", |json| {
            for goal in json["places"]["goals"].as_array_mut().unwrap() {
                goal["zones_from_m"] = json!([8, 250]);
            }
        });
        let changed = |s: &mut Session| {
            let disc = s.map.as_ref().unwrap().disc().unwrap();
            let told = s.told_to_scripts();
            let zones: Vec<_> = told.iter().filter(|e| e.name == symbol("delegate_OnPointScoreZoneChanged")).collect();
            assert!(zones.iter().all(|e| (e.object, e.module) == (disc, symbol("R14Flag"))));
            zones.len()
        };
        let mut stamp = 0;
        throws(&mut s, 0, 0, 1000, &mut stamp);
        changed(&mut s);
        assert_eq!(changed(&mut s), 0, "it stays");
        throws(&mut s, 0, 34_000, 34_500, &mut stamp);
        assert_eq!(changed(&mut s), 1, "near one goal, as far from the other as before");
        assert_eq!(changed(&mut s), 0);
    }

    /// Slot `shooter` has the disc in his hand at `from` (mm along z) and throws it 15 m/s toward `to`, as his game sends it.
    fn throws(s: &mut Session, shooter: u16, from: i32, to: i32, stamp: &mut u32) {
        let addr = s.slot_addr[usize::from(shooter)].unwrap();
        (s.arena.server_disc, s.arena.granted, s.arena.disc_resets) = (false, shooter.into(), 0);
        let way = (to - from).signum();
        let carried = (0..4).map(|k| (from + way * 20 * k, 2u8));
        let flown = (1..=(to - from).abs() / 500).map(|k| (from + way * (60 + 500 * k), 0u8));
        for (at, hand) in carried.chain(flown) {
            *stamp += 33_333;
            let mut state = disc_state(shooter, at, *stamp);
            state[25] = hand;
            s.on_mailbox(addr, PHYSICS, 7, &state);
        }
    }

    /// Bugs: an own goal gave 2 points from anywhere, without speed or distance, and a goal's time was the round's instead
    /// of the time since the launch. In the original both rules of a match, its own and a map's, give the same.
    #[test]
    fn a_goal_is_shown_alike_by_script_and_built_in() {
        let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs)).unwrap();
        let begin = |mut s: Session| {
            let mate: SocketAddr = "10.0.5.3:1".parse().unwrap();
            for (slot, team, addr) in [(0, TEAM_BLUE, "10.0.5.1:1".parse().unwrap()), (1, TEAM_ORANGE, "10.0.5.2:1".parse().unwrap()), (2, TEAM_BLUE, mate)] {
                let mut p = joined_peer(Uuid::from_u128(slot as u128 + 1));
                (p.slot, p.team, p.generation) = (Some(slot), team, Some(0));
                s.slot_addr[slot] = Some(addr);
                s.peers.insert(addr, p);
            }
            s.arena.rules.set(rules::ROW_SELF_GOALING, 1);
            s.started = ago(1_000);
            s
        };
        let built_in = Session::new(SessionInfo { lobby: Uuid::nil(), mode: MODE_ARENA_PRIVATE, level: LEVEL_ARENA }, 1);
        let both = [begin(built_in), begin(private_match("arena_script_goal_fields"))].map(|mut s| {
            let mut stamp = 0;
            let mut told = Vec::new();
            // The pass before the shot, the shot, where it goes, seconds from the launch, and whether there is a pause.
            let shots = [(None, 20_000, 38_000, 20, false), (None, 30_500, 38_000, 7, true), (None, -20_000, -38_000, 0, false), (None, -30_500, -38_000, 3, false), (Some(2), 20_000, 38_000, 9, false)];
            for (pass, from, to, after, pause) in shots {
                if s.script_points {
                    set(&mut s, VAR_GAME_STATE, msg::ST_GOAL[1]);
                    s.next_script_frame();
                    s.arena.frozen = None;
                    set(&mut s, VAR_GAME_STATE, ST_PLAYING);
                    s.next_script_frame();
                    assert!(s.arena.play_began.is_some_and(|t| t.elapsed().as_secs() < 1), "launched");
                } else {
                    (s.arena.frozen, s.arena.phase, s.arena.goals_armed) = (None, Phase::Playing, true);
                }
                s.arena.play_began = Some(ago(after));
                if pause && s.script_points {
                    for state in [msg::ST_ROUND_START, ST_PLAYING] {
                        set(&mut s, VAR_GAME_STATE, state);
                        s.next_script_frame();
                    }
                }
                s.open_goals();
                if let Some(mate) = pass {
                    throws(&mut s, mate, 15_000, 18_000, &mut stamp);
                }
                throws(&mut s, 0, from, to, &mut stamp);
                let mail = &s.peers[&s.slot_addr[1].unwrap()].t.queued_reliable;
                let rec = mail.iter().rfind(|m| m.0 == POST_SCORE).expect("told").1.clone();
                let number = |at: usize| f32::from_le_bytes(rec[at..at + 4].try_into().unwrap());
                assert!((number(24) - after as f32).abs() < 1.0, "{} s after the launch, not {after}", number(24));
                let stats = [0, 1, 2].map(|slot| {
                    let stats = &s.peers[&s.slot_addr[slot].unwrap()].stats;
                    [Stat::Goals, Stat::Points, Stat::Assists, Stat::ShotsOnGoal, Stat::Passes, Stat::Catches].map(|stat| stats.get(stat))
                });
                told.push((rec[..14].to_vec(), number(16), number(20), stats));
            }
            told
        });
        assert_eq!(both[0], both[1]);
        // Team, points and goal type; the assist.
        let short: Vec<_> = both[0].iter().map(|(rec, ..)| (rec[0], rec[2], rec[4], rec[10])).collect();
        assert_eq!(short, [(0, 3, 3, 0xff), (0, 2, 2, 0xff), (1, 3, 10, 0xff), (1, 2, 10, 0xff), (0, 3, 3, 2)]);
        for ((_, speed, distance, _), far) in both[0].iter().zip([16.0, 5.5, 16.0, 5.5, 16.0]) {
            assert!((speed - 15.0).abs() < 0.1 && (distance - far).abs() < 0.2, "{speed} m/s, {distance} m");
        }
    }

    /// Bug: by a map's scripts no launch was noticed, so nobody ever won a joust.
    #[test]
    fn the_first_grab_after_a_script_s_launch_is_a_joust() {
        let mut s = private_match("arena_script_joust");
        s.next_script_frame();
        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        s.next_script_frame();
        let player = s.slot_addr[0].unwrap();
        grab(&mut s, player, 0, 1, 0, u32::MAX, false);
        assert_eq!(s.peers[&player].extra.jousts_won, 1);
    }

    /// Guards clocks that count up, pauses, and scripts that go on after a goal: none of these is a launch.
    #[test]
    fn a_launch_is_where_play_begins_after_a_goal_or_before_a_round() {
        let mut s = private_match("arena_script_launch");
        let clock = |s: &mut Session, secs: f32| set(s, msg::VAR_GAME_CLOCK, secs.to_bits().into());
        // Whether play was launched since the last call.
        let enter = |s: &mut Session, state: u64| {
            set(s, VAR_GAME_STATE, state);
            s.next_script_frame();
            std::mem::take(&mut s.arena.joust_open)
        };
        clock(&mut s, 10.0);
        assert!(!enter(&mut s, ST_ROUND_START));
        assert!(enter(&mut s, ST_PLAYING));
        clock(&mut s, 11.0);
        assert!(!enter(&mut s, ST_PLAYING), "the clock counts up");
        assert!(!enter(&mut s, ST_ROUND_START));
        assert!(!enter(&mut s, ST_PLAYING), "a pause");
        s.tell_scripts_of_goal(true);
        assert!(!enter(&mut s, ST_PLAYING), "play goes on after a goal");
        assert!(!enter(&mut s, msg::ST_GOAL[1]));
        assert!(enter(&mut s, ST_PLAYING));
        assert!(!enter(&mut s, ST_ROUND_START));
        clock(&mut s, 600.0);
        assert!(!enter(&mut s, ST_ROUND_START));
        assert!(enter(&mut s, msg::ST_MAIN_LOOP_ENTER), "the round began again");
        assert!(!enter(&mut s, ST_PLAYING), "the same launch, a frame later");
        assert!(!enter(&mut s, msg::ST_GOAL[1]));
        s.tell_scripts_of_goal(true);
        assert!(!enter(&mut s, msg::ST_GOAL[1]));
        s.put_disc([0.0, 0.0, 30.0]);
        assert!(!enter(&mut s, ST_PLAYING), "launched beside a goal: no joust");
    }

    /// Guards gamemodes the server has never heard of: by a maker's own states and by the game's own step, the disc is locked
    /// and freed, in a public match without points, clock or end. A map that says nothing never refuses a grab.
    #[test]
    fn a_makers_own_rules_lock_and_free_the_disc() {
        const PHASE: u64 = symbol("my_phase");
        let begin = |name: &str, row: Option<serde_json::Value>| {
            let program = json!({"program": 1, "name": "mine", "threads": 1, "vars": [], "values": [], "functions": [],
                "starts": [{"on": "start", "step": 0}], "steps": [{"id": "1", "do": "While", "next": []}]});
            let level = custom_map(name, Some(program), |json| {
                json["modes"] = json!([{"gametypes": ["echo_arena"], "flow": "scripts"}]);
                let phase = json!({"key": format!("{PHASE:016x}"), "type": "int", "writer": "core", "start": 0});
                json["vars"]["streams"][0].as_array_mut().unwrap().push(phase);
                if let Some(row) = row {
                    json["requires"].as_array_mut().unwrap().push("match/1".into());
                    json["match"] = json!([row]);
                }
            });
            let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level }, 1);
            assert!(!s.script_points && !s.arena_level);
            s.next_script_frame();
            s
        };
        let phase = |s: &mut Session, value: u64| {
            set(s, PHASE, value);
            s.next_script_frame();
            s.disc_free()
        };
        let key = format!("{PHASE:016x}");
        let mut s = begin("own_rules_lock", Some(json!({"locks": [{"object": "disc", "when": [{"key": key, "is_not": [2, 5]}]}]})));
        assert_eq!([0, 2, 3, 5].map(|v| phase(&mut s, v)), [false, true, false, true]);
        let mut s = begin("own_rules_silent", None);
        assert_eq!([0, 2].map(|v| phase(&mut s, v)), [true, true]);
        let known = &s.scripts.state.objects;
        let disc = known.objects.get(known.disc.unwrap()).unwrap().actor;
        s.set_priority(disc, 5.5);
        assert!(!s.disc_free(), "above a player's hand");
        s.set_priority(disc, 5.0);
        assert!(s.disc_free());
    }

    /// Bug: after a goal the next to ask had the disc in hand, through replay and launch.
    #[test]
    fn nobody_takes_the_disc_between_a_goal_and_the_launch() {
        let mut s = private_match("arena_script_disc");
        let players = [0, 1].map(|slot| s.slot_addr[slot].unwrap());
        let mut asked = [0; 2];
        // Whoever doesn't have it asks, and knows whose it is.
        let mut takes = |s: &mut Session| {
            s.possessions();
            let owner = s.disc_touches().next().map_or(u32::MAX, |e| e.owner);
            let slot = usize::from(owner == 0);
            asked[slot] += 1;
            grab(s, players[slot], slot as u32, asked[slot], slot as u32, owner, false);
            s.disc_touches().next().is_some_and(|e| e.owner == slot as u32)
        };
        let enter = |s: &mut Session, state: u64| {
            set(s, VAR_GAME_STATE, state);
            s.next_script_frame();
        };
        enter(&mut s, ST_PRE_MATCH);
        assert!(takes(&mut s), "a private match waits: free play");
        enter(&mut s, ST_ROUND_START);
        assert!(!takes(&mut s), "before the launch");
        enter(&mut s, ST_PLAYING);
        assert!(takes(&mut s));
        s.score_goal(1, [0, 0, 36_000], 0, Some(TEAM_BLUE), true);
        assert!(!takes(&mut s), "scored, and the script hasn't heard yet");
        enter(&mut s, msg::ST_GOAL[1]);
        assert!(!takes(&mut s), "in the goal");
        s.arena.take_disc();
        assert!(!takes(&mut s), "back at its place, before the launch");
        enter(&mut s, ST_PLAYING);
        assert!(takes(&mut s));
        enter(&mut s, ST_MATCH_END[1]);
        assert!(takes(&mut s), "time ran out");
        s.arena.take_disc();
        assert!(!takes(&mut s), "the next round");
    }

    /// Guards goals in a match whose rules don't know any, such as a combat match on an arena map. Bug: the disc stayed in
    /// the goal for the rest of the match, and nobody could take it.
    #[test]
    fn a_scored_disc_the_scripts_leave_alone_flies_on() {
        let mut s = private_match("own_script_goal_unheard");
        let score = |s: &mut Session| {
            set(s, VAR_GAME_STATE, ST_PLAYING);
            s.next_script_frame();
            let mut thrown: [u8; 64] = disc_state(0, 36_000, 1_000_000).try_into().unwrap();
            msg::write_disc_velocity(&mut thrown, [0.0, 0.0, 15.0]);
            (s.arena.server_disc, s.arena.holder_state) = (false, Some(thrown.to_vec()));
            s.score_goal(1, [0, 0, 36_000], 0, Some(TEAM_BLUE), true);
            s.disc_frame(false);
        };
        let second = |s: &mut Session| {
            for _ in 0..frame_hz() {
                s.next_script_frame();
                s.disc_frame(false);
            }
        };
        score(&mut s);
        assert!(!s.disc_free(), "until the scripts have heard of the goal");
        second(&mut s);
        assert!(s.disc_free() && s.arena.disc_live);
        assert_eq!(s.arena.sim.map(|disc| disc.v[2] > 10.0), Some(true), "as fast as it went in");

        set(&mut s, VAR_GAME_STATE, msg::ST_GOAL[1]);
        second(&mut s);
        assert!(s.disc_free(), "rules that stop play only now: loose until they put it back, as when time runs out");
        s.put_disc([0.0; 3]);
        assert!(!s.disc_free());
        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        second(&mut s);
        assert_eq!((s.disc_free(), s.arena.parked), (true, Some((0, 0, 0))), "and put it back");

        score(&mut s);
        set(&mut s, VAR_GAME_STATE, msg::ST_GOAL[1]);
        second(&mut s);
        assert_eq!(s.arena.frozen, Some((0, 0, 36_000)), "rules with a pause after a goal put it back themselves");
        assert!(!s.disc_free());
    }

    #[test]
    fn a_changed_rule_reaches_the_rules_script() {
        let mut s = private_match("arena_script_rule");
        s.next_script_frame();
        let sent = |s: &Session| {
            let mail = &s.peers[&s.slot_addr[0].unwrap()].t.queued_reliable;
            mail.iter().filter(|m| m.0 == COMPONENT_EVENT && m.1.starts_with(&HEARD.to_le_bytes())).count()
        };
        assert_eq!(sent(&s), 0);
        let name = rules::API_NAMES[0];
        let before = s.arena.rules.v[0];
        s.host_rule(name, before + 1).unwrap();
        assert_ne!(s.arena.rules.v[0], before);
        s.next_script_frame();
        s.next_script_frame();
        assert_eq!(sent(&s), 1);
    }

    /// What the first player is sent of a variable of the second set in the next frame.
    fn shown_next(s: &mut Session, var: u64) -> Option<u32> {
        let player = s.slot_addr[0].unwrap();
        s.peers.get_mut(&player).unwrap().t.queued_mailbox.clear();
        s.frame += 1;
        s.next_script_frame();
        s.replicate();
        let mail = &s.peers[&player].t.queued_mailbox;
        mail.iter().filter(|m| m.0 == REPLICATED_VARS).find_map(|m| msg::var_raw(&m.2, var)).map(|v| v as u32)
    }

    /// Bug: on a map file the RULES screen stood still. A press counted, but nobody was sent the number it shows.
    #[test]
    fn the_rules_screen_shows_a_press_at_once_by_scripts_and_by_built_in_rules() {
        let press = |s: &mut Session, page: u32, row: u32| {
            let body: Vec<u8> = [0, 1, 0, 0, page, row].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
            s.on_rules_press(s.slot_addr[0].unwrap(), &body, true);
        };
        let by_scripts = private_match("arena_rules_screen_scripts");
        let mut built_in = private_match("arena_rules_screen_built_in");
        built_in.arena_level = true;
        built_in.script_points = false;
        for mut s in [by_scripts, built_in] {
            let row = &RULES[rules::ROW_CATAPULT_TIME];
            for p in s.peers.values_mut() {
                p.rep_ready = true;
            }
            assert!(shown_next(&mut s, row.var).is_some(), "the full set");
            assert_eq!(shown_next(&mut s, row.var), None, "nothing changed");
            for state in [ST_PRE_MATCH, ST_PLAYING, ST_PRE_MATCH] {
                if s.script_points {
                    set(&mut s, VAR_GAME_STATE, state);
                    // The rules screen of another match: everyone gets the full set again.
                    shown_next(&mut s, row.var);
                }
                let before = s.arena.rules.v[rules::ROW_CATAPULT_TIME] as u32;
                press(&mut s, row.page, row.row);
                assert_eq!(shown_next(&mut s, row.var), Some(before + 1));
            }
        }
    }

    /// Bug: after a restart the games' screens showed the starting rules, but the match kept the players'. The next press
    /// counted from a number nobody saw.
    #[test]
    fn after_a_restart_the_screen_and_the_match_have_the_same_rules() {
        const ROWS: [usize; 3] = [0, rules::ROW_ROUND_COUNT, rules::ROW_MERCY_ON];
        let mut s = private_match("arena_rules_after_restart");
        let press = |s: &mut Session, i: usize| {
            let body: Vec<u8> = [0, 1, 0, 0, RULES[i].page, RULES[i].row].iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
            s.on_rules_press(s.slot_addr[0].unwrap(), &body, false);
        };
        // What this player's game shows if it asks for everything, and what the server counts from.
        let same = |s: &mut Session, slot: usize, want: [i32; 3]| {
            let addr = s.slot_addr[slot].unwrap();
            let p = s.peers.get_mut(&addr).unwrap();
            p.t.queued_mailbox.clear();
            p.rep.clear();
            s.frame += 1;
            s.next_script_frame();
            s.replicate();
            let mail = &s.peers[&addr].t.queued_mailbox;
            let shown = ROWS.map(|i| {
                let raw = mail.iter().filter(|m| m.0 == REPLICATED_VARS).find_map(|m| msg::var_raw(&m.2, RULES[i].var)).expect("in the full set");
                if RULES[i].boolean { i32::from(raw as u8) } else { raw as i32 }
            });
            assert_eq!((shown, ROWS.map(|i| s.arena.rules.v[i])), (want, want));
        };
        let start = ROWS.map(|i| RULES[i].default);
        let changed = [start[0] - 1, start[1] - 1, 0];
        set(&mut s, VAR_GAME_STATE, ST_PRE_MATCH);
        s.next_script_frame();
        s.peers.values_mut().for_each(|p| p.rep_ready = true);
        same(&mut s, 0, start);
        ROWS.iter().for_each(|&i| press(&mut s, i));
        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        same(&mut s, 0, changed);

        let late = s.slot_addr[1].unwrap();
        s.on_message(late, DecodedMessage { size_bytes: 0, type_: msg::REPLICATED_READY, mailbox: 0, data: Vec::new() }, true);
        s.frame += frame_hz() / 2;
        same(&mut s, 1, changed);

        set(&mut s, VAR_GAME_STATE, ST_PRE_MATCH);
        s.next_script_frame();
        same(&mut s, 0, start);
        press(&mut s, 0);
        same(&mut s, 0, [start[0] - 1, start[1], start[2]]);
    }

    /// Guards maps whose own script writes a variable of the second set, in arena matches and in others.
    #[test]
    fn a_scripts_own_variable_of_the_second_set_reaches_the_games() {
        const OWN: u64 = symbol("my_second_set_value");
        for (name, gametype) in [("second_set_arena", "echo_arena_private"), ("second_set_combat", "echo_combat_private")] {
            let mut s = match_with(name, gametype, |json| {
                let own = json!({"key": format!("{OWN:016x}"), "type": "int", "writer": "mode", "start": 0});
                json["vars"]["streams"][1].as_array_mut().unwrap().push(own);
            });
            for p in s.peers.values_mut() {
                p.rep_ready = true;
            }
            assert_eq!(shown_next(&mut s, OWN), Some(0), "the full set");
            set(&mut s, OWN, 7);
            assert_eq!(shown_next(&mut s, OWN), Some(7));
        }
    }

    /// Guards a maker whose script sets a row of the RULES screen itself: the server writes over it only once a player has
    /// chosen, and a press counts from the script's value.
    #[test]
    fn a_rule_the_script_sets_is_the_scripts() {
        let row = RULES[rules::ROW_CATAPULT_TIME].var;
        let mut s = match_with("arena_script_sets_rule", "echo_arena_private", |json| {
            for stream in json["vars"]["streams"].as_array_mut().unwrap() {
                for var in stream.as_array_mut().unwrap().iter_mut().filter(|v| v["key"] == json!(format!("{row:016x}"))) {
                    *var = json!({"key": format!("{row:016x}"), "type": "int", "writer": "mode", "start": 12});
                }
            }
        });
        let next_match = |s: &mut Session| {
            for state in [ST_PLAYING, ST_PRE_MATCH, ST_PRE_MATCH] {
                set(s, VAR_GAME_STATE, state);
                s.next_script_frame();
            }
            s.scripts.vars.get(row).map(|v| v as u32)
        };
        s.arena.rules.set(rules::ROW_CATAPULT_TIME, 9);
        s.private_defaults.set(rules::ROW_CATAPULT_TIME, 9);
        set(&mut s, row, 7);
        assert_eq!(next_match(&mut s), Some(7));
        s.host_rule(rules::API_NAMES[rules::ROW_CATAPULT_TIME], 5).unwrap();
        assert_eq!(s.scripts.vars.get(row).map(|v| v as u32), Some(5));
        assert_eq!(next_match(&mut s), Some(9), "the choice ends with its match");
        set(&mut s, row, 20);
        s.take_rule_of_scripts(rules::ROW_CATAPULT_TIME);
        assert_eq!(s.arena.rules.v[rules::ROW_CATAPULT_TIME], 20);
    }

    /// Guards a host's own private rules: the script starts from the game's file, at every match.
    #[test]
    fn a_match_begins_with_the_rules_on_its_screen() {
        let mut s = private_match("arena_script_own_rules");
        let begin = |s: &mut Session| {
            let sent = |s: &Session| {
                let mail = &s.peers[&s.slot_addr[0].unwrap()].t.queued_reliable;
                mail.iter().filter(|m| m.0 == COMPONENT_EVENT && m.1.starts_with(&HEARD.to_le_bytes())).count()
            };
            let before = sent(s);
            for state in [ST_PLAYING, ST_PRE_MATCH, ST_PRE_MATCH, ST_PRE_MATCH] {
                set(s, VAR_GAME_STATE, state);
                s.next_script_frame();
            }
            sent(s) - before
        };
        assert_eq!(begin(&mut s), 0, "the game's own rules");
        for rules in [&mut s.arena.rules, &mut s.private_defaults] {
            rules.set(rules::ROW_GOAL_STOPS_TIME, 1);
        }
        assert_eq!(begin(&mut s), 1, "the host's");
        s.arena.rules.set(rules::ROW_GOAL_STOPS_TIME, 0);
        assert_eq!(begin(&mut s), 1, "the host's again, after a player's choice");
        assert_eq!(s.arena.rules.v[rules::ROW_GOAL_STOPS_TIME], 1);
        s.arena.private = false;
        assert_eq!(begin(&mut s), 0);
    }

    /// Guards the scoreboard, which stayed empty for a whole match by scripts.
    #[test]
    fn the_scoreboard_gets_its_numbers_every_3_s_and_at_the_end() {
        let mut s = private_match("arena_script_stats");
        let sent = |s: &Session| s.peers[&s.slot_addr[0].unwrap()].t.queued_reliable.iter().filter(|m| m.0 == msg::STAT_UPDATE).count();
        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        s.next_script_frame();
        let first = sent(&s);
        assert!(first > 0);
        for _ in 1..3 * frame_hz() {
            s.next_script_frame();
        }
        assert_eq!(sent(&s), first);
        s.next_script_frame();
        assert_eq!(sent(&s), 2 * first);
        set(&mut s, VAR_GAME_STATE, ST_MATCH_END[2]);
        s.next_script_frame();
        s.next_script_frame();
        assert_eq!(sent(&s), 3 * first, "the final numbers, once");
    }

    /// Guards the podium after a match. Bugs: on combat maps it came 3 s after the start, because of bits that aren't the
    /// flag's; and after a rematch it didn't come, because the result's script still waited.
    #[test]
    fn scripts_hear_of_each_celebration_when_it_has_run_for_3_s() {
        let mut s = private_match("arena_script_celebration");
        let play = |s: &mut Session, bits: u64, secs: u64| {
            set(s, VAR_CELEBRATION, bits);
            for _ in 0..secs * frame_hz() {
                s.next_script_frame();
            }
            s.peers.values().next().unwrap().t.queued_reliable.iter().filter(|m| m.1.starts_with(&SHOWN.to_le_bytes())).count()
        };
        assert_eq!(play(&mut s, 0x01dd_0000_0000, 4), 0);
        for shown in [1, 2] {
            assert_eq!(play(&mut s, 0x01dd_0000_0001, 3), shown - 1);
            assert_eq!(play(&mut s, 1, 1), shown);
            assert_eq!(play(&mut s, 0, 1), shown);
        }
    }

    #[test]
    fn team_voice_waits_for_the_match_to_begin() {
        let mut s = private_match("arena_script_voice");
        let mut team_only = |state| {
            set(&mut s, VAR_GAME_STATE, state);
            s.next_script_frame();
            s.team_only_voice()
        };
        assert_eq!([ST_PRE_MATCH, ST_PLAYING, ST_MATCH_END[1], ST_MATCH_END[2], ST_PRE_MATCH].map(&mut team_only), [false, true, true, false, false]);
    }

    #[test]
    fn a_hold_the_rules_script_sets_reaches_the_games() {
        let mut s = private_match("arena_script_hold");
        s.next_script_frame();
        let second = s.slot_addr[1].unwrap();
        let var = msg::entrant_hold_var(0, 0).unwrap();
        assert!(s.set_script_hold(var, true));
        assert!(!s.set_script_hold(var ^ 1, true), "nobody's");
        assert_eq!(s.script_hold(var), Some(true));
        s.peers.get_mut(&second).unwrap().rep_ready = true;
        s.replicate();
        let told = s.peers[&second].t.queued_mailbox.iter().filter(|m| m.0 == REPLICATED_VARS).find_map(|m| msg::var_raw(&m.2, var));
        assert_eq!(told.map(|bits| bits & 0xff), Some(1), "stuns are the games' to hold back, so all of them must know");
    }

    /// Guards accounts against a script that ends the match again and again.
    #[test]
    fn a_match_that_ends_over_and_over_counts_once() {
        let mut s = private_match("arena_script_rewards");
        s.map = None;
        s.info.level = msg::LEVEL_ARENA;
        let updates = |s: &Session| s.fleet_out.iter().filter(|e| matches!(e.message, Some(Em::UserServerProfileUpdateRequest(_)))).count();
        for _ in 0..60 {
            for state in [ST_PLAYING, ST_MATCH_END[2]] {
                set(&mut s, VAR_GAME_STATE, state);
                s.next_script_frame();
            }
        }
        assert_eq!(updates(&s), 2, "one for each player");
        set(&mut s, VAR_GAME_STATE, ST_PLAYING);
        s.scripts.clock = Some(s.scripts.now() + BETWEEN_REWARDS);
        s.next_script_frame();
        set(&mut s, VAR_GAME_STATE, ST_MATCH_END[2]);
        s.next_script_frame();
        assert_eq!(updates(&s), 4, "the next match of the same session");
    }

    #[test]
    fn a_draw_is_no_end_of_a_public_match() {
        let mut s = match_of("arena_script_draw", "echo_arena");
        set(&mut s, VAR_GAME_STATE, ST_MATCH_END[0]);
        assert!(!s.script_over(), "overtime comes");
        set(&mut s, VAR_BLUE_SCORE, 2);
        assert!(s.script_over());
    }
}
