//! Arena matches for a central server (`central.json` beside the server: its
//! address and this host's key). Each match hands over what the players' games
//! send (`session.rs`, `apollo_*`), whole and with its own times, and nothing
//! is judged here. Without the file nothing is kept and nothing is sent.
//!
//! A thread of its own sends twice a second, so the central server can never
//! hold up a match. While it can't be reached everything waits, in memory first
//! and then in a folder, and goes out in order later, also after a restart.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde_json::Value;
use tracing::{info, warn};

use super::wire_apollo::{self as wire, Event, Writer};

/// `Event::kind`, as a match is told of it.
pub mod kind {
    /// The settings this match's players have.
    pub const RULES: u32 = 1;
    /// A message from a player, as the game sent it.
    pub const MESSAGE: u32 = 2;
    /// The server timed a throw (m/s).
    pub const THROW: u32 = 3;
    /// The server has the disc now.
    pub const SERVER_DISC: u32 = 4;
    pub const LEFT: u32 = 5;
    /// Who a slot is.
    pub const PLAYER: u32 = 6;
    /// Their connection.
    pub const LINK: u32 = 7;
    pub const CLOCK: u32 = 8;
    /// Which match it is, and its replay.
    pub const MATCH: u32 = 9;
}

/// `Event::flags`.
pub mod flag {
    pub const PLAYING: u32 = 1;
    pub const PUSHED: u32 = 2;
}

const EVERY: Duration = Duration::from_millis(500);
/// Without a match the central server still hears from us this often: it asks
/// for replays in its answers.
const QUIET: Duration = Duration::from_secs(5);
/// So many batches wait in memory, the rest in the folder.
const IN_MEMORY: usize = 20;
/// The folder never gets bigger than this.
const MOST_ON_DISK: u64 = 2 << 30;
/// A batch goes out early when it gets this big.
const FULL: usize = if cfg!(test) { 64 << 10 } else { 4 << 20 };

/// Where it all goes.
#[derive(Clone)]
pub struct Central {
    pub url: String,
    pub id: String,
    pub secret: String,
    /// What waits while it can't be reached.
    pub waiting: PathBuf,
    /// Where finished replays are, for when it asks for one.
    pub replays: Option<PathBuf>,
}

/// `apk_<id>.<secret>`.
pub fn parse_key(k: &str) -> Result<(String, String), String> {
    let (id, secret) = k.trim().strip_prefix("apk_").and_then(|r| r.split_once('.')).ok_or("a key is apk_<id>.<secret>")?;
    let ok = |s: &str, n: usize| s.len() >= n && s.bytes().all(|c| c.is_ascii_alphanumeric());
    if ok(id, 8) && ok(secret, 32) { Ok((id.into(), secret.into())) } else { Err("a broken key".into()) }
}

fn check_url(u: &str) -> Result<String, String> {
    let u = u.trim().trim_end_matches('/');
    let here = ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|p| u.strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with(':') || r.starts_with('/')));
    if u.starts_with("https://") || here { Ok(u.into()) } else { Err("Apollo's address must be https:// (http only on this machine)".into()) }
}

impl Central {
    /// From `central.json`: `{"url": .., "key": ..}`.
    pub fn read(file: &Path, replays: Option<PathBuf>) -> Result<Option<Self>, String> {
        let text = match std::fs::read(file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let v: Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        let of = |k: &str| v[k].as_str().ok_or(format!("no \"{k}\" in it"));
        let (id, secret) = parse_key(of("key")?)?;
        Ok(Some(Self { url: check_url(of("url")?)?, id, secret, waiting: file.with_file_name("central-waiting"), replays }))
    }
}

struct Hub {
    central: Central,
    run: [u8; 16],
    events: Mutex<Writer>,
    wake: Condvar,
    games: AtomicU32,
    /// Matches the central server knows no longer, and how many.
    unknown: Mutex<HashSet<u32>>,
    any_unknown: AtomicU32,
    stop: AtomicBool,
    done: AtomicBool,
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

/// Once, before the first match.
pub fn start(central: Central) {
    let hub = Arc::new(Hub {
        run: *uuid::Uuid::new_v4().as_bytes(), central, events: Mutex::default(), wake: Condvar::new(), games: AtomicU32::new(0),
        unknown: Mutex::default(), any_unknown: AtomicU32::new(0), stop: AtomicBool::new(false), done: AtomicBool::new(false),
    });
    if HUB.set(hub.clone()).is_err() {
        return;
    }
    info!("matches are sent to Apollo");
    if let Err(e) = std::thread::Builder::new().name("central".into()).spawn(move || Sender::new(hub).run()) {
        warn!(error = %e, "nothing can be sent to Apollo");
    }
}

/// The server stops: what is left goes out, or waits in the folder.
pub fn finish(most: Duration) {
    let Some(hub) = HUB.get() else { return };
    let mut w = hub.events.lock();
    w.add(&Event { game: 0, kind: wire::kind::END, flags: 0, player: 0, value: 0.0, at_us: 0, ty: 0, data: &[] });
    hub.stop.store(true, Ordering::Release);
    hub.wake.notify_all();
    let until = Instant::now() + most;
    while !hub.done.load(Ordering::Acquire) && !hub.wake.wait_until(&mut w, until).timed_out() {}
}

/// One match, on its way out.
pub struct Game {
    hub: Option<(Arc<Hub>, u32)>,
    shown: u32,
    lobby: String,
    server: u32,
    level: u64,
}

impl Game {
    /// None: nobody wants it.
    pub fn open(level: u64, lobby: String) -> Option<Self> {
        if HUB.get().is_none() {
            return None;
        }
        Some(Self { hub: None, shown: 0, lobby, server: 0, level })
    }

    fn begin(&mut self) {
        self.hub = HUB.get().map(|h| (h.clone(), h.games.fetch_add(1, Ordering::Relaxed) + 1));
        self.shown = 0;
        let about = serde_json::json!({"lobby": self.lobby, "server": self.server}).to_string();
        self.put(wire::kind::OPEN, 0, 0, 0.0, 0, self.level, about.as_bytes());
    }

    /// The central server knows of this match no longer: it starts over, and
    /// has to be told everything again.
    pub fn afresh(&mut self) -> bool {
        let old = self.hub.as_ref().is_some_and(|(h, game)| {
            h.any_unknown.load(Ordering::Acquire) > 0 && {
                let mut all = h.unknown.lock();
                let mine = all.remove(game);
                h.any_unknown.store(all.len() as u32, Ordering::Release);
                mine
            }
        });
        if old {
            self.begin();
        }
        old
    }

    #[allow(clippy::too_many_arguments)]
    fn put(&self, kind: u32, flags: u32, player: u32, value: f32, at_us: u64, ty: u64, data: &[u8]) {
        let Some((hub, game)) = &self.hub else { return };
        let mut w = hub.events.lock();
        w.add(&Event { game: *game, kind, flags, player, value, at_us, ty, data });
        if w.out.len() > FULL {
            hub.wake.notify_all();
        }
    }

    /// The clock server number `server` shows now. The first time, the match
    /// begins with it.
    pub fn shows(&mut self, clock: f32, server: u32) {
        if self.hub.is_none() {
            self.server = server;
            self.begin();
        }
        if self.shown != clock.to_bits() {
            self.shown = clock.to_bits();
            self.put(wire::kind::SHOWN, 0, 0, clock, 0, 0, &[]);
        }
    }

    /// The account behind a slot, before `kind::PLAYER` tells the rest.
    pub fn account(&self, player: u32, id: i64) {
        self.put(wire::kind::ACCOUNT, 0, player, 0.0, 0, id as u64, &[]);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn event(&mut self, kind: u32, flags: u32, player: u32, value: f32, at_us: u64, ty: u64, d: &[u8]) {
        if kind == self::kind::MATCH {
            // Only the name of the replay: where it is on this computer is
            // nobody's business.
            let mut v: Value = serde_json::from_slice(d).unwrap_or_default();
            if let Some(name) = v["replay"].as_str().map(|r| Path::new(r).file_name().unwrap_or_default().to_string_lossy().into_owned()) {
                v["replay"] = name.into();
            }
            self.put(kind, flags, player, value, at_us, ty, v.to_string().as_bytes());
        } else {
            self.put(kind, flags, player, value, at_us, ty, d);
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        self.afresh();
        self.put(wire::kind::CLOSE, 0, 0, 0.0, 0, 0, &[]);
    }
}

// ── Sending ─────────────────────────────────────────────────────────────────

enum Batch {
    Here(Vec<u8>),
    /// In the folder, and how big.
    File(PathBuf, u64),
}

enum Answer {
    Done(Value),
    /// It will never take this one.
    Refused(String),
    Later(String),
}

struct Sender {
    hub: Arc<Hub>,
    agent: ureq::Agent,
    /// Held as long as we run, so that nobody else sends what is ours.
    _mine: Option<std::fs::File>,
    waiting: VecDeque<Batch>,
    number: u64,
    on_disk: u64,
    lost: bool,
    /// None: never reached so far.
    reached: Option<bool>,
    sending: Arc<Mutex<HashSet<String>>>,
}

fn unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn post(agent: &ureq::Agent, c: &Central, what: &str, name: &str, body: &[u8], most: Duration) -> Answer {
    let at = unix();
    let r = agent
        .post(&format!("{}/{what}", c.url))
        .timeout(most)
        .set("Content-Type", "application/octet-stream")
        .set("X-Apollo-Host", &c.id)
        .set("X-Apollo-Time", &at.to_string())
        .set("X-Apollo-Name", name)
        .set("X-Apollo-Signature", &wire::sign(&c.secret, what, &c.id, at, name, body))
        .send_bytes(body);
    match r {
        Ok(r) => match r.into_string().map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
            Ok(v) => Answer::Done(v),
            Err(e) => Answer::Later(e),
        },
        Err(ureq::Error::Status(code, r)) => {
            let why: String = r.into_string().unwrap_or_default().chars().take(200).collect();
            // Broken or too big stays so. A key can be put right, a clock too.
            if matches!(code, 400 | 413 | 422) { Answer::Refused(format!("{code}: {why}")) } else { Answer::Later(format!("{code}: {why}")) }
        }
        Err(e) => Answer::Later(e.kind().to_string()),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Sender {
    fn new(hub: Arc<Hub>) -> Self {
        let dir = &hub.central.waiting;
        let mut waiting = VecDeque::new();
        let _ = std::fs::create_dir_all(dir);
        let mine = std::fs::File::create(dir.join(format!("{}.run", hex(&hub.run)))).ok().filter(|f| f.try_lock().is_ok());
        // What a server before this one couldn't send. One that still runs
        // keeps its own.
        let mut left: Vec<(std::time::SystemTime, String)> = Vec::new();
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, name) = (f.path(), f.file_name().to_string_lossy().into_owned());
            if let Some(run) = name.strip_suffix(".run").filter(|r| *r != hex(&hub.run))
                && std::fs::File::open(&path).is_ok_and(|f| f.try_lock().is_ok())
            {
                left.push((f.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), run.into()));
            }
        }
        left.sort();
        let mut on_disk = 0;
        for (_, run) in left {
            let mut files: Vec<(PathBuf, u64)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().strip_suffix(".apb").is_some_and(|n| n.starts_with(&run))).map(|f| (f.path(), f.metadata().map_or(0, |m| m.len()))).collect();
            files.sort();
            on_disk += files.iter().map(|f| f.1).sum::<u64>();
            waiting.extend(files.into_iter().map(|(p, n)| Batch::File(p, n)));
            let _ = std::fs::remove_file(dir.join(format!("{run}.run")));
        }
        if !waiting.is_empty() {
            info!(batches = waiting.len(), "sending what Apollo hasn't had yet");
        }
        Self { agent: ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).build(), hub, _mine: mine, waiting, number: 0, on_disk, lost: false, reached: None, sending: Arc::default() }
    }

    fn run(mut self) {
        let (mut wait, mut next, mut last) = (EVERY, Instant::now(), Instant::now());
        loop {
            let stop = self.hub.stop.load(Ordering::Acquire);
            let events = {
                let mut w = self.hub.events.lock();
                if !stop && w.out.len() <= FULL {
                    self.hub.wake.wait_for(&mut w, EVERY);
                }
                std::mem::take(&mut *w).out
            };
            if !events.is_empty() || (self.waiting.is_empty() && last.elapsed() > QUIET) {
                last = Instant::now();
                self.waiting.push_back(Batch::Here(wire::batch(&self.hub.run, self.number, &events)));
                self.number += 1;
            }
            if stop {
                self.last();
                return;
            }
            // One after another, in order, for as long as it takes them.
            while Instant::now() >= next && !self.waiting.is_empty() && !self.hub.stop.load(Ordering::Acquire) {
                if self.send(Duration::from_secs(20)) {
                    wait = EVERY;
                } else {
                    next = Instant::now() + wait;
                    wait = (wait * 2).min(Duration::from_secs(30));
                }
                if self.hub.events.lock().out.len() > FULL {
                    break;
                }
            }
            self.put_away(IN_MEMORY);
        }
    }

    /// The front one. Whether there is any point in going on with the next.
    fn send(&mut self, most: Duration) -> bool {
        let read;
        let body = match self.waiting.front() {
            None => return true,
            Some(Batch::Here(b)) => b,
            Some(Batch::File(p, _)) => match std::fs::read(p) {
                Ok(b) => {
                    read = b;
                    &read
                }
                Err(e) => {
                    warn!(error = %e, "a batch for Apollo is gone");
                    self.sent();
                    return true;
                }
            },
        };
        match post(&self.agent, &self.hub.central, "batch", "", body, most) {
            Answer::Done(v) => {
                if self.reached != Some(true) {
                    info!(waiting = self.waiting.len() - 1, "Apollo answers");
                    self.reached = Some(true);
                }
                self.sent();
                self.answered(&v);
                true
            }
            Answer::Refused(why) => {
                warn!(why, "Apollo can't use a batch");
                self.sent();
                true
            }
            Answer::Later(why) => {
                if self.reached != Some(false) {
                    warn!(why, "Apollo can't be reached: everything waits here until it can");
                    self.reached = Some(false);
                }
                false
            }
        }
    }

    fn sent(&mut self) {
        if let Some(Batch::File(p, n)) = self.waiting.pop_front() {
            let _ = std::fs::remove_file(p);
            self.on_disk = self.on_disk.saturating_sub(n);
        }
    }

    /// All but the first `keep` into the folder.
    fn put_away(&mut self, keep: usize) {
        let dir = &self.hub.central.waiting;
        for (i, b) in self.waiting.iter_mut().enumerate().skip(keep) {
            let Batch::Here(d) = b else { continue };
            let n = u64::from_le_bytes(d[20..28].try_into().expect("8"));
            let (file, size) = (dir.join(format!("{}_{n:012}.apb", hex(&self.hub.run))), d.len() as u64);
            let part = file.with_extension("part");
            if let Err(e) = std::fs::write(&part, &*d).and_then(|()| std::fs::rename(&part, &file)) {
                if !self.lost {
                    warn!(error = %e, waiting = i, "what waits for Apollo can't be saved");
                    self.lost = true;
                }
                return;
            }
            self.on_disk += size;
            *b = Batch::File(file, size);
        }
        while self.on_disk > MOST_ON_DISK {
            let Some(i) = self.waiting.iter().position(|b| matches!(b, Batch::File(..))) else { return };
            if let Some(Batch::File(p, n)) = self.waiting.remove(i) {
                let _ = std::fs::remove_file(p);
                self.on_disk = self.on_disk.saturating_sub(n);
            }
            if !self.lost {
                warn!("Apollo was away for too long: the oldest matches are lost");
                self.lost = true;
            }
        }
    }

    /// The server stops.
    fn last(&mut self) {
        let until = Instant::now() + Duration::from_secs(4);
        while !self.waiting.is_empty() && Instant::now() < until {
            if !self.send(Duration::from_secs(2)) {
                break;
            }
        }
        self.put_away(0);
        if self.waiting.is_empty() {
            self._mine = None;
            let _ = std::fs::remove_file(self.hub.central.waiting.join(format!("{}.run", hex(&self.hub.run))));
        }
        let _w = self.hub.events.lock();
        self.hub.done.store(true, Ordering::Release);
        self.hub.wake.notify_all();
    }

    fn answered(&self, v: &Value) {
        if let Some(games) = v["unknown"].as_array().filter(|g| !g.is_empty()) {
            let mut all = self.hub.unknown.lock();
            all.extend(games.iter().filter_map(|g| u32::try_from(g.as_u64()?).ok()));
            self.hub.any_unknown.store(all.len() as u32, Ordering::Release);
        }
        let text = |l: &Value, k: &str| l[k].as_str().unwrap_or_default().to_string();
        if let Some(a) = v["about"].as_object() {
            let of = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or_default();
            info!(version = of("version"), "Apollo knows us");
        }
        // What Apollo tells this host, for the log.
        for l in v["lines"].as_array().into_iter().flatten() {
            let (name, id, flag) = (text(l, "name"), l["id"].as_i64().unwrap_or_default(), l["flag"] == true);
            let (check, says, clock, lobby, server) = (text(l, "check"), text(l, "says"), text(l, "clock"), text(l, "lobby"), l["server"].as_u64().unwrap_or_default());
            info!(name, id, check, flag, says, clock, lobby = %lobby, server, "apollo");
        }
        for name in v["replays"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            self.replay(name);
        }
    }

    /// The central server asks for a replay of a match it had from us. It is
    /// there once the match is over.
    fn replay(&self, name: &str) {
        let Some(dir) = self.hub.central.replays.as_ref().filter(|_| wire::replay_name(name)) else { return };
        let file = dir.join(name);
        if !file.is_file() || !self.sending.lock().insert(name.to_string()) {
            return;
        }
        let (hub, sending, name) = (self.hub.clone(), self.sending.clone(), name.to_string());
        let _ = std::thread::Builder::new().name("central replay".into()).spawn(move || {
            let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(5)).build();
            match std::fs::read(&file).map_err(|e| e.to_string()).map(|b| post(&agent, &hub.central, "replay", &name, &b, Duration::from_secs(180))) {
                Ok(Answer::Done(_)) => info!(replay = name, "Apollo has the replay it asked for"),
                Ok(Answer::Refused(why) | Answer::Later(why)) | Err(why) => {
                    warn!(replay = name, why, "a replay didn't get to Apollo yet");
                    std::thread::sleep(Duration::from_secs(20));
                }
            }
            sending.lock().remove(&name);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_and_an_address_are_checked() {
        let key = format!("apk_abcd1234.{}", "s".repeat(40));
        assert_eq!(parse_key(&key).unwrap().0, "abcd1234");
        for bad in ["", "apk_", "apk_abcd1234.short", "erk_abcd1234.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "apk_ab/../cd.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
            assert!(parse_key(bad).is_err(), "{bad}");
        }
        assert_eq!(check_url("https://central.example/").unwrap(), "https://central.example");
        assert!(check_url("http://127.0.0.1:7790").is_ok() && check_url("http://localhost").is_ok());
        for bad in ["http://central.example", "http://127.0.0.1.example", "http://localhost.example:80", ""] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn without_the_file_there_is_nothing() {
        assert!(Central::read(Path::new("nowhere/central.json"), None).unwrap().is_none());
    }
}

