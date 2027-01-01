//! The discs of a map beside its main one.
//!
//! Players' games and `loose` move them like every loose object. Here is what makes them discs: who had each last, which
//! goals it goes into, and what scripts may ask, hear and do about it. A goal is counted by the code the main disc's goes
//! through, with this disc's tracker in the place of a shot's.

use std::collections::VecDeque;

use echo_script::{Call, Event};

use super::steps_objects::objects::V3;
use super::steps_objects::{Touched, own_if_unset};
use super::*;
use crate::engine::body::Body;
use crate::engine::goal;

const NOBODY: u32 = u32::MAX;
/// Goals that wait for the scripts. A game that moves its disc to and fro could make any number.
const MOST_GOALS: usize = 16;

#[derive(Default)]
pub struct State {
    /// In the order of `Loose`'s discs.
    list: Vec<Disc>,
    /// The main disc, while a script holds it still.
    pub kept: Option<super::flying::Kept>,
    /// Goals of the other discs that aren't counted yet.
    goals: VecDeque<Entered>,
    /// The scripts' frame before which they were told of a goal that counts.
    pub goal_told_in: Option<u64>,
    /// The loose objects that are no discs and that scripts have a name for, by set and entry. Empty where no script
    /// listens to touches.
    others: HashMap<(u32, u32), (u64, Had)>,
}

struct Entered {
    actor: u64,
    goal: usize,
    hit: [i32; 3],
    shot: FlownShot,
}

/// Who has an object, and who had it.
struct Had {
    owner: u32,
    held: bool,
    /// The last player to have it. A disc is his shot while the server flies it.
    last: u32,
    free_since: Instant,
}

impl Had {
    fn nobody() -> Had {
        Had { owner: NOBODY, held: false, last: NOBODY, free_since: Instant::now() }
    }

    /// Whose it was until now, if that changes.
    fn change(&mut self, owner: u32, held: bool) -> Option<(u32, bool)> {
        let was = (self.owner, self.held);
        if was == (owner, held) {
            return None;
        }
        if was.1 {
            self.free_since = Instant::now();
        }
        (self.owner, self.held) = (owner, held);
        if owner != NOBODY {
            self.last = owner;
        }
        Some(was)
    }
}

struct Disc {
    /// Its object, and that object's row.
    actor: u64,
    row: Option<usize>,
    /// Where it was last looked for in the goals.
    at: V3,
    /// One bit for each goal it touches.
    touches: u64,
    tracker: DiscTracker,
    had: Had,
    flew: bool,
    /// Counts the times the server put it somewhere.
    put: u8,
    /// Scripts don't know yet where it is now.
    moved: bool,
}

/// The discs of the match that begins.
pub fn start(s: &mut Session) {
    let Some(fixtures) = &s.fixtures else { return };
    let heard = |name: &u64| s.scripts.map.as_ref().is_some_and(|map| map.hears(&Event::about(*name, Event::NOBODY)));
    if super::script_events::OF_TOUCH.iter().any(heard) {
        s.scripts.state.discs.others = fixtures.loose.named_objects().map(|(actor, key)| (key, (actor, Had::nobody()))).collect();
    }
    let objects = &mut s.scripts.state.objects.objects;
    for (i, home) in fixtures.loose.discs().enumerate() {
        let (_, put) = fixtures.loose.glance(i);
        let row = if home.actor == Event::NOBODY { None } else { objects.find_or_add(home.actor) };
        if let Some(row) = row
            && let Err(problem) = objects.set_disc(row)
        {
            warn!(lobby = %s.info.lobby, "{problem}");
        }
        s.scripts.state.discs.list.push(Disc {
            actor: home.actor,
            row,
            at: fixtures.loose.body(i).p,
            touches: 0,
            tracker: DiscTracker::default(),
            had: Had::nobody(),
            flew: false,
            put,
            moved: true,
        });
    }
}

/// Where the discs are that moved since the last call, by their rows.
pub fn moved(s: &mut Session) -> Vec<(usize, Body)> {
    let Some(fixtures) = &s.fixtures else { return Vec::new() };
    let discs = s.scripts.state.discs.list.iter_mut().enumerate();
    let place = |(i, d): (usize, &mut Disc)| std::mem::take(&mut d.moved).then_some(d.row).flatten().map(|row| (row, fixtures.loose.body(i)));
    discs.filter_map(place).collect()
}

impl Session {
    fn disc_number(&self, set: u32, entry: u32) -> Option<usize> {
        self.fixtures.as_ref()?.loose.disc_at(set, entry)
    }

    /// The other disc that scripts know by this name.
    pub(super) fn other_disc(&self, actor: u64) -> Option<usize> {
        let discs = &self.scripts.state.discs.list;
        discs.iter().position(|d| d.actor == actor && actor != Event::NOBODY)
    }

    /// A state its owner's game sent. `stamp`: µs on that game's clock.
    pub(in crate::engine::session) fn other_disc_state(&mut self, set: u32, entry: u32, owner: u32, stamp: u32) {
        let Some(i) = self.disc_number(set, entry) else { return };
        let Some(loose) = self.fixtures.as_ref().map(|f| &f.loose) else { return };
        let (body, (held, hit), (_, put)) = (loose.body(i), loose.touch(i), loose.glance(i));
        if self.scripts.state.discs.list.get(i).is_none() {
            return;
        }
        let slot = (owner & 0xffff) as usize;
        let sender = self.slot_addr.get(slot).copied().flatten().and_then(|a| self.peers.get(&a));
        let team = sender.map_or(TEAM_SPECTATOR, |p| p.team);
        let (now, plays) = (self.now_us(), self.arena.phase == Phase::Playing && !self.lobby);
        let disc = &mut self.scripts.state.discs.list[i];
        let from = std::mem::replace(&mut disc.at, body.p);
        (disc.moved, disc.put) = (true, put);
        let tracker = &mut disc.tracker;
        if tracker.field.is_none() {
            tracker.field = self.arena.tracker.field.clone();
        }
        // A goal counts from the last hand, whoever headbutts the disc on.
        if held {
            tracker.held_at = Some(millimetres(body.p));
        }
        if matches!(team, TEAM_BLUE | TEAM_ORANGE) || self.lobby {
            tracker.sample(now, Some(stamp), slot as u16, team, millimetres(body.p), Some(held), hit && !held);
        }
        // Only the main disc has an announcer and the checks for cheats.
        tracker.throw_speeds.clear();
        tracker.long_passes.clear();
        tracker.pickups.clear();
        tracker.posts.clear();
        if plays {
            self.arena.tracker.credits.append(&mut tracker.credits);
            self.arena.tracker.clears.append(&mut tracker.clears);
            self.apply_credits();
        } else {
            tracker.credits.clear();
            tracker.clears.clear();
        }
        self.look_in_goals(i, from, body.p);
    }

    /// Once a frame, after the server moved what nobody has. One at rest costs a look at a flag and a number.
    pub(in crate::engine::session) fn other_discs_fly(&mut self) {
        for i in 0..self.scripts.state.discs.list.len() {
            let Some(loose) = self.fixtures.as_ref().map(|f| &f.loose) else { return };
            let disc = &mut self.scripts.state.discs.list[i];
            let (flies, put) = loose.glance(i);
            let was_put = std::mem::replace(&mut disc.put, put) != put;
            if !std::mem::replace(&mut disc.flew, flies) && !flies && !was_put {
                continue;
            }
            let to = loose.body(i).p;
            let from = std::mem::replace(&mut disc.at, to);
            disc.moved = true;
            // Put somewhere, it went through no goal on its way.
            if !was_put {
                self.look_in_goals(i, from, to);
            }
        }
    }

    fn look_in_goals(&mut self, i: usize, from: V3, to: V3) {
        let disc = &mut self.scripts.state.discs.list[i];
        let actor = disc.actor;
        let Some((goal, hit)) = goal::entered(&self.arena.goals, &mut disc.touches, |g| g.scored_by.other(actor), Some(from), to) else { return };
        let shot = FlownShot { tracker: disc.tracker.clone(), handle: disc.had.last };
        let goals = &mut self.scripts.state.discs.goals;
        if goals.len() < MOST_GOALS {
            goals.push_back(Entered { actor, goal, hit, shot });
        }
    }

    /// Before the scripts' frame. They read the points of a goal from the last one, and may not count the next: of two at
    /// the same time the second waits until they have heard of the first.
    pub(super) fn other_goals_count(&mut self) {
        while self.scripts.state.discs.goal_told_in != Some(self.scripts.frames)
            && let Some(Entered { actor, goal, hit, shot }) = self.scripts.state.discs.goals.pop_front()
        {
            let main = self.arena.shot.replace(shot);
            self.scripts.state.objective.of_other(Some(actor));
            if self.goal_takes(goal, hit) {
                self.count_other_goal(goal, hit);
            }
            self.scripts.state.objective.of_other(None);
            self.arena.shot = main;
        }
    }

    /// The match counts this goal. The main disc stays in play, and this one flies on.
    fn count_other_goal(&mut self, goal: usize, hit: [i32; 3]) {
        if self.is_uncounted(goal) {
            return;
        }
        self.remember_goal(goal, hit, true);
        self.goal_scored(goal);
        if self.script_points
            && let Some(last) = &self.arena.last_goal
        {
            self.tell_scripts_of_goal(last.team == TEAM_BLUE);
        }
    }

    /// Whose the disc is now, and whether he has it in his hand.
    pub(in crate::engine::session) fn other_disc_touched(&mut self, set: u32, entry: u32, owner: u32, held: bool) {
        let disc = self.disc_number(set, entry);
        let discs = &mut self.scripts.state.discs;
        let object = match disc {
            Some(i) => discs.list.get_mut(i).map(|d| (d.actor, &mut d.had)),
            None => discs.others.get_mut(&(set, entry)).map(|(actor, had)| (*actor, had)),
        };
        let Some((actor, had)) = object else { return };
        let Some(was) = had.change(owner, held) else { return };
        self.scripts.state.objects.touch_version += 1;
        self.tell_touched(actor, was, (owner, held));
    }

    /// Who has the object a script asks about.
    pub(super) fn touched(&self, c: &Call) -> Touched {
        let (actor, discs) = (own_if_unset(c, 0), &self.scripts.state.discs);
        let other = || discs.others.values().find(|(object, _)| *object == actor).map(|(_, had)| had);
        let Some(had) = self.other_disc(actor).map(|i| &discs.list[i].had).or_else(other) else {
            return self.scripts.state.objects.touched(c);
        };
        let team_of = |player: u32| {
            let addr = self.slot_addr.get((player & 0xffff) as usize).copied().flatten();
            addr.and_then(|a| self.peers.get(&a)).map_or(TEAM_SPECTATOR, |p| p.team)
        };
        let objects = &self.scripts.state.objects;
        Touched {
            owner: had.owner,
            held: had.held,
            team: team_of(had.owner),
            free_since: Some(had.free_since),
            free_for: if had.held { 0.0 } else { had.free_since.elapsed().as_secs_f32() },
            last_team: team_of(had.last),
            // Where it is now: only for the main disc is the place kept where it was let go.
            held_at: objects.row(actor).and_then(|r| objects.objects.get(r)).map_or([0.0; 3], |o| o.world.at),
        }
    }

    /// The other disc in this player's hand.
    pub(super) fn other_disc_held_by(&self, player: u64) -> Option<u64> {
        let held = self.scripts.state.discs.list.iter().filter(|d| d.had.held);
        held.into_iter().find(|d| self.actor_of(d.had.owner) == player).map(|d| d.actor)
    }

    pub(super) fn other_disc_home(&self, actor: u64) -> Option<V3> {
        let loose = &self.fixtures.as_ref()?.loose;
        Some(loose.home(self.other_disc(actor)?))
    }

    pub(super) fn forget_when_other_was_held(&mut self, actor: u64) {
        if let Some(i) = self.other_disc(actor) {
            self.scripts.state.discs.list[i].had.free_since = Instant::now();
        }
    }

    /// Whoever takes this disc next steals from no one.
    pub(super) fn nobody_had(&mut self, actor: u64) {
        if let Some(i) = self.other_disc(actor).filter(|_| !self.scripts.silent) {
            let disc = &mut self.scripts.state.discs.list[i];
            disc.tracker.reset();
            disc.had.last = NOBODY;
        }
    }
}

fn millimetres(at: V3) -> [i32; 3] {
    at.map(|m| (m * 1000.0).round() as i32)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_objects::objects::{self, off};
    use super::super::steps_objects::{self, switch_object};
    use super::*;
    use crate::engine::map_file::tests::custom_map;
    use crate::engine::match_facts::MatchFacts;
    use crate::engine::session::server_mute_tests::joined_peer;

    const DISCS: [u64; 2] = [0xd1, 0xd2];
    const TOYS: [u64; 2] = [0xd3, 0xd4];
    const ZONE: u64 = 0xa1;
    const NOBODY_THERE: u64 = Event::NOBODY;

    /// A match by a map's own rules with goals at z = 20 (blue's) and 60 m and two discs beside the main one, numbers 5
    /// and 6. The first goal takes any disc, the second only `d1`.
    fn three_discs(name: &str) -> (Session, u32) {
        let idle = json!({
            "program": 1, "name": "idle", "threads": 1, "vars": [], "functions": [], "values": [],
            "starts": [{"on": "event", "step": 0, "event": "00000000000000e1"}, {"on": "event", "step": 0, "event": format!("{:016x}", symbol("delegate_OnNetTouchGrab"))}],
            "steps": [{"id": "1", "do": "R15NetFlagBaseEnableScoring", "in": {"actor": {"s": "00000000000000b1"}}, "next": []}]
        });
        let level = custom_map(name, Some(idle), |map| {
            let main = map["ids"]["disc"]["level"].clone();
            map["modes"] = json!([{"gametypes": ["echo_arena"], "flow": "scripts", "parts": ["disc", "goals", "loose_objects"], "team_size": 3}]);
            map["requires"].as_array_mut().unwrap().push("objects/1".into());
            for (goal, z) in [(0, 20.0), (1, 60.0)] {
                map["places"]["goals"][goal]["box"]["centre"] = json!([0, 0, z]);
                map["places"]["goals"][goal]["zone_centre"] = json!([0, 0, z]);
            }
            map["places"]["goals"][0]["scored_by"] = "any".into();
            map["places"]["goals"][1]["scored_by"] = json!(["actor/00000000000000d1"]);
            let disc = |id: &str, entry: u8, actor: u64, x: f64| {
                json!({"id": id, "level": main, "entry": entry, "disc": true, "target": format!("actor/{actor:016x}"), "places": [{"at": [x, 0, 40]}]})
            };
            let toy = |id: &str, entry: u8, actor: u64, seen: bool| {
                json!({"id": id, "level": main, "entry": entry, "seen_by_zones": seen, "target": format!("actor/{actor:016x}"), "places": [{"at": [6, 0, 40]}]})
            };
            map["objects"] = json!({"loose": [
                disc("second", 5, DISCS[0], 0.0), disc("third", 6, DISCS[1], 3.0), toy("toy", 7, TOYS[0], true), toy("box", 8, TOYS[1], false)
            ]});
            let loose = &mut map["objects"]["loose"];
            (loose[0]["touch_entry"], loose[2]["touch_entry"]) = (11.into(), 300.into());
            let zone = |id: &str, z: f64, notices: serde_json::Value| {
                json!({"id": id, "target": format!("actor/{ZONE:016x}"), "component": format!("{:016x}", if notices.is_null() { 1 } else { 2 }), "notices": if notices.is_null() { json!(["players"]) } else { notices },
                    "positions": [{"box": {"centre": [0, 0, z], "half": [2, 2, 2]}}]})
            };
            let both = json!(["players", "discs"]);
            map["places"]["zones"] = json!([zone("one", -80.0, both.clone()), zone("next", -83.0, both), zone("for_players", -80.0, serde_json::Value::Null)]);
        });
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level }, 1);
        assert_eq!(s.scripts.state.discs.list.len(), 2);
        // Without them running, what they would hear stays to be read.
        s.scripts.map = None;
        for (slot, team) in [(0, TEAM_BLUE), (1, TEAM_ORANGE)] {
            let a: SocketAddr = format!("10.0.7.{}:1", slot + 1).parse().unwrap();
            let mut p = joined_peer(Uuid::from_u128(200 + slot as u128));
            (p.team, p.slot, p.generation) = (team, Some(slot), Some(0));
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
        }
        s.scripts.heard.clear();
        (s, level as u32)
    }

    fn grab(s: &mut Session, slot: u32, set: u32, entry: u32) {
        s.touch.insert((set.into(), entry), TouchEntry::new(slot, 1));
        s.loose_granted(s.slot_addr[slot as usize].unwrap(), true, set, entry, 1);
    }

    /// `slot`'s game says where the disc in his hand, or that he threw, is.
    fn at(s: &mut Session, slot: u16, (set, entry): (u32, u8), z: f64, speed: f64, held: bool, ms: u32) {
        let record = crate::engine::props::loose::tests::record(entry, [0.0, 0.0, z], [0.0, 0.0, speed], held);
        let mut head = [0u8; 16];
        head[..2].copy_from_slice(&slot.to_le_bytes());
        head[4..8].copy_from_slice(&set.to_le_bytes());
        head[8..12].copy_from_slice(&(ms * 1000).to_le_bytes());
        let from = s.slot_addr[usize::from(slot)].unwrap();
        s.on_mailbox(from, PHYSICS, 7, &crate::engine::props::message_of(&head, &[record]));
        s.other_goals_count();
    }

    fn heard(s: &mut Session, name: &str) -> Vec<(u64, u64)> {
        let name = symbol(name);
        s.scripts.heard.extract_if(.., |e| e.name == name).map(|e| (e.object, e.sender)).collect()
    }

    /// Guards maps with several discs: each scores where the file lets it, for the team that had it, and scripts hear
    /// which disc and which goal it was. The main disc's own state is left alone.
    #[test]
    fn each_disc_scores_where_the_map_lets_it() {
        let (mut s, set) = three_discs("three_discs_score");
        let goals: Vec<u64> = s.arena.goals.iter().map(|g| g.object).collect();
        grab(&mut s, 0, set, 5);
        at(&mut s, 0, (set, 5), 58.0, 0.0, true, 0);
        at(&mut s, 0, (set, 5), 60.5, 0.0, true, 20);
        assert_eq!(heard(&mut s, "delegate_OnFlagBaseScore"), [(goals[1], DISCS[0])]);
        let last = s.arena.last_goal.as_ref().expect("who scored");
        assert_eq!((last.team, last.scorer), (TEAM_BLUE, 0));
        assert!(s.arena.shot.is_none() && s.arena.tracker.owner().is_none(), "nobody had the main disc");

        // The third isn't named there, but the first goal takes any.
        grab(&mut s, 1, set, 6);
        s.open_goals();
        at(&mut s, 1, (set, 6), 58.0, 0.0, true, 0);
        at(&mut s, 1, (set, 6), 60.5, 0.0, true, 20);
        assert!(heard(&mut s, "delegate_OnFlagBaseEnter").iter().all(|e| e.1 == DISCS[0]));
        at(&mut s, 1, (set, 6), 22.0, 0.0, true, 40);
        at(&mut s, 1, (set, 6), 19.5, 0.0, true, 60);
        assert_eq!(heard(&mut s, "delegate_OnFlagBaseScore"), [(goals[0], DISCS[1])]);
        assert_eq!(s.arena.last_goal.as_ref().map(|g| (g.team, g.scorer)), Some((TEAM_ORANGE, 1)));
        assert_eq!(s.other_disc_held_by(s.actor_of(1)), Some(DISCS[1]));
        assert_eq!(s.team_max(), 3, "the map's own team size");
    }

    /// Guards four a side in public arena on a map whose file says five.
    #[test]
    fn a_maps_team_size_is_at_most_what_the_match_allows() {
        let level = custom_map("mpl_arena_five_a_side_test", None, |map| {
            for mode in map["modes"].as_array_mut().unwrap() {
                mode["team_size"] = json!(5);
            }
        });
        let most = |mode: &str| Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol(mode), level }, 1).team_max();
        assert_eq!(["echo_arena", "echo_arena_private"].map(most), [4, 5]);
    }

    /// Guards the score when two discs go in at the same time: the scripts read the points of each from the last goal, so
    /// they hear of the second one frame after the first.
    #[test]
    fn of_two_goals_at_once_each_is_heard_with_its_own_points() {
        let (mut s, set) = three_discs("three_discs_two_goals");
        s.script_points = true;
        let goal_for = Some([symbol("nevt_increment_score_blue"), symbol("nevt_increment_score_red")]);
        s.script_match = Arc::new(MatchFacts { goal_for, ..MatchFacts::default() });
        s.arena.phase = Phase::Playing;
        for (slot, entry, z) in [(0, 5, 58.0), (1, 6, 22.0)] {
            grab(&mut s, slot, set, entry);
            at(&mut s, slot as u16, (set, entry as u8), z, 0.0, true, 0);
        }
        let told = |s: &mut Session| (heard(s, "nevt_increment_score_blue").len(), heard(s, "nevt_increment_score_red").len());
        at(&mut s, 0, (set, 5), 60.5, 0.0, true, 20);
        at(&mut s, 1, (set, 6), 19.5, 0.0, true, 20);
        assert_eq!(told(&mut s), (1, 0));
        assert_eq!(s.arena.last_goal.as_ref().map(|g| (g.team, g.scorer)), Some((TEAM_BLUE, 0)));
        s.scripts.frames += 1;
        s.other_goals_count();
        assert_eq!(told(&mut s), (0, 1));
        assert_eq!(s.arena.last_goal.as_ref().map(|g| (g.team, g.scorer)), Some((TEAM_ORANGE, 1)));
    }

    /// `three_discs` in play, with players who ask for the map's own ids. The number is the main disc's.
    fn in_play(name: &str) -> (Session, u32, u8) {
        let (mut s, set) = three_discs(name);
        let map = s.map.clone().unwrap();
        let level = map.map().levels.iter().find(|l| l.level as u32 == set).unwrap().level;
        for p in s.peers.values_mut() {
            p.equipment = Some(vec![1; 56]);
            p.t.alias = Some(map.alias(s.info.mode, level).unwrap());
        }
        s.arena.phase = Phase::Playing;
        s.open_goals();
        (s, set, map.map().disc.as_ref().unwrap().entry)
    }

    fn has_main_disc(s: &mut Session, slot: u32) {
        s.touch.insert((msg::DISC_OBJECT_ID.into(), 0), TouchEntry::new(slot, 1));
        (s.arena.granted, s.arena.server_disc, s.arena.disc_resets) = (slot, false, 1);
    }

    /// Orange's game's message about all it moves: numbers, places, touch counts.
    fn all_in_one(set: u32, objects: &[(u8, f64, u8)], ms: u32) -> Vec<u8> {
        use crate::engine::props;
        let record = |&(entry, z, count): &(u8, f64, u8)| {
            let mut r = props::loose::tests::record(entry, [0.0, 0.0, z], [0.0, 0.0, -20.0], false);
            props::set_generation(&mut r, count);
            r
        };
        let mut head = [0u8; 16];
        head[0] = 1;
        head[4..8].copy_from_slice(&set.to_le_bytes());
        head[8..12].copy_from_slice(&(ms * 1000).to_le_bytes());
        props::message_of(&head, &objects.iter().map(record).collect::<Vec<_>>())
    }

    /// Orange's game sends it. What blue is told: mailbox key and message.
    fn told(s: &mut Session, data: &[u8]) -> Vec<(u64, Vec<u8>)> {
        let [blue, orange] = [0, 1].map(|slot: usize| s.slot_addr[slot].unwrap());
        s.peers.get_mut(&blue).unwrap().t.queued_mailbox.clear();
        s.on_message(orange, DecodedMessage { size_bytes: data.len() as u32, type_: PHYSICS, mailbox: 7, data: data.to_vec() }, false);
        s.peers[&blue].t.queued_mailbox.iter().filter(|m| m.0 == PHYSICS).map(|m| (m.1, m.2.clone())).collect()
    }

    /// Guards a throw by a player whose game moves other objects too: it sends all of a level in one message, and the main
    /// disc in it scores wherever it stands there. One message goes on, with nothing changed but the disc's count.
    #[test]
    fn the_main_disc_counts_among_other_objects() {
        for (name, before, after) in [("one_message_first", &[][..], &[7][..]), ("one_message_last", &[7], &[]), ("one_message_two", &[7], &[8]), ("one_message_discs", &[5], &[6])] {
            let (mut s, set, main) = in_play(name);
            has_main_disc(&mut s, 1);
            s.arena.disc_resets = 2;
            before.iter().chain(after).for_each(|&entry| grab(&mut s, 1, set, entry));
            let still = |list: &[u32]| list.iter().map(|&e| (e as u8, 40.0, 1)).collect::<Vec<_>>();
            let message = |z, count, ms| all_in_one(set, &[still(before), vec![(main, z, count)], still(after)].concat(), ms);
            assert_eq!(told(&mut s, &message(22.0, 1, 0)), [(7, message(22.0, 2, 0))], "{name}");
            assert!(s.peers[&s.slot_addr[0].unwrap()].t.queued_mailbox_whole.contains(&(7, PHYSICS)), "{name}");
            told(&mut s, &message(19.5, 1, 20));
            assert_eq!(s.arena.last_goal.as_ref().map(|g| (g.team, g.scorer)), Some((TEAM_ORANGE, 1)), "{name}");
            // The server holds it in the goal: his game's word on it comes out of the message.
            (s.arena.frozen, s.arena.server_disc) = (Some((0, 0, 19_500)), true);
            let rest = all_in_one(set, &[still(before), still(after)].concat(), 40);
            assert_eq!(told(&mut s, &message(18.0, 1, 40)), [(7, rest)], "{name}");
        }
    }

    /// Guards the disc after a goal where it goes out with a level's other objects: once still flying and in the next frame
    /// pinned, both self-contained and without the wait between two states of an object.
    #[test]
    fn a_scored_disc_among_other_objects_is_pinned_in_the_next_frame() {
        use crate::engine::props;
        let (mut s, set, main) = in_play("one_message_pinned");
        has_main_disc(&mut s, 1);
        grab(&mut s, 1, set, 7);
        told(&mut s, &all_in_one(set, &[(main, 22.0, 1), (7, 40.0, 1)], 0));
        (s.arena.disc_slot, s.props_slot) = (Some(PROPS_HZ), Some(PROPS_HZ));
        s.arena.goals_armed = true;
        let past_the_goal = told(&mut s, &all_in_one(set, &[(main, 19.5, 1), (7, 40.0, 1)], 20));
        assert_eq!(past_the_goal, [(7, all_in_one(set, &[(7, 40.0, 1)], 20))]);
        let pinned = s.arena.frozen.expect("scored").2 as f32 / 1000.0;
        let blue = s.slot_addr[0].unwrap();
        let places = [1_000_000, 1_008_333].map(|us| {
            let t = &mut s.peers.get_mut(&blue).unwrap().t;
            t.queued_mailbox.clear();
            t.queued_mailbox_whole.clear();
            s.frame_us = us;
            s.disc_frame(false);
            s.loose_frame(1, us);
            let t = &s.peers[&blue].t;
            let discs = t.queued_mailbox.iter().filter(|m| m.0 == PHYSICS && t.queued_mailbox_whole.contains(&(m.1, m.0)) && m.2[4..8] == set.to_le_bytes());
            discs.flat_map(|m| props::records(&m.2)).filter(|r| props::entry_of(r) == main).map(|r| props::place(&r)[2]).collect::<Vec<f32>>()
        });
        let near = |list: &[f32], z: f32| list.len() == 1 && (list[0] - z).abs() < 0.01;
        assert!(near(&places[0], 19.5) && near(&places[1], pinned) && (pinned - 19.5).abs() > 0.05, "{places:?} {pinned}");
    }

    /// Guards against a game that names objects it doesn't have beside those it has: each is judged alone.
    #[test]
    fn only_a_players_own_objects_count_in_one_message() {
        let (mut s, set, main) = in_play("one_message_owners");
        has_main_disc(&mut s, 0);
        grab(&mut s, 0, set, 7);
        for (ms, z) in [(0, 22.0), (20, 19.5)] {
            assert!(told(&mut s, &all_in_one(set, &[(main, z, 1), (7, 40.0, 1)], ms)).is_empty(), "blue has both");
        }
        grab(&mut s, 1, set, 8);
        assert_eq!(told(&mut s, &all_in_one(set, &[(main, 19.5, 1), (7, 40.0, 1), (8, 40.0, 1)], 40)), [(7, all_in_one(set, &[(8, 40.0, 1)], 40))]);
        assert!(s.arena.last_goal.is_none());
        has_main_disc(&mut s, 1);
        assert_eq!(told(&mut s, &all_in_one(set, &[(7, 40.0, 1), (main, 22.0, 1), (8, 40.0, 1)], 60)), [(7, all_in_one(set, &[(main, 22.0, 1), (8, 40.0, 1)], 60))]);
        let without = all_in_one(set, &[(8, 41.0, 1)], 80);
        assert_eq!(told(&mut s, &without), [(7, without)]);
    }

    /// Guards modes whose disc the server doesn't follow: the message goes on as it came, in one piece.
    #[test]
    fn a_disc_the_server_does_not_follow_stays_in_its_message() {
        let (mut s, set, main) = in_play("one_message_not_followed");
        s.follows_disc = false;
        grab(&mut s, 1, set, 7);
        let message = all_in_one(set, &[(main, 22.0, 1), (7, 40.0, 1)], 0);
        assert_eq!(told(&mut s, &message), [(7, message)]);
    }

    /// Guards against a message that ends too early: nothing in it moves the disc.
    #[test]
    fn a_cut_off_message_moves_nothing() {
        let (mut s, set, main) = in_play("one_message_cut");
        has_main_disc(&mut s, 1);
        grab(&mut s, 1, set, 7);
        let before = s.arena.disc_at;
        let whole = all_in_one(set, &[(7, 40.0, 1), (main, 19.5, 1)], 0);
        for keep in (0..64).chain(65..95) {
            told(&mut s, &whole[..keep]);
            assert!(s.arena.last_goal.is_none() && s.arena.disc_at == before, "{keep}");
        }
    }

    /// Guards a player's grabs of one disc after another: his game counts them together, the main disc's too.
    #[test]
    fn grabs_of_all_discs_are_counted_together() {
        let (mut s, set) = three_discs("three_discs_count");
        let from = s.slot_addr[0].unwrap();
        for (seq, object, entry) in [(1u16, msg::DISC_OBJECT_ID, 0u32), (2, set, 5), (3, msg::DISC_OBJECT_ID, 0), (4, set, 6)] {
            let mut ask = [0u8; 0x30];
            ask[..4].copy_from_slice(&object.to_le_bytes());
            ask[4..6].copy_from_slice(&seq.to_le_bytes());
            ask[0x10..0x14].copy_from_slice(&NOBODY.to_le_bytes());
            ask[0x14..0x18].copy_from_slice(&entry.to_le_bytes());
            ask[0x20] = 1;
            s.on_touch(from, &ask);
            if object == set {
                assert_eq!(s.touch[&(set.into(), entry)].owner, 0, "request {seq}");
            }
        }
    }

    /// `slot`'s game asks for an object by its touch number, for `owner`. Whether it was granted, and the answer's number.
    fn ask(s: &mut Session, slot: usize, object: (u32, u32), owner: u32) -> (bool, u32) {
        ask_from(s, slot, object, owner, NOBODY)
    }

    /// The same of an object that is `believed`'s, as far as `slot`'s game knows.
    fn ask_from(s: &mut Session, slot: usize, (set, touch): (u32, u32), owner: u32, believed: u32) -> (bool, u32) {
        let from = s.slot_addr[slot].unwrap();
        let seq = s.touch_seq.get(&(slot, set.into())).map_or(1, |n| n + 1);
        let mut d = vec![0u8; 0x30];
        for (at, word) in [(0, set), (4, seq.into()), (8, slot as u32), (0x0c, owner), (0x10, believed), (0x14, touch), (0x20, 1)] {
            d[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        s.peers.get_mut(&from).unwrap().t.queued_reliable.clear();
        s.on_message(from, DecodedMessage { size_bytes: d.len() as u32, type_: msg::TOUCH_XFER_RELIABLE, mailbox: 0, data: d }, true);
        let sent = &s.peers[&from].t.queued_reliable;
        let answer = sent.iter().find(|m| [msg::TOUCH_GRANTED, msg::TOUCH_DECLINED].contains(&m.0)).expect("an answer");
        (answer.0 == msg::TOUCH_GRANTED, u32::from_le_bytes(answer.1[0x0c..0x10].try_into().unwrap()))
    }

    /// Guards grabs of objects a game counts otherwise among the touchable ones than among the moving ones: the second disc
    /// is 11 there and 5 here, and what is 5 there is another object. The answer has the number that was asked.
    #[test]
    fn a_grab_by_the_touch_number_reaches_the_scripts() {
        let (mut s, set, _) = in_play("touch_numbers");
        assert_eq!(ask(&mut s, 0, (set, 11), 0), (true, 11));
        at(&mut s, 0, (set, 5), 40.0, 0.0, true, 0);
        at(&mut s, 0, (set, 5), 40.0, 0.0, true, 20);
        assert_eq!(heard(&mut s, "delegate_OnNetTouchGrab"), [(DISCS[0], NOBODY_THERE)]);

        assert_eq!(ask(&mut s, 1, (set, 5), 1), (true, 5));
        assert_eq!(s.touch[&(set.into(), 5)].owner, 0, "that was another object");
        assert_eq!(ask(&mut s, 1, (set, 300), 1), (true, 300));
        assert_eq!(s.touch[&(set.into(), 7)].owner, 1);

        assert_eq!(ask(&mut s, 0, (set, 11), NOBODY), (true, 11));
        assert_eq!(s.touch[&(set.into(), 5)].owner, NOBODY);
        assert_eq!(heard(&mut s, "delegate_OnNetTouchRelease"), [(DISCS[0], NOBODY_THERE)]);
    }

    /// Guards the way of the server without map files: whatever a player was granted moves for the others too, with its
    /// message unchanged. 99: the file doesn't name it. 6 and 8: it does, but not that they are touched as 12 and 13.
    #[test]
    fn what_a_player_was_granted_moves_for_the_others() {
        let (mut s, set, _) = in_play("granted_moves");
        for (touch, entry) in [(99, 99), (12, 6), (13, 8)] {
            assert_eq!(ask(&mut s, 1, (set, touch), 1), (true, touch));
            for ms in [0, 20] {
                let state = all_in_one(set, &[(entry, 40.0, 1)], ms);
                assert_eq!(told(&mut s, &state), [(7, state)], "{touch}");
            }
        }
        assert_eq!(heard(&mut s, "delegate_OnNetTouchOwnershipTransfer"), [DISCS[1], TOYS[1]].map(|o| (o, s.actor_of(1))));
        // Nobody gave it to him, then he is the next to have it.
        at(&mut s, 0, (set, 6), 41.0, 0.0, true, 40);
        assert_eq!(s.touch[&(set.into(), 6)].owner, 1);
        assert_eq!(ask(&mut s, 1, (set, 12), NOBODY), (true, 12));
        assert_eq!(ask(&mut s, 0, (set, 12), 0), (true, 12));
        at(&mut s, 0, (set, 6), 41.0, 0.0, true, 40);
        assert_eq!(s.touch[&(set.into(), 6)].owner, 0);
    }

    /// Guards an object of a custom lobby that goes from hand to hand: what the player before still sends of it took it
    /// back out of the new one's hand in the new one's own game, and only a second grab held. It is touched as 11 and moves
    /// as 5; 99 isn't in the file.
    #[test]
    fn in_a_custom_lobby_only_the_new_owner_moves_an_object() {
        let level = custom_map("lobby_hand_to_hand", None, |map| {
            let main = map["ids"]["disc"]["level"].clone();
            map["vars"]["streams"] = json!([[]]);
            map["modes"] = json!([{"gametypes": ["social_2.0"], "flow": "social"}]);
            map["objects"] = json!({"loose": [{"id": "toy", "level": main, "entry": 5, "touch_entry": 11, "target": format!("actor/{:016x}", TOYS[0]), "places": [{"at": [0, 0, 40]}]}]});
        });
        let mut s = Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("social_2.0"), level }, 1);
        for slot in [0, 1] {
            let a: SocketAddr = format!("10.0.8.{}:1", slot + 1).parse().unwrap();
            let mut p = joined_peer(Uuid::from_u128(300 + slot as u128));
            (p.slot, p.generation, p.equipment) = (Some(slot), Some(0), Some(vec![1; 56]));
            p.t.alias = s.map.as_ref().unwrap().alias(s.info.mode, level);
            s.slot_addr[slot] = Some(a);
            s.peers.insert(a, p);
        }
        let set = level as u32;
        let state = |entry, count, ms| all_in_one(set, &[(entry, 40.0, count)], ms);
        let stranger = state(99, 1, 0);
        assert_eq!(told(&mut s, &stranger), [(7, stranger)]);

        assert_eq!(ask(&mut s, 1, (set, 11), 1), (true, 11));
        s.possessions();
        assert_eq!(told(&mut s, &state(5, 1, 20)), [(7, state(5, 1, 20))]);

        assert_eq!(ask_from(&mut s, 0, (set, 11), 0, 1), (true, 11), "the first grab");
        assert_eq!(told(&mut s, &state(5, 1, 40)), [], "no longer his");
        let both = all_in_one(set, &[(5, 40.0, 1), (99, 40.0, 1)], 60);
        assert_eq!(told(&mut s, &both), [(7, state(99, 1, 60))]);

        s.possessions();
        assert_eq!(ask_from(&mut s, 1, (set, 11), 1, 0), (true, 11), "and back");
        assert_eq!(told(&mut s, &state(5, 1, 80)), [(7, state(5, 3, 80))], "under the grant's count");
    }

    /// Guards scripts that listen to a loose object that is no disc.
    #[test]
    fn scripts_hear_of_a_loose_object_in_a_hand() {
        let (mut s, set) = three_discs("loose_object_in_a_hand");
        grab(&mut s, 0, set, 7);
        at(&mut s, 0, (set, 7), 40.0, 0.0, true, 0);
        at(&mut s, 0, (set, 7), 40.0, 0.0, true, 20);
        assert_eq!(heard(&mut s, "delegate_OnNetTouchGrab"), [(TOYS[0], NOBODY_THERE)]);
        assert_eq!(heard(&mut s, "delegate_OnNetTouchOwnershipTransfer"), [(TOYS[0], s.actor_of(0))]);
        at(&mut s, 0, (set, 7), 41.0, 2.0, false, 40);
        assert_eq!(heard(&mut s, "delegate_OnNetTouchRelease"), [(TOYS[0], NOBODY_THERE)]);
    }

    /// Guards zones for discs: each disc and marked object is told of once on its way in and once on its way out of a zone
    /// of two boxes, by its name; a zone for players and an ordinary loose object stay out of it.
    #[test]
    fn zones_notice_discs() {
        let (mut s, _) = three_discs("three_discs_zones");
        let main = s.map.as_ref().and_then(|m| m.disc()).unwrap();
        let told = |s: &mut Session| {
            let now = s.now_us();
            s.loose_frame(1, now);
            steps_objects::before(s);
            let [mut came, mut left] = ["delegate_OnEnter", "delegate_OnExit"].map(|name| {
                let events = s.scripts.heard.extract_if(.., |e| e.name == symbol(name));
                events.map(|e| if (e.object, e.module) == (ZONE, 2) { e.sender } else { 0 }).collect::<Vec<_>>()
            });
            came.sort_unstable();
            left.sort_unstable();
            (came, left)
        };
        assert_eq!(told(&mut s), (vec![], vec![]));
        let mut seen = vec![main, DISCS[0], TOYS[0]];
        seen.sort_unstable();
        let put = |s: &mut Session, z: f32| [main, DISCS[0], TOYS[0], TOYS[1]].into_iter().for_each(|actor| s.flying_put(actor, [0.0, 0.0, z]));
        put(&mut s, -80.0);
        assert_eq!(told(&mut s), (seen.clone(), vec![]));
        put(&mut s, -84.0);
        assert_eq!(told(&mut s), (vec![], vec![]), "into the zone's other box");
        steps_objects::switch_object(&mut s, ZONE, off::OBJECT, false);
        assert_eq!(told(&mut s), (vec![], seen.clone()), "the zone is off");
        steps_objects::switch_object(&mut s, ZONE, off::OBJECT, true);
        assert_eq!(told(&mut s), (seen.clone(), vec![]));
        switch_object(&mut s, DISCS[0], off::OBJECT, false);
        assert_eq!(told(&mut s), (vec![], vec![DISCS[0]]), "the disc is off");
        put(&mut s, 0.0);
        let rest: Vec<u64> = seen.into_iter().filter(|a| *a != DISCS[0]).collect();
        assert_eq!(told(&mut s), (vec![], rest), "put back");
    }

    /// Guards the ways a script takes a disc or another loose object out of a zone: put elsewhere, and switched off. Each time
    /// the zone tells of it once.
    #[test]
    fn scripts_take_things_out_of_a_zone() {
        use super::super::steps_players::tests::run;
        let (mut s, _) = three_discs("three_discs_out");
        let main = s.map.as_ref().and_then(|m| m.disc()).unwrap();
        let told = |s: &mut Session| {
            let now = s.now_us();
            s.loose_frame(1, now);
            steps_objects::before(s);
            ["delegate_OnEnter", "delegate_OnExit"].map(|name| heard(s, name).into_iter().map(|e| e.1).collect::<Vec<_>>())
        };
        told(&mut s);
        for thing in [main, TOYS[0]] {
            let actor = format!(r#""actor": {{"s": "{thing:016x}"}}"#);
            let place = |s: &mut Session, z: i32| run(s, "TransformSetPositionNode", &format!(r#"{{{actor}, "space": {{"i": 2}}, "position": {{"v": [0, 0, {z}]}}}}"#));
            let switch = |s: &mut Session, on: bool| run(s, "EnableActorNode", &format!(r#"{{{actor}, "enable": {{"b": {on}}}}}"#));
            s.flying_put(thing, [0.0, 0.0, -80.0]);
            assert_eq!(told(&mut s), [vec![thing], vec![]]);
            place(&mut s, 5);
            assert_eq!(told(&mut s), [vec![], vec![thing]], "{thing:x} put elsewhere");
            place(&mut s, -80);
            assert_eq!(told(&mut s), [vec![thing], vec![]]);
            switch(&mut s, false);
            assert_eq!(told(&mut s), [vec![], vec![thing]], "{thing:x} is off");
            assert!(told(&mut s).iter().all(Vec::is_empty), "told once");
            switch(&mut s, true);
            assert_eq!(told(&mut s), [vec![thing], vec![]]);
        }
    }

    /// Guards a throw whose player leaves: the server flies the disc on, and the goal is still his team's.
    #[test]
    fn a_disc_flies_on_and_scores_after_its_thrower_left() {
        let (mut s, set) = three_discs("three_discs_leave");
        let thrower = s.slot_addr[0].unwrap();
        grab(&mut s, 0, set, 5);
        at(&mut s, 0, (set, 5), 50.0, 0.0, true, 0);
        at(&mut s, 0, (set, 5), 51.0, 15.0, false, 50);
        s.loose_forget(thrower);
        s.slot_addr[0] = None;
        s.peers.remove(&thrower);
        assert_eq!(s.scripts.state.discs.list[0].had.owner, NOBODY);
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_secs(3) && s.arena.last_goal.is_none() {
            std::thread::sleep(Duration::from_millis(5));
            let now = s.now_us();
            s.loose_frame(1, now);
            s.other_goals_count();
        }
        assert_eq!(s.arena.last_goal.as_ref().map(|g| (g.team, g.scorer)), Some((TEAM_BLUE, NOBODY)));

        // Put back by a script it lies there, and going there was no goal.
        s.open_goals();
        s.scripts.heard.clear();
        s.flying_put(DISCS[0], [0.0, 0.0, 10.0]);
        let now = s.now_us();
        s.loose_frame(2, now);
        assert!(heard(&mut s, "delegate_OnFlagBaseEnter").is_empty());
        assert_eq!(moved(&mut s).iter().map(|(_, b)| b.p[2]).next(), Some(10.0));
        assert!(moved(&mut s).is_empty(), "at rest");
    }

    /// Guards physics and integration as two switches: both must be on again before a disc flies on. A disc that is off
    /// stands still too, and nobody can take it.
    #[test]
    fn a_disc_flies_only_with_both_switches_on() {
        let (mut s, set) = three_discs("three_discs_switches");
        let main = s.map.as_ref().and_then(|m| m.disc()).unwrap();
        for actor in [main, DISCS[0]] {
            let speed = |s: &Session| s.flying_body(actor).unwrap().v[2].round();
            let throw = |s: &mut Session| {
                s.flying_put(actor, [0.0, 0.0, 30.0]);
                s.flying_throw(actor, [0.0, 0.0, 5.0], [0.0; 3]);
            };
            throw(&mut s);
            for (reason, on, then) in [(off::PHYSICS, false, 0.0), (off::INTEGRATION, false, 0.0), (off::PHYSICS, true, 0.0), (off::INTEGRATION, true, 5.0)] {
                switch_object(&mut s, actor, reason, on);
                assert_eq!(speed(&s), then, "{actor:x} {reason} {on}");
            }
            switch_object(&mut s, actor, off::OBJECT, true);
            assert_eq!(speed(&s), 5.0, "on already");
            switch_object(&mut s, actor, off::OBJECT, false);
            assert_eq!(speed(&s), 0.0);
        }
        assert!(s.disc_out_of_reach() && s.loose_locked(set, 5));
        switch_object(&mut s, main, off::OBJECT, true);
        switch_object(&mut s, DISCS[0], off::OBJECT, true);
        assert!(!s.disc_out_of_reach() && !s.loose_locked(set, 5));
    }

    /// Guards the steps that switch physics off and on: the main disc and any other stand still and go on as they flew, but
    /// not out of the hand of who took one in between.
    #[test]
    fn held_still_an_object_goes_on_as_it_flew() {
        let (mut s, set) = three_discs("three_discs_still");
        let main = s.map.as_ref().and_then(|m| m.disc()).unwrap();
        for actor in [main, DISCS[0]] {
            assert!(s.flying(actor));
            s.flying_put(actor, [0.0, 0.0, 30.0]);
            s.flying_throw(actor, [0.0, 0.0, 5.0], [0.0; 3]);
            s.flying_freeze(actor, true);
            s.flying_freeze(actor, true);
            assert_eq!(s.flying_body(actor).unwrap().v, [0.0; 3]);
            s.flying_freeze(actor, false);
            let v = s.flying_body(actor).unwrap().v;
            assert!((v[2] - 5.0).abs() < 0.1, "{v:?}");
        }
        s.flying_freeze(DISCS[0], true);
        grab(&mut s, 0, set, 5);
        s.flying_freeze(DISCS[0], false);
        assert_eq!(s.flying_owner(DISCS[0]), Some((0, false)));

        s.flying_switch(DISCS[0], false);
        assert_eq!(s.flying_owner(DISCS[0]), Some((NOBODY, false)));
        assert!(s.loose_locked(set, 5) && !s.loose_locked(set, 6));
        s.flying_throw(DISCS[0], [0.0, 0.0, 5.0], [0.0; 3]);
        assert_eq!(s.flying_body(DISCS[0]).unwrap().v, [0.0; 3]);
        s.flying_switch(DISCS[0], true);
        assert!(!s.loose_locked(set, 5));
        assert!(!s.flying(0x99));
    }

    /// Guards what the game's own steps do: turning spins what moves by itself without stopping it, what is held still and
    /// what is teleported stands in the turn, and a player's object is left to him.
    #[test]
    fn scripts_turn_what_flies_and_what_stands() {
        let (mut s, set) = three_discs("three_discs_turn");
        let main = s.map.as_ref().and_then(|m| m.disc()).unwrap();
        let turn = objects::about([0.0, 1.0, 0.0], 0.5);
        let stands = |s: &Session, actor: u64, turn: objects::Turn| {
            let b = s.flying_body(actor).unwrap();
            let off = objects::between(b.q, turn);
            assert!(objects::dot(off, off).sqrt() < 0.01 && b.w == [0.0; 3], "{actor:x} {b:?}");
        };
        for actor in [main, DISCS[0]] {
            s.flying_teleport(actor, [0.0, 0.0, 30.0], turn);
            stands(&s, actor, turn);
            s.flying_throw(actor, [0.0, 0.0, 5.0], [0.0; 3]);
            s.flying_turn(actor, objects::NO_TURN);
            let b = s.flying_body(actor).unwrap();
            let spin = -0.5 * frame_hz() as f32;
            assert!((b.v[2] - 5.0).abs() < 0.1 && (b.w[1] - spin).abs() < 1.5, "{actor:x} {b:?}");
            s.flying_freeze(actor, true);
            s.flying_turn(actor, turn);
            stands(&s, actor, turn);
        }
        grab(&mut s, 0, set, 5);
        s.flying_turn(DISCS[0], objects::NO_TURN);
        assert_eq!(s.flying_owner(DISCS[0]).map(|o| o.0), Some(0));
        stands(&s, DISCS[0], turn);
    }

    /// Guards what the game's own step does: a new position gives what moves by itself the speed that gets it there within a
    /// frame, and what is held still stands there.
    #[test]
    fn scripts_place_what_flies_and_what_stands() {
        let (mut s, _) = three_discs("three_discs_place");
        let main = s.map.as_ref().and_then(|m| m.disc()).unwrap();
        for actor in [main, DISCS[0]] {
            s.flying_put(actor, [0.0, 0.0, 30.0]);
            s.flying_throw(actor, [0.0, 0.0, 1.0], [0.0; 3]);
            s.flying_place(actor, [0.1, 0.0, 30.0]);
            let b = s.flying_body(actor).unwrap();
            assert!((b.v[0] - 0.1 * frame_hz() as f32).abs() < 0.2 && b.p[0] < 0.1, "{actor:x} {b:?}");
            s.flying_freeze(actor, true);
            s.flying_place(actor, [0.0, 0.0, 20.0]);
            let b = s.flying_body(actor).unwrap();
            assert!(b.p == [0.0, 0.0, 20.0] && b.v == [0.0; 3], "{actor:x} {b:?}");
        }
    }

    /// What many discs cost in a frame: `cargo test --release discs_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures"]
    fn discs_cost() {
        let (mut s, _) = three_discs("three_discs_cost");
        let time = |s: &mut Session, what: &str| {
            let begin = Instant::now();
            for _ in 0..20_000 {
                s.other_discs_fly();
                let at = Instant::now();
                if let Some(f) = s.fixtures.as_mut() {
                    f.loose.step(crate::engine::walls::doors::Surfaces::from(None), at, at, false);
                }
            }
            println!("{what}: {:.0} ns a frame for 2 discs", begin.elapsed().as_nanos() as f64 / 20_000.0);
        };
        time(&mut s, "at rest");
        for actor in DISCS {
            s.flying_throw(actor, [0.1, 0.0, 0.1], [0.0, 2.0, 0.0]);
        }
        time(&mut s, "flying, no walls near");
    }
}
