//! "Outskirts" big-world sandbox (ENGINE-SPEC `[bigworld]`): ~2 × 2 km of procedural terrain with a village, roads,
//! a river and a quarry.
//!
//! Since WORLD-REWORK S1b there is no active window: the `World` is the whole map, paged. Untouched cells are
//! generated from the terrain and its structures on read, edited ones live in the world's pages and are written
//! through to the `Store` every frame (the near mesher and far LOD read it on their workers). Every system runs on
//! global cells and global metres wherever something happens; what is resident is a memory question only.

use crate::game::Game;
use crate::math::{v3, V3};
use crate::sheet::Sheets;
use crate::stability::Stability;
use crate::store::Store;
use crate::terrain::{Terrain, TerrainDesc};
use crate::world::{CS, NX, NZ, VS};

/// Where the Outskirts start puts the player (global metres): the town pad by the main road.
pub const START: (f32, f32) = (705.0, 912.0);
/// Ground kept under a view volume's floor (cells), see `window_origin`.
pub const FLOOR_CELLS: i32 = 32;

pub struct Outskirts {
    pub store: Store,
    /// Debug: kept for the free camera (`hold` had the window stay put; nothing moves now).
    pub hold: bool,
}

impl Outskirts {
    /// Global metres of a point (positions are global: kept for callers that still convert).
    pub fn to_global(&self, p: V3) -> V3 {
        p
    }
    /// Kept for callers that still convert: the world frame is global, so this is zero.
    pub fn origin_m(&self) -> V3 {
        v3(0.0, 0.0, 0.0)
    }
}

/// A view volume origin (the renderer's GI, fog and reflection volumes, `NX × NY × NZ` cells) that centres it on a
/// global point (feet), aligned to render chunks.
pub fn window_origin(g: V3) -> (i32, i32, i32) {
    let al = |v: f32| (v / CS as f32).floor() as i32 * CS;
    let ox = al(g.x / VS - NX as f32 * 0.5);
    let oz = al(g.z / VS - NZ as f32 * 0.5);
    let oy = al(g.y / VS - FLOOR_CELLS as f32).max(crate::world::Y_MIN);
    (ox, oy, oz)
}

impl Game {
    /// The Outskirts sandbox, the player on the town pad.
    pub fn new_outskirts(seed: u64) -> Game {
        let store = Store::new(Terrain::new(TerrainDesc::outskirts()));
        let world = store.world_for();
        let gy = store.terrain.height(START.0, START.1);
        let feet = v3(START.0, gy, START.1);
        let mut g = Game::blank(seed, world, Sheets::default(), Vec::new(), Stability::new());
        g.cols.terrain = Some(store.terrain.clone());
        g.outskirts = Some(Box::new(Outskirts { store, hold: false }));
        g.gas.bounded = false;
        // the test plaza (a 25-floor tower, a shop, a bank, a house): edit-mode buildings, part of the generator
        crate::buildings::place_plaza(&mut g);
        g.scar_boxes.clear();
        g.pl.p = g.top_of_column(feet);
        g.pl.yaw = std::f32::consts::PI * 0.75;
        g.inv.add(crate::interact::item::CROWBAR);
        g.refresh_hand();
        g.update_camera(0.0);
        g.world.clear_edits();
        g
    }

    /// The point on top of the highest solid cell in `p`'s column, searching down from 60 m above it.
    pub fn top_of_column(&self, p: V3) -> V3 {
        let (x, z) = ((p.x / VS).floor() as i32, (p.z / VS).floor() as i32);
        let y0 = ((p.y + 60.0) / VS).floor() as i32;
        let top = (self.world.floor()..y0.max(self.world.floor() + 1)).rev().find(|&y| self.world.solid(x, y, z)).map_or(self.world.floor(), |y| y + 1);
        v3(p.x, top as f32 * VS, p.z)
    }

    /// Corner (m) of the view volume around the player (the renderer's GI, fog and smoke volumes): the test room's
    /// origin, or `window_origin` of the feet in a big world.
    pub fn view_origin_m(&self) -> V3 {
        if self.outskirts.is_none() {
            return v3(0.0, 0.0, 0.0);
        }
        let o = window_origin(self.pl.p);
        v3(o.0 as f32 * VS, o.1 as f32 * VS, o.2 as f32 * VS)
    }

    /// Kept for callers of the old window: there is nothing to move.
    pub fn move_window(&mut self, _n: (i32, i32, i32)) {}
}
