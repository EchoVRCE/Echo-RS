//! The guns a combat level keeps for each player's slot (`R14NetGun`): whose they are and what scripts hear of it. The map
//! file says which slot a gun belongs to (`ownerslot`), whether it comes to its player (`attachgunonplayerjoin`) and what it
//! shoots (`bulletinstance`). Without them nothing is raised.

use echo_script::Value;
use echo_server_map::{Field, SetValue, Values};

use super::steps_elsewhere::{NO_NAME, NO_OBJECT};
use super::steps_objects::own_if_unset;
use super::steps_players::user_of;
use super::*;

const CONNECTED: u64 = symbol("delegate_OwnerConnected");
const DISCONNECTED: u64 = symbol("delegate_OwnerDisconnected");
const FIRED: u64 = symbol("delegate_Fired");
const BULLET: u64 = symbol("R14NetBullet");

#[derive(Clone, Copy)]
struct Gun {
    object: u64,
    part: u64,
    slot: usize,
    comes_to_player: bool,
    kind: Option<u64>,
    /// Only one whose shots a script listens to.
    bullet: Option<u64>,
}

#[derive(Default)]
pub struct State {
    guns: Vec<Gun>,
    /// The player each slot's guns are with.
    owners: [Option<u64>; MAX_SLOTS],
    shots_heard: bool,
    /// Who shot since the last frame, a bit for each slot.
    shot: u32,
}

impl State {
    pub fn of_file(values: &Values) -> State {
        let name = |object, part, field| match values.one(object, Some(part), field) {
            Some(SetValue::Symbol(name)) => Some(*name),
            _ => None,
        };
        let gun = |(object, part, slot): (u64, u64, &SetValue)| {
            let SetValue::Int(slot) = slot else { return None };
            let slot = usize::try_from(*slot).ok().filter(|slot| *slot < MAX_SLOTS)?;
            let comes_to_player = matches!(values.one(object, Some(part), Field::GunComes), Some(SetValue::Int(on)) if *on != 0);
            Some(Gun { object, part, slot, comes_to_player, kind: name(object, part, Field::GunType), bullet: name(object, part, Field::GunBullet) })
        };
        let mut guns: Vec<Gun> = values.parts(Field::GunSlot).filter_map(gun).collect();
        guns.sort_unstable_by_key(|g| (g.object, g.part));
        State { guns, ..State::default() }
    }

    fn owner(&self, object: u64) -> Option<u64> {
        let gun = self.guns.iter().find(|g| g.object == object)?;
        self.owners[gun.slot]
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    const PART: &[&str] = &["actor", "component"];
    vec![
        HostStep::ask("R15NetGunOwnerExpression", "output", PART, |s, c| {
            s.scripts.state.guns.owner(own_if_unset(c, 0)).map_or(NO_OBJECT, Value::Symbol)
        }),
        HostStep::ask("R15NetGunOwnerUserIdExpression", "output", PART, |s, c| {
            s.scripts.state.guns.owner(own_if_unset(c, 0)).map_or(NO_NAME, user_of)
        }),
    ]
}

/// Players shoot often: only what a script listens to is looked at later.
pub fn start(s: &mut Session) {
    let Some(map) = &s.scripts.map else { return };
    let guns = &mut s.scripts.state.guns;
    for gun in &mut guns.guns {
        gun.bullet = gun.bullet.filter(|bullet| map.runs_on(*bullet) && map.hears(&Event { module: BULLET, ..Event::about(FIRED, *bullet) }));
    }
    guns.shots_heard = guns.guns.iter().any(|g| g.bullet.is_some());
}

impl Session {
    pub(in crate::engine::session) fn tell_scripts_of_shot(&mut self, from: SocketAddr) {
        if !self.scripts.state.guns.shots_heard {
            return;
        }
        if let Some(slot) = self.peers.get(&from).and_then(|p| p.slot) {
            self.scripts.state.guns.shot |= 1 << slot;
        }
    }
}

/// Once a frame, so several shots of one player in it count once.
pub fn tell(s: &mut Session) {
    if s.scripts.state.guns.guns.is_empty() {
        return;
    }
    let shot = std::mem::take(&mut s.scripts.state.guns.shot);
    for slot in 0..MAX_SLOTS {
        let player = s.slot_addr[slot].and_then(|addr| s.peers.get(&addr)).filter(|p| p.told.is_some_and(|t| t.spawned()));
        let now = player.map(|p| player_actor(slot, p.generation.unwrap_or(p.genidx)));
        let weapon = player.filter(|_| shot >> slot & 1 == 1).and_then(steps_weapons::weapon_of);
        let guns = &mut s.scripts.state.guns;
        let was = std::mem::replace(&mut guns.owners[slot], now);
        if was == now && weapon.is_none() {
            continue;
        }
        let mut events = Vec::new();
        for gun in guns.guns.iter().filter(|g| g.slot == slot) {
            let of_gun = |name| Event { module: gun.part, ..Event::about(name, gun.object) };
            if was != now && was.is_some() {
                events.push(of_gun(DISCONNECTED));
            }
            if was != now && now.is_some() && gun.comes_to_player {
                events.push(of_gun(CONNECTED));
            }
            if let Some(bullet) = gun.bullet.filter(|_| weapon.is_some() && gun.kind == weapon) {
                events.push(Event { module: BULLET, ..Event::about(FIRED, bullet) });
            }
        }
        for event in events {
            s.tell_scripts(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_players::tests::actor;
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;

    /// Guards whose guns are told of, that one without the file's answer stays silent, and that a shot is told of only with
    /// the gun in hand.
    #[test]
    fn scripts_hear_whose_guns_they_are_and_that_they_fire() {
        const GUN: u64 = symbol("R14NetGun");
        let gun = |object: u64, slot: i32, comes: i32, kind: &str| {
            let of = |name: &str| format!("{:016x}", symbol(name));
            let fields = json!({"ownerslot": {"i": slot}, "attachgunonplayerjoin": {"i": comes}, "type": {"s": of(kind)}, "bulletinstance": {"s": of("bullet")}});
            row(object, "R14NetGun", "R14NetGun", fields)
        };
        let nobodys = row(5, "R14NetGun", "R14NetGun", json!({"type": {"s": format!("{:016x}", symbol("smg"))}}));
        let rows = json!([gun(1, 0, 1, "smg"), gun(2, 0, 0, "assault"), gun(3, 1, 1, "smg"), gun(4, 9, 1, "smg"), nobodys]);
        let mut s = match_with_values("guns", rows);
        let from = s.slot_addr[0].unwrap();
        s.peers.values_mut().for_each(|p| p.rep_ready = true);
        let told = |s: &mut Session| {
            script_events::before(s);
            let heard = std::mem::take(&mut s.scripts.heard);
            let ours = heard.iter().filter(|e| [CONNECTED, DISCONNECTED, FIRED].contains(&e.name));
            ours.map(|e| (e.name, e.object, e.module)).collect::<Vec<_>>()
        };
        assert_eq!(told(&mut s), [(CONNECTED, 1, GUN), (CONNECTED, 3, GUN)]);
        assert_eq!([1, 2, 3, 4, 5].map(|gun| s.scripts.state.guns.owner(gun)), [Some(actor(0)), Some(actor(0)), Some(actor(1)), None, None]);

        let mut equipment = vec![0; 56];
        equipment[8..16].copy_from_slice(&symbol("smg").to_le_bytes());
        s.peers.get_mut(&from).unwrap().equipment = Some(equipment);
        s.tell_scripts_of_shot(from);
        assert_eq!(s.scripts.state.guns.shot, 0, "no script listens");
        let guns = &mut s.scripts.state.guns;
        assert!(guns.guns.iter().all(|g| g.bullet.is_none()));
        guns.shots_heard = true;
        guns.guns.iter_mut().for_each(|g| g.bullet = Some(symbol("bullet")));
        s.tell_scripts_of_shot(from);
        s.tell_scripts_of_shot(from);
        assert_eq!(told(&mut s), [(FIRED, symbol("bullet"), BULLET)]);

        s.slot_addr[0] = None;
        assert_eq!(told(&mut s), [(DISCONNECTED, 1, GUN), (DISCONNECTED, 2, GUN)]);
    }
}
