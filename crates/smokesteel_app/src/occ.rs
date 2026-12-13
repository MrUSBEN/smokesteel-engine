//! Sky visibility baked into world meshes (world rework R2, docs/WORLD-REWORK.md): light no longer depends on the
//! voxel window. The world is summarised as 20 cm occupancy (a coarse cell is solid when a quarter of its 4³ cells
//! are; glass lets light through), from the store everywhere and from the live window where it has fresher cells.
//! Each surface vertex casts a fixed fan of short rays through it and keeps how much sky it sees in its ambient
//! term, so near and far meshes, inside and outside the window, are lit by the same rule.

use smokesteel_core::material::material;
use smokesteel_core::store::{Chunk, Key, Store, SC};
use smokesteel_core::world::{idx, World, CS, CX, CY, CZ, NX, NY, NZ, VS};
use std::collections::HashMap;
use std::sync::RwLock;

/// Fine cells per coarse cell edge, and coarse cells per store chunk edge.
pub const OC: i32 = 4;
const ON: i32 = SC / OC;
/// Coarse cell edge in metres.
const CELL: f32 = VS * OC as f32;
/// Rays per vertex, where they start off the surface, and how far they reach (m).
const RAYS: usize = 10;
const START: f32 = 0.25;
const REACH: f32 = 2.4;
/// Coarse cells of margin a mesh needs around itself for its rays.
pub const MARGIN: i32 = (REACH / CELL) as i32 + 3;

fn solid(m: u8) -> bool {
    m != 0 && !material(m).glass
}

#[derive(Clone, Copy)]
pub enum OccChunk {
    Empty,
    Full,
    /// Bit `x + 8 z` of word `y`.
    Bits([u64; 8]),
}

impl OccChunk {
    #[inline]
    fn get(&self, x: i32, y: i32, z: i32) -> bool {
        match self {
            OccChunk::Empty => false,
            OccChunk::Full => true,
            OccChunk::Bits(b) => b[y as usize] >> (x + 8 * z) & 1 != 0,
        }
    }
    fn from_bits(b: [u64; 8]) -> OccChunk {
        if b.iter().all(|&w| w == 0) {
            OccChunk::Empty
        } else if b.iter().all(|&w| w == u64::MAX) {
            OccChunk::Full
        } else {
            OccChunk::Bits(b)
        }
    }
}

/// Coarse occupancy of store chunks, built on demand and cached (a store edit must `forget` its chunk).
#[derive(Default)]
pub struct Occ {
    map: RwLock<HashMap<Key, OccChunk>>,
}

impl Occ {
    pub fn forget(&self, keys: &[Key]) {
        if keys.is_empty() {
            return;
        }
        let mut m = self.map.write().unwrap();
        for k in keys {
            m.remove(k);
        }
    }
    pub fn clear(&self) {
        self.map.write().unwrap().clear();
    }
    pub fn chunk(&self, store: &Store, k: Key) -> OccChunk {
        if let Some(c) = self.map.read().unwrap().get(&k) {
            return *c;
        }
        let c = build(store, k);
        let mut m = self.map.write().unwrap();
        if m.len() > 250_000 {
            m.clear();
        }
        m.insert(k, c);
        c
    }
}

fn build(store: &Store, k: Key) -> OccChunk {
    if let Some(ch) = store.edited.get(&k) {
        return reduce(ch);
    }
    let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
    let structs = store.terrain.structures.overlapping([x0, y0, z0], [x0 + SC, y0 + SC, z0 + SC]);
    // the ground: one height per coarse column; structures sampled at 2³ points per coarse cell (a wall is at
    // least 3 cells thick, so two samples across a 4-cell span always find it)
    let mut b = [0u64; 8];
    for cz in 0..ON {
        for cx in 0..ON {
            let h = store.terrain.height((x0 + cx * OC) as f32 * VS + CELL * 0.5, (z0 + cz * OC) as f32 * VS + CELL * 0.5);
            for cy in 0..ON {
                let ground = ((y0 + cy * OC) as f32 + OC as f32 * 0.5) * VS < h;
                let s = if structs.is_empty() {
                    ground
                } else {
                    let mut n = 0;
                    for (dx, dy, dz) in [(1, 1, 1), (3, 1, 1), (1, 3, 1), (3, 3, 1), (1, 1, 3), (3, 1, 3), (1, 3, 3), (3, 3, 3)] {
                        let (x, y, z) = (x0 + cx * OC + dx, y0 + cy * OC + dy, z0 + cz * OC + dz);
                        let mut m = None;
                        for st in &structs {
                            if let Some(v) = st.cell(x, y, z) {
                                m = Some(v);
                            }
                        }
                        n += match m {
                            Some(v) => solid(v) as i32,
                            None => ground as i32,
                        };
                    }
                    n >= 2
                };
                if s {
                    b[cy as usize] |= 1 << (cx + 8 * cz);
                }
            }
        }
    }
    OccChunk::from_bits(b)
}

fn reduce(ch: &Chunk) -> OccChunk {
    match ch {
        Chunk::Uniform(m) => {
            if solid(*m) {
                OccChunk::Full
            } else {
                OccChunk::Empty
            }
        }
        Chunk::Dense(_) => {
            let mut b = [0u64; 8];
            for cy in 0..ON {
                for cz in 0..ON {
                    for cx in 0..ON {
                        let mut n = 0;
                        for y in 0..OC {
                            for z in 0..OC {
                                for x in 0..OC {
                                    n += solid(ch.get(cx * OC + x, cy * OC + y, cz * OC + z)) as i32;
                                }
                            }
                        }
                        if n >= 16 {
                            b[cy as usize] |= 1 << (cx + 8 * cz);
                        }
                    }
                }
            }
            OccChunk::from_bits(b)
        }
    }
}

/// The window's own coarse occupancy (fresher than the store: edits land here first), valid per render chunk.
pub struct WinOcc {
    bits: Vec<u64>,
    valid: Vec<bool>,
}

const WX: i32 = NX / OC;
const WY: i32 = NY / OC;
const WZ: i32 = NZ / OC;
/// Coarse cells per render chunk edge.
const RC: i32 = CS / OC;

impl Default for WinOcc {
    fn default() -> Self {
        WinOcc { bits: vec![0; ((WX * WY * WZ) as usize).div_ceil(64)], valid: vec![false; (CX * CY * CZ) as usize] }
    }
}

impl WinOcc {
    #[inline]
    fn bit(x: i32, y: i32, z: i32) -> usize {
        (x + WX * (z + WZ * y)) as usize
    }
    pub fn reset(&mut self) {
        self.valid.iter_mut().for_each(|v| *v = false);
    }
    /// Re-read render chunks `list` from the window.
    pub fn update(&mut self, w: &World, list: &[usize]) {
        for &ci in list {
            let (cx, cz, cy) = (ci as i32 % CX, (ci as i32 / CX) % CZ, ci as i32 / (CX * CZ));
            for gy in cy * RC..(cy + 1) * RC {
                for gz in cz * RC..(cz + 1) * RC {
                    for gx in cx * RC..(cx + 1) * RC {
                        let mut n = 0;
                        for y in 0..OC {
                            for z in 0..OC {
                                for x in 0..OC {
                                    n += solid(w.mat[idx(gx * OC + x, gy * OC + y, gz * OC + z)]) as i32;
                                }
                            }
                        }
                        let b = Self::bit(gx, gy, gz);
                        if n >= 16 {
                            self.bits[b >> 6] |= 1 << (b & 63);
                        } else {
                            self.bits[b >> 6] &= !(1 << (b & 63));
                        }
                    }
                }
            }
            self.valid[ci] = true;
        }
    }
    /// The window moved by `dc` render chunks: keep what is still inside, the rest is invalid until re-read.
    pub fn shift(&mut self, dc: [i32; 3]) {
        let old = std::mem::take(&mut self.bits);
        let old_v = std::mem::take(&mut self.valid);
        *self = WinOcc::default();
        let d = [dc[0] * RC, dc[1] * RC, dc[2] * RC];
        for y in 0..WY {
            let sy = y + d[1];
            if !(0..WY).contains(&sy) {
                continue;
            }
            for z in 0..WZ {
                let sz = z + d[2];
                if !(0..WZ).contains(&sz) {
                    continue;
                }
                for x in 0..WX {
                    let sx = x + d[0];
                    if !(0..WX).contains(&sx) {
                        continue;
                    }
                    let s = Self::bit(sx, sy, sz);
                    if old[s >> 6] >> (s & 63) & 1 != 0 {
                        let b = Self::bit(x, y, z);
                        self.bits[b >> 6] |= 1 << (b & 63);
                    }
                }
            }
        }
        for ci in 0..old_v.len() {
            if !old_v[ci] {
                continue;
            }
            let (cx, cz, cy) = (ci as i32 % CX - dc[0], (ci as i32 / CX) % CZ - dc[2], ci as i32 / (CX * CZ) - dc[1]);
            if (0..CX).contains(&cx) && (0..CY).contains(&cy) && (0..CZ).contains(&cz) {
                self.valid[smokesteel_core::world::chunk_index(cx, cy, cz)] = true;
            }
        }
    }
    /// Window coarse cell (x, y, z), if it is inside and read.
    #[inline]
    fn get(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        if x < 0 || y < 0 || z < 0 || x >= WX || y >= WY || z >= WZ {
            return None;
        }
        let ci = smokesteel_core::world::chunk_index(x / RC, y / RC, z / RC);
        if !self.valid[ci] {
            return None;
        }
        let b = Self::bit(x, y, z);
        Some(self.bits[b >> 6] >> (b & 63) & 1 != 0)
    }
}

/// Where occupancy comes from: the store (through its cache), and the live window when there is one (`origin` =
/// window origin in global cells, a multiple of `OC`).
pub struct Src<'a> {
    pub store: &'a Store,
    pub occ: &'a Occ,
    pub win: Option<(&'a WinOcc, (i32, i32, i32))>,
}

/// The occupancy around one mesh, looked up once per store chunk: the live window where it has read cells, the
/// store's chunks elsewhere.
pub struct Block<'a> {
    win: Option<(&'a WinOcc, [i32; 3])>,
    /// Store chunk keys `k0 .. k0 + kn` (coarse cells beyond them read as open).
    k0: [i32; 3],
    kn: [i32; 3],
    chunks: Vec<OccChunk>,
}

impl<'a> Block<'a> {
    /// The box around global fine cells `lo..hi` plus the rays' margin.
    pub fn around(src: &Src<'a>, lo: [i32; 3], hi: [i32; 3]) -> Block<'a> {
        let a = [0, 1, 2].map(|k| (lo[k].div_euclid(OC) - MARGIN).div_euclid(ON));
        let b = [0, 1, 2].map(|k| ((hi[k] - 1).div_euclid(OC) + MARGIN).div_euclid(ON));
        let kn = [b[0] - a[0] + 1, b[1] - a[1] + 1, b[2] - a[2] + 1];
        let mut chunks = Vec::with_capacity((kn[0] * kn[1] * kn[2]) as usize);
        for y in 0..kn[1] {
            for z in 0..kn[2] {
                for x in 0..kn[0] {
                    chunks.push(src.occ.chunk(src.store, (a[0] + x, a[1] + y, a[2] + z)));
                }
            }
        }
        Block { win: src.win.map(|(w, o)| (w, [o.0 / OC, o.1 / OC, o.2 / OC])), k0: a, kn, chunks }
    }

    #[inline]
    fn get(&self, x: i32, y: i32, z: i32) -> bool {
        if let Some((w, o)) = self.win {
            if let Some(s) = w.get(x - o[0], y - o[1], z - o[2]) {
                return s;
            }
        }
        // relative to the block's first chunk: never negative inside the block, so plain shifts and masks
        let (rx, ry, rz) = (x - self.k0[0] * ON, y - self.k0[1] * ON, z - self.k0[2] * ON);
        if rx < 0 || ry < 0 || rz < 0 {
            return false;
        }
        let k = [rx >> 3, ry >> 3, rz >> 3];
        if k[0] >= self.kn[0] || k[1] >= self.kn[1] || k[2] >= self.kn[2] {
            return false;
        }
        self.chunks[(k[0] + self.kn[0] * (k[2] + self.kn[2] * k[1])) as usize].get(rx & 7, ry & 7, rz & 7)
    }

    /// How much sky point `p` (global metres) on a surface facing `n` sees, 0..1: the mean over a cosine-weighted
    /// fan of rays; a blocked ray still brings some bounce light (more from below, where sunlit ground usually is).
    pub fn vis(&self, p: [f32; 3], n: [f32; 3]) -> f32 {
        // tangent frame around n
        let t = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let b1 = norm(cross(t, n));
        let b2 = cross(n, b1);
        let mut sum = 0.0;
        for i in 0..RAYS {
            let u = (i as f32 + 0.5) / RAYS as f32;
            let r = u.sqrt();
            let ph = i as f32 * 2.399_963;
            let (lx, lz, ly) = (r * ph.cos(), r * ph.sin(), (1.0 - u).sqrt());
            let d = [0, 1, 2].map(|k| b1[k] * lx + b2[k] * lz + n[k] * ly);
            let mut s = START;
            let mut hit = false;
            while s <= REACH {
                let q = [0, 1, 2].map(|k| ((p[k] + d[k] * s) / CELL).floor() as i32);
                if self.get(q[0], q[1], q[2]) {
                    hit = true;
                    break;
                }
                s += CELL;
            }
            sum += if hit { 0.25 + 0.35 * (-d[1]).max(0.0) } else { 1.0 };
        }
        sum / RAYS as f32
    }
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}
