//! A payload that the map's own scripts drive. As in the original, the server's engine sees who holds it and moves it along
//! its track; where it stops, waits or drives by itself is up to the scripts.

use std::ops::Range;

use echo_server_map::ServerMap;

use super::*;

/// Bits of the misc state, as the game's own server puts them together; `PAYLOAD_FLOORED` is another.
const PAUSED: u16 = 1;
const DRIVING: u16 = 2;
const ONE_WAY: u16 = 4;
const LOCKED: u16 = 8;
/// m/s. No script gets it faster.
const FASTEST: f32 = 100.0;

pub struct Cart {
    p: Payload,
    /// The level players' games know it by, and its number among the moving objects there. None: they can't see it move.
    space: u64,
    entry: Option<u8>,
    touch_entry: u8,
    /// m/s, for one attacker: what the map says, and what a script set.
    usual_speed: f32,
    speed: f32,
    /// Times the speed, by the number of attackers.
    factors: Vec<f32>,
    /// m/s while it drives itself.
    own_speed: f32,
    switches: u16,
    /// Attackers and defenders that a script made up.
    pretend: [u8; 2],
    /// Attackers and defenders on it, with those.
    claims: [u8; 2],
    /// m/s that the last frame moved it at. 0 at the end of its track and wherever else it stood still: players' games run
    /// it on from here.
    moved_at: f32,
}

/// What a frame did.
#[derive(Default)]
pub struct Ran {
    pub claims_changed: bool,
    pub further: bool,
    /// Rolled back onto its last checkpoint.
    pub returned: bool,
    pub home: bool,
    /// The places of the track's points it reached for the first time.
    pub reached: Range<usize>,
    pub out: Vec<Out>,
}

impl Cart {
    /// None: the map has no payload, or its track leads nowhere.
    pub fn of_file(map: &ServerMap) -> Option<Cart> {
        let (handle, track) = course::payload(map)?;
        let t = map.places.track.as_ref()?;
        let mut p = Payload::new(handle, track);
        p.pace = Pace::of(t);
        // What players' games begin with.
        p.sent = Some((0, 0, 0, 0));
        Some(Cart {
            p,
            space: map.level,
            entry: course::payload_entry(map),
            touch_entry: t.touch_entry,
            usual_speed: t.speed_mps as f32,
            speed: t.speed_mps as f32,
            factors: t.attacker_factor.iter().map(|x| *x as f32).collect(),
            own_speed: t.auto_mps as f32,
            switches: 0,
            pretend: [0; 2],
            claims: [0; 2],
            moved_at: 0.0,
        })
    }

    pub fn touch_entry(&self) -> u8 {
        self.touch_entry
    }

    pub fn seen(&self) -> bool {
        self.entry.is_some()
    }

    pub fn dist(&self) -> f32 {
        self.p.dist
    }

    /// Forward 1, backward -1.
    pub fn direction(&self) -> i8 {
        self.p.direction()
    }

    pub fn claims(&self) -> [u8; 2] {
        self.claims
    }

    /// `Unclaimed`, `attackerPossessed` or `contested`.
    pub fn claim_state(&self) -> u64 {
        match self.claims {
            [0, _] => CLAIM_NONE,
            [_, 0] => CLAIM_ATTACKERS,
            _ => CLAIM_CONTESTED,
        }
    }

    pub fn paused(&self) -> bool {
        self.switches & PAUSED != 0
    }

    pub fn drives_itself(&self) -> bool {
        self.switches & DRIVING != 0
    }

    pub fn locked(&self) -> bool {
        self.switches & LOCKED != 0
    }

    pub fn pause(&mut self, on: bool) {
        self.switch(PAUSED, on);
    }

    pub fn lock(&mut self, on: bool) {
        self.switch(LOCKED, on);
    }

    /// It never rolls back while this is on.
    pub fn one_way(&mut self, on: bool) {
        self.switch(ONE_WAY, on);
    }

    /// Drives by itself, whoever holds it. What players' games must hear of it.
    pub fn drive_itself(&mut self, on: bool, mps: f32) -> Option<Out> {
        let was = (self.drives_itself(), self.own_speed);
        self.switch(DRIVING, on);
        self.own_speed = mps.max(0.0).min(FASTEST);
        let now = (on, self.own_speed);
        (now != was && (on || was.0)).then(|| Out::Reliable(PAYLOAD_AUTODRIVE, autodrive(self.p.handle, on, self.own_speed)))
    }

    /// m/s for one attacker. None: the map's own.
    pub fn set_speed(&mut self, mps: Option<f32>) {
        self.speed = mps.map_or(self.usual_speed, |x| x.max(0.0).min(FASTEST));
    }

    pub fn pretend(&mut self, side: usize, players: u8) {
        self.pretend[side] = players;
    }

    /// Back to the start of its track and unlocked: the stock maps lock it at the end and never unlock it themselves.
    /// What scripts have switched otherwise stays.
    pub fn restart(&mut self) -> Vec<Out> {
        self.lock(false);
        self.p.restart().to_vec()
    }

    fn switch(&mut self, bit: u16, on: bool) {
        self.switches = if on { self.switches | bit } else { self.switches & !bit };
    }

    /// `dt` seconds more. `holding`: attackers and defenders with a hand on it; `origin`: one of those attackers.
    /// `playing`: hands move it at all now.
    pub fn run(&mut self, dt: f32, holding: [u8; 2], origin: u32, playing: bool) -> Ran {
        let mut ran = Ran::default();
        let claims = [0, 1].map(|side| holding[side].saturating_add(self.pretend[side]));
        ran.claims_changed = std::mem::replace(&mut self.claims, claims) != claims;
        let [attackers, defenders] = claims;

        let p = &mut self.p;
        let started_at = p.dist;
        let (last_checkpoint, floor) = p.held_at();
        let was_floored = p.state == PAYLOAD_FLOORED;
        let moves_at = if self.switches & DRIVING != 0 {
            p.idle = 0.0;
            p.speed = self.own_speed;
            p.speed
        } else {
            let wanted = if self.switches & (PAUSED | LOCKED) != 0 || !playing {
                p.idle = 0.0;
                None
            } else {
                let floor = if self.switches & ONE_WAY != 0 { f32::MAX } else { floor };
                let factor = self.factors.get(usize::from(attackers).saturating_sub(1)).or(self.factors.last());
                p.wanted_speed(dt, attackers, defenders, floor, self.speed, factor.copied().unwrap_or(1.0))
            };
            p.speed_up(dt, wanted)
        };
        p.roll(moves_at * dt, last_checkpoint, floor);
        self.moved_at = if p.dist == started_at { 0.0 } else { moves_at };
        let direction = p.direction();
        let before = p.sent.unwrap_or_default();
        if was_floored && before.3 == -1 && direction == 0 && p.dist > floor + 0.01 {
            p.state = 0;
        }
        ran.returned = !was_floored && p.state == PAYLOAD_FLOORED;
        p.hud = (attackers, defenders, direction);

        if playing && p.snap_to_checkpoint() {
            p.next += 1;
            ran.home = p.next == p.track.checkpoints.len();
        }
        ran.further = p.dist > p.furthest;
        p.furthest = p.furthest.max(p.dist);

        let state = (self.switches | p.state, holding[0], holding[1], direction);
        if state != before {
            ran.out.push(Out::Reliable(PAYLOAD_MISC, misc(p.handle, state)));
            ran.out.extend(claim_feedback((before.1, before.2), (state.1, state.2), p.handle, origin));
            p.sent = Some(state);
        }
        ran.reached = p.report_point(&mut ran.out);
        ran
    }

    #[cfg(test)]
    pub fn moved_at(&self) -> f32 {
        self.moved_at
    }

    pub fn near(&self, at: [f32; 3]) -> bool {
        self.p.near(at)
    }

    /// Where the object stands, and its rotation.
    pub fn place(&self) -> ([f32; 3], [f32; 4]) {
        let (at, _, turn) = self.p.pose(1.0);
        (at, turn)
    }

    /// The payload's record for players' games, stamped `now_us`.
    pub fn physics(&self, now_us: u64) -> Option<Vec<u8>> {
        self.p.physics(Movers::Payload(self.entry?), 0, self.space, 1.0, self.moved_at, now_us)
    }
}
