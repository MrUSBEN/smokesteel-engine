//! Sparse chunk store for big worlds (ENGINE-SPEC `[bigworld]`).
//!
//! The whole map lives here as 32³-cell chunks (1.6 m) in global cell coordinates. A chunk nobody changed is never
//! stored: it is generated again from the terrain function on demand. Chunks that are all one material (open air,
//! deep rock) are one byte. Only edited chunks keep their own voxels.
//!
//! The full simulation still runs on the dense `World` grid, which becomes the *active window* over this store
//! (the Active state of `[simlod]`): `load_window` fills it from the store at an origin, `save_window` writes the
//! chunks the edit log marked back into the store before the window moves.

use std::collections::HashMap;
use std::sync::Arc;

use crate::terrain::Terrain;
use crate::world::{self, shade_for, World};

/// Threads a store job may use besides the caller.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8)
}

/// Floor value meaning "keep what the shifted window already has".
pub const KEEP: u8 = 255;

/// Generated cells of one window box (`lo..hi`, window coordinates), index `x + sx * (z + sz * y)` from `lo`.
pub struct Slab {
    pub lo: (i32, i32, i32),
    pub hi: (i32, i32, i32),
    pub mat: Vec<u8>,
    pub shade: Vec<u8>,
}

impl Slab {
    /// Write into window-sized arrays (`zero` get 0: crack, burn, owner).
    pub fn write(&self, mat: &mut [u8], shade: &mut [u8], zero: &mut [&mut Vec<u8>; 3]) {
        self.write_layers(mat, shade, zero, 0, self.hi.1 - self.lo.1);
    }
    /// `write` for the slab's own layers `l0..l1` only (a move spreads a big slab over several steps).
    pub fn write_layers(&self, mat: &mut [u8], shade: &mut [u8], zero: &mut [&mut Vec<u8>; 3], l0: i32, l1: i32) {
        let (lo, hi) = (self.lo, self.hi);
        let (l0, l1) = (l0.max(0), l1.min(hi.1 - lo.1));
        if l0 >= l1 {
            return;
        }
        let sx = (hi.0 - lo.0) as usize;
        let sz = (hi.2 - lo.2) as usize;
        let ptrs = [mat.as_mut_ptr() as usize, shade.as_mut_ptr() as usize, zero[0].as_mut_ptr() as usize, zero[1].as_mut_ptr() as usize, zero[2].as_mut_ptr() as usize];
        // layers in parallel on the pool (called from the main thread)
        crate::pool::Pool::get().run((l1 - l0) as usize, &|j| {
            let l = l0 as usize + j;
            let y = lo.1 + l as i32;
            for z in lo.2..hi.2 {
                let src = sx * ((z - lo.2) as usize + sz * l);
                let dst = world::idx(lo.0, y, z);
                // SAFETY: each job writes only its own layer y of the window arrays, which outlive the run
                unsafe {
                    std::ptr::copy_nonoverlapping(self.mat.as_ptr().add(src), (ptrs[0] as *mut u8).add(dst), sx);
                    std::ptr::copy_nonoverlapping(self.shade.as_ptr().add(src), (ptrs[1] as *mut u8).add(dst), sx);
                    for &p in &ptrs[2..] {
                        std::ptr::write_bytes((p as *mut u8).add(dst), 0, sx);
                    }
                }
            }
        });
    }
}

/// A window move's generated data, made off the main thread (`Store::prepare`).
pub struct Prepared {
    pub from: (i32, i32, i32),
    pub to: (i32, i32, i32),
    /// The slabs are the whole window (a load or a jump).
    pub whole: bool,
    pub slabs: Vec<Slab>,
    /// Material just under the window floor per column (`x + NX * z`), `KEEP` where the shifted value stays.
    pub floor: Vec<u8>,
}

impl Prepared {
    pub fn write_floor(&self, floor: &mut [u8]) {
        for (f, &v) in floor.iter_mut().zip(&self.floor) {
            if v != KEEP {
                *f = v;
            }
        }
    }
    /// Install a whole-window load.
    pub fn write_whole(&self, w: &mut World) {
        for sl in &self.slabs {
            sl.write(&mut w.mat, &mut w.shade, &mut [&mut w.crack, &mut w.burn, &mut w.owner]);
        }
        self.write_floor(&mut w.floor);
        w.shade_origin = self.to;
        w.mark_all_dirty();
        w.clear_edits();
        w.stab_boxes.clear();
    }
}

/// Store chunk edge in cells.
pub const SC: i32 = 32;
const SC3: usize = (SC * SC * SC) as usize;

#[derive(Clone)]
pub enum Chunk {
    /// Every cell the same material.
    Uniform(u8),
    /// Materials, index `x + SC * (z + SC * y)`.
    /// Shared: a snapshot for a mesher or worker is a reference count, not a copy.
    Dense(Arc<[u8]>),
}

impl Chunk {
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        match self {
            Chunk::Uniform(m) => *m,
            Chunk::Dense(v) => v[(x + SC * (z + SC * y)) as usize],
        }
    }
    /// Bytes this chunk holds.
    pub fn bytes(&self) -> usize {
        match self {
            Chunk::Uniform(_) => 1,
            Chunk::Dense(_) => SC3,
        }
    }
    /// Collapse to `Uniform` when every cell is the same.
    /// The cells as an owned array to edit.
    pub fn to_vec(&self) -> Box<[u8]> {
        match self {
            Chunk::Uniform(m) => vec![*m; SC3].into_boxed_slice(),
            Chunk::Dense(v) => v.to_vec().into_boxed_slice(),
        }
    }
    fn compact(v: Box<[u8]>) -> Chunk {
        let m = v[0];
        if v.iter().all(|&c| c == m) {
            Chunk::Uniform(m)
        } else {
            Chunk::Dense(Arc::from(v))
        }
    }
}

pub type Key = (i32, i32, i32);

pub struct Store {
    /// Shared so a streaming worker can generate from it while the game runs.
    pub terrain: Arc<Terrain>,
    /// Chunks that differ from what the terrain generates (edits, stamped prefabs).
    pub edited: HashMap<Key, Chunk>,
    /// Keys written by `save_window` since the far LOD last took them (it redraws those chunks).
    pub saved: Vec<Key>,
    /// Burn and crack marks of chunks that have any (a chunk without an entry has none).
    pub marks: HashMap<Key, Marks>,
}

/// Per-cell burn (char) and crack levels of one chunk, index as `Chunk`.
#[derive(Clone)]
pub struct Marks {
    pub crack: Arc<[u8]>,
    pub burn: Arc<[u8]>,
}

impl Store {
    pub fn new(terrain: Terrain) -> Self {
        Store { terrain: Arc::new(terrain), edited: HashMap::new(), saved: Vec::new(), marks: HashMap::new() }
    }

    /// Chunk key holding global cell (x, y, z).
    #[inline]
    pub fn key_of(x: i32, y: i32, z: i32) -> Key {
        (x.div_euclid(SC), y.div_euclid(SC), z.div_euclid(SC))
    }

    /// Generate a chunk from the terrain function alone.
    pub fn generate(&self, k: Key) -> Chunk {
        let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
        let (lo, hi) = ([x0, y0, z0], [x0 + SC, y0 + SC, z0 + SC]);
        let structs = self.terrain.structures.overlapping(lo, hi);
        if structs.is_empty() {
            return self.generate_ground(k);
        }
        // the ground, then every structure that reaches into the chunk stamped over it
        let mut v: Box<[u8]> = self.generate_ground(k).to_vec();
        for s in structs {
            let (a, b) = ([0, 1, 2].map(|q| s.lo[q].max(lo[q]) - lo[q]), [0, 1, 2].map(|q| s.hi[q].min(hi[q]) - lo[q]));
            for y in a[1]..b[1] {
                for z in a[2]..b[2] {
                    for x in a[0]..b[0] {
                        if let Some(m) = s.cell(x0 + x, y0 + y, z0 + z) {
                            v[(x + SC * (z + SC * y)) as usize] = m;
                        }
                    }
                }
            }
        }
        Chunk::compact(v)
    }

    /// Generate a chunk from the ground alone (no structures).
    pub fn generate_ground(&self, k: Key) -> Chunk {
        let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
        let vs = world::VS;
        // one terrain column per (x, z): quick reject for chunks wholly above or below the surface band
        let mut cols = Vec::with_capacity((SC * SC) as usize);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for z in 0..SC {
            for x in 0..SC {
                let (wx, wz) = ((x0 + x) as f32 * vs + vs * 0.5, (z0 + z) as f32 * vs + vs * 0.5);
                let c = self.terrain.column(wx, wz);
                lo = lo.min(c.h);
                hi = hi.max(c.h);
                cols.push((wx, wz, c));
            }
        }
        let (bot, top) = (y0 as f32 * vs, (y0 + SC) as f32 * vs);
        if bot >= hi {
            return Chunk::Uniform(0);
        }
        // deeper than every layer boundary (+ wobble + any top layer): all bedrock material
        let deepest = crate::terrain::STRATA.iter().filter(|s| s.depth.is_finite()).map(|s| s.depth + s.wobble).fold(0.0, f32::max) + 1.0;
        if top < lo - deepest && cols.iter().all(|c| c.2.strip == 0.0) {
            return Chunk::Uniform(crate::terrain::STRATA[crate::terrain::STRATA.len() - 1].mat);
        }
        let mut v = vec![0u8; SC3].into_boxed_slice();
        for y in 0..SC {
            let wy = (y0 + y) as f32 * vs + vs * 0.5;
            for (j, (wx, wz, c)) in cols.iter().enumerate() {
                v[(y * SC * SC) as usize + j] = self.terrain.mat_below(c, *wx, *wz, c.h - wy);
            }
        }
        Chunk::compact(v)
    }

    /// The chunk at `k` (edited copy or freshly generated).
    pub fn chunk(&self, k: Key) -> Chunk {
        match self.edited.get(&k) {
            Some(c) => c.clone(),
            None => self.generate(k),
        }
    }

    /// Material of global cell (x, y, z).
    pub fn cell(&self, x: i32, y: i32, z: i32) -> u8 {
        let k = Self::key_of(x, y, z);
        match self.edited.get(&k) {
            Some(c) => c.get(x - k.0 * SC, y - k.1 * SC, z - k.2 * SC),
            None => self.terrain.cell(x, y, z),
        }
    }

    /// Bytes held by edited chunks.
    pub fn edited_bytes(&self) -> usize {
        self.edited.values().map(|c| c.bytes()).sum()
    }

    /// Fill the dense active window from the store, with its cell (0, 0, 0) at global cell `o`. Clears damage state
    /// (crack, burn, sheet owner) and marks every render chunk for remeshing. Shade uses global coordinates, so a
    /// wall looks the same wherever the window sits.
    pub fn load_window(&self, w: &mut World, o: (i32, i32, i32)) {
        let p = self.prepare(o, o, true)();
        p.write_whole(w);
    }

    /// Fill window cells `lo..hi` (window coordinates, exclusive hi) from the store, the window's cell (0, 0, 0) at
    /// global cell `o`. Clears damage state in the box. Does not touch dirty flags or the edit log.
    pub fn load_box(&self, w: &mut World, o: (i32, i32, i32), lo: (i32, i32, i32), hi: (i32, i32, i32)) {
        let sl = self.view_for(o, &[(lo, hi)]).slab(o, lo, hi, threads());
        sl.write(&mut w.mat, &mut w.shade, &mut [&mut w.crack, &mut w.burn, &mut w.owner]);
    }

    /// Move the window from global origin `o` to `n` in place: cells both windows share are copied (with their
    /// damage state), only the newly exposed slabs are generated. The caller saved the window first. Returns false
    /// (and does nothing) when the windows do not overlap; use `load_window` then. (The game streams the same work
    /// over several frames: `Game::stream_window`.)
    pub fn shift_window(&self, w: &mut World, o: (i32, i32, i32), n: (i32, i32, i32)) -> bool {
        use world::{NX, NY, NZ};
        let d = (n.0 - o.0, n.1 - o.1, n.2 - o.2);
        if d.0.abs() >= NX || d.1.abs() >= NY || d.2.abs() >= NZ {
            return false;
        }
        let p = self.prepare(o, n, false)();
        w.shift_cells(d);
        w.shade_origin = n;
        for sl in &p.slabs {
            sl.write(&mut w.mat, &mut w.shade, &mut [&mut w.crack, &mut w.burn, &mut w.owner]);
        }
        p.write_floor(&mut w.floor);
        w.clear_edits();
        w.stab_boxes.clear();
        true
    }

    /// The store chunks a set of window boxes (and the floor layer under the window) need, as an owned view a worker
    /// thread can generate from: the shared terrain plus copies of the edited chunks among them.
    fn view_for(&self, o: (i32, i32, i32), boxes: &[((i32, i32, i32), (i32, i32, i32))]) -> Store {
        let mut edited = HashMap::new();
        if !self.edited.is_empty() {
            for &(lo, hi) in boxes {
                if lo.0 >= hi.0 || lo.1 >= hi.1 || lo.2 >= hi.2 {
                    continue;
                }
                // one layer lower too: the floor under the window
                let a = Self::key_of(o.0 + lo.0, o.1 + lo.1 - 1, o.2 + lo.2);
                let b = Self::key_of(o.0 + hi.0 - 1, o.1 + hi.1 - 1, o.2 + hi.2 - 1);
                for (k, c) in &self.edited {
                    if (a.0..=b.0).contains(&k.0) && (a.1..=b.1).contains(&k.1) && (a.2..=b.2).contains(&k.2) {
                        edited.insert(*k, c.clone());
                    }
                }
            }
        }
        Store { terrain: self.terrain.clone(), edited, saved: Vec::new(), marks: self.marks.clone() }
    }

    /// Plan the window move from origin `o` to `n` (or a whole load at `n` when `whole`, or when they do not
    /// overlap) and return the generation work as a job that owns everything it needs: run it on a worker thread
    /// (it never touches the shared pool, which the frame needs) or call it directly.
    pub fn prepare(&self, o: (i32, i32, i32), n: (i32, i32, i32), whole: bool) -> impl FnOnce() -> Prepared + Send + 'static {
        use world::{NX, NY, NZ};
        let d = (n.0 - o.0, n.1 - o.1, n.2 - o.2);
        let whole = whole || d.0.abs() >= NX || d.1.abs() >= NY || d.2.abs() >= NZ;
        let boxes: Vec<((i32, i32, i32), (i32, i32, i32))> = if whole {
            vec![((0, 0, 0), (NX, NY, NZ))]
        } else {
            // the slabs the old window did not cover: x slab, then z over the rest of x, then y over the rest
            let span = |dd: i32, nn: i32| if dd > 0 { (nn - dd, nn) } else { (0, -dd) };
            let keep = |dd: i32, nn: i32| if dd > 0 { (0, nn - dd) } else { (-dd, nn) };
            let (sx, kx) = (span(d.0, NX), keep(d.0, NX));
            let (sz, kz) = (span(d.2, NZ), keep(d.2, NZ));
            let sy = span(d.1, NY);
            vec![((sx.0, 0, 0), (sx.1, NY, NZ)), ((kx.0, 0, sz.0), (kx.1, NY, sz.1)), ((kx.0, sy.0, kz.0), (kx.1, sy.1, kz.1))]
        };
        // floor columns to (re)compute: all of them after a vertical move or a whole load, else the new x/z slabs
        let floor_boxes: Vec<((i32, i32, i32), (i32, i32, i32))> = if whole || d.1 != 0 { vec![boxes[0]] } else { boxes[..2].to_vec() };
        let floor_all = whole || d.1 != 0;
        let view = self.view_for(n, &boxes);
        move || {
            let th = threads().min(4);
            let slabs: Vec<Slab> = boxes.iter().filter(|(lo, hi)| lo.0 < hi.0 && lo.1 < hi.1 && lo.2 < hi.2).map(|&(lo, hi)| view.slab(n, lo, hi, th)).collect();
            let mut floor = vec![KEEP; (NX * NZ) as usize];
            let cols: Vec<(i32, i32)> = if floor_all {
                (0..NZ).flat_map(|z| (0..NX).map(move |x| (x, z))).collect()
            } else {
                let mut v = Vec::new();
                for &(lo, hi) in &floor_boxes {
                    for z in lo.2..hi.2 {
                        for x in lo.0..hi.0 {
                            v.push((x, z));
                        }
                    }
                }
                v
            };
            let per = cols.len().div_ceil(th).max(1);
            let vals: Vec<Vec<u8>> = std::thread::scope(|s| {
                let hs: Vec<_> = cols.chunks(per).map(|part| s.spawn(|| part.iter().map(|&(x, z)| view.cell(n.0 + x, n.1 - 1, n.2 + z)).collect::<Vec<u8>>())).collect();
                hs.into_iter().map(|h| h.join().expect("floor worker")).collect()
            });
            for ((x, z), m) in cols.iter().zip(vals.into_iter().flatten()) {
                floor[(x + NX * z) as usize] = m;
            }
            Prepared { from: o, to: n, whole, slabs, floor }
        }
    }

    /// Generate the cells of window box `lo..hi` (window origin `o`) with `th` threads of its own.
    fn slab(&self, o: (i32, i32, i32), lo: (i32, i32, i32), hi: (i32, i32, i32), th: usize) -> Slab {
        let a = Self::key_of(o.0 + lo.0, o.1 + lo.1, o.2 + lo.2);
        let b = Self::key_of(o.0 + hi.0 - 1, o.1 + hi.1 - 1, o.2 + hi.2 - 1);
        let mut keys = Vec::new();
        for ky in a.1..=b.1 {
            for kz in a.2..=b.2 {
                for kx in a.0..=b.0 {
                    keys.push((kx, ky, kz));
                }
            }
        }
        let per = keys.len().div_ceil(th.max(1)).max(1);
        let chunks: Vec<Chunk> = std::thread::scope(|s| {
            let hs: Vec<_> = keys.chunks(per).map(|part| s.spawn(|| part.iter().map(|&k| self.chunk(k)).collect::<Vec<Chunk>>())).collect();
            hs.into_iter().flat_map(|h| h.join().expect("chunk worker")).collect()
        });
        let (nkx, nkz) = ((b.0 - a.0 + 1) as usize, (b.2 - a.2 + 1) as usize);
        let chunk_at = |gx: i32, gy: i32, gz: i32| -> &Chunk {
            let k = Self::key_of(gx, gy, gz);
            &chunks[(k.0 - a.0) as usize + nkx * ((k.2 - a.2) as usize + nkz * (k.1 - a.1) as usize)]
        };
        let (sx, sy, sz) = ((hi.0 - lo.0) as usize, (hi.1 - lo.1) as usize, (hi.2 - lo.2) as usize);
        let mut mat = vec![0u8; sx * sy * sz];
        let mut shade = vec![0u8; sx * sy * sz];
        let layer = sx * sz;
        let per_l = sy.div_ceil(th.max(1)).max(1);
        std::thread::scope(|s| {
            for (ci, (mp, sp)) in mat.chunks_mut(layer * per_l).zip(shade.chunks_mut(layer * per_l)).enumerate() {
                let chunk_at = &chunk_at;
                s.spawn(move || {
                    for (l, (ml, sl)) in mp.chunks_mut(layer).zip(sp.chunks_mut(layer)).enumerate() {
                        let y = lo.1 + (ci * per_l + l) as i32;
                        let gy = o.1 + y;
                        for z in lo.2..hi.2 {
                            let gz = o.2 + z;
                            let row = (z - lo.2) as usize * sx;
                            let mut x = lo.0;
                            while x < hi.0 {
                                let gx = o.0 + x;
                                let c = chunk_at(gx, gy, gz);
                                let (lx0, ly, lz) = (gx.rem_euclid(SC), gy.rem_euclid(SC), gz.rem_euclid(SC));
                                let run = (SC - lx0).min(hi.0 - x);
                                for k in 0..run {
                                    let m = c.get(lx0 + k, ly, lz);
                                    let i = row + (x - lo.0 + k) as usize;
                                    ml[i] = m;
                                    sl[i] = if m != 0 { shade_for(m, gx + k, gy, gz) } else { 0 };
                                }
                                x += run;
                            }
                        }
                    }
                });
            }
        });
        Slab { lo, hi, mat, shade }
    }

    /// Write the window's edited render chunks back into the store (window cell (0,0,0) = global cell `o`).
    /// Returns how many store chunks changed.
    pub fn save_window(&mut self, w: &mut World, o: (i32, i32, i32)) -> usize {
        use world::{idx, CS, CX, CZ, CHUNKS};
        let mut keys: Vec<Key> = Vec::new();
        for ci in 0..CHUNKS {
            if !w.is_edited(ci) {
                continue;
            }
            let i = ci as i32;
            let (cx, cz, cy) = (i % CX, (i / CX) % CZ, i / (CX * CZ));
            let (gx, gy, gz) = (o.0 + cx * CS, o.1 + cy * CS, o.2 + cz * CS);
            // the store chunks this render chunk overlaps (one when the window origin is store-aligned)
            let a = Self::key_of(gx, gy, gz);
            let b = Self::key_of(gx + CS - 1, gy + CS - 1, gz + CS - 1);
            for ky in a.1..=b.1 {
                for kz in a.2..=b.2 {
                    for kx in a.0..=b.0 {
                        if !keys.contains(&(kx, ky, kz)) {
                            keys.push((kx, ky, kz));
                        }
                    }
                }
            }
        }
        let (nx, ny, nz) = (world::NX, world::NY, world::NZ);
        let mut changed = 0;
        for k in keys {
            let base = self.chunk(k);
            let mut v: Box<[u8]> = base.to_vec();
            let base_copy = base;
            for ly in 0..SC {
                let y = k.1 * SC + ly - o.1;
                if y < 0 || y >= ny {
                    continue;
                }
                for lz in 0..SC {
                    let z = k.2 * SC + lz - o.2;
                    if z < 0 || z >= nz {
                        continue;
                    }
                    for lx in 0..SC {
                        let x = k.0 * SC + lx - o.0;
                        if x < 0 || x >= nx {
                            continue;
                        }
                        v[(lx + SC * (lz + SC * ly)) as usize] = w.mat[idx(x, y, z)];
                    }
                }
            }
            let c = Chunk::compact(v);
            // written through already (`write_through`): nothing to do
            let unchanged = match (&c, &base_copy) {
                (Chunk::Uniform(a), Chunk::Uniform(b)) => a == b,
                (Chunk::Dense(a), Chunk::Dense(b)) => a[..] == b[..],
                _ => false,
            };
            if unchanged {
                continue;
            }
            // identical to what the terrain makes: drop the stored copy instead of keeping it
            let gen = self.generate(k);
            let same = match (&c, &gen) {
                (Chunk::Uniform(a), Chunk::Uniform(b)) => a == b,
                (Chunk::Dense(a), Chunk::Dense(b)) => a == b,
                _ => false,
            };
            if same {
                self.edited.remove(&k);
            } else {
                self.edited.insert(k, c);
            }
            changed += 1;
            if !self.saved.contains(&k) {
                self.saved.push(k);
            }
        }
        w.clear_edits();
        changed
    }

    /// Read stored cells over the global cell box `lo..hi`: `f(x, y, z, m)` for each (chunk by chunk, no copies of
    /// edited chunks; untouched ones are generated).
    pub fn read_box(&self, lo: [i32; 3], hi: [i32; 3], mut f: impl FnMut(i32, i32, i32, u8)) {
        if (0..3).any(|a| hi[a] <= lo[a]) {
            return;
        }
        let (a, b) = (Self::key_of(lo[0], lo[1], lo[2]), Self::key_of(hi[0] - 1, hi[1] - 1, hi[2] - 1));
        for ky in a.1..=b.1 {
            for kz in a.2..=b.2 {
                for kx in a.0..=b.0 {
                    let k = (kx, ky, kz);
                    let o = [kx * SC, ky * SC, kz * SC];
                    let gen;
                    let c = match self.edited.get(&k) {
                        Some(c) => c,
                        None => {
                            gen = self.generate(k);
                            &gen
                        }
                    };
                    for y in lo[1].max(o[1])..hi[1].min(o[1] + SC) {
                        for z in lo[2].max(o[2])..hi[2].min(o[2] + SC) {
                            for x in lo[0].max(o[0])..hi[0].min(o[0] + SC) {
                                f(x, y, z, c.get(x - o[0], y - o[1], z - o[2]));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Write the window's render chunks `list` through to the store now (window cell (0,0,0) = global cell `o`):
    /// material, burn and crack, so everything drawn from the store sees an edit the frame it happens. Returns the
    /// store chunks whose material changed (also queued in `saved`, for the far LOD).
    pub fn write_through(&mut self, w: &World, o: (i32, i32, i32), list: &[usize]) -> Vec<Key> {
        use world::{idx, CS, CX, CZ};
        let mut out: Vec<Key> = Vec::new();
        for &ci in list {
            let i = ci as i32;
            let (cx, cz, cy) = (i % CX, (i / CX) % CZ, i / (CX * CZ));
            let g0 = (o.0 + cx * CS, o.1 + cy * CS, o.2 + cz * CS);
            let (a, b) = (Self::key_of(g0.0, g0.1, g0.2), Self::key_of(g0.0 + CS - 1, g0.1 + CS - 1, g0.2 + CS - 1));
            // material can only differ where the edit log says the window changed it (else it is as loaded)
            let mat_edit = w.is_edited(ci);
            for ky in a.1..=b.1 {
                for kz in a.2..=b.2 {
                    for kx in a.0..=b.0 {
                        let k = (kx, ky, kz);
                        let ko = [kx * SC, ky * SC, kz * SC];
                        // the part of this render chunk inside store chunk k, in global cells
                        let lo = [g0.0.max(ko[0]), g0.1.max(ko[1]), g0.2.max(ko[2])];
                        let hi = [(g0.0 + CS).min(ko[0] + SC), (g0.1 + CS).min(ko[1] + SC), (g0.2 + CS).min(ko[2] + SC)];
                        let cur = if mat_edit { self.chunk(k) } else { Chunk::Uniform(0) };
                        let mk = self.marks.get(&k);
                        let mut diff_m = false;
                        let mut diff_k = false;
                        for y in lo[1]..hi[1] {
                            for z in lo[2]..hi[2] {
                                for x in lo[0]..hi[0] {
                                    let wi = idx(x - o.0, y - o.1, z - o.2);
                                    let li = ((x - ko[0]) + SC * ((z - ko[2]) + SC * (y - ko[1]))) as usize;
                                    diff_m |= mat_edit && cur.get(x - ko[0], y - ko[1], z - ko[2]) != w.mat[wi];
                                    let (c0, b0) = mk.map_or((0, 0), |m| (m.crack[li], m.burn[li]));
                                    diff_k |= c0 != w.crack[wi] || b0 != w.burn[wi];
                                }
                            }
                        }
                        if diff_m {
                            let mut v = cur.to_vec();
                            for y in lo[1]..hi[1] {
                                for z in lo[2]..hi[2] {
                                    for x in lo[0]..hi[0] {
                                        v[((x - ko[0]) + SC * ((z - ko[2]) + SC * (y - ko[1]))) as usize] = w.mat[idx(x - o.0, y - o.1, z - o.2)];
                                    }
                                }
                            }
                            self.edited.insert(k, Chunk::compact(v));
                        }
                        if diff_k {
                            let (mut cr, mut bu) = match self.marks.get(&k) {
                                Some(m) => (m.crack.to_vec(), m.burn.to_vec()),
                                None => (vec![0u8; SC3], vec![0u8; SC3]),
                            };
                            for y in lo[1]..hi[1] {
                                for z in lo[2]..hi[2] {
                                    for x in lo[0]..hi[0] {
                                        let wi = idx(x - o.0, y - o.1, z - o.2);
                                        let li = ((x - ko[0]) + SC * ((z - ko[2]) + SC * (y - ko[1]))) as usize;
                                        cr[li] = w.crack[wi];
                                        bu[li] = w.burn[wi];
                                    }
                                }
                            }
                            if cr.iter().all(|&v| v == 0) && bu.iter().all(|&v| v == 0) {
                                self.marks.remove(&k);
                            } else {
                                self.marks.insert(k, Marks { crack: Arc::from(cr), burn: Arc::from(bu) });
                            }
                        }
                        if diff_m && !out.contains(&k) {
                            out.push(k);
                            if !self.saved.contains(&k) {
                                self.saved.push(k);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Put the store's burn and crack marks back into the window (after it loaded or moved: its slabs carry
    /// material only).
    pub fn apply_marks(&self, w: &mut World, o: (i32, i32, i32)) {
        use world::{idx, NX, NY, NZ};
        for (k, m) in &self.marks {
            let ko = [k.0 * SC - o.0, k.1 * SC - o.1, k.2 * SC - o.2];
            if ko[0] >= NX || ko[1] >= NY || ko[2] >= NZ || ko[0] + SC <= 0 || ko[1] + SC <= 0 || ko[2] + SC <= 0 {
                continue;
            }
            for y in ko[1].max(0)..(ko[1] + SC).min(NY) {
                for z in ko[2].max(0)..(ko[2] + SC).min(NZ) {
                    for x in ko[0].max(0)..(ko[0] + SC).min(NX) {
                        let li = ((x - ko[0]) + SC * ((z - ko[2]) + SC * (y - ko[1]))) as usize;
                        let wi = idx(x, y, z);
                        w.crack[wi] = m.crack[li];
                        w.burn[wi] = m.burn[li];
                    }
                }
            }
        }
    }

    /// Edit stored cells directly, without the window (a far blast): `f(x, y, z, m)` returns each cell's new
    /// material over the global cell box `lo..hi`. Changed chunks are kept and
    /// queued in `saved`, so the far LOD and far terrain redraw them. Returns how many cells changed.
    pub fn edit_box(&mut self, lo: [i32; 3], hi: [i32; 3], mut f: impl FnMut(i32, i32, i32, u8) -> u8) -> usize {
        if (0..3).any(|a| hi[a] <= lo[a]) {
            return 0;
        }
        let (a, b) = (Self::key_of(lo[0], lo[1], lo[2]), Self::key_of(hi[0] - 1, hi[1] - 1, hi[2] - 1));
        let mut n = 0;
        for ky in a.1..=b.1 {
            for kz in a.2..=b.2 {
                for kx in a.0..=b.0 {
                    let k = (kx, ky, kz);
                    let o = [kx * SC, ky * SC, kz * SC];
                    let mut v: Box<[u8]> = self.chunk(k).to_vec();
                    let mut changed = 0;
                    for y in lo[1].max(o[1])..hi[1].min(o[1] + SC) {
                        for z in lo[2].max(o[2])..hi[2].min(o[2] + SC) {
                            for x in lo[0].max(o[0])..hi[0].min(o[0] + SC) {
                                let i = ((x - o[0]) + SC * ((z - o[2]) + SC * (y - o[1]))) as usize;
                                let m = f(x, y, z, v[i]);
                                if m != v[i] {
                                    v[i] = m;
                                    changed += 1;
                                }
                            }
                        }
                    }
                    if changed == 0 {
                        continue;
                    }
                    n += changed;
                    // kept even if it happens to match the terrain again (rare; skips generating it twice)
                    self.edited.insert(k, Chunk::compact(v));
                    if !self.saved.contains(&k) {
                        self.saved.push(k);
                    }
                }
            }
        }
        n
    }
}
