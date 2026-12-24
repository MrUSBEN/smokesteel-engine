//! Field radio calls: big events called in at a point (WORLD-REWORK §5 stress scenarios you can play): an artillery
//! barrage, a meteor shower, a water or lava flood from one entry point, a firestorm, a junk drop. Each kind is a row
//! in `CALLS` (what it does, area, how many, over how long, marker colour); a call runs as ordinary simulation over
//! its time span — shells and meteors are rockets that fly in and blast what they hit, floods are fluid particles
//! poured at the entry point, fire lights what can burn, junk is loose objects — so replays and the stress suite see
//! exactly what the player sees. Called with the Field radio tool (Q picks the call, R the size) or the `call`
//! console command.

use crate::game::Game;
use crate::math::{v3, Rng, V3};

/// What a call does with each of its `n` units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// A projectile of `rocket::ROCKETS[k]` flies in from above onto a random point of the area.
    Shells(usize),
    /// One particle of the fluid whose name contains this, poured at the entry point.
    Pour(&'static str),
    /// What can burn around a random surface point of the area catches fire (a 0.8 m ball per unit).
    Fire,
    /// A loose object of `sandbox::OBJECTS[k]` dropped from above onto a random point of the area.
    Drop(usize),
    /// A big event (`bigevent::BIG[k]`) at the aimed point, at its own size (crater and levelling as a terrain scar,
    /// spectacle as scripted puffs).
    Big(usize),
}

pub struct CallKind {
    pub name: &'static str,
    pub desc: &'static str,
    pub effect: Effect,
    /// Area radius (m) and units at size M; seconds it takes.
    pub r: f32,
    pub n: u32,
    pub secs: f32,
    /// Marker colour (sRGB hex).
    pub col: u32,
    /// The marker is an entry point (a column) rather than an area ring.
    pub point: bool,
}

pub static CALLS: [CallKind; 9] = [
    CallKind { name: "Artillery barrage", desc: "10 guns × 8 shells over 10 s, anywhere in the ring", effect: Effect::Shells(crate::rocket::SHELL), r: 30.0, n: 80, secs: 10.0, col: 0xff3b2f, point: false },
    CallKind { name: "Meteor shower", desc: "100 meteors over 12 s across the ring", effect: Effect::Shells(crate::rocket::METEOR), r: 60.0, n: 100, secs: 12.0, col: 0xff8a1e, point: false },
    CallKind { name: "Water flood", desc: "600 m³ of water (columns, not particles) surging out around the entry point over 8 s", effect: Effect::Pour("water"), r: 6.0, n: 600, secs: 8.0, col: 0x3aa0ff, point: true },
    CallKind { name: "Lava flood", desc: "120 m³ of lava (columns) welling up around the entry point over 8 s", effect: Effect::Pour("lava"), r: 4.0, n: 240, secs: 8.0, col: 0xff4a10, point: true },
    CallKind { name: "Firestorm", desc: "60 fires started on whatever burns across the ring over 3 s", effect: Effect::Fire, r: 8.0, n: 60, secs: 3.0, col: 0xffc030, point: false },
    CallKind { name: "Junk drop", desc: "120 crates dropped over 4 s across the ring", effect: Effect::Drop(3), r: 8.0, n: 120, secs: 4.0, col: 0xb8bcc4, point: false },
    CallKind { name: "Nuke", desc: "one 100 m blast: crater, everything levelled to 100 m, fires, mushroom cloud (call it far away)", effect: Effect::Big(0), r: 100.0, n: 1, secs: 0.0, col: 0xffffff, point: false },
    CallKind { name: "Fuel depot blast", desc: "one 25 m blast: crater, levelled ring, fireball", effect: Effect::Big(1), r: 25.0, n: 1, secs: 0.0, col: 0xffa040, point: false },
    CallKind { name: "Meteor storm", desc: "40 big meteors over 20 s across a 300 m ring: 30 m holes through towers", effect: Effect::Shells(crate::rocket::BIG_METEOR), r: 300.0, n: 40, secs: 20.0, col: 0xff5a1e, point: false },
];

/// Size steps the R key cycles (radius and count scale), and their names.
pub const SIZES: [f32; 3] = [0.5, 1.0, 2.0];
pub const SIZE_NAMES: [&str; 3] = ["S", "M", "L"];

/// Most calls running at once (new ones replace the oldest).
pub const MAX_CALLS: usize = 8;

#[derive(Clone, Debug)]
pub struct Call {
    pub kind: usize,
    /// Global metres (the aimed point).
    pub at: V3,
    pub r: f32,
    pub n: u32,
    pub secs: f32,
    pub t: f32,
    pub done: u32,
    rng: Rng,
}

impl Call {
    pub fn finished(&self) -> bool {
        self.done >= self.n
    }
}

/// Area radius and unit count of call `kind` at size step `size`.
pub fn scaled(kind: usize, size: usize) -> (f32, u32) {
    let k = &CALLS[kind.min(CALLS.len() - 1)];
    let s = SIZES[size.min(SIZES.len() - 1)];
    let r = if k.point || matches!(k.effect, Effect::Big(_)) { k.r } else { k.r * s };
    // area calls scale their count with the area's side, floods with the size directly
    let n = if matches!(k.effect, Effect::Big(_)) { 1 } else { ((k.n as f32 * s).round() as u32).max(1) };
    (r, n)
}

/// Pour calls whose unit is half a cubic metre (thick flows come out slower).
const FLUIDS_UNIT_HALF: [&str; 1] = ["lava"];

/// The call whose name contains `word` (case ignored): barrage, meteor, water, lava, fire, junk.
pub fn find(word: &str) -> Option<usize> {
    // (words joined by `_` or `-` match a name with spaces: `meteor_storm`)
    let w = word.to_lowercase().replace(['_', '-'], " ");
    CALLS.iter().position(|c| c.name.to_lowercase().contains(&w))
}

/// Size step from S, M, L (or 0, 1, 2).
pub fn size_of(word: &str) -> Option<usize> {
    match word.to_lowercase().as_str() {
        "s" | "0" | "small" => Some(0),
        "m" | "1" | "medium" => Some(1),
        "l" | "2" | "large" => Some(2),
        _ => None,
    }
}

/// Uniform point in a disc of radius `r` (x, z).
fn disc(rng: &mut Rng, r: f32) -> (f32, f32) {
    let a = rng.f() * std::f32::consts::TAU;
    let d = rng.f().sqrt() * r;
    (a.cos() * d, a.sin() * d)
}

impl Game {
    /// Call `kind` in at global point `at` with size step `size`.
    pub fn call_in(&mut self, kind: usize, at: V3, size: usize) {
        let kind = kind.min(CALLS.len() - 1);
        let (r, n) = scaled(kind, size);
        let seed = self.tick.wrapping_mul(0x9e37_79b9) ^ (self.calls.len() as u64 + 1) ^ ((at.x * 7.0 + at.z * 13.0) as i64 as u64);
        if self.calls.len() >= MAX_CALLS {
            self.calls.remove(0);
        }
        self.calls.push(Call { kind, at, r, n, secs: CALLS[kind].secs * SIZES[size.min(2)].max(0.5), t: 0.0, done: 0, rng: Rng::new(seed) });
        self.events.log(self.now, "Calls", "call", at - self.world_origin(), || format!("{} called in (radius {r:.0} m, {n} units)", CALLS[kind].name));
        self.fx.tone(880.0, 660.0, 0.12, 0.08, crate::fx::Wave::Square);
    }

    /// Where the Field radio points: global metres of what the view ray hits (out to 2 km), and its surface normal.
    pub fn call_aim(&self) -> Option<(V3, V3)> {
        // voxels (buildings, loose pieces) near the eye; past that the ground's height field in strides. A 2 km voxel
        // walk through mostly empty pages took 150-240 ms a frame while the radio's ring was drawn (user 2026-12-15)
        const NEAR: f32 = 64.0;
        const FAR: f32 = 2000.0;
        let om = self.world_origin();
        if let Some(h) = self.raycast(self.cam_pos, self.cam_dir, NEAR, None) {
            return Some((self.cam_pos + self.cam_dir * h.t + om, h.n));
        }
        let ter = &self.outskirts.as_ref()?.store.terrain;
        let (o, d) = (self.cam_pos + om, self.cam_dir);
        let above = |t: f32| {
            let p = o + d * t;
            p.y - ter.height(p.x, p.z)
        };
        let mut t = NEAR;
        while t < FAR {
            let t2 = (t + (t * 0.01).max(2.0)).min(FAR);
            if above(t2) <= 0.0 {
                let (mut a, mut b) = (t, t2);
                for _ in 0..14 {
                    let m = 0.5 * (a + b);
                    if above(m) <= 0.0 {
                        b = m;
                    } else {
                        a = m;
                    }
                }
                let p = o + d * b;
                let e = 0.5;
                let (hx, hz) = (ter.height(p.x + e, p.z) - ter.height(p.x - e, p.z), ter.height(p.x, p.z + e) - ter.height(p.x, p.z - e));
                return Some((v3(p.x, ter.height(p.x, p.z), p.z), v3(-hx, 2.0 * e, -hz).norm()));
            }
            t = t2;
        }
        None
    }

    /// Run every call one step: spawn the units due by now.
    pub(crate) fn update_calls(&mut self, dt: f32) {
        if self.calls.is_empty() {
            return;
        }
        let mut calls = std::mem::take(&mut self.calls);
        for c in &mut calls {
            c.t += dt;
            let due = if c.secs <= 0.0 { c.n } else { ((c.n as f32 * (c.t / c.secs).min(1.0)).ceil() as u32).min(c.n) };
            while c.done < due {
                self.call_unit(c);
                c.done += 1;
            }
        }
        calls.retain(|c| !c.finished());
        // calls made while these ran (none today) go after them
        calls.append(&mut self.calls);
        self.calls = calls;
    }

    fn call_unit(&mut self, c: &mut Call) {
        let om = self.world_origin();
        match CALLS[c.kind].effect {
            Effect::Shells(k) => {
                let (dx, dz) = disc(&mut c.rng, c.r);
                let target = c.at + v3(dx, 0.0, dz);
                let rk = &crate::rocket::ROCKETS[k];
                // all from one bearing per call (the guns are somewhere over there), a little spread
                let a = (c.at.x * 0.37 + c.at.z * 0.11).sin() * 3.0 + c.rng.r(0.15);
                let dir = (v3(a.cos() * rk.slant, -1.0, a.sin() * rk.slant)).norm();
                let from = target - dir * rk.drop_from;
                self.rockets.push(crate::rocket::Rocket { kind: k, p: from, v: dir * rk.launch, age: 0.0, trail: 0.0 });
            }
            Effect::Pour(name) => {
                let kind = crate::fluids::FLUIDS.iter().position(|d| d.name.to_lowercase().contains(name)).unwrap_or(0) as u8;
                let (dx, dz) = disc(&mut c.rng, c.r);
                // a surge out of a breach: whole cubic metres into the columns where it lands (lava half as much a unit)
                let p = c.at - om + v3(dx, 1.0, dz);
                let unit = if FLUIDS_UNIT_HALF.contains(&name) { 0.5 } else { 1.0 };
                self.cols.add(&self.world, p, unit, kind, None);
            }
            Effect::Fire => {
                let (dx, dz) = disc(&mut c.rng, c.r);
                let col = c.at - om + v3(dx, 20.0, dz);
                let top = if self.outskirts.is_some() { self.top_of_column(col) } else { c.at - om + v3(dx, 0.0, dz) };
                self.ignite_area(top - v3(0.0, 0.1, 0.0), 0.8);
            }
            Effect::Big(k) => {
                self.big_event(k, c.at);
            }
            Effect::Drop(row) => {
                let o = crate::sandbox::OBJECTS[row.min(crate::sandbox::OBJECTS.len() - 1)];
                let (dx, dz) = disc(&mut c.rng, c.r);
                let col = c.at - om + v3(dx, 20.0, dz);
                let ground = if self.outskirts.is_some() { self.top_of_column(col) } else { c.at - om + v3(dx, 0.0, dz) };
                let yaw = c.rng.f() * std::f32::consts::TAU;
                self.spawn_object(&o, ground + v3(0.0, 12.0 + c.rng.f() * 6.0, 0.0), yaw, Some(v3(0.0, -4.0, 0.0)));
            }
        }
    }

    /// Set everything that can burn within `r` m of local point `c` alight. Returns how many cells caught.
    pub fn ignite_area(&mut self, c: V3, r: f32) -> usize {
        use crate::world::{idx, in_bounds, VS};
        let n = (r / VS).ceil() as i32;
        let (cx, cy, cz) = c.cell();
        let mut lit = 0;
        for y in cy - n..=cy + n {
            for z in cz - n..=cz + n {
                for x in cx - n..=cx + n {
                    if !in_bounds(x, y, z) || (x - cx).pow(2) + (y - cy).pow(2) + (z - cz).pow(2) > n * n {
                        continue;
                    }
                    let k = idx(x, y, z);
                    let mt = crate::material::material(self.world.mat[k]);
                    if mt.ignite > 0.0 && mt.fuel > 0.0 {
                        self.fires.insert(k, mt.fuel);
                        if self.detail_on(crate::detail::HEAT) {
                            self.heat.insert(k, mt.ignite);
                        }
                        lit += 1;
                    }
                }
            }
        }
        lit
    }
}
