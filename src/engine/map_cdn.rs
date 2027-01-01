//! Map files from the CDN that EVR-Runtime gives the players their maps from.
//!
//! The players' games read one list, `{"version": 1, "files": {"<path>":
//! {"sha256": ".."}}}`, and load what lies in their own folder (`pc/prod/`).
//! This server reads the same list and loads only its own folder:
//!
//! ```text
//! pc/prod/my_map.kfclvl                a map, for players
//! server/prod/my_map.server.json       its server file
//! ```
//!
//! They are two entries like any other. Whoever keeps the list keeps them in
//! step; this server uses what is listed. A file for one of the game's own
//! levels (`mpl_arena_a.server.json`) comes the same way.
//!
//! The list isn't signed; as in the players' games, https and the SHA-256 of
//! each file decide. A file that can't be had or used never replaces a good
//! one, and a match that runs keeps the map it began with.
//!
//! One thread does all of it: at the start, every few minutes, and when a
//! match is asked for on a map that may be new.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail, ensure};
use echo_server_map::limits::FILE_BYTES;
use rand::Rng;
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use super::map_file::{self, Listed, one_line};
use super::replay::hex_lower;

/// The addresses in EVR-Runtime (`runtime/src/cdn/cdn_manifest.h`).
const LIST: &str = "https://raw.githubusercontent.com/EchoVRCE/cdn-manifest/main/manifest.json";
const FILES: [&str; 2] = ["https://cdn.readyatdusk.com/", "https://cdn2.readyatdusk.com/"];

const FOLDER: &str = "server/prod/";
const ENDING: &str = ".server.json";

const LIST_BYTES: usize = 8 << 20;
const MOST_FILES: usize = 64;
/// All of them together.
const MOST_ON_DISK: usize = 128 << 20;
/// Once matches may run, a download must not starve them.
const BYTES_A_SECOND: f64 = 4e6;
const LIST_TIME: Duration = Duration::from_secs(30);
const FILE_TIME: Duration = Duration::from_secs(300);
/// A download that gets nothing for this long is given up, so the files after it aren't held up.
const STALLED: Duration = Duration::from_secs(20);

/// The match maker is told the maps when a game server connects, so the start waits this long for the first look.
const START_WAIT: Duration = Duration::from_secs(5);
/// And this long in all if it has no maps from the last time and the list promises some.
const FIRST_START_WAIT: Duration = Duration::from_secs(20);
/// How long a match waits for news of its map. Its players are on their way to it already.
const NEWS_WAIT: Duration = Duration::from_secs(2);
/// GitHub itself keeps an old list this long.
const LOOK_EVERY: Duration = Duration::from_secs(5 * 60);
const FIRST_RETRY: Duration = Duration::from_secs(5);
/// Matches asked for within this time share one look.
const FRESH: Duration = Duration::from_secs(3);
/// Matches on levels nobody knows cause a look this often at most: a game may ask for any made-up level.
const UNKNOWN_EVERY: Duration = Duration::from_secs(30);
/// Matches on a map that is here cause none within this time of the last look.
const KNOWN_EVERY: Duration = Duration::from_secs(60);
/// After "too many requests". With the spread of [`run`] at least a minute.
const BUSY_RETRY: Duration = Duration::from_secs(75);

type Sum = [u8; 32];
pub type News = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Where the game servers ask the CDN's thread.
struct Desk {
    ask: mpsc::Sender<oneshot::Sender<()>>,
    /// The levels hosted from the CDN's files.
    levels: RwLock<HashSet<u64>>,
    /// The last look failed, or a match has waited for it in vain. No match waits until a look succeeds.
    failing: AtomicBool,
    /// When a match on an unknown level last caused a look.
    unknown: Mutex<Option<Instant>>,
    /// The end of the last look.
    looked: Mutex<Option<Instant>>,
    crew: Arc<Crew>,
}

static DESK: OnceLock<Desk> = OnceLock::new();

/// Before a match on `level`: ends when the list was looked at and what is new in it was loaded, or after a few seconds.
/// None: there is nothing to wait for.
pub fn news_of(level: u64) -> Option<News> {
    DESK.get()?.news_of(level)
}

#[derive(Debug, PartialEq)]
pub struct Source {
    list: String,
    /// The second is asked when the first fails.
    files: Vec<String>,
}

/// From the host's setting. None: switched off, or `only_here` and the address isn't on this machine.
pub fn source(setting: Option<&str>, only_here: bool) -> Result<Option<Source>> {
    let setting = setting.map(str::trim).filter(|s| !s.is_empty());
    let (source, here) = match setting {
        Some("off") => return Ok(None),
        None => (Source { list: LIST.into(), files: FILES.map(String::from).into() }, false),
        Some(address) => {
            let here = on_this_machine(address);
            ensure!(here || address.starts_with("https://"), "{address:?} is neither `off` nor an address that begins with https://");
            let base = format!("{}/", address.trim_end_matches('/'));
            (Source { list: format!("{base}manifest.json"), files: vec![base] }, here)
        }
    };
    Ok((here || !only_here).then_some(source))
}

fn on_this_machine(address: &str) -> bool {
    let host = address.strip_prefix("http://").and_then(|rest| rest.split('/').next());
    let port = host.and_then(|host| host.strip_prefix("127.0.0.1"));
    port.is_some_and(|port| port.is_empty() || port.strip_prefix(':').is_some_and(|p| p.parse::<u16>().is_ok()))
}

/// Puts what was loaded the last time in use and starts the CDN's thread. Returns after its first look, or after
/// [`START_WAIT`] or [`FIRST_START_WAIT`].
pub async fn start(source: Source, folder: PathBuf) -> Result<()> {
    info!(list = %source.list, "maps are loaded from the CDN");
    let (ask, asks) = mpsc::channel();
    let desk = DESK.get_or_init(|| Desk::new(ask));
    begin(desk, asks, source, folder).await
}

async fn begin(desk: &'static Desk, asks: mpsc::Receiver<oneshot::Sender<()>>, source: Source, folder: PathBuf) -> Result<()> {
    let (done, mut first_look) = oneshot::channel();
    let mut cdn = tokio::task::spawn_blocking(|| Cdn::open(source, folder)).await?;
    cdn.crew = desk.crew.clone();
    desk.is_told(&cdn, true);
    let (first_start, has_list) = (cdn.kept.is_empty(), cdn.has_list.clone());
    desk.crew.hire("maps-cdn", move || run(cdn, desk, &asks, done)).context("the CDN's thread")?;
    let mut slow = tokio::time::timeout(START_WAIT, &mut first_look).await.is_err();
    if slow && first_start && has_list.load(Ordering::Relaxed) {
        slow = tokio::time::timeout(FIRST_START_WAIT - START_WAIT, first_look).await.is_err();
    }
    if slow {
        info!("the CDN is slow: the server starts with the maps it has");
    }
    Ok(())
}

impl Desk {
    fn new(ask: mpsc::Sender<oneshot::Sender<()>>) -> Desk {
        Desk { ask, levels: RwLock::default(), failing: AtomicBool::new(false), unknown: Mutex::default(), looked: Mutex::default(), crew: Arc::default() }
    }

    fn news_of(&'static self, level: u64) -> Option<News> {
        let ours = self.levels.read().is_ok_and(|levels| levels.contains(&level));
        let may_look = || if ours { self.is_look_due() } else { !map_file::known(level) && self.may_look_for_unknown() };
        if self.failing.load(Ordering::Relaxed) || !may_look() {
            return None;
        }
        let (done, looked) = oneshot::channel();
        self.ask.send(done).ok()?;
        self.crew.stand_back_if(|| false);
        Some(Box::pin(async move {
            if tokio::time::timeout(NEWS_WAIT, looked).await.is_err() {
                self.failing.store(true, Ordering::Relaxed);
            }
        }))
    }

    fn is_look_due(&self) -> bool {
        self.looked.lock().unwrap_or_else(PoisonError::into_inner).is_none_or(|at| at.elapsed() >= KNOWN_EVERY)
    }

    fn may_look_for_unknown(&self) -> bool {
        let mut last = self.unknown.lock().unwrap_or_else(PoisonError::into_inner);
        match last.map(|at| at.elapsed()) {
            // Shares the look that the first one caused.
            Some(ago) if ago < FRESH => true,
            Some(ago) if ago < UNKNOWN_EVERY => false,
            _ => {
                *last = Some(Instant::now());
                true
            }
        }
    }

    fn is_told(&self, cdn: &Cdn, complete: bool) {
        if let Ok(mut levels) = self.levels.write() {
            levels.clone_from(&cdn.levels);
        }
        self.failing.store(!complete, Ordering::Relaxed);
    }
}

fn run(mut cdn: Cdn, desk: &Desk, asks: &mpsc::Receiver<oneshot::Sender<()>>, first: oneshot::Sender<()>) {
    #[cfg(target_os = "linux")]
    lower_nice();
    let mut waiting = vec![first];
    let mut failed = 0;
    let (mut looked, mut next) = (None, Instant::now());
    loop {
        if Instant::now() >= next || looked.is_none_or(|at: Instant| at.elapsed() >= FRESH) {
            desk.crew.stand_back_if(|| {
                waiting.extend(asks.try_iter());
                waiting.is_empty()
            });
            let complete = cdn.look();
            failed = if complete { 0 } else { failed + 1 };
            desk.is_told(&cdn, complete);
            cdn.matches_run = true;
            let now = Instant::now();
            // Not all servers of the world at the same moment.
            let wait = if cdn.busy { wait_after(failed).max(BUSY_RETRY) } else { wait_after(failed) };
            (looked, next) = (Some(now), now + wait.mul_f64(rand::thread_rng().gen_range(0.8..1.2)));
            *desk.looked.lock().unwrap_or_else(PoisonError::into_inner) = looked;
        }
        for done in waiting.drain(..) {
            let _ = done.send(());
        }
        match asks.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(done) => {
                waiting.push(done);
                waiting.extend(asks.try_iter());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// After so many failures in a row.
fn wait_after(failed: u32) -> Duration {
    match failed {
        0 => LOOK_EVERY,
        n => FIRST_RETRY.saturating_mul(1 << (n - 1).min(16)).min(LOOK_EVERY),
    }
}

/// The CDN's threads. They stand back behind everything else on this PC, on a full one that can be for seconds: not while a
/// match waits, or matches wait for a lock of theirs. A thread that gets no time can't come forward by itself, so whoever
/// needs them calls them.
#[derive(Default)]
struct Crew(Mutex<Shift>);

#[derive(Default)]
struct Shift {
    back: bool,
    threads: Vec<JoinHandle<()>>,
}

impl Crew {
    fn shift(&self) -> MutexGuard<'_, Shift> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hire(&self, name: &str, work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let mut shift = self.shift();
        let thread = std::thread::Builder::new().name(name.into()).spawn(work)?;
        stand_back(&thread, shift.back);
        shift.threads.retain(|t| !t.is_finished());
        shift.threads.push(thread);
        Ok(())
    }

    /// `nobody_waits` is asked under the lock, so that a match that asks meanwhile has the last word.
    fn stand_back_if(&self, nobody_waits: impl FnOnce() -> bool) {
        let mut shift = self.shift();
        shift.back = nobody_waits();
        for thread in &shift.threads {
            stand_back(thread, shift.back);
        }
    }
}

fn stand_back(thread: &JoinHandle<()>, back: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::{SetThreadPriority, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL};
        // SAFETY: `thread` keeps its handle open.
        unsafe { SetThreadPriority(thread.as_raw_handle(), if back { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_NORMAL }) };
    }
    #[cfg(not(windows))]
    let _ = (thread, back);
}

/// For good: only root may take it back. Unlike on Windows, such a thread still gets its share of a full PC.
#[cfg(target_os = "linux")]
fn lower_nice() {
    unsafe extern "C" {
        fn setpriority(which: i32, who: u32, nice: i32) -> i32;
    }
    // SAFETY: no pointers; Linux takes process 0 as the calling thread alone.
    unsafe { setpriority(0, 0, 10) };
}

/// A server file of the list.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    map: String,
    path: String,
    sum: Sum,
}

#[derive(Debug, Default, PartialEq)]
struct List {
    entries: Vec<Entry>,
    /// Every map with an entry, also one that can't be used.
    maps: BTreeSet<String>,
    /// It names nothing at all, not even the players' files.
    blank: bool,
    problems: Vec<String>,
}

fn read_list(text: &[u8]) -> Result<List> {
    let root: serde_json::Value = serde_json::from_slice(text).context("it isn't JSON")?;
    ensure!(root["version"].as_u64() == Some(1), "this server doesn't know its version");
    let files = root["files"].as_object().context("it names no files")?;
    let mut list = List { blank: files.is_empty(), ..List::default() };
    for (path, file) in files {
        let Some(map) = path.strip_prefix(FOLDER).and_then(|p| p.strip_suffix(ENDING)) else { continue };
        if !is_plain(map) {
            list.problems.push(format!("{path}: not a name this server takes"));
            continue;
        }
        list.maps.insert(map.to_owned());
        match map_file::parse_sum(file["sha256"].as_str().unwrap_or_default()) {
            Ok(_) if list.entries.len() == MOST_FILES => list.problems.push(format!("{path}: more files than this server takes")),
            Ok(sum) => list.entries.push(Entry { map: map.to_owned(), path: path.clone(), sum }),
            Err(e) => list.problems.push(format!("{path}: {e}")),
        }
    }
    Ok(list)
}

/// One part of an address that needs no escapes.
fn is_plain(name: &str) -> bool {
    !name.is_empty() && name.len() <= 150 && !name.starts_with('.') && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

struct Kept {
    sum: Sum,
    /// On the disk.
    size: usize,
    map: Listed,
}

struct Cdn {
    source: Source,
    folder: PathBuf,
    agent: ureq::Agent,
    stalled: Duration,
    crew: Arc<Crew>,
    matches_run: bool,
    /// The list could be read, so its files are on their way.
    has_list: Arc<AtomicBool>,
    list: List,
    list_tag: Option<String>,
    /// By the map's name in the list.
    kept: BTreeMap<String, Kept>,
    /// Files that can't be used, until the list changes.
    refused: HashSet<Sum>,
    /// Address, and the ETag and SHA-256 of a wrong upload there: it isn't loaded a second time.
    wrong: HashMap<String, (String, Sum)>,
    /// The levels that are given out.
    levels: HashSet<u64>,
    told: HashSet<String>,
    /// In the last look somebody had too many requests from here.
    busy: bool,
}

fn says_busy(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref(), Some(ureq::Error::Status(403 | 429, _)))
}

type Loaded = Option<(Vec<u8>, Option<String>)>;

/// The body and its ETag. None: 304 to a conditional request. `moved` hears of every piece; false: nobody waits any more.
fn load(ask: ureq::Request, url: &str, conditional: bool, most: usize, gently: bool, moved: impl Fn() -> bool) -> Result<Loaded> {
    let reply = ask.call()?;
    match reply.status() {
        200 => {}
        304 if conditional => return Ok(None),
        status => bail!("{url}: status code {status}"),
    }
    let too_big = || anyhow!("{url}: larger than the {} MB there is room for", most >> 20);
    if reply.header("Content-Length").and_then(|n| n.parse::<u64>().ok()).is_some_and(|n| n > most as u64) {
        return Err(too_big());
    }
    let tag = reply.header("ETag").filter(|t| t.len() <= 200).map(str::to_owned);
    let mut body = reply.into_reader();
    let mut bytes = Vec::new();
    let mut part = vec![0; 64 << 10];
    let start = Instant::now();
    loop {
        let n = body.read(&mut part).with_context(|| format!("{url} broke off"))?;
        if n == 0 {
            return Ok(Some((bytes, tag)));
        }
        ensure!(moved(), "{url} was given up");
        bytes.extend_from_slice(&part[..n]);
        if bytes.len() > most {
            return Err(too_big());
        }
        if gently {
            let due = Duration::from_secs_f64(bytes.len() as f64 / BYTES_A_SECOND);
            std::thread::sleep(due.saturating_sub(start.elapsed()));
        }
    }
}

impl Cdn {
    fn open(source: Source, folder: PathBuf) -> Cdn {
        // http only happens on this machine, and must not lead away from it.
        let redirects = if source.list.starts_with("https://") { 3 } else { 0 };
        let agent = ureq::AgentBuilder::new()
            .https_only(redirects > 0)
            .redirects(redirects)
            .timeout_connect(Duration::from_secs(10))
            .user_agent(super::SERVER_VERSION)
            .build();
        let mut cdn = Cdn {
            source,
            folder,
            agent,
            stalled: STALLED,
            crew: Arc::default(),
            matches_run: false,
            has_list: Arc::default(),
            list: List::default(),
            list_tag: None,
            kept: BTreeMap::new(),
            refused: HashSet::new(),
            wrong: HashMap::new(),
            levels: HashSet::new(),
            told: HashSet::new(),
            busy: false,
        };
        for (map, sum) in cdn.last_time() {
            if let Some(bytes) = cdn.on_disk(&sum) {
                cdn.take(&map, sum, &bytes);
            }
        }
        cdn.publish();
        cdn
    }

    /// Brings the maps up to the list. False: something is missing, look again soon.
    fn look(&mut self) -> bool {
        self.busy = false;
        if let Err(e) = self.look_at_list() {
            self.busy = says_busy(&e);
            self.tell(format!("the CDN's list of maps can't be read, the maps stay as they are: {e:#}"));
            return false;
        }
        self.has_list.store(true, Ordering::Relaxed);
        let mut complete = true;
        let mut changed = false;
        for entry in self.list.entries.clone() {
            let here = self.kept.get(&entry.map).is_some_and(|k| k.sum == entry.sum && k.map.is_usable());
            if here || self.refused.contains(&entry.sum) {
                continue;
            }
            match self.fetch(&entry) {
                Ok(bytes) => {
                    let new = self.take(&entry.map, entry.sum, &bytes);
                    changed |= new;
                    // The start doesn't wait for ever, and the first matches need what is here.
                    if new && !self.matches_run {
                        self.publish();
                    }
                }
                Err(e) => {
                    self.busy |= says_busy(&e);
                    self.tell(format!("{}: not loaded: {e:#}", entry.path));
                    complete = false;
                }
            }
        }
        // Without server files, but with the players': that's how all are taken back at once.
        if !self.list.blank {
            self.kept.retain(|map, _| {
                let listed = self.list.maps.contains(map);
                if !listed {
                    info!(%map, "map taken out: the CDN no longer lists it");
                    changed = true;
                }
                listed
            });
        }
        if changed {
            self.publish();
            self.remember();
        }
        complete
    }

    fn look_at_list(&mut self) -> Result<()> {
        let Some((text, tag)) = self.get(&self.source.list, self.list_tag.as_deref(), LIST_BYTES, LIST_TIME)? else { return Ok(()) };
        let list = read_list(&text)?;
        info!(server_files = list.entries.len(), "the CDN's list of maps was read");
        self.told.clear();
        self.refused.clear();
        for problem in list.problems.iter().take(10) {
            warn!("{}", one_line(problem));
        }
        self.wrong.retain(|url, _| list.entries.iter().any(|e| url.ends_with(&e.path)));
        self.list = list;
        self.list_tag = tag;
        Ok(())
    }

    fn fetch(&mut self, entry: &Entry) -> Result<Vec<u8>> {
        let others: usize = self.kept.iter().filter(|(map, _)| **map != entry.map).map(|(_, k)| k.size).sum();
        let most = FILE_BYTES.min(MOST_ON_DISK.saturating_sub(others));
        // Another server on this folder may have loaded it already.
        if let Some(bytes) = self.on_disk(&entry.sum).filter(|bytes| bytes.len() <= most) {
            return Ok(bytes);
        }
        let mut failed = anyhow!("no address");
        for base in self.source.files.clone() {
            match self.download(&format!("{base}{}", entry.path), entry.sum, most) {
                Ok(bytes) => return Ok(bytes),
                Err(e) => failed = e,
            }
        }
        Err(failed)
    }

    fn download(&mut self, url: &str, wanted: Sum, most: usize) -> Result<Vec<u8>> {
        let wrong = self.wrong.get(url).filter(|(_, sum)| *sum != wanted).map(|(tag, _)| tag.as_str());
        let Some((bytes, tag)) = self.get(url, wrong, most, FILE_TIME)? else {
            bail!("{url} still has another file than the list names");
        };
        let sum: Sum = Sha256::digest(&bytes).into();
        if sum != wanted {
            if let Some(tag) = tag {
                self.wrong.insert(url.to_owned(), (tag, sum));
            }
            bail!("{url} has another file than the list names: its SHA-256 is {}", hex_lower(&sum));
        }
        self.wrong.remove(url);
        Ok(bytes)
    }

    /// The body and its ETag. None: still the upload with the ETag `known`.
    fn get(&self, url: &str, known: Option<&str>, most: usize, time: Duration) -> Result<Loaded> {
        let mut ask = self.agent.get(url).timeout(time);
        if let Some(tag) = known {
            ask = ask.set("If-None-Match", tag);
        }
        // ureq has either a limit for the whole answer or one for each read, not both. So the answer is read on a thread
        // of its own, which ends by the limit for the whole.
        let (tell, news) = mpsc::channel();
        let (address, conditional, gently) = (url.to_owned(), known.is_some(), self.matches_run);
        self.crew.hire("maps-cdn-file", move || {
            let done = load(ask, &address, conditional, most, gently, || tell.send(None).is_ok());
            let _ = tell.send(Some(done));
        })?;
        loop {
            match news.recv_timeout(self.stalled) {
                Ok(None) => {}
                Ok(Some(done)) => return done,
                Err(_) => bail!("{url}: nothing came for {} s", self.stalled.as_secs()),
            }
        }
    }

    /// Reads a file whose SHA-256 is right. False: it can't be used, and the good one stays.
    fn take(&mut self, map: &str, sum: Sum, bytes: &[u8]) -> bool {
        let read = Listed::read(map, bytes, sum);
        if !read.is_usable() {
            self.refused.insert(sum);
            if self.kept.get(map).is_some_and(|k| k.map.is_usable()) {
                return false;
            }
        } else if self.on_disk(&sum).is_none()
            && let Err(e) = write_whole(&self.path_of(&sum), bytes)
        {
            self.tell(format!("{map}: not kept for the next start: {e:#}"));
        }
        let size = if read.is_usable() { bytes.len() } else { 0 };
        self.kept.insert(map.to_owned(), Kept { sum, size, map: read });
        true
    }

    fn publish(&mut self) {
        self.crew.stand_back_if(|| false);
        self.levels = map_file::publish_listed(&self.levels, self.kept.values().map(|k| &k.map));
    }

    /// Said once, until the list changes.
    fn tell(&mut self, what: String) {
        if self.told.len() < 1000 && self.told.insert(what.clone()) {
            warn!("{}", one_line(&what));
        } else {
            debug!("{}", one_line(&what));
        }
    }

    fn path_of(&self, sum: &Sum) -> PathBuf {
        self.folder.join(format!("{}{ENDING}", hex_lower(sum)))
    }

    fn on_disk(&self, sum: &Sum) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        std::fs::File::open(self.path_of(sum)).ok()?.take(FILE_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
        (Sum::from(Sha256::digest(&bytes)) == *sum).then_some(bytes)
    }

    fn in_use(&self) -> PathBuf {
        self.folder.join("in-use.json")
    }

    fn last_time(&self) -> Vec<(String, Sum)> {
        let text = std::fs::read(self.in_use()).unwrap_or_default();
        let maps: BTreeMap<String, String> = serde_json::from_slice(&text).unwrap_or_default();
        maps.into_iter().filter_map(|(map, sum)| Some((map, map_file::parse_sum(&sum).ok()?))).take(MOST_FILES).collect()
    }

    /// For the next start; what isn't needed for it is deleted.
    fn remember(&mut self) {
        let good = self.kept.iter().filter(|(_, k)| k.map.is_usable());
        let maps: BTreeMap<&String, String> = good.map(|(map, k)| (map, hex_lower(&k.sum))).collect();
        if let Err(e) = serde_json::to_vec_pretty(&maps).map_err(Into::into).and_then(|text| write_whole(&self.in_use(), &text)) {
            self.tell(format!("which maps are in use isn't kept for the next start: {e:#}"));
            return;
        }
        for file in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let sum = name.split('.').next().unwrap_or_default();
            let ours = map_file::parse_sum(sum).is_ok();
            let whole = ours && name.strip_prefix(sum) == Some(ENDING);
            // Another server on this folder may be writing one now.
            let age = || SystemTime::now().duration_since(file.metadata().ok()?.modified().ok()?).ok();
            let left_over = || (ours || sum == "in-use") && name.ends_with(".tmp") && age().is_some_and(|age| age > Duration::from_secs(3600));
            if whole && !maps.values().any(|needed| needed == sum) || left_over() {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

/// Never leaves half a file under that name.
fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let half = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&half, bytes).and_then(|()| std::fs::rename(&half, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&half);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use serde_json::json;
    use uuid::Uuid;

    use super::super::map_file::tests::{custom_map, custom_text};
    use super::super::session::{Session, SessionInfo};
    use super::*;
    use crate::sns::symbol;

    #[derive(Clone, Default)]
    struct Upload {
        bytes: Vec<u8>,
        /// Only so many are sent before the line breaks.
        cut: Option<usize>,
        /// It comes in four pieces with this pause before each.
        pause: Duration,
    }

    #[derive(Default)]
    struct Shelf {
        files: BTreeMap<String, Upload>,
        /// Path and status of every answer.
        asked: Vec<(String, u16)>,
        down: bool,
        /// It answers everything with 429.
        busy: bool,
        /// It takes the question and never answers.
        silent: bool,
        /// This one comes only once it is no longer named here.
        held: Option<String>,
        /// The last one that was asked for while it was held.
        holding: Option<String>,
    }

    /// A made-up CDN on this machine.
    struct Fake {
        shelf: Arc<Mutex<Shelf>>,
        address: String,
        folder: PathBuf,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    impl Fake {
        fn new(name: &str) -> Fake {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let shelf = Arc::new(Mutex::new(Shelf::default()));
            let served = shelf.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let (stream, served) = (stream.unwrap(), served.clone());
                    std::thread::spawn(move || answer(stream, &served));
                }
            });
            let folder = std::env::temp_dir().join(format!("echo-maps-cdn-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            Fake { shelf, address, folder }
        }

        fn source(&self) -> Source {
            source(Some(&self.address), true).unwrap().unwrap()
        }

        fn open(&self) -> Cdn {
            Cdn::open(self.source(), self.folder.clone())
        }

        fn put(&self, path: &str, bytes: &[u8]) {
            self.shelf.lock().unwrap().files.insert(path.into(), Upload { bytes: bytes.into(), ..Upload::default() });
        }

        /// Lists every map's server file with the SHA-256 of this text, whatever lies on the shelf.
        fn list(&self, maps: &[(&str, &[u8])]) {
            let mut files = json!({"pc/prod/other.kfclvl": {"sha256": "1".repeat(64), "notes": "a level"}, "quest/prod/posters.zip": {"sha256": "2".repeat(64)}});
            for (map, bytes) in maps {
                files[path(map)] = json!({"sha256": hex_lower(&Sha256::digest(bytes))});
            }
            self.put("manifest.json", json!({"version": 1, "files": files}).to_string().as_bytes());
        }

        fn asked(&self) -> Vec<(String, u16)> {
            std::mem::take(&mut self.shelf.lock().unwrap().asked)
        }

        fn kept(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(&self.folder).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    fn answer(mut stream: std::net::TcpStream, shelf_of: &Mutex<Shelf>) {
        let lines = BufReader::new(stream.try_clone().unwrap()).lines();
        let head: Vec<String> = lines.map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
        let Some(path) = head.first().and_then(|l| l.split(' ').nth(1)).map(|p| p.trim_start_matches('/').to_owned()) else { return };
        let mut shelf = shelf_of.lock().unwrap();
        if shelf.down {
            return;
        }
        if shelf.silent {
            drop(shelf);
            std::thread::sleep(Duration::from_secs(20));
            return;
        }
        while shelf.held.as_ref() == Some(&path) {
            shelf.holding = Some(path.clone());
            drop(shelf);
            std::thread::sleep(Duration::from_millis(20));
            shelf = shelf_of.lock().unwrap();
        }
        let tag = |f: &Upload| format!("\"{}\"", &hex_lower(&Sha256::digest(&f.bytes))[..12]);
        let known = head.iter().find_map(|l| l.strip_prefix("If-None-Match: "));
        let (status, file) = match shelf.files.get(&path).cloned() {
            _ if shelf.busy => (429, Upload::default()),
            None => (404, Upload::default()),
            Some(f) if known == Some(tag(&f).as_str()) => (304, Upload::default()),
            Some(f) => (200, f),
        };
        shelf.asked.push((path, status));
        drop(shelf);
        let sent = &file.bytes[..file.cut.unwrap_or(file.bytes.len())];
        let head = format!("HTTP/1.1 {status} x\r\nETag: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", tag(&file), file.bytes.len());
        let _ = stream.write_all(head.as_bytes());
        for piece in sent.chunks(sent.len().div_ceil(4).max(1)) {
            std::thread::sleep(file.pause);
            let _ = stream.write_all(piece);
        }
    }

    fn path(map: &str) -> String {
        format!("{FOLDER}{map}{ENDING}")
    }

    /// The map file of `level` in this version.
    fn text(level: &str, version: &str) -> Vec<u8> {
        custom_text(level, None, |json| json["map"]["version"] = version.into()).into_bytes()
    }

    fn match_on(level: &str) -> Session {
        Session::new(SessionInfo { lobby: Uuid::nil(), mode: symbol("echo_arena"), level: symbol(level) }, 1)
    }

    fn version(level: &str) -> Option<String> {
        Some(map_file::for_match(symbol("echo_arena"), symbol(level))?.map().version.clone())
    }

    /// Guards "only the server files, not all": nothing else of the list is asked for, a second look loads nothing again,
    /// and a start without the CDN has the maps of the last time.
    #[test]
    fn only_server_files_are_loaded_and_only_once() {
        let level = "mpl_cdn_once_test";
        let (cdn, one) = (Fake::new("once"), text(level, "1"));
        cdn.put(&path("once"), &one);
        cdn.list(&[("once", &one)]);
        let (mut maps, mut neighbour) = (cdn.open(), cdn.open());
        assert!(maps.look() && maps.look());
        assert_eq!(cdn.asked(), [("manifest.json".into(), 200), (path("once"), 200), ("manifest.json".into(), 304)]);
        assert!(neighbour.look());
        assert_eq!(cdn.asked(), [("manifest.json".into(), 200)], "another server on this folder takes the file from the disk");
        cdn.shelf.lock().unwrap().busy = true;
        assert!(!maps.look() && maps.busy, "it asks again later than after other failures");
        cdn.shelf.lock().unwrap().busy = false;
        assert!(maps.look() && !maps.busy);
        assert_eq!(version(level).as_deref(), Some("1"));
        assert!(map_file::custom_levels().contains(&symbol(level)), "the match maker is told");

        cdn.shelf.lock().unwrap().down = true;
        map_file::publish_listed(&maps.levels, [].into_iter());
        assert_eq!(version(level), None);
        let mut again = cdn.open();
        assert!(!again.look());
        assert_eq!(version(level).as_deref(), Some("1"));
    }

    /// Guards the good file: nothing that can't be had or used takes its place, and a match keeps the map it began with.
    #[test]
    fn a_bad_file_never_replaces_a_good_one() {
        let level = "mpl_cdn_change_test";
        let (cdn, one, two) = (Fake::new("change"), text(level, "1"), text(level, "2"));
        cdn.put(&path("change"), &one);
        cdn.list(&[("change", &one)]);
        let mut maps = cdn.open();
        assert!(maps.look());
        let running = match_on(level);

        // The list is newer than the file on the server, which is loaded once to know that.
        cdn.list(&[("change", &two)]);
        cdn.asked();
        assert!(!maps.look() && !maps.look());
        assert_eq!(cdn.asked()[1..], [(path("change"), 200), ("manifest.json".into(), 304), (path("change"), 304)]);
        // It breaks off half way.
        cdn.put(&path("change"), &two);
        cdn.shelf.lock().unwrap().files.get_mut(&path("change")).unwrap().cut = Some(two.len() / 2);
        assert!(!maps.look());
        // The list changes meanwhile. The new file is no map, and too large the next time.
        let (junk, huge) = (b"{\"format\": \"no map\"}".to_vec(), vec![b' '; FILE_BYTES + 1]);
        cdn.put(&path("change"), &junk);
        cdn.list(&[("change", &junk)]);
        assert!(maps.look(), "refused for good: nothing to wait for");
        cdn.put(&path("change"), &huge);
        cdn.list(&[("change", &huge)]);
        assert!(!maps.look());
        cdn.shelf.lock().unwrap().files.remove(&path("change"));
        assert!(!maps.look());
        cdn.put("manifest.json", b"<html>");
        assert!(!maps.look());
        cdn.put("manifest.json", br#"{"version": 1, "files": {"server/prod/change.server.json": {"sha256": "short"}}}"#);
        assert!(maps.look());
        assert_eq!(version(level).as_deref(), Some("1"));

        cdn.put(&path("change"), &two);
        cdn.list(&[("change", &two)]);
        assert!(maps.look());
        assert_eq!((running.map_version(), match_on(level).map_version()), (Some("1"), Some("2")));
        assert_eq!(cdn.kept(), [format!("{}{ENDING}", hex_lower(&Sha256::digest(&two))), "in-use.json".into()], "the old one is gone from the disk");
        // A blank list takes nothing away. One that has only the players' files does, but not from a match.
        cdn.put("manifest.json", br#"{"version": 1, "files": {}}"#);
        assert!(maps.look());
        assert_eq!(version(level).as_deref(), Some("2"));
        cdn.list(&[]);
        assert!(maps.look());
        assert_eq!((version(level), running.map_version()), (None, Some("1")));
        assert_eq!(cdn.kept(), ["in-use.json"], "nor at the next start");
        let refused = || map_file::refusal(symbol("echo_arena"), symbol(level)).is_some();
        assert!(refused(), "it isn't hosted by the stock arena's data");
        cdn.list(&[("change", &two)]);
        assert!(maps.look() && version(level).is_some() && !refused());
        let other = text("mpl_cdn_other_test", "1");
        cdn.put(&path("other"), &other);
        cdn.list(&[("other", &other)]);
        assert!(maps.look());
        assert_eq!((version(level), version("mpl_cdn_other_test").as_deref()), (None, Some("1")));
        assert_eq!(running.map_version(), Some("1"));
    }

    /// Guards the host's word over the CDN's, and the game's own levels: a listed file may change one, and a refused one
    /// leaves it to the server's own rules.
    #[test]
    fn the_hosts_files_come_first_and_the_games_levels_need_no_argument() {
        let (level, dyson) = ("mpl_cdn_host_test", "mpl_combat_dyson");
        custom_map(level, None, |json| json["map"]["version"] = "host".into());
        let (cdn, one) = (Fake::new("host"), text(level, "cdn"));
        cdn.put(&path("host"), &one);
        cdn.put(&path(dyson), b"{}");
        cdn.list(&[("host", &one), (dyson, b"{}")]);
        let mut maps = cdn.open();
        assert!(maps.look());
        assert_eq!(version(level).as_deref(), Some("host"));
        assert!(maps.levels.is_empty() && map_file::refusal(symbol("echo_combat"), symbol(dyson)).is_none());

        // Not given out: other tests play on this level.
        let arena = include_bytes!("../../crates/echo-server-map/examples/stock_arena.server.json");
        assert!(Listed::read("mpl_arena_a", arena, Sha256::digest(arena).into()).is_usable());
    }

    /// Guards a match on a map that is listed only now: it waits for the file, and two of them load it once. A level that
    /// stays unknown is answered soon. Bug: with the CDN gone, every match on such a level began seconds late, not only
    /// the first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_match_waits_for_a_map_that_is_new() {
        let level = "mpl_cdn_asked_test";
        let (cdn, one, two) = (Fake::new("asked"), text(level, "1"), text(level, "2"));
        cdn.list(&[]);
        start(cdn.source(), cdn.folder.clone()).await.unwrap();
        assert!(news_of(symbol("mpl_arena_a")).is_none(), "nothing to wait for on the game's own");
        cdn.asked();
        cdn.put(&path("asked"), &one);
        cdn.list(&[("asked", &one)]);
        tokio::time::sleep(FRESH).await;
        let begun = Instant::now();
        tokio::join!(news_of(symbol(level)).unwrap(), news_of(symbol(level)).unwrap());
        println!("a new map after {:?}", begun.elapsed());
        assert!(begun.elapsed() < NEWS_WAIT);
        assert_eq!(match_on(level).map_version(), Some("1"));
        assert_eq!(cdn.asked(), [("manifest.json".into(), 200), (path("asked"), 200)]);

        cdn.put(&path("asked"), &two);
        cdn.list(&[("asked", &two)]);
        tokio::time::sleep(FRESH).await;
        assert!(news_of(symbol(level)).is_none(), "the last look was just now");
        *DESK.get().unwrap().looked.lock().unwrap() = None;
        news_of(symbol(level)).unwrap().await;
        assert_eq!(match_on(level).map_version(), Some("2"));

        cdn.asked();
        assert!(news_of(symbol("mpl_cdn_never_test")).is_none(), "made-up levels don't make the server ask again and again");
        assert!(cdn.asked().is_empty());
        *DESK.get().unwrap().unknown.lock().unwrap() = None;

        cdn.shelf.lock().unwrap().silent = true;
        tokio::time::sleep(FRESH).await;
        let begun = Instant::now();
        news_of(symbol("mpl_cdn_never_test")).unwrap().await;
        assert!(begun.elapsed() < NEWS_WAIT + Duration::from_secs(1));
        assert!(news_of(symbol("mpl_cdn_never_test")).is_none(), "waited for once");
        assert!(news_of(symbol(level)).is_none(), "the map that is here will do");
        assert_eq!(match_on(level).map_version(), Some("2"));
    }

    /// A server's start on this CDN, and how long it took.
    async fn started(cdn: &Fake) -> Duration {
        let (ask, asks) = mpsc::channel();
        let desk = Box::leak(Box::new(Desk::new(ask)));
        let begun = Instant::now();
        begin(desk, asks, cdn.source(), cdn.folder.clone()).await.unwrap();
        begun.elapsed()
    }

    /// Bug: with an empty folder the server took matches before its maps were here, and the first lobby ran without its
    /// file for as long as somebody was in it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_start_waits_for_its_maps() {
        let (quick, slow) = ("mpl_cdn_quick_test", "mpl_cdn_slow_test");
        let (cdn, one, two) = (Fake::new("first"), text(quick, "1"), text(slow, "1"));
        cdn.put(&path("a"), &one);
        cdn.put(&path("b"), &two);
        cdn.list(&[("a", &one), ("b", &two)]);
        let hold = |what: Option<&str>| cdn.shelf.lock().unwrap().held = what.map(str::to_owned);

        // A list that doesn't come promises nothing.
        let silent = Fake::new("no-list");
        silent.shelf.lock().unwrap().held = Some("manifest.json".into());
        assert!((START_WAIT..START_WAIT * 2).contains(&started(&silent).await));

        hold(Some(&path("b")));
        let later = tokio::time::sleep(START_WAIT + Duration::from_secs(2));
        let (took, ()) = tokio::join!(started(&cdn), async {
            later.await;
            hold(None);
        });
        assert!((START_WAIT..FIRST_START_WAIT).contains(&took), "{took:?}");
        assert_eq!([quick, slow].map(|l| version(l).is_some()), [true, true]);

        // With the maps of the last time nobody has to wait for new ones.
        let new = text(slow, "2");
        cdn.put(&path("b"), &new);
        cdn.list(&[("a", &one), ("b", &new)]);
        hold(Some(&path("b")));
        assert!((START_WAIT..START_WAIT * 2).contains(&started(&cdn).await));
        hold(None);
    }

    /// Guards the start on a CDN that stops in the middle: it takes matches all the same, on the maps that are here.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_first_start_doesnt_wait_for_ever() {
        let (quick, never) = ("mpl_cdn_here_test", "mpl_cdn_hangs_test");
        let (cdn, one, two) = (Fake::new("hangs"), text(quick, "1"), text(never, "1"));
        cdn.put(&path("a"), &one);
        cdn.put(&path("b"), &two);
        cdn.list(&[("a", &one), ("b", &two)]);
        cdn.shelf.lock().unwrap().held = Some(path("b"));
        let took = started(&cdn).await;
        assert!((FIRST_START_WAIT..FIRST_START_WAIT + Duration::from_secs(3)).contains(&took), "{took:?}");
        assert_eq!([quick, never].map(|l| version(l).is_some()), [true, false]);
        cdn.shelf.lock().unwrap().held = None;
    }

    /// Bug: a file that stopped coming held up all after it for 300 s. One that is only slow has to arrive.
    #[test]
    fn a_stuck_file_doesnt_hold_up_the_others() {
        let (stuck, slow) = ("mpl_cdn_stuck_test", "mpl_cdn_crawls_test");
        let (cdn, one, two) = (Fake::new("stuck"), text(stuck, "1"), text(slow, "1"));
        cdn.put(&path("a"), &one);
        cdn.put(&path("b"), &two);
        cdn.list(&[("a", &one), ("b", &two)]);
        cdn.shelf.lock().unwrap().held = Some(path("a"));
        cdn.shelf.lock().unwrap().files.get_mut(&path("b")).unwrap().pause = Duration::from_millis(600);
        let mut maps = cdn.open();
        maps.stalled = Duration::from_millis(1500);
        let begun = Instant::now();
        assert!(!maps.look(), "it is looked for again");
        assert!((Duration::from_millis(3900)..Duration::from_secs(8)).contains(&begun.elapsed()), "{:?}", begun.elapsed());
        assert_eq!([stuck, slow].map(|l| version(l).is_some()), [false, true]);

        cdn.shelf.lock().unwrap().held = None;
        assert!(maps.look());
        assert!(version(stuck).is_some());
    }

    /// Bug: on a full PC a match began on its old map, as the thread that read the new one stood back. The second match
    /// asks in the middle of a download.
    #[cfg(windows)]
    #[test]
    fn nobody_stands_back_while_a_match_waits() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::{GetThreadPriority, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL};
        let (cdn, one, two) = (Fake::new("hurry"), text("mpl_cdn_hurry_test", "1"), text("mpl_cdn_hurry_two_test", "1"));
        cdn.put(&path("a"), &one);
        cdn.put(&path("b"), &two);
        cdn.list(&[("a", &one), ("b", &two)]);
        let (ask, _asks) = mpsc::channel();
        let desk: &Desk = Box::leak(Box::new(Desk::new(ask)));
        let mut maps = cdn.open();
        (maps.crew, maps.matches_run) = (desk.crew.clone(), true);
        let hold = |file: &str| cdn.shelf.lock().unwrap().held = Some(path(file));
        let reader_of = |file: &str| {
            while cdn.shelf.lock().unwrap().holding != Some(path(file)) {
                std::thread::sleep(Duration::from_millis(5));
            }
            // SAFETY: the crew keeps the handle open.
            unsafe { GetThreadPriority(desk.crew.shift().threads.last().unwrap().as_raw_handle()) }
        };

        desk.crew.stand_back_if(|| true);
        hold("a");
        let look = std::thread::spawn(move || maps.look());
        assert_eq!(reader_of("a"), THREAD_PRIORITY_LOWEST);
        assert!(desk.news_of(symbol("mpl_cdn_hurry_test")).is_some());
        assert_eq!(reader_of("a"), THREAD_PRIORITY_NORMAL, "the file that is being read");
        hold("b");
        assert_eq!(reader_of("b"), THREAD_PRIORITY_NORMAL, "and the next one");
        cdn.shelf.lock().unwrap().held = None;
        assert!(look.join().unwrap());
    }

    #[test]
    fn hostile_names_are_no_maps() {
        let sum = "a".repeat(64);
        let mut files = serde_json::Map::new();
        for name in ["..", "../../x", "a/b", "c:x", "a\\b", "", "a b", ".hidden", "a?b", "a%2e", &"x".repeat(200), "good.map-1_b"] {
            files.insert(path(name), json!({"sha256": sum}));
        }
        files.insert(path("nosum"), json!("plain text"));
        let list = read_list(json!({"version": 1, "files": files}).to_string().as_bytes()).unwrap();
        assert_eq!(list.entries.iter().map(|e| e.map.as_str()).collect::<Vec<_>>(), ["good.map-1_b"]);
        assert_eq!(list.problems.len(), 12);
        for bad in ["", "[]", "{\"version\": 2, \"files\": {}}", "{\"version\": 1}"] {
            assert!(read_list(bad.as_bytes()).is_err(), "{bad}");
        }
        let many: serde_json::Map<_, _> = (0..MOST_FILES + 5).map(|i| (path(&format!("m{i}")), json!({"sha256": sum}))).collect();
        assert_eq!(read_list(json!({"version": 1, "files": many}).to_string().as_bytes()).unwrap().entries.len(), MOST_FILES);
    }

    /// Guards `ECHO_NO_CDN`, and http on this machine only.
    #[test]
    fn an_address_is_https_or_on_this_machine() {
        assert_eq!(source(None, false).unwrap().unwrap().list, LIST);
        for here in ["http://127.0.0.1", "http://127.0.0.1:8200/", "http://127.0.0.1:8200/maps"] {
            assert!(source(Some(here), true).unwrap().is_some(), "{here}");
        }
        for away in [None, Some(""), Some("https://example.com"), Some("https://127.0.0.1.example.com"), Some("off")] {
            assert_eq!(source(away, true).unwrap(), None, "{away:?}");
        }
        for bad in ["http://example.com", "http://127.0.0.1@example.com", "http://127.0.0.1:80@example.com", "http://127.0.0.1.example.com", "on", "file:///c:/x"] {
            assert!(source(Some(bad), false).is_err(), "{bad}");
        }
        assert_eq!([0, 1, 2, 5, 99].map(|n| wait_after(n).as_secs()), [300, 5, 10, 80, 300]);
    }
}
