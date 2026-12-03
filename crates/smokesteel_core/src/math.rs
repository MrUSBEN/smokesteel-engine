//! Minimal vector / quaternion maths for the simulation (the core crate has no dependencies).
//! Conventions match three.js so ported formulas read the same.

use std::ops::{Add, AddAssign, Div, Mul, MulAssign, Neg, Sub, SubAssign};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[inline]
pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    pub const ZERO: V3 = v3(0.0, 0.0, 0.0);
    pub const Y: V3 = v3(0.0, 1.0, 0.0);
    #[inline]
    pub fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    #[inline]
    pub fn cross(self, o: V3) -> V3 {
        v3(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }
    #[inline]
    pub fn len_sq(self) -> f32 {
        self.dot(self)
    }
    #[inline]
    pub fn len(self) -> f32 {
        self.len_sq().sqrt()
    }
    #[inline]
    pub fn dist(self, o: V3) -> f32 {
        (self - o).len()
    }
    #[inline]
    pub fn dist_sq(self, o: V3) -> f32 {
        (self - o).len_sq()
    }
    #[inline]
    pub fn norm(self) -> V3 {
        let l = self.len();
        if l > 0.0 { self / l } else { self }
    }
    #[inline]
    pub fn with_len(self, l: f32) -> V3 {
        self.norm() * l
    }
    #[inline]
    pub fn get(self, a: usize) -> f32 {
        match a {
            0 => self.x,
            1 => self.y,
            _ => self.z,
        }
    }
    #[inline]
    pub fn set(&mut self, a: usize, v: f32) {
        match a {
            0 => self.x = v,
            1 => self.y = v,
            _ => self.z = v,
        }
    }
    #[inline]
    pub fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }
    /// Cell coordinates of a world point.
    #[inline]
    pub fn cell(self) -> (i32, i32, i32) {
        let vs = crate::world::VS;
        ((self.x / vs).floor() as i32, (self.y / vs).floor() as i32, (self.z / vs).floor() as i32)
    }
    #[inline]
    pub fn lerp(self, o: V3, t: f32) -> V3 {
        self + (o - self) * t
    }
}

impl Add for V3 {
    type Output = V3;
    #[inline]
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for V3 {
    type Output = V3;
    #[inline]
    fn sub(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for V3 {
    type Output = V3;
    #[inline]
    fn mul(self, k: f32) -> V3 {
        v3(self.x * k, self.y * k, self.z * k)
    }
}
impl Div<f32> for V3 {
    type Output = V3;
    #[inline]
    fn div(self, k: f32) -> V3 {
        v3(self.x / k, self.y / k, self.z / k)
    }
}
impl Neg for V3 {
    type Output = V3;
    #[inline]
    fn neg(self) -> V3 {
        v3(-self.x, -self.y, -self.z)
    }
}
impl AddAssign for V3 {
    #[inline]
    fn add_assign(&mut self, o: V3) {
        *self = *self + o;
    }
}
impl SubAssign for V3 {
    #[inline]
    fn sub_assign(&mut self, o: V3) {
        *self = *self - o;
    }
}
impl MulAssign<f32> for V3 {
    #[inline]
    fn mul_assign(&mut self, k: f32) {
        *self = *self * k;
    }
}

/// Unit quaternion (x, y, z, w).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Quat::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Quat = Quat { x: 0.0, y: 0.0, z: 0.0, w: 1.0 };
    #[inline]
    pub fn conj(self) -> Quat {
        Quat { x: -self.x, y: -self.y, z: -self.z, w: self.w }
    }
    #[inline]
    pub fn mul(self, b: Quat) -> Quat {
        let a = self;
        Quat {
            x: a.x * b.w + a.w * b.x + a.y * b.z - a.z * b.y,
            y: a.y * b.w + a.w * b.y + a.z * b.x - a.x * b.z,
            z: a.z * b.w + a.w * b.z + a.x * b.y - a.y * b.x,
            w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
        }
    }
    pub fn normalize(self) -> Quat {
        let l = (self.x * self.x + self.y * self.y + self.z * self.z + self.w * self.w).sqrt();
        if l == 0.0 {
            Quat::IDENTITY
        } else {
            Quat { x: self.x / l, y: self.y / l, z: self.z / l, w: self.w / l }
        }
    }
    /// Rotate a vector.
    #[inline]
    pub fn rot(self, v: V3) -> V3 {
        let (qx, qy, qz, qw) = (self.x, self.y, self.z, self.w);
        let ix = qw * v.x + qy * v.z - qz * v.y;
        let iy = qw * v.y + qz * v.x - qx * v.z;
        let iz = qw * v.z + qx * v.y - qy * v.x;
        let iw = -qx * v.x - qy * v.y - qz * v.z;
        v3(
            ix * qw + iw * -qx + iy * -qz - iz * -qy,
            iy * qw + iw * -qy + iz * -qx - ix * -qz,
            iz * qw + iw * -qz + ix * -qy - iy * -qx,
        )
    }
    pub fn from_axis_angle(axis: V3, a: f32) -> Quat {
        let s = (a * 0.5).sin();
        let n = axis.norm();
        Quat { x: n.x * s, y: n.y * s, z: n.z * s, w: (a * 0.5).cos() }
    }
    /// Euler angles applied in three.js 'YXZ' order (camera: yaw, then pitch, then roll).
    pub fn from_euler_yxz(x: f32, y: f32, z: f32) -> Quat {
        let (c1, c2, c3) = ((x / 2.0).cos(), (y / 2.0).cos(), (z / 2.0).cos());
        let (s1, s2, s3) = ((x / 2.0).sin(), (y / 2.0).sin(), (z / 2.0).sin());
        Quat {
            x: s1 * c2 * c3 + c1 * s2 * s3,
            y: c1 * s2 * c3 - s1 * c2 * s3,
            z: c1 * c2 * s3 - s1 * s2 * c3,
            w: c1 * c2 * c3 + s1 * s2 * s3,
        }
    }
    /// three.js default 'XYZ' Euler order (used for tumbling particles).
    pub fn from_euler_xyz(x: f32, y: f32, z: f32) -> Quat {
        let (c1, c2, c3) = ((x / 2.0).cos(), (y / 2.0).cos(), (z / 2.0).cos());
        let (s1, s2, s3) = ((x / 2.0).sin(), (y / 2.0).sin(), (z / 2.0).sin());
        Quat {
            x: s1 * c2 * c3 + c1 * s2 * s3,
            y: c1 * s2 * c3 - s1 * c2 * s3,
            z: c1 * c2 * s3 + s1 * s2 * c3,
            w: c1 * c2 * c3 - s1 * s2 * s3,
        }
    }
    /// Shortest rotation taking unit vector `a` to unit vector `b`.
    pub fn from_unit_vectors(a: V3, b: V3) -> Quat {
        let r = a.dot(b) + 1.0;
        if r < 1e-6 {
            let axis = if a.x.abs() > a.z.abs() { v3(-a.y, a.x, 0.0) } else { v3(0.0, -a.z, a.y) };
            return Quat { x: axis.x, y: axis.y, z: axis.z, w: 0.0 }.normalize();
        }
        let c = a.cross(b);
        Quat { x: c.x, y: c.y, z: c.z, w: r }.normalize()
    }
    /// Column-major 4x4 matrix of rotation + translation + uniform-per-axis scale.
    pub fn compose(self, pos: V3, scale: V3) -> [[f32; 4]; 4] {
        let (x, y, z, w) = (self.x, self.y, self.z, self.w);
        let (x2, y2, z2) = (x + x, y + y, z + z);
        let (xx, xy, xz) = (x * x2, x * y2, x * z2);
        let (yy, yz, zz) = (y * y2, y * z2, z * z2);
        let (wx, wy, wz) = (w * x2, w * y2, w * z2);
        [
            [(1.0 - (yy + zz)) * scale.x, (xy + wz) * scale.x, (xz - wy) * scale.x, 0.0],
            [(xy - wz) * scale.y, (1.0 - (xx + zz)) * scale.y, (yz + wx) * scale.y, 0.0],
            [(xz + wy) * scale.z, (yz - wx) * scale.z, (1.0 - (xx + yy)) * scale.z, 0.0],
            [pos.x, pos.y, pos.z, 1.0],
        ]
    }
}

/// Smooth 3D value noise in 0..1.
pub fn noise3(p: V3) -> f32 {
    let (x0, y0, z0) = (p.x.floor(), p.y.floor(), p.z.floor());
    let (fx, fy, fz) = (p.x - x0, p.y - y0, p.z - z0);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (ux, uy, uz) = (s(fx), s(fy), s(fz));
    let h = |a: i32, b: i32, c: i32| crate::world::hash(x0 as i32 + a, y0 as i32 + b, z0 as i32 + c);
    let l = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = l(h(0, 0, 0), h(1, 0, 0), ux);
    let x10 = l(h(0, 1, 0), h(1, 1, 0), ux);
    let x01 = l(h(0, 0, 1), h(1, 0, 1), ux);
    let x11 = l(h(0, 1, 1), h(1, 1, 1), ux);
    l(l(x00, x10, uy), l(x01, x11, uy), uz)
}

/// Small fast RNG (xorshift64*), stands in for the prototype's `Math.random()`.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1).wrapping_mul(0x9E3779B97F4A7C15) | 1)
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    /// Uniform in [0, 1).
    #[inline]
    pub fn f(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Uniform in [-a/2, a/2) (the prototype's `R(a)`).
    #[inline]
    pub fn r(&mut self, a: f32) -> f32 {
        (self.f() - 0.5) * a
    }
    #[inline]
    pub fn below(&mut self, n: usize) -> usize {
        ((self.f() as f64) * n as f64) as usize % n.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quat_rotates_like_three() {
        // yaw pi/2 turns -z (forward) into -x
        let q = Quat::from_euler_yxz(0.0, std::f32::consts::FRAC_PI_2, 0.0);
        let f = q.rot(v3(0.0, 0.0, -1.0));
        assert!((f.x + 1.0).abs() < 1e-5 && f.z.abs() < 1e-5, "{f:?}");
        let a = Quat::from_axis_angle(v3(1.0, 2.0, 3.0), 0.7);
        let v = v3(0.3, -0.2, 0.9);
        let back = a.conj().rot(a.rot(v));
        assert!((back - v).len() < 1e-5);
    }
    #[test]
    fn rng_is_uniformish() {
        let mut r = Rng::new(7);
        let mean: f32 = (0..10000).map(|_| r.f()).sum::<f32>() / 10000.0;
        assert!((mean - 0.5).abs() < 0.02);
    }
}
