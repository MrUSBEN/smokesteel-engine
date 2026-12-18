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
    BuildingType { wall_b: id::WOOD as f32, wall_c: id::PLASTER as f32, roof: 1.0, roof_mat: id::TILE as f32, props: 3.0, ..row("house") },
    BuildingType {
        floors_min: 20.0,
        floors_max: 30.0,
        width_min: 19.2,
        width_max: 24.0,
        depth_min: 14.4,
        depth_max: 19.2,
        wall: 6.0,
        slab: 6.0,
        wall_a: id::CONCRETE as f32,
        wall_b: id::BRICK as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 2.4,
        core: 4.8,
        room_max: 6.0,
        window_w: 1.6,
        window_h: 1.5,
        window_gap: 2.4,
        props: 0.0,
        ..row("apartment tower")
    },
    BuildingType {
        floors_max: 2.0,
        storey: 3.4,
        width_min: 8.0,
        width_max: 12.0,
        depth_min: 9.0,
        depth_max: 12.0,
        wall_b: id::PLASTER as f32,
        slab_mat: id::CONCRETE as f32,
        grid: 2.4,
        frame_mat: id::CONCRETE as f32,
        room_max: 6.0,
        shopfront: 1.0,
        props: 1.0,
        ..row("shop")
    },
    BuildingType {
        floors_min: 2.0,
        floors_max: 3.0,
        storey: 3.8,
        width_min: 14.0,
        width_max: 18.0,
        depth_min: 12.0,
        depth_max: 16.0,
        wall: 8.0,
        slab: 6.0,
        wall_a: id::STONE as f32,
        wall_b: id::MARBLE as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 2.4,
        core: 4.0,
        room_max: 6.0,
        window_w: 1.4,
        window_h: 2.0,
        window_gap: 3.0,
        vault: 4.0,
        props: 2.0,
        ..row("bank")
    },
    BuildingType {
        floors_min: 60.0,
        floors_max: 160.0,
        storey: 3.6,
        width_min: 26.0,
        width_max: 38.0,
        depth_min: 26.0,
        depth_max: 38.0,
        wall: 6.0,
        slab: 6.0,
        wall_a: id::CONCRETE as f32,
        wall_b: id::STEEL_PLATE as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 2.4,
        column: 12.0,
        // (a 9.6 m core's stair floors span too far: loose flights in the support check)
        core: 7.2,
        room_max: 9.6,
        window_w: 3.0,
        window_h: 2.6,
        sill: 0.5,
        window_gap: 3.2,
        props: 0.0,
        ..row("skyscraper")
    },
    BuildingType {
        floors_min: 15.0,
        floors_max: 45.0,
        storey: 3.6,
        width_min: 30.0,
        width_max: 48.0,
        depth_min: 18.0,
        depth_max: 26.0,
        wall: 6.0,
        slab: 6.0,
        wall_a: id::CONCRETE as f32,
        wall_b: id::STEEL_PLATE as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 2.4,
        column: 10.0,
        core: 7.2,
        room_max: 9.6,
        window_w: 2.4,
        window_h: 2.0,
        window_gap: 3.0,
        props: 0.0,
        ..row("office")
    },
    BuildingType {
        floors_min: 8.0,
        floors_max: 18.0,
        width_min: 50.0,
        width_max: 96.0,
        depth_min: 14.4,
        depth_max: 19.2,
        wall: 6.0,
        slab: 6.0,
        wall_a: id::CONCRETE as f32,
        wall_b: id::BRICK as f32,
        wall_c: id::PLASTER as f32,
        slab_mat: id::REINFORCED as f32,
        grid: 2.4,
        core: 4.8,
        room_max: 6.0,
        window_w: 1.6,
        window_h: 1.5,
        window_gap: 2.4,
        props: 0.0,
        ..row("apartment block")
    },
]);

macro_rules! knobs {
    ($($f:ident),*) => {
        [$(Knob { name: stringify!($f), get: |r: &BuildingType| r.$f, set: |r: &mut BuildingType, v| r.$f = v }),*]
    };
}

pub static KNOBS: [Knob<BuildingType>; 30] = knobs!(
    floors_min, floors_max, storey, width_min, width_max, depth_min, depth_max, wall, slab, wall_a, wall_b, wall_c, slab_mat, grid, column,
    frame_mat, core, partition_mat, room_max, window_w, window_h, sill, window_gap, glass_mat, roof, roof_mat, parapet, shopfront, vault, props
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
            (s, _) => s,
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

/// Build the structure for a plan on terrain `t`.
pub fn generate(t: &Terrain, plan: &Plan) -> Structure {
    let p = plan.resolved();
    let ty = BUILDINGS[p.kind as usize % NB];
    let seed = p.seed as i32;
    let r = |k: i32| hash(seed, k, 4111);
    let (w, d) = (p.w.max(40), p.d.max(40));
    let (ox, oz, _, _, glo, fy) = site(t, &p);
    let mut b = B { p: Vec::new(), w, d, ox, oz, rot: p.rot };
    let wall = (ty.wall as i32).max(2);
    let slab = (ty.slab as i32).max(2);
    let storey = c(ty.storey).max(40);
    let floors = p.floors.clamp(1, 2000);
    let top = fy + floors * storey;
    let mats: Vec<u8> = [ty.wall_a, ty.wall_b, ty.wall_c].iter().map(|&m| m as u8).filter(|&m| m != 0).collect();
    let wall_mat = if mats.is_empty() { id::BRICK } else { mats[(r(1) * mats.len() as f32) as usize % mats.len()] };
    let (slab_mat, frame_mat, part_mat, glass, roof_mat) = (ty.slab_mat as u8, ty.frame_mat as u8, ty.partition_mat as u8, ty.glass_mat as u8, ty.roof_mat as u8);
    // ---- footprint: foundation from below the lowest ground up to the floor, so nothing floats on a slope
    b.bx([0, c(glo) - 8, 0], [w, fy, d], id::CONCRETE);
    // ---- shell
    b.bx([0, fy, 0], [w, top, d], wall_mat);
    b.bx([wall, fy, wall], [w - wall, top, d - wall], id::AIR);
    // ---- stair core in the middle (walls of the frame material), or a stair corner
    let core = if ty.core > 0.0 { c(ty.core).max(40) } else { 0 };
    let (cx0, cz0) = ((w - core) / 2, (d - core) / 2);
    let (cx1, cz1) = (cx0 + core, cz0 + core);
    // ---- rooms: the same plan on every floor, so each partition is one prim from bottom to top
    let mut cuts = Vec::new();
    let mut rooms = Vec::new();
    let max = c(ty.room_max).max(40);
    split(Rect { x0: wall, z0: wall, x1: w - wall, z1: d - wall }, max, seed, 0, &mut cuts, &mut rooms);
    const PT: i32 = 2;
    for &(axis, at, a0, a1) in &cuts {
        if axis == 0 {
            b.bx([at - PT, fy, a0], [at + PT, top, a1], part_mat);
        } else {
            b.bx([a0, fy, at - PT], [a1, top, at + PT], part_mat);
        }
    }
    // ---- shop and bank: the ground floor is one open room in front (the cuts start above it)
    let open_ground = ty.shopfront > 0.5 || ty.props as i32 == 2;
    if open_ground {
        let back = if ty.vault > 0.0 { d - wall - c(ty.vault) - 12 } else { d - wall - 60 };
        b.bx([wall, fy, wall], [w - wall, fy + storey, back.max(wall + 40)], id::AIR);
    }
    // ---- frame: columns on the grid (whole height), one prim each
    let grid = if ty.grid > 0.0 { c(ty.grid).max(16) } else { 0 };
    let col = (ty.column as i32).max(4);
    if grid > 0 {
        let mut x = grid;
        while x < w - grid / 2 {
            let mut z = grid;
            while z < d - grid / 2 {
                b.bx([x - col / 2, fy, z - col / 2], [x + col / 2, top, z + col / 2], frame_mat);
                z += grid;
            }
            x += grid;
        }
    }
    // ---- floors and ceilings
    for f in 1..=floors {
        let y = fy + f * storey;
        b.bx([wall, y - slab, wall], [w - wall, y, d - wall], slab_mat);
    }
    // ---- doors through every partition on every floor, windows on every facade
    let door_h = c(2.1);
    let door_w = c(0.95);
    for f in 0..floors {
        let fl = fy + f * storey;
        for (k, &(axis, at, a0, a1)) in cuts.iter().enumerate() {
            let span = a1 - a0 - door_w - 16;
            if span <= 0 {
                continue;
            }
            let s = a0 + 8 + (hash(seed, f * 97 + k as i32, 331) * span as f32) as i32;
            if axis == 0 {
                b.bx([at - PT, fl, s], [at + PT, fl + door_h, s + door_w], id::AIR);
            } else {
                b.bx([s, fl, at - PT], [s + door_w, fl + door_h, at + PT], id::AIR);
            }
        }
        let (wy0, wy1) = (fl + c(ty.sill), fl + c(ty.sill + ty.window_h));
        let ww_ = c(ty.window_w);
        let gap = c(ty.window_gap).max(ww_ + 8);
        let front_shop = f == 0 && ty.shopfront > 0.5;
        let along = |b: &mut B, len: i32, side: u8| {
            let n = ((len - 2 * wall - 16) / gap).max(0);
            for k in 0..n {
                let m = (len - n * gap) / 2 + k * gap + (gap - ww_) / 2;
                match side {
                    0 => b.bx([m, wy0, 0], [m + ww_, wy1, wall], glass),
                    1 => b.bx([m, wy0, d - wall], [m + ww_, wy1, d], glass),
                    2 => b.bx([0, wy0, m], [wall, wy1, m + ww_], glass),
                    _ => b.bx([w - wall, wy0, m], [w, wy1, m + ww_], glass),
                }
            }
        };
        if !front_shop {
            along(&mut b, w, 0);
        }
        along(&mut b, w, 1);
        along(&mut b, d, 2);
        along(&mut b, d, 3);
    }
    // ---- the core: walls through every floor, its floors kept (the flights stand on them), a door on each floor
    if core > 0 {
        b.bx([cx0, fy, cz0], [cx1, top, cz1], frame_mat);
        for f in 0..floors {
            let y = fy + f * storey;
            b.bx([cx0 + wall, y, cz0 + wall], [cx1 - wall, y + storey - slab, cz1 - wall], id::AIR);
        }
        for f in 0..floors {
            let y = fy + f * storey;
            b.bx([(cx0 + cx1 - door_w) / 2, y, cz0], [(cx0 + cx1 + door_w) / 2, y + door_h, cz0 + wall], id::AIR);
        }
    }
    // ---- stairs: in the core, or against the back wall of the first room; a flight per floor up to the next, each
    // in the other half so it lands where the next one starts
    let step_h = 4;
    let steps = storey / step_h;
    let (sx0, sz0, sx1, sz1) = if core > 0 {
        (cx0 + wall, cz0 + wall, cx1 - wall, cz1 - wall)
    } else {
        let r0 = rooms[0];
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
        if core == 0 {
            b.bx([sx0, y + storey - slab, sz0], [sx1, y + storey, sz1], id::AIR);
        } else {
            // the stairwell: the floor above is open over the flight but for its last metre (the landing, held up
            // by the flight's top steps)
            let land = 20.min(sx1 - sx0);
            let (x0, x1) = if flip { (sx0 + land, sx1) } else { (sx0, sx1 - land) };
            let (z0, z1) = if flip { (sz0 + half, sz1) } else { (sz0, sz0 + half) };
            b.bx([x0, y + storey - slab, z0], [x1, y + storey, z1], id::AIR);
        }
        for st in 0..steps {
            let (x0, x1) = if flip { (sx1 - (st + 1) * run, sx1 - st * run) } else { (sx0 + st * run, sx0 + (st + 1) * run) };
            let (z0, z1) = if flip { (sz0 + half, sz1) } else { (sz0, sz0 + half) };
            b.bx([x0, y, z0], [x1, y + (st + 1) * step_h, z1], frame_mat);
        }
    }
    // ---- vault (bank): thick steel room at the back of the ground floor, barred door, valuables inside
    if ty.vault > 0.0 {
        let v = c(ty.vault);
        let (vx0, vz1) = ((w - v) / 2, d - wall);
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
    // ---- ground floor openings: front door, shop window
    let dx = (w - door_w * 2) / 2;
    if ty.shopfront > 0.5 {
        let m = wall + 8;
        b.bx([m, fy + 6, 0], [w - m, fy + c(2.8), wall], glass);
        b.bx([dx, fy, 0], [dx + door_w * 2, fy + door_h + 4, wall], id::AIR);
    } else {
        // a bank's double door in the middle; a house's door anywhere along the front (by seed)
        let bank = ty.props as i32 == 2;
        let dw = if bank { door_w * 2 } else { door_w };
        let dx = if bank { dx } else { wall + 20 + (r(3) * (w - 2 * wall - 40 - dw).max(1) as f32) as i32 };
        b.bx([dx, fy, 0], [dx + dw, fy + door_h, wall], id::AIR);
    }
    // ---- props
    let fl = fy;
    match ty.props as i32 {
        1 => {
            // counter by the door, shelves along the side walls
            b.bx([wall + 10, fl, 30], [wall + 22, fl + 18, 30 + c(2.4)], id::DARK_WOOD);
            let mut z = 60;
            while z + 50 < d - wall - 60 {
                b.bx([w - wall - 10, fl, z], [w - wall, fl + 36, z + 40], id::WOOD);
                z += 56;
            }
        }
        2 => {
            // marble counter across the lobby
            let z = (d / 2).min(d - wall - c(ty.vault) - 30);
            b.bx([wall + 30, fl, z], [w - wall - 30, fl + 22, z + 10], id::MARBLE);
        }
        3 => {
            // a table in the biggest room on each floor
            let big = rooms.iter().max_by_key(|r| (r.x1 - r.x0) * (r.z1 - r.z0)).copied();
            if let Some(rm) = big {
                for f in 0..floors {
                    let y = fy + f * storey;
                    let (mx, mz) = ((rm.x0 + rm.x1) / 2, (rm.z0 + rm.z1) / 2);
                    b.bx([mx - 12, y + 14, mz - 8], [mx + 12, y + 16, mz + 8], id::WOOD);
                    b.bx([mx - 2, y, mz - 2], [mx + 2, y + 14, mz + 2], id::WOOD);
                }
            }
        }
        _ => {}
    }
    // ---- roof
    if ty.roof > 0.5 {
        // gable: ridge along the longer side, 45°, on the walls, a ridge wall under it
        b.bx([wall, top, wall], [w - wall, top + slab, d - wall], slab_mat);
        let tall = 2000;
        let (zm, xm) = (d / 2, w / 2);
        if w >= d {
            b.add([0, top, -2], [w, top + tall, d + 2], Shape::GableX, roof_mat);
            b.add([wall, top + slab, 2 * wall], [w - wall, top + tall, d - 2 * wall], Shape::GableX, id::AIR);
            b.bx([wall, top + slab, zm - 1], [w - wall, top + (d + 5) / 2 - 1, zm + 1], id::WOOD);
        } else {
            b.add([-2, top, 0], [w + 2, top + tall, d], Shape::GableZ, roof_mat);
            b.add([2 * wall, top + slab, wall], [w - 2 * wall, top + tall, d - wall], Shape::GableZ, id::AIR);
            b.bx([xm - 1, top + slab, wall], [xm + 1, top + (w + 5) / 2 - 1, d - wall], id::WOOD);
        }
    } else {
        b.bx([0, top, 0], [w, top + slab, d], roof_mat);
        let pa = c(ty.parapet);
        if pa > 0 {
            b.bx([0, top + slab, 0], [w, top + slab + pa, d], wall_mat);
            b.bx([wall, top + slab, wall], [w - wall, top + slab + pa, d - wall], id::AIR);
        }
    }
    let mut s = Structure::new(ty.name, b.p);
    if ty.roof > 0.5 {
        s.hi[1] = top + slab + w.max(d) / 2 + 8;
    }
    s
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
