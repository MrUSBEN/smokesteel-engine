//! Persistent loose voxel bodies (prototype `createBody` … `updateBodies`). Unsupported pieces keep their own small
//! grid and shape forever (never re-voxelised), move as rigid bodies with sample-point contacts against the world
//! and each other, sleep when calm, wake on contact or edits, and split when carved apart.

use std::collections::HashMap;

use crate::fx::{mat_rgb, Filter};
use crate::game::Game;
use crate::material::{class, color_of, material};
use crate::math::{v3, Quat, V3};
use crate::world::{xyz, World, VS};

/// One voxel handed to a new body (grid coords in the source frame).
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub i: i32,
    pub j: i32,
    pub k: i32,
    pub m: u8,
    pub s: u8,
    pub cr: u8,
    pub bu: u8,
    /// Heat content (NaN = at the world temperature) and fire (fuel left, 0 = not burning) it carries into its new
    /// off keeps burning.
    pub heat: f32,
    pub fire: f32,
}

/// Where cells come from: the world (identity) or another body.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub pos: V3,
    pub q: Quat,
    pub c: V3,
    /// Cells per grid cell along each side (1: 5 cm; a coarse piece's 2, 4, 8 or 16).
    pub scale: i32,
}
/// A body's grids, ready to become one (`push_grid_body`).
pub(crate) struct Grids {
    pub w: i32,
    pub h: i32,
    pub d: i32,
    pub gm: Vec<u8>,
    pub gs: Vec<u8>,
    pub gc: Vec<u8>,
    pub gb: Vec<u8>,
    pub heat: crate::thermal::CellMap<f32>,
    pub fire: HashMap<usize, f32>,
}
/// No part (an empty cell) in `cut_parts`.
pub(crate) const NO_PART: u32 = u32::MAX;

pub const WORLD_FRAME: Frame = Frame { pos: V3::ZERO, q: Quat::IDENTITY, c: V3::ZERO, scale: 1 };

pub struct Body {
    pub id: u32,
    pub w: i32,
    pub h: i32,
    pub d: i32,
    /// Material, shade, crack, burn per local cell, index `x + W*(z + D*y)`.
    pub gm: Vec<u8>,
    pub gs: Vec<u8>,
    pub gc: Vec<u8>,
    pub gb: Vec<u8>,
    /// Centre of mass in grid space (metres), position of that centre in the world, orientation.
    pub c: V3,
    pub pos: V3,
    pub q: Quat,
    pub v: V3,
    pub wv: V3,
    pub sleep: bool,
    pub rest: i32,
    pub age: f32,
    pub snd: f32,
    /// Last time a hit of this body did damage (see `impact_damage`).
    pub bump: f32,
    /// Mass in voxels.
    pub m: f32,
    pub rad: f32,
    /// Average density (kg/m³) of its voxels (buoyancy).
    pub rho: f32,
    pub inv: [f32; 3],
    pub samp: Vec<V3>,
    /// A few of `samp` spread over the surface (farthest-point picks, at most `PIECE_SAMPLES`): piece-to-piece
    /// contacts test these against the other piece's voxels; the world still sees every sample.
    pub bsamp: Vec<V3>,
    pub heat: crate::thermal::CellMap<f32>,
    /// Burning cells (cell -> fuel seconds left), by the same fire rule as the world's.
    pub fire: HashMap<usize, f32>,
    /// A big burning piece burns by zones (`burnzone`): `fire` then holds only its lit zones' flame cells.
    pub zones: Option<Box<crate::burnzone::Zones>>,
    /// Cells burnt out (fully charred, no fuel left) waiting to drop off together, and when the first of them burnt
    /// out: a burning piece sheds its ash in batches, so it is not re-split and woken for every cell (`burn_bodies`).
    pub ash: Vec<usize>,
    pub ash_t: f32,
    /// Bumped whenever the voxels change, so the app knows to remesh.
    pub rev: u32,
    pub hits: i32,
    /// Restitution (mass-weighted from its materials' `bounce`).
    pub e: f32,
    /// Broke off the world (rubble): may settle back into it (`settle_rubble`). Spawned objects and items never do.
    pub debris: bool,
    /// Seconds asleep since it last moved (a wake that leaves it calm — an edit or fire beside it — keeps the count, so
    /// rubble beside a burning house still settles).
    pub still: f32,
    /// 25 cm block summary of a big piece (`blocks.rs`), rebuilt with its mass; `None` for small pieces.
    pub blk: Option<Box<crate::blocks::Blocks>>,
    /// `rev` the block summary was made at: anything that changed the cells since bumped `rev`, so `blk` is current
    /// only while they match (the mesher skips buried and empty blocks only then).
    pub blk_rev: u32,
    /// A resting big piece's cells kept cold (`blocks::Cold`): `gm`, `gs`, `gc` and `gb` are then empty, point reads
    /// (`get`, `color`) decode one cell, and anything that changes or walks the cells thaws it first (`thaw`, and
    /// every `wake`). Frozen by `Game::freeze_shells`.
    pub cold: Option<Box<crate::blocks::Cold>>,
    /// World cells per grid cell along each side: 1 (5 cm) for every piece but the coarse ones a huge break-off
    /// makes (`coarse.rs`, batch 14 step 3): 2, 4, 8 or 16 (0.8 m), so a 100 m chunk is thousands of cells, not
    /// tens of millions. Grid space is metres either way (`vs()` per cell); mass `m` counts world cells.
    pub scale: i32,
}

impl Body {
    #[inline]
    pub fn idx(&self, x: i32, y: i32, z: i32) -> usize {
        (x + self.w * (z + self.d * y)) as usize
    }
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        if x < 0 || y < 0 || z < 0 || x >= self.w || y >= self.h || z >= self.d {
            0
        } else if let Some(c) = &self.cold {
            c.get(0, x, y, z, self.w, self.h, self.d)
        } else {
            self.gm[self.idx(x, y, z)]
        }
    }
    /// Cells in the grid (`w·h·d`; the length of `gm` unless the piece is cold).
    #[inline]
    pub fn grid_len(&self) -> usize {
        (self.w * self.h * self.d) as usize
    }
    /// Material, shade, crack and burn of local cell `k`, cold or not.
    pub fn cell_at(&self, k: usize) -> (u8, u8, u8, u8) {
        match &self.cold {
            Some(c) => {
                let (x, y, z) = self.cell_of(k);
                let g = |l| c.get(l, x, y, z, self.w, self.h, self.d);
                (g(0), g(1), g(2), g(3))
            }
            None => (self.gm[k], self.gs[k], self.gc[k], self.gb[k]),
        }
    }
    /// Keep the cells cold (see `cold`). Nothing changes that anyone can see: same mass, shape, mesh and samples.
    pub fn freeze(&mut self) {
        if self.cold.is_some() {
            return;
        }
        let _t = Tdbg::new("freeze");
        let c = crate::blocks::Cold::pack([&self.gm, &self.gs, &self.gc, &self.gb], self.w, self.h, self.d);
        self.cold = Some(Box::new(c));
        self.gm = Vec::new();
        self.gs = Vec::new();
        self.gc = Vec::new();
        self.gb = Vec::new();
    }
    /// The cells back as grids (a no-op unless cold).
    pub fn thaw(&mut self) {
        let Some(c) = self.cold.take() else { return };
        let _t = Tdbg::new("thaw");
        let [gm, gs, gc, gb] = c.unpack(self.w, self.h, self.d);
        (self.gm, self.gs, self.gc, self.gb) = (gm, gs, gc, gb);
    }
    #[inline]
    pub fn is_cold(&self) -> bool {
        self.cold.is_some()
    }
    #[inline]
    pub fn cell_of(&self, k: usize) -> (i32, i32, i32) {
        let k = k as i32;
        (k % self.w, k / (self.w * self.d), (k / self.w) % self.d)
    }
    /// Whole-piece work on 25 cm blocks (`blocks.rs`): big 5 cm pieces only (a coarse piece's cells are already big).
    #[inline]
    pub fn uses_blocks(&self) -> bool {
        self.scale == 1 && self.gm.len() >= crate::blocks::BLOCKS_FROM
    }
    /// Size of one grid cell (m): `VS` times `scale`.
    #[inline]
    pub fn vs(&self) -> f32 {
        VS * self.scale as f32
    }
    /// What it is made of, in m³ of solid stuff (a coarse piece's cells are mostly rooms).
    pub fn volume(&self) -> f32 {
        self.m * VS.powi(3) * if self.scale > 1 { crate::rubble::SHARE } else { 1.0 }
    }
    /// The commonest thing it is made of (glass aside).
    pub fn main_mat(&self) -> u8 {
        let mut n = [0u32; 256];
        for &m in self.gm.iter().step_by(1 + self.gm.len() / 4096) {
            n[m as usize] += 1;
        }
        (1..crate::material::MATERIALS.len()).filter(|&m| !material(m as u8).glass).max_by_key(|&m| n[m]).filter(|&m| n[m] > 0).unwrap_or(crate::material::id::RUBBLE as usize) as u8
    }
    /// World cells one grid cell stands for (`scale`³).
    #[inline]
    pub fn cell_w(&self) -> f32 {
        (self.scale * self.scale * self.scale) as f32
    }
    /// World point to grid space (metres).
    #[inline]
    pub fn to_grid(&self, p: V3) -> V3 {
        self.q.conj().rot(p - self.pos) + self.c
    }
    /// Grid space (metres) to world.
    #[inline]
    pub fn to_world(&self, g: V3) -> V3 {
        self.q.rot(g - self.c) + self.pos
    }
    /// Is the world point inside a solid voxel of this body?
    #[inline]
    pub fn contains(&self, p: V3) -> bool {
        let (l, vs) = (self.to_grid(p), self.vs());
        self.get((l.x / vs).floor() as i32, (l.y / vs).floor() as i32, (l.z / vs).floor() as i32) != 0
    }
    /// Has a solid cell within `r` (whole cells, at least one) of world point `p`?
    pub fn touches(&self, p: V3, r: f32) -> bool {
        let (l, vs) = (self.to_grid(p), self.vs());
        let (cx, cy, cz) = ((l.x / vs).floor() as i32, (l.y / vs).floor() as i32, (l.z / vs).floor() as i32);
        let n = ((r / vs).ceil() as i32).max(1);
        if cx + n < 0 || cy + n < 0 || cz + n < 0 || cx - n >= self.w || cy - n >= self.h || cz - n >= self.d {
            return false;
        }
        for y in cy - n..=cy + n {
            for z in cz - n..=cz + n {
                for x in cx - n..=cx + n {
                    if self.get(x, y, z) != 0 {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// Inverse inertia applied in world space.
    #[inline]
    fn iw(&self, v: V3) -> V3 {
        let mut l = self.q.conj().rot(v);
        l.x *= self.inv[0];
        l.y *= self.inv[1];
        l.z *= self.inv[2];
        self.q.rot(l)
    }
    #[inline]
    pub fn impulse(&mut self, dir: V3, j: f32, r: V3) {
        self.v += dir * (j / self.m);
        let a = r.cross(dir) * j;
        self.wv += self.iw(a);
    }
    #[inline]
    pub fn wake(&mut self) {
        self.thaw();
        self.sleep = false;
        self.rest = 0;
    }
    /// sRGB colour of a local cell.
    pub fn color(&self, k: usize) -> [f32; 3] {
        let (m, s, c, b) = self.cell_at(k);
        color_of(m, s, c, b)
    }
}

/// Depth and exit normal of a point inside solid cell (cx,cy,cz): the nearest open face, favouring up.
#[allow(clippy::too_many_arguments)]
/// Is window cell (x, y, z) solid for loose bodies? Inside the window that is the window; outside it, in a big
/// world, it is the stored world (terrain, structures and saved edits), so a body that rolls, flies or rests past
/// the window's edge, above its top or below its floor meets the real ground instead of air or a copied floor.
#[inline]
pub fn solid_at(w: &World, os: Option<&crate::outskirts::Outskirts>, x: i32, y: i32, z: i32) -> bool {
    let _ = os;
    w.get(x, y, z) != 0
}

pub fn exit_normal(sol: &dyn Fn(i32, i32, i32) -> bool, cx: i32, cy: i32, cz: i32, fx: f32, fy: f32, fz: f32) -> (f32, V3) {
    let mut dep = 9.0;
    let mut out = V3::Y;
    if !sol(cx, cy + 1, cz) && 1.0 - fy < dep {
        dep = 1.0 - fy;
        out = v3(0.0, 1.0, 0.0);
    }
    if !sol(cx + 1, cy, cz) && 1.0 - fx < dep {
        dep = 1.0 - fx;
        out = v3(1.0, 0.0, 0.0);
    }
    if !sol(cx - 1, cy, cz) && fx < dep {
        dep = fx;
        out = v3(-1.0, 0.0, 0.0);
    }
    if !sol(cx, cy, cz + 1) && 1.0 - fz < dep {
        dep = 1.0 - fz;
        out = v3(0.0, 0.0, 1.0);
    }
    if !sol(cx, cy, cz - 1) && fz < dep {
        dep = fz;
        out = v3(0.0, 0.0, -1.0);
    }
    if !sol(cx, cy - 1, cz) && fy < dep {
        dep = fy;
        out = v3(0.0, -1.0, 0.0);
    }
    if dep == 9.0 {
        dep = 1.0 - fy;
        out = V3::Y;
    }
    (dep * VS, out)
}

const NB6: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
const FACES: [(i32, i32, i32); 6] = NB6;
pub const MAX_BODIES: usize = 250;
/// Impacts faster than this (m/s along the contact) can do damage (see `impact_damage`), no more often than every
/// `IMPACT_GAP` s per body; a body's mass `m` is in units of `1 / KG_PER_M` kilograms.
pub const IMPACT_V: f32 = 4.0;
const IMPACT_GAP: f32 = 0.15;
pub const KG_PER_M: f32 = 0.125;
pub const GRAB_MAX: f32 = 2800.0;
pub const GRAB_F: f32 = GRAB_MAX * 9.8 * 1.7;

fn nb18() -> impl Iterator<Item = (i32, i32, i32)> {
    let mut v: Vec<(i32, i32, i32)> = NB6.to_vec();
    for a in -1..=1i32 {
        for b in -1..=1i32 {
            for c in -1..=1i32 {
                if a.abs() + b.abs() + c.abs() == 2 {
                    v.push((a, b, c));
                }
            }
        }
    }
    v.into_iter()
}

impl Game {
    pub fn body(&self, id: u32) -> Option<&Body> {
        self.bodies.iter().find(|b| b.id == id)
    }
    pub fn body_mut(&mut self, id: u32) -> Option<&mut Body> {
        self.bodies.iter_mut().find(|b| b.id == id)
    }
    pub fn body_index(&self, id: u32) -> Option<usize> {
        self.bodies.iter().position(|b| b.id == id)
    }
    /// Nothing hangs: a resting piece with nothing under it (what held it was cut, burnt, settled or fell away)
    /// wakes and falls. Each resting piece is looked at every `AUDIT_TICKS` ticks (by id), so the cost is spread.
    pub(crate) fn wake_unsupported(&mut self) {
        let _t = Tdbg::new("ub_audit");
        let held = self.held.as_ref().map(|h| h.body);
        let tick = self.tick;
        let due: Vec<usize> = (0..self.bodies.len())
            .filter(|&i| {
                let b = &self.bodies[i];
                b.sleep && Some(b.id) != held && (b.id as u64 + tick) % AUDIT_TICKS == 0
            })
            .collect();
        for bi in due {
            if !self.has_support(bi) {
                self.bodies[bi].wake();
                self.prof_hover += 1;
            }
        }
    }

    /// Whether a piece has something under it: the world or another piece just below its lowest samples.
    pub fn has_support(&self, bi: usize) -> bool {
        let b = &self.bodies[bi];
        if b.samp.is_empty() {
            return true;
        }
        let pts: Vec<V3> = b.samp.iter().map(|s| b.q.rot(*s) + b.pos).collect();
        let lo = pts.iter().fold(f32::MAX, |a, p| a.min(p.y));
        let low: Vec<V3> = pts.into_iter().filter(|p| p.y < lo + SUPPORT_BAND).collect();
        let (w, os) = (&self.world, self.outskirts.as_deref());
        // a coarse piece rests on bricks (`world_contacts`): what fills any of the brick under it holds it up. (Asked
        // about the 14 cm under it, it was woken and came to rest again for ever.)
        if b.scale * 2 >= crate::coarse::B {
            let n = crate::coarse::B;
            let mut seen = std::collections::HashSet::new();
            for p in &low {
                for d in [0.0, 0.14] {
                    let c = (*p - v3(0.0, d, 0.0)).cell();
                    let k = [c.0.div_euclid(n), c.1.div_euclid(n), c.2.div_euclid(n)];
                    if seen.insert(k) && (0..n * n * n / 8).any(|i| solid_at(w, os, k[0] * n + i % (n / 2) * 2, k[1] * n + i / (n * n / 4) * 2, k[2] * n + i / (n / 2) % (n / 2) * 2)) {
                        return true;
                    }
                }
            }
        }
        for p in &low {
            for d in [0.04, 0.09, 0.14] {
                let (x, y, z) = (*p - v3(0.0, d, 0.0)).cell();
                if solid_at(w, os, x, y, z) {
                    return true;
                }
            }
        }
        self.bodies.iter().enumerate().any(|(j, o)| {
            j != bi && o.pos.dist(b.pos) < o.rad + b.rad + 0.3 && low.iter().any(|p| o.touches(*p - v3(0.0, 0.1, 0.0), 0.12f32.max(o.vs().max(b.vs()) * 0.75)))
        }) || self.balanced(bi)
    }

    /// Held higher up than its lowest points (over the tip of a mound, across two stumps): what is under it, world or
    /// pieces, lies under its centre or on both sides of it.
    fn balanced(&self, bi: usize) -> bool {
        let b = &self.bodies[bi];
        let (w, os) = (&self.world, self.outskirts.as_deref());
        let near: Vec<&Body> = self.bodies.iter().enumerate().filter(|(j, o)| *j != bi && o.pos.dist(b.pos) < o.rad + b.rad + 0.3).map(|e| e.1).collect();
        // (a coarse piece touches bricks, as in `has_support`)
        let n = crate::coarse::B;
        let mut bricks = std::collections::HashMap::new();
        let mut world = |p: V3| {
            let (x, y, z) = p.cell();
            if b.scale * 2 < n {
                return solid_at(w, os, x, y, z);
            }
            let k = [x.div_euclid(n), y.div_euclid(n), z.div_euclid(n)];
            *bricks.entry(k).or_insert_with(|| (0..n * n * n / 8).any(|i| solid_at(w, os, k[0] * n + i % (n / 2) * 2, k[1] * n + i / (n * n / 4) * 2, k[2] * n + i / (n / 2) % (n / 2) * 2)))
        };
        // (half a cell of a coarse piece is more than that)
        let gap = 0.1f32.max(b.vs() * 0.5 + 0.05);
        let held: Vec<V3> = b
            .samp
            .iter()
            .map(|s| b.q.rot(*s))
            .filter(|d| {
                // (an underside: nothing of the piece itself just below)
                let p = *d + b.pos - v3(0.0, gap, 0.0);
                !b.touches(p - v3(0.0, gap, 0.0), 0.04) && {
                    world(p) || near.iter().any(|o| o.touches(p, 0.08f32.max(o.vs().max(b.vs()) * 0.5)))
                }
            })
            .map(|d| v3(d.x, 0.0, d.z))
            .collect();
        held.iter().any(|a| a.len() < b.rad * 0.25) || held.iter().enumerate().any(|(i, a)| held[..i].iter().any(|c| a.dot(*c) < -0.5 * a.len() * c.len()))
    }

    /// Wake sleeping pieces within `r` of `p`. A small wake (a cell burning out, melting, a grain going: `r` up to
    /// `WAKE_TOUCH_M`) wakes only a piece with a cell within `r` of the point, not every piece whose bounding sphere
    /// reaches it: a burning house drops a cell every few milliseconds, and a collapsed roof piece metres across would
    /// otherwise never sleep.
    pub fn wake_near(&mut self, p: V3, r: f32) {
        for b in &mut self.bodies {
            if !b.sleep || b.pos.dist(p) >= b.rad + r {
                continue;
            }
            if r <= WAKE_TOUCH_M && !b.touches(p, r) {
                continue;
            }
            b.wake();
        }
    }

    /// Turn cells into a new body. Tiny pieces (< 20 voxels) just burst into particles.
    pub fn create_body(&mut self, cells: &[Cell], f: Frame, v: Option<V3>, w: Option<V3>) -> Option<u32> {
        let n = cells.len();
        if n == 0 {
            return None;
        }
        if n < CRUMB {
            let c = &cells[0];
            let fv = VS * f.scale as f32;
            let at = f.q.rot(v3((c.i as f32 + 0.5) * fv, (c.j as f32 + 0.5) * fv, (c.k as f32 + 0.5) * fv) - f.c) + f.pos;
            self.spill(at, 0.1, n as f32 * fv.powi(3), c.m, v.unwrap_or(V3::ZERO) * 0.5);
            for c in cells {
                if self.fx.rng.f() < 0.5 {
                    let fv = VS * f.scale as f32;
                    let p = f.q.rot(v3((c.i as f32 + 0.5) * fv, (c.j as f32 + 0.5) * fv, (c.k as f32 + 0.5) * fv) - f.c) + f.pos;
                    let col = color_of(c.m, c.s, c.cr, c.bu);
                    let (a, b) = (self.fx.rng.r(1.0), self.fx.rng.r(1.0));
                    self.fx.chunk(p, col, a, 0.3, b, 0.6);
                }
            }
            return None;
        }
        self.build_body(cells, f, v, w)
    }

    /// Turn cells into a new body whatever its size (spawned objects: a tomato is a handful of voxels).
    pub fn build_body(&mut self, cells: &[Cell], f: Frame, v: Option<V3>, w: Option<V3>) -> Option<u32> {
        let _tdbg = crate::bodies::Tdbg::new("build_body");
        let n = cells.len();
        if n == 0 {
            return None;
        }
        let (mut i0, mut j0, mut k0, mut i1, mut j1, mut k1) = (i32::MAX, i32::MAX, i32::MAX, i32::MIN, i32::MIN, i32::MIN);
        for c in cells {
            i0 = i0.min(c.i);
            j0 = j0.min(c.j);
            k0 = k0.min(c.k);
            i1 = i1.max(c.i);
            j1 = j1.max(c.j);
            k1 = k1.max(c.k);
        }
        let (bw, bh, bd) = (i1 - i0 + 1, j1 - j0 + 1, k1 - k0 + 1);
        let sz3 = (bw * bh * bd) as usize;
        let mut g = Grids { w: bw, h: bh, d: bd, gm: vec![0; sz3], gs: vec![0; sz3], gc: vec![0; sz3], gb: vec![0; sz3], heat: Default::default(), fire: HashMap::new() };
        g.heat.reserve(cells.iter().filter(|c| !c.heat.is_nan()).count());
        g.fire.reserve(cells.iter().filter(|c| c.fire > 0.0).count());
        for c in cells {
            let k = ((c.i - i0) + bw * ((c.k - k0) + bd * (c.j - j0))) as usize;
            g.gm[k] = c.m;
            g.gs[k] = c.s;
            g.gc[k] = c.cr;
            g.gb[k] = c.bu;
            if !c.heat.is_nan() {
                g.heat.insert(k, c.heat);
            }
            if c.fire > 0.0 {
                g.fire.insert(k, c.fire);
            }
        }
        self.push_grid_body(g, [i0, j0, k0], f, v, w)
    }

    /// A new body from ready grids whose cell (0,0,0) sits at cell `lo` of frame `f`'s grid (pieces of a body keep
    /// their place: same frame, offset grid). Mass, centre and samples come from `refresh_body`.
    pub(crate) fn push_grid_body(&mut self, g: Grids, lo: [i32; 3], f: Frame, v: Option<V3>, w: Option<V3>) -> Option<u32> {
        let wv = match w {
            Some(w) => w,
            None => {
                let r = &mut self.fx.rng;
                v3(r.r(0.4), r.r(0.4), r.r(0.4))
            }
        };
        let id = self.next_body;
        self.next_body += 1;
        let Grids { w: bw, h: bh, d: bd, gm, gs, gc, gb, heat, fire } = g;
        let b = Body {
            id,
            w: bw,
            h: bh,
            d: bd,
            gm,
            gs,
            gc,
            gb,
            // grid origin as the provisional centre: `refresh_body` moves both to the centre of mass
            c: V3::ZERO,
            pos: f.q.rot(v3(lo[0] as f32, lo[1] as f32, lo[2] as f32) * (VS * f.scale as f32) - f.c) + f.pos,
            q: f.q,
            v: v.unwrap_or(V3::ZERO),
            wv,
            sleep: false,
            rest: 0,
            age: 0.0,
            snd: -1.0,
            bump: -1.0,
            m: 0.0,
            rad: 0.0,
            rho: 1000.0,
            inv: [1.0; 3],
            samp: Vec::new(),
            bsamp: Vec::new(),
            heat,
            fire,
            zones: None,
            ash: Vec::new(),
            ash_t: 0.0,
            rev: 0,
            hits: 0,
            debris: false,
            still: 0.0,
            e: 0.2,
            blk: None,
            blk_rev: 0,
            cold: None,
            scale: f.scale,
        };
        self.bodies.push(b);
        let idx = self.bodies.len() - 1;
        self.refresh_body(idx);
        if self.bodies.len() > MAX_BODIES {
            // full pool: resting rubble goes back into the world first (mass kept), farthest first
            self.settle_rubble(true);
        }
        while self.bodies.len() > MAX_BODIES {
            self.gov.pools[crate::governor::pool::BODIES].dropped += 1;
            let held = self.held.as_ref().map(|h| h.body);
            let s = self.bodies.iter().filter(|o| o.sleep && Some(o.id) != held).min_by(|a, b| a.m.partial_cmp(&b.m).unwrap()).map(|b| b.id);
            match s {
                Some(s) => self.dissolve(s),
                None => break,
            }
        }
        self.body(id).map(|b| b.id)
    }

    /// Cut body `idx` by `part` (a part per grid cell, `NO_PART` for empty): each part but `keep` leaves as a new body
    /// (same frame, its own tight grid, cells copied grid to grid with their heat and fire), with velocity `v`, spin
    /// `w`; the kept part stays (the others' cells cleared). Returns the new bodies' ids. No list of cells is made: a
    /// fallen chimney is ~2M cells (copying them through `Cell`s was most of a 30 ms break).
    pub(crate) fn cut_parts(&mut self, idx: usize, part: &[u32], n: usize, keep: Option<u32>, v: V3, w: V3) -> Vec<u32> {
        self.bodies[idx].thaw();
        let _tdbg = crate::bodies::Tdbg::new("cut_parts");
        let (bw, bh, bd, f) = {
            let b = &self.bodies[idx];
            (b.w, b.h, b.d, Frame { pos: b.pos, q: b.q, c: b.c, scale: b.scale })
        };
        // each part's box: a slab of rows per task, then merged
        let rows = 8i32;
        let mut boxes: Vec<(Vec<[i32; 3]>, Vec<[i32; 3]>)> = (0..(bh + rows - 1) / rows).map(|_| (vec![[i32::MAX; 3]; n], vec![[i32::MIN; 3]; n])).collect();
        crate::pool::par_each(&mut boxes, |t, (lo, hi)| {
            for y in t as i32 * rows..((t as i32 + 1) * rows).min(bh) {
                for z in 0..bd {
                    let row = (bw * (z + bd * y)) as usize;
                    for x in 0..bw {
                        let p = part[row + x as usize];
                        if p == NO_PART || Some(p) == keep {
                            continue;
                        }
                        let (l, h) = (&mut lo[p as usize], &mut hi[p as usize]);
                        l[0] = l[0].min(x);
                        l[1] = l[1].min(y);
                        l[2] = l[2].min(z);
                        h[0] = h[0].max(x);
                        h[1] = h[1].max(y);
                        h[2] = h[2].max(z);
                    }
                }
            }
        });
        let mut lo = vec![[i32::MAX; 3]; n];
        let mut hi = vec![[i32::MIN; 3]; n];
        for (bl, bh_) in &boxes {
            for p in 0..n {
                for a in 0..3 {
                    lo[p][a] = lo[p][a].min(bl[p][a]);
                    hi[p][a] = hi[p][a].max(bh_[p][a]);
                }
            }
        }
        let mut grids: Vec<Option<Grids>> = (0..n)
            .map(|p| {
                if Some(p as u32) == keep || lo[p][0] == i32::MAX {
                    return None;
                }
                let (w, h, d) = (hi[p][0] - lo[p][0] + 1, hi[p][1] - lo[p][1] + 1, hi[p][2] - lo[p][2] + 1);
                let sz = (w * h * d) as usize;
                Some(Grids { w, h, d, gm: vec![0; sz], gs: vec![0; sz], gc: vec![0; sz], gb: vec![0; sz], heat: Default::default(), fire: HashMap::new() })
            })
            .collect();
        {
            // a part per task copies its own cells from inside its box; then the parent's moved cells clear
            let b = &self.bodies[idx];
            crate::pool::par_each(&mut grids, |p, g| {
                let Some(g) = g.as_mut() else { return };
                let l = lo[p];
                for y in l[1]..l[1] + g.h {
                    for z in l[2]..l[2] + g.d {
                        let row = (bw * (z + bd * y)) as usize;
                        let grow = (g.w * ((z - l[2]) + g.d * (y - l[1]))) as usize;
                        for x in l[0]..l[0] + g.w {
                            let k = row + x as usize;
                            if part[k] != p as u32 {
                                continue;
                            }
                            let j = grow + (x - l[0]) as usize;
                            g.gm[j] = b.gm[k];
                            g.gs[j] = b.gs[k];
                            g.gc[j] = b.gc[k];
                            g.gb[j] = b.gb[k];
                        }
                    }
                }
            });
        }
        {
            let b = &mut self.bodies[idx];
            let mut chunks: Vec<(&mut [u8], &[u32])> = b.gm.chunks_mut(1 << 16).zip(part.chunks(1 << 16)).collect();
            crate::pool::par_each(&mut chunks, |_, (gm, pt)| {
                for (m, &p) in gm.iter_mut().zip(pt.iter()) {
                    if p != NO_PART && Some(p) != keep {
                        *m = 0;
                    }
                }
            });
            // heat and fire move with their cells (the maps are small next to the grid)
            let local = |k: usize, l: [i32; 3], g: &Grids| {
                let (x, y, z) = ((k as i32) % bw, (k as i32) / (bw * bd), ((k as i32) / bw) % bd);
                ((x - l[0]) + g.w * ((z - l[2]) + g.d * (y - l[1]))) as usize
            };
            let moved: Vec<usize> = b.heat.keys().copied().filter(|&k| part[k] != NO_PART && Some(part[k]) != keep).collect();
            for k in moved {
                let v = b.heat.remove(&k).unwrap();
                let p = part[k] as usize;
                if let Some(g) = grids[p].as_mut() {
                    let j = local(k, lo[p], g);
                    g.heat.insert(j, v);
                }
            }
            let moved: Vec<usize> = b.fire.keys().copied().filter(|&k| part[k] != NO_PART && Some(part[k]) != keep).collect();
            for k in moved {
                let v = b.fire.remove(&k).unwrap();
                let p = part[k] as usize;
                if let Some(g) = grids[p].as_mut() {
                    let j = local(k, lo[p], g);
                    g.fire.insert(j, v);
                }
            }
            b.rev += 1;
        }
        let mut ids = Vec::new();
        for (p, g) in grids.iter_mut().enumerate() {
            if let Some(g) = g.take() {
                if let Some(id) = self.push_grid_body(g, lo[p], f, Some(v), Some(w)) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// Recompute mass, centre, inertia and contact samples after the voxels changed. Removes empty bodies.
    pub fn refresh_body(&mut self, idx: usize) {
        self.bodies[idx].thaw();
        let _tdbg = crate::bodies::Tdbg::new("refresh_body");
        if self.bodies[idx].uses_blocks() {
            self.refresh_blocks(idx);
            return;
        }
        let b = &mut self.bodies[idx];
        b.blk = None;
        let (w, h, d) = (b.w, b.h, b.d);
        let (mut n, mut sx, mut sy, mut sz) = (0usize, 0f64, 0f64, 0f64);
        for y in 0..h {
            for z in 0..d {
                for x in 0..w {
                    if b.gm[(x + w * (z + d * y)) as usize] != 0 {
                        n += 1;
                        sx += x as f64;
                        sy += y as f64;
                        sz += z as f64;
                    }
                }
            }
        }
        if n == 0 {
            let id = b.id;
            self.remove_body(id);
            return;
        }
        let nf = n as f64;
        let (mut es, mut rs) = (0.0, 0.0);
        for &m in &b.gm {
            if m != 0 {
                es += material(m).bounce;
                rs += material(m).density;
            }
        }
        b.e = es / n as f32;
        b.rho = rs / n as f32;
        let vs = b.vs();
        let cn = v3(((sx / nf) as f32 + 0.5) * vs, ((sy / nf) as f32 + 0.5) * vs, ((sz / nf) as f32 + 0.5) * vs);
        b.pos += b.q.rot(cn - b.c);
        b.c = cn;
        b.m = n as f32 * b.cell_w();
        let (mut ix, mut iy, mut iz, mut rad) = (0f32, 0f32, 0f32, 0f32);
        let mut smp = Vec::new();
        for y in 0..h {
            for z in 0..d {
                for x in 0..w {
                    if b.gm[(x + w * (z + d * y)) as usize] == 0 {
                        continue;
                    }
                    let (lx, ly, lz) = ((x as f32 + 0.5) * vs - cn.x, (y as f32 + 0.5) * vs - cn.y, (z as f32 + 0.5) * vs - cn.z);
                    ix += ly * ly + lz * lz;
                    iy += lx * lx + lz * lz;
                    iz += lx * lx + ly * ly;
                    rad = rad.max(lx * lx + ly * ly + lz * lz);
                    for (fx, fy, fz) in FACES {
                        if b.get(x + fx, y + fy, z + fz) == 0 {
                            smp.push(v3(lx + fx as f32 * 0.45 * vs, ly + fy as f32 * 0.45 * vs, lz + fz as f32 * 0.45 * vs));
                        }
                    }
                }
            }
        }
        // inertia in world cells: each grid cell weighs `cell_w`
        let cw = b.cell_w();
        let e = n as f32 * vs * vs / 6.0;
        b.inv = [1.0 / ((ix + e) * cw), 1.0 / ((iy + e) * cw), 1.0 / ((iz + e) * cw)];
        b.rad = rad.sqrt() + vs;
        let cnt = smp.len();
        let step = (cnt.div_ceil(if b.scale > 1 { COARSE_SAMPLES } else { 380 })).max(1);
        b.samp = smp.into_iter().step_by(step).collect();
        b.bsamp = spread_pick(&b.samp, PIECE_SAMPLES);
        b.rev += 1;
    }

    /// `refresh_body` for a big piece: one pass over its cells for count, centre, inertia and materials, then contact
    /// samples from its 25 cm blocks (`blocks.rs`); the per-cell face walk was 4-13 ms a call on a fallen chimney.
    fn refresh_blocks(&mut self, idx: usize) {
        let b = &mut self.bodies[idx];
        let sm = crate::blocks::summarise(&b.gm, b.w, b.h, b.d);
        if sm.n == 0 {
            let id = b.id;
            self.remove_body(id);
            return;
        }
        let (mut es, mut rs) = (0.0f64, 0.0f64);
        for (m, &c) in sm.mats.iter().enumerate() {
            if c > 0 {
                es += material(m as u8).bounce as f64 * c as f64;
                rs += material(m as u8).density as f64 * c as f64;
            }
        }
        let n = sm.n;
        b.e = (es / n as f64) as f32;
        b.rho = (rs / n as f64) as f32;
        let cn = sm.centre();
        b.pos += b.q.rot(cn - b.c);
        b.c = cn;
        b.m = n as f32;
        let mo = sm.moments();
        let e = n as f32 * VS * VS / 6.0;
        b.inv = [1.0 / (mo[1] + mo[2] + e), 1.0 / (mo[0] + mo[2] + e), 1.0 / (mo[0] + mo[1] + e)];
        b.rad = sm.radius(cn) + 0.5 * VS;
        let smp = crate::blocks::samples(&sm.blocks, cn);
        let step = (smp.len().div_ceil(if b.scale > 1 { COARSE_SAMPLES } else { 380 })).max(1);
        b.samp = smp.into_iter().step_by(step).collect();
        b.bsamp = spread_pick(&b.samp, PIECE_SAMPLES);
        b.blk = Some(Box::new(sm.blocks));
        b.rev += 1;
        b.blk_rev = b.rev;
    }

    pub fn remove_body(&mut self, id: u32) {
        if let Some(i) = self.body_index(id) {
            self.bodies.remove(i);
        }
        if self.held.as_ref().is_some_and(|h| h.body == id) {
            self.release();
        }
    }

    fn dissolve(&mut self, id: u32) {
        if let Some(b) = self.body(id) {
            let pts: Vec<V3> = b.samp.iter().take(30).map(|s| b.q.rot(*s) + b.pos).collect();
            for p in pts {
                self.fx.dust(p, [0.6, 0.6, 0.6], 1, 0.05, 0.0);
            }
        }
        self.remove_body(id);
    }

    /// Split a carved body into its connected pieces (metal also connects across edges).
    pub fn split_body(&mut self, id: u32) {
        let _tdbg = crate::bodies::Tdbg::new("split");
        let Some(idx) = self.body_index(id) else {
            return;
        };
        self.bodies[idx].thaw();
        // a zoned fire goes back to cells first, so every part keeps burning where it did
        crate::burnzone::unzone(&mut self.bodies[idx]);
        let comps = if self.bodies[idx].uses_blocks() {
            let b = &self.bodies[idx];
            let n18: Vec<_> = nb18().collect();
            let metal = |m: u8| material(m).class & class::METAL != 0;
            if b.blk.as_deref().is_some_and(|bl| crate::blocks::still_one(&b.gm, b.w, b.h, b.d, bl, &metal, &n18)) {
                // still one piece: a carve only changes its mass and shape
                self.refresh_body(idx);
                return;
            }
            let _t = crate::bodies::Tdbg::new("split_flood");
            crate::blocks::components(&b.gm, b.w, b.h, b.d, &metal, &n18)
        } else {
            let b = &self.bodies[idx];
            let mut seen = vec![false; b.gm.len()];
            let mut comps: Vec<Vec<usize>> = Vec::new();
            let n18: Vec<_> = nb18().collect();
            for s in 0..b.gm.len() {
                if b.gm[s] == 0 || seen[s] {
                    continue;
                }
                let mut c = vec![s];
                let mut st = vec![s];
                seen[s] = true;
                while let Some(k) = st.pop() {
                    let (x, y, z) = b.cell_of(k);
                    let met = material(b.gm[k]).class & class::METAL != 0;
                    let nbs: &[(i32, i32, i32)] = if met { &n18 } else { &NB6 };
                    for &(dx, dy, dz) in nbs {
                        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                        if nx < 0 || ny < 0 || nz < 0 || nx >= b.w || ny >= b.h || nz >= b.d {
                            continue;
                        }
                        let j = b.idx(nx, ny, nz);
                        let face = dx.abs() + dy.abs() + dz.abs() == 1;
                        if b.gm[j] != 0 && !seen[j] && (face || material(b.gm[j]).class & class::METAL != 0) {
                            seen[j] = true;
                            st.push(j);
                            c.push(j);
                        }
                    }
                }
                comps.push(c);
            }
            comps
        };
        let left = comps.iter().map(|c| c.len()).max().unwrap_or(0);
        if comps.len() > 1 && self.bodies[idx].uses_blocks() {
            // a big piece: the biggest part stays, crumbs burst into chips (`create_body`), the other parts leave
            // grid to grid (`cut_parts`)
            let mut comps = comps;
            comps.sort_by_key(|c| std::cmp::Reverse(c.len()));
            let (bv, bw, bpos, debris) = {
                let b = &self.bodies[idx];
                (b.v, b.wv, b.pos, b.debris)
            };
            let f = {
                let b = &self.bodies[idx];
                Frame { pos: b.pos, q: b.q, c: b.c, scale: b.scale }
            };
            let crumbs: Vec<Cell> = {
                let b = &mut self.bodies[idx];
                let mut out = Vec::new();
                for c in comps.iter().skip(1).filter(|c| c.len() < CRUMB) {
                    for &k in c {
                        let (i, j, kk) = b.cell_of(k);
                        out.push(Cell { i, j, k: kk, m: b.gm[k], s: b.gs[k], cr: b.gc[k], bu: b.gb[k], heat: f32::NAN, fire: 0.0 });
                        b.gm[k] = 0;
                        b.heat.remove(&k);
                        b.fire.remove(&k);
                    }
                }
                out
            };
            let big: Vec<Vec<usize>> = comps.into_iter().enumerate().filter(|(i, c)| *i == 0 || c.len() >= CRUMB).map(|(_, c)| c).collect();
            let part = crate::blocks::parts_of(&big, self.bodies[idx].gm.len());
            let ids = self.cut_parts(idx, &part, big.len(), Some(0), bv, bw);
            for nid in ids {
                if let Some(nb) = self.body_mut(nid) {
                    let r = nb.pos - bpos;
                    nb.v += bw.cross(r);
                    nb.debris = debris;
                }
            }
            for c in crumbs.chunks(CRUMB - 1) {
                self.create_body(c, f, Some(bv), Some(bw));
            }
        } else if comps.len() > 1 {
            let mut comps = comps;
            comps.sort_by_key(|c| std::cmp::Reverse(c.len()));
            let (f, bv, bw, bpos, debris) = {
                let b = &self.bodies[idx];
                (Frame { pos: b.pos, q: b.q, c: b.c, scale: b.scale }, b.v, b.wv, b.pos, b.debris)
            };
            for c in comps.iter().skip(1) {
                // making a body may drop others (the body cap): find this one again each time
                let Some(idx) = self.body_index(id) else {
                    break;
                };
                let cells: Vec<Cell> = {
                    let b = &mut self.bodies[idx];
                    let cells = c
                        .iter()
                        .map(|&k| {
                            let (i, j, kk) = b.cell_of(k);
                            let heat = if b.heat.is_empty() { f32::NAN } else { b.heat.remove(&k).unwrap_or(f32::NAN) };
                            let fire = if b.fire.is_empty() { 0.0 } else { b.fire.remove(&k).unwrap_or(0.0) };
                            Cell { i, j, k: kk, m: b.gm[k], s: b.gs[k], cr: b.gc[k], bu: b.gb[k], heat, fire }
                        })
                        .collect();
                    for &k in c {
                        b.gm[k] = 0;
                    }
                    cells
                };
                if let Some(nid) = self.create_body(&cells, f, Some(bv), Some(bw)) {
                    if let Some(nb) = self.body_mut(nid) {
                        let r = nb.pos - bpos;
                        nb.v += bw.cross(r);
                        nb.debris = debris;
                    }
                }
            }
        }
        if let Some(idx) = self.body_index(id) {
            // rubble burnt or carved down to a crumb goes the way a crumb knocked off does (`create_body`): a few
            // chips, not a rigid body spinning in the pile (a burning house left hundreds of them)
            if self.bodies[idx].debris && left < CRUMB {
                self.crumble_body(id);
                return;
            }
            self.refresh_body(idx);
        }
    }

    /// A piece bursts into chips (effects) and is gone: a crumb of rubble, or a small piece over the awake cap.
    pub(crate) fn crumble_body(&mut self, id: u32) {
        let Some(idx) = self.body_index(id) else {
            return;
        };
        self.bodies[idx].thaw();
        let b = &self.bodies[idx];
        let (at, vol, bm, bv) = (b.pos, b.volume(), b.main_mat(), b.v);
        let debris = b.debris;
        let chips: Vec<(V3, [f32; 3])> = (0..b.gm.len())
            .filter(|&k| b.gm[k] != 0)
            .map(|k| {
                let (x, y, z) = b.cell_of(k);
                (b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * b.vs()), b.color(k))
            })
            .collect();
        let keep = (24.0 / chips.len().max(1) as f32).min(0.5);
        for (p, col) in chips {
            if self.fx.erng.f() < keep {
                let (a, c) = (self.fx.erng.r(1.0), self.fx.erng.r(1.0));
                self.fx.chunk(p, col, a, 0.3, c, 0.6);
            }
        }
        self.remove_body(id);
        if debris {
            self.spill(at, 0.2, vol, bm, bv * 0.5);
        }
    }

    /// Hard cap on awake pieces (the governor's piece budget, S2a): over it, the least-watched pieces stop costing.
    /// Ranked by attention (hidden before in view) then distance (farthest first); each over the cap: hidden rubble
    /// drops and settles, small rubble (under `CAP_CRUMBLE` cells) crumbles to chips, a slow piece (under
    /// `CAP_REST_V` m/s) comes to rest. Up to `CAP_PER_TICK` a tick.
    pub(crate) fn cap_awake_pieces(&mut self) {
        let _t = Tdbg::new("ub_cap");
        use crate::attention::Att;
        let cap = (self.gov.work_budget[0].max(16.0)) as usize;
        let awake = self.bodies.iter().filter(|b| !b.sleep).count();
        if awake <= cap {
            return;
        }
        let eye = self.eye();
        let held = self.held.as_ref().map(|h| h.body);
        let mut cand: Vec<(u8, f32, u32)> = self
            .bodies
            .iter()
            .filter(|b| !b.sleep && Some(b.id) != held)
            .map(|b| (if eye.class(b.pos) == Att::View || eye.class(b.pos) == Att::Far && eye.in_front(b.pos) { 1 } else { 0 }, eye.d2(b.pos), b.id))
            .collect();
        cand.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));
        let mut over = awake - cap;
        let mut done = 0;
        for (vis, _, id) in cand {
            if over == 0 || done >= CAP_PER_TICK {
                break;
            }
            let Some(b) = self.body(id) else { continue };
            let (debris, m, v) = (b.debris, b.m, b.v.len());
            if vis == 0 && debris {
                self.drop_and_settle(id);
            } else if debris && m < CAP_CRUMBLE {
                self.crumble_body(id);
            } else if v < CAP_REST_V {
                // only where something holds it up: a piece just broken off is slow too, and was frozen in mid-air
                let bi = self.bodies.iter().position(|b| b.id == id).unwrap();
                if self.has_support(bi) {
                    let b = &mut self.bodies[bi];
                    b.sleep = true;
                    b.v = V3::ZERO;
                    b.wv = V3::ZERO;
                } else {
                    self.drop_and_settle(id);
                }
            } else {
                continue;
            }
            self.gov.pools[crate::governor::pool::BODIES].dropped += 1;
            over -= 1;
            done += 1;
        }
    }

    fn impact_fx(&mut self, bi: usize, p: V3, speed: f32) {
        let now = self.now;
        if speed < 2.2 || now - self.bodies[bi].snd < 0.12 || self.snd_budget <= 0.0 {
            return;
        }
        self.bodies[bi].snd = now;
        self.snd_budget -= 1.0;
        let b = &self.bodies[bi];
        let len = b.grid_len();
        let st = self.fx.rng.below(len);
        let vol = (speed / 9.0).min(1.0) * (0.35 + b.m / 2400.0).min(1.0);
        let mut m = 0;
        for t in 0..len {
            m = b.cell_at((st + t) % len).0;
            if m != 0 {
                break;
            }
        }
        let mass = b.m;
        self.fx.at(p, |fx| {
            fx.mat_sound(m, vol);
            if mass > 300.0 {
                fx.noise(0.3, Filter::Low, 200.0, vol * 0.5);
            }
        });
        self.fx.feedback(crate::feedback::Act::Land, m.max(1), p, V3::Y, (0.25 + speed * mass / 6000.0).min(4.0));
        if mass > 300.0 && speed > 3.5 {
            // chips and a skirt of dust, by how much came down how hard
            let r = (mass * VS * VS * VS).cbrt().min(12.0);
            let k = ((speed / 12.0).min(1.5) * (6.0 + r * 9.0)) as usize;
            self.throw(p, r * 0.7, speed * 0.55, m, k, k / 3 + 1);
        }
        if speed > 5.0 && mass > 500.0 {
            self.trauma = (self.trauma + 0.12 * (mass / 3000.0).min(1.0) * (1.0 - p.dist(self.cam_pos) / 8.0).max(0.0)).min(1.0);
        }
    }

    fn world_contacts(&mut self, bi: usize) -> i32 {
        let mut best = 0.0;
        let mut best_n = V3::ZERO;
        let mut hits = 0;
        let mut impacts = Vec::new();
        let mut strikes: Vec<(V3, V3, f32)> = Vec::new();
        {
            let (w, os) = (&self.world, self.outskirts.as_deref());
            // a coarse body asks the brick occupancy first: its samples sweep hundreds of metres of air a second, and
            // making each page they pass through cost 11 ms a tick after a tower breaker
            let coarse = std::cell::RefCell::new(&mut self.coarse);
            let t = os.filter(|_| self.bodies[bi].scale > 1).map(|o| o.store.terrain.clone());
            // a body whose cells are a brick or more (0.8 m) collides with bricks alone: the cells inside a 4 km
            // tower's stump it slides down are pages of a 87k-shape generator (30 ms a tick)
            let sc = self.bodies[bi].scale;
            // in clear air, nothing to touch: a few block lookups instead of every sample
            if let Some(t) = &t {
                let (p, r) = (self.bodies[bi].pos, self.bodies[bi].rad);
                let _tn = Tdbg::new("wc_near");
                if !coarse.borrow_mut().maybe_near(w, t, p, r) {
                    return 0;
                }
            }
            let bricks = sc * 2 >= crate::coarse::B;
            let sol = |x: i32, y: i32, z: i32| {
                if let Some(t) = &t {
                    if !coarse.borrow_mut().maybe_solid_at(w, t, x, y, z, sc) {
                        return false;
                    }
                    if bricks {
                        return true;
                    }
                }
                solid_at(w, os, x, y, z)
            };
            let _ts = Tdbg::new(if sc > 1 { "wc_coarse" } else { "wc_fine" });
            let b = &mut self.bodies[bi];
            for k in 0..b.samp.len() {
                let p = b.q.rot(b.samp[k]) + b.pos;
                let (cx, cy, cz) = p.cell();
                if !sol(cx, cy, cz) {
                    continue;
                }
                hits += 1;
                let (dep, n) = exit_normal(&sol, cx, cy, cz, p.x / VS - cx as f32, p.y / VS - cy as f32, p.z / VS - cz as f32);
                let r = p - b.pos;
                if dep > best {
                    best = dep;
                    best_n = n;
                }
                let vp = b.wv.cross(r) + b.v;
                let vn = vp.dot(n);
                if vn >= 0.0 {
                    continue;
                }
                if vn < -2.2 {
                    impacts.push((p, -vn));
                }
                if vn < -IMPACT_V {
                    strikes.push((p, n, -vn));
                }
                let a = b.iw(r.cross(n));
                let kn = 1.0 / b.m + a.cross(r).dot(n);
                // bounce by the material's restitution once the hit is fast enough to rebound
                let jn = -(1.0 + if vn < -(if b.e > 0.3 { 0.4 } else { 1.5 }) { b.e } else { 0.0 }) * vn / kn;
                b.impulse(n, jn, r);
                let mut t = b.wv.cross(r) + b.v;
                t = t - n * t.dot(n);
                let vt = t.len();
                if vt > 1e-4 {
                    let t = t / vt;
                    let a = b.iw(r.cross(t));
                    let kt = 1.0 / b.m + a.cross(r).dot(t);
                    b.impulse(t, (-vt / kt).max(-0.6 * jn), r);
                }
            }
            if best > 0.0 {
                b.pos += best_n * (best * 0.6);
            }
        }
        {
            let _tf = Tdbg::new("wc_fx");
            for (p, s) in impacts {
                self.impact_fx(bi, p, s);
            }
        }
        // a strike can shatter or split bodies: find this one again by id each time
        let id = self.bodies[bi].id;
        for (p, n, s) in strikes {
            let Some(bi) = self.body_index(id) else { break };
            self.impact_damage(bi, p, n, s, None);
        }
        hits
    }

    fn body_contacts(&mut self, ai: usize, bi: usize) -> i32 {
        let mut best = 0.0;
        let mut best_n = V3::ZERO;
        let mut hits = 0;
        let mut impacts = Vec::new();
        let mut strikes: Vec<(V3, V3, f32)> = Vec::new();
        {
            let (a, b) = if ai < bi {
                let (l, r) = self.bodies.split_at_mut(bi);
                (&mut l[ai], &mut r[0])
            } else {
                let (l, r) = self.bodies.split_at_mut(ai);
                (&mut r[0], &mut l[bi])
            };
            let reach = (b.rad + VS) * (b.rad + VS);
            let bvs = b.vs();
            for k in 0..a.bsamp.len() {
                let p = a.q.rot(a.bsamp[k]) + a.pos;
                if p.dist_sq(b.pos) > reach {
                    continue;
                }
                let l = b.to_grid(p);
                let (cx, cy, cz) = ((l.x / bvs).floor() as i32, (l.y / bvs).floor() as i32, (l.z / bvs).floor() as i32);
                if b.get(cx, cy, cz) == 0 {
                    continue;
                }
                hits += 1;
                let (dep, nl) = {
                    let bb = &*b;
                    let sol = |x: i32, y: i32, z: i32| bb.get(x, y, z) != 0;
                    let (d, n) = exit_normal(&sol, cx, cy, cz, l.x / bvs - cx as f32, l.y / bvs - cy as f32, l.z / bvs - cz as f32);
                    (d * bb.scale as f32, n)
                };
                let nw = b.q.rot(nl);
                let r = p - a.pos;
                let rb = p - b.pos;
                let rel = (a.wv.cross(r) + a.v) - (b.wv.cross(rb) + b.v);
                let vn = rel.dot(nw);
                let stat = b.sleep && vn > -1.8;
                if b.sleep && !stat {
                    b.wake();
                }
                if dep > best {
                    best = dep;
                    best_n = nw;
                }
                if vn >= 0.0 {
                    continue;
                }
                if vn < -2.2 {
                    impacts.push((p, -vn));
                }
                if vn < -IMPACT_V {
                    strikes.push((p, nw, -vn));
                }
                let aa = a.iw(r.cross(nw));
                let mut kn = 1.0 / a.m + aa.cross(r).dot(nw);
                if !stat {
                    let ab = b.iw(rb.cross(nw));
                    kn += 1.0 / b.m + ab.cross(rb).dot(nw);
                }
                let jn = -(if vn < -1.5 { 1.15 } else { 1.0 }) * vn / kn;
                a.impulse(nw, jn, r);
                if !stat {
                    b.impulse(-nw, jn, rb);
                }
                let t = rel - nw * vn;
                let vt = t.len();
                if vt > 1e-4 {
                    let t = t * (-1.0 / vt);
                    let jt = (vt / kn).min(0.6 * jn);
                    a.impulse(t, jt, r);
                    if !stat {
                        b.impulse(-t, jt, rb);
                    }
                }
            }
            if best > 0.0 {
                let fa = if b.sleep { 0.5 } else { 0.5 * b.m / (a.m + b.m) };
                a.pos += best_n * (best * fa);
                if !b.sleep {
                    b.pos -= best_n * (best * (0.5 - fa));
                }
            }
        }
        for (p, s) in impacts {
            self.impact_fx(ai, p, s);
        }
        // a strike can shatter or split bodies: find both again by id each time
        let (ida, idb) = (self.bodies[ai].id, self.bodies[bi].id);
        for (p, n, s) in strikes {
            let Some(ai) = self.body_index(ida) else {
                break;
            };
            let other = self.body_index(idb);
            self.impact_damage(ai, p, n, s, other);
        }
        hits
    }

    /// A body hit something at `speed` (m/s, along the contact normal `n`, which points out of what was hit): the
    /// hit's energy against each side's material `impact_j` decides what gives, and the material decides how
    /// (glass shatters, sheet metal dents, anything else breaks off in pieces).
    pub(crate) fn impact_damage(&mut self, bi: usize, p: V3, n: V3, speed: f32, other: Option<usize>) {
        self.bodies[bi].thaw();
        let _tdbg = crate::bodies::Tdbg::new("impact_damage");
        let now = self.now;
        if now - self.bodies[bi].bump < IMPACT_GAP {
            return;
        }
        let ka = self.bodies[bi].m * KG_PER_M;
        let kg = match other {
            Some(o) if !self.bodies[o].sleep => {
                let kb = self.bodies[o].m * KG_PER_M;
                ka * kb / (ka + kb)
            }
            _ => ka,
        };
        let e = 0.5 * kg * speed * speed;
        let own_id = self.bodies[bi].id;
        // a big piece landing hard breaks into a few big ones (then each may crack where it hits, below)
        if other.is_none() {
            self.smash_built(bi, p, e);
        }
        let Some(bi) = self.body_index(own_id) else { return };
        if self.impact_fracture(bi, e, p, n) {
            return;
        }
        let d = -n;
        // the weakest thing either side could give
        let id = self.bodies[bi].id;
        let mut any = false;
        if let Some(h) = self.raycast(p - d * 0.08, d, 0.2, Some(id)) {
            let hp = p - d * 0.08 + d * h.t;
            any |= self.impact_on(&h, hp, d, e);
        }
        let own = self.body_index(id).and_then(|bi| {
            let b = &self.bodies[bi];
            let (l, bvs) = (b.to_grid(p - d * 0.03), b.vs());
            let (cx, cy, cz) = ((l.x / bvs).floor() as i32, (l.y / bvs).floor() as i32, (l.z / bvs).floor() as i32);
            if b.get(cx, cy, cz) != 0 {
                Some(crate::raycast::Hit { body: Some(id), x: cx, y: cy, z: cz, t: 0.0, n, ln: [0; 3] })
            } else {
                None
            }
        });
        // (the first hit may have shattered or split bodies: indices move, ids do not)
        if let Some(h) = own {
            if self.body_index(id).is_some() {
                any |= self.impact_on(&h, p, -d, e);
            }
        }
        if any {
            if let Some(bi) = self.body_index(id) {
                self.bodies[bi].bump = now;
            }
        }
    }

    /// A heavy piece coming down on something built breaks a hole into it as wide as the energy pays for (`SMASH_J` a
    /// cubic metre of building, which is mostly air), up to a share of the piece's own size: the floors it went
    /// through are gone and what stood on them follows by the support rule. One every `SMASH_GAP`; the ground is not its job.
    fn smash_built(&mut self, bi: usize, p: V3, e: f32) {
        let b = &self.bodies[bi];
        if b.scale < 2 || self.tick < self.smash_at + SMASH_GAP {
            return;
        }
        let Some(os) = self.outskirts.as_ref() else { return };
        let g = p + os.origin_m();
        let long = b.w.max(b.h).max(b.d) as f32 * b.vs();
        let r = (e / SMASH_J * 0.24).cbrt().min(long * SMASH_SHARE).min(SMASH_MAX);
        if r < SMASH_MIN || g.y - os.store.terrain.height(g.x, g.z) < r * 0.5 {
            return;
        }
        self.smash_at = self.tick;
        let id = b.id;
        if self.void_sphere(g, r) > 0 {
            self.throw(p, r, 9.0, crate::material::id::CONCRETE, 60, 18);
            self.fx.at_reach(p, 6.0, |fx| fx.crumble(1.0));
            self.events.log(self.now, "Bodies", "impact", p, || format!("piece {id} smashed {r:.1} m into what it landed on"));
        }
    }

    /// A brittle piece breaks across when an impact brings more energy than cracking it through takes: about its
    /// material's `impact_j` per cell of a cross-section (cells^(2/3)) times `CRACK_K`. Pieces by how many times
    /// over (at most the distance cap, `fracture_max`), so a far tower falling as one block lands as a few big
    /// blocks and a pebble never breaks; each piece may break again where it lands, on its own energy.
    fn impact_fracture(&mut self, bi: usize, e: f32, p: V3, out: V3) -> bool {
        let _tdbg = crate::bodies::Tdbg::new("impact_fracture");
        /// Cracking energy per cross-section cell, in `impact_j`, and the smallest piece that breaks across (cells).
        const CRACK_K: f32 = 0.25;
        const MIN_CELLS: f32 = 1500.0;
        let b = &self.bodies[bi];
        let n = b.m;
        if n < MIN_CELLS || e < 45.0 * CRACK_K * n.powf(2.0 / 3.0) {
            return false;
        }
        // the piece's own material: the commonest brittle one
        let mut count = [0u32; 256];
        for &m in &b.gm {
            count[m as usize] += 1;
        }
        count[0] = 0;
        for (m, c) in count.iter_mut().enumerate() {
            if *c > 0 && material(m as u8).frag == 0 {
                *c = 0;
            }
        }
        let (m, c) = count.iter().enumerate().max_by_key(|x| *x.1).map(|(m, c)| (m as u8, *c)).unwrap();
        // (grid cells weigh `cell_w` world cells each in a coarse piece: a stretch of building, which breaks as its
        // structure does however much glass and steel hangs on it)
        if c == 0 || (c as f32) * b.cell_w() < n * if b.scale > 1 { 0.05 } else { 0.5 } {
            return false;
        }
        let over = e / (material(m).impact_j.max(1.0) * CRACK_K * n.powf(2.0 / 3.0));
        if over < 1.0 {
            return false;
        }
        if self.now - self.piece_burst.0 > PIECE_BURST_S {
            self.piece_burst = (self.now, 0);
        }
        let mut room = PIECES_PER_EVENT.saturating_sub(self.piece_burst.1) as usize;
        if b.scale > 1 {
            // coarse pieces (hundreds of metres of tower) break while few: each costs what a whole house of pieces
            // would in contacts (129 of them after a tower breaker: 21 ms a tick)
            // (those at rest cost next to nothing: only moving ones count)
            let coarse = self.bodies.iter().filter(|o| o.scale > 1 && !o.sleep).count();
            room = room.min((COARSE_PIECES + 1).saturating_sub(coarse));
        }
        let long = b.w.max(b.h).max(b.d) as f32 * b.vs();
        let k = (over.sqrt().round() as usize + 1).min(fracture_max(b.pos.dist(self.pl.p), long)).min(room).min(8);
        if k < 2 {
            // no more pieces allowed: one that lands far past its strength crumples from the end that struck, a layer a
            // hit, and what is left of it comes down on that (it used to turn to dust whole: big pieces broke into
            // nothing on the roofs they fell on, play-test 2026-12-22)
            if b.scale > 1 && over > CRUSH_OVER {
                let id = b.id;
                let v = b.v.len().min(60.0);
                let deep = (long * CRUMPLE * (over / CRUSH_OVER).sqrt()).min(long * CRUMPLE_MAX).max(b.vs());
                self.throw(p + out * (deep * 0.5), (long * 0.35).min(12.0), 6.0 + v * 0.5, m, 70, 26);
                self.fx.at_reach(p, 6.0, |fx| fx.crumble(1.0));
                let mt = material(m).name;
                self.events.log(self.now, "Bodies", "impact", p, || format!("{mt} piece {long:.0} m long crumpled {deep:.0} m ({over:.0} times what cracking it takes)"));
                let now = self.now;
                let b = &mut self.bodies[bi];
                b.thaw();
                b.bump = now;
                let vs = b.vs();
                let mut left = 0usize;
                let (mut lost, mut mid) = (0usize, V3::ZERO);
                for k in 0..b.gm.len() {
                    if b.gm[k] == 0 {
                        continue;
                    }
                    let (x, y, z) = b.cell_of(k);
                    let c = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * vs);
                    if (c - p).dot(out) < deep {
                        b.gm[k] = 0;
                        lost += 1;
                        mid += c;
                    } else {
                        left += 1;
                    }
                }
                // what crumpled comes down as rubble (and a stump of a few blocks with it)
                let cell = b.cell_w() * VS.powi(3) * crate::rubble::SHARE;
                let n = lost + if left < 4 { left } else { 0 };
                let (at, bv) = (if lost > 0 { mid / lost as f32 } else { p }, b.v * 0.3);
                if left < 4 {
                    self.remove_body(id);
                } else {
                    b.v = b.v * 0.6;
                    self.split_body(id);
                }
                self.spill(at, (long * 0.2).min(6.0), n as f32 * cell, m, bv);
                return true;
            }
            return false;
        }
        let id = b.id;
        crate::burnzone::unzone(&mut self.bodies[bi]);
        let b = &mut self.bodies[bi];
        let (f, v, w, debris) = (Frame { pos: b.pos, q: b.q, c: b.c, scale: b.scale }, b.v, b.wv, b.debris);
        let at = f.pos;
        let now = self.now;
        let spread = |nb: &mut Body| {
            let r = nb.pos - at;
            // the pieces spread a little from the break (the energy that cracked it)
            nb.v = nb.v * 0.6 + w.cross(r) + r.norm() * (0.6 + 0.2 * over.sqrt().min(5.0));
            nb.debris = debris;
            nb.bump = now;
        };
        if b.uses_blocks() || b.scale > 1 {
            // a big piece (or a coarse one, `coarse.rs`) breaks on its grid (no list of its cells)
            let Some(ids) = self.fracture_body(bi, k) else { return false };
            self.piece_burst.1 += ids.len() as u32;
            let np = ids.len();
            for nid in ids {
                self.gov.pieces_made += 1;
                if let Some(nb) = self.body_mut(nid) {
                    spread(nb);
                }
            }
            let (mt, o) = (material(m).name, over);
            self.fx.at(at, |fx| fx.crumble(1.0));
            self.events.log(self.now, "Bodies", "impact", at, || format!("{mt} piece of {n:.0} cells broke into {np} ({e:.0} J, {o:.1} times what cracking it takes)"));
            return true;
        }
        let mut cells = Vec::with_capacity(n as usize);
        for s in 0..b.gm.len() {
            if b.gm[s] == 0 {
                continue;
            }
            let (i, j, kk) = b.cell_of(s);
            let heat = if b.heat.is_empty() { f32::NAN } else { b.heat.remove(&s).unwrap_or(f32::NAN) };
            let fire = if b.fire.is_empty() { 0.0 } else { b.fire.remove(&s).unwrap_or(0.0) };
            cells.push(Cell { i, j, k: kk, m: b.gm[s], s: b.gs[s], cr: b.gc[s], bu: b.gb[s], heat, fire });
        }
        let pieces = fracture(cells, k, &mut self.fx.rng);
        if pieces.len() < 2 {
            return false;
        }
        self.remove_body(id);
        self.piece_burst.1 += pieces.len() as u32;
        let np = pieces.len();
        for piece in pieces {
            if let Some(nid) = self.create_body(&piece, f, Some(v), Some(w)) {
                self.gov.pieces_made += 1;
                if let Some(nb) = self.body_mut(nid) {
                    spread(nb);
                }
            }
        }
        let (mt, o) = (material(m).name, over);
        self.fx.at(at, |fx| fx.crumble(1.0));
        self.events.log(self.now, "Bodies", "impact", at, || format!("{mt} piece of {n:.0} cells broke into {np} ({e:.0} J, {o:.1} times what cracking it takes)"));
        true
    }

    /// Break big body `bi` into at most `kmax` chunks by its materials' `frag` (the rule of `fracture`), on its grid
    /// (`blocks::fracture_grid`, `cut_parts`): the body is replaced by the chunks, which keep its motion. `None` (and
    /// the body untouched) if it does not break.
    pub(crate) fn fracture_body(&mut self, bi: usize, kmax: usize) -> Option<Vec<u32>> {
        self.bodies[bi].thaw();
        let b = &self.bodies[bi];
        let mut seen = [false; 256];
        for &m in &b.gm {
            seen[m as usize] = true;
        }
        let fr = (1..256).filter(|&m| seen[m]).map(|m| material(m as u8).frag).max().unwrap_or(0) as f32;
        let n = b.m;
        if kmax < 2 || fr < 1.0 || n < fr * fr * fr * 1.5 {
            return None;
        }
        // a wall is thin: size chunks by area there, not volume
        let thin = b.w.min(b.h).min(b.d) as f32;
        let per = fr * fr * fr.min(thin.max(1.0));
        let k = ((n / per).round() as usize).clamp(2, kmax);
        let len = b.gm.len();
        let mut seeds = Vec::with_capacity(k);
        for _ in 0..k {
            let mut s = (self.fx.rng.f() * len as f32) as usize % len;
            let mut tries = 0;
            while b.gm[s] == 0 && tries < len {
                s = (s + 7919) % len;
                tries += 1;
            }
            let (x, y, z) = b.cell_of(s);
            let r = &mut self.fx.rng;
            seeds.push([x as f32 + r.r(0.5), y as f32 + r.r(0.5), z as f32 + r.r(0.5)]);
        }
        let t = crate::bodies::Tdbg::new("fracture_grid");
        let (part, np) = crate::blocks::fracture_grid(&b.gm, b.w, b.h, b.d, &seeds, fr);
        drop(t);
        if np < 2 {
            return None;
        }
        let (id, v, w) = (b.id, b.v, b.wv);
        crate::burnzone::unzone(&mut self.bodies[bi]);
        let ids = self.cut_parts(bi, &part, np, None, v, w);
        self.remove_body(id);
        Some(ids)
    }

    fn impact_on(&mut self, h: &crate::raycast::Hit, hp: V3, d: V3, e: f32) -> bool {
        let m = self.cell_mat(h);
        let mt = material(m);
        if m == 0 || mt.impact_j <= 0.0 || e < mt.impact_j {
            return false;
        }
        let k = e / mt.impact_j;
        if mt.glass {
            match h.body {
                None => {
                    if let Some(k) = h.win_cell() {
                        self.shatter(&[k]);
                    }
                }
                Some(bid) => {
                    self.carve_body(bid, hp, (0.08 * k.sqrt()).clamp(0.08, 0.3), 0, 9, &crate::damage::CarveOpts { shell: 0.05, chunks: 4.0, ..Default::default() });
                    self.fx.at(hp, |fx| fx.mat_sound(m, 0.9));
                }
            }
            self.events.log(self.now, "Bodies", "impact", hp, || format!("{} shattered ({e:.0} J)", mt.name));
        } else if mt.sheet.is_some() {
            self.metal_hit(h, hp, d, &crate::damage::MetalOpts { cap: k.sqrt().min(6.0), r: 2.0 + k.sqrt().min(3.0), no_tear: k < 10.0, step: 0.5, ..Default::default() });
            self.events.log(self.now, "Bodies", "impact", hp, || format!("{} dented ({e:.0} J)", mt.name));
        } else if mt.class & crate::material::class::METAL != 0 && k < 6.0 {
            // solid metal shrugs off what a sheet would dent
            return false;
        } else {
            let r = (0.035 + 0.03 * k.sqrt()).min(0.16);
            self.carve_at(h, hp + d * 0.02, r, 0, mt.tier.max(1), &crate::damage::CarveOpts { shell: 0.03, chunks: 3.0, ..Default::default() });
            self.events.log(self.now, "Bodies", "impact", hp, || format!("{} broke ({e:.0} J)", mt.name));
        }
        true
    }

    pub fn update_bodies(&mut self, dt: f32) {
        self.snd_budget = (self.snd_budget + dt * 20.0).min(6.0);
        const SUB: usize = 2;
        let h = dt / SUB as f32;
        for sub_i in 0..SUB {
            for b in &mut self.bodies {
                if b.sleep {
                    continue;
                }
                b.age += h;
                b.v.y -= 9.8 * h;
                b.pos += b.v * h;
                let w = Quat { x: b.wv.x * h * 0.5, y: b.wv.y * h * 0.5, z: b.wv.z * h * 0.5, w: 0.0 }.mul(b.q);
                b.q = Quat { x: b.q.x + w.x, y: b.q.y + w.y, z: b.q.z + w.z, w: b.q.w + w.w }.normalize();
                b.hits = 0;
            }
            self.buoyancy_step(h, sub_i == 0);
            if self.held.is_some() {
                self.update_held(h);
            }
            // (a hit can shatter a body or split it: the list may shrink as we go)
            let mut i = 0;
            let _tw = Tdbg::new("ub_world");
            while i < self.bodies.len() {
                if !self.bodies[i].sleep {
                    let tc = std::time::Instant::now();
                    let (sc, sn) = (self.bodies[i].scale, self.bodies[i].samp.len());
                    let n = self.world_contacts(i);
                    if tc.elapsed().as_millis() > 8 && tdbg_on() {
                        println!("SLOWBODY {:.0} ms scale {sc} samples {sn} hits {n}", tc.elapsed().as_secs_f32() * 1e3);
                    }
                    if let Some(b) = self.bodies.get_mut(i) {
                        b.hits += n;
                    }
                }
                i += 1;
            }
            drop(_tw);
            let _tb = Tdbg::new("ub_pairs");
            let n = self.bodies.len();
            for i in 0..n {
                for j in i + 1..n {
                    if j >= self.bodies.len() {
                        break;
                    }
                    let (a, b) = (&self.bodies[i], &self.bodies[j]);
                    if a.sleep && b.sleep {
                        continue;
                    }
                    let rr = a.rad + b.rad;
                    if a.pos.dist_sq(b.pos) > rr * rr {
                        continue;
                    }
                    if !self.bodies[i].sleep {
                        let k = self.body_contacts(i, j);
                        if let Some(b) = self.bodies.get_mut(i) {
                            b.hits += k;
                        }
                    }
                    if j < self.bodies.len() && i < self.bodies.len() && !self.bodies[j].sleep {
                        let k = self.body_contacts(j, i);
                        if let Some(b) = self.bodies.get_mut(j) {
                            b.hits += k;
                        }
                    }
                }
            }
        }
        let held = self.held.as_ref().map(|h| h.body);
        let big = self.outskirts.is_some();
        let mut gone = Vec::new();
        // a crowd of awake pieces (a collapsed burning roof) jostles in its pile forever under the strict calm test:
        // then a piece that is barely moving and touching things counts as calm
        let crowd = self.bodies.iter().filter(|b| !b.sleep).count() > CROWD;
        let (cv, cw) = if crowd { (CROWD_V * CROWD_V, CROWD_W * CROWD_W) } else { (0.04, 0.12) };
        for b in &mut self.bodies {
            if b.sleep {
                continue;
            }
            if b.hits > 0 {
                let slow = b.v.len_sq() < 0.25;
                b.wv *= if slow { 0.88 } else { 0.97 };
                b.v *= if slow { 0.95 } else { 0.995 };
            }
            // a body that fell out of the room is gone; in a big world the stored ground below always catches it
            if b.pos.y < if big { -2000.0 } else { -3.0 } {
                gone.push(b.id);
                continue;
            }
            let calm = b.v.len_sq() < cv && b.wv.len_sq() < cw;
            if b.hits > 0 && calm && Some(b.id) != held {
                b.rest += 1;
            } else {
                b.rest = (b.rest - 2).max(0);
            }
            if !calm {
                b.still = 0.0;
            }
            if b.rest > 24 {
                b.sleep = true;
                b.v = V3::ZERO;
                b.wv = V3::ZERO;
            }
        }
        for id in gone {
            self.remove_body(id);
        }
        for b in &mut self.bodies {
            if b.sleep {
                b.still += dt;
            }
        }
        self.wake_unsupported();
        // twice a second: resting rubble settles back into the world
        if self.tick % 30 == 0 {
            self.settle_rubble(false);
        }
        self.freeze_shells();
    }

    /// A big piece at rest for `FREEZE_S`, with no heat, fire or burn zones and not held, keeps its cells cold
    /// (`Body::freeze`): one a tick, the one resting longest.
    pub(crate) fn freeze_shells(&mut self) {
        let held = self.held.as_ref().map(|h| h.body);
        let pick = self
            .bodies
            .iter()
            .enumerate()
            .filter(|(_, b)| b.is_shell() && !b.is_cold() && b.still >= FREEZE_S && b.heat.is_empty() && b.zones.is_none() && b.ash.is_empty() && Some(b.id) != held)
            .max_by(|a, b| a.1.still.total_cmp(&b.1.still))
            .map(|(i, _)| i);
        if let Some(bi) = pick {
            self.bodies[bi].freeze();
            self.gov.pieces_frozen += 1;
        }
    }

    /// Is a world point inside the world grid or any loose body?
    pub fn solid_any(&self, p: V3) -> bool {
        let (x, y, z) = p.cell();
        if self.world.solid(x, y, z) {
            return true;
        }
        self.bodies.iter().any(|b| b.pos.dist_sq(p) < b.rad * b.rad && b.contains(p))
    }

    /// Unsupported world component -> loose body (thrown outward by a recent blast).
    pub fn detach_component(&mut self, mut c: Vec<usize>) {
        let _tdbg = crate::bodies::Tdbg::new("detach");
        // page by page (each page found once for all its cells: a chimney breaking off is ~1.9M cells, read cell by
        // cell through the page table and the generator cache it took 30 ms and clearing them 23 ms), then by index
        let t = Tdbg::new("det_sort");
        {
            // bucket by page (the flood visits neighbours, so a page repeats in long stretches), sort each bucket
            // on the pool, pages in order
            let mut at: HashMap<u64, usize> = HashMap::new();
            let mut buckets: Vec<(u64, Vec<usize>)> = Vec::new();
            let mut last = (u64::MAX, 0usize);
            for &i in &c {
                let p = crate::world::page_of(i);
                if p != last.0 {
                    let n = buckets.len();
                    let b = *at.entry(p).or_insert_with(|| {
                        buckets.push((p, Vec::new()));
                        n
                    });
                    last = (p, b);
                }
                buckets[last.1].1.push(i);
            }
            buckets.sort_unstable_by_key(|b| b.0);
            crate::pool::par_each(&mut buckets, |_, b| b.1.sort_unstable());
            c.clear();
            for (_, b) in buckets {
                c.extend_from_slice(&b);
            }
        }
        drop(t);
        let tl = Tdbg::new("det_log");
        if let Some(&k0) = c.first() {
            let (n, name) = (c.len(), material(self.world.mat[k0 as usize]).name);
            self.events.log(self.now, "Structure", "detach", crate::probe::cell_pos(k0 as usize), || format!("{n} unsupported cells of {name} broke off"));
        }
        drop(tl);
        let t = Tdbg::new("det_runs");
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut s0 = 0;
        for n in 1..=c.len() {
            if n == c.len() || crate::world::page_of(c[n]) != crate::world::page_of(c[s0]) {
                runs.push((s0, n));
                s0 = n;
            }
        }
        drop(t);
        if c.len() >= crate::blocks::BLOCKS_FROM {
            if let Some((made, total, m0)) = self.detach_big(&c, &runs) {
                self.finish_detach(made, total, m0);
            }
            return;
        }
        // read on the pool, a run (page) at a time; grains never ride along in a rigid piece: they stay voxels and
        // fall by the grain rule (m 0 here)
        let t = Tdbg::new("det_read");
        let mut read: Vec<Vec<Cell>> = vec![Vec::new(); runs.len()];
        {
            let w = &self.world;
            let c = &c;
            let runs = &runs;
            crate::pool::par_for(&mut read, |r, out| {
                let (a, b) = runs[r];
                let pm = w.mat.page_ref(c[a]);
                // shade: a stored page, else what the generator gives that material there (`shade_for`, as the store
                // reads it) without making the whole page: a rocket's 2,600 crumbs each made a 16³ shade page, 30 ms
                let ps = if w.shade.is_gen() && w.shade.page(c[a]).is_none() { None } else { Some(w.shade.page_ref(c[a])) };
                let (pc, pb) = (w.crack.page_ref(c[a]), w.burn.page_ref(c[a]));
                out.reserve(b - a);
                for &i in &c[a..b] {
                    let m = pm.cell(i);
                    if m == 0 || material(m).class & class::GRAIN != 0 {
                        continue;
                    }
                    let (x, y, z) = xyz(i);
                    let sh = ps.as_ref().map_or_else(|| crate::world::shade_for(m, x, y, z), |p| p.cell(i));
                    out.push(Cell { i: x, j: y, k: z, m, s: sh, cr: pc.cell(i), bu: pb.cell(i), heat: f32::NAN, fire: 0.0 });
                }
            });
        }
        drop(t);
        let t = Tdbg::new("det_heatfire");
        // heat and fire of the component's cells: each map's keys looked up in the (page, index)-sorted component,
        // then in its run's cells (a hashed lookup per cell was most of the read for a chimney)
        {
            let key = |i: usize| (crate::world::page_of(i), i);
            let mut put = |i: usize, heat: Option<f32>, fire: Option<f32>| {
                let Ok(r) = c.binary_search_by_key(&key(i), |&j| key(j)) else {
                    return;
                };
                let ri = runs.partition_point(|&(_, b)| b <= r);
                // a run's cells keep the run's (index) order
                let run = &mut read[ri];
                if let Ok(p) = run.binary_search_by_key(&i, |cl| crate::world::idx(cl.i, cl.j, cl.k)) {
                    let cl = &mut run[p];
                    if let Some(h) = heat {
                        cl.heat = h;
                    }
                    if let Some(f) = fire {
                        cl.fire = f;
                    }
                }
            };
            // the smaller side drives: a 10-cell crumb looks its cells up, a chimney walks the maps (a rocket's
            // 2,000 crumbs each walking a big heat map was a 41 ms frame)
            if c.len() < self.heat.len() + self.fires.len() {
                for &i in c.iter() {
                    let (h, f) = (self.heat.get(&i).copied(), self.fires.get(&i).copied());
                    if h.is_some() || f.is_some() {
                        put(i, h, f);
                    }
                }
            } else {
                for (&i, &v) in self.heat.iter() {
                    put(i, Some(v), None);
                }
                for (&i, &v) in self.fires.iter() {
                    put(i, None, Some(v));
                }
            }
        }
        drop(t);
        let t = Tdbg::new("det_clear");
        // grains left behind wake (they may fall now)
        for &(a, b) in &runs {
            let pm = self.world.mat.page_ref(c[a]);
            let grains: Vec<usize> = c[a..b]
                .iter()
                .copied()
                .filter(|&i| {
                    let m = pm.cell(i);
                    m != 0 && material(m).class & class::GRAIN != 0
                })
                .collect();
            drop(pm);
            self.world.grain_wake.extend(grains);
        }
        // clear them from the world, a page at a time
        let mut cells: Vec<Cell> = Vec::with_capacity(c.len());
        for (r, out) in read.into_iter().enumerate() {
            if out.is_empty() {
                continue;
            }
            let i0 = c[runs[r].0];
            let owned = !matches!(self.world.owner.page_ref(i0), crate::world::PageRef::Const(0));
            if owned {
                for cell in &out {
                    let i = crate::world::idx(cell.i, cell.j, cell.k);
                    if self.world.owner[i] != 0 {
                        self.sheet_loss(i);
                    }
                }
            }
            {
                let pg = self.world.mat.page_mut(i0);
                for cell in &out {
                    pg[crate::world::offset_of(crate::world::idx(cell.i, cell.j, cell.k))] = 0;
                }
            }
            if out.iter().any(|c| c.cr != 0) {
                let pg = self.world.crack.page_mut(i0);
                for cell in out.iter().filter(|c| c.cr != 0) {
                    pg[crate::world::offset_of(crate::world::idx(cell.i, cell.j, cell.k))] = 0;
                }
            }
            if out.iter().any(|c| c.bu != 0) {
                let pg = self.world.burn.page_mut(i0);
                for cell in out.iter().filter(|c| c.bu != 0) {
                    pg[crate::world::offset_of(crate::world::idx(cell.i, cell.j, cell.k))] = 0;
                }
            }
            if !self.heat.is_empty() {
                for cell in out.iter().filter(|c| !c.heat.is_nan()) {
                    self.heat.remove(&crate::world::idx(cell.i, cell.j, cell.k));
                }
            }
            cells.extend(out);
        }
        // a small component keeps index order (its fracture seeds are picked by position in the list, so pieces come
        // out as they always did); a big one stays in page order (sorting ~2M cells again costs more than it is worth)
        if cells.len() < crate::blocks::BLOCKS_FROM {
            cells.sort_unstable_by_key(|c| crate::world::idx(c.i, c.j, c.k));
        }
        drop(t);
        let t = Tdbg::new("det_dirty");
        let at: Vec<(i32, i32, i32)> = cells.iter().map(|c| (c.i, c.j, c.k)).collect();
        self.world.mark_dirty_many(&at);
        drop(t);
        let _tm = Tdbg::new("det_make");
        if cells.is_empty() {
            return;
        }
        let m0 = cells[0].m;
        let total = cells.len();
        // pieces per event (WORLD-REWORK §5 near field): past the cap a component falls as one piece, not chunks
        if self.now - self.piece_burst.0 > PIECE_BURST_S {
            self.piece_burst = (self.now, 0);
        }
        // piece count by distance: the player sees chunks near, a far collapse falls as a few big blocks
        let (sx, sy, sz) = cells.iter().fold((0.0f32, 0.0f32, 0.0f32), |a, r| (a.0 + r.i as f32, a.1 + r.j as f32, a.2 + r.k as f32));
        let nc = cells.len() as f32;
        let at = v3((sx / nc + 0.5) * VS, (sy / nc + 0.5) * VS, (sz / nc + 0.5) * VS);
        let (lo, hi) = cells.iter().fold(([i32::MAX; 3], [i32::MIN; 3]), |(lo, hi), c| ([lo[0].min(c.i), lo[1].min(c.j), lo[2].min(c.k)], [hi[0].max(c.i), hi[1].max(c.j), hi[2].max(c.k)]));
        let long = (0..3).map(|a| hi[a] - lo[a] + 1).max().unwrap_or(1) as f32 * VS;
        let kmax = fracture_max(at.dist(self.pl.p), long);
        let burst = self.piece_burst.1 >= PIECES_PER_EVENT;
        let (mut big_pos, mut big_rad, mut big_m) = (V3::ZERO, 0.0, 0.0);
        let mut made: Vec<u32> = Vec::new();
        if cells.len() >= crate::blocks::BLOCKS_FROM {
            // a big component: one body straight from its cells, then broken on its grid (`fracture_body`)
            if let Some(id) = self.create_body(&cells, WORLD_FRAME, None, None) {
                let bi = self.body_index(id).unwrap();
                match self.fracture_body(bi, if burst { far_k(&self.bodies[bi]) } else { kmax }) {
                    Some(ids) => made = ids,
                    None => made.push(id),
                }
            }
            self.piece_burst.1 += made.len() as u32;
            for &id in &made {
                let Some(b) = self.body(id) else { continue };
                let (at, n) = (b.pos, b.m);
                let (v, w) = self.blast_push_at(at, n);
                if let Some(b) = self.body_mut(id) {
                    b.v = v.unwrap_or(V3::ZERO);
                    if let Some(w) = w {
                        b.wv = w;
                    }
                }
            }
        } else {
            let pieces = if burst { vec![cells] } else { fracture(cells, kmax, &mut self.fx.rng) };
            self.piece_burst.1 += pieces.len() as u32;
            for piece in pieces {
                let (v, w) = self.blast_push(&piece);
                if let Some(id) = self.create_body(&piece, WORLD_FRAME, v, w) {
                    made.push(id);
                }
            }
        }
        let _ = (&mut big_pos, &mut big_rad, &mut big_m);
        self.finish_detach(made, total, m0);
    }

    /// The pieces a detach made: counted, marked debris, their neighbours woken, and the crumble and dust of the
    /// biggest.
    pub(crate) fn finish_detach(&mut self, made: Vec<u32>, total: usize, m0: u8) {
        let (mut big_pos, mut big_rad, mut big_m) = (V3::ZERO, 0.0, 0.0);
        for id in made {
            self.gov.pieces_made += 1;
            if let Some(b) = self.body_mut(id) {
                b.debris = true;
            }
            let Some(b) = self.body(id) else { continue };
            let (pos, rad, m) = (b.pos, b.rad, b.m);
            self.wake_near(pos, rad + 0.2);
            if m > big_m {
                (big_pos, big_rad, big_m) = (pos, rad, m);
            }
        }
        let m = total as f32 * 2.0;
        if big_m > 0.0 && m > 300.0 {
            self.fx.at(big_pos, |fx| fx.crumble((m / 4000.0).min(1.0)));
            self.fx.dust(big_pos, mat_rgb(m0), ((m / 240.0) as usize).min(30), big_rad.max(0.3), 0.3);
        }
    }

    /// `detach_component` for a big component (`c` sorted by page, `runs` its pages): its cells go from the world's
    /// pages straight into a new piece's grids, a row of pages per task on the pool, then the piece breaks on its
    /// grid. No list of cells is made (a chimney is ~2M cells: 56 MB of `Cell`s read in 13 ms, then copied again
    /// into the grids). Returns the pieces, the cells taken and the first one's material.
    fn detach_big(&mut self, c: &[usize], runs: &[(usize, usize)]) -> Option<(Vec<u32>, usize, u8)> {
        let t = Tdbg::new("det_grid");
        let taken = |m: u8| m != 0 && material(m).class & class::GRAIN == 0;
        // the box of the cells taken (grains stay voxels and fall by the grain rule)
        let mut boxes: Vec<([i32; 3], [i32; 3], usize)> = vec![([i32::MAX; 3], [i32::MIN; 3], 0); runs.len()];
        {
            let w = &self.world;
            crate::pool::par_each(&mut boxes, |r, out| {
                let (a, b) = runs[r];
                let pm = w.mat.page_ref(c[a]);
                for &i in &c[a..b] {
                    if !taken(pm.cell(i)) {
                        continue;
                    }
                    let (x, y, z) = xyz(i);
                    for (k, v) in [x, y, z].into_iter().enumerate() {
                        out.0[k] = out.0[k].min(v);
                        out.1[k] = out.1[k].max(v);
                    }
                    out.2 += 1;
                }
            });
        }
        let (mut lo, mut hi, mut total) = ([i32::MAX; 3], [i32::MIN; 3], 0usize);
        for (l, h, n) in &boxes {
            for k in 0..3 {
                lo[k] = lo[k].min(l[k]);
                hi[k] = hi[k].max(h[k]);
            }
            total += n;
        }
        if total == 0 {
            return None;
        }
        let m0 = (|| {
            for &(a, b) in runs {
                let pm = self.world.mat.page_ref(c[a]);
                for &i in &c[a..b] {
                    if taken(pm.cell(i)) {
                        return pm.cell(i);
                    }
                }
            }
            0
        })();
        let (bw, bh, bd) = (hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1);
        let row = (bw * bd) as usize;
        let n3 = row * bh as usize;
        let (mut gm, mut gs, mut gc, mut gb) = (vec![0u8; n3], vec![0u8; n3], vec![0u8; n3], vec![0u8; n3]);
        {
            // a band of grid rows per row of world pages: every page's cells land in its own band
            struct Band<'a> {
                y0: i32,
                gm: &'a mut [u8],
                gs: &'a mut [u8],
                gc: &'a mut [u8],
                gb: &'a mut [u8],
                runs: Vec<usize>,
            }
            let cs = crate::world::CS;
            let (p0, p1) = (lo[1].div_euclid(cs), hi[1].div_euclid(cs));
            let mut bands: Vec<Band> = Vec::new();
            let (mut rm, mut rs, mut rc, mut rb) = (&mut gm[..], &mut gs[..], &mut gc[..], &mut gb[..]);
            for py in p0..=p1 {
                let (y0, y1) = ((py * cs).max(lo[1]), ((py + 1) * cs - 1).min(hi[1]));
                let n = (y1 - y0 + 1) as usize * row;
                let (a, r) = std::mem::take(&mut rm).split_at_mut(n);
                rm = r;
                let (b, r) = std::mem::take(&mut rs).split_at_mut(n);
                rs = r;
                let (cc, r) = std::mem::take(&mut rc).split_at_mut(n);
                rc = r;
                let (d, r) = std::mem::take(&mut rb).split_at_mut(n);
                rb = r;
                bands.push(Band { y0, gm: a, gs: b, gc: cc, gb: d, runs: Vec::new() });
            }
            for (r, &(a, _)) in runs.iter().enumerate() {
                let py = xyz(c[a]).1.div_euclid(cs);
                bands[(py - p0) as usize].runs.push(r);
            }
            let w = &self.world;
            crate::pool::par_each(&mut bands, |_, band| {
                for &r in &band.runs {
                    let (a, b) = runs[r];
                    let (pm, ps, pc, pb) = (w.mat.page_ref(c[a]), w.shade.page_ref(c[a]), w.crack.page_ref(c[a]), w.burn.page_ref(c[a]));
                    for &i in &c[a..b] {
                        let m = pm.cell(i);
                        if !taken(m) {
                            continue;
                        }
                        let (x, y, z) = xyz(i);
                        let k = ((x - lo[0]) + bw * ((z - lo[2]) + bd * (y - band.y0))) as usize;
                        band.gm[k] = m;
                        band.gs[k] = ps.cell(i);
                        band.gc[k] = pc.cell(i);
                        band.gb[k] = pb.cell(i);
                    }
                }
            });
        }
        // heat and fire of the cells taken: each map's keys looked up in the (page, index)-sorted component
        let mut heat: crate::thermal::CellMap<f32> = Default::default();
        let mut fire: HashMap<usize, f32> = HashMap::new();
        let mut heat_gone: Vec<usize> = Vec::new();
        {
            let key = |i: usize| (crate::world::page_of(i), i);
            let gk = |i: usize| {
                let (x, y, z) = xyz(i);
                ((x - lo[0]) + bw * ((z - lo[2]) + bd * (y - lo[1]))) as usize
            };
            for (&i, &v) in self.heat.iter() {
                if c.binary_search_by_key(&key(i), |&j| key(j)).is_ok() && gm[gk(i)] != 0 {
                    heat.insert(gk(i), v);
                    heat_gone.push(i);
                }
            }
            for (&i, &v) in self.fires.iter() {
                if v > 0.0 && c.binary_search_by_key(&key(i), |&j| key(j)).is_ok() && gm[gk(i)] != 0 {
                    fire.insert(gk(i), v);
                }
            }
        }
        drop(t);
        let t = Tdbg::new("det_clear");
        // clear them from the world, a page at a time (grains left behind wake: they may fall now)
        for &(a, b) in runs {
            let i0 = c[a];
            let pm = self.world.mat.page_ref(i0);
            let grains: Vec<usize> = c[a..b].iter().copied().filter(|&i| {
                let m = pm.cell(i);
                m != 0 && !taken(m)
            }).collect();
            let mine: Vec<usize> = c[a..b].iter().copied().filter(|&i| taken(pm.cell(i))).collect();
            drop(pm);
            self.world.grain_wake.extend(grains);
            if mine.is_empty() {
                continue;
            }
            if !matches!(self.world.owner.page_ref(i0), crate::world::PageRef::Const(0)) {
                for &i in &mine {
                    if self.world.owner[i] != 0 {
                        self.sheet_loss(i);
                    }
                }
            }
            let pg = self.world.mat.page_mut(i0);
            for &i in &mine {
                pg[crate::world::offset_of(i)] = 0;
            }
            if !matches!(self.world.crack.page_ref(i0), crate::world::PageRef::Const(0)) {
                let pg = self.world.crack.page_mut(i0);
                for &i in &mine {
                    pg[crate::world::offset_of(i)] = 0;
                }
            }
            if !matches!(self.world.burn.page_ref(i0), crate::world::PageRef::Const(0)) {
                let pg = self.world.burn.page_mut(i0);
                for &i in &mine {
                    pg[crate::world::offset_of(i)] = 0;
                }
            }
        }
        for i in heat_gone {
            self.heat.remove(&i);
        }
        drop(t);
        let t = Tdbg::new("det_dirty");
        // each page's chunk, and the neighbours its cells touch on its faces (a 27-bit mask a page, on the pool)
        let mut masks: Vec<u32> = vec![0; runs.len()];
        {
            let cs = crate::world::CS;
            crate::pool::par_each(&mut masks, |r, out| {
                let (a, b) = runs[r];
                for &i in &c[a..b] {
                    let (x, y, z) = xyz(i);
                    let f = |v: i32| -> [i32; 2] {
                        match v.rem_euclid(cs) {
                            0 => [0, -1],
                            q if q == cs - 1 => [0, 1],
                            _ => [0, 0],
                        }
                    };
                    for dx in f(x) {
                        for dy in f(y) {
                            for dz in f(z) {
                                *out |= 1 << ((dx + 1) + 3 * ((dz + 1) + 3 * (dy + 1)));
                            }
                        }
                    }
                }
            });
            for (r, &mask) in masks.iter().enumerate() {
                let (x, y, z) = xyz(c[runs[r].0]);
                let (px, py, pz) = (x.div_euclid(cs), y.div_euclid(cs), z.div_euclid(cs));
                for bit in 0..27 {
                    if mask >> bit & 1 != 0 {
                        let (dx, dz, dy) = (bit % 3 - 1, (bit / 3) % 3 - 1, bit / 9 - 1);
                        self.world.mark_dirty((px + dx) * cs + cs / 2, (py + dy) * cs + cs / 2, (pz + dz) * cs + cs / 2);
                    }
                }
            }
        }
        drop(t);
        let g = Grids { w: bw, h: bh, d: bd, gm, gs, gc, gb, heat, fire };
        let id = self.push_grid_body(g, lo, WORLD_FRAME, None, None)?;
        // pieces per event (WORLD-REWORK §5 near field): past the cap a component falls as one piece
        if self.now - self.piece_burst.0 > PIECE_BURST_S {
            self.piece_burst = (self.now, 0);
        }
        let burst = self.piece_burst.1 >= PIECES_PER_EVENT;
        let (at, long) = self.body(id).map_or((V3::ZERO, 0.0), |b| (b.pos, b.w.max(b.h).max(b.d) as f32 * b.vs()));
        let kmax = fracture_max(at.dist(self.pl.p), long);
        let bi = self.body_index(id)?;
        let made = match self.fracture_body(bi, if burst { far_k(&self.bodies[bi]) } else { kmax }) {
            Some(ids) => ids,
            None => vec![id],
        };
        self.piece_burst.1 += made.len() as u32;
        for &id in &made {
            let Some(b) = self.body(id) else { continue };
            let (at, n) = (b.pos, b.m);
            let (v, w) = self.blast_push_at(at, n);
            if let Some(b) = self.body_mut(id) {
                b.v = v.unwrap_or(V3::ZERO);
                if let Some(w) = w {
                    b.wv = w;
                }
            }
        }
        Some((made, total, m0))
    }

    /// The push a piece gets from a blast in the last half second (away from it, falling off with distance).
    fn blast_push(&mut self, cells: &[Cell]) -> (Option<V3>, Option<V3>) {
        let n = cells.len() as f32;
        let (sx, sy, sz) = cells.iter().fold((0.0, 0.0, 0.0), |a, r| (a.0 + r.i as f32, a.1 + r.j as f32, a.2 + r.k as f32));
        self.blast_push_at(v3((sx / n + 0.5) * VS, (sy / n + 0.5) * VS, (sz / n + 0.5) * VS), n)
    }
    /// `blast_push` for a piece of `n` cells centred at `at`.
    fn blast_push_at(&mut self, at: V3, n: f32) -> (Option<V3>, Option<V3>) {
        let Some((bp, bt, br)) = self.last_boom else {
            return (None, None);
        };
        if self.now - bt >= 0.5 {
            return (None, None);
        }
        let p = at - bp;
        let d = p.len();
        if d >= br * 2.5 {
            return (None, None);
        }
        let r = &mut self.fx.rng;
        (Some(p.norm() * (5.5 * (1.0 - d / (br * 2.5)) / (n / 8.0).powf(0.18))), Some(v3(r.r(3.0), r.r(3.0), r.r(3.0))))
    }
}

/// Pieces that may break off the world within `PIECE_BURST_S` seconds before further collapses fall unbroken.
pub const PIECES_PER_EVENT: u32 = 32;
pub const PIECE_BURST_S: f32 = 0.5;
/// Pieces of fewer cells are not made (they burst into chips), and rubble that burns or is carved down below it
/// crumbles the same way (`split_body`).
pub const CRUMB: usize = 20;
/// Awake-cap (`cap_awake_pieces`): rubble under this many cells crumbles, slower than this (m/s) rests; most a tick.
pub const CAP_CRUMBLE: f32 = 150.0;
pub const CAP_REST_V: f32 = 1.5;
/// Rubble this small (radius, m) comes to rest far off once it is slower than `CAP_REST_V`, in view too.
const FAR_CHIP_M: f32 = 1.0;
/// A resting piece is checked for something under it every this many ticks.
pub const AUDIT_TICKS: u64 = 16;
/// Samples this close (m) above a piece's lowest one count as its underside.
pub const SUPPORT_BAND: f32 = 0.3;
pub const CAP_PER_TICK: usize = 16;

/// `Game::wake_near` radius up to which a piece must really touch the point to wake.
pub const WAKE_TOUCH_M: f32 = 0.45;

/// Awake pieces past which the calm test loosens to `CROWD_V` m/s and `CROWD_W` rad/s (`update_bodies`).
pub const CROWD: usize = 48;
pub const CROWD_V: f32 = 0.3;
pub const CROWD_W: f32 = 0.8;

/// Settling rubble: seconds asleep before a piece bakes back into the world, far from the player (beyond
/// `SETTLE_FAR_M`) and anywhere but right beside them (`SETTLE_NEAR_M`); scaled by the governor's `merge_rest`.
pub const SETTLE_FAR_S: f32 = 6.0;
pub const SETTLE_NEAR_S: f32 = 40.0;
pub const SETTLE_FAR_M: f32 = 12.0;
pub const SETTLE_NEAR_M: f32 = 3.0;
/// Loose pieces kept before resting rubble is baked regardless of time (× the governor's `live_pieces`).
pub const PIECE_SOFT_CAP: usize = 160;
/// Most pieces baked per settle pass (each re-meshes a few world chunks).
const SETTLE_PER_PASS: usize = 6;
/// Big resting pieces (with 25 cm blocks) kept as sleeping shells instead of being written back into the world:
/// a shell costs nothing while it rests (it is drawn from its mesh and only read when something touches it), where
/// writing a fallen chimney back cost ~10 ms and a re-mesh of every world chunk it covers (~30 ms). Past this many,
/// the farthest bake as before.
pub const MAX_SHELLS: usize = 24;
/// Seconds a shell rests before its cells go cold (a hit, carve, heat or fire within this keeps them warm).
pub const FREEZE_S: f32 = 4.0;

impl Body {
    /// A big piece of rubble at rest: kept as it is (see `MAX_SHELLS`).
    pub fn is_shell(&self) -> bool {
        self.blk.is_some() && self.debris && self.sleep && self.fire.is_empty()
    }
}

impl Game {
    /// Resting rubble settles back into the world (level L3: costs nothing until it is hit again). A piece qualifies
    /// when it is debris, asleep long enough (`SETTLE_*`), not burning or held, and rests on the world (some cell
    /// lands right above a solid world cell). Over the soft cap (or `force`, the hard cap), the farthest resting
    /// pieces go first whatever their time. Its cells are sampled at world cell centres (the rotated shape, voxelised)
    /// and written with their material, shade, crack, burn and heat; cells that land in solid world are lost.
    pub(crate) fn settle_rubble(&mut self, force: bool) {
        let _t = Tdbg::new("ub_settle");
        use crate::governor::knob;
        let k_rest = self.gov.get(knob::MERGE_REST);
        let cap = (PIECE_SOFT_CAP as f32 * self.gov.get(knob::LIVE_PIECES)) as usize;
        let over = force || self.bodies.len() > cap;
        let held = self.held.as_ref().map(|h| h.body);
        let me = self.pl.p;
        let shells_full = force || self.bodies.iter().filter(|b| b.is_shell()).count() > MAX_SHELLS;
        let mut cand: Vec<(f32, u32)> = self
            .bodies
            .iter()
            .filter(|b| b.debris && b.sleep && b.fire.is_empty() && Some(b.id) != held)
            .filter(|b| b.blk.is_none() || shells_full)
            .filter_map(|b| {
                let d = b.pos.dist(me);
                if d < SETTLE_NEAR_M + b.rad {
                    return None;
                }
                let need = if over { 1.0 } else if d > SETTLE_FAR_M { SETTLE_FAR_S * k_rest } else { SETTLE_NEAR_S * k_rest };
                (b.still >= need).then_some((d, b.id))
            })
            .collect();
        if cand.is_empty() {
            return;
        }
        // farthest first (deterministic tie-break by id)
        cand.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut excess = self.bodies.len().saturating_sub(cap);
        let mut done = 0;
        for (_, id) in cand {
            if done >= SETTLE_PER_PASS && !force {
                break;
            }
            if force && self.bodies.len() <= MAX_BODIES {
                break;
            }
            if self.bake_body(id) {
                done += 1;
                excess = excess.saturating_sub(1);
            }
            if over && !force && excess == 0 && done >= 1 {
                // back under the cap: the rest wait for their time
                break;
            }
        }
    }

    /// Far pieces (attention `Far`) are finished, not simulated: a burning one is put out (its burning cells charred
    /// black), then it drops straight down onto what is below it and rubble settles into the world there; a spawned
    /// object or item just comes to rest. Up to `FAR_PIECES_PER_TICK` a tick, farthest first. Hidden rubble that is
    /// already resting settles at once (no timer).
    pub(crate) fn resolve_far_pieces(&mut self) {
        let _t = Tdbg::new("ub_far");
        use crate::attention::{Att, FAR_PIECES_PER_TICK};
        let eye = self.eye();
        if !eye.big || self.bodies.is_empty() {
            return;
        }
        let held = self.held.as_ref().map(|h| h.body);
        let mut cand: Vec<(f32, u32)> = self
            .bodies
            .iter()
            .filter(|b| Some(b.id) != held && !b.is_shell())
            .filter_map(|b| match eye.class(b.pos) {
                // a far piece in view keeps falling under the full rules (what you can see, you can bring down:
                // a chimney cut 240 m off was dropped 0 cm and written back standing); the awake-piece cap
                // (`cap_awake_pieces`) bounds what that costs. Behind the camera, at rest or burning it is
                // finished as before. Small rubble down there that has slowed is finished too: a chip rocking on its
                // edge 270 m off kept the sim awake for 8 s
                Att::Far if !b.sleep && b.fire.is_empty() && eye.in_front(b.pos) && !(b.debris && b.rad < FAR_CHIP_M && b.v.len() < CAP_REST_V) => None,
                Att::Far if !b.sleep || !b.fire.is_empty() || b.debris && b.still > 2.0 => Some((eye.d2(b.pos), b.id)),
                Att::Hidden if b.debris && b.sleep && b.fire.is_empty() && b.still > 0.5 => Some((eye.d2(b.pos), b.id)),
                _ => None,
            })
            .collect();
        if cand.is_empty() {
            return;
        }
        cand.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for &(_, id) in cand.iter().take(FAR_PIECES_PER_TICK) {
            self.drop_and_settle(id);
        }
    }

    /// Put a piece's fire out (charred), drop it straight down onto the world and settle it (rubble) or let it rest.
    pub(crate) fn drop_and_settle(&mut self, id: u32) {
        let _t = Tdbg::new("ub_drop");
        let Some(bi) = self.bodies.iter().position(|b| b.id == id) else {
            return;
        };
        self.bodies[bi].thaw();
        {
            let b = &mut self.bodies[bi];
            if !b.fire.is_empty() {
                for (&k, _) in &b.fire {
                    if b.gm[k] != 0 {
                        b.gb[k] = 15;
                    }
                }
                b.fire.clear();
                b.rev = b.rev.wrapping_add(1);
            }
            b.v = V3::ZERO;
            b.wv = V3::ZERO;
        }
        // gap under the piece: the least over its lowest cell in each column (searched to `DROP_MAX` cells)
        const DROP_MAX: i32 = 600;
        let mut low: HashMap<(i32, i32), i32> = HashMap::new();
        let b = &self.bodies[bi];
        if b.scale == 1 {
            for (x, y, z, _) in body_cells(b) {
                let e = low.entry((x, z)).or_insert(y);
                *e = (*e).min(y);
            }
        } else {
            // a coarse piece: one point per grid cell, at the bottom of it (its world cells are millions)
            let (vs, hs) = (b.vs(), b.vs() * 0.5);
            for k in 0..b.grid_len() {
                if b.gm[k] == 0 {
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let p = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * vs) - v3(0.0, hs, 0.0);
                let (cx, cy, cz) = p.cell();
                let e = low.entry((cx, cz)).or_insert(cy);
                *e = (*e).min(cy);
            }
            // at most 64 columns, the lowest first (behind the camera: a coarse landing need not be exact)
            if low.len() > 64 {
                let mut v: Vec<((i32, i32), i32)> = low.into_iter().collect();
                v.sort_by_key(|e| (e.1, e.0));
                let step = v.len() / 64;
                low = v.into_iter().enumerate().filter(|(i, _)| *i < 16 || i % step == 0).map(|(_, e)| e).collect();
            }
        }
        let stride = self.bodies[bi].scale;
        // (a piece high up — a tower's top half — searches on down in `DROP_MAX` steps: it must not be left hanging)
        let mut total = 0;
        for _ in 0..64 {
            let mut gap = DROP_MAX;
            let mut any = false;
            for (&(x, z), &y) in &low {
                let y = y - total;
                let mut g = 0;
                if stride > 1 {
                    // a coarse piece: empty bricks skipped whole (no page made for every cell of a 400 m fall)
                    g = self.drop_gap(x, y - 1, z, gap);
                } else {
                    while g < gap && y - 1 - g >= self.world.floor() && !self.world.solid(x, y - 1 - g, z) {
                        g += 1;
                    }
                }
                g = g.min(gap);
                if y - 1 - g < self.world.floor() {
                    continue;
                }
                any = true;
                gap = gap.min(g);
            }
            if !any {
                break;
            }
            total += gap;
            if gap < DROP_MAX {
                break;
            }
        }
        if total > 0 {
            self.bodies[bi].pos.y -= total as f32 * VS;
        }
        let debris = self.bodies[bi].debris;
        let shell = self.bodies[bi].blk.is_some() && self.bodies.iter().filter(|b| b.is_shell()).count() < MAX_SHELLS;
        if debris && !shell && self.bake_body(id) {
            self.resolved.pieces += 1;
            return;
        }
        if let Some(b) = self.bodies.iter_mut().find(|b| b.id == id) {
            b.sleep = true;
            b.rest = b.rest.max(30);
            if debris && !shell {
                // nothing under it to settle on (a very long fall): try again next pass
                b.still = 0.0;
            }
        }
    }

    /// Write a resting piece into the world and remove it. False (and nothing changes) when it does not rest on the
    /// world.
    pub(crate) fn bake_body(&mut self, id: u32) -> bool {
        let _tdbg = crate::bodies::Tdbg::new("bake");
        if let Some(bi) = self.body_index(id) {
            self.bodies[bi].thaw();
        }
        let Some(b) = self.body(id) else { return false };
        // a coarse piece stays a piece (its cells stand for up to 4096 world cells each)
        if b.scale > 1 {
            return false;
        }
        if b.debris && b.rad < crate::rubble::JOINS_M && self.join_heap(id) {
            return true;
        }
        let Some(b) = self.body(id) else { return false };
        let out = body_cells(b);
        // rests on the world: some baked cell sits right above solid world that is not part of this piece
        let set: std::collections::HashSet<(i32, i32, i32)> = out.iter().map(|c| (c.0, c.1, c.2)).collect();
        let w_ = &self.world;
        let rests = out.iter().any(|&(x, y, z, _)| !set.contains(&(x, y - 1, z)) && w_.solid(x, y - 1, z));
        if !rests {
            return false;
        }
        let cells: Vec<(usize, u8, u8, u8, u8, f32)> = out
            .iter()
            .map(|&(x, y, z, k)| (crate::world::idx(x, y, z), b.gm[k], b.gs[k], b.gc[k], b.gb[k], b.heat.get(&k).copied().unwrap_or(f32::NAN)))
            .collect();
        let mut n = 0;
        for (i, m, sh, cr, bu, t) in cells {
            if self.world.mat[i] != 0 {
                continue;
            }
            self.world.mat[i] = m;
            self.world.shade[i] = sh;
            self.world.crack[i] = cr;
            self.world.burn[i] = bu;
            if !t.is_nan() {
                self.heat.insert(i, t);
            }
            let (x, y, z) = xyz(i);
            self.world.mark_dirty(x, y, z);
            n += 1;
        }
        let at = self.body(id).map_or(V3::ZERO, |b| b.pos);
        self.remove_body(id);
        self.gov.pieces_baked += 1;
        self.events.log(self.now, "Bodies", "settle", at, || format!("a resting piece settled into the world ({n} cells)"));
        true
    }
}

/// A piece's cells as world cells: every world cell whose centre falls in one of its voxels (the rotated shape,
/// voxelised), with the piece's local index.
fn body_cells(b: &Body) -> Vec<(i32, i32, i32, usize)> {
    let (w, h, d) = (b.w, b.h, b.d);
    let inv = b.q.conj();
    // world box of the rotated grid
    let (mut lo, mut hi) = (v3(f32::MAX, f32::MAX, f32::MAX), v3(f32::MIN, f32::MIN, f32::MIN));
    for k in 0..8 {
        let l = v3(if k & 1 != 0 { w as f32 } else { 0.0 }, if k & 2 != 0 { h as f32 } else { 0.0 }, if k & 4 != 0 { d as f32 } else { 0.0 }) * b.vs();
        let p = b.q.rot(l - b.c) + b.pos;
        lo = v3(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = v3(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
    }
    let (x0, y0, z0) = lo.cell();
    let (x1, y1, z1) = hi.cell();
    let mut out: Vec<(i32, i32, i32, usize)> = Vec::new();
    for y in y0.max(crate::world::Y_MIN)..=y1 {
        for z in z0..=z1 {
            for x in x0..=x1 {
                let p = v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                let l = inv.rot(p - b.pos) + b.c;
                let bvs = b.vs();
                let (lx, ly, lz) = ((l.x / bvs).floor() as i32, (l.y / bvs).floor() as i32, (l.z / bvs).floor() as i32);
                if lx < 0 || ly < 0 || lz < 0 || lx >= w || ly >= h || lz >= d {
                    continue;
                }
                let k = b.idx(lx, ly, lz);
                if b.gm[k] != 0 {
                    out.push((x, y, z, k));
                }
            }
        }
    }
    out
}

/// Most contact samples a piece tests against another piece (`Body::bsamp`).
pub const PIECE_SAMPLES: usize = 96;

/// Up to `n` of `pts` spread out: start from the one farthest from the centre, then keep taking the point farthest
/// from all taken so far (corners and edges first, then faces fill in).
fn spread_pick(pts: &[V3], n: usize) -> Vec<V3> {
    if pts.len() <= n {
        return pts.to_vec();
    }
    let first = (0..pts.len()).max_by(|&a, &b| pts[a].len_sq().total_cmp(&pts[b].len_sq())).unwrap();
    let mut out = vec![pts[first]];
    let mut d: Vec<f32> = pts.iter().map(|p| p.dist_sq(pts[first])).collect();
    while out.len() < n {
        let k = (0..pts.len()).max_by(|&a, &b| d[a].total_cmp(&d[b])).unwrap();
        out.push(pts[k]);
        for (i, p) in pts.iter().enumerate() {
            d[i] = d[i].min(p.dist_sq(pts[k]));
        }
    }
    out
}

/// Cut a broken-off piece into chunks by its materials' `frag` sizes: random seeds about `frag` apart, every cell
/// goes to its nearest seed (distance jittered per cell, so the cracks wander), then each chunk is split into its
/// connected parts. Metal, wood and anything with `frag` 0 stay whole (rebar rides with the chunk around it).
/// Most pieces a component `long` m along its longest side breaks into at `d` m from the player: 16 within
/// `FRACTURE_NEAR_M`, then fewer (bigger) with distance, and never pieces bigger than `piece_m(d)` (1 m near up to
/// 10 m far, `PIECE_FAR_M`), so anything you can see breaks into a few big blocks you can watch fall (a chimney cut
/// 240 m off stayed one piece standing on its stub; WORLD-REWORK round 4 step 2, sizes 1-10 m by distance).
pub fn fracture_max(d: f32, long: f32) -> usize {
    let by_count = if d >= FRACTURE_FAR_M { 1 } else { ((16.0 * FRACTURE_NEAR_M / d.max(FRACTURE_NEAR_M)).round() as usize).clamp(2, 16) };
    let by_size = (long / piece_m(d)).ceil() as usize;
    by_count.max(by_size).clamp(1, 16)
}
/// Pieces a big component breaks into once the event's piece cap (`PIECES_PER_EVENT`) is spent: pieces of the far
/// size (`PIECE_FAR_M`), so a tower cut near still comes down as a few big blocks, not one piece standing on its stub.
fn far_k(b: &Body) -> usize {
    ((b.w.max(b.h).max(b.d) as f32 * b.vs() / PIECE_FAR_M).ceil() as usize).clamp(1, 16)
}
/// Largest piece a break-off makes at `d` m (1 m at `FRACTURE_NEAR_M`, growing with distance to `PIECE_FAR_M`).
pub fn piece_m(d: f32) -> f32 {
    (d / FRACTURE_NEAR_M).clamp(1.0, PIECE_FAR_M)
}
/// Most coarse pieces (`Body::scale` > 1) impacts break things into: past it a coarse piece lands whole.
pub const COARSE_PIECES: usize = 48;
/// Contact points of a coarse piece.
const COARSE_SAMPLES: usize = 160;
/// Past that cap, or its event's, a coarse piece landing with this many times the energy that cracks it is crushed.
const CRUSH_OVER: f32 = 6.0;
/// How much of its length such a landing eats at `CRUSH_OVER` (it grows with the root of the energy), and at most.
const CRUMPLE: f32 = 0.12;
const CRUMPLE_MAX: f32 = 0.35;
/// `Game::smash_built`: energy (J) a cubic metre of building takes to break up, the hole's most against the piece's
/// length, and its limits (m).
const SMASH_J: f32 = 1.0e5;
const SMASH_SHARE: f32 = 0.35;
const SMASH_MIN: f32 = 1.2;
/// Ticks between two such holes, over all falling pieces.
const SMASH_GAP: u64 = 4;
const SMASH_MAX: f32 = 9.0;
pub const FRACTURE_NEAR_M: f32 = 30.0;
pub const FRACTURE_FAR_M: f32 = 150.0;
pub const PIECE_FAR_M: f32 = 10.0;

fn fracture(cells: Vec<Cell>, kmax: usize, rng: &mut crate::math::Rng) -> Vec<Vec<Cell>> {
    let _tdbg = crate::bodies::Tdbg::new("fracture");
    let fr = cells.iter().map(|c| material(c.m).frag).max().unwrap_or(0) as f32;
    let n = cells.len();
    if kmax < 2 || fr < 1.0 || (n as f32) < fr * fr * fr * 1.5 {
        return vec![cells];
    }
    // a wall is thin: size chunks by area there, not volume
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for c in &cells {
        for (a, v) in [c.i, c.j, c.k].into_iter().enumerate() {
            lo[a] = lo[a].min(v);
            hi[a] = hi[a].max(v);
        }
    }
    let thin = (0..3).map(|a| hi[a] - lo[a] + 1).min().unwrap() as f32;
    let per = fr * fr * fr.min(thin.max(1.0));
    // a big collapse breaks into big chunks, not gravel: at most 16 pieces
    let k = ((n as f32 / per).round() as usize).clamp(2, kmax);
    let seeds: Vec<[f32; 3]> = (0..k)
        .map(|_| {
            let c = &cells[(rng.f() * n as f32) as usize % n];
            [c.i as f32 + rng.r(0.5), c.j as f32 + rng.r(0.5), c.k as f32 + rng.r(0.5)]
        })
        .collect();
    let mut owner = vec![0usize; n];
    for (ci, c) in cells.iter().enumerate() {
        let j = crate::world::hash(c.i, c.j, c.k) * fr * 0.9;
        let mut best = (f32::MAX, 0);
        for (si, s) in seeds.iter().enumerate() {
            let d = ((c.i as f32 - s[0]).powi(2) + (c.j as f32 - s[1]).powi(2) + (c.k as f32 - s[2]).powi(2)).sqrt() + j * (((si * 7 + 3) % 5) as f32 / 4.0);
            if d < best.0 {
                best = (d, si);
            }
        }
        owner[ci] = best.1;
    }
    // connected parts of each chunk
    let mut at: std::collections::HashMap<(i32, i32, i32), usize> = std::collections::HashMap::with_capacity(n);
    for (ci, c) in cells.iter().enumerate() {
        at.insert((c.i, c.j, c.k), ci);
    }
    let mut done = vec![false; n];
    let mut parts: Vec<Vec<usize>> = Vec::new();
    for start in 0..n {
        if done[start] {
            continue;
        }
        done[start] = true;
        let mut part = vec![start];
        let mut q = 0;
        while q < part.len() {
            let c = &cells[part[q]];
            q += 1;
            for (a, b, d) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                if let Some(&j) = at.get(&(c.i + a, c.j + b, c.k + d)) {
                    if !done[j] && owner[j] == owner[start] {
                        done[j] = true;
                        part.push(j);
                    }
                }
            }
        }
        parts.push(part);
    }
    // crumbs (1–2 cells cut off by the cracks) join a neighbouring chunk instead of flying as pebbles
    let mut part_of = vec![0usize; n];
    for (pi, p) in parts.iter().enumerate() {
        for &j in p {
            part_of[j] = pi;
        }
    }
    for pi in 0..parts.len() {
        if parts[pi].len() >= 3 {
            continue;
        }
        let mut to = None;
        'find: for &j in &parts[pi] {
            let c = &cells[j];
            for (a, b, d) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                if let Some(&o) = at.get(&(c.i + a, c.j + b, c.k + d)) {
                    if part_of[o] != pi && parts[part_of[o]].len() >= 3 {
                        to = Some(part_of[o]);
                        break 'find;
                    }
                }
            }
        }
        if let Some(t) = to {
            let moved = std::mem::take(&mut parts[pi]);
            for &j in &moved {
                part_of[j] = t;
            }
            parts[t].extend(moved);
        }
    }
    parts.into_iter().filter(|p| !p.is_empty()).map(|p| p.into_iter().map(|j| cells[j]).collect()).collect()
}

// ---------- debug ----------

use crate::probe::{box_edges, CounterDef, Shape, ShapeDef, SystemDebug, Target, View};

fn body_corners(b: &Body) -> [V3; 8] {
    let s = b.vs();
    [0, 1, 2, 3, 4, 5, 6, 7].map(|i| {
        b.to_world(crate::math::v3(
            if i & 1 != 0 { b.w as f32 * s } else { 0.0 },
            if i & 2 != 0 { b.h as f32 * s } else { 0.0 },
            if i & 4 != 0 { b.d as f32 * s } else { 0.0 },
        ))
    })
}

fn dbg_bounds(g: &Game, v: &View, out: &mut Vec<Shape>) {
    for b in &g.bodies {
        if b.pos.dist(v.c) > v.r + b.rad {
            continue;
        }
        let col = if !b.heat.is_empty() { [1.0, 0.5, 0.1] } else if b.sleep { [0.45, 0.45, 0.5] } else { [0.2, 1.0, 0.4] };
        box_edges(body_corners(b), col, out);
        out.push(Shape::Dot { c: b.to_world(b.c), r: 0.02, col });
        if !b.sleep && b.v.len() > 0.05 {
            out.push(Shape::Line { a: b.pos, b: b.pos + b.v * 0.2, col: [1.0, 1.0, 0.3] });
        }
    }
}

/// Cells loose bodies fill as the fluid solver sees them (`world.fmask`), within 3 m.
fn dbg_fmask(g: &Game, v: &View, out: &mut Vec<Shape>) {
    let r = ((v.r.min(3.0)) / VS).ceil() as i32;
    let (cx, cy, cz) = v.c.cell();
    for y in (cy - r).max(crate::world::Y_MIN)..cy + r {
        for z in cz - r..cz + r {
            for x in cx - r..cx + r {
                if g.world.fmask[crate::world::idx(x, y, z)] != 0 && out.len() < 20000 {
                    let c = crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                    out.push(Shape::Dot { c, r: VS * 0.25, col: [0.3, 0.6, 1.0] });
                }
            }
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    if let Target::Body(bi, _) = t {
        let b = &g.bodies[bi];
        out.push(("body".into(), format!("#{} · {}×{}×{} cells · {:.1} kg", b.id, b.w, b.h, b.d, b.m)));
        out.push(("motion".into(), format!("{:.2} m/s · spin {:.2} rad/s · {}", b.v.len(), b.wv.len(), if b.sleep { "asleep" } else { "awake" })));
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Bodies",
    bit: crate::probe::sys::BODIES,
    fields: &[],
    vectors: &[],
    shapes: &[
        ShapeDef { id: "bodies", name: "Body bounds (green awake, grey asleep, orange hot)", collect: dbg_bounds },
        ShapeDef { id: "fmask", name: "Body cells fluids collide with", collect: dbg_fmask },
    ],
    counters: &[
        CounterDef { name: "bodies", unit: "", get: |g| g.bodies.len() as f32 },
        CounterDef { name: "awake", unit: "", get: |g| g.bodies.iter().filter(|b| !b.sleep).count() as f32 },
    ],
    inspect: dbg_inspect,
};

/// Timing of whole-piece work, printed (over 2 ms) when `SMOKESTEEL_TDBG` is set: round 11 measures what big pieces
/// cost with it (`TDBG name ms` lines in a headless run).
pub struct Tdbg(&'static str, std::time::Instant);
pub(crate) fn tdbg_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SMOKESTEEL_TDBG").is_some())
}
impl Tdbg {
    pub fn new(n: &'static str) -> Self {
        Tdbg(n, std::time::Instant::now())
    }
}
/// `Tdbg` totals since the last `tdbg_sum_take` (name, ms, count), with `SMOKESTEEL_TDBG` set.
pub static TDBG_SUM: std::sync::Mutex<Vec<(&'static str, f32, u32)>> = std::sync::Mutex::new(Vec::new());
pub fn tdbg_sum_take() -> String {
    let mut v = std::mem::take(&mut *TDBG_SUM.lock().unwrap());
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.iter().map(|(n, ms, c)| format!("{n} {ms:.1}/{c}")).collect::<Vec<_>>().join(", ")
}
impl Drop for Tdbg {
    fn drop(&mut self) {
        let ms = self.1.elapsed().as_secs_f32() * 1000.0;
        if tdbg_on() {
            let mut v = TDBG_SUM.lock().unwrap();
            match v.iter_mut().find(|e| e.0 == self.0) {
                Some(e) => {
                    e.1 += ms;
                    e.2 += 1;
                }
                None => v.push((self.0, ms, 1)),
            }
        }
        if ms > 2.0 && tdbg_on() {
            println!("TDBG {} {:.1} ms", self.0, ms);
        }
    }
}
