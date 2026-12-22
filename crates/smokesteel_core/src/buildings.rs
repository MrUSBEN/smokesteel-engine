//! Procedural buildings as editable bases (ENGINE-SPEC `[buildings]`, `[procgen]`). A building is a `Plan` (type row,
//! seed, footprint, floors, facing) turned by one pipeline into a `Structure` of prims: footprint → floors → frame
//! (columns, slabs, a stair core) → rooms → doors, windows and stairs → facade → roof → props. Every number comes from
//! the `BUILDINGS` table (a project table file), so a new kind of building is a new row.
//!
//! Buildings are part of the generator, like the map's villages: nothing is stored until it is touched, and the far
//! LOD draws them. Placing, changing or removing one in edit mode (`Op::Building`) swaps it in the generator and
//! rebases what is already in memory cell by cell: a cell still equal to the old building's becomes the new
//! building's, a cell changed by hand (or by damage) stays. So hand edits survive a new seed or a floor count.
//!
//! Support: the structural rule lets nothing hang more than its material's span from what holds it up, so slabs rest
//! on a column grid (reinforced concrete) or on room partitions no further apart than `room_max` (wood floors).
use crate::live::{Knob, LiveTable};
use crate::material::id;
use crate::structures::{buildable, ground_range, Prim, Shape, Structure};
use crate::terrain::Terrain;
use crate::world::{hash, VS};

/// One kind of building. Sizes in metres unless named in cells; materials are material ids (see the materials
/// table's row order); 0/1 values are switches.
#[derive(Clone, Copy, Debug)]
pub struct BuildingType {
    pub name: &'static str,
    pub floors_min: f32,
    pub floors_max: f32,
    /// Floor to floor height (m).
    pub storey: f32,
    pub width_min: f32,
    pub width_max: f32,
    pub depth_min: f32,
    pub depth_max: f32,
    /// Outer wall and slab thickness (cells).
    pub wall: f32,
    pub slab: f32,
    /// Outer wall material: one of these three by seed (0 = skip that choice).
    pub wall_a: f32,
    pub wall_b: f32,
    pub wall_c: f32,
    pub wall_d: f32,
    pub slab_mat: f32,
    /// Column grid (m; 0 = no columns, partitions carry the floors) and column size (cells).
    pub grid: f32,
    pub column: f32,
    pub frame_mat: f32,
    /// Stair core size (m; 0 = a stair flight in a corner room instead).
    pub core: f32,
    pub partition_mat: f32,
    /// Rooms are split until no side is longer than this (m).
    pub room_max: f32,
    pub window_w: f32,
    pub window_h: f32,
    pub sill: f32,
    /// Window centre spacing (m).
    pub window_gap: f32,
    pub glass_mat: f32,
    /// A second glass some of them have (0 = none).
    pub glass_b: f32,
    /// Facade kinds (`face`), one by seed (0 = skip that choice).
    pub face_a: f32,
    pub face_b: f32,
    pub face_c: f32,
    pub face_d: f32,
    /// Sills, copings, cornices.
    pub trim_mat: f32,
    /// Ground floor and foundation of its own material (0 = none).
    pub base_mat: f32,
    /// Chance of a plan of several wings (a cross; an L for a house), and most tiers a tall one steps back in.
    pub wings: f32,
    pub tiers: f32,
    /// Room kept before the front (m): porch, awning, portico.
    pub front: f32,
    /// Roof: 0 flat with a parapet, 1 gable.
    pub roof: f32,
    pub roof_mat: f32,
    pub parapet: f32,
    /// Ground floor front is a shop window.
    pub shopfront: f32,
    /// Vault on the ground floor at the back (m; 0 = none).
    pub vault: f32,
    /// Counters, shelves, tables: 0 none, 1 shop, 2 bank, 3 home.
    pub props: f32,
}

const fn row(name: &'static str) -> BuildingType {
    BuildingType {
        name,
        floors_min: 1.0,
        floors_max: 2.0,
        storey: 3.0,
        width_min: 7.0,
        width_max: 11.0,
        depth_min: 5.5,
        depth_max: 8.0,
        wall: 5.0,
        slab: 4.0,
        wall_a: id::BRICK as f32,
        wall_b: 0.0,
        wall_c: 0.0,
        wall_d: 0.0,
        slab_mat: id::WOOD as f32,
        grid: 0.0,
        column: 8.0,
        frame_mat: id::REINFORCED as f32,
        core: 0.0,
        partition_mat: id::DRYWALL as f32,
        room_max: 4.4,
        window_w: 1.2,
        window_h: 1.2,
        sill: 0.9,
        window_gap: 2.6,
        glass_mat: id::GLASS as f32,
        glass_b: 0.0,
        face_a: face::PUNCHED as f32,
        face_b: 0.0,
        face_c: 0.0,
        face_d: 0.0,
        trim_mat: id::STONE as f32,
        base_mat: 0.0,
        wings: 0.0,
        tiers: 1.0,
        front: 0.0,
        roof: 0.0,
        roof_mat: id::CONCRETE as f32,
        parapet: 1.0,
        shopfront: 0.0,
        vault: 0.0,
        props: 0.0,
    }
}

pub const NB: usize = 7;
pub const HOUSE: usize = 0;
pub const TOWER: usize = 1;
pub const SHOP: usize = 2;
pub const BANK: usize = 3;
/// Downtown rows (district lots, `Terrain` `districts`): a glass skyscraper, an office slab, a wide apartment block.
pub const SKYSCRAPER: usize = 4;
pub const OFFICE: usize = 5;
pub const BLOCK: usize = 6;

pub static BUILDINGS: LiveTable<BuildingType, NB> = LiveTable::new([
    BuildingType {
        width_min: 8.0,
        width_max: 12.5,
        depth_min: 7.0,
        depth_max: 10.0,
        wall_b: id::SANDSTONE as f32,
        wall_c: id::PLASTER as f32,
        wall_d: id::WOOD as f32,
        roof: 1.0,
        roof_mat: id::TILE as f32,
        base_mat: id::STONE as f32,
        trim_mat: id::PLASTER as f32,
        wings: 0.5,
        front: 1.2,
        props: 3.0,
        ..row("house")
    },
    BuildingType {
        floors_min: 20.0,
        floors_max: 30.0,
        width_min: 19.2,
        width_max: 24.0,
        depth_min: 16.8,
        depth_max: 21.0,
        slab: 6.0,
        wall_a: id::CONCRETE as f32,
        wall_b: id::BRICK as f32,
        wall_c: id::CERAMIC as f32,
        wall_d: id::DARK_BRICK as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 3.0,
        column: 12.0,
        core: 4.8,
        room_max: 6.0,
        window_w: 1.5,
        window_h: 1.6,
        window_gap: 2.4,
        face_b: face::BALCONY as f32,
        face_c: face::BALCONY as f32,
        base_mat: id::STONE as f32,
        wings: 0.3,
        ..row("apartment tower")
    },
    BuildingType {
        floors_max: 3.0,
        storey: 3.6,
        width_min: 8.0,
        width_max: 13.0,
        depth_min: 10.0,
        depth_max: 13.0,
        wall_b: id::PLASTER as f32,
        wall_c: id::DARK_BRICK as f32,
        wall_d: id::SANDSTONE as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 3.0,
        column: 10.0,
        room_max: 6.0,
        window_h: 1.7,
        sill: 0.8,
        window_gap: 2.2,
        base_mat: id::STONE as f32,
        shopfront: 1.0,
        front: 1.2,
        props: 1.0,
        ..row("shop")
    },
    BuildingType {
        floors_min: 2.0,
        floors_max: 3.0,
        storey: 4.0,
        width_min: 15.0,
        width_max: 20.0,
        depth_min: 14.0,
        depth_max: 18.0,
        wall: 8.0,
        slab: 6.0,
        wall_a: id::STONE as f32,
        wall_b: id::MARBLE as f32,
        wall_c: id::SANDSTONE as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 3.0,
        column: 12.0,
        room_max: 6.0,
        window_w: 1.4,
        window_h: 2.2,
        window_gap: 3.0,
        trim_mat: id::MARBLE as f32,
        base_mat: id::STONE as f32,
        front: 2.4,
        vault: 4.0,
        props: 2.0,
        ..row("bank")
    },
    BuildingType {
        floors_min: 60.0,
        floors_max: 160.0,
        storey: 3.6,
        width_min: 28.0,
        width_max: 42.0,
        depth_min: 28.0,
        depth_max: 42.0,
        slab: 6.0,
        wall_a: id::CERAMIC as f32,
        wall_b: id::SANDSTONE as f32,
        wall_c: id::CONCRETE as f32,
        wall_d: id::STONE as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 3.0,
        column: 14.0,
        // (a 9.6 m core's stair floors span too far: loose flights in the support check)
        core: 7.2,
        room_max: 9.6,
        window_w: 2.0,
        window_h: 2.2,
        sill: 0.6,
        window_gap: 3.0,
        glass_b: id::TINTED_GLASS as f32,
        face_a: face::CURTAIN as f32,
        face_b: face::PIERS as f32,
        face_c: face::CURTAIN as f32,
        face_d: face::RIBBON as f32,
        base_mat: id::STONE as f32,
        wings: 0.45,
        tiers: 4.0,
        ..row("skyscraper")
    },
    BuildingType {
        floors_min: 15.0,
        floors_max: 45.0,
        storey: 3.6,
        width_min: 30.0,
        width_max: 48.0,
        depth_min: 18.0,
        depth_max: 27.0,
        slab: 6.0,
        wall_a: id::CONCRETE as f32,
        wall_b: id::CERAMIC as f32,
        wall_c: id::SANDSTONE as f32,
        wall_d: id::DARK_BRICK as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 3.0,
        column: 12.0,
        core: 7.2,
        room_max: 9.6,
        window_w: 2.0,
        window_h: 1.9,
        window_gap: 3.0,
        glass_b: id::TINTED_GLASS as f32,
        face_a: face::RIBBON as f32,
        face_b: face::PIERS as f32,
        face_c: face::PUNCHED as f32,
        face_d: face::CURTAIN as f32,
        base_mat: id::STONE as f32,
        wings: 0.3,
        tiers: 2.0,
        ..row("office")
    },
    BuildingType {
        floors_min: 8.0,
        floors_max: 18.0,
        width_min: 50.0,
        width_max: 96.0,
        depth_min: 16.8,
        depth_max: 21.0,
        slab: 6.0,
        wall_a: id::PLASTER as f32,
        wall_b: id::BRICK as f32,
        wall_c: id::DARK_BRICK as f32,
        wall_d: id::CERAMIC as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 3.0,
        column: 12.0,
        core: 4.8,
        room_max: 6.0,
        window_w: 1.5,
        window_h: 1.6,
        window_gap: 2.4,
        face_a: face::BALCONY as f32,
        face_b: face::BALCONY as f32,
        face_c: face::PUNCHED as f32,
        base_mat: id::STONE as f32,
        ..row("apartment block")
    },
]);

macro_rules! knobs {
    ($($f:ident),*) => {
        [$(Knob { name: stringify!($f), get: |r: &BuildingType| r.$f, set: |r: &mut BuildingType, v| r.$f = v }),*]
    };
}

pub static KNOBS: [Knob<BuildingType>; 41] = knobs!(
    floors_min, floors_max, storey, width_min, width_max, depth_min, depth_max, wall, slab, wall_a, wall_b, wall_c, slab_mat, grid, column,
    frame_mat, core, partition_mat, room_max, window_w, window_h, sill, window_gap, glass_mat, roof, roof_mat, parapet, shopfront, vault, props,
    wall_d, glass_b, face_a, face_b, face_c, face_d, trim_mat, base_mat, wings, tiers, front
);

/// Settings of one placed building: the editable base. Zero sizes or floors mean "pick from the row by seed".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub kind: u8,
    pub seed: u32,
    /// Footprint centre (global cells).
    pub x: i32,
    pub z: i32,
    /// Footprint (cells, before turning) and floors.
    pub w: i32,
    pub d: i32,
    pub floors: i32,
    /// Quarter turns: 0 front faces −z, 1 +x, 2 +z, 3 −x.
    pub rot: u8,
}

impl Plan {
    pub fn new(kind: usize, seed: u32, x: i32, z: i32) -> Plan {
        Plan { kind: kind as u8, seed, x, z, w: 0, d: 0, floors: 0, rot: 0 }
    }
    /// Sizes and floors with the zeros filled in from the row.
    pub fn resolved(&self) -> Plan {
        let t = &BUILDINGS[self.kind as usize % NB];
        let r = |k: i32| hash(self.seed as i32, k, 7919);
        let pick = |lo: f32, hi: f32, k: i32| lo + (hi - lo) * r(k);
        let mut p = *self;
        // sizes snap to the column grid where there is one (so the frame lines up with the walls)
        let snap = |m: f32| {
            let c = (m / VS).round() as i32;
            if t.grid > 0.0 {
                let g = (t.grid / VS).round() as i32;
                ((c + g / 2) / g).max(2) * g
            } else {
                c
            }
        };
        if p.w <= 0 {
            p.w = snap(pick(t.width_min, t.width_max, 1));
        }
        if p.d <= 0 {
            p.d = snap(pick(t.depth_min, t.depth_max, 2));
        }
        if p.floors <= 0 {
            p.floors = pick(t.floors_min, t.floors_max + 0.999, 3).floor().max(1.0) as i32;
        }
        p
    }
}

#[inline]
fn c(m: f32) -> i32 {
    (m / VS).round() as i32
}

/// Prims in the building's own frame (x along the front, z from front to back, y global) and their placement.
struct B {
    p: Vec<Prim>,
    w: i32,
    d: i32,
    ox: i32,
    oz: i32,
    rot: u8,
}

impl B {
    fn to_world(&self, lo: [i32; 3], hi: [i32; 3]) -> ([i32; 3], [i32; 3]) {
        let (w, d) = (self.w, self.d);
        let ((x0, x1), (z0, z1)) = match self.rot % 4 {
            0 => ((lo[0], hi[0]), (lo[2], hi[2])),
            1 => ((d - hi[2], d - lo[2]), (lo[0], hi[0])),
            2 => ((w - hi[0], w - lo[0]), (d - hi[2], d - lo[2])),
            _ => ((lo[2], hi[2]), (w - hi[0], w - lo[0])),
        };
        ([self.ox + x0, lo[1], self.oz + z0], [self.ox + x1, hi[1], self.oz + z1])
    }
    fn add(&mut self, lo: [i32; 3], hi: [i32; 3], shape: Shape, mat: u8) {
        if lo[0] >= hi[0] || lo[1] >= hi[1] || lo[2] >= hi[2] {
            return;
        }
        let (a, b) = self.to_world(lo, hi);
        let shape = match (shape, self.rot % 2) {
            (Shape::GableX, 1) => Shape::GableZ,
            (Shape::GableZ, 1) => Shape::GableX,
            (s, _) => s.turn(self.rot),
        };
        self.p.push(Prim::new(a, b, shape, mat));
    }
    fn bx(&mut self, lo: [i32; 3], hi: [i32; 3], mat: u8) {
        self.add(lo, hi, Shape::Box, mat);
    }
}

/// A room rectangle in the building frame (cells, `hi` exclusive).
#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: i32,
    z0: i32,
    x1: i32,
    z1: i32,
}

/// Split `r` until no side is longer than `max` cells; each cut is a partition line (axis, position, from, to).
fn split(r: Rect, max: i32, seed: i32, depth: i32, cuts: &mut Vec<(u8, i32, i32, i32)>, rooms: &mut Vec<Rect>) {
    let (w, d) = (r.x1 - r.x0, r.z1 - r.z0);
    if (w <= max && d <= max) || depth > 8 {
        rooms.push(r);
        return;
    }
    let f = 0.4 + 0.2 * hash(seed, depth * 31 + r.x0, r.z0 + 17);
    if w >= d {
        let x = r.x0 + (w as f32 * f) as i32;
        cuts.push((0, x, r.z0, r.z1));
        split(Rect { x1: x, ..r }, max, seed, depth + 1, cuts, rooms);
        split(Rect { x0: x, ..r }, max, seed, depth + 1, cuts, rooms);
    } else {
        let z = r.z0 + (d as f32 * f) as i32;
        cuts.push((1, z, r.x0, r.x1));
        split(Rect { z1: z, ..r }, max, seed, depth + 1, cuts, rooms);
        split(Rect { z0: z, ..r }, max, seed, depth + 1, cuts, rooms);
    }
}

/// Footprint corner (global cells), its turned size, and the lowest ground and ground-floor height (cells).
fn site(t: &Terrain, p: &Plan) -> (i32, i32, i32, i32, f32, i32) {
    let (w, d) = (p.w.max(40), p.d.max(40));
    let (ww, wd) = if p.rot % 2 == 1 { (d, w) } else { (w, d) };
    let (ox, oz) = (p.x - ww / 2, p.z - wd / 2);
    let (glo, ghi) = ground_range(t, ox as f32 * VS, oz as f32 * VS, (ox + ww) as f32 * VS, (oz + wd) as f32 * VS);
    (ox, oz, ww, wd, glo, c(ghi + 0.15))
}

/// The ground floor's height (global cells) of a plan on terrain `t`.
pub fn floor_y(t: &Terrain, plan: &Plan) -> i32 {
    site(t, &plan.resolved()).5
}

/// A building's shapes in the making: wings (boxes whose union is the plan), drawn layer by layer over all of them, so
/// inner corners come out right by themselves.
struct Skin {
    wall: u8,
    trim: u8,
    metal: u8,
    glass: u8,
    /// Whole depth from the outermost line to the inner wall face (cells).
    deep: i32,
    storey: i32,
    sill: i32,
    head: i32,
    win_w: i32,
    pitch: i32,
}

/// Facade kinds (`BuildingType::face_*`).
pub mod face {
    /// Windows cut into a wall, a sill course under each row.
    pub const PUNCHED: u8 = 1;
    /// Bands of glass between bands of wall.
    pub const RIBBON: u8 = 2;
    /// All glass, thin mullions and floor lines.
    pub const CURTAIN: u8 = 3;
    /// Strong piers running the whole height, glass and dark panels between them.
    pub const PIERS: u8 = 4;
    /// Punched, with balconies.
    pub const BALCONY: u8 = 5;
}

impl Rect {
    fn ins(self, k: i32) -> Rect {
        Rect { x0: self.x0 + k, z0: self.z0 + k, x1: self.x1 - k, z1: self.z1 - k }
    }
    fn w(&self) -> i32 {
        self.x1 - self.x0
    }
    fn d(&self) -> i32 {
        self.z1 - self.z0
    }
}

impl B {
    /// One layer: rectangle `r` from `y0` to `y1`.
    fn lay(&mut self, r: Rect, y0: i32, y1: i32, mat: u8) {
        self.bx([r.x0, y0, r.z0], [r.x1, y1, r.z1], mat);
    }
    /// Upright strips `w` wide every `pitch` through the whole of `r` (both ways), pulled in `e` from the faces: only
    /// what is left of them in the walls stays once the inside is cleared.
    fn strips(&mut self, r: Rect, y0: i32, y1: i32, pitch: i32, w: i32, e: i32, margin: i32, mat: u8) {
        for (len, along_x) in [(r.w(), true), (r.d(), false)] {
            let n = (len - 2 * margin) / pitch;
            for k in 0..n {
                let m = (len - n * pitch) / 2 + k * pitch + (pitch - w) / 2;
                if along_x {
                    self.bx([r.x0 + m, y0, r.z0 + e], [r.x0 + m + w, y1, r.z1 - e], mat);
                } else {
                    self.bx([r.x0 + e, y0, r.z0 + m], [r.x1 - e, y1, r.z0 + m + w], mat);
                }
            }
        }
    }
    /// Lines between the strips of the same pitch (piers, mullions): one more than the strips.
    fn lines(&mut self, r: Rect, y0: i32, y1: i32, pitch: i32, w: i32, e: i32, margin: i32, mat: u8) {
        for (len, along_x) in [(r.w(), true), (r.d(), false)] {
            let n = (len - 2 * margin) / pitch;
            for k in 0..=n {
                let m = (len - n * pitch) / 2 + k * pitch - w / 2;
                if along_x {
                    self.bx([r.x0 + m, y0, r.z0 + e], [r.x0 + m + w, y1, r.z1 - e], mat);
                } else {
                    self.bx([r.x0 + e, y0, r.z0 + m], [r.x1 - e, y1, r.z0 + m + w], mat);
                }
            }
        }
    }

    /// The outside of `floors` floors over `wings` from `y0`, then the inside cleared.
    fn facade(&mut self, wings: &[Rect], y0: i32, floors: i32, kind: u8, s: &Skin) {
        let y1 = y0 + floors * s.storey;
        let margin = s.deep + 6;
        let each = |b: &mut B, f: &dyn Fn(&mut B, Rect)| wings.iter().for_each(|&r| f(b, r));
        match kind {
            face::RIBBON => {
                each(self, &|b, r| b.lay(r.ins(5), y0, y1, s.glass));
                each(self, &|b, r| b.lines(r, y0, y1, s.pitch / 2, 2, 4, margin, s.metal));
                for f in 0..=floors {
                    let (a, z) = ((y0 + (f - 1) * s.storey + s.head).max(y0), (y0 + f * s.storey + s.sill).min(y1));
                    each(self, &|b, r| b.lay(r.ins(2), a, z, s.wall));
                    each(self, &|b, r| b.lay(r.ins(1), z - 2, z, s.trim));
                }
                each(self, &|b, r| {
                    let (c, r) = (26.min(r.w() / 5), r.ins(2));
                    for (x, z) in [(r.x0, r.z0), (r.x1 - c, r.z0), (r.x0, r.z1 - c), (r.x1 - c, r.z1 - c)] {
                        b.bx([x, y0, z], [x + c, y1, z + c], s.wall);
                    }
                });
            }
            face::CURTAIN => {
                each(self, &|b, r| b.lay(r.ins(3), y0, y1, s.glass));
                for f in 0..=floors {
                    // the slab's edge behind a dark panel, a thin line over it
                    let y = y0 + f * s.storey;
                    each(self, &|b, r| b.lay(r.ins(2), (y - 14).max(y0), (y + 2).min(y1), s.metal));
                }
                each(self, &|b, r| b.lines(r, y0, y1, s.pitch / 2, 2, 0, 8, s.trim));
            }
            face::PIERS => {
                each(self, &|b, r| b.lay(r.ins(6), y0, y1, s.glass));
                each(self, &|b, r| b.lines(r, y0, y1, s.pitch / 3, 2, 5, margin, s.metal));
                for f in 0..=floors {
                    let y = y0 + f * s.storey;
                    each(self, &|b, r| b.lay(r.ins(4), (y - 14).max(y0), (y + 8).min(y1), s.metal));
                }
                each(self, &|b, r| b.lines(r, y0, y1, s.pitch, 14, 0, 10, s.wall));
                each(self, &|b, r| {
                    let (c, r) = (22, r.ins(1));
                    for (x, z) in [(r.x0, r.z0), (r.x1 - c, r.z0), (r.x0, r.z1 - c), (r.x1 - c, r.z1 - c)] {
                        b.bx([x, y0, z], [x + c, y1, z + c], s.wall);
                    }
                });
            }
            _ => {
                each(self, &|b, r| b.lay(r.ins(2), y0, y1, s.wall));
                each(self, &|b, r| b.strips(r, y0, y1, s.pitch, s.win_w, 0, margin, id::AIR));
                each(self, &|b, r| b.strips(r, y0, y1, s.pitch, s.win_w, 5, margin, s.glass));
                if s.win_w >= 28 {
                    each(self, &|b, r| {
                        // a bar down the middle of a wide window
                        for (len, ax) in [(r.w(), true), (r.d(), false)] {
                            let n = (len - 2 * margin) / s.pitch;
                            for k in 0..n {
                                let m = (len - n * s.pitch) / 2 + k * s.pitch + s.pitch / 2 - 1;
                                if ax {
                                    b.bx([r.x0 + m, y0, r.z0 + 4], [r.x0 + m + 2, y1, r.z1 - 4], s.trim);
                                } else {
                                    b.bx([r.x0 + 4, y0, r.z0 + m], [r.x1 - 4, y1, r.z0 + m + 2], s.trim);
                                }
                            }
                        }
                    });
                }
                for f in 0..=floors {
                    let (a, z) = ((y0 + (f - 1) * s.storey + s.head).max(y0), (y0 + f * s.storey + s.sill).min(y1));
                    each(self, &|b, r| b.lay(r.ins(2), a, z, s.wall));
                    if f < floors {
                        // sills: the course under the windows stands a little proud
                        each(self, &|b, r| b.lay(r.ins(1), z - 2, z, s.trim));
                    }
                }
            }
        }
        each(self, &|b, r| b.lay(r.ins(s.deep), y0, y1, id::AIR));
    }

    /// A flat roof over `wings` at `y` with a parapet and its coping.
    fn flat_roof(&mut self, wings: &[Rect], y: i32, slab: i32, parapet: i32, mat: u8, s: &Skin) {
        let each = |b: &mut B, f: &dyn Fn(&mut B, Rect)| wings.iter().for_each(|&r| f(b, r));
        each(self, &|b, r| b.lay(r.ins(2), y, y + slab, mat));
        if parapet > 0 {
            each(self, &|b, r| b.lay(r.ins(2), y + slab, y + slab + parapet, s.wall));
            each(self, &|b, r| b.lay(r.ins(1), y + slab + parapet - 2, y + slab + parapet, s.trim));
            each(self, &|b, r| b.lay(r.ins(7), y + slab, y + slab + parapet, id::AIR));
        }
    }
}

/// Build the structure for a plan on terrain `t`: massing (wings and tiers) → facade → structure (core, columns,
/// slabs) → rooms and stairs → roof, crown and what stands on it. Shapes run the whole height wherever they can: a
/// 160-floor tower is about a thousand of them.
pub fn generate(t: &Terrain, plan: &Plan) -> Structure {
    let p = plan.resolved();
    let ty = BUILDINGS[p.kind as usize % NB];
    let seed = p.seed as i32;
    let r = |k: i32| hash(seed, k, 4111);
    let (w, d) = (p.w.max(40), p.d.max(40));
    let (ox, oz, _, _, glo, fy) = site(t, &p);
    let mut b = B { p: Vec::new(), w, d, ox, oz, rot: p.rot };
    let slab = (ty.slab as i32).max(2);
    let storey = c(ty.storey).max(40);
    let floors = p.floors.clamp(1, 2000);
    let top = fy + floors * storey;
    let pick = |a: &[f32], k: i32| {
        let v: Vec<u8> = a.iter().map(|&m| m as u8).filter(|&m| m != 0).collect();
        if v.is_empty() { 0 } else { v[(r(k) * v.len() as f32) as usize % v.len()] }
    };
    let or = |a: u8, b: u8| if a == 0 { b } else { a };
    let wall_mat = or(pick(&[ty.wall_a, ty.wall_b, ty.wall_c, ty.wall_d], 1), id::BRICK);
    let kind = or(pick(&[ty.face_a, ty.face_b, ty.face_c, ty.face_d], 21), face::PUNCHED);
    let house = ty.roof > 0.5;
    let trim = if matches!(kind, face::CURTAIN) { if r(23) < 0.5 { id::STEEL_PLATE } else { id::ZINC } } else { or(ty.trim_mat as u8, id::STONE) };
    let glass = if ty.glass_b > 0.0 && r(22) < 0.55 { ty.glass_b as u8 } else { ty.glass_mat as u8 };
    let (slab_mat, frame_mat, part_mat, roof_mat) = (ty.slab_mat as u8, ty.frame_mat as u8, ty.partition_mat as u8, ty.roof_mat as u8);
    let deep = (ty.wall as i32).max(3) + 3;
    let sill = c(ty.sill);
    let s = Skin {
        wall: wall_mat,
        trim,
        metal: if r(24) < 0.6 { id::ZINC } else { id::STEEL_PLATE },
        glass,
        deep,
        storey,
        sill,
        head: (sill + c(ty.window_h)).min(storey - slab - 1),
        win_w: c(ty.window_w),
        pitch: c(ty.window_gap).max(c(ty.window_w) + 8),
    };
    let grid = if ty.grid > 0.0 { c(ty.grid).max(16) } else { 0 };
    let col = (ty.column as i32).max(4);

    // ---- massing: the plan's wings (a box, a cross, an L), then tiers that step back from it
    let front = c(ty.front); // room kept in front for a porch, an awning or a portico
    let all = Rect { x0: 0, z0: front, x1: w, z1: d };
    // the depth of a balcony is taken off the long sides
    let bal = if kind == face::BALCONY && w.min(d) > 200 { 22 } else { 0 };
    let all = Rect { z0: all.z0 + bal, z1: all.z1 - bal, ..all };
    let mut wings = vec![all];
    let snap = |v: i32| if grid > 0 { ((v + grid / 2) / grid).max(1) * grid } else { v };
    if r(31) < ty.wings && all.w() > 120 && all.d() > 100 {
        let (nx, nz) = (snap((all.w() as f32 * (0.14 + 0.1 * r(32))) as i32), snap((all.d() as f32 * (0.14 + 0.1 * r(33))) as i32));
        wings = if house {
            // an L: a long body and an arm to the front
            let body = Rect { z0: all.z0 + (all.d() * 2 / 5), ..all };
            let arm = (all.w() * 9 / 20).max(64);
            vec![body, {
                // (the arm runs in to the middle of the body, under its ridge)
                let z1 = (body.z0 + body.z1) / 2;
                if r(34) < 0.5 { Rect { x1: all.x0 + arm, z1, ..all } } else { Rect { x0: all.x1 - arm, z1, ..all } }
            }]
        } else {
            // a cross: the corners are cut back
            vec![Rect { x0: all.x0 + nx, x1: all.x1 - nx, ..all }, Rect { z0: all.z0 + nz, z1: all.z1 - nz, ..all }]
        };
    }
    let core = if ty.core > 0.0 { c(ty.core).max(40) } else { 0 };
    let (cx0, cz0) = ((all.x0 + all.x1 - core) / 2, (all.z0 + all.z1 - core) / 2);
    let (cx1, cz1) = (cx0 + core, cz0 + core);
    // tiers: how many floors each has and how far it stands back
    let most = if floors >= 14 && grid > 0 { ty.tiers as i32 } else { 1 };
    let nt = 1 + (r(41) * most as f32).min(most as f32 - 0.01) as i32;
    let mut tiers: Vec<(i32, i32, Vec<Rect>)> = Vec::new();
    let (mut f0, mut cur) = (0, wings.clone());
    for k in 0..nt {
        let left = floors - f0;
        let n = if k == nt - 1 { left } else { ((left as f32) * (0.36 + 0.22 * r(42 + k))) as i32 }.clamp(1, left);
        tiers.push((f0, n, cur.clone()));
        f0 += n;
        let next: Vec<Rect> = cur.iter().map(|q| q.ins(grid)).collect();
        // (the core and a room round it stay inside every tier)
        let ok = next.iter().any(|q| q.x0 + deep + 30 < cx0 && q.x1 - deep - 30 > cx1 && q.z0 + deep + 30 < cz0 && q.z1 - deep - 30 > cz1);
        if ok {
            cur = next;
        }
        if f0 >= floors {
            break;
        }
    }

    // ---- foundation from below the lowest ground up to the floor, so nothing floats on a slope
    b.lay(Rect { x0: 0, z0: 0, x1: w, z1: d }, c(glo) - 8, fy, or(ty.base_mat as u8, id::CONCRETE));
    // ---- outside, tier by tier
    let parapet = c(ty.parapet);
    for (i, (f, n, rs)) in tiers.iter().enumerate() {
        let y0 = fy + f * storey;
        b.facade(rs, y0, *n, if kind == face::BALCONY { face::PUNCHED } else { kind }, &s);
        if i + 1 < tiers.len() {
            b.flat_roof(rs, y0 + n * storey, 0, parapet.min(20), roof_mat, &s);
        }
    }
    // ---- the ground floor: a base of its own under the rest, wide openings, a cornice over it
    let open_ground = ty.shopfront > 0.5 || ty.props as i32 == 2;
    if ty.base_mat > 0.0 && !house {
        let bm = if r(25) < 0.5 { ty.base_mat as u8 } else { id::CONCRETE };
        let y1 = fy + storey;
        for &q in &wings {
            b.lay(q, fy, y1 - 2, bm);
        }
        let gp = (s.pitch * 3 / 2).max(60);
        for &q in &wings {
            b.strips(q, fy + if open_ground { 6 } else { 14 }, y1 - 16, gp, gp - 16, 0, deep + 6, id::AIR);
        }
        for &q in &wings {
            b.strips(q, fy + if open_ground { 6 } else { 14 }, y1 - 16, gp, gp - 16, 5, deep + 6, glass);
        }
        for &q in &wings {
            b.lay(q, y1 - 6, y1 - 1, s.trim);
        }
        for &q in &wings {
            b.lay(q.ins(deep), fy, y1, id::AIR);
        }
    }
    let skin_end = b.p.len();

    // ---- structure: columns on the grid under every wing, each as high as the last tier over it
    let main = tiers.last().unwrap().2[0];
    let even = |a: i32, z: i32| -> Vec<i32> {
        // evenly spaced lines from just inside one wall to just inside the other, the grid's pitch at most
        let (a, z) = (a + deep + col / 2, z - deep - col / 2);
        let n = ((z - a) as f32 / grid.max(1) as f32).ceil().max(1.0) as i32;
        (0..=n).map(|k| a + (z - a) * k / n).collect()
    };
    if grid > 0 {
        let mut at = std::collections::BTreeMap::new();
        for (f, n, rs) in &tiers {
            for q in rs {
                for &x in &even(q.x0, q.x1) {
                    for &z in &even(q.z0, q.z1) {
                        if core > 0 && (x > cx0 - col && x < cx1 + col && z > cz0 - col && z < cz1 + col) {
                            // (the core carries here)
                            continue;
                        }
                        let e = at.entry((x, z)).or_insert(0);
                        *e = (*e).max(f + n);
                    }
                }
            }
        }
        for (&(x, z), &f) in &at {
            b.bx([x - col / 2, fy, z - col / 2], [x + col / 2, fy + f * storey, z + col / 2], frame_mat);
        }
    }
    // ---- rooms: the same plan on every floor, so each partition is one shape from bottom to top
    let mut cuts = Vec::new();
    let mut rooms = Vec::new();
    let max = c(ty.room_max).max(40);
    let in_main = main.ins(deep);
    split(in_main, max, seed, 0, &mut cuts, &mut rooms);
    let stair_room = (0..rooms.len()).min_by_key(|&i| (-rooms[i].z1, rooms[i].x0)).unwrap_or(0);
    if wings.len() > 1 && house {
        // the arm of an L is a room of its own behind a wall
        let (z, q) = (main.z0 + deep - 2, wings[1].ins(deep));
        cuts.push((1, z, q.x0, q.x1));
    }
    const PT: i32 = 2;
    let y_rooms = if open_ground { fy + storey } else { fy };
    let door_h = c(2.1);
    let door_w = c(0.95);
    for (k, &(axis, at, a0, a1)) in cuts.iter().enumerate() {
        let wall = |b: &mut B, y0: i32, y1: i32, a: i32, z: i32, m: u8| {
            if axis == 0 { b.bx([at - PT, y0, a], [at + PT, y1, z], m) } else { b.bx([a, y0, at - PT], [z, y1, at + PT], m) }
        };
        wall(&mut b, y_rooms, top, a0, a1, part_mat);
        let span = a1 - a0 - door_w - 16;
        if span <= 0 {
            continue;
        }
        let at0 = a0 + 8 + (hash(seed, k as i32, 331) * span as f32) as i32;
        // one doorway up the whole height; low buildings get the wall over each door back
        wall(&mut b, y_rooms, top, at0, at0 + door_w, id::AIR);
        if floors <= 6 {
            for f in 0..floors {
                let y = fy + f * storey;
                if y >= y_rooms {
                    wall(&mut b, y + door_h, y + storey, at0, at0 + door_w, part_mat);
                }
            }
        }
    }
    if open_ground {
        // a shop or a bank hall: one room in front, a wall across the back third
        let q = all.ins(deep);
        let z = q.z1 - if ty.vault > 0.0 { c(ty.vault) + 12 } else { q.d() / 3 };
        if z > q.z0 + 60 {
            b.bx([q.x0, fy, z - PT], [q.x1, fy + storey, z + PT], part_mat);
            b.bx([q.x0 + 16, fy, z - PT], [q.x0 + 16 + door_w, fy + door_h, z + PT], id::AIR);
        }
    }
    // ---- the core's walls, then every floor through it all
    if core > 0 {
        let wl = 6;
        b.bx([cx0, fy, cz0], [cx1, top, cz1], frame_mat);
        b.bx([cx0 + wl, fy, cz0 + wl], [cx1 - wl, top, cz1 - wl], id::AIR);
        b.bx([(cx0 + cx1 - door_w) / 2, fy, cz0], [(cx0 + cx1 + door_w) / 2, top, cz0 + wl], id::AIR);
        for f in 0..floors {
            let y = fy + f * storey;
            b.bx([(cx0 + cx1 - door_w) / 2, y + door_h, cz0], [(cx0 + cx1 + door_w) / 2, y + storey, cz0 + wl], frame_mat);
        }
    }
    for (f, n, rs) in &tiers {
        for k in f + 1..=f + n {
            let y = fy + k * storey;
            for q in rs {
                b.lay(q.ins(deep), y - slab, y, slab_mat);
            }
        }
        // (a terrace: the slab reaches out over its own walls)
        if f + n < floors {
            for q in rs {
                b.lay(q.ins(deep), fy + (f + n) * storey, fy + (f + n) * storey + 1, roof_mat);
            }
        }
    }
    // ---- stairs: in the core, or along the back wall of the first room; a flight per floor up to the next, each in
    // the other half so it lands where the next one starts
    let step_h = 4;
    let steps = storey / step_h;
    let (sx0, sz0, sx1, sz1) = if core > 0 {
        (cx0 + 6, cz0 + 6, cx1 - 6, cz1 - 6)
    } else {
        // (a room at the back: its outer wall stands on every floor, a hall below or not)
        let r0 = rooms[stair_room];
        (r0.x0 + 2, (r0.z1 - 30).max(r0.z0 + 2), r0.x1 - 2, r0.z1 - PT)
    };
    let run = ((sx1 - sx0) / steps.max(1)).max(2);
    let half = (sz1 - sz0) / 2;
    // a core's floors span from its walls and a wall between the two flights (open at both ends, the landings)
    if core > 0 {
        let land = 20.min(sx1 - sx0);
        b.bx([sx0 + land, fy, sz0 + half - PT], [sx1 - land, top, sz0 + half + PT], frame_mat);
    }
    for f in 0..floors - 1 {
        let y = fy + f * storey;
        let flip = f % 2 == 1;
        let (z0, z1) = if flip { (sz0 + half, sz1) } else { (sz0, sz0 + half) };
        {
            // the stairwell: the floor above is open over the flight but for its last metre (the landing, held up
            // by the flight's top steps)
            let land = 20.min(sx1 - sx0);
            let (x0, x1) = if flip { (sx0 + land, sx1) } else { (sx0, sx1 - land) };
            // (the wall between the flights stays whole: cut on one side a floor, its support shifts sideways storey by
            // storey and runs out some 24 floors up)
            let sp = if core > 0 { PT } else { 0 };
            let (z0, z1) = if flip { (z0 + sp, z1) } else { (z0, z1 - sp) };
            b.bx([x0, y + storey - slab, z0], [x1, y + storey, z1], id::AIR);
        }
        let len = steps * run;
        let (x0, x1) = if flip { (sx1 - len, sx1) } else { (sx0, sx0 + len) };
        b.add([x0, y, z0], [x1, y + steps * step_h, z1], if flip { Shape::StairXn } else { Shape::StairX }, if house { id::WOOD } else { frame_mat });
    }
    let inside = skin_end..b.p.len();

    // ---- vault (bank): thick steel room at the back of the ground floor, barred door, valuables inside
    if ty.vault > 0.0 {
        let v = c(ty.vault);
        let (vx0, vz1) = ((w - v) / 2, all.z1 - deep);
        let vz0 = vz1 - v;
        let vy1 = fy + storey - slab;
        const VW: i32 = 6;
        b.bx([vx0, fy, vz0], [vx0 + v, vy1, vz1], id::VAULT_STEEL);
        b.bx([vx0 + VW, fy, vz0 + VW], [vx0 + v - VW, vy1 - VW, vz1 - VW], id::AIR);
        b.bx([vx0 + v / 2 - 10, fy, vz0], [vx0 + v / 2 + 10, fy + door_h, vz0 + VW], id::STEEL_BARS);
        for (k, m) in [(0, id::GOLD), (1, id::CASH), (2, id::JEWELS)] {
            let x = vx0 + VW + 4 + k * (v - 2 * VW - 8) / 3;
            b.bx([x, fy, vz1 - VW - 14], [x + 10, fy + 8 + k * 2, vz1 - VW - 4], m);
        }
    }
    // ---- balconies: a slab and a railing on the long sides, floor by floor, every other pair of windows
    if bal > 0 {
        let n = ((all.w() - 2 * (deep + 6)) / s.pitch).max(1);
        let m0 = (all.w() - n * s.pitch) / 2;
        let wide = 2 * s.pitch - 10;
        for f in 1..floors {
            let y = fy + f * storey;
            for k in (0..n - 1).step_by(3) {
                let x = all.x0 + m0 + k * s.pitch + 5;
                // (where the plan's corners are cut back there is no wall to hang one on)
                if !wings.iter().any(|q| q.z0 == all.z0 && x >= q.x0 + 6 && x + wide <= q.x1 - 6) {
                    continue;
                }
                for (z0, z1, rail) in [(all.z0 - bal + 2, all.z0 + 4, 1), (all.z1 - 4, all.z1 + bal - 2, -1)] {
                    b.bx([x, y - slab, z0], [x + wide, y, z1], slab_mat);
                    b.bx([x, y, z0], [x + wide, y + 20, z1], if r(61) < 0.5 { glass } else { s.metal });
                    let (a, e) = if rail > 0 { (z0 + 2, z1) } else { (z0, z1 - 2) };
                    b.bx([x + 2, y, a], [x + wide - 2, y + 20, e], id::AIR);
                }
                // a glass door out to it
                for (z0, z1) in [(all.z0 + 2, all.z0 + deep), (all.z1 - deep, all.z1 - 2)] {
                    b.bx([x + wide / 2 - 10, y, z0], [x + wide / 2 + 10, y + door_h, z1], id::AIR);
                }
            }
        }
    }
    // ---- ground floor openings: front door, shop window, awning, portico
    let dx = (w - door_w * 2) / 2;
    let fz = all.z0;
    // the front face of the plan over the door (a cross keeps its first wing there)
    let fw = wings.iter().filter(|q| q.z0 == fz).map(|q| (q.x0, q.x1)).next().unwrap_or((all.x0, all.x1));
    if ty.shopfront > 0.5 {
        let m = deep + 8;
        b.bx([m, fy + 6, fz], [w - m, fy + c(2.6), fz + deep], id::AIR);
        b.bx([m, fy + 6, fz + 3], [w - m, fy + c(2.6), fz + 5], glass);
        b.bx([dx, fy, fz], [dx + door_w * 2, fy + door_h + 4, fz + deep], id::AIR);
        // the lintel over it all, then a sign board and a striped awning on brackets
        b.bx([deep, fy + c(2.6), fz], [w - deep, fy + storey - 6, fz + deep], or(ty.base_mat as u8, wall_mat));
        b.bx([m - 6, fy + c(2.9), fz], [w - m + 6, fy + c(3.35), fz + 4], if r(62) < 0.5 { id::DARK_WOOD } else { id::ZINC });
        b.bx([m + 6, fy + c(3.0), fz - 1], [w / 2 + 10, fy + c(3.25), fz], id::BRASS);
        if front > 10 {
            for k in 0..((w - 2 * m) / 12) {
                let x = m + k * 12;
                let am = if k % 2 == 0 { id::VELVET } else { id::PLASTER };
                for q in 0..3 {
                    let z = fz - (q + 1) * (front - 4) / 3;
                    b.bx([x, fy + c(2.75) - q * 3, z], [x + 12, fy + c(2.75) - q * 3 + 4, z + (front - 4) / 3 + 1], am);
                }
            }
        }
    } else {
        // a bank's double door in the middle; a house's door anywhere along the front (by seed)
        let wide = ty.props as i32 == 2 || !house;
        let dw = if wide { door_w * 2 } else { door_w };
        let room = (fw.1 - fw.0 - 2 * deep - 40 - dw).max(1);
        let dx = if wide { (fw.0 + fw.1 - dw) / 2 } else { fw.0 + deep + 20 + (r(3) * room as f32) as i32 };
        b.bx([dx - 3, fy, fz], [dx + dw + 3, fy + door_h + 3, fz + deep], s.trim);
        b.bx([dx, fy, fz], [dx + dw, fy + door_h, fz + deep], id::AIR);
        if house && front > 10 {
            // a porch: a step, two posts, a roof
            let (a, e) = ((dx - 16).max(0), (dx + dw + 16).min(w));
            b.bx([a, fy - 4, 2], [e, fy, fz], id::STONE);
            for x in [a + 2, e - 6] {
                b.bx([x, fy, 4], [x + 4, fy + c(2.4), 8], id::WOOD);
            }
            b.bx([a - 1, fy + c(2.4), 1], [e + 1, fy + c(2.4) + 4, fz + 2], id::DARK_WOOD);
        } else if ty.props as i32 == 2 && front > 20 {
            // a portico: steps, columns two storeys high, an entablature over them
            let h = 2.min(floors) * storey;
            for q in 0..4 {
                b.bx([q * 4, fy - 12 + q * 3, q * 4], [w - q * 4, fy - 9 + q * 3, fz], id::STONE);
            }
            let n = (w / 56).max(3);
            for k in 0..n {
                let x = 18 + (w - 36) * k / (n - 1);
                b.bx([x - 9, fy, 16], [x + 9, fy + 5, 34], s.wall);
                b.bx([x - 7, fy + 5, 18], [x + 7, fy + h - 12, 32], s.wall);
                b.bx([x - 9, fy + h - 12, 16], [x + 9, fy + h - 7, 34], s.trim);
            }
            b.bx([4, fy + h - 7, 12], [w - 4, fy + h + 10, fz + 3], s.wall);
            b.bx([2, fy + h + 10, 10], [w - 2, fy + h + 14, fz + 3], s.trim);
        } else if !house {
            // a canopy over the doors
            b.bx([dx - 20, fy + door_h + 8, (fz - 22).max(0)], [dx + dw + 20, fy + door_h + 11, fz + 3], s.metal);
        }
    }
    // a house's chimney stands inside the end wall of its long wing
    let chim = {
        let q = wings[0];
        (if r(63) < 0.5 { q.x0 + deep } else { q.x1 - deep - 14 }, (q.z0 + q.z1) / 2 + 8)
    };
    // ---- things standing in it
    match ty.props as i32 {
        1 => {
            // counter by the door, shelves along the side walls
            b.bx([deep + 10, fy, fz + 40], [deep + 22, fy + 18, fz + 40 + c(2.4)], id::DARK_WOOD);
            let mut z = fz + 70;
            while z + 50 < d - deep - 60 {
                b.bx([w - deep - 10, fy, z], [w - deep, fy + 36, z + 40], id::WOOD);
                z += 56;
            }
        }
        2 => {
            // marble counter across the hall
            let z = ((all.z0 + all.z1) / 2 - 30).min(d - deep - c(ty.vault) - 40);
            b.bx([deep + 30, fy, z], [w - deep - 30, fy + 22, z + 10], id::MARBLE);
        }
        3 => {
            // a table and stools in the biggest room on each floor
            // (not the one with the stairs)
            if let Some(rm) = rooms.iter().enumerate().filter(|(i, _)| rooms.len() == 1 || *i != stair_room).map(|(_, r)| *r).max_by_key(|r| r.w() * r.d()) {
                for f in 0..floors {
                    let y = fy + f * storey;
                    // (by a wall: the middle of a wooden floor carries itself, not much more)
                    let (mx, mz) = ((rm.x0 + rm.x1) / 2, rm.z0 + 14);
                    if mx + 22 > chim.0 && mx - 22 < chim.0 + 14 && mz + 10 > chim.1 && mz - 10 < chim.1 + 14 {
                        continue;
                    }
                    b.bx([mx - 12, y + 14, mz - 8], [mx + 12, y + 16, mz + 8], id::WOOD);
                    b.bx([mx - 2, y, mz - 2], [mx + 2, y + 14, mz + 2], id::WOOD);
                    for q in [-20, 14] {
                        b.bx([mx + q, y, mz - 3], [mx + q + 6, y + 9, mz + 3], id::DARK_WOOD);
                    }
                }
            }
        }
        _ => {}
    }
    // ---- roof
    let mut high = 0;
    if house {
        // gables, a ridge along each wing's longer side, 45°, on the walls, a ridge wall under them; then a chimney
        for &q in &wings {
            b.lay(q.ins(deep), top, top + slab, slab_mat);
        }
        const TALL: i32 = 2000;
        /// Cells between two roof frames.
        const FRAMES: i32 = 36;
        // the arm of an L first, hollow only up to the body: the body's roof then cuts through it, a clean valley
        for (i, &q) in wings.iter().enumerate().rev() {
            let along_x = if wings.len() > 1 { i == 0 } else { q.w() >= q.d() };
            let (e, m) = (q.ins(1), 6);
            let half = (if along_x { q.d() } else { q.w() } + 5) / 2;
            high = high.max(half);
            let (zm, xm) = ((q.z0 + q.z1) / 2, (q.x0 + q.x1) / 2);
            let zi = if i > 0 { wings[0].z0 + m } else { q.z1 - m };
            if along_x {
                b.add([e.x0, top, q.z0 - 2], [e.x1, top + TALL, q.z1 + 2], Shape::GableX, roof_mat);
                b.add([q.x0 + m, top + slab, q.z0 + 2 * m], [q.x1 - m, top + TALL, q.z1 - 2 * m], Shape::GableX, id::AIR);
                b.bx([q.x0 + m, top + slab, zm - 1], [q.x1 - m, top + half - 1, zm + 1], id::WOOD);
                // (frames from eave to eave under the tiles, which reach no further than between two of them)
                let n = (q.w() / FRAMES).max(1);
                for k in 1..n {
                    let x = q.x0 + q.w() * k / n;
                    b.add([x - 1, top + slab, q.z0 + 2 * m], [x + 1, top + TALL, q.z1 - 2 * m], Shape::GableX, id::WOOD);
                }
            } else {
                b.add([q.x0 - 2, top, e.z0], [q.x1 + 2, top + TALL, if i > 0 { q.z1 } else { e.z1 }], Shape::GableZ, roof_mat);
                b.add([q.x0 + 2 * m, top + slab, q.z0 + m], [q.x1 - 2 * m, top + TALL, zi], Shape::GableZ, id::AIR);
                b.bx([xm - 1, top + slab, q.z0 + m], [xm + 1, top + half - 1, zi], id::WOOD);
                let n = (q.d() / FRAMES).max(1);
                for k in 1..n {
                    let z = q.z0 + q.d() * k / n;
                    if z + 1 < zi {
                        b.add([q.x0 + 2 * m, top + slab, z - 1], [q.x1 - 2 * m, top + TALL, z + 1], Shape::GableZ, id::WOOD);
                    }
                }
            }
        }
        let (x, z) = chim;
        b.bx([x, fy, z], [x + 14, top + high + 14, z + 14], if wall_mat == id::BRICK { id::STONE } else { id::BRICK });
        b.bx([x + 4, top, z + 4], [x + 10, top + high + 14, z + 10], id::AIR);
        high += 14;
    } else {
        let rs = tiers.last().unwrap().2.clone();
        let glassy = matches!(kind, face::CURTAIN | face::PIERS) && floors > 12;
        // (a glass front runs on past the roof as a screen)
        let screen = if glassy { c(1.4 + 3.0 * r(51)) } else { parapet };
        b.flat_roof(&rs, top, slab, screen, roof_mat, &s);
        let y = top + slab;
        if glassy {
            for &q in &rs {
                b.lay(q.ins(4), y + 6, y + screen - 6, glass);
            }
            for &q in &rs {
                b.lines(q, y, y + screen + 4, s.pitch, if kind == face::PIERS { 14 } else { 4 }, 0, 10, if kind == face::PIERS { wall_mat } else { s.trim });
            }
            for &q in &rs {
                b.lay(q.ins(8), y, y + screen + 4, id::AIR);
            }
        }
        high = slab + screen + 4;
        let q = rs[0].ins(deep + 8);
        if core > 0 {
            // the lift house over the core, its louvres, and machines round it
            let h = c(3.0);
            // (its walls stand right on the core's)
            let m = Rect { x0: cx0, z0: cz0, x1: cx1, z1: cz1 };
            b.lay(m, y, y + h, s.wall);
            b.lay(m.ins(-1), y + h - 3, y + h, s.trim);
            b.lay(m.ins(6), y, y + h - slab, id::AIR);
            for k in 0..4 {
                b.lay(m.ins(1), y + 18 + k * 8, y + 22 + k * 8, s.metal);
            }
            b.lay(m.ins(6), y, y + h - slab, id::AIR);
            // (its roof rests on a wall down the middle, like the floors of the core)
            b.bx([m.x0 + 26, y, (cz0 + cz1) / 2 - 2], [m.x1 - 26, y + h - slab, (cz0 + cz1) / 2 + 2], frame_mat);
            high = high.max(h + slab);
            // tall ones carry a mast in three steps, a lamp on its tip
            if floors > 45 && r(52) < 0.65 {
                let (mx, mz) = ((cx0 + cx1) / 2, (cz0 + cz1) / 2);
                let mut y = y + h;
                for (k, hw) in [(0, 14), (1, 8), (2, 4)] {
                    let len = c(5.0 + floors as f32 * 0.07 * (1.0 + r(53 + k)));
                    b.bx([mx - hw, y - 1, mz - hw], [mx + hw, y + len, mz + hw], if k == 0 { s.metal } else { id::STEEL_PLATE });
                    y += len;
                }
                b.bx([mx - 4, y, mz - 4], [mx + 4, y + 8, mz + 4], id::LAMP);
                high = y + 8 - top;
            }
        }
        if q.w() > 60 && q.d() > 60 {
            // air handlers: a casing on feet with a dark grille on top
            for k in 0..(2 + (r(54) * 4.0) as i32) {
                let (sx, sz) = (28 + (r(70 + k) * 26.0) as i32, 22 + (r(80 + k) * 16.0) as i32);
                let x = q.x0 + (r(90 + k) * (q.w() - sx).max(1) as f32) as i32;
                let z = q.z0 + (r(100 + k) * (q.d() - sz).max(1) as f32) as i32;
                let far = x + sx < cx0 - 18 || x > cx1 + 18 || z + sz < cz0 - 18 || z > cz1 + 18;
                if core > 0 && !far {
                    continue;
                }
                b.bx([x + 2, y, z + 2], [x + sx - 2, y + 3, z + sz - 2], id::STEEL_PLATE);
                b.bx([x, y + 3, z], [x + sx, y + 22, z + sz], if k % 2 == 0 { id::CERAMIC } else { id::STEEL_PLATE });
                b.bx([x + 3, y + 21, z + 3], [x + sx - 3, y + 23, z + sz - 3], id::ZINC);
                high = high.max(slab + 24);
            }
            // a water tank on legs on the older sort of block
            if matches!(kind, face::PUNCHED | face::BALCONY) && floors >= 5 && r(55) < 0.6 {
                let (x, z) = (q.x0 + 4, q.z1 - 52);
                for (i, j) in [(0, 0), (40, 0), (0, 40), (40, 40), (20, 20)] {
                    b.bx([x + i, y, z + j], [x + i + 5, y + 40, z + j + 5], id::STEEL_PLATE);
                }
                b.bx([x - 1, y + 38, z - 1], [x + 47, y + 42, z + 47], id::DARK_WOOD);
                b.bx([x, y + 42, z], [x + 46, y + 88, z + 46], id::WOOD);
                b.bx([x - 1, y + 56, z - 1], [x + 47, y + 58, z + 47], id::STEEL_PLATE);
                b.bx([x - 1, y + 76, z - 1], [x + 47, y + 78, z + 47], id::STEEL_PLATE);
                b.bx([x + 6, y + 88, z + 6], [x + 40, y + 92, z + 40], id::ZINC);
                high = high.max(slab + 94);
            }
        }
    }
    let mut st = Structure::new(ty.name, b.p);
    st.inside = inside;
    if house {
        st.hi[1] = top + slab + high + 8;
    }
    st
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_keeps_the_footprint() {
        for rot in 0..4u8 {
            let b = B { p: Vec::new(), w: 100, d: 60, ox: 0, oz: 0, rot };
            let (lo, hi) = b.to_world([0, 0, 0], [100, 1, 60]);
            assert_eq!([hi[0] - lo[0], hi[2] - lo[2]], if rot % 2 == 1 { [60, 100] } else { [100, 60] }, "rot {rot}");
            assert_eq!((lo[0], lo[2]), (0, 0));
            // the front strip (z = 0) faces −z, +x, +z, −x
            let (f0, f1) = b.to_world([0, 0, 0], [100, 1, 1]);
            let want = match rot {
                0 => ((0, 0), (100, 1)),
                1 => ((59, 0), (60, 100)),
                2 => ((0, 59), (100, 60)),
                _ => ((0, 0), (1, 100)),
            };
            assert_eq!(((f0[0], f0[2]), (f1[0], f1[2])), want, "rot {rot}");
        }
    }
}

impl crate::game::Game {
    /// Put building `id` into the generator (or change or remove it) and rebase what is in memory: a stored cell
    /// still equal to what the generator gave before becomes what it gives now; a cell changed by hand or by damage
    /// stays. The renderer rebuilds the area (`scar_boxes`). False outside a big world.
    pub fn set_building(&mut self, id: usize, plan: Option<Plan>) -> bool {
        use crate::store::{Chunk, SC};
        use crate::world::{xyz, CS};
        let Some(os) = self.outskirts.as_mut() else { return false };
        if id > self.buildings.len() || id > 4096 {
            return false;
        }
        let t = os.store.terrain.clone();
        let old = t.structures.placed(id);
        let new = plan.map(|p| generate(&t, &p));
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for s in old.as_deref().into_iter().chain(new.as_ref()) {
            for a in 0..3 {
                lo[a] = lo[a].min(s.lo[a]);
                hi[a] = hi[a].max(s.hi[a]);
            }
        }
        let over = |o: [i32; 3], n: i32| (0..3).all(|a| o[a] < hi[a] && o[a] + n > lo[a]);
        // what the generator gives now, where something is stored
        let pages: Vec<usize> = self.world.mat.page_ids().filter(|&c| {
            let (x, y, z) = xyz(c);
            over([x, y, z], CS)
        }).collect();
        let n3 = (CS * CS * CS) as usize;
        let mut before = vec![0u8; pages.len() * n3];
        for (k, &c) in pages.iter().enumerate() {
            let (x, y, z) = xyz(c);
            self.world.mat.read_default_box([x, y, z], [CS; 3], &mut before[k * n3..(k + 1) * n3]);
        }
        let keys: Vec<crate::store::Key> = os.store.edited.keys().copied().filter(|k| over([k.0 * SC, k.1 * SC, k.2 * SC], SC)).collect();
        let sbefore: Vec<Box<[u8]>> = keys.iter().map(|&k| os.store.generate(k).to_vec()).collect();
        // swap the building in the generator
        t.structures.set_placed(id, new);
        self.world.mat.regen();
        self.world.shade.regen();
        if self.buildings.len() <= id {
            self.buildings.resize(id + 1, None);
        }
        self.buildings[id] = plan;
        // rebase the stored world pages
        let mut after = vec![0u8; n3];
        let mut cells = Vec::new();
        for (k, &c) in pages.iter().enumerate() {
            let (x0, y0, z0) = xyz(c);
            self.world.mat.read_default_box([x0, y0, z0], [CS; 3], &mut after);
            let b = &before[k * n3..(k + 1) * n3];
            if b == &after[..] {
                continue;
            }
            for i in 0..n3 {
                if b[i] == after[i] {
                    continue;
                }
                let (dx, dz, dy) = (i as i32 % CS, (i as i32 / CS) % CS, i as i32 / (CS * CS));
                let (x, y, z) = (x0 + dx, y0 + dy, z0 + dz);
                if self.world.get(x, y, z) == b[i] {
                    self.world.set(x, y, z, after[i]);
                    cells.push((x, y, z));
                }
            }
        }
        // and the stored chunks (the same rule)
        let os = self.outskirts.as_mut().unwrap();
        for (k, sb) in keys.into_iter().zip(sbefore) {
            let now = os.store.generate(k).to_vec();
            let mut v = os.store.edited[&k].to_vec();
            let mut changed = false;
            for i in 0..v.len() {
                if sb[i] != now[i] && v[i] == sb[i] {
                    v[i] = now[i];
                    changed = true;
                }
            }
            if changed {
                os.store.edited.insert(k, Chunk::compact(v));
                os.store.saved.push(k);
            }
        }
        if !cells.is_empty() {
            self.world.mark_dirty_many(&cells);
        }
        if lo[0] < hi[0] {
            self.cols.scar(&self.world, lo, hi);
            self.scar_boxes.push((lo, hi));
        }
        true
    }

    /// Place a new building from `plan` (as an edit command, so it can be undone); returns its id.
    pub fn place_building(&mut self, plan: Plan) -> Option<usize> {
        self.outskirts.as_ref()?;
        let id = self.buildings.len();
        self.apply(0, crate::input::Cmd::Edit(crate::edit::Op::Building { id: id as u16, plan: Some(plan) }));
        (self.buildings.len() > id).then_some(id)
    }

    /// The placed building whose box holds global cell `c`, if any.
    pub fn building_at(&self, c: [i32; 3]) -> Option<usize> {
        let os = self.outskirts.as_ref()?;
        (0..self.buildings.len()).rev().find(|&i| {
            os.store.terrain.structures.placed(i).is_some_and(|s| (0..3).all(|a| c[a] >= s.lo[a] - 1 && c[a] <= s.hi[a]))
        })
    }
}

/// A spot (global cells, centre) near `around` (m) where a `w` × `d` m footprint is flat enough, dry, off roads and
/// clear of every structure: searched on a spiral from `r0` m out.
pub fn find_spot(t: &Terrain, around: (f32, f32), w: f32, d: f32, r0: f32) -> Option<(i32, i32)> {
    for k in 0..4000 {
        let ang = k as f32 * 2.399_963;
        let rad = r0 + (k as f32).sqrt() * 6.0;
        let (x, z) = (around.0 + ang.cos() * rad, around.1 + ang.sin() * rad);
        let (x0, z0, x1, z1) = (x - w * 0.5 - 4.0, z - d * 0.5 - 4.0, x + w * 0.5 + 4.0, z + d * 0.5 + 4.0);
        if !buildable(t, x0, z0, x1, z1, 1.6) {
            continue;
        }
        let (glo, ghi) = ground_range(t, x0, z0, x1, z1);
        let lo = [c(x0), c(glo) - 40, c(z0)];
        let hi = [c(x1), c(ghi) + 4000, c(z1)];
        if !t.structures.overlapping(lo, hi).is_empty() {
            continue;
        }
        return Some((c(x), c(z)));
    }
    None
}

/// The test plaza: one building of each kind a short walk from the start (a tall tower to bring down, a shop, a bank,
/// a house), placed as edit-mode buildings so each can be changed or removed.
pub fn place_plaza(g: &mut crate::game::Game) {
    let Some(os) = g.outskirts.as_ref() else { return };
    let t = os.store.terrain.clone();
    let s = t.d.start;
    for (k, (kind, r0)) in [(TOWER, 90.0), (SHOP, 60.0), (BANK, 70.0), (HOUSE, 50.0)].into_iter().enumerate() {
        let mut p = Plan::new(kind, 101 + k as u32, 0, 0).resolved();
        if kind == TOWER {
            p.floors = 25;
        }
        let (w, d) = (p.w as f32 * VS, p.d as f32 * VS);
        let Some((x, z)) = find_spot(&t, (s.0 + 40.0, s.1 - 60.0), w.max(d), w.max(d), r0) else { continue };
        p.x = x;
        p.z = z;
        // face the start
        let (dx, dz) = (s.0 - x as f32 * VS, s.1 - z as f32 * VS);
        p.rot = if dx.abs() > dz.abs() { if dx > 0.0 { 1 } else { 3 } } else if dz > 0.0 { 2 } else { 0 };
        let id = g.buildings.len();
        g.set_building(id, Some(p));
    }
    // two jeeps parked by the start (E to get in)
    if g.vehicles.is_empty() {
        for (dx, dz) in [(6.0f32, 4.0f32), (9.0, 4.0)] {
            let (x, z) = (s.0 + dx, s.1 + dz);
            g.spawn_vehicle(0, crate::math::v3(x, t.height(x, z), z), 0.0);
        }
    }
    // placing the plaza is part of making the map, not an edit to undo
    g.edits = Default::default();
}
