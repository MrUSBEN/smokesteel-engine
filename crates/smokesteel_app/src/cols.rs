//! Meshes of liquid column pages (core `columns`) for the screen-space water passes (fluid.wgsl `vs_wsurf`).
//!
//! One mesh per page, rebuilt when the page's version changes or its drawn levels are still easing (awake pages,
//! nearest first within a budget). The surface is one continuous sheet: every value a vertex carries (height, depth,
//! foam, flow) belongs to a grid corner and is the mean of the wet columns touching that corner, read across page
//! borders too, so neighbouring quads agree exactly and the shader's waves (scaled by depth and foam) never step at a
//! column edge. Only a real drop (levels more than `STEP` apart) splits it. Drawn levels ease toward the simulated ones
//! (`Shown`), so a surging flood rolls instead of flickering column by column.
//!
//! The vertex normal slot carries foam, look code (kind + glow, as the particles write it) and depth; the colour slot
//! carries the flow velocity (m/s, x and z) for the shader's flow-advected ripples and foam.

use crate::mesh::{MeshData, Vertex};
use smokesteel_core::columns::{col_glow, Columns, Page, FILM};

/// Speed (m/s) at which a column is fully foamy.
const FOAM_V: f32 = 2.5;
/// Thinnest water (m) drawn.
const SHOW: f32 = 0.008;
/// Columns whose levels differ by more than this (m) are not smoothed together: a drop, drawn as a falling sheet.
const STEP: f32 = 0.35;
/// How fast drawn levels follow the simulated ones (1/s).
const EASE: f32 = 7.0;
/// Drawn levels within this (m) of the simulated ones have caught up.
const CAUGHT: f32 = 0.002;

/// The look code the composite reads: kind + 0.99 × glow (the particles' convention, `fluid.wgsl` `code_kind`).
fn code(kind: u8, e: f32) -> f32 {
    kind as f32 + 0.99 * col_glow(kind, e)
}

/// Drawn levels of a page's columns (eased toward the simulation's).
#[derive(Default, Clone)]
pub struct Shown {
    pub lv: Vec<f32>,
}

impl Shown {
    /// Move the drawn levels toward the page's by `dt` seconds; true if they still differ (the mesh must be rebuilt
    /// again next frame). A column that just got wet or dried jumps (no easing up from the bed).
    pub fn ease(&mut self, pg: &Page, dt: f32) -> bool {
        let c = pg.n * pg.n;
        if self.lv.len() != c {
            self.lv = (0..c).map(|k| pg.level(k)).collect();
            return false;
        }
        let k = (dt * EASE).clamp(0.0, 1.0);
        let mut moving = false;
        for (i, l) in self.lv.iter_mut().enumerate() {
            let t = pg.level(i);
            if pg.d[i] <= FILM.max(SHOW) || (t - *l).abs() > STEP * 2.0 {
                *l = t;
                continue;
            }
            *l += (t - *l) * k;
            if (t - *l).abs() > CAUGHT {
                moving = true;
            }
        }
        moving
    }
}

/// What a corner needs from one column: drawn level, depth, foam, flow (m/s x, z).
#[derive(Clone, Copy)]
struct Col {
    lv: f32,
    d: f32,
    foam: f32,
    vx: f32,
    vz: f32,
}

/// Flow velocity (m/s) through column `c` of `pg`: the mean of its two faces' flows on each axis over the face area.
fn flow(pg: &Page, c: usize) -> (f32, f32) {
    let n = pg.n;
    let (i, j) = (c % n, c / n);
    let a = (pg.d[c] * pg.s).max(0.01);
    let qx = 0.5 * (pg.qx[c] + if i > 0 { pg.qx[c - 1] } else { pg.qx[c] });
    let qz = 0.5 * (pg.qz[c] + if j > 0 { pg.qz[c - n] } else { pg.qz[c] });
    ((qx / a).clamp(-6.0, 6.0), (qz / a).clamp(-6.0, 6.0))
}

/// Surface mesh of one page (global metres); empty if nothing in it is wet. `shown` are its drawn levels; columns past
/// its border are read from `cols` (their simulated levels).
///
/// Each wet column is a quad whose corners are the mean of the wet columns around them within `STEP` of its own
/// level (smooth across a pond or down a gentle run, never a slanted curtain across a roof edge or a crater lip). A dry
/// column beside water whose ground is above the water line gets a quad too: the surface runs on under the bank and
/// the terrain's depth test cuts it, so the shoreline is where the water meets the ground, not the columns' squares.
/// Where water flows over a drop in the ground (a roof edge, a crater wall, a step) a falling sheet is drawn from its
/// level down to what is below, as white water.
pub fn page_mesh(pg: &Page, shown: &Shown, cols: &Columns) -> MeshData {
    let n = pg.n;
    let mut m = MeshData::default();
    // a film thinner than `SHOW` is not drawn (what a flood leaves soaking away showed as speckled patches)
    let wet = |c: usize| pg.d[c] > FILM.max(SHOW);
    if !(0..n * n).any(wet) {
        return m;
    }
    let (ox, oz) = pg.origin();
    let s = pg.s;
    let lv = |c: usize| if shown.lv.len() == n * n { shown.lv[c] } else { pg.level(c) };
    let at = |i: i32, j: i32| (i >= 0 && j >= 0 && i < n as i32 && j < n as i32).then(|| i as usize + n * j as usize);
    // foam of a column: how fast it runs, or how steep the surface is round it
    let foam_of = |c: usize| -> f32 {
        let (i, j) = ((c % n) as i32, (c / n) as i32);
        let mut slope = 0.0f32;
        for (di, dj) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            if let Some(o) = at(i + di, j + dj) {
                let dl = (lv(o) - lv(c)).abs();
                if wet(o) && dl < STEP {
                    slope = slope.max(dl / s);
                }
            }
        }
        ((pg.speed[c] / FOAM_V).max((slope - 0.35) / 0.6)).clamp(0.0, 1.0)
    };
    // column (i, j) of this page's grid, also past its border (then read from whatever page holds that point)
    let col = |i: i32, j: i32| -> Option<Col> {
        if let Some(c) = at(i, j) {
            if !wet(c) {
                return None;
            }
            let (vx, vz) = flow(pg, c);
            return Some(Col { lv: lv(c), d: pg.d[c], foam: foam_of(c), vx, vz });
        }
        let (x, z) = (ox + (i as f32 + 0.5) * s, oz + (j as f32 + 0.5) * s);
        let (op, oc) = cols.column_at(x, z)?;
        if op.d[oc] <= FILM.max(SHOW) {
            return None;
        }
        let (vx, vz) = flow(op, oc);
        Some(Col { lv: op.level(oc), d: op.d[oc], foam: (op.speed[oc] / FOAM_V).clamp(0.0, 1.0), vx, vz })
    };
    // corner (a, b) seen from a column at level `own`: the mean of the wet columns touching it within `STEP`
    let corner = |a: usize, b: usize, own: f32| -> Option<Col> {
        let mut sum = Col { lv: 0.0, d: 0.0, foam: 0.0, vx: 0.0, vz: 0.0 };
        let mut cnt = 0.0f32;
        for (x, z) in [(a as i32 - 1, b as i32 - 1), (a as i32, b as i32 - 1), (a as i32 - 1, b as i32), (a as i32, b as i32)] {
            if let Some(k) = col(x, z) {
                if (k.lv - own).abs() < STEP {
                    sum.lv += k.lv;
                    sum.d += k.d;
                    sum.foam += k.foam;
                    sum.vx += k.vx;
                    sum.vz += k.vz;
                    cnt += 1.0;
                }
            }
        }
        (cnt > 0.0).then(|| Col { lv: sum.lv / cnt, d: sum.d / cnt, foam: sum.foam / cnt, vx: sum.vx / cnt, vz: sum.vz / cnt })
    };
    let vert = |m: &mut MeshData, p: [f32; 3], k: &Col, cd: f32| {
        m.verts.push(Vertex { pos: p, nrm: [k.foam, cd, k.d], col: [k.vx, k.vz, 0.0, 1.0], surf: 0.0 });
    };
    let tri = |m: &mut MeshData, b: u32| m.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    for j in 0..n {
        for i in 0..n {
            let c = i + n * j;
            let corners = [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)];
            let pos = |q: usize, y: f32| [ox + corners[q].0 as f32 * s, y, oz + corners[q].1 as f32 * s];
            if wet(c) {
                let own = lv(c);
                let cd = code(pg.kind[c], pg.e[c]);
                let (vx, vz) = flow(pg, c);
                let me = Col { lv: own, d: pg.d[c], foam: foam_of(c), vx, vz };
                let b = m.verts.len() as u32;
                for q in 0..4 {
                    let k = corner(corners[q].0, corners[q].1, own).unwrap_or(me);
                    vert(&mut m, pos(q, k.lv), &k, cd);
                }
                tri(&mut m, b);
                // falls over the edges it flows across: +x / -x / +z / -z faces with flow out and a drop beyond
                for (di, dj, q) in [(1i32, 0i32, pg.qx[c]), (-1, 0, if i > 0 { -pg.qx[c - 1] } else { 0.0 }), (0, 1, pg.qz[c]), (0, -1, if j > 0 { -pg.qz[c - n] } else { 0.0 })] {
                    let Some(o) = at(i as i32 + di, j as i32 + dj) else { continue };
                    let below = if wet(o) { lv(o) } else { pg.bed[o] };
                    if q <= 1e-4 || own - below < STEP || pg.bed[c] - pg.bed[o] < STEP {
                        continue;
                    }
                    // the edge shared with `o`, a little out from it so the sheet hangs clear of the lip
                    let (ex0, ez0, ex1, ez1) = match (di, dj) {
                        (1, 0) => ((i + 1) as f32, j as f32, (i + 1) as f32, (j + 1) as f32),
                        (-1, 0) => (i as f32, j as f32, i as f32, (j + 1) as f32),
                        (0, 1) => (i as f32, (j + 1) as f32, (i + 1) as f32, (j + 1) as f32),
                        _ => (i as f32, j as f32, (i + 1) as f32, j as f32),
                    };
                    let out = (di as f32 * 0.06, dj as f32 * 0.06);
                    let (ax, az, bx, bz) = (ox + ex0 * s + out.0, oz + ez0 * s + out.1, ox + ex1 * s + out.0, oz + ez1 * s + out.1);
                    let fall = Col { lv: own, d: (q / s).clamp(0.02, 0.3), foam: 1.0, vx: 0.0, vz: -3.0 };
                    let b = m.verts.len() as u32;
                    for p in [[ax, own, az], [bx, own, bz], [bx, below, bz], [ax, below, az]] {
                        vert(&mut m, p, &fall, cd);
                    }
                    tri(&mut m, b);
                }
            } else {
                // bank: ground above the water line of a wet neighbour (cut by the terrain where it rises)
                let mut lvl: Option<(f32, usize)> = None;
                for (di, dj) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    if let Some(o) = at(i as i32 + di, j as i32 + dj) {
                        if wet(o) && pg.bed[c] > lv(o) - 0.02 && pg.bed[c] < lv(o) + STEP {
                            lvl = Some((lv(o), o));
                            break;
                        }
                    }
                }
                let Some((l, o)) = lvl else { continue };
                let cd = code(pg.kind[o], pg.e[o]);
                // past the water's edge the corners carry the shore's values (depth fades to nothing: calm at the bank)
                let edge = Col { lv: l, d: 0.0, foam: 0.0, vx: 0.0, vz: 0.0 };
                let b = m.verts.len() as u32;
                for q in 0..4 {
                    let k = corner(corners[q].0, corners[q].1, l).unwrap_or(edge);
                    vert(&mut m, pos(q, k.lv), &k, cd);
                }
                tri(&mut m, b);
            }
        }
    }
    m
}
