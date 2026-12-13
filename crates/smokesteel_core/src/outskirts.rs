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
//! cast cells, wear, moisture and the gas grid are re-keyed with them. What leaves goes on in the far layers
//! (`coarse.rs` fire, `farsim.rs` heat/gas/fluids, `collapse.rs`); bodies, items, lamps and people are parked.
//! Still dropped on a move: reactions, radiation, electricity, soft things.

use crate::game::Game;
use crate::math::{v3, V3};
use crate::sheet::Sheets;
use crate::stability::{Region, Stability};
use crate::store::{Prepared, Store};
use crate::terrain::{Terrain, TerrainDesc};
use crate::world::{World, CS, NX, NY, NZ, VS};

/// Horizontal drift (m) from the window centre that starts preparing a move (the move lands a few frames later).
pub const RECENTRE: f32 = 3.0;
/// Ground kept under the player's feet inside the window (cells): the window floor sits this far below the feet,
/// rounded down to a render chunk.
pub const FLOOR_CELLS: i32 = 32;
/// The feet may sit this many metres above the window floor before it moves (low and high): dig down and the
/// window follows, so there is always ground under a hole.
pub const FEET_BAND: (f32, f32) = (0.9, 3.0);
/// Window layers copied per step while a move is prepared (all 80 in 10 steps, ~1 ms each).
const COPY_LAYERS: i32 = 8;

/// A window move in progress (ENGINE-SPEC `[bigworld]` streaming): a worker thread generates the new slabs while
/// the main thread copies the shared cells, shifted, into spare arrays a few layers per step. When both are done the
/// arrays are swapped in one step; chunks edited meanwhile are copied again first. The frame never waits.
pub struct Transition {
    pub to: (i32, i32, i32),
    from: (i32, i32, i32),
    d: (i32, i32, i32),
    whole: bool,
    next: [Vec<u8>; 5],
    next_dist: Vec<u8>,
    layer: i32,
    rx: std::sync::mpsc::Receiver<Prepared>,
    prep: Option<Prepared>,
    /// Support for the new slabs, computed on a worker over the finished copy: (material, support costs, solver).
    stab_rx: Option<std::sync::mpsc::Receiver<(Vec<u8>, Stability)>>,
    stab_done: bool,
    /// Slab layers written into the copy so far (a few per step, like the copy).
    slab_l: i32,
    started: std::time::Instant,
}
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
    /// Bodies, items, lamps, people and fluid that left the window (global metres), restored when it returns. Parked
    /// bodies and items still fall onto the stored world, and burning bodies burn on (`sim_parked`).
    pub parked: Parked,
    /// The move being prepared, if any, and the arrays the last move freed (reused by the next).
    pub transition: Option<Box<Transition>>,
    spare: Option<([Vec<u8>; 5], Vec<u8>)>,
    /// A second support solver for the worker (its scratch is window-sized, so it is kept).
    stab2: Option<Stability>,
    /// Parked bodies that burnt while away (refreshed when they come back).
    burnt: std::collections::HashSet<u32>,
    /// The coarse fire outside the window (`coarse.rs`, ENGINE-SPEC `[simlod]`).
    pub coarse: crate::coarse::Coarse,
    /// Far heat, gas and fluids (`farsim.rs`).
    pub far: crate::farsim::FarSim,
    /// Collapse checks for stored edits outside the window (`collapse.rs`).
    pub collapse: crate::collapse::Collapse,
    /// Last move: ms from start to swap (worker + copies, spread over frames) and ms of the swap step itself.
    pub prep_ms: f32,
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
        g.outskirts = Some(Box::new(Outskirts { store, origin: o, moves: 0, move_ms: 0.0, hold: false, parked: Parked::default(), transition: None, spare: None, stab2: None, prep_ms: 0.0, coarse: Default::default(), far: Default::default(), collapse: Default::default(), burnt: Default::default() }));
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

    /// Stream the window with the player (called each step): start preparing a move when they drift too far, and
    /// advance one in progress. Returns true on the step the window moved.
    pub fn stream_window(&mut self) -> bool {
        let Some(os) = self.outskirts.as_ref() else { return false };
        if os.transition.is_some() {
            return self.advance_window(false);
        }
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
        self.begin_move(n);
        false
    }

    /// Move the window to global cell origin `n` now (jumps, tests, debug): the same work as a streamed move, run
    /// to the end in this call.
    pub fn move_window(&mut self, n: (i32, i32, i32)) {
        if self.outskirts.as_ref().is_some_and(|os| os.transition.is_some()) {
            while !self.advance_window(true) {}
        }
        if self.outskirts.as_ref().is_some_and(|os| os.origin == n) {
            return;
        }
        self.begin_move(n);
        while !self.advance_window(true) {}
    }

    /// Start preparing a move to origin `n`: the worker generates the new slabs; the shared cells are copied over
    /// the next steps.
    fn begin_move(&mut self, n: (i32, i32, i32)) {
        let os = self.outskirts.as_mut().expect("outskirts");
        let o = os.origin;
        let d = (n.0 - o.0, n.1 - o.1, n.2 - o.2);
        let whole = d.0.abs() >= NX || d.1.abs() >= NY || d.2.abs() >= NZ;
        let job = os.store.prepare(o, n, whole);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("smokesteel-stream".into())
            .spawn(move || {
                let _ = tx.send(job());
            })
            .expect("spawn stream worker");
        let (next, next_dist) = os.spare.take().unwrap_or_else(|| (std::array::from_fn(|_| vec![0u8; crate::world::N]), vec![255u8; crate::world::N]));
        os.transition = Some(Box::new(Transition { to: n, from: o, d, whole, next, next_dist, layer: if whole { NY } else { 0 }, rx, prep: None, stab_rx: None, stab_done: false, slab_l: 0, started: std::time::Instant::now() }));
        self.world.start_tracking();
        self.stab.log = Some(Vec::new());
    }

    /// One step of the move in progress: copy a few more layers, pick up the worker's slabs, swap when both are
    /// done. `block` waits for the worker and copies everything at once. Returns true when the window moved.
    fn advance_window(&mut self, block: bool) -> bool {
        let mut os = self.outskirts.take().expect("outskirts");
        let t = os.transition.as_mut().expect("transition");
        if t.layer < NY {
            let l1 = if block { NY } else { (t.layer + COPY_LAYERS).min(NY) };
            let d = t.d;
            let arrs = self.world.cell_arrays();
            for (k, a) in arrs.into_iter().enumerate() {
                crate::world::copy_shifted(a, &mut t.next[k], d, t.layer..l1);
            }
            crate::world::copy_shifted(&self.stab.dist, &mut t.next_dist, d, t.layer..l1);
            t.layer = l1;
        }
        if t.prep.is_none() {
            t.prep = if block { t.rx.recv().ok() } else { t.rx.try_recv().ok() };
            if block && t.prep.is_none() {
                panic!("window stream worker died");
            }
        }
        // write the new slabs into the copy a few layers per step (the copy never writes those cells)
        let slab_h = t.prep.as_ref().map_or(0, |p| p.slabs.iter().map(|s| s.hi.1 - s.lo.1).max().unwrap_or(0));
        if let Some(prep) = &t.prep {
            if t.slab_l < slab_h {
                let l1 = if block { slab_h } else { t.slab_l + COPY_LAYERS };
                let [m, sh, cr, bu, ow] = &mut t.next;
                for sl in &prep.slabs {
                    sl.write_layers(m, sh, &mut [cr, bu, ow], t.slab_l, l1);
                }
                t.slab_l = l1.min(slab_h);
            }
        }
        // copy and slabs done: support for the new cells on a worker, over the copy (nothing else touches it now)
        if t.layer >= NY && t.prep.is_some() && t.slab_l >= slab_h && t.stab_rx.is_none() && !t.stab_done {
            let d = t.d;
            let m = crate::material::MAX_SPAN as i32 + 2;
            let regions: Vec<Region> = if t.whole || d.1 != 0 {
                vec![Region::whole()]
            } else {
                let mut v = Vec::new();
                if d.0 > 0 {
                    v.push(Region { x0: NX - d.0 - m, x1: NX - 1, z0: 0, z1: NZ - 1 });
                } else if d.0 < 0 {
                    v.push(Region { x0: 0, x1: -d.0 - 1 + m, z0: 0, z1: NZ - 1 });
                }
                if d.2 > 0 {
                    v.push(Region { x0: 0, x1: NX - 1, z0: NZ - d.2 - m, z1: NZ - 1 });
                } else if d.2 < 0 {
                    v.push(Region { x0: 0, x1: NX - 1, z0: 0, z1: -d.2 - 1 + m });
                }
                v
            };
            let mat = std::mem::take(&mut t.next[0]);
            // the floor row the new window will have
            let mut floor = crate::world::shift_floor(&self.world.floor, d);
            if let Some(p) = &t.prep {
                p.write_floor(&mut floor);
            }
            let mut st = os.stab2.take().unwrap_or_default();
            st.dist = std::mem::take(&mut t.next_dist);
            st.log = None;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("smokesteel-support".into())
                .spawn(move || {
                    for r in regions {
                        st.run_mat(&mat, &floor, r, false);
                    }
                    let _ = tx.send((mat, st));
                })
                .expect("spawn support worker");
            t.stab_rx = Some(rx);
        }
        if let Some(rx) = &t.stab_rx {
            let got = if block { rx.recv().ok() } else { rx.try_recv().ok() };
            if let Some((mat, mut st)) = got {
                t.next[0] = mat;
                t.next_dist = std::mem::take(&mut st.dist);
                os.stab2 = Some(st);
                t.stab_rx = None;
                t.stab_done = true;
            } else if block {
                panic!("support worker died");
            }
        }
        let ready = t.stab_done;
        if ready {
            let t = os.transition.take().expect("transition");
            self.finish_move(&mut os, *t);
        }
        self.outskirts = Some(os);
        ready
    }

    /// Swap in a prepared move: copy what changed meanwhile, swap the arrays, then shift support, maps and
    /// everything that lives in the window.
    fn finish_move(&mut self, os: &mut Outskirts, mut t: Transition) {
        let t0 = std::time::Instant::now();
        self.release();
        os.store.save_window(&mut self.world, t.from);
        let d = t.d;
        let prep = t.prep.take().expect("prepared");
        let touched = self.world.take_touched();
        let log = self.stab.log.take().unwrap_or_default();
        if !t.whole {
            // chunks edited while the copy ran (all of them if something refilled the window)
            match touched {
                Some(list) => {
                    let arrs = self.world.cell_arrays();
                    for (k, a) in arrs.into_iter().enumerate() {
                        for &ci in &list {
                            crate::world::copy_chunk_shifted(a, &mut t.next[k], d, ci);
                        }
                    }
                }
                None => {
                    let arrs = self.world.cell_arrays();
                    for (k, a) in arrs.into_iter().enumerate() {
                        crate::world::copy_shifted(a, &mut t.next[k], d, 0..NY);
                    }
                }
            }
            // support regions recomputed meanwhile
            for r in &log {
                for y in 0..NY {
                    for z in r.z0.max(0)..=r.z1.min(NZ - 1) {
                        let (nz, ny) = (z - d.2, y - d.1);
                        if nz < 0 || nz >= NZ || ny < 0 || ny >= NY {
                            continue;
                        }
                        for x in r.x0.max(0)..=r.x1.min(NX - 1) {
                            let nx = x - d.0;
                            if nx >= 0 && nx < NX {
                                t.next_dist[crate::world::idx(nx, ny, nz)] = self.stab.dist[crate::world::idx(x, y, z)];
                            }
                        }
                    }
                }
            }
        }
        for (a, b) in self.world.cell_arrays().into_iter().zip(t.next.iter_mut()) {
            std::mem::swap(a, b);
        }
        std::mem::swap(&mut self.stab.dist, &mut t.next_dist);
        self.world.shifted(d);
        if t.whole {
            self.world.mark_all_dirty();
        }
        prep.write_floor(&mut self.world.floor);
        self.world.shade_origin = t.to;
        self.world.clear_edits();
        // fires leaving the window go on in the coarse layer; heat and gas in the far layers
        crate::coarse::down_convert(&self.fires, d, t.from, os);
        self.far_down(os, t.from, d);
        // support for the new cells was computed on the worker (the regions edited meanwhile were copied above)
        if t.whole {
            self.heat.clear();
            self.fires.clear();
            self.cast.clear();
            self.wear.clear();
            self.moist.wet.clear();
        } else {
            self.shift_cell_maps(d);
        }
        os.spare = Some((t.next, t.next_dist));
        os.origin = t.to;
        os.store.apply_marks(&mut self.world, os.origin);
        os.moves += 1;
        let dm = v3(-d.0 as f32 * VS, -d.1 as f32 * VS, -d.2 as f32 * VS);
        let mut gone = self.shift(dm);
        // park what left (global metres), bring back what the window covers again
        let om = os.origin_m();
        gone.offset(om);
        // runny fluid becomes far puddles; the rest is parked
        let drops = std::mem::take(&mut gone.drops);
        for dr in drops {
            if let Some(dr) = os.far.take_drop(&os.store, dr) {
                gone.drops.push(dr);
            }
        }
        os.park(gone);
        self.unpark(os);
        self.up_convert(os);
        self.far_up(os);
        os.move_ms = t0.elapsed().as_secs_f32() * 1000.0;
        os.prep_ms = t.started.elapsed().as_secs_f32() * 1000.0;
    }

    /// Park the bodies that left the window and settled there, or went far from it (each step; cheap).
    pub fn park_strays(&mut self) {
        let Some(os) = self.outskirts.as_mut() else { return };
        let held = self.held.as_ref().map(|h| h.body);
        if !self.bodies.iter().any(|b| Some(b.id) != held && stray(b)) {
            return;
        }
        let (keep, mut gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.bodies).into_iter().partition(|b| Some(b.id) == held || !stray(b));
        self.bodies = keep;
        let om = os.origin_m();
        for b in &mut gone {
            b.pos += om;
        }
        os.parked.bodies.extend(gone);
    }

    /// Bring parked things whose position the window now covers back into it.
    /// Things parked outside the window still fall (ENGINE-SPEC `[simlod]`, plausible not exact): a parked body or
    /// item that is not resting drops under gravity onto the stored world (edits included) below its lowest point,
    /// then rests until it comes back into the window, where full physics takes over.
    pub fn sim_parked(&mut self, dt: f32) {
        let Some(os) = self.outskirts.as_mut() else { return };
        let (store, pk, burnt) = (&os.store, &mut os.parked, &mut os.burnt);
        // top of the first solid cell at or below `y` (global m) within `down` m, in the column at (x, z)
        let ground = |x: f32, y: f32, z: f32, down: f32| -> Option<f32> {
            let (cx, cz) = ((x / VS).floor() as i32, (z / VS).floor() as i32);
            let y0 = (y / VS).floor() as i32;
            let n = (down / VS).ceil() as i32 + 1;
            (0..n).map(|k| y0 - k).find(|&cy| store.cell(cx, cy, cz) != 0).map(|cy| (cy + 1) as f32 * VS)
        };
        const G: f32 = 9.81;
        for b in &mut pk.bodies {
            if b.sleep {
                continue;
            }
            let low = b.samp.iter().map(|s| b.q.rot(*s).y).fold(0.0f32, f32::min).min(-VS);
            b.v.y = (b.v.y - G * dt).max(-55.0);
            b.v.x *= 0.98;
            b.v.z *= 0.98;
            let step = b.v * dt;
            let bottom = b.pos.y + low;
            match ground(b.pos.x + step.x, bottom, b.pos.z + step.z, (-step.y).max(0.0) + VS) {
                Some(top) if bottom + step.y <= top => {
                    b.pos = v3(b.pos.x + step.x, top - low, b.pos.z + step.z);
                    b.v = V3::ZERO;
                    b.wv = V3::ZERO;
                    b.sleep = true;
                }
                _ => b.pos += step,
            }
        }
        // burning parked bodies burn on (coarse: each burning voxel spends its fuel, and a half-spent one lights its
        // neighbours); they are re-checked for mass and pieces when they come back
        let mut smoke: Vec<V3> = Vec::new();
        for b in &mut pk.bodies {
            if b.fire.is_empty() {
                continue;
            }
            let mut light: Vec<usize> = Vec::new();
            let mut spent: Vec<usize> = Vec::new();
            let mut half: Vec<usize> = Vec::new();
            let gm = &b.gm;
            for (&k, left) in b.fire.iter_mut() {
                *left -= dt;
                let fuel = crate::material::material(gm[k]).fuel.max(0.1);
                if *left <= 0.0 {
                    spent.push(k);
                } else if *left < fuel * 0.5 {
                    half.push(k);
                }
            }
            for k in half {
                let (x, y, z) = b.cell_of(k);
                for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                    let m = b.get(x + dx, y + dy, z + dz);
                    if m > 1 && crate::material::material(m).ignite > 0.0 {
                        light.push(b.idx(x + dx, y + dy, z + dz));
                    }
                }
            }
            let changed = !spent.is_empty() || !light.is_empty();
            for k in spent {
                b.fire.remove(&k);
                b.gm[k] = 0;
                b.heat.remove(&k);
            }
            for k in light {
                if b.gm[k] != 0 && !b.fire.contains_key(&k) && b.gb[k] < 12 {
                    b.fire.insert(k, crate::material::material(b.gm[k]).fuel);
                }
            }
            if changed {
                for &k in b.fire.keys() {
                    b.gb[k] = b.gb[k].max(9);
                }
                b.rev = b.rev.wrapping_add(1);
                burnt.insert(b.id);
            }
            if !b.fire.is_empty() {
                smoke.push(b.pos);
            }
        }
        for it in &mut pk.items {
            // items have no velocity: they settle at a steady drop speed
            if let Some(top) = ground(it.p.x, it.p.y - 0.1, it.p.z, 0.05) {
                if it.p.y - 0.1 <= top + 0.001 {
                    continue;
                }
            }
            let fall = 6.0 * dt;
            match ground(it.p.x, it.p.y - 0.1, it.p.z, fall + VS) {
                Some(top) if it.p.y - 0.1 - fall <= top => it.p.y = top + 0.1,
                _ => it.p.y -= fall,
            }
        }
        for p in smoke {
            if self.fx.rng.f() < dt * 1.5 {
                let v = v3(self.fx.rng.r(0.2), 0.7, self.fx.rng.r(0.2));
                self.add_puff(crate::rocket::puff::FIRE_SMOKE, p + v3(0.0, 0.3, 0.0), v);
            }
        }
    }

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
        let mut refresh = Vec::new();
        for mut bd in back.bodies {
            bd.sleep = false;
            bd.rest = 0;
            if os.burnt.remove(&bd.id) {
                refresh.push(bd.id);
            }
            self.bodies.push(bd);
        }
        // bodies that burnt while parked: new mass and samples, and split where the fire cut them through
        for id in refresh {
            if let Some(i) = self.body_index(id) {
                self.refresh_body(i);
            }
            if self.body_index(id).is_some() {
                self.split_body(id);
            }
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
        self.moist.wet = std::mem::take(&mut self.moist.wet).into_iter().filter_map(|(i, v)| re(i).map(|j| (j, v))).collect();
    }

    /// Move everything that lives in the window by `d` metres (the window moved by `-d`). What leaves the window
    /// is handed back (to be parked in the store); cosmetic particles that leave are simply dropped.
    pub fn shift(&mut self, d: V3) -> Parked {
        let held = self.held.as_ref().map(|h| h.body);
        let strays = |b: &crate::bodies::Body| Some(b.id) != held && stray(b);
        let (wx, wy, wz) = (NX as f32 * VS, NY as f32 * VS, NZ as f32 * VS);
        let inside = move |p: V3| p.x >= 0.0 && p.z >= 0.0 && p.x < wx && p.z < wz && p.y > -1.0 && p.y < wy + 4.0;
        let mut out = Parked::default();
        self.pl.p += d;
        // bodies collide with the stored world outside the window (`bodies::solid_at`), so one still moving keeps
        // full physics past the edge; only settled or far ones are parked
        for b in &mut self.bodies {
            b.pos += d;
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.bodies).into_iter().partition(|b| !strays(b));
        self.bodies = keep;
        out.bodies = gone;
        for b in &mut self.bodies {
            b.sleep = false;
            b.rest = 0;
        }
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
        // gas and moisture were re-keyed by the move (`far_down`, `shift_cell_maps`); not yet: reactions, radiation,
        // electricity, soft things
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

/// A body to park: outside the window and resting, or more than `STRAY_FAR` m outside it whatever it does.
fn stray(b: &crate::bodies::Body) -> bool {
    let (wx, wy, wz) = (NX as f32 * VS, NY as f32 * VS, NZ as f32 * VS);
    let p = b.pos;
    let out = (-p.x).max(p.x - wx).max(-p.z).max(p.z - wz).max(-1.0 - p.y).max(p.y - wy - 4.0);
    out > 0.0 && (b.sleep || out > STRAY_FAR)
}

/// How far (m) past the window a moving body keeps full physics before it is parked.
pub const STRAY_FAR: f32 = 24.0;
