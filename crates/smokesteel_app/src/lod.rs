//! Far LOD for what the terrain heightfield cannot show (ENGINE-SPEC `[bigworld]` detail rings): buildings,
//! landmarks and the player's own building or wreckage outside the voxel window, drawn as coarse voxel meshes out to
//! the view distance.
//!
//! The world is cut into clusters of 4³ store chunks (6.4 m). A cluster has content when a structure reaches into it
//! or it holds an edited chunk. Each content chunk is reduced once to an 8³ grid of 20 cm cells (cached; only the
//! parts above the natural ground count, so the heightfield is not drawn twice), and a cluster is meshed from those at
//! 20, 40 or 80 cm by its distance from the camera. Near the window (level 0) a cluster is meshed from its full 5 cm
//! voxels instead, shaded like the window, so a silo or house reaching above or beside the window keeps its detail
//! and the window's edge does not show. All of it runs on a worker thread; the renderer uploads finished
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

/// Distance (m) out to which clusters are meshed from full 5 cm voxels.
pub const FINE_REACH: f32 = 40.0;

/// Detail level for a cluster `d` m from the camera: 0 = 5 cm (full voxels), 1 = 20 cm, 2 = 40 cm, 3 = 80 cm. `cur`
/// adds hysteresis so a cluster on a boundary does not flip every frame.
pub fn level_for(d: f32, cur: Option<u8>) -> u8 {
    let edge = [FINE_REACH, 170.0f32, 520.0];
    let mut l = 0u8;
    for (k, &e) in edge.iter().enumerate() {
        let h = if k == 0 { 6.0 } else { 12.0 };
        let slack = match cur {
            Some(c) if c as usize > k => -h,
            Some(_) => h,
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
        // note what arrived before choosing the next batch (else the same clusters were asked for twice)
        for b in &out {
            self.level.insert(b.key, b.level);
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
                let req = Req { builds: want.iter().map(|w| (w.1, w.2)).collect(), edited, forget: std::mem::take(&mut self.forget) };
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
    // full 5 cm cells above the natural ground, for clusters built at level 0
    let mut fine: HashMap<Key, Grid> = HashMap::new();
    let threads = (std::thread::available_parallelism().map_or(4, |n| n.get()) / 3).clamp(2, 4);
    while let Ok(req) = rx.recv() {
        for k in &req.forget {
            cache.remove(k);
            fine.remove(k);
        }
        occ.forget(&req.forget);
        // the fine cache only needs what is near: drop it all when it grows big (it is rebuilt from the store)
        if fine.values().filter(|g| g.is_some()).count() > 2000 || fine.len() > 30000 {
            fine.clear();
        }
        let view = Store { terrain: terrain.clone(), edited: req.edited, saved: Vec::new() };
        // reduce the chunks not cached yet, in parallel
        let mut need: Vec<Key> = Vec::new();
        let mut need_fine: Vec<Key> = Vec::new();
        // a cluster's own chunks and the ring around it (its mesh reads a margin past its edge, so neighbouring
        // clusters and the voxel window join without a seam)
        for &(c, l) in &req.builds {
            for y in -1..=CL {
                for z in -1..=CL {
                    for x in -1..=CL {
                        let k = (c.0 * CL + x, c.1 * CL + y, c.2 * CL + z);
                        if l == 0 {
                            if !fine.contains_key(&k) && !need_fine.contains(&k) {
                                need_fine.push(k);
                            }
                        } else if !cache.contains_key(&k) && !need.contains(&k) {
                            need.push(k);
                        }
                    }
                }
            }
        }
        let t0 = std::time::Instant::now();
        let grids = par_map(threads, &need, |&k| reduce(&view, k));
        for (k, g) in need.into_iter().zip(grids) {
            cache.insert(k, g);
        }
        let t1 = std::time::Instant::now();
        let grids = par_map(threads, &need_fine, |&k| fine_grid(&view, k));
        for (k, g) in need_fine.into_iter().zip(grids) {
            fine.insert(k, g);
        }
        let t2 = std::time::Instant::now();
        let (cache_ref, fine_ref) = (&cache, &fine);
        let src = crate::occ::Src { store: &view, occ: &occ, win: None };
        let built = par_map(threads, &req.builds, |&(c, l)| Built { key: c, level: l, mesh: if l == 0 { mesh_fine(fine_ref, c, &src) } else { mesh_cluster(cache_ref, c, l, &src) } });
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f32() * 1e3;
        *LAST.lock().unwrap() = ([ms(t0, t1), ms(t1, t2), ms(t2, std::time::Instant::now())], built.len());
        if std::env::var("LODLOG").is_ok() {
            eprintln!("LODBATCH {:?} level0 {} verts {}", *LAST.lock().unwrap(), req.builds.iter().filter(|b| b.1 == 0).count(), built.iter().map(|b| b.mesh.verts.len()).sum::<usize>());
        }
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

/// Chunk `k`'s full 5 cm cells above the natural ground (None when nothing stands there): structures and edits.
fn fine_grid(view: &Store, k: Key) -> Grid {
    let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
    if !view.edited.contains_key(&k) && view.terrain.structures.overlapping([x0, y0, z0], [x0 + SC, y0 + SC, z0 + SC]).is_empty() {
        return None;
    }
    let ch = view.chunk(k);
    if matches!(ch, Chunk::Uniform(0)) {
        return None;
    }
    let mut v = vec![0u8; (SC * SC * SC) as usize].into_boxed_slice();
    let mut any = false;
    let t = &view.terrain;
    for z in 0..SC {
        for x in 0..SC {
            let h = t.height((x0 + x) as f32 * VS + VS * 0.5, (z0 + z) as f32 * VS + VS * 0.5);
            // from a few cells under the ground line: walls carry on into the ground (as in the window), so their
            // foot never shows a gap against the ground tiles
            let ystart = (((h / VS) as i32) - y0 - 3).clamp(0, SC);
            for y in ystart..SC {
                let m = ch.get(x, y, z);
                if m != 0 {
                    v[(x + SC * (z + SC * y)) as usize] = m;
                    any = true;
                }
            }
        }
    }
    any.then_some(v)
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

/// Mesh cluster `c` from full 5 cm cells, chunk by chunk (only chunks holding something), coloured like the window.
fn mesh_fine(fine: &HashMap<Key, Grid>, c: CKey, src: &crate::occ::Src) -> MeshData {
    let (g, n, own) = gather(fine, c, SC, 1);
    let mut out = MeshData::default();
    if own.is_empty() {
        return out;
    }
    let np = n + 2 * PAD;
    let get = |x: i32, y: i32, z: i32| {
        let (x, y, z) = (x + PAD, y + PAD, z + PAD);
        if x < 0 || y < 0 || z < 0 || x >= np || y >= np || z >= np { 0 } else { g[(x + np * (z + np * y)) as usize] }
    };
    let (gx, gy, gz) = (c.0 * CLC, c.1 * CLC, c.2 * CLC);
    let col = |x: i32, y: i32, z: i32, m: u8| {
        let smooth = smokesteel_core::material::material(m).smooth;
        color_of(m, if smooth { 128 } else { smokesteel_core::world::shade_for(m, gx + x, gy + y, gz + z) }, 0, 0)
    };
    let block = crate::occ::Block::around(src, [gx, gy, gz], [gx + CLC, gy + CLC, gz + CLC]);
    let om = [gx as f32 * VS, gy as f32 * VS, gz as f32 * VS];
    let sky = |p: [f32; 3], nr: [f32; 3]| block.vis([p[0] + om[0], p[1] + om[1], p[2] + om[2]], nr);
    let fill = |_: i32, _: i32, _: i32, _: u8| 1.0;
    let mut glass = MeshData::default();
    for (cx, cy, cz) in own {
        crate::mesh::mesh_styled(&get, true, &col, &fill, Some(&sky), cx * SC, cy * SC, cz * SC, (cx + 1) * SC, (cy + 1) * SC, (cz + 1) * SC, [0.0; 3], false, &mut out, &mut glass, None);
    }
    let b = out.verts.len() as u32;
    out.verts.extend(glass.verts);
    out.idx.extend(glass.idx.iter().map(|i| i + b));
    out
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
