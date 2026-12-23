//! Near world mesher (WORLD-REWORK S1): in a big world everything within `FINE_REACH` of the camera is drawn from
//! the store, not from the simulation window. Each store chunk (32³ cells, 1.6 m) that holds something above the
//! natural ground is meshed at full 5 cm detail from its stored cells, burn and crack marks and the fill of cells the
//! live simulation is thinning, with the baked sky light, on worker threads. The window writes its changes through
//! to the store every frame, so an edit anywhere re-meshes its store chunk the next frame (no cross-fade). Beyond
//! `FINE_REACH` the far LOD clusters (20/40/80 cm) take over, cross-fading cluster by cluster.

use crate::lod::{cluster_of, CKey, CL, CLC, FINE_REACH};
use crate::mesh::MeshData;
use smokesteel_core::material::{color_of, material};
use smokesteel_core::store::{Chunk, Key, Store, SC};
use smokesteel_core::terrain::Terrain;
use smokesteel_core::world::{shade_for, VS};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Clusters this far (m) past `FINE_REACH` are meshed ahead, so the hand-over from the far LOD finds them ready.
const AHEAD: f32 = 14.0;
/// Clusters this far past `FINE_REACH` drop their near meshes.
const DROP: f32 = 26.0;
/// A cluster shown near stops being shown this far past `FINE_REACH` (hysteresis against flicker on the line).
const LEAVE: f32 = 6.0;
/// Chunks with something in them the clusters inside the reach may hold before the reach shrinks, and the least it
/// shrinks to (m).
const MAX_CHUNKS: usize = 1200;
const MIN_REACH: f32 = 10.0;
/// Mesh memory (MB) the near meshes may hold before the reach shrinks too (rooms full of walls weigh three times what
/// a street does per chunk: 3 GB beside a tower).
const NEAR_MB: f32 = 900.0;
/// How often a shrunk reach is tried again while the camera stands still.
const REACH_AGAIN: Duration = Duration::from_millis(500);
/// Margin read past a chunk's edge.
const PAD: i32 = 2;
/// Chunks meshed per worker batch when nothing urgent waits.
const BATCH: usize = 48;
/// New clusters whose content is worked out in one frame (on the pool).
const NEW_PER_FRAME: usize = 96;
/// Delay before the chunks around a changed one re-mesh for their sky light.
const RELIGHT: Duration = Duration::from_millis(400);

pub struct NearMesh {
    pub key: Key,
    pub opaque: MeshData,
    pub glass: MeshData,
}

struct Req {
    keys: Vec<Key>,
    view: Store,
    /// Global cell -> fill of cells the live simulation is thinning (chars, acid, melting).
    fill: HashMap<(i32, i32, i32), f32>,
    forget: Vec<Key>,
}

/// Worker timing of the last batch: ms, chunks.
pub static LAST: std::sync::Mutex<(f32, usize)> = std::sync::Mutex::new((0.0, 0));

#[derive(Default)]
struct Cl {
    /// Its store chunks that can hold a surface.
    keys: Vec<Key>,
    /// Inside `FINE_REACH` (with hysteresis).
    inside: bool,
    /// Drawn near: inside, and every chunk was meshed once (an edit adding a chunk later does not hand it back).
    on: bool,
}

pub struct Near {
    tx: mpsc::Sender<Req>,
    rx: mpsc::Receiver<Vec<NearMesh>>,
    busy: bool,
    clusters: HashMap<CKey, Cl>,
    /// Chunks with a mesh (possibly empty) for their current contents.
    done: HashSet<Key>,
    inflight: HashSet<Key>,
    /// Changed while in flight: mesh again when it comes back.
    redo: HashSet<Key>,
    urgent: Vec<Key>,
    later: Vec<(Instant, Key)>,
    forget: Vec<Key>,
    /// Chunks dropped since the renderer last asked (free their meshes).
    pub dropped: Vec<Key>,
    /// Content of every cluster looked at so far (clusters leave and come back as the camera moves; the structures
    /// do not change, edits add to it through `changed`).
    known: HashMap<CKey, Vec<Key>>,
    /// Camera where the clusters were last tracked (tracking again only after it moved a little).
    tracked_at: Option<[f32; 3]>,
    /// The reach in use (m): `FINE_REACH`, shrunk where the clusters inside hold more than `MAX_CHUNKS` chunks
    /// with something in them (a downtown: 5,600 chunks, 1.4 GB of 5 cm meshes at the full reach).
    pub reach: f32,
    /// What a chunk's mesh weighs here on average (MB; measured by the renderer): times the chunks tracked, the
    /// memory the reach costs, known before the meshes are made or freed.
    pub chunk_mb: f32,
    /// Where the reach last was too much, and that reach: not tried again until the camera has moved on.
    limit: Option<([f32; 3], f32)>,
    grow_at: Instant,
    /// Chunks of tracked clusters not meshed yet.
    undone: usize,
}

impl Near {
    pub fn new(terrain: Arc<Terrain>) -> Near {
        let (tx, wrx) = mpsc::channel::<Req>();
        let (wtx, rx) = mpsc::channel::<Vec<NearMesh>>();
        std::thread::Builder::new().name("smokesteel-near".into()).spawn(move || worker(terrain, wrx, wtx)).expect("near worker");
        Near {
            tx,
            rx,
            busy: false,
            clusters: HashMap::new(),
            done: HashSet::new(),
            inflight: HashSet::new(),
            redo: HashSet::new(),
            urgent: Vec::new(),
            later: Vec::new(),
            forget: Vec::new(),
            dropped: Vec::new(),
            known: HashMap::new(),
            tracked_at: None,
            reach: FINE_REACH,
            chunk_mb: 0.25,
            limit: None,
            grow_at: Instant::now(),
            undone: 0,
        }
    }

    /// Store chunks whose cells or marks changed (mesh them first; `mat` = material changed, so the sky light of
    /// the chunks around changes too).
    pub fn changed(&mut self, keys: &[Key], mat: bool) {
        if keys.is_empty() {
            return;
        }
        // membership by set (round 8: list scans made this quadratic, 20 ms for 823 keys after a nuke)
        let mut urg: HashSet<Key> = self.urgent.iter().copied().collect();
        let mut lat: HashSet<Key> = self.later.iter().map(|e| e.1).collect();
        for &k in keys {
            let c = cluster_of(k);
            if let Some(v) = self.known.get_mut(&c) {
                if !v.contains(&k) {
                    v.push(k);
                }
            }
            if let Some(cl) = self.clusters.get_mut(&c) {
                if !cl.keys.contains(&k) {
                    cl.keys.push(k);
                    self.undone += 1;
                }
            }
            if urg.insert(k) {
                self.urgent.push(k);
            }
            if mat {
                self.forget.push(k);
                let t = Instant::now() + RELIGHT;
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            let n = (k.0 + dx, k.1 + dy, k.2 + dz);
                            if n != k && lat.insert(n) {
                                self.later.push((t, n));
                            }
                        }
                    }
                }
            }
        }
    }

    /// The generator changed over global cell box `lo..hi` (a big-event scar): clusters there are worked out and
    /// meshed again from scratch.
    pub fn region_changed(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        let inb = |c: &CKey| {
            let o = [c.0 * CLC, c.1 * CLC, c.2 * CLC];
            (0..3).all(|a| o[a] < hi[a] && o[a] + CLC > lo[a])
        };
        self.known.retain(|c, _| !inb(c));
        // (what is being meshed now was read before the change)
        self.redo.extend(self.inflight.iter().filter(|k| inb(&cluster_of(**k))));
        let hit: Vec<CKey> = self.clusters.keys().copied().filter(|c| inb(c)).collect();
        for c in hit {
            if let Some(cl) = self.clusters.remove(&c) {
                for k in cl.keys {
                    if !self.done.remove(&k) {
                        self.undone = self.undone.saturating_sub(1);
                    }
                    self.forget.push(k);
                    self.dropped.push(k);
                }
            }
        }
        self.tracked_at = None;
    }

    /// Rubble came or went over global cell box `lo..hi`: only the chunks there are meshed again, what is shown stays
    /// until they are.
    pub fn heap_changed(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        let (a, b) = (lo.map(|v| (v - PAD).div_euclid(SC)), hi.map(|v| (v + PAD - 1).div_euclid(SC)));
        // (only clusters looked at already: the rest are worked out when they are. A mound can be hundreds of metres wide)
        let cs: HashSet<CKey> = self.known.keys().chain(self.clusters.keys()).copied().collect();
        let mut keys = Vec::new();
        for c in cs {
            let at = [c.0, c.1, c.2];
            if (0..3).any(|k| at[k] * CL > b[k] || at[k] * CL + CL <= a[k]) {
                continue;
            }
            // (one not tracked now is looked at again when it is)
            if !self.clusters.contains_key(&c) {
                self.known.remove(&c);
                continue;
            }
            for i in 0..CL * CL * CL {
                let k = [at[0] * CL + i % CL, at[1] * CL + i / (CL * CL), at[2] * CL + (i / CL) % CL];
                if (0..3).all(|q| k[q] >= a[q] && k[q] <= b[q]) {
                    keys.push((k[0], k[1], k[2]));
                }
            }
        }
        keys.sort_unstable();
        self.changed(&keys, false);
        self.forget.extend(keys);
    }

    /// Is cluster `c` drawn near (inside the near reach and every chunk of it meshed)?
    pub fn shown(&self, c: CKey) -> bool {
        self.clusters.get(&c).is_some_and(|cl| cl.on)
    }

    /// Clusters tracked that hold something.
    pub fn clusters(&self) -> impl Iterator<Item = CKey> + '_ {
        self.clusters.iter().filter(|(_, c)| !c.keys.is_empty()).map(|(k, _)| *k)
    }

    /// Mesh memory (MB) the tracked chunks come to.
    fn weight(&self) -> f32 {
        (self.done.len() + self.undone) as f32 * self.chunk_mb
    }

    /// Is cluster `c` tracked?
    pub fn has(&self, c: CKey) -> bool {
        self.clusters.contains_key(&c)
    }

    /// What becomes of an old mesh of chunk `k` now its cluster is tracked anew: `Some(true)` the mesher makes that
    /// chunk's mesh again, `Some(false)` nothing is left there to mesh (a blast took it) and the cluster's other
    /// meshes are in, `None` not known yet.
    pub fn remakes(&self, k: Key) -> Option<bool> {
        let cl = self.clusters.get(&cluster_of(k))?;
        if cl.keys.contains(&k) {
            Some(true)
        } else if cl.keys.iter().all(|k| self.done.contains(k)) {
            Some(false)
        } else {
            None
        }
    }

    /// Work still queued or running (for tests and load screens).
    pub fn pending(&self) -> usize {
        self.inflight.len() + self.urgent.len() + self.clusters.values().flat_map(|c| c.keys.iter()).filter(|k| !self.done.contains(k)).count()
    }

    /// One step: track the clusters around the camera (`cam` global metres), send a batch to the worker if it is
    /// free, and take back what it finished. `origin` is the window origin (global cells) for the fill overrides.
    pub fn step(&mut self, store: &Store, cam: [f32; 3], origin: (i32, i32, i32)) -> Vec<NearMesh> {
        let mut out = Vec::new();
        while let Ok(v) = self.rx.try_recv() {
            self.busy = false;
            for m in v {
                self.inflight.remove(&m.key);
                let redo = self.redo.remove(&m.key);
                // (its cluster went, or holds nothing there any more, while it was made: a mesh of what stood before)
                if !self.clusters.get(&cluster_of(m.key)).is_some_and(|c| c.keys.contains(&m.key)) {
                    continue;
                }
                if redo {
                    self.urgent.push(m.key);
                }
                if self.done.insert(m.key) {
                    self.undone = self.undone.saturating_sub(1);
                }
                out.push(m);
            }
        }
        // (the reach may have room to grow back, or too much in it, though the camera stands still)
        let look = self.reach < FINE_REACH && self.grow_at.elapsed() > REACH_AGAIN || self.weight() > NEAR_MB && self.reach > MIN_REACH;
        if look {
            self.grow_at = Instant::now();
        }
        let moved = look || self.tracked_at.map_or(true, |t| (0..3).any(|a| (t[a] - cam[a]).abs() > 1.0));
        if moved || !out.is_empty() {
            self.track(store, cam, moved);
        }
        let now = Instant::now();
        let mut i = 0;
        while i < self.later.len() {
            if self.later[i].0 <= now {
                let k = self.later.swap_remove(i).1;
                if self.clusters.get(&cluster_of(k)).is_some_and(|c| c.keys.contains(&k)) && !self.urgent.contains(&k) {
                    self.urgent.push(k);
                }
            } else {
                i += 1;
            }
        }
        if !self.busy {
            self.send(store, cam, origin);
        }
        out
    }

    /// Mesh everything inside the near reach now, on all cores (start-up: the first frame shows the world whole).
    pub fn prime(&mut self, store: &Store, cam: [f32; 3], origin: (i32, i32, i32)) -> Vec<NearMesh> {
        // (the reach settled on what stands here first: at the full reach a start beside a tower meshed 3 GB)
        for _ in 0..(FINE_REACH - MIN_REACH) as usize {
            let r = self.reach;
            self.track(store, cam, true);
            if self.tracked_at.is_some() && self.reach >= r {
                break;
            }
        }
        let keys: Vec<Key> = self.clusters.values().filter(|c| c.inside).flat_map(|c| c.keys.iter().copied()).filter(|k| !self.done.contains(k)).collect();
        let (view, fill) = snapshot(store, &keys, origin);
        let occ = crate::occ::Occ::default();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let out = crate::lod::par_map(threads, &keys, |&k| sealed(mesh_key(&view, k, &fill, &occ)));
        for m in &out {
            self.done.insert(m.key);
        }
        self.track(store, cam, true);
        out
    }

    /// Note the clusters around the camera (`scan`: it moved, look for new and far ones), and which are drawn near.
    fn track(&mut self, store: &Store, cam: [f32; 3], scan: bool) {
        if scan {
            self.tracked_at = Some(cam);
            let s = CLC as f32 * VS;
            let reach = self.reach;
            // (the margins shrink with the reach)
            let (ahead, drop) = (AHEAD * reach / FINE_REACH, DROP * reach / FINE_REACH);
            let r = ((reach + ahead) / s).ceil() as i32 + 1;
            let c0 = [0, 1, 2].map(|k| (cam[k] / s).floor() as i32);
            let mut new_c: Vec<(f32, CKey)> = Vec::new();
            for y in -r..=r {
                for z in -r..=r {
                    for x in -r..=r {
                        let c = (c0[0] + x, c0[1] + y, c0[2] + z);
                        let d = dist(c, cam);
                        if self.clusters.contains_key(&c) || d > reach + ahead {
                            continue;
                        }
                        new_c.push((d, c));
                    }
                }
            }
            // what a new cluster holds, worked out on the pool, nearest first and a bounded number a frame (round 8:
            // after a scar cleared them, 51 ms in one frame); the rest are picked up by the next frames' scans
            new_c.sort_by(|a, b| a.0.total_cmp(&b.0));
            let need: Vec<CKey> = new_c.iter().map(|e| e.1).filter(|c| !self.known.contains_key(c)).collect();
            let capped = need.len() > NEW_PER_FRAME;
            let need = &need[..need.len().min(NEW_PER_FRAME)];
            let mut res: Vec<Vec<Key>> = vec![Vec::new(); need.len()];
            smokesteel_core::pool::par_each(&mut res, |i, out| *out = content(store, need[i]));
            for (c, v) in need.iter().zip(res) {
                self.known.insert(*c, v);
            }
            for (_, c) in new_c {
                let Some(keys) = self.known.get(&c).cloned() else { continue };
                self.undone += keys.iter().filter(|k| !self.done.contains(k)).count();
                self.clusters.insert(c, Cl { keys, inside: false, on: false });
            }
            if capped {
                self.tracked_at = None;
            }
            let far: Vec<CKey> = self.clusters.keys().copied().filter(|&c| dist(c, cam) > reach + drop).collect();
            for c in far {
                if let Some(cl) = self.clusters.remove(&c) {
                    for k in cl.keys {
                        if !self.done.remove(&k) {
                            self.undone = self.undone.saturating_sub(1);
                        }
                        self.dropped.push(k);
                    }
                }
            }
        }
        let done = &self.done;
        let reach = self.reach;
        let mut inside_n = 0;
        for (&c, cl) in self.clusters.iter_mut() {
            if cl.keys.is_empty() {
                continue;
            }
            let d = dist(c, cam);
            if d < reach {
                cl.inside = true;
            } else if d > reach + LEAVE {
                cl.inside = false;
            }
            if cl.inside {
                inside_n += cl.keys.len();
            }
            if !cl.inside {
                cl.on = false;
            } else if !cl.on && cl.keys.iter().all(|k| done.contains(k)) {
                cl.on = true;
            }
        }
        // the reach breathes with density: in by 2 m while over the budget, out again well under it (a new scan
        // follows the change)
        if scan {
            let old = self.reach;
            let mb = self.weight();
            let tried = self.limit.is_some_and(|(p, r)| old + 2.0 >= r && (0..3).map(|k| (p[k] - cam[k]).powi(2)).sum::<f32>() < 64.0);
            if inside_n > MAX_CHUNKS || mb > NEAR_MB {
                self.limit = Some((cam, old));
                self.reach = (self.reach - 2.0).max(MIN_REACH);
            } else if inside_n < MAX_CHUNKS * 2 / 3 && mb < NEAR_MB * 0.6 && !tried {
                self.reach = (self.reach + 2.0).min(FINE_REACH);
            }
            if self.reach != old {
                self.tracked_at = None;
            }
        }
    }

    fn send(&mut self, store: &Store, cam: [f32; 3], origin: (i32, i32, i32)) {
        let mut keys: Vec<Key> = Vec::new();
        for k in std::mem::take(&mut self.urgent) {
            if self.inflight.contains(&k) {
                self.redo.insert(k);
            } else if self.clusters.get(&cluster_of(k)).is_some_and(|c| c.keys.contains(&k)) && !keys.contains(&k) {
                keys.push(k);
            }
        }
        let urgent = !keys.is_empty();
        if self.undone > 0 {
        let mut todo: Vec<(f32, Key)> = self
            .clusters
            .iter()
            .flat_map(|(c, cl)| cl.keys.iter().map(move |k| (*c, *k)))
            .filter(|(_, k)| !self.done.contains(k) && !self.inflight.contains(k) && !keys.contains(k))
            .map(|(c, k)| (dist(c, cam), k))
            .collect();
        if !todo.is_empty() {
            todo.sort_by(|a, b| a.0.total_cmp(&b.0));
            let n = if urgent { 8 } else { BATCH };
            keys.extend(todo.into_iter().take(n).map(|e| e.1));
        }
        }
        if keys.is_empty() && self.forget.is_empty() {
            return;
        }
        let (view, fill) = snapshot(store, &keys, origin);
        for k in &keys {
            self.inflight.insert(*k);
        }
        let req = Req { keys, view, fill, forget: std::mem::take(&mut self.forget) };
        if self.tx.send(req).is_ok() {
            self.busy = true;
        }
    }
}

/// The store chunks of cluster `c` that can hold a surface: a structure reaches near them or they or a neighbour
/// were edited (only natural ground otherwise, which the ground tiles draw).
fn content(store: &Store, c: CKey) -> Vec<Key> {
    let mut v = Vec::new();
    for y in 0..CL {
        for z in 0..CL {
            for x in 0..CL {
                let k = (c.0 * CL + x, c.1 * CL + y, c.2 * CL + z);
                if chunk_content(store, k) {
                    v.push(k);
                }
            }
        }
    }
    v
}

fn chunk_content(store: &Store, k: Key) -> bool {
    let o = [k.0 * SC, k.1 * SC, k.2 * SC];
    for dy in -1..=1 {
        for dz in -1..=1 {
            for dx in -1..=1 {
                if store.edited.contains_key(&(k.0 + dx, k.1 + dy, k.2 + dz)) {
                    return true;
                }
            }
        }
    }
    let (lo, hi) = (o.map(|v| v - PAD), o.map(|v| v + SC + PAD));
    !store.terrain.structures.overlapping(lo, hi).is_empty() || !store.terrain.heaps_in(lo, hi).is_empty()
}

/// Distance (m) from global point `p` to the nearest point of cluster `c`.
pub fn dist(c: CKey, p: [f32; 3]) -> f32 {
    let s = CLC as f32 * VS;
    let lo = [c.0 as f32 * s, c.1 as f32 * s, c.2 as f32 * s];
    let mut d2 = 0.0;
    for k in 0..3 {
        let q = p[k].clamp(lo[k], lo[k] + s);
        d2 += (p[k] - q) * (p[k] - q);
    }
    d2.sqrt()
}

/// What a batch needs from the store: the edited chunks and marks around its chunks (the sky rays reach two chunks
/// out), and the live fill overrides as global cells.
fn snapshot(store: &Store, keys: &[Key], origin: (i32, i32, i32)) -> (Store, HashMap<(i32, i32, i32), f32>) {
    let mut view = Store { terrain: store.terrain.clone(), edited: HashMap::new(), saved: Vec::new(), marks: HashMap::new() };
    for k in keys {
        for dy in -2..=2 {
            for dz in -2..=2 {
                for dx in -2..=2 {
                    let n = (k.0 + dx, k.1 + dy, k.2 + dz);
                    if let Some(c) = store.edited.get(&n) {
                        view.edited.entry(n).or_insert_with(|| c.clone());
                    }
                    if dx.abs() <= 1 && dy.abs() <= 1 && dz.abs() <= 1 {
                        if let Some(m) = store.marks.get(&n) {
                            view.marks.entry(n).or_insert_with(|| m.clone());
                        }
                    }
                }
            }
        }
    }
    let mut fill = HashMap::new();
    if !keys.is_empty() {
        let set: HashSet<Key> = keys.iter().copied().collect();
        for (i, f) in crate::pmesh::fill_snapshot() {
            let (x, y, z) = smokesteel_core::world::xyz(i);
            let g = (x + origin.0, y + origin.1, z + origin.2);
            let k = Store::key_of(g.0, g.1, g.2);
            // a cell's fill also moves vertices just past its chunk: take the neighbours' too
            let near = (-1..=1).any(|dy| (-1..=1).any(|dz| (-1..=1).any(|dx| set.contains(&(k.0 + dx, k.1 + dy, k.2 + dz)))));
            if near {
                fill.insert(g, f);
            }
        }
    }
    (view, fill)
}

fn worker(terrain: Arc<Terrain>, rx: mpsc::Receiver<Req>, tx: mpsc::Sender<Vec<NearMesh>>) {
    let _ = terrain;
    let occ = crate::occ::Occ::default();
    let threads = (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).clamp(2, 6);
    while let Ok(req) = rx.recv() {
        occ.forget(&req.forget);
        let t = Instant::now();
        let out = crate::lod::par_map(threads, &req.keys, |&k| sealed(mesh_key(&req.view, k, &req.fill, &occ)));
        *LAST.lock().unwrap() = (t.elapsed().as_secs_f32() * 1e3, out.len());
        if tx.send(out).is_err() {
            return;
        }
    }
}

/// Where a chunk's cells come from while reading the padded grid.
enum Src<'a> {
    Edited(&'a Chunk),
    Gen,
}

/// Mesh store chunk `k` in metres from its corner.
/// Packed for upload on the worker (`MeshData::seal`).
fn sealed(mut m: NearMesh) -> NearMesh {
    m.opaque.seal();
    m.glass.seal();
    m
}

fn mesh_key(view: &Store, k: Key, fill: &HashMap<(i32, i32, i32), f32>, occ: &crate::occ::Occ) -> NearMesh {
    let mut out = NearMesh { key: k, opaque: MeshData::default(), glass: MeshData::default() };
    let o = [k.0 * SC, k.1 * SC, k.2 * SC];
    // the chunk and its margin: the 27 chunks around, each edited (stored cells) or generated (structures, then the
    // terrain one column at a time)
    let srcs: Vec<Src> = (0..27)
        .map(|i| {
            let (dx, dy, dz) = (i % 3 - 1, i / 9 - 1, (i / 3) % 3 - 1);
            let n = (k.0 + dx, k.1 + dy, k.2 + dz);
            match view.edited.get(&n) {
                Some(c) => Src::Edited(c),
                None => Src::Gen,
            }
        })
        .collect();
    let np = SC + 2 * PAD;
    let lo = [o[0] - PAD, o[1] - PAD, o[2] - PAD];
    let mut g = vec![0u8; (np * np * np) as usize];
    // the structures over the padded box, stamped shape by shape (255 = none there)
    let mut built = vec![255u8; (np * np * np) as usize];
    for s in view.terrain.structures.overlapping(lo, [lo[0] + np, lo[1] + np, lo[2] + np]) {
        s.stamp(lo, [np, np, np], &mut built);
    }
    // (bricks a mega missile or a coarse break-off took out are air: without this a hole made from afar grew back as the
    // camera came near)
    view.terrain.void_filter(lo, [np, np, np], &mut built);
    let mut any = false;
    let t = &view.terrain;
    let heaps = t.heaps_in(lo, [lo[0] + np, lo[1] + np, lo[2] + np]);
    for z in 0..np {
        for x in 0..np {
            let (gx, gz) = (lo[0] + x, lo[2] + z);
            let (sx, sz) = ((gx - o[0]).div_euclid(SC) + 1, (gz - o[2]).div_euclid(SC) + 1);
            let mut col: Option<smokesteel_core::terrain::Column> = None;
            // a big-event scar levelled what stood above this height (worked out once a column, when needed)
            let mut cut: Option<Option<smokesteel_core::terrain::Cut>> = None;
            for y in 0..np {
                let gy = lo[1] + y;
                let sy = (gy - o[1]).div_euclid(SC) + 1;
                let src = &srcs[(sx + 3 * sz + 9 * sy) as usize];
                let mut m = match src {
                    Src::Edited(c) => c.get(gx.rem_euclid(SC), gy.rem_euclid(SC), gz.rem_euclid(SC)),
                    Src::Gen => {
                        let mut m = Some(built[(x + np * (z + np * y)) as usize]).filter(|&v| v != 255);
                        if m.is_some() {
                            let (fx, fz) = ((gx as f32 + 0.5) * VS, (gz as f32 + 0.5) * VS);
                            let c = *cut.get_or_insert_with(|| t.scar_cut(fx, fz, t.height(fx, fz)));
                            if c.is_some_and(|c| c.has((gy as f32 + 0.5) * VS)) {
                                m = None;
                            }
                        }
                        match m {
                            Some(m) => m,
                            None => {
                                let (fx, fz) = ((gx as f32 + 0.5) * VS, (gz as f32 + 0.5) * VS);
                                let c = col.get_or_insert_with(|| t.column(fx, fz));
                                t.mat_below(c, fx, fz, c.h - (gy as f32 + 0.5) * VS)
                            }
                        }
                    }
                };
                if m == 0 && matches!(src, Src::Gen) {
                    m = heaps.iter().find(|h| h.has(gx, gy, gz)).map_or(0, |h| h.mat);
                }
                if m != 0 && !material(m).smooth {
                    any = true;
                }
                g[(x + np * (z + np * y)) as usize] = m;
            }
        }
    }
    if !any {
        return out;
    }
    let get = |x: i32, y: i32, z: i32| {
        let (a, b, c) = (x + PAD, y + PAD, z + PAD);
        if a < 0 || b < 0 || c < 0 || a >= np || b >= np || c >= np {
            0
        } else {
            g[(a + np * (c + np * b)) as usize]
        }
    };
    let own = view.marks.get(&k);
    let mark = |x: i32, y: i32, z: i32| -> (u8, u8) {
        let li = |x: i32, y: i32, z: i32| (x.rem_euclid(SC) + SC * (z.rem_euclid(SC) + SC * y.rem_euclid(SC))) as usize;
        if (0..SC).contains(&x) && (0..SC).contains(&y) && (0..SC).contains(&z) {
            return own.map_or((0, 0), |m| (m.crack[li(x, y, z)], m.burn[li(x, y, z)]));
        }
        let (gx, gy, gz) = (o[0] + x, o[1] + y, o[2] + z);
        view.marks.get(&Store::key_of(gx, gy, gz)).map_or((0, 0), |m| (m.crack[li(gx, gy, gz)], m.burn[li(gx, gy, gz)]))
    };
    let col = |x: i32, y: i32, z: i32, m: u8| {
        if material(m).smooth {
            return color_of(m, 128, 0, 0);
        }
        let (c, b) = mark(x, y, z);
        color_of(m, shade_for(m, o[0] + x, o[1] + y, o[2] + z), c, b)
    };
    let fill_fn = |x: i32, y: i32, z: i32, m: u8| {
        let mut f = if fill.is_empty() { 1.0 } else { fill.get(&(o[0] + x, o[1] + y, o[2] + z)).copied().unwrap_or(1.0) };
        if material(m).ignite > 0.0 {
            let (_, b) = mark(x, y, z);
            f = f.min(1.0 - 0.45 * b as f32 / 15.0);
        }
        f
    };
    let src = crate::occ::Src { store: view, occ };
    let block = crate::occ::Block::around(&src, o, [o[0] + SC, o[1] + SC, o[2] + SC]);
    let om = [o[0] as f32 * VS, o[1] as f32 * VS, o[2] as f32 * VS];
    let sky = |p: [f32; 3], n: [f32; 3]| block.vis([p[0] + om[0], p[1] + om[1], p[2] + om[2]], n);
    let mut bed = MeshData::default();
    crate::mesh::mesh_styled(&get, true, &col, &fill_fn, Some(&sky), 0, 0, 0, SC, SC, SC, [0.0; 3], false, &mut out.opaque, &mut out.glass, Some(&mut bed));
    let b = out.opaque.verts.len() as u32;
    out.opaque.verts.extend(bed.verts);
    out.opaque.idx.extend(bed.idx.iter().map(|i| i + b));
    out
}

#[cfg(test)]
mod void_tests {
    use super::*;

    /// A hole blown in a building from far away (voided bricks, no stored cells) is a hole up close too
    /// (play-test 2026-12-22: the cut part grew back as the player came near).
    #[test]
    fn voided_bricks_stay_gone_up_close() {
        let t = std::sync::Arc::new(smokesteel_core::terrain::Terrain::new(smokesteel_core::terrain::TerrainDesc::outskirts()));
        let view = Store { terrain: t.clone(), edited: HashMap::new(), saved: Vec::new(), marks: Default::default() };
        // a chunk of a tall building with something in it
        let s = t.structures.list.iter().max_by_key(|s| s.hi[1] - s.lo[1]).unwrap();
        let cy = (s.lo[1] + s.hi[1]) / 2;
        let mut found = None;
        for x in (s.lo[0]..s.hi[0]).step_by(SC as usize) {
            let k = (x.div_euclid(SC), cy.div_euclid(SC), s.lo[2].div_euclid(SC));
            if !mesh_key(&view, k, &HashMap::new(), &crate::occ::Occ::default()).opaque.idx.is_empty() {
                found = Some(k);
                break;
            }
        }
        let k = found.expect("a wall chunk");
        // it and all round it
        let b = smokesteel_core::world::CS;
        let r = SC / b;
        let mut v = Vec::new();
        for y in -r..2 * r {
            for z in -r..2 * r {
                for x in -r..2 * r {
                    v.push((0u8, [k.0 * r + x, k.1 * r + y, k.2 * r + z]));
                }
            }
        }
        t.add_voids(&v);
        let m = mesh_key(&view, k, &HashMap::new(), &crate::occ::Occ::default());
        assert!(m.opaque.idx.is_empty() && m.glass.idx.is_empty(), "the hole is empty");
    }
}
