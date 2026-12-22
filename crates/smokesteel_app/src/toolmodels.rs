//! First-person tool and weapon models: one mesh per tool, built once at start from a handful of shapes (bevelled
//! boxes, turned profiles, cut-out plates, bent tubes) with a finish per part. The finishes are rows after the
//! material table (`FINISHES`), with no world-space grain (it would swim as the tool moves). The tool points along
//! -z, y is up; the origin is where the old box models had theirs, so swings and recoil are unchanged.

use crate::mesh::{MeshData, Vertex};
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};

const HP: f32 = std::f32::consts::FRAC_PI_2;
const TAU: f32 = std::f32::consts::TAU;

/// Roughness, metalness, glow of each finish.
pub const FINISHES: [(f32, f32, f32); 8] = [(0.38, 0.0, 0.0), (0.26, 0.9, 0.0), (0.42, 0.75, 0.0), (0.9, 0.0, 0.0), (0.5, 0.0, 0.0), (0.58, 0.0, 0.0), (0.4, 0.0, 1.8), (0.95, 0.0, 0.0)];
const PAINT: u8 = 0;
const STEEL: u8 = 1;
const GUN: u8 = 2;
const RUBBER: u8 = 3;
const WOOD: u8 = 4;
const PLASTIC: u8 = 5;
const GLOW: u8 = 6;
const CLOTH: u8 = 7;

/// Colour and finish.
type Look = (u32, u8);
const DARK: Look = (0x24272b, GUN);
const BLACK: Look = (0x17181a, RUBBER);
const POLY: Look = (0x2b2e32, PLASTIC);
const BARE: Look = (0xa9adb2, STEEL);
const WORN: Look = (0x6c7076, STEEL);
const BRASS: Look = (0xc79a45, STEEL);
const GLOVE: Look = (0x3a3530, CLOTH);
const PAD: Look = (0x22201e, RUBBER);
const SLEEVE: Look = (0x3d4650, CLOTH);

struct B {
    m: MeshData,
    /// With the gloved hand holding it (in the player's hands; not on the ground or in an icon).
    hands: bool,
}

fn v(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(x, y, z)
}

fn at(p: Vec3, rx: f32, ry: f32, rz: f32) -> Mat4 {
    Mat4::from_rotation_translation(Quat::from_euler(EulerRot::XYZ, rx, ry, rz), p)
}

impl B {
    /// A convex face with a normal per corner, turned to look along their sum.
    fn face(&mut self, x: &Mat4, p: &[Vec3], n: &[Vec3], l: Look) {
        let c = crate::render::hex(l.0);
        let surf = (smokesteel_core::material::MATERIALS.len() + l.1 as usize) as f32;
        let base = self.m.verts.len() as u32;
        let out: Vec3 = n.iter().copied().sum();
        for (p, n) in p.iter().zip(n) {
            self.m.verts.push(Vertex { pos: x.transform_point3(*p).into(), nrm: x.transform_vector3(*n).normalize_or_zero().into(), col: [c[0], c[1], c[2], 1.0], surf });
        }
        for i in 1..p.len() as u32 - 1 {
            let (a, b) = (p[i as usize] - p[0], p[i as usize + 1] - p[0]);
            let (j, k) = if a.cross(b).dot(out) >= 0.0 { (i, i + 1) } else { (i + 1, i) };
            self.m.idx.extend_from_slice(&[base, base + j, base + k]);
        }
    }

    /// A box with rounded-off edges `e` wide.
    fn block(&mut self, size: [f32; 3], e: f32, x: Mat4, l: Look) {
        let h = Vec3::from(size) * 0.5;
        let e = e.min(h.min_element() * 0.9);
        let ax = [Vec3::X, Vec3::Y, Vec3::Z];
        // corner `s`'s point on the face along axis `a`
        let pt = |s: Vec3, a: usize| (h - (Vec3::ONE - ax[a]) * e) * s;
        let sg = |i: usize| v(if i & 1 == 0 { -1.0 } else { 1.0 }, if i & 2 == 0 { -1.0 } else { 1.0 }, if i & 4 == 0 { -1.0 } else { 1.0 });
        for a in 0..3 {
            let (b, c) = ((a + 1) % 3, (a + 2) % 3);
            for s in [-1.0, 1.0] {
                let q = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(p, r)| pt(ax[a] * s + ax[b] * p + ax[c] * r, a));
                self.face(&x, &q, &[ax[a] * s; 4], l);
                // the edge between faces a and b, along c
                for t in [-1.0, 1.0] {
                    let (k0, k1) = (ax[a] * s + ax[b] * t - ax[c], ax[a] * s + ax[b] * t + ax[c]);
                    self.face(&x, &[pt(k0, a), pt(k1, a), pt(k1, b), pt(k0, b)], &[ax[a] * s, ax[a] * s, ax[b] * t, ax[b] * t], l);
                }
            }
        }
        for i in 0..8 {
            let s = sg(i);
            self.face(&x, &[pt(s, 0), pt(s, 1), pt(s, 2)], &[Vec3::X * s.x, Vec3::Y * s.y, Vec3::Z * s.z], l);
        }
    }

    /// `block` at a place, tipped `rx` about x.
    fn bx(&mut self, size: [f32; 3], p: [f32; 3], rx: f32, l: Look) {
        let e = (size[0].min(size[1]).min(size[2]) * 0.18).min(0.006);
        self.block(size, e, at(p.into(), rx, 0.0, 0.0), l);
    }

    /// A turned part: `prof` is (distance along -z, radius) from back to front; open where the ends have a radius
    /// are closed flat.
    fn turn(&mut self, prof: &[(f32, f32)], seg: usize, x: Mat4, l: Look) {
        let dir = |i: usize| {
            let a = i as f32 / seg as f32 * TAU;
            v(a.cos(), a.sin(), 0.0)
        };
        for w in prof.windows(2) {
            let ((t0, r0), (t1, r1)) = (w[0], w[1]);
            // out, tipped by the slope (-z is forward)
            let (dt, dr) = (t1 - t0, r1 - r0);
            for i in 0..seg {
                let (a, b) = (dir(i), dir(i + 1));
                let n = |d: Vec3| (d * dt + Vec3::Z * dr).normalize_or_zero();
                let (z0, z1) = (Vec3::Z * -t0, Vec3::Z * -t1);
                if r0 > 0.0 && r1 > 0.0 {
                    self.face(&x, &[a * r0 + z0, b * r0 + z0, b * r1 + z1, a * r1 + z1], &[n(a), n(b), n(b), n(a)], l);
                } else if r0 > 0.0 {
                    self.face(&x, &[a * r0 + z0, b * r0 + z0, z1], &[n(a), n(b), n(a + b)], l);
                } else {
                    self.face(&x, &[z0, b * r1 + z1, a * r1 + z1], &[n(a + b), n(b), n(a)], l);
                }
            }
        }
        for (k, s) in [(0, 1.0), (prof.len() - 1, -1.0)] {
            let (t, r) = prof[k];
            if r > 0.0 {
                let p: Vec<Vec3> = (0..seg).map(|i| dir(i) * r - Vec3::Z * t).collect();
                self.face(&x, &p, &vec![Vec3::Z * s; seg], l);
            }
        }
    }

    /// A plain rod along -z from `z0` (metres back is +) with softened ends.
    fn rod(&mut self, r: f32, z0: f32, z1: f32, xy: [f32; 2], l: Look) {
        let e = (r * 0.2).min(0.004);
        let n = (z0 - z1).abs();
        self.turn(&[(0.0, r - e), (e, r), (n - e, r), (n, r - e)], 20, at(v(xy[0], xy[1], z0), 0.0, 0.0, 0.0), l);
    }

    /// A gun barrel with a dark bore.
    fn barrel(&mut self, r: f32, z0: f32, z1: f32, xy: [f32; 2], l: Look) {
        self.rod(r, z0, z1, xy, l);
        self.turn(&[(0.0, r * 0.62), (0.0006, r * 0.62)], 16, at(v(xy[0], xy[1], z1), 0.0, 0.0, 0.0), (0x050505, RUBBER));
    }

    /// A plate cut to `poly` (z, y) and `w` thick in x, its edges bevelled by `e`.
    fn plate(&mut self, poly: &[(f32, f32)], w: f32, e: f32, x: Mat4, l: Look) {
        let mut p: Vec<Vec2> = poly.iter().map(|q| Vec2::new(q.0, q.1)).collect();
        let area: f32 = (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum();
        if area < 0.0 {
            p.reverse();
        }
        let n = p.len();
        let side = |i: usize| {
            let d = p[(i + 1) % n] - p[i];
            Vec2::new(d.y, -d.x).normalize_or_zero()
        };
        let inner: Vec<Vec2> = (0..n)
            .map(|i| {
                let (a, b) = (side((i + n - 1) % n), side(i));
                let m = (a + b).normalize_or_zero();
                p[i] - m * (e / m.dot(b).max(0.4))
            })
            .collect();
        let to = |q: Vec2, x: f32| v(x, q.y, q.x);
        let h = w * 0.5;
        for i in 0..n {
            let j = (i + 1) % n;
            let s = side(i);
            let sn = v(0.0, s.y, s.x);
            self.face(&x, &[to(p[i], -h + e), to(p[j], -h + e), to(p[j], h - e), to(p[i], h - e)], &[sn; 4], l);
            for k in [-1.0f32, 1.0] {
                let nx = Vec3::X * k;
                self.face(&x, &[to(p[i], (h - e) * k), to(p[j], (h - e) * k), to(inner[j], h * k), to(inner[i], h * k)], &[sn, sn, nx, nx], l);
            }
        }
        // the flat sides, ear by ear
        let mut left: Vec<usize> = (0..n).collect();
        while left.len() > 2 {
            let m = left.len();
            let ear = (0..m).find(|&i| {
                let (a, b, c) = (inner[left[(i + m - 1) % m]], inner[left[i]], inner[left[(i + 1) % m]]);
                (b - a).perp_dot(c - b) > 0.0 && !left.iter().any(|&k| {
                    let q = inner[k];
                    q != a && q != b && q != c && (b - a).perp_dot(q - a) >= 0.0 && (c - b).perp_dot(q - b) >= 0.0 && (a - c).perp_dot(q - c) >= 0.0
                })
            });
            let i = ear.unwrap_or(0);
            let t = [left[(i + m - 1) % m], left[i], left[(i + 1) % m]].map(|k| inner[k]);
            for k in [-1.0f32, 1.0] {
                self.face(&x, &t.map(|q| to(q, h * k)), &[Vec3::X * k; 3], l);
            }
            left.remove(i);
        }
    }

    /// A round bar bent along `path` (hoses, hooks, wire), its radius going from `r0` to `r1`.
    fn tube(&mut self, path: &[Vec3], r0: f32, r1: f32, seg: usize, l: Look) {
        let x = Mat4::IDENTITY;
        let n = path.len();
        let mut side = Vec3::X;
        let mut rings: Vec<(Vec<Vec3>, Vec<Vec3>)> = Vec::new();
        for i in 0..n {
            let d = (path[(i + 1).min(n - 1)] - path[i.max(1) - 1]).normalize_or_zero();
            side = (side - d * side.dot(d)).normalize_or(d.any_orthonormal_vector());
            let up = d.cross(side);
            let r = r0 + (r1 - r0) * i as f32 / (n - 1) as f32;
            let ns: Vec<Vec3> = (0..seg).map(|k| { let a = k as f32 / seg as f32 * TAU; side * a.cos() + up * a.sin() }).collect();
            rings.push((ns.iter().map(|q| path[i] + *q * r).collect(), ns));
        }
        for w in rings.windows(2) {
            for k in 0..seg {
                let j = (k + 1) % seg;
                self.face(&x, &[w[0].0[k], w[0].0[j], w[1].0[j], w[1].0[k]], &[w[0].1[k], w[0].1[j], w[1].1[j], w[1].1[k]], l);
            }
        }
        for (i, s) in [(0, -1.0), (n - 1, 1.0)] {
            let d = (path[(i + 1).min(n - 1)] - path[i.max(1) - 1]).normalize_or_zero() * s;
            self.face(&x, &rings[i].0.clone(), &vec![d; seg], l);
        }
    }

    /// A smooth curve through `p` as a tube.
    fn hose(&mut self, p: &[[f32; 3]], r: f32, l: Look) {
        let q: Vec<Vec3> = p.iter().map(|&a| a.into()).collect();
        self.tube(&curve(&q, 6), r, r, 10, l);
    }

    /// Screw or rivet heads on the sides (x = ±`x`).
    fn screws(&mut self, x: f32, at_: &[(f32, f32)], r: f32, l: Look) {
        for &(z, y) in at_ {
            for s in [-1.0f32, 1.0] {
                self.turn(&[(0.0, r), (r * 0.35, r), (r * 0.6, r * 0.7)], 10, at(v(x * s, y, z), 0.0, -HP * s, 0.0), l);
            }
        }
    }

    /// Slots or ribs in a row along z.
    fn ribs(&mut self, size: [f32; 3], p: [f32; 3], step: f32, n: usize, l: Look) {
        for i in 0..n {
            self.bx(size, [p[0], p[1], p[2] - step * i as f32], 0.0, l);
        }
    }

    /// A gloved fist round a bar `r` thick through `x`'s y axis, knuckles toward its -z, and the forearm back to the
    /// lower right of the view.
    fn fist(&mut self, x: Mat4, r: f32) {
        if !self.hands {
            return;
        }
        let arc = |y: f32, r: f32, a0: f32, a1: f32| -> Vec<Vec3> {
            (0..=8).map(|i| { let a = a0 + (a1 - a0) * i as f32 / 8.0; x.transform_point3(v(a.sin() * r, y, -a.cos() * r)) }).collect()
        };
        for i in 0..4 {
            let y = 0.032 - i as f32 * 0.0215;
            let k = [0.0105, 0.0112, 0.0108, 0.0095][i];
            self.tube(&arc(y, r + 0.008, 2.3, -1.9), k, k * 0.9, 10, GLOVE);
            // a pad on each knuckle
            let a = 0.95f32;
            let q = x * Mat4::from_rotation_translation(Quat::from_rotation_y(-a), v(a.sin() * (r + 0.017), y, -a.cos() * (r + 0.017)));
            self.block([0.02, 0.015, 0.008], 0.003, q, PAD);
        }
        self.tube(&arc(0.052, r + 0.009, 2.6, 5.0), 0.0125, 0.0105, 10, GLOVE);
        let palm = x * at(v(r * 0.55 + 0.006, 0.0, r + 0.014), 0.0, 0.35, 0.0);
        self.block([0.05, 0.094, 0.03], 0.012, palm, GLOVE);
        let wrist = x.transform_point3(v(0.012, -0.012, r + 0.03));
        let elbow = wrist + v(0.075, -0.25, 0.27);
        let d = elbow - wrist;
        self.tube(&[wrist - d * 0.04, wrist + d * 0.12, wrist + d * 0.2], 0.026, 0.031, 14, GLOVE);
        self.tube(&[wrist + d * 0.16, wrist + d * 0.21], 0.035, 0.035, 14, PAD);
        self.tube(&[wrist + d * 0.2, wrist + d * 0.45, wrist + d * 0.7, elbow], 0.034, 0.048, 14, SLEEVE);
    }

    /// A pistol grip with trigger and guard, its top at `p` (metres), and the hand on it.
    fn grip(&mut self, z: f32, y: f32, l: Look) {
        let x = at(v(0.0, y, z), 0.0, 0.0, 0.0);
        self.plate(&[(0.028, 0.006), (0.052, -0.1), (0.05, -0.112), (0.008, -0.118), (0.0, -0.108), (-0.022, 0.006)], 0.034, 0.007, x, l);
        self.plate(&[(-0.026, 0.0), (-0.03, -0.012), (-0.021, -0.03), (-0.027, -0.03), (-0.037, -0.012), (-0.036, 0.0)], 0.008, 0.001, x, BARE);
        self.hose(&[[0.0, y, z - 0.07], [0.0, y - 0.03, z - 0.068], [0.0, y - 0.04, z - 0.04], [0.0, y - 0.036, z - 0.01]], 0.0035, l);
        self.fist(at(v(0.0, y - 0.056, z + 0.014), -0.22, 0.0, 0.0), 0.02);
    }
}

/// Points of a smooth curve through `p`, `k` a span.
fn curve(p: &[Vec3], k: usize) -> Vec<Vec3> {
    let n = p.len();
    let g = |i: i32| p[i.clamp(0, n as i32 - 1) as usize];
    let mut out = Vec::new();
    for i in 0..n as i32 - 1 {
        let (a, b, c, d) = (g(i - 1), g(i), g(i + 1), g(i + 2));
        for j in 0..k {
            let t = j as f32 / k as f32;
            out.push(0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t));
        }
    }
    out.push(p[n - 1]);
    out
}

/// A haft along z held by the fist near its back end.
fn haft_hand(b: &mut B, z: f32, r: f32) {
    b.fist(at(v(0.0, 0.0, z), -HP, 0.0, 0.0), r);
}

fn crowbar(b: &mut B) {
    let red: Look = (0x86201c, PAINT);
    let bar = curve(&[v(0.0, 0.0, -0.12), v(0.0, 0.0, -0.24), v(0.0, 0.0, -0.46), v(0.0, 0.02, -0.535), v(0.0, 0.075, -0.56), v(0.0, 0.115, -0.525)], 7);
    b.tube(&bar, 0.0145, 0.0135, 8, red);
    // the claw: bare, flattened and split
    for s in [-1.0f32, 1.0] {
        b.plate(&[(-0.53, 0.106), (-0.515, 0.124), (-0.462, 0.098), (-0.44, 0.07), (-0.446, 0.068), (-0.475, 0.09)], 0.011, 0.002, at(v(0.0085 * s, 0.0, 0.0), 0.0, 0.05 * s, 0.0), BARE);
    }
    // chisel end behind the hand, worn paint at the bend
    b.plate(&[(0.09, 0.014), (0.16, 0.002), (0.16, -0.003), (0.09, -0.014)], 0.03, 0.003, Mat4::IDENTITY, BARE);
    b.tube(&bar[27..31], 0.0149, 0.0148, 8, WORN);
    b.tube(&[v(0.0, 0.0, 0.105), v(0.0, 0.0, -0.13)], 0.0172, 0.0172, 12, BLACK);
    for i in 0..7 {
        b.rod(0.0186, 0.062 - i as f32 * 0.029, 0.054 - i as f32 * 0.029, [0.0, 0.0], BLACK);
    }
    haft_hand(b, -0.03, 0.017);
}

fn wood_haft(b: &mut B, z0: f32, z1: f32, col: u32) {
    let n = z0 - z1;
    b.turn(&[(0.0, 0.017), (0.012, 0.0225), (0.035, 0.0215), (0.09, 0.0175), (n * 0.6, 0.0165), (n, 0.0195)], 18, at(v(0.0, 0.0, z0), 0.0, 0.0, 0.0), (col, WOOD));
    // grain lines
    for i in 0..9 {
        let a = i as f32 * 0.7 + 0.2;
        let (z, l) = (z0 - 0.08 - (i as f32 * 0.137) % (n * 0.7), 0.1 + 0.03 * (i % 3) as f32);
        let p = |t: f32| v(a.cos() * 0.0172, a.sin() * 0.0172, z - l * t);
        b.tube(&[p(0.0), p(0.5), p(1.0)], 0.0008, 0.0012, 5, (0x5d3a1c, WOOD));
    }
}

fn sledge(b: &mut B) {
    wood_haft(b, 0.15, -0.6, 0x9a6a3a);
    let head: Look = (0x4a4f56, GUN);
    // an eight-sided head across the haft, its faces ground bright
    let x = at(v(0.125, 0.0, -0.54), 0.0, HP, 0.0);
    b.turn(&[(0.0, 0.046), (0.008, 0.054)], 8, x, BARE);
    b.turn(&[(0.008, 0.054), (0.05, 0.054), (0.075, 0.047), (0.175, 0.047), (0.2, 0.054), (0.242, 0.054)], 8, x, head);
    b.turn(&[(0.242, 0.054), (0.25, 0.046)], 8, x, BARE);
    b.block([0.05, 0.05, 0.1], 0.008, at(v(0.0, 0.0, -0.54), 0.0, 0.0, 0.0), head);
    b.bx([0.006, 0.03, 0.012], [0.0, 0.0, -0.598], 0.0, BARE);
    b.rod(0.0205, -0.45, -0.485, [0.0, 0.0], BLACK);
    b.rod(0.0235, 0.13, -0.02, [0.0, 0.0], BLACK);
    haft_hand(b, 0.05, 0.0225);
}

fn pickaxe(b: &mut B) {
    wood_haft(b, 0.14, -0.62, 0x8a5a32);
    let head: Look = (0x565b62, GUN);
    // the curved head: a point one way, a chisel the other
    b.plate(&[(-0.545, 0.03), (-0.535, 0.12), (-0.505, 0.205), (-0.49, 0.225), (-0.52, 0.215), (-0.565, 0.13), (-0.615, 0.03), (-0.615, -0.03), (-0.575, -0.12), (-0.535, -0.195), (-0.518, -0.19), (-0.54, -0.11), (-0.545, -0.03)], 0.034, 0.008, Mat4::IDENTITY, head);
    b.plate(&[(-0.505, 0.2), (-0.47, 0.262), (-0.522, 0.212)], 0.022, 0.006, Mat4::IDENTITY, BARE);
    b.plate(&[(-0.512, -0.18), (-0.485, -0.24), (-0.492, -0.244), (-0.54, -0.186)], 0.05, 0.003, Mat4::IDENTITY, BARE);
    b.block([0.05, 0.062, 0.085], 0.01, at(v(0.0, 0.0, -0.58), 0.0, 0.0, 0.0), head);
    b.bx([0.006, 0.026, 0.01], [0.0, 0.0, -0.627], 0.0, BARE);
    b.rod(0.0205, 0.12, -0.02, [0.0, 0.0], BLACK);
    haft_hand(b, 0.045, 0.021);
}

fn gauge(b: &mut B, p: Vec3, r: f32) {
    let x = at(p, -HP * 0.5, 0.0, 0.0);
    // faces up and back at the eye
    let back = x * at(Vec3::ZERO, 0.0, std::f32::consts::PI, 0.0);
    b.turn(&[(0.0, r), (0.01, r), (0.013, r * 0.86)], 18, back, BRASS);
    b.turn(&[(0.0, r * 0.84), (0.0135, r * 0.84)], 18, back, (0xe9e6da, PLASTIC));
    b.bx_at([0.0015, r * 0.8, 0.0008], back * at(v(r * 0.18, r * 0.2, -0.0142), 0.0, 0.0, 0.7), (0xb01818, PLASTIC));
}

impl B {
    fn bx_at(&mut self, size: [f32; 3], x: Mat4, l: Look) {
        self.block(size, size[0].min(size[1]).min(size[2]) * 0.15, x, l);
    }
}

fn torch(b: &mut B) {
    let red: Look = (0xb5342a, PAINT);
    b.turn(&[(0.0, 0.025), (0.012, 0.043), (0.028, 0.05), (0.19, 0.05), (0.212, 0.04), (0.226, 0.022), (0.24, 0.02)], 26, at(v(0.0, -0.02, 0.07), 0.0, 0.0, 0.0), red);
    b.rod(0.0508, -0.0, -0.03, [0.0, -0.02], (0xe8dcc0, PAINT));
    b.rod(0.024, -0.168, -0.19, [0.0, -0.02], BRASS);
    b.block([0.034, 0.05, 0.036], 0.005, at(v(0.0, 0.005, -0.2), 0.0, 0.0, 0.0), BRASS);
    // valve knob, gauge, gooseneck burner tube with a flared, slotted tip
    b.turn(&[(0.0, 0.007), (0.016, 0.007), (0.018, 0.015), (0.028, 0.015), (0.03, 0.012)], 9, at(v(0.015, 0.0, -0.2), 0.0, -HP, 0.0), (0x1e1f21, PLASTIC));
    gauge(b, v(0.0, 0.045, -0.195), 0.017);
    b.hose(&[[0.0, 0.01, -0.215], [0.0, 0.012, -0.25], [0.0, 0.028, -0.29], [0.0, 0.03, -0.34], [0.0, 0.03, -0.38]], 0.0075, BRASS);
    b.turn(&[(0.0, 0.009), (0.012, 0.0145), (0.05, 0.0145), (0.054, 0.0165), (0.068, 0.0165)], 18, at(v(0.0, 0.03, -0.37), 0.0, 0.0, 0.0), BARE);
    b.rod(0.0115, -0.437, -0.4385, [0.0, 0.03], (0x151515, RUBBER));
    b.fist(at(v(0.0, -0.02, 0.0), -HP, 0.0, 0.0), 0.05);
}

fn pipe_bomb(b: &mut B) {
    let pipe: Look = (0x777c82, STEEL);
    b.rod(0.034, -0.165, -0.335, [0.0, 0.0], pipe);
    for (z, s) in [(-0.13, 1.0f32), (-0.37, -1.0)] {
        // threaded ends, then cast caps
        for i in 0..4 {
            b.rod(0.0352, z - s * (0.03 + i as f32 * 0.005), z - s * (0.0325 + i as f32 * 0.005) - 0.0005, [0.0, 0.0], WORN);
        }
        b.turn(&[(0.0, 0.036), (0.004, 0.042), (0.026, 0.042), (0.03, 0.038)], 8, at(v(0.0, 0.0, z + 0.015), 0.0, 0.0, 0.0), (0x3f4347, GUN));
    }
    for z in [-0.21, -0.29] {
        b.rod(0.0352, z, z - 0.018, [0.0, 0.0], (0x2a2a28, RUBBER));
    }
    // timer strapped on top, wires, fuse
    b.block([0.034, 0.018, 0.055], 0.003, at(v(0.0, 0.04, -0.25), 0.0, 0.0, 0.0), POLY);
    b.bx([0.022, 0.003, 0.02], [0.0, 0.0495, -0.243], 0.0, (0xff3a20, GLOW));
    b.hose(&[[0.012, 0.046, -0.277], [0.03, 0.05, -0.31], [0.02, 0.03, -0.35], [0.0, 0.03, -0.36]], 0.0018, (0xc02020, PLASTIC));
    b.hose(&[[-0.012, 0.046, -0.277], [-0.028, 0.055, -0.3], [-0.022, 0.034, -0.34], [0.0, 0.028, -0.365]], 0.0018, (0x2040b0, PLASTIC));
    b.hose(&[[0.0, 0.03, -0.13], [0.004, 0.06, -0.125], [-0.006, 0.085, -0.14], [0.006, 0.105, -0.13]], 0.0024, (0xcfc7b0, CLOTH));
    b.fist(at(v(0.0, 0.0, -0.165), -HP, 0.0, 0.0), 0.036);
}

fn charge(b: &mut B) {
    let clay: Look = (0xb9b08c, PLASTIC);
    let wrap: Look = (0x5b6a3a, PLASTIC);
    for i in 0..3 {
        let x = -0.066 + 0.066 * i as f32;
        b.block([0.062, 0.12, 0.05], 0.007, at(v(x, 0.0, -0.3), 0.0, 0.0, 0.0), wrap);
        b.block([0.056, 0.128, 0.044], 0.006, at(v(x, 0.0, -0.3), 0.0, 0.0, 0.0), clay);
    }
    for y in [-0.035, 0.035] {
        b.block([0.206, 0.016, 0.054], 0.002, at(v(0.0, y, -0.3), 0.0, 0.0, 0.0), (0x26282a, RUBBER));
    }
    b.block([0.08, 0.052, 0.02], 0.004, at(v(0.0, 0.0, -0.265), 0.0, 0.0, 0.0), POLY);
    b.bx([0.045, 0.018, 0.003], [-0.006, 0.01, -0.2545], 0.0, (0xff2a10, GLOW));
    for i in 0..3 {
        b.bx([0.01, 0.008, 0.004], [-0.022 + 0.016 * i as f32, -0.013, -0.2545], 0.0, (0x8a8f95, PLASTIC));
    }
    b.turn(&[(0.0, 0.004), (0.004, 0.003)], 10, at(v(0.03, 0.01, -0.255), 0.0, std::f32::consts::PI, 0.0), (0x30ff50, GLOW));
    b.hose(&[[0.03, -0.02, -0.262], [0.06, -0.03, -0.255], [0.075, 0.0, -0.262], [0.07, 0.03, -0.275]], 0.002, (0xc02020, PLASTIC));
    b.hose(&[[-0.03, -0.02, -0.262], [-0.055, -0.035, -0.252], [-0.075, 0.0, -0.262], [-0.066, 0.03, -0.275]], 0.002, (0xd0b020, PLASTIC));
    b.fist(at(v(0.108, -0.02, -0.3), 0.0, -0.3, 0.0), 0.016);
}

fn lance(b: &mut B) {
    b.rod(0.0125, 0.0, -0.84, [0.0, 0.0], WORN);
    for i in 0..5 {
        b.rod(0.0142, -0.79 - 0.011 * i as f32, -0.796 - 0.011 * i as f32, [0.0, 0.0], (0x3b2f28, GUN));
    }
    // heat shield, collar, body
    b.turn(&[(0.0, 0.016), (0.004, 0.05), (0.007, 0.05), (0.012, 0.016)], 24, at(v(0.0, 0.0, -0.3), 0.0, 0.0, 0.0), BARE);
    b.turn(&[(0.0, 0.022), (0.01, 0.026), (0.05, 0.026), (0.06, 0.016), (0.09, 0.016)], 18, at(v(0.0, 0.0, -0.05), 0.0, 0.0, 0.0), BRASS);
    b.block([0.052, 0.062, 0.2], 0.01, at(v(0.0, -0.005, 0.05), 0.0, 0.0, 0.0), POLY);
    b.screws(0.0262, &[(0.12, 0.012), (0.12, -0.022), (-0.02, 0.012), (-0.02, -0.022)], 0.0045, BARE);
    b.ribs([0.056, 0.03, 0.005], [0.0, 0.0, 0.09], 0.012, 5, BLACK);
    gauge(b, v(0.0, 0.045, 0.02), 0.019);
    // oxygen bottle alongside, strapped, with its hose
    b.turn(&[(0.0, 0.03), (0.014, 0.046), (0.24, 0.046), (0.27, 0.03), (0.285, 0.014), (0.31, 0.014)], 24, at(v(0.078, -0.07, 0.2), 0.0, 0.0, 0.0), (0x8f2d1d, PAINT));
    for z in [0.13, -0.0] {
        b.rod(0.0475, z, z - 0.016, [0.078, -0.07], (0x26282a, RUBBER));
    }
    b.rod(0.018, -0.102, -0.118, [0.078, -0.07], BRASS);
    b.hose(&[[0.078, -0.07, -0.115], [0.08, -0.07, -0.18], [0.045, -0.05, -0.2], [0.012, -0.02, -0.14], [0.0, -0.01, -0.1]], 0.006, BLACK);
    b.grip(0.04, -0.034, POLY);
}

fn rifle(b: &mut B) {
    let rec: Look = (0x2e3135, GUN);
    let tan: Look = (0x6f604a, PLASTIC);
    // receiver: a lower and an upper, a rail on top
    b.plate(&[(0.03, 0.012), (0.03, -0.02), (-0.03, -0.03), (-0.075, -0.034), (-0.155, -0.034), (-0.165, -0.012), (-0.165, 0.012)], 0.036, 0.004, Mat4::IDENTITY, rec);
    b.plate(&[(0.035, 0.012), (0.035, 0.036), (0.02, 0.044), (-0.17, 0.044), (-0.17, 0.012)], 0.034, 0.005, Mat4::IDENTITY, DARK);
    b.bx([0.016, 0.006, 0.42], [0.0, 0.047, -0.185], 0.0, rec);
    b.ribs([0.021, 0.006, 0.0055], [0.0, 0.052, 0.018], 0.0102, 41, rec);
    // ejection port with the bolt showing, forward assist, pins, selector, charging handle
    b.bx([0.002, 0.018, 0.055], [0.0175, 0.028, -0.075], 0.0, (0x101113, RUBBER));
    b.bx([0.003, 0.012, 0.04], [0.0176, 0.028, -0.071], 0.0, BARE);
    b.rod(0.0065, 0.018, -0.012, [0.021, 0.026], DARK);
    b.screws(0.0182, &[(0.018, -0.006), (-0.125, -0.01), (-0.045, -0.008)], 0.004, WORN);
    b.bx([0.044, 0.005, 0.018], [0.0, 0.0, 0.0], 0.3, WORN);
    b.bx([0.05, 0.007, 0.012], [0.0, 0.04, 0.036], 0.0, DARK);
    // handguard with vents, barrel, gas block and front sight, muzzle brake
    b.block([0.042, 0.048, 0.24], 0.01, at(v(0.0, 0.016, -0.29), 0.0, 0.0, 0.0), tan);
    for i in 0..6 {
        let z = -0.2 - 0.036 * i as f32;
        b.bx([0.0432, 0.009, 0.024], [0.0, 0.024, z], 0.0, (0x121315, RUBBER));
        b.bx([0.0432, 0.007, 0.024], [0.0, 0.006, z], 0.0, (0x121315, RUBBER));
    }
    b.barrel(0.0095, -0.4, -0.66, [0.0, 0.018], DARK);
    b.block([0.024, 0.034, 0.03], 0.004, at(v(0.0, 0.026, -0.44), 0.0, 0.0, 0.0), rec);
    b.plate(&[(-0.43, 0.042), (-0.437, 0.074), (-0.443, 0.074), (-0.455, 0.042)], 0.005, 0.001, Mat4::IDENTITY, rec);
    b.barrel(0.0145, -0.655, -0.715, [0.0, 0.018], rec);
    for i in 0..3 {
        b.bx([0.0302, 0.007, 0.008], [0.0, 0.02, -0.67 - 0.015 * i as f32], 0.0, (0x0c0c0d, RUBBER));
    }
    // curved magazine
    b.plate(&[(-0.082, -0.03), (-0.08, -0.08), (-0.088, -0.13), (-0.104, -0.172), (-0.158, -0.155), (-0.146, -0.11), (-0.142, -0.07), (-0.143, -0.03)], 0.026, 0.004, Mat4::IDENTITY, DARK);
    for i in 0..4 {
        b.bx([0.0275, 0.003, 0.05], [0.0, -0.066 - 0.024 * i as f32, -0.113 - 0.005 * i as f32], -0.12 - 0.05 * i as f32, rec);
    }
    // stock on its buffer tube
    b.rod(0.0145, 0.16, 0.03, [0.0, 0.022], DARK);
    b.plate(&[(0.075, 0.04), (0.215, 0.042), (0.222, 0.03), (0.222, -0.085), (0.21, -0.092), (0.19, -0.08), (0.14, -0.012), (0.075, 0.0)], 0.032, 0.007, Mat4::IDENTITY, tan);
    b.bx([0.034, 0.13, 0.014], [0.0, -0.025, 0.228], 0.0, BLACK);
    // red-dot sight
    b.block([0.032, 0.012, 0.062], 0.003, at(v(0.0, 0.06, -0.075), 0.0, 0.0, 0.0), DARK);
    for (s, p) in [([0.004, 0.036, 0.03], [-0.017, 0.082, -0.085]), ([0.004, 0.036, 0.03], [0.017, 0.082, -0.085]), ([0.038, 0.004, 0.03], [0.0, 0.101, -0.085])] {
        b.bx(s, p, 0.0, DARK);
    }
    b.bx([0.0025, 0.0025, 0.0012], [0.0, 0.082, -0.09], 0.0, (0xff2010, GLOW));
    b.grip(0.012, -0.018, POLY);
}

fn water_gun(b: &mut B) {
    let blue: Look = (0x2f7fc4, PAINT);
    let yel: Look = (0xe0a12a, PAINT);
    b.turn(&[(0.0, 0.02), (0.012, 0.045), (0.03, 0.055), (0.2, 0.055), (0.222, 0.044), (0.235, 0.02)], 26, at(v(0.0, 0.075, 0.0), 0.0, 0.0, 0.0), blue);
    for z in [-0.05, -0.17] {
        b.rod(0.0565, z, z - 0.012, [0.0, 0.075], BARE);
    }
    b.rod(0.018, 0.022, -0.0, [0.0, 0.075], (0x1e1f21, PLASTIC));
    b.plate(&[(-0.02, 0.018), (-0.02, -0.04), (-0.2, -0.05), (-0.41, -0.03), (-0.43, 0.0), (-0.42, 0.018)], 0.052, 0.009, Mat4::IDENTITY, yel);
    b.screws(0.0262, &[(-0.05, -0.02), (-0.22, -0.03), (-0.39, -0.012)], 0.005, BARE);
    b.bx([0.0535, 0.014, 0.12], [0.0, -0.008, -0.29], 0.0, (0x26292c, PLASTIC));
    b.turn(&[(0.0, 0.026), (0.02, 0.022), (0.04, 0.0165), (0.17, 0.0165), (0.175, 0.022), (0.2, 0.022), (0.215, 0.017)], 20, at(v(0.0, 0.0, -0.42), 0.0, 0.0, 0.0), DARK);
    b.rod(0.0115, -0.634, -0.6365, [0.0, 0.0], (0x0a1c2c, RUBBER));
    b.rod(0.024, -0.6, -0.61, [0.0, 0.0], BRASS);
    // pump on its slide, hose from the tank
    b.rod(0.007, -0.25, -0.44, [0.0, -0.058], BARE);
    b.block([0.042, 0.04, 0.11], 0.012, at(v(0.0, -0.062, -0.34), 0.0, 0.0, 0.0), POLY);
    b.ribs([0.044, 0.042, 0.005], [0.0, -0.062, -0.3], 0.013, 7, BLACK);
    b.hose(&[[0.0, 0.075, -0.232], [0.02, 0.07, -0.29], [0.03, 0.03, -0.33], [0.012, 0.012, -0.37]], 0.007, (0x9fd0e8, PLASTIC));
    gauge(b, v(0.034, 0.035, -0.03), 0.015);
    b.grip(-0.1, -0.044, POLY);
}

/// The shared body of the sandbox tools: a moulded shell, side plates, a barrel shroud.
fn gadget(b: &mut B, body: Look, front: f32) {
    b.plate(&[(-0.02, 0.03), (-0.03, -0.03), (-0.08, -0.04), (front + 0.02, -0.032), (front, -0.01), (front, 0.022), (front + 0.05, 0.042), (-0.07, 0.046)], 0.056, 0.01, Mat4::IDENTITY, body);
    b.plate(&[(-0.06, 0.026), (-0.065, -0.016), (front + 0.05, -0.014), (front + 0.03, 0.012), (front + 0.06, 0.026)], 0.0595, 0.003, Mat4::IDENTITY, POLY);
    b.screws(0.0297, &[(-0.075, 0.016), (-0.075, -0.006), (front + 0.06, 0.004)], 0.004, BARE);
    b.ribs([0.03, 0.006, 0.006], [0.0, 0.046, -0.1], 0.013, 6, BLACK);
    b.grip(-0.1, -0.034, POLY);
}

fn object_gun(b: &mut B) {
    gadget(b, (0x3d6f8c, PAINT), -0.34);
    b.turn(&[(0.0, 0.03), (0.03, 0.034), (0.05, 0.034), (0.055, 0.027)], 22, at(v(0.0, 0.0, -0.33), 0.0, 0.0, 0.0), DARK);
    b.rod(0.022, -0.383, -0.388, [0.0, 0.0], (0x9fd8ff, GLOW));
    // three prongs round the emitter
    for i in 0..3 {
        let r = Mat4::from_rotation_z(i as f32 * TAU / 3.0);
        b.plate(&[(-0.35, 0.032), (-0.36, 0.048), (-0.42, 0.042), (-0.44, 0.024), (-0.435, 0.022), (-0.41, 0.034), (-0.37, 0.034)], 0.01, 0.002, r, BARE);
    }
    b.bx([0.032, 0.004, 0.05], [0.0, 0.043, -0.24], 0.0, (0x67c8ff, GLOW));
    b.hose(&[[0.03, 0.01, -0.12], [0.045, 0.02, -0.2], [0.042, 0.016, -0.28], [0.026, 0.01, -0.35]], 0.0045, BLACK);
}

fn remover(b: &mut B) {
    gadget(b, (0x5b6066, PAINT), -0.32);
    for i in 0..4 {
        b.rod(0.03 - 0.001 * i as f32, -0.32 - 0.013 * i as f32, -0.328 - 0.013 * i as f32, [0.0, 0.0], if i % 2 == 0 { DARK } else { BRASS });
    }
    b.rod(0.02, -0.32, -0.38, [0.0, 0.0], (0xff3a3a, GLOW));
    b.turn(&[(0.0, 0.028), (0.012, 0.034), (0.02, 0.034), (0.02, 0.026)], 22, at(v(0.0, 0.0, -0.375), 0.0, 0.0, 0.0), DARK);
    b.rod(0.024, -0.393, -0.3965, [0.0, 0.0], (0xff3030, GLOW));
    b.bx([0.016, 0.004, 0.06], [0.0, 0.0435, -0.23], 0.0, (0xff3a3a, GLOW));
    for s in [-1.0f32, 1.0] {
        b.hose(&[[0.028 * s, 0.0, -0.15], [0.043 * s, 0.01, -0.22], [0.03 * s, 0.0, -0.33]], 0.004, (0xa02020, PLASTIC));
    }
}

fn light_tool(b: &mut B) {
    gadget(b, (0xd9b640, PAINT), -0.3);
    b.turn(&[(0.0, 0.026), (0.02, 0.03), (0.055, 0.052), (0.075, 0.054), (0.078, 0.048)], 28, at(v(0.0, 0.0, -0.29), 0.0, 0.0, 0.0), DARK);
    b.rod(0.045, -0.364, -0.3695, [0.0, 0.0], (0xfff0c0, GLOW));
    for i in 0..3 {
        b.rod(0.0335 + 0.004 * i as f32, -0.303 - 0.011 * i as f32, -0.308 - 0.011 * i as f32, [0.0, 0.0], BLACK);
    }
    // cage over the lamp
    for i in 0..3 {
        let a = i as f32 * TAU / 6.0;
        let (c, s) = (a.cos() * 0.05, a.sin() * 0.05);
        b.hose(&[[c, s, -0.362], [c * 0.7, s * 0.7, -0.388], [0.0, 0.0, -0.395], [-c * 0.7, -s * 0.7, -0.388], [-c, -s, -0.362]], 0.002, BARE);
    }
}

fn gas_gun(b: &mut B) {
    let shell: Look = (0x6f8fa8, PAINT);
    b.turn(&[(0.0, 0.02), (0.012, 0.034), (0.16, 0.034), (0.19, 0.022), (0.21, 0.018)], 24, at(v(0.0, 0.0, -0.06), 0.0, 0.0, 0.0), shell);
    for z in [-0.09, -0.19] {
        b.rod(0.0353, z, z - 0.01, [0.0, 0.0], DARK);
    }
    b.barrel(0.0165, -0.25, -0.5, [0.0, 0.0], DARK);
    for i in 0..5 {
        b.rod(0.0225, -0.29 - 0.02 * i as f32, -0.297 - 0.02 * i as f32, [0.0, 0.0], WORN);
    }
    b.turn(&[(0.0, 0.018), (0.02, 0.026), (0.034, 0.026)], 20, at(v(0.0, 0.0, -0.475), 0.0, 0.0, 0.0), (0xbfe6ff, PAINT));
    // twin gas cartridges below, valve block on top
    for x in [-0.02, 0.02] {
        b.turn(&[(0.0, 0.01), (0.01, 0.0175), (0.1, 0.0175), (0.115, 0.007), (0.125, 0.007)], 16, at(v(x, -0.045, -0.17), 0.0, 0.0, 0.0), if x < 0.0 { (0xc9cdd0, STEEL) } else { (0x4a9a5a, PAINT) });
    }
    b.block([0.03, 0.022, 0.05], 0.004, at(v(0.0, 0.038, -0.14), 0.0, 0.0, 0.0), DARK);
    gauge(b, v(0.0, 0.06, -0.14), 0.016);
    b.hose(&[[0.0, 0.038, -0.165], [0.02, 0.045, -0.21], [0.024, 0.02, -0.25], [0.012, 0.01, -0.27]], 0.004, BRASS);
    b.grip(-0.09, -0.028, POLY);
}

fn rpg(b: &mut B) {
    let olive: Look = (0x4b5a32, PAINT);
    let wood: Look = (0x7a4a26, WOOD);
    let y = 0.04;
    // tube with a flared back end and bands
    b.turn(&[(0.0, 0.074), (0.012, 0.074), (0.1, 0.047), (0.13, 0.044), (0.98, 0.044)], 28, at(v(0.0, y, 0.36), 0.0, 0.0, 0.0), olive);
    b.rod(0.058, 0.361, 0.3592, [0.0, y], (0x0c0c0c, RUBBER));
    for z in [0.2, -0.25, -0.59] {
        b.rod(0.0468, z, z - 0.018, [0.0, y], DARK);
    }
    // wooden heat guard
    b.turn(&[(0.0, 0.046), (0.01, 0.054), (0.22, 0.054), (0.23, 0.046)], 24, at(v(0.0, y, 0.14), 0.0, 0.0, 0.0), wood);
    for i in 0..3 {
        b.rod(0.0545, 0.1 - 0.075 * i as f32, 0.094 - 0.075 * i as f32, [0.0, y], (0x4a2c15, WOOD));
    }
    // the round: neck, warhead, nose fuse
    b.turn(&[(0.0, 0.02), (0.07, 0.022), (0.1, 0.044), (0.14, 0.052), (0.2, 0.05), (0.31, 0.018), (0.315, 0.012), (0.345, 0.011), (0.352, 0.006)], 28, at(v(0.0, y, -0.61), 0.0, 0.0, 0.0), (0x5f6b3a, PAINT));
    b.rod(0.0528, -0.748, -0.756, [0.0, y], (0xd8c24a, PAINT));
    b.rod(0.0135, -0.925, -0.945, [0.0, y], BRASS);
    // sights: folding iron and a scope
    b.plate(&[(-0.4, 0.08), (-0.402, 0.13), (-0.41, 0.13), (-0.42, 0.08)], 0.006, 0.001, Mat4::IDENTITY, DARK);
    b.block([0.02, 0.03, 0.05], 0.003, at(v(-0.045, y + 0.03, -0.2), 0.0, 0.0, 0.0), DARK);
    b.turn(&[(0.0, 0.021), (0.04, 0.021), (0.05, 0.015), (0.12, 0.015), (0.135, 0.02), (0.17, 0.02)], 20, at(v(-0.055, y + 0.062, -0.12), 0.0, 0.0, 0.0), DARK);
    b.rod(0.016, -0.12, -0.119, [-0.055, y + 0.062], (0x27506a, STEEL));
    b.plate(&[(-0.38, 0.0), (-0.375, -0.09), (-0.415, -0.095), (-0.42, 0.0)], 0.032, 0.007, Mat4::IDENTITY, wood);
    b.block([0.03, 0.03, 0.14], 0.005, at(v(0.0, -0.008, -0.14), 0.0, 0.0, 0.0), DARK);
    b.grip(-0.12, -0.018, wood);
    b.hose(&[[0.0, -0.006, 0.18], [0.03, -0.09, 0.02], [0.03, -0.1, -0.2], [0.0, -0.004, -0.5]], 0.004, (0x4c4a38, CLOTH));
}

fn radio(b: &mut B) {
    let olive: Look = (0x4a5236, PLASTIC);
    b.block([0.105, 0.2, 0.06], 0.01, at(v(0.0, -0.02, -0.32), 0.0, 0.0, 0.0), olive);
    b.block([0.112, 0.022, 0.066], 0.006, at(v(0.0, 0.074, -0.32), 0.0, 0.0, 0.0), POLY);
    b.block([0.112, 0.03, 0.066], 0.006, at(v(0.0, -0.11, -0.32), 0.0, 0.0, 0.0), POLY);
    // screen in its bezel, with lines of text
    b.block([0.084, 0.056, 0.008], 0.003, at(v(0.0, 0.032, -0.29), 0.0, 0.0, 0.0), DARK);
    b.bx([0.07, 0.042, 0.003], [0.0, 0.032, -0.2855], 0.0, (0x173a22, GLOW));
    for i in 0..4 {
        b.bx([0.056 - 0.012 * (i % 3) as f32, 0.0032, 0.001], [-0.004 - 0.006 * (i % 3) as f32, 0.046 - 0.009 * i as f32, -0.2835], 0.0, (0x6fe08a, GLOW));
    }
    // keypad, call button, speaker slots
    for r in 0..3 {
        for c in 0..3 {
            b.bx([0.014, 0.009, 0.005], [-0.034 + 0.02 * c as f32, -0.012 - 0.015 * r as f32, -0.289], 0.0, (0x9a9c90, PLASTIC));
        }
    }
    b.turn(&[(0.0, 0.011), (0.004, 0.011), (0.006, 0.008)], 18, at(v(0.034, -0.024, -0.29), 0.0, std::f32::consts::PI, 0.0), (0xff3b2f, GLOW));
    for i in 0..5 {
        b.bx([0.06, 0.0035, 0.003], [0.0, -0.066 - 0.0075 * i as f32, -0.2895], 0.0, (0x101210, RUBBER));
    }
    // knobs and the whip antenna on its spring
    for x in [-0.034, -0.008] {
        b.turn(&[(0.0, 0.009), (0.014, 0.0085), (0.016, 0.007)], 14, at(v(x, 0.085, -0.32), HP, 0.0, 0.0), BLACK);
    }
    b.turn(&[(0.0, 0.009), (0.02, 0.009), (0.024, 0.006), (0.05, 0.006)], 14, at(v(0.034, 0.085, -0.32), HP, 0.0, 0.0), BLACK);
    b.tube(&curve(&[v(0.034, 0.13, -0.32), v(0.035, 0.24, -0.322), v(0.04, 0.36, -0.33)], 5), 0.0028, 0.0012, 8, DARK);
    b.fist(at(v(0.052, -0.05, -0.325), 0.0, -0.5, 0.0), 0.02);
}

fn cutter(b: &mut B) {
    let blue: Look = (0x2f6fb0, PAINT);
    b.turn(&[(0.0, 0.03), (0.01, 0.038), (0.06, 0.04), (0.17, 0.04), (0.19, 0.036)], 24, at(v(0.0, -0.01, -0.1), 0.0, 0.0, 0.0), blue);
    b.ribs([0.0815, 0.006, 0.004], [0.0, 0.0, -0.13], 0.009, 5, (0x101113, RUBBER));
    b.ribs([0.0815, 0.006, 0.004], [0.0, -0.018, -0.13], 0.009, 5, (0x101113, RUBBER));
    b.rod(0.0412, -0.19, -0.2, [0.0, -0.01], BARE);
    // gear head and the disc on its arbor
    b.block([0.05, 0.05, 0.09], 0.01, at(v(-0.005, -0.004, -0.33), 0.0, 0.0, 0.0), WORN);
    b.plate(&[(-0.34, 0.02), (-0.35, -0.02), (-0.42, -0.016), (-0.435, 0.0), (-0.42, 0.016)], 0.02, 0.003, at(v(-0.018, 0.0, 0.0), 0.0, 0.0, 0.0), WORN);
    let disc = |x: f32| at(v(x, 0.0, -0.42), 0.0, -HP, 0.0);
    b.turn(&[(0.0, 0.082), (0.0015, 0.085), (0.0035, 0.085), (0.005, 0.082)], 36, disc(-0.0025), BARE);
    b.turn(&[(0.0, 0.034), (0.0062, 0.034)], 24, disc(-0.0031), (0x8a2a1a, PAINT));
    b.turn(&[(0.0, 0.014), (0.006, 0.014), (0.011, 0.01)], 6, disc(0.002), DARK);
    for i in 0..16 {
        let a = i as f32 / 16.0 * TAU;
        b.bx_at([0.006, 0.01, 0.005], Mat4::from_translation(v(0.0, a.sin() * 0.0845, -0.42 + a.cos() * 0.0845)) * Mat4::from_rotation_x(-a + HP), DARK);
    }
    // the guard: a hood over the top and back of the disc
    let hood: Vec<Vec3> = (0..=14).map(|i| { let a = -0.3 + i as f32 / 14.0 * 2.9; v(0.0, a.sin() * 0.096, -0.42 + a.cos() * 0.096) }).collect();
    for x in [-0.012f32, -0.004, 0.004, 0.012] {
        b.tube(&hood.iter().map(|p| *p + Vec3::X * x).collect::<Vec<_>>(), 0.0055, 0.0055, 8, (0x30363c, PAINT));
    }
    // side handle, power cord
    b.hose(&[[-0.03, 0.0, -0.33], [-0.06, 0.005, -0.33], [-0.12, 0.01, -0.33]], 0.013, BLACK);
    b.hose(&[[0.0, -0.01, -0.1], [0.0, -0.02, -0.04], [0.03, -0.08, 0.02], [0.07, -0.2, 0.08]], 0.005, BLACK);
    b.grip(-0.12, -0.04, POLY);
}

fn blade_launcher(b: &mut B) {
    b.plate(&[(-0.1, 0.03), (-0.11, -0.035), (-0.2, -0.045), (-0.46, -0.03), (-0.48, 0.0), (-0.46, 0.025), (-0.3, 0.045), (-0.15, 0.045)], 0.092, 0.012, Mat4::IDENTITY, (0x3a3f46, PAINT));
    b.plate(&[(-0.14, 0.028), (-0.15, -0.02), (-0.4, -0.012), (-0.43, 0.004), (-0.3, 0.03)], 0.097, 0.003, Mat4::IDENTITY, DARK);
    b.screws(0.0485, &[(-0.16, 0.016), (-0.165, -0.008), (-0.38, 0.004)], 0.005, BARE);
    // rails either side of the slot, coils, the glowing slot
    for s in [-1.0f32, 1.0] {
        b.plate(&[(-0.44, 0.014), (-0.44, -0.014), (-0.55, -0.008), (-0.565, 0.0), (-0.55, 0.008)], 0.014, 0.003, at(v(0.056 * s, 0.0, 0.0), 0.0, 0.0, 0.0), BARE);
        for i in 0..4 {
            b.block([0.022, 0.034, 0.01], 0.003, at(v(0.054 * s, 0.0, -0.45 - 0.02 * i as f32), 0.0, 0.0, 0.0), BRASS);
        }
    }
    b.bx([0.098, 0.01, 0.012], [0.0, 0.0, -0.478], 0.0, (0x60d0ff, GLOW));
    b.bx([0.014, 0.006, 0.2], [0.0, 0.0435, -0.27], 0.0, (0x2a90c0, GLOW));
    b.ribs([0.034, 0.01, 0.007], [0.0, 0.046, -0.19], 0.03, 6, BLACK);
    // the next blade waiting in the magazine
    b.turn(&[(0.0, 0.05), (0.002, 0.054), (0.004, 0.05)], 28, at(v(0.0, -0.052, -0.33), HP, 0.0, 0.0), BARE);
    b.block([0.07, 0.022, 0.08], 0.006, at(v(0.0, -0.05, -0.33), 0.0, 0.0, 0.0), POLY);
    b.grip(-0.19, -0.04, POLY);
}

fn flamethrower(b: &mut B) {
    let olive: Look = (0x4a5a2a, PAINT);
    b.block([0.054, 0.056, 0.2], 0.01, at(v(0.0, 0.0, -0.25), 0.0, 0.0, 0.0), olive);
    b.ribs([0.0555, 0.03, 0.005], [0.0, 0.004, -0.19], 0.014, 6, DARK);
    b.rod(0.0105, -0.34, -0.63, [0.0, 0.015], WORN);
    // drilled heat shroud
    b.rod(0.0205, -0.36, -0.52, [0.0, 0.015], DARK);
    for i in 0..5 {
        for k in 0..6 {
            let r = at(v(0.0, 0.015, -0.38 - 0.03 * i as f32), 0.0, 0.0, k as f32 * TAU / 6.0);
            b.turn(&[(0.0, 0.0055), (0.0008, 0.0055)], 10, r * at(v(0.0, 0.0203, 0.0), HP, 0.0, 0.0), (0x0d0d0d, RUBBER));
        }
    }
    b.turn(&[(0.0, 0.012), (0.012, 0.021), (0.04, 0.024), (0.042, 0.018)], 20, at(v(0.0, 0.015, -0.61), 0.0, 0.0, 0.0), BARE);
    // pilot light on its own line
    b.hose(&[[0.02, -0.01, -0.34], [0.026, -0.016, -0.45], [0.02, -0.02, -0.6], [0.0, -0.014, -0.65]], 0.0035, BRASS);
    b.turn(&[(0.0, 0.004), (0.01, 0.006), (0.03, 0.0)], 10, at(v(0.0, -0.01, -0.652), 0.3, 0.0, 0.0), (0xff8a20, GLOW));
    // fuel bottle slung below, hose
    b.turn(&[(0.0, 0.018), (0.012, 0.036), (0.13, 0.036), (0.15, 0.02), (0.165, 0.012)], 24, at(v(0.0, -0.068, -0.24), 0.0, 0.0, 0.0), (0x8a2a1a, PAINT));
    for z in [-0.27, -0.35] {
        b.rod(0.0373, z, z - 0.012, [0.0, -0.068], DARK);
    }
    b.hose(&[[0.0, -0.068, -0.4], [0.01, -0.06, -0.43], [0.02, -0.03, -0.42], [0.016, -0.005, -0.37]], 0.006, BLACK);
    b.grip(-0.17, -0.026, POLY);
}

fn detonator(b: &mut B) {
    b.block([0.076, 0.12, 0.044], 0.01, at(v(0.0, -0.02, -0.34), 0.0, 0.0, 0.0), POLY);
    b.block([0.08, 0.02, 0.048], 0.006, at(v(0.0, -0.07, -0.34), 0.0, 0.0, 0.0), BLACK);
    b.block([0.05, 0.05, 0.006], 0.002, at(v(-0.008, -0.03, -0.317), 0.0, 0.0, 0.0), DARK);
    for i in 0..3 {
        b.turn(&[(0.0, 0.004), (0.002, 0.003)], 10, at(v(-0.024 + 0.016 * i as f32, -0.016, -0.3145), 0.0, std::f32::consts::PI, 0.0), (if i == 0 { 0x30ff50 } else { 0xff5020 }, GLOW));
    }
    for i in 0..3 {
        b.bx([0.036, 0.003, 0.001], [-0.008, -0.03 - 0.007 * i as f32, -0.3138], 0.0, (0xc8ccd0, PLASTIC));
    }
    // the button under its flipped-up guard
    b.turn(&[(0.0, 0.017), (0.006, 0.017), (0.008, 0.014)], 20, at(v(0.0, 0.04, -0.34), HP, 0.0, 0.0), (0xd8b020, PAINT));
    b.turn(&[(0.0, 0.0115), (0.012, 0.0115), (0.015, 0.009)], 20, at(v(0.0, 0.046, -0.34), HP, 0.0, 0.0), (0xff2200, GLOW));
    b.plate(&[(-0.36, 0.04), (-0.366, 0.085), (-0.37, 0.085), (-0.368, 0.04)], 0.034, 0.001, Mat4::IDENTITY, (0xb02018, PAINT));
    b.turn(&[(0.0, 0.007), (0.016, 0.006)], 12, at(v(0.03, 0.038, -0.345), HP, 0.0, 0.0), DARK);
    b.tube(&[v(0.03, 0.05, -0.345), v(0.031, 0.12, -0.346), v(0.033, 0.19, -0.35)], 0.0022, 0.0012, 8, BARE);
    b.fist(at(v(0.036, -0.03, -0.342), 0.0, -0.4, 0.0), 0.018);
}

/// Every tool's mesh, in `tools.rs` order, with or without the hand that holds it.
pub fn build(hands: bool) -> Vec<MeshData> {
    let all: [fn(&mut B); 19] = [
        crowbar, sledge, torch, pipe_bomb, charge, lance, rifle, water_gun, object_gun, remover, light_tool, gas_gun, pickaxe, rpg, radio, cutter, blade_launcher, flamethrower, detonator,
    ];
    all.iter().map(|f| { let mut b = B { m: MeshData::default(), hands }; f(&mut b); b.m }).collect()
}

/// The bare hand: a gloved fist and forearm.
pub fn hand() -> MeshData {
    let mut b = B { m: MeshData::default(), hands: true };
    b.fist(at(Vec3::ZERO, 0.0, 0.0, 0.5), 0.012);
    b.m
}

/// Icon side in pixels.
const ICON: usize = 112;

/// Tool `t`'s icon: its model without the hand, drawn once in software (depth buffer, 3×3 samples a pixel) at a 3/4
/// view with the tool running up to the right.
pub fn icon(m: &MeshData) -> egui::ColorImage {
    const K: usize = 3;
    let n = ICON * K;
    // -z forward to +x, then as the item icons are turned
    let rot = Quat::from_rotation_z(0.62) * Quat::from_rotation_x(0.5) * Quat::from_rotation_y(-0.45) * Quat::from_rotation_y(-HP);
    let p: Vec<Vec3> = m.verts.iter().map(|q| rot * Vec3::from(q.pos)).collect();
    let (lo, hi) = p.iter().fold((Vec3::MAX, Vec3::MIN), |(l, h), q| (l.min(*q), h.max(*q)));
    let s = n as f32 * 0.94 / (hi - lo).truncate().max_element().max(1e-3);
    let mid = (lo + hi) * 0.5;
    let to = |q: Vec3| v((q.x - mid.x) * s + n as f32 * 0.5, n as f32 * 0.5 - (q.y - mid.y) * s, q.z);
    let (key, rim) = (v(-0.4, 0.8, 0.5).normalize(), v(0.7, 0.2, 0.3).normalize());
    let mut z = vec![f32::MIN; n * n];
    let mut img = vec![[0.0f32; 4]; n * n];
    for t in m.idx.chunks_exact(3) {
        let [i, j, k] = [t[0] as usize, t[1] as usize, t[2] as usize];
        let (a, b, c) = (to(p[i]), to(p[j]), to(p[k]));
        let e = |a: Vec3, b: Vec3, x: f32, y: f32| (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x);
        let area = e(a, b, c.x, c.y);
        // (screen y runs down, so a face toward the eye turns the other way)
        if area >= -1e-6 {
            continue;
        }
        let vt = &m.verts[i];
        let (_, metal, glow) = FINISHES[vt.surf as usize - smokesteel_core::material::MATERIALS.len()];
        let ns = [i, j, k].map(|q| rot * Vec3::from(m.verts[q].nrm));
        let (l, h) = (a.min(b).min(c), a.max(b).max(c));
        for y in l.y.max(0.0) as usize..=(h.y as usize).min(n - 1) {
            for x in l.x.max(0.0) as usize..=(h.x as usize).min(n - 1) {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let (wa, wb, wc) = (e(b, c, fx, fy) / area, e(c, a, fx, fy) / area, e(a, b, fx, fy) / area);
                if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                    continue;
                }
                let d = a.z * wa + b.z * wb + c.z * wc;
                if d <= z[y * n + x] {
                    continue;
                }
                z[y * n + x] = d;
                let nr = (ns[0] * wa + ns[1] * wb + ns[2] * wc).normalize_or_zero();
                let spec = (key + Vec3::Z).normalize().dot(nr).max(0.0).powi(24) * (0.15 + 0.5 * metal);
                let lit = 0.55 + 0.75 * key.dot(nr).max(0.0) + 0.25 * rim.dot(nr).max(0.0) + glow * 0.5;
                // (dark parts are lifted: the slots behind them are dark too)
                img[y * n + x] = [0, 1, 2].map(|q| ((vt.col[q] * 0.9 + 0.07) * lit + spec).min(1.0)).into_iter().chain([1.0]).collect::<Vec<_>>().try_into().unwrap();
            }
        }
    }
    let mut out = egui::ColorImage::new([ICON, ICON], egui::Color32::TRANSPARENT);
    for y in 0..ICON {
        for x in 0..ICON {
            let mut c = [0.0f32; 4];
            for q in 0..K * K {
                let s = img[(y * K + q / K) * n + x * K + q % K];
                for k in 0..4 {
                    c[k] += s[k] / (K * K) as f32;
                }
            }
            let u = c.map(|v| (v * 255.0 + 0.5) as u8);
            out.pixels[y * ICON + x] = egui::Color32::from_rgba_premultiplied(u[0], u[1], u[2], u[3]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_sound_model() {
        let all = build(true);
        assert_eq!(all.len(), smokesteel_core::tools::NTOOLS);
        for (i, m) in all.iter().enumerate() {
            let tris = m.idx.len() / 3;
            assert!((500..60_000).contains(&tris), "tool {i}: {tris} triangles");
            for q in &m.verts {
                let p = Vec3::from(q.pos);
                assert!(p.is_finite() && p.length() < 1.3, "tool {i}: a point at {p}");
                assert!((Vec3::from(q.nrm).length() - 1.0).abs() < 0.01, "tool {i}: a normal {:?} at {p}", q.nrm);
            }
        }
    }
}
