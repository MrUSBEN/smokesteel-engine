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
    /// Close in (within `melee_reach` m) they strike with it instead: damage and seconds between blows.
    pub melee_reach: f32,
    pub melee: f32,
    pub melee_interval: f32,
}

pub static PISTOL: NpcWeapon = NpcWeapon { name: "pistol", range: 30.0, interval: 0.8, spread: 0.035, damage: 14.0, react: 0.7, melee_reach: 1.4, melee: 12.0, melee_interval: 1.1 };

/// Looking for cover: spots tried (directions × distances, m), how often (s), and the heights (m over the ground)
/// that must be hidden from the player's eye (kneeling) and may see it (standing, to fire over).
const COVER_DIRS: usize = 16;
const COVER_RADII: [f32; 4] = [2.0, 3.5, 5.0, 7.0];
const COVER_EVERY: f32 = 1.5;
const COVER_LOW: f32 = 0.9;
const COVER_HIGH: f32 = 1.55;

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
        // the player within reach: a blow with the weapon instead of a shot
        let reach = v3(self.pl.p.x - c.pos.x, 0.0, self.pl.p.z - c.pos.z).len();
        if reach < wp.melee_reach && (self.pl.p.y - c.pos.y).abs() < 1.2 {
            c.cover = None;
            if c.shot_t <= 0.0 && facing.dot(flat) > 0.6 && self.pl_down <= 0.0 {
                c.shot_t = wp.melee_interval;
                self.npc_strikes += 1;
                let from = c.pos + v3(0.0, 1.2, 0.0);
                self.hurt_player(wp.melee, from);
                // knocked back a step
                let push = v3(flat.x, 0.0, flat.z) * 3.0;
                self.pl.v += push + v3(0.0, 1.0, 0.0);
                self.fx.noise(0.06, crate::fx::Filter::Low, 300.0, 0.5);
            }
            return;
        }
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
        self.tracers.push(Tracer { a: muzzle, b: end, t: crate::game::TRACER_S, ap: false });
        self.fx.muzzle_flash(muzzle, d, 1.0);
        self.fx.gun(false);
        self.npc_shots += 1;
        if hit {
            self.npc_hits += 1;
            self.hurt_player(wp.damage, muzzle);
        } else if wall < 80.0 {
            let at = self.raycast(muzzle, d, 80.0, None);
            let m = at.as_ref().map_or(0, |h| self.cell_mat(h));
            self.fx.feedback(crate::feedback::Act::Shoot, if m == 0 { crate::material::id::CONCRETE } else { m }, end, -d, 1.0);
        }
    }

    /// Armed people caught in the open look for cover: the nearest spot within reach (a clear run there) that hides
    /// them from the player's eye kneeling and, if one does, lets them fire over it standing.
    pub(crate) fn npc_cover(&mut self, ci: usize, dt: f32) {
        let c = &self.chars[ci];
        if c.def().weapon.is_none() || !c.conscious || c.downed || c.threat <= 0.0 {
            if c.cover.is_some() || c.threat <= 0.0 {
                self.chars[ci].cover = None;
            }
            return;
        }
        let c = &mut self.chars[ci];
        c.cover_t -= dt;
        if c.cover_t > 0.0 {
            return;
        }
        c.cover_t = COVER_EVERY;
        let (pos, eye) = (c.pos, self.pl.p + v3(0.0, self.pl.h * 0.92, 0.0));
        let hidden = |g: &Game, q: V3, h: f32| {
            let t = q + v3(0.0, h, 0.0) - eye;
            let d = t.len();
            g.raycast(eye, t * (1.0 / d), d - 0.3, None).is_some()
        };
        // still hidden where they are (or where they are going): keep it
        if let Some(cv) = self.chars[ci].cover {
            if hidden(self, cv, COVER_LOW) {
                return;
            }
        } else if hidden(self, pos, COVER_LOW) {
            return;
        }
        let mut best: Option<(f32, V3)> = None;
        for &r in &COVER_RADII {
            for k in 0..COVER_DIRS {
                let a = k as f32 / COVER_DIRS as f32 * std::f32::consts::TAU;
                let q = pos + v3(a.sin() * r, 0.0, a.cos() * r);
                let gy = self.ground_y(q + v3(0.0, 0.5, 0.0));
                if (gy - pos.y).abs() > 0.5 {
                    continue;
                }
                let q = v3(q.x, gy, q.z);
                // a clear run there (at the knee and the chest) and standing room
                let run = q - pos;
                let rl = run.len();
                let rd = run * (1.0 / rl);
                if self.raycast(pos + v3(0.0, 0.5, 0.0), rd, rl, None).is_some() || self.raycast(pos + v3(0.0, 1.3, 0.0), rd, rl, None).is_some() {
                    continue;
                }
                if self.world.solid((q.x / crate::world::VS).floor() as i32, ((q.y + 1.0) / crate::world::VS).floor() as i32, (q.z / crate::world::VS).floor() as i32) {
                    continue;
                }
                if !hidden(self, q, COVER_LOW) {
                    continue;
                }
                // a spot to fire over beats one that only hides
                let score = r + if hidden(self, q, COVER_HIGH) { 4.0 } else { 0.0 };
                if best.is_none_or(|b| score < b.0) {
                    best = Some((score, q));
                }
            }
            if best.is_some_and(|b| b.0 < 8.0) {
                break;
            }
        }
        self.chars[ci].cover = best.map(|b| b.1);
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
