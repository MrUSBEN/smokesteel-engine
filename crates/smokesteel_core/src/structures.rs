//! Buildings and landmarks for big worlds (ENGINE-SPEC `[bigworld]` structures): villages of houses and large
//! structures (radio masts, silos, chimneys, a factory hall) placed from the `TerrainDesc` tables and stamped into the
//! generated terrain, so they are part of the terrain function: any chunk holding one is generated with it, nothing is
//! stored until it is edited, and the far LOD can draw them from a distance.
//!
//! Every structure is a list of primitive shapes in global cells, applied in order (a later one wins; `AIR` carves).
//! Builders keep every span inside `MAX_SPAN` so a structure stands on its own when it enters the window: floors are
//! split by partition walls, the hall roof rests on a column grid, roofs and caps are 45° shells resting on the ring
//! below.

use crate::material::id;
use crate::terrain::Terrain;
use crate::world::{hash, VS};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

/// A primitive's shape inside its box (`lo` inclusive, `hi` exclusive, global cells).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Box,
    /// Vertical cylinder inscribed in the box (radius: half the box's x size).
    Cyl,
    /// Vertical cone standing on the box floor: radius half the x size, shrinking one cell per cell up.
    Cone,
    /// Gable with its ridge along x: height above the box floor limited to the distance from the z edges.
    GableX,
    /// Gable with its ridge along z.
    GableZ,
    /// Stairs: solid under steps `STEP` cells high climbing towards +x, −x, +z, −z.
    StairX,
    StairXn,
    StairZ,
    StairZn,
}

/// Height of a stair's step (cells).
pub const STEP: i32 = 4;

impl Shape {
    /// The shape after `rot` quarter turns (0 -z, 1 +x, 2 +z, 3 -x as the way the front faces).
    pub fn turn(self, rot: u8) -> Shape {
        use Shape::*;
        let (x, xn, z, zn) = match rot % 4 {
            0 => (StairX, StairXn, StairZ, StairZn),
            1 => (StairZ, StairZn, StairXn, StairX),
            2 => (StairXn, StairX, StairZn, StairZ),
            _ => (StairZn, StairZ, StairX, StairXn),
        };
        match self {
            StairX => x,
            StairXn => xn,
            StairZ => z,
            StairZn => zn,
            s => s,
        }
    }
    /// Made of level steps and upright faces only (the far view's box mesher draws it right).
    pub fn boxy(self) -> bool {
        matches!(self, Shape::Box | Shape::StairX | Shape::StairXn | Shape::StairZ | Shape::StairZn)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Prim {
    pub lo: [i32; 3],
    pub hi: [i32; 3],
    pub shape: Shape,
    pub mat: u8,
}

impl Prim {
    pub fn new(lo: [i32; 3], hi: [i32; 3], shape: Shape, mat: u8) -> Prim {
        Prim { lo, hi, shape, mat }
    }
    #[inline]
    /// Does `f` say yes at a cell of this shape's skin inside cells `a..=z`? Round and sloped shapes only: what is
    /// hollowed out of one (a chimney, a silo, a roof) leaves just the skin, which the box's corners and middle miss.
    pub fn any_skin(&self, a: [i32; 3], z: [i32; 3], mut f: impl FnMut([i32; 3]) -> bool) -> bool {
        const GAP: i32 = 6;
        let (lo, hi) = (self.lo, self.hi);
        match self.shape {
            Shape::Box => false,
            Shape::Cyl => {
                let (r, cx, cz) = ((hi[0] - lo[0]) as f32 * 0.5, (lo[0] + hi[0]) as f32 * 0.5, (lo[2] + hi[2]) as f32 * 0.5);
                let n = ((std::f32::consts::TAU * r) as i32 / GAP).clamp(8, 512);
                (0..n).any(|k| {
                    let (s, c) = (k as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
                    let (x, w) = ((cx + c * (r - 1.0)).floor() as i32, (cz + s * (r - 1.0)).floor() as i32);
                    x >= a[0] && x <= z[0] && w >= a[2] && w <= z[2] && [(a[1] + z[1]) / 2, a[1], z[1]].into_iter().any(|y| f([x, y, w]))
                })
            }
            _ => {
                // the top cell of each column
                let step = |k: usize| ((z[k] - a[k]) / 24).max(GAP - 2) as usize;
                (a[2]..=z[2]).step_by(step(2)).any(|w| {
                    (a[0]..=z[0]).step_by(step(0)).any(|x| {
                        let (dx, dz) = ((2 * x + 1 - lo[0] - hi[0]).abs(), (2 * w + 1 - lo[2] - hi[2]).abs());
                        let up = match self.shape {
                            Shape::Cone => hi[0] - lo[0] - ((dx * dx + dz * dz) as f32).sqrt().ceil() as i32,
                            Shape::GableX => hi[2] - lo[2] - dz,
                            Shape::GableZ => hi[0] - lo[0] - dx,
                            _ => return false,
                        };
                        let y = (lo[1] + up.div_euclid(2)).min(hi[1] - 1);
                        up >= 0 && y >= a[1] && y <= z[1] && f([x, y, w])
                    })
                })
            }
        }
    }
    pub fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        let (lo, hi) = (self.lo, self.hi);
        if x < lo[0] || y < lo[1] || z < lo[2] || x >= hi[0] || y >= hi[1] || z >= hi[2] {
            return false;
        }
        // distances in half cells from the box centre, so even and odd sizes are exact
        let dx = (2 * x + 1 - lo[0] - hi[0]).abs();
        let dz = (2 * z + 1 - lo[2] - hi[2]).abs();
        let up = 2 * (y - lo[1]);
        match self.shape {
            Shape::Box => true,
            Shape::Cyl => {
                let r = hi[0] - lo[0];
                dx * dx + dz * dz <= r * r
            }
            Shape::Cone => {
                let r = (hi[0] - lo[0] - up).max(0);
                dx * dx + dz * dz <= r * r
            }
            Shape::GableX => up < hi[2] - lo[2] - dz + 1,
            Shape::GableZ => up < hi[0] - lo[0] - dx + 1,
            Shape::StairX | Shape::StairXn | Shape::StairZ | Shape::StairZn => {
                let (at, len) = match self.shape {
                    Shape::StairX => (x - lo[0], hi[0] - lo[0]),
                    Shape::StairXn => (hi[0] - 1 - x, hi[0] - lo[0]),
                    Shape::StairZ => (z - lo[2], hi[2] - lo[2]),
                    _ => (hi[2] - 1 - z, hi[2] - lo[2]),
                };
                let n = ((hi[1] - lo[1]) / STEP).max(1);
                y - lo[1] < (at * n / len + 1) * STEP
            }
        }
    }
}

/// One building or landmark.
pub struct Structure {
    pub kind: &'static str,
    /// Bounding box of all its prims (global cells, `hi` exclusive).
    pub lo: [i32; 3],
    pub hi: [i32; 3],
    pub prims: Vec<Prim>,
    /// Which of them are only ever inside (columns, floors, rooms): a far stand-in leaves them out.
    pub inside: std::ops::Range<usize>,
    /// Prims by height band of `BAND` cells from `lo[1]` (in order), so a tall building's cell lookups only visit
    /// the prims at that height.
    bands: Vec<Vec<u32>>,
}

/// Height band (cells) of `Structure::bands`.
const BAND: i32 = 64;

impl Structure {
    pub fn new(kind: &'static str, prims: Vec<Prim>) -> Structure {
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for p in &prims {
            for k in 0..3 {
                lo[k] = lo[k].min(p.lo[k]);
                hi[k] = hi[k].max(p.hi[k]);
            }
        }
        let nb = ((hi[1] - lo[1]).max(1) + BAND - 1) / BAND;
        let mut bands = vec![Vec::new(); nb as usize];
        for (i, p) in prims.iter().enumerate() {
            let a = ((p.lo[1] - lo[1]) / BAND).clamp(0, nb - 1);
            let b = ((p.hi[1] - 1 - lo[1]) / BAND).clamp(0, nb - 1);
            for k in a..=b {
                bands[k as usize].push(i as u32);
            }
        }
        Structure { kind, lo, hi, prims, inside: 0..0, bands }
    }
    /// What the structure puts in global cell (x, y, z), if anything (`Some(AIR)` carves the ground).
    #[inline]
    /// Shapes overlapping box `lo..hi` (exclusive), found through the height bands.
    pub fn prims_in(&self, lo: [i32; 3], hi: [i32; 3]) -> impl Iterator<Item = &Prim> + '_ {
        let nb = self.bands.len() as i32;
        let a = ((lo[1] - self.lo[1]) / BAND).clamp(0, nb - 1);
        let b = ((hi[1] - 1 - self.lo[1]) / BAND).clamp(0, nb - 1);
        let mut seen = Vec::new();
        for k in a..=b {
            for &i in &self.bands[k as usize] {
                let p = &self.prims[i as usize];
                if (0..3).all(|ax| p.lo[ax] < hi[ax] && p.hi[ax] > lo[ax]) {
                    seen.push(i);
                }
            }
        }
        seen.sort_unstable();
        seen.dedup();
        seen.into_iter().map(move |i| &self.prims[i as usize])
    }

    pub fn cell(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        if x < self.lo[0] || y < self.lo[1] || z < self.lo[2] || x >= self.hi[0] || y >= self.hi[1] || z >= self.hi[2] {
            return None;
        }
        let mut r = None;
        let band = ((y - self.lo[1]) / BAND) as usize;
        for &i in self.bands.get(band).map_or(&[][..], |v| &v[..]) {
            let p = &self.prims[i as usize];
            if p.contains(x, y, z) {
                r = Some(p.mat);
            }
        }
        r
    }
    /// Stamp the structure into the box of `n` cells at `o` (index `x + n.x (z + n.z y)`), prim by prim in order
    /// (later prims win, as in `cell`): only the prims that reach the box are visited.
    pub fn stamp(&self, o: [i32; 3], n: [i32; 3], out: &mut [u8]) {
        let hi = [o[0] + n[0], o[1] + n[1], o[2] + n[2]];
        // (the height bands' prims, in order: a 1 km tower has 20k prims, a chunk meets a few dozen)
        for p in self.prims_in(o, hi) {
            let a = [0, 1, 2].map(|k| p.lo[k].max(o[k]));
            let b = [0, 1, 2].map(|k| p.hi[k].min(hi[k]));
            if a[0] >= b[0] || a[1] >= b[1] || a[2] >= b[2] {
                continue;
            }
            let boxy = matches!(p.shape, Shape::Box);
            for y in a[1]..b[1] {
                for z in a[2]..b[2] {
                    let row = ((z - o[2]) * n[0] + (y - o[1]) * n[0] * n[2] - o[0]) as isize;
                    if boxy {
                        out[(row + a[0] as isize) as usize..(row + b[0] as isize) as usize].fill(p.mat);
                    } else {
                        for x in a[0]..b[0] {
                            if p.contains(x, y, z) {
                                out[(row + x as isize) as usize] = p.mat;
                            }
                        }
                    }
                }
            }
        }
    }
    pub fn overlaps(&self, lo: [i32; 3], hi: [i32; 3]) -> bool {
        (0..3).all(|k| self.lo[k] < hi[k] && lo[k] < self.hi[k])
    }
}

/// Tile edge (cells) of the lookup grid: 51.2 m.
const TILE: i32 = 1024;

/// A list of structures with a coarse grid for lookups.
#[derive(Default, Clone)]
struct Grid {
    list: Vec<Arc<Structure>>,
    tiles: HashMap<(i32, i32), Vec<u32>>,
}

impl Grid {
    fn add(&mut self, s: Arc<Structure>) {
        let i = self.list.len() as u32;
        for tz in s.lo[2].div_euclid(TILE)..=(s.hi[2] - 1).div_euclid(TILE) {
            for tx in s.lo[0].div_euclid(TILE)..=(s.hi[0] - 1).div_euclid(TILE) {
                self.tiles.entry((tx, tz)).or_default().push(i);
            }
        }
        self.list.push(s);
    }
    fn overlapping(&self, lo: [i32; 3], hi: [i32; 3], out: &mut Vec<Arc<Structure>>) {
        let mut ids: Vec<u32> = Vec::new();
        for tz in lo[2].div_euclid(TILE)..=(hi[2] - 1).div_euclid(TILE) {
            for tx in lo[0].div_euclid(TILE)..=(hi[0] - 1).div_euclid(TILE) {
                if let Some(v) = self.tiles.get(&(tx, tz)) {
                    ids.extend(v.iter().copied().filter(|&i| self.list[i as usize].overlaps(lo, hi)));
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        out.extend(ids.into_iter().map(|i| self.list[i as usize].clone()));
    }
    fn cell(&self, x: i32, y: i32, z: i32, r: &mut Option<u8>) {
        if let Some(v) = self.tiles.get(&(x.div_euclid(TILE), z.div_euclid(TILE))) {
            for &i in v {
                if let Some(m) = self.list[i as usize].cell(x, y, z) {
                    *r = Some(m);
                }
            }
        }
    }
}

/// All structures of a map: the ones placed with the map (`list`) and the ones placed while playing (edit mode
/// buildings, `buildings.rs`), which every generator reader sees at once. Placed ones are applied after the map's.
#[derive(Default)]
pub struct Structures {
    /// The map's own structures (fixed once the map is made).
    pub list: Vec<Arc<Structure>>,
    base: Grid,
    /// Placed while playing, by building id (None: removed).
    placed: RwLock<(Grid, Vec<Option<Arc<Structure>>>)>,
    /// Number of placed buildings alive: the quick check (most lookups never take the lock).
    placed_n: AtomicUsize,
    /// Bumped on every change to the placed set (renderers rebuild what they planned from it).
    version: AtomicUsize,
}

impl Structures {
    fn build(list: Vec<Structure>) -> Structures {
        let mut base = Grid::default();
        for s in list {
            base.add(Arc::new(s));
        }
        Structures { list: base.list.clone(), base, ..Default::default() }
    }
    /// Structures whose box meets the cell box `lo..hi`.
    pub fn overlapping(&self, lo: [i32; 3], hi: [i32; 3]) -> Vec<Arc<Structure>> {
        let mut out = Vec::new();
        self.base.overlapping(lo, hi, &mut out);
        if self.placed_n.load(Ordering::Acquire) > 0 {
            self.placed.read().unwrap().0.overlapping(lo, hi, &mut out);
        }
        out
    }
    /// What any structure puts in global cell (x, y, z).
    pub fn cell(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let mut r = None;
        self.base.cell(x, y, z, &mut r);
        if self.placed_n.load(Ordering::Acquire) > 0 {
            self.placed.read().unwrap().0.cell(x, y, z, &mut r);
        }
        r
    }
    /// Every structure, the map's and the placed ones.
    pub fn all(&self) -> Vec<Arc<Structure>> {
        let mut v = self.list.clone();
        v.extend(self.placed.read().unwrap().1.iter().flatten().cloned());
        v
    }
    pub fn version(&self) -> usize {
        self.version.load(Ordering::Acquire)
    }
    /// The placed building `id`, if any.
    pub fn placed(&self, id: usize) -> Option<Arc<Structure>> {
        self.placed.read().unwrap().1.get(id).cloned().flatten()
    }
    /// Put (or replace, or with None remove) placed building `id`. The grid is rebuilt (placing is rare).
    pub fn set_placed(&self, id: usize, s: Option<Structure>) {
        let mut g = self.placed.write().unwrap();
        if g.1.len() <= id {
            g.1.resize(id + 1, None);
        }
        g.1[id] = s.map(Arc::new);
        let mut grid = Grid::default();
        for s in g.1.iter().flatten() {
            grid.add(s.clone());
        }
        let n = grid.list.len();
        g.0 = grid;
        self.placed_n.store(n, Ordering::Release);
        self.version.fetch_add(1, Ordering::AcqRel);
    }
}

/// A village: `houses` houses around (x, z).
#[derive(Clone, Copy, Debug)]
pub struct Village {
    pub x: f32,
    pub z: f32,
    pub houses: u32,
}

/// A downtown: a grid of city blocks (`block` m, streets `street` m wide) over the box x0..x1, z0..z1 (flattened by a
/// `Flat` of the map). Each block is one layout picked by hash: skyscrapers, offices, apartment blocks or a dense
/// block of small buildings; floors grow toward the centre, the centre lot holds the supertall (`top` floors, 0: none).
#[derive(Clone, Copy, Debug)]
pub struct District {
    pub x0: f32,
    pub z0: f32,
    pub x1: f32,
    pub z1: f32,
    pub block: f32,
    pub street: f32,
    pub seed: u32,
    pub top: i32,
}

/// Pavement along each side of a street (m), its kerb (m), and the width of a crossing's bars and of a lane line.
const PAVEMENT: f32 = 3.2;
const KERB: f32 = 0.1;

impl District {
    /// What covers the ground at (x, z) of the district and how much higher than the street it lies: asphalt with
    /// lane lines and crossings, pavements with a kerb, paved blocks in the middle, lawns further out.
    pub fn ground(&self, x: f32, z: f32) -> Option<(f32, u8)> {
        if x < self.x0 || z < self.z0 || x >= self.x1 || z >= self.z1 {
            return None;
        }
        let pitch = self.block + self.street;
        let (nx, nz) = (((self.x1 - self.x0) / pitch).floor() as i32, ((self.z1 - self.z0) / pitch).floor() as i32);
        // distance past the middle of the nearest street, each way
        let at = |v: f32| (v + pitch * 0.5).rem_euclid(pitch) - pitch * 0.5;
        let (dx, dz) = (at(x - self.x0), at(z - self.z0));
        let road = self.street * 0.5 - PAVEMENT;
        let (ax, az) = (dx.abs(), dz.abs());
        if ax < road || az < road {
            let cross = ax < road && az < road;
            // crossings: bars across the road just before the junction; a dashed line down its middle
            let bars = |along: f32, over: f32| along > road + 0.6 && along < road + 3.2 && over < road - 0.4 && (over * 0.9).fract() < 0.5;
            let dash = |along: f32, over: f32, v: f32| over < 0.075 && along > road + 5.0 && v.rem_euclid(6.0) < 3.0;
            let paint = !cross && if ax < road { bars(az, ax) || dash(az, ax, z) } else { bars(ax, az) || dash(ax, az, x) };
            return Some((0.0, if paint { id::ROAD_PAINT } else { id::ASPHALT }));
        }
        if ax < self.street * 0.5 + 1.0 || az < self.street * 0.5 + 1.0 {
            return Some((KERB, id::PAVING));
        }
        let (bx, bz) = (((x - self.x0) / pitch).floor() as i32, ((z - self.z0) / pitch).floor() as i32);
        if bx >= nx || bz >= nz {
            return None;
        }
        // the busy blocks are paved, blocks of flats stand on grass
        Some((KERB, if matches!(self.layout(bx, bz), Layout::Flats) { id::GRASS } else { id::PAVING }))
    }

    fn seed_of(&self, bx: i32, bz: i32) -> i32 {
        let nx = ((self.x1 - self.x0) / (self.block + self.street)).floor() as i32;
        self.seed.wrapping_mul(7919).wrapping_add((bz * nx + bx) as u32) as i32
    }
    /// What stands on block (bx, bz).
    pub fn layout(&self, bx: i32, bz: i32) -> Layout {
        let pitch = self.block + self.street;
        let (nx, nz) = (((self.x1 - self.x0) / pitch).floor() as i32, ((self.z1 - self.z0) / pitch).floor() as i32);
        let c = self.centre(bx, bz);
        let pick = hash(self.seed_of(bx, bz), 1, 3331);
        if self.top > 0 && bx == nx / 2 && bz == nz / 2 {
            Layout::Supertall
        } else if pick < 0.3 * (0.5 + c) {
            Layout::Towers
        } else if pick < 0.55 {
            Layout::Offices
        } else if pick < 0.8 {
            Layout::Flats
        } else {
            Layout::Dense
        }
    }
    /// 1 at the district's centre, 0 at its edge.
    fn centre(&self, bx: i32, bz: i32) -> f32 {
        let pitch = self.block + self.street;
        let (cx, cz) = ((self.x0 + self.x1) * 0.5, (self.z0 + self.z1) * 0.5);
        let half = ((self.x1 - self.x0).max(self.z1 - self.z0)) * 0.5;
        let (mx, mz) = (self.x0 + self.street * 0.5 + bx as f32 * pitch + self.block * 0.5, self.z0 + self.street * 0.5 + bz as f32 * pitch + self.block * 0.5);
        (1.0 - ((mx - cx).abs().max((mz - cz).abs()) / half)).clamp(0.0, 1.0)
    }
}

/// How a city block is built up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Supertall,
    Towers,
    Offices,
    Flats,
    Dense,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    /// Steel lattice radio mast, `size` m tall.
    Mast,
    /// Concrete grain silo with a cone cap, `size` m tall.
    Silo,
    /// Brick factory chimney, `size` m tall.
    Chimney,
    /// Factory hall on a column grid, `size` m long.
    Hall,
}

/// One large structure at (x, z).
#[derive(Clone, Copy, Debug)]
pub struct Landmark {
    pub kind: Mark,
    pub x: f32,
    pub z: f32,
    pub size: f32,
}

#[inline]
fn c(m: f32) -> i32 {
    (m / VS).round() as i32
}

/// Lowest and highest ground (m) over a footprint, from its corners, edge midpoints and centre.
pub(crate) fn ground_range(t: &Terrain, x0: f32, z0: f32, x1: f32, z1: f32) -> (f32, f32) {
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for (fx, fz) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.0), (0.5, 1.0), (0.0, 0.5), (1.0, 0.5), (0.5, 0.5)] {
        let h = t.height(x0 + (x1 - x0) * fx, z0 + (z1 - z0) * fz);
        lo = lo.min(h);
        hi = hi.max(h);
    }
    (lo, hi)
}

/// Whether a footprint is somewhere a building can stand: not on a road, in water or on a steep slope.
pub(crate) fn buildable(t: &Terrain, x0: f32, z0: f32, x1: f32, z1: f32, max_slope: f32) -> bool {
    let (lo, hi) = ground_range(t, x0, z0, x1, z1);
    if hi - lo > max_slope || lo < t.d.water_y + 0.8 {
        return false;
    }
    let mut k = 0;
    while k < 9 {
        let (fx, fz) = ((k % 3) as f32 * 0.5, (k / 3) as f32 * 0.5);
        if t.column(x0 + (x1 - x0) * fx, z0 + (z1 - z0) * fz).top == id::ASPHALT {
            return false;
        }
        k += 1;
    }
    true
}

/// Foundation from below the lowest ground up to the floor, so nothing floats on a slope.
fn foundation(x0: i32, z0: i32, x1: i32, z1: i32, glo: f32, fy: i32, mat: u8) -> Prim {
    Prim::new([x0, c(glo) - 8, z0], [x1, fy, z1], Shape::Box, mat)
}

/// A steel lattice mast `h` m tall on a concrete pad, with a lamp on top.
fn mast(t: &Terrain, cx: f32, cz: f32, h: f32) -> Structure {
    let (glo, ghi) = ground_range(t, cx - 2.5, cz - 2.5, cx + 2.5, cz + 2.5);
    let fy = c(ghi + 0.3);
    let (x0, z0) = (c(cx - 1.5), c(cz - 1.5));
    let (x1, z1) = (x0 + 60, z0 + 60);
    let top = fy + c(h);
    let mut p = vec![foundation(x0 - 20, z0 - 20, x1 + 20, z1 + 20, glo, fy, id::CONCRETE)];
    const LEG: i32 = 4;
    for (lx, lz) in [(x0, z0), (x1 - LEG, z0), (x0, z1 - LEG), (x1 - LEG, z1 - LEG)] {
        p.push(Prim::new([lx, fy, lz], [lx + LEG, top, lz + LEG], Shape::Box, id::STEEL_PLATE));
    }
    let mut y = fy + 50;
    while y + 3 < top {
        p.push(Prim::new([x0, y, z0], [x1, y + 3, z0 + 3], Shape::Box, id::STEEL_PLATE));
        p.push(Prim::new([x0, y, z1 - 3], [x1, y + 3, z1], Shape::Box, id::STEEL_PLATE));
        p.push(Prim::new([x0, y, z0], [x0 + 3, y + 3, z1], Shape::Box, id::STEEL_PLATE));
        p.push(Prim::new([x1 - 3, y, z0], [x1, y + 3, z1], Shape::Box, id::STEEL_PLATE));
        y += 60;
    }
    // a central core under the top deck: its middle is too far from the legs for steel to span
    p.push(Prim::new([x0 + 24, fy, z0 + 24], [x0 + 36, top, z0 + 36], Shape::Box, id::STEEL_PLATE));
    p.push(Prim::new([x0, top, z0], [x1, top + 4, z1], Shape::Box, id::STEEL_PLATE));
    p.push(Prim::new([x0 + 24, top + 4, z0 + 24], [x0 + 36, top + 16, z0 + 36], Shape::Box, id::LAMP));
    Structure::new("mast", p)
}

/// A hollow vertical cylinder (radius `r` m, walls `wall` cells) from `fy` to `top`, capped by a 45° cone shell.
fn tower(p: &mut Vec<Prim>, x: i32, z: i32, r: i32, wall: i32, fy: i32, top: i32, mat: u8, cap: bool) {
    p.push(Prim::new([x - r, fy, z - r], [x + r, top, z + r], Shape::Cyl, mat));
    p.push(Prim::new([x - r + wall, fy + 4, z - r + wall], [x + r - wall, top + 1, z + r - wall], Shape::Cyl, id::AIR));
    if cap {
        // a steel cone roof on a steel post in the middle: masonry cannot span a roof this wide
        p.push(Prim::new([x - r, top, z - r], [x + r, top + r, z + r], Shape::Cone, id::STEEL_PLATE));
        let i = r - wall;
        p.push(Prim::new([x - i, top - 1, z - i], [x + i, top + i, z + i], Shape::Cone, id::AIR));
        p.push(Prim::new([x - 3, fy, z - 3], [x + 3, top + r, z + 3], Shape::Box, id::STEEL_PLATE));
    }
}

fn silo(t: &Terrain, cx: f32, cz: f32, h: f32) -> Structure {
    let r = 3.2;
    let (glo, ghi) = ground_range(t, cx - r, cz - r, cx + r, cz + r);
    let fy = c(ghi + 0.2);
    let (x, z, rc) = (c(cx), c(cz), c(r));
    let mut p = vec![foundation(x - rc, z - rc, x + rc, z + rc, glo, fy, id::CONCRETE)];
    tower(&mut p, x, z, rc, 6, fy, fy + c(h), id::CONCRETE, true);
    Structure::new("silo", p)
}

fn chimney(t: &Terrain, cx: f32, cz: f32, h: f32) -> Structure {
    let r = 1.7;
    let (glo, ghi) = ground_range(t, cx - r - 1.0, cz - r - 1.0, cx + r + 1.0, cz + r + 1.0);
    let fy = c(ghi + 0.2);
    let (x, z, rc) = (c(cx), c(cz), c(r));
    let mut p = vec![foundation(x - rc - 20, z - rc - 20, x + rc + 20, z + rc + 20, glo, fy, id::CONCRETE)];
    p.push(Prim::new([x - rc - 12, fy, z - rc - 12], [x + rc + 12, fy + 60, z + rc + 12], Shape::Box, id::BRICK));
    tower(&mut p, x, z, rc, 8, fy, fy + c(h), id::BRICK, false);
    Structure::new("chimney", p)
}

/// A factory hall `l` m long and 0.6 l wide, 9 m tall: reinforced concrete walls, high window bands, a big door,
/// and a flat roof on a 2.4 m column grid (the support rule: nothing hangs more than its material's span from what
/// holds it up, and reinforced concrete spans 2 m).
fn hall(t: &Terrain, cx: f32, cz: f32, l: f32) -> Structure {
    let wd = (l * 0.6 / 4.0).round() * 4.0;
    let l = (l / 4.0).round() * 4.0;
    let (glo, ghi) = ground_range(t, cx - l * 0.5, cz - wd * 0.5, cx + l * 0.5, cz + wd * 0.5);
    let fy = c(ghi + 0.2);
    let (x0, z0) = (c(cx - l * 0.5), c(cz - wd * 0.5));
    let (x1, z1) = (x0 + c(l), z0 + c(wd));
    let top = fy + c(9.0);
    const WALL: i32 = 6;
    let mut p = vec![foundation(x0, z0, x1, z1, glo, fy, id::CONCRETE)];
    p.push(Prim::new([x0, fy, z0], [x1, top, z1], Shape::Box, id::REINFORCED));
    p.push(Prim::new([x0 + WALL, fy, z0 + WALL], [x1 - WALL, top, z1 - WALL], Shape::Box, id::AIR));
    // window bands high on the long walls
    let mut x = x0 + 40;
    while x + 60 < x1 - 20 {
        p.push(Prim::new([x, top - 50, z0], [x + 60, top - 20, z0 + WALL], Shape::Box, id::GLASS));
        p.push(Prim::new([x, top - 50, z1 - WALL], [x + 60, top - 20, z1], Shape::Box, id::GLASS));
        x += 80;
    }
    // columns every 2.4 m
    const GRID: i32 = 48;
    let mut cx_ = x0 + GRID;
    while cx_ < x1 - GRID / 2 {
        let mut cz_ = z0 + GRID;
        while cz_ < z1 - GRID / 2 {
            p.push(Prim::new([cx_ - 4, fy, cz_ - 4], [cx_ + 4, top, cz_ + 4], Shape::Box, id::REINFORCED));
            cz_ += GRID;
        }
        cx_ += GRID;
    }
    p.push(Prim::new([x0, top, z0], [x1, top + 6, z1], Shape::Box, id::REINFORCED));
    // loading door on the short side
    let zm = (z0 + z1) / 2;
    p.push(Prim::new([x0, fy, zm - 35], [x0 + WALL, fy + 100, zm + 35], Shape::Box, id::AIR));
    Structure::new("hall", p)
}

/// Place every village and landmark of a map. Houses that would land on a road, in water, on a steep slope or on
/// another house are skipped; the rest of the layout does not depend on them.
pub fn place(t: &Terrain, start: (f32, f32)) -> Structures {
    let mut list: Vec<Structure> = Vec::new();
    let mut taken: Vec<(f32, f32, f32, f32)> = Vec::new();
    let free = |taken: &Vec<(f32, f32, f32, f32)>, a: (f32, f32, f32, f32)| {
        taken.iter().all(|b| a.2 + 3.0 < b.0 || b.2 + 3.0 < a.0 || a.3 + 3.0 < b.1 || b.3 + 3.0 < a.1)
    };
    for lm in &t.d.landmarks {
        let s = match lm.kind {
            Mark::Mast => mast(t, lm.x, lm.z, lm.size),
            Mark::Silo => silo(t, lm.x, lm.z, lm.size),
            Mark::Chimney => chimney(t, lm.x, lm.z, lm.size),
            Mark::Hall => hall(t, lm.x, lm.z, lm.size),
        };
        taken.push((s.lo[0] as f32 * VS, s.lo[2] as f32 * VS, s.hi[0] as f32 * VS, s.hi[2] as f32 * VS));
        list.push(s);
    }
    for (vi, v) in t.d.villages.iter().enumerate() {
        let mut placed = 0;
        let mut k = 0;
        while placed < v.houses && k < v.houses * 4 {
            let seed = vi as i32 * 1000 + k as i32;
            let r = |q: i32| hash(seed, q, 977);
            let ang = k as f32 * 2.399_963 + r(1) * 0.6;
            let rad = 10.0 + 8.5 * (k as f32).sqrt() + r(2) * 4.0;
            k += 1;
            let (x, z) = (v.x + ang.cos() * rad, v.z + ang.sin() * rad);
            let (w, d) = (8.0 + r(3) * 4.5, 7.2 + r(4) * 2.6);
            let (w, d) = if r(5) < 0.5 { (w, d) } else { (d, w) };
            let fp = (x - w * 0.5, z - d * 0.5, x + w * 0.5, z + d * 0.5);
            if ((x - start.0).powi(2) + (z - start.1).powi(2)).sqrt() < 30.0 {
                continue;
            }
            if !free(&taken, fp) || !buildable(t, fp.0, fp.1, fp.2, fp.3, 2.2) {
                continue;
            }
            let floors = if r(6) < 0.4 { 2 } else { 1 };
            taken.push(fp);
            // a house row of the buildings table, its footprint as found here
            let mut p = crate::buildings::Plan::new(crate::buildings::HOUSE, seed as u32, c(x), c(z));
            (p.w, p.d, p.floors) = (c(w), c(d), floors);
            list.push(crate::buildings::generate(t, &p));
            placed += 1;
        }
    }
    for (di, d) in t.d.districts.iter().enumerate() {
        let plans = district_plans(d, di as u32);
        // one generator run per lot, on the pool (a downtown is hundreds of buildings)
        let mut out: Vec<Option<Structure>> = (0..plans.len()).map(|_| None).collect();
        crate::pool::par_each(&mut out, |i, o| *o = Some(crate::buildings::generate(t, &plans[i])));
        list.extend(out.into_iter().flatten());
    }
    Structures::build(list)
}

/// The lots of district `d` as building plans.
pub fn district_plans(d: &District, di: u32) -> Vec<crate::buildings::Plan> {
    use crate::buildings::{Plan, BANK, BLOCK, HOUSE, OFFICE, SHOP, SKYSCRAPER, TOWER};
    let mut plans = Vec::new();
    let pitch = d.block + d.street;
    let (nx, nz) = (((d.x1 - d.x0) / pitch).floor() as i32, ((d.z1 - d.z0) / pitch).floor() as i32);
    let inner = d.block;
    for bz in 0..nz {
        for bx in 0..nx {
            let seed = d.seed.wrapping_mul(7919).wrapping_add(di * 100_003 + (bz * nx + bx) as u32);
            let how = d.layout(bx, bz);
            let r = |q: i32| hash(seed as i32, q, 3331);
            let (x0, z0) = (d.x0 + d.street * 0.5 + bx as f32 * pitch, d.z0 + d.street * 0.5 + bz as f32 * pitch);
            let (mx, mz) = (x0 + inner * 0.5, z0 + inner * 0.5);
            // 1 at the centre, 0 at the edge: floors scale with it
            let centre = d.centre(bx, bz);
            let mut lot = |kind: usize, x: f32, z: f32, w: f32, dd: f32, k: i32, rot: u8, tall: f32| {
                let mut p = Plan::new(kind, seed.wrapping_add(k as u32 * 31), c(x), c(z));
                p = p.resolved();
                let (fw, fd) = (c(w), c(dd));
                p.w = p.w.min(fw).max(40);
                p.d = p.d.min(fd).max(40);
                p.floors = ((p.floors as f32) * tall).round().max(1.0) as i32;
                p.rot = rot;
                plans.push(p);
            };
            let tall = 0.45 + 0.9 * centre * centre + 0.25 * r(2);
            if how == Layout::Supertall {
                // the supertall: one lot, the whole block
                let mut p = Plan::new(SKYSCRAPER, seed, c(mx), c(mz)).resolved();
                p.w = c(inner * 0.6);
                p.d = c(inner * 0.6);
                p.floors = d.top;
                plans.push(p);
            } else if how == Layout::Towers {
                // four skyscrapers
                for k in 0..4 {
                    let (qx, qz) = ((k % 2) as f32, (k / 2) as f32);
                    lot(SKYSCRAPER, x0 + inner * (0.25 + 0.5 * qx), z0 + inner * (0.25 + 0.5 * qz), inner * 0.42, inner * 0.42, k, (k % 4) as u8, tall);
                }
            } else if how == Layout::Offices {
                // six offices, two rows of three
                for k in 0..6 {
                    let (qx, qz) = ((k % 2) as f32, (k / 2) as f32);
                    lot(OFFICE, x0 + inner * (0.25 + 0.5 * qx), z0 + inner * (1.0 / 6.0 + qz / 3.0), inner * 0.46, inner * 0.3, k, if k % 2 == 0 { 0 } else { 2 }, tall);
                }
            } else if how == Layout::Flats {
                // three long apartment blocks
                for k in 0..3 {
                    lot(BLOCK, mx, z0 + inner * (1.0 / 6.0 + k as f32 / 3.0), inner * 0.95, inner * 0.28, k, if k == 0 { 0 } else { 2 }, 0.7 + 0.5 * centre);
                }
            } else {
                // a dense block: 7 × 7 small lots of houses, shops, a bank, low towers
                let n = 7;
                let q = inner / n as f32;
                for k in 0..n * n {
                    let (ix, iz) = ((k % n) as f32, (k / n) as f32);
                    let kind = match (r(10 + k) * 10.0) as i32 {
                        0..=3 => HOUSE,
                        4..=7 => SHOP,
                        8 => BANK,
                        _ => TOWER,
                    };
                    let f = if kind == TOWER { 0.3 } else { 1.0 };
                    lot(kind, x0 + q * (ix + 0.5), z0 + q * (iz + 0.5), q * 0.88, q * 0.88, k, (k % 4) as u8, f);
                }
            }
        }
    }
    plans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes() {
        let b = Prim::new([0, 0, 0], [10, 10, 10], Shape::Cyl, 1);
        assert!(b.contains(5, 3, 5) && !b.contains(0, 3, 0));
        let g = Prim::new([0, 0, 0], [10, 100, 10], Shape::GableX, 1);
        // ridge in the middle of z, 5 cells up; the eaves only at the floor
        assert!(g.contains(3, 4, 5) && !g.contains(3, 6, 5) && g.contains(3, 0, 0) && !g.contains(3, 1, 0));
        let k = Prim::new([0, 0, 0], [10, 100, 10], Shape::Cone, 1);
        assert!(k.contains(5, 0, 5) && k.contains(5, 4, 5) && !k.contains(5, 6, 5) && !k.contains(1, 3, 5));
    }
}
