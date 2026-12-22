//! How a resident looks and moves (ENGINE-SPEC `[density]`): a jointed figure of rounded parts, its build, clothes and
//! hair picked from tables by who it is, posed from how far it has walked, so feet do not slide. Far ones are drawn with
//! fewer parts. Drawn only: `routines.rs` says who is where.

use glam::{Mat4, Quat, Vec3};
use smokesteel_core::routines::Walker;
use smokesteel_core::world::hash;

/// Full figure within this range of the camera (m), a plain one past it.
const NEAR_M: f32 = 45.0;
/// Faces, hands and bags within this one.
const CLOSE_M: f32 = 18.0;

const SKIN: [u32; 6] = [0xe8b998, 0xd9a07c, 0xc08660, 0x9a6544, 0x74482e, 0x523322];
const HAIR: [u32; 6] = [0x1a1512, 0x2e2018, 0x4a3020, 0x7a5a34, 0x9a9690, 0x5c2a18];
const SHOES: [u32; 4] = [0x1c1a19, 0x3a2a1e, 0x6a6a6c, 0x2a3040];
/// Clothes by routine (`ROUTINES` order): tops and trousers.
const TOPS: [[u32; 5]; 3] = [
    [0x2e3a50, 0x3c3c42, 0x5a6a80, 0x6a5a4c, 0x8a93a0],
    [0x7c3a2c, 0x3f6248, 0xa07a38, 0x4a5a80, 0x8a8478],
    [0x6a7a5a, 0x86705a, 0x7a4450, 0x5a6470, 0xa09a88],
];
const LEGS: [[u32; 4]; 3] = [[0x24262e, 0x33363e, 0x4a4238, 0x1e222c], [0x34445c, 0x3a3228, 0x2a2c30, 0x5a5648], [0x5a5648, 0x4a4a4a, 0x6a5e4c, 0x3a4250]];

/// Parts by shape, each a unit shape (radius 1, height 1 for the cylinder) with its matrix and colour.
#[derive(Default)]
pub struct Parts {
    pub cyl: Vec<(Mat4, u32)>,
    pub ball: Vec<(Mat4, u32)>,
    pub cube: Vec<(Mat4, u32)>,
}

impl Parts {
    /// A limb from `a` to `b`, `w` and `d` its radii sideways and front to back.
    fn limb(&mut self, m: &Mat4, a: Vec3, b: Vec3, w: f32, d: f32, col: u32) {
        let v = b - a;
        let l = v.length().max(1e-4);
        let q = Quat::from_rotation_arc(Vec3::Y, v / l);
        self.cyl.push((*m * Mat4::from_scale_rotation_translation(Vec3::new(w, l, d), q, (a + b) * 0.5), col));
    }
    fn ball(&mut self, m: &Mat4, c: Vec3, r: Vec3, col: u32) {
        self.ball.push((*m * Mat4::from_scale_rotation_translation(r, Quat::IDENTITY, c), col));
    }
}

/// Where a two-part limb's joint and end are: hanging from `top`, swung `a` forward, bent `b` at the joint.
fn joint(top: Vec3, a: f32, b: f32, l1: f32, l2: f32) -> (Vec3, Vec3) {
    let dir = |t: f32| Vec3::new(0.0, -t.cos(), -t.sin());
    let k = top + dir(a) * l1;
    (k, k + dir(a + b) * l2)
}

/// Add the figure of `w`, `dist` m from the camera.
pub fn figure(out: &mut Parts, w: &Walker, dist: f32) {
    let h = |k: i32| hash(w.who as i32, k, 9173);
    let pick = |a: &[u32], k: i32| a[(h(k) * a.len() as f32) as usize % a.len()];
    let rt = w.routine as usize % TOPS.len();
    let (skin, hair, shoe) = (pick(&SKIN, 1), pick(&HAIR, 2), pick(&SHOES, 3));
    let hair = if rt == 2 && h(4) < 0.8 { 0xa8a49c } else { hair };
    let (top, legs) = (pick(&TOPS[rt], 5), pick(&LEGS[rt], 6));
    let tall = 0.92 + 0.13 * h(7);
    let wide = 0.88 + 0.3 * h(8);
    let long_hair = h(9) < 0.42;
    let skirt = long_hair && h(10) < 0.3;
    let coat = !skirt && h(11) < 0.3;

    // ---- pose: legs swing by the distance walked, the knee bends as its leg comes forward
    let (sw, bend) = if w.run { (0.75, 1.5) } else { (0.42, 0.75) };
    let (s, c) = w.phase.sin_cos();
    let leg = |s: f32, c: f32| (sw * s, -(0.08 + bend * c.max(0.0)));
    let (la, ra) = (leg(s, c), leg(-s, -c));
    const HIP: f32 = 0.9;
    let foot = |a: (f32, f32)| joint(Vec3::ZERO, a.0, a.1, 0.44, 0.42).1.y;
    // the body rides on the lower foot
    let y = -foot(la).min(foot(ra)) + 0.045;
    let lean = if w.run { 0.22 } else { 0.03 };
    let root = Mat4::from_rotation_translation(Quat::from_rotation_y(w.yaw), Vec3::new(w.pos.x, w.pos.y, w.pos.z)) * Mat4::from_scale(Vec3::splat(tall));
    let hip = Vec3::new(0.0, y.min(HIP), 0.0);
    let up = root * Mat4::from_translation(hip) * Mat4::from_rotation_x(-lean) * Mat4::from_rotation_y(-0.1 * s);

    let near = dist < NEAR_M;
    for (side, a) in [(-0.095, la), (0.095, ra)] {
        let t = hip + Vec3::new(side * wide, 0.0, 0.0);
        let (k, f) = joint(t, a.0, a.1, 0.44, 0.42);
        let shin = if skirt { skin } else { legs };
        out.limb(&root, t, k, 0.078 * wide, 0.085, legs);
        out.limb(&root, k, f, 0.055, 0.06, shin);
        if near {
            out.ball(&root, k, Vec3::new(0.06, 0.06, 0.064), shin);
            out.ball(&root, f + Vec3::new(0.0, -0.005, -0.055), Vec3::new(0.047, 0.042, 0.125), shoe);
        }
    }
    // ---- trunk: hips, waist and chest, rounded shoulders
    let v = Vec3::new;
    if skirt || coat {
        out.limb(&up, v(0.0, 0.1, 0.0), v(0.0, if skirt { -0.36 } else { -0.3 }, 0.0), 0.17 * wide, 0.135, if skirt { legs } else { top });
    }
    out.ball(&up, v(0.0, 0.02, 0.0), v(0.168 * wide, 0.12, 0.118), if coat { top } else { legs });
    out.limb(&up, v(0.0, 0.06, 0.0), v(0.0, 0.42, 0.0), 0.155 * wide, 0.108, top);
    out.ball(&up, v(0.0, 0.42, 0.0), v(0.195 * wide, 0.125, 0.118), top);
    if near {
        out.limb(&up, v(0.0, 0.055, 0.0), v(0.0, 0.085, 0.0), 0.16 * wide, 0.113, 0x1c1714);
    }
    // ---- arms, against the legs
    let (asw, abend) = if w.run { (0.9, 1.5) } else { (0.4, 0.3) };
    for (side, k) in [(-1.0f32, -s), (1.0, s)] {
        let t = v(side * 0.205 * wide, 0.45, 0.0);
        let (e, hnd) = joint(t, asw * k, abend + 0.2 * k, 0.28, 0.25);
        let out_x = v(side * 0.03, 0.0, 0.0);
        out.limb(&up, t, e + out_x, 0.046, 0.05, top);
        out.limb(&up, e + out_x, hnd + out_x, 0.037, 0.04, if h(12) < 0.25 { skin } else { top });
        if near {
            out.ball(&up, t, v(0.056, 0.06, 0.06), top);
            out.ball(&up, hnd + out_x, v(0.034, 0.05, 0.042), skin);
        }
    }
    // ---- head: neck, skull, hair, a face close up
    out.limb(&up, v(0.0, 0.5, 0.0), v(0.0, 0.62, -0.01), 0.048, 0.052, skin);
    let hd = v(0.0, 0.7, -0.015);
    out.ball(&up, hd, v(0.082, 0.115, 0.1), skin);
    let bald = !long_hair && h(13) < 0.12;
    if !bald {
        out.ball(&up, hd + v(0.0, 0.032, 0.018), v(0.09, 0.1, 0.1), hair);
        if long_hair {
            out.ball(&up, hd + v(0.0, -0.05, 0.058), v(0.084, 0.13, 0.055), hair);
        }
    }
    if h(14) < 0.16 {
        // a cap
        out.limb(&up, hd + v(0.0, 0.055, 0.0), hd + v(0.0, 0.125, 0.0), 0.095, 0.108, pick(&TOPS[rt], 15));
        out.limb(&up, hd + v(0.0, 0.058, -0.06), hd + v(0.0, 0.068, -0.06), 0.08, 0.11, pick(&TOPS[rt], 15));
    }
    if dist < CLOSE_M {
        for x in [-0.032, 0.032] {
            out.ball(&up, hd + v(x, 0.004, -0.09), v(0.013, 0.011, 0.009), 0xe8e6e0);
            out.ball(&up, hd + v(x, 0.004, -0.0965), v(0.006, 0.007, 0.005), 0x1a1410);
        }
        out.ball(&up, hd + v(0.0, -0.022, -0.1), v(0.012, 0.022, 0.016), skin);
    }
    // a bag at the side of some who go to work
    if near && rt == 0 && h(16) < 0.45 {
        out.cube.push((up * Mat4::from_scale_rotation_translation(v(0.09, 0.26, 0.34), Quat::IDENTITY, v(0.25 * wide, -0.08, 0.03)), 0x3a2a1e));
        out.limb(&up, v(0.24 * wide, 0.04, 0.0), v(-0.1, 0.52, 0.0), 0.012, 0.02, 0x2a1e16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Through a whole stride nothing sinks into the ground or floats: the lowest shoe stays on it.
    #[test]
    fn feet_stay_on_the_ground() {
        for (who, run) in [(1u32, false), (2, false), (3, true)] {
            for k in 0..24 {
                let w = Walker { phase: k as f32 * 0.27, who, run, ..Default::default() };
                let mut p = Parts::default();
                figure(&mut p, &w, 5.0);
                let low = p.ball.iter().map(|(m, _)| m.w_axis.y - m.y_axis.y).fold(f32::MAX, f32::min);
                assert!(low.abs() < 0.03, "who {who} run {run} phase {k}: lowest part at {low}");
            }
        }
    }
}
