//! Effects: tumbling particle cubes (lit chunks and dust, additive sparks and fire) and sound events.
//! Ported from the prototype's `PS`, `fxChunk`, `fxDust`, `fxSparks`, `fxFire` and the `SFX` recipes.
//! The simulation only queues sounds as synth primitives; the app plays them.

use crate::material::material;
use crate::math::{Quat, Rng, V3};
use crate::world::World;

/// A particle pool (ring buffer, oldest overwritten), one per render style.
pub struct Particles {
    /// Drawn stretched along their flight (sparks), as an eye or a camera sees something that fast.
    pub streak: bool,
    pub max: usize,
    head: usize,
    pub pos: Vec<V3>,
    pub vel: Vec<V3>,
    /// Life left and total life (s).
    pub life: Vec<f32>,
    pub life0: Vec<f32>,
    pub size: Vec<f32>,
    pub grav: Vec<f32>,
    pub drag: Vec<f32>,
    /// Grows over life (dust puffs) instead of shrinking.
    pub grow: Vec<bool>,
    pub rot: Vec<V3>,
    pub spin: Vec<f32>,
    /// Collides with the world.
    pub bounce: Vec<bool>,
    /// sRGB colour.
    pub col: Vec<[f32; 3]>,
    /// Live after the last update, and live ones overwritten by a spawn since start (the pool's ceiling).
    pub live: usize,
    pub overwritten: u64,
}

/// Optional spawn parameters (prototype `o`).
#[derive(Clone, Copy)]
pub struct POpt {
    pub g: f32,
    pub dr: f32,
    pub gr: bool,
    pub sr: Option<f32>,
    pub bo: bool,
}
impl Default for POpt {
    fn default() -> Self {
        POpt { g: 9.8, dr: 0.0, gr: false, sr: None, bo: true }
    }
}

impl Particles {
    pub fn new(max: usize) -> Self {
        Particles {
            max,
            streak: false,
            head: 0,
            pos: vec![V3::ZERO; max],
            vel: vec![V3::ZERO; max],
            life: vec![0.0; max],
            life0: vec![1.0; max],
            size: vec![0.0; max],
            grav: vec![0.0; max],
            drag: vec![0.0; max],
            grow: vec![false; max],
            rot: vec![V3::ZERO; max],
            spin: vec![0.0; max],
            bounce: vec![true; max],
            col: vec![[1.0; 3]; max],
            live: 0,
            overwritten: 0,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&mut self, rng: &mut Rng, p: V3, v: V3, col: [f32; 3], s: f32, life: f32, o: POpt) {
        let i = self.head;
        self.head = (self.head + 1) % self.max;
        if self.life[i] > 0.0 {
            self.overwritten += 1;
        }
        self.pos[i] = p;
        self.vel[i] = v;
        self.life[i] = life;
        self.life0[i] = life;
        self.size[i] = s;
        self.grav[i] = o.g;
        self.drag[i] = o.dr;
        self.grow[i] = o.gr;
        self.spin[i] = o.sr.unwrap_or_else(|| rng.r(16.0));
        self.bounce[i] = o.bo;
        self.rot[i] = V3 { x: rng.f() * 6.0, y: rng.f() * 6.0, z: rng.f() * 6.0 };
        self.col[i] = col;
    }
    pub fn update(&mut self, dt: f32, w: &World) {
        self.live = 0;
        let mut makes = FX_PAGES;
        for i in 0..self.max {
            if self.life[i] <= 0.0 {
                continue;
            }
            self.life[i] -= dt;
            if self.life[i] <= 0.0 {
                continue;
            }
            self.live += 1;
            self.vel[i].y -= self.grav[i] * dt;
            let f = (1.0 - self.drag[i] * dt).max(0.0);
            self.vel[i] *= f;
            let n = self.pos[i] + self.vel[i] * dt;
            let (cx, cy, cz) = n.cell();
            if self.bounce[i] && w.solid_seen(cx, cy, cz, &mut makes) {
                self.vel[i].y *= -0.3;
                self.vel[i].x *= 0.5;
                self.vel[i].z *= 0.5;
                self.spin[i] *= 0.4;
            } else {
                self.pos[i] = n;
            }
            self.rot[i].x += self.spin[i] * dt;
            self.rot[i].y += self.spin[i] * 0.7 * dt;
        }
    }
    /// Live particles as (model matrix, colour) for instanced drawing.
    pub fn instances(&self, out: &mut Vec<([[f32; 4]; 4], [f32; 3])>) {
        for i in 0..self.max {
            if self.life[i] <= 0.0 {
                continue;
            }
            let k = self.life[i] / self.life0[i];
            let s = if self.grow[i] { self.size[i] * (0.35 + (1.0 - k) * 1.4) * (k * 4.0).min(1.0) } else { self.size[i] * (k * 3.0).min(1.0) };
            if s <= 0.0 {
                continue;
            }
            if self.streak && !self.grow[i] {
                let v = self.vel[i];
                let l = v.len();
                if l > 0.5 {
                    let q = Quat::from_unit_vectors(V3::Y, v * (1.0 / l));
                    // cooling as it dies
                    let c = self.col[i];
                    let h = k.sqrt();
                    out.push((q.compose(self.pos[i], V3 { x: s * 0.45, y: s + l * STREAK_S, z: s * 0.45 }), [c[0] * 1.6 * h, c[1] * 1.6 * h * h, c[2] * 1.6 * h * h * h]));
                    continue;
                }
            }
            let q = Quat::from_euler_xyz(self.rot[i].x, self.rot[i].y, self.rot[i].z);
            out.push((q.compose(self.pos[i], V3 { x: s, y: s, z: s }), self.col[i]));
        }
    }
    pub fn clear(&mut self) {
        self.life.iter_mut().for_each(|l| *l = 0.0);
    }
}

/// World pages a tick of particles may have made to land on.
pub(crate) const FX_PAGES: u32 = 8;
/// Seconds of flight a spark's streak covers.
const STREAK_S: f32 = 0.022;

/// Biquad filter type for noise bursts (Web Audio names).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    Low,
    High,
    Band,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wave {
    Sine,
    Triangle,
    Square,
    Saw,
}

/// One synth voice: a filtered noise burst or a swept tone, both with an exponential fade.
#[derive(Clone, Copy, Debug)]
pub enum Sound {
    Noise { dur: f32, filter: Filter, freq: f32, vol: f32, delay: f32 },
    Tone { f0: f32, f1: f32, dur: f32, vol: f32, wave: Wave, delay: f32 },
}

pub const DUSTC: [f32; 3] = [0xbd as f32 / 255.0, 0xb6 as f32 / 255.0, 0xaa as f32 / 255.0];

pub fn hex(c: u32) -> [f32; 3] {
    [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
}
pub fn mat_rgb(m: u8) -> [f32; 3] {
    hex(material(m).color)
}
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}
fn scale3(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
/// HSL to RGB (three.js `setHSL`).
pub fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let hue = |p: f32, q: f32, mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 0.5 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * 6.0 * (2.0 / 3.0 - t);
        }
        p
    };
    let q = if l <= 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    [hue(p, q, h + 1.0 / 3.0), hue(p, q, h), hue(p, q, h - 1.0 / 3.0)]
}

/// All effect state: particle pools, the sound queue and a budget for body impact sounds.
/// Sounds closer than this play at full volume (`Fx::at`).
pub const EAR_NEAR_M: f32 = 6.0;

pub struct Fx {
    /// Where the listener is (the camera, set each step): sounds made `at` a place fall off with distance from it.
    pub ear: V3,
    /// Volume scale for the sounds being made (1 except inside `at`).
    gain: f32,
    pub chunks: Particles,
    pub glow: Particles,
    /// Shards and soft dust thrown about by whatever breaks (`debris.rs`).
    pub debris: crate::debris::Debris,
    /// Balls of fire and light (`feedback.rs`).
    pub flares: Vec<crate::feedback::Flare>,
    pub sounds: Vec<Sound>,
    /// Shared stream (sim code draws from it too: recoil, flicker, puff velocities).
    pub rng: Rng,
    /// Effects only (the particle recipes, puff seeds and puff skipping): the detail governor may change how many
    /// effects spawn without changing anything simulated.
    pub erng: Rng,
    /// Effect particles per event (governor knob `fx_particles`, 1 = full) and smoke puffs per event (`smoke_puffs`).
    pub detail: f32,
    pub puff_detail: f32,
}

impl Particles {
    /// The window moved (big worlds): move every particle by `d`.
    pub fn shift(&mut self, d: V3) {
        self.pos.iter_mut().for_each(|p| *p += d);
    }
}

impl Fx {
    pub fn new(seed: u64) -> Self {
        Fx { ear: V3::ZERO, gain: 1.0, chunks: Particles::new(3500), glow: Particles { streak: true, ..Particles::new(2400) }, debris: crate::debris::Debris::new(seed), flares: Vec::new(), sounds: Vec::new(), rng: Rng::new(seed), erng: Rng::new(seed ^ 0x9e37_79b9_7f4a_7c15), detail: 1.0, puff_detail: 1.0 }
    }
    pub fn update(&mut self, dt: f32, w: &World) {
        let _t = crate::bodies::Tdbg::new("fx_update");
        self.chunks.update(dt, w);
        self.glow.update(dt, w);
        self.debris.eye = self.ear;
        self.debris.detail = self.detail;
        self.debris.update(dt, w);
        self.update_flares(dt);
    }

    /// `n` effects scaled by the governor's `fx_particles` level (a fraction becomes a chance).
    fn scaled(&mut self, n: usize) -> usize {
        let x = n as f32 * self.detail;
        let b = x.floor();
        b as usize + ((x - b) > self.erng.f()) as usize
    }

    // ---- particle recipes (effects: drawn only, own random stream, scaled by the governor) ----
    #[allow(clippy::too_many_arguments)]
    pub fn chunk(&mut self, p: V3, col: [f32; 3], dx: f32, dy: f32, dz: f32, sp: f32) {
        if self.scaled(1) == 0 {
            return;
        }
        let r = &mut self.erng;
        let v = V3 { x: dx * sp + r.r(0.8), y: dy * sp + 0.6 + r.f() * 1.2, z: dz * sp + r.r(0.8) };
        let s = 0.022 + r.f() * 0.03;
        let l = 1.6 + r.f() * 1.6;
        self.chunks.spawn(r, p, v, col, s, l, POpt { dr: 0.3, ..Default::default() });
    }
    pub fn dust(&mut self, p: V3, col: [f32; 3], n: usize, spread: f32, up: f32) {
        let c2 = lerp3(col, DUSTC, 0.55);
        let up = if up == 0.0 { 0.5 } else { up };
        // soft puffs: a few that grow and thin, wider and longer-lived for a bigger break
        let r1 = (0.1 + spread * 1.1 + n as f32 * 0.012).min(6.0);
        for _ in 0..self.scaled(n.div_ceil(3)).min(12) {
            let r = &mut self.erng;
            let q = V3 { x: p.x + r.r(spread * 0.7), y: p.y + r.r(spread * 0.4), z: p.z + r.r(spread * 0.7) };
            let v = V3 { x: r.r(0.7), y: r.f() * up, z: r.r(0.7) };
            let c = scale3(c2, 0.85 + r.f() * 0.25);
            let f = 0.7 + r.f() * 0.6;
            self.debris.puff(q, v, r1 * 0.3 * f, r1 * f, (0.8 + r1.sqrt() * 1.1) * f, 0.42, c);
        }
    }
    /// White water thrown up by an impact on liquid at `p`: `n` drops up to `up` m/s from a disc of radius `r`. Never
    /// cut below half by the governor (a splash with no spray reads as nothing happening).
    pub fn spray(&mut self, p: V3, n: usize, up: f32, r: f32) {
        let k = n as f32 * self.detail.max(0.5);
        for _ in 0..k as usize {
            let e = &mut self.erng;
            let (a, q) = (e.f() * std::f32::consts::TAU, e.f().sqrt());
            let near = 1.0 - q;
            let pos = V3 { x: p.x + a.cos() * q * r, y: p.y, z: p.z + a.sin() * q * r };
            // a crown out of the middle, a lower wider spray from the ring
            let vy = up * (0.35 + 0.65 * near * near) * (0.6 + 0.6 * e.f());
            let out = up * 0.25 * (0.4 + q) * (0.5 + e.f());
            let v = V3 { x: a.cos() * out, y: vy, z: a.sin() * out };
            let w = 0.82 + e.f() * 0.15;
            let s = 0.03 + e.f() * 0.06;
            let l = 0.6 + e.f() * 1.2;
            self.chunks.spawn(e, pos, v, [w, w + 0.04, w + 0.07], s, l, POpt { g: 9.8, dr: 0.8, gr: false, sr: Some(0.0), bo: false });
        }
    }
    pub fn sparks(&mut self, p: V3, n: usize, col: u32, sp: f32, nrm: V3) {
        let c = hex(col);
        for _ in 0..self.scaled(n) {
            let r = &mut self.erng;
            let v = V3 { x: r.r(sp) + nrm.x * sp * 0.6, y: r.f() * sp * 0.7 + nrm.y * sp * 0.6, z: r.r(sp) + nrm.z * sp * 0.6 };
            let s = 0.01 + r.f() * 0.012;
            let l = 0.12 + r.f() * 0.3;
            self.glow.spawn(r, p, v, c, s, l, POpt { g: 9.8, dr: 0.6, sr: Some(0.0), ..Default::default() });
        }
    }
    pub fn fire(&mut self, p: V3, n: usize, sp: f32, big: bool) {
        for _ in 0..self.scaled(n) {
            let r = &mut self.erng;
            let q = V3 { x: p.x + r.r(0.1), y: p.y + r.r(0.1), z: p.z + r.r(0.1) };
            let v = V3 { x: r.r(sp), y: r.f() * sp * 0.8, z: r.r(sp) };
            let c = hsl(0.04 + r.f() * 0.08, 1.0, 0.5 + r.f() * 0.25);
            let s = if big { 0.09 + r.f() * 0.12 } else { 0.03 + r.f() * 0.04 };
            let l = 0.2 + r.f() * 0.35;
            let sr = r.r(4.0);
            self.glow.spawn(r, q, v, c, s, l, POpt { g: -2.5, dr: 3.0, gr: big, sr: Some(sr), ..Default::default() });
        }
    }

    /// Make the sounds `f` makes as coming from `p`: full volume within `EAR_NEAR_M` of the listener, then falling
    /// off as near/distance (a crackle 300 m away is a whisper, a blast there still a thud; under 1 % is dropped).
    pub fn at<R>(&mut self, p: V3, f: impl FnOnce(&mut Fx) -> R) -> R {
        self.at_reach(p, 1.0, f)
    }
    /// `at` for loud sounds heard `reach` times as far (a blast carries over a kilometre).
    pub fn at_reach<R>(&mut self, p: V3, reach: f32, f: impl FnOnce(&mut Fx) -> R) -> R {
        let (d, near) = ((p - self.ear).len(), EAR_NEAR_M * reach);
        self.gain = (near / d.max(near)).powf(1.3);
        let r = f(self);
        self.gain = 1.0;
        r
    }

    // ---- sound recipes (prototype `noise`, `tone`, `matSound`, `SFX`) ----
    pub fn noise(&mut self, dur: f32, filter: Filter, freq: f32, vol: f32) {
        self.noise_at(dur, filter, freq, vol, 0.0);
    }
    pub fn noise_at(&mut self, dur: f32, filter: Filter, freq: f32, vol: f32, delay: f32) {
        let vol = vol * self.gain;
        if vol >= 0.01 {
            self.sounds.push(Sound::Noise { dur, filter, freq, vol, delay });
        }
    }
    pub fn tone(&mut self, f0: f32, f1: f32, dur: f32, vol: f32, wave: Wave) {
        self.tone_at(f0, f1, dur, vol, wave, 0.0);
    }
    pub fn tone_at(&mut self, f0: f32, f1: f32, dur: f32, vol: f32, wave: Wave, delay: f32) {
        let vol = vol * self.gain;
        if vol >= 0.01 {
            self.sounds.push(Sound::Tone { f0, f1, dur, vol, wave, delay });
        }
    }
    pub fn mat_sound(&mut self, m: u8, vol: f32) {
        self.mat_sound_at(m, vol, 0.0);
    }
    pub fn mat_sound_at(&mut self, m: u8, vol: f32, d: f32) {
        use Filter::*;
        use Wave::*;
        let p = 0.85 + self.rng.f() * 0.3;
        match m {
            2 => {
                self.noise_at(0.55, High, 3600.0 * p, 0.5 * vol, d);
                self.tone_at(2600.0 * p, 1900.0 * p, 0.3, 0.05 * vol, Sine, d);
            }
            3 => {
                self.noise_at(0.14, Band, 900.0 * p, 0.8 * vol, d);
                self.tone_at(240.0 * p, 150.0 * p, 0.12, 0.25 * vol, Triangle, d);
            }
            4 => {
                self.noise_at(0.2, Low, 1500.0 * p, 0.6 * vol, d);
                self.noise_at(0.08, High, 2000.0, 0.1 * vol, d);
            }
            5 | 7 | 8 => {
                self.noise_at(0.28, Low, 620.0 * p, 0.85 * vol, d);
                self.tone_at(130.0 * p, 55.0 * p, 0.22, 0.32 * vol, Sine, d);
                self.noise_at(0.1, High, 2600.0, 0.15 * vol, d);
            }
            6 | 9 | 10 | 14 | 15 | 16 => {
                self.tone_at(880.0 * p, 720.0 * p, 0.4, 0.13 * vol, Triangle, d);
                self.tone_at(1420.0 * p, 1250.0 * p, 0.32, 0.06 * vol, Sine, d);
                self.noise_at(0.07, High, 3200.0, 0.22 * vol, d);
            }
            _ => self.noise_at(0.18, Low, 500.0 * p, 0.6 * vol, d),
        }
    }
    pub fn whoosh(&mut self, v: f32) {
        let f = 650.0 + self.rng.f() * 300.0;
        self.noise(0.16, Filter::Band, f, 0.22 * v);
    }
    pub fn whoosh_at(&mut self, v: f32, d: f32) {
        let f = 650.0 + self.rng.f() * 300.0;
        self.noise_at(0.16, Filter::Band, f, 0.22 * v, d);
    }
    pub fn boom(&mut self) {
        self.noise(1.7, Filter::Low, 230.0, 1.3);
        self.tone(95.0, 30.0, 1.0, 0.75, Wave::Sine);
        self.noise(0.5, Filter::High, 1800.0, 0.25);
    }
    pub fn coin(&mut self, d: f32) {
        let p = 0.95 + self.rng.f() * 0.15;
        self.tone_at(1100.0 * p, 1100.0 * p, 0.09, 0.13, Wave::Triangle, d);
        self.tone_at(1650.0 * p, 1650.0 * p, 0.18, 0.13, Wave::Triangle, d + 0.07);
    }
    pub fn beep(&mut self) {
        self.tone(1900.0, 1900.0, 0.05, 0.05, Wave::Square);
    }
    pub fn deny(&mut self) {
        self.tone(220.0, 150.0, 0.2, 0.1, Wave::Saw);
    }
    pub fn buy(&mut self) {
        self.tone(700.0, 700.0, 0.08, 0.12, Wave::Triangle);
        self.tone_at(1050.0, 1050.0, 0.14, 0.12, Wave::Triangle, 0.08);
    }
    pub fn gun(&mut self, ap: bool) {
        self.noise(0.28, Filter::Low, if ap { 1100.0 } else { 1500.0 }, 1.1);
        self.noise(0.07, Filter::High, 2600.0, 0.55);
        self.tone(if ap { 130.0 } else { 170.0 }, 55.0, 0.16, 0.45, Wave::Square);
    }
    pub fn ric(&mut self) {
        let f = 2800.0 + self.rng.f() * 900.0;
        self.tone(f, 700.0, 0.28, 0.07, Wave::Sine);
    }
    pub fn tear(&mut self) {
        self.noise(0.4, Filter::Band, 1700.0, 0.7);
        self.tone(520.0, 170.0, 0.35, 0.12, Wave::Saw);
        self.noise(0.15, Filter::High, 3500.0, 0.3);
    }
    pub fn dent(&mut self, k: f32) {
        let p = 0.85 + self.rng.f() * 0.3;
        self.tone(260.0 * p, 140.0 * p, 0.35, 0.22 * (0.4 + k * 0.25).min(1.0), Wave::Triangle);
        self.noise(0.2, Filter::Low, 700.0, 0.5);
    }
    pub fn clang(&mut self) {
        let p = 0.9 + self.rng.f() * 0.2;
        self.tone(1500.0 * p, 1300.0 * p, 0.25, 0.08, Wave::Triangle);
        self.noise(0.05, Filter::High, 3500.0, 0.2);
    }
    pub fn crumble(&mut self, v: f32) {
        self.noise(1.0, Filter::Low, 360.0, 0.65 * v);
        self.noise(0.5, Filter::Low, 900.0, 0.25 * v);
    }
    pub fn grab(&mut self) {
        self.tone(300.0, 520.0, 0.09, 0.07, Wave::Sine);
    }
    pub fn drop(&mut self) {
        self.tone(480.0, 260.0, 0.09, 0.06, Wave::Sine);
    }
}

#[cfg(test)]
mod ear_tests {
    use super::*;

    #[test]
    fn far_sounds_fade_and_loud_ones_carry() {
        let mut fx = Fx::new(1);
        let v = V3 { x: 0.0, y: 0.0, z: 0.0 };
        fx.ear = v;
        let at = |x: f32| V3 { x, ..v };
        fx.at(at(3.0), |f| f.noise(0.1, Filter::High, 2000.0, 0.2));
        assert_eq!(fx.sounds.len(), 1, "near: full volume");
        fx.at(at(300.0), |f| f.noise(0.1, Filter::High, 2000.0, 0.2));
        assert_eq!(fx.sounds.len(), 1, "a crackle 300 m away is dropped");
        fx.at_reach(at(300.0), 8.0, |f| f.noise(0.1, Filter::Low, 80.0, 1.0));
        assert_eq!(fx.sounds.len(), 2, "a blast 300 m away is still heard");
        fx.noise(0.1, Filter::High, 2000.0, 0.2);
        assert_eq!(fx.sounds.len(), 3, "outside `at`: full volume again");
    }
}
