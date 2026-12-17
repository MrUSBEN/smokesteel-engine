//! Coarse blocks of a loose piece (WORLD-REWORK "Round 11 plan": mesh-first solids). A big piece's whole-piece work
//! (mass, centre, inertia, contact samples, fracture) runs on 25 cm blocks (5³ cells) instead of every 5 cm cell:
//! a fallen chimney is ~15k blocks, not ~1.9M cells. The 5 cm cells stay for the look and for local work (carving,
//! char, cracks), which only ever touches a few blocks.
//!
//! Small pieces (under `BLOCKS_FROM` grid cells) keep the exact per-cell path: their cost was never the problem and
//! their contact samples must follow single cells (a tomato is a handful of voxels).

use crate::math::{v3, V3};
use crate::world::VS;

const NB6: [(i32, i32, i32); 6] = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];

/// Cells per block edge (25 cm).
pub const BK: i32 = 5;
/// Pieces whose grid box holds at least this many cells use blocks.
pub const BLOCKS_FROM: usize = 24_000;

/// Fill and filled extent of each block of a piece's grid. Index `x + nx*(z + nz*y)` like the cells.
#[derive(Clone, Debug, Default)]
pub struct Blocks {
    pub nx: i32,
    pub ny: i32,
    pub nz: i32,
    /// Solid cells in the block (0..=125).
    pub fill: Vec<u8>,
    /// Filled cells' extent inside the block (0..=4 per axis, x y z), valid where `fill > 0`.
    pub lo: Vec<[u8; 3]>,
    pub hi: Vec<[u8; 3]>,
}

impl Blocks {
    #[inline]
    pub fn idx(&self, x: i32, y: i32, z: i32) -> usize {
        (x + self.nx * (z + self.nz * y)) as usize
    }
    #[inline]
    pub fn fill_at(&self, x: i32, y: i32, z: i32) -> u8 {
        if x < 0 || y < 0 || z < 0 || x >= self.nx || y >= self.ny || z >= self.nz {
            0
        } else {
            self.fill[self.idx(x, y, z)]
        }
    }
    /// Cells a block can hold (fewer at the grid's far edges), for a grid of `w`×`h`×`d` cells.
    pub fn cap(&self, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32) -> u8 {
        (BK.min(w - x * BK) * BK.min(h - y * BK) * BK.min(d - z * BK)) as u8
    }
    /// Blocks that can hold surface: all but those with nothing solid within one block around them and those buried
    /// (full, with every block around them full). A mesher walks only these.
    pub fn surface_blocks(&self, w: i32, h: i32, d: i32) -> Vec<bool> {
        let mut full = vec![false; self.fill.len()];
        for y in 0..self.ny {
            for z in 0..self.nz {
                for x in 0..self.nx {
                    let i = self.idx(x, y, z);
                    full[i] = self.fill[i] > 0 && self.fill[i] == self.cap(x, y, z, w, h, d);
                }
            }
        }
        let mut out = vec![false; self.fill.len()];
        for y in 0..self.ny {
            for z in 0..self.nz {
                for x in 0..self.nx {
                    let (mut any, mut all) = (false, true);
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            for dx in -1..=1 {
                                let (a, b, c) = (x + dx, y + dy, z + dz);
                                if a < 0 || b < 0 || c < 0 || a >= self.nx || b >= self.ny || c >= self.nz {
                                    all = false;
                                    continue;
                                }
                                let j = self.idx(a, b, c);
                                any |= self.fill[j] > 0;
                                all &= full[j];
                            }
                        }
                    }
                    out[self.idx(x, y, z)] = any && !all;
                }
            }
        }
        out
    }
    pub fn solid_blocks(&self) -> usize {
        self.fill.iter().filter(|&&f| f > 0).count()
    }
}

/// One pass over a piece's material grid: cell count, coordinate sums (for centre and inertia), cells per material
/// and the block summary.
pub struct Summary {
    pub n: usize,
    /// Sums of cell centres (in cells: x + 0.5) and of their squares, per axis.
    pub s: [f64; 3],
    pub ss: [f64; 3],
    pub mats: [u32; 256],
    pub blocks: Blocks,
}

pub fn summarise(gm: &[u8], w: i32, h: i32, d: i32) -> Summary {
    let (nx, ny, nz) = ((w + BK - 1) / BK, (h + BK - 1) / BK, (d + BK - 1) / BK);
    let nb = (nx * ny * nz) as usize;
    let mut bl = Blocks { nx, ny, nz, fill: vec![0; nb], lo: vec![[4; 3]; nb], hi: vec![[0; 3]; nb] };
    let bxs: Vec<(i32, u8)> = (0..w).map(|x| (x / BK, (x % BK) as u8)).collect();
    // a layer of blocks per task (its own slice of the block arrays and its own sums), summed in order after
    struct Part<'a> {
        fill: &'a mut [u8],
        lo: &'a mut [[u8; 3]],
        hi: &'a mut [[u8; 3]],
        n: usize,
        s: [f64; 3],
        ss: [f64; 3],
        mats: Box<[u32; 256]>,
    }
    let per = (nx * nz) as usize;
    let mut parts: Vec<Part> = bl
        .fill
        .chunks_mut(per)
        .zip(bl.lo.chunks_mut(per))
        .zip(bl.hi.chunks_mut(per))
        .map(|((fill, lo), hi)| Part { fill, lo, hi, n: 0, s: [0.0; 3], ss: [0.0; 3], mats: Box::new([0; 256]) })
        .collect();
    crate::pool::par_each(&mut parts, |by, pt| {
        let by = by as i32;
        for y in by * BK..((by + 1) * BK).min(h) {
            let ly = (y % BK) as u8;
            let yc = y as f64 + 0.5;
            for z in 0..d {
                let (bz, lz) = (z / BK, (z % BK) as u8);
                let zc = z as f64 + 0.5;
                let row = (w * (z + d * y)) as usize;
                let brow = (nx * bz) as usize;
                // per row: count and x sums here, y and z sums once per row
                let (mut rn, mut rx, mut rxx) = (0usize, 0f64, 0f64);
                for x in 0..w {
                    let m = gm[row + x as usize];
                    if m == 0 {
                        continue;
                    }
                    pt.mats[m as usize] += 1;
                    rn += 1;
                    let xc = x as f64 + 0.5;
                    rx += xc;
                    rxx += xc * xc;
                    let (bx, lx) = bxs[x as usize];
                    let bi = brow + bx as usize;
                    pt.fill[bi] += 1;
                    let (lo, hi) = (&mut pt.lo[bi], &mut pt.hi[bi]);
                    lo[0] = lo[0].min(lx);
                    hi[0] = hi[0].max(lx);
                    lo[1] = lo[1].min(ly);
                    hi[1] = hi[1].max(ly);
                    lo[2] = lo[2].min(lz);
                    hi[2] = hi[2].max(lz);
                }
                if rn > 0 {
                    let r = rn as f64;
                    pt.n += rn;
                    pt.s[0] += rx;
                    pt.ss[0] += rxx;
                    pt.s[1] += yc * r;
                    pt.ss[1] += yc * yc * r;
                    pt.s[2] += zc * r;
                    pt.ss[2] += zc * zc * r;
                }
            }
        }
    });
    let mut mats = [0u32; 256];
    let (mut n, mut s, mut ss) = (0usize, [0f64; 3], [0f64; 3]);
    for pt in &parts {
        n += pt.n;
        for a in 0..3 {
            s[a] += pt.s[a];
            ss[a] += pt.ss[a];
        }
        for (m, c) in mats.iter_mut().zip(pt.mats.iter()) {
            *m += c;
        }
    }
    drop(parts);
    Summary { n, s, ss, mats, blocks: bl }
}

impl Summary {
    /// Centre of mass in grid space (metres).
    pub fn centre(&self) -> V3 {
        let n = self.n.max(1) as f64;
        v3((self.s[0] / n) as f32 * VS, (self.s[1] / n) as f32 * VS, (self.s[2] / n) as f32 * VS)
    }
    /// Second moments about the centre per axis (Σ (a - c)², m²), exact over the cells.
    pub fn moments(&self) -> [f32; 3] {
        let n = self.n.max(1) as f64;
        let v = VS as f64;
        [0, 1, 2].map(|a| ((self.ss[a] - self.s[a] * self.s[a] / n) * v * v).max(0.0) as f32)
    }
    /// Farthest filled cell corner from `c` (m), from the blocks' filled extents.
    pub fn radius(&self, c: V3) -> f32 {
        let b = &self.blocks;
        let mut r2 = 0f32;
        for by in 0..b.ny {
            for bz in 0..b.nz {
                for bx in 0..b.nx {
                    let i = b.idx(bx, by, bz);
                    if b.fill[i] == 0 {
                        continue;
                    }
                    let (lo, hi) = (b.lo[i], b.hi[i]);
                    let o = [bx * BK, by * BK, bz * BK];
                    let mut d2 = 0.0;
                    for a in 0..3 {
                        let p0 = (o[a] + lo[a] as i32) as f32 * VS - [c.x, c.y, c.z][a];
                        let p1 = (o[a] + hi[a] as i32 + 1) as f32 * VS - [c.x, c.y, c.z][a];
                        d2 += p0.abs().max(p1.abs()).powi(2);
                    }
                    r2 = r2.max(d2);
                }
            }
        }
        r2.sqrt()
    }
}

/// Contact samples of a big piece, relative to its centre `c` (grid metres): one per open block face, on the face of
/// the block's outermost filled cells (so a piece resting on the ground touches it at its real lowest cells), at the
/// middle of the block's filled extent across the face. A face is open where the next block is empty (or out of the
/// grid) or where the block's own cells stop short of the face (its surface runs inside it).
pub fn samples(b: &Blocks, c: V3) -> Vec<V3> {
    const DIRS: [(usize, i32); 6] = [(0, 1), (0, -1), (1, 1), (1, -1), (2, 1), (2, -1)];
    let mut out = Vec::new();
    for by in 0..b.ny {
        for bz in 0..b.nz {
            for bx in 0..b.nx {
                let i = b.idx(bx, by, bz);
                if b.fill[i] == 0 {
                    continue;
                }
                let (lo, hi) = (b.lo[i], b.hi[i]);
                let o = [bx * BK, by * BK, bz * BK];
                let mid = [0, 1, 2].map(|a| (o[a] as f32 + (lo[a] as f32 + hi[a] as f32 + 1.0) * 0.5) * VS);
                for (a, s) in DIRS {
                    let mut nb = [bx, by, bz];
                    nb[a] += s;
                    let inner = if s > 0 { hi[a] < (BK - 1) as u8 } else { lo[a] > 0 };
                    if !inner && b.fill_at(nb[0], nb[1], nb[2]) != 0 {
                        continue;
                    }
                    let mut p = mid;
                    p[a] = if s > 0 { (o[a] + hi[a] as i32) as f32 * VS + 0.95 * VS } else { (o[a] + lo[a] as i32) as f32 * VS + 0.05 * VS };
                    out.push(v3(p[0] - c.x, p[1] - c.y, p[2] - c.z));
                }
            }
        }
    }
    out
}

/// Fracture of a big piece's grid (see `bodies::fracture` for the rule): every block goes to its nearest seed
/// (distance jittered per block), and only blocks beside a block of another seed decide cell by cell with the
/// per-cell jitter, so the crack faces stay as ragged as before while the interior is decided 125 cells at a time.
/// Chunks hold together by blocks (two blocks of one chunk that share a face). Crumbs (under 3 cells) join a
/// neighbour. Seeds are in grid cells. Returns a part per grid cell (`u32::MAX` empty) and the number of parts.
pub fn fracture_grid(gm: &[u8], w: i32, h: i32, d: i32, seeds: &[[f32; 3]], fr: f32) -> (Vec<u32>, usize) {
    const NONE: u32 = u32::MAX;
    let (nx, ny, nz) = ((w + BK - 1) / BK, (h + BK - 1) / BK, (d + BK - 1) / BK);
    let nb = (nx * ny * nz) as usize;
    let bidx = |x: i32, y: i32, z: i32| (x + nx * (z + nz * y)) as usize;
    let cidx = |x: i32, y: i32, z: i32| (x + w * (z + d * y)) as usize;
    let inb = |x: i32, y: i32, z: i32| x >= 0 && y >= 0 && z >= 0 && x < nx && y < ny && z < nz;
    let layer = (BK * w * d) as usize;
    let per_layer = (nx * nz) as usize;
    // fill per block, a layer of blocks per task (a layer's cells are one run of the grid)
    let mut fill = vec![0u8; nb];
    {
        let mut jobs: Vec<&mut [u8]> = fill.chunks_mut(per_layer).collect();
        crate::pool::par_each(&mut jobs, |by, f| {
            let by = by as i32;
            for y in by * BK..((by + 1) * BK).min(h) {
                for z in 0..d {
                    let row = cidx(0, y, z);
                    for x in 0..w {
                        if gm[row + x as usize] != 0 {
                            f[((x / BK) + nx * (z / BK)) as usize] += 1;
                        }
                    }
                }
            }
        });
    }
    let dist = |x: f32, y: f32, z: f32, si: usize, j: f32| {
        let s = seeds[si];
        ((x - s[0]).powi(2) + (y - s[1]).powi(2) + (z - s[2]).powi(2)).sqrt() + j * (((si * 7 + 3) % 5) as f32 / 4.0)
    };
    let nearest = |x: f32, y: f32, z: f32, j: f32, among: &mut dyn Iterator<Item = u32>| -> u32 {
        let mut best = (f32::MAX, 0u32);
        for si in among {
            let dd = dist(x, y, z, si as usize, j);
            if dd < best.0 {
                best = (dd, si);
            }
        }
        best.1
    };
    // block owner: nearest seed to the block's centre
    let mut bown = vec![NONE; nb];
    for by in 0..ny {
        for bz in 0..nz {
            for bx in 0..nx {
                let b = bidx(bx, by, bz);
                if fill[b] == 0 {
                    continue;
                }
                let (x, y, z) = ((bx * BK) as f32 + 2.0, (by * BK) as f32 + 2.0, (bz * BK) as f32 + 2.0);
                let j = crate::world::hash(bx, by, bz) * fr * 0.9;
                bown[b] = nearest(x, y, z, j, &mut (0..seeds.len() as u32));
            }
        }
    }
    // cell owners: the block's, except in blocks beside another owner's block (26 around), where each cell takes its
    // nearest among those owners with the per-cell jitter (the ragged crack); nodes are (block, owner) pairs, numbered
    // per layer of blocks first (one task each), then offset
    struct Layer<'a> {
        part: &'a mut [u32],
        owner: Vec<u32>,
        cells: Vec<u32>,
        bnodes: Vec<(u32, u32)>,
    }
    let mut part = vec![NONE; gm.len()];
    let mut layers: Vec<Layer> = part.chunks_mut(layer).map(|p| Layer { part: p, owner: Vec::new(), cells: Vec::new(), bnodes: vec![(0, 0); per_layer] }).collect();
    crate::pool::par_each(&mut layers, |by, l| {
        let by = by as i32;
        let base = cidx(0, by * BK, 0);
        let mut near: Vec<u32> = Vec::with_capacity(8);
        let mut local: Vec<u32> = Vec::with_capacity(8);
        for bz in 0..nz {
            for bx in 0..nx {
                let b = bidx(bx, by, bz);
                if fill[b] == 0 {
                    continue;
                }
                near.clear();
                near.push(bown[b]);
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            if inb(bx + dx, by + dy, bz + dz) {
                                let o = bown[bidx(bx + dx, by + dy, bz + dz)];
                                if o != NONE && !near.contains(&o) {
                                    near.push(o);
                                }
                            }
                        }
                    }
                }
                let first = l.owner.len() as u32;
                local.clear();
                for y in by * BK..((by + 1) * BK).min(h) {
                    for z in bz * BK..((bz + 1) * BK).min(d) {
                        for x in bx * BK..((bx + 1) * BK).min(w) {
                            let k = cidx(x, y, z);
                            if gm[k] == 0 {
                                continue;
                            }
                            let o = if near.len() == 1 {
                                near[0]
                            } else {
                                let j = crate::world::hash(x, y, z) * fr * 0.9;
                                nearest(x as f32, y as f32, z as f32, j, &mut near.iter().copied())
                            };
                            let li = match local.iter().position(|&t| t == o) {
                                Some(li) => li,
                                None => {
                                    local.push(o);
                                    l.owner.push(o);
                                    l.cells.push(0);
                                    local.len() - 1
                                }
                            };
                            let node = first + li as u32;
                            l.cells[node as usize] += 1;
                            l.part[k - base] = node;
                        }
                    }
                }
                l.bnodes[(bx + nx * bz) as usize] = (first, local.len() as u32);
            }
        }
    });
    let mut node_owner: Vec<u32> = Vec::new();
    let mut node_cells: Vec<u32> = Vec::new();
    let mut bnodes: Vec<(u32, u32)> = Vec::with_capacity(nb);
    let mut offs: Vec<u32> = Vec::with_capacity(layers.len());
    for l in &layers {
        let off = node_owner.len() as u32;
        offs.push(off);
        node_owner.extend_from_slice(&l.owner);
        node_cells.extend_from_slice(&l.cells);
        bnodes.extend(l.bnodes.iter().map(|&(f, n)| (f + off, n)));
    }
    let nn = node_owner.len();
    let mut parent: Vec<u32> = (0..nn as u32).collect();
    fn find(p: &mut [u32], mut a: u32) -> u32 {
        while p[a as usize] != a {
            p[a as usize] = p[p[a as usize] as usize];
            a = p[a as usize];
        }
        a
    }
    let nodes_in = |b: usize| bnodes[b].0..bnodes[b].0 + bnodes[b].1;
    for by in 0..ny {
        for bz in 0..nz {
            for bx in 0..nx {
                let b = bidx(bx, by, bz);
                for (dx, dy, dz) in [(1, 0, 0), (0, 1, 0), (0, 0, 1)] {
                    if !inb(bx + dx, by + dy, bz + dz) {
                        continue;
                    }
                    let o = bidx(bx + dx, by + dy, bz + dz);
                    for a in nodes_in(b) {
                        for c in nodes_in(o) {
                            if node_owner[a as usize] == node_owner[c as usize] {
                                let (ra, rc) = (find(&mut parent, a), find(&mut parent, c));
                                if ra != rc {
                                    parent[ra as usize] = rc;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut size = vec![0u32; nn];
    for a in 0..nn as u32 {
        let r = find(&mut parent, a);
        size[r as usize] += node_cells[a as usize];
    }
    // crumbs (under 3 cells) join a part in their own or a face-neighbour block
    for by in 0..ny {
        for bz in 0..nz {
            for bx in 0..nx {
                for a in nodes_in(bidx(bx, by, bz)) {
                    let ra = find(&mut parent, a);
                    if size[ra as usize] >= 3 {
                        continue;
                    }
                    let mut to = None;
                    'f: for (dx, dy, dz) in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                        if !inb(bx + dx, by + dy, bz + dz) {
                            continue;
                        }
                        for c in nodes_in(bidx(bx + dx, by + dy, bz + dz)) {
                            let rc = find(&mut parent, c);
                            if rc != ra && size[rc as usize] >= 3 {
                                to = Some(rc);
                                break 'f;
                            }
                        }
                    }
                    if let Some(t) = to {
                        size[t as usize] += size[ra as usize];
                        size[ra as usize] = 0;
                        parent[ra as usize] = t;
                    }
                }
            }
        }
    }
    // number the parts 0.. in node order (grid order of their first block), then every cell from its node
    let mut slot = vec![NONE; nn];
    let mut part_of = vec![NONE; nn];
    let mut n = 0u32;
    for a in 0..nn as u32 {
        let r = find(&mut parent, a) as usize;
        if slot[r] == NONE {
            slot[r] = n;
            n += 1;
        }
        part_of[a as usize] = slot[r];
    }
    crate::pool::par_each(&mut layers, |by, l| {
        let off = offs[by];
        for p in l.part.iter_mut() {
            if *p != NONE {
                *p = part_of[(*p + off) as usize];
            }
        }
    });
    drop(layers);
    (part, n as usize)
}

/// Parts per cell from lists of cell indices (`components`' shape), numbered by list.
pub fn parts_of(comps: &[Vec<usize>], len: usize) -> Vec<u32> {
    let mut part = vec![u32::MAX; len];
    for (p, c) in comps.iter().enumerate() {
        for &k in c {
            part[k] = p as u32;
        }
    }
    part
}

/// Whether a big piece is still in one part after cells changed in some of its blocks, without flooding all of it.
/// `before` is its block summary from before the change; the blocks whose fill or extent differ now are the changed
/// region. A path between two cells that crossed the changed region enters and leaves it through the 25 cm layer
/// around it, so if every solid cell in that region and layer still joins up inside them (the same neighbour rule
/// as `components`), so does the piece. `false` means "not shown here" (flood it all), never "split".
pub fn still_one(gm: &[u8], w: i32, h: i32, d: i32, before: &Blocks, metal: &dyn Fn(u8) -> bool, n18: &[(i32, i32, i32)]) -> bool {
    let (nx, ny, nz) = ((w + BK - 1) / BK, (h + BK - 1) / BK, (d + BK - 1) / BK);
    if (nx, ny, nz) != (before.nx, before.ny, before.nz) {
        return false;
    }
    let cidx = |x: i32, y: i32, z: i32| (x + w * (z + d * y)) as usize;
    // the changed blocks' box (fill and extent now against before)
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    let now = summarise(gm, w, h, d).blocks;
    let (fill, elo, ehi) = (&now.fill, &now.lo, &now.hi);
    for by in 0..ny {
        for bz in 0..nz {
            for bx in 0..nx {
                let b = before.idx(bx, by, bz);
                let same = fill[b] == before.fill[b] && (fill[b] == 0 || (elo[b] == before.lo[b] && ehi[b] == before.hi[b]));
                if !same {
                    for (a, v) in [bx, by, bz].into_iter().enumerate() {
                        lo[a] = lo[a].min(v);
                        hi[a] = hi[a].max(v);
                    }
                }
            }
        }
    }
    if lo[0] > hi[0] {
        // nothing changed since the summary (it was made after the change): this cannot tell
        return false;
    }
    // the region plus one block around it, in cells
    let (x0, y0, z0) = ((lo[0] - 1).max(0) * BK, (lo[1] - 1).max(0) * BK, (lo[2] - 1).max(0) * BK);
    let (x1, y1, z1) = (((hi[0] + 2) * BK).min(w), ((hi[1] + 2) * BK).min(h), ((hi[2] + 2) * BK).min(d));
    let (sx, sy, sz) = (x1 - x0, y1 - y0, z1 - z0);
    if (sx * sy * sz) as usize > gm.len() / 4 {
        // most of the piece changed: the full flood is no dearer
        return false;
    }
    let lidx = |x: i32, y: i32, z: i32| ((x - x0) + sx * ((z - z0) + sz * (y - y0))) as usize;
    let mut seen = vec![false; (sx * sy * sz) as usize];
    let mut total = 0usize;
    let mut start = None;
    for y in y0..y1 {
        for z in z0..z1 {
            for x in x0..x1 {
                if gm[cidx(x, y, z)] != 0 {
                    total += 1;
                    start.get_or_insert((x, y, z));
                }
            }
        }
    }
    let Some(s0) = start else { return false };
    let mut st = vec![s0];
    seen[lidx(s0.0, s0.1, s0.2)] = true;
    let mut reached = 1usize;
    while let Some((x, y, z)) = st.pop() {
        let met = metal(gm[cidx(x, y, z)]);
        for &(dx, dy, dz) in n18 {
            let face = dx.abs() + dy.abs() + dz.abs() == 1;
            if !face && !met {
                continue;
            }
            let (a, b, c) = (x + dx, y + dy, z + dz);
            if a < x0 || b < y0 || c < z0 || a >= x1 || b >= y1 || c >= z1 {
                continue;
            }
            let m = gm[cidx(a, b, c)];
            let l = lidx(a, b, c);
            if m != 0 && !seen[l] && (face || metal(m)) {
                seen[l] = true;
                reached += 1;
                st.push((a, b, c));
            }
        }
    }
    reached == total
}

/// Connected parts of a big piece's cells (the rule of `split_body`: faces, and edges between metal cells), exact,
/// but a full block (every cell solid, no metal) is visited as one node: inside it all its cells connect, and it meets
/// a full neighbour block across the whole face. Cells are walked one by one only in part-filled blocks and blocks
/// holding metal. Returns cell indices per part.
pub fn components(gm: &[u8], w: i32, h: i32, d: i32, metal: &dyn Fn(u8) -> bool, n18: &[(i32, i32, i32)]) -> Vec<Vec<usize>> {
    let (nx, ny, nz) = ((w + BK - 1) / BK, (h + BK - 1) / BK, (d + BK - 1) / BK);
    let nb = (nx * ny * nz) as usize;
    let bidx = |x: i32, y: i32, z: i32| (x + nx * (z + nz * y)) as usize;
    let cidx = |x: i32, y: i32, z: i32| (x + w * (z + d * y)) as usize;
    let mut fill = vec![0u8; nb];
    let mut has_metal = vec![false; nb];
    let mut is_metal = [false; 256];
    let mut known = [false; 256];
    for y in 0..h {
        for z in 0..d {
            for x in 0..w {
                let m = gm[cidx(x, y, z)];
                if m != 0 {
                    if !known[m as usize] {
                        known[m as usize] = true;
                        is_metal[m as usize] = metal(m);
                    }
                    let b = bidx(x / BK, y / BK, z / BK);
                    fill[b] += 1;
                    has_metal[b] |= is_metal[m as usize];
                }
            }
        }
    }
    let cap = |bx: i32, by: i32, bz: i32| (BK.min(w - bx * BK) * BK.min(h - by * BK) * BK.min(d - bz * BK)) as u8;
    let mut full = vec![false; nb];
    for by in 0..ny {
        for bz in 0..nz {
            for bx in 0..nx {
                let b = bidx(bx, by, bz);
                full[b] = fill[b] > 0 && fill[b] == cap(bx, by, bz) && !has_metal[b];
            }
        }
    }
    #[derive(Clone, Copy)]
    enum Node {
        Blk(i32, i32, i32),
        Cell(i32, i32, i32),
    }
    let mut seen_b = vec![false; nb];
    let mut seen_c = vec![false; gm.len()];
    let mut comps: Vec<Vec<usize>> = Vec::new();
    let mut st: Vec<Node> = Vec::new();
    let inside = |x: i32, y: i32, z: i32| x >= 0 && y >= 0 && z >= 0 && x < w && y < h && z < d;
    for s in 0..gm.len() {
        if gm[s] == 0 || seen_c[s] {
            continue;
        }
        let (sx, sy, sz) = ((s as i32) % w, (s as i32) / (w * d), ((s as i32) / w) % d);
        let sb = bidx(sx / BK, sy / BK, sz / BK);
        if full[sb] && seen_b[sb] {
            continue;
        }
        let mut c: Vec<usize> = Vec::new();
        // visit a cell: into its full block, or itself
        macro_rules! reach {
            ($x:expr, $y:expr, $z:expr) => {{
                let (x, y, z) = ($x, $y, $z);
                let (bx, by, bz) = (x / BK, y / BK, z / BK);
                let b = bidx(bx, by, bz);
                if full[b] {
                    if !seen_b[b] {
                        seen_b[b] = true;
                        st.push(Node::Blk(bx, by, bz));
                    }
                } else {
                    let k = cidx(x, y, z);
                    if !seen_c[k] {
                        seen_c[k] = true;
                        st.push(Node::Cell(x, y, z));
                    }
                }
            }};
        }
        reach!(sx, sy, sz);
        while let Some(n) = st.pop() {
            match n {
                Node::Cell(x, y, z) => {
                    let k = cidx(x, y, z);
                    c.push(k);
                    let met = is_metal[gm[k] as usize];
                    let nbs: &[(i32, i32, i32)] = if met { n18 } else { &NB6 };
                    for &(dx, dy, dz) in nbs {
                        let (x2, y2, z2) = (x + dx, y + dy, z + dz);
                        if !inside(x2, y2, z2) {
                            continue;
                        }
                        let j = cidx(x2, y2, z2);
                        let face = dx.abs() + dy.abs() + dz.abs() == 1;
                        if gm[j] != 0 && (face || is_metal[gm[j] as usize]) {
                            reach!(x2, y2, z2);
                        }
                    }
                }
                Node::Blk(bx, by, bz) => {
                    let (x0, y0, z0) = (bx * BK, by * BK, bz * BK);
                    for y in y0..y0 + BK.min(h - y0) {
                        for z in z0..z0 + BK.min(d - z0) {
                            for x in x0..x0 + BK.min(w - x0) {
                                c.push(cidx(x, y, z));
                            }
                        }
                    }
                    // across each face: a full neighbour block at once, else the solid cells on the shared face
                    for (a, s) in [(0usize, 1i32), (0, -1), (1, 1), (1, -1), (2, 1), (2, -1)] {
                        let mut nbk = [bx, by, bz];
                        nbk[a] += s;
                        if nbk[0] < 0 || nbk[1] < 0 || nbk[2] < 0 || nbk[0] >= nx || nbk[1] >= ny || nbk[2] >= nz {
                            continue;
                        }
                        let o = [x0, y0, z0];
                        let lim = [BK.min(w - x0), BK.min(h - y0), BK.min(d - z0)];
                        let plane = if s > 0 { o[a] + lim[a] } else { o[a] - 1 };
                        let (u, v) = match a {
                            0 => (1, 2),
                            1 => (0, 2),
                            _ => (0, 1),
                        };
                        for pu in o[u]..o[u] + lim[u] {
                            for pv in o[v]..o[v] + lim[v] {
                                let mut p = [0i32; 3];
                                p[a] = plane;
                                p[u] = pu;
                                p[v] = pv;
                                if inside(p[0], p[1], p[2]) && gm[cidx(p[0], p[1], p[2])] != 0 {
                                    reach!(p[0], p[1], p[2]);
                                }
                            }
                        }
                    }
                }
            }
        }
        comps.push(c);
    }
    comps
}

/// A resting big piece's 5 cm cells, kept cold (round 11 "bubbles"): per 25 cm block its four layers (material,
/// shade, crack, burn), each stored as one value (a full or empty block's material, unmarked crack and burn: 1 byte),
/// a palette of up to 16 values with 4-bit codes, or raw bytes. Nothing walks it; a point read (`get`) decodes only
/// the one cell; anything that changes or walks the cells thaws the piece first (`Body::thaw`).
pub struct Cold {
    data: Vec<u8>,
    /// Materials present (a bit each).
    mats: [u64; 4],
    /// Start of each block's record in `data` (x fastest, then z, then y, as the grid).
    off: Vec<u32>,
    nx: i32,
    nz: i32,
}

/// Layer codes in a block record.
const UNIFORM: u8 = 0;
const PALETTE: u8 = 1;
const RAW: u8 = 2;

fn pack_layer(v: &[u8], out: &mut Vec<u8>) {
    let first = v[0];
    if v.iter().all(|&x| x == first) {
        out.push(UNIFORM);
        out.push(first);
        return;
    }
    let mut pal: Vec<u8> = Vec::with_capacity(16);
    for &x in v {
        if !pal.contains(&x) {
            if pal.len() == 16 {
                out.push(RAW);
                out.extend_from_slice(v);
                return;
            }
            pal.push(x);
        }
    }
    out.push(PALETTE);
    out.push(pal.len() as u8);
    out.extend_from_slice(&pal);
    for pair in v.chunks(2) {
        let a = pal.iter().position(|&p| p == pair[0]).unwrap() as u8;
        let b = pair.get(1).map_or(0, |x| pal.iter().position(|&p| p == *x).unwrap() as u8);
        out.push(a | (b << 4));
    }
}

/// Bytes of the layer record at `p` holding `n` cells.
fn layer_len(data: &[u8], p: usize, n: usize) -> usize {
    match data[p] {
        UNIFORM => 2,
        PALETTE => 2 + data[p + 1] as usize + n.div_ceil(2),
        _ => 1 + n,
    }
}

fn layer_get(data: &[u8], p: usize, i: usize) -> u8 {
    match data[p] {
        UNIFORM => data[p + 1],
        PALETTE => {
            let np = data[p + 1] as usize;
            let b = data[p + 2 + np + i / 2];
            data[p + 2 + ((b >> ((i % 2) * 4)) & 15) as usize]
        }
        _ => data[p + 1 + i],
    }
}

fn unpack_layer(data: &[u8], p: usize, out: &mut [u8]) {
    match data[p] {
        UNIFORM => out.fill(data[p + 1]),
        PALETTE => {
            let np = data[p + 1] as usize;
            let pal = &data[p + 2..p + 2 + np];
            for (i, o) in out.iter_mut().enumerate() {
                let b = data[p + 2 + np + i / 2];
                *o = pal[((b >> ((i % 2) * 4)) & 15) as usize];
            }
        }
        _ => out.copy_from_slice(&data[p + 1..p + 1 + out.len()]),
    }
}

impl Cold {
    /// Pack a grid's four layers (a layer of blocks per task).
    pub fn pack(layers: [&[u8]; 4], w: i32, h: i32, d: i32) -> Cold {
        let (nx, ny, nz) = ((w + BK - 1) / BK, (h + BK - 1) / BK, (d + BK - 1) / BK);
        let mut parts: Vec<(Vec<u8>, Vec<u32>)> = (0..ny).map(|_| (Vec::new(), Vec::new())).collect();
        crate::pool::par_each(&mut parts, |by, (data, off)| {
            let by = by as i32;
            let mut cell = Vec::with_capacity(125);
            for bz in 0..nz {
                for bx in 0..nx {
                    off.push(data.len() as u32);
                    for l in layers {
                        cell.clear();
                        for y in by * BK..((by + 1) * BK).min(h) {
                            for z in bz * BK..((bz + 1) * BK).min(d) {
                                let row = (w * (z + d * y)) as usize;
                                cell.extend_from_slice(&l[row + (bx * BK) as usize..row + ((bx + 1) * BK).min(w) as usize]);
                            }
                        }
                        pack_layer(&cell, data);
                    }
                }
            }
        });
        let mut data = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
        let mut off = Vec::with_capacity((nx * ny * nz) as usize);
        for (d_, o) in parts {
            let base = data.len() as u32;
            off.extend(o.into_iter().map(|x| x + base));
            data.extend_from_slice(&d_);
        }
        data.shrink_to_fit();
        let mut mats = [0u64; 4];
        for &m in layers[0] {
            mats[(m >> 6) as usize] |= 1 << (m & 63);
        }
        Cold { data, mats, off, nx, nz }
    }

    /// Does it hold any material (not air) for which `f` is true?
    pub fn has_any(&self, f: impl Fn(u8) -> bool) -> bool {
        (1..=255u8).any(|m| self.mats[(m >> 6) as usize] & (1 << (m & 63)) != 0 && f(m))
    }
    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.data.len() + self.off.len() * 4
    }

    /// Layer `layer` (0 material, 1 shade, 2 crack, 3 burn) of cell (x, y, z), in the grid.
    #[inline]
    pub fn get(&self, layer: usize, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32) -> u8 {
        let (bx, by, bz) = (x / BK, y / BK, z / BK);
        let (ex, ey, ez) = (BK.min(w - bx * BK), BK.min(h - by * BK), BK.min(d - bz * BK));
        let n = (ex * ey * ez) as usize;
        let mut p = self.off[(bx + self.nx * (bz + self.nz * by)) as usize] as usize;
        for _ in 0..layer {
            p += layer_len(&self.data, p, n);
        }
        let _ = ey;
        layer_get(&self.data, p, ((x - bx * BK) + ex * ((z - bz * BK) + ez * (y - by * BK))) as usize)
    }

    /// The four layers back as full grids.
    pub fn unpack(&self, w: i32, h: i32, d: i32) -> [Vec<u8>; 4] {
        let len = (w * h * d) as usize;
        let mut out = [vec![0u8; len], vec![0u8; len], vec![0u8; len], vec![0u8; len]];
        let ny = (h + BK - 1) / BK;
        let layer = (BK * w * d) as usize;
        for (li, grid) in out.iter_mut().enumerate() {
            let mut jobs: Vec<&mut [u8]> = grid.chunks_mut(layer).collect();
            debug_assert_eq!(jobs.len(), ny as usize);
            crate::pool::par_each(&mut jobs, |by, g| {
                let by = by as i32;
                let mut cell = [0u8; 125];
                for bz in 0..self.nz {
                    for bx in 0..self.nx {
                        let (ex, ey, ez) = (BK.min(w - bx * BK), BK.min(h - by * BK), BK.min(d - bz * BK));
                        let n = (ex * ey * ez) as usize;
                        let mut p = self.off[(bx + self.nx * (bz + self.nz * by)) as usize] as usize;
                        for _ in 0..li {
                            p += layer_len(&self.data, p, n);
                        }
                        unpack_layer(&self.data, p, &mut cell[..n]);
                        let mut i = 0;
                        for ly in 0..ey {
                            for z in bz * BK..bz * BK + ez {
                                let row = (w * (z + d * ly)) as usize + (bx * BK) as usize;
                                g[row..row + ex as usize].copy_from_slice(&cell[i..i + ex as usize]);
                                i += ex as usize;
                            }
                        }
                    }
                }
            });
        }
        out
    }
}
