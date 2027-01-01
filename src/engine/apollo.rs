//! What the central server gets of an arena match (`feed.rs`): told from the
//! session's own places, which only call the functions here. Nothing is judged.

use super::*;
use crate::engine::feed;

/// A player as they were told of.
#[derive(Clone, PartialEq)]
struct Player {
    addr: SocketAddr,
    team: u8,
    id: i64,
    name: String,
}

/// This match, and what was told of it.
pub(super) struct Apollo {
    game: Option<feed::Game>,
    told: HashMap<u16, Player>,
    rules: Option<u64>,
    links_at: u64,
    held: Option<u16>,
    clock: f32,
    /// The match's replay.
    replay: Option<Option<std::path::PathBuf>>,
    /// Old states of the disc are gone through once more (`replay_before_takeover`).
    pub(super) again: bool,
}

impl Apollo {
    pub(super) fn new(arena: bool, lobby: Uuid) -> Self {
        let game = arena.then(|| feed::Game::open(LEVEL_ARENA, lobby.to_string())).flatten();
        Self { game, told: HashMap::new(), rules: None, links_at: 0, held: None, clock: -1.0, replay: None, again: false }
    }

    /// The match's settings changed: they are told again.
    pub(super) fn rules_changed(&mut self) {
        self.rules = None;
    }
}

impl Session {
    /// The server has the disc.
    pub(super) fn apollo_server_disc(&mut self, owner: u16) {
        self.apollo.held = None;
        self.apollo_event(feed::kind::SERVER_DISC, owner, 0.0, 0, &[]);
    }

    /// A throw the server timed.
    pub(super) fn apollo_threw(&mut self, slot: u16, speed: f32) {
        self.apollo_time();
        self.apollo_event(feed::kind::THROW, slot, speed, 0, &[]);
    }

    /// Tells the central server something about a player.
    pub(super) fn apollo_event(&mut self, kind: u32, slot: u16, value: f32, ty: u64, d: &[u8]) {
        use crate::engine::feed::{flag, kind as k};
        if self.apollo.game.is_none() || (!matches!(kind, k::RULES | k::CLOCK | k::MATCH) && !self.apollo.told.contains_key(&slot)) {
            return;
        }
        let mut flags = 0;
        if self.arena.phase == Phase::Playing {
            flags |= flag::PLAYING;
        }
        let now = Instant::now();
        if let Some(p) = self.slot_addr.get(usize::from(slot)).copied().flatten().and_then(|a| self.peers.get(&a)) {
            if p.pushed_until.is_some_and(|t| now < t) {
                flags |= flag::PUSHED;
            }
        }
        let Some(game) = self.apollo.game.as_mut() else { return };
        game.shows(self.arena.clock, self.server as u32);
        game.event(kind, flags, u32::from(slot), value, clock_us(), ty, d);
    }

    /// A message from a player, as their game sent it.
    pub(super) fn apollo_message(&mut self, from: SocketAddr, ty: u64, d: &[u8]) {
        if self.apollo.game.is_some()
            && let Some(slot) = self.peers.get(&from).and_then(|p| p.slot).and_then(|s| u16::try_from(s).ok())
        {
            self.apollo_event(crate::engine::feed::kind::MESSAGE, slot, 0.0, ty, d);
        }
    }

    /// A state of the disc from the player who has it.
    pub(super) fn apollo_disc(&mut self, from: SocketAddr, slot: u16, d: &[u8]) {
        if self.apollo.game.is_none() || d.len() != 64 {
            return;
        }
        let held = (d[25] & 0xf == 2).then_some(slot);
        if held.is_some() && held != self.apollo.held {
            self.apollo_time();
            self.apollo_link(slot);
        }
        self.apollo.held = held;
        self.apollo_message(from, PHYSICS, d);
    }

    /// The throws timed since the last call. None out of states gone through
    /// once more: each throw counts once.
    pub(super) fn apollo_throws(&mut self) -> Vec<(u16, f32)> {
        let throws = std::mem::take(&mut self.arena.tracker.throw_speeds);
        if self.apollo.again { Vec::new() } else { throws }
    }

    /// The game's clock by now.
    pub(super) fn apollo_time(&mut self) {
        if self.apollo.clock != self.arena.clock {
            self.apollo.clock = self.arena.clock;
            self.apollo_event(crate::engine::feed::kind::CLOCK, 0, self.arena.clock, 0, &[]);
        }
    }

    pub(super) fn apollo_link(&mut self, slot: u16) {
        let Some(p) = self.slot_addr.get(usize::from(slot)).copied().flatten().and_then(|a| self.peers.get(&a)) else { return };
        let Some(ping) = p.t.ping_us() else { return };
        let (loss, stalled) = p.t.recent_link();
        let d = format!(r#"{{"ping_ms":{},"loss_pct":{loss:.1},"stalled_ms":{stalled}}}"#, (ping + 500) / 1000);
        self.apollo_event(crate::engine::feed::kind::LINK, slot, 0.0, 0, d.as_bytes());
    }

    /// Each rules frame: who plays, their settings and their connections.
    pub(super) fn apollo_frame(&mut self) {
        use crate::engine::feed::kind;
        if self.apollo.game.is_none() {
            return;
        }
        if self.apollo.game.as_mut().is_some_and(crate::engine::feed::Game::afresh) {
            self.apollo.told.clear();
            (self.apollo.rules, self.apollo.replay, self.apollo.held, self.apollo.clock) = (None, None, None, -1.0);
        }
        let playing = self.arena.phase == Phase::Playing;
        if self.apollo.rules != Some(crate::engine::balance::generation()) {
            self.apollo.rules = Some(crate::engine::balance::generation());
            let blocks = self.blocks();
            let body = blocks.balance.iter().find(|(l, _)| *l == LEVEL_ARENA).and_then(|(_, b)| crate::engine::balance::overlay(b, &self.own_balance).ok());
            let of = |name: &str| body.as_ref().and_then(|b| crate::engine::balance::document(b, name)).unwrap_or_default();
            let d = serde_json::json!({"mp_arena_punch": of("mp_arena_punch"), "mp_arena_movement": of("mp_arena_movement")}).to_string();
            self.apollo_event(kind::RULES, 0, 0.0, 0, d.as_bytes());
        }
        // Its replay begins with the first launch. Whatever is played without
        // one has none.
        let replay = self.tape.as_ref().map(|t| t.rec.path.clone());
        if self.apollo.replay.is_none() || (self.apollo.replay.as_ref() != Some(&replay) && (replay.is_some() || playing)) {
            let d = serde_json::json!({
                "lobby": self.info.lobby.to_string(), "private": self.arena.private, "unix_ms": crate::engine::replay::unix_ms(),
                "replay": replay.as_ref().and_then(|r| std::path::absolute(r).ok()),
            });
            self.apollo.replay = Some(replay);
            self.apollo_event(kind::MATCH, 0, 0.0, 0, d.to_string().as_bytes());
        }
        if (self.apollo.clock - self.arena.clock).abs() >= 0.03 {
            self.apollo_time();
        }
        let here: Vec<(u16, Player)> = self
            .peers
            .iter()
            .filter(|(_, p)| p.stage == Stage::Joined && matches!(p.team, TEAM_BLUE | TEAM_ORANGE))
            .filter_map(|(a, p)| {
                let slot = u16::try_from(p.slot?).ok()?;
                Some((slot, Player { addr: *a, team: u8::from(p.team == TEAM_ORANGE), id: replay_id(slot, p), name: peer_name(p) }))
            })
            .collect();
        let gone: Vec<u16> = self.apollo.told.iter().filter(|(s, p)| !here.iter().any(|h| h.0 == **s && h.1 == **p)).map(|x| *x.0).collect();
        for slot in gone {
            self.apollo_event(kind::LEFT, slot, 0.0, 0, &[]);
            self.apollo.told.remove(&slot);
        }
        for (slot, p) in here {
            if self.apollo.told.contains_key(&slot) {
                continue;
            }
            // (Below zero: no account known.)
            if let Some(g) = &self.apollo.game {
                g.account(slot.into(), p.id);
            }
            let id = if p.id > 0 { p.id.to_string() } else { String::new() };
            let d = serde_json::json!({"id": id, "name": p.name, "team": p.team}).to_string();
            self.apollo.told.insert(slot, p);
            self.apollo_event(kind::PLAYER, slot, 0.0, 0, d.as_bytes());
            self.apollo_link(slot);
        }
        let now = clock_us();
        if now >= self.apollo.links_at {
            self.apollo.links_at = now + 500_000;
            for slot in self.apollo.told.keys().copied().collect::<Vec<_>>() {
                self.apollo_link(slot);
            }
        }
    }

    pub(super) fn apollo_left(&mut self, addr: SocketAddr) {
        for slot in self.apollo.told.iter().filter(|(_, p)| p.addr == addr).map(|x| *x.0).collect::<Vec<_>>() {
            self.apollo_event(crate::engine::feed::kind::LEFT, slot, 0.0, 0, &[]);
            self.apollo.told.remove(&slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arena() -> Session {
        Session::new(SessionInfo { lobby: Uuid::nil(), mode: crate::sns::symbol("echo_arena"), level: LEVEL_ARENA }, 1)
    }

    #[test]
    fn without_a_central_server_nothing_is_sent() {
        let mut s = arena();
        assert!(s.apollo.game.is_none());
        s.apollo_frame();
        s.apollo_threw(0, 12.0);
        assert!(s.apollo.told.is_empty());
    }

    #[test]
    fn a_throw_gone_through_once_more_is_not_told_again() {
        let mut s = arena();
        s.arena.tracker.throw_speeds.push((3, 12.0));
        assert_eq!(s.apollo_throws(), [(3, 12.0)]);
        s.arena.tracker.throw_speeds.push((3, 12.0));
        s.apollo.again = true;
        assert!(s.apollo_throws().is_empty() && s.arena.tracker.throw_speeds.is_empty());
    }
}
