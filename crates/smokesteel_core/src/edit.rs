//! Edit mode (ENGINE-SPEC `[editmode]`): world building as commands. Every edit is an `Op` sent as `Cmd::Edit`, so it
//! records, replays and (later) travels to other players like any input; each applied op keeps the cells it changed
//! so `Cmd::Undo` / `Cmd::Redo` can put them back. Brushes fill, carve, paint or smooth a box, sphere or cylinder;
//! ground tools raise, lower, flatten or smooth natural ground; extrude pushes a face out; copy/paste moves regions
//! (rotated, mirrored) and saves them as prefabs. A mirror plane repeats every brush on the other side.
use crate::game::Game;
use crate::material::{class, material};
use crate::world::in_bounds;

/// Most cells one op may change (a 128³ box is 2M; keeps undo memory and the frame bounded).
pub const MAX_CELLS: usize = 4_000_000;
/// Undo history is trimmed (oldest first) past this many stored cells (~16 B each: 256 MB).
pub const UNDO_CELLS: usize = 16_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Box,
    Sphere,
    Cylinder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Put material into empty cells.
    Fill,
    /// Empty solid cells.
    Carve,
    /// Change the material of solid cells only.
    Paint,
    /// Round off: a cell becomes solid or empty by its neighbours.
    Smooth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroundKind {
    Raise,
    Lower,
    /// Level the ground in the disc to the height under its centre.
    Flatten,
    Smooth,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// A brush over cells `lo..hi` (exclusive); spheres and cylinders are inscribed in the box (cylinder axis is y).
    Brush { shape: Shape, mode: Mode, mat: u8, lo: [i32; 3], hi: [i32; 3] },
    /// Natural ground in a disc of radius `r` cells around column `c` (x, z; y is where the cursor hit).
    Ground { kind: GroundKind, mat: u8, c: [i32; 3], r: i32, step: i32 },
    /// Push the solid face at `c` (normal `n`) out by `d` cells over a disc of radius `r`.
    Extrude { c: [i32; 3], n: [i32; 3], r: i32, d: i32 },
    /// Copy cells `lo..hi` into the clipboard (changes nothing in the world).
    Copy { lo: [i32; 3], hi: [i32; 3] },
    /// Paste the clipboard with its low corner at `at`, turned `rot` quarter turns around y, mirrored in x first.
    Paste { at: [i32; 3], rot: u8, mirror: bool, air: bool },
    /// Mirror plane for later brushes: cells at x and 2·p − 1 − x match (None turns it off).
    Mirror(Option<i32>),
    /// Place, change or (None) remove building `id` (`buildings.rs`); a new id is `game.buildings.len()`.
    Building { id: u16, plan: Option<crate::buildings::Plan> },
}

/// One step of undo history.
enum Step {
    Cells(Vec<(i32, i32, i32, u8)>),
    Building { id: u16, before: Option<crate::buildings::Plan>, after: Option<crate::buildings::Plan> },
}

impl Step {
    fn cells(&self) -> usize {
        match self {
            Step::Cells(v) => v.len(),
            Step::Building { .. } => 1,
        }
    }
}

/// A block of cells: clipboard contents and prefabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefab {
    pub n: [i32; 3],
    /// x fastest, then z, then y.
    pub cells: Vec<u8>,
}

impl Prefab {
    pub fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        self.cells[(x + self.n[0] * (z + self.n[2] * y)) as usize]
    }
    /// Size after `rot` quarter turns.
    pub fn turned(&self, rot: u8) -> [i32; 3] {
        if rot % 2 == 1 { [self.n[2], self.n[1], self.n[0]] } else { self.n }
    }
    /// Source cell for a cell of the turned (and mirrored) block.
    fn src(&self, x: i32, y: i32, z: i32, rot: u8, mirror: bool) -> u8 {
        let [nx, _, nz] = self.n;
        let (sx, sz) = match rot % 4 {
            0 => (x, z),
            1 => (z, nz - 1 - x),
            2 => (nx - 1 - x, nz - 1 - z),
            _ => (nx - 1 - z, x),
        };
        let sx = if mirror { nx - 1 - sx } else { sx };
        self.get(sx, y, sz)
    }

    /// File form: a text header, then runs of (count u16 little endian, material u8).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("SMOKESTEEL PREFAB 1\nsize {} {} {}\n", self.n[0], self.n[1], self.n[2]).into_bytes();
        let mut i = 0;
        while i < self.cells.len() {
            let m = self.cells[i];
            let mut k = 1;
            while i + k < self.cells.len() && self.cells[i + k] == m && k < u16::MAX as usize {
                k += 1;
            }
            out.extend_from_slice(&(k as u16).to_le_bytes());
            out.push(m);
            i += k;
        }
        out
    }
    pub fn from_bytes(b: &[u8]) -> Option<Prefab> {
        let mut lines = 0;
        let mut at = 0;
        while lines < 2 {
            at += b[at..].iter().position(|&c| c == b'\n')? + 1;
            lines += 1;
        }
        let head = std::str::from_utf8(&b[..at]).ok()?;
        let mut l = head.lines();
        if l.next()? != "SMOKESTEEL PREFAB 1" {
            return None;
        }
        let v: Vec<i32> = l.next()?.strip_prefix("size ")?.split(' ').filter_map(|s| s.parse().ok()).collect();
        let n = [*v.first()?, *v.get(1)?, *v.get(2)?];
        let total = (n[0] as usize) * (n[1] as usize) * (n[2] as usize);
        let mut cells = Vec::with_capacity(total);
        for r in b[at..].chunks_exact(3) {
            let k = u16::from_le_bytes([r[0], r[1]]) as usize;
            cells.extend(std::iter::repeat(r[2]).take(k));
        }
        (cells.len() == total).then_some(Prefab { n, cells })
    }
}

/// Edit-mode state that is part of the game (replayed with it).
#[derive(Default)]
pub struct Edits {
    undo: Vec<Step>,
    redo: Vec<Step>,
    stored: usize,
    pub clipboard: Option<Prefab>,
    pub mirror: Option<i32>,
    /// Edits mark support checks (things left hanging fall). Off: build floating parts freely.
    pub no_support: bool,
    /// Cells changed by the last op (for the HUD and tests).
    pub last_cells: usize,
    pub ops: u64,
}

impl Edits {
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn history(&self) -> (usize, usize, usize) {
        (self.undo.len(), self.redo.len(), self.stored)
    }
}

/// Cells written by one op: the old value of each (in order, so undo replays them backwards) and the box they span.
struct Writer {
    log: Vec<(i32, i32, i32, u8)>,
    lo: [i32; 3],
    hi: [i32; 3],
    cells: Vec<(i32, i32, i32)>,
}

impl Writer {
    fn new() -> Self {
        Writer { log: Vec::new(), lo: [i32::MAX; 3], hi: [i32::MIN; 3], cells: Vec::new() }
    }
    fn put(&mut self, g: &mut Game, x: i32, y: i32, z: i32, m: u8) {
        if !in_bounds(x, y, z) || self.log.len() >= MAX_CELLS {
            return;
        }
        let old = g.world.get(x, y, z);
        if old == m {
            return;
        }
        self.log.push((x, y, z, old));
        g.world.set(x, y, z, m);
        self.cells.push((x, y, z));
        for (a, v) in [x, y, z].into_iter().enumerate() {
            self.lo[a] = self.lo[a].min(v);
            self.hi[a] = self.hi[a].max(v);
        }
        if m != 0 && material(m).class & class::GRAIN != 0 {
            g.world.grain_wake.push(crate::world::idx(x, y, z));
        }
    }
    /// Remesh, support and sims for everything written.
    fn finish(self, g: &mut Game, support: bool) -> Vec<(i32, i32, i32, u8)> {
        if !self.cells.is_empty() {
            g.world.mark_dirty_many(&self.cells);
            if support {
                g.world.mark_stab_box(self.lo, self.hi);
            }
        }
        self.log
    }
}

/// Materials the ground tools shape (natural ground and what lies under it).
pub fn natural(m: u8) -> bool {
    use crate::material::id::*;
    matches!(m, GRASS | SOIL | CLAY | ROCK | SAND | GRAVEL | SNOW | BASALT | STONE)
}

fn inside(shape: Shape, lo: [i32; 3], hi: [i32; 3], x: i32, y: i32, z: i32) -> bool {
    let c = |a: usize, v: i32| (v as f32 + 0.5 - (lo[a] + hi[a]) as f32 * 0.5) / ((hi[a] - lo[a]) as f32 * 0.5).max(0.5);
    match shape {
        Shape::Box => true,
        Shape::Sphere => c(0, x).powi(2) + c(1, y).powi(2) + c(2, z).powi(2) <= 1.0,
        Shape::Cylinder => c(0, x).powi(2) + c(2, z).powi(2) <= 1.0,
    }
}

impl Game {
    /// Apply one edit op (from `Cmd::Edit`) and keep it for undo.
    pub fn edit(&mut self, op: Op) {
        let mut w = Writer::new();
        match op {
            Op::Mirror(p) => {
                self.edits.mirror = p;
                return;
            }
            Op::Building { id, plan } => {
                let before = self.buildings.get(id as usize).copied().flatten();
                if self.set_building(id as usize, plan) {
                    self.push_undo(Step::Building { id, before, after: plan });
                    self.edits.ops += 1;
                }
                return;
            }
            Op::Copy { lo, hi } => {
                let n = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
                if n.iter().any(|&v| v <= 0) || (n[0] as usize) * (n[1] as usize) * (n[2] as usize) > MAX_CELLS {
                    return;
                }
                let mut cells = Vec::with_capacity((n[0] * n[1] * n[2]) as usize);
                for y in 0..n[1] {
                    for z in 0..n[2] {
                        for x in 0..n[0] {
                            cells.push(self.world.get(lo[0] + x, lo[1] + y, lo[2] + z));
                        }
                    }
                }
                self.edits.clipboard = Some(Prefab { n, cells });
                return;
            }
            Op::Brush { shape, mode, mat, lo, hi } => {
                self.brush(&mut w, shape, mode, mat, lo, hi);
                if let Some(p) = self.edits.mirror {
                    let (mlo, mhi) = ([2 * p - hi[0], lo[1], lo[2]], [2 * p - lo[0], hi[1], hi[2]]);
                    if mlo != lo || mhi != hi {
                        self.brush(&mut w, shape, mode, mat, mlo, mhi);
                    }
                }
            }
            Op::Ground { kind, mat, c, r, step } => {
                self.ground(&mut w, kind, mat, c, r, step);
                if let Some(p) = self.edits.mirror {
                    self.ground(&mut w, kind, mat, [2 * p - 1 - c[0], c[1], c[2]], r, step);
                }
            }
            Op::Extrude { c, n, r, d } => {
                self.extrude(&mut w, c, n, r, d);
                if let Some(p) = self.edits.mirror {
                    self.extrude(&mut w, [2 * p - 1 - c[0], c[1], c[2]], [-n[0], n[1], n[2]], r, d);
                }
            }
            Op::Paste { at, rot, mirror, air } => {
                let Some(cb) = self.edits.clipboard.take() else { return };
                let t = cb.turned(rot);
                for y in 0..t[1] {
                    for z in 0..t[2] {
                        for x in 0..t[0] {
                            let m = cb.src(x, y, z, rot, mirror);
                            if m != 0 || air {
                                w.put(self, at[0] + x, at[1] + y, at[2] + z, m);
                            }
                        }
                    }
                }
                self.edits.clipboard = Some(cb);
            }
        }
        let support = !self.edits.no_support;
        let log = w.finish(self, support);
        self.edits.last_cells = log.len();
        self.edits.ops += 1;
        if log.is_empty() {
            return;
        }
        self.push_undo(Step::Cells(log));
    }

    fn push_undo(&mut self, st: Step) {
        self.edits.stored += st.cells();
        self.edits.undo.push(st);
        self.edits.redo.clear();
        while self.edits.stored > UNDO_CELLS && self.edits.undo.len() > 1 {
            let old = self.edits.undo.remove(0);
            self.edits.stored -= old.cells();
        }
    }

    /// Put back the last op's cells (`Cmd::Undo`); the redo step keeps what they were.
    pub fn undo_edit(&mut self) {
        let Some(st) = self.edits.undo.pop() else { return };
        self.edits.stored -= st.cells();
        let back = self.revert(st);
        self.edits.redo.push(back);
    }
    pub fn redo_edit(&mut self) {
        let Some(st) = self.edits.redo.pop() else { return };
        let back = self.revert(st);
        self.edits.stored += back.cells();
        self.edits.undo.push(back);
    }
    /// Undo a step; returns the step that undoes the undo.
    fn revert(&mut self, st: Step) -> Step {
        match st {
            Step::Cells(log) => Step::Cells(self.replay(&log)),
            Step::Building { id, before, after } => {
                self.set_building(id as usize, before);
                Step::Building { id, before: after, after: before }
            }
        }
    }
    fn replay(&mut self, log: &[(i32, i32, i32, u8)]) -> Vec<(i32, i32, i32, u8)> {
        let mut w = Writer::new();
        for &(x, y, z, m) in log.iter().rev() {
            w.put(self, x, y, z, m);
        }
        let support = !self.edits.no_support;
        w.finish(self, support)
    }

    fn brush(&mut self, w: &mut Writer, shape: Shape, mode: Mode, mat: u8, lo: [i32; 3], hi: [i32; 3]) {
        let n = (0..3).map(|a| (hi[a] - lo[a]).max(0) as usize).product::<usize>();
        if n == 0 || n > MAX_CELLS {
            return;
        }
        if mode == Mode::Smooth {
            // decide every cell from the world as it was, then write
            let mut out = Vec::new();
            for y in lo[1]..hi[1] {
                for z in lo[2]..hi[2] {
                    for x in lo[0]..hi[0] {
                        if !inside(shape, lo, hi, x, y, z) {
                            continue;
                        }
                        let (mut solid, mut best, mut counts) = (0, 0u8, [0u8; 256]);
                        for dy in -1..=1 {
                            for dz in -1..=1 {
                                for dx in -1..=1 {
                                    let m = self.world.get(x + dx, y + dy, z + dz);
                                    if m != 0 {
                                        solid += 1;
                                        counts[m as usize] += 1;
                                        if counts[m as usize] > counts[best as usize] || best == 0 {
                                            best = m;
                                        }
                                    }
                                }
                            }
                        }
                        let cur = self.world.get(x, y, z);
                        let want = if solid >= 14 { if cur != 0 { cur } else { best } } else { 0 };
                        if want != cur {
                            out.push((x, y, z, want));
                        }
                    }
                }
            }
            for (x, y, z, m) in out {
                w.put(self, x, y, z, m);
            }
            return;
        }
        for y in lo[1]..hi[1] {
            for z in lo[2]..hi[2] {
                for x in lo[0]..hi[0] {
                    if !inside(shape, lo, hi, x, y, z) {
                        continue;
                    }
                    let cur = self.world.get(x, y, z);
                    match mode {
                        Mode::Fill if cur == 0 => w.put(self, x, y, z, mat),
                        Mode::Carve if cur != 0 => w.put(self, x, y, z, 0),
                        Mode::Paint if cur != 0 => w.put(self, x, y, z, mat),
                        _ => {}
                    }
                }
            }
        }
    }

    /// Top solid cell of a column at or below `from` (searching `span` cells down), if any.
    fn top(&self, x: i32, z: i32, from: i32, span: i32) -> Option<i32> {
        (from - span..=from).rev().find(|&y| y >= self.world.floor() && self.world.get(x, y, z) != 0)
    }
    /// Top of a column when it is natural ground (ground tools leave walls, roads and floors alone).
    fn ground_top(&self, x: i32, z: i32, from: i32, span: i32) -> Option<i32> {
        let y = self.top(x, z, from, span)?;
        natural(self.world.get(x, y, z)).then_some(y)
    }

    fn ground(&mut self, w: &mut Writer, kind: GroundKind, mat: u8, c: [i32; 3], r: i32, step: i32) {
        let r = r.clamp(1, 200);
        let span = 200;
        let from = c[1] + span / 2;
        let centre = self.top(c[0], c[2], from, span).unwrap_or(c[1]);
        // heights first (smooth reads the neighbours' old heights)
        let mut cols = Vec::new();
        for dz in -r..=r {
            for dx in -r..=r {
                let d = ((dx * dx + dz * dz) as f32).sqrt() / r as f32;
                if d > 1.0 {
                    continue;
                }
                let (x, z) = (c[0] + dx, c[2] + dz);
                let Some(h) = self.ground_top(x, z, from, span) else { continue };
                cols.push((x, z, h, d));
            }
        }
        let fall = |d: f32| 0.5 + 0.5 * (std::f32::consts::PI * d).cos();
        let mut plan = Vec::new();
        for &(x, z, h, d) in &cols {
            let target = match kind {
                GroundKind::Raise => h + (step as f32 * fall(d)).round() as i32,
                GroundKind::Lower => h - (step as f32 * fall(d)).round() as i32,
                GroundKind::Flatten => centre,
                GroundKind::Smooth => {
                    let mut s = 0;
                    let mut n = 0;
                    for (ox, oz) in [(-3, 0), (3, 0), (0, -3), (0, 3), (0, 0)] {
                        if let Some(hh) = self.top(x + ox, z + oz, from, span) {
                            s += hh;
                            n += 1;
                        }
                    }
                    let avg = s as f32 / n.max(1) as f32;
                    (h as f32 + (avg - h as f32) * fall(d)).round() as i32
                }
            };
            plan.push((x, z, h, target));
        }
        for (x, z, h, t) in plan {
            if t > h {
                let m = if mat != 0 { mat } else { self.world.get(x, h, z) };
                for y in h + 1..=t {
                    w.put(self, x, y, z, m);
                }
            } else {
                for y in (t + 1..=h).rev() {
                    w.put(self, x, y, z, 0);
                }
            }
        }
    }

    fn extrude(&mut self, w: &mut Writer, c: [i32; 3], n: [i32; 3], r: i32, d: i32) {
        let axis = (0..3).find(|&a| n[a] != 0).unwrap_or(1);
        let s = n[axis].signum();
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let r = r.clamp(0, 64);
        let mut cells = Vec::new();
        for a in -r..=r {
            for b in -r..=r {
                if a * a + b * b > r * r {
                    continue;
                }
                let mut p = c;
                p[u] += a;
                p[v] += b;
                let m = self.world.get(p[0], p[1], p[2]);
                let mut q = p;
                q[axis] += s;
                if m != 0 && self.world.get(q[0], q[1], q[2]) == 0 {
                    cells.push((p, m));
                }
            }
        }
        for (p, m) in cells {
            for k in 1..=d.clamp(1, 128) {
                let mut q = p;
                q[axis] += s * k;
                if self.world.get(q[0], q[1], q[2]) == 0 {
                    w.put(self, q[0], q[1], q[2], m);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefab_bytes_round_trip_and_turns() {
        let p = Prefab { n: [3, 1, 2], cells: vec![1, 2, 3, 4, 5, 6] };
        assert_eq!(Prefab::from_bytes(&p.to_bytes()), Some(p.clone()));
        assert_eq!(p.turned(1), [2, 1, 3]);
        // four quarter turns are the identity; two mirrors too
        let t: Vec<u8> = (0..2).flat_map(|z| (0..3).map(move |x| (x, z))).map(|(x, z)| p.src(x, 0, z, 0, false)).collect();
        assert_eq!(t, p.cells);
        assert_eq!(p.src(0, 0, 0, 2, false), 6);
        assert_eq!(p.src(0, 0, 0, 0, true), 3);
    }
}
