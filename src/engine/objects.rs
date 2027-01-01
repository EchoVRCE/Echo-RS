//! The objects of a map as its scripts see them: where each one stands, what
//! hangs on what, and what is switched off.
//!
//! One table, made when the map is loaded: the players first, by slot, then
//! the map's own objects. An actor's row is found with one multiplication and
//! at most [`PROBES`] neighbouring slots, so a question costs the same on
//! every map.

use crate::engine::walls::doors::Frame;

pub type V3 = [f32; 3];
pub type Turn = [f32; 4];

pub const NO_TURN: Turn = [0.0, 0.0, 0.0, 1.0];

/// The game's word for "no actor".
const NOBODY: u64 = u64::MAX;
const PROBES: usize = 8;
/// Rows kept for objects that only scripts name, not the file.
const SPARE: usize = 256;
const NO_ROW: u16 = u16::MAX;
/// Objects one above the other that another can still be hung on.
const MOST_ABOVE: usize = 256;
/// Objects that players and the disc carry, all together. They follow in every frame, whatever the scripts do.
const MOST_CARRIED: usize = 1024;
/// Units of work of the scripts (about 4 ns) for each object that moves with another.
const MOVED: u32 = 10;

pub fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|k| a[k] + b[k])
}

pub fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|k| a[k] - b[k])
}

pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `v` as one metre long, or none if it has no direction.
pub fn unit(v: V3) -> Option<V3> {
    let length = dot(v, v).sqrt();
    (length > 1e-6 && length.is_finite()).then(|| v.map(|x| x / length))
}

/// Turns `v` by the unit quaternion `q`.
pub fn turn(q: Turn, v: V3) -> V3 {
    let axis = [q[0], q[1], q[2]];
    let t = cross(axis, v).map(|x| 2.0 * x);
    let u = cross(axis, t);
    std::array::from_fn(|k| v[k] + q[3] * t[k] + u[k])
}

pub fn turn_back(q: Turn, v: V3) -> V3 {
    turn(inverse(q), v)
}

pub fn inverse(q: Turn) -> Turn {
    [-q[0], -q[1], -q[2], q[3]]
}

/// First `b`, then `a`.
pub fn both(a: Turn, b: Turn) -> Turn {
    let (av, bv) = ([a[0], a[1], a[2]], [b[0], b[1], b[2]]);
    let c = cross(av, bv);
    let v: V3 = std::array::from_fn(|k| a[3] * bv[k] + b[3] * av[k] + c[k]);
    [v[0], v[1], v[2], a[3] * b[3] - dot(av, bv)]
}

/// A quaternion a script made, as one of length 1. No turn at all if it has no length.
pub fn whole_turn(q: Turn) -> Turn {
    let length = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length > 1e-6 && length.is_finite() { q.map(|x| x / length) } else { NO_TURN }
}

pub fn about(axis: V3, radians: f32) -> Turn {
    let Some(axis) = unit(axis) else { return NO_TURN };
    let (s, c) = (radians / 2.0).sin_cos();
    whole_turn([axis[0] * s, axis[1] * s, axis[2] * s, c])
}

/// Degrees about x, y and z: about z first, then x, then y.
pub fn from_angles(degrees: V3) -> Turn {
    let [x, y, z] = degrees.map(f32::to_radians);
    both(about([0.0, 1.0, 0.0], y), both(about([1.0, 0.0, 0.0], x), about([0.0, 0.0, 1.0], z)))
}

pub fn to_angles(q: Turn) -> V3 {
    let [x, y, z, w] = whole_turn(q);
    let up = (2.0 * (w * x - y * z)).clamp(-1.0, 1.0);
    if up.abs() > 0.99999 {
        // Straight up or down: only the sum of the other two is known.
        return [up.asin(), 2.0 * y.atan2(w), 0.0].map(f32::to_degrees);
    }
    let about_y = (2.0 * (w * y + x * z)).atan2(1.0 - 2.0 * (x * x + y * y));
    let about_z = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (x * x + z * z));
    [up.asin(), about_y, about_z].map(f32::to_degrees)
}

/// The shortest turn from +z to `forward` as the game gives it: in radians, and about y first, then x, then z.
/// Straight along +z it answers for the way back.
pub fn angles_towards(forward: V3) -> V3 {
    let Some(mut way) = unit(forward) else { return [0.0; 3] };
    if way[2] == 1.0 {
        way = way.map(|x| -x);
    }
    let across = cross([0.0, 0.0, 1.0], way);
    // The game's limit. A direction this near to +z, but not on it, is 53 degrees off there too.
    let axis = if dot(across, across) <= 4.768_371_6e-7 { [0.0, 1.0, 0.0] } else { across };
    let twice_w = (2.0 + 2.0 * way[2].max(-0.99999)).sqrt();
    let [x, y, z] = to_angles([axis[0] / twice_w, axis[1] / twice_w, axis[2] / twice_w, twice_w / 2.0]).map(f32::to_radians);
    [y, x, z]
}

/// The turn that points +z along `forward` with +y as near to `up` as it gets.
pub fn looking(forward: V3, up: V3) -> Turn {
    let Some(z) = unit(forward) else { return NO_TURN };
    let side = [up, [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]].into_iter().find_map(|u| unit(cross(u, z)));
    let Some(x) = side else { return NO_TURN };
    let y = cross(z, x);
    // From the matrix with the columns x, y, z.
    let q = [
        (1.0 + x[0] - y[1] - z[2]).max(0.0).sqrt().copysign(y[2] - z[1]),
        (1.0 - x[0] + y[1] - z[2]).max(0.0).sqrt().copysign(z[0] - x[2]),
        (1.0 - x[0] - y[1] + z[2]).max(0.0).sqrt().copysign(x[1] - y[0]),
        (1.0 + x[0] + y[1] + z[2]).max(0.0).sqrt(),
    ];
    whole_turn(q)
}

/// The short way round from `from` to `to`: its axis, as long as its angle in radians.
pub fn between(from: Turn, to: Turn) -> V3 {
    let mut left = both(whole_turn(to), inverse(whole_turn(from)));
    if left[3] < 0.0 {
        left = left.map(|x| -x);
    }
    let axis = [left[0], left[1], left[2]];
    let angle = 2.0 * dot(axis, axis).sqrt().atan2(left[3]);
    unit(axis).map_or([0.0; 3], |axis| axis.map(|x| x * angle))
}

/// `from` turned towards `to` by at most `radians`.
pub fn step_towards(from: Turn, to: Turn, radians: f32) -> Turn {
    let way = between(from, to);
    if dot(way, way).sqrt() <= radians {
        return whole_turn(to);
    }
    whole_turn(both(about(way, radians.max(0.0)), whole_turn(from)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub at: V3,
    pub turn: Turn,
    pub size: V3,
}

impl Default for Place {
    fn default() -> Self {
        Place { at: [0.0; 3], turn: NO_TURN, size: [1.0; 3] }
    }
}

impl Place {
    /// This place under `parent`, in the world.
    pub fn under(&self, parent: &Place) -> Place {
        Place { at: parent.outward(self.at), turn: both(parent.turn, self.turn), size: std::array::from_fn(|k| parent.size[k] * self.size[k]) }
    }

    /// This place in the world, as seen from `parent`.
    pub fn seen_from(&self, parent: &Place) -> Place {
        let size = std::array::from_fn(|k| if parent.size[k] == 0.0 { self.size[k] } else { self.size[k] / parent.size[k] });
        Place { at: parent.inward(self.at), turn: both(inverse(parent.turn), self.turn), size }
    }

    /// A point of the object's own space, in the world.
    pub fn outward(&self, p: V3) -> V3 {
        add(self.at, turn(self.turn, std::array::from_fn(|k| p[k] * self.size[k])))
    }

    pub fn inward(&self, p: V3) -> V3 {
        let local = turn_back(self.turn, sub(p, self.at));
        std::array::from_fn(|k| if self.size[k] == 0.0 { 0.0 } else { local[k] / self.size[k] })
    }

    /// `outward` and `inward` in one form. The second isn't finite if the object has no size.
    pub fn frames(&self) -> (Frame, Frame) {
        let axes: [V3; 3] = std::array::from_fn(|k| turn(self.turn, std::array::from_fn(|i| if i == k { 1.0 } else { 0.0 })));
        let out = std::array::from_fn(|r| std::array::from_fn(|k| axes[k][r] * self.size[k]));
        let back: [V3; 3] = std::array::from_fn(|k| axes[k].map(|x| x / self.size[k]));
        (Frame { rows: out, at: self.at }, Frame { rows: back, at: back.map(|row| -dot(row, self.at)) })
    }
}

/// Numbers by a 64-bit key, without searching.
#[derive(Default)]
struct Index {
    slots: Vec<(u64, u16)>,
    /// Drawn for each match, so that nobody can choose names that fall together.
    multiplier: u64,
    shift: u32,
}

const EMPTY: (u64, u16) = (NOBODY, NO_ROW);

impl Index {
    /// With room for `most` keys; `seed` is any number.
    fn new(most: usize, seed: u64) -> Index {
        let size = (most * 4).next_power_of_two().max(16);
        Index { slots: vec![EMPTY; size], multiplier: seed | 1, shift: 64 - size.trailing_zeros() }
    }

    fn near(&self, key: u64) -> impl Iterator<Item = usize> + use<> {
        let first = ((key ^ key >> 32).wrapping_mul(self.multiplier) >> self.shift) as usize;
        let last = self.slots.len().wrapping_sub(1);
        (0..PROBES).map(move |k| (first + k) & last)
    }

    fn get(&self, key: u64) -> Option<usize> {
        for k in self.near(key) {
            let (there, row) = *self.slots.get(k)?;
            if there == key {
                return (row != NO_ROW).then_some(usize::from(row));
            }
            if there == NOBODY {
                return None;
            }
        }
        None
    }

    /// False: no room near its slot.
    fn insert(&mut self, key: u64, row: u16) -> bool {
        let Some(k) = self.near(key).find(|k| self.slots.get(*k).is_some_and(|s| s.0 == NOBODY)) else { return false };
        if let Some(slot) = self.slots.get_mut(k) {
            *slot = (key, row);
        }
        true
    }
}

/// Why something of an object is off. It is on when no reason is left.
pub mod off {
    pub const OBJECT: u8 = 1;
    pub const WALLS: u8 = 1 << 1;
    pub const PHYSICS: u8 = 1 << 2;
    /// Its physics part is on, yet its speed doesn't move it.
    pub const INTEGRATION: u8 = 1 << 3;
    /// Its body is fixed in place by a script.
    pub const FIXED: u8 = 1 << 4;
}

#[derive(Clone, Debug)]
pub struct Object {
    pub actor: u64,
    /// Under its parent; in the world without one.
    pub local: Place,
    pub world: Place,
    /// Its place under its parent when the map was loaded.
    pub rest: V3,
    /// The whole of that place, if the map file says it.
    pub start: Option<Place>,
    pub speed: V3,
    pub spin: V3,
    pub off: u8,
    /// Somebody has said where it stands: the map file, a script or a player's game.
    pub placed: bool,
    /// What it hangs on, the first of what hangs on it, and the next that hangs beside it.
    parent: u16,
    child: u16,
    sibling: u16,
    /// The script that made a player or the disc carry it.
    hung_by: u16,
    /// Its zones: the first, and how many. The same for its walls.
    pub zones: (u16, u16),
    pub walls: (u16, u16),
    /// Its walls have a size of their own, about this point of the object.
    pub walls_size: Option<(f32, V3)>,
}

impl Object {
    fn new(actor: u64) -> Object {
        Object {
            actor,
            local: Place::default(),
            world: Place::default(),
            rest: [0.0; 3],
            start: None,
            speed: [0.0; 3],
            spin: [0.0; 3],
            off: 0,
            placed: false,
            parent: NO_ROW,
            child: NO_ROW,
            sibling: NO_ROW,
            hung_by: NO_ROW,
            zones: (0, 0),
            walls: (0, 0),
            walls_size: None,
        }
    }

    /// Where its walls stand: with the object, but for a size of their own.
    pub fn walls_place(&self) -> Place {
        let Some((size, about)) = self.walls_size else { return self.world };
        let at = sub(self.world.outward(about), turn(self.world.turn, about.map(|x| x * size)));
        Place { at, turn: self.world.turn, size: [size; 3] }
    }

    pub fn zones(&self) -> std::ops::Range<usize> {
        let first = usize::from(self.zones.0);
        first..first + usize::from(self.zones.1)
    }
}

#[derive(Default)]
pub struct Objects {
    list: Vec<Object>,
    rows: Index,
    players: usize,
    /// They move by themselves, as players do.
    discs: Vec<usize>,
    /// Objects that hang on players and discs, at any depth.
    pub carried: usize,
    /// Parts of objects a script has switched: by object and part.
    parts: Index,
    part_off: Vec<bool>,
    /// Units of work since somebody took them: how much hangs on an object, the map decides.
    pub work: u32,
    /// Counts new objects and what was switched.
    pub switched: u64,
}

fn part_key(actor: u64, part: u64) -> u64 {
    actor.rotate_left(23) ^ part
}

impl Objects {
    /// `players` rows for them, then one for each of `actors` (each name once).
    pub fn new(players: usize, actors: &[u64], seed: u64) -> Result<Objects, String> {
        let most = players + actors.len() + SPARE;
        if most >= usize::from(NO_ROW) {
            return Err(format!("{} objects; at most {} can be used", actors.len(), usize::from(NO_ROW) - players - SPARE));
        }
        // Rarely more than one draw: a quarter of the slots is in use.
        for draw in 0..64u64 {
            let seed = seed.wrapping_add(draw.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut objects = Objects {
                list: Vec::with_capacity(most),
                rows: Index::new(most, seed),
                players,
                discs: Vec::new(),
                carried: 0,
                parts: Index::new(most, seed),
                part_off: Vec::with_capacity(most),
                work: 0,
                switched: 0,
            };
            objects.list.resize_with(players, || Object { placed: true, ..Object::new(NOBODY) });
            if actors.iter().all(|a| objects.find_or_add(*a).is_some()) {
                return Ok(objects);
            }
        }
        Err(format!("no table could be made for the names of its {} objects", actors.len()))
    }

    /// `player`: the slot, if `actor` is a player.
    pub fn row(&self, actor: u64, player: Option<usize>) -> Option<usize> {
        match player {
            Some(slot) => self.list.get(slot).filter(|o| slot < self.players && o.actor == actor).map(|_| slot),
            None => self.rows.get(actor),
        }
    }

    /// The row of a map's object; a new one if a script names it for the first time. None: it is nobody, or the spare
    /// rows are used up.
    pub fn find_or_add(&mut self, actor: u64) -> Option<usize> {
        if actor == 0 || actor == NOBODY {
            return None;
        }
        if let Some(row) = self.rows.get(actor) {
            return Some(row);
        }
        let row = self.list.len();
        if row == self.list.capacity() || !self.rows.insert(actor, row as u16) {
            return None;
        }
        self.list.push(Object::new(actor));
        self.switched += 1;
        Some(row)
    }

    pub fn get(&self, row: usize) -> Option<&Object> {
        self.list.get(row)
    }

    pub fn get_mut(&mut self, row: usize) -> Option<&mut Object> {
        self.list.get_mut(row)
    }

    /// Puts an object somewhere in the world, or with `under_parent` there under its parent. `moved` gets the row of
    /// everything that moved.
    pub fn put(&mut self, row: usize, place: Place, under_parent: bool, mut moved: impl FnMut(usize, &Object)) {
        let parent = self.parent(row).and_then(|p| self.list.get(p)).map(|p| p.world);
        let Some(o) = self.list.get_mut(row) else { return };
        let (local, world) = match parent {
            None => (place, place),
            Some(parent) if under_parent => (place, place.under(&parent)),
            Some(parent) => (place.seen_from(&parent), place),
        };
        o.placed = true;
        if world == o.world {
            return;
        }
        (o.local, o.world) = (local, world);
        self.work = self.work.saturating_add(MOVED);
        moved(row, o);
        self.follow(row, moved);
    }

    /// Everything that hangs on `top` follows it.
    fn follow(&mut self, top: usize, mut moved: impl FnMut(usize, &Object)) {
        let mut last = top;
        while let Some(row) = self.next_under(top, last) {
            let parent = self.parent(row).and_then(|p| self.list.get(p)).map_or_else(Place::default, |p| p.world);
            if let Some(o) = self.list.get_mut(row) {
                o.world = o.local.under(&parent);
                self.work = self.work.saturating_add(MOVED);
                moved(row, o);
            }
            last = row;
        }
    }

    /// Goes through what hangs on `top`, each parent before its children: what comes after `row`, first after `top` itself.
    fn next_under(&self, top: usize, row: usize) -> Option<usize> {
        let (mut next, mut done) = (self.link(row, |o| o.child), row);
        while next.is_none() && done != top {
            next = self.link(done, |o| o.sibling);
            done = self.parent(done)?;
        }
        next
    }

    fn moves_by_itself(&self, row: usize) -> bool {
        row < self.players || self.discs.contains(&row)
    }

    /// `row` and what hangs on it, at most one more than may be carried.
    fn count_with(&mut self, row: usize) -> usize {
        let under = std::iter::successors(self.next_under(row, row), |last| self.next_under(row, *last));
        let count = 1 + under.take(MOST_CARRIED).count();
        self.work = self.work.saturating_add(count as u32);
        count
    }

    /// How many that move by themselves carry `row`: a player who holds the disc and the disc are two.
    fn carriers(&mut self, row: usize) -> usize {
        let above = std::iter::successors(self.parent(row), |r| self.parent(*r));
        let (steps, carriers) = above.fold((0u32, 0), |(steps, n), r| (steps + 1, n + usize::from(self.moves_by_itself(r))));
        self.work = self.work.saturating_add(steps);
        carriers
    }

    /// From now on `row` is a disc. Err: too much hangs on the discs.
    pub fn set_disc(&mut self, row: usize) -> Result<(), String> {
        self.discs.push(row);
        self.carried += self.count_with(row) - 1;
        if self.carried > MOST_CARRIED { Err(format!("more than {MOST_CARRIED} objects hang on the disc")) } else { Ok(()) }
    }

    /// The script that made players and the disc carry most.
    pub fn who_hung_most(&self) -> Option<usize> {
        let mut by_script = std::collections::HashMap::new();
        for top in (0..self.players).chain(self.discs.iter().copied()) {
            let carried = std::iter::successors(self.next_under(top, top), |last| self.next_under(top, *last));
            for script in carried.filter_map(|row| self.link(row, |o| o.hung_by)) {
                *by_script.entry(script).or_insert(0) += 1;
            }
        }
        by_script.into_iter().max_by_key(|(script, count)| (*count, *script)).map(|(script, _)| script)
    }

    fn link(&self, row: usize, which: impl Fn(&Object) -> u16) -> Option<usize> {
        self.list.get(row).map(|o| usize::from(which(o))).filter(|r| *r != usize::from(NO_ROW))
    }

    /// Where the object is that this one hangs on.
    pub fn above(&self, row: usize) -> Option<Place> {
        self.parent(row).and_then(|p| self.get(p)).map(|p| p.world)
    }

    pub fn parent(&self, row: usize) -> Option<usize> {
        self.link(row, |o| o.parent)
    }

    pub fn carries(&self, row: usize) -> bool {
        self.link(row, |o| o.child).is_some()
    }

    /// Hangs `row` on `parent`, at `local` under it (none: where it is now). `by`: the script that wants it, none for the
    /// map file. False: it would hang on itself, too many hang above it, or players and the disc would carry too many.
    pub fn hang(&mut self, row: usize, parent: usize, local: Option<Place>, by: Option<usize>, moved: impl FnMut(usize, &Object)) -> bool {
        let (mut above, mut count, mut carriers) = (Some(parent), 0, 0);
        while let Some(r) = above {
            self.work = self.work.saturating_add(1);
            if r == row || count == MOST_ABOVE {
                return false;
            }
            count += 1;
            carriers += usize::from(self.moves_by_itself(r));
            above = self.parent(r);
        }
        let more = if carriers > 0 { carriers * self.count_with(row) } else { 0 };
        let less = if more > 0 { self.carriers(row) * (more / carriers) } else { 0 };
        if self.carried + more > MOST_CARRIED + less {
            return false;
        }
        self.let_go(row);
        self.carried += more;
        let (Some(o), Some(p)) = (self.list.get(row), self.list.get(parent)) else { return false };
        let place = o.world.seen_from(&p.world);
        let sibling = p.child;
        if let Some(p) = self.list.get_mut(parent) {
            p.child = row as u16;
        }
        if let Some(o) = self.list.get_mut(row) {
            (o.parent, o.sibling, o.local) = (parent as u16, sibling, place);
        }
        if more > 0 {
            let by = by.map_or(NO_ROW, |script| script as u16);
            let mut next = Some(row);
            while let Some(r) = next {
                if let Some(o) = self.list.get_mut(r) {
                    o.hung_by = by;
                }
                next = self.next_under(row, r);
            }
        }
        if let Some(local) = local {
            self.put(row, local, true, moved);
        }
        true
    }

    /// Takes an object off its parent; it stays where it is.
    pub fn let_go(&mut self, row: usize) {
        let Some(parent) = self.parent(row) else { return };
        if self.carried > 0 {
            let carriers = self.carriers(row);
            if carriers > 0 {
                self.carried -= carriers * self.count_with(row);
            }
        }
        let Some(o) = self.list.get_mut(row) else { return };
        let after = std::mem::replace(&mut o.sibling, NO_ROW);
        o.parent = NO_ROW;
        o.local = o.world;
        if let Some(p) = self.list.get_mut(parent)
            && usize::from(p.child) == row
        {
            p.child = after;
            return;
        }
        let mut before = self.link(parent, |o| o.child);
        while let Some(o) = before.and_then(|b| self.list.get_mut(b)) {
            if usize::from(o.sibling) == row {
                o.sibling = after;
                return;
            }
            before = Some(usize::from(o.sibling));
            self.work = self.work.saturating_add(1);
        }
    }

    /// Sets or takes away one reason to be off; whether that changed anything.
    pub fn switch(&mut self, row: usize, reason: u8, on: bool) -> bool {
        let Some(o) = self.list.get_mut(row) else { return false };
        let before = o.off;
        o.off = if on { before & !reason } else { before | reason };
        let changed = o.off != before;
        self.switched += u64::from(changed);
        changed
    }

    /// Remembers that a script switched `part` of an object. Beyond the spare rows it is forgotten.
    pub fn switch_part(&mut self, actor: u64, part: u64, on: bool) {
        self.switched += u64::from(self.part_is_on(actor, part) != on);
        let key = part_key(actor, part);
        if let Some(row) = self.parts.get(key) {
            if let Some(is_off) = self.part_off.get_mut(row) {
                *is_off = !on;
            }
        } else if !on && self.part_off.len() < self.part_off.capacity() && self.parts.insert(key, self.part_off.len() as u16) {
            self.part_off.push(true);
        }
    }

    pub fn part_is_on(&self, actor: u64, part: u64) -> bool {
        !self.parts.get(part_key(actor, part)).and_then(|row| self.part_off.get(row)).is_some_and(|is_off| *is_off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: V3, b: V3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3)
    }

    /// Guards the table: every name of a full map is found again, a stranger isn't, and one that scripts add is.
    #[test]
    fn every_object_is_found() {
        let actors: Vec<u64> = (1..=4000u64).map(|i| i << 32).collect();
        let mut o = Objects::new(16, &actors, 7).expect("a table");
        for (i, a) in actors.iter().enumerate() {
            assert_eq!(o.row(*a, None), Some(16 + i));
        }
        assert_eq!(o.row(99, None), None);
        let added = o.find_or_add(99).expect("spare rows");
        assert_eq!((o.row(99, None), o.find_or_add(0), o.find_or_add(NOBODY)), (Some(added), None, None));
        o.switch_part(99, 5, false);
        assert!(!o.part_is_on(99, 5) && o.part_is_on(99, 6) && o.part_is_on(98, 5));
        o.switch_part(99, 5, true);
        assert!(o.part_is_on(99, 5));
    }

    /// Guards hanging objects: they follow over several levels, keep their place when let go, and never hang in a ring.
    #[test]
    fn hung_objects_follow() {
        let mut o = Objects::new(0, &[1, 2, 3], 1).expect("a table");
        let at = |at: V3| Place { at, ..Place::default() };
        o.put(0, at([10.0, 0.0, 0.0]), false, |_, _| ());
        assert!(o.hang(1, 0, Some(at([0.0, 0.0, 2.0])), None, |_, _| ()));
        assert!(o.hang(2, 1, Some(at([0.0, 1.0, 0.0])), None, |_, _| ()));
        assert!(!o.hang(0, 2, None, None, |_, _| ()), "a ring");
        let mut told = Vec::new();
        o.put(0, Place { turn: from_angles([0.0, 90.0, 0.0]), ..Place::default() }, false, |row, _| told.push(row));
        assert_eq!(told, [0, 1, 2]);
        assert!(near(o.get(2).unwrap().world.at, [2.0, 1.0, 0.0]), "{:?}", o.get(2));
        assert!(o.hang(2, 0, None, None, |_, _| ()) && o.hang(1, 0, None, None, |_, _| ()));
        told.clear();
        o.put(0, Place::default(), false, |row, _| told.push(row));
        assert_eq!(told, [0, 1, 2], "both hang on the first now");
        o.let_go(2);
        o.let_go(1);
        o.put(0, at([50.0, 0.0, 0.0]), false, |_, _| ());
        assert!(near(o.get(1).unwrap().world.at, [0.0, 0.0, 2.0]) && near(o.get(2).unwrap().world.at, [0.0, 1.0, 2.0]));
    }

    /// Guards the frame: everything that moves with an object is counted, and no chain makes hanging one more thing slow.
    #[test]
    fn what_hangs_on_an_object_is_counted() {
        let actors: Vec<u64> = (1..=400).collect();
        let mut o = Objects::new(0, &actors, 3).unwrap();
        let place = |x: f32| Place { at: [x, 0.0, 0.0], ..Place::default() };
        assert!((1..=200).all(|row| o.hang(row, 0, None, None, |_, _| ())));
        o.work = 0;
        o.put(0, place(1.0), false, |_, _| ());
        assert_eq!(o.work, 201 * MOVED);
        let deep = (201..400).chain(1..200).zip((200..400).chain(1..200)).take_while(|(row, on)| o.hang(*row, *on, None, None, |_, _| ())).count();
        assert_eq!(deep, MOST_ABOVE - 1, "200 hangs on 0, and each of these on the one before");
    }

    /// Guards the frame against objects that follow a player or the disc: there is room for so many, it comes back when some
    /// are let go, and the script that hung most is known.
    #[test]
    fn players_and_the_disc_carry_so_many() {
        const DISC: usize = 2;
        const FIRST: usize = 3;
        let actors: Vec<u64> = (1..=2 * MOST_CARRIED as u64).collect();
        let mut o = Objects::new(2, &actors, 3).unwrap();
        o.set_disc(DISC).unwrap();
        let hang = |o: &mut Objects, row: usize, on: usize, by: usize| o.hang(row, on, None, Some(by), |_, _| ());
        let half = MOST_CARRIED / 2;
        // A tree that nobody carries may be of any size; as a whole it is too much.
        let tree = FIRST + half..FIRST + half + MOST_CARRIED + 1;
        assert!(tree.clone().skip(1).all(|row| hang(&mut o, row, tree.start, 9)));
        assert_eq!((o.carried, o.who_hung_most()), (0, None));
        assert!(!hang(&mut o, tree.start, 0, 9));

        assert!((FIRST..FIRST + half - 1).all(|row| hang(&mut o, row, DISC, 5)));
        assert_eq!(o.carried, half - 1);
        assert!(hang(&mut o, DISC, 1, 6), "the disc and what hangs on it count for the player too");
        assert_eq!((o.carried, o.who_hung_most()), (MOST_CARRIED - 1, Some(6)));
        assert!(hang(&mut o, tree.end - 1, 0, 7) && !hang(&mut o, tree.end - 2, 0, 7));
        assert!(hang(&mut o, FIRST, 0, 7), "from the disc to a player");
        assert_eq!(o.carried, MOST_CARRIED - 1);
        o.let_go(DISC);
        assert_eq!(o.carried, half);
        (FIRST..tree.end).for_each(|row| o.let_go(row));
        assert_eq!((o.carried, o.who_hung_most()), (0, None));
    }

    /// Guards the walls of moved objects: both forms of a place lead to the same points.
    #[test]
    fn frames_lead_where_places_do() {
        let place = Place { at: [3.0, -4.0, 5.0], turn: from_angles([20.0, 70.0, -40.0]), size: [2.0, 0.5, 3.0] };
        let (out, back) = place.frames();
        let p = [1.5, -2.5, 0.5];
        assert!(near(out.point(p), place.outward(p)));
        assert!(near(back.point(p), place.inward(p)));
        assert!(near(back.after(&out).point(p), p));
    }

    /// Guards the rotation sums against each other: every way to write a turn gives the same one.
    #[test]
    fn turns_agree() {
        for degrees in [[0.0, 0.0, 0.0], [30.0, -120.0, 50.0], [-80.0, 10.0, 170.0], [90.0, 40.0, 0.0]] {
            let q = from_angles(degrees);
            let again = from_angles(to_angles(q));
            let looked = looking(turn(q, [0.0, 0.0, 1.0]), turn(q, [0.0, 1.0, 0.0]));
            for v in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
                assert!(near(turn(q, v), turn(again, v)), "{degrees:?}: {:?}", to_angles(q));
                assert!(near(turn(q, v), turn(looked, v)), "{degrees:?} looking");
            }
        }
        let half = step_towards(NO_TURN, about([0.0, 1.0, 0.0], 1.0), 0.5);
        assert!(near(turn(half, [0.0, 0.0, 1.0]), [0.5f32.sin(), 0.0, 0.5f32.cos()]));
        assert_eq!(looking([0.0; 3], [0.0; 3]), NO_TURN);
        assert_eq!(whole_turn([f32::NAN; 4]), NO_TURN);
    }
}
