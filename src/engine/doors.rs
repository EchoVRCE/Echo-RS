//! Walls that belong to a map's objects (doors, lids, lifts): scripts switch
//! and move them. They come from a map file only.
//!
//! Such a wall keeps the grid it was loaded with. A line or a ball that comes
//! near it is brought into the space it was loaded in, so moving one costs
//! the same however many triangles it has.
//!
//! How many walls there are and where, the map's maker decides. So every
//! search takes what it looks at from a count for the whole match and frame
//! (`MapWalls::looks`), and every wall that comes goes through one gate
//! (`MapWalls::copy`).

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use echo_server_map::{Body, Collision, limits};

use super::{MOST_LOOKS, MOST_NEAR, Tri, Walls, closest, normal, take};
use crate::engine::body;

/// Who searches the walls. Each has a count of his own, so that nobody uses up what the others need.
#[derive(Clone, Copy)]
enum Who {
    /// The disc.
    Objects,
    /// Shots and blasts of the server's rules.
    Shots,
    Scripts,
}

/// What each may look at in one frame.
const LOOKS: [u32; 3] = [MOST_LOOKS / 2, MOST_LOOKS, MOST_LOOKS / 2];
/// What a search costs a script when nothing may be looked at any more.
const LOOKS_FOR_NOTHING: u32 = 16;

type V3 = [f32; 3];

/// From one space into another: turned and stretched, then moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub rows: [[f32; 3]; 3],
    pub at: V3,
}

impl Frame {
    pub const SAME: Frame = Frame { rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], at: [0.0; 3] };

    /// A direction with its length.
    fn along(&self, v: V3) -> V3 {
        self.rows.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
    }

    pub fn point(&self, p: V3) -> V3 {
        let v = self.along(p);
        std::array::from_fn(|k| v[k] + self.at[k])
    }

    /// First `inner`, then this one.
    pub fn after(&self, inner: &Frame) -> Frame {
        let columns: [V3; 3] = std::array::from_fn(|c| self.along(inner.rows.map(|r| r[c])));
        Frame { rows: std::array::from_fn(|r| columns.map(|c| c[r])), at: self.point(inner.at) }
    }

    fn is_finite(&self) -> bool {
        self.rows.iter().flatten().chain(&self.at).all(|x| x.is_finite())
    }
}

/// What kinds of body something is, a bit for each, and which kinds it has nothing to do with. With the highest bit it is
/// the other way round: it meets only those.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Filter {
    pub types: u32,
    pub excluded: u32,
}

impl Filter {
    const ONLY: u32 = 1 << 31;

    fn ignores(self, other: Filter) -> bool {
        let named = self.excluded & other.types & !Self::ONLY != 0;
        named == (self.excluded & Self::ONLY == 0)
    }

    /// The two go through each other: either may say so.
    pub fn passes(self, other: Filter) -> bool {
        self.ignores(other) || other.ignores(self)
    }
}

/// The smallest and largest corner of the box around these points. None: there are none.
pub fn box_around(points: impl Iterator<Item = V3>) -> Option<(V3, V3)> {
    points.fold(None, |bounds: Option<(V3, V3)>, p| {
        let (lo, hi) = bounds.unwrap_or((p, p));
        Some((std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k]))))
    })
}

/// One body of an object.
#[derive(Clone)]
pub struct Door {
    /// The object it belongs to.
    pub actor: u64,
    pub on: bool,
    /// The disc and loose objects fly through it.
    objects_pass: bool,
    filter: Filter,
    walls: Arc<Walls>,
    /// From where the file has it to where it stands now, and back.
    out: Frame,
    back: Frame,
    /// The corners of the box around it now.
    lo: V3,
    hi: V3,
    drift: Option<Drift>,
}

/// How a wall came to where it stands, for what it meets on the way.
#[derive(Clone)]
struct Drift {
    /// `out` and `back` before.
    out: Frame,
    back: Frame,
    /// So many times this way in a second.
    per_second: f32,
}

/// Anything faster was put there, and pushes nothing.
const DRIFT_MAX: f32 = 100.0;
/// The main disc among the pairs of objects that pass through each other, whatever the map calls it.
pub const MAIN_DISC: u64 = 0;
/// Most such pairs.
const MOST_APART: usize = 256;
/// How close to a wall's surface a point is on it.
const ON_IT: f32 = 0.03;

/// A wall that ran over something: the place in front of it, the wall's speed there and which way it faces.
pub struct Caught {
    pub at: V3,
    pub speed: V3,
    pub n: V3,
}

impl Door {
    fn new(body: &Body) -> Option<Door> {
        let owner = body.object.as_ref()?;
        let walls = Walls::of_bodies([body].into_iter(), [].into_iter());
        let (lo, hi) = (walls.lo, walls.hi);
        Some(Door { actor: owner.object.actor, on: owner.on, objects_pass: body.objects_pass, filter: Filter::default(), walls: Arc::new(walls), out: Frame::SAME, back: Frame::SAME, lo, hi, drift: None })
    }

    /// Puts it somewhere else: `out` leads there from where the file has it, `back` the other way. With a `back` that
    /// isn't finite (the object has no size) it stops nothing.
    pub fn put(&mut self, out: Frame, back: Frame) {
        self.drift = None;
        (self.out, self.back) = (out, back);
        (self.lo, self.hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        if !out.is_finite() || !back.is_finite() {
            return;
        }
        for corner in 0..8 {
            let p = out.point(std::array::from_fn(|k| if corner >> k & 1 == 0 { self.walls.lo[k] } else { self.walls.hi[k] }));
            for k in 0..3 {
                self.lo[k] = self.lo[k].min(p[k]);
                self.hi[k] = self.hi[k].max(p[k]);
            }
        }
    }

    #[cfg(test)]
    pub fn lo_for_tests(&self) -> V3 {
        self.lo
    }

    /// The same for a wall that goes there and meets what is in its way.
    pub fn drift_to(&mut self, out: Frame, back: Frame, per_second: f32) {
        let before = Drift { out: self.out, back: self.back, per_second };
        self.put(out, back);
        let moved = (before.out != out).then_some(before);
        self.drift = moved.filter(|d| [self.lo, self.hi].iter().all(|p| body::len(d.speed(&back, *p)) < DRIFT_MAX));
    }

    /// Whether it is in the way of something with this filter, or of a shot (None).
    fn stops(&self, body: Option<Filter>) -> bool {
        body.is_none_or(|body| !self.objects_pass && !self.filter.passes(body))
    }

    /// Something in the box from `lo` to `hi` may touch it.
    fn near(&self, lo: V3, hi: V3) -> bool {
        self.on && (0..3).all(|k| lo[k] <= self.hi[k] && hi[k] >= self.lo[k])
    }
}

impl Drift {
    /// How fast the wall's point that is at `p` now goes.
    fn speed(&self, back: &Frame, p: V3) -> V3 {
        let was = self.out.point(back.point(p));
        std::array::from_fn(|k| (p[k] - was[k]) * self.per_second)
    }
}

/// What somebody's searches may still look at in this frame. Used up: whatever a search hasn't found by then isn't there
/// for it.
struct Looks {
    left: AtomicU32,
    /// Work done without looks for it.
    owed: AtomicU32,
}

impl Looks {
    fn new(looks: u32) -> Self {
        Looks { left: looks.into(), owed: 0.into() }
    }
}

impl Clone for Looks {
    fn clone(&self) -> Self {
        Looks { left: self.left.load(Relaxed).into(), owed: self.owed.load(Relaxed).into() }
    }
}

/// The walls of a match on a map from a file.
#[derive(Clone)]
pub struct MapWalls {
    /// By `Who`.
    looks: [Looks; 3],
    /// The scripts run, and what they had left at the last question.
    of_scripts: bool,
    had: u32,
    told: bool,
    /// The triangles of all doors.
    standing: usize,
    /// Some door may have a `drift`.
    drifting: bool,
    /// What never moves.
    level: Arc<Walls>,
    /// By object: those of one object stand side by side.
    pub doors: Vec<Door>,
    /// Pairs of objects that a script has pass through each other, both ways round and in order.
    apart: Vec<(u64, u64)>,
    /// The main disc's.
    disc: Filter,
}

impl MapWalls {
    pub fn new(collision: &Collision) -> MapWalls {
        let fixed = |pass: bool| collision.bodies.iter().filter(move |b| b.object.is_none() && b.objects_pass == pass);
        let level = Arc::new(Walls::of_bodies(fixed(false), fixed(true)));
        let mut doors: Vec<Door> = collision.bodies.iter().filter_map(Door::new).collect();
        doors.sort_by_key(|d| d.actor);
        let standing = doors.iter().map(|d| d.walls.triangles()).sum();
        MapWalls { looks: LOOKS.map(Looks::new), of_scripts: false, had: LOOKS[Who::Scripts as usize], told: false, standing, drifting: false, level, doors, apart: Vec::new(), disc: Filter::default() }
    }

    /// Whether two objects pass through each other. False: there are too many such pairs.
    pub fn keep_apart(&mut self, a: u64, b: u64, apart: bool) -> bool {
        for pair in [(a, b), (b, a)] {
            match (self.apart.binary_search(&pair), apart) {
                (Err(k), true) if self.apart.len() < 2 * MOST_APART => self.apart.insert(k, pair),
                (Err(_), true) => return false,
                (Ok(k), false) => drop(self.apart.remove(k)),
                _ => {}
            }
        }
        true
    }

    /// What an object's walls, or the main disc, go through from now on.
    pub fn set_filter(&mut self, actor: u64, is_disc: bool, filter: Filter) {
        if is_disc {
            self.disc = filter;
        }
        self.look(self.doors.len());
        self.doors.iter_mut().filter(|d| d.actor == actor).for_each(|d| d.filter = filter);
    }

    /// The filters are those of the map file. A door they already let the disc through needs no other reason to.
    pub fn know_who_passes(&mut self) {
        let disc = self.disc;
        self.doors.iter_mut().for_each(|d| d.objects_pass &= !d.filter.passes(disc));
    }

    /// The box around all walls of an object, where they stand now.
    pub fn box_of(&self, actor: u64) -> Option<(V3, V3)> {
        let doors = || self.doors.iter().filter(move |d| d.actor == actor);
        self.look(self.doors.len() + doors().map(|d| d.walls.triangles()).sum::<usize>());
        box_around(doors().flat_map(|d| d.walls.corners().map(|p| d.out.point(p))))
    }

    /// Memory it takes.
    pub fn bytes(&self) -> usize {
        self.level.bytes() + self.doors.iter().map(|d| size_of::<Door>() + d.walls.bytes()).sum::<usize>()
    }

    /// The searches of the next frame begin at a full count. True, once in a match: somebody had used his up in the last.
    pub fn new_frame(&mut self) -> bool {
        let used_up = self.looks.iter().any(|l| l.left.load(Relaxed) == 0);
        self.looks = LOOKS.map(Looks::new);
        self.had = LOOKS[Who::Scripts as usize];
        used_up && !std::mem::replace(&mut self.told, true)
    }

    pub fn drifting(&self) -> bool {
        self.drifting
    }

    /// The walls stand until the next that moves.
    pub fn settle(&mut self) {
        if std::mem::take(&mut self.drifting) {
            self.doors.iter_mut().for_each(|d| d.drift = None);
        }
    }

    /// Door number `w` goes to another place in this frame.
    pub fn drift(&mut self, w: usize, on: bool, out: Frame, back: Frame, per_second: f32) {
        let Some(door) = self.doors.get_mut(w) else { return };
        door.on = on;
        door.drift_to(out, back, per_second);
        self.drifting |= door.drift.is_some();
    }

    /// From here on the scripts look, until `scripts_done`.
    pub fn scripts_begin(&mut self) {
        self.of_scripts = true;
    }

    pub fn scripts_done(&mut self) {
        self.of_scripts = false;
    }

    /// What the scripts have looked at since this was last asked, or in this frame.
    pub fn looked(&mut self) -> u32 {
        let looks = &mut self.looks[Who::Scripts as usize];
        let (left, owed) = (*looks.left.get_mut(), std::mem::take(looks.owed.get_mut()));
        (std::mem::replace(&mut self.had, left) - left).saturating_add(owed)
    }

    /// Something else looked through a list of `n` that the map file decides.
    pub fn look(&self, n: usize) {
        let looks = self.looks_of(false);
        let left = looks.left.load(Relaxed);
        looks.left.store(left.saturating_sub(n as u32), Relaxed);
        looks.owed.fetch_add((n as u32).saturating_sub(left), Relaxed);
    }

    /// Puts copies of the doors `of` beside the others, each changed by `change`. False: with them more would stand in
    /// the match than it can bear, so none does.
    pub fn copy(&mut self, of: Range<usize>, mut change: impl FnMut(usize, &mut Door)) -> bool {
        let Some(doors) = self.doors.get(of.clone()) else { return false };
        let standing = self.standing + doors.iter().map(|d| d.walls.triangles()).sum::<usize>();
        if standing > limits::STANDING_TRIANGLES || self.doors.len() + doors.len() > limits::STANDING_BODIES {
            return false;
        }
        self.standing = standing;
        for k in of {
            let mut door = self.doors[k].clone();
            change(k, &mut door);
            self.doors.push(door);
        }
        true
    }

    /// Takes away the doors from number `from` on whose object is `gone`.
    pub fn remove(&mut self, from: usize, gone: impl Fn(u64) -> bool) {
        if self.doors.len() > from {
            self.standing -= self.doors.extract_if(from.., |door| gone(door.actor)).map(|d| d.walls.triangles()).sum::<usize>();
        }
    }

    fn looks_of(&self, objects: bool) -> &Looks {
        let who = match (self.of_scripts, objects) {
            (true, _) => Who::Scripts,
            (false, true) => Who::Objects,
            (false, false) => Who::Shots,
        };
        &self.looks[who as usize]
    }

    fn surfaces(&self, objects: bool) -> Surfaces<'_> {
        let filter = objects.then_some(self.disc);
        Surfaces { level: Some(&self.level), doors: &self.doors, apart: &self.apart, passes: &[], drifting: self.drifting, objects: filter, looks: Some(self.looks_of(objects)), without: None }
    }
}

/// What stands in the way in a match: a level's own surfaces, and the walls of its objects.
#[derive(Clone, Copy, Default)]
pub struct Surfaces<'a> {
    level: Option<&'a Walls>,
    doors: &'a [Door],
    /// See [`MapWalls::keep_apart`], and those of the pairs that concern who flies here.
    apart: &'a [(u64, u64)],
    passes: &'a [(u64, u64)],
    drifting: bool,
    /// For the disc and loose objects: what they go through. None: for shots.
    objects: Option<Filter>,
    /// The count of who searches, on a map from a file.
    looks: Option<&'a Looks>,
    /// The object whose walls don't count.
    without: Option<u64>,
}

impl<'a> From<Option<&'a Walls>> for Surfaces<'a> {
    fn from(level: Option<&'a Walls>) -> Self {
        Surfaces { level, ..Surfaces::default() }
    }
}

impl<'a> From<&'a Walls> for Surfaces<'a> {
    fn from(level: &'a Walls) -> Self {
        Some(level).into()
    }
}

/// What stops a shot or a blast on `level`; `map`: the walls its file has.
pub fn for_shots(map: Option<&MapWalls>, level: u64) -> Surfaces<'_> {
    map.map_or_else(|| super::of(level).into(), |m| m.surfaces(false))
}

/// What the disc and loose objects bounce off.
pub fn for_objects(map: Option<&MapWalls>, level: u64) -> Surfaces<'_> {
    map.map_or_else(|| super::solid(level).into(), |m| m.surfaces(true))
}

/// What the main disc bounces off.
pub fn for_disc(map: Option<&MapWalls>, level: u64) -> Surfaces<'_> {
    for_objects(map, level).of(MAIN_DISC)
}

fn lets_through(objects: Option<Filter>, passes: &[(u64, u64)], door: &Door) -> bool {
    !door.stops(objects) || passes.iter().any(|p| p.1 == door.actor)
}

impl<'a> Surfaces<'a> {
    /// As this object meets them: without the walls of those it passes through.
    pub fn of(self, actor: u64) -> Self {
        let from = self.apart.partition_point(|p| p.0 < actor);
        let to = self.apart.partition_point(|p| p.0 <= actor);
        Surfaces { passes: self.apart.get(from..to).unwrap_or(&[]), ..self }
    }

    /// The same without the walls of one object, for what `blocked` and `first_hit` find.
    pub fn without(self, actor: u64) -> Self {
        Surfaces { without: Some(actor), ..self }
    }

    /// The same for something else than the main disc.
    pub fn met_by(self, filter: Filter) -> Self {
        Surfaces { objects: self.objects.map(|_| filter), ..self }
    }

    /// Every search goes through here: it gets what may still be looked at, and leaves the rest for the next.
    fn search<T>(&self, how: impl FnOnce(&mut u32) -> T) -> T {
        self.work(MOST_LOOKS, how)
    }

    /// The same for work of the caller on what a search gave him. A level without a count allows `most`.
    pub fn work<T>(&self, most: u32, how: impl FnOnce(&mut u32) -> T) -> T {
        let Some(looks) = self.looks else { return how(&mut { most }) };
        let mut left = looks.left.load(Relaxed);
        if left == 0 {
            looks.owed.fetch_add(LOOKS_FOR_NOTHING, Relaxed);
        }
        let found = how(&mut left);
        looks.left.store(left, Relaxed);
        found
    }

    /// The walls are a map file's, and there is a count of what may be looked at.
    pub fn counted(&self) -> bool {
        self.looks.is_some()
    }

    /// See [`Walls::contains`]. A level without surfaces of its own has no end.
    pub fn contains(&self, p: V3) -> bool {
        self.level.is_none_or(|w| w.triangles() == 0 || w.contains(p))
    }

    /// Nothing more can be looked at in this frame: what was found last may not be all there is.
    pub fn used_up(&self) -> bool {
        self.looks.is_some_and(|l| l.left.load(Relaxed) == 0)
    }

    fn doors_near(&self, lo: V3, hi: V3, looks: &mut u32) -> impl Iterator<Item = &'a Door> + use<'a> {
        let (objects, passes, without) = (self.objects, self.passes, self.without);
        let doors = if take(looks, self.doors.len() as u32) { self.doors } else { &[] };
        doors.iter().filter(move |d| d.near(lo, hi) && !lets_through(objects, passes, d) && without != Some(d.actor))
    }

    fn drifters(&self) -> impl Iterator<Item = (&'a Door, &'a Drift)> + use<'a> {
        let (objects, passes) = (self.objects, self.passes);
        let doors = if self.drifting { self.doors } else { &[] };
        doors.iter().filter(move |d| d.on && !lets_through(objects, passes, d)).filter_map(|d| Some((d, d.drift.as_ref()?)))
    }

    /// How fast the wall goes whose surface something at `p` is `deep` in.
    pub fn speed_at(&self, p: V3, deep: f32) -> V3 {
        if !self.drifting {
            return [0.0; 3];
        }
        self.search(|looks| {
            let within = deep + ON_IT;
            let (lo, hi) = (p.map(|x| x - within), p.map(|x| x + within));
            let mut near = self.drifters().filter(|(d, _)| d.near(lo, hi));
            let on = near.find(|(door, _)| {
                let grown = door.back.rows.iter().flatten().map(|x| x * x).sum::<f32>().sqrt();
                !door.walls.near(door.back.point(p), within * grown, false, MOST_NEAR, looks).is_empty()
            });
            on.map_or([0.0; 3], |(door, drift)| drift.speed(&door.back, p))
        })
    }

    /// The wall that ran over the middle `p` of something in this frame. `extent`: how far that reaches against a direction.
    pub fn caught(&self, p: V3, extent: impl Fn(V3) -> f32) -> Option<Caught> {
        self.drifters().find_map(|(door, drift)| {
            // In the wall's own space the wall stands and the thing comes to it.
            let (from, to) = (drift.back.point(p), door.back.point(p));
            let d: V3 = std::array::from_fn(|k| to[k] - from[k]);
            let (_, tri) = self.search(|looks| door.walls.first_triangle(from, d, false, looks))?;
            let n = normal(&tri.map(|x| door.out.point(x)), door.out.along(d))?;
            let x = door.out.point(tri[0]);
            let away = extent(n) + 1e-3 - (0..3).map(|k| (p[k] - x[k]) * n[k]).sum::<f32>();
            Some(Caught { at: std::array::from_fn(|k| p[k] + n[k] * away), speed: drift.speed(&door.back, p), n })
        })
    }

    /// Nothing that something with this `reach` would be in when it goes from `a` to `b`.
    pub fn is_free(&self, a: V3, b: V3, reach: f32) -> bool {
        let way: V3 = std::array::from_fn(|k| b[k] - a[k]);
        let length = body::len(way);
        let to = std::array::from_fn(|k| b[k] + way[k] / length.max(1e-6) * reach);
        // The wall it was caught by may lie between, so only what stands counts.
        let level = self.level.is_some_and(|w| self.search(|looks| w.blocks(a, to, 0.0, self.objects.is_some(), looks)));
        !level && !self.used_up()
    }

    /// The nearest places beside each moving wall that is around `p`, `reach` away from its box.
    pub fn beside(&self, p: V3, reach: f32) -> Vec<V3> {
        let around = self.drifters().filter(|(d, _)| d.near(p, p));
        let mut places: Vec<V3> = around
            .flat_map(|(d, _)| {
                (0..3).flat_map(move |k| [d.lo[k] - reach - 1e-3, d.hi[k] + reach + 1e-3].map(|x| std::array::from_fn(|i| if i == k { x } else { p[i] })))
            })
            .collect();
        let away = |q: &V3| body::len(std::array::from_fn(|k| q[k] - p[k]));
        places.sort_by(|a, b| away(a).total_cmp(&away(b)));
        places
    }

    /// See [`Walls::blocked`].
    pub fn blocked(&self, a: V3, b: V3, skip: f32) -> bool {
        let (lo, hi) = (std::array::from_fn(|k| a[k].min(b[k])), std::array::from_fn(|k| a[k].max(b[k])));
        let length = (0..3).map(|k| (b[k] - a[k]).powi(2)).sum::<f32>().sqrt();
        self.search(|looks| {
            self.level.is_some_and(|w| w.blocks(a, b, skip, self.objects.is_some(), looks))
                || length > skip + skip
                    && self.doors_near(lo, hi, looks).any(|door| {
                        let (a, b) = (door.back.point(a), door.back.point(b));
                        door.walls.crosses(a, std::array::from_fn(|k| b[k] - a[k]), skip / length, false, looks)
                    })
        })
    }

    /// See [`Walls::first_hit`].
    pub fn first_hit(&self, a: V3, d: V3) -> Option<(f32, V3)> {
        let (lo, hi) = (std::array::from_fn(|k| a[k].min(a[k] + d[k])), std::array::from_fn(|k| a[k].max(a[k] + d[k])));
        self.search(|looks| {
            let mut best = self.level.and_then(|w| w.first_triangle(a, d, self.objects.is_some(), looks)).and_then(|(t, tri)| Some((t, normal(&tri, d)?)));
            for door in self.doors_near(lo, hi, looks) {
                if let Some((t, tri)) = door.walls.first_triangle(door.back.point(a), door.back.along(d), false, looks)
                    && best.is_none_or(|(first, _)| t < first)
                    && let Some(n) = normal(&tri.map(|p| door.out.point(p)), d)
                {
                    best = Some((t, n));
                }
            }
            best
        })
    }

    /// See [`Walls::around`]; at most `MOST_NEAR` surfaces of a map file's walls. None: enough was looked at in this frame, so nobody knows.
    pub fn around(&self, p: V3, r: f32) -> Option<Vec<Tri>> {
        let most = if self.counted() { MOST_NEAR } else { usize::MAX };
        self.search(|looks| {
            let mut near: Vec<Tri> = self.level.map(|w| w.surfaces_near(p, r, self.objects.is_some(), most, looks)).unwrap_or_default();
            for door in self.doors_near(p.map(|x| x - r), p.map(|x| x + r), looks) {
                // At least as far as `r` reaches in the door's own space, however it is stretched.
                let grown = door.back.rows.iter().flatten().map(|x| x * x).sum::<f32>().sqrt();
                let of_door = door.walls.near(door.back.point(p), r * grown, false, MOST_NEAR, looks);
                let tris = of_door.into_iter().map(|i| door.walls.tris[i as usize].map(|v| door.out.point(v)));
                near.extend(tris.filter(|t| {
                    let c = closest(t, p);
                    (0..3).map(|k| (p[k] - c[k]).powi(2)).sum::<f32>() < r * r
                }));
                if near.len() >= MOST_NEAR {
                    near.truncate(MOST_NEAR);
                    break;
                }
            }
            (*looks > 0).then_some(near)
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A door of 2 x 2 m at x = 5 and a wall of the same size at x = 20, both square to the x axis.
    fn yard(objects_pass: bool) -> MapWalls {
        let plate = |x: i16| vec![[x, -100, -100], [x, 100, -100], [x, 100, 100], [x, -100, 100]];
        let body = |x: i16, object| Body { vertices: plate(x), triangles: vec![[0, 1, 2], [0, 2, 3]], objects_pass, object };
        let object = echo_server_map::MapObject { actor: 7, level: 0, handle: None };
        let door = echo_server_map::BodyObject { target: "door".into(), object, on: true };
        MapWalls::new(&Collision { bodies: vec![body(500, Some(door)), body(2000, None)], triangles: 4, grid_entries: 0 })
    }

    /// 16 objects of 4,096 tiny triangles in one cell, then a wall.
    pub fn thicket() -> MapWalls {
        let object = echo_server_map::MapObject { actor: 7, level: 0, handle: None };
        let door = echo_server_map::BodyObject { target: "door".into(), object, on: true };
        let speck = || Body {
            vertices: vec![[500, 10, 10], [505, 10, 10], [500, 15, 10]],
            triangles: vec![[0, 1, 2]; 4096],
            objects_pass: false,
            object: Some(door.clone()),
        };
        let mut bodies: Vec<Body> = (0..16).map(|_| speck()).collect();
        bodies.push(Body { vertices: vec![[600, -100, -100], [600, 200, -100], [600, 200, 200], [600, -100, 200]], triangles: vec![[0, 1, 2], [0, 2, 3]], objects_pass: false, object: None });
        MapWalls::new(&Collision { bodies, triangles: 65_538, grid_entries: 0 })
    }

    fn left(map: &MapWalls) -> [u32; 3] {
        [0, 1, 2].map(|who| map.looks[who].left.load(Relaxed))
    }

    /// Guards the frame, and the disc, against walls made to be slow. A match looks at so many in a frame and no more, and
    /// nothing flies through.
    #[test]
    fn a_frame_looks_at_so_many_walls_and_no_more() {
        let mut map = thicket();
        let shot = |map: &MapWalls| for_shots(Some(map), 0).blocked([5.045, 0.145, -1.0], [5.045, 0.145, 1.0], 0.1);

        map.scripts_begin();
        for _ in 0..1000 {
            assert!(!shot(&map));
        }
        assert!(map.looked() > LOOKS[2]);
        // Nothing is left to look at: a search, and a list the caller goes through all the same, still cost something.
        assert!(!shot(&map));
        assert_eq!(map.looked(), LOOKS_FOR_NOTHING);
        map.look(1000);
        assert_eq!(map.looked(), 1000);
        map.scripts_done();
        assert_eq!(left(&map), [LOOKS[0], LOOKS[1], 0], "the others have all of theirs");
        assert!(map.new_frame() && !map.new_frame(), "said once");

        let mut disc = crate::engine::body::Body { p: [4.0, 0.1, 0.1], v: [10.0, 0.0, 0.0], q: [0.0, 0.0, 0.0, 1.0], w: [0.0; 3] };
        for _ in 0..200 {
            map.new_frame();
            for _ in 0..4 {
                disc.fly(for_objects(Some(&map), 0), crate::engine::body::disc(), 1.0 / 120.0);
            }
            assert!(disc.p[0] < 6.0, "through the wall: {:?}", disc.p);
            assert_eq!(left(&map)[1..], LOOKS[1..], "shots and scripts have all of theirs");
        }
    }

    /// Guards the frame: the disc pays for the tests it makes. Turning and bouncing among triangles is several times the
    /// work of flying past the same ones.
    #[test]
    fn a_disc_pays_for_what_it_tests() {
        let speck = Body {
            vertices: vec![[500, 10, 10], [508, 10, 10], [508, 18, 10], [500, 18, 10]],
            triangles: (0..200).flat_map(|_| [[0, 1, 2], [0, 2, 3]]).collect(),
            objects_pass: false,
            object: None,
        };
        let map = MapWalls::new(&Collision { bodies: vec![speck], triangles: 400, grid_entries: 0 });
        let pays = |z: f32| {
            let before = left(&map)[0];
            let mut disc = crate::engine::body::Body { p: [5.04, 0.14, z], v: [0.0, 0.0, -1.0], q: [0.0, 0.0, 0.0, 1.0], w: [0.0; 3] };
            disc.fly(for_objects(Some(&map), 0), crate::engine::body::disc(), 1.0 / 120.0);
            before - left(&map)[0]
        };
        let (among, past) = (pays(0.1), pays(0.25));
        assert!(past > 400 && among > 4 * past, "{among} and {past}");
    }

    /// Guards honest maps on a busy PC: the server is 0.1 s late once, and the disc flies on over a finely made floor at
    /// 20 m/s instead of standing still.
    #[test]
    fn after_a_late_frame_the_disc_flies_on() {
        // 20 m of strips of 5 cm, 2 m wide.
        let floor = Body {
            vertices: (0..=400).flat_map(|k| (0..=8).map(move |z| [k * 5, 0, z * 25 - 100])).collect(),
            triangles: (0..400u16).flat_map(|k| (0..8).flat_map(move |z| [[k * 9 + z, k * 9 + z + 1, k * 9 + z + 9], [k * 9 + z + 1, k * 9 + z + 10, k * 9 + z + 9]])).collect(),
            objects_pass: false,
            object: None,
        };
        let map = MapWalls::new(&Collision { bodies: vec![floor], triangles: 6400, grid_entries: 0 });
        let mut disc = crate::engine::body::Body { p: [5.0, 0.4, 0.0], v: [20.0, 0.0, 0.0], q: [0.0, 0.0, 0.0, 1.0], w: [0.0, 20.0, 0.0] };
        disc.fly(for_objects(Some(&map), 0), crate::engine::body::disc(), 0.1);
        assert!((disc.p[0] - 7.0).abs() < 1e-3, "{disc:?}");
    }

    /// A closed box of 2 m around a point 20 m along x, and a wall across at `wall` cm if there is one.
    fn with_box(wall: Option<i16>) -> MapWalls {
        let corner = |i: u16| [1900 + 200 * (i & 1) as i16, -100 + 200 * (i >> 1 & 1) as i16, -100 + 200 * (i >> 2 & 1) as i16];
        let sides = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];
        let object = echo_server_map::BodyObject { target: "box".into(), object: echo_server_map::MapObject { actor: 7, level: 0, handle: None }, on: true };
        let triangles = sides.iter().flat_map(|s: &[u16; 4]| [[s[0], s[1], s[2]], [s[0], s[2], s[3]]]).collect();
        let mut bodies = vec![Body { vertices: (0..8).map(corner).collect(), triangles, objects_pass: false, object: Some(object) }];
        bodies.extend(wall.map(|x| Body { vertices: vec![[x, -900, -900], [x, 900, -900], [x, 900, 900], [x, -900, 900]], triangles: vec![[0, 1, 2], [0, 2, 3]], objects_pass: false, object: None }));
        MapWalls::new(&Collision { bodies, triangles: 14, grid_entries: 0 })
    }

    /// Lets the box go along x at `speed` for `seconds`, with the disc in the air. Where the disc is seen from the box's
    /// middle at the end; at no time is it in there, but for the frame it is caught in.
    fn meet(map: &mut MapWalls, disc: &mut body::Body, speed: f32, seconds: f32) -> V3 {
        const HZ: f32 = 120.0;
        let mut inside = 0;
        let mut middle = 0.0;
        for frame in 1..=(seconds * HZ) as usize {
            let gone = speed * frame as f32 / HZ;
            let (out, back) = moved(gone, 0.0, 0.0);
            map.new_frame();
            map.settle();
            map.drift(0, true, out, back, HZ);
            disc.fly(for_objects(Some(map), 0), body::disc(), 1.0 / HZ);
            middle = 20.0 + gone;
            let within = (disc.p[0] - middle).abs() < 0.98 && disc.p[1].abs() < 0.98 && disc.p[2].abs() < 0.98;
            inside = if within { inside + 1 } else { 0 };
            assert!(inside < 2, "in the box in frame {frame}: {disc:?}, middle {middle}");
        }
        [disc.p[0] - middle, disc.p[1], disc.p[2]]
    }

    fn disc_at(x: f32, v: f32) -> body::Body {
        body::Body { p: [x, 0.1, 0.05], v: [v, 0.0, 0.0], q: [0.0, 0.0, 0.0, 1.0], w: [0.0, 5.0, 0.0] }
    }

    /// Guards the disc against going through a moving box: it meets the box where that is, with the speed they have together.
    #[test]
    fn a_moving_box_meets_the_disc() {
        // Head on, the box at 3 m/s towards a disc of 10: half of 13 comes back, on top of the box's own 3.
        let mut disc = disc_at(10.0, 10.0);
        meet(&mut with_box(None), &mut disc, -3.0, 1.5);
        assert!((disc.v[0] + 9.5).abs() < 0.6, "{disc:?}");
        // From behind, into a box that goes away.
        let mut disc = disc_at(15.0, 10.0);
        meet(&mut with_box(None), &mut disc, 3.0, 1.5);
        assert!((disc.v[0] + 0.5).abs() < 0.6, "{disc:?}");
        // The box, faster than the disc, runs into its back and gives it more than its own speed.
        let mut disc = disc_at(22.0, 1.0);
        let seen = meet(&mut with_box(None), &mut disc, 12.0, 1.0);
        assert!(disc.v[0] > 12.0 && seen[0] > 1.0, "{disc:?}");
        // And one that hangs in the air. At 60 m/s the box goes half a metre in a frame, more than the disc is wide.
        for speed in [2.0, 60.0] {
            let mut disc = disc_at(22.0, 0.0);
            let seen = meet(&mut with_box(None), &mut disc, speed, 2.0 / speed.min(4.0));
            assert!(disc.v[0] > speed && seen[0] > 1.0, "{disc:?}");
        }
    }

    /// Guards the disc from being shut in: a box that drives it against a wall lets it out at the side.
    #[test]
    fn a_disc_between_box_and_wall_gets_out() {
        for speed in [1.0, 6.0, 30.0] {
            let mut map = with_box(Some(2300));
            let mut disc = disc_at(22.0, 0.0);
            // The box stops a hand's breadth into the wall, comes back and goes in again.
            for way in [1.0f32, -1.0, 1.0] {
                let start = if way < 0.0 { 2.1 } else { 0.0 };
                for frame in 1..=(2.1 / speed * 120.0f32) as usize + 1 {
                    let gone = start + way * (speed * frame as f32 / 120.0).min(2.1);
                    let (out, back) = moved(gone, 0.0, 0.0);
                    map.new_frame();
                    map.settle();
                    map.drift(0, true, out, back, 120.0);
                    disc.fly(for_objects(Some(&map), 0), body::disc(), 1.0 / 120.0);
                }
            }
            assert!(disc.p[0] < 23.0, "{speed}: through the wall: {disc:?}");
            let middle = 22.1;
            let within = (disc.p[0] - middle).abs() < 0.95 && disc.p[1].abs() < 0.95 && disc.p[2].abs() < 0.95;
            assert!(!within, "{speed}: in the box: {disc:?}");
        }
    }

    /// A door that a script puts somewhere else at once is no wind: the disc keeps its speed.
    #[test]
    fn a_wall_that_jumps_pushes_nothing() {
        let mut map = with_box(None);
        let (out, back) = moved(10.0, 0.0, 0.0);
        map.drift(0, true, out, back, 120.0);
        assert!(!map.drifting());
        let mut disc = disc_at(25.0, 1.0);
        disc.fly(for_objects(Some(&map), 0), body::disc(), 1.0 / 120.0);
        assert_eq!(disc.v[0], 1.0);
    }

    /// Guards the server's memory: copies come to an end, and there is room again when some are gone.
    #[test]
    fn a_match_has_room_for_so_many_walls() {
        let mut map = yard(false);
        let mut id = 100;
        let mut fill = |map: &mut MapWalls| {
            let before = map.doors.len();
            while map.copy(0..1, |_, door| door.actor = id) {
                id += 1;
            }
            map.doors.len() - before
        };
        assert_eq!(fill(&mut map), limits::STANDING_BODIES - 1);
        map.remove(1, |actor| actor < 110);
        assert_eq!((map.doors[0].actor, fill(&mut map)), (7, 10));
    }

    fn moved(x: f32, y: f32, z: f32) -> (Frame, Frame) {
        (Frame { at: [x, y, z], ..Frame::SAME }, Frame { at: [-x, -y, -z], ..Frame::SAME })
    }

    /// Guards doors: closed they stop shots and the disc, open or moved away they don't, and they stop at the new place.
    #[test]
    fn a_door_stops_things_where_it_stands() {
        let mut map = yard(false);
        let shot = |map: &MapWalls| for_shots(Some(map), 0).blocked([0.0; 3], [10.0, 0.0, 0.0], 0.1);
        let hit = |map: &MapWalls, y: f32| for_objects(Some(map), 0).first_hit([0.0, y, 0.0], [40.0, 0.0, 0.0]);
        assert!(shot(&map));
        assert_eq!(hit(&map, 0.0), Some((0.125, [-1.0, 0.0, 0.0])));
        let of = |map: &MapWalls, actor: u64| for_objects(Some(map), 0).of(actor).first_hit([0.0; 3], [40.0, 0.0, 0.0]).unwrap().0;
        let door = map.doors[0].actor;
        assert!(map.keep_apart(door, MAIN_DISC, true));
        assert_eq!([of(&map, MAIN_DISC), of(&map, 5)], [0.5, 0.125], "only the disc passes through the door");
        assert!(map.keep_apart(MAIN_DISC, door, false));
        assert_eq!(of(&map, MAIN_DISC), 0.125);
        map.doors[0].on = false;
        assert!(!shot(&map));
        assert_eq!(hit(&map, 0.0), Some((0.5, [-1.0, 0.0, 0.0])), "the wall behind it");
        map.doors[0].on = true;
        let (out, back) = moved(1.0, 30.0, 0.0);
        map.doors[0].put(out, back);
        assert!(!shot(&map));
        assert_eq!(hit(&map, 30.0), Some((0.15, [-1.0, 0.0, 0.0])));
        assert_eq!(for_objects(Some(&map), 0).around([6.0, 30.0, 0.0], 0.5).unwrap().len(), 2);

        // Turned about z by a quarter and three times as big: now it lies square to y, at y = 15.
        let out = Frame { rows: [[0.0, -3.0, 0.0], [3.0, 0.0, 0.0], [0.0, 0.0, 3.0]], at: [0.0; 3] };
        let third = 1.0 / 3.0;
        let back = Frame { rows: [[0.0, third, 0.0], [-third, 0.0, 0.0], [0.0, 0.0, third]], at: [0.0; 3] };
        map.doors[0].put(out, back);
        let up = for_objects(Some(&map), 0).first_hit([2.5, 0.0, 2.0], [0.0, 20.0, 0.0]);
        assert!(up.is_some_and(|(t, n)| (t - 0.75).abs() < 1e-5 && (n[1] + 1.0).abs() < 1e-5), "{up:?}");
        assert_eq!(for_objects(Some(&map), 0).around([0.0, 14.9, 0.0], 0.2).unwrap().len(), 2);
        assert_eq!(for_objects(Some(&map), 0).around([0.0, 14.0, 0.0], 0.2).unwrap().len(), 0);
        map.doors[0].put(out, Frame { rows: [[f32::INFINITY; 3]; 3], at: [0.0; 3] });
        assert_eq!(hit(&map, 0.0), Some((0.5, [-1.0, 0.0, 0.0])), "a door without a size");
    }

    /// The server's own flight of the disc: back off a shut door, on through an open one.
    #[test]
    fn the_disc_bounces_off_a_shut_door() {
        use crate::engine::body::{self, Body};

        let mut map = yard(false);
        let throw = |map: &MapWalls| {
            let mut disc = Body { p: [4.0, 0.0, 0.0], v: [10.0, 0.0, 0.0], q: [0.0, 0.0, 0.0, 1.0], w: [0.0; 3] };
            for _ in 0..45 {
                disc.fly(for_objects(Some(map), 0), body::disc(), 1.0 / 90.0);
            }
            disc
        };
        let back = throw(&map);
        assert!(back.v[0] < -1.0 && back.p[0] < 5.0, "{back:?}");
        map.doors[0].on = false;
        let on = throw(&map);
        assert!(on.v[0] == 10.0 && (on.p[0] - 9.0).abs() < 1e-3, "{on:?}");
    }

    #[test]
    fn some_walls_let_objects_through() {
        let map = yard(true);
        assert!(for_shots(Some(&map), 0).blocked([0.0; 3], [10.0, 0.0, 0.0], 0.1));
        assert!(for_objects(Some(&map), 0).first_hit([0.0; 3], [40.0, 0.0, 0.0]).is_none());
    }
}
