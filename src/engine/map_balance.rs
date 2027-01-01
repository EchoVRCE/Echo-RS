//! The match rules a map's maker changed (`balance` in its map file), laid
//! over this server's own balance files. The host's changes go on top and
//! win, as on the game's own maps.
//!
//! The file comes from a stranger, so a value only replaces one of the same
//! kind that the server's document already has, and within limits that let
//! every match end. What isn't taken is named in the log.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use echo_server_map::BalanceDoc;
use serde_json::{Map, Number, Value};
use tracing::{info, warn};

use super::balance::{self, doc_id, map_settings_name};
use super::gear_table::GearTable;
use super::map_file::one_line;
use super::msg::{self, BALANCE_LEVELS, Blocks, LEVEL_ARENA, captured_balance};

/// Four hours.
const LONGEST_ROUND: f64 = 14_400.0;
const LONGEST_WAIT: f64 = 3_600.0;
const LONGEST_TEXT: usize = 127;
/// Values named in the log for one document.
const MOST_NAMED: usize = 12;

/// Laid over the weapons this server's games play with, not over the captured ones: see `lay_weapons`.
const WEAPONS: &str = "mp_weapon_settings";
/// Which gear there is comes from the players' own games and this server (`balance::has_gear`).
const EQUIPMENT: &str = "mp_equipment";

pub struct MapBalance {
    /// The captured blocks of the levels the map's matches run on, with its changes.
    captured: Vec<(u64, Vec<u8>)>,
    /// Its changes to the weapon settings.
    weapons: Option<Map<String, Value>>,
    built: RwLock<Option<Built>>,
}

/// What clients get and the server's rules read, by [`balance::generation`].
#[derive(Clone)]
struct Built {
    generation: u64,
    blocks: Arc<Blocks>,
    weapons: Option<Arc<GearTable>>,
}

impl MapBalance {
    /// `levels`: the ones whose balance files the map's matches use. None: the file changes nothing.
    pub fn new(map: &str, docs: &[BalanceDoc], levels: &[u64]) -> Option<MapBalance> {
        if docs.is_empty() || levels.is_empty() {
            return None;
        }
        let captured: Vec<_> = levels.iter().map(|&level| (level, with_changes(level, docs))).collect();
        for doc in docs {
            let id = doc_id(&doc.name);
            if id == doc_id(EQUIPMENT) {
                warn!(map, "balance: {} isn't taken from map files yet", one_line(&doc.name));
            } else if !is_map_settings(&doc.name) && !captured.iter().any(|(_, body)| balance::decode(body).is_ok_and(|d| d.iter().any(|(i, _)| *i == id))) {
                warn!(map, "balance: this server has no settings called {}", one_line(&doc.name));
            }
        }
        let weapons = docs.iter().find(|d| doc_id(&d.name) == doc_id(WEAPONS)).map(|d| d.json.clone());
        if let Some(own) = &weapons
            && let Ok(mut doc) = serde_json::from_str(balance::ECHOCOMBAT_WEAPONS)
        {
            name_in_log(WEAPONS, lay_weapons(&mut doc, own));
        }
        info!(map, documents = docs.len(), "the map's own match rules");
        let own = MapBalance { captured, weapons, built: RwLock::new(None) };
        own.blocks();
        Some(own)
    }

    pub fn blocks(&self) -> Arc<Blocks> {
        self.built().blocks
    }

    /// The gear settings of its matches. None: it changes none.
    pub fn weapons(&self) -> Option<Arc<GearTable>> {
        self.built().weapons
    }

    fn built(&self) -> Built {
        let generation = balance::generation();
        if let Some(built) = self.built.read().expect("map balance").as_ref()
            && built.generation == generation
        {
            return built.clone();
        }
        let mut blocks = msg::blocks_of(&self.captured, self.weapons.as_ref());
        if let Some((_, own)) = self.captured.iter().find(|(level, _)| *level == LEVEL_ARENA) {
            follow_arena_rules(&mut blocks, own);
        } else {
            let servers = msg::blocks();
            blocks.arena_public = servers.arena_public;
            blocks.arena_private = servers.arena_private.clone();
        }
        let settings = || blocks.balance.iter().find_map(|(_, body)| balance::document(body, WEAPONS));
        let weapons = self.weapons.as_ref().and_then(|_| settings()).map(|doc| Arc::new(GearTable::of(&doc)));
        let built = Built { generation, blocks: Arc::new(blocks), weapons };
        *self.built.write().expect("map balance") = Some(built.clone());
        built
    }

    /// Memory it takes, about: the captured blocks, and those for games with EchoCombat and without.
    pub fn bytes(&self) -> usize {
        self.captured.iter().map(|(_, body)| body.len() * 3).sum()
    }
}

/// `own`: the arena's block with the map's changes, without the host's.
fn follow_arena_rules(blocks: &mut Blocks, own: &[u8]) {
    const NAME: &str = "mp_arena_rules";
    let rules = blocks.balance.iter().find(|(level, _)| *level == LEVEL_ARENA).and_then(|(_, body)| balance::document(body, NAME));
    let (Some(rules), Some(map), Some(game)) = (rules, balance::document(own, NAME), captured_document(LEVEL_ARENA, doc_id(NAME))) else { return };
    blocks.arena_public = balance::ArenaPublic::of_map(&rules, &map, &game);
    // The game's scripts read this one in private matches too. The host's own word on overtime is in `arena_private` already.
    let sudden_death = |doc: &Value| doc.pointer("/round_rules/enable_sudden_death").and_then(Value::as_bool);
    if sudden_death(&map) != sudden_death(&game)
        && balance::server_arena_flag("overtime_private").is_none()
        && let Some(on) = sudden_death(&rules)
    {
        blocks.arena_private.set(super::rules::ROW_OVERTIME, if on { 0 } else { 2 });
    }
}

fn is_map_settings(name: &str) -> bool {
    name.ends_with("_map_settings")
}

fn captured_document(level: u64, id: u64) -> Option<Value> {
    let docs = balance::decode(&captured_balance(level)).ok()?;
    let (_, text) = docs.into_iter().find(|(i, _)| *i == id)?;
    serde_json::from_slice(&text).ok()
}

/// `level`'s captured block with the map's changes.
fn with_changes(level: u64, changes: &[BalanceDoc]) -> Vec<u8> {
    let body = captured_balance(level);
    let Ok(mut docs) = balance::decode(&body) else { return body };
    let settings = map_settings_name(level);
    // A combat map has one document of timers and scores named after a level:
    // the one its rules come from, or the map's own name.
    let of_map = changes.iter().find(|d| Some(d.name.as_str()) == settings).or_else(|| changes.iter().find(|d| is_map_settings(&d.name)));
    for (id, text) in &mut docs {
        let is_settings = settings.is_some_and(|name| doc_id(name) == *id);
        let change = if is_settings { of_map } else { changes.iter().find(|d| doc_id(&d.name) == *id) };
        let Some(change) = change.filter(|_| ![WEAPONS, EQUIPMENT].iter().any(|name| doc_id(name) == *id)) else { continue };
        let other = BALANCE_LEVELS.into_iter().find(|&l| is_settings && map_settings_name(l) == Some(change.name.as_str()));
        let (from_level, from_id) = other.map_or((level, *id), |other| (other, doc_id(&change.name)));
        let Some(mut doc) = captured_document(from_level, from_id) else { continue };
        name_in_log(&change.name, lay_over(&mut doc, &change.json, ""));
        *text = doc.to_string().into_bytes();
    }
    balance::encode(&docs)
}

fn name_in_log(document: &str, mut notes: Vec<String>) {
    if notes.is_empty() {
        return;
    }
    let more = notes.len().saturating_sub(MOST_NAMED);
    notes.truncate(MOST_NAMED);
    warn!("balance of a map file, {}: {}{}", one_line(document), one_line(&notes.join(", ")), if more > 0 { format!(" and {more} more") } else { String::new() });
}

/// A map's changes to the weapon settings over `doc`, the ones a game has without them. Returns what wasn't taken as it is.
pub fn lay_weapons(doc: &mut Value, changes: &Map<String, Value>) -> Vec<String> {
    lay_over(doc, changes, "mp_weapon_settings.")
}

fn lay_over(doc: &mut Value, changes: &Map<String, Value>, prefix: &str) -> Vec<String> {
    let mut notes = Vec::new();
    for (key, value) in changes {
        let path = format!("{prefix}{key}");
        match doc.get_mut(key) {
            Some(own) => lay(own, value, &path, &mut notes),
            None => notes.push(format!("{path} is unknown")),
        }
    }
    notes
}

/// Puts `new` in place of `own`; what isn't taken as it is goes to `notes`.
fn lay(own: &mut Value, new: &Value, path: &str, notes: &mut Vec<String>) {
    let taken = match (&mut *own, new) {
        (Value::Object(own), Value::Object(new)) => {
            for (key, value) in new {
                let path = format!("{path}.{key}");
                match own.get_mut(key) {
                    Some(own) => lay(own, value, &path, notes),
                    None => notes.push(format!("{path} is unknown")),
                }
            }
            return;
        }
        (Value::Bool(own), Value::Bool(new)) => {
            *own = *new;
            true
        }
        (Value::String(own), Value::String(new)) if new.len() <= LONGEST_TEXT => {
            own.clone_from(new);
            true
        }
        (Value::Number(own), Value::Number(new)) => match within_limits(path, own, new) {
            Some(number) => {
                if number.as_f64() != new.as_f64() {
                    notes.push(format!("{path} is taken as {number}"));
                }
                *own = number;
                true
            }
            None => false,
        },
        _ => false,
    };
    if !taken {
        notes.push(format!("{path} doesn't fit"));
    }
}

/// `new` as the kind of number `own` is. None: a fraction where the game counts.
fn within_limits(path: &str, own: &Number, new: &Number) -> Option<Number> {
    if let Some(path) = path.strip_prefix("mp_weapon_settings.") {
        let (least, most, counts) = weapon_limits(path, own.as_f64()?);
        let value = new.as_f64()?.clamp(least, most);
        let whole = value.fract() == 0.0;
        // This document writes many of its amounts and times without a point.
        return if whole && !own.is_f64() { Some(Number::from(value as i64)) } else if counts { None } else { Number::from_f64(value) };
    }
    let (least, most) = limits(path);
    let value = new.as_f64()?.clamp(least, most);
    if own.is_f64() { Number::from_f64(value) } else { (value.fract() == 0.0).then(|| Number::from(value as i64)) }
}

/// The least and most a weapon setting may be, and whether it is a count. The server and every game run on them: a gun
/// never fires without a pause, a field never ticks faster than a server can send, and nothing is negative.
fn weapon_limits(path: &str, own: f64) -> (f64, f64, bool) {
    let name = path.rsplit('.').next().unwrap_or(path);
    let (least, most) = match name {
        _ if path.starts_with("damage_table.") => (0.0, 100.0),
        "fire_count" => return (1.0, 20.0, true),
        "fire_delay" | "fire_delay_start" | "fire_delay_end" => (0.03, 10.0),
        "refire_delay" => (if own > 0.0 { 0.05 } else { 0.0 }, 10.0),
        "projectile_velocity" | "projectile_velocity_min" | "projectile_velocity_max" | "bullet_speed" => (1.0, 500.0),
        "ticks_per_second" => (0.5, 20.0),
        "self_damage_tick_seconds" => (0.1, 60.0),
        "cooldown" | "required_charge" | "charge_required" => (1.0, 600.0),
        "health" => (1.0, 10_000.0),
        "growth_exponent" => (0.1, 10.0),
        "full_charge_explosion_radius_ratio" | "owner_damage_modifier" | "self_heal_mult" | "min_heal_mult" => (0.0, 10.0),
        "stun_length" | "stun_duration" => (0.0, 30.0),
        "lifetime" | "duration" | "heal_duration" | "dr_duration" | "charge_up_time" | "charging_duration" | "arming_length" | "detect_delay_length" | "chain_delay" | "growth_time" => (0.0, 120.0),
        "cheat_death_seconds" | "heat_cooldown_delay" => (0.0, 60.0),
        "radius" | "heal_radius" | "chain_radius" | "detect_radius" | "target_aoe_radius" | "explosion_radius_near" | "explosion_radius_far" | "min_charge_explosion_radius" => (0.0, 30.0),
        "projectile_damage" | "projectile_damage_min" | "projectile_damage_max" | "volume_damage" | "bullet_damage" | "explosion_damage" | "min_explosion_damage" | "min_charge_explosion_damage"
        | "max_charge_explosion_damage" | "damage_per_tick" | "self_damage_per_tick" | "damage_bonus_head" | "damage_bonus_body" | "heal_amt" | "heal_amount" | "heal_amt_on_success" | "max_healing" => {
            (0.0, 1_000.0)
        }
        "heat_per_shot" | "heat_per_second" | "heat_cooling_rate" | "heat_venting_rate" | "heat_overheat_venting_rate" => (0.0, 1_000.0),
        "spread" | "min_spread" | "max_spread" => (0.0, 90.0),
        // Switches, and what no rule here is about: the games' own scripts were only ever run near these.
        _ if own == 0.0 || own == 1.0 => (0.0, 1.0),
        _ => (own / 2.0, own * 2.0),
    };
    (least, most, false)
}

fn limits(path: &str) -> (f64, f64) {
    match path {
        "round_rules.round_time" | "round_rules.round_time_private" | "round_timers.start" => (10.0, LONGEST_ROUND),
        "round_rules.sudden_death_round_time" => (10.0, LONGEST_WAIT),
        "mercy_win_point_spread" | "mercy_win_point_spread_private" => (1.0, 999.0),
        "zone_0_point_value" | "zone_1_point_value" | "zone_2_point_value" => (0.0, 99.0),
        "capture_point.points_to_win" => (1.0, 10_000.0),
        "capture_point.time_to_capture" => (0.1, 600.0),
        // Slower, and an overtime with somebody on the payload lasts for hours.
        "payload.payload_speed_max_mps" => (0.1, LONGEST_WAIT),
        _ if path.starts_with("payload.payload_speed_multi_attacker_") => (0.25, LONGEST_WAIT),
        _ if ["round_rules.", "round_timers.", "spawn_timers.", "capture_point.", "payload."].iter().any(|group| path.starts_with(group)) => (0.0, LONGEST_WAIT),
        _ => (-1e6, 1e6),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::balance::{ArenaPublic, Base, Table, build, document};
    use super::super::combat::{LEVEL_DYSON, LEVEL_GAUSS};
    use super::*;
    use crate::sns::symbol;

    fn doc(name: &str, json: Value) -> BalanceDoc {
        let Value::Object(json) = json else { panic!("an object") };
        BalanceDoc { name: name.into(), json }
    }

    fn arena(rules: Value) -> Value {
        document(&with_changes(LEVEL_ARENA, &[doc("mp_arena_rules", rules)]), "mp_arena_rules").unwrap()
    }

    /// Guards the order: the server's own values, the map's, the host's.
    #[test]
    fn the_host_wins_over_the_map() {
        let map = with_changes(LEVEL_ARENA, &[doc("mp_arena_rules", json!({"mercy_win_point_spread": 5, "round_rules": {"round_time": 90}}))]);
        let host = json!({"mp_arena_rules": {"mercy_win_point_spread": 8}});
        let sent = build(&map, Base::default(), None, host.as_object().unwrap()).unwrap();
        let rules = ArenaPublic::from_rules(&document(&sent, "mp_arena_rules").unwrap());
        assert_eq!((rules.round_secs, rules.mercy_margin, rules.launch_secs), (90.0, 8, 15.0));
    }

    /// Guards players' games and the match against a hostile file: no endless or empty round, no value of another kind.
    #[test]
    fn values_stay_within_limits_and_of_their_kind() {
        let stock = arena(json!({}));
        let long = arena(json!({"mercy_win_point_spread": 0, "round_rules": {"round_time": 1e300, "round_time_private": -5, "celebration_time": 1e9}}));
        assert_eq!(long["round_rules"]["round_time"], 14_400.0);
        assert_eq!(long["round_rules"]["round_time_private"], 10.0);
        assert_eq!(long["round_rules"]["celebration_time"], 3_600.0);
        assert_eq!(long["mercy_win_point_spread"], 1);
        let odd = json!({"mercy_win_point_spread": 2.5, "round_rules": {"round_time": "x", "enable_sudden_death": 1, "new": 1}, "team_neutral_color": 3, "self_goaling_public": {}, "more": {}});
        assert_eq!(arena(odd), stock);
        assert_eq!(arena(json!({"mercy_win_point_spread": 20.0}))["mercy_win_point_spread"].as_u64(), Some(20), "still a whole number");
    }

    /// Guards what a map with own weapons is for: the players' games and the server's rules get the same numbers, on
    /// both kinds of game, the host's changes win, and a value nobody changed stays.
    #[test]
    fn a_maps_weapons_reach_the_games_and_the_server() {
        let own = json!({"weapon_properties": {"assault": {"projectile_damage": 28.5, "fire_delay": 0.25, "heat_per_shot": 20}, "rocket_aoe": {"explosion_radius_far": 5}},
            "grenade_properties": {"det": {"cooldown": 5}}, "damage_table": {"assault": {"head": 1}}});
        let map = MapBalance::new("m", &[doc("mp_weapon_settings", own.clone())], &[LEVEL_DYSON]).unwrap();
        let table = map.weapons().unwrap();
        let pulsar = table.gun_doing(28.5).expect("its new damage");
        assert_eq!((pulsar.name, pulsar.parts.head, pulsar.heat.per_shot), (symbol("assault"), 1.0, 0.2));
        assert_eq!((table.rocket.far, table.rocket.near, table.cooldowns.det), (5.0, 1.0, Duration::from_secs(5)));
        for blocks in [&map.blocks().balance, &map.blocks().balance_stock] {
            let sent = document(&blocks[0].1, "mp_weapon_settings").unwrap();
            assert_eq!(sent["weapon_properties"]["assault"]["projectile_damage"], 28.5);
            assert_eq!((&sent["weapon_properties"]["assault"]["fire_delay"], &sent["weapon_properties"]["smg"]["projectile_damage"]), (&json!(0.25), &json!(6)));
        }
        let (echocombat, host) = (Base { echocombat: true, ..Base::default() }, json!({"mp_weapon_settings": {"weapon_properties": {"assault": {"projectile_damage": 3}}}}));
        let sent = build(&captured_balance(LEVEL_DYSON), echocombat, own.as_object(), host.as_object().unwrap()).unwrap();
        let sent = GearTable::of(&document(&sent, "mp_weapon_settings").unwrap());
        assert_eq!((sent.guns[0].damage, sent.rocket.far, sent.phase.secs), (Some(3.0), 5.0, 10.0));
        assert!(MapBalance::new("m", &[doc("mp_combat_rules", json!({}))], &[LEVEL_DYSON]).unwrap().weapons().is_none(), "a map without own weapons");
    }

    /// Guards the server and the players' games against a hostile file: no gun or field without a pause, no negative
    /// damage or endless stun, no medigun, no new gun.
    #[test]
    fn a_maps_weapons_stay_within_limits() {
        let bad = json!({"weapon_properties": {"assault": {"projectile_damage": 1e300, "fire_delay": 0}, "magnum": {"refire_delay": -1, "projectile_damage": -45}, "rifle": {"fire_count": 2.5}, "own": {"projectile_damage": 9}},
            "grenade_properties": {"dot": {"ticks_per_second": 1e9, "damage_per_tick": "x", "cooldown": 0}, "stun": {"stun_length": 1e9}}, "medigun": {"enabled": true},
            "ability_properties": {"smoke": {"voxel_wall_cell_size_x": 0, "voxel_wall_grid_size_x": 1e6}, "buff": {"self_damage_tick_seconds": 0}}});
        let map = MapBalance::new("m", &[doc("mp_weapon_settings", bad)], &[LEVEL_DYSON]).unwrap();
        let sent = document(&map.blocks().balance[0].1, "mp_weapon_settings").unwrap();
        let at = |path: &str| sent.pointer(path).unwrap().as_f64().unwrap();
        assert_eq!((at("/weapon_properties/assault/projectile_damage"), at("/weapon_properties/assault/fire_delay")), (1000.0, 0.03));
        assert_eq!((at("/weapon_properties/magnum/projectile_damage"), at("/weapon_properties/magnum/refire_delay"), at("/weapon_properties/rifle/fire_count")), (0.0, 0.05, 4.0));
        assert_eq!((at("/grenade_properties/dot/ticks_per_second"), at("/grenade_properties/dot/cooldown"), at("/grenade_properties/stun/stun_length")), (20.0, 1.0, 30.0));
        assert_eq!((at("/ability_properties/smoke/voxel_wall_cell_size_x"), at("/ability_properties/smoke/voxel_wall_grid_size_x")), (0.05, 1.0));
        assert!(sent.pointer("/weapon_properties/own").is_none() && sent.pointer("/medigun/enabled").and_then(Value::as_bool) != Some(true));
        let table = map.weapons().unwrap();
        assert!(table.dot_every >= Duration::from_millis(50) && table.overcharge.drain_every >= Duration::from_millis(100));
    }

    /// Guards the end of a payload match: one that never arrives never ends while somebody holds it.
    #[test]
    fn a_payload_always_moves() {
        let own = json!({"payload": {"payload_speed_max_mps": 0, "payload_speed_multi_attacker_2": 0}});
        let name = "mpl_combat_gauss_map_settings";
        let got = document(&with_changes(LEVEL_GAUSS, &[doc(name, own)]), name).unwrap();
        assert_eq!((got["payload"]["payload_speed_max_mps"].as_f64(), got["payload"]["payload_speed_multi_attacker_2"].as_f64()), (Some(0.1), Some(0.25)));
    }

    /// Guards combat maps that take another level's rules, or name the document after themselves; and what their own
    /// scripts are told, who ask for it by the map's name.
    #[test]
    fn a_combat_map_has_the_settings_it_names() {
        let settings = |level: u64, name: &str, json: Value| document(&with_changes(level, &[doc(name, json)]), map_settings_name(level).unwrap()).unwrap();
        let gauss = settings(LEVEL_GAUSS, "mpl_combat_gauss_map_settings", json!({}));
        assert_eq!(settings(LEVEL_DYSON, "mpl_combat_gauss_map_settings", json!({})), gauss);
        let own = json!({"capture_point": {"points_to_win": 40}});
        assert_eq!(settings(LEVEL_DYSON, "mpl_own_map_settings", own.clone())["capture_point"]["points_to_win"], 40.0);
        let id = |name| symbol(name);
        let body = with_changes(LEVEL_DYSON, &[doc("mpl_combat_dyson_map_settings", own)]);
        let told = Table::of(&body, Some((id("mpl_combat_dyson_map_settings"), id("mpl_own_map_settings"))));
        assert_eq!(told.get(id("mpl_own_map_settings"), id("capture_point|points_to_win")), Some(echo_script::Value::Real(40.0)));
    }
}
