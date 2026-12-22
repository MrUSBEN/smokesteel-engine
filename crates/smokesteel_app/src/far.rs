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

/// Global grid lines along one axis around `c`: 0.8 m steps out to 16 m, then each doubling of distance doubles the
/// step. Every ring's points are global multiples of its step and its edges multiples of the next coarser step, so a
/// rebuild for a new centre samples the terrain at the same places (distant mountains keep their shape; only a ring
/// edge moves, by one coarse step) and neighbouring rings still meet without cracks.
fn axis(c: f32) -> Vec<f32> {
    let mut pts: Vec<f32> = Vec::new();
    let (mut s, mut lim) = (STEP0, 16.0f32);
    let mut inner: Option<(f32, f32)> = None;
    loop {
        let big = s * 2.0;
        let lo = ((c - lim) / big).floor() * big;
        let hi = ((c + lim) / big).ceil() * big;
        let mut k = (lo / s).round() as i64;
        let k1 = (hi / s).round() as i64;
        while k <= k1 {
            let x = k as f32 * s;
            if inner.map_or(true, |(a, b)| x <= a || x >= b) {
                pts.push(x);
            }
            k += 1;
        }
        inner = Some((lo, hi));
        if hi - c >= REACH && c - lo >= REACH {
            break;
        }
        s = big;
        lim *= 2.0;
    }
    pts.sort_by(|a, b| a.total_cmp(b));
    pts.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    pts
}

/// Ground surface of edited store columns: per store-chunk column (kx, kz), one (top height m, top material) per
/// 5 cm column (`x + SC * z`), NaN height where the edits left the natural surface as it was.
pub type Tops = std::collections::HashMap<(i32, i32), std::sync::Arc<[(f32, u8)]>>;

/// The natural-ground surface of store column (kx, kz) after edits: the highest smooth (soil, rock, sand…) cell, so
/// craters dip and heaps rise in the far terrain; built things are left to the far LOD.
pub fn column_tops(store: &smokesteel_core::store::Store, kx: i32, kz: i32) -> std::sync::Arc<[(f32, u8)]> {
    use smokesteel_core::store::SC;
    let kys: Vec<i32> = store.edited.keys().filter(|k| k.0 == kx && k.2 == kz).map(|k| k.1).collect();
    let mut out = vec![(f32::NAN, 0u8); (SC * SC) as usize];
    let (Some(&lo), Some(&hi)) = (kys.iter().min(), kys.iter().max()) else { return out.into() };
    let t = &store.terrain;
    // edits up a building, well clear of the ground, say nothing about it (each cell up there asks the whole tower)
    let top = [(0, 0), (SC, 0), (0, SC), (SC, SC)].map(|(x, z)| t.height((kx * SC + x) as f32 * VS, (kz * SC + z) as f32 * VS)).into_iter().fold(f32::MIN, f32::max);
    if ((lo * SC - 64) as f32) * VS > top + 1.0 {
        return out.into();
    }
    for z in 0..SC {
        for x in 0..SC {
            let (cx, cz) = (kx * SC + x, kz * SC + z);
            let (wx, wz) = ((cx as f32 + 0.5) * VS, (cz as f32 + 0.5) * VS);
            let h = t.height(wx, wz);
            let hc = (h / VS).floor() as i32;
            let y0 = ((hi + 1) * SC).max(hc + 2);
            let y1 = lo * SC - 64;
            // the generator's own ground top here (a scar may have cut it lower): an unedited chunk above it holds
            // no ground, so the walk jumps it (round 8: a nuke crater made each column walk ~2000 cells, 40 ms)
            let gtop = (t.scar_cut(wx, wz, h).map_or(h, |c| c.from.min(h)) / VS).floor() as i32 + 1;
            let mut y = y0;
            while y >= y1 {
                if y > gtop && !store.edited.contains_key(&(kx, y.div_euclid(SC), kz)) {
                    y = gtop.max(y.div_euclid(SC) * SC - 1);
                    continue;
                }
                let m = store.cell(cx, y, cz);
                if m != 0 && smokesteel_core::material::material(m).smooth {
                    break;
                }
                y -= 1;
            }
            if y >= y1 && (y + 1 - (hc + 1)).abs() > 0 {
                out[(x + SC * z) as usize] = ((y + 1) as f32 * VS, store.cell(cx, y, cz));
            }
        }
    }
    out.into()
}

/// Build the far mesh around anchor `o` (global cells), in metres from there, and the open-water surface (global
/// metres) drawn by the water passes.
pub fn build(os: &Outskirts, o: (i32, i32, i32), tops: &Tops) -> (MeshData, MeshData) {
    build_at(&os.store.terrain, o, true, tops)
}

/// Build the far mesh for a window at global cell origin `o`, in that window's local metres. `par` uses the shared
/// pool (main thread only); a streaming worker builds it serially.
pub fn build_at(t: &Terrain, o: (i32, i32, i32), par: bool, tops: &Tops) -> (MeshData, MeshData) {
    use smokesteel_core::store::SC;
    // the ground as edited: heights and top materials from `tops` where the edits changed them
    let edited = |x: f32, z: f32| -> Option<(f32, u8)> {
        if tops.is_empty() {
            return None;
        }
        let (cx, cz) = ((x / VS).floor() as i32, (z / VS).floor() as i32);
        let v = tops.get(&(cx.div_euclid(SC), cz.div_euclid(SC)))?;
        let e = v[(cx.rem_euclid(SC) + SC * cz.rem_euclid(SC)) as usize];
        (!e.0.is_nan()).then_some(e)
    };
    let om = smokesteel_core::math::v3(o.0 as f32 * VS, o.1 as f32 * VS, o.2 as f32 * VS);
    // centre on a grid line: the window centre is a whole number of render chunks from its origin
    let (cx, cz) = (om.x + ((NX / CS / 2) * CS) as f32 * VS, om.z + ((NZ / CS / 2) * CS) as f32 * VS);
    let xs = axis(cx);
    let zs = axis(cz);
    let (nx, nz) = (xs.len(), zs.len());
    // the terrain function is evaluated on the pool (this is most of the build, and it runs on every window move)
    let mut hm = vec![(0.0f32, 0u8); nx * nz];
    each(par, &mut hm, |k, o| {
        let (i, j) = (k % nx, k / nx);
        *o = match edited(xs[i], zs[j]) {
            Some(e) => e,
            None => {
                let c = t.column(xs[i], zs[j]);
                (c.h, t.mat_below(&c, xs[i], zs[j], 0.02))
            }
        };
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
                    let m = match edited(x, z) {
                        Some(e) => e.1,
                        None => {
                            let c = t.column(x, z);
                            t.mat_below(&c, x, z, 0.02)
                        }
                    };
                    let cc = color_of(m, 128, 0, 0);
                    (0..3).for_each(|q| acc[q] += cc[q] * 0.2);
                }
                acc
            } else {
                color_of(k, 128, 0, 0)
            };
            // plain material colour: patches, cell tone and grain come from the shader's world-space ground texture,
            // exactly as on the voxel ground (it fades its fine detail by pixel size, so no moire far away)
            *out = Vertex {
                pos: [xs[i] - om.x, h[i + nx * j] - om.y, zs[j] - om.z],
                nrm: [-dx / l, 1.0 / l, -dz / l],
                col: [col[0], col[1], col[2], 1.0],
                surf: k as f32,
            };
        }
    });
    let mut water: Vec<(usize, usize)> = Vec::new();
    for j in 0..nz - 1 {
        for i in 0..nx - 1 {
            let q = [i + nx * j, i + nx * (j + 1), i + 1 + nx * (j + 1), i + 1 + nx * j];
            let hmin = q.iter().map(|&k| h[k]).fold(f32::MAX, f32::min);
            // open water only where the generator made it (a crater dug below the water line stays dry: the
            // columns fill it if the lake reaches it)
            if hmin < water_y - 0.05 && [(i, j), (i + 1, j), (i, j + 1), (i + 1, j + 1)].iter().any(|&(a, b)| t.lake(xs[a], zs[b])) {
                water.push((i, j));
            }
            let q = q.map(|k| k as u32);
            m.idx.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
    }
    // river and lake surface: flat quads at the water line in global metres, drawn by the screen-space water passes
    // (`crate::cols` vertex data: foam 0, water's look code, depth to the bed under the quad)
    let mut lake = MeshData::default();
    for (i, j) in water {
        let b = lake.verts.len() as u32;
        for (ii, jj) in [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)] {
            // (never nothing: water whose sheet has no depth is not drawn, and the ground cuts this one)
            let d = (water_y - h[ii + nx * jj]).max(0.05);
            lake.verts.push(Vertex { pos: [xs[ii], water_y, zs[jj]], nrm: [0.0, 0.0, d], col: [WATER[0], WATER[1], WATER[2], 1.0], surf: 0.0 });
        }
        lake.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    (m, lake)
}


/// The water standing in the craters (`terrain::Pool`): level quads over each bowl as wide as the water stands in it, but
/// not where `skip` says a column page draws it.
pub fn pool_water(t: &Terrain, skip: &dyn Fn(f32, f32) -> bool) -> MeshData {
    let mut m = MeshData::default();
    for p in t.pools().iter().filter(|p| p.wet()) {
        // quads a power of two under a page's width, so whole ones are skipped
        let mut s = smokesteel_core::columns::PAGE_M;
        while s > p.r / 6.0 {
            s *= 0.5;
        }
        // (a little into the bank: the bowl is not perfectly round)
        let r = (p.r_at(p.level) + s * 0.3 + 1.0).min(p.r * 1.02);
        let bed = |d: f32| p.floor + (p.top - p.floor) * (d / p.r).min(1.0).powi(2);
        let (a, b) = (((p.x - r) / s).floor() as i32, ((p.x + r) / s).ceil() as i32);
        let (c, d) = (((p.z - r) / s).floor() as i32, ((p.z + r) / s).ceil() as i32);
        for j in c..d {
            for i in a..b {
                let mid = ((i as f32 + 0.5) * s, (j as f32 + 0.5) * s);
                if (mid.0 - p.x).hypot(mid.1 - p.z) > r || skip(mid.0, mid.1) {
                    continue;
                }
                let k = m.verts.len() as u32;
                for (ii, jj) in [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)] {
                    let (x, z) = (ii as f32 * s, jj as f32 * s);
                    let deep = (p.level - bed((x - p.x).hypot(z - p.z))).max(0.0);
                    m.verts.push(Vertex { pos: [x, p.level, z], nrm: [0.0, 0.0, deep.max(0.05)], col: [WATER[0], WATER[1], WATER[2], 1.0], surf: 0.0 });
                }
                m.idx.extend_from_slice(&[k, k + 1, k + 2, k, k + 2, k + 3]);
            }
        }
    }
    m
}
