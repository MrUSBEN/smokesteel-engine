//! P0 look test (docs/WORLD-REWORK.md): voxels meshed as a surface instead of cubes. Surface nets through the cells'
//! fill (1 = full, less as a cell burns, corrodes or melts), so walls stay flat, 5 cm stairs on a roof read as one
//! slope, and a surface eaten away recedes gradually. Style 0 = today's cubes, 1 = smooth normals, 2 = flat facets.
//! Prototype only: fill comes from char (wood thins as it chars) and from `set_fill` (acid progress, melting heat),
//! not from a real fill layer in the cells (that is R1).

use crate::mesh::MeshData;
use crate::nets::{self, Grid, Opts};
use smokesteel_core::material::{id, material};
use smokesteel_core::world::VS;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::RwLock;

static STYLE: AtomicU8 = AtomicU8::new(2);
/// Window cell → fill (0..1) for cells part-way through a change (acid, melting); read by the chunk mesher.
static FILL: RwLock<Option<HashMap<usize, f32>>> = RwLock::new(None);

pub fn style() -> u8 {
    STYLE.load(Ordering::Relaxed)
}
pub fn set_style(s: u8) {
    STYLE.store(s.min(2), Ordering::Relaxed);
}
/// Replace the fill overrides; returns the cells whose value changed (to re-mesh their chunks).
pub fn set_fill(m: HashMap<usize, f32>) -> Vec<usize> {
    let mut g = FILL.write().unwrap();
    let old = g.take().unwrap_or_default();
    let mut changed: Vec<usize> = m.iter().filter(|(k, v)| old.get(k).map_or(true, |o| (o - *v).abs() > 0.04)).map(|(k, _)| *k).collect();
    changed.extend(old.keys().filter(|k| !m.contains_key(k)));
    *g = Some(if changed.is_empty() { old } else { m });
    changed
}
/// All fill overrides (window cell index, fill).
pub fn fill_snapshot() -> Vec<(usize, f32)> {
    FILL.read().unwrap().as_ref().map_or(Vec::new(), |m| m.iter().map(|(k, v)| (*k, *v)).collect())
}
pub fn fill_of(i: usize) -> Option<f32> {
    FILL.read().unwrap().as_ref().and_then(|m| m.get(&i).copied())
}

/// Mesh cells `[x0, x1) × [y0, y1) × [z0, z1)` as a surface into `out` (same frame as the cube mesher: cell (x, y, z)
/// spans `(x..x+1) * VS + offset`). Glass and bedrock are left to the cube mesher; with `no_ground` natural ground
/// counts as solid (no surface against it) but makes no surface of its own (the ground tiles draw it).
#[allow(clippy::too_many_arguments)]
pub fn nets_box(
    get: &dyn Fn(i32, i32, i32) -> u8,
    no_ground: bool,
    col: &dyn Fn(i32, i32, i32, u8) -> [f32; 3],
    fill: &dyn Fn(i32, i32, i32, u8) -> f32,
    lo: [i32; 3],
    hi: [i32; 3],
    offset: [f32; 3],
    glass: bool,
    sky: Option<&dyn Fn([f32; 3], [f32; 3]) -> f32>,
    out: &mut MeshData,
) {
    let st = style();
    let n = [(hi[0] - lo[0] + 2) as usize, (hi[1] - lo[1] + 2) as usize, (hi[2] - lo[2] + 2) as usize];
    let cell = |c: [usize; 3]| [lo[0] - 1 + c[0] as i32, lo[1] - 1 + c[1] as i32, lo[2] - 1 + c[2] as i32];
    let mut d = vec![0.0f32; n[0] * n[1] * n[2]];
    let mut mats = vec![0u8; d.len()];
    let mut any = false;
    // surface groups: everything shares one surface, except `apart` materials (loot lying on a table), each of which
    // is meshed in a pass of its own so it never melts into what it lies on
    let mut groups: Vec<u8> = vec![0];
    for y in 0..n[1] {
        for z in 0..n[2] {
            for x in 0..n[0] {
                let [cx, cy, cz] = cell([x, y, z]);
                let m = get(cx, cy, cz);
                let k = x + n[0] * (z + n[2] * y);
                mats[k] = m;
                // natural ground (drawn by the ground tiles) counts as air here: a wall's surface carries on down past
                // the ground line instead of ending on it, so no crack shows where the two meshes meet
                if m != 0 && material(m).glass == glass && !(no_ground && material(m).smooth) {
                    d[k] = fill(cx, cy, cz, m).clamp(0.0, 1.0);
                    any |= x > 0 && y > 0 && z > 0;
                    if material(m).apart && !groups.contains(&m) {
                        groups.push(m);
                    }
                }
            }
        }
    }
    if !any {
        return;
    }
    let grp = |m: u8| if m != 0 && material(m).apart { m } else { 0 };
    let ki = |c: [usize; 3]| c[0] + n[0] * (c[2] + n[2] * c[1]);
    let own = |m: u8| m != 0 && m != id::BEDROCK && !(no_ground && material(m).smooth);
    let first = out.verts.len();
    let origin = [(lo[0] as f32 - 0.5) * VS + offset[0], (lo[1] as f32 - 0.5) * VS + offset[1], (lo[2] as f32 - 0.5) * VS + offset[2]];
    let own_hi = [n[0] - 1, n[1] - 1, n[2] - 1];
    for &gk in &groups {
        let gd: Vec<f32> = if groups.len() == 1 { d.clone() } else { d.iter().zip(&mats).map(|(&v, &m)| if grp(m) == gk { v } else { 0.0 }).collect() };
        let g = Grid { n, d: gd };
        // glass shows only against air (as the cube mesher does); opaque shows against air and glass
        let keep = |sol: [usize; 3], air: [usize; 3]| own(mats[ki(sol)]) && grp(mats[ki(sol)]) == gk && (!glass || mats[ki(air)] == 0);
        // a vertex takes the material of the fullest solid cell of this group around it (own materials before ground)
        let mat = |c: [usize; 3], _p: [f32; 3], _n: [f32; 3]| -> (u8, [f32; 3]) {
            let mut best: Option<(f32, [usize; 3])> = None;
            for i in 0..8usize {
                let q = [c[0] + (i & 1), c[1] + ((i >> 1) & 1), c[2] + ((i >> 2) & 1)];
                let k = ki(q);
                let m = mats[k];
                if m == 0 || material(m).glass != glass || grp(m) != gk {
                    continue;
                }
                if !own(m) && no_ground {
                    continue;
                }
                let score = g.d[k] + if own(m) { 2.0 } else { 0.0 };
                if best.map_or(true, |b| score > b.0) {
                    best = Some((score, q));
                }
            }
            match best {
                Some((_, q)) => {
                    let m = mats[ki(q)];
                    let [x, y, z] = cell(q);
                    (m, col(x, y, z, m))
                }
                None => (0, [0.5; 3]),
            }
        };
        let flat = |m: u8| m != 0 && !material(m).smooth && !glass;
        let o = Opts { keep: Some(&keep), wide_normals: st == 1, flat: if st == 2 { Some(&flat) } else { None } };
        nets::mesh_ex(&g, VS, origin, [1, 1, 1], own_hi, &mat, 0.0, out, &o);
    }
    if glass {
        return;
    }
    // ambient occlusion: solid cells just outside the surface at the vertex darken it (the cube mesher's corner rule)
    let solid = |x: i32, y: i32, z: i32| {
        let m = get(x, y, z);
        m != 0 && !material(m).glass
    };
    for v in &mut out.verts[first..] {
        let q = [
            (v.pos[0] - offset[0]) / VS + v.nrm[0] * 0.75,
            (v.pos[1] - offset[1]) / VS + v.nrm[1] * 0.75,
            (v.pos[2] - offset[2]) / VS + v.nrm[2] * 0.75,
        ];
        let b = [(q[0] - 0.5).floor() as i32, (q[1] - 0.5).floor() as i32, (q[2] - 0.5).floor() as i32];
        let mut cnt = 0;
        for i in 0..8 {
            cnt += solid(b[0] + (i & 1), b[1] + ((i >> 1) & 1), b[2] + ((i >> 2) & 1)) as i32;
        }
        v.col[3] = (1.0 - 0.1 * cnt as f32).clamp(0.52, 1.0);
    }
    // baked sky visibility (`occ.rs`): it varies over metres, so it is taken once per 10 cm lattice point and
    // rough normal (flat facets repeat vertices, and neighbours share), at that point
    if let Some(sky) = sky {
        const Q: f32 = 0.1;
        let mut memo: HashMap<[i32; 6], f32> = HashMap::new();
        for v in &mut out.verts[first..] {
            let q = |a: f32, k: f32| (a * k).round() as i32;
            let key = [q(v.pos[0], 1.0 / Q), q(v.pos[1], 1.0 / Q), q(v.pos[2], 1.0 / Q), q(v.nrm[0], 2.0), q(v.nrm[1], 2.0), q(v.nrm[2], 2.0)];
            let s = *memo.entry(key).or_insert_with(|| {
                let n = [key[3] as f32, key[4] as f32, key[5] as f32];
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                let n = if l > 0.0 { [n[0] / l, n[1] / l, n[2] / l] } else { v.nrm };
                sky([key[0] as f32 * Q, key[1] as f32 * Q, key[2] as f32 * Q], n)
            });
            v.col[3] *= s;
        }
    }
}
