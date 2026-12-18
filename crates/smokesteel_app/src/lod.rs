//! Far LOD for what the terrain heightfield cannot show (ENGINE-SPEC `[bigworld]` detail rings): buildings,
//! landmarks and the player's own building or wreckage outside the voxel window, drawn as coarse voxel meshes out to
//! the view distance.
//!
//! The world is cut into clusters of 4³ store chunks (6.4 m). A cluster has content when a structure reaches into it
//! or it holds an edited chunk. Each content chunk is reduced once to an 8³ grid of 20 cm cells (cached; only the
//! parts above the natural ground count, so the heightfield is not drawn twice), and a cluster is meshed from those at
//! 20, 40 or 80 cm by its distance from the camera. Inside `FINE_REACH` the near mesher (`near.rs`) draws the store at
//! full 5 cm detail instead; the far mesh of a cluster is still built there (at 20 cm) so it is ready when the camera
//! walks away, and the renderer cross-fades between the two. All of it runs on a worker thread.

use crate::mesh::{mesh_grid, MeshData};
use smokesteel_core::material::color_of;
use smokesteel_core::store::{Chunk, Key, Store, SC};
use smokesteel_core::terrain::Terrain;
use smokesteel_core::world::VS;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};

/// Store chunks per cluster edge, and cells per cluster edge.
pub const CL: i32 = 4;
pub const CLC: i32 = CL * SC;
/// Fine cells per 20 cm cell, and 20 cm cells per store chunk edge.
const BASE: i32 = 4;
const N0: i32 = SC / BASE;

pub type CKey = (i32, i32, i32);

/// Distance (m) out to which the near mesher draws full 5 cm voxels.
pub const FINE_REACH: f32 = 40.0;
/// Far LOD clusters of tall structures are built this close (m); past it their stand-in is drawn.
pub const TALL_REACH: f32 = crate::standin::STANDIN_M + 30.0;
/// Clusters a worker batch rebuilds after a change, and for level changes.
const STALE_BATCH: usize = 16;
const LEVEL_BATCH: usize = 32;
/// Changed clusters nearer than `FINE_REACH` less this (m) keep their old far mesh until the camera comes this close
/// to the edge.
const STALE_MARGIN_M: f32 = 10.0;

/// Far detail level for a cluster `d` m from the camera: 1 = 20 cm (also inside `FINE_REACH`, where the near mesher
/// draws instead), 2 = 40 cm, 3 = 80 cm. `cur` adds hysteresis so a cluster on a boundary does not flip every frame.
pub fn level_for(d: f32, cur: Option<u8>) -> u8 {
    let edge = [170.0f32, 520.0];
    let mut l = 1u8;
    for (k, &e) in edge.iter().enumerate() {
        let h = 12.0;
        let slack = match cur {
            Some(c) if c as usize > k + 1 => -h,
            Some(_) => h,
            None => 0.0,
        };
        if d > e + slack {
            l = k as u8 + 2;
        }
    }
    l
}

struct Req {
    builds: Vec<(CKey, u8)>,
    edited: HashMap<Key, Chunk>,
    forget: Vec<Key>,
    forget_cl: HashSet<CKey>,
}

pub struct Built {
    pub key: CKey,
    pub level: u8,
    pub mesh: MeshData,
}

/// Worker timing of the last batch (ms): chunk reduction, fine grids, meshing; clusters built.
pub static LAST: std::sync::Mutex<([f32; 3], usize)> = std::sync::Mutex::new(([0.0; 3], 0));

/// Main-thread side: what is built at which level, and the worker's channels.
pub struct Lod {
    tx: mpsc::Sender<Req>,
    rx: mpsc::Receiver<Vec<Built>>,
    busy: bool,
    /// Level each cluster's uploaded mesh was built at.
    pub level: HashMap<CKey, u8>,
    /// Clusters that hold something to draw.
    pub content: HashSet<CKey>,
    /// Clusters whose chunks changed since they were built.
    stale: HashSet<CKey>,
    /// Chunks to drop from the worker's cache with the next request.
    forget: Vec<Key>,
    forget_cl: HashSet<CKey>,
    /// Tall structures (stand-ins far, `standin.rs`): their cluster boxes, inclusive.
    tall: Vec<([i32; 3], [i32; 3])>,
    /// Camera at the last full scan, and that scan's clusters still to build (nearest last); `todo_full` when the
    /// scan had more than it kept.
    tall_at: Option<[f32; 3]>,
    todo: Vec<(f32, CKey, u8)>,
    todo_full: bool,
    /// Number of structures the content set was built from (a new map rebuilds it).
    planned: Option<usize>,
}

impl Lod {
    pub fn new(terrain: Arc<Terrain>) -> Lod {
        let (tx, wrx) = mpsc::channel::<Req>();
        let (wtx, rx) = mpsc::channel::<Vec<Built>>();
        std::thread::Builder::new()
            .name("smokesteel-lod".into())
            .spawn(move || worker(terrain, wrx, wtx))
            .expect("lod worker");
        Lod { tx, rx, busy: false, level: HashMap::new(), content: HashSet::new(), stale: HashSet::new(), forget: Vec::new(), forget_cl: HashSet::new(), tall: Vec::new(), tall_at: None, todo: Vec::new(), todo_full: false, planned: None }
    }

    /// The generator changed over global cell box `lo..hi` (a big-event scar): clusters with content there are
    /// built again, their chunks reduced again.
    pub fn region_changed(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        let mut tall_hit = Vec::new();
        for &(a, b) in &self.tall {
            for y in a[1].max(lo[1].div_euclid(CLC))..=b[1].min((hi[1] - 1).div_euclid(CLC)) {
                for z in a[2].max(lo[2].div_euclid(CLC))..=b[2].min((hi[2] - 1).div_euclid(CLC)) {
                    for x in a[0].max(lo[0].div_euclid(CLC))..=b[0].min((hi[0] - 1).div_euclid(CLC)) {
                        if self.level.contains_key(&(x, y, z)) {
                            tall_hit.push((x, y, z));
                        }
                    }
                }
            }
        }
        let hit: Vec<CKey> = self
            .content
            .iter()
            .copied()
            .chain(tall_hit)
            .filter(|c| {
                let o = [c.0 * CLC, c.1 * CLC, c.2 * CLC];
                (0..3).all(|a| o[a] < hi[a] && o[a] + CLC > lo[a])
            })
            .collect();
        // whole clusters (with their ring) are forgotten on the worker: a 400 m hole through a 4 km tower hit 1500
        // clusters, and listing their 324k chunk keys here cost 36-50 ms on the main thread
        for c in hit {
            self.stale.insert(c);
            self.forget_cl.insert(c);
        }
    }

    /// Does cluster `c` get a far mesh (a structure or an edit reaches into it)?
    pub fn has_content(&self, c: CKey) -> bool {
        self.content.contains(&c) || self.in_tall(c)
    }

    fn in_tall(&self, c: CKey) -> bool {
        let c = [c.0, c.1, c.2];
        self.tall.iter().any(|(a, b)| (0..3).all(|k| c[k] >= a[k] && c[k] <= b[k]))
    }

    /// Clusters of tall structures within `STANDIN_M` (+ a margin) of `cam`.
    fn near_tall(&self, cam: [f32; 3]) -> Vec<CKey> {
        let mut out = Vec::new();
        for &(a, b) in &self.tall {
            let (lo, hi) = (a.map(|v| v * CLC), b.map(|v| (v + 1) * CLC));
            if crate::standin::dist_box(lo, hi, cam) > TALL_REACH {
                continue;
            }
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    for x in a[0]..=b[0] {
                        if dist((x, y, z), cam) <= TALL_REACH {
                            out.push((x, y, z));
                        }
                    }
                }
            }
        }
        out
    }

    /// Forget that cluster `c` was built (its mesh was dropped: it is built again when wanted).
    pub fn drop_level(&mut self, c: CKey) {
        self.level.remove(&c);
    }

    /// Is cluster `c` part of a tall structure and past the reach where its stand-in takes over (its mesh is dropped)?
    pub fn tall_far(&self, c: CKey, cam: [f32; 3]) -> bool {
        !self.content.contains(&c) && self.in_tall(c) && dist(c, cam) > TALL_REACH + 20.0
    }

    /// One step: note chunks the store saved, send a batch of clusters to (re)build if the worker is free, and take
    /// back what it finished. `cam` is the camera in global metres.
    pub fn step(&mut self, store: &mut Store, cam: [f32; 3]) -> Vec<Built> {
        // (placed buildings bump the version: plan again with them)
        let plan_key = store.terrain.structures.list.len() + (store.terrain.structures.version() << 32);
        if self.planned != Some(plan_key) {
            self.planned = Some(plan_key);
            self.content.clear();
            self.tall.clear();
            self.tall_at = None;
            for s in &store.terrain.structures.all() {
                let a = [0, 1, 2].map(|k| s.lo[k].div_euclid(CLC));
                let b = [0, 1, 2].map(|k| (s.hi[k] - 1).div_euclid(CLC));
                // a tall structure's clusters are listed only near it (a downtown is ~170k clusters; far away its
                // stand-in is drawn, `standin.rs`)
                if crate::standin::is_tall(s) {
                    self.tall.push((a, b));
                    continue;
                }
                for y in a[1]..=b[1] {
                    for z in a[2]..=b[2] {
                        for x in a[0]..=b[0] {
                            self.content.insert((x, y, z));
                        }
                    }
                }
            }
            for k in store.edited.keys() {
                self.content.insert(cluster_of(*k));
            }
        }
        for k in std::mem::take(&mut store.saved) {
            let c = cluster_of(k);
            self.content.insert(c);
            self.stale.insert(c);
            self.forget.push(k);
        }
        let mut out = Vec::new();
        while let Ok(v) = self.rx.try_recv() {
            self.busy = false;
            out.extend(v);
        }
        // note what arrived before choosing the next batch (else the same clusters were asked for twice)
        for b in &out {
            self.level.insert(b.key, b.level);
        }
        if !self.busy {
            // nearest clusters whose level is wrong, or that changed. Levels follow the camera, so the full scan runs
            // when it moved 16 m (or the last scan's list ran out); between scans only changed clusters are looked at
            // (a downtown near the camera is ~100k clusters: 8-11 ms a scan)
            let moved = self.tall_at.map_or(true, |p: [f32; 3]| (0..3).map(|k| (p[k] - cam[k]).powi(2)).sum::<f32>() > 256.0);
            if moved || self.todo.is_empty() && self.todo_full {
                self.tall_at = Some(cam);
                self.todo_full = false;
                let near_tall = self.near_tall(cam);
                let mut list = Vec::new();
                for c in self.content.iter().copied().chain(near_tall) {
                    let d = dist(c, cam);
                    if d > crate::far::REACH {
                        continue;
                    }
                    let cur = self.level.get(&c).copied();
                    let l = level_for(d, cur);
                    if cur != Some(l) {
                        list.push((d, c, l));
                    }
                }
                // the nearest kept, nearest last (popped first)
                list.sort_by(|a, b| a.0.total_cmp(&b.0));
                self.todo_full = list.len() > LEVEL_BATCH * 64;
                list.truncate(LEVEL_BATCH * 64);
                list.reverse();
                self.todo = list;
            }
            let mut want: Vec<(f32, CKey, u8)> = Vec::new();
            // a changed cluster well inside the near mesher's reach is drawn at 5 cm: its far mesh waits until the
            // camera nears the edge (a burning house beside the player re-sent its ring of store chunks to the worker
            // every batch: 5-8 ms a frame of copying). Changed clusters first (round 6: an edited cluster the camera
            // flew away from waited behind level changes while its near meshes were gone: an empty spot for a moment)
            for &c in &self.stale {
                let d = dist(c, cam);
                if d > crate::far::REACH {
                    continue;
                }
                let cur = self.level.get(&c).copied();
                if cur.is_none() || d > FINE_REACH - STALE_MARGIN_M {
                    want.push((d - 1e5, c, level_for(d, cur)));
                }
            }
            if want.is_empty() {
                while want.len() < LEVEL_BATCH {
                    let Some((d, c, l)) = self.todo.pop() else { break };
                    // (built meanwhile at that level: skip)
                    if self.level.get(&c) != Some(&l) {
                        want.push((d, c, l));
                    }
                }
            }
            if !want.is_empty() || !self.forget.is_empty() || !self.forget_cl.is_empty() {
                want.sort_by(|a, b| a.0.total_cmp(&b.0));
                // small batches so a change (a big-event scar) waits at most one short batch: changed clusters go on
                // their own (round 11: 96 a batch took 0.3-0.7 s, and a scar's houses stood that long behind it)
                let changed = want.iter().take_while(|w| w.0 < -1e4).count();
                want.truncate(if changed > 0 { changed.min(STALE_BATCH) } else { LEVEL_BATCH });
                let mut edited = HashMap::new();
                for &(_, c, _) in &want {
                    self.stale.remove(&c);
                    // the cluster, its ring and the sky rays' reach
                    for y in -2..CL + 2 {
                        for z in -2..CL + 2 {
                            for x in -2..CL + 2 {
                                let k = (c.0 * CL + x, c.1 * CL + y, c.2 * CL + z);
                                if let Some(ch) = store.edited.get(&k) {
                                    edited.insert(k, ch.clone());
                                }
                            }
                        }
                    }
                }
                let req = Req { builds: want.iter().map(|w| (w.1, w.2)).collect(), edited, forget: std::mem::take(&mut self.forget), forget_cl: std::mem::take(&mut self.forget_cl) };
                if self.tx.send(req).is_ok() {
                    self.busy = true;
                }
            }
        }
        out
    }
}

pub fn cluster_of(k: Key) -> CKey {
    (k.0.div_euclid(CL), k.1.div_euclid(CL), k.2.div_euclid(CL))
}

/// Distance (m) from global point `p` to the nearest point of cluster `c`.
fn dist(c: CKey, p: [f32; 3]) -> f32 {
    let s = CLC as f32 * VS;
    let lo = [c.0 as f32 * s, c.1 as f32 * s, c.2 as f32 * s];
    let mut d2 = 0.0;
    for k in 0..3 {
        let q = p[k].clamp(lo[k], lo[k] + s);
        d2 += (p[k] - q) * (p[k] - q);
    }
    d2.sqrt()
}

type Grid = Option<Box<[u8]>>;

fn worker(terrain: Arc<Terrain>, rx: mpsc::Receiver<Req>, tx: mpsc::Sender<Vec<Built>>) {
    let mut cache: HashMap<Key, Grid> = HashMap::new();
    // occupancy for the baked sky light (its own cache: this thread's store view holds only nearby edits)
    let occ = crate::occ::Occ::default();
    let threads = (std::thread::available_parallelism().map_or(4, |n| n.get()) / 3).clamp(2, 4);
    while let Ok(req) = rx.recv() {
        for k in &req.forget {
            cache.remove(k);
        }
        occ.forget(&req.forget);
        if !req.forget_cl.is_empty() {
            // a chunk goes when its cluster or a neighbour of it was forgotten (its ring is read by that cluster's mesh)
            let hit = |k: &Key| {
                let c = cluster_of(*k);
                (-1..=1).any(|y| (-1..=1).any(|z| (-1..=1).any(|x| req.forget_cl.contains(&(c.0 + x, c.1 + y, c.2 + z)))))
            };
            cache.retain(|k, _| !hit(k));
            occ.retain(|k| !hit(k));
        }
        let view = Store { terrain: terrain.clone(), edited: req.edited, saved: Vec::new(), marks: Default::default() };
        // reduce the chunks not cached yet, in parallel (a set: a batch's rings hold ~20k keys, a list scan was quadratic)
        let tn = std::time::Instant::now();
        let mut need: Vec<Key> = Vec::new();
        let mut seen: std::collections::HashSet<Key> = std::collections::HashSet::new();
        // a cluster's own chunks and the ring around it (its mesh reads a margin past its edge, so neighbouring
        // clusters and the voxel window join without a seam)
        for &(c, _) in &req.builds {
            for y in -1..=CL {
                for z in -1..=CL {
                    for x in -1..=CL {
                        let k = (c.0 * CL + x, c.1 * CL + y, c.2 * CL + z);
                        if !cache.contains_key(&k) && seen.insert(k) {
                            need.push(k);
                        }
                    }
                }
            }
        }
        let t0 = std::time::Instant::now();
        let need_n = need.len();
        let grids = par_map(threads, &need, |&k| reduce(&view, k));
        for (k, g) in need.into_iter().zip(grids) {
            cache.insert(k, g);
        }
        let t1 = std::time::Instant::now();
        let t2 = t1;
        let cache_ref = &cache;
        let src = crate::occ::Src { store: &view, occ: &occ };
        let built = par_map(threads, &req.builds, |&(c, l)| {
            let mut mesh = mesh_cluster(cache_ref, c, l, &src);
            mesh.seal();
            Built { key: c, level: l, mesh }
        });
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f32() * 1e3;
        *LAST.lock().unwrap() = ([ms(t0, t1), ms(t1, t2), ms(t2, std::time::Instant::now())], built.len());
        if std::env::var("LODLOG").is_ok() {
            eprintln!("LODBATCH {:?} need {:.1} ms ({} chunks) verts {}", *LAST.lock().unwrap(), ms(tn, t0), need_n, built.iter().map(|b| b.mesh.vert_count()).sum::<usize>());
        }
        if tx.send(built).is_err() {
            return;
        }
    }
}

/// `f` over `items` on `n` scoped threads, results in order.
pub(crate) fn par_map<T: Sync, R: Send>(n: usize, items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.is_empty() {
        return Vec::new();
    }
    let per = items.len().div_ceil(n);
    std::thread::scope(|s| {
        let hs: Vec<_> = items.chunks(per).map(|part| s.spawn(|| part.iter().map(&f).collect::<Vec<R>>())).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    })
}

/// Chunk `k` as an 8³ grid of 20 cm cells holding what stands above the natural ground (None when nothing does).
fn reduce(view: &Store, k: Key) -> Grid {
    let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
    let n = N0 as usize;
    let mut counts: Vec<[u8; 2]> = vec![[0, 0]; n * n * n];
    let mut tally = |x: i32, y: i32, z: i32, m: u8, w: u8| {
        let i = ((x / BASE) + N0 * ((z / BASE) + N0 * (y / BASE))) as usize;
        let e = &mut counts[i];
        if e[1] == 0 || e[0] == m {
            e[0] = m;
            e[1] = e[1].saturating_add(w);
        } else {
            e[1] -= 1;
        }
    };
    let mut any = false;
    if let Some(ch) = view.edited.get(&k) {
        // an edited chunk: its solid cells above the natural ground surface
        let t = &view.terrain;
        for z in 0..SC {
            for x in 0..SC {
                let h = t.height((x0 + x) as f32 * VS + VS * 0.5, (z0 + z) as f32 * VS + VS * 0.5);
                let ystart = (((h / VS) as i32) - y0 + 1).clamp(0, SC);
                for y in ystart..SC {
                    let m = ch.get(x, y, z);
                    // natural ground (a heap, a crater rim) is drawn by the ground tiles
                    if m != 0 && !smokesteel_core::material::material(m).smooth {
                        tally(x, y, z, m, 1);
                        any = true;
                    }
                }
            }
        }
    } else {
        let lo = [x0, y0, z0];
        let structs = view.terrain.structures.overlapping(lo, [x0 + SC, y0 + SC, z0 + SC]);
        if structs.is_empty() {
            return None;
        }
        // what a big-event scar levelled is gone (per sampled column: the height nothing stands above)
        let t = &view.terrain;
        let cuts: Vec<Option<f32>> = (0..SC / 2)
            .flat_map(|z| (0..SC / 2).map(move |x| (x * 2, z * 2)))
            .map(|(x, z)| {
                let (wx, wz) = ((x0 + x) as f32 * VS + VS * 0.5, (z0 + z) as f32 * VS + VS * 0.5);
                t.scar_cut(wx, wz, t.height(wx, wz))
            })
            .collect();
        // bricks a coarse break-off or a mega missile took out (`coarse.rs` voids)
        let bs = smokesteel_core::coarse::B;
        let nb = SC / bs;
        let void: Vec<bool> = (0..nb * nb * nb)
            .map(|i| t.is_void([x0.div_euclid(bs) + i % nb, y0.div_euclid(bs) + i / (nb * nb), z0.div_euclid(bs) + (i / nb) % nb]))
            .collect();
        // structures alone, stamped prim by prim (a cell lookup each walked a skyscraper floor's prims: a downtown's
        // LOD batches took 0.1-1 s), then sampled every other cell (any wall or beam is at least 3 cells thick)
        let mut buf = vec![0u8; (SC * SC * SC) as usize];
        for s in &structs {
            s.stamp(lo, [SC, SC, SC], &mut buf);
        }
        for y in (0..SC).step_by(2) {
            for z in (0..SC).step_by(2) {
                for x in (0..SC).step_by(2) {
                    if cuts[(x / 2 + SC / 2 * (z / 2)) as usize].is_some_and(|c| (y0 + y) as f32 * VS > c) {
                        continue;
                    }
                    if void[(x / bs + nb * (z / bs + nb * (y / bs))) as usize] {
                        continue;
                    }
                    let m = buf[(x + SC * (z + SC * y)) as usize];
                    if m != 0 {
                        tally(x, y, z, m, 8);
                        any = true;
                    }
                }
            }
        }
    }
    if !any {
        return None;
    }
    let g: Box<[u8]> = counts.iter().map(|e| if e[1] >= 4 { e[0] } else { 0 }).collect();
    g.iter().any(|&m| m != 0).then_some(g)
}

/// Margin (cells of the mesh's own size) read past a cluster's edge.
const PAD: i32 = 2;

/// The grids of cluster `c`'s chunks and the ring around it in one padded grid of `n + 2 PAD` cells per edge
/// (`n` = cluster cells at `s` source cells per cell); `per` = cells per chunk edge in the source grids. Also the
/// cluster's own chunks that hold something.
fn gather(grids: &HashMap<Key, Grid>, c: CKey, per: i32, s: i32) -> (Vec<u8>, i32, Vec<(i32, i32, i32)>) {
    let n = CL * per / s;
    let np = n + 2 * PAD;
    let mut g = vec![0u8; (np * np * np) as usize];
    let mut own = Vec::new();
    for cy in -1..=CL {
        for cz in -1..=CL {
            for cx in -1..=CL {
                let Some(Some(grid)) = grids.get(&(c.0 * CL + cx, c.1 * CL + cy, c.2 * CL + cz)) else { continue };
                if (0..CL).contains(&cx) && (0..CL).contains(&cy) && (0..CL).contains(&cz) {
                    own.push((cx, cy, cz));
                }
                for y in 0..per {
                    let gy = (cy * per + y).div_euclid(s) + PAD;
                    if gy < 0 || gy >= np {
                        continue;
                    }
                    for z in 0..per {
                        let gz = (cz * per + z).div_euclid(s) + PAD;
                        if gz < 0 || gz >= np {
                            continue;
                        }
                        for x in 0..per {
                            let gx = (cx * per + x).div_euclid(s) + PAD;
                            if gx < 0 || gx >= np {
                                continue;
                            }
                            let m = grid[(x + per * (z + per * y)) as usize];
                            if m != 0 {
                                g[(gx + np * (gz + np * gy)) as usize] = m;
                            }
                        }
                    }
                }
            }
        }
    }
    (g, n, own)
}

/// Mesh cluster `c` at level `l` (cell 20 cm · 2^(l-1)) in metres from the cluster's corner: the same surface as
/// near (sloped roofs read as slopes, not stairs), glass drawn opaque.
fn mesh_cluster(cache: &HashMap<Key, Grid>, c: CKey, l: u8, src: &crate::occ::Src) -> MeshData {
    let s = 1i32 << (l - 1);
    let (g, n, own) = gather(cache, c, N0, s);
    let mut out = MeshData::default();
    if own.is_empty() {
        return out;
    }
    let np = n + 2 * PAD;
    let get = |x: i32, y: i32, z: i32| {
        let (x, y, z) = (x + PAD, y + PAD, z + PAD);
        if x < 0 || y < 0 || z < 0 || x >= np || y >= np || z >= np { 0 } else { g[(x + np * (z + np * y)) as usize] }
    };
    let col = |_: i32, _: i32, _: i32, m: u8| color_of(m, 128, 0, 0);
    let fill = |_: i32, _: i32, _: i32, _: u8| 1.0;
    if crate::pmesh::style() == 0 {
        let mut glass = MeshData::default();
        mesh_grid(&get, &col, 0, 0, 0, n, n, n, [0.0; 3], true, &mut out, &mut glass, None);
        let b = out.verts.len() as u32;
        out.verts.extend(glass.verts);
        out.idx.extend(glass.idx.iter().map(|i| i + b));
    } else {
        let (gx, gy, gz) = (c.0 * CLC, c.1 * CLC, c.2 * CLC);
        let block = crate::occ::Block::around(src, [gx, gy, gz], [gx + CLC, gy + CLC, gz + CLC]);
        let om = [gx as f32 * VS, gy as f32 * VS, gz as f32 * VS];
        let k = (BASE * s) as f32;
        let sky = |p: [f32; 3], nr: [f32; 3]| block.vis([p[0] * k + om[0], p[1] * k + om[1], p[2] * k + om[2]], nr);
        crate::pmesh::nets_box(&get, false, &col, &fill, [0, 0, 0], [n, n, n], [0.0; 3], false, Some(&sky), &mut out);
        crate::pmesh::nets_box(&get, false, &col, &fill, [0, 0, 0], [n, n, n], [0.0; 3], true, Some(&sky), &mut out);
    }
    let k = (BASE * s) as f32;
    for v in &mut out.verts {
        v.pos = [v.pos[0] * k, v.pos[1] * k, v.pos[2] * k];
    }
    out
}
