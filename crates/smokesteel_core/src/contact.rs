//! People meet everything else. A person is solid to fluids, wind and flying pieces the same way a loose body is:
//!
//! - fluid particles that reach a part are pushed back out of it and bounce off with what the part is doing; the
//!   momentum they lose pushes the person (a hose stream staggers someone, a flood can knock them over);
//! - what a particle carries acts where it touches: hot fluid scalds, a corrosive one (any fluid with a reaction row
//!   on organics, `react::REACTIONS`) burns skin at that row's rate, a dousing one puts a burning person out;
//! - a loose piece flying into someone hits with its momentum: it bruises, staggers or knocks them down, and bounces;
//! - wind (`gasgun::blow`) pushes people by the same drag rule as anything else.
//!
//! Every push goes through `shove_char`: a standing person takes it as a stagger (their feet slide, they flinch),
//! and past `KNOCK` N·s gathered in a moment they go over as a ragdoll; someone already down is simply pushed.

use crate::character::tissue;
use crate::fluids::FLUIDS;
use crate::game::Game;
use crate::math::{v3, V3};
use crate::react::{Agent, REACTIONS};
use crate::world::VS;

/// Mass (kg) one fluid particle carries, for its push (about 85 ml of water).
const KG_P: f32 = 0.085;
/// A standing person's mass for staggering (kg).
const MASS: f32 = 75.0;
/// Impulse (N·s) gathered within about a second that knocks a standing person over.
pub const KNOCK: f32 = 95.0;
/// How fast gathered impulse fades (1/s) and how fast a stagger stops (1/s).
const SHOVE_FADE: f32 = 1.5;
const STAGGER_STOP: f32 = 5.0;
/// Particles bounce off skin and cloth with this much of their normal speed.
const BOUNCE: f32 = 0.15;
/// A flying piece slower than this (m/s) relative to a person only rests against them.
const HIT_V: f32 = 3.0;
/// Burns: scalding from this temperature (°C), and heat units per kelvin above it per second; a corrosive row's rate
/// to heat units per second.
const SCALD_T: f32 = 55.0;
const SCALD_K: f32 = 0.02;
const CORRODE_K: f32 = 32.0;
/// How far (cells) from a part a particle still touches it.
const TOUCH: f32 = 0.7;

impl Game {
    /// Push person `ci` by impulse `j` (N·s) at `at` on part `pi`.
    pub fn shove_char(&mut self, ci: usize, pi: usize, j: V3, at: V3) {
        let Some(c) = self.chars.get_mut(ci) else { return };
        if pi >= c.parts.len() {
            return;
        }
        c.wake();
        if c.ragdoll || !c.conscious {
            c.push(pi, j, at);
            return;
        }
        c.shove += j;
        c.stagger += v3(j.x, 0.0, j.z) / MASS;
        if c.shove.len() > KNOCK {
            let s = c.shove;
            c.shove = V3::ZERO;
            c.collapse("knocked over");
            c.getup = crate::character::GETUP_DELAY;
            c.push(pi, s * 0.6, at);
        }
    }

    /// Everything in this file, once a frame.
    pub(crate) fn update_contact(&mut self, dt: f32) {
        if self.chars.is_empty() {
            return;
        }
        // staggers: the feet slide with the push, then stop; gathered impulse fades
        for c in self.chars.iter_mut() {
            if c.stagger.len_sq() > 1e-6 {
                c.pos += c.stagger * dt;
                c.stagger = c.stagger * (-STAGGER_STOP * dt).exp();
            }
            c.shove = c.shove * (-SHOVE_FADE * dt).exp();
        }
        self.fluids_on_chars(dt);
        self.bodies_on_chars();
    }

    /// Fluid particles against people's parts: collide, push, scald, corrode, douse.
    fn fluids_on_chars(&mut self, dt: f32) {
        let n = self.water.n;
        if n == 0 {
            return;
        }
        // corrosion per fluid kind from the reaction table: rows on organics driven by that fluid
        let corrode = |kind: u8| -> f32 {
            REACTIONS.iter().filter(|r| r.agent == Agent::Fluid(kind) && r.target & crate::material::chem::ORGANIC != 0).map(|r| r.rate).sum::<f32>()
        };
        let mut pushes: Vec<(usize, usize, V3, V3)> = Vec::new();
        let mut burns: Vec<(usize, V3, f32, f32)> = Vec::new();
        for ci in 0..self.chars.len() {
            let cc = self.chars[ci].center();
            let mut push_sum: Vec<(usize, V3, V3)> = Vec::new();
            let mut touches: Vec<(usize, V3)> = Vec::new();
            let mut doused = 0.0f32;
            for i in 0..n {
                let p = self.water.p[i];
                let d = p - cc;
                if d.x.abs() > 1.0 || d.z.abs() > 1.0 || d.y < -1.3 || d.y > 1.2 {
                    continue;
                }
                let c = &self.chars[ci];
                for (pi, part) in c.parts.iter().enumerate() {
                    if part.n == 0 {
                        continue;
                    }
                    // inside this part's voxels? (grid coordinates, a particle radius of margin)
                    let g = part.to_grid(part.to_local(p)) / VS;
                    let (i0, j0, k0) = (g.x.floor() as i32, g.y.floor() as i32, g.z.floor() as i32);
                    if part.get(i0, j0, k0) == 0 {
                        // not in it, but resting against it (within `TOUCH` cells): it still acts on the skin
                        let near = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(a, b, cc)| {
                            let q = g + v3(a as f32, b as f32, cc as f32) * TOUCH;
                            part.get(q.x.floor() as i32, q.y.floor() as i32, q.z.floor() as i32) != 0
                        });
                        if near {
                            touches.push((i, p));
                            break;
                        }
                        continue;
                    }
                    // out along the shortest way to the part grid's surface
                    let ex = [g.x, part.gw as f32 - g.x, g.y, part.gh as f32 - g.y, g.z, part.gd as f32 - g.z];
                    let (mut best, mut ax) = (f32::MAX, 0);
                    for (a, &e) in ex.iter().enumerate() {
                        if e < best {
                            best = e;
                            ax = a;
                        }
                    }
                    let ln = match ax {
                        0 => v3(-1.0, 0.0, 0.0),
                        1 => v3(1.0, 0.0, 0.0),
                        2 => v3(0.0, -1.0, 0.0),
                        3 => v3(0.0, 1.0, 0.0),
                        4 => v3(0.0, 0.0, -1.0),
                        _ => v3(0.0, 0.0, 1.0),
                    };
                    let nrm = part.q.rot(ln);
                    let out = p + nrm * (best * VS + 0.01);
                    let vp = part.v;
                    let v = self.water.v[i];
                    let rel = v - vp;
                    let vn = rel.dot(nrm);
                    let nv = if vn < 0.0 { vp + (rel - nrm * (vn * (1.0 + BOUNCE))) * 0.9 } else { v };
                    // what the particle lost, the person gets
                    let kg = KG_P * self.water.mass[i].clamp(0.2, 1.0);
                    let j = (v - nv) * kg;
                    push_sum.push((pi, j, out));
                    touches.push((i, out));
                    self.water.p[i] = out;
                    self.water.v[i] = nv;
                    break;
                }
            }
            // what the touching particles carry acts on the skin there
            for &(i, at) in &touches {
                let kind = self.water.kind[i];
                let fd = &FLUIDS[kind as usize];
                let t = self.water.temp_of(i);
                if t > SCALD_T {
                    let hu = (t - SCALD_T) * SCALD_K;
                    burns.push((ci, at, hu * dt, (t - 40.0) / 125.0));
                }
                let cr = corrode(kind);
                if cr > 0.0 && self.water.conc[i] > 0.1 {
                    let hu = cr * CORRODE_K * self.water.conc[i];
                    burns.push((ci, at, hu * dt, 4.0 * self.water.conc[i] + 6.0));
                }
                doused += fd.douse;
            }
            if doused > 0.0 && self.chars[ci].fire > 0.0 {
                self.chars[ci].fire -= doused * dt * 3.0;
            }
            // one push per part, at the average spot
            let np = self.chars[ci].parts.len();
            for pi in 0..np {
                let (mut j, mut at, mut k) = (V3::ZERO, V3::ZERO, 0.0);
                for &(q, jj, a) in &push_sum {
                    if q == pi {
                        j += jj;
                        at += a;
                        k += 1.0;
                    }
                }
                if k > 0.0 {
                    pushes.push((ci, pi, j, at / k));
                }
            }
        }
        for (ci, pi, j, at) in pushes {
            if j.len_sq() > 1e-8 {
                self.shove_char(ci, pi, j, at);
            }
        }
        // many particles on one spot are one burn: keep the strongest few per person
        burns.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        let mut per = vec![0u32; self.chars.len()];
        for (ci, p, add, max) in burns {
            if per[ci] < 12 {
                per[ci] += 1;
                self.heat_char(ci, p, 0.07, add * 4.0, max);
            }
        }
    }

    /// Loose pieces flying into people: bruise, stagger or knock down, and bounce off.
    fn bodies_on_chars(&mut self) {
        let mut hits: Vec<(usize, usize, usize, V3, V3)> = Vec::new();
        for (bi, b) in self.bodies.iter().enumerate() {
            if b.v.len_sq() < HIT_V * HIT_V {
                continue;
            }
            for (ci, c) in self.chars.iter().enumerate() {
                if c.center().dist(b.pos) > 1.4 + b.rad {
                    continue;
                }
                for (pi, part) in c.parts.iter().enumerate() {
                    if part.n == 0 {
                        continue;
                    }
                    let l = part.to_local(b.pos);
                    let g = part.to_grid(l) / VS;
                    let m = b.rad / VS;
                    let inside = g.x > -m && g.y > -m && g.z > -m && g.x < part.gw as f32 + m && g.y < part.gh as f32 + m && g.z < part.gd as f32 + m;
                    if inside {
                        let rel = b.v - part.v;
                        if rel.dot(part.x() - b.pos) > 0.0 {
                            hits.push((bi, ci, pi, rel, b.pos));
                        }
                        break;
                    }
                }
            }
        }
        for (bi, ci, pi, rel, at) in hits {
            let kg = (self.bodies[bi].m * crate::bodies::KG_PER_M).max(0.05);
            let j = rel * kg;
            // the piece stops against the person and drops back
            let b = &mut self.bodies[bi];
            b.v = b.v - rel * 0.85;
            b.wake();
            self.shove_char(ci, pi, j, at);
            self.bruise_at(ci, pi, at, (j.len() / 30.0).min(1.0));
            let pl = self.pl.p;
            let c = &mut self.chars[ci];
            if c.conscious {
                c.threat = c.def().threat_hold;
                c.threat_at = pl;
            }
            self.fx.at(at, |fx| fx.noise(0.05, crate::fx::Filter::Low, 220.0, (j.len() / 60.0).clamp(0.15, 0.6)));
        }
    }

    /// Wind on people: drag ½ρv²·A on each part in the jet (see `gasgun::blow`).
    pub(crate) fn blow_chars(&mut self, o: V3, d: V3, speed: impl Fn(f32) -> f32, cone: impl Fn(f32) -> f32, len: f32, dt: f32) {
        let mut pushes = Vec::new();
        for (ci, c) in self.chars.iter().enumerate() {
            for (pi, part) in c.parts.iter().enumerate() {
                if part.n == 0 {
                    continue;
                }
                let x = part.x();
                let t = (x - o).dot(d);
                if t <= 0.0 || t > len + 0.2 || (x - o - d * t).len() > cone(t) + 0.1 {
                    continue;
                }
                let area = (part.n as f32 * VS * VS * VS).powf(2.0 / 3.0);
                let rel = (speed(t) - part.v.dot(d)).max(0.0);
                let f = 0.5 * 1.2 * rel * rel * area;
                pushes.push((ci, pi, d * (f * dt), x));
            }
        }
        for (ci, pi, j, x) in pushes {
            self.shove_char(ci, pi, j, x);
        }
    }

    /// A bruise of strength `k` (0..1) where `p` touches part `pi` of person `ci`.
    pub(crate) fn bruise_at(&mut self, ci: usize, pi: usize, p: V3, k: f32) {
        // how much of each channel a full bruise takes away: darker, towards purple
        const BRUISE: [f32; 3] = [0.45, 0.65, 0.4];
        let part = &mut self.chars[ci].parts[pi];
        let g = part.to_grid(part.to_local(p)) / VS;
        let mut any = false;
        for n in 0..part.tis.len() {
            if part.tis[n] == 0 || tissue(part.tis[n]).armor > 1 {
                continue;
            }
            let (i, j, kk) = part.cell_of(n);
            let dd = v3(i as f32 + 0.5, j as f32 + 0.5, kk as f32 + 0.5).dist(g);
            if dd < 2.0 {
                let w = 0.6 * k * (1.0 - dd / 2.0);
                for a in 0..3 {
                    part.col[n][a] = (part.col[n][a] as f32 * (1.0 - w * BRUISE[a])) as u8;
                }
                any = true;
            }
        }
        if any {
            part.rev += 1;
        }
    }
}
