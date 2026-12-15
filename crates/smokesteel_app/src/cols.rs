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

/// The look code the composite reads: kind + 0.99 × glow (the particles' convention, `fluid.wgsl` `code_kind`).
fn code(kind: u8, e: f32) -> f32 {
    kind as f32 + 0.99 * col_glow(kind, e)
}

/// Surface mesh of one page (global metres); empty if nothing in it is wet.
///
/// Corner heights are the mean level of the wet columns around each corner, and every dry column beside a wet one
/// gets a quad at that level too: the surface runs on over the bank and the terrain's depth test cuts it, so the
/// shoreline is where the water meets the ground (a curve), not the 1 m squares of the columns. A steep quad (water
/// running off a roof edge or down a crater wall) is drawn as white water.
pub fn page_mesh(pg: &Page) -> MeshData {
    let n = pg.n;
    let mut m = MeshData::default();
    let wet = |c: usize| pg.d[c] > FILM;
    if !(0..n * n).any(wet) {
        return m;
    }
    let (ox, oz) = pg.origin();
    // level at each lattice corner from the wet columns touching it (None: no wet column there)
    let vn = n + 1;
    let mut lv: Vec<Option<f32>> = vec![None; vn * vn];
    for b in 0..vn {
        for a in 0..vn {
            let (mut sum, mut cnt) = (0.0f32, 0.0f32);
            for (x, z) in [(a as i32 - 1, b as i32 - 1), (a as i32, b as i32 - 1), (a as i32 - 1, b as i32), (a as i32, b as i32)] {
                if x < 0 || z < 0 || x >= n as i32 || z >= n as i32 {
                    continue;
                }
                let k = x as usize + n * z as usize;
                if wet(k) {
                    sum += pg.level(k);
                    cnt += 1.0;
                }
            }
            if cnt > 0.0 {
                lv[a + vn * b] = Some(sum / cnt);
            }
        }
    }
    for j in 0..n {
        for i in 0..n {
            let c = i + n * j;
            let corners = [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)];
            let hs: Vec<Option<f32>> = corners.iter().map(|&(a, b)| lv[a + vn * b]).collect();
            // a wet column, or a dry one with water at a corner (the bank strip)
            let any: Vec<f32> = hs.iter().flatten().copied().collect();
            if any.is_empty() {
                continue;
            }
            let fill = any.iter().sum::<f32>() / any.len() as f32;
            let ys: [f32; 4] = [0, 1, 2, 3].map(|q| hs[q].unwrap_or(fill));
            // the look of the nearest wet column (this one, else a wet neighbour)
            let src = if wet(c) {
                c
            } else {
                let mut best = c;
                for (dx, dz) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)] {
                    let (x, z) = (i as i32 + dx, j as i32 + dz);
                    if x >= 0 && z >= 0 && x < n as i32 && z < n as i32 && wet(x as usize + n * z as usize) {
                        best = x as usize + n * z as usize;
                        break;
                    }
                }
                best
            };
            let slope = (ys.iter().cloned().fold(f32::MIN, f32::max) - ys.iter().cloned().fold(f32::MAX, f32::min)) / pg.s;
            let foam = ((pg.speed[src] / FOAM_V).max((slope - 0.35) / 0.6)).clamp(0.0, 1.0);
            let cd = code(pg.kind[src], pg.e[src]);
            let depth = if wet(c) { pg.d[c] } else { 0.0 };
            let b = m.verts.len() as u32;
            for (q, &(a, bb)) in corners.iter().enumerate() {
                m.verts.push(Vertex {
                    pos: [ox + a as f32 * pg.s, ys[q], oz + bb as f32 * pg.s],
                    nrm: [foam, cd, depth],
                    col: [1.0; 4],
                    surf: 0.0,
                });
            }
            m.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
    }
    m
}
