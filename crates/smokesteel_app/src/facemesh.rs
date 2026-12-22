//! Merged box faces for far building clusters (ENGINE-SPEC `[facemesh]`): the flat faces of a coarse grid joined into
//! rectangles inside fixed `TILE`-cell squares, so a plain wall is a few quads instead of one per cell, while its baked
//! sky light still varies from tile corner to tile corner. A face is owned by the cell on its low side, as in the
//! surface mesher (`pmesh::nets_box`), so clusters of either kind join without a missing or doubled face.
use crate::mesh::{MeshData, Vertex};
use smokesteel_core::material::color_of;
use std::collections::HashMap;

/// Cells a merged rectangle may span (1.6 m at 20 cm cells).
pub const TILE: i32 = 8;

/// A cell that makes no face with anything (air nobody can look into).
pub const UNSEEN: u8 = 255;

/// Mesh the faces between solid cells and air of `0..n` cubed (`get` also answers one cell past each side), `cell`
/// metres a cell, positions in metres from the grid's corner. Glass counts as solid: nothing behind it is made.
pub fn faces(get: &impl Fn(i32, i32, i32) -> u8, n: i32, cell: f32, sky: &impl Fn([f32; 3], [f32; 3]) -> f32, out: &mut MeshData) {
    let mut memo: HashMap<([i32; 3], i8), f32> = HashMap::new();
    for ax in 0..3usize {
        let (ua, va) = ((ax + 1) % 3, (ax + 2) % 3);
        for d in 0..n {
            for tv in (0..n).step_by(TILE as usize) {
                for tu in (0..n).step_by(TILE as usize) {
                    // the two facings of this plane: + (solid below, air above) and −
                    let mut mask = [[0u8; (TILE * TILE) as usize]; 2];
                    let mut any = false;
                    for v in 0..TILE.min(n - tv) {
                        for u in 0..TILE.min(n - tu) {
                            let mut c = [0i32; 3];
                            (c[ax], c[ua], c[va]) = (d, tu + u, tv + v);
                            let a = get(c[0], c[1], c[2]);
                            c[ax] += 1;
                            let b = get(c[0], c[1], c[2]);
                            let k = (u + TILE * v) as usize;
                            if a != 0 && a != UNSEEN && b == 0 {
                                mask[0][k] = a;
                                any = true;
                            } else if a == 0 && b != 0 && b != UNSEEN {
                                mask[1][k] = b;
                                any = true;
                            }
                        }
                    }
                    if !any {
                        continue;
                    }
                    for (side, m) in mask.iter_mut().enumerate() {
                        for v in 0..TILE {
                            for u in 0..TILE {
                                let mat = m[(u + TILE * v) as usize];
                                if mat == 0 {
                                    continue;
                                }
                                let mut w = 1;
                                while u + w < TILE && m[(u + w + TILE * v) as usize] == mat {
                                    w += 1;
                                }
                                let mut h = 1;
                                while v + h < TILE && (0..w).all(|i| m[(u + i + TILE * (v + h)) as usize] == mat) {
                                    h += 1;
                                }
                                for j in 0..h {
                                    for i in 0..w {
                                        m[(u + i + TILE * (v + j)) as usize] = 0;
                                    }
                                }
                                let sign = if side == 0 { 1.0 } else { -1.0 };
                                let mut nrm = [0.0f32; 3];
                                nrm[ax] = sign;
                                let col = color_of(mat, 128, 0, 0);
                                let base = out.verts.len() as u32;
                                let mut ao = [0.0f32; 4];
                                for (k, (cu, cv)) in [(0, 0), (w, 0), (w, h), (0, h)].into_iter().enumerate() {
                                    let mut p = [0i32; 3];
                                    (p[ax], p[ua], p[va]) = (d + 1, tu + u + cu, tv + v + cv);
                                    let pos = p.map(|q| q as f32 * cell);
                                    let key = (p, if side == 0 { ax as i8 } else { ax as i8 + 3 });
                                    ao[k] = *memo.entry(key).or_insert_with(|| sky(pos, nrm));
                                    out.verts.push(Vertex { pos, nrm, col: [col[0], col[1], col[2], ao[k]], surf: mat as f32 });
                                }
                                // counter-clockwise from outside; the diagonal joins the brighter pair
                                let q: [u32; 6] = if ao[0] + ao[2] >= ao[1] + ao[3] { [0, 1, 2, 0, 2, 3] } else { [1, 2, 3, 1, 3, 0] };
                                if side == 0 {
                                    out.idx.extend(q.map(|i| base + i));
                                } else {
                                    out.idx.extend([q[0], q[2], q[1], q[3], q[5], q[4]].map(|i| base + i));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat floor through a whole cluster: one quad per tile and side, covering exactly the cells' area, facing out.
    #[test]
    fn a_flat_slab_is_a_few_quads_with_the_right_area() {
        let n = 32;
        let get = |_: i32, y: i32, _: i32| if (4..6).contains(&y) { 1u8 } else { 0 };
        let mut m = MeshData::default();
        faces(&get, n, 0.2, &|_, _| 1.0, &mut m);
        let tiles = (n / TILE * n / TILE) as usize;
        assert_eq!(m.idx.len(), tiles * 2 * 6, "top and bottom, a quad a tile");
        let mut area = 0.0;
        for t in m.idx.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| m.verts[t[k] as usize].pos);
            let (e, f) = ([0, 1, 2].map(|k| b[k] - a[k]), [0, 1, 2].map(|k| c[k] - a[k]));
            let x = [e[1] * f[2] - e[2] * f[1], e[2] * f[0] - e[0] * f[2], e[0] * f[1] - e[1] * f[0]];
            let nr = m.verts[t[0] as usize].nrm;
            let along = x[0] * nr[0] + x[1] * nr[1] + x[2] * nr[2];
            assert!(along > 0.0, "winds outward");
            area += along * 0.5;
        }
        assert!((area - 2.0 * 6.4 * 6.4).abs() < 1e-2, "area {area}");
    }

    /// Two grids side by side make every face between them once.
    #[test]
    fn neighbours_share_no_face_and_miss_none() {
        let solid = |x: i32, y: i32, z: i32| (8..10).contains(&x) && (2..5).contains(&y) && (2..5).contains(&z);
        let count = |x0: i32| {
            let mut m = MeshData::default();
            faces(&|x, y, z| solid(x + x0, y, z) as u8, 8, 1.0, &|_, _| 1.0, &mut m);
            let mut c = [0.0f32; 3];
            for q in m.verts.chunks(4) {
                let ax = (0..3).find(|&k| q[0].nrm[k] != 0.0).unwrap();
                let (u, v) = ((ax + 1) % 3, (ax + 2) % 3);
                c[ax] += (q[2].pos[u] - q[0].pos[u]).abs() * (q[2].pos[v] - q[0].pos[v]).abs();
            }
            c
        };
        let (a, b) = (count(0), count(8));
        assert_eq!([a[0] + b[0], a[1] + b[1], a[2] + b[2]], [18.0, 12.0, 12.0]);
    }
}
