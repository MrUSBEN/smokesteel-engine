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
/// A fluid within this many kelvin of its setting point counts as setting (see `update_casts`).
const SETTING_K: f32 = 2.0;
/// Casts bigger than this stay part of the world (a lava field is ground, not an object).
pub const CAST_MAX: usize = 30_000;
/// Casts smaller than this stay where they set: a splash of droplets is a spatter on the floor, not a heap of
/// one-voxel pebbles.
pub const CAST_MIN: usize = 4;
/// Share of a loose piece's outer faces the cast must cover for the piece to be frozen into it.
pub const EMBED: f32 = 0.6;

const NB6: [(i32, i32, i32); 6] = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];

impl Game {
    /// Remember world cell `k` as formed by a process just now.
    pub(crate) fn mark_cast(&mut self, k: usize) {
        let m = self.world.mat[k];
        if m > 1 && material(m).class & class::GRAIN == 0 && self.detail_on(crate::detail::CASTING) {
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
        // fluid that is setting (at its setting point, giving up its latent heat) or drying: a cast it touches is
        // still forming. Fluid well above its setting point (water in a warm room by a block of ice) does not count.
        let mut wet: HashSet<usize> = HashSet::new();
        for i in 0..self.water.n {
            let fd = &FLUIDS[self.water.kind[i] as usize];
            if fd.freeze == 0 || material(fd.freeze).class & class::GRAIN != 0 {
                continue;
            }
            let setting = fd.dry > 0.0 || (fd.melt.is_finite() && self.water.temp[i] < fd.melt + fd.therm.lk() + SETTING_K);
            if !setting {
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
            let near = |set: &HashSet<usize>| {
                comp.iter().any(|&c| {
                    let (x, y, z) = xyz(c);
                    set.contains(&c) || NB6.iter().any(|&(a, b, d)| in_bounds(x + a, y + b, z + d) && set.contains(&idx(x + a, y + b, z + d)))
                })
            };
            let touching = near(&wet);
            if cured && !touching {
                if (CAST_MIN..=CAST_MAX).contains(&comp.len()) {
                    ready.push(comp);
                } else {
                    // too big to move (ground) or too small to be a piece (spatter): it stays for good
                    for c in comp {
                        self.cast.remove(&c);
                        // now it is ordinary world: let the support rule judge it
                        let (x, y, z) = xyz(c);
                        self.world.mark_stab(x, y, z);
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

    /// A cured cast leaves the world as one loose body. Loose pieces it set around (a ball in a pool that froze)
    /// are frozen into it and come along as part of the same body; what it only set against (the crate the water was
    /// in) stays its own piece, so the block can be lifted out.
    fn release_cast(&mut self, comp: Vec<usize>) {
        if let Some(&k0) = comp.first() {
            let (n, name) = (comp.len(), material(self.world.mat[k0]).name);
            self.events.log(self.now, "Casts", "loose", crate::probe::cell_pos(k0), || format!("{n} cells of {name} came loose as a body"));
        }
        let mut cells = Vec::with_capacity(comp.len());
        let inside: HashSet<usize> = comp.iter().copied().collect();
        let mut taken: Vec<u32> = Vec::new();
        let mut extra: Vec<Cell> = Vec::new();
        let mut used: HashSet<usize> = inside.clone();
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for &i in &comp {
            let (x, y, z) = xyz(i);
            for (a, v) in [x, y, z].into_iter().enumerate() {
                lo[a] = lo[a].min(v);
                hi[a] = hi[a].max(v);
            }
        }
        let vs = crate::world::VS;
        let blo = crate::math::v3(lo[0] as f32 * vs, lo[1] as f32 * vs, lo[2] as f32 * vs);
        let bhi = crate::math::v3((hi[0] + 1) as f32 * vs, (hi[1] + 1) as f32 * vs, (hi[2] + 1) as f32 * vs);
        for b in &mut self.bodies {
            // a cold piece the cast reaches thaws (its cells may join the cast)
            if b.is_cold() && !(b.pos.x + b.rad < blo.x || b.pos.x - b.rad > bhi.x || b.pos.y + b.rad < blo.y || b.pos.y - b.rad > bhi.y || b.pos.z + b.rad < blo.z || b.pos.z - b.rad > bhi.z) {
                b.thaw();
            }
        }
        for b in &self.bodies {
            if b.pos.x + b.rad < blo.x || b.pos.x - b.rad > bhi.x || b.pos.y + b.rad < blo.y || b.pos.y - b.rad > bhi.y || b.pos.z + b.rad < blo.z || b.pos.z - b.rad > bhi.z {
                continue;
            }
            // the body's cells in world cells; it joins only if it is embedded: most of its faces that are not
            // against itself are against the cast (a ball frozen in the block), not something it was merely set
            // against (the crate the water froze in, the floor under a puddle)
            let mut mine = Vec::new();
            for k in 0..b.gm.len() {
                if b.gm[k] == 0 {
                    continue;
                }
                let (lx, ly, lz) = b.cell_of(k);
                let p = b.to_world(crate::math::v3((lx as f32 + 0.5) * vs, (ly as f32 + 0.5) * vs, (lz as f32 + 0.5) * vs));
                let (wx, wy, wz) = p.cell();
                if !in_bounds(wx, wy, wz) {
                    continue;
                }
                mine.push((idx(wx, wy, wz), wx, wy, wz, k));
            }
            let own: HashSet<usize> = mine.iter().map(|m| m.0).collect();
            let (mut cast_f, mut other_f) = (0usize, 0usize);
            for &(_, wx, wy, wz, _) in &mine {
                for &(a, bb, d) in &NB6 {
                    if !in_bounds(wx + a, wy + bb, wz + d) {
                        other_f += 1;
                        continue;
                    }
                    let j = idx(wx + a, wy + bb, wz + d);
                    if inside.contains(&j) {
                        cast_f += 1;
                    } else if !own.contains(&j) {
                        other_f += 1;
                    }
                }
            }
            if cast_f == 0 || (cast_f as f32) < EMBED * (cast_f + other_f) as f32 {
                continue;
            }
            taken.push(b.id);
            for (wi, wx, wy, wz, k) in mine {
                if used.insert(wi) {
                    extra.push(Cell { i: wx, j: wy, k: wz, m: b.gm[k], s: b.gs[k], cr: b.gc[k], bu: b.gb[k], heat: b.heat.get(&k).copied().unwrap_or(f32::NAN), fire: b.fire.get(&k).copied().unwrap_or(0.0) });
                }
            }
        }
        for id in taken {
            self.remove_body(id);
        }
        let mut c = V3::ZERO;
        for &i in &comp {
            let (x, y, z) = xyz(i);
            let w = &self.world;
            cells.push(Cell { i: x, j: y, k: z, m: w.mat[i], s: w.shade[i], cr: w.crack[i], bu: w.burn[i], heat: self.heat.get(&i).copied().unwrap_or(f32::NAN), fire: self.fires.get(&i).copied().unwrap_or(0.0) });
            c = c + crate::math::v3((x as f32 + 0.5) * crate::world::VS, (y as f32 + 0.5) * crate::world::VS, (z as f32 + 0.5) * crate::world::VS);
        }
        for &i in &comp {
            let (x, y, z) = xyz(i);
            self.sheet_loss(i);
            self.world.clear_cell(i);
            self.heat.remove(&i);
            self.fires.remove(&i);
            self.world.mark_dirty(x, y, z);
            self.world.mark_stab(x, y, z);
        }
        cells.extend(extra);
        let n = cells.len() as f32;
        if self.build_body(&cells, WORLD_FRAME, Some(V3::ZERO), Some(V3::ZERO)).is_some() {
            self.wake_near(c * (1.0 / comp.len() as f32), 0.3 + n.cbrt() * crate::world::VS);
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

// ---------- debug ----------

use crate::probe::{cell_pos, world_mark, CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, View};

fn dbg_age(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (&k, &t0) in g.cast.iter() {
        if out.len() < v.budget && v.sees(cell_pos(k)) {
            out.push(world_mark(k, g.now - t0));
        }
    }
}
fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    if let Target::World(k) = t {
        if let Some(t0) = g.cast.get(&k) {
            out.push(("cast".into(), format!("formed {:.1} s ago (cures at {CURE_T} s)", g.now - t0)));
        }
    }
}
pub static DEBUG: SystemDebug = SystemDebug {
    name: "Casts",
    bit: crate::probe::sys::CASTS,
    fields: &[FieldDef { id: "cast", name: "Cast age (forming solids)", unit: "s", lo: 0.0, hi: 3.0, ramp: Ramp::Seq, sample: dbg_age }],
    vectors: &[],
    shapes: &[],
    counters: &[CounterDef { name: "forming cast cells", unit: "", get: |g| g.cast.len() as f32 }],
    inspect: dbg_inspect,
};
