//! Goal trigger geometry for mpl_arena_a, as the game itself tests it.
//!
//! Source: the level's two `CR15FlagBaseCR` entries
//! (`CR15FlagBaseCRWin10/576ed3f8428ebc4b` in package 48037dc70b0ecab2),
//! field +0x80: position, rotation (x, y, z, w) and box half extents, read by
//! echovr.exe at 0x14090fb50. The goal test (0x14098db04..0x14098dd96) takes
//! the disc's move since the last sample as a segment, rotates it into the
//! box's frame and slab-tests it against the box; a goal is the frame the
//! segment starts touching the box. The hit point is where the segment
//! enters the box, which is also where native pins the disc.
//!
//! Values are the exact f32 bits from the resource. The boxes are 2.2 m
//! squares turned 45 degrees about the arena's long axis (a diamond: edges
//! 1.10 m from the centre, corners 1.56 m out) and 8.4 cm deep.

use std::sync::{Arc, LazyLock};

use echo_server_map::{Places, ScoredBy, Team};

use super::msg::LEVEL_ARENA;
use super::session::{TEAM_BLUE, TEAM_ORANGE};
use super::stats;
use crate::sns::symbol;

/// A goal of the level being played.
pub struct Goal {
    pub area: GoalBox,
    /// The object scripts know it by; all bits set when it has none.
    pub object: u64,
    /// None: whoever had the disc last scores here.
    pub defended_by: Option<u8>,
    /// Throws are measured from their release to here (mm).
    pub zone_centre: [f32; 3],
    /// Where the scoring zones after the first begin (metres). None: where the server's own do.
    pub zones_from_m: Option<Vec<f32>>,
    /// Zones with a centre of their own, by rising number: the first that holds a throw wins. If there are any, they count instead of the two above.
    pub zones: Vec<Zone>,
    pub scored_by: Discs,
}

/// Everything within `radius` of `centre` (mm).
pub struct Zone {
    pub n: usize,
    pub centre: [f32; 3],
    pub radius: f32,
}

/// Where a throw at a goal came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Throw {
    pub distance_m: f32,
    /// 0 to 2.
    pub zone: usize,
}

/// The discs a goal takes.
#[derive(Default)]
pub struct Discs {
    /// The map's main disc doesn't score here.
    not_main: bool,
    others: Others,
}

#[derive(Default)]
enum Others {
    #[default]
    None,
    All,
    These(Box<[u64]>),
}

impl Discs {
    fn of_file(scored_by: &ScoredBy, main: Option<u64>) -> Discs {
        match scored_by {
            ScoredBy::MainDisc => Discs::default(),
            ScoredBy::Any => Discs { not_main: false, others: Others::All },
            ScoredBy::These(_, discs) => {
                let names: Box<[u64]> = discs.iter().map(|d| d.actor).collect();
                Discs { not_main: main.is_none_or(|main| !names.contains(&main)), others: Others::These(names) }
            }
        }
    }

    pub fn main(&self) -> bool {
        !self.not_main
    }

    /// Whether the disc with this name, not the main one, scores here.
    pub fn other(&self, disc: u64) -> bool {
        match &self.others {
            Others::None => false,
            Others::All => true,
            Others::These(names) => names.contains(&disc),
        }
    }
}

impl Goal {
    /// A throw released at `start` (mm), as this goal's zones measure it.
    pub fn throw_from(&self, start: [i32; 3]) -> Throw {
        let mm_to = |c: [f32; 3]| {
            let d = [start[0] as f32 - c[0], start[1] as f32 - c[1], start[2] as f32 - c[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        };
        if let Some(zone) = self.zones.iter().find(|zone| mm_to(zone.centre) < zone.radius) {
            return Throw { distance_m: mm_to(zone.centre) / 1000.0, zone: zone.n };
        }
        // The game gives zone 0's points to a throw from outside all of them.
        if let Some(first) = self.zones.first() {
            return Throw { distance_m: mm_to(first.centre) / 1000.0, zone: 0 };
        }
        let distance_m = mm_to(self.zone_centre) / 1000.0;
        Throw { distance_m, zone: self.zone(distance_m) }
    }

    /// A slam dunk.
    pub fn from_inside(&self) -> Throw {
        Throw { distance_m: 0.0, zone: self.zones.first().map_or_else(|| self.zone(0.0), |zone| zone.n) }
    }

    /// The zone at this distance, the farthest one points exist for at most.
    fn zone(&self, distance_m: f32) -> usize {
        match &self.zones_from_m {
            Some(from) => from.iter().filter(|m| distance_m >= **m).count().min(2),
            None => stats::zone_of(distance_m),
        }
    }

    /// The team that scores here with `last`, the team that had the disc last.
    pub fn scoring_team(&self, last: Option<u8>) -> Option<u8> {
        match self.defended_by {
            Some(TEAM_BLUE) => Some(TEAM_ORANGE),
            Some(_) => Some(TEAM_BLUE),
            None => last.filter(|t| matches!(*t, TEAM_BLUE | TEAM_ORANGE)),
        }
    }
}

/// The arena's two goals.
pub fn stock() -> Arc<[Goal]> {
    static STOCK: LazyLock<Arc<[Goal]>> = LazyLock::new(|| {
        let goal = |area, name, team, zone_centre| Goal { area, object: symbol(name), defended_by: Some(team), zone_centre, zones_from_m: None, zones: Vec::new(), scored_by: Discs::default() };
        Arc::new([
            goal(BLUE_GOAL, "blue_goal", TEAM_BLUE, [0.0, 44.0, -36_737.0]),
            goal(ORANGE_GOAL, "orange_goal", TEAM_ORANGE, [0.0, 0.0, 36_708.0]),
        ])
    });
    STOCK.clone()
}

/// The goal a disc goes into on its way from `a` to `b` (metres), and where (mm): the way that starts touching one of those
/// that take it. `touches`: one bit for each goal the way before touched.
pub fn entered(goals: &[Goal], touches: &mut u64, takes: impl Fn(&Goal) -> bool, a: Option<[f32; 3]>, b: [f32; 3]) -> Option<(usize, [i32; 3])> {
    let mut entered = None;
    for (i, g) in goals.iter().enumerate().filter(|(_, g)| takes(g)) {
        let hit = a.and_then(|a| g.area.hit(a, b));
        let bit = 1 << i;
        if *touches & bit == 0 && entered.is_none() {
            entered = hit.map(|h| (i, h.map(|c| (c * 1000.0).round() as i32)));
        }
        *touches = if hit.is_some() { *touches | bit } else { *touches & !bit };
    }
    entered
}

/// The goals of a map file, whose main disc is `main`. One that doesn't name its object gets the arena's name for it, by
/// the team that defends it.
pub fn of_file(places: &Places, main: Option<u64>) -> Arc<[Goal]> {
    let goals = places.goals.iter().map(|g| {
        let (defended_by, name) = match g.defended_by {
            Some(Team::Blue) => (Some(TEAM_BLUE), Some("blue_goal")),
            Some(Team::Orange) => (Some(TEAM_ORANGE), Some("orange_goal")),
            _ => (None, None),
        };
        Goal {
            area: GoalBox { center: g.area.centre.map(|c| c as f32), rot: g.area.rotation.map(|c| c as f32), half: g.area.half.map(|c| c as f32) },
            object: g.object.map(|o| o.actor).or(name.map(symbol)).unwrap_or(u64::MAX),
            defended_by,
            zone_centre: g.zone_centre.map(|c| (c * 1000.0) as f32),
            zones_from_m: g.zones_from_m.as_ref().map(|from| from.iter().map(|m| *m as f32).collect()),
            zones: g.zones.iter().map(|z| Zone { n: z.n.into(), centre: z.centre.map(|c| (c * 1000.0) as f32), radius: (z.radius_m * 1000.0) as f32 }).collect(),
            scored_by: Discs::of_file(&g.scored_by, main),
        }
    });
    goals.collect()
}

/// One goal's trigger box (metres).
pub struct GoalBox {
    pub center: [f32; 3],
    /// Rotation quaternion (x, y, z, w).
    pub rot: [f32; 4],
    pub half: [f32; 3],
}

const fn f(bits: u32) -> f32 {
    f32::from_bits(bits)
}

/// The goal blue defends (flag base team 0, at -z): orange scores here.
pub const BLUE_GOAL: GoalBox = GoalBox {
    center: [f(0x0000_0000), f(0x3d32_81aa), f(0xc210_4924)],
    rot: [f(0x3ec3_ef15), f(0x3f6c_835e), f(0x2482_71cd), f(0x23d8_20a7)],
    half: [f(0x3f8d_c9f4), f(0x3f8d_11ca), f(0x3d2c_a58f)],
};

/// The goal orange defends (flag base team 1, at +z): blue scores here.
pub const ORANGE_GOAL: GoalBox = GoalBox {
    center: [f(0x0000_0000), f(0x0000_0000), f(0x4210_2aab)],
    rot: [f(0xa4b8_79f9), f(0xa4b8_79f9), f(0x3ec3_ef16), f(0x3f6c_835e)],
    half: [f(0x3f8d_c9f3), f(0x3f8d_11ca), f(0x3d2c_a58c)],
};

/// A goal's opening, seen as an ellipse (mm).
struct Mouth {
    centre: [f32; 3],
    /// The way a disc goes in.
    inward: [f32; 3],
    /// The opening's two axes, each divided by its half length.
    across: [[f32; 3]; 2],
    /// The longer half length.
    edge: f32,
    /// A disc may come from either side: a map file doesn't say which is the front.
    both_sides: bool,
}

impl Mouth {
    /// A box's opening is across its thinnest side, and wider than the box by as much as the arena's is.
    fn of(area: &GoalBox) -> Mouth {
        const WIDER: f32 = 1.4;
        let thin = (0..3).min_by(|a, b| area.half[*a].total_cmp(&area.half[*b])).unwrap_or(2);
        let [x, y, z, w] = area.rot;
        let axis = |i: usize| unrotate([-x, -y, -z, w], std::array::from_fn(|k| if k == i { 1.0 } else { 0.0 }));
        let half = |i: usize| area.half[i] * 1000.0 * WIDER;
        let (u, v) = ((thin + 1) % 3, (thin + 2) % 3);
        Mouth {
            centre: area.center.map(|c| c * 1000.0),
            inward: axis(thin),
            across: [u, v].map(|i| axis(i).map(|c| c / half(i))),
            edge: half(u).max(half(v)),
            both_sides: true,
        }
    }

    /// How far in front of the opening `p` is; below 0 behind it.
    fn depth(&self, p: [f32; 3]) -> f32 {
        let d = dot(sub(self.centre, p), self.inward);
        if self.both_sides { d.abs() } else { d }
    }

    fn off_axis(&self, p: [f32; 3]) -> f32 {
        let d = sub(p, self.centre);
        let along = dot(d, self.inward);
        let off: [f32; 3] = std::array::from_fn(|i| d[i] - along * self.inward[i]);
        dot(off, off).sqrt()
    }

    /// Does the straight line from `p` along `v` go in?
    fn meets(&self, p: [f32; 3], v: [f32; 3]) -> bool {
        let speed = dot(v, self.inward);
        if speed == 0.0 || (speed < 0.0 && !self.both_sides) {
            return false;
        }
        let t = dot(sub(self.centre, p), self.inward) / speed;
        let at = sub(std::array::from_fn(|i| p[i] + v[i] * t), self.centre);
        t >= 0.0 && self.across.iter().map(|a| dot(at, *a).powi(2)).sum::<f32>() <= 1.0
    }

    fn within(&self, p: [f32; 3], reach: f32) -> bool {
        self.depth(p) <= reach && (!self.both_sides || self.off_axis(p) <= reach + self.edge)
    }
}

/// Where a map's goals stand, for what is told from the disc's flight: shots, saves, clears.
pub struct Field {
    /// The level whose walls the disc bounces off.
    pub walls: u64,
    goals: Vec<(Option<u8>, Mouth)>,
    /// Half way from blue's goals to orange's, the direction, and half the distance (mm). None: a team has no goal.
    ends: Option<([f32; 3], [f32; 3], f32)>,
}

impl Field {
    pub fn new(goals: &[Goal], walls: u64) -> Field {
        Field::of(goals.iter().map(|g| (g.defended_by, Mouth::of(&g.area))).collect(), walls)
    }

    fn of(goals: Vec<(Option<u8>, Mouth)>, walls: u64) -> Field {
        let middle = |team: u8| {
            let own = goals.iter().filter(|g| g.0 == Some(team)).map(|g| g.1.centre);
            let (n, sum) = own.fold((0.0, [0.0f32; 3]), |(n, s), c| (n + 1.0, std::array::from_fn(|i| s[i] + c[i])));
            (n > 0.0).then(|| sum.map(|c| c / n))
        };
        let ends = middle(TEAM_BLUE).zip(middle(TEAM_ORANGE)).and_then(|(blue, orange)| {
            let way = sub(orange, blue);
            let length = dot(way, way).sqrt();
            (length > 0.0).then(|| (std::array::from_fn(|i| (blue[i] + orange[i]) / 2.0), way.map(|c| c / length), length / 2.0))
        });
        Field { walls, goals, ends }
    }

    /// The arena's: rings of 1.4 m, 36 m out on the long axis.
    pub fn stock() -> &'static Field {
        static STOCK: LazyLock<Field> = LazyLock::new(|| {
            let edge = stats::GOAL_RADIUS as f32 * 1.1;
            let goal = |team, side: f32| {
                let across = [[1.0 / edge, 0.0, 0.0], [0.0, 1.0 / edge, 0.0]];
                let mouth = Mouth { centre: [0.0, 0.0, stats::GOAL_DEPTH as f32 * side], inward: [0.0, 0.0, side], across, edge, both_sides: false };
                (Some(team), mouth)
            };
            Field::of(vec![goal(TEAM_BLUE, -1.0), goal(TEAM_ORANGE, 1.0)], LEVEL_ARENA)
        });
        &STOCK
    }

    /// The goals `team` scores in.
    fn targets(&self, team: u8) -> impl Iterator<Item = &Mouth> {
        self.goals.iter().filter(move |g| g.0 != Some(team)).map(|g| &g.1)
    }

    /// Does the straight line from `p` along `v` go into a goal `team` scores in?
    pub fn on_goal(&self, team: u8, p: [i32; 3], v: [f32; 3]) -> bool {
        self.targets(team).any(|m| m.meets(mm(p), v))
    }

    /// Whether a throw of `team`'s from `start` was taken at `at`, close in front of a goal it had come toward.
    pub fn in_save_zone(&self, team: u8, start: [i32; 3], at: [i32; 3]) -> bool {
        const BESIDE: f32 = stats::SAVE_ZONE_RADIUS_MM - stats::GOAL_RADIUS as f32 * 1.1;
        let (start, at) = (mm(start), mm(at));
        self.targets(team).any(|m| {
            let depth = m.depth(at);
            depth < m.depth(start) && (-1_000.0..=stats::SAVE_ZONE_DEPTH_MM).contains(&depth) && m.off_axis(at) <= m.edge + BESIDE
        })
    }

    pub fn near_target(&self, team: u8, p: [i32; 3], reach_mm: f32) -> bool {
        self.targets(team).any(|m| m.within(mm(p), reach_mm))
    }

    pub fn near_own(&self, team: u8, p: [i32; 3], reach_mm: f32) -> bool {
        self.goals.iter().any(|g| g.0 == Some(team) && g.1.within(mm(p), reach_mm))
    }

    /// How far `p` is on `team`'s way from its own goal to the other: -1 at its own, 0 half way, 1 at the other.
    pub fn upfield(&self, team: u8, p: [i32; 3]) -> Option<f32> {
        let (middle, way, half) = self.ends?;
        let to_orange = dot(sub(mm(p), middle), way) / half;
        Some(if team == TEAM_BLUE { to_orange } else { -to_orange })
    }

    /// Does a disc with speed `v` move from `team`'s own end to the other?
    pub fn goes_upfield(&self, team: u8, v: [f32; 3]) -> bool {
        self.ends.is_some_and(|(_, way, _)| if team == TEAM_BLUE { dot(v, way) > 0.0 } else { dot(v, way) < 0.0 })
    }
}

fn mm(p: [i32; 3]) -> [f32; 3] {
    p.map(|c| c as f32)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `v` rotated by the inverse of `q` (world into the box's frame).
fn unrotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let (u, w) = ([-q[0] / n, -q[1] / n, -q[2] / n], q[3] / n);
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [0, 1, 2].map(|i| v[i] + w * t[i] + ut[i])
}

impl GoalBox {
    /// Where the segment `a`→`b` (metres) enters the box, if it touches it.
    pub fn hit(&self, a: [f32; 3], b: [f32; 3]) -> Option<[f32; 3]> {
        let d = [0, 1, 2].map(|i| b[i] - a[i]);
        let p = unrotate(self.rot, [0, 1, 2].map(|i| a[i] - self.center[i]));
        let ld = unrotate(self.rot, d);
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        for i in 0..3 {
            let (lo, hi) = (-self.half[i], self.half[i]);
            if ld[i].abs() <= 1e-6 {
                if p[i] < lo || p[i] > hi {
                    return None;
                }
            } else {
                let (ta, tb) = ((lo - p[i]) / ld[i], (hi - p[i]) / ld[i]);
                t0 = t0.max(ta.min(tb));
                t1 = t1.min(ta.max(tb));
                if t0 > t1 {
                    return None;
                }
            }
        }
        Some([0, 1, 2].map(|i| a[i] + d[i] * t0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards the arena's zones (8 m around a point 0.67 m behind each goal) and a map's own in their place.
    #[test]
    fn zones_are_the_goal_s_own() {
        let goals = stock();
        let (blue, orange) = (&goals[0], &goals[1]);
        assert!((orange.throw_from([0, 0, 36_000 - 7_500]).distance_m - 8.208).abs() < 0.01);
        let zone = |g: &Goal, start| g.throw_from(start).zone;
        assert_eq!(zone(orange, [0, 0, 36_000 - 7_500]), 1);
        assert_eq!(zone(orange, [0, 0, 36_000 - 7_000]), 0);
        assert_eq!(zone(blue, [0, 44, -36_000 + 7_000]), 0, "the goal at -z");
        assert_eq!(zone(blue, [0, 0, 36_000 - 7_000]), 2, "its zones are around the other end");
        let own = |zones_from_m| Goal { area: BLUE_GOAL, object: 1, defended_by: None, zone_centre: [0.0; 3], zones_from_m: Some(zones_from_m), zones: Vec::new(), scored_by: Discs::default() };
        assert_eq!([4.9, 5.0, 25.0, 45.0].map(|m| own(vec![5.0, 20.0, 40.0]).zone(m)), [0, 1, 2, 2], "no points beyond the third");
        assert_eq!(own(vec![]).zone(60.0), 0);
        // Balls with centres of their own, the middle zone not used. In two at once it is the lower number, even if the
        // other ball is smaller; beyond all it is zone 0.
        let ball = |n, x: f32, radius| Zone { n, centre: [x, 0.0, 0.0], radius };
        let apart = Goal { zones: vec![ball(0, 0.0, 5_000.0), ball(1, 2_000.0, 1_000.0), ball(2, 20_000.0, 3_000.0)], ..own(vec![5.0]) };
        assert_eq!([0, 2_000, 10_000, 18_000, 90_000].map(|x| apart.throw_from([x, 0, 0]).zone), [0, 0, 0, 2, 0]);
        assert_eq!((apart.throw_from([18_000, 0, 0]).distance_m, apart.from_inside().zone), (2.0, 0));
        assert_eq!((own(vec![]).scoring_team(Some(TEAM_ORANGE)), own(vec![]).scoring_team(None)), (Some(TEAM_ORANGE), None));
    }

    /// Guards saves, clears and shots on a map whose goals stand elsewhere: here 20 m apart along x, 5 m up.
    #[test]
    fn a_field_is_where_the_goals_are() {
        let turned = std::f32::consts::FRAC_1_SQRT_2;
        let goal = |x: f32, team| Goal {
            area: GoalBox { center: [x, 5.0, 0.0], rot: [0.0, turned, 0.0, turned], half: [1.1, 1.1, 0.04] },
            object: 1,
            defended_by: Some(team),
            zone_centre: [x, 5.0, 0.0],
            zones_from_m: None,
            zones: Vec::new(),
            scored_by: Discs::default(),
        };
        let f = Field::new(&[goal(30.0, TEAM_BLUE), goal(50.0, TEAM_ORANGE)], 7);
        let middle = [40_000, 5_000, 0];
        assert!(f.on_goal(TEAM_BLUE, middle, [9.0, 0.0, 0.0]) && f.on_goal(TEAM_ORANGE, middle, [-9.0, 0.0, 0.0]));
        assert!(!f.on_goal(TEAM_BLUE, middle, [-9.0, 0.0, 0.0]), "its own goal");
        assert!(!f.on_goal(TEAM_BLUE, middle, [9.0, 2.0, 0.0]), "2 m over it");
        assert!(!f.on_goal(TEAM_BLUE, middle, [0.0, 0.0, 9.0]), "where the arena's goal is");
        assert!(f.in_save_zone(TEAM_BLUE, middle, [44_000, 5_000, 3_000]));
        assert!(!f.in_save_zone(TEAM_BLUE, middle, [36_000, 5_000, 0]), "the other way");
        assert!(f.near_own(TEAM_ORANGE, [46_000, 5_000, 0], 5_000.0) && !f.near_own(TEAM_BLUE, [46_000, 5_000, 0], 5_000.0));
        assert_eq!([30_000, 40_000, 50_000].map(|x| f.upfield(TEAM_BLUE, [x, 5_000, 0]).map(f32::round)), [-1.0, 0.0, 1.0].map(Some));
        assert!(f.goes_upfield(TEAM_ORANGE, [-1.0, 0.0, 9.0]));
        assert!(Field::new(&[goal(30.0, TEAM_BLUE)], 7).upfield(TEAM_BLUE, middle).is_none(), "one goal has no other end");
    }

    /// Guards the order of the rules: what the host set, then the map's distances, then the server's.
    #[test]
    fn points_follow_the_host_then_the_map_then_the_arena() {
        use crate::engine::balance::Scoring;
        let stock = stock();
        let own = Goal { area: BLUE_GOAL, object: 1, defended_by: None, zone_centre: [0.0; 3], zones_from_m: Some(vec![1.0]), zones: Vec::new(), scored_by: Discs::default() };
        let points = |sc: Scoring, g: &Goal, d| sc.points(d, g.zone(d));
        let close = Scoring { close_points: 1, close_m: 2.0, ..Scoring::default() };
        assert_eq!(points(close, &own, 1.5), Some(1), "the host's close zone");
        assert_eq!(points(Scoring { two_pointers: false, ..Scoring::default() }, &own, 0.5), None, "his 2-pointers off");
        assert_eq!(points(Scoring::default(), &own, 1.5), Some(3), "the map's distances");
        assert_eq!(points(Scoring::default(), &stock[1], 1.5), Some(2), "the arena's");
    }

    fn m(v: [i32; 3]) -> [f32; 3] {
        v.map(|c| c as f32 / 1000.0)
    }

    #[test]
    fn native_goal_pins_where_native_did() {
        // native-20261111 t=113.166..113.181: the owner's disc crossing into
        // the orange goal; native pinned it on the box face, depth 36000.
        let h = ORANGE_GOAL.hit(m([-346, 465, 35995]), m([-345, 459, 36014])).expect("goal");
        let mm = h.map(|c| (c * 1000.0).round() as i32);
        assert_eq!(mm[2], 36000);
        assert!((mm[0] + 346).abs() <= 1 && (mm[1] - 464).abs() <= 1, "{mm:?}");
        // A move that stays in front of the box does not touch it.
        assert!(ORANGE_GOAL.hit(m([-347, 471, 35975]), m([-346, 465, 35995])).is_none());
    }

    #[test]
    fn diamond_not_circle() {
        let through = |g: &GoalBox, x: f32, y: f32| {
            let z = g.center[2];
            g.hit([x, y + g.center[1], z - 1.0], [x, y + g.center[1], z + 1.0]).is_some()
        };
        for g in [&BLUE_GOAL, &ORANGE_GOAL] {
            assert!(through(g, 0.0, 0.0));
            // On an axis the corner is 1.56 m out.
            assert!(through(g, 1.5, 0.0) && through(g, 0.0, -1.5));
            // On a diagonal the edge is 1.10 m out: 1.0 m in x and y misses.
            assert!(through(g, 0.75, 0.75));
            assert!(!through(g, 1.0, 1.0) && !through(g, -1.0, 0.9));
            assert!(!through(g, 1.6, 0.0));
        }
    }

    #[test]
    fn short_of_the_box_is_no_goal() {
        assert!(ORANGE_GOAL.hit([0.0, 0.0, 35.0], [0.0, 0.0, 35.99]).is_none());
        assert!(BLUE_GOAL.hit([0.0, 0.0, -35.0], [0.0, 0.0, -36.04]).is_some());
        assert!(BLUE_GOAL.hit([0.0, 0.0, -35.0], [0.0, 0.0, -36.02]).is_none());
    }
}
