//! Carrying: what rides in or on a moving body moves with it.
//!
//! A crate dragged by hand (or, later, a truck bed) moves faster than its contents' contacts can follow: loose pieces
//! inside lag, sink into its walls and spill, and fluid tunnels through. So the contents are held to their carrier
//! for as long as it carries them — a dynamic pin, worked out fresh each frame from where things are, with no state:
//!
//! - a **carrier** is any loose body that moved this frame while staying upright (`UPRIGHT`): tipped further, it is
//!   pouring, and its contents go their own way under the ordinary rules;
//! - a **rider** is a loose body whose centre, or a fluid particle that, sits in the carrier's **cup**: over one of
//!   its own columns (a cell of the carrier below it) and no higher than `ABOVE` over its top — inside a crate, in a
//!   crucible, on a board;
//! - a rider keeps the pose it had relative to its carrier at the start of the frame and takes the carrier's
//!   velocity at its point, so it neither lags nor gets kicked out by the walls.
//!
//! Nothing is lashed for good: a carrier that stops lets its riders go back to plain physics, a tipped one pours.

use crate::game::Game;
use crate::math::{Quat, V3};
use crate::world::VS;

/// A carrier carries only while its up axis is within this many degrees of the world's (cosine).
const UPRIGHT: f32 = 0.77; // ~40°
/// How far over a carrier's top (m) something may sit and still ride (a board's load, a heaped crate).
const ABOVE: f32 = 0.2;
/// Least motion (m or rad per frame) that counts as moving.
const MOVED: f32 = 2e-4;

/// A body's pose at the start of the frame.
#[derive(Clone, Copy)]
pub struct Pose {
    pub id: u32,
    pub pos: V3,
    pub q: Quat,
    pub c: V3,
}

impl Pose {
    fn to_grid(&self, p: V3) -> V3 {
        self.q.conj().rot(p - self.pos) + self.c
    }
}

impl Game {
    /// Note every awake body's pose before anything moves this frame.
    pub(crate) fn carry_begin(&mut self) {
        self.carry_prev.clear();
        for b in &self.bodies {
            if !b.sleep {
                self.carry_prev.push(Pose { id: b.id, pos: b.pos, q: b.q, c: b.c });
            }
        }
    }

    /// Move what rides each carrier along with it (after the bodies have stepped, before the fluid does).
    pub(crate) fn carry_apply(&mut self, dt: f32) {
        if self.carry_prev.is_empty() || dt <= 0.0 {
            return;
        }
        let prev = std::mem::take(&mut self.carry_prev);
        let held = self.held.as_ref().map(|h| h.body);
        // carriers: moved this frame, upright at the start of it, still here
        let mut carriers: Vec<(usize, Pose)> = Vec::new();
        for p0 in &prev {
            let Some(bi) = self.bodies.iter().position(|b| b.id == p0.id) else { continue };
            let b = &self.bodies[bi];
            let moved = b.pos.dist(p0.pos) > MOVED || b.q.mul(p0.q.conj()).w.abs() < 1.0 - MOVED * MOVED;
            if moved && p0.q.rot(V3::Y).y >= UPRIGHT && b.grid_len() > 1 {
                carriers.push((bi, *p0));
            }
        }
        if carriers.is_empty() {
            self.carry_prev = prev;
            return;
        }
        // the largest carrier first: a crate on a truck bed rides the bed, not the other way round
        carriers.sort_by(|a, b| self.bodies[b.0].m.partial_cmp(&self.bodies[a.0].m).unwrap_or(std::cmp::Ordering::Equal));
        let mut taken: Vec<u32> = Vec::new();
        for &(ci, p0) in &carriers {
            let (cid, cm, cw, ch, cd, crad) = {
                let c = &self.bodies[ci];
                (c.id, c.m, c.w, c.h, c.d, c.rad)
            };
            if taken.contains(&cid) {
                continue;
            }
            let (pos1, q1) = (self.bodies[ci].pos, self.bodies[ci].q);
            let carrier = &self.bodies[ci];
            // is world point `p` (at the start of the frame) in this carrier's cup?
            let in_cup = |p: V3| -> bool {
                if p.dist_sq(p0.pos) > (crad + ABOVE + 0.1) * (crad + ABOVE + 0.1) {
                    return false;
                }
                let l = p0.to_grid(p);
                let (ix, iz) = ((l.x / VS).floor() as i32, (l.z / VS).floor() as i32);
                let iy = (l.y / VS).floor() as i32;
                if ix < 0 || iz < 0 || ix >= cw || iz >= cd || iy < 1 || l.y > ch as f32 * VS + ABOVE {
                    return false;
                }
                if carrier.get(ix, iy, iz) != 0 {
                    return false;
                }
                (0..iy.min(ch)).any(|y| carrier.get(ix, y, iz) != 0)
            };
            // carry a start-of-frame world point to where the carrier has taken it, and the speed it moves at there
            let wv = self.bodies[ci].wv;
            let v1 = self.bodies[ci].v;
            let follow = |p: V3| -> (V3, V3) {
                let g = p0.to_grid(p);
                let np = q1.rot(g - p0.c) + pos1;
                (np, v1 + wv.cross(np - pos1))
            };
            let dq = q1.mul(p0.q.conj());
            // riding bodies
            let mut moves: Vec<(usize, V3, Quat, V3)> = Vec::new();
            for (ri, r) in self.bodies.iter().enumerate() {
                if ri == ci || Some(r.id) == held || r.m > cm * 2.0 || taken.contains(&r.id) {
                    continue;
                }
                // where it was at the start of the frame (a sleeping one has not moved)
                let (rp, rq) = prev.iter().find(|p| p.id == r.id).map_or((r.pos, r.q), |p| (p.pos, p.q));
                if !in_cup(rp) {
                    continue;
                }
                let (np, nv) = follow(rp);
                moves.push((ri, np, dq.mul(rq).normalize(), nv));
            }
            // riding fluid
            for i in 0..self.water.n {
                let p = self.water.p[i];
                if in_cup(p) {
                    // the fluid step still to come moves it by `v·dt`: leave it that short of the carried spot
                    let (np, nv) = follow(p);
                    self.water.p[i] = np - nv * dt;
                    self.water.v[i] = nv;
                }
            }
            for (ri, np, nq, nv) in moves {
                let r = &mut self.bodies[ri];
                r.pos = np;
                r.q = nq;
                r.v = nv;
                r.wv = wv;
                r.sleep = false;
                r.rest = 0;
                taken.push(r.id);
            }
        }
        self.carry_prev = prev;
    }
}
