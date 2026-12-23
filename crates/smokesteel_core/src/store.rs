//! Sparse chunk store for big worlds (ENGINE-SPEC `[bigworld]`).
//!
//! The whole map lives here as 32³-cell chunks (1.6 m) in global cell coordinates. A chunk nobody changed is never
//! stored: it is generated again from the terrain function on demand. Chunks that are all one material (open air,
//! deep rock) are one byte. Only edited chunks keep their own voxels.
//!
//! The world (`World`) reads untouched cells from here (`world_for`: generators over the terrain and its
//! structures) and holds every edited cell in its own pages; it writes them through to `edited` every frame
//! (`write_through`), so the near mesher and far LOD, which read the store on their workers, see edits at once.

use std::collections::HashMap;
use std::sync::Arc;

use crate::terrain::Terrain;
use crate::world::{self, shade_for, World};

/// Store chunk edge in cells.
pub const SC: i32 = 32;
const SC3: usize = (SC * SC * SC) as usize;

#[derive(Clone)]
pub enum Chunk {
    /// Every cell the same material.
    Uniform(u8),
    /// Materials, index `x + SC * (z + SC * y)`.
    /// Shared: a snapshot for a mesher or worker is a reference count, not a copy.
    Dense(Arc<[u8]>),
}

impl Chunk {
    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        match self {
            Chunk::Uniform(m) => *m,
            Chunk::Dense(v) => v[(x + SC * (z + SC * y)) as usize],
        }
    }
    /// Bytes this chunk holds.
    pub fn bytes(&self) -> usize {
        match self {
            Chunk::Uniform(_) => 1,
            Chunk::Dense(_) => SC3,
        }
    }
    /// Collapse to `Uniform` when every cell is the same.
    /// The cells as an owned array to edit.
    pub fn to_vec(&self) -> Box<[u8]> {
        match self {
            Chunk::Uniform(m) => vec![*m; SC3].into_boxed_slice(),
            Chunk::Dense(v) => v.to_vec().into_boxed_slice(),
        }
    }
    pub fn compact(v: Box<[u8]>) -> Chunk {
        let m = v[0];
        if v.iter().all(|&c| c == m) {
            Chunk::Uniform(m)
        } else {
            Chunk::Dense(Arc::from(v))
        }
    }
}

pub type Key = (i32, i32, i32);

pub struct Store {
    /// Shared so a streaming worker can generate from it while the game runs.
    pub terrain: Arc<Terrain>,
    /// Chunks that differ from what the terrain generates (edits, stamped prefabs).
    pub edited: HashMap<Key, Chunk>,
    /// Keys written by `save_window` since the far LOD last took them (it redraws those chunks).
    pub saved: Vec<Key>,
    /// Burn and crack marks of chunks that have any (a chunk without an entry has none).
    pub marks: HashMap<Key, Marks>,
}

/// What `write_back` found for one store chunk: its new material (`Some(None)`: back to generated), its new marks
/// (`Some(None)`: none left), and whether its material changed.
#[derive(Default)]
struct WriteBack {
    mat: Option<Option<Chunk>>,
    marks: Option<Option<Marks>>,
    changed: bool,
}

/// Per-cell burn (char) and crack levels of one chunk, index as `Chunk`.
#[derive(Clone)]
pub struct Marks {
    pub crack: Arc<[u8]>,
    pub burn: Arc<[u8]>,
}

impl Store {
    pub fn new(terrain: Terrain) -> Self {
        Store { terrain: Arc::new(terrain), edited: HashMap::new(), saved: Vec::new(), marks: HashMap::new() }
    }

    /// Chunk key holding global cell (x, y, z).
    #[inline]
    pub fn key_of(x: i32, y: i32, z: i32) -> Key {
        (x.div_euclid(SC), y.div_euclid(SC), z.div_euclid(SC))
    }

    /// Generate a chunk from the terrain function alone.
    pub fn generate(&self, k: Key) -> Chunk {
        let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
        let (lo, hi) = ([x0, y0, z0], [x0 + SC, y0 + SC, z0 + SC]);
        let structs = self.terrain.structures.overlapping(lo, hi);
        if structs.is_empty() {
            return self.generate_ground(k);
        }
        // the ground, then every structure that reaches into the chunk stamped over it
        let mut v: Box<[u8]> = self.generate_ground(k).to_vec();
        for s in structs {
            s.stamp(lo, [SC, SC, SC], &mut v);
        }
        self.terrain.scar_filter([x0, y0, z0], [SC, SC, SC], &mut v);
        self.terrain.void_filter([x0, y0, z0], [SC, SC, SC], &mut v);
        Chunk::compact(v)
    }

    /// Generate a chunk from the ground alone (no structures).
    pub fn generate_ground(&self, k: Key) -> Chunk {
        let (x0, y0, z0) = (k.0 * SC, k.1 * SC, k.2 * SC);
        let vs = world::VS;
        // one terrain column per (x, z): quick reject for chunks wholly above or below the surface band
        let mut cols = Vec::with_capacity((SC * SC) as usize);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for z in 0..SC {
            for x in 0..SC {
                let (wx, wz) = ((x0 + x) as f32 * vs + vs * 0.5, (z0 + z) as f32 * vs + vs * 0.5);
                let c = self.terrain.column(wx, wz);
                lo = lo.min(c.h);
                hi = hi.max(c.h);
                cols.push((wx, wz, c));
            }
        }
        let (bot, top) = (y0 as f32 * vs, (y0 + SC) as f32 * vs);
        if bot >= hi {
            return Chunk::Uniform(0);
        }
        // deeper than every layer boundary (+ wobble + any top layer): all bedrock material
        let deepest = crate::terrain::STRATA.iter().filter(|s| s.depth.is_finite()).map(|s| s.depth + s.wobble).fold(0.0, f32::max) + 1.0;
        if top < lo - deepest && cols.iter().all(|c| c.2.strip >= 0.0) {
            return Chunk::Uniform(crate::terrain::STRATA[crate::terrain::STRATA.len() - 1].mat);
        }
        let mut v = vec![0u8; SC3].into_boxed_slice();
        for y in 0..SC {
            let wy = (y0 + y) as f32 * vs + vs * 0.5;
            for (j, (wx, wz, c)) in cols.iter().enumerate() {
                v[(y * SC * SC) as usize + j] = self.terrain.mat_below(c, *wx, *wz, c.h - wy);
            }
        }
        Chunk::compact(v)
    }

    /// The chunk at `k` (edited copy or freshly generated).
    pub fn chunk(&self, k: Key) -> Chunk {
        match self.edited.get(&k) {
            Some(c) => c.clone(),
            None => self.generate(k),
        }
    }

    /// Material of global cell (x, y, z).
    pub fn cell(&self, x: i32, y: i32, z: i32) -> u8 {
        let k = Self::key_of(x, y, z);
        match self.edited.get(&k) {
            Some(c) => c.get(x - k.0 * SC, y - k.1 * SC, z - k.2 * SC),
            None => self.terrain.cell(x, y, z),
        }
    }

    /// Bytes held by edited chunks.
    pub fn edited_bytes(&self) -> usize {
        self.edited.values().map(|c| c.bytes()).sum()
    }

    /// Read stored cells over the global cell box `lo..hi`: `f(x, y, z, m)` for each (chunk by chunk, no copies of
    /// edited chunks; untouched ones are generated).
    pub fn read_box(&self, lo: [i32; 3], hi: [i32; 3], mut f: impl FnMut(i32, i32, i32, u8)) {
        if (0..3).any(|a| hi[a] <= lo[a]) {
            return;
        }
        let (a, b) = (Self::key_of(lo[0], lo[1], lo[2]), Self::key_of(hi[0] - 1, hi[1] - 1, hi[2] - 1));
        for ky in a.1..=b.1 {
            for kz in a.2..=b.2 {
                for kx in a.0..=b.0 {
                    let k = (kx, ky, kz);
                    let o = [kx * SC, ky * SC, kz * SC];
                    let gen;
                    let c = match self.edited.get(&k) {
                        Some(c) => c,
                        None => {
                            gen = self.generate(k);
                            &gen
                        }
                    };
                    for y in lo[1].max(o[1])..hi[1].min(o[1] + SC) {
                        for z in lo[2].max(o[2])..hi[2].min(o[2] + SC) {
                            for x in lo[0].max(o[0])..hi[0].min(o[0] + SC) {
                                f(x, y, z, c.get(x - o[0], y - o[1], z - o[2]));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Write the world's changed chunks `list` (chunk ids) through to the store now: material, burn and crack, so
    /// everything drawn from the store sees an edit the frame it happens. Returns the store chunks whose material
    /// changed (also queued in `saved`, for the far LOD).
    pub fn write_through(&mut self, w: &World, list: &[usize]) -> Vec<Key> {
        let _tdbg = crate::bodies::Tdbg::new("store_write");
        use world::CS;
        // world chunks grouped by the store chunk they sit in: each store chunk is read, compared and rebuilt once
        // (a set: a chimney breaking off dirties thousands of world chunks, a list scan was quadratic)
        let t = crate::bodies::Tdbg::new("store_group");
        let mut groups: Vec<(Key, Vec<usize>)> = Vec::new();
        let mut at: HashMap<Key, usize> = HashMap::new();
        for &ci in list {
            let (cx, cy, cz) = world::chunk_xyz(ci);
            let k = Self::key_of(cx * CS, cy * CS, cz * CS);
            let g = *at.entry(k).or_insert_with(|| {
                groups.push((k, Vec::new()));
                groups.len() - 1
            });
            groups[g].1.push(ci);
        }
        drop(t);
        let t = crate::bodies::Tdbg::new("store_back");
        let mut res: Vec<WriteBack> = (0..groups.len()).map(|_| WriteBack::default()).collect();
        let this = &*self;
        crate::pool::par_each(&mut res, |i, r| *r = this.write_back(w, groups[i].0, &groups[i].1));
        drop(t);
        let mut out: Vec<Key> = Vec::new();
        for ((k, _), r) in groups.iter().zip(res) {
            match r.mat {
                Some(Some(c)) => {
                    self.edited.insert(*k, c);
                }
                Some(None) => {
                    self.edited.remove(k);
                }
                None => {}
            }
            match r.marks {
                Some(Some(m)) => {
                    self.marks.insert(*k, m);
                }
                Some(None) => {
                    self.marks.remove(k);
                }
                None => {}
            }
            if r.changed {
                out.push(*k);
                if !self.saved.contains(k) {
                    self.saved.push(*k);
                }
            }
        }
        out
    }

    /// `write_through` for one store chunk `k` and the world chunks `cis` inside it (read only: runs on the pool).
    fn write_back(&self, w: &World, k: Key, cis: &[usize]) -> WriteBack {
        use world::{idx, CS};
        let ko = [k.0 * SC, k.1 * SC, k.2 * SC];
        let li = |x: i32, y: i32, z: i32| ((x - ko[0]) + SC * ((z - ko[2]) + SC * (y - ko[1]))) as usize;
        // material can only differ where the world has its own page
        let mat_edit = cis.iter().any(|&ci| w.mat.has_page(ci));
        // what the terrain makes here, from the world's cache of generated pages (making the chunk again was ~1 ms
        // a chunk: 40-60 ms of work when a chimney broke off)
        let generated = || {
            let (mut now, mut def) = (vec![0u8; SC3], vec![0u8; SC3].into_boxed_slice());
            w.mat.read_box_with(ko, [SC, SC, SC], &mut now, Some(&mut def), &|_, _| true);
            Chunk::compact(def)
        };
        let cur = if !mat_edit {
            Chunk::Uniform(0)
        } else {
            match self.edited.get(&k) {
                Some(c) => c.clone(),
                None => generated(),
            }
        };
        let mk = self.marks.get(&k);
        let mut v: Option<Box<[u8]>> = None;
        let mut marks: Option<(Vec<u8>, Vec<u8>)> = None;
        for &ci in cis {
            let (cx, cy, cz) = world::chunk_xyz(ci);
            let (lo, hi) = ([cx * CS, cy * CS, cz * CS], [cx * CS + CS, cy * CS + CS, cz * CS + CS]);
            let own = w.mat.has_page(ci);
            // a world chunk is one page of each layer: held once, not looked up per cell
            let i0 = idx(lo[0], lo[1], lo[2]);
            let (pm, pc, pb) = (w.mat.page_ref(i0), w.crack.page_ref(i0), w.burn.page_ref(i0));
            let (mut diff_m, mut diff_k) = (false, false);
            let marks_clear = mk.is_none() && matches!(pc, world::PageRef::Const(0)) && matches!(pb, world::PageRef::Const(0));
            // (a row of 16 at a time: cell by cell this was 5-10 ms a frame while something kept blowing up)
            const ROW: usize = world::CS as usize;
            'cmp: for y in lo[1]..hi[1] {
                for z in lo[2]..hi[2] {
                    let (wi, l) = (idx(lo[0], y, z), li(lo[0], y, z));
                    diff_m = diff_m
                        || own && match &cur {
                            Chunk::Uniform(m) => pm.row(wi) != [*m; ROW],
                            Chunk::Dense(v) => v[l..l + ROW] != pm.row(wi),
                        };
                    diff_k = diff_k
                        || !marks_clear && match mk {
                            Some(m) => m.crack[l..l + ROW] != pc.row(wi) || m.burn[l..l + ROW] != pb.row(wi),
                            None => pc.row(wi) != [0; ROW] || pb.row(wi) != [0; ROW],
                        };
                    if (diff_m || !own) && (diff_k || marks_clear) {
                        break 'cmp;
                    }
                }
            }
            if diff_m {
                let v = v.get_or_insert_with(|| cur.to_vec());
                for y in lo[1]..hi[1] {
                    for z in lo[2]..hi[2] {
                        let l = li(lo[0], y, z);
                        v[l..l + ROW].copy_from_slice(&pm.row(idx(lo[0], y, z)));
                    }
                }
            }
            if diff_k {
                let (cr, bu) = marks.get_or_insert_with(|| match mk {
                    Some(m) => (m.crack.to_vec(), m.burn.to_vec()),
                    None => (vec![0u8; SC3], vec![0u8; SC3]),
                });
                for y in lo[1]..hi[1] {
                    for z in lo[2]..hi[2] {
                        let (wi, l) = (idx(lo[0], y, z), li(lo[0], y, z));
                        cr[l..l + ROW].copy_from_slice(&pc.row(wi));
                        bu[l..l + ROW].copy_from_slice(&pb.row(wi));
                    }
                }
            }
        }
        let mut r = WriteBack::default();
        if let Some(v) = v {
            let c = Chunk::compact(v);
            // identical to what the terrain makes again: drop the stored copy
            // (a chunk not edited before was read from the terrain just now: that is what it generates)
            let gen = if self.edited.contains_key(&k) { generated() } else { cur };
            let same = match (&c, &gen) {
                (Chunk::Uniform(a), Chunk::Uniform(b)) => a == b,
                (Chunk::Dense(a), Chunk::Dense(b)) => a[..] == b[..],
                _ => false,
            };
            r.mat = Some(if same { None } else { Some(c) });
            r.changed = true;
        }
        if let Some((cr, bu)) = marks {
            r.marks = Some(if cr.iter().all(|&v| v == 0) && bu.iter().all(|&v| v == 0) {
                None
            } else {
                Some(Marks { crack: Arc::from(cr), burn: Arc::from(bu) })
            });
        }
        r
    }

    /// A world over this store: untouched cells generated from the terrain and its structures, the stored edits and
    /// marks as its own pages.
    pub fn world_for(&self) -> World {
        let (t1, t2, t3, t4) = (self.terrain.clone(), self.terrain.clone(), self.terrain.clone(), self.terrain.clone());
        let mat = world::Def::Gen {
            cell: Arc::new(move |x, y, z| t1.cell(x, y, z)),
            page: Arc::new(move |o, out: &mut [u8]| gen_box(&t2, [o.0, o.1, o.2], out)),
        };
        let shade = world::Def::Gen {
            cell: Arc::new(move |x, y, z| {
                let m = t3.cell(x, y, z);
                if m != 0 { shade_for(m, x, y, z) } else { 0 }
            }),
            page: Arc::new(move |o, out: &mut [u8]| {
                gen_box(&t4, [o.0, o.1, o.2], out);
                let n = world::CS;
                for (i, v) in out.iter_mut().enumerate() {
                    let i = i as i32;
                    let (x, z, y) = (o.0 + i % n, o.2 + (i / n) % n, o.1 + i / (n * n));
                    *v = if *v != 0 { shade_for(*v, x, y, z) } else { 0 };
                }
            }),
        };
        let mut w = World::with_def(mat, shade);
        for (k, c) in &self.edited {
            let ko = (k.0 * SC, k.1 * SC, k.2 * SC);
            for y in 0..SC {
                for z in 0..SC {
                    for x in 0..SC {
                        let (gx, gy, gz) = (ko.0 + x, ko.1 + y, ko.2 + z);
                        if gy < world::Y_MIN {
                            continue;
                        }
                        let m = c.get(x, y, z);
                        if w.mat[world::idx(gx, gy, gz)] != m {
                            w.set(gx, gy, gz, m);
                        }
                    }
                }
            }
        }
        self.apply_marks(&mut w);
        w.take_dirty();
        w.clear_edits();
        w.stab_boxes.clear();
        w
    }

    /// Put the store's burn and crack marks into the world.
    pub fn apply_marks(&self, w: &mut World) {
        for (k, m) in &self.marks {
            let ko = [k.0 * SC, k.1 * SC, k.2 * SC];
            for li in 0..SC3 {
                let (c, b) = (m.crack[li], m.burn[li]);
                if c == 0 && b == 0 {
                    continue;
                }
                let l = li as i32;
                let (x, z, y) = (ko[0] + l % SC, ko[2] + (l / SC) % SC, ko[1] + l / (SC * SC));
                let i = world::idx(x, y, z);
                w.crack[i] = c;
                w.burn[i] = b;
            }
        }
    }
}

/// Generate the world page (16³ cells) at global cell `o` from the terrain and its structures, index
/// `x + n (z + n y)`.
pub fn gen_box(t: &Terrain, o: [i32; 3], out: &mut [u8]) {
    let n = crate::terrain::PATCH;
    let vs = world::VS;
    let (lo, hi) = (o, [o[0] + n, o[1] + n, o[2] + n]);
    let (bot, top) = (o[1] as f32 * vs, (o[1] + n) as f32 * vs);
    let k = (o[0].div_euclid(n), o[2].div_euclid(n));
    // well above the ground at its middle it is air whatever the exact ground does (0.8 m on, ground is not `CLEAR` m
    // higher): every flying meteor worked out 256 columns a page on its way down, 0.8 ms a tick each
    const CLEAR: f32 = 12.0;
    let mid = ((o[0] + n / 2) as f32 * vs, (o[2] + n / 2) as f32 * vs);
    if bot > t.height(mid.0, mid.1) + CLEAR {
        out.fill(0);
        for s in t.structures.overlapping(lo, hi) {
            s.stamp(o, [n, n, n], out);
        }
        cut_scars(t, o, n, out);
        t.void_filter(o, [n, n, n], out);
        t.heap_fill(o, [n, n, n], out);
        return;
    }
    let (gl, gh, heaped) = t.patch_bounds(k);
    let deepest = crate::terrain::STRATA.iter().filter(|s| s.depth.is_finite()).map(|s| s.depth + s.wobble).fold(0.0, f32::max) + 1.0;
    if bot >= gh {
        out.fill(0);
    } else if top < gl - deepest && !heaped {
        out.fill(crate::terrain::STRATA[crate::terrain::STRATA.len() - 1].mat);
    } else {
        let p = t.patch(k);
        for (j, c) in p.cols.iter().enumerate() {
            let (x, z) = (j as i32 % n, j as i32 / n);
            let (wx, wz) = ((o[0] + x) as f32 * vs + vs * 0.5, (o[2] + z) as f32 * vs + vs * 0.5);
            for y in 0..n {
                let wy = (o[1] + y) as f32 * vs + vs * 0.5;
                out[(y * n * n) as usize + j] = if wy > c.h { 0 } else { t.mat_below(c, wx, wz, c.h - wy) };
            }
        }
    }
    let structs = t.structures.overlapping(lo, hi);
    if structs.is_empty() {
        t.void_filter(o, [n, n, n], out);
        t.heap_fill(o, [n, n, n], out);
        return;
    }
    for s in structs {
        s.stamp(o, [n, n, n], out);
    }
    cut_scars(t, o, n, out);
    t.void_filter(o, [n, n, n], out);
        t.heap_fill(o, [n, n, n], out);
}

/// Clear what scars levelled in the world page at `o`.
fn cut_scars(t: &Terrain, o: [i32; 3], n: i32, out: &mut [u8]) {
    let vs = world::VS;
    let k = (o[0].div_euclid(n), o[2].div_euclid(n));
    if t.scarred(o, n) && out.iter().any(|&m| m != 0) {
        if let Some(cuts) = &t.patch(k).cuts {
            for (j, c) in cuts.iter().enumerate() {
                let Some(c) = c else { continue };
                let y0 = ((c.from / vs).ceil() as i32 - o[1]).max(0);
                let y1 = ((c.to / vs).floor() as i32).saturating_sub(o[1]).min(n);
                for y in y0..y1 {
                    out[(y * n * n) as usize + j] = 0;
                }
            }
        }
    }
}
