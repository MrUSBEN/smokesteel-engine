//! Moisture: water held in solid voxels, in kilograms per cell, up to what the material can hold (`absorb`: wood and
//! plaster soak up a lot, concrete some, metal and glass only a film). Water particles soak in where they lie
//! (`FluidDef::water`), condensing steam leaves water on what it meets, and soaked cells pass water to drier
//! neighbours (wicking).
//!
//! Moisture couples to heat through one rule, the latent heat of boiling: a wet cell does not get hotter than
//! 100 °C until its water has boiled off as steam (`gas`), so wet wood has to dry before it can catch fire, and
//! water evaporates slowly into dry air at any temperature. Electricity will read it as conductivity.

use std::collections::HashMap;

use crate::game::Game;
use crate::material::material;
use crate::probe::{cell_pos, world_mark, CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, View};
use crate::world::{idx, in_bounds, xyz};

/// Seconds between moisture steps.
pub const MOIST_TICK: f32 = 0.5;
/// Latent heat of boiling water (J/kg).
pub const LV: f32 = 2.26e6;
/// Water in one fluid particle (kg): a 5 cm cube.
pub const PART_KG: f32 = 0.125;
/// Steam litres per kg boiled (at 100 °C).
const STEAM_L_PER_KG: f32 = 1670.0;
/// Slow evaporation into dry air (kg per second per open face, scaled by how dry the air is).
const EVAP: f32 = 2.0e-5;
/// Share of the difference in fill a soaked cell passes to a neighbour per second (wicking).
const WICK: f32 = 0.05;
/// Below this a cell is dry.
const DRY: f32 = 1e-5;
/// Wet cells looked at in one tick at most: over it they take turns (each one every `stride` ticks with the step
/// scaled to match), so a soaked street costs the same as a puddle.
const MOIST_BUDGET: usize = 15_000;

/// Wet cells.
#[derive(Default)]
pub struct Moisture {
    pub wet: HashMap<usize, f32>,
    pub t: f32,
    /// Water boiled off and evaporated (kg) since start.
    pub boiled: f32,
    /// Whose turn it is when the wet cells take turns.
    pub phase: usize,
}

impl Game {
    /// Water (kg) held in world cell `k`.
    pub fn wet_of(&self, k: usize) -> f32 {
        self.moist.wet.get(&k).copied().unwrap_or(0.0)
    }

    /// Soak `kg` of water into world cell `k` and, past what it holds, its neighbours (up to a dozen cells). Returns
    /// what did not fit.
    pub fn soak(&mut self, k: usize, kg: f32) -> f32 {
        if !self.detail_on(crate::detail::MOISTURE) {
            return kg;
        }
        let mut left = kg;
        let mut queue = vec![k];
        let mut seen = vec![k];
        let mut qi = 0;
        while qi < queue.len() && left > 1e-7 && qi < 12 {
            let c = queue[qi];
            qi += 1;
            let cap = material(self.world.mat[c]).absorb;
            if cap > 0.0 {
                let w = self.moist.wet.entry(c).or_insert(0.0);
                let put = (cap - *w).max(0.0).min(left);
                *w += put;
                left -= put;
            }
            let (x, y, z) = xyz(c);
            for (dx, dy, dz) in [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                let (a, b, cc) = (x + dx, y + dy, z + dz);
                if !in_bounds(a, b, cc) {
                    continue;
                }
                let j = idx(a, b, cc);
                if !seen.contains(&j) && material(self.world.mat[j]).absorb > 0.0 {
                    seen.push(j);
                    queue.push(j);
                }
            }
        }
        left
    }

    /// Room left (kg) for water in cell `k` and the dozen cells it would wick into.
    pub fn soak_room(&self, k: usize) -> f32 {
        if !self.detail_on(crate::detail::MOISTURE) {
            return 0.0;
        }
        let mut room = 0.0;
        let mut queue = vec![k];
        let mut qi = 0;
        while qi < queue.len() && qi < 12 {
            let c = queue[qi];
            qi += 1;
            room += (material(self.world.mat[c]).absorb - self.wet_of(c)).max(0.0);
            let (x, y, z) = xyz(c);
            for (dx, dy, dz) in [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                let (a, b, cc) = (x + dx, y + dy, z + dz);
                if in_bounds(a, b, cc) {
                    let j = idx(a, b, cc);
                    if !queue.contains(&j) && material(self.world.mat[j]).absorb > 0.0 {
                        queue.push(j);
                    }
                }
            }
        }
        room
    }

    /// Heat content `e` about to be set on wet world cell `k`: past 100 °C the extra heat boils its water off first
    /// (steam into the air). Returns the heat content left.
    pub(crate) fn boil_wet(&mut self, k: usize, e: f32) -> f32 {
        let Some(&w) = self.moist.wet.get(&k) else { return e };
        if e <= 100.0 || w <= 0.0 {
            return e;
        }
        let c = material(self.world.mat[k]).therm.c().max(1.0);
        let dm = ((e - 100.0) * c / LV).min(w);
        let e = e - dm * LV / c;
        let left = w - dm;
        if left <= DRY {
            self.moist.wet.remove(&k);
        } else {
            self.moist.wet.insert(k, left);
        }
        self.moist.boiled += dm;
        self.emit_gas(cell_pos(k), crate::gas::gas::STEAM, dm * STEAM_L_PER_KG, 80.0);
        e
    }

    pub(crate) fn update_moisture(&mut self, dt: f32) {
        self.moist.t += dt;
        if self.moist.t < MOIST_TICK {
            return;
        }
        let tick = self.moist.t;
        self.moist.t = 0.0;
        if self.moist.wet.is_empty() {
            return;
        }
        let stride = self.moist.wet.len().div_ceil(MOIST_BUDGET).max(1);
        self.moist.phase = (self.moist.phase + 1) % stride;
        let ph = self.moist.phase;
        let tick = tick * stride as f32;
        let keys: Vec<usize> = self.moist.wet.keys().copied().filter(|&k| stride == 1 || k % stride == ph).collect();
        let mut gone: Vec<usize> = Vec::new();
        let mut wick: Vec<(usize, usize, f32)> = Vec::new();
        let mut steam: Vec<(usize, f32)> = Vec::new();
        for k in keys {
            let m = self.world.mat[k];
            let cap = material(m).absorb;
            if m == 0 || cap <= 0.0 {
                gone.push(k);
                continue;
            }
            // hot cells (heated by conduction since): boil off what is past 100 °C
            if self.heat.contains_key(&k) {
                let e = self.cell_e(k);
                if e > 100.0 {
                    let e2 = self.boil_wet(k, e);
                    self.heat.insert(k, e2);
                }
            }
            let Some(&w) = self.moist.wet.get(&k) else { continue };
            // slow evaporation from open faces into dry air
            let (x, y, z) = xyz(k);
            let mut open = 0.0;
            for (dx, dy, dz) in [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
                let (a, b, c) = (x + dx, y + dy, z + dz);
                if in_bounds(a, b, c) {
                    let j = idx(a, b, c);
                    let mj = self.world.mat[j];
                    if mj == 0 {
                        open += 1.0;
                    } else {
                        let cj = material(mj).absorb;
                        if cj > 0.0 {
                            let fi = w / cap;
                            let fj = self.wet_of(j) / cj;
                            if fi > fj + 0.02 {
                                wick.push((k, j, (fi - fj) * WICK * tick * cap.min(cj)));
                            }
                        }
                    }
                }
            }
            if open > 0.0 {
                let p = cell_pos(k);
                let dry_air = 1.0 - self.gas.at(p, crate::gas::gas::STEAM).min(1.0);
                let warm = 1.0 + (self.cell_temp(k) - self.ambient).max(0.0) * 0.05;
                let dm = (EVAP * open * dry_air * warm * tick).min(w);
                if dm > 0.0 {
                    steam.push((k, dm));
                }
            }
        }
        for (k, dm) in steam {
            if let Some(w) = self.moist.wet.get_mut(&k) {
                *w -= dm;
                self.moist.boiled += dm;
                if *w <= DRY {
                    gone.push(k);
                }
            }
            self.emit_gas(cell_pos(k), crate::gas::gas::STEAM, dm * STEAM_L_PER_KG * 0.6, 0.0);
        }
        for (a, b, kg) in wick {
            let have = self.wet_of(a);
            let kg = kg.min(have);
            if kg <= 0.0 {
                continue;
            }
            let room = (material(self.world.mat[b]).absorb - self.wet_of(b)).max(0.0);
            let kg = kg.min(room);
            if kg <= 0.0 {
                continue;
            }
            *self.moist.wet.entry(a).or_insert(0.0) -= kg;
            *self.moist.wet.entry(b).or_insert(0.0) += kg;
        }
        for k in gone {
            self.moist.wet.remove(&k);
        }
        self.moist.wet.retain(|_, w| *w > DRY);
    }
}

// ---------------- debug ----------------

fn dbg_wet(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (&k, &w) in &g.moist.wet {
        if out.len() >= v.budget {
            break;
        }
        let cap = material(g.world.mat[k]).absorb.max(1e-6);
        let m = world_mark(k, (w / cap).min(1.0));
        if v.sees(m.p) {
            out.push(m);
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    if let Target::World(k) = t {
        let cap = material(g.world.mat[k]).absorb;
        let w = g.wet_of(k);
        if cap > 0.0 {
            out.push(("water".into(), format!("{:.1} g of {:.1} g it holds", w * 1000.0, cap * 1000.0)));
        }
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Moisture",
    bit: crate::probe::sys::MOISTURE,
    fields: &[FieldDef { id: "wet", name: "Wetness (share of what it holds)", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_wet }],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "wet cells", unit: "", get: |g| g.moist.wet.len() as f32 },
        CounterDef { name: "water held", unit: "kg", get: |g| g.moist.wet.values().sum::<f32>() },
        CounterDef { name: "water boiled / evaporated", unit: "kg", get: |g| g.moist.boiled },
    ],
    inspect: dbg_inspect,
};
