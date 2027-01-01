//! Steps about weapons and gear. (See `scripts` for how these files work.)
//!
//! What a player wears is his game's last equipment message, 56 bytes: `[user id u32][0][gun][tac mod][ordnance][gun
//! arm u32]...`, with a symbol of 8 bytes for each piece. A game takes one about its own player from the server too
//! (read in the original, not yet seen in play), and **writes the new gear into the player's profile**. So whatever a
//! script gives is a loan: his own choice comes back when the match is over.

use echo_script::{Act, Call, Event, HostStep, Value, symbol};
use echo_server_map::{Field, SetValue};

use super::steps_players::{self, User, player_input};
use super::*;
use crate::engine::balance;
use crate::engine::gear::{self, Blast};

/// The most explosions a map's scripts may set numbers for, and the largest number: enough for any level.
const MOST_BLASTS: usize = 1024;
const MOST: f32 = 10_000.0;
const OF_BLAST: &[&str] = &["actor", "arg1", "component"];

/// What the steps call the pieces (`type`), and the list of the balance settings each is from.
const PIECES: [(u64, &str); 3] = [(symbol("weapon"), "weapons"), (symbol("ability"), "tacmods"), (symbol("grenade"), "ordnances")];
const ARM: usize = 3;

/// Gun, tac mod and ordnance, then the gun's arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kit([u64; 4]);

impl Kit {
    const LEN: usize = 56;

    fn of(body: &[u8]) -> Option<Kit> {
        let part = |at: usize, len: usize| {
            let mut bytes = [0; 8];
            bytes[..len].copy_from_slice(&body[at..at + len]);
            u64::from_le_bytes(bytes)
        };
        (body.len() == Kit::LEN).then(|| Kit([part(8, 8), part(16, 8), part(24, 8), part(32, 4)]))
    }

    fn write(self, body: &mut [u8]) {
        for (piece, to) in self.0.iter().zip(body[8..32].chunks_exact_mut(8)) {
            to.copy_from_slice(&piece.to_le_bytes());
        }
        body[32..36].copy_from_slice(&self.0[ARM].to_le_bytes()[..4]);
    }
}

#[derive(Clone, Copy)]
struct Loan {
    user: u32,
    own: Kit,
    given: Kit,
}

#[derive(Default)]
pub struct State {
    /// The scripts' frame `kits` was read in. Only maps that ask have it read.
    read_in: u64,
    kits: [Option<Kit>; MAX_SLOTS],
    loans: Vec<Loan>,
    /// Explosions by object and part whose numbers scripts changed. The others have those of the map file.
    blasts: HashMap<(u64, u64), Blast>,
    /// How many players the last query found in each one's reach.
    reached: HashMap<(u64, u64), i32>,
    /// Explosions that went off without a damage or a stun, named in the log once each.
    duds: Vec<(u64, u64)>,
}

pub fn steps() -> Vec<HostStep<Session>> {
    vec![
        HostStep::ask("R15NetPlayerEquipmentWeaponSlotExpression", "output", &["actor", "component"], |s, c| worn(s, c, 0, 0)),
        HostStep::ask("R15NetPlayerEquipmentAbilitySlotExpression", "output", &["actor", "component"], |s, c| worn(s, c, 0, 1)),
        HostStep::ask("R15NetPlayerEquipmentGrenadeSlotExpression", "output", &["actor", "component"], |s, c| worn(s, c, 0, 2)),
        HostStep::ask("R15NetPlayerEquipmentWeaponArmExpression", "output", &["actor", "component"], |s, c| worn(s, c, 0, ARM)),
        HostStep::ask("R15NetPlayerEquipmentLookupExpression", "item", &["actor", "component", "type"], |s, c| worn_piece(s, c, 0, 2)),
        HostStep::ask("R15NetPlayerEquipmentLookupFromUserIDExpression", "item", &["type", "userid"], |s, c| worn_piece(s, c, 1, 0)),
        HostStep::ask("R15NetPlayerEquipmentLookupFromUserIDExpression", "arm", &["type", "userid"], |s, c| worn(s, c, 1, ARM)),
        HostStep::act("R15NetPlayerSetEquipmentNode", &["actor", "componentname", "item", "type"], |s, c| match piece(c.symbol(3)) {
            Some(piece) => give(s, c, piece, c.symbol(2)),
            None => Act::Done,
        })
        .price(1),
        HostStep::act("R15NetPlayerEquipmentSetWeaponSlotNode", &["actor", "arg1", "component"], |s, c| give(s, c, 0, c.symbol(1))).price(1),
        HostStep::act("R15NetPlayerEquipmentSetAbilitySlotNode", &["actor", "arg1", "component"], |s, c| give(s, c, 1, c.symbol(1))).price(1),
        HostStep::act("R15NetPlayerEquipmentSetGrenadeSlotNode", &["actor", "arg1", "component"], |s, c| give(s, c, 2, c.symbol(1))).price(1),
        HostStep::act("R15NetPlayerEquipmentSetWeaponArmNode", &["actor", "arg1", "component"], |s, c| give(s, c, ARM, c.int(1) as u64)).price(1),
        HostStep::act("R15NetExplosionSetNearDamageRadiusNode", OF_BLAST, |s, c| set_blast(s, c, |b| b.near = amount(c))),
        HostStep::act("R15NetExplosionSetFarDamageRadiusNode", OF_BLAST, |s, c| set_blast(s, c, |b| b.far = amount(c))),
        HostStep::act("R15NetExplosionSetNearDamageNode", OF_BLAST, |s, c| set_blast(s, c, |b| b.near_damage = amount(c))),
        HostStep::act("R15NetExplosionSetFarDamageNode", OF_BLAST, |s, c| set_blast(s, c, |b| b.far_damage = amount(c))),
        HostStep::act("R15NetExplosionSetDamageFalloffExponentNode", OF_BLAST, |s, c| set_blast(s, c, |b| b.falloff = amount(c))),
        HostStep::act("R15NetExplosionSetUseOcclusionNode", OF_BLAST, |s, c| set_blast(s, c, |b| b.through_walls = !c.flag(1))),
        // It has no owner here, whom this would spare.
        HostStep::act("R15NetExplosionSetOwnerDamageModifierNode", OF_BLAST, |_, _| Act::Done),
        // `arg2` and `arg3` count only in a player's game.
        HostStep::act("R15NetActivateExplosionNode", &["actor", "arg1", "component", "arg2", "arg3", "arg3.x", "arg3.y", "arg3.z"], explode).price(4),
        HostStep::act("R15NetQueryExplosionNode", &["actor", "component"], count_hits).price(4),
        HostStep::ask("R15NetExplosionExpression", "neardamageradius", &["actor", "component"], |s, c| Value::Real(blast(s, blast_key(c, 1)).near)),
        HostStep::ask("R15NetExplosionExpression", "targetcount", &["actor", "component"], |s, c| {
            Value::Int(s.scripts.state.weapons.reached.get(&blast_key(c, 1)).copied().unwrap_or(0))
        }),
    ]
}

/// `component_flags` of an explosion: it heals what it reaches.
const HEALS: i32 = 0x200;

/// The step's object and the part of it that explodes, which input `part` names.
fn blast_key(c: &Call, part: usize) -> (u64, u64) {
    (steps_objects::own_if_unset(c, 0), c.symbol(part))
}

fn blast(s: &Session, key: (u64, u64)) -> Blast {
    s.scripts.state.weapons.blasts.get(&key).copied().unwrap_or_else(|| blast_of_level(s, key))
}

fn blast_of_level(s: &Session, (object, part): (u64, u64)) -> Blast {
    let part = Some(part).filter(|part| !steps_objects::is_nobody(*part));
    let number = |field| steps_values::real_of(s, object, part, field).map(|x| x.max(0.0).min(MOST));
    // Healing isn't done here, and must not become damage.
    let heals = matches!(steps_values::value_of(s, object, part, Field::BlastFlags), Some(SetValue::Int(flags)) if flags & HEALS != 0);
    let damage = |field| number(field).filter(|_| !heals).unwrap_or(0.0);
    Blast {
        near: number(Field::BlastNear).unwrap_or(0.0),
        far: number(Field::BlastFar).unwrap_or(0.0),
        near_damage: damage(Field::BlastNearDamage),
        far_damage: damage(Field::BlastFarDamage),
        falloff: number(Field::BlastFalloff).unwrap_or(1.0),
        ..Blast::default()
    }
}

/// A radius or a damage.
fn amount(c: &Call) -> f32 {
    c.real(1).max(0.0).min(MOST)
}

fn set_blast(s: &mut Session, c: &Call, change: impl FnOnce(&mut Blast)) -> Act {
    let key = blast_key(c, 2);
    let before = blast(s, key);
    let blasts = &mut s.scripts.state.weapons.blasts;
    if blasts.len() >= MOST_BLASTS && !blasts.contains_key(&key) {
        return Act::Dropped;
    }
    change(blasts.entry(key).or_insert(before));
    Act::Done
}

/// At once, not at the next update as in native.
fn explode(s: &mut Session, c: &Call) -> Act {
    let (object, part) = blast_key(c, 2);
    let (blast, stun) = (blast(s, (object, part)), c.real(1).max(0.0).min(steps_damage::LONGEST_STUN));
    if s.scripts.silent {
        return Act::Done;
    }
    let mag = s.scripts.state.magazines.told_of(object);
    // `gear` sets these off itself, at the same moment: their damage must come once.
    if mag.is_some_and(|mag| gear::sets_off(mag.item)) {
        return Act::Done;
    }
    let at = match mag {
        Some(mag) => s.gear.magazine_at(&mag.id),
        None => Some(s.scripts.state.objects.place(object).at),
    };
    let Some(at) = at else { return Act::Done };
    let duds = &mut s.scripts.state.weapons.duds;
    if blast.near_damage <= 0.0 && stun <= 0.0 && duds.len() < 64 && !duds.contains(&(object, part)) {
        duds.push((object, part));
        warn!(script = c.script, object = format_args!("{object:016x}"), "an explosion without a damage goes off and hurts nobody: neither the map file nor a script gave it one, or it heals");
    }
    let (messages, hits) = s.gear.script_blast(object, part, at, &blast, stun);
    let Some(anyone) = s.slot_addr.iter().flatten().next().copied() else { return Act::Done };
    for message in messages {
        s.send_gear(anyone, message);
    }
    let event = if hits > 0 { symbol("delegate_PlayerHit") } else { symbol("delegate_NothingHit") };
    for _ in 0..hits.max(1) {
        s.tell_scripts(Event { module: part, ..Event::about(event, object) });
    }
    Act::Done
}

fn count_hits(s: &mut Session, c: &Call) -> Act {
    let key = blast_key(c, 1);
    let count = s.gear.script_blast_count(s.scripts.state.objects.place(key.0).at, &blast(s, key));
    let reached = &mut s.scripts.state.weapons.reached;
    if reached.len() >= MOST_BLASTS && !reached.contains_key(&key) {
        return Act::Dropped;
    }
    reached.insert(key, count as i32);
    Act::Done
}

/// What the engine raises, in its order, for each piece of a player's gear that isn't as in his message before.
const CHANGED: [(usize, u64); 3] = [(0, symbol("delegate_WeaponChanged")), (ARM, symbol("delegate_WeaponArmChanged")), (1, symbol("delegate_AbilityChanged"))];
const GEAR: u64 = symbol("R14NetPlayerEquipment");

impl Session {
    /// `body`: a player's equipment message, before it takes the place of his last one.
    pub(in crate::engine::session) fn tell_scripts_of_gear(&mut self, from: SocketAddr, body: &[u8]) {
        if !self.scripts.on {
            return;
        }
        let Some((p, now)) = self.peers.get(&from).zip(Kit::of(body)) else { return };
        let Some(slot) = p.slot else { return };
        let was = p.equipment.as_deref().and_then(Kit::of);
        let who = player_actor(slot, p.generation.unwrap_or(p.genidx));
        for (piece, event) in CHANGED {
            if was.is_none_or(|was| was.0[piece] != now.0[piece]) {
                self.tell_scripts(Event { module: GEAR, ..Event::about(event, who) });
            }
        }
    }
}

pub fn settled(s: &Session) -> bool {
    s.scripts.state.weapons.loans.is_empty()
}

pub fn before(_: &mut Session) {}

pub fn after(s: &mut Session) {
    if !s.scripts.state.weapons.loans.is_empty() && s.match_over() {
        give_back(s);
    }
}

/// The gun a player has chosen.
pub fn weapon_of(p: &Peer) -> Option<u64> {
    Some(Kit::of(p.equipment.as_deref()?)?.0[0])
}

fn piece(ty: u64) -> Option<usize> {
    PIECES.iter().position(|p| p.0 == ty)
}

fn worn_piece(s: &mut Session, c: &Call, who: usize, ty: usize) -> Value {
    piece(c.symbol(ty)).map_or(Value::Symbol(Event::NOBODY), |piece| worn(s, c, who, piece))
}

/// What the player in input `who` wears. All players' gear is read once in a frame, on the first question.
fn worn(s: &mut Session, c: &Call, who: usize, piece: usize) -> Value {
    let slot = player_input(s, c, who).map(|u| u.slot);
    if s.scripts.state.weapons.read_in != s.scripts.frames {
        let mut kits = [None; MAX_SLOTS];
        for (kit, addr) in kits.iter_mut().zip(&s.slot_addr) {
            *kit = addr.and_then(|a| Kit::of(s.peers.get(&a)?.equipment.as_deref()?));
        }
        let state = &mut s.scripts.state.weapons;
        (state.read_in, state.kits) = (s.scripts.frames, kits);
    }
    let kit = slot.and_then(|slot| s.scripts.state.weapons.kits.get(slot).copied().flatten());
    match kit {
        Some(kit) if piece == ARM => Value::Int(kit.0[ARM] as i32),
        Some(kit) => Value::Symbol(kit.0[piece]),
        None if piece == ARM => Value::Int(0),
        None => Value::Symbol(Event::NOBODY),
    }
}

/// Before a player's first spawn there is nothing to change yet, and once the match is over he has his own gear back.
fn give(s: &mut Session, c: &Call, piece: usize, item: u64) -> Act {
    let known = match PIECES.get(piece) {
        Some((_, list)) => balance::has_gear(list, item),
        None => item <= 1,
    };
    let Some(user) = player_input(s, c, 0).filter(|_| known && !s.scripts.silent && !s.match_over()) else {
        return Act::Done;
    };
    let Some((had, given)) = wear(s, user, |kit| kit.0[piece] = item) else { return Act::Done };
    let loans = &mut s.scripts.state.weapons.loans;
    match loans.iter_mut().find(|l| l.user == user.id) {
        Some(loan) => {
            // What he has changed himself since is his own.
            for k in (0..4).filter(|&k| had.0[k] != loan.given.0[k]) {
                loan.own.0[k] = had.0[k];
            }
            loan.given = given;
        }
        None => loans.push(Loan { user: user.id, own: had, given }),
    }
    Act::Done
}

/// Every player still here gets the gear of his own that the scripts replaced.
pub fn give_back(s: &mut Session) {
    for loan in std::mem::take(&mut s.scripts.state.weapons.loans) {
        if let Some(user) = steps_players::user_by_id(s, loan.user) {
            wear(s, user, |kit| {
                for k in 0..4 {
                    if kit.0[k] == loan.given.0[k] {
                        kit.0[k] = loan.own.0[k];
                    }
                }
            });
        }
    }
}

/// Changes what a player wears, for himself and for everybody. What he had and has, if that differs.
fn wear(s: &mut Session, user: User, change: impl FnOnce(&mut Kit)) -> Option<(Kit, Kit)> {
    let addr = s.slot_addr.get(user.slot).copied().flatten()?;
    let mut body = s.peers.get(&addr)?.equipment.clone()?;
    let had = Kit::of(&body)?;
    let mut kit = had;
    change(&mut kit);
    if kit == had {
        return None;
    }
    kit.write(&mut body);
    for p in s.peers.values_mut().filter(|p| p.stage == Stage::Joined && p.spawned() && !p.hides(Some(user.slot))) {
        p.t.queue_reliable(EQUIPMENT, &body);
    }
    s.gear.set_equipment(addr, &body);
    s.peers.get_mut(&addr)?.equipment = Some(body);
    s.scripts.state.weapons.read_in = 0;
    Some((had, kit))
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, match_with, run};
    use super::*;

    /// The steps only: whom an explosion hits is `gear`'s to test.
    #[test]
    fn an_explosion_is_set_and_goes_off() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        s.scripts.on = true;
        let (mine, part) = (0x51_u64, symbol("explosion"));
        let of = |rest: &str| format!(r#"{{"actor": {{"s": "{mine:016x}"}}, "component": {{"s": "{part:016x}"}}{rest}}}"#);
        run(&mut s, "R15NetExplosionSetNearDamageNode", &of(r#", "arg1": {"r": 40.0}"#));
        run(&mut s, "R15NetExplosionSetFarDamageRadiusNode", &of(r#", "arg1": {"r": 3.0}"#));
        run(&mut s, "R15NetExplosionSetFarDamageRadiusNode", &of(r#", "arg1": {"r": -1.0}"#));
        run(&mut s, "R15NetExplosionSetUseOcclusionNode", &of(r#", "arg1": {"b": false}"#));
        let set = s.scripts.state.weapons.blasts[&(mine, part)];
        assert_eq!((set.near_damage, set.far, set.through_walls), (40.0, 0.0, true));
        run(&mut s, "R15NetActivateExplosionNode", &of(""));
        let heard: Vec<_> = s.scripts.heard.iter().map(|e| (e.name, e.object, e.module)).collect();
        assert_eq!(heard, [(symbol("delegate_NothingHit"), mine, part)]);
        assert!(s.scripts.state.weapons.duds.is_empty());
        for _ in 0..2 {
            run(&mut s, "R15NetActivateExplosionNode", &format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, 0x52));
        }
        assert_eq!(s.scripts.state.weapons.duds, [(0x52, 0)], "one without numbers is named once");
    }

    /// Guards the names, the object and that only what changed is told.
    #[test]
    fn scripts_hear_which_gear_a_player_changed() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let from = s.slot_addr[0].unwrap();
        let wear = |s: &mut Session, kit| {
            let mut body = vec![0; Kit::LEN];
            Kit(kit).write(&mut body);
            s.on_equipment(from, &body);
            std::mem::take(&mut s.scripts.heard).iter().map(|e| (e.name, e.object, e.module)).collect::<Vec<_>>()
        };
        let told = |name: &str| (symbol(name), actor(0), symbol("R14NetPlayerEquipment"));
        let first = [symbol("assault"), symbol("heal"), symbol("det"), 1];
        assert!(wear(&mut s, first).is_empty(), "no script listens");
        s.scripts.on = true;
        assert!(wear(&mut s, first).is_empty(), "nothing changed");
        assert_eq!(wear(&mut s, [symbol("smg"), first[1], first[2], 1]), [told("delegate_WeaponChanged")]);
        assert_eq!(wear(&mut s, [symbol("smg"), symbol("wraith"), first[2], 0]), [told("delegate_WeaponArmChanged"), told("delegate_AbilityChanged")]);
    }

    #[test]
    fn a_gun_is_given_and_given_back() {
        let mut s = match_with(&[(0, TEAM_BLUE), (3, TEAM_ORANGE)]);
        let addr = |s: &Session, slot: usize| s.slot_addr[slot].unwrap();
        for slot in [0, 3] {
            let mut body = vec![0xff; Kit::LEN];
            body[..8].copy_from_slice(&(slot as u64).to_le_bytes());
            Kit([symbol("assault"), symbol("heal"), symbol("det"), 1]).write(&mut body);
            let a = addr(&s, slot);
            s.peers.get_mut(&a).unwrap().equipment = Some(body);
        }
        let set = |item: &str| {
            let (who, item, ty) = (actor(0), symbol(item), symbol("weapon"));
            format!(r#"{{"actor": {{"s": "{who:016x}"}}, "item": {{"s": "{item:016x}"}}, "type": {{"s": "{ty:016x}"}}}}"#)
        };
        run(&mut s, "R15NetPlayerSetEquipmentNode", &set("smg"));
        run(&mut s, "R15NetPlayerSetEquipmentNode", &set("no such gun"));
        for slot in [0, 3] {
            let sent: Vec<_> = s.peers[&addr(&s, slot)].t.queued_reliable.iter().filter(|m| m.0 == EQUIPMENT).collect();
            assert_eq!(sent.len(), 1, "to himself and to the other");
            assert_eq!(sent[0].1[..4], [0; 4]);
            assert_eq!(Kit::of(&sent[0].1), Some(Kit([symbol("smg"), symbol("heal"), symbol("det"), 1])));
        }
        // He picks another tac mod himself: that one stays.
        s.peers.get_mut(&addr(&s, 0)).unwrap().equipment.as_mut().unwrap()[16..24].copy_from_slice(&symbol("wraith").to_le_bytes());
        s.arena.phase = Phase::Over;
        after(&mut s);
        let body = s.peers[&addr(&s, 0)].equipment.clone().unwrap();
        assert_eq!(Kit::of(&body), Some(Kit([symbol("assault"), symbol("wraith"), symbol("det"), 1])));
    }

    #[test]
    fn a_script_sets_an_explosions_numbers() {
        type Read = fn(&Blast) -> f32;
        let steps: [(&str, Read); 3] = [
            ("R15NetExplosionSetNearDamageRadiusNode", |b| b.near),
            ("R15NetExplosionSetFarDamageNode", |b| b.far_damage),
            ("R15NetExplosionSetDamageFalloffExponentNode", |b| b.falloff),
        ];
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        for (k, (name, _)) in steps.iter().enumerate() {
            run(&mut s, name, &format!(r#"{{"actor": {{"s": "0000000000000123"}}, "component": {{"s": "0000000000000456"}}, "arg1": {{"r": {k}.5}}}}"#));
        }
        for (k, (name, read)) in steps.iter().enumerate() {
            assert_eq!(read(&blast(&s, (0x123, 0x456))), k as f32 + 0.5, "{name}");
        }
        super::super::steps_table::check_in(&mut s, &[("R15NetExplosionExpression", "neardamageradius", "actor:x123 component:x456", super::super::steps_table::Is::R(0.5))]);
    }

    #[test]
    fn a_script_gives_each_piece_of_gear() {
        use super::super::steps_table::{Is, check_in};
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let mut body = vec![0xff; Kit::LEN];
        body[..8].fill(0);
        Kit([symbol("assault"), symbol("heal"), symbol("det"), 1]).write(&mut body);
        let a = s.slot_addr[0].unwrap();
        s.peers.get_mut(&a).unwrap().equipment = Some(body);
        let who = actor(0);
        for (step, item) in [
            ("R15NetPlayerEquipmentSetWeaponSlotNode", format!(r#"{{"s": "{:016x}"}}"#, symbol("smg"))),
            ("R15NetPlayerEquipmentSetAbilitySlotNode", format!(r#"{{"s": "{:016x}"}}"#, symbol("wraith"))),
            ("R15NetPlayerEquipmentSetGrenadeSlotNode", format!(r#"{{"s": "{:016x}"}}"#, symbol("no such grenade"))),
            ("R15NetPlayerEquipmentSetWeaponArmNode", r#"{"i": 0}"#.into()),
        ] {
            run(&mut s, step, &format!(r#"{{"actor": {{"s": "{who:016x}"}}, "arg1": {item}}}"#));
        }
        check_in(&mut s, &[
            ("R15NetPlayerEquipmentWeaponSlotExpression", "output", "actor:@0", Is::S(symbol("smg"))),
            ("R15NetPlayerEquipmentAbilitySlotExpression", "output", "actor:@0", Is::S(symbol("wraith"))),
            ("R15NetPlayerEquipmentGrenadeSlotExpression", "output", "actor:@0", Is::S(symbol("det"))),
            ("R15NetPlayerEquipmentWeaponArmExpression", "output", "actor:@0", Is::I(0)),
            ("R15NetPlayerEquipmentLookupExpression", "item", "actor:@0 type:s=weapon", Is::S(symbol("smg"))),
            ("R15NetPlayerEquipmentLookupFromUserIDExpression", "item", "userid:x0 type:s=weapon", Is::S(symbol("smg"))),
            ("R15NetPlayerEquipmentLookupFromUserIDExpression", "arm", "userid:x0 type:s=weapon", Is::I(0)),
        ]);
    }
}
