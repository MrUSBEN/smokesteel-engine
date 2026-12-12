//! Navigation (ENGINE-SPEC `[gaps]`): people find their way round what is in the way, on a world that changes.
//!
//! No baked navmesh: the voxels are the truth. When the straight line to the next route point is blocked, an A*
//! search runs on a 25 cm grid of standable cells (floor within a step of the current height, head room above,
//! one cell of clearance from walls) in a box around the person and the goal, and the path is shortened by line of
//! sight. Paths are re-checked every `REPLAN` seconds and whenever a step would walk into something (a wall built,
//! a hole blasted, a door shut). A person never moves into a cell they cannot stand in.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::game::Game;
use crate::math::{v3, V3};
use crate::world::{World, VS};

/// Grid cell (m), head room (m), the highest step up or down (m) between cells.
const CELL: f32 = 0.25;
const HEAD: f32 = 1.6;
const STEP: f32 = 0.45;
/// Seconds between path checks; nodes an A* search may open at most; margin (m) round the start-goal box.
pub const REPLAN: f32 = 1.5;
const MAX_NODES: usize = 6000;
const MARGIN: f32 = 6.0;

/// Floor height under `p` if a person can stand there: a floor within `STEP` of `p.y` and head room above it.
pub fn stand_at(w: &World, p: V3) -> Option<f32> {
    let (x, z) = ((p.x / VS).floor() as i32, (p.z / VS).floor() as i32);
    let top = ((p.y + STEP) / VS).floor() as i32;
    let bot = ((p.y - STEP) / VS).floor() as i32;
    let mut y = top;
    let floor = loop {
        if y < bot {
            return None;
        }
        if w.solid(x, y, z) {
            break (y + 1) as f32 * VS;
        }
        y -= 1;
    };
    let y0 = ((floor + 0.3) / VS) as i32;
    let y1 = ((floor + HEAD) / VS) as i32;
    if (y0..=y1).step_by(2).any(|yy| w.solid(x, yy, z)) {
        return None;
    }
    Some(floor)
}

/// Standable with clearance: the cell centre and four points 20 cm out.
fn clear_at(w: &World, p: V3) -> Option<f32> {
    let f = stand_at(w, p)?;
    for (dx, dz) in [(0.2, 0.0), (-0.2, 0.0), (0.0, 0.2), (0.0, -0.2)] {
        stand_at(w, v3(p.x + dx, f + 0.05, p.z + dz))?;
    }
    Some(f)
}

/// Walkable straight from `a` to `b` (samples every 20 cm, following the floor).
pub fn line_clear(w: &World, a: V3, b: V3) -> bool {
    let d = v3(b.x - a.x, 0.0, b.z - a.z);
    let l = d.len();
    let n = (l / 0.2).ceil().max(1.0) as i32;
    let mut y = a.y;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let p = v3(a.x + d.x * t, y, a.z + d.z * t);
        match clear_at(w, p) {
            Some(f) => y = f,
            None => return false,
        }
    }
    true
}

/// A* path from `a` to `b` (floor points); returns corner points to walk through (the last is `b`'s cell).
pub fn find_path(w: &World, a: V3, b: V3) -> Option<Vec<V3>> {
    let lo = v3(a.x.min(b.x) - MARGIN, 0.0, a.z.min(b.z) - MARGIN);
    let hi = v3(a.x.max(b.x) + MARGIN, 0.0, a.z.max(b.z) + MARGIN);
    let key = |p: V3| ((p.x / CELL).floor() as i32, (p.z / CELL).floor() as i32);
    let centre = |k: (i32, i32)| ((k.0 as f32 + 0.5) * CELL, (k.1 as f32 + 0.5) * CELL);
    let (ka, kb) = (key(a), key(b));
    // floor heights found so far (None = not standable)
    let mut floor: HashMap<(i32, i32), Option<f32>> = HashMap::new();
    let mut g: HashMap<(i32, i32), f32> = HashMap::new();
    let mut from: HashMap<(i32, i32), (i32, i32)> = HashMap::new();
    let mut open = BinaryHeap::new();
    let h = |k: (i32, i32)| (((k.0 - kb.0) as f32).powi(2) + ((k.1 - kb.1) as f32).powi(2)).sqrt();
    floor.insert(ka, Some(a.y));
    g.insert(ka, 0.0);
    open.push(Reverse(((h(ka) * 1000.0) as u32, ka)));
    let mut opened = 0;
    let mut found = None;
    let mut best = (h(ka), ka);
    while let Some(Reverse((_, k))) = open.pop() {
        if k == kb {
            found = Some(k);
            break;
        }
        opened += 1;
        if opened > MAX_NODES {
            break;
        }
        let gk = g[&k];
        let fk = floor[&k].unwrap();
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let n = (k.0 + dx, k.1 + dz);
            let (cx, cz) = centre(n);
            if cx < lo.x || cz < lo.z || cx > hi.x || cz > hi.z {
                continue;
            }
            let fnb = *floor.entry(n).or_insert_with(|| clear_at(w, v3(cx, fk + 0.05, cz)));
            let Some(fy) = fnb else { continue };
            if (fy - fk).abs() > STEP {
                continue;
            }
            // no cutting corners past a wall
            if dx != 0 && dz != 0 {
                let side = |k2: (i32, i32)| {
                    let (x, z) = centre(k2);
                    clear_at(w, v3(x, fk + 0.05, z)).is_some()
                };
                if !side((k.0 + dx, k.1)) || !side((k.0, k.1 + dz)) {
                    continue;
                }
            }
            let ng = gk + if dx != 0 && dz != 0 { 1.414 } else { 1.0 } + (fy - fk).abs() * 2.0;
            if g.get(&n).is_some_and(|&old| old <= ng) {
                continue;
            }
            g.insert(n, ng);
            from.insert(n, k);
            let hn = h(n);
            if hn < best.0 {
                best = (hn, n);
            }
            open.push(Reverse((((ng + hn) * 1000.0) as u32, n)));
        }
    }
    // no way all the way: get as close as one can (a person waits there rather than walking into the wall)
    let end = found.unwrap_or(best.1);
    if end == ka {
        return None;
    }
    let mut cells = vec![end];
    let mut k = end;
    while let Some(&p) = from.get(&k) {
        cells.push(p);
        k = p;
    }
    cells.reverse();
    let pts: Vec<V3> = cells
        .iter()
        .map(|&c| {
            let (x, z) = centre(c);
            v3(x, floor[&c].unwrap_or(a.y), z)
        })
        .collect();
    // shorten by line of sight
    let mut out = Vec::new();
    let mut cur = a;
    let mut i = 1;
    while i < pts.len() {
        let mut j = pts.len() - 1;
        while j > i && !line_clear(w, cur, pts[j]) {
            j -= 1;
        }
        out.push(pts[j]);
        cur = pts[j];
        i = j + 1;
    }
    Some(out)
}

impl Game {
    /// Before `think`: steer person `ci` round what blocks the straight line to their next route point.
    pub(crate) fn nav_plan(&mut self, ci: usize, dt: f32) {
        let w = &self.world;
        let c = &mut self.chars[ci];
        if c.route.is_empty() || c.frozen || c.threat > 0.0 || c.hold > 0.0 {
            return;
        }
        let goal = c.route[c.wp % c.route.len()].p;
        // reached a detour point: on to the next
        while let Some(&p) = c.path.first() {
            if v3(p.x - c.pos.x, 0.0, p.z - c.pos.z).len() < 0.3 {
                c.path.remove(0);
            } else {
                break;
            }
        }
        c.nav_t -= dt;
        if c.nav_t <= 0.0 || c.nav_goal != c.wp {
            c.nav_t = REPLAN;
            c.nav_goal = c.wp;
            c.path.clear();
            if !line_clear(w, c.pos, goal) {
                if let Some(p) = find_path(w, c.pos, goal) {
                    c.path = p;
                    self.nav_plans += 1;
                }
            }
        }
        c.steer = c.path.first().copied();
    }

    /// After `think`: a step into something solid is taken back (and the path re-planned next step).
    pub(crate) fn nav_check(&mut self, ci: usize, before: V3) {
        let c = &mut self.chars[ci];
        if !c.conscious || v3(c.pos.x - before.x, 0.0, c.pos.z - before.z).len() < 1e-5 {
            return;
        }
        if stand_at(&self.world, v3(c.pos.x, before.y + 0.05, c.pos.z)).is_none() {
            c.pos = v3(before.x, c.pos.y, before.z);
            c.nav_t = 0.0;
            self.nav_blocked += 1;
        }
    }
}
