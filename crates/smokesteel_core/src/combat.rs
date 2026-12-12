//! NPC combat (ENGINE-SPEC `[gaps]`): armed people shoot back, and the player can be hurt.
//!
//! A role may carry a weapon (`NpcWeapon`, a table row). While a threat is fresh and they are aiming (standing or on
//! their knees), they fire at the player's chest once they have had time to react, if they face the player, the
//! player is in range and nothing solid is in the line of fire. Each shot has a random spread; it hits the player
//! (a capsule from the feet to the head) if it passes close enough before hitting the world, and leaves a tracer
//! and sparks either way. Player health regenerates after a few seconds without damage; at zero the player is
//! down for a moment and gets up with half health (what a game does with that is the game's business).

use crate::character::{bone, clip};
use crate::game::{Game, Tracer};
use crate::math::{v3, V3};

pub struct NpcWeapon {
    pub name: &'static str,
    /// Range (m), seconds between shots, spread (radians, one sigma-ish), damage per hit (player health points),
    /// seconds from a fresh threat to the first shot.
    pub range: f32,
    pub interval: f32,
    pub spread: f32,
    pub damage: f32,
    pub react: f32,
}

pub static PISTOL: NpcWeapon = NpcWeapon { name: "pistol", range: 30.0, interval: 0.8, spread: 0.035, damage: 14.0, react: 0.7 };

/// Player health: full, regeneration (per s) and the quiet time (s) before it starts, time down at zero.
pub const PLAYER_HP: f32 = 100.0;
const REGEN: f32 = 6.0;
const REGEN_AFTER: f32 = 4.0;
const DOWN_S: f32 = 3.0;
/// Player capsule radius (m) for being hit.
const HIT_R: f32 = 0.28;

/// Closest distance between the segment `a..a+d*t1` and the segment `p..q`.
fn seg_dist(a: V3, d: V3, t1: f32, p: V3, q: V3) -> (f32, f32) {
    let u = q - p;
    let w0 = a - p;
    let (aa, bb, cc, dd, ee) = (d.dot(d), d.dot(u), u.dot(u), d.dot(w0), u.dot(w0));
    let den = aa * cc - bb * bb;
    let (mut s, mut t) = if den.abs() > 1e-6 { ((bb * ee - cc * dd) / den, (aa * ee - bb * dd) / den) } else { (0.0, ee / cc.max(1e-6)) };
    s = s.clamp(0.0, t1);
    t = t.clamp(0.0, 1.0);
    let c1 = a + d * s;
    let c2 = p + u * t;
    (c1.dist(c2), s)
}

impl Game {
    /// Player hurt by `amount` from direction `from` (the shooter).
    pub fn hurt_player(&mut self, amount: f32, from: V3) {
        if self.pl_down > 0.0 || self.god {
            return;
        }
        self.pl_hp = (self.pl_hp - amount).max(0.0);
        self.pl_hurt_t = 0.0;
        self.pl_hit_dir = (from - self.pl.p).norm();
        self.trauma = (self.trauma + 0.25).min(1.0);
        let p = self.pl.p;
        if self.pl_hp <= 0.0 {
            self.pl_down = DOWN_S;
            self.events.log(self.now, "People", "player down", p, || "the player went down".to_string());
        } else {
            self.events.log(self.now, "People", "player hit", p, || format!("the player was hit ({amount:.0})"));
        }
    }

    /// Player health over time: regeneration after a quiet spell; getting up after going down.
    pub(crate) fn player_health_step(&mut self, dt: f32) {
        self.pl_hurt_t += dt;
        if self.pl_down > 0.0 {
            self.pl_down -= dt;
            if self.pl_down <= 0.0 {
                self.pl_hp = PLAYER_HP * 0.5;
            }
            return;
        }
        if self.pl_hurt_t > REGEN_AFTER {
            self.pl_hp = (self.pl_hp + REGEN * dt).min(PLAYER_HP);
        }
    }

    /// Armed people with a fresh threat shoot at the player (after `update_chars`' think).
    pub(crate) fn npc_fire(&mut self, ci: usize, dt: f32) {
        let c = &self.chars[ci];
        let Some(wp) = c.def().weapon else { return };
        if !c.conscious || c.threat <= 0.0 || !(c.clip == clip::AIM || c.clip == clip::KNEEL_AIM) {
            self.chars[ci].shot_t = wp.react;
            return;
        }
        // the gun hand must still be there
        let hand = &c.parts[bone::FARM_R];
        if hand.free || hand.n == 0 {
            return;
        }
        let muzzle = hand.to_world(hand.com) + v3(0.0, 0.05, 0.0);
        let chest = self.pl.p + v3(0.0, self.pl.h * 0.72, 0.0);
        let to = chest - muzzle;
        let dist = to.len();
        let facing = v3(c.yaw.sin(), 0.0, c.yaw.cos());
        let flat = v3(to.x, 0.0, to.z).norm();
        let c = &mut self.chars[ci];
        c.shot_t -= dt;
        if c.shot_t > 0.0 || dist > wp.range || facing.dot(flat) < 0.85 {
            return;
        }
        // hold fire without a clear line (the player behind cover)
        let dir0 = to * (1.0 / dist);
        if self.raycast(muzzle, dir0, dist - 0.3, None).is_some() {
            self.chars[ci].shot_t = 0.25;
            return;
        }
        let r = &mut self.fx.rng;
        let d = (dir0 + v3(r.r(wp.spread), r.r(wp.spread), r.r(wp.spread))).norm();
        let jitter = 0.8 + 0.4 * r.f();
        self.chars[ci].shot_t = wp.interval * jitter;
        let wall = self.raycast(muzzle, d, 80.0, None).map_or(80.0, |h| h.t);
        let (miss, t) = seg_dist(muzzle, d, wall, self.pl.p + v3(0.0, 0.15, 0.0), self.pl.p + v3(0.0, self.pl.h, 0.0));
        let hit = miss < HIT_R && self.pl_down <= 0.0;
        let end = muzzle + d * if hit { t } else { wall };
        self.tracers.push(Tracer { a: muzzle, b: end, t: 0.07, ap: false });
        self.fx.fire(muzzle, 3, 1.2, false);
        self.fx.gun(false);
        self.npc_shots += 1;
        if hit {
            self.npc_hits += 1;
            self.hurt_player(wp.damage, muzzle);
        } else if wall < 80.0 {
            self.fx.fire(end, 3, 1.0, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_distance() {
        let (d, s) = seg_dist(V3::ZERO, v3(1.0, 0.0, 0.0), 10.0, v3(5.0, -1.0, 0.3), v3(5.0, 1.0, 0.3));
        assert!((d - 0.3).abs() < 1e-4 && (s - 5.0).abs() < 1e-4);
        let (d, _) = seg_dist(V3::ZERO, v3(1.0, 0.0, 0.0), 2.0, v3(5.0, -1.0, 0.3), v3(5.0, 1.0, 0.3));
        assert!(d > 2.9, "the shot stops at the wall: {d}");
    }
}
