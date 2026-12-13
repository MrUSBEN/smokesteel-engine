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
}

#[derive(Clone, Copy, Debug)]
pub struct Prim {
    pub lo: [i32; 3],
    pub hi: [i32; 3],
    pub shape: Shape,
    pub mat: u8,
}

impl Prim {
    fn new(lo: [i32; 3], hi: [i32; 3], shape: Shape, mat: u8) -> Prim {
        Prim { lo, hi, shape, mat }
    }
    #[inline]
    fn contains(&self, x: i32, y: i32, z: i32) -> bool {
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
}

impl Structure {
    fn new(kind: &'static str, prims: Vec<Prim>) -> Structure {
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for p in &prims {
            for k in 0..3 {
                lo[k] = lo[k].min(p.lo[k]);
                hi[k] = hi[k].max(p.hi[k]);
            }
        }
        Structure { kind, lo, hi, prims }
    }
    /// What the structure puts in global cell (x, y, z), if anything (`Some(AIR)` carves the ground).
    #[inline]
    pub fn cell(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        if x < self.lo[0] || y < self.lo[1] || z < self.lo[2] || x >= self.hi[0] || y >= self.hi[1] || z >= self.hi[2] {
            return None;
        }
        let mut r = None;
        for p in &self.prims {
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
        for p in &self.prims {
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

/// All structures of a map, with a coarse grid for lookups.
#[derive(Default)]
pub struct Structures {
    pub list: Vec<Structure>,
    tiles: HashMap<(i32, i32), Vec<u32>>,
}

impl Structures {
    fn build(list: Vec<Structure>) -> Structures {
        let mut tiles: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, s) in list.iter().enumerate() {
            for tz in s.lo[2].div_euclid(TILE)..=(s.hi[2] - 1).div_euclid(TILE) {
                for tx in s.lo[0].div_euclid(TILE)..=(s.hi[0] - 1).div_euclid(TILE) {
                    tiles.entry((tx, tz)).or_default().push(i as u32);
                }
            }
        }
        Structures { list, tiles }
    }
    /// Structures whose box meets the cell box `lo..hi`.
    pub fn overlapping(&self, lo: [i32; 3], hi: [i32; 3]) -> Vec<&Structure> {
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
        ids.into_iter().map(|i| &self.list[i as usize]).collect()
    }
    /// What any structure puts in global cell (x, y, z).
    pub fn cell(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let v = self.tiles.get(&(x.div_euclid(TILE), z.div_euclid(TILE)))?;
        let mut r = None;
        for &i in v {
            if let Some(m) = self.list[i as usize].cell(x, y, z) {
                r = Some(m);
            }
        }
        r
    }
}

/// A village: `houses` houses around (x, z).
#[derive(Clone, Copy, Debug)]
pub struct Village {
    pub x: f32,
    pub z: f32,
    pub houses: u32,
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
fn ground_range(t: &Terrain, x0: f32, z0: f32, x1: f32, z1: f32) -> (f32, f32) {
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for (fx, fz) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.0), (0.5, 1.0), (0.0, 0.5), (1.0, 0.5), (0.5, 0.5)] {
        let h = t.height(x0 + (x1 - x0) * fx, z0 + (z1 - z0) * fz);
        lo = lo.min(h);
        hi = hi.max(h);
    }
    (lo, hi)
}

/// Whether a footprint is somewhere a building can stand: not on a road, in water or on a steep slope.
fn buildable(t: &Terrain, x0: f32, z0: f32, x1: f32, z1: f32, max_slope: f32) -> bool {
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

/// A house: `w` x `d` m, `floors` storeys of 3 m, brick/plaster/wood/stone walls, partitions, windows, a door and a
/// gable roof shell.
fn house(t: &Terrain, cx: f32, cz: f32, w: f32, d: f32, floors: i32, seed: i32) -> Structure {
    let (glo, ghi) = ground_range(t, cx - w * 0.5, cz - d * 0.5, cx + w * 0.5, cz + d * 0.5);
    let fy = c(ghi + 0.15);
    let (x0, z0) = (c(cx - w * 0.5), c(cz - d * 0.5));
    let (x1, z1) = (x0 + c(w), z0 + c(d));
    const WALL: i32 = 5;
    const STOREY: i32 = 60;
    const SLAB: i32 = 4;
    let top = fy + floors * STOREY;
    let r = |k: i32| hash(seed, k, 4111);
    let walls = [id::BRICK, id::PLASTER, id::WOOD, id::STONE, id::BRICK, id::CONCRETE];
    let wall = walls[(r(1) * walls.len() as f32) as usize % walls.len()];
    let roof = if r(2) < 0.55 { id::TILE } else { id::DARK_WOOD };
    let mut p = vec![foundation(x0, z0, x1, z1, glo, fy, id::CONCRETE)];
    p.push(Prim::new([x0, fy, z0], [x1, top, z1], Shape::Box, wall));
    p.push(Prim::new([x0 + WALL, fy, z0 + WALL], [x1 - WALL, top, z1 - WALL], Shape::Box, id::AIR));
    // partitions keep every floor and ceiling cell within reach of a wall (spans under MAX_SPAN)
    let (xm, zm) = ((x0 + x1) / 2, (z0 + z1) / 2);
    let split_x = x1 - x0 > 2 * 46;
    let split_z = z1 - z0 > 2 * 46;
    if split_z {
        p.push(Prim::new([x0, fy, zm - 2], [x1, top, zm + 2], Shape::Box, id::DRYWALL));
    }
    if split_x {
        p.push(Prim::new([xm - 2, fy, z0], [xm + 2, top, z1], Shape::Box, id::DRYWALL));
    }
    for f in 0..floors {
        let y = fy + f * STOREY;
        // upper floors: a wooden slab
        if f > 0 {
            p.push(Prim::new([x0 + WALL, y, z0 + WALL], [x1 - WALL, y + SLAB, z1 - WALL], Shape::Box, id::WOOD));
        }
        let fl = if f > 0 { y + SLAB } else { y };
        // doorways through the partitions
        if split_z {
            p.push(Prim::new([x0 + 20 + (r(10 + f) * 30.0) as i32, fl, zm - 2], [x0 + 40 + (r(10 + f) * 30.0) as i32, fl + 42, zm + 2], Shape::Box, id::AIR));
        }
        if split_x {
            p.push(Prim::new([xm - 2, fl, z0 + 20], [xm + 2, fl + 42, z0 + 40], Shape::Box, id::AIR));
        }
        // windows: 1.2 m squares, sill at 0.9 m, every ~2.6 m along each wall away from corners
        let (wy0, wy1) = (y + 18, y + 42);
        let mut along = |a0: i32, a1: i32, at_x: bool, fixed: i32| {
            let n = ((a1 - a0 - 40) / 52).max(0);
            for k in 0..n {
                let m = a0 + 20 + (a1 - a0 - 40) * (2 * k + 1) / (2 * n) - 12;
                if at_x {
                    p.push(Prim::new([fixed, wy0, m], [fixed + WALL, wy1, m + 24], Shape::Box, id::GLASS));
                } else {
                    p.push(Prim::new([m, wy0, fixed], [m + 24, wy1, fixed + WALL], Shape::Box, id::GLASS));
                }
            }
        };
        along(x0, x1, false, z0);
        along(x0, x1, false, z1 - WALL);
        along(z0, z1, true, x0);
        along(z0, z1, true, x1 - WALL);
    }
    // front door
    let dx = x0 + 24 + (r(3) * ((x1 - x0 - 70).max(1)) as f32) as i32;
    p.push(Prim::new([dx, fy, z0], [dx + 20, fy + 42, z0 + WALL], Shape::Box, id::AIR));
    // ceiling, then the roof shell: ridge along the long side, 45°, resting on the walls
    p.push(Prim::new([x0 + WALL, top, z0 + WALL], [x1 - WALL, top + SLAB, z1 - WALL], Shape::Box, id::WOOD));
    let tall = 2000;
    // a ridge wall in the attic under the ridge (the roof's middle is too far from the walls to span)
    if x1 - x0 >= z1 - z0 {
        p.push(Prim::new([x0, top, z0 - 2], [x1, top + tall, z1 + 2], Shape::GableX, roof));
        p.push(Prim::new([x0 + WALL, top + SLAB, z0 + 2 * WALL], [x1 - WALL, top + tall, z1 - 2 * WALL], Shape::GableX, id::AIR));
        let ridge = top + (z1 - z0 + 5) / 2 - 1;
        p.push(Prim::new([x0 + WALL, top + SLAB, zm - 1], [x1 - WALL, ridge, zm + 1], Shape::Box, id::WOOD));
    } else {
        p.push(Prim::new([x0 - 2, top, z0], [x1 + 2, top + tall, z1], Shape::GableZ, roof));
        p.push(Prim::new([x0 + 2 * WALL, top + SLAB, z0 + WALL], [x1 - 2 * WALL, top + tall, z1 - WALL], Shape::GableZ, id::AIR));
        let ridge = top + (x1 - x0 + 5) / 2 - 1;
        p.push(Prim::new([xm - 1, top + SLAB, z0 + WALL], [xm + 1, ridge, z1 - WALL], Shape::Box, id::WOOD));
    }
    let mut s = Structure::new("house", p);
    // the gables' boxes are tall: clip the bounds to where the roof can be
    s.hi[1] = top + ((x1 - x0).max(z1 - z0) / 2) + 8;
    s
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
            let (w, d) = (7.0 + r(3) * 4.0, 5.5 + r(4) * 2.5);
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
            list.push(house(t, x, z, w, d, floors, seed));
            placed += 1;
        }
    }
    Structures::build(list)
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
