//! What breaking things throws about: shards (tumbling lumps, panes and splinters on ballistic paths, the big ones
//! trailing dust), soft dust that hangs where something broke, and streaking sparks. Drawn only: nothing here is
//! simulated matter, so it comes from the effects' own random stream and the governor may thin it. Every action asks
//! for it the same way (`Debris::burst`), and each material's row in `THROWS` says what comes of it: a new material or
//! a new weapon needs numbers here, not code.

use crate::material::{class, material};
use crate::math::{v3, Quat, Rng, V3};
use crate::terrain::Terrain;
use crate::world::World;

/// How one family of materials breaks up.
pub struct Throw {
    pub name: &'static str,
    /// Longest side of a shard as a share of the break's radius, and its limits (m).
    pub size: f32,
    pub min: f32,
    pub max: f32,
    /// Proportions of a shard (1, 1, 1 = a lump; panes are thin, splinters long).
    pub shape: [f32; 3],
    /// Speed against the break's own, air drag (1/s) and how much of its speed a bounce keeps.
    pub speed: f32,
    pub drag: f32,
    pub bounce: f32,
    /// Shards and dust against the break's own counts.
    pub shards: f32,
    pub dust: f32,
    /// Share of the dust's colour that is the material's own (the rest is pale dust).
    pub tint: f32,
}

pub static THROWS: [Throw; 6] = [
    Throw { name: "masonry", size: 0.22, min: 0.03, max: 9.0, shape: [1.0, 0.7, 0.8], speed: 1.0, drag: 0.05, bounce: 0.3, shards: 1.0, dust: 1.0, tint: 0.45 },
    Throw { name: "glass", size: 0.12, min: 0.02, max: 1.6, shape: [1.0, 0.8, 0.06], speed: 1.2, drag: 0.5, bounce: 0.2, shards: 1.4, dust: 0.15, tint: 0.2 },
    Throw { name: "metal", size: 0.25, min: 0.02, max: 7.0, shape: [1.0, 0.12, 0.2], speed: 0.9, drag: 0.08, bounce: 0.4, shards: 0.5, dust: 0.3, tint: 0.1 },
    Throw { name: "wood", size: 0.25, min: 0.03, max: 3.0, shape: [1.0, 0.1, 0.16], speed: 1.0, drag: 0.35, bounce: 0.35, shards: 1.0, dust: 0.45, tint: 0.6 },
    Throw { name: "earth", size: 0.14, min: 0.03, max: 5.0, shape: [1.0, 0.8, 0.9], speed: 1.0, drag: 0.12, bounce: 0.1, shards: 0.9, dust: 1.2, tint: 0.8 },
    Throw { name: "soft", size: 0.12, min: 0.02, max: 0.6, shape: [1.0, 0.6, 0.8], speed: 0.8, drag: 0.8, bounce: 0.1, shards: 0.7, dust: 0.3, tint: 0.8 },
];

/// The row a material throws by.
pub fn throw_of(m: u8) -> &'static Throw {
    let mt = material(m);
    &THROWS[if mt.glass {
        1
    } else if mt.class & class::METAL != 0 {
        2
    } else if crate::edit::natural(m) || mt.class & class::GRAIN != 0 {
        4
    } else if mt.class & class::MASONRY != 0 {
        0
    } else if mt.burns {
        3
    } else {
        5
    }]
}

/// Shards and dust puffs alive at once (the oldest make room).
pub const MAX_SHARDS: usize = 900;
pub const MAX_DUST: usize = 700;
/// Shards this long (m) and moving faster than this (m/s) trail dust, a puff every so many seconds.
const TRAIL_M: f32 = 0.35;
const TRAIL_V: f32 = 5.0;
const TRAIL_S: f32 = 0.09;
/// Within this of the camera (m) shards hit walls and floors; farther ones only the ground they were aimed at.
const TOUCH_M: f32 = 60.0;
/// Seconds a landed shard lies there before it sinks away.
const REST_S: f32 = 5.0;

#[derive(Clone, Copy, Debug)]
pub struct Shard {
    pub p: V3,
    pub v: V3,
    pub q: Quat,
    /// Spin (rad/s) and size (m).
    pub w: V3,
    pub s: V3,
    pub col: [f32; 3],
    /// Dust it leaves, the row it follows.
    dust: [f32; 3],
    drag: f32,
    bounce: f32,
    /// Ground height (m) where it comes down, seconds it has flown, and rested (< 0: flying).
    ground: f32,
    age: f32,
    rest: f32,
    trail: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Dust {
    pub p: V3,
    pub v: V3,
    pub r: f32,
    /// Radius it grows to, seconds it has lived and lives.
    pub r1: f32,
    pub age: f32,
    pub life: f32,
    pub alpha: f32,
    pub col: [f32; 3],
}

impl Dust {
    pub fn radius(&self) -> f32 {
        // out fast, then hanging
        let k = 1.0 - (-3.5 * self.age / self.life).exp();
        self.r + (self.r1 - self.r) * k
    }
    pub fn opacity(&self) -> f32 {
        let u = self.age / self.life;
        self.alpha * (self.age / 0.05).min(1.0) * (1.0 - u) * (1.0 - u)
    }
}

/// One break: where, how big, how hard, and of what.
#[derive(Clone, Copy, Debug)]
pub struct Burst {
    pub p: V3,
    /// Radius of what broke (m) and the speed things leave at (m/s).
    pub r: f32,
    pub speed: f32,
    /// Which way it goes (zero: all round), and how much of the speed is upward at least.
    pub dir: V3,
    pub up: f32,
    pub mat: u8,
    /// Shards and dust puffs asked for.
    pub shards: usize,
    pub dust: usize,
}

pub struct Debris {
    pub shards: Vec<Shard>,
    pub dust: Vec<Dust>,
    rng: Rng,
    /// Where the camera is, the wind, and the governor's share of effects.
    pub eye: V3,
    pub wind: V3,
    pub detail: f32,
}

impl Debris {
    pub fn new(seed: u64) -> Self {
        Debris { shards: Vec::new(), dust: Vec::new(), rng: Rng::new(seed ^ 0xdeb2_15ab), eye: V3::ZERO, wind: V3::ZERO, detail: 1.0 }
    }

    pub fn shift(&mut self, d: V3) {
        self.shards.iter_mut().for_each(|s| s.p += d);
        self.dust.iter_mut().for_each(|s| s.p += d);
    }

    fn unit(&mut self) -> V3 {
        loop {
            let d = v3(self.rng.r(1.0), self.rng.r(1.0), self.rng.r(1.0));
            let l = d.len_sq();
            if l <= 1.0 && l > 1e-3 {
                return d.norm();
            }
        }
    }

    /// One soft puff.
    #[allow(clippy::too_many_arguments)]
    pub fn puff(&mut self, p: V3, v: V3, r: f32, r1: f32, life: f32, alpha: f32, col: [f32; 3]) {
        if self.dust.len() >= MAX_DUST {
            // the one nearest its end makes room
            if let Some(i) = (0..self.dust.len()).max_by(|&a, &b| (self.dust[a].age / self.dust[a].life).total_cmp(&(self.dust[b].age / self.dust[b].life))) {
                self.dust.swap_remove(i);
            }
        }
        self.dust.push(Dust { p, v, r, r1, age: 0.0, life, alpha, col });
    }

    /// Something of material `b.mat` broke: its shards fly and its dust hangs.
    pub fn burst(&mut self, b: Burst, t: Option<&Terrain>) {
        let th = throw_of(b.mat);
        // far off, a small break is under a pixel; near, all of it
        let d = b.p.dist(self.eye);
        let seen = ((b.r.max(0.1) * 220.0) / d.max(1.0)).clamp(0.0, 1.0) * self.detail;
        let n = (b.shards as f32 * th.shards * seen).round() as usize;
        let base = crate::fx::mat_rgb(b.mat);
        let pale = crate::fx::DUSTC;
        let dust: [f32; 3] = std::array::from_fn(|k| base[k] * th.tint + pale[k] * (1.0 - th.tint));
        let aim = b.dir.len_sq() > 1e-6;
        for _ in 0..n {
            let mut o = self.unit();
            if aim {
                o = (o * 0.7 + b.dir).norm();
            }
            // few big ones, many small
            let k = self.rng.f().powi(3);
            let long = (b.r * th.size * (0.2 + 0.8 * k)).clamp(th.min, th.max);
            let sp = b.speed * th.speed * (0.35 + 0.85 * self.rng.f()) * (1.0 - 0.45 * k);
            let v = v3(o.x * sp, (o.y * sp).max(b.up * sp * self.rng.f()), o.z * sp);
            let p = b.p + o * (b.r * (0.4 + 0.5 * self.rng.f()));
            let j = |r: &mut Rng| 0.7 + 0.6 * r.f();
            let s = v3(long * th.shape[0] * j(&mut self.rng), long * th.shape[1] * j(&mut self.rng), long * th.shape[2] * j(&mut self.rng));
            let tone = 0.75 + 0.35 * self.rng.f();
            // where it will come down: ballistic flight to the height it left, once
            let ground = match t {
                Some(t) => {
                    let h0 = t.height(p.x, p.z);
                    let fall = |h: f32| (v.y + (v.y * v.y + 2.0 * 9.8 * (p.y - h).max(0.0)).sqrt()) / 9.8;
                    let ft = fall(h0);
                    t.height(p.x + v.x * ft, p.z + v.z * ft)
                }
                None => 0.0,
            };
            let (e, w) = (self.unit() * 3.0, self.unit() * (9.0 / (0.4 + long)).min(16.0));
            if self.shards.len() >= MAX_SHARDS {
                self.shards.swap_remove(0);
            }
            self.shards.push(Shard { p, v, q: Quat::from_euler_xyz(e.x, e.y, e.z), w, s, col: base.map(|c| c * tone), dust, drag: th.drag, bounce: th.bounce, ground, age: 0.0, rest: -1.0, trail: self.rng.f() * TRAIL_S });
        }
        let n = (b.dust as f32 * th.dust * seen).ceil() as usize;
        for _ in 0..n {
            let mut o = self.unit();
            if aim {
                o = (o + b.dir * 0.6).norm();
            }
            let f = 0.6 + 0.5 * self.rng.f();
            let r1 = (b.r * 0.9 * f).clamp(0.12, 160.0);
            let v = v3(o.x, o.y.abs() * 0.6, o.z) * (b.speed * 0.28 * f);
            let life = (1.1 + b.r.sqrt() * 1.6) * f;
            let tone = 0.85 + 0.25 * self.rng.f();
            self.puff(b.p + o * (b.r * 0.35), v, r1 * 0.3, r1, life, 0.5, dust.map(|c| c * tone));
        }
    }

    pub fn update(&mut self, dt: f32, w: &World) {
        if self.shards.is_empty() && self.dust.is_empty() {
            return;
        }
        let (eye, wind) = (self.eye, self.wind);
        let mut makes = crate::fx::FX_PAGES;
        let mut puffs: Vec<(V3, V3, f32, f32, f32, f32, [f32; 3])> = Vec::new();
        self.shards.retain_mut(|s| {
            s.age += dt;
            if s.rest >= 0.0 {
                s.rest += dt;
                return s.rest < REST_S;
            }
            s.v.y -= 9.8 * dt;
            s.v *= (1.0 - s.drag * dt).max(0.0);
            let n = s.p + s.v * dt;
            let long = s.s.x.max(s.s.y);
            let hit = n.y - long * 0.25 < s.ground && s.v.y < 0.0 || n.dist_sq(eye) < TOUCH_M * TOUCH_M && s.age > 0.05 && {
                let (x, y, z) = n.cell();
                w.solid_seen(x, y, z, &mut makes)
            };
            let sp = s.v.len();
            if hit {
                if long > 0.15 && sp > 3.0 {
                    let r = (long * 2.2).min(26.0);
                    puffs.push((s.p, v3(0.0, 0.6, 0.0), r * 0.4, r, 1.2 + r.sqrt() * 1.3, 0.42, s.dust));
                }
                s.v = v3(s.v.x * s.bounce * 1.4, s.v.y.abs() * s.bounce, s.v.z * s.bounce * 1.4);
                s.w = s.w * 0.5;
                if s.v.len_sq() < 1.0 {
                    s.rest = 0.0;
                }
            } else {
                s.p = n;
            }
            let a = s.w * (dt * 0.5);
            s.q = Quat { x: a.x, y: a.y, z: a.z, w: 1.0 }.mul(s.q).normalize();
            if long > TRAIL_M && sp > TRAIL_V {
                s.trail -= dt;
                if s.trail <= 0.0 {
                    s.trail = TRAIL_S * (1.0 + long * 0.4);
                    let r = (long * 0.9).min(9.0);
                    puffs.push((s.p, s.v * 0.12, r * 0.45, r * 1.5, 0.9 + r.sqrt() * 0.9, 0.3, s.dust));
                }
            }
            s.age < 25.0
        });
        for (p, v, r, r1, l, a, c) in puffs {
            self.puff(p, v, r, r1, l, a, c);
        }
        self.dust.retain_mut(|d| {
            d.age += dt;
            d.v = d.v * (1.0 - 2.2 * dt).max(0.0) + wind * (0.25 * dt);
            d.p += d.v * dt;
            d.age < d.life
        });
    }

    /// Shards as (model matrix, colour), sinking away at the end of their rest.
    pub fn instances(&self, out: &mut Vec<([[f32; 4]; 4], [f32; 3])>) {
        for s in &self.shards {
            let k = if s.rest > REST_S - 1.0 { (REST_S - s.rest).max(0.01) } else { 1.0 };
            out.push((s.q.compose(s.p, s.s * k), s.col));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// However many breaks there are, the counts stay capped and everything comes to rest and goes.
    #[test]
    fn debris_is_capped_and_ends() {
        let w = World::new();
        let mut d = Debris::new(1);
        for k in 0..200 {
            d.burst(Burst { p: v3(k as f32, 40.0, 0.0), r: 8.0, speed: 40.0, dir: V3::ZERO, up: 0.4, mat: crate::material::id::CONCRETE, shards: 60, dust: 30 }, None);
        }
        assert!(d.shards.len() > MAX_SHARDS / 2 && d.shards.len() <= MAX_SHARDS && d.dust.len() <= MAX_DUST);
        for _ in 0..60 * 40 {
            d.update(1.0 / 60.0, &w);
            assert!(d.dust.len() <= MAX_DUST && d.shards.iter().all(|s| s.p.y.is_finite()));
        }
        assert!(d.shards.is_empty() && d.dust.is_empty());
    }
}
