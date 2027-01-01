//! `scripts.values` (F 10.2): the values on the map's components that scripts and the server's rules go by.

use crate::read::*;
use crate::scripts::{SetValue, set_value};
use crate::{Code, limits, name_hash};
use serde_json::Value;
use std::collections::hash_map::Entry;
use std::collections::HashMap;

/// A field of a component that this server has a use for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Field {
    BlastNear,
    BlastFar,
    BlastNearDamage,
    BlastFarDamage,
    BlastFalloff,
    BlastOwnerFactor,
    BlastFlags,
    /// The teams an object belongs to, a bit for each.
    Team,
    PlainTeam,
    Tags,
    PlainTags,
    MaxHealth,
    MaxShield,
    RegenDelay,
    RegenDuration,
    GunType,
    /// The player's slot it belongs to, whether it comes to him, and its bullet's object.
    GunSlot,
    GunComes,
    GunBullet,
    SoundDistance,
    Mass,
    Priority,
    ConstraintOffset,
    TransformShapes,
    ConstraintFlags,
    LineFlags,
    LineStart,
    LineEnd,
    LineProgress,
    SpawnFlags,
    SpawnId,
    BodyFlags,
    /// What kinds of body it is, a bit for each, and which kinds go through it.
    BodyType,
    Exclusions,
    CentreOfMass,
    BoxLow,
    BoxHigh,
    BubbleHeal,
    BubbleDuration,
    BubbleRadius,
    BubbleOwnFactor,
    SensorStays,
    SensorNear,
    SensorFar,
    SensorGrows,
    SocketLinked,
    SocketFreed,
    PlugLinked,
    PlugFreed,
    NetSocket,
    NetPlug,
    Output,
    TrackStart,
    TrackNext,
    TrackFlags,
    AliasOf,
    /// 0x10: it comes loose when what it hangs on is switched off.
    TransformFlags,
    TurretRange,
    /// Seconds between two shots.
    TurretRate,
    TurretDamage,
    /// The object it shoots.
    TurretBullet,
    BulletFlies,
    BulletLasts,
}

#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Int,
    Real,
    Symbol,
    Symbols,
    Vector,
}

impl Holds {
    fn shown(self) -> &'static str {
        match self {
            Holds::Int => "a value of the kind i",
            Holds::Real => "a value of the kind r",
            Holds::Symbol => "a value of the kind s",
            Holds::Symbols => "a list of values of the kind s",
            Holds::Vector => "a value of the kind v",
        }
    }
}

/// The component's type as scripts name it, its field's name in the game, and what that holds.
const FIELDS: &[(Field, &str, &str, Holds)] = &[
    (Field::BlastNear, "R14NetExplosion", "neardamageradius", Holds::Real),
    (Field::BlastFar, "R14NetExplosion", "fardamageradius", Holds::Real),
    (Field::BlastNearDamage, "R14NetExplosion", "neardamage", Holds::Real),
    (Field::BlastFarDamage, "R14NetExplosion", "fardamage", Holds::Real),
    (Field::BlastFalloff, "R14NetExplosion", "damagefalloffexponent", Holds::Real),
    (Field::BlastOwnerFactor, "R14NetExplosion", "ownerdamagemodifier", Holds::Real),
    (Field::BlastFlags, "R14NetExplosion", "component_flags", Holds::Int),
    (Field::Team, "R15Team", "teammembership", Holds::Int),
    (Field::PlainTeam, "team", "teammembership", Holds::Int),
    (Field::Tags, "R14Tag", "tags", Holds::Symbols),
    (Field::PlainTags, "tag", "tags", Holds::Symbols),
    (Field::MaxHealth, "R14NetDamageable", "maxhealth", Holds::Real),
    (Field::MaxShield, "R14NetDamageable", "maxshield", Holds::Real),
    (Field::RegenDelay, "R14NetDamageable", "regenstartdelaytime", Holds::Real),
    (Field::RegenDuration, "R14NetDamageable", "fullregenduration", Holds::Real),
    (Field::GunType, "R14NetGun", "type", Holds::Symbol),
    (Field::GunSlot, "R14NetGun", "ownerslot", Holds::Int),
    (Field::GunComes, "R14NetGun", "attachgunonplayerjoin", Holds::Int),
    (Field::GunBullet, "R14NetGun", "bulletinstance", Holds::Symbol),
    (Field::SoundDistance, "AmbientSound", "loddistance", Holds::Real),
    (Field::Mass, "ncaPhysics", "initmass", Holds::Real),
    (Field::Priority, "ncaPhysics", "initpriority", Holds::Real),
    (Field::ConstraintOffset, "R14PositionConstraint", "parenttochildoffset", Holds::Vector),
    (Field::TransformShapes, "ncaModel", "transformshapes", Holds::Int),
    (Field::ConstraintFlags, "R14PositionConstraint", "component_flags", Holds::Int),
    (Field::LineFlags, "R14LinearPositionConstraint", "component_flags", Holds::Int),
    (Field::LineStart, "R14LinearPositionConstraint", "startposition", Holds::Vector),
    (Field::LineEnd, "R14LinearPositionConstraint", "endposition", Holds::Vector),
    (Field::LineProgress, "R14LinearPositionConstraint", "startprogress", Holds::Real),
    (Field::SpawnFlags, "R14SpawnPoint", "component_flags", Holds::Int),
    (Field::SpawnId, "R14SpawnPoint", "id", Holds::Int),
    (Field::BodyFlags, "ncaPhysics", "bodyflags", Holds::Int),
    (Field::BodyType, "ncaPhysics", "bodytype", Holds::Int),
    (Field::Exclusions, "ncaPhysics", "exclusionflags", Holds::Int),
    (Field::CentreOfMass, "ncaPhysics", "centerofmass", Holds::Vector),
    (Field::BoxLow, "ncaPhysics", "boxlow", Holds::Vector),
    (Field::BoxHigh, "ncaPhysics", "boxhigh", Holds::Vector),
    (Field::BubbleHeal, "R14NetHealBubble", "healamount", Holds::Real),
    (Field::BubbleDuration, "R14NetHealBubble", "duration", Holds::Real),
    (Field::BubbleRadius, "R14NetHealBubble", "radius", Holds::Real),
    (Field::BubbleOwnFactor, "R14NetHealBubble", "selfhealmultiplier", Holds::Real),
    (Field::SensorStays, "R14NetSensor", "persistent", Holds::Int),
    (Field::SensorNear, "R14NetSensor", "minradius", Holds::Real),
    (Field::SensorFar, "R14NetSensor", "maxradius", Holds::Real),
    (Field::SensorGrows, "R14NetSensor", "growthduration", Holds::Real),
    (Field::SocketLinked, "R14Socket", "linkevent", Holds::Symbol),
    (Field::SocketFreed, "R14Socket", "unlinkevent", Holds::Symbol),
    (Field::PlugLinked, "R14SocketPlug", "linkevent", Holds::Symbol),
    (Field::PlugFreed, "R14SocketPlug", "unlinkevent", Holds::Symbol),
    (Field::NetSocket, "R14NetSocket", "linkevent", Holds::Symbol),
    (Field::NetPlug, "R14NetSocketPlug", "linkevent", Holds::Symbol),
    (Field::Output, "output", "value", Holds::Real),
    (Field::TrackStart, "R15NetTrackMover", "starttrackpoint", Holds::Symbol),
    (Field::TrackNext, "R15TrackPoint", "nexttrack", Holds::Symbol),
    (Field::TrackFlags, "R15TrackPoint", "flags", Holds::Int),
    (Field::AliasOf, "ncaActorAlias", "aliasedactor", Holds::Symbol),
    (Field::TransformFlags, "ncaTransform", "component_flags", Holds::Int),
    (Field::TurretRange, "R15NetAutoTarget", "maxtargetdistance", Holds::Real),
    (Field::TurretRate, "R15NetAutoTarget", "firerate", Holds::Real),
    (Field::TurretDamage, "R15NetAutoTarget", "damage", Holds::Real),
    (Field::TurretBullet, "R15NetAutoTarget", "bulletinstance", Holds::Symbol),
    (Field::BulletFlies, "R14NetBullet", "distance", Holds::Real),
    (Field::BulletLasts, "R14NetBullet", "lifetime", Holds::Real),
];

#[derive(Debug, Default)]
pub struct Values {
    /// By object, the component's own name and the field.
    held: HashMap<(u64, u64, Field), Box<[SetValue]>>,
    /// The component a question means that names none: the object's first with such a field, whether the file has its
    /// value or not.
    first: HashMap<(u64, Field), u64>,
}

impl Values {
    /// Empty: the file says nothing. `component`: its own name; None is the object's first of that kind.
    pub fn list(&self, object: u64, component: Option<u64>, field: Field) -> &[SetValue] {
        let component = component.or_else(|| self.first.get(&(object, field)).copied());
        component.and_then(|name| self.held.get(&(object, name, field))).map_or(&[], |values| values)
    }

    pub fn one(&self, object: u64, component: Option<u64>, field: Field) -> Option<&SetValue> {
        self.list(object, component, field).first()
    }

    /// Whether the object has a component of the kind this field belongs to, with or without a value.
    pub fn has(&self, object: u64, field: Field) -> bool {
        self.first.contains_key(&(object, field))
    }

    /// Every object's value of this field, and the object.
    pub fn all(&self, field: Field) -> impl Iterator<Item = (u64, &[SetValue])> {
        self.held.iter().filter(move |(key, _)| key.2 == field).map(|(key, values)| (key.0, &**values))
    }

    /// Every component with this field: its object, its own name and the value.
    pub fn parts(&self, field: Field) -> impl Iterator<Item = (u64, u64, &SetValue)> {
        self.held.iter().filter(move |(key, _)| key.2 == field).filter_map(|(key, values)| Some((key.0, key.1, values.first()?)))
    }

    fn put(&mut self, object: u64, component: u64, field: Field, values: Vec<SetValue>) {
        self.held.insert((object, component, field), values.into());
    }
}

struct Row {
    object: u64,
    component: u64,
    name: u64,
    fields: Vec<(Field, Vec<SetValue>)>,
    /// How many values the file has here, those nobody uses among them.
    count: usize,
}

pub fn read(r: &mut Reader, v: &Value, at: &At) -> Values {
    let keys: HashMap<u64, &str> = FIELDS.iter().map(|f| (name_hash(f.1), f.1)).collect();
    let row = |r: &mut Reader, v: &Value, at: &At| {
        let o = r.object(v, at, &["object", "type", "name", "fields"]);
        let component = r.required(&o, "type", hash);
        let known = keys.get(&component).copied();
        if known.is_none() {
            r.unused(&at.field("type"), &format!("{component:016x}"), "a component this server has no use for, ignored");
        }
        let (fields, count) = r.required(&o, "fields", |r, v, at| fields(r, v, at, known));
        Row { object: r.required(&o, "object", hash), component, name: r.required(&o, "name", hash), fields, count }
    };
    let rows = list(0, limits::VALUE_ROWS, row)(r, v, at);
    if rows.iter().map(|row| row.count).sum::<usize>() > limits::VALUES {
        r.problem(Code::TooBig, at, format!("over {} values in all", limits::VALUES));
    }
    let mut values = Values::default();
    let mut seen = HashMap::new();
    for (i, row) in rows.into_iter().enumerate() {
        match seen.entry((row.object, row.component, row.name)) {
            Entry::Occupied(before) => r.problem(Code::Twice, &at.item(i), format!("the same component as in row {}", before.get())),
            Entry::Vacant(free) => {
                free.insert(i);
                for field in FIELDS.iter().filter(|f| keys.get(&row.component) == Some(&f.1)) {
                    values.first.entry((row.object, field.0)).or_insert(row.name);
                }
                for (field, held) in row.fields {
                    values.put(row.object, row.name, field, held);
                }
            }
        }
    }
    values
}

/// The fields this server knows of a component of the type `known`, and how many values stand there.
fn fields(r: &mut Reader, v: &Value, at: &At, known: Option<&str>) -> (Vec<(Field, Vec<SetValue>)>, usize) {
    let Some(fields) = v.as_object().filter(|o| (1..=limits::VALUE_FIELDS).contains(&o.len())) else {
        let code = if v.as_object().is_some_and(|o| !o.is_empty()) { Code::TooBig } else { Code::BadValue };
        r.problem(code, at, format!("must be an object with 1 to {} fields", limits::VALUE_FIELDS));
        return Default::default();
    };
    let mut count = 0;
    let mut read = Vec::new();
    for (name, v) in fields {
        let at = &at.field(name);
        let several = v.as_array().map(Vec::len);
        count += several.unwrap_or(1);
        if several.is_some_and(|n| n > limits::VALUES_OF_A_FIELD) {
            r.problem(Code::TooBig, at, format!("over {} values", limits::VALUES_OF_A_FIELD));
            continue;
        }
        let Some(component) = known else { continue };
        let Some((field, .., holds)) = FIELDS.iter().find(|f| f.1 == component && f.2 == name) else {
            r.unused(at, &format!("{component}.{name}"), "a field this server has no use for, ignored");
            continue;
        };
        if several.is_some() != (*holds == Holds::Symbols) {
            r.bad(at, format!("must be {}", holds.shown()));
            continue;
        }
        let values = if several.is_some() { list(0, limits::VALUES_OF_A_FIELD, set_value)(r, v, at) } else { vec![set_value(r, v, at)] };
        let fits = |value: &SetValue| match value {
            SetValue::Int(_) => *holds == Holds::Int,
            SetValue::Real(_) => *holds == Holds::Real,
            SetValue::Symbol(_) => matches!(holds, Holds::Symbol | Holds::Symbols),
            SetValue::Vector(_) => *holds == Holds::Vector,
            // `set_value` has said what is wrong.
            SetValue::None => true,
            SetValue::Flag(_) | SetValue::Text(_) => false,
        };
        if !values.iter().all(fits) {
            r.bad(at, format!("must be {}", holds.shown()));
        }
        read.push((*field, values));
    }
    (read, count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OBJECT: &str = "00000000000000aa";

    fn row(ty: &str, name: u64, fields: Value) -> Value {
        json!({"object": OBJECT, "type": format!("{:016x}", name_hash(ty)), "name": format!("{name:016x}"), "fields": fields})
    }

    fn read_rows(rows: Vec<Value>) -> (Values, Reader) {
        let mut r = Reader::default();
        let values = read(&mut r, &rows.into(), &At::ROOT);
        (values, r)
    }

    /// Two components of one kind are two rows, and the first is the one meant when none is named, even if the editor
    /// couldn't read its value.
    #[test]
    fn values_are_found_by_component_or_as_the_first() {
        let tags = json!({"tags": [{"s": "0000000000000001"}, {"s": "0000000000000002"}]});
        let rows = vec![
            row("R14NetExplosion", 1, json!({"neardamage": {"r": 40}})),
            row("R14NetExplosion", 2, json!({"neardamage": {"r": 5}, "fardamage": {"r": 3}})),
            row("R14Tag", 3, tags),
        ];
        let (values, r) = read_rows(rows);
        assert_eq!((r.problems.len(), r.warnings.len()), (0, 0));
        let one = |component, field| values.one(0xaa, component, field);
        assert_eq!(one(None, Field::BlastNearDamage), Some(&SetValue::Real(40.0)));
        assert_eq!(one(Some(2), Field::BlastNearDamage), Some(&SetValue::Real(5.0)));
        assert_eq!((one(None, Field::BlastFarDamage), one(Some(9), Field::BlastNearDamage)), (None, None));
        assert_eq!(values.list(0xaa, None, Field::Tags), [SetValue::Symbol(1), SetValue::Symbol(2)]);
        assert_eq!(values.all(Field::Tags).count(), 1);
    }

    /// A newer editor may write more than this server knows.
    #[test]
    fn what_is_unknown_is_left_out_with_a_warning() {
        let more = || json!({"neardamage": {"r": 40}, "glow": {"q": [1]}});
        let (values, r) = read_rows(vec![row("R14NetExplosion", 1, more()), row("R14NetExplosion", 2, more()), row("R99New", 3, more())]);
        assert_eq!((r.problems.len(), r.warnings.len()), (0, 2), "once for the field, once for the component");
        assert_eq!(values.one(0xaa, None, Field::BlastNearDamage), Some(&SetValue::Real(40.0)));
    }

    #[test]
    fn bad_rows_give_their_code() {
        let near = |n: usize| row("R14NetExplosion", n as u64, json!({"neardamage": {"r": 1}}));
        let tags = |n: usize| json!({"tags": vec![json!({"s": OBJECT}); n]});
        let fields: serde_json::Map<_, _> = (0..=limits::VALUE_FIELDS).map(|k| (format!("f{k}"), json!({"i": 1}))).collect();
        let cases = [
            ("too many rows", (0..=limits::VALUE_ROWS).map(near).collect(), Code::TooBig),
            ("too many values", (0..=limits::VALUES / 32).map(|k| row("R14Tag", k as u64, tags(32))).collect(), Code::TooBig),
            ("too many tags", vec![row("R14Tag", 1, tags(33))], Code::TooBig),
            ("too many fields", vec![row("R14Tag", 1, fields.into())], Code::TooBig),
            ("no field", vec![row("R14Tag", 1, json!({}))], Code::BadValue),
            ("a whole number for a real one", vec![row("R14NetExplosion", 1, json!({"neardamage": {"i": 40}}))], Code::BadValue),
            ("no value", vec![row("R14NetExplosion", 1, json!({"neardamage": 40}))], Code::BadValue),
            ("one tag instead of a list", vec![row("R14Tag", 1, json!({"tags": {"s": OBJECT}}))], Code::BadValue),
            ("a list instead of one number", vec![row("R14NetExplosion", 1, json!({"neardamage": [{"r": 1}]}))], Code::BadValue),
            ("one component twice", vec![near(1), near(1)], Code::Twice),
        ];
        for (what, rows, code) in cases {
            let (_, r) = read_rows(rows);
            assert_eq!(r.problems.first().map(|p| p.code), Some(code), "{what}");
        }
    }

    /// The editor writes these keys as numbers. A type spelled wrong here would never be found in a file.
    #[test]
    fn components_have_the_keys_scripts_use() {
        let keys = [
            (Field::BlastNear, 0xb30a_3d5c_7e4e_35dc),
            (Field::Team, 0x2fc5_deca_4a71_5687),
            (Field::PlainTeam, 0xc8c3_3e48_2e76_1fbd),
            (Field::Tags, 0x41d2_d56c_4e37_0619),
            (Field::PlainTags, 0xc8e8_d0b1_a884_e3ed),
            (Field::MaxHealth, 0xc9dc_08cf_c2f5_920f),
            (Field::GunType, 0x7a80_4a0a_9b2f_5386),
            (Field::SoundDistance, 0x6089_664c_2c9e_dd3c),
            (Field::Mass, 0x5b8c_c538_e22a_d937),
            (Field::ConstraintOffset, 0xd570_3987_9ced_efc4),
            (Field::TransformShapes, 0x38ee_951a_26fb_816a),
            (Field::TurretRange, 0x48cf_074c_4789_1a54),
            (Field::BulletFlies, 0x4803_7cde_0e07_c1b2),
        ];
        for (field, key) in keys {
            let component = FIELDS.iter().find(|f| f.0 == field).unwrap().1;
            assert_eq!(name_hash(component), key, "{field:?}");
        }
    }
}
