//! Heat sources and melting: beam tools add heat around the aim point up to their flame temperature; a voxel
//! catches fire at its `ignite` temperature and melts once its heat content passes `melt` plus its latent heat
//! (see `thermal`, which also cools and spreads the heat). Hot voxels glow by their temperature, as anything does.

use crate::fx::POpt;
use crate::game::Game;
use crate::material::{class, id, material, Phase};
use crate::math::{v3, Quat, V3};
use crate::raycast::Hit;
use crate::tools::{LANCE, TOOLS};
use crate::thermal::{liquid_e, temp, REF_CAP};
use crate::world::{in_bounds, idx, xyz, VS};

/// People take heat in their own units (see `gore`): beam kelvin per second and flame °C per unit.
pub const CHAR_RATE_K: f32 = 375.0;
pub const CHAR_TEMP_K: f32 = 125.0;

/// How far past its melting point (K) a voxel's melt runs off.
const MELT_SUPERHEAT: f32 = 40.0;
/// Speed (m/s) of a beam's gas jet blowing fresh melt out along the beam (torch and lance cut, not just melt).
const JET: f32 = 2.5;

/// The temperature a beam works toward on material `m`: its melting point, or its ignition point if it burns first.
fn goal_t(m: u8) -> f32 {
    let mt = material(m);
    let g = if mt.ignite > 0.0 { mt.ignite } else { mt.melt };
    if g.is_finite() { g.max(1.0) } else { 1.0 }
}

pub struct HeatResult {
    pub melted: u32,
    pub max_r: f32,
    pub cold: u32,
    pub cold_m: u8,
}

/// Whether beam tool `t` can heat material `m` at all: what burns, and the material classes in its `heats` row
/// (the torch: metals, glass, sand; the lance: everything). Masonry shrugs the torch off.
fn heatable(t: usize, m: u8) -> bool {
    if m == 0 || m == id::BEDROCK || material(m).class & class::LOOT != 0 {
        return false;
    }
    let mt = material(m);
    let hs = TOOLS[t].heats;
    // a flame only works on what it melts: boards that merely decompose (drywall, plaster) need the lance
    mt.ignite > 0.0 || (mt.class & hs != 0 && (hs == 0xff || mt.class & class::METAL != 0 || mt.phase != Phase::Gone))
}

/// What heating one voxel did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heated {
    Nothing,
    /// It caught fire.
    Ignited,
    /// It reached its melting heat and became its `phase` (gone, a fluid, or another material).
    Changed,
}

/// How brightly something glows at temperature `t` (°C): dull red from about 500 °C, white past 1500 °C, whatever
/// it is made of.
pub fn glow_of_temp(t: f32) -> f32 {
    ((t - 480.0) / 1000.0).clamp(0.0, 1.0)
}

/// Glow colour for glow level t (0..1).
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
        let rr = r / VS;
        let spool = if t == LANCE { self.lance_spool } else { 1.0 };
        let mut res = HeatResult { melted: 0, max_r: 0.0, cold: 0, cold_m: 0 };
        let d = c - self.cam_pos;
        self.melt_push = if d.len_sq() > 1e-6 { d.norm() * JET } else { V3::ZERO };
        self.heat_at_inner(h, c, rr, t, dt, spool, &mut res);
        self.melt_push = V3::ZERO;
        res
    }

    fn heat_at_inner(&mut self, h: &Hit, c: V3, rr: f32, t: usize, dt: f32, spool: f32, res: &mut HeatResult) {
        let tl = TOOLS[t];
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
                            } else {
                                res.max_r = res.max_r.max(self.cell_temp(k) / goal_t(m));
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
                let Some(bi) = self.body_index(bid) else { return };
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
                    } else if self.bodies[bi].gm[k] == m {
                        res.max_r = res.max_r.max(self.body_temp(bi, k) / goal_t(m));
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
    }

    /// Heat world cell `k` by `add` kelvin-on-steel (see `thermal::REF_CAP`), never past temperature `max` and never
    /// cooling it, and apply its material's heat rules: it catches fire at `ignite`, and once its heat content is past
    /// `melt` plus its latent heat it becomes its `phase`. Every heat source goes through here: beam tools, fire,
    /// lasers, blasts. (Fluids trade heat both ways through `add_heat_world`.)
    pub fn heat_world(&mut self, k: usize, add: f32, max: f32) -> Heated {
        let m = self.world.mat[k];
        let mt = material(m);
        if m == 0 || (!mt.melts() && mt.ignite <= 0.0) || mt.class & (class::LOOT | class::FIXED) != 0 {
            return Heated::Nothing;
        }
        let lk = mt.therm.lk();
        let e_max = if mt.melts() && max >= mt.melt { max + lk } else { max };
        let was = self.cell_e(k);
        if was >= e_max {
            return Heated::Nothing;
        }
        let e = (was + add * REF_CAP / mt.therm.cap.max(0.05)).min(e_max);
        self.set_cell_e(k, e)
    }

    /// Give world cell `k` `j` joules (negative takes them away): a hot fluid warming what it lies on, a cold one
    /// chilling it. Same fire and melting rules as `heat_world`.
    pub fn add_heat_world(&mut self, k: usize, j: f32) -> Heated {
        let m = self.world.mat[k];
        let mt = material(m);
        if m == 0 || mt.class & (class::LOOT | class::FIXED) != 0 {
            return Heated::Nothing;
        }
        let e = self.cell_e(k) + j / mt.therm.c().max(1.0);
        self.set_cell_e(k, e)
    }

    fn set_cell_e(&mut self, k: usize, e: f32) -> Heated {
        let m = self.world.mat[k];
        let mt = material(m);
        self.heat.insert(k, e);
        let t = temp(e, mt.melt, mt.therm.lk());
        let sc = scorch_of(mt.ignite, t);
        if sc > self.world.burn[k] {
            self.world.burn[k] = sc;
            let (x, y, z) = xyz(k);
            self.world.mark_dirty(x, y, z);
        }
        let mut out = Heated::Nothing;
        if mt.ignite > 0.0 && t >= mt.ignite && !self.fires.contains_key(&k) {
            self.fires.insert(k, mt.fuel);
            self.events.log(self.now, "Fire", "ignite", crate::probe::cell_pos(k), || format!("{} caught fire at {t:.0} °C", mt.name));
            out = Heated::Ignited;
        }
        if mt.melts() && e >= mt.melt + mt.therm.lk() {
            let (x, y, z) = xyz(k);
            let p = v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
            self.events.log(self.now, "Heat", "melt", p, || format!("{} reached its melting heat ({:.0} °C)", mt.name, mt.melt));
            self.melt_cell(k, p, m);
            self.wake_near(p, 0.4);
            out = Heated::Changed;
        }
        out
    }

    /// `heat_world` for cell `k` of body `bi` (the caller splits the body if cells went).
    pub fn heat_body(&mut self, bi: usize, k: usize, add: f32, max: f32) -> Heated {
        let amb = self.ambient;
        let b = &self.bodies[bi];
        let m = b.gm[k];
        let mt = material(m);
        if m == 0 || (!mt.melts() && mt.ignite <= 0.0) || mt.class & class::LOOT != 0 {
            return Heated::Nothing;
        }
        let lk = mt.therm.lk();
        let e_max = if mt.melts() && max >= mt.melt { max + lk } else { max };
        let was = b.heat.get(&k).copied().unwrap_or(amb);
        if was >= e_max {
            return Heated::Nothing;
        }
        let e = (was + add * REF_CAP / mt.therm.cap.max(0.05)).min(e_max);
        self.set_body_e(bi, k, e)
    }

    /// `add_heat_world` for cell `k` of body `bi`.
    pub fn add_heat_body(&mut self, bi: usize, k: usize, j: f32) -> Heated {
        let b = &self.bodies[bi];
        let m = b.gm[k];
        let mt = material(m);
        if m == 0 || mt.class & class::LOOT != 0 {
            return Heated::Nothing;
        }
        let e = b.heat.get(&k).copied().unwrap_or(self.ambient) + j / mt.therm.c().max(1.0);
        self.set_body_e(bi, k, e)
    }

    fn set_body_e(&mut self, bi: usize, k: usize, e: f32) -> Heated {
        let b = &mut self.bodies[bi];
        let m = b.gm[k];
        let mt = material(m);
        b.heat.insert(k, e);
        let t = temp(e, mt.melt, mt.therm.lk());
        let sc = scorch_of(mt.ignite, t);
        if sc > b.gb[k] {
            b.gb[k] = sc;
            b.rev = b.rev.wrapping_add(1);
        }
        let mut out = Heated::Nothing;
        if mt.ignite > 0.0 && t >= mt.ignite && !b.fire.contains_key(&k) {
            b.fire.insert(k, mt.fuel);
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
            self.events.log(self.now, "Fire", "ignite", p, || format!("{} (loose piece) caught fire at {t:.0} °C", mt.name));
            out = Heated::Ignited;
        }
        if mt.melts() && e >= mt.melt + mt.therm.lk() {
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
            b.fire.remove(&k);
            match mt.phase {
                Phase::Solid(to) => {
                    b.gm[k] = to;
                    b.heat.insert(k, t.min(material(to).melt - 1.0));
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
            let t = temp(self.cell_e(k), material(m).melt, material(m).therm.lk());
            self.heat.insert(k, t.min(material(to).melt - 1.0));
            self.mark_cast(k);
            return;
        }
        self.sheet_loss(k);
        self.world.clear_cell(k);
        self.heat.remove(&k);
        self.pour_melt(p, m);
    }

    /// What melts into a fluid does not vanish: one voxel becomes one particle of its phase's fluid (metal → molten
    /// metal, glass → molten glass, rock → lava, ice → water), which runs, piles and sets again by the fluid rules.
    /// It leaves fully liquid, a little past its melting point, carrying the latent heat it took to melt.
    pub fn pour_melt(&mut self, p: V3, m: u8) {
        let Phase::Fluid(kind) = material(m).phase else { return };
        let r = &mut self.fx.rng;
        let v = v3(r.r(0.25), -0.3 - r.f() * 0.3, r.r(0.25)) + self.melt_push;
        let n = self.water.n;
        self.water.add_kind(p, v, kind, V3::ZERO);
        let fd = &crate::fluids::FLUIDS[kind as usize];
        if self.water.n > n {
            let t = material(m).melt.max(fd.melt) + MELT_SUPERHEAT;
            self.water.temp[n] = liquid_e(t, fd.melt, fd.therm.lk());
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
            let mt = material(m);
            // burning voxels glow as embers, dimmer than metal at the same temperature
            let k = if mt.ignite > 0.0 { 0.35 } else { 1.0 };
            emit(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS), Quat::IDENTITY, glow_of_temp(temp(v, mt.melt, mt.therm.lk())) * k, out);
        }
        for b in &self.bodies {
            for (&k, &v) in &b.heat {
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
                let mt = material(m);
                let k = if mt.ignite > 0.0 { 0.35 } else { 1.0 };
                emit(p, b.q, glow_of_temp(temp(v, mt.melt, mt.therm.lk())) * k, out);
            }
        }
    }
}

/// Flammable things brown and blacken as they heat toward their ignition temperature (burn channel 0..9): a torch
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
