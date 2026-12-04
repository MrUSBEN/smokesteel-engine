//! Chemistry, as a table. A reaction row says which agent (an oxygen jet, a fluid, a gas) acts on what a material
//! is made of (its `chem` bits), from what temperature, how fast, how much heat it gives or takes (kelvin of the
//! target's own heat capacity per cell reacted), and what is left when a cell has fully reacted. The code below only
//! reads rows: iron burning in a cutting jet, acid eating metal and lime fizzing are all the same few lines.
//!
//! Heat goes through `heat::add_heat_world` like any other source, so a reaction that gives more heat than the cell
//! can hold melts it by the ordinary heat rules (iron in an oxygen jet runs off as melt long before it has all
//! burnt); a cell that reaches full progress becomes the row's product.

use std::collections::HashMap;

use crate::game::Game;
use crate::heat::Heated;
use crate::material::{chem, material, Phase};
use crate::probe::{cell_pos, CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, View};

/// What drives a reaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    /// A beam tool's oxygen jet (`Tool::jet`).
    Jet,
    /// A fluid kind touching the cell.
    Fluid(u8),
    /// A gas species in the air next to the cell.
    Gas(u8),
}

/// What a cell becomes once it has fully reacted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    /// What heat would turn it into (its material `phase`).
    Phase,
    /// Nothing: eaten away.
    Gone,
    /// Another material in place.
    Material(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Reaction {
    pub name: &'static str,
    pub agent: Agent,
    /// `chem` bits it acts on.
    pub target: u16,
    /// Lowest temperature (°C) it runs at.
    pub min_t: f32,
    /// Cells reacted per second per unit of agent supply (the jet's share, a fluid's concentration).
    pub rate: f32,
    /// Heat given per cell reacted, as kelvin of the target's own heat capacity (negative takes heat).
    pub heat_k: f32,
    pub product: Product,
}

/// Every reaction. Iron burning in oxygen gives about 4.8 MJ per kilogram of steel: 10 000 K of steel's heat
/// capacity per cell, far more than melting it takes, which is why an oxy-fuel torch cuts steel it could never melt
/// with its flame alone.
pub static REACTIONS: crate::live::LiveTable<Reaction, 1> = crate::live::LiveTable::new([Reaction {
    name: "Iron burns in an oxygen jet",
    agent: Agent::Jet,
    target: chem::IRON,
    min_t: 870.0,
    rate: 1.0,
    heat_k: 10000.0,
    product: Product::Phase,
}]);

/// Editable columns of `REACTIONS` (see `live`).
pub static KNOBS: [crate::live::Knob<Reaction>; 3] = {
    use crate::live::Knob;
    [
        Knob { name: "min_t", get: |r| r.min_t, set: |r, v| r.min_t = v },
        Knob { name: "rate", get: |r| r.rate, set: |r, v| r.rate = v },
        Knob { name: "heat_k", get: |r| r.heat_k, set: |r, v| r.heat_k = v },
    ]
};

/// A cell something can react in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cell {
    World(usize),
    /// Body index, cell.
    Body(usize, usize),
}

/// Reaction progress of partly reacted cells, keyed by world cell or (body id, cell), with the material it was
/// reacting so a cell that changed since starts over.
#[derive(Default)]
pub struct Progress {
    pub map: HashMap<(u32, usize), (u8, f32)>,
    /// Cells reacted (fractions summed) since start, for the debug counters.
    pub total: f32,
}

impl Game {
    /// Agent `a` with supply `s` acts on cell `at` for `dt` seconds: every row it drives that matches the cell's
    /// material and temperature runs. Returns what the heat did.
    pub fn react(&mut self, at: Cell, a: Agent, s: f32, dt: f32) -> Heated {
        if s <= 0.0 || self.is_frozen(crate::probe::sys::REACTIONS) {
            return Heated::Nothing;
        }
        let (m, t, key) = match at {
            Cell::World(k) => (self.world.mat[k], self.cell_temp(k), (0, k)),
            Cell::Body(bi, k) => (self.bodies[bi].gm[k], self.body_temp(bi, k), (self.bodies[bi].id + 1, k)),
        };
        if m == 0 {
            return Heated::Nothing;
        }
        let mt = material(m);
        let mut out = Heated::Nothing;
        for r in REACTIONS.iter() {
            if r.agent != a || mt.chem & r.target == 0 || t < r.min_t {
                continue;
            }
            let e = self.reacting.map.entry(key).or_insert((m, 0.0));
            if e.0 != m {
                *e = (m, 0.0);
            }
            let d = (s * r.rate * dt).min(1.0 - e.1);
            e.1 += d;
            let done = e.1 >= 1.0;
            self.reacting.total += d;
            let j = d * r.heat_k * mt.therm.c();
            let h = match at {
                Cell::World(k) => self.add_heat_world(k, j),
                Cell::Body(bi, k) => self.add_heat_body(bi, k, j),
            };
            if h != Heated::Nothing {
                out = h;
            }
            if h == Heated::Changed {
                self.reacting.map.remove(&key);
                self.events.log(self.now, "React", "react", self.cell_at(at), || format!("{}: {} gave way", r.name, mt.name));
                break;
            }
            if done {
                self.reacting.map.remove(&key);
                self.react_product(at, m, r.product);
                self.events.log(self.now, "React", "react", self.cell_at(at), || format!("{}: {} fully reacted", r.name, mt.name));
                return Heated::Changed;
            }
        }
        if self.reacting.map.len() > 8192 {
            let w = &self.world;
            let bodies = &self.bodies;
            self.reacting.map.retain(|&(b, k), &mut (m, _)| if b == 0 { w.mat[k] == m } else { bodies.iter().any(|x| x.id + 1 == b && x.gm.get(k) == Some(&m)) });
        }
        out
    }

    fn cell_at(&self, at: Cell) -> crate::math::V3 {
        match at {
            Cell::World(k) => cell_pos(k),
            Cell::Body(bi, k) => {
                let b = &self.bodies[bi];
                let (x, y, z) = b.cell_of(k);
                let vs = crate::world::VS;
                b.to_world(crate::math::v3((x as f32 + 0.5) * vs, (y as f32 + 0.5) * vs, (z as f32 + 0.5) * vs))
            }
        }
    }

    fn react_product(&mut self, at: Cell, m: u8, p: Product) {
        let p = match (p, material(m).phase) {
            (Product::Phase, Phase::Solid(to)) => Product::Material(to),
            (Product::Phase, Phase::Gone) => Product::Gone,
            (p, _) => p,
        };
        let pos = self.cell_at(at);
        match (at, p) {
            (Cell::World(k), Product::Phase) => self.melt_cell(k, pos, m),
            (Cell::World(k), Product::Gone) => {
                self.sheet_loss(k);
                self.world.clear_cell(k);
                self.heat.remove(&k);
                self.fires.remove(&k);
                self.wake_near(pos, 0.4);
            }
            (Cell::World(k), Product::Material(to)) => {
                let (x, y, z) = crate::world::xyz(k);
                self.world.set(x, y, z, to);
                self.world.mark_dirty(x, y, z);
                self.world.mark_stab(x, z);
            }
            (Cell::Body(bi, k), p) => {
                let b = &mut self.bodies[bi];
                b.fire.remove(&k);
                match p {
                    Product::Material(to) => b.gm[k] = to,
                    _ => {
                        b.gm[k] = 0;
                        b.heat.remove(&k);
                    }
                }
                b.rev = b.rev.wrapping_add(1);
                b.wake();
                if p == Product::Phase {
                    self.pour_melt(pos, m);
                }
            }
        }
    }
}

// ---------------- debug ----------------

fn dbg_progress(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (&(b, k), &(_, p)) in &g.reacting.map {
        if out.len() >= v.budget {
            break;
        }
        let m = if b == 0 {
            crate::probe::world_mark(k, p)
        } else if let Some(body) = g.bodies.iter().find(|x| x.id + 1 == b) {
            crate::probe::body_mark(body, k, p)
        } else {
            continue;
        };
        if v.sees(m.p) {
            out.push(m);
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    let (m, key) = match t {
        Target::World(k) => (g.world.mat[k], (0, k)),
        Target::Body(bi, k) => (g.bodies[bi].gm[k], (g.bodies[bi].id + 1, k)),
        Target::Particle(_) => return,
    };
    let mt = material(m);
    for r in REACTIONS.iter() {
        if mt.chem & r.target != 0 {
            out.push(("reacts".into(), format!("{} (from {:.0} °C, {:+.0} K per cell)", r.name, r.min_t, r.heat_k)));
        }
    }
    if let Some(&(_, p)) = g.reacting.map.get(&key) {
        out.push(("reacted".into(), format!("{:.0} %", p * 100.0)));
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Reactions",
    bit: crate::probe::sys::REACTIONS,
    fields: &[FieldDef { id: "react", name: "Reaction progress", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_progress }],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "partly reacted cells", unit: "", get: |g| g.reacting.map.len() as f32 },
        CounterDef { name: "cells reacted since start", unit: "", get: |g| g.reacting.total },
    ],
    inspect: dbg_inspect,
};
