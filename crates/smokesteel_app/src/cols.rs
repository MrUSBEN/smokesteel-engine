//! Meshes of liquid column pages (core `columns`) for the screen-space water passes (fluid.wgsl `vs_wsurf`).
//!
//! One mesh per page, rebuilt when the page's version changes (awake pages, nearest first within a budget). A wet
//! column is a quad at its surface with `Page::corners` heights (shared with liquid setting into voxels), so the
//! surface is smooth across columns, slopes down a run and thins out at an edge on flat ground. The vertex normal slot carries the look: foam (how fast it runs),
//! look code (kind + glow, as the particles write it) and depth. Shading is the particles' composite: refraction,
//! absorption by thickness, reflection, foam, incandescence.

use crate::mesh::{MeshData, Vertex};
use smokesteel_core::columns::{col_glow, Page, FILM};

/// Speed (m/s) at which a column is fully foamy.
const FOAM_V: f32 = 2.5;
/// Thinnest water (m) drawn.
const SHOW: f32 = 0.008;
/// Columns whose levels differ by more than this (m) are not smoothed together: a drop, drawn as a falling sheet.
const STEP: f32 = 0.35;

/// The look code the composite reads: kind + 0.99 × glow (the particles' convention, `fluid.wgsl` `code_kind`).
fn code(kind: u8, e: f32) -> f32 {
    kind as f32 + 0.99 * col_glow(kind, e)
}

/// Surface mesh of one page (global metres); empty if nothing in it is wet.
///
/// Each wet column is a quad whose corners average the levels of the wet columns around them that lie within `STEP`
/// of its own (smooth across a pond or down a gentle run, never a slanted curtain across a roof edge or a crater
/// lip). A dry column beside water whose ground is above the water line gets a quad too: the surface runs on under
/// the bank and the terrain's depth test cuts it, so the shoreline is where the water meets the ground, not the
/// columns' squares. Where water flows over a drop in the ground (a roof edge, a crater wall, a step) a falling sheet is drawn from
/// its level down to what is below, as white water.
pub fn page_mesh(pg: &Page) -> MeshData {
    let n = pg.n;
    let mut m = MeshData::default();
    // a film thinner than `SHOW` is not drawn (what a flood leaves soaking away showed as speckled patches)
    let wet = |c: usize| pg.d[c] > FILM.max(SHOW);
    if !(0..n * n).any(wet) {
        return m;
    }
    let (ox, oz) = pg.origin();
    let at = |i: i32, j: i32| (i >= 0 && j >= 0 && i < n as i32 && j < n as i32).then(|| i as usize + n * j as usize);
    // level of corner (a, b) seen from a column at level `own`: the mean of the wet columns touching it within `STEP`
    let corner = |a: usize, b: usize, own: f32| -> Option<f32> {
        let (mut sum, mut cnt) = (0.0f32, 0.0f32);
        for (x, z) in [(a as i32 - 1, b as i32 - 1), (a as i32, b as i32 - 1), (a as i32 - 1, b as i32), (a as i32, b as i32)] {
            if let Some(k) = at(x, z) {
                if wet(k) && (pg.level(k) - own).abs() < STEP {
                    sum += pg.level(k);
                    cnt += 1.0;
                }
            }
        }
        (cnt > 0.0).then(|| sum / cnt)
    };
    let quad = |m: &mut MeshData, p: [[f32; 3]; 4], foam: f32, cd: f32, depth: f32| {
        let b = m.verts.len() as u32;
        for q in p {
            m.verts.push(Vertex { pos: q, nrm: [foam, cd, depth], col: [1.0; 4], surf: 0.0 });
        }
        m.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    };
    let s = pg.s;
    for j in 0..n {
        for i in 0..n {
            let c = i + n * j;
            let corners = [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)];
            let pos = |q: usize, y: f32| [ox + corners[q].0 as f32 * s, y, oz + corners[q].1 as f32 * s];
            if wet(c) {
                let own = pg.level(c);
                let ys: [f32; 4] = [0, 1, 2, 3].map(|q| corner(corners[q].0, corners[q].1, own).unwrap_or(own));
                let slope = (ys.iter().cloned().fold(f32::MIN, f32::max) - ys.iter().cloned().fold(f32::MAX, f32::min)) / s;
                let foam = ((pg.speed[c] / FOAM_V).max((slope - 0.35) / 0.6)).clamp(0.0, 1.0);
                let cd = code(pg.kind[c], pg.e[c]);
                quad(&mut m, [pos(0, ys[0]), pos(1, ys[1]), pos(2, ys[2]), pos(3, ys[3])], foam, cd, pg.d[c]);
                // falls over the edges it flows across: +x / -x / +z / -z faces with flow out and a drop beyond
                for (di, dj, q) in [(1i32, 0i32, pg.qx[c]), (-1, 0, if i > 0 { -pg.qx[c - 1] } else { 0.0 }), (0, 1, pg.qz[c]), (0, -1, if j > 0 { -pg.qz[c - n] } else { 0.0 })] {
                    let Some(o) = at(i as i32 + di, j as i32 + dj) else { continue };
                    let below = if wet(o) { pg.level(o) } else { pg.bed[o] };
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
                    let thick = (q / s).clamp(0.02, 0.3);
                    quad(&mut m, [[ax, own, az], [bx, own, bz], [bx, below, bz], [ax, below, az]], 1.0, cd, thick);
                }
            } else {
                // bank: ground above the water line of a wet neighbour (cut by the terrain where it rises)
                let mut lvl: Option<(f32, usize)> = None;
                for (di, dj) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    if let Some(o) = at(i as i32 + di, j as i32 + dj) {
                        if wet(o) && pg.bed[c] > pg.level(o) - 0.02 && pg.bed[c] < pg.level(o) + STEP {
                            lvl = Some((pg.level(o), o));
                            break;
                        }
                    }
                }
                let Some((l, o)) = lvl else { continue };
                let ys: [f32; 4] = [0, 1, 2, 3].map(|q| corner(corners[q].0, corners[q].1, l).unwrap_or(l));
                quad(&mut m, [pos(0, ys[0]), pos(1, ys[1]), pos(2, ys[2]), pos(3, ys[3])], (pg.speed[o] / FOAM_V).clamp(0.0, 1.0), code(pg.kind[o], pg.e[o]), 0.0);
            }
        }
    }
    m
}
