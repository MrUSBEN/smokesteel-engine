//! Buoyancy (ENGINE-SPEC `[gaps]`): bodies, ragdolls and the player float or sink in water by density.
//!
//! Water is found two ways: open water in a big world (anywhere the terrain lies below the river level, the same
//! rule the far terrain uses to draw it), and poured fluid particles, summarised each step into 20 cm columns
//! (lowest and highest particle; a sample looks for it just outside itself, so a crate of water is not lifted by
//! its own water). A body's surface samples (`Body::samp`) below the water give the share of it that
//! is under, and their middle is where the lift acts (so a plank floats flat and a tipped box rights itself). Lift is
//! `g × 1000 / density` per submerged share; water drag slows what is under.

use std::collections::HashMap;

use crate::game::Game;
use crate::math::{v3, V3};

/// Fluid column cell size (m).
const COL: f32 = 0.2;
/// Open water's density (kg/m³) and drag (per second, on the submerged share).
const RHO_W: f32 = 1000.0;
/// Densities (kg/m³) of the poured fluids, by the start of their name (`FLUIDS`); anything unlisted is water.
pub static FLUID_DENSITY: [(&str, f32); 13] = [
    ("Water", 1000.0),
    ("Honey", 1420.0),
    ("Tar", 1150.0),
    ("Ice cream", 1100.0),
    ("Lava", 2600.0),
    ("Molten metal", 7000.0),
    ("Radioactive", 1100.0),
    ("Sand", 1600.0),
    ("Molten glass", 2400.0),
    ("Molten slag", 2800.0),
    ("Liquid nitrogen", 808.0),
    ("Acid", 1200.0),
    ("Molten copper", 8000.0),
];

fn fluid_density(kind: u8) -> f32 {
    let name = crate::fluids::FLUIDS.get(kind as usize).map_or("Water", |f| f.name);
    FLUID_DENSITY.iter().find(|(n, _)| name.starts_with(n)).map_or(RHO_W, |r| r.1)
}
const DRAG: f32 = 1.6;
const ANG_DRAG: f32 = 2.5;

#[derive(Default)]
pub struct Buoy {
    /// Fluid columns: (lowest, highest) particle height and the densest fluid in it, per 20 cm cell.
    cols: HashMap<(i32, i32), (f32, f32, f32)>,
    /// Open water level (window-local m) and the window origin it was worked out for, per body (terrain lookups are
    /// slow: one per body per step).
    pub floating: u32,
}

impl Buoy {
    fn rebuild(&mut self, ps: &[V3], kinds: &[u8], n: usize) {
        self.cols.clear();
        for (p, &k8) in ps[..n].iter().zip(&kinds[..n]) {
            let k = ((p.x / COL).floor() as i32, (p.z / COL).floor() as i32);
            let rho = fluid_density(k8);
            let e = self.cols.entry(k).or_insert((p.y, p.y, rho));
            e.0 = e.0.min(p.y);
            e.1 = e.1.max(p.y);
            e.2 = e.2.max(rho);
        }
    }

    /// Surface and density of poured fluid over `p`, if `p` is in it.
    fn fluid_at(&self, p: V3) -> Option<(f32, f32)> {
        if self.cols.is_empty() {
            return None;
        }
        let k = ((p.x / COL).floor() as i32, (p.z / COL).floor() as i32);
        // a film or a puddle a few particles deep floats nothing
        self.cols.get(&k).and_then(|&(lo, hi, rho)| (hi - lo >= 0.12 && p.y >= lo - 0.08 && p.y <= hi + 0.04).then_some((hi + 0.04, rho)))
    }

    fn fluid_level(&self, p: V3) -> Option<f32> {
        self.fluid_at(p).map(|f| f.0)
    }
}

impl Game {
    /// Open-water level (window-local m) at window point `p` in a big world: the river level where the terrain is
    /// below it.
    pub fn open_water_level(&self, p: V3) -> Option<f32> {
        let os = self.outskirts.as_ref()?;
        let o = os.origin_m();
        let wy = os.store.terrain.d.water_y;
        let (gx, gz) = (p.x + o.x, p.z + o.z);
        (os.store.terrain.height(gx, gz) < wy - 0.05).then_some(wy - o.y)
    }

    /// Water surface over `p` if `p` is under water (open water or poured fluid).
    pub fn water_level(&self, p: V3) -> Option<f32> {
        let a = self.buoy.fluid_level(p);
        let b = self.open_water_level(p).filter(|l| p.y < *l);
        match (a, b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// One buoyancy step for bodies (called each physics substep `h`).
    pub(crate) fn buoyancy_step(&mut self, h: f32, first: bool) {
        if first {
            self.buoy.rebuild(&self.water.p, &self.water.kind, self.water.n);
        }
        let big = self.outskirts.is_some();
        if !big && self.buoy.cols.is_empty() {
            return;
        }
        let mut lifts: Vec<(usize, f32, V3, f32)> = Vec::new();
        for (i, b) in self.bodies.iter().enumerate() {
            if b.sleep || b.samp.is_empty() {
                continue;
            }
            let open = if big { self.open_water_level(b.pos) } else { None };
            let (mut sub, mut cb, mut lift) = (0usize, V3::ZERO, 0.0f32);
            for s in &b.samp {
                let wp = b.q.rot(*s) + b.pos;
                // poured fluid is looked for just outside the sample, away from the body's centre: water held
                // inside a crate or a bucket does not lift it
                let out = wp + (wp - b.pos).norm() * 0.08;
                let rho = if open.is_some_and(|l| wp.y < l) {
                    Some(RHO_W)
                } else {
                    self.buoy.fluid_at(out).filter(|f| wp.y < f.0).map(|f| f.1)
                };
                if let Some(rho) = rho {
                    sub += 1;
                    cb += wp;
                    lift += rho;
                }
            }
            if sub > 0 {
                lifts.push((i, sub as f32 / b.samp.len() as f32, cb * (1.0 / sub as f32), lift / sub as f32));
            }
        }
        self.buoy.floating = lifts.len() as u32;
        for (i, frac, cb, rho_f) in lifts {
            let rho = self.bodies[i].rho.max(50.0);
            let b = &mut self.bodies[i];
            let a = 9.8 * rho_f / rho * frac;
            let r = cb - b.pos;
            b.impulse(v3(0.0, 1.0, 0.0), b.m * a * h, r);
            let k = (1.0 - DRAG * frac * h).max(0.0);
            b.v = b.v * k;
            b.wv = b.wv * (1.0 - ANG_DRAG * frac * h).max(0.0);
        }
    }

    /// Lift (m/s² up) and drag share for the player or a ragdoll part with feet/centre at `p` and height `tall`:
    /// people are about as dense as water (0.98), so they float with the head out.
    pub fn body_in_water(&self, p: V3, tall: f32) -> Option<(f32, f32)> {
        let l = self.water_level(p + v3(0.0, 0.02, 0.0))?;
        let frac = ((l - p.y) / tall).clamp(0.0, 1.0);
        Some((9.8 * frac / 0.98 * 1.0, frac))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::OBJECTS;

    /// A still block of water particles 0.8 m across and 1.5 m deep (not stepped: only the lift is under test).
    fn wet_game() -> Game {
        let mut g = Game::new(1);
        g.start(true);
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..30 {
                    g.water.add_kind(v3(5.0 + x as f32 * 0.05, 1.0 + y as f32 * 0.05, 5.0 + z as f32 * 0.05), V3::ZERO, crate::fluids::fluid::WATER, V3::ZERO);
                }
            }
        }
        g
    }

    #[test]
    fn wood_rises_and_steel_sinks_in_water() {
        for (obj, up) in [(2usize, true), (1, false)] {
            let mut g = wet_game();
            let bid = g.spawn_object(&OBJECTS[obj], v3(5.4, 1.8, 5.4), 0.0, None).expect("spawned");
            let i = g.bodies.iter().position(|b| b.id == bid).unwrap();
            let y0 = g.bodies[i].pos.y;
            let h = 1.0 / 120.0;
            for k in 0..60 {
                let b = &mut g.bodies[i];
                b.sleep = false;
                b.v.y -= 9.8 * h;
                g.buoyancy_step(h, k == 0);
                let b = &mut g.bodies[i];
                b.pos += b.v * h;
            }
            let dy = g.bodies[i].pos.y - y0;
            assert!(g.buoy.floating == 1, "body found in water");
            if up {
                assert!(dy > 0.01, "wood rises: {dy}");
            } else {
                assert!(dy < -0.01, "steel sinks: {dy}");
            }
        }
    }
}
