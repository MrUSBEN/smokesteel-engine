//! Surface nets: a smooth mesh through a density grid (one vertex per cell the surface crosses, at the mean of its
//! edge crossings; one quad per crossed grid edge). Natural ground is drawn this way at every level of detail
//! (`ground.rs`), so near and far ground are the same kind of surface through the same field.

use crate::mesh::{MeshData, Vertex};

/// Density on grid corners, 0 (air) .. 1 (solid), surface at 0.5. Corner (x, y, z) at `x + n[0] * (z + n[2] * y)`.
pub struct Grid {
    pub n: [usize; 3],
    pub d: Vec<f32>,
}

impl Grid {
    #[inline]
    pub fn at(&self, x: usize, y: usize, z: usize) -> f32 {
        self.d[x + self.n[0] * (z + self.n[2] * y)]
    }
}

const ISO: f32 = 0.5;

/// Mesh the grid. Corner (i, j, k) sits at `origin + (i, j, k) * s`. Quads are emitted for the grid edges whose base
/// corner lies in `own_lo..own_hi` (so neighbouring tiles that share corners split the work without gaps). `mat`
/// gives the material and colour at a vertex (cell, position in the mesh's frame, normal). `skirt` > 0 hangs a strip that long
/// down from every open edge of the result, hiding cracks where a tile meets one of another detail level.
#[allow(clippy::too_many_arguments)]
pub fn mesh(g: &Grid, s: f32, origin: [f32; 3], own_lo: [usize; 3], own_hi: [usize; 3], mat: &dyn Fn([usize; 3], [f32; 3], [f32; 3]) -> (u8, [f32; 3]), skirt: f32, out: &mut MeshData) {
    mesh_ex(g, s, origin, own_lo, own_hi, mat, skirt, out, &Opts::default());
}

/// Extra choices for `mesh_ex` (voxel objects, `pmesh.rs`).
#[derive(Default)]
pub struct Opts<'a> {
    /// Keep the quad of the grid edge from solid corner `a` to air corner `b` (None: all).
    pub keep: Option<&'a dyn Fn([usize; 3], [usize; 3]) -> bool>,
    /// Normals from a wider stencil (central differences around the cell's corners): stair-stepped slopes of 5 cm
    /// voxels shade as one plane instead of ripples.
    pub wide_normals: bool,
    /// Draw quads of these materials as flat facets (own vertices, face normal).
    pub flat: Option<&'a dyn Fn(u8) -> bool>,
}

#[allow(clippy::too_many_arguments)]
pub fn mesh_ex(g: &Grid, s: f32, origin: [f32; 3], own_lo: [usize; 3], own_hi: [usize; 3], mat: &dyn Fn([usize; 3], [f32; 3], [f32; 3]) -> (u8, [f32; 3]), skirt: f32, out: &mut MeshData, o: &Opts) {
    let [nx, ny, nz] = g.n;
    if nx < 2 || ny < 2 || nz < 2 {
        return;
    }
    let (cx, cy, cz) = (nx - 1, ny - 1, nz - 1);
    // vertex index per cell (u32::MAX = not made yet)
    let mut vid = vec![u32::MAX; cx * cy * cz];
    let base = out.verts.len() as u32;
    let mut make = |c: [usize; 3], out: &mut MeshData| -> u32 {
        let k = c[0] + cx * (c[2] + cz * c[1]);
        if vid[k] != u32::MAX {
            return vid[k];
        }
        let mut dd = [0.0f32; 8];
        for (i, v) in dd.iter_mut().enumerate() {
            *v = g.at(c[0] + (i & 1), c[1] + ((i >> 1) & 1), c[2] + ((i >> 2) & 1));
        }
        // mean of the crossings on the cell's 12 edges
        let mut acc = [0.0f32; 3];
        let mut cnt = 0.0f32;
        for i in 0..8usize {
            for a in 0..3 {
                let bit = 1 << a;
                if i & bit != 0 {
                    continue;
                }
                let j = i | bit;
                let (d0, d1) = (dd[i], dd[j]);
                if (d0 >= ISO) != (d1 >= ISO) {
                    let t = ((ISO - d0) / (d1 - d0)).clamp(0.0, 1.0);
                    let p0 = [(i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32];
                    let mut p = p0;
                    p[a] += t;
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    cnt += 1.0;
                }
            }
        }
        let f = if cnt > 0.0 { [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt] } else { [0.5; 3] };
        // normal: minus the density gradient across the cell
        let (mut gx, mut gy, mut gz) = (
            (dd[1] - dd[0]) + (dd[3] - dd[2]) + (dd[5] - dd[4]) + (dd[7] - dd[6]),
            (dd[2] - dd[0]) + (dd[3] - dd[1]) + (dd[6] - dd[4]) + (dd[7] - dd[5]),
            (dd[4] - dd[0]) + (dd[5] - dd[1]) + (dd[6] - dd[2]) + (dd[7] - dd[3]),
        );
        if o.wide_normals {
            // central differences at the 8 corners, reaching one corner further out (clamped at the grid's edge)
            let at = |x: isize, y: isize, z: isize| g.at(x.clamp(0, nx as isize - 1) as usize, y.clamp(0, ny as isize - 1) as usize, z.clamp(0, nz as isize - 1) as usize);
            let (mut ax, mut ay, mut az) = (0.0, 0.0, 0.0);
            for i in 0..8usize {
                let (x, y, z) = ((c[0] + (i & 1)) as isize, (c[1] + ((i >> 1) & 1)) as isize, (c[2] + ((i >> 2) & 1)) as isize);
                ax += at(x + 1, y, z) - at(x - 1, y, z);
                ay += at(x, y + 1, z) - at(x, y - 1, z);
                az += at(x, y, z + 1) - at(x, y, z - 1);
            }
            (gx, gy, gz) = (ax, ay, az);
        }
        let l = (gx * gx + gy * gy + gz * gz).sqrt();
        let nrm = if l > 1e-6 { [-gx / l, -gy / l, -gz / l] } else { [0.0, 1.0, 0.0] };
        let pos = [origin[0] + (c[0] as f32 + f[0]) * s, origin[1] + (c[1] as f32 + f[1]) * s, origin[2] + (c[2] as f32 + f[2]) * s];
        let (m, col) = mat(c, pos, nrm);
        let id = out.verts.len() as u32;
        out.verts.push(Vertex { pos, nrm, col: [col[0], col[1], col[2], 1.0], surf: m as f32 });
        vid[k] = id;
        id
    };
    let mut quads: Vec<[u32; 4]> = Vec::new();
    for y in own_lo[1].max(1)..own_hi[1].min(ny) {
        for z in own_lo[2].max(1)..own_hi[2].min(nz) {
            for x in own_lo[0].max(1)..own_hi[0].min(nx) {
                let d0 = g.at(x, y, z);
                for a in 0..3 {
                    let mut q = [x, y, z];
                    q[a] += 1;
                    if q[a] >= g.n[a] {
                        continue;
                    }
                    let d1 = g.at(q[0], q[1], q[2]);
                    if (d0 >= ISO) == (d1 >= ISO) {
                        continue;
                    }
                    if let Some(keep) = o.keep {
                        let (sol, air) = if d0 >= ISO { ([x, y, z], q) } else { (q, [x, y, z]) };
                        if !keep(sol, air) {
                            continue;
                        }
                    }
                    // the four cells around the edge, counter-clockwise seen from +a (u x v = a)
                    let (u, v) = ((a + 1) % 3, (a + 2) % 3);
                    let p = [x, y, z];
                    let cell = |du: usize, dv: usize| {
                        let mut c = p;
                        c[u] -= du;
                        c[v] -= dv;
                        c
                    };
                    let mut cs = [cell(1, 1), cell(0, 1), cell(0, 0), cell(1, 0)];
                    // edge cells must exist (they do when the base corner is >= 1 on u and v)
                    if cs.iter().any(|c| c[0] >= cx || c[1] >= cy || c[2] >= cz) {
                        continue;
                    }
                    if d0 < ISO {
                        cs.reverse();
                    }
                    quads.push([make(cs[0], out), make(cs[1], out), make(cs[2], out), make(cs[3], out)]);
                }
            }
        }
    }
    for q in &quads {
        // flat facets: the quad gets its own four vertices with its face normal
        if let Some(flat) = o.flat {
            if flat(out.verts[q[0] as usize].surf as u8) {
                let p = |i: u32| out.verts[i as usize].pos;
                let (a, b) = (sub(p(q[2]), p(q[0])), sub(p(q[3]), p(q[1])));
                let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
                let n = [n[0] / l, n[1] / l, n[2] / l];
                let i0 = out.verts.len() as u32;
                for &k in q {
                    let mut v = out.verts[k as usize];
                    v.nrm = n;
                    out.verts.push(v);
                }
                out.idx.extend_from_slice(&[i0, i0 + 1, i0 + 2, i0, i0 + 2, i0 + 3]);
                continue;
            }
        }
        // split along the shorter diagonal
        let p = |i: u32| out.verts[i as usize].pos;
        let d2 = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2);
        if d2(p(q[0]), p(q[2])) <= d2(p(q[1]), p(q[3])) {
            out.idx.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        } else {
            out.idx.extend_from_slice(&[q[1], q[2], q[3], q[1], q[3], q[0]]);
        }
    }
    if skirt > 0.0 && !quads.is_empty() {
        // open edges: used by one quad only
        let mut uses: std::collections::HashMap<(u32, u32), (u32, u32, u32)> = std::collections::HashMap::new();
        for q in &quads {
            for e in 0..4 {
                let (a, b) = (q[e], q[(e + 1) % 4]);
                let key = (a.min(b), a.max(b));
                uses.entry(key).and_modify(|v| v.0 += 1).or_insert((1, a, b));
            }
        }
        for (_, (n, a, b)) in uses {
            if n != 1 {
                continue;
            }
            let (va, vb) = (out.verts[a as usize], out.verts[b as usize]);
            let i = out.verts.len() as u32;
            // into the surface (against its normal, tilted down), not straight down: on a steep pit wall the open
            // edge runs vertically and a downward skirt had no area, leaving see-through lines (play-test 8)
            let into = |n: [f32; 3]| {
                let d = [n[0], n[1] + 0.35, n[2]];
                let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-4);
                [d[0] / l * skirt, d[1] / l * skirt, d[2] / l * skirt]
            };
            let mut da = va;
            let oa = into(va.nrm);
            da.pos = [da.pos[0] - oa[0], da.pos[1] - oa[1], da.pos[2] - oa[2]];
            let mut db = vb;
            let ob = into(vb.nrm);
            db.pos = [db.pos[0] - ob[0], db.pos[1] - ob[1], db.pos[2] - ob[2]];
            out.verts.push(da);
            out.verts.push(db);
            out.idx.extend_from_slice(&[a, b, i + 1, a, i + 1, i]);
        }
    }
    let _ = base;
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
