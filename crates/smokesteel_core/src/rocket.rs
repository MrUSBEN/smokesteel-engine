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

use crate::fx::Filter;
use crate::game::Game;
use crate::math::{v3, V3};
use crate::raycast::{dda, Hit};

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
    pub const SPRAY: u8 = 6;
    pub const MIST: u8 = 7;
}

pub static PUFFS: [PuffKind; 8] = [
    PuffKind { name: "rocket trail", hold: 2.6, life: 6.0, r0: 0.32, grow_hold: 0.12, grow_after: 1.4, lift: 0.0, drag: 2.5, alpha: 0.55, col: [0.86, 0.86, 0.84] },
    PuffKind { name: "blast cloud", hold: 1.4, life: 11.0, r0: 1.1, grow_hold: 1.3, grow_after: 0.5, lift: 1.4, drag: 1.2, alpha: 0.8, col: [0.3, 0.29, 0.28] },
    PuffKind { name: "blast dust", hold: 0.6, life: 7.0, r0: 0.8, grow_hold: 1.6, grow_after: 0.7, lift: 0.15, drag: 2.0, alpha: 0.6, col: [0.47, 0.41, 0.33] },
    PuffKind { name: "back-blast", hold: 0.3, life: 2.5, r0: 0.35, grow_hold: 1.2, grow_after: 1.0, lift: 0.1, drag: 3.0, alpha: 0.5, col: [0.8, 0.78, 0.74] },
    PuffKind { name: "fire smoke", hold: 1.5, life: 20.0, r0: 0.7, grow_hold: 0.6, grow_after: 0.75, lift: 1.4, drag: 0.9, alpha: 0.5, col: [0.3, 0.29, 0.28] },
    // drawn over a far smoke cell (`farsim.rs`): the cell already rises and drifts, so the puff only rides the wind
    PuffKind { name: "far smoke", hold: 1.0, life: 7.0, r0: 0.9, grow_hold: 0.4, grow_after: 0.35, lift: 0.0, drag: 1.5, alpha: 0.42, col: [0.3, 0.29, 0.28] },
    // water thrown up: white and heavy, it falls back; and what is left of it hanging in the air
    PuffKind { name: "water spray", hold: 0.9, life: 4.5, r0: 0.55, grow_hold: 0.55, grow_after: 0.7, lift: -9.0, drag: 0.35, alpha: 0.8, col: [0.86, 0.91, 0.95] },
    PuffKind { name: "water mist", hold: 0.8, life: 5.0, r0: 0.8, grow_hold: 1.1, grow_after: 0.8, lift: -0.5, drag: 1.4, alpha: 0.26, col: [0.84, 0.88, 0.92] },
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
    /// Size against its kind's.
    pub k: f32,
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
        let spread = (r_hold * self.k / self.r.max(1e-3)).powi(2).min(1.0);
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
    /// The tool whose blast it carries (power tier, fireball), and the blast radius (m; 0 = the tool's).
    pub tool: usize,
    pub blast_r: f32,
    /// Warhead strength against metal (dent depth in cells, as the tools' `cap`; 0 = the tool's) and the tier of
    /// material it blows apart (0 = the tool's): see `metalblast`.
    pub cap: f32,
    pub tier: u8,
    /// Fired from the launcher (its radial menu lists these, in order).
    pub launcher: bool,
    /// Called in from the sky (`calls`): how far back along its path it starts (m) and how much it slants (sideways
    /// per metre down).
    pub drop_from: f32,
    pub slant: f32,
    /// Drawn: body length (m, the RPG rocket is 0.7), body colour, glow colour (sRGB hex).
    pub size: f32,
    pub col: u32,
    pub glow: u32,
    /// A big event it sets off instead of a blast (`bigevent::BIG` row; -1: none): the mega missiles.
    pub big: i8,
}

pub const RPG_ROCKET: usize = 0;
pub const SHELL: usize = 1;
pub const METEOR: usize = 2;
/// A meteor that sets off `bigevent::BIG` "Big meteor" (the meteor storm call).
pub const BIG_METEOR: usize = 9;

pub const HE_MISSILE: usize = 3;
pub const BUNKER_BUSTER: usize = 4;
pub const HEAVY_MISSILE: usize = 5;

/// Defaults for a row: what it carries comes from its tool.
const fn rk(name: &'static str, tool: usize) -> RocketKind {
    RocketKind { name, launch: 70.0, thrust: 170.0, top: 250.0, burn: 6.0, life: 9.0, sag: 2.5, trail: puff::TRAIL, spacing: 0.5, tool, blast_r: 0.0, cap: 0.0, tier: 0, launcher: false, drop_from: 0.0, slant: 0.0, size: 0.7, col: 0x4b5a32, glow: 0xffbf66, big: -1 }
}

/// Every warhead is a row: blast radius, metal strength (`cap`: an RPG's 12 rips steel plate at its centre and bends
/// it around; a bunker buster's 60 bends armour plate and tears it close in; a heavy missile's 110 bends even vault
/// steel, which tears only after repeated hits), tier, flight and look.
pub static ROCKETS: [RocketKind; 10] = [
    RocketKind { launcher: true, ..rk("RPG rocket", crate::tools::RPG) },
    RocketKind { launch: 260.0, thrust: 0.0, top: 300.0, life: 6.0, sag: 9.8, trail: puff::BACKBLAST, spacing: 10.0, blast_r: 2.2, drop_from: 320.0, slant: 0.35, size: 0.9, col: 0x3d4130, glow: 0xfff0c0, ..rk("Artillery shell", crate::tools::RPG) },
    RocketKind { launch: 300.0, thrust: 0.0, top: 400.0, burn: 9.0, sag: 9.8, trail: puff::FIRE_SMOKE, spacing: 8.0, blast_r: 3.2, cap: 30.0, drop_from: 520.0, slant: 0.6, size: 1.4, col: 0x2a2420, glow: 0xff7a20, ..rk("Meteor", crate::tools::CHARGE) },
    RocketKind { launcher: true, launch: 55.0, thrust: 140.0, top: 220.0, blast_r: 2.6, cap: 28.0, tier: 4, size: 1.1, col: 0x5b6048, ..rk("HE missile", crate::tools::RPG) },
    RocketKind { launcher: true, launch: 50.0, thrust: 160.0, top: 240.0, blast_r: 1.7, cap: 60.0, tier: 5, size: 1.3, col: 0x3b3f44, glow: 0xffe0a0, ..rk("Bunker buster", crate::tools::RPG) },
    RocketKind { launcher: true, launch: 40.0, thrust: 120.0, top: 200.0, sag: 3.5, spacing: 0.7, blast_r: 3.6, cap: 110.0, tier: 5, size: 2.0, col: 0x6a6e70, glow: 0xffd070, ..rk("Heavy missile", crate::tools::RPG) },
    RocketKind { launcher: true, launch: 40.0, thrust: 120.0, top: 220.0, sag: 3.0, spacing: 0.8, size: 2.6, col: 0x7a2c22, glow: 0xffc060, big: 2, ..rk("Mega missile", crate::tools::RPG) },
    RocketKind { launcher: true, launch: 40.0, thrust: 120.0, top: 240.0, sag: 3.0, spacing: 1.0, size: 3.4, col: 0x40425a, glow: 0xffd080, big: 3, ..rk("Tower breaker", crate::tools::RPG) },
    RocketKind { launcher: true, launch: 40.0, thrust: 140.0, top: 260.0, life: 14.0, sag: 2.5, spacing: 1.4, size: 4.5, col: 0x202020, glow: 0xfff0c0, big: 4, ..rk("Titan missile", crate::tools::RPG) },
    RocketKind { launch: 300.0, thrust: 0.0, top: 400.0, burn: 9.0, sag: 9.8, trail: puff::FIRE_SMOKE, spacing: 12.0, drop_from: 700.0, slant: 0.5, size: 5.0, col: 0x2a2420, glow: 0xff7a20, big: 5, ..rk("Big meteor", crate::tools::CHARGE) },
];

/// The launcher's warheads (rows of `ROCKETS` with `launcher`), in order: its radial menu.
pub fn launcher_rows() -> Vec<usize> {
    (0..ROCKETS.len()).filter(|&k| ROCKETS[k].launcher).collect()
}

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
        let rows = launcher_rows();
        let kind = rows[self.opt[crate::tools::RPG].min(rows.len() - 1)];
        let k = &ROCKETS[kind];
        let p = cp + cd * 0.9 + om;
        self.rockets.push(Rocket { kind, p, v: cd * k.launch + self.pl.v, age: 0.0, trail: 0.0 });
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
        self.events.log(self.now, "Rocket", "launch", cp, || format!("{} launched, aim ({:.2}, {:.2}, {:.2})", k.name, cd.x, cd.y, cd.z));
    }

    /// Add one puff at global `p` (skipped when the pool is full).
    pub fn add_puff(&mut self, kind: u8, p: V3, v: V3) {
        self.add_puff_r(kind, p, v, 1.0);
    }

    /// `add_puff` of `size` times its kind's size.
    pub fn add_puff_r(&mut self, kind: u8, p: V3, v: V3, size: f32) {
        if self.puffs.len() >= MAX_PUFFS {
            self.gov.pools[crate::governor::pool::PUFFS].dropped += 1;
            return;
        }
        // effect: the governor's `smoke_puffs` level skips a share (own random stream, nothing simulated changes)
        if self.fx.erng.f() > self.fx.puff_detail {
            return;
        }
        let k = &PUFFS[kind as usize];
        let seed = self.fx.erng.f();
        self.puffs.push(Puff { kind, p, v, r: k.r0 * size * (0.8 + 0.4 * seed), age: 0.0, seed, k: size });
    }

    /// First thing a segment from window-local `o` along unit `d` meets within `max` m: the window's cells, the
    /// stored world outside it, loose bodies and people. Returns (distance, surface normal).
    pub fn rocket_cast(&self, o: V3, d: V3, max: f32) -> Option<(f32, V3)> {
        let w = &self.world;
        let cell = dda(o, d, max, |x, y, z| w.get(x, y, z) != 0)
        .map(|(x, y, z, t, n)| Hit { body: None, x, y, z, t, n: v3(n[0] as f32, n[1] as f32, n[2] as f32), ln: n });
        let mut best = self.raycast_bodies(o, d, cell.map_or(max, |h| h.t), None, cell).map(|h| (h.t, h.n));
        if let Some(c) = self.raycast_chars(o, d, best.map_or(max, |b| b.0)) {
            best = Some((c.t, c.n));
        }
        best
    }

    /// Fly every rocket one step; trails, hits and blasts.
    pub(crate) fn update_rockets(&mut self, dt: f32) {
        let om = self.world_origin();
        let mut i = 0;
        // one blast a tick in the big world: of meteors landing together the rest go off a tick or two later (three in one
        // tick were 80 ms)
        let mut went_off = false;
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
            let tc = crate::bodies::Tdbg::new("rocket_cast");
            let hit = self.rocket_cast(r.p - om, d, len);
            drop(tc);
            // a water surface: one deeper than its blast reaches sets it off there; through less it goes on to the bed
            let hit = if self.outskirts.is_some() && d.y < -0.05 { self.water_hit(r.p - om, d, hit.map_or(len, |h| h.0), r.kind).or(hit) } else { hit };
            if went_off && self.outskirts.is_some() && (hit.is_some() || r.age > k.life) {
                i += 1;
                continue;
            }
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
                self.rocket_blast(at - d * 0.05, n, r.kind);
                went_off = true;
                continue;
            }
            r.p += step;
            if r.age > k.life {
                self.rockets.swap_remove(i);
                self.rocket_blast(r.p, v3(0.0, 1.0, 0.0), r.kind);
                went_off = true;
                continue;
            }
            if r.p.y < crate::world::Y_MIN as f32 * crate::world::VS - 50.0 {
                self.rockets.swap_remove(i);
                continue;
            }
            self.rockets[i] = r;
            i += 1;
        }
    }

    /// Where a rocket of `kind` going along `d` meets open or column water within `max` m, if the water there is deeper
    /// than its blast is wide.
    fn water_hit(&self, o: V3, d: V3, max: f32, kind: usize) -> Option<(f32, V3)> {
        let e = o + d * max;
        let (l, bed, _, _) = self.cols.surface(e.x, e.z)?;
        if o.y <= l || e.y > l {
            return None;
        }
        let k = &ROCKETS[kind];
        let r = if k.big >= 0 { return None } else if k.blast_r > 0.0 { k.blast_r } else { crate::tools::TOOLS[k.tool].r };
        let t = (o.y - l) / -d.y;
        let p = o + d * t;
        let bed = if bed == f32::MIN { self.outskirts.as_ref()?.store.terrain.height(p.x, p.z) } else { bed };
        (l - bed > r).then_some((t, V3::Y))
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
            p.r += if p.age < k.hold { k.grow_hold } else { k.grow_after } * p.k * dt;
            true
        });
    }

    /// A rocket goes off at `gp` (surface normal `n`): the full blast wherever it is (the world has no window).
    pub fn rocket_blast(&mut self, gp: V3, n: V3, kind: usize) {
        let _ = n;
        let k = &ROCKETS[kind];
        if k.big >= 0 && self.outskirts.is_some() {
            self.big_event(k.big as usize, gp);
            return;
        }
        let tl = crate::tools::TOOLS[k.tool];
        let r = if k.blast_r > 0.0 { k.blast_r } else { tl.r };
        let cap = if k.cap > 0.0 { k.cap } else { tl.cap };
        let tier = if k.tier > 0 { k.tier } else { tl.p };
        self.explode_with(gp, k.tool, r, cap, tier, None);
    }
}
