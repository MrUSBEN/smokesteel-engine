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
/// Most lumps one break makes, and the least a lump holds (m³): less waits near where it broke for more.
const PER_BREAK: usize = 24;
const LEAST: f32 = 0.6;
/// Solid share of a coarse piece's cells: the rest is rooms.
pub const SHARE: f32 = 0.1;
/// Loose rubble takes more room than what it was.
const BULK: f32 = 1.3;
/// A heap's height against its radius, its widest radius (m), seconds nothing must land on it before it turns solid (each
/// time its cells are written, meshed and lit anew), and the most it waits for that.
const STEEP: f32 = 0.6;
const WIDEST: f32 = 12.0;
const STILL_S: f32 = 0.8;
const GROW_S: f32 = 5.0;
/// Debris smaller than this (m) lying on a heap becomes part of it instead of settling into the world as an edit.
pub const JOINS_M: f32 = 0.8;
/// A heap this wide (radius, m) is full: what lands on it rolls down to its foot, at most `ROLLS` heaps in a row.
const FULL_M: f32 = 45.0;
const ROLLS: u8 = 8;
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
        let k = profile(u, w, self.id % SHAPES);
        (k > 0.0).then(|| self.y + self.h * k)
    }
    /// The heap as it looks now, with what has landed since it was last shaped.
    pub fn grown(&self) -> Heap {
        let r = Heap::new_r(self.vol + self.more).max(self.r);
        Heap { r, h: r * STEEP, ..*self }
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
    /// Rubble made so far (m³), for the books: all of it is in the air, in heaps or waiting as crumbs.
    pub made: f32,
}

impl Rubble {
    pub fn waiting(&self) -> f32 {
        self.crumbs.values().map(|c| c.1).sum()
    }
}

/// Is global cell (x, y, z) solid, without making a page for it?
fn solid(w: &World, t: &Terrain, c: (i32, i32, i32)) -> bool {
    let (x, y, z) = c;
    if y < w.floor() {
        return true;
    }
    if w.mat.has_page(idx(x, y, z)) { w.get(x, y, z) != 0 } else { t.cell(x, y, z) != 0 }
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
            return self.add_lump(Lump { p, v, vol, mat, hops: 0, age: 0.0, seed: 0 });
        }
        let n = ((vol / 3.0).powf(0.6).ceil() as usize).clamp(1, PER_BREAK);
        for _ in 0..n {
            let g = &mut self.fx.rng;
            let o = v3(g.r(1.0), g.r(0.6), g.r(1.0)) * r;
            let s = v3(g.r(1.0), g.f() * 0.5, g.r(1.0)) * (1.0 + r.sqrt());
            self.add_lump(Lump { p: p + o, v: v + s, vol: vol / n as f32, mat, hops: 0, age: 0.0, seed: 0 });
        }
    }

    fn add_lump(&mut self, mut l: Lump) {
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
            for k in 0..each as i32 {
                let h = |j: i32| (hash(k, i as i32 * 3 + j, 911) * n[j as usize] as f32) as i32;
                let (px, py, pz) = (a[0] + h(0), a[1] + h(1), a[2] + h(2));
                let m = t.structures.cell(px, py, pz).unwrap_or(0);
                if m != 0 && !crate::edit::natural(m) && t.cell(px, py, pz) != 0 {
                    out.push((v3(px as f32, py as f32, pz as f32) * VS, vol, m));
                }
            }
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
        let mut lumps = std::mem::take(&mut self.rubble.lumps);
        for l in &lumps {
            if self.fx.rng.f() < dt * 8.0 {
                self.fx.dust(l.p, crate::fx::mat_rgb(l.mat), 1, l.r(), 0.5);
            }
        }
        let mut landed = Vec::new();
        lumps.retain_mut(|l| {
            l.age += dt;
            l.v.y -= 9.81 * dt;
            l.v = l.v * (1.0 - 0.08 * dt);
            let step = l.v * dt;
            // (a floor is thicker than that)
            let n = (step.len() / 0.15).ceil().clamp(1.0, 24.0) as i32;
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
                    landed.push(*l);
                    return false;
                }
                l.p = q;
            }
            true
        });
        // (what landing pushed over an edge is in the list already)
        lumps.append(&mut self.rubble.lumps);
        self.rubble.lumps = lumps;
        for l in landed {
            self.land_lump(&t, l);
        }
        {
            let _t = crate::bodies::Tdbg::new("rubble_shape");
            self.shape_heaps(&t);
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
        if let Some(h) = t.full_heap(p, FULL_M).filter(|_| !full && l.hops < ROLLS) {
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
        let (room, open, drop) = self.room(t, p);
        let hold = if l.hops >= HOPS && !drop || open.is_none() { f32::MAX } else { heap_vol(room) };
        let (vol, over) = if l.vol > hold { (hold, l.vol - hold) } else { (l.vol, 0.0) };
        if let (true, Some(open)) = (over > 0.0, open) {
            self.run_on(p, open, room, over, l.mat, l.hops);
        }
        self.rubble.next += 1;
        t.put_heap(Heap { id: self.rubble.next, x: p.x, y: p.y, z: p.z, r: 0.0, h: 0.0, skirt: 0.0, mat: l.mat, vol: 0.0, more: vol, at: self.now, fed: self.now, hops: l.hops });
    }

    /// `vol` m³ more than a surface of `room` m holds runs over its edge towards `open`.
    fn run_on(&mut self, p: V3, open: V3, room: f32, vol: f32, mat: u8, hops: u8) {
        let q = p + open * (room + 0.4) + v3(0.0, 0.5 + room * 0.2, 0.0);
        self.add_lump(Lump { p: q, v: open * 2.5 + v3(0.0, 1.0, 0.0), vol, mat, hops: hops.saturating_add(1), age: 0.0, seed: 0 });
    }

    /// How far (m) the surface at `p` carries a heap on every side, and the way it ends first (over an edge before
    /// against a wall), and whether it drops off steeply there (what runs over cannot come back).
    fn room(&self, t: &Terrain, p: V3) -> (f32, Option<V3>, bool) {
        let s = |q: V3| solid(&self.world, t, q.cell());
        let mut best = (WIDEST, None, false);
        let mut edge = f32::MAX;
        for k in 0..8 {
            let (sn, cs) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            let d = v3(cs, 0.0, sn);
            let mut at = 0.4;
            while at < best.0.max(4.0).min(WIDEST) {
                let q = p + d * at;
                let slope = 0.35 * at;
                let wall = s(q + v3(0.0, 0.7 + slope, 0.0));
                let held = wall || (0..).map(|i| 0.4 + slope - i as f32 * 0.2).take_while(|h| *h > -0.5 - slope).any(|h| s(q + v3(0.0, h, 0.0)));
                if wall || !held {
                    if at < best.0 {
                        best.0 = at;
                    }
                    if !held && at < edge {
                        edge = at;
                        best.1 = Some(d);
                        let q = p + d * (at + 0.6);
                        best.2 = (0..20).all(|i| !s(q + v3(0.0, 0.4 - i as f32 * 0.2, 0.0)));
                    }
                    break;
                }
                at += if at < 2.0 { 0.4 } else { 0.8 };
            }
        }
        best.0 = best.0.max(0.6);
        best
    }

    /// Give heaps their size for what has landed on them, a few a tick.
    fn shape_heaps(&mut self, t: &Terrain) {
        let now = self.now;
        for old in t.growing(now - STILL_S, now - GROW_S, WRITES) {
            let mut h = old;
            let all = h.vol + h.more;
            let p = v3(h.x, h.y, h.z);
            let (room, open, drop) = self.room(t, p + v3(0.0, 0.05, 0.0));
            // (over the heaps there may be, one holds whatever comes)
            let hold = heap_vol(room).max(h.vol);
            h.vol = all;
            if let Some(open) = open.filter(|_| all > hold * 1.02 && (h.hops < HOPS || drop)) {
                self.run_on(p, open, room, all - hold, h.mat, h.hops);
                h.vol = hold;
            }
            h.more = 0.0;
            h.at = now;
            let r = Heap::new_r(h.vol);
            h.r = r;
            h.h = r * STEEP;
            // the foot reaches down as far as the ground falls away under it
            let mut low = 0.0f32;
            for k in 0..8 {
                let (sn, cs) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                for d in [r * 0.5, r * 0.9] {
                    let mut g = 0.0;
                    while g < 0.35 * d + 0.5 && !solid(&self.world, t, v3(p.x + cs * d, p.y - g - 0.03, p.z + sn * d).cell()) {
                        g += 0.1;
                    }
                    if g < 0.35 * d + 0.5 {
                        low = low.max(g);
                    }
                }
            }
            h.skirt = (low + 0.1).max(old.skirt);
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
        // stored pages hold their own cells: the new ones are filled in (not what was dug out of the old heap)
        let fresh = |x: i32, y: i32, z: i32| !old.is_some_and(|o| o.r > 0.0 && o.has(x, y, z));
        let mut buf = vec![0u8; (CS * CS * CS) as usize];
        for [x, y, z] in self.stored_pages(lo, hi) {
            let o = [x * CS, y * CS, z * CS];
            self.world.mat.read_box(o, [CS; 3], &mut buf);
            if new.stamp(o, [CS; 3], &mut buf, fresh) > 0 {
                self.world.mat.write_box(o, [CS; 3], &buf);
                self.world.mark_shown(x, y, z);
            }
        }
        let os = self.outskirts.as_mut().unwrap();
        for k in keys_in(&os.store.edited, lo, hi) {
            let mut v = os.store.edited[&k].to_vec();
            if new.stamp([k.0 * SC, k.1 * SC, k.2 * SC], [SC; 3], &mut v, fresh) > 0 {
                // (`heap_boxes` has it meshed: not `saved`, which makes the building's far slices anew)
                os.store.edited.insert(k, Chunk::compact(v));
            }
        }
        self.world.mat.regen_box(lo, hi);
        self.world.shade.regen_box(lo, hi);
        self.cols.region_changed(lo, hi);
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
        for _ in 0..CHECKS.min(n) {
            self.rubble.turn = (self.rubble.turn + 1) % n.max(1);
            let Some(h) = t.heap_at(self.rubble.turn) else { continue };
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
