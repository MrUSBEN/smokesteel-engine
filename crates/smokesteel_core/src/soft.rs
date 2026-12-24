//! Soft things: ropes, cables, chains, cloth and squishy blobs, as one position-based solver driven by a table.
//!
//! Every soft thing is points joined by links that keep their rest length (stiffness per row: a rope is a chain of
//! short links, cloth a grid with shear and bend links, a blob a shell held to its centre by a pressure-like radial
//! link). Points fall, collide with the voxel world (pushed out of solid cells, with friction), are pushed out of loose
//! bodies, feel wind (`gasgun`), burn through where a flame touches long enough (`burn_j`) and tear where pulled past
//! `tear` times their length. A point can be pinned in place or tied to a loose body, which then hangs from it.
//! What a row says is all that differs between a hemp rope, a steel chain, a velvet curtain and a jelly cube.

use crate::game::Game;
use crate::math::{v3, V3};
use crate::probe::{CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, View};
use crate::world::VS;

/// How the row's points are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftKind {
    /// A line of points: rope, cable, wire.
    Strand,
    /// A line drawn as alternating links.
    Chain,
    /// A grid of points: cloth.
    Sheet,
    /// A closed shell round a centre point: ball, jelly.
    Blob,
}

#[derive(Clone, Copy, Debug)]
pub struct SoftDef {
    pub name: &'static str,
    pub kind: SoftKind,
    pub color: u32,
    /// Spacing of points (m) and drawn thickness (m) — for a blob, its radius.
    pub seg: f32,
    pub radius: f32,
    /// Mass of one point (kg).
    pub mass: f32,
    /// Stiffness of its links per solver pass (0..1): how much of a stretch is undone each pass.
    pub stretch: f32,
    /// Bending stiffness (links across two spacings), 0 = limp.
    pub bend: f32,
    /// Blob: how hard the shell is held out to its rest radius (0..1).
    pub pressure: f32,
    /// Velocity kept per second lost to air and inner friction (fraction lost per second).
    pub damping: f32,
    /// Friction against what it rests on (0..1).
    pub friction: f32,
    /// Breaks where a link is pulled past this many times its length (0 = never).
    pub tear: f32,
    /// Heat (J) a point takes from a flame before it burns through (0 = never: steel).
    pub burn_j: f32,
    /// Material of the stiff piece it is with the soft sim off (`detail.rs`).
    pub stiff: u8,
}

const fn s(name: &'static str, kind: SoftKind, color: u32, seg: f32, radius: f32, mass: f32) -> SoftDef {
    SoftDef { name, kind, color, seg, radius, mass, stretch: 1.0, bend: 0.0, pressure: 0.0, damping: 0.05, friction: 0.5, tear: 0.0, burn_j: 0.0, stiff: crate::material::id::VELVET }
}

pub mod soft {
    pub const ROPE: usize = 0;
    pub const CABLE: usize = 1;
    pub const CHAIN: usize = 2;
    pub const CLOTH: usize = 3;
    pub const FLAG: usize = 4;
    pub const BALL: usize = 5;
    pub const JELLY: usize = 6;
}

/// Share of a sheet's area that catches the wind (a flag edge-on or rippling catches far less than its full area).
const SHEET_CD: f32 = 0.3;
/// A held point lets go (slips from the hand) when a link at it is pulled past this many times its length, before
/// the hand can tear what it holds.
const GRIP_SLIP: f32 = 1.6;
/// A held point slips once the hand is this far (m) past where the pins let the point go.
const GRIP_REACH: f32 = 0.45;
/// Cloth may stretch this much past its grid distance from a pin.
/// A soft thing whose fastest point is slower than this (m/s) is settling, and keeps only `CALM_KEEP` of its
/// motion each substep.
const CALM_V: f32 = 0.12;
const CALM_KEEP: f32 = 0.85;
const SHEET_SLACK: f32 = 1.06;

pub static SOFTS: crate::live::LiveTable<SoftDef, 7> = crate::live::LiveTable::new([
    // hemp rope: light, limp, burns through
    SoftDef { bend: 0.02, burn_j: 2500.0, tear: 3.0, ..s("Rope", SoftKind::Strand, 0xb08a5a, 0.05, 0.022, 0.012) },
    // steel cable: heavier and a little springy; a flame only heats it
    SoftDef { bend: 0.12, friction: 0.3, stiff: crate::material::id::STEEL_BARS, ..s("Steel cable", SoftKind::Strand, 0x8a9097, 0.05, 0.016, 0.03) },
    // chain: heavy links, no stretch, no bend
    SoftDef { friction: 0.35, damping: 0.03, stiff: crate::material::id::STEEL_BARS, ..s("Chain", SoftKind::Chain, 0x6a6e74, 0.06, 0.03, 0.09) },
    // heavy velvet curtain: drapes, burns, tears when pulled hard
    SoftDef { stretch: 0.95, bend: 0.04, damping: 0.4, friction: 0.7, tear: 3.0, burn_j: 600.0, ..s("Curtain", SoftKind::Sheet, 0x8a2a3a, 0.08, 0.008, 0.006) },
    // light flag cloth: wind lifts it
    SoftDef { stretch: 0.95, bend: 0.02, damping: 0.3, friction: 0.6, tear: 3.0, burn_j: 300.0, ..s("Flag", SoftKind::Sheet, 0x2a5fb0, 0.08, 0.006, 0.0015) },
    // rubber ball: firm shell, bounces, squashes a little
    SoftDef { stiff: crate::material::id::RUBBER, stretch: 0.9, pressure: 0.5, damping: 0.02, friction: 0.8, burn_j: 4000.0, ..s("Squishy ball", SoftKind::Blob, 0xd0342c, 0.07, 0.15, 0.02) },
    // jelly: soft shell, wobbles, slumps
    SoftDef { stiff: crate::material::id::RUBBER, stretch: 0.25, pressure: 0.08, damping: 0.6, friction: 0.9, burn_j: 1500.0, ..s("Jelly", SoftKind::Blob, 0x7fd15a, 0.06, 0.13, 0.02) },
]);

pub static KNOBS: [crate::live::Knob<SoftDef>; 8] = {
    use crate::live::Knob;
    [
        Knob { name: "mass", get: |r| r.mass, set: |r, v| r.mass = v },
        Knob { name: "stretch", get: |r| r.stretch, set: |r, v| r.stretch = v.clamp(0.0, 1.0) },
        Knob { name: "bend", get: |r| r.bend, set: |r, v| r.bend = v.clamp(0.0, 1.0) },
        Knob { name: "pressure", get: |r| r.pressure, set: |r, v| r.pressure = v.clamp(0.0, 1.0) },
        Knob { name: "damping", get: |r| r.damping, set: |r, v| r.damping = v.max(0.0) },
        Knob { name: "friction", get: |r| r.friction, set: |r, v| r.friction = v.clamp(0.0, 1.0) },
        Knob { name: "tear", get: |r| r.tear, set: |r, v| r.tear = v.max(0.0) },
        Knob { name: "burn_j", get: |r| r.burn_j, set: |r, v| r.burn_j = v.max(0.0) },
    ]
};

/// Solver passes per substep and substeps per frame.
const ITERS: usize = 8;
const SUB: usize = 2;
/// Most points in the world.
pub const MAX_POINTS: usize = 6000;

/// A link: two points, rest length, which stiffness it uses (0 stretch, 1 bend, 2 pressure).
#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub a: u32,
    pub b: u32,
    pub rest: f32,
    pub kind: u8,
}

/// One soft thing.
pub struct Soft {
    pub def: usize,
    pub x: Vec<V3>,
    pub px: Vec<V3>,
    /// Pinned in place (inverse mass 0).
    pub pin: Vec<bool>,
    pub heat: Vec<f32>,
    pub links: Vec<Link>,
    /// Sheet grid size (points across, down); blob: index of the centre point.
    pub nu: usize,
    pub nv: usize,
    /// Points tied to loose bodies: (point, body id, point in the body's frame).
    pub ties: Vec<(usize, u32, V3)>,
    pub asleep: bool,
}

impl Soft {
    /// Distance between points `a` and `b` along the grid (sheets: across the grid; strands: along the line), in
    /// spacings.
    fn grid_dist(nu: usize, a: usize, b: usize) -> f32 {
        let (au, av, bu, bv) = ((a % nu) as f32, (a / nu) as f32, (b % nu) as f32, (b / nu) as f32);
        ((au - bu) * (au - bu) + (av - bv) * (av - bv)).sqrt()
    }
    /// Where point `i` can be taken toward `t` without stretching past any pin's reach.
    fn reach_clamp(&self, i: usize, mut t: V3, seg: f32) -> V3 {
        let strand = self.nv <= 1;
        let rest = self.links.iter().find(|l| l.kind == 0).map_or(seg, |l| l.rest);
        for f in 0..self.x.len() {
            if !self.pin[f] || f == i {
                continue;
            }
            let maxd = if strand { (i as f32 - f as f32).abs() * rest } else { Soft::grid_dist(self.nu.max(1), i, f) * seg * SHEET_SLACK };
            let d = t - self.x[f];
            let l = d.len();
            if l > maxd && l > 1e-6 {
                t = self.x[f] + d * (maxd / l);
            }
        }
        t
    }
}

#[derive(Default)]
pub struct Softs {
    pub list: Vec<Soft>,
    /// The point held by the player's hand: (soft, point, distance from the eye).
    pub held: Option<(usize, usize, f32)>,
    pub torn: u32,
    pub burnt: u32,
}

impl Softs {
    pub fn points(&self) -> usize {
        self.list.iter().map(|s| s.x.len()).sum()
    }
}

impl Game {
    fn add_soft(&mut self, def: usize, x: Vec<V3>, links: Vec<Link>, nu: usize, nv: usize) -> Option<usize> {
        if self.softs.points() + x.len() > MAX_POINTS {
            return None;
        }
        let n = x.len();
        let s = Soft { def, px: x.clone(), x, pin: vec![false; n], heat: vec![0.0; n], links, nu, nv, ties: Vec::new(), asleep: false };
        if !self.detail_on(crate::detail::SOFT) {
            self.stiffen(s);
            return None;
        }
        self.softs.list.push(s);
        Some(self.softs.list.len() - 1)
    }

    /// A rope, cable or chain from `a` to `b` (row `def`), slack by `slack` (1 = taut). Returns its index.
    pub fn spawn_strand(&mut self, def: usize, a: V3, b: V3, slack: f32) -> Option<usize> {
        let d = SOFTS[def];
        let len = a.dist(b) * slack.max(1.0);
        let n = ((len / d.seg).ceil() as usize).max(2) + 1;
        let x: Vec<V3> = (0..n)
            .map(|i| {
                let t = i as f32 / (n - 1) as f32;
                // a slack strand starts sagging in a gentle curve
                a + (b - a) * t - V3::Y * ((t * (1.0 - t)) * (len - a.dist(b)) * 1.2)
            })
            .collect();
        let rest = len / (n - 1) as f32;
        let mut links = Vec::new();
        for i in 0..n - 1 {
            links.push(Link { a: i as u32, b: i as u32 + 1, rest, kind: 0 });
        }
        for i in 0..n.saturating_sub(2) {
            links.push(Link { a: i as u32, b: i as u32 + 2, rest: rest * 2.0, kind: 1 });
        }
        self.add_soft(def, x, links, n, 1)
    }

    /// A sheet `nu` by `nv` points from corner `o` along `u` and `v` (unit directions), row `def`.
    pub fn spawn_sheet(&mut self, def: usize, o: V3, u: V3, v: V3, nu: usize, nv: usize) -> Option<usize> {
        let d = SOFTS[def];
        let mut x = Vec::with_capacity(nu * nv);
        for j in 0..nv {
            for i in 0..nu {
                x.push(o + u * (i as f32 * d.seg) + v * (j as f32 * d.seg));
            }
        }
        let id = |i: usize, j: usize| (j * nu + i) as u32;
        let mut links = Vec::new();
        let diag = d.seg * std::f32::consts::SQRT_2;
        for j in 0..nv {
            for i in 0..nu {
                if i + 1 < nu {
                    links.push(Link { a: id(i, j), b: id(i + 1, j), rest: d.seg, kind: 0 });
                }
                if j + 1 < nv {
                    links.push(Link { a: id(i, j), b: id(i, j + 1), rest: d.seg, kind: 0 });
                }
                if i + 1 < nu && j + 1 < nv {
                    links.push(Link { a: id(i, j), b: id(i + 1, j + 1), rest: diag, kind: 0 });
                    links.push(Link { a: id(i + 1, j), b: id(i, j + 1), rest: diag, kind: 0 });
                }
                if i + 2 < nu {
                    links.push(Link { a: id(i, j), b: id(i + 2, j), rest: d.seg * 2.0, kind: 1 });
                }
                if j + 2 < nv {
                    links.push(Link { a: id(i, j), b: id(i, j + 2), rest: d.seg * 2.0, kind: 1 });
                }
            }
        }
        self.add_soft(def, x, links, nu, nv)
    }

    /// A blob (row `def`) centred at `c`: a shell of points round a centre point.
    pub fn spawn_blob(&mut self, def: usize, c: V3) -> Option<usize> {
        let d = SOFTS[def];
        let r = d.radius;
        // Fibonacci sphere: evenly spread shell points
        let n = ((4.0 * std::f32::consts::PI * r * r) / (d.seg * d.seg)).round().clamp(20.0, 120.0) as usize;
        let ga = std::f32::consts::PI * (3.0 - 5f32.sqrt());
        let mut x: Vec<V3> = (0..n)
            .map(|i| {
                let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
                let rr = (1.0 - y * y).sqrt();
                let th = ga * i as f32;
                c + v3(th.cos() * rr, y, th.sin() * rr) * r
            })
            .collect();
        x.push(c);
        let centre = n;
        let mut links = Vec::new();
        // each shell point to its nearest neighbours
        for i in 0..n {
            let mut near: Vec<(f32, usize)> = (0..n).filter(|&j| j != i).map(|j| (x[i].dist_sq(x[j]), j)).collect();
            near.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            for &(d2, j) in near.iter().take(6) {
                if !links.iter().any(|l: &Link| (l.a as usize == j && l.b as usize == i) || (l.a as usize == i && l.b as usize == j)) {
                    links.push(Link { a: i as u32, b: j as u32, rest: d2.sqrt(), kind: 0 });
                }
            }
            links.push(Link { a: i as u32, b: centre as u32, rest: r, kind: 2 });
        }
        self.add_soft(def, x, links, centre, 0)
    }

    /// Hang or drop row `def` at `p` the way its kind is shown off: a strand or chain hangs 1.2 m from a pin at `p`,
    /// a sheet hangs from its top edge (pinned along it, 0.8 m wide, 1 m down, facing +z), a blob drops from `p`.
    pub fn spawn_soft_at(&mut self, def: usize, p: V3) -> Option<usize> {
        let d = SOFTS[def];
        match d.kind {
            SoftKind::Strand | SoftKind::Chain => {
                let s = self.spawn_strand(def, p, p - V3::Y * 1.2, 1.0)?;
                self.pin_soft(s, 0);
                Some(s)
            }
            SoftKind::Sheet => {
                let nu = ((0.8 / d.seg) as usize).max(2) + 1;
                let nv = ((1.0 / d.seg) as usize).max(2) + 1;
                let s = self.spawn_sheet(def, p - v3(0.4, 0.0, 0.0), v3(1.0, 0.0, 0.0), v3(0.0, -1.0, 0.0), nu, nv)?;
                for i in 0..nu {
                    self.pin_soft(s, i);
                }
                Some(s)
            }
            SoftKind::Blob => self.spawn_blob(def, p),
        }
    }

    /// Pin point `i` of soft `si` where it is.
    pub fn pin_soft(&mut self, si: usize, i: usize) {
        if let Some(s) = self.softs.list.get_mut(si) {
            if i < s.pin.len() {
                s.pin[i] = true;
            }
        }
    }

    /// Tie point `i` of soft `si` to loose body `bid` at the point's current place.
    pub fn tie_soft(&mut self, si: usize, i: usize, bid: u32) {
        let Some(b) = self.body(bid) else { return };
        let lp = b.q.conj().rot(self.softs.list[si].x[i] - b.pos);
        self.softs.list[si].ties.push((i, bid, lp));
    }

    pub(crate) fn update_softs(&mut self, dt: f32) {
        if self.softs.list.is_empty() {
            return;
        }
        let h = dt / SUB as f32;
        let held = self.softs.held;
        let hold_target = held.map(|(_, _, d)| self.cam_pos + self.cam_dir * d);
        for _ in 0..SUB {
            for si in 0..self.softs.list.len() {
                self.step_soft(si, h, held.filter(|x| x.0 == si).map(|x| x.1), hold_target);
            }
        }
        // a hand can't hold what pulls harder than a grip: past `GRIP_SLIP` stretch at the held point, or with the
        // hand well past where the pins let the point go, it slips
        if let Some((si, i, _)) = self.softs.held {
            let s = &self.softs.list[si];
            let far = hold_target.map_or(false, |t| s.x[i].dist(t) > GRIP_REACH);
            let over = far || s.links.iter().any(|l| l.kind == 0 && (l.a as usize == i || l.b as usize == i) && s.x[l.a as usize].dist(s.x[l.b as usize]) > l.rest * GRIP_SLIP);
            if over {
                self.softs.held = None;
                self.set_hint("It slips from your grip", crate::game::HintKind::Plain);
            }
        }
        // torn-off scraps with no links left fall away: drop empty softs
        self.softs.list.retain(|s| !s.links.is_empty());
        if let Some((si, _, _)) = self.softs.held {
            if si >= self.softs.list.len() {
                self.softs.held = None;
            }
        }
    }

    fn step_soft(&mut self, si: usize, h: f32, held: Option<usize>, hold_target: Option<V3>) {
        let def = SOFTS[self.softs.list[si].def];
        let g = v3(0.0, -9.8, 0.0);
        let mut keep = (1.0 - def.damping * h).clamp(0.0, 1.0);
        // integrate
        {
            let s = &mut self.softs.list[si];
            // coming to rest: once nothing in it moves faster than `CALM_V`, what is left is solver jitter and the
            // tail of a swing — damp it hard so it settles instead of wiggling for ever (a real swing is faster)
            let fastest = (0..s.x.len()).filter(|&i| !s.pin[i]).map(|i| (s.x[i] - s.px[i]).len_sq()).fold(0.0, f32::max).sqrt() / h.max(1e-6);
            if held.is_none() && fastest < CALM_V {
                keep *= CALM_KEEP;
            }
            for i in 0..s.x.len() {
                if s.pin[i] {
                    s.px[i] = s.x[i];
                    continue;
                }
                let v = (s.x[i] - s.px[i]) * keep;
                s.px[i] = s.x[i];
                s.x[i] += v + g * (h * h);
            }
        }
        // ties: the point rides its body; the body hangs from the strand (taut links pull it)
        let ties = self.softs.list[si].ties.clone();
        for &(i, bid, lp) in &ties {
            if let Some(b) = self.body(bid) {
                let p = b.q.rot(lp) + b.pos;
                self.softs.list[si].x[i] = p;
            }
        }
        // a tied point is held by its body (far heavier) while the links are solved
        let tied: Vec<usize> = ties.iter().map(|t| t.0).collect();
        // the hand can only take a held point as far as the cloth or strand reaches from its pins: past that the
        // target stops at the reach (and the grip slips, see `update_softs`) instead of tearing it apart
        let hold_target = match (held, hold_target) {
            (Some(i), Some(t)) => Some(self.softs.list[si].reach_clamp(i, t, def.seg)),
            _ => hold_target,
        };
        for _ in 0..ITERS {
            let s = &mut self.softs.list[si];
            if let (Some(i), Some(t)) = (held, hold_target) {
                s.x[i] = s.x[i] + (t - s.x[i]) * 0.5;
            }
            for l in &s.links {
                let (a, b) = (l.a as usize, l.b as usize);
                let k = match l.kind {
                    0 => def.stretch,
                    1 => def.bend,
                    _ => def.pressure,
                };
                if k <= 0.0 {
                    continue;
                }
                let wa = if s.pin[a] || Some(a) == held || tied.contains(&a) { 0.0 } else { 1.0 };
                let wb = if s.pin[b] || Some(b) == held || tied.contains(&b) { 0.0 } else { 1.0 };
                let w = wa + wb;
                if w == 0.0 {
                    continue;
                }
                let d = s.x[b] - s.x[a];
                let len = d.len();
                if len < 1e-6 {
                    continue;
                }
                // a blob's pressure link only pushes out (the shell may bulge, not shrink past its rest)
                if l.kind == 2 && len > l.rest {
                    continue;
                }
                let c = (len - l.rest) / len * k / w;
                s.x[a] += d * (c * wa);
                s.x[b] -= d * (c * wb);
            }
        }
        // strands don't stretch: no point may be further from a fixed point (pin, held point, tie) than the strand
        // between them (long-range tethers, which also carry a tied body's weight up to the pin)
        if matches!(def.kind, SoftKind::Strand | SoftKind::Chain) {
            let s = &mut self.softs.list[si];
            let rest = s.links.iter().find(|l| l.kind == 0).map_or(def.seg, |l| l.rest);
            let n = s.x.len();
            let fixed: Vec<usize> = (0..n).filter(|&i| s.pin[i] || Some(i) == held).collect();
            if !fixed.is_empty() {
                // only along a run that is still whole: a burnt or torn strand stops at the break
                let whole = |s: &Soft, a: usize, b: usize| -> bool {
                    let (lo, hi) = (a.min(b), a.max(b));
                    (lo..hi).all(|k| s.links.iter().any(|l| l.kind == 0 && l.a.min(l.b) as usize == k && l.a.max(l.b) as usize == k + 1))
                };
                let pairs: Vec<(usize, usize)> = (0..n)
                    .filter(|i| !fixed.contains(i) && !tied.contains(i))
                    .filter_map(|i| fixed.iter().copied().min_by_key(|&f| (f as i64 - i as i64).abs()).map(|f| (i, f)))
                    .filter(|&(i, f)| whole(s, i, f))
                    .collect();
                for (i, f) in pairs {
                    let maxd = (i as f32 - f as f32).abs() * rest;
                    let d = s.x[i] - s.x[f];
                    let l = d.len();
                    if l > maxd && l > 1e-6 {
                        s.x[i] = s.x[f] + d * (maxd / l);
                    }
                }
                // a tied body hangs from the nearest fixed point: pull it in by what it is past the strand's length
                for &(i, bid, lp) in &ties {
                    let Some(f) = fixed.iter().copied().min_by_key(|&f| (f as i64 - i as i64).abs()) else { continue };
                    if !whole(s, i, f) {
                        continue;
                    }
                    let maxd = (i as f32 - f as f32).abs() * rest;
                    let d = s.x[f] - s.x[i];
                    let st = d.len() - maxd;
                    if st <= 0.0 {
                        continue;
                    }
                    let dir = d.norm();
                    if let Some(b) = self.bodies.iter_mut().find(|b| b.id == bid) {
                        let r = b.q.rot(lp);
                        let mass = b.m * crate::bodies::KG_PER_M;
                        // stop it moving away along the strand, and take back most of the stretch
                        let vp = b.v + b.wv.cross(r);
                        let away = (-vp.dot(dir)).max(0.0);
                        let j = mass * (away + st / h * 0.3);
                        b.impulse(dir, j, r);
                        b.pos += dir * (st * 0.5);
                        b.wake();
                    }
                }
            }
        }
        // cloth doesn't stretch past its pins either: every point stays within its grid distance of each pin (a
        // little slack), so wind or a hard pull can't drag the sheet off its rod or make it flicker long
        if def.kind == SoftKind::Sheet {
            let s = &mut self.softs.list[si];
            let nu = s.nu.max(1);
            let pins: Vec<usize> = (0..s.x.len()).filter(|&i| s.pin[i] || Some(i) == held).collect();
            if !pins.is_empty() && pins.len() < s.x.len() {
                for i in 0..s.x.len() {
                    if s.pin[i] || Some(i) == held {
                        continue;
                    }
                    for &f in &pins {
                        let maxd = Soft::grid_dist(nu, i, f) * def.seg * SHEET_SLACK;
                        let d = s.x[i] - s.x[f];
                        let l = d.len();
                        if l > maxd && l > 1e-6 {
                            let to = s.x[f] + d * (maxd / l);
                            // move it back and stop its outward speed (keep the rest): neither springing back
                            // nor running into the limit again step after step
                            let n = d * (1.0 / l);
                            let v = s.x[i] - s.px[i];
                            let v = v - n * v.dot(n).max(0.0);
                            s.x[i] = to;
                            s.px[i] = to - v;
                        }
                    }
                }
            }
        }
        // collide with the world and with loose bodies
        let fr = def.friction;
        for i in 0..self.softs.list[si].x.len() {
            if self.softs.list[si].pin[i] {
                continue;
            }
            let p = self.softs.list[si].x[i];
            let (cx, cy, cz) = p.cell();
            let mut hit: Option<(f32, V3)> = None;
            if self.world.solid(cx, cy, cz) {
                let w = &self.world;
                let sol = |x: i32, y: i32, z: i32| w.solid(x, y, z);
                hit = Some(crate::bodies::exit_normal(&sol, cx, cy, cz, p.x / VS - cx as f32, p.y / VS - cy as f32, p.z / VS - cz as f32));
            } else {
                for b in &self.bodies {
                    if b.pos.dist_sq(p) > (b.rad + 0.1) * (b.rad + 0.1) {
                        continue;
                    }
                    let l = b.to_grid(p);
                    let (bx, by, bz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
                    if b.get(bx, by, bz) != 0 {
                        let sol = |x: i32, y: i32, z: i32| b.get(x, y, z) != 0;
                        let (dep, nl) = crate::bodies::exit_normal(&sol, bx, by, bz, l.x / VS - bx as f32, l.y / VS - by as f32, l.z / VS - bz as f32);
                        hit = Some((dep, b.q.rot(nl)));
                        break;
                    }
                }
            }
            if let Some((dep, n)) = hit {
                let s = &mut self.softs.list[si];
                s.x[i] += n * (dep + 0.002);
                // friction: lose sliding speed along the surface
                let v = s.x[i] - s.px[i];
                let vn = n * v.dot(n);
                let vt = v - vn;
                let _ = vn;
                s.px[i] = s.x[i] - vt * (1.0 - fr);
            }
        }
        // tearing: links pulled far past their length snap
        if def.tear > 0.0 {
            let s = &mut self.softs.list[si];
            let before = s.links.len();
            let (x, tear) = (&s.x, def.tear);
            // the links at a held point slip from the hand instead (see `GRIP_SLIP`): a grab never tears
            let hp = held.map_or(u32::MAX, |h| h as u32);
            s.links.retain(|l| l.kind != 0 || l.a == hp || l.b == hp || x[l.a as usize].dist(x[l.b as usize]) < l.rest * tear);
            let gone = before - s.links.len();
            if gone > 0 {
                // a snapped stretch link takes its bend links with it
                let alive: std::collections::HashSet<(u32, u32)> = s.links.iter().filter(|l| l.kind == 0).map(|l| (l.a.min(l.b), l.a.max(l.b))).collect();
                if s.nv == 1 {
                    s.links.retain(|l| l.kind != 1 || (alive.contains(&(l.a.min(l.b), l.a.min(l.b) + 1)) && alive.contains(&(l.a.min(l.b) + 1, l.a.max(l.b)))));
                }
                self.softs.torn += gone as u32;
            }
        }
    }

    /// Nearest soft point to the ray from `o` along `d` within `max` m and `r` m of the ray: (soft, point, t).
    pub fn ray_soft(&self, o: V3, d: V3, max: f32, r: f32) -> Option<(usize, usize, f32)> {
        let mut best: Option<(usize, usize, f32)> = None;
        for (si, s) in self.softs.list.iter().enumerate() {
            let rr = r + SOFTS[s.def].radius;
            for (i, &p) in s.x.iter().enumerate() {
                let t = (p - o).dot(d);
                if t < 0.0 || t > max {
                    continue;
                }
                if (p - o - d * t).len() < rr && best.map_or(true, |b| t < b.2) {
                    best = Some((si, i, t));
                }
            }
        }
        best
    }

    /// Grab the soft point under the crosshair. Returns whether one was grabbed.
    pub fn grab_soft(&mut self, max: f32) -> bool {
        let Some((si, i, t)) = self.ray_soft(self.cam_pos, self.cam_dir, max, 0.06) else { return false };
        self.softs.held = Some((si, i, t.max(0.6)));
        self.fx.grab();
        true
    }

    /// Let go of a held soft point, giving it `v` m/s.
    pub fn release_soft(&mut self, v: V3) {
        if let Some((si, i, _)) = self.softs.held.take() {
            if let Some(s) = self.softs.list.get_mut(si) {
                if i < s.x.len() {
                    // the whole thing moves with the throw, the held point most
                    let n = s.x.len();
                    for k in 0..n {
                        let w = if k == i { 1.0 } else { 0.35 };
                        s.px[k] = s.px[k] - v * (w / 60.0);
                    }
                }
            }
            self.fx.drop();
        }
    }

    /// A flame (or anything hot) puts `j` joules into soft points within `r` of `p`; points past their row's `burn_j`
    /// burn through (their links go).
    pub fn heat_softs(&mut self, p: V3, r: f32, j: f32) -> bool {
        let mut any = false;
        let mut burnt = 0;
        for s in &mut self.softs.list {
            let def = SOFTS[s.def];
            if def.burn_j <= 0.0 {
                continue;
            }
            let mut gone: Vec<u32> = Vec::new();
            for (i, &x) in s.x.iter().enumerate() {
                let d = x.dist(p);
                if d < r + def.radius {
                    s.heat[i] += j * (1.0 - d / (r + def.radius)).max(0.2);
                    any = true;
                    if s.heat[i] >= def.burn_j {
                        gone.push(i as u32);
                        s.heat[i] = 0.0;
                    }
                }
            }
            if !gone.is_empty() {
                s.links.retain(|l| !gone.contains(&l.a) && !gone.contains(&l.b));
                burnt += gone.len();
            }
        }
        if burnt > 0 {
            self.softs.burnt += burnt as u32;
            self.fx.fire(p, 4, 1.0, false);
        }
        any
    }

    /// Wind (from `gasgun::blow`): push soft points in the cone by the jet's speed `v(t)`.
    pub(crate) fn blow_softs(&mut self, o: V3, d: V3, len: f32, speed: impl Fn(f32) -> f32, cone: impl Fn(f32) -> f32, dt: f32) {
        for s in &mut self.softs.list {
            let def = SOFTS[s.def];
            // area each point catches: a sheet's square, a strand's thickness times its spacing
            // drag coefficient × area: a sheet mostly lets the wind slide along it (it only catches what hits it
            // square on, and it ripples out of the way), a strand is a cylinder across the flow
            let area = match def.kind {
                SoftKind::Sheet => def.seg * def.seg * SHEET_CD,
                _ => def.seg * def.radius * 2.0,
            };
            for i in 0..s.x.len() {
                if s.pin[i] {
                    continue;
                }
                let p = s.x[i];
                let t = (p - o).dot(d);
                if t <= 0.0 || t > len + 0.2 || (p - o - d * t).len() > cone(t) {
                    continue;
                }
                let v = speed(t);
                let pv = (s.x[i] - s.px[i]) / dt.max(1e-4);
                let rel = (v - pv.dot(d)).max(0.0);
                let f = 0.5 * 1.2 * rel * rel * area;
                // cloth never takes up more than part of the wind's speed in one step: it flutters, not snaps
                let dv = (f / def.mass * dt).min(rel * 0.35);
                // as a change of velocity: move the previous position back
                s.px[i] -= d * (dv * dt);
            }
        }
    }

    /// A blast pushes soft points out from `c` (`imp` m/s at the centre, none past `r`).
    pub fn blast_softs(&mut self, c: V3, r: f32, imp: f32) {
        for s in &mut self.softs.list {
            for i in 0..s.x.len() {
                let d = s.x[i] - c;
                let l = d.len();
                if l < r && !s.pin[i] {
                    let k = imp * (1.0 - l / r);
                    s.px[i] -= d.norm() * (k / 60.0);
                }
            }
        }
    }
}

// ---------------- drawing ----------------

/// One drawn piece of a soft thing: a box or cylinder (0 box, 1 cylinder along `ax[1]`, 2 sphere) with centre and
/// scaled axes (full extents), and colour (sRGB).
#[derive(Clone, Copy, Debug)]
pub struct SoftPiece {
    pub c: V3,
    pub ax: [V3; 3],
    pub shape: u8,
    pub col: u32,
}

fn basis(y: V3) -> (V3, V3) {
    let a = if y.y.abs() < 0.9 { V3::Y } else { v3(1.0, 0.0, 0.0) };
    let x = y.cross(a).norm();
    let z = x.cross(y).norm();
    (x, z)
}

impl Game {
    /// Pieces to draw every soft thing this frame.
    pub fn soft_pieces(&self, out: &mut Vec<SoftPiece>) {
        for s in &self.softs.list {
            let def = SOFTS[s.def];
            match def.kind {
                SoftKind::Strand | SoftKind::Chain => {
                    for (k, l) in s.links.iter().filter(|l| l.kind == 0).enumerate() {
                        let (a, b) = (s.x[l.a as usize], s.x[l.b as usize]);
                        let d = b - a;
                        let len = d.len();
                        if len < 1e-4 {
                            continue;
                        }
                        let y = d / len;
                        let (x, z) = basis(y);
                        if def.kind == SoftKind::Chain {
                            // alternate links turned a quarter turn: an oval ring drawn as a flat box
                            let (w, t) = (def.radius, def.radius * 0.3);
                            let (x, z) = if k % 2 == 0 { (x, z) } else { (z, -x) };
                            out.push(SoftPiece { c: a + d * 0.5, ax: [x * w, y * (len * 1.35), z * t], shape: 0, col: def.color });
                        } else {
                            let w = def.radius;
                            out.push(SoftPiece { c: a + d * 0.5, ax: [x * w, y * (len * 1.1), z * w], shape: 1, col: def.color });
                        }
                    }
                }
                SoftKind::Sheet => {
                    let (nu, nv) = (s.nu, s.nv);
                    let has = |a: usize, b: usize| s.links.iter().any(|l| l.kind == 0 && ((l.a as usize == a && l.b as usize == b) || (l.a as usize == b && l.b as usize == a)));
                    for j in 0..nv.saturating_sub(1) {
                        for i in 0..nu.saturating_sub(1) {
                            let (p00, p10, p01, p11) = (j * nu + i, j * nu + i + 1, (j + 1) * nu + i, (j + 1) * nu + i + 1);
                            // a torn or burnt square is a hole
                            if !(has(p00, p10) && has(p00, p01)) {
                                continue;
                            }
                            let (a, b, c, d) = (s.x[p00], s.x[p10], s.x[p01], s.x[p11]);
                            let u = ((b - a) + (d - c)) * 0.5;
                            let v = ((c - a) + (d - b)) * 0.5;
                            let n = u.cross(v);
                            if n.len() < 1e-6 {
                                continue;
                            }
                            let ny = n.norm();
                            let ux = u.norm();
                            let vz = ux.cross(ny) * -1.0;
                            let shade = if (i + j) % 2 == 0 { def.color } else { darken(def.color) };
                            out.push(SoftPiece { c: (a + b + c + d) * 0.25, ax: [ux * (u.len() * 1.04), ny * def.radius, vz * (v.len() * 1.04)], shape: 0, col: shade });
                        }
                    }
                }
                SoftKind::Blob => {
                    // an ellipsoid through the shell's extent along the world axes: squashes flat on the floor
                    let n = s.nu;
                    let mut lo = v3(f32::MAX, f32::MAX, f32::MAX);
                    let mut hi = v3(f32::MIN, f32::MIN, f32::MIN);
                    for &p in &s.x[..n] {
                        lo = v3(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
                        hi = v3(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
                    }
                    let e = hi - lo;
                    out.push(SoftPiece { c: (lo + hi) * 0.5, ax: [v3(e.x, 0.0, 0.0), v3(0.0, e.y, 0.0), v3(0.0, 0.0, e.z)], shape: 2, col: def.color });
                }
            }
        }
    }
}

fn darken(c: u32) -> u32 {
    let r = ((c >> 16) & 255) * 85 / 100;
    let g = ((c >> 8) & 255) * 85 / 100;
    let b = (c & 255) * 85 / 100;
    (r << 16) | (g << 8) | b
}

// ---------------- debug ----------------

fn dbg_strain(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for s in &g.softs.list {
        for l in s.links.iter().filter(|l| l.kind == 0) {
            if out.len() >= v.budget {
                return;
            }
            let (a, b) = (s.x[l.a as usize], s.x[l.b as usize]);
            let p = (a + b) * 0.5;
            if v.sees(p) {
                out.push(Mark { p, q: crate::math::Quat::IDENTITY, s: 0.025, v: a.dist(b) / l.rest.max(1e-4) - 1.0 });
            }
        }
    }
}

fn dbg_inspect(_g: &Game, _t: Target, _out: &mut Vec<(String, String)>) {}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Soft",
    bit: crate::probe::sys::SOFT,
    fields: &[FieldDef { id: "strain", name: "Link strain (stretch past rest)", unit: "0..0.5", lo: 0.0, hi: 0.5, ramp: Ramp::Seq, sample: dbg_strain }],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "soft things", unit: "", get: |g| g.softs.list.len() as f32 },
        CounterDef { name: "points", unit: "", get: |g| g.softs.points() as f32 },
        CounterDef { name: "links", unit: "", get: |g| g.softs.list.iter().map(|s| s.links.len()).sum::<usize>() as f32 },
        CounterDef { name: "links torn", unit: "", get: |g| g.softs.torn as f32 },
        CounterDef { name: "points burnt", unit: "", get: |g| g.softs.burnt as f32 },
    ],
    inspect: dbg_inspect,
};
