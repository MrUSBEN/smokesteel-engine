//! What a plant looks like (ENGINE-SPEC `[density]`): one mesh per `PLANTS` row, shape and distance, grown from a few
//! numbers: a trunk that bends and forks, and leaves as many small sprays over clumps at the branches' ends, lit as the
//! round of their clump and darker inside it. Unit height, foot at the origin; an instance scales, turns and tints it, and
//! `voxel.wgsl` sways it in the wind.

use glam::{Quat, Vec3};
use smokesteel_core::vegetation::{Form, PLANTS};
use smokesteel_core::world::hash;

use crate::mesh::{MeshData, Vertex};

/// Shapes a row has, and levels of detail each.
pub const SHAPES: usize = 3;
pub const LODS: usize = 3;
pub const MESHES: usize = ROWS * SHAPES * LODS;
/// Rows of `PLANTS` (a const cannot read the table).
const ROWS: usize = 4;
/// Farthest a level is drawn (m).
const LOD_M: [f32; LODS - 1] = [36.0, 120.0];
/// Leaves by level (share of the nearest), each larger in turn so the crown stays as full.
const LEAVES: [f32; LODS] = [1.0, 0.24, 0.06];

/// Mesh of a plant of row `kind` with seed `id`, `d` m away.
pub fn index(kind: usize, id: u64, d: f32) -> usize {
    let lod = LOD_M.iter().filter(|&&m| d > m).count();
    (kind * SHAPES + (id.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as usize % SHAPES) * LODS + lod
}

struct Rng(i32, i32);
impl Rng {
    fn f(&mut self) -> f32 {
        self.1 += 1;
        hash(self.0, self.1, 6007)
    }
    fn s(&mut self) -> f32 {
        self.f() * 2.0 - 1.0
    }
    fn dir(&mut self) -> Vec3 {
        let (y, a) = (self.s(), self.f() * std::f32::consts::TAU);
        let r = (1.0 - y * y).max(0.0).sqrt();
        Vec3::new(r * a.cos(), y, r * a.sin())
    }
}

fn col(c: u32, k: f32) -> [f32; 3] {
    crate::render::hex(c).map(|v| (v * k).clamp(0.0, 1.0))
}

/// A tapering limb from `a` to `b`.
fn limb(m: &mut MeshData, a: Vec3, b: Vec3, ra: f32, rb: f32, seg: u32, c: [f32; 3]) {
    let q = Quat::from_rotation_arc(Vec3::Y, (b - a).normalize_or(Vec3::Y));
    let base = m.verts.len() as u32;
    for i in 0..=seg {
        let (s, k) = (i as f32 / seg as f32 * std::f32::consts::TAU).sin_cos();
        let n = q * Vec3::new(s, 0.0, k);
        // (furrowed bark: ridges and grooves run up it)
        let c = if seg > 6 && i % 2 == 1 { c.map(|v| v * 0.55) } else { c };
        for (p, r) in [(a, ra), (b, rb)] {
            m.verts.push(Vertex { pos: (p + n * r).into(), nrm: n.into(), col: [c[0], c[1], c[2], 0.85], surf: 0.0 });
        }
    }
    for i in 0..seg {
        let k = base + i * 2;
        m.idx.extend_from_slice(&[k, k + 2, k + 3, k, k + 3, k + 1]);
    }
}

/// A spray of leaves: a pointed four-cornered sheet seen from both sides, lit by `n`.
fn spray(m: &mut MeshData, p: Vec3, along: Vec3, across: Vec3, n: Vec3, c: [f32; 3], ao: f32) {
    let b = m.verts.len() as u32;
    for (q, k) in [(p - along * 0.5, 0.8), (p + across * 0.5 + along * 0.08, 1.0), (p + along * 0.5, 1.12), (p - across * 0.5 + along * 0.08, 1.0)] {
        m.verts.push(Vertex { pos: q.into(), nrm: n.into(), col: [(c[0] * k).min(1.0), (c[1] * k).min(1.0), (c[2] * k).min(1.0), ao], surf: 0.0 });
    }
    m.idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3, b + 2, b + 1, b, b + 3, b + 2, b]);
}

/// Leaves over a clump at `c` of radius `r` (flattened), `n` of them `size` long.
#[allow(clippy::too_many_arguments)]
fn clump(m: &mut MeshData, g: &mut Rng, c: Vec3, r: f32, n: usize, size: f32, leaf: u32, crown: Vec3) {
    for _ in 0..n {
        let d = g.dir();
        let out = r * (0.62 + 0.42 * g.f());
        let p = c + d * Vec3::new(out, out * 0.8, out);
        // (lit as the clump's round, a little by the whole crown's)
        let nrm = (d + (p - crown).normalize_or(Vec3::Y) * 0.5 + Vec3::Y * 0.25).normalize_or(Vec3::Y);
        let t = (g.dir() + d * 0.35 - Vec3::Y * 0.3).normalize_or(Vec3::X);
        let w = t.cross(g.dir()).normalize_or(Vec3::Z);
        // deep in the crown and underneath it is darker
        let deep = ((out / r - 0.6) * 1.4).clamp(0.0, 0.5) + 0.3 + 0.25 * (d.y * 0.5 + 0.5);
        let k = size * (0.7 + 0.6 * g.f());
        spray(m, p, t * k, w * k * 0.62, nrm, col(leaf, 0.75 + 0.45 * g.f()), deep.min(1.0));
    }
}

/// Mesh `i` (`index`).
pub fn build(i: usize) -> MeshData {
    let (lod, shape, kind) = (i % LODS, i / LODS % SHAPES, i / LODS / SHAPES);
    let k = &PLANTS[kind];
    let mut m = MeshData::default();
    let mut g = Rng((kind * 31 + shape * 7) as i32 + 1, 0);
    let (share, big) = (LEAVES[lod], (1.0 / LEAVES[lod]).sqrt());
    let seg = [11u32, 5, 3][lod];
    let bark = |g: &mut Rng| col(k.trunk, 0.85 + 0.3 * g.f());
    match k.form {
        Form::Broadleaf => {
            let lean = Vec3::new(g.s(), 0.0, g.s()) * 0.05;
            let fork = Vec3::Y * (0.3 + 0.08 * g.f()) + lean;
            let bc = bark(&mut g);
            limb(&mut m, Vec3::NEG_Y * 0.03, Vec3::Y * 0.05, 0.042, 0.027, seg, bc);
            limb(&mut m, Vec3::Y * 0.05, fork, 0.027, 0.02, seg, bc);
            let crown = Vec3::new(lean.x, 1.0 - k.crown * 0.95, lean.z);
            let n = 7;
            let mut cs = vec![(crown + Vec3::Y * k.crown * 0.42, k.crown * 0.55)];
            for j in 0..n {
                let a = (j as f32 + 0.6 * g.f()) / n as f32 * std::f32::consts::TAU;
                let r = k.crown * (0.5 + 0.18 * g.f());
                cs.push((crown + Vec3::new(a.cos() * r, k.crown * (0.3 * g.s() - 0.12), a.sin() * r), k.crown * (0.4 + 0.14 * g.f())));
            }
            for &(c, r) in &cs {
                if lod < 2 {
                    let mid = fork.lerp(c, 0.5) + Vec3::Y * 0.02;
                    limb(&mut m, fork - Vec3::Y * 0.01, mid, 0.013, 0.008, 5, bc);
                    limb(&mut m, mid, c, 0.008, 0.003, 4, bc);
                }
                clump(&mut m, &mut g, c, r, (200.0 * share).ceil() as usize, 0.036 * big, k.leaf, crown);
            }
        }
        Form::Conifer => {
            let bc = bark(&mut g);
            limb(&mut m, Vec3::NEG_Y * 0.03, Vec3::Y * 0.96, 0.024, 0.003, seg, bc);
            let rows = [17, 13, 8][lod];
            for j in 0..rows {
                let t = j as f32 / (rows - 1) as f32;
                let y = 0.16 + 0.8 * t;
                let r = k.crown * (1.0 - t).powf(0.8) * (0.9 + 0.2 * g.f()) + 0.018;
                let n = [11, 7, 5][lod];
                let turn = g.f() * std::f32::consts::TAU;
                for q in 0..n {
                    let a = turn + (q as f32 + 0.35 * g.s()) / n as f32 * std::f32::consts::TAU;
                    let d = Vec3::new(a.cos(), 0.0, a.sin());
                    let len = r * (0.8 + 0.35 * g.f());
                    // boughs hang, lighter at the tips
                    let along = (d - Vec3::Y * (0.5 - 0.35 * t)) * len;
                    let side = Vec3::new(-d.z, 0.0, d.x);
                    let w = (len * 0.55 + 0.012) * if lod == 2 { 1.5 } else { 1.0 };
                    let c = col(k.leaf, 0.7 + 0.5 * g.f());
                    for tilt in [-0.45f32, 0.45].into_iter().take(if lod == 2 { 1 } else { 2 }) {
                        let across = (side + Vec3::Y * tilt) * w;
                        spray(&mut m, Vec3::Y * y + along * 0.52, along, across, (d + Vec3::Y * 0.75).normalize(), c, 0.55 + 0.4 * t);
                    }
                }
            }
        }
        Form::Bush => {
            let n = 4;
            let r0 = k.crown * 0.5;
            for j in 0..n {
                let a = (j as f32 + g.f()) / n as f32 * std::f32::consts::TAU;
                let c = Vec3::new(a.cos() * r0 * 0.75, 0.22 + 0.24 * j as f32 / (n - 1) as f32 + 0.05 * g.f(), a.sin() * r0 * 0.75);
                let r = r0 * (0.75 + 0.25 * g.f());
                clump(&mut m, &mut g, c, r, (110.0 * share).ceil() as usize, 0.12 * big, k.leaf, Vec3::Y * 0.2);
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every mesh stands on the ground, is as high as it says and gets cheaper with distance.
    #[test]
    fn plants_are_unit_high_and_cheaper_far_off() {
        assert_eq!(ROWS, PLANTS.len());
        for i in 0..MESHES {
            let m = build(i);
            let hi = m.verts.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
            let lo = m.verts.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
            assert!((0.7..1.25).contains(&hi) && (-0.35..0.1).contains(&lo), "mesh {i}: {lo}..{hi}");
            assert!(m.idx.len() / 3 < 7500, "mesh {i}: {} triangles", m.idx.len() / 3);
            if i % LODS > 0 {
                assert!(m.idx.len() < build(i - 1).idx.len(), "mesh {i} is no cheaper than the nearer one");
            }
        }
        assert_eq!(index(0, 5, 10.0) + 1, index(0, 5, 100.0));
    }
}
