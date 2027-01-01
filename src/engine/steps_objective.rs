//! Steps about goals, own goals, the awards at the end, payloads and capture
//! points. (See `scripts` for how these files work.)
//!
//! As in the original, each disc has a switch and each goal a mark: a goal
//! that scored takes no other until it is opened again, and only the server
//! counts. The arena's built-in rules still say when the match counts goals
//! and open both at each launch, so without scripts none of this is looked at.

use echo_script::{Act, Call, Event, HostStep, Text, Value, symbol};

use super::steps_objects::own_if_unset;
use super::*;
use crate::engine::awards;
use crate::engine::goal::Goal;

/// The part of a goal's object that sends its events.
const FLAG_BASE: u64 = symbol("R14FlagBase");
const ENTERED: u64 = symbol("delegate_OnFlagBaseEnter");
const SCORED: u64 = symbol("delegate_OnFlagBaseScore");
/// How many objects a list here may name.
const MOST_NAMED: usize = 64;

/// The game's own words for what an award is given for.
const STAT_TITLES: [(&str, &str); 29] = [
    ("score", "SCORE"),
    ("stuns", "STUNS"),
    ("threepointgoals", "3 POINTERS"),
    ("bouncegoals", "BOUNCE GOALS"),
    ("steals", "STEALS"),
    ("assists", "ASSISTS"),
    ("saves", "SAVES"),
    ("joustswon", "JOUSTS WON"),
    ("shotsongoal", "SHOTS ON GOAL"),
    ("highestspeed", "HIGHEST SPEED"),
    ("goals", "GOALS"),
    ("longestpossession", "LONGEST POSSESSION"),
    ("passes", "PASSES"),
    ("catches", "CATCHES"),
    ("clears", "CLEARS"),
    ("interceptions", "INTERCEPTIONS"),
    ("onepointgoals", "1 POINTERS"),
    ("hattricks", "HAT TRICKS"),
    ("CombatEliminations", "ELIMINATIONS"),
    ("CombatObjectiveEliminations", "OBJ ELIMS"),
    ("CombatObjectiveTime", "OBJ TIME"),
    ("CombatObjectiveDamage", "OBJ DAMAGE"),
    ("CombatBestEliminationStreak", "ELIM STREAK"),
    ("CombatKills", "ENEMIES DEFEATED"),
    ("CombatDamage", "DAMAGE"),
    ("CombatHeadshotKills", "HEADSHOT ELIMS"),
    ("CombatDamageAbsorbed", "DAMAGE TAKEN"),
    ("CombatHealing", "HEALING DONE"),
    ("CombatSoloKills", "SOLO ELIMS"),
];

#[derive(Default)]
pub struct State {
    /// Discs whose scoring a script turned off.
    shut_discs: Vec<u64>,
    /// One bit for each goal of the map: it scored, and nobody has opened it since.
    scored: u64,
    /// Not the main disc: the one whose goal is being looked at.
    other: Option<u64>,
    /// `last_entry` was another's than the main disc.
    by_other: bool,
    /// How the disc last went into a goal: its last owner is forgotten there.
    last_entry: Entry,
    /// Objects a script took for a goal, named in the log once each.
    no_goals: Vec<u64>,
    /// The awards last sent to the players.
    awards: Vec<AwardPick>,
}

/// The disc in a goal, or nearest to it.
#[derive(Clone, Copy, Default)]
struct Entry {
    /// Its last owner defends that goal.
    own: bool,
    /// He only headed it, and it was an opponent's before.
    bumped: bool,
}

pub fn steps() -> Vec<HostStep<Session>> {
    const PART: &[&str] = &["actor", "component"];
    vec![
        HostStep::act("R15NetFlagEnableScoring", &["actor", "arg1", "component"], enable_disc),
        HostStep::act("R15EnableScoringNode", &["actor", "enable"], enable_disc),
        HostStep::act("R15NetFlagBaseEnableScoring", PART, open_goal),
        HostStep::ask("R15NetSelfGoalExpression", "frisbeeinowngoal", PART, |s, _| Value::Flag(s.disc_entry().own)),
        HostStep::ask("R15NetSelfGoalExpression", "selfgoalenabled", PART, |s, _| Value::Flag(s.self_goaling())),
        HostStep::ask("R15NetSelfGoalExpression", "selfgoalscored", PART, |s, _| {
            let entry = s.disc_entry();
            Value::Flag(entry.own && (s.self_goaling() || entry.bumped))
        }),
        HostStep::ask("R15NetTopAwardsCountExpression", "count", &[], |s, _| Value::Int(s.scripts.state.objective.awards.len() as i32)),
        HostStep::ask_text("R15NetTopAwardExpression", "name", &["index"], |s, c| award(s, c).map_or(Text::EMPTY, |a| award_title(a.id))),
        HostStep::ask_text("R15NetTopAwardExpression", "stat", &["index"], |s, c| award(s, c).map_or(Text::EMPTY, |a| stat_title(a.stat))),
        HostStep::ask_text("R15NetTopAwardExpression", "playername", &["index"], |s, c| {
            award(s, c).map_or(Text::EMPTY, |a| Text::new(&String::from_utf8_lossy(&a.name)))
        }),
        HostStep::ask("R15NetTopAwardExpression", "statval", &["index"], |s, c| Value::Int(award(s, c).map_or(0, |a| a.value as i32))),
        HostStep::ask("R15NetTopAwardExpression", "teamid", &["index"], |s, c| Value::Int(award(s, c).map_or(steps_players::NONE, |a| a.team.into()))),
        HostStep::ask("R15NetTopAwardExpression", "userid", &["index"], |s, c| {
            award(s, c).map_or(steps_players::NOBODY, |a| Value::Symbol(a.handle.into()))
        }),
    ]
}

pub fn before(_: &mut Session) {}

pub fn after(_: &mut Session) {}

/// The two steps set the same flag of the game (`CR15FlagCS::EnableScoring`).
fn enable_disc(s: &mut Session, c: &Call) -> Act {
    let disc = own_if_unset(c, 0);
    let shut = &mut s.scripts.state.objective.shut_discs;
    if c.flag(1) {
        shut.retain(|d| *d != disc);
    } else if !shut.contains(&disc) {
        if shut.len() >= MOST_NAMED {
            return Act::Dropped;
        }
        shut.push(disc);
    }
    Act::Done
}

fn open_goal(s: &mut Session, c: &Call) -> Act {
    let object = own_if_unset(c, 0);
    let state = &mut s.scripts.state.objective;
    let mut found = false;
    for (i, _) in s.arena.goals.iter().enumerate().filter(|(_, g)| g.object == object) {
        state.scored &= !(1 << i);
        found = true;
    }
    if !found && state.no_goals.len() < MOST_NAMED && !state.no_goals.contains(&object) {
        state.no_goals.push(object);
        warn!(script = c.script, object = format_args!("{object:016x}"), "a script opens a goal, but the map has none with this object");
    }
    Act::Done
}

fn award<'a>(s: &'a Session, c: &Call) -> Option<&'a AwardPick> {
    s.scripts.state.objective.awards.get(usize::try_from(c.int(0)).ok()?)
}

fn award_title(id: u64) -> Text {
    if id == AWARD_MVP_ID {
        return Text::new("MVP");
    }
    let mut all = awards::ARENA.iter().chain(&awards::COMBAT);
    all.find(|a| symbol(a.0) == id).map_or(Text::EMPTY, |a| Text::new(&a.0.replace('_', " ").to_uppercase()))
}

fn stat_title(stat: u64) -> Text {
    STAT_TITLES.iter().find(|t| symbol(t.0) == stat).map_or(Text::EMPTY, |t| Text::new(t.1))
}

impl State {
    /// Whose goals `goal_takes` and what follows are about. None: the main disc's.
    pub(super) fn of_other(&mut self, disc: Option<u64>) {
        self.other = disc;
    }
}

impl Session {
    /// The disc went into `goal` at `hit` (mm); the scripts hear of it. True: the match's own rules may count it.
    pub fn goal_takes(&mut self, goal: usize, hit: [i32; 3]) -> bool {
        let counts = if self.script_points { self.script_plays() } else { self.arena.phase == Phase::Playing && self.arena.goals_armed };
        if !self.scripts.on {
            return counts;
        }
        if !self.scripts.silent && self.scripts.state.objects.is_switched_off(self.arena.goals[goal].object) {
            return false;
        }
        let entry = self.entry(goal);
        let disc = self.disc_object();
        let state = &mut self.scripts.state.objective;
        if state.scored & 1 << goal != 0 {
            return counts && self.scripts.silent;
        }
        if let Some(entry) = entry {
            state.last_entry = entry;
        }
        state.by_other = state.other.is_some();
        let shut = disc.map_or(!state.shut_discs.is_empty(), |d| state.shut_discs.contains(&d));
        self.tell_goal(ENTERED, goal);
        if shut {
            return counts && self.scripts.silent;
        }
        if !counts {
            if !self.arena_level {
                self.remember_goal(goal, hit, false);
            }
            self.goal_scored(goal);
        }
        counts
    }

    /// An own goal, or one from where none counts, that this match's rules let pass.
    pub(super) fn is_uncounted(&self, goal: usize) -> bool {
        let own = self.entry(goal).is_some_and(|e| e.own && !e.bumped);
        if own {
            return !self.self_goaling();
        }
        let tracker = self.arena.shot.as_ref().map_or(&self.arena.tracker, |s| &s.tracker);
        let goal = &self.arena.goals[goal];
        let from = goal.scoring_team(tracker.owner_and_team().map(|l| l.1)).and_then(|team| tracker.shot_from(goal, team));
        from.is_some_and(|from| self.arena.public().scoring(self.arena.private).points(from.distance_m, from.zone).is_none())
    }

    /// Who scored and from how far, for scripts to ask and for the players' games to show. What the goal does is for the
    /// scripts to say: no reset, and points only for the scorer when the match `counts` it.
    pub(super) fn remember_goal(&mut self, goal: usize, hit: [i32; 3], counts: bool) {
        self.scripts.state.physics.scored = hit.map(|mm| mm as f32 / 1000.0);
        let now = self.now_us();
        let here = self.arena.shot.as_ref().is_none_or(|s| self.handle_present(s.handle));
        let a = &mut self.arena;
        let scoring = a.public().scoring(counts && a.private);
        let goal = &a.goals[goal];
        let tracker = a.shot.as_mut().map_or(&mut a.tracker, |s| &mut s.tracker);
        let last = tracker.owner_and_team();
        let Some(team) = goal.scoring_team(last.map(|l| l.1)) else { return };
        tracker.sides_with(team);
        let g = tracker.goal(now, hit, goal, team, &scoring);
        let mut credits = std::mem::take(&mut tracker.credits);
        credits.retain(|(_, stat)| here && !self.lobby && (counts || *stat != Stat::Points));
        a.tracker.credits.append(&mut credits);
        self.apply_credits();
        let handle = |slot: Option<u16>| slot.and_then(|s| self.player_handle(s)).unwrap_or(u32::MAX);
        let scorer = handle(g.scorer.or(last.map(|l| l.0)).filter(|_| here));
        let assister = handle(g.assister);
        let time = self.goal_time();
        self.arena.last_goal = Some(LastGoal { team, points: g.points, scorer, assister, speed: g.speed, distance: g.distance, kind: g.goal_type, time });
        // Native tells the players itself, also in the lobby, where no script does (recording 2026-11-18).
        self.post_score(team, &g, scorer, assister);
    }

    /// `goal` scored, whether or not the match counts it now.
    pub fn goal_scored(&mut self, goal: usize) {
        if self.scripts.on {
            self.scripts.state.objective.scored |= 1 << goal;
            self.tell_goal(SCORED, goal);
        }
    }

    /// The match counts goals from now on.
    pub fn open_goals(&mut self) {
        let state = &mut self.scripts.state.objective;
        state.scored = 0;
        state.by_other = false;
        state.last_entry = Entry::default();
    }

    /// What the players were just told.
    pub(in crate::engine::session) fn keep_awards(&mut self, awards: Vec<AwardPick>) {
        if self.scripts.on {
            self.scripts.state.objective.awards = awards;
        }
    }

    fn disc_object(&self) -> Option<u64> {
        self.scripts.state.objective.other.or_else(|| self.map.as_ref()?.disc())
    }

    fn tell_goal(&mut self, name: u64, goal: usize) {
        let sender = self.disc_object().unwrap_or(Event::NOBODY);
        self.tell_scripts(Event { name, object: self.arena.goals[goal].object, module: FLAG_BASE, sender });
    }

    /// The disc at the goal nearest to it, or as it last went into one.
    fn disc_entry(&self) -> Entry {
        if self.scripts.state.objective.by_other {
            return self.scripts.state.objective.last_entry;
        }
        let disc = self.disc_body().p;
        let away = |g: &Goal| (0..3).map(|i| (g.area.center[i] - disc[i]).powi(2)).sum::<f32>();
        let goals = self.arena.goals.iter().enumerate();
        let nearest = goals.min_by(|a, b| away(a.1).total_cmp(&away(b.1))).map(|(i, _)| i);
        nearest.and_then(|goal| self.entry(goal)).unwrap_or(self.scripts.state.objective.last_entry)
    }

    /// None: nobody has had the disc since it was last put somewhere.
    fn entry(&self, goal: usize) -> Option<Entry> {
        // While the server flies a shot, that has the tracker.
        let tracker = self.arena.shot.as_ref().map_or(&self.arena.tracker, |s| &s.tracker);
        let (_, team) = tracker.owner_and_team()?;
        let goal = &self.arena.goals[goal];
        let bumped = goal.scoring_team(Some(team)).is_some_and(|scorers| tracker.bumper(scorers));
        Some(Entry { own: goal.defended_by == Some(team), bumped })
    }

    /// By the scripts' own variable if the map file names it, else by the match's rules.
    pub(in crate::engine::session) fn self_goaling(&self) -> bool {
        self.script_match.own_goals.as_ref().map_or_else(|| self.own_goals_count(), |count| count.holds(self.scripts.vars.values()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, answers, match_with, run};
    use super::*;
    use crate::engine::gear::PLAYER_RESPAWN;
    use crate::engine::goal::{BLUE_GOAL, ORANGE_GOAL};
    use crate::engine::session::server_mute_tests::{disc_state, joined_peer};

    const GOALS: [u64; 2] = [symbol("blue_goal"), symbol("orange_goal")];

    fn heard(s: &mut Session) -> Vec<(u64, u64, u64)> {
        s.scripts.heard.drain(..).map(|e| (e.name, e.object, e.module)).collect()
    }

    /// Blue (slot 0) in play with goals counting, beside a map's scripts.
    fn playing() -> Session {
        let mut s = match_with(&[(0, TEAM_BLUE), (1, TEAM_ORANGE)]);
        s.scripts.on = true;
        s.arena.phase = Phase::Playing;
        s.arena.goals_armed = true;
        s.arena.tracker.sample(1, None, 0, TEAM_BLUE, [0, 0, 30_000], Some(true), false);
        s
    }

    /// Each goal by itself shuts after it scored; only a reset opens it. A disc that may not score only goes in.
    #[test]
    fn a_goal_counts_once_until_it_is_opened() {
        let mut s = playing();
        let goal = |k: usize| format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, GOALS[k]);
        let disc = |on: bool| format!(r#"{{"actor": {{"s": "{:016x}"}}, "arg1": {{"b": {on}}}}}"#, 0xd15c);
        let entered = |k: usize| (ENTERED, GOALS[k], FLAG_BASE);
        let scored = |k: usize| (SCORED, GOALS[k], FLAG_BASE);
        assert!(s.goal_takes(1, [0; 3]));
        s.goal_scored(1);
        assert_eq!(heard(&mut s), [entered(1), scored(1)]);
        assert!(!s.goal_takes(1, [0; 3]), "it has scored");
        assert_eq!(heard(&mut s), []);
        assert!(s.goal_takes(0, [0; 3]), "the other goal is its own");
        run(&mut s, "R15NetFlagBaseEnableScoring", &goal(0));
        assert!(!s.goal_takes(1, [0; 3]), "the other one was opened");
        run(&mut s, "R15NetFlagBaseEnableScoring", &goal(1));
        assert!(s.goal_takes(1, [0; 3]));
        heard(&mut s);

        run(&mut s, "R15NetFlagEnableScoring", &disc(false));
        assert!(!s.goal_takes(1, [0; 3]));
        assert_eq!(heard(&mut s), [entered(1)], "in, but no goal");
        run(&mut s, "R15EnableScoringNode", &disc(true).replace("arg1", "enable"));
        s.arena.goals_armed = false;
        assert!(!s.goal_takes(1, [0; 3]), "not in play");
        assert_eq!(heard(&mut s), [entered(1), scored(1)], "the scripts hear of it all the same");
        s.arena.goals_armed = true;
        s.open_goals();
        assert!(s.goal_takes(1, [0; 3]));
    }

    #[test]
    fn own_goals_are_told_apart() {
        let mut s = playing();
        let ask = |s: &mut Session| {
            let q = |output| ("R15NetSelfGoalExpression", output, "{}");
            answers(s, &[q("frisbeeinowngoal"), q("selfgoalenabled"), q("selfgoalscored")])
        };
        let flags = |all: [bool; 3]| all.map(Value::Flag);
        s.arena.disc_at = Some([0, 0, 30_000]);
        s.arena.server_disc = false;
        assert_eq!(ask(&mut s), flags([false; 3]), "blue at orange's goal");
        s.arena.disc_at = Some([0, 0, -30_000]);
        assert_eq!(ask(&mut s), flags([true, false, false]), "own goals don't count here");
        s.goal_takes(0, [0; 3]);
        s.arena.tracker.reset();
        assert_eq!(ask(&mut s), flags([true, false, false]), "still after the goal");
        s.open_goals();
        assert_eq!(ask(&mut s), flags([false; 3]));
    }

    /// Guards maps that don't look like the arena: goals of any name, at any place, one that nobody defends too.
    #[test]
    fn goals_are_the_map_s_own() {
        let mut s = playing();
        let goal = |area, object, defended_by| Goal { area, object, defended_by, zone_centre: [0.0; 3], zones_from_m: None, zones: Vec::new(), scored_by: Default::default() };
        s.arena.goals = Arc::new([goal(ORANGE_GOAL, 0xa1, Some(TEAM_BLUE)), goal(BLUE_GOAL, 0xa2, None)]);
        s.arena.disc_at = Some([0, 0, 30_000]);
        s.arena.server_disc = false;
        assert!(s.disc_entry().own, "blue defends the goal at this end");
        assert_eq!(s.arena.enters_goal(Some((0, 0, 35_000)), (0, 0, 36_100)).map(|e| e.0), Some(0));
        let (index, hit) = s.arena.enters_goal(Some((0, 0, -35_000)), (0, 0, -36_100)).expect("the other end");
        assert!(s.goal_takes(index, [0; 3]));
        s.score_goal(index, hit, 0, Some(TEAM_BLUE), true);
        assert_eq!((s.arena.blue, s.arena.red), (2, 0), "whoever had it last");
        let told = heard(&mut s);
        assert_eq!(told[..2], [(ENTERED, 0xa2, FLAG_BASE), (SCORED, 0xa2, FLAG_BASE)]);
        assert!(told[2..].iter().any(|e| e.0 == msg::EV_GAME_SCORE), "scripts hear the match's events too");
        assert!(!s.goal_takes(1, [0; 3]));
        run(&mut s, "R15NetFlagBaseEnableScoring", r#"{"actor": {"s": "00000000000000a2"}}"#);
        s.goal_takes(1, [0; 3]);
        assert_eq!(heard(&mut s).len(), 2, "open again");
    }

    const DISC: (u64, u32) = (msg::DISC_OBJECT_ID as u64, 0);

    /// A match by the map's own rules: goals at z = 20 (blue's) and z = 60 m, the disc begins at 1, 2, 30.
    fn own_rules(name: &str) -> Session {
        use crate::engine::map_file::tests::custom_map;
        let idle = serde_json::json!({
            "program": 1, "name": "idle", "threads": 1, "vars": [], "functions": [], "values": [],
            "starts": [{"on": "event", "step": 0, "event": "00000000000000e1"}],
            "steps": [{"id": "1", "do": "R15NetFlagBaseEnableScoring", "in": {"actor": {"s": "00000000000000b1"}}, "next": []}]
        });
        let level = custom_map(name, Some(idle), |json| {
            json["modes"] = serde_json::json!([{"gametypes": ["echo_arena"], "flow": "scripts"}]);
            json["places"]["disc_spawns"] = serde_json::json!([{"value": 2, "at": [1, 2, 30]}]);
            for (goal, z) in [(0, 20.0), (1, 60.0)] {
                json["places"]["goals"][goal]["box"]["centre"] = serde_json::json!([0, 0, z]);
                json["places"]["goals"][goal]["zone_centre"] = serde_json::json!([0, 0, z]);
            }
        });
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level }, 1);
        // Without them running, what they would hear stays to be read.
        s.scripts.map = None;
        for (slot, team) in [(0, TEAM_BLUE), (1, TEAM_ORANGE)] {
            let a: SocketAddr = format!("10.0.1.{}:1", slot + 1).parse().unwrap();
            let mut p = joined_peer(Uuid::from_u128(100 + slot as u128));
            (p.team, p.slot, p.generation) = (team, Some(slot), Some(0));
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
        }
        s
    }

    /// Guards maps without the arena's rules: the server follows their disc, scripts hear of its goals, and nothing
    /// but the scripts counts them or puts the disc back.
    #[test]
    fn a_map_with_its_own_rules_has_a_disc() {
        let mut s = own_rules("own_rules_disc_test");
        assert!(s.scripts.on && s.follows_disc && !s.arena_level);
        assert_eq!(s.arena.parked, Some((1_000, 2_000, 30_000)));
        s.disc_frame(false);
        let [blue, orange] = [0, 1].map(|slot| s.slot_addr[slot].unwrap());
        assert!(s.peers[&orange].t.queued_mailbox.iter().any(|m| m.0 == PHYSICS), "told where it is");

        // Another object somebody holds stays theirs when the disc changes hands.
        let other = (0x77, 0);
        s.touch.insert(other, TouchEntry { owner: 1, held: true, ..TouchEntry::untouched() });
        crate::engine::session::server_mute_tests::grab(&mut s, blue, 0, 1, 0, u32::MAX, true);
        s.on_mailbox(blue, PHYSICS, 7, &disc_state(0, 58_000, 1_000_000));
        assert!(!s.arena.server_disc, "blue has it");
        assert_eq!((s.touch[&DISC].owner, s.touch[&other].owner), (0, 1));

        heard(&mut s);
        s.on_mailbox(blue, PHYSICS, 7, &disc_state(0, 60_500, 1_100_000));
        let at_orange = [(ENTERED, GOALS[1], FLAG_BASE), (SCORED, GOALS[1], FLAG_BASE)];
        assert_eq!(heard(&mut s), at_orange);
        let last = s.arena.last_goal.expect("who scored");
        assert_eq!((last.team, last.scorer), (TEAM_BLUE, 0));
        assert_eq!((s.arena.blue, s.arena.red, s.arena.frozen, s.arena.phase), (0, 0, None, Phase::Playing));
        assert!(s.arena.schedule.is_empty() && s.arena.soon.is_empty(), "no announcer of the arena's");

        // Scripts run at the end of a frame.
        s.disc_frame(false);
        s.put_disc([0.0, 0.0, 40.0]);
        s.disc_frame(false);
        assert_eq!((s.arena.server_disc, s.arena.parked), (true, Some((0, 0, 40_000))));
        assert_eq!((s.touch[&DISC].owner, s.touch[&other].owner), (u32::MAX, 1));
        assert!(s.arena.disc_live, "still in play");
    }

    /// Guards a combat match on a map with a disc: beside the combat rules the disc is followed as well.
    #[test]
    fn a_combat_match_can_have_a_disc() {
        let map = own_rules("own_rules_combat_test").map;
        let combat = SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_combat"), level: crate::engine::combat::LEVEL_DYSON };
        let mut s = Session::new(combat, 1);
        assert!(s.combat.is_some() && !s.follows_disc, "a stock combat map has none");
        (s.map, s.info.mode) = (map, symbol("echo_arena"));
        s.set_out_disc();
        assert!(s.follows_disc);
        s.arena.sim = Some(crate::engine::body::Body { p: [0.0, 0.0, 59.0], v: [0.0, 0.0, 200.0], ..s.disc_body() });
        s.arena.sim_at = Instant::now() - Duration::from_millis(20);
        s.scripts.on = true;
        s.arena.parked = Some((0, 0, 59_000));
        s.disc_frame(false);
        assert!(heard(&mut s).contains(&(ENTERED, GOALS[1], FLAG_BASE)), "flown into orange's goal");
    }

    /// Guards against two parts of the server telling scripts the same thing.
    #[test]
    fn a_death_a_respawn_and_a_goal_are_told_once() {
        let mut s = playing();
        s.told_to_scripts();
        let addr = s.slot_addr[0].unwrap();
        s.gear.hurt(addr, 1_000.0, crate::engine::gear::Harm::Shot(0), [0.0; 3], [0; 8], None);
        s.gear.hurt(addr, 1_000.0, crate::engine::gear::Harm::Shot(0), [0.0; 3], [0; 8], None);
        s.gear.on_message(addr, PLAYER_RESPAWN, &[0; 16], Instant::now());
        s.gear.due(Instant::now() + Duration::from_secs(60));
        assert!(s.goal_takes(1, [0; 3]));
        s.score_goal(1, [0, 0, 36_000], 0, Some(TEAM_BLUE), true);
        steps_damage::before(&mut s);
        let told = s.told_to_scripts();
        let once = |name: &str| told.iter().filter(|e| e.name == symbol(name)).count();
        assert_eq!(["delegate_OnDeath", "onkilled", "delegate_OnRespawn", "delegate_OnFlagBaseEnter", "delegate_OnFlagBaseScore"].map(once), [1; 5]);
    }

    #[test]
    fn the_last_awards_are_read_as_sent() {
        let mut s = playing();
        let pick = AwardPick { id: symbol("hat_tricker"), stat: symbol("hattricks"), value: 2, slot: 1, handle: 1, team: 1, name: b"Ann".to_vec() };
        s.keep_awards(vec![pick]);
        let about = |k: i32| format!(r#"{{"index": {{"i": {k}}}}}"#);
        let (first, second) = (about(0), about(1));
        let q = [
            ("R15NetTopAwardExpression", "teamid", first.as_str()),
            ("R15NetTopAwardExpression", "userid", first.as_str()),
            ("R15NetTopAwardExpression", "userid", second.as_str()),
        ];
        assert_eq!(answers(&mut s, &q), [Value::Int(1), Value::Symbol(actor(1) & 0xffff_ffff), steps_players::NOBODY]);
        assert!(award_title(symbol("hat_tricker")) == Text::new("HAT TRICKER") && award_title(AWARD_MVP_ID) == Text::new("MVP"));
        assert!(awards::ARENA.iter().all(|a| stat_title(symbol(a.1)) != Text::EMPTY));
    }
}
