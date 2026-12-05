//! "Outskirts" big-world sandbox (ENGINE-SPEC `[bigworld]`): the dense `World` is an active window over a sparse
//! `Store` of procedural terrain, and it follows the player.
//!
//! The window keeps its size (`NX × NY × NZ` cells); its cell (0, 0, 0) sits at global cell `origin`. Everything in
//! `Game` stays in window-local metres, so no sim code knows about the big world. When the player drifts more than
//! `RECENTRE` m from the window centre (or the ground under them leaves the window's height band), the window moves:
//! edited chunks are saved to the store, the window is refilled at the new origin and `Game::shift` moves what lives
//! in it by the same amount.
//!
//! A move shifts the dense arrays in place and generates only the newly exposed slabs (in parallel); heat, fire,
//! cast cells and wear are re-keyed with them. Still dropped on a move (first version): gas, moisture, smoke,
//! fluids, particles, people; the app rebuilds meshes/GI for the whole window. Region LOD (`[simlod]`) comes next.

use crate::game::Game;
use crate::math::{v3, V3};
use crate::sheet::Sheets;
use crate::stability::{Region, Stability};
use crate::store::Store;
use crate::terrain::{Terrain, TerrainDesc};
use crate::world::{World, CS, NX, NY, NZ, VS};

/// Horizontal drift (m) from the window centre that moves the window.
pub const RECENTRE: f32 = 5.0;
/// Ground kept under the player's feet inside the window (cells): the window floor sits this far below the feet,
/// rounded down to a render chunk.
pub const FLOOR_CELLS: i32 = 20;
/// The feet may sit this many metres above the window floor before it moves (low and high).
pub const FEET_BAND: (f32, f32) = (0.5, 2.2);
/// Where the Outskirts start puts the player (global metres): the town pad by the main road.
pub const START: (f32, f32) = (705.0, 912.0);

pub struct Outskirts {
    pub store: Store,
    /// Global cell of window cell (0, 0, 0).
    pub origin: (i32, i32, i32),
    /// Window moves so far (the app reloads its meshes when this changes) and how long the last one took (ms).
    pub moves: u32,
    pub move_ms: f32,
    /// Debug: the window stays where it is (free camera views from above).
    pub hold: bool,
    /// Bodies, items, lamps, people and fluid that left the window (global metres), restored when it returns. They
    /// are frozen while parked (region LOD will let some of them keep going).
    pub parked: Parked,
}

impl Outskirts {
    /// Global metres of a window-local point.
    pub fn to_global(&self, p: V3) -> V3 {
        p + self.origin_m()
    }
    pub fn origin_m(&self) -> V3 {
        v3(self.origin.0 as f32 * VS, self.origin.1 as f32 * VS, self.origin.2 as f32 * VS)
    }
}

impl Outskirts {
    fn park(&mut self, p: Parked) {
        self.parked.bodies.extend(p.bodies);
        self.parked.items.extend(p.items);
        self.parked.lamps.extend(p.lamps);
        self.parked.chars.extend(p.chars);
        self.parked.drops.extend(p.drops);
    }
}

/// The window origin that centres the window on a global point (feet), aligned to render chunks.
pub fn window_origin(g: V3) -> (i32, i32, i32) {
    let al = |v: f32| (v / CS as f32).floor() as i32 * CS;
    let ox = al(g.x / VS - NX as f32 * 0.5);
    let oz = al(g.z / VS - NZ as f32 * 0.5);
    let oy = al(g.y / VS - FLOOR_CELLS as f32);
    (ox, oy, oz)
}

impl Game {
    /// The Outskirts sandbox: ~2 × 2 km of procedural terrain, the window over the town pad.
    pub fn new_outskirts(seed: u64) -> Game {
        let store = Store::new(Terrain::new(TerrainDesc::outskirts()));
        let gy = store.terrain.height(START.0, START.1);
        let feet = v3(START.0, gy, START.1);
        let o = window_origin(feet);
        let mut world = World::new();
        store.load_window(&mut world, o);
        let mut stab = Stability::new();
        let loose = stab.run(&world, Region::whole());
        debug_assert!(loose.is_empty(), "terrain rests on the window floor");
        world.take_dirty();
        world.mark_all_dirty();
        world.clear_edits();
        world.stab_boxes.clear();
        let mut g = Game::blank(seed, world, Sheets::default(), Vec::new(), stab);
        g.outskirts = Some(Box::new(Outskirts { store, origin: o, moves: 0, move_ms: 0.0, hold: false, parked: Parked::default() }));
        let om = g.outskirts.as_ref().unwrap().origin_m();
        g.pl.p = g.top_of_column(feet - om);
        g.pl.yaw = std::f32::consts::PI * 0.75;
        g.inv.add(crate::interact::item::CROWBAR);
        g.refresh_hand();
        g.update_camera(0.0);
        g.world.clear_edits();
        g
    }

    /// Window-local point on top of the ground at `p`'s column (the highest solid cell in the window).
    pub fn top_of_column(&self, p: V3) -> V3 {
        let (x, z) = ((p.x / VS).floor() as i32, (p.z / VS).floor() as i32);
        let top = (0..NY).rev().find(|&y| self.world.solid(x, y, z)).map_or(0, |y| y + 1);
        v3(p.x, top as f32 * VS, p.z)
    }

    /// Move the window if the player drifted too far (called each step). Returns true when it moved.
    pub fn stream_window(&mut self) -> bool {
        let Some(os) = self.outskirts.as_ref() else { return false };
        if os.hold {
            return false;
        }
        let o = os.origin;
        let p = self.pl.p;
        let (cx, cz) = (NX as f32 * VS * 0.5, NZ as f32 * VS * 0.5);
        let far = (p.x - cx).abs() > RECENTRE || (p.z - cz).abs() > RECENTRE;
        let feet = p.y;
        let off_band = feet < FEET_BAND.0 || feet > FEET_BAND.1;
        if !far && !off_band {
            return false;
        }
        let g = os.to_global(p);
        let mut n = window_origin(g);
        if !far {
            n.0 = o.0;
            n.2 = o.2;
        }
        if !off_band {
            n.1 = o.1;
        }
        if n == o {
            return false;
        }
        self.move_window(n);
        true
    }

    /// Save the window, move it to global cell origin `n` and shift everything in it. A move within reach of the
    /// old window shifts the cells in place and generates only the new slabs; a jump far away reloads it whole.
    pub fn move_window(&mut self, n: (i32, i32, i32)) {
        let t0 = std::time::Instant::now();
        self.release();
        let mut os = self.outskirts.take().expect("outskirts");
        let o = os.origin;
        let d = (n.0 - o.0, n.1 - o.1, n.2 - o.2);
        os.store.save_window(&mut self.world, o);
        if os.store.shift_window(&mut self.world, o, n) {
            self.stab.shift(d);
            if d.1 != 0 {
                self.stab.run(&self.world, Region::whole());
            } else {
                // the new slabs, grown by the reach of any support path
                let (x0, x1) = if d.0 > 0 { (NX - d.0, NX - 1) } else { (0, -d.0 - 1) };
                let (z0, z1) = if d.2 > 0 { (NZ - d.2, NZ - 1) } else { (0, -d.2 - 1) };
                if d.0 != 0 {
                    self.stab.run(&self.world, Region::around(x0, x1, 0, NZ - 1));
                }
                if d.2 != 0 {
                    self.stab.run(&self.world, Region::around(0, NX - 1, z0, z1));
                }
            }
            self.shift_cell_maps(d);
        } else {
            os.store.load_window(&mut self.world, n);
            self.stab = Stability::new();
            self.stab.run(&self.world, Region::whole());
            self.heat.clear();
            self.fires.clear();
            self.cast.clear();
            self.wear.clear();
        }
        self.world.stab_boxes.clear();
        os.origin = n;
        os.moves += 1;
        let dm = v3(-d.0 as f32 * VS, -d.1 as f32 * VS, -d.2 as f32 * VS);
        let mut gone = self.shift(dm);
        // park what left (global metres), bring back what the window covers again
        let om = os.origin_m();
        gone.offset(om);
        os.park(gone);
        self.unpark(&mut os);
        os.move_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.outskirts = Some(os);
    }

    /// Bring parked things whose position the window now covers back into it.
    fn unpark(&mut self, os: &mut Outskirts) {
        let om = os.origin_m();
        let (wx, wz) = (NX as f32 * VS, NZ as f32 * VS);
        let lo = v3(om.x + 0.3, om.y - 1.0, om.z + 0.3);
        let hi = v3(om.x + wx - 0.3, om.y + NY as f32 * VS + 4.0, om.z + wz - 0.3);
        let inside = |p: V3| p.x > lo.x && p.y > lo.y && p.z > lo.z && p.x < hi.x && p.y < hi.y && p.z < hi.z;
        let pk = &mut os.parked;
        let mut back = Parked::default();
        let (a, b): (Vec<_>, Vec<_>) = std::mem::take(&mut pk.bodies).into_iter().partition(|x| inside(x.pos));
        back.bodies = a;
        pk.bodies = b;
        let (a, b): (Vec<_>, Vec<_>) = std::mem::take(&mut pk.items).into_iter().partition(|x| inside(x.p));
        back.items = a;
        pk.items = b;
        let (a, b): (Vec<_>, Vec<_>) = std::mem::take(&mut pk.lamps).into_iter().partition(|x| inside(x.pos));
        back.lamps = a;
        pk.lamps = b;
        let (a, b): (Vec<_>, Vec<_>) = std::mem::take(&mut pk.chars).into_iter().partition(|x| inside(x.pos));
        back.chars = a;
        pk.chars = b;
        let (a, b): (Vec<_>, Vec<_>) = std::mem::take(&mut pk.drops).into_iter().partition(|x| inside(x.p));
        back.drops = a;
        pk.drops = b;
        back.offset(-om);
        for mut bd in back.bodies {
            bd.sleep = false;
            bd.rest = 0;
            self.bodies.push(bd);
        }
        self.items.extend(back.items);
        self.lamps.extend(back.lamps);
        self.chars.extend(back.chars);
        for dr in &back.drops {
            self.water.put(dr);
        }
    }

    /// Re-key the per-cell maps (heat, fire, cast cells, wear) after the window moved by `d` cells; entries that
    /// left the window are dropped.
    fn shift_cell_maps(&mut self, d: (i32, i32, i32)) {
        use crate::world::{idx, in_bounds, xyz};
        let re = |i: usize| -> Option<usize> {
            let (x, y, z) = xyz(i);
            let (a, b, c) = (x - d.0, y - d.1, z - d.2);
            in_bounds(a, b, c).then(|| idx(a, b, c))
        };
        self.heat = std::mem::take(&mut self.heat).into_iter().filter_map(|(i, v)| re(i).map(|j| (j, v))).collect();
        self.fires = std::mem::take(&mut self.fires).into_iter().filter_map(|(i, v)| re(i).map(|j| (j, v))).collect();
        self.cast = std::mem::take(&mut self.cast).into_iter().filter_map(|(i, v)| re(i).map(|j| (j, v))).collect();
        self.wear = std::mem::take(&mut self.wear).into_iter().filter_map(|(i, v)| re(i).map(|j| (j, v))).collect();
    }

    /// Move everything that lives in the window by `d` metres (the window moved by `-d`). What leaves the window
    /// is handed back (to be parked in the store); cosmetic particles that leave are simply dropped.
    pub fn shift(&mut self, d: V3) -> Parked {
        let (wx, wy, wz) = (NX as f32 * VS, NY as f32 * VS, NZ as f32 * VS);
        let inside = move |p: V3| p.x >= 0.0 && p.z >= 0.0 && p.x < wx && p.z < wz && p.y > -1.0 && p.y < wy + 4.0;
        let mut out = Parked::default();
        self.pl.p += d;
        for b in &mut self.bodies {
            b.pos += d;
            b.sleep = false;
            b.rest = 0;
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.bodies).into_iter().partition(|b| inside(b.pos));
        self.bodies = keep;
        out.bodies = gone;
        for it in &mut self.items {
            it.p += d;
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items).into_iter().partition(|it| inside(it.p));
        self.items = keep;
        out.items = gone;
        for l in &mut self.lamps {
            l.pos += d;
            l.end += d;
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.lamps).into_iter().partition(|l| inside(l.pos));
        self.lamps = keep;
        out.lamps = gone;
        for c in &mut self.chars {
            c.shift(d);
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.chars).into_iter().partition(|c| inside(c.pos));
        self.chars = keep;
        out.chars = gone;
        out.drops = self.water.shift(d, inside);
        for f in &mut self.fogs {
            f.lo += d;
            f.hi += d;
        }
        for b in &mut self.bombs {
            b.p += d;
        }
        self.bombs.retain(|b| inside(b.p));
        for c in &mut self.charges {
            c.wp += d;
        }
        for t in &mut self.taps {
            t.p += d;
        }
        // cosmetic: moved, and dropped once they leave (they fade anyway)
        self.smoke.shift(d);
        self.fx.chunks.shift(d);
        self.fx.glow.shift(d);
        self.blood.shift(d);
        for f in &mut self.debug_fires {
            f.0 += d;
        }
        for f in &mut self.fire_lights {
            f.0 += d;
        }
        self.tracers.clear();
        self.carry_prev.clear();
        self.last_boom = None;
        self.lay_spot = None;
        // grids that are not re-keyed yet: gas, moisture, reactions, radiation, electricity, soft things
        self.gas = Default::default();
        self.moist = Default::default();
        self.reacting = Default::default();
        self.rad = Default::default();
        self.elec = Default::default();
        self.softs = Default::default();
        self.update_camera(0.0);
        out
    }
}

/// Things that left the window, kept (global metres) until the window covers them again.
#[derive(Default)]
pub struct Parked {
    pub bodies: Vec<crate::bodies::Body>,
    pub items: Vec<crate::interact::WorldItem>,
    pub lamps: Vec<crate::sandbox::Lamp>,
    pub chars: Vec<crate::character::Character>,
    pub drops: Vec<crate::fluids::Drop>,
}

impl Parked {
    /// Move everything by `d` metres (window-local ↔ global).
    pub fn offset(&mut self, d: V3) {
        self.bodies.iter_mut().for_each(|b| b.pos += d);
        self.items.iter_mut().for_each(|i| i.p += d);
        for l in &mut self.lamps {
            l.pos += d;
            l.end += d;
        }
        self.chars.iter_mut().for_each(|c| c.shift(d));
        self.drops.iter_mut().for_each(|p| p.p += d);
    }
    pub fn len(&self) -> usize {
        self.bodies.len() + self.items.len() + self.lamps.len() + self.chars.len() + self.drops.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
