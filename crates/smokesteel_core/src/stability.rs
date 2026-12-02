//! Structural support.
//!
//! 0-1 BFS from bedrock: load sits on what is below (moving up costs 0), moving sideways or hanging down costs 1
//! per cell. A voxel holds only if its cost stays within its material's span. Loot only rests on things and never
//! holds anything up. Metal also connects across voxel edges (a stepped dent stays one piece); a diagonal step with
//! two horizontal components costs 2, so cost is never less than horizontal distance.
//!
//! Because of that bound, after an edit only a box around it (plus `MAX_SPAN + 2` cells, full height) needs
//! recomputing: nothing farther away can have been supported through the edited cells.

use crate::material::{class, material, MAX_SPAN};
use crate::world::{idx, in_bounds, World, FLOOR, NX, NY, NZ, N};

const EDGE: [(i32, i32, i32); 12] = [
    (-1, -1, 0), (-1, 1, 0), (1, -1, 0), (1, 1, 0),
    (-1, 0, -1), (-1, 0, 1), (1, 0, -1), (1, 0, 1),
    (0, -1, -1), (0, -1, 1), (0, 1, -1), (0, 1, 1),
];
const LEVELS: usize = MAX_SPAN as usize + 4;

pub struct Stability {
    /// Support cost per cell (255 = unsupported / not reached). Must persist between runs:
    /// cells just outside a recomputed box seed it with their stored cost.
    pub dist: Vec<u8>,
    levels: Vec<Vec<u32>>,
    seen: Vec<u8>,
}

impl Default for Stability {
    fn default() -> Self {
        Self::new()
    }
}

/// Inclusive cell box on x and z (all heights).
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
}

impl Region {
    pub fn whole() -> Self {
        Region { x0: 0, x1: NX - 1, z0: 0, z1: NZ - 1 }
    }
    /// The edit box grown by the reach of any support path.
    pub fn around(x0: i32, x1: i32, z0: i32, z1: i32) -> Self {
        let m = MAX_SPAN as i32 + 2;
        Region { x0: x0 - m, x1: x1 + m, z0: z0 - m, z1: z1 + m }
    }
}

#[inline]
fn is_metal(m: u8) -> bool {
    m != 0 && material(m).class & class::METAL != 0
}

impl Stability {
    pub fn new() -> Self {
        Stability { dist: vec![255; N], levels: (0..LEVELS).map(|_| Vec::new()).collect(), seen: vec![0; N] }
    }

    /// Recompute support inside `r` and return every unsupported connected component (cell indices).
    /// The caller removes those cells from the world (they become loose bodies).
    pub fn run(&mut self, w: &World, r: Region) -> Vec<Vec<u32>> {
        let whole = r.x0 <= 0 && r.z0 <= 0 && r.x1 >= NX - 1 && r.z1 >= NZ - 1;
        let (bx0, bx1, bz0, bz1) = (r.x0.max(0), r.x1.min(NX - 1), r.z0.max(0), r.z1.min(NZ - 1));
        for l in &mut self.levels {
            l.clear();
        }
        for y in 0..NY {
            for z in bz0..=bz1 {
                for x in bx0..=bx1 {
                    let i = idx(x, y, z);
                    if w.mat[i] == 1 {
                        self.dist[i] = 0;
                        if y == FLOOR - 1 || x < 2 || z < 2 || x >= NX - 2 || z >= NZ - 2 {
                            self.levels[0].push(i as u32);
                        }
                    } else {
                        self.dist[i] = 255;
                    }
                }
            }
        }
        if !whole {
            let seed = |x: i32, y: i32, z: i32, levels: &mut Vec<Vec<u32>>, dist: &Vec<u8>| {
                if x < 0 || z < 0 || x >= NX || z >= NZ {
                    return;
                }
                let i = idx(x, y, z);
                let m = w.mat[i];
                if m != 0 && m != 1 && (dist[i] as usize) < LEVELS {
                    levels[dist[i] as usize].push(i as u32);
                }
            };
            for y in FLOOR..NY {
                for x in bx0 - 1..=bx1 + 1 {
                    seed(x, y, bz0 - 1, &mut self.levels, &self.dist);
                    seed(x, y, bz1 + 1, &mut self.levels, &self.dist);
                }
                for z in bz0..=bz1 {
                    seed(bx0 - 1, y, z, &mut self.levels, &self.dist);
                    seed(bx1 + 1, y, z, &mut self.levels, &self.dist);
                }
            }
        }
        let inside = |x: i32, y: i32, z: i32| x >= bx0 && x <= bx1 && z >= bz0 && z <= bz1 && y >= 0 && y < NY;
        for d in 0..LEVELS {
            let mut k = 0;
            while k < self.levels[d].len() {
                let i = self.levels[d][k] as usize;
                k += 1;
                if self.dist[i] as usize != d {
                    continue;
                }
                let (x, y, z) = crate::world::xyz(i);
                let sm = w.mat[i];
                let loot_src = material(sm).class & class::LOOT != 0;
                let relax = |x: i32, y: i32, z: i32, nd: usize, metal_only: bool, s: &mut Self| {
                    if !inside(x, y, z) {
                        return;
                    }
                    let j = idx(x, y, z);
                    let m = w.mat[j];
                    if m == 0 || m == 1 {
                        return;
                    }
                    let mt = material(m);
                    if loot_src && mt.class & class::LOOT == 0 {
                        return;
                    }
                    if metal_only && mt.class & class::METAL == 0 {
                        return;
                    }
                    if nd > mt.span as usize || nd >= s.dist[j] as usize {
                        return;
                    }
                    s.dist[j] = nd as u8;
                    s.levels[nd].push(j as u32);
                };
                relax(x, y + 1, z, d, false, self);
                let d1 = d + 1;
                if d1 >= LEVELS {
                    continue;
                }
                relax(x, y - 1, z, d1, false, self);
                relax(x - 1, y, z, d1, false, self);
                relax(x + 1, y, z, d1, false, self);
                relax(x, y, z - 1, d1, false, self);
                relax(x, y, z + 1, d1, false, self);
                if is_metal(sm) {
                    for (a, b, c) in EDGE {
                        let nd = if b != 0 { d1 } else { d + 2 };
                        if nd < LEVELS {
                            relax(x + a, y + b, z + c, nd, true, self);
                        }
                    }
                }
            }
        }
        // Collect unsupported components.
        let mut comps = Vec::new();
        let mut touched: Vec<u32> = Vec::new();
        let mut stack: Vec<u32> = Vec::new();
        for y in FLOOR..NY {
            for z in bz0..=bz1 {
                for x in bx0..=bx1 {
                    let i = idx(x, y, z);
                    let m = w.mat[i];
                    if m == 0 || m == 1 || self.dist[i] != 255 || self.seen[i] != 0 {
                        continue;
                    }
                    let mut comp = Vec::new();
                    stack.clear();
                    stack.push(i as u32);
                    self.seen[i] = 1;
                    touched.push(i as u32);
                    while let Some(j) = stack.pop() {
                        comp.push(j);
                        let (jx, jy, jz) = crate::world::xyz(j as usize);
                        let met = is_metal(w.mat[j as usize]);
                        let mut try_n = |a: i32, b: i32, c: i32, metal_only: bool| {
                            if !in_bounds(a, b, c) {
                                return;
                            }
                            let q = idx(a, b, c);
                            let m = w.mat[q];
                            if m == 0 || m == 1 || self.dist[q] != 255 || self.seen[q] != 0 {
                                return;
                            }
                            if metal_only && !is_metal(m) {
                                return;
                            }
                            self.seen[q] = 1;
                            touched.push(q as u32);
                            stack.push(q as u32);
                        };
                        for (a, b, c) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                            try_n(jx + a, jy + b, jz + c, false);
                        }
                        if met {
                            for (a, b, c) in EDGE {
                                try_n(jx + a, jy + b, jz + c, true);
                            }
                        }
                    }
                    comps.push(comp);
                }
            }
        }
        for i in touched {
            self.seen[i as usize] = 0;
        }
        comps
    }
}
