//! Far simulation layers for big worlds (ENGINE-SPEC `[simlod]`): what leaves the active window keeps going, coarse,
//! in global coordinates, and comes back when the window covers it again. Fire has its own layer (`coarse.rs`);
//! structural collapse is in `collapse.rs`. Here:
//!
//! - **Heat** (`FarHeat`): hot and cold cells that leave the window keep their heat content and relax toward the world
//!   temperature (time constant `HEAT_TAU`), so hot metal has cooled and ice has warmed when you come back; the window's
//!   full heat model takes over again on return (melting, freezing, glow).
//! - **Gas and smoke** (`FarGas`): gas leaving the window (moves, and venting through its sides) goes into 1 m cells
//!   holding litres per species; they rise or sink by species, drift with the wind (`Game::wind`), mix and settle by
//!   the same `GASES` rows, and pour back into the gas grid on return. Smoke particles leaving the window become far
//!   smoke. Far smoke shows as world-side puffs.
//! - **Fluids** (`FarWater`): runny fluid drops that leave the window become volume per 1 m column on the stored
//!   ground; it flows downhill to lower neighbours, pools, evaporates slowly and douses coarse fire. On return it is
//!   drops again. Thick fluids (honey, tar, molten metal) stay parked as drops.
//!
//! All "plausible, not exact": the player only has to agree with what they last saw. Each layer ticks every `TICK`
//! seconds; their cost is in `FarSim::ms` (F3 window row, headless `winfo`).

use std::collections::HashMap;

use crate::coarse::{cell_overlaps, cell_within, key_of, window_box, CKey, CM};
use crate::fluids::{Drop, FLUIDS};
use crate::game::Game;
use crate::gas::{GASES, GC, GX, GY, GZ, NGAS};
use crate::math::{v3, V3};
use crate::outskirts::Outskirts;
use crate::store::Store;
use crate::world::{idx, in_bounds, xyz, NX, NY, NZ, VS};

/// Seconds between far steps.
pub const TICK: f32 = 0.5;
/// Heat relaxes toward the world temperature with this time constant (s, game pace).
pub const HEAT_TAU: f32 = 45.0;
/// Litres of smoke one smoke particle leaving the window stands for.
const SMOKE_L: f32 = 25.0;
/// Far plume: rising species climb at `rise × PLUME_LIFT` near the ground, slowing with height over `PLUME_H` m, and
/// thin out the higher they are (a cell `PLUME_H` up loses its contents over `AIR_THIN` s).
const PLUME_LIFT: f32 = 4.0;
const PLUME_H: f32 = 18.0;
const AIR_THIN: f32 = 40.0;
/// Outdoor mixing between 1 m gas cells (share per face per second), on top of each species' own diffusion.
const GAS_MIX: f32 = 0.04;
/// Far gas cells with less than this many litres in all are dropped; at most this many cells are kept.
const GAS_MIN_L: f32 = 4.0;
const GAS_MAX_CELLS: usize = 8_000;
/// Litres per drop when far fluid comes back as drops, and the most drops one return brings.
const DROP_L: f32 = 0.125;
const MAX_BACK: usize = 4000;
/// Runny enough to flow in the far layer (viscosity up to this many times water's).
const RUNNY: f32 = 4.0;
/// Evaporation of far puddles (litres per second per column) and the least kept.
const EVAP_L: f32 = 0.03;
const WATER_MIN_L: f32 = 0.05;

#[derive(Default)]
pub struct FarHeat {
    /// Heat content (as `Game::heat`) of global cells outside the window.
    pub cells: HashMap<(i32, i32, i32), f32>,
}

#[derive(Default)]
pub struct FarGas {
    /// Litres of each species in 1 m cells (keys as the coarse fire's).
    pub cells: HashMap<CKey, [f32; NGAS]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Puddle {
    /// Global metres of the ground it lies on.
    pub bottom: f32,
    pub litres: f32,
    pub kind: u8,
}

#[derive(Default)]
pub struct FarWater {
    /// Fluid per 1 m column (global metres / 1 m).
    pub cells: HashMap<(i32, i32), Puddle>,
}

#[derive(Default)]
pub struct FarSim {
    pub heat: FarHeat,
    pub gas: FarGas,
    pub water: FarWater,
    acc: f32,
    /// Last far step's cost (ms): heat, gas, water.
    pub ms: [f32; 3],
}

/// Top (global m) of the first solid stored cell at or below `y` within `down` m in the column at global metres (x, z).
pub fn ground_below(store: &Store, x: f32, y: f32, z: f32, down: f32) -> Option<f32> {
    let (cx, cz) = ((x / VS).floor() as i32, (z / VS).floor() as i32);
    let y0 = (y / VS).floor() as i32;
    let n = (down / VS).ceil() as i32 + 1;
    (0..n).map(|k| y0 - k).find(|&cy| store.cell(cx, cy, cz) != 0).map(|cy| (cy + 1) as f32 * VS)
}

fn runny(kind: u8) -> bool {
    let d = &FLUIDS[kind as usize];
    let w = FLUIDS[crate::fluids::fluid::WATER as usize].visc.max(1e-6);
    d.visc <= w * RUNNY && d.yield_v <= 0.0 && d.boil > 30.0
}

impl FarSim {
    /// Gas leaving the window, as litres at global voxel `g`.
    pub fn add_gas(&mut self, g: (i32, i32, i32), l: [f32; NGAS]) {
        if l.iter().sum::<f32>() <= 1e-4 {
            return;
        }
        let e = self.gas.cells.entry(key_of(g.0, g.1, g.2)).or_insert([0.0; NGAS]);
        for s in 0..NGAS {
            e[s] += l[s];
        }
    }

    /// Fluid drop leaving the window (global metres): runny ones become far puddles; returns the drop if it stays a
    /// parked drop.
    pub fn take_drop(&mut self, store: &Store, d: Drop) -> Option<Drop> {
        if !runny(d.kind) {
            return Some(d);
        }
        let key = ((d.p.x).floor() as i32, (d.p.z).floor() as i32);
        let bottom = ground_below(store, d.p.x, d.p.y + 0.1, d.p.z, 40.0).unwrap_or(d.p.y);
        let e = self.water.cells.entry(key).or_insert(Puddle { bottom, litres: 0.0, kind: d.kind });
        e.litres += DROP_L;
        e.bottom = e.bottom.min(bottom);
        None
    }
}

impl Game {
    /// Window move (from global origin `from` by `d` cells): heat and gas leaving the window go into the far layers.
    /// Called before the cell maps are re-keyed.
    pub(crate) fn far_down(&mut self, os: &mut Outskirts, from: (i32, i32, i32), d: (i32, i32, i32)) {
        for (&k, &e) in self.heat.iter() {
            let (x, y, z) = xyz(k);
            if in_bounds(x - d.0, y - d.1, z - d.2) {
                continue;
            }
            if (e - self.ambient).abs() > 1.0 {
                os.far.heat.cells.insert((x + from.0, y + from.1, z + from.2), e);
            }
        }
        for ((x, y, z), l) in self.gas.shift(d) {
            os.far.add_gas((x * GC + from.0, y * GC + from.1, z * GC + from.2), l);
        }
        // smoke particles that will leave
        let dm = v3(-d.0 as f32 * VS, -d.1 as f32 * VS, -d.2 as f32 * VS);
        let (wx, wy, wz) = (NX as f32 * VS, NY as f32 * VS, NZ as f32 * VS);
        let om = os.origin_m();
        for i in 0..self.smoke.p.len() {
            if self.smoke.life[i] <= 0.0 {
                continue;
            }
            let p = self.smoke.p[i] + dm;
            if p.x < 0.0 || p.z < 0.0 || p.x >= wx || p.z >= wz || p.y >= wy + 4.0 {
                let g = self.smoke.p[i] + om;
                // an old, spread-out puff carries little smoke (full litres would park a dense cloud where the
                // plume had already thinned out)
                let left = (self.smoke.life[i] / self.smoke.life0[i].max(1e-3)).clamp(0.0, 1.0);
                let mut l = [0.0; NGAS];
                l[crate::gas::gas::SMOKE as usize] = SMOKE_L * left * left;
                os.far.add_gas(((g.x / VS) as i32, (g.y / VS) as i32, (g.z / VS) as i32), l);
            }
        }
    }

    /// After a window move: far heat, gas and fluid the window now covers come back into it.
    pub(crate) fn far_up(&mut self, os: &mut Outskirts) {
        let o = os.origin;
        let (wlo, whi) = window_box(o);
        let back: Vec<(i32, i32, i32)> = os.far.heat.cells.keys().copied().filter(|&(x, y, z)| crate::coarse::inside(wlo, whi, x, y, z)).collect();
        for g in back {
            let e = os.far.heat.cells.remove(&g).unwrap_or(self.ambient);
            let (x, y, z) = (g.0 - o.0, g.1 - o.1, g.2 - o.2);
            let k = idx(x, y, z);
            if self.world.mat[k] != 0 {
                self.heat.insert(k, e);
            }
        }
        let keys: Vec<CKey> = os.far.gas.cells.keys().copied().filter(|&k| cell_within(k, wlo, whi)).collect();
        for k in keys {
            let l = os.far.gas.cells.remove(&k).unwrap_or_default();
            // a 1 m cell is (CM / GC)³ gas cells; the same share of the air in each
            let per = CM / GC;
            let (gx, gy, gz) = ((k.0 * CM - o.0) / GC, (k.1 * CM - o.1) / GC, (k.2 * CM - o.2) / GC);
            for s in 0..NGAS {
                let f = l[s] / 1000.0;
                if f <= 1e-6 {
                    continue;
                }
                for y in gy..gy + per {
                    for z in gz..gz + per {
                        for x in gx..gx + per {
                            self.gas.add_frac(x, y, z, s, f);
                        }
                    }
                }
            }
        }
        let om = os.origin_m();
        let (wx, wz) = (NX as f32 * VS, NZ as f32 * VS);
        let keys: Vec<(i32, i32)> = os
            .far
            .water
            .cells
            .iter()
            .filter(|(&(x, z), p)| {
                let l = v3(x as f32 + 0.5, p.bottom, z as f32 + 0.5) - om;
                l.x > 0.5 && l.z > 0.5 && l.x < wx - 0.5 && l.z < wz - 0.5 && l.y > 0.0 && l.y < NY as f32 * VS - 0.5
            })
            .map(|(&k, _)| k)
            .collect();
        let mut brought = 0usize;
        for k in keys {
            let p = os.far.water.cells.remove(&k).unwrap();
            let n = ((p.litres / DROP_L).round() as usize).clamp(1, MAX_BACK.saturating_sub(brought).max(1));
            if brought >= MAX_BACK {
                continue;
            }
            for i in 0..n {
                let off = v3(((i * 7) % 19) as f32 / 19.0 * 0.9 + 0.05, 0.05 + (i / 361) as f32 * 0.05, ((i * 11) % 17) as f32 / 17.0 * 0.9 + 0.05);
                let pos = v3(k.0 as f32, p.bottom, k.1 as f32) + off - om;
                self.water.put(&Drop { p: pos, kind: p.kind, tex: V3::ZERO, temp: self.ambient, mass: DROP_L, conc: 0.0, set: false, age: 0.0 });
            }
            brought += n;
        }
    }

    /// Far layers' step (each `TICK` s), from `coarse_step`. Venting gas is collected every step.
    pub(crate) fn far_step(&mut self, os: &mut Outskirts, dt: f32) {
        let o = os.origin;
        for ((x, y, z), l) in std::mem::take(&mut self.gas.vented) {
            // the cell just past the side it left through
            let ox = if x <= 0 { -1 } else if x >= GX - 1 { GX } else { x };
            let oz = if z <= 0 { -1 } else if z >= GZ - 1 { GZ } else { z };
            os.far.add_gas((ox * GC + o.0 + GC / 2, y.min(GY - 1) * GC + o.1, oz * GC + o.2 + GC / 2), l);
        }
        os.far.acc += dt;
        if os.far.acc < TICK {
            return;
        }
        let h = os.far.acc.min(TICK * 4.0);
        os.far.acc = 0.0;
        let t0 = std::time::Instant::now();
        // heat: relax toward the world temperature
        let k = (-h / HEAT_TAU).exp();
        let amb = self.ambient;
        os.far.heat.cells.retain(|_, e| {
            *e = amb + (*e - amb) * k;
            (*e - amb).abs() > 1.0
        });
        let t1 = std::time::Instant::now();
        self.far_gas_tick(os, h);
        let t2 = std::time::Instant::now();
        self.far_water_tick(os, h);
        os.far.ms = [(t1 - t0).as_secs_f32() * 1e3, (t2 - t1).as_secs_f32() * 1e3, t2.elapsed().as_secs_f32() * 1e3];
    }

    fn far_gas_tick(&mut self, os: &mut Outskirts, h: f32) {
        if os.far.gas.cells.is_empty() {
            return;
        }
        let wind = self.wind;
        let terrain = &os.store.terrain;
        let cells = std::mem::take(&mut os.far.gas.cells);
        let mut next: HashMap<CKey, [f32; NGAS]> = HashMap::with_capacity(cells.len() * 2);
        let cm = CM as f32 * VS;
        // terrain height per 1 m column, once per tick (the terrain function is not cheap)
        let mut tops: HashMap<(i32, i32), f32> = HashMap::new();
        let mut top = |x: i32, z: i32| *tops.entry((x, z)).or_insert_with(|| terrain.height((x as f32 + 0.5) * cm, (z as f32 + 0.5) * cm));
        const NB: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
        for (k, l) in cells {
            let total: f32 = l.iter().sum();
            let frac = (total / 1000.0).min(1.0);
            // underground neighbours (their centre below the terrain there), worked out once per cell
            let mut solid = [false; 6];
            for (i, d) in NB.iter().enumerate() {
                solid[i] = (k.1 + d.1) as f32 * cm + cm * 0.5 < top(k.0 + d.0, k.2 + d.2);
            }
            let kx = (k.0 + if wind.x >= 0.0 { 1 } else { -1 }, k.1, k.2);
            let kz = (k.0, k.1, k.2 + if wind.z >= 0.0 { 1 } else { -1 });
            let wx = (wind.x.abs() * h / cm).min(0.5);
            let wz = (wind.z.abs() * h / cm).min(0.5);
            // every species' share per destination, gathered here and written once per destination (slots: the
            // cell, up, down, downwind x, downwind z, then the six faces)
            let mut dst = [[0.0f32; NGAS]; 11];
            let above = k.1 as f32 * cm - top(k.0, k.2);
            for s in 0..NGAS {
                let mut v = l[s];
                if v <= 0.0 {
                    continue;
                }
                let gd = &GASES[s];
                // settling (thin gas only, as in the window)
                if gd.settle > 0.0 && v / 1000.0 < gd.settle_below {
                    v *= (1.0 - gd.settle * h).max(0.0);
                }
                // rise or sink by species, carried by the mix; a hot plume (rising species) climbs fast near the
                // ground and slows as it cools higher up, so it levels off some tens of metres up, as the window's
                // plume does
                let mut vy = gd.rise * frac.max(0.05);
                if gd.rise > 0.0 {
                    vy = vy.max(gd.rise * PLUME_LIFT * (-above.max(0.0) / PLUME_H).exp());
                    // open air up there thins it out
                    v *= (1.0 - h * (above.max(0.0) / PLUME_H) / AIR_THIN).max(0.0);
                }
                let up = (vy.abs() * h / cm).min(0.5);
                let (ky, blocked) = if vy >= 0.0 { (1, false) } else { (2, solid[3]) };
                let m_up = if blocked { 0.0 } else { v * up };
                // wind along x and z
                let m_x = v * wx;
                let m_z = v * wz;
                // mixing with the neighbours (out of six faces)
                let mix = ((GAS_MIX + gd.diffuse) * h).min(0.1);
                let m_mix = v * mix;
                let keep = v - m_up - m_x - m_z - m_mix * 6.0;
                dst[0][s] += keep.max(0.0);
                dst[ky][s] += m_up;
                dst[3][s] += m_x;
                dst[4][s] += m_z;
                for i in 0..6 {
                    dst[if solid[i] { 0 } else { 5 + i }][s] += m_mix;
                }
            }
            let keys = [k, (k.0, k.1 + 1, k.2), (k.0, k.1 - 1, k.2), kx, kz];
            for (j, l) in dst.iter().enumerate() {
                if l.iter().all(|&v| v <= 0.0) {
                    continue;
                }
                let key = if j < 5 { keys[j] } else { let d = NB[j - 5]; (k.0 + d.0, k.1 + d.1, k.2 + d.2) };
                let e = next.entry(key).or_insert([0.0; NGAS]);
                for s in 0..NGAS {
                    e[s] += l[s];
                }
            }
        }
        next.retain(|_, l| l.iter().sum::<f32>() > GAS_MIN_L);
        if next.len() > GAS_MAX_CELLS {
            let mut v: Vec<(CKey, f32)> = next.iter().map(|(k, l)| (*k, l.iter().sum())).collect();
            v.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (k, _) in &v[GAS_MAX_CELLS..] {
                next.remove(k);
            }
        }
        os.far.gas.cells = next;
        // far smoke shows as puffs (nearest first, capped)
        let om = os.origin_m();
        let me = self.pl.p + om;
        let (wlo, whi) = window_box(os.origin);
        let smoke = crate::gas::gas::SMOKE as usize;
        let mut show: Vec<(f32, V3, f32)> = os
            .far
            .gas
            .cells
            .iter()
            .filter(|(&k, l)| l[smoke] >= 20.0 && !cell_overlaps(k, wlo, whi))
            .map(|(&k, l)| {
                let c = v3((k.0 as f32 + 0.5) * cm, (k.1 as f32 + 0.5) * cm, (k.2 as f32 + 0.5) * cm);
                (c.dist(me), c, l[smoke])
            })
            .filter(|s| s.0 <= 500.0)
            .collect();
        show.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, c, litres) in show.iter().take(300) {
            if self.fx.rng.f() < (litres / 300.0).min(2.0) * h {
                let r = &mut self.fx.rng;
                let p = c + v3(r.r(0.5), r.r(0.5), r.r(0.5));
                let v = v3(r.r(0.2), r.r(0.1), r.r(0.2));
                self.add_puff(crate::rocket::puff::FAR_SMOKE, p, v);
            }
        }
    }

    fn far_water_tick(&mut self, os: &mut Outskirts, h: f32) {
        if os.far.water.cells.is_empty() {
            return;
        }
        let store = &os.store;
        let cells = &mut os.far.water.cells;
        let keys: Vec<(i32, i32)> = cells.keys().copied().collect();
        let mut moves: Vec<((i32, i32), (i32, i32), f32, f32)> = Vec::new();
        for k in keys {
            let p = cells[&k];
            let surf = p.bottom + p.litres / 1000.0;
            let mut lows: Vec<((i32, i32), f32, f32)> = Vec::new();
            for d in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let n = (k.0 + d.0, k.1 + d.1);
                let (nb, ns) = match cells.get(&n) {
                    Some(q) => (q.bottom, q.bottom + q.litres / 1000.0),
                    None => match ground_below(store, n.0 as f32 + 0.5, surf + 0.3, n.1 as f32 + 0.5, 30.0) {
                        Some(g) => (g, g),
                        None => continue,
                    },
                };
                if ns < surf - 0.005 {
                    lows.push((n, nb, surf - ns));
                }
            }
            if lows.is_empty() {
                continue;
            }
            let sum: f32 = lows.iter().map(|l| l.2).sum();
            // run off toward lower neighbours, by how much lower they are
            let out = (p.litres * (h * 2.0).min(0.5)).min(sum * 1000.0 * 0.5);
            for (n, nb, dh) in lows {
                moves.push((k, n, out * dh / sum, nb));
            }
        }
        for (from, to, v, nb) in moves {
            let (kind, take) = match cells.get_mut(&from) {
                Some(p) => {
                    let t = v.min(p.litres);
                    p.litres -= t;
                    (p.kind, t)
                }
                None => continue,
            };
            let e = cells.entry(to).or_insert(Puddle { bottom: nb, litres: 0.0, kind });
            e.litres += take;
        }
        cells.retain(|_, p| {
            p.litres -= EVAP_L * h;
            p.litres > WATER_MIN_L
        });
        // water on a coarse fire puts it out
        for (&(x, z), p) in cells.iter_mut() {
            let gy = (p.bottom / VS) as i32;
            for dy in 0..2 {
                let k = key_of((x as f32 / VS) as i32, gy + dy * CM, (z as f32 / VS) as i32);
                if let Some(c) = os.coarse.cells.get_mut(&k) {
                    let douse = (p.litres * 0.2).min(c.b * c.n as f32 * 0.002 + 1.0);
                    c.b = (c.b - douse / (c.n.max(1) as f32 * 0.002)).max(0.0);
                    p.litres -= douse;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_gas_drifts_with_the_wind_and_thins() {
        let mut g = Game::new_outskirts(3);
        g.start(true);
        g.wind = v3(3.0, 0.0, 0.0);
        let mut os = g.outskirts.take().unwrap();
        let o = os.origin;
        let k0 = (o.0 / CM - 20, (o.1 + 200) / CM, o.2 / CM);
        let mut l = [0.0; NGAS];
        l[crate::gas::gas::CO2 as usize] = 5000.0;
        os.far.gas.cells.insert(k0, l);
        let total0: f32 = 5000.0;
        let cx0 = k0.0 as f32;
        for _ in 0..40 {
            g.far_step(&mut os, TICK);
        }
        let (mut sum, mut cx) = (0.0f32, 0.0f32);
        for (k, l) in &os.far.gas.cells {
            let v = l[crate::gas::gas::CO2 as usize];
            sum += v;
            cx += k.0 as f32 * v;
        }
        cx /= sum.max(1e-6);
        assert!(cx > cx0 + 10.0, "drifted downwind: centre {cx0} → {cx}");
        assert!(sum <= total0 * 1.001, "no gas made: {sum}");
        assert!(os.far.gas.cells.len() > 5, "spread over cells");
        g.outskirts = Some(os);
    }

    #[test]
    fn far_heat_cools_toward_the_world() {
        let mut g = Game::new_outskirts(3);
        g.start(true);
        let mut os = g.outskirts.take().unwrap();
        os.far.heat.cells.insert((0, 0, 0), 900.0);
        os.far.heat.cells.insert((1, 0, 0), -150.0);
        for _ in 0..(60.0 / TICK) as usize {
            g.far_step(&mut os, TICK);
        }
        let a = os.far.heat.cells.get(&(0, 0, 0)).copied().unwrap_or(g.ambient);
        let b = os.far.heat.cells.get(&(1, 0, 0)).copied().unwrap_or(g.ambient);
        assert!(a < 400.0 && a > g.ambient, "hot cell cooled: {a}");
        assert!(b > -80.0 && b < g.ambient, "cold cell warmed: {b}");
        g.outskirts = Some(os);
    }
}
