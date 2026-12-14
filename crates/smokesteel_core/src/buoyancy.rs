//! Buoyancy (ENGINE-SPEC `[gaps]`): bodies, ragdolls and the player float or sink in water by density.
//!
//! Water is found two ways: open water in a big world (anywhere the terrain lies below the river level, the same
//! rule the far terrain uses to draw it), and poured fluid particles, summarised each step into 20 cm cells
//! (count, densest fluid, highest particle; a sample looks for it just outside itself, so a crate of water is not
//! lifted by its own water). A body's surface samples (`Body::samp`) below the water give the share of it that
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
    /// Poured fluid summarised per 20 cm cell: particle count, densest fluid and highest particle. (Per cell, not per
    /// column: a column's lowest and highest particle made water resting on a chunk, or a splash high up, count as
    /// water all the way down, and the chunk lifted itself and its puddle into the air.)
    cells: HashMap<(i32, i32, i32), (u16, f32, f32)>,
    pub floating: u32,
}

/// Particles a 20 cm cell needs to count as water (a full one holds ~90; a film or a few drops float nothing).
const MIN_PARTS: u16 = 10;

impl Buoy {
    fn rebuild(&mut self, ps: &[V3], kinds: &[u8], n: usize) {
        self.cells.clear();
        for (p, &k8) in ps[..n].iter().zip(&kinds[..n]) {
            let k = ((p.x / COL).floor() as i32, (p.y / COL).floor() as i32, (p.z / COL).floor() as i32);
            let rho = fluid_density(k8);
            let e = self.cells.entry(k).or_insert((0, rho, p.y));
            e.0 = e.0.saturating_add(1);
            e.1 = e.1.max(rho);
            e.2 = e.2.max(p.y);
        }
    }

    fn wet(&self, k: (i32, i32, i32)) -> Option<&(u16, f32, f32)> {
        self.cells.get(&k).filter(|c| c.0 >= MIN_PARTS)
    }

    /// Surface and density of poured fluid over `p`, if `p` is in it: the cell holding `p` (or the one just under,
    /// for a point a hair over the surface) and the wet cells straight above it.
    fn fluid_at(&self, p: V3) -> Option<(f32, f32)> {
        if self.cells.is_empty() {
            return None;
        }
        let (x, y, z) = ((p.x / COL).floor() as i32, (p.y / COL).floor() as i32, (p.z / COL).floor() as i32);
        let mut y = y;
        let mut c = match self.wet((x, y, z)) {
            Some(c) => *c,
            None => {
                let c = *self.wet((x, y - 1, z))?;
                if p.y > c.2 + 0.04 {
                    return None;
                }
                y -= 1;
                c
            }
        };
        // a lone wet cell with nothing under or over it is a blob in the air, not a body of water
        if self.wet((x, y - 1, z)).is_none() && self.wet((x, y + 1, z)).is_none() {
            return None;
        }
        let rho = c.1;
        for _ in 0..64 {
            match self.wet((x, y + 1, z)) {
                Some(u) => {
                    c = *u;
                    y += 1;
                }
                None => break,
            }
        }
        Some((c.2 + 0.04, rho))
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

    /// `water_level` with the open-water level already looked up (`open_water_level` at the thing's middle: terrain
    /// lookups are slow, so a ragdoll does one for all its parts).
    pub fn water_level_with(&self, p: V3, open: Option<f32>) -> Option<f32> {
        let a = self.buoy.fluid_level(p);
        let b = open.filter(|l| p.y < *l);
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
        if !big && self.buoy.cells.is_empty() {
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

    #[test]
    fn water_high_up_does_not_make_the_column_below_water() {
        // a pool 0.5 m deep on the floor and a puddle 4 m up (on top of a chunk): between them is air
        let mut ps = Vec::new();
        for x in 0..8 {
            for z in 0..8 {
                for y in 0..10 {
                    ps.push(v3(1.0 + x as f32 * 0.05, 0.0 + y as f32 * 0.05, 1.0 + z as f32 * 0.05));
                }
                for y in 0..6 {
                    ps.push(v3(1.0 + x as f32 * 0.05, 4.0 + y as f32 * 0.05, 1.0 + z as f32 * 0.05));
                }
            }
        }
        let kinds = vec![crate::fluids::fluid::WATER; ps.len()];
        let mut b = Buoy::default();
        b.rebuild(&ps, &kinds, ps.len());
        let at = |y: f32| b.fluid_at(v3(1.15, y, 1.15)).map(|f| f.0);
        assert!(at(0.2).is_some_and(|l| (l - 0.49).abs() < 0.1), "in the pool, its surface: {:?}", at(0.2));
        assert_eq!(at(2.0), None, "the air between is not water");
        assert_eq!(at(3.9), None, "under the puddle is not water");
    }
}
