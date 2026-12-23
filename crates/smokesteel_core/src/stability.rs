//! Structural support.
//!
//! 0-1 BFS from bedrock: load sits on what is below (moving up costs 0), moving sideways or hanging down costs 1
//! per cell. A voxel holds only if its cost stays within its material's span. Loot only rests on things and never
//! holds anything up. Metal also connects across voxel edges (a stepped dent stays one piece); a diagonal step with
//! two horizontal components costs 2, so cost is never less than horizontal distance.
//!
//! Because of that bound, after an edit only a box around it needs recomputing: `MAX_SPAN + 2` cells sideways and
//! below, and up to the first all-air layer above (moving up is free, so everything stacked on the edit counts).
//! Nothing farther away can have been supported through the edited cells. The box is copied out of the paged world
//! (`World::read_box`), solved densely, and its support costs written back to `Stability::dist` (a paged layer over
//! global cells; cells never checked read 0, standing, as everything the generator made stands).
//!
//! In play the main thread copies only the stored pages in the columns over each edit box (`SnapSrc::take`); a
//! worker finds the box's top, fills in generated pages (`SnapSrc::fill`) and solves; the game applies what it found
//! a fixed number of ticks later, more for a bigger box (`Game::stab_job`, `STAB_CELLS_PER_TICK`), so a check over a
//! burning house does not stall a frame and replays stay the same.

use crate::material::{class, material, INTACT_SPAN, MAX_SPAN};
use crate::world::{idx, Def, Layer, World, NX, NY, NZ};

const EDGE: [(i32, i32, i32); 12] = [
    (-1, -1, 0), (-1, 1, 0), (1, -1, 0), (1, 1, 0),
    (-1, 0, -1), (-1, 0, 1), (1, 0, -1), (1, 0, 1),
    (0, -1, -1), (0, -1, 1), (0, 1, -1), (0, 1, 1),
];
const LEVELS: usize = MAX_SPAN as usize + 4;
/// Highest a box reaches above its edits (cells) when looking for the first all-air layer.
const MAX_UP: i32 = 4096;

pub struct Stability {
    /// Support cost per global cell (255 = unsupported). Must persist between runs: cells just outside a recomputed
    /// box seed it with their stored cost.
    pub dist: Layer,
    levels: Vec<Vec<u32>>,
}

impl Default for Stability {
    fn default() -> Self {
        Self::new()
    }
}

/// A box copied out of the world, ready to solve off the main thread.
pub struct Snap {
    lo: [i32; 3],
    n: [i32; 3],
    r: Region,
    mat: Vec<u8>,
    /// 1 where the cell is as generated and undamaged (spans `MAX_SPAN`).
    intact: Vec<u8>,
}

impl Snap {
    /// Cells in the box (with its border).
    pub fn cells(&self) -> usize {
        self.mat.len()
    }
}

/// The stored pages in the columns over an edit box (everything a support path through it can reach, at any height),
/// copied on the main thread; `fill` finds the box's top (`Region::around`) and turns it into a `Snap` on any thread.
/// The generator runs there for pages never stored (10+ ms over a fresh building, 15 ms for a barrage's tops).
pub struct SnapSrc {
    b: [i32; 6],
    bounded: bool,
    mat: Layer,
    crack: Layer,
    burn: Layer,
}

impl SnapSrc {
    /// `bounded`: the box stops at the change's reach above it (the big world, where `coarse.rs` has already
    /// broken off whatever lost its path to the ground); otherwise it reaches up to the first all-air layer.
    pub fn take(w: &World, b: [i32; 6], bounded: bool) -> Self {
        let m = MAX_SPAN as i32 + 2;
        let lo = [b[0] - m - 1, (b[4] - m).max(w.floor()) - 1, b[2] - m - 1];
        let up = if bounded { m } else { MAX_UP };
        let n = [b[1] - b[0] + 2 * m + 3, b[5] + up + 2 - lo[1], b[3] - b[2] + 2 * m + 3];
        SnapSrc { b, bounded, mat: w.mat.snapshot(lo, n), crack: w.crack.snapshot(lo, n), burn: w.burn.snapshot(lo, n) }
    }
    /// Columns the check covers.
    pub fn columns(&self) -> usize {
        let m = MAX_SPAN as i32 + 2;
        ((self.b[1] - self.b[0] + 2 * m + 1) * (self.b[3] - self.b[2] + 2 * m + 1)) as usize
    }
    /// About how many cells it will solve (the box reaches some way over its edits: a storey or two).
    pub fn cells_guess(&self) -> usize {
        let m = MAX_SPAN as i32 + 2;
        self.columns() * (self.b[5] - self.b[4] + m + 120) as usize
    }
    pub fn fill(self) -> Snap {
        let r = if self.bounded {
            let (b, m) = (self.b, MAX_SPAN as i32 + 2);
            Region { x0: b[0] - m, x1: b[1] + m, z0: b[2] - m, z1: b[3] + m, y0: (b[4] - m).max(self.mat.floor()), y1: b[5] + m }
        } else {
            Region::around_in(&self.mat, self.b)
        };
        snap_from(&self.mat, &self.crack, &self.burn, r)
    }
}

/// Copy box `r` (plus a one-cell border) out of the world: materials, and which cells are intact. Rows of the box
/// are read in parallel on the pool.
pub fn snap(w: &World, r: Region) -> Snap {
    snap_from(&w.mat, &w.crack, &w.burn, r)
}

fn snap_from(wmat: &Layer, wcrack: &Layer, wburn: &Layer, r: Region) -> Snap {
    let lo = [r.x0 - 1, r.y0 - 1, r.z0 - 1];
    let n = [r.x1 - r.x0 + 3, r.y1 - r.y0 + 3, r.z1 - r.z0 + 3];
    let len = (n[0] * n[1] * n[2]) as usize;
    let mut mat = vec![0u8; len];
    let mut intact = vec![0u8; len];
    const ROWS: i32 = 8;
    let layer = (n[0] * n[2]) as usize;
    let mut parts: Vec<(i32, &mut [u8], &mut [u8])> =
        mat.chunks_mut(layer * ROWS as usize).zip(intact.chunks_mut(layer * ROWS as usize)).enumerate().map(|(k, (m, d))| (k as i32 * ROWS, m, d)).collect();
    crate::pool::par_each(&mut parts, |_, (y0, m, d)| {
        let ny = (m.len() / layer) as i32;
        let (l, nn) = ([lo[0], lo[1] + *y0, lo[2]], [n[0], ny, n[2]]);
        // built as generated and not damaged: counts as properly built (beams, lintels, joists the voxels do not
        // show), so it spans `MAX_SPAN`; damaged, burnt through (char 15) or player-made cells span what their
        // material does (surface char is a look: a block fire chars a house black without bringing it down,
        // 2026-12-17)
        wmat.read_box_with(l, nn, m, Some(&mut **d), &|_, _| true);
        let mut ck = vec![0u8; m.len()];
        wcrack.read_box(l, nn, &mut ck);
        let mut bu = vec![0u8; m.len()];
        wburn.read_box(l, nn, &mut bu);
        for i in 0..m.len() {
            d[i] = (d[i] != 0 && d[i] == m[i] && ck[i] == 0 && bu[i] < crate::fire::BURNT_THROUGH) as u8;
        }
    });
    Snap { lo, n, r, mat, intact }
}

/// Inclusive global cell box.
#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
    pub y0: i32,
    pub y1: i32,
}

impl Region {
    /// The test room's volume.
    pub fn whole() -> Self {
        Region { x0: 0, x1: NX - 1, z0: 0, z1: NZ - 1, y0: 0, y1: NY - 1 }
    }
    /// The edit box `b` (x0, x1, z0, z1, y0, y1) grown by the reach of any support path: `MAX_SPAN + 2` sideways and
    /// below, and up to the first layer of the grown box that is all air.
    pub fn around(w: &World, b: [i32; 6]) -> Self {
        Self::around_in(&w.mat, b)
    }
    /// `around`, reading materials from `mat`.
    pub fn around_in(mat: &Layer, b: [i32; 6]) -> Self {
        let m = MAX_SPAN as i32 + 2;
        let (x0, x1, z0, z1) = (b[0] - m, b[1] + m, b[2] - m, b[3] + m);
        let n = [x1 - x0 + 1, 1, z1 - z0 + 1];
        let mut layer = vec![0u8; (n[0] * n[2]) as usize];
        let mut y1 = b[5];
        while y1 < b[5] + MAX_UP {
            y1 += 1;
            mat.read_box([x0, y1, z0], n, &mut layer);
            if layer.iter().all(|&v| v == 0) {
                break;
            }
        }
        Region { x0, x1, z0, z1, y0: (b[4] - m).max(mat.floor()), y1 }
    }
}

#[inline]
fn is_metal(m: u8) -> bool {
    m != 0 && material(m).class & class::METAL != 0
}

impl Stability {
    pub fn new() -> Self {
        Stability { dist: Layer::new(Def::Const(0)), levels: (0..LEVELS).map(|_| Vec::new()).collect() }
    }

    /// Recompute support inside `r` and return every unsupported connected component (global cell ids).
    /// The caller removes those cells from the world (they become loose bodies).
    pub fn run(&mut self, w: &World, r: Region) -> Vec<Vec<usize>> {
        self.solve(snap(w, r))
    }

    /// Solve a box copied by `snap` (reads and writes only `self`: runs on a worker). The box's border only seeds:
    /// its stored costs are kept.
    pub fn solve(&mut self, s: Snap) -> Vec<Vec<usize>> {
        let Snap { lo, n, r, mat, intact } = s;
        let len = mat.len();
        let t0 = std::time::Instant::now();
        let mut dist = vec![0u8; len];
        self.dist.read_box(lo, n, &mut dist);
        let t_def = t0.elapsed();
        let (sx, sy) = (1usize, (n[0] * n[2]) as usize);
        let sz = n[0] as usize;
        let at = |x: i32, y: i32, z: i32| (x + n[0] * (z + n[2] * y)) as usize;
        let inside = |x: i32, y: i32, z: i32| x >= 1 && y >= 1 && z >= 1 && x < n[0] - 1 && y < n[1] - 1 && z < n[2] - 1;
        for l in &mut self.levels {
            l.clear();
        }
        for y in 0..n[1] {
            for z in 0..n[2] {
                for x in 0..n[0] {
                    let i = at(x, y, z);
                    let m = mat[i];
                    if m == 0 {
                        dist[i] = 255;
                    } else if m == 1 {
                        dist[i] = 0;
                        self.levels[0].push(i as u32);
                    } else if inside(x, y, z) {
                        dist[i] = 255;
                    } else if (dist[i] as usize) < LEVELS {
                        self.levels[dist[i] as usize].push(i as u32);
                    }
                }
            }
        }
        let _ = (sx, sz);
        // grounded columns: solid cells stacked on something at cost 0 (bedrock, or a border cell that stands) are
        // held at cost 0 all the way up (load sits on what is below), filled directly instead of through the queue
        // (a box's ground is most of its cells); only those touching something not yet held are queued
        let soft = |m: u8| m != 0 && m != 1 && material(m).class & class::LOOT == 0;
        let mut grounded = vec![false; len];
        for z in 1..n[2] - 1 {
            for x in 1..n[0] - 1 {
                let b = at(x, 0, z);
                if dist[b] != 0 || mat[b] == 0 {
                    continue;
                }
                let mut y = 1;
                while y < n[1] - 1 {
                    let i = at(x, y, z);
                    if !soft(mat[i]) {
                        break;
                    }
                    dist[i] = 0;
                    grounded[i] = true;
                    y += 1;
                }
            }
        }
        for y in 1..n[1] - 1 {
            for z in 1..n[2] - 1 {
                for x in 1..n[0] - 1 {
                    let i = at(x, y, z);
                    if !grounded[i] {
                        continue;
                    }
                    let open = |j: usize| dist[j] == 255 && mat[j] != 0 && mat[j] != 1;
                    let mut f = open(i + sy) || open(i - 1) || open(i + 1) || open(i - n[0] as usize) || open(i + n[0] as usize) || open(i - sy);
                    if !f && is_metal(mat[i]) {
                        f = EDGE.iter().any(|&(a, b, c)| inside(x + a, y + b, z + c) && open(at(x + a, y + b, z + c)));
                    }
                    if f {
                        self.levels[0].push(i as u32);
                    }
                }
            }
        }
        drop(grounded);
        for d in 0..LEVELS {
            let mut k = 0;
            while k < self.levels[d].len() {
                let i = self.levels[d][k] as usize;
                k += 1;
                if dist[i] as usize != d {
                    continue;
                }
                let (x, y, z) = (i as i32 % n[0], i as i32 / sy as i32, (i as i32 / n[0]) % n[2]);
                let sm = mat[i];
                let loot_src = material(sm).class & class::LOOT != 0;
                let mut relax = |x: i32, y: i32, z: i32, nd: usize, metal_only: bool, levels: &mut Vec<Vec<u32>>| {
                    if !inside(x, y, z) {
                        return;
                    }
                    let j = at(x, y, z);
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
                    let span = if intact[j] != 0 { if mt.class & class::METAL != 0 { MAX_SPAN } else { INTACT_SPAN.max(mt.span) } } else { mt.span };
                    if nd > span as usize || nd >= dist[j] as usize {
                        return;
                    }
                    dist[j] = nd as u8;
                    levels[nd].push(j as u32);
                };
                let lv = &mut self.levels;
                relax(x, y + 1, z, d, false, lv);
                let d1 = d + 1;
                if d1 >= LEVELS {
                    continue;
                }
                // metal hanging under metal is in tension (a cut mast leg hangs from its ring beams): free, like
                // standing on something; anything else hanging costs a cell
                if is_metal(sm) && y >= 1 && is_metal(mat[at(x, y - 1, z)]) {
                    relax(x, y - 1, z, d, true, lv);
                } else {
                    relax(x, y - 1, z, d1, false, lv);
                }
                relax(x - 1, y, z, d1, false, lv);
                relax(x + 1, y, z, d1, false, lv);
                relax(x, y, z - 1, d1, false, lv);
                relax(x, y, z + 1, d1, false, lv);
                if is_metal(sm) {
                    for (a, b, c) in EDGE {
                        let nd = if b != 0 { d1 } else { d + 2 };
                        if nd < LEVELS {
                            relax(x + a, y + b, z + c, nd, true, lv);
                        }
                    }
                }
            }
        }
        let t_solve = t0.elapsed();
        // unsupported components (inside the box only: everything outside still stands)
        let mut comps = Vec::new();
        let mut seen = vec![false; len];
        let mut stack: Vec<usize> = Vec::new();
        let gid = |i: usize| {
            let i = i as i32;
            idx(lo[0] + i % n[0], lo[1] + i / (n[0] * n[2]), lo[2] + (i / n[0]) % n[2])
        };
        for y in 1..n[1] - 1 {
            for z in 1..n[2] - 1 {
                for x in 1..n[0] - 1 {
                    let i = at(x, y, z);
                    let m = mat[i];
                    if m == 0 || m == 1 || dist[i] != 255 || seen[i] {
                        continue;
                    }
                    let mut comp = Vec::new();
                    stack.clear();
                    stack.push(i);
                    seen[i] = true;
                    while let Some(j) = stack.pop() {
                        comp.push(gid(j));
                        let jj = j as i32;
                        let (jx, jy, jz) = (jj % n[0], jj / (n[0] * n[2]), (jj / n[0]) % n[2]);
                        let met = is_metal(mat[j]);
                        let mut try_n = |a: i32, b: i32, c: i32, metal_only: bool| {
                            if !inside(a, b, c) {
                                return;
                            }
                            let q = at(a, b, c);
                            let m = mat[q];
                            if m == 0 || m == 1 || dist[q] != 255 || seen[q] {
                                return;
                            }
                            if metal_only && !is_metal(m) {
                                return;
                            }
                            seen[q] = true;
                            stack.push(q);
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
        // write the box's costs back (air stores 0, so untouched air never makes pages)
        let ni = [n[0] - 2, n[1] - 2, n[2] - 2];
        let mut out = vec![0u8; (ni[0] * ni[1] * ni[2]) as usize];
        for y in 0..ni[1] {
            for z in 0..ni[2] {
                for x in 0..ni[0] {
                    let i = at(x + 1, y + 1, z + 1);
                    out[(x + ni[0] * (z + ni[2] * y)) as usize] = if mat[i] == 0 { 0 } else { dist[i] };
                }
            }
        }
        self.dist.write_box([r.x0, r.y0, r.z0], ni, &out);
        if std::env::var_os("SMOKESTEEL_STABDBG").is_some() {
            eprintln!("stab {}x{}x{} = {} cells: read costs {:?} solve {:?} total {:?}", n[0], n[1], n[2], len, t_def, t_solve - t_def, t0.elapsed());
        }
        comps
    }
}

// ---------- debug ----------

use crate::probe::{box_edges, cell_pos, world_mark, CounterDef, FieldDef, Mark, Ramp, Shape, ShapeDef, SystemDebug, Target, View};

fn dbg_boxes(g: &crate::game::Game, _: &View, out: &mut Vec<Shape>) {
    let s = crate::world::VS;
    for b in &g.world.stab_boxes {
        let (x0, x1, z0, z1) = (b[0] as f32 * s, (b[1] + 1) as f32 * s, b[2] as f32 * s, (b[3] + 1) as f32 * s);
        let (y0, y1) = (b[4] as f32 * s, (b[5] + 1) as f32 * s);
        let c = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| crate::math::v3(if i & 1 != 0 { x1 } else { x0 }, if i & 2 != 0 { y1 } else { y0 }, if i & 4 != 0 { z1 } else { z0 }));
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
