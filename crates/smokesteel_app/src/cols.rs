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
/// Drawn levels this far (m) from the simulated ones jump instead of easing (a column that filled or emptied).
const STEP: f32 = 0.35;
/// How fast drawn levels follow the simulated ones (1/s).
const EASE: f32 = 7.0;
/// Tallest level step (m) one sheet cell is drawn across (a surge's front); past it the sheet ends.
const MAX_DROP: f32 = 1.5;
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

/// What a surface point carries: level, depth, foam, flow (m/s x, z), look code.
#[derive(Clone, Copy)]
struct Col {
    lv: f32,
    d: f32,
    foam: f32,
    vx: f32,
    vz: f32,
    cd: f32,
    /// Floor under the water (m): level − depth. Levels over one floor are one body of water, however rough.
    fl: f32,
}

/// One body of water: levels close, or the same floor under them (a surging flood is steep but continuous; only
/// water on a roof beside water on the ground splits).
fn same_body(a: &Col, b: &Col) -> bool {
    (a.lv - b.lv).abs() < SPLIT || (a.fl - b.fl).abs() < SPLIT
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

/// Surface grid spacing (m) for a page whose centre is `d` m from the camera: fine near, coarser away (like the
/// ground's tiles), independent of the simulation's column size.
pub fn spacing(d: f32) -> f32 {
    if d < 48.0 {
        0.5
    } else if d < 120.0 {
        1.0
    } else if d < 260.0 {
        2.0
    } else {
        4.0
    }
}

/// Levels further apart than this (m) are not blended into one surface point (a roof edge, a crater lip): the
/// point takes the level that weighs most, and the quad between the two levels is a steep white sheet.
const SPLIT: f32 = 0.8;

/// The liquid surface at global (x, z): a bilinear blend of the four nearest column centres (across page borders,
/// whatever their size), wet ones only; depth fades with the wet share, so an edge thins to nothing instead of ending
/// in a column's square. `None` where nothing near is wet.
fn sample(cols: &Columns, shown: &(dyn Fn(&Page, usize) -> f32 + Sync), x: f32, z: f32) -> Option<Col> {
    let pg = cols.page_at(x, z)?;
    let (ox, oz) = pg.origin();
    let s = pg.s;
    let (u, v) = ((x - ox) / s - 0.5, (z - oz) / s - 0.5);
    let (i0, j0) = (u.floor(), v.floor());
    let (fu, fv) = (u - i0, v - j0);
    let mut c: [(f32, Option<Col>); 4] = [(0.0, None); 4];
    for (q, (a, b)) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].into_iter().enumerate() {
        let w = (if a > 0.5 { fu } else { 1.0 - fu }) * (if b > 0.5 { fv } else { 1.0 - fv });
        let (cx, cz) = (ox + (i0 + a + 0.5) * s, oz + (j0 + b + 0.5) * s);
        let col = cols.column_at(cx, cz).and_then(|(op, oc)| {
            (op.d[oc] > FILM.max(SHOW)).then(|| {
                let (vx, vz) = flow(op, oc);
                Col { lv: shown(op, oc), d: op.d[oc], foam: (op.speed[oc] / FOAM_V).clamp(0.0, 1.0), vx, vz, cd: code(op.kind[oc], op.e[oc]), fl: shown(op, oc) - op.d[oc] }
            })
        });
        c[q] = (w, col);
    }
    // the level that weighs most leads; wet columns far off it are left out
    let lead = c.iter().filter_map(|(w, k)| k.map(|k| (*w, k))).max_by(|a, b| a.0.total_cmp(&b.0))?.1;
    let (mut sum, mut wsum) = (Col { lv: 0.0, d: 0.0, foam: 0.0, vx: 0.0, vz: 0.0, cd: lead.cd, fl: 0.0 }, 0.0f32);
    for (w, k) in c.iter() {
        if let Some(k) = k {
            if same_body(k, &lead) {
                sum.fl += k.fl * w;
                sum.lv += k.lv * w;
                sum.d += k.d * w;
                sum.foam += k.foam * w;
                sum.vx += k.vx * w;
                sum.vz += k.vz * w;
                wsum += w;
            }
        }
    }
    let wsum = wsum.max(1e-4);
    // depth by the wet share of all four (the edge thins out); the rest averaged over the wet ones
    let share = wsum.min(1.0);
    Some(Col { lv: sum.lv / wsum, d: sum.d / wsum * share * share, foam: sum.foam / wsum, vx: sum.vx / wsum, vz: sum.vz / wsum, cd: lead.cd, fl: sum.fl / wsum })
}

/// Surface mesh of one page (global metres); empty if nothing in or right beside it is wet.
///
/// One continuous sheet (2026-12-17, play-test 5: the old quad per column showed disjointed squares): a regular
/// grid at spacing `h` (by distance, `spacing`) whose heights come from `sample`, a smooth blend over column
/// centres that reads across page borders, so pages of different column sizes and grid spacings meet without steps.
/// Along an edge whose neighbour page is drawn coarser (`h_of`), the in-between vertices sit on the neighbour's
/// edge line (no cracks). Foam comes from speed and from the surface's slope, so water pouring over a drop is a
/// steep white sheet. A grid cell is drawn when any corner is wet; dry corners carry the nearest wet one's level
/// with no depth (the shore fades; where the ground rises the terrain cuts the surface).
pub fn page_mesh(pg: &Page, shown: &(dyn Fn(&Page, usize) -> f32 + Sync), cols: &Columns, h: f32, h_of: &(dyn Fn((i32, i32)) -> f32 + Sync)) -> MeshData {
    let mut m = MeshData::default();
    // nothing wet in the page or within a column of it
    if !pg.d.iter().any(|&d| d > FILM.max(SHOW)) {
        return m;
    }
    let (ox, oz) = pg.origin();
    let n = (16.0 / h).round() as usize;
    let h = 16.0 / n as f32;
    let nv = n + 1;
    // neighbour spacing toward -x, +x, -z, +z (coarser than ours: stitch to it)
    let k = pg.key;
    let hn = [h_of((k.0 - 1, k.1)), h_of((k.0 + 1, k.1)), h_of((k.0, k.1 - 1)), h_of((k.0, k.1 + 1))];
    let at = |x: f32, z: f32| sample(cols, shown, x, z);
    let mut grid: Vec<Option<Col>> = Vec::with_capacity(nv * nv);
    for j in 0..nv {
        for i in 0..nv {
            let (x, z) = (ox + i as f32 * h, oz + j as f32 * h);
            // on an edge toward a coarser page: on that page's edge line between its two vertices
            let edge = if i == 0 && hn[0] > h * 1.5 {
                Some((hn[0], false))
            } else if i == n && hn[1] > h * 1.5 {
                Some((hn[1], false))
            } else if j == 0 && hn[2] > h * 1.5 {
                Some((hn[2], true))
            } else if j == n && hn[3] > h * 1.5 {
                Some((hn[3], true))
            } else {
                None
            };
            let v = match edge {
                Some((hc, along_x)) => {
                    let t = if along_x { x - ox } else { z - oz };
                    let a = (t / hc).floor() * hc;
                    let f = (t - a) / hc;
                    if f < 1e-3 {
                        at(x, z)
                    } else {
                        let (pa, pb) = if along_x { ((ox + a, z), (ox + a + hc, z)) } else { ((x, oz + a), (x, oz + a + hc)) };
                        match (at(pa.0, pa.1), at(pb.0, pb.1)) {
                            (Some(p), Some(q)) => Some(Col { lv: p.lv + (q.lv - p.lv) * f, d: p.d + (q.d - p.d) * f, foam: p.foam + (q.foam - p.foam) * f, vx: p.vx + (q.vx - p.vx) * f, vz: p.vz + (q.vz - p.vz) * f, cd: p.cd, fl: p.fl + (q.fl - p.fl) * f }),
                            (Some(p), None) | (None, Some(p)) => Some(Col { d: 0.0, ..p }),
                            (None, None) => None,
                        }
                    }
                }
                None => at(x, z),
            };
            grid.push(v);
        }
    }
    if grid.iter().all(|g| g.is_none()) {
        return m;
    }
    // dry vertices beside wet ones: the nearest wet neighbour's level, no depth
    let mut fill = grid.clone();
    for j in 0..nv {
        for i in 0..nv {
            if grid[i + nv * j].is_some() {
                continue;
            }
            let mut best: Option<Col> = None;
            for (di, dj) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)] {
                let (a, b) = (i as i32 + di, j as i32 + dj);
                if a >= 0 && b >= 0 && (a as usize) < nv && (b as usize) < nv {
                    if let Some(c) = grid[a as usize + nv * b as usize] {
                        if best.is_none_or(|bb| c.d > bb.d) {
                            best = Some(c);
                        }
                    }
                }
            }
            // (against a wall the water keeps its depth: the sheet thins out only where it runs over open ground)
            let wall = best.is_some_and(|c| cols.column_at(ox + i as f32 * h, oz + j as f32 * h).is_some_and(|(p, k)| p.bed[k] > c.lv));
            fill[i + nv * j] = best.map(|c| Col { d: if wall { c.d } else { 0.0 }, foam: 0.0, vx: 0.0, vz: 0.0, ..c });
        }
    }
    // two smoothing passes over inner vertices (borders stay exact, so neighbouring pages still meet): a surging
    // inflow's column-to-column jumps showed as crumpled shards; smoothed it rolls
    for _ in 0..3 {
        let prev = fill.clone();
        for j in 1..n {
            for i in 1..n {
                let Some(c) = prev[i + nv * j] else { continue };
                let (mut sum, mut cnt) = (c.lv * 2.0, 2.0f32);
                for (a, b) in [(i + 1, j), (i - 1, j), (i, j + 1), (i, j - 1)] {
                    if let Some(o) = prev[a + nv * b] {
                        if same_body(&o, &c) {
                            // a steep neighbour (surge front) pulls harder: the shard flattens into a rolling slope
                            let w = 1.0 + ((o.lv - c.lv).abs() / h - 0.5).clamp(0.0, 2.0);
                            sum += o.lv * w;
                            cnt += w;
                        }
                    }
                }
                if let Some(f) = fill[i + nv * j].as_mut() {
                    f.lv = sum / cnt;
                }
            }
        }
    }
    // vertices (slope foam from the neighbours' levels)
    let mut vid = vec![u32::MAX; nv * nv];
    for j in 0..nv {
        for i in 0..nv {
            let Some(c) = fill[i + nv * j] else { continue };
            let lvl = |a: usize, b: usize| fill[a + nv * b].map_or(c.lv, |q| q.lv);
            let sx = (lvl((i + 1).min(n), j) - lvl(i.saturating_sub(1), j)).abs() / (2.0 * h);
            let sz = (lvl(i, (j + 1).min(n)) - lvl(i, j.saturating_sub(1))).abs() / (2.0 * h);
            let foam = c.foam.max(((sx.max(sz) - 0.35) / 0.6).clamp(0.0, 1.0));
            vid[i + nv * j] = m.verts.len() as u32;
            m.verts.push(Vertex { pos: [ox + i as f32 * h, c.lv, oz + j as f32 * h], nrm: [foam, c.cd, c.d], col: [c.vx, c.vz, 0.0, 1.0], surf: 0.0 });
        }
    }
    for j in 0..n {
        for i in 0..n {
            let q = [i + nv * j, i + nv * (j + 1), i + 1 + nv * (j + 1), i + 1 + nv * j];
            // drawn if a corner is truly wet (not only filled)
            if !q.iter().any(|&v| grid[v].is_some_and(|c| c.d > 0.0)) || q.iter().any(|&v| vid[v] == u32::MAX) {
                continue;
            }
            // a cell across a level jump (water on a roof beside water on the ground) is not drawn: a slanted
            // curtain between the two showed as spikes
            // (one body of water — the same floor under rough levels — is never split: a flood surge stays one sheet,
            // steep and foamy, instead of falling apart into squares)
            let cs = q.map(|v| fill[v]);
            // (water running over the drop is a falling curtain, drawn steep and white: skipped, a crater's inflow
            // showed as a white band full of square holes, play-test 7)
            let split = cs.iter().flatten().all(|c| c.foam < 0.25) && cs.iter().flatten().any(|a| cs.iter().flatten().any(|b| !same_body(a, b)));
            // nor across a drop taller than a surge: one quad spanning a crater's edge drew as a flat white wall tens of
            // metres wide (play-test 8); the fall is the spray `falls` throws
            let (lo, hi) = cs.iter().flatten().fold((f32::MAX, f32::MIN), |(lo, hi), c| (lo.min(c.lv), hi.max(c.lv)));
            if split || hi - lo > MAX_DROP {
                continue;
            }
            let [a, b, c, d] = q.map(|v| vid[v]);
            m.idx.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    curtains(pg, shown, cols, &mut m);
    m
}

/// Least flow (m³/s per metre of edge) over a drop that is drawn as a falling curtain, and the least drop (m).
const CURTAIN_Q: f32 = 0.01;
const CURTAIN_DROP: f32 = 1.0;

/// Water running over a drop inside the page (a floor's edge into a stairwell, a roof's edge, a crater's lip) as a
/// falling white curtain on the face between the two columns, from the upper surface down to the lower one, its foot
/// thrown out a little along the flow (play-test 2026-12-18: water falling through a building showed no sheet; the
/// surface itself stops at a drop taller than `MAX_DROP`).
fn curtains(pg: &Page, shown: &(dyn Fn(&Page, usize) -> f32 + Sync), cols: &Columns, m: &mut MeshData) {
    let n = pg.n;
    let s = pg.s;
    let (ox, oz) = pg.origin();
    let k = pg.key;
    // a page border's flows live on the page toward -x / -z of it (`bq`, + out of that page), when both pages have
    // the same columns along it
    let border = |key: (i32, i32), axis: usize, at: usize| -> Option<f32> {
        let p = cols.page_at((key.0 as f32 + 0.5) * 16.0, (key.1 as f32 + 0.5) * 16.0)?;
        (p.key == key && p.n == n && p.bq[axis].len() == n).then(|| p.bq[axis][at])
    };
    for c in 0..n * n {
        if pg.d[c] <= FILM.max(SHOW) {
            continue;
        }
        let (i, j) = (c % n, c / n);
        let (cx, cz) = pg.centre(i, j);
        // the four faces: (flow out of c across it, axis x?, face coordinate, + or − along the axis)
        let faces: [Option<(f32, bool, f32, f32)>; 4] = [
            if i + 1 < n { Some(pg.qx[c]) } else { border(k, 0, j) }.map(|q| (q, true, ox + (i + 1) as f32 * s, 1.0)),
            if i > 0 { Some(-pg.qx[c - 1]) } else { border((k.0 - 1, k.1), 0, j).map(|q| -q) }.map(|q| (q, true, ox + i as f32 * s, -1.0)),
            if j + 1 < n { Some(pg.qz[c]) } else { border(k, 1, i) }.map(|q| (q, false, oz + (j + 1) as f32 * s, 1.0)),
            if j > 0 { Some(-pg.qz[c - n]) } else { border((k.0, k.1 - 1), 1, i).map(|q| -q) }.map(|q| (q, false, oz + j as f32 * s, -1.0)),
        ];
        for (q, along_x, at, sign) in faces.into_iter().flatten() {
            if q / s < CURTAIN_Q {
                continue;
            }
            // the column it runs into (this page or the next)
            let (nx, nz) = if along_x { (cx + s * sign, cz) } else { (cx, cz + s * sign) };
            let Some((tp, to)) = cols.column_at(nx, nz) else { continue };
            if pg.bed[c] - tp.bed[to] < CURTAIN_DROP {
                continue;
            }
            let top = shown(pg, c);
            let foot = if tp.d[to] > FILM { shown(tp, to) } else { tp.bed[to] };
            if top - foot < CURTAIN_DROP {
                continue;
            }
            // thrown out by how fast it leaves (m/s over the edge, ~ a quarter second's fall)
            let v = (q / s / pg.d[c].max(0.02)).min(6.0);
            let out = (v * 0.25).min(s * 0.45);
            let cd = code(pg.kind[c], pg.e[c]);
            let (u0, u1) = if along_x { (oz + j as f32 * s, oz + (j + 1) as f32 * s) } else { (ox + i as f32 * s, ox + (i + 1) as f32 * s) };
            let pos = |u: f32, y: f32, o: f32| if along_x { [at + o * sign, y, u] } else { [u, y, at + o * sign] };
            let base = m.verts.len() as u32;
            let thick = (q / s * 2.0).clamp(0.05, 0.4);
            for (u, y, o) in [(u0, top, 0.0), (u1, top, 0.0), (u1, foot, out), (u0, foot, out)] {
                let (vx, vz) = if along_x { (v * sign, 0.0) } else { (0.0, v * sign) };
                m.verts.push(Vertex { pos: pos(u, y, o), nrm: [1.0, cd, thick], col: [vx, vz, 0.0, 1.0], surf: 0.0 });
            }
            m.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}
