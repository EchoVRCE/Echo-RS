//! Each Combat map's solid level collision (`tools/gen_combat_collision.py`,
//! from the level's `CPhysicsResource`): what stands between an explosion and
//! a player. Native's blasts stop at walls; the server needs the same to keep
//! a DETONATOR from hurting players on the other side of one.
//!
//! The triangles go in a grid of `CELL`-metre cells (each triangle in every
//! cell its bounds touch); a line is tested against the triangles of the
//! cells it passes. A map is loaded the first time one of its matches asks.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use super::combat::{LEVEL_COMBUSTION, LEVEL_DYSON, LEVEL_FISSION, LEVEL_GAUSS};

#[path = "doors.rs"]
pub mod doors;

const CELL: f32 = 2.0;
/// A line this close to a cell (m) also counts as in it.
const NEAR: f32 = 0.01;
/// What one search may look at, a triangle or a cell at about 5 ns. No real map comes near it. In the walls of a map file
/// all shots and blasts of a frame share as much (`doors::MapWalls`).
const MOST_LOOKS: u32 = 262_144;
/// Finding the surfaces around a point: looks for each triangle tested and each cell.
const LOOKS_NEAR: u32 = 2;
/// Surfaces one search around a point gives, at most, on a map file's walls.
const MOST_NEAR: usize = 8_192;

pub type Tri = [[f32; 3]; 3];

pub struct Walls {
    /// The walls these stand in, if they are only what comes and goes there.
    base: Option<&'static Walls>,
    tris: Vec<Tri>,
    /// So many of them, the first ones, are solid. The disc and loose objects fly through the others.
    solid: u32,
    grid: Grid,
    /// The corners of the box around every triangle.
    lo: [f32; 3],
    hi: [f32; 3],
}

/// `level`'s walls, if it is a Combat map, the social lobby or the arena
/// (every surface there, for telling a disc's bounce from a turn in the
/// air). Each with the sections it loads (see `tools/gen_combat_collision.py`).
pub fn of(level: u64) -> Option<&'static Walls> {
    static DYSON: OnceLock<Walls> = OnceLock::new();
    static COMBUSTION: OnceLock<Walls> = OnceLock::new();
    static FISSION: OnceLock<Walls> = OnceLock::new();
    static GAUSS: OnceLock<Walls> = OnceLock::new();
    static ARENA: OnceLock<Walls> = OnceLock::new();
    static LOBBY: OnceLock<Walls> = OnceLock::new();
    let (cell, bytes): (&OnceLock<Walls>, &[u8]) = match level {
        LEVEL_DYSON => (&DYSON, include_bytes!("data/combat_dyson_collision.bin")),
        LEVEL_COMBUSTION => (&COMBUSTION, include_bytes!("data/combat_combustion_collision.bin")),
        LEVEL_FISSION => (&FISSION, include_bytes!("data/combat_fission_collision.bin")),
        LEVEL_GAUSS => (&GAUSS, include_bytes!("data/combat_gauss_collision.bin")),
        super::msg::LEVEL_ARENA => (&ARENA, include_bytes!("data/arena_collision.bin")),
        super::msg::LEVEL_SOCIAL => (&LOBBY, include_bytes!("data/lobby_collision.bin")),
        _ => return None,
    };
    Some(cell.get_or_init(|| Walls::parse(bytes)))
}

/// What a loose object bounces off on `level`: its solid surfaces only.
/// The arena's file for `of` also has bodies the disc flies through.
pub fn solid(level: u64) -> Option<&'static Walls> {
    static ARENA_SOLID: OnceLock<Walls> = OnceLock::new();
    if level == super::msg::LEVEL_ARENA {
        return Some(ARENA_SOLID.get_or_init(|| Walls::parse(include_bytes!("data/arena_solid_collision.bin"))));
    }
    of(level)
}

/// The christmas lobby's solid surfaces (its own main room, the stock wings).
pub fn christmas() -> &'static Walls {
    static XMAS: OnceLock<Walls> = OnceLock::new();
    XMAS.get_or_init(|| Walls::parse(include_bytes!("data/lobby_xmas_collision.bin")))
}

/// Takes `n` from what a search may still look at. False: that was more than is left, and nothing is left now.
pub fn take(looks: &mut u32, n: u32) -> bool {
    let enough = *looks >= n;
    *looks = looks.saturating_sub(n);
    enough
}

/// What a loose lobby object bounces off: that lobby's surfaces, and those of
/// the combat room's barriers that are up (`up`: a bit each, in the order of
/// lobby_combat_barriers.txt).
pub fn lobby(is_christmas: bool, up: u16) -> &'static Walls {
    type Made = HashMap<(bool, u16), &'static Walls>;
    static MADE: OnceLock<Mutex<Made>> = OnceLock::new();
    let base = if is_christmas { christmas() } else { solid(super::msg::LEVEL_SOCIAL).expect("the lobby has walls") };
    if up == 0 {
        return base;
    }
    let mut made = MADE.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
    // Kept for good: a few KB for each set of barriers that was ever up.
    made.entry((is_christmas, up)).or_insert_with(|| {
        let tris: Vec<Tri> = bodies(include_bytes!("data/lobby_barrier_collision.bin")).into_iter().enumerate().filter(|(i, _)| up & (1 << i) != 0).flat_map(|(_, t)| t).collect();
        let solid = tris.len();
        Box::leak(Box::new(Walls { base: Some(base), lo: base.lo, hi: base.hi, ..Walls::new(tris, solid) }))
    })
}

/// The bodies of a collision file: `u32 bodies`, then per body `u32 vertices,
/// u32 triangles`, the vertices (3 x i16 centimetres) and the triangles (3 x
/// u16 indices).
fn bodies(b: &[u8]) -> Vec<Vec<Tri>> {
    let u32_at = |o: usize| b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().expect("4"))) as usize;
    let i16_at = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);
    let u16_at = |o: usize| usize::from(u16::from_le_bytes([b[o], b[o + 1]]));
    let mut out = Vec::new();
    let mut o = 4;
    for _ in 0..u32_at(0) {
        let (nv, nt) = (u32_at(o), u32_at(o + 4));
        o += 8;
        if o + 6 * (nv + nt) > b.len() {
            break;
        }
        let verts: Vec<[f32; 3]> = (0..nv).map(|i| std::array::from_fn(|k| f32::from(i16_at(o + 6 * i + 2 * k)) / 100.0)).collect();
        o += 6 * nv;
        let mut tris = Vec::with_capacity(nt);
        for i in 0..nt {
            let ix: [usize; 3] = std::array::from_fn(|k| u16_at(o + 6 * i + 2 * k));
            if ix.iter().all(|&v| v < verts.len()) {
                tris.push(ix.map(|v| verts[v]));
            }
        }
        o += 6 * nt;
        out.push(tris);
    }
    out
}

fn key(p: [f32; 3]) -> (i32, i32, i32) {
    ((p[0] / CELL).floor() as i32, (p[1] / CELL).floor() as i32, (p[2] / CELL).floor() as i32)
}

/// The triangles that touch each cell, in flat lists: a map file may fill a million cells.
#[derive(Default)]
struct Grid {
    /// The first column of cells, and how many stand side by side along y.
    x: i32,
    y: i32,
    wide: i32,
    /// Where each column begins in `heights`, and the end of the last.
    columns: Vec<u32>,
    /// The z of each cell with triangles, and where its own begin in `tris`, and the end of the last.
    heights: Vec<i16>,
    begins: Vec<u32>,
    tris: Vec<u32>,
}

impl Grid {
    fn new(tris: &[Tri]) -> Grid {
        let mut touched: Vec<(i16, i16, i16, u32)> = Vec::new();
        for (t, i) in tris.iter().zip(0..) {
            let lo = key(std::array::from_fn(|k| t[0][k].min(t[1][k]).min(t[2][k])));
            let hi = key(std::array::from_fn(|k| t[0][k].max(t[1][k]).max(t[2][k])));
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    // Corners are at most 328 m out: no cell is beyond an i16.
                    touched.extend((lo.2..=hi.2).map(|z| (x as i16, y as i16, z as i16, i)));
                }
            }
        }
        touched.sort_unstable();
        let Some(first) = touched.first() else { return Grid { columns: vec![0], begins: vec![0], ..Grid::default() } };
        let (low, high) = touched.iter().fold((first.1, first.1), |(low, high), c| (low.min(c.1), high.max(c.1)));
        let mut grid = Grid { x: first.0.into(), y: low.into(), wide: i32::from(high) - i32::from(low) + 1, ..Grid::default() };
        grid.tris.reserve_exact(touched.len());
        for column in touched.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let place = (i32::from(column[0].0) - grid.x) * grid.wide + i32::from(column[0].1) - grid.y;
            grid.columns.resize(place as usize + 1, grid.heights.len() as u32);
            for cell in column.chunk_by(|a, b| a.2 == b.2) {
                grid.heights.push(cell[0].2);
                grid.begins.push(grid.tris.len() as u32);
                grid.tris.extend(cell.iter().map(|c| c.3));
            }
        }
        grid.columns.push(grid.heights.len() as u32);
        grid.begins.push(grid.tris.len() as u32);
        grid.columns.shrink_to_fit();
        grid.heights.shrink_to_fit();
        grid.begins.shrink_to_fit();
        grid
    }

    /// The triangles of a cell, by their numbers.
    fn cell(&self, x: i32, y: i32, z: i32) -> &[u32] {
        self.find(x, y, z).unwrap_or_default()
    }

    fn find(&self, x: i32, y: i32, z: i32) -> Option<&[u32]> {
        let y = y - self.y;
        if !(0..self.wide).contains(&y) {
            return None;
        }
        let column = usize::try_from((x - self.x) * self.wide + y).ok()?;
        let (from, to) = (*self.columns.get(column)? as usize, *self.columns.get(column + 1)? as usize);
        let cell = from + self.heights[from..to].binary_search(&i16::try_from(z).ok()?).ok()?;
        Some(&self.tris[self.begins[cell] as usize..self.begins[cell + 1] as usize])
    }

    fn bytes(&self) -> usize {
        size_of_val(&*self.columns) + size_of_val(&*self.heights) + size_of_val(&*self.begins) + size_of_val(&*self.tris)
    }
}

impl Walls {
    fn parse(b: &[u8]) -> Self {
        let tris: Vec<Tri> = bodies(b).into_iter().flatten().collect();
        let solid = tris.len();
        Self::new(tris, solid)
    }

    /// The bodies of a map file: `solid` ones, and those that objects `pass`. The reader has checked them.
    pub fn of_bodies<'a>(solid: impl Iterator<Item = &'a echo_server_map::Body>, pass: impl Iterator<Item = &'a echo_server_map::Body>) -> Self {
        let corners = |b: &'a echo_server_map::Body, t: &[u16; 3]| {
            let corner = |v: u16| b.vertices.get(usize::from(v)).map(|p| p.map(|cm| f32::from(cm) / 100.0));
            Some([corner(t[0])?, corner(t[1])?, corner(t[2])?])
        };
        let of = |b: &'a echo_server_map::Body| b.triangles.iter().filter_map(move |t| corners(b, t));
        let mut tris: Vec<Tri> = solid.flat_map(of).collect();
        let solid = tris.len();
        tris.extend(pass.flat_map(of));
        tris.shrink_to_fit();
        Self::new(tris, solid)
    }

    fn new(tris: Vec<Tri>, solid: usize) -> Self {
        let grid = Grid::new(&tris);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in tris.iter().flatten() {
            for k in 0..3 {
                lo[k] = lo[k].min(v[k]);
                hi[k] = hi[k].max(v[k]);
            }
        }
        Self { base: None, tris, solid: solid as u32, grid, lo, hi }
    }

    /// The triangles that touch a cell, by their numbers; `solid`: of the solid ones.
    fn cell(&self, x: i32, y: i32, z: i32, solid: bool) -> &[u32] {
        let all = self.grid.cell(x, y, z);
        // They stand in their order, so the solid ones come first.
        if solid && self.tris.len() > self.solid as usize { &all[..all.partition_point(|i| *i < self.solid)] } else { all }
    }

    /// Memory it takes.
    pub fn bytes(&self) -> usize {
        size_of_val(&*self.tris) + self.grid.bytes()
    }

    /// `p` is inside the box around the level's surfaces: anything beyond it
    /// has left the level through a gap in its collision.
    pub fn contains(&self, p: [f32; 3]) -> bool {
        (0..3).all(|k| p[k] >= self.lo[k] && p[k] <= self.hi[k])
    }

    /// The corners of every triangle.
    pub fn corners(&self) -> impl Iterator<Item = [f32; 3]> {
        self.tris.iter().flatten().copied()
    }

    pub fn triangles(&self) -> usize {
        self.tris.len()
    }

    /// Triangle `i`'s centre and unit normal (for tests).
    #[cfg(test)]
    pub fn face(&self, i: usize) -> ([f32; 3], [f32; 3]) {
        let t = self.tris[i];
        let c = std::array::from_fn(|k| (t[0][k] + t[1][k] + t[2][k]) / 3.0);
        let (e1, e2) = ([t[1][0] - t[0][0], t[1][1] - t[0][1], t[1][2] - t[0][2]], [t[2][0] - t[0][0], t[2][1] - t[0][1], t[2][2] - t[0][2]]);
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
        (c, n.map(|x| x / l))
    }

    /// Whether a wall crosses the segment from `a` to `b`, leaving out `skip`
    /// metres at each end (a blast on a surface, or a mine on one, touches
    /// that surface itself).
    pub fn blocked(&self, a: [f32; 3], b: [f32; 3], skip: f32) -> bool {
        self.blocks(a, b, skip, false, &mut { MOST_LOOKS })
    }

    fn blocks(&self, a: [f32; 3], b: [f32; 3], skip: f32, solid: bool, looks: &mut u32) -> bool {
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len <= skip + skip {
            return false;
        }
        self.base.is_some_and(|w| w.crosses(a, d, skip / len, solid, looks)) || self.crosses(a, d, skip / len, solid, looks)
    }

    /// Whether a wall crosses the line `a + t d`, `margin` of its length left out at each end.
    fn crosses(&self, a: [f32; 3], d: [f32; 3], margin: f32, solid: bool, looks: &mut u32) -> bool {
        let mut crossed = false;
        self.along(a, d, solid, looks, |tri| {
            crossed = hit(tri, a, d).is_some_and(|t| t > margin && t < 1.0 - margin);
            crossed
        });
        crossed
    }

    /// The first surface along `a + t d` (t in 0..=1): its `t` and unit
    /// normal, turned to face against `d`.
    pub fn first_hit(&self, a: [f32; 3], d: [f32; 3]) -> Option<(f32, [f32; 3])> {
        let (t, tri) = self.first_triangle(a, d, false, &mut { MOST_LOOKS })?;
        Some((t, normal(&tri, d)?))
    }

    fn first_triangle(&self, a: [f32; 3], d: [f32; 3], solid: bool, looks: &mut u32) -> Option<(f32, Tri)> {
        let mut best = self.base.and_then(|w| w.first_triangle(a, d, solid, looks));
        self.along(a, d, solid, looks, |tri| {
            if let Some(t) = hit(tri, a, d).filter(|t| (0.0..=1.0).contains(t))
                && best.is_none_or(|(first, _)| t < first)
            {
                best = Some((t, *tri));
            }
            false
        });
        best
    }

    /// Shows `look` the triangles of the cells that the line `a + t d` (t in 0..=1) passes, some more than once, until
    /// it returns true or `looks` is used up.
    fn along(&self, a: [f32; 3], d: [f32; 3], solid: bool, looks: &mut u32, mut look: impl FnMut(&Tri) -> bool) {
        let Some((from, to)) = within(a, d, self.lo, self.hi, (0.0, 1.0)) else { return };
        let span = |k: usize, (from, to): (f32, f32)| {
            let (p, q) = (a[k] + d[k] * from, a[k] + d[k] * to);
            (((p.min(q) - NEAR) / CELL).floor() as i32, ((p.max(q) + NEAR) / CELL).floor() as i32)
        };
        // Slice by slice along its longest side: in each it passes a few cells.
        let main = (0..3).max_by(|j, k| d[*j].abs().total_cmp(&d[*k].abs())).unwrap_or(0);
        let (first, last) = span(main, (from, to));
        for slice in first..=last {
            let (mut lo, mut hi) = (self.lo, self.hi);
            (lo[main], hi[main]) = (slice as f32 * CELL, (slice + 1) as f32 * CELL);
            let Some(part) = within(a, d, lo, hi, (from, to)) else { continue };
            let mut cells = [0, 1, 2].map(|k| span(k, part));
            cells[main] = (slice, slice);
            for x in cells[0].0..=cells[0].1 {
                for y in cells[1].0..=cells[1].1 {
                    for z in cells[2].0..=cells[2].1 {
                        if !take(looks, 1) {
                            return;
                        }
                        for tri in self.cell(x, y, z, solid).iter().filter_map(|i| self.tris.get(*i as usize)) {
                            if !take(looks, 1) || look(tri) {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The part of `from..=to` in which `a + t d` is in the box from `lo` to `hi`, or `NEAR` it.
fn within(a: [f32; 3], d: [f32; 3], lo: [f32; 3], hi: [f32; 3], (mut from, mut to): (f32, f32)) -> Option<(f32, f32)> {
    for k in 0..3 {
        let (x, y) = (lo[k] - NEAR - a[k], hi[k] + NEAR - a[k]);
        if d[k].abs() < 1e-9 {
            if x > 0.0 || y < 0.0 {
                return None;
            }
            continue;
        }
        let (x, y) = (x / d[k], y / d[k]);
        (from, to) = (from.max(x.min(y)), to.min(x.max(y)));
    }
    (from <= to).then_some((from, to))
}

/// The unit normal of a triangle on the side that `d` comes from.
fn normal(t: &Tri, d: [f32; 3]) -> Option<[f32; 3]> {
    let (e1, e2) = ([t[1][0] - t[0][0], t[1][1] - t[0][1], t[1][2] - t[0][2]], [t[2][0] - t[0][0], t[2][1] - t[0][1], t[2][2] - t[0][2]]);
    let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l < 1e-9 {
        return None;
    }
    let against = if n[0] * d[0] + n[1] * d[1] + n[2] * d[2] > 0.0 { -l } else { l };
    Some(n.map(|x| x / against))
}

impl Walls {
    /// Every surface that comes within `r` of `p`.
    pub fn around(&self, p: [f32; 3], r: f32) -> Vec<Tri> {
        self.surfaces_near(p, r, false, usize::MAX, &mut { MOST_LOOKS })
    }

    /// Like `near`, the surfaces themselves, with those of `base`.
    fn surfaces_near(&self, p: [f32; 3], r: f32, solid: bool, most: usize, looks: &mut u32) -> Vec<Tri> {
        let mut all = self.base.map(|w| w.surfaces_near(p, r, solid, most, looks)).unwrap_or_default();
        all.extend(self.near(p, r, solid, most.saturating_sub(all.len()), looks).into_iter().map(|i| self.tris[i as usize]));
        all
    }

    /// The numbers of the surfaces within `r` of `p`, or of some of them: at most `most`, and what `looks` allows.
    fn near(&self, p: [f32; 3], r: f32, solid: bool, most: usize, looks: &mut u32) -> Vec<u32> {
        let (lo, hi) = (key(std::array::from_fn(|k| (p[k] - r).max(self.lo[k]))), key(std::array::from_fn(|k| (p[k] + r).min(self.hi[k]))));
        let mut near: Vec<u32> = Vec::new();
        let cells: u64 = [(lo.0, hi.0), (lo.1, hi.1), (lo.2, hi.2)].map(|(lo, hi)| (i64::from(hi) - i64::from(lo) + 1).max(0) as u64).iter().product();
        // A small object's space is stretched: there `r` can reach over more cells than it has triangles.
        let by_cell = cells <= self.tris.len() as u64;
        if by_cell && !take(looks, cells as u32 * LOOKS_NEAR) {
            return near;
        }
        let mut test = |i: u32| {
            if near.len() == most || !take(looks, LOOKS_NEAR) {
                return false;
            }
            let c = closest(&self.tris[i as usize], p);
            if (0..3).map(|k| (p[k] - c[k]).powi(2)).sum::<f32>() < r * r {
                near.push(i);
            }
            true
        };
        if by_cell {
            let cells = (lo.0..=hi.0).flat_map(|x| (lo.1..=hi.1).flat_map(move |y| (lo.2..=hi.2).map(move |z| (x, y, z))));
            cells.flat_map(|(x, y, z)| self.cell(x, y, z, solid)).all(|&i| test(i));
        } else {
            (0..if solid { self.solid } else { self.tris.len() as u32 }).all(test);
        }
        near.sort_unstable();
        near.dedup();
        near
    }
}

/// The point of triangle `t` nearest to `p` (Ericson, Real-Time Collision
/// Detection, 5.1.5).
pub fn closest(t: &Tri, p: [f32; 3]) -> [f32; 3] {
    let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let dot = |p: [f32; 3], q: [f32; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let at = |o: [f32; 3], d: [f32; 3], k: f32| [o[0] + d[0] * k, o[1] + d[1] * k, o[2] + d[2] * k];
    let [a, b, c] = *t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return at(a, ab, d1 / (d1 - d3).max(1e-12));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return at(a, ac, d2 / (d2 - d6).max(1e-12));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return at(b, sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6)).max(1e-12));
    }
    let n = (va + vb + vc).max(1e-12);
    at(at(a, ab, vb / n), ac, vc / n)
}

/// Möller–Trumbore: where along `a + t d` the ray meets the triangle.
fn hit(t: &Tri, a: [f32; 3], d: [f32; 3]) -> Option<f32> {
    let sub = |p: [f32; 3], q: [f32; 3]| [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
    let cross = |p: [f32; 3], q: [f32; 3]| [p[1] * q[2] - p[2] * q[1], p[2] * q[0] - p[0] * q[2], p[0] * q[1] - p[1] * q[0]];
    let dot = |p: [f32; 3], q: [f32; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let h = cross(d, e2);
    let det = dot(e1, h);
    if det.abs() < 1e-9 {
        return None;
    }
    let f = 1.0 / det;
    let s = sub(a, t[0]);
    let u = f * dot(s, h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = f * dot(d, q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some(f * dot(e2, q))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_map_has_walls() {
        for l in [LEVEL_DYSON, LEVEL_COMBUSTION, LEVEL_FISSION, LEVEL_GAUSS] {
            assert!(of(l).expect("a combat map").triangles() > 50_000);
        }
        assert!(of(0).is_none());
    }

    /// Guards the server's memory: a file of a few KB may fill 1.5 million cells. And the flat lists: each cell has the
    /// triangles whose box touches it, in their order, and no other.
    #[test]
    fn cells_are_small_and_complete() {
        let w = of(LEVEL_DYSON).unwrap();
        let mut cells: std::collections::HashMap<(i32, i32, i32), Vec<u32>> = Default::default();
        for (t, i) in w.tris.iter().zip(0..) {
            let corners = [f32::min, f32::max].map(|pick| key(std::array::from_fn(|k| pick(pick(t[0][k], t[1][k]), t[2][k]))));
            let [lo, hi] = corners;
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    (lo.2..=hi.2).for_each(|z| cells.entry((x, y, z)).or_default().push(i));
                }
            }
        }
        let (lo, hi) = (key(w.lo), key(w.hi));
        for x in lo.0 - 1..=hi.0 + 1 {
            for y in lo.1 - 1..=hi.1 + 1 {
                for z in lo.2 - 1..=hi.2 + 1 {
                    assert_eq!(w.grid.cell(x, y, z), cells.get(&(x, y, z)).map_or(&[][..], |c| c));
                }
            }
        }

        // 63 x 63 x 63 cells for each: 1.5 million entries.
        let wide = [[-62.0f32; 3], [62.0; 3], [62.0, -62.0, 62.0]];
        let w = Walls::new(vec![wide; 6], 6);
        assert_eq!(w.grid.tris.len(), 6 * 63usize.pow(3));
        assert!(w.bytes() < 9 << 20, "{}", w.bytes());
    }

    /// The christmas lobby is the map's whole main room and both stock wings.
    #[test]
    fn the_christmas_lobby_has_its_room_and_the_wings() {
        let (w, stock) = (christmas(), of(super::super::msg::LEVEL_SOCIAL).expect("lobby"));
        assert_eq!(w.triangles(), 372_303);
        for (k, (lo, hi)) in [(-59.78, 78.75), (-9.74, 12.54), (-79.61, 22.61)].into_iter().enumerate() {
            assert!((w.lo[k] - lo).abs() < 0.01 && (w.hi[k] - hi).abs() < 0.01, "axis {k}: {} to {}", w.lo[k], w.hi[k]);
        }
        // The wings (beyond the main room) are the stock lobby's.
        let wing = |w: &Walls| w.tris.iter().filter(|t| t.iter().all(|v| v[0] < -34.0 || v[0] > 35.0 || v[2] < -39.0)).filter(|t| t.iter().all(|v| v[2] < 23.0)).count();
        assert_eq!(wing(w), wing(stock));
        assert!(wing(w) > 20_000);
    }

    #[test]
    fn a_triangle_between_blocks_and_one_behind_does_not() {
        let tri = [[0.0, -1.0, -1.0], [0.0, 1.0, -1.0], [0.0, 0.0, 2.0]];
        let w = Walls::new(vec![tri], 1);
        assert!(w.blocked([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.1));
        assert!(!w.blocked([-1.0, 0.0, 0.0], [-0.5, 0.0, 0.0], 0.1), "stops short");
        assert!(!w.blocked([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.1), "on the surface itself");
    }

    /// Players can't pass through solid walls: their recorded paths (the user's
    /// Combustion match, 2026-11-19) should almost never cross the mesh. A
    /// mirrored or shifted mesh crosses all the time. Needs the capture.
    #[test]
    #[ignore]
    fn recorded_paths_stay_out_of_the_walls() {
        let Ok(csv) = std::fs::read_to_string("captures/netrec-20261119_200601_5640/msgs.csv") else { return };
        let w = of(LEVEL_COMBUSTION).expect("walls");
        let field = |d: &[u8], bit: usize| {
            let mut v = 0u32;
            for k in 0..19 {
                let i = bit + k;
                v |= u32::from((d[i >> 3] >> (i & 7)) & 1) << k;
            }
            (v as i32 - 250_000) as f32 / 1000.0
        };
        let (mut last, mut moves, mut crossed): (Option<[f32; 3]>, u32, u32) = (None, 0, 0);
        for line in csv.lines() {
            let c: Vec<&str> = line.split(',').collect();
            if c.len() < 8 || c[0] != "c2s" || c[6] != "64" || !c[4].contains("Physics") {
                continue;
            }
            let t: f32 = c[1].parse().unwrap_or(0.0);
            if !(380.0..1190.0).contains(&t) {
                continue;
            }
            let d: Vec<u8> = (0..c[7].len() / 2).map(|i| u8::from_str_radix(&c[7][2 * i..2 * i + 2], 16).unwrap_or(0)).collect();
            if d.len() != 64 || d[4..8] != [0x8e, 0xc2, 0x1d, 0x00] {
                continue;
            }
            let p = [field(&d, 267), field(&d, 286), field(&d, 305)];
            if let Some(l) = last {
                let step = ((p[0] - l[0]).powi(2) + (p[1] - l[1]).powi(2) + (p[2] - l[2]).powi(2)).sqrt();
                if step > 0.05 && step < 1.0 {
                    moves += 1;
                    if w.blocked(l, p, 0.0) {
                        crossed += 1;
                    }
                }
            }
            last = Some(p);
        }
        println!("{moves} moves, {crossed} through a wall");
        assert!(moves > 1000 && crossed * 100 < moves, "{crossed} of {moves}");
    }
}

#[cfg(test)]
mod orientation_probe {
    /// Real players' paths (a NetRecorder `msgs.csv`, `PROBE_CSV`) against
    /// `PROBE_LEVEL`'s walls (`xmas`: the christmas lobby's) as they are, mirrored and turned: the right
    /// orientation is the one the paths almost never cross.
    #[test]
    #[ignore]
    fn paths_against_turned_walls() {
        let csv = std::fs::read_to_string(std::env::var("PROBE_CSV").expect("PROBE_CSV")).expect("csv");
        let level = std::env::var("PROBE_LEVEL").expect("PROBE_LEVEL");
        let w = if level == "xmas" { super::christmas() } else { super::of(u64::from_str_radix(level.trim_start_matches("0x"), 16).expect("level")).expect("walls") };
        let field = |d: &[u8], bit: usize| {
            let mut v = 0u32;
            for k in 0..19 {
                let i = bit + k;
                v |= u32::from((d[i >> 3] >> (i & 7)) & 1) << k;
            }
            (v as i32 - 250_000) as f32 / 1000.0
        };
        let mut last: std::collections::HashMap<String, [f32; 3]> = Default::default();
        let mut segs = Vec::new();
        for line in csv.lines() {
            let c: Vec<&str> = line.split(',').collect();
            // A server's recording has the bodies coming in, a client's going out too.
            if c.len() < 8 || c[6] != "64" || !c[4].contains("Physics") {
                continue;
            }
            let d: Vec<u8> = (0..c[7].len() / 2).map(|i| u8::from_str_radix(&c[7][2 * i..2 * i + 2], 16).unwrap_or(0)).collect();
            if d.len() != 64 || d[4..8] != [0x8e, 0xc2, 0x1d, 0x00] {
                continue;
            }
            let p = [field(&d, 267), field(&d, 286), field(&d, 305)];
            let who = format!("{}{}{:?}", c[0], c.get(8).copied().unwrap_or(""), &d[..4]);
            if let Some(l) = last.insert(who, p) {
                let step = ((p[0] - l[0]).powi(2) + (p[1] - l[1]).powi(2) + (p[2] - l[2]).powi(2)).sqrt();
                if step > 0.05 && step < 1.0 {
                    segs.push((l, p));
                }
            }
        }
        let turns: [(&str, fn([f32; 3]) -> [f32; 3]); 9] = [
            ("z up", |p| [p[0], -p[2], p[1]]),
            ("z up -y", |p| [p[0], p[2], -p[1]]),
            ("swap yz", |p| [p[0], p[2], p[1]]),
            ("as is", |p| p),
            ("mirror x", |p| [-p[0], p[1], p[2]]),
            ("mirror z", |p| [p[0], p[1], -p[2]]),
            ("turn 180", |p| [-p[0], p[1], -p[2]]),
            ("turn 90", |p| [p[2], p[1], -p[0]]),
            ("turn 270", |p| [-p[2], p[1], p[0]]),
        ];
        for (name, f) in turns {
            let n = segs.iter().filter(|(a, b)| w.blocked(f(*a), f(*b), 0.0)).count();
            println!("{level:>16} {name:9} {n:6} of {} moves through a wall", segs.len());
        }
    }
}
