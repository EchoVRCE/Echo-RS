//! What a map's scripts may cause outside their own match. A map file can come
//! from anybody, so all that its scripts send, to players, to the backend and
//! into the log, passes here, whichever step or built-in rule sends it.
//!
//! While a match's scripts run, its [`Gate`] is open on this thread and
//! [`running`] says so to `Transport::queue_reliable`. Each player has a
//! [`Share`] for each pass and each second. Above it, messages that only say how
//! things are now wait, the newest in place of the older ones, and all others
//! are dropped. Honest maps stay far below and are not changed in any way.

use std::cell::Cell;
use std::time::{Duration, Instant};

use tracing::Event;
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use super::gear::HEALTH_BROADCAST;
use super::msg::{ASSIGN_TEAM_RESPONSE, ENTRANT_TEAM_CHANGED, EQUIPMENT, OWNER_STATE, STAT_UPDATE, TEAM_STAT_UPDATE};
use crate::wire::pb;
use crate::wire::pb::envelope::Message as Em;
use crate::wire::pb::lobby_session_event_message::Code;

/// Messages to each player. The step for events stops at 320 a second by itself.
const IN_A_PASS: u32 = 256;
const IN_A_SECOND: u32 = 512;
const BYTES_A_SECOND: usize = 128 * 1024;
/// Messages that may wait for a player whose game doesn't answer.
const QUEUED: usize = 1024;
/// Enough for one of each state about each player.
const STATES: usize = 80;
/// Messages to the backend for the whole match: at a match's end one for each player.
const BACKEND_A_SECOND: u32 = 64;
const LOCK_EVERY: Duration = Duration::from_secs(1);
const LOG_LINES_A_SECOND: u32 = 20;
const LOG_LINES: u32 = 1000;
/// Events from a player's game to the scripts (FORMAT.md, section 7).
const SAID_A_SECOND: u8 = 40;
const SAID_OF_ONE_KIND: u8 = 20;

/// What didn't go out since the match began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    pub messages: u64,
    pub backend: u64,
    pub log_lines: u64,
    /// To the scripts themselves and to the match's rules.
    pub events: u64,
}

#[derive(Clone, Copy, Default)]
struct Pass {
    /// Counts from 1; 0: no scripts run on this thread now.
    number: u64,
    second: u64,
    log_lines: u32,
    states_wait: bool,
    dropped: Dropped,
}

thread_local! {
    static PASS: Cell<Pass> = const { Cell::new(Pass { number: 0, second: 0, log_lines: 0, states_wait: false, dropped: Dropped { messages: 0, backend: 0, log_lines: 0, events: 0 } }) };
}

/// The number and the second of the pass, while scripts run.
pub fn running() -> Option<(u64, u64)> {
    let pass = PASS.get();
    (pass.number != 0).then_some((pass.number, pass.second))
}

fn note(change: impl FnOnce(&mut Pass)) {
    let mut pass = PASS.get();
    change(&mut pass);
    PASS.set(pass);
}

/// An event that scripts caused had no room in the match's own lists.
pub fn event_dropped() {
    note(|pass| pass.dropped.events += 1);
}

/// One match's gate.
#[derive(Default)]
pub struct Gate {
    began: Option<Instant>,
    pass: Pass,
    /// Lines in the log since the match began.
    logged: u32,
    backend_left: u32,
    /// Where in the backend's list this pass begins.
    backend_from: usize,
    lock_waits: bool,
    lock_sent: Option<Instant>,
    told: bool,
}

impl Gate {
    /// From now on everything on this thread is the scripts' doing. True: states wait for players
    /// (`Transport::queue_waiting_states`).
    pub fn open(&mut self, now: Instant, backend: &[pb::Envelope]) -> bool {
        let second = now.duration_since(*self.began.get_or_insert(now)).as_secs();
        if self.pass.number == 0 || self.pass.second != second {
            self.pass.second = second;
            self.pass.log_lines = LOG_LINES_A_SECOND.min(LOG_LINES.saturating_sub(self.logged));
            self.backend_left = BACKEND_A_SECOND;
        }
        self.pass.number += 1;
        self.backend_from = backend.len();
        let waited = std::mem::take(&mut self.pass.states_wait);
        PASS.set(self.pass);
        waited
    }

    /// Something that scripts sent waits until it may go out.
    pub fn has_waiting(&self) -> bool {
        self.lock_waits || self.pass.states_wait
    }

    /// Cuts what the pass has for the backend so far to what it may send. The lobby service only needs the last word
    /// on the match's lock: see [`Gate::lock_is_due`].
    pub fn sweep(&mut self, backend: &mut Vec<pb::Envelope>) {
        if backend.len() <= self.backend_from {
            return;
        }
        let mut kept = self.backend_from;
        for k in self.backend_from..backend.len() {
            if is_lock(&backend[k]) {
                self.lock_waits = true;
            } else if self.backend_left == 0 {
                note(|pass| pass.dropped.backend += 1);
            } else {
                self.backend_left -= 1;
                backend.swap(kept, k);
                kept += 1;
            }
        }
        backend.truncate(kept);
        self.backend_from = kept;
    }

    /// The lock changed, and the lobby service may hear of it now.
    pub fn lock_is_due(&mut self, now: Instant) -> bool {
        let due = self.lock_waits && self.lock_sent.is_none_or(|t| now.duration_since(t) >= LOCK_EVERY);
        if due {
            self.lock_waits = false;
            self.lock_sent = Some(now);
        }
        due
    }

    /// The scripts are done. Some: something was dropped, for the first time in this match.
    pub fn close(&mut self) -> Option<Dropped> {
        let left = self.pass.log_lines;
        self.pass = PASS.take();
        self.logged += left - self.pass.log_lines;
        let first = !self.told && self.pass.dropped != Dropped::default();
        self.told |= first;
        first.then_some(self.pass.dropped)
    }
}

fn is_lock(message: &pb::Envelope) -> bool {
    matches!(&message.message, Some(Em::LobbySessionEvent(e)) if e.code == Code::Locked as i32 || e.code == Code::Unlocked as i32)
}

/// What one player gets of a match's scripts.
#[derive(Default)]
pub struct Share {
    pass: u64,
    second: u64,
    in_pass: u32,
    in_second: u32,
    bytes: usize,
    /// States that came when there was no room: type, whom it is about, and the message.
    waiting: Vec<(u64, u32, Vec<u8>)>,
}

impl Share {
    /// Whether a message of the scripts goes out now, with `queued` before it.
    pub fn takes(&mut self, now: (u64, u64), ty: u64, data: &[u8], queued: usize) -> bool {
        let about = state_of(ty, data);
        if let Some(about) = about
            && let Some(old) = self.waiting.iter_mut().find(|w| (w.0, w.1) == (ty, about))
        {
            old.2.clear();
            old.2.extend_from_slice(data);
            return false;
        }
        if self.has_room(now, data.len(), queued) {
            return true;
        }
        match about {
            Some(about) if self.waiting.len() < STATES => {
                self.waiting.push((ty, about, data.to_vec()));
                note(|pass| pass.states_wait = true);
            }
            _ => note(|pass| pass.dropped.messages += 1),
        }
        false
    }

    /// The server itself says how things are now: what waits about the same is of before.
    pub fn outdated(&mut self, ty: u64, data: &[u8]) {
        if !self.waiting.is_empty()
            && let Some(about) = state_of(ty, data)
        {
            self.waiting.retain(|w| (w.0, w.1) != (ty, about));
        }
    }

    /// The longest waiting state, if it may go out now.
    pub fn next_waiting(&mut self, now: (u64, u64), queued: usize) -> Option<(u64, Vec<u8>)> {
        let len = self.waiting.first()?.2.len();
        if !self.has_room(now, len, queued) {
            note(|pass| pass.states_wait = true);
            return None;
        }
        let (ty, _, data) = self.waiting.remove(0);
        Some((ty, data))
    }

    fn has_room(&mut self, (pass, second): (u64, u64), len: usize, queued: usize) -> bool {
        if self.pass != pass {
            (self.pass, self.in_pass) = (pass, 0);
        }
        if self.second != second {
            (self.second, self.in_second, self.bytes) = (second, 0, 0);
        }
        let room = self.in_pass < IN_A_PASS && self.in_second < IN_A_SECOND && self.bytes + len <= BYTES_A_SECOND && queued < QUEUED;
        if room {
            self.in_pass += 1;
            self.in_second += 1;
            self.bytes += len;
        }
        room
    }
}

/// Whom a message is about that only says how things are now, so that a newer one makes it useless.
fn state_of(ty: u64, data: &[u8]) -> Option<u32> {
    let at = match ty {
        OWNER_STATE | ASSIGN_TEAM_RESPONSE => return Some(0),
        HEALTH_BROADCAST => 8,
        ENTRANT_TEAM_CHANGED | EQUIPMENT | STAT_UPDATE => 0,
        TEAM_STAT_UPDATE => return data.first().map(|team| u32::from(*team)),
        _ => return None,
    };
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Counts the events a player's game sends to the scripts.
#[derive(Default)]
pub struct Said {
    since: Option<Instant>,
    all: u8,
    of_kind: Vec<(u64, u8)>,
}

impl Said {
    /// Whether the scripts hear one more of these.
    pub fn takes(&mut self, name: u64, now: Instant) -> bool {
        if self.since.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1)) {
            self.since = Some(now);
            self.all = 0;
            self.of_kind.clear();
        }
        if self.all >= SAID_A_SECOND {
            return false;
        }
        match self.of_kind.iter_mut().find(|k| k.0 == name) {
            Some((_, count)) if *count >= SAID_OF_ONE_KIND => return false,
            Some((_, count)) => *count += 1,
            None => self.of_kind.push((name, 1)),
        }
        self.all += 1;
        true
    }
}

/// How many players' events a match's scripts hear in one frame, the others wait: all that players may send, spread
/// evenly. So no player can make a script do a second's work in one frame.
pub fn said_in_a_frame(players: usize, hz: u64) -> usize {
    (players * usize::from(SAID_A_SECOND)).div_ceil(hz.max(1) as usize) + 2
}

/// Whether a line may go into the log now.
fn may_log() -> bool {
    let pass = PASS.get();
    if pass.number == 0 {
        return true;
    }
    let room = pass.log_lines > 0;
    note(|pass| if room { pass.log_lines -= 1 } else { pass.dropped.log_lines += 1 });
    room
}

/// The part of the server's log that keeps to it.
pub struct LogGate;

impl<S: Subscriber> Layer<S> for LogGate {
    fn event_enabled(&self, _: &Event<'_>, _: Context<'_, S>) -> bool {
        may_log()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards what players see after a flood: the last state arrives, and nothing older after it.
    #[test]
    fn a_state_without_room_waits_and_the_newest_wins() {
        let mut share = Share::default();
        let health = |x: u8| [[0; 8].as_slice(), &[1, 0, 0, 0], &[x]].concat();
        while share.takes((1, 0), 5, &[0; 8], 0) {}
        assert!(!share.takes((1, 0), HEALTH_BROADCAST, &health(1), 0));
        assert!(share.next_waiting((1, 0), 0).is_none(), "still no room");
        assert!(!share.takes((2, 0), HEALTH_BROADCAST, &health(2), 0), "never past the one that waits");
        assert_eq!(share.next_waiting((2, 0), 0), Some((HEALTH_BROADCAST, health(2))));
        assert!(share.takes((2, 0), HEALTH_BROADCAST, &health(3), 0));
    }

    /// Guards the log all matches share: a script can't fill it.
    #[test]
    fn the_log_takes_a_few_lines_a_second() {
        let (mut gate, now) = (Gate::default(), Instant::now());
        for pass in 0..3 {
            gate.open(now, &[]);
            let lines = (0..1000).filter(|_| may_log()).count();
            let told = gate.close();
            assert_eq!((lines, told.is_some()), if pass == 0 { (LOG_LINES_A_SECOND as usize, true) } else { (0, false) });
        }
        assert!(may_log(), "the server's own lines");
    }
}
