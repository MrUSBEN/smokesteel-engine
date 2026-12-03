//! Heat and melting (prototype `heatAt`, `updateHeat`): beam tools add heat around the aim point up to their
//! maximum; a voxel melts when its heat reaches its material's `melt`. Heat cools at 2.2/s and glows.

use crate::fx::POpt;
use crate::game::Game;
use crate::material::{class, id, material, Phase};
use crate::math::{v3, Quat, V3};
use crate::raycast::Hit;
use crate::tools::{LANCE, TOOLS};
use crate::world::{in_bounds, idx, xyz, VS};

pub struct HeatResult {
    pub melted: u32,
    pub max_r: f32,
    pub cold: u32,
    pub cold_m: u8,
}

/// Whether beam tool `t` can heat material `m` at all. The lance heats anything; the torch heats what heat does
/// something to within its reach: metals, what burns, and what changes phase below its top heat (sand, glass).
fn heatable(t: usize, m: u8) -> bool {
    if m == 0 || m == id::BEDROCK || material(m).class & class::LOOT != 0 {
        return false;
    }
    if t == LANCE {
        return true;
    }
    let mt = material(m);
    mt.class & class::METAL != 0 || mt.ignite > 0.0 || (mt.phase != Phase::Gone && mt.melt > 0.0 && mt.melt <= TOOLS[t].max_t)
}

/// Heat lost per second: `COOL_K + COOL_P * heat` (about the old flat 2.2/s at torch heats).
pub const COOL_K: f32 = 0.8;
pub const COOL_P: f32 = 0.35;

/// What heating one voxel did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heated {
    Nothing,
    /// It caught fire.
    Ignited,
    /// It reached its melting heat and became its `phase` (gone, a fluid, or another material).
    Changed,
}

/// Glow colour for heat fraction t (0..1) of the melting point.
pub fn glow_color(t: f32) -> [f32; 3] {
    let t = t.min(1.0);
    if t < 0.5 {
        [0.25 + t * 1.3, 0.03 + t * 0.25, 0.0]
    } else {
        [0.9 + t * 0.1, 0.15 + (t - 0.5) * 1.5, (t - 0.5) * 0.7]
    }
}

impl Game {
    /// Heat a sphere of radius r at point c with tool t for dt seconds.
    pub fn heat_at(&mut self, h: &Hit, c: V3, r: f32, t: usize, dt: f32) -> HeatResult {
        let tl = TOOLS[t];
        let rr = r / VS;
        let spool = if t == LANCE { self.lance_spool } else { 1.0 };
        let mut res = HeatResult { melted: 0, max_r: 0.0, cold: 0, cold_m: 0 };
        match h.body {
            None => {
                let (lx, ly, lz) = (c.x / VS, c.y / VS, c.z / VS);
                for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
                    for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                        for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                            let d = ((x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2)).sqrt();
                            if d > rr {
                                continue;
                            }
                            let m = self.world.get(x, y, z);
                            if m == 0 {
                                continue;
                            }
                            if !heatable(t, m) {
                                if m != id::BEDROCK && material(m).class & class::LOOT == 0 {
                                    res.cold += 1;
                                    res.cold_m = m;
                                }
                                continue;
                            }
                            if !in_bounds(x, y, z) {
                                continue;
                            }
                            let k = idx(x, y, z);
                            let f = 1.0 - d / rr * 0.75;
                            if self.heat_world(k, tl.rate * dt * f * spool, tl.max_t) == Heated::Changed {
                                res.melted += 1;
                            } else if let Some(&v) = self.heat.get(&k) {
                                res.max_r = res.max_r.max(v / material(m).melt.max(material(m).ignite).max(1e-3));
                            }
                        }
                    }
                }
                if res.melted > 0 {
                    let p = v3((h.x as f32 + 0.5) * VS, (h.y as f32 + 0.5) * VS, (h.z as f32 + 0.5) * VS);
                    self.wake_near(p, 0.6);
                }
            }
            Some(bid) => {
                let Some(bi) = self.body_index(bid) else { return res };
                let l = self.bodies[bi].to_grid(c);
                let (lx, ly, lz) = (l.x / VS, l.y / VS, l.z / VS);
                let mut cells = Vec::new();
                {
                    let b = &self.bodies[bi];
                    for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
                        for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                            for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                                let d = ((x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2)).sqrt();
                                if d > rr {
                                    continue;
                                }
                                let m = b.get(x, y, z);
                                if m == 0 {
                                    continue;
                                }
                                if !heatable(t, m) {
                                    if material(m).class & class::LOOT == 0 {
                                        res.cold += 1;
                                        res.cold_m = m;
                                    }
                                    continue;
                                }
                                cells.push((b.idx(x, y, z), 1.0 - d / rr * 0.75));
                            }
                        }
                    }
                }
                for (k, f) in cells {
                    let m = self.bodies[bi].gm[k];
                    if self.heat_body(bi, k, tl.rate * dt * f * spool, tl.max_t) == Heated::Changed {
                        res.melted += 1;
                    } else if let Some(&v) = self.bodies[bi].heat.get(&k) {
                        res.max_r = res.max_r.max(v / material(m).melt.max(material(m).ignite).max(1e-3));
                    }
                }
                if res.melted > 0 {
                    let (pos, rad) = (self.bodies[bi].pos, self.bodies[bi].rad);
                    self.bodies[bi].wake();
                    self.wake_near(pos, rad + 0.3);
                    self.split_body(bid);
                }
            }
        }
        res
    }

    /// Add heat to world cell `k` (never past `max`, never lowering it) and apply its material's heat rules: it
    /// catches fire at `ignite`, and at `melt` it becomes its `phase`. Every heat source goes through here: beam
    /// tools, fire, hot fluids, lasers, blasts.
    /// (see `scorch_of`)
    pub fn heat_world(&mut self, k: usize, add: f32, max: f32) -> Heated {
        let m = self.world.mat[k];
        let mt = material(m);
        if m == 0 || (mt.melt <= 0.0 && mt.ignite <= 0.0) || mt.class & (class::LOOT | class::FIXED) != 0 {
            return Heated::Nothing;
        }
        let was = self.heat.get(&k).copied().unwrap_or(0.0);
        if was >= max {
            return Heated::Nothing;
        }
        let v = (was + add).min(max);
        self.heat.insert(k, v);
        let sc = scorch_of(mt.ignite, v);
        if sc > self.world.burn[k] {
            self.world.burn[k] = sc;
            let (x, y, z) = xyz(k);
            self.world.mark_dirty(x, y, z);
        }
        let mut out = Heated::Nothing;
        if mt.ignite > 0.0 && v >= mt.ignite && !self.fires.contains_key(&k) {
            self.fires.insert(k, mt.fuel);
            out = Heated::Ignited;
        }
        if mt.melt > 0.0 && v >= mt.melt {
            let (x, y, z) = xyz(k);
            let p = v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
            self.melt_cell(k, p, m);
            self.wake_near(p, 0.4);
            out = Heated::Changed;
        }
        out
    }

    /// The same rules for cell `k` of body `bi` (the caller splits the body if cells went).
    pub fn heat_body(&mut self, bi: usize, k: usize, add: f32, max: f32) -> Heated {
        let b = &mut self.bodies[bi];
        let m = b.gm[k];
        let mt = material(m);
        if m == 0 || (mt.melt <= 0.0 && mt.ignite <= 0.0) || mt.class & class::LOOT != 0 {
            return Heated::Nothing;
        }
        let was = b.heat.get(&k).copied().unwrap_or(0.0);
        if was >= max {
            return Heated::Nothing;
        }
        let v = (was + add).min(max);
        b.heat.insert(k, v);
        let sc = scorch_of(mt.ignite, v);
        if sc > b.gb[k] {
            b.gb[k] = sc;
            b.rev = b.rev.wrapping_add(1);
        }
        let mut out = Heated::Nothing;
        if mt.ignite > 0.0 && v >= mt.ignite && !b.fire.contains_key(&k) {
            b.fire.insert(k, mt.fuel);
            out = Heated::Ignited;
        }
        if mt.melt > 0.0 && v >= mt.melt {
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
            b.fire.remove(&k);
            match mt.phase {
                Phase::Solid(to) => {
                    b.gm[k] = to;
                    b.heat.insert(k, v.min(material(to).melt * 0.9));
                    b.rev = b.rev.wrapping_add(1);
                }
                _ => {
                    b.gm[k] = 0;
                    b.heat.remove(&k);
                    b.rev = b.rev.wrapping_add(1);
                }
            }
            b.wake();
            self.melt_fx(p, m);
            self.pour_melt(p, m);
            out = Heated::Changed;
        }
        out
    }

    /// A world voxel reached its melting heat: it becomes its material's `phase` — gone, a fluid particle, or
    /// another material in place (keeping most of its heat).
    pub fn melt_cell(&mut self, k: usize, p: V3, m: u8) {
        self.melt_fx(p, m);
        self.fires.remove(&k);
        if let Phase::Solid(to) = material(m).phase {
            let (x, y, z) = xyz(k);
            self.world.set(x, y, z, to);
            self.world.mark_dirty(x, y, z);
            self.world.mark_stab(x, z);
            let v = self.heat.get(&k).copied().unwrap_or(0.0);
            self.heat.insert(k, v.min(material(to).melt * 0.9));
            self.mark_cast(k);
            return;
        }
        self.sheet_loss(k);
        self.world.clear_cell(k);
        self.heat.remove(&k);
        self.pour_melt(p, m);
    }

    /// What melts into a fluid does not vanish: one voxel becomes one particle of its phase's fluid (metal → molten
    /// metal, glass → molten glass, rock → lava), which runs, piles and sets again by the fluid rules.
    pub fn pour_melt(&mut self, p: V3, m: u8) {
        let Phase::Fluid(kind) = material(m).phase else { return };
        let r = &mut self.fx.rng;
        let v = v3(r.r(0.25), -0.3 - r.f() * 0.3, r.r(0.25));
        let n = self.water.n;
        self.water.add_kind(p, v, kind, V3::ZERO);
        // it runs off at its own melting heat, not hotter: melt from a steel plate can't melt more of that plate
        // (no chain reaction), though it still melts anything that melts lower
        let fd = &crate::fluids::FLUIDS[kind as usize];
        if self.water.n > n && fd.hot > 0.0 {
            self.water.temp[n] = (material(m).melt / fd.hot * 0.97).min(fd.heat0);
        }
    }

    /// Heat world cell (x, y, z) by `add` up to `max` (hot fluids, fires). Returns whether it changed phase.
    pub fn heat_cell(&mut self, x: i32, y: i32, z: i32, add: f32, max: f32) -> bool {
        in_bounds(x, y, z) && self.heat_world(idx(x, y, z), add, max) == Heated::Changed
    }

    fn melt_fx(&mut self, p: V3, m: u8) {
        let r = &mut self.fx.rng;
        if r.f() < 0.35 {
            let q = v3(p.x + r.r(0.03), p.y, p.z + r.r(0.03));
            let v = v3(r.r(0.6), -0.2 - r.f() * 0.4, r.r(0.6));
            let c = [1.0, 0.45 + r.f() * 0.3, 0.08];
            let s = 0.012 + r.f() * 0.012;
            let l = 0.9 + r.f() * 0.9;
            self.fx.glow.spawn(r, q, v, c, s, l, POpt { g: 9.8, sr: Some(0.0), ..Default::default() });
        }
        if material(m).burns && self.fx.rng.f() < 0.6 {
            self.fx_smoke(p, 1, 0.04, crate::fluids::SmokeKind::Soot);
        }
    }

    /// Heat leaks away: a little at any heat, more the hotter it is (so a glowing voxel cools fast at first, and a
    /// fire's steady push can warm its neighbours to ignition). Burning voxels stay at least at their ignition heat.
    pub fn update_heat(&mut self, dt: f32) {
        let (w, fires) = (&self.world, &self.fires);
        self.heat.retain(|&k, v| {
            *v -= dt * (COOL_K + COOL_P * *v);
            if fires.contains_key(&k) {
                *v = v.max(material(w.mat[k]).ignite);
            }
            *v > 0.02 && w.mat[k] != 0
        });
        for b in &mut self.bodies {
            if b.heat.is_empty() {
                continue;
            }
            let (gm, fire) = (&b.gm, &b.fire);
            b.heat.retain(|&k, v| {
                *v -= dt * (COOL_K + COOL_P * *v);
                if fire.contains_key(&k) {
                    *v = v.max(material(gm[k]).ignite);
                }
                *v > 0.02 && gm[k] != 0
            });
        }
    }

    /// Glowing hot voxels as (model matrix, colour) for additive drawing (max 3000).
    pub fn hot_instances(&self, out: &mut Vec<([[f32; 4]; 4], [f32; 3])>) {
        let s = VS * 1.08;
        let sc = v3(s, s, s);
        let emit = |p: V3, q: Quat, t: f32, out: &mut Vec<([[f32; 4]; 4], [f32; 3])>| {
            if out.len() >= 3000 || t < 0.12 {
                return;
            }
            let c = glow_color(t);
            let k = (t * 1.6).min(1.0);
            out.push((q.compose(p, sc), [c[0] * k, c[1] * k, c[2] * k]));
        };
        for (&k, &v) in &self.heat {
            let (x, y, z) = xyz(k);
            let m = self.world.mat[k];
            if m == 0 {
                continue;
            }
            // burning voxels glow as embers, dimmer than metal at the same fraction of its melting heat
            let k = if material(m).ignite > 0.0 { 0.35 } else { 1.0 };
            emit(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS), Quat::IDENTITY, v / material(m).melt * k, out);
        }
        for b in &self.bodies {
            for (&k, &v) in &b.heat {
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
                let k = if material(m).ignite > 0.0 { 0.35 } else { 1.0 };
                emit(p, b.q, v / material(m).melt * k, out);
            }
        }
    }
}

/// Flammable things brown and blacken as they heat toward their ignition point (burn channel 0..9): a torch
/// swept over wood leaves a scorch mark even when it never catches.
pub fn scorch_of(ignite: f32, heat: f32) -> u8 {
    if ignite <= 0.0 {
        return 0;
    }
    let t = (heat / ignite - 0.45) / 0.55;
    if t <= 0.0 {
        0
    } else {
        ((t.min(1.0) * crate::fire::SCORCH_LAYER as f32) as u8) / 3 * 3
    }
}
