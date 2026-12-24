//! Block hierarchy, support level (ENGINE-SPEC `[blocks]`, research in docs/RESEARCH-SCALE.md). Support is found on
//! **blocks** instead of 5 cm cells: a brick is 16³ cells (one world page, 0.8 m) and a block of level `l` is 4^l
//! bricks a side (3.2 m, 12.8 m, 51 m, 205 m, 819 m). The level of each place follows its distance from the change
//! (`level_of`: a block is used whole when it is at least `NEAR` of its own sizes away), so a flood over a 5 km tower
//! is a few thousand nodes, not millions. Bricks next to a change are split into their cell-connected parts (exact
//! bonds: cells touching across a face); every other block is one node, solid / anchored, read without generating
//! pages: the terrain (anchored where it reaches under the ground), samples inside each structure shape overlapping
//! it, a stored page (exactly for a brick; any stored page makes a bigger block solid). Island detection (Blast's
//! support graph, Chaos clusters) floods from the changed bricks, down first: a part that reaches an anchor stands;
//! one that cannot is an unsupported component, found in milliseconds where the 5 cm solve over everything stacked
//! on the change took seconds.
//!
//! Bonds are generous away from the change (two solid blocks side by side hold each other): holding a little too much
//! beats dropping a wall that stands. Spans stay the 5 cm solve's job, inside the change's reach. Neighbouring levels
//! differ by at most one (the distance rule keeps it so), so a block finds every neighbour by sampling its face at
//! the next level down's size.
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};

use crate::bodies::{Frame, Grids};
use crate::game::Game;
use crate::math::{v3, Quat, V3};
use crate::terrain::Terrain;
use crate::world::{idx, shade_for, xyz, World, CS, VS, Y_MIN};

/// Fx-style hash for small integer keys (bricks, flood nodes): SipHash was half the flood's time.
#[derive(Default)]
pub struct Fx(u64);
impl Hasher for Fx {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.write_u64(x as u64);
        }
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    #[inline]
    fn write_i32(&mut self, v: i32) {
        self.write_u64(v as u32 as u64);
    }
    #[inline]
    fn write_u16(&mut self, v: u16) {
        self.write_u64(v as u64);
    }
    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}
pub(crate) type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;
pub(crate) type FxSet<K> = HashSet<K, BuildHasherDefault<Fx>>;


/// Brick size (cells): one world page.
pub const B: i32 = CS;
const B3: usize = (B * B * B) as usize;
/// Highest block level (4^5 bricks = 819 m a side).
pub const MAX_L: u8 = 5;
/// A block is used whole only this many of its own sizes (Chebyshev) from every change.
pub const NEAR: i32 = 2;
/// Neighbours a waiting search (`Search`) looks at a tick, over all of them; one not known yet counts `SEARCH_NEW`.
const SEARCH_WORK: usize = 9_000;
/// And a support check's own search before it waits for the next ticks.
const FIND_WORK: usize = 30_000;
const SEARCH_NEW: usize = 24;
/// And each building shape looked at to see what goes across a face.
const SEARCH_LOOK: usize = 12;
/// At most this many nodes per flood; a bigger structure counts as standing.
pub const MAX_NODES: usize = 400_000;
/// Work a tick may spend breaking off huge components (blocks, and 64 loose cells as one) before the rest wait.
pub const COARSE_WORK: usize = 1_500;

/// Occupancy bits: solid, anchored (holds solid ground: part of the terrain body).
const SOLID: u8 = 1;
const ANCHOR: u8 = 2;

/// Bricks a side of a level-`l` block.
#[inline]
pub fn side(l: u8) -> i32 {
    1 << (2 * l as i32)
}

/// A block: level and coordinates in blocks of that level.
pub type Blk = (u8, [i32; 3]);

/// One cell-connected part of a brick near a change.
struct Part {
    /// Cells (index in the brick, `x + 16 (z + 16 y)`).
    cells: Vec<u16>,
    /// Cells on each face (−x, +x, −y, +y, −z, +z), as 16×16 bit rows (u, v).
    faces: [[u16; 16]; 6],
    anchor: bool,
}

/// A search for what lost its support, which may go on over several ticks (`Coarse::search`).
#[derive(Default)]
struct Search {
    near: Vec<([i32; 6], u8)>,
    seeds: Vec<Node>,
    /// Blocks already told: standing, or falling.
    held: FxMap<Node, bool>,
    out: Vec<Comp>,
    /// The piece being walked when the tick's work ran out.
    front: Option<Front>,
    nodes: usize,
    big: usize,
}

struct Front {
    seen: Vec<Node>,
    q: VecDeque<Node>,
    local: FxSet<Node>,
}

impl Search {
    fn new(near: Vec<([i32; 6], u8)>, mut seeds: Vec<Node>) -> Search {
        // (taken from the back)
        seeds.reverse();
        Search { near, seeds, ..Default::default() }
    }
}

/// A search waiting its turn, and the way what it finds leans.
pub(crate) struct Waiting {
    s: Search,
    lean: V3,
    /// The split bricks of the change it began at (`Coarse::find`).
    fine: FxMap<[i32; 3], Fine>,
}

/// A brick near a change: its parts.
struct Fine {
    parts: Vec<Part>,
}

#[derive(Default)]
pub struct Coarse {
    /// Far blocks' occupancy (bits `SOLID`, `ANCHOR`), valid while `gen` matches the generator's version.
    cache: FxMap<Blk, u8>,
    /// Ground height range under each brick column (cells), same lifetime as `cache`.
    cols: FxMap<[i32; 2], (i32, i32)>,
    gen: usize,
    /// Blocks of each level 1.. holding a stored page, and the page count they were made at.
    stored: Vec<FxSet<[i32; 3]>>,
    stored_n: usize,
    /// Blocks of each level 1.. with a smaller voided block inside, and how many voids they were made from.
    cut: Vec<FxSet<[i32; 3]>>,
    cut_n: usize,
    /// Blocks reaching into more than one structure (`shared`), and what goes across a block's faces (`touches`).
    shared: FxMap<Blk, bool>,
    shared_v: usize,
    faces: FxMap<(Blk, u8), bool>,
    /// The same where an edited page was read: good until the world moves on, so for one `search` call only.
    faces_now: FxMap<(Blk, u8), bool>,
    /// Shapes looked at by `touches` and `shared` so far: counted as search work.
    looked: usize,
    /// Holes whose rim is still to be searched for what they left hanging (`void_sphere`): cell, radius, rim level.
    pub(crate) shells: VecDeque<([i32; 3], i32, u8)>,
    /// Searches under way, oldest first.
    pub(crate) searches: VecDeque<Waiting>,
    /// Nodes flooded in the last `find`, and of them blocks above bricks (F3 / tests).
    pub last_nodes: usize,
    pub last_big: usize,
}

/// An unsupported component: the cells of its parts near the change, and the blocks it holds whole.
#[derive(Default, Debug)]
pub struct Comp {
    pub cells: Vec<usize>,
    pub blocks: Vec<Blk>,
    /// Turn it starts with, as the way its top goes (`load.rs`).
    pub lean: V3,
}

impl Comp {
    /// Cells it may hold at most (a whole block counts full).
    pub fn bound(&self) -> usize {
        self.cells.len() + self.blocks.iter().map(|b| (side(b.0) as usize).pow(3) * B3).sum::<usize>()
    }
}

/// Solid cells of block `b`, as global indices (small blocks only: a component that small takes the 5 cm path).
pub fn block_cells(w: &World, b: Blk, out: &mut Vec<usize>) {
    let n = side(b.0);
    let mut m = vec![0u8; B3];
    for y in 0..n {
        for z in 0..n {
            for x in 0..n {
                let o = [(b.1[0] * n + x) * B, (b.1[1] * n + y) * B, (b.1[2] * n + z) * B];
                w.mat.read_box(o, [B; 3], &mut m);
                for (c, &v) in m.iter().enumerate() {
                    if v != 0 && v != 1 {
                        let c = c as i32;
                        out.push(idx(o[0] + c % B, o[1] + c / (B * B), o[2] + (c / B) % B));
                    }
                }
            }
        }
    }
}

/// Flood node: a block (`l`, `k`), and for a split brick its part.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Node {
    l: u8,
    k: [i32; 3],
    p: u16,
}

impl Coarse {
    /// Forget cached occupancy (the generator changed: a building placed, a void cut).
    pub fn clear(&mut self) {
        self.cache.clear();
        self.faces.clear();
    }

    /// Blocks inside cells `lo..hi` became voids, which took the generator from version `was` to `now`: forget what was
    /// known there and keep the rest. (Forgetting the whole city at every hole, a meteor storm's falling pieces spent
    /// 9 ms a frame finding out again what is solid.)
    fn forget(&mut self, lo: [i32; 3], hi: [i32; 3], was: usize, now: usize) {
        if self.gen != was {
            return;
        }
        self.cache.retain(|b, _| {
            let n = side(b.0) * B;
            (0..3).any(|a| b.1[a] * n >= hi[a] || (b.1[a] + 1) * n <= lo[a])
        });
        self.faces.retain(|(b, _), _| {
            let n = side(b.0) * B;
            (0..3).any(|a| b.1[a] * n > hi[a] || (b.1[a] + 1) * n < lo[a])
        });
        self.gen = now;
    }

    /// Unsupported components around the changed boxes (inclusive global cell boxes x0, x1, z0, z1, y0, y1, as
    /// `World::stab_boxes`), each grown by `reach` cells: bricks touching a grown box are split into parts, the rest
    /// are read as blocks of the level their distance gives. Every part of a changed brick that cannot reach the
    /// ground is returned with everything it holds up. `around`: other recent changes (same form), read in detail but
    /// not searched from: seen as big blocks, the rest of a cut would look whole and hold everything up.
    pub fn find(&mut self, w: &World, t: &Terrain, boxes: &[[i32; 6]], around: &[[i32; 6]], reach: i32) -> Vec<Comp> {
        self.refresh(w, t);
        // the changed bricks, and the boxes in bricks for the level rule
        let tsplit = crate::bodies::Tdbg::new("coarse_split");
        let mut keys: FxSet<[i32; 3]> = FxSet::default();
        let mut near: Vec<[i32; 6]> = Vec::new();
        for (i, b) in boxes.iter().chain(around).enumerate() {
            let lo = [(b[0] - reach).div_euclid(B), (b[4] - reach).max(Y_MIN).div_euclid(B), (b[2] - reach).div_euclid(B)];
            let hi = [(b[1] + reach).div_euclid(B), (b[5] + reach).div_euclid(B), (b[3] + reach).div_euclid(B)];
            near.push([lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]]);
            if i >= boxes.len() {
                continue;
            }
            for by in lo[1]..=hi[1] {
                for bz in lo[2]..=hi[2] {
                    for bx in lo[0]..=hi[0] {
                        keys.insert([bx, by, bz]);
                    }
                }
            }
        }
        // split on every core
        let keys: Vec<[i32; 3]> = keys.into_iter().collect();
        let mut parts: Vec<Option<Fine>> = (0..keys.len()).map(|_| None).collect();
        crate::pool::par_each(&mut parts, |q, out| *out = Some(split(w, t, keys[q])));
        let mut fine: FxMap<[i32; 3], Fine> = FxMap::default();
        for (k, f) in keys.into_iter().zip(parts) {
            self.cache.remove(&(0, k));
            fine.insert(k, f.unwrap());
        }
        drop(tsplit);
        let seeds: Vec<Node> = fine.iter().flat_map(|(k, f)| (0..f.parts.len()).map(move |p| Node { l: 0, k: *k, p: p as u16 })).collect();
        let near: Vec<([i32; 6], u8)> = near.into_iter().map(|b| (b, 0)).collect();
        // (one tick's work now; a big one carries on in the next ones, `Game::step_searches`: up to 38 ms at once)
        let mut s = Search::new(near, seeds);
        if self.search(w, t, &fine, &mut s, &mut { FIND_WORK }) {
            return s.out;
        }
        self.searches.push_back(Waiting { s, lean: V3::ZERO, fine });
        Vec::new()
    }

    /// Unsupported components around a hole of radius `rr` cells at cell `c` whose rim is blocks of level `lb`
    /// (`void_sphere`): solid blocks of that level along the rim are the seeds; detail around the hole is `lb`.
    fn find_shell(&mut self, w: &World, t: &Terrain, c: [i32; 3], rr: i32, lb: u8) -> Search {
        self.refresh(w, t);
        let n = side(lb) * B;
        let reach = rr + n * 2;
        let lo = [0, 1, 2].map(|a| (c[a] - reach).div_euclid(n));
        let hi = [0, 1, 2].map(|a| (c[a] + reach).div_euclid(n));
        let nb = side(lb);
        let near = vec![([lo[0] * nb, (lo[1] * nb).max(Y_MIN / B), lo[2] * nb, hi[0] * nb + nb - 1, hi[1] * nb + nb - 1, hi[2] * nb + nb - 1], lb)];
        // rim candidates: blocks of level lb within the shell that hold a structure or a stored page, found top-down
        // (a 150 m hole's shell is ~80k level-1 blocks, nearly all sky: 135 ms when each was asked)
        let mut seeds = Vec::new();
        let (r_in, r_out) = (rr as f32 - n as f32, rr as f32 + n as f32 * 1.8);
        let ltop = (lb + 3).min(MAX_L);
        let nt = side(ltop) * B;
        let mut stack: Vec<Blk> = Vec::new();
        for by in (c[1] - reach).max(Y_MIN).div_euclid(nt)..=(c[1] + reach).div_euclid(nt) {
            for bz in (c[2] - reach).div_euclid(nt)..=(c[2] + reach).div_euclid(nt) {
                for bx in (c[0] - reach).div_euclid(nt)..=(c[0] + reach).div_euclid(nt) {
                    stack.push((ltop, [bx, by, bz]));
                }
            }
        }
        let d = |p: [i32; 3]| (((p[0] - c[0]) as f32).powi(2) + ((p[1] - c[1]) as f32).powi(2) + ((p[2] - c[2]) as f32).powi(2)).sqrt();
        // a level at a time, what each block holds worked out on every core (asked one by one under a downtown hit by a
        // titan missile: 290 ms)
        while !stack.is_empty() {
            stack.retain(|b| {
                let m = side(b.0) * B;
                let o = [b.1[0] * m, b.1[1] * m, b.1[2] * m];
                if b.0 == lb {
                    let dc = d([o[0] + m / 2, o[1] + m / 2, o[2] + m / 2]);
                    return dc >= r_in && dc <= r_out;
                }
                // the block misses the shell: all of it nearer than r_in or farther than r_out
                let near_p = [0, 1, 2].map(|a| c[a].clamp(o[a], o[a] + m - 1));
                let far_p = [0, 1, 2].map(|a| if (c[a] - o[a]).abs() > (c[a] - (o[a] + m - 1)).abs() { o[a] } else { o[a] + m - 1 });
                !(d(near_p) > r_out + m as f32 || d(far_p) + (m as f32) < r_in || o[1] + m <= 0)
            });
            self.warm(w, t, &stack);
            let mut next: Vec<Blk> = Vec::new();
            for b in std::mem::take(&mut stack) {
                if self.occ(w, t, b) & SOLID == 0 {
                    continue;
                }
                if b.0 == lb {
                    seeds.push(Node { l: lb, k: b.1, p: 0 });
                    continue;
                }
                for y in 0..4 {
                    for z in 0..4 {
                        for x in 0..4 {
                            next.push((b.0 - 1, [b.1[0] * 4 + x, b.1[1] * 4 + y, b.1[2] * 4 + z]));
                        }
                    }
                }
            }
            stack = next;
        }
        Search::new(near, seeds)
    }

    /// Work out what the blocks in `list` hold, on every core, into the cache (`occ` asks one at a time).
    pub(crate) fn warm(&mut self, w: &World, t: &Terrain, list: &[Blk]) {
        let known = |b: &Blk| self.cache.contains_key(b) || b.0 == 0 && w.mat.has_page(idx(b.1[0] * B, b.1[1] * B, b.1[2] * B));
        let mut miss: Vec<(Blk, u8, (i32, i32))> = list.iter().filter(|b| !known(b)).map(|b| (*b, 0, (0, 0))).collect();
        if miss.len() < 64 {
            return;
        }
        let cols = &self.cols;
        let mut parts: Vec<&mut [(Blk, u8, (i32, i32))]> = miss.chunks_mut(16).collect();
        crate::pool::par_each(&mut parts, |_, p| {
            for (b, v, g) in p.iter_mut() {
                if b.0 > 0 {
                    *v = occ_block(t, *b);
                } else {
                    *g = cols.get(&[b.1[0], b.1[2]]).copied().unwrap_or_else(|| ground(t, b.1));
                    *v = occ_brick(w, t, b.1, *g);
                }
            }
        });
        for (b, v, g) in miss {
            self.cache.insert(b, v);
            if b.0 == 0 {
                self.cols.insert([b.1[0], b.1[2]], g);
            }
        }
    }

    /// Does brick `b` hold anything? Read only, for many cores at once (what is not known yet is not kept).
    fn holds(&self, w: &World, t: &Terrain, b: [i32; 3]) -> bool {
        let known = self.cache.get(&(0, b)).filter(|_| !w.mat.has_page(idx(b[0] * B, b[1] * B, b[2] * B)));
        let v = known.copied().unwrap_or_else(|| occ_brick(w, t, b, self.cols.get(&[b[0], b[2]]).copied().unwrap_or_else(|| ground(t, b))));
        v & SOLID != 0
    }

    /// Which blocks in `list` hold anything, worked out on every core. (`warm` leaves out bricks with a page of their
    /// own: after a storm those are most of a tower, and one by one they were 40-70 ms.)
    pub(crate) fn solids(&mut self, w: &World, t: &Terrain, list: &[Blk]) -> Vec<bool> {
        self.warm(w, t, list);
        let (cache, cols, stored) = (&self.cache, &self.cols, &self.stored);
        let mut out = vec![false; list.len()];
        let mut parts: Vec<&mut [bool]> = out.chunks_mut(64).collect();
        crate::pool::par_each(&mut parts, |q, p| {
            for (o, b) in p.iter_mut().zip(&list[q * 64..]) {
                let v = if b.0 > 0 {
                    let kept = if stored[b.0 as usize].contains(&b.1) { SOLID } else { 0 };
                    kept | cache.get(b).copied().unwrap_or_else(|| occ_block(t, *b))
                } else if let Some(&v) = cache.get(b).filter(|_| !w.mat.has_page(idx(b.1[0] * B, b.1[1] * B, b.1[2] * B))) {
                    v
                } else {
                    occ_brick(w, t, b.1, cols.get(&[b.1[0], b.1[2]]).copied().unwrap_or_else(|| ground(t, b.1)))
                };
                *o = v & SOLID != 0;
            }
        });
        out
    }

    /// Drop caches the generator or the stored pages outdated.
    pub(crate) fn refresh(&mut self, w: &World, t: &Terrain) {
        let ver = t.structures.version() + t.version();
        if ver != self.gen {
            self.cache.clear();
            self.cols.clear();
            self.faces.clear();
            self.gen = ver;
        }
        if self.shared_v != t.structures.version() {
            self.shared.clear();
            self.shared_v = t.structures.version();
        }
        if self.stored_n != w.mat.page_count() || self.stored.is_empty() {
            self.stored = (0..=MAX_L).map(|_| FxSet::default()).collect();
            for c in w.mat.page_ids() {
                let (x, y, z) = xyz(c);
                let b = [x.div_euclid(B), y.div_euclid(B), z.div_euclid(B)];
                for l in 1..=MAX_L {
                    let n = side(l);
                    self.stored[l as usize].insert([b[0].div_euclid(n), b[1].div_euclid(n), b[2].div_euclid(n)]);
                }
            }
            self.stored_n = w.mat.page_count();
        }
        if self.cut_n != t.void_count() || self.cut.is_empty() {
            self.cut = (0..=MAX_L).map(|_| FxSet::default()).collect();
            self.note_cut(&t.voids());
            self.cut_n = t.void_count();
        }
    }

    /// The level of the block holding brick `b` in a search: the biggest whose box is far enough from every change in
    /// `near` (or no finer than that change's own level) and holds no edit or part of a hole.
    fn level_of(&mut self, t: &Terrain, near: &[([i32; 6], u8)], b: [i32; 3]) -> u8 {
        for l in (1..=MAX_L).rev() {
            let n = side(l);
            let k = b.map(|v| v.div_euclid(n));
            let lo = k.map(|v| v * n);
            let ok = near.iter().all(|(c, lb)| {
                l <= *lb || (0..3).map(|a| (c[a] - (lo[a] + n - 1)).max(lo[a] - c[a + 3]).max(0)).max().unwrap_or(0) >= NEAR * n
            });
            if ok && !self.mixed(t, l, k) {
                return l;
            }
        }
        0
    }

    /// Note voided blocks `b` in `cut`.
    fn note_cut(&mut self, b: &[Blk]) {
        for &(v, k) in b {
            for l in v + 1..=MAX_L {
                // (known: then all above it are too)
                if !self.cut[l as usize].insert(k.map(|c| c.div_euclid(side(l - v)))) {
                    break;
                }
            }
        }
    }

    /// Does block (`l`, `k`) reach into more than one structure? The street between them is air: taken whole, it
    /// carried a hanging tower on its neighbour.
    fn shared(&mut self, t: &Terrain, l: u8, k: [i32; 3]) -> bool {
        *self.shared.entry((l, k)).or_insert_with(|| {
            self.looked += 1;
            let n = side(l) * B;
            let o = k.map(|v| v * n);
            t.structures.overlapping(o, o.map(|v| v + n)).len() > 1
        })
    }

    /// Does anything built go across face `f` (`DIRS`) of block `b`, solid cell against solid cell?
    fn touches(&mut self, w: &World, t: &Terrain, b: Blk, f: usize) -> bool {
        if let Some(&v) = self.faces.get(&(b, f as u8)).or_else(|| self.faces_now.get(&(b, f as u8))) {
            return v;
        }
        let mut looked = 2;
        let n = side(b.0) * B;
        let o = b.1.map(|v| v * n);
        let ax = f / 2;
        // the last cell on this side, the first on the other
        let (own, far) = if f % 2 == 0 { (o[ax], o[ax] - 1) } else { (o[ax] + n - 1, o[ax] + n) };
        let (mut lo, mut hi) = (o, o.map(|v| v + n));
        (lo[ax], hi[ax]) = (own.min(far), own.max(far) + 1);
        let mut edited = false;
        let v = {
            let gone = t.void_test();
            let mut solid = |q: [i32; 3]| {
                if let Some(p) = w.mat.page(idx(q[0], q[1], q[2])) {
                    edited = true;
                    let c = q.map(|v| v.rem_euclid(B));
                    return p[(c[0] + B * (c[2] + B * c[1])) as usize] != 0;
                }
                !gone(q.map(|v| v.div_euclid(B))) && t.structures.cell(q[0], q[1], q[2]).map_or_else(|| (q[1] as f32 + 0.5) * VS < t.height((q[0] as f32 + 0.5) * VS, (q[2] as f32 + 0.5) * VS), |c| c != 0)
            };
            let mut across = |mut q: [i32; 3]| {
                q[ax] = own;
                solid(q) && {
                    q[ax] = far;
                    solid(q)
                }
            };
            let (u, v) = ((ax + 1) % 3, (ax + 2) % 3);
            t.structures.overlapping(lo, hi).iter().any(|s| {
                s.prims_in(lo, hi).filter(|p| p.mat != 0).any(|p| {
                    looked += 1;
                    let a = [0, 1, 2].map(|k| p.lo[k].max(lo[k]));
                    let z = [0, 1, 2].map(|k| p.hi[k].min(hi[k]) - 1);
                    (0..9).any(|i| {
                        let mut q = a;
                        q[u] = a[u] + (z[u] - a[u]) * (i % 3) / 2;
                        q[v] = a[v] + (z[v] - a[v]) * (i / 3) / 2;
                        across(q)
                    }) || p.any_skin(a, z, &mut across)
                })
            })
        };
        self.looked += looked;
        if edited { &mut self.faces_now } else { &mut self.faces }.insert((b, f as u8), v);
        v
    }

    /// Is block (`l`, `k`) not as built inside: an edited page or part of a hole in it? A search opens such a block up
    /// instead of taking it whole: a gap shot through a chimney is empty pages, and read as one solid block it held up
    /// everything over it.
    fn mixed(&mut self, t: &Terrain, l: u8, k: [i32; 3]) -> bool {
        l > 0 && (self.stored[l as usize].contains(&k) || self.cut[l as usize].contains(&k) || self.shared(t, l, k))
    }

    /// Flood from the seeds of `s` over split bricks `fine` and blocks whose level follows the distance to its `near`
    /// (boxes in bricks, inclusive, each with the finest level used next to it). Carries `s` on until it is through (true) or `work` neighbours were looked at. The world may change in
    /// between: a change brings its own search, and what is gone by the end is left out by the caller.
    fn search(&mut self, w: &World, t: &Terrain, fine: &FxMap<[i32; 3], Fine>, s: &mut Search, work: &mut usize) -> bool {
        let _tf = crate::bodies::Tdbg::new("coarse_flood");
        let Search { near, seeds, held, out, front, nodes, big } = s;
        const DIRS: [[i32; 3]; 6] = [[-1, 0, 0], [1, 0, 0], [0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1]];
        self.faces_now.clear();
        let mut nbs: Vec<([i32; 3], u8)> = Vec::new();
        let mut open: Vec<Blk> = Vec::new();
        loop {
            let Front { mut seen, mut q, mut local } = match front.take() {
                Some(f) => f,
                None => {
                    let Some(seed) = seeds.pop() else { break };
                    if held.contains_key(&seed) {
                        continue;
                    }
                    if seed.l > 0 && self.level_of(t, near, seed.k.map(|v| v * side(seed.l))) < seed.l {
                        for i in 0..64 {
                            let k = [seed.k[0] * 4 + i % 4, seed.k[1] * 4 + i / 16, seed.k[2] * 4 + i / 4 % 4];
                            if self.occ(w, t, (seed.l - 1, k)) & SOLID != 0 {
                                seeds.push(Node { l: seed.l - 1, k, p: 0 });
                            }
                        }
                        *work = work.saturating_sub(64);
                        continue;
                    }
                    Front { seen: vec![seed], q: VecDeque::from([seed]), local: FxSet::from_iter([seed]) }
                }
            };
            let mut stands = false;
            loop {
                if *work == 0 {
                    *front = Some(Front { seen, q, local });
                    return false;
                }
                let Some(n) = q.pop_front() else { break };
                let split_here = if n.l == 0 { fine.get(&n.k) } else { None };
                let anchor = match split_here {
                    Some(f) => f.parts[n.p as usize].anchor,
                    None => self.occ(w, t, (n.l, n.k)) & ANCHOR != 0,
                };
                if anchor || held.get(&n) == Some(&true) || seen.len() > MAX_NODES {
                    stands = true;
                    break;
                }
                let sz = side(n.l);
                let lo = [n.k[0] * sz, n.k[1] * sz, n.k[2] * sz];
                for (f, d) in DIRS.iter().enumerate() {
                    let ax = f / 2;
                    let at = if d[ax] < 0 { lo[ax] - 1 } else { lo[ax] + sz };
                    if ax == 1 && at < Y_MIN / B {
                        continue;
                    }
                    let (ua, va) = match ax {
                        0 => (2, 1),
                        1 => (0, 2),
                        _ => (0, 1),
                    };
                    let opp = f ^ 1;
                    let my_face = split_here.map(|fb| &fb.parts[n.p as usize].faces[f]);
                    if my_face.is_some_and(|mf| mf.iter().all(|&r| r == 0)) {
                        continue;
                    }
                    // what lies across this face: the block of this size, or where the search looks closer (a change near,
                    // an edit or a hole inside) the smaller ones along the face
                    nbs.clear();
                    let mut across = lo;
                    across[ax] = at;
                    open.push((n.l, across));
                    while let Some((l, b)) = open.pop() {
                        let at = self.level_of(t, near, b);
                        if at >= l {
                            nbs.push((b, at));
                            continue;
                        }
                        let st = side(l - 1);
                        for u in 0..4 {
                            for v in 0..4 {
                                let mut c = b;
                                c[ua] += u * st;
                                c[va] += v * st;
                                open.push((l - 1, c));
                            }
                        }
                    }
                    let known = self.cache.len();
                    let looked = self.looked;
                    for &(b, l) in nbs.iter() {
                        let m = Node { l, k: b.map(|v| v.div_euclid(side(l))), p: 0 };
                        if m.l == 0 {
                            if let Some(fb) = fine.get(&b) {
                                for (pi, part) in fb.parts.iter().enumerate() {
                                    let touch = match my_face {
                                        Some(mf) => (0..16).any(|r| mf[r] & part.faces[opp][r] != 0),
                                        None => part.faces[opp].iter().any(|&r| r != 0),
                                    };
                                    let m = Node { l: 0, k: b, p: pi as u16 };
                                    if touch && local.insert(m) {
                                        seen.push(m);
                                        if f == 2 {
                                            q.push_front(m);
                                        } else {
                                            q.push_back(m);
                                        }
                                    }
                                }
                                continue;
                            }
                        }
                        if local.contains(&m) || self.occ(w, t, (m.l, m.k)) & SOLID == 0 {
                            continue;
                        }
                        // (bricks side by side are near enough; between bigger blocks something has to go across)
                        if (n.l > 0 || m.l > 0) && !if m.l < n.l { self.touches(w, t, (m.l, m.k), f ^ 1) } else { self.touches(w, t, (n.l, n.k), f) } {
                            continue;
                        }
                        local.insert(m);
                        seen.push(m);
                        // down first: a standing structure finds the ground in about its height
                        if f == 2 {
                            q.push_front(m);
                        } else {
                            q.push_back(m);
                        }
                    }
                    *work = work.saturating_sub(nbs.len() + (self.cache.len() - known) * SEARCH_NEW + (self.looked - looked) * SEARCH_LOOK);
                }
            }
            *nodes += seen.len();
            *big += seen.iter().filter(|n| n.l > 0).count();
            if stands {
                for n in seen {
                    held.insert(n, true);
                }
                continue;
            }
            // unsupported: the parts' cells, the far blocks whole (a changed brick whose every part falls goes whole
            // too: only bricks split between standing and falling are taken cell by cell)
            let mut comp = Comp::default();
            let mut split_parts: FxMap<[i32; 3], Vec<u16>> = FxMap::default();
            for n in &seen {
                held.insert(*n, false);
                if n.l == 0 && fine.contains_key(&n.k) {
                    split_parts.entry(n.k).or_default().push(n.p);
                } else {
                    comp.blocks.push((n.l, n.k));
                }
            }
            for (b, ps) in split_parts {
                let f = &fine[&b];
                if ps.len() == f.parts.len() {
                    comp.blocks.push((0, b));
                    continue;
                }
                let o = [b[0] * B, b[1] * B, b[2] * B];
                for p in ps {
                    for &c in &f.parts[p as usize].cells {
                        let c = c as i32;
                        comp.cells.push(idx(o[0] + c % B, o[1] + c / (B * B), o[2] + (c / B) % B));
                    }
                }
            }
            if comp.bound() > 0 {
                out.push(comp);
            }
        }
        self.last_nodes = *nodes;
        self.last_big = *big;
        true
    }

    /// Occupancy of a far block (cached; a brick with a stored page is read every time: rubble settling, fire and
    /// edits change it without a support check).
    /// Whether block occupancy may hold anything at cell (x, y, z) (false: surely empty, no page needs making to know
    /// it), read from the block of the biggest level no bigger than `cells` a side (a body whose cells are 6 m asks
    /// 3.2 m blocks, not 4096 generated cells per brick). For coarse bodies, whose samples sweep hundreds of metres of
    /// fresh pages a second.
    pub(crate) fn maybe_solid_at(&mut self, w: &World, t: &Terrain, x: i32, y: i32, z: i32, cells: i32) -> bool {
        let mut l = 0u8;
        while l < MAX_L && side(l + 1) * B <= cells {
            l += 1;
        }
        let n = side(l) * B;
        self.occ(w, t, (l, [x.div_euclid(n), y.div_euclid(n), z.div_euclid(n)])) & SOLID != 0
    }

    /// May anything solid be within `r` m of `p`? Asked of blocks about that size: a handful of lookups.
    pub(crate) fn maybe_near(&mut self, w: &World, t: &Terrain, p: V3, r: f32) -> bool {
        let cells = (r / VS).ceil() as i32;
        let mut l = 0u8;
        while l < MAX_L && side(l) * B < cells {
            l += 1;
        }
        let n = side(l) * B;
        let (cx, cy, cz) = p.cell();
        let (a, b) = ([cx, cy, cz].map(|v| (v - cells).div_euclid(n)), [cx, cy, cz].map(|v| (v + cells).div_euclid(n)));
        (a[1]..=b[1]).any(|y| (a[2]..=b[2]).any(|z| (a[0]..=b[0]).any(|x| y * n < Y_MIN || self.occ(w, t, (l, [x, y, z])) & SOLID != 0)))
    }

    pub(crate) fn occ(&mut self, w: &World, t: &Terrain, b: Blk) -> u8 {
        if b.0 == 0 {
            let g = *self.cols.entry([b.1[0], b.1[2]]).or_insert_with(|| ground(t, b.1));
            if w.mat.has_page(idx(b.1[0] * B, b.1[1] * B, b.1[2] * B)) {
                return occ_brick(w, t, b.1, g);
            }
            if let Some(&v) = self.cache.get(&b) {
                return v;
            }
            let v = occ_brick(w, t, b.1, g);
            self.cache.insert(b, v);
            return v;
        }
        let stored = if self.stored[b.0 as usize].contains(&b.1) { SOLID } else { 0 };
        if let Some(&v) = self.cache.get(&b) {
            return v | stored;
        }
        let v = occ_block(t, b);
        self.cache.insert(b, v);
        v | stored
    }
}

/// The shapes of a structure inside a block (its corner and side, cells) laid onto a grid of `s`-cell cells whose
/// corner is `lo`, in the structure's order; `gm` holds the grid cells `g0..g1` of it.
fn raster_block(t: &Terrain, (o, nn): ([i32; 3], i32), lo: [i32; 3], s: i32, g0: [i32; 3], g1: [i32; 3], gm: &mut [u8]) {
    let (w, d) = (g1[0] - g0[0], g1[2] - g0[2]);
    let at = |x: i32, y: i32, z: i32| ((x - g0[0]) + w * ((z - g0[2]) + d * (y - g0[1]))) as usize;
    let bh = [o[0] + nn, o[1] + nn, o[2] + nn];
    for st in t.structures.overlapping(o, bh) {
        for p in st.prims_in(o, bh) {
            let a = [p.lo[0].max(o[0]), p.lo[1].max(o[1]), p.lo[2].max(o[2])];
            let z = [p.hi[0].min(bh[0]), p.hi[1].min(bh[1]), p.hi[2].min(bh[2])];
            if p.mat != 0 {
                // a pane shows where it covers a grid cell's face by half or more: a wall keeps its windows on
                // the piece, the edge of a slab touching a pane does not turn into glass
                let glass = crate::material::material(p.mat).glass;
                let half = |k: usize, g: i32| {
                    let c = lo[k] + g * s;
                    (p.hi[k].min(c + s) - p.lo[k].max(c)) * 2 >= s
                };
                let boxy = matches!(p.shape, crate::structures::Shape::Box);
                // every grid cell the shape reaches
                for y in ((a[1] - lo[1]) / s).max(g0[1])..=((z[1] - 1 - lo[1]) / s).min(g1[1] - 1) {
                    for zz in (a[2] - lo[2]) / s..=(z[2] - 1 - lo[2]) / s {
                        for x in (a[0] - lo[0]) / s..=(z[0] - 1 - lo[0]) / s {
                            // a pane thinner than the grid does not turn the slab it touches into glass (whole
                            // towers fell as pale blue blocks of it, which nothing could break)
                            let k = at(x, y, zz);
                            if !boxy && !p.contains(lo[0] + x * s + s / 2, lo[1] + y * s + s / 2, lo[2] + zz * s + s / 2) {
                                continue;
                            }
                            if gm[k] == 0 || !glass || (half(1, y) && (half(0, x) || half(2, zz))) {
                                gm[k] = p.mat;
                            }
                        }
                    }
                }
            } else {
                // an opening: grid cells it covers whole
                let c0 = [0, 1, 2].map(|k| (a[k] - lo[k] + s - 1) / s);
                let c1 = [0, 1, 2].map(|k| (z[k] - lo[k]) / s);
                for y in c0[1].max(g0[1])..c1[1].min(g1[1]) {
                    for zz in c0[2]..c1[2] {
                        for x in c0[0]..c1[0] {
                            gm[at(x, y, zz)] = 0;
                        }
                    }
                }
            }
        }
    }
}

/// Does block `b` lie wholly inside the sphere (`cc`, radius² `r2`, cells) and above the ground?
fn walk_whole(t: &Terrain, cc: [i32; 3], r2: f32, b: Blk) -> bool {
    let n = side(b.0) * B;
    let o = b.1.map(|v| v * n);
    let far = (0..3).map(|a| ((cc[a] - o[a]).abs().max((cc[a] - (o[a] + n - 1)).abs()) as f32).powi(2)).sum::<f32>();
    far <= r2 && o[1] >= ground_box(t, o[0], o[2], n).1
}

/// Ground height (cells) under a brick: lowest and highest of its corners and centre.
fn ground(t: &Terrain, b: [i32; 3]) -> (i32, i32) {
    ground_box(t, b[0] * B, b[2] * B, B)
}

/// Ground height range (cells) over an `n`-cell square at (x0, z0): corners and centre.
fn ground_box(t: &Terrain, x0: i32, z0: i32, n: i32) -> (i32, i32) {
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for (dx, dz) in [(0, 0), (n, 0), (0, n), (n, n), (n / 2, n / 2)] {
        let h = (t.height((x0 + dx) as f32 * VS, (z0 + dz) as f32 * VS) / VS).floor() as i32;
        lo = lo.min(h);
        hi = hi.max(h);
    }
    (lo, hi)
}

/// Is any structure shape solid at a few points inside its overlap with box `o..hi` (cells), outside voided bricks?
fn shapes_in(t: &Terrain, o: [i32; 3], hi: [i32; 3]) -> bool {
    let gone = t.void_test();
    for s in t.structures.overlapping(o, hi) {
        for p in s.prims_in(o, hi) {
            if p.mat == 0 {
                continue;
            }
            let a = [p.lo[0].max(o[0]), p.lo[1].max(o[1]), p.lo[2].max(o[2])];
            let z = [p.hi[0].min(hi[0]) - 1, p.hi[1].min(hi[1]) - 1, p.hi[2].min(hi[2]) - 1];
            let m = [(a[0] + z[0]) / 2, (a[1] + z[1]) / 2, (a[2] + z[2]) / 2];
            // the structure's own cell (an opening carved later in its list clears it); scars ignored here
            let holds = |q: [i32; 3]| {
                // (gone first: in a blown-out block every shape was looked up in the building before being skipped, 100 ms)
                !gone([q[0].div_euclid(B), q[1].div_euclid(B), q[2].div_euclid(B)]) && s.cell(q[0], q[1], q[2]).is_some_and(|c| c != 0)
            };
            if [m, a, z, [a[0], m[1], z[2]], [z[0], m[1], a[2]]].into_iter().any(holds) || p.any_skin(a, z, holds) {
                return true;
            }
        }
    }
    false
}

/// Occupancy of a brick, without reading its cells where the generator can tell: stored page → exact; else the
/// terrain (anchor where the brick reaches under the ground) and samples inside each shape of a structure overlapping
/// it (a 5 cm wall inside a 0.8 m brick is found).
fn occ_brick(w: &World, t: &Terrain, b: [i32; 3], (glo, ghi): (i32, i32)) -> u8 {
    let o = [b[0] * B, b[1] * B, b[2] * B];
    if let Some(p) = w.mat.page(idx(o[0], o[1], o[2])) {
        let mut v = 0;
        for (c, &m) in p.iter().enumerate() {
            if m != 0 {
                v |= SOLID;
                let y = o[1] + c as i32 / (B * B);
                if m == 1 || y < glo {
                    return SOLID | ANCHOR;
                }
            }
        }
        return v;
    }
    if t.is_void(b) {
        return 0;
    }
    let mut v = 0;
    // under the ground: solid ground anchors
    if o[1] < ghi {
        let y = (glo - 1).min(o[1] + B - 1).max(o[1]);
        for (dx, dz) in [(B / 2, B / 2), (1, 1), (B - 2, B - 2)] {
            if w.mat.gen_cell(o[0] + dx, y, o[2] + dz) != 0 {
                if y < glo {
                    return SOLID | ANCHOR;
                }
                v |= SOLID;
            }
        }
    }
    if shapes_in(t, o, [o[0] + B, o[1] + B, o[2] + B]) {
        v |= SOLID;
    }
    v
}

/// Occupancy of a block above bricks: anchored where its bottom is under the ground anywhere (solid there), solid
/// where a structure shape is (stored pages are added by the caller).
fn occ_block(t: &Terrain, b: Blk) -> u8 {
    if t.is_void_blk(b) {
        return 0;
    }
    let n = side(b.0) * B;
    let o = [b.1[0] * n, b.1[1] * n, b.1[2] * n];
    let (_, ghi) = ground_box(t, o[0], o[2], n);
    if o[1] < ghi {
        return SOLID | ANCHOR;
    }
    if shapes_in(t, o, [o[0] + n, o[1] + n, o[2] + n]) {
        SOLID
    } else {
        0
    }
}

/// A brick near a change, split into its cell-connected parts (6-neighbour, inside the brick).
fn split(w: &World, t: &Terrain, b: [i32; 3]) -> Fine {
    let o = [b[0] * B, b[1] * B, b[2] * B];
    let mut m = vec![0u8; B3];
    w.mat.read_box(o, [B; 3], &mut m);
    let (glo, _) = ground(t, b);
    let mut part = vec![u16::MAX; B3];
    let mut parts = Vec::new();
    let mut stack = Vec::new();
    for s in 0..B3 {
        if m[s] == 0 || part[s] != u16::MAX {
            continue;
        }
        let pi = parts.len() as u16;
        let mut p = Part { cells: Vec::new(), faces: [[0; 16]; 6], anchor: false };
        part[s] = pi;
        stack.push(s);
        while let Some(c) = stack.pop() {
            p.cells.push(c as u16);
            let (x, y, z) = (c as i32 % B, c as i32 / (B * B), (c as i32 / B) % B);
            if m[c] == 1 || o[1] + y < glo {
                p.anchor = true;
            }
            for (f, on) in [(0, x == 0), (1, x == B - 1), (2, y == 0), (3, y == B - 1), (4, z == 0), (5, z == B - 1)] {
                if on {
                    // face rows: x faces use (z, y), y faces (x, z), z faces (x, y)
                    let (u, v) = match f {
                        0 | 1 => (z, y),
                        2 | 3 => (x, z),
                        _ => (x, y),
                    };
                    p.faces[f][v as usize] |= 1 << u;
                }
            }
            for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1)] {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if nx < 0 || ny < 0 || nz < 0 || nx >= B || ny >= B || nz >= B {
                    continue;
                }
                let n = (nx + B * (nz + B * ny)) as usize;
                if m[n] != 0 && part[n] == u16::MAX {
                    part[n] = pi;
                    stack.push(n);
                }
            }
        }
        parts.push(p);
    }
    Fine { parts }
}

/// A component bigger than this (cells, whole blocks counted full) breaks off as a coarse piece: grid cells of 2 to
/// 1024 world cells, read from the generator's shapes, the world losing it as voided blocks. Smaller ones take the
/// 5 cm path (every cell moved).
pub const COARSE_FROM: usize = 3_000_000;
/// Most grid cells a coarse piece's grid box holds: the scale grows until it fits.
pub const COARSE_GRID: usize = 600_000;

/// A huge piece the world has lost already: made and broken up on the next tick (both in one were 20-25 ms).
pub(crate) struct Lifted {
    g: Grids,
    lo: [i32; 3],
    s: i32,
    turn: V3,
    tall: f32,
    total: usize,
    m0: u8,
}

impl Game {
    /// Break off what `Coarse::find` left unsupported: small components cell by cell (`detach_q`), huge ones as coarse
    /// pieces (`detach_coarse`).
    pub(crate) fn break_off(&mut self, comps: Vec<Comp>) {
        let _t = crate::bodies::Tdbg::new("break_off");
        for c in comps {
            if c.bound() >= COARSE_FROM && self.outskirts.is_some() {
                self.coarse_q.push_back(c);
            } else {
                let mut cells = c.cells;
                for b in &c.blocks {
                    block_cells(&self.world, *b, &mut cells);
                }
                if !cells.is_empty() {
                    self.detach_q.push_back(cells);
                }
            }
        }
        // (detaching them is the step's: `drain_detach`)
    }

    /// Huge components waiting to break off: one at least, then more while under `most` blocks this tick (a titan missile in a
    /// downtown cuts a dozen towers loose: 160 ms at once; they come away over the next ticks instead).
    pub(crate) fn drain_coarse(&mut self, most: usize) {
        let mut done = 0usize;
        while let Some(l) = self.lifted.pop_front() {
            done += COARSE_WORK / 2 + 1;
            self.make_lifted(l);
            if done > most {
                return;
            }
        }
        while let Some(mut c) = self.coarse_q.pop_front() {
            // (another hole may have taken some of it meanwhile)
            if let Some(o) = self.outskirts.as_ref() {
                let t = &o.store.terrain;
                c.blocks.retain(|b| !t.is_void_blk(*b));
            }
            // (a piece costs half a tick's work however small: grids, breaking, meshes)
            done += COARSE_WORK / 2 + c.blocks.len() + c.cells.len() / 64;
            if c.bound() > 0 {
                self.detach_coarse(c);
            }
            if done > most {
                break;
            }
        }
    }

    /// One coarse piece from a huge component: its grid (scale `s` world cells a side per grid cell) filled from
    /// stored pages where there are any and from the generator's shapes elsewhere (each shape's box laid onto the
    /// grid in the structure's order: carved openings clear only grid cells they cover whole); the world loses the
    /// whole blocks as voids and the parts' cells one by one. Then it breaks on its grid like any big piece.
    fn detach_coarse(&mut self, c: Comp) {
        let _t = crate::bodies::Tdbg::new("detach_coarse");
        let t = self.outskirts.as_ref().unwrap().store.terrain.clone();
        let bx = |b: &Blk| {
            let n = side(b.0) * B;
            ([b.1[0] * n, b.1[1] * n, b.1[2] * n], n)
        };
        // box (cells), aligned to bricks
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for b in &c.blocks {
            let (o, n) = bx(b);
            for a in 0..3 {
                lo[a] = lo[a].min(o[a]);
                hi[a] = hi[a].max(o[a] + n);
            }
        }
        for &i in &c.cells {
            let (x, y, z) = xyz(i);
            for (a, v) in [x, y, z].into_iter().enumerate() {
                lo[a] = lo[a].min(v.div_euclid(B) * B);
                hi[a] = hi[a].max(v.div_euclid(B) * B + B);
            }
        }
        let ext = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let mut s = 2;
        while s < 1024 && ext.iter().map(|&e| ((e + s - 1) / s) as usize).product::<usize>() > COARSE_GRID {
            s *= 2;
        }
        // grid origin on a multiple of the scale (bricks are, up to 16; past that the grid may start inside a brick)
        let lo = [0, 1, 2].map(|a| lo[a].div_euclid(s) * s);
        let (gw, gh, gd) = ((hi[0] - lo[0] + s - 1) / s, (hi[1] - lo[1] + s - 1) / s, (hi[2] - lo[2] + s - 1) / s);
        let n = (gw * gh * gd) as usize;
        let mut g = Grids { w: gw, h: gh, d: gd, gm: vec![0; n], gs: vec![0; n], gc: vec![0; n], gb: vec![0; n], heat: Default::default(), fire: Default::default() };
        let gi = |x: i32, y: i32, z: i32| ((x - lo[0]) / s + gw * ((z - lo[2]) / s + gd * ((y - lo[1]) / s))) as usize;
        let tr = crate::bodies::Tdbg::new("dc_raster");
        // stored pages inside the component's blocks: read exactly, cleared after
        let blocks: FxSet<Blk> = c.blocks.iter().copied().collect();
        let in_comp = |b: [i32; 3]| (0..=MAX_L).any(|l| {
            let n = side(l);
            blocks.contains(&(l, [b[0].div_euclid(n), b[1].div_euclid(n), b[2].div_euclid(n)]))
        });
        let pages: Vec<usize> = self
            .world
            .mat
            .page_ids()
            .filter(|&p| {
                let (x, y, z) = xyz(p);
                (0..3).all(|a| [x, y, z][a] >= lo[a] && [x, y, z][a] < hi[a]) && in_comp([x.div_euclid(B), y.div_euclid(B), z.div_euclid(B)])
            })
            .collect();
        let mut page = vec![0u8; B3];
        for &p in &pages {
            let (x, y, z) = xyz(p);
            self.world.mat.read_box([x, y, z], [B; 3], &mut page);
            for (k, &m) in page.iter().enumerate() {
                if m != 0 && m != 1 {
                    let k = k as i32;
                    let gk = gi(x + k % B, y + k / (B * B), z + (k / B) % B);
                    if g.gm[gk] == 0 {
                        g.gm[gk] = m;
                    }
                }
            }
        }
        let stored: FxSet<[i32; 3]> = pages.iter().map(|&p| {
            let (x, y, z) = xyz(p);
            [x.div_euclid(B), y.div_euclid(B), z.div_euclid(B)]
        }).collect();
        let tp = crate::bodies::Tdbg::new("dr_prims");
        // a block as big as a grid cell or bigger has its cells to itself: those are filled on every core, each into a
        // grid of its own; smaller ones share cells and go in order after
        let (own, shared): (Vec<Blk>, Vec<Blk>) = c.blocks.iter().filter(|b| !(b.0 == 0 && stored.contains(&b.1))).partition(|b| bx(b).1 % s == 0);
        let span = |b: &Blk| {
            let (o, nn) = bx(b);
            ([0, 1, 2].map(|k| ((o[k] - lo[k]) / s).max(0)), [0, 1, 2].map(|k| ((o[k] + nn - lo[k]) / s).min([gw, gh, gd][k])))
        };
        let gm = &g.gm;
        let mut subs: Vec<Vec<u8>> = vec![Vec::new(); own.len()];
        crate::pool::par_each(&mut subs, |q, out| {
            let (a, z) = span(&own[q]);
            for y in a[1]..z[1] {
                for zz in a[2]..z[2] {
                    let r = (gw * (zz + gd * y)) as usize;
                    out.extend_from_slice(&gm[r + a[0] as usize..r + z[0] as usize]);
                }
            }
            raster_block(&t, bx(&own[q]), lo, s, a, z, out);
        });
        for (b, sub) in own.iter().zip(&subs) {
            let (a, z) = span(b);
            let w = (z[0] - a[0]).max(0) as usize;
            let mut from = 0;
            for y in a[1]..z[1] {
                for zz in a[2]..z[2] {
                    let r = (a[0] + gw * (zz + gd * y)) as usize;
                    g.gm[r..r + w].copy_from_slice(&sub[from..from + w]);
                    from += w;
                }
            }
        }
        // (a layer of the grid to a core, each taking the blocks in it in order)
        let layer = (gw * gd).max(1) as usize;
        let mut layers: Vec<&mut [u8]> = g.gm.chunks_mut(layer).collect();
        if !shared.is_empty() {
            crate::pool::par_each(&mut layers, |y, gm| {
                let y = y as i32;
                let (y0, y1) = (lo[1] + y * s, lo[1] + (y + 1) * s);
                for b in &shared {
                    let (o, nn) = bx(b);
                    if o[1] < y1 && o[1] + nn > y0 {
                        raster_block(&t, (o, nn), lo, s, [0, y, 0], [gw, y + 1, gd], gm);
                    }
                }
            });
        }
        drop(tp);
        for &i in &c.cells {
            let m = self.world.mat[i];
            if m != 0 && m != 1 {
                let (x, y, z) = xyz(i);
                let gk = gi(x, y, z);
                if g.gm[gk] == 0 {
                    g.gm[gk] = m;
                }
            }
        }
        let (mut solid, mut m0) = (0usize, 0u8);
        for k in 0..n {
            let m = g.gm[k];
            if m != 0 {
                solid += 1;
                if m0 == 0 {
                    m0 = m;
                }
                let k = k as i32;
                let (x, y, z) = (lo[0] + (k % gw) * s, lo[1] + (k / (gw * gd)) * s, lo[2] + ((k / gw) % gd) * s);
                g.gs[k as usize] = shade_for(m, x, y, z);
            }
        }
        drop(tr);
        let tw = crate::bodies::Tdbg::new("dc_world");
        // the world loses it: parts' cells one by one, whole blocks as voids (stored pages and chunks cleared too)
        self.world.clear_many(&c.cells);
        self.drop_blocks(&t, &c.blocks, &pages, lo, hi);
        drop(tw);
        if solid == 0 {
            return;
        }
        // (a storey that gave way on one side: it turns about its foot, towards that side)
        let tall = (hi[1] - lo[1]) as f32 * VS * 0.5;
        let turn = c.lean * (1.0f32).min(crate::load::LEAN_V / (c.lean.len() * tall).max(1e-3));
        let total = solid * (s * s * s) as usize;
        self.lifted.push_back(Lifted { g, lo, s, turn, tall, total, m0 });
    }

    /// The piece itself, broken on its grid by distance (far: a few huge blocks; near: smaller).
    fn make_lifted(&mut self, l: Lifted) {
        let _t = crate::bodies::Tdbg::new("dc_make");
        let Lifted { g, lo, s, turn, tall, total, m0 } = l;
        let f = Frame { pos: V3::ZERO, q: Quat::IDENTITY, c: V3::ZERO, scale: s };
        let Some(id) = self.push_grid_body(g, [lo[0] / s, lo[1] / s, lo[2] / s], f, Some(turn * tall), Some(v3(turn.z, 0.0, -turn.x))) else { return };
        self.coarse_made += 1;
        let made = match self.body_index(id) {
            Some(bi) => {
                let b = &self.bodies[bi];
                let long = b.w.max(b.h).max(b.d) as f32 * b.vs();
                let k = crate::bodies::fracture_max(b.pos.dist(self.pl.p), long).min(crate::ends::BIG_LIVE / 3);
                self.fracture_body(bi, k).unwrap_or_else(|| vec![id])
            }
            None => Vec::new(),
        };
        self.finish_detach(made, total, m0);
    }

    /// Air cells below cell (x, y, z) down to the first solid one (at most `max`; past the world's floor too): bricks
    /// the block occupancy says are empty are skipped whole, the rest read cell by cell.
    pub(crate) fn drop_gap(w: &World, coarse: &Coarse, t: Option<&Terrain>, (x, y, z): (i32, i32, i32), max: i32) -> i32 {
        let mut g = 0;
        while g < max && y - g >= w.floor() {
            let cy = y - g;
            if let Some(t) = t {
                let b = [x.div_euclid(B), cy.div_euclid(B), z.div_euclid(B)];
                if !coarse.holds(w, t, b) && t.heaps_in(b.map(|v| v * B), b.map(|v| v * B + B)).is_empty() {
                    g += cy - b[1] * B + 1;
                    continue;
                }
            }
            // (read without making a page for every cell of a long fall)
            let hit = match t {
                Some(t) => crate::rubble::solid(w, t, (x, cy, z)),
                None => w.solid(x, cy, z),
            };
            if hit {
                break;
            }
            g += 1;
        }
        g
    }

    /// Take whole blocks out of the world: voids in the generator, stored pages `pages` (inside them) and stored
    /// chunks cleared, caches and water columns redone over `lo..hi`, the renderer told (`scar_boxes`).
    fn drop_blocks(&mut self, t: &Terrain, blocks: &[Blk], pages: &[usize], lo: [i32; 3], hi: [i32; 3]) {
        let ver = || t.structures.version() + t.version();
        let was = ver();
        t.add_voids(blocks);
        for &p in pages {
            for layer in [&mut self.world.mat, &mut self.world.shade, &mut self.world.crack, &mut self.world.burn] {
                if layer.has_page(p) {
                    layer.page_mut(p).fill(0);
                }
            }
            // (generated blocks need no marks: the renderer rebuilds the region, `scar_boxes`, as for scars)
            let (x, y, z) = xyz(p);
            self.world.mark_dirty(x, y, z);
            self.world.mark_dirty(x + B - 1, y + B - 1, z + B - 1);
        }
        {
            use crate::store::{Chunk, SC};
            let os = self.outskirts.as_mut().unwrap();
            let keys: Vec<crate::store::Key> = os.store.edited.keys().copied().filter(|k| (0..3).all(|a| [k.0, k.1, k.2][a] * SC < hi[a] && [k.0, k.1, k.2][a] * SC + SC > lo[a])).collect();
            let _t = crate::bodies::Tdbg::new("db_store");
            let mut done: Vec<Option<Chunk>> = (0..keys.len()).map(|_| None).collect();
            let edited = &os.store.edited;
            crate::pool::par_each(&mut done, |q, out| {
                let k = keys[q];
                let mut v = edited[&k].to_vec();
                let before = v.iter().filter(|&&m| m != 0).count();
                t.void_filter([k.0 * SC, k.1 * SC, k.2 * SC], [SC, SC, SC], &mut v);
                if v.iter().filter(|&&m| m != 0).count() != before {
                    *out = Some(Chunk::compact(v));
                }
            });
            for (k, c) in keys.into_iter().zip(done) {
                if let Some(c) = c {
                    os.store.edited.insert(k, c);
                    os.store.saved.push(k);
                }
            }
        }
        let (mut a, mut b) = (lo, hi);
        for q in blocks {
            let n = side(q.0) * B;
            for k in 0..3 {
                a[k] = a[k].min(q.1[k] * n);
                b[k] = b[k].max((q.1[k] + 1) * n);
            }
        }
        self.coarse.forget(a, b, was, ver());
        if !self.coarse.cut.is_empty() {
            self.coarse.note_cut(blocks);
            self.coarse.cut_n = t.void_count();
        }
        self.world.mat.regen_box(a, b);
        self.world.shade.regen_box(a, b);
        let _tc = crate::bodies::Tdbg::new("dc_cols");
        self.cols.scar(&self.world, lo, hi);
        self.scar_boxes.push((lo, hi));
        // (a tower's whole top breaking off is a box hundreds of metres tall: its lowest storeys say the rest)
        self.note_load(a, b);
    }

    /// Take bricks `list` (inside cells `lo..hi`) out of the world and, with `foot`, break off what they and the rest of
    /// their `storey` (gone in earlier ticks) alone held up.
    pub(crate) fn take_blocks(&mut self, t: &Terrain, list: &[Blk], lo: [i32; 3], hi: [i32; 3], foot: Option<([i32; 3], [i32; 3])>, storey: &[[i32; 3]], lean: V3) {
        let set: FxSet<[i32; 3]> = storey.iter().copied().chain(list.iter().map(|b| b.1)).collect();
        let mut pages: Vec<usize> = list.iter().map(|b| idx(b.1[0] * B, b.1[1] * B, b.1[2] * B)).filter(|&p| self.world.mat.has_page(p)).collect();
        pages.sort_unstable();
        if !list.is_empty() {
            self.drop_blocks(t, list, &pages, lo, hi);
        }
        let Some(foot) = foot else { return };
        self.coarse.refresh(&self.world, t);
        // what touches them, brick by brick
        let mut seeds = Vec::new();
        let mut seen: FxSet<[i32; 3]> = FxSet::default();
        let mut asked: Vec<Blk> = Vec::new();
        for b in &set {
            for d in [[0, 1, 0], [-1, 0, 0], [1, 0, 0], [0, 0, -1], [0, 0, 1]] {
                let k = [b[0] + d[0], b[1] + d[1], b[2] + d[2]];
                if !set.contains(&k) && seen.insert(k) {
                    asked.push((0u8, k));
                }
            }
        }
        for (b, on) in asked.iter().zip(self.coarse.solids(&self.world, t, &asked)) {
            if on {
                seeds.push(Node { l: 0, k: b.1, p: 0 });
            }
        }
        let near = vec![([foot.0[0].div_euclid(B), lo[1].div_euclid(B), foot.0[2].div_euclid(B), (foot.1[0] - 1).div_euclid(B), (hi[1] - 1).div_euclid(B), (foot.1[2] - 1).div_euclid(B)], 0)];
        self.coarse.searches.push_back(Waiting { s: Search::new(near, seeds), lean, fine: FxMap::default() });
    }

    /// Blow a hole of radius `r` m at global point `c` through everything built (a mega missile, `BIG` rows with
    /// `air_r`): the biggest blocks inside the sphere that hold anything above the ground go as voids (ground is the
    /// crater's job), the rim's blocks no finer than `r`/8, then what lost its support breaks off. Returns blocks
    /// taken.
    pub fn void_sphere(&mut self, c: V3, r: f32) -> usize {
        let _t = crate::bodies::Tdbg::new("void_sphere");
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return 0 };
        let cc = [(c.x / VS) as i32, (c.y / VS) as i32, (c.z / VS) as i32];
        let rr = (r / VS) as i32;
        // (the rim no finer than r/8, and 3.2 m blocks from a 10 m hole up: a 20 m meteor hole on bricks asked ~60k
        // of them in a downtown, 100-270 ms)
        let mut lmin = if r >= 10.0 { 1u8 } else { 0u8 };
        while lmin < MAX_L && side(lmin + 1) * B * 8 <= rr {
            lmin += 1;
        }
        let mut ltop = lmin;
        while ltop < MAX_L && side(ltop) * B < rr {
            ltop += 1;
        }
        self.coarse.refresh(&self.world, &t);
        let d2 = |p: [i32; 3]| ((p[0] - cc[0]) as f32).powi(2) + ((p[1] - cc[1]) as f32).powi(2) + ((p[2] - cc[2]) as f32).powi(2);
        let r2 = (rr as f32).powi(2);
        let mut stack: Vec<Blk> = Vec::new();
        let nt = side(ltop) * B;
        for by in (cc[1] - rr).max(Y_MIN).div_euclid(nt)..=(cc[1] + rr).div_euclid(nt) {
            for bz in (cc[2] - rr).div_euclid(nt)..=(cc[2] + rr).div_euclid(nt) {
                for bx in (cc[0] - rr).div_euclid(nt)..=(cc[0] + rr).div_euclid(nt) {
                    stack.push((ltop, [bx, by, bz]));
                }
            }
        }
        let _t1 = crate::bodies::Tdbg::new("vs_decomp");
        // two levels down first, so there is a job for every core; the order stays that of the blocks
        let (world, coarse) = (&self.world, &self.coarse);
        let split = |b: Blk| (0..64).map(move |i| (b.0 - 1, [b.1[0] * 4 + i % 4, b.1[1] * 4 + i / 16, b.1[2] * 4 + (i / 4) % 4]));
        let reaches = |b: &Blk| {
            let n = side(b.0) * B;
            d2([0, 1, 2].map(|a| cc[a].clamp(b.1[a] * n, b.1[a] * n + n - 1))) <= r2
        };
        let walk = |start: Blk| -> Vec<Blk> {
        let mut voids: Vec<Blk> = Vec::new();
        let mut stack = vec![start];
        while let Some(b) = stack.pop() {
            let n = side(b.0) * B;
            let o = [b.1[0] * n, b.1[1] * n, b.1[2] * n];
            let near = [0, 1, 2].map(|a| cc[a].clamp(o[a], o[a] + n - 1));
            if d2(near) > r2 || t.is_void_blk(b) {
                continue;
            }
            let stored = if b.0 == 0 { world.mat.has_page(idx(o[0], o[1], o[2])) } else { coarse.stored[b.0 as usize].contains(&b.1) };
            if !stored && !shapes_in(&t, o, [o[0] + n, o[1] + n, o[2] + n]) {
                continue;
            }
            let far = [0, 1, 2].map(|a| if (cc[a] - o[a]).abs() > (cc[a] - (o[a] + n - 1)).abs() { o[a] } else { o[a] + n - 1 });
            let inside = d2(far) <= r2;
            let (_, ghi) = ground_box(&t, o[0], o[2], n);
            let above = o[1] >= ghi;
            if inside && above {
                voids.push(b);
            } else if b.0 > lmin {
                let k = 4;
                for y in 0..k {
                    for z in 0..k {
                        for x in 0..k {
                            stack.push((b.0 - 1, [b.1[0] * k + x, b.1[1] * k + y, b.1[2] * k + z]));
                        }
                    }
                }
            } else if above && d2([o[0] + n / 2, o[1] + n / 2, o[2] + n / 2]) <= r2 {
                voids.push(b);
            }
        }
        voids
        };
        for _ in 0..2 {
            if stack.len() < 256 && stack.iter().all(|b| b.0 > lmin) {
                // (one that goes whole goes whole)
                stack = stack.into_iter().flat_map(|b| { let v = walk_whole(&t, cc, r2, b); if v { vec![b] } else { split(b).filter(|c| reaches(c)).collect() } }).collect();
            }
        }
        let mut parts: Vec<Vec<Blk>> = vec![Vec::new(); stack.len()];
        crate::pool::par_each(&mut parts, |i, out| *out = walk(stack[i]));
        let voids: Vec<Blk> = parts.concat();
        drop(_t1);
        if voids.is_empty() {
            return 0;
        }
        let _t2 = crate::bodies::Tdbg::new("vs_drop");
        let (lo, hi) = ([cc[0] - rr, (cc[1] - rr).max(Y_MIN), cc[2] - rr], [cc[0] + rr + 1, cc[1] + rr + 1, cc[2] + rr + 1]);
        let set: FxSet<Blk> = voids.iter().copied().collect();
        let in_set = |b: [i32; 3]| (0..=MAX_L).any(|l| {
            let n = side(l);
            set.contains(&(l, [b[0].div_euclid(n), b[1].div_euclid(n), b[2].div_euclid(n)]))
        });
        let pages: Vec<usize> = self
            .world
            .mat
            .page_ids()
            .filter(|&p| {
                let (x, y, z) = xyz(p);
                (0..3).all(|a| [x, y, z][a] >= lo[a] && [x, y, z][a] < hi[a]) && in_set([x.div_euclid(B), y.div_euclid(B), z.div_euclid(B)])
            })
            .collect();
        let tw = crate::bodies::Tdbg::new("vs_weigh");
        let mut parts = self.weigh_blocks(&t, &voids);
        drop(tw);
        self.drop_blocks(&t, &voids, &pages, lo, hi);
        let _th = crate::bodies::Tdbg::new("vs_heaps");
        // loose pieces inside the hole go to rubble with it
        let gone: Vec<u32> = self.bodies.iter().filter(|b| b.pos.dist(c) < r).map(|b| b.id).collect();
        for id in gone {
            parts.extend(self.body(id).map(|b| (b.pos, b.volume(), b.main_mat())));
            self.remove_body(id);
        }
        self.heaps_out(c, r);
        self.spill_parts(parts, c, (3.0 * r.sqrt()).min(25.0));
        drop(_t2);
        // (what it left hanging is the next ticks' work: the hole and the search were up to 120 ms in one)
        self.coarse.shells.push_back((cc, rr, lmin));
        voids.len()
    }

    /// Search the rim of the oldest hole still waiting for what lost its support, and break that off.
    pub(crate) fn step_shell(&mut self) {
        let Some((c, rr, lb)) = self.coarse.shells.pop_front() else { return };
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        let _t = crate::bodies::Tdbg::new("vs_shell");
        let s = self.coarse.find_shell(&self.world, &t, c, rr, lb);
        self.coarse.searches.push_back(Waiting { s, lean: V3::ZERO, fine: FxMap::default() });
    }

    /// Carry the waiting searches on by one tick's work, and break off what a finished one found.
    pub(crate) fn step_searches(&mut self) {
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        self.coarse.refresh(&self.world, &t);
        let mut work = SEARCH_WORK;
        while let Some(mut j) = self.coarse.searches.pop_front() {
            if !self.coarse.search(&self.world, &t, &j.fine, &mut j.s, &mut work) {
                self.coarse.searches.push_front(j);
                return;
            }
            let mut comps = std::mem::take(&mut j.s.out);
            // (what another change took meanwhile)
            let _t = crate::bodies::Tdbg::new("ss_left");
            for c in &mut comps {
                // (every hole empties the cache: a tower's blocks asked one by one were up to 230 ms)
                let mut left = self.coarse.solids(&self.world, &t, &c.blocks).into_iter();
                c.blocks.retain(|_| left.next().unwrap());
            }
            drop(_t);
            comps.retain(|c| c.bound() > 0);
            if comps.is_empty() {
                continue;
            }
            // (the huge ones next tick: finding them and breaking them off is a frame's work each)
            let (mut big, small): (Vec<Comp>, Vec<Comp>) = comps.into_iter().partition(|c| c.bound() >= COARSE_FROM);
            big.iter_mut().for_each(|c| c.lean = j.lean);
            self.coarse_q.extend(big);
            if !small.is_empty() {
                self.break_off(small);
                // (detached from the next tick on)
            }
            return;
        }
    }
}
