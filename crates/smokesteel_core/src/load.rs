//! What a structure carries (ENGINE-SPEC `[load]`). Connectivity (`coarse.rs`) asks whether a part still touches the
//! ground; this asks whether what is left can bear the weight on it. Any structure of the generator (tower, house,
//! chimney, mast) is read the same way, by horizontal cross-sections: every sample of a section is a bit of support
//! with its material's strength, the weight of everything still there above rests on the section, and the stress
//! follows the classic straight-line rule (a stiff body on springs): even when the weight sits over the middle of what
//! is left, rising towards the side that lost support. Where the stress passes the strength, that part is crushed and
//! the rest takes over, a step at a time; when nothing is left that could hold, the storey goes from its most loaded
//! side to the other, and what stood on it comes down leaning that way. No rule names a building or a weapon.
//!
//! An engineer sizes a building for its own weight: a section bears what its materials do, but never less than
//! `RESERVE` nor more than `SPARE` times the load it was built for.
use std::sync::Arc;

use crate::coarse::{side, Blk, B};
use crate::game::Game;
use crate::material::material;
use crate::math::{v3, V3};
use crate::structures::{Shape, Structure};
use crate::terrain::Terrain;
use crate::world::{idx, World, VS};

/// How many times the load it was built for an undamaged section holds.
pub const RESERVE: f32 = 1.8;
/// And at most (nobody pays for more: a low house on thick walls still needs most of them).
pub const SPARE: f32 = 2.4;
/// Ticks between two steps of a failing section (the creak before it goes).
pub const STEP: u64 = 5;
/// Steps a storey takes to go, from its most loaded side to the other.
pub const STAGES: usize = 3;
/// Sections looked at in one check at most (further apart when the damage is taller).
const LAYERS: usize = 40;
/// Height bands a structure's weight is kept in at most.
const BANDS: i32 = 192;
/// Turning speed (rad/s) of what comes down, per unit of lean.
const LEAN: f32 = 0.10;
/// Fastest its middle starts sideways (m/s).
pub(crate) const LEAN_V: f32 = 2.5;
/// Samples of a structure as built looked at a tick.
const BUILT_WORK: usize = 6_000_000;
/// Structures whose weights are kept.
const KEEP: usize = 24;
/// Bands weighed again and samples judged a tick by one check.
const BANDS_PER_TICK: i32 = 16;
const JUDGE_WORK: i32 = 600_000;

/// A structure's weight, by height band: as built, and what is left of it.
struct Frame {
    s: Arc<Structure>,
    /// Sample spacing and band height (cells).
    st: i32,
    bh: i32,
    nx: i32,
    nz: i32,
    /// Weight (N), and its centre (cells from `s.lo`), as built.
    built: Vec<[f32; 3]>,
    now: Vec<[f32; 3]>,
    /// Bands weighed so far, as built (`weigh_built`).
    done: usize,
    /// And as it stands now.
    left: usize,
}

/// A structure with changes to look at: cells y `lo..hi`.
struct Check {
    s: Arc<Structure>,
    lo: i32,
    hi: i32,
    due: u64,
}

/// A check under way: how far it has come (a 600 m tower at once was 100 ms).
struct Going {
    c: Check,
    /// Weighed up to this cell height.
    at: i32,
    /// Sections judged, and the one worst off so far.
    judged: usize,
    worst: Option<Verdict>,
}

/// A storey going: its bricks, most loaded first.
struct Fall {
    bricks: Vec<[i32; 3]>,
    at: usize,
    each: usize,
    next: u64,
    lean: V3,
    /// The structure's box: bricks are asked one by one all over its storey (bigger blocks look whole there).
    foot: ([i32; 3], [i32; 3]),
}

#[derive(Default)]
pub struct Loads {
    frames: Vec<Frame>,
    checks: Vec<Check>,
    going: Option<Going>,
    falls: Vec<Fall>,
    /// Highest share of its strength used, at the last check (F3).
    pub last_use: f32,
    /// Parts crushed and storeys lost so far.
    pub crushed: usize,
    pub collapses: usize,
}

/// One sampled section: strength left at each sample (N it can bear).
fn section(f: &Frame, w: Option<(&World, &Terrain)>, y: i32, out: &mut [u8]) {
    out.fill(0);
    let (s, st) = (&f.s, f.st);
    let off = st / 2;
    for p in s.prims_in([s.lo[0], y, s.lo[2]], [s.hi[0], y + 1, s.hi[2]]) {
        // samples at lo + st·i + off
        let a = |k: usize| ((p.lo[k] - s.lo[k] - off + st - 1).div_euclid(st)).max(0);
        let e = |k: usize, n: i32| ((p.hi[k] - s.lo[k] - off + st - 1).div_euclid(st)).min(n);
        let (x0, x1, z0, z1) = (a(0), e(0, f.nx), a(2), e(2, f.nz));
        if x0 >= x1 {
            continue;
        }
        for z in z0..z1 {
            let r = (z * f.nx) as usize;
            if matches!(p.shape, Shape::Box) {
                out[r + x0 as usize..r + x1 as usize].fill(p.mat);
            } else {
                for x in x0..x1 {
                    if p.contains(s.lo[0] + x * st + off, y, s.lo[2] + z * st + off) {
                        out[r + x as usize] = p.mat;
                    }
                }
            }
        }
    }
    // what the world changed: bricks taken out, stored pages
    let Some((w, t)) = w else { return };
    let void = t.void_test();
    let by = y.div_euclid(B);
    if y < w.floor() {
        return;
    }
    for bz in s.lo[2].div_euclid(B)..=(s.hi[2] - 1).div_euclid(B) {
        for bx in s.lo[0].div_euclid(B)..=(s.hi[0] - 1).div_euclid(B) {
            let page = w.mat.page(idx(bx * B, by * B, bz * B));
            if page.is_none() && !void([bx, by, bz]) {
                continue;
            }
            let r = |k: usize, b: i32, n: i32| (((b * B - s.lo[k] - off + st - 1).div_euclid(st)).max(0), (((b + 1) * B - s.lo[k] - off + st - 1).div_euclid(st)).min(n));
            let ((x0, x1), (z0, z1)) = (r(0, bx, f.nx), r(2, bz, f.nz));
            for z in z0..z1 {
                for x in x0..x1 {
                    let (cx, cz) = (s.lo[0] + x * st + off - bx * B, s.lo[2] + z * st + off - bz * B);
                    out[(x + z * f.nx) as usize] = page.map_or(0, |p| p[(cx + B * (cz + B * (y - by * B))) as usize]);
                }
            }
        }
    }
}

/// How hard a section works under weight `w` (N) centred at (`cx`, `cz`) (m): the share of its strength used is
/// `a + b x + c z` (m from the structure's corner). `None`: nothing there, or the weight hangs outside all of it.
fn stress(sup: &[(f32, f32, f32)], w: f32, cx: f32, cz: f32) -> Option<[f32; 3]> {
    let (mut k, mut sx, mut sz) = (0.0f64, 0.0f64, 0.0f64);
    for &(x, z, s) in sup {
        k += s as f64;
        sx += (s * x) as f64;
        sz += (s * z) as f64;
    }
    if k <= 0.0 {
        return None;
    }
    let (mx, mz) = (sx / k, sz / k);
    let (mut xx, mut zz, mut xz) = (0.0f64, 0.0f64, 0.0f64);
    for &(x, z, s) in sup {
        let (dx, dz) = (x as f64 - mx, z as f64 - mz);
        xx += s as f64 * dx * dx;
        zz += s as f64 * dz * dz;
        xz += s as f64 * dx * dz;
    }
    // (slabs and joints resist a little turning by themselves: a single wall is not a knife edge)
    xx += k * 0.25;
    zz += k * 0.25;
    let (ex, ez) = (cx as f64 - mx, cz as f64 - mz);
    let e2 = ex * ex + ez * ez;
    if e2 > 0.04 && !sup.iter().any(|&(x, z, _)| (x as f64 - mx) * ex + (z as f64 - mz) * ez >= e2) {
        return None;
    }
    let det = xx * zz - xz * xz;
    let w = w as f64;
    let b = w * (ex * zz - ez * xz) / det;
    let c = w * (ez * xx - ex * xz) / det;
    Some([(w / k - b * mx - c * mz) as f32, b as f32, c as f32])
}

/// What one section says.
#[derive(Default)]
struct Verdict {
    y: i32,
    /// Highest share of its strength used.
    top: f32,
    /// Samples crushed (metres from the corner), most loaded first; all of them when nothing would be left to hold.
    fail: Vec<(f32, f32)>,
    all: bool,
    lean: V3,
}

impl Frame {
    fn new(s: Arc<Structure>) -> Frame {
        let (w, h, d) = (s.hi[0] - s.lo[0], s.hi[1] - s.lo[1], s.hi[2] - s.lo[2]);
        let st = if w.max(d) < 240 { 2 } else { 4 };
        let bh = ((h + BANDS - 1) / BANDS + B - 1).max(B) / B * B;
        let nb = ((h + bh - 1) / bh).max(1) as usize;
        Frame { s, st, bh, nx: (w + st - 1) / st, nz: (d + st - 1) / st, built: vec![[0.0; 3]; nb], now: Vec::new(), done: 0, left: 0 }
    }

    /// Weigh the next bands as built, `BUILT_WORK` samples' worth; true when all are.
    fn weigh_built(&mut self) -> bool {
        let f = &*self;
        let bh = f.bh;
        // sections a slab's thickness apart; taller bands take an odd stride, so storeys never line up with it
        let gap = if bh == B { 4 } else { (bh / 8) | 1 };
        let cost = (f.nx * f.nz * (bh / gap + 1)) as usize;
        let from = f.done;
        let mut built = vec![[0.0f32; 3]; (BUILT_WORK / cost.max(1)).max(8).min(f.built.len() - from)];
        crate::pool::par_each(&mut built, |k, out| {
            let k = from + k;
            let mut buf = vec![0u8; (f.nx * f.nz) as usize];
            let mut n = 0;
            let mut y = f.s.lo[1] + k as i32 * bh + 1;
            while y < (f.s.lo[1] + (k as i32 + 1) * bh).min(f.s.hi[1]) {
                section(&f, None, y, &mut buf);
                let m = f.mass(&buf);
                for a in 0..3 {
                    out[a] += m[a];
                }
                n += 1;
                y += gap;
            }
            let tall = (f.s.hi[1] - (f.s.lo[1] + k as i32 * bh)).min(bh) as f32 * VS;
            out.iter_mut().for_each(|v| *v *= tall / n.max(1) as f32);
        });
        let to = from + built.len();
        self.built[from..to].copy_from_slice(&built);
        self.done = to;
        if to < self.built.len() {
            return false;
        }
        self.now = self.built.clone();
        true
    }

    /// Weight per metre of height of a section (N/m) and its moments.
    fn mass(&self, buf: &[u8]) -> [f32; 3] {
        let a = (self.st as f32 * VS).powi(2) * 9.81;
        let mut o = [0.0f32; 3];
        for (i, &m) in buf.iter().enumerate() {
            if m > 1 {
                let k = a * material(m).density;
                o[0] += k;
                o[1] += k * ((i as i32 % self.nx) * self.st) as f32 * VS;
                o[2] += k * ((i as i32 / self.nx) * self.st) as f32 * VS;
            }
        }
        o
    }

    /// Weight above cell height `y`: as built or now.
    fn above(&self, y: i32, bands: &[[f32; 3]]) -> (f32, f32, f32) {
        let k = (y - self.s.lo[1]) as f32 / self.bh as f32;
        let i = k.floor().max(0.0) as usize;
        let mut o = [0.0f32; 3];
        for (j, b) in bands.iter().enumerate().skip(i) {
            let part = if j == i { 1.0 - (k - i as f32).clamp(0.0, 1.0) } else { 1.0 };
            for a in 0..3 {
                o[a] += b[a] * part;
            }
        }
        let w = o[0].max(1e-3);
        (o[0], o[1] / w, o[2] / w)
    }

    /// Weigh the bands over cells y `lo..hi` again.
    fn weigh(&mut self, w: &World, t: &Terrain, lo: i32, hi: i32) {
        let nb = self.built.len() as i32;
        let a = ((lo - self.s.lo[1]).div_euclid(self.bh)).clamp(0, nb - 1);
        let b = ((hi - self.s.lo[1]).div_euclid(self.bh)).clamp(0, nb - 1);
        let mut out = vec![[0.0f32; 3]; (b - a + 1) as usize];
        let f = &*self;
        crate::pool::par_each(&mut out, |k, o| {
            let i = a + k as i32;
            let y = (f.s.lo[1] + i * f.bh + f.bh / 2).min(f.s.hi[1] - 1);
            let mut buf = vec![0u8; (f.nx * f.nz) as usize];
            section(f, None, y, &mut buf);
            let m0 = f.mass(&buf)[0];
            section(f, Some((w, t)), y, &mut buf);
            let m = f.mass(&buf);
            let was = f.built[i as usize];
            // the share of the section still there, of the band's whole weight, at its own centre
            let share = if m0 > 0.0 { (m[0] / m0).min(1.0) } else { 1.0 };
            *o = if m[0] > 0.0 { [was[0] * share, was[0] * share * m[1] / m[0], was[0] * share * m[2] / m[0]] } else { [0.0; 3] };
        });
        for (k, o) in out.into_iter().enumerate() {
            self.now[a as usize + k] = o;
        }
    }

    /// The bits of a section that bear.
    fn supports(&self, buf: &[u8]) -> Vec<(f32, f32, f32)> {
        let a = (self.st as f32 * VS).powi(2);
        let at = |i: i32| (i * self.st) as f32 * VS;
        buf.iter().enumerate().filter_map(|(i, &m)| {
            let s = material(m).strength;
            (m > 1 && s > 0.0).then(|| (at(i as i32 % self.nx), at(i as i32 / self.nx), a * s * 1e6))
        }).collect()
    }

    /// Does the section at cell height `y` hold?
    fn judge(&self, w: &World, t: &Terrain, y: i32) -> Verdict {
        let mut v = Verdict { y, ..Default::default() };
        let mut buf = vec![0u8; (self.nx * self.nz) as usize];
        let most = |sup: &[(f32, f32, f32)], k: [f32; 3]| sup.iter().map(|s| k[0] + k[1] * s.0 + k[2] * s.1).fold(0.0f32, f32::max);
        section(self, None, y, &mut buf);
        let sup = self.supports(&buf);
        let (w0, x0, z0) = self.above(y, &self.built);
        // (nothing to judge by: a lattice thinner than the samples)
        let Some(k0) = stress(&sup, w0, x0, z0) else { return v };
        let u0 = most(&sup, k0).max(1e-6);
        let design = 1.0f32.clamp(RESERVE * u0, SPARE * u0);
        section(self, Some((w, t)), y, &mut buf);
        let mut sup = self.supports(&buf);
        let (w1, x1, z1) = self.above(y, &self.now);
        if w1 < 1000.0 {
            return v;
        }
        let mut first = true;
        for _ in 0..24 {
            let Some(k) = stress(&sup, w1, x1, z1) else {
                v.all = true;
                v.top = v.top.max(design);
                if v.lean == V3::ZERO && !sup.is_empty() {
                    // it goes over the edge of what is left, towards its weight
                    let n = sup.len() as f32;
                    let (mx, mz) = sup.iter().fold((0.0, 0.0), |a, s| (a.0 + s.0 / n, a.1 + s.1 / n));
                    v.lean = v3(x1 - mx, 0.0, z1 - mz).norm();
                }
                break;
            };
            let u = |s: &(f32, f32, f32)| (k[0] + k[1] * s.0 + k[2] * s.1) / design;
            let top = most(&sup, k) / design;
            if first {
                v.top = top;
                first = false;
            }
            if top <= 1.0 {
                break;
            }
            let g = v3(k[1], 0.0, k[2]) * (1.0 / design);
            v.lean = g * (self.nx.max(self.nz) as f32 * self.st as f32 * VS);
            let mut gone: Vec<(f32, f32, f32)> = sup.iter().filter(|s| u(s) > 1.0).map(|s| (u(s), s.0, s.1)).collect();
            gone.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)).then(a.2.total_cmp(&b.2)));
            v.fail.extend(gone.into_iter().map(|g| (g.1, g.2)));
            sup.retain(|s| u(s) <= 1.0);
        }
        if v.all {
            v.fail.extend(sup.iter().map(|s| (s.0, s.1)));
        }
        v
    }
}

impl Loads {
    /// Cells `lo..=hi` changed: the structures there are looked at again.
    pub(crate) fn note(&mut self, t: &Terrain, lo: [i32; 3], hi: [i32; 3], due: u64) {
        for s in t.structures.overlapping(lo, [hi[0] + 1, hi[1] + 1, hi[2] + 1]) {
            let (a, b) = (lo[1].max(s.lo[1]), hi[1].min(s.hi[1] - 1));
            match self.checks.iter_mut().find(|c| Arc::ptr_eq(&c.s, &s)) {
                Some(c) => {
                    c.lo = c.lo.min(a);
                    c.hi = c.hi.max(b);
                }
                None => self.checks.push(Check { s, lo: a, hi: b, due }),
            }
        }
    }
    /// Is a storey going?
    pub(crate) fn falling(&self) -> bool {
        !self.falls.is_empty()
    }
    pub fn busy(&self) -> bool {
        !self.checks.is_empty() || self.going.is_some() || !self.falls.is_empty()
    }
}

impl Game {
    /// Note a change for the load check (big worlds; elsewhere nothing carries by numbers).
    pub(crate) fn note_load(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        if let Some(o) = self.outskirts.as_ref() {
            self.loads.note(&o.store.terrain, lo, hi, self.tick + 2);
        }
    }

    /// One tick of load: a storey that is going loses its next part, or one structure is looked at.
    pub(crate) fn step_load(&mut self) {
        if !self.loads.busy() {
            return;
        }
        let _t = crate::bodies::Tdbg::new("load");
        let tick = self.tick;
        if let Some(i) = self.loads.falls.iter().position(|f| f.next <= tick) {
            let f = &mut self.loads.falls[i];
            let end = (f.at + f.each).min(f.bricks.len());
            let part = f.bricks[f.at..end].to_vec();
            let (lean, foot) = (f.lean, f.foot);
            f.at = end;
            f.next = tick + STEP;
            let done = end >= f.bricks.len();
            // (all its stages: a corner that stood on the first one alone was never asked about)
            let storey = if done { self.loads.falls.swap_remove(i).bricks } else { Vec::new() };
            self.crush(part, lean, foot, done, &storey);
            return;
        }
        // (one already weighed first: with more than `KEEP` waiting, each weighing threw out the last one's before it was
        // judged, and none ever was)
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        if let Some(g) = self.loads.going.take() {
            return self.go_on(&t, g);
        }
        let l = &self.loads;
        let ready = |c: &Check| l.frames.iter().any(|f| Arc::ptr_eq(&f.s, &c.s));
        let Some(i) = l.checks.iter().position(|c| c.due <= tick && ready(c)).or_else(|| l.checks.iter().position(|c| c.due <= tick)) else { return };
        let c = self.loads.checks.remove(i);
        let fi = match self.loads.frames.iter().position(|f| Arc::ptr_eq(&f.s, &c.s)) {
            Some(i) => i,
            None => {
                if self.loads.frames.len() >= KEEP {
                    self.loads.frames.remove(0);
                }
                self.loads.frames.push(Frame::new(c.s.clone()));
                self.loads.frames.len() - 1
            }
        };
        if self.loads.frames[fi].done < self.loads.frames[fi].built.len() {
            // (weighing a whole tower is ticks of work of its own: judged after)
            let f = &mut self.loads.frames[fi];
            if f.weigh_built() {
                f.left = 0;
            }
            self.loads.checks.push(Check { due: tick + 1, ..c });
            return;
        }
        let f = &mut self.loads.frames[fi];
        if f.left < f.built.len() {
            // then what is left of it, some bands a tick
            let n = ((BUILT_WORK / 6) / (f.nx * f.nz).max(1) as usize).clamp(8, 64);
            let y = |b: usize| f.s.lo[1] + b as i32 * f.bh + 1;
            let (lo, hi) = (y(f.left), y((f.left + n).min(f.built.len()) - 1));
            f.weigh(&self.world, &t, lo, hi);
            f.left += n;
            self.loads.checks.push(Check { due: tick + 1, ..c });
            return;
        }
        let at = c.lo;
        self.go_on(&t, Going { c, at, judged: 0, worst: None });
    }

    /// Carry a check on by a tick's work (all of it, unless the change reaches up a tall building).
    fn go_on(&mut self, t: &Arc<Terrain>, mut g: Going) {
        let Some(fi) = self.loads.frames.iter().position(|f| Arc::ptr_eq(&f.s, &g.c.s)) else { return };
        let f = &mut self.loads.frames[fi];
        if g.at <= g.c.hi {
            let _t = crate::bodies::Tdbg::new("ld_weigh");
            let to = (g.at + BANDS_PER_TICK * f.bh).min(g.c.hi);
            f.weigh(&self.world, t, g.at, to);
            let long = to < g.c.hi || g.at > g.c.lo;
            g.at = to + 1;
            if long {
                self.loads.going = Some(g);
                return;
            }
        }
        let c = &g.c;
        // sections through the change, on every core; the one worst off gives way first
        let f = &self.loads.frames[fi];
        let gap = ((c.hi - c.lo) / LAYERS as i32).max(6);
        let ys: Vec<i32> = (0..).map(|k| c.lo + 1 + k * gap).take_while(|&y| y <= c.hi.max(c.lo + 1)).take(LAYERS + 1).filter(|&y| y > crate::world::Y_MIN && y < f.s.hi[1]).collect();
        let tj = crate::bodies::Tdbg::new("ld_judge");
        let ys = &ys[g.judged.min(ys.len())..];
        let n = ((JUDGE_WORK / (f.nx * f.nz).max(1)) as usize).max(4).min(ys.len());
        let more = n < ys.len();
        let ys = &ys[..n];
        let mut vs: Vec<Verdict> = ys.iter().map(|_| Verdict::default()).collect();
        let (w, tr) = (&self.world, &**t);
        crate::pool::par_each(&mut vs, |k, v| *v = f.judge(w, tr, ys[k]));
        drop(tj);
        let worst = g.worst.take().into_iter().chain(vs).max_by(|a, b| (a.all, a.top).partial_cmp(&(b.all, b.top)).unwrap_or(std::cmp::Ordering::Equal));
        if more {
            g.judged += n;
            g.worst = worst;
            self.loads.going = Some(g);
            return;
        }
        let Some(v) = worst else { return };
        self.loads.last_use = v.top;
        if std::env::var_os("SMOKESTEEL_TDBG").is_some() {
            println!("LOAD {} y {}..{}: worst at {} uses {:.2} of its strength, {} samples fail, all {}", c.s.kind, c.lo, c.hi, v.y, v.top, v.fail.len(), v.all);
        }
        if v.fail.is_empty() && !v.all {
            return;
        }
        let (s, by) = (c.s.clone(), v.y.div_euclid(B));
        let mut seen = std::collections::HashSet::new();
        let mut bricks: Vec<[i32; 3]> = v
            .fail
            .iter()
            .map(|p| [((p.0 / VS) as i32 + s.lo[0]).div_euclid(B), by, ((p.1 / VS) as i32 + s.lo[2]).div_euclid(B)])
            .filter(|b| seen.insert(*b))
            .collect();
        if v.all {
            // whatever else hangs in that storey (partitions, glass) goes with it
            let mut rest = Vec::new();
            for bz in s.lo[2].div_euclid(B)..=(s.hi[2] - 1).div_euclid(B) {
                for bx in s.lo[0].div_euclid(B)..=(s.hi[0] - 1).div_euclid(B) {
                    if seen.insert([bx, by, bz]) {
                        rest.push([bx, by, bz]);
                    }
                }
            }
            // (already gone, and only waiting to break off: nothing more to take)
            let coarse = &mut self.coarse;
            let world = &self.world;
            let all: Vec<Blk> = bricks.iter().chain(&rest).map(|b| (0, *b)).collect();
            let mut on = coarse.solids(world, t, &all).into_iter();
            bricks.retain(|_| on.next().unwrap());
            rest.retain(|_| on.next().unwrap());
            let n = bricks.len() + rest.len();
            if n == 0 {
                return;
            }
            // (the rest spread among them, so the last stage takes the last of both)
            let at = bricks.len() * 2 / 3;
            bricks.splice(at..at, rest);
            self.loads.collapses += 1;
            self.loads.falls.push(Fall { bricks, at: 0, each: n.div_ceil(STAGES), next: self.tick, lean: v.lean, foot: (s.lo, s.hi) });
        } else if self.chain_open() {
            // (past the deadline of a collapse what still bears stays: it crumbled on a few bricks a tick for ever)
            self.loads.crushed += bricks.len();
            self.crush(bricks, v.lean, (s.lo, s.hi), true, &[]);
        }
    }

    /// Crush bricks of a storey: they burst into dust and grit, and (`last`: a storey still going has parts left that
    /// hold) what they alone held breaks off leaning `lean`.
    fn crush(&mut self, bricks: Vec<[i32; 3]>, lean: V3, foot: ([i32; 3], [i32; 3]), last: bool, storey: &[[i32; 3]]) {
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        let _t = crate::bodies::Tdbg::new("ld_crush");
        let bricks: Vec<Blk> = bricks.into_iter().map(|b| (0, b)).collect();
        self.coarse.refresh(&self.world, &t);
        let on = self.coarse.solids(&self.world, &t, &bricks);
        let bricks: Vec<Blk> = bricks.into_iter().zip(on).filter(|e| e.1).map(|e| e.0).collect();
        // (the last of a storey already gone some other way: what stood on it is still to be asked about)
        if bricks.is_empty() && storey.is_empty() {
            return;
        }
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for b in bricks.iter().map(|b| &b.1).chain(storey) {
            for a in 0..3 {
                lo[a] = lo[a].min(b[a] * B);
                hi[a] = hi[a].max(b[a] * B + B);
            }
        }
        let n = side(0) * B;
        let every = bricks.len().div_ceil(14).max(1);
        for b in bricks.iter().step_by(every) {
            let c = v3((b.1[0] * n + n / 2) as f32, (b.1[1] * n + n / 2) as f32, (b.1[2] * n + n / 2) as f32) * VS;
            let m = self.world.get(b.1[0] * n + n / 2, b.1[1] * n + n / 2, b.1[2] * n + n / 2);
            let m = if m == 0 { crate::material::id::CONCRETE } else { m };
            let out = v3(c.x - (lo[0] + hi[0]) as f32 * 0.5 * VS, 0.3, c.z - (lo[2] + hi[2]) as f32 * 0.5 * VS).norm();
            self.fx.feedback(crate::feedback::Act::Break, m, c, out, 3.0);
        }
        let parts = self.weigh_blocks(&t, &bricks);
        self.take_blocks(&t, &bricks, lo, hi, last.then_some(foot), storey, lean * LEAN);
        let c = v3((lo[0] + hi[0]) as f32, (lo[1] + hi[1]) as f32, (lo[2] + hi[2]) as f32) * (0.5 * VS);
        self.spill_parts(parts, c, 3.0);
    }
}
