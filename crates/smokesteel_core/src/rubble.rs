//! What breaking leaves (ENGINE-SPEC `[rubble]`): mass that does not survive as a piece is not lost. It falls as crude
//! lumps up to metres across (`Lump`), in rubble of the material it was, and settles as mounds (`Heap`) on the first
//! surface under it, roofs too; more landing there makes the mound grow, and what a surface has no room for runs on
//! over its edge. Heaps belong to the generated world (`Terrain::heaps`): a few numbers each whatever their size,
//! solid, diggable, drawn at any distance. The budget is counts (`LUMPS`, `HEAPS`, `WRITES`): over it lumps join up
//! into fewer, bigger ones.

use crate::game::Game;
use crate::material::{id, material};
use crate::math::{v3, V3};
use crate::terrain::Terrain;
use crate::world::{hash, idx, World, CS, VS};

/// Lumps in the air at once, heaps lying about, heaps shaped anew a tick and looked under a tick.
pub const LUMPS: usize = 96;
pub const HEAPS: usize = 256;
const WRITES: usize = 1;
const CHECKS: usize = 4;
/// Mounds a tick whose edges are looked at.
const EDGES: usize = 10;
/// Lumps that land in one tick.
const LANDINGS: usize = 2;
/// Radius (m) of open air a lump asks for at once.
const CLEAR_M: f32 = 6.4;
/// Most lumps one break makes, and the least a lump holds (m³): less waits near where it broke for more.
const PER_BREAK: usize = 24;
const LEAST: f32 = 0.6;
/// Solid share of a coarse piece's cells: the rest is rooms.
pub const SHARE: f32 = 0.1;
/// Loose rubble takes more room than what it was.
const BULK: f32 = 1.3;
/// A heap's height against its radius, seconds nothing must land on it before it turns solid (each
/// time its cells are written, meshed and lit anew), and the most it waits for that.
const STEEP: f32 = 0.6;
const STILL_S: f32 = 0.8;
const GROW_S: f32 = 5.0;
/// Debris smaller than this (m) lying on a heap becomes part of it instead of settling into the world as an edit.
pub const JOINS_M: f32 = 0.8;
/// A heap this wide (radius, m) is full: what lands on it rolls down to its foot, at most `ROLLS` heaps in a row.
const FULL_M: f32 = 45.0;
const ROLLS: u8 = 8;
/// Ways round a heap its surface is followed along (an even share of a square standing on its corner: `Heap::reach`),
/// how steep it stands towards the nearest edges of that surface at most, and how much steeper than `STEEP` a hemmed in
/// heap gets.
pub const RAYS: usize = 32;
const EDGE_STEEP: f32 = 1.8;
const PILED: f32 = 1.6;
/// Edges a lump runs over before it lies down whatever the room.
const HOPS: u8 = 3;
/// Blocks sampled to weigh what a hole took, and points a side in each.
const SAMPLE: usize = 40;
const POINTS: i32 = 3;

/// Rubble materials: what a break of anything built turns into, by nearest colour.
pub const RUBBLE: [u8; 4] = [id::RUBBLE, id::BRICK_RUBBLE, id::PALE_RUBBLE, id::DARK_RUBBLE];

/// The rubble material `m` breaks into.
pub fn rubble_of(m: u8) -> u8 {
    let c = |m: u8| [16, 8, 0].map(|s| ((material(m).color >> s) & 255) as i32);
    let a = c(m);
    RUBBLE.into_iter().min_by_key(|&r| { let b = c(r); (0..3).map(|k| (a[k] - b[k]).pow(2)).sum::<i32>() }).unwrap()
}

/// A lump of rubble in the air.
#[derive(Clone, Copy, Debug)]
pub struct Lump {
    pub p: V3,
    pub v: V3,
    /// Volume (m³) and material.
    pub vol: f32,
    pub mat: u8,
    pub hops: u8,
    pub age: f32,
    pub seed: u32,
    /// How far (m) it can go before it needs to look again: nothing was near.
    pub clear: f32,
}

impl Lump {
    pub fn r(&self) -> f32 {
        (self.vol * 0.2387).cbrt()
    }
}

/// A mound of rubble: a bumpy cone on height `y` at (`x`, `z`), its foot reaching down to `y - skirt` where the
/// surface falls away.
#[derive(Clone, Copy, Debug)]
pub struct Heap {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub r: f32,
    pub h: f32,
    pub skirt: f32,
    pub mat: u8,
    /// Volume it stands for, and what has landed on it since it was last shaped (m³).
    pub vol: f32,
    pub more: f32,
    pub at: f32,
    /// When something last landed on it.
    pub fed: f32,
    /// Most edges anything in it has run over: past `HOPS` it keeps what lands.
    pub hops: u8,
    /// How far the surface under it goes each way (`RAYS`), as 1 / (|dx| + |dz|) in 1/10000 per metre (in that measure a
    /// straight edge between two rays is met exactly), 0: on and on. The heap ends there.
    pub reach: [u16; RAYS],
    /// Shaped a second time because its footing changed (`check_heaps`).
    pub again: bool,
}

/// The share `t` of the way to its edge (`reach`) at (`dx`, `dz`) m from a heap's middle.
#[inline]
fn edge_share(reach: &[u16; RAYS], dx: f32, dz: f32) -> f32 {
    let l = dx.abs() + dz.abs();
    if l < 1e-4 {
        return 0.0;
    }
    // where on the square: 0..4
    let (u, w) = (dx / l, dz / l);
    let a = if w >= 0.0 { 1.0 - u } else { 3.0 + u } * (RAYS as f32 / 4.0);
    let i = a as usize;
    let f = a - i as f32;
    l * 1e-4 * (reach[i % RAYS] as f32 * (1.0 - f) + reach[(i + 1) % RAYS] as f32 * f)
}

/// The way of ray `k`, its |x| + |z| being 1.
fn ray(k: usize) -> (f32, f32) {
    let a = k as f32 * 4.0 / RAYS as f32;
    if a <= 2.0 { (1.0 - a, 1.0 - (a - 1.0).abs()) } else { (a - 3.0, (a - 3.0).abs() - 1.0) }
}

/// Volume (m³) of a heap of radius `r`, height `h`, inside `reach`.
fn held_vol(r: f32, h: f32, reach: &[u16; RAYS]) -> f32 {
    const RINGS: usize = 16;
    if reach.iter().all(|&v| v == 0) {
        return heap_vol(r) * h / (r * STEEP).max(1e-6);
    }
    let mut v = 0.0;
    for k in 0..RAYS {
        let (x, z) = ray(k);
        // (the angle a ray stands for: even steps along the square are not even steps round)
        let da = 4.0 / RAYS as f32 / (x * x + z * z);
        // how far it goes, and the slope to there
        let far = ray_m(reach, k);
        let slope = (1.0 / r).max(1.0 / far);
        let step = r.min(far) / RINGS as f32;
        for i in 0..RINGS {
            let d = (i as f32 + 0.5) * step;
            v += (1.0 - d * slope) * d * step * da;
        }
    }
    v * h * 0.68
}

/// Metres ray `k` goes.
fn ray_m(reach: &[u16; RAYS], k: usize) -> f32 {
    let (x, z) = ray(k);
    if reach[k] == 0 { 1e6 } else { 1e4 / reach[k] as f32 * x.hypot(z) }
}

/// Radius and height of a heap of `vol` m³ inside `reach`: a cone, piled up steeper where its surface hems it in; and what
/// of it finds no room.
fn fit(vol: f32, reach: &[u16; RAYS]) -> (f32, f32, f32) {
    let r0 = Heap::new_r(vol);
    if held_vol(r0, r0 * STEEP, reach) > vol * 0.97 {
        return (r0, r0 * STEEP, 0.0);
    }
    // (no higher than the nearest edges carry: the mean of the closest quarter)
    let mut l: [f32; RAYS] = std::array::from_fn(|k| ray_m(reach, k));
    l.sort_unstable_by(f32::total_cmp);
    let high = l[..RAYS / 4].iter().sum::<f32>() / (RAYS / 4) as f32 * EDGE_STEEP;
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    let at = |k: f32| (r0 * (1.0 + 0.8 * k), (r0 * STEEP * (1.0 + 0.8 * k) * (1.0 + (PILED - 1.0) * k)).min(high));
    let (r, h) = at(1.0);
    let most = held_vol(r, h, reach);
    if most <= vol {
        return (r, h, vol - most);
    }
    for _ in 0..10 {
        let k = (lo + hi) * 0.5;
        let (r, h) = at(k);
        if held_vol(r, h, reach) < vol { lo = k } else { hi = k }
    }
    let (r, h) = at(hi);
    (r, h, 0.0)
}

/// Height (0..1) of a heap at (`u`, `w`) of its radius (0 past its foot): the same function shapes the cells and the
/// mesh drawn far off.
pub fn profile(u: f32, w: f32, seed: u32) -> f32 {
    // worked out once a shape, on a grid; read between its points
    const N: usize = 96;
    static MAPS: std::sync::OnceLock<Vec<[f32; (N + 1) * (N + 1)]>> = std::sync::OnceLock::new();
    let maps = MAPS.get_or_init(|| {
        (0..SHAPES).map(|s| std::array::from_fn(|i| shape((i % (N + 1)) as f32 / N as f32 * 2.0 - 1.0, (i / (N + 1)) as f32 / N as f32 * 2.0 - 1.0, s))).collect()
    });
    let m = &maps[(seed % SHAPES) as usize];
    let (a, b) = (((u + 1.0) * 0.5 * N as f32).clamp(0.0, N as f32 - 0.001), ((w + 1.0) * 0.5 * N as f32).clamp(0.0, N as f32 - 0.001));
    let (i, j) = (a as usize, b as usize);
    let (f, g) = (a - i as f32, b - j as f32);
    let k = i + (N + 1) * j;
    (m[k] * (1.0 - f) + m[k + 1] * f) * (1.0 - g) + (m[k + N + 1] * (1.0 - f) + m[k + N + 2] * f) * g
}

fn shape(u: f32, w: f32, seed: u32) -> f32 {
    let d = (u * u + w * w).sqrt();
    let bump = |s: f32, k: i32| {
        let (a, b) = (u * s + seed as f32 * 0.37, w * s - seed as f32 * 0.61);
        let (i, j) = (a.floor(), b.floor());
        let (f, g) = (a - i, b - j);
        let (f, g) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
        let h = |x: f32, z: f32| hash(x as i32, k, z as i32);
        (h(i, j) * (1.0 - f) + h(i + 1.0, j) * f) * (1.0 - g) + (h(i, j + 1.0) * (1.0 - f) + h(i + 1.0, j + 1.0) * f) * g
    };
    let edge = 1.0 - 0.22 * bump(2.3, 71);
    ((1.0 - d / edge).max(0.0) * (0.72 + 0.34 * bump(4.1, 72) + 0.22 * bump(13.0, 73))).min(1.0)
}

/// How many different heap shapes there are (`profile` seeds; the renderer keeps a mesh of each).
pub const SHAPES: u32 = 4;

impl Heap {
    /// Radius of a heap of `vol` m³.
    pub fn new_r(vol: f32) -> f32 {
        (vol / heap_vol(1.0)).cbrt()
    }
    /// Top of the heap over (x, z) (m), if it reaches there.
    #[inline]
    pub fn top(&self, x: f32, z: f32) -> Option<f32> {
        let (u, w) = ((x - self.x) / self.r, (z - self.z) / self.r);
        if u * u + w * w >= 1.0 {
            return None;
        }
        let (dx, dz) = (x - self.x, z - self.z);
        let t = edge_share(&self.reach, dx, dz);
        if t >= 1.0 {
            return None;
        }
        // (hemmed in it has the same shape, drawn in to the edge)
        let s = (t / u.hypot(w).max(1e-6)).max(1.0);
        let k = self.h * profile(u * s, w * s, self.id % SHAPES);
        (k > 0.0).then(|| self.y + k)
    }
    /// The heap as it looks now, with what has landed since it was last shaped.
    pub fn grown(&self) -> Heap {
        if self.r > 0.0 && self.more <= self.vol * 0.02 {
            return *self;
        }
        let (r, h, _) = fit(self.vol + self.more, &self.reach);
        Heap { r: r.max(self.r), h: h.max(self.h), ..*self }
    }
    /// Does its surface end anywhere within it?
    pub fn cut(&self) -> bool {
        self.reach.iter().enumerate().any(|(k, &v)| { let (x, z) = ray(k); v as f32 * 1e-4 * self.r > x.hypot(z) })
    }
    /// Global cells it can fill (`hi` exclusive).
    pub fn cells(&self) -> ([i32; 3], [i32; 3]) {
        let c = |v: f32| (v / VS).floor() as i32;
        ([c(self.x - self.r), c(self.y - self.skirt), c(self.z - self.r)], [c(self.x + self.r) + 1, c(self.y + self.h) + 1, c(self.z + self.r) + 1])
    }
    #[inline]
    pub fn has(&self, x: i32, y: i32, z: i32) -> bool {
        let q = (y as f32 + 0.5) * VS;
        q > self.y - self.skirt && q < self.y + self.h && self.top((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS).is_some_and(|t| q < t)
    }
    /// Fill the empty cells of a box at `o`, `n` a side (index `x + n0 (z + n2 y)`), where `take` says so.
    pub fn stamp(&self, o: [i32; 3], n: [i32; 3], out: &mut [u8], mut take: impl FnMut(i32, i32, i32) -> bool) -> usize {
        let (lo, hi) = self.cells();
        let a = [0, 1, 2].map(|k| lo[k].max(o[k]));
        let b = [0, 1, 2].map(|k| hi[k].min(o[k] + n[k]));
        let mut made = 0;
        if (0..3).any(|k| a[k] >= b[k]) {
            return 0;
        }
        for z in a[2]..b[2] {
            for x in a[0]..b[0] {
                let Some(t) = self.top((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS) else { continue };
                let y1 = ((t / VS - 0.5).ceil() as i32).min(b[1]);
                for y in a[1]..y1 {
                    let i = ((x - o[0]) + n[0] * ((z - o[2]) + n[2] * (y - o[1]))) as usize;
                    if out[i] == 0 && take(x, y, z) {
                        out[i] = self.mat;
                        made += 1;
                    }
                }
            }
        }
        made
    }
}

#[derive(Default)]
pub struct Rubble {
    pub lumps: Vec<Lump>,
    /// Crumbs waiting for more, by 3.2 m tile: where, how much, of what.
    crumbs: std::collections::BTreeMap<(i32, i32, i32), (V3, f32, u8)>,
    next: u32,
    turn: usize,
    /// Heaps found sticking out over nothing: looked at again as soon as they have their new shape.
    edge: Vec<u32>,
    /// Rubble made so far (m³), for the books: all of it is in the air, in heaps or waiting as crumbs.
    pub made: f32,
}

impl Rubble {
    pub fn waiting(&self) -> f32 {
        self.crumbs.values().map(|c| c.1).sum()
    }
}

/// Is global cell (x, y, z) solid, without making a page for it?
pub(crate) fn solid(w: &World, t: &Terrain, c: (i32, i32, i32)) -> bool {
    let (x, y, z) = c;
    if y < w.floor() {
        return true;
    }
    if w.mat.has_page(idx(x, y, z)) { w.get(x, y, z) != 0 } else { t.cell(x, y, z) != 0 }
}

/// The material at global cell `c`, without making a page for it.
fn rubble_at(w: &World, t: &Terrain, c: (i32, i32, i32)) -> u8 {
    if w.mat.has_page(idx(c.0, c.1, c.2)) { w.get(c.0, c.1, c.2) } else { t.cell(c.0, c.1, c.2) }
}

/// Stored chunks reaching into the cell box `lo..hi`.
fn keys_in(m: &std::collections::HashMap<crate::store::Key, crate::store::Chunk>, lo: [i32; 3], hi: [i32; 3]) -> Vec<crate::store::Key> {
    let s = crate::store::SC;
    m.keys().copied().filter(|k| [k.0, k.1, k.2].iter().enumerate().all(|(a, v)| v * s < hi[a] && v * s + s > lo[a])).collect()
}

impl Game {
    /// `vol` m³ of `mat` broke up at `p` (over about `r` m) moving at `v`: it comes down as rubble.
    pub fn spill(&mut self, p: V3, r: f32, vol: f32, mat: u8, v: V3) {
        if self.outskirts.is_none() || !(vol > 0.0) || mat == 0 || crate::edit::natural(mat) {
            return;
        }
        let vol = vol * BULK;
        self.rubble.made += vol;
        self.drop_rubble(p, r, vol, rubble_of(mat), v);
    }

    fn drop_rubble(&mut self, p: V3, r: f32, vol: f32, mat: u8, v: V3) {
        if vol < LEAST {
            let k = ((p.x / 3.2).floor() as i32, (p.y / 3.2).floor() as i32, (p.z / 3.2).floor() as i32);
            let e = self.rubble.crumbs.entry(k).or_insert((p, 0.0, mat));
            e.1 += vol;
            if e.1 < LEAST {
                return;
            }
            let (p, vol, mat) = self.rubble.crumbs.remove(&k).unwrap();
            return self.add_lump(Lump { p, v, vol, mat, hops: 0, age: 0.0, seed: 0, clear: 0.0 });
        }
        let n = ((vol / 3.0).powf(0.6).ceil() as usize).clamp(1, PER_BREAK);
        for _ in 0..n {
            let g = &mut self.fx.rng;
            let o = v3(g.r(1.0), g.r(0.6), g.r(1.0)) * r;
            let s = v3(g.r(1.0), g.f() * 0.5, g.r(1.0)) * (1.0 + r.sqrt());
            self.add_lump(Lump { p: p + o, v: v + s, vol: vol / n as f32, mat, hops: 0, age: 0.0, seed: 0, clear: 0.0 });
        }
    }

    /// `vol` m³ of building is rubble now: how much room that takes, noted in the books.
    pub(crate) fn rubble_made(&mut self, vol: f32) -> f32 {
        self.rubble.made += vol * BULK;
        vol * BULK
    }

    pub(crate) fn add_lump(&mut self, mut l: Lump) {
        if self.rubble.lumps.len() >= LUMPS {
            // no room: it joins the nearest one
            if let Some(o) = self.rubble.lumps.iter_mut().min_by(|a, b| a.p.dist_sq(l.p).total_cmp(&b.p.dist_sq(l.p))) {
                if l.vol > o.vol {
                    o.mat = l.mat;
                }
                o.vol += l.vol;
                return;
            }
        }
        self.rubble.next += 1;
        l.seed = self.rubble.next;
        self.rubble.lumps.push(l);
    }

    /// What a break takes out of `blocks` (level, coordinates), before it goes: how much of what, and where. Sampled.
    pub(crate) fn weigh_blocks(&self, t: &Terrain, blocks: &[crate::coarse::Blk]) -> Vec<(V3, f32, u8)> {
        let every = blocks.len().div_ceil(SAMPLE).max(1);
        let all: f32 = blocks.iter().map(|b| ((crate::coarse::side(b.0) * crate::coarse::B) as f32 * VS).powi(3)).sum();
        let mut out = Vec::new();
        let mut seen = 0.0;
        for b in blocks.iter().step_by(every) {
            let n = crate::coarse::side(b.0) * crate::coarse::B;
            let vol = (n as f32 * VS).powi(3);
            seen += vol;
            let mut c = [(0u8, 0u32); 4];
            let (mut hit, mut at) = (0, V3::ZERO);
            for k in 0..POINTS.pow(3) {
                let j = |a: i32| {
                    let q = [k % POINTS, k / (POINTS * POINTS), (k / POINTS) % POINTS][a as usize];
                    b.1[a as usize] * n + ((q as f32 + hash(b.1[0] + k, b.1[1] - a, b.1[2])) / POINTS as f32 * n as f32) as i32
                };
                let (x, y, z) = (j(0), j(1), j(2));
                let m = if self.world.mat.has_page(idx(x, y, z)) { self.world.get(x, y, z) } else { t.structures.cell(x, y, z).unwrap_or(0) };
                if m == 0 {
                    continue;
                }
                hit += 1;
                at += v3(x as f32, y as f32, z as f32) * VS;
                if let Some(e) = c.iter_mut().find(|e| e.0 == m || e.0 == 0) {
                    *e = (m, e.1 + 1);
                }
            }
            if hit > 0 {
                let m = c.iter().filter(|e| e.0 != 0 && !material(e.0).glass).max_by_key(|e| e.1).map_or(id::RUBBLE, |e| e.0);
                out.push((at / hit as f32, vol * hit as f32 / POINTS.pow(3) as f32, m));
            }
        }
        for o in &mut out {
            o.1 *= all / seen.max(1e-6);
        }
        out
    }

    /// Points in what stands built within `r` m of (x, z) above `y`, each with the volume it stands for: what of it is
    /// gone after a big event levelled the place is what the event broke (`Game::big_event`).
    pub(crate) fn weigh_ring(&self, x: f32, y: f32, z: f32, r: f32) -> Vec<(V3, f32, u8)> {
        const POINTS_ALL: f32 = 8000.0;
        let Some(t) = self.outskirts.as_ref().map(|o| &o.store.terrain) else { return Vec::new() };
        let c = |v: f32| (v / VS).floor() as i32;
        let (lo, hi) = ([c(x - r), c(y), c(z - r)], [c(x + r), c(y + r), c(z + r)]);
        let ss = t.structures.overlapping(lo, hi);
        // points by size: one that stands for a storey of a hut and one for a district of a tower weigh nothing alike
        let size = |s: &crate::structures::Structure| (0..3).map(|k| (s.hi[k].min(hi[k]) - s.lo[k].max(lo[k])).max(0) as f32 * VS).product::<f32>();
        let all: f32 = ss.iter().map(|s| size(s)).sum();
        let mut out = Vec::new();
        for (i, s) in ss.iter().enumerate() {
            let a = [0, 1, 2].map(|k| s.lo[k].max(lo[k]));
            let n = [0, 1, 2].map(|k| s.hi[k].min(hi[k]) - a[k]);
            if n.iter().any(|&v| v <= 0) {
                continue;
            }
            let each = (POINTS_ALL * size(s) / all).ceil().max(4.0);
            let vol = size(s) / each;
            const SHARE: i32 = 128;
            let each = each as i32;
            let mut parts: Vec<Vec<(V3, f32, u8)>> = vec![Vec::new(); (each as usize).div_ceil(SHARE as usize)];
            crate::pool::par_each(&mut parts, |q, out| {
                for k in q as i32 * SHARE..((q as i32 + 1) * SHARE).min(each) {
                    let h = |j: i32| (hash(k, i as i32 * 3 + j, 911) * n[j as usize] as f32) as i32;
                    let (px, py, pz) = (a[0] + h(0), a[1] + h(1), a[2] + h(2));
                    let m = t.structures.cell(px, py, pz).unwrap_or(0);
                    if m != 0 && !crate::edit::natural(m) && t.cell(px, py, pz) != 0 {
                        out.push((v3(px as f32, py as f32, pz as f32) * VS, vol, m));
                    }
                }
            });
            out.extend(parts.into_iter().flatten());
        }
        out
    }

    /// Weighed parts come down, thrown from `c` at about `speed` m/s; many parts join into a few lumps.
    pub(crate) fn spill_parts(&mut self, parts: Vec<(V3, f32, u8)>, c: V3, speed: f32) {
        // (a city's worth comes down in more places than a wall's)
        let all: f32 = parts.iter().map(|e| e.1).sum();
        let n = ((all / 3.0).powf(0.4) as usize).clamp(6, 64);
        let join = parts.len().div_ceil(n).max(1);
        for q in parts.chunks(join) {
            let vol: f32 = q.iter().map(|e| e.1).sum();
            let big = q.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            let d = big.0 - c;
            let dir = if d.len() > 0.1 { d.norm() } else { v3(0.0, 1.0, 0.0) };
            let k = 0.4 + self.fx.rng.f() * 0.6;
            let v = v3(dir.x, dir.y.max(0.0) * 0.5 + 0.2, dir.z) * (speed * k);
            let vol = vol * BULK;
            self.rubble.made += vol;
            self.drop_rubble(big.0, 0.5, vol, rubble_of(big.2), v);
        }
    }

    /// One tick: lumps fall and land, heaps grow or lose their footing.
    pub(crate) fn step_rubble(&mut self, dt: f32) {
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        if self.rubble.lumps.is_empty() && t.heap_count() == 0 {
            return;
        }
        let _t = crate::bodies::Tdbg::new("rubble");
        if !self.rubble.lumps.is_empty() {
            self.coarse.refresh(&self.world, &t);
        }
        let mut lumps = std::mem::take(&mut self.rubble.lumps);
        for l in &lumps {
            if self.fx.rng.f() < dt * 8.0 {
                self.fx.dust(l.p, crate::fx::mat_rgb(l.mat), 1, l.r(), 0.5);
            }
        }
        let _tf = crate::bodies::Tdbg::new("rubble_fall");
        let mut landed = Vec::new();
        lumps.retain_mut(|l| {
            l.age += dt;
            l.v.y -= 9.81 * dt;
            l.v = l.v * (1.0 - 0.08 * dt);
            let step = l.v * dt;
            // open air: blocks known empty all round it, asked for once every few metres
            l.clear -= step.len();
            if l.clear <= 0.0 {
                let (a, b) = [l.p.x, l.p.y, l.p.z].iter().map(|v| (((v - CLEAR_M) / VS) as i32 - 1, ((v + CLEAR_M) / VS) as i32 + 1)).unzip::<i32, i32, Vec<i32>, Vec<i32>>();
                if !self.coarse.maybe_near(&self.world, &t, l.p, CLEAR_M) && t.heaps_in([a[0], a[1], a[2]], [b[0], b[1], b[2]]).is_empty() {
                    l.clear = CLEAR_M - step.len();
                }
            }
            if l.clear > 0.0 {
                l.p += step;
                return true;
            }
            // (a floor is thicker than that; a big one need not be found to the hand)
            let n = (step.len() / (l.r() * 0.2).clamp(0.15, 0.4)).ceil().clamp(1.0, 24.0) as i32;
            // empty bricks, known from the support search, ask no more
            let coarse = &mut self.coarse;
            let world = &self.world;
            let mut solid = |w: &World, t: &Terrain, c: (i32, i32, i32)| {
                let b = [c.0, c.1, c.2].map(|v| v.div_euclid(crate::coarse::B));
                if c.1 >= w.floor() && coarse.occ(world, t, (0, b)) & 1 == 0 && !t.has_page_or_heap(world, c) {
                    return false;
                }
                solid(w, t, c)
            };
            for _ in 0..n {
                let q = l.p + step / n as f32;
                if solid(&self.world, &t, q.cell()) {
                    let side = v3(l.p.x, q.y, l.p.z);
                    if !solid(&self.world, &t, side.cell()) {
                        // a wall: it slides down it
                        l.v = v3(-l.v.x * 0.2, l.v.y, -l.v.z * 0.2);
                        l.p = side;
                        break;
                    }
                    if l.v.y > 0.0 {
                        l.v.y = 0.0;
                        break;
                    }
                    if landed.len() >= LANDINGS - (self.tick % 2 == 0) as usize {
                        // (the rest wait where they are)
                        l.v.y = 0.0;
                        break;
                    }
                    landed.push(*l);
                    return false;
                }
                l.p = q;
            }
            true
        });
        drop(_tf);
        // (what landing pushed over an edge is in the list already)
        lumps.append(&mut self.rubble.lumps);
        self.rubble.lumps = lumps;
        let quiet = landed.is_empty();
        {
            let _t = crate::bodies::Tdbg::new("rubble_land");
            for l in landed {
                self.land_lump(&t, l);
            }
        }
        {
            let _t = crate::bodies::Tdbg::new("rubble_shape");
            // (in turn with landings: each looks round a whole mound)
            if self.tick % 2 == 0 || quiet {
                self.shape_heaps(&t);
            }
        }
        let _t = crate::bodies::Tdbg::new("rubble_check");
        self.check_heaps(&t);
    }

    fn land_lump(&mut self, t: &Terrain, l: Lump) {
        // out of what it was made in
        let (x, mut y, z) = l.p.cell();
        for _ in 0..60 {
            if !solid(&self.world, t, (x, y, z)) {
                break;
            }
            y += 1;
        }
        while solid(&self.world, t, (x, y, z)) {
            y += 16;
        }
        while !solid(&self.world, t, (x, y - 1, z)) {
            y -= 1;
        }
        let p = v3(l.p.x, y as f32 * VS, l.p.z);
        let r = l.r();
        self.throw(p + v3(0.0, 0.3, 0.0), r * 1.3, 2.0 + r, l.mat, 4 + (r * 5.0) as usize, 3 + (r * 5.0) as usize);
        self.fx.at_reach(p, 2.0 + r, |fx| fx.crumble((r * 0.4).min(1.0)));
        if self.pl.p.dist(p) < r + 0.6 {
            self.hurt_player((l.vol * 12.0).min(90.0), p);
        }
        for ch in &mut self.chars {
            if ch.center().dist(p) < r + 0.5 {
                ch.collapse("rubble");
            }
        }
        // on a heap already there, or a new one (none left: the nearest takes it)
        // (none left: the smallest joins its neighbour)
        if t.heap_count() >= HEAPS {
            if let Some(h) = t.heaps().into_iter().min_by(|a, b| (a.vol + a.more).total_cmp(&(b.vol + b.more))).filter(|h| h.vol + h.more < l.vol) {
                self.remove_heap(t, h);
                t.feed_heap(v3(h.x, h.y, h.z), h.vol + h.more, h.mat, true, h.hops, self.now);
            }
        }
        let full = t.heap_count() >= HEAPS;
        if let Some(h) = t.full_heap(p, FULL_M).filter(|_| !full && l.hops < HOPS) {
            let a = self.fx.rng.f() * std::f32::consts::TAU;
            let d = v3(p.x - h.x, 0.0, p.z - h.z);
            let d = if d.len() > 1.0 { (d.norm() + v3(a.cos(), 0.0, a.sin()) * 0.5).norm() } else { v3(a.cos(), 0.0, a.sin()) };
            let q = v3(h.x, h.y + 3.0, h.z) + d * (h.r * 1.05 + r);
            self.add_lump(Lump { p: q, v: d * 6.0, hops: l.hops + 1, age: 0.0, ..l });
            return;
        }
        if t.feed_heap(p, l.vol, l.mat, full, l.hops, self.now) {
            return;
        }
        let far = Heap::new_r(l.vol) * 1.8 + 1.0;
        let (mut reach, mut open, mut low) = self.reach_of(t, p, far, None);
        let (mut r, _, mut over) = fit(l.vol, &reach);
        let mut p = p;
        if over > 0.0 {
            // it came down near an edge: the middle of the surface holds more
            if let Some(q) = self.middle(t, p, &reach) {
                let (a, b, c) = self.reach_of(t, q, far, None);
                let (r1, _, over1) = fit(l.vol, &a);
                if over1 < over {
                    (p, reach, open, low, r, over) = (q, a, b, c, r1, over1);
                }
            }
        }
        let over = self.run_over(p, open, r, over, l.vol, l.mat, l.hops);
        self.rubble.next += 1;
        t.put_heap(Heap { id: self.rubble.next, x: p.x, y: p.y, z: p.z, r: 0.0, h: 0.0, skirt: low, mat: l.mat, vol: 0.0, more: l.vol - over, at: self.now, fed: self.now, hops: l.hops, reach, again: false });
    }

    /// `over` m³ of `vol` find no room on the surface at `p`: they run over its edge towards `open` (the way, how far). Returns
    /// what went; walled in, or handed on too often, it stays and packs down.
    fn run_over(&mut self, p: V3, open: Option<(V3, f32, bool)>, r: f32, over: f32, vol: f32, mat: u8, hops: u8) -> f32 {
        if over < vol * 0.05 || over < 0.02 {
            return 0.0;
        }
        let much = over > vol * 0.25 && over > 0.5;
        if much && (open.is_none() || hops >= ROLLS) {
            // no room for it anywhere in there: it comes down outside, at the foot of the building
            return if self.pour_out(p, over, mat, hops) { over } else { 0.0 };
        }
        let Some((way, far, drop)) = open else { return 0.0 };
        if hops >= HOPS && !drop && !much || hops >= ROLLS {
            return 0.0;
        }
        self.run_on(p, way, far.min(r * 1.8), over, mat, hops);
        over
    }

    /// `vol` m³ more than a surface of `room` m holds runs over its edge towards `open`.
    fn run_on(&mut self, p: V3, open: V3, room: f32, vol: f32, mat: u8, hops: u8) {
        let q = p + open * (room + 0.4) + v3(0.0, 0.5 + room * 0.2, 0.0);
        self.add_lump(Lump { p: q, v: open * 2.5 + v3(0.0, 1.0, 0.0), vol, mat, hops: hops.saturating_add(1), age: 0.0, seed: 0, clear: 0.0 });
    }

    /// `vol` m³ that a building at `p` has no room for falls outside it, on the nearest side. False if nothing is built there.
    fn pour_out(&mut self, p: V3, vol: f32, mat: u8, hops: u8) -> bool {
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return false };
        let c = p.cell();
        let near = t.structures.overlapping([c.0 - 20, c.1 - 20, c.2 - 20], [c.0 + 20, c.1 + 20, c.2 + 20]);
        let Some(s) = near.iter().max_by_key(|s| s.hi[1]) else { return false };
        let r = Lump { p, v: V3::ZERO, vol, mat, hops, age: 0.0, seed: 0, clear: 0.0 }.r() + 1.0;
        let (lo, hi) = (s.lo.map(|v| v as f32 * VS), s.hi.map(|v| v as f32 * VS));
        // (as often as it was handed on already picks another side: a street between towers fills from both)
        let mut ways = [(p.x - lo[0], v3(lo[0] - r, p.y, p.z)), (hi[0] - p.x, v3(hi[0] + r, p.y, p.z)), (p.z - lo[2], v3(p.x, p.y, lo[2] - r)), (hi[2] - p.z, v3(p.x, p.y, hi[2] + r))];
        ways.sort_by(|a, b| a.0.total_cmp(&b.0));
        let tries = hops.saturating_sub(ROLLS) as usize;
        if tries >= ways.len() {
            return false;
        }
        let q = ways[tries].1;
        // (under a roof it would come down on that again)
        let y = q.y.min(t.height(q.x, q.z) + 12.0);
        self.add_lump(Lump { p: v3(q.x, y, q.z), v: V3::ZERO, vol, mat, hops: hops.max(ROLLS) + 1, age: 0.0, seed: 0, clear: 0.0 });
        true
    }

    /// The middle of the surface `reach` tells of round `p`, if it is solid there.
    fn middle(&self, t: &Terrain, p: V3, reach: &[u16; RAYS]) -> Option<V3> {
        let (mut at, mut all) = (V3::ZERO, 0.0f32);
        for (k, &v) in reach.iter().enumerate() {
            let (x, z) = ray(k);
            let l = if v == 0 { continue } else { 1e4 / v as f32 };
            // (a slice as long as the ray: its middle two thirds out)
            let a = l * l;
            at += v3(x, 0.0, z) * (l * a * 0.6667);
            all += a;
        }
        let q = p + at / all.max(1e-6);
        let y = (0..24).map(|i| p.y + 0.6 - i as f32 * 0.05).find(|y| solid(&self.world, t, v3(q.x, y - 0.025, q.z).cell()))?;
        (y < p.y + 0.55).then(|| v3(q.x, y, q.z))
    }

    /// Follow the surface at `p` out to `far` m along every ray, looking through heap `own`: where it ends (`Heap::reach`), the
    /// nearest edge it drops off at (the way, how far, whether deep), and how far down it goes meanwhile (m).
    fn reach_of(&self, t: &Terrain, p: V3, far: f32, own: Option<&Heap>) -> ([u16; RAYS], Option<(V3, f32, bool)>, f32) {
        let _t = crate::bodies::Tdbg::new("rubble_reach");
        let world = &self.world;
        let s = |q: V3| {
            let c = q.cell();
            solid(world, t, c) && !own.is_some_and(|h| h.r > 0.0 && h.has(c.0, c.1, c.2) && rubble_at(world, t, c) == h.mat)
        };
        // each way: where it ends, whether over an edge (and a deep one), how far down it went
        let mut rays = [(0.0f32, None::<bool>, 0.0f32); RAYS];
        crate::pool::par_each(&mut rays, |k, out| {
            let (x, z) = ray(k);
            let n = x.hypot(z);
            let d = v3(x / n, 0.0, z / n);
            // the last place the surface was found, and its height there
            let (mut y, mut held, mut low) = (p.y, 0.0f32, 0.0f32);
            let mut fine = f32::MAX;
            *out = loop {
                if held >= far {
                    break (far, None, low);
                }
                let step = (held * 0.12).clamp(0.15, 3.0).min(fine);
                let at = held + step;
                let q = v3(p.x + d.x * at, 0.0, p.z + d.z * at);
                // a wall as high as a knee over what the ground may rise
                let wall = s(v3(q.x, y + 0.6 + step * 0.7, q.z));
                // (a slope steeper than the heap itself is an edge to it)
                let (top, bottom) = (y + 0.5 + step * 0.7, (y - 0.35 - step * 0.7).max(p.y - 0.5 - 0.35 * at));
                let mut h = top;
                let down = (step * 0.1).max(0.05);
                while !wall && h > bottom && !s(v3(q.x, h - 0.025, q.z)) {
                    h -= down;
                }
                if !wall && h > bottom {
                    (y, held) = (h, at);
                    low = low.max(p.y - h);
                    continue;
                }
                if step > 0.2 {
                    // closer
                    fine = (step * 0.3).max(0.15);
                    continue;
                }
                if wall {
                    break (held, None, low);
                }
                let e = v3(q.x + d.x * 0.6, y, q.z + d.z * 0.6);
                break (held, Some((0..20).all(|i| !s(e + v3(0.0, 0.4 - i as f32 * 0.2, 0.0)))), low);
            };
        });
        let mut reach = [0u16; RAYS];
        let mut open: Option<(V3, f32, bool)> = None;
        let mut low = 0.0f32;
        for (k, &(end, edge, down)) in rays.iter().enumerate() {
            let (x, z) = ray(k);
            let n = x.hypot(z);
            if let Some(deep) = edge.filter(|_| open.is_none_or(|o| end < o.1)) {
                open = Some((v3(x / n, 0.0, z / n), end, deep));
            }
            low = low.max(down);
            // (a cell short of it, rounded inwards; nothing is known past `far`: it ends there till looked at again)
            reach[k] = (1e4 / ((end - 0.06).max(0.05) / n)).ceil().min(65535.0) as u16;
        }
        (reach, open, low + 0.1)
    }

    /// Points of heap `h` (of a grid over it) that stick out over nothing.
    pub(crate) fn overhang(world: &World, t: &Terrain, h: &Heap) -> usize {
        const N: i32 = 12;
        let mut n = 0;
        for i in 0..N * N {
            let (x, z) = (h.x + ((i % N) as f32 + 0.5) / N as f32 * 2.0 * h.r - h.r, h.z + ((i / N) as f32 + 0.5) / N as f32 * 2.0 * h.r - h.r);
            if h.r <= 0.0 || h.top(x, z).is_none_or(|y| y < h.y + 0.1) {
                continue;
            }
            let c = v3(x, h.y + 0.03, z).cell();
            if rubble_at(world, t, c) != h.mat {
                continue;
            }
            // what is under it, down to a hand below its foot?
            let deep = ((h.skirt + 0.15) / 0.1).ceil() as i32;
            n += (0..=deep).all(|k| {
                let q = v3(x, h.y - k as f32 * 0.1, z).cell();
                !solid(world, t, q) || rubble_at(world, t, q) == h.mat && h.has(q.0, q.1, q.2)
            }) as usize;
        }
        n
    }

    /// Give heaps their size for what has landed on them, a few a tick.
    fn shape_heaps(&mut self, t: &Terrain) {
        let now = self.now;
        for old in t.growing(now - STILL_S, now - GROW_S, WRITES) {
            let mut h = old;
            let all = h.vol + h.more;
            let p = v3(h.x, h.y, h.z);
            let own = old.grown();
            let (reach, open, low) = self.reach_of(t, p + v3(0.0, 0.02, 0.0), Heap::new_r(all) * 1.8 + 1.0, Some(&own));
            let mut reach = reach;
            if h.again {
                // (as far in as `check_heaps` found it has to be)
                reach = std::array::from_fn(|k| reach[k].max(h.reach[k]));
            }
            let (r, _, over) = fit(all, &reach);
            // (over the heaps there may be, one holds whatever comes; it never gives back what lies there already)
            let over = self.run_over(p, open, r, over.min(h.more), all, h.mat, h.hops);
            h.vol = all - over;
            h.more = 0.0;
            h.at = now;
            let (r, high, _) = fit(h.vol, &reach);
            h.reach = reach;
            h.r = r;
            h.h = high;
            // the foot reaches down as far as the ground falls away under it
            h.skirt = low.max(old.skirt);
            t.put_heap(h);
            self.show_heap(t, Some(&old), &h);
            // (its bumps lie elsewhere now: what rested on them looks again)
            self.wake_near(v3(h.x, h.y + h.h * 0.4, h.z), h.r + 0.5);
        }
    }

    /// Chunks of the cell box `lo..hi` with stored cells: walks the box or the pages, whichever is less (a Titan
    /// downtown leaves heaps hundreds of metres across).
    fn stored_pages(&self, lo: [i32; 3], hi: [i32; 3]) -> Vec<[i32; 3]> {
        let (a, b) = (lo.map(|v| v.div_euclid(CS)), hi.map(|v| (v - 1).div_euclid(CS)));
        let n: usize = (0..3).map(|k| (b[k] - a[k] + 1).max(0) as usize).product();
        if n > 4096 {
            let mut v: Vec<[i32; 3]> = self.world.mat.page_ids().map(|p| { let (x, y, z) = crate::world::xyz(p); [x, y, z].map(|v| v.div_euclid(CS)) }).filter(|c| (0..3).all(|k| c[k] >= a[k] && c[k] <= b[k])).collect();
            v.sort_unstable();
            return v;
        }
        let mut v = Vec::new();
        for y in a[1]..=b[1] {
            for z in a[2]..=b[2] {
                for x in a[0]..=b[0] {
                    if self.world.mat.has_page(idx(x * CS, y * CS, z * CS)) {
                        v.push([x, y, z]);
                    }
                }
            }
        }
        v
    }

    /// The world, the store and the renderer take over a heap that grew.
    fn show_heap(&mut self, t: &Terrain, old: Option<&Heap>, new: &Heap) {
        use crate::store::{Chunk, SC};
        let (lo, hi) = new.cells();
        let _t = crate::bodies::Tdbg::new("rs_pages");
        // stored pages hold their own cells: the new ones are filled in (not what was dug out of the old heap)
        let fresh = |x: i32, y: i32, z: i32| !old.is_some_and(|o| o.r > 0.0 && o.has(x, y, z));
        // (worked out on every core, written in order)
        let pages = self.stored_pages(lo, hi);
        let mut bufs: Vec<Option<Vec<u8>>> = vec![None; pages.len()];
        let mat = &self.world.mat;
        crate::pool::par_each(&mut bufs, |q, out| {
            let o = pages[q].map(|v| v * CS);
            let mut buf = vec![0u8; (CS * CS * CS) as usize];
            mat.read_box(o, [CS; 3], &mut buf);
            *out = (new.stamp(o, [CS; 3], &mut buf, fresh) > 0).then_some(buf);
        });
        for ([x, y, z], buf) in pages.into_iter().zip(bufs) {
            if let Some(buf) = buf {
                self.world.mat.write_box([x * CS, y * CS, z * CS], [CS; 3], &buf);
                self.world.mark_shown(x, y, z);
            }
        }
        drop(_t);
        let _t = crate::bodies::Tdbg::new("rs_store");
        let os = self.outskirts.as_mut().unwrap();
        let keys: Vec<_> = keys_in(&os.store.edited, lo, hi).into_iter().collect();
        let mut done: Vec<Option<Chunk>> = (0..keys.len()).map(|_| None).collect();
        let edited = &os.store.edited;
        crate::pool::par_each(&mut done, |q, out| {
            let k = keys[q];
            let mut v = edited[&k].to_vec();
            if new.stamp([k.0 * SC, k.1 * SC, k.2 * SC], [SC; 3], &mut v, fresh) > 0 {
                *out = Some(Chunk::compact(v));
            }
        });
        for (k, c) in keys.into_iter().zip(done) {
            // (`heap_boxes` has it meshed: not `saved`, which makes the building's far slices anew)
            if let Some(c) = c {
                os.store.edited.insert(k, c);
            }
        }
        drop(_t);
        let _t = crate::bodies::Tdbg::new("rs_regen");
        self.world.mat.regen_box(lo, hi);
        self.world.shade.regen_box(lo, hi);
        self.cols.region_changed(lo, hi);
        drop(_t);
        self.heap_boxes.push((lo, hi));
        // loose rubble it buries is part of it now; who stands in it is lifted onto it
        let top = |p: V3| new.top(p.x, p.z).filter(|t| p.y < *t && p.y > new.y - new.skirt - 0.5);
        let under: Vec<(u32, f32, V3, f32)> = self.bodies.iter().filter(|b| b.debris && b.scale == 1 && b.blk.is_none() && b.rad < new.r * 0.5 && top(b.pos).is_some()).map(|b| (b.id, b.volume(), b.pos, b.rad)).collect();
        for (id, vol, p, rad) in under {
            self.remove_body(id);
            // (what lay on it lies on the heap now, or falls)
            self.wake_near(p, rad + 0.5);
            self.rubble.made += vol;
            t.feed_heap(v3(new.x, new.y, new.z), vol, new.mat, true, 0, self.now);
        }
        if let Some(y) = top(self.pl.p) {
            self.pl.p.y = y + 0.02;
            self.pl.v.y = self.pl.v.y.max(0.0);
        }
    }

    /// Body `id` lies on a heap: the heap takes it. False if there is none under it.
    pub(crate) fn join_heap(&mut self, id: u32) -> bool {
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return false };
        let Some((p, rad, vol, m)) = self.body(id).map(|b| (b.pos, b.rad, b.volume(), b.main_mat())) else { return false };
        let on = (0..=(rad / VS) as i32 + 3).any(|k| {
            let c = (p - v3(0.0, k as f32 * VS, 0.0)).cell();
            t.heap_mat(c.0, c.1, c.2) != 0
        });
        if !on || !t.feed_heap(p, vol, rubble_of(m), false, 0, self.now) {
            return false;
        }
        self.rubble.made += vol;
        self.remove_body(id);
        self.wake_near(p, rad + 0.3);
        true
    }

    /// Look under a few heaps: one whose footing is gone comes down as lumps again, what is left of it.
    fn check_heaps(&mut self, t: &Terrain) {
        let n = t.heap_count();
        // whose edges hang over nothing: some looked at every tick, on every core, all of them twice a second. (One a tick
        // left a roof's mounds sticking out for 5-10 s after a storm.)
        let mut some: Vec<(Option<Heap>, usize)> = (0..EDGES.min(n)).map(|i| (t.heap_at((self.tick as usize * EDGES + i) % n), 0)).collect();
        let world = &self.world;
        crate::pool::par_each(&mut some, |_, (h, over)| *over = h.as_ref().filter(|h| h.r > 0.0).map_or(0, |h| Game::overhang(world, t, h)));
        for h in some.into_iter().filter(|e| e.1 > 2).filter_map(|e| e.0) {
            if !self.rubble.edge.contains(&h.id) {
                self.rubble.edge.push(h.id);
            }
        }
        for i in 0..CHECKS.min(n) + 1 {
            // (the last one is of those: shaped anew)
            let edges = i == CHECKS.min(n);
            if !edges {
                self.rubble.turn = (self.rubble.turn + 1) % n.max(1);
            }
            let h = if !edges {
                t.heap_at(self.rubble.turn)
            } else if self.tick % 2 == 1 && !self.rubble.edge.is_empty() {
                // (one that is gone is forgotten, one not shaped yet waits)
                let all = t.heaps();
                self.rubble.edge.retain(|id| all.iter().any(|h| h.id == *id));
                let ready = |id: &u32| all.iter().find(|h| h.id == *id && h.r > 0.0 && h.more <= h.vol * 0.02).copied();
                let at = self.rubble.edge.iter().position(|id| ready(id).is_some());
                at.and_then(|k| ready(&self.rubble.edge.remove(k)))
            } else {
                None
            };
            let Some(h) = h else { continue };
            if h.r <= 0.0 {
                continue;
            }
            let feet = [(0.0, 0.0), (0.5, 0.0), (-0.5, 0.0), (0.0, 0.5), (0.0, -0.5)];
            let held = feet.iter().filter(|(a, b)| {
                let (x, z) = (h.x + a * h.r, h.z + b * h.r);
                (0..=((h.skirt / 0.1) as i32 + 1)).any(|k| {
                    let c = v3(x, h.y - 0.03 - k as f32 * 0.1, z).cell();
                    !h.has(c.0, c.1, c.2) && solid(&self.world, t, c)
                })
            });
            if held.count() < 2 {
                self.lift_heap(t, h, V3::ZERO, 0.0);
            } else if edges && Game::overhang(&self.world, t, &h) > 2 {
                if !self.rubble.edge.contains(&h.id) {
                    self.rubble.edge.push(h.id);
                }
                // part of what it lies on is gone (or was never seen between two rays): shaped anew, and
                // drawn in further every time after that, till it fits
                self.remove_heap(t, h);
                let (mut reach, _, low) = self.reach_of(t, v3(h.x, h.y + 0.02, h.z), Heap::new_r(h.vol + h.more) * 1.8 + 1.0, None);
                if h.again {
                    reach = std::array::from_fn(|k| reach[k].max((h.reach[k] as f32 * 1.3).min(65535.0) as u16));
                }
                t.put_heap(Heap { r: 0.0, h: 0.0, vol: 0.0, more: h.vol + h.more, skirt: low, reach, again: true, ..h });
            }
        }
    }

    /// Heap `h` is gone, with its cells.
    fn remove_heap(&mut self, t: &Terrain, h: Heap) {
        use crate::store::{Chunk, SC};
        let (lo, hi) = h.cells();
        t.take_heap(h.id);
        self.wake_near(v3(h.x, h.y + h.h * 0.4, h.z), h.r + 0.5);
        // its cells in stored pages
        for [x, y, z] in self.stored_pages(lo, hi) {
            for i in 0..CS * CS * CS {
                let (a, b, c) = (x * CS + i % CS, y * CS + i / (CS * CS), z * CS + (i / CS) % CS);
                if self.world.get(a, b, c) == h.mat && h.has(a, b, c) {
                    self.world.mat[idx(a, b, c)] = 0;
                    self.world.mark_dirty(a, b, c);
                }
            }
        }
        // and in stored chunks
        let os = self.outskirts.as_mut().unwrap();
        for k in keys_in(&os.store.edited, lo, hi) {
            let mut v = os.store.edited[&k].to_vec();
            let mut any = false;
            for (i, m) in v.iter_mut().enumerate().filter(|(_, m)| **m == h.mat) {
                let i = i as i32;
                if h.has(k.0 * SC + i % SC, k.1 * SC + i / (SC * SC), k.2 * SC + (i / SC) % SC) {
                    *m = 0;
                    any = true;
                }
            }
            if any {
                os.store.edited.insert(k, Chunk::compact(v));
            }
        }
        self.cols.region_changed(lo, hi);
        self.heap_boxes.push((lo, hi));
        self.world.mat.regen_box(lo, hi);
        self.world.shade.regen_box(lo, hi);
    }

    /// Take heap `h` up and let what is still there of it fall, thrown from `from` at `speed`.
    fn lift_heap(&mut self, t: &Terrain, h: Heap, from: V3, speed: f32) {
        let (lo, hi) = h.cells();
        let (mut had, mut left) = (0, 0);
        for k in 0..125 {
            let c = [k % 5, k / 25, (k / 5) % 5];
            let q = [0, 1, 2].map(|a| lo[a] + (hi[a] - lo[a]) * (2 * c[a] + 1) / 10);
            if h.has(q[0], q[1], q[2]) {
                had += 1;
                left += (self.world.mat.has_page(idx(q[0], q[1], q[2])) && self.world.get(q[0], q[1], q[2]) == 0) as i32 ^ 1;
            }
        }
        let vol = h.vol * if had > 0 { left as f32 / had as f32 } else { 1.0 } + h.more;
        self.remove_heap(t, h);
        let p = v3(h.x, h.y + h.h * 0.4, h.z);
        let out = if speed > 0.0 { (p - from).norm() * speed + v3(0.0, speed * 0.6, 0.0) } else { V3::ZERO };
        if vol > 0.0 {
            self.drop_rubble(p, h.r * 0.4, vol, h.mat, out);
        }
    }

    /// A hole of radius `r` at `c` opened: the heaps it reaches are thrown up again.
    pub(crate) fn heaps_out(&mut self, c: V3, r: f32) {
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        for h in t.heaps().into_iter().filter(|h| v3(h.x, h.y, h.z).dist(c) < r + h.r * 0.5) {
            self.lift_heap(&t, h, c, 5.0 * r.sqrt());
        }
    }
}

/// Volume (m³) of a heap of radius `r` (the bumps and the ragged foot take about a third off the cone).
pub fn heap_vol(r: f32) -> f32 {
    std::f32::consts::FRAC_PI_3 * STEEP * r * r * r * 0.68
}
