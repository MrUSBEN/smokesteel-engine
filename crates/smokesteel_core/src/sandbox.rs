//! Sandbox: the world-building tools and what they place. Every option is a table row: emitters for the particle
//! gun (`EMITTERS`), loose objects for the object gun (`OBJECTS`), lights for the light tool (`LIGHT_KINDS`, colours
//! in `LIGHT_COLORS`) plus fog volumes. A radial menu (hold right mouse or Q) picks the selected tool's row. Placed lights and fog are
//! plain data the renderer reads; objects are ordinary loose bodies, grains ordinary voxels, so everything placed
//! obeys the same rules as the rest of the world.
//!
//! Also here: the falling-grain rule (sand) and voxel placement for fluids that set (`place_voxel`).

use crate::bodies::{Cell, Frame};
use crate::fluids::{fluid, FLUIDS, NO_FLUID};
/// Seconds a fluid stays liquid at the least before it can set.
/// Least a material must soak up (kg per voxel) for water lying on it to soak in rather than sit as a film.
const SOAK_MIN: f32 = 0.015;
const SET_AGE: f32 = 0.6;
use crate::thermal::{air_loss_dt, contact_g, limit_g, liquid_e, surface_temp, FACE, THERM_SPEED};
use crate::fx::hex;
use crate::game::{Game, HintKind, Light};
use crate::material::{class, id, material};
use crate::math::{v3, Quat, V3};
use crate::tools::{GASGUN, LIGHTER, NTOOLS, OBJGUN, PGUN, REMOVER, TOOLS};
use crate::world::{idx, in_bounds, xyz, VS};

// ---------------- tables ----------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Emit {
    /// Particles of fluid kind `k` (index into `FLUIDS`).
    Fluid(u8),
    /// Smoke puffs (grey, rising).
    Smoke,
}

/// Acid fizz wisps spawned per second at most (about, at 60 steps a second), wherever acid bites.
const FIZZ_PER_S: f32 = 5.0;

/// Laying: how fast the spot follows the crosshair (m/s), and how far above it the surface probe starts (m).
pub const LAY_FOLLOW: f32 = 0.8;
const LAY_PROBE: f32 = 0.6;
/// Laying: drops go within this many metres of the spot (each side).
const LAY_R: f32 = 0.15;

/// How the particle gun lets fluid out (R cycles): share of the emitter's speed and rate, or laid at the crosshair.
#[derive(Clone, Copy, Debug)]
pub struct Flow {
    pub name: &'static str,
    pub note: &'static str,
    pub speed: f32,
    pub rate: f32,
    pub lay: bool,
}
pub const FLOWS: [Flow; 3] = [
    Flow { name: "Jet", note: "full pressure", speed: 1.0, rate: 1.0, lay: false },
    Flow { name: "Pour", note: "a gentle stream from the nozzle", speed: 0.15, rate: 0.6, lay: false },
    Flow { name: "Lay", note: "set down softly on whatever you aim at", speed: 0.0, rate: 0.5, lay: true },
];

#[derive(Clone, Copy, Debug)]
/// A particle gun option: what it emits, how many a second and how fast.
pub struct Emitter {
    pub name: &'static str,
    pub emit: Emit,
    pub rate: f32,
    pub speed: f32,
    /// Swatch colour in the menu (sRGB).
    pub icon: u32,
}

pub static EMITTERS: [Emitter; 14] = [
    Emitter { name: "Water", emit: Emit::Fluid(fluid::WATER), rate: 450.0, speed: 10.0, icon: 0x3b8fd0 },
    Emitter { name: "Honey", emit: Emit::Fluid(fluid::HONEY), rate: 220.0, speed: 6.0, icon: 0xd08a20 },
    Emitter { name: "Tar", emit: Emit::Fluid(fluid::TAR), rate: 220.0, speed: 6.0, icon: 0x1a1714 },
    Emitter { name: "Ice cream", emit: Emit::Fluid(fluid::ICE_CREAM), rate: 200.0, speed: 5.0, icon: 0xf2a0c4 },
    Emitter { name: "Lava", emit: Emit::Fluid(fluid::LAVA), rate: 220.0, speed: 6.0, icon: 0xff5212 },
    Emitter { name: "Molten metal", emit: Emit::Fluid(fluid::MOLTEN), rate: 260.0, speed: 6.5, icon: 0xffa040 },
    Emitter { name: "Radioactive goo", emit: Emit::Fluid(fluid::RADIOACTIVE), rate: 300.0, speed: 7.0, icon: 0x5cff3a },
    Emitter { name: "Sand", emit: Emit::Fluid(fluid::SAND), rate: 350.0, speed: 7.0, icon: 0xd6bd86 },
    Emitter { name: "Molten glass", emit: Emit::Fluid(fluid::MOLTEN_GLASS), rate: 220.0, speed: 6.0, icon: 0xffa848 },
    Emitter { name: "Molten slag", emit: Emit::Fluid(fluid::SLAG), rate: 220.0, speed: 6.0, icon: 0xff6a20 },
    Emitter { name: "Liquid nitrogen", emit: Emit::Fluid(fluid::NITROGEN), rate: 380.0, speed: 8.0, icon: 0xdde9f2 },
    Emitter { name: "Snow", emit: Emit::Fluid(fluid::SNOW), rate: 260.0, speed: 3.0, icon: 0xf4f7fb },
    Emitter { name: "Acid", emit: Emit::Fluid(fluid::ACID), rate: 300.0, speed: 7.0, icon: 0xa8d020 },
    Emitter { name: "Smoke", emit: Emit::Smoke, rate: 40.0, speed: 2.5, icon: 0x8a8a8c },
];

/// The flamethrower's emitter: a jet of burning gelled fuel (`fluid::NAPALM`) that sticks, burns ~7 s and lights
/// what it lands on.
pub const FLAMER_EMIT: Emitter = Emitter { name: "Napalm", emit: Emit::Fluid(fluid::NAPALM), rate: 420.0, speed: 17.0, icon: 0xff8a20 };

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Ellipsoid with half extents `size`.
    Ball,
    /// Solid box.
    Block,
    /// Open-topped box with 1-voxel walls.
    Crate,
    /// Ellipsoid tapering to a point along x (carrot), `accent` on the thick end.
    Taper,
}

/// An object gun option: a loose body of material `mat` (with `accent` cells where the shape puts them).
#[derive(Clone, Copy, Debug)]
pub struct ObjDef {
    pub name: &'static str,
    pub mat: u8,
    pub accent: u8,
    pub shape: Shape,
    /// Half extents (m).
    pub size: [f32; 3],
    /// Spawn a crate of this many random vegetables instead of one object.
    pub fill: u8,
}

pub static OBJECTS: [ObjDef; 11] = [
    ObjDef { name: "Rubber ball", mat: id::RUBBER, accent: 0, shape: Shape::Ball, size: [0.14, 0.14, 0.14], fill: 0 },
    ObjDef { name: "Steel ball", mat: id::STEEL_PLATE, accent: 0, shape: Shape::Ball, size: [0.12, 0.12, 0.12], fill: 0 },
    ObjDef { name: "Wood block", mat: id::WOOD, accent: 0, shape: Shape::Block, size: [0.2, 0.1, 0.1], fill: 0 },
    ObjDef { name: "Crate", mat: id::WOOD, accent: 0, shape: Shape::Crate, size: [0.3, 0.2, 0.25], fill: 0 },
    ObjDef { name: "Crate of veg", mat: id::WOOD, accent: 0, shape: Shape::Crate, size: [0.3, 0.2, 0.25], fill: 10 },
    ObjDef { name: "Tomato", mat: id::TOMATO, accent: id::CABBAGE, shape: Shape::Ball, size: [0.06, 0.055, 0.06], fill: 0 },
    ObjDef { name: "Cabbage", mat: id::CABBAGE, accent: 0, shape: Shape::Ball, size: [0.1, 0.09, 0.1], fill: 0 },
    ObjDef { name: "Potato", mat: id::POTATO, accent: 0, shape: Shape::Ball, size: [0.08, 0.05, 0.055], fill: 0 },
    ObjDef { name: "Carrot", mat: id::CARROT, accent: id::CABBAGE, shape: Shape::Taper, size: [0.12, 0.035, 0.035], fill: 0 },
    ObjDef { name: "Melon", mat: id::MELON, accent: id::CABBAGE, shape: Shape::Ball, size: [0.15, 0.11, 0.11], fill: 0 },
    ObjDef { name: "Crucible", mat: id::FIRECLAY, accent: 0, shape: Shape::Crate, size: [0.15, 0.15, 0.15], fill: 0 },
];
/// The crucible's row in `OBJECTS`.
pub const CRUCIBLE: usize = 10;
/// Vegetables a crate is filled from (indices into `OBJECTS`).
const VEG: [usize; 5] = [5, 6, 7, 8, 9];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LKind {
    /// All around, falling off to `range`.
    Point,
    /// A cone of half angle acos(`cone`).
    Spot,
    /// A glowing panel `size` across, lighting the half space in front of it.
    Area,
    /// A beam `size` wide: a thin line in clean air, a bright shaft in fog or smoke, a dot where it lands.
    Laser,
}

#[derive(Clone, Copy, Debug)]
pub struct LightDef {
    pub name: &'static str,
    pub kind: LKind,
    pub intensity: f32,
    pub range: f32,
    pub cone: f32,
    pub size: f32,
}

pub static LIGHT_KINDS: [LightDef; 4] = [
    LightDef { name: "Point light", kind: LKind::Point, intensity: 1.2, range: 5.0, cone: 0.0, size: 0.08 },
    LightDef { name: "Spot light", kind: LKind::Spot, intensity: 3.0, range: 16.0, cone: 0.95, size: 0.12 },
    LightDef { name: "Area light", kind: LKind::Area, intensity: 1.5, range: 9.0, cone: 0.0, size: 0.6 },
    LightDef { name: "Laser", kind: LKind::Laser, intensity: 40.0, range: 40.0, cone: 0.0, size: 0.012 },
];
/// The light tool's last radial option: a fog volume instead of a light.
pub const FOG_OPTION: usize = LIGHT_KINDS.len();

pub static LIGHT_COLORS: [(&str, u32); 6] =
    [("white", 0xfff4e6), ("warm", 0xffb468), ("red", 0xff2a20), ("green", 0x38ff5a), ("blue", 0x3a78ff), ("violet", 0xb048ff)];

/// Fog volume defaults: size (m), extinction per metre, colour.
pub const FOG_SIZE: [f32; 3] = [4.0, 3.0, 4.0];
pub const FOG_DENSITY: f32 = 0.3;

/// Remover modes.
pub static REMOVE_MODES: [&str; 2] = ["Things", "Things + voxels"];

// ---------------- placed things ----------------

/// A light placed with the light tool.
#[derive(Clone, Copy, Debug)]
pub struct Lamp {
    pub def: usize,
    pub pos: V3,
    pub dir: V3,
    pub color: [f32; 3],
    /// Laser: where the beam lands this frame.
    pub end: V3,
}

/// A box of fog: participating medium the renderer ray-marches (light shafts from every light inside or shining in).
#[derive(Clone, Copy, Debug)]
pub struct FogBox {
    pub lo: V3,
    pub hi: V3,
    /// Extinction per metre.
    pub density: f32,
    /// Scattering colour (sRGB).
    pub color: [f32; 3],
}

/// The radial menu while Q is held: accumulated mouse offset and the option under it.
#[derive(Clone, Copy, Debug)]
pub struct Radial {
    pub tool: usize,
    pub x: f32,
    pub y: f32,
    pub pick: Option<usize>,
}

/// Option names of tool `t`'s radial menu (empty: the tool has none).
pub fn radial_options(t: usize) -> Vec<&'static str> {
    match t {
        PGUN => EMITTERS.iter().map(|e| e.name).collect(),
        OBJGUN => OBJECTS.iter().map(|o| o.name).collect(),
        LIGHTER => LIGHT_KINDS.iter().map(|l| l.name).chain(std::iter::once("Fog volume")).collect(),
        REMOVER => REMOVE_MODES.to_vec(),
        GASGUN => std::iter::once("Wind").chain(crate::gas::GASES.iter().map(|g| g.name)).collect(),
        crate::tools::RADIO => crate::calls::CALLS.iter().map(|c| c.name).collect(),
        crate::tools::RPG => crate::rocket::launcher_rows().into_iter().map(|k| crate::rocket::ROCKETS[k].name).collect(),
        crate::tools::CUTTER => crate::cutter::CUTTERS.iter().map(|c| c.name).collect(),
        crate::tools::SLICER => crate::slicer::SLICERS.iter().map(|c| c.name).collect(),
        crate::tools::REMOTE => crate::actions::REMOTE_SIZES.iter().map(|c| c.name).collect(),
        _ => Vec::new(),
    }
}
/// Swatch colours for the menu (sRGB hex), parallel to `radial_options`.
pub fn radial_colors(t: usize, light_col: usize) -> Vec<u32> {
    match t {
        PGUN => EMITTERS.iter().map(|e| e.icon).collect(),
        OBJGUN => OBJECTS.iter().map(|o| material(o.mat).color).collect(),
        LIGHTER => LIGHT_KINDS.iter().map(|_| LIGHT_COLORS[light_col].1).chain(std::iter::once(0xc8ccd0)).collect(),
        REMOVER => vec![0xff6050, 0xff2a20],
        GASGUN => std::iter::once(0xdfe8f0).chain(crate::gas::GASES.iter().map(|g| g.color)).collect(),
        crate::tools::RADIO => crate::calls::CALLS.iter().map(|c| c.col).collect(),
        crate::tools::RPG => crate::rocket::launcher_rows().into_iter().map(|k| crate::rocket::ROCKETS[k].glow).collect(),
        crate::tools::CUTTER => crate::cutter::CUTTERS.iter().map(|c| c.icon).collect(),
        crate::tools::SLICER => crate::slicer::SLICERS.iter().map(|c| if c.glow != 0 { c.glow } else { c.col }).collect(),
        crate::tools::REMOTE => crate::actions::REMOTE_SIZES.iter().map(|c| c.icon).collect(),
        _ => Vec::new(),
    }
}

/// Bodies lighter than this (voxels) never block the player: no tripping on vegetables, lumps or debris.
pub const SMALL_BODY: f32 = 120.0;

impl Game {
    // ---------------- radial menu ----------------
    pub fn radial_open(&mut self) {
        let t = self.cur;
        if !self.armed || radial_options(t).is_empty() {
            return;
        }
        self.firing = false;
        self.radial = Some(Radial { tool: t, x: 0.0, y: 0.0, pick: Some(self.opt[t]) });
    }
    /// Mouse motion while the menu is open steers the pick instead of the view.
    pub fn radial_move(&mut self, dx: f32, dy: f32) {
        let Some(r) = &mut self.radial else { return };
        r.x += dx;
        r.y += dy;
        let l = (r.x * r.x + r.y * r.y).sqrt();
        if l > 120.0 {
            r.x *= 120.0 / l;
            r.y *= 120.0 / l;
        }
        if l > 25.0 {
            let n = radial_options(r.tool).len();
            r.pick = Some(radial_sector(r.x, r.y, n));
        }
    }
    pub fn radial_close(&mut self) {
        let Some(r) = self.radial.take() else { return };
        if let Some(k) = r.pick {
            self.opt[r.tool] = k;
            let name = radial_options(r.tool)[k];
            self.set_hint(format!("{} — {}", TOOLS[r.tool].name, name), HintKind::Good);
            self.fx.tone(700.0, 900.0, 0.05, 0.04, crate::fx::Wave::Triangle);
        }
    }
    /// The selected option's name for the HUD ("" when the tool has none).
    pub fn option_name(&self, t: usize) -> String {
        let o = radial_options(t);
        if o.is_empty() {
            return String::new();
        }
        let n = o[self.opt[t].min(o.len() - 1)];
        if t == crate::tools::RADIO {
            format!("{n} · size {} (R)", crate::calls::SIZE_NAMES[self.call_size.min(2)])
        } else if t == LIGHTER && self.opt[t] < FOG_OPTION {
            format!("{n} · {}", LIGHT_COLORS[self.light_col].0)
        } else if t == PGUN {
            format!("{n} · {}", FLOWS[self.pg_flow].name)
        } else {
            n.to_string()
        }
    }
    /// Distance along the ray from `o` along `d` to the first fluid particle within 4 cm of it (`max` if none).
    pub fn ray_fluid(&self, o: V3, d: V3, max: f32) -> f32 {
        let mut best = max;
        for i in 0..self.water.n {
            let p = self.water.p[i];
            let t = (p - o).dot(d);
            if t > 0.0 && t < best && (p - o - d * t).len_sq() < 0.04 * 0.04 {
                best = t;
            }
        }
        best
    }
    /// Top of whatever is at column (x, z) under `p`: fluid surface or solid, probed straight down (so drops already
    /// laid never pull the spot toward the player the way a ray from the eye would).
    fn surface_below(&self, p: V3) -> V3 {
        let o = v3(p.x, p.y + LAY_PROBE, p.z);
        let down = v3(0.0, -1.0, 0.0);
        let reach = LAY_PROBE * 2.0;
        let solid = self.raycast(o, down, reach, None).map_or(reach, |h| h.t);
        // only fluid that has come to lie there: drops still falling (fresh ones from this very gun) are not ground
        let mut best = solid;
        for i in 0..self.water.n {
            let q = self.water.p[i];
            let t = o.y - q.y;
            if t > 0.0 && t < best && (q.x - o.x).powi(2) + (q.z - o.z).powi(2) < 0.04 * 0.04 && self.water.age[i] > 0.25 && self.water.v[i].y > -0.6 {
                best = t;
            }
        }
        o + down * best
    }

    /// Where Lay would set drops right now (the particle gun on Lay with a fluid): for the marker the renderer draws.
    pub fn lay_preview(&self) -> Option<V3> {
        if self.cur != PGUN || self.holstered || !FLOWS[self.pg_flow.min(FLOWS.len() - 1)].lay {
            return None;
        }
        if !matches!(EMITTERS[self.opt[PGUN].min(EMITTERS.len() - 1)].emit, Emit::Fluid(_)) {
            return None;
        }
        if let Some((s, t)) = self.lay_spot {
            if self.now - t < 0.25 {
                return Some(s);
            }
        }
        let reach = TOOLS[self.cur].range;
        let h = self.raycast(self.cam_pos, self.cam_dir, reach, None)?;
        Some(self.surface_below(self.cam_pos + self.cam_dir * h.t))
    }

    /// Laying: the spot is fixed where the press began and then slides toward where the crosshair hits solid ground
    /// at no more than `LAY_FOLLOW` m/s, always sitting on the surface below it. Returns where to set drops.
    fn lay_tick(&mut self, d: V3, dt: f32) -> V3 {
        let reach = TOOLS[self.cur].range;
        let aim = match self.raycast(self.cam_pos, d, reach, None) {
            Some(h) => self.cam_pos + d * h.t,
            None => self.cam_pos + d * reach,
        };
        let spot = match self.lay_spot {
            Some((s, t)) if self.now - t < 0.25 => {
                let mut to = aim - s;
                to.y = 0.0;
                let step = LAY_FOLLOW * dt;
                let s2 = if to.len() > step { s + to.with_len(step) } else { v3(aim.x, s.y, aim.z) };
                // probe from a fixed height over the ground being aimed at, never from the heap's own top (which
                // would let the spot climb on its own drops)
                self.surface_below(v3(s2.x, aim.y, s2.z))
            }
            _ => self.surface_below(aim),
        };
        self.lay_spot = Some((spot, self.now));
        spot
    }

    /// R with the particle gun: jet → pour → lay.
    pub fn cycle_flow(&mut self) {
        self.pg_flow = (self.pg_flow + 1) % FLOWS.len();
        self.set_hint(format!("Flow: {} — {}", FLOWS[self.pg_flow].name, FLOWS[self.pg_flow].note), HintKind::Good);
        self.fx.tone(600.0, 900.0, 0.06, 0.05, crate::fx::Wave::Square);
    }
    pub fn cycle_light_color(&mut self) {
        self.light_col = (self.light_col + 1) % LIGHT_COLORS.len();
        self.set_hint(format!("Light colour: {}", LIGHT_COLORS[self.light_col].0), HintKind::Good);
        self.fx.tone(600.0, 900.0, 0.06, 0.05, crate::fx::Wave::Square);
    }

    // ---------------- particle gun ----------------

    /// Particle gun: a steady jet of the selected emitter from the nozzle (inherits the player's motion).
    pub(crate) fn emit_tick(&mut self, dt: f32) {
        // (the flamethrower is a particle gun with one emitter: burning fuel, always a jet)
        let flamer = self.cur == crate::tools::FLAMER;
        let e = if flamer { FLAMER_EMIT } else { EMITTERS[self.opt[PGUN].min(EMITTERS.len() - 1)] };
        let d = self.cam_dir;
        let nozzle = self.vm_to_world(if flamer { v3(0.0, 0.0, -0.7) } else { v3(0.0, 0.02, -0.62) });
        let pv = self.pl.v;
        match e.emit {
            Emit::Fluid(k) => {
                if self.water.full() {
                    if self.now - self.beam_hint_t > 2.0 {
                        self.beam_hint_t = self.now;
                        self.set_hint("Particle budget full — the remover (Q: things) clears fluid", HintKind::Plain);
                    }
                    return;
                }
                let textured = FLUIDS[k as usize].look.tex.is_some();
                let fl = FLOWS[if flamer { 0 } else { self.pg_flow.min(FLOWS.len() - 1) }];
                // laying: drops are set down just above whatever the crosshair is on (a fluid surface included),
                // at rest, so they settle over what is there instead of blasting it aside
                let lay_at = if fl.lay { Some(self.lay_tick(d, dt)) } else { None };
                self.spray_acc += dt * e.rate * fl.rate;
                while self.spray_acc >= 1.0 {
                    self.spray_acc -= 1.0;
                    let r = &mut self.fx.rng;
                    let tex = if textured { v3(r.r(1.0), r.r(1.0), r.r(1.0)) } else { V3::ZERO };
                    if let Some(at) = lay_at {
                        // the lowest of three spots around the aim: drops fill the hollows and the heap spreads, instead
                        // of stacking each on the last into a column
                        let offs = [v3(r.r(LAY_R), 0.0, r.r(LAY_R)), v3(r.r(LAY_R), 0.0, r.r(LAY_R)), v3(r.r(LAY_R), 0.0, r.r(LAY_R))];
                        let p = offs.iter().map(|&o| self.surface_below(at + o)).fold(None, |m: Option<V3>, q| if m.is_some_and(|m| m.y <= q.y) { m } else { Some(q) }).unwrap() + V3::Y * 0.03;
                        self.water.add_kind(p, v3(0.0, -0.2, 0.0), k, tex);
                    } else {
                        let sp = e.speed * fl.speed;
                        let v = d * (sp + r.f() * sp * 0.15) + v3(r.r(0.45), r.r(0.45), r.r(0.45)) * fl.speed + pv * fl.speed.max(0.3);
                        let lead = r.f() * dt;
                        self.water.add_kind(nozzle + v * lead, v, k, tex);
                    }
                }
            }
            Emit::Smoke => {
                self.spray_acc += dt * e.rate;
                while self.spray_acc >= 1.0 {
                    self.spray_acc -= 1.0;
                    let r = &mut self.fx.rng;
                    let v = d * (e.speed + r.f()) + v3(r.r(0.3), r.r(0.3), r.r(0.3)) + pv * 0.5;
                    let g = 0.55 + r.f() * 0.1;
                    let (s0, life) = (0.1 + r.f() * 0.08, 5.0 + r.f() * 3.0);
                    self.smoke.spawn(nozzle, v, [g, g, g * 1.01], 0.5, s0, 1.1, life, 0.15);
                }
            }
        }
        // the jet shoves light loose pieces (a pour barely, laying not at all)
        let push = match e.emit {
            Emit::Fluid(_) => FLOWS[self.pg_flow.min(FLOWS.len() - 1)].speed,
            _ => 1.0,
        };
        if push <= 0.0 {
            return;
        }
        if let Some(h) = self.raycast(self.cam_pos, d, TOOLS[self.cur].range, None) {
            if let Some(bid) = h.body {
                let hp = self.cam_pos + d * h.t;
                if let Some(b) = self.body_mut(bid) {
                    b.wake();
                    let r = hp - b.pos;
                    let j = b.m.min(4.0) * 2.2 * dt * push;
                    b.impulse(d, j, r);
                }
            }
        }
    }

    // ---------------- object gun ----------------
    pub(crate) fn spawn_tick(&mut self) {
        let o = OBJECTS[self.opt[OBJGUN].min(OBJECTS.len() - 1)];
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let r = o.size[0].max(o.size[1]).max(o.size[2]);
        let at = match self.raycast(cp, cd, TOOLS[OBJGUN].range, None) {
            Some(h) => cp + cd * (h.t - r - 0.06).max(0.4) + h.n * 0.02,
            None => cp + cd * 2.5,
        };
        let yaw = self.pl.yaw;
        let v = cd * 1.5;
        self.spawn_object(&o, at, yaw, Some(v));
        self.fx.tone(320.0, 520.0, 0.08, 0.06, crate::fx::Wave::Triangle);
    }

    /// Build object `o` as a loose body centred at `p`, turned `yaw` about up. A filled crate also spawns its
    /// vegetables inside it. Returns the body id.
    pub fn spawn_object(&mut self, o: &ObjDef, p: V3, yaw: f32, v: Option<V3>) -> Option<u32> {
        let cells = shape_cells(o, &mut || self.fx.rng.f());
        let q = Quat::from_axis_angle(V3::Y, yaw);
        // cells are centred on the grid origin; the frame puts their centre at p
        let id = self.build_body(&cells, Frame { pos: p, q, c: V3::ZERO, scale: 1 }, v, Some(V3::ZERO));
        if o.fill > 0 {
            let (hx, hz) = (o.size[0] - VS * 2.0, o.size[2] - VS * 2.0);
            for k in 0..o.fill {
                let veg = OBJECTS[VEG[(self.fx.rng.f() * VEG.len() as f32) as usize % VEG.len()]];
                let r = &mut self.fx.rng;
                let lp = v3(r.r(hx * 0.6), -o.size[1] + VS * 2.5 + (k / 4) as f32 * 0.09, r.r(hz * 0.6));
                let wp = p + q.rot(lp);
                let yw = r.r(3.0);
                self.spawn_object(&veg, wp, yw, v);
            }
        }
        id
    }

    // ---------------- remover ----------------
    /// Delete what the crosshair is on: a placed light, a world item, a person, a loose body, fluid around the aim
    /// point, the fog volume the aim point is in; in voxel mode also the voxels there.
    pub(crate) fn remove_tick(&mut self) {
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let range = TOOLS[REMOVER].range;
        let wh = self.raycast(cp, cd, range, None);
        let wall = wh.as_ref().map_or(range, |h| h.t);
        let mut what = String::new();
        // lamps (their gizmo sphere)
        let lamp = self.lamps.iter().enumerate().filter_map(|(k, l)| ray_sphere(cp, cd, l.pos, 0.18).filter(|&t| t < wall).map(|t| (k, t))).min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((k, _)) = lamp {
            what = LIGHT_KINDS[self.lamps[k].def].name.to_string();
            self.lamps.remove(k);
        } else if let Some((k, _)) = self.item_on_ray(cp, cd, wall) {
            what = crate::interact::item_def(self.items[k].item).name.to_string();
            self.items.swap_remove(k);
        } else if let Some(ch) = self.raycast_chars(cp, cd, wall) {
            what = "Person".into();
            self.chars.remove(ch.c);
        } else if let Some(bid) = wh.as_ref().and_then(|h| h.body) {
            what = "Object".into();
            self.remove_body(bid);
        } else {
            let hp = cp + cd * wall;
            let n = self.remove_fluid_near(cp, cd, wall, 0.35);
            if n > 0 {
                what = format!("{n} fluid particles");
            } else if self.opt[REMOVER] == 1 && wh.is_some() {
                let k = self.remove_voxels(hp + cd * 0.03, 0.22);
                if k > 0 {
                    what = format!("{k} voxels");
                }
            } else if let Some(k) = self.fogs.iter().position(|f| inside(hp - cd * 0.05, f.lo, f.hi)) {
                what = "Fog volume".into();
                self.fogs.remove(k);
            }
        }
        if what.is_empty() {
            self.fx.deny();
        } else {
            self.set_hint(format!("Removed: {what}"), HintKind::Good);
            self.fx.tone(900.0, 300.0, 0.08, 0.06, crate::fx::Wave::Square);
        }
    }

    /// Delete fluid particles within `r` of the ray (up to `max` metres along it). Returns how many.
    pub fn remove_fluid_near(&mut self, o: V3, d: V3, max: f32, r: f32) -> usize {
        let mut i = self.water.n;
        let mut n = 0;
        while i > 0 {
            i -= 1;
            let q = self.water.p[i] - o;
            let t = q.dot(d).clamp(0.0, max + r);
            if (q - d * t).len_sq() < r * r && (t > max - 1.0 || (q - d * t).len_sq() < (r * 0.5) * (r * 0.5)) {
                self.water.del(i);
                n += 1;
            }
        }
        n
    }

    /// Clear the world voxels within `r` of `c` (not bedrock). Returns how many.
    pub fn remove_voxels(&mut self, c: V3, r: f32) -> u32 {
        let rr = r / VS;
        let (lx, ly, lz) = (c.x / VS, c.y / VS, c.z / VS);
        let mut n = 0;
        for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
            for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                    if !in_bounds(x, y, z) || y < crate::world::FLOOR {
                        continue;
                    }
                    let d2 = (x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2);
                    let m = self.world.get(x, y, z);
                    if d2 > rr * rr || m == 0 || m == id::BEDROCK {
                        continue;
                    }
                    let k = idx(x, y, z);
                    self.sheet_loss(k);
                    self.world.clear_cell(k);
                    self.heat.remove(&k);
                    n += 1;
                }
            }
        }
        if n > 0 {
            self.wake_near(c, r + 0.3);
        }
        n
    }

    // ---------------- light tool ----------------
    pub(crate) fn build_tick(&mut self) {
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let k = self.opt[LIGHTER];
        let h = self.raycast(cp, cd, TOOLS[LIGHTER].range, None);
        if k == FOG_OPTION {
            let Some(h) = h else {
                self.fx.deny();
                return;
            };
            let hp = cp + cd * h.t;
            let (sx, sy, sz) = (FOG_SIZE[0] * 0.5, FOG_SIZE[1], FOG_SIZE[2] * 0.5);
            // sits on what you aim at (or hangs below it when aiming up at a ceiling)
            let base = if h.n.y < -0.5 { hp.y - sy } else { hp.y };
            self.fogs.push(FogBox { lo: v3(hp.x - sx, base, hp.z - sz), hi: v3(hp.x + sx, base + sy, hp.z + sz), density: FOG_DENSITY, color: [0.82, 0.84, 0.86] });
            if self.fogs.len() > 4 {
                self.fogs.remove(0);
            }
            self.set_hint("Fog volume placed — shine lights through it", HintKind::Good);
        } else {
            let def = &LIGHT_KINDS[k];
            let (pos, dir) = match h {
                Some(h) => (cp + cd * h.t + h.n * (def.size * 0.5 + 0.04), h.n),
                None => (cp + cd * 3.0, cd),
            };
            // a spot or laser on a floor aims up; on a wall it aims out of the wall, tilted toward the player's aim
            let dir = if def.kind == LKind::Point { dir } else { (dir * 0.75 + cd * -0.25 * dir.dot(cd).signum()).norm() };
            let dir = if dir.len_sq() < 0.5 { cd } else { dir };
            self.place_lamp(k, pos, dir, hex(LIGHT_COLORS[self.light_col].1));
            self.set_hint(format!("{} placed ({})", def.name, LIGHT_COLORS[self.light_col].0), HintKind::Good);
        }
        self.fx.tone(500.0, 800.0, 0.07, 0.05, crate::fx::Wave::Triangle);
    }

    pub fn place_lamp(&mut self, def: usize, pos: V3, dir: V3, color: [f32; 3]) {
        self.lamps.push(Lamp { def, pos, dir: dir.norm(), color, end: pos });
        if self.lamps.len() > 24 {
            self.lamps.remove(0);
        }
        self.update_lamps();
    }

    /// Lasers find where they land.
    pub(crate) fn update_lamps(&mut self) {
        for k in 0..self.lamps.len() {
            let l = self.lamps[k];
            let def = &LIGHT_KINDS[l.def];
            if def.kind != LKind::Laser {
                continue;
            }
            let wt = self.raycast(l.pos + l.dir * 0.05, l.dir, def.range, None).map_or(def.range, |h| h.t + 0.05);
            let ct = self.raycast_chars(l.pos + l.dir * 0.05, l.dir, wt).map_or(wt, |c| c.t + 0.05);
            self.lamps[k].end = l.pos + l.dir * ct;
        }
    }

    /// Placed lights as renderer lights (lasers light only the spot where they land).
    pub fn lamp_lights(&self, out: &mut Vec<Light>) {
        for l in &self.lamps {
            let def = &LIGHT_KINDS[l.def];
            match def.kind {
                LKind::Laser => out.push(Light { pos: l.end - l.dir * 0.04, color: l.color, intensity: 2.0, range: 0.8, ..Default::default() }),
                _ => out.push(Light {
                    pos: l.pos,
                    color: l.color,
                    intensity: def.intensity,
                    range: def.range,
                    dir: if def.kind == LKind::Point { V3::ZERO } else { l.dir },
                    cone: def.cone,
                    kind: if def.kind == LKind::Area { 1 } else { 0 },
                    size: def.size,
                    steady: true,
                }),
            }
        }
    }

    /// Glowing fluid as point lights: emissive particles binned into half-metre cells, the brightest cells lit.
    pub fn fluid_lights(&self, out: &mut Vec<Light>, max: usize) {
        let w = &self.water;
        if w.n == 0 {
            return;
        }
        let mut bins: std::collections::HashMap<(i32, i32, i32), (V3, f32, u8)> = Default::default();
        for i in 0..w.n {
            let k = w.kind[i];
            if FLUIDS[k as usize].look.emit <= 0.0 {
                continue;
            }
            let g = w.glow_of(i);
            if g < 0.05 {
                continue;
            }
            let p = w.p[i];
            let key = ((p.x * 2.0).floor() as i32, (p.y * 2.0).floor() as i32, (p.z * 2.0).floor() as i32);
            let e = bins.entry(key).or_insert((V3::ZERO, 0.0, k));
            e.0 += p * g;
            e.1 += g;
        }
        let mut v: Vec<(V3, f32, u8)> = bins.into_values().collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (ps, g, k) in v.into_iter().take(max) {
            let lk = &FLUIDS[k as usize].look;
            let c = hex(lk.glow);
            let s = g.sqrt();
            out.push(Light { pos: ps / g + v3(0.0, 0.12, 0.0), color: c, intensity: (lk.emit * 0.18 * s).min(5.0), range: (1.2 + s * 0.35).min(6.0), ..Default::default() });
        }
    }

    // ---------------- placing voxels, grains ----------------
    /// Put material `m` into the world at a cell (marks remesh and support; grains join the falling rule).
    pub fn place_voxel(&mut self, x: i32, y: i32, z: i32, m: u8) -> bool {
        if !in_bounds(x, y, z) || self.world.get(x, y, z) != 0 {
            return false;
        }
        self.world.set(x, y, z, m);
        self.world.mark_dirty(x, y, z);
        self.rad_note(idx(x, y, z));
        self.elec_note(idx(x, y, z));
        // a grain landing never takes support away (it is loose itself)
        if material(m).class & class::GRAIN == 0 {
            self.world.mark_stab(x, y, z);
        }
        if material(m).class & class::GRAIN != 0 {
            self.world.grain_wake.push(idx(x, y, z));
        }
        true
    }

    /// Fluid heat and setting. Each particle trades heat with the voxels and bodies it touches (through its
    /// `contact` coefficient and their conductivity), with the fluid around it and with the air (convection and
    /// radiation against the world temperature); hot fluid burns the people near it. Then: past its boiling point
    /// plus its heat of boiling it is gone as steam; past its melting heat a fluid that `thaw`s turns into that one
    /// (snow → water); at rest with its latent heat given up (or grains landed, or a drying fluid old enough) it
    /// becomes a voxel of its `freeze` material where it lies, keeping its heat. Scans a slice of the particles each
    /// frame.
    pub(crate) fn settle_fluids(&mut self, dt: f32) {
        /// Seconds a fresh casting is shielded from re-melting by the melt beside it, and how much faster heat
        /// evens out inside one pool of melt than plain conduction would.
        const FRESH_CAST: f32 = 30.0;
        const MELT_STIR: f32 = 6.0;
        /// How much faster a fluid trades heat with its own solid (water with its ice, a melt with its casting)
        /// than with a foreign surface: across a freezing front there is no contact gap, so cold laid on an ice
        /// crust keeps freezing the water under it.
        const FRONT: f32 = 8.0;
        /// A melt stirs itself only this far (K) above its setting point.
        const STIR_K: f32 = 4.0;
        // steam where hot fluid met water
        let q = std::mem::take(&mut self.water.quench);
        for (k, p) in q.into_iter().enumerate() {
            if k % 3 == 0 {
                self.fx_smoke(p, 1, 0.03, crate::fluids::SmokeKind::Steam);
            }
            if k == 0 && self.now - self.sizzle_t > 0.12 {
                self.sizzle_t = self.now;
                self.fx.noise(0.2, crate::fx::Filter::High, 3500.0, 0.1);
            }
        }
        let amb = self.ambient;
        self.water.ambient = amb;
        let n = self.water.n;
        if n == 0 {
            return;
        }
        let budget = n.min(2500);
        // each particle is visited every n / budget frames: the heat it trades scales up to match
        let span = n as f32 / budget as f32;
        let dts = dt * span;
        // heat flows at the thermal time scale (see `thermal::THERM_SPEED`); ages stay in game seconds
        let dth = dts * THERM_SPEED;
        let mut gone: Vec<usize> = Vec::new();
        let chars: Vec<(usize, V3)> = self.chars.iter().enumerate().map(|(i, c)| (i, c.center())).collect();
        let mut burns: Vec<(usize, V3, f32, f32)> = Vec::new();
        let fire_on = self.any_fire();
        let scan = self.water.scan2;
        // loose bodies by the 0.5 m cells their bounds cover, so a hot or cold particle finds what it touches in one
        // lookup (only built when something in this slice is far from the world temperature)
        let mut bins: std::collections::HashMap<(i32, i32, i32), Vec<usize>> = std::collections::HashMap::new();
        let off_any = (0..budget).any(|s| (self.water.temp_of((scan + s) % n) - amb).abs() > 30.0);
        // reactive fluids (acid) work on the loose bodies they touch whatever their temperature
        let mut reactive = [false; 32];
        let mut corrosive = [false; 32];
        for r in crate::react::REACTIONS.iter().filter(|_| self.detail_on(crate::detail::CHEMISTRY)) {
            if let crate::react::Agent::Fluid(k) = r.agent {
                reactive[k as usize & 31] = true;
                if r.target & crate::material::chem::ORGANIC != 0 {
                    corrosive[k as usize & 31] = true;
                }
            }
        }
        let react_any = (0..budget).any(|s| {
            let i = (scan + s) % n;
            reactive[self.water.kind[i] as usize & 31] && self.water.conc[i] > 0.0
        });
        if off_any || react_any {
            // bins only where this frame's particles are: a 50 m tower piece binned over its whole sphere was ~1 M
            // inserts a frame (4 fps while a few drops of melt lay at its foot)
            let (mut lo, mut hi) = (v3(f32::MAX, f32::MAX, f32::MAX), v3(f32::MIN, f32::MIN, f32::MIN));
            for s in 0..budget {
                let p = self.water.p[(scan + s) % n];
                lo = v3(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
                hi = v3(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
            }
            for (bi, b) in self.bodies.iter().enumerate() {
                let r = b.rad + VS;
                let f = |v: f32| (v * 2.0).floor() as i32;
                for y in f((b.pos.y - r).max(lo.y - 0.5))..=f((b.pos.y + r).min(hi.y + 0.5)) {
                    for z in f((b.pos.z - r).max(lo.z - 0.5))..=f((b.pos.z + r).min(hi.z + 0.5)) {
                        for x in f((b.pos.x - r).max(lo.x - 0.5))..=f((b.pos.x + r).min(hi.x + 0.5)) {
                            bins.entry((x, y, z)).or_default().push(bi);
                        }
                    }
                }
            }
        }
        // heat trades (joules): into world cells, body cells and particles
        // (cell, joules, whether it is the solid this fluid sets into: a melt never re-melts its own casting)
        let mut world_q: Vec<(usize, f32, bool)> = Vec::new();
        // flammable cells whose contact surface reaches their ignition temperature
        let mut lit: Vec<usize> = Vec::new();
        let mut lit_b: Vec<(usize, usize)> = Vec::new();
        let mut body_q: Vec<(usize, usize, f32, bool)> = Vec::new();
        let mut part_q: Vec<(usize, f32)> = Vec::new();
        let mut boiled: Vec<usize> = Vec::new();
        // water soaking into porous solids: (particle, cell)
        let mut soaks: Vec<(usize, usize)> = Vec::new();
        // reactive fluids (acid) touching solids: (particle, cell)
        let mut reacts: Vec<(usize, usize)> = Vec::new();
        // the same on loose bodies: (particle, body index, cell)
        let mut reacts_b: Vec<(usize, usize, usize)> = Vec::new();
        for s in 0..budget {
            let i = (scan + s) % n;
            let fd = &FLUIDS[self.water.kind[i] as usize];
            self.water.age[i] += dts;
            let p = self.water.p[i];
            // burning fuel: held at its flame temperature while it burns (lighting what it lies on), then spent; it
            // smokes as it burns
            if fd.burn > 0.0 {
                if self.water.age[i] > fd.burn {
                    gone.push(i);
                    continue;
                }
                self.water.temp[i] = crate::thermal::liquid_e(fd.t0, fd.melt, fd.therm.lk());
                if self.fx.rng.f() < dts * 0.06 {
                    let r = &mut self.fx.rng;
                    let g = 0.2 + r.f() * 0.1;
                    let v = v3(r.r(0.3), 1.2 + r.f(), r.r(0.3));
                    self.smoke.spawn(p + V3::Y * 0.1, v, [g, g, g], 0.35, 0.15, 1.2, 3.0 + r.f() * 2.0, 0.15);
                }
            }
            let (cx, cy, cz) = p.cell();
            if fire_on && fd.douse > 0.0 && self.douse_at(p, fd.douse) && fd.boil.is_finite() && fd.boil > 0.0 && self.fx.rng.f() < 0.3 {
                boiled.push(i);
            }
            if fd.contact <= 0.0 {
                continue;
            }
            let t = self.water.temp_of(i);
            let ci = fd.therm.c().max(1.0);
            let mut q = 0.0f32;
            let mut faces = 0.0f32;
            // what it lies against
            for (a, b, c) in [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                let (x, y, z) = (cx + a, cy + b, cz + c);
                if !in_bounds(x, y, z) {
                    continue;
                }
                let k = idx(x, y, z);
                let m = self.world.mat[k];
                if m == 0 {
                    continue;
                }
                faces += 1.0;
                let mt = material(m);
                if reactive[self.water.kind[i] as usize & 31] && mt.chem != 0 && self.water.conc[i] > 0.0 {
                    reacts.push((i, k));
                }
                if fd.water > 0.0 && mt.absorb >= SOAK_MIN && self.water.age[i] > 0.5 && self.water.v[i].len_sq() < 0.25 && soaks.last().map_or(true, |l| l.0 != i) {
                    soaks.push((i, k));
                }
                let fixed = mt.class & (class::LOOT | class::FIXED) != 0;
                let tk = if fixed { amb } else { self.cell_temp(k) };
                if (tk - t).abs() < 0.5 {
                    continue;
                }
                let cc = if fixed { f32::INFINITY } else { mt.therm.c() };
                // against its own solid it is one thing across a freezing front, not a fluid on a surface
                let front = if fd.freeze == m { FRONT } else { 1.0 };
                let f = limit_g(contact_g(fd.contact, &mt.therm) * front, ci, cc, dth) * (tk - t);
                q += f;
                if !fixed {
                    world_q.push((k, -f * dth, fd.freeze == m));
                    // a 5 cm cell warms slowly on average, but the face the fluid lies on is near the fluid's
                    // temperature: flammables catch from that surface (piloted ignition)
                    if mt.ignite > 0.0 && t > mt.ignite && surface_temp(fd.contact, &mt.therm, tk, t) >= mt.ignite {
                        lit.push(k);
                    }
                }
            }
            // loose bodies it eats into
            if react_any && reactive[self.water.kind[i] as usize & 31] && self.water.conc[i] > 0.0 {
                if let Some(list) = bins.get(&((p.x * 2.0).floor() as i32, (p.y * 2.0).floor() as i32, (p.z * 2.0).floor() as i32)) {
                    for &bi in list {
                        let b = &self.bodies[bi];
                        let l = b.to_grid(p);
                        let (lx, ly, lz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
                        // fresh stuff first: residue only when nothing else is in reach
                        let mut pick: Option<(usize, bool)> = None;
                        for (a, bb, c) in [(0, 0, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -2, 0), (2, 0, 0), (-2, 0, 0), (0, 0, 2), (0, 0, -2)] {
                            let m = b.get(lx + a, ly + bb, lz + c);
                            let ch = if m != 0 { material(m).chem } else { 0 };
                            if ch == 0 {
                                continue;
                            }
                            let residue = ch == crate::material::chem::RESIDUE;
                            if pick.map_or(true, |p| p.1 && !residue) {
                                pick = Some((b.idx(lx + a, ly + bb, lz + c), residue));
                                if !residue {
                                    break;
                                }
                            }
                        }
                        if let Some((k, _)) = pick {
                            reacts_b.push((i, bi, k));
                        }
                    }
                }
            }
            // loose bodies it touches
            if off_any && (t - amb).abs() > 5.0 {
                if let Some(list) = bins.get(&((p.x * 2.0).floor() as i32, (p.y * 2.0).floor() as i32, (p.z * 2.0).floor() as i32)) {
                    for &bi in list {
                        let b = &self.bodies[bi];
                        let l = b.to_grid(p);
                        let (lx, ly, lz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
                        for (a, bb, c) in [(0, 0, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                            let m = b.get(lx + a, ly + bb, lz + c);
                            if m == 0 {
                                continue;
                            }
                            let k = b.idx(lx + a, ly + bb, lz + c);
                            faces += 1.0;
                            let mt = material(m);
                            let tb = self.body_temp(bi, k);
                            let front = if fd.freeze == m { FRONT } else { 1.0 };
                            let f = limit_g(contact_g(fd.contact, &mt.therm) * front, ci, mt.therm.c(), dth) * (tb - t);
                            q += f;
                            body_q.push((bi, k, -f * dth, fd.freeze == m));
                            if mt.ignite > 0.0 && t > mt.ignite && surface_temp(fd.contact, &mt.therm, tb, t) >= mt.ignite {
                                lit_b.push((bi, k));
                            }
                        }
                    }
                }
            }
            // the fluid around it (each pair is visited from both sides: half each time)
            let nb = self.water.nb[i];
            for &j in &nb.j[..nb.n as usize] {
                let j = j as usize;
                if j >= n {
                    continue;
                }
                let tj = self.water.temp_of(j);
                if (tj - t).abs() < 0.5 {
                    continue;
                }
                let fj = &FLUIDS[self.water.kind[j] as usize];
                if fj.contact <= 0.0 {
                    continue;
                }
                let mut g = 1.0 / (1.0 / (fd.contact * FACE) + 1.0 / (fj.contact * FACE));
                // a pool of one melt stirs itself (convection): it evens out its heat and cools as a whole
                // (only while clearly liquid: near its setting point it lies still and sets from its cold side, as
                // water under an ice crust does)
                if self.water.kind[j] == self.water.kind[i] && fd.melt.is_finite() && t > fd.melt + STIR_K && tj > fd.melt + STIR_K {
                    g *= MELT_STIR;
                }
                let f = 0.5 * limit_g(g, ci, fj.therm.c(), dth) * (tj - t);
                q += f;
                part_q.push((j, -f * dth));
            }
            // the air on its open sides
            let open = (6.0 - faces - nb.n as f32 * 0.5).clamp(0.3, 5.0);
            q -= open * air_loss_dt(t, amb, fd.therm.emis, ci, dth);
            part_q.push((i, q * dth));
            if corrosive[self.water.kind[i] as usize & 31] && self.water.conc[i] > 0.1 {
                // a corrosive fluid burns the skin it touches
                let hu = 4.0 * self.water.conc[i];
                for &(ci, cc) in &chars {
                    if cc.dist_sq(p) < 0.6 * 0.6 {
                        burns.push((ci, p, hu * dts, hu));
                    }
                }
            }
            if t > 70.0 {
                let hu = (t - 40.0) / 125.0;
                for &(ci, cc) in &chars {
                    if cc.dist_sq(p) < 1.2 * 1.2 {
                        burns.push((ci, p, hu * dts * 2.0, hu));
                    }
                }
            }
        }
        self.water.scan2 = (scan + budget) % n.max(1);
        for (j, q) in part_q {
            let c = FLUIDS[self.water.kind[j] as usize].therm.c().max(1.0);
            self.water.temp[j] += q / c;
        }
        for (k, mut q, own) in world_q {
            // a setting puddle does not melt back from the melt still lying against it: it sets as one piece
            // instead of freezing and re-melting cell by cell (a torch, or a different hotter melt, still melts it)
            if q > 0.0 && (own || self.cast.get(&k).map_or(false, |&t0| self.now - t0 < FRESH_CAST)) {
                let mt = material(self.world.mat[k]);
                q = q.min(((mt.melt - self.cell_e(k)) * mt.therm.c()).max(0.0));
            }
            self.add_heat_world(k, q);
        }
        // (no cell keeps a temperature without the heat sim)
        let warm = self.detail_on(crate::detail::HEAT);
        for k in lit {
            let mt = material(self.world.mat[k]);
            if mt.ignite > 0.0 && !self.fires.contains_key(&k) {
                self.fires.insert(k, mt.fuel);
                if warm {
                    let e = self.cell_e(k).max(mt.ignite);
                    self.heat.insert(k, e);
                }
            }
        }
        for (bi, k) in lit_b {
            let Some(b) = self.bodies.get_mut(bi) else { continue };
            b.thaw();
            let mt = material(b.gm[k]);
            if mt.ignite > 0.0 && !b.fire.contains_key(&k) && b.gb[k] != crate::fire::ASH {
                b.fire.insert(k, mt.fuel);
                if warm {
                    let e = b.heat.get(&k).copied().unwrap_or(amb).max(mt.ignite);
                    b.heat.insert(k, e);
                }
            }
        }
        let mut split: Vec<u32> = Vec::new();
        for (bi, k, mut q, own) in body_q {
            if bi >= self.bodies.len() {
                continue;
            }
            if self.bodies[bi].is_cold() {
                // fluid lying on a cold piece at its own temperature changes nothing: it stays cold
                if q.abs() < 1e-3 && !own {
                    continue;
                }
                self.bodies[bi].thaw();
            }
            if q > 0.0 && own {
                let mt = material(self.bodies[bi].gm[k]);
                let e = self.bodies[bi].heat.get(&k).copied().unwrap_or(amb);
                q = q.min(((mt.melt - e) * mt.therm.c()).max(0.0));
            }
            if self.add_heat_body(bi, k, q) == crate::heat::Heated::Changed {
                split.push(self.bodies[bi].id);
            }
        }
        split.sort_unstable();
        split.dedup();
        for id in split {
            self.split_body(id);
        }
        // phase changes: boil off, thaw into another fluid, or set into voxels
        // acid and its like work on what they touch, and are used up doing it
        let mut fizz: Vec<V3> = Vec::new();
        for (i, k) in reacts {
            if i >= self.water.n {
                continue;
            }
            let kind = self.water.kind[i];
            let (h, used) = self.react_use(crate::react::Cell::World(k), crate::react::Agent::Fluid(kind), self.water.conc[i], dts);
            if used > 0.0 {
                self.water.conc[i] -= used;
                if fizz.len() < 8 && self.fx.rng.f() < 0.1 {
                    fizz.push(self.water.p[i]);
                }
                let spent = FLUIDS[kind as usize].spent;
                if self.water.conc[i] <= 0.05 && spent != NO_FLUID {
                    self.water.kind[i] = spent;
                    self.water.conc[i] = 1.0;
                }
            }
            if h == crate::heat::Heated::Changed {
                let p = crate::probe::cell_pos(k);
                self.wake_near(p, 0.4);
            }
        }
        let mut eaten: Vec<u32> = Vec::new();
        for (i, bi, k) in reacts_b {
            if bi < self.bodies.len() {
                self.bodies[bi].thaw();
            }
            if i >= self.water.n || bi >= self.bodies.len() || k >= self.bodies[bi].gm.len() || self.bodies[bi].gm[k] == 0 {
                continue;
            }
            let kind = self.water.kind[i];
            let (h, used) = self.react_use(crate::react::Cell::Body(bi, k), crate::react::Agent::Fluid(kind), self.water.conc[i], dts);
            if used > 0.0 {
                self.water.conc[i] -= used;
                if fizz.len() < 8 && self.fx.rng.f() < 0.1 {
                    fizz.push(self.water.p[i]);
                }
                let spent = FLUIDS[kind as usize].spent;
                if self.water.conc[i] <= 0.05 && spent != NO_FLUID {
                    self.water.kind[i] = spent;
                    self.water.conc[i] = 1.0;
                }
            }
            if h == crate::heat::Heated::Changed {
                eaten.push(self.bodies[bi].id);
            }
        }
        eaten.sort_unstable();
        eaten.dedup();
        for id in eaten {
            // what is left may have fallen into pieces, and it weighs less
            self.split_body(id);
        }
        // fizz: small pale wisps where it bites (the fumes themselves are drawn by the acid's surface haze)
        // (a few a second in all: acid slowly eating a wall must not stack a cloud up its face)
        if let Some(&p) = fizz.first() {
            if self.fx.rng.f() < FIZZ_PER_S / 60.0 {
                let r = &mut self.fx.rng;
                let v = v3(r.r(0.04), 0.08 + r.f() * 0.06, r.r(0.04));
                self.smoke.spawn(p + v3(0.0, 0.03, 0.0), v, [0.86, 0.9, 0.78], 0.12, 0.02, 0.07, 0.6, 0.0);
            }
        }
        // porous things drink the water lying on them (as far as they and the cells they wick into hold it)
        for (i, k) in soaks {
            let kg = FLUIDS[self.water.kind[i] as usize].water;
            if self.soak_room(k) >= kg {
                self.soak(k, kg);
                gone.push(i);
            }
        }
        let n = self.water.n;
        let mut steam: Vec<V3> = Vec::new();
        for s in 0..budget.min(n) {
            let i = (scan + s) % n;
            let fd = &FLUIDS[self.water.kind[i] as usize];
            let lk = fd.therm.lk();
            let e = self.water.temp[i];
            if fd.boil.is_finite() && fd.vap > 0.0 && e >= liquid_e(fd.boil, fd.melt, lk) + fd.vap / fd.therm.cap {
                let name = fd.name;
                self.events.log(self.now, "Fluids", "boil", self.water.p[i], || format!("{name} boiled off"));
                let (gs, gl, p) = (fd.gas, fd.gas_l, self.water.p[i]);
                self.emit_gas(p, gs, gl, (fd.boil - amb).max(0.0));
                gone.push(i);
                if steam.len() < 24 {
                    steam.push(self.water.p[i]);
                }
                continue;
            }
            if fd.thaw != NO_FLUID && fd.melt.is_finite() && e >= fd.melt + lk {
                let to = &FLUIDS[fd.thaw as usize];
                let (a, b) = (fd.name, to.name);
                self.events.log(self.now, "Fluids", "thaw", self.water.p[i], || format!("{a} thawed into {b}"));
                self.water.kind[i] = fd.thaw;
                self.water.temp[i] = liquid_e(fd.melt.max(to.melt), to.melt, to.therm.lk());
                continue;
            }
            if fd.freeze == 0 || !self.water.set[i] || self.water.v[i].len_sq() >= 0.36 {
                continue;
            }
            let grain = material(fd.freeze).class & class::GRAIN != 0;
            let sets = if grain {
                true
            } else if fd.dry > 0.0 {
                self.water.age[i] >= fd.dry
            } else {
                // a drop sets only once it has had a moment to fall or run (a fresh melt never re-welds its kerf)
                fd.melt.is_finite() && e <= fd.melt && self.water.age[i] >= SET_AGE
            };
            if !sets {
                continue;
            }
            let (cx, cy, cz) = self.water.p[i].cell();
            let mut y = cy;
            while y < cy + 4 && self.world.solid(cx, y, cz) {
                y += 1;
            }
            if self.place_voxel(cx, y, cz, fd.freeze) {
                if !grain {
                    let (a, b, t) = (fd.name, material(fd.freeze).name, self.water.temp_of(i));
                    self.events.log(self.now, "Fluids", "set", self.water.p[i], || format!("{a} set into {b} at {t:.0} °C"));
                }
                if in_bounds(cx, y, cz) {
                    let k = idx(cx, y, cz);
                    self.mark_cast(k);
                    // it keeps the heat it set with: a fresh casting is still hot (or a fresh ice block cold)
                    let t = self.water.temp_of(i);
                    if (t - amb).abs() > 0.5 && warm {
                        self.heat.insert(k, t.min(material(fd.freeze).melt));
                    }
                }
                gone.push(i);
            }
        }
        for (k, p) in steam.into_iter().enumerate() {
            if k % 2 == 0 {
                self.fx_smoke(p, 1, 0.03, crate::fluids::SmokeKind::Steam);
            }
            if k == 0 && self.now - self.sizzle_t > 0.12 {
                self.sizzle_t = self.now;
                let f = 3000.0 + self.fx.rng.f() * 1500.0;
                self.fx.noise(0.2, crate::fx::Filter::High, f, 0.1);
            }
        }
        for &i in &boiled {
            // water flashing to steam on a fire
            let fd = &FLUIDS[self.water.kind[i] as usize];
            let (gs, gl, p) = (fd.gas, fd.gas_l, self.water.p[i]);
            self.emit_gas(p, gs, gl, 80.0);
        }
        gone.extend(boiled);
        gone.sort_unstable_by(|a, b| b.cmp(a));
        gone.dedup();
        for i in gone {
            if i < self.water.n {
                self.water.del(i);
            }
        }
        burns.truncate(40);
        for (ci, p, add, max) in burns {
            self.heat_char(ci, p, 0.06, add, max);
        }
    }

    /// Falling grains (30 steps a second): a grain with air below falls; one on a heap slides to a free diagonal
    /// below (so heaps settle at 45 degrees). Only grains that were woken move: those just placed, and those next to
    /// a cell that was emptied.
    pub(crate) fn update_sand(&mut self, dt: f32) {
        self.sand_t += dt;
        if self.sand_t < 1.0 / 30.0 {
            return;
        }
        self.sand_t = 0.0;
        let mut act = std::mem::take(&mut self.world.grain_wake);
        if act.is_empty() {
            return;
        }
        act.sort_unstable();
        act.dedup();
        // lowest first, so a column falls as one
        act.sort_by_key(|&i| xyz(i as usize).1);
        let mut next = Vec::new();
        let budget = act.len().min(6000);
        for &i in &act[..budget] {
            let (x, y, z) = xyz(i as usize);
            let m = self.world.mat[i as usize];
            if m == 0 || material(m).class & class::GRAIN == 0 {
                continue;
            }
            let shade = self.world.shade[i as usize];
            let mut to = None;
            if !self.world.solid(x, y - 1, z) {
                // fall up to 3 cells this step
                let mut ty = y - 1;
                while ty > y - 3 && !self.world.solid(x, ty - 1, z) {
                    ty -= 1;
                }
                to = Some((x, ty, z));
            } else {
                let r = (self.fx.rng.f() * 4.0) as usize;
                for k in 0..4 {
                    let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)][(r + k) % 4];
                    if !self.world.solid(x + dx, y, z + dz) && !self.world.solid(x + dx, y - 1, z + dz) {
                        to = Some((x + dx, y - 1, z + dz));
                        break;
                    }
                }
            }
            let Some((nx, ny, nz)) = to else { continue };
            if !in_bounds(nx, ny, nz) {
                continue;
            }
            self.world.clear_cell(i as usize);
            let j = idx(nx, ny, nz);
            self.world.mat[j] = m;
            self.world.shade[j] = shade;
            self.world.mark_dirty(nx, ny, nz);
            next.push(j);
        }
        next.extend_from_slice(&act[budget..]);
        self.world.grain_wake.extend(next);
    }

    /// Small loose bodies the player walks into get nudged along (they never block: see `SMALL_BODY`).
    pub(crate) fn kick_small_bodies(&mut self) {
        let (p, v) = (self.pl.p, self.pl.v);
        let sp = v3(v.x, 0.0, v.z);
        if sp.len_sq() < 0.25 {
            return;
        }
        for b in &mut self.bodies {
            if b.m >= SMALL_BODY {
                continue;
            }
            let d = b.pos - v3(p.x, b.pos.y, p.z);
            if d.len() < crate::player::PW + b.rad && b.pos.y < p.y + 0.5 && b.pos.y > p.y - 0.2 {
                b.wake();
                if b.v.dot(sp) < sp.len() {
                    b.v += sp * 0.12 + v3(0.0, 0.3, 0.0);
                }
            }
        }
    }

    /// Every light from the sandbox: placed lights, glowing fluid, burning people.
    pub fn sandbox_lights(&self, out: &mut Vec<Light>) {
        self.lamp_lights(out);
        self.fluid_lights(out, 10);
        for p in self.char_fires() {
            let f = 0.8 + 0.2 * (self.now * 21.0 + p.x * 5.0).sin();
            out.push(Light { pos: p + v3(0.0, 0.1, 0.0), color: [1.0, 0.55, 0.2], intensity: 1.4 * f, range: 4.0, ..Default::default() });
        }
    }

    /// E on a loose lump of a collectable material: the cells of that material go into the inventory (up to the
    /// room there is); what is left of the body falls apart by the usual split.
    fn collect_body(&mut self, id: u32, h: &crate::raycast::Hit) -> bool {
        let Some(bi) = self.body_index(id) else { return false };
        let m = self.bodies[bi].get(h.x, h.y, h.z);
        let it = material(m).collect;
        if m == 0 || it == 0 {
            return false;
        }
        self.bodies[bi].thaw();
        let cells: Vec<usize> = (0..self.bodies[bi].gm.len()).filter(|&k| self.bodies[bi].gm[k] == m).collect();
        let mut n = 0;
        for k in cells {
            if self.inv.add(it).is_none() {
                break;
            }
            let b = &mut self.bodies[bi];
            b.gm[k] = 0;
            b.heat.remove(&k);
            b.fire.remove(&k);
            n += 1;
        }
        if n == 0 {
            self.set_hint("Inventory full", crate::game::HintKind::Bad);
            self.fx.deny();
            return true;
        }
        let b = &mut self.bodies[bi];
        b.rev = b.rev.wrapping_add(1);
        if b.gm.iter().all(|&g| g == 0) {
            self.remove_body(id);
        } else {
            self.bodies[bi].wake();
            self.split_body(id);
        }
        self.fx.grab();
        let name = crate::interact::item_def(it).name;
        self.pops.push(crate::game::Pop { text: format!("+{n} {name}"), t: 0.0 });
        let total = self.inv.count(it);
        self.set_hint(format!("{name} ×{total}"), HintKind::Good);
        self.refresh_hand();
        true
    }

    /// E on a collectable material: take the connected lump into the inventory.
    pub(crate) fn collect_at(&mut self, h: &crate::raycast::Hit) -> bool {
        if let Some(id) = h.body {
            return self.collect_body(id, h);
        }
        let m = self.world.get(h.x, h.y, h.z);
        let it = material(m).collect;
        if m == 0 || it == 0 {
            return false;
        }
        let Some(i0) = h.win_cell() else { return false };
        let cells = self.flood(i0, |j| self.world.mat[j] == m, 64);
        let mut n = 0;
        for &k in &cells {
            if self.inv.add(it).is_none() {
                break;
            }
            self.world.clear_cell(k);
            self.heat.remove(&k);
            n += 1;
        }
        if n == 0 {
            self.set_hint("Inventory full", crate::game::HintKind::Bad);
            self.fx.deny();
            return true;
        }
        self.fx.grab();
        let name = crate::interact::item_def(it).name;
        self.pops.push(crate::game::Pop { text: format!("+{n} {name}"), t: 0.0 });
        let total = self.inv.count(it);
        self.set_hint(format!("{name} ×{total}"), HintKind::Good);
        self.refresh_hand();
        true
    }
}

/// Which of `n` sectors (0 at the top, clockwise) a mouse offset points into.
pub fn radial_sector(x: f32, y: f32, n: usize) -> usize {
    let a = x.atan2(-y).rem_euclid(std::f32::consts::TAU);
    let k = (a / std::f32::consts::TAU * n as f32 + 0.5).floor() as usize;
    k % n.max(1)
}

fn ray_sphere(o: V3, d: V3, c: V3, r: f32) -> Option<f32> {
    let oc = c - o;
    let t = oc.dot(d);
    if t < 0.0 {
        return None;
    }
    let d2 = (oc - d * t).len_sq();
    if d2 > r * r {
        None
    } else {
        Some(t - (r * r - d2).sqrt())
    }
}

fn inside(p: V3, lo: V3, hi: V3) -> bool {
    p.x >= lo.x && p.y >= lo.y && p.z >= lo.z && p.x <= hi.x && p.y <= hi.y && p.z <= hi.z
}

/// Voxel cells of an object, centred on the grid origin (cell (i,j,k) spans [i, i+1) * VS).
fn shape_cells(o: &ObjDef, rnd: &mut dyn FnMut() -> f32) -> Vec<Cell> {
    let h = [o.size[0] / VS, o.size[1] / VS, o.size[2] / VS];
    let n = [h[0].ceil() as i32, h[1].ceil() as i32, h[2].ceil() as i32];
    let mut out = Vec::new();
    for j in -n[1]..n[1] {
        for k in -n[2]..n[2] {
            for i in -n[0]..n[0] {
                let c = [(i as f32 + 0.5) / h[0], (j as f32 + 0.5) / h[1], (k as f32 + 0.5) / h[2]];
                let mut m = o.mat;
                let keep = match o.shape {
                    Shape::Ball => {
                        let r2 = c[0] * c[0] + c[1] * c[1] + c[2] * c[2];
                        // stem on top (tomato), stripes (melon)
                        if o.accent != 0 && o.mat == id::TOMATO && j == n[1] - 1 && i.abs() <= 0 && k.abs() <= 0 {
                            m = o.accent;
                        }
                        if o.accent != 0 && o.mat == id::MELON && (k + n[2]) % 3 == 0 {
                            m = o.accent;
                        }
                        r2 <= 1.0
                    }
                    Shape::Block => true,
                    Shape::Crate => {
                        let edge = i == -n[0] || i == n[0] - 1 || k == -n[2] || k == n[2] - 1 || j == -n[1];
                        edge
                    }
                    Shape::Taper => {
                        // thick at -x, a point at +x; leaves on the thick end
                        let t = (c[0] * 0.5 + 0.5).clamp(0.0, 1.0);
                        let rr = 1.0 - t * 0.8;
                        let r2 = c[1] * c[1] + c[2] * c[2];
                        if o.accent != 0 && i == -n[0] {
                            m = o.accent;
                        }
                        r2 <= rr * rr
                    }
                };
                if keep {
                    let s = (90.0 + rnd() * 120.0) as u8;
                    out.push(Cell { i, j, k, m, s, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
                }
            }
        }
    }
    if out.is_empty() {
        out.push(Cell { i: 0, j: 0, k: 0, m: o.mat, s: 128, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
    }
    out
}

/// Zero options for tools without a menu (keeps `Game::opt` the right size).
pub const NO_OPTS: [usize; NTOOLS] = [0; NTOOLS];
