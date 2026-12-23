//! Natural ground at every distance (ENGINE-SPEC `[bigworld]` phase 8): one smooth surface-nets mesh through one
//! density field, in a quadtree of tiles around the camera. A tile at level `l` is 32×32 cells of 5 cm · 2^l
//! (level 0 = the voxels' own 5 cm, level 8 = 12.8 m cells), split while the camera is closer than `SPLIT` tile widths
//! and always at full detail over the voxel window. The voxel window and the far LOD no longer draw natural ground
//! (they draw structures and objects); the simulation still runs on the 5 cm cells.
//!
//! The field: at level 0 a corner's density is the share of ground cells (natural `smooth` materials) in the 4³
//! cells around it, read from the live window where the tile overlaps it, from edited store chunks, and from the
//! terrain function elsewhere (a cell is ground when its centre is below the column height). Coarser levels use the
//! terrain height directly (density = height above the corner over a 4-cell band, the same surface) and sample cells
//! where edits are. Tiles hang a short skirt from their open edges to hide cracks between levels.

use crate::mesh::MeshData;
use crate::nets::{self, Grid};
use smokesteel_core::material::{color_of, material};
use smokesteel_core::store::{Chunk, Key, SC};
use smokesteel_core::terrain::{Column, Terrain};
use smokesteel_core::world::{World, NX, NY, NZ, VS};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};

/// Tile key: level, tile x, tile z (tile x covers cells `x * 32 * 2^l ..` of the level-0 grid).
pub type TKey = (u8, i32, i32);

/// Cells per tile edge.
pub const C: i32 = 32;
/// Coarsest level (12.8 m cells, 409.6 m tiles).
pub const TOP: u8 = 8;
/// A tile is split while the camera is closer than this many tile widths.
const SPLIT: f32 = 3.0;

pub fn cell_m(l: u8) -> f32 {
    VS * (1u32 << l) as f32
}
pub fn tile_m(l: u8) -> f32 {
    C as f32 * cell_m(l)
}
/// Tile edge in level-0 cells.
fn tile_cells(l: u8) -> i32 {
    C << l
}

fn is_ground(m: u8) -> bool {
    m != 0 && material(m).smooth
}

/// The voxel window's cells over a box (global cell `lo`, size `n`): materials, natural ground only (0 elsewhere).
pub struct WinPatch {
    pub lo: [i32; 3],
    pub n: [i32; 3],
    pub m: Vec<u8>,
}

impl WinPatch {
    /// Kept for the tile builder's interface: edits reach the store the frame they happen (write-through), so the
    /// tiles read them there and no window patch is taken.
    pub fn take(_w: &World, _o: (i32, i32, i32), _lo: [i32; 3], _hi: [i32; 3]) -> Option<WinPatch> {
        None
    }
    #[inline]
    fn get(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let (x, y, z) = (x - self.lo[0], y - self.lo[1], z - self.lo[2]);
        if x < 0 || y < 0 || z < 0 || x >= self.n[0] || y >= self.n[1] || z >= self.n[2] {
            return None;
        }
        Some(self.m[(x + self.n[0] * (z + self.n[2] * y)) as usize])
    }
}

pub struct Built {
    pub key: TKey,
    pub mesh: MeshData,
    /// Global height range of the mesh (m), for culling.
    pub y: (f32, f32),
}

struct Job {
    key: TKey,
    win: Option<WinPatch>,
}

struct Req {
    jobs: Vec<Job>,
    edited: HashMap<Key, Chunk>,
}

/// Tile footprint in level-0 cells (x0, z0, x1, z1).
fn foot(k: TKey) -> [i32; 4] {
    let t = tile_cells(k.0);
    [k.1 * t, k.2 * t, (k.1 + 1) * t, (k.2 + 1) * t]
}

fn parent(k: TKey) -> TKey {
    (k.0 + 1, k.1.div_euclid(2), k.2.div_euclid(2))
}

struct Lane {
    tx: mpsc::Sender<Req>,
    rx: mpsc::Receiver<Vec<Built>>,
    busy: bool,
}

/// Tiles over edits sent at a time.
const EDIT_BATCH: usize = 12;

/// Main-thread side: which tiles are wanted, built and drawn, and the worker's channels.
pub struct Ground {
    /// Two workers: plain tiles, and those over edits (slow ones: they never keep missing ground waiting).
    lanes: [Lane; 2],
    terrain: Arc<Terrain>,
    /// Tiles with an uploaded mesh (value: height range).
    pub built: HashMap<TKey, (f32, f32)>,
    wanted: HashSet<TKey>,
    /// Tiles to draw: wanted and built, plus old ones still covering a spot whose replacement is not built yet.
    pub draw: Vec<TKey>,
    stale: HashSet<TKey>,
    /// Level-0 tiles over window edits: first in line for the worker (one built here cost 5–9 ms of the frame, and
    /// flowing lava edits tiles every frame).
    urgent: HashSet<TKey>,
    in_flight: HashSet<TKey>,
    hc: HashMap<TKey, f32>,
    last: Option<([f32; 3], (i32, i32, i32))>,
    /// Tiles whose meshes should be freed.
    pub dropped: Vec<TKey>,
    /// Every wanted tile has been built once (the far heightfield's land can stop drawing).
    pub complete: bool,
}

impl Ground {
    pub fn new(terrain: Arc<Terrain>) -> Ground {
        let lane = |name: &str| {
            let (tx, wrx) = mpsc::channel::<Req>();
            let (wtx, rx) = mpsc::channel::<Vec<Built>>();
            let t2 = terrain.clone();
            std::thread::Builder::new().name(name.into()).spawn(move || { smokesteel_core::pool::behind(); worker(t2, wrx, wtx) }).expect("ground worker");
            Lane { tx, rx, busy: false }
        };
        Ground {
            lanes: [lane("smokesteel-ground"), lane("smokesteel-ground-edits")],
            terrain,
            built: HashMap::new(),
            wanted: HashSet::new(),
            draw: Vec::new(),
            stale: HashSet::new(),
            urgent: HashSet::new(),
            in_flight: HashSet::new(),
            hc: HashMap::new(),
            last: None,
            dropped: Vec::new(),
            complete: false,
        }
    }

    /// Store chunks edited this frame (digging, blasts): the level-0 tiles that read them are rebuilt right away.
    pub fn store_changed(&mut self, keys: &[Key]) {
        for k in keys {
            let lo = [k.0 * SC - 4, k.2 * SC - 4];
            let hi = [(k.0 + 1) * SC + 4, (k.2 + 1) * SC + 4];
            self.mark(lo, hi, true);
        }
    }

    /// The generator changed over the global cell columns `lo..hi` (x, z; a big-event scar): every tile there is
    /// rebuilt.
    pub fn region_changed(&mut self, lo: [i32; 2], hi: [i32; 2]) {
        self.mark([lo[0] - 4, lo[1] - 4], [hi[0] + 4, hi[1] + 4], false);
    }

    /// Store chunks rewritten (a load): every tile whose field reads them is rebuilt.
    pub fn chunks_saved(&mut self, keys: &[Key]) {
        for k in keys {
            let lo = [k.0 * SC - 4, k.2 * SC - 4];
            let hi = [(k.0 + 1) * SC + 4, (k.2 + 1) * SC + 4];
            self.mark(lo, hi, false);
        }
    }

    fn mark(&mut self, lo: [i32; 2], hi: [i32; 2], urgent: bool) {
        for l in 0..=TOP {
            let t = tile_cells(l);
            // (a hole hundreds of metres wide covers far more fine tiles than there are: those there are asked instead)
            let n = ((hi[0] - lo[0]) / t + 2) as usize * ((hi[1] - lo[1]) / t + 2) as usize;
            if n > self.built.len() + self.wanted.len() {
                let (a, b) = ([lo[0].div_euclid(t), lo[1].div_euclid(t)], [(hi[0] - 1).div_euclid(t), (hi[1] - 1).div_euclid(t)]);
                let hit: Vec<TKey> = self.built.keys().chain(self.wanted.iter()).copied().filter(|k| k.0 == l && k.1 >= a[0] && k.1 <= b[0] && k.2 >= a[1] && k.2 <= b[1]).collect();
                if l == 0 && urgent { self.urgent.extend(hit) } else { self.stale.extend(hit) }
                continue;
            }
            for tz in lo[1].div_euclid(t)..=(hi[1] - 1).div_euclid(t) {
                for tx in lo[0].div_euclid(t)..=(hi[0] - 1).div_euclid(t) {
                    let k = (l, tx, tz);
                    if l == 0 && urgent {
                        if self.built.contains_key(&k) || self.wanted.contains(&k) {
                            self.urgent.insert(k);
                        }
                    } else if self.built.contains_key(&k) || self.wanted.contains(&k) {
                        self.stale.insert(k);
                    }
                }
            }
        }
    }

    fn centre_h(&mut self, k: TKey) -> f32 {
        let t = &self.terrain;
        *self.hc.entry(k).or_insert_with(|| {
            let f = foot(k);
            t.height((f[0] + f[2]) as f32 * 0.5 * VS, (f[1] + f[3]) as f32 * 0.5 * VS)
        })
    }

    /// The quadtree cut for camera `cam` (global m) and window origin `o`.
    fn select(&mut self, cam: [f32; 3], o: (i32, i32, i32)) -> HashSet<TKey> {
        let mut out = HashSet::new();
        let tm = tile_m(TOP);
        let reach = crate::far::REACH;
        let (x0, x1) = (((cam[0] - reach) / tm).floor() as i32, ((cam[0] + reach) / tm).floor() as i32);
        let (z0, z1) = (((cam[2] - reach) / tm).floor() as i32, ((cam[2] + reach) / tm).floor() as i32);
        let mut stack: Vec<TKey> = Vec::new();
        for tz in z0..=z1 {
            for tx in x0..=x1 {
                stack.push((TOP, tx, tz));
            }
        }
        let wy = (o.1 as f32 * VS - 2.0, (o.1 + NY) as f32 * VS + 2.0);
        while let Some(k) = stack.pop() {
            let f = foot(k);
            let tmk = tile_m(k.0);
            let hc = self.centre_h(k);
            let dx = (f[0] as f32 * VS - cam[0]).max(cam[0] - f[2] as f32 * VS).max(0.0);
            let dz = (f[1] as f32 * VS - cam[2]).max(cam[2] - f[3] as f32 * VS).max(0.0);
            let dy = ((cam[1] - hc).abs() - tmk * 0.5).max(0.0);
            let d = (dx * dx + dz * dz + dy * dy).sqrt();
            if k.0 == TOP && (dx * dx + dz * dz).sqrt() > reach {
                continue;
            }
            // over the window (where its ground is) everything is full detail
            let over = f[0] < o.0 + NX && f[2] > o.0 && f[1] < o.2 + NZ && f[3] > o.2 && hc + tmk > wy.0 && hc - tmk < wy.1;
            if k.0 > 0 && (d < SPLIT * tmk || over) {
                for (a, b) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    stack.push((k.0 - 1, k.1 * 2 + a, k.2 * 2 + b));
                }
            } else {
                out.insert(k);
            }
        }
        out
    }

    /// One frame: reselect when the camera or window moved, feed the worker (edited tiles first), take back
    /// what it finished. Returns meshes to upload (an empty mesh means: nothing to draw there).
    pub fn step(&mut self, w: &World, edited: &HashMap<Key, Chunk>, o: (i32, i32, i32), cam: [f32; 3]) -> Vec<Built> {
        let moved = self.last.map_or(true, |(c, lo)| lo != o || (0..3).map(|k| (c[k] - cam[k]).powi(2)).sum::<f32>() > 0.25);
        if moved {
            self.wanted = self.select(cam, o);
            self.last = Some((cam, o));
        }
        let mut out = Vec::new();
        // a received tile stays in flight until the renderer has uploaded it (`uploaded`): an old tile is only
        // dropped once what replaces it is on the GPU, never in between (round 8: square holes while moving)
        for l in &mut self.lanes {
            while let Ok(v) = l.rx.try_recv() {
                l.busy = false;
                out.extend(v);
            }
        }
        if !self.lanes[0].busy || !self.lanes[1].busy {
            let mut todo: Vec<(f32, TKey)> = self
                .wanted
                .iter()
                .filter(|k| (!self.built.contains_key(k) || self.stale.contains(k) || self.urgent.contains(k)) && !self.in_flight.contains(k))
                .map(|&k| {
                    let f = foot(k);
                    let c = [(f[0] + f[2]) as f32 * 0.5 * VS, (f[1] + f[3]) as f32 * 0.5 * VS];
                    // nearest first, missing before stale
                    let mut d = (c[0] - cam[0]).hypot(c[1] - cam[2]);
                    if self.urgent.contains(&k) {
                        d -= 1e6;
                    } else if self.built.contains_key(&k) {
                        // stale (the ground changed under it): behind missing tiles at the same distance, but never
                        // starved by them while flying fast; one under the camera goes first (an old surface left
                        // over a crater is a ceiling seen from below)
                        let inside = cam[0] >= f[0] as f32 * VS && cam[0] < f[2] as f32 * VS && cam[2] >= f[1] as f32 * VS && cam[2] < f[3] as f32 * VS;
                        d = if inside { d - 1e5 } else { d * 2.0 + tile_m(k.0) };
                    }
                    (d, k)
                })
                .collect();
            if !todo.is_empty() {
                todo.sort_by(|a, b| a.0.total_cmp(&b.0));
                // the edited columns once (each tile then asks only for its own)
                let cols: HashSet<(i32, i32)> = edited.keys().map(|k| (k.0, k.2)).collect();
                let near_edit = |k: TKey| {
                    let f = foot(k);
                    let (a, b) = ([(f[0] - 8).div_euclid(SC), (f[1] - 8).div_euclid(SC)], [(f[2] + 7).div_euclid(SC), (f[3] + 7).div_euclid(SC)]);
                    if ((b[0] - a[0] + 1) * (b[1] - a[1] + 1)) as usize > cols.len() {
                        cols.iter().any(|c| c.0 >= a[0] && c.0 <= b[0] && c.1 >= a[1] && c.1 <= b[1])
                    } else {
                        (a[1]..=b[1]).any(|z| (a[0]..=b[0]).any(|x| cols.contains(&(x, z))))
                    }
                };
                let mut reqs = [0, 1].map(|_| Req { jobs: Vec::new(), edited: HashMap::new() });
                for &(_, k) in todo.iter().take(256) {
                    let e = near_edit(k);
                    let req = &mut reqs[e as usize];
                    if self.lanes[e as usize].busy || req.jobs.len() >= if e { EDIT_BATCH } else { 64 } {
                        continue;
                    }
                    self.stale.remove(&k);
                    self.urgent.remove(&k);
                    self.in_flight.insert(k);
                    let f = foot(k);
                    for (key, ch) in edited.iter().filter(|_| e) {
                        let (ex0, ez0) = (key.0 * SC, key.2 * SC);
                        if ex0 < f[2] + 8 && ex0 + SC > f[0] - 8 && ez0 < f[3] + 8 && ez0 + SC > f[1] - 8 {
                            req.edited.entry(*key).or_insert_with(|| ch.clone());
                        }
                    }
                    req.jobs.push(Job { key: k, win: if k.0 == 0 { patch_for(w, o, k) } else { None } });
                }
                for (l, req) in self.lanes.iter_mut().zip(reqs) {
                    if !req.jobs.is_empty() && l.tx.send(req).is_ok() {
                        l.busy = true;
                    }
                }
            }
        }
        if moved {
            self.update_draw();
        }
        out
    }

    /// The renderer uploaded these tiles (an empty mesh counts): they replace what they cover from now on.
    pub fn uploaded(&mut self, done: &[(TKey, (f32, f32))]) {
        if done.is_empty() {
            return;
        }
        for &(k, y) in done {
            self.in_flight.remove(&k);
            self.built.insert(k, y);
        }
        self.update_draw();
    }

    /// Draw the wanted tiles that are built; keep an old tile until everything replacing it is built, then drop it.
    fn update_draw(&mut self) {
        // per ancestor of a wanted tile: (wanted descendants, built ones)
        let mut below: HashMap<TKey, (u32, u32)> = HashMap::new();
        for &k in &self.wanted {
            let b = self.built.contains_key(&k) as u32;
            let mut p = k;
            while p.0 < TOP {
                p = parent(p);
                let e = below.entry(p).or_insert((0, 0));
                e.0 += 1;
                e.1 += b;
            }
        }
        let mut draw = Vec::new();
        let mut drop = Vec::new();
        let mut all_built = true;
        for &k in &self.wanted {
            if self.built.contains_key(&k) {
                draw.push(k);
            } else {
                all_built = false;
            }
        }
        for &k in self.built.keys() {
            if self.wanted.contains(&k) {
                continue;
            }
            // a wanted ancestor replaces it
            let mut p = k;
            let mut anc = None;
            while p.0 < TOP {
                p = parent(p);
                if self.wanted.contains(&p) {
                    anc = Some(p);
                    break;
                }
            }
            let covered = match anc {
                Some(a) => self.built.contains_key(&a),
                None => match below.get(&k) {
                    Some(&(n, b)) => n == b,
                    None => true,
                },
            };
            if covered {
                drop.push(k);
            } else {
                draw.push(k);
            }
        }
        for k in &drop {
            self.built.remove(k);
        }
        self.dropped.extend(drop);
        self.draw = draw;
        if all_built {
            self.complete = true;
        }
    }
}

/// The window's cells a level-0 tile reads (its footprint plus the 4-cell margin the field needs).
fn patch_for(w: &World, o: (i32, i32, i32), k: TKey) -> Option<WinPatch> {
    let f = foot(k);
    WinPatch::take(w, o, [f[0] - 4, i32::MIN / 2, f[1] - 4], [f[2] + 4, i32::MAX / 2, f[3] + 4])
}

fn worker(terrain: Arc<Terrain>, rx: mpsc::Receiver<Req>, tx: mpsc::Sender<Vec<Built>>) {
    let threads = (std::thread::available_parallelism().map_or(4, |n| n.get()) / 3).clamp(2, 4);
    while let Ok(req) = rx.recv() {
        let ed = &req.edited;
        let t = &terrain;
        let jobs = &req.jobs;
        let per = jobs.len().div_ceil(threads).max(1);
        let built: Vec<Built> = std::thread::scope(|s| {
            let hs: Vec<_> = jobs.chunks(per).map(|part| s.spawn(move || part.iter().map(|j| build(t, ed, j.win.as_ref(), j.key)).collect::<Vec<_>>())).collect();
            hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        if tx.send(built).is_err() {
            return;
        }
    }
}

/// Is global cell (x, y, z) ground, and of what? Window patch first, then edited store chunks, then the terrain
/// (structures carve or fill; elsewhere ground below the column height).
fn cell_ground(t: &Terrain, edited: &HashMap<Key, Chunk>, win: Option<&WinPatch>, x: i32, y: i32, z: i32, col: Option<&Column>) -> u8 {
    if let Some(m) = win.and_then(|p| p.get(x, y, z)) {
        return m;
    }
    let k = (x.div_euclid(SC), y.div_euclid(SC), z.div_euclid(SC));
    if let Some(ch) = edited.get(&k) {
        let m = ch.get(x - k.0 * SC, y - k.1 * SC, z - k.2 * SC);
        return if is_ground(m) { m } else { 0 };
    }
    if let Some(m) = t.structures.cell(x, y, z) {
        let (wx, wz) = ((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
        if !t.scar_cut(wx, wz, t.height(wx, wz)).is_some_and(|c| c.has((y as f32 + 0.5) * VS)) {
            return if is_ground(m) { m } else { 0 };
        }
    }
    let (wx, wz) = ((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
    let own;
    let c = match col {
        Some(c) => c,
        None => {
            own = t.column(wx, wz);
            &own
        }
    };
    let m = t.mat_below(c, wx, wz, c.h - (y as f32 + 0.5) * VS);
    if is_ground(m) {
        m
    } else {
        0
    }
}

/// Build one tile's mesh, positions relative to its corner (x, z global m; y global m).
pub fn build(t: &Terrain, edited: &HashMap<Key, Chunk>, win: Option<&WinPatch>, k: TKey) -> Built {
    if k.0 == 0 {
        build0(t, edited, win, k)
    } else {
        build_coarse(t, edited, k)
    }
}

/// Edited store chunks under footprint `f` (+ margin) that say something about the ground, and their height range in
/// cells. One wholly above the natural surface (`top`, cells) counts only if it holds ground (a heap): a shot-up
/// tower's walls 400 m up stretched its tiles over the whole height, 19 s for a batch with every other tile behind it.
fn edits_in(edited: &HashMap<Key, Chunk>, f: [i32; 4], margin: i32, top: i32) -> (bool, i32, i32) {
    let (mut any, mut lo, mut hi) = (false, i32::MAX, i32::MIN);
    for (key, ch) in edited {
        let (ex0, ez0) = (key.0 * SC, key.2 * SC);
        if ex0 < f[2] + margin && ex0 + SC > f[0] - margin && ez0 < f[3] + margin && ez0 + SC > f[1] - margin {
            let ground = || match ch {
                Chunk::Uniform(m) => is_ground(*m),
                Chunk::Dense(v) => v.iter().any(|&m| is_ground(m)),
            };
            if key.1 * SC > top && !ground() {
                continue;
            }
            any = true;
            lo = lo.min(key.1 * SC);
            hi = hi.max((key.1 + 1) * SC);
        }
    }
    (any, lo, hi)
}

fn build0(t: &Terrain, edited: &HashMap<Key, Chunk>, win: Option<&WinPatch>, k: TKey) -> Built {
    let f = foot(k);
    let (x0, z0) = (f[0], f[1]);
    // cell columns -3 ..= C+1 around the tile (corners -1 ..= C read the 4³ cells around them)
    let nc = (C + 5) as usize;
    let mut cols: Vec<Column> = Vec::with_capacity(nc * nc);
    let (mut hmin, mut hmax) = (f32::MAX, f32::MIN);
    for j in 0..nc {
        for i in 0..nc {
            let (wx, wz) = ((x0 + i as i32 - 3) as f32 * VS + VS * 0.5, (z0 + j as i32 - 3) as f32 * VS + VS * 0.5);
            let c = t.column(wx, wz);
            hmin = hmin.min(c.h);
            hmax = hmax.max(c.h);
            cols.push(c);
        }
    }
    let mut ylo = (hmin / VS).floor() as i32 - 4;
    let mut yhi = (hmax / VS).ceil() as i32 + 4;
    let (any_ed, elo, ehi) = edits_in(edited, f, 4, (hmax / VS).ceil() as i32 + 4);
    if any_ed {
        ylo = ylo.min(elo - 2);
        yhi = yhi.max(ehi + 2);
    }
    if let Some(p) = win {
        // only where the window holds ground
        let mut wlo = i32::MAX;
        let mut whi = i32::MIN;
        for y in 0..p.n[1] {
            let row = &p.m[(p.n[0] * p.n[2] * y) as usize..(p.n[0] * p.n[2] * (y + 1)) as usize];
            if row.iter().any(|&m| m != 0) {
                wlo = wlo.min(p.lo[1] + y);
                whi = whi.max(p.lo[1] + y + 1);
            }
        }
        if wlo < whi {
            ylo = ylo.min(wlo - 3);
            yhi = yhi.max(whi + 3);
        }
        // the window's full height too: cells it emptied (a dug pit) inside the terrain height range
        ylo = ylo.min(p.lo[1] - 3);
        yhi = yhi.max(p.lo[1] + p.n[1] + 3);
    }
    let ylo_c = ylo;
    let ny = (yhi - ylo).clamp(8, 1200) as usize;
    let structs = !t.structures.overlapping([x0 - 3, ylo, z0 - 3], [x0 + C + 2, ylo + ny as i32, z0 + C + 2]).is_empty();
    let simple = win.is_none() && !any_ed && !structs;
    // ground cells per column, prefix-summed along y: pre[y] = ground cells below row y
    let mut pre = vec![0u16; nc * nc * (ny + 1)];
    let mut mats: Vec<u8> = if simple { Vec::new() } else { vec![0u8; nc * nc * ny] };
    for j in 0..nc {
        for i in 0..nc {
            let c = &cols[i + nc * j];
            let base = (i + nc * j) * (ny + 1);
            if simple {
                // ground below the column height: cells with centre below h
                let top = ((c.h / VS - 0.5).ceil() as i32 - ylo_c).clamp(0, ny as i32) as usize;
                for y in 0..=ny {
                    pre[base + y] = y.min(top) as u16;
                }
            } else {
                let (gx, gz) = (x0 + i as i32 - 3, z0 + j as i32 - 3);
                let mut acc = 0u16;
                for y in 0..ny {
                    pre[base + y] = acc;
                    let m = cell_ground(t, edited, win, gx, ylo_c + y as i32, gz, Some(c));
                    mats[(i + nc * j) * ny + y] = m;
                    acc += (m != 0) as u16;
                }
                pre[base + ny] = acc;
            }
        }
    }
    // corners x, z = -1 ..= C (grid 0 ..= C+1), y = ylo+2 ..= yhi-1 (grid 0 ..)
    let gn = (C + 2) as usize;
    let gy = ny.saturating_sub(3).max(2);
    let mut d = vec![0.0f32; gn * gn * gy];
    for y in 0..gy {
        let cy = y + 2; // corner row within the column arrays: cells cy-2 .. cy+1
        for z in 0..gn {
            for x in 0..gn {
                // corner p = x - 1: cells p-2 .. p+1 = column index x .. x+3
                let mut s = 0u32;
                for jz in z..z + 4 {
                    for ix in x..x + 4 {
                        let b = (ix + nc * jz) * (ny + 1);
                        s += (pre[b + (cy + 2).min(ny)] - pre[b + cy - 2]) as u32;
                    }
                }
                d[x + gn * (z + gn * y)] = s as f32 / 64.0;
            }
        }
    }
    let g = Grid { n: [gn, gy, gn], d };
    let origin = [-VS, (ylo_c + 2) as f32 * VS, -VS];
    let mut mesh = MeshData::default();
    let mat0 = |p: [f32; 3], n: [f32; 3]| -> u8 {
        let i = ((p[0] / VS).floor() as i32 + 3).clamp(0, nc as i32 - 1) as usize;
        let j = ((p[2] / VS).floor() as i32 + 3).clamp(0, nc as i32 - 1) as usize;
        if !simple {
            // the ground cell under the vertex (a little into the surface)
            for back in [0.5f32, 1.2, 2.0] {
                let q = [p[0] - n[0] * VS * back, p[1] - n[1] * VS * back, p[2] - n[2] * VS * back];
                let ii = ((q[0] / VS).floor() as i32 + 3).clamp(0, nc as i32 - 1) as usize;
                let jj = ((q[2] / VS).floor() as i32 + 3).clamp(0, nc as i32 - 1) as usize;
                let yy = (q[1] / VS).floor() as i32 - ylo_c;
                if yy >= 0 && (yy as usize) < ny {
                    let m = mats[(ii + nc * jj) * ny + yy as usize];
                    if m != 0 {
                        return m;
                    }
                }
            }
        }
        let c = &cols[i + nc * j];
        let (wx, wz) = ((x0 + i as i32 - 3) as f32 * VS, (z0 + j as i32 - 3) as f32 * VS);
        let m = t.mat_below(c, wx, wz, (c.h - p[1]).max(0.0) + 0.02);
        if m == 0 {
            t.mat_below(c, wx, wz, 0.02)
        } else {
            m
        }
    };
    let mat = |_c: [usize; 3], p: [f32; 3], n: [f32; 3]| {
        let m = mat0(p, n);
        (m, color_of(m, 128, 0, 0))
    };
    nets::mesh(&g, VS, origin, [1, 1, 1], [C as usize + 1, gy, C as usize + 1], &mat, VS * 3.0, &mut mesh);
    finish(k, mesh)
}

fn build_coarse(t: &Terrain, edited: &HashMap<Key, Chunk>, k: TKey) -> Built {
    let l = k.0;
    let s = cell_m(l);
    let step = 1i32 << l;
    let f = foot(k);
    let (x0, z0) = (f[0], f[1]);
    // corner columns -1 ..= C+1
    let gn = (C + 3) as usize;
    let mut cols: Vec<Column> = Vec::with_capacity(gn * gn);
    let mut tops: Vec<u8> = Vec::with_capacity(gn * gn);
    let (mut hmin, mut hmax) = (f32::MAX, f32::MIN);
    for j in 0..gn {
        for i in 0..gn {
            let (wx, wz) = ((x0 + (i as i32 - 1) * step) as f32 * VS, (z0 + (j as i32 - 1) * step) as f32 * VS);
            let c = t.column(wx, wz);
            hmin = hmin.min(c.h);
            hmax = hmax.max(c.h);
            tops.push(t.mat_below(&c, wx, wz, 0.02));
            cols.push(c);
        }
    }
    let mut ylo = (hmin / s).floor() as i32 - 3;
    let mut yhi = (hmax / s).ceil() as i32 + 3;
    let (any_ed, elo, ehi) = edits_in(edited, f, 4 * step, (hmax / VS).ceil() as i32 + 4);
    if any_ed {
        ylo = ylo.min(elo.div_euclid(step) - 2);
        yhi = yhi.max(ehi.div_euclid(step) + 3);
    }
    let gy = (yhi - ylo + 1).clamp(4, 600) as usize;
    let band = 4.0 * s;
    let mut d = vec![0.0f32; gn * gn * gy];
    for y in 0..gy {
        let wy = (ylo + y as i32) as f32 * s;
        for z in 0..gn {
            for x in 0..gn {
                let h = cols[x + gn * z].h;
                d[x + gn * (z + gn * y)] = ((h - wy) / band + 0.5).clamp(0.0, 1.0);
            }
        }
    }
    if any_ed {
        // corners whose 4-cell box reaches an edited chunk: sample the cells there (4³ samples)
        let mut near = vec![false; gn * gn * gy];
        for q in edited.keys() {
            // corners c with c - 2 step < chunk end and c + 2 step > chunk start
            let span = |at: i32, o: i32, n: usize| {
                let (a, b) = ((at * SC - 2 * step - o).div_euclid(step) + 1, ((at + 1) * SC + 2 * step - 1 - o).div_euclid(step));
                a.max(0) as usize..(b + 1).clamp(0, n as i32) as usize
            };
            for y in span(q.1, ylo * step, gy) {
                for z in span(q.2, z0 - step, gn) {
                    for x in span(q.0, x0 - step, gn) {
                        near[x + gn * (z + gn * y)] = true;
                    }
                }
            }
        }
        for z in 0..gn {
            let cz = z0 + (z as i32 - 1) * step;
            for x in 0..gn {
                let cx = x0 + (x as i32 - 1) * step;
                // the corner's 16 sample columns, worked out once for its whole height
                let mut under: Vec<Column> = Vec::new();
                for y in 0..gy {
                    let cy = (ylo + y as i32) * step;
                    let hit = near[x + gn * (z + gn * y)];
                    if !hit {
                        continue;
                    }
                    let mut n = 0u32;
                    let o = |q: i32| (q * 2 - 3) * step / 2;
                    if under.is_empty() {
                        under.extend((0..16).map(|i| t.column((cx + o(i % 4)) as f32 * VS + VS * 0.5, (cz + o(i / 4)) as f32 * VS + VS * 0.5)));
                    }
                    for sy in 0..4 {
                        for sz in 0..4 {
                            for sx in 0..4 {
                                let (qx, qy, qz) = (cx + o(sx), cy + o(sy), cz + o(sz));
                                let c = &under[(sx + 4 * sz) as usize];
                                // above the ground only an edited chunk can hold any
                                if (qy as f32 + 0.5) * VS > c.h && !edited.contains_key(&(qx.div_euclid(SC), qy.div_euclid(SC), qz.div_euclid(SC))) {
                                    continue;
                                }
                                n += (cell_ground(t, edited, None, qx, qy, qz, Some(c)) != 0) as u32;
                            }
                        }
                    }
                    d[x + gn * (z + gn * y)] = n as f32 / 64.0;
                }
            }
        }
    }
    let g = Grid { n: [gn, gy, gn], d };
    let origin = [-s, ylo as f32 * s, -s];
    let mut mesh = MeshData::default();
    // material of the nearest corner column; colour blended over the four around the vertex, so a road or field
    // edge is a soft line instead of a staircase of cells
    let tcol: Vec<[f32; 3]> = tops.iter().map(|&m| color_of(m, 128, 0, 0)).collect();
    let mat = |_c: [usize; 3], p: [f32; 3], _n: [f32; 3]| {
        let (fx, fz) = ((p[0] / s + 1.0).clamp(0.0, gn as f32 - 1.001), (p[2] / s + 1.0).clamp(0.0, gn as f32 - 1.001));
        let (i, j) = (fx.floor() as usize, fz.floor() as usize);
        let (u, v) = (fx - i as f32, fz - j as f32);
        let i1 = (i + 1).min(gn - 1);
        let j1 = (j + 1).min(gn - 1);
        let mut col = [0.0f32; 3];
        for (ii, jj, w) in [(i, j, (1.0 - u) * (1.0 - v)), (i1, j, u * (1.0 - v)), (i, j1, (1.0 - u) * v), (i1, j1, u * v)] {
            let c = tcol[ii + gn * jj];
            (0..3).for_each(|q| col[q] += c[q] * w);
        }
        if any_ed {
            // where edits are (a crater, a heap): the material of the ground cell under the vertex
            // walk down from a cell above the vertex to the first ground cell: its top material
            let (cx, cz) = (((x0 as f32 * VS + p[0]) / VS).floor() as i32, ((z0 as f32 * VS + p[2]) / VS).floor() as i32);
            let top = ((p[1] + s) / VS).floor() as i32;
            let bot = ((p[1] - s) / VS).floor() as i32;
            let stepc = ((top - bot) / 48).max(1);
            if (bot..=top).step_by(SC as usize).any(|cy| edited.contains_key(&(cx.div_euclid(SC), cy.div_euclid(SC), cz.div_euclid(SC)))) || edited.contains_key(&(cx.div_euclid(SC), top.div_euclid(SC), cz.div_euclid(SC))) {
                let mut cy = top;
                while cy >= bot {
                    let m = cell_ground(t, edited, None, cx, cy, cz, None);
                    if m != 0 {
                        // step back up to the exact top cell
                        let mut y2 = cy;
                        let mut m2 = m;
                        for _ in 0..stepc {
                            let mm = cell_ground(t, edited, None, cx, y2 + 1, cz, None);
                            if mm == 0 {
                                break;
                            }
                            y2 += 1;
                            m2 = mm;
                        }
                        return (m2, color_of(m2, 128, 0, 0));
                    }
                    cy -= stepc;
                }
            }
        }
        let (ni, nj) = (fx.round() as usize, fz.round() as usize);
        (tops[ni.min(gn - 1) + gn * nj.min(gn - 1)], col)
    };
    nets::mesh(&g, s, origin, [1, 1, 1], [C as usize + 1, gy, C as usize + 1], &mat, s * 3.0, &mut mesh);
    finish(k, mesh)
}

fn finish(k: TKey, mut mesh: MeshData) -> Built {
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for v in &mesh.verts {
        lo = lo.min(v.pos[1]);
        hi = hi.max(v.pos[1]);
    }
    mesh.seal();
    Built { key: k, mesh, y: (lo, hi) }
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    /// Damage high up a tower does not reach the ground tiles under it, a heap over the ground does (one such tower
    /// held every tile of the map back 19 s: missing ground and mountains that would not break).
    #[test]
    fn only_ground_edits_stretch_a_tile() {
        let mut e: HashMap<Key, Chunk> = HashMap::new();
        e.insert((0, 200, 0), Chunk::Uniform(smokesteel_core::material::id::CONCRETE));
        assert!(!edits_in(&e, [0, 0, 64, 64], 4, 600).0);
        e.insert((0, 40, 0), Chunk::Uniform(smokesteel_core::material::id::SOIL));
        assert_eq!(edits_in(&e, [0, 0, 64, 64], 4, 600), (true, 40 * SC, 41 * SC));
        e.insert((0, 3, 0), Chunk::Uniform(0));
        assert_eq!(edits_in(&e, [0, 0, 64, 64], 4, 600).1, 3 * SC);
    }
}
