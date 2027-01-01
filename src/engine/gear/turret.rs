//! What the turrets of a map (`steps_turrets`) see and hit.

use super::super::walls::doors::for_shots;
use super::*;

/// No body part in particular, and no gun.
const PART_NONE: u32 = 0;
const NO_GUN: [u8; 8] = [0xff; 8];
/// How far a turret aims ahead of a target that moves, and how fast that one must be.
const LEAD: f32 = 0.5;
const LEAD_FROM: f32 = 1.0;
/// How far from the turret the way of a shot that a player's game reports may pass: turrets move while it flies.
const REPORT_OFF: f32 = 2.0;

/// The turret itself: its own walls and its own health box let its shots out.
#[derive(Clone, Copy, Debug)]
pub struct TurretBody {
    pub object: u64,
    pub breakable: Option<u16>,
}

pub enum Shot {
    Flies,
    /// Something else than a player stopped it.
    Ends,
    Hits(SocketAddr),
}

impl Gear {
    /// Where there was no more time to look, the way counts as blocked.
    fn turret_way(&self, own: TurretBody, a: [f32; 3], b: [f32; 3]) -> bool {
        let walls = for_shots(self.map_walls.as_deref(), u64::from_le_bytes(self.space)).without(own.object);
        !walls.blocked(a, b, 0.0) && !walls.used_up() && !self.barrier_blocked(a, b, 0.0, own.breakable)
    }

    fn turret_aim(&self, who: &SocketAddr) -> Option<[f32; 3]> {
        self.bodies.get(who).map(|(_, head)| [head[0], head[1] - BODY_DROP, head[2]])
    }

    /// Whom a turret at `from` aims at: whom it had, as long as he lives, is within `range` and in sight, else the nearest
    /// player who is. As in the game it has no side.
    pub fn turret_target(&self, own: TurretBody, from: [f32; 3], range: f32, had: Option<SocketAddr>) -> Option<SocketAddr> {
        let near = |who: &SocketAddr| self.turret_aim(who).map(|at| (dist(from, at), at)).filter(|(far, _)| *far <= range);
        if let Some((_, at)) = had.as_ref().filter(|who| self.turret_may_hurt(who)).and_then(near)
            && self.turret_way(own, from, at)
        {
            return had;
        }
        let mut best: Option<(f32, SocketAddr)> = None;
        for who in self.bodies.keys().filter(|who| self.turret_may_hurt(who)) {
            if let Some((far, at)) = near(who)
                && best.is_none_or(|(least, _)| far < least)
                && self.turret_way(own, from, at)
            {
                best = Some((far, *who));
            }
        }
        best.map(|(_, who)| who)
    }

    fn turret_may_hurt(&self, who: &SocketAddr) -> bool {
        self.alive(*who) && self.teams.get(who).is_some_and(|team| *team <= 1)
    }

    /// The way a shot at `who` takes from `from`. `speed`: his.
    pub fn turret_dir(&self, from: [f32; 3], who: &SocketAddr, speed: [f32; 3]) -> Option<[f32; 3]> {
        let at = self.turret_aim(who)?;
        let fast = dist(speed, [0.0; 3]);
        let lead = if fast > LEAD_FROM { LEAD / fast } else { 0.0 };
        let way: [f32; 3] = std::array::from_fn(|k| at[k] + speed[k] * lead - from[k]);
        let far = dist(way, [0.0; 3]);
        (far > 1e-3).then(|| way.map(|x| x / far))
    }

    /// What a turret's shot meets on its way from `a` along `d`.
    pub fn turret_shot(&self, own: TurretBody, a: [f32; 3], d: [f32; 3]) -> Shot {
        let bodies = self.bodies.iter().filter(|(who, _)| self.turret_may_hurt(who));
        let first = bodies.filter_map(|(who, (_, head))| Some((enters_body(a, d, *head)?, *who))).min_by(|x, y| x.0.total_cmp(&y.0));
        let part = first.map_or(1.0, |(t, _)| t);
        if !self.turret_way(own, a, std::array::from_fn(|k| a[k] + d[k] * part)) {
            return Shot::Ends;
        }
        first.map_or(Shot::Flies, |(_, who)| Shot::Hits(who))
    }

    /// A turret's shot along `dir` hits a player. Nobody gets the credit.
    pub fn turret_hurts(&mut self, who: SocketAddr, damage: f32, dir: [f32; 3]) -> Vec<Out> {
        let Some(at) = self.turret_aim(&who) else { return Vec::new() };
        self.shot_dir = Some(dir);
        self.hurt(who, damage, Harm::Shot(PART_NONE), at, NO_GUN, None)
    }

    /// Whether a player's game reports what a turret of the map did to somebody: a hit without gun and shooter whose way
    /// comes from a turret. The server works those out itself, and every game reports its own copy of the shot.
    pub(super) fn is_turret_report(&self, d: &[u8]) -> bool {
        if self.map_turrets.is_empty() || d.len() != 64 || d[..8] != NO_GUN || d[56..] != NO_GUN || d[40..44] != BODY_OBJECT {
            return false;
        }
        let (dir, at) = (f3(d, 8), f3(d, 20));
        self.map_turrets.iter().any(|turret| {
            let back: [f32; 3] = std::array::from_fn(|k| at[k] - turret[k]);
            let along = (0..3).map(|k| back[k] * dir[k]).sum::<f32>().max(0.0);
            dist(back, dir.map(|x| x * along)) <= REPORT_OFF
        })
    }
}

/// Which part of the way `d` from `a` lies before a body, an upright cylinder below `head`.
fn enters_body(a: [f32; 3], d: [f32; 3], head: [f32; 3]) -> Option<f32> {
    let (mut from, mut to) = (0.0f32, 1.0f32);
    let (low, high) = (head[1] - BODY_HEIGHT - a[1], head[1] - a[1]);
    if d[1].abs() > 1e-6 {
        let (s, t) = (low / d[1], high / d[1]);
        (from, to) = (from.max(s.min(t)), to.min(s.max(t)));
    } else if low > 0.0 || high < 0.0 {
        return None;
    }
    let (x, z) = (a[0] - head[0], a[2] - head[2]);
    let (along, across) = (x * d[0] + z * d[2], x * x + z * z - BODY_RADIUS * BODY_RADIUS);
    let square = d[0] * d[0] + d[2] * d[2];
    if square > 1e-9 {
        let root = along * along - square * across;
        if root < 0.0 {
            return None;
        }
        (from, to) = (from.max((-along - root.sqrt()) / square), to.min((-along + root.sqrt()) / square));
    } else if across > 0.0 {
        return None;
    }
    (from <= to).then_some(from)
}
