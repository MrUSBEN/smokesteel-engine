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

/// How foamy (0..1) water going `v` m/s in depth `d` m is: it breaks up where it runs about as fast as its own waves
/// (shallow and quick), not where deep water moves along (a lake filling a dip had a white band round it).
fn foam_of(v: f32, d: f32) -> f32 {
    let own = (9.81 * d.max(0.01)).sqrt();
    (v / FOAM_V).clamp(0.0, 1.0) * ((v / own - 0.3) / 0.5).clamp(0.0, 1.0)
}

/// Speed (m/s) at which a column is fully foamy.
const FOAM_V: f32 = 2.5;
/// Thinnest water (m) drawn.
const SHOW: f32 = 0.008;
/// Drawn levels this far (m) from the simulated ones jump instead of easing (a column that filled or emptied).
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
    /// How far apart the beds round it are where they are the land itself (m; 0 on anything built), and how much the sheet follows the ground here (0..1, `drape`).
    rg: f32,
    hug: f32,
}

/// One body of water: levels close, or the same floor under them (a surging flood is steep but continuous; only
/// water on a roof beside water on the ground splits).
fn same_body(a: &Col, b: &Col) -> bool {
    // (water lying on the land runs down it unbroken, however steep)
    (a.hug > 0.4 && b.hug > 0.4) || (a.lv - b.lv).abs() < SPLIT || (a.fl - b.fl).abs() < SPLIT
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
                Col { lv: shown(op, oc), d: op.d[oc], foam: foam_of(op.speed[oc], op.d[oc]), vx, vz, cd: code(op.kind[oc], op.e[oc]), fl: shown(op, oc) - op.d[oc], rg: 0.0, hug: 0.0 }
            })
        });
        c[q] = (w, col);
    }
    let mut beds = (f32::MAX, f32::MIN);
    let mut land = true;
    for (a, b) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        if let Some((op, oc)) = cols.column_at(ox + (i0 + a + 0.5) * s, oz + (j0 + b + 0.5) * s) {
            if op.bed[oc] < smokesteel_core::columns::WALL {
                beds = (beds.0.min(op.bed[oc]), beds.1.max(op.bed[oc]));
                land &= op.land[oc];
            }
        }
    }
    // the level that weighs most leads; wet columns far off it are left out
    let lead = c.iter().filter_map(|(w, k)| k.map(|k| (*w, k))).max_by(|a, b| a.0.total_cmp(&b.0))?.1;
    let (mut sum, mut wsum) = (Col { lv: 0.0, d: 0.0, foam: 0.0, vx: 0.0, vz: 0.0, cd: lead.cd, fl: 0.0, rg: 0.0, hug: 0.0 }, 0.0f32);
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
    Some(Col { lv: sum.lv / wsum, d: sum.d / wsum * share * share, foam: sum.foam / wsum, vx: sum.vx / wsum, vz: sum.vz / wsum, cd: lead.cd, fl: sum.fl / wsum, rg: if land { (beds.1 - beds.0).max(0.0) } else { 0.0 }, hug: 0.0 })
}

/// Water running thinly down sloping ground lies on that ground, whose height here is `gh`: between columns a metre
/// apart the straight line cut in and out of a crater's side (saw-teeth, and pages of water standing in the air). Deep
/// or level water, and water on something built, keeps its own level.
fn drape(mut c: Col, gh: f32) -> Col {
    if (gh - c.fl).abs() < 0.5 + c.rg {
        c.hug = ((c.rg / c.d.max(0.06) - 0.5) / 1.2).clamp(0.0, 1.0);
        c.lv += (gh + c.d.max(0.02) - c.lv) * c.hug;
    }
    c
}

/// Ground height at every vertex of the sheet over page `pg` at spacing `h`, for `page_mesh`.
pub fn ground_of(pg: &Page, h: f32, t: &smokesteel_core::terrain::Terrain) -> Vec<f32> {
    let n = (16.0 / h).round() as usize;
    let h = 16.0 / n as f32;
    let (ox, oz) = pg.origin();
    (0..(n + 1) * (n + 1)).map(|k| t.height(ox + (k % (n + 1)) as f32 * h, oz + (k / (n + 1)) as f32 * h)).collect()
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
pub fn page_mesh(pg: &Page, shown: &(dyn Fn(&Page, usize) -> f32 + Sync), cols: &Columns, h: f32, h_of: &(dyn Fn((i32, i32)) -> f32 + Sync), ground: Option<&[f32]>) -> MeshData {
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
    let ground = ground.filter(|g| g.len() == nv * nv);
    let at = |i: usize, j: usize| {
        let c = sample(cols, shown, ox + i as f32 * h, oz + j as f32 * h)?;
        Some(ground.map_or(c, |g| drape(c, g[i + nv * j])))
    };
    let mut grid: Vec<Option<Col>> = Vec::with_capacity(nv * nv);
    for j in 0..nv {
        for i in 0..nv {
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
                    let q = if along_x { i } else { j };
                    let r = (hc / h).round() as usize;
                    let a = q / r * r;
                    let f = (q - a) as f32 / r as f32;
                    if q == a {
                        at(i, j)
                    } else {
                        let (pa, pb) = if along_x { ((a, j), ((a + r).min(n), j)) } else { ((i, a), (i, (a + r).min(n))) };
                        match (at(pa.0, pa.1), at(pb.0, pb.1)) {
                            (Some(p), Some(q)) => Some(Col { lv: p.lv + (q.lv - p.lv) * f, d: p.d + (q.d - p.d) * f, foam: p.foam + (q.foam - p.foam) * f, vx: p.vx + (q.vx - p.vx) * f, vz: p.vz + (q.vz - p.vz) * f, cd: p.cd, fl: p.fl + (q.fl - p.fl) * f, ..p }),
                            (Some(p), None) | (None, Some(p)) => Some(Col { d: 0.0, ..p }),
                            (None, None) => None,
                        }
                    }
                }
                None => at(i, j),
            };
            grid.push(v);
        }
    }
    if grid.iter().all(|g| g.is_none()) {
        return m;
    }
    // dry vertices beside wet ones, a column's width out: over a floor that goes on the sheet runs out to nothing on it;
    // where the floor ends (a roof's edge, a hole) or a wall stands it goes on level, and what is really under it cuts it
    // in the shader (`sheet_cut`), to the pixel. It used to end where the grid did: saw teeth.
    let mut fill = grid.clone();
    for _ in 0..((pg.s * 0.75 / h).ceil() as usize).clamp(1, 3) {
        let prev = fill.clone();
        for j in 0..nv {
            for i in 0..nv {
                if prev[i + nv * j].is_some() {
                    continue;
                }
                let mut best: Option<Col> = None;
                for (di, dj) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)] {
                    let (a, b) = (i as i32 + di, j as i32 + dj);
                    if a >= 0 && b >= 0 && (a as usize) < nv && (b as usize) < nv {
                        if let Some(c) = prev[a as usize + nv * b as usize] {
                            if best.is_none_or(|bb| c.d > bb.d) {
                                best = Some(c);
                            }
                        }
                    }
                }
                let bed = cols.column_at(ox + i as f32 * h, oz + j as f32 * h).map(|(p, k)| p.bed[k]);
                fill[i + nv * j] = best.map(|c| {
                    let bed = match (ground, bed) {
                        // (on open ground the ground itself: a column is a metre wide and more)
                        (Some(g), Some(b)) if (g[i + nv * j] - b).abs() < 0.5 + c.rg => g[i + nv * j],
                        (_, b) => b.unwrap_or(c.fl),
                    };
                    let on = bed <= c.lv && c.fl - bed < 0.35 + c.rg * 0.5;
                    if on {
                        Col { lv: bed - 0.01, d: 0.0, fl: bed - 0.01, foam: 0.0, vx: 0.0, vz: 0.0, ..c }
                    } else {
                        Col { foam: c.foam * 0.5, ..c }
                    }
                });
            }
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
                    if let Some(g) = ground.filter(|_| f.hug > 0.0) {
                        f.lv = f.lv.max(g[i + nv * j] + f.d.min(0.3) * f.hug);
                    }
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
            if !q.iter().any(|&v| fill[v].is_some_and(|c| c.d > 0.0)) || q.iter().any(|&v| vid[v] == u32::MAX) {
                continue;
            }
            // two waters over one cell (on a roof and on the ground beside it): each goes on level over all of it, and
            // what is under them cuts them. The fall between is `falls_mesh`.
            let cs = q.map(|v| fill[v].unwrap());
            let lead = cs.iter().fold(cs[0], |a, b| if b.lv > a.lv { *b } else { a });
            if let Some(low) = cs.iter().filter(|c| !same_body(c, &lead)).copied().reduce(|a, b| if b.lv < a.lv { b } else { a }) {
                for body in [lead, low] {
                    let at = m.verts.len() as u32;
                    for (k, &v) in q.iter().enumerate() {
                        let c = if same_body(&cs[k], &body) { cs[k] } else { Col { foam: 0.0, ..body } };
                        let (x, z) = (ox + (v % nv) as f32 * h, oz + (v / nv) as f32 * h);
                        m.verts.push(Vertex { pos: [x, c.lv, z], nrm: [c.foam, c.cd, c.d], col: [c.vx, c.vz, 0.0, 1.0], surf: 0.0 });
                    }
                    m.idx.extend_from_slice(&[at, at + 1, at + 2, at, at + 2, at + 3]);
                }
                continue;
            }
            let [a, b, c, d] = q.map(|v| vid[v]);
            m.idx.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    m
}

/// Seconds of flight between two rows of a falling sheet, and the most rows.
const FALL_ROW_S: f32 = 0.11;
const FALL_ROWS: usize = 28;

/// The falling sheets (`Columns::falls`) as one mesh for `vs_fall` / `fs_fall`. The edges join end to end into one line
/// (an edge that steps from column to column, as round a crater's lip, is drawn smooth), each point of it throws the
/// liquid out the way its edges face, and it falls as thrown things do. A second, thinner sheet goes a little farther out.
///
/// What a vertex carries: `nrm` = the lip's x, seconds since it left, the lip's z (the shader's streaks live in those, so
/// they fall with the liquid and stretch as it speeds up); `col` = the way out (x, z), glow, how far it has broken up into
/// white (0..1); `surf` = how much of the sheet is there (0..1).
pub fn falls_mesh(cols: &Columns) -> MeshData {
    use std::collections::HashMap;
    const G: f32 = 9.81;
    #[derive(Clone, Copy, Default)]
    struct End {
        p: [f32; 2],
        dir: [f32; 2],
        w: f32,
        v: f32,
        top: f32,
        foot: f32,
        q: f32,
        glow: f32,
        n: u32,
        /// The other ends of its edges.
        nb: [f32; 2],
    }
    let mut m = MeshData::default();
    if cols.falls.is_empty() {
        return m;
    }
    // (tops far apart are different edges, one over the other)
    let key = |p: [f32; 2], top: f32| ((p[0] * 4.0).round() as i32, (p[1] * 4.0).round() as i32, (top / 2.5).round() as i32);
    let mut falls: Vec<&smokesteel_core::columns::Fall> = cols.falls.values().collect();
    falls.sort_by(|a, b| (a.a[0], a.a[1], a.b[0]).partial_cmp(&(b.a[0], b.a[1], b.b[0])).unwrap());
    let mut ends: HashMap<(i32, i32, i32), End> = HashMap::new();
    for f in &falls {
        for (p, o) in [(f.a, f.b), (f.b, f.a)] {
            let e = ends.entry(key(p, f.top)).or_default();
            let w = f.q.max(1e-4);
            e.p = p;
            e.dir = [e.dir[0] + f.dir[0] * w, e.dir[1] + f.dir[1] * w];
            e.v += f.v * w;
            e.top += f.top * w;
            e.foot += f.foot * w;
            e.glow += col_glow(f.kind, f.e) * w;
            e.w += w;
            e.q += f.q;
            e.nb = [e.nb[0] + o[0], e.nb[1] + o[1]];
            e.n += 1;
        }
    }
    for e in ends.values_mut() {
        let l = e.dir[0].hypot(e.dir[1]).max(1e-6);
        e.dir = [e.dir[0] / l, e.dir[1] / l];
        (e.v, e.top, e.foot, e.glow) = (e.v / e.w, e.top / e.w, e.foot / e.w, e.glow / e.w);
        if e.n > 1 {
            let k = 1.0 / e.n as f32;
            // toward the middle of its neighbours: steps become a slant
            e.p = [e.p[0] * 0.5 + e.nb[0] * k * 0.5, e.p[1] * 0.5 + e.nb[1] * k * 0.5];
            e.q *= k;
        } else {
            // the end of the line thins out
            e.q = 0.0;
        }
    }
    for f in &falls {
        let (Some(a), Some(b)) = (ends.get(&key(f.a, f.top)), ends.get(&key(f.b, f.top))) else { continue };
        // (a lone edge, both ends thinning to nothing, keeps some of itself)
        let lone = a.n == 1 && b.n == 1;
        for layer in 0..2 {
            let lf = layer as f32;
            let t1 = [a, b].map(|e| ((e.top - e.foot).max(0.1) * 2.0 / G).sqrt());
            let rows = ((t1[0].max(t1[1]) / FALL_ROW_S).ceil() as usize).clamp(4, FALL_ROWS);
            let base = m.verts.len() as u32;
            for r in 0..=rows + 1 {
                for (e, t1) in [(a, t1[0]), (b, t1[1])] {
                    // the first row lies back on the surface it leaves
                    let t = if r == 0 { 0.0 } else { t1 * (r - 1) as f32 / rows as f32 };
                    let back = if r == 0 { -0.45 } else { 0.0 };
                    let v = e.v * (1.0 + 0.35 * lf);
                    let out = back + smokesteel_core::columns::fall_reach(v, t) + 0.12 * lf * (t * 4.0).min(1.0);
                    let y = e.top + 0.015 - 0.5 * G * t * t;
                    let q = if lone { f.q * 0.6 } else { e.q };
                    let fell = e.top - y;
                    let cover = (0.2 + q.sqrt() * 1.5).min(1.0) * (1.0 - 0.35 * (fell / 25.0).min(1.0)) * (1.0 - 0.4 * lf) * (q / 0.004).min(1.0) * if r == 0 { 0.0 } else { 1.0 };
                    let white = (0.15 + fell / 2.5).min(1.0);
                    let (px, pz) = (e.p[0] + lf * 31.7, e.p[1] + lf * 17.3);
                    m.verts.push(Vertex { pos: [e.p[0] + e.dir[0] * out, y, e.p[1] + e.dir[1] * out], nrm: [px, t, pz], col: [e.dir[0], e.dir[1], e.glow, white], surf: cover });
                }
            }
            for r in 0..=rows as u32 {
                let k = base + r * 2;
                m.idx.extend_from_slice(&[k, k + 1, k + 3, k, k + 3, k + 2]);
            }
        }
    }
    m
}
