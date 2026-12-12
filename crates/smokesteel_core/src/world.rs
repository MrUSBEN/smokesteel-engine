//! The voxel world: a dense grid of 5 cm cells with per-voxel material, shade, crack, burn and sheet owner.
//! Dense grids are fine for the 24 x 25.6 m test room (19.7 M cells, ~98 MB). Larger levels move to sparse chunks
//! (see docs/ENGINE-SPEC.md, `[voxel]`).

use crate::material::{self, id};

/// Voxel edge in metres.
pub const VS: f32 = 0.05;
pub const NX: i32 = 480;
pub const NY: i32 = 80;
pub const NZ: i32 = 512;
pub const N: usize = (NX * NY * NZ) as usize;
/// Floor thickness in cells (bedrock), top of floor at y = 0.2 m.
pub const FLOOR: i32 = 4;
/// Height of the bedrock perimeter wall in cells.
pub const WALL_H: i32 = 60;
/// Render chunk edge in cells; edits mark chunks dirty so the app remeshes only those.
pub const CS: i32 = 16;
pub const CX: i32 = NX / CS;
pub const CY: i32 = NY / CS;
pub const CZ: i32 = NZ / CS;
pub const CHUNKS: usize = (CX * CY * CZ) as usize;
#[inline]
pub fn chunk_index(cx: i32, cy: i32, cz: i32) -> usize {
    (cx + CX * (cz + CZ * cy)) as usize
}

#[inline]
pub fn idx(x: i32, y: i32, z: i32) -> usize {
    (x + NX * (z + NZ * y)) as usize
}
#[inline]
pub fn in_bounds(x: i32, y: i32, z: i32) -> bool {
    x >= 0 && y >= 0 && z >= 0 && x < NX && y < NY && z < NZ
}
#[inline]
pub fn xyz(i: usize) -> (i32, i32, i32) {
    let i = i as i32;
    let y = i / (NX * NZ);
    let r = i - y * NX * NZ;
    let z = r / NX;
    (r - z * NX, y, z)
}

/// Deterministic per-cell hash in 0..1 (bit-identical to the prototype's `hash`).
pub fn hash(x: i32, y: i32, z: i32) -> f32 {
    let mut h = x.wrapping_mul(374761393).wrapping_add(y.wrapping_mul(668265263)).wrapping_add(z.wrapping_mul(1440662683));
    h = (h ^ ((h as u32) >> 13) as i32).wrapping_mul(1274126177);
    let u = h as u32;
    (u ^ (u >> 16)) as f32 / 4294967296.0
}

/// Per-voxel colour variation from the material's `Pattern` (brick courses and mortar, planks, panel seams,
/// metal mottling, cut blocks).
pub fn shade_for(m: u8, x: i32, y: i32, z: i32) -> u8 {
    use material::Pattern::*;
    let r = hash(x, y, z);
    let v = match material::material(m).pattern {
        Noise { base, var } => base as f32 + r * var as f32,
        Courses { h, len, .. } => {
            let c = y.div_euclid(h);
            let u = x + z + (c & 1) * (len / 2);
            if y.rem_euclid(h) == h - 1 || u.rem_euclid(len) == len - 1 {
                10.0 + r * 20.0
            } else {
                70.0 + hash(u.div_euclid(len), c, 5) * 120.0 + r * 35.0
            }
        }
        Planks { h, len } => 60.0 + hash(y.div_euclid(h), (x + z).div_euclid(len), 3) * 130.0 + r * 35.0,
        Panels { grid } => {
            if x % grid == 0 || y % grid == 0 || z % grid == 0 {
                60.0
            } else {
                150.0 + r * 45.0
            }
        }
        Mottle { shift } => 120.0 + hash(x >> shift, y >> shift, z >> shift) * 60.0 + r * 45.0,
        Blocks { size, .. } => {
            // running bond on the rows so the blocks read as laid, not a grid
            let row = y.div_euclid(size);
            let off = (row & 1) * (size / 2);
            let (bx, bz) = ((x + off).div_euclid(size), (z + off).div_euclid(size));
            if y.rem_euclid(size) == size - 1 || (x + off).rem_euclid(size) == size - 1 || (z + off).rem_euclid(size) == size - 1 {
                12.0 + r * 18.0
            } else {
                90.0 + hash(bx, row, bz) * 90.0 + r * 30.0
            }
        }
        Pores { size } => {
            // a pore where a jittered point of a coarse lattice falls in this cell's neighbourhood
            let (cx, cy, cz) = (x.div_euclid(size), y.div_euclid(size), z.div_euclid(size));
            if hash(cx, cy, cz + 11) < 0.55 && hash(x, y + 7, z) < 0.45 {
                14.0 + r * 16.0
            } else {
                95.0 + hash(cx, cy, cz) * 80.0 + r * 50.0
            }
        }
    };
    v as u8
}

pub struct World {
    pub mat: Vec<u8>,
    pub shade: Vec<u8>,
    /// Crack level 0..3 (visual damage, see docs `[wear]`).
    pub crack: Vec<u8>,
    /// Burn/soot level 0..15.
    pub burn: Vec<u8>,
    /// Owning sheet id (0 = none), see `sheet`.
    pub owner: Vec<u8>,
    /// Chunks whose mesh is stale (flag per chunk plus a list without duplicates).
    dirty_flag: Vec<bool>,
    /// Cells loose bodies fill this frame, as fluids see them (a crate holds water, a ball displaces it). Only the
    /// fluid solver reads it (`fsolid`); everything else collides with bodies its own way.
    pub fmask: Vec<u8>,
    fmask_list: Vec<u32>,
    dirty: Vec<usize>,
    /// Edit log (multiplayer-ready rule, `[netplan]`): chunks changed since the level loaded (`edited_flag`) and
    /// chunks changed since a consumer last took them (`edits`). Saves, streaming, region LOD and the network read
    /// these; the renderer's `dirty` list is separate.
    edited_flag: Vec<bool>,
    edits: Vec<usize>,
    edits_flag: Vec<bool>,
    /// Box (x0, x1, z0, z1) of cells edited since the last stability run.
    /// Column boxes (x0, x1, z0, z1) whose support must be recomputed; edits close together share a box, scattered
    /// ones keep their own (one box around a whole blast spray would recompute the whole level).
    pub stab_boxes: Vec<[i32; 4]>,
    /// Grain cells (sand) that may move: next to a cell that was just emptied, or just placed.
    pub grain_wake: Vec<u32>,
    /// A cell index outside the window was passed to `clear_cell` (a bug upstream): the first caller and index,
    /// logged by `Game::step` instead of crashing.
    pub bad_cell: Option<(&'static std::panic::Location<'static>, usize)>,
    /// Global cell of window cell (0, 0, 0): patterns (`shade_for`) use global coordinates, so a wall looks the same
    /// wherever a big world's window sits. Zero in the test room.
    pub shade_origin: (i32, i32, i32),
    /// Material just under the window floor per column (`x + NX * z`): what the window's bottom faces show when you
    /// dig down to it (big worlds). Bedrock in the test room.
    pub floor: Vec<u8>,
    /// Chunks changed while a window move is being prepared (`start_tracking`), copied again at the swap.
    touched_flag: Vec<bool>,
    touched: Vec<usize>,
    tracking: bool,
    touched_all: bool,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    pub fn new() -> Self {
        World {
            mat: vec![0; N],
            shade: vec![0; N],
            crack: vec![0; N],
            burn: vec![0; N],
            owner: vec![0; N],
            dirty_flag: vec![false; CHUNKS],
            edited_flag: vec![false; CHUNKS],
            edits: Vec::new(),
            edits_flag: vec![false; CHUNKS],
            fmask: vec![0; N],
            fmask_list: Vec::new(),
            dirty: Vec::new(),
            stab_boxes: Vec::new(),
            grain_wake: Vec::new(),
            bad_cell: None,
            shade_origin: (0, 0, 0),
            floor: vec![id::BEDROCK; (NX * NZ) as usize],
            touched_flag: vec![false; CHUNKS],
            touched: Vec::new(),
            tracking: false,
            touched_all: false,
        }
    }
    /// Mark the chunk of a cell (and neighbouring chunks when it sits on a chunk border) for remeshing.
    pub fn mark_dirty(&mut self, x: i32, y: i32, z: i32) {
        let axis = |v: i32, n: i32| -> [i32; 2] {
            let a = v.div_euclid(CS);
            if v % CS == 0 && v > 0 {
                [a, a - 1]
            } else if v % CS == CS - 1 && v < n - 1 {
                [a, a + 1]
            } else {
                [a, a]
            }
        };
        let (xs, ys, zs) = (axis(x, NX), axis(y, NY), axis(z, NZ));
        for &a in &xs {
            for &b in &ys {
                for &c in &zs {
                    if a < 0 || b < 0 || c < 0 || a >= CX || b >= CY || c >= CZ {
                        continue;
                    }
                    let ci = chunk_index(a, b, c);
                    if !self.dirty_flag[ci] {
                        self.dirty_flag[ci] = true;
                        self.dirty.push(ci);
                    }
                    self.edited_flag[ci] = true;
                    if self.tracking && !self.touched_flag[ci] {
                        self.touched_flag[ci] = true;
                        self.touched.push(ci);
                    }
                    if !self.edits_flag[ci] {
                        self.edits_flag[ci] = true;
                        self.edits.push(ci);
                    }
                }
            }
        }
    }
    /// Grow the box that the next stability run must cover.
    pub fn mark_stab(&mut self, x: i32, z: i32) {
        const JOIN: i32 = 16;
        for b in &mut self.stab_boxes {
            if x >= b[0] - JOIN && x <= b[1] + JOIN && z >= b[2] - JOIN && z <= b[3] + JOIN {
                b[0] = b[0].min(x);
                b[1] = b[1].max(x);
                b[2] = b[2].min(z);
                b[3] = b[3].max(z);
                return;
            }
        }
        self.stab_boxes.push([x, x, z, z]);
    }
    /// Take the list of chunks to remesh.
    pub fn take_dirty(&mut self) -> Vec<usize> {
        for &c in &self.dirty {
            self.dirty_flag[c] = false;
        }
        std::mem::take(&mut self.dirty)
    }
    /// Mark every render chunk for remeshing (after the window was refilled).
    pub fn mark_all_dirty(&mut self) {
        if self.tracking {
            self.touched_all = true;
        }
        for ci in 0..CHUNKS {
            if !self.dirty_flag[ci] {
                self.dirty_flag[ci] = true;
                self.dirty.push(ci);
            }
        }
    }
    /// The window moved by `d` cells (big worlds): cell (x, y, z) now holds what was at (x + d). Cells the old
    /// window did not cover are left as they were, for the caller to fill. Per-frame scratch (body mask, grain wake,
    /// support boxes) is cleared.
    pub fn shift_cells(&mut self, d: (i32, i32, i32)) {
        for a in [&mut self.mat, &mut self.shade, &mut self.crack, &mut self.burn, &mut self.owner] {
            shift_grid(a, d);
        }
        self.shifted(d);
    }
    /// Indices of every cell whose material passes `want` (in index order). Layers are scanned in parallel on the
    /// pool: systems that look for their sources (radiation, electricity) rescan after a level load or window move.
    pub fn find_cells(&self, want: impl Fn(u8) -> bool + Sync) -> Vec<usize> {
        let lut: [bool; 256] = std::array::from_fn(|m| want(m as u8));
        if !lut.iter().any(|&b| b) {
            return Vec::new();
        }
        let layer = (NX * NZ) as usize;
        let parts: Vec<std::sync::Mutex<Vec<usize>>> = (0..NY).map(|_| std::sync::Mutex::new(Vec::new())).collect();
        crate::pool::Pool::get().run(NY as usize, &|y| {
            let base = y * layer;
            let v: Vec<usize> = self.mat[base..base + layer].iter().enumerate().filter(|(_, &m)| lut[m as usize]).map(|(i, _)| base + i).collect();
            *parts[y].lock().unwrap() = v;
        });
        parts.into_iter().flat_map(|p| p.into_inner().unwrap()).collect()
    }
    /// Start recording which chunks change (a window move is being prepared from a copy of the cells).
    pub fn start_tracking(&mut self) {
        for &c in &self.touched {
            self.touched_flag[c] = false;
        }
        self.touched.clear();
        self.tracking = true;
        self.touched_all = false;
    }
    /// Stop recording; the chunks changed since `start_tracking` (None: all of them).
    pub fn take_touched(&mut self) -> Option<Vec<usize>> {
        self.tracking = false;
        for &c in &self.touched {
            self.touched_flag[c] = false;
        }
        let t = std::mem::take(&mut self.touched);
        if std::mem::take(&mut self.touched_all) {
            None
        } else {
            Some(t)
        }
    }
    /// The cell arrays, for a window move to swap in prepared copies.
    pub fn cell_arrays(&mut self) -> [&mut Vec<u8>; 5] {
        [&mut self.mat, &mut self.shade, &mut self.crack, &mut self.burn, &mut self.owner]
    }
    /// Everything but the cell arrays after the window moved by `d` (the arrays were shifted or swapped already).
    pub fn shifted(&mut self, d: (i32, i32, i32)) {
        // floor values move with the columns (new columns are filled by the caller)
        if d.0 != 0 || d.2 != 0 {
            self.floor = shift_floor(&self.floor, d);
        }
        // pending support boxes follow the cells
        let mut boxes = std::mem::take(&mut self.stab_boxes);
        boxes.retain_mut(|b| {
            *b = [(b[0] - d.0).max(0), (b[1] - d.0).min(NX - 1), (b[2] - d.2).max(0), (b[3] - d.2).min(NZ - 1)];
            b[0] <= b[1] && b[2] <= b[3]
        });
        self.stab_boxes = boxes;
        self.fmask.iter_mut().for_each(|v| *v = 0);
        self.fmask_list.clear();
        self.grain_wake.clear();
        // remesh list: when the move is whole render chunks, keep the stale chunks (re-indexed) and add the new
        // slab plus the one-chunk seam where the old window edge now meets new ground; the renderer moves the rest
        if d.0 % CS != 0 || d.1 % CS != 0 || d.2 % CS != 0 {
            self.mark_all_dirty();
            return;
        }
        let dc = [d.0 / CS, d.1 / CS, d.2 / CS];
        let dims = [CX, CY, CZ];
        let coords = |ci: usize| {
            let i = ci as i32;
            [i % CX, i / (CX * CZ), (i / CX) % CZ]
        };
        let old = self.take_dirty();
        for ci in old {
            let c = coords(ci);
            let n = [c[0] - dc[0], c[1] - dc[1], c[2] - dc[2]];
            if (0..3).all(|a| n[a] >= 0 && n[a] < dims[a]) {
                let ni = chunk_index(n[0], n[1], n[2]);
                if !self.dirty_flag[ni] {
                    self.dirty_flag[ni] = true;
                    self.dirty.push(ni);
                }
            }
        }
        for ni in 0..CHUNKS {
            let c = coords(ni);
            let src = [c[0] + dc[0], c[1] + dc[1], c[2] + dc[2]];
            let fresh = (0..3).any(|a| src[a] < 0 || src[a] >= dims[a]);
            // the bottom row shows the floor under the window, which changes on a vertical move
            let seam = (0..3).any(|a| (dc[a] > 0 && src[a] == dims[a] - 1) || (dc[a] < 0 && src[a] == 0)) || (dc[1] != 0 && c[1] == 0);
            if (fresh || seam) && !self.dirty_flag[ni] {
                self.dirty_flag[ni] = true;
                self.dirty.push(ni);
            }
        }
    }
    /// Take the chunks changed since the last call (edit log consumers).
    pub fn take_edits(&mut self) -> Vec<usize> {
        for &c in &self.edits {
            self.edits_flag[c] = false;
        }
        std::mem::take(&mut self.edits)
    }
    /// Has this chunk changed since the level loaded?
    pub fn is_edited(&self, chunk: usize) -> bool {
        self.edited_flag[chunk]
    }
    /// How many chunks have changed since the level loaded.
    pub fn edited_count(&self) -> usize {
        self.edited_flag.iter().filter(|&&e| e).count()
    }
    /// Forget the edit log (after building a level: what the level is made of is not an edit).
    pub fn clear_edits(&mut self) {
        self.take_edits();
        self.edited_flag.iter_mut().for_each(|e| *e = false);
    }
    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }
    /// Remove a voxel completely (material, crack, burn, owner) and mark it for remesh and stability.
    #[inline]
    #[track_caller]
    pub fn clear_cell(&mut self, i: usize) {
        if i >= self.mat.len() {
            self.bad_cell.get_or_insert((std::panic::Location::caller(), i));
            return;
        }
        // a grain leaving only matters for support if something that is not a grain rested on it
        let was_grain = self.mat[i] > 1 && crate::material::material(self.mat[i]).class & crate::material::class::GRAIN != 0;
        self.mat[i] = 0;
        self.crack[i] = 0;
        self.burn[i] = 0;
        self.owner[i] = 0;
        let (x, y, z) = xyz(i);
        self.mark_dirty(x, y, z);
        let above = if y + 1 < NY { self.mat[idx(x, y + 1, z)] } else { 0 };
        if !was_grain || (above > 1 && crate::material::material(above).class & crate::material::class::GRAIN == 0) {
            self.mark_stab(x, z);
        }
        // grains above or beside the hole may now fall into it
        for (a, b, c) in [(0, 1, 0), (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
            let (nx, ny, nz) = (x + a, y + b, z + c);
            if in_bounds(nx, ny, nz) {
                let j = idx(nx, ny, nz);
                let m = self.mat[j];
                if m != 0 && material::material(m).class & material::class::GRAIN != 0 {
                    self.grain_wake.push(j as u32);
                }
            }
        }
    }
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        if y < 0 {
            // what lies under the window: bedrock in a room, the stored ground (or air, high up) in a big world
            if x >= 0 && z >= 0 && x < NX && z < NZ {
                self.floor[(x + NX * z) as usize]
            } else {
                id::BEDROCK
            }
        } else if in_bounds(x, y, z) {
            self.mat[idx(x, y, z)]
        } else {
            0
        }
    }
    #[inline]
    pub fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.get(x, y, z) != 0
    }
    /// Solid to fluids: a voxel, or a cell a loose body fills.
    #[inline]
    pub fn fsolid(&self, x: i32, y: i32, z: i32) -> bool {
        self.get(x, y, z) != 0 || (in_bounds(x, y, z) && self.fmask[idx(x, y, z)] != 0)
    }
    /// Forget last frame's body cells.
    pub fn fmask_clear(&mut self) {
        for &i in &self.fmask_list {
            self.fmask[i as usize] = 0;
        }
        self.fmask_list.clear();
    }
    pub fn fmask_set(&mut self, x: i32, y: i32, z: i32) {
        if in_bounds(x, y, z) {
            let i = idx(x, y, z);
            if self.fmask[i] == 0 {
                self.fmask[i] = 1;
                self.fmask_list.push(i as u32);
            }
        }
    }
    /// Place a voxel (material 0 clears it) with its patterned shade.
    pub fn set(&mut self, x: i32, y: i32, z: i32, m: u8) {
        let i = idx(x, y, z);
        self.mat[i] = m;
        let o = self.shade_origin;
        self.shade[i] = if m != 0 { shade_for(m, x + o.0, y + o.1, z + o.2) } else { 0 };
        self.owner[i] = 0;
        self.crack[i] = 0;
        self.burn[i] = 0;
    }
    /// Fill an axis-aligned box `[x0,x1) x [y0,y1) x [z0,z1)`. `f` may pick the material per cell (0 = skip).
    pub fn fill(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, m: u8, f: Option<&dyn Fn(i32, i32, i32) -> u8>) {
        for y in y0..y1 {
            for z in z0..z1 {
                for x in x0..x1 {
                    let v = match f {
                        Some(f) => f(x, y, z),
                        None => m,
                    };
                    if v != 0 {
                        self.set(x, y, z, v);
                    }
                }
            }
        }
    }
    pub fn clear_box(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        for y in y0..y1 {
            for z in z0..z1 {
                for x in x0..x1 {
                    let i = idx(x, y, z);
                    self.mat[i] = 0;
                    self.owner[i] = 0;
                }
            }
        }
    }
    /// Hollow building: walls `t` cells thick (no floor), roof `rt` cells thick of material `rm`.
    /// `f(x,y,z,layer,along_wall)` may override the wall material per cell (0 = leave empty).
    #[allow(clippy::too_many_arguments)]
    pub fn shell(&mut self, x0: i32, z0: i32, x1: i32, z1: i32, y0: i32, y1: i32, t: i32, m: u8, rm: u8, rt: i32, f: Option<&dyn Fn(i32, i32, i32, i32, i32) -> u8>) {
        let g = |x: i32, y: i32, z: i32| -> u8 {
            let lx = (x - x0).min(x1 - 1 - x);
            let lz = (z - z0).min(z1 - 1 - z);
            let l = lx.min(lz);
            if y >= y1 - rt {
                return rm;
            }
            if l >= t {
                return 0;
            }
            match f {
                Some(f) => f(x, y, z, l, if lx <= lz { z } else { x }),
                None => m,
            }
        };
        self.fill(x0, y0, z0, x1, y1, z1, 0, Some(&g));
    }
    /// Total loot value inside a footprint (all heights).
    pub fn loot_value(&self, x0: i32, x1: i32, z0: i32, z1: i32) -> f32 {
        let mut v = 0.0;
        for y in 0..NY {
            for z in z0..z1 {
                for x in x0..x1 {
                    v += material::material(self.mat[idx(x, y, z)]).value;
                }
            }
        }
        v
    }
}

/// Shift a dense window grid in place by `d` cells: cell (x, y, z) takes the value at (x + d) where that lies inside;
/// cells with no source keep their old values (the caller refills them).
/// Copy layers `ys` of a window-sized array shifted by `d` into another (`dst[x] = src[x + d]`); cells with no
/// source are left alone. Layers run in parallel on the pool (call from the main thread only).
pub fn copy_shifted(src: &[u8], dst: &mut [u8], d: (i32, i32, i32), ys: std::ops::Range<i32>) {
    let (x0, x1) = (0.max(-d.0), NX.min(NX - d.0));
    if x0 >= x1 {
        return;
    }
    let len = (x1 - x0) as usize;
    let ptr = dst.as_mut_ptr() as usize;
    let y0 = ys.start;
    crate::pool::Pool::get().run(ys.len(), &|l| {
        let y = y0 + l as i32;
        let sy = y + d.1;
        if sy < 0 || sy >= NY {
            return;
        }
        for z in 0..NZ {
            let sz = z + d.2;
            if sz < 0 || sz >= NZ {
                continue;
            }
            let (s0, d0) = (idx(x0 + d.0, sy, sz), idx(x0, y, z));
            // SAFETY: each job writes only its own layer y of `dst`, which outlives the run
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr().add(s0), (ptr as *mut u8).add(d0), len) };
        }
    });
}

/// Copy one render chunk `ci` of `src` (old window) into `dst` at its place after a move by `d`, where it lands
/// inside the window.
pub fn copy_chunk_shifted(src: &[u8], dst: &mut [u8], d: (i32, i32, i32), ci: usize) {
    let i = ci as i32;
    let (cx, cz, cy) = (i % CX, (i / CX) % CZ, i / (CX * CZ));
    for y in cy * CS..(cy + 1) * CS {
        let ny = y - d.1;
        if ny < 0 || ny >= NY {
            continue;
        }
        for z in cz * CS..(cz + 1) * CS {
            let nz = z - d.2;
            if nz < 0 || nz >= NZ {
                continue;
            }
            for x in cx * CS..(cx + 1) * CS {
                let nx = x - d.0;
                if nx >= 0 && nx < NX {
                    dst[idx(nx, ny, nz)] = src[idx(x, y, z)];
                }
            }
        }
    }
}

pub fn shift_grid<T: Copy>(a: &mut [T], d: (i32, i32, i32)) {
    let (dx, dy, dz) = d;
    let (x0, x1) = (0.max(-dx), NX.min(NX - dx));
    if x0 >= x1 {
        return;
    }
    let len = (x1 - x0) as usize;
    // walk rows so that a row is read before anything overwrites it
    let ys: Vec<i32> = if dy > 0 { (0..NY).collect() } else { (0..NY).rev().collect() };
    let zs: Vec<i32> = if dz > 0 { (0..NZ).collect() } else { (0..NZ).rev().collect() };
    for &y in &ys {
        let sy = y + dy;
        if sy < 0 || sy >= NY {
            continue;
        }
        for &z in &zs {
            let sz = z + dz;
            if sz < 0 || sz >= NZ {
                continue;
            }
            let src = idx(x0 + dx, sy, sz);
            let dst = idx(x0, y, z);
            a.copy_within(src..src + len, dst);
        }
    }
}

/// The floor row after the window moved by `d` cells (columns that came in keep their old value until written).
pub fn shift_floor(src: &[u8], d: (i32, i32, i32)) -> Vec<u8> {
    let mut out = src.to_vec();
    for z in 0..NZ {
        for x in 0..NX {
            let (sx, sz) = (x + d.0, z + d.2);
            if sx >= 0 && sz >= 0 && sx < NX && sz < NZ {
                out[(x + NX * z) as usize] = src[(sx + NX * sz) as usize];
            }
        }
    }
    out
}
