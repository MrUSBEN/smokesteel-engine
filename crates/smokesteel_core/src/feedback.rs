//! What an action looks like, by what it is done to: one table (`FEEDBACK`), one call (`Fx::feedback`). Code says what
//! happened, where and how hard; the row says what flies, hangs, glows and lights up. A new action, tool or material
//! family is a row here, not code. Drawn only: it uses the effects' own random stream and the governor may thin it.

use crate::debris::{throw_of, Burst, THROWS};
use crate::fx::{hex, mat_rgb, Fx, POpt};
use crate::math::{v3, V3};

/// What happened. Continuous ones (`Cut`, `Melt`, `Slide`, `Corrode`, `Pour`) are reported once a tick or cell, with
/// little energy each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Hit,
    Shoot,
    Cut,
    Melt,
    Ignite,
    Freeze,
    Corrode,
    Shock,
    Break,
    Tear,
    Bend,
    Land,
    Slide,
    Place,
    Take,
}

pub const ACTS: [Act; 15] = [Act::Hit, Act::Shoot, Act::Cut, Act::Melt, Act::Ignite, Act::Freeze, Act::Corrode, Act::Shock, Act::Break, Act::Tear, Act::Bend, Act::Land, Act::Slide, Act::Place, Act::Take];

/// Material families, as `debris::THROWS`.
pub const MASONRY: i8 = 0;
pub const GLASS: i8 = 1;
pub const METAL: i8 = 2;
pub const WOOD: i8 = 3;
pub const EARTH: i8 = 4;
pub const SOFT: i8 = 5;
const ANY: i8 = -1;

/// One row: counts are for energy 1, speeds in m/s, sizes in m.
#[derive(Clone, Copy)]
pub struct Row {
    pub act: Act,
    pub fam: i8,
    /// Sparks: how many, colour, speed, how much they keep to the direction (0 all round, 1 a jet), seconds.
    pub sparks: f32,
    pub spark_col: u32,
    pub spark_v: f32,
    pub jet: f32,
    pub spark_s: f32,
    /// Lumps of the material: how many, how fast, from how big a break.
    pub shards: f32,
    pub shard_v: f32,
    pub break_r: f32,
    /// Dust puffs, their reach, and their colour (0: the material's own).
    pub dust: f32,
    pub dust_r: f32,
    pub dust_col: u32,
    /// A flare: radius (0 none), seconds, hue (0 fire, 1 electric blue), and the light it throws.
    pub flare: f32,
    pub flare_s: f32,
    pub hue: f32,
    pub light: f32,
}

const N: Row = Row {
    act: Act::Hit, fam: ANY, sparks: 0.0, spark_col: 0xffe0a0, spark_v: 3.0, jet: 0.4, spark_s: 0.3, shards: 0.0, shard_v: 2.5, break_r: 0.08, dust: 0.0, dust_r: 0.1, dust_col: 0,
    flare: 0.0, flare_s: 0.08, hue: 0.0, light: 0.0,
};

/// First row that fits (action, family) wins; `ANY` rows stand last for their action.
pub static FEEDBACK: &[Row] = &[
    Row { act: Act::Hit, fam: METAL, sparks: 16.0, spark_v: 5.0, spark_s: 0.45, flare: 0.05, light: 0.5, ..N },
    Row { act: Act::Hit, fam: MASONRY, sparks: 3.0, shards: 6.0, shard_v: 3.0, dust: 3.0, dust_r: 0.22, ..N },
    Row { act: Act::Hit, fam: GLASS, shards: 9.0, shard_v: 2.2, dust: 1.0, ..N },
    Row { act: Act::Hit, fam: WOOD, shards: 6.0, shard_v: 2.6, dust: 1.0, ..N },
    Row { act: Act::Hit, fam: EARTH, shards: 7.0, shard_v: 2.0, dust: 3.0, dust_r: 0.2, ..N },
    Row { act: Act::Hit, fam: ANY, shards: 4.0, shard_v: 1.6, dust: 1.0, ..N },
    Row { act: Act::Shoot, fam: METAL, sparks: 18.0, spark_col: 0xfff0c0, spark_v: 8.0, jet: 0.55, spark_s: 0.35, flare: 0.09, flare_s: 0.06, light: 1.2, ..N },
    Row { act: Act::Shoot, fam: MASONRY, sparks: 3.0, spark_v: 4.0, shards: 9.0, shard_v: 5.0, break_r: 0.06, dust: 4.0, dust_r: 0.3, ..N },
    Row { act: Act::Shoot, fam: GLASS, shards: 14.0, shard_v: 3.5, dust: 1.0, ..N },
    Row { act: Act::Shoot, fam: WOOD, shards: 9.0, shard_v: 4.0, dust: 2.0, dust_r: 0.16, ..N },
    Row { act: Act::Shoot, fam: EARTH, shards: 10.0, shard_v: 4.5, break_r: 0.12, dust: 5.0, dust_r: 0.35, ..N },
    Row { act: Act::Shoot, fam: ANY, shards: 5.0, shard_v: 2.5, dust: 2.0, ..N },
    Row { act: Act::Cut, fam: METAL, sparks: 7.0, spark_col: 0xffc060, spark_v: 9.0, jet: 0.8, spark_s: 0.75, flare: 0.045, flare_s: 0.05, light: 0.7, ..N },
    Row { act: Act::Cut, fam: MASONRY, sparks: 0.4, shards: 0.5, shard_v: 1.8, break_r: 0.04, dust: 0.6, dust_r: 0.2, ..N },
    Row { act: Act::Cut, fam: GLASS, shards: 1.5, shard_v: 1.6, break_r: 0.05, dust: 0.3, ..N },
    Row { act: Act::Cut, fam: WOOD, shards: 1.6, shard_v: 2.4, break_r: 0.05, dust: 0.4, dust_r: 0.12, ..N },
    Row { act: Act::Cut, fam: ANY, shards: 1.0, shard_v: 1.6, break_r: 0.05, dust: 0.5, dust_r: 0.15, ..N },
    // drops of melt that glow all the way down
    Row { act: Act::Melt, fam: METAL, sparks: 5.0, spark_col: 0xffa040, spark_v: 3.0, jet: 0.35, spark_s: 1.0, flare: 0.07, flare_s: 0.07, light: 0.8, ..N },
    Row { act: Act::Melt, fam: ANY, sparks: 2.5, spark_col: 0xff8030, spark_v: 1.8, spark_s: 0.7, flare: 0.05, dust: 0.2, dust_col: 0x55504c, ..N },
    Row { act: Act::Ignite, fam: ANY, sparks: 5.0, spark_col: 0xff9030, spark_v: 1.4, jet: 0.2, spark_s: 1.1, dust: 0.6, dust_r: 0.3, dust_col: 0x37322e, flare: 0.14, flare_s: 0.35, light: 0.6, ..N },
    Row { act: Act::Freeze, fam: ANY, sparks: 0.6, spark_col: 0xd8f0ff, spark_v: 0.6, spark_s: 0.6, dust: 1.6, dust_r: 0.3, dust_col: 0xe4eef4, ..N },
    Row { act: Act::Corrode, fam: METAL, sparks: 0.0, dust: 1.0, dust_r: 0.25, dust_col: 0xb9c49a, ..N },
    Row { act: Act::Corrode, fam: ANY, dust: 1.0, dust_r: 0.25, dust_col: 0xd3d6c4, ..N },
    Row { act: Act::Shock, fam: ANY, sparks: 16.0, spark_col: 0xbfe0ff, spark_v: 4.0, jet: 0.2, spark_s: 0.5, dust: 0.6, dust_col: 0x6a6e76, flare: 0.16, flare_s: 0.1, hue: 1.0, light: 2.0, ..N },
    Row { act: Act::Break, fam: METAL, sparks: 14.0, spark_v: 5.0, shards: 7.0, shard_v: 4.0, break_r: 0.25, dust: 1.0, ..N },
    Row { act: Act::Break, fam: GLASS, shards: 26.0, shard_v: 3.0, break_r: 0.3, dust: 2.0, ..N },
    Row { act: Act::Break, fam: ANY, shards: 16.0, shard_v: 3.5, break_r: 0.35, dust: 6.0, dust_r: 0.6, ..N },
    Row { act: Act::Tear, fam: ANY, sparks: 20.0, spark_col: 0xffe6b0, spark_v: 7.0, jet: 0.5, spark_s: 0.5, shards: 4.0, shard_v: 4.0, break_r: 0.1, flare: 0.1, flare_s: 0.07, light: 1.0, ..N },
    Row { act: Act::Bend, fam: ANY, sparks: 7.0, spark_col: 0xffd890, spark_v: 3.5, spark_s: 0.35, dust: 0.4, dust_col: 0x8b7a68, ..N },
    Row { act: Act::Land, fam: METAL, sparks: 6.0, spark_v: 3.0, dust: 3.0, dust_r: 0.4, dust_col: 0x9a9287, ..N },
    Row { act: Act::Land, fam: GLASS, shards: 6.0, shard_v: 1.8, dust: 1.5, dust_r: 0.3, ..N },
    Row { act: Act::Land, fam: ANY, shards: 3.0, shard_v: 1.8, dust: 4.0, dust_r: 0.45, ..N },
    Row { act: Act::Slide, fam: METAL, sparks: 6.0, spark_v: 5.0, jet: 0.85, spark_s: 0.5, ..N },
    Row { act: Act::Slide, fam: ANY, shards: 0.5, shard_v: 1.2, dust: 1.0, dust_r: 0.3, ..N },
    Row { act: Act::Place, fam: ANY, dust: 1.6, dust_r: 0.16, ..N },
    Row { act: Act::Take, fam: ANY, dust: 1.2, dust_r: 0.12, ..N },
];

pub fn row(act: Act, m: u8) -> &'static Row {
    let t = throw_of(m);
    let fam = THROWS.iter().position(|r| std::ptr::eq(r, t)).unwrap_or(5) as i8;
    FEEDBACK.iter().find(|r| r.act == act && (r.fam == fam || r.fam == ANY)).expect("every action has a row for any material")
}

/// A ball of fire or light: bright, then (fire) a dark curl of smoke. Lights what is around it while hot.
#[derive(Clone, Copy, Debug)]
pub struct Flare {
    pub p: V3,
    pub v: V3,
    pub r0: f32,
    pub r1: f32,
    pub age: f32,
    pub life: f32,
    /// 0 fire, 1 electric blue.
    pub hue: f32,
    /// Light it throws while hot (0: none).
    pub light: f32,
    /// Leaves smoke behind instead of just going out.
    pub smoky: bool,
}

/// Flares alive at once (the oldest make room), and how many of them light the scene.
pub const MAX_FLARES: usize = 240;
pub const FLARE_LIGHTS: usize = 4;

impl Flare {
    pub fn heat(&self) -> f32 {
        (1.0 - self.age / self.life * if self.smoky { 1.9 } else { 1.0 }).max(0.0)
    }
    pub fn radius(&self) -> f32 {
        self.r0 + (self.r1 - self.r0) * (1.0 - (-4.0 * self.age / self.life).exp())
    }
    pub fn opacity(&self) -> f32 {
        let u = (self.age / self.life).min(1.0);
        if self.smoky { (1.0 - u).powf(0.8) * 0.95 } else { 1.0 - u * u }
    }
}

impl Fx {
    pub fn flare(&mut self, f: Flare) {
        if self.flares.len() >= MAX_FLARES {
            self.flares.swap_remove(0);
        }
        self.flares.push(f);
    }

    pub(crate) fn update_flares(&mut self, dt: f32) {
        self.flares.retain_mut(|f| {
            f.age += dt;
            f.v = f.v * (1.0 - 3.5 * dt).max(0.0) + v3(0.0, if f.smoky { 2.2 * dt } else { 0.0 }, 0.0);
            f.p += f.v * dt;
            f.age < f.life
        });
    }

    /// A jet of sparks from `p` along `d`: `jet` 0 = all round, 1 = a narrow stream; each lives about `s` seconds,
    /// bounces and cools.
    #[allow(clippy::too_many_arguments)]
    pub fn jet(&mut self, p: V3, d: V3, n: f32, col: u32, sp: f32, jet: f32, s: f32) {
        let c = hex(col);
        for _ in 0..self.some(n) {
            let r = &mut self.erng;
            let o = v3(r.r(1.0), r.r(1.0), r.r(1.0));
            let k = sp * (0.35 + 0.85 * r.f());
            let v = (o * (1.0 - jet * 0.8) + d * (0.4 + jet)) * k + v3(0.0, 0.5, 0.0);
            let size = 0.008 + r.f() * 0.011;
            let life = s * (0.4 + 0.9 * r.f());
            self.glow.spawn(r, p, v, c, size, life, POpt { g: 9.8, dr: 0.5, sr: Some(0.0), ..Default::default() });
        }
    }

    /// `n` things as a whole number, thinned by the governor (a fraction is a chance).
    fn some(&mut self, n: f32) -> usize {
        let x = (n * self.detail).max(0.0);
        x as usize + (self.erng.f() < x.fract()) as usize
    }

    /// Something happened: `act` done to material `m` at `p`, things leaving along `d` (the surface's normal, or where
    /// a wheel throws them), with energy `e` (1 = the row as written; counts grow with it, speed and size by its root).
    pub fn feedback(&mut self, act: Act, m: u8, p: V3, d: V3, e: f32) {
        let r = row(act, m);
        let far = p.dist(self.ear);
        // nothing of this size is seen from far off
        if e <= 0.0 || far > 90.0 * e.sqrt().max(1.0) {
            return;
        }
        let q = e.sqrt().clamp(0.4, 4.0);
        self.jet(p, d, (r.sparks * e).min(60.0), r.spark_col, r.spark_v * q.min(1.8), r.jet, r.spark_s);
        let n = self.some((r.shards * e).min(60.0));
        if n > 0 {
            // (`burst` thins by family and distance again: ask for the counts as written)
            let k = throw_of(m).shards.max(0.1);
            self.debris.burst(Burst { p: p + d * 0.03, r: r.break_r * q, speed: r.shard_v * q, dir: d, up: 0.25, mat: m, shards: (n as f32 / k).ceil() as usize, dust: 0 }, None);
        }
        let n = self.some((r.dust * e).min(14.0));
        let c = if r.dust_col != 0 { hex(r.dust_col) } else { let (a, b) = (mat_rgb(m), crate::fx::DUSTC); std::array::from_fn(|k| a[k] * 0.45 + b[k] * 0.55) };
        for _ in 0..n {
            let g = &mut self.erng;
            let r1 = r.dust_r * q * (0.7 + 0.8 * g.f());
            let v = d * (0.5 + g.f() * 0.9) * q + v3(g.r(0.35), g.f() * 0.35, g.r(0.35));
            let c = c.map(|x| x * (0.85 + 0.25 * g.f()));
            let l = (0.7 + r1.sqrt() * 1.2) * (0.7 + 0.6 * g.f());
            self.debris.puff(p + d * (r1 * 0.2), v, r1 * 0.3, r1, l, 0.4, c);
        }
        if r.flare > 0.0 {
            self.flare(Flare { p: p + d * 0.02, v: d * 0.2, r0: r.flare * q * 0.6, r1: r.flare * q, age: 0.0, life: r.flare_s, hue: r.hue, light: r.light * q, smoky: false });
        }
    }

    /// A gun going off at `p` along `d`: tongues of flame, a flash that lights the room, a curl of smoke. `k` = size.
    pub fn muzzle_flash(&mut self, p: V3, d: V3, k: f32) {
        for i in 0..4 {
            let f = i as f32;
            let j = self.erng.f();
            self.flare(Flare { p: p + d * (0.03 + 0.055 * f) * k, v: d * (3.0 - 0.5 * f), r0: (0.05 - 0.008 * f) * k, r1: (0.085 - 0.012 * f) * k * (0.8 + 0.5 * j), age: 0.0, life: 0.035 + 0.02 * j, hue: 0.0, light: 0.0, smoky: false });
        }
        self.jet(p, d, 5.0 * k, 0xffd080, 9.0, 0.75, 0.12);
        let g = &mut self.erng;
        let v = d * (1.4 + g.f()) + v3(g.r(0.2), 0.25, g.r(0.2));
        self.debris.puff(p + d * 0.1 * k, v, 0.03 * k, 0.24 * k, 0.8, 0.3, [0.62, 0.61, 0.6]);
    }

    /// The fire of a blast of radius `r` m at `p`: a boiling ball that turns to smoke, streaks of burning bits, a skirt
    /// of dust running out along the ground. `wet` (0..1) = how much of it is under water.
    pub fn blast_fire(&mut self, p: V3, r: f32, wet: f32) {
        let dry = 1.0 - wet;
        let n = self.some((10.0 + r * 9.0).min(44.0) * dry);
        for k in 0..n {
            let g = &mut self.erng;
            let o = v3(g.r(1.0), g.f() * 1.1 + 0.05, g.r(1.0));
            let f = 0.6 + 0.7 * g.f();
            let r1 = (r * 0.62 * f).max(0.2);
            let life = (0.45 + r.sqrt() * 0.55) * (0.7 + 0.7 * g.f());
            // (every fourth stays hot and just goes out: the core)
            self.flare(Flare { p: p + o * (r * 0.3) + v3(0.0, r1 * 0.3, 0.0), v: o * (r * 2.6 + 2.0) * f, r0: r1 * 0.35, r1, age: 0.0, life: if k % 4 == 0 { life * 0.45 } else { life }, hue: 0.0, light: if k == 0 { 3.0 + r * 2.0 } else { 0.0 }, smoky: k % 4 != 0 });
        }
        self.jet(p, v3(0.0, 0.5, 0.0), (26.0 + 14.0 * r) * dry, 0xffc070, 9.0 + 4.0 * r.sqrt(), 0.15, 0.9);
        let n = self.some((8.0 + r * 5.0).min(30.0) * dry);
        for k in 0..n {
            let g = &mut self.erng;
            let a = (k as f32 + g.f()) / n as f32 * std::f32::consts::TAU;
            let r1 = r * (0.5 + 0.35 * g.f());
            let v = v3(a.cos(), 0.06, a.sin()) * (r * 5.0 + 4.0) * (0.8 + 0.4 * g.f());
            self.debris.puff(p + v3(a.cos(), -0.1, a.sin()) * (r * 0.3), v, r1 * 0.25, r1, 0.9 + r.sqrt() * 0.7, 0.34, crate::fx::DUSTC.map(|c| c * 0.95));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::{id, MATERIALS};

    /// Every action does something to be seen on every material, and all of it goes away again.
    #[test]
    fn every_action_shows_on_every_material() {
        let w = crate::world::World::new();
        for act in ACTS {
            for m in 1..MATERIALS.len() as u8 {
                let mut fx = Fx::new(7);
                for _ in 0..4 {
                    fx.feedback(act, m, v3(1.0, 1.0, 1.0), V3::Y, 1.0);
                }
                let sparks = fx.glow.life.iter().filter(|l| **l > 0.0).count();
                assert!(sparks + fx.debris.shards.len() + fx.debris.dust.len() + fx.flares.len() > 0, "{act:?} on material {m} shows nothing");
            }
        }
        let mut fx = Fx::new(7);
        for _ in 0..400 {
            fx.feedback(Act::Break, id::CONCRETE, v3(1.0, 1.0, 1.0), V3::Y, 50.0);
            fx.blast_fire(v3(1.0, 1.0, 1.0), 3.0, 0.0);
        }
        assert!(fx.flares.len() <= MAX_FLARES);
        for _ in 0..60 * 30 {
            fx.update(1.0 / 60.0, &w);
        }
        assert!(fx.flares.is_empty() && fx.debris.dust.is_empty() && fx.debris.shards.is_empty());
    }
}
