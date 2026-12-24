//! Procedural terrain for big worlds (ENGINE-SPEC `[bigworld]`): terrain is a function, edits are data.
//!
//! A `TerrainDesc` (all numbers, no code per map) gives the height of the ground anywhere: rolling hills from
//! value-noise octaves, a meandering river valley, flat pads for towns, a stepped quarry that exposes the layers,
//! and roads that cut and fill to an even grade. The `STRATA` table says what lies under the surface by depth.
//! Everything is deterministic from the seed, so any chunk can be generated again on demand and only edited chunks
//! are ever stored (`store.rs`).

use crate::material::id;
use crate::structures::{Landmark, Mark, Structures, Village};
use crate::world::{hash, VS};

/// One layer under the surface: `mat` down to `depth` metres below the surface (wobbled by up to `wobble` m of
/// noise so layer boundaries are not flat). The last row runs down for ever.
#[derive(Clone, Copy, Debug)]
pub struct Stratum {
    pub mat: u8,
    pub depth: f32,
    pub wobble: f32,
}

pub const STRATA: [Stratum; 4] = [
    Stratum { mat: id::GRASS, depth: 0.1, wobble: 0.0 },
    Stratum { mat: id::SOIL, depth: 0.9, wobble: 0.35 },
    Stratum { mat: id::CLAY, depth: 3.0, wobble: 1.2 },
    Stratum { mat: id::ROCK, depth: f32::INFINITY, wobble: 0.0 },
];

/// A flat pad (town edge, farm yard): ground blends to `y` inside radius `r`, fully flat inside `r - blend`.
#[derive(Clone, Copy, Debug)]
pub struct Flat {
    pub x: f32,
    pub z: f32,
    pub r: f32,
    pub blend: f32,
    pub y: f32,
}

/// A road: straight segments through `pts` (x, z), `w` m wide, ground cut/filled to a grade, asphalt on top.
#[derive(Clone, Debug)]
pub struct Road {
    pub pts: Vec<(f32, f32)>,
    pub w: f32,
}

/// A quarry: a box dug down in `steps` terraces of `step` m below the ground at its centre.
#[derive(Clone, Copy, Debug)]
pub struct Quarry {
    pub x0: f32,
    pub z0: f32,
    pub x1: f32,
    pub z1: f32,
    pub steps: u32,
    pub step: f32,
}

/// A mountain range: ridged peaks along the polyline `pts`, rising over `w` m to either side of it, up to `amp` m
/// above the ground with ridges `scale` m apart. Rock shows where the range lifts the ground more than `rock_at` m;
/// snow above `snow_y` (m, absolute).
#[derive(Clone, Debug)]
pub struct Range {
    pub pts: Vec<(f32, f32)>,
    pub w: f32,
    pub amp: f32,
    pub scale: f32,
    pub rock_at: f32,
    pub snow_y: f32,
}

#[derive(Clone, Debug)]
pub struct TerrainDesc {
    pub seed: u32,
    /// Map edge in metres (square, from 0).
    pub size: f32,
    /// Mean ground height (m) and hill amplitude (m) / feature size (m).
    pub base: f32,
    pub hill_amp: f32,
    pub hill_scale: f32,
    /// River: runs along z with its centre at `river_x + river_wiggle * sin(z / river_wave)`.
    pub river_x: f32,
    pub river_wiggle: f32,
    pub river_wave: f32,
    pub river_w: f32,
    pub river_depth: f32,
    /// Water surface height (m), below which the river bed is gravel.
    pub water_y: f32,
    pub flats: Vec<Flat>,
    pub roads: Vec<Road>,
    pub quarries: Vec<Quarry>,
    pub ranges: Vec<Range>,
    /// Rough small hills (m amplitude, m feature size) on top of the rolling ones, kept off flats and roads.
    pub rough_amp: f32,
    pub rough_scale: f32,
    /// Villages and large structures (`structures.rs`), and a spot kept clear of houses (the player's start).
    pub villages: Vec<crate::structures::Village>,
    /// Downtowns of skyscrapers, offices and apartment blocks (`structures::District`).
    pub districts: Vec<crate::structures::District>,
    pub landmarks: Vec<crate::structures::Landmark>,
    pub start: (f32, f32),
}

impl TerrainDesc {
    /// The "Outskirts" test map: ~2 x 2 km of hills, a river valley, a quarry, a town edge and a farm.
    pub fn outskirts() -> Self {
        TerrainDesc {
            seed: 7,
            size: 2000.0,
            base: 30.0,
            hill_amp: 22.0,
            hill_scale: 420.0,
            river_x: 1250.0,
            river_wiggle: 140.0,
            river_wave: 260.0,
            river_w: 26.0,
            river_depth: 7.0,
            water_y: 25.5,
            flats: vec![
                // town edge, farm, gas station by the main road, bank square
                Flat { x: 700.0, z: 900.0, r: 230.0, blend: 90.0, y: 31.0 },
                Flat { x: 420.0, z: 1500.0, r: 150.0, blend: 70.0, y: 33.0 },
                Flat { x: 980.0, z: 600.0, r: 60.0, blend: 40.0, y: 31.0 },
                Flat { x: 600.0, z: 760.0, r: 70.0, blend: 30.0, y: 31.0 },
                // downtown (a disc around the district's square, its corners on the blend)
                Flat { x: 648.0, z: 2598.0, r: 600.0, blend: 160.0, y: 30.0 },
            ],
            roads: vec![
                Road { pts: vec![(80.0, 900.0), (500.0, 880.0), (700.0, 900.0), (980.0, 620.0), (1250.0, 560.0), (1900.0, 420.0)], w: 8.0 },
                Road { pts: vec![(700.0, 900.0), (640.0, 1200.0), (420.0, 1500.0)], w: 6.0 },
                Road { pts: vec![(980.0, 620.0), (1500.0, 1100.0), (1640.0, 1580.0)], w: 6.0 },
                // the farm road on south to downtown
                Road { pts: vec![(420.0, 1500.0), (560.0, 1850.0), (648.0, 2150.0)], w: 8.0 },
            ],
            quarries: vec![Quarry { x0: 1560.0, z0: 1480.0, x1: 1720.0, z1: 1620.0, steps: 5, step: 4.0 }],
            ranges: vec![
                // the northern range framing the map, and a spur running down the east side
                Range { pts: vec![(-600.0, -250.0), (300.0, -120.0), (1100.0, -320.0), (2600.0, -150.0)], w: 520.0, amp: 380.0, scale: 260.0, rock_at: 40.0, snow_y: 300.0 },
                Range { pts: vec![(2350.0, 100.0), (2250.0, 900.0), (2450.0, 1800.0), (2300.0, 2600.0)], w: 420.0, amp: 260.0, scale: 220.0, rock_at: 40.0, snow_y: 300.0 },
                // a lone craggy hill west of the farm
                Range { pts: vec![(120.0, 1650.0), (160.0, 1900.0)], w: 170.0, amp: 70.0, scale: 90.0, rock_at: 25.0, snow_y: 9999.0 },
            ],
            rough_amp: 5.0,
            rough_scale: 70.0,
            villages: vec![
                Village { x: 830.0, z: 1060.0, houses: 16 },
                Village { x: 470.0, z: 1360.0, houses: 10 },
                Village { x: 330.0, z: 720.0, houses: 14 },
                Village { x: 1000.0, z: 330.0, houses: 12 },
                Village { x: 1620.0, z: 820.0, houses: 16 },
                Village { x: 1780.0, z: 1250.0, houses: 12 },
                Village { x: 960.0, z: 1520.0, houses: 12 },
                Village { x: 160.0, z: 1150.0, houses: 9 },
                Village { x: 600.0, z: 760.0, houses: 8 },
            ],
            landmarks: vec![
                Landmark { kind: Mark::Mast, x: 880.0, z: 520.0, size: 60.0 },
                Landmark { kind: Mark::Mast, x: 290.0, z: 1260.0, size: 48.0 },
                Landmark { kind: Mark::Mast, x: 1900.0, z: 700.0, size: 72.0 },
                Landmark { kind: Mark::Mast, x: 760.0, z: 250.0, size: 85.0 },
                Landmark { kind: Mark::Silo, x: 452.0, z: 1452.0, size: 16.0 },
                Landmark { kind: Mark::Silo, x: 460.0, z: 1452.0, size: 19.0 },
                Landmark { kind: Mark::Silo, x: 468.0, z: 1452.0, size: 16.0 },
                Landmark { kind: Mark::Hall, x: 1450.0, z: 1360.0, size: 36.0 },
                Landmark { kind: Mark::Chimney, x: 1478.0, z: 1345.0, size: 40.0 },
                Landmark { kind: Mark::Chimney, x: 1486.0, z: 1345.0, size: 32.0 },
                Landmark { kind: Mark::Chimney, x: 770.0, z: 790.0, size: 45.0 },
            ],
            // downtown south of the farms: 7 × 7 blocks of 112 m, streets 16 m, a 1 km supertall at the centre
            districts: vec![crate::structures::District { x0: 200.0, z0: 2150.0, x1: 1096.0, z1: 3046.0, block: 112.0, street: 16.0, seed: 11, top: 280 }],
            start: (705.0, 912.0),
        }
    }
}

/// Smooth value noise in 0..1 on a lattice of spacing 1.
fn vnoise(seed: u32, x: f32, z: f32) -> f32 {
    let (ix, iz) = (x.floor() as i32, z.floor() as i32);
    let (fx, fz) = (x - ix as f32, z - iz as f32);
    let s = |v: f32| v * v * (3.0 - 2.0 * v);
    let (ux, uz) = (s(fx), s(fz));
    let h = |a: i32, b: i32| hash(a, seed as i32, b);
    let a = h(ix, iz) + (h(ix + 1, iz) - h(ix, iz)) * ux;
    let b = h(ix, iz + 1) + (h(ix + 1, iz + 1) - h(ix, iz + 1)) * ux;
    a + (b - a) * uz
}

/// Fractal noise in roughly -1..1.
fn fbm(seed: u32, x: f32, z: f32, oct: u32) -> f32 {
    let (mut a, mut f, mut sum, mut norm) = (1.0, 1.0, 0.0, 0.0);
    for o in 0..oct {
        sum += a * (vnoise(seed.wrapping_add(o * 101), x * f, z * f) * 2.0 - 1.0);
        norm += a;
        a *= 0.5;
        f *= 2.03;
    }
    sum / norm
}

/// Ridged fractal noise in 0..1: sharp crests where plain noise crosses its middle.
fn ridged(seed: u32, x: f32, z: f32, oct: u32) -> f32 {
    let (mut a, mut f, mut sum, mut norm, mut w) = (1.0, 1.0, 0.0, 0.0, 1.0f32);
    for o in 0..oct {
        let n = 1.0 - (vnoise(seed.wrapping_add(o * 57), x * f, z * f) * 2.0 - 1.0).abs();
        let n = n * n * w;
        w = (n * 1.6).clamp(0.0, 1.0);
        sum += a * n;
        norm += a;
        a *= 0.5;
        f *= 2.1;
    }
    sum / norm
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Distance from (x, z) to segment a-b, and the position along it (0..1).
fn seg_dist(x: f32, z: f32, a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let l2 = (dx * dx + dz * dz).max(1e-6);
    let t = (((x - a.0) * dx + (z - a.1) * dz) / l2).clamp(0.0, 1.0);
    let (px, pz) = (a.0 + dx * t, a.1 + dz * t);
    (((x - px).powi(2) + (z - pz).powi(2)).sqrt(), t)
}

/// What the ground is at a column: height and the surface material override (road, river bed).
#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub h: f32,
    pub top: u8,
    /// Thickness (m) of the `top` override layer.
    pub top_d: f32,
    /// Metres dug away above this surface (quarry, crater): the layers start that far down, so cuts expose clay and
    /// rock. Below zero: thrown on top of them (a crater's rim).
    pub strip: f32,
}

pub struct Terrain {
    pub d: TerrainDesc,
    /// Buildings and landmarks stamped into the ground.
    pub structures: Structures,
    /// Big events written into the generator at their own size (S2e, `Scar`): read by every worker through the
    /// shared terrain. `scar_n` is the quick check (most columns never look at the list).
    scars: std::sync::RwLock<Vec<Scar>>,
    scar_n: std::sync::atomic::AtomicUsize,
    /// Bricks (16³ cells, one page) a coarse break-off took out of the generator (batch 14, `coarse.rs`): they read
    /// as air from then on. A falling 100 m chunk is a few thousand keys, not millions of cleared cells.
    voids: std::sync::RwLock<std::collections::HashSet<(u8, [i32; 3])>>,
    void_n: std::sync::atomic::AtomicUsize,
    /// Mounds of rubble (`rubble.rs`), on top of everything else.
    heaps: std::sync::RwLock<Vec<crate::rubble::Heap>>,
    heap_n: std::sync::atomic::AtomicUsize,
    heap_tiles: std::sync::RwLock<HeapTiles>,
    /// A bit for every tile (hashed) a heap ever reached: an empty cell anywhere else asks no lock.
    heap_bits: [std::sync::atomic::AtomicU64; 64],
    /// Water standing in the craters (`Pool`), and a count that moves with them.
    pools: std::sync::RwLock<Vec<Pool>>,
    pool_n: std::sync::atomic::AtomicUsize,
    patches: Patches,
}

/// Edge (cells) of a cached ground patch: one world page.
pub const PATCH: i32 = crate::world::CS;
/// Patches kept with their columns, and with bounds only, per shard.
const PATCH_CAP: usize = 256;
const BOUNDS_CAP: usize = 1 << 14;

/// The ground under one page column: every column worked out, and what scars cleared there.
pub struct Patch {
    pub cols: Vec<Column>,
    pub cuts: Option<Vec<Option<Cut>>>,
}

/// Lowest and highest ground (m) of a patch, and whether any column is dug (quarry).
type Bounds = (f32, f32, bool);

/// Ground patches worked out so far, shared by every thread; a scar drops the ones it reaches.
#[derive(Default)]
struct Patches {
    full: [std::sync::Mutex<std::collections::HashMap<(i32, i32), std::sync::Arc<Patch>>>; 16],
    bounds: [std::sync::Mutex<std::collections::HashMap<(i32, i32), Bounds>>; 16],
    /// Moves when patches are dropped: one worked out from the old ground meanwhile is not kept.
    epoch: std::sync::atomic::AtomicUsize,
}

fn patch_shard(k: (i32, i32)) -> usize {
    (k.0.wrapping_mul(73_856_093) ^ k.1.wrapping_mul(19_349_663)) as usize & 15
}

/// Is brick `b` inside a voided block of any level?
fn void_in(v: &std::collections::HashSet<(u8, [i32; 3])>, b: [i32; 3]) -> bool {
    (0..=crate::coarse::MAX_L).any(|l| {
        let n = crate::coarse::side(l);
        v.contains(&(l, [b[0].div_euclid(n), b[1].div_euclid(n), b[2].div_euclid(n)]))
    })
}

/// The shaped heaps over each `HEAP_TILE` tile of the land.
type HeapTiles = std::collections::HashMap<(i32, i32), Vec<crate::rubble::Heap>>;
/// Cells a tile side.
const HEAP_TILE: i32 = 64;
fn heap_bit(t: (i32, i32)) -> (usize, u64) {
    let h = (t.0.wrapping_mul(73_856_093) ^ t.1.wrapping_mul(19_349_663)) as u32;
    let h = (h ^ h >> 15) & 4095;
    ((h >> 6) as usize, 1 << (h & 63))
}

/// A big event's mark on the land, as coarse as it is big (S2e "big events at their own size"): a bowl-shaped crater
/// of radius `r` and depth `depth` under ground height `y` at (`x`, `z`), its floor glassed to slag; out to `level_r`
/// everything built is levelled to a `stump` (m) of wall above the ground. It is part of the generator, so it costs
/// nothing to keep and every page, mesh and tile made after it shows it; what was already in memory is cut once
/// (`Game::apply_scar`). A 100 m blast is a few numbers, not billions of 5 cm cells.
#[derive(Clone, Copy, Debug)]
pub struct Scar {
    pub x: f32,
    pub z: f32,
    pub y: f32,
    pub r: f32,
    pub depth: f32,
    pub level_r: f32,
    pub stump: f32,
    /// The blast's sphere (centre height, radius; m) for one that went off in or on something tall: only what is in it
    /// goes, the building above stands or falls by its support. `None` levels everything up to the sky (a nuke).
    pub ball: Option<(f32, f32)>,
}

/// The heights (m) between which a scar cleared what was built at one column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub from: f32,
    pub to: f32,
}

impl Cut {
    #[inline]
    pub fn has(&self, y: f32) -> bool {
        y > self.from && y <= self.to
    }
}

/// Craters from this radius (m) up make the hills round them slump: the slope (rise per metre) that holds, and how far
/// out it reaches (× the crater's radius).
const SLUMP_FROM: f32 = 12.0;
const SLUMP: f32 = 1.15;
const SLUMP_R: f32 = 2.2;

/// Craters from this radius (m) hold their own water (`Pool`); in smaller ones a lake just closes over again.
const POOL_R: f32 = 4.0;
/// Farthest out a lip is looked for (× radius): past the thrown-out rim's crest.
const LIP_MAX: f32 = 1.12;
/// How fast water gets through the loose rim (m/s per metre of head, over the wet part of the rim's length), and how much
/// faster where the rim is under the water line.
const SEEP: f32 = 1.5;
const BREACH: f32 = 4.0;

/// The water in one crater: a single level, so it can neither blow up nor run away. The blast throws the lake out;
/// then it comes back through and over the rim until it stands as high as the water around it, or stays dry when there
/// is none. `columns` waves and spills run on top of it near the player.
#[derive(Clone, Debug)]
pub struct Pool {
    pub x: f32,
    pub z: f32,
    pub r: f32,
    /// Lowest ground in it, and the level now (m; at the floor = dry).
    pub floor: f32,
    pub top: f32,
    pub level: f32,
    /// Share of the rim with open water behind it (breached parts count `BREACH` times).
    pub feed: f32,
    /// Where the ground falls away into it, by direction (`LIPS` steps round, from +x toward +z): distance from the
    /// middle and height there (m). The lake ends at this line and pours over it wherever it is under the water.
    pub lip: std::sync::Arc<Vec<(f32, f32)>>,
}

/// Directions a crater's lip is kept in, and most craters with water of their own (the smallest go back to the lake).
pub const LIPS: usize = 128;
pub const MAX_POOLS: usize = 24;

impl Pool {
    /// Lip (distance, height) in direction (dx, dz) from the middle.
    pub fn lip_at(&self, dx: f32, dz: f32) -> (f32, f32) {
        let a = (dz.atan2(dx) / std::f32::consts::TAU).rem_euclid(1.0) * LIPS as f32;
        let (i, f) = (a as usize % LIPS, a.fract());
        let (p, q) = (self.lip[i], self.lip[(i + 1) % LIPS]);
        (p.0 + (q.0 - p.0) * f, p.1 + (q.1 - p.1) * f)
    }
    /// Is (x, z) inside its lip?
    pub fn holds(&self, x: f32, z: f32) -> bool {
        let (dx, dz) = (x - self.x, z - self.z);
        let d = dx.hypot(dz);
        d < self.r * 0.5 || (d < self.r * LIP_MAX && d < self.lip_at(dx, dz).0)
    }
    /// Height of its bowl under (x, z): where craters cut into each other, the lowest one's water stands there.
    fn bowl(&self, x: f32, z: f32) -> f32 {
        self.floor + (self.top - self.floor) * ((x - self.x).powi(2) + (z - self.z).powi(2)) / (self.r * self.r)
    }
    /// The crater of `v` whose water (x, z) is under.
    pub fn over(v: &[Pool], x: f32, z: f32) -> Option<&Pool> {
        v.iter().filter(|p| p.holds(x, z)).min_by(|a, b| a.bowl(x, z).total_cmp(&b.bowl(x, z)))
    }

    /// Water in it (m³): a bowl up to the level.
    pub fn volume(&self) -> f32 {
        let h = (self.level - self.floor).max(0.0);
        0.5 * std::f32::consts::PI * self.r_at(self.level).powi(2) * h
    }

    /// Bowl radius (m) at height `y`.
    pub fn r_at(&self, y: f32) -> f32 {
        self.r * ((y - self.floor) / (self.top - self.floor).max(0.1)).clamp(0.0, 1.0).sqrt()
    }
    pub fn wet(&self) -> bool {
        self.level > self.floor + 0.05
    }
}

impl Scar {
    /// Horizontal distance from the centre.
    #[inline]
    pub fn dist(&self, x: f32, z: f32) -> f32 {
        ((x - self.x).powi(2) + (z - self.z).powi(2)).sqrt()
    }
    /// Horizontal reach (m): the levelled ring, the thrown-out rim, or for a big one the slopes that slump into it.
    pub fn reach(&self) -> f32 {
        self.level_r.max(self.r * if self.r >= SLUMP_FROM { SLUMP_R } else { 1.3 })
    }
    /// Height (m) ground at `d` m from the centre stands to at most: past the bowl's edge a slope at rest.
    #[inline]
    fn slump(&self, d: f32) -> f32 {
        if self.r >= SLUMP_FROM && d < self.r * SLUMP_R { self.y + (d - self.r) * SLUMP } else { f32::MAX }
    }
    /// Global cell box (lo inclusive, hi exclusive) it can change.
    pub fn cell_box(&self) -> ([i32; 3], [i32; 3]) {
        let r = self.reach();
        let c = |v: f32| (v / VS).floor() as i32;
        let up = self.ball.map_or(60.0, |(y, b)| (y + b - self.y + 1.0).max(60.0));
        ([c(self.x - r), c(self.y - self.depth - 2.0).max(crate::world::Y_MIN), c(self.z - r)], [c(self.x + r) + 1, c(self.y + up + if self.r >= SLUMP_FROM { self.r * SLUMP_R } else { 0.0 }), c(self.z + r) + 1])
    }
}

impl Terrain {
    pub fn new(d: TerrainDesc) -> Self {
        let mut t = Terrain { d, structures: Structures::default(), scars: Default::default(), scar_n: Default::default(), voids: Default::default(), void_n: Default::default(), heaps: Default::default(), heap_n: Default::default(), heap_tiles: Default::default(), heap_bits: std::array::from_fn(|_| Default::default()), pools: Default::default(), pool_n: Default::default(), patches: Default::default() };
        t.structures = crate::structures::place(&t, t.d.start);
        t
    }

    /// Natural ground before roads: hills, river valley, flats, quarry.
    fn natural(&self, x: f32, z: f32) -> (f32, bool, f32) {
        let (h, river, strip, _) = self.natural_full(x, z);
        (h, river, strip)
    }

    /// Natural ground plus how much a mountain range lifted it (m) and that range's snow line.
    fn natural_full(&self, x: f32, z: f32) -> (f32, bool, f32, (f32, f32, f32)) {
        let d = &self.d;
        let mut h = d.base + d.hill_amp * fbm(d.seed, x / d.hill_scale, z / d.hill_scale, 5);
        // rough small hills, faded out on flats below
        let mut flat_k = 0.0f32;
        for f in &d.flats {
            let r = ((x - f.x).powi(2) + (z - f.z).powi(2)).sqrt();
            flat_k = flat_k.max(1.0 - smooth(f.r - f.blend, f.r + 60.0, r));
        }
        h += d.rough_amp * fbm(d.seed + 77, x / d.rough_scale, z / d.rough_scale, 3) * (1.0 - flat_k);
        let mut lift = (0.0f32, 0.0f32, f32::MAX);
        for r in &d.ranges {
            let mut dist = f32::MAX;
            for w in r.pts.windows(2) {
                dist = dist.min(seg_dist(x, z, w[0], w[1]).0);
            }
            if dist < r.w {
                let k = 1.0 - smooth(0.0, r.w, dist);
                let m = r.amp * k * k * (0.35 + 0.65 * ridged(d.seed + 211, x / r.scale, z / r.scale, 5));
                h += m;
                if m > lift.0 {
                    lift = (m, r.rock_at, r.snow_y);
                }
            }
        }
        // valley: a wide gentle dip around the river, then the channel itself
        let rc = d.river_x + d.river_wiggle * (z / d.river_wave).sin() + 40.0 * (z / 97.0).sin();
        let rd = (x - rc).abs();
        let valley = 1.0 - smooth(d.river_w, d.river_w * 9.0, rd);
        h += (d.water_y + 1.5 - h) * valley * 0.85;
        let chan = 1.0 - smooth(d.river_w * 0.5, d.river_w * 0.5 + 6.0, rd);
        h -= d.river_depth * chan;
        for f in &d.flats {
            let r = ((x - f.x).powi(2) + (z - f.z).powi(2)).sqrt();
            let k = 1.0 - smooth(f.r - f.blend, f.r, r);
            h += (f.y - h) * k;
        }
        let mut strip = 0.0f32;
        for q in &d.quarries {
            if x > q.x0 && x < q.x1 && z > q.z0 && z < q.z1 {
                // terraces: each step one band further in from the rim
                let inset = (x - q.x0).min(q.x1 - x).min(z - q.z0).min(q.z1 - z);
                let band = (inset / 12.0).floor().min(q.steps as f32);
                let rim = self.d.base;
                let cut = h.min(rim - band * q.step);
                strip = strip.max(h - cut);
                h = cut;
            }
        }
        // where a range lifted the ground past its rock line, the soil is gone (rock shows)
        if lift.0 > lift.1 {
            strip = strip.max(((lift.0 - lift.1) * 0.3).min(6.0));
        }
        (h, chan > 0.5, strip, lift)
    }

    /// Ground column at (x, z) metres.
    pub fn column(&self, x: f32, z: f32) -> Column {
        self.column_with(x, z, true)
    }

    /// Is (x, z) under the generator's open water (river or lake: the ground as generated, before any big-event scar,
    /// lies below the water line)? Water does not appear in a crater just because it is deep: only `columns` water
    /// that flows there fills it.
    pub fn lake(&self, x: f32, z: f32) -> bool {
        !self.in_pool(x, z) && self.natural_lake(x, z)
    }

    /// Is (x, z) inside a crater with its own water level (dry or not)?
    pub fn in_pool(&self, x: f32, z: f32) -> bool {
        self.pool_version() != 0 && self.pools.read().unwrap().iter().any(|p| p.holds(x, z))
    }

    /// Level of the open water over (x, z): the lake's, or that of the water in a crater.
    pub fn open_level(&self, x: f32, z: f32) -> Option<f32> {
        if self.pool_version() != 0 {
            if let Some(p) = Pool::over(&self.pools.read().unwrap(), x, z) {
                return p.wet().then_some(p.level);
            }
        }
        self.natural_lake(x, z).then_some(self.d.water_y)
    }

    pub fn pools(&self) -> Vec<Pool> {
        if self.pool_version() == 0 { Vec::new() } else { self.pools.read().unwrap().clone() }
    }
    pub fn pool_version(&self) -> usize {
        self.pool_n.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A new crater's water: none yet, and how much of its rim the lake reaches.
    fn add_pool(&self, sc: &Scar) {
        let floor = sc.y - sc.depth;
        if sc.r < POOL_R || floor > self.d.water_y - 0.5 {
            return;
        }
        let mut v = self.pools();
        // (craters this one swallowed)
        v.retain(|p| (p.x - sc.x).hypot(p.z - sc.z) + p.r > sc.r);
        v.push(Pool { x: sc.x, z: sc.z, r: sc.r, floor, top: sc.y, level: floor, feed: 0.0, lip: Default::default() });
        if v.len() > MAX_POOLS {
            let small = (0..v.len()).min_by(|&a, &b| v[a].r.total_cmp(&v[b].r)).unwrap();
            v.remove(small);
        }
        // the new hole cut into its neighbours' lips too
        for p in v.iter_mut().filter(|p| (p.x - sc.x).hypot(p.z - sc.z) < (p.r + sc.r) * 1.3) {
            p.lip = std::sync::Arc::new(self.lips(p));
        }
        for i in 0..v.len() {
            let p = &v[i];
            let mut feed = 0.0;
            for (k, &(d, h)) in p.lip.iter().enumerate() {
                let (s, c) = (k as f32 / LIPS as f32 * std::f32::consts::TAU).sin_cos();
                let far = |f: f32| (p.x + c * d * f, p.z + s * d * f);
                let q = far(1.25);
                if Pool::over(&v, q.0, q.1).is_none() && self.natural_lake(q.0, q.1) {
                    feed += if h < self.d.water_y - 0.1 { BREACH } else { 1.0 } / LIPS as f32;
                }
            }
            v[i].feed = feed;
        }
        *self.pools.write().unwrap() = v;
        self.pool_n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Where the ground falls away into crater `p`, by direction: inward from outside its rim to where it first drops
    /// well under the highest point passed.
    fn lips(&self, p: &Pool) -> Vec<(f32, f32)> {
        const DROP: f32 = 0.3;
        let mut v = vec![(0.0f32, 0.0f32); LIPS];
        crate::pool::par_each(&mut v, |k, o| {
            let (s, c) = (k as f32 / LIPS as f32 * std::f32::consts::TAU).sin_cos();
            let step = (p.r / 160.0).max(0.2);
            let (mut d, mut hi, mut at) = (p.r * LIP_MAX, f32::MIN, p.r * LIP_MAX);
            while d > p.r * 0.5 {
                let h = self.height(p.x + c * d, p.z + s * d);
                if h >= hi - 0.05 {
                    (hi, at) = (hi.max(h), d);
                } else if h < hi - DROP {
                    break;
                }
                d -= step;
            }
            *o = (at, hi);
        });
        // (a line, not a saw: stones and clods beside each other do not move it)
        for _ in 0..2 {
            let w = v.clone();
            for k in 0..LIPS {
                let (a, b) = (w[(k + LIPS - 1) % LIPS], w[(k + 1) % LIPS]);
                v[k] = (w[k].0 * 0.5 + (a.0 + b.0) * 0.25, w[k].1 * 0.5 + (a.1 + b.1) * 0.25);
            }
        }
        v
    }

    /// Crater water, one step of `dt` s: in from the lake, and between craters that cut into each other. Returns whether
    /// a level moved. A level only ever moves part of the way to where it is going, so any step is stable.
    pub fn step_pools(&self, dt: f32) -> bool {
        if self.pool_version() == 0 {
            return false;
        }
        let mut v = self.pools();
        let wy = self.d.water_y;
        let mut moved = false;
        for p in v.iter_mut().filter(|p| p.feed > 0.0 && p.level < wy - 0.01) {
            // through 2πr of rim into πr² of water
            let k = 1.0 - (-dt * 2.0 * SEEP * p.feed * p.r / p.r_at(p.level + 1.0).max(1.0).powi(2)).exp();
            p.level += (wy - p.level) * k;
            moved = true;
        }
        for i in 0..v.len() {
            for j in i + 1..v.len() {
                let (a, b) = (&v[i], &v[j]);
                let d = (a.x - b.x).hypot(a.z - b.z);
                if d >= a.r + b.r || (a.level - b.level).abs() < 0.02 {
                    continue;
                }
                // the ridge between them, where the two circles meet
                let t = ((d * d + a.r * a.r - b.r * b.r) / (2.0 * d.max(0.1)) / d.max(0.1)).clamp(0.0, 1.0);
                let ridge = self.height(a.x + (b.x - a.x) * t, a.z + (b.z - a.z) * t);
                let (hi, lo) = if a.level > b.level { (i, j) } else { (j, i) };
                if v[hi].level <= ridge + 0.02 {
                    continue;
                }
                let (ah, al) = (v[hi].r_at(v[hi].level).max(1.0).powi(2), v[lo].r_at(v[lo].level + 1.0).max(1.0).powi(2));
                let even = ((v[hi].level * ah + v[lo].level * al) / (ah + al)).max(ridge);
                let k = 1.0 - (-dt * 0.5f32).exp();
                let dh = (v[hi].level - even) * k;
                v[hi].level -= dh;
                v[lo].level = (v[lo].level + dh * ah / al).min(v[hi].level);
                moved = true;
            }
        }
        if moved {
            *self.pools.write().unwrap() = v;
        }
        moved
    }

    /// Is (x, z) under the lake or river as generated, craters or not?
    pub fn natural_lake(&self, x: f32, z: f32) -> bool {
        self.column_with(x, z, false).h < self.d.water_y - 0.05
    }

    fn column_with(&self, x: f32, z: f32, scars: bool) -> Column {
        let (mut h, _, mut strip, lift) = self.natural_full(x, z);
        // beds and banks are stones, in a band that wanders a little up the shore (a quarry's floor stays bare rock)
        let bank = self.d.water_y + 0.05 + if (h - self.d.water_y).abs() < 1.0 { 0.22 * vnoise(94, x * 0.3, z * 0.3) } else { 0.0 };
        let mut top = if h < bank && strip < 1.0 { id::GRAVEL } else if h > lift.2 { id::SNOW } else { 0 };
        let mut top_d = 0.6;
        for r in &self.d.roads {
            for w in r.pts.windows(2) {
                let (dist, t) = seg_dist(x, z, w[0], w[1]);
                if dist < r.w * 0.5 + 6.0 {
                    // grade: the road follows the natural ground at its ends, linearly between
                    let ha = self.natural(w[0].0, w[0].1).0;
                    let hb = self.natural(w[1].0, w[1].1).0;
                    let grade = ha + (hb - ha) * t;
                    let k = 1.0 - smooth(r.w * 0.5, r.w * 0.5 + 6.0, dist);
                    h += (grade - h) * k;
                    if dist < r.w * 0.5 {
                        top = id::ASPHALT;
                        top_d = 0.25;
                    }
                }
            }
        }
        for q in &self.d.districts {
            if let Some((up, m)) = q.ground(x, z) {
                h += up;
                top = m;
                top_d = 0.25;
            }
        }
        if scars && self.scar_n.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            for sc in self.scars.read().unwrap().iter() {
                let d = sc.dist(x, z);
                // loose ground, pinned to the world: patches (a few metres) and streaks thrown out along the radius
                let patch = fbm(91, x * 0.18, z * 0.18, 3) * 0.5 + 0.5;
                let fine = vnoise(92, x * 1.3, z * 1.3);
                let ang = (z - sc.z).atan2(x - sc.x);
                let streak = vnoise(93, ang * sc.r * 0.35, d * 0.04);
                if d < sc.r {
                    let k = d / sc.r;
                    let floor = sc.y - sc.depth * (1.0 - k * k);
                    if floor < h {
                        // (the layers stay where they were: the bowl cuts down through them)
                        strip += h - floor;
                        h = floor;
                        // fused only at the very centre; the bowl is churned soil with clay showing and stones
                        top = if k < 0.12 + 0.08 * patch {
                            id::SLAG
                        } else if fine > 0.88 {
                            id::GRAVEL
                        } else if patch > 0.62 {
                            id::CLAY
                        } else {
                            id::SOIL
                        };
                        top_d = 0.4;
                    }
                } else if let Some(to) = Some(sc.slump(d) + ((patch - 0.5) * 14.0 + (streak - 0.5) * 10.0) * ((d / sc.r - 1.0) * 3.0).min(1.0)).filter(|&to| h > to) {
                    // a mountainside over the hole slides down to a slope that holds, its inside laid bare (its lumps
                    // start past the hole's edge: at it they cut pits into flat ground, a ring of fins round every crater)
                    strip += h - to;
                    h = to;
                    top = 0;
                } else if d < sc.r * 1.3 {
                    // the thrown-out rim
                    let k = (d - sc.r) / (sc.r * 0.3);
                    // (under water it washes away again: the lake runs in over its own bed)
                    let dry = smooth(self.d.water_y - 0.4, self.d.water_y + 1.2, h);
                    let up = sc.depth * 0.12 * (1.0 - k) * (k * 4.0).min(1.0) * dry;
                    h += up;
                    strip -= up;
                }
                // the levelled ring is burnt bare: soil and thrown-out clay and stones where the grass was, grass
                // surviving in tufts toward its outer edge (no hard circle)
                if d >= sc.r && d < sc.level_r && top == 0 {
                    let out = (d - sc.r) / (sc.level_r - sc.r).max(1.0);
                    if out + (patch - 0.5) * 0.5 + (fine - 0.5) * 0.25 < 0.92 {
                        let ejecta = (1.0 - out).powi(2) * (0.4 + streak);
                        top = if fine > 0.94 - ejecta * 0.2 {
                            id::GRAVEL
                        } else if streak * (1.0 - out) > 0.45 || patch > 0.72 {
                            id::CLAY
                        } else {
                            id::SOIL
                        };
                        top_d = 0.15;
                    }
                }
            }
        }
        Column { h, top, top_d, strip }
    }

    /// Add a scar to the generator (every worker sharing this terrain sees it from now on).
    pub fn add_scar(&self, sc: Scar) {
        self.scars.write().unwrap().push(sc);
        self.scar_n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.patches.epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (lo, hi) = sc.cell_box();
        let (a, b) = ([lo[0].div_euclid(PATCH), lo[2].div_euclid(PATCH)], [(hi[0] - 1).div_euclid(PATCH), (hi[2] - 1).div_euclid(PATCH)]);
        let hit = |k: &(i32, i32)| k.0 >= a[0] && k.0 <= b[0] && k.1 >= a[1] && k.1 <= b[1];
        for i in 0..16 {
            self.patches.full[i].lock().unwrap().retain(|k, _| !hit(k));
        }
        if (b[0] - a[0] + 1) as i64 * (b[1] - a[1] + 1) as i64 > 20_000 {
            for m in &self.patches.bounds {
                m.lock().unwrap().retain(|k, _| !hit(k));
            }
        } else {
            for z in a[1]..=b[1] {
                for x in a[0]..=b[0] {
                    self.patches.bounds[patch_shard((x, z))].lock().unwrap().remove(&(x, z));
                }
            }
        }
        self.add_pool(&sc);
    }

    /// The ground patch at patch coordinates `k` (from the cache, or worked out now).
    pub fn patch(&self, k: (i32, i32)) -> std::sync::Arc<Patch> {
        let si = patch_shard(k);
        if let Some(p) = self.patches.full[si].lock().unwrap().get(&k) {
            return p.clone();
        }
        let e = self.patches.epoch.load(std::sync::atomic::Ordering::SeqCst);
        let at = |i: i32| ((k.0 * PATCH + i % PATCH) as f32 * VS + VS * 0.5, (k.1 * PATCH + i / PATCH) as f32 * VS + VS * 0.5);
        let cols: Vec<Column> = (0..PATCH * PATCH).map(|i| { let (x, z) = at(i); self.column(x, z) }).collect();
        let mut cuts = None;
        if self.scar_n.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            let v: Vec<Option<Cut>> = (0..PATCH * PATCH).map(|i| { let (x, z) = at(i); self.scar_cut(x, z, cols[i as usize].h) }).collect();
            if v.iter().any(|c| c.is_some()) {
                cuts = Some(v);
            }
        }
        let p = std::sync::Arc::new(Patch { cols, cuts });
        let mut m = self.patches.full[si].lock().unwrap();
        if self.patches.epoch.load(std::sync::atomic::Ordering::SeqCst) == e {
            if m.len() >= PATCH_CAP {
                let old: Vec<(i32, i32)> = m.keys().take(PATCH_CAP / 8).copied().collect();
                for k in old {
                    m.remove(&k);
                }
            }
            m.insert(k, p.clone());
        }
        p
    }

    /// Lowest and highest ground (m) of patch `k`, and whether any of it is heaped up.
    pub fn patch_bounds(&self, k: (i32, i32)) -> Bounds {
        let si = patch_shard(k);
        if let Some(b) = self.patches.bounds[si].lock().unwrap().get(&k) {
            return *b;
        }
        let e = self.patches.epoch.load(std::sync::atomic::Ordering::SeqCst);
        let p = self.patch(k);
        let b = p.cols.iter().fold((f32::MAX, f32::MIN, false), |b, c| (b.0.min(c.h), b.1.max(c.h), b.2 || c.strip < 0.0));
        let mut m = self.patches.bounds[si].lock().unwrap();
        if self.patches.epoch.load(std::sync::atomic::Ordering::SeqCst) == e {
            if m.len() >= BOUNDS_CAP {
                m.clear();
            }
            m.insert(k, b);
        }
        b
    }

    /// Changes to the generator so far (scars, voids): anything caching what it gives starts again when this moves.
    pub fn version(&self) -> usize {
        self.scar_n.load(std::sync::atomic::Ordering::Relaxed) + self.void_n.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Take blocks out of the generator (level `l`, coordinates in blocks of 4^l bricks of 16 cells, `coarse.rs`):
    /// air from now on.
    pub fn add_voids(&self, b: &[(u8, [i32; 3])]) {
        if b.is_empty() {
            return;
        }
        self.voids.write().unwrap().extend(b.iter().copied());
        self.void_n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    /// `is_void` for many bricks in a row: the list is held once, the last answer kept.
    pub fn void_test(&self) -> impl Fn([i32; 3]) -> bool + '_ {
        let v = (self.void_n.load(std::sync::atomic::Ordering::Relaxed) != 0).then(|| self.voids.read().unwrap());
        let last = std::cell::Cell::new(([i32::MIN; 3], false));
        move |b| {
            let Some(v) = &v else { return false };
            if last.get().0 != b {
                last.set((b, void_in(v, b)));
            }
            last.get().1
        }
    }
    pub fn heap_count(&self) -> usize {
        self.heap_n.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn heaps(&self) -> Vec<crate::rubble::Heap> {
        if self.heap_count() == 0 { Vec::new() } else { self.heaps.read().unwrap().clone() }
    }
    pub(crate) fn heap_at(&self, i: usize) -> Option<crate::rubble::Heap> {
        self.heaps.read().unwrap().get(i).copied()
    }
    /// Add heap `h`, or replace the one with its id.
    pub(crate) fn put_heap(&self, h: crate::rubble::Heap) {
        let mut v = self.heaps.write().unwrap();
        let old = v.iter().position(|o| o.id == h.id);
        self.tile_heap(old.map(|i| v[i]), Some(h));
        match old {
            Some(i) => v[i] = h,
            None => v.push(h),
        }
        self.heap_n.store(v.len(), std::sync::atomic::Ordering::Relaxed);
    }
    /// Could rubble lie at this cell (a heap reaches its tile), or are its cells stored?
    pub(crate) fn has_page_or_heap(&self, w: &crate::world::World, c: (i32, i32, i32)) -> bool {
        let (i, b) = heap_bit((c.0.div_euclid(HEAP_TILE), c.2.div_euclid(HEAP_TILE)));
        self.heap_bits[i].load(std::sync::atomic::Ordering::Relaxed) & b != 0 || w.mat.has_page(crate::world::idx(c.0, c.1, c.2))
    }
    /// Keep the tiles in step with a heap that changed.
    fn tile_heap(&self, old: Option<crate::rubble::Heap>, new: Option<crate::rubble::Heap>) {
        let over = |h: &crate::rubble::Heap| {
            let (a, b) = h.cells();
            let (x0, x1, z0, z1) = (a[0].div_euclid(HEAP_TILE), (b[0] - 1).div_euclid(HEAP_TILE), a[2].div_euclid(HEAP_TILE), (b[2] - 1).div_euclid(HEAP_TILE));
            (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| (x, z)))
        };
        let mut t = self.heap_tiles.write().unwrap();
        if let Some(h) = old.filter(|h| h.r > 0.0) {
            for k in over(&h) {
                if let Some(v) = t.get_mut(&k) {
                    v.retain(|o| o.id != h.id);
                }
            }
        }
        if let Some(h) = new.filter(|h| h.r > 0.0) {
            for k in over(&h) {
                let (w, b) = heap_bit(k);
                self.heap_bits[w].fetch_or(b, std::sync::atomic::Ordering::Relaxed);
                t.entry(k).or_default().push(h);
            }
        }
    }
    pub(crate) fn take_heap(&self, id: u32) {
        let mut v = self.heaps.write().unwrap();
        self.tile_heap(v.iter().find(|h| h.id == id).copied(), None);
        v.retain(|h| h.id != id);
        self.heap_n.store(v.len(), std::sync::atomic::Ordering::Relaxed);
    }
    /// `vol` m³ landed at `p`: the heap there takes it (`any`: the nearest one does).
    pub(crate) fn feed_heap(&self, p: crate::math::V3, vol: f32, mat: u8, any: bool, hops: u8, now: f32) -> bool {
        let mut v = self.heaps.write().unwrap();
        let d = |h: &crate::rubble::Heap| (h.x - p.x).hypot(h.z - p.z);
        let near = |h: &crate::rubble::Heap| d(h) < h.r.max(crate::rubble::Heap::new_r(h.more)) * 0.8 + 1.6 && p.y > h.y - 1.0 && p.y < h.y + h.h + 1.0;
        let Some(h) = v.iter_mut().filter(|h| any || near(h)).min_by(|a, b| (d(a) + (a.y - p.y).abs()).total_cmp(&(d(b) + (b.y - p.y).abs()))) else { return false };
        if vol > h.vol + h.more {
            h.mat = mat;
        }
        h.more += vol;
        h.hops = h.hops.max(hops);
        h.fed = now;
        true
    }
    /// The heap at `p`, if it is `wide` m in radius or more.
    pub(crate) fn full_heap(&self, p: crate::math::V3, wide: f32) -> Option<crate::rubble::Heap> {
        self.heaps.read().unwrap().iter().filter(|h| crate::rubble::Heap::new_r(h.vol + h.more) * 1.8 >= wide && (h.x - p.x).hypot(h.z - p.z) < crate::rubble::Heap::new_r(h.vol + h.more) * 1.8).map(|h| h.grown()).find(|h| h.r >= wide && (h.x - p.x).hypot(h.z - p.z) < h.r && p.y > h.y - 1.0 && p.y < h.y + h.h + 1.0)
    }
    /// Up to `n` heaps something landed on, but not since `still`, or last shaped before `old`.
    pub(crate) fn growing(&self, still: f32, old: f32, n: usize) -> Vec<crate::rubble::Heap> {
        if self.heap_count() == 0 {
            return Vec::new();
        }
        // (the one shaped longest ago first: in list order the last ones waited for as long as the first kept growing)
        let mut v: Vec<_> = self.heaps.read().unwrap().iter().filter(|h| h.more > h.vol * 0.02 && (h.fed < still || h.at < old)).copied().collect();
        v.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.id.cmp(&b.id)));
        v.truncate(n);
        v
    }
    /// The heaps reaching into the cell box `lo..hi`.
    pub fn heaps_in(&self, lo: [i32; 3], hi: [i32; 3]) -> Vec<crate::rubble::Heap> {
        if self.heap_count() == 0 {
            return Vec::new();
        }
        self.heaps.read().unwrap().iter().filter(|h| {
            let (a, b) = h.cells();
            h.r > 0.0 && (0..3).all(|k| a[k] < hi[k] && b[k] > lo[k])
        }).copied().collect()
    }
    /// Rubble in the empty cells of a generated box at `o`, `n` cells a side.
    pub fn heap_fill(&self, o: [i32; 3], n: [i32; 3], out: &mut [u8]) {
        for h in self.heaps_in(o, [0, 1, 2].map(|k| o[k] + n[k])) {
            h.stamp(o, n, out, |_, _, _| true);
        }
    }
    /// Is brick `b` taken out?
    #[inline]
    pub fn is_void(&self, b: [i32; 3]) -> bool {
        self.void_n.load(std::sync::atomic::Ordering::Relaxed) != 0 && void_in(&self.voids.read().unwrap(), b)
    }
    /// Is block `b` (level, coordinates) taken out, itself or inside a bigger voided block?
    pub fn is_void_blk(&self, b: (u8, [i32; 3])) -> bool {
        if self.void_n.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return false;
        }
        let v = self.voids.read().unwrap();
        let n0 = crate::coarse::side(b.0);
        (b.0..=crate::coarse::MAX_L).any(|l| {
            let k = crate::coarse::side(l) / n0;
            v.contains(&(l, [b.1[0].div_euclid(k), b.1[1].div_euclid(k), b.1[2].div_euclid(k)]))
        })
    }
    /// The blocks taken out so far.
    pub fn voids(&self) -> Vec<(u8, [i32; 3])> {
        self.voids.read().unwrap().iter().copied().collect()
    }
    /// Bricks taken out so far.
    pub fn void_count(&self) -> usize {
        self.voids.read().unwrap().len()
    }
    /// Clear the voided bricks of a generated box at global cell `o`, `n` cells a side, index `x + n0 (z + n2 y)`.
    pub fn void_filter(&self, o: [i32; 3], n: [i32; 3], out: &mut [u8]) {
        if self.void_n.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return;
        }
        let v = self.voids.read().unwrap();
        let b = crate::world::CS;
        let lo = [0, 1, 2].map(|a| o[a].div_euclid(b));
        let hi = [0, 1, 2].map(|a| (o[a] + n[a] - 1).div_euclid(b));
        for by in lo[1]..=hi[1] {
            for bz in lo[2]..=hi[2] {
                for bx in lo[0]..=hi[0] {
                    if !void_in(&v, [bx, by, bz]) {
                        continue;
                    }
                    let a0 = [(bx * b - o[0]).max(0), (by * b - o[1]).max(0), (bz * b - o[2]).max(0)];
                    let a1 = [((bx + 1) * b - o[0]).min(n[0]), ((by + 1) * b - o[1]).min(n[1]), ((bz + 1) * b - o[2]).min(n[2])];
                    for y in a0[1]..a1[1] {
                        for z in a0[2]..a1[2] {
                            let r = (n[0] * (z + n[2] * y)) as usize;
                            out[r + a0[0] as usize..r + a1[0] as usize].fill(0);
                        }
                    }
                }
            }
        }
    }

    /// The scars so far.
    pub fn scars(&self) -> Vec<Scar> {
        if self.scar_n.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return Vec::new();
        }
        self.scars.read().unwrap().clone()
    }

    /// Heights between which nothing stands at (x, z) (scars levelled it), given the ground height `h` there: from the
    /// ground (or a stump) to the sky, or to the top of the blast's sphere. All start at the ground, so they join up.
    #[inline]
    pub fn scar_cut(&self, x: f32, z: f32, h: f32) -> Option<Cut> {
        if self.scar_n.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return None;
        }
        let mut cut: Option<Cut> = None;
        for sc in self.scars.read().unwrap().iter() {
            let d = sc.dist(x, z);
            if d < sc.level_r {
                let c = if d < sc.r { h } else { h + sc.stump };
                let to = match sc.ball {
                    Some((y, r)) if d < r => y + (r * r - d * d).sqrt(),
                    Some(_) => continue,
                    None => f32::MAX,
                };
                cut = Some(cut.map_or(Cut { from: c, to }, |v| Cut { from: v.from.min(c), to: v.to.max(to) }));
            }
        }
        cut
    }

    /// Does any scar reach the columns of the box of `n` cells a side at `o`?
    pub fn scarred(&self, o: [i32; 3], n: i32) -> bool {
        if self.scar_n.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return false;
        }
        let (x0, x1) = (o[0] as f32 * VS, (o[0] + n) as f32 * VS);
        let (z0, z1) = (o[2] as f32 * VS, (o[2] + n) as f32 * VS);
        self.scars.read().unwrap().iter().any(|sc| sc.x + sc.level_r > x0 && sc.x - sc.level_r < x1 && sc.z + sc.level_r > z0 && sc.z - sc.level_r < z1)
    }

    /// Clear what scars levelled in a generated box at global cell `o`, `n` cells a side, index `x + n0 (z + n2 y)`.
    pub fn scar_filter(&self, o: [i32; 3], n: [i32; 3], out: &mut [u8]) {
        if self.scar_n.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return;
        }
        let scars = self.scars();
        let (x0, x1) = (o[0] as f32 * VS, (o[0] + n[0]) as f32 * VS);
        let (z0, z1) = (o[2] as f32 * VS, (o[2] + n[2]) as f32 * VS);
        if !scars.iter().any(|sc| {
            let r = sc.reach();
            sc.x + r > x0 && sc.x - r < x1 && sc.z + r > z0 && sc.z - r < z1
        }) {
            return;
        }
        for z in 0..n[2] {
            for x in 0..n[0] {
                let (wx, wz) = ((o[0] + x) as f32 * VS + VS * 0.5, (o[2] + z) as f32 * VS + VS * 0.5);
                // the ground's height only where a scar reaches (a scar's cut is the ground plus an offset)
                let Some(cut) = self.scar_cut(wx, wz, 0.0).map(|c| Cut { from: c.from + self.height(wx, wz), ..c }) else { continue };
                let y0 = ((cut.from / VS).ceil() as i32 - o[1]).max(0);
                let y1 = ((cut.to / VS).floor() as i32).saturating_sub(o[1]).min(n[1]);
                for y in y0..y1 {
                    out[(x + n[0] * (z + n[2] * y)) as usize] = 0;
                }
            }
        }
    }

    /// Ground height (m) at (x, z).
    pub fn height(&self, x: f32, z: f32) -> f32 {
        self.column(x, z).h
    }

    /// Material at depth `depth` (m) below the surface of column `c` at (x, z); air above it.
    pub fn mat_below(&self, c: &Column, x: f32, z: f32, depth: f32) -> u8 {
        if depth < 0.0 {
            return 0;
        }
        if c.top != 0 && depth < c.top_d {
            return c.top;
        }
        let own = depth;
        let depth = depth + c.strip;
        if depth < 0.0 {
            // spoil heaped on the old surface
            return if own < STRATA[0].depth { STRATA[0].mat } else { STRATA[1].mat };
        }
        for (k, s) in STRATA.iter().enumerate() {
            let wob = if s.wobble > 0.0 { s.wobble * (vnoise(self.d.seed + 31 + k as u32, x / 37.0, z / 37.0) * 2.0 - 1.0) } else { 0.0 };
            if depth < s.depth + wob {
                return s.mat;
            }
        }
        STRATA[STRATA.len() - 1].mat
    }

    /// Material of the 5 cm cell (cx, cy, cz) in global cell coordinates.
    pub fn cell(&self, cx: i32, cy: i32, cz: i32) -> u8 {
        let m = self.bare_cell(cx, cy, cz);
        if m != 0 { m } else { self.heap_mat(cx, cy, cz) }
    }
    /// Rubble at the cell (0 = none).
    pub(crate) fn heap_mat(&self, cx: i32, cy: i32, cz: i32) -> u8 {
        if self.heap_count() == 0 {
            return 0;
        }
        let k = (cx.div_euclid(HEAP_TILE), cz.div_euclid(HEAP_TILE));
        let (w, b) = heap_bit(k);
        if self.heap_bits[w].load(std::sync::atomic::Ordering::Relaxed) & b == 0 {
            return 0;
        }
        self.heap_tiles.read().unwrap().get(&k).and_then(|v| v.iter().find(|h| h.has(cx, cy, cz))).map_or(0, |h| h.mat)
    }
    /// `cell` without the rubble lying about.
    fn bare_cell(&self, cx: i32, cy: i32, cz: i32) -> u8 {
        let cs = crate::world::CS;
        if self.is_void([cx.div_euclid(cs), cy.div_euclid(cs), cz.div_euclid(cs)]) {
            return 0;
        }
        let (x, z) = ((cx as f32 + 0.5) * VS, (cz as f32 + 0.5) * VS);
        if let Some(m) = self.structures.cell(cx, cy, cz) {
            let levelled = self.scar_cut(x, z, self.height(x, z)).is_some_and(|cut| cut.has((cy as f32 + 0.5) * VS));
            if !levelled {
                return m;
            }
        }
        let c = self.column(x, z);
        self.mat_below(&c, x, z, c.h - (cy as f32 + 0.5) * VS)
    }

    /// The material of global cell (x, y, z) from the ground alone, without structures.
    pub fn ground_cell(&self, cx: i32, cy: i32, cz: i32) -> u8 {
        let (x, z) = ((cx as f32 + 0.5) * VS, (cz as f32 + 0.5) * VS);
        let c = self.column(x, z);
        self.mat_below(&c, x, z, c.h - (cy as f32 + 0.5) * VS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crater in the lake is dry at first, then fills to the lake's level and stays there, whatever the step
    /// (play-test 2026-12-22: the old lake stood in the crater as towers of endless water).
    #[test]
    fn craters_fill_from_the_lake_and_stay_stable() {
        for dt in [0.1f32, 5.0, 100.0] {
            let t = Terrain::new(TerrainDesc::outskirts());
            let wy = t.d.water_y;
            // the lake south of downtown the play-test hit
            let l = (602.0, 1500.0);
            t.add_scar(Scar { x: l.0, z: l.1, y: t.height(l.0, l.1), r: 180.0, depth: 70.0, level_r: 230.0, stump: 0.0, ball: None });
            assert!(!t.lake(l.0, l.1) && t.open_level(l.0, l.1).is_none(), "the blast throws the water out");
            let mut last = f32::MIN;
            for _ in 0..(1500.0 / dt) as usize {
                t.step_pools(dt);
                let p = t.pools()[0].clone();
                assert!(p.level >= last && p.level <= wy + 1e-3, "level {} after {last}", p.level);
                last = p.level;
            }
            assert!(wy - last < 2.0, "filled to {last}");
        }
    }

    /// The lake ends where the ground falls away into a crater, all the way round: no water stands between that line and
    /// the hole, and it pours in where the line is under the water (play-test 2026-12-22: a ring of lake stood in the
    /// air round every crater).
    #[test]
    fn the_lake_ends_at_a_craters_lip() {
        let t = Terrain::new(TerrainDesc::outskirts());
        let (x, z, r) = (412.0f32, 649.0f32, 150.0f32);
        t.add_scar(Scar { x, z, y: t.height(x, z), r, depth: 60.0, level_r: 180.0, stump: 0.0, ball: None });
        let p = t.pools()[0].clone();
        assert_eq!(p.lip.len(), LIPS);
        let mut over = 0;
        for k in 0..LIPS {
            let (s, c) = (k as f32 / LIPS as f32 * std::f32::consts::TAU).sin_cos();
            let (d, h) = p.lip[k];
            assert!(d > r * 0.5 && d <= r * LIP_MAX, "lip at {d}");
            // just inside: the crater's own (dry) water; the ground there is no pit in the lake
            let q = (x + c * d * 0.98, z + s * d * 0.98);
            assert!(t.in_pool(q.0, q.1) && t.open_level(q.0, q.1).is_none());
            over += (h < t.d.water_y - 0.1 && t.natural_lake(x + c * d * 1.06, z + s * d * 1.06)) as usize;
        }
        assert!(over > 5 && p.feed > 0.0, "the lake pours in over {over} of {LIPS} directions");
        // many small ones: the smallest give their water back to the lake
        for k in 0..40 {
            let (x, z) = (800.0 + k as f32 * 12.0, 1260.0);
            t.add_scar(Scar { x, z, y: t.height(x, z), r: 5.0 + k as f32 * 0.01, depth: 3.0, level_r: 6.0, stump: 0.0, ball: None });
        }
        assert!(t.pools().len() <= MAX_POOLS && t.pools().iter().any(|p| p.r == r));
    }

    /// A big enough crater takes the mountainside over it down: past its rim nothing stands steeper than the slope
    /// that holds (a titan missile left sheer cliffs).
    #[test]
    fn mountains_slump_into_big_craters() {
        let t = Terrain::new(TerrainDesc::outskirts());
        let (x, z, r) = (490.0, -98.0, 150.0);
        let before = t.height(x, z);
        let sc = Scar { x, z, y: before - 60.0, r, depth: 70.0, level_r: 180.0, stump: 0.6, ball: None };
        t.add_scar(sc);
        assert!(t.height(x, z) < before - 100.0);
        for k in 0..64 {
            let (s, c) = (k as f32 * 0.0982).sin_cos();
            for d in [1.05f32, 1.3, 1.7, 2.1] {
                let h = t.height(x + c * r * d, z + s * r * d);
                assert!(h <= sc.y + r * (d - 1.0) * SLUMP + 14.0 + sc.depth * 0.12, "{h} at {d} r");
            }
        }
    }
}
