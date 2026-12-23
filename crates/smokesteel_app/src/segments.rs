//! Building segments (ENGINE-SPEC `[segments]`): the far mesh of a box-shaped building made a whole 51 m tall slice at a
//! time. The slice's shapes are rasterised straight onto a coarse grid (20, 40 or 80 cm cells, never through 5 cm
//! voxels), the air reachable from outside is flooded, and only faces on that air become merged quads
//! (`facemesh.rs`): rooms behind glass cost nothing. The result is handed out per 6.4 m cluster, so the near mesher's
//! hand-over, cross-fades and damaged clusters (`lod.rs`) work as for any other cluster; past the near reach (level 2 up) the slice
//! is one mesh, one draw. A few workers each take the
//! most wanted slice when they are free, so what the player looks at next is never behind a long queue.
use crate::lod::{Built, CKey, CLC};
use crate::mesh::MeshData;
use smokesteel_core::material::material;
use smokesteel_core::store::{Key, SC};
use smokesteel_core::structures::{Shape, Structure};
use smokesteel_core::terrain::Terrain;
use smokesteel_core::world::VS;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex, RwLock};

/// Air no outside air reaches (never drawn against).
const HIDDEN: u8 = crate::facemesh::UNSEEN;
/// A cell damage emptied: a wall to the outside flood, then opened with the rooms within `HOLE_M` of it (a hole floods a
/// whole slice through its stairs: 35 times the mesh).
const HOLE: u8 = 254;
const HOLE_M: f32 = 8.0;
/// How far above a slice a roof is looked for (cells): any floor slab is nearer.
const ROOF_UP: i32 = 200;

/// Edited store chunks reduced to 20 cm cells (`lod::reduce`), as the workers see them.
pub type Edits = Arc<RwLock<HashMap<Key, Option<Box<[u8]>>>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SegId(pub usize, pub u16);

#[derive(Clone)]
pub struct Job {
    pub id: SegId,
    /// Cluster box, inclusive.
    pub a: [i32; 3],
    pub b: [i32; 3],
    pub level: u8,
    /// Clusters drawn by something else (damaged, or holding a sloped roof too).
    pub skip: HashSet<CKey>,
}

pub struct Done {
    pub id: SegId,
    pub level: u8,
    pub ms: f32,
    pub built: Slice,
}

/// A built slice.
pub enum Slice {
    /// Level 1: every cluster of the box (an empty mesh where nothing shows).
    Clusters(Vec<Built>),
    /// Coarser: one mesh, metres from the corner of cluster `a`.
    Whole(MeshData),
}

pub struct Workers {
    tx: mpsc::Sender<Job>,
    rx: mpsc::Receiver<Done>,
    pub edits: Edits,
    /// Jobs out now, and the most to have out (`QUEUE` a thread).
    pub out: usize,
    pub cap: usize,
}

/// Jobs handed to each slice worker ahead of time.
const QUEUE: usize = 3;

impl Workers {
    pub fn new(terrain: Arc<Terrain>) -> Workers {
        let (tx, jrx) = mpsc::channel::<Job>();
        let (dtx, rx) = mpsc::channel::<Done>();
        let edits: Edits = Default::default();
        let jrx = Arc::new(Mutex::new(jrx));
        let cap = (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).clamp(1, 6);
        for i in 0..cap {
            let (jrx, dtx, terrain, edits) = (jrx.clone(), dtx.clone(), terrain.clone(), edits.clone());
            std::thread::Builder::new()
                .name(format!("smokesteel-seg{i}"))
                .spawn(move || loop {
                    let job = jrx.lock().unwrap().recv();
                    let Ok(job) = job else { return };
                    let t = std::time::Instant::now();
                    let built = build(&terrain, &edits, &job);
                    if dtx.send(Done { id: job.id, level: job.level, ms: t.elapsed().as_secs_f32() * 1e3, built }).is_err() {
                        return;
                    }
                })
                .expect("segment worker");
        }
        // (a few queued behind each: one that is done does not wait for the next frame)
        Workers { tx, rx, edits, out: 0, cap: cap * QUEUE }
    }
    pub fn send(&mut self, j: Job) {
        if self.tx.send(j).is_ok() {
            self.out += 1;
        }
    }
    pub fn take(&mut self) -> Option<Done> {
        let d = self.rx.try_recv().ok()?;
        self.out -= 1;
        Some(d)
    }
}

/// Is `s` built in slices here: made of box shapes only, or so tall that its rare round parts may show steps from afar
/// (sloped roofs keep the surface mesher)?
pub fn boxy(s: &Structure) -> bool {
    crate::standin::is_tall(s) || s.prims.iter().all(|p| p.shape.boxy() || p.mat == 0)
}

struct Grid {
    n: [i32; 3],
    /// Coarse cell of the grid's first cell.
    o: [i32; 3],
    g: Vec<u8>,
}

impl Grid {
    #[inline]
    fn i(&self, x: i32, y: i32, z: i32) -> usize {
        (x + self.n[0] * (z + self.n[2] * y)) as usize
    }
}

/// Clusters `a..=b` as coarse cells of `c` with `pad` cells round them, air no outside air reaches marked `HIDDEN`.
/// With `deep`, air under a roof counts only that far (m) in from the open.
fn raster(t: &Terrain, edits: &Edits, a: [i32; 3], b: [i32; 3], c: i32, pad: i32, deep: Option<f32>) -> Grid {
    let nc = CLC / c;
    let n = [0, 1, 2].map(|k| (b[k] - a[k] + 1) * nc + 2 * pad);
    let o = a.map(|v| v * nc - pad);
    let mut gr = Grid { n, o, g: vec![0u8; (n[0] * n[1] * n[2]) as usize] };
    let (flo, fhi) = (o.map(|v| v * c), [0, 1, 2].map(|k| (o[k] + n[k]) * c));
    // the shapes, in order; edges to the nearest cell line, at least one cell thick (an opening as thick as its wall
    // rounds the same way as the wall)
    let edge = |lo: i32, hi: i32| {
        let r = |v: i32| (v + c / 2).div_euclid(c);
        let (p, q) = (r(lo), r(hi));
        if q > p { (p, q) } else { let m = ((lo + hi).div_euclid(2)).div_euclid(c); (m, m + 1) }
    };
    let structs = t.structures.overlapping(flo, fhi);
    for s in &structs {
        // (a generated front's mullions, sills and rails, thinner than a third of a cell here, are left out: drawn a
        // whole cell thick they made far towers heavier than near ones)
        // (asked for the outside only, they stay: panes and doors are as thin, and close rooms)
        let fine = deep.is_none() && !s.inside.is_empty();
        for p in s.prims_in(flo, fhi) {
            if fine && p.mat != 0 && (0..3).any(|k| (p.hi[k] - p.lo[k]) * 3 < c) {
                continue;
            }
            let e = [0, 1, 2].map(|k| edge(p.lo[k], p.hi[k]));
            let lo = [0, 1, 2].map(|k| (e[k].0 - o[k]).max(0));
            let hi = [0, 1, 2].map(|k| (e[k].1 - o[k]).min(n[k]));
            if (0..3).any(|k| lo[k] >= hi[k]) {
                continue;
            }
            for y in lo[1]..hi[1] {
                for z in lo[2]..hi[2] {
                    let row = gr.i(0, y, z);
                    if p.shape == Shape::Box {
                        gr.g[row + lo[0] as usize..row + hi[0] as usize].fill(p.mat);
                    } else {
                        for x in lo[0]..hi[0] {
                            if p.contains((o[0] + x) * c + c / 2, (o[1] + y) * c + c / 2, (o[2] + z) * c + c / 2) {
                                gr.g[row + x as usize] = p.mat;
                            }
                        }
                    }
                }
            }
        }
    }
    // cells opened by damage: rooms behind a hole are there too
    let mut seeds: Vec<[i32; 3]> = Vec::new();
    if !t.scars().is_empty() {
        for z in 0..n[2] {
            for x in 0..n[0] {
                let (wx, wz) = (((o[0] + x) * c + c / 2) as f32 * VS, ((o[2] + z) * c + c / 2) as f32 * VS);
                let Some(cut) = t.scar_cut(wx, wz, t.height(wx, wz)) else { continue };
                for y in 0..n[1] {
                    let i = gr.i(x, y, z);
                    if gr.g[i] != 0 && cut.has(((o[1] + y) * c + c / 2) as f32 * VS) {
                        gr.g[i] = HOLE;
                        seeds.push([x, y, z]);
                    }
                }
            }
        }
    }
    if t.void_count() > 0 {
        let bs = smokesteel_core::coarse::B;
        let (ba, bb) = (flo.map(|v| v.div_euclid(bs)), fhi.map(|v| (v - 1).div_euclid(bs)));
        for by in ba[1]..=bb[1] {
            for bz in ba[2]..=bb[2] {
                for bx in ba[0]..=bb[0] {
                    if !t.is_void([bx, by, bz]) {
                        continue;
                    }
                    clear_box(&mut gr, c, [bx * bs, by * bs, bz * bs], bs, &mut seeds, |_, _, _| 0);
                }
            }
        }
    }
    {
        let e = edits.read().unwrap();
        for (k, r) in e.iter() {
            let at = [k.0 * SC, k.1 * SC, k.2 * SC];
            if (0..3).any(|i| at[i] >= fhi[i] || at[i] + SC <= flo[i]) {
                continue;
            }
            let per = SC / 4;
            clear_box(&mut gr, c, at, SC, &mut seeds, |x, y, z| {
                let Some(r) = r else { return 0 };
                // the cell's 20 cm parts: any that holds something
                let s = c / 4;
                let (x, y, z) = (x * s, y * s, z * s);
                for dy in 0..s {
                    for dz in 0..s {
                        for dx in 0..s {
                            let m = r[(x + dx + per * (z + dz + per * (y + dy))) as usize];
                            if m != 0 {
                                return m;
                            }
                        }
                    }
                }
                0
            });
        }
    }
    flood(&mut gr, c, &structs, seeds, deep);
    gr
}

/// Which store chunks of clusters `a..=b` have a face on outside air (or stand behind a hole): the rest is rooms.
pub fn shell(t: &Terrain, edits: &Edits, a: [i32; 3], b: [i32; 3], c: i32, deep: f32) -> HashSet<Key> {
    let gr = raster(t, edits, a, b, c, SC / c, Some(deep));
    let per = SC / c;
    let mut out = HashSet::new();
    for y in a[1] * crate::lod::CL..(b[1] + 1) * crate::lod::CL {
        for z in a[2] * crate::lod::CL..(b[2] + 1) * crate::lod::CL {
            for x in a[0] * crate::lod::CL..(b[0] + 1) * crate::lod::CL {
                let q = [x * per - gr.o[0], y * per - gr.o[1], z * per - gr.o[2]];
                let any = (q[1] - 1..=q[1] + per).any(|y| {
                    (q[2] - 1..=q[2] + per).any(|z| {
                        let i = gr.i(q[0] - 1, y, z);
                        gr.g[i..i + per as usize + 2].contains(&0)
                    })
                });
                if any {
                    out.insert((x, y, z));
                }
            }
        }
    }
    out
}

pub fn build(t: &Terrain, edits: &Edits, job: &Job) -> Slice {
    let c = 4i32 << (job.level - 1);
    let nc = CLC / c;
    // margin: the sky rays' reach
    let pad = 48 / c + 1;
    let (a, b) = (job.a, job.b);
    let gr = raster(t, edits, a, b, c, pad, None);
    let (n, o) = (gr.n, gr.o);

    // ground height per cluster column, for the sky rays (what is under it is dark)
    let gn = [b[0] - a[0] + 3, b[2] - a[2] + 3];
    let ground: Vec<i32> = (0..gn[0] * gn[1])
        .map(|i| {
            let (x, z) = ((a[0] - 1 + i % gn[0]) * CLC + CLC / 2, (a[2] - 1 + i / gn[0]) * CLC + CLC / 2);
            (t.height(x as f32 * VS, z as f32 * VS) / (4.0 * VS)).floor() as i32
        })
        .collect();
    let s = c / 4;
    // a 20 cm cell (global) that blocks sky light
    let dark = |x: i32, y: i32, z: i32| {
        let (gx, gz) = ((x * 4).div_euclid(CLC) - a[0] + 1, (z * 4).div_euclid(CLC) - a[2] + 1);
        if gx >= 0 && gz >= 0 && gx < gn[0] && gz < gn[1] && y < ground[(gx + gn[0] * gz) as usize] {
            return true;
        }
        let (x, y, z) = (x.div_euclid(s) - o[0], y.div_euclid(s) - o[1], z.div_euclid(s) - o[2]);
        if x < 0 || y < 0 || z < 0 || x >= n[0] || y >= n[1] || z >= n[2] {
            return false;
        }
        let m = gr.g[gr.i(x, y, z)];
        m != 0 && m != HIDDEN && !material(m).glass
    };
    let mut out = Vec::new();
    let mut whole = MeshData::default();
    for cy in a[1]..=b[1] {
        for cz in a[2]..=b[2] {
            for cx in a[0]..=b[0] {
                let key: CKey = (cx, cy, cz);
                let at = [cx * nc - o[0], cy * nc - o[1], cz * nc - o[2]];
                let mut mesh = MeshData::default();
                // outside air and something solid, or there is nothing to see
                let (mut air, mut solid) = (false, false);
                'scan: for y in at[1]..=at[1] + nc {
                    for z in at[2]..=at[2] + nc {
                        let i = gr.i(at[0], y, z);
                        for &m in &gr.g[i..=i + nc as usize] {
                            air |= m == 0;
                            solid |= m != 0 && m != HIDDEN;
                        }
                        if air && solid {
                            break 'scan;
                        }
                    }
                }
                if air && solid && !job.skip.contains(&key) {
                    let base = [cx, cy, cz].map(|v| (v * CLC) as f32 * VS);
                    let get = |x: i32, y: i32, z: i32| gr.g[gr.i(at[0] + x, at[1] + y, at[2] + z)];
                    let sky = |p: [f32; 3], nr: [f32; 3]| crate::occ::fan([p[0] + base[0], p[1] + base[1], p[2] + base[2]], nr, &dark);
                    crate::facemesh::faces(&get, nc, c as f32 * VS, &sky, &mut mesh);
                    if job.level > 1 {
                        let off = [cx - a[0], cy - a[1], cz - a[2]].map(|v| (v * CLC) as f32 * VS);
                        let first = whole.verts.len() as u32;
                        whole.verts.extend(mesh.verts.iter().map(|v| crate::mesh::Vertex { pos: [v.pos[0] + off[0], v.pos[1] + off[1], v.pos[2] + off[2]], ..*v }));
                        whole.idx.extend(mesh.idx.iter().map(|i| i + first));
                        continue;
                    }
                    mesh.seal();
                }
                if job.level == 1 {
                    out.push(Built { key, level: job.level, mesh });
                }
            }
        }
    }
    if job.level > 1 {
        whole.seal();
        Slice::Whole(whole)
    } else {
        Slice::Clusters(out)
    }
}

/// Replace the coarse cells of the fine box at `at` (`size` cells a side) with `with(x, y, z)` (cells from the box's
/// corner); the ones left empty seed the flood.
fn clear_box(gr: &mut Grid, c: i32, at: [i32; 3], size: i32, seeds: &mut Vec<[i32; 3]>, with: impl Fn(i32, i32, i32) -> u8) {
    let k = (size / c).max(1);
    let p = [0, 1, 2].map(|i| at[i].div_euclid(c) - gr.o[i]);
    for y in 0..k {
        for z in 0..k {
            for x in 0..k {
                let q = [p[0] + x, p[1] + y, p[2] + z];
                if (0..3).any(|i| q[i] < 0 || q[i] >= gr.n[i]) {
                    continue;
                }
                let m = with(x, y, z);
                let i = gr.i(q[0], q[1], q[2]);
                gr.g[i] = if m == 0 { HOLE } else { m };
                if m == 0 {
                    seeds.push(q);
                }
            }
        }
    }
}

/// Mark air that no outside air reaches as `HIDDEN`. Outside: the grid's sides, `seeds`, and the top where nothing
/// roofs the column just above (the slice above belongs to the same building: its shafts are not open sky).
fn flood(gr: &mut Grid, c: i32, structs: &[Arc<Structure>], seeds: Vec<[i32; 3]>, deep: Option<f32>) {
    let n = gr.n;
    let mut roof = vec![false; (n[0] * n[2]) as usize];
    let top = (gr.o[1] + n[1]) * c;
    let (lo, hi) = ([gr.o[0] * c, top, gr.o[2] * c], [(gr.o[0] + n[0]) * c, top + ROOF_UP, (gr.o[2] + n[2]) * c]);
    for s in structs.iter().filter(|s| s.hi[1] > top) {
        for p in s.prims_in(lo, hi).filter(|p| p.mat != 0) {
            let (x0, x1) = ((p.lo[0].div_euclid(c) - gr.o[0]).max(0), ((p.hi[0] - 1).div_euclid(c) - gr.o[0]).min(n[0] - 1));
            for z in (p.lo[2].div_euclid(c) - gr.o[2]).max(0)..=((p.hi[2] - 1).div_euclid(c) - gr.o[2]).min(n[2] - 1) {
                if x0 <= x1 {
                    roof[(x0 + n[0] * z) as usize..=(x1 + n[0] * z) as usize].fill(true);
                }
            }
        }
    }
    // (depth-limited: open sky only, then in from there like behind a hole)
    if let Some(deep) = deep {
        for m in gr.g.iter_mut().filter(|m| **m == 0) {
            *m = HIDDEN;
        }
        let mut front: Vec<[i32; 3]> = Vec::new();
        for z in 0..n[2] {
            for x in 0..n[0] {
                if roof[(x + n[0] * z) as usize] {
                    continue;
                }
                for y in (0..n[1]).rev() {
                    let i = gr.i(x, y, z);
                    if gr.g[i] != HIDDEN && gr.g[i] != HOLE {
                        break;
                    }
                    gr.g[i] = 0;
                    front.push([x, y, z]);
                }
            }
        }
        for q in seeds {
            let i = gr.i(q[0], q[1], q[2]);
            if gr.g[i] == HOLE {
                gr.g[i] = 0;
                front.push(q);
            }
        }
        spread(gr, front, (deep / (c as f32 * VS)) as i32);
        return;
    }
    let mut stack: Vec<[i32; 3]> = Vec::new();
    for y in 0..n[1] {
        for z in 0..n[2] {
            stack.push([0, y, z]);
            stack.push([n[0] - 1, y, z]);
        }
        for x in 0..n[0] {
            stack.push([x, y, 0]);
            stack.push([x, y, n[2] - 1]);
        }
    }
    for z in 0..n[2] {
        for x in 0..n[0] {
            if !roof[(x + n[0] * z) as usize] {
                stack.push([x, n[1] - 1, z]);
            }
        }
    }
    // air is HIDDEN until reached; whole x-runs at a time
    for m in gr.g.iter_mut().filter(|m| **m == 0) {
        *m = HIDDEN;
    }
    while let Some([x, y, z]) = stack.pop() {
        let row = gr.i(0, y, z);
        if gr.g[row + x as usize] != HIDDEN {
            continue;
        }
        let (mut a, mut b) = (x as usize, x as usize);
        while a > 0 && gr.g[row + a - 1] == HIDDEN {
            a -= 1;
        }
        while b + 1 < n[0] as usize && gr.g[row + b + 1] == HIDDEN {
            b += 1;
        }
        gr.g[row + a..=row + b].fill(0);
        for (dy, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let (ny, nz) = (y + dy, z + dz);
            if ny < 0 || nz < 0 || ny >= n[1] || nz >= n[2] {
                continue;
            }
            let r = gr.i(0, ny, nz);
            let mut open = false;
            for i in a..=b {
                let h = gr.g[r + i] == HIDDEN;
                if h && !open {
                    stack.push([i as i32, ny, nz]);
                }
                open = h;
            }
        }
    }    // the holes, and the rooms behind them a few metres in (breadth first, a step a cell)
    let mut front: Vec<[i32; 3]> = Vec::new();
    for q in seeds {
        let i = gr.i(q[0], q[1], q[2]);
        if gr.g[i] == HOLE {
            gr.g[i] = 0;
            front.push(q);
        }
    }
    spread(gr, front, (HOLE_M / (c as f32 * VS)) as i32);
}

/// Open the hidden air within `steps` cells of `front`.
fn spread(gr: &mut Grid, mut front: Vec<[i32; 3]>, steps: i32) {
    let n = gr.n;
    // (by index, the grid's rim watched)
    let step = [1, -1, n[0] as isize, -(n[0] as isize), (n[0] * n[2]) as isize, -((n[0] * n[2]) as isize)];
    let rim = |i: usize| {
        let i = i as i32;
        let (x, z, y) = (i % n[0], i / n[0] % n[2], i / (n[0] * n[2]));
        x == 0 || y == 0 || z == 0 || x == n[0] - 1 || y == n[1] - 1 || z == n[2] - 1
    };
    let mut at: Vec<usize> = Vec::new();
    for q in front.drain(..) {
        let i = gr.i(q[0], q[1], q[2]);
        // (only where it can go on: most of the open sky cannot)
        if rim(i) || step.iter().any(|d| gr.g[(i as isize + d) as usize] == HIDDEN) {
            at.push(i);
        }
    }
    for _ in 0..steps {
        if at.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for i in at {
            let edge = rim(i);
            for (k, d) in step.iter().enumerate() {
                if edge {
                    let i = i as i32;
                    let (x, z, y) = (i % n[0], i / n[0] % n[2], i / (n[0] * n[2]));
                    if match k { 0 => x == n[0] - 1, 1 => x == 0, 2 => z == n[2] - 1, 3 => z == 0, 4 => y == n[1] - 1, _ => y == 0 } {
                        continue;
                    }
                }
                let j = (i as isize + d) as usize;
                if gr.g[j] == HIDDEN {
                    gr.g[j] = 0;
                    next.push(j);
                }
            }
        }
        at = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smokesteel_core::terrain::TerrainDesc;

    fn quads(v: &Slice) -> usize {
        match v {
            Slice::Clusters(v) => v.iter().map(|b| b.mesh.idx.len() / 6).sum(),
            Slice::Whole(m) => m.idx.len() / 6,
        }
    }

    /// A slice in the middle of the downtown supertall: closed, only its outside is meshed; a damaged chunk in the
    /// facade opens the floor behind it.
    #[test]
    fn a_closed_tower_slice_has_no_rooms_until_it_is_holed() {
        let t = Terrain::new(TerrainDesc::outskirts());
        let s = t.structures.all().into_iter().max_by_key(|s| s.hi[1] - s.lo[1]).unwrap();
        assert!(boxy(&s), "a skyscraper is boxes");
        let mid = (s.lo[1] + s.hi[1]) / 2 / CLC;
        let a = [s.lo[0].div_euclid(CLC), mid, s.lo[2].div_euclid(CLC)];
        let b = [(s.hi[0] - 1).div_euclid(CLC), mid + 7, (s.hi[2] - 1).div_euclid(CLC)];
        for level in [1, 2] {
            let job = Job { id: SegId(0, 0), a, b, level, skip: HashSet::new() };
            let edits: Edits = Default::default();
            let tm = std::time::Instant::now();
            let whole = build(&t, &edits, &job);
            let ms = tm.elapsed().as_secs_f32() * 1e3;
            let inside = |c: &CKey| c.0 > a[0] + 1 && c.0 < b[0] - 1 && c.2 > a[2] + 1 && c.2 < b[2] - 1;
            assert!(quads(&whole) > 100, "it has an outside");
            if let Slice::Clusters(v) = &whole {
                assert_eq!(v.len(), (0..3).map(|k| (b[k] - a[k] + 1) as usize).product::<usize>());
                assert_eq!(v.iter().filter(|c| inside(&c.key)).map(|c| c.mesh.idx.len()).sum::<usize>(), 0, "and no inside");
            }
            // blow a chunk out of the facade
            let k = ((s.lo[0] + s.hi[0]) / 2).div_euclid(SC);
            let mut e = edits.write().unwrap();
            for y in 0..3 {
                e.insert((k, (mid + 3) * 4 + y, s.lo[2].div_euclid(SC)), None);
            }
            drop(e);
            let holed = build(&t, &edits, &job);
            eprintln!("level {level}: {ms:.0} ms, {} quads whole, {} holed", quads(&whole), quads(&holed));
            assert!(quads(&holed) > quads(&whole), "rooms show behind the hole");
            assert!(quads(&holed) < quads(&whole) * 6, "but not the whole slice's: {}", quads(&holed));
        }
    }
}
