//! Heat sources and melting: every flame (beam tools, fire, blast fireballs) is a temperature and a heat-transfer
//! coefficient, and a beam also has a power it shares over its spot; a voxel
//! catches fire at its `ignite` temperature and melts once its heat content passes `melt` plus its latent heat
//! (see `thermal`, which also cools and spreads the heat). Hot voxels glow by their temperature, as anything does.

use crate::fx::POpt;
use crate::game::Game;
use crate::material::{class, material, Phase};
use crate::math::{v3, Quat, V3};
use crate::raycast::Hit;
use crate::react::{Agent, Cell};
use crate::tools::TOOLS;
use crate::thermal::{liquid_e, temp, FACE, THERM_SPEED};
use crate::world::{in_bounds, idx, xyz, VS};

/// People take heat in their own units (see `gore`): joules of flame per unit of tissue heat, and flame °C per unit.
pub const CHAR_J: f32 = 19000.0;
pub const CHAR_TEMP_K: f32 = 125.0;

/// How far past its melting point (K) a voxel's melt runs off.
const MELT_SUPERHEAT: f32 = 40.0;
/// Speed (m/s) of a beam's gas jet blowing fresh melt out along the beam (torch and lance cut, not just melt).
const JET: f32 = 2.5;

/// The temperature heat works toward on material `m`: its melting point, or its ignition point if it burns first.
pub fn goal_t(m: u8) -> f32 {
    let mt = material(m);
    let g = if mt.ignite > 0.0 { mt.ignite } else { mt.melt };
    if g.is_finite() { g.max(1.0) } else { f32::INFINITY }
}

pub struct HeatResult {
    pub melted: u32,
    /// Temperature and material of the cell at the aim point (or the hottest the beam touched).
    pub hot_t: f32,
    pub hot_m: u8,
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
/// Hot cells farther than this from the camera draw no glow cube.
const GLOW_FAR_M: f32 = 120.0;

/// Temperature (°C) things start to glow at.
pub const GLOW_FROM: f32 = 480.0;

pub fn glow_of_temp(t: f32) -> f32 {
    ((t - GLOW_FROM) / 1000.0).clamp(0.0, 1.0)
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

/// Open faces of a cell a flame coming along `to_src` (unit vector from the cell toward the flame's source) can
/// reach: the face toward it and the sides it wraps round, not the back. `open(dx, dy, dz)` says whether the
/// neighbour that way is air.
fn faces_lit(to_src: V3, open: impl Fn(i32, i32, i32) -> bool) -> f32 {
    let mut n = 0.0;
    for (dx, dy, dz) in [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
        if v3(dx as f32, dy as f32, dz as f32).dot(to_src) > -0.3 && open(dx, dy, dz) {
            n += 1.0;
        }
    }
    n
}

/// Spot weight at `d` cells from the beam centre of a spot `rr` cells across: most heat at the centre.
#[inline]
fn spot_w(d: f32, rr: f32) -> f32 {
    let u = 1.0 - d / rr;
    u * u
}

impl Game {
    /// Play beam tool `t` on a sphere of radius r at point c for dt seconds: its flame heats what it touches (see
    /// `beam_cell`) and its oxygen jet drives `react::Agent::Jet` reactions.
    pub fn heat_at(&mut self, h: &Hit, c: V3, r: f32, t: usize, dt: f32) -> HeatResult {
        let rr = r / VS;
        let spool = if TOOLS[t].spool > 0.0 { self.lance_spool } else { 1.0 };
        let mut res = HeatResult { melted: 0, hot_t: f32::NEG_INFINITY, hot_m: 0 };
        let d = c - self.cam_pos;
        let to_src = if d.len_sq() > 1e-6 { d.norm() * -1.0 } else { V3::Y };
        self.melt_push = to_src * -JET;
        self.heat_at_inner(h, c, rr, t, dt, spool, to_src, &mut res);
        self.melt_push = V3::ZERO;
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn heat_at_inner(&mut self, h: &Hit, c: V3, rr: f32, t: usize, dt: f32, spool: f32, to_src: V3, res: &mut HeatResult) {
        let tl = TOOLS[t];
        let hit_k = h.body.is_none().then(|| in_bounds(h.x, h.y, h.z).then(|| idx(h.x, h.y, h.z))).flatten();
        match h.body {
            None => {
                let (lx, ly, lz) = (c.x / VS, c.y / VS, c.z / VS);
                // (cell, spot weight, lit face area)
                let mut cells: Vec<(usize, f32, f32)> = Vec::new();
                for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
                    for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                        for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                            let d = ((x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2)).sqrt();
                            if d > rr || !in_bounds(x, y, z) || self.world.get(x, y, z) == 0 {
                                continue;
                            }
                            let n = faces_lit(to_src, |a, b, c| self.world.get(x + a, y + b, z + c) == 0);
                            if n > 0.0 {
                                cells.push((idx(x, y, z), spot_w(d, rr), n * FACE));
                            }
                        }
                    }
                }
                let sw: f32 = cells.iter().map(|c| c.1).sum();
                for (k, w, a) in cells {
                    let m = self.world.mat[k];
                    let share = w / sw.max(1e-6);
                    let tc = self.cell_temp(k);
                    let q = (tl.power * share).min(tl.flame_h * a * (tl.flame_t - tc).max(0.0)) * THERM_SPEED * dt * spool;
                    let mut r = self.heat_world(k, q, tl.flame_t);
                    if r != Heated::Changed && tl.jet > 0.0 {
                        r = self.react(Cell::World(k), Agent::Jet, tl.jet * share * spool, dt);
                    }
                    if r == Heated::Changed {
                        res.melted += 1;
                    } else if Some(k) == hit_k || (hit_k.is_none() && tc > res.hot_t) {
                        res.hot_t = self.cell_temp(k);
                        res.hot_m = m;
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
                let to_l = self.bodies[bi].q.conj().rot(to_src);
                let (lx, ly, lz) = (l.x / VS, l.y / VS, l.z / VS);
                let mut cells = Vec::new();
                {
                    let b = &self.bodies[bi];
                    for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
                        for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                            for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                                let d = ((x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2)).sqrt();
                                if d > rr || b.get(x, y, z) == 0 {
                                    continue;
                                }
                                let n = faces_lit(to_l, |a, bb, c| b.get(x + a, y + bb, z + c) == 0);
                                if n > 0.0 {
                                    cells.push((b.idx(x, y, z), spot_w(d, rr), n * FACE));
                                }
                            }
                        }
                    }
                }
                let sw: f32 = cells.iter().map(|c| c.1).sum();
                let mut best = 0.0f32;
                if !cells.is_empty() {
                    // heating changes cells: a cold piece's cells come back first
                    self.bodies[bi].thaw();
                }
                for (k, w, a) in cells {
                    let m = self.bodies[bi].gm[k];
                    let share = w / sw.max(1e-6);
                    let tc = self.body_temp(bi, k);
                    let q = (tl.power * share).min(tl.flame_h * a * (tl.flame_t - tc).max(0.0)) * THERM_SPEED * dt * spool;
                    let mut r = self.heat_body(bi, k, q, tl.flame_t);
                    if r != Heated::Changed && tl.jet > 0.0 && self.bodies[bi].gm[k] == m {
                        r = self.react(Cell::Body(bi, k), Agent::Jet, tl.jet * share * spool, dt);
                    }
                    if r == Heated::Changed {
                        res.melted += 1;
                    } else if w > best && self.bodies[bi].gm[k] == m {
                        best = w;
                        res.hot_t = self.body_temp(bi, k);
                        res.hot_m = m;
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

    /// Give world cell `k` `j` joules, never past temperature `max` and never cooling it, and apply its material's
    /// heat rules: it catches fire at `ignite`, and once its heat content is past `melt` plus its latent heat it becomes
    /// its `phase`. Flames (beam tools, fire, blasts) heat through here via `flame_world`; fluids and reactions trade
    /// heat both ways through `add_heat_world`.
    pub fn heat_world(&mut self, k: usize, j: f32, max: f32) -> Heated {
        let m = self.world.mat[k];
        let mt = material(m);
        if m == 0 || (!mt.melts() && mt.ignite <= 0.0) || mt.class & (class::LOOT | class::FIXED) != 0 {
            return Heated::Nothing;
        }
        if !self.detail_on(crate::detail::HEAT) {
            let burning = self.fires.contains_key(&k);
            let Some(e) = self.heat_once(m, j, max, burning) else { return Heated::Nothing };
            let r = self.set_cell_e(k, e);
            self.heat.remove(&k);
            return r;
        }
        let lk = mt.therm.lk();
        let e_max = if mt.melts() && max >= mt.melt { max + lk } else { max };
        let was = self.cell_e(k);
        self.heat_fed(crate::probe::cell_pos(k));
        if was >= e_max {
            return Heated::Nothing;
        }
        let e = (was + j / mt.therm.c().max(1.0)).min(e_max);
        self.set_cell_e(k, e)
    }

    /// A flame at `tf` (°C) with heat-transfer conductance `ha` (W/K: coefficient × the area it touches) plays on world
    /// cell `k` for `dt` game seconds: `ha·(tf − T)` watts, at the game's heat pace (`thermal::THERM_SPEED`).
    pub fn flame_world(&mut self, k: usize, tf: f32, ha: f32, dt: f32) -> Heated {
        let t = self.cell_temp(k);
        if t >= tf {
            self.heat_fed(crate::probe::cell_pos(k));
            return Heated::Nothing;
        }
        self.heat_world(k, ha * (tf - t) * THERM_SPEED * dt, tf)
    }

    /// Give world cell `k` `j` joules (negative takes them away): a hot fluid warming what it lies on, a cold one
    /// chilling it. Same fire and melting rules as `heat_world`.
    pub fn add_heat_world(&mut self, k: usize, j: f32) -> Heated {
        self.heat_fed(crate::probe::cell_pos(k));
        self.trade_heat_world(k, j)
    }

    /// `add_heat_world` between things that only even out their heat (a puddle and the floor): no source, so the time
    /// heat has left (`ends`) does not start anew.
    pub(crate) fn trade_heat_world(&mut self, k: usize, j: f32) -> Heated {
        let m = self.world.mat[k];
        let mt = material(m);
        if m == 0 || mt.class & (class::LOOT | class::FIXED) != 0 || !self.detail_on(crate::detail::HEAT) {
            return Heated::Nothing;
        }
        let e = self.cell_e(k) + j / mt.therm.c().max(1.0);
        self.set_cell_e(k, e)
    }

    fn set_cell_e(&mut self, k: usize, e: f32) -> Heated {
        // a wet cell boils its water off before it gets past 100 °C
        let e = if self.moist.wet.is_empty() { e } else { self.boil_wet(k, e) };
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
        if mt.ignite > 0.0 && t >= mt.ignite && !self.fires.contains_key(&k) && !self.fire_clock.spent(crate::probe::cell_pos(k), self.now, 1.0) && {
            let (x, y, z) = crate::world::xyz(k);
            !self.blocks.covers(x, y, z)
        } {
            self.fires.insert(k, mt.fuel);
            self.fx.feedback(crate::feedback::Act::Ignite, self.world.mat[k].max(1), crate::probe::cell_pos(k), V3::Y, 0.35);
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
    pub fn heat_body(&mut self, bi: usize, k: usize, j: f32, max: f32) -> Heated {
        self.bodies[bi].thaw();
        let amb = self.ambient;
        let b = &self.bodies[bi];
        let m = b.gm[k];
        let mt = material(m);
        if m == 0 || (!mt.melts() && mt.ignite <= 0.0) || mt.class & class::LOOT != 0 {
            return Heated::Nothing;
        }
        if !self.detail_on(crate::detail::HEAT) {
            let burning = b.fire.contains_key(&k);
            let Some(e) = self.heat_once(m, j, max, burning) else { return Heated::Nothing };
            let r = self.set_body_e(bi, k, e);
            self.bodies[bi].heat.remove(&k);
            return r;
        }
        let lk = mt.therm.lk();
        let e_max = if mt.melts() && max >= mt.melt { max + lk } else { max };
        let was = b.heat.get(&k).copied().unwrap_or(amb);
        self.body_heat_fed(bi);
        if was >= e_max {
            return Heated::Nothing;
        }
        let e = (was + j / mt.therm.c().max(1.0)).min(e_max);
        self.set_body_e(bi, k, e)
    }

    /// `flame_world` for cell `k` of body `bi`.
    pub fn flame_body(&mut self, bi: usize, k: usize, tf: f32, ha: f32, dt: f32) -> Heated {
        let t = self.body_temp(bi, k);
        if t >= tf {
            self.body_heat_fed(bi);
            return Heated::Nothing;
        }
        self.heat_body(bi, k, ha * (tf - t) * THERM_SPEED * dt, tf)
    }

    /// `add_heat_world` for cell `k` of body `bi`.
    pub fn add_heat_body(&mut self, bi: usize, k: usize, j: f32) -> Heated {
        if j != 0.0 {
            self.body_heat_fed(bi);
        }
        self.trade_heat_body(bi, k, j)
    }

    /// `add_heat_body` with no source behind it (`trade_heat_world`).
    pub(crate) fn trade_heat_body(&mut self, bi: usize, k: usize, j: f32) -> Heated {
        self.bodies[bi].thaw();
        let b = &self.bodies[bi];
        let m = b.gm[k];
        let mt = material(m);
        if m == 0 || mt.class & class::LOOT != 0 || !self.detail_on(crate::detail::HEAT) {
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
        if mt.ignite > 0.0 && t >= mt.ignite && !b.fire.contains_key(&k) && b.gb[k] != crate::fire::ASH {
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
            self.world.mark_stab(x, y, z);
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
        // a cell glows from 600 °C (`glow_of_temp` 0.12) and its temperature is never above its heat content: the
        // cooler ones (a barrage lists ~300k warm ground cells) and far ones (sub-pixel) are skipped before any lookup
        let cam = self.cam_pos;
        for (&k, &v) in &self.heat {
            if v < 600.0 || out.len() >= 3000 {
                continue;
            }
            let (x, y, z) = xyz(k);
            let (dx, dz) = ((x as f32 + 0.5) * VS - cam.x, (z as f32 + 0.5) * VS - cam.z);
            if dx * dx + dz * dz > GLOW_FAR_M * GLOW_FAR_M {
                continue;
            }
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
            if out.len() >= 3000 {
                break;
            }
            let (dx, dz) = (b.pos.x - cam.x, b.pos.z - cam.z);
            if (dx * dx + dz * dz).sqrt() > GLOW_FAR_M + b.rad {
                continue;
            }
            for (&k, &v) in &b.heat {
                // (as for world cells: under 600 its temperature cannot glow, so no lookups)
                if v < 600.0 || out.len() >= 3000 {
                    continue;
                }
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
