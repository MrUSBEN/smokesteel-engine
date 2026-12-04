//! Electricity, as table columns. Every material says how well it conducts (`sigma`), water held in a voxel adds to
//! that (`moisture`), a power source holds itself at its `volts` against the earth (`earth`: the bedrock under
//! everything) through its own resistance, and the code below only solves the circuit those columns make:
//!
//! - every conducting voxel joined to a source is a node; neighbours are joined by the series conductance of their
//!   two half cells; a node touching earth leaks to it; the potentials are found by over-relaxed Gauss-Seidel,
//!   warm-started from the last solve so a long wire settles over a few ticks;
//! - current through a voxel heats it by I²R (`thermal`), so a short through a thin conductor glows and melts and a
//!   shorted source warms itself;
//! - a person touching a live voxel takes current through their body to the ground (`BODY_R`): it burns where it
//!   enters and drops them past `SHOCK_DROP` amps;
//! - a high enough voltage arcs across air (`BREAKDOWN` volts per metre) to the nearest grounded thing, heating both
//!   ends like a flame.

use std::collections::HashMap;

use crate::game::Game;
use crate::material::material;
use crate::math::{v3, V3};
use crate::probe::{cell_pos, world_mark, CounterDef, FieldDef, Mark, Ramp, Shape, ShapeDef, SystemDebug, Target, View};
use crate::world::{idx, in_bounds, xyz, VS};

/// Seconds between circuit ticks.
pub const ELEC_TICK: f32 = 0.1;
/// Seconds between rebuilding the network (what is connected, how wet it is).
const REBUILD: f32 = 0.5;
/// Most nodes in the solved network.
const MAX_NODES: usize = 40_000;
/// Over-relaxation and sweeps per tick.
const OMEGA: f64 = 1.85;
const SWEEPS: usize = 40;
/// Conductance (S) of one source voxel to its own voltage: its internal resistance (20 ohms a voxel), which limits
/// what a short can draw. That loss is the supply's, behind the terminal, so it heats nothing here.
pub const SOURCE_G: f32 = 0.05;
/// Conductance (S) of a face against the earth.
const EARTH_G: f32 = 1.0;
/// Extra conductivity (S/m) of a voxel soaked to what it holds.
pub const WET_SIGMA: f32 = 30.0;
/// A person's resistance hand to ground (ohms), the current that drops them, and the least that is felt.
pub const BODY_R: f32 = 1500.0;
pub const SHOCK_DROP: f32 = 0.1;
const SHOCK_FELT: f32 = 0.01;
/// Air breaks down at this field (V/m, on the game's scale) and voltage arcs need at least `ARC_MIN`.
pub const BREAKDOWN: f32 = 30_000.0;
const ARC_MIN: f32 = 1000.0;
/// An arc's plasma: temperature and conductance as a flame (see `heat::flame_world`).
const ARC_T: f32 = 6000.0;
const ARC_H: f32 = 0.25;

#[derive(Default)]
pub struct Electric {
    /// Source cells, found by one scan then kept as voxels are placed.
    pub sources: Vec<usize>,
    scanned: bool,
    /// The network: node cells, their conductances to each neighbour node (index, S), to their source and to earth.
    pub cells: Vec<usize>,
    pub node: HashMap<usize, u32>,
    links: Vec<Vec<(u32, f32)>>,
    src: Vec<(f32, f32)>,
    earth: Vec<f32>,
    /// Connected piece each node is in, and how many pieces.
    comp: Vec<u32>,
    ncomp: usize,
    /// Material each node was built from (a changed cell means rebuild).
    built_m: Vec<u8>,
    /// Potentials (V), kept between rebuilds by cell.
    pub v: Vec<f64>,
    /// Heat (W) each node dissipated in the last tick, and the current (A) through it.
    pub power: Vec<f32>,
    pub amps: Vec<f32>,
    pub last_v: HashMap<usize, f64>,
    pub t: f32,
    rebuild_t: f32,
    dirty: bool,
    /// Arcs drawn this tick (from, to) and how long each has left to show.
    pub arcs: Vec<(V3, V3, f32)>,
    arc_rr: usize,
    pub total_w: f32,
    pub shocks: u32,
}

impl Game {
    /// Heat (W) the circuit dissipated last tick in cells inside the box `lo..hi` (cells, exclusive).
    pub fn power_in(&self, lo: (i32, i32, i32), hi: (i32, i32, i32)) -> f32 {
        let mut w = 0.0;
        for (n, &k) in self.elec.cells.iter().enumerate() {
            let (x, y, z) = crate::world::xyz(k);
            if x >= lo.0 && y >= lo.1 && z >= lo.2 && x < hi.0 && y < hi.1 && z < hi.2 {
                w += self.elec.power.get(n).copied().unwrap_or(0.0);
            }
        }
        w
    }

    /// Conductivity (S/m) of world cell `k` as it is now: its material's plus what its water adds.
    pub fn sigma_of(&self, k: usize) -> f32 {
        let mt = material(self.world.mat[k]);
        let mut s = mt.sigma;
        if mt.absorb > 0.0 {
            let w = self.wet_of(k);
            if w > 0.0 {
                s += WET_SIGMA * (w / mt.absorb).min(1.0);
            }
        }
        s
    }

    /// Note a voxel placed at world cell `k`: a new source, or something the network should take in.
    pub fn elec_note(&mut self, k: usize) {
        let mt = material(self.world.mat[k]);
        if mt.volts != 0.0 && !self.elec.sources.contains(&k) {
            self.elec.sources.push(k);
        }
        if mt.sigma > 0.0 {
            self.elec.dirty = true;
        }
    }

    /// Potential (V) of world cell `k` (0 when it is not live).
    pub fn volts_at(&self, k: usize) -> f32 {
        self.elec.node.get(&k).map(|&n| self.elec.v[n as usize] as f32).unwrap_or(0.0)
    }

    fn elec_rebuild(&mut self) {
        let e = &mut self.elec;
        for (i, &k) in e.cells.iter().enumerate() {
            e.last_v.insert(k, e.v[i]);
        }
        e.cells.clear();
        e.node.clear();
        e.links.clear();
        e.src.clear();
        e.earth.clear();
        e.built_m.clear();
        e.dirty = false;
        let srcs: Vec<usize> = self.elec.sources.iter().copied().filter(|&k| material(self.world.mat[k]).volts != 0.0).collect();
        self.elec.sources = srcs.clone();
        // flood out from the sources through everything that conducts
        let mut queue = srcs;
        for &k in &queue {
            let n = self.elec.cells.len() as u32;
            self.elec.node.insert(k, n);
            self.elec.cells.push(k);
        }
        let mut qi = 0;
        while qi < queue.len() && self.elec.cells.len() < MAX_NODES {
            let k = queue[qi];
            qi += 1;
            let (x, y, z) = xyz(k);
            for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (a, b, c) = (x + dx, y + dy, z + dz);
                if !in_bounds(a, b, c) {
                    continue;
                }
                let j = idx(a, b, c);
                if self.elec.node.contains_key(&j) {
                    continue;
                }
                let mj = self.world.mat[j];
                if mj == 0 || material(mj).earth || self.sigma_of(j) <= 0.0 {
                    continue;
                }
                let n = self.elec.cells.len() as u32;
                self.elec.node.insert(j, n);
                self.elec.cells.push(j);
                queue.push(j);
            }
        }
        let n = self.elec.cells.len();
        let mut links = vec![Vec::new(); n];
        let mut src = vec![(0.0, 0.0); n];
        let mut earth = vec![0.0; n];
        let mut built = vec![0u8; n];
        let mut v = vec![0.0f64; n];
        for i in 0..n {
            let k = self.elec.cells[i];
            let m = self.world.mat[k];
            let mt = material(m);
            built[i] = m;
            let gi = self.sigma_of(k) * VS;
            if mt.volts != 0.0 {
                src[i] = (SOURCE_G, mt.volts);
            }
            v[i] = self.elec.last_v.get(&k).copied().unwrap_or(if mt.volts != 0.0 { mt.volts as f64 } else { 0.0 });
            let (x, y, z) = xyz(k);
            for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (a, b, c) = (x + dx, y + dy, z + dz);
                if !in_bounds(a, b, c) {
                    continue;
                }
                let j = idx(a, b, c);
                if let Some(&nj) = self.elec.node.get(&j) {
                    let gj = self.sigma_of(j) * VS;
                    links[i].push((nj, 2.0 * gi * gj / (gi + gj).max(1e-9)));
                } else if material(self.world.mat[j]).earth {
                    earth[i] += EARTH_G.min(gi);
                }
            }
        }
        // connected pieces, for the solver's whole-piece correction
        let mut comp = vec![u32::MAX; n];
        let mut ncomp = 0;
        let mut stack = Vec::new();
        for s0 in 0..n {
            if comp[s0] != u32::MAX {
                continue;
            }
            comp[s0] = ncomp as u32;
            stack.push(s0);
            while let Some(i) = stack.pop() {
                for &(j, _) in &links[i] {
                    if comp[j as usize] == u32::MAX {
                        comp[j as usize] = ncomp as u32;
                        stack.push(j as usize);
                    }
                }
            }
            ncomp += 1;
        }
        let e = &mut self.elec;
        e.comp = comp;
        e.ncomp = ncomp;
        e.links = links;
        e.src = src;
        e.earth = earth;
        e.built_m = built;
        e.v = v;
        e.power = vec![0.0; n];
        e.amps = vec![0.0; n];
        if e.last_v.len() > 4 * MAX_NODES {
            e.last_v.clear();
        }
    }

    pub(crate) fn update_electric(&mut self, dt: f32) {
        for a in &mut self.elec.arcs {
            a.2 -= dt;
        }
        self.elec.arcs.retain(|a| a.2 > 0.0);
        self.elec.t += dt;
        self.elec.rebuild_t += dt;
        if self.elec.t < ELEC_TICK {
            return;
        }
        let tick = self.elec.t;
        self.elec.t = 0.0;
        if !self.elec.scanned {
            self.elec.scanned = true;
            let hot: Vec<u8> = (0..crate::material::MATERIALS.len() as u8).filter(|&m| material(m).volts != 0.0).collect();
            if !hot.is_empty() {
                for (k, &m) in self.world.mat.iter().enumerate() {
                    if hot.contains(&m) {
                        self.elec.sources.push(k);
                    }
                }
            }
            self.elec.dirty = true;
        }
        if self.elec.sources.is_empty() {
            if !self.elec.cells.is_empty() {
                self.elec_rebuild();
            }
            return;
        }
        // a node that changed since it was built (cut, melted) means the network is stale
        let changed = self.elec.cells.iter().zip(&self.elec.built_m).any(|(&k, &m)| self.world.mat[k] != m);
        if changed {
            // a live conductor cut or melted through: the current snaps with a shower of blue-white sparks
            let mut at: Vec<V3> = Vec::new();
            for (i, (&k, &m)) in self.elec.cells.iter().zip(&self.elec.built_m).enumerate() {
                if self.world.mat[k] != m && self.elec.amps.get(i).copied().unwrap_or(0.0) > 0.2 && at.len() < 4 {
                    at.push(cell_pos(k));
                }
            }
            for p in at {
                self.fx.sparks(p, 16, 0xbfe0ff, 2.2, v3(0.0, 1.0, 0.0));
                self.fx.noise(0.08, crate::fx::Filter::High, 2800.0, 0.3);
            }
        }
        if self.elec.dirty || changed || self.elec.rebuild_t >= REBUILD {
            self.elec.rebuild_t = 0.0;
            self.elec_rebuild();
        }
        let n = self.elec.cells.len();
        if n == 0 {
            return;
        }
        // solve: G v = I, over-relaxed Gauss-Seidel from the last answer
        {
            let e = &mut self.elec;
            let mut num = vec![0.0f64; e.ncomp];
            let mut den = vec![0.0f64; e.ncomp];
            for sweep in 0..SWEEPS {
                // Gauss-Seidel is slow to move a whole piece up or down together (a wire hung off a source settles
                // its shape fast, its level slowly), so every few sweeps shift each piece by what its total
                // residual asks for
                if sweep % 4 == 0 {
                    num.iter_mut().for_each(|x| *x = 0.0);
                    den.iter_mut().for_each(|x| *x = 0.0);
                    for i in 0..n {
                        let (gs, vs) = e.src[i];
                        let ge = e.earth[i] as f64;
                        // links cancel over a piece; what is left is what flows to the source and the earth
                        let c = e.comp[i] as usize;
                        num[c] += gs as f64 * (vs as f64 - e.v[i]) - ge * e.v[i];
                        den[c] += gs as f64 + ge;
                    }
                    for i in 0..n {
                        let c = e.comp[i] as usize;
                        if den[c] > 0.0 {
                            e.v[i] += num[c] / den[c];
                        }
                    }
                }
                for i in 0..n {
                    let (gs, vs) = e.src[i];
                    let mut diag = gs as f64 + e.earth[i] as f64;
                    let mut rhs = gs as f64 * vs as f64;
                    for &(j, g) in &e.links[i] {
                        diag += g as f64;
                        rhs += g as f64 * e.v[j as usize];
                    }
                    if diag > 0.0 {
                        let new = rhs / diag;
                        e.v[i] += OMEGA * (new - e.v[i]);
                    }
                }
            }
        }
        // Joule heat: each face's I²R split between its two cells, and half the earth contact's
        let mut total = 0.0;
        let freeze_heat = self.is_frozen(crate::probe::sys::THERMAL);
        for i in 0..n {
            let e = &self.elec;
            let vi = e.v[i];
            let mut p = 0.0f64;
            let mut a = 0.0f64;
            for &(j, g) in &e.links[i] {
                let d = vi - e.v[j as usize];
                p += 0.5 * g as f64 * d * d;
                a += 0.5 * (g as f64 * d).abs();
            }
            a += (e.earth[i] as f64 * vi).abs() + (e.src[i].0 as f64 * (e.src[i].1 as f64 - vi)).abs() * 0.5;
            // the contact with the earth: half its heat is in this voxel, half in the ground
            p += 0.5 * e.earth[i] as f64 * vi * vi;
            let p = p as f32;
            self.elec.amps[i] = a as f32;
            self.elec.power[i] = p;
            total += p;
            if p > 0.5 && !freeze_heat {
                let k = self.elec.cells[i];
                self.add_heat_world(k, p * crate::thermal::THERM_SPEED * tick);
            }
        }
        self.elec.total_w = total;
        self.elec_shocks(tick);
        self.elec_arcs(tick);
    }

    /// People touching a live voxel take current through themselves to the ground.
    fn elec_shocks(&mut self, tick: f32) {
        let mut hits: Vec<(usize, V3, f32)> = Vec::new();
        for ci in 0..self.chars.len() {
            let c = &self.chars[ci];
            if c.dead() {
                continue;
            }
            let mut best = (0.0f32, V3::ZERO);
            for part in &c.parts {
                if part.n == 0 {
                    continue;
                }
                let p = part.x();
                let (x, y, z) = p.cell();
                for (dx, dy, dz) in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1), (0, -2, 0)] {
                    let (a, b, cc) = (x + dx, y + dy, z + dz);
                    if !in_bounds(a, b, cc) {
                        continue;
                    }
                    let v = self.volts_at(idx(a, b, cc)).abs();
                    if v > best.0 {
                        best = (v, p);
                    }
                }
            }
            let amps = best.0 / BODY_R;
            if amps >= SHOCK_FELT {
                hits.push((ci, best.1, amps));
            }
        }
        for (ci, p, amps) in hits {
            self.elec.shocks += 1;
            // entry burn: the current's heat where it goes in (I²R of the skin, at the game's heat pace)
            let hu = (amps * 40.0).min(6.0);
            self.heat_char(ci, p, 0.12, hu * tick * 4.0, hu);
            if amps >= SHOCK_DROP && self.chars[ci].conscious {
                self.chars[ci].collapse("electrocuted");
                self.events.log(self.now, "Electric", "shock", p, || format!("a person was electrocuted ({amps:.2} A)"));
                self.fx.sparks(p, 12, 0xbfe0ff, 2.5, v3(0.0, 1.0, 0.0));
            }
        }
    }

    /// High voltage arcs across air to the nearest grounded thing within its reach.
    fn elec_arcs(&mut self, tick: f32) {
        let n = self.elec.cells.len();
        if n == 0 {
            return;
        }
        let mut done = 0;
        let mut tries = 0;
        while done < 6 && tries < n.min(400) {
            tries += 1;
            self.elec.arc_rr = (self.elec.arc_rr + 1) % n;
            let i = self.elec.arc_rr;
            let vi = self.elec.v[i] as f32;
            if vi.abs() < ARC_MIN {
                continue;
            }
            let k = self.elec.cells[i];
            let (x, y, z) = xyz(k);
            // only surface voxels arc
            let open = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(dx, dy, dz)| in_bounds(x + dx, y + dy, z + dz) && self.world.mat[idx(x + dx, y + dy, z + dz)] == 0);
            if !open {
                continue;
            }
            done += 1;
            let reach = vi.abs() / BREAKDOWN;
            let rc = (reach / VS).ceil() as i32;
            let a = cell_pos(k);
            let mut best: Option<(f32, V3, Option<usize>)> = None;
            for dz in -rc..=rc {
                for dy in -rc..=rc {
                    for dx in -rc..=rc {
                        let (cx, cy, cz) = (x + dx, y + dy, z + dz);
                        if !in_bounds(cx, cy, cz) || (dx.abs() <= 1 && dy.abs() <= 1 && dz.abs() <= 1) {
                            continue;
                        }
                        let j = idx(cx, cy, cz);
                        let mj = self.world.mat[j];
                        if mj == 0 {
                            continue;
                        }
                        let mt = material(mj);
                        if !mt.earth && self.sigma_of(j) <= 0.0 {
                            continue;
                        }
                        // what it would jump to must sit at a much lower potential
                        let vj = self.volts_at(j);
                        let dv = (vi - vj).abs();
                        let b = cell_pos(j);
                        let d = a.dist(b);
                        if dv < vi.abs() * 0.5 || d > dv / BREAKDOWN {
                            continue;
                        }
                        if best.map_or(true, |bb| d < bb.0) && self.air_between(a, b) {
                            best = Some((d, b, Some(j)));
                        }
                    }
                }
            }
            // people within reach draw it too
            for c in &self.chars {
                if c.dead() {
                    continue;
                }
                for part in &c.parts {
                    if part.n == 0 {
                        continue;
                    }
                    let b = part.x();
                    let d = a.dist(b);
                    if d < reach && best.map_or(true, |bb| d < bb.0) && self.air_between(a, b) {
                        best = Some((d, b, None));
                    }
                }
            }
            let Some((_, b, j)) = best else { continue };
            self.elec.arcs.push((a, b, 0.12));
            // the terminal is built for it (heavy contacts): only the struck end takes the arc's heat
            match j {
                Some(j) => {
                    self.flame_world(j, ARC_T, ARC_H, tick);
                }
                None => {
                    if let Some(ci) = self.chars.iter().position(|c| c.parts.iter().any(|p| p.n > 0 && p.x().dist_sq(b) < 1e-6)) {
                        self.heat_char(ci, b, 0.15, 3.0, 6.0);
                        if self.chars[ci].conscious {
                            self.chars[ci].collapse("struck by an arc");
                            self.events.log(self.now, "Electric", "arc", b, || "an arc struck a person".to_string());
                        }
                    }
                }
            }
            // the arc itself: a jagged run of sparks and a crack
            let steps = ((a.dist(b) / 0.04) as usize).clamp(2, 24);
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let jit = if s == 0 || s == steps { V3::ZERO } else { v3(self.fx.rng.f() - 0.5, self.fx.rng.f() - 0.5, self.fx.rng.f() - 0.5) * 0.05 };
                self.fx.sparks(a + (b - a) * t + jit, 1, 0xcfe6ff, 0.3, v3(0.0, 1.0, 0.0));
            }
            if self.playing && self.cam_pos.dist(a) < 15.0 {
                self.fx.noise(0.05, crate::fx::Filter::High, 2500.0, 0.25);
            }
        }
    }

    /// Nothing solid on the straight line from `a` to `b` (their own cells aside).
    fn air_between(&self, a: V3, b: V3) -> bool {
        let d = b - a;
        let len = d.len();
        let steps = ((len / (VS * 0.5)).ceil() as usize).max(1);
        let (ka, kb) = (a.cell(), b.cell());
        for s in 1..steps {
            let c = (a + d * (s as f32 / steps as f32)).cell();
            if c == ka || c == kb {
                continue;
            }
            if self.world.get(c.0, c.1, c.2) != 0 {
                return false;
            }
        }
        true
    }
}

// ---------------- debug ----------------

fn dbg_volts(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (i, &k) in g.elec.cells.iter().enumerate() {
        if out.len() >= v.budget {
            break;
        }
        let m = world_mark(k, g.elec.v[i].abs() as f32);
        if v.sees(m.p) {
            out.push(m);
        }
    }
}

fn dbg_power(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (i, &k) in g.elec.cells.iter().enumerate() {
        if out.len() >= v.budget {
            break;
        }
        let p = g.elec.power.get(i).copied().unwrap_or(0.0);
        if p > 0.01 {
            let m = world_mark(k, p.log10());
            if v.sees(m.p) {
                out.push(m);
            }
        }
    }
}

fn dbg_arcs(g: &Game, v: &View, out: &mut Vec<Shape>) {
    for &(a, b, _) in &g.elec.arcs {
        if v.sees(a) {
            out.push(Shape::Line { a, b, col: [0.7, 0.85, 1.0] });
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    let Target::World(k) = t else { return };
    let mt = material(g.world.mat[k]);
    let s = g.sigma_of(k);
    if s > 0.0 || mt.volts != 0.0 || mt.earth {
        out.push(("conducts".into(), format!("{s:.1} S/m{}{}", if s > mt.sigma { " (wet)" } else { "" }, if mt.volts != 0.0 { format!(" · {:.0} V source", mt.volts) } else if mt.earth { " · earth".into() } else { String::new() })));
    }
    if let Some(&n) = g.elec.node.get(&k) {
        out.push(("live".into(), format!("{:.1} V · {:.1} W", g.elec.v[n as usize], g.elec.power.get(n as usize).copied().unwrap_or(0.0))));
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Electric",
    bit: crate::probe::sys::ELECTRIC,
    fields: &[
        FieldDef { id: "volts", name: "Potential (V)", unit: "V", lo: 0.0, hi: 250.0, ramp: Ramp::Seq, sample: dbg_volts },
        FieldDef { id: "watts", name: "Joule heat (log10 W)", unit: "0.01..10 kW", lo: -2.0, hi: 4.0, ramp: Ramp::Seq, sample: dbg_power },
    ],
    vectors: &[],
    shapes: &[ShapeDef { id: "arcs", name: "Arcs", collect: dbg_arcs }],
    counters: &[
        CounterDef { name: "sources", unit: "", get: |g| g.elec.sources.len() as f32 },
        CounterDef { name: "live voxels", unit: "", get: |g| g.elec.cells.len() as f32 },
        CounterDef { name: "power", unit: "W", get: |g| g.elec.total_w },
        CounterDef { name: "arcs showing", unit: "", get: |g| g.elec.arcs.len() as f32 },
        CounterDef { name: "shocks", unit: "", get: |g| g.elec.shocks as f32 },
    ],
    inspect: dbg_inspect,
};
