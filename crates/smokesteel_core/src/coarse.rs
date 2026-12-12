//! Coarse simulation layer (ENGINE-SPEC `[simlod]`): fire keeps going outside the active window.
//!
//! The window runs the full 5 cm fire (`fire.rs`). When burning voxels leave it, they are summed into 1 m coarse
//! cells (`CM`³ voxels): how much of the cell's flammable voxels is burnt (`t`) and how much is burning (`b`), as
//! fractions of the flammable voxels the cell held when it went coarse. Coarse cells tick at a low rate with the same
//! material numbers (a voxel burns for its `fuel` seconds), spread fire to neighbouring cells (fast upward, slow
//! downward) and burn their voxels away in the stored world as they go, so the far ground, far LOD and a later visit
//! all see the same charred gaps. When the window covers a coarse cell again it is up-converted: its still-burning
//! voxels are lit in the window and the full fire takes over.
//!
//! Which voxels burn first is a fixed hash of their global cell, so the result is stable however often the window
//! comes and goes ("plausible, not exact": the player only has to agree with what they last saw). Fires at the
//! window's edge feed the coarse cells beside it, so a fire crosses the edge both ways.

use std::collections::{HashMap, HashSet};

use crate::game::{Game, Light};
use crate::material::material;
use crate::math::{v3, V3};
use crate::outskirts::Outskirts;
use crate::store::Store;
use crate::world::{idx, in_bounds, xyz, NX, NY, NZ, VS};

/// Coarse cell edge in voxels (1 m).
pub const CM: i32 = 20;
/// Seconds between coarse steps.
pub const TICK: f32 = 0.5;
/// How fast fire takes new voxels inside a burning cell (per second, per burning share, times the unburnt share).
pub const SPREAD: f32 = 0.5;
/// Ignition progress per second a fully burning cell gives the cell above, beside and below it (ignites at 1).
pub const PRE_UP: f32 = 0.35;
pub const PRE_SIDE: f32 = 0.2;
pub const PRE_DOWN: f32 = 0.08;
/// Ignition progress lost per second by a cell nothing heats any more.
pub const PRE_COOL: f32 = 0.004;
/// Ignition progress per second one burning window voxel on the window's edge gives the coarse cell past it.
pub const PRE_EDGE: f32 = 0.02;
/// Share of a cell lit when fire spreads into it.
pub const SEED: f32 = 0.02;
/// Burnt share that has to build up before the stored voxels are edited again (limits far re-meshing).
const EDIT_STEP: f32 = 0.04;
/// Smoke and flames are shown for burning cells this close to the player (m); lights for this many of the nearest.
const SHOW_R: f32 = 450.0;
const LIGHTS: usize = 6;

pub type CKey = (i32, i32, i32);

#[derive(Clone, Copy, Debug)]
pub struct CCell {
    /// Burnt share of the flammable voxels the cell held when it went coarse (0..1).
    pub t: f32,
    /// Burning share.
    pub b: f32,
    /// Flammable voxels when it went coarse, and their mean fuel (s).
    pub n: u32,
    pub fuel: f32,
    /// `t` the stored voxels last matched.
    applied: f32,
}

#[derive(Default)]
pub struct Coarse {
    pub cells: HashMap<CKey, CCell>,
    /// Ignition progress of cells that are not burning yet.
    pub pre: HashMap<CKey, f32>,
    /// Cells known to hold nothing that burns.
    nofuel: HashSet<CKey>,
    acc: f32,
    /// Debug counters: cells burnt out, voxels the coarse fire removed from the store.
    pub burnt_out: u32,
    pub removed: u64,
    /// Worst tick so far (ms).
    pub worst_ms: f32,
}

impl Coarse {
    pub fn burning(&self) -> usize {
        self.cells.len()
    }
}

/// Coarse cell of a global voxel.
pub fn key_of(x: i32, y: i32, z: i32) -> CKey {
    (x.div_euclid(CM), y.div_euclid(CM), z.div_euclid(CM))
}

/// Fixed per-voxel order in which a cell's voxels burn (0..1).
pub fn order(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ (z as u32).wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

fn flammable(m: u8) -> bool {
    m > 1 && {
        let mt = material(m);
        mt.ignite > 0.0 && mt.fuel > 0.0
    }
}

/// Flammable voxels in cell `k` (outside the window box `wlo..whi`, global cells), and their mean fuel.
fn survey(store: &Store, k: CKey, wlo: [i32; 3], whi: [i32; 3]) -> (u32, f32) {
    let lo = [k.0 * CM, k.1 * CM, k.2 * CM];
    let hi = [lo[0] + CM, lo[1] + CM, lo[2] + CM];
    let (mut n, mut f) = (0u32, 0f32);
    store.read_box(lo, hi, |x, y, z, m| {
        if flammable(m) && !inside(wlo, whi, x, y, z) {
            n += 1;
            f += material(m).fuel;
        }
    });
    (n, if n > 0 { f / n as f32 } else { 0.0 })
}

#[inline]
pub(crate) fn inside(lo: [i32; 3], hi: [i32; 3], x: i32, y: i32, z: i32) -> bool {
    x >= lo[0] && y >= lo[1] && z >= lo[2] && x < hi[0] && y < hi[1] && z < hi[2]
}

pub(crate) fn window_box(o: (i32, i32, i32)) -> ([i32; 3], [i32; 3]) {
    ([o.0, o.1, o.2], [o.0 + NX, o.1 + NY, o.2 + NZ])
}

pub(crate) fn cell_overlaps(k: CKey, wlo: [i32; 3], whi: [i32; 3]) -> bool {
    let lo = [k.0 * CM, k.1 * CM, k.2 * CM];
    (0..3).all(|a| lo[a] < whi[a] && lo[a] + CM > wlo[a])
}

pub(crate) fn cell_within(k: CKey, wlo: [i32; 3], whi: [i32; 3]) -> bool {
    let lo = [k.0 * CM, k.1 * CM, k.2 * CM];
    (0..3).all(|a| lo[a] >= wlo[a] && lo[a] + CM <= whi[a])
}

/// Down-convert: the fires leaving the window (it moves by `d` cells from global origin `from`) become coarse cells.
/// The store already holds the window's voxels (saved at the start of the move).
pub fn down_convert(fires: &HashMap<usize, f32>, d: (i32, i32, i32), from: (i32, i32, i32), os: &mut Outskirts) {
    let mut count: HashMap<CKey, u32> = HashMap::new();
    for &k in fires.keys() {
        let (x, y, z) = xyz(k);
        if in_bounds(x - d.0, y - d.1, z - d.2) {
            continue;
        }
        *count.entry(key_of(x + from.0, y + from.1, z + from.2)).or_insert(0) += 1;
    }
    if count.is_empty() {
        return;
    }
    // the new window keeps its own voxels: survey only what lies outside it
    let to = (from.0 + d.0, from.1 + d.1, from.2 + d.2);
    let (wlo, whi) = window_box(to);
    for (k, nb) in count {
        let (n, fuel) = survey(&os.store, k, wlo, whi);
        if n == 0 {
            continue;
        }
        let b = (nb as f32 / n as f32).clamp(SEED.min(1.0), 1.0);
        let c = &mut os.coarse;
        c.pre.remove(&k);
        c.nofuel.remove(&k);
        match c.cells.get_mut(&k) {
            Some(e) => e.b = e.b.max(b).min(1.0 - e.t),
            None => {
                c.cells.insert(k, CCell { t: 0.0, b, n, fuel, applied: 0.0 });
            }
        }
    }
}

impl Game {
    /// Up-convert the coarse cells the window now covers: their burning voxels are lit in the window, the ones the
    /// coarse fire already spent are cleared. A cell the window covers whole goes back to the full fire; one on the
    /// edge stays coarse for the part outside.
    pub(crate) fn up_convert(&mut self, os: &mut Outskirts) {
        let (wlo, whi) = window_box(os.origin);
        let keys: Vec<CKey> = os.coarse.cells.keys().copied().filter(|&k| cell_overlaps(k, wlo, whi)).collect();
        for k in keys {
            let c = os.coarse.cells[&k];
            self.light_cell(k, c.t, c.b, os.origin);
            if cell_within(k, wlo, whi) {
                os.coarse.cells.remove(&k);
            }
        }
    }

    /// Light the voxels of coarse cell `k` inside the window whose burn order falls in `t..t + b` (spent below `t`).
    fn light_cell(&mut self, k: CKey, t: f32, b: f32, o: (i32, i32, i32)) {
        let lo = (k.0 * CM - o.0, k.1 * CM - o.1, k.2 * CM - o.2);
        let mut lit = 0;
        for y in lo.1.max(0)..(lo.1 + CM).min(NY) {
            for z in lo.2.max(0)..(lo.2 + CM).min(NZ) {
                for x in lo.0.max(0)..(lo.0 + CM).min(NX) {
                    let i = idx(x, y, z);
                    let m = self.world.mat[i];
                    if !flammable(m) {
                        continue;
                    }
                    let h = order(x + o.0, y + o.1, z + o.2);
                    if h < t {
                        self.world.clear_cell(i);
                        self.heat.remove(&i);
                        self.fires.remove(&i);
                    } else if h < t + b && !self.fires.contains_key(&i) {
                        let mt = material(m);
                        // the voxels first in line are nearly spent
                        let left = mt.fuel * ((h - t) / b.max(1e-3)).clamp(0.15, 1.0);
                        self.fires.insert(i, left);
                        let e = self.cell_e(i).max(mt.ignite);
                        self.heat.insert(i, e);
                        self.world.burn[i] = self.world.burn[i].max(6);
                        self.world.mark_dirty(x, y, z);
                        lit += 1;
                    }
                }
            }
        }
        if lit > 0 {
            self.stab_t = self.stab_t.max(0.3);
            self.events.log(self.now, "Fire", "up-convert", v3(lo.0 as f32 * VS, lo.1 as f32 * VS, lo.2 as f32 * VS), || format!("{lit} voxels of a coarse fire lit again in the window"));
        }
    }

    /// Step the coarse fire (every `TICK` s): burn, spread, edit the store, feed from the window's edge, and show
    /// smoke over burning cells.
    pub fn coarse_step(&mut self, dt: f32) {
        let Some(mut os) = self.outskirts.take() else { return };
        self.far_step(&mut os, dt);
        self.collapse_step(&mut os);
        os.coarse.acc += dt;
        if os.coarse.acc >= TICK {
            let h = os.coarse.acc.min(TICK * 4.0);
            os.coarse.acc = 0.0;
            let t0 = std::time::Instant::now();
            self.coarse_tick(&mut os, h);
            os.coarse.worst_ms = os.coarse.worst_ms.max(t0.elapsed().as_secs_f32() * 1e3);
        }
        self.outskirts = Some(os);
    }

    fn coarse_tick(&mut self, os: &mut Outskirts, h: f32) {
        let o = os.origin;
        let (wlo, whi) = window_box(o);
        // window fires on the edge push on the coarse cell past it
        if os.coarse.cells.len() + self.fires.len() > 0 {
            for &k in self.fires.keys() {
                let (x, y, z) = xyz(k);
                for (dx, dy, dz, w) in [(1, 0, 0, PRE_SIDE), (-1, 0, 0, PRE_SIDE), (0, 0, 1, PRE_SIDE), (0, 0, -1, PRE_SIDE), (0, 1, 0, PRE_UP), (0, -1, 0, PRE_DOWN)] {
                    if !in_bounds(x + dx, y + dy, z + dz) {
                        let ck = key_of(x + dx + o.0, y + dy + o.1, z + dz + o.2);
                        if !os.coarse.cells.contains_key(&ck) && !os.coarse.nofuel.contains(&ck) {
                            *os.coarse.pre.entry(ck).or_insert(0.0) += h * PRE_EDGE * w / PRE_SIDE;
                        }
                    }
                }
            }
        }
        if os.coarse.cells.is_empty() && os.coarse.pre.is_empty() {
            return;
        }
        let mut out: Vec<CKey> = Vec::new();
        let mut push: Vec<(CKey, f32)> = Vec::new();
        for (&k, c) in os.coarse.cells.iter_mut() {
            // each burning voxel is spent after its fuel's seconds; fire takes the unburnt ones at SPREAD
            let spent = (c.b * h / c.fuel.max(0.5)).min(c.b);
            let grow = SPREAD * c.b * (1.0 - c.t - c.b).max(0.0) * h;
            c.t = (c.t + spent).min(1.0);
            c.b = (c.b - spent + grow).clamp(0.0, 1.0 - c.t);
            if c.b < 1e-3 || c.t >= 0.999 {
                out.push(k);
            }
            for (dx, dy, dz, w) in [(0, 1, 0, PRE_UP), (1, 0, 0, PRE_SIDE), (-1, 0, 0, PRE_SIDE), (0, 0, 1, PRE_SIDE), (0, 0, -1, PRE_SIDE), (0, -1, 0, PRE_DOWN)] {
                push.push(((k.0 + dx, k.1 + dy, k.2 + dz), w * c.b.min(0.5) * 2.0 * h));
            }
        }
        // spend the stored voxels the fire got through
        let keys: Vec<CKey> = os.coarse.cells.keys().copied().collect();
        for k in keys {
            let c = os.coarse.cells[&k];
            let done = out.contains(&k);
            if c.t - c.applied < EDIT_STEP && !done {
                continue;
            }
            // a cell that burns out takes all its voxels up to what it reached
            let t = if done { c.t.max(if c.b < 1e-3 { c.t } else { 1.0 }) } else { c.t };
            let lo = [k.0 * CM, k.1 * CM, k.2 * CM];
            let n = os.store.edit_box(lo, [lo[0] + CM, lo[1] + CM, lo[2] + CM], |x, y, z, m| if flammable(m) && order(x, y, z) < t && !inside(wlo, whi, x, y, z) { 0 } else { m });
            os.coarse.removed += n as u64;
            if n > 0 {
                let g = os.store.terrain.height((lo[0] as f32 + 10.0) * VS, (lo[2] as f32 + 10.0) * VS);
                os.collapse.mark([lo[0] + CM / 2, lo[1] + CM / 2, lo[2] + CM / 2], (g / VS) as i32);
            }
            if let Some(e) = os.coarse.cells.get_mut(&k) {
                e.applied = t;
            }
        }
        for k in &out {
            os.coarse.cells.remove(k);
            os.coarse.burnt_out += 1;
        }
        for (k, p) in push {
            if os.coarse.cells.contains_key(&k) || os.coarse.nofuel.contains(&k) {
                continue;
            }
            *os.coarse.pre.entry(k).or_insert(0.0) += p;
        }
        // cells that caught: inside the window the full fire takes them, outside they burn coarse
        let lit: Vec<CKey> = os.coarse.pre.iter().filter(|(_, &v)| v >= 1.0).map(|(&k, _)| k).collect();
        for k in lit {
            os.coarse.pre.remove(&k);
            if cell_overlaps(k, wlo, whi) {
                self.light_cell(k, 0.0, SEED, o);
            }
            if cell_within(k, wlo, whi) {
                continue;
            }
            let (n, fuel) = survey(&os.store, k, wlo, whi);
            if n == 0 {
                os.coarse.nofuel.insert(k);
                continue;
            }
            let b = SEED.max(1.0 / n as f32);
            os.coarse.cells.insert(k, CCell { t: 0.0, b, n, fuel, applied: 0.0 });
        }
        // unlit progress cools off slowly
        os.coarse.pre.retain(|_, v| {
            *v -= h * PRE_COOL;
            *v > 0.0
        });
        if os.coarse.nofuel.len() > 50_000 {
            os.coarse.nofuel.clear();
        }
        self.coarse_fx(os, h);
    }

    /// Smoke (world-side puffs) and a few flames over coarse cells near enough to see.
    fn coarse_fx(&mut self, os: &Outskirts, h: f32) {
        let om = os.origin_m();
        let me = self.pl.p + om;
        let mut shown = 0;
        for (&k, c) in &os.coarse.cells {
            let top = v3((k.0 * CM) as f32 * VS + 0.5, ((k.1 + 1) * CM) as f32 * VS, (k.2 * CM) as f32 * VS + 0.5);
            let dist = top.dist(me);
            if dist > SHOW_R || shown > 200 {
                continue;
            }
            shown += 1;
            let f = c.b.sqrt();
            if self.fx.rng.f() < f * h * 3.0 {
                let r = &mut self.fx.rng;
                let p = top + v3(r.r(0.4), 0.0, r.r(0.4));
                let v = v3(r.r(0.3), 0.8 + r.f() * 0.6, r.r(0.3));
                self.add_puff(crate::rocket::puff::FIRE_SMOKE, p, v);
            }
            if dist < 90.0 {
                let n = (f * 8.0) as usize + 1;
                self.fx.fire(top - om - v3(0.0, 0.6, 0.0), n, 2.0, c.b > 0.3);
            }
        }
    }

    /// Lights for the nearest coarse fires (window-local).
    pub fn coarse_light_list(&self, out: &mut Vec<Light>) {
        let Some(os) = self.outskirts.as_ref() else { return };
        if os.coarse.cells.is_empty() {
            return;
        }
        let om = os.origin_m();
        let mut v: Vec<(f32, V3, f32)> = os
            .coarse
            .cells
            .iter()
            .map(|(&k, c)| {
                let p = v3((k.0 * CM) as f32 * VS + 0.5, (k.1 * CM) as f32 * VS + 0.7, (k.2 * CM) as f32 * VS + 0.5) - om;
                (p.dist_sq(self.pl.p), p, c.b)
            })
            .filter(|e| e.0 < 120.0 * 120.0)
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (i, (_, p, b)) in v.into_iter().take(LIGHTS).enumerate() {
            let fl = 0.8 + 0.2 * (self.now * 13.0 + i as f32 * 2.1).sin();
            out.push(Light { pos: p, color: [1.0, 0.5, 0.18], intensity: (0.6 + b * 1.2) * fl, range: 3.0 + b * 4.0, ..Default::default() });
        }
    }
}
