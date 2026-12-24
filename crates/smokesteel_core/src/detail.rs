//! Detail sims (ENGINE-SPEC `[detail]`): the core always runs and is coarse; what is finer than it is a row here, and a
//! project lists the ones it uses (`detail = ...` in project.txt). One that is off costs nothing: no update, no scan, and
//! nothing new goes into it. What would feed it takes the core's result instead (`off`), with its mass.
//!
//! Turned off while it has something going (`end`), it hands that over to the core or brings it to its true end;
//! nothing is dropped or left standing (`live` counts what is). Apart from the debug layer's freeze bits
//! (`Game::frozen`), which hold a system still as it is.
//!
//! Two of them take what the rest of the engine makes as it comes: a cell set alight goes into `Game::fires` and a drop
//! of liquid into `Game::water` whoever makes it. With their sim off those two lists are only a tray, emptied into the
//! core every tick (`fires_to_blocks`, `land_drops`), so no caller has to ask which of the two is running.

use std::collections::BTreeMap;

use crate::blockfire::{bkey, BKey, TAKE};
use crate::columns::PARTICLE_M3;
use crate::fluids::{FLUIDS, NO_FLUID};
use crate::game::Game;
use crate::gas::CELL_L;
use crate::material::{class, material};
use crate::math::{v3, V3};
use crate::probe::sys;
use crate::world::{idx, in_bounds, xyz, VS};

/// One optional sim.
pub struct Detail {
    /// Its name in project.txt.
    pub name: &'static str,
    pub desc: &'static str,
    /// The system it is part of (`probe::sys`).
    pub bit: u32,
    /// What the core does without it.
    pub off: &'static str,
    /// What it has going now (cells, particles, things); 0 when it is off.
    pub live: fn(&Game) -> usize,
    /// Turned off: hand over what is going.
    end: fn(&mut Game),
    /// Turned on: find what it works on.
    begin: fn(&mut Game),
}

pub const CHEMISTRY: usize = 0;
pub const HEAT: usize = 1;
pub const SOFT: usize = 2;
pub const ELECTRICITY: usize = 3;
pub const RADIATION: usize = 4;
pub const MOISTURE: usize = 5;
pub const FIRE_CELLS: usize = 6;
pub const CASTING: usize = 7;
pub const GAS: usize = 8;
pub const PARTICLES: usize = 9;

fn nothing(_: &mut Game) {}

/// In the order they hand over: what one leaves (melt, steam, drops) a later one still takes.
pub static DETAILS: [Detail; 10] = [
    Detail {
        name: "chemistry",
        desc: "reactions: acid eats metal, lime and flesh, iron burns in an oxygen jet",
        bit: sys::REACTIONS,
        off: "nothing reacts: acid is a liquid like any other, a cutting jet is only its flame",
        live: |g| g.reacting.map.len(),
        end: Game::end_reactions,
        begin: nothing,
    },
    Detail {
        name: "heat",
        desc: "temperature of every 5 cm cell: conduction, glow, melting, forging",
        bit: sys::THERMAL,
        off: "a flame lights or melts a cell at once, as often as its heat would have; nothing stays warm",
        live: |g| g.heat.len() + g.bodies.iter().map(|b| b.heat.len()).sum::<usize>(),
        end: Game::heat_off,
        begin: Game::begin_heat,
    },
    Detail {
        name: "soft",
        desc: "ropes, cables, cloth and soft balls",
        bit: sys::SOFT,
        off: "they are stiff loose pieces",
        live: |g| g.softs.list.len(),
        end: Game::end_softs,
        begin: nothing,
    },
    Detail {
        name: "electricity",
        desc: "circuits: batteries, mains, shorts, shocks, arcs",
        bit: sys::ELECTRIC,
        off: "nothing is live",
        live: |g| g.elec.sources.len() + g.elec.cells.len() + g.elec.arcs.len(),
        end: |g| g.elec = Default::default(),
        begin: nothing,
    },
    Detail {
        name: "radiation",
        desc: "gamma dose from radioactive cells and fluids, shielding",
        bit: sys::RADIATION,
        off: "nothing radiates (doses taken stay)",
        live: |g| g.rad.sources.len() + g.rad.clusters.len(),
        end: Game::end_radiation,
        begin: nothing,
    },
    Detail {
        name: "moisture",
        desc: "water soaking into porous cells, wicking, drying",
        bit: sys::MOISTURE,
        off: "water stays on what it lies on",
        live: |g| g.moist.wet.len(),
        end: Game::end_moisture,
        begin: nothing,
    },
    Detail {
        name: "fire-cells",
        desc: "fire on single 5 cm cells, where a tool or a match lights them",
        bit: sys::FIRE,
        off: "what catches burns as 1 m blocks (loose pieces as 30 cm zones), and chars",
        live: |g| g.fire_cells() + g.bodies.iter().filter(|b| b.zones.is_none()).map(|b| b.fire.len()).sum::<usize>(),
        end: Game::end_fire_cells,
        begin: nothing,
    },
    Detail {
        name: "casting",
        desc: "what sets or melts together comes loose as one casting",
        bit: sys::CASTS,
        off: "it is part of the world where it set",
        live: |g| g.cast.len(),
        end: Game::end_casts,
        begin: nothing,
    },
    Detail {
        name: "gas",
        desc: "20 cm gas grid: leaks, pockets, burning gas, bad air, warm air",
        bit: sys::GAS,
        off: "gas is puffs that drift off (a room's air is still used up by its fire)",
        live: |g| g.gas.boxes.len() + g.gas.coarse.len(),
        end: Game::end_gas,
        begin: nothing,
    },
    Detail {
        name: "particles",
        desc: "liquid and grains as particles: jets, splashes, pours, melt",
        bit: sys::FLUIDS,
        off: "liquid runs in columns; grains and melt lie as cells where they land",
        live: |g| g.water.n,
        end: Game::end_particles,
        begin: nothing,
    },
];

/// Every row on.
pub const ALL: u32 = (1 << DETAILS.len()) - 1;

/// Drops brought down a tick with the particles off (a blast in sand knocks loose thousands).
const LAND_PER_TICK: usize = 1500;
/// Cells a drop inside something solid looks up for air.
const RISE: i32 = 400;
/// Hotter than this (°C) a drop lights what it lands on.
const LIGHTS_T: f32 = 300.0;
/// Seconds in which cells set alight get to their blocks (a few blocks a fire tick).
const FIRE_WAIT: f32 = 5.0;
/// Puffs a gas grid turned off leaves at most, and steam puffs of a dried-out wet spot.
const END_PUFFS: usize = 60;

/// The rows named in `text` (commas or spaces between; `all`, `none`) and the words that name none.
pub fn parse(text: &str) -> (u32, Vec<String>) {
    let (mut set, mut bad) = (0, Vec::new());
    for w in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|w| !w.is_empty()) {
        let w = w.to_ascii_lowercase();
        match DETAILS.iter().position(|d| d.name == w) {
            Some(i) => set |= 1 << i,
            None if w == "all" => set |= ALL,
            None if w == "none" => {}
            None => bad.push(w),
        }
    }
    (set, bad)
}

/// `set` as `parse` reads it.
pub fn names(set: u32) -> String {
    match set & ALL {
        ALL => "all".into(),
        0 => "none".into(),
        s => DETAILS.iter().enumerate().filter(|(i, _)| s >> i & 1 != 0).map(|(_, d)| d.name).collect::<Vec<_>>().join(", "),
    }
}

impl Game {
    /// Is row `d` of `DETAILS` on?
    #[inline]
    pub fn detail_on(&self, d: usize) -> bool {
        self.detail >> d & 1 != 0
    }

    /// The rows that are on, a bit each.
    pub fn detail(&self) -> u32 {
        self.detail
    }

    /// Run with these rows of `DETAILS` on (between steps). A command like the player's: it is in recordings.
    pub fn set_detail(&mut self, set: u32) {
        if set & ALL != self.detail {
            self.apply(0, crate::input::Cmd::Detail(set & ALL));
        }
    }

    pub(crate) fn apply_detail(&mut self, set: u32) {
        let was = self.detail;
        for (i, d) in DETAILS.iter().enumerate() {
            if was & !set & 1 << i != 0 {
                // (still on while it hands over: it ends by its own rules)
                (d.end)(self);
                self.detail &= !(1 << i);
            }
        }
        self.detail = set & ALL;
        for (i, d) in DETAILS.iter().enumerate() {
            if set & !was & 1 << i != 0 {
                (d.begin)(self);
            }
        }
        let at = self.cam_pos;
        self.events.log(self.now, "Detail", "set", at, || names(set));
    }

    /// Rows that are off and still have something (`Game::unfinished`): a line for each.
    pub fn detail_left(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (i, d) in DETAILS.iter().enumerate().filter(|(i, _)| !self.detail_on(*i)) {
            let n = (d.live)(self);
            // (cells lit since the last fire tick are on their way to their block)
            if n > 0 && (i != FIRE_CELLS || self.now - self.fires_clear > FIRE_WAIT) {
                out.push(format!("{} is off and still has {n} (row {i})", d.name));
            }
        }
        out
    }

    // ---------------- heat ----------------

    /// No cell temperatures: `j` joules from something at `max` °C bring a cell of `m` all the way to catching or
    /// melting, or do nothing, with the odds of their share of the heat that takes. Over many ticks a cell goes as soon as
    /// it would have with its heat kept, and nothing has to be remembered. Returns the heat content it is brought to.
    pub(crate) fn heat_once(&mut self, m: u8, j: f32, max: f32, burning: bool) -> Option<f32> {
        let mt = material(m);
        let de = j / mt.therm.c().max(1.0);
        let to = if mt.ignite > 0.0 && max >= mt.ignite && !burning {
            mt.ignite
        } else if mt.melts() && max >= mt.melt {
            mt.melt + mt.therm.lk()
        } else {
            return None;
        };
        // (a hair past it, so rounding never leaves it just short)
        (self.fx.rng.f() * (to - self.ambient).max(1.0) < de).then_some(to + 1.0)
    }

    /// Cells more than half molten melt, the rest are at the world's temperature.
    fn heat_off(&mut self) {
        let half = |m: u8, e: f32| {
            let mt = material(m);
            m != 0 && mt.melts() && mt.hold_t <= 0.0 && e > mt.melt + mt.therm.lk() * 0.5
        };
        let mut melt: Vec<usize> = self.heat.iter().filter(|(&k, &e)| half(self.world.mat[k], e)).map(|(&k, _)| k).collect();
        melt.sort_unstable();
        for k in melt {
            let m = self.world.mat[k];
            if m != 0 {
                self.melt_cell(k, crate::probe::cell_pos(k), m);
                self.wake_near(crate::probe::cell_pos(k), 0.4);
            }
        }
        let hot: Vec<u32> = self.bodies.iter().filter(|b| !b.heat.is_empty()).map(|b| b.id).collect();
        for id in hot {
            let Some(bi) = self.body_index(id) else { continue };
            self.bodies[bi].thaw();
            let b = &self.bodies[bi];
            let mut melt: Vec<usize> = b.heat.iter().filter(|(&k, &e)| half(b.gm[k], e)).map(|(&k, _)| k).collect();
            melt.sort_unstable();
            let mut gone = false;
            for k in melt {
                let th = material(self.bodies[bi].gm[k]).therm;
                gone |= self.add_heat_body(bi, k, th.lk() * th.c().max(1.0)) == crate::heat::Heated::Changed;
            }
            if gone {
                self.split_body(id);
            }
        }
        for b in &mut self.bodies {
            b.heat.clear();
        }
        self.heat.clear();
        self.melting.clear();
        self.contact_due = false;
        self.therm_mul = 1;
    }

    fn begin_heat(&mut self) {
        // (big worlds have no fed heat sources to list: see `new_outskirts`)
        if self.outskirts.is_none() {
            self.seed_heat_sources();
        }
    }

    // ---------------- chemistry, moisture, casts ----------------

    /// Cells more than half eaten go the way the reaction would have taken them, the rest stay what they are.
    fn end_reactions(&mut self) {
        let mut v: Vec<((u32, usize), (u8, f32))> = self.reacting.map.drain().collect();
        v.sort_unstable_by_key(|e| e.0);
        let mut split: Vec<u32> = Vec::new();
        for ((b, k), (m, done)) in v {
            if done < 0.5 {
                continue;
            }
            let at = if b == 0 {
                crate::react::Cell::World(k)
            } else {
                let Some(bi) = self.body_index(b - 1) else { continue };
                split.push(b - 1);
                crate::react::Cell::Body(bi, k)
            };
            self.react_end(at, m);
        }
        split.dedup();
        for id in split {
            self.split_body(id);
        }
    }

    /// What is wet dries out: its water goes off as steam.
    fn end_moisture(&mut self) {
        let mut wet: Vec<(usize, f32)> = self.moist.wet.drain().collect();
        wet.sort_unstable_by_key(|w| w.0);
        self.moist.boiled += wet.iter().map(|w| w.1).sum::<f32>();
        for &(k, _) in wet.iter().step_by(wet.len() / END_PUFFS + 1) {
            self.fx_smoke(crate::probe::cell_pos(k), 1, 0.05, crate::fluids::SmokeKind::Steam);
        }
    }

    /// What was still curing is part of the world, and the support rule judges it.
    fn end_casts(&mut self) {
        let mut v: Vec<usize> = self.cast.drain().map(|c| c.0).collect();
        v.sort_unstable();
        for k in v {
            let (x, y, z) = xyz(k);
            self.world.mark_stab(x, y, z);
        }
    }

    // ---------------- fire ----------------

    /// Cells burning by themselves (the flames of a burning block light its own cells again and again; those are its).
    fn fire_cells(&self) -> usize {
        self.fires.keys().filter(|&&k| { let (x, y, z) = xyz(k); !self.blocks.covers(x, y, z) }).count()
    }

    /// Blocks with enough burning cells go on burning as blocks, single cells are charred and out.
    fn end_fire_cells(&mut self) {
        let mut per: BTreeMap<BKey, Vec<usize>> = BTreeMap::new();
        for &k in self.fires.keys() {
            let (x, y, z) = xyz(k);
            per.entry(bkey(x, y, z)).or_default().push(k);
        }
        for (_, mut v) in per.into_iter().filter(|p| p.1.len() < TAKE as usize) {
            v.sort_unstable();
            for k in v {
                self.put_out_world(k);
            }
        }
        self.fire_far.clear();
        self.fire_order.clear();
        self.fire_scan = 0;
        self.fires_clear = self.now;
    }

    /// Cells set alight since the last fire tick light their blocks, `most` blocks a tick (each is read once); what
    /// has nothing left to burn is charred and out.
    pub(crate) fn fires_to_blocks(&mut self, most: usize) {
        if self.fires.is_empty() {
            self.fires_clear = self.now;
            return;
        }
        let mut per: BTreeMap<BKey, Vec<usize>> = BTreeMap::new();
        for &k in self.fires.keys() {
            let (x, y, z) = xyz(k);
            per.entry(bkey(x, y, z)).or_default().push(k);
        }
        let mut lit = 0;
        for (b, mut v) in per {
            if !self.blocks.on.contains_key(&b) {
                if lit >= most {
                    continue;
                }
                lit += 1;
                if !self.light_block(b) {
                    v.sort_unstable();
                    for k in v {
                        self.put_out_world(k);
                    }
                    continue;
                }
            }
            for k in v {
                self.fires.remove(&k);
            }
        }
        if self.fires.is_empty() {
            self.fires_clear = self.now;
        }
    }

    // ---------------- gas ----------------

    /// The gas in the grid drifts off as puffs, from where there was most of it.
    fn end_gas(&mut self) {
        let boxes = std::mem::take(&mut self.gas.boxes);
        // litres by 2 m cell and species
        let mut at: BTreeMap<(i32, i32, i32, usize), f32> = BTreeMap::new();
        for b in boxes {
            self.gas.c.drain_box(b.lo, b.hi, |(x, y, z), v| {
                for (s, f) in v.into_iter().enumerate().filter(|f| f.1 > 0.0) {
                    *at.entry((x.div_euclid(10), y.div_euclid(10), z.div_euclid(10), s)).or_insert(0.0) += f * CELL_L;
                }
            });
        }
        let mut v: Vec<_> = at.into_iter().collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        for ((x, y, z, s), l) in v.into_iter().take(END_PUFFS) {
            self.vapour_puffs(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * 2.0, s as u8, l.min(120.0));
        }
        self.gas.clear();
    }

    // ---------------- soft things ----------------

    fn end_softs(&mut self) {
        self.softs.held = None;
        for s in std::mem::take(&mut self.softs.list) {
            self.stiffen(s);
        }
    }

    /// A soft thing as a loose piece of its row's `stiff` material, in the shape it has now; what hung on it falls.
    pub(crate) fn stiffen(&mut self, s: crate::soft::Soft) {
        let def = crate::soft::SOFTS[s.def];
        let mut at = std::collections::BTreeSet::new();
        for l in s.links.iter().filter(|l| l.kind != 1) {
            let (a, b) = (s.x[l.a as usize], s.x[l.b as usize]);
            let n = (a.dist(b) / (VS * 0.5)).ceil().max(1.0) as i32;
            for i in 0..=n {
                at.insert((a + (b - a) * (i as f32 / n as f32)).cell());
            }
        }
        let cells: Vec<crate::bodies::Cell> = at
            .into_iter()
            .filter(|c| !self.world.solid(c.0, c.1, c.2))
            .map(|(i, j, k)| crate::bodies::Cell { i, j, k, m: def.stiff, s: 128, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 })
            .collect();
        self.build_body(&cells, crate::bodies::WORLD_FRAME, Some(V3::ZERO), Some(V3::ZERO));
        for &(_, id, _) in &s.ties {
            if let Some(bi) = self.body_index(id) {
                self.bodies[bi].wake();
            }
        }
    }

    // ---------------- liquids and grains ----------------

    /// The particles' update with them off: what taps and tools made since the last tick comes down.
    pub(crate) fn update_drops(&mut self, dt: f32) {
        let me = self.pl.p;
        let mut taps = std::mem::take(&mut self.taps);
        for t in taps.iter_mut().filter(|t| t.on && t.p.dist(me) <= t.range) {
            t.acc += t.rate * dt;
            while t.acc >= 1.0 {
                t.acc -= 1.0;
                self.water.add_kind(t.p, t.dir * t.speed, t.kind, V3::ZERO);
            }
        }
        self.taps = taps;
        self.land_drops(LAND_PER_TICK);
        self.drain_cols(dt);
    }

    fn end_particles(&mut self) {
        // (first: what sets on the way down is a cell, and nothing makes new drops here)
        self.land_drops(usize::MAX);
        self.water.quench.clear();
        self.world.fmask_clear();
    }

    /// Up to `most` particles come to where they would have ended: liquid joins the columns, grains and melt lie as
    /// cells, what boils in this air is gone as gas, burning fuel lights what it lands on.
    fn land_drops(&mut self, most: usize) {
        let n = self.water.n.min(most);
        if n == 0 {
            return;
        }
        self.water.ambient = self.ambient;
        self.cols.ambient = self.ambient;
        self.cols.focus = self.pl.p;
        let mut drops: Vec<Drop> = Vec::with_capacity(n);
        for _ in 0..n {
            let i = self.water.n - 1;
            let w = &self.water;
            let mut d = Drop { p: w.p[i], v: w.v[i], kind: w.kind[i], e: w.temp[i], t: w.temp_of(i), m: w.mass[i] };
            // (spent acid is what it turns into)
            let spent = FLUIDS[d.kind as usize].spent;
            if w.conc[i] <= 0.05 && spent != NO_FLUID {
                d.kind = spent;
            }
            self.water.del_keep_prev(i);
            drops.push(d);
        }
        // lowest first, so what sets piles up
        drops.sort_by(|a, b| a.p.y.total_cmp(&b.p.y));
        // liquid by square metre: (where, m³, heat)
        let mut pours: BTreeMap<(i32, i32, i32, u8), (V3, f32, f32)> = BTreeMap::new();
        let mut burns: BTreeMap<(i32, i32, i32), V3> = BTreeMap::new();
        for d in drops {
            let fd = &FLUIDS[d.kind as usize];
            let grain = fd.freeze != 0 && material(fd.freeze).class & class::GRAIN != 0;
            let sets = fd.freeze != 0 && (grain || fd.dry > 0.0 || fd.melt.is_finite() && fd.melt > self.ambient);
            let Some(at) = self.comes_down(d.p, d.v) else { continue };
            if fd.burn > 0.0 {
                burns.entry(((at.x * 2.0).floor() as i32, (at.y * 2.0).floor() as i32, (at.z * 2.0).floor() as i32)).or_insert(at);
            } else if fd.boil <= self.ambient {
                // (the liquid it fell into gives the heat: a jet of nitrogen freezes a lake over)
                self.cols.heat(&self.world, at, -(fd.vap * PARTICLE_M3 * d.m));
                self.emit_gas(at, fd.gas, fd.gas_l * d.m, 0.0);
            } else if sets {
                for _ in 0..d.m.round().max(1.0) as usize {
                    self.lay_drop(at, fd.freeze, d.t);
                }
            } else {
                let e = pours.entry((at.x.floor() as i32, at.z.floor() as i32, (at.y * 0.5).floor() as i32, d.kind)).or_insert((at, 0.0, 0.0));
                let vol = PARTICLE_M3 * d.m;
                e.1 += vol;
                e.2 += vol * d.e;
            }
        }
        for at in burns.into_values() {
            self.ignite_area(at, 0.25);
            self.fx_smoke(at + V3::Y * 0.1, 1, 0.1, crate::fluids::SmokeKind::Soot);
        }
        for ((.., kind), (at, vol, heat)) in pours {
            // water puts out what burns under it
            let douse = FLUIDS[kind as usize].douse * (vol / PARTICLE_M3);
            if douse > 0.0 && self.any_fire() {
                self.douse_at(at, douse);
            }
            self.pour(at, vol, kind, heat / vol.max(1e-9));
            self.fx.spray(at + V3::Y * 0.05, 2, 0.8, 0.15);
        }
    }

    /// Liquid into the column under `p`, or the nearest beside it where that one is a wall.
    pub(crate) fn pour(&mut self, p: V3, vol: f32, kind: u8, e: f32) {
        for r in 0..4i32 {
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dz.abs()) == r && self.cols.add(&self.world, p + v3(dx as f32, 0.0, dz as f32), vol, kind, Some(e)) {
                        return;
                    }
                }
            }
        }
        // walled in on every side: it is gone as steam
        self.fx_smoke(p, 1, 0.1, crate::fluids::SmokeKind::Steam);
    }

    /// Where a drop at `p` with speed `v` comes down (the last air on its way): along its throw, then straight down.
    fn comes_down(&self, mut p: V3, mut v: V3) -> Option<V3> {
        let air = |p: V3| {
            let c = p.cell();
            !self.world.solid(c.0, c.1, c.2)
        };
        let mut up = 0;
        while !air(p) {
            // inside something: out of its top
            p.y += VS;
            up += 1;
            if up > RISE {
                return None;
            }
        }
        // blown at a wall (melt out of a cut): back the way it came
        if !air(p + v * (VS / v.len().max(0.1))) {
            v = v3(-v.x, v.y.abs().max(1.0), -v.z);
        }
        for _ in 0..600 {
            let h = (VS * 0.9 / v.len().max(0.5)).min(0.05);
            v.y -= 9.8 * h;
            let q = p + v * h;
            if !air(q) {
                break;
            }
            p = q;
        }
        let (x, mut y, z) = p.cell();
        while y > self.world.floor() && !self.world.solid(x, y - 1, z) {
            y -= 1;
        }
        Some(v3(p.x, (y as f32 + 0.5) * VS, p.z))
    }

    /// A drop that sets lies down as a cell of `m` at or beside `at`: it rolls off a heap to where it is held up.
    fn lay_drop(&mut self, at: V3, m: u8, t: f32) {
        let (mut x, mut y, mut z) = at.cell();
        while self.world.solid(x, y, z) {
            y += 1;
        }
        let turn = crate::world::hash(x, y, z) * 8.0;
        for _ in 0..64 {
            const AROUND: [(i32, i32); 8] = [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)];
            let down = (0..8).map(|k| AROUND[(k + turn as usize) % 8]).find(|&(a, b)| y > self.world.floor() && !self.world.solid(x + a, y, z + b) && !self.world.solid(x + a, y - 1, z + b));
            let Some((a, b)) = down else { break };
            (x, z) = (x + a, z + b);
            while y > self.world.floor() && !self.world.solid(x, y - 1, z) {
                y -= 1;
            }
        }
        if !self.place_voxel(x, y, z, m) {
            return;
        }
        let k = idx(x, y, z);
        self.mark_cast(k);
        if (t - self.ambient).abs() > 0.5 && self.detail_on(HEAT) {
            self.heat.insert(k, t.min(material(m).melt));
        }
        if t > LIGHTS_T {
            for (a, b, c) in [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                if in_bounds(x + a, y + b, z + c) {
                    let j = idx(x + a, y + b, z + c);
                    let mt = material(self.world.mat[j]);
                    if mt.ignite > 0.0 && mt.fuel > 0.0 && t > mt.ignite && !self.blocks.covers(x + a, y + b, z + c) {
                        self.fires.entry(j).or_insert(mt.fuel);
                    }
                }
            }
        }
    }

    /// Drains take what stands over them out of the columns, in the time a particle would lie there.
    fn drain_cols(&mut self, dt: f32) {
        if self.water.drains.is_empty() || self.cols.pages.is_empty() {
            return;
        }
        for d in self.water.drains.clone() {
            let (nx, nz) = (((d.hi.x - d.lo.x).ceil() as i32).max(1), ((d.hi.z - d.lo.z).ceil() as i32).max(1));
            for (i, k) in (0..nz).flat_map(|k| (0..nx).map(move |i| (i, k))) {
                let (x, z) = (d.lo.x + (d.hi.x - d.lo.x) * (i as f32 + 0.5) / nx as f32, d.lo.z + (d.hi.z - d.lo.z) * (k as f32 + 0.5) / nz as f32);
                let Some((pg, c)) = self.cols.column_at(x, z) else { continue };
                let (level, vol) = (pg.level(c), pg.d[c] * pg.s * pg.s);
                if vol > 0.0 && !pg.lake[c] && level > d.lo.y && pg.bed[c] < d.hi.y {
                    self.cols.take(x, z, vol * (dt / d.delay.max(dt)));
                }
            }
        }
    }
}

/// A particle on its way out of the pool.
struct Drop {
    p: V3,
    v: V3,
    kind: u8,
    /// Heat content and temperature.
    e: f32,
    t: f32,
    /// Particles it stands for.
    m: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sets_are_two_ways_to_say_the_same() {
        for set in [0, ALL, 1 << GAS, 1 << HEAT | 1 << PARTICLES] {
            assert_eq!(parse(&names(set)), (set, Vec::new()));
        }
        let (set, bad) = parse(" Gas,  fire-cells lasers, ");
        assert_eq!((set, bad), (1 << GAS | 1 << FIRE_CELLS, vec!["lasers".to_string()]));
        // the constants name the rows they are used for
        for (i, n) in [(CHEMISTRY, "chemistry"), (HEAT, "heat"), (SOFT, "soft"), (ELECTRICITY, "electricity"), (RADIATION, "radiation"), (MOISTURE, "moisture"), (FIRE_CELLS, "fire-cells"), (CASTING, "casting"), (GAS, "gas"), (PARTICLES, "particles")] {
            assert_eq!(DETAILS[i].name, n);
        }
    }
}
