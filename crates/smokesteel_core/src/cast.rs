//! Cast solids: anything a process forms (a fluid setting by its `freeze` row, a material turning into another in
//! place by its `Phase::Solid` row — molten metal → mixed metal, lava → basalt, molten glass → glass, sand → glass)
//! is remembered as cast. Cast cells bond to each other while they form; once a connected cast has cured (no cell
//! newer than `CURE_T` and no setting fluid touching it) it leaves the world as one loose body, because a casting
//! rests on what it formed against instead of fusing to it. So a puddle of molten metal becomes a lump you can
//! lift, lava a basalt slab, and sand fused by a torch a glass nugget pulled out of the heap. Whatever process or
//! material is added later only has to name what it forms; this rule does the rest.

use std::collections::{HashMap, HashSet};

use crate::bodies::{Cell, WORLD_FRAME};
use crate::fluids::FLUIDS;
use crate::game::Game;
use crate::material::{class, material};
use crate::math::V3;
use crate::world::{idx, in_bounds, xyz};

/// Seconds a cast has to sit untouched before it is a loose piece.
pub const CURE_T: f32 = 1.5;
/// Seconds between cure checks.
const CAST_TICK: f32 = 0.5;
/// Casts bigger than this stay part of the world (a lava field is ground, not an object).
pub const CAST_MAX: usize = 30_000;
/// Casts smaller than this stay where they set: a splash of droplets is a spatter on the floor, not a heap of
/// one-voxel pebbles.
pub const CAST_MIN: usize = 4;

const NB6: [(i32, i32, i32); 6] = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];

impl Game {
    /// Remember world cell `k` as formed by a process just now.
    pub(crate) fn mark_cast(&mut self, k: usize) {
        let m = self.world.mat[k];
        if m > 1 && material(m).class & class::GRAIN == 0 {
            self.cast.insert(k, self.now);
        }
    }

    pub(crate) fn update_casts(&mut self, dt: f32) {
        self.cast_t += dt;
        if self.cast_t < CAST_TICK || self.cast.is_empty() {
            return;
        }
        self.cast_t = 0.0;
        // cells that went (cut, melted again, collected) or turned into grains are no longer cast
        let w = &self.world;
        self.cast.retain(|&k, _| {
            let m = w.mat[k];
            m > 1 && material(m).class & class::GRAIN == 0
        });
        // still-liquid fluid that will set into something solid: a cast it touches is still forming
        let mut wet: HashSet<usize> = HashSet::new();
        for i in 0..self.water.n {
            let fd = &FLUIDS[self.water.kind[i] as usize];
            if fd.freeze == 0 || material(fd.freeze).class & class::GRAIN != 0 {
                continue;
            }
            let (x, y, z) = self.water.p[i].cell();
            if in_bounds(x, y, z) {
                wet.insert(idx(x, y, z));
            }
        }
        let mut keys: Vec<usize> = self.cast.keys().copied().collect();
        keys.sort_unstable();
        let mut done: HashSet<usize> = HashSet::new();
        let mut ready: Vec<Vec<usize>> = Vec::new();
        for k in keys {
            if done.contains(&k) {
                continue;
            }
            let comp = cast_component(&self.cast, k, &mut done);
            let cured = comp.iter().all(|c| self.now - self.cast[c] >= CURE_T);
            let touching = comp.iter().any(|&c| {
                let (x, y, z) = xyz(c);
                wet.contains(&c) || NB6.iter().any(|&(a, b, d)| in_bounds(x + a, y + b, z + d) && wet.contains(&idx(x + a, y + b, z + d)))
            });
            if cured && !touching {
                if (CAST_MIN..=CAST_MAX).contains(&comp.len()) {
                    ready.push(comp);
                } else {
                    // too big to move (ground) or too small to be a piece (spatter): it stays for good
                    for c in comp {
                        self.cast.remove(&c);
                    }
                }
            }
        }
        for comp in ready {
            for c in &comp {
                self.cast.remove(c);
            }
            self.release_cast(comp);
        }
    }

    /// A cured cast leaves the world as one loose body.
    fn release_cast(&mut self, comp: Vec<usize>) {
        let mut cells = Vec::with_capacity(comp.len());
        let mut c = V3::ZERO;
        for &i in &comp {
            let (x, y, z) = xyz(i);
            let w = &self.world;
            cells.push(Cell { i: x, j: y, k: z, m: w.mat[i], s: w.shade[i], cr: w.crack[i], bu: w.burn[i], heat: self.heat.get(&i).copied().unwrap_or(0.0), fire: self.fires.get(&i).copied().unwrap_or(0.0) });
            c = c + crate::math::v3((x as f32 + 0.5) * crate::world::VS, (y as f32 + 0.5) * crate::world::VS, (z as f32 + 0.5) * crate::world::VS);
        }
        for &i in &comp {
            let (x, y, z) = xyz(i);
            self.sheet_loss(i);
            self.world.clear_cell(i);
            self.heat.remove(&i);
            self.fires.remove(&i);
            self.world.mark_dirty(x, y, z);
            self.world.mark_stab(x, z);
        }
        let n = comp.len() as f32;
        if self.build_body(&cells, WORLD_FRAME, Some(V3::ZERO), Some(V3::ZERO)).is_some() {
            self.wake_near(c * (1.0 / n), 0.3 + n.cbrt() * crate::world::VS);
        }
    }
}

/// The cast cells connected to `k` (6-neighbours), marking them in `done`.
fn cast_component(cast: &HashMap<usize, f32>, k: usize, done: &mut HashSet<usize>) -> Vec<usize> {
    let mut out = vec![k];
    done.insert(k);
    let mut s = 0;
    while s < out.len() {
        let (x, y, z) = xyz(out[s]);
        s += 1;
        for &(a, b, c) in &NB6 {
            if !in_bounds(x + a, y + b, z + c) {
                continue;
            }
            let j = idx(x + a, y + b, z + c);
            if cast.contains_key(&j) && done.insert(j) {
                out.push(j);
            }
        }
    }
    out
}
