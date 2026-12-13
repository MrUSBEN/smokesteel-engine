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
use crate::world::{idx, in_bounds, NX, NY, NZ, VS};

/// Voxels per gas cell along each axis, and the cell size (m).
pub const GC: i32 = 4;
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
/// Seconds between gas steps.
pub const GAS_TICK: f32 = 0.1;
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
}

/// The gas grid: sparse pages over global gas cells, stepped box by box where there is gas.
pub struct GasGrid {
    /// Volume fraction of each species per cell.
    pub c: Paged<[f32; NGAS]>,
    /// Air temperature above the world's (K).
    pub warm: Paged<f32>,
    /// Open (air) fraction of each cell's voxels: solid cells hold no gas.
    pub open: Paged<f32>,
    /// How open each cell's +x, +y and +z faces are: the share of straight voxel lines from its centre to the next
    /// cell's centre that are all air (a 5 cm wall anywhere between them closes the face).
    pub face: Paged<[f32; 3]>,
    known: Paged<bool>,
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
    /// Litres of each species in the grid (after the last step).
    pub total: [f32; NGAS],
    /// Litres of each species burnt since start.
    pub burnt: [f32; NGAS],
}

impl Default for GasGrid {
    fn default() -> Self {
        GasGrid {
            c: Paged::new([0.0; NGAS]),
            warm: Paged::new(0.0),
            open: Paged::new(1.0),
            face: Paged::new([1.0; 3]),
            known: Paged::new(false),
            boxes: Vec::new(),
            lo: (0, 0, 0),
            hi: (0, 0, 0),
            active: false,
            bounded: true,
            t: GAS_TICK * crate::thermal::TICK_PHASE[2],
            open_t: 0.0,
            roll: 0,
            total: [0.0; NGAS],
            burnt: [0.0; NGAS],
        }
    }
}

impl GasGrid {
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
            self.boxes.push(GasBox { lo: (x, y, z), hi: (x, y, z), sky: y + SKY });
        }
        self.bound();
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
                    self.boxes[i] = GasBox { lo: (a.lo.0.min(b.lo.0), a.lo.1.min(b.lo.1), a.lo.2.min(b.lo.2)), hi: (a.hi.0.max(b.hi.0), a.hi.1.max(b.hi.1), a.hi.2.max(b.hi.2)), sky: a.sky.max(b.sky) };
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
        self.grow(nx, ny, nz);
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
        self.grow(x, y, z);
        let i = gidx(x, y, z);
        self.c[i][s] = (self.c[i][s] + f).min(1.0);
    }

    pub fn clear(&mut self) {
        self.c.clear();
        self.warm.clear();
        self.known.clear();
        self.boxes.clear();
        self.active = false;
        self.total = [0.0; NGAS];
    }
    /// Openness of the face between cell `i` = (x, y, z) and its neighbour one step along `d` (unit axis offset).
    #[inline]
    fn pass(&self, x: i32, y: i32, z: i32, d: (i32, i32, i32)) -> f32 {
        match d {
            (1, 0, 0) => self.face[gidx(x, y, z)][0],
            (0, 1, 0) => self.face[gidx(x, y, z)][1],
            (0, 0, 1) => self.face[gidx(x, y, z)][2],
            (-1, 0, 0) => self.face[gidx(x - 1, y, z)][0],
            (0, -1, 0) => self.face[gidx(x, y - 1, z)][1],
            _ => self.face[gidx(x, y, z - 1)][2],
        }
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
    lost: [f32; NGAS],
    /// Part of `lost` that left through the window's sides.
    side: [f32; NGAS],
    vert: [f32; NGAS],
    vdy: i8,
    nw: f32,
    wup: f32,
    cond: f32,
}

impl Game {
    /// Release `litres` of gas species `s` (at the world's pressure) at `p`, `warm` kelvin above the world temperature.
    pub fn emit_gas(&mut self, p: V3, s: u8, litres: f32, warm: f32) {
        if s as usize >= NGAS || litres <= 0.0 {
            return;
        }
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) {
            return;
        }
        let gr = &mut self.gas;
        gr.grow(x, y, z);
        let i = gidx(x, y, z);
        let f = litres / CELL_L;
        let old: f32 = gr.c[i].iter().sum();
        gr.c[i][s as usize] += f;
        // the new gas brings its warmth, mixed by volume
        gr.warm[i] = ((gr.warm[i] * old.max(0.05) + warm * f) / (old.max(0.05) + f)).min(WARM_MAX);
    }

    /// Warm the air around `p` by `k` kelvin (a flame or hot surface heating the cell it is in).
    pub fn warm_air(&mut self, p: V3, k: f32) {
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) || k <= 0.0 {
            return;
        }
        let i = gidx(x, y, z);
        self.gas.grow(x, y, z);
        self.gas.warm[i] = (self.gas.warm[i] + k).min(WARM_MAX);
    }

    /// Breathable share of the air at `p` (1 = clean air, 0 = no oxygen or deadly): what is not displaced by gases,
    /// toxic ones counting many times over.
    pub fn breathable(&self, p: V3) -> f32 {
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) || !self.gas.active {
            return 1.0;
        }
        let c = &self.gas.c[gidx(x, y, z)];
        let mut b = 1.0;
        for (s, gd) in GASES.iter().enumerate() {
            b -= c[s] * gd.breathe;
        }
        b.clamp(0.0, 1.0)
    }

    /// The best air a flame at `p` can draw in: its own cell or the open cells beside and below it (a fire pulls
    /// fresh air in at its base; it only starves when the whole space around it is spent).
    pub fn intake_air(&self, p: V3) -> f32 {
        if !self.gas.active {
            return 1.0;
        }
        let mut best = self.breathable(p);
        for d in [v3(GSIZE, 0.0, 0.0), v3(-GSIZE, 0.0, 0.0), v3(0.0, 0.0, GSIZE), v3(0.0, 0.0, -GSIZE), v3(0.0, -GSIZE, 0.0)] {
            let q = p + d;
            let (x, y, z) = gcell(q);
            if self.gas.has(x, y, z) && self.gas.open[gidx(x, y, z)] > 0.0 {
                best = best.max(self.breathable(q));
            }
        }
        best
    }

    /// Air temperature (°C) at `p`.
    pub fn air_temp(&self, p: V3) -> f32 {
        let (x, y, z) = gcell(p);
        if !self.gas.has(x, y, z) || !self.gas.active {
            return self.ambient;
        }
        self.ambient + self.gas.warm[gidx(x, y, z)]
    }

    pub(crate) fn update_gas(&mut self, dt: f32) {
        self.gas.t += dt;
        self.gas.open_t -= dt;
        if self.gas.t < GAS_TICK {
            return;
        }
        let tick = GAS_TICK;
        self.gas.t = (self.gas.t - GAS_TICK).min(GAS_TICK);
        self.gas.roll = self.gas.roll.wrapping_add(1);
        if !self.gas.active {
            return;
        }
        self.gas.merge();
        let boxes = std::mem::take(&mut self.gas.boxes);
        let mut kept = Vec::with_capacity(boxes.len());
        let mut total = [0.0f32; NGAS];
        for bx in boxes {
            if let Some(nb) = self.step_gas_box(bx, tick, &mut total) {
                kept.push(nb);
            }
        }
        // clouds that formed meanwhile (heat warming air) are kept too
        kept.append(&mut self.gas.boxes);
        self.gas.boxes = kept;
        self.gas.total = total.map(|v| v * CELL_L);
        self.gas.merge();
        if self.gas.roll % 50 == 0 {
            self.gas.c.prune();
            self.gas.warm.prune();
            // what is open is worked out again where gas goes next: drop it once it has spread over a big area
            if self.gas.known.page_count() > 4096 {
                self.gas.known.clear();
                self.gas.open.clear();
                self.gas.face.clear();
            }
        }
    }

    /// One gas tick over one cloud's box; returns the box it shrank or grew to (None when it is gone).
    fn step_gas_box(&mut self, bx: GasBox, tick: f32, total_all: &mut [f32; NGAS]) -> Option<GasBox> {
        let top = self.gas.top(bx.sky);
        let bounded = self.gas.bounded;
        // grow the box by two cells for spreading
        let (lo, hi) = (bx.lo, bx.hi);
        let lo = if bounded { ((lo.0 - 2).max(0), (lo.1 - 2).max(0), (lo.2 - 2).max(0)) } else { (lo.0 - 2, (lo.1 - 2).max(0), lo.2 - 2) };
        let hi = if bounded { ((hi.0 + 2).min(GX - 1), (hi.1 + 2).min(top), (hi.2 + 2).min(GZ - 1)) } else { (hi.0 + 2, (hi.1 + 2).min(top), hi.2 + 2) };
        // what is open: worked out once per cell as the gas reaches it, and again inside the box now and then (blasts
        // and melting change the world)
        // (rolling: one layer in ten each tick, so the box never pays for all of it in one frame)
        let roll = self.gas.roll;
        // the cells just outside the box are read for faces too
        let mut todo: Vec<(usize, i32, i32, i32)> = Vec::new();
        for y in (lo.1 - 1).max(0)..=hi.1 {
            let refresh = (y as u32 + roll) % 10 == 0;
            for z in lo.2 - 1..=hi.2 {
                for x in lo.0 - 1..=hi.0 {
                    let i = gidx(x, y, z);
                    let in_box = y >= lo.1 && z >= lo.2 && x >= lo.0;
                    if !self.gas.known[i] || (refresh && in_box) {
                        todo.push((i, x, y, z));
                    }
                }
            }
        }
        let mut got = vec![(0.0f32, [0.0f32; 3]); todo.len()];
        {
            let w = &self.world;
            let todo = &todo;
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
        self.warm_from_heat(lo, hi);
        let amb = self.ambient;
        let gr = &mut self.gas;
        let (nx, ny, nz) = ((hi.0 - lo.0 + 1) as usize, (hi.1 - lo.1 + 1) as usize, (hi.2 - lo.2 + 1) as usize);
        let li = |x: i32, y: i32, z: i32| ((y - lo.1) as usize * nz + (z - lo.2) as usize) * nx + (x - lo.0) as usize;
        let mut nc = vec![[0.0f32; NGAS]; nx * ny * nz];
        let mut nw = vec![0.0f32; nx * ny * nz];
        let h = GSIZE;
        let rates: Vec<(f32, f32, f32, f32)> = GASES.iter().map(|gd| ((gd.diffuse * tick / (h * h)).min(0.12), gd.rise, gd.settle, gd.condense_t)).collect();
        let mut lost = [0.0f32; NGAS];
        let mut condensed: Vec<(i32, i32, i32, f32)> = Vec::new();
        // each cell works out what it keeps and what it sends up or down (in parallel), then that is gathered
        let mut outs = vec![MixOut::default(); nx * ny * nz];
        {
            let gr = &*gr;
            let rates = &rates;
            crate::pool::par_for(&mut outs, |j, out| {
                let x = lo.0 + (j % nx) as i32;
                let z = lo.2 + ((j / nx) % nz) as i32;
                let y = lo.1 + (j / (nx * nz)) as i32;
                let i = gidx(x, y, z);
                let o = gr.open[i];
                let c = gr.c[i];
                let w = gr.warm[i];
                let tair = amb + w;
                let mut keep = c;
                // mixing with the six neighbours: out of the box counts as clean air (the world's edges vent)
                for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -1, 0)] {
                    let (ax, ay, az) = (x + dx, y + dy, z + dz);
                    let inside = gr.has(ax, ay, az) && ay <= top;
                    // the floor of the world is closed; its sides and top are open sky
                    if !inside && ay < 0 {
                        continue;
                    }
                    let pass = if inside { gr.pass(x, y, z, (dx, dy, dz)) } else { o };
                    if pass <= 0.0 {
                        continue;
                    }
                    let cn = if inside { gr.c[gidx(ax, ay, az)] } else { [0.0; NGAS] };
                    let wn = if inside { gr.warm[gidx(ax, ay, az)] } else { 0.0 };
                    let turb = TURB * w.max(wn);
                    for s in 0..NGAS {
                        let f = (rates[s].0 + turb).min(MIX_MAX) * pass * (cn[s] - c[s]);
                        keep[s] += f;
                        if !inside {
                            out.lost[s] -= f;
                            if ay <= top {
                                out.side[s] -= f;
                            }
                        }
                    }
                    out.nw += 0.1 * pass * (wn - w);
                }
                // rising and sinking, as a mixture: the cell's gas moves up or down by its warmth and by how much
                // lighter or heavier than air its mix is (a little carbon dioxide is still mostly air)
                let mut v = BUOY * w;
                for s in 0..NGAS {
                    v += rates[s].1 * c[s].min(1.0);
                }
                if v != 0.0 {
                    let dy = if v > 0.0 { 1 } else { -1 };
                    let ay = y + dy;
                    let to_open = if ay > top { o } else if ay < 0 { 0.0 } else { gr.pass(x, y, z, (0, dy, 0)) };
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
                    let up_open = gr.pass(x, y, z, (0, 1, 0));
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
                        out.lost[s] += m;
                        if ct.is_finite() {
                            out.cond += m * GASES[s].wets;
                        }
                    }
                }
                out.keep = keep.map(|v| v.max(0.0));
                out.nw += w * (1.0 - COOL * tick).max(0.0);
            });
        }
        for (j, out) in outs.iter().enumerate() {
            let x = lo.0 + (j % nx) as i32;
            let z = lo.2 + ((j / nx) % nz) as i32;
            let y = lo.1 + (j / (nx * nz)) as i32;
            for s in 0..NGAS {
                nc[j][s] += out.keep[s];
                lost[s] += out.lost[s];
            }
            nw[j] += out.nw;
            if out.wup != 0.0 {
                nw[li(x, y + 1, z)] += out.wup;
            }
            if out.vdy != 0 {
                let ay = y + out.vdy as i32;
                for s in 0..NGAS {
                    if ay > top {
                        lost[s] += out.vert[s];
                    } else if ay >= lo.1 && ay <= hi.1 {
                        nc[li(x, ay, z)][s] += out.vert[s];
                    }
                }
            }
            if out.cond > 0.0 {
                condensed.push((x, y, z, out.cond));
            }
        }
        // overfull cells (more gas than room) push the excess out to their open neighbours
        for y in lo.1..=hi.1 {
            for z in lo.2..=hi.2 {
                for x in lo.0..=hi.0 {
                    let j = li(x, y, z);
                    let sum: f32 = nc[j].iter().sum();
                    if sum <= 1.0 {
                        continue;
                    }
                    let k = (sum - 1.0) / sum;
                    let mut nbs: [(usize, bool); 6] = [(0, false); 6];
                    let mut nn = 0;
                    for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -1, 0)] {
                        let (ax, ay, az) = (x + dx, y + dy, z + dz);
                        if ax < lo.0 || ax > hi.0 || ay < lo.1 || ay > hi.1 || az < lo.2 || az > hi.2 {
                            // out of the box: vented (or into the box's edge next tick)
                            if !(ay < 0) {
                                nbs[nn] = (usize::MAX, true);
                                nn += 1;
                            }
                            continue;
                        }
                        if gr.pass(x, y, z, (dx, dy, dz)) > 0.0 {
                            nbs[nn] = (li(ax, ay, az), false);
                            nn += 1;
                        }
                    }
                    if nn == 0 {
                        continue;
                    }
                    let out = nc[j].map(|v| v * k);
                    for s in 0..NGAS {
                        nc[j][s] -= out[s];
                    }
                    for &(t, vent) in &nbs[..nn] {
                        for s in 0..NGAS {
                            if vent {
                                lost[s] += out[s] / nn as f32;
                            } else {
                                nc[t][s] += out[s] / nn as f32;
                            }
                        }
                    }
                }
            }
        }
        // write back and find the new box
        let mut any = false;
        let (mut blo, mut bhi) = ((i32::MAX, i32::MAX, i32::MAX), (i32::MIN, i32::MIN, i32::MIN));
        let mut total = [0.0f32; NGAS];
        for y in lo.1..=hi.1 {
            for z in lo.2..=hi.2 {
                for x in lo.0..=hi.0 {
                    let i = gidx(x, y, z);
                    let j = li(x, y, z);
                    let mut sum = 0.0;
                    // traces under 0.02 % are dropped, so a spread-out cloud's box shrinks back instead of keeping
                    // the whole room stepping
                    let v = nc[j].map(|v| if v < 2e-4 { 0.0 } else { v });
                    for s in 0..NGAS {
                        total[s] += v[s];
                        sum += v[s];
                    }
                    // empty cells make no pages
                    if sum > 0.0 || gr.c.has(i) {
                        gr.c[i] = v;
                    }
                    let wv = if nw[j] < 1.0 { 0.0 } else { nw[j].min(WARM_MAX) };
                    if wv > 0.0 || gr.warm.has(i) {
                        gr.warm[i] = wv;
                    }
                    if sum > 0.0 || wv > 0.0 {
                        any = true;
                        blo = (blo.0.min(x), blo.1.min(y), blo.2.min(z));
                        bhi = (bhi.0.max(x), bhi.1.max(y), bhi.2.max(z));
                    }
                }
            }
        }
        for s in 0..NGAS {
            total_all[s] += total[s];
        }
        let sum_all: f32 = total.iter().sum();
        let _ = lost;
        // condensed steam wets what is in its cell
        for (x, y, z, kg) in condensed {
            if kg > 1e-6 {
                self.condense_into(x, y, z, kg);
            }
        }
        self.burn_gas(lo, hi);
        if !any || (sum_all < EMPTY && bhi.0 == i32::MIN) {
            None
        } else {
            Some(GasBox { lo: blo, hi: bhi, sky: bx.sky })
        }
    }

    /// Hot voxels with open faces and burning voxels warm the air of the cell they are in.
    fn warm_from_heat(&mut self, lo: (i32, i32, i32), hi: (i32, i32, i32)) {
        let amb = self.ambient;
        let mut add: Vec<(V3, f32)> = Vec::new();
        for (&k, _) in self.heat.iter() {
            let t = self.cell_temp(k);
            if t - amb < 60.0 {
                continue;
            }
            let p = crate::probe::cell_pos(k);
            add.push((p + v3(0.0, VS, 0.0), (t - amb) * 0.02));
        }
        for &k in self.fires.keys() {
            add.push((crate::probe::cell_pos(k) + v3(0.0, VS, 0.0), 40.0));
        }
        let _ = (lo, hi);
        for (p, k) in add {
            let (x, y, z) = gcell(p);
            if self.gas.has(x, y, z) {
                let i = gidx(x, y, z);
                self.gas.grow(x, y, z);
                self.gas.warm[i] = (self.gas.warm[i] + k * 0.25).min(WARM_MAX);
            }
        }
    }

    /// Gas that is rich enough and touches something hot enough burns.
    fn burn_gas(&mut self, lo: (i32, i32, i32), hi: (i32, i32, i32)) {
        let lowest = GASES.iter().filter(|g| g.burn_t > 0.0).map(|g| g.burn_t).fold(f32::INFINITY, f32::min);
        if !lowest.is_finite() {
            return;
        }
        // cells with something hot in them: hot voxels, fires
        let mut hot: std::collections::HashMap<usize, f32> = std::collections::HashMap::new();
        for (&k, _) in self.heat.iter() {
            let t = self.cell_temp(k);
            if t >= lowest {
                let (x, y, z) = gcell(crate::probe::cell_pos(k));
                let e = hot.entry(gidx(x, y, z)).or_insert(t);
                *e = e.max(t);
            }
        }
        for &k in self.fires.keys() {
            let (x, y, z) = gcell(crate::probe::cell_pos(k));
            let e = hot.entry(gidx(x, y, z)).or_insert(crate::fire::PILOT_T);
            *e = e.max(crate::fire::PILOT_T);
        }
        let amb = self.ambient;
        let mut flashes: Vec<(i32, i32, i32, f32)> = Vec::new();
        for y in lo.1..=hi.1 {
            for z in lo.2..=hi.2 {
                for x in lo.0..=hi.0 {
                    let i = gidx(x, y, z);
                    let t = (amb + self.gas.warm[i]).max(hot.get(&i).copied().unwrap_or(f32::NEG_INFINITY));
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
                self.fx.noise(0.25, crate::fx::Filter::Low, 400.0, 0.2);
            }
        }
    }

    /// `kg` of water condensed out of gas cell (x, y, z): onto the solid voxels in it, else gone as mist.
    fn condense_into(&mut self, x: i32, y: i32, z: i32, kg: f32) {
        let mut cells: Vec<usize> = Vec::new();
        for b in 0..GC {
            for c in 0..GC {
                for a in 0..GC {
                    let (vx, vy, vz) = (x * GC + a, y * GC + b, z * GC + c);
                    if in_bounds(vx, vy, vz) && self.world.get(vx, vy, vz) != 0 && material(self.world.get(vx, vy, vz)).absorb > 0.0 {
                        cells.push(idx(vx, vy, vz));
                    }
                }
            }
        }
        if cells.is_empty() {
            return;
        }
        let each = kg / cells.len() as f32;
        for k in cells {
            self.soak(k, each);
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
    sample(g, v, out, |i| g.gas.warm[i]);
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
