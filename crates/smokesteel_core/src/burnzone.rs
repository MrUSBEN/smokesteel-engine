//! Burn zones: a big burning loose piece burns by zones of `ZS`³ cells instead of cell by cell (coarse sim, rich
//! looks). A collapsed burning house is 250–320k burning cells on a few dozen pieces; stepping, heating and contact-
//! testing each one cost 60–90 ms a thermal tick and 25–40 ms a contact pass. Zones keep the fire rule's own numbers:
//! a zone's fuel is the sum of its cells' (`Material::fuel` seconds each), its cells with an air face burn at the full
//! rate and the buried ones smoulder (`SMOULDER`), the air it draws scales it (`oxygen_factor`), and a lit zone heats
//! its neighbour zones toward the flame temperature (most upward, least downward, like `spread_ha`) until they reach
//! their ignition point. What shows stays per cell: char is written over a zone's cells as it burns (in steps), a few
//! surface cells per lit zone stay in the piece's `fire` map as its flames (so flames, lights, dousing, sleep and
//! splitting work as before), and a burnt-out zone drops its flammable cells as ash in one batch.

use std::collections::HashMap;

use crate::bodies::Body;
use crate::fire::{oxygen_factor, ASH, FLAME_T, SMOULDER};
use crate::material::material;
use crate::math::{v3, V3};
use crate::world::VS;

/// Cells per zone side (30 cm).
pub const ZS: i32 = 6;
/// Burning cells on a piece past which it burns by zones (and under which a zoned piece that split goes back).
pub const ZONE_ON: usize = 1500;
/// Flame cells kept per lit zone.
const SAMPLES: usize = 4;
/// How fast a lit zone brings a neighbour toward the flame temperature (share of the gap per second): above it,
/// beside it, below it (fire climbs: a 30 cm zone above catches in ~2 s, beside in ~6 s, below in ~40 s).
const SPREAD_UP: f32 = 0.6;
const SPREAD_SIDE: f32 = 0.18;
const SPREAD_DOWN: f32 = 0.025;
/// Unlit zones cool toward the world temperature (share per second).
const COOL: f32 = 0.05;
/// A zone that just caught burns on part of its cells and spreads over the rest: share of it alight a second (cells
/// catch one after another in the cell rule; all of a 30 cm zone alight at once burnt a house out in 3 s).
const FRONT: f32 = 0.25;

#[derive(Clone, Debug)]
pub struct Zone {
    /// Fuel seconds left (sum over its flammable cells) and at the start.
    pub fuel: f32,
    pub fuel0: f32,
    pub lit: bool,
    /// Share of it alight (grows by `FRONT`).
    pub front: f32,
    /// Temperature (°C) and the lowest ignition point of what is in it.
    pub t: f32,
    pub ignite: f32,
    /// Flammable cells, and how many of them face air.
    pub cells: u32,
    pub air: u32,
    /// Char level written so far (0..15, steps of 3).
    pub ch: u8,
    /// Surface cells that carry its flames while lit (body cell indices).
    pub samp: Vec<usize>,
}

/// A piece's zones, keyed by zone index `zx + nx * (zz + nz * zy)`.
#[derive(Clone, Debug, Default)]
pub struct Zones {
    pub z: HashMap<u32, Zone>,
    pub n: [i32; 3],
}

impl Zones {
    pub fn key(&self, x: i32, y: i32, z: i32) -> u32 {
        ((x / ZS) + self.n[0] * ((z / ZS) + self.n[2] * (y / ZS))) as u32
    }
    fn coords(&self, k: u32) -> (i32, i32, i32) {
        let k = k as i32;
        (k % self.n[0], k / (self.n[0] * self.n[2]), (k / self.n[0]) % self.n[2])
    }
    pub fn lit(&self) -> usize {
        self.z.values().filter(|z| z.lit).count()
    }
}

fn air_face(b: &Body, x: i32, y: i32, z: i32) -> Option<V3> {
    for (dx, dy, dz) in [(0, 1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, -1, 0)] {
        if b.get(x + dx, y + dy, z + dz) == 0 {
            return Some(v3(dx as f32, dy as f32, dz as f32));
        }
    }
    None
}

/// Put piece `b` on zones: every flammable cell into its zone (burning ones lit with their fuel left). Its `fire`
/// becomes the lit zones' flame cells and its per-cell heat is dropped (a burning zone's temperature is the flame's).
pub fn zone_body(b: &mut Body, amb: f32) {
    let n = [(b.w + ZS - 1) / ZS, (b.h + ZS - 1) / ZS, (b.d + ZS - 1) / ZS];
    let mut zs = Zones { z: HashMap::new(), n };
    for y in 0..b.h {
        for z in 0..b.d {
            for x in 0..b.w {
                let k = b.idx(x, y, z);
                let m = b.gm[k];
                if m == 0 || b.gb[k] == ASH {
                    continue;
                }
                let mt = material(m);
                if mt.ignite <= 0.0 || mt.fuel <= 0.0 {
                    continue;
                }
                let key = zs.key(x, y, z);
                let burning = b.fire.get(&k).copied();
                let e = zs.z.entry(key).or_insert(Zone { fuel: 0.0, fuel0: 0.0, lit: false, front: 0.0, t: amb, ignite: f32::INFINITY, cells: 0, air: 0, ch: 15, samp: Vec::new() });
                e.fuel += burning.unwrap_or(mt.fuel);
                e.fuel0 += mt.fuel;
                e.cells += 1;
                e.ignite = e.ignite.min(mt.ignite);
                e.ch = e.ch.min(b.gb[k]);
                let air = air_face(b, x, y, z).is_some();
                if air {
                    e.air += 1;
                }
                if burning.is_some() {
                    e.front += 1.0;
                    e.lit = true;
                    e.t = FLAME_T;
                }
                if air && e.samp.len() < SAMPLES && (burning.is_some() || e.samp.is_empty()) {
                    e.samp.push(k);
                }
            }
        }
    }
    b.fire.clear();
    for zn in zs.z.values_mut() {
        zn.ch = zn.ch / 3 * 3;
        zn.front = (zn.front / zn.cells.max(1) as f32).max(0.05);
        if zn.lit {
            let per = zn.fuel / zn.cells.max(1) as f32;
            for &k in &zn.samp {
                b.fire.insert(k, per.max(0.1));
            }
        }
    }
    b.heat.clear();
    b.zones = Some(Box::new(zs));
}

/// Back to cells (before a piece splits, or when its fire is small again): each lit zone's flammable cells burn with
/// an even share of its fuel left.
pub fn unzone(b: &mut Body) {
    let Some(zs) = b.zones.take() else { return };
    for (&key, zn) in &zs.z {
        if !zn.lit {
            continue;
        }
        let per = (zn.fuel / zn.cells.max(1) as f32).max(0.1);
        let (zx, zy, zz) = zs.coords(key);
        for y in zy * ZS..((zy + 1) * ZS).min(b.h) {
            for z in zz * ZS..((zz + 1) * ZS).min(b.d) {
                for x in zx * ZS..((zx + 1) * ZS).min(b.w) {
                    let k = b.idx(x, y, z);
                    let m = b.gm[k];
                    if m != 0 && b.gb[k] != ASH && material(m).ignite > 0.0 && material(m).fuel > 0.0 {
                        b.fire.insert(k, per);
                    }
                }
            }
        }
    }
}

/// What one zone tick of a piece did.
#[derive(Default)]
pub struct ZoneTick {
    /// Flame points (world) where its lit zones meet air.
    pub flames: Vec<V3>,
    /// Cells burnt out (the piece must be split).
    pub gone: bool,
}

/// One fire tick of a zoned piece. `o2_at` gives the oxygen factor's input (breathable share) at a world point.
pub fn tick_zones(b: &mut Body, tick: f32, amb: f32, o2_at: &dyn Fn(V3) -> f32) -> ZoneTick {
    let mut out = ZoneTick::default();
    let Some(mut zs) = b.zones.take() else { return out };
    // cells lit from outside since (a torch, a neighbour's flames: `add_heat_body`) light their zone
    {
        let known: std::collections::HashSet<usize> = zs.z.values().flat_map(|z| z.samp.iter().copied()).collect();
        let new: Vec<usize> = b.fire.keys().copied().filter(|k| !known.contains(k)).collect();
        for k in new {
            let (x, y, z) = b.cell_of(k);
            let key = zs.key(x, y, z);
            match zs.z.get_mut(&key) {
                Some(zn) if zn.fuel > 0.0 => {
                    if !zn.lit {
                        zn.lit = true;
                        zn.front = 0.05;
                        zn.t = FLAME_T;
                    }
                    if zn.samp.len() < SAMPLES {
                        zn.samp.push(k);
                    } else {
                        b.fire.remove(&k);
                    }
                }
                _ => {
                    b.fire.remove(&k);
                }
            }
        }
    }
    // the world's up in the piece's grid, for the spread weights
    let up_l = b.q.conj().rot(V3::Y);
    let keys: Vec<u32> = zs.z.keys().copied().collect();
    let mut warm: Vec<(u32, f32)> = Vec::new();
    let mut burnt: Vec<u32> = Vec::new();
    for key in keys {
        let zn = zs.z.get_mut(&key).unwrap();
        if !zn.lit {
            // cools toward the world's temperature
            zn.t += (amb - zn.t) * (COOL * tick).min(1.0);
            continue;
        }
        // a lit zone whose flame cells were all put out (water, foam) is out
        zn.samp.retain(|k| b.fire.contains_key(k));
        if zn.samp.is_empty() {
            zn.lit = false;
            zn.t = zn.t.min(zn.ignite - 50.0);
            continue;
        }
        let (zx, zy, zz) = {
            let k = key as i32;
            (k % zs.n[0], k / (zs.n[0] * zs.n[2]), (k / zs.n[0]) % zs.n[2])
        };
        let centre = b.to_world(v3((zx * ZS) as f32 + ZS as f32 * 0.5, (zy * ZS) as f32 + ZS as f32 * 0.5, (zz * ZS) as f32 + ZS as f32 * 0.5) * VS);
        let o2 = oxygen_factor(o2_at(centre));
        // air cells burn, buried ones smoulder
        zn.front = (zn.front + FRONT * tick).min(1.0);
        let rate = (zn.air as f32 + SMOULDER * (zn.cells - zn.air) as f32) * o2.max(SMOULDER) * zn.front;
        zn.fuel -= tick * rate;
        zn.t = FLAME_T;
        // flames where its surface cells meet air
        for &k in &zn.samp {
            let (x, y, z) = b.cell_of(k);
            if let Some(a) = air_face(b, x, y, z) {
                out.flames.push(b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS) + a * (VS * 0.6)));
            }
        }
        // char over its cells, in steps of 3
        let ch = (((1.0 - zn.fuel.max(0.0) / zn.fuel0.max(0.1)) * 15.0) as u8).min(15) / 3 * 3;
        let rewrite = ch > zn.ch;
        if rewrite {
            zn.ch = ch;
        }
        if zn.fuel <= 0.0 {
            burnt.push(key);
        } else if rewrite {
            for y in zy * ZS..((zy + 1) * ZS).min(b.h) {
                for z in zz * ZS..((zz + 1) * ZS).min(b.d) {
                    for x in zx * ZS..((zx + 1) * ZS).min(b.w) {
                        let k = b.idx(x, y, z);
                        if b.gm[k] != 0 && b.gb[k] < ch {
                            b.gb[k] = ch;
                        }
                    }
                }
            }
            b.rev = b.rev.wrapping_add(1);
        }
        // heat the neighbour zones
        for (dx, dy, dz) in [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
            let (nx, ny, nz) = (zx + dx, zy + dy, zz + dz);
            if nx < 0 || ny < 0 || nz < 0 || nx >= zs.n[0] || ny >= zs.n[1] || nz >= zs.n[2] {
                continue;
            }
            let up = v3(dx as f32, dy as f32, dz as f32).dot(up_l);
            let k = if up > 0.5 { SPREAD_UP } else if up < -0.5 { SPREAD_DOWN } else { SPREAD_SIDE };
            warm.push(((nx + zs.n[0] * (nz + zs.n[2] * ny)) as u32, k * o2));
        }
    }
    for (key, k) in warm {
        let Some(zn) = zs.z.get_mut(&key) else { continue };
        if zn.lit || zn.fuel <= 0.0 {
            continue;
        }
        zn.t += (FLAME_T - zn.t) * (k * tick).min(1.0);
        if zn.t >= zn.ignite {
            zn.lit = true;
            zn.front = 0.05;
            // its flame cells: surface cells facing air
            let k = key as i32;
            let (zx, zy, zz) = (k % zs.n[0], k / (zs.n[0] * zs.n[2]), (k / zs.n[0]) % zs.n[2]);
            zn.samp.clear();
            'find: for y in zy * ZS..((zy + 1) * ZS).min(b.h) {
                for z in zz * ZS..((zz + 1) * ZS).min(b.d) {
                    for x in zx * ZS..((zx + 1) * ZS).min(b.w) {
                        let c = b.idx(x, y, z);
                        let m = b.gm[c];
                        if m != 0 && b.gb[c] != ASH && material(m).ignite > 0.0 && air_face(b, x, y, z).is_some() {
                            zn.samp.push(c);
                            if zn.samp.len() >= SAMPLES {
                                break 'find;
                            }
                        }
                    }
                }
            }
            let per = (zn.fuel / zn.cells.max(1) as f32).max(0.1);
            for &c in &zn.samp {
                b.fire.insert(c, per);
            }
            if zn.samp.is_empty() {
                // nothing of it faces air: it smoulders out of sight until a neighbour burns away
                zn.lit = false;
            }
        }
    }
    // burnt-out zones drop their flammable cells as ash
    for key in burnt {
        let zn = zs.z.remove(&key).unwrap();
        for k in &zn.samp {
            b.fire.remove(k);
        }
        let k = key as i32;
        let (zx, zy, zz) = (k % zs.n[0], k / (zs.n[0] * zs.n[2]), (k / zs.n[0]) % zs.n[2]);
        for y in zy * ZS..((zy + 1) * ZS).min(b.h) {
            for z in zz * ZS..((zz + 1) * ZS).min(b.d) {
                for x in zx * ZS..((zx + 1) * ZS).min(b.w) {
                    let c = b.idx(x, y, z);
                    let m = b.gm[c];
                    if m != 0 && material(m).ignite > 0.0 && material(m).fuel > 0.0 {
                        b.gm[c] = 0;
                        b.fire.remove(&c);
                    } else if m != 0 && b.gb[c] < crate::fire::SCORCH_LAYER {
                        // what it burnt against is scorched
                        b.gb[c] = crate::fire::SCORCH_LAYER;
                    }
                }
            }
        }
        b.rev = b.rev.wrapping_add(1);
        out.gone = true;
    }
    // nothing burning: back to plain cells (the zones' char stays)
    if zs.z.values().any(|z| z.lit) {
        b.zones = Some(zs);
    } else {
        b.fire.clear();
    }
    out
}
