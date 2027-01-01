//! The balance settings block (`SR15NetBalanceSettingsMassUpdate`) and the
//! host's changes to it.
//!
//! The block carries the game's balance files as JSON (weapons, tac mods,
//! ordnance, damage table, movement, arena rules ...); clients play with the
//! server's values. Body: u32 uncompressed size, then a zstd frame holding a
//! u64 document count N, N-1 u32 end offsets, N NUL-terminated documents: N-1
//! JSON documents and an index of their ids (16 upper-case hex digits each,
//! CSymbol64 of the balance file's name). `tools/balance_block.py` does the same
//! in Python.
//!
//! With EchoCombat on (the default; `--no-veilnet` turns it off) the
//! `mp_weapon_settings` sent is EchoCombat's, as EchoVRCE's combat servers send
//! it (`data/mp_weapon_settings_echocombat.json`, from a Gauss match on
//! 2026-11-16: the mod's gear tuning and extra keys). Its `medigun.enabled` is
//! always `echocombat.ini`'s `[server] medigun`, whatever else says.
//!
//! `--balance <file>` (the launcher's Settings page) gives changes as
//! `{"<file name or 16-hex-digit id>": {partial JSON}}`; each is merged into
//! that document in every captured block that has it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use tracing::{info, warn};

/// The host's changes and this server's own arena values, as last loaded:
/// `rules-reload` reads the file again while matches run.
#[derive(Default)]
struct Loaded {
    changes: Map<String, Value>,
    server_arena: Map<String, Value>,
}
static LOADED: RwLock<Option<Arc<Loaded>>> = RwLock::new(None);
static PATH: RwLock<Option<std::path::PathBuf>> = RwLock::new(None);
static BASE: OnceLock<Base> = OnceLock::new();
/// Moves on each load: everything worked out from the rules (the balance
/// blocks sent, the public match values, a private match's start) is
/// worked out again.
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn loaded() -> Arc<Loaded> {
    LOADED.read().expect("rules").clone().unwrap_or_default()
}

/// Which load of the host's rules is in force.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// `mp_arena_rules` values only this server has (the launcher's Settings page
/// shows them with the game's): kept out of what clients get.
pub const SERVER_ARENA_KEYS: [&str; 15] = [
    // This server's scoring rules (see `ArenaPublic::scoring`).
    "close_goal_points_public",
    "close_goal_points_private",
    "close_goal_distance",
    "two_point_goals_public",
    "two_point_goals_private",
    "goalie_ping_advantage_public",
    "goalie_ping_advantage_private",
    "team_only_voice_public",
    "team_only_voice_private",
    // RULES screen rows the game has no private setting for.
    "overtime_private",
    "goal_stops_time_private",
    "carry_points_over_private",
    "standard_chassis_private",
    "disc_curve_private",
    "disc_spawn_private",
];

/// One of `SERVER_ARENA_KEYS` as the host set it.
pub fn server_arena_flag(key: &str) -> Option<bool> {
    loaded().server_arena.get(key)?.as_bool()
}

/// Every one of `SERVER_ARENA_KEYS` the host set, as one object.
pub fn server_arena() -> Value {
    Value::Object(loaded().server_arena.clone())
}

pub(crate) const ECHOCOMBAT_WEAPONS: &str = include_str!("data/mp_weapon_settings_echocombat.json");
/// The gear list a native H server with EchoCombat sends (its social lobby, 2026-11-16):
/// the stock gear plus PROTOSTAR, QUARK, BLAZAR, STARBURST, UMBRAL VEIL, OVERCHARGE, ...
const ECHOCOMBAT_EQUIPMENT: &str = include_str!("data/mp_equipment_echocombat.json");
/// Today's stock `mp_weapon_settings` (a native server without EchoCombat,
/// Fission, 2026-11-21), for games without EchoCombat. EchoCombat's changes
/// UMBRAL VEIL (90 s, 0.85 opacity; stock 240 s, 0), QUARK's limbs and DOT
/// FIELD (no remote trigger, sticks to walls, 11 s, 2.5 m; stock waits for its
/// thrower's trigger, 8 s, 3.5 m), which a stock game's scripts don't handle.
/// The gear list is the same in both (`mp_equipment`).
const STOCK_WEAPONS: &str = include_str!("data/mp_weapon_settings_stock.json");

/// Gear only EchoCombat games can use: kept out of the loadout terminal of
/// games without it (`gear_table` list, item `name`).
pub const ECHOCOMBAT_ONLY_GEAR: [(&str, &str); 4] = [("tacmods", "smoke"), ("tacmods", "buff"), ("tacmods", "point"), ("ordnances", "drone")];

/// The gear list for games without EchoCombat: EchoCombat's without
/// UMBRAL VEIL, OVERCHARGE, CIRCUIT BREAKER (was NEUTRON) and DRONE.
fn stock_equipment() -> String {
    let mut doc: Value = serde_json::from_str(ECHOCOMBAT_EQUIPMENT).expect("mp_equipment_echocombat.json");
    for (list, name) in ECHOCOMBAT_ONLY_GEAR {
        if let Some(Value::Array(items)) = doc.pointer_mut(&format!("/gear_table/{list}")) {
            items.retain(|i| i.get("name").and_then(Value::as_str) != Some(name));
        }
    }
    serde_json::to_string(&doc).expect("json")
}

/// Whether the players' games have this gear, in `list` of `gear_table`: messages name it by the symbol of its `name`.
pub fn has_gear(list: &str, item: u64) -> bool {
    static GEAR: OnceLock<Vec<(String, u64)>> = OnceLock::new();
    let gear = GEAR.get_or_init(|| {
        let echocombat = BASE.get().copied().unwrap_or_default().echocombat;
        let doc: Value = serde_json::from_str(ECHOCOMBAT_EQUIPMENT).expect("mp_equipment_echocombat.json");
        let lists = doc.pointer("/gear_table").and_then(Value::as_object).into_iter().flatten();
        lists
            .flat_map(|(list, items)| items.as_array().into_iter().flatten().filter_map(move |i| Some((list, i.get("name")?.as_str()?))))
            .filter(|(list, name)| echocombat || !ECHOCOMBAT_ONLY_GEAR.contains(&(list.as_str(), name)))
            .map(|(list, name)| (list.clone(), crate::sns::symbol(name)))
            .collect()
    });
    gear.iter().any(|(l, i)| l == list && *i == item)
}

/// Which weapon settings the blocks start from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Base {
    pub echocombat: bool,
    pub medigun: bool,
    /// Today's stock gear tables (`STOCK_WEAPONS`), when not EchoCombat's.
    pub stock: bool,
}

/// Call once at startup, before any session (tests use the stock base).
pub fn set_base(base: Base) {
    let _ = BASE.set(base);
}

/// Loads the host's changes at startup.
pub fn load(path: &std::path::Path) -> Result<()> {
    *PATH.write().expect("rules") = Some(path.to_path_buf());
    let n = read(path)?;
    info!(file = %path.display(), values = n, "balance changes loaded");
    Ok(())
}

/// Reads the host's changes again (`rules-reload`): matches running take
/// them at once, as far as they can (see `Session::rules_changed`). With no
/// file given at start, `path` is where to read them from from now on; a
/// file that's gone means no changes.
pub fn reload(path: Option<&std::path::Path>) -> Result<usize> {
    if let Some(p) = path {
        *PATH.write().expect("rules") = Some(p.to_path_buf());
    }
    let Some(path) = PATH.read().expect("rules").clone() else { bail!("no rules file: start with --balance, or name one") };
    if !path.exists() {
        *LOADED.write().expect("rules") = Some(Arc::new(Loaded::default()));
        GENERATION.fetch_add(1, Ordering::AcqRel);
        return Ok(0);
    }
    read(&path)
}

fn read(path: &std::path::Path) -> Result<usize> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let Value::Object(mut changes) = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))? else {
        bail!("{} is not a JSON object", path.display());
    };
    let mut server = Map::new();
    if let Some(Value::Object(rules)) = changes.get_mut("mp_arena_rules") {
        for k in SERVER_ARENA_KEYS {
            if let Some(v) = rules.remove(k) {
                server.insert(k.to_string(), v);
            }
        }
    }
    let n = count_leaves(&Value::Object(changes.clone())) + server.len();
    *LOADED.write().expect("rules") = Some(Arc::new(Loaded { changes, server_arena: server }));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    Ok(n)
}


fn count_leaves(v: &Value) -> usize {
    match v {
        Value::Object(m) => m.values().map(count_leaves).sum(),
        _ => 1,
    }
}

/// The balance file with a combat map's timers and scores.
pub fn map_settings_name(level: u64) -> Option<&'static str> {
    use super::combat::{LEVEL_COMBUSTION, LEVEL_DYSON, LEVEL_FISSION, LEVEL_GAUSS};
    match level {
        LEVEL_DYSON => Some("mpl_combat_dyson_map_settings"),
        LEVEL_COMBUSTION => Some("mpl_combat_combustion_map_settings"),
        LEVEL_FISSION => Some("mpl_combat_fission_map_settings"),
        LEVEL_GAUSS => Some("mpl_combat_gauss_map_settings"),
        _ => None,
    }
}

pub fn doc_id(key: &str) -> u64 {
    if key.len() == 16
        && let Ok(id) = u64::from_str_radix(key, 16)
    {
        return id;
    }
    crate::sns::symbol(key)
}

pub fn decode(body: &[u8]) -> Result<Vec<(u64, Vec<u8>)>> {
    ensure!(body.len() > 4, "short balance block");
    let size = u32::from_le_bytes(body[..4].try_into().expect("4")) as usize;
    let raw = zstd::bulk::decompress(&body[4..], size).context("balance block: zstd")?;
    ensure!(raw.len() >= 8, "balance block: no header");
    let n = u64::from_le_bytes(raw[..8].try_into().expect("8")) as usize;
    ensure!((1..=64).contains(&n), "balance block: {n} documents");
    let base = 8 + 4 * (n - 1);
    ensure!(raw.len() >= base, "balance block: short offsets");
    let mut bounds = vec![0usize];
    for i in 0..n - 1 {
        bounds.push(u32::from_le_bytes(raw[8 + 4 * i..12 + 4 * i].try_into().expect("4")) as usize);
    }
    bounds.push(raw.len() - base);
    let doc = |i: usize| -> Result<&[u8]> {
        let d = raw.get(base + bounds[i]..base + bounds[i + 1]).context("balance block: bad offset")?;
        Ok(d.strip_suffix(&[0]).unwrap_or(d))
    };
    let index = std::str::from_utf8(doc(n - 1)?).context("balance block: index")?;
    ensure!(index.len() == 16 * (n - 1), "balance block: index has {} ids for {} documents", index.len() / 16, n - 1);
    (0..n - 1)
        .map(|i| Ok((u64::from_str_radix(&index[16 * i..16 * i + 16], 16)?, doc(i)?.to_vec())))
        .collect()
}

pub fn encode(docs: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let index: String = docs.iter().map(|(id, _)| format!("{id:016X}")).collect();
    let mut parts: Vec<Vec<u8>> = docs.iter().map(|(_, d)| [d.as_slice(), &[0]].concat()).collect();
    parts.push([index.as_bytes(), &[0]].concat());
    let mut raw = (parts.len() as u64).to_le_bytes().to_vec();
    let mut end = 0u32;
    for p in &parts[..parts.len() - 1] {
        end += p.len() as u32;
        raw.extend_from_slice(&end.to_le_bytes());
    }
    for p in &parts {
        raw.extend_from_slice(p);
    }
    let mut out = (raw.len() as u32).to_le_bytes().to_vec();
    out.extend(zstd::bulk::compress(&raw, 19).expect("zstd compress"));
    out
}

/// Sets every value `from` gives in `into`; only keys `into` already has,
/// so a stale or misspelt setting cannot add something the game never had.
fn merge(into: &mut Value, from: &Value, path: &str, skipped: &mut Vec<String>) {
    let (Value::Object(dst), Value::Object(src)) = (into, from) else { return };
    for (k, v) in src {
        let here = format!("{path}.{k}");
        match dst.get_mut(k) {
            Some(d @ Value::Object(_)) if v.is_object() => merge(d, v, &here, skipped),
            Some(d) if !d.is_object() && !v.is_object() => *d = v.clone(),
            _ => skipped.push(here),
        }
    }
}

/// A public arena match's values with its own changes (`game-balance`'s
/// `mp_arena_rules`, this server's own keys among them) on top of the
/// host's (or its map's, `blocks`); None when it changes none of them.
pub fn arena_for_match(changes: &Map<String, Value>, blocks: &super::msg::Blocks) -> Option<ArenaPublic> {
    let own = changes.get("mp_arena_rules")?.as_object()?;
    let block = blocks.balance.iter().find(|(l, _)| *l == super::msg::LEVEL_ARENA).map(|(_, b)| b)?;
    let mut rules = document(block, "mp_arena_rules")?;
    let mut server = server_arena();
    let (theirs, ours): (Map<String, Value>, Map<String, Value>) = own.iter().map(|(k, v)| (k.clone(), v.clone())).partition(|(k, _)| !SERVER_ARENA_KEYS.contains(&k.as_str()));
    merge(&mut rules, &Value::Object(theirs), "mp_arena_rules", &mut Vec::new());
    if let Value::Object(m) = &mut server {
        m.extend(ours);
    }
    Some(ArenaPublic::planned(&rules, &server, blocks.arena_public.plan))
}

/// `body` (a block as clients get it) with one match's own changes on top
/// (`game-balance`): only a merge, nothing swapped or forced.
pub fn overlay(body: &[u8], changes: &Map<String, Value>) -> Result<Vec<u8>> {
    if changes.is_empty() {
        return Ok(body.to_vec());
    }
    let mut docs = decode(body)?;
    for (key, partial) in changes {
        let id = doc_id(key);
        let Some((_, bytes)) = docs.iter_mut().find(|(d, _)| *d == id) else { continue };
        let mut doc: Value = serde_json::from_slice(bytes).with_context(|| format!("balance document {key}"))?;
        let mut skipped = Vec::new();
        merge(&mut doc, partial, key, &mut skipped);
        // This server's own scoring keys: the match reads them, not the game.
        skipped.retain(|k| !SERVER_ARENA_KEYS.iter().any(|s| *k == format!("mp_arena_rules.{s}")));
        if !skipped.is_empty() {
            warn!(settings = ?skipped, "match balance settings the game does not have; ignored");
        }
        *bytes = serde_json::to_vec(&doc)?;
    }
    Ok(encode(&docs))
}

/// `body` with `changes` merged in (documents without changes keep their bytes).
pub fn apply_to(body: &[u8], changes: &Map<String, Value>) -> Result<Vec<u8>> {
    build(body, Base::default(), None, changes)
}

/// A map's changes to `mp_weapon_settings`, as its file has them.
pub type Changes<'a> = Option<&'a Map<String, Value>>;

/// `body` on `base`, with the map's weapons and then the host's `changes` merged in; untouched documents keep their
/// bytes.
pub fn build(body: &[u8], base: Base, map_weapons: Changes, changes: &Map<String, Value>) -> Result<Vec<u8>> {
    let mut docs = decode(body)?;
    // Native's blocks list their ids sorted (as signed numbers). Our Dyson,
    // Combustion and Fission blocks had the map's own document (capture
    // point and round timers) out of place, where a sorted lookup misses it.
    let mut changed = !docs.is_sorted_by_key(|(id, _)| *id as i64);
    docs.sort_by_key(|(id, _)| *id as i64);
    let weapons = doc_id("mp_weapon_settings");
    let swap = if base.echocombat {
        Some(ECHOCOMBAT_WEAPONS)
    } else if base.stock {
        Some(STOCK_WEAPONS)
    } else {
        None
    };
    if let Some(weapons_doc) = swap {
        // Games without EchoCombat: its gear left out of the loadout terminal.
        let equipment = if base.echocombat { ECHOCOMBAT_EQUIPMENT.trim_end().to_owned() } else { stock_equipment() };
        for (id, doc) in [(weapons, weapons_doc.trim_end()), (doc_id("mp_equipment"), equipment.as_str())] {
            if let Some((_, bytes)) = docs.iter_mut().find(|(d, _)| *d == id) {
                *bytes = doc.as_bytes().to_vec();
                changed = true;
            }
        }
    }
    if let Some(own) = map_weapons
        && let Some((_, bytes)) = docs.iter_mut().find(|(d, _)| *d == weapons)
    {
        let mut doc: Value = serde_json::from_slice(bytes).context("mp_weapon_settings")?;
        super::map_balance::lay_weapons(&mut doc, own);
        *bytes = serde_json::to_vec(&doc)?;
        changed = true;
    }
    for (key, partial) in changes {
        let id = doc_id(key);
        let Some((_, bytes)) = docs.iter_mut().find(|(d, _)| *d == id) else { continue };
        let mut doc: Value = serde_json::from_slice(bytes).with_context(|| format!("balance document {key}"))?;
        let mut skipped = Vec::new();
        merge(&mut doc, partial, key, &mut skipped);
        if !skipped.is_empty() {
            warn!(settings = ?skipped, "balance settings the game does not have; ignored");
        }
        *bytes = serde_json::to_vec(&doc)?;
        changed = true;
    }
    // MEDIGUN only ever comes from echocombat.ini.
    if let Some((_, bytes)) = docs.iter_mut().find(|(d, _)| *d == weapons) {
        let mut doc: Value = serde_json::from_slice(bytes).context("mp_weapon_settings")?;
        let mut forced = false;
        for at in ["/medigun/enabled", "/ability_properties/medigun/enabled"] {
            if let Some(on) = doc.pointer_mut(at)
                && *on != Value::Bool(base.medigun)
            {
                *on = Value::Bool(base.medigun);
                forced = true;
            }
        }
        if forced {
            *bytes = serde_json::to_vec(&doc)?;
            changed = true;
        }
    }
    Ok(if changed { encode(&docs) } else { body.to_vec() })
}

/// A captured block as clients get it: on this server's base, with the host's changes.
pub fn apply(body: Vec<u8>, map_weapons: Changes) -> Vec<u8> {
    let base = BASE.get().copied().unwrap_or_default();
    let l = loaded();
    let changes = &l.changes;
    if !base.echocombat && !base.stock && map_weapons.is_none() && changes.is_empty() && decode(&body).is_ok_and(|d| d.is_sorted_by_key(|(id, _)| *id as i64)) {
        return body;
    }
    match build(&body, base, map_weapons, changes) {
        Ok(b) => b,
        Err(e) => {
            warn!(error = %e, "balance changes not applied; sending the stock settings");
            body
        }
    }
}

/// A captured block for a game without EchoCombat: the stock gear tables,
/// with the host's changes. A stock game given EchoCombat's tables (its own
/// tac mods retuned, gear it has no scripts for) broke its tac mod for good.
pub fn apply_stock(body: Vec<u8>, map_weapons: Changes) -> Vec<u8> {
    let l = loaded();
    let changes = &l.changes;
    match build(&body, Base { stock: true, ..Base::default() }, map_weapons, changes) {
        Ok(b) => b,
        Err(e) => {
            warn!(error = %e, "balance changes not applied; sending the stock settings");
            body
        }
    }
}

/// Whether the blocks clients get are EchoCombat's (`set_base`).
pub fn echocombat_base() -> bool {
    BASE.get().is_some_and(|b| b.echocombat)
}

/// MEDIGUN allowed (with EchoCombat).
pub fn medigun_base() -> bool {
    BASE.get().is_some_and(|b| b.echocombat && b.medigun)
}

/// One JSON document of a block, by file name.
pub fn document(body: &[u8], name: &str) -> Option<Value> {
    let id = doc_id(name);
    let docs = decode(body).ok()?;
    let (_, d) = docs.into_iter().find(|(i, _)| *i == id)?;
    serde_json::from_slice(&d).ok()
}

/// The public arena values this server's match flow follows, from the
/// `mp_arena_rules` it sends (so the host's changes apply to both).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArenaPublic {
    pub round_secs: f32,
    pub pre_match_secs: f32,
    pub launch_secs: f32,
    pub mercy_margin: u32,
    pub self_goals: bool,
    /// Sudden death (overtime) when time runs out tied (`enable_sudden_death`).
    pub sudden_death: bool,
    /// Each overtime round's clock (`sudden_death_round_time`, 120 s).
    pub sd_round_secs: f32,
    /// From regulation's end to the first overtime round (`sudden_death_regulation_over_time`, 0 s).
    pub sd_regulation_over_secs: f32,
    /// From a scoreless overtime round's end to the next (`sudden_death_round_over_time`, 5 s).
    pub sd_round_over_secs: f32,
    /// Goalie ping advantage in public matches (this server's
    /// `goalie_ping_advantage_public`, off unless the host turns it on).
    pub goalie_advantage: bool,
    /// Its window (`goalie_ping_window`, 150 ms), for public and private matches.
    pub goalie_window_ms: f32,
    /// Team-only voice in public matches (`team_only_voice_public`, off
    /// unless the host turns it on).
    pub team_voice: bool,
    /// Points a goal is worth from each scoring zone (`zone_0/1/2_point_value`:
    /// stock 2, 3, 3). See `stats::zone_of` for where the zones are.
    pub zone_points: [u32; 3],
    pub handicap: Handicap,
    pub plan: Plan,
    /// This server's scoring rules, for public and private matches.
    pub scoring_public: Scoring,
    pub scoring_private: Scoring,
}

/// How far from its centre place (metres) the disc starts for the team that was scored on
/// (`handicapping_disc_respawn_left/up/towards_offset`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handicap {
    pub left: f32,
    pub up: f32,
    pub towards: f32,
}

impl Default for Handicap {
    fn default() -> Self {
        Self { left: 0.0, up: 4.536, towards: 27.5 }
    }
}

impl Handicap {
    fn from_rules(rules: &Value) -> Self {
        let d = Self::default();
        let metres = |side: &str, usual: f32| {
            let value = rules.pointer(&format!("/handicapping/handicapping_disc_respawn_{side}_offset")).and_then(Value::as_f64);
            value.map_or(usual, |m| m.clamp(-250.0, 250.0) as f32)
        };
        Self { left: metres("left", d.left), up: metres("up", d.up), towards: metres("towards", d.towards) }
    }

    /// The disc's place (mm) from its `centre`, as the game's own script works it out: always along the level's axes.
    pub fn place(&self, centre: (i32, i32, i32), blue_scored: bool) -> (i32, i32, i32) {
        let side = if blue_scored { 1.0 } else { -1.0 };
        let mm = |metres: f32| (metres * 1000.0).round() as i32;
        (centre.0.saturating_sub(mm(self.left * side)), centre.1.saturating_add(mm(self.up)), centre.2.saturating_add(mm(self.towards * side)))
    }
}

/// What this server goes by at values of its own, unless a map's file has others.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Rounds in a public match (`round_count`).
    pub round_count: u32,
    /// Whether it ends as soon as one team has won most of them (`rounds_played`).
    pub best_of: bool,
    /// In the team rooms before each later round of a public match (`team_room_wait_time`).
    pub team_room_secs: f32,
    /// After a goal in a public match (`point_score_celebration_time`). None: `launch_secs`.
    pub goal_secs: Option<f32>,
    /// After that, in every match (`point_score_replay_time`).
    pub replay_secs: f32,
    /// `sudden_death_regulation_over_time` and `sudden_death_round_over_time`.
    pub sd_regulation_over_secs: f32,
    pub sd_round_over_secs: f32,
    /// From a round's end to the next one, or from the match's end to the celebration (`round_over_time`).
    pub round_over_secs: f32,
    /// From a private match's round to its next one (`round_over_time` too, but this server waits less).
    pub private_round_over_secs: f32,
    /// The celebration's three parts (`post_round_over_time`, `celebration_time`, `celebration_personal_stats_time`).
    pub post_round_over_secs: f32,
    pub celebration_secs: f32,
    pub personal_stats_secs: f32,
    /// The least a goal gives (`zone_N_point_value`).
    pub least_points: u32,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            round_count: 1,
            best_of: true,
            team_room_secs: 0.0,
            goal_secs: None,
            replay_secs: 0.0,
            sd_regulation_over_secs: 0.0,
            sd_round_over_secs: 5.0,
            round_over_secs: 15.0,
            private_round_over_secs: 15.0,
            post_round_over_secs: 3.0,
            celebration_secs: 10.0,
            personal_stats_secs: 15.0,
            least_points: 1,
        }
    }
}

impl Plan {
    /// `map`: the map's `mp_arena_rules`, `game`: the game's own, `rules`: the map's with the host's changes. A value the map
    /// left as the game has it stays this server's.
    fn of_map(rules: &Value, map: &Value, game: &Value) -> Self {
        let d = Self::default();
        let own = |key: &str| {
            let path = format!("/round_rules/{key}");
            if map.pointer(&path) == game.pointer(&path) { None } else { rules.pointer(&path) }
        };
        let secs = |key: &str, usual: f32, least: f32| own(key).and_then(Value::as_f64).map_or(usual, |x| (x as f32).max(least));
        let whole = |key: &str| own(key).and_then(Value::as_u64);
        let own_goal = own("point_score_celebration_time").or(own("wait_for_launch_time")).is_some();
        let goal_secs = || rules.pointer("/round_rules/point_score_celebration_time").and_then(Value::as_f64);
        let round_over = secs("round_over_time", 0.0, 1.0);
        Self {
            round_count: whole("round_count").map_or(d.round_count, |n| n.clamp(1, 99) as u32),
            best_of: whole("rounds_played").map_or(d.best_of, |n| n != 0),
            team_room_secs: secs("team_room_wait_time", d.team_room_secs, 0.0),
            goal_secs: own_goal.then(goal_secs).flatten().map(|x| (x as f32).max(1.0)),
            replay_secs: secs("point_score_replay_time", d.replay_secs, 0.0),
            sd_regulation_over_secs: secs("sudden_death_regulation_over_time", d.sd_regulation_over_secs, 0.0),
            sd_round_over_secs: secs("sudden_death_round_over_time", d.sd_round_over_secs, 0.0),
            round_over_secs: if round_over > 0.0 { round_over } else { d.round_over_secs },
            private_round_over_secs: if round_over > 0.0 { round_over } else { d.private_round_over_secs },
            post_round_over_secs: secs("post_round_over_time", d.post_round_over_secs, 0.0),
            celebration_secs: secs("celebration_time", d.celebration_secs, 1.0),
            personal_stats_secs: secs("celebration_personal_stats_time", d.personal_stats_secs, 1.0),
            least_points: 0,
        }
    }
}

/// What a goal is worth by how far out it was thrown from, and which goals
/// count at all. Host rules this server adds (`SERVER_ARENA_KEYS`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scoring {
    /// `zone_0/1/2_point_value`.
    pub zone_points: [u32; 3],
    /// Goals thrown from within `close_m` of the goal (slam dunks too) are
    /// worth this (`close_goal_points_public/private`); 0: no close zone,
    /// they are zone 0 goals as in the stock game.
    pub close_points: u32,
    /// `close_goal_distance` (metres, stock 2).
    pub close_m: f32,
    /// `two_point_goals_public/private`: off, a zone 0 goal (outside the
    /// close zone) doesn't count and the disc goes on through, as an own
    /// goal does with self goaling off.
    pub two_pointers: bool,
}

impl Default for Scoring {
    fn default() -> Self {
        Self { zone_points: [2, 3, 3], close_points: 0, close_m: 2.0, two_pointers: true }
    }
}

impl Scoring {
    /// Points for a goal thrown from `distance_m` out, in the goal's scoring
    /// `zone`, or `None` if it doesn't count. The host's close zone comes
    /// before the goal's own zones.
    pub fn points(&self, distance_m: f32, zone: usize) -> Option<u32> {
        if self.close_points > 0 && distance_m < self.close_m {
            return Some(self.close_points);
        }
        if zone == 0 && !self.two_pointers {
            return None;
        }
        Some(self.zone_points[zone])
    }
}

impl Default for ArenaPublic {
    fn default() -> Self {
        Self { round_secs: 300.0, pre_match_secs: 45.0, launch_secs: 15.0, mercy_margin: 12, self_goals: false, sudden_death: true, sd_round_secs: 120.0, sd_regulation_over_secs: 0.0, sd_round_over_secs: 5.0, goalie_advantage: false, goalie_window_ms: 150.0, team_voice: false, zone_points: [2, 3, 3], handicap: Handicap::default(), plan: Plan::default(), scoring_public: Scoring::default(), scoring_private: Scoring::default() }
    }
}

impl ArenaPublic {
    pub fn from_rules(r: &Value) -> Self {
        Self::from_rules_with(r, &server_arena())
    }

    /// As `from_rules`, for a map with rules of its own (see `Plan::of_map`).
    pub fn of_map(rules: &Value, map: &Value, game: &Value) -> Self {
        Self::planned(rules, &server_arena(), Plan::of_map(rules, map, game))
    }

    /// As `from_rules`, with this server's own arena values `server`.
    pub fn from_rules_with(r: &Value, server: &Value) -> Self {
        Self::planned(r, server, Plan::default())
    }

    fn planned(r: &Value, server: &Value, plan: Plan) -> Self {
        let d = Self::default();
        let f = |v: &Value, k: &str, def: f32, lo: f32| v.get(k).and_then(Value::as_f64).map_or(def, |x| (x as f32).max(lo));
        let rr = r.get("round_rules").cloned().unwrap_or_default();
        Self {
            round_secs: f(&rr, "round_time", d.round_secs, 10.0),
            pre_match_secs: f(&rr, "pre_match_wait_time", d.pre_match_secs, 1.0),
            launch_secs: f(&rr, "wait_for_launch_time", d.launch_secs, 1.0),
            mercy_margin: r.get("mercy_win_point_spread").and_then(Value::as_u64).map_or(d.mercy_margin, |m| m.clamp(1, 999) as u32),
            self_goals: r.get("self_goaling_public").and_then(Value::as_bool).unwrap_or(d.self_goals),
            sudden_death: rr.get("enable_sudden_death").and_then(Value::as_bool).unwrap_or(d.sudden_death),
            sd_round_secs: f(&rr, "sudden_death_round_time", d.sd_round_secs, 10.0),
            sd_regulation_over_secs: f(&rr, "sudden_death_regulation_over_time", d.sd_regulation_over_secs, 0.0),
            sd_round_over_secs: f(&rr, "sudden_death_round_over_time", d.sd_round_over_secs, 0.0),
            goalie_advantage: server_arena_flag("goalie_ping_advantage_public").unwrap_or(d.goalie_advantage),
            goalie_window_ms: f(r, "goalie_ping_window", d.goalie_window_ms, 0.0),
            team_voice: server_arena_flag("team_only_voice_public").unwrap_or(d.team_voice),
            zone_points: [0, 1, 2].map(|z| r.get(format!("zone_{z}_point_value")).and_then(Value::as_u64).map_or(d.zone_points[z], |p| p.clamp(plan.least_points.into(), 99) as u32)),
            handicap: Handicap::from_rules(r),
            plan,
            scoring_public: Scoring::default(),
            scoring_private: Scoring::default(),
        }
        .with_scoring(server)
    }

    /// This server's scoring rules from its own arena values (`server`).
    pub fn with_scoring(mut self, server: &Value) -> Self {
        let num = |k: &str| server.get(k).and_then(Value::as_f64);
        let close_m = num("close_goal_distance").map_or(2.0, |m| (m as f32).clamp(0.0, 100.0));
        let side = |s: &str| Scoring {
            zone_points: self.zone_points,
            close_points: num(&format!("close_goal_points_{s}")).map_or(0, |p| p.clamp(0.0, 99.0).round() as u32),
            close_m,
            two_pointers: server.get(format!("two_point_goals_{s}")).and_then(Value::as_bool).unwrap_or(true),
        };
        self.scoring_public = side("public");
        self.scoring_private = side("private");
        self
    }

    /// The scoring rules of a public or private match.
    pub fn scoring(&self, private: bool) -> Scoring {
        if private { self.scoring_private } else { self.scoring_public }
    }
}

/// Every value of a balance block by its document and its path in it, as a map's scripts ask for them
/// (`R15NetBalanceQueryExpression`). Worked out once for all matches with the same block, so that an answer is one read.
#[derive(Default)]
pub struct Table {
    /// A power of two of places, at most half of them taken; a value lies at its key's place or the next free one.
    places: Vec<(u64, echo_script::Value)>,
}

impl Table {
    /// `also`: a document's name here, and another that scripts ask for it by.
    pub fn of(body: &[u8], also: Option<(u64, u64)>) -> Table {
        let mut found = Vec::new();
        for (doc, text) in decode(body).unwrap_or_default() {
            if let Ok(values) = serde_json::from_slice::<Value>(&text) {
                if let Some((_, other)) = also.filter(|(name, other)| *name == doc && *other != doc) {
                    Table::collect(other, "", &values, &mut found);
                }
                Table::collect(doc, "", &values, &mut found);
            }
        }
        let mut places = vec![(0, echo_script::Value::None); (found.len() * 2 + 1).next_power_of_two()];
        for (key, value) in found {
            let mut at = key as usize & (places.len() - 1);
            while places[at].1 != echo_script::Value::None {
                at = (at + 1) & (places.len() - 1);
            }
            places[at] = (key, value);
        }
        Table { places }
    }

    /// A path is `round_rules|round_time`, and the game asks with its hash. Lists can't be asked for.
    fn collect(doc: u64, path: &str, value: &Value, found: &mut Vec<(u64, echo_script::Value)>) {
        let leaf = match value {
            Value::Object(fields) => {
                for (name, v) in fields {
                    let path = if path.is_empty() { name.clone() } else { format!("{path}|{name}") };
                    Table::collect(doc, &path, v, found);
                }
                return;
            }
            Value::Bool(b) => echo_script::Value::Flag(*b),
            Value::String(s) => echo_script::Value::Symbol(crate::sns::symbol(s)),
            Value::Number(n) => match n.as_i64().and_then(|i| i32::try_from(i).ok()) {
                Some(i) => echo_script::Value::Int(i),
                None => echo_script::Value::Real(n.as_f64().unwrap_or(0.0) as f32),
            },
            Value::Null | Value::Array(_) => return,
        };
        found.push((Table::key(doc, crate::sns::symbol(path)), leaf));
    }

    fn key(doc: u64, path: u64) -> u64 {
        doc.rotate_left(32) ^ path
    }

    /// `doc` and `path` are the hashes of the document's name and of the path.
    pub fn get(&self, doc: u64, path: u64) -> Option<echo_script::Value> {
        let key = Table::key(doc, path);
        let last = self.places.len().checked_sub(1)?;
        let mut at = key as usize;
        loop {
            let (k, value) = self.places.get(at & last)?;
            if *value == echo_script::Value::None {
                return None;
            }
            if *k == key {
                return Some(*value);
            }
            at += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script's questions are answered by the hash of the path, lists and unknown paths not at all.
    #[test]
    fn scripts_find_values_by_path() {
        let id = crate::sns::symbol;
        let doc = br#"{"a": {"time": 2.5, "count": 7, "on": true, "list": [1]}}"#;
        let t = Table::of(&encode(&[(id("rules"), doc.to_vec())]), Some((id("rules"), id("own_rules"))));
        assert_eq!(t.get(id("rules"), id("a|time")), Some(echo_script::Value::Real(2.5)));
        assert_eq!(t.get(id("own_rules"), id("a|time")), Some(echo_script::Value::Real(2.5)));
        assert_eq!(t.get(id("rules"), id("a|count")), Some(echo_script::Value::Int(7)));
        assert_eq!(t.get(id("rules"), id("a|on")), Some(echo_script::Value::Flag(true)));
        assert_eq!(t.get(id("rules"), id("a|list")), None);
        assert_eq!(t.get(id("other"), id("a|time")), None);
        assert_eq!(Table::default().get(1, 2), None);
    }

    /// A public match's own changes reach its scoring (VM 2026-12-19: a
    /// long shot set to 4 for one match stayed 3), this server's keys too.
    #[test]
    fn a_match_s_own_arena_changes_reach_its_scoring() {
        let mut own = Map::new();
        own.insert("mp_arena_rules".into(), serde_json::json!({"zone_2_point_value": 4, "two_point_goals_public": false, "mercy_win_point_spread": 20}));
        let blocks = crate::engine::msg::blocks();
        let a = arena_for_match(&own, &blocks).expect("changes");
        let sc = a.scoring(false);
        assert_eq!(sc.zone_points[2], 4);
        assert_eq!(sc.points(56.0, 2), Some(4), "a 55 m+ shot");
        assert!(!sc.two_pointers);
        assert_eq!(a.mercy_margin, 20);
        assert!(arena_for_match(&Map::new(), &blocks).is_none());
    }

    /// A close zone worth 1 and 2-pointers off: dunks and shots from within
    /// 2 m score 1, other zone 0 goals don't count, long shots are as before.
    #[test]
    fn scoring_rules() {
        let stock = Scoring::default();
        let points = |sc: &Scoring, d| sc.points(d, crate::engine::stats::zone_of(d));
        assert_eq!((points(&stock, 0.0), points(&stock, 5.0), points(&stock, 10.0), points(&stock, 60.0)), (Some(2), Some(2), Some(3), Some(3)));
        let server = serde_json::json!({"close_goal_points_public": 1, "two_point_goals_public": false, "close_goal_distance": 2.0});
        let a = ArenaPublic::default().with_scoring(&server);
        let public = a.scoring(false);
        assert_eq!(points(&public, 0.0), Some(1), "a slam dunk");
        assert_eq!(points(&public, 1.9), Some(1));
        assert_eq!(points(&public, 2.0), None, "a 2-pointer: passes through");
        assert_eq!(points(&public, 7.9), None);
        assert_eq!(points(&public, 8.0), Some(3), "the arena's 8 m sphere");
        assert_eq!(a.scoring(true), Scoring::default(), "private matches: their own keys");
        // 2-pointers off, no close zone: dunks are 2-pointers too.
        let only_threes = ArenaPublic::default().with_scoring(&serde_json::json!({"two_point_goals_private": false})).scoring(true);
        assert_eq!((points(&only_threes, 0.0), points(&only_threes, 8.0)), (None, Some(3)));
    }

    fn arena_block() -> Vec<u8> {
        crate::engine::msg::blocks().balance.iter().find(|(l, _)| *l == crate::engine::msg::LEVEL_ARENA).expect("arena").1.clone()
    }

    #[test]
    fn every_block_lists_its_ids_in_order() {
        let c = super::super::msg::blocks();
        for (level, body) in c.balance.iter().chain(&c.balance_stock) {
            // `apply` leaves a block alone without a base or changes: build it as sent.
            let sent = build(body, Base { echocombat: true, medigun: false, stock: false }, None, &Map::new()).expect("block");
            let ids: Vec<i64> = decode(&sent).expect("decode").iter().map(|(id, _)| *id as i64).collect();
            assert!(ids.is_sorted(), "level {level:#x}: {ids:x?}");
        }
    }

    #[test]
    fn games_without_echocombat_get_todays_stock_tables() {
        let c = super::super::msg::blocks();
        for (level, body) in &c.balance_stock {
            let Some(w) = document(body, "mp_weapon_settings") else { continue };
            assert_eq!(w.pointer("/grenade_properties/dot/use_remote_trigger"), Some(&Value::Bool(true)), "level {level:#x}");
            assert_eq!(w.pointer("/ability_properties/smoke/duration").and_then(Value::as_f64), Some(240.0), "level {level:#x}");
            // EchoCombat's gear list without its own four.
            let e = document(body, "mp_equipment").expect("gear list").to_string();
            for name in ["UMBRAL VEIL", "OVERCHARGE", "CIRCUIT BREAKER", "DRONE"] {
                assert!(!e.contains(name), "level {level:#x}: {name} in a stock gear list");
            }
            for name in ["THREAT SCANNER", "PHASE SHIFT", "TRANSLOCATOR", "PROTOSTAR"] {
                assert!(e.contains(name), "level {level:#x}: {name} missing");
            }
        }
    }

    /// OVERCHARGE (the user's tuning, 2026-11-24): +1.5 body, +2.5 head,
    /// linked teammates can't die for 6.5 s, in both tables.
    #[test]
    fn overcharge_tuning() {
        for doc in [ECHOCOMBAT_WEAPONS, STOCK_WEAPONS] {
            let w: Value = serde_json::from_str(doc).expect("json");
            let b = |k: &str| w.pointer(&format!("/ability_properties/buff/{k}")).and_then(Value::as_f64);
            assert_eq!((b("damage_bonus_body"), b("damage_bonus_head"), b("cheat_death_seconds")), (Some(1.5), Some(2.5), Some(6.5)));
        }
    }

    #[test]
    fn ids_are_the_file_names_symbols() {
        assert_eq!(doc_id("mp_equipment"), 0xf8d4_0525_c888_85d8);
        assert_eq!(doc_id("mp_arena_rules"), 0x1222_0d7a_60d8_f9c3);
        assert_eq!(doc_id("e3830436d1d46da9"), 0xe383_0436_d1d4_6da9);
    }

    #[test]
    fn decode_encode_round_trips() {
        for (_, body) in &crate::engine::msg::blocks().balance {
            let docs = decode(body).expect("decode");
            assert!(docs.len() >= 8);
            assert_eq!(decode(&encode(&docs)).expect("re-decode"), docs);
        }
    }

    #[test]
    fn changes_merge_into_existing_keys_only() {
        let body = arena_block();
        let changes: Map<String, Value> = serde_json::from_str(
            r#"{"mp_arena_rules": {"mercy_win_point_spread": 8, "round_rules": {"round_time": 120.0}, "made_up": 1},
                "mp_weapon_settings": {"x": 1}}"#,
        )
        .expect("json");
        let out = apply_to(&body, &changes).expect("apply");
        let rules = document(&out, "mp_arena_rules").expect("rules");
        let a = ArenaPublic::from_rules(&rules);
        assert_eq!(a.mercy_margin, 8);
        assert_eq!(a.round_secs, 120.0);
        assert!(rules.get("made_up").is_none());
        // Untouched documents keep their bytes.
        let before = decode(&body).expect("before");
        let after = decode(&out).expect("after");
        let punch = doc_id("mp_arena_punch");
        assert_eq!(before.iter().find(|d| d.0 == punch), after.iter().find(|d| d.0 == punch));
    }

    /// The launcher's Settings page writes this shape (`balance-settings.json`).
    #[test]
    fn launcher_settings_file_applies() {
        let changes: Map<String, Value> = serde_json::from_str(
            r#"{"mp_weapon_settings": {"grenade_properties": {"dot": {"radius": 3.5}}},
                "e3830436d1d46da9": {"aim_assist": {"enable": false}},
                "mp_arena_rules": {"round_rules": {"round_time": 120.0}}}"#,
        )
        .expect("json");
        let mut hits = 0;
        for (_, body) in &crate::engine::msg::blocks().balance {
            let out = apply_to(body, &changes).expect("apply");
            if let Some(w) = document(&out, "mp_weapon_settings") {
                assert_eq!(w["grenade_properties"]["dot"]["radius"], 3.5);
                hits += 1;
            }
            if let Some(g) = document(&out, "e3830436d1d46da9") {
                assert_eq!(g["aim_assist"]["enable"], false);
                hits += 1;
            }
            if let Some(r) = document(&out, "mp_arena_rules") {
                assert_eq!(ArenaPublic::from_rules(&r).round_secs, 120.0);
                hits += 1;
            }
        }
        assert!(hits >= 3, "every document was found in some block ({hits})");
    }

    fn social_block() -> Vec<u8> {
        crate::engine::msg::blocks().balance.iter().find(|(l, _)| *l == crate::engine::msg::LEVEL_SOCIAL).expect("social").1.clone()
    }

    #[test]
    fn echocombat_base_and_medigun_only_from_the_file() {
        let body = social_block();
        let ask_medigun: Map<String, Value> = serde_json::from_str(r#"{"mp_weapon_settings": {"medigun": {"enabled": true}}}"#).expect("json");
        let ec = build(&body, Base { echocombat: true, medigun: false, stock: false }, None, &ask_medigun).expect("build");
        let w = document(&ec, "mp_weapon_settings").expect("weapons");
        assert_eq!(w.pointer("/grenade_properties/dot/radius"), Some(&Value::from(2.5)));
        assert_eq!(w.pointer("/medigun/enabled"), Some(&Value::Bool(false)));
        let gear = document(&ec, "mp_equipment").expect("equipment").to_string();
        assert!(gear.contains("PROTOSTAR") && gear.contains("OVERCHARGE"), "EchoCombat gear list");
        let on = build(&body, Base { echocombat: true, medigun: true, stock: false }, None, &Map::new()).expect("build");
        let w = document(&on, "mp_weapon_settings").expect("w");
        assert_eq!(w.pointer("/medigun/enabled"), Some(&Value::Bool(true)));
        assert_eq!(w.pointer("/ability_properties/medigun/enabled"), Some(&Value::Bool(true)));
        // EchoCombat off: stock weapons, untouched block.
        assert_eq!(build(&body, Base::default(), None, &Map::new()).expect("build"), body);
    }

    /// The zones' points come from the rules; stock is 2, 3, 3.
    #[test]
    fn zone_points_follow_the_rules() {
        let stock = document(&arena_block(), "mp_arena_rules").expect("rules");
        assert_eq!(ArenaPublic::from_rules(&stock).zone_points, [2, 3, 3]);
        let raised: Value = serde_json::from_str(r#"{"zone_2_point_value": 4}"#).expect("json");
        assert_eq!(ArenaPublic::from_rules(&raised).zone_points, [2, 3, 4]);
    }

    #[test]
    fn stock_arena_rules_match_the_flow_constants() {
        let rules = document(&arena_block(), "mp_arena_rules").expect("rules");
        assert_eq!(ArenaPublic::from_rules(&rules), ArenaPublic::default());
    }
}
