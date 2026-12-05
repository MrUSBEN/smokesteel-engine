//! Debug interface. Every simulation describes what can be seen of it — scalar fields (temperature, fuel, wear…),
//! vector fields (heat flow, fluid velocity…), shapes (colliders, boxes, masks), counters and a per-cell inspector —
//! as one `SystemDebug` table in its own module. Systems never draw: the app's debug layer (and later in-game tools such
//! as a thermal camera) read these tables and decide how to show them. Adding a system = adding its table to `SYSTEMS`.
//!
//! Also here: the event log (what happened where: ignited, melted, set, boiled, reacted…), recorded only while the
//! debug layer is open, and per-system freeze bits for stepping one simulation while the rest holds still.

use std::collections::VecDeque;

use crate::game::Game;
use crate::math::{v3, Quat, V3};

/// Freeze bits (`Game::frozen`): a frozen system skips its update.
pub mod sys {
    pub const THERMAL: u32 = 1 << 0;
    pub const FIRE: u32 = 1 << 1;
    pub const FLUIDS: u32 = 1 << 2;
    pub const BODIES: u32 = 1 << 3;
    pub const CASTS: u32 = 1 << 4;
    pub const SAND: u32 = 1 << 5;
    pub const PEOPLE: u32 = 1 << 6;
    pub const SMOKE: u32 = 1 << 7;
    pub const STRUCTURE: u32 = 1 << 8;
    pub const REACTIONS: u32 = 1 << 9;
    pub const GAS: u32 = 1 << 10;
    pub const MOISTURE: u32 = 1 << 11;
    pub const RADIATION: u32 = 1 << 12;
    pub const ELECTRIC: u32 = 1 << 13;
    pub const SOFT: u32 = 1 << 14;
}

/// How a scalar maps to colour (0..1 after the field's range).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ramp {
    /// black-body: dark blue (cold) → black → red → yellow → white (hot); 0.5 is the reference.
    Thermal,
    /// low → high: dark → bright single hue sequence (viridis-like).
    Seq,
    /// below / above a reference: blue ← white → red.
    Diverge,
    /// categories: the value is an index into a fixed palette.
    Kind,
}

/// Colour for `t` (0..1, or an index for `Kind`).
pub fn ramp_color(r: Ramp, t: f32) -> [f32; 3] {
    let lerp = |a: [f32; 3], b: [f32; 3], k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k];
    let stops = |s: &[[f32; 3]], t: f32| {
        let t = t.clamp(0.0, 1.0) * (s.len() - 1) as f32;
        let i = (t.floor() as usize).min(s.len() - 2);
        lerp(s[i], s[i + 1], t - i as f32)
    };
    match r {
        // positioned for the default −200..1600 °C range: room temperature (~0.12) is near black
        Ramp::Thermal => {
            const S: [(f32, [f32; 3]); 7] = [
                (0.0, [0.75, 0.9, 1.0]), (0.09, [0.1, 0.3, 1.0]), (0.125, [0.06, 0.06, 0.1]), (0.3, [0.85, 0.1, 0.05]),
                (0.55, [1.0, 0.55, 0.05]), (0.8, [1.0, 0.95, 0.3]), (1.0, [1.0, 1.0, 1.0]),
            ];
            let t = t.clamp(0.0, 1.0);
            let i = S.iter().rposition(|s| s.0 <= t).unwrap_or(0).min(S.len() - 2);
            let k = ((t - S[i].0) / (S[i + 1].0 - S[i].0)).clamp(0.0, 1.0);
            lerp(S[i].1, S[i + 1].1, k)
        }
        Ramp::Seq => stops(&[[0.27, 0.0, 0.33], [0.23, 0.32, 0.55], [0.13, 0.57, 0.55], [0.37, 0.79, 0.38], [0.99, 0.91, 0.14]], t),
        Ramp::Diverge => stops(&[[0.1, 0.3, 0.95], [0.95, 0.95, 0.95], [0.95, 0.15, 0.1]], t),
        Ramp::Kind => {
            const P: [[f32; 3]; 10] = [
                [0.9, 0.3, 0.3], [0.3, 0.7, 0.95], [0.95, 0.75, 0.2], [0.45, 0.85, 0.4], [0.75, 0.45, 0.9],
                [0.95, 0.55, 0.75], [0.4, 0.9, 0.85], [0.9, 0.6, 0.3], [0.6, 0.6, 0.6], [0.95, 0.95, 0.5],
            ];
            P[(t.max(0.0) as usize) % P.len()]
        }
    }
}

/// What the debug layer wants sampled: a sphere around the camera, optionally only one slice plane of it.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub c: V3,
    pub r: f32,
    /// (axis 0/1/2, coordinate in metres): only samples within half a voxel of that plane.
    pub slice: Option<(u8, f32)>,
    /// Most marks a field may return.
    pub budget: usize,
}

impl View {
    pub fn sees(&self, p: V3) -> bool {
        if p.dist_sq(self.c) > self.r * self.r {
            return false;
        }
        match self.slice {
            None => true,
            Some((a, s)) => {
                let v = [p.x, p.y, p.z][a as usize];
                (v - s).abs() <= crate::world::VS * 0.5
            }
        }
    }
}

/// One coloured sample: a cell (size `s`, rotated by `q`) or a particle (dot of diameter `s`) with value `v`.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub p: V3,
    pub q: Quat,
    pub s: f32,
    pub v: f32,
}

/// One arrow: from `p` along `d` (already scaled to metres by the field), coloured by `v`.
#[derive(Clone, Copy, Debug)]
pub struct Arrow {
    pub p: V3,
    pub d: V3,
    pub v: f32,
}

/// Debug geometry. Colours are linear RGB.
#[derive(Clone, Debug)]
pub enum Shape {
    /// Oriented box: centre, half extents, rotation.
    Box { c: V3, h: V3, q: Quat, col: [f32; 3] },
    Line { a: V3, b: V3, col: [f32; 3] },
    /// Sphere outline (drawn as three rings): centre, radius.
    Ring { c: V3, r: f32, col: [f32; 3] },
    /// A small solid marker.
    Dot { c: V3, r: f32, col: [f32; 3] },
}

pub struct FieldDef {
    pub id: &'static str,
    pub name: &'static str,
    pub unit: &'static str,
    /// Default range shown (the UI can override it).
    pub lo: f32,
    pub hi: f32,
    pub ramp: Ramp,
    pub sample: fn(&Game, &View, &mut Vec<Mark>),
}

pub struct VectorDef {
    pub id: &'static str,
    pub name: &'static str,
    pub unit: &'static str,
    /// Value range for colour.
    pub lo: f32,
    pub hi: f32,
    pub sample: fn(&Game, &View, &mut Vec<Arrow>),
}

pub struct ShapeDef {
    pub id: &'static str,
    pub name: &'static str,
    pub collect: fn(&Game, &View, &mut Vec<Shape>),
}

pub struct CounterDef {
    pub name: &'static str,
    pub unit: &'static str,
    pub get: fn(&Game) -> f32,
}

/// What the inspector is pointed at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// World cell index.
    World(usize),
    /// Body index and cell index in it.
    Body(usize, usize),
    /// Fluid particle index.
    Particle(usize),
}

/// A system's whole debug description.
pub struct SystemDebug {
    pub name: &'static str,
    /// Its freeze bit (0 = cannot be frozen).
    pub bit: u32,
    pub fields: &'static [FieldDef],
    pub vectors: &'static [VectorDef],
    pub shapes: &'static [ShapeDef],
    pub counters: &'static [CounterDef],
    /// Lines (label, value) about the target, empty when the system has nothing to say about it.
    pub inspect: fn(&Game, Target, &mut Vec<(String, String)>),
}

/// Every system's table, in display order.
pub fn systems() -> &'static [&'static SystemDebug] {
    static S: [&SystemDebug; 13] = [
        &crate::thermal::DEBUG,
        &crate::fire::DEBUG,
        &crate::fluids::DEBUG,
        &crate::bodies::DEBUG,
        &crate::cast::DEBUG,
        &crate::stability::DEBUG,
        &crate::character::DEBUG,
        &crate::react::DEBUG,
        &crate::gas::DEBUG,
        &crate::moisture::DEBUG,
        &crate::radiation::DEBUG,
        &crate::electric::DEBUG,
        &crate::soft::DEBUG,
    ];
    &S
}

pub fn find_field(id: &str) -> Option<&'static FieldDef> {
    systems().iter().flat_map(|s| s.fields.iter()).find(|f| f.id == id)
}
pub fn find_vector(id: &str) -> Option<&'static VectorDef> {
    systems().iter().flat_map(|s| s.vectors.iter()).find(|f| f.id == id)
}
pub fn find_shape(id: &str) -> Option<&'static ShapeDef> {
    systems().iter().flat_map(|s| s.shapes.iter()).find(|f| f.id == id)
}

pub fn no_inspect(_: &Game, _: Target, _: &mut Vec<(String, String)>) {}

// ---------- events ----------

#[derive(Clone, Debug)]
pub struct Event {
    /// Game time (s).
    pub t: f32,
    pub sys: &'static str,
    pub kind: &'static str,
    pub p: V3,
    pub msg: String,
    /// How many identical events this line stands for (repeats within 0.25 s merge).
    pub n: u32,
}

/// Ring buffer of recent events. Recording costs nothing while `on` is false (the message closure never runs).
pub struct Events {
    pub on: bool,
    pub buf: VecDeque<Event>,
    pub cap: usize,
    /// Total logged since start (also counts what fell out of the ring).
    pub total: u64,
    /// Entries pushed (merged repeats not counted): readers compare it to find new entries.
    pub seq: u64,
}

impl Default for Events {
    fn default() -> Self {
        Events { on: false, buf: VecDeque::new(), cap: 2000, total: 0, seq: 0 }
    }
}

impl Events {
    #[inline]
    pub fn log(&mut self, t: f32, sys: &'static str, kind: &'static str, p: V3, msg: impl FnOnce() -> String) {
        if !self.on {
            return;
        }
        self.total += 1;
        let msg = msg();
        if let Some(last) = self.buf.back_mut() {
            if last.sys == sys && last.kind == kind && last.msg == msg && t - last.t < 0.25 {
                last.n += 1;
                last.t = t;
                return;
            }
        }
        if self.buf.len() >= self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(Event { t, sys, kind, p, msg, n: 1 });
        self.seq += 1;
    }
}

// ---------- shared helpers for the system tables ----------

/// Centre of world cell `k`.
pub fn cell_pos(k: usize) -> V3 {
    let (x, y, z) = crate::world::xyz(k);
    let s = crate::world::VS;
    v3((x as f32 + 0.5) * s, (y as f32 + 0.5) * s, (z as f32 + 0.5) * s)
}

/// Mark for world cell `k`.
pub fn world_mark(k: usize, v: f32) -> Mark {
    Mark { p: cell_pos(k), q: Quat::IDENTITY, s: crate::world::VS, v }
}

/// Mark for cell `k` of body `b`.
pub fn body_mark(b: &crate::bodies::Body, k: usize, v: f32) -> Mark {
    let (x, y, z) = b.cell_of(k);
    let s = crate::world::VS;
    Mark { p: b.to_world(v3((x as f32 + 0.5) * s, (y as f32 + 0.5) * s, (z as f32 + 0.5) * s)), q: b.q, s, v }
}

/// The 12 edges of the box spanned by 8 corners (index bits: x, y, z).
pub fn box_edges(c: [V3; 8], col: [f32; 3], out: &mut Vec<Shape>) {
    for (a, b) in [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)] {
        out.push(Shape::Line { a: c[a], b: c[b], col });
    }
}

impl Game {
    /// Whether system bit `b` is frozen by the debug layer.
    #[inline]
    pub fn is_frozen(&self, b: u32) -> bool {
        self.frozen & b != 0
    }

    /// What the camera looks at, for the inspector: the nearest fluid particle close to the ray, else the voxel hit.
    pub fn debug_target(&self) -> Option<(Target, V3)> {
        let (o, d) = (self.cam_pos, self.cam_dir);
        let hit = self.raycast(o, d, 30.0, None);
        let tmax = hit.as_ref().map_or(30.0, |h| h.t);
        let mut best: Option<(f32, usize)> = None;
        for i in 0..self.water.n {
            let p = self.water.p[i];
            let t = (p - o).dot(d);
            if t <= 0.0 || t > tmax + 0.05 {
                continue;
            }
            let off = (o + d * t).dist_sq(p);
            if off < 0.035 * 0.035 && best.map_or(true, |b| t < b.0) {
                best = Some((t, i));
            }
        }
        if let Some((_, i)) = best {
            return Some((Target::Particle(i), self.water.p[i]));
        }
        let h = hit?;
        match h.body {
            None => {
                let k = crate::world::idx(h.x, h.y, h.z);
                Some((Target::World(k), cell_pos(k)))
            }
            Some(id) => {
                let bi = self.body_index(id)?;
                let b = &self.bodies[bi];
                let k = b.idx(h.x, h.y, h.z);
                Some((Target::Body(bi, k), body_mark(b, k, 0.0).p))
            }
        }
    }

    /// Every system's lines about `t`, grouped by system name.
    pub fn inspect(&self, t: Target) -> Vec<(&'static str, Vec<(String, String)>)> {
        let mut out = Vec::new();
        for s in systems() {
            let mut lines = Vec::new();
            (s.inspect)(self, t, &mut lines);
            if !lines.is_empty() {
                out.push((s.name, lines));
            }
        }
        out
    }
}
