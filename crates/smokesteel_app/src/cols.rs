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
pub fn page_mesh(pg: &Page) -> MeshData {
    let n = pg.n;
    let mut m = MeshData::default();
    let wet = |c: usize| pg.d[c] > FILM;
    if !(0..n * n).any(wet) {
        return m;
    }
    let (ox, oz) = pg.origin();
    for j in 0..n {
        for i in 0..n {
            let c = i + n * j;
            if !wet(c) {
                continue;
            }
            let foam = (pg.speed[c] / FOAM_V).clamp(0.0, 1.0);
            let cd = code(pg.kind[c], pg.e[c]);
            let b = m.verts.len() as u32;
            // corner heights shared with the neighbours (`Page::corners`: edges thin out on flat ground)
            let ys = pg.corners(c);
            for (q, (a, bb)) in [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)].into_iter().enumerate() {
                let y = ys[q];
                m.verts.push(Vertex {
                    pos: [ox + a as f32 * pg.s, y, oz + bb as f32 * pg.s],
                    nrm: [foam, cd, pg.d[c]],
                    col: [1.0; 4],
                    surf: 0.0,
                });
            }
            m.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
    }
    m
}
