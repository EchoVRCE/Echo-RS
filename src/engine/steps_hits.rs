//! Questions about the last hit on something that takes damage, and how it takes it. In the original the server works the
//! hits out and keeps the last one. (See `scripts` for how these files work.)

use echo_script::{Call, HostStep, Value};
use echo_server_map::Field;

use super::steps_damage::{broken_or_not, life, most_health, most_shield};
use super::steps_objects::{four, numbers, own_if_unset};
use super::steps_players::player_input;
use super::steps_values::{part, real_of};
use super::*;
use crate::engine::gear::{LastHit, ScriptLife};

const PART: &[&str] = &["actor", "component"];
const PROPERTIES: &str = "R15NetDamageablePropertiesExpression";

pub fn steps() -> Vec<HostStep<Session>> {
    let mut rows = vec![
        HostStep::ask("R15NetDamageableLastHitBodyPartExpression", "output", PART, |s, c| Value::Int(last_hit(s, c).part as i32)),
        HostStep::ask(PROPERTIES, "maxhealth", PART, |s, c| Value::Real(broken_or_not(s, c).map_or_else(|| most_health(s, c), |(_, max)| max))),
        HostStep::ask(PROPERTIES, "maxshield", PART, |s, c| Value::Real(most_shield(s, c))),
        HostStep::ask(PROPERTIES, "regenstartdelaytime", PART, |s, c| Value::Real(regrows(s, c, ScriptLife::REGEN_DELAY, Field::RegenDelay))),
        HostStep::ask(PROPERTIES, "fullregenduration", PART, |s, c| Value::Real(regrows(s, c, ScriptLife::REGEN_SECS, Field::RegenDuration))),
        HostStep::ask(PROPERTIES, "hashumanbodyparts", PART, |s, c| Value::Flag(player_input(s, c, 0).is_some())),
    ];
    // Only players and breakables take damage here, and nobody who is dead. The other two are about what players' games show.
    let no = ["takesdamageafterdeath", "doesntabsorbdamage", "haslocalhealth", "hasdamagenumbers"];
    rows.extend(no.map(|output| HostStep::ask(PROPERTIES, output, PART, |_, _| Value::Flag(false))));
    rows.extend(numbers!("R15NetDamageableHitInfoExpression", "position", PART, |s: &mut Session, c: &Call| last_hit(s, c).at));
    rows.extend(numbers!("R15NetDamageableHitInfoExpression", "velocity", PART, |s: &mut Session, c: &Call| last_hit(s, c).along));
    rows
}

fn last_hit(s: &mut Session, c: &Call) -> LastHit {
    life(s, c).map(|l| l.hit).unwrap_or_default()
}

/// A player's shield comes back as this server has it; an object's as its level says.
fn regrows(s: &mut Session, c: &Call, of_players: f32, field: Field) -> f32 {
    if player_input(s, c, 0).is_some() {
        return of_players;
    }
    real_of(s, own_if_unset(c, 0), part(c, 1), field).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::super::steps_players::tests::{actor, answers, match_with, run};
    use super::*;

    #[test]
    fn the_last_hit_can_be_asked_for() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let on = format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, actor(0));
        let part = ("R15NetDamageableLastHitBodyPartExpression", "int output", &*on);
        assert_eq!(answers(&mut s, &[part]), [Value::Int(0)]);
        let hit = format!(r#"{{"actor": {{"s": "{:016x}"}}, "bodypart": {{"i": 5}}, "damageamount": {{"r": 10.0}}}}"#, actor(0));
        run(&mut s, "R15NetDamageableDealDamageNode", &hit);
        assert_eq!(answers(&mut s, &[part, (PROPERTIES, "real fullregenduration", &on)]), [Value::Int(5), Value::Real(1.5)]);
        let of = [
            (PROPERTIES, "maxhealth", &*on),
            (PROPERTIES, "real regenstartdelaytime", &on),
            (PROPERTIES, "hashumanbodyparts", &on),
            (PROPERTIES, "takesdamageafterdeath", &on),
        ];
        let expected = [Value::Real(ScriptLife::MAX_HEALTH), Value::Real(ScriptLife::REGEN_DELAY), Value::Flag(true), Value::Flag(false)];
        assert_eq!(answers(&mut s, &of), expected);
    }

    #[test]
    fn a_shot_leaves_its_place_and_way() {
        let mut s = match_with(&[(0, TEAM_BLUE)]);
        let addr = s.slot_addr[0].unwrap();
        s.gear.hurt_for_test(addr, 3, [1.0, 2.0, 3.0], [0.0, 0.0, -1.0]);
        let on = format!(r#"{{"actor": {{"s": "{:016x}"}}}}"#, actor(0));
        let info = "R15NetDamageableHitInfoExpression";
        assert_eq!(answers(&mut s, &[(info, "real position.y", &on), (info, "real velocity.z", &on)]), [Value::Real(2.0), Value::Real(-1.0)]);
    }
}
