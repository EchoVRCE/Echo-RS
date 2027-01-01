//! Steps about what holds an object in its place, and about its body: position constraints, spawn points, body types,
//! exclusion masks, body size, static or not, the box around it, and what lies in front of it. The map file says which
//! object has such a component (`scripts.values`). (See `scripts` for how these files work.)

use echo_script::{Act, Call, HostStep, Value};
use echo_server_map::{Field, SetValue, Values};

use super::steps_objects::objects::{self, Place, V3, off};
use super::steps_objects::{four, numbers, own_if_unset, slot_in};
use super::steps_values::{part, value_of};
use super::*;
use crate::engine::walls::doors::{Filter, box_around};

const PART: &[&str] = &["actor", "component"];
const SET_PARENT: &[&str] = &["actorname", "componentname", "parentactorname", "parentcomponentname"];
const LOCK: &[&str] = &["actor", "component", "arg1"];
const SPAWN: &[&str] = &["teamid", "teamslot"];
const SET_BODY_SIZE: &[&str] = &["actor", "physicscomponent", "scale"];
const PHYSICS: &[&str] = &["actor", "component", "space", "tfcomponent", "angvelrep"];
const FORWARD: &[&str] = &["actor", "component", "jointname", "targetactor", "targetcomponent", "targetjointname", "angle"];
/// From input 2 on: a kind of body for each bit.
const CHANGE_TYPE: &[&str] = &[
    "actorname",
    "componentname",
    "characterdriver",
    "prop",
    "player",
    "npc",
    "container",
    "socketableitem",
    "animated",
    "scannable",
    "scanningtool",
    "spore",
    "fury",
    "teamred",
    "teamblue",
    "ragdoll",
    "touchray",
    "bullet",
    "shield",
];
/// The same from input 3 on.
const SET_MASK: &[&str] = &[
    "actorname",
    "componentname",
    "enable",
    "componenttype",
    "characterdriver",
    "prop",
    "player",
    "npc",
    "container",
    "socketableitem",
    "animated",
    "scannable",
    "scanningtool",
    "spore",
    "fury",
    "teamred",
    "teamblue",
    "ragdoll",
    "touchray",
    "bullet",
    "shield",
];
const KINDS: usize = 17;

/// In `component_flags`: the component is off when the map is loaded.
const STARTS_OFF: i32 = 1;
/// In `bodyflags`.
const STATIC: i32 = 1 << 2;
const INTEGRATES: i32 = 1 << 11;

/// Closer than this (m) a held object is in its place.
const IN_PLACE: f32 = 1e-4;
/// What the game adds to a box on each side (m).
const BOX_MARGIN: f32 = 0.001;
/// Objects whose bodies scripts may change, at most.
const MOST_CHANGED: usize = 1024;
/// A spawn point's number is that of the slot, plus this for each team.
const A_TEAM: i32 = 100;
const TEAMS: std::ops::RangeInclusive<i32> = 0..=4;
const SLOTS: std::ops::RangeInclusive<i32> = 0..=15;

/// A constraint that holds an object under its parent.
struct Held {
    row: usize,
    actor: u64,
    component: u64,
    /// Where on a line it can be held. None: it is held at its offset.
    line: Option<[V3; 2]>,
    /// None: it isn't locked to its line.
    at: Option<V3>,
}

struct Spawn {
    id: i32,
    actor: u64,
    component: u64,
}

#[derive(Default)]
pub struct State {
    held: Vec<Held>,
    spawns: Vec<Spawn>,
    /// What scripts changed, by object.
    filters: HashMap<u64, Filter>,
    integrates: HashMap<u64, bool>,
    sizes: HashMap<u64, f32>,
    /// Fixed (yes) or loose (no).
    fixed: HashMap<u64, bool>,
    told: bool,
}

impl State {
    fn find(&self, actor: u64, component: Option<u64>, line: bool) -> Option<usize> {
        self.held.iter().position(|h| h.actor == actor && h.line.is_some() == line && component.is_none_or(|name| name == h.component))
    }

    /// No: scripts have changed too many.
    pub fn set_static(&mut self, object: u64, fixed: bool) -> bool {
        let fits = self.fixed.len() < MOST_CHANGED || self.fixed.contains_key(&object);
        if fits {
            self.fixed.insert(object, fixed);
        }
        fits
    }

    /// Where the object's position constraint holds it, seen from its parent.
    pub fn offset(&self, actor: u64, component: Option<u64>) -> Option<V3> {
        self.held.get(self.find(actor, component, false)?)?.at
    }

    pub fn set_offset(&mut self, actor: u64, component: Option<u64>, at: V3) {
        if at.iter().all(|x| x.is_finite())
            && let Some(held) = self.find(actor, component, false).and_then(|k| self.held.get_mut(k))
        {
            held.at = Some(at);
        }
    }

    pub fn set_integrates(&mut self, actor: u64, on: bool) {
        if self.integrates.len() < MOST_CHANGED || self.integrates.contains_key(&actor) {
            self.integrates.insert(actor, on);
        }
    }

    /// A body's mass grows with its size.
    pub fn mass_factor(&self, actor: u64) -> f32 {
        self.sizes.get(&actor).map_or(1.0, |size| size.powi(3))
    }
}

pub fn steps() -> Vec<HostStep<Session>> {
    const NOW: &str = "R15PositionConstraintCurrentParentToChildOffsetExpression";
    const BOX: &str = "PhysicsBoundingBoxExpression";
    let mut rows = vec![
        HostStep::act("R15PositionConstraintSetParentNode", SET_PARENT, set_parent),
        HostStep::act("R15LinearPositionConstraintLockToPosNode", LOCK, |s, c| lock(s, c, part(c, 1), Some(c.real(2)))),
        // These name the part a hand takes hold of. It belongs to the line of the same object.
        HostStep::act("R15LinearConstraintInteractLockToPosNode", LOCK, |s, c| lock(s, c, None, Some(c.real(2)))),
        HostStep::act("R15LinearConstraintInteractUnlockNode", PART, |s, c| lock(s, c, None, None)),
        HostStep::act(
            "R15MoveLinearConstraintTouchInteractNode",
            &["actorname", "componentname", "type", "alongaxis", "x", "y", "z", "warp"],
            move_along,
        ),
        HostStep::act("R15LinearPositionConstraintUnlockNode", PART, |s, c| lock(s, c, part(c, 1), None)),
        HostStep::act("R15NetChangePhysBodyTypeNode", CHANGE_TYPE, |s, c| {
            let kinds = kinds(c, 2);
            change_filter(s, own_if_unset(c, 0), |f| f.types |= kinds)
        }),
        HostStep::act("R15PhysicsEnableExclusionMaskNode", SET_MASK, |s, c| {
            let (on, kinds) = (c.flag(2), kinds(c, 4));
            change_filter(s, own_if_unset(c, 0), |f| f.excluded = if on { kinds } else { f.excluded & !kinds })
        }),
        HostStep::act("PhysicsSetScaleNode", SET_BODY_SIZE, set_body_size),
        HostStep::ask("PhysicsExpression", "isstatic", PHYSICS, |s, c| Value::Flag(is_static(s, own_if_unset(c, 0), part(c, 1)))),
        HostStep::ask("PhysicsExpression", "dynamic", PHYSICS, |s, c| Value::Flag(!is_static(s, own_if_unset(c, 0), part(c, 1)))),
        HostStep::ask("PhysicsExpression", "integrates", PHYSICS, |s, c| Value::Flag(integrates(s, own_if_unset(c, 0), part(c, 1)))),
        HostStep::ask("IsForwardExpression", "output", FORWARD, is_forward),
        HostStep::ask(NOW, "x", PART, |s, c| Value::Real(offset_now(s, c)[0])),
        HostStep::ask(NOW, "y", PART, |s, c| Value::Real(offset_now(s, c)[1])),
        HostStep::ask(NOW, "z", PART, |s, c| Value::Real(offset_now(s, c)[2])),
        HostStep::ask(BOX, "x", PART, |s, c| Value::Real(bounds(s, c).0[0])),
        HostStep::ask(BOX, "y", PART, |s, c| Value::Real(bounds(s, c).0[1])),
        HostStep::ask(BOX, "z", PART, |s, c| Value::Real(bounds(s, c).0[2])),
        HostStep::ask(BOX, "width", PART, |s, c| Value::Real(bounds(s, c).1[0])),
        HostStep::ask(BOX, "height", PART, |s, c| Value::Real(bounds(s, c).1[1])),
        HostStep::ask(BOX, "depth", PART, |s, c| Value::Real(bounds(s, c).1[2])),
        HostStep::ask(BOX, "volume", PART, |s, c| Value::Real(bounds(s, c).1.iter().product())),
        HostStep::ask(BOX, "surfacearea", PART, |s, c| {
            let [w, h, d] = bounds(s, c).1;
            Value::Real(2.0 * (w * h + h * d + d * w))
        }),
    ];
    rows.extend(numbers!("R15NetSpawnpointExpression", "pos", SPAWN, |s: &mut Session, c: &Call| spawn_point(s, c).at));
    rows.extend(numbers!("R15NetSpawnpointExpression", "rot", SPAWN, |s: &mut Session, c: &Call| spawn_point(s, c).turn, 0 "x", 1 "y", 2 "z", 3 "w"));
    rows.extend(numbers!("PhysicsExpression", "centerofmass", PHYSICS, |s: &mut Session, c: &Call| centre_of_mass(s, c)));
    rows.extend(numbers!("R15PositionConstraintCurrentParentToChildOffsetExpression", "output", PART, |s: &mut Session, c: &Call| offset_now(s, c)));
    rows.extend(numbers!("PhysicsBoundingBoxExpression", "center", PART, |s: &mut Session, c: &Call| bounds(s, c).0));
    rows
}

/// What the map file says about constraints, spawn points and bodies, once the match has its objects and walls.
pub fn start(s: &mut Session) {
    let Some(file) = s.map.clone() else { return };
    let values = &file.map().scripts.values;
    start_holding(s, values);
    let state = &mut s.scripts.state;
    for (actor, component, id) in values.parts(Field::SpawnId) {
        if let SetValue::Int(id) = id {
            state.places.spawns.push(Spawn { id: *id, actor, component });
            starts_on(state, values, actor, component, Field::SpawnFlags);
        }
    }
    state.places.spawns.sort_by_key(|p| (p.id, p.actor, p.component));
    start_filters(s, values);
}

fn start_holding(s: &mut Session, values: &Values) {
    let state = &mut s.scripts.state;
    let kinds = [(Field::ConstraintFlags, false), (Field::LineFlags, true)];
    for ((actor, component, _), flags, on_line) in kinds.iter().flat_map(|(f, line)| values.parts(*f).map(move |p| (p, *f, *line))) {
        // Players and the disc are moved by others.
        let Some(row) = state.objects.row(actor).filter(|row| slot_in(actor).is_none() && Some(*row) != state.objects.disc) else { continue };
        let Some(local) = state.objects.objects.get(row).map(|o| o.local) else { continue };
        let on = starts_on(state, values, actor, component, flags);
        let point = |field| match values.one(actor, Some(component), field) {
            Some(SetValue::Vector([x, y, z, _])) => Some([*x, *y, *z]),
            _ => None,
        };
        let line = if on_line { point(Field::LineStart).zip(point(Field::LineEnd)).map(|(a, b)| [a, b]) } else { None };
        // The line of one that gets its ends from the players' games isn't known here.
        if on_line && line.is_none() {
            continue;
        }
        if let (Some([a, b]), Some(SetValue::Real(t)), true) = (line, values.one(actor, Some(component), Field::LineProgress), on) {
            state.objects.put(row, Place { at: std::array::from_fn(|k| a[k] + t * (b[k] - a[k])), ..local }, true);
        }
        state.places.held.push(Held { row, actor, component, line, at: (!on_line).then_some(local.at) });
    }
    state.places.held.sort_by_key(|h| (h.actor, h.component));
}

/// Whether the level starts with this component on; one that isn't is switched off.
fn starts_on(state: &mut super::State, values: &Values, actor: u64, component: u64, flags: Field) -> bool {
    let off = matches!(values.one(actor, Some(component), flags), Some(SetValue::Int(flags)) if flags & STARTS_OFF != 0);
    if off {
        state.objects.objects.switch_part(actor, component, false);
    }
    !off
}

fn start_filters(s: &mut Session, values: &Values) {
    let mut bodies: Vec<u64> = [Field::BodyType, Field::Exclusions].iter().flat_map(|f| values.parts(*f)).map(|p| p.0).collect();
    bodies.sort_unstable();
    bodies.dedup();
    for object in bodies {
        let filter = filter_of(s, object);
        show_filter(s, object, filter);
    }
    if let Some(walls) = &mut s.gear.map_walls {
        walls.know_who_passes();
    }
}

/// Puts objects back where their constraints hold them. Nothing that stands there is touched.
pub fn hold(s: &mut Session) {
    for k in 0..s.scripts.state.places.held.len() {
        let super::State { objects, places, .. } = &mut s.scripts.state;
        let Some(Held { row, actor, component, line, at: Some(at) }) = places.held.get(k) else { continue };
        let (row, actor) = (*row, *actor);
        let Some(o) = objects.objects.get(row) else { continue };
        if o.off & off::OBJECT != 0 || !objects.objects.part_is_on(actor, *component) {
            continue;
        }
        let parent = objects.objects.parent(row).and_then(|p| objects.objects.get(p));
        let at: V3 = match (line, parent) {
            (Some(_), _) => *at,
            // The offset is in metres, however large the parent is.
            (None, Some(parent)) => std::array::from_fn(|i| if parent.world.size[i] == 0.0 { at[i] } else { at[i] / parent.world.size[i] }),
            (None, None) => continue,
        };
        let away = objects::sub(at, o.local.at);
        if objects::dot(away, away) <= IN_PLACE * IN_PLACE {
            continue;
        }
        let place = Place { at, ..o.local };
        objects.put(row, place, true);
        let at = objects.objects.get(row).map_or(at, |o| o.world.at);
        s.flying_place(actor, at);
    }
}

/// Only while the constraint is off, as in the game. The object hangs on the new parent, and the offset stays.
fn set_parent(s: &mut Session, c: &Call) -> Act {
    let (actor, parent) = (own_if_unset(c, 0), own_if_unset(c, 2));
    let state = &mut s.scripts.state;
    let held = state.places.find(actor, part(c, 1), false).and_then(|k| state.places.held.get(k));
    let Some((row, component)) = held.map(|h| (h.row, h.component)) else {
        return not_there(s, c, actor, "position constraint");
    };
    if state.objects.objects.part_is_on(actor, component) {
        if !std::mem::replace(&mut state.places.told, true) {
            warn!(script = c.script, object = format_args!("{actor:016x}"), "a script gives a position constraint another parent while it is on: nothing changes, as in the game (said once)");
        }
        return Act::Done;
    }
    if let Some(parent) = state.objects.row_or_new(parent) {
        state.objects.hang_on(row, parent, c.script);
    }
    Act::Done
}

/// `along`: the share of its line where the object is held. None: it is let go.
fn lock(s: &mut Session, c: &Call, component: Option<u64>, along: Option<f32>) -> Act {
    let actor = own_if_unset(c, 0);
    let places = &mut s.scripts.state.places;
    let Some(held) = places.find(actor, component, true).and_then(|k| places.held.get_mut(k)) else {
        return not_there(s, c, actor, "linear position constraint");
    };
    if let Some([start, end]) = held.line {
        let at = along.map(|along| std::array::from_fn(|k| start[k] + along * (end[k] - start[k])));
        held.at = at.filter(|at: &V3| at.iter().all(|x| x.is_finite()));
    }
    Act::Done
}

/// Moves an object along its line, to a share of it or to the point nearest to a place. One that is locked goes back to
/// where it is locked (`hold`).
fn move_along(s: &mut Session, c: &Call) -> Act {
    let actor = own_if_unset(c, 0);
    let super::State { objects, places, .. } = &mut s.scripts.state;
    let Some(held) = places.find(actor, part(c, 1), true).and_then(|k| places.held.get(k)) else {
        return not_there(s, c, actor, "linear position constraint");
    };
    let Some([start, end]) = held.line else { return Act::Done };
    let way = objects::sub(end, start);
    let share = match c.int(2) {
        0 => c.real(3),
        1 => {
            let length = objects::dot(way, way);
            let along = objects::dot(objects::sub([c.real(4), c.real(5), c.real(6)], start), way);
            if length > 0.0 { along / length } else { 0.0 }
        }
        _ => return Act::Done,
    };
    if !share.is_finite() {
        return Act::Done;
    }
    let at = objects::add(start, way.map(|x| x * share.clamp(0.0, 1.0)));
    let row = held.row;
    if let Some(local) = objects.objects.get(row).map(|o| o.local) {
        objects.put(row, Place { at, ..local }, true);
    }
    Act::Done
}

fn not_there(s: &mut Session, c: &Call, actor: u64, what: &str) -> Act {
    if !std::mem::replace(&mut s.scripts.state.places.told, true) {
        warn!(script = c.script, object = format_args!("{actor:016x}"), "the map file has no {what} on this object: the step does nothing (said once)");
    }
    Act::Done
}

/// In the world, and not turned into the parent's space: that is what the game answers. No parent counts as 0, 0, 0.
fn offset_now(s: &mut Session, c: &Call) -> V3 {
    let state = &s.scripts.state.objects;
    let Some(row) = state.row(own_if_unset(c, 0)) else { return [0.0; 3] };
    let at = |row| state.objects.get(row).map_or([0.0; 3], |o| o.world.at);
    objects::sub(at(row), state.objects.parent(row).map_or([0.0; 3], at))
}

fn spawn_point(s: &mut Session, c: &Call) -> Place {
    let (team, slot) = (c.int(0), c.int(1));
    if !TEAMS.contains(&team) || !SLOTS.contains(&slot) {
        return Place::default();
    }
    let super::State { objects, places, .. } = &mut s.scripts.state;
    let there = |id: i32| {
        let first = places.spawns.partition_point(|p| p.id < id);
        let mut same = places.spawns.iter().skip(first).take_while(|p| p.id == id);
        same.find(|p| !objects.is_switched_off(p.actor) && objects.objects.part_is_on(p.actor, p.component)).map(|p| p.actor)
    };
    // The last team has a second set.
    let found = there(slot + team * A_TEAM).or_else(|| if team == *TEAMS.end() { there(slot + 2 * A_TEAM) } else { None });
    if let Some(actor) = found {
        return objects.place(actor);
    }
    if !std::mem::replace(&mut places.told, true) {
        warn!(script = c.script, team, slot, "the map file has no such spawn point: the answer is 0, 0, 0 (said once)");
    }
    Place::default()
}

fn int_of(s: &Session, object: u64, component: Option<u64>, field: Field) -> Option<i32> {
    match value_of(s, object, component, field) {
        Some(SetValue::Int(x)) => Some(x),
        _ => None,
    }
}

fn vector_of(s: &Session, object: u64, component: Option<u64>, field: Field) -> Option<V3> {
    match value_of(s, object, component, field) {
        Some(SetValue::Vector([x, y, z, _])) => Some([x, y, z]),
        _ => None,
    }
}

/// Of an object whose flags the file doesn't have: if it has walls.
pub fn is_static(s: &Session, object: u64, component: Option<u64>) -> bool {
    if let Some(fixed) = s.scripts.state.places.fixed.get(&object) {
        return *fixed;
    }
    let state = &s.scripts.state.objects;
    let has_walls = || state.row(object).and_then(|row| state.objects.get(row)).is_some_and(|o| o.walls.1 > 0);
    int_of(s, object, component, Field::BodyFlags).map_or_else(has_walls, |flags| flags & STATIC != 0)
}

fn integrates(s: &Session, object: u64, component: Option<u64>) -> bool {
    if let Some(on) = s.scripts.state.places.integrates.get(&object) {
        return *on;
    }
    int_of(s, object, component, Field::BodyFlags).map_or_else(|| !is_static(s, object, component), |flags| flags & INTEGRATES != 0)
}

fn centre_of_mass(s: &mut Session, c: &Call) -> V3 {
    let object = own_if_unset(c, 0);
    let centre = vector_of(s, object, part(c, 1), Field::CentreOfMass).unwrap_or_default();
    s.scripts.state.objects.place(object).outward(centre)
}

/// The middle and the size of the box around an object's body as it stands now.
pub fn bounds(s: &mut Session, c: &Call) -> (V3, V3) {
    let object = own_if_unset(c, 0);
    let around = s.gear.map_walls.as_ref().and_then(|walls| walls.box_of(object)).or_else(|| {
        let low = vector_of(s, object, part(c, 1), Field::BoxLow)?;
        let high = vector_of(s, object, part(c, 1), Field::BoxHigh)?;
        let place = s.scripts.state.objects.place(object);
        box_around((0..8).map(|corner| place.outward(std::array::from_fn(|k| if corner >> k & 1 == 0 { low[k] } else { high[k] }))))
    });
    around.map_or_else(Default::default, |(low, high)| {
        (std::array::from_fn(|k| (low[k] + high[k]) / 2.0), std::array::from_fn(|k| high[k] - low[k] + 2.0 * BOX_MARGIN))
    })
}

fn kinds(c: &Call, from: usize) -> u32 {
    (0..KINDS).map(|bit| u32::from(c.flag(from + bit)) << bit).sum()
}

fn filter_of(s: &Session, object: u64) -> Filter {
    if let Some(changed) = s.scripts.state.places.filters.get(&object) {
        return *changed;
    }
    let bits = |field| int_of(s, object, None, field).unwrap_or(0) as u32;
    Filter { types: bits(Field::BodyType), excluded: bits(Field::Exclusions) }
}

fn change_filter(s: &mut Session, object: u64, change: impl FnOnce(&mut Filter)) -> Act {
    let mut filter = filter_of(s, object);
    change(&mut filter);
    let filters = &mut s.scripts.state.places.filters;
    if filters.len() >= MOST_CHANGED && !filters.contains_key(&object) {
        return Act::Dropped;
    }
    filters.insert(object, filter);
    if !s.scripts.silent {
        show_filter(s, object, filter);
    }
    Act::Done
}

/// The walls, the disc and loose objects go by it from now on.
fn show_filter(s: &mut Session, object: u64, filter: Filter) {
    let is_disc = s.is_disc(object);
    if let Some(walls) = &mut s.gear.map_walls {
        walls.set_filter(object, is_disc, filter);
    }
    s.flying_filter(object, filter);
}

/// The size of the body alone: what players see stays as large as it was.
fn set_body_size(s: &mut Session, c: &Call) -> Act {
    let (object, size) = (own_if_unset(c, 0), c.real(2));
    let sizes = &mut s.scripts.state.places.sizes;
    if !size.is_finite() || sizes.len() >= MOST_CHANGED && !sizes.contains_key(&object) {
        return Act::Dropped;
    }
    sizes.insert(object, size);
    let centre = vector_of(s, object, part(c, 1), Field::CentreOfMass).unwrap_or_default();
    s.scripts.state.objects.size_walls(object, size, centre);
    Act::Done
}

/// The way to the target, flat across the object's own upright axis, is less than `angle` degrees off its front. Joints
/// of moving figures aren't known here: then the objects themselves count, as in the game for a joint it doesn't find.
fn is_forward(s: &mut Session, c: &Call) -> Value {
    let state = &mut s.scripts.state.objects;
    let (from, to) = (state.place(own_if_unset(c, 0)), state.place(own_if_unset(c, 3)).at);
    let (up, front) = (objects::turn(from.turn, [0.0, 1.0, 0.0]), objects::turn(from.turn, [0.0, 0.0, 1.0]));
    let way = objects::sub(to, from.at);
    let rise = objects::dot(way, up);
    let flat = objects::unit(std::array::from_fn(|k| way[k] - rise * up[k]));
    Value::Flag(flat.is_some_and(|flat| objects::dot(flat, front).clamp(-1.0, 1.0).acos().to_degrees() < c.real(6)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::steps_objects::objects::{NO_TURN, Turn};
    use super::super::steps_players::tests::{answers, run};
    use super::super::steps_values::tests::{match_with_values, row};
    use super::*;
    use crate::engine::walls::doors::{MapWalls, for_objects};

    const CHILD: u64 = 0x4b1d_77aa_93c0_5e21;
    const PARENT: u64 = 0x9c02_5be1_0f7d_3a46;
    const THIRD: u64 = 0x2f90_11c4_5d0a_77b3;
    /// A quarter turn about y: z goes to x.
    const QUARTER: Turn = [0.0, std::f32::consts::FRAC_1_SQRT_2, 0.0, std::f32::consts::FRAC_1_SQRT_2];
    const BODY: &str = "PhysicsExpression";

    fn on(object: u64, rest: &str) -> String {
        format!(r#"{{"actor": {{"s": "{object:016x}"}}{rest}}}"#)
    }

    fn named(object: u64, rest: &str) -> String {
        format!(r#"{{"actorname": {{"s": "{object:016x}"}}{rest}}}"#)
    }

    fn reals<const N: usize>(s: &mut Session, step: &str, outputs: [&str; N], inputs: &str) -> [f32; N] {
        let got = answers(s, &outputs.map(|o| (step, o, inputs)));
        std::array::from_fn(|k| (got[k].real() * 1000.0).round() / 1000.0)
    }

    fn flags(s: &mut Session, step: &str, outputs: &[&str], inputs: &str) -> Vec<bool> {
        let questions: Vec<_> = outputs.iter().map(|o| (step, *o, inputs)).collect();
        answers(s, &questions).into_iter().map(Value::flag).collect()
    }

    /// Puts the objects where the test wants them, as the map file's object table would, and reads the file's rows again.
    fn stand(s: &mut Session, places: &[(u64, V3, Turn)], under: Option<(u64, u64)>) {
        for (actor, at, turn) in places {
            s.scripts.state.objects.stand(*actor, *at, *turn);
        }
        if let Some((child, parent)) = under {
            let objects = &mut s.scripts.state.objects;
            let (child, parent) = (objects.row(child).unwrap(), objects.row(parent).unwrap());
            assert!(objects.hang_on(child, parent, 0));
        }
        s.scripts.state.places = State::default();
        start(s);
    }

    fn frame(s: &mut Session) {
        super::super::steps_objects::after(s, 1);
    }

    fn at(s: &mut Session, actor: u64) -> V3 {
        s.scripts.state.objects.place(actor).at.map(|x| (x * 1000.0).round() / 1000.0)
    }

    #[test]
    fn a_position_constraint_holds_an_object_at_its_offset() {
        let hold = json!([row(CHILD, "R14PositionConstraint", "hold", json!({"component_flags": {"i": 0}}))]);
        let mut s = match_with_values("mpl_places_hold", hold);
        stand(&mut s, &[(PARENT, [10.0, 0.0, 0.0], QUARTER), (THIRD, [0.0, 50.0, 0.0], NO_TURN), (CHILD, [12.0, 0.0, 0.0], QUARTER)], Some((CHILD, PARENT)));
        let ask = |s: &mut Session, step: &str| reals(s, step, ["output.x", "output.y", "output.z"], &on(CHILD, ""));
        assert_eq!(ask(&mut s, "R15PositionConstraintParentToChildOffsetExpression"), [0.0, 0.0, 2.0], "its own place under its parent");
        assert_eq!(ask(&mut s, "R15PositionConstraintCurrentParentToChildOffsetExpression"), [2.0, 0.0, 0.0], "in the world");
        run(&mut s, "R15PositionConstraintSetParentToChildOffsetNode", &on(CHILD, r#", "arg1": {"v": [0.0, 1.0, 5.0]}"#));
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [15.0, 1.0, 0.0]);

        let to_third = named(CHILD, &format!(r#", "parentactorname": {{"s": "{THIRD:016x}"}}"#));
        run(&mut s, "R15PositionConstraintSetParentNode", &to_third);
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [15.0, 1.0, 0.0], "refused while it is on");
        let switch = |on: bool| format!(r#"{{"actor": {{"s": "{CHILD:016x}"}}, "component": {{"s": "{:016x}"}}, "enable": {{"b": {on}}}}}"#, symbol("hold"));
        run(&mut s, "EnableComponentNode", &switch(false));
        run(&mut s, "R15PositionConstraintSetParentNode", &to_third);
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [15.0, 1.0, 0.0], "off, it holds nothing");
        run(&mut s, "EnableComponentNode", &switch(true));
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [0.0, 51.0, 5.0], "the new parent, the same offset");
    }

    #[test]
    fn a_line_locks_and_lets_go() {
        let line = json!({"component_flags": {"i": 0}, "startposition": {"v": [0.0, 0.0, 1.0]}, "endposition": {"v": [0.0, 0.0, 3.0]}, "startprogress": {"r": 0.5}});
        let mut s = match_with_values("mpl_places_line", json!([row(CHILD, "R14LinearPositionConstraint", "line", line)]));
        stand(&mut s, &[(PARENT, [10.0, 0.0, 0.0], QUARTER), (CHILD, [10.0, 0.0, 0.0], NO_TURN)], Some((CHILD, PARENT)));
        assert_eq!(at(&mut s, CHILD), [12.0, 0.0, 0.0], "halfway from the start");
        run(&mut s, "R15LinearPositionConstraintLockToPosNode", &on(CHILD, r#", "arg1": {"r": 1.0}"#));
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [13.0, 0.0, 0.0]);
        s.scripts.state.objects.stand(CHILD, [11.0, 0.0, 0.0], NO_TURN);
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [13.0, 0.0, 0.0], "locked, it goes back");
        run(&mut s, "R15LinearPositionConstraintUnlockNode", &on(CHILD, ""));
        s.scripts.state.objects.stand(CHILD, [11.0, 0.0, 0.0], NO_TURN);
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [11.0, 0.0, 0.0]);

        let slide = |kind: i32, along: f32, z: f32| {
            let to = format!(r#", "type": {{"i": {kind}}}, "alongaxis": {{"r": {along:.2}}}, "z": {{"r": {z:.1}}}"#);
            named(CHILD, &to)
        };
        for (kind, along, z, stands) in [(0, 0.75, 0.0, 12.5), (1, 0.0, 1.5, 11.5), (1, 0.0, 9.0, 13.0)] {
            run(&mut s, "R15MoveLinearConstraintTouchInteractNode", &slide(kind, along, z));
            frame(&mut s);
            assert_eq!(at(&mut s, CHILD), [stands, 0.0, 0.0]);
        }
        run(&mut s, "R15LinearPositionConstraintLockToPosNode", &on(CHILD, r#", "arg1": {"r": 0.5}"#));
        run(&mut s, "R15MoveLinearConstraintTouchInteractNode", &slide(0, 0.0, 0.0));
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [12.0, 0.0, 0.0], "a locked slider goes back to where it is locked");

        let hand = format!(r#", "component": {{"s": "{:016x}"}}"#, symbol("hand"));
        run(&mut s, "R15LinearConstraintInteractLockToPosNode", &on(CHILD, &format!(r#"{hand}, "arg1": {{"r": 0.25}}"#)));
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [11.5, 0.0, 0.0], "by the part that a hand takes hold of");
        run(&mut s, "R15LinearConstraintInteractUnlockNode", &on(CHILD, &hand));
        s.scripts.state.objects.stand(CHILD, [11.0, 0.0, 0.0], NO_TURN);
        frame(&mut s);
        assert_eq!(at(&mut s, CHILD), [11.0, 0.0, 0.0]);
    }

    #[test]
    fn spawn_points_by_team_and_slot_and_what_is_in_front() {
        let spawn = |object: u64, id: i32, flags: i32| row(object, "R14SpawnPoint", "spawn", json!({"id": {"i": id}, "component_flags": {"i": flags}}));
        let mut s = match_with_values("mpl_places_spawns", json!([spawn(CHILD, 102, 0), spawn(PARENT, 203, 0), spawn(THIRD, 0, 1)]));
        stand(&mut s, &[(CHILD, [1.0, 2.0, 3.0], QUARTER), (PARENT, [4.0, 9.0, 3.0], NO_TURN), (THIRD, [7.0, 0.0, 0.0], NO_TURN)], None);
        let mut point = |team: i32, slot: i32| {
            let inputs = format!(r#"{{"teamid": {{"i": {team}}}, "teamslot": {{"i": {slot}}}}}"#);
            reals(&mut s, "R15NetSpawnpointExpression", ["pos.x", "pos.y", "rot.y"], &inputs)
        };
        assert_eq!(point(1, 2), [1.0, 2.0, 0.707]);
        assert_eq!(point(4, 3), [4.0, 9.0, 0.0], "the last team falls back on the third's");
        assert_eq!([point(0, 0), point(1, 3), point(5, 3)], [[0.0; 3]; 3], "off, none there, no such team");

        // CHILD looks along x: PARENT is straight ahead but for its height, THIRD 26.6 degrees to the side.
        let mut ahead = |target: u64, angle: f32| {
            let inputs = on(CHILD, &format!(r#", "targetactor": {{"s": "{target:016x}"}}, "angle": {{"r": {angle:.1}}}"#));
            flags(&mut s, "IsForwardExpression", &["output"], &inputs)[0]
        };
        assert_eq!([ahead(PARENT, 1.0), ahead(THIRD, 20.0), ahead(THIRD, 30.0)], [true, false, true]);
    }

    /// A plate of 2 by 2 m across x, 5 m along it, on an object at 0, 0, 0.
    fn put_plate(s: &mut Session, objects_pass: bool) {
        let object = echo_server_map::MapObject { actor: CHILD, level: 0, handle: None };
        let body = echo_server_map::Body {
            vertices: vec![[500, -100, -100], [500, 100, -100], [500, 100, 100], [500, -100, 100]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            objects_pass,
            object: Some(echo_server_map::BodyObject { target: "wall".into(), object, on: true }),
        };
        s.gear.map_walls = Some(Box::new(MapWalls::new(&echo_server_map::Collision { bodies: vec![body], triangles: 2, grid_entries: 0 })));
        s.scripts.state.objects.wall_for_tests(CHILD);
    }

    fn stops(s: &Session, y: f32) -> bool {
        for_objects(s.gear.map_walls.as_deref(), 0).blocked([4.0, y, 0.1], [6.0, y, 0.1], 0.0)
    }

    #[test]
    fn a_body_has_a_size_and_a_box_of_its_own() {
        let mut s = match_with_values("mpl_places_size", json!([
            row(CHILD, "ncaPhysics", "body", json!({"bodyflags": {"i": 0xef0c4}, "centerofmass": {"v": [5.0, 0.0, 0.0]}, "initmass": {"r": 2.0}})),
            row(PARENT, "ncaPhysics", "body", json!({"bodyflags": {"i": 0x800}, "initmass": {"r": 2.0}, "boxlow": {"v": [-1.0, 0.0, -2.0]}, "boxhigh": {"v": [1.0, 1.0, 2.0]}})),
        ]));
        stand(&mut s, &[(CHILD, [0.0; 3], NO_TURN), (PARENT, [10.0, 0.0, 0.0], QUARTER)], None);
        put_plate(&mut s, false);
        const BOX: &str = "PhysicsBoundingBoxExpression";
        const SIZES: [&str; 4] = ["center.x", "width", "height", "depth"];
        assert_eq!(reals(&mut s, BOX, SIZES, &on(CHILD, "")), [5.0, 0.002, 2.002, 2.002]);
        assert_eq!(reals(&mut s, BOX, SIZES, &on(PARENT, "")), [10.0, 4.002, 1.002, 2.002], "turned with its object");
        assert_eq!([stops(&s, 0.5), stops(&s, 1.5)], [true, false]);

        for object in [CHILD, PARENT] {
            run(&mut s, "PhysicsSetScaleNode", &on(object, r#", "scale": {"r": 2.0}"#));
        }
        frame(&mut s);
        assert_eq!([stops(&s, 0.5), stops(&s, 1.5)], [true, true], "twice as high, about its own centre");
        assert_eq!(s.scripts.state.objects.place(CHILD).size, [1.0; 3], "what players see is as large as before");
        assert_eq!(reals(&mut s, BODY, ["mass"], &on(PARENT, "")), [16.0]);
        assert_eq!(reals(&mut s, BODY, ["mass", "centerofmass.x"], &on(CHILD, "")), [2.0, 5.0], "a static one weighs what it did");
        const KIND: &[&str] = &["isstatic", "dynamic", "integrates"];
        assert_eq!(flags(&mut s, BODY, KIND, &on(CHILD, "")), [true, false, false]);
        assert_eq!(flags(&mut s, BODY, KIND, &on(PARENT, "")), [false, true, true]);
        run(&mut s, "EnableIntegrationNode", &on(PARENT, r#", "enable": {"b": false}"#));
        assert_eq!(flags(&mut s, BODY, &["integrates"], &on(PARENT, "")), [false]);
    }

    /// The disc is a `prop` (bit 1) here. The wall stops it until a script excludes props, and one that the file lets the
    /// disc through for another reason stays open.
    #[test]
    fn a_mask_opens_a_wall_for_what_it_excludes() {
        let mut s = match_with_values("mpl_places_mask", json!([row(CHILD, "ncaPhysics", "body", json!({"bodytype": {"i": 1}, "exclusionflags": {"i": 0}}))]));
        let mask = |on: bool, kind: &str| named(CHILD, &format!(r#", "componenttype": {{"s": "{:016x}"}}, "enable": {{"b": {on}}}, "{kind}": {{"b": true}}"#, symbol("physics")));
        for (objects_pass, before) in [(false, true), (true, false)] {
            put_plate(&mut s, objects_pass);
            stand(&mut s, &[(CHILD, [0.0; 3], NO_TURN)], None);
            s.gear.map_walls.as_mut().unwrap().set_filter(0, true, Filter { types: 2, excluded: 0 });
            assert_eq!(stops(&s, 0.5), before);
            run(&mut s, "R15PhysicsEnableExclusionMaskNode", &mask(true, "player"));
            assert_eq!(stops(&s, 0.5), before, "players, not props");
            run(&mut s, "R15PhysicsEnableExclusionMaskNode", &mask(true, "prop"));
            assert!(!stops(&s, 0.5));
            run(&mut s, "R15PhysicsEnableExclusionMaskNode", &mask(false, "prop"));
            assert_eq!(stops(&s, 0.5), before);
        }
        run(&mut s, "R15NetChangePhysBodyTypeNode", &named(CHILD, r#", "shield": {"b": true}"#));
        assert_eq!(filter_of(&s, CHILD), Filter { types: 1 | 1 << 16, excluded: 0 }, "added to what it was");
        let shield = Filter { types: 1 << 16, excluded: 0 };
        assert!(Filter { types: 0, excluded: 1 << 16 }.passes(shield) && !Filter { types: 0, excluded: 1 << 31 | 1 << 16 }.passes(shield));
    }
}
