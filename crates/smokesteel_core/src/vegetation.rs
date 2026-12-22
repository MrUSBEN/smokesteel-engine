//! Vegetation (ENGINE-SPEC `[density]`, batch 14 step 8, first cut): trees and bushes scattered from `PLANTS` rows
//! over the big world's grass, nothing stored. Each 64 m tile is a jittered grid per row: a cell holds a plant when its
//! seeded hash falls under the row's density, on grass (not road, water, a steep slope or under a building). Tiles are
//! made as the player comes near (a few a tick, in `VEG_R`) and dropped far behind; the renderer draws what is there
//! as instances. A blast clears the plants in its reach (they go as chips of wood and leaves). Not yet: grass blades
//! (GPU, `[density]`), impostors far, trees as voxels when touched, burning.
use std::collections::{HashMap, HashSet};

use crate::game::Game;
use crate::math::{v3, V3};
use crate::world::hash;

/// How a plant is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// A trunk with a round crown of a few balls.
    Broadleaf,
    /// A trunk with stacked cones.
    Conifer,
    /// A low clump of balls on the ground.
    Bush,
}

#[derive(Clone, Copy, Debug)]
pub struct PlantKind {
    pub name: &'static str,
    pub form: Form,
    /// Plants per 1000 m² of open grass, and the grid spacing (m) they are jittered in (closest two can stand).
    pub density: f32,
    pub spacing: f32,
    /// Height range (m) and crown radius as a share of the height.
    pub h_min: f32,
    pub h_max: f32,
    pub crown: f32,
    /// Steepest ground (rise over run) it grows on.
    pub slope: f32,
    /// Trunk and foliage colours (sRGB).
    pub trunk: u32,
    pub leaf: u32,
}

pub static PLANTS: [PlantKind; 4] = [
    PlantKind { name: "Oak", form: Form::Broadleaf, density: 2.2, spacing: 9.0, h_min: 6.0, h_max: 11.0, crown: 0.34, slope: 0.5, trunk: 0x57493a, leaf: 0x4a6a2c },
    PlantKind { name: "Pine", form: Form::Conifer, density: 1.6, spacing: 8.0, h_min: 8.0, h_max: 15.0, crown: 0.22, slope: 0.8, trunk: 0x4c3e32, leaf: 0x34532e },
    PlantKind { name: "Bush", form: Form::Bush, density: 9.0, spacing: 4.0, h_min: 0.7, h_max: 1.6, crown: 0.7, slope: 0.7, trunk: 0x4a3a28, leaf: 0x56782f },
    PlantKind { name: "Shrub", form: Form::Bush, density: 6.0, spacing: 3.5, h_min: 0.4, h_max: 0.9, crown: 0.8, slope: 0.9, trunk: 0x4a3a28, leaf: 0x6b7f3a },
];

/// Tile side (m), how far round the player tiles are kept (m), and how many are made a tick.
pub const TILE_M: f32 = 64.0;
pub const VEG_R: f32 = 320.0;
pub const TILES_PER_TICK: usize = 2;

#[derive(Clone, Copy, Debug)]
pub struct Plant {
    pub kind: u8,
    pub pos: V3,
    pub h: f32,
    pub yaw: f32,
    /// Seeded id (tile, row, cell) so a cleared plant stays cleared when its tile is made again.
    pub id: u64,
}

pub struct Vegetation {
    /// The layer switch: off, no plant is made, drawn or hit.
    pub on: bool,
    pub tiles: HashMap<(i32, i32), Vec<Plant>>,
    pub cleared: HashSet<u64>,
    /// Plants alive in the kept tiles (counted when tiles change).
    pub count: usize,
    /// Bumped whenever what is drawn changes (renderers may cache).
    pub version: u64,
}

impl Default for Vegetation {
    fn default() -> Vegetation {
        Vegetation { on: false, tiles: HashMap::new(), cleared: HashSet::new(), count: 0, version: 0 }
    }
}

fn plant_id(tx: i32, tz: i32, row: usize, cx: i32, cz: i32) -> u64 {
    ((tx as u16 as u64) << 48) | ((tz as u16 as u64) << 32) | ((row as u64) << 28) | ((cx as u16 as u64 & 0x3fff) << 14) | (cz as u16 as u64 & 0x3fff)
}

impl Game {
    /// The plants of tile (tx, tz): every `PLANTS` row's jittered grid where it may grow.
    fn make_tile(&self, tx: i32, tz: i32) -> Vec<Plant> {
        let Some(os) = self.outskirts.as_ref() else { return Vec::new() };
        let t = &os.store.terrain;
        let (x0, z0) = (tx as f32 * TILE_M, tz as f32 * TILE_M);
        let mut out = Vec::new();
        for (ri, k) in PLANTS.iter().enumerate() {
            let n = (TILE_M / k.spacing).floor() as i32;
            let p_cell = (k.density / 1000.0 * k.spacing * k.spacing).min(1.0);
            for cz in 0..n {
                for cx in 0..n {
                    let (gx, gz) = (tx * n + cx, tz * n + cz);
                    let s = ri as i32 * 7919;
                    if hash(gx, s, gz) > p_cell {
                        continue;
                    }
                    let x = x0 + (cx as f32 + 0.15 + 0.7 * hash(gx, s + 1, gz)) * k.spacing;
                    let z = z0 + (cz as f32 + 0.15 + 0.7 * hash(gx, s + 2, gz)) * k.spacing;
                    let id = plant_id(tx, tz, ri, cx, cz);
                    if self.veg.cleared.contains(&id) {
                        continue;
                    }
                    let col = t.column(x, z);
                    if t.mat_below(&col, x, z, 0.01) != crate::material::id::GRASS || t.lake(x, z) {
                        continue;
                    }
                    let h0 = col.h;
                    let d = 1.0;
                    let slope = (t.height(x + d, z) - h0).abs().max((t.height(x, z + d) - h0).abs()) / d;
                    if slope > k.slope {
                        continue;
                    }
                    let h = k.h_min + (k.h_max - k.h_min) * hash(gx, s + 3, gz);
                    let r = (h * k.crown).max(0.5);
                    let (vs, hy) = (crate::world::VS, h0 / crate::world::VS);
                    let lo = [((x - r) / vs) as i32, hy as i32, ((z - r) / vs) as i32];
                    let hi = [((x + r) / vs) as i32 + 1, ((h0 + h) / vs) as i32 + 1, ((z + r) / vs) as i32 + 1];
                    if !t.structures.overlapping(lo, hi).is_empty() {
                        continue;
                    }
                    out.push(Plant { kind: ri as u8, pos: v3(x, h0, z), h, yaw: hash(gx, s + 4, gz) * std::f32::consts::TAU, id });
                }
            }
        }
        out
    }

    /// Keep the tiles round the player made (a few a tick, nearest first) and drop the far ones.
    pub(crate) fn update_vegetation(&mut self) {
        if self.outskirts.is_none() {
            return;
        }
        if !self.veg.on {
            if !self.veg.tiles.is_empty() {
                self.veg.tiles.clear();
                self.veg.count = 0;
                self.veg.version += 1;
            }
            return;
        }
        let me = self.pl.p;
        let r = (VEG_R / TILE_M).ceil() as i32;
        let (cx, cz) = ((me.x / TILE_M).floor() as i32, (me.z / TILE_M).floor() as i32);
        let before = self.veg.tiles.len();
        self.veg.tiles.retain(|&(x, z), _| (x - cx).abs() <= r + 1 && (z - cz).abs() <= r + 1);
        let mut want: Vec<(i32, (i32, i32))> = Vec::new();
        for dz in -r..=r {
            for dx in -r..=r {
                let k = (cx + dx, cz + dz);
                let c = v3((k.0 as f32 + 0.5) * TILE_M, 0.0, (k.1 as f32 + 0.5) * TILE_M);
                if !self.veg.tiles.contains_key(&k) && v3(me.x, 0.0, me.z).dist(c) < VEG_R + TILE_M * 0.71 {
                    want.push((dx * dx + dz * dz, k));
                }
            }
        }
        want.sort_unstable();
        let made = want.len().min(TILES_PER_TICK);
        for &(_, k) in want.iter().take(TILES_PER_TICK) {
            let ps = self.make_tile(k.0, k.1);
            self.veg.tiles.insert(k, ps);
        }
        if made > 0 || self.veg.tiles.len() != before {
            self.veg.count = self.veg.tiles.values().map(|v| v.len()).sum();
            self.veg.version += 1;
        }
    }

    /// A blast at `p` of radius `r` clears the plants in reach (bushes farther than trees' trunks): they go as chips.
    pub fn blast_vegetation(&mut self, p: V3, r: f32) {
        if self.veg.tiles.is_empty() {
            return;
        }
        let reach = r * 1.6 + 0.5;
        let (t0x, t1x) = (((p.x - reach - 20.0) / TILE_M).floor() as i32, ((p.x + reach + 20.0) / TILE_M).floor() as i32);
        let (t0z, t1z) = (((p.z - reach - 20.0) / TILE_M).floor() as i32, ((p.z + reach + 20.0) / TILE_M).floor() as i32);
        let mut gone: Vec<(V3, f32, u32)> = Vec::new();
        for tz in t0z..=t1z {
            for tx in t0x..=t1x {
                let Some(ps) = self.veg.tiles.get_mut(&(tx, tz)) else { continue };
                ps.retain(|pl| {
                    let k = &PLANTS[pl.kind as usize];
                    let c = pl.pos + V3::Y * (pl.h * 0.3);
                    let hit = c.dist(p) < reach + pl.h * k.crown * 0.5;
                    if hit {
                        self.veg.cleared.insert(pl.id);
                        gone.push((pl.pos + V3::Y * (pl.h * 0.6), pl.h, k.leaf));
                    }
                    !hit
                });
            }
        }
        if gone.is_empty() {
            return;
        }
        self.veg.count -= gone.len();
        self.veg.version += 1;
        for (c, h, leaf) in gone.into_iter().take(60) {
            let col = crate::fx::hex(leaf);
            for _ in 0..((h * 2.0) as i32).clamp(2, 14) {
                let r = &mut self.fx.rng;
                let d = v3(r.r(1.0), r.f() + 0.3, r.r(1.0)).norm();
                let o = v3(r.r(h * 0.25), r.r(h * 0.3), r.r(h * 0.25));
                self.fx.chunk(c + o, col, d.x, d.y, d.z, 6.0);
            }
        }
    }
}
