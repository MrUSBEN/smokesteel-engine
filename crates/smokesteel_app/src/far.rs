//! Far terrain for big worlds (ENGINE-SPEC `[bigworld]` detail rings, first version): the ground outside the active
//! window drawn as one heightfield mesh straight from the terrain function, out to the view distance.
//!
//! The grid is a tensor product of one axis list: 0.8 m steps (one render chunk) near its anchor, doubling every
//! time the distance doubles, so it is fine near and coarse far with no T-junction cracks. It has no hole: where the
//! voxel window already has meshed chunks, the shader drops the far surface per pixel (`far_hidden` in voxel.wgsl),
//! so chunks still waiting to be meshed after a move show the far ground instead of a gap. Built on a worker for an
//! anchor near the window and drawn moved; rebuilt when the window has moved `REANCHOR` m from it.

use crate::mesh::{MeshData, Vertex};
use smokesteel_core::material::color_of;
use smokesteel_core::outskirts::Outskirts;
use smokesteel_core::terrain::Terrain;

/// `par_for` on the pool, or a plain loop off the main thread (the pool belongs to the frame).
fn each<T: Send>(par: bool, out: &mut [T], f: impl Fn(usize, &mut T) + Sync) {
    if par {
        smokesteel_core::pool::par_for(out, f);
    } else {
        for (i, o) in out.iter_mut().enumerate() {
            f(i, o);
        }
    }
}
use smokesteel_core::world::{CS, NX, NZ, VS};

/// How far the far terrain reaches from the window centre (m).
pub const REACH: f32 = 2200.0;
/// Distance (m) the window may move from the far mesh's anchor before it is rebuilt (the fine 0.8 m ring reaches 16 m).
pub const REANCHOR: f32 = 10.0;
/// Fine step near the window (m): one render chunk.
const STEP0: f32 = CS as f32 * VS;
/// River water colour (sRGB) and how far below the water line a quad must dip to get a water surface.
const WATER: [f32; 3] = [0.24, 0.34, 0.38];

/// Offsets from the centre along one axis: fine steps out to 16 m, then each doubling of distance doubles the step.
fn axis() -> Vec<f32> {
    let mut pos = vec![0.0f32];
    let (mut x, mut s, mut lim) = (0.0f32, STEP0, 16.0f32);
    while x < REACH {
        x += s;
        pos.push(x);
        if x >= lim - 1e-3 {
            s *= 2.0;
            lim *= 2.0;
        }
    }
    let mut v: Vec<f32> = pos.iter().skip(1).rev().map(|p| -p).collect();
    v.extend(pos);
    v
}

/// Build the far mesh in window-local metres.
pub fn build(os: &Outskirts) -> MeshData {
    build_at(&os.store.terrain, os.origin, true)
}

/// Build the far mesh for a window at global cell origin `o`, in that window's local metres. `par` uses the shared
/// pool (main thread only); a streaming worker builds it serially.
pub fn build_at(t: &Terrain, o: (i32, i32, i32), par: bool) -> MeshData {
    let om = smokesteel_core::math::v3(o.0 as f32 * VS, o.1 as f32 * VS, o.2 as f32 * VS);
    // centre on a grid line: the window centre is a whole number of render chunks from its origin
    let (cx, cz) = (om.x + ((NX / CS / 2) * CS) as f32 * VS, om.z + ((NZ / CS / 2) * CS) as f32 * VS);
    let ax = axis();
    let xs: Vec<f32> = ax.iter().map(|o| cx + o).collect();
    let zs: Vec<f32> = ax.iter().map(|o| cz + o).collect();
    let (nx, nz) = (xs.len(), zs.len());
    // the terrain function is evaluated on the pool (this is most of the build, and it runs on every window move)
    let mut hm = vec![(0.0f32, 0u8); nx * nz];
    each(par, &mut hm, |k, o| {
        let (i, j) = (k % nx, k / nx);
        let c = t.column(xs[i], zs[j]);
        *o = (c.h, t.mat_below(&c, xs[i], zs[j], 0.02));
    });
    let h: Vec<f32> = hm.iter().map(|v| v.0).collect();
    let mat: Vec<u8> = hm.iter().map(|v| v.1).collect();
    let water_y = t.d.water_y;
    let mut m = MeshData::default();
    m.verts = vec![bytemuck::Zeroable::zeroed(); nx * nz];
    each(par, &mut m.verts, |kk, out: &mut Vertex| {
        let (i, j) = (kk % nx, kk / nx);
        {
            let (i0, i1) = (i.saturating_sub(1), (i + 1).min(nx - 1));
            let (j0, j1) = (j.saturating_sub(1), (j + 1).min(nz - 1));
            let dx = (h[i1 + nx * j] - h[i0 + nx * j]) / (xs[i1] - xs[i0]).max(1e-3);
            let dz = (h[i + nx * j1] - h[i + nx * j0]) / (zs[j1] - zs[j0]).max(1e-3);
            let l = (dx * dx + 1.0 + dz * dz).sqrt();
            let k = mat[i + nx * j];
            // near the window: colour averaged over the vertex's cell, so material edges (road sides) blend
            // instead of zigzagging along triangle diagonals
            let (sx, sz) = (xs[i1] - xs[i0], zs[j1] - zs[j0]);
            let col = if sx.max(sz) <= STEP0 * 4.0 + 1e-3 {
                let mut acc = [0.0f32; 3];
                for (a, b) in [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25), (0.0, 0.0)] {
                    let (x, z) = (xs[i] + a * sx * 0.5, zs[j] + b * sz * 0.5);
                    let c = t.column(x, z);
                    let cc = color_of(t.mat_below(&c, x, z, 0.02), 128, 0, 0);
                    (0..3).for_each(|q| acc[q] += cc[q] * 0.2);
                }
                acc
            } else {
                color_of(k, 128, 0, 0)
            };
            // steep ground shows rock, and large soft patches vary the colour (fields, dry grass, shade), so the far
            // land does not read as one flat green
            let ny = 1.0 / l;
            let rock = color_of(smokesteel_core::material::id::ROCK, 128, 0, 0);
            let steep = ((0.82 - ny) / 0.2).clamp(0.0, 1.0) * if k == smokesteel_core::material::id::SNOW { 0.5 } else { 1.0 };
            let patch = patch_noise(xs[i] / 170.0, zs[j] / 170.0) * 0.6 + patch_noise(xs[i] / 41.0 + 9.1, zs[j] / 41.0) * 0.4;
            let tint = 0.86 + 0.26 * patch;
            let warm = (patch - 0.5) * 0.06;
            let col = [
                (col[0] + (rock[0] - col[0]) * steep) * tint + warm,
                (col[1] + (rock[1] - col[1]) * steep) * tint,
                (col[2] + (rock[2] - col[2]) * steep) * tint - warm,
            ];
            // per-pixel grain only close by: at a distance it shimmers (moire)
            let near = (xs[i] - cx).abs().max((zs[j] - cz).abs()) < 40.0;
            *out = Vertex {
                pos: [xs[i] - om.x, h[i + nx * j] - om.y, zs[j] - om.z],
                nrm: [-dx / l, 1.0 / l, -dz / l],
                col: [col[0], col[1], col[2], 1.0],
                surf: if near { k as f32 } else { 0.0 },
            };
        }
    });
    let mut water: Vec<(usize, usize)> = Vec::new();
    for j in 0..nz - 1 {
        for i in 0..nx - 1 {
            let q = [i + nx * j, i + nx * (j + 1), i + 1 + nx * (j + 1), i + 1 + nx * j];
            let hmin = q.iter().map(|&k| h[k]).fold(f32::MAX, f32::min);
            if hmin < water_y - 0.05 {
                water.push((i, j));
            }
            let q = q.map(|k| k as u32);
            m.idx.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
    }
    // river and lake surface: flat quads at the water line (terrain above it hides them)
    for (i, j) in water {
        let b = m.verts.len() as u32;
        for (x, z) in [(xs[i], zs[j]), (xs[i], zs[j + 1]), (xs[i + 1], zs[j + 1]), (xs[i + 1], zs[j])] {
            m.verts.push(Vertex { pos: [x - om.x, water_y - om.y, z - om.z], nrm: [0.0, 1.0, 0.0], col: [WATER[0], WATER[1], WATER[2], 1.0], surf: 0.0 });
        }
        m.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    m
}

/// Smooth value noise in 0..1 (far terrain colour patches).
fn patch_noise(x: f32, z: f32) -> f32 {
    let h = |a: i32, b: i32| smokesteel_core::world::hash(a, 913, b);
    let (ix, iz) = (x.floor() as i32, z.floor() as i32);
    let (fx, fz) = (x - ix as f32, z - iz as f32);
    let (ux, uz) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
    let a = h(ix, iz) + (h(ix + 1, iz) - h(ix, iz)) * ux;
    let b = h(ix, iz + 1) + (h(ix + 1, iz + 1) - h(ix, iz + 1)) * ux;
    a + (b - a) * uz
}
