//! The gas gun, and gas made visible.
//!
//! Its default option is wind: a jet of air from the nozzle at the tool's `wind` speed, slowing as it spreads (a
//! free jet's speed falls off as 1/distance past a few nozzle widths). Whatever lies in the cone feels the jet's
//! dynamic pressure ½ρv² over its cross-section: loose pieces are pushed (light ones fly, heavy ones barely move),
//! fluid particles are blown along, and the gas grid's contents are carried downwind. Nothing is harmed. The other
//! options spray a gas species (`gas::GASES`) at `exhaust_l` litres per second on a gentler jet.
//!
//! Gas in the air shows as a faint haze of its species' tint (`GasDef::haze`), so a room filling with carbon
//! dioxide or a hydrogen leak can be seen and told apart.

use crate::game::Game;
use crate::gas::{gcentre, gidx, GASES, GSIZE, NGAS};
use crate::math::{v3, V3};
use crate::tools::{GASGUN, TOOLS};

/// Air density (kg/m³).
const RHO: f32 = 1.2;
/// Cone: the jet's radius at the nozzle and how fast it widens (m per m).
const R0: f32 = 0.06;
const SPREAD: f32 = 0.18;
/// Distance (m) over which the jet keeps its nozzle speed before it starts slowing.
const CORE: f32 = 2.5;
/// A spraying gas rides a jet this share of the wind's speed.
const GAS_JET: f32 = 0.35;
/// Seconds between haze puffs, and most puffs per round.
const HAZE_TICK: f32 = 0.2;
const HAZE_MAX: usize = 45;
/// The haze is drawn within this distance of the eye.
const HAZE_REACH: f32 = 14.0;
/// Air warmer than this (K over the world) shows no gas haze.
const HAZE_WARM: f32 = 30.0;

impl Game {
    /// Jet speed (m/s) at distance `t` along the jet from a nozzle blowing at `v0`.
    fn jet_speed(v0: f32, t: f32) -> f32 {
        v0 * (CORE / t.max(CORE))
    }

    pub(crate) fn gas_gun_tick(&mut self, dt: f32) {
        let tl = TOOLS[self.cur];
        let opt = self.opt[GASGUN];
        let o = self.nozzle();
        // the jet points from the nozzle at what the crosshair is on
        let aim = self.cam_pos + self.cam_dir * self.raycast(self.cam_pos, self.cam_dir, tl.range, None).map_or(tl.range, |h| h.t);
        let d = (aim - o).norm();
        let (species, v0) = if opt == 0 { (None, tl.wind) } else { (Some((opt - 1).min(NGAS - 1) as u8), tl.wind * GAS_JET) };
        if let Some(s) = species {
            self.emit_gas(o + d * 0.1, s, tl.exhaust_l * dt, 0.0);
        }
        // the jet stops at the first solid thing on its axis
        let len = self.raycast(o, d, tl.range, None).map_or(tl.range, |h| h.t);
        self.blow(o, d, v0, len, dt);
        // what you see of it: motes riding the jet, in the gas's tint (wind: pale air)
        let col = match species {
            Some(s) => crate::fx::hex(GASES[s as usize].color),
            None => [0.86, 0.9, 0.95],
        };
        if species.is_some() {
            // puffs leave the nozzle itself and spread as they slow, so the spray is seen coming out of the gun
            for _ in 0..4 {
                let r = &mut self.fx.rng;
                let t = r.f() * 0.06;
                let p = o + d * t + v3(r.r(0.01), r.r(0.01), r.r(0.01));
                let jit = v3(r.r(1.0), r.r(1.0), r.r(1.0)) * (v0 * 0.04);
                let life = (len / v0.max(1.0) * 3.0).clamp(0.5, 1.6);
                self.smoke.spawn(p, d * (v0 * 0.3) + jit, col, 0.6, 0.02, 0.3, life, 0.0);
            }
        } else {
            // wind: short streaks rushing along the jet, flickering frame to frame like moving air
            let side = if d.y.abs() < 0.9 { d.cross(V3::Y).norm() } else { d.cross(v3(1.0, 0.0, 0.0)).norm() };
            let up = side.cross(d);
            for _ in 0..7 {
                let r = &mut self.fx.rng;
                let t = 0.02 + r.f() * (len - 0.02).max(0.1);
                let rad = (R0 + SPREAD * t) * r.f().sqrt();
                let ang = r.f() * std::f32::consts::TAU;
                let p = o + d * t + side * (rad * ang.cos()) + up * (rad * ang.sin());
                let l = (Self::jet_speed(v0, t) * 0.006).clamp(0.04, 0.2);
                self.tracers.push(crate::game::Tracer { a: p, b: p + d * l, t: 0.05, ap: true });
            }
        }
    }

    /// A jet of air from `o` along `d` at `v0` m/s, `len` metres long: push loose bodies, fluid and gas.
    pub fn blow(&mut self, o: V3, d: V3, v0: f32, len: f32, dt: f32) {
        // loose pieces: drag ½ρv²·A on their cross-section, as acceleration on their mass
        for b in self.bodies.iter_mut() {
            let c = b.pos;
            let t = (c - o).dot(d);
            // the jet reaches the body it stops at: its near surface is at `len`
            if t <= 0.0 || t > len + b.rad {
                continue;
            }
            let perp = (c - o - d * t).len();
            if perp > R0 + SPREAD * t + b.rad {
                continue;
            }
            let v = Self::jet_speed(v0, t);
            let kg = (b.m * crate::bodies::KG_PER_M).max(0.02);
            let vol = b.m * crate::world::VS * crate::world::VS * crate::world::VS;
            let area = vol.powf(2.0 / 3.0);
            // what the body already moves at with the wind counts against it
            let rel = (v - b.v.dot(d)).max(0.0);
            let f = 0.5 * RHO * rel * rel * area;
            let dv = (f / kg * dt).min(rel);
            if dv > 1e-4 {
                b.v += d * dv;
                b.rest = 0;
                b.sleep = false;
            }
        }
        // people
        self.blow_chars(o, d, |t| Self::jet_speed(v0, t), |t| R0 + SPREAD * t, len, dt);
        // ropes and cloth
        self.blow_softs(o, d, len, |t| Self::jet_speed(v0, t), |t| R0 + SPREAD * t, dt);
        // fluid particles: carried towards the jet's speed
        for i in 0..self.water.n {
            let p = self.water.p[i];
            let t = (p - o).dot(d);
            if t <= 0.0 || t > len || (p - o - d * t).len() > R0 + SPREAD * t {
                continue;
            }
            let v = Self::jet_speed(v0, t);
            let rel = v - self.water.v[i].dot(d);
            if rel > 0.0 {
                self.water.v[i] += d * (rel * (dt * 6.0).min(1.0));
            }
        }
        // gas: carried a cell downwind as fast as the jet goes
        let mut t = 0.1;
        while t < len && self.detail_on(crate::detail::GAS) {
            let v = Self::jet_speed(v0, t);
            let frac = v * dt / GSIZE;
            let r = R0 + SPREAD * t;
            let p = o + d * t;
            self.gas.push(p, d, frac);
            if r > GSIZE * 0.75 {
                // a wide jet carries the cells beside its axis too
                let side = if d.y.abs() < 0.9 { d.cross(V3::Y).norm() } else { d.cross(v3(1.0, 0.0, 0.0)).norm() };
                let up = side.cross(d);
                for off in [side, -side, up, -up] {
                    self.gas.push(p + off * (r * 0.6), d, frac * 0.6);
                }
            }
            t += GSIZE;
        }
    }

    /// Haze: puffs in each gas's tint where the air holds it, near the eye.
    pub(crate) fn gas_haze(&mut self, dt: f32) {
        self.haze_t += dt;
        if self.haze_t < HAZE_TICK || !self.gas.active {
            return;
        }
        self.haze_t = 0.0;
        let eye = self.cam_pos;
        let (lo, hi) = (self.gas.lo, self.gas.hi);
        let rc = (HAZE_REACH / GSIZE) as i32;
        let (ex, ey, ez) = crate::gas::gcell(eye);
        let mut n = 0;
        let start = self.fx.rng.below(7) as i32;
        'outer: for y in lo.1.max(ey - rc)..=hi.1.min(ey + rc) {
            for z in lo.2.max(ez - rc)..=hi.2.min(ez + rc) {
                for x in lo.0.max(ex - rc)..=hi.0.min(ex + rc) {
                    // spread the budget over the volume: a different seventh each round
                    if (x + y * 3 + z * 5 + start).rem_euclid(7) != 0 {
                        continue;
                    }
                    // hot air is a fire's exhaust: the flames and their smoke already show it
                    if self.gas.warm_at(x, y, z) > HAZE_WARM {
                        continue;
                    }
                    let c = self.gas.c[gidx(x, y, z)];
                    let mut a = 0.0;
                    let mut col = [0.0f32; 3];
                    for (s, &f) in c.iter().enumerate() {
                        let g = GASES[s];
                        if f < g.haze_from || g.haze <= 0.0 {
                            continue;
                        }
                        // a few percent past where it starts already tints the air
                        let w = ((f - g.haze_from) * 6.0 + 0.07).min(1.0) * g.haze;
                        let rgb = crate::fx::hex(g.color);
                        for k in 0..3 {
                            col[k] += rgb[k] * w;
                        }
                        a += w;
                    }
                    if a < 0.02 {
                        continue;
                    }
                    let p = gcentre(x, y, z);
                    if p.dist_sq(eye) > HAZE_REACH * HAZE_REACH {
                        continue;
                    }
                    for k in 0..3 {
                        col[k] /= a;
                    }
                    let r = &mut self.fx.rng;
                    let q = p + v3(r.r(GSIZE * 0.5), r.r(GSIZE * 0.5), r.r(GSIZE * 0.5));
                    let v = v3(r.r(0.05), r.r(0.05), r.r(0.05));
                    self.smoke.spawn(q, v, col, (a * 0.6).min(0.5), GSIZE * 1.4, GSIZE * 2.2, HAZE_TICK * 7.0 * 1.1, 0.0);
                    n += 1;
                    if n >= HAZE_MAX {
                        break 'outer;
                    }
                }
            }
        }
    }
}
