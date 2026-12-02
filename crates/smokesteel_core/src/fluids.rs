//! Smoke (buoyant, turbulent particles that slide along walls) and water (position-based fluid particles with swept
//! collision so they never tunnel, boiling off hot metal as steam). Prototype `smoke`, `waterStep` (water solver replaced).

use crate::bodies::exit_normal;
use crate::fx::Filter;
use crate::game::Game;
use crate::math::{v3, Rng, V3};
use crate::pool::par_for;
use crate::world::{idx, in_bounds, World, VS};

pub const SMAX: usize = 2600;
/// Live blast plumes at once.
const PMAX: usize = 8;
const NO_PLUME: u8 = 255;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SmokeKind {
    Grey,
    Soot,
    Steam,
}

/// How a puff moves: drifting (muzzle, fuse, leftovers), rising in a column (fire, beams, steam), or carried by a blast
/// plume (mushroom cloud).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Drift,
    Column,
    Blast,
}

/// A rising, spreading thermal from an explosion. Its puffs circulate around a ring (up through the middle, out over
/// the top, down the outside), which rolls the cloud into a mushroom cap; it slows as the heat fades and flattens
/// into a wide cloud under a ceiling.
#[derive(Clone, Copy, Debug)]
pub struct Plume {
    pub p: V3,
    pub v: V3,
    pub heat: f32,
    pub r: f32,
    pub age: f32,
    pub life: f32,
    pub alive: bool,
}

pub struct Smoke {
    head: usize,
    pub p: Vec<V3>,
    pub v: Vec<V3>,
    pub life: Vec<f32>,
    pub life0: Vec<f32>,
    pub s0: Vec<f32>,
    pub s1: Vec<f32>,
    pub ht: Vec<f32>,
    pub a: Vec<f32>,
    pub col: Vec<[f32; 3]>,
    pub motion: Vec<Motion>,
    plume: Vec<u8>,
    pub plumes: [Plume; PMAX],
}

impl Default for Smoke {
    fn default() -> Self {
        Self::new()
    }
}

/// Room height the plumes treat as a ceiling (open-topped test room: walls are 4 m).
const CEIL: f32 = 3.7;

impl Smoke {
    pub fn new() -> Self {
        Smoke {
            head: 0,
            p: vec![V3::ZERO; SMAX],
            v: vec![V3::ZERO; SMAX],
            life: vec![0.0; SMAX],
            life0: vec![1.0; SMAX],
            s0: vec![0.0; SMAX],
            s1: vec![0.0; SMAX],
            ht: vec![0.0; SMAX],
            a: vec![0.0; SMAX],
            col: vec![[0.0; 3]; SMAX],
            motion: vec![Motion::Drift; SMAX],
            plume: vec![NO_PLUME; SMAX],
            plumes: [Plume { p: V3::ZERO, v: V3::ZERO, heat: 0.0, r: 0.0, age: 0.0, life: 0.0, alive: false }; PMAX],
        }
    }
    /// A drifting puff.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&mut self, p: V3, v: V3, c: [f32; 3], a: f32, s0: f32, s1: f32, life: f32, ht: f32) -> usize {
        let i = self.head;
        self.head = (self.head + 1) % SMAX;
        self.p[i] = p;
        self.v[i] = v;
        self.life[i] = life;
        self.life0[i] = life;
        self.s0[i] = s0;
        self.s1[i] = s1;
        self.ht[i] = ht;
        self.a[i] = a;
        self.col[i] = c;
        self.motion[i] = Motion::Drift;
        self.plume[i] = NO_PLUME;
        i
    }
    pub fn live(&self) -> usize {
        self.life.iter().filter(|&&l| l > 0.0).count()
    }
    pub fn clear(&mut self) {
        self.life.iter_mut().for_each(|l| *l = 0.0);
        self.plumes.iter_mut().for_each(|p| p.alive = false);
    }

    /// Explosion smoke: a dense ball of puffs riding a new plume, plus a trailing stem that rises behind it.
    /// `scale` ~1 for a pipe bomb.
    pub fn blast(&mut self, p: V3, scale: f32, rng: &mut Rng) {
        let slot = (0..PMAX).find(|&k| !self.plumes[k].alive).unwrap_or_else(|| {
            // reuse the oldest
            (0..PMAX).max_by(|&a, &b| self.plumes[a].age.total_cmp(&self.plumes[b].age)).unwrap_or(0)
        });
        let r0 = 0.45 * scale;
        self.plumes[slot] = Plume { p: p + v3(0.0, 0.15, 0.0), v: v3(0.0, 0.6, 0.0), heat: 1.0, r: r0, age: 0.0, life: 7.5, alive: true };
        let cap = (70.0 * scale) as usize;
        for _ in 0..cap {
            // uniform-ish in a ball
            let d = loop {
                let d = v3(rng.r(1.0), rng.r(1.0), rng.r(1.0));
                if d.len_sq() <= 1.0 {
                    // upper half-ball, flattened: the blast sits on the ground it came from
                    break v3(d.x, d.y.abs() * 0.7, d.z);
                }
            };
            let g = 0.22 + rng.f() * 0.22;
            let s0 = (0.3 + rng.f() * 0.25) * scale;
            let s1 = (1.0 + rng.f() * 0.6) * scale;
            let life = 7.0 + rng.f() * 3.5;
            let i = self.spawn(p + d * (r0 * 0.8), d * (1.4 * scale), [g, g * 0.97, g * 0.94], 0.85, s0, s1, life, 0.0);
            self.motion[i] = Motion::Blast;
            self.plume[i] = slot as u8;
        }
        let stem = (22.0 * scale) as usize;
        for k in 0..stem {
            let g = 0.3 + rng.f() * 0.15;
            let q = p + v3(rng.r(0.15), k as f32 / stem as f32 * 0.25, rng.r(0.15));
            let i = self.spawn(q, v3(rng.r(0.15), 0.3 + rng.f() * 0.4, rng.r(0.15)), [g, g, g * 0.97], 0.55, 0.3 * scale, 0.8 * scale, 4.0 + rng.f() * 2.0, 0.25);
            self.motion[i] = Motion::Column;
        }
    }

    /// A puff that rises in a column (fires, beams, steam).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_column(&mut self, p: V3, v: V3, c: [f32; 3], a: f32, s0: f32, s1: f32, life: f32, rise: f32) {
        let i = self.spawn(p, v, c, a, s0, s1, life, rise);
        self.motion[i] = Motion::Column;
    }

    pub fn update(&mut self, dt: f32, t: f32, w: &World, rng: &mut Rng) {
        let solid = |p: V3| {
            let (x, y, z) = p.cell();
            w.solid(x, y, z)
        };
        // plumes
        for k in 0..PMAX {
            let pl = &mut self.plumes[k];
            if !pl.alive {
                continue;
            }
            pl.age += dt;
            let capped = pl.p.y + pl.r * 0.55 > CEIL || solid(pl.p + v3(0.0, pl.r * 0.7, 0.0));
            let buoy = if capped { 0.0 } else { 3.2 * pl.heat };
            pl.v.y += (buoy - 1.3 * pl.v.y) * dt;
            if capped && pl.v.y > 0.0 {
                pl.v.y *= 0.05f32.powf(dt);
            }
            pl.v.x *= 0.3f32.powf(dt);
            pl.v.z *= 0.3f32.powf(dt);
            pl.heat *= 0.6f32.powf(dt);
            pl.p += pl.v * dt;
            // grows as it entrains air; spreads faster once it hits the ceiling
            pl.r = (pl.r + dt * if capped { 0.55 } else { 0.22 }).min(2.4);
            if pl.age > pl.life {
                pl.alive = false;
            }
        }
        for i in 0..SMAX {
            if self.life[i] <= 0.0 {
                continue;
            }
            self.life[i] -= dt;
            if self.life[i] <= 0.0 {
                continue;
            }
            let age = self.life0[i] - self.life[i];
            let V3 { x, y, z } = self.p[i];
            // gentle large-scale swirl, stronger as puffs get older and break up
            let swirl = v3(
                (y * 3.1 + t * 0.9 + z * 1.7).sin() + (z * 2.3 - t * 0.6).sin(),
                (x * 2.1 + z * 2.9 + t).sin() * 0.4,
                (x * 2.7 - t * 0.8 + y * 1.3).cos() + (x * 1.9 + t * 0.5).sin(),
            );
            let mut pl = self.plume[i];
            if pl != NO_PLUME && !self.plumes[pl as usize].alive {
                self.plume[i] = NO_PLUME;
                self.motion[i] = Motion::Drift;
                pl = NO_PLUME;
            }
            let v = &mut self.v[i];
            match self.motion[i] {
                Motion::Blast if pl != NO_PLUME => {
                    let pm = self.plumes[pl as usize];
                    let o = self.p[i] - pm.p;
                    let hl = (o.x * o.x + o.z * o.z).sqrt();
                    let rdir = if hl > 1e-4 { v3(o.x / hl, 0.0, o.z / hl) } else { V3::ZERO };
                    let (rho, zz) = (hl / pm.r, o.y / pm.r);
                    // ring vortex around (rho 0.55, z 0): tangent (dz, -drho) = up inside, out on top, down outside
                    let (dr, dz) = (rho - 0.55, zz);
                    let s = (1.7 * pm.v.y.max(0.0) + 0.25) * pm.r * (-(dr * dr + dz * dz) / 0.35).exp();
                    let ring = rdir * (dz * s) + v3(0.0, -dr * s, 0.0);
                    // stay together: pull back puffs that wander out of the cloud
                    let q = o.len() / pm.r;
                    let keep = if q > 1.0 { o * (-(q - 1.0) * 1.8 / q.max(1e-3)) } else { V3::ZERO };
                    let target = pm.v + ring + keep + swirl * 0.05;
                    *v += (target - *v) * (3.0 * dt).min(1.0);
                }
                Motion::Column => {
                    // rise at a steady speed, a tight column near the source that widens and wavers with age
                    let rise = if self.ht[i] > 0.0 { self.ht[i] + 0.5 } else { 0.9 };
                    let k = (age / 2.5).min(1.0);
                    v.y += (rise * (1.0 - 0.5 * k) - v.y) * 1.6 * dt;
                    let lat = 0.4f32.powf(dt);
                    v.x *= lat;
                    v.z *= lat;
                    // billows: the column wanders and breaks up as it rises
                    let wob = 0.15 + 1.1 * k;
                    v.x += (swirl.x * wob + rng.r(0.6) * k) * dt;
                    v.z += (swirl.z * wob + rng.r(0.6) * k) * dt;
                }
                _ => {
                    // drifting: slow lift, slow swirl, strong drag
                    v.y += (0.12 - v.y) * 0.8 * dt;
                    *v += swirl * (0.12 * dt);
                    *v *= 0.5f32.powf(dt);
                }
            }
            if solid(self.p[i]) {
                // spawned inside a wall or floor: float out instead of sticking
                self.p[i] += v3(0.0, 0.6 * dt, 0.0) + *v * dt;
                continue;
            }
            let mut nx = x + v.x * dt;
            if solid(v3(nx, y, z)) {
                v.x *= -0.15;
                nx = x;
            }
            let mut ny = y + v.y * dt;
            if solid(v3(nx, ny, z)) {
                if v.y > 0.0 {
                    // hit a ceiling: spread sideways
                    v.x += rng.r(0.6);
                    v.z += rng.r(0.6);
                }
                v.y *= -0.1;
                ny = y;
            }
            let mut nz = z + v.z * dt;
            if solid(v3(nx, ny, nz)) {
                v.z *= -0.15;
                nz = z;
            }
            self.p[i] = v3(nx, ny, nz);
        }
    }
    /// Live puffs as (position, size, rgba).
    pub fn sprites(&self, out: &mut Vec<(V3, f32, [f32; 4])>) {
        for i in 0..SMAX {
            if self.life[i] <= 0.0 {
                continue;
            }
            let k = 1.0 - self.life[i] / self.life0[i];
            let s = self.s0[i] + (self.s1[i] - self.s0[i]) * (1.0 - (1.0 - k) * (1.0 - k));
            // fade in fast, hold, then thin out over the last part of its life
            let age = self.life0[i] - self.life[i];
            let a = self.a[i] * (age * 6.0).min(1.0) * (1.0 - k).powf(0.8);
            let c = self.col[i];
            out.push((self.p[i], s, [c[0], c[1], c[2], a]));
        }
    }
}

pub const WMAX: usize = 10000;
/// Kernel radius: two particle spacings (particles start one per 5 cm cell).
const H: f32 = 0.1;
const H2: f32 = H * H;
const TBL: usize = 32768;
/// Particle collision radius against the floor.
const WR: f32 = 0.022;
const WVMAX: f32 = 16.0;
const ITERS: usize = 4;
/// Water substeps per second: compression under gravity scales with the substep squared.
const SUBHZ: f32 = 60.0;
/// Constraint relaxation (keeps the solve soft enough to stay stable).
const EPS: f32 = 60.0;
/// XSPH viscosity: low, so water runs and sloshes instead of oozing.
const VISC: f32 = 0.04;
/// Seconds for a spilled one-particle-deep film to dry.
const EVAP_T: f32 = 8.0;
/// Artificial pressure (tensile instability fix + a little surface tension).
const SCORR_K: f32 = 0.0;
const MAXN: usize = 48;
const POLY6: f32 = 315.0 / (64.0 * std::f32::consts::PI * H2 * H2 * H2 * H2 * H);
const SPIKY: f32 = -45.0 / (std::f32::consts::PI * H2 * H2 * H2);

#[inline]
fn poly6(r2: f32) -> f32 {
    if r2 >= H2 {
        0.0
    } else {
        let d = H2 - r2;
        POLY6 * d * d * d
    }
}
/// Gradient of the spiky kernel at offset d (pointing from j to i), length r.
#[inline]
fn spiky_grad(d: V3, r: f32) -> V3 {
    if r >= H || r < 1e-9 {
        V3::ZERO
    } else {
        let k = H - r;
        d * (SPIKY * k * k / r)
    }
}

/// Solid voxel centres near a particle, used as fixed boundary particles (same 5 cm spacing as the fluid), so water
/// against walls and floors has full density instead of packing tight, and walls push back smoothly.
const MAXG: usize = 40;
#[derive(Clone, Copy)]
struct Gh {
    n: u32,
    p: [V3; MAXG],
}

#[derive(Clone, Copy)]
struct Nb {
    n: u32,
    j: [u32; MAXN],
}

/// Move from `p` by `d` one axis at a time in small steps, stopping each axis at the first solid cell, and keep the
/// particle's radius off the floor. Water can never cross a wall, however fast it moves.
fn sweep(w: &World, p: V3, d: V3) -> V3 {
    let mut q = p;
    for a in 0..3 {
        let da = d.get(a);
        if da == 0.0 {
            continue;
        }
        let st = ((da.abs() / (VS * 0.4)).ceil() as i32).max(1);
        let s = da / st as f32;
        for _ in 0..st {
            let mut t = q;
            t.set(a, t.get(a) + s);
            let probe = if a == 1 && s < 0.0 { t.get(1) - WR } else { t.get(a) };
            let mut c = t;
            c.set(a, probe);
            let (x, y, z) = c.cell();
            if w.solid(x, y, z) {
                break;
            }
            q = t;
        }
    }
    q
}

/// Water as position-based fluid particles (Macklin & Müller 2013): an incompressibility constraint per particle solved
/// with a few Jacobi iterations, artificial pressure for clean splashes, light XSPH viscosity, swept voxel collision so
/// a jet never tunnels through a 5 cm wall. Lone droplets (spray, splatter) evaporate after a while.
pub struct Water {
    pub n: usize,
    pub p: Vec<V3>,
    pp: Vec<V3>,
    pub v: Vec<V3>,
    lone: Vec<f32>,
    /// Water left in a particle (1 = full). Spilled water lying as a thin film on a surface evaporates.
    pub mass: Vec<f32>,
    lam: Vec<f32>,
    dp: Vec<V3>,
    nb: Vec<Nb>,
    gh: Vec<Gh>,
    cnt: Vec<u32>,
    sort: Vec<u32>,
    key: Vec<u32>,
    rho0: f32,
    scorr_w: f32,
    scan: usize,
}

impl Default for Water {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn hk(a: i32, b: i32, c: i32) -> usize {
    ((a.wrapping_mul(73856093) ^ b.wrapping_mul(19349663) ^ c.wrapping_mul(83492791)) as u32 as usize) & (TBL - 1)
}
#[inline]
fn cell_of(p: V3) -> (i32, i32, i32) {
    ((p.x / H).floor() as i32, (p.y / H).floor() as i32, (p.z / H).floor() as i32)
}

impl Water {
    pub fn new() -> Self {
        // rest density = the density of the 5 cm lattice the tanks are filled with
        let mut rho0 = 0.0;
        for z in -2..=2 {
            for y in -2..=2 {
                for x in -2..=2 {
                    let r2 = ((x * x + y * y + z * z) as f32) * VS * VS;
                    rho0 += poly6(r2);
                }
            }
        }
        Water {
            n: 0,
            p: vec![V3::ZERO; WMAX],
            pp: vec![V3::ZERO; WMAX],
            v: vec![V3::ZERO; WMAX],
            lone: vec![0.0; WMAX],
            mass: vec![1.0; WMAX],
            lam: vec![0.0; WMAX],
            dp: vec![V3::ZERO; WMAX],
            nb: vec![Nb { n: 0, j: [0; MAXN] }; WMAX],
            gh: vec![Gh { n: 0, p: [V3::ZERO; MAXG] }; WMAX],
            cnt: vec![0; TBL + 1],
            sort: vec![0; WMAX],
            key: vec![0; WMAX],
            rho0,
            scorr_w: poly6((0.2 * H) * (0.2 * H)),
            scan: 0,
        }
    }
    pub fn full(&self) -> bool {
        self.n >= WMAX
    }
    pub fn add(&mut self, p: V3, v: V3) {
        if self.n >= WMAX {
            return;
        }
        self.p[self.n] = p;
        self.v[self.n] = v;
        self.lone[self.n] = 0.0;
        self.mass[self.n] = 1.0;
        self.n += 1;
    }
    fn del(&mut self, i: usize) {
        self.n -= 1;
        self.p[i] = self.p[self.n];
        self.v[i] = self.v[self.n];
        self.lone[i] = self.lone[self.n];
        self.mass[i] = self.mass[self.n];
    }
    /// One water particle per empty cell in the box.
    #[allow(clippy::too_many_arguments)]
    pub fn fill(&mut self, w: &World, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, rng: &mut Rng) {
        for y in y0..y1 {
            for z in z0..z1 {
                for x in x0..x1 {
                    if w.mat[idx(x, y, z)] == 0 {
                        self.add(v3((x as f32 + 0.5) * VS + rng.r(0.004), (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS + rng.r(0.004)), V3::ZERO);
                    }
                }
            }
        }
    }

    fn build_grid(&mut self, w: &World) {
        let n = self.n;
        self.cnt.iter_mut().for_each(|c| *c = 0);
        for i in 0..n {
            let (a, b, c) = cell_of(self.p[i]);
            let k = hk(a, b, c);
            self.key[i] = k as u32;
            self.cnt[k + 1] += 1;
        }
        for k in 1..=TBL {
            self.cnt[k] += self.cnt[k - 1];
        }
        let mut off = self.cnt.clone();
        for i in 0..n {
            let k = self.key[i] as usize;
            self.sort[off[k] as usize] = i as u32;
            off[k] += 1;
        }
        let (p, cnt, sort) = (&self.p[..n], &self.cnt, &self.sort);
        par_for(&mut self.nb[..n], |i, nb| {
            let pi = p[i];
            let (cx, cy, cz) = cell_of(pi);
            nb.n = 0;
            for a in -1..=1 {
                for b in -1..=1 {
                    for c in -1..=1 {
                        let k = hk(cx + a, cy + b, cz + c);
                        for s in cnt[k]..cnt[k + 1] {
                            let j = sort[s as usize];
                            if j as usize == i || (nb.n as usize) >= MAXN {
                                continue;
                            }
                            if (p[j as usize] - pi).len_sq() < H2 {
                                nb.j[nb.n as usize] = j;
                                nb.n += 1;
                            }
                        }
                    }
                }
            }
        });
        let p = &self.p[..n];
        par_for(&mut self.gh[..n], |i, g| {
            let pi = p[i];
            let (cx, cy, cz) = pi.cell();
            g.n = 0;
            let r2 = (H + 0.01) * (H + 0.01);
            for y in cy - 2..=cy + 2 {
                for z in cz - 2..=cz + 2 {
                    for x in cx - 2..=cx + 2 {
                        if (g.n as usize) < MAXG && w.solid(x, y, z) {
                            let c = v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                            if (c - pi).len_sq() < r2 {
                                g.p[g.n as usize] = c;
                                g.n += 1;
                            }
                        }
                    }
                }
            }
        });
    }

    /// Push a particle out of solid cells; `floor_fric` damps sliding on contact.
    fn resolve(&mut self, i: usize, w: &World) {
        let sol = |x: i32, y: i32, z: i32| w.solid(x, y, z);
        for _ in 0..3 {
            let p = self.p[i];
            let (cx, cy, cz) = p.cell();
            if w.solid(cx, cy, cz) {
                let (dep, nrm) = exit_normal(&sol, cx, cy, cz, p.x / VS - cx as f32, p.y / VS - cy as f32, p.z / VS - cz as f32);
                self.p[i] += nrm * (dep + 0.001);
                continue;
            }
            let fy = ((p.y - WR) / VS).floor() as i32;
            if fy != cy && w.solid(cx, fy, cz) {
                self.p[i].y = (fy + 1) as f32 * VS + WR;
            }
            break;
        }
    }

    pub fn step(&mut self, dt: f32, w: &World) {
        let n = self.n;
        if n == 0 {
            return;
        }
        // predict, then sweep from the last free point so fast jets stop at walls
        let solid_at = |p: V3| {
            let (x, y, z) = p.cell();
            w.solid(x, y, z)
        };
        for i in 0..n {
            self.v[i].y -= 9.8 * dt;
            self.pp[i] = self.p[i];
            if solid_at(self.p[i]) {
                self.resolve(i, w);
            }
            self.p[i] = sweep(w, self.p[i], self.v[i] * dt);
        }
        self.build_grid(w);
        let rho0 = self.rho0;
        let inv_w = 1.0 / self.scorr_w;
        for _ in 0..ITERS {
            {
                let (p, nb, gh) = (&self.p[..n], &self.nb[..n], &self.gh[..n]);
                par_for(&mut self.lam[..n], |i, lam| {
                    let pi = p[i];
                    let mut rho = poly6(0.0);
                    let mut gi = V3::ZERO;
                    let mut sum2 = 0.0;
                    let nbi = &nb[i];
                    for &j in &nbi.j[..nbi.n as usize] {
                        let d = pi - p[j as usize];
                        let r2 = d.len_sq();
                        rho += poly6(r2);
                        let g = spiky_grad(d, r2.sqrt()) * (1.0 / rho0);
                        gi += g;
                        sum2 += g.len_sq();
                    }
                    let ghi = &gh[i];
                    for &b in &ghi.p[..ghi.n as usize] {
                        let d = pi - b;
                        let r2 = d.len_sq();
                        rho += poly6(r2);
                        gi += spiky_grad(d, r2.sqrt()) * (1.0 / rho0);
                    }
                    // unilateral: only resist compression, so surfaces separate cleanly
                    let c = (rho / rho0 - 1.0).max(0.0);
                    *lam = -c / (gi.len_sq() + sum2 + EPS);
                });
            }
            {
                let (p, nb, gh, lam) = (&self.p[..n], &self.nb[..n], &self.gh[..n], &self.lam[..n]);
                par_for(&mut self.dp[..n], |i, dp| {
                    let pi = p[i];
                    let mut acc = V3::ZERO;
                    let nbi = &nb[i];
                    for &j in &nbi.j[..nbi.n as usize] {
                        let d = pi - p[j as usize];
                        let r2 = d.len_sq();
                        let wr = poly6(r2) * inv_w;
                        let sc = -SCORR_K * wr * wr * wr * wr;
                        acc += spiky_grad(d, r2.sqrt()) * (lam[i] + lam[j as usize] + sc);
                    }
                    let ghi = &gh[i];
                    for &b in &ghi.p[..ghi.n as usize] {
                        let d = pi - b;
                        acc += spiky_grad(d, d.len()) * lam[i];
                    }
                    *dp = acc * (1.0 / rho0);
                });
            }
            for i in 0..n {
                let d = self.dp[i];
                // cap a single correction to a fraction of the spacing (stability at contacts)
                let l = d.len();
                let d = if l > VS * 0.5 { d * (VS * 0.5 / l) } else { d };
                self.p[i] = sweep(w, self.p[i], d);
            }
        }
        // velocities from positions, then XSPH smoothing
        for i in 0..n {
            let mut v = (self.p[i] - self.pp[i]) / dt;
            let sp = v.len_sq();
            if sp > WVMAX * WVMAX {
                v *= WVMAX / sp.sqrt();
            }
            self.dp[i] = v;
        }
        {
            let (p, nb, vel) = (&self.p[..n], &self.nb[..n], &self.dp[..n]);
            par_for(&mut self.v[..n], |i, v| {
                let pi = p[i];
                let vi = vel[i];
                let mut acc = V3::ZERO;
                let nbi = &nb[i];
                for &j in &nbi.j[..nbi.n as usize] {
                    let wgt = poly6((pi - p[j as usize]).len_sq()) / rho0;
                    acc += (vel[j as usize] - vi) * wgt;
                }
                *v = vi + acc * VISC;
            });
        }
        // floor drag only where resting on something (tiny: water slides)
        for i in 0..n {
            let p = self.p[i];
            let (cx, _, cz) = p.cell();
            let fy = ((p.y - WR - 0.004) / VS).floor() as i32;
            let on_surface = w.solid(cx, fy, cz);
            if on_surface {
                self.v[i].x *= 0.995;
                self.v[i].z *= 0.995;
            }
            self.lone[i] = if self.nb[i].n < 3 { self.lone[i] + dt } else { 0.0 };
            // a film one particle deep lying on a surface (spilled water, never a filled container: those have water
            // below or above every particle) dries out over ~8 s
            if on_surface && self.v[i].len_sq() < 0.25 {
                let nbi = &self.nb[i];
                let deep = nbi.j[..nbi.n as usize].iter().any(|&j| (self.p[j as usize].y - p.y).abs() > 0.03);
                if !deep {
                    self.mass[i] -= dt / EVAP_T;
                }
            }
        }
        let mut i = self.n;
        while i > 0 {
            i -= 1;
            if self.p[i].y < -1.0 || !self.p[i].y.is_finite() || self.lone[i] > 3.0 || self.mass[i] <= 0.0 {
                self.del(i);
            }
        }
    }

    /// Live particles as (position, size, data): data.r = speed / WVMAX (the renderer turns fast water into foam),
    /// data.g = 1 for a lone droplet, data.b = water left (evaporating films shrink).
    pub fn sprites(&self, out: &mut Vec<(V3, f32, [f32; 4])>) {
        for i in 0..self.n {
            let sp = (self.v[i].len() / WVMAX).min(1.0);
            out.push((self.p[i], 0.075, [sp, if self.nb[i].n < 3 { 1.0 } else { 0.0 }, self.mass[i], 1.0]));
        }
    }
}

impl Game {
    pub fn fx_smoke(&mut self, p: V3, n: usize, spread: f32, kind: SmokeKind) {
        for _ in 0..n {
            let r = &mut self.fx.rng;
            let c = match kind {
                SmokeKind::Steam => [0.92, 0.94, 0.97],
                SmokeKind::Soot => [0.22, 0.21, 0.2],
                SmokeKind::Grey => [0.42, 0.42, 0.43],
            };
            let k = 0.9 + r.f() * 0.2;
            let q = v3(p.x + r.r(spread), p.y + r.r(spread), p.z + r.r(spread));
            let v = v3(r.r(0.6), 0.2 + r.f() * 0.4, r.r(0.6));
            let steam = kind == SmokeKind::Steam;
            let s0 = 0.08 + r.f() * 0.08;
            let s1 = 0.5 + r.f() * 0.5;
            let life = if steam { 1.6 + r.f() } else { 3.0 + r.f() * 3.0 };
            // columns: steam rises fast and thins, soot/grey rises steadily and stays dense
            let v = v3(v.x * 0.3, v.y, v.z * 0.3);
            self.smoke.spawn_column(q, v, [c[0] * k, c[1] * k, c[2] * k], if steam { 0.4 } else { 0.5 }, s0, s1 * 1.3, life, if steam { 0.9 } else { 0.55 });
        }
    }

    /// Blast wave on water and smoke.
    pub fn push_fluids(&mut self, p: V3, r: f32, k: f32) {
        let r2 = r * r;
        let wt = &mut self.water;
        for i in 0..wt.n {
            let d = wt.p[i] - p;
            let d2 = d.len_sq();
            if d2 < r2 {
                let dl = d2.sqrt().max(1e-6);
                let f = k * (1.0 - dl / r) / dl;
                wt.v[i] += d * f;
                wt.v[i].y += 1.0;
            }
        }
        let s = &mut self.smoke;
        for i in 0..SMAX {
            if s.life[i] <= 0.0 {
                continue;
            }
            let d = s.p[i] - p;
            let d2 = d.len_sq();
            if d2 < r2 * 2.0 {
                let dl = d2.sqrt().max(1e-6);
                let f = k * 0.6 * (1.0 - dl / (r * 1.41)) / dl;
                s.v[i] += d * f;
            }
        }
    }

    pub fn update_water(&mut self, dt: f32) {
        if self.water.n == 0 {
            return;
        }
        let sub = ((dt / (1.0 / SUBHZ) - 0.01).ceil() as i32).clamp(1, 6);
        for _ in 0..sub {
            self.water.step(dt / sub as f32, &self.world);
        }
        // water on hot metal cools it and boils off as steam
        if !self.heat.is_empty() && self.water.n > 0 {
            let m = self.water.n.min(700);
            let mut s = 0;
            while s < m {
                if self.water.n == 0 {
                    break;
                }
                let i = (self.water.scan + s) % self.water.n;
                let p = self.water.p[i];
                let (cx, cy, cz) = p.cell();
                let mut hit = false;
                for (a, b, c) in [(0, 0, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                    if !in_bounds(cx + a, cy + b, cz + c) {
                        continue;
                    }
                    let k = idx(cx + a, cy + b, cz + c);
                    if let Some(h) = self.heat.get_mut(&k) {
                        if *h > 0.4 {
                            *h -= 1.2;
                            hit = true;
                        }
                    }
                }
                if hit {
                    self.fx_smoke(p + v3(0.0, 0.03, 0.0), 1, 0.02, SmokeKind::Steam);
                    if self.now - self.sizzle_t > 0.12 {
                        self.sizzle_t = self.now;
                        let f = 3000.0 + self.fx.rng.f() * 1500.0;
                        self.fx.noise(0.25, Filter::High, f, 0.12);
                    }
                    if self.fx.rng.f() < 0.3 {
                        self.water.del(i);
                    }
                }
                s += 1;
            }
            self.water.scan = (self.water.scan + m) % self.water.n.max(1);
        }
    }
}
