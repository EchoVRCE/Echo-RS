//! `mp_weapon_settings` as the server's gear rules use it: read once, so that
//! no shot or frame looks a value up by its name.

use std::time::Duration;

use serde_json::Value;

use super::checks::shots_for;
use crate::sns::symbol;

/// What a hit on each part of a body multiplies the damage by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parts {
    pub head: f32,
    pub arm: f32,
    pub torso: f32,
    pub leg: f32,
    pub barrier: f32,
}

impl Parts {
    pub const PLAIN: Parts = Parts { head: 1.0, arm: 1.0, torso: 1.0, leg: 1.0, barrier: 1.0 };
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gun {
    /// The symbol of its name, as hits carry it.
    pub name: u64,
    pub damage: Option<f32>,
    /// A charged shot's range.
    pub damage_min: Option<f32>,
    pub damage_max: Option<f32>,
    /// A drone's, not a player's own.
    pub of_drone: bool,
    /// The most it fires in the checks' window.
    pub shots: u32,
    pub heat: Heat,
    pub parts: Parts,
}

/// Shares of a full gauge: per shot, and per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heat {
    pub per_shot: f32,
    pub cooling: f32,
    pub overheat_venting: f32,
    pub venting: f32,
    pub delay: Duration,
    /// NOVA's pull is nine bullets, each its own message, in one frame: one
    /// shot's heat (native Combustion server recording: +0.13 a pull, 43 of 46).
    pub once_a_pull: bool,
}

/// METEOR's blast.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RocketBlast {
    pub near: f32,
    pub far: f32,
    pub damage: f32,
    pub own_scale: f32,
    pub parts: Parts,
}

/// COMET's, which grows with the shot's charge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CometBlast {
    pub shot_min: f32,
    pub shot_max: f32,
    pub radius: f32,
    pub charged_radius_ratio: f32,
    pub damage: f32,
    pub charged_damage: f32,
    pub least_damage: f32,
    pub parts: Parts,
}

/// From an ordnance's use until its player has it again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cooldowns {
    pub det: Duration,
    pub stun: Duration,
    pub dot: Duration,
    pub drone: Duration,
    pub arc: Duration,
    pub burst: Duration,
    pub loc: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcMine {
    pub detect_radius: f32,
    pub radius: f32,
    pub chain_radius: f32,
    pub detect_delay: Duration,
    pub chain_delay: Duration,
    pub stun_secs: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Overcharge {
    pub lasts: Duration,
    pub cheat_death: Duration,
    pub bonus_head: f32,
    pub bonus_body: f32,
    pub drain_every: Duration,
    pub drain: f32,
    pub drains: u32,
    pub drain_kills: bool,
    /// A linked teammate's healing: a second, and at most in one use.
    pub heal_rate: f32,
    pub heal_most: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhaseShift {
    pub secs: f32,
    pub no_shots: bool,
    pub no_blasts: bool,
    pub no_stuns: bool,
    pub off_objective: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GearTable {
    /// In the document's order: a shot is the first gun's its damage fits.
    pub guns: Vec<Gun>,
    /// For a hit no gun explains.
    pub scout_parts: Parts,
    pub rocket: RocketBlast,
    pub comet: CometBlast,
    pub det_parts: Parts,
    pub det_radius: Option<f32>,
    pub cooldowns: Cooldowns,
    pub drone_life: Duration,
    pub drone_health: f32,
    pub dot_life: Duration,
    pub dot_every: Duration,
    pub dot_radius: f32,
    pub dot_damage: f32,
    pub stun_secs: f32,
    pub stun_radius: f32,
    pub stun_growth_secs: f32,
    pub stun_growth_exponent: f32,
    pub burst_heal: f32,
    pub burst_radius: f32,
    pub arc: ArcMine,
    pub overcharge: Overcharge,
    pub phase: PhaseShift,
    /// REPAIR MATRIX.
    pub matrix_secs: f32,
    pub matrix_heal: f32,
    pub matrix_radius: f32,
    pub matrix_self: f32,
    /// NEUTRON.
    pub point_charge: Duration,
    pub point_radius: f32,
    pub point_stun_secs: f32,
    pub veil_secs: f64,
    /// How long each tac mod runs, by the symbol of its name.
    pub tac_secs: Vec<(u64, f64)>,
}

/// The tac mods (`mp_equipment` names) whose `ability_properties` say how long they run.
const TAC_NAMES: [&str; 8] = ["heal", "sensor", "shield", "wraith", "smoke", "buff", "point", "medigun"];

/// One group of the document. A value it lacks is the caller's default.
struct Group<'a>(Option<&'a Value>);

impl Group<'_> {
    fn get(&self, key: &str) -> Option<f64> {
        self.0?.get(key)?.as_f64()
    }
    fn or(&self, key: &str, default: f64) -> f32 {
        self.get(key).unwrap_or(default) as f32
    }
    fn flag(&self, key: &str, default: bool) -> bool {
        self.0.and_then(|g| g.get(key)?.as_bool()).unwrap_or(default)
    }
    fn wait(&self, key: &str, default: f64) -> Duration {
        Duration::from_secs_f32(self.or(key, default).clamp(0.0, 600.0))
    }
    fn long_wait(&self, key: &str, default: f64) -> Duration {
        Duration::from_secs_f64(self.get(key).unwrap_or(default).clamp(1.0, 600.0))
    }
}

impl GearTable {
    pub fn of(doc: &Value) -> GearTable {
        let group = |kind: &str, name: &str| Group(doc.get(kind).and_then(|k| k.get(name)));
        let parts = |name: &str| {
            let g = group("damage_table", name);
            Parts { head: g.or("head", 1.0), arm: g.or("arm", 1.0), torso: g.or("torso", 1.0), leg: g.or("leg", 1.0), barrier: g.or("barrier", 1.0) }
        };
        let guns = doc.get("weapon_properties").and_then(Value::as_object).into_iter().flatten();
        let guns = guns.map(|(name, values)| gun(name, &Group(Some(values)), parts(name))).collect();
        let (det, stun, dot, drone) = (group("grenade_properties", "det"), group("grenade_properties", "stun"), group("grenade_properties", "dot"), group("grenade_properties", "drone"));
        let (arc, burst, loc) = (group("grenade_properties", "arc"), group("grenade_properties", "burst"), group("grenade_properties", "loc"));
        let (rocket, scout, comet) = (group("weapon_properties", "rocket_aoe"), group("weapon_properties", "scout"), group("weapon_properties", "scout_aoe"));
        let (heal, point, wraith) = (group("ability_properties", "heal"), group("ability_properties", "point"), group("ability_properties", "wraith"));
        let tac_secs = TAC_NAMES.iter().filter_map(|name| {
            let g = group("ability_properties", name);
            Some((symbol(name), g.get("duration").or_else(|| g.get("effect_time"))?))
        });
        GearTable {
            guns,
            scout_parts: parts("scout"),
            rocket: RocketBlast {
                near: rocket.or("explosion_radius_near", 1.0),
                far: rocket.or("explosion_radius_far", 1.75),
                damage: rocket.or("explosion_damage", 40.0),
                own_scale: rocket.or("owner_damage_modifier", 0.5),
                parts: parts("rocket_aoe"),
            },
            comet: CometBlast {
                shot_min: scout.or("projectile_damage_min", 30.0),
                shot_max: scout.or("projectile_damage_max", 60.0),
                radius: comet.or("min_charge_explosion_radius", 0.6),
                charged_radius_ratio: comet.or("full_charge_explosion_radius_ratio", 1.5),
                damage: comet.or("min_charge_explosion_damage", 7.0),
                charged_damage: comet.or("max_charge_explosion_damage", 21.0),
                least_damage: comet.or("min_explosion_damage", 1.0),
                parts: parts("scout_aoe"),
            },
            det_parts: parts("det"),
            det_radius: det.get("radius").map(|r| r as f32),
            cooldowns: Cooldowns {
                det: det.long_wait("cooldown", 30.0),
                stun: stun.long_wait("cooldown", 30.0),
                dot: dot.long_wait("cooldown", 30.0),
                drone: drone.long_wait("cooldown", 30.0),
                arc: arc.long_wait("cooldown", 30.0),
                burst: burst.long_wait("cooldown", 30.0),
                loc: loc.long_wait("cooldown", 30.0),
            },
            drone_life: drone.long_wait("lifetime", 20.0),
            drone_health: drone.or("health", 70.0),
            dot_life: dot.long_wait("lifetime", 11.0),
            dot_every: Duration::from_secs_f32(1.0 / dot.or("ticks_per_second", 3.0).max(0.5)),
            dot_radius: dot.or("radius", 2.5),
            dot_damage: dot.or("damage_per_tick", 4.0),
            stun_secs: stun.or("stun_length", 1.75),
            stun_radius: stun.or("target_aoe_radius", 1.0),
            stun_growth_secs: stun.or("growth_time", 0.5).max(0.0),
            stun_growth_exponent: stun.or("growth_exponent", 3.0).max(0.01),
            burst_heal: burst.or("heal_amount", 50.0),
            burst_radius: burst.or("radius", 3.5),
            arc: ArcMine {
                detect_radius: arc.or("detect_radius", 3.5),
                radius: arc.or("radius", 4.5),
                chain_radius: arc.or("chain_radius", 4.0),
                detect_delay: arc.wait("detect_delay_length", 1.0),
                chain_delay: arc.wait("chain_delay", 1.25),
                stun_secs: arc.or("stun_length", 2.0),
            },
            overcharge: overcharge(&group("ability_properties", "buff")),
            phase: PhaseShift {
                secs: wraith.or("duration", 10.0).max(0.1),
                no_shots: wraith.flag("dmg_imm", true),
                no_blasts: wraith.flag("exp_imm", true),
                no_stuns: wraith.flag("stun_imm", true),
                off_objective: wraith.flag("disable_objectives", true),
            },
            matrix_secs: heal.or("heal_duration", 12.0).max(0.1),
            matrix_heal: heal.or("heal_amt", 114.0),
            matrix_radius: heal.or("heal_radius", 8.0),
            matrix_self: heal.or("self_heal_mult", 1.0),
            point_charge: point.wait("charge_up_time", 1.25),
            point_radius: point.or("radius", 2.5),
            point_stun_secs: point.or("stun_duration", 1.25),
            veil_secs: group("ability_properties", "smoke").get("veil_cloud_lifetime").unwrap_or(8.0).clamp(0.5, 60.0),
            tac_secs: tac_secs.collect(),
        }
    }

    /// The gun of a hit or shot: by its name, else the first whose shots do `damage`.
    pub fn gun_of(&self, name: u64, damage: f32) -> Option<&Gun> {
        self.guns.iter().find(|g| g.name == name).or_else(|| self.gun_doing(damage))
    }

    pub fn gun_doing(&self, damage: f32) -> Option<&Gun> {
        self.guns.iter().find(|g| g.damage.is_some_and(|d| (d - damage).abs() < 0.01))
    }

    /// The heat of a shot of `damage`. COMET's charged damage is none a gun names.
    pub fn heat_of(&self, damage: f32) -> Heat {
        let scout = || self.guns.iter().find(|g| g.name == symbol("scout"));
        self.gun_doing(damage).or_else(scout).map_or_else(|| heat(&Group(None)), |g| g.heat)
    }

    /// A STUN FIELD's radius `t` after it went off: growing to its full size, slowly first, then fast. Native (social
    /// lobby 2026-11-16): one rolling at a dummy, 0.68 m from its chest at 0.437 s and 0.61 m at 0.459 s, stunned it at
    /// 0.449 s; growing fast first it would have at 0.35 s. (2026-12-08) A player 0.85-0.98 m off in its first 0.2 s and
    /// 1.19 m off at 0.58 s was left alone, then stunned at 1.16 m at 0.60 s.
    pub fn stun_reach(&self, t: Duration) -> f32 {
        let p = if self.stun_growth_secs <= 0.0 { 1.0 } else { (t.as_secs_f32() / self.stun_growth_secs).clamp(0.0, 1.0) };
        self.stun_radius * p.powf(self.stun_growth_exponent)
    }
}

fn gun(name: &str, g: &Group, parts: Parts) -> Gun {
    let number = |key| g.get(key).map(|x| x as f32);
    let of_drone = g.get("volume_damage").is_some();
    let fire_delay = number("fire_delay").or_else(|| number("fire_delay_end")).unwrap_or(0.0);
    Gun {
        name: symbol(name),
        damage: number("projectile_damage"),
        damage_min: number("projectile_damage_min"),
        damage_max: number("projectile_damage_max"),
        of_drone,
        shots: shots_for(of_drone, g.or("fire_count", 1.0), fire_delay, g.or("refire_delay", 0.0)),
        heat: heat(g),
        parts,
    }
}

/// Native (social lobby recording 2026-11-16, every gun): each shot adds `heat_per_shot`, except a burst gun's burst adds
/// two of them (RIFLE: 4 shots, +0.055); after `heat_cooldown_delay` it cools at `heat_cooling_rate` (RIFLE 0.522 -> 0.316
/// in 1 s, drone gun 0.3/s). Ours cooled at `heat_venting_rate`, three to four times faster: only PULSAR, firing inside its
/// delay, ever reached an overheat.
fn heat(g: &Group) -> Heat {
    Heat {
        per_shot: g.or("heat_per_shot", 10.0) * 2.0 / g.or("fire_count", 2.0).max(2.0) / 100.0,
        cooling: g.or("heat_cooling_rate", 20.0) / 100.0,
        overheat_venting: g.or("heat_overheat_venting_rate", 40.0) / 100.0,
        venting: g.or("heat_venting_rate", 60.0) / 100.0,
        delay: Duration::from_secs_f32(g.or("heat_cooldown_delay", 1.0).clamp(0.0, 10.0)),
        once_a_pull: g.get("volume_damage").is_some(),
    }
}

fn overcharge(buff: &Group) -> Overcharge {
    let secs = buff.get("dr_duration").unwrap_or(10.0);
    let every = buff.get("self_damage_tick_seconds").unwrap_or(1.0).max(0.1);
    let healed = buff.get("heal_amt").map(|x| x as f32).unwrap_or_else(|| buff.or("heal_amt_on_success", 60.0) * buff.or("heal_fraction", 0.05));
    let heal_secs = buff.get("heal_duration").map_or(secs as f32, |x| x as f32).max(0.1);
    let no_cheating = buff.get("do_rez_buff") == Some(0.0);
    Overcharge {
        lasts: Duration::from_secs_f64(secs.clamp(1.0, 60.0)),
        cheat_death: if no_cheating { Duration::ZERO } else { Duration::from_secs_f64(buff.get("cheat_death_seconds").unwrap_or(5.0).clamp(0.0, 600.0)) },
        bonus_head: buff.or("damage_bonus_head", 2.0),
        bonus_body: buff.or("damage_bonus_body", 1.0),
        drain_every: Duration::from_secs_f64(every),
        drain: buff.or("self_damage_per_tick", 5.0),
        drains: ((secs as f32 / every as f32).ceil() as u32).saturating_sub(1),
        drain_kills: buff.flag("self_damage_lethal", false),
        heal_rate: healed / heal_secs,
        heal_most: if buff.flag("cap_healing", true) { buff.or("max_healing", f64::from(healed)) } else { f32::INFINITY },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards every match without own weapons: the shipped settings give the numbers the rules had.
    #[test]
    fn the_shipped_settings_give_the_known_numbers() {
        let t = GearTable::of(&serde_json::from_str(super::super::balance::ECHOCOMBAT_WEAPONS).unwrap());
        let secs = Duration::from_secs;
        let damage = |n: &str| t.guns.iter().find(|g| g.name == symbol(n)).unwrap().damage;
        assert_eq!(["assault", "rifle", "magnum", "smg", "chain", "rocket", "blaster"].map(damage), [9.0, 11.0, 45.0, 6.0, 7.0, 30.0, 2.0].map(Some));
        assert_eq!(t.rocket, RocketBlast { near: 1.0, far: 1.75, damage: 40.0, own_scale: 0.5, parts: Parts { head: 1.0, arm: 0.7, torso: 1.0, leg: 0.5, barrier: 2.0 } });
        let c = t.comet;
        assert_eq!((c.shot_min, c.shot_max, c.radius, c.charged_radius_ratio, c.damage, c.charged_damage, c.least_damage, c.parts.barrier), (30.0, 60.0, 0.6, 1.5, 7.0, 21.0, 1.0, 0.0));
        assert_eq!((t.det_radius, t.det_parts.barrier), (None, 2.153_846_3));
        assert_eq!(t.cooldowns, Cooldowns { det: secs(35), stun: secs(35), dot: secs(30), drone: secs(30), arc: secs(25), burst: secs(30), loc: secs(35) });
        assert_eq!((t.drone_life, t.drone_health, t.dot_life, t.dot_radius, t.dot_damage), (secs(20), 70.0, secs(11), 2.5, 4.0));
        assert_eq!((t.stun_secs, t.stun_radius, t.stun_growth_secs, t.stun_growth_exponent, t.burst_heal, t.burst_radius), (1.75, 1.0, 0.5, 3.0, 50.0, 3.5));
        assert_eq!(t.arc, ArcMine { detect_radius: 3.5, radius: 4.5, chain_radius: 4.0, detect_delay: secs(1), chain_delay: Duration::from_millis(1250), stun_secs: 2.0 });
        let o = t.overcharge;
        assert_eq!((o.lasts, o.cheat_death, o.bonus_head, o.bonus_body, o.drain_every, o.drain, o.drains, o.drain_kills), (secs(10), Duration::from_millis(6500), 2.5, 1.5, secs(1), 5.0, 9, false));
        assert_eq!((o.heal_rate, o.heal_most), (0.3, 3.0));
        assert_eq!(t.phase, PhaseShift { secs: 10.0, no_shots: true, no_blasts: true, no_stuns: true, off_objective: true });
        assert_eq!((t.matrix_secs, t.matrix_heal, t.matrix_radius, t.matrix_self), (12.0, 114.0, 8.0, 1.0));
        assert_eq!((t.point_charge, t.point_radius, t.point_stun_secs, t.veil_secs), (Duration::from_millis(1250), 2.5, 1.25, 8.0));
        let heat = t.heat_of(11.0);
        assert_eq!((heat.per_shot, heat.cooling, heat.overheat_venting, heat.venting, heat.delay), (0.01375, 0.2, 0.4, 0.6, secs(1)));
    }
}
