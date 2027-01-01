//! Map files (`--maps <folder>`): what this server needs to know about a level
//! it has no data of its own for, as its maker's editor wrote it
//! (`<level>.server.json`, read and checked by `crates/echo-server-map`).
//!
//! The network ids and the replicated variables come from the file instead of
//! a recording; which built-in rules run and which scripts comes from its
//! `modes`. A level without a file is hosted as before
//! ([`super::session::data_level`]).
//!
//! A stock level's file in that folder is only used when the host names that
//! very file by its SHA-256 (`--stock-map`). One from the CDN ([`super::map_cdn`])
//! is used because the list there names it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, RwLock, Weak};

use anyhow::{Context, Result};
use echo_script::{Limits, Row};
use echo_server_map::programs::{self, Programs};
use echo_server_map::{Capability, Code, Entries, Flow, Host, Loaded, Part, ServerMap, VarOf, Writer, limits, object_var_key};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::watch;
use tracing::{error, info, subscriber::NoSubscriber, warn};

use super::balance::echocombat_base;
use super::combat::{Course, LEVELS, LEVEL_COMBUSTION, LEVEL_DYSON, LEVEL_FISSION, LEVEL_GAUSS, course};
use super::goal::{self, Goal};
use super::map_balance::MapBalance;
use super::match_facts::MatchFacts;
use super::props;
use super::msg::{self, Handles, LEVEL_ARENA, LEVEL_SOCIAL, MODE_COMBAT_PRIVATE};
use super::session::{Session, own_rules, fixtures::Fixtures, scripts::{Kind, VarTable}};
use super::walls::doors::MapWalls;
use crate::sns::symbol;

/// The sections of a file this server uses.
const HAVE: [Capability; 9] = [
    Capability::Ids,
    Capability::Vars,
    Capability::Balance,
    Capability::Scripts,
    Capability::Places,
    Capability::Collision,
    Capability::Objects,
    Capability::Motions,
    Capability::Match,
];

/// What all map files together may keep in memory.
const MOST_KEPT: usize = 1 << 30;
/// What a variable takes in a mode's own tables: its start as it goes out, and its names here and on the players' side.
const BYTES_A_VARIABLE: usize = 256;

/// Levels this server has data of its own for, besides [`super::filter::MAPS`].
const STOCK_PARTS: [&str; 2] = ["mpl_combat_fission_climax", "r14_glb_global_mp"];

/// Objects of the combat maps with a primary name beside their node id: level, handle, primary name. Map files give the
/// primary name, as the game's own lists do; this server's lists of these three maps give the node id.
const PRIMARY_NAMES: [(u64, u16, u64); 18] = [
    (LEVEL_DYSON, 0x00a4, 0x80d6_970b_445d_2d5e),
    (LEVEL_DYSON, 0x00ae, 0x8ef2_501b_c4f0_95b5),
    (LEVEL_DYSON, 0x00af, 0x2370_c16d_b6a5_8f05),
    (LEVEL_COMBUSTION, 0x00a2, 0x80d6_970b_445d_2d5e),
    (LEVEL_COMBUSTION, 0x00a9, 0x8ef2_501b_c4f0_95b5),
    (LEVEL_COMBUSTION, 0x00aa, 0x2370_c16d_b6a5_8f05),
    (LEVEL_FISSION, 0x0060, 0xefea_d03a_7d21_b627),
    (LEVEL_FISSION, 0x00e8, 0x80d6_970b_445d_2d5e),
    (LEVEL_FISSION, 0x00ee, 0x2370_c16d_b6a5_8f05),
    (LEVEL_FISSION, 0x00ef, 0x16cb_7373_b6ad_6911),
    (LEVEL_FISSION, 0x00f0, 0x16cb_7373_b6ad_6912),
    (LEVEL_FISSION, 0x00f1, 0x3fa0_5987_362c_bb3c),
    (LEVEL_FISSION, 0x00f2, 0x7427_b6a8_d718_0721),
    (LEVEL_FISSION, 0x00f3, 0x7427_b6a8_d718_0722),
    (LEVEL_FISSION, 0x00f4, 0xe83b_6b41_ff4a_a997),
    (LEVEL_FISSION, 0x00f5, 0xe83b_6b41_ff4a_a994),
    (LEVEL_FISSION, 0x00f6, 0xe83b_6b41_ff4a_a995),
    (LEVEL_FISSION, 0x00f7, 0x7427_b6a8_d718_0723),
];

pub struct MapFile {
    loaded: Loaded,
    programs: Programs<Session>,
    /// By game type.
    modes: HashMap<u64, Mode>,
    /// From network handle to the object's name.
    objects: HashMap<u16, u64>,
    goals: Arc<[Goal]>,
    /// The walls of its `collision`.
    walls: Option<MapWalls>,
    /// Its own match rules.
    balance: Option<MapBalance>,
    /// Memory it takes, about.
    bytes: usize,
}

struct Mode {
    gametype: String,
    flow: Flow,
    /// The server follows the map's disc.
    disc: bool,
    /// The stock level whose rules and constants the mode runs on; the map's
    /// own when the server has no rules in it.
    data: u64,
    /// What the combat rules work on; `None`: other rules, or the game's own map.
    course: Option<Arc<Course>>,
    /// The stations, breakables and loose objects of a match that the map's scripts run.
    fixtures: Option<Arc<Fixtures>>,
    /// Players in a team, as the maker set it.
    team_size: Option<u8>,
    baseline: Vec<Vec<u8>>,
    vars: Arc<VarTable>,
    script_match: Arc<MatchFacts>,
    /// One for each kind of client.
    aliases: Vec<Arc<Alias>>,
}

/// What a session needs to start the map's scripts.
pub struct ScriptStart {
    pub rows: Vec<Row<Session>>,
    /// Network handle of the object each row sits on.
    pub handles: Vec<u16>,
    /// The level that object lies in.
    pub levels: Vec<u64>,
    pub vars: Arc<VarTable>,
}

/// A usable file: what is asked of it without a session, and its text. The map itself is in memory only while a session
/// is on it, once for all of them: the game's six maps would take more than the rest of the server.
struct Kept {
    stock: bool,
    /// It takes private matches on one of the game's combat levels from the server's own rules.
    private_combat_by_scripts: bool,
    gametypes: Vec<u64>,
    /// Game types the map is not for, and why.
    not_for: HashMap<u64, String>,
    packed: Vec<u8>,
    size: usize,
    stock_maps: Vec<(String, [u8; 32])>,
    open: Mutex<Weak<MapFile>>,
}

impl Kept {
    fn new(file: &MapFile, text: &[u8], stock_maps: &[(String, [u8; 32])]) -> Result<Kept, String> {
        let not_for = file.map().not_for.iter().flat_map(|n| n.gametypes.iter().map(|g| (symbol(g), one_line(&n.text)))).collect();
        Ok(Kept {
            stock: file.is_stock(),
            private_combat_by_scripts: LEVELS.contains(&file.map().level) && file.flow(MODE_COMBAT_PRIVATE).is_some_and(|f| !own_rules(Some(f))),
            gametypes: file.modes.keys().copied().collect(),
            not_for,
            packed: zstd::bulk::compress(text, 3).map_err(|e| e.to_string())?,
            size: text.len(),
            stock_maps: stock_maps.to_vec(),
            open: Mutex::default(),
        })
    }

    /// Whether it leaves this game type to the server's own rules for the level.
    fn leaves(&self, mode: u64) -> bool {
        self.stock && !self.gametypes.contains(&mode) && !self.not_for.contains_key(&mode)
    }

    /// EchoCombat's RULES page (starting score, point lock, PAUSE, POINT RATE, PAYLOAD SPEED) changes the server's own
    /// combat rules; the game's scripts know nothing of it. `echocombat`: the server answers EchoCombat. Whether a player
    /// has it shows only once he is in the match, too late to choose.
    fn yields_to_echocombat(&self, mode: u64, echocombat: bool) -> bool {
        echocombat && mode == MODE_COMBAT_PRIVATE && self.private_combat_by_scripts
    }

    fn open(&self) -> Option<Arc<MapFile>> {
        if let Some(file) = self.open.try_lock().ok().and_then(|open| open.upgrade()) {
            return Some(file);
        }
        // Reading takes a while, and so does waiting for another match that reads it.
        match Handle::try_current().map(|runtime| runtime.runtime_flavor()) {
            // This thread's other matches move to another one.
            Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(|| self.read()),
            _ => self.read(),
        }
    }

    fn read(&self) -> Option<Arc<MapFile>> {
        let mut open = self.open.lock().ok()?;
        if let Some(file) = open.upgrade() {
            return Some(file);
        }
        let text = zstd::bulk::decompress(&self.packed, self.size).ok()?;
        // Its warnings were told when the server started.
        let file = tracing::subscriber::with_default(NoSubscriber::default(), || parse(&text, &self.stock_maps));
        let file = Arc::new(file.ok()?);
        *open = Arc::downgrade(&file);
        Some(file)
    }
}

/// By every level hash a client may ask for. `None`: there is a file, but it
/// can't be used.
static MAPS: RwLock<BTreeMap<u64, Option<Arc<Kept>>>> = RwLock::new(BTreeMap::new());

/// Levels that the CDN's list had and has no more, except the game's own. The backend may still send a match on one, and
/// without its map it would run by another level's data. Locked after [`MAPS`].
static WITHDRAWN: RwLock<BTreeSet<u64>> = RwLock::new(BTreeSet::new());

fn find(level: u64) -> Option<Arc<Kept>> {
    MAPS.read().ok()?.get(&level).cloned().flatten()
}

/// Whether `level` has a usable file.
pub fn usable(level: u64) -> bool {
    find(level).is_some()
}

/// Whether the server has something of its own to go by: a map file, also a refused one, or data of the game's level.
pub fn known(level: u64) -> bool {
    has_own_data(level) || MAPS.read().is_ok_and(|maps| maps.contains_key(&level))
}

/// The file a match of this game type is hosted from. A file for one of the game's own levels only replaces the game types
/// it has a mode for: the others run by the server's own rules, as without it.
pub fn for_match(mode: u64, level: u64) -> Option<Arc<MapFile>> {
    let file = find(level).filter(|file| !file.leaves(mode))?;
    if file.yields_to_echocombat(mode, echocombat_base()) {
        info!(level = %super::filter::level_name(level), "map file not used: private combat on the game's own levels runs by the server's rules while EchoCombat is on (--no-veilnet turns it off)");
        return None;
    }
    let map = file.open();
    if map.is_none() {
        error!(level = format_args!("{level:#018x}"), "the map file was usable when the server started and isn't any more");
    }
    map
}

/// Every level with a usable file that isn't one of the game's own.
pub fn custom_levels() -> Vec<u64> {
    let Ok(maps) = MAPS.read() else { return Vec::new() };
    let mut levels: Vec<u64> = maps.iter().filter(|(level, file)| file.is_some() && !has_own_data(**level)).map(|(level, _)| *level).collect();
    levels.sort_unstable();
    levels
}

/// Why a session can't be hosted on `level`: its file was refused, or has no
/// mode for this game type. A level without a file is no reason.
pub fn refusal(mode: u64, level: u64) -> Option<String> {
    let maps = MAPS.read().ok()?;
    let Some(file) = maps.get(&level) else {
        return WITHDRAWN.read().ok()?.contains(&level).then(|| "its map is no longer on the CDN's list".into());
    };
    match file {
        None => Some("its map file was refused, the log says why".into()),
        Some(file) if file.gametypes.contains(&mode) || file.leaves(mode) => None,
        Some(file) => Some(file.not_for.get(&mode).map_or("its map file has no mode for this game type", String::as_str).to_owned()),
    }
}

/// Whether `level` has a usable file with a mode for this game type.
pub fn hosts(mode: u64, level: u64) -> bool {
    find(level).is_some_and(|file| file.gametypes.contains(&mode))
}

/// A map only for social lobbies: no match can be played on it.
pub fn only_social(level: u64) -> bool {
    level == LEVEL_SOCIAL || find(level).is_some_and(|file| !file.gametypes.is_empty() && file.gametypes.iter().all(|m| msg::SOCIAL_MODES.contains(m)))
}

/// `mpl_arena_a=<sha256>` (`--stock-map`).
pub fn parse_stock_map(text: &str) -> Result<(String, [u8; 32]), String> {
    let (name, sum) = text.split_once('=').ok_or("expected <level name>=<SHA-256 of the file>")?;
    Ok((name.trim().to_owned(), parse_sum(sum.trim())?))
}

pub fn parse_sum(text: &str) -> Result<[u8; 32], &'static str> {
    let digits = text.as_bytes();
    let mut out = [0u8; 32];
    if digits.len() != 64 {
        return Err("a SHA-256 has 64 hex digits");
    }
    for (byte, pair) in out.iter_mut().zip(digits.chunks_exact(2)) {
        let digit = |c: u8| char::from(c).to_digit(16).ok_or("a SHA-256 has only hex digits");
        *byte = (digit(pair[0])? << 4 | digit(pair[1])?) as u8;
    }
    Ok(out)
}

/// Reads every `*.server.json` in `folder`. A file that can't be used is
/// named in the log with the reason, and the others are used all the same.
pub fn load_folder(folder: &Path, stock_maps: &[(String, [u8; 32])]) -> Result<()> {
    let found = read_folder(folder, stock_maps, limits::KEPT_BYTES, MOST_KEPT)?;
    let mut maps = MAPS.write().map_err(|_| anyhow::anyhow!("the list of map files is broken"))?;
    *maps = found;
    Ok(())
}

/// `most` is what one file may keep in memory, `most_of_all` what all of them may. The files after that are refused.
fn read_folder(folder: &Path, stock_maps: &[(String, [u8; 32])], most: usize, most_of_all: usize) -> Result<BTreeMap<u64, Option<Arc<Kept>>>> {
    let list = std::fs::read_dir(folder).with_context(|| format!("--maps {}", folder.display()))?;
    let mut paths: Vec<_> = list.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.to_string_lossy().ends_with(".server.json")).collect();
    paths.sort();
    let mut found: BTreeMap<u64, (String, Option<Arc<Kept>>)> = BTreeMap::new();
    let mut kept = 0;
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let read = read(&path, stock_maps).and_then(|(file, text)| {
            let mb = file.bytes.div_ceil(1 << 20);
            let left = most_of_all - kept;
            if file.bytes > most.min(left) {
                let reason = if file.bytes > most {
                    format!("too_big: it would keep {mb} MB in memory, at most {} are allowed for a file", most >> 20)
                } else {
                    format!("too_big: it would keep {mb} MB in memory, and the files before it leave {} of {} MB", left >> 20, most_of_all >> 20)
                };
                return Err(Refused { level: Some(file.map().level).filter(|l| !has_own_data(*l)), reasons: vec![reason] });
            }
            kept += file.bytes;
            let small = Kept::new(&file, &text, stock_maps)?;
            Ok((file, small))
        });
        let (levels, file) = match read {
            Ok((file, small)) => {
                let map = file.map();
                let levels: Vec<u64> = map.clients.iter().map(|c| c.level).collect();
                info!(file = %name, map = %map.name, version = %map.version, scripts = map.scripts.run.len(), "map file loaded");
                if !map.scripts.missing.is_empty() {
                    warn!(map = %map.name, "{} scripts in all aren't in the map file", map.scripts.missing.len());
                }
                (levels, Some(Arc::new(small)))
            }
            Err(Refused { level, reasons }) => {
                for reason in reasons {
                    warn!("{name}: {}", one_line(&reason));
                }
                warn!(file = %name, "map file refused");
                (level.into_iter().collect(), None)
            }
        };
        for level in levels {
            if let Some((other, file)) = found.get_mut(&level) {
                warn!("{name} and {other} are for the same level: neither is used");
                *file = None;
            } else {
                found.insert(level, (name.clone(), file.clone()));
            }
        }
    }
    info!(folder = %folder.display(), levels = found.values().filter(|(_, f)| f.is_some()).count(), mb = kept >> 20, "map files read");
    Ok(found.into_iter().map(|(level, (_, file))| (level, file)).collect())
}

/// Words out of a map file on their way into the log: they can't begin a line of their own or fill the screen.
pub fn one_line(text: &str) -> String {
    const MOST: usize = 400;
    let mut line: String = text.chars().take(MOST).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if text.chars().nth(MOST).is_some() {
        line.push_str("...");
    }
    line
}

/// A map of the CDN's list ([`super::map_cdn`]).
pub struct Listed {
    name: String,
    levels: Vec<u64>,
    /// None: it can't be used, so nobody hosts the level without it. One of the game's own is then hosted as before.
    file: Option<Arc<Kept>>,
}

impl Listed {
    /// It may be for one of the game's own levels: the list names this very file by its SHA-256, as a host does with
    /// `--stock-map`.
    pub fn read(name: &str, bytes: &[u8], sum: [u8; 32]) -> Listed {
        let allowed: Vec<_> = stock_names().map(|stock| (stock.to_owned(), sum)).collect();
        let read = parse(bytes, &allowed).and_then(|file| {
            let (map, mb) = (file.map(), file.bytes.div_ceil(1 << 20));
            let kept = if file.bytes > limits::KEPT_BYTES {
                Err(format!("too_big: it would keep {mb} MB in memory, at most {} are allowed for a file", limits::KEPT_BYTES >> 20))
            } else {
                Kept::new(&file, bytes, &allowed)
            };
            let kept = kept.map_err(|reason| Refused { level: Some(map.level).filter(|l| !has_own_data(*l)), reasons: vec![reason] })?;
            info!(map = %name, level = %map.name, version = %map.version, mb, "map loaded from the CDN");
            Ok((map.clients.iter().map(|c| c.level).collect(), kept))
        });
        let (levels, file) = match read {
            Ok((levels, kept)) => (levels, Some(Arc::new(kept))),
            Err(Refused { level, reasons }) => {
                warn!(map = %name, "map file from the CDN refused: {}", one_line(&reasons.join(" / ")));
                (level.into_iter().collect(), None)
            }
        };
        Listed { name: name.to_owned(), levels, file }
    }

    pub fn is_usable(&self) -> bool {
        self.file.is_some()
    }
}

static LEVELS_CHANGED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::Sender::new(()));

/// Tells when [`custom_levels`] has changed.
pub fn level_changes() -> watch::Receiver<()> {
    LEVELS_CHANGED.subscribe()
}

/// Puts the maps of the CDN's list beside the host's own, for matches that begin from now on. `before`: the levels it
/// returned the last time.
pub fn publish_listed<'a>(before: &HashSet<u64>, listed: impl Iterator<Item = &'a Listed>) -> HashSet<u64> {
    let known = custom_levels();
    let mut given = HashSet::new();
    {
        let Ok(mut maps) = MAPS.write() else { return given };
        maps.retain(|level, _| !before.contains(level));
        for map in listed {
            if let Some(level) = map.levels.iter().find(|l| maps.contains_key(l)) {
                let used = if given.contains(level) { "another map of the CDN" } else { "the host's own map file" };
                info!(map = %map.name, "map from the CDN not used: {used} is for the same level");
                continue;
            }
            maps.extend(map.levels.iter().map(|level| (*level, map.file.clone())));
            given.extend(&map.levels);
        }
        if let Ok(mut withdrawn) = WITHDRAWN.write() {
            withdrawn.extend(before.iter().filter(|level| !has_own_data(**level)));
            withdrawn.retain(|level| !maps.contains_key(level));
        }
    }
    if custom_levels() != known {
        LEVELS_CHANGED.send_replace(());
    }
    given
}

struct Refused {
    /// The level the file is for, when it could be read that far and isn't
    /// one of the server's own: a stock level is still hosted without it.
    level: Option<u64>,
    reasons: Vec<String>,
}

impl From<String> for Refused {
    fn from(reason: String) -> Refused {
        Refused { level: None, reasons: vec![reason] }
    }
}

fn read(path: &Path, stock_maps: &[(String, [u8; 32])]) -> Result<(MapFile, Vec<u8>), Refused> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > limits::FILE_BYTES as u64 {
        return Err(format!("too_big: {size} bytes; at most 16 MiB are read").into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok((parse(&bytes, stock_maps)?, bytes))
}

fn stock_names() -> impl Iterator<Item = &'static str> {
    super::filter::MAPS.iter().map(|(name, _)| *name).chain(STOCK_PARTS)
}

fn parse(bytes: &[u8], stock_maps: &[(String, [u8; 32])]) -> Result<MapFile, Refused> {
    let stock: Vec<&str> = stock_names().collect();
    let allowed: Vec<(&str, [u8; 32])> = stock_maps.iter().map(|(name, sum)| (name.as_str(), *sum)).collect();
    let host = Host { have: &HAVE, stock: &stock, allowed: &allowed };
    let mut loaded = echo_server_map::load(bytes, &host).map_err(|problems| {
        // Broken or oversized JSON isn't parsed a second time for its name.
        let readable = !problems.iter().any(|p| matches!(p.code, Code::NotJson | Code::TooBig));
        let level = readable.then(|| level_of(bytes)).flatten().filter(|l| !has_own_data(*l));
        Refused { level, reasons: problems.iter().map(ToString::to_string).collect() }
    })?;
    let level = Some(loaded.map.level).filter(|l| !has_own_data(*l));
    let programs = programs::load::<Session>(&mut loaded, &Limits::default())
        .map_err(|problems| Refused { level, reasons: problems.iter().map(ToString::to_string).collect() })?;
    for warning in &loaded.warnings {
        warn!(map = %loaded.map.name, "{}", one_line(&warning.to_string()));
    }
    MapFile::new(loaded, programs).map_err(|reason| Refused { level, reasons: vec![reason] })
}

fn level_of(bytes: &[u8]) -> Option<u64> {
    let root: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    Some(symbol(root.pointer("/map/name")?.as_str()?))
}

/// The level whose balance settings fit a match on `data`'s rules: a map without built-in rules has its game type's usual ones.
pub fn balance_level(data: u64, gametype: u64, level: u64) -> u64 {
    if msg::BALANCE_LEVELS.contains(&data) { data } else { super::session::data_level(gametype, level) }
}

/// One of the game's own levels.
pub fn has_own_data(level: u64) -> bool {
    msg::captured().ids.iter().any(|(l, _)| *l == level)
}

/// A file without the section `match` is from before there was one.
fn facts_of(loaded: &Loaded, programs: &Programs<Session>, gametype: &str, vars: &VarTable) -> MatchFacts {
    let map = &loaded.map;
    let row = if map.matches.is_empty() {
        let script = |run: &echo_server_map::Run| map.scripts.programs[run.program].from.map(|f| f.script);
        let arena_rules = programs.runs(loaded, gametype).any(|run| script(run) == Some(msg::MOD_MATCH));
        super::older_files::facts(map, Kind::of(symbol(gametype)), arena_rules)
    } else {
        map.matches.iter().find(|m| m.is_for(gametype)).cloned().unwrap_or_default()
    };
    MatchFacts::new(&row, map, vars)
}

impl MapFile {
    fn new(mut loaded: Loaded, programs: Programs<Session>) -> Result<MapFile, String> {
        let map = &loaded.map;
        let mut modes = HashMap::new();
        for mode in &map.modes {
            let flow = mode.runs().ok_or("needs scripts/1, which this server can't run")?;
            // The lobby has discs of its own. `relay` only passes messages on, unless the map asks for more.
            let disc = match flow {
                Flow::Social => false,
                Flow::Relay => mode.parts.contains(&Part::Disc),
                // A combat map without a disc may name the pattern its grenades are made from, which has no network number.
                Flow::CombatCapture | Flow::CombatPayload => map.disc.is_some() && !map.others.iter().any(|o| map.disc_name == Some(o.name)),
                _ => map.disc.is_some(),
            };
            read_places(map, flow, disc)?;
            if flow != Flow::Scripts && mode.scripts && !mode.takes.is_empty() {
                return Err(format!("the {} rules of this server can't leave parts of the match (`takes`) to scripts yet", flow.name()));
            }
            let data = match flow {
                Flow::Arena | Flow::ArenaPrivate => LEVEL_ARENA,
                Flow::Social => LEVEL_SOCIAL,
                Flow::CombatCapture => course::nearest(map, &[LEVEL_DYSON, LEVEL_COMBUSTION], is_stock),
                Flow::CombatPayload => course::nearest(map, &[LEVEL_GAUSS, LEVEL_FISSION], is_stock),
                Flow::Relay | Flow::Scripts => map.level,
            };
            let keys = session_keys(map, data);
            let own_combat = matches!(flow, Flow::CombatCapture | Flow::CombatPayload) && !has_own_data(map.level);
            let course = if own_combat {
                let own: HashMap<u16, u64> = entries(map).map(|(name, handle)| (handle, name)).collect();
                let kept = |handle: u16| own.get(&handle).is_some_and(|name| is_stock(data, handle, *name));
                Some(Arc::new(Course::of_file(map, data, kept, |key| keys.get(&key).copied().unwrap_or(key))?))
            } else {
                None
            };
            let baseline = baseline(map, &mode.start, flow, data, &keys)?;
            let of_scripts = |writer: Writer| match writer {
                Writer::Mode => true,
                Writer::Core => flow == Flow::Scripts,
                Writer::None => false,
            };
            let object_at = |handle: u16| entries(map).find(|(_, h)| *h == handle).map(|(name, _)| name);
            let fixtures = if flow == Flow::Scripts { Fixtures::of_file(map, &mode.parts, object_at).map(Arc::new) } else { None };
            let of_fixtures = |key: u64| fixtures.as_ref().is_some_and(|f| f.owns(key));
            let vars = Arc::new(VarTable::new(map, &baseline, |v| mode.scripts && (of_scripts(v.writer) || of_fixtures(v.key))));
            let aliases: Vec<_> = map.clients.iter().filter_map(|c| Alias::new(map, c.level, &keys)).map(Arc::new).collect();
            for gametype in &mode.gametypes {
                let script_match = if flow == Flow::Scripts { facts_of(&loaded, &programs, gametype, &vars) } else { MatchFacts::default() };
                let team_size = mode.team_size;
                let mode = Mode {
                    gametype: gametype.clone(),
                    flow,
                    disc,
                    data,
                    course: course.clone(),
                    fixtures: fixtures.clone(),
                    team_size,
                    baseline: baseline.clone(),
                    vars: vars.clone(),
                    script_match: Arc::new(script_match),
                    aliases: aliases.clone(),
                };
                modes.insert(symbol(gametype), mode);
            }
        }
        let objects = entries(map).map(|(name, handle)| (handle, name)).collect();
        let goals = goal::of_file(&map.places, map.disc_name);
        if map.places.goals.iter().any(|g| g.target.is_none()) {
            warn!(map = %map.name, "the file doesn't say which objects the goals are (`target`): taken by name, blue_goal and orange_goal");
        }
        let walls = map.collision().map(MapWalls::new);
        let variables = map.streams.iter().map(Vec::len).sum::<usize>();
        let mut levels: Vec<u64> = modes.iter().map(|(gametype, m): (&u64, &Mode)| balance_level(m.data, *gametype, map.level)).collect();
        levels.sort_unstable();
        levels.dedup();
        levels.retain(|level| msg::BALANCE_LEVELS.contains(level));
        let balance = MapBalance::new(&map.name, &map.balance, &levels);
        if let Some(rules) = balance.as_ref().map(|b| b.blocks().arena_public) {
            for mode in modes.values_mut().filter(|m| m.flow == Flow::Arena) {
                tell_rules(&mut mode.baseline, &rules);
            }
        }
        let bytes = loaded.bytes + balance.as_ref().map_or(0, MapBalance::bytes) + walls.as_ref().map_or(0, MapWalls::bytes) + modes.len() * variables * BYTES_A_VARIABLE;
        loaded.map.forget_triangles();
        Ok(MapFile { loaded, programs, modes, objects, goals, walls, balance, bytes })
    }

    /// A match's own copy of the map's walls: its doors move. None: the file has none.
    pub fn walls(&self) -> Option<Box<MapWalls>> {
        self.walls.clone().map(Box::new)
    }

    pub fn map(&self) -> &ServerMap {
        &self.loaded.map
    }

    /// The balance settings of the map's matches. None: the server's own.
    pub fn blocks(&self) -> Option<Arc<msg::Blocks>> {
        self.balance.as_ref().map(MapBalance::blocks)
    }

    /// The gear settings of its matches, if its maker changed any.
    pub fn weapons(&self) -> Option<Arc<super::gear_table::GearTable>> {
        self.balance.as_ref()?.weapons()
    }

    /// It stands in for a level of the game itself, by the host's word (`--stock-map`) or the CDN's list.
    pub fn is_stock(&self) -> bool {
        has_own_data(self.map().level)
    }

    /// See [`super::session::SessionInfo::data`].
    pub fn data(&self, mode: u64) -> Option<u64> {
        self.modes.get(&mode).map(|m| m.data)
    }

    pub fn course(&self, mode: u64) -> Option<Arc<Course>> {
        self.modes.get(&mode)?.course.clone()
    }

    pub fn fixtures(&self, mode: u64) -> Option<Arc<Fixtures>> {
        self.modes.get(&mode)?.fixtures.clone()
    }

    pub fn flow(&self, mode: u64) -> Option<Flow> {
        self.modes.get(&mode).map(|m| m.flow)
    }

    /// The full sets of variables, one body for each stream, for the map's
    /// own level hash.
    pub fn baseline(&self, mode: u64) -> Option<&[Vec<u8>]> {
        self.modes.get(&mode).map(|m| m.baseline.as_slice())
    }

    /// What the server knows of a match that the map's scripts run.
    pub fn script_match(&self, mode: u64) -> Option<Arc<MatchFacts>> {
        self.modes.get(&mode).map(|m| m.script_match.clone())
    }

    /// The scripts of a match of this game type. None: it has none.
    pub fn scripts(&self, mode: u64) -> Option<ScriptStart> {
        let mode = self.modes.get(&mode)?;
        let rows = match self.programs.rows(&self.loaded, &mode.gametype) {
            Ok(rows) if !rows.is_empty() => rows,
            Ok(_) => return None,
            // The same rows were tried when the file was loaded.
            Err(problem) => {
                warn!(map = %self.map().name, "{problem}");
                return None;
            }
        };
        let runs = || self.programs.runs(&self.loaded, &mode.gametype);
        let handles = runs().map(|run| run.object.handle.unwrap_or(0x0fff)).collect();
        let levels = runs().map(|run| self.map().levels.get(run.object.level).map_or(u64::MAX, |l| l.level)).collect();
        Some(ScriptStart { rows, handles, levels, vars: mode.vars.clone() })
    }

    /// The objects the arena's rules send their events to.
    pub fn handles(&self) -> Option<Handles> {
        let one = |name: &str| self.map().target(name).first().copied();
        Some(Handles { match_graph: one("match")?, disc_fx: one("disc_fx")?, rules_panel: one("rules_panel")? })
    }

    pub fn team_size(&self, mode: u64) -> Option<u8> {
        self.modes.get(&mode)?.team_size
    }

    pub fn follows_disc(&self, mode: u64) -> bool {
        self.modes.get(&mode).is_some_and(|m| m.disc)
    }

    /// Where the disc begins (mm), by the value of the variable that says so. Without a list and by other rules than the
    /// arena's: where the disc's object stands when the level loads.
    pub fn disc_spawns(&self, mode: u64) -> Vec<(u8, (i32, i32, i32))> {
        let mm = |at: [f64; 3]| {
            let [x, y, z] = at.map(|m| (m * 1000.0).round() as i32);
            (x, y, z)
        };
        let map = self.map();
        let listed: Vec<_> = map.places.disc_spawns.iter().map(|s| (s.value, mm(s.at))).collect();
        if !listed.is_empty() || matches!(self.flow(mode), Some(Flow::Arena | Flow::ArenaPrivate)) {
            return listed;
        }
        let name = self.disc();
        let entries = map.levels.iter().filter_map(|l| if let Entries::Listed(list) = &l.entries { Some(list) } else { None });
        let disc = entries.flatten().find(|e| Some(e.name) == name);
        disc.and_then(|e| e.start.position).map(|at| (2, mm(at))).into_iter().collect()
    }

    /// The goals of a match of this game type. The server's arena rules can't do without: they take the arena's two if
    /// the file has none.
    pub fn goals(&self, mode: u64) -> Arc<[Goal]> {
        if self.goals.is_empty() && matches!(self.flow(mode), Some(Flow::Arena | Flow::ArenaPrivate)) {
            return goal::stock();
        }
        self.goals.clone()
    }

    /// The name of the object with this network handle.
    pub fn object_at(&self, handle: u16) -> Option<u64> {
        self.objects.get(&handle).copied()
    }

    /// The disc's object: the one the file names, the target `disc`, or the one the arena's rules know as `disc_fx`,
    /// which is the disc too.
    pub fn disc(&self) -> Option<u64> {
        if self.map().disc_name.is_some() {
            return self.map().disc_name;
        }
        let handle = self.map().target("disc").first().or(self.map().target("disc_fx").first())?;
        self.object_at(*handle)
    }

    /// How messages name the level that the disc is in, among the file's levels.
    pub fn disc_set(&self) -> Option<u32> {
        let disc = self.map().disc.as_ref()?;
        self.map().levels.iter().find(|l| l.id == disc.level).map(|l| l.level as u32)
    }

    /// The answer to a client that asks for `level`'s ids and belongs to the
    /// `clients` row of `client`. None: the file leaves this level to the server.
    pub fn ids_reply(&self, client: u64, level: u64) -> Option<Vec<u8>> {
        self.map().ids_reply(self.map().client(client)?, level)
    }

    /// What differs on the wire between this server's own data and the
    /// client's level (`client`: the first level it asked for that is in a
    /// `clients` row).
    pub fn alias(&self, mode: u64, client: u64) -> Option<Arc<Alias>> {
        let level = self.map().level_hash(self.map().client(client)?, 0)?;
        self.modes.get(&mode)?.aliases.iter().find(|a| a.level == level).cloned()
    }
}

/// Refuses parts of `places` that nothing on this server reads: the map would load and silently lack them.
fn read_places(map: &ServerMap, flow: Flow, disc: bool) -> Result<(), String> {
    let p = &map.places;
    match flow {
        Flow::Scripts | Flow::Relay => {
            let relay = flow == Flow::Relay;
            let parts = [
                ("goals without a disc", !p.goals.is_empty() && !disc),
                ("disc_spawns without a disc", !p.disc_spawns.is_empty() && !disc),
                ("capture", p.capture.is_some() && relay),
                ("track", p.track.is_some() && relay),
                ("breakables", !p.breakables.is_empty() && relay),
                ("stations", !p.stations.is_empty() && relay),
            ];
            let unread: Vec<&str> = parts.iter().filter(|(_, there)| *there).map(|(name, _)| *name).collect();
            if !unread.is_empty() {
                return Err(format!(
                    "this server doesn't read {} in places for the flow \"{}\" yet: remove them and use zones and scripts instead, or use a newer server",
                    unread.join(", "),
                    flow.name()
                ));
            }
        }
        _ => {}
    }
    if flow != Flow::Scripts && map.requires.iter().any(|c| c == "objects/1") {
        return Err(format!("this server runs the file's loose objects only with the flow \"scripts\", not with \"{}\"", flow.name()));
    }
    Ok(())
}

/// Whether the stock combat map `level` has this very object at `handle`.
fn is_stock(level: u64, handle: u16, name: u64) -> bool {
    let listed = || msg::ids_response(level, level, 0).map(msg::ids_entries).unwrap_or_default();
    PRIMARY_NAMES.contains(&(level, handle, name)) || listed().contains(&(name, handle))
}

fn entries(map: &ServerMap) -> impl Iterator<Item = (u64, u16)> {
    let listed = map.levels.iter().filter_map(|l| match &l.entries {
        Entries::Listed(list) => Some(list),
        Entries::Use(_) => None,
    });
    listed.flatten().flat_map(|e| e.handles.iter().map(|h| (e.name, *h)))
}

/// The built-in rules write the variables of single objects under the stock
/// level's name. A map with the same objects has its own level's hash in
/// theirs: from these names to the stock ones.
fn session_keys(map: &ServerMap, data: u64) -> HashMap<u64, u64> {
    let stock: HashSet<u64> = msg::baseline(data, 0).unwrap_or_default().iter().flat_map(|body| msg::vars_of(body)).map(|(key, _)| key).collect();
    let of_objects = map.streams.iter().flatten().filter_map(|v| Some((v.key, v.of.as_ref()?)));
    // Fission's end-game pillars stand in a sublevel, the only one the rules write to.
    let level = |of: &VarOf| if data == LEVEL_FISSION && of.level != map.vars_level { msg::LEVEL_FISSION_CLIMAX } else { data };
    of_objects.map(|(key, of)| (key, object_var_key(level(of), of.handle, of.component, of.var))).filter(|(key, own)| key != own && stock.contains(own)).collect()
}

/// The replicated variables as they go out, on the header this server's own
/// recordings have (only its sequence number differs from map to map).
fn baseline(map: &ServerMap, starts: &[(u64, u64)], flow: Flow, data: u64, keys: &HashMap<u64, u64>) -> Result<Vec<Vec<u8>>, String> {
    let session_key = |key: u64| keys.get(&key).copied().unwrap_or(key);
    let level = map.levels[map.vars_level].level;
    let stock = msg::baseline(data, 0);
    // An arena has a table more than a combat map.
    let headers = [stock, msg::baseline(LEVEL_ARENA, 0)];
    let header = |stream: usize| headers.iter().flatten().find_map(|s| s.get(stream)?.get(..30)).map(<[u8]>::to_vec);
    let mut streams = Vec::new();
    for (i, vars) in map.streams.iter().enumerate() {
        let mut body = header(i).ok_or("more variable streams than the game has")?;
        body[..8].copy_from_slice(&level.to_le_bytes());
        body[28..30].copy_from_slice(&(vars.len() as u16).to_le_bytes());
        for var in vars {
            let of_mode = starts.iter().find(|(key, _)| *key == var.key).map(|(_, raw)| *raw);
            body.extend_from_slice(&session_key(var.key).to_le_bytes());
            body.extend_from_slice(&of_mode.unwrap_or_else(|| start_value(var.key, var.raw, flow, i)).to_le_bytes());
        }
        streams.push(body);
    }
    let own: HashSet<u64> = map.streams.iter().flatten().map(|v| session_key(v.key)).collect();
    // The combat rules write the variables of the objects the file has, and a player's game makes the others at their
    // first value, as it does a capture point's points on the game's own maps.
    let any_objects = data == LEVEL_SOCIAL || matches!(flow, Flow::CombatCapture | Flow::CombatPayload);
    let rules_write = stock.filter(|_| !any_objects).unwrap_or_default();
    let missing = rules_write.iter().flat_map(|body| msg::vars_of(body)).filter(|(key, _)| !own.contains(key)).count();
    if missing > 0 {
        return Err(format!("{missing} variables that the built-in {} rules write aren't in vars", flow.name()));
    }
    Ok(streams)
}

/// A public match's variables begin with the values it is played by, also where the file still has the game's. A private
/// match's come from its RULES screen.
fn tell_rules(baseline: &mut [Vec<u8>], rules: &super::balance::ArenaPublic) {
    use msg::Val;
    let mut told = vec![
        (symbol("net_match_settings_round_time_in_seconds"), Val::Lo32(rules.round_secs as u32)),
        (0x6a53_c5cc_3c3f_d9c8, Val::Lo32(rules.mercy_margin)),
    ];
    if let Some(secs) = rules.plan.goal_secs {
        told.extend([(symbol("net_respawn_time"), Val::F32(secs)), (symbol("net_catapult_time"), Val::F32(rules.launch_secs))]);
    }
    for body in baseline {
        for &(key, value) in &told {
            if let Some(old) = msg::var_raw(body, key) {
                *body = msg::with_var(body, key, value.resolve(old));
            }
        }
    }
}

/// A private arena match begins with other values than a public one. Where the
/// file gives none for this mode, a variable its maker left at the public value
/// gets the private one.
fn start_value(key: u64, raw: u64, flow: Flow, stream: usize) -> u64 {
    if flow != Flow::ArenaPrivate {
        return raw;
    }
    let of = |mode: u64| msg::baseline(LEVEL_ARENA, mode).and_then(|s| msg::var_raw(s.get(stream)?, key));
    match of(msg::MODE_ARENA_PRIVATE) {
        Some(private) if of(0) == Some(raw) => private,
        _ => raw,
    }
}

/// The ids by which one player's game knows the level, the disc and the
/// variables of single objects, where they differ from the ones the session
/// works with (the map's own level hash, the stock arena's disc). Applied to
/// its messages as they come in and go out.
#[derive(Debug)]
pub struct Alias {
    /// The client's hash of the map's own level.
    level: u64,
    /// Each level's hash in the file, and the client's where it is another.
    levels: Vec<(u64, u64)>,
    vars: u64,
    vars_level: u64,
    disc_level: u64,
    disc: (u32, u8),
    /// The disc's number in touch messages.
    disc_touch: u32,
    touch: TouchNumbers,
    /// From the session's name of a variable to the client's.
    keys: HashMap<u64, u64>,
}

/// A game counts a level's touchable objects apart from its moving ones: touch messages name an object by another number
/// than its states. The session works with the states' number. Here are the objects whose two numbers differ, by the low
/// half of their level's hash.
#[derive(Debug, Default)]
struct TouchNumbers {
    entries: HashMap<(u32, u32), u32>,
    touches: HashMap<(u32, u32), u32>,
}

/// Marks the touch number of an object that isn't the moving one of the same number.
const NOT_MOVING: u32 = 1 << 31;

/// An object's number as players' games send it in touch messages, unless it has a `touch_entry`.
pub fn touch_number(entry: u32) -> u32 {
    entry & !NOT_MOVING
}

impl TouchNumbers {
    fn of_file(map: &ServerMap) -> TouchNumbers {
        let mut numbers = TouchNumbers::default();
        for o in map.disc.iter().chain(map.loose.iter().map(|o| &o.object)) {
            let level = map.levels.iter().find(|l| l.id == o.level);
            if let Some((level, touch)) = level.zip(o.touch_entry) {
                let (set, entry) = (level.level as u32, u32::from(o.entry));
                numbers.entries.insert((set, touch), entry);
                numbers.touches.insert((set, entry), touch);
            }
        }
        numbers
    }

    fn incoming(&self, set: u32, touch: u32) -> u32 {
        match self.entries.get(&(set, touch)) {
            Some(entry) => *entry,
            None if self.touches.contains_key(&(set, touch)) => touch | NOT_MOVING,
            None => touch,
        }
    }

    fn outgoing(&self, set: u32, entry: u32) -> u32 {
        self.touches.get(&(set, entry)).copied().unwrap_or(touch_number(entry))
    }
}

/// The entry number's seven bits in an object state (see `props`).
const ENTRY_BIT: usize = 192 + 11;

impl Alias {
    /// `session_keys`: from the map's names of variables to the session's.
    fn new(map: &ServerMap, client: u64, session_keys: &HashMap<u64, u64>) -> Option<Alias> {
        let row = map.client(client)?;
        let vars_level = map.level_hash(row, map.vars_level)?;
        let level = map.level_hash(row, 0)?;
        let disc = map.disc_id(row).unwrap_or((msg::DISC_OBJECT_ID, 0));
        let disc_level = (0..map.levels.len()).filter_map(|i| map.level_hash(row, i)).find(|h| *h as u32 == disc.0).unwrap_or(level);
        let names = map.streams.iter().flatten().map(|v| (session_keys.get(&v.key).copied().unwrap_or(v.key), map.var_key(row, v)));
        let keys = names.filter(|(session, client)| session != client).collect();
        let levels = map.levels.iter().enumerate().filter_map(|(i, l)| Some((l.level, map.level_hash(row, i)?))).filter(|(file, client)| file != client).collect();
        let disc_touch = map.disc.as_ref().and_then(|d| d.touch_entry).unwrap_or(disc.1.into());
        let touch = TouchNumbers::of_file(map);
        Some(Alias { level, levels, vars: map.levels[map.vars_level].level, vars_level, disc_level, disc, disc_touch, touch, keys })
    }

    /// A game sends everything it moves of one level in one message. The disc among other objects, as a message of its own.
    pub fn disc_among_others(&self, ty: u64, d: &[u8]) -> Option<Vec<u8>> {
        if ty != msg::PHYSICS || d.get(4..8) != Some(&self.disc.0.to_le_bytes()) {
            return None;
        }
        let (disc, others): (Vec<_>, Vec<_>) = props::records(d).into_iter().partition(|r| props::entry_of(r) == self.disc.1);
        (!others.is_empty()).then_some(props::message_of(d, disc.get(..1)?))
    }

    /// Puts the server's count on the disc in such a message. None: the disc was refused and comes out.
    pub fn settle_disc(&self, d: &mut Vec<u8>, count: Option<u8>) {
        let records = props::records(d);
        let mut discs = (0..records.len()).filter(|&i| props::entry_of(&records[i]) == self.disc.1);
        match (count, discs.next(), discs.next()) {
            (Some(count), Some(i), None) => props::stamp(d, i, count),
            _ => *d = props::message_of(d, &records.into_iter().filter(|r| props::entry_of(r) != self.disc.1).collect::<Vec<_>>()),
        }
    }

    pub fn incoming(&self, ty: u64, d: &mut [u8]) {
        let at = match ty {
            msg::PHYSICS => 4,
            msg::TOUCH_XFER_RELIABLE | msg::TOUCH_XFER_MAILBOX => 0,
            _ => return,
        };
        let touched = ty != msg::PHYSICS;
        let disc = if touched { self.disc_touch } else { self.disc.1.into() };
        if d.get(at..at + 4) == Some(&self.disc.0.to_le_bytes()) && entry(ty, d) == Some(disc) {
            d[at..at + 4].copy_from_slice(&msg::DISC_OBJECT_ID.to_le_bytes());
            set_entry(ty, d, 0);
        } else {
            swap_half(d, at, self.levels.iter().map(|(file, client)| (*client, *file)));
            if touched && let (Some(set), Some(touch)) = (u32_at(d, at), entry(ty, d)) {
                set_entry(ty, d, self.touch.incoming(set, touch));
            }
        }
    }

    pub fn outgoing(&self, ty: u64, d: &mut [u8]) {
        match ty {
            msg::REPLICATED_VARS if d.get(..8) == Some(&self.vars.to_le_bytes()) => {
                d[..8].copy_from_slice(&self.vars_level.to_le_bytes());
                self.rename_vars(d);
            }
            msg::PHYSICS if entry(ty, d) == Some(0) && d[4..8] == msg::DISC_OBJECT_ID.to_le_bytes() => {
                d[4..8].copy_from_slice(&self.disc.0.to_le_bytes());
                set_entry(ty, d, self.disc.1.into());
            }
            msg::PHYSICS => swap_half(d, 4, self.levels.iter().copied()),
            msg::TOUCH_GRANTED | msg::TOUCH_DECLINED if d.get(..8) == Some(&LEVEL_ARENA.to_le_bytes()) && entry(ty, d) == Some(0) => {
                d[..8].copy_from_slice(&self.disc_level.to_le_bytes());
                set_entry(ty, d, self.disc_touch);
            }
            msg::TOUCH_GRANTED | msg::TOUCH_DECLINED => {
                if let (Some(set), Some(number)) = (u32_at(d, 0), entry(ty, d)) {
                    set_entry(ty, d, self.touch.outgoing(set, number));
                }
                swap_level(d, 0, &self.levels);
            }
            msg::ACTOR_DESTROY => swap_level(d, 0, &self.levels),
            msg::ACTOR_CREATE => swap_level(d, 40, &self.levels),
            _ => {}
        }
    }

    fn rename_vars(&self, d: &mut [u8]) {
        if self.keys.is_empty() {
            return;
        }
        for row in d.get_mut(30..).unwrap_or_default().chunks_exact_mut(16) {
            let key = u64::from_le_bytes(row[..8].try_into().unwrap_or_default());
            if let Some(name) = self.keys.get(&key) {
                row[..8].copy_from_slice(&name.to_le_bytes());
            }
        }
    }
}

fn swap_level(d: &mut [u8], at: usize, levels: &[(u64, u64)]) {
    let Some(here) = d.get_mut(at..at + 8) else { return };
    if let Some((_, to)) = levels.iter().find(|(from, _)| *here == from.to_le_bytes()) {
        here.copy_from_slice(&to.to_le_bytes());
    }
}

/// Messages about moving objects name a level by the low half of its hash.
fn swap_half(d: &mut [u8], at: usize, mut levels: impl Iterator<Item = (u64, u64)>) {
    let Some(here) = d.get_mut(at..at + 4) else { return };
    if let Some((_, to)) = levels.find(|(from, _)| *here == (*from as u32).to_le_bytes()) {
        here.copy_from_slice(&(to as u32).to_le_bytes());
    }
}

/// Where the entry number stands in a touch message.
fn touch_entry_at(ty: u64) -> usize {
    if matches!(ty, msg::TOUCH_GRANTED | msg::TOUCH_DECLINED) { 0x0c } else { 0x14 }
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

pub fn entry(ty: u64, d: &[u8]) -> Option<u32> {
    if ty == msg::PHYSICS {
        // only a message with a single object in it, as the disc's is
        return (d.len() == 64).then(|| (0..7).fold(0, |v, k| v | u32::from(d[(ENTRY_BIT + k) >> 3] >> ((ENTRY_BIT + k) & 7) & 1) << k));
    }
    u32_at(d, touch_entry_at(ty))
}

fn set_entry(ty: u64, d: &mut [u8], entry: u32) {
    if ty != msg::PHYSICS {
        let at = touch_entry_at(ty);
        if let Some(number) = d.get_mut(at..at + 4) {
            number.copy_from_slice(&entry.to_le_bytes());
        }
        return;
    }
    for k in 0..7 {
        let (byte, bit) = ((ENTRY_BIT + k) >> 3, (ENTRY_BIT + k) & 7);
        d[byte] = d[byte] & !(1 << bit) | (entry as u8 >> k & 1) << bit;
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    const STOCK_ARENA: &str = include_str!("../../crates/echo-server-map/examples/stock_arena.server.json");
    /// An object no stock map has.
    pub const NEW_OBJECT: (u64, u16) = (0x0123_4567_89ab_cdef, 0xa111);
    /// A shared number of the test map's own script.
    pub const SHARED_COUNT: u64 = 0x1122_3344_5566_7788;

    fn sum(text: &str) -> [u8; 32] {
        Sha256::digest(text).into()
    }

    fn reasons(text: &str, stock_maps: &[(String, [u8; 32])]) -> Vec<String> {
        parse(text.as_bytes(), stock_maps).err().map(|r| r.reasons).unwrap_or_default()
    }

    fn base64(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for part in bytes.chunks(3) {
            let bits = (0..3).fold(0u32, |v, i| v << 8 | u32::from(part.get(i).copied().unwrap_or(0)));
            for i in 0..4 {
                out.push(if i <= part.len() { char::from(DIGITS[(bits >> (18 - 6 * i) & 63) as usize]) } else { '=' });
            }
        }
        out
    }

    /// Guards a maker's own round time and mercy rule: the match runs by them, a private one starts with them on its RULES
    /// screen and goes back to them at a restart.
    #[test]
    fn a_match_runs_by_the_rules_of_its_map() {
        let level = custom_map("mpl_arena_own_rules_test", None, |json| {
            json["requires"].as_array_mut().unwrap().push("balance/1".into());
            json["balance"] = json!({"docs": [{"name": "mp_arena_rules", "json": {
                "mercy_win_point_spread": 4, "mercy_win_point_spread_private": 6,
                "round_rules": {"round_time": 90.0, "round_time_private": 150.0}}}]});
        });
        let file = for_match(symbol("echo_arena"), level).unwrap();
        let own = file.blocks().expect("rules of its own");
        let begins = file.baseline(symbol("echo_arena")).unwrap()[0].clone();
        assert_eq!(msg::var_raw(&begins,symbol("net_match_settings_round_time_in_seconds")).map(|v| v as u32), Some(90), "and players are told so");
        assert_eq!((own.arena_public.round_secs, own.arena_public.mercy_margin), (90.0, 4));
        assert_eq!((own.arena_private.round_secs(), own.arena_private.mercy_margin()), (150.0, Some(6)));
        assert_eq!(msg::arena_public().round_secs, 300.0, "other maps keep the server's");
        assert!(for_match(symbol("echo_arena"), custom_arena("mpl_arena_no_rules_test")).unwrap().blocks().is_none());
    }

    /// The lobby's rooms are levels of their own, which a Quest player's game names by another hash.
    #[test]
    fn a_quest_player_knows_the_rooms_by_other_hashes() {
        let alias = Alias { level: 0xb1, levels: vec![(0xa1, 0xb1), (0xa2, 0xb2)], vars: 0, vars_level: 0, disc_level: 0, disc: (msg::DISC_OBJECT_ID, 0), disc_touch: 0, touch: TouchNumbers::default(), keys: HashMap::new() };
        for (ours, quest) in [(0xa1u8, 0xb1u8), (0xa2, 0xb2), (0x77, 0x77)] {
            let mut state = vec![0; 104];
            state[4] = ours;
            alias.outgoing(msg::PHYSICS, &mut state);
            assert_eq!(state[4], quest);
            alias.incoming(msg::PHYSICS, &mut state);
            assert_eq!(state[4], ours);
            let mut touch = vec![0; 48];
            touch[0] = quest;
            alias.incoming(msg::TOUCH_XFER_RELIABLE, &mut touch);
            assert_eq!(touch[0], ours);
            alias.outgoing(msg::TOUCH_GRANTED, &mut touch);
            assert_eq!(touch[0], quest);
        }
    }

    /// Guards goals by object: the one the file names, and by name in a file from before it could.
    #[test]
    fn goals_have_the_objects_the_file_names() {
        let level = custom_arena("mpl_arena_goals_test");
        let goals = for_match(symbol("echo_arena"), level).unwrap().goals(symbol("echo_arena"));
        assert_eq!(goals.iter().map(|g| g.object).collect::<Vec<_>>(), [0xb1, symbol("orange_goal")]);
        let place = |g: &Goal| (g.area.center, g.zone_centre);
        assert!(goals.iter().zip(goal::stock().iter()).all(|(a, b)| place(a) == place(b) && a.defended_by == b.defended_by));
    }

    /// The stock arena under another name, with one new object. The map is known to `find` from then on.
    pub fn custom_arena(name: &str) -> u64 {
        custom_arena_with(name, None)
    }

    /// The same with a script on the new object, for every game type the stock arena has.
    pub fn custom_arena_with(name: &str, program: Option<serde_json::Value>) -> u64 {
        custom_map(name, program, |_| ())
    }

    /// The arena's room as a map only for public lobbies.
    pub fn custom_lobby(name: &str) -> u64 {
        custom_map(name, None, |json| {
            json["vars"]["streams"] = json!([[]]);
            json["modes"] = json!([{"gametypes": ["social_2.0"], "flow": "social"}]);
        })
    }

    /// The same, with `change` made to the file before it is read.
    pub fn custom_map(name: &str, program: Option<serde_json::Value>, change: impl FnOnce(&mut serde_json::Value)) -> u64 {
        let level = symbol(name);
        let text = custom_text(name, program, change);
        let file = parse(text.as_bytes(), &[]).unwrap_or_else(|r| panic!("{:?}", r.reasons));
        let kept = Kept::new(&file, text.as_bytes(), &[]).unwrap();
        MAPS.write().unwrap().insert(level, Some(Arc::new(kept)));
        level
    }

    /// Guards the host's memory: a map goes with its last session, and two sessions have one between them.
    #[test]
    fn a_map_is_in_memory_while_a_session_is_on_it() {
        let level = custom_arena("mpl_arena_sleeps_test");
        let open = || for_match(symbol("echo_arena"), level).unwrap();
        let (one, two) = (open(), open());
        assert!(Arc::ptr_eq(&one, &two));
        let gone = Arc::downgrade(&one);
        drop((one, two));
        assert!(gone.upgrade().is_none());
        assert_eq!(open().map().level, level);
    }

    /// Guards the host's memory against one file, and against many that are all right by themselves.
    #[test]
    fn files_keep_so_much_memory_and_no_more() {
        let folder = std::env::temp_dir().join(format!("echo-map-files-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let names = ["mpl_room_a", "mpl_room_b", "mpl_room_c"];
        for name in names {
            std::fs::write(folder.join(format!("{name}.server.json")), custom_text(name, None, |_| ())).unwrap();
        }
        let one = parse(custom_text(names[0], None, |_| ()).as_bytes(), &[]).ok().unwrap().bytes;
        let loads = |most, most_of_all| {
            let found = read_folder(&folder, &[], most, most_of_all).unwrap();
            names.map(|name| found[&symbol(name)].is_some())
        };
        let (all, two, none) = (loads(one * 2, one * 4), loads(one * 2, one * 5 / 2), loads(one / 2, one * 4));
        std::fs::remove_dir_all(&folder).unwrap();
        // A refused one is known, so nobody hosts it without its file.
        assert_eq!((all, two, none), ([true; 3], [true, true, false], [false; 3]));
    }

    fn read_custom(name: &str, program: Option<serde_json::Value>, change: impl FnOnce(&mut serde_json::Value)) -> Result<MapFile, Vec<String>> {
        parse(custom_text(name, program, change).as_bytes(), &[]).map_err(|r| r.reasons)
    }

    fn packed(id: &str, program: &serde_json::Value) -> serde_json::Value {
        let text = program.to_string();
        let data = base64(&zstd::bulk::compress(text.as_bytes(), 3).unwrap());
        json!({"id": id, "packing": "zstd+base64", "size": text.len(), "sha256": echo_server_map::hex(&sum(&text)), "data": data})
    }

    pub fn custom_text(name: &str, program: Option<serde_json::Value>, change: impl FnOnce(&mut serde_json::Value)) -> String {
        let level = symbol(name);
        let hash = format!("{level:016x}");
        let mut json: serde_json::Value = serde_json::from_str(STOCK_ARENA).unwrap();
        json["map"]["name"] = name.into();
        json["map"]["level"] = hash.clone().into();
        json["map"]["clients"][0]["level"] = hash.clone().into();
        json["ids"]["levels"][0]["name"] = name.into();
        json["places"]["goals"][0]["target"] = "actor/00000000000000b1".into();
        json["ids"]["levels"][0]["level"] = hash.into();
        let list = json["ids"]["levels"][0]["entries"].as_array_mut().unwrap();
        let place = list.len();
        list.push(json!({"name": format!("{:016x}", NEW_OBJECT.0), "handles": [format!("{:04x}", NEW_OBJECT.1)]}));
        if let Some(program) = program {
            json["ids"]["targets"]["new_object"] = format!("main/{place}").into();
            let vars = json["vars"]["streams"][0].as_array_mut().unwrap();
            vars.push(json!({"key": format!("{SHARED_COUNT:016x}"), "type": "int", "start": 0, "writer": "mode"}));
            json["scripts"] = json!({"programs": [packed("own", &program)], "run": [{"program": "own", "module": "00000000000000aa", "target": "new_object"}]});
            json["requires"].as_array_mut().unwrap().push("scripts/1".into());
        }
        json["modes"] = json!([
            {"gametypes": ["echo_arena", "echo_arena_public_ai"], "flow": "arena"},
            {"gametypes": ["echo_arena_private"], "flow": "arena_private"}]);
        change(&mut json);
        json["map"]["net_fingerprint"] = "0".repeat(64).into();
        // the reader names the fingerprint it wants
        let told = reasons(&json.to_string(), &[]).join(" ");
        let print = told.split(|c: char| !c.is_ascii_hexdigit()).find(|w| w.len() == 64 && w.contains(|c| c != '0'));
        json["map"]["net_fingerprint"] = print.unwrap_or_else(|| panic!("no fingerprint in: {told}")).into();
        json.to_string()
    }

    /// Puts Fission's eight pillars into a sublevel of the map's own, whose hash is then in their variables' keys.
    fn own_climax(json: &mut serde_json::Value) {
        let (level, progress) = (symbol("mpl_own_fission_climax"), symbol("net_target_progress"));
        let pillars = 0x100..0x108u16;
        let entries: Vec<_> = pillars.clone().map(|h| json!({"name": format!("{:016x}", 0xa000 + u64::from(h)), "handles": [format!("{h:04x}")]})).collect();
        json["ids"]["levels"].as_array_mut().unwrap().push(json!({"id": "climax", "name": "mpl_own_fission_climax", "level": format!("{level:016x}"), "entries": entries}));
        for (place, handle) in pillars.enumerate() {
            let target = format!("object_{handle:04x}");
            json["ids"]["targets"][&target] = format!("climax/{place}").into();
            let stock = format!("{:016x}", object_var_key(msg::LEVEL_FISSION_CLIMAX, handle, echo_server_map::FIRST_SCRIPT, progress));
            let mut vars = json["vars"]["streams"].as_array_mut().unwrap().iter_mut().flat_map(|s| s.as_array_mut().unwrap());
            let var = vars.find(|v| v["key"] == stock.as_str()).unwrap();
            var["key"] = format!("{:016x}", object_var_key(level, handle, echo_server_map::FIRST_SCRIPT, progress)).into();
            var["of"] = json!({"target": target, "var": format!("{progress:016x}")});
        }
    }

    /// Guards custom maps made from the game's combat maps:their files give some objects another name than this server's
    /// lists do. The players get the file's names. Another object at such a handle is the maker's own business.
    #[test]
    fn maps_made_from_the_combat_maps_are_accepted_by_either_name() {
        // match, game_state, objective, first and last gear
        let maps = [
            ("dyson", LEVEL_DYSON, "capture", [0xc7, 0xaf, 0xae, 0xa5, 0xaa]),
            ("combustion", LEVEL_COMBUSTION, "capture", [0xb3, 0xaa, 0xa9, 0xa3, 0xa4]),
            ("fission", LEVEL_FISSION, "payload", [0xff, 0xee, 0x60, 0xe9, 0xea]),
        ];
        for (map, stock, objective, at) in maps {
            let made = |stranger: Option<u16>| {
                read_custom(&format!("mpl_own_{map}_test"), None, |json| {
                    let mut list = msg::ids_entries(msg::ids_response(stock, stock, 0).unwrap());
                    list.sort_by_key(|(_, handle)| *handle);
                    for (name, handle) in &mut list {
                        if let Some(row) = PRIMARY_NAMES.iter().find(|row| (row.0, row.1) == (stock, *handle)) {
                            *name = row.2;
                        }
                        if stranger == Some(*handle) {
                            *name = NEW_OBJECT.0;
                        }
                    }
                    let place = |handle: u16| format!("main/{}", list.iter().position(|(_, h)| *h == handle).unwrap());
                    json["ids"]["targets"] = json!({"match": place(at[0]), "game_state": place(at[1]), objective: place(at[2]), "gear": [place(at[3]), place(at[4])]});
                    let entries = list.iter().map(|(name, handle)| json!({"name": format!("{name:016x}"), "handles": [format!("{handle:04x}")]}));
                    json["ids"]["levels"] = json!([{"id": "main", "name": json["map"]["name"], "level": json["map"]["level"], "entries": entries.collect::<Vec<_>>()}]);
                    let vars = |body: &Vec<u8>| msg::vars_of(body).iter().map(|(key, raw)| json!({"key": format!("{key:016x}"), "type": "raw", "raw": format!("{raw:016x}"), "writer": "mode"})).collect::<Vec<_>>();
                    json["vars"]["streams"] = msg::baseline(stock, 0).unwrap().iter().map(vars).collect();
                    json["places"] = objective_places(objective);
                    json["modes"] = json!([{"gametypes": ["echo_combat"], "flow": format!("combat_{objective}")}]);
                    if stock == LEVEL_FISSION {
                        own_climax(json);
                    }
                })
            };
            let file = made(None).unwrap_or_else(|reasons| panic!("{map}: {reasons:?}"));
            assert_eq!(file.data(symbol("echo_combat")), Some(stock), "{map}");
            let level = symbol(&format!("mpl_own_{map}_test"));
            let sent = msg::ids_entries(&file.ids_reply(level, level).unwrap()).into_iter().find(|(_, h)| *h == at[2]).unwrap().0;
            assert!(PRIMARY_NAMES.contains(&(stock, at[2], sent)), "{map}: players get the file's name");
            for own in [at[2], at[0]] {
                assert_eq!(made(Some(own)).unwrap().data(symbol("echo_combat")), Some(stock), "{map}: an own object at {own:x}");
            }
        }
    }

    fn objective_places(objective: &str) -> serde_json::Value {
        if objective == "capture" {
            return json!({"capture": {"shapes": [{"sphere": {"centre": [0, 0, 0], "radius": 3}}]}});
        }
        // Numbers out of order, as in a track with a point put in later.
        let points = [(40, 0, None), (90, 2, Some("checkpoint")), (41, 4, None), (30, 6, Some("end"))];
        let points = points.map(|(n, m, kind)| match kind {
            Some(kind) => json!({"n": n, "m": m, "at": [m, 0, 0], "kind": kind}),
            None => json!({"n": n, "m": m, "at": [m, 0, 0]}),
        });
        json!({"track": {"points": points}})
    }

    /// What grenades are made from.
    const GRENADE: &str = "d5ebbf55f4b5fda1";

    /// A combat map on the arena's own objects: its match rules, an objective, one breakable, and nothing else.
    pub fn combat_from_kits(name: &str, objective: &str, change: impl FnOnce(&mut serde_json::Value)) -> Result<MapFile, Vec<String>> {
        read_custom(name, None, |json| {
            put_kits(json, objective);
            change(json);
        })
    }

    fn put_kits(json: &mut serde_json::Value, objective: &str) {
        let place = json["ids"]["levels"][0]["entries"].as_array().unwrap().len() - 1;
        // As in files made from the game's combat maps.
        json["ids"]["disc"]["name"] = GRENADE.into();
        json["ids"]["others"] = json!([{"name": GRENADE, "level": "main", "position": [0, 0, 0]}]);
        json["ids"]["targets"] = json!({"match": "main/20", objective: format!("main/{place}"), "wall": "main/3"});
        json["vars"]["streams"][0].as_array_mut().unwrap().push(json!({"key": format!("{SHARED_COUNT:016x}"), "type": "bool", "start": true, "writer": "mode"}));
        json["places"] = objective_places(objective);
        json["places"]["breakables"] = json!([{"id": "wall", "slot": 105, "target": "wall", "health": 50, "key": format!("{SHARED_COUNT:016x}"),
            "box": {"centre": [1, 0, 0], "half": [1, 1, 0.1]}}]);
        json["modes"] = json!([{"gametypes": ["echo_combat", "echo_combat_private"], "flow": format!("combat_{objective}")}]);
    }

    /// The same as a level to host, for the server's own rules.
    pub fn custom_combat_by_rules(name: &str, objective: &str) -> u64 {
        custom_map(name, None, |json| put_kits(json, objective))
    }

    /// The same with a script and the variables of type `symbol` it writes.
    pub fn custom_combat(name: &str, objective: &str, program: &serde_json::Value, symbols: &[u64]) -> u64 {
        custom_map(name, None, |json| {
            put_kits(json, objective);
            let rows = json["vars"]["streams"][0].as_array_mut().unwrap();
            rows.extend(symbols.iter().map(|key| json!({"key": format!("{key:016x}"), "type": "hash", "raw": "0000000000000000", "writer": "mode"})));
            json["scripts"] = json!({"programs": [packed("own", program)], "run": [{"program": "own", "module": "00000000000000aa", "target": "wall"}]});
            json["requires"].as_array_mut().unwrap().push("scripts/1".into());
        })
    }

    /// Guards combat on any map: one that shares nothing with the game's combat maps, without stations, gear and
    /// announcer, plays to its end, and every message goes to the objects and the level it has.
    #[test]
    fn combat_from_kits_plays_to_its_end() {
        use crate::engine::combat::{self, Combat, Out, Phase, Winner};
        for (objective, winner) in [("capture", Winner::Blue), ("payload", Winner::Orange)] {
            let name = format!("mpl_own_{objective}_kits_test");
            let file = combat_from_kits(&name, objective, |_| {}).unwrap_or_else(|reasons| panic!("{objective}: {reasons:?}"));
            assert!(!file.follows_disc(symbol("echo_combat")), "{objective}: nobody throws the arena's disc");
            let course = file.course(symbol("echo_combat")).unwrap();
            assert_eq!(course.barriers.len(), 1);
            let mut c = Combat::on(course, serde_json::Value::Null, serde_json::Value::Null);
            c.set_payload_holders(vec![0]);
            c.set_barriers_down(vec![file.map().target("wall")[0]]);
            let (team, mut sent) = (u8::from(winner == Winner::Orange), Vec::new());
            for _ in 0..20_000 {
                sent.extend(c.step(0.1, &[(team, true, Some([0.0; 3]), 0)]));
            }
            assert!(c.phase == Phase::Over && c.winner == Some(winner), "{objective}: {:?} {:?}", c.phase, c.winner);
            assert!(c.vars().contains(&(SHARED_COUNT, msg::Val::Lo32(0))), "the broken wall's variable");
            let own: HashSet<u16> = entries(file.map()).map(|(_, h)| h).chain([0x0fff]).collect();
            for out in &sent {
                match out {
                    Out::Event(sym, _, handle, _) => assert!(own.contains(handle), "{objective}: event {sym:016x} for {handle:04x}"),
                    Out::Reliable(ty, body) if *ty == combat::CAPTURE_UPDATE => assert_eq!(body[..8], symbol(&name).to_le_bytes()),
                    _ => {}
                }
            }
            let points: Vec<u16> = sent.iter().filter_map(|o| if let Out::Reliable(combat::PAYLOAD_TRACKPOINT, b) = o { Some(u16::from_le_bytes([b[2], b[3]])) } else { None }).collect();
            assert_eq!(points, if objective == "payload" { vec![90, 41, 30] } else { vec![] }, "each track point once, in the track's order");
        }
    }

    /// Guards a disc its maker put into a combat map: no target has to name it.
    #[test]
    fn a_combat_map_keeps_a_disc_of_its_own() {
        let combat = symbol("echo_combat");
        let own = |json: &mut serde_json::Value| {
            json["ids"]["others"] = json!([]);
            json["ids"]["disc"].as_object_mut().unwrap().remove("name");
        };
        assert!(combat_from_kits("mpl_own_disc_test", "capture", own).unwrap().follows_disc(combat));
        let none = |json: &mut serde_json::Value| drop(json["ids"].as_object_mut().unwrap().remove("disc"));
        assert!(!combat_from_kits("mpl_own_no_disc_test", "capture", none).unwrap().follows_disc(combat));
    }

    /// Guards the maker's way to a map that works: what a match can't do without is said, not guessed.
    #[test]
    fn a_combat_map_that_nobody_can_win_is_refused() {
        let why = |change: fn(&mut serde_json::Value)| combat_from_kits("mpl_own_unwinnable_test", "capture", change).err().map(|r| r.join(" ")).unwrap_or_default();
        assert!(why(|json| drop(json["places"].as_object_mut().unwrap().remove("capture"))).contains("nothing decides this match"));
        assert!(why(|json| {
            json["vars"]["streams"] = json!([]);
            json["places"].as_object_mut().unwrap().remove("breakables");
        })
        .contains("no table for shared variables"));
    }

    /// Guards the stock maps: a map file only changes one when the host names that very file, and the arena's example
    /// then says byte for byte what the recording does.
    #[test]
    fn a_stock_level_needs_the_hosts_word_and_then_reads_the_same() {
        let public = symbol("echo_arena");
        assert!(reasons(STOCK_ARENA, &[])[0].contains("mpl_arena_a"), "refused by name");
        assert!(!reasons(STOCK_ARENA, &[("mpl_arena_a".into(), [1; 32])]).is_empty(), "another file's sum");
        let file = parse(STOCK_ARENA.as_bytes(), &[("mpl_arena_a".into(), sum(STOCK_ARENA))]).unwrap_or_else(|r| panic!("{:?}", r.reasons));
        assert_eq!(file.ids_reply(LEVEL_ARENA, LEVEL_ARENA).as_deref(), msg::ids_reply(LEVEL_ARENA, LEVEL_ARENA, public));
        assert_eq!(file.baseline(public), msg::baseline(LEVEL_ARENA, public));
        let handles = file.handles().expect("its targets");
        assert_eq!((handles.match_graph, handles.disc_fx, handles.rules_panel), (0xa02d, 0xa01b, 0xa02e));
        assert_eq!(file.data(public), Some(LEVEL_ARENA));
        let kept = Kept::new(&file, b"", &[]).unwrap();
        assert_eq!([public, symbol("echo_arena_practice")].map(|mode| kept.leaves(mode)), [false, true]);
    }

    /// Bug: EchoCombat's starting score, point lock, PAUSE, POINT RATE and PAYLOAD SPEED did nothing in a private match on
    /// one of the game's combat levels once its scripts ran it.
    #[test]
    fn echocombats_rules_go_before_a_combat_levels_scripts() {
        let [public, private] = ["echo_combat", "echo_combat_private"].map(symbol);
        let kept = |level: u64, scripts: bool| {
            let program = json!({"program": 1, "name": "mine", "threads": 1, "vars": [], "values": [], "functions": [],
                "starts": [{"on": "start", "step": 0}], "steps": [{"id": "1", "do": "While", "next": []}]});
            let file = read_custom("mpl_combat_own_test", scripts.then_some(program), |json| {
                if scripts {
                    json["modes"] = json!([{"gametypes": ["echo_combat", "echo_combat_private"], "flow": "scripts"}]);
                } else {
                    put_kits(json, "capture");
                }
            });
            let mut file = file.unwrap_or_else(|reasons| panic!("{reasons:?}"));
            file.loaded.map.level = level;
            Kept::new(&file, b"", &[]).unwrap()
        };
        for level in LEVELS {
            let by_scripts = kept(level, true);
            assert!(by_scripts.yields_to_echocombat(private, true));
            assert!(!by_scripts.yields_to_echocombat(private, false), "a server without EchoCombat");
            assert!(!by_scripts.yields_to_echocombat(public, true));
            assert!(!kept(level, false).yields_to_echocombat(private, true), "EchoCombat's rules work on the file's own objects");
        }
        assert!(!kept(symbol("mpl_combat_own_test"), true).yields_to_echocombat(private, true), "a custom map");
    }

    /// Guards what a file with places and walls may ask for: its door reaches the match, and a part that nothing reads
    /// refuses the file.
    #[test]
    fn a_file_with_zones_and_a_door_is_served() {
        let door = include_str!("../../crates/echo-server-map/cases/good/door.server.json").replace(r#""events/1","#, "");
        let file = parse(door.as_bytes(), &[]).unwrap_or_else(|r| panic!("{:?}", r.reasons));
        assert_eq!(file.walls().map(|w| w.doors.len()), Some(1));
        let unread = door.replace(r#""places":{"#, r#""places":{"disc_spawns":[{"value":0,"at":[0,4,0]}],"#);
        let why = reasons(&unread, &[]);
        assert!(why.iter().any(|w| w.contains("doesn't read disc_spawns without a disc")), "{why:?}");
    }

    /// Guards the rest of a map against one script that asks for too much, and a match against going on without its rules.
    #[test]
    fn a_step_this_server_lacks_costs_only_its_script() {
        let mode = symbol("echo_arena");
        let script = |step: &str| {
            json!({"program": 1, "name": step, "threads": 1, "starts": [{"on": "start", "step": 0}],
                "vars": [{"name": "points", "hash": "00000000000000c1", "type": "int"}], "steps": [{"id": "1", "do": step, "next": []}]})
        };
        let counts = json!({"program": 1, "name": "counts", "threads": 1, "starts": [{"on": "start", "step": 0}],
            "values": [["ask", "ExternalScriptIntExpression", "output", {"variablename": {"s": "00000000000000c1"}}]],
            "steps": [{"id": "1", "do": "Branch", "in": {"condition": {"x": 0}}, "next": [1, 1]}, {"id": "2", "do": "R15NetReturnToLobbyNode", "next": []}]});
        let left = |flow: &str, first: &serde_json::Value, second: &serde_json::Value| {
            let file = read_custom("mpl_lacks", Some(first.clone()), |json| {
                json["modes"] = json!([{"gametypes": ["echo_arena"], "flow": flow}]);
                json["scripts"]["programs"].as_array_mut().unwrap().push(packed("other", second));
                json["scripts"]["run"].as_array_mut().unwrap().push(json!({"program": "other", "module": "00000000000000ab", "target": "new_object"}));
            });
            file.map(|f| f.scripts(mode).map_or(0, |s| s.rows.len())).map_err(|why| why[0].contains("NoSuchNode"))
        };
        let waits = json!({"program": 1, "name": "waits", "threads": 1, "starts": [{"on": "event", "event": "00000000000000e1", "step": 0}],
            "steps": [{"id": "1", "do": "R15NetReturnToLobbyNode", "next": []}]});
        let mut tells = script("NoSuchNode");
        tells["steps"][0]["do"] = json!("SendEventGlobalNode");
        tells["steps"][0]["in"] = json!({"name": {"s": "00000000000000e1"}});
        tells["steps"][0]["next"] = json!([1]);
        tells["steps"].as_array_mut().unwrap().push(json!({"id": "2", "do": "NoSuchNode", "next": []}));
        let (lacks, ends, plain) = (script("NoSuchNode"), script("R15NetReturnToLobbyNode"), script("End"));
        assert_eq!(left("scripts", &lacks, &ends), Ok(1), "a script beside the rules");
        assert_eq!(left("scripts", &lacks, &plain), Err(true), "nobody knows who was to end the match");
        assert_eq!(left("scripts", &lacks, &waits), Ok(1), "the rules wait for an event of somebody else");
        assert_eq!(left("scripts", &tells, &waits), Err(true), "the rules wait for its event");
        assert_eq!(left("scripts", &lacks, &counts), Err(true), "the rules read a variable of it");
        assert_eq!(left("scripts", &lacks, &lacks), Err(true), "nobody is left");
        assert_eq!(left("arena", &lacks, &counts), Ok(1), "the server's own rules run the match");
    }

    /// Guards the host's log: it says which map's matches have no end of their own, and only of those.
    #[test]
    fn a_match_no_script_ends_is_told() {
        let told = |gametype: &str, flow: &str, step: serde_json::Value| {
            let program = json!({"program": 1, "name": "own", "threads": 1, "starts": [{"on": "start", "step": 0}],
                "values": [["ask", "ExternalScriptSymbolExpression", "output", {"variablename": {"s": "00000000000000c1"}}]], "steps": [step]});
            let text = custom_text("mpl_endless", Some(program), |json| json["modes"] = json!([{"gametypes": [gametype], "flow": flow}]));
            let mut loaded = echo_server_map::load(text.as_bytes(), &Host { have: &HAVE, stock: &STOCK_PARTS, allowed: &[] }).unwrap_or_else(|p| panic!("{p:?}"));
            programs::load::<Session>(&mut loaded, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
            loaded.warnings.iter().any(|w| w.text == "no script of the map ends a match, so this server ends it after 60 minutes")
        };
        let step = |name: &str| json!({"id": "1", "do": name, "next": []});
        let send = |event: serde_json::Value| json!({"id": "1", "do": "R15NetSendEventNode", "in": {"name": event, "peer": {"s": "0000000000000000"}, "teamid": {"i": -1}}, "next": []});
        assert!(told("echo_arena", "scripts", step("End")));
        assert!(told("echo_arena", "scripts", send(json!({"s": "00000000000000e1"}))));
        assert!(!told("echo_arena", "scripts", step("R15NetReturnToLobbyNode")));
        assert!(!told("echo_arena", "scripts", send(json!({"s": format!("{:016x}", msg::EV_RETURN_TO_LOBBY)}))));
        assert!(!told("echo_arena", "scripts", send(json!({"x": 0}))), "nobody knows which event it sends");
        assert!(!told("echo_arena", "arena", step("End")), "the server's rules end it");
        assert!(!told("social_2.0", "scripts", step("End")), "a lobby needs no end");
    }

    /// Guards makers who took the game's script out that brings a player home: its loss shows only at the end of a match.
    #[test]
    fn a_match_whose_players_do_not_go_home_is_told() {
        let event = format!("{:016x}", msg::EV_RETURN_TO_LOBBY);
        let calls = json!({"program": 1, "name": "calls", "threads": 1, "starts": [{"on": "start", "step": 0}],
            "steps": [{"id": "1", "do": "R15NetSendEventNode", "in": {"name": {"s": event}}, "next": []}]});
        let told = |step: &str| {
            let other = json!({"program": 1, "name": "other", "threads": 1, "starts": [{"on": "event", "event": event, "step": 0}], "steps": [{"id": "1", "do": step, "next": []}]});
            let text = custom_text("mpl_stay", Some(calls.clone()), |json| {
                json["modes"] = json!([{"gametypes": ["echo_arena"], "flow": "scripts"}]);
                json["scripts"]["programs"].as_array_mut().unwrap().push(packed("other", &other));
                json["scripts"]["run"].as_array_mut().unwrap().push(json!({"program": "other", "module": "00000000000000ab", "target": "new_object"}));
            });
            let mut loaded = echo_server_map::load(text.as_bytes(), &Host { have: &HAVE, stock: &STOCK_PARTS, allowed: &[] }).unwrap_or_else(|p| panic!("{p:?}"));
            programs::load::<Session>(&mut loaded, &Limits::default()).unwrap_or_else(|p| panic!("{p:?}"));
            loaded.warnings.iter().any(|w| w.text.contains("none follows that in their games"))
        };
        assert!(told("End"));
        assert!(!told("R15NetReturnToLobbyNode"));
    }

    #[test]
    fn bad_files_are_refused_one_by_one() {
        for (text, code) in [("{", "not_json"), ("[]", "not_this_format"), (r#"{"format":"echo-server-map","version":9}"#, "newer_version")] {
            let told = reasons(text, &[]);
            assert!(told.first().is_some_and(|t| t.contains(code)), "{text}: {told:?}");
        }
        assert_eq!(one_line("x\nERROR a false line\u{1b}[2J"), "x ERROR a false line [2J");
        assert_eq!(one_line(&"\u{e9}".repeat(5000)).chars().count(), 403);
        assert!(parse_stock_map("mpl_arena_a").is_err());
        assert!(parse_stock_map("mpl_arena_a=\u{e9}").is_err());
        assert_eq!(parse_stock_map(&format!("mpl_arena_a={}", "0f".repeat(32))), Ok(("mpl_arena_a".into(), [0x0f; 32])));
    }
}

#[cfg(test)]
mod match_of_stock_maps {
    use echo_server_map::{Against, When};
    use sha2::Digest;

    use super::*;

    /// The values of the state variable a condition holds for, among `states`, and its other tests.
    fn told(when: &Option<When>, state: u64, states: &[u64]) -> String {
        let Some(when) = when else { return "nothing".into() };
        let holds = |s: &&u64| {
            when.iter().filter(|t| t.key == state).all(|t| match &t.against {
                Against::Is(of) => of.contains(s),
                Against::IsNot(of) => !of.contains(s),
                Against::Unlike(_) => true,
            })
        };
        let others: Vec<_> = when.iter().filter(|t| t.key != state).map(|t| format!("{t:x?}")).collect();
        format!("{:x?} {others:?}", states.iter().filter(holds).collect::<Vec<_>>())
    }

    /// The exporter's section `match` says of the game's own maps what `older_files` knows of them.
    /// Set `ECHO_SERVER_MAPS` to a folder with their files.
    #[test]
    #[ignore = "needs the server files of the game's own maps"]
    fn the_section_says_what_was_known() {
        let folder = std::env::var("ECHO_SERVER_MAPS").expect("ECHO_SERVER_MAPS");
        let stock: Vec<&str> = crate::engine::filter::MAPS.iter().map(|(name, _)| *name).chain(STOCK_PARTS).collect();
        let mut differ = Vec::new();
        for file in std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().path()).filter(|f| f.to_string_lossy().ends_with(".server.json")) {
            let bytes = std::fs::read(&file).unwrap();
            let name = file.file_name().unwrap().to_string_lossy().trim_end_matches(".server.json").to_owned();
            let sum: [u8; 32] = sha2::Sha256::digest(&bytes).into();
            let map = echo_server_map::load(&bytes, &Host { have: &HAVE, stock: &stock, allowed: &[(&name, sum)] }).expect("readable").map;
            let arena_rules = map.scripts.programs.iter().any(|p| p.from.map(|f| f.script) == Some(msg::MOD_MATCH));
            for gametype in map.modes.iter().flat_map(|m| &m.gametypes) {
                let old = crate::engine::older_files::facts(&map, Kind::of(symbol(gametype)), arena_rules);
                let new = map.matches.iter().find(|m| m.is_for(gametype)).cloned().unwrap_or_default();
                let mut whens: Vec<(&str, Option<When>, Option<When>)> = vec![
                    ("waits", old.waits, new.waits),
                    ("plays", old.plays, new.plays),
                    ("over", old.over, new.over),
                    ("own_goals", old.own_goals, new.own_goals),
                    ("rules_screen", old.rules_screen, new.rules_screen),
                ];
                let lock = |m: &[echo_server_map::Lock]| m.first().map(|l| (l.when.clone(), l.loose_after.clone())).unzip();
                let ((old_lock, old_loose), (new_lock, new_loose)) = (lock(&old.locks), lock(&new.locks));
                whens.push(("lock", old_lock, new_lock));
                whens.push(("loose after", old_loose.flatten(), new_loose.flatten()));
                let mut states = vec![0];
                for test in whens.iter().flat_map(|(_, a, b)| [a, b]).flatten().flatten().filter(|t| t.key == msg::VAR_GAME_STATE) {
                    if let Against::Is(of) | Against::IsNot(of) = &test.against {
                        states.extend(of);
                    }
                }
                states.sort_unstable();
                states.dedup();
                let mut row = |what: &str, a: String, b: String| {
                    if a != b {
                        differ.push(format!("{name} {gametype} {what}\n    known {a}\n    file  {b}"));
                    }
                };
                for (what, a, b) in &whens {
                    row(what, told(a, msg::VAR_GAME_STATE, &states), told(b, msg::VAR_GAME_STATE, &states));
                }
                row("variables", format!("{:x?}", (old.state, old.clock, old.score, old.rounds, old.rounds_played)), format!("{:x?}", (new.state, new.clock, new.score, new.rounds, new.rounds_played)));
                row("events", format!("{:x?}", (old.goal_for, old.won_by, old.over_event, old.restart_event)), format!("{:x?}", (new.goal_for, new.won_by, new.over_event, new.restart_event)));
            }
        }
        assert!(differ.is_empty(), "{}", differ.join("\n"));
    }
}
