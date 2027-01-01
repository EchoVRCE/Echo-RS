//! What a map file tells of a match that the map's scripts run (its section `match`), made ready when the file is loaded:
//! while playing, a condition is a few comparisons of numbers.

use echo_server_map::{Against, LooseObject, Match, ServerMap, Teams, When};

use super::session::scripts::VarTable;

/// All of its checks have to hold.
pub struct Condition(Box<[Check]>);

struct Check {
    /// Place of the variable among the scripts'. One that isn't theirs in this mode counts as 0.
    row: usize,
    mask: u64,
    against: Compare,
}

enum Compare {
    OneOf(Box<[u64]>),
    NoneOf(Box<[u64]>),
    Unlike(usize),
}

impl Condition {
    fn new(when: &When, vars: &VarTable) -> Condition {
        let check = |test: &echo_server_map::Test| Check {
            row: vars.place(test.key),
            mask: test.mask,
            against: match &test.against {
                Against::Is(values) => Compare::OneOf(values.clone().into()),
                Against::IsNot(values) => Compare::NoneOf(values.clone().into()),
                Against::Unlike(other) => Compare::Unlike(vars.place(*other)),
            },
        };
        Condition(when.iter().map(check).collect())
    }

    pub fn holds(&self, values: &[u64]) -> bool {
        let value = |row: usize| values.get(row).copied().unwrap_or(0);
        self.0.iter().all(|check| {
            let now = value(check.row) & check.mask;
            match &check.against {
                Compare::OneOf(list) => list.contains(&now),
                Compare::NoneOf(list) => !list.contains(&now),
                Compare::Unlike(other) => value(*other) & check.mask != now,
            }
        })
    }
}

pub struct DiscLock {
    pub when: Condition,
    pub loose_after: Option<Condition>,
}

/// A loose object that has a lock or that scripts can name.
pub struct LooseLock {
    pub level: u64,
    pub entry: u32,
    /// The object scripts know it by.
    pub actor: Option<u64>,
    pub when: Option<Condition>,
}

/// The numbers the server only copies, as places among the scripts' variables.
#[derive(Default)]
pub struct Shown {
    pub state: Option<usize>,
    pub clock: Option<usize>,
    /// Blue, orange.
    pub score: [usize; 2],
    pub rounds: Option<[usize; 2]>,
    pub rounds_played: Option<usize>,
}

#[derive(Default)]
pub struct MatchFacts {
    /// The scripts count points for the teams, and the server follows them.
    pub points: bool,
    pub waits: Option<Condition>,
    pub plays: Option<Condition>,
    pub over: Option<Condition>,
    pub own_goals: Option<Condition>,
    pub rules_screen: Option<Condition>,
    pub shown: Shown,
    /// Events, blue and orange.
    pub goal_for: Option<[u64; 2]>,
    pub won_by: Option<[u64; 2]>,
    pub over_event: Option<u64>,
    pub restart_event: Option<u64>,
    pub disc: Option<DiscLock>,
    pub loose: Vec<LooseLock>,
}

impl MatchFacts {
    pub fn new(row: &Match, map: &ServerMap, vars: &VarTable) -> MatchFacts {
        let ready = |when: &Option<When>| when.as_ref().map(|w| Condition::new(w, vars));
        let both = |t: Teams| [t.blue, t.orange];
        let places = |t: Teams| both(t).map(|key| vars.place(key));
        let lock_of = |id: &str| row.locks.iter().find(|l| l.object == id);
        let loose = |o: &LooseObject| {
            let level = map.levels.iter().find(|l| l.id == o.object.level)?.level;
            let when = lock_of(&o.id).map(|l| Condition::new(&l.when, vars));
            let actor = o.actor.as_ref().map(|a| a.actor);
            (actor.is_some() || when.is_some()).then_some(LooseLock { level, entry: o.object.entry.into(), actor, when })
        };
        MatchFacts {
            points: row.score.is_some(),
            waits: ready(&row.waits),
            plays: ready(&row.plays),
            over: ready(&row.over),
            own_goals: ready(&row.own_goals),
            rules_screen: ready(&row.rules_screen),
            shown: Shown {
                state: row.state.map(|key| vars.place(key)),
                clock: row.clock.map(|key| vars.place(key)),
                score: places(row.score.unwrap_or_default()),
                rounds: row.rounds.map(places),
                rounds_played: row.rounds_played.map(|key| vars.place(key)),
            },
            goal_for: row.goal_for.map(both),
            won_by: row.won_by.map(both),
            over_event: row.over_event,
            restart_event: row.restart_event,
            disc: lock_of("disc").map(|l| DiscLock { when: Condition::new(&l.when, vars), loose_after: ready(&l.loose_after) }),
            loose: map.loose.iter().filter_map(loose).collect(),
        }
    }

    /// Whether the server learns when the match is decided.
    pub fn tells_the_end(&self) -> bool {
        self.over.is_some() || self.over_event.is_some()
    }
}
