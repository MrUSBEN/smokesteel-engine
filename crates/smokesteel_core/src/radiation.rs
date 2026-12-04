//! Radioactivity, as table columns. A material or fluid with `activity` gives off gamma rays: its dose rate at 1 m
//! (mSv/h per voxel or particle), falling with the square of distance and through every voxel in the way by that
//! voxel's `shield` (linear attenuation, 1/m: lead and steel stop a lot, concrete some, wood little). Sources lose
//! activity with their `half_life` and warm themselves by decay heat (`thermal`). People soak up dose; the player
//! hears it as a Geiger counter's clicks.
//!
//! Sources are summed per gas-grid cell (20 cm) and each sum is traced to where the dose is wanted, so a puddle of
//! goo costs a handful of rays, not thousands.

use std::collections::HashMap;

use crate::game::Game;
use crate::gas::{gcell, gcentre, gidx, GSIZE};
use crate::material::material;
use crate::math::V3;
use crate::probe::{cell_pos, CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, View};
use crate::world::{in_bounds, idx, NX, NY, NZ, VS};

/// Seconds between radiation updates.
pub const RAD_TICK: f32 = 0.25;
/// Decay heat (W, at the game's heat pace) per mSv/h at 1 m of activity.
pub const DECAY_W: f32 = 0.6;
/// Longest ray traced (m): further sources are ignored.
const REACH: f32 = 12.0;
/// Dose (Sv) that drops a person, and the lethal one.
pub const DOSE_COLLAPSE: f32 = 4.0;
/// Shield of air-filled cells (1/m): nothing.
const AIR_MU: f32 = 0.0;

#[derive(Default)]
pub struct Radiation {
    /// World cells with activity, found by a one-off scan then kept as voxels are placed and removed.
    pub sources: Vec<usize>,
    scanned: bool,
    /// Remaining share of each decaying world source's activity.
    pub left: HashMap<usize, f32>,
    /// Summed sources: centre of activity, total (mSv/h at 1 m).
    pub clusters: Vec<(V3, f32)>,
    pub t: f32,
    /// Dose rate at the player's head (mSv/h) and their total dose (Sv).
    pub player_rate: f32,
    pub player_dose: f32,
    click: f32,
}

impl Game {
    /// Note a voxel placed or changed at world cell `k` that might be radioactive.
    pub fn rad_note(&mut self, k: usize) {
        if material(self.world.mat[k]).activity > 0.0 && !self.rad.sources.contains(&k) {
            self.rad.sources.push(k);
        }
    }

    /// Share of gamma rays that get from `a` to `b` through what is in between.
    pub fn transmission(&self, a: V3, b: V3) -> f32 {
        let d = b - a;
        let len = d.len();
        if len < 1e-4 {
            return 1.0;
        }
        let steps = ((len / (VS * 0.5)).ceil() as usize).min(600);
        let dl = len / steps as f32;
        let mut mu_l = 0.0;
        let (ka, kb) = (a.cell(), b.cell());
        for s in 0..steps {
            let p = a + d * ((s as f32 + 0.5) / steps as f32);
            let c = p.cell();
            // the source's and target's own cells don't shield themselves
            if c == ka || c == kb {
                continue;
            }
            let m = self.world.get(c.0, c.1, c.2);
            mu_l += if m == 0 { AIR_MU } else { material(m).shield } * dl;
            if mu_l > 30.0 {
                return 0.0;
            }
        }
        (-mu_l).exp()
    }

    /// Gamma dose rate (mSv/h) at `p`.
    pub fn dose_rate(&self, p: V3) -> f32 {
        let mut r = 0.0;
        for &(c, a) in &self.rad.clusters {
            let d2 = c.dist_sq(p);
            if d2 > REACH * REACH {
                continue;
            }
            r += a * self.transmission(c, p) / d2.max(0.01);
        }
        r
    }

    pub(crate) fn update_radiation(&mut self, dt: f32) {
        self.rad.t += dt;
        // Geiger clicks for the player, at a rate that follows the dose rate
        self.rad.click += dt * (self.rad.player_rate * 4.0).min(60.0);
        if self.rad.click >= 1.0 && self.playing {
            self.rad.click -= self.rad.click.floor();
            if self.rad.player_rate > 0.05 {
                let f = 3500.0 + self.fx.rng.f() * 2500.0;
                self.fx.noise(0.012, crate::fx::Filter::High, f, (0.05 + self.rad.player_rate * 0.01).min(0.25));
            }
        }
        if self.rad.t < RAD_TICK {
            return;
        }
        let tick = self.rad.t;
        self.rad.t = 0.0;
        if !self.rad.scanned {
            self.rad.scanned = true;
            let hot: Vec<u8> = (0..crate::material::MATERIALS.len() as u8).filter(|&m| material(m).activity > 0.0).collect();
            if !hot.is_empty() {
                for (k, &m) in self.world.mat.iter().enumerate() {
                    if hot.contains(&m) {
                        self.rad.sources.push(k);
                    }
                }
            }
        }
        // sum the sources per 20 cm cell; decay what decays and warm it
        let mut sums: HashMap<usize, (V3, f32)> = HashMap::new();
        let mut gone: Vec<usize> = Vec::new();
        let mut heat: Vec<(usize, f32)> = Vec::new();
        let srcs = std::mem::take(&mut self.rad.sources);
        let mut keep = Vec::with_capacity(srcs.len());
        for k in srcs {
            let mt = material(self.world.mat[k]);
            if mt.activity <= 0.0 {
                gone.push(k);
                continue;
            }
            let mut a = mt.activity;
            if mt.half_life > 0.0 {
                let l = self.rad.left.entry(k).or_insert(1.0);
                *l *= 0.5f32.powf(tick / mt.half_life);
                a *= *l;
            }
            let p = cell_pos(k);
            let (x, y, z) = gcell(p);
            let e = sums.entry(gidx(x, y, z)).or_insert((V3::ZERO, 0.0));
            e.0 += p * a;
            e.1 += a;
            heat.push((k, a * DECAY_W * crate::thermal::THERM_SPEED * tick));
            keep.push(k);
        }
        self.rad.sources = keep;
        for k in gone {
            self.rad.left.remove(&k);
        }
        for i in 0..self.water.n {
            let a = crate::fluids::FLUIDS[self.water.kind[i] as usize].activity;
            if a > 0.0 {
                let p = self.water.p[i];
                let (x, y, z) = gcell(p);
                if x < 0 || y < 0 || z < 0 {
                    continue;
                }
                let e = sums.entry(gidx(x, y, z)).or_insert((V3::ZERO, 0.0));
                e.0 += p * a;
                e.1 += a;
            }
        }
        self.rad.clusters = sums.into_values().filter(|s| s.1 > 0.0).map(|(p, a)| (p * (1.0 / a), a)).collect();
        if !self.is_frozen(crate::probe::sys::THERMAL) {
            for (k, j) in heat {
                if j > 0.0 {
                    self.add_heat_world(k, j);
                }
            }
        }
        if self.rad.clusters.is_empty() {
            self.rad.player_rate = 0.0;
            return;
        }
        // dose: the player and everyone else (mSv/h over `tick` game seconds, at the game's time pace)
        let eye = self.cam_pos;
        self.rad.player_rate = self.dose_rate(eye);
        self.rad.player_dose += self.rad.player_rate * tick * crate::thermal::THERM_SPEED / 3.6e6;
        for ci in 0..self.chars.len() {
            if self.chars[ci].dead() {
                continue;
            }
            let p = self.chars[ci].center();
            let r = self.dose_rate(p);
            let c = &mut self.chars[ci];
            c.dose += r * tick * crate::thermal::THERM_SPEED / 3.6e6;
            if c.dose >= DOSE_COLLAPSE && c.conscious {
                c.collapse("radiation sickness");
                self.events.log(self.now, "Radiation", "collapse", p, || format!("a person collapsed from radiation ({:.1} Sv)", DOSE_COLLAPSE));
            }
        }
    }
}

// ---------------- debug ----------------

fn dbg_dose(g: &Game, v: &View, out: &mut Vec<Mark>) {
    if g.rad.clusters.is_empty() {
        return;
    }
    // sample the dose rate on the 20 cm grid around the view (budgeted: each sample traces every source)
    let r = (v.r / GSIZE).ceil() as i32;
    let (cx, cy, cz) = gcell(v.c);
    let r = r.min(30);
    let cost = g.rad.clusters.len().max(1);
    let most = (40_000 / cost).min(v.budget);
    let mut n = 0;
    for y in (cy - r).max(0)..(cy + r).min(NY / 4) {
        for z in (cz - r).max(0)..(cz + r).min(NZ / 4) {
            for x in (cx - r).max(0)..(cx + r).min(NX / 4) {
                if n >= most {
                    return;
                }
                let p = gcentre(x, y, z);
                if !v.sees(p) && v.slice.is_some() {
                    continue;
                }
                if p.dist_sq(v.c) > v.r * v.r {
                    continue;
                }
                let (vx, vy, vz) = p.cell();
                if in_bounds(vx, vy, vz) && g.world.mat[idx(vx, vy, vz)] != 0 {
                    continue;
                }
                let d = g.dose_rate(p);
                n += 1;
                if d > 0.05 {
                    // log scale: 0.1 mSv/h .. 1 Sv/h
                    out.push(Mark { p, q: crate::math::Quat::IDENTITY, s: GSIZE * 0.35, v: (d.log10() + 1.0).clamp(0.0, 4.0) });
                }
            }
        }
    }
}

fn dbg_sources(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for &(p, a) in &g.rad.clusters {
        if out.len() < v.budget && v.sees(p) {
            out.push(Mark { p, q: crate::math::Quat::IDENTITY, s: GSIZE * 0.6, v: a });
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    let (p, m) = match t {
        Target::World(k) => (cell_pos(k), Some(g.world.mat[k])),
        Target::Body(bi, k) => {
            let b = &g.bodies[bi];
            let (x, y, z) = b.cell_of(k);
            (b.to_world(crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)), Some(b.gm[k]))
        }
        Target::Particle(i) => (g.water.p[i], None),
    };
    if let Some(m) = m {
        let mt = material(m);
        out.push(("gamma".into(), format!("shield {:.0}/m (5 cm stops {:.0} %){}", mt.shield, (1.0 - (-mt.shield * VS).exp()) * 100.0, if mt.activity > 0.0 { format!(" · source {:.1} mSv/h at 1 m", mt.activity) } else { String::new() })));
    }
    if !g.rad.clusters.is_empty() {
        out.push(("dose rate".into(), format!("{:.2} mSv/h here", g.dose_rate(p))));
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Radiation",
    bit: crate::probe::sys::RADIATION,
    fields: &[
        FieldDef { id: "dose", name: "Dose rate (log10 mSv/h + 1)", unit: "0.1..1000", lo: 0.0, hi: 4.0, ramp: Ramp::Seq, sample: dbg_dose },
        FieldDef { id: "radsrc", name: "Sources (mSv/h at 1 m)", unit: "", lo: 0.0, hi: 50.0, ramp: Ramp::Seq, sample: dbg_sources },
    ],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "source voxels", unit: "", get: |g| g.rad.sources.len() as f32 },
        CounterDef { name: "source clusters", unit: "", get: |g| g.rad.clusters.len() as f32 },
        CounterDef { name: "player dose rate", unit: "mSv/h", get: |g| g.rad.player_rate },
        CounterDef { name: "player dose", unit: "Sv", get: |g| g.rad.player_dose },
    ],
    inspect: dbg_inspect,
};
