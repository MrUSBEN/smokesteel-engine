//! Stand-ins: tall structures (towers, skyscrapers, masts over `TALL_M`) drawn far away as one coarse mesh each
//! instead of thousands of far LOD clusters (ENGINE-SPEC `[standin]`). A stand-in is the structure's shapes rasterised
//! on a grid of `CELL` cells (3.2 m): every solid shape fills the grid cells it touches, openings are left out (a
//! closed shell), voided bricks (`Terrain::voids`, a mega missile's hole) are air. Built on a worker, kept
//! per structure, rebuilt when a change box touches it. Beyond `STANDIN_M` the stand-in is drawn and the structure's
//! LOD clusters are neither built nor drawn (`lod.rs` `tall`).
use crate::mesh::{mesh_grid_ex, MeshData};
use smokesteel_core::material::color_of;
use smokesteel_core::structures::Structure;
use smokesteel_core::terrain::Terrain;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};

/// Structures at least this tall (m) get a stand-in.
pub const TALL_M: f32 = 40.0;
/// Beyond this distance (m, camera to a segment's box) the stand-in segment is drawn instead of LOD clusters.
pub const STANDIN_M: f32 = 450.0;
/// Grid cell of a stand-in (world cells a side: 1.6 m).
pub const CELL: i32 = 32;
/// A stand-in is cut into segments this many grid cells tall (51 m), each drawn by its own distance: the floors of
/// a tower near the camera come from LOD clusters, its top half a kilometre up from the stand-in.
pub const SEG: i32 = 32;
/// Structures per worker request.
const BATCH: usize = 6;

pub struct Built {
    pub key: usize,
    pub segs: Vec<Seg>,
}

/// One segment: its box (global cells), grid origin (global cells) and mesh (world cells from the origin).
pub struct Seg {
    pub lo: [i32; 3],
    pub hi: [i32; 3],
    pub origin: [i32; 3],
    pub mesh: MeshData,
}

struct Req {
    items: Vec<(usize, Arc<Structure>)>,
}

/// Main-thread side.
pub struct Standins {
    tx: mpsc::Sender<Req>,
    rx: mpsc::Receiver<Vec<Built>>,
    busy: bool,
    planned: Option<usize>,
    /// Tall structures by key (address of the structure): box in global cells.
    pub tall: HashMap<usize, ([i32; 3], [i32; 3])>,
    list: HashMap<usize, Arc<Structure>>,
    todo: Vec<usize>,
    queued: HashSet<usize>,
}

pub fn key_of(s: &Arc<Structure>) -> usize {
    Arc::as_ptr(s) as usize
}

pub fn is_tall(s: &Structure) -> bool {
    (s.hi[1] - s.lo[1]) as f32 * smokesteel_core::world::VS >= TALL_M
}

impl Standins {
    pub fn new(terrain: Arc<Terrain>) -> Standins {
        let (tx, wrx) = mpsc::channel::<Req>();
        let (wtx, rx) = mpsc::channel::<Vec<Built>>();
        std::thread::Builder::new().name("standin".into()).spawn(move || { smokesteel_core::pool::behind(); worker(terrain, wrx, wtx) }).unwrap();
        Standins { tx, rx, busy: false, planned: None, tall: HashMap::new(), list: HashMap::new(), todo: Vec::new(), queued: HashSet::new() }
    }

    /// A change (global cells box): every stand-in it touches is rebuilt.
    pub fn region_changed(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        for (&k, &(a, b)) in &self.tall {
            if (0..3).all(|i| a[i] < hi[i] && b[i] > lo[i]) && self.queued.insert(k) {
                self.todo.push(k);
            }
        }
    }

    /// Plan (when the structure set changed), send a batch, take back what was built. `cam` in global metres: the
    /// nearest structures are built first.
    pub fn step(&mut self, terrain: &Terrain, cam: [f32; 3]) -> (Vec<Built>, Vec<usize>) {
        let mut gone = Vec::new();
        let key = terrain.structures.list.len() + (terrain.structures.version() << 32);
        if self.planned != Some(key) {
            self.planned = Some(key);
            let all: Vec<Arc<Structure>> = terrain.structures.all().into_iter().filter(|s| is_tall(s)).collect();
            let now: HashSet<usize> = all.iter().map(key_of).collect();
            gone = self.tall.keys().copied().filter(|k| !now.contains(k)).collect();
            for k in &gone {
                self.tall.remove(k);
                self.list.remove(k);
            }
            for s in all {
                let k = key_of(&s);
                if !self.tall.contains_key(&k) {
                    self.tall.insert(k, (s.lo, s.hi));
                    self.list.insert(k, s);
                    if self.queued.insert(k) {
                        self.todo.push(k);
                    }
                }
            }
        }
        let mut out = Vec::new();
        while let Ok(b) = self.rx.try_recv() {
            self.busy = false;
            out.extend(b);
        }
        if !self.busy && !self.todo.is_empty() {
            let d = |k: &usize| self.tall.get(k).map_or(f32::MAX, |&(a, b)| dist_box(a, b, cam));
            self.todo.sort_by(|a, b| d(b).total_cmp(&d(a)));
            let mut items = Vec::new();
            while items.len() < BATCH {
                let Some(k) = self.todo.pop() else { break };
                self.queued.remove(&k);
                if let Some(s) = self.list.get(&k) {
                    items.push((k, s.clone()));
                }
            }
            if !items.is_empty() && self.tx.send(Req { items }).is_ok() {
                self.busy = true;
            }
        }
        (out, gone)
    }

    pub fn pending(&self) -> usize {
        self.todo.len() + self.busy as usize
    }
}

/// Distance (m) from global point `p` (m) to a box in global cells.
pub fn dist_box(lo: [i32; 3], hi: [i32; 3], p: [f32; 3]) -> f32 {
    let vs = smokesteel_core::world::VS;
    let mut d2 = 0.0;
    for k in 0..3 {
        let q = p[k].clamp(lo[k] as f32 * vs, hi[k] as f32 * vs);
        d2 += (p[k] - q) * (p[k] - q);
    }
    d2.sqrt()
}

fn worker(terrain: Arc<Terrain>, rx: mpsc::Receiver<Req>, tx: mpsc::Sender<Vec<Built>>) {
    while let Ok(req) = rx.recv() {
        let built: Vec<Built> = crate::lod::par_map(2, &req.items, |(k, s)| build(&terrain, *k, s));
        if tx.send(built).is_err() {
            return;
        }
    }
}

/// Rasterise structure `s` on the stand-in grid and mesh it (positions in world cells from `origin`).
fn build(t: &Terrain, key: usize, s: &Structure) -> Built {
    let o = [s.lo[0].div_euclid(CELL) * CELL, s.lo[1].div_euclid(CELL) * CELL, s.lo[2].div_euclid(CELL) * CELL];
    let n = [0, 1, 2].map(|a| (s.hi[a] - o[a] + CELL - 1) / CELL);
    let (nx, ny, nz) = (n[0], n[1], n[2]);
    let mut g = vec![0u8; (nx * ny * nz) as usize];
    let at = |x: i32, y: i32, z: i32| (x + nx * (z + nz * y)) as usize;
    for (i, p) in s.prims.iter().enumerate() {
        // massing only: every solid shape fills the cells it touches (a later one, a window's glass, paints over an
        // earlier wall); openings are left out, so the stand-in is a closed shell (interiors made 3.8 MB a tower)
        if p.mat == 0 || s.inside.contains(&i) {
            continue;
        }
        let a = [0, 1, 2].map(|k| (p.lo[k] - o[k]).div_euclid(CELL));
        let b = [0, 1, 2].map(|k| (p.hi[k] - 1 - o[k]).div_euclid(CELL));
        for y in a[1].max(0)..=b[1].min(ny - 1) {
            for z in a[2].max(0)..=b[2].min(nz - 1) {
                for x in a[0].max(0)..=b[0].min(nx - 1) {
                    g[at(x, y, z)] = p.mat;
                }
            }
        }
    }
    // what a big-event scar levelled is gone (per column: the height nothing stands above)
    let vs = smokesteel_core::world::VS;
    for z in 0..nz {
        for x in 0..nx {
            let (wx, wz) = ((o[0] + x * CELL + CELL / 2) as f32 * vs, (o[2] + z * CELL + CELL / 2) as f32 * vs);
            if let Some(cut) = t.scar_cut(wx, wz, t.height(wx, wz)) {
                for y in 0..ny {
                    if cut.has((o[1] + y * CELL + CELL / 2) as f32 * vs) {
                        g[at(x, y, z)] = 0;
                    }
                }
            }
        }
    }
    // a voided brick (the cell's centre) is air
    if t.void_count() > 0 {
        let b = smokesteel_core::coarse::B;
        for y in 0..ny {
            for z in 0..nz {
                for x in 0..nx {
                    let c = [o[0] + x * CELL + CELL / 2, o[1] + y * CELL + CELL / 2, o[2] + z * CELL + CELL / 2];
                    if g[at(x, y, z)] != 0 && t.is_void([c[0].div_euclid(b), c[1].div_euclid(b), c[2].div_euclid(b)]) {
                        g[at(x, y, z)] = 0;
                    }
                }
            }
        }
    }
    let get = |x: i32, y: i32, z: i32| if x < 0 || y < 0 || z < 0 || x >= nx || y >= ny || z >= nz { 0 } else { g[at(x, y, z)] };
    let col = |_: i32, _: i32, _: i32, m: u8| color_of(m, 128, 0, 0);
    let mut segs = Vec::new();
    for y0 in (0..ny).step_by(SEG as usize) {
        let y1 = (y0 + SEG).min(ny);
        let mut mesh = MeshData::default();
        let mut glass = MeshData::default();
        // a face is made by the cell below / behind it: segment rows y0-1 .. y1-1 (the last one past the top), so
        // the faces on a segment line are made once
        let ytop = if y1 == ny { ny + 1 } else { y1 - 1 };
        mesh_grid_ex(&get, false, &col, -1, y0 - 1, -1, nx + 1, ytop, nz + 1, [0.0; 3], true, &mut mesh, &mut glass, None);
        let base = mesh.verts.len() as u32;
        mesh.verts.extend(glass.verts);
        mesh.idx.extend(glass.idx.iter().map(|i| i + base));
        if mesh.idx.is_empty() {
            continue;
        }
        let k = CELL as f32;
        for v in &mut mesh.verts {
            v.pos = [v.pos[0] * k, v.pos[1] * k, v.pos[2] * k];
        }
        mesh.seal();
        let lo = [o[0], o[1] + y0 * CELL, o[2]];
        let hi = [o[0] + nx * CELL, o[1] + y1 * CELL, o[2] + nz * CELL];
        segs.push(Seg { lo, hi, origin: o, mesh });
    }
    Built { key, segs }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smokesteel_core::terrain::TerrainDesc;

    /// The downtown supertall: segments stack over its whole height with no gap, each has a mesh, and a 51 m void
    /// block through its middle empties the segments it covers.
    #[test]
    fn segments_cover_a_supertall_and_follow_voids() {
        let t = Terrain::new(TerrainDesc::outskirts());
        let s = t.structures.all().into_iter().filter(|s| is_tall(s)).max_by_key(|s| s.hi[1] - s.lo[1]).expect("a tall structure");
        let b = build(&t, key_of(&s), &s);
        assert!(b.segs.len() >= 10, "{} segments", b.segs.len());
        for w in b.segs.windows(2) {
            assert_eq!(w[0].hi[1], w[1].lo[1], "segments stack with no gap");
        }
        assert!(b.segs.iter().all(|g| !g.mesh.idx.is_empty()), "every segment has a mesh");
        let per = |b: &Built| b.segs.iter().map(|g| g.mesh.idx.len()).collect::<Vec<_>>();
        // a level-3 block (64 bricks, 51 m) at mid height takes that part out
        let mid = (s.lo[1] + s.hi[1]) / 2;
        let n = 64 * smokesteel_core::coarse::B;
        let blk = [((s.lo[0] + s.hi[0]) / 2).div_euclid(n), mid.div_euclid(n), ((s.lo[2] + s.hi[2]) / 2).div_euclid(n)];
        t.add_voids(&[(3, blk)]);
        let cut = build(&t, key_of(&s), &s);
        // the segments it crosses change; the rest are as they were
        let (was, now) = (per(&b), per(&cut));
        let changed: Vec<usize> = (0..was.len()).filter(|&i| was[i] != now[i]).collect();
        assert!(!changed.is_empty() && changed.len() <= 3, "the void shows in its segments: {changed:?}");
    }
}
