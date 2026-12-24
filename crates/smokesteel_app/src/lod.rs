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
use std::time::Instant;

/// Store chunks per cluster edge, and cells per cluster edge.
pub const CL: i32 = 4;
pub const CLC: i32 = CL * SC;
/// Fine cells per 20 cm cell, and 20 cm cells per store chunk edge.
const BASE: i32 = 4;
const N0: i32 = SC / BASE;

pub type CKey = (i32, i32, i32);

/// Distance (m) out to which the near mesher draws full 5 cm voxels.
pub const FINE_REACH: f32 = 40.0;
/// The far clusters' meshes may hold `budget::FAR_MB`. Over it the distance at which tall structures turn into
/// stand-ins comes in (`Lod::tall_m`, down to `budget::FAR_LEAST_M`), and out again under this part of it: a denser
/// city costs detail, never memory or frame time.
const TALL_BACK: f32 = 0.75;
/// Steps between two changes of that reach.
const TALL_SETTLE: u32 = 30;
/// Clusters of tall structures are kept until this far past `tall_m` (m).
const TALL_KEEP: f32 = 20.0;
/// Clusters a worker batch rebuilds after a change, and for level changes.
const STALE_BATCH: usize = 16;
const LEVEL_BATCH: usize = 32;
/// Changed clusters nearer than `FINE_REACH` less this (m) keep their old far mesh until the camera comes this close
/// to the edge.
const STALE_MARGIN_M: f32 = 10.0;

/// Far detail level for a cluster `d` m from the camera: 1 = 20 cm (also inside `FINE_REACH`, where the near mesher
/// draws instead), 2 = 40 cm, 3 = 80 cm. `detail` scales the distances (`budget::FAR_DETAIL`). `cur` adds hysteresis so a cluster on a boundary does not flip every frame.
pub fn level_for(d: f32, cur: Option<u8>, detail: f32) -> u8 {
    let edge = [170.0 * detail, 520.0 * detail];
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

/// A slice of a box-shaped building (`segments.rs`).
struct Seg {
    /// Cluster box (inclusive) and cell box.
    a: [i32; 3],
    b: [i32; 3],
    lo: [i32; 3],
    hi: [i32; 3],
    /// Its building has a stand-in: no clusters past `tall_m`.
    tall: bool,
    level: Option<u8>,
    /// Being built at this level.
    out: Option<u8>,
    /// Damaged since it was built: built again at this time (many edits in a row make one build).
    dirty: Option<Instant>,
}

/// Cells tall a slice is (a stand-in segment).
const SEG_CELLS: i32 = crate::standin::SEG * crate::standin::CELL;
/// A damaged slice is built again this long after the first edit, and how many edited chunks go to the slice workers
/// a frame.
const SEG_WAIT: std::time::Duration = std::time::Duration::from_millis(700);
const SEG_EDITS: usize = 24;
/// Detail a slice is built at first, whatever its distance (`seg_level`'s coarsest).
const SEG_FIRST: u8 = 3;
/// Slices let go of a frame once out of reach (a jump across the map leaves a whole district behind).
const SEG_LEAVE: usize = 6;

/// Detail of a slice `d` m away (cells of 20, 40, 80 cm), with hysteresis.
fn seg_level(d: f32, cur: Option<u8>, detail: f32) -> u8 {
    let mut l = 1;
    // (the first stays past the near reach: only 20 cm slices come as clusters, which the near mesher takes over)
    for (k, e) in [60.0, 450.0 * detail].into_iter().enumerate() {
        let slack = match cur {
            Some(c) if c as usize > k + 1 => -10.0,
            Some(_) => 10.0,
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
    /// Stand-in segments nearer than this (m) are drawn as clusters (`tall_most`, less when over `max_mb`).
    pub tall_m: f32,
    /// Box-shaped buildings, a slice at a time (`segments.rs`).
    work: crate::segments::Workers,
    segs: HashMap<crate::segments::SegId, Seg>,
    /// Clusters that belong to a slice, and by how many (a cluster can touch two buildings).
    seg_cl: HashSet<CKey>,
    /// Edited chunks the slice workers have not seen yet, oldest first.
    seg_edits: std::collections::VecDeque<Key>,
    seg_queued: HashSet<Key>,
    /// Frames the slices have waited for a heavy tick.
    seg_wait: u8,
    /// Clusters whose slice left the reach: the renderer drops their meshes.
    pub dropped: Vec<CKey>,
    /// Slices for the renderer: one mesh for the slice (its corner and cell box), or None: it is drawn as clusters or
    /// not at all now.
    pub whole: Vec<(crate::segments::SegId, Option<([i32; 3], [i32; 3], [i32; 3], crate::mesh::MeshData)>)>,
    /// Last slice's build time (ms), slices still wanted.
    pub seg_ms: f32,
    pub seg_todo: usize,
    /// Clusters drawn at 5 cm now, told by the renderer each frame: only their far mesh may wait after a change.
    pub near: HashSet<CKey>,
    /// MB the clusters' meshes hold now (told by the renderer each frame).
    pub used_mb: f32,
    /// Most of that, the least and the most `tall_m`, and `level_for`'s scale (`budget::MEMORY`, by preset).
    pub max_mb: f32,
    pub tall_min: f32,
    pub tall_most: f32,
    pub detail: f32,
    tall_wait: u32,
    /// Camera at the last full scan, and that scan's clusters still to build (nearest last); `todo_full` when the
    /// scan had more than it kept.
    tall_at: Option<[f32; 3]>,
    todo: Vec<(f32, CKey, u8)>,
    todo_full: bool,
    /// Number of structures the content set was built from (a new map rebuilds it).
    planned: Option<usize>,
}

impl Lod {
    pub fn new(terrain: Arc<Terrain>, limits: &crate::budget::Limits) -> Lod {
        let (tx, wrx) = mpsc::channel::<Req>();
        let (wtx, rx) = mpsc::channel::<Vec<Built>>();
        let for_seg = terrain.clone();
        std::thread::Builder::new()
            .name("smokesteel-lod".into())
            .spawn(move || { smokesteel_core::pool::behind(); worker(terrain, wrx, wtx) })
            .expect("lod worker");
        Lod { tx, rx, busy: false, level: HashMap::new(), content: HashSet::new(), stale: HashSet::new(), forget: Vec::new(), forget_cl: HashSet::new(), tall_m: limits[crate::budget::FAR_MOST_M], tall_most: limits[crate::budget::FAR_MOST_M], work: crate::segments::Workers::new(for_seg), segs: HashMap::new(), seg_cl: HashSet::new(), seg_edits: Default::default(), seg_queued: HashSet::new(), seg_wait: 0, dropped: Vec::new(), whole: Vec::new(), seg_ms: 0.0, seg_todo: 0, near: HashSet::new(), used_mb: 0.0, max_mb: limits[crate::budget::FAR_MB], tall_min: limits[crate::budget::FAR_LEAST_M], detail: limits[crate::budget::FAR_DETAIL], tall_wait: 0, tall_at: None, todo: Vec::new(), todo_full: false, planned: None }
    }

    /// Look at every cluster's level again (the detail distances changed).
    pub fn rescan(&mut self) {
        self.tall_at = None;
    }

    /// The generator changed over global cell box `lo..hi` (a big-event scar): clusters with content there are
    /// built again, their chunks reduced again.
    pub fn region_changed(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        let hit: Vec<CKey> = self
            .content
            .iter()
            .copied()
            .filter(|c| {
                let o = [c.0 * CLC, c.1 * CLC, c.2 * CLC];
                (0..3).all(|a| o[a] < hi[a] && o[a] + CLC > lo[a])
            })
            .collect();
        let now = Instant::now();
        for s in self.segs.values_mut() {
            if (0..3).all(|k| s.lo[k] < hi[k] && s.hi[k] > lo[k]) && s.level.or(s.out).is_some() {
                s.dirty = Some(now);
            }
        }
        // whole clusters (with their ring) are forgotten on the worker: a 400 m hole through a 4 km tower hit 1500
        // clusters, and listing their 324k chunk keys here cost 36-50 ms on the main thread
        for c in hit {
            self.stale.insert(c);
            self.forget_cl.insert(c);
        }
    }

    /// Does cluster `c` get a far mesh (a structure or an edit reaches into it)?
    pub fn has_content(&self, c: CKey) -> bool {
        self.content.contains(&c) || self.seg_cl.contains(&c)
    }

    /// Is every cluster of the cell box `lo..hi` (a stand-in segment, clipped to its structure) built? `shown` says
    /// whether the renderer has taken a cluster in.
    pub fn box_ready(&self, lo: [i32; 3], hi: [i32; 3], shown: impl Fn(&CKey) -> bool) -> bool {
        let (a, b) = (lo.map(|v| v.div_euclid(CLC)), hi.map(|v| (v - 1).div_euclid(CLC)));
        (a[1]..=b[1]).all(|y| (a[2]..=b[2]).all(|z| (a[0]..=b[0]).all(|x| shown(&(x, y, z)))))
    }

    /// List the slices of box-shaped building `s` (keeping what `old` had built of them).
    fn plan_segs(&mut self, s: &Arc<smokesteel_core::structures::Structure>, old: &mut HashMap<crate::segments::SegId, Seg>) {
        let key = crate::standin::key_of(s);
        let y0 = s.lo[1].div_euclid(crate::standin::CELL) * crate::standin::CELL;
        let n = (s.hi[1] - y0 + SEG_CELLS - 1) / SEG_CELLS;
        for i in 0..n {
            let id = crate::segments::SegId(key, i as u16);
            let lo = [s.lo[0], (y0 + i * SEG_CELLS).max(s.lo[1]), s.lo[2]];
            let hi = [s.hi[0], (y0 + (i + 1) * SEG_CELLS).min(s.hi[1]), s.hi[2]];
            let (a, b) = (lo.map(|v| v.div_euclid(CLC)), hi.map(|v| (v - 1).div_euclid(CLC)));
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    for x in a[0]..=b[0] {
                        self.seg_cl.insert((x, y, z));
                    }
                }
            }
            let seg = old.remove(&id).unwrap_or(Seg { a, b, lo, hi, tall: crate::standin::is_tall(s), level: None, out: None, dirty: None });
            self.segs.insert(id, seg);
        }
    }

    /// Slices waiting for a worker or out with one.
    pub fn seg_pending(&self) -> usize {
        self.seg_todo + self.work.out
    }

    /// Is cluster `c` drawn on its own (damaged, and its own mesh is in)? Until that mesh arrives its slice draws it: a
    /// slice rebuilt sooner left the cluster out, and a meteor storm (thousands waiting) blanked whole tower sides.
    fn own_mesh(&self, c: &CKey) -> bool {
        self.content.contains(c) && self.level.contains_key(c)
    }

    /// The renderer lets go of slice `s`'s clusters (damaged ones, built on their own, stay).
    fn drop_clusters(&mut self, s: &Seg) {
        for y in s.a[1]..=s.b[1] {
            for z in s.a[2]..=s.b[2] {
                for x in s.a[0]..=s.b[0] {
                    if !self.content.contains(&(x, y, z)) && self.level.remove(&(x, y, z)).is_some() {
                        self.dropped.push((x, y, z));
                    }
                }
            }
        }
    }

    /// The slices: take in what the workers finished, tell them of new damage, and give each free one the slice wanted
    /// most (nearest first, what is in view before what is behind).
    fn seg_step(&mut self, store: &Store, cam: [f32; 3], dir: [f32; 3], out: &mut Vec<Built>) {
        while let Some(d) = self.work.take() {
            self.seg_ms = d.ms;
            // (a damaged cluster, or one holding a sloped roof too, is `lod.rs`'s own)
            let mut built = d.built;
            if let crate::segments::Slice::Clusters(v) = &mut built {
                v.retain(|b| !self.own_mesh(&b.key));
            }
            let Some(s) = self.segs.get_mut(&d.id) else { continue };
            s.out = None;
            s.level = Some(d.level);
            match built {
                crate::segments::Slice::Clusters(v) => {
                    out.extend(v);
                    self.whole.push((d.id, None));
                }
                crate::segments::Slice::Whole(m) => {
                    let a = s.a.map(|v| v * CLC);
                    self.whole.push((d.id, Some((a, s.lo, s.hi, m))));
                    let s = self.segs.remove(&d.id).unwrap();
                    self.drop_clusters(&s);
                    self.segs.insert(d.id, s);
                }
            }
        }
        let now = Instant::now();
        if !self.seg_edits.is_empty() {
            let mut e = Vec::new();
            // (reduced on every core: one by one it took its whole time budget each frame of a bombardment)
            let n = self.seg_edits.len().min(SEG_EDITS);
            let keys: Vec<Key> = self.seg_edits.drain(..n).collect();
            // (no copy any more: the chunk is as generated again)
            let mut grids: Vec<Option<Grid>> = vec![None; n];
            {
                let (terrain, edited, keys) = (&store.terrain, &store.edited, &keys);
                smokesteel_core::pool::par_each(&mut grids, |i, g| *g = edited.get(&keys[i]).map(|c| reduce_edited(terrain, keys[i], c)));
            }
            for (k, g) in keys.into_iter().zip(grids) {
                self.seg_queued.remove(&k);
                e.push((k, g));
                let c = cluster_of(k);
                for s in self.segs.values_mut() {
                    if c.0 >= s.a[0] && c.0 <= s.b[0] && c.1 >= s.a[1] && c.1 <= s.b[1] && c.2 >= s.a[2] && c.2 <= s.b[2] && s.level.or(s.out).is_some() {
                        s.dirty.get_or_insert(now + if s.level == Some(1) { SEG_WAIT } else { SEG_WAIT / 3 });
                    }
                }
            }
            let mut m = self.work.edits.write().unwrap();
            for (k, g) in e {
                match g {
                    Some(g) => m.insert(k, g),
                    None => m.remove(&k),
                };
            }
        }
        // leaving the reach
        let keep = self.tall_m + TALL_KEEP;
        let far: Vec<crate::segments::SegId> = self.segs.iter().filter(|(_, s)| s.tall && s.level.is_some() && s.out.is_none() && crate::standin::dist_box(s.lo, s.hi, cam) > keep).map(|e| *e.0).take(SEG_LEAVE).collect();
        for id in far {
            let mut s = self.segs.remove(&id).unwrap();
            let clusters = s.level == Some(1);
            (s.level, s.dirty) = (None, None);
            self.whole.push((id, None));
            self.drop_clusters(&s);
            // (clusters it shares with a slice that stays are built again with that one)
            for o in self.segs.values_mut().filter(|_| clusters) {
                if o.level.is_some() && (0..3).all(|k| o.a[k] <= s.b[k] && o.b[k] >= s.a[k]) {
                    o.dirty.get_or_insert(now);
                }
            }
            self.segs.insert(id, s);
        }
        let mut want: Vec<(f32, crate::segments::SegId, u8)> = Vec::new();
        for (id, s) in &self.segs {
            if s.out.is_some() {
                continue;
            }
            let d = crate::standin::dist_box(s.lo, s.hi, cam);
            if d > if s.tall { self.tall_m } else { crate::far::REACH } {
                continue;
            }
            // (where nothing stands yet, first a coarse shape: built sharp at once, the near ones kept whole districts
            // empty for ten seconds. A tall one has its stand-in, which looks better than the coarse shape)
            let bare = s.level.is_none() && !s.tall;
            let l = if bare { SEG_FIRST } else { seg_level(d, s.level, self.detail) };
            let due = s.dirty.is_some_and(|t| t <= now);
            if s.level == Some(l) && !due {
                continue;
            }
            // seconds-to-notice order: nothing drawn there yet first, then damage, then a change of detail
            let c = [0, 1, 2].map(|k| (s.lo[k] + s.hi[k]) as f32 * 0.5 * VS - cam[k]);
            let ahead = c[0] * dir[0] + c[1] * dir[1] + c[2] * dir[2] > -40.0;
            let w = (d + 5.0) * if ahead { 1.0 } else { 3.0 } * if bare { 0.5 } else if s.level.is_none() { 1.0 } else if due { 1.5 } else { 2.5 };
            want.push((w, *id, l));
        }
        while self.work.out < self.work.cap && !want.is_empty() {
            let i = (0..want.len()).min_by(|&a, &b| want[a].0.total_cmp(&want[b].0)).unwrap();
            let (_, id, l) = want.swap_remove(i);
            let s = self.segs.get_mut(&id).unwrap();
            (s.out, s.dirty) = (Some(l), None);
            let (a, b) = (s.a, s.b);
            let mut skip = HashSet::new();
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    skip.extend((a[0]..=b[0]).map(|x| (x, y, z)).filter(|c| self.own_mesh(c)));
                }
            }
            self.work.send(crate::segments::Job { id, a, b, level: l, skip });
        }
        self.seg_todo = want.len();
    }

    /// One step: note chunks the store saved, send a batch of clusters to (re)build if the worker is free, and take
    /// back what it finished. `cam` is the camera in global metres, `dir` the way it looks.
    pub fn step(&mut self, store: &mut Store, cam: [f32; 3], dir: [f32; 3], busy_frame: bool) -> Vec<Built> {
        // (placed buildings bump the version: plan again with them)
        let plan_key = store.terrain.structures.list.len() + (store.terrain.structures.version() << 32);
        if self.planned != Some(plan_key) {
            self.planned = Some(plan_key);
            self.content.clear();
            self.tall_at = None;
            self.seg_cl.clear();
            let mut old = std::mem::take(&mut self.segs);
            for s in &store.terrain.structures.all() {
                if crate::segments::boxy(s) {
                    self.plan_segs(s, &mut old);
                    continue;
                }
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
            // slices of buildings that are gone
            for (id, s) in old {
                self.whole.push((id, None));
                self.drop_clusters(&s);
            }
        }
        for k in std::mem::take(&mut store.saved) {
            let c = cluster_of(k);
            self.content.insert(c);
            self.stale.insert(c);
            self.forget.push(k);
            if self.seg_cl.contains(&c) && self.seg_queued.insert(k) {
                self.seg_edits.push_back(k);
            }
        }
        let mut out = Vec::new();
        while let Ok(v) = self.rx.try_recv() {
            self.busy = false;
            out.extend(v);
        }
        {
            let _t = smokesteel_core::bodies::Tdbg::new("lod_segs");
            // (a frame with a heavy tick leaves the building slices for the next, a few times at most)
            self.seg_wait = if busy_frame && self.seg_wait < 6 { self.seg_wait + 1 } else { 0 };
            if self.seg_wait == 0 {
                self.seg_step(store, cam, dir, &mut out);
            }
        }
        // note what arrived before choosing the next batch (else the same clusters were asked for twice)
        let now = Instant::now();
        for b in &out {
            // (a damaged cluster's first own mesh: its slice, which drew it so far, is built again without it)
            if self.level.insert(b.key, b.level).is_none() && self.content.contains(&b.key) && self.seg_cl.contains(&b.key) {
                for s in self.segs.values_mut() {
                    if b.key.0 >= s.a[0] && b.key.0 <= s.b[0] && b.key.1 >= s.a[1] && b.key.1 <= s.b[1] && b.key.2 >= s.a[2] && b.key.2 <= s.b[2] && s.level.or(s.out).is_some() {
                        s.dirty.get_or_insert(now + SEG_WAIT / 3);
                    }
                }
            }
        }
        if !self.busy {
            // the memory cap: tall structures turn into stand-ins nearer or farther
            // (one step, then wait until what it lets go is gone and measured: stepping on meanwhile threw away and
            // built again a hundred megabytes of downtown, round and round)
            self.tall_wait = self.tall_wait.saturating_sub(1);
            if self.used_mb > self.max_mb && self.tall_m > self.tall_min && self.tall_wait == 0 {
                // (what is held goes by the area in reach)
                self.tall_m = (self.tall_m * (self.max_mb / self.used_mb).sqrt()).min(self.tall_m - 8.0).max(self.tall_min);
                self.tall_wait = TALL_SETTLE;
                self.tall_at = None;
            } else if self.used_mb < self.max_mb * TALL_BACK && self.tall_m < self.tall_most && self.todo.is_empty() && self.seg_pending() == 0 && self.tall_wait == 0 {
                self.tall_m = (self.tall_m + 8.0).min(self.tall_most);
                self.tall_at = None;
            }
            // nearest clusters whose level is wrong, or that changed. Levels follow the camera, so the full scan runs
            // when it moved 16 m (or the last scan's list ran out); between scans only changed clusters are looked at
            // (a downtown near the camera is ~100k clusters: 8-11 ms a scan)
            let moved = self.tall_at.map_or(true, |p: [f32; 3]| (0..3).map(|k| (p[k] - cam[k]).powi(2)).sum::<f32>() > 256.0);
            if moved || self.todo.is_empty() && self.todo_full {
                self.tall_at = Some(cam);
                self.todo_full = false;
                let mut list = Vec::new();
                for c in self.content.iter().copied() {
                    let d = dist(c, cam);
                    if d > crate::far::REACH {
                        continue;
                    }
                    let cur = self.level.get(&c).copied();
                    let l = level_for(d, cur, self.detail);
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
            // a changed cluster drawn at 5 cm: its far mesh waits until the camera nears the edge. (The reach itself
            // shrinks in a dense place: going by distance alone, a charged tower base 14 m off, drawn by its far mesh,
            // stood uncarved until the player walked away.) (a burning house beside the player re-sent its ring of store chunks to the worker
            // every batch: 5-8 ms a frame of copying). Changed clusters first (round 6: an edited cluster the camera
            // flew away from waited behind level changes while its near meshes were gone: an empty spot for a moment)
            for &c in &self.stale {
                let d = dist(c, cam);
                if d > crate::far::REACH {
                    continue;
                }
                let cur = self.level.get(&c).copied();
                if cur.is_none() || !self.near.contains(&c) || d > FINE_REACH - STALE_MARGIN_M {
                    want.push((d - 1e5, c, level_for(d, cur, self.detail)));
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

/// `reduce` of edited chunk `ch` (key `k`).
fn reduce_edited(t: &Arc<Terrain>, k: Key, ch: &Chunk) -> Grid {
    let v = Store { terrain: t.clone(), edited: HashMap::from([(k, ch.clone())]), saved: Vec::new(), marks: Default::default() };
    reduce(&v, k)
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
        let cuts: Vec<Option<smokesteel_core::terrain::Cut>> = (0..SC / 2)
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
                    if cuts[(x / 2 + SC / 2 * (z / 2)) as usize].is_some_and(|c| c.has((y0 + y) as f32 * VS)) {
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

/// Is cluster `c` made of box shapes only, with nothing edited in it?
fn boxy(store: &Store, c: CKey) -> bool {
    if !store.edited.is_empty() && (0..CL).any(|y| (0..CL).any(|z| (0..CL).any(|x| store.edited.contains_key(&(c.0 * CL + x, c.1 * CL + y, c.2 * CL + z))))) {
        return false;
    }
    let lo = [c.0 * CLC, c.1 * CLC, c.2 * CLC];
    let hi = lo.map(|v| v + CLC);
    store.terrain.structures.overlapping(lo, hi).iter().all(|s| s.prims_in(lo, hi).all(|p| p.mat == 0 || p.shape.boxy()))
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
    // plain box walls and floors: merged flat faces (a fortieth of the surface mesh); sloped or round shapes and
    // damage keep the surface mesher
    if boxy(src.store, c) {
        let o = [c.0, c.1, c.2].map(|v| (v * CLC) as f32 * VS);
        let block = crate::occ::Block::around(src, [c.0 * CLC, c.1 * CLC, c.2 * CLC], [(c.0 + 1) * CLC, (c.1 + 1) * CLC, (c.2 + 1) * CLC]);
        let sky = |p: [f32; 3], nr: [f32; 3]| block.vis([p[0] + o[0], p[1] + o[1], p[2] + o[2]], nr);
        crate::facemesh::faces(&get, n, (BASE * s) as f32 * VS, &sky, &mut out);
        return out;
    }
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
