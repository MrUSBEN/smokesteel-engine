//! Structural collapse outside the window (ENGINE-SPEC `[simlod]`). Inside the window the support solver
//! (`stability.rs`) drops what nothing holds up. Outside it, the coarse fire and far blasts edit the stored world
//! directly, so a burnt-through house could hang in the air. Here, every stored edit marks a box around it; boxes are
//! scanned a few layers per step (no frame pays for a whole house) into 25 cm blocks (a block is solid if any voxel
//! in it is), then blocks are flood-filled from the box's floor and sides (both count as held: the ground, or more of
//! the building past the box). Solid blocks nothing reached fall: their voxels are removed and piled, column by
//! column, onto whatever is below them. Plausible, not exact: a wall only lets go once it is burnt through.

use std::collections::{HashMap, VecDeque};

use crate::game::Game;
use crate::outskirts::Outskirts;
use crate::world::{in_bounds, VS};

/// Block edge in voxels (25 cm).
const B: i32 = 5;
/// Box around a marked point: this far to the sides and up, and down to below the ground (voxels).
const SIDE: i32 = 100;
const UP: i32 = 180;
const DOWN: i32 = 40;
/// Time a step may spend reading stored chunks (ms); at least one chunk per step. Untouched chunks are generated
/// from the terrain function, which is the slow part.
const BUDGET_MS: f32 = 1.0;
/// At most this many boxes wait; marks inside a waiting box are merged into it.
const QUEUE: usize = 32;

struct Scan {
    lo: [i32; 3],
    hi: [i32; 3],
    /// Block grid size and solid flags.
    n: [usize; 3],
    solid: Vec<bool>,
    /// Store chunks over the box, and how many are read.
    chunks: Vec<crate::store::Key>,
    next: usize,
}

#[derive(Default)]
pub struct Collapse {
    queue: VecDeque<([i32; 3], [i32; 3])>,
    scan: Option<Scan>,
    /// Steps to wait after a check before the next (a far fire keeps marking boxes).
    rest: u32,
    /// Debug counters: boxes checked, collapses, voxels that fell.
    pub checked: u32,
    pub falls: u32,
    pub fell: u64,
    /// Worst step so far (ms).
    pub worst_ms: f32,
}

impl Collapse {
    /// Something changed at global cell `c` (stored world): check what it held up.
    pub fn mark(&mut self, c: [i32; 3], ground: i32) {
        let lo = [c[0] - SIDE, (c[1] - DOWN).min(ground - DOWN), c[2] - SIDE];
        let hi = [c[0] + SIDE, c[1] + UP, c[2] + SIDE];
        let within = |q: &([i32; 3], [i32; 3])| (0..3).all(|a| c[a] >= q.0[a] + SIDE / 2 && c[a] < q.1[a] - SIDE / 2);
        if self.queue.iter().any(within) {
            return;
        }
        if self.queue.len() < QUEUE {
            self.queue.push_back((lo, hi));
        }
    }
    pub fn busy(&self) -> bool {
        self.scan.is_some() || !self.queue.is_empty()
    }
    /// Boxes waiting.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }
}

impl Game {
    /// `collapse_step`, for tests.
    pub fn collapse_step_for_test(&mut self, os: &mut Outskirts) {
        self.collapse_step(os);
    }

    /// One step of the collapse check (from `coarse_step`).
    pub(crate) fn collapse_step(&mut self, os: &mut Outskirts) {
        let t0 = std::time::Instant::now();
        self.collapse_inner(os);
        let ms = t0.elapsed().as_secs_f32() * 1e3;
        os.collapse.worst_ms = os.collapse.worst_ms.max(ms);
    }

    fn collapse_inner(&mut self, os: &mut Outskirts) {
        let o = os.origin;
        let c = &mut os.collapse;
        if c.scan.is_none() {
            if c.rest > 0 {
                c.rest -= 1;
                return;
            }
            let Some((lo, hi)) = c.queue.pop_front() else { return };
            // a box the window overlaps is the window's own support solver's job
            let win = [o.0, o.1, o.2];
            let whi = [o.0 + crate::world::NX, o.1 + crate::world::NY, o.2 + crate::world::NZ];
            if (0..3).all(|a| lo[a] < whi[a] && hi[a] > win[a]) {
                return;
            }
            let n = [((hi[0] - lo[0]) / B) as usize, ((hi[1] - lo[1]) / B) as usize, ((hi[2] - lo[2]) / B) as usize];
            let hi = [lo[0] + n[0] as i32 * B, lo[1] + n[1] as i32 * B, lo[2] + n[2] as i32 * B];
            let (a, b) = (crate::store::Store::key_of(lo[0], lo[1], lo[2]), crate::store::Store::key_of(hi[0] - 1, hi[1] - 1, hi[2] - 1));
            let mut chunks = Vec::new();
            for ky in a.1..=b.1 {
                for kz in a.2..=b.2 {
                    for kx in a.0..=b.0 {
                        chunks.push((kx, ky, kz));
                    }
                }
            }
            c.scan = Some(Scan { lo, hi, n, solid: vec![false; n[0] * n[1] * n[2]], chunks, next: 0 });
        }
        let s = c.scan.as_mut().unwrap();
        let t0 = std::time::Instant::now();
        while s.next < s.chunks.len() {
            let k = s.chunks[s.next];
            s.next += 1;
            let sc = crate::store::SC;
            let (clo, chi) = ([k.0 * sc, k.1 * sc, k.2 * sc], [k.0 * sc + sc, k.1 * sc + sc, k.2 * sc + sc]);
            let (blo, bhi) = ([clo[0].max(s.lo[0]), clo[1].max(s.lo[1]), clo[2].max(s.lo[2])], [chi[0].min(s.hi[0]), chi[1].min(s.hi[1]), chi[2].min(s.hi[2])]);
            let (lo, n, solid) = (s.lo, s.n, &mut s.solid);
            os.store.read_box(blo, bhi, |x, y, z, m| {
                if m != 0 {
                    let (bx, by, bz) = (((x - lo[0]) / B) as usize, ((y - lo[1]) / B) as usize, ((z - lo[2]) / B) as usize);
                    solid[(by * n[2] + bz) * n[0] + bx] = true;
                }
            });
            if t0.elapsed().as_secs_f32() * 1e3 > BUDGET_MS {
                break;
            }
        }
        if s.next < s.chunks.len() {
            return;
        }
        let s = c.scan.take().unwrap();
        c.checked += 1;
        c.rest = 60;
        let [nx, ny, nz] = s.n;
        let bi = |x: usize, y: usize, z: usize| (y * nz + z) * nx + x;
        // held: solid blocks on the floor or the sides of the box, and everything solid joined to them
        let mut held = vec![false; s.solid.len()];
        let mut q: VecDeque<(usize, usize, usize)> = VecDeque::new();
        for y in 0..ny {
            for z in 0..nz {
                for x in 0..nx {
                    let edge = y == 0 || x == 0 || z == 0 || x == nx - 1 || z == nz - 1;
                    if edge && s.solid[bi(x, y, z)] {
                        held[bi(x, y, z)] = true;
                        q.push_back((x, y, z));
                    }
                }
            }
        }
        while let Some((x, y, z)) = q.pop_front() {
            for (dx, dy, dz) in [(1i32, 0i32, 0i32), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (a, b, e) = (x as i32 + dx, y as i32 + dy, z as i32 + dz);
                if a < 0 || b < 0 || e < 0 || a >= nx as i32 || b >= ny as i32 || e >= nz as i32 {
                    continue;
                }
                let j = bi(a as usize, b as usize, e as usize);
                if s.solid[j] && !held[j] {
                    held[j] = true;
                    q.push_back((a as usize, b as usize, e as usize));
                }
            }
        }
        let loose = s.solid.iter().zip(&held).filter(|(s, h)| **s && !**h).count();
        if loose == 0 {
            return;
        }
        // take the loose blocks' voxels out, remembering each column's (bottom to top)
        let lo = s.lo;
        let falls = |x: i32, y: i32, z: i32| {
            let j = bi(((x - lo[0]) / B) as usize, ((y - lo[1]) / B) as usize, ((z - lo[2]) / B) as usize);
            s.solid[j] && !held[j]
        };
        // (lowest removed cell, materials bottom to top) per column
        let mut cols: HashMap<(i32, i32), (i32, Vec<u8>)> = HashMap::new();
        // only the chunks that hold loose blocks are edited (editing generates untouched chunks)
        let mut keys: Vec<crate::store::Key> = Vec::new();
        for y in 0..ny {
            for z in 0..nz {
                for x in 0..nx {
                    let j = bi(x, y, z);
                    if s.solid[j] && !held[j] {
                        let k = crate::store::Store::key_of(lo[0] + x as i32 * B, lo[1] + y as i32 * B, lo[2] + z as i32 * B);
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                }
            }
        }
        keys.sort_by_key(|k| (k.1, k.2, k.0));
        let sc = crate::store::SC;
        let mut removed = 0;
        for k in keys {
            let (clo, chi) = ([k.0 * sc, k.1 * sc, k.2 * sc], [k.0 * sc + sc, k.1 * sc + sc, k.2 * sc + sc]);
            let (blo, bhi) = ([clo[0].max(s.lo[0]), clo[1].max(s.lo[1]), clo[2].max(s.lo[2])], [chi[0].min(s.hi[0]), chi[1].min(s.hi[1]), chi[2].min(s.hi[2])]);
            removed += os.store.edit_box(blo, bhi, |x, y, z, m| {
                if m != 0 && falls(x, y, z) && !in_bounds(x - o.0, y - o.1, z - o.2) {
                    let e = cols.entry((x, z)).or_insert((y, Vec::new()));
                    e.0 = e.0.min(y);
                    e.1.push(m);
                    0
                } else {
                    m
                }
            });
        }
        // pile them onto the first solid cell under where each column's rubble was
        let mut put: HashMap<(i32, i32, i32), u8> = HashMap::new();
        let (mut plo, mut phi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for ((x, z), (y0, ms)) in cols {
            let mut y = y0 - 1;
            while y > s.lo[1] - DOWN && os.store.cell(x, y, z) == 0 {
                y -= 1;
            }
            for (k, m) in ms.into_iter().enumerate() {
                let p = (x, y + 1 + k as i32, z);
                put.insert(p, m);
                plo = [plo[0].min(p.0), plo[1].min(p.1), plo[2].min(p.2)];
                phi = [phi[0].max(p.0 + 1), phi[1].max(p.1 + 1), phi[2].max(p.2 + 1)];
            }
        }
        if !put.is_empty() {
            os.store.edit_box(plo, phi, |x, y, z, m| if m == 0 { put.get(&(x, y, z)).copied().unwrap_or(0) } else { m });
        }
        let c = &mut os.collapse;
        c.falls += 1;
        c.fell += removed as u64;
        let mid = crate::math::v3((s.lo[0] + s.hi[0]) as f32 * 0.5 * VS, (s.lo[1] + s.hi[1]) as f32 * 0.5 * VS, (s.lo[2] + s.hi[2]) as f32 * 0.5 * VS);
        self.events.log(self.now, "Structure", "far collapse", mid - os.origin_m(), || format!("{removed} stored voxels fell"));
        // dust where it came down
        let om = os.origin_m();
        if mid.dist(self.pl.p + om) < 600.0 {
            for _ in 0..12 {
                let r = &mut self.fx.rng;
                let p = mid + crate::math::v3(r.r(4.0), r.r(2.0) - 2.0, r.r(4.0));
                let v = crate::math::v3(r.r(1.0), 0.5 + r.f(), r.r(1.0));
                self.add_puff(crate::rocket::puff::DUST, p, v);
            }
        }
    }
}
