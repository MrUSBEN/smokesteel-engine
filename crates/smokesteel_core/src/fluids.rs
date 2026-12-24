//! Smoke (buoyant, turbulent particles that slide along walls) and water (position-based fluid particles with swept
//! collision so they never tunnel, boiling off hot metal as steam). Prototype `smoke`, `waterStep` (water solver replaced).

use crate::bodies::exit_normal;
use crate::game::Game;
use crate::material::{Therm, NEVER};
use crate::math::{v3, Rng, V3};
use crate::thermal::{liquid_e, temp};
use crate::pool::par_for;
use crate::world::{idx, World, NX, NY, NZ, VS};

pub const SMAX: usize = 2600;
/// Live blast plumes at once.
const PMAX: usize = 8;
const NO_PLUME: u8 = 255;
/// A blast joins a live plume younger than this (s) when within (both radii) x 1.6 + `MERGE_GAP` m of it.
pub const MERGE_AGE: f32 = 5.0;
pub const MERGE_GAP: f32 = 2.0;
/// Largest radius a merged plume grows to (m); past it a new blast starts its own cloud.
pub const MERGE_R_MAX: f32 = 9.0;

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
    /// A spectacle puff (`bigevent.rs`): keeps the velocity it was given (slowly damped), no wind, no collision, its
    /// own life (a mushroom cloud hangs for minutes, kilometres up).
    Show,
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
    /// A big world: smoke lives in global space (no box to fade at), disperses faster in open air, and leans with
    /// the wind. Off (the test room): it stays in the room's box, which has a ceiling and walls.
    pub open_sides: bool,
    /// Big world: per puff, whether it is in open air (nothing solid over it), checked every few frames.
    sky: Vec<bool>,
    frame: u32,
    /// Wind (m/s, `Game::wind`): in a big world loose smoke and plumes drift with it (more above the window top).
    pub wind: V3,
    /// Corner (m) of the smoke volume the renderer draws (`NX × NY × NZ` cells; in a big world it follows the
    /// player): puffs fade out at its edges.
    pub origin: V3,
    /// The camera (big worlds): puffs beyond `PUFF_NEAR_M` are an effect — open air, nothing to bump into (a test
    /// on a page not built yet runs the terrain generator for the cell: a far meteor shower cost 40 ms a frame).
    pub ear: V3,
}

/// See `Smoke::ear`.
pub const PUFF_NEAR_M: f32 = 40.0;

impl Default for Smoke {
    fn default() -> Self {
        Self::new()
    }
}

/// Height (m above the window floor) the smoke volume reaches. Smoke rises past the window top into open air;
/// puffs fade out before this and before the window's sides, so no edge of the volume is ever seen.
pub const SMOKE_TOP: f32 = 16.0;
/// Width of that fade (m) at the top, and at the sides.
const TOP_FADE: f32 = 5.0;
const SIDE_FADE: f32 = 2.0;

/// How much a puff at `p` of size `s` still shows, from the edges of the smoke volume. The sides only fade in a big
/// world (`sides`): in a room the window's sides are its walls.
fn edge_fade(p: V3, s: f32, sides: bool) -> f32 {
    let (ex, ez) = (NX as f32 * VS, NZ as f32 * VS);
    let r = s * 0.5;
    let top = ((SMOKE_TOP - (p.y + r)) / TOP_FADE).clamp(0.0, 1.0);
    let side = if !sides { 1.0 } else { ((p.x - r).min(ex - p.x - r).min(p.z - r).min(ez - p.z - r) / SIDE_FADE).clamp(0.0, 1.0) };
    let f = top * side;
    f * f * (3.0 - 2.0 * f)
}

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
            open_sides: false,
            sky: vec![false; SMAX],
            frame: 0,
            origin: V3::ZERO,
            wind: V3::ZERO,
            ear: V3::ZERO,
        }
    }
    /// A drifting puff.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&mut self, p: V3, v: V3, c: [f32; 3], a: f32, s0: f32, s1: f32, life: f32, ht: f32) -> usize {
        // live spectacle puffs keep their slots (a mushroom cloud hangs for minutes; fire smoke would eat it)
        let mut i = self.head;
        for _ in 0..SMAX {
            if self.motion[i] != Motion::Show || self.life[i] <= 0.0 {
                break;
            }
            i = (i + 1) % SMAX;
        }
        self.head = (i + 1) % SMAX;
        // (smoke has its time: `ENDS`; the clouds of big events set their own)
        let life = life.min(crate::ends::ENDS[crate::ends::GAS].secs);
        self.sky[i] = false;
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

    /// Explosion smoke: a dense ball of puffs riding a plume, plus a trailing stem that rises behind it.
    /// `scale` ~1 for a pipe bomb.
    ///
    /// One cloud per place (coarse sim, rich looks): a blast inside or beside a live young plume joins it (the
    /// plume grows to the summed volume and gets the new heat) and only tops its puffs up, so a barrage makes a few
    /// big rolling clouds instead of dozens of overlapping ones fighting for the puff pool. Far from the camera the
    /// ball is made of fewer, bigger puffs (same look at that distance, a quarter of the slots). A plume slot that
    /// must be reused first lets its puffs go (they drift on as leftovers instead of flying to the new blast).
    pub fn blast(&mut self, p: V3, scale: f32, rng: &mut Rng) {
        let r0 = 0.45 * scale;
        // join a live plume close by
        let join = (0..PMAX)
            .filter(|&k| {
                let pl = &self.plumes[k];
                pl.alive && pl.age < MERGE_AGE && (pl.p - p).len() < (pl.r + r0) * 1.6 + MERGE_GAP
            })
            .min_by(|&a, &b| (self.plumes[a].p - p).len_sq().total_cmp(&(self.plumes[b].p - p).len_sq()));
        let slot = if let Some(k) = join {
            let pl = &mut self.plumes[k];
            let (v0, v1) = (pl.r.powi(3), r0.powi(3) * 2.0);
            let w = v1 / (v0 + v1);
            pl.p = pl.p + (p + v3(0.0, 0.15, 0.0) - pl.p) * w;
            pl.r = (v0 + v1).cbrt().min(MERGE_R_MAX);
            pl.heat = (pl.heat + 1.0).min(1.6);
            pl.v.y = pl.v.y.max(0.6);
            // a fed cloud lives on from now
            pl.age = (pl.age - 1.5).max(0.0);
            k
        } else {
            let k = (0..PMAX).find(|&k| !self.plumes[k].alive).unwrap_or_else(|| {
                (0..PMAX).max_by(|&a, &b| self.plumes[a].age.total_cmp(&self.plumes[b].age)).unwrap_or(0)
            });
            if self.plumes[k].alive {
                self.release_plume(k);
            }
            self.plumes[k] = Plume { p: p + v3(0.0, 0.15, 0.0), v: v3(0.0, 0.6, 0.0), heat: 1.0, r: r0, age: 0.0, life: 7.5, alive: true };
            k
        };
        // far: fewer, bigger puffs
        let far = self.open_sides && (p - self.ear).len_sq() > PUFF_NEAR_M * PUFF_NEAR_M;
        let (share, big) = if far { (0.25, 1.6) } else { (1.0, 1.0) };
        let mut cap = (70.0 * scale * share) as usize;
        if join.is_some() {
            // top up: a merged cloud keeps at most what one blast of its size would have
            let have = (0..SMAX).filter(|&i| self.life[i] > 0.0 && self.plume[i] == slot as u8).count();
            let want = (70.0 * (self.plumes[slot].r / 0.45) * share) as usize;
            cap = cap.min(want.saturating_sub(have)).max(cap / 4);
        }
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
            let s0 = (0.3 + rng.f() * 0.25) * scale * big;
            let s1 = (1.0 + rng.f() * 0.6) * scale * big;
            let life = 7.0 + rng.f() * 3.5;
            let at = if join.is_some() { p + d * (r0 * 0.8) * 0.5 + (self.plumes[slot].p - p) * 0.3 } else { p + d * (r0 * 0.8) };
            let i = self.spawn(at, d * (1.4 * scale), [g, g * 0.97, g * 0.94], 0.85, s0, s1, life, 0.0);
            self.motion[i] = Motion::Blast;
            self.plume[i] = slot as u8;
        }
        let stem = (22.0 * scale * share) as usize;
        for k in 0..stem {
            let g = 0.3 + rng.f() * 0.15;
            let q = p + v3(rng.r(0.15), k as f32 / stem as f32 * 0.25, rng.r(0.15));
            let i = self.spawn(q, v3(rng.r(0.15), 0.3 + rng.f() * 0.4, rng.r(0.15)), [g, g, g * 0.97], 0.55, 0.3 * scale * big, 0.8 * scale * big, 4.0 + rng.f() * 2.0, 0.25);
            self.motion[i] = Motion::Column;
        }
    }

    /// Let a plume's puffs go before its slot is reused: they drift on where they are.
    fn release_plume(&mut self, k: usize) {
        for i in 0..SMAX {
            if self.plume[i] == k as u8 {
                self.plume[i] = NO_PLUME;
                if self.motion[i] == Motion::Blast {
                    self.motion[i] = Motion::Drift;
                }
            }
        }
        self.plumes[k].alive = false;
    }

    /// A spectacle puff: moves at `v`, damped by `drag` (share lost a second), growing `s0` → `s1` over `life`.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_show(&mut self, p: V3, v: V3, c: [f32; 3], a: f32, s0: f32, s1: f32, life: f32, drag: f32) {
        let i = self.spawn(p, v, c, a, s0, s1, life, drag.clamp(0.0, 0.99));
        self.motion[i] = Motion::Show;
        (self.life[i], self.life0[i]) = (life, life);
        self.sky[i] = true;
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
            w.fsolid(x, y, z)
        };
        // open air: nothing solid in the 8 m over a point (sampled)
        let open_air = |p: V3| [0.3, 1.0, 2.0, 4.0, 8.0].iter().all(|&h| !solid(p + v3(0.0, h, 0.0)));
        self.frame = self.frame.wrapping_add(1);
        // plumes
        for k in 0..PMAX {
            let pl = &mut self.plumes[k];
            if !pl.alive {
                continue;
            }
            pl.age += dt;
            let far = self.open_sides && (pl.p - self.ear).len_sq() > PUFF_NEAR_M * PUFF_NEAR_M;
            let capped = !far && solid(pl.p + v3(0.0, pl.r * 0.7, 0.0));
            let buoy = if capped { 0.0 } else { 3.2 * pl.heat };
            pl.v.y += (buoy - 1.3 * pl.v.y) * dt;
            if capped && pl.v.y > 0.0 {
                pl.v.y *= 0.05f32.powf(dt);
            }
            pl.v.x *= 0.3f32.powf(dt);
            pl.v.z *= 0.3f32.powf(dt);
            if self.open_sides {
                // the wind leans the column (each plume is pushed toward half the wind speed)
                pl.v.x += (self.wind.x * 0.5 - pl.v.x) * (1.0 - 0.3f32.powf(dt));
                pl.v.z += (self.wind.z * 0.5 - pl.v.z) * (1.0 - 0.3f32.powf(dt));
            }
            pl.heat *= 0.6f32.powf(dt);
            pl.p += pl.v * dt;
            // grows as it entrains air; spreads faster once it hits the ceiling
            // in open air over the window it keeps growing and thins out (faster dispersion up there is cheaper too)
            let open = if self.open_sides { far || open_air(pl.p) } else { pl.p.y - self.origin.y > NY as f32 * VS };
            pl.r = (pl.r + dt * if capped { 0.55 } else if open { 0.5 } else { 0.22 }).min(if open { 5.0 } else { 2.4 });
            if open {
                pl.age += dt * 0.5;
            }
            if pl.age > pl.life {
                pl.alive = false;
            }
        }
        for i in 0..SMAX {
            if self.life[i] <= 0.0 {
                continue;
            }
            if self.motion[i] == Motion::Show {
                self.life[i] -= dt;
                let d = self.ht[i];
                self.v[i] *= (1.0 - d).powf(dt);
                self.p[i] += self.v[i] * dt;
                continue;
            }
            // far from the camera (big worlds): open air, and bumps tested on its turn only
            let far = self.open_sides && (self.p[i] - self.ear).len_sq() > PUFF_NEAR_M * PUFF_NEAR_M;
            // in open air the puff disperses faster (the more, the older it is): a big world asks the world above it
            // now and then; the test room, its box top
            let above = if self.open_sides {
                if far {
                    self.sky[i] = true;
                } else if (i as u32 + self.frame) % 8 == 0 {
                    self.sky[i] = open_air(self.p[i]);
                }
                if self.sky[i] {
                    1.0 + (self.life0[i] - self.life[i]) * 0.5
                } else {
                    0.0
                }
            } else {
                (self.p[i].y - self.origin.y - NY as f32 * VS).max(0.0)
            };
            self.life[i] -= dt * (1.0 + above * 0.25);
            if above > 0.0 {
                self.s1[i] += dt * 0.6;
            }
            if self.life[i] <= 0.0 || !self.open_sides && edge_fade(self.p[i] - self.origin, self.s1[i], false) <= 0.0 && above > 0.0 {
                self.life[i] = self.life[i].min(0.0);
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
            if self.open_sides && !matches!(self.motion[i], Motion::Blast) {
                // wind: older smoke and smoke over the window top go with it; a fresh column only leans
                let k = if above > 0.0 { 1.0 } else { 0.25 + 0.5 * (age / 4.0).min(1.0) };
                let r = (0.8 * dt).min(1.0);
                v.x += (self.wind.x * k - v.x) * r;
                v.z += (self.wind.z * k - v.z) * r;
            }
            if far {
                self.p[i] += *v * dt;
                continue;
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
            let fade = if self.open_sides { 1.0 } else { edge_fade(self.p[i] - self.origin, s, false) };
            let a = self.a[i] * (age * 6.0).min(1.0) * (1.0 - k).powf(0.8) * fade;
            let c = self.col[i];
            out.push((self.p[i], s, [c[0], c[1], c[2], a]));
        }
    }
}

pub const WMAX: usize = 10000;
/// Pool slots only grains knocked loose may take (see `Water::full`).
pub const GRAIN_RESERVE: usize = 2000;
/// A drop lower than this (m) is out of the world (through the floor: a fault).
const UNDER: f32 = crate::world::Y_MIN as f32 * crate::world::VS - 1.0;
/// Kernel radius: two particle spacings (particles start one per 5 cm cell).
const H: f32 = 0.1;
const H2: f32 = H * H;
const TBL: usize = 32768;
/// Particle collision radius against the floor.
const WR: f32 = 0.022;
/// How far over a surface (m, past the radius) a particle still counts as resting on it.
const REST_GAP: f32 = 0.012;
const WVMAX: f32 = 16.0;
/// Share of its own motion relative to a moving wall that a fluid particle touching it keeps each frame.
const CARRY_SLIP: f32 = 0.1;
/// A wall carries fluid only while it moves faster than this (m/s): tipped slowly, a crucible pours.
const CARRY_V: f32 = 0.3;
const ITERS: usize = 4;
/// Water substeps per second: compression under gravity scales with the substep squared.
const SUBHZ: f32 = 60.0;
/// Constraint relaxation (keeps the solve soft enough to stay stable).
const EPS: f32 = 60.0;
/// XSPH viscosity: low, so water runs and sloshes instead of oozing.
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
pub(crate) struct Nb {
    pub(crate) n: u32,
    pub(crate) j: [u32; MAXN],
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
            if w.fsolid(x, y, z) {
                break;
            }
            q = t;
        }
    }
    q
}

/// How a fluid behaves and looks. Every fluid runs through the same solver; only these numbers differ.
#[derive(Clone, Copy, Debug)]
pub struct FluidDef {
    pub name: &'static str,
    /// Density (kg/m³): what floats in what (a drop of another liquid in a lake or flood rises or sinks by it).
    pub dens: f32,
    /// XSPH viscosity: how much a particle takes on its neighbours' velocity per substep (0.04 runny .. 0.8 paste).
    pub visc: f32,
    /// Yield speed (m/s): a supported particle moving slower than this stops dead (Bingham plastic). 0 = always
    /// flows and levels out; higher = holds the shape it was piled in.
    pub yield_v: f32,
    /// Fraction of sliding speed lost per substep while touching a surface (wall/floor drag).
    pub drag: f32,
    /// Bulk damping (1/s): how fast motion dies inside a body of this fluid. High = it heaps where it lands and
    /// creeps outward over seconds; 0 = it runs freely.
    pub damp: f32,
    /// Seconds a one-particle-deep film takes to dry (0 = never).
    pub evap: f32,
    /// Seconds a lone droplet lives (0 = forever).
    pub lone_life: f32,
    /// Material it sets into (0 = never): a particle at rest whose heat content has fallen to `melt` (its latent
    /// heat given up) becomes one voxel of it, so a pour sets into the shape it flowed into. Grains (sand, snow) set
    /// as soon as they rest; a fluid with `dry` sets after resting that long.
    pub freeze: u8,
    /// Melting / setting point (°C; `NEVER` = no thermal setting): water 0, molten steel 1400.
    pub melt: f32,
    /// Temperature it leaves an emitter at (°C; NaN = the world temperature).
    pub t0: f32,
    /// Heat capacity, conductivity, latent heat of melting, emissivity (see `material::Therm`).
    pub therm: Therm,
    /// Heat transfer coefficient to what it touches (W/m²·K): liquid metal and boiling nitrogen are high, honey low.
    pub contact: f32,
    /// Boiling point (°C; `NEVER` = none) and latent heat of boiling (MJ/m³): heated past it, it boils away.
    pub boil: f32,
    pub vap: f32,
    /// Fluid kind it turns into when it melts (`NO_FLUID` = none): snow → water.
    pub thaw: u8,
    /// Seconds at rest before it sets regardless of temperature (0 = never): radioactive goo dries to a crust.
    pub dry: f32,
    /// Extra bulk damping as it gets less liquid (thickens toward its setting point).
    pub stiff: f32,
    /// How well it puts out fire it touches (0 = not at all, 1 = water): smothers and cools burning voxels and people.
    pub douse: f32,
    /// What it boils into (`gas::GASES` species, `gas::NO_GAS` = nothing) and the litres of gas one particle makes.
    pub gas: u8,
    pub gas_l: f32,
    /// Water one particle carries (kg) and soaks into what it lies on (see `moisture`).
    pub water: f32,
    /// What it becomes once its strength is used up by reactions (`NO_FLUID` = it never runs out): spent acid is
    /// just water. Each particle's strength is `Water::conc`.
    pub spent: u8,
    /// Gamma dose rate one particle gives at 1 m (mSv/h; see `radiation`).
    pub activity: f32,
    /// Burning fuel (napalm): seconds a particle burns (0 = it does not). While it burns its heat is held at `t0`
    /// (the fuel's flame), so it lights what it lies on by the usual contact heat; then it is spent and gone.
    pub burn: f32,
    pub look: FluidLook,
}

/// How a fluid is drawn. Every fluid goes through the same screen-space surface pass (particles splatted as spheres,
/// depth smoothed into one surface, then shaded); only these numbers differ. The renderer uploads one row per fluid.
#[derive(Clone, Copy, Debug)]
pub struct FluidLook {
    /// Body colour (sRGB): what light scattered inside the fluid looks like. With `tex`, the texture's two colours
    /// replace it, mixed by each particle's material coordinate (which moves with the fluid).
    pub col: u32,
    pub tex: Option<crate::material::VolTex>,
    /// Drawn particle diameter (m). Particles sit 5 cm apart, so ~0.08+ overlaps into one body.
    pub size: f32,
    /// Surface smoothing radius (m): how much the particle bumps are blurred away.
    pub smooth: f32,
    /// Beer-Lambert absorption per metre of fluid (r, g, b): low = clear, ~300+ = opaque.
    pub absorb: [f32; 3],
    /// How far the background bends through the surface (0 = none).
    pub refract: f32,
    /// Reflectance looking straight at it (0.02 water .. 0.05 oil) and how much of the room it mirrors (0 matte .. 1).
    pub f0: f32,
    pub mirror: f32,
    /// Sun highlight: sharpness (Phong exponent) and strength.
    pub spec_pow: f32,
    pub spec: f32,
    /// Wrapped diffuse: light bleeding round the shape (0 hard .. 1 soft, like cream).
    pub wrap: f32,
    /// Fast or splashing fluid whitens into foam (0 = never).
    pub foam: f32,
    /// Seconds of motion each moving particle is smeared over (extra splats back along its velocity), so a falling
    /// stream whose particles have pulled apart still draws as one rope (0 = droplets stay round).
    pub trail: f32,
    /// Light given off (multiple of `glow`, scaled by temperature for hot fluids) and its colour (sRGB).
    pub emit: f32,
    pub glow: u32,
}

pub mod fluid {
    pub const WATER: u8 = 0;
    pub const HONEY: u8 = 1;
    pub const TAR: u8 = 2;
    pub const ICE_CREAM: u8 = 3;
    pub const LAVA: u8 = 4;
    pub const MOLTEN: u8 = 5;
    pub const RADIOACTIVE: u8 = 6;
    pub const SAND: u8 = 7;
    pub const MOLTEN_GLASS: u8 = 8;
    pub const SLAG: u8 = 9;
    pub const NITROGEN: u8 = 10;
    pub const SNOW: u8 = 11;
    pub const ACID: u8 = 12;
    pub const MOLTEN_COPPER: u8 = 13;
    /// Burning gelled fuel (the flamethrower's).
    pub const NAPALM: u8 = 14;
}

/// `FluidDef::thaw` of a fluid that melts into nothing else.
pub const NO_FLUID: u8 = 255;

pub static FLUIDS: crate::live::LiveTable<FluidDef, 15> = crate::live::LiveTable::new([
    FluidDef {
        name: "Water",
        dens: 1000.0,
        visc: 0.04,
        yield_v: 0.0,
        drag: 0.005,
        damp: 0.0,
        evap: 8.0,
        lone_life: 3.0,
        freeze: crate::material::id::ICE,
        melt: 0.0,
        t0: 15.0,
        therm: Therm { cap: 4.18, cond: 0.6, latent: 334.0, emis: 0.95 },
        contact: 500.0,
        boil: 100.0,
        vap: 2260.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 1.0,
        gas: crate::gas::gas::STEAM,
        gas_l: 208.0,
        water: 0.125,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x1a4a50, tex: None, size: 0.085, smooth: 0.04, absorb: [0.6, 0.19, 0.2], refract: 0.035, f0: 0.02, mirror: 1.0, spec_pow: 220.0, spec: 1.6, wrap: 0.0, foam: 1.0, trail: 0.0, emit: 0.0, glow: 0 },
    },
    FluidDef {
        name: "Honey",
        dens: 1420.0,
        visc: 0.6,
        yield_v: 0.012,
        drag: 0.2,
        damp: 80.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: 0,
        melt: NEVER,
        t0: f32::NAN,
        therm: Therm { cap: 3.0, cond: 0.5, latent: 0.0, emis: 0.9 },
        contact: 300.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.5,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0xd07a10, tex: None, size: 0.095, smooth: 0.075, absorb: [3.0, 14.0, 60.0], refract: 0.025, f0: 0.04, mirror: 0.7, spec_pow: 160.0, spec: 1.4, wrap: 0.35, foam: 0.0, trail: 0.04, emit: 0.0, glow: 0 },
    },
    FluidDef {
        name: "Tar",
        dens: 1150.0,
        visc: 0.3,
        yield_v: 0.0,
        drag: 0.03,
        damp: 2.5,
        evap: 0.0,
        lone_life: 0.0,
        freeze: 0,
        melt: NEVER,
        t0: f32::NAN,
        therm: Therm { cap: 2.0, cond: 0.2, latent: 0.0, emis: 0.95 },
        contact: 300.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x0c0a09, tex: None, size: 0.095, smooth: 0.06, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.05, mirror: 1.0, spec_pow: 260.0, spec: 2.0, wrap: 0.0, foam: 0.0, trail: 0.04, emit: 0.0, glow: 0 },
    },
    FluidDef {
        name: "Ice cream",
        dens: 550.0,
        visc: 0.75,
        yield_v: 0.3,
        drag: 0.7,
        damp: 6.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: 0,
        melt: NEVER,
        t0: -10.0,
        therm: Therm { cap: 3.0, cond: 0.5, latent: 0.0, emis: 0.95 },
        contact: 300.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.6,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook {
            col: 0xf4a6c6,
            tex: Some(crate::material::VolTex { a: 0xf2a0c4, b: 0x92cdee, freq: 7.0, warp: 0.45, bands: 1.0, sharp: 0.18 }),
            size: 0.1,
            smooth: 0.06,
            absorb: [400.0, 400.0, 400.0],
            refract: 0.0,
            f0: 0.02,
            mirror: 0.08,
            spec_pow: 14.0,
            spec: 0.2,
            wrap: 0.6,
            foam: 0.0,
            trail: 0.04,
            emit: 0.0,
            glow: 0,
        },
    },
    FluidDef {
        name: "Lava",
        dens: 2600.0,
        visc: 0.5,
        yield_v: 0.02,
        drag: 0.3,
        damp: 5.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::BASALT,
        melt: 1100.0,
        t0: 1200.0,
        therm: Therm { cap: 2.9, cond: 1.5, latent: 1080.0, emis: 0.9 },
        contact: 2000.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 18.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x2a120a, tex: None, size: 0.1, smooth: 0.07, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.04, mirror: 0.15, spec_pow: 50.0, spec: 0.4, wrap: 0.25, foam: 0.0, trail: 0.04, emit: 2.6, glow: 0xff5212 },
    },
    FluidDef {
        name: "Molten metal",
        dens: 7000.0,
        visc: 0.12,
        yield_v: 0.0,
        drag: 0.12,
        damp: 2.5,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::MIXED_METAL,
        melt: 1400.0,
        t0: 1600.0,
        therm: Therm { cap: 4.5, cond: 30.0, latent: 2100.0, emis: 0.35 },
        contact: 3000.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 30.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x5e5650, tex: None, size: 0.09, smooth: 0.06, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.5, mirror: 0.9, spec_pow: 220.0, spec: 1.6, wrap: 0.0, foam: 0.0, trail: 0.05, emit: 3.2, glow: 0xffa040 },
    },
    FluidDef {
        name: "Radioactive goo",
        dens: 1300.0,
        visc: 0.25,
        yield_v: 0.0,
        drag: 0.05,
        damp: 1.2,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::RADIOACTIVE_WASTE,
        melt: NEVER,
        t0: f32::NAN,
        therm: Therm { cap: 3.5, cond: 0.6, latent: 0.0, emis: 0.9 },
        contact: 300.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 40.0,
        stiff: 0.0,
        douse: 0.3,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 1.0,
        burn: 0.0,
        look: FluidLook { col: 0x2fc81e, tex: None, size: 0.09, smooth: 0.06, absorb: [45.0, 6.0, 70.0], refract: 0.03, f0: 0.03, mirror: 0.6, spec_pow: 160.0, spec: 1.2, wrap: 0.1, foam: 0.0, trail: 0.04, emit: 1.4, glow: 0x5cff3a },
    },
    FluidDef {
        name: "Sand",
        dens: 1600.0,
        visc: 0.1,
        yield_v: 0.0,
        drag: 0.5,
        damp: 8.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::SAND,
        melt: NEVER,
        t0: f32::NAN,
        therm: Therm { cap: 1.3, cond: 0.3, latent: 0.0, emis: 0.9 },
        contact: 200.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.8,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0xd6bd86, tex: None, size: 0.06, smooth: 0.01, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.02, mirror: 0.0, spec_pow: 10.0, spec: 0.0, wrap: 0.3, foam: 0.0, trail: 0.0, emit: 0.0, glow: 0 },
    },
    FluidDef {
        // glass past its melting point: thick, glowing orange, sets back into clear glass where it comes to rest
        name: "Molten glass",
        dens: 2400.0,
        visc: 0.55,
        yield_v: 0.0,
        drag: 0.6,
        damp: 3.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::GLASS,
        melt: 900.0,
        t0: 1300.0,
        therm: Therm { cap: 2.5, cond: 1.2, latent: 0.0, emis: 0.9 },
        contact: 1500.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 14.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x7a3a10, tex: None, size: 0.095, smooth: 0.07, absorb: [8.0, 20.0, 60.0], refract: 0.03, f0: 0.04, mirror: 0.8, spec_pow: 200.0, spec: 1.4, wrap: 0.2, foam: 0.0, trail: 0.05, emit: 2.4, glow: 0xffa848 },
    },
    FluidDef {
        // masonry, stone boards and tile past their melting point: a thick glowing melt that sets into slag
        name: "Molten slag",
        dens: 3000.0,
        visc: 0.6,
        yield_v: 0.015,
        drag: 0.5,
        damp: 5.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::SLAG,
        melt: 1150.0,
        t0: 1350.0,
        therm: Therm { cap: 2.6, cond: 1.0, latent: 800.0, emis: 0.85 },
        contact: 1500.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 16.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x2a1a12, tex: None, size: 0.1, smooth: 0.07, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.04, mirror: 0.3, spec_pow: 70.0, spec: 0.6, wrap: 0.2, foam: 0.0, trail: 0.04, emit: 2.0, glow: 0xff6a20 },
    },
    FluidDef {
        // liquid nitrogen: runs like water at −196 °C, boils off what it touches, freezes the water it soaks
        name: "Liquid nitrogen",
        dens: 808.0,
        visc: 0.03,
        yield_v: 0.0,
        drag: 0.05,
        damp: 0.5,
        evap: 0.0,
        lone_life: 0.0,
        freeze: 0,
        melt: -210.0,
        t0: -196.0,
        therm: Therm { cap: 1.65, cond: 0.14, latent: 0.0, emis: 0.0 },
        contact: 5000.0,
        boil: -196.0,
        vap: 161.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.6,
        gas: crate::gas::gas::N2,
        gas_l: 87.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0xdde9f2, tex: None, size: 0.08, smooth: 0.05, absorb: [1.0, 0.8, 0.6], refract: 0.03, f0: 0.02, mirror: 0.7, spec_pow: 240.0, spec: 1.2, wrap: 0.0, foam: 0.3, trail: 0.05, emit: 0.0, glow: 0 },
    },
    FluidDef {
        // snowflakes: drift down slowly and settle as loose snow (grains)
        name: "Snow",
        dens: 300.0,
        visc: 0.1,
        yield_v: 0.0,
        drag: 0.6,
        damp: 9.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::SNOW,
        melt: 0.0,
        t0: -5.0,
        therm: Therm { cap: 0.6, cond: 0.15, latent: 100.0, emis: 0.97 },
        contact: 100.0,
        boil: NEVER,
        vap: 0.0,
        thaw: fluid::WATER,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.5,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0xf4f7fb, tex: None, size: 0.06, smooth: 0.01, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.02, mirror: 0.0, spec_pow: 10.0, spec: 0.1, wrap: 0.4, foam: 0.0, trail: 0.0, emit: 0.0, glow: 0 },
    },
    // strong acid (hydrochloric-like): runs like water, eats iron (giving hydrogen) and lime (fizzing carbon dioxide)
    // through `react::REACTIONS`, and is spent into water as it works
    FluidDef {
        name: "Acid",
        dens: 1840.0,
        visc: 0.04,
        yield_v: 0.0,
        drag: 0.005,
        damp: 0.0,
        evap: 8.0,
        lone_life: 3.0,
        freeze: 0,
        melt: -30.0,
        t0: 15.0,
        therm: Therm { cap: 4.18, cond: 0.6, latent: 334.0, emis: 0.95 },
        contact: 500.0,
        boil: 110.0,
        vap: 2260.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.3,
        gas: crate::gas::gas::STEAM,
        gas_l: 208.0,
        water: 0.0,
        spent: fluid::WATER,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0x5a7a10, tex: None, size: 0.085, smooth: 0.04, absorb: [6.0, 1.4, 9.0], refract: 0.035, f0: 0.02, mirror: 1.0, spec_pow: 220.0, spec: 1.6, wrap: 0.0, foam: 0.6, trail: 0.0, emit: 0.0, glow: 0 },
    },
    FluidDef {
        name: "Molten copper",
        dens: 8000.0,
        visc: 0.12,
        yield_v: 0.0,
        drag: 0.12,
        damp: 2.5,
        evap: 0.0,
        lone_life: 0.0,
        freeze: crate::material::id::COPPER,
        melt: 1085.0,
        t0: 1200.0,
        therm: Therm { cap: 3.9, cond: 160.0, latent: 1830.0, emis: 0.3 },
        contact: 3000.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 30.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 0.0,
        look: FluidLook { col: 0xb8733a, tex: None, size: 0.09, smooth: 0.06, absorb: [400.0, 400.0, 400.0], refract: 0.0, f0: 0.5, mirror: 0.9, spec_pow: 220.0, spec: 1.6, wrap: 0.0, foam: 0.0, trail: 0.05, emit: 3.2, glow: 0xff9a3a },
    },
    FluidDef {
        name: "Napalm",
        dens: 900.0,
        visc: 0.3,
        yield_v: 0.0,
        drag: 0.4,
        damp: 6.0,
        evap: 0.0,
        lone_life: 0.0,
        freeze: 0,
        melt: NEVER,
        t0: 900.0,
        therm: Therm { cap: 2.0, cond: 0.2, latent: 0.0, emis: 0.9 },
        contact: 1500.0,
        boil: NEVER,
        vap: 0.0,
        thaw: NO_FLUID,
        dry: 0.0,
        stiff: 0.0,
        douse: 0.0,
        gas: crate::gas::NO_GAS,
        gas_l: 0.0,
        water: 0.0,
        spent: NO_FLUID,
        activity: 0.0,
        burn: 7.0,
        look: FluidLook { col: 0x3a1404, tex: None, size: 0.09, smooth: 0.05, absorb: [300.0, 300.0, 300.0], refract: 0.0, f0: 0.04, mirror: 0.1, spec_pow: 40.0, spec: 0.3, wrap: 0.3, foam: 0.0, trail: 0.05, emit: 3.5, glow: 0xff8a20 },
    },
]);
#[inline]
pub fn fluid_def(k: u8) -> &'static FluidDef {
    &FLUIDS[k as usize]
}

/// A tap: emits fluid `kind` from `p` along `dir` at `speed`, `rate` particles a second (which sets the stream's
/// width: particles leave in layers at rest spacing). The nozzle can sit `radius` off the axis and turn at `spin`
/// rad/s (a soft-serve machine); its mouth is split into `ring` sectors recorded in each particle's material
/// coordinate, so a volumetric texture stripes the flow. Runs only while the player is within `range` metres.
#[derive(Clone, Copy, Debug)]
pub struct Tap {
    pub p: V3,
    pub dir: V3,
    pub speed: f32,
    /// Particles per second.
    pub rate: f32,
    pub kind: u8,
    pub ring: u8,
    pub radius: f32,
    pub spin: f32,
    pub range: f32,
    pub on: bool,
    pub acc: f32,
    pub t: f32,
}

/// A drain: fluid that stays inside the box for `delay` seconds is removed, so a basin fills, holds a while and
/// keeps the particle count flat.
#[derive(Clone, Copy, Debug)]
pub struct Drain {
    pub lo: V3,
    pub hi: V3,
    pub delay: f32,
}

/// Fluids as position-based fluid particles (Macklin & Müller 2013): an incompressibility constraint per particle solved
/// with a few Jacobi iterations, artificial pressure for clean splashes, light XSPH viscosity, swept voxel collision so
/// a jet never tunnels through a 5 cm wall. Lone droplets (spray, splatter) evaporate after a while.
/// A fluid particle taken out of the window (parked in a big world's store until the window comes back).
#[derive(Clone, Copy, Debug)]
pub struct Drop {
    pub p: V3,
    pub kind: u8,
    pub tex: V3,
    pub temp: f32,
    pub mass: f32,
    pub conc: f32,
    pub set: bool,
    pub age: f32,
}

pub struct Water {
    pub n: usize,
    pub p: Vec<V3>,
    pp: Vec<V3>,
    pub v: Vec<V3>,
    lone: Vec<f32>,
    /// Water left in a particle (1 = full). Spilled water lying as a thin film on a surface evaporates.
    pub mass: Vec<f32>,
    /// Strength of a reactive fluid (1 = fresh; see `FluidDef::spent`).
    pub conc: Vec<f32>,
    /// Fluid kind (index into `FLUIDS`), material coordinate (for volumetric textures), grounded this step (resting
    /// on a surface or on grounded fluid: damping and yield act only there), seconds spent inside a drain.
    pub kind: Vec<u8>,
    pub tex: Vec<V3>,
    /// Heat content (°C of its own heat capacity, melting folded in: see `thermal`).
    pub temp: Vec<f32>,
    /// Seconds since it was poured (for fluids that `dry`).
    pub age: Vec<f32>,
    /// The world temperature, which fluids poured without a temperature of their own take.
    pub ambient: f32,
    pub set: Vec<bool>,
    /// Where something boiled off this step (steam puffs for the game to spawn).
    pub quench: Vec<V3>,
    sink_t: Vec<f32>,
    pub drains: Vec<Drain>,
    /// Per particle: the solver's lambda and its density error (how squeezed it is: sleepers must not be).
    lam: Vec<[f32; 2]>,
    dp: Vec<V3>,
    pub(crate) nb: Vec<Nb>,
    gh: Vec<Gh>,
    cnt: Vec<u32>,
    sort: Vec<u32>,
    key: Vec<u32>,
    rho0: f32,
    scorr_w: f32,
    pub(crate) scan2: usize,
    /// Substeps each particle has lain still and grounded; at `SLEEP_STEPS` it sleeps (see `asleep`).
    still: Vec<u16>,
    /// Where a particle was when it began lying still: it sleeps only if it stays within `SLEEP_DRIFT` of it (water
    /// jitters in place; honey creeping 5 cm/s is slow but moving and must keep spreading).
    anchor: Vec<V3>,
    /// Substeps run (staggers the sleepers' support checks).
    tick: u32,
}

/// Substeps a grounded particle must lie still (under `SLEEP_V` m/s) before it sleeps: it is no longer solved, only
/// counted as a neighbour, until pushed, passed by a moving particle or a moving piece, or its support goes.
pub const SLEEP_STEPS: u16 = 60;
const SLEEP_V: f32 = 0.15;
/// A particle moving faster than this wakes the sleepers round it.
const WAKE_V: f32 = 0.6;
/// A sleeper re-checks what holds it up every this many substeps.
const SLEEP_CHECK: u32 = 16;
const SLEEP_DRIFT: f32 = 0.02;
/// Density error above which a particle is still being squeezed and must not sleep.
const SLEEP_SQUEEZE: f32 = 0.05;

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

impl Smoke {
    /// The window moved (big worlds): move every puff and plume by `d`.
    pub fn shift(&mut self, d: V3) {
        self.p.iter_mut().for_each(|p| *p += d);
        self.plumes.iter_mut().for_each(|pl| pl.p += d);
    }
}

impl Blood {
    /// The window moved (big worlds): move drops and decals by `d`.
    pub fn shift(&mut self, d: V3) {
        self.p.iter_mut().for_each(|p| *p += d);
        self.decals.iter_mut().for_each(|dc| dc.p += d);
    }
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
            kind: vec![0; WMAX],
            tex: vec![V3::ZERO; WMAX],
            temp: vec![20.0; WMAX],
            age: vec![0.0; WMAX],
            conc: vec![1.0; WMAX],
            ambient: 20.0,
            set: vec![false; WMAX],
            quench: Vec::new(),
            sink_t: vec![0.0; WMAX],
            drains: Vec::new(),
            lam: vec![[0.0; 2]; WMAX],
            dp: vec![V3::ZERO; WMAX],
            nb: vec![Nb { n: 0, j: [0; MAXN] }; WMAX],
            gh: vec![Gh { n: 0, p: [V3::ZERO; MAXG] }; WMAX],
            cnt: vec![0; TBL + 1],
            sort: vec![0; WMAX],
            key: vec![0; WMAX],
            rho0,
            scorr_w: poly6((0.2 * H) * (0.2 * H)),
            scan2: 0,
            still: vec![0; WMAX],
            anchor: vec![V3::ZERO; WMAX],
            tick: 0,
        }
    }
    /// Whether particle `i` sleeps (lies still: not solved until something disturbs it).
    #[inline]
    pub fn asleep(&self, i: usize) -> bool {
        self.still[i] >= SLEEP_STEPS
    }
    /// Wake particle `i` (it is solved again).
    #[inline]
    pub fn wake(&mut self, i: usize) {
        self.still[i] = 0;
    }
    /// Particles asleep (tests, F3).
    pub fn sleeping(&self) -> usize {
        self.still[..self.n].iter().filter(|&&s| s >= SLEEP_STEPS).count()
    }
    /// Whether a pour (particle gun, taps) should stop: the last `GRAIN_RESERVE` slots are kept for grains knocked
    /// loose, so a pool full of poured fluid never makes a sand pile blast-proof.
    pub fn full(&self) -> bool {
        self.n + GRAIN_RESERVE >= WMAX
    }
    pub fn add(&mut self, p: V3, v: V3) {
        self.add_kind(p, v, fluid::WATER, V3::ZERO);
    }
    /// Add a particle of fluid `kind` with material coordinate `tex`.
    pub fn add_kind(&mut self, p: V3, v: V3, kind: u8, tex: V3) {
        if self.n >= WMAX {
            return;
        }
        let n = self.n;
        self.p[n] = p;
        self.v[n] = v;
        self.lone[n] = 0.0;
        self.mass[n] = 1.0;
        self.kind[n] = kind;
        self.tex[n] = tex;
        let fd = &FLUIDS[kind as usize];
        let t = if fd.t0.is_nan() { self.ambient } else { fd.t0 };
        self.temp[n] = liquid_e(t, fd.melt, fd.therm.lk());
        self.age[n] = 0.0;
        self.conc[n] = 1.0;
        self.set[n] = false;
        self.sink_t[n] = 0.0;
        self.still[n] = 0;
        self.n += 1;
    }
    /// `del` that also moves the last particle's previous position (outside the solver's step).
    pub(crate) fn del_keep_prev(&mut self, i: usize) {
        self.del(i);
        self.pp[i] = self.pp[self.n];
    }
    pub(crate) fn del(&mut self, i: usize) {
        self.n -= 1;
        let n = self.n;
        self.p[i] = self.p[n];
        self.v[i] = self.v[n];
        self.lone[i] = self.lone[n];
        self.mass[i] = self.mass[n];
        self.kind[i] = self.kind[n];
        self.tex[i] = self.tex[n];
        self.temp[i] = self.temp[n];
        self.age[i] = self.age[n];
        self.conc[i] = self.conc[n];
        self.set[i] = self.set[n];
        self.sink_t[i] = self.sink_t[n];
        self.still[i] = self.still[n];
        self.anchor[i] = self.anchor[n];
    }
    /// The window moved (big worlds): move every particle by `d`; particles for which `keep` fails are taken out
    /// and returned (to be parked), with their state.
    pub fn shift(&mut self, d: V3, keep: impl Fn(V3) -> bool) -> Vec<Drop> {
        for i in 0..self.n {
            self.p[i] += d;
            self.pp[i] += d;
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.n {
            if keep(self.p[i]) {
                i += 1;
                continue;
            }
            out.push(Drop { p: self.p[i], kind: self.kind[i], tex: self.tex[i], temp: self.temp[i], mass: self.mass[i], conc: self.conc[i], set: self.set[i], age: self.age[i] });
            self.del(i);
            self.pp[i] = self.pp[self.n];
        }
        for dr in &mut self.drains {
            dr.lo += d;
            dr.hi += d;
        }
        out
    }
    /// Put a parked particle back (position in this window).
    pub fn put(&mut self, dr: &Drop) {
        if self.n >= WMAX {
            return;
        }
        let n = self.n;
        self.add_kind(dr.p, V3::ZERO, dr.kind, dr.tex);
        self.pp[n] = dr.p;
        self.temp[n] = dr.temp;
        self.mass[n] = dr.mass;
        self.conc[n] = dr.conc;
        self.set[n] = dr.set;
        self.age[n] = dr.age;
    }
    /// Particles of each kind.
    pub fn count(&self, kind: u8) -> usize {
        self.kind[..self.n].iter().filter(|&&k| k == kind).count()
    }
    /// Run taps (near the player) and drains for one frame.
    pub fn taps_and_drains(&mut self, taps: &mut [Tap], player: V3, dt: f32) {
        for t in taps.iter_mut() {
            t.t += dt;
            if !t.on || t.p.dist(player) > t.range {
                t.acc = 0.0;
                continue;
            }
            // The tap emits whole layers one rest spacing apart, each a sunflower disc of `m` particles at rest
            // spacing, so the stream starts at rest density (no overlap to explode apart) and `rate` sets its width.
            let sp = VS * 0.95;
            let layers_per_s = (t.speed / sp).max(1.0);
            let m = (t.rate / layers_per_s).round().max(1.0) as usize;
            let disc = sp * 0.56 * (m as f32).sqrt();
            t.acc += dt * layers_per_s;
            let a = if t.dir.y.abs() > 0.9 { v3(1.0, 0.0, 0.0) } else { V3::Y };
            let u = t.dir.cross(a).norm();
            let w = t.dir.cross(u);
            while t.acc >= 1.0 {
                t.acc -= 1.0;
                // the whole nozzle turns at `spin`; a ring offsets it from the axis (soft-serve swirl)
                let turn = t.spin * t.t;
                let ring_off = (u * turn.cos() + w * turn.sin()) * t.radius;
                for k in 0..m {
                    if self.full() {
                        break;
                    }
                    let r = if m == 1 { 0.0 } else { disc * ((k as f32 + 0.5) / m as f32).sqrt() };
                    let th = k as f32 * 2.399_963;
                    let ang = th + turn;
                    let off = ring_off + (u * ang.cos() + w * ang.sin()) * r;
                    // material coordinate: where in the nozzle (sector of `ring`) and when it came out, so a
                    // volumetric texture stripes the flow and the stripes twist as the nozzle turns
                    let sector = ((th / std::f32::consts::TAU).fract() * t.ring.max(1) as f32).floor();
                    let sa = (sector + 0.5) / t.ring.max(1) as f32 * std::f32::consts::TAU;
                    let tex = v3(sa.cos(), sa.sin(), t.t * 0.35);
                    self.add_kind(t.p + off, t.dir * t.speed, t.kind, tex);
                }
            }
        }
        if self.drains.is_empty() {
            return;
        }
        let mut i = self.n;
        while i > 0 {
            i -= 1;
            let p = self.p[i];
            if let Some(d) = self.drains.iter().find(|d| p.x >= d.lo.x && p.y >= d.lo.y && p.z >= d.lo.z && p.x <= d.hi.x && p.y <= d.hi.y && p.z <= d.hi.z) {
                self.sink_t[i] += dt;
                if self.sink_t[i] > d.delay {
                    self.del(i);
                }
            }
        }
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
        let (p, cnt, sort, still, tick) = (&self.p[..n], &self.cnt, &self.sort, &self.still[..n], self.tick);
        par_for(&mut self.nb[..n], |i, nb| {
            let pi = p[i];
            let (cx, cy, cz) = cell_of(pi);
            nb.n = 0;
            // a sleeper needs its neighbours only when it checks its support
            if still[i] >= SLEEP_STEPS && (i as u32).wrapping_add(tick) % SLEEP_CHECK != 0 {
                return;
            }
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
        let (p, v, nbs, still) = (&self.p[..n], &self.v[..n], &self.nb[..n], &self.still[..n]);
        par_for(&mut self.gh[..n], |i, g| {
            let pi = p[i];
            let (cx, cy, cz) = pi.cell();
            g.n = 0;
            // sleepers are not solved: no wall ghosts (125 cell reads each)
            if still[i] >= SLEEP_STEPS {
                return;
            }
            // a lone fast drop (splash, spray) needs no wall ghosts: the sweep stops it at what it hits, and the 125
            // cells around it in open air are mostly in generated pages that cost a page build each to read
            if nbs[i].n < 3 && v[i].len_sq() > 6.0 {
                return;
            }
            let r2 = (H + 0.01) * (H + 0.01);
            let mut pc = crate::world::FsolidCache::default();
            for y in cy - 2..=cy + 2 {
                for z in cz - 2..=cz + 2 {
                    for x in cx - 2..=cx + 2 {
                        if (g.n as usize) < MAXG && w.fsolid_in(&mut pc, x, y, z) {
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
        let sol = |x: i32, y: i32, z: i32| w.fsolid(x, y, z);
        for _ in 0..3 {
            let p = self.p[i];
            let (cx, cy, cz) = p.cell();
            if w.fsolid(cx, cy, cz) {
                let (dep, nrm) = exit_normal(&sol, cx, cy, cz, p.x / VS - cx as f32, p.y / VS - cy as f32, p.z / VS - cz as f32);
                self.p[i] += nrm * (dep + 0.001);
                continue;
            }
            let fy = ((p.y - WR) / VS).floor() as i32;
            if fy != cy && w.fsolid(cx, fy, cz) {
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
            w.fsolid(x, y, z)
        };
        self.tick = self.tick.wrapping_add(1);
        for i in 0..n {
            // a sleeper pushed from outside (a blast, a splash) wakes
            if self.still[i] >= SLEEP_STEPS && self.v[i].len_sq() > SLEEP_V * SLEEP_V * 4.0 {
                self.still[i] = 0;
            }
            if self.still[i] >= SLEEP_STEPS {
                self.v[i] = V3::ZERO;
                self.pp[i] = self.p[i];
                continue;
            }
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
                let (p, nb, gh, still) = (&self.p[..n], &self.nb[..n], &self.gh[..n], &self.still[..n]);
                par_for(&mut self.lam[..n], |i, lam| {
                    if still[i] >= SLEEP_STEPS {
                        *lam = [0.0; 2];
                        return;
                    }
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
                    *lam = [-c / (gi.len_sq() + sum2 + EPS), c];
                });
            }
            {
                let (p, nb, gh, lam, still) = (&self.p[..n], &self.nb[..n], &self.gh[..n], &self.lam[..n], &self.still[..n]);
                par_for(&mut self.dp[..n], |i, dp| {
                    if still[i] >= SLEEP_STEPS {
                        *dp = V3::ZERO;
                        return;
                    }
                    let pi = p[i];
                    let mut acc = V3::ZERO;
                    let nbi = &nb[i];
                    for &j in &nbi.j[..nbi.n as usize] {
                        let d = pi - p[j as usize];
                        let r2 = d.len_sq();
                        let wr = poly6(r2) * inv_w;
                        let sc = -SCORR_K * wr * wr * wr * wr;
                        acc += spiky_grad(d, r2.sqrt()) * (lam[i][0] + lam[j as usize][0] + sc);
                    }
                    let ghi = &gh[i];
                    for &b in &ghi.p[..ghi.n as usize] {
                        let d = pi - b;
                        acc += spiky_grad(d, d.len()) * lam[i][0];
                    }
                    *dp = acc * (1.0 / rho0);
                });
            }
            for i in 0..n {
                if self.still[i] >= SLEEP_STEPS {
                    continue;
                }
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
            let (p, nb, vel, kind, still) = (&self.p[..n], &self.nb[..n], &self.dp[..n], &self.kind[..n], &self.still[..n]);
            par_for(&mut self.v[..n], |i, v| {
                if still[i] >= SLEEP_STEPS {
                    *v = V3::ZERO;
                    return;
                }
                let pi = p[i];
                let vi = vel[i];
                let mut acc = V3::ZERO;
                let nbi = &nb[i];
                for &j in &nbi.j[..nbi.n as usize] {
                    let wgt = poly6((pi - p[j as usize]).len_sq()) / rho0;
                    acc += (vel[j as usize] - vi) * wgt;
                }
                *v = vi + acc * FLUIDS[kind[i] as usize].visc;
            });
        }
        // surface drag where touching something (per fluid: tiny for water, strong for paste)
        let was_set = self.set.clone();
        for i in 0..n {
            let p = self.p[i];
            if self.still[i] >= SLEEP_STEPS {
                // a sleeper checks now and then that something still holds it up (a floor, or fluid below it)
                if (i as u32).wrapping_add(self.tick) % SLEEP_CHECK == 0 {
                    let (cx, _, cz) = p.cell();
                    let fy = ((p.y - WR - REST_GAP) / VS).floor() as i32;
                    let nbi = &self.nb[i];
                    let held = w.fsolid(cx, fy, cz) || nbi.j[..nbi.n as usize].iter().any(|&j| self.p[j as usize].y < p.y - 0.02);
                    if !held {
                        self.still[i] = 0;
                    }
                }
                continue;
            }
            let fd = &FLUIDS[self.kind[i] as usize];
            let (cx, cy, cz) = p.cell();
            // (drops squeezed into a pocket ride a few mm high on each other: still resting on its floor)
            let fy = ((p.y - WR - REST_GAP) / VS).floor() as i32;
            let on_surface = w.fsolid(cx, fy, cz);
            let touching = on_surface || w.fsolid(cx + 1, cy, cz) || w.fsolid(cx - 1, cy, cz) || w.fsolid(cx, cy, cz + 1) || w.fsolid(cx, cy, cz - 1);
            // grounded: resting on a surface, or on fluid that is itself grounded (falling streams are not)
            let nbi = &self.nb[i];
            let grounded = self.v[i].y > -1.0 && (on_surface || nbi.j[..nbi.n as usize].iter().any(|&j| was_set[j as usize] && self.p[j as usize].y < p.y - 0.02));
            self.set[i] = grounded;
            // it thickens as it nears its setting point (heat is traded in `settle_fluids`)
            let mut damp = fd.damp;
            if fd.stiff > 0.0 {
                damp += fd.stiff * (1.0 - self.fluidity(i));
            }
            if damp > 0.0 && grounded {
                self.v[i] *= (-damp * dt).exp();
            }
            if on_surface {
                self.v[i].x *= 1.0 - fd.drag;
                self.v[i].z *= 1.0 - fd.drag;
            } else if touching {
                self.v[i] *= 1.0 - fd.drag * 0.5;
            }
            // yield: a grounded particle moving slower than the fluid's yield speed stops dead and holds its place
            // (the substep is undone)
            if fd.yield_v > 0.0 && grounded && self.v[i].len() < fd.yield_v {
                self.v[i] = V3::ZERO;
                self.p[i] = self.pp[i];
            }
            self.lone[i] = if self.nb[i].n < 3 { self.lone[i] + dt } else { 0.0 };
            // lying still on something: count towards sleep; moving fast: wake the sleepers round it
            let sp = self.v[i].len_sq();
            if grounded && sp < SLEEP_V * SLEEP_V && self.lam[i][1] < SLEEP_SQUEEZE && (self.still[i] == 0 || self.p[i].dist_sq(self.anchor[i]) < SLEEP_DRIFT * SLEEP_DRIFT) {
                if self.still[i] == 0 {
                    self.anchor[i] = self.p[i];
                }
                self.still[i] = self.still[i].saturating_add(1);
            } else {
                self.still[i] = 0;
                if sp > WAKE_V * WAKE_V {
                    let nbi = &self.nb[i];
                    for &j in &nbi.j[..nbi.n as usize] {
                        self.still[j as usize] = 0;
                    }
                }
            }
            // a film one particle deep lying on a surface (spilled water, never a filled container: those have water
            // below or above every particle) dries out
            if fd.evap > 0.0 && on_surface && self.v[i].len_sq() < 0.25 {
                let nbi = &self.nb[i];
                let deep = nbi.j[..nbi.n as usize].iter().any(|&j| (self.p[j as usize].y - p.y).abs() > 0.03);
                if !deep {
                    self.mass[i] -= dt / fd.evap;
                }
            }
        }
        let mut i = self.n;
        while i > 0 {
            i -= 1;
            let ll = FLUIDS[self.kind[i] as usize].lone_life;
            if self.p[i].y < UNDER || !self.p[i].y.is_finite() || (ll > 0.0 && self.lone[i] > ll) || self.mass[i] <= 0.0 {
                self.del(i);
            }
        }
    }

    /// Temperature (°C) of particle `i`.
    pub fn temp_of(&self, i: usize) -> f32 {
        let fd = &FLUIDS[self.kind[i] as usize];
        // a boiling fluid stays at its boiling point while its heat of boiling goes in
        temp(self.temp[i], fd.melt, fd.therm.lk()).min(fd.boil)
    }

    /// How liquid particle `i` is (0 at its setting point .. 1 well above it): part-set melt in its latent range,
    /// then runnier the hotter it is; glass, with no latent heat, by how far above its setting point it is.
    pub fn fluidity(&self, i: usize) -> f32 {
        let fd = &FLUIDS[self.kind[i] as usize];
        if !fd.melt.is_finite() {
            return 1.0;
        }
        let lk = fd.therm.lk();
        let e = self.temp[i];
        if lk > 0.0 && e < fd.melt + lk {
            return 0.5 * ((e - fd.melt) / lk).clamp(0.0, 1.0);
        }
        let over = temp(e, fd.melt, lk) - fd.melt;
        let span = if fd.t0.is_finite() && fd.t0 > fd.melt { fd.t0 - fd.melt } else { 150.0 };
        let k = (over / span).clamp(0.0, 1.0);
        if lk > 0.0 { 0.5 + 0.5 * k } else { k }
    }

    /// How strongly particle `i` glows (0..1): hot fluids by their temperature (as anything glows), fluids that glow
    /// of themselves (radioactive goo) fading as they dry.
    pub fn glow_of(&self, i: usize) -> f32 {
        let fd = &FLUIDS[self.kind[i] as usize];
        if fd.look.emit <= 0.0 {
            return 0.0;
        }
        if fd.t0.is_finite() && fd.t0 > 400.0 {
            crate::heat::glow_of_temp(self.temp_of(i))
        } else if fd.dry > 0.0 {
            1.0 - 0.5 * (self.age[i] / fd.dry).min(1.0)
        } else {
            1.0
        }
    }

    /// Live particles of every fluid as (position, diameter, data): data.r = speed / WVMAX scaled by the fluid's
    /// `foam`, data.g = lone droplet (also scaled by `foam`), data.b = fluid left (evaporating films shrink),
    /// data.a = fluid kind + 0.99 * texture mix (which look row shades it, and where it is between its two colours).
    pub fn sprites(&self, out: &mut Vec<(V3, f32, [f32; 4])>) {
        for i in 0..self.n {
            let lk = &FLUIDS[self.kind[i] as usize].look;
            let sp = (self.v[i].len() / WVMAX).min(1.0);
            let lone = if self.nb[i].n < 3 { 1.0 } else { 0.0 };
            let left = self.mass[i].min(1.0);
            // lone droplets (spray, splashes) draw smaller so they read as droplets, not marbles
            let d = lk.size * (1.0 - 0.45 * lone) * (0.35 + 0.65 * left);
            // glowing fluids carry their glow (temperature) where textured ones carry their colour mix
            let mix = if lk.emit > 0.0 { self.glow_of(i) } else { lk.tex.map_or(0.0, |t| t.mix(self.tex[i])) };
            let data = [sp * lk.foam, lone * lk.foam, left, self.kind[i] as f32 + 0.99 * mix];
            out.push((self.p[i], d, data));
            // smear along the motion: splats every half diameter back over `trail` seconds (at most 4)
            let back = self.v[i] * lk.trail;
            let n = ((back.len() / (d * 0.5)) as usize).min(4);
            for k in 1..=n {
                out.push((self.p[i] - back * (k as f32 / n as f32), d, data));
            }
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

    /// Mark the cells loose bodies fill near the fluid, so particles collide with crates, balls and debris (cells
    /// sampled at their corners, so a turned thin wall stays watertight).
    fn mask_bodies_for_fluids(&mut self) {
        self.world.fmask_clear();
        let n = self.water.n;
        if n == 0 || self.bodies.is_empty() {
            return;
        }
        let (mut lo, mut hi) = (v3(f32::MAX, f32::MAX, f32::MAX), v3(f32::MIN, f32::MIN, f32::MIN));
        for p in &self.water.p[..n] {
            lo = v3(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = v3(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        let m = 0.2;
        // particles bucketed by 2 m (each bucket keeps the box of its particles): a body masks only the part of its
        // grid near particles that touch it, not the box of all the fluid (rubble round a crater with water spread
        // across it masked every cell of 170 pieces each substep: 9-10 ms a tick)
        let mut buckets: Vec<(V3, V3)> = Vec::new();
        {
            let mut at: crate::thermal::FixMap<(i32, i32, i32), usize> = crate::thermal::FixMap::default();
            for p in &self.water.p[..n] {
                let key = ((p.x * 0.5).floor() as i32, (p.y * 0.5).floor() as i32, (p.z * 0.5).floor() as i32);
                let i = *at.entry(key).or_insert_with(|| {
                    buckets.push((*p, *p));
                    buckets.len() - 1
                });
                let bx = &mut buckets[i];
                bx.0 = v3(bx.0.x.min(p.x), bx.0.y.min(p.y), bx.0.z.min(p.z));
                bx.1 = v3(bx.1.x.max(p.x), bx.1.y.max(p.y), bx.1.z.max(p.z));
            }
        }
        for b in &self.bodies {
            let r = b.rad + m;
            if b.pos.x + r < lo.x || b.pos.x - r > hi.x || b.pos.y + r < lo.y || b.pos.y - r > hi.y || b.pos.z + r < lo.z || b.pos.z - r > hi.z {
                continue;
            }
            // the box of the particles near this body
            let (mut lo, mut hi) = (v3(f32::MAX, f32::MAX, f32::MAX), v3(f32::MIN, f32::MIN, f32::MIN));
            for (bl, bh) in &buckets {
                let c = v3(b.pos.x.clamp(bl.x, bh.x), b.pos.y.clamp(bl.y, bh.y), b.pos.z.clamp(bl.z, bh.z));
                if c.dist_sq(b.pos) <= r * r {
                    lo = v3(lo.x.min(bl.x), lo.y.min(bl.y), lo.z.min(bl.z));
                    hi = v3(hi.x.max(bh.x), hi.y.max(bh.y), hi.z.max(bh.z));
                }
            }
            if lo.x > hi.x {
                continue;
            }
            // a moving piece carries the fluid touching it (no slip at a moving wall): a lifted crucible takes its
            // melt with it instead of rising through it
            if !b.sleep && b.v.len_sq() > CARRY_V * CARRY_V {
                let w = &mut self.water;
                for i in 0..n {
                    let p = w.p[i];
                    if p.dist_sq(b.pos) > (b.rad + VS) * (b.rad + VS) {
                        continue;
                    }
                    // a moving piece wakes the still fluid it reaches
                    w.still[i] = 0;
                    let l = b.to_grid(p);
                    let (cx, cy, cz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
                    // within two cells of its walls: the whole charge of a small vessel
                    let touch = b.get(cx, cy, cz) != 0 || [(0, -1, 0), (0, 1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(a, bb, c)| b.get(cx + a, cy + bb, cz + c) != 0 || b.get(cx + 2 * a, cy + 2 * bb, cz + 2 * c) != 0);
                    if touch {
                        let vb = b.v + b.wv.cross(p - b.pos);
                        w.v[i] = vb + (w.v[i] - vb) * CARRY_SLIP;
                    }
                }
            }
            // only the part of the body's grid box the fluid's box overlaps: a 50 m tower piece standing in 23 drops of
            // melt walked its whole box (millions of cells, 225 ms a frame)
            let (mut gl, mut gh) = (v3(f32::MAX, f32::MAX, f32::MAX), v3(f32::MIN, f32::MIN, f32::MIN));
            for cx in [lo.x - m, hi.x + m] {
                for cy in [lo.y - m, hi.y + m] {
                    for cz in [lo.z - m, hi.z + m] {
                        let q = b.to_grid(v3(cx, cy, cz));
                        gl = v3(gl.x.min(q.x), gl.y.min(q.y), gl.z.min(q.z));
                        gh = v3(gh.x.max(q.x), gh.y.max(q.y), gh.z.max(q.z));
                    }
                }
            }
            let rng = |a: f32, b2: f32, n: i32| (((a / VS).floor() as i32).clamp(0, n), ((b2 / VS).ceil() as i32 + 1).clamp(0, n));
            let ((x0, x1), (y0, y1), (z0, z1)) = (rng(gl.x, gh.x, b.w), rng(gl.y, gh.y, b.h), rng(gl.z, gh.z, b.d));
            for (x, y, z) in (y0..y1).flat_map(|y| (z0..z1).flat_map(move |z| (x0..x1).map(move |x| (x, y, z)))) {
                if b.get(x, y, z) == 0 {
                    continue;
                }
                for o in [0.15f32, 0.85] {
                    for oy in [0.15f32, 0.85] {
                        for oz in [0.15f32, 0.85] {
                            let p = b.to_world(v3((x as f32 + o) * VS, (y as f32 + oy) * VS, (z as f32 + oz) * VS));
                            let (cx, cy, cz) = p.cell();
                            self.world.fmask_set(cx, cy, cz);
                        }
                    }
                }
            }
        }
    }

    pub fn update_water(&mut self, dt: f32) {
        let pp = self.pl.p;
        self.water.taps_and_drains(&mut self.taps, pp, dt);
        if self.water.n == 0 {
            return;
        }
        self.mask_bodies_for_fluids();
        let sub = ((dt / (1.0 / SUBHZ) - 0.01).ceil() as i32).clamp(1, 6);
        for _ in 0..sub {
            self.water.step(dt / sub as f32, &self.world);
        }
    }
}

// ---------------- blood ----------------
// Blood leaves a wound as ballistic droplets that use the water's swept voxel collision (they can never tunnel
// through a wall). A droplet that touches the world is gone at once and leaves its volume as a splat decal; splats
// that land on top of each other merge into one growing pool. Cost stays flat however long a body bleeds: a few
// hundred live droplets at most, and decals are just quads.

/// Live droplets at most (oldest dropped first when full).
pub const BMAX: usize = 3000;
/// Decals at most (oldest replaced).
pub const DMAX: usize = 900;
/// Litres per droplet.
pub const DROP_L: f32 = 0.004;
/// Splat area per litre (m²): a 4 ml drop makes a ~2.5 cm splat, a litre a ~40 cm pool.
const AREA_PER_L: f32 = 0.5;
/// Biggest splat radius on a floor / on a wall or ceiling.
const POOL_MAX: f32 = 0.5;
const WALL_MAX: f32 = 0.16;

/// A blood splat on a world surface.
#[derive(Clone, Copy, Debug)]
pub struct Decal {
    /// Centre, just off the surface.
    pub p: V3,
    /// Surface normal (axis aligned).
    pub n: V3,
    /// Radius (m) across the stretch axis.
    pub r: f32,
    /// Elongation along `dir` (1 = round): drops that land skidding make streaks.
    pub stretch: f32,
    /// In-plane stretch direction.
    pub dir: V3,
    /// Litres in it.
    pub vol: f32,
    /// Seconds since it was last wetted (fresh blood is bright, old blood dark).
    pub age: f32,
    pub seed: f32,
}

pub struct Blood {
    pub p: Vec<V3>,
    pub v: Vec<V3>,
    pub vol: Vec<f32>,
    pub life: Vec<f32>,
    pub decals: Vec<Decal>,
    /// Round-robin cursor for checking that a decal's surface still exists.
    check: usize,
    seed: u32,
    /// Droplets that landed this frame (for the perf overlay).
    pub landed: u32,
}

impl Default for Blood {
    fn default() -> Self {
        Self::new()
    }
}

impl Blood {
    pub fn new() -> Self {
        Blood { p: Vec::new(), v: Vec::new(), vol: Vec::new(), life: Vec::new(), decals: Vec::new(), check: 0, seed: 0x2545f491, landed: 0 }
    }
    pub fn live(&self) -> usize {
        self.p.len()
    }
    pub fn clear(&mut self) {
        self.p.clear();
        self.v.clear();
        self.vol.clear();
        self.life.clear();
        self.decals.clear();
    }
    /// Add a droplet of `vol` litres.
    pub fn add(&mut self, p: V3, v: V3, vol: f32) {
        if self.p.len() >= BMAX {
            self.del(0);
        }
        self.p.push(p);
        self.v.push(v);
        self.vol.push(vol);
        self.life.push(6.0);
    }
    fn del(&mut self, i: usize) {
        self.p.swap_remove(i);
        self.v.swap_remove(i);
        self.vol.swap_remove(i);
        self.life.swap_remove(i);
    }
    fn rnd(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Move droplets; any that touch the world become (or feed) a decal. `body_at` says whether a point is inside a
    /// loose body (droplets that hit moving debris are simply gone).
    pub fn step(&mut self, dt: f32, w: &World, body_at: &dyn Fn(V3) -> bool) {
        self.landed = 0;
        let mut i = 0;
        while i < self.p.len() {
            self.life[i] -= dt;
            let v = &mut self.v[i];
            v.y -= 9.8 * dt;
            *v *= 1.0 - 0.25 * dt;
            let want = self.p[i] + *v * dt;
            let q = sweep(w, self.p[i], *v * dt);
            // blocked on the axis that lost the most of its move
            let mut ax = 3;
            let mut lost = 1e-5;
            for a in 0..3 {
                let l = (want.get(a) - q.get(a)).abs();
                if l > lost {
                    lost = l;
                    ax = a;
                }
            }
            if ax < 3 {
                let vel = self.v[i];
                let (vol, p) = (self.vol[i], q);
                self.del(i);
                self.land(w, p, vel, ax, vol);
                self.landed += 1;
                continue;
            }
            self.p[i] = q;
            if body_at(q) || q.y < UNDER || self.life[i] <= 0.0 || !q.y.is_finite() {
                self.del(i);
                continue;
            }
            i += 1;
        }
        // a few decals per frame: drop the ones whose surface was destroyed, age the rest
        let n = self.decals.len();
        for d in &mut self.decals {
            d.age += dt;
        }
        for _ in 0..n.min(48) {
            if self.decals.is_empty() {
                break;
            }
            self.check %= self.decals.len();
            let d = self.decals[self.check];
            let (x, y, z) = (d.p - d.n * (VS * 0.5)).cell();
            if !w.solid(x, y, z) {
                self.decals.swap_remove(self.check);
            } else {
                self.check += 1;
            }
        }
    }

    /// A droplet at `p` moving `vel` stopped on axis `ax`: put its blood on that face.
    fn land(&mut self, w: &World, p: V3, vel: V3, ax: usize, vol: f32) {
        let sg = vel.get(ax).signum();
        let (mut c, mut plane) = ([0i32; 3], None);
        let (x, y, z) = p.cell();
        c[0] = x;
        c[1] = y;
        c[2] = z;
        for _ in 0..3 {
            c[ax] += sg as i32;
            if w.solid(c[0], c[1], c[2]) {
                plane = Some(if sg > 0.0 { c[ax] as f32 * VS } else { (c[ax] + 1) as f32 * VS });
                break;
            }
        }
        let Some(plane) = plane else { return };
        let mut n = V3::ZERO;
        n.set(ax, -sg);
        let mut at = p;
        at.set(ax, plane - sg * 0.0015);
        // skid: the velocity along the surface stretches the splat
        let vt = vel - n * vel.dot(n);
        self.deposit(at, n, vol, vt);
    }

    /// Add `vol` litres of blood to the surface at `p` (normal `n`), merging into a splat it lands on.
    pub fn deposit(&mut self, p: V3, n: V3, vol: f32, vt: V3) {
        let cap = if n.y > 0.5 { POOL_MAX } else { WALL_MAX };
        let r_new = (vol * AREA_PER_L / std::f32::consts::PI).sqrt();
        let mut best = None;
        let mut bd = f32::MAX;
        for (k, d) in self.decals.iter().enumerate() {
            if d.n.dot(n) < 0.9 || (d.p - p).dot(n).abs() > 0.01 {
                continue;
            }
            let dist = d.p.dist(p);
            if dist < d.r * 0.85 + r_new && dist < bd {
                bd = dist;
                best = Some(k);
            }
        }
        if let Some(k) = best {
            let d = &mut self.decals[k];
            let total = d.vol + vol;
            // the pool creeps towards where new blood keeps landing
            if d.r < cap {
                d.p = d.p.lerp(p, (vol / total) * 0.5);
            }
            d.vol = total;
            d.r = (total * AREA_PER_L / std::f32::consts::PI).sqrt().min(cap);
            d.stretch = 1.0 + (d.stretch - 1.0) * 0.97;
            d.age *= 0.5;
            return;
        }
        let sp = vt.len();
        let dir = if sp > 0.05 { vt / sp } else if n.y.abs() > 0.5 { v3(1.0, 0.0, 0.0) } else { V3::Y };
        let seed = self.rnd() * 100.0;
        let dc = Decal { p, n, r: r_new.min(cap), stretch: 1.0 + (sp * 0.35).min(1.6), dir, vol, age: 0.0, seed };
        if self.decals.len() >= DMAX {
            // replace the oldest
            let (k, _) = self.decals.iter().enumerate().max_by(|a, b| a.1.age.total_cmp(&b.1.age)).unwrap();
            self.decals[k] = dc;
        } else {
            self.decals.push(dc);
        }
    }

    /// Droplets as (position, velocity) for drawing.
    pub fn drops(&self) -> impl Iterator<Item = (V3, V3, f32)> + '_ {
        (0..self.p.len()).map(|i| (self.p[i], self.v[i], self.vol[i]))
    }
}

// ---------- debug ----------

use crate::probe::{Arrow, CounterDef, FieldDef, Mark as PMark, Ramp, Shape, ShapeDef, SystemDebug, Target, VectorDef, View};

fn dbg_kind(g: &crate::game::Game, v: &View, out: &mut Vec<PMark>) {
    let w = &g.water;
    for i in 0..w.n {
        if out.len() < v.budget && v.sees(w.p[i]) {
            out.push(PMark { p: w.p[i], q: crate::math::Quat::IDENTITY, s: 0.04, v: w.kind[i] as f32 });
        }
    }
}
fn dbg_age(g: &crate::game::Game, v: &View, out: &mut Vec<PMark>) {
    let w = &g.water;
    for i in 0..w.n {
        if out.len() < v.budget && v.sees(w.p[i]) {
            out.push(PMark { p: w.p[i], q: crate::math::Quat::IDENTITY, s: 0.04, v: w.age[i] });
        }
    }
}
fn dbg_fluidity(g: &crate::game::Game, v: &View, out: &mut Vec<PMark>) {
    let w = &g.water;
    for i in 0..w.n {
        if out.len() < v.budget && v.sees(w.p[i]) {
            out.push(PMark { p: w.p[i], q: crate::math::Quat::IDENTITY, s: 0.04, v: w.fluidity(i) });
        }
    }
}
fn dbg_vel(g: &crate::game::Game, v: &View, out: &mut Vec<Arrow>) {
    let w = &g.water;
    for i in 0..w.n {
        let s = w.v[i].len();
        if s > 0.05 && out.len() < v.budget && v.sees(w.p[i]) {
            out.push(Arrow { p: w.p[i], d: w.v[i] * 0.05, v: s });
        }
    }
}
fn dbg_drains(g: &crate::game::Game, _: &View, out: &mut Vec<Shape>) {
    for t in &g.taps {
        out.push(Shape::Dot { c: t.p, r: 0.04, col: [0.3, 0.7, 1.0] });
        out.push(Shape::Line { a: t.p, b: t.p + t.dir * 0.3, col: [0.3, 0.7, 1.0] });
    }
    for d in &g.water.drains {
        let (l, h) = (d.lo, d.hi);
        let c = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| crate::math::v3(if i & 1 != 0 { h.x } else { l.x }, if i & 2 != 0 { h.y } else { l.y }, if i & 4 != 0 { h.z } else { l.z }));
        crate::probe::box_edges(c, [1.0, 0.5, 0.2], out);
    }
}
fn dbg_inspect(g: &crate::game::Game, t: Target, out: &mut Vec<(String, String)>) {
    if let Target::Particle(i) = t {
        let w = &g.water;
        let fd = &FLUIDS[w.kind[i] as usize];
        out.push(("fluid".into(), format!("{} (#{i})", fd.name)));
        out.push(("speed".into(), format!("{:.2} m/s · at rest: {}", w.v[i].len(), w.set[i])));
        out.push(("age".into(), format!("{:.1} s", w.age[i])));
        out.push(("fluidity".into(), format!("{:.2}", w.fluidity(i))));
        out.push(("row".into(), format!("visc {} · yield {} · drag {} · contact {} W/m²K", fd.visc, fd.yield_v, fd.drag, fd.contact)));
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Fluids",
    bit: crate::probe::sys::FLUIDS,
    fields: &[
        FieldDef { id: "fluid", name: "Fluid kind", unit: "row", lo: 0.0, hi: 1.0, ramp: Ramp::Kind, sample: dbg_kind },
        FieldDef { id: "fage", name: "Fluid age", unit: "s", lo: 0.0, hi: 30.0, ramp: Ramp::Seq, sample: dbg_age },
        FieldDef { id: "fluidity", name: "Fluidity", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_fluidity },
    ],
    vectors: &[VectorDef { id: "fvel", name: "Fluid velocity", unit: "m/s", lo: 0.0, hi: 4.0, sample: dbg_vel }],
    shapes: &[ShapeDef { id: "taps", name: "Taps and drains", collect: dbg_drains }],
    counters: &[
        CounterDef { name: "particles", unit: "", get: |g| g.water.n as f32 },
        CounterDef { name: "pour slots left", unit: "", get: |g| (WMAX - GRAIN_RESERVE).saturating_sub(g.water.n) as f32 },
        CounterDef { name: "pool capacity", unit: "", get: |_| WMAX as f32 },
    ],
    inspect: dbg_inspect,
};

/// Editable columns of `FLUIDS` (see `live`).
pub static KNOBS: [crate::live::Knob<FluidDef>; 19] = {
    use crate::live::Knob;
    [
        Knob { name: "dens", get: |f| f.dens, set: |f, v| f.dens = v },
        Knob { name: "visc", get: |f| f.visc, set: |f, v| f.visc = v },
        Knob { name: "yield", get: |f| f.yield_v, set: |f, v| f.yield_v = v },
        Knob { name: "drag", get: |f| f.drag, set: |f, v| f.drag = v },
        Knob { name: "damp", get: |f| f.damp, set: |f, v| f.damp = v },
        Knob { name: "evap", get: |f| f.evap, set: |f, v| f.evap = v },
        Knob { name: "melt", get: |f| f.melt, set: |f, v| f.melt = v },
        Knob { name: "t0", get: |f| f.t0, set: |f, v| f.t0 = v },
        Knob { name: "cap", get: |f| f.therm.cap, set: |f, v| f.therm.cap = v },
        Knob { name: "cond", get: |f| f.therm.cond, set: |f, v| f.therm.cond = v },
        Knob { name: "latent", get: |f| f.therm.latent, set: |f, v| f.therm.latent = v },
        Knob { name: "emis", get: |f| f.therm.emis, set: |f, v| f.therm.emis = v },
        Knob { name: "contact", get: |f| f.contact, set: |f, v| f.contact = v },
        Knob { name: "boil", get: |f| f.boil, set: |f, v| f.boil = v },
        Knob { name: "vap", get: |f| f.vap, set: |f, v| f.vap = v },
        Knob { name: "stiff", get: |f| f.stiff, set: |f, v| f.stiff = v },
        Knob { name: "douse", get: |f| f.douse, set: |f, v| f.douse = v },
        Knob { name: "dry", get: |f| f.dry, set: |f, v| f.dry = v },
        Knob { name: "burn", get: |f| f.burn, set: |f, v| f.burn = v },
    ]
};
