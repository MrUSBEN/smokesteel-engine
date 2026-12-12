//! Player controller (prototype `movePlayer`): a box that only blocks above step height, feet that glide up onto
//! whatever is highest underneath (so rubble does not bounce you), crouch, sprint, jump.

use crate::game::{Game, HintKind, Key};
use crate::math::{v3, V3};
use crate::tools::LANCE;
use crate::world::VS;

pub const PW: f32 = 0.24;
pub const STAND: f32 = 1.7;
pub const CROUCH: f32 = 1.05;
pub const STEP: f32 = 0.32;
const FEET: [(f32, f32); 5] = [(0.0, 0.0), (-PW + 0.03, -PW + 0.03), (PW - 0.03, -PW + 0.03), (-PW + 0.03, PW - 0.03), (PW - 0.03, PW - 0.03)];

pub struct Player {
    pub p: V3,
    pub v: V3,
    pub yaw: f32,
    pub pitch: f32,
    pub ground: bool,
    /// Swimming (over half under water).
    pub swim: bool,
    pub bob: f32,
    pub eye: f32,
    pub h: f32,
    /// Flying: no gravity or collision, moving where the camera looks at `fly_speed` m/s.
    pub fly: bool,
    pub fly_speed: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

impl Player {
    pub fn new() -> Self {
        Player { p: v3(4.85, 0.2, 1.4), v: V3::ZERO, yaw: std::f32::consts::PI, pitch: -0.05, ground: false, swim: false, bob: 0.0, eye: 0.2, h: STAND, fly: false, fly_speed: 15.0 }
    }
}

impl Game {
    /// Free flight (`Key::N`): W/S along the view, A/D sideways, Space/C up and down, Shift ×4.
    fn fly(&mut self, dt: f32) {
        let k = |g: &Game, key: Key| g.keys.contains(&key) as i32 as f32;
        let (f, s, u) = (k(self, Key::W) - k(self, Key::S), k(self, Key::D) - k(self, Key::A), k(self, Key::Space) - k(self, Key::C));
        let (sy, cy) = self.pl.yaw.sin_cos();
        let (sp, cp) = self.pl.pitch.sin_cos();
        let fwd = v3(-sy * cp, sp, -cy * cp);
        let right = v3(cy, 0.0, -sy);
        let mut dir = fwd * f + right * s + v3(0.0, u, 0.0);
        let l = dir.len();
        if l > 0.0 {
            dir = dir * (1.0 / l);
        }
        let speed = self.pl.fly_speed * if self.keys.contains(&Key::Shift) { 4.0 } else { 1.0 };
        let want = dir * speed;
        self.pl.v += (want - self.pl.v) * (8.0 * dt).min(1.0);
        self.pl.p += self.pl.v * dt;
        self.pl.ground = false;
        self.pl.h = STAND;
    }

    /// Big world: the top of the stored ground at or below the player's feet (window metres) within `down` m, read
    /// from the store, for while the window is still moving there.
    fn store_floor(&self, p: V3, down: f32) -> Option<f32> {
        let os = self.outskirts.as_ref()?;
        let g = os.to_global(p);
        let (cx, cz) = ((g.x / VS).floor() as i32, (g.z / VS).floor() as i32);
        let y0 = (g.y / VS).floor() as i32;
        let n = (down / VS).ceil() as i32 + 1;
        let om = os.origin_m();
        (0..n).map(|k| y0 - k).find(|&cy| os.store.cell(cx, cy, cz) != 0).map(|cy| (cy + 1) as f32 * VS - om.y)
    }

    /// A voxel the player bumps into or stands on (materials marked `pass`, small lumps, do neither).
    #[inline]
    fn blocks_player(&self, x: i32, y: i32, z: i32) -> bool {
        let m = self.world.get(x, y, z);
        m != 0 && !crate::material::material(m).pass
    }
    fn box_world(&self, px: f32, y0: f32, y1: f32, pz: f32) -> bool {
        let x0 = ((px - PW) / VS).floor() as i32;
        let x1 = ((px + PW - 1e-4) / VS).floor() as i32;
        let ya = (y0 / VS).floor() as i32;
        let yb = ((y1 - 1e-4) / VS).floor() as i32;
        let z0 = ((pz - PW) / VS).floor() as i32;
        let z1 = ((pz + PW - 1e-4) / VS).floor() as i32;
        for y in ya..=yb {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    if self.blocks_player(x, y, z) {
                        return true;
                    }
                }
            }
        }
        false
    }
    fn box_bodies(&self, px: f32, y0: f32, y1: f32, pz: f32) -> bool {
        let held = self.held.as_ref().map(|h| h.body);
        for b in &self.bodies {
            if Some(b.id) == held || b.m < crate::sandbox::SMALL_BODY {
                continue;
            }
            let (dx, dy, dz) = (b.pos.x - px, b.pos.y - (y0 + y1) / 2.0, b.pos.z - pz);
            let rr = b.rad + 1.2;
            if dx * dx + dy * dy + dz * dz > rr * rr {
                continue;
            }
            let mut y = y0 + 0.02;
            while y < y1 {
                for ox in [-PW + 0.02, 0.0, PW - 0.02] {
                    for oz in [-PW + 0.02, 0.0, PW - 0.02] {
                        if b.contains(v3(px + ox, y, pz + oz)) {
                            return true;
                        }
                    }
                }
                y += 0.06;
            }
        }
        false
    }
    fn blocked_at(&self, px: f32, py: f32, pz: f32) -> bool {
        let ph = self.pl.h;
        self.box_world(px, py + STEP, py + ph, pz) || self.box_bodies(px, py + STEP, py + ph, pz)
    }
    fn ground_at(&self, px: f32, py: f32, pz: f32) -> Option<f32> {
        let mut best = f32::NEG_INFINITY;
        let (top, bot) = (py + STEP, py - 0.3);
        for (ox, oz) in FEET {
            let x = ((px + ox) / VS).floor() as i32;
            let z = ((pz + oz) / VS).floor() as i32;
            let mut cy = (top / VS).floor() as i32;
            while cy >= (bot / VS).floor() as i32 {
                if self.blocks_player(x, cy, z) {
                    best = best.max((cy + 1) as f32 * VS);
                    break;
                }
                cy -= 1;
            }
        }
        let held = self.held.as_ref().map(|h| h.body);
        for b in &self.bodies {
            if Some(b.id) == held || b.m < crate::sandbox::SMALL_BODY {
                continue;
            }
            let (dx, dz) = (b.pos.x - px, b.pos.z - pz);
            let rr = b.rad + 0.4;
            if dx * dx + dz * dz > rr * rr || b.pos.y - b.rad > top || b.pos.y + b.rad < bot {
                continue;
            }
            for (ox, oz) in FEET {
                let mut y = top;
                while y >= bot {
                    if b.contains(v3(px + ox, y, pz + oz)) {
                        best = best.max(y + VS * 0.5);
                        break;
                    }
                    y -= VS * 0.5;
                }
            }
        }
        if best > -1e8 {
            Some(best.min(top))
        } else {
            None
        }
    }

    pub fn move_player(&mut self, dt: f32) {
        let k = |g: &Game, key: Key| g.keys.contains(&key) as i32 as f32;
        let f = k(self, Key::W) - k(self, Key::S);
        let s = k(self, Key::D) - k(self, Key::A);
        let crouch_key = self.keys.contains(&Key::C);
        let want_h = if crouch_key { CROUCH } else { STAND };
        if want_h < self.pl.h {
            self.pl.h = (self.pl.h - dt * 5.0).max(want_h);
        } else if want_h > self.pl.h {
            let nh = (self.pl.h + dt * 5.0).min(want_h);
            let (p, h) = (self.pl.p, self.pl.h);
            if !self.box_world(p.x, p.y + h, p.y + nh + 0.02, p.z) && !self.box_bodies(p.x, p.y + h, p.y + nh + 0.02, p.z) {
                self.pl.h = nh;
            } else if !crouch_key && self.hint_t <= 0.0 {
                self.set_hint("No room to stand up here", HintKind::Plain);
            }
        }
        if self.pl.fly {
            self.fly(dt);
            return;
        }
        let crouched = self.pl.h < STAND - 0.2;
        let heavy = self.cur == LANCE && self.beam_on;
        let sp = (if crouched {
            1.9
        } else if self.keys.contains(&Key::Shift) {
            6.5
        } else {
            3.8
        }) * if heavy {
            0.4
        } else if self.cur == LANCE {
            0.85
        } else {
            1.0
        };
        let (sy, cy) = self.pl.yaw.sin_cos();
        let (mut wx, mut wz) = (-sy * f + cy * s, -cy * f - sy * s);
        let l = wx.hypot(wz);
        if l > 0.0 {
            wx = wx / l * sp;
            wz = wz / l * sp;
        }
        if self.pl_down > 0.0 {
            // down (out of health): no walking until back up
            wx = 0.0;
            wz = 0.0;
        }
        let kk = if self.pl.ground { 14.0 } else { 3.0 };
        self.pl.v.x += (wx - self.pl.v.x) * (kk * dt).min(1.0);
        self.pl.v.z += (wz - self.pl.v.z) * (kk * dt).min(1.0);
        if self.keys.contains(&Key::Space) && self.pl.ground && self.pl.h > STAND - 0.05 {
            self.pl.v.y = 5.6;
            self.pl.ground = false;
        }
        // big world: nothing loaded under the player yet (landing from a flight, outrunning the window): hover until
        // the window has caught up instead of falling through the world
        let p = self.pl.p;
        let settling = self.outskirts.as_ref().is_some_and(|os| {
            let (wx, wz) = (crate::world::NX as f32 * VS, crate::world::NZ as f32 * VS);
            let outside = p.x < 0.5 || p.z < 0.5 || p.x > wx - 0.5 || p.z > wz - 0.5 || p.y < 0.2;
            (os.transition.is_some() || outside) && (outside || self.ground_at(p.x, p.y, p.z).is_none())
        });
        // falling keeps its speed (air drag caps it at ~55 m/s, a skydiver's terminal speed)
        self.pl.v.y = (self.pl.v.y - 18.0 * dt).max(-55.0);
        // in water: people float with the head out (lift balances gravity with ~60 % under), water drag, and
        // jump swims up
        if let Some((_, frac)) = self.body_in_water(self.pl.p, STAND) {
            self.pl.swim = frac > 0.45;
            self.pl.v.y += 18.0 * dt * (frac / 0.6).min(1.25);
            self.pl.v *= (1.0 - 2.5 * frac * dt).max(0.0);
            if self.keys.contains(&Key::Space) && frac > 0.3 {
                self.pl.v.y = self.pl.v.y.max(2.2);
            }
        } else {
            self.pl.swim = false;
        }
        // while the window catches up, the stored world is the ground: fall onto it, never hover
        let store_floor = if settling { self.store_floor(p, (-self.pl.v.y * dt).max(0.0) + 0.3) } else { None };
        for ax in [0, 2] {
            let old = self.pl.p.get(ax);
            let nv = old + self.pl.v.get(ax) * dt;
            self.pl.p.set(ax, nv);
            let p = self.pl.p;
            if self.blocked_at(p.x, p.y, p.z) {
                self.pl.p.set(ax, old);
                self.pl.v.set(ax, 0.0);
            }
        }
        let p = self.pl.p;
        let g = if settling { store_floor } else { self.ground_at(p.x, p.y, p.z) };
        if self.pl.ground && self.pl.v.y <= 0.0 && g.is_some_and(|g| g < p.y && p.y - g < 0.14) {
            // ease down small steps instead of dropping
            self.pl.v.y = 0.0;
            self.pl.p.y = g.unwrap().max(p.y - dt * 2.2);
        } else if self.pl.v.y <= 0.0 && g.is_some_and(|g| p.y + self.pl.v.y * dt <= g + 0.002) {
            let g = g.unwrap();
            if !self.pl.ground && self.pl.v.y < -6.0 {
                self.trauma = (self.trauma + 0.15).min(1.0);
                self.kick_p -= 0.03;
            }
            self.pl.ground = true;
            self.pl.v.y = 0.0;
            if g > self.pl.p.y {
                let d = g - self.pl.p.y;
                self.pl.p.y += d.min((0.6 * dt).max(d * (dt * 14.0).min(1.0)));
            } else {
                self.pl.p.y = g;
            }
        } else {
            let ny = p.y + self.pl.v.y * dt;
            let h = self.pl.h;
            if self.pl.v.y > 0.0 && (self.box_world(p.x, ny + h - 0.08, ny + h, p.z) || self.box_bodies(p.x, ny + h - 0.08, ny + h, p.z)) {
                self.pl.v.y = 0.0;
            } else {
                self.pl.p.y = ny;
            }
            self.pl.ground = false;
        }
        let p = self.pl.p;
        if self.blocked_at(p.x, p.y, p.z) {
            self.pl.p.y += dt * 1.5;
        }
        if self.pl.ground {
            self.pl.bob += self.pl.v.x.hypot(self.pl.v.z) * dt * 2.2;
        }
    }
}
