//! Gases, as a table, on a coarse grid. The air in the world is a grid of 20 cm cells; each holds a volume fraction
//! of every species in `GASES` (what is left is air) and how much warmer than the world that air is. Each gas tick
//! the gas
//!   - mixes with its open neighbours (`diffuse`),
//!   - rises or sinks (`rise`, plus the warmth of the cell: hot gas rises whatever it is),
//!   - spills out of cells holding more than they can (a boiling puddle's steam pushes outward),
//!   - leaves through the open top and sides of the world,
//!   - settles or condenses (`settle`, below `condense_t`; steam condensing wets what is in the cell),
//!   - burns where it is rich enough (`lel`) and something in the cell is past its `burn_t`: it turns into its
//!     `burn_to` species and flashes a flame of `burn_heat` over what the cell holds.
//!
//! Gas comes from the other systems through `Game::emit_gas` (fire, boiling fluids, reactions) and goes back to them
//! as shared numbers: `Game::breathable` (fires smother below about 14 % oxygen), heat and moisture. Nothing here
//! knows which species it is moving.

use crate::game::Game;
use crate::material::material;
use crate::math::{v3, V3};
use crate::probe::{CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, View};
use crate::paged::Paged;
use crate::thermal::{CellMap, CellSet};
use crate::world::{idx, in_bounds, NX, NY, NZ, VS};

/// Voxels per gas cell along each axis, and the cell size (m).
pub const GC: i32 = 4;
/// Lowest gas cell row of a big world (a room's is 0).
pub const GMIN: i32 = crate::world::Y_MIN / GC;
pub const GSIZE: f32 = VS * GC as f32;
/// The test room's gas volume (gas cells): there the air leaves through its sides and its top at 4 m, as before
/// the world was global. Big worlds have no box: gas goes where it drifts, and leaves `SKY` cells above where it
/// started.
pub const GX: i32 = NX / GC;
pub const GY: i32 = NY / GC;
pub const GZ: i32 = NZ / GC;
/// Big worlds: gas this many cells (40 m) above the lowest cell its cloud has had leaves into the open sky.
pub const SKY: i32 = 200;
/// Litres in one gas cell.
pub const CELL_L: f32 = GSIZE * GSIZE * GSIZE * 1000.0;
/// Big worlds (level L2 of WORLD-REWORK §5): gas is simulated on this grid within `GAS_NEAR_M` metres (sideways) of
/// the player. Farther, smoke shows as column puffs (effect only) and the other species are not tracked: far smoke
/// changes nothing you can play with, and a burning village's column was a million cells. A cloud whose box lies
/// wholly beyond `GAS_KEEP_M` leaves the grid the same way.
pub const GAS_NEAR_M: f32 = 32.0;
pub const GAS_KEEP_M: f32 = 48.0;
/// Gas pages held at most (memory cap, S2e): over it, clouds leave the grid as puffs from the farthest in, down to
/// `GAS_NEAR_M` (a cloud right around the player always stays).
pub const GAS_PAGE_CAP: usize = 6000;
/// Litres of far smoke per puff, and most puffs a cloud leaving the grid turns into.
const FAR_PUFF_L: f32 = 1500.0;
const FAR_PUFFS_MAX: usize = 150;
/// Seconds between gas steps.
pub const GAS_TICK: f32 = 0.1;
/// Cells stepped in a tick past which the grid steps every other tick with the double step (a burning street steps
/// ~290k cells: 40 ms a tick).
pub const GAS_HEAVY: usize = 150_000;
/// Most hot cells (and, apart, burning cells) whose warmth goes into the air in one gas tick; past it they take turns.
pub const GATHER_MAX: usize = 40_000;
/// How fast warm gas rises (m/s per kelvin above the world temperature): a 250 K plume climbs about 1.5 m/s.
const BUOY: f32 = 0.006;
/// Turbulent mixing in warm air (share exchanged per face per tick per kelvin): a flame's plume pulls fresh air in
/// from the sides (entrainment) instead of stewing in its own exhaust.
const TURB: f32 = 0.0004;
/// Most any face may exchange in one tick (keeps the explicit step stable: six faces stay under one).
const MIX_MAX: f32 = 0.15;
/// Fraction of a cell's warmth lost to the surroundings per second.
const COOL: f32 = 0.15;
/// Below this much gas in the whole grid it is cleared and stops stepping.
const EMPTY: f32 = 1e-3;
/// Hottest a cell's air gets above the world temperature (K).
const WARM_MAX: f32 = 1500.0;
/// Coarse warm air (level 2 of the gas): warmth with no gas in it lives on cells of `CW`³ gas cells (1.6 m), one
/// number each, energy kept (a fine cell's K over `CW3` cells). Hot ash under a burnt village warmed a 24 m column of
/// 20 cm cells: 1.04 M of the 1.06 M cells stepped a tick held no gas (175–200 ms a tick); the same plume is ~2000
/// coarse cells. Fine cells add the coarse warmth to their own for buoyancy and air temperature.
pub const CW: i32 = 8;
const CW3: f32 = (CW * CW * CW) as f32;
const CW_M: f32 = GSIZE * CW as f32;
/// Coarse warmth under this (K) is gone; sideways share per face per tick (scaled by how open it is).
const CW_MIN: f32 = 0.3;
const CW_SIDE: f32 = 0.04;
/// Gas is gone this long (s) after its source stopped, thinning over the last `THIN_S`.
const GONE_S: f32 = crate::ends::ENDS[crate::ends::GAS].secs;
const THIN_S: f32 = 5.0;
/// How long (s) it holds that a page of gas is shut in a room, and pages looked at a tick.
const SEAL_S: f32 = 3.0;
const SEAL_LOOKS: usize = 24;
/// Coarse cells' open faces are looked at again every this many gas ticks (the world under a plume changes slowly).
const CW_OPEN_EVERY: u32 = 20;

/// A coarse warm-air cell: warmth (K over the world) and how open its six faces are (`DIRS` order).
#[derive(Clone, Copy, Debug)]
pub struct CoarseWarm {
    pub w: f32,
    open: [f32; 6],
    seen: u32,
    /// When something last warmed it (`ENDS[GAS]`).
    fed: f32,
}

/// The coarse cell holding gas cell (x, y, z).
pub fn ckey(x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    (x.div_euclid(CW), y.div_euclid(CW), z.div_euclid(CW))
}

pub const NGAS: usize = 6;
pub mod gas {
    pub const SMOKE: u8 = 0;
    pub const STEAM: u8 = 1;
    pub const CO2: u8 = 2;
    pub const CO: u8 = 3;
    pub const H2: u8 = 4;
    pub const N2: u8 = 5;
}
/// A fluid or reaction that gives off no gas.
pub const NO_GAS: u8 = 255;

#[derive(Clone, Copy, Debug)]
pub struct GasDef {
    pub name: &'static str,
    /// Drift (m/s) of the pure gas against still air at the world temperature: positive rises (lighter than air),
    /// negative sinks. A cell's gas moves by the mix: each species counts by its share.
    pub rise: f32,
    /// Mixing with neighbouring air (m²/s at the game's pace).
    pub diffuse: f32,
    /// Fraction lost per second: soot settling out, steam condensing (only in air below `condense_t`).
    pub settle: f32,
    /// Settling only takes gas thinner than this share of the air: a thin cloud mixes away while a dense pocket
    /// (the tank's carbon dioxide, the bell's hydrogen) holds (above 1 = everything settles).
    pub settle_below: f32,
    pub condense_t: f32,
    /// Water (kg) a cell full of it leaves on what it condenses on (steam at 100 °C: 0.6 g per litre).
    pub wets: f32,
    /// Burning: the lowest volume fraction that burns, the temperature (°C) something in the cell must be at to light
    /// it (0 = never burns), what it turns into, and the flame temperature (°C) it flashes.
    pub lel: f32,
    pub burn_t: f32,
    pub burn_to: u8,
    pub burn_heat: f32,
    /// How it counts against breathable air: 1 = displaces oxygen, more = toxic at that multiple (carbon monoxide).
    pub breathe: f32,
    /// Its tint (sRGB), and how visible it is in the game as a haze of that tint when the air is full of it (0 =
    /// unseen: fires draw their own smoke). Real carbon dioxide and hydrogen are invisible; here every gas shows a
    /// strong, readable signal colour instead: cold = cyan, flammable = magenta, toxic = orange, stifling = lime.
    pub color: u32,
    pub haze: f32,
    /// Volume fraction where its haze starts showing: a leak or a pocket of it, not the trace a fire leaves (a fire's
    /// carbon dioxide pooling on the floor at a few percent stays unseen, its smoke already shows the fire).
    pub haze_from: f32,
}

const fn g(name: &'static str, rise: f32, diffuse: f32, color: u32) -> GasDef {
    GasDef { name, rise, diffuse, settle: 0.0, settle_below: 2.0, condense_t: f32::NEG_INFINITY, wets: 0.0, lel: 1.0, burn_t: 0.0, burn_to: NO_GAS, burn_heat: 0.0, breathe: 1.0, color, haze: 0.3, haze_from: 0.012 }
}

pub static GASES: crate::live::LiveTable<GasDef, NGAS> = crate::live::LiveTable::new([
    // soot from flames: light, settles out over half a minute
    GasDef { settle: 0.03, haze: 0.0, ..g("Smoke", 0.2, 0.02, 0x3a3836) },
    // water vapour: lighter than air, condenses back to water below 100 °C
    GasDef { settle: 0.25, condense_t: 100.0, wets: CELL_L * 0.0006, haze: 0.5, ..g("Steam", 0.4, 0.03, 0xe8eef4) },
    // carbon dioxide: half again as heavy as air, pools low
    // (it slowly mixes away into the room's air, so a cloud of it does not hang about for ever)
    GasDef { settle: 0.05, settle_below: 0.3, haze: 0.7, haze_from: 0.15, ..g("Carbon dioxide", -0.12, 0.02, 0xb4e02a) },
    // carbon monoxide from smouldering: as heavy as air, toxic, burns
    GasDef { lel: 0.12, burn_t: 610.0, burn_to: gas::CO2, burn_heat: 1900.0, breathe: 20.0, settle: 0.05, settle_below: 0.3, haze: 0.7, haze_from: 0.06, ..g("Carbon monoxide", 0.0, 0.02, 0xff7a1c) },
    // hydrogen (acid on metal): very light, burns from 4 %
    GasDef { lel: 0.04, burn_t: 560.0, burn_to: gas::STEAM, burn_heat: 2000.0, settle: 0.06, settle_below: 0.3, haze: 0.7, ..g("Hydrogen", 1.0, 0.08, 0xff3fd2) },
    // nitrogen boiled off liquid nitrogen: cold, so it sinks and pools while it warms
    // boiled-off nitrogen: cold and heavy at first, then it is just air again (air is 78 % nitrogen)
    // (`settle` here is it warming into plain air: about two seconds to halve)
    GasDef { settle: 0.35, haze: 0.6, ..g("Nitrogen", -0.2, 0.03, 0x3cc8ff) },
]);

/// Editable columns of `GASES` (see `live`).
pub static KNOBS: [crate::live::Knob<GasDef>; 9] = {
    use crate::live::Knob;
    [
        Knob { name: "rise", get: |g| g.rise, set: |g, v| g.rise = v },
        Knob { name: "diffuse", get: |g| g.diffuse, set: |g, v| g.diffuse = v },
        Knob { name: "settle", get: |g| g.settle, set: |g, v| g.settle = v },
        Knob { name: "condense_t", get: |g| g.condense_t, set: |g, v| g.condense_t = v },
        Knob { name: "lel", get: |g| g.lel, set: |g, v| g.lel = v },
        Knob { name: "burn_t", get: |g| g.burn_t, set: |g, v| g.burn_t = v },
        Knob { name: "burn_heat", get: |g| g.burn_heat, set: |g, v| g.burn_heat = v },
        Knob { name: "breathe", get: |g| g.breathe, set: |g, v| g.breathe = v },
        Knob { name: "haze_from", get: |g| g.haze_from, set: |g, v| g.haze_from = v },
    ]
};

#[inline]
pub fn gidx(x: i32, y: i32, z: i32) -> usize {
    crate::world::idx(x, y, z)
}
/// A gas cell that exists (anywhere above the world's bottom).
#[inline]
pub fn gin(x: i32, y: i32, z: i32) -> bool {
    crate::world::in_bounds(x, y, z)
}
/// Gas cell holding point `p`.
#[inline]
pub fn gcell(p: V3) -> (i32, i32, i32) {
    ((p.x / GSIZE).floor() as i32, (p.y / GSIZE).floor() as i32, (p.z / GSIZE).floor() as i32)
}
/// Centre of gas cell (x, y, z).
#[inline]
pub fn gcentre(x: i32, y: i32, z: i32) -> V3 {
    v3((x as f32 + 0.5) * GSIZE, (y as f32 + 0.5) * GSIZE, (z as f32 + 0.5) * GSIZE)
}

/// A cloud: the box of gas cells that may hold gas (inclusive) and its sky height (gas above `sky` leaves).
#[derive(Clone, Copy, Debug)]
pub struct GasBox {
    pub lo: (i32, i32, i32),
    pub hi: (i32, i32, i32),
    pub sky: i32,
    /// When gas last came in (`ENDS[GAS]`).
    pub fed: f32,
}

/// The gas grid: sparse pages over global gas cells, stepped box by box where there is gas.
pub struct GasGrid {
    /// Volume fraction of each species per cell.
    pub c: Paged<[f32; NGAS]>,
    /// Air temperature above the world's (K), where there is gas (warm air with no gas in it is `coarse`).
    pub warm: Paged<f32>,
    /// Warm air with no gas in it, on 1.6 m cells (`CW`).
    pub coarse: crate::thermal::FixMap<(i32, i32, i32), CoarseWarm>,
    /// Open (air) fraction of each cell's voxels: solid cells hold no gas.
    pub open: Paged<f32>,
    /// How open each cell's +x, +y and +z faces are: the share of straight voxel lines from its centre to the next
    /// cell's centre that are all air (a 5 cm wall anywhere between them closes the face).
    pub face: Paged<[f32; 3]>,
    known: Paged<bool>,
    /// Game time (s), and which pages of a cloud past its time are shut in a room (when that was found).
    now: f32,
    sealed: crate::coarse::FxMap<(i32, i32, i32), (bool, f32)>,
    /// Every cloud being stepped; `lo`..`hi` bounds them all (debug and tests).
    pub boxes: Vec<GasBox>,
    pub lo: (i32, i32, i32),
    pub hi: (i32, i32, i32),
    pub active: bool,
    /// The test room: the gas volume ends at `GX × GY × GZ` (its sides and top vent).
    pub bounded: bool,
    pub t: f32,
    open_t: f32,
    roll: u32,
    /// The last game step ran a gas tick (heavy systems step aside for a frame: see `Game::step`).
    pub ticked: bool,
    /// Hot cells and fires gathered half a tick ahead (`gather_heat` on its own frame, so the gas tick's frame only
    /// steps the boxes: a burning street was one 60 ms frame).
    hot_ahead: Option<CellMap<f32>>,
    /// Litres of each species in the grid (after the last step).
    pub total: [f32; NGAS],
    /// Litres of each species burnt since start.
    pub burnt: [f32; NGAS],
    /// Cells stepped in the last gas tick (the governor's work unit).
    pub stepped: usize,
}

impl Default for GasGrid {
    fn default() -> Self {
        GasGrid {
            c: Paged::new([0.0; NGAS]),
            warm: Paged::new(0.0),
            coarse: Default::default(),
            open: Paged::new(1.0),
            face: Paged::new([1.0; 3]),
            known: Paged::new(false),
            now: 0.0,
            sealed: Default::default(),
            boxes: Vec::new(),
            lo: (0, 0, 0),
            hi: (0, 0, 0),
            active: false,
            bounded: true,
            t: GAS_TICK * crate::thermal::TICK_PHASE[2],
            open_t: 0.0,
            roll: 0,
            ticked: false,
            hot_ahead: None,
            total: [0.0; NGAS],
            burnt: [0.0; NGAS],
            stepped: 0,
        }
    }
}

impl GasGrid {
    /// Breathable share of the air at `p` (see `Game::breathable`).
    pub fn breathable(&self, p: V3) -> f32 {
        let (x, y, z) = gcell(p);
        if !self.has(x, y, z) || !self.active {
            return 1.0;
        }
        let c = &self.c[gidx(x, y, z)];
        let mut b = 1.0;
        for (s, gd) in GASES.iter().enumerate() {
            b -= c[s] * gd.breathe;
        }
        b.clamp(0.0, 1.0)
    }
    /// The best air a flame at `p` can draw in (see `Game::intake_air`).
    pub fn intake_air(&self, p: V3) -> f32 {
        if !self.active {
            return 1.0;
        }
        let mut best = self.breathable(p);
        for d in [v3(GSIZE, 0.0, 0.0), v3(-GSIZE, 0.0, 0.0), v3(0.0, 0.0, GSIZE), v3(0.0, 0.0, -GSIZE), v3(0.0, -GSIZE, 0.0)] {
            let q = p + d;
            let (x, y, z) = gcell(q);
            if self.has(x, y, z) && self.open[gidx(x, y, z)] > 0.0 {
                best = best.max(self.breathable(q));
            }
        }
        best
    }
    /// Coarse warmth (K) over gas cell (x, y, z).
    #[inline]
    pub fn coarse_w(&self, x: i32, y: i32, z: i32) -> f32 {
        if self.coarse.is_empty() {
            return 0.0;
        }
        self.coarse.get(&ckey(x, y, z)).map_or(0.0, |c| c.w)
    }
    /// All the warmth (K) of gas cell `i` at (x, y, z): its own and the coarse air's it sits in.
    #[inline]
    pub fn warm_at(&self, x: i32, y: i32, z: i32) -> f32 {
        self.warm[gidx(x, y, z)] + self.coarse_w(x, y, z)
    }
    /// Add `k` kelvin of a fine cell's worth of warmth to the coarse air over gas cell (x, y, z).
    pub fn add_coarse(&mut self, x: i32, y: i32, z: i32, k: f32) {
        if k <= 0.0 {
            return;
        }
        let fed = self.now;
        let e = self.coarse.entry(ckey(x, y, z)).or_insert(CoarseWarm { w: 0.0, open: [1.0; 6], seen: u32::MAX, fed });
        e.fed = fed;
        e.w = (e.w + k / CW3).min(WARM_MAX);
    }
    /// Whether gas cell `i` holds any gas.
    #[inline]
    fn has_gas(&self, i: usize) -> bool {
        self.c.has(i) && self.c[i].iter().any(|&v| v > 0.0)
    }
    /// Whether gas cell (x, y, z) is part of the gas volume (the test room's box, or anywhere in big worlds).
    #[inline]
    pub fn has(&self, x: i32, y: i32, z: i32) -> bool {
        if self.bounded {
            x >= 0 && y >= 0 && z >= 0 && x < GX && y < GY && z < GZ
        } else {
            gin(x, y, z)
        }
    }
    /// Top gas row of a cloud whose sky is `sky` (gas above it leaves).
    #[inline]
    fn top(&self, sky: i32) -> i32 {
        if self.bounded { GY - 1 } else { sky }
    }
    fn grow(&mut self, x: i32, y: i32, z: i32) {
        const NEAR: i32 = 3;
        let mut hit = None;
        for (n, b) in self.boxes.iter_mut().enumerate() {
            if x >= b.lo.0 - NEAR && x <= b.hi.0 + NEAR && y >= b.lo.1 - NEAR && y <= b.hi.1 + NEAR && z >= b.lo.2 - NEAR && z <= b.hi.2 + NEAR {
                b.lo = (b.lo.0.min(x), b.lo.1.min(y), b.lo.2.min(z));
                b.hi = (b.hi.0.max(x), b.hi.1.max(y), b.hi.2.max(z));
                b.sky = b.sky.min(b.lo.1 + SKY);
                hit = Some(n);
                break;
            }
        }
        if hit.is_none() {
            self.boxes.push(GasBox { lo: (x, y, z), hi: (x, y, z), sky: y + SKY, fed: self.now });
        }
        self.bound();
    }
    /// Gas comes into cell (x, y, z): its cloud's time starts anew.
    fn feed(&mut self, x: i32, y: i32, z: i32) {
        self.grow(x, y, z);
        let now = self.now;
        for b in &mut self.boxes {
            if x >= b.lo.0 && x <= b.hi.0 && y >= b.lo.1 && y <= b.hi.1 && z >= b.lo.2 && z <= b.hi.2 {
                b.fed = now;
            }
        }
    }
    /// Clouds past their time that are not shut in a room, a line each (`Game::unfinished`).
    pub(crate) fn unfinished(&self, now: f32) -> Vec<String> {
        let late = |fed: f32| now - fed > GONE_S + 1.0;
        let mut out = Vec::new();
        for b in self.boxes.iter().filter(|b| late(b.fed)) {
            let (mut n, mut at) = (0, (0, 0, 0));
            for o in self.c.page_origins() {
                if self.sealed.get(&o).is_some_and(|s| s.0) || o.0 + PG <= b.lo.0 || o.0 > b.hi.0 || o.1 + PG <= b.lo.1 || o.1 > b.hi.1 || o.2 + PG <= b.lo.2 || o.2 > b.hi.2 {
                    continue;
                }
                let mut c = vec![[0.0f32; NGAS]; PG3];
                self.c.copy_page(gidx(o.0, o.1, o.2), &mut c);
                let k = c.iter().filter(|c| c.iter().any(|&v| v > 0.0)).count();
                if k > 0 {
                    (n, at) = (n + k, o);
                }
            }
            if n > 0 {
                let p = gcentre(at.0, at.1, at.2);
                out.push(format!("gas at {:.0} {:.0} {:.0}: {n} cells {:.0} s after its source", p.x, p.y, p.z, now - b.fed));
            }
        }
        let warm = self.coarse.values().filter(|c| late(c.fed)).count();
        if warm > 0 {
            out.push(format!("warm air: {warm} cells after its source"));
        }
        out
    }
    /// `lo`..`hi` and `active` from the boxes.
    fn bound(&mut self) {
        self.active = !self.boxes.is_empty();
        if let Some(b0) = self.boxes.first() {
            let (mut lo, mut hi) = (b0.lo, b0.hi);
            for b in &self.boxes {
                lo = (lo.0.min(b.lo.0), lo.1.min(b.lo.1), lo.2.min(b.lo.2));
                hi = (hi.0.max(b.hi.0), hi.1.max(b.hi.1), hi.2.max(b.hi.2));
            }
            self.lo = lo;
            self.hi = hi;
        }
    }
    /// Merge boxes that overlap (or nearly touch).
    fn merge(&mut self) {
        let mut i = 0;
        while i < self.boxes.len() {
            let mut j = i + 1;
            let mut merged = false;
            while j < self.boxes.len() {
                let (a, b) = (self.boxes[i], self.boxes[j]);
                let near = a.lo.0 <= b.hi.0 + 2 && b.lo.0 <= a.hi.0 + 2 && a.lo.1 <= b.hi.1 + 2 && b.lo.1 <= a.hi.1 + 2 && a.lo.2 <= b.hi.2 + 2 && b.lo.2 <= a.hi.2 + 2;
                if near {
                    self.boxes[i] = GasBox { lo: (a.lo.0.min(b.lo.0), a.lo.1.min(b.lo.1), a.lo.2.min(b.lo.2)), hi: (a.hi.0.max(b.hi.0), a.hi.1.max(b.hi.1), a.hi.2.max(b.hi.2)), sky: a.sky.max(b.sky), fed: a.fed.max(b.fed) };
                    self.boxes.swap_remove(j);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            if !merged {
                i += 1;
            }
        }
        self.bound();
    }
    /// Wind: carry share `frac` of the gas in the cell at `p` one cell along `d` (its main axis), through open faces.
    pub fn push(&mut self, p: V3, d: V3, frac: f32) {
        let (x, y, z) = gcell(p);
        if !self.has(x, y, z) {
            return;
        }
        let a = if d.x.abs() >= d.y.abs() && d.x.abs() >= d.z.abs() { 0 } else if d.y.abs() >= d.z.abs() { 1 } else { 2 };
        let s = if d.get(a) >= 0.0 { 1 } else { -1 };
        let (mut nx, mut ny, mut nz) = (x, y, z);
        match a {
            0 => nx += s,
            1 => ny += s,
            _ => nz += s,
        }
        if !self.has(nx, ny, nz) {
            return;
        }
        let (i, j) = (gidx(x, y, z), gidx(nx, ny, nz));
        // the face between them: stored on the lower cell
        let f = if s > 0 { self.face[i][a] } else { self.face[j][a] };
        let k = (frac * f).clamp(0.0, 0.9);
        if k <= 0.0 || self.open[j] <= 0.0 {
            return;
        }
        self.feed(nx, ny, nz);
        for q in 0..NGAS {
            let m = self.c[i][q] * k;
            self.c[i][q] -= m;
            self.c[j][q] += m;
        }
        let w = self.warm[i] * k;
        self.warm[i] -= w;
        self.warm[j] += w;
    }

    /// Volume fraction of species `s` at `p`.
    pub fn at(&self, p: V3, s: u8) -> f32 {
        let (x, y, z) = gcell(p);
        if self.has(x, y, z) { self.c[gidx(x, y, z)][s as usize] } else { 0.0 }
    }
    /// Add volume fraction `f` of species `s` to gas cell (x, y, z) (big worlds: far gas coming back in).
    pub fn add_frac(&mut self, x: i32, y: i32, z: i32, s: usize, f: f32) {
        if !self.has(x, y, z) || f <= 0.0 {
            return;
        }
        self.feed(x, y, z);
        let i = gidx(x, y, z);
        self.c[i][s] = (self.c[i][s] + f).min(1.0);
    }

    pub fn clear(&mut self) {
        self.c.clear();
        self.warm.clear();
        self.coarse.clear();
        self.sealed.clear();
        self.known.clear();
        self.boxes.clear();
        self.hot_ahead = None;
        self.active = false;
        self.total = [0.0; NGAS];
    }
}

/// Openness of the face of gas cell (x, y, z) toward +axis `a` (0 x, 1 y, 2 z).
fn face_of(w: &crate::world::World, x: i32, y: i32, z: i32, a: usize) -> f32 {
    let base = [x * GC, y * GC, z * GC];
    let mut n = 0;
    for u in 0..GC {
        for v in 0..GC {
            let mut clear = true;
            for t in GC / 2..GC + GC / 2 {
                let mut c = base;
                c[a] += t;
                c[(a + 1) % 3] += u;
                c[(a + 2) % 3] += v;
                if w.get(c[0], c[1], c[2]) != 0 {
                    clear = false;
                    break;
                }
            }
            if clear {
                n += 1;
            }
        }
    }
    n as f32 / (GC * GC) as f32
}

fn open_of(w: &crate::world::World, x: i32, y: i32, z: i32) -> f32 {
    let mut n = 0;
    for b in 0..GC {
        for c in 0..GC {
            for a in 0..GC {
                if w.get(x * GC + a, y * GC + b, z * GC + c) == 0 {
                    n += 1;
                }
            }
        }
    }
    n as f32 / (GC * GC * GC) as f32
}

/// One gas cell's share of a mixing step, gathered after all cells are worked out.
#[derive(Clone, Copy, Default)]
struct MixOut {
    keep: [f32; NGAS],
    vert: [f32; NGAS],
    vdy: i8,
    nw: f32,
    wup: f32,
    cond: f32,
}

/// Gas page edge (cells) and cells per page (`Paged` pages: 8³).
const PG: i32 = 8;
const PG3: usize = 512;
/// The six neighbours, in the order the step mixes them; `UP` and `DOWN` index into it.
const DIRS: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -1, 0)];
const UP: usize = 4;
const DOWN: usize = 5;

/// The pages one gas step works on: every page of the grid holding gas or warm air that meets the box, and the six
/// pages around each (gas moves at most one cell a tick). Cells are numbered page by page (`PG3` each).
struct Act {
    org: Vec<(i32, i32, i32)>,
    /// Each page's neighbour toward each of `DIRS` (`u32::MAX`: not stepped).
    nb: Vec<[u32; 6]>,
}

impl Act {
    fn new(g: &GasGrid, lo: (i32, i32, i32), hi: (i32, i32, i32)) -> Act {
        let meets = |o: (i32, i32, i32)| o.0 + PG > lo.0 && o.0 <= hi.0 && o.1 + PG > lo.1 && o.1 <= hi.1 && o.2 + PG > lo.2 && o.2 <= hi.2;
        let mut seeds: Vec<(i32, i32, i32)> = g.c.page_origins().chain(g.warm.page_origins()).filter(|&o| meets(o)).collect();
        seeds.sort_unstable();
        seeds.dedup();
        let mut org: Vec<(i32, i32, i32)> = Vec::with_capacity(seeds.len() * 2);
        for &s in &seeds {
            org.push(s);
            for (dx, dy, dz) in DIRS {
                let o = (s.0 + dx * PG, s.1 + dy * PG, s.2 + dz * PG);
                if o.1 >= GMIN && meets(o) {
                    org.push(o);
                }
            }
        }
        org.sort_unstable();
        org.dedup();
        let slot: CellMap<u32> = org.iter().enumerate().map(|(n, o)| (gidx(o.0, o.1, o.2), n as u32)).collect();
        let nb = org
            .iter()
            .map(|o| DIRS.map(|(dx, dy, dz)| if o.1 + dy * PG < GMIN { u32::MAX } else { slot.get(&gidx(o.0 + dx * PG, o.1 + dy * PG, o.2 + dz * PG)).copied().unwrap_or(u32::MAX) }))
            .collect();
        Act { org, nb }
    }
    fn len(&self) -> usize {
        self.org.len()
    }
    /// Gas cell of local cell `j`.
    #[inline]
    fn xyz(&self, j: usize) -> (i32, i32, i32) {
        let (o, l) = (self.org[j / PG3], (j % PG3) as i32);
        (o.0 + (l & 7), o.1 + (l >> 6), o.2 + ((l >> 3) & 7))
    }
    /// The local cell next to `j` toward `DIRS[d]`, if its page is stepped.
    #[inline]
    fn toward(&self, j: usize, d: usize) -> Option<usize> {
        let (p, l) = (j / PG3, (j % PG3) as i32);
        let (lx, ly, lz) = (l & 7, l >> 6, (l >> 3) & 7);
        let (dx, dy, dz) = DIRS[d];
        let (nx, ny, nz) = (lx + dx, ly + dy, lz + dz);
        let p = if (0..PG).contains(&nx) && (0..PG).contains(&ny) && (0..PG).contains(&nz) {
            p
        } else {
            match self.nb[p][d] {
                u32::MAX => return None,
                q => q as usize,
            }
        };
        Some(p * PG3 + (nx.rem_euclid(PG) + nz.rem_euclid(PG) * 8 + ny.rem_euclid(PG) * 64) as usize)
    }
}

impl Game {
    /// Release `litres` of gas species `s` (at the world's pressure) at `p`, `warm` kelvin above the world temperature.
    pub fn emit_gas(&mut self, p: V3, s: u8, litres: f32, warm: f32) {
        if s as usize >= NGAS || litres <= 0.0 {
            return;
        }
        // soot and steam are looks, not play (user, 2026-12-17: gas only on demand): drawn as puffs, never grid cells
        if s == gas::SMOKE || s == gas::STEAM {
            self.vapour_puffs(p, s, litres);
            return;
        }
        if !self.detail_on(crate::detail::GAS) {
            self.vapour_puffs(p, s, litres);
            return;
        }
        if self.gas_far(p, GAS_NEAR_M) {
            if s == gas::SMOKE {
                self.far_smoke(p, litres, 1.0);
            }
            return;
        }
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) {
            return;
        }
        let gr = &mut self.gas;
        gr.feed(x, y, z);
        let i = gidx(x, y, z);
        let f = litres / CELL_L;
        let old: f32 = gr.c[i].iter().sum();
        gr.c[i][s as usize] += f;
        // the new gas brings its warmth, mixed by volume
        gr.warm[i] = ((gr.warm[i] * old.max(0.05) + warm * f) / (old.max(0.05) + f)).min(WARM_MAX);
    }

    /// Big worlds: is `p` more than `r` metres (sideways) from the player, where gas is not simulated?
    pub fn gas_far(&self, p: V3, r: f32) -> bool {
        if self.gas.bounded {
            return false;
        }
        let (dx, dz) = (p.x - self.pl.p.x, p.z - self.pl.p.z);
        dx * dx + dz * dz > r * r
    }

    /// Far smoke (`GAS_NEAR_M`): `litres` at `p` become rising column puffs, one per `FAR_PUFF_L` on average (`k`
    /// scales their size). Effect only: drawn from the effect random stream.
    pub(crate) fn far_smoke(&mut self, p: V3, litres: f32, k: f32) {
        let mut chance = litres / FAR_PUFF_L;
        while chance > 0.0 {
            let r = &mut self.fx.erng;
            if r.f() < chance.min(1.0) {
                let c = 0.2 + r.f() * 0.08;
                let q = v3(p.x + r.r(0.6), p.y + 0.3, p.z + r.r(0.6));
                let v = v3(r.r(0.2), 0.4 + r.f() * 0.4, r.r(0.2));
                let life = 6.0 + r.f() * 5.0;
                let (s0, s1) = (0.5 * k, (2.0 + r.f() * 1.5) * k);
                self.smoke.spawn_column(q, v, [c, c * 0.97, c * 0.95], 0.45, s0, s1, life, 0.6);
            }
            chance -= 1.0;
        }
    }

    /// Soot or steam (`emit_gas`) as drifting puffs, one per `VAPOUR_PUFF_L` on average (effect stream).
    pub(crate) fn vapour_puffs(&mut self, p: V3, s: u8, litres: f32) {
        const VAPOUR_PUFF_L: f32 = 40.0;
        self.vapour_l += litres;
        while self.vapour_l > VAPOUR_PUFF_L {
            self.vapour_l -= VAPOUR_PUFF_L;
            let r = &mut self.fx.erng;
            let c = if s == gas::STEAM { [0.86, 0.88, 0.9] } else if s == gas::SMOKE { let g = 0.22 + r.f() * 0.06; [g, g * 0.97, g * 0.95] } else { crate::fx::hex(GASES[s as usize].color) };
            let q = v3(p.x + r.r(0.05), p.y + 0.05, p.z + r.r(0.05));
            let v = v3(r.r(0.1), 0.25 + r.f() * 0.25, r.r(0.1));
            let life = 2.5 + r.f() * 2.0;
            self.smoke.spawn_column(q, v, c, if s == gas::STEAM { 0.35 } else { 0.4 }, 0.06, 0.35 + r.f() * 0.2, life, 0.3);
        }
    }

    /// Warm the air around `p` by `k` kelvin (a flame or hot surface heating the cell it is in).
    pub fn warm_air(&mut self, p: V3, k: f32) {
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) || k <= 0.0 || self.gas_far(p, GAS_NEAR_M) || !self.detail_on(crate::detail::GAS) {
            return;
        }
        let i = gidx(x, y, z);
        if !self.gas.has_gas(i) {
            self.gas.add_coarse(x, y, z, k);
            return;
        }
        self.gas.grow(x, y, z);
        self.gas.warm[i] = (self.gas.warm[i] + k).min(WARM_MAX);
    }

    /// Breathable share of the air at `p` (1 = clean air, 0 = no oxygen or deadly): what is not displaced by gases,
    /// toxic ones counting many times over.
    pub fn breathable(&self, p: V3) -> f32 {
        self.gas.breathable(p).min(self.rooms.air_at(p))
    }

    /// The best air a flame at `p` can draw in: its own cell or the open cells beside and below it (a fire pulls
    /// fresh air in at its base; it only starves when the whole space around it is spent).
    pub fn intake_air(&self, p: V3) -> f32 {
        self.gas.intake_air(p).min(self.rooms.air_at(p))
    }

    /// A flame breathing at air point `p` for `dt` s at full rate `litres_s`: the breathable share it gets (its room's,
    /// found now if new; 1 in the open), and the room's air goes down by what it used.
    pub fn fire_breathe(&mut self, p: V3, litres_s: f32, dt: f32) -> f32 {
        let now = self.now;
        let c = gcell(p);
        let Some(id) = self.rooms.room_of(&self.world, c, now).or_else(|| self.rooms.room_of(&self.world, (c.0, c.1 + 1, c.2), now)) else {
            return self.gas.intake_air(p);
        };
        let air = self.rooms.air_at(gcentre(c.0, c.1, c.2)).min(self.gas.intake_air(p));
        self.rooms.breathe(id, litres_s * crate::fire::oxygen_factor(air) * dt);
        air
    }

    /// Air temperature (°C) at `p`.
    pub fn air_temp(&self, p: V3) -> f32 {
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) {
            return self.ambient;
        }
        if !self.gas.active {
            return self.ambient + self.gas.coarse_w(x, y, z);
        }
        self.ambient + self.gas.warm_at(x, y, z)
    }

    pub(crate) fn update_gas(&mut self, dt: f32) {
        self.gas.now = self.now;
        self.gas.t += dt;
        self.gas.open_t -= dt;
        self.gas.ticked = false;
        // under load (more than `GAS_HEAVY` cells stepped last tick) the grid steps half as often with twice the step
        let every = if self.gas.stepped > GAS_HEAVY { GAS_TICK * 2.0 } else { GAS_TICK };
        if self.gas.t < every {
            if self.gas.active && self.gas.hot_ahead.is_none() && self.gas.t >= every * 0.5 {
                self.gas.hot_ahead = Some(self.gather_heat());
            }
            return;
        }
        self.gas.ticked = self.gas.active;
        let tick = every;
        self.gas.t = (self.gas.t - every).min(GAS_TICK);
        self.gas.roll = self.gas.roll.wrapping_add(1);
        // what is open is worked out again where the world changed (blasts, melting, building), for the cells
        // worked out before; cells not reached yet are worked out when a cloud reaches them
        let edits = self.world.take_gas_edits();
        if !self.rooms.rooms.is_empty() || !edits.is_empty() {
            let cs = crate::world::CS;
            let boxes: Vec<_> = edits.iter().map(|&c| {
                let (x, y, z) = crate::world::chunk_xyz(c);
                ((x * cs, y * cs, z * cs), ((x + 1) * cs - 1, (y + 1) * cs - 1, (z + 1) * cs - 1))
            }).collect();
            let now = self.now;
            self.rooms.step(tick, now, &boxes);
        }
        // (only the rooms' air without the grid)
        if !self.detail_on(crate::detail::GAS) {
            return;
        }
        self.step_coarse_warm(tick);
        if !self.gas.active {
            if !self.gas.coarse.is_empty() {
                // warm air alone still takes heat from hot cells (no fine cells made)
                let _ = self.gather_heat();
            }
            return;
        }
        self.refresh_open(&edits);
        self.gas.merge();
        self.release_far_clouds();
        let boxes = std::mem::take(&mut self.gas.boxes);
        let mut kept = Vec::with_capacity(boxes.len());
        let mut total = [0.0f32; NGAS];
        self.gas.stepped = 0;
        // hot voxels and fires warm the air and light gas: gathered once a tick for all clouds (a burning house lists
        // ~40k hot cells, so walking them per cloud was most of the gas cost, and warmed the air once per cloud)
        let hot = match self.gas.hot_ahead.take() {
            Some(h) => h,
            None => self.gather_heat(),
        };
        for bx in boxes {
            if let Some(nb) = self.step_gas_box(bx, tick, &mut total, &hot) {
                kept.push(nb);
            }
        }
        // clouds that formed meanwhile (heat warming air) are kept too
        kept.append(&mut self.gas.boxes);
        self.gas.boxes = kept;
        self.gas.total = total.map(|v| v * CELL_L);
        self.gas.merge();
        // empty pages go every second: only pages holding something are stepped
        if self.gas.roll % 10 == 0 {
            self.gas.c.prune();
            self.gas.warm.prune();
        }
        if self.gas.roll % 50 == 0 {
            // what is open is worked out again where gas goes next: drop it once it has spread over a big area
            if self.gas.known.page_count() > 4096 {
                self.gas.known.clear();
                self.gas.open.clear();
                self.gas.face.clear();
            }
        }
    }

    /// Big worlds: clouds whose box lies wholly beyond `GAS_KEEP_M` of the player leave the grid: their smoke turns
    /// into column puffs where it was densest (at most `FAR_PUFFS_MAX` a cloud), the rest is dropped.
    fn release_far_clouds(&mut self) {
        if self.gas.bounded {
            return;
        }
        let (px, pz) = (self.pl.p.x, self.pl.p.z);
        // over the page cap the keep radius shrinks with it (to `GAS_NEAR_M`)
        let over = self.gas.c.page_count() as f32 / GAS_PAGE_CAP as f32;
        let keep = if over > 1.0 { (GAS_KEEP_M / over).max(GAS_NEAR_M) } else { GAS_KEEP_M };
        if over > 1.0 {
            self.gov.pools[crate::governor::pool::GAS_PAGES].dropped += 1;
        }
        let far = |b: &GasBox| {
            let (x0, x1) = (b.lo.0 as f32 * GSIZE, (b.hi.0 + 1) as f32 * GSIZE);
            let (z0, z1) = (b.lo.2 as f32 * GSIZE, (b.hi.2 + 1) as f32 * GSIZE);
            let dx = (x0 - px).max(px - x1).max(0.0);
            let dz = (z0 - pz).max(pz - z1).max(0.0);
            dx * dx + dz * dz > keep * keep
        };
        let (gone, kept): (Vec<GasBox>, Vec<GasBox>) = self.gas.boxes.iter().partition(|b| far(b));
        if gone.is_empty() {
            return;
        }
        self.gas.boxes = kept;
        self.gas.bound();
        for b in gone {
            // smoke per 2 m column (x, z) and its highest cell: puffs go where the column was densest
            let mut cols: std::collections::BTreeMap<(i32, i32), (f32, i32)> = Default::default();
            self.gas.c.drain_box(b.lo, b.hi, |(x, y, z), v| {
                let e = cols.entry((x.div_euclid(10), z.div_euclid(10))).or_insert((0.0, y));
                e.0 += v[gas::SMOKE as usize] * CELL_L;
                e.1 = e.1.max(y);
            });
            self.gas.warm.drain_box(b.lo, b.hi, |_, _| {});
            let total: f32 = cols.values().map(|c| c.0).sum();
            if total <= 0.0 {
                continue;
            }
            let per = (total / FAR_PUFFS_MAX as f32).max(FAR_PUFF_L);
            for ((cx, cz), (l, top)) in cols {
                let p = v3((cx as f32 + 0.5) * 10.0 * GSIZE, top as f32 * GSIZE * 0.5, (cz as f32 + 0.5) * 10.0 * GSIZE);
                self.far_smoke(p, l * FAR_PUFF_L / per, 1.5);
            }
        }
    }

    /// One gas tick over one cloud's box; returns the box it shrank or grew to (None when it is gone).
    fn step_gas_box(&mut self, bx: GasBox, tick: f32, total_all: &mut [f32; NGAS], hot: &CellMap<f32>) -> Option<GasBox> {
        // under load (`gas_floor` knob) smoke vents into the open sky lower over where it rose from (down to 12 m):
        // a burning village's column otherwise steps millions of cells up to 40 m
        let lvl = self.gov.get(crate::governor::knob::GAS_FLOOR);
        let top = if self.gas.bounded || lvl >= 1.0 { self.gas.top(bx.sky) } else { self.gas.top(bx.sky - SKY + (SKY as f32 * lvl.max(0.3)) as i32) };
        let bounded = self.gas.bounded;
        let floor = if bounded { 0 } else { GMIN };
        // what is above a lowered vent height has left into the sky (cleared once: the box then stays under it)
        if bx.hi.1 > top {
            for y in (top + 1).max(GMIN)..=bx.hi.1 {
                for z in bx.lo.2..=bx.hi.2 {
                    for x in bx.lo.0..=bx.hi.0 {
                        let i = gidx(x, y, z);
                        if self.gas.c.has(i) {
                            self.gas.c[i] = [0.0; NGAS];
                        }
                        if self.gas.warm.has(i) {
                            self.gas.warm[i] = 0.0;
                        }
                    }
                }
            }
        }
        // grow the box by two cells for spreading
        let (lo, hi) = (bx.lo, bx.hi);
        let lo = if bounded { ((lo.0 - 2).max(0), (lo.1 - 2).max(0), (lo.2 - 2).max(0)) } else { (lo.0 - 2, (lo.1 - 2).max(GMIN), lo.2 - 2) };
        let hi = if bounded { ((hi.0 + 2).min(GX - 1), (hi.1 + 2).min(top), (hi.2 + 2).min(GZ - 1)) } else { (hi.0 + 2, (hi.1 + 2).min(top), hi.2 + 2) };
        // only the pages holding gas or warm air are stepped (and the pages around them, which the gas can reach this
        // tick): a cloud's box grows over a whole burning street while most of it is clean air
        let act = Act::new(&self.gas, lo, hi);
        let valid = |x: i32, y: i32, z: i32| x >= lo.0 && x <= hi.0 && y >= lo.1 && y <= hi.1 && z >= lo.2 && z <= hi.2;
        let n = act.len() * PG3;
        // the stepped pages copied out whole, so the step reads neighbours by index instead of a page lookup each
        // (pages are numbered like `Act`'s cells)
        let mut lc = vec![[0.0f32; NGAS]; n];
        let mut lw = vec![0.0f32; n];
        for (p, o) in act.org.iter().enumerate() {
            let (i, r) = (gidx(o.0, o.1, o.2), p * PG3..(p + 1) * PG3);
            self.gas.c.copy_page(i, &mut lc[r.clone()]);
            self.gas.warm.copy_page(i, &mut lw[r]);
        }
        let thin = self.thin_old_gas(&bx, tick, &act, &lc);
        // the cells stepped, as (local index, x, y, z): those holding something and their neighbours (an empty cell
        // with empty neighbours stays empty, and most of the padding pages are that)
        let full = |k: usize| lw[k] != 0.0 || lc[k].iter().any(|&v| v != 0.0);
        let mut stepped = vec![false; n];
        let mut per: Vec<Vec<(u32, i32, i32, i32)>> = vec![Vec::new(); act.len()];
        crate::pool::par_for(&mut per, |p, out| {
            for j in p * PG3..(p + 1) * PG3 {
                let (x, y, z) = act.xyz(j);
                if valid(x, y, z) && (full(j) || (0..6).any(|d| act.toward(j, d).is_some_and(|k| full(k)))) {
                    out.push((j as u32, x, y, z));
                }
            }
        });
        let cells: Vec<(u32, i32, i32, i32)> = per.concat();
        self.gas.stepped += cells.len();
        for &(j, ..) in &cells {
            stepped[j as usize] = true;
        }
        // what is open: worked out once per cell as the gas reaches it (the cells just below each are read for faces
        // too), and again where the world changes (`refresh_open`)
        // (each stepped page's flags are copied out once; only the cells below a page's low faces are looked up)
        let mut todo: Vec<(usize, i32, i32, i32)> = Vec::new();
        let mut kp = [false; PG3];
        let mut kp_of = usize::MAX;
        for &(j, x, y, z) in &cells {
            let p = j as usize / PG3;
            if p != kp_of {
                let o = act.org[p];
                self.gas.known.copy_page(gidx(o.0, o.1, o.2), &mut kp);
                kp_of = p;
            }
            if !kp[j as usize % PG3] {
                todo.push((gidx(x, y, z), x, y, z));
            }
            // the cells below toward -x, -y and -z: looked up when they are not stepped themselves
            for (ax, ay, az, d) in [(x - 1, y, z, 1), (x, y - 1, z, DOWN), (x, y, z - 1, 3)] {
                if ay < GMIN || act.toward(j as usize, d).is_some_and(|k| stepped[k]) {
                    continue;
                }
                let i = gidx(ax, ay, az);
                if !self.gas.known[i] {
                    todo.push((i, ax, ay, az));
                }
            }
        }
        todo.sort_unstable_by_key(|t| t.0);
        todo.dedup_by_key(|t| t.0);
        self.work_out_open(&todo);
        let amb = self.ambient;
        // traces under the floor are dropped (0.02 %, raised by the `gas_floor` knob under load)
        let trace = {
            let l = self.gov.get(crate::governor::knob::GAS_FLOOR).max(0.05);
            (2e-4 / (l * l)).min(5e-3)
        };
        let gr = &mut self.gas;
        let mut lop = vec![0.0f32; n];
        let mut lf = vec![[0.0f32; 3]; n];
        for (p, o) in act.org.iter().enumerate() {
            let (i, r) = (gidx(o.0, o.1, o.2), p * PG3..(p + 1) * PG3);
            gr.open.copy_page(i, &mut lop[r.clone()]);
            gr.face.copy_page(i, &mut lf[r]);
        }
        // how open the face between stepped cell `j` (at x, y, z) and its neighbour toward `DIRS[d]` is
        let lpass = |j: usize, x: i32, y: i32, z: i32, d: usize| -> f32 {
            let (dx, dy, dz) = DIRS[d];
            let a = if dx != 0 { 0 } else if dy != 0 { 1 } else { 2 };
            if dx + dy + dz > 0 {
                return lf[j][a];
            }
            match act.toward(j, d) {
                Some(k) => lf[k][a],
                None => gr.face[gidx(x + dx, y + dy, z + dz)][a],
            }
        };
        let mut nc = vec![[0.0f32; NGAS]; n];
        let mut nw = vec![0.0f32; n];
        let h = GSIZE;
        let rates: Vec<(f32, f32, f32, f32)> = GASES.iter().map(|gd| ((gd.diffuse * tick / (h * h)).min(0.12), gd.rise, gd.settle, gd.condense_t)).collect();
        let mut condensed: Vec<(i32, i32, i32, f32)> = Vec::new();
        // each cell works out what it keeps and what it sends up or down (in parallel), then that is gathered
        let mut outs = vec![MixOut::default(); cells.len()];
        {
            let gr = &*gr;
            let rates = &rates;
            let cells = &cells;
            let (lc, lw, lop, act, lpass) = (&lc, &lw, &lop, &act, &lpass);
            crate::pool::par_for(&mut outs, |ci, out| {
                let (j, x, y, z) = cells[ci];
                let j = j as usize;
                let o = lop[j];
                let c = lc[j];
                let w = lw[j];
                // the coarse warm air it sits in lifts it and stirs it too
                let wc = w + gr.coarse_w(x, y, z);
                let tair = amb + wc;
                let mut keep = c;
                // mixing with the six neighbours: out of the box counts as clean air (the world's edges vent)
                for (d, (dx, dy, dz)) in DIRS.into_iter().enumerate() {
                    let (ax, ay, az) = (x + dx, y + dy, z + dz);
                    let inside = gr.has(ax, ay, az) && ay <= top;
                    // the floor of the world is closed; its sides and top are open sky
                    if !inside && ay < floor {
                        continue;
                    }
                    let pass = if inside { lpass(j, x, y, z, d) } else { o };
                    if pass <= 0.0 {
                        continue;
                    }
                    let (cn, wn) = if !inside {
                        ([0.0; NGAS], 0.0)
                    } else {
                        match act.toward(j, d) {
                            Some(k) => (lc[k], lw[k]),
                            None => (gr.c[gidx(ax, ay, az)], gr.warm[gidx(ax, ay, az)]),
                        }
                    };
                    let turb = TURB * wc.max(wn);
                    for s in 0..NGAS {
                        keep[s] += (rates[s].0 + turb).min(MIX_MAX) * pass * (cn[s] - c[s]);
                    }
                    out.nw += 0.1 * pass * (wn - w);
                }
                // rising and sinking, as a mixture: the cell's gas moves up or down by its warmth and by how much
                // lighter or heavier than air its mix is (a little carbon dioxide is still mostly air)
                let mut v = BUOY * wc;
                for s in 0..NGAS {
                    v += rates[s].1 * c[s].min(1.0);
                }
                if v != 0.0 {
                    let dy = if v > 0.0 { 1 } else { -1 };
                    let ay = y + dy;
                    let to_open = if ay > top { o } else if ay < floor { 0.0 } else { lpass(j, x, y, z, if dy > 0 { UP } else { DOWN }) };
                    let r = (v.abs() * tick / h).min(0.5) * to_open;
                    if r > 0.0 {
                        out.vdy = dy as i8;
                        for s in 0..NGAS {
                            let m = keep[s].max(0.0) * r;
                            keep[s] -= m;
                            out.vert[s] = m;
                        }
                    }
                }
                // warm air rises on its own
                if w > 0.0 && y + 1 <= hi.1 {
                    let up_open = lpass(j, x, y, z, UP);
                    let r = (BUOY * w * tick / h).min(0.5) * up_open;
                    out.nw -= w * r;
                    out.wup = w * r;
                }
                // settling and condensing
                for s in 0..NGAS {
                    let (_, _, settle, ct) = rates[s];
                    if settle > 0.0 && keep[s] > 0.0 && keep[s] < GASES[s].settle_below && (!ct.is_finite() || tair < ct) {
                        let m = keep[s] * (settle * tick).min(1.0);
                        keep[s] -= m;
                        // steam condenses onto what is in its cell (a cell of open air has nothing to wet)
                        if ct.is_finite() && o < 1.0 {
                            out.cond += m * GASES[s].wets;
                        }
                    }
                }
                out.keep = keep.map(|v| v.max(0.0));
                out.nw += w * (1.0 - COOL * tick).max(0.0);
            });
        }
        // a stepped cell's neighbour toward `d` (an index into `DIRS`), if it is stepped too
        let step = |j: u32, d: usize| -> Option<usize> {
            let k = act.toward(j as usize, d)?;
            let (x, y, z) = act.xyz(k);
            valid(x, y, z).then_some(k)
        };
        for (out, &(j, x, y, z)) in outs.iter().zip(&cells) {
            let j = j as usize;
            for s in 0..NGAS {
                nc[j][s] += out.keep[s];
            }
            nw[j] += out.nw;
            if out.wup != 0.0 {
                if let Some(t) = step(j as u32, UP) {
                    nw[t] += out.wup;
                }
            }
            if out.vdy != 0 {
                let ay = y + out.vdy as i32;
                let t = if ay > top { None } else { step(j as u32, if out.vdy > 0 { UP } else { DOWN }) };
                // (into the sky above `top`, or out of the box: gone)
                if let Some(t) = t {
                    for s in 0..NGAS {
                        nc[t][s] += out.vert[s];
                    }
                }
            }
            if out.cond > 0.0 {
                condensed.push((x, y, z, out.cond));
            }
        }
        // overfull cells (more gas than room) push the excess out to their open neighbours (a neighbour not stepped
        // this tick is written back too)
        let mut extra: Vec<(u32, i32, i32, i32)> = Vec::new();
        for &(j, x, y, z) in &cells {
            let j = j as usize;
            let sum: f32 = nc[j].iter().sum();
            if sum <= 1.0 {
                continue;
            }
            let k = (sum - 1.0) / sum;
            let mut nbs: [(usize, bool); 6] = [(0, false); 6];
            let mut nn = 0;
            for (d, &(_, dy, _)) in DIRS.iter().enumerate() {
                match step(j as u32, d) {
                    // out of the box: vented (or into the box's edge next tick)
                    None => {
                        if !(y + dy < floor) {
                            nbs[nn] = (usize::MAX, true);
                            nn += 1;
                        }
                    }
                    Some(t) => {
                        if lpass(j, x, y, z, d) > 0.0 {
                            nbs[nn] = (t, false);
                            nn += 1;
                            if !stepped[t] {
                                stepped[t] = true;
                                let (tx, ty, tz) = act.xyz(t);
                                extra.push((t as u32, tx, ty, tz));
                            }
                        }
                    }
                }
            }
            if nn == 0 {
                continue;
            }
            let out = nc[j].map(|v| v * k);
            for s in 0..NGAS {
                nc[j][s] -= out[s];
            }
            // (what is vented is gone)
            for &(t, vent) in &nbs[..nn] {
                if !vent {
                    for s in 0..NGAS {
                        nc[t][s] += out[s] / nn as f32;
                    }
                }
            }
        }
        // write back and find the new box
        let mut any = false;
        let (mut blo, mut bhi) = ((i32::MAX, i32::MAX, i32::MAX), (i32::MIN, i32::MIN, i32::MIN));
        let mut total = [0.0f32; NGAS];
        let mut live: Vec<(i32, i32, i32)> = Vec::new();
        for &(j, x, y, z) in cells.iter().chain(&extra) {
            let (i, j) = (gidx(x, y, z), j as usize);
            let mut sum = 0.0;
            // traces under 0.02 % are dropped, so a spread-out cloud's box shrinks back instead of keeping the whole
            // room stepping
            let v = nc[j].map(|v| v * thin[j / PG3]).map(|v| if v < trace { 0.0 } else { v });
            for s in 0..NGAS {
                total[s] += v[s];
                sum += v[s];
            }
            // empty cells make no pages
            if sum > 0.0 || gr.c.has(i) {
                gr.c[i] = v;
            }
            let mut wv = if nw[j] < 1.0 { 0.0 } else { nw[j].min(WARM_MAX) };
            // warmth with no gas left in the cell goes to the coarse air (its energy kept)
            if sum <= 0.0 && wv > 0.0 {
                gr.add_coarse(x, y, z, wv);
                wv = 0.0;
            }
            if wv > 0.0 || gr.warm.has(i) {
                gr.warm[i] = wv;
            }
            if sum > 0.0 || wv > 0.0 {
                any = true;
                blo = (blo.0.min(x), blo.1.min(y), blo.2.min(z));
                bhi = (bhi.0.max(x), bhi.1.max(y), bhi.2.max(z));
            }
            if sum > 0.0 {
                live.push((x, y, z));
            }
        }
        for s in 0..NGAS {
            total_all[s] += total[s];
        }
        let sum_all: f32 = total.iter().sum();
        // condensed steam wets what is in its cell
        for (x, y, z, kg) in condensed {
            if kg > 1e-6 {
                self.condense_into(x, y, z, kg);
            }
        }
        self.burn_gas(&live, hot);
        if !any || (sum_all < EMPTY && bhi.0 == i32::MIN) {
            None
        } else {
            Some(GasBox { lo: blo, hi: bhi, sky: bx.sky, fed: bx.fed })
        }
    }

    /// What each stepped page of a cloud keeps this tick: all, until near the end of its time (`ENDS[GAS]`); then it
    /// thins to nothing by the deadline. Gas shut in a room (`roomair`: walls all round, no way to the open) stays.
    fn thin_old_gas(&mut self, bx: &GasBox, tick: f32, act: &Act, lc: &[[f32; NGAS]]) -> Vec<f32> {
        let mut keep = vec![1.0; act.len()];
        let (now, age) = (self.now, self.now - bx.fed);
        if self.gas.bounded || age < GONE_S - THIN_S {
            return keep;
        }
        // (from pure gas to a trace in `THIN_S`)
        let k = if age > GONE_S { 0.0 } else { (-8.5 * tick / THIN_S).exp() };
        let mut looks = SEAL_LOOKS;
        for (p, o) in act.org.iter().enumerate() {
            let cells = &lc[p * PG3..(p + 1) * PG3];
            let (at, most) = cells.iter().enumerate().map(|(l, c)| (l, c.iter().sum::<f32>())).fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
            if most <= 0.0 {
                continue;
            }
            let shut = match self.gas.sealed.get(o) {
                Some(&(s, t)) if now - t < SEAL_S => Some(s),
                old if looks == 0 => old.map(|s| s.0),
                _ => {
                    looks -= 1;
                    let s = self.rooms.room_of(&self.world, act.xyz(p * PG3 + at), now).map(|id| self.rooms.rooms.contains_key(&id));
                    if let Some(s) = s {
                        self.gas.sealed.insert(*o, (s, now));
                    }
                    s
                }
            };
            // (not looked at yet: next tick)
            if shut == Some(false) {
                keep[p] = k;
            }
        }
        if self.gas.sealed.len() > 4096 {
            self.gas.sealed.retain(|_, s| now - s.1 < SEAL_S);
        }
        keep
    }

    /// One tick of the coarse warm air: it rises by its warmth, spreads a little sideways, cools, and leaves through
    /// the top of the test room or fades out. Faces are as open as the voxels on them (a ceiling holds it).
    fn step_coarse_warm(&mut self, tick: f32) {
        if self.gas.coarse.is_empty() {
            return;
        }
        let roll = self.gas.roll;
        let bounded = self.gas.bounded;
        // open faces: 4×4 voxels sampled on each face, looked at again now and then
        {
            let w = &self.world;
            let n = (CW * GC) as i32;
            for (&(cx, cy, cz), c) in self.gas.coarse.iter_mut() {
                if c.seen != u32::MAX && roll.wrapping_sub(c.seen) < CW_OPEN_EVERY {
                    continue;
                }
                c.seen = roll;
                let (x0, y0, z0) = (cx * n, cy * n, cz * n);
                for (d, &(dx, dy, dz)) in DIRS.iter().enumerate() {
                    let mut open = 0;
                    for a in 0..4 {
                        for b in 0..4 {
                            let (u, v) = (a * n / 4 + n / 8, b * n / 4 + n / 8);
                            let (vx, vy, vz) = match (dx, dy, dz) {
                                (1, 0, 0) => (x0 + n, y0 + u, z0 + v),
                                (-1, 0, 0) => (x0 - 1, y0 + u, z0 + v),
                                (0, 1, 0) => (x0 + u, y0 + n, z0 + v),
                                (0, -1, 0) => (x0 + u, y0 - 1, z0 + v),
                                (0, 0, 1) => (x0 + u, y0 + v, z0 + n),
                                _ => (x0 + u, y0 + v, z0 - 1),
                            };
                            if vy >= 0 && !w.solid(vx, vy, vz) {
                                open += 1;
                            }
                        }
                    }
                    c.open[d] = open as f32 / 16.0;
                }
            }
        }
        let top = if bounded { (GY - 1).div_euclid(CW) } else { i32::MAX };
        let old: Vec<((i32, i32, i32), CoarseWarm)> = self.gas.coarse.iter().map(|(&k, &v)| (k, v)).collect();
        let mut add: Vec<((i32, i32, i32), f32, f32)> = Vec::with_capacity(old.len() * 2);
        let cool = (1.0 - COOL * tick).max(0.0);
        for &((cx, cy, cz), c) in &old {
            let mut w = c.w;
            // rises: the share that leaves through the top this tick (out of the room's top: gone)
            let r = (BUOY * w * tick / CW_M).min(0.5) * c.open[UP];
            let up = w * r;
            w -= up;
            if cy + 1 <= top {
                add.push(((cx, cy + 1, cz), up, c.fed));
            }
            // a little sideways, toward cooler neighbours
            for d in 0..4 {
                let (dx, _, dz) = DIRS[d];
                let k = (cx + dx, cy, cz + dz);
                let wn = self.gas.coarse.get(&k).map_or(0.0, |n| n.w);
                if wn < w {
                    let m = (w - wn) * CW_SIDE * c.open[d];
                    w -= m;
                    add.push((k, m, c.fed));
                }
            }
            self.gas.coarse.get_mut(&(cx, cy, cz)).unwrap().w = w * cool;
        }
        for (k, m, fed) in add {
            if m > 0.0 {
                let c = self.gas.coarse.entry(k).or_insert(CoarseWarm { w: 0.0, open: [1.0; 6], seen: u32::MAX, fed });
                c.w += m * cool;
                c.fed = c.fed.max(fed);
            }
        }
        let now = self.now;
        self.gas.coarse.retain(|_, c| c.w >= CW_MIN && (bounded || now - c.fed < GONE_S));
    }

    /// Work out what is open for gas cells (index, x, y, z), on the pool.
    fn work_out_open(&mut self, todo: &[(usize, i32, i32, i32)]) {
        let mut got = vec![(0.0f32, [0.0f32; 3]); todo.len()];
        {
            let w = &self.world;
            crate::pool::par_for(&mut got, |n, o| {
                let (_, x, y, z) = todo[n];
                *o = (open_of(w, x, y, z), [face_of(w, x, y, z, 0), face_of(w, x, y, z, 1), face_of(w, x, y, z, 2)]);
            });
        }
        for (&(i, ..), &(op, fc)) in todo.iter().zip(&got) {
            self.gas.open[i] = op;
            self.gas.face[i] = fc;
            self.gas.known[i] = true;
        }
    }

    /// Work out what is open again in the gas cells over changed chunks (and the row before each, whose faces reach
    /// into it), where it was worked out before.
    fn refresh_open(&mut self, chunks: &[usize]) {
        const PER: i32 = crate::world::CS / GC;
        let mut seen: CellSet<usize> = Default::default();
        let mut todo: Vec<(usize, i32, i32, i32)> = Vec::new();
        for &c in chunks {
            let (cx, cy, cz) = crate::world::chunk_xyz(c);
            for y in (cy * PER - 1).max(GMIN)..(cy + 1) * PER {
                for z in cz * PER - 1..(cz + 1) * PER {
                    for x in cx * PER - 1..(cx + 1) * PER {
                        let i = gidx(x, y, z);
                        if self.gas.known[i] && seen.insert(i) {
                            todo.push((i, x, y, z));
                        }
                    }
                }
            }
        }
        todo.sort_unstable_by_key(|t| t.0);
        self.work_out_open(&todo);
    }

    /// Hot voxels and fires, gathered in one walk a tick (a burning house lists ~400k hot cells and 240k fires):
    /// they warm the air over them (a cloud forms there), and the gas cells with something hot enough in them to
    /// light the lowest-lighting gas are returned with their hottest temperature.
    fn gather_heat(&mut self) -> CellMap<f32> {
        let amb = self.ambient;
        let lowest = GASES.iter().filter(|g| g.burn_t > 0.0).map(|g| g.burn_t).fold(f32::INFINITY, f32::min);
        // the hot list split over the pool (each part sums into its own maps, merged after: same totals any split)
        // sampled over big lists (2026-12-17): at most `GATHER_MAX` hot cells a tick, in turn, each counting for the
        // ones skipped (warm air is a smooth field; a burning street walked ~500k cells every gas tick)
        let s = self.heat.len().div_ceil(GATHER_MAX).max(1);
        let ph = self.gas.roll as usize % s;
        let cells: Vec<(usize, f32)> = self.heat.iter().skip(ph).step_by(s).map(|(&k, &e)| (k, e)).collect();
        let wk = s as f32;
        const PARTS: usize = 16;
        let per = cells.len().div_ceil(PARTS).max(1);
        let mut parts: Vec<(CellMap<f32>, CellMap<f32>)> = (0..PARTS).map(|_| Default::default()).collect();
        let (world, grid) = (&self.world, &self.gas);
        crate::pool::par_each(&mut parts, |p, (add, hot)| {
            for &(k, e) in cells.iter().skip(p * per).take(per) {
                let m = world.mat[k];
                if m == 0 {
                    continue;
                }
                let mt = material(m);
                let t = crate::thermal::temp(e, mt.melt, mt.therm.lk());
                if t - amb < 60.0 && t < lowest {
                    continue;
                }
                let c = crate::probe::cell_pos(k);
                if t - amb >= 60.0 {
                    let (x, y, z) = gcell(c + v3(0.0, VS, 0.0));
                    if grid.has(x, y, z) {
                        *add.entry(gidx(x, y, z)).or_insert(0.0) += (t - amb) * 0.02 * wk;
                    }
                }
                if t >= lowest {
                    let (x, y, z) = gcell(c);
                    let h = hot.entry(gidx(x, y, z)).or_insert(t);
                    *h = h.max(t);
                }
            }
        });
        let mut add: CellMap<f32> = CellMap::default();
        let mut hot: CellMap<f32> = CellMap::default();
        for (a, h) in parts {
            for (i, v) in a {
                *add.entry(i).or_insert(0.0) += v;
            }
            for (i, v) in h {
                let e = hot.entry(i).or_insert(v);
                *e = e.max(v);
            }
        }
        let pilot = lowest.is_finite();
        let sf = self.fires.len().div_ceil(GATHER_MAX).max(1);
        let wf = sf as f32;
        for &k in self.fires.keys().skip(self.gas.roll as usize % sf).step_by(sf) {
            let c = crate::probe::cell_pos(k);
            let (x, y, z) = gcell(c + v3(0.0, VS, 0.0));
            if self.gas.has(x, y, z) {
                *add.entry(gidx(x, y, z)).or_insert(0.0) += 40.0 * wf;
            }
            if pilot {
                let (x, y, z) = gcell(c);
                let h = hot.entry(gidx(x, y, z)).or_insert(crate::fire::PILOT_T);
                *h = h.max(crate::fire::PILOT_T);
            }
        }
        // in cell order, so the boxes grow the same way every run
        let mut add: Vec<(usize, f32)> = add.into_iter().collect();
        add.sort_unstable_by_key(|a| a.0);
        for (i, k) in add {
            let (x, y, z) = crate::world::xyz(i);
            // air with no gas in it warms on the coarse grid (no 20 cm cloud over hot ash)
            if !self.gas.has_gas(i) {
                self.gas.add_coarse(x, y, z, k * 0.25);
                continue;
            }
            self.gas.grow(x, y, z);
            self.gas.warm[i] = (self.gas.warm[i] + k * 0.25).min(WARM_MAX);
        }
        hot
    }

    /// Gas that is rich enough and touches something hot enough burns.
    fn burn_gas(&mut self, live: &[(i32, i32, i32)], hot: &CellMap<f32>) {
        if hot.is_empty() {
            return;
        }
        let amb = self.ambient;
        let mut flashes: Vec<(i32, i32, i32, f32)> = Vec::new();
        for &(x, y, z) in live {
            {
                {
                    let i = gidx(x, y, z);
                    let t = (amb + self.gas.warm_at(x, y, z)).max(hot.get(&i).copied().unwrap_or(f32::NEG_INFINITY));
                    for (s, gd) in GASES.iter().enumerate() {
                        if gd.burn_t <= 0.0 || t < gd.burn_t || self.gas.c[i][s] < gd.lel {
                            continue;
                        }
                        let f = self.gas.c[i][s];
                        self.gas.c[i][s] = 0.0;
                        if (gd.burn_to as usize) < NGAS {
                            self.gas.c[i][gd.burn_to as usize] += f;
                        }
                        self.gas.burnt[s] += f * CELL_L;
                        self.gas.warm[i] = (self.gas.warm[i] + (gd.burn_heat - amb) * f.min(1.0) * 2.0).min(WARM_MAX);
                        flashes.push((x, y, z, gd.burn_heat));
                        let name = gd.name;
                        self.events.log(self.now, "Gas", "burn", gcentre(x, y, z), || format!("{name} burned ({:.0} % in the air)", f * 100.0));
                    }
                }
            }
        }
        for (x, y, z, tf) in flashes.into_iter().take(64) {
            let c = gcentre(x, y, z);
            self.fx.fire(c, 4, 1.4, false);
            // the flash licks every surface in the cell
            for b in 0..GC {
                for cc in 0..GC {
                    for a in 0..GC {
                        let (vx, vy, vz) = (x * GC + a, y * GC + b, z * GC + cc);
                        if in_bounds(vx, vy, vz) && self.world.get(vx, vy, vz) != 0 {
                            self.flame_world(idx(vx, vy, vz), tf, 300.0 * crate::thermal::FACE, GAS_TICK);
                        }
                    }
                }
            }
            if self.now - self.sizzle_t > 0.15 {
                self.sizzle_t = self.now;
                self.fx.at(c, |fx| fx.noise(0.25, crate::fx::Filter::Low, 400.0, 0.2));
            }
        }
    }

    /// `kg` of water condensed out of gas cell (x, y, z): onto the solid voxels in it, else gone as mist.
    fn condense_into(&mut self, x: i32, y: i32, z: i32, kg: f32) {
        if !self.detail_on(crate::detail::MOISTURE) {
            return;
        }
        // the gas cell's voxels read in one go; each that soaks takes its share directly (what one cannot hold goes
        // on through `soak`, which spreads it to its neighbours)
        let lo = [x * GC, y * GC, z * GC];
        let mut m = [0u8; (GC * GC * GC) as usize];
        self.world.mat.read_box(lo, [GC, GC, GC], &mut m);
        let mut cells: Vec<(usize, f32)> = Vec::new();
        for b in 0..GC {
            for c in 0..GC {
                for a in 0..GC {
                    let v = m[(a + GC * (c + GC * b)) as usize];
                    let (vx, vy, vz) = (lo[0] + a, lo[1] + b, lo[2] + c);
                    if v != 0 && in_bounds(vx, vy, vz) {
                        let cap = material(v).absorb;
                        if cap > 0.0 {
                            cells.push((idx(vx, vy, vz), cap));
                        }
                    }
                }
            }
        }
        if cells.is_empty() {
            return;
        }
        let each = kg / cells.len() as f32;
        for (k, cap) in cells {
            let w = self.moist.wet.entry(k).or_insert(0.0);
            let put = (cap - *w).max(0.0).min(each);
            *w += put;
            if each - put > 1e-7 {
                self.soak(k, each - put);
            }
        }
    }
}

// ---------------- debug ----------------

fn sees_cell(v: &View, p: V3) -> bool {
    if p.dist_sq(v.c) > v.r * v.r {
        return false;
    }
    match v.slice {
        None => true,
        Some((a, s)) => ([p.x, p.y, p.z][a as usize] - s).abs() <= GSIZE * 0.5,
    }
}

fn sample(g: &Game, v: &View, out: &mut Vec<Mark>, f: impl Fn(usize) -> f32) {
    if !g.gas.active {
        return;
    }
    for b in &g.gas.boxes {
    let (lo, hi) = (b.lo, b.hi);
    for y in lo.1..=hi.1 {
        for z in lo.2..=hi.2 {
            for x in lo.0..=hi.0 {
                let i = gidx(x, y, z);
                let val = f(i);
                if val <= 0.01 || out.len() >= v.budget {
                    continue;
                }
                let p = gcentre(x, y, z);
                if sees_cell(v, p) {
                    out.push(Mark { p, q: crate::math::Quat::IDENTITY, s: GSIZE * 0.92, v: val });
                }
            }
        }
    }
    }
}

fn dbg_species<const S: usize>(g: &Game, v: &View, out: &mut Vec<Mark>) {
    sample(g, v, out, |i| g.gas.c[i][S]);
}
fn dbg_all(g: &Game, v: &View, out: &mut Vec<Mark>) {
    sample(g, v, out, |i| g.gas.c[i].iter().sum());
}
fn dbg_unbreathable(g: &Game, v: &View, out: &mut Vec<Mark>) {
    sample(g, v, out, |i| {
        let mut b = 0.0;
        for (s, gd) in GASES.iter().enumerate() {
            b += g.gas.c[i][s] * gd.breathe;
        }
        b.min(1.0)
    });
}
fn dbg_warm(g: &Game, v: &View, out: &mut Vec<Mark>) {
    sample(g, v, out, |i| {
        let (x, y, z) = crate::world::xyz(i);
        g.gas.warm_at(x, y, z)
    });
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    let p = match t {
        Target::World(k) => crate::probe::cell_pos(k),
        Target::Body(bi, k) => {
            let b = &g.bodies[bi];
            let (x, y, z) = b.cell_of(k);
            b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS))
        }
        Target::Particle(i) => g.water.p[i],
    };
    let (x, y, z) = gcell(p);
    if !gin(x, y, z) {
        return;
    }
    let i = gidx(x, y, z);
    let mut parts: Vec<String> = Vec::new();
    for (s, gd) in GASES.iter().enumerate() {
        if g.gas.c[i][s] > 0.001 {
            parts.push(format!("{} {:.1} %", gd.name, g.gas.c[i][s] * 100.0));
        }
    }
    out.push(("air".into(), format!("{:.0} °C · breathable {:.0} %{}", g.air_temp(p), g.breathable(p) * 100.0, if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(", ")) })));
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Gas",
    bit: crate::probe::sys::GAS,
    fields: &[
        FieldDef { id: "gas", name: "All gas (volume fraction)", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_all },
        FieldDef { id: "unbreathable", name: "Unbreathable air", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_unbreathable },
        FieldDef { id: "airwarm", name: "Air above world temperature", unit: "K", lo: 0.0, hi: 600.0, ramp: Ramp::Seq, sample: dbg_warm },
        FieldDef { id: "smoke", name: "Smoke", unit: "0..1", lo: 0.0, hi: 0.5, ramp: Ramp::Seq, sample: dbg_species::<0> },
        FieldDef { id: "steam", name: "Steam", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_species::<1> },
        FieldDef { id: "co2", name: "Carbon dioxide", unit: "0..1", lo: 0.0, hi: 0.5, ramp: Ramp::Seq, sample: dbg_species::<2> },
        FieldDef { id: "co", name: "Carbon monoxide", unit: "0..1", lo: 0.0, hi: 0.1, ramp: Ramp::Seq, sample: dbg_species::<3> },
        FieldDef { id: "h2", name: "Hydrogen", unit: "0..1", lo: 0.0, hi: 0.2, ramp: Ramp::Seq, sample: dbg_species::<4> },
        FieldDef { id: "n2", name: "Nitrogen (boiled off)", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_species::<5> },
    ],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "active", unit: "", get: |g| if g.gas.active { 1.0 } else { 0.0 } },
        CounterDef { name: "box cells", unit: "", get: |g| g.gas.boxes.iter().map(|b| ((b.hi.0 - b.lo.0 + 1) * (b.hi.1 - b.lo.1 + 1) * (b.hi.2 - b.lo.2 + 1)) as f32).sum() },
        CounterDef { name: "clouds", unit: "", get: |g| g.gas.boxes.len() as f32 },
        CounterDef { name: "gas pages", unit: "", get: |g| g.gas.c.page_count() as f32 },
        CounterDef { name: "smoke", unit: "L", get: |g| g.gas.total[0] },
        CounterDef { name: "steam", unit: "L", get: |g| g.gas.total[1] },
        CounterDef { name: "carbon dioxide", unit: "L", get: |g| g.gas.total[2] },
        CounterDef { name: "carbon monoxide", unit: "L", get: |g| g.gas.total[3] },
        CounterDef { name: "hydrogen", unit: "L", get: |g| g.gas.total[4] },
        CounterDef { name: "nitrogen", unit: "L", get: |g| g.gas.total[5] },
    ],
    inspect: dbg_inspect,
};
