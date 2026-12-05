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
    /// While a window move is being prepared: every region a run recomputed (the move copies them again).
    pub log: Option<Vec<Region>>,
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

/// `f(0..n)` on the pool, or on a few threads of our own off the main thread.
fn par_run(par: bool, n: usize, f: &(dyn Fn(usize) + Sync)) {
    if par {
        crate::pool::Pool::get().run(n, f);
        return;
    }
    let th = 4usize;
    std::thread::scope(|s| {
        for t in 0..th {
            s.spawn(move || {
                let mut i = t;
                while i < n {
                    f(i);
                    i += th;
                }
            });
        }
    });
}

#[inline]
fn is_metal(m: u8) -> bool {
    m != 0 && material(m).class & class::METAL != 0
}

impl Stability {
    pub fn new() -> Self {
        Stability { log: None,
            dist: vec![255; N], levels: (0..LEVELS).map(|_| Vec::new()).collect(), seen: vec![0; N] }
    }

    /// The window moved by `d` cells (big worlds): keep the support costs of the cells both windows share. The
    /// caller then reruns the new slabs (`Region` around them), which resets their cells.
    pub fn shift(&mut self, d: (i32, i32, i32)) {
        crate::world::shift_grid(&mut self.dist, d);
    }

    /// Recompute support inside `r` and return every unsupported connected component (cell indices).
    /// The caller removes those cells from the world (they become loose bodies).
    pub fn run(&mut self, w: &World, r: Region) -> Vec<Vec<u32>> {
        self.run_mat(&w.mat, &w.floor, r, true)
    }

    /// `run` on a bare window-sized material array. `par` uses the shared pool (main thread); off the main thread
    /// (a window move preparing its next cells) it uses threads of its own.
    /// `floor` is what lies under the window per column (`World::floor`): a column only stands on the window floor
    /// where that is solid (a big-world window up in the air holds nothing up).
    pub fn run_mat(&mut self, mat: &[u8], floor: &[u8], r: Region, par: bool) -> Vec<Vec<u32>> {
        if let Some(l) = &mut self.log {
            l.push(r);
        }
        let whole = r.x0 <= 0 && r.z0 <= 0 && r.x1 >= NX - 1 && r.z1 >= NZ - 1;
        let (bx0, bx1, bz0, bz1) = (r.x0.max(0), r.x1.min(NX - 1), r.z0.max(0), r.z1.min(NZ - 1));
        for l in &mut self.levels {
            l.clear();
        }
        // grounded runs: a solid column standing on the window floor is held at cost 0 all the way up (load sits on
        // what is below), so it is filled directly, layer by layer; only its cells that touch something not yet held
        // go in the queue. Big-world terrain is millions of such cells, and queueing them all made window moves slow.
        let soft = |m: u8| m != 0 && m != 1 && material(m).class & class::LOOT == 0;
        // both passes run in parallel over bands of z rows: each band writes only its own rows of `dist` and keeps
        // its own seed list (merged in band order, so the result does not depend on scheduling)
        const BAND: i32 = 8;
        let bands = ((bz1 - bz0 + 1 + BAND - 1) / BAND).max(0) as usize;
        let dptr = self.dist.as_mut_ptr() as usize;
        let seeds: Vec<std::sync::Mutex<Vec<u32>>> = (0..bands).map(|_| std::sync::Mutex::new(Vec::new())).collect();
        let rw = (bx1 - bx0 + 1).max(0) as usize;
        par_run(par, bands, &|bi| {
            let (z0, z1) = (bz0 + bi as i32 * BAND, (bz0 + (bi as i32 + 1) * BAND - 1).min(bz1));
            let mut grounded: Vec<bool> = (z0..=z1).flat_map(|z| (bx0..=bx1).map(move |x| floor[(x + NX * z) as usize] != 0)).collect();
            let mut out = Vec::new();
            for y in 0..NY {
                for z in z0..=z1 {
                    let row = idx(0, y, z);
                    let gr = (z - z0) as usize * rw;
                    for x in bx0..=bx1 {
                        let i = row + x as usize;
                        let m = mat[i];
                        let g = &mut grounded[gr + (x - bx0) as usize];
                        *g = *g && soft(m);
                        // the window floor rests on what lies below the window (`World::get` reads bedrock there):
                        // big-world terrain windows hold no bedrock voxels of their own
                        let v = if m == 1 || *g { 0 } else { 255 };
                        if m == 1 && (y == FLOOR - 1 || x < 2 || z < 2 || x >= NX - 2 || z >= NZ - 2) {
                            out.push(i as u32);
                        }
                        // SAFETY: each band writes only its own z rows of `dist`, which outlives the run
                        unsafe { *(dptr as *mut u8).add(i) = v };
                    }
                }
            }
            *seeds[bi].lock().unwrap() = out;
        });
        let dist = &self.dist;
        par_run(par, bands, &|bi| {
            let (z0, z1) = (bz0 + bi as i32 * BAND, (bz0 + (bi as i32 + 1) * BAND - 1).min(bz1));
            let open = |x: i32, y: i32, z: i32| {
                if x < bx0 || x > bx1 || z < bz0 || z > bz1 || y < 0 || y >= NY {
                    return false;
                }
                let j = idx(x, y, z);
                let m = mat[j];
                m != 0 && m != 1 && dist[j] != 0
            };
            let mut out = Vec::new();
            for y in 0..NY {
                for z in z0..=z1 {
                    let row = idx(0, y, z);
                    for x in bx0..=bx1 {
                        let i = row + x as usize;
                        let m = mat[i];
                        if m == 0 || m == 1 || dist[i] != 0 {
                            continue;
                        }
                        let mut f = open(x, y + 1, z) || open(x - 1, y, z) || open(x + 1, y, z) || open(x, y, z - 1) || open(x, y, z + 1);
                        if !f && is_metal(m) {
                            f = EDGE.iter().any(|&(a, b, c)| open(x + a, y + b, z + c));
                        }
                        if f {
                            out.push(i as u32);
                        }
                    }
                }
            }
            seeds[bi].lock().unwrap().extend(out);
        });
        for sd in seeds {
            self.levels[0].extend(sd.into_inner().unwrap());
        }
        if !whole {
            let seed = |x: i32, y: i32, z: i32, levels: &mut Vec<Vec<u32>>, dist: &Vec<u8>| {
                if x < 0 || z < 0 || x >= NX || z >= NZ {
                    return;
                }
                let i = idx(x, y, z);
                let m = mat[i];
                if m != 0 && m != 1 && (dist[i] as usize) < LEVELS {
                    levels[dist[i] as usize].push(i as u32);
                }
            };
            for y in 0..NY {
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
                let sm = mat[i];
                let loot_src = material(sm).class & class::LOOT != 0;
                let relax = |x: i32, y: i32, z: i32, nd: usize, metal_only: bool, s: &mut Self| {
                    if !inside(x, y, z) {
                        return;
                    }
                    let j = idx(x, y, z);
                    let m = mat[j];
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
        for y in 0..NY {
            for z in bz0..=bz1 {
                for x in bx0..=bx1 {
                    let i = idx(x, y, z);
                    let m = mat[i];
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
                        let met = is_metal(mat[j as usize]);
                        let mut try_n = |a: i32, b: i32, c: i32, metal_only: bool| {
                            if !in_bounds(a, b, c) {
                                return;
                            }
                            let q = idx(a, b, c);
                            let m = mat[q];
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

// ---------- debug ----------

use crate::probe::{box_edges, cell_pos, world_mark, CounterDef, FieldDef, Mark, Ramp, Shape, ShapeDef, SystemDebug, Target, View};

fn dbg_boxes(g: &crate::game::Game, _: &View, out: &mut Vec<Shape>) {
    let s = crate::world::VS;
    let top = crate::world::NY as f32 * s;
    for b in &g.world.stab_boxes {
        let (x0, x1, z0, z1) = (b[0] as f32 * s, (b[1] + 1) as f32 * s, b[2] as f32 * s, (b[3] + 1) as f32 * s);
        let c = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| crate::math::v3(if i & 1 != 0 { x1 } else { x0 }, if i & 2 != 0 { top } else { 0.0 }, if i & 4 != 0 { z1 } else { z0 }));
        box_edges(c, [1.0, 0.3, 0.8], out);
    }
}
fn dbg_wear(g: &crate::game::Game, v: &View, out: &mut Vec<Mark>) {
    for (&k, &w) in g.wear.iter() {
        if g.world.mat[k] != 0 && out.len() < v.budget && v.sees(cell_pos(k)) {
            out.push(world_mark(k, w));
        }
    }
}
fn dbg_inspect(g: &crate::game::Game, t: Target, out: &mut Vec<(String, String)>) {
    if let Target::World(k) = t {
        let mt = crate::material::material(g.world.mat[k]);
        out.push(("material".into(), format!("{} (#{}) · tier {} · span {} · frag {}", mt.name, g.world.mat[k], mt.tier, mt.span, mt.frag)));
        if let Some(w) = g.wear.get(&k) {
            out.push(("wear".into(), format!("{w:.2}")));
        }
        if g.world.crack[k] > 0 {
            out.push(("crack".into(), format!("{}", g.world.crack[k])));
        }
    }
}
pub static DEBUG: SystemDebug = SystemDebug {
    name: "Structure",
    bit: crate::probe::sys::STRUCTURE,
    fields: &[FieldDef { id: "wear", name: "Surface wear", unit: "", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_wear }],
    vectors: &[],
    shapes: &[ShapeDef { id: "support", name: "Pending support checks", collect: dbg_boxes }],
    counters: &[CounterDef { name: "pending support boxes", unit: "", get: |g| g.world.stab_boxes.len() as f32 }],
    inspect: dbg_inspect,
};
