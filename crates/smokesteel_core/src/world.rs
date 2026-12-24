//! The voxel world: 5 cm cells with material, shade, crack, burn and sheet owner, addressed by global cell
//! coordinates (WORLD-REWORK S1b). Storage is paged: a 16³ page (one render chunk) is allocated the first time
//! something writes into it; every other cell reads from the level's generator (the terrain and its structures in a
//! big world, air in a room). There is no window: any cell anywhere can be read, edited and simulated, and what is
//! resident is a memory question, not a boundary of the simulation.

use crate::material::{self, id};
use std::collections::HashSet;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

/// Voxel edge in metres.
pub const VS: f32 = 0.05;
/// Size of a room level (the test room, sandbox, museum) and of the renderer's view volumes (GI, fog, reflections),
/// in cells. Not a limit of the world.
pub const NX: i32 = 480;
pub const NY: i32 = 80;
pub const NZ: i32 = 512;
pub const N: usize = (NX * NY * NZ) as usize;
/// Floor thickness in cells (bedrock), top of floor at y = 0.2 m.
pub const FLOOR: i32 = 4;
/// Height of the bedrock perimeter wall in cells.
pub const WALL_H: i32 = 60;
/// Page and render chunk edge in cells; edits mark chunks dirty so the app remeshes only those.
pub const CS: i32 = 16;
pub const CX: i32 = NX / CS;
pub const CY: i32 = NY / CS;
pub const CZ: i32 = NZ / CS;
pub const CHUNKS: usize = (CX * CY * CZ) as usize;
/// Index of a render chunk inside the view volume (renderer side).
#[inline]
pub fn chunk_index(cx: i32, cy: i32, cz: i32) -> usize {
    (cx + CX * (cz + CZ * cy)) as usize
}

const PS3: usize = (CS * CS * CS) as usize;
/// Bits per axis of a packed cell id; x and z are biased so the world may extend to negative coordinates.
pub(crate) const B: u32 = 21;
const M: usize = (1 << B) - 1;
const BIAS: i32 = 1 << 20;
/// Lowest cell row of a big world: bedrock from here down (2457.6 m under height 0; whole blocks of every size,
/// `coarse.rs`). A room's floor is row 0 (`Layer::floor`).
pub const Y_MIN: i32 = -49152;
/// Highest cell row (exclusive).
pub const Y_MAX: i32 = 1 << 20;

/// Packed id of global cell (x, y, z) (valid when `in_bounds`).
#[inline]
pub fn idx(x: i32, y: i32, z: i32) -> usize {
    ((x + BIAS) as usize & M) | (((z + BIAS) as usize & M) << B) | (((y + BIAS) as usize & M) << (2 * B))
}
#[inline]
pub fn in_bounds(x: i32, y: i32, z: i32) -> bool {
    y >= Y_MIN && y < Y_MAX && x > -BIAS && x < BIAS && z > -BIAS && z < BIAS
}
#[inline]
pub fn xyz(i: usize) -> (i32, i32, i32) {
    ((i & M) as i32 - BIAS, ((i >> (2 * B)) & M) as i32 - BIAS, ((i >> B) & M) as i32 - BIAS)
}
/// Render chunk (page) id of the chunk at chunk coordinates (cx, cy, cz): the packed id of its first cell.
#[inline]
pub fn chunk_id(cx: i32, cy: i32, cz: i32) -> usize {
    idx(cx * CS, cy * CS, cz * CS)
}
/// The chunk holding cell `i`.
#[inline]
pub fn chunk_of(i: usize) -> usize {
    let (x, y, z) = xyz(i);
    chunk_id(x.div_euclid(CS), y.div_euclid(CS), z.div_euclid(CS))
}
/// Chunk coordinates of chunk id `c`.
#[inline]
pub fn chunk_xyz(c: usize) -> (i32, i32, i32) {
    let (x, y, z) = xyz(c);
    (x.div_euclid(CS), y.div_euclid(CS), z.div_euclid(CS))
}
#[inline]
fn page_key(i: usize) -> u64 {
    // the id with the in-page bits cleared
    (i & !(0xF | (0xF << B) | (0xF << (2 * B)))) as u64
}
#[inline]
fn page_off(i: usize) -> usize {
    (i & 0xF) | (((i >> B) & 0xF) << 4) | (((i >> (2 * B)) & 0xF) << 8)
}

/// A page held for reading many of its cells (`Layer::page_ref`).
pub enum PageRef<'a> {
    Const(u8),
    Slice(&'a [u8; PS3]),
    Gen(Arc<[u8; PS3]>),
}

/// The page key of cell `i` (cells of one page share it): sort by it to walk many cells page by page.
#[inline]
pub fn page_of(i: usize) -> u64 {
    page_key(i)
}
/// Cell `i`'s offset inside its page.
#[inline]
pub fn offset_of(i: usize) -> usize {
    page_off(i)
}

impl PageRef<'_> {
    /// The 16 cells along x that hold cell `i` (a whole row of the page).
    #[inline]
    pub fn row(&self, i: usize) -> [u8; 16] {
        let o = page_off(i) & !15;
        match self {
            PageRef::Const(v) => [*v; 16],
            PageRef::Slice(p) => p[o..o + 16].try_into().unwrap(),
            PageRef::Gen(p) => p[o..o + 16].try_into().unwrap(),
        }
    }
    /// Cell `i` of this page.
    #[inline]
    pub fn cell(&self, i: usize) -> u8 {
        self.at(page_off(i))
    }
    #[inline]
    fn at(&self, o: usize) -> u8 {
        match self {
            PageRef::Const(v) => *v,
            PageRef::Slice(p) => p[o],
            PageRef::Gen(p) => p[o],
        }
    }
}

/// A few pages of `mat` and `fmask` held for `World::fsolid_in` (a particle's neighbourhood spans at most 8 pages:
/// a lookup each instead of two hashed ones per cell).
#[derive(Default)]
pub struct FsolidCache<'a> {
    slots: Vec<(u64, PageRef<'a>, PageRef<'a>)>,
}

/// Every byte value, so a read of a cell that has no page can hand out a reference.
static VALUES: [u8; 256] = {
    let mut v = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        v[i] = i as u8;
        i += 1;
    }
    v
};

/// What a cell holds before anything wrote it: one value, or a generator (global cell -> value; `page` fills a page
/// at its first cell, index `x + 16 (z + 16 y)`).
#[derive(Clone)]
pub enum Def {
    Const(u8),
    Gen { cell: Arc<dyn Fn(i32, i32, i32) -> u8 + Send + Sync>, page: Arc<dyn Fn((i32, i32, i32), &mut [u8]) + Send + Sync> },
}

/// Generated pages kept for reading: a place nothing wrote is generated once, not on every read (player collision,
/// weather, the renderer's volumes all read untouched ground). Sharded so pool threads rarely meet on a lock; a full
/// shard is emptied (the generator is deterministic, so a dropped page is only made again).
struct GenCache {
    /// Unique per cache and state (never reused, unlike an address): a new one each time pages are dropped, so the
    /// per-thread last page and pages being made meanwhile from the old state are not taken for current ones.
    id: std::sync::atomic::AtomicUsize,
    shards: Vec<std::sync::Mutex<std::collections::HashMap<u64, Arc<[u8; PS3]>>>>,
    /// Pages of one value throughout (open air, deep rock): only the value is kept, so far more of them stay known
    /// (spray flying over a crater reads thousands of air pages a step; building each again cost 0.5 s a frame).
    flat: Vec<std::sync::Mutex<std::collections::HashMap<u64, u8>>>,
    /// One shared page per flat value.
    flat_pages: std::sync::Mutex<std::collections::HashMap<u8, Arc<[u8; PS3]>>>,
}

impl GenCache {
    fn new(id: usize) -> GenCache {
        GenCache {
            id: id.into(),
            shards: (0..GEN_SHARDS).map(|_| Default::default()).collect(),
            flat: (0..GEN_SHARDS).map(|_| Default::default()).collect(),
            flat_pages: Default::default(),
        }
    }
    fn flat_page(&self, v: u8) -> Arc<[u8; PS3]> {
        self.flat_pages.lock().unwrap().entry(v).or_insert_with(|| Arc::from(Box::new([v; PS3]))).clone()
    }
}
fn shard_of(k: u64) -> usize {
    (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 59) as usize % GEN_SHARDS
}
/// Flat pages known per shard.
const FLAT_CAP: usize = 1 << 15;
const GEN_SHARDS: usize = 32;
/// Pages per shard (32 × 256 pages × 4 KB = 32 MB a layer at most).
const GEN_CAP: usize = 256;

thread_local! {
    /// The last generated page this thread read (cache, page key, page): runs of reads in one page skip the lock.
    static GEN_LAST: std::cell::RefCell<(usize, u64, Option<Arc<[u8; PS3]>>)> = const { std::cell::RefCell::new((0, u64::MAX, None)) };
}

/// One cell layer, paged. `layer[i]` reads (the default where no page exists); `layer[i] = v` writes (allocating
/// the page from the default).
#[derive(Clone)]
pub struct Layer {
    /// Lowest row that is not bedrock (set by `World::with_def`).
    floor: i32,
    def: Def,
    gen: Arc<GenCache>,
    // open addressing: page key -> slot
    keys: Vec<u64>,
    slots: Vec<u32>,
    used: usize,
    pages: Vec<Box<[u8; PS3]>>,
    page_keys: Vec<u64>,
}

const EMPTY: u64 = u64::MAX;

impl Layer {
    #[inline]
    pub fn floor(&self) -> i32 {
        self.floor
    }
    pub fn new(def: Def) -> Layer {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let gen = Arc::new(GenCache::new(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        Layer { floor: 0, def, gen, keys: vec![EMPTY; 64], slots: vec![0; 64], used: 0, pages: Vec::new(), page_keys: Vec::new() }
    }
    /// The generated page with key `k` (a `Gen` default only), from the cache or made now.
    /// Generated pages this layer's cache holds (full pages, flat ones) and its own written pages (memory report).
    pub fn mem_pages(&self) -> (usize, usize, usize) {
        let full = self.gen.shards.iter().map(|s| s.lock().unwrap().len()).sum();
        let flat = self.gen.flat.iter().map(|s| s.lock().unwrap().len()).sum();
        (full, flat, self.pages.len())
    }

    /// Is the page of cell `i` at hand (stored, made before, or not made by a generator at all)?
    pub fn at_hand(&self, i: usize) -> bool {
        if !matches!(self.def, Def::Gen { .. }) || self.has_page(i) {
            return true;
        }
        let k = page_key(i);
        let si = shard_of(k);
        self.gen.shards[si].lock().unwrap().contains_key(&k) || self.gen.flat[si].lock().unwrap().contains_key(&k)
    }
    fn gen_page(&self, k: u64) -> Arc<[u8; PS3]> {
        let id = self.gen.id.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(p) = GEN_LAST.with(|l| {
            let l = l.borrow();
            if l.0 == id && l.1 == k {
                l.2.clone()
            } else {
                None
            }
        }) {
            return p;
        }
        let si = shard_of(k);
        let shard = &self.gen.shards[si];
        let hit = shard.lock().unwrap().get(&k).cloned();
        let flat = if hit.is_none() { self.gen.flat[si].lock().unwrap().get(&k).copied() } else { None };
        let p = match (hit, flat) {
            (Some(p), _) => p,
            (None, Some(v)) => self.gen.flat_page(v),
            (None, None) => {
                let mut p = Box::new([0u8; PS3]);
                if let Def::Gen { page, .. } = &self.def {
                    let (x, y, z) = xyz(k as usize);
                    page((x, y, z), &mut p[..]);
                }
                let v0 = p[0];
                if p.iter().all(|&v| v == v0) {
                    let mut f = self.gen.flat[si].lock().unwrap();
                    if f.len() >= FLAT_CAP {
                        f.clear();
                    }
                    if self.gen.id.load(std::sync::atomic::Ordering::SeqCst) == id {
                        f.insert(k, v0);
                    }
                    drop(f);
                    let p = self.gen.flat_page(v0);
                    GEN_LAST.with(|l| *l.borrow_mut() = (id, k, Some(p.clone())));
                    return p;
                }
                let p: Arc<[u8; PS3]> = Arc::from(p);
                let mut s = shard.lock().unwrap();
                if s.len() >= GEN_CAP {
                    // drop an eighth, not the lot: emptying a shard made every page in use be built again at once
                    // (a splash over a crater lake reads thousands of generated pages a step: 0.5 s a frame)
                    let old: Vec<u64> = s.keys().take(GEN_CAP / 8).copied().collect();
                    for k in old {
                        s.remove(&k);
                    }
                }
                if self.gen.id.load(std::sync::atomic::Ordering::SeqCst) == id {
                    s.insert(k, p.clone());
                }
                p
            }
        };
        GEN_LAST.with(|l| *l.borrow_mut() = (id, k, Some(p.clone())));
        p
    }
    #[inline]
    fn find(&self, k: u64) -> Option<usize> {
        let mask = self.keys.len() - 1;
        let mut h = (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask;
        loop {
            let e = self.keys[h];
            if e == k {
                return Some(self.slots[h] as usize);
            }
            if e == EMPTY {
                return None;
            }
            h = (h + 1) & mask;
        }
    }
    fn insert_key(&mut self, k: u64, slot: u32) {
        if (self.used + 1) * 2 > self.keys.len() {
            let old: Vec<(u64, u32)> = self.keys.iter().zip(&self.slots).filter(|(k, _)| **k != EMPTY).map(|(k, s)| (*k, *s)).collect();
            let n = self.keys.len() * 2;
            self.keys = vec![EMPTY; n];
            self.slots = vec![0; n];
            self.used = 0;
            for (k, s) in old {
                self.insert_key(k, s);
            }
        }
        let mask = self.keys.len() - 1;
        let mut h = (k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask;
        while self.keys[h] != EMPTY {
            h = (h + 1) & mask;
        }
        self.keys[h] = k;
        self.slots[h] = slot;
        self.used += 1;
    }
    /// The default value of cell `i`.
    #[inline]
    pub fn default_at(&self, i: usize) -> u8 {
        match &self.def {
            Def::Const(v) => *v,
            Def::Gen { .. } => self.gen_page(page_key(i))[page_off(i)],
        }
    }
    /// The generator's value of one cell without making (or caching) its page: for sparse samples over large areas
    /// (`coarse.rs` reading a tower's bricks), where generating whole pages cost seconds.
    #[inline]
    pub fn gen_cell(&self, x: i32, y: i32, z: i32) -> u8 {
        match &self.def {
            Def::Const(v) => *v,
            Def::Gen { cell, .. } => cell(x, y, z),
        }
    }
    /// What page-reading code holds to read many cells of one page: the stored page, a generated one, or one value.
    /// Untouched cells come from a generator (not one constant value).
    pub fn is_gen(&self) -> bool {
        matches!(self.def, Def::Gen { .. })
    }
    pub fn page_ref(&self, i: usize) -> PageRef<'_> {
        let k = page_key(i);
        match self.find(k) {
            Some(s) => PageRef::Slice(&self.pages[s]),
            None => match &self.def {
                Def::Const(v) => PageRef::Const(*v),
                Def::Gen { .. } => PageRef::Gen(self.gen_page(k)),
            },
        }
    }
    /// The page holding chunk `c` (a chunk id), if any.
    #[inline]
    pub fn page(&self, c: usize) -> Option<&[u8; PS3]> {
        self.find(page_key(c)).map(|s| &*self.pages[s])
    }
    /// The page of chunk `c`, created from the default if missing.
    pub fn page_mut(&mut self, c: usize) -> &mut [u8; PS3] {
        let k = page_key(c);
        let s = match self.find(k) {
            Some(s) => s,
            None => {
                let mut p: Box<[u8; PS3]> = Box::new([0u8; PS3]);
                match &self.def {
                    Def::Const(v) => p.fill(*v),
                    Def::Gen { .. } => p.copy_from_slice(&self.gen_page(k)[..]),
                }
                let s = self.pages.len();
                self.pages.push(p);
                self.page_keys.push(k);
                self.insert_key(k, s as u32);
                s
            }
        };
        &mut self.pages[s]
    }
    /// A layer holding copies of only this layer's stored pages that meet the box of `n` cells at `lo`, with the same
    /// default and generator (shared cache): reads of the box from it match this layer, on any thread, without the
    /// generator having run here (a support check copies a building this way and generates on its worker).
    pub fn snapshot(&self, lo: [i32; 3], n: [i32; 3]) -> Layer {
        let mut out = Layer { floor: self.floor, def: self.def.clone(), gen: self.gen.clone(), keys: vec![EMPTY; 64], slots: vec![0; 64], used: 0, pages: Vec::new(), page_keys: Vec::new() };
        if self.pages.is_empty() {
            return out;
        }
        let p0 = [0, 1, 2].map(|a| lo[a].div_euclid(CS));
        let p1 = [0, 1, 2].map(|a| (lo[a] + n[a] - 1).div_euclid(CS));
        for py in p0[1].max(self.floor / CS)..=p1[1] {
            for pz in p0[2]..=p1[2] {
                for px in p0[0]..=p1[0] {
                    let k = page_key(idx(px * CS, py * CS, pz * CS));
                    if let Some(s) = self.find(k) {
                        let slot = out.pages.len() as u32;
                        out.pages.push(self.pages[s].clone());
                        out.page_keys.push(k);
                        out.insert_key(k, slot);
                    }
                }
            }
        }
        out
    }
    /// Copy the box of `n` cells at global cell `lo` into `out` (index `x + n.x (z + n.z y)`), page by page.
    pub fn read_box(&self, lo: [i32; 3], n: [i32; 3], out: &mut [u8]) {
        self.read_box_with(lo, n, out, None, &|_, _| true);
    }
    /// `read_box`, leaving out the pages `want(first cell, one past the last)` says no to (0 there: `out` starts so).
    pub fn read_box_where(&self, lo: [i32; 3], n: [i32; 3], out: &mut [u8], want: &(dyn Fn([i32; 3], [i32; 3]) -> bool + Sync)) {
        self.read_box_with(lo, n, out, None, want);
    }
    /// `read_box`, and what the box held before anything wrote it (the default or the generator) into `def` in the
    /// same layout. Big boxes are read on the pool, a page per task.
    pub fn read_box_with(&self, lo: [i32; 3], n: [i32; 3], out: &mut [u8], def: Option<&mut [u8]>, want: &(dyn Fn([i32; 3], [i32; 3]) -> bool + Sync)) {
        let p0 = [0, 1, 2].map(|a| lo[a].div_euclid(CS));
        let p1 = [0, 1, 2].map(|a| (lo[a] + n[a] - 1).div_euclid(CS));
        let pn = [0, 1, 2].map(|a| (p1[a] - p0[a] + 1) as usize);
        let count = pn[0] * pn[1] * pn[2];
        let want_def = def.is_some();
        // a constant default: fill once, then copy only the pages that exist
        let cfill = match self.def {
            Def::Const(v) if lo[1] >= 0 && !want_def => {
                out.fill(v);
                true
            }
            _ => false,
        };
        if cfill && self.pages.is_empty() {
            return;
        }
        let (op, dp) = (out.as_mut_ptr() as usize, def.map_or(0, |d| d.as_mut_ptr() as usize));
        let task = |t: usize| {
            let (px, pz, py) = (p0[0] + (t % pn[0]) as i32, p0[2] + ((t / pn[0]) % pn[2]) as i32, p0[1] + (t / (pn[0] * pn[2])) as i32);
            let po = [px * CS, py * CS, pz * CS];
            if !want(po, [po[0] + CS, po[1] + CS, po[2] + CS]) {
                return;
            }
            let mut gen = [0u8; PS3];
            let have = if po[1] < self.floor { None } else { self.page(idx(po[0], po[1], po[2])) };
            if cfill && have.is_none() {
                return;
            }
            let need_gen = have.is_none() || want_def;
            if need_gen {
                if po[1] < self.floor {
                    gen.fill(id::BEDROCK);
                } else {
                    match &self.def {
                        Def::Const(v) => gen.fill(*v),
                        Def::Gen { .. } => gen.copy_from_slice(&self.gen_page(page_key(idx(po[0], po[1], po[2])))[..]),
                    }
                }
            }
            let src: &[u8] = match have {
                Some(p) => &p[..],
                None => &gen[..],
            };
            let a = [0, 1, 2].map(|k| lo[k].max(po[k]));
            let b = [0, 1, 2].map(|k| (lo[k] + n[k]).min(po[k] + CS));
            let len = (b[0] - a[0]) as usize;
            for y in a[1]..b[1] {
                for z in a[2]..b[2] {
                    let s0 = ((a[0] - po[0]) + CS * ((z - po[2]) + CS * (y - po[1]))) as usize;
                    let d0 = ((a[0] - lo[0]) + n[0] * ((z - lo[2]) + n[2] * (y - lo[1]))) as usize;
                    // SAFETY: every page writes its own part of the box, and the buffers outlive the run
                    unsafe {
                        std::ptr::copy_nonoverlapping(src.as_ptr().add(s0), (op as *mut u8).add(d0), len);
                        if want_def {
                            std::ptr::copy_nonoverlapping(gen.as_ptr().add(s0), (dp as *mut u8).add(d0), len);
                        }
                    }
                }
            }
        };
        if count >= 32 {
            crate::pool::Pool::get().run(count, &task);
        } else {
            (0..count).for_each(task);
        }
    }
    /// Copy what the box of `n` cells at `lo` held before anything wrote it (the default or the generator), in the
    /// layout of `read_box`.
    pub fn read_default_box(&self, lo: [i32; 3], n: [i32; 3], out: &mut [u8]) {
        match &self.def {
            Def::Const(v) => out.fill(*v),
            Def::Gen { .. } => {
                let mut tmp = vec![0u8; PS3];
                let p0 = [0, 1, 2].map(|a| lo[a].div_euclid(CS));
                let p1 = [0, 1, 2].map(|a| (lo[a] + n[a] - 1).div_euclid(CS));
                for py in p0[1]..=p1[1] {
                    for pz in p0[2]..=p1[2] {
                        for px in p0[0]..=p1[0] {
                            let po = [px * CS, py * CS, pz * CS];
                            if po[1] < self.floor {
                                tmp.fill(id::BEDROCK);
                            } else {
                                tmp.copy_from_slice(&self.gen_page(page_key(idx(po[0], po[1], po[2])))[..]);
                            }
                            let a = [0, 1, 2].map(|k| lo[k].max(po[k]));
                            let b = [0, 1, 2].map(|k| (lo[k] + n[k]).min(po[k] + CS));
                            for y in a[1]..b[1] {
                                for z in a[2]..b[2] {
                                    let s0 = ((a[0] - po[0]) + CS * ((z - po[2]) + CS * (y - po[1]))) as usize;
                                    let d0 = ((a[0] - lo[0]) + n[0] * ((z - lo[2]) + n[2] * (y - lo[1]))) as usize;
                                    let len = (b[0] - a[0]) as usize;
                                    out[d0..d0 + len].copy_from_slice(&tmp[s0..s0 + len]);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    /// Write the box of `n` cells at `lo` from `data` (layout as `read_box`); pages that do not exist are only
    /// created where a value differs from the constant default.
    pub fn write_box(&mut self, lo: [i32; 3], n: [i32; 3], data: &[u8]) {
        let p0 = [0, 1, 2].map(|a| lo[a].div_euclid(CS));
        let p1 = [0, 1, 2].map(|a| (lo[a] + n[a] - 1).div_euclid(CS));
        let cdef = if let Def::Const(v) = self.def { Some(v) } else { None };
        for py in p0[1].max(self.floor / CS)..=p1[1] {
            for pz in p0[2]..=p1[2] {
                for px in p0[0]..=p1[0] {
                    let po = [px * CS, py * CS, pz * CS];
                    let a = [0, 1, 2].map(|k| lo[k].max(po[k]));
                    let b = [0, 1, 2].map(|k| (lo[k] + n[k]).min(po[k] + CS));
                    let c = idx(po[0], po[1], po[2]);
                    if !self.has_page(c) {
                        let need = cdef.map_or(true, |v| {
                            (a[1]..b[1]).any(|y| (a[2]..b[2]).any(|z| (a[0]..b[0]).any(|x| data[((x - lo[0]) + n[0] * ((z - lo[2]) + n[2] * (y - lo[1]))) as usize] != v)))
                        });
                        if !need {
                            continue;
                        }
                    }
                    let page = self.page_mut(c);
                    for y in a[1]..b[1] {
                        for z in a[2]..b[2] {
                            let d0 = ((a[0] - po[0]) + CS * ((z - po[2]) + CS * (y - po[1]))) as usize;
                            let s0 = ((a[0] - lo[0]) + n[0] * ((z - lo[2]) + n[2] * (y - lo[1]))) as usize;
                            let len = (b[0] - a[0]) as usize;
                            page[d0..d0 + len].copy_from_slice(&data[s0..s0 + len]);
                        }
                    }
                }
            }
        }
    }
    /// Put a whole page in (a prepared page for chunk `c`).
    pub fn set_page(&mut self, c: usize, data: &[u8]) {
        self.page_mut(c).copy_from_slice(data);
    }
    /// Is there a page for chunk `c`?
    pub fn has_page(&self, c: usize) -> bool {
        self.find(page_key(c)).is_some()
    }
    /// Chunk ids of every page.
    pub fn page_ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.page_keys.iter().map(|k| *k as usize)
    }
    /// Pages and their chunk ids.
    pub fn pages(&self) -> impl Iterator<Item = (usize, &[u8; PS3])> + '_ {
        self.page_keys.iter().zip(self.pages.iter()).map(|(k, p)| (*k as usize, &**p))
    }
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }
    /// The generator changed (a scar, `terrain::Scar`): forget every generated page so the next read makes it anew.
    pub fn regen(&mut self) {
        self.gen = Arc::new(GenCache::new(Self::next_gen()));
    }
    fn next_gen() -> usize {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1 << 40);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    /// The generator changed inside global cell box `lo..hi`: forget only the pages there. (Each blast dropped them
    /// all, and the next one 50 m on generated every page it read again: 40 ms of a 50 ms blast.)
    pub fn regen_box(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        let p0 = [0, 1, 2].map(|a| lo[a].div_euclid(CS));
        let p1 = [0, 1, 2].map(|a| (hi[a] - 1).div_euclid(CS));
        let n: i64 = (0..3).map(|a| (p1[a] - p0[a] + 1).max(0) as i64).product();
        if n > 40_000 {
            return self.regen();
        }
        // first the new state, then the pages: one made from the old state is either dropped here or not kept
        self.gen.id.store(Self::next_gen(), std::sync::atomic::Ordering::SeqCst);
        for y in p0[1].max(self.floor / CS)..=p1[1] {
            for z in p0[2]..=p1[2] {
                for x in p0[0]..=p1[0] {
                    let k = page_key(idx(x * CS, y * CS, z * CS));
                    let si = shard_of(k);
                    self.gen.shards[si].lock().unwrap().remove(&k);
                    self.gen.flat[si].lock().unwrap().remove(&k);
                }
            }
        }
    }
    /// Drop every page (everything reads as the default again).
    pub fn clear(&mut self) {
        self.keys.iter_mut().for_each(|k| *k = EMPTY);
        self.used = 0;
        self.pages.clear();
        self.page_keys.clear();
    }
    /// Set every page to the default value (scratch layers with a constant default keep their pages).
    pub fn reset(&mut self) {
        if let Def::Const(v) = self.def {
            for p in &mut self.pages {
                p.fill(v);
            }
        } else {
            self.clear();
        }
    }
}

impl Index<usize> for Layer {
    type Output = u8;
    #[inline]
    fn index(&self, i: usize) -> &u8 {
        match self.find(page_key(i)) {
            Some(s) => &self.pages[s][page_off(i)],
            None => &VALUES[self.default_at(i) as usize],
        }
    }
}

impl IndexMut<usize> for Layer {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut u8 {
        let o = page_off(i);
        &mut self.page_mut(i)[o]
    }
}

/// Deterministic per-cell hash in 0..1 (bit-identical to the prototype's `hash`).
pub fn hash(x: i32, y: i32, z: i32) -> f32 {
    let mut h = x.wrapping_mul(374761393).wrapping_add(y.wrapping_mul(668265263)).wrapping_add(z.wrapping_mul(1440662683));
    h = (h ^ ((h as u32) >> 13) as i32).wrapping_mul(1274126177);
    let u = h as u32;
    (u ^ (u >> 16)) as f32 / 4294967296.0
}

/// Per-voxel colour variation from the material's `Pattern` (brick courses and mortar, planks, panel seams,
/// metal mottling, cut blocks).
pub fn shade_for(m: u8, x: i32, y: i32, z: i32) -> u8 {
    use material::Pattern::*;
    let r = hash(x, y, z);
    let v = match material::material(m).pattern {
        Noise { base, var } => base as f32 + r * var as f32,
        Courses { h, len, .. } => {
            let c = y.div_euclid(h);
            let u = x + z + (c & 1) * (len / 2);
            if y.rem_euclid(h) == h - 1 || u.rem_euclid(len) == len - 1 {
                10.0 + r * 20.0
            } else {
                70.0 + hash(u.div_euclid(len), c, 5) * 120.0 + r * 35.0
            }
        }
        Planks { h, len } => 60.0 + hash(y.div_euclid(h), (x + z).div_euclid(len), 3) * 130.0 + r * 35.0,
        Panels { grid } => {
            if x % grid == 0 || y % grid == 0 || z % grid == 0 {
                60.0
            } else {
                150.0 + r * 45.0
            }
        }
        Mottle { shift } => 120.0 + hash(x >> shift, y >> shift, z >> shift) * 60.0 + r * 45.0,
        Blocks { size, .. } => {
            // running bond on the rows so the blocks read as laid, not a grid
            let row = y.div_euclid(size);
            let off = (row & 1) * (size / 2);
            let (bx, bz) = ((x + off).div_euclid(size), (z + off).div_euclid(size));
            if y.rem_euclid(size) == size - 1 || (x + off).rem_euclid(size) == size - 1 || (z + off).rem_euclid(size) == size - 1 {
                12.0 + r * 18.0
            } else {
                90.0 + hash(bx, row, bz) * 90.0 + r * 30.0
            }
        }
        Pores { size } => {
            // a pore where a jittered point of a coarse lattice falls in this cell's neighbourhood
            let (cx, cy, cz) = (x.div_euclid(size), y.div_euclid(size), z.div_euclid(size));
            if hash(cx, cy, cz + 11) < 0.55 && hash(x, y + 7, z) < 0.45 {
                14.0 + r * 16.0
            } else {
                95.0 + hash(cx, cy, cz) * 80.0 + r * 50.0
            }
        }
    };
    v as u8
}

pub struct World {
    pub mat: Layer,
    pub shade: Layer,
    /// Crack level 0..3 (visual damage, see docs `[wear]`).
    pub crack: Layer,
    /// Burn/soot level 0..15.
    pub burn: Layer,
    /// Owning sheet id (0 = none), see `sheet`.
    pub owner: Layer,
    /// Cells loose bodies fill this frame, as fluids see them (a crate holds water, a ball displaces it). Only the
    /// fluid solver reads it (`fsolid`); everything else collides with bodies its own way.
    pub fmask: Layer,
    fmask_list: Vec<usize>,
    /// Chunks whose mesh is stale (chunk ids, without duplicates).
    dirty: Vec<usize>,
    dirty_set: HashSet<usize>,
    /// Edit log (multiplayer-ready rule, `[netplan]`): chunks changed since the level loaded (`edited_set`) and
    /// chunks changed since a consumer last took them (`edits`).
    edited_set: HashSet<usize>,
    /// Chunks marked lately in all four edit lists (`mark_dirty` skips their hash sets: a blast marks tens of
    /// thousands of cells in a few chunks); emptied whenever any of the lists is taken or cleared.
    marked: [usize; 8],
    marked_at: usize,
    edits: Vec<usize>,
    edits_set: HashSet<usize>,
    /// Chunks changed since the gas last took them (it works out what is open again there).
    gas_edits: Vec<usize>,
    gas_edits_set: HashSet<usize>,
    /// Chunks changed since the water columns last took them (they find their beds and walls again there).
    col_edits: Vec<usize>,
    col_edits_set: HashSet<usize>,
    /// Boxes (x0, x1, z0, z1, y0, y1) whose support must be recomputed; edits close together share a box, scattered
    /// ones keep their own (one box around a whole blast spray would recompute the whole level).
    pub stab_boxes: Vec<[i32; 6]>,
    /// Grain cells (sand) that may move: next to a cell that was just emptied, or just placed.
    pub grain_wake: Vec<usize>,
    /// An invalid cell was passed to `clear_cell` (a bug upstream): the first caller and index, logged by
    /// `Game::step` instead of crashing.
    pub bad_cell: Option<(&'static std::panic::Location<'static>, usize)>,
    /// Kept for patterns (`shade_for` takes global coordinates; cells are global now, so it is zero).
    pub shade_origin: (i32, i32, i32),
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    /// An empty world of air (a room level builds its floor and walls into it).
    pub fn new() -> Self {
        Self::with_def(Def::Const(0), Def::Const(0))
    }
    /// A world whose untouched cells come from a generator: `mat` its materials, `shade` their shades.
    pub fn with_def(mat: Def, shade: Def) -> Self {
        let floor = if matches!(mat, Def::Gen { .. }) { Y_MIN } else { 0 };
        let mut w = World {
            mat: Layer::new(mat),
            shade: Layer::new(shade),
            crack: Layer::new(Def::Const(0)),
            burn: Layer::new(Def::Const(0)),
            owner: Layer::new(Def::Const(0)),
            fmask: Layer::new(Def::Const(0)),
            fmask_list: Vec::new(),
            dirty: Vec::new(),
            dirty_set: HashSet::new(),
            edited_set: HashSet::new(),
            marked: [usize::MAX; 8],
            marked_at: 0,
            edits: Vec::new(),
            edits_set: HashSet::new(),
            gas_edits: Vec::new(),
            gas_edits_set: HashSet::new(),
            col_edits: Vec::new(),
            col_edits_set: HashSet::new(),
            stab_boxes: Vec::new(),
            grain_wake: Vec::new(),
            bad_cell: None,
            shade_origin: (0, 0, 0),
        };
        for l in [&mut w.mat, &mut w.shade, &mut w.crack, &mut w.burn, &mut w.owner, &mut w.fmask] {
            l.floor = floor;
        }
        w
    }
    /// Lowest row that is not bedrock.
    #[inline]
    pub fn floor(&self) -> i32 {
        self.mat.floor
    }
    /// Mark the chunk of a cell (and neighbouring chunks when it sits on a chunk border) for remeshing.
    pub fn mark_dirty(&mut self, x: i32, y: i32, z: i32) {
        let axis = |v: i32| -> [i32; 2] {
            let a = v.div_euclid(CS);
            match v.rem_euclid(CS) {
                0 => [a, a - 1],
                r if r == CS - 1 => [a, a + 1],
                _ => [a, a],
            }
        };
        let (xs, ys, zs) = (axis(x), axis(y), axis(z));
        for &a in &xs {
            for &b in &ys {
                if b < self.floor() / CS {
                    continue;
                }
                for &c in &zs {
                    let ci = chunk_id(a, b, c);
                    if self.marked.contains(&ci) {
                        continue;
                    }
                    self.marked[self.marked_at] = ci;
                    self.marked_at = (self.marked_at + 1) & 7;
                    if self.dirty_set.insert(ci) {
                        self.dirty.push(ci);
                    }
                    self.edited_set.insert(ci);
                    if self.edits_set.insert(ci) {
                        self.edits.push(ci);
                    }
                    if self.gas_edits_set.insert(ci) {
                        self.gas_edits.push(ci);
                    }
                    if self.col_edits_set.insert(ci) {
                        self.col_edits.push(ci);
                    }
                }
            }
        }
    }
    /// Chunk (a, b, c) and those beside it look different (rubble the generator already knows of): meshed again, and
    /// air and water look again, but nothing was damaged: no write to the store, no support or load check.
    pub fn mark_shown(&mut self, a: i32, b: i32, c: i32) {
        for (x, y, z) in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            if b + y < self.floor() / CS {
                continue;
            }
            let ci = chunk_id(a + x, b + y, c + z);
            if self.dirty_set.insert(ci) {
                self.dirty.push(ci);
            }
        }
        let ci = chunk_id(a, b, c);
        if self.gas_edits_set.insert(ci) {
            self.gas_edits.push(ci);
        }
        if self.col_edits_set.insert(ci) {
            self.col_edits.push(ci);
        }
    }
    /// `mark_dirty` for many cells at once (a house breaking off): each chunk they touch (and the chunk beside a
    /// border cell) marked once, through a flag per chunk over their box, instead of set lookups per cell.
    pub fn mark_dirty_many(&mut self, cells: &[(i32, i32, i32)]) {
        if cells.len() < 2048 {
            for &(x, y, z) in cells {
                self.mark_dirty(x, y, z);
            }
            return;
        }
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for &(x, y, z) in cells {
            for (a, v) in [x, y, z].into_iter().enumerate() {
                lo[a] = lo[a].min(v.div_euclid(CS) - 1);
                hi[a] = hi[a].max(v.div_euclid(CS) + 1);
            }
        }
        let n = [hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1];
        let mut bits = vec![false; (n[0] * n[1] * n[2]) as usize];
        let axis = |v: i32| -> [i32; 2] {
            let a = v.div_euclid(CS);
            match v.rem_euclid(CS) {
                0 => [a, a - 1],
                r if r == CS - 1 => [a, a + 1],
                _ => [a, a],
            }
        };
        for &(x, y, z) in cells {
            let (xs, ys, zs) = (axis(x), axis(y), axis(z));
            for &a in &xs {
                for &b in &ys {
                    for &c in &zs {
                        bits[((a - lo[0]) + n[0] * ((c - lo[2]) + n[2] * (b - lo[1]))) as usize] = true;
                    }
                }
            }
        }
        for b in 0..n[1] {
            for c in 0..n[2] {
                for a in 0..n[0] {
                    if bits[(a + n[0] * (c + n[2] * b)) as usize] {
                        // a cell in a chunk's middle marks only that chunk
                        let (a, b, c) = (a + lo[0], b + lo[1], c + lo[2]);
                        self.mark_dirty(a * CS + CS / 2, b * CS + CS / 2, c * CS + CS / 2);
                    }
                }
            }
        }
    }
    /// Grow the box that the next stability run must cover.
    pub fn mark_stab(&mut self, x: i32, y: i32, z: i32) {
        const JOIN: i32 = 16;
        for b in &mut self.stab_boxes {
            if x >= b[0] - JOIN && x <= b[1] + JOIN && z >= b[2] - JOIN && z <= b[3] + JOIN && y >= b[4] - JOIN && y <= b[5] + JOIN {
                b[0] = b[0].min(x);
                b[1] = b[1].max(x);
                b[2] = b[2].min(z);
                b[3] = b[3].max(z);
                b[4] = b[4].min(y);
                b[5] = b[5].max(y);
                return;
            }
        }
        self.stab_boxes.push([x, x, z, z, y, y]);
    }
    /// Grow the support box to cover cells `lo`..=`hi` (one call for a whole brush edit).
    pub fn mark_stab_box(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        const JOIN: i32 = 16;
        for b in &mut self.stab_boxes {
            if lo[0] <= b[1] + JOIN && hi[0] >= b[0] - JOIN && lo[2] <= b[3] + JOIN && hi[2] >= b[2] - JOIN && lo[1] <= b[5] + JOIN && hi[1] >= b[4] - JOIN {
                *b = [b[0].min(lo[0]), b[1].max(hi[0]), b[2].min(lo[2]), b[3].max(hi[2]), b[4].min(lo[1]), b[5].max(hi[1])];
                return;
            }
        }
        self.stab_boxes.push([lo[0], hi[0], lo[2], hi[2], lo[1], hi[1]]);
    }
    /// Take the list of chunks to remesh (chunk ids).
    pub fn take_dirty(&mut self) -> Vec<usize> {
        self.dirty_set.clear();
        self.marked = [usize::MAX; 8];
        std::mem::take(&mut self.dirty)
    }
    /// Mark every chunk that has cells of its own for remeshing.
    pub fn mark_all_dirty(&mut self) {
        let ids: Vec<usize> = self.mat.page_ids().collect();
        for ci in ids {
            if self.dirty_set.insert(ci) {
                self.dirty.push(ci);
            }
        }
    }
    /// Ids of every resident cell whose material passes `want` (pages in parallel on the pool): systems that look
    /// for their sources (radiation, electricity) rescan after a level load. Untouched generated cells are not
    /// scanned.
    pub fn find_cells(&self, want: impl Fn(u8) -> bool + Sync) -> Vec<usize> {
        let lut: [bool; 256] = std::array::from_fn(|m| want(m as u8));
        if !lut.iter().any(|&b| b) {
            return Vec::new();
        }
        let pages: Vec<(usize, &[u8; PS3])> = self.mat.pages().collect();
        let parts: Vec<std::sync::Mutex<Vec<usize>>> = (0..pages.len()).map(|_| std::sync::Mutex::new(Vec::new())).collect();
        crate::pool::Pool::get().run(pages.len(), &|j| {
            let (c, p) = pages[j];
            let (x0, y0, z0) = xyz(c);
            let v: Vec<usize> = p
                .iter()
                .enumerate()
                .filter(|(_, &m)| lut[m as usize])
                .map(|(o, _)| {
                    let o = o as i32;
                    idx(x0 + (o & 15), y0 + (o >> 8), z0 + ((o >> 4) & 15))
                })
                .collect();
            *parts[j].lock().unwrap() = v;
        });
        let mut out: Vec<usize> = parts.into_iter().flat_map(|p| p.into_inner().unwrap()).collect();
        out.sort_unstable();
        out
    }
    /// Take the chunks changed since the last call (edit log consumers).
    /// Take the chunks changed since the gas last asked (chunk ids).
    pub fn take_gas_edits(&mut self) -> Vec<usize> {
        self.gas_edits_set.clear();
        self.marked = [usize::MAX; 8];
        std::mem::take(&mut self.gas_edits)
    }
    /// Take the chunks changed since the water columns last asked (chunk ids).
    pub fn take_col_edits(&mut self) -> Vec<usize> {
        self.col_edits_set.clear();
        self.marked = [usize::MAX; 8];
        std::mem::take(&mut self.col_edits)
    }
    pub fn take_edits(&mut self) -> Vec<usize> {
        self.edits_set.clear();
        self.marked = [usize::MAX; 8];
        std::mem::take(&mut self.edits)
    }
    /// Has this chunk changed since the level loaded?
    pub fn is_edited(&self, chunk: usize) -> bool {
        self.edited_set.contains(&chunk)
    }
    /// How many chunks have changed since the level loaded.
    pub fn edited_count(&self) -> usize {
        self.edited_set.len()
    }
    /// Forget the edit log (after building a level: what the level is made of is not an edit).
    pub fn clear_edits(&mut self) {
        self.take_edits();
        self.edited_set.clear();
        self.marked = [usize::MAX; 8];
    }
    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }
    /// Remove a voxel completely (material, crack, burn, owner) and mark it for remesh and stability.
    #[inline]
    #[track_caller]
    pub fn clear_cell(&mut self, i: usize) {
        let (x, y, z) = xyz(i);
        if !in_bounds(x, y, z) {
            self.bad_cell.get_or_insert((std::panic::Location::caller(), i));
            return;
        }
        // a grain leaving only matters for support if something that is not a grain rested on it
        let was = self.mat[i];
        let was_grain = was > 1 && crate::material::material(was).class & crate::material::class::GRAIN != 0;
        self.mat[i] = 0;
        if self.crack[i] != 0 {
            self.crack[i] = 0;
        }
        if self.burn[i] != 0 {
            self.burn[i] = 0;
        }
        if self.owner[i] != 0 {
            self.owner[i] = 0;
        }
        self.mark_dirty(x, y, z);
        let above = self.mat[idx(x, y + 1, z)];
        // natural ground with nothing built on it holds nothing up (`clear_many`): lava eating a field, a crater
        let ground = |m: u8| m != 0 && crate::material::material(m).smooth;
        let bare = ground(was) && (above == 0 || ground(above));
        if !bare && (!was_grain || (above > 1 && crate::material::material(above).class & crate::material::class::GRAIN == 0)) {
            self.mark_stab(x, y, z);
        }
        // grains above or beside the hole may now fall into it
        for (a, b, c) in [(0, 1, 0), (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
            let (nx, ny, nz) = (x + a, y + b, z + c);
            if in_bounds(nx, ny, nz) {
                let j = idx(nx, ny, nz);
                let m = self.mat[j];
                if m != 0 && material::material(m).class & material::class::GRAIN != 0 {
                    self.grain_wake.push(j);
                }
            }
        }
    }
    /// Remove many voxels at once (a brush edit): `clear_cell` for each, but one support box for all of them and no
    /// grain check — the caller wakes the grains it saw around the hole. Natural ground (`Material::smooth`) going
    /// only needs a support check when something built rests on it (a crater in a field holds nothing up, and its
    /// check copied millions of generated cells).
    pub fn clear_many(&mut self, cells: &[usize]) {
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for &i in cells {
            let (x, y, z) = xyz(i);
            if !in_bounds(x, y, z) {
                continue;
            }
            let was = self.mat[i];
            self.mat[i] = 0;
            let above = self.mat[idx(x, y + 1, z)];
            let ground = |m: u8| m != 0 && material::material(m).smooth;
            if ground(was) && (above == 0 || ground(above)) {
                if self.crack[i] != 0 {
                    self.crack[i] = 0;
                }
                if self.burn[i] != 0 {
                    self.burn[i] = 0;
                }
                if self.owner[i] != 0 {
                    self.owner[i] = 0;
                }
                self.mark_dirty(x, y, z);
                continue;
            }
            if self.crack[i] != 0 {
                self.crack[i] = 0;
            }
            if self.burn[i] != 0 {
                self.burn[i] = 0;
            }
            if self.owner[i] != 0 {
                self.owner[i] = 0;
            }
            self.mark_dirty(x, y, z);
            lo = [lo[0].min(x), lo[1].min(y), lo[2].min(z)];
            hi = [hi[0].max(x), hi[1].max(y), hi[2].max(z)];
        }
        if lo[0] <= hi[0] {
            self.mark_stab_box(lo, hi);
        }
    }
    #[inline]
    /// The shade of a box whose materials `mat` were just read (`Layer::read_box` layout): stored shade where the
    /// cell's page was written, else the shade the material gets there (what the generator would give, without
    /// running it again).
    pub fn read_shade_box(&self, lo: [i32; 3], n: [i32; 3], mat: &[u8], out: &mut [u8]) {
        let p0 = [0, 1, 2].map(|a| lo[a].div_euclid(CS));
        let p1 = [0, 1, 2].map(|a| (lo[a] + n[a] - 1).div_euclid(CS));
        let pn = [0, 1, 2].map(|a| (p1[a] - p0[a] + 1) as usize);
        let count = pn[0] * pn[1] * pn[2];
        let op = out.as_mut_ptr() as usize;
        let task = |t: usize| {
            let (px, pz, py) = (p0[0] + (t % pn[0]) as i32, p0[2] + ((t / pn[0]) % pn[2]) as i32, p0[1] + (t / (pn[0] * pn[2])) as i32);
            let po = [px * CS, py * CS, pz * CS];
            let have = if po[1] < self.shade.floor { None } else { self.shade.page(idx(po[0], po[1], po[2])) };
            let a = [0, 1, 2].map(|k| lo[k].max(po[k]));
            let b = [0, 1, 2].map(|k| (lo[k] + n[k]).min(po[k] + CS));
            for y in a[1]..b[1] {
                for z in a[2]..b[2] {
                    for x in a[0]..b[0] {
                        let d = ((x - lo[0]) + n[0] * ((z - lo[2]) + n[2] * (y - lo[1]))) as usize;
                        let v = match have {
                            Some(p) => p[((x - po[0]) + CS * ((z - po[2]) + CS * (y - po[1]))) as usize],
                            None => {
                                let m = mat[d];
                                if m != 0 { shade_for(m, x, y, z) } else { 0 }
                            }
                        };
                        // SAFETY: every page writes its own part of the box, and the buffer outlives the run
                        unsafe { *(op as *mut u8).add(d) = v };
                    }
                }
            }
        };
        if count >= 32 {
            crate::pool::Pool::get().run(count, &task);
        } else {
            (0..count).for_each(task);
        }
    }

    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        if y < self.mat.floor {
            // under the world: bedrock
            id::BEDROCK
        } else if in_bounds(x, y, z) {
            self.mat[idx(x, y, z)]
        } else {
            0
        }
    }
    #[inline]
    pub fn solid(&self, x: i32, y: i32, z: i32) -> bool {
        self.get(x, y, z) != 0
    }
    /// `solid` for effects: pages that would have to be made first come out of `makes`; with none left the cell counts
    /// as air (the thousands of bits a charge throws made hundreds of pages in one tick, 15 ms).
    pub fn solid_seen(&self, x: i32, y: i32, z: i32, makes: &mut u32) -> bool {
        if in_bounds(x, y, z) && y >= self.floor() && !self.mat.at_hand(idx(x, y, z)) {
            if *makes == 0 {
                return false;
            }
            *makes -= 1;
        }
        self.solid(x, y, z)
    }
    /// Solid to fluids: a voxel, or a cell a loose body fills.
    #[inline]
    pub fn fsolid(&self, x: i32, y: i32, z: i32) -> bool {
        self.get(x, y, z) != 0 || (in_bounds(x, y, z) && self.fmask[idx(x, y, z)] != 0)
    }
    /// `fsolid` through a cache of the pages read (for code reading a small neighbourhood cell by cell).
    #[inline]
    pub fn fsolid_in<'a>(&'a self, c: &mut FsolidCache<'a>, x: i32, y: i32, z: i32) -> bool {
        if y < self.mat.floor {
            return true;
        }
        if !in_bounds(x, y, z) {
            return false;
        }
        let i = idx(x, y, z);
        let (k, o) = (page_key(i), page_off(i));
        let s = match c.slots.iter().position(|e| e.0 == k) {
            Some(s) => s,
            None => {
                if c.slots.len() >= 8 {
                    c.slots.remove(0);
                }
                c.slots.push((k, self.mat.page_ref(i), self.fmask.page_ref(i)));
                c.slots.len() - 1
            }
        };
        let e = &c.slots[s];
        e.1.at(o) != 0 || e.2.at(o) != 0
    }
    /// Forget last frame's body cells.
    pub fn fmask_clear(&mut self) {
        for &i in &self.fmask_list {
            self.fmask[i] = 0;
        }
        self.fmask_list.clear();
    }
    pub fn fmask_set(&mut self, x: i32, y: i32, z: i32) {
        if in_bounds(x, y, z) {
            let i = idx(x, y, z);
            if self.fmask[i] == 0 {
                self.fmask[i] = 1;
                self.fmask_list.push(i);
            }
        }
    }
    /// Place a voxel (material 0 clears it) with its patterned shade.
    pub fn set(&mut self, x: i32, y: i32, z: i32, m: u8) {
        let i = idx(x, y, z);
        self.mat[i] = m;
        let o = self.shade_origin;
        self.shade[i] = if m != 0 { shade_for(m, x + o.0, y + o.1, z + o.2) } else { 0 };
        if self.owner[i] != 0 {
            self.owner[i] = 0;
        }
        if self.crack[i] != 0 {
            self.crack[i] = 0;
        }
        if self.burn[i] != 0 {
            self.burn[i] = 0;
        }
    }
    /// Fill an axis-aligned box `[x0,x1) x [y0,y1) x [z0,z1)`. `f` may pick the material per cell (0 = skip).
    pub fn fill(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, m: u8, f: Option<&dyn Fn(i32, i32, i32) -> u8>) {
        for y in y0..y1 {
            for z in z0..z1 {
                for x in x0..x1 {
                    let v = match f {
                        Some(f) => f(x, y, z),
                        None => m,
                    };
                    if v != 0 {
                        self.set(x, y, z, v);
                    }
                }
            }
        }
    }
    pub fn clear_box(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        for y in y0..y1 {
            for z in z0..z1 {
                for x in x0..x1 {
                    let i = idx(x, y, z);
                    self.mat[i] = 0;
                    if self.owner[i] != 0 {
                        self.owner[i] = 0;
                    }
                }
            }
        }
    }
    /// Hollow building: walls `t` cells thick (no floor), roof `rt` cells thick of material `rm`.
    /// `f(x,y,z,layer,along_wall)` may override the wall material per cell (0 = leave empty).
    #[allow(clippy::too_many_arguments)]
    pub fn shell(&mut self, x0: i32, z0: i32, x1: i32, z1: i32, y0: i32, y1: i32, t: i32, m: u8, rm: u8, rt: i32, f: Option<&dyn Fn(i32, i32, i32, i32, i32) -> u8>) {
        let g = |x: i32, y: i32, z: i32| -> u8 {
            let lx = (x - x0).min(x1 - 1 - x);
            let lz = (z - z0).min(z1 - 1 - z);
            let l = lx.min(lz);
            if y >= y1 - rt {
                return rm;
            }
            if l >= t {
                return 0;
            }
            match f {
                Some(f) => f(x, y, z, l, if lx <= lz { z } else { x }),
                None => m,
            }
        };
        self.fill(x0, y0, z0, x1, y1, z1, 0, Some(&g));
    }
    /// Total loot value inside a footprint (all heights).
    pub fn loot_value(&self, x0: i32, x1: i32, z0: i32, z1: i32) -> f32 {
        let mut v = 0.0;
        for y in 0..NY {
            for z in z0..z1 {
                for x in x0..x1 {
                    v += material::material(self.mat[idx(x, y, z)]).value;
                }
            }
        }
        v
    }
}
