//! Fixed-tick presentation (PERFORMANCE `[plan]` #1). The app steps the sim at a fixed 60 Hz (`TICK`) however fast it
//! draws; a frame then shows the world part-way between the last two ticks. `Game::step` keeps a snapshot of the
//! moving things from before the tick (`Snap`), and `present(alpha)` writes blended values into the game for drawing,
//! returning what it replaced so `restore` puts the real tick state back before the next step.
//!
//! Blended: the camera position (its rotation follows the latest mouse look, so turning never waits for a tick; the
//! held tool's view model is camera-relative and follows), loose bodies, people's roots. Particles, smoke and fluids keep their tick positions.
//! Anything that jumped more than `SNAP_DIST` in one tick (teleport, window shift in the big world) is not blended.

use crate::game::Game;
use crate::math::{Quat, V3};

/// The sim tick in seconds.
pub const TICK: f32 = 1.0 / 60.0;
/// Larger moves in one tick are jumps, shown as they are.
const SNAP_DIST: f32 = 2.0;
/// At most this many ticks per drawn frame; a longer frame drops the rest (slow motion instead of a spiral).
pub const MAX_TICKS: u32 = 4;
/// Sim time (ms) a frame may spend catching up: ticks that cost more than this together are dropped (slow motion), so
/// an expensive tick never snowballs into several a frame (5 fps instead of 15 in a barrage).
pub const CATCHUP_MS: f32 = 30.0;

#[derive(Clone, Default, Debug)]
pub struct Snap {
    cam_pos: V3,
    bodies: Vec<(u32, V3, Quat)>,
    chars: Vec<(u32, V3, f32)>,
    /// By index (vehicles are only ever added): position, attitude, wheel spin, steering, suspension, camera height.
    vehicles: Vec<VehicleSnap>,
}

type VehicleSnap = (V3, Quat, f32, f32, [f32; 4], f32);

/// What `present` replaced.
pub struct Saved {
    cam_pos: V3,
    cam_q: Quat,
    cam_dir: V3,
    bodies: Vec<(usize, V3, Quat)>,
    chars: Vec<(usize, V3, f32)>,
    vehicles: Vec<(usize, VehicleSnap)>,
}

/// Fixed-step clock for the app: feed real frame time, get how many ticks to run and the blend for drawing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    acc: f32,
}

impl Clock {
    /// Add `real` seconds (already scaled by any time scale); returns the ticks to run now.
    pub fn advance(&mut self, real: f32) -> u32 {
        self.advance_costed(real, 0.0)
    }
    /// `advance` when a tick has lately cost `tick_ms` of real time: at most as many ticks as fit in `CATCHUP_MS`
    /// (always one when one is due); the time of the rest is dropped.
    pub fn advance_costed(&mut self, real: f32, tick_ms: f32) -> u32 {
        let cap = if tick_ms > 0.0 { ((CATCHUP_MS / tick_ms).floor() as u32).clamp(1, MAX_TICKS) } else { MAX_TICKS };
        self.acc += real.clamp(0.0, 0.25);
        let n = (self.acc / TICK).floor() as u32;
        if n > cap {
            self.acc = self.acc.rem_euclid(TICK);
            return cap;
        }
        self.acc -= n as f32 * TICK;
        n
    }
    /// How far the frame is between the last tick and the next (0..1).
    pub fn alpha(&self) -> f32 {
        (self.acc / TICK).clamp(0.0, 1.0)
    }
}

fn nlerp(a: Quat, b: Quat, t: f32) -> Quat {
    let d = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    let s = if d < 0.0 { -1.0 } else { 1.0 };
    Quat { x: a.x + (b.x * s - a.x) * t, y: a.y + (b.y * s - a.y) * t, z: a.z + (b.z * s - a.z) * t, w: a.w + (b.w * s - a.w) * t }.normalize()
}

fn lerp(a: V3, b: V3, t: f32) -> V3 {
    a + (b - a) * t
}

impl Game {
    /// Called by `step` before it changes anything.
    pub(crate) fn snap(&mut self) {
        let s = self.prev.get_or_insert_with(Snap::default);
        s.cam_pos = self.cam_pos;
        s.bodies.clear();
        s.bodies.extend(self.bodies.iter().map(|b| (b.id, b.pos, b.q)));
        s.chars.clear();
        s.chars.extend(self.chars.iter().map(|c| (c.id, c.pos, c.yaw)));
        s.vehicles.clear();
        s.vehicles.extend(self.vehicles.iter().map(|v| (v.pos, v.q, v.spin, v.steer, v.comp, v.cam_y)));
    }

    /// Write the state `alpha` of the way from the previous tick to the current one into the game, for drawing.
    pub fn present(&mut self, alpha: f32) -> Saved {
        let mut saved = Saved {
            cam_pos: self.cam_pos,
            cam_q: self.cam_q,
            cam_dir: self.cam_dir,
            bodies: Vec::new(),
            chars: Vec::new(),
            vehicles: Vec::new(),
        };
        // the view turns with the latest mouse look, whatever the tick
        let q_new = self.look_q();
        let p_new = match &self.prev {
            Some(s) if (self.cam_pos - s.cam_pos).len() < SNAP_DIST => lerp(s.cam_pos, self.cam_pos, alpha),
            _ => self.cam_pos,
        };
        self.cam_pos = p_new;
        self.cam_q = q_new;
        self.cam_dir = q_new.rot(crate::math::v3(0.0, 0.0, -1.0));
        let Some(s) = self.prev.take() else {
            return saved;
        };
        // bodies and people: matched by id (the lists keep their order between ticks, so try the same slot first)
        let mut j = 0;
        for (i, b) in self.bodies.iter_mut().enumerate() {
            let hit = if s.bodies.get(j).is_some_and(|e| e.0 == b.id) { Some(j) } else { s.bodies.iter().position(|e| e.0 == b.id) };
            if let Some(k) = hit {
                j = k + 1;
                let (_, p, q) = s.bodies[k];
                if (b.pos - p).len() < SNAP_DIST && !b.sleep {
                    saved.bodies.push((i, b.pos, b.q));
                    b.pos = lerp(p, b.pos, alpha);
                    b.q = nlerp(q, b.q, alpha);
                }
            }
        }
        for (i, c) in self.chars.iter_mut().enumerate() {
            if c.ragdoll {
                continue;
            }
            if let Some(&(_, p, yaw)) = s.chars.iter().find(|e| e.0 == c.id) {
                if (c.pos - p).len() < SNAP_DIST {
                    saved.chars.push((i, c.pos, c.yaw));
                    let mut dy = c.yaw - yaw;
                    dy -= (dy / std::f32::consts::TAU).round() * std::f32::consts::TAU;
                    c.pos = lerp(p, c.pos, alpha);
                    c.yaw = yaw + dy * alpha;
                }
            }
        }
        for (i, (v, &(p, q, spin, steer, comp, cam_y))) in self.vehicles.iter_mut().zip(&s.vehicles).enumerate() {
            if (v.pos - p).len() < SNAP_DIST {
                saved.vehicles.push((i, (v.pos, v.q, v.spin, v.steer, v.comp, v.cam_y)));
                let f = |a: f32, b: f32| a + (b - a) * alpha;
                v.pos = lerp(p, v.pos, alpha);
                v.q = nlerp(q, v.q, alpha);
                v.spin = f(spin, v.spin);
                v.steer = f(steer, v.steer);
                v.comp = [0, 1, 2, 3].map(|k| f(comp[k], v.comp[k]));
                v.cam_y = f(cam_y, v.cam_y);
            }
        }
        self.prev = Some(s);
        // driving: the chase camera hangs on the blended vehicle and this frame's look (blending the camera alone made
        // the jeep jump about under it, up to 0.5 m at top speed)
        if let Some(c) = self.vehicle_camera(self.cam_dir) {
            self.cam_pos = c;
        }
        saved
    }

    /// Put back the tick state `present` replaced.
    pub fn restore(&mut self, s: Saved) {
        self.cam_pos = s.cam_pos;
        self.cam_q = s.cam_q;
        self.cam_dir = s.cam_dir;
        for (i, p, q) in s.bodies {
            if let Some(b) = self.bodies.get_mut(i) {
                b.pos = p;
                b.q = q;
            }
        }
        for (i, p, y) in s.chars {
            if let Some(c) = self.chars.get_mut(i) {
                c.pos = p;
                c.yaw = y;
            }
        }
        for (i, (p, q, spin, steer, comp, cam_y)) in s.vehicles {
            if let Some(v) = self.vehicles.get_mut(i) {
                (v.pos, v.q, v.spin, v.steer, v.comp, v.cam_y) = (p, q, spin, steer, comp, cam_y);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_runs_whole_ticks_and_caps() {
        let mut c = Clock::default();
        assert_eq!(c.advance(TICK * 0.5), 0);
        assert!((c.alpha() - 0.5).abs() < 1e-4);
        assert_eq!(c.advance(TICK * 0.6), 1);
        assert!((c.alpha() - 0.1).abs() < 1e-3);
        assert_eq!(c.advance(1.0), MAX_TICKS);
        assert!(c.alpha() < 1.0);
        // 144 Hz for one second: 60 ticks
        let mut c = Clock::default();
        let n: u32 = (0..144).map(|_| c.advance(1.0 / 144.0)).sum();
        assert!((59..=61).contains(&n), "{n}");
        // expensive ticks: one a frame, the rest dropped
        let mut c = Clock::default();
        assert_eq!(c.advance_costed(0.1, 20.0), 1);
        assert_eq!(c.advance_costed(0.1, 5.0), MAX_TICKS);
    }

    #[test]
    fn present_then_restore_leaves_the_tick_state() {
        let mut g = Game::new(1);
        g.start(true);
        for _ in 0..30 {
            g.step(TICK);
        }
        g.key_down(crate::game::Key::W);
        for _ in 0..10 {
            g.step(TICK);
        }
        let (h, cam) = (g.state_hash(), g.cam_pos);
        let s = g.present(0.5);
        assert!((g.cam_pos - cam).len() > 1e-4, "camera blended back toward the previous tick");
        g.restore(s);
        assert_eq!(g.state_hash(), h);
        assert_eq!(g.cam_pos, cam);
    }
}
