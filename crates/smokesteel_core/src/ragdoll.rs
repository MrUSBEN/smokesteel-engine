//! Ragdolls: a character's parts as rigid bodies solved with XPBD (Müller et al. 2020, "Detailed Rigid Body
//! Simulation with Extended Position Based Dynamics"). Joints are ball joints whose limits come from `BONES`
//! (cones, knees that only bend back, elbows that only bend forward). Contacts are the parts' surface sample points
//! pushed out of world voxels with friction. Severed pieces are the same bodies without a joint.

use crate::bodies::exit_normal;
use crate::character::{Character, Joint, BONES};
use crate::math::{v3, Quat, V3};
use crate::world::{World, VS};

const SUB: usize = 10;
const FRICTION: f32 = 0.9;

#[inline]
fn add_rot(q: Quat, dw: V3) -> Quat {
    let r = Quat { x: dw.x, y: dw.y, z: dw.z, w: 0.0 }.mul(q);
    Quat { x: q.x + 0.5 * r.x, y: q.y + 0.5 * r.y, z: q.z + 0.5 * r.z, w: q.w + 0.5 * r.w }.normalize()
}

/// Rigid state while solving: centre of mass, orientation and the previous ones.
#[derive(Clone, Copy)]
struct St {
    x: V3,
    q: Quat,
    xp: V3,
    qp: Quat,
    m: f32,
    dynamic: bool,
}

/// A limp body's density relative to water (with air in the lungs: it comes back up and floats with its back out).
const PERSON_REL_DENSITY: f32 = 0.9;
/// A body part's thickness for the share under water (m).
const PART_THICK: f32 = 0.2;
/// Water drag on a part (per second, on its share under).
const WATER_DRAG: f32 = 3.0;

impl Character {
    /// Inverse inertia of part `i` at orientation `q` applied to world vector `v`.
    fn iw_at(&self, i: usize, q: Quat, v: V3) -> V3 {
        let p = &self.parts[i];
        let mut l = q.conj().rot(v);
        l.x *= p.inv[0];
        l.y *= p.inv[1];
        l.z *= p.inv[2];
        q.rot(l)
    }

    /// Step every part that is not following the animation. Returns true while anything moved.
    pub fn simulate(&mut self, dt: f32, w: &World) -> bool {
        self.simulate_wet(dt, w, &[])
    }

    /// `simulate` with the water surface over each part (`wet[i]`, none when dry or missing): a part under it is
    /// lifted by the share of it that is under (`PERSON_REL_DENSITY`: a body comes back up and floats with its back
    /// just out) and slowed by the water.
    pub fn simulate_wet(&mut self, dt: f32, w: &World, wet: &[Option<f32>]) -> bool {
        let n = self.parts.len();
        let dyn_of = |c: &Character, i: usize| (c.ragdoll || c.parts[i].free) && c.parts[i].n > 0;
        if (0..n).all(|i| !dyn_of(self, i)) {
            return false;
        }
        if self.asleep {
            return false;
        }
        let h = dt / SUB as f32;
        let mut st: Vec<St> = self
            .parts
            .iter()
            .enumerate()
            .map(|(i, p)| St { x: p.x(), q: p.q, xp: p.x(), qp: p.q, m: p.mass.max(1e-3), dynamic: dyn_of(self, i) })
            .collect();
        for _ in 0..SUB {
            for (i, s) in st.iter_mut().enumerate() {
                if !s.dynamic {
                    continue;
                }
                let p = &mut self.parts[i];
                p.v.y -= 9.8 * h;
                if let Some(l) = wet.get(i).copied().flatten() {
                    // the share of a ~20 cm thick part under the surface
                    let frac = ((l - s.x.y) / PART_THICK + 0.5).clamp(0.0, 1.0);
                    if frac > 0.0 {
                        p.v.y += 9.8 / PERSON_REL_DENSITY * frac * h;
                        p.v *= (1.0 - WATER_DRAG * frac * h).max(0.0);
                        p.av *= (1.0 - WATER_DRAG * frac * h).max(0.0);
                    }
                }
                let sp = p.v.len();
                if sp > 25.0 {
                    p.v *= 25.0 / sp;
                }
                s.xp = s.x;
                s.qp = s.q;
                s.x += p.v * h;
                s.q = add_rot(s.q, p.av * h);
            }
            // joints
            for c in 0..n {
                let Some(pa) = self.parts[c].parent else { continue };
                if !st[c].dynamic && !st[pa].dynamic {
                    continue;
                }
                if self.parts[c].free || self.parts[pa].n == 0 || self.parts[c].n == 0 {
                    continue;
                }
                self.solve_joint(&mut st, pa, c);
            }
            // contacts with the world
            for i in 0..n {
                if st[i].dynamic {
                    self.solve_contacts(&mut st, i, w);
                }
            }
            for (i, s) in st.iter().enumerate() {
                if !s.dynamic {
                    continue;
                }
                let p = &mut self.parts[i];
                p.v = (s.x - s.xp) / h;
                let dq = s.q.mul(s.qp.conj());
                let k = if dq.w < 0.0 { -2.0 } else { 2.0 };
                p.av = v3(dq.x, dq.y, dq.z) * (k / h);
                p.av *= 1.0 - (2.0 * h).min(0.5);
                p.v *= 1.0 - 0.05 * h;
            }
        }
        let mut calm = true;
        for (i, s) in st.iter().enumerate() {
            if !s.dynamic {
                continue;
            }
            let p = &mut self.parts[i];
            p.q = s.q;
            p.pos = s.x - s.q.rot(p.com);
            if p.v.len_sq() > 0.02 || p.av.len_sq() > 0.1 {
                calm = false;
            }
        }
        if self.ragdoll {
            self.rest_t = if calm { self.rest_t + dt } else { 0.0 };
            if self.rest_t > 1.2 {
                self.asleep = true;
                for p in &mut self.parts {
                    p.v = V3::ZERO;
                    p.av = V3::ZERO;
                }
            }
        }
        true
    }

    pub fn wake(&mut self) {
        self.asleep = false;
        self.rest_t = 0.0;
    }

    /// Generalised inverse mass of part `i` for a correction along `n` at offset `r`.
    fn w_lin(&self, st: &[St], i: usize, r: V3, n: V3) -> f32 {
        if !st[i].dynamic {
            return 0.0;
        }
        let rn = r.cross(n);
        1.0 / st[i].m + rn.dot(self.iw_at(i, st[i].q, rn))
    }
    fn apply_lin(&self, st: &mut [St], i: usize, r: V3, imp: V3) {
        if !st[i].dynamic {
            return;
        }
        st[i].x += imp / st[i].m;
        let dw = self.iw_at(i, st[i].q, r.cross(imp));
        st[i].q = add_rot(st[i].q, dw);
    }

    fn solve_joint(&self, st: &mut [St], pa: usize, c: usize) {
        let (pp, pc) = (&self.parts[pa], &self.parts[c]);
        // pivot positions: the child's anchor in the parent frame, the child's pivot (origin) in its own
        let r1 = st[pa].q.rot(pc.anchor - pp.com);
        let r2 = st[c].q.rot(-pc.com);
        let p1 = st[pa].x + r1;
        let p2 = st[c].x + r2;
        let d = p1 - p2;
        let len = d.len();
        if len > 1e-6 {
            let nrm = d / len;
            let w1 = self.w_lin(st, pa, r1, nrm);
            let w2 = self.w_lin(st, c, r2, nrm);
            if w1 + w2 > 0.0 {
                let lam = -len / (w1 + w2);
                let imp = nrm * lam;
                self.apply_lin(st, pa, r1, imp);
                self.apply_lin(st, c, r2, -imp);
            }
        }
        // swing limit: where the child's long axis points, seen from the parent
        let up = BONES[pc.bone].up;
        let rest = v3(0.0, up, 0.0);
        let ac = st[c].q.rot(rest);
        let l = st[pa].q.conj().rot(ac);
        let tgt = match BONES[pc.bone].joint {
            Joint::Root => return,
            Joint::Cone(lim) => cone(l, rest, lim),
            Joint::Knee => cone(v3(l.x.clamp(-0.15, 0.15), l.y, l.z.min(0.05)).norm(), rest, 2.5),
            Joint::Elbow => cone(v3(l.x.clamp(-0.3, 0.3), l.y, l.z.max(-0.05)).norm(), rest, 2.6),
        };
        if (tgt - l).len_sq() < 1e-7 {
            return;
        }
        let tw = st[pa].q.rot(tgt);
        let ax = ac.cross(tw);
        let s = ax.len();
        if s < 1e-6 {
            return;
        }
        let nrm = ax / s;
        let ang = s.atan2(ac.dot(tw));
        let w1 = if st[pa].dynamic { nrm.dot(self.iw_at(pa, st[pa].q, nrm)) } else { 0.0 };
        let w2 = if st[c].dynamic { nrm.dot(self.iw_at(c, st[c].q, nrm)) } else { 0.0 };
        if w1 + w2 <= 0.0 {
            return;
        }
        let lam = ang / (w1 + w2);
        if st[c].dynamic {
            let dw = self.iw_at(c, st[c].q, nrm * lam);
            st[c].q = add_rot(st[c].q, dw);
        }
        if st[pa].dynamic {
            let dw = self.iw_at(pa, st[pa].q, nrm * -lam);
            st[pa].q = add_rot(st[pa].q, dw);
        }
    }

    fn solve_contacts(&self, st: &mut [St], i: usize, w: &World) {
        let p = &self.parts[i];
        let sol = |x: i32, y: i32, z: i32| w.solid(x, y, z);
        for s in &p.samp {
            let rl = *s - p.com;
            let r = st[i].q.rot(rl);
            let q = st[i].x + r;
            let (cx, cy, cz) = q.cell();
            if !w.solid(cx, cy, cz) {
                continue;
            }
            let (dep, nrm) = exit_normal(&sol, cx, cy, cz, q.x / VS - cx as f32, q.y / VS - cy as f32, q.z / VS - cz as f32);
            let wl = self.w_lin(st, i, r, nrm);
            if wl <= 0.0 {
                continue;
            }
            self.apply_lin(st, i, r, nrm * (dep / wl));
            // friction: undo sliding of this point since the substep began (bounded by the push)
            let r = st[i].q.rot(rl);
            let now = st[i].x + r;
            let before = st[i].xp + st[i].qp.rot(rl);
            let dp = now - before;
            let tang = dp - nrm * dp.dot(nrm);
            let tl = tang.len();
            if tl > 1e-7 {
                let tn = tang / tl;
                let corr = tl.min(FRICTION * dep * 4.0 + 0.0005);
                let wt = self.w_lin(st, i, r, tn);
                if wt > 0.0 {
                    self.apply_lin(st, i, r, tn * (-corr / wt));
                }
            }
        }
    }

    /// Push a part (and wake the ragdoll): impulse `j` (N·s) at world point `at`.
    pub fn push(&mut self, i: usize, j: V3, at: V3) {
        self.wake();
        let p = &mut self.parts[i];
        if p.mass <= 0.0 {
            return;
        }
        p.v += j / p.mass;
        let r = at - p.x();
        let dw = p.iw(r.cross(j));
        p.av += dw;
    }

    /// Fall down: everything becomes a ragdoll, keeping the animation's motion.
    pub fn collapse(&mut self, cause: &str) {
        if self.cause.is_empty() {
            self.cause = cause.to_string();
        }
        self.conscious = false;
        self.ragdoll = true;
        self.wake();
    }
}

/// Clamp direction `l` to within `lim` radians of `rest`.
fn cone(l: V3, rest: V3, lim: f32) -> V3 {
    let c = l.dot(rest).clamp(-1.0, 1.0);
    if c.acos() <= lim {
        return l;
    }
    let perp = l - rest * c;
    let pl = perp.len();
    let perp = if pl > 1e-6 { perp / pl } else { v3(0.0, 0.0, 1.0) };
    rest * lim.cos() + perp * lim.sin()
}
