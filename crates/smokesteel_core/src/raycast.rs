//! Raycasts: DDA through the world grid, then through each loose body's own grid (ray moved into body space).

use crate::game::Game;
use crate::math::{v3, V3};
use crate::world::VS;

/// A ray hit. `body` is the loose body's id (None = world). Cell coords are in that grid.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub body: Option<u32>,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub t: f32,
    /// Face normal in world space.
    pub n: V3,
    /// Face normal in the grid's own axes.
    pub ln: [i32; 3],
}

/// Grid DDA. Returns (cell, t, normal) of the first cell where `sol` is true, within `max` metres.
pub fn dda(o: V3, d: V3, max: f32, mut sol: impl FnMut(i32, i32, i32) -> bool) -> Option<(i32, i32, i32, f32, [i32; 3])> {
    let (mut x, mut y, mut z) = o.cell();
    let sx = if d.x > 0.0 { 1 } else { -1 };
    let sy = if d.y > 0.0 { 1 } else { -1 };
    let sz = if d.z > 0.0 { 1 } else { -1 };
    let tdx = (VS / d.x).abs();
    let tdy = (VS / d.y).abs();
    let tdz = (VS / d.z).abs();
    let bound = |c: i32, s: i32, o: f32, d: f32| -> f32 {
        if d != 0.0 {
            ((if s > 0 { c + 1 } else { c }) as f32 * VS - o) / d
        } else {
            f32::INFINITY
        }
    };
    let mut tx = bound(x, sx, o.x, d.x);
    let mut ty = bound(y, sy, o.y, d.y);
    let mut tz = bound(z, sz, o.z, d.z);
    let mut t = 0.0;
    let mut n = [-sx, 0, 0];
    let lim = (max / VS).ceil() as i32 * 3 + 6;
    for _ in 0..lim {
        if sol(x, y, z) {
            return Some((x, y, z, t, n));
        }
        if tx < ty && tx < tz {
            x += sx;
            t = tx;
            tx += tdx;
            n = [-sx, 0, 0];
        } else if ty < tz {
            y += sy;
            t = ty;
            ty += tdy;
            n = [0, -sy, 0];
        } else {
            z += sz;
            t = tz;
            tz += tdz;
            n = [0, 0, -sz];
        }
        if t > max {
            return None;
        }
    }
    None
}

impl Hit {
    /// Window cell index of a world hit (None: a body, or outside the window: the stored world below or around it).
    pub fn win_cell(&self) -> Option<usize> {
        (self.body.is_none() && crate::world::in_bounds(self.x, self.y, self.z)).then(|| crate::world::idx(self.x, self.y, self.z))
    }
}

impl Game {
    /// Nearest hit against the world and every loose body (except `skip`).
    pub fn raycast(&self, o: V3, d: V3, max: f32, skip: Option<u32>) -> Option<Hit> {
        let mut max = max;
        let mut best = None;
        if let Some((x, y, z, t, n)) = dda(o, d, max, |x, y, z| self.world.solid(x, y, z)) {
            best = Some(Hit { body: None, x, y, z, t, n: v3(n[0] as f32, n[1] as f32, n[2] as f32), ln: n });
            max = t;
        }
        self.raycast_bodies(o, d, max, skip, best)
    }

    /// Loose bodies only, nearer than `max` (and than `best`, the hit so far).
    pub fn raycast_bodies(&self, o: V3, d: V3, max: f32, skip: Option<u32>, best: Option<Hit>) -> Option<Hit> {
        let (mut max, mut best) = (max, best);
        for b in &self.bodies {
            if Some(b.id) == skip {
                continue;
            }
            let p = b.pos - o;
            let tc = p.dot(d);
            let d2 = p.len_sq() - tc * tc;
            if d2 > b.rad * b.rad || tc < -b.rad || tc - b.rad > max {
                continue;
            }
            let lo = b.to_grid(o);
            let ld = b.q.conj().rot(d);
            let (mut t0, mut t1) = (0.0f32, max);
            for (a, l) in [(0, b.w), (1, b.h), (2, b.d)] {
                let (lo_a, dd, hi) = (lo.get(a), ld.get(a), l as f32 * VS);
                if dd.abs() < 1e-9 {
                    if lo_a < 0.0 || lo_a > hi {
                        t0 = 1.0;
                        t1 = 0.0;
                    }
                    continue;
                }
                let (mut ta, mut tb) = ((0.0 - lo_a) / dd, (hi - lo_a) / dd);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if t1 < t0 {
                continue;
            }
            let ts = t0 + 1e-5;
            let p = lo + ld * ts;
            if let Some((x, y, z, t, n)) = dda(p, ld, max - ts, |x, y, z| b.get(x, y, z) != 0) {
                if t + ts < max {
                    max = t + ts;
                    best = Some(Hit { body: Some(b.id), x, y, z, t: max, n: b.q.rot(v3(n[0] as f32, n[1] as f32, n[2] as f32)), ln: n });
                }
            }
        }
        best
    }

    /// Material of the hit cell.
    pub fn cell_mat(&self, h: &Hit) -> u8 {
        match h.body {
            Some(id) => self.body(id).map_or(0, |b| b.get(h.x, h.y, h.z)),
            None => self.world.get(h.x, h.y, h.z),
        }
    }
}
