//! Vehicles (ENGINE-SPEC `[batch14]` step 8): an arcade raycast-wheel car. One rigid box for the chassis; each wheel
//! is a ray down from its mount against the voxel world (and loose pieces): a spring and damper hold the chassis up,
//! the tyre pushes along its heading (engine, brake) and resists sliding sideways (grip), so it rides rubble and rough
//! ground without its wheels ever touching voxels as solids. Anti-roll, steering that eases off with speed, air
//! control and self-righting keep it driveable. Every number is a `VEHICLES` row.
//!
//! E beside one gets in (E again gets out); W/S drive and brake/reverse, A/D steer, Space handbrake; the mouse orbits
//! the chase camera. Blasts push it.
use crate::game::{Game, HintKind, Key};
use crate::math::{v3, Quat, V3};

#[derive(Clone, Copy, Debug)]
pub struct VehicleKind {
    pub name: &'static str,
    /// Mass (kg) and the chassis box's half extents (m: x across, y up, z along; the front is −z).
    pub mass: f32,
    pub half: [f32; 3],
    /// Wheel mounts (m, chassis frame): half track (x), half wheelbase (z), mount height (y), wheel radius.
    pub track: f32,
    pub base: f32,
    pub mount_y: f32,
    pub wheel_r: f32,
    /// Suspension: rest length (m), spring (N/m per wheel), damper (N·s/m per wheel), anti-roll (N/m).
    pub rest: f32,
    pub spring: f32,
    pub damp: f32,
    pub anti_roll: f32,
    /// Drive: engine force (N, shared by the four wheels), top speed (m/s), reverse top speed, brake force (N).
    pub engine: f32,
    pub top: f32,
    pub top_rev: f32,
    pub brake: f32,
    /// Tyres: sideways grip (N per m/s of slip per wheel), friction limit (share of the wheel's load), handbrake grip
    /// share on the rear wheels.
    pub grip: f32,
    pub mu: f32,
    pub hand_grip: f32,
    /// Steering: lock (rad) at rest, and the speed (m/s) at which the lock has halved.
    pub steer: f32,
    pub steer_half_v: f32,
    /// Share of the tyres' roll lever removed (arcade: tyre forces act nearer the centre of mass, so hard cornering
    /// leans the body without flipping it; 0 = real contact point).
    pub roll_cut: f32,
    /// Air control torque (N·m per unit input) and the self-righting torque (N·m) once on its side or roof.
    pub air: f32,
    pub right: f32,
    /// Body and trim colours (sRGB).
    pub col: u32,
    pub trim: u32,
}

pub static VEHICLES: [VehicleKind; 1] = [VehicleKind {
    name: "Jeep",
    mass: 1400.0,
    half: [0.9, 0.45, 1.9],
    track: 0.85,
    base: 1.35,
    mount_y: -0.2,
    wheel_r: 0.42,
    rest: 0.45,
    spring: 42000.0,
    damp: 4200.0,
    anti_roll: 18000.0,
    engine: 9000.0,
    top: 30.0,
    top_rev: 9.0,
    brake: 14000.0,
    grip: 2600.0,
    mu: 1.4,
    hand_grip: 0.25,
    steer: 0.6,
    steer_half_v: 18.0,
    roll_cut: 0.8,
    air: 1800.0,
    right: 9000.0,
    col: 0x5a6b3a,
    trim: 0x2a2c2e,
}];

/// How close (m) the player must be to a vehicle to get in.
pub const ENTER_R: f32 = 3.5;
/// Chase camera distance and height (m).
pub const CAM_BACK: f32 = 7.5;
pub const CAM_UP: f32 = 1.6;
/// How fast the camera's height follows the chassis (1/s: lower = softer over bumps), the furthest it may lag (m), and
/// how fast its arm lets out again after something pushed it in (m/s; it pulls in at once).
pub const CAM_FOLLOW: f32 = 7.0;
pub const CAM_LAG: f32 = 0.6;
pub const CAM_ARM: f32 = 8.0;

#[derive(Clone, Debug)]
pub struct Vehicle {
    pub kind: usize,
    pub pos: V3,
    pub q: Quat,
    pub v: V3,
    /// Angular velocity (world frame, rad/s).
    pub w: V3,
    /// Current steering angle (rad) and per-wheel suspension compression (m; 0 = in the air), wheel spin angle (rad).
    pub steer: f32,
    pub comp: [f32; 4],
    pub spin: f32,
    /// Seconds spent upside down or on its side (self-righting starts after a moment).
    pub tipped: f32,
    /// Chase camera: the smoothed chassis height it hangs on, and its arm length now (m).
    pub cam_y: f32,
    pub cam_arm: f32,
}

impl Vehicle {
    pub fn new(kind: usize, pos: V3, yaw: f32) -> Vehicle {
        Vehicle { kind, pos, q: Quat::from_axis_angle(V3::Y, yaw), v: V3::ZERO, w: V3::ZERO, steer: 0.0, comp: [0.0; 4], spin: 0.0, tipped: 0.0, cam_y: pos.y, cam_arm: CAM_BACK }
    }
    pub fn def(&self) -> &'static VehicleKind {
        &VEHICLES[self.kind.min(VEHICLES.len() - 1)]
    }
    /// Wheel mount `i` in the chassis frame: 0 front left, 1 front right, 2 rear left, 3 rear right.
    pub fn mount(&self, i: usize) -> V3 {
        let k = self.def();
        v3(if i % 2 == 0 { -k.track } else { k.track }, k.mount_y, if i < 2 { -k.base } else { k.base })
    }
    /// Where wheel `i`'s centre is now (world).
    pub fn wheel_pos(&self, i: usize) -> V3 {
        let k = self.def();
        let up = self.q.rot(V3::Y);
        self.pos + self.q.rot(self.mount(i)) - up * (k.rest - self.comp[i]).max(0.0)
    }
    /// Inverse inertia of the chassis box (chassis frame, diagonal).
    fn inv_i(&self) -> V3 {
        let k = self.def();
        let [x, y, z] = [k.half[0] * 2.0, k.half[1] * 2.0, k.half[2] * 2.0];
        let m = k.mass / 12.0;
        v3(1.0 / (m * (y * y + z * z)), 1.0 / (m * (x * x + z * z)), 1.0 / (m * (x * x + y * y)))
    }
    /// Change in angular velocity (world) from a torque impulse (world).
    fn ang(&self, tj: V3) -> V3 {
        let l = self.q.conj().rot(tj);
        let ii = self.inv_i();
        self.q.rot(v3(l.x * ii.x, l.y * ii.y, l.z * ii.z))
    }
    /// Apply impulse `j` (world, N·s) at world point `p`.
    pub fn impulse(&mut self, j: V3, p: V3) {
        self.v += j * (1.0 / self.def().mass);
        let r = p - self.pos;
        self.w += self.ang(r.cross(j));
    }
    pub fn speed(&self) -> f32 {
        self.v.len()
    }
}

/// Driver input: throttle (−1..1), steering (−1 left .. 1 right), handbrake.
#[derive(Clone, Copy, Debug, Default)]
pub struct Drive {
    pub throttle: f32,
    pub steer: f32,
    pub hand: bool,
}

impl Game {
    /// Park a vehicle of `kind` at `p` (it drops onto what is under it), facing `yaw`. Returns its index.
    pub fn spawn_vehicle(&mut self, kind: usize, p: V3, yaw: f32) -> usize {
        self.vehicles.push(Vehicle::new(kind, p + V3::Y * 1.2, yaw));
        self.vehicles.len() - 1
    }

    /// E: get into the nearest vehicle in reach, or out of the one driven. True when it did either.
    pub fn enter_or_exit_vehicle(&mut self) -> bool {
        if let Some(i) = self.driving.take() {
            let vh = &self.vehicles[i];
            // out on the driver's side, on top of whatever is there
            let side = vh.q.rot(v3(-(vh.def().half[0] + 0.7), 0.0, 0.0));
            let mut p = vh.pos + v3(side.x, 0.0, side.z);
            for _ in 0..40 {
                if !self.solid_any(p + V3::Y * 0.1) && !self.solid_any(p + V3::Y * 1.0) {
                    break;
                }
                p.y += 0.25;
            }
            self.pl.p = p;
            self.pl.v = vh.v * 0.5;
            self.set_hint("Out of the vehicle", HintKind::Plain);
            return true;
        }
        let me = self.pl.p + V3::Y;
        let near = (0..self.vehicles.len()).filter(|&i| self.vehicles[i].pos.dist(me) < ENTER_R).min_by(|&a, &b| self.vehicles[a].pos.dist(me).total_cmp(&self.vehicles[b].pos.dist(me)));
        let Some(i) = near else { return false };
        self.driving = Some(i);
        self.vehicles[i].cam_y = self.vehicles[i].pos.y;
        self.vehicles[i].cam_arm = CAM_BACK;
        self.pl.fly = false;
        self.pl.pitch = -0.25;
        let f = self.vehicles[i].q.rot(v3(0.0, 0.0, -1.0));
        self.pl.yaw = (-f.x).atan2(-f.z);
        self.set_hint(format!("Driving the {} · W/S drive · A/D steer · Space handbrake · E get out", self.vehicles[i].def().name), HintKind::Good);
        true
    }

    /// What the keys ask of the driven vehicle.
    fn drive_input(&self) -> Drive {
        let k = |key: Key| self.keys.contains(&key) as i32 as f32;
        Drive { throttle: k(Key::W) - k(Key::S), steer: k(Key::D) - k(Key::A), hand: self.keys.contains(&Key::Space) }
    }

    /// Step every vehicle (fixed tick). The driven one follows the keys; the player rides in it.
    pub(crate) fn update_vehicles(&mut self, dt: f32) {
        if self.vehicles.is_empty() {
            return;
        }
        let driven = self.driving;
        for i in 0..self.vehicles.len() {
            let input = if driven == Some(i) { self.drive_input() } else { Drive { hand: true, ..Default::default() } };
            let mut vh = self.vehicles[i].clone();
            self.step_vehicle(&mut vh, input, dt);
            self.vehicles[i] = vh;
        }
        if let Some(i) = driven {
            let arm = self.camera_arm(i, self.cam_dir);
            let vh = &mut self.vehicles[i];
            vh.cam_y += (vh.pos.y - vh.cam_y) * (dt * CAM_FOLLOW).min(1.0);
            vh.cam_y = vh.cam_y.clamp(vh.pos.y - CAM_LAG, vh.pos.y + CAM_LAG);
            vh.cam_arm = arm.min(vh.cam_arm + CAM_ARM * dt);
            self.pl.p = vh.pos - V3::Y * 0.6;
            self.pl.v = vh.v;
            self.pl.ground = true;
        }
    }

    fn step_vehicle(&mut self, vh: &mut Vehicle, inp: Drive, dt: f32) {
        let k = *vh.def();
        // asleep: parked on the ground and still, nothing to do (a blast or the driver wakes it)
        let up = vh.q.rot(V3::Y);
        let fwd = vh.q.rot(v3(0.0, 0.0, -1.0));
        let right = vh.q.rot(v3(1.0, 0.0, 0.0));
        let speed_f = vh.v.dot(fwd);
        // steering eases toward the wanted lock, less lock the faster it goes
        let lock = k.steer / (1.0 + (speed_f.abs() / k.steer_half_v.max(0.1)));
        let want = -inp.steer * lock;
        vh.steer += (want - vh.steer) * (dt * 6.0).min(1.0);
        let mut j_lin = v3(0.0, -9.8 * k.mass * dt, 0.0);
        let mut j_ang = V3::ZERO;
        let mut touching = 0;
        let mut comp = [0.0f32; 4];
        let mut normals = [V3::Y; 4];
        let len = k.rest + k.wheel_r;
        for wi in 0..4 {
            let m = vh.pos + vh.q.rot(vh.mount(wi));
            let Some(h) = self.raycast(m, -up, len, None) else { continue };
            comp[wi] = (len - h.t).clamp(0.0, k.rest);
            normals[wi] = h.n;
        }
        // anti-roll: each axle's compression difference pushes the low side up and the high side down
        let mut roll = [0.0f32; 4];
        for a in [0usize, 2] {
            let d = (comp[a] - comp[a + 1]) * k.anti_roll;
            roll[a] = d;
            roll[a + 1] = -d;
        }
        for wi in 0..4 {
            if comp[wi] <= 0.0 {
                continue;
            }
            touching += 1;
            let m = vh.pos + vh.q.rot(vh.mount(wi));
            let contact = m - up * (len - comp[wi]);
            let r = contact - vh.pos;
            let vc = vh.v + vh.w.cross(r);
            // suspension along the chassis' up
            let fs = (k.spring * comp[wi] - k.damp * vc.dot(up) + roll[wi]).max(0.0);
            let f = up * fs;
            // tyre frame on the ground: heading (front wheels turned by the steering), sideways
            let n = normals[wi];
            let heading = if wi < 2 { Quat::from_axis_angle(up, vh.steer).rot(fwd) } else { fwd };
            let hf = (heading - n * heading.dot(n)).norm();
            let side = n.cross(hf).norm();
            let load = fs.max(k.mass * 9.8 * 0.1);
            let limit = load * k.mu;
            // grip: kill sideways slip (less on the rear with the handbrake)
            let g = if inp.hand && wi >= 2 { k.grip * k.hand_grip } else { k.grip };
            let mut ft = side * (-vc.dot(side) * g);
            // drive (four wheels), brakes, rolling resistance
            let vf = vc.dot(hf);
            let mut fl = 0.0;
            if inp.throttle > 0.0 {
                fl = if vf < -0.5 { k.brake * 0.25 } else if vf < k.top { k.engine * 0.25 * inp.throttle } else { 0.0 };
            } else if inp.throttle < 0.0 {
                fl = if vf > 0.5 { -k.brake * 0.25 } else if vf > -k.top_rev { k.engine * 0.25 * inp.throttle } else { 0.0 };
            }
            if inp.hand && wi >= 2 {
                fl -= vf.signum() * (k.brake * 0.25).min(vf.abs() * k.mass * 0.25 / dt.max(1e-3));
            }
            fl -= vf * 30.0;
            ft += hf * fl;
            // the tyre slides past its friction limit
            let tl = ft.len();
            if tl > limit {
                ft = ft * (limit / tl);
            }
            j_lin += (f + ft) * dt;
            j_ang += r.cross(f * dt);
            let rt = r - up * (r.dot(up) * k.roll_cut);
            j_ang += rt.cross(ft * dt);
        }
        // the chassis itself on what it hits (roof, sides, bumpers): a stiff push out along the world up
        for cx in [-1.0f32, 1.0] {
            for cy in [-1.0f32, 1.0] {
                for cz in [-1.0f32, 0.0, 1.0] {
                    let lp = v3(cx * k.half[0], cy * k.half[1], cz * k.half[2]);
                    let p = vh.pos + vh.q.rot(lp);
                    if !self.solid_any(p) {
                        continue;
                    }
                    let mut depth = 0.0;
                    while depth < 0.6 && self.solid_any(p + V3::Y * (depth + 0.05)) {
                        depth += 0.05;
                    }
                    let r = p - vh.pos;
                    let vc = vh.v + vh.w.cross(r);
                    let fn_ = (k.mass * 60.0 * (depth + 0.05) - k.mass * 4.0 * vc.y.min(0.0)).max(0.0);
                    let fr = v3(-vc.x, 0.0, -vc.z) * (k.mass * 0.15);
                    let f = V3::Y * fn_ + fr;
                    j_lin += f * dt;
                    j_ang += r.cross(f * dt);
                }
            }
        }
        // in the air: the driver can pitch and roll it a little
        if touching == 0 {
            j_ang += right * (inp.throttle * k.air * dt) + fwd * (inp.steer * k.air * dt);
        }
        // on its side or roof, or hung up on its belly with under two wheels down, and slow: it rights itself after a
        // moment
        if (up.y < 0.35 || touching < 2) && vh.v.len() < 1.5 {
            vh.tipped += dt;
        } else {
            vh.tipped = 0.0;
        }
        if vh.tipped > 1.2 {
            let axis = up.cross(V3::Y);
            if axis.len() > 1e-3 {
                j_ang += axis.norm() * (k.right * dt);
            }
            j_lin += V3::Y * (k.mass * 4.0 * dt);
        }
        vh.v += j_lin * (1.0 / k.mass);
        vh.w += vh.ang(j_ang);
        // air drag and a little spin damping
        vh.v *= 1.0 - (0.02 * dt);
        vh.w *= 1.0 - (if touching > 0 { 2.5 } else { 0.4 } * dt).min(0.5);
        vh.pos += vh.v * dt;
        let wl = vh.w.len();
        if wl > 1e-6 {
            vh.q = Quat::from_axis_angle(vh.w * (1.0 / wl), wl * dt).mul(vh.q).normalize();
        }
        vh.comp = comp;
        vh.spin += speed_f * dt / k.wheel_r;
        // fell out of the world: put it back on the ground where it went in
        if vh.pos.y < crate::world::Y_MIN as f32 * crate::world::VS - 50.0 || !vh.pos.y.is_finite() {
            vh.pos.y = 80.0;
            vh.v = V3::ZERO;
            vh.w = V3::ZERO;
        }
    }

    /// A blast at `p` of radius `r` throws vehicles in reach.
    pub fn blast_vehicles(&mut self, p: V3, r: f32) {
        let reach = r * 4.0 + 2.0;
        for vh in &mut self.vehicles {
            let d = vh.pos.dist(p);
            if d < reach {
                let f = 1.0 - d / reach;
                let dir = ((vh.pos - p).norm() + V3::Y * 0.6).norm();
                let at = vh.pos + (p - vh.pos).norm() * 0.5;
                vh.impulse(dir * (vh.def().mass * 9.0 * f * (r / 1.0).min(4.0)), at);
            }
        }
    }

    /// Third-person camera behind the driven vehicle: it orbits with the mouse look (the view direction is the
    /// look), sits `CAM_BACK` behind a point `CAM_UP` above the chassis and is kept out of walls.
    pub(crate) fn vehicle_camera(&self, dir: V3) -> Option<V3> {
        let i = self.driving?;
        Some(self.camera_target(i) - dir * self.camera_arm(i, dir).min(self.vehicles[i].cam_arm))
    }

    fn camera_target(&self, i: usize) -> V3 {
        let vh = &self.vehicles[i];
        v3(vh.pos.x, vh.cam_y + CAM_UP, vh.pos.z)
    }

    /// How long the camera arm may be looking along `dir` before something is in the way.
    fn camera_arm(&self, i: usize, dir: V3) -> f32 {
        self.raycast(self.camera_target(i), -dir, CAM_BACK, None).map_or(CAM_BACK, |h| (h.t - 0.3).max(0.5))
    }
}
