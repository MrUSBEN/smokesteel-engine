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
use crate::fluids::fluid;
use crate::gas::{gas, NO_GAS};
use crate::heat::Heated;
use crate::material::{chem, material, Phase};
const GOO: u8 = crate::material::id::BLACK_GOO;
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
    /// Gas given off (`gas::GASES` species, `gas::NO_GAS` = none) in litres per cell reacted.
    pub gas: u8,
    pub gas_l: f32,
    /// Agent used up per cell reacted: strength (`Water::conc`) a fluid particle loses.
    pub uses: f32,
    /// Share of fully reacted cells that become `product`; the rest are gone (mass lost as gas and solution).
    pub keep: f32,
}

/// Every reaction. Iron burning in oxygen gives about 4.8 MJ per kilogram of steel: 10 000 K of steel's heat
/// capacity per cell, far more than melting it takes, which is why an oxy-fuel torch cuts steel it could never melt
/// with its flame alone.
/// Acid on iron: about 400 litres of hydrogen per 5 cm cell of steel; on lime, about 80 litres of carbon dioxide.
pub static REACTIONS: crate::live::LiveTable<Reaction, 5> = crate::live::LiveTable::new([
    Reaction { name: "Iron burns in an oxygen jet", agent: Agent::Jet, target: chem::IRON, min_t: 870.0, rate: 1.0, heat_k: 10000.0, product: Product::Phase, gas: NO_GAS, gas_l: 0.0, uses: 0.0, keep: 1.0 },
    // acid: what it eats turns partly to black goo (lighter: the rest went off as gas and into the acid)
    Reaction { name: "Acid eats iron", agent: Agent::Fluid(fluid::ACID), target: chem::IRON, min_t: -30.0, rate: 0.25, heat_k: 60.0, product: Product::Material(GOO), gas: gas::H2, gas_l: 400.0, uses: 1.5, keep: 0.15 },
    Reaction { name: "Acid fizzes through lime", agent: Agent::Fluid(fluid::ACID), target: chem::CARBONATE, min_t: -30.0, rate: 0.35, heat_k: 20.0, product: Product::Material(GOO), gas: gas::CO2, gas_l: 80.0, uses: 1.5, keep: 0.1 },
    Reaction { name: "Acid rots organics to goo", agent: Agent::Fluid(fluid::ACID), target: chem::ORGANIC, min_t: -30.0, rate: 2.0, heat_k: 30.0, product: Product::Material(GOO), gas: NO_GAS, gas_l: 0.0, uses: 0.25, keep: 0.6 },
    Reaction { name: "Acid dissolves goo", agent: Agent::Fluid(fluid::ACID), target: chem::RESIDUE, min_t: -30.0, rate: 0.02, heat_k: 10.0, product: Product::Gone, gas: NO_GAS, gas_l: 0.0, uses: 1.0, keep: 0.0 },
]);

/// Editable columns of `REACTIONS` (see `live`).
pub static KNOBS: [crate::live::Knob<Reaction>; 6] = {
    use crate::live::Knob;
    [
        Knob { name: "keep", get: |r| r.keep, set: |r, v| r.keep = v },
        Knob { name: "min_t", get: |r| r.min_t, set: |r, v| r.min_t = v },
        Knob { name: "rate", get: |r| r.rate, set: |r, v| r.rate = v },
        Knob { name: "heat_k", get: |r| r.heat_k, set: |r, v| r.heat_k = v },
        Knob { name: "gas_l", get: |r| r.gas_l, set: |r, v| r.gas_l = v },
        Knob { name: "uses", get: |r| r.uses, set: |r, v| r.uses = v },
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
        self.react_use(at, a, s, dt).0
    }

    /// `react`, also returning how much agent the reactions used up (see `Reaction::uses`).
    pub fn react_use(&mut self, at: Cell, a: Agent, s: f32, dt: f32) -> (Heated, f32) {
        let mut used = 0.0;
        if s <= 0.0 || self.is_frozen(crate::probe::sys::REACTIONS) || !self.detail_on(crate::detail::CHEMISTRY) {
            return (Heated::Nothing, used);
        }
        let (m, t, key) = match at {
            Cell::World(k) => (self.world.mat[k], self.cell_temp(k), (0, k)),
            Cell::Body(bi, k) => (self.bodies[bi].cell_at(k).0, self.body_temp(bi, k), (self.bodies[bi].id + 1, k)),
        };
        if m == 0 {
            return (Heated::Nothing, used);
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
            used += d * r.uses;
            if r.gas != NO_GAS && d > 0.0 {
                let p = self.cell_at(at);
                self.emit_gas(p, r.gas, d * r.gas_l, r.heat_k.max(0.0) * 0.2);
            }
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
                // a fixed share of cells leaves the product, picked by a hash of the cell so it does not flicker
                let roll = crate::world::hash(key.1 as i32, key.0 as i32, 77);
                let product = if roll < r.keep { r.product } else { Product::Gone };
                self.react_product(at, m, product);
                self.events.log(self.now, "React", "react", self.cell_at(at), || format!("{}: {} fully reacted", r.name, mt.name));
                return (Heated::Changed, used);
            }
        }
        if self.reacting.map.len() > 8192 {
            let w = &self.world;
            let bodies = &self.bodies;
            self.reacting.map.retain(|&(b, k), &mut (m, _)| if b == 0 { w.mat[k] == m } else { bodies.iter().any(|x| x.id + 1 == b && k < x.grid_len() && x.cell_at(k).0 == m) });
        }
        (out, used)
    }

    /// Cell `at`, partly reacted while it was `m`, goes the rest of the way at once (chemistry turned off).
    pub(crate) fn react_end(&mut self, at: Cell, m: u8) {
        let (now, t, key) = match at {
            Cell::World(k) => (self.world.mat[k], self.cell_temp(k), (0, k)),
            Cell::Body(bi, k) if k < self.bodies[bi].grid_len() => (self.bodies[bi].cell_at(k).0, self.body_temp(bi, k), (self.bodies[bi].id + 1, k)),
            _ => return,
        };
        // (what reacted with it is not kept: the first row that could have)
        let row = REACTIONS.iter().find(|r| material(m).chem & r.target != 0 && t >= r.min_t).copied();
        if let Some(r) = row.filter(|_| now == m && m != 0) {
            let roll = crate::world::hash(key.1 as i32, key.0 as i32, 77);
            self.react_product(at, m, if roll < r.keep { r.product } else { Product::Gone });
        }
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
                self.world.mark_stab(x, y, z);
            }
            (Cell::Body(bi, k), p) => {
                self.bodies[bi].thaw();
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
        Target::Body(bi, k) => (g.bodies[bi].cell_at(k).0, (g.bodies[bi].id + 1, k)),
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
