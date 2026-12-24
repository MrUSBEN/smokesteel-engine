//! Everything ends (ENGINE-SPEC `[ends]`): each process that costs time while it runs has a deadline and a state it ends
//! in. Past the deadline it is brought there in one step, never frozen halfway: mass is kept, and what lies there touches
//! what it lies on. `Game::unfinished` counts whatever is past its deadline or hangs; QA expects none after an event.

use std::collections::BinaryHeap;

use crate::bodies::Tdbg;
use crate::coarse::FxMap;
use crate::game::Game;
use crate::math::{v3, V3};
use crate::rubble::Lump;
use crate::world::VS;

/// A process, the seconds it may take, and what it ends as.
pub struct End {
    pub name: &'static str,
    pub secs: f32,
    pub ends: &'static str,
}
pub const PIECE: usize = 0;
pub const CHAIN: usize = 1;
pub const LUMP: usize = 2;
pub const HEAP: usize = 3;
pub const FIRE: usize = 4;
pub const GAS: usize = 5;
pub const FLOW: usize = 6;
pub const HEAT: usize = 7;
/// (`FIRE` to `HEAT` hold in the big world only: the test room's demos keep their sealed gas and slow melts.)
pub const ENDS: [End; 8] = [
    End { name: "piece on the ground", secs: 3.0, ends: "lies on what is under it, or is rubble" },
    // (a kilometre of tower takes 14 s to fall)
    End { name: "collapse", secs: 14.0, ends: "landings break no more buildings, what still falls lands as rubble" },
    End { name: "rubble in the air", secs: 20.0, ends: "lies on a mound" },
    End { name: "mound", secs: 7.0, ends: "solid, inside its surface" },
    // (each place burns 10 to 20 s by how hard it burns: `fireclock`)
    End { name: "fire", secs: crate::fireclock::LIFE_MAX, ends: "burnt out, charred, nothing hot left" },
    End { name: "smoke and gas after its source", secs: 20.0, ends: "gone, unless shut in a room" },
    End { name: "flowing water or lava after its source", secs: 15.0, ends: "level and at rest, or set" },
    End { name: "heat after its source", secs: 30.0, ends: "world temperature" },
];

/// Coarse pieces (`Body::scale` > 1) that move, and that lie about, at once: past it the ones that show least are
/// rubble. (Each costs what a house full of small ones does; past two dozen nobody can tell them apart.)
pub const BIG_LIVE: usize = 24;
pub const BIG_REST: usize = 32;
/// Most turned to rubble a tick, and lumps one makes.
const BIG_PER_TICK: usize = 24;
/// Big pieces seated a tick: each looks under all its columns.
const SEAT_PER_TICK: usize = 1;
const BIG_LUMPS: f32 = 5.0;
/// No big piece falling and no storey going for this long (s): the collapse is over.
const CHAIN_QUIET: f32 = 3.0;
/// Slower than this (m/s) a piece that touches something is on the ground, faster it still tumbles.
const DOWN_V: f32 = 3.0;
/// A big piece is seated so deep that this share of its underside touches, at most `SEAT_CELLS` of its cells deep.
const SEAT_SHARE: f32 = 0.25;
const SEAT_CELLS: f32 = 1.0;

/// Last share of heat's time over which it is drawn to the world temperature, and what is left of it each pass.
const HEAT_EASE: f32 = 0.3;
const HEAT_KEEP: f32 = 0.45;
/// Warm cells looked at a pass, and cells that thaw (ice in the warm).
const HEAT_LOOKED: usize = 10_000;
const THAW_PER_PASS: usize = 400;
/// The same for ice whose water goes straight into the columns.
const THAW_TO_COLS: usize = 1_000;
/// The same for loose ice (a floe of 3 m³ within its last `HEAT_EASE`).
const THAW_PIECES: usize = 2_000;
/// Liquid farther than this (K) off the world temperature heats what it touches; nearer it is only lukewarm.
const HOT_K: f32 = crate::thermal::AFTER_K;
/// A big fire's cells get their turn within this (s) past the deadline.
const HEAT_GRACE: f32 = 4.0;
/// The warm cells' pass comes in this many turns each `FAR_HEAT_EVERY` thermal ticks.
pub(crate) const HEAT_TURNS: u32 = 4;

/// Since when things are left to themselves.
#[derive(Default)]
pub struct Clocks {
    /// Heat by 2 m zone (`fireclock::key`): when a source last worked there, and when the zone was last asked for.
    zones: FxMap<(i32, i32, i32), (f32, f32)>,
    /// Heat of loose pieces, by id: when they were last heated.
    bodies: FxMap<u32, f32>,
    /// Burning pieces, by id: since when.
    fires: FxMap<u32, f32>,
}

impl Clocks {
    fn feed(&mut self, p: V3, t: f32) {
        let z = self.zones.entry(crate::fireclock::key(p)).or_insert((t, t));
        z.0 = z.0.max(t);
    }
    fn feed_around(&mut self, p: V3, t: f32) {
        let m = crate::fireclock::ZONE_M;
        for (x, y, z) in (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| (x, y, z)))) {
            self.feed(p + v3(x as f32, y as f32, z as f32) * m, t);
        }
    }
    /// When a source last worked at `p`, or beside it: heat creeps on from there for as long as it is fed. (Asked for
    /// where there is heat, so this goes as far as the heat does.)
    fn since(&mut self, p: V3, now: f32) -> f32 {
        let k = crate::fireclock::key(p);
        let own = self.zones.get(&k).copied();
        if let Some(z) = own.filter(|z| z.1 == now) {
            return z.0;
        }
        let mut t = own.map_or(f32::MIN, |z| z.0);
        for (x, y, z) in (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| (x, y, z)))) {
            t = t.max(self.zones.get(&(k.0 + x, k.1 + y, k.2 + z)).map_or(f32::MIN, |z| z.0));
        }
        let t = if t == f32::MIN { now } else { t };
        self.zones.insert(k, (t, now));
        t
    }
}

/// Where liquid comes to rest: columns of ground, each with neighbours it can run to over a pass, filled from the top
/// down. Water over a pass falls to the pool below, a pool that reaches its neighbour's level joins it; what is left is
/// level pools with the volume there was. Works in shares (`run`), so a big flood never costs a tick.
#[derive(Default)]
pub struct Still {
    pub bed: Vec<f64>,
    pub area: Vec<f64>,
    /// Never full: open water, or ground not known yet (its level is its `bed`), and what ran into it (m³).
    pub sink: Vec<bool>,
    pub took: Vec<f64>,
    /// Neighbours of node `i`: `nb[at[i]..at[i + 1]]` (node, height of the pass).
    at: Vec<u32>,
    nb: Vec<(u32, f64)>,
    pool: Vec<u32>,
    pools: Vec<Pool>,
    queue: BinaryHeap<(Ord64, u32)>,
    /// Steps it may still take in all (a guard: it gives up level rather than time).
    left: usize,
}

#[derive(Default)]
struct Pool {
    vol: f64,
    area: f64,
    /// Sum of area × bed, and the highest bed.
    ab: f64,
    top: f64,
    of: Vec<u32>,
    /// Ways out, lowest first: (pass, from, to).
    out: BinaryHeap<std::cmp::Reverse<(Ord64, u32, u32)>>,
}
impl Pool {
    fn level(&self) -> f64 {
        (self.vol + self.ab) / self.area.max(1e-9)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Ord64(f64);
impl Eq for Ord64 {}
impl PartialOrd for Ord64 {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Ord64 {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// Over dry ground a pool's edge stands this high (m) before it runs on: a puddle ends somewhere.
pub const EDGE: f64 = 0.05;
/// Pools this near in level (m) are level.
const LEVEL: f64 = 1e-3;
const NONE: u32 = u32::MAX;

impl Still {
    /// Nodes are in `bed`, `area`, `sink`; `vol` is what lies on each (m³), `edges` who touches whom over which pass.
    pub fn start(&mut self, vol: &[f64], edges: &[(u32, u32, f64)]) {
        let n = self.bed.len();
        self.took = vec![0.0; n];
        self.pool = vec![NONE; n];
        self.left = 200_000 + 60 * n;
        let mut at = vec![0u32; n + 1];
        for e in edges {
            at[e.0 as usize + 1] += 1;
            at[e.1 as usize + 1] += 1;
        }
        for i in 0..n {
            at[i + 1] += at[i];
        }
        let mut next = at.clone();
        self.nb = vec![(0, 0.0); edges.len() * 2];
        for &(a, b, p) in edges {
            for (a, b) in [(a, b), (b, a)] {
                self.nb[next[a as usize] as usize] = (b, p);
                next[a as usize] += 1;
            }
        }
        self.at = at;
        for i in 0..n {
            if self.sink[i] {
                self.took[i] = vol[i];
            } else if vol[i] > 0.0 {
                self.pour(i as u32, vol[i]);
            }
        }
    }

    fn ways(&self, i: u32) -> std::ops::Range<usize> {
        self.at[i as usize] as usize..self.at[i as usize + 1] as usize
    }

    /// `vol` onto node `i`: into its pool, or a new one.
    fn pour(&mut self, i: u32, vol: f64) {
        let mut p = self.pool[i as usize];
        if p == NONE {
            p = self.pools.len() as u32;
            self.pools.push(Pool { top: f64::MIN, ..Default::default() });
            self.join(p, i);
        }
        self.pools[p as usize].vol += vol;
        self.queue.push((Ord64(self.pools[p as usize].level()), p));
    }

    /// Node `i`, dry until now, becomes part of pool `p`.
    fn join(&mut self, p: u32, i: u32) {
        self.pool[i as usize] = p;
        let (a, b) = (self.area[i as usize], self.bed[i as usize]);
        let r = self.ways(i);
        let q = &mut self.pools[p as usize];
        q.area += a;
        q.ab += a * b;
        q.top = q.top.max(b);
        q.of.push(i);
        q.out.extend(self.nb[r].iter().map(|&(j, pass)| std::cmp::Reverse((Ord64(pass), i, j))));
    }

    /// Nodes of pool `p` whose ground is at `y` or above fall dry.
    fn dry(&mut self, p: u32, y: f64) {
        if self.pools[p as usize].top < y {
            return;
        }
        let of = std::mem::take(&mut self.pools[p as usize].of);
        let (stay, go): (Vec<u32>, Vec<u32>) = of.into_iter().partition(|&i| self.bed[i as usize] < y);
        self.left = self.left.saturating_sub(stay.len() / 8);
        for &i in &go {
            self.pool[i as usize] = NONE;
        }
        for &i in &go {
            for e in self.ways(i) {
                let (j, pass) = self.nb[e];
                if self.pool[j as usize] == p {
                    self.pools[p as usize].out.push(std::cmp::Reverse((Ord64(pass), j, i)));
                }
            }
        }
        let q = &mut self.pools[p as usize];
        (q.area, q.ab, q.top) = stay.iter().fold((0.0, 0.0, f64::MIN), |s, &i| {
            let (a, b) = (self.area[i as usize], self.bed[i as usize]);
            (s.0 + a, s.1 + a * b, s.2.max(b))
        });
        q.of = stay;
    }

    /// Pool `p` runs down to level `y`: returns what left it.
    fn drain(&mut self, p: u32, y: f64) -> f64 {
        self.dry(p, y);
        let q = &mut self.pools[p as usize];
        let keep = (q.area * y - q.ab).clamp(0.0, q.vol);
        let out = q.vol - keep;
        q.vol = keep;
        out
    }

    /// Up to `work` steps; true once all of it lies still.
    pub fn run(&mut self, work: &mut usize) -> bool {
        while let Some((l, p)) = self.queue.pop() {
            let q = &self.pools[p as usize];
            // (an old entry: it has changed since, and is in the queue again)
            if q.of.is_empty() || (q.level() - l.0).abs() > 1e-9 {
                continue;
            }
            if self.left == 0 {
                return true;
            }
            let mut held = Vec::new();
            let was = l.0;
            loop {
                let l = self.pools[p as usize].level();
                if *work == 0 || self.pools[p as usize].of.is_empty() {
                    break;
                }
                let Some(&std::cmp::Reverse((pass, i, j))) = self.pools[p as usize].out.peek() else { break };
                if pass.0 >= l - 1e-4 {
                    break;
                }
                self.pools[p as usize].out.pop();
                *work -= 1;
                self.left = self.left.saturating_sub(1);
                if self.left == 0 {
                    break;
                }
                let o = self.pool[j as usize];
                if o == p || self.pool[i as usize] != p {
                    continue;
                }
                let pass = pass.0;
                let way = std::cmp::Reverse((Ord64(pass), i, j));
                let there = if o != NONE { self.pools[o as usize].level() } else { self.bed[j as usize] };
                if self.sink[j as usize] {
                    if l - there > LEVEL {
                        self.took[j as usize] += self.drain(p, pass.max(there));
                    }
                    held.push(way);
                } else if there >= pass - 1e-4 {
                    // the water of both stands over the pass, or would run out over flat ground
                    if l - there <= if o == NONE { EDGE } else { LEVEL } {
                        held.push(way);
                        continue;
                    }
                    if o == NONE {
                        self.join(p, j);
                    } else {
                        // (the shorter list moves)
                        let mut b = std::mem::take(&mut self.pools[o as usize]);
                        let a = &mut self.pools[p as usize];
                        if b.of.len() > a.of.len() {
                            std::mem::swap(a, &mut b);
                            for &i in &a.of {
                                self.pool[i as usize] = p;
                            }
                        } else {
                            for &i in &b.of {
                                self.pool[i as usize] = p;
                            }
                        }
                        a.vol += b.vol;
                        a.area += b.area;
                        a.ab += b.ab;
                        a.top = a.top.max(b.top);
                        a.of.append(&mut b.of);
                        a.out.append(&mut b.out);
                    }
                    // the level went down: ground that stands out of it now is dry
                    loop {
                        let q = &self.pools[p as usize];
                        if q.top < q.level() || q.of.len() < 2 {
                            break;
                        }
                        let y = q.level();
                        self.dry(p, y);
                    }
                } else if l - there > EDGE {
                    // it falls to what lies below
                    let v = self.drain(p, pass);
                    if v > 0.0 {
                        self.pour(j, v);
                    }
                    held.push(way);
                } else {
                    held.push(way);
                }
            }
            let q = &mut self.pools[p as usize];
            q.out.extend(held);
            // it stands lower now: what leaned on it may run on
            let l = if q.of.is_empty() { f64::MIN } else { q.level() };
            if l < was - LEVEL {
                let mut by: Vec<u32> = self.pools[p as usize].out.iter().map(|w| self.pool[w.0 .2 as usize]).filter(|&o| o != NONE && o != p).collect();
                self.left = self.left.saturating_sub(by.len() / 8);
                by.sort_unstable();
                by.dedup();
                for o in by {
                    let m = self.pools[o as usize].level();
                    if m > l + LEVEL {
                        self.queue.push((Ord64(m), o));
                    }
                }
            }
            let q = &mut self.pools[p as usize];
            if *work == 0 {
                if !q.of.is_empty() {
                    let l = q.level();
                    self.queue.push((Ord64(l), p));
                }
                return false;
            }
        }
        true
    }

    /// Depth (m) on every node.
    pub fn depths(&self) -> Vec<f32> {
        (0..self.bed.len()).map(|i| if self.pool[i] == NONE { 0.0 } else { (self.pools[self.pool[i] as usize].level() - self.bed[i]).max(0.0) as f32 }).collect()
    }
}

impl Game {
    /// One tick: pieces past their deadline or over the counts end.
    pub(crate) fn end_pieces(&mut self, dt: f32) {
        let _t = Tdbg::new("ub_ends");
        let held = self.held.as_ref().map(|h| h.body);
        let mut late = Vec::new();
        let (mut live, mut rest) = (Vec::new(), Vec::new());
        let cam = self.cam_pos;
        let eye = self.eye();
        for b in &mut self.bodies {
            if b.scale > 1 {
                // how large it looks (behind the camera: not at all)
                let d = (b.pos.dist(cam) - b.rad).max(1.0);
                let k = if eye.in_front(b.pos) { b.rad / d } else { b.rad / d * 0.01 };
                if b.sleep { rest.push((k, b.id)) } else { live.push((k, b.id)) }
            }
            if !b.debris || Some(b.id) == held {
                b.landed = 0.0;
                continue;
            }
            if b.sleep {
                // (its time counts on if a neighbour nudges it: a pile woke itself for as long as it liked)
                b.landed = b.landed.min(ENDS[PIECE].secs);
                continue;
            }
            if b.hits > 0 && b.v.len() < DOWN_V {
                b.landed += dt;
            } else if b.hits == 0 && b.v.len() > DOWN_V {
                b.landed = 0.0;
            }
            if b.landed > ENDS[PIECE].secs {
                late.push((b.id, b.scale > 1));
            }
        }
        // a chain of collapses starts with the first big piece that falls (never with a mere look at the loads: a house
        // shot at for a while had its deadline behind it before anything fell) and ends once none has for `CHAIN_QUIET`
        if !live.is_empty() || self.loads.falling() {
            self.chain_quiet = 0.0;
            self.chain_at = self.chain_at.or(Some(self.now));
        } else {
            self.chain_quiet += dt;
            if self.chain_quiet > CHAIN_QUIET {
                self.chain_at = None;
            }
        }
        let (mut n, mut seated) = (0, 0);
        if !self.chain_open() {
            let down = self.bodies.iter().filter(|b| b.scale > 1 && !b.sleep && b.hits > 0 && b.debris);
            let down: Vec<u32> = down.map(|b| b.id).take(BIG_PER_TICK).collect();
            for id in down {
                // (one that hardly moves lies down as it is)
                if !self.body(id).is_some_and(|b| b.v.len() < DOWN_V) {
                    self.rubble_big(id);
                } else if seated < SEAT_PER_TICK {
                    seated += 1;
                    self.rest_big(id);
                }
            }
        }
        for (id, big) in late {
            if big {
                if seated < SEAT_PER_TICK {
                    seated += 1;
                    self.rest_big(id);
                }
            } else if let Some(bi) = self.body_index(id) {
                if self.has_support(bi) {
                    let b = &mut self.bodies[bi];
                    b.sleep = true;
                    b.v = V3::ZERO;
                    b.wv = V3::ZERO;
                } else if self.bodies[bi].landed > 2.0 * ENDS[PIECE].secs && n < BIG_PER_TICK {
                    n += 1;
                    self.crumble_body(id);
                }
            }
        }
        for (mut v, most) in [(live, BIG_LIVE), (rest, BIG_REST)] {
            if v.len() > most {
                v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                for &(_, id) in v.iter().take((v.len() - most).min(BIG_PER_TICK)) {
                    self.rubble_big(id);
                }
            }
        }
        // a big piece that came to rest by itself is seated once
        let loose: Vec<u32> = self.bodies.iter().filter(|b| b.scale > 1 && b.sleep && !b.seated).map(|b| b.id).take(SEAT_PER_TICK - seated).collect();
        for id in loose {
            self.rest_big(id);
        }
    }

    /// May a landing still break what it lands on (the collapse is not past its deadline)?
    pub(crate) fn chain_open(&self) -> bool {
        self.chain_at.is_none_or(|t| self.now - t < ENDS[CHAIN].secs)
    }

    /// Coarse piece `id` comes to its rest: straight down onto what is under it, seated so that it touches, asleep.
    pub(crate) fn rest_big(&mut self, id: u32) {
        let gaps = self.under_gaps(id);
        let Some(bi) = self.body_index(id) else { return };
        let b = &mut self.bodies[bi];
        b.v = V3::ZERO;
        b.wv = V3::ZERO;
        let Some(&(least, _)) = gaps.first() else {
            // nothing near under it
            return self.rubble_big(id);
        };
        let deep = (b.vs() * SEAT_CELLS / VS) as i32;
        let g = gaps[((gaps.len() as f32 * SEAT_SHARE) as usize).min(gaps.len() - 1)].0.min(least + deep);
        b.pos.y -= g as f32 * VS;
        b.sleep = true;
        b.seated = true;
        let at = b.pos;
        b.feet = gaps.iter().filter(|e| e.0 <= g).step_by(gaps.len() / 16 + 1).map(|e| e.1 - at).collect();
        b.landed = 0.0;
        b.rest = b.rest.max(30);
    }

    /// Air cells under the columns of a coarse piece's underside (sampled) and the cell they end on, least first; empty
    /// if nothing is near under it.
    fn under_gaps(&mut self, id: u32) -> Vec<(i32, V3)> {
        const COLS: usize = 48;
        // (higher up than this it does not rest: it is still falling)
        const FAR: i32 = 200;
        let _t = Tdbg::new("end_gaps");
        let Some(bi) = self.body_index(id) else { return Vec::new() };
        self.bodies[bi].thaw();
        let b = &self.bodies[bi];
        let (vs, n) = (b.vs(), b.scale);
        // the lowest point of the piece over each square of its cell size
        let mut low: crate::coarse::FxMap<(i32, i32), i32> = Default::default();
        for k in 0..b.grid_len() {
            if b.gm[k] == 0 {
                continue;
            }
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * vs) - v3(0.0, vs * 0.5, 0.0);
            let (cx, cy, cz) = p.cell();
            let e = low.entry((cx.div_euclid(n), cz.div_euclid(n))).or_insert(cy);
            *e = (*e).min(cy);
        }
        // (the lowest few are where it touches first)
        let mut v: Vec<((i32, i32), i32)> = low.into_iter().collect();
        v.sort_by_key(|e| (e.1, e.0));
        let step = v.len().div_ceil(COLS).max(1);
        let floor = self.world.floor();
        // every column on a core of its own (one by one this was up to 38 ms a piece)
        let mut cols: Vec<((i32, i32, i32), i32)> =
            v.into_iter().enumerate().filter(|(i, _)| *i < 16 || i % step == 0).map(|(_, ((x, z), y))| ((x * n + n / 2, y - 1, z * n + n / 2), 0)).collect();
        let t = self.outskirts.as_ref().map(|o| o.store.terrain.clone());
        if let Some(t) = &t {
            self.coarse.refresh(&self.world, t);
        }
        let (w, coarse) = (&self.world, &self.coarse);
        crate::pool::par_each(&mut cols, |_, (at, g)| *g = Game::drop_gap(w, coarse, t.as_deref(), *at, FAR + 4 * n));
        let mut out: Vec<(i32, V3)> = Vec::new();
        let mut least = i32::MAX;
        for ((x, y, z), g) in cols {
            // (deeper than the piece may sink past the least gap does not matter)
            let most = least.saturating_add(4 * n).min(FAR + 4 * n);
            if y - g >= floor && g < most {
                least = least.min(g);
                out.push((g, v3(x as f32 + 0.5, (y - g) as f32 + 0.5, z as f32 + 0.5) * VS));
            }
        }
        out.sort_by_key(|e| e.0);
        out
    }

    /// Coarse piece `id` is rubble now: lumps of what it weighs, from where it was, moving as it moved.
    pub(crate) fn rubble_big(&mut self, id: u32) {
        let _t = Tdbg::new("end_rubble");
        let Some(bi) = self.body_index(id) else { return };
        self.bodies[bi].thaw();
        let b = &self.bodies[bi];
        let (vol, mat) = (b.volume(), b.main_mat());
        let solid: Vec<usize> = (0..b.gm.len()).filter(|&k| b.gm[k] != 0).collect();
        let n = ((vol / 3.0).powf(0.4).clamp(1.0, BIG_LUMPS) as usize).min(solid.len().max(1));
        let mut at = Vec::new();
        for i in 0..n {
            let Some(&k) = solid.get((2 * i + 1) * solid.len() / (2 * n)) else { continue };
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * b.vs());
            at.push((p, b.v + b.wv.cross(p - b.pos)));
        }
        let (pos, rad) = (b.pos, b.rad);
        self.remove_body(id);
        self.wake_near(pos, rad + 0.2);
        self.gov.pools[crate::governor::pool::BODIES].dropped += 1;
        let all = self.rubble_made(vol);
        let mat = crate::rubble::rubble_of(mat);
        for &(p, v) in &at {
            self.fx.dust(p, crate::fx::mat_rgb(mat), 6, (rad / n as f32).max(1.0), 0.8);
            self.add_lump(Lump { p, v, vol: all / at.len() as f32, mat, hops: 0, age: 0.0, seed: 0, clear: 0.0 });
        }
    }

    /// Something heats or chills what is at `p` (a flame, a tool, a current, a reaction): its heat's time starts anew.
    pub(crate) fn heat_fed(&mut self, p: V3) {
        if self.outskirts.is_some() {
            self.ends.feed(p, self.now);
        }
    }

    /// The same for loose piece `bi`.
    pub(crate) fn body_heat_fed(&mut self, bi: usize) {
        if self.outskirts.is_some() {
            self.ends.bodies.insert(self.bodies[bi].id, self.now);
        }
    }

    /// Since when piece `id` burns: its fire's time does not start anew wherever it rolls (`p`: where it is).
    pub(crate) fn body_burns_since(&mut self, id: u32, p: V3) -> f32 {
        if self.outskirts.is_none() {
            return self.now;
        }
        // (a part of a burning piece, or one that fell off a burning house, takes the time of the fire there)
        let t0 = self.fire_clock.zones.get(&crate::fireclock::key(p)).map_or(self.now, |z| z.t0);
        *self.ends.fires.entry(id).or_insert(t0)
    }

    /// Heat past its time (`ENDS[HEAT]`) goes: every `FAR_HEAT_EVERY` thermal ticks a share of the warm (or chilled)
    /// cells, pieces and drops of liquid is drawn to the world temperature, and is there at the deadline. What is
    /// molten there sets, what cannot stay solid there (ice in the warm) melts.
    pub(crate) fn end_heat(&mut self) {
        let _t = Tdbg::new("end_heat");
        let (now, amb) = (self.now, self.ambient);
        let (secs, from) = (ENDS[HEAT].secs, ENDS[HEAT].secs * (1.0 - HEAT_EASE));
        // liquid is a source of heat from when it was poured; as old as that it is at the world temperature too
        // (drops and pieces once in `FAR_HEAT_EVERY` thermal ticks, the world's cells a turn each time)
        let all = self.therm_n % crate::thermal::FAR_HEAT_EVERY == crate::thermal::FAR_HEAT_EVERY / 2;
        for i in 0..if all { self.water.n } else { 0 } {
            let t = self.water.temp_of(i);
            let fd = &crate::fluids::FLUIDS[self.water.kind[i] as usize];
            if (t - amb).abs() < 1.0 || fd.contact <= 0.0 {
                continue;
            }
            let (p, poured) = (self.water.p[i], now - self.water.age[i]);
            if fd.burn > 0.0 {
                self.ends.feed(p, now);
                continue;
            }
            if (t - amb).abs() > HOT_K {
                self.ends.feed(p, poured);
            }
            let age = now - self.ends.since(p, now).max(poured);
            if age > from {
                let rest = crate::thermal::liquid_e(amb, fd.melt, fd.therm.lk());
                let e = &mut self.water.temp[i];
                *e = if age > secs { rest } else { rest + (*e - rest) * HEAT_KEEP };
            }
        }
        // world cells: many are looked at a share a pass, turn about
        // (whole columns of ground, so ice thaws from its top down)
        let share = ((self.heat.len() / HEAT_LOOKED).max(HEAT_TURNS as usize) as u64).next_power_of_two().min(64);
        let turn = (self.therm_n / (crate::thermal::FAR_HEAT_EVERY / HEAT_TURNS)) as u64 & (share - 1);
        let (mut gone, mut thaw) = (Vec::new(), Vec::new());
        let (mut z, mut since) = ((i32::MAX, 0, 0), now);
        for (&k, e) in self.heat.iter_mut() {
            let (x, _, z_) = crate::world::xyz(k);
            if ((x >> 5) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add((z_ >> 5) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40 & (share - 1) != turn {
                continue;
            }
            let p = crate::probe::cell_pos(k);
            let mt = crate::material::material(self.world.mat[k]);
            if mt.hold_t > 0.0 {
                // embers that are fed: what is around them stays as hot as they make it
                self.ends.feed_around(p, now);
                continue;
            }
            if self.fires.contains_key(&k) {
                self.ends.feed(p, now);
                continue;
            }
            let key = crate::fireclock::key(p);
            if key != z {
                (z, since) = (key, self.ends.since(p, now));
            }
            let age = now - since;
            if age <= from {
                continue;
            }
            if mt.melts() && mt.melt < amb {
                thaw.push((std::cmp::Reverse(crate::world::xyz(k).1), k));
            } else if age > secs {
                gone.push(k);
            } else {
                *e = amb + (*e - amb) * HEAT_KEEP;
            }
        }
        for k in gone {
            self.heat.remove(&k);
            self.melting.remove(&k);
        }
        if self.heat.is_empty() {
            self.melting.clear();
        }
        // (from the top down, so nothing is left hanging; into the water below by the square metre, else as drops, only
        // as many as there is room for)
        let mut room = crate::fluids::WMAX.saturating_sub(crate::fluids::GRAIN_RESERVE + self.water.n).min(THAW_PER_PASS);
        thaw.sort_unstable();
        let mut pours: std::collections::BTreeMap<(i32, i32, u8), (V3, f32)> = Default::default();
        let cols_on = self.cols.pages.len() > 0;
        for (_, k) in thaw.into_iter().take(THAW_TO_COLS) {
            let p = crate::probe::cell_pos(k);
            let m = self.world.mat[k];
            match crate::material::material(m).phase {
                crate::material::Phase::Fluid(kind) if cols_on && crate::columns::col_ok(kind) && self.cols.surface(p.x, p.z).is_some_and(|s| s.2 == kind) => {
                    self.world.clear_cell(k);
                    self.heat.remove(&k);
                    self.melting.remove(&k);
                    let e = pours.entry((p.x.floor() as i32, p.z.floor() as i32, kind)).or_insert((p, 0.0));
                    e.1 += crate::columns::PARTICLE_M3;
                }
                _ if room > 0 => {
                    room -= 1;
                    self.melt_cell(k, p, m);
                }
                _ => continue,
            }
            self.wake_near(p, 0.4);
        }
        for ((.., kind), (p, vol)) in pours {
            self.pour(p, vol, kind, crate::columns::liquid_e(&crate::fluids::FLUIDS[kind as usize], amb));
        }
        if !all {
            return;
        }
        // loose pieces
        let mut left = crate::fluids::WMAX.saturating_sub(crate::fluids::GRAIN_RESERVE + self.water.n).min(THAW_PIECES);
        for b in self.bodies.iter_mut().filter(|b| !b.heat.is_empty()) {
            let near = self.ends.since(b.pos, now);
            let own = self.ends.bodies.entry(b.id).or_insert(near);
            if !b.fire.is_empty() {
                *own = now;
            }
            // (`own` is when it was heated itself; beside something that is heated now it stays warm)
            let age = now - own.max(near);
            if age <= from {
                continue;
            }
            let mut keys: Vec<usize> = b.heat.keys().copied().collect();
            keys.sort_unstable();
            for k in keys {
                let mt = crate::material::material(b.cell_at(k).0);
                let e = b.heat[&k];
                if mt.melts() && mt.melt < amb {
                    if left > 0 {
                        // (the body's own heat step melts it)
                        left -= 1;
                        b.heat.insert(k, e.max(mt.melt + mt.therm.lk() + 1.0));
                    }
                } else if age > secs {
                    b.heat.remove(&k);
                } else {
                    b.heat.insert(k, amb + (e - amb) * HEAT_KEEP);
                }
            }
        }
        self.prune_clocks();
    }

    /// Clocks of what is gone go.
    pub(crate) fn prune_clocks(&mut self) {
        let (now, secs) = (self.now, ENDS[HEAT].secs);
        let alive: FxMap<u32, (bool, bool)> = self.bodies.iter().map(|b| (b.id, (!b.heat.is_empty(), !b.fire.is_empty()))).collect();
        self.ends.bodies.retain(|id, _| alive.get(id).is_some_and(|a| a.0));
        self.ends.fires.retain(|id, _| alive.get(id).is_some_and(|a| a.1));
        self.ends.zones.retain(|_, z| now - z.0.max(z.1) < 2.0 * secs);
    }

    /// Fire, gas, flowing liquid and heat past their time, a line for each place (`unfinished`).
    fn unfinished_sims(&self, out: &mut Vec<String>) {
        if self.outskirts.is_none() {
            return;
        }
        let (now, amb, om) = (self.now, self.ambient, self.world_origin());
        let place = |k: &(i32, i32, i32)| {
            let m = crate::fireclock::ZONE_M;
            let p = v3(k.0 as f32 + 0.5, k.1 as f32 + 0.5, k.2 as f32 + 0.5) * m + om;
            format!("{:.0} {:.0} {:.0}", p.x, p.y, p.z)
        };
        // fire: by the clock of its zone (a second of grace: it is put out a share a tick)
        let mut late: std::collections::BTreeMap<(i32, i32, i32), (usize, f32)> = Default::default();
        for k in self.burning_cells() {
            let z = crate::fireclock::key(crate::probe::cell_pos(k));
            let age = self.fire_clock.zones.get(&z).map_or(0.0, |z| now - z.t0);
            if age > ENDS[FIRE].secs + 1.0 {
                late.entry(z).or_insert((0, age)).0 += 1;
            }
        }
        out.extend(late.iter().map(|(z, (n, age))| format!("fire at {}: {n} cells still burn after {age:.0} s", place(z))));
        for b in self.bodies.iter().filter(|b| !b.fire.is_empty()) {
            let age = self.ends.fires.get(&b.id).map_or(0.0, |t| now - t);
            if age > ENDS[FIRE].secs + 1.0 {
                out.push(format!("piece #{} still burns after {age:.0} s", b.id));
            }
        }
        // heat: cells, pieces, drops
        let mut late: std::collections::BTreeMap<(i32, i32, i32), (usize, f32, f32)> = Default::default();
        let over = |t0: f32| (now - t0 > ENDS[HEAT].secs + HEAT_GRACE).then_some(now - t0);
        for &k in self.heat.keys() {
            let p = crate::probe::cell_pos(k);
            let m = self.world.mat[k];
            if m == 0 || crate::material::material(m).hold_t > 0.0 {
                continue;
            }
            let z = crate::fireclock::key(p);
            if let Some(age) = self.ends.zones.get(&z).and_then(|z| over(z.0)) {
                let e = late.entry(z).or_insert((0, age, 0.0));
                e.0 += 1;
                e.2 = e.2.max((self.cell_temp(k) - amb).abs());
            }
        }
        for i in 0..self.water.n {
            let (off, z) = ((self.water.temp_of(i) - amb).abs(), crate::fireclock::key(self.water.p[i]));
            let fed = self.ends.zones.get(&z).map_or(f32::MIN, |z| z.0).max(now - self.water.age[i]);
            if let Some(age) = over(fed).filter(|_| off > 5.0) {
                let e = late.entry(z).or_insert((0, age, 0.0));
                e.0 += 1;
                e.2 = e.2.max(off);
            }
        }
        out.extend(late.iter().map(|(z, (n, age, k))| format!("heat at {}: {n} cells up to {k:.0} K off, {age:.0} s after its source", place(z))));
        for b in self.bodies.iter().filter(|b| !b.heat.is_empty()) {
            let near = self.ends.zones.get(&crate::fireclock::key(b.pos)).map_or(f32::MIN, |z| z.0);
            if let Some(age) = self.ends.bodies.get(&b.id).and_then(|t| over(t.max(near))) {
                out.push(format!("piece #{} still has {} warm cells {age:.0} s after it was heated", b.id, b.heat.len()));
            }
        }
        out.extend(self.gas.unfinished(now));
        out.extend(self.cols.unfinished());
    }

    /// What has not ended as it should: a line for each (`unfinished` in headless scripts, F3).
    pub fn unfinished(&self) -> Vec<String> {
        let om = self.world_origin();
        let mut out = self.detail_left();
        self.unfinished_sims(&mut out);
        for i in 0..self.bodies.len() {
            let b = &self.bodies[i];
            let p = b.pos + om;
            let what = if b.sleep && b.still > 0.5 && !self.has_support(i) {
                "hangs"
            } else if b.sleep && b.scale > 1 && b.still > 0.5 && !b.seated {
                "is not seated"
            } else if !b.sleep && b.landed > 2.0 * ENDS[PIECE].secs + 1.0 {
                "does not come to rest"
            } else {
                continue;
            };
            out.push(format!("piece #{} scale {} at {:.1} {:.1} {:.1} {what}", b.id, b.scale, p.x, p.y, p.z));
        }
        for l in self.rubble.lumps.iter().filter(|l| l.age > ENDS[LUMP].secs) {
            out.push(format!("lump at {:.1} {:.1} {:.1} still falls after {:.0} s", l.p.x, l.p.y, l.p.z, l.age));
        }
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return out };
        for h in t.heaps() {
            if h.more > h.vol * 0.02 && self.now - h.at > ENDS[HEAP].secs && self.now - h.fed > 2.0 {
                out.push(format!("mound {} at {:.1} {:.1} {:.1} still waits for its shape, fed {:.1} s ago, shaped {:.1} s ago", h.id, h.x, h.y, h.z, self.now - h.fed, self.now - h.at));
            }
            let n = Game::overhang(&self.world, &t, &h);
            // (of 144: a point or two is a crack in the ground)
            // (one just shaped is looked at within half a second and drawn in)
            if n > 2 && self.now - h.at > 1.0 {
                out.push(format!("mound {} at {:.1} {:.1} {:.1} r {:.1} sticks out over nothing at {n} points, {:.1} s after it was shaped", h.id, h.x, h.y, h.z, h.r, self.now - h.at));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of columns with beds `bed`, 1 m² each, `vol` on the first; the last may be a sink.
    fn row(bed: &[f64], vol: f64, sink: bool) -> Still {
        let n = bed.len();
        let mut s = Still { bed: bed.to_vec(), area: vec![1.0; n], sink: vec![false; n], ..Default::default() };
        s.sink[n - 1] = sink;
        let mut v = vec![0.0; n];
        v[0] = vol;
        let e: Vec<_> = (1..n).map(|i| (i as u32 - 1, i as u32, bed[i - 1].max(bed[i]))).collect();
        s.start(&v, &e);
        // (in shares of three steps: the same as in one go)
        while !s.run(&mut 3) {}
        s
    }

    #[test]
    fn liquid_runs_down_fills_the_hollows_and_lies_level() {
        // down a slope into a hollow of three columns, over its lip into the next
        let bed = [5.0, 4.0, 3.0, 1.0, 1.2, 1.0, 2.0, 0.0, 9.0];
        let s = row(&bed, 1.0, false);
        let d = s.depths();
        assert!((d.iter().sum::<f32>() - 1.0).abs() < 1e-4, "{d:?}");
        assert!(d[..3].iter().all(|&d| d == 0.0), "the slope is dry: {d:?}");
        assert!((d[3] - d[5]).abs() < 1e-3 && d[7] == 0.0, "level in the first hollow: {d:?}");
        // the first hollow holds 2.8 m3, what is over runs on
        let d = row(&bed, 4.0, false).depths();
        assert!((d.iter().sum::<f32>() - 4.0).abs() < 1e-4 && (d[3] - 1.0).abs() < 0.06 && (d[7] - 1.2).abs() < 0.1, "{d:?}");
        // both full: one pool over the lip
        let d = row(&bed, 8.0, false).depths();
        assert!((d[3] - 1.0 - d[6]).abs() < 1e-3 && (d[7] - 2.0 - d[6]).abs() < 1e-3 && d[6] > 0.1, "{d:?}");
    }

    #[test]
    fn a_puddle_on_flat_ground_ends_and_open_water_takes_what_reaches_it() {
        let d = row(&[0.0; 60], 1.0, false).depths();
        let wet = d.iter().filter(|&&d| d > 0.0).count();
        assert!((15..=20).contains(&wet) && (d.iter().sum::<f32>() - 1.0).abs() < 1e-4, "{wet} columns: {d:?}");
        let s = row(&[3.0, 2.0, 1.0, 0.0], 5.0, true);
        assert!((s.took[3] - 5.0).abs() < 1e-6 && s.depths().iter().all(|&d| d == 0.0));
    }
}
