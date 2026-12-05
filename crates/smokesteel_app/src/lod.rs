//! Far LOD for what the terrain heightfield cannot show (ENGINE-SPEC `[bigworld]` detail rings): buildings,
//! landmarks and the player's own building or wreckage outside the voxel window, drawn as coarse voxel meshes out to
//! the view distance.
//!
//! The world is cut into clusters of 4³ store chunks (6.4 m). A cluster has content when a structure reaches into it
//! or it holds an edited chunk. Each content chunk is reduced once to an 8³ grid of 20 cm cells (cached; only the
//! parts above the natural ground count, so the heightfield is not drawn twice), and a cluster is meshed from those at
//! 20, 40 or 80 cm by its distance from the camera. All of it runs on a worker thread; the renderer uploads finished
//! meshes and draws them moved into the window's frame, hidden per pixel where the voxel window has real chunks (the
//! far terrain's flag), so walking up to a house swaps LOD for voxels without a seam.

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

/// Detail level for a cluster `d` m from the camera: 0 = 20 cm, 1 = 40 cm, 2 = 80 cm. `cur` adds hysteresis so a
/// cluster on a boundary does not flip every frame.
pub fn level_for(d: f32, cur: Option<u8>) -> u8 {
    let edge = [170.0f32, 520.0];
    let mut l = 0u8;
    for (k, &e) in edge.iter().enumerate() {
        let slack = match cur {
            Some(c) if c as usize > k => -12.0,
            Some(_) => 12.0,
            None => 0.0,
        };
        if d > e + slack {
            l = k as u8 + 1;
        }
    }
    l
}

struct Req {
    builds: Vec<(CKey, u8)>,
    edited: HashMap<Key, Chunk>,
    forget: Vec<Key>,
}

pub struct Built {
    pub key: CKey,
    pub level: u8,
    pub mesh: MeshData,
}

/// Main-thread side: what is built at which level, and the worker's channels.
pub struct Lod {
    tx: mpsc::Sender<Req>,
    rx: mpsc::Receiver<Vec<Built>>,
    busy: bool,
    /// Level each cluster's uploaded mesh was built at.
    pub level: HashMap<CKey, u8>,
    /// Clusters that hold something to draw.
    content: HashSet<CKey>,
    /// Clusters whose chunks changed since they were built.
    stale: HashSet<CKey>,
    /// Chunks to drop from the worker's cache with the next request.
    forget: Vec<Key>,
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
        Lod { tx, rx, busy: false, level: HashMap::new(), content: HashSet::new(), stale: HashSet::new(), forget: Vec::new(), planned: None }
    }

    /// One step: note chunks the store saved, send a batch of clusters to (re)build if the worker is free, and take
    /// back what it finished. `cam` is the camera in global metres.
    pub fn step(&mut self, store: &mut Store, cam: [f32; 3]) -> Vec<Built> {
        if self.planned != Some(store.terrain.structures.list.len()) {
            self.planned = Some(store.terrain.structures.list.len());
            self.content.clear();
            for s in &store.terrain.structures.list {
                let a = [0, 1, 2].map(|k| s.lo[k].div_euclid(CLC));
                let b = [0, 1, 2].map(|k| (s.hi[k] - 1).div_euclid(CLC));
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
        if !self.busy {
            // nearest clusters whose level is wrong, or that changed
            let mut want: Vec<(f32, CKey, u8)> = Vec::new();
            for &c in &self.content {
                let d = dist(c, cam);
                if d > crate::far::REACH {
                    continue;
                }
                let cur = self.level.get(&c).copied();
                let l = level_for(d, cur);
                if cur != Some(l) || self.stale.contains(&c) {
                    want.push((d, c, l));
                }
            }
            if !want.is_empty() || !self.forget.is_empty() {
                want.sort_by(|a, b| a.0.total_cmp(&b.0));
                want.truncate(96);
                let mut edited = HashMap::new();
                for &(_, c, _) in &want {
                    self.stale.remove(&c);
                    for y in 0..CL {
                        for z in 0..CL {
                            for x in 0..CL {
                                let k = (c.0 * CL + x, c.1 * CL + y, c.2 * CL + z);
                                if let Some(ch) = store.edited.get(&k) {
                                    edited.insert(k, ch.clone());
                                }
                            }
                        }
                    }
                }
                let req = Req { builds: want.iter().map(|w| (w.1, w.2)).collect(), edited, forget: std::mem::take(&mut self.forget) };
                if self.tx.send(req).is_ok() {
                    self.busy = true;
                }
            }
        }
        for b in &out {
            self.level.insert(b.key, b.level);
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
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 6);
    while let Ok(req) = rx.recv() {
        for k in &req.forget {
            cache.remove(k);
        }
        let view = Store { terrain: terrain.clone(), edited: req.edited, saved: Vec::new() };
        // reduce the chunks not cached yet, in parallel
        let mut need: Vec<Key> = Vec::new();
        for &(c, _) in &req.builds {
            for y in 0..CL {
                for z in 0..CL {
                    for x in 0..CL {
                        let k = (c.0 * CL + x, c.1 * CL + y, c.2 * CL + z);
                        if !cache.contains_key(&k) && !need.contains(&k) {
                            need.push(k);
                        }
                    }
                }
            }
        }
        let grids = par_map(threads, &need, |&k| reduce(&view, k));
        for (k, g) in need.into_iter().zip(grids) {
            cache.insert(k, g);
        }
        let cache_ref = &cache;
        let built = par_map(threads, &req.builds, |&(c, l)| Built { key: c, level: l, mesh: mesh_cluster(cache_ref, c, l) });
        if tx.send(built).is_err() {
            return;
        }
    }
}

/// `f` over `items` on `n` scoped threads, results in order.
fn par_map<T: Sync, R: Send>(n: usize, items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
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
                    if m != 0 {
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
        // structures alone: sampled every other cell (any wall or beam is at least 3 cells thick)
        for y in (0..SC).step_by(2) {
            for z in (0..SC).step_by(2) {
                for x in (0..SC).step_by(2) {
                    let mut m = None;
                    for s in &structs {
                        if let Some(v) = s.cell(x0 + x, y0 + y, z0 + z) {
                            m = Some(v);
                        }
                    }
                    if let Some(m) = m.filter(|&m| m != 0) {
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

/// Mesh cluster `c` at level `l` (cell 20 cm · 2^l) in metres from the cluster's corner.
fn mesh_cluster(cache: &HashMap<Key, Grid>, c: CKey, l: u8) -> MeshData {
    let s = 1i32 << l;
    let n = CL * N0 / s;
    let nu = n as usize;
    let mut g = vec![0u8; nu * nu * nu];
    for cy in 0..CL {
        for cz in 0..CL {
            for cx in 0..CL {
                let Some(Some(grid)) = cache.get(&(c.0 * CL + cx, c.1 * CL + cy, c.2 * CL + cz)) else { continue };
                for y in 0..N0 {
                    for z in 0..N0 {
                        for x in 0..N0 {
                            let m = grid[(x + N0 * (z + N0 * y)) as usize];
                            if m != 0 {
                                let (gx, gy, gz) = ((cx * N0 + x) / s, (cy * N0 + y) / s, (cz * N0 + z) / s);
                                g[(gx + n * (gz + n * gy)) as usize] = m;
                            }
                        }
                    }
                }
            }
        }
    }
    let get = |x: i32, y: i32, z: i32| if x < 0 || y < 0 || z < 0 || x >= n || y >= n || z >= n { 0 } else { g[(x + n * (z + n * y)) as usize] };
    let col = |_: i32, _: i32, _: i32, m: u8| color_of(m, 128, 0, 0);
    let mut out = MeshData::default();
    let mut glass = MeshData::default();
    mesh_grid(&get, &col, 0, 0, 0, n, n, n, [0.0; 3], true, &mut out, &mut glass, None);
    // glass is drawn opaque out here; merge it
    let b = out.verts.len() as u32;
    out.verts.extend(glass.verts);
    out.idx.extend(glass.idx.iter().map(|i| i + b));
    let k = (BASE * s) as f32;
    for v in &mut out.verts {
        v.pos = [v.pos[0] * k, v.pos[1] * k, v.pos[2] * k];
    }
    out
}
