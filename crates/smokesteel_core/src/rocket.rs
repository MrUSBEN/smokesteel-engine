//! Rockets and smoke puffs: world things that do not need the active window (ENGINE-SPEC `[simlod]`, `[rocket]`).
//!
//! A rocket lives in **global metres** and flies on its own motor wherever it goes. Inside the window it hits what
//! the dense grid holds (cells, loose bodies, people) and goes off with the full blast; outside it marches through
//! the sparse store and a far blast carves the stored world (material tiers as near), wakes parked bodies, and leaves
//! a fireball and a smoke cloud you can see from where you stand. Nothing about it depends on where the player is.
//!
//! Puffs are soft smoke blobs, also in global metres, drawn as sprites so they show at any distance (the smoke
//! volume only covers the window). Each kind is a row in `PUFFS`: a rocket trail holds its shape for a few seconds
//! without rising, then spreads and thins out fast; a blast cloud rises and drifts.

use crate::fx::{Filter, Wave};
use crate::game::Game;
use crate::math::{v3, V3};
use crate::raycast::{dda, Hit};
use crate::tools::TOOLS;
use crate::world::{idx, in_bounds, NX, NY, NZ, VS};

/// One kind of smoke puff (table-driven: tune here, not in code).
#[derive(Clone, Copy, Debug)]
pub struct PuffKind {
    pub name: &'static str,
    /// Seconds it keeps its shape (grows only slowly, full density).
    pub hold: f32,
    /// Seconds until it is gone.
    pub life: f32,
    /// Radius when made (m) and how fast it grows while holding / after (m/s).
    pub r0: f32,
    pub grow_hold: f32,
    pub grow_after: f32,
    /// Upward acceleration (m/s²): hot blast smoke rises, a cooled trail does not.
    pub lift: f32,
    /// How fast its own motion dies away (1/s).
    pub drag: f32,
    /// Opacity while holding; afterwards it thins with its spread (same smoke over a bigger volume) and age.
    pub alpha: f32,
    pub col: [f32; 3],
}

pub mod puff {
    pub const TRAIL: u8 = 0;
    pub const BLAST: u8 = 1;
    pub const DUST: u8 = 2;
    pub const BACKBLAST: u8 = 3;
    pub const FIRE_SMOKE: u8 = 4;
    pub const FAR_SMOKE: u8 = 5;
}

pub static PUFFS: [PuffKind; 6] = [
    PuffKind { name: "rocket trail", hold: 2.6, life: 6.0, r0: 0.32, grow_hold: 0.12, grow_after: 1.4, lift: 0.0, drag: 2.5, alpha: 0.55, col: [0.86, 0.86, 0.84] },
    PuffKind { name: "blast cloud", hold: 1.4, life: 11.0, r0: 1.1, grow_hold: 1.3, grow_after: 0.5, lift: 1.4, drag: 1.2, alpha: 0.8, col: [0.3, 0.29, 0.28] },
    PuffKind { name: "blast dust", hold: 0.6, life: 7.0, r0: 0.8, grow_hold: 1.6, grow_after: 0.7, lift: 0.15, drag: 2.0, alpha: 0.6, col: [0.47, 0.41, 0.33] },
    PuffKind { name: "back-blast", hold: 0.3, life: 2.5, r0: 0.35, grow_hold: 1.2, grow_after: 1.0, lift: 0.1, drag: 3.0, alpha: 0.5, col: [0.8, 0.78, 0.74] },
    PuffKind { name: "fire smoke", hold: 1.5, life: 20.0, r0: 0.7, grow_hold: 0.6, grow_after: 0.75, lift: 1.4, drag: 0.9, alpha: 0.5, col: [0.3, 0.29, 0.28] },
    // drawn over a far smoke cell (`farsim.rs`): the cell already rises and drifts, so the puff only rides the wind
    PuffKind { name: "far smoke", hold: 1.0, life: 7.0, r0: 0.9, grow_hold: 0.4, grow_after: 0.35, lift: 0.0, drag: 1.5, alpha: 0.42, col: [0.3, 0.29, 0.28] },
];

/// Gentle air drift every puff rides on (m/s) in a room; a big world's puffs ride its wind (`Game::wind`).
pub const WIND: V3 = V3 { x: 0.35, y: 0.0, z: 0.2 };
/// Most puffs alive at once (new ones are skipped past this).
pub const MAX_PUFFS: usize = 8000;

#[derive(Clone, Copy, Debug)]
pub struct Puff {
    pub kind: u8,
    /// Global metres.
    pub p: V3,
    pub v: V3,
    pub r: f32,
    pub age: f32,
    /// Per-puff shade and size variation (0..1).
    pub seed: f32,
}

impl Puff {
    /// Opacity now: full while it holds, then thinning with spread and age.
    pub fn alpha(&self) -> f32 {
        let k = &PUFFS[self.kind as usize];
        let r_hold = k.r0 + k.grow_hold * k.hold;
        if self.age < k.hold {
            return k.alpha * (self.age / 0.08).min(1.0);
        }
        let u = ((self.age - k.hold) / (k.life - k.hold)).clamp(0.0, 1.0);
        let spread = (r_hold / self.r.max(1e-3)).powi(2).min(1.0);
        k.alpha * spread.sqrt() * (1.0 - u) * (1.0 - u)
    }
}

/// One kind of rocket.
#[derive(Clone, Copy, Debug)]
pub struct RocketKind {
    pub name: &'static str,
    /// Speed leaving the tube (m/s), motor push (m/s²) and top speed (m/s).
    pub launch: f32,
    pub thrust: f32,
    pub top: f32,
    /// Seconds the motor burns (flame and trail), and until it blows itself up in the air.
    pub burn: f32,
    pub life: f32,
    /// How much it drops (m/s²): fins hold most of gravity off while it flies fast.
    pub sag: f32,
    /// Its trail puff kind and the spacing between puffs (m).
    pub trail: u8,
    pub spacing: f32,
    /// The tool whose blast it carries (radius, power tier, fireball).
    pub tool: usize,
}

pub static ROCKETS: [RocketKind; 1] =
    [RocketKind { name: "RPG rocket", launch: 70.0, thrust: 170.0, top: 250.0, burn: 6.0, life: 9.0, sag: 2.5, trail: puff::TRAIL, spacing: 0.5, tool: crate::tools::RPG }];

#[derive(Clone, Copy, Debug)]
pub struct Rocket {
    pub kind: usize,
    /// Global metres.
    pub p: V3,
    pub v: V3,
    pub age: f32,
    /// Distance flown since the last trail puff.
    pub trail: f32,
}

impl Rocket {
    pub fn burning(&self) -> bool {
        self.age < ROCKETS[self.kind].burn
    }
}

impl Game {
    /// Global metres of window cell (0, 0, 0) (zero in a room).
    pub fn world_origin(&self) -> V3 {
        self.outskirts.as_ref().map_or(V3::ZERO, |o| o.origin_m())
    }

    /// Launch a rocket from the camera.
    pub fn fire_rocket(&mut self) {
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let om = self.world_origin();
        let k = &ROCKETS[0];
        let p = cp + cd * 0.9 + om;
        self.rockets.push(Rocket { kind: 0, p, v: cd * k.launch + self.pl.v, age: 0.0, trail: 0.0 });
        // back-blast out of the rear of the tube
        let back = cp - cd * 1.1 + om;
        for _ in 0..10 {
            let r = &mut self.fx.rng;
            let v = -cd * (4.0 + r.f() * 6.0) + v3(r.r(1.5), r.r(1.0), r.r(1.5));
            self.add_puff(puff::BACKBLAST, back, v);
        }
        self.fx.noise(0.6, Filter::Band, 520.0, 0.9);
        self.fx.noise(0.25, Filter::Low, 160.0, 0.8);
        self.trauma = (self.trauma + 0.25).min(1.0);
        self.kick_p += 0.05;
        self.recoil = 1.0;
        self.events.log(self.now, "Rocket", "launch", cp, || format!("rocket launched, aim ({:.2}, {:.2}, {:.2})", cd.x, cd.y, cd.z));
    }

    /// Add one puff at global `p` (skipped when the pool is full).
    pub fn add_puff(&mut self, kind: u8, p: V3, v: V3) {
        if self.puffs.len() >= MAX_PUFFS {
            return;
        }
        let k = &PUFFS[kind as usize];
        let seed = self.fx.rng.f();
        self.puffs.push(Puff { kind, p, v, r: k.r0 * (0.8 + 0.4 * seed), age: 0.0, seed });
    }

    /// First thing a segment from window-local `o` along unit `d` meets within `max` m: the window's cells, the
    /// stored world outside it, loose bodies and people. Returns (distance, surface normal).
    pub fn rocket_cast(&self, o: V3, d: V3, max: f32) -> Option<(f32, V3)> {
        let w = &self.world;
        let os = self.outskirts.as_ref().map(|os| (os.origin, &os.store));
        let cell = dda(o, d, max, |x, y, z| {
            if in_bounds(x, y, z) {
                w.mat[idx(x, y, z)] != 0
            } else if let Some(((ox, oy, oz), s)) = os {
                s.cell(x + ox, y + oy, z + oz) != 0
            } else {
                w.get(x, y, z) != 0
            }
        })
        .map(|(x, y, z, t, n)| Hit { body: None, x, y, z, t, n: v3(n[0] as f32, n[1] as f32, n[2] as f32), ln: n });
        let mut best = self.raycast_bodies(o, d, cell.map_or(max, |h| h.t), None, cell).map(|h| (h.t, h.n));
        if let Some(c) = self.raycast_chars(o, d, best.map_or(max, |b| b.0)) {
            best = Some((c.t, c.n));
        }
        best
    }

    /// Fly every rocket one step; trails, hits and blasts.
    pub(crate) fn update_rockets(&mut self, dt: f32) {
        if !self.far_blasts.is_empty() && self.outskirts.as_ref().map_or(true, |o| o.transition.is_none()) {
            for (p, t) in std::mem::take(&mut self.far_blasts) {
                self.far_carve(p, t);
            }
        }
        let om = self.world_origin();
        let mut i = 0;
        while i < self.rockets.len() {
            let mut r = self.rockets[i];
            let k = ROCKETS[r.kind];
            r.age += dt;
            let sp = r.v.len().max(1e-3);
            let dir = r.v * (1.0 / sp);
            if r.burning() && sp < k.top {
                r.v += dir * (k.thrust * dt).min(k.top - sp);
            }
            r.v.y -= k.sag * dt;
            let step = r.v * dt;
            let len = step.len().max(1e-4);
            let d = step * (1.0 / len);
            let hit = self.rocket_cast(r.p - om, d, len);
            let flown = hit.map_or(len, |h| h.0);
            // smoke trail and flame along what it flew this step
            if r.burning() {
                r.trail += flown;
                while r.trail >= k.spacing {
                    r.trail -= k.spacing;
                    let at = r.p + d * (flown - r.trail);
                    let rng = &mut self.fx.rng;
                    let v = -d * (1.5 + rng.f()) + v3(rng.r(0.25), rng.r(0.25), rng.r(0.25));
                    self.add_puff(k.trail, at, v);
                }
                let tail = r.p + d * flown - d * 0.45 - om;
                for _ in 0..3 {
                    let rng = &mut self.fx.rng;
                    let v = -d * (10.0 + rng.f() * 8.0) + v3(rng.r(1.2), rng.r(1.2), rng.r(1.2));
                    let c = crate::fx::hsl(0.07 + rng.f() * 0.05, 1.0, 0.6 + rng.f() * 0.3);
                    let s = 0.06 + rng.f() * 0.06;
                    let life = 0.05 + rng.f() * 0.07;
                    self.fx.glow.spawn(rng, tail, v, c, s, life, crate::fx::POpt { g: 0.0, dr: 4.0, sr: Some(0.0), ..Default::default() });
                }
            }
            if let Some((t, n)) = hit {
                let at = r.p + d * t;
                self.rockets.swap_remove(i);
                self.rocket_blast(at - d * 0.05, n, k.tool);
                continue;
            }
            r.p += step;
            if r.age > k.life {
                self.rockets.swap_remove(i);
                self.rocket_blast(r.p, v3(0.0, 1.0, 0.0), k.tool);
                continue;
            }
            if r.p.y < -500.0 {
                self.rockets.swap_remove(i);
                continue;
            }
            self.rockets[i] = r;
            i += 1;
        }
    }

    /// Drift, grow and retire puffs.
    pub(crate) fn update_puffs(&mut self, dt: f32) {
        let air = if self.outskirts.is_some() { self.wind * 0.8 } else { WIND };
        self.puffs.retain_mut(|p| {
            let k = &PUFFS[p.kind as usize];
            p.age += dt;
            if p.age >= k.life {
                return false;
            }
            p.v.y += k.lift * dt;
            p.v = p.v * (1.0 - k.drag * dt).max(0.0);
            p.p += (p.v + air) * dt;
            p.r += if p.age < k.hold { k.grow_hold } else { k.grow_after } * dt;
            true
        });
    }

    /// A rocket goes off at global `gp` (surface normal `n`). In or near the window: the full blast on the dense
    /// grid; the stored world outside the window is carved either way; far away it shows as a fireball and cloud.
    pub fn rocket_blast(&mut self, gp: V3, n: V3, t: usize) {
        let tl = TOOLS[t];
        let om = self.world_origin();
        let lp = gp - om;
        let span = v3(NX as f32 * VS, NY as f32 * VS, NZ as f32 * VS);
        let near = (0..3).all(|a| lp.get(a) > -tl.r && lp.get(a) < span.get(a) + tl.r);
        if self.outskirts.is_none() || near {
            self.explode(lp, t, None);
        }
        if let Some(os) = self.outskirts.as_ref() {
            if os.transition.is_some() {
                self.far_blasts.push((gp, t));
            } else {
                self.far_carve(gp, t);
            }
        }
        if self.outskirts.is_some() && !near {
            self.far_blast_fx(gp, n, t);
        }
    }

    /// Carve the stored world outside the window (material tiers as a near blast). Returns cells removed.
    pub fn far_carve(&mut self, gp: V3, t: usize) -> usize {
        let Some(os) = self.outskirts.as_mut() else { return 0 };
        let tl = TOOLS[t];
        let (ox, oy, oz) = os.origin;
        let c = gp * (1.0 / VS);
        let rc = tl.r / VS;
        let r2 = rc * rc;
        let lo = [(c.x - rc).floor() as i32, (c.y - rc).floor() as i32, (c.z - rc).floor() as i32];
        let hi = [(c.x + rc).ceil() as i32 + 1, (c.y + rc).ceil() as i32 + 1, (c.z + rc).ceil() as i32 + 1];
        let n = os.store.edit_box(lo, hi, |x, y, z, m| {
            if m == 0 || in_bounds(x - ox, y - oy, z - oz) {
                return m;
            }
            let (dx, dy, dz) = (x as f32 + 0.5 - c.x, y as f32 + 0.5 - c.y, z as f32 + 0.5 - c.z);
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 > r2 {
                return m;
            }
            let pw = if d2 > r2 * 0.3 { tl.p.saturating_sub(1) } else { tl.p };
            if crate::tools::can_break(t, m, pw) {
                0
            } else {
                m
            }
        });
        if n > 0 {
            let g = os.store.terrain.height(gp.x, gp.z);
            os.collapse.mark([c.x as i32, c.y as i32, c.z as i32], (g / VS) as i32);
        }
        // parked things in reach are thrown and fall again
        let blast_r = tl.r * 3.0;
        for b in &mut os.parked.bodies {
            let dp = b.pos - gp;
            let dd = dp.len();
            if dd < blast_r {
                b.sleep = false;
                b.v += dp.norm() * (9.0 * (1.0 - dd / blast_r)) + v3(0.0, 3.0, 0.0);
            }
        }
        n
    }

    /// What a far blast looks and sounds like from here: fireball, flash, rising cloud, dust ring, a late boom.
    fn far_blast_fx(&mut self, gp: V3, n: V3, t: usize) {
        let tl = TOOLS[t];
        let lp = gp - self.world_origin();
        for _ in 0..16 {
            let rng = &mut self.fx.rng;
            let d = (v3(rng.r(1.0), rng.r(1.0), rng.r(1.0)) + n * 0.8).norm();
            let v = d * (3.0 + rng.f() * 5.0);
            self.add_puff(puff::BLAST, gp + d * tl.r * 0.5, v);
        }
        for i in 0..12 {
            let a = i as f32 / 12.0 * std::f32::consts::TAU;
            let v = v3(a.cos(), 0.15, a.sin()) * 8.0;
            self.add_puff(puff::DUST, gp, v);
        }
        self.fx.fire(lp, 40, 7.0, true);
        self.fx.sparks(lp, 30, 0xffe2a0, 12.0, n);
        self.flash.pos = lp;
        self.flash.intensity = 9.0;
        let dist = self.cam_pos.dist(lp);
        let delay = dist / 343.0;
        let vol = (30.0 / dist.max(1.0)).clamp(0.08, 1.0);
        self.fx.noise_at(1.9, Filter::Low, 200.0, 1.3 * vol, delay);
        self.fx.tone_at(85.0, 28.0, 1.2, 0.7 * vol, Wave::Sine, delay);
        self.last_boom = Some((lp, self.now, tl.r));
        self.events.log(self.now, "Blast", "far", lp, || format!("{} went off outside the window at {:.0} m (global {:.1}, {:.1}, {:.1})", tl.name, dist, gp.x, gp.y, gp.z));
    }
}
