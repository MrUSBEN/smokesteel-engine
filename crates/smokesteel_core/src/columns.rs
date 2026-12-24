//! Water and lava as columns (S2 round 4 step 1, WORLD-REWORK "Round 4 plan").
//!
//! Big amounts of liquid are not particles: a flood, a lake a crater cuts into, a lava flow are shallow-water columns.
//! The ground is cut into 16 m pages; a page holds 16 × 16 columns of 1 m near the player, 4 × 4 of 4 m farther out
//! and one 16 m column far away (`RES`, picked by distance, changed as the player walks: volume is kept). A column is
//! a depth of one fluid kind over its bed (the first solid cell under it) with its heat; water moves between
//! neighbouring columns through "virtual pipes" (Mei et al. 2007): the flow on a face grows with the difference of the
//! two surfaces and is damped by the fluid's own thickness and by ground friction. A wall between two column centres
//! is a sill: water passes only above it (a door lets it through, a closed room keeps it out).
//!
//! **Static until touched.** Nothing exists until liquid arrives: a page is made when liquid is poured into it or
//! spills over its edge, and sleeps once its surface stops moving (a still pond costs nothing). Open water the
//! generator made (river, lake) is not stored at all: it is a level, and a page beside it sees it as an endless
//! reservoir at that level, so a crater cut into the lake fills from it while a crater away from it stays dry.
//! A page that is dry, or back to plain lake, goes away again.
//!
//! **Nothing here knows about water or lava.** Every number comes from the kind's `FluidDef` row: bulk damping and
//! viscosity slow the flow, heat capacity, emissivity and the melting point decide how fast it cools and when it sets
//! (`freeze` material, written back into the world as voxels), the boiling point and heat of boiling decide what
//! boils off when two kinds meet. Two kinds meeting: the smaller one boils away, sets, or joins the larger one.
//!
//! Cost: one pass over the awake pages' faces on the worker pool (interior faces), then a short serial pass over the
//! page borders. Measured in F3 (`cols` row).

use crate::thermal::FixMap;
use std::sync::Arc;

use crate::fluids::{FluidDef, FLUIDS};
use crate::math::{v3, V3};
use crate::terrain::Terrain;
use crate::thermal::{temp, H_AIR, SIGMA, THERM_SPEED};
use crate::world::{World, VS};

/// Page side (m).
pub const PAGE_M: f32 = 16.0;
/// Columns per page side by level: 1 m (around the player), 1 m, 4 m, 16 m columns. Level 0 was 0.5 m until
/// 2026-12-17 (play-test 7: a crater lake's inflow kept 18 such pages at ~10 ms a step); the sheet is drawn on its
/// own 0.5 m grid near the player either way (`smokesteel_app::cols`), so the finer sim bought no look.
pub const RES: [usize; 4] = [16, 16, 4, 1];
/// Distance from the player (m) up to which a page uses level 0 / 1 / 2; past the last one level 3.
pub const LEVEL_M: [f32; 3] = [32.0, 80.0, 320.0];
/// Hysteresis on the level distances (m), so a page on a boundary does not flip each step.
const LEVEL_HYST: f32 = 16.0;
/// Ticks between steps of a page by level (a 16 m column is stable with a far longer step).
const EVERY: [u32; 4] = [1, 1, 4, 8];
const G: f32 = 9.81;
/// Thinner than this (m) a sheet does not flow and dries away at `DRY_RATE` m/s (soaks in, evaporates).
pub const FILM: f32 = 0.004;
/// Seconds between steps of the craters' water (`terrain::Pool`).
const POOL_EVERY: f32 = 0.1;
const DRY_RATE: f32 = 0.0015;
/// Water thinner than this (m) soaks away at `SOAK_RATE` m/s even while it flows, and keeps its page awake until it
/// has: what a flood leaves on open ground drains in about a minute instead of lying as speckled patches for good.
const SHEET: f32 = 0.03;
const SOAK_RATE: f32 = 0.0005;
/// A sheet soaks only once slower than this (m/s).
const SOAK_STILL: f32 = 0.05;
/// Deepest column (m) of a page that soaks (`SHEET`).
const SHEET_PAGE: f32 = 0.3;
/// Bed friction: damping (1/s) on a face is `FRIC · speed / depth` (quadratic drag, as in Manning's law: fast
/// shallow sheets are held back hard, slow deep water hardly at all).
const FRIC: f32 = 0.06;
/// Damping (1/s) every face has: coarse water settles in seconds instead of sloshing for minutes (the look's waves
/// carry the motion).
const SETTLE: f32 = 0.2;
/// Extra damping (1/s) on flow running against the surface slope (overshoot): sloshing dies within seconds while a
/// steady flow down a slope or through a door is not held back.
const OVERSHOOT: f32 = 4.0;
/// Depth (m) past which a deeper column does not conduct faster (keeps the explicit step stable: 4·g·HC·dt/s² < 1
/// at 1 m and 60 Hz).
const HC: f32 = 1.2;
/// A page whose columns moved less than this (m) per step for `SLEEP_STEPS` steps sleeps.
const SLEEP_EPS: f32 = 2.0e-5;
const SLEEP_STEPS: u16 = 40;
/// Seconds a dry (or back-to-lake) page sleeps before it is dropped.
const DROP_AFTER: f32 = 6.0;
/// How far (cells) a bed scan looks up from its reference when it starts inside solid, and down for the bed.
const SCAN_UP: i32 = 80;
/// 200 m: nukes landing in a crater's floor dug pits past the old 80 m, where the scan stopped in the air and the
/// lake hung over the pit as a floating sheet (play-test 7). Scans end at the first solid cell, so depth is free.
const SCAN_DOWN: i32 = 4000;
/// How far (cells) above the higher bed a sill scan looks for an opening before calling the face a wall.
const SILL_UP: i32 = 70;
/// A blocked column or face.
pub const WALL: f32 = 1.0e9;
/// Pages made per step at most (each finds its beds and walls: a few hundred µs on the pool).
const MAKE_PER_STEP: usize = 2;
/// Pages whose beds are read again per step at most, in turn (blasts round a flood flagged a dozen at once: 49 ms).
const REFRESH_PER_STEP: usize = 3;
/// Top layer (m) of a column that what touches it heats or cools first: one voxel, so a crust grows a cell at a time.
pub const SKIN: f32 = VS;
/// How fast (1/s) a column's skin mixes into the rest of it. Slow: a pour on a lake chills or heats its top long
/// before the whole lake (a nitrogen jet freezes a crust on a deep crater lake; the lake as a whole hardly cools).
const SKIN_MIX: f32 = 0.05;
/// Seconds (`Columns::clock`) before anything.
const LONG_AGO: f32 = -1.0e6;
/// Flow (m³/s) through one face from open water that counts as a source still running.
const INFLOW: f32 = 0.005;
/// Bringing flows to rest (`ENDS[FLOW]`): looked at every `LOOK` steps; the surface moves to where it ends over the last
/// `REST_S` of its time; at most `RESTS` waters at once and `REST_WORK` steps of the search a tick.
const LOOK: u32 = 20;
const REST_S: f32 = 2.5;
const RESTS: usize = 4;
const REST_WORK: usize = 20_000;
/// Time (s) the search has before the surface moves, and pages down the slope it asks for at once.
const REST_FIND: f32 = 1.5;
const REST_AHEAD: usize = 12;
/// Voxels written per step at most by setting liquid (the rest waits for the next step).
pub const FREEZE_CELLS_PER_STEP: usize = 6_000;
/// Widest square of it (voxels) written at once: a coarser column is set a quarter at a time.
const FREEZE_SIDE: i32 = 10;

/// Can this fluid kind live in columns? Grains (sand, snow: they set the moment they rest) stay particles.
pub fn col_ok(k: u8) -> bool {
    let fd = &FLUIDS[k as usize];
    // (burning fuel stays particles: it burns out on its own clock)
    !(fd.freeze != 0 && !fd.melt.is_finite()) && fd.burn <= 0.0
}

/// Heat content of fluid `k` at `t` °C, liquid (its latent heat in): the `e` columns carry.
pub(crate) fn liquid_e(fd: &FluidDef, t: f32) -> f32 {
    if fd.melt.is_finite() && t >= fd.melt {
        t + fd.therm.lk()
    } else {
        t
    }
}

/// Temperature of a column of `fd` with heat content `e`.
pub fn col_temp(fd: &FluidDef, e: f32) -> f32 {
    temp(e, fd.melt, fd.therm.lk()).min(fd.boil)
}

/// How much a column glows (0..1): from its temperature, as the particle look does (hot crust cracks to a bright
/// core). Fluids without a glow colour never glow.
pub fn col_glow(k: u8, e: f32) -> f32 {
    let fd = &FLUIDS[k as usize];
    if fd.look.emit <= 0.0 || !fd.melt.is_finite() {
        return 0.0;
    }
    let t = col_temp(fd, e);
    ((t - (fd.melt - 60.0)) / 360.0).clamp(0.0, 1.0)
}

/// One side of a page: 0 = -x, 1 = +x, 2 = -z, 3 = +z.
const SIDES: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// A column next to a page that has no page there: its bed, whether it is generator open water (an endless
/// reservoir at the water line) and the sill between it and the page's edge column.
#[derive(Clone, Copy, Debug)]
pub struct Virt {
    pub bed: f32,
    pub lake: bool,
    /// Level of the open water there (`lake`).
    pub wl: f32,
    pub sill: f32,
    /// Flow out of the page through this face (m³/s; negative = in).
    pub q: f32,
}

/// One 16 m page of columns.
pub struct Page {
    pub key: (i32, i32),
    /// Level (0..3, see `RES`), columns per side, column width (m).
    pub lvl: usize,
    pub n: usize,
    pub s: f32,
    pub bed: Vec<f32>,
    /// Its bed is the land itself, not something built on it or dug into it.
    pub land: Vec<bool>,
    /// Depth (m) and heat content (°C of its heat capacity, latent heat folded in) per column.
    pub d: Vec<f32>,
    pub e: Vec<f32>,
    pub kind: Vec<u8>,
    /// Under the generator's open water (refilled from the reservoir at its edge).
    pub lake: Vec<bool>,
    /// Level of that open water (m; the lake's, or a crater's own).
    pub wl: Vec<f32>,
    /// Sill and flow (m³/s, + toward +x / +z) of each column's +x and +z face inside the page (the last row's are
    /// unused: borders below).
    sx: Vec<f32>,
    sz: Vec<f32>,
    pub qx: Vec<f32>,
    pub qz: Vec<f32>,
    /// Faces toward the +x and +z neighbour page when it exists (as many as the finer of the two pages has along the
    /// edge): sill and flow (+ = out of this page).
    pub bs: [Vec<f32>; 2],
    pub bq: [Vec<f32>; 2],
    /// Faces toward each side when no page is there.
    pub virt: [Vec<Virt>; 4],
    /// Height the bed scans start from (raised when the surface comes near it).
    pub ref_y: f32,
    pub awake: bool,
    still: u16,
    idle_t: f32,
    /// Bumped whenever the surface changes (the renderer rebuilds this page's mesh).
    pub ver: u32,
    /// Bumped whenever its beds were found again.
    pub gver: u32,
    /// Beds and sills must be found again (an edit, a scar, a level change, a neighbour appeared).
    pub geom: bool,
    /// Columns (i0, j0, i1, j1 inclusive) whose ground changed: only these are scanned again (a pour setting cell by
    /// cell under a 0.5 m page rescanned all 1024 columns for each edit: 12 ms). `None` with `geom`: all of them.
    pub geom_rect: Option<[usize; 4]>,
    /// Moving liquid somewhere in it (foam): fastest face speed (m/s) per column, for the look.
    pub speed: Vec<f32>,
    /// Heat (MJ/m², − = cold) put into each column's top `SKIN` by what touches it (another liquid's drops: a
    /// nitrogen pour, lava, molten metal), not yet mixed into the column. A skin cold enough sets into a crust of the
    /// kind's `freeze` material; hot enough, it boils off. Mixes into the column at `SKIN_MIX`.
    pub sk: Vec<f32>,
    /// Went to sleep and has not moved since (a neighbour waking it to look again does not count). A settled page
    /// keeps its fine columns when the player leaves: made coarser, each coarse column's water spread back to one
    /// level on return set a settled lake running again (2026-12-17, play-test 7). Sleeping costs nothing either way.
    settled: bool,
    /// When something last set liquid moving in it (`Columns::clock`): a pour, a drop, inflow from open water, ground
    /// that changed under it. Past `ENDS[FLOW]` after that it is brought to rest (`Columns::end_flows`).
    fed: f32,
    /// Being brought to rest: not rebuilt, not dropped.
    held: bool,
    /// At rest and past its time: what sets there (lava) sets now, a share a step.
    setting: bool,
}

impl Page {
    fn new(key: (i32, i32), lvl: usize, ref_y: f32) -> Page {
        let n = RES[lvl];
        let c = n * n;
        Page {
            key,
            lvl,
            n,
            s: PAGE_M / n as f32,
            bed: vec![WALL; c],
            land: vec![false; c],
            d: vec![0.0; c],
            e: vec![0.0; c],
            kind: vec![0; c],
            lake: vec![false; c],
            wl: vec![0.0; c],
            sx: vec![WALL; c],
            sz: vec![WALL; c],
            qx: vec![0.0; c],
            qz: vec![0.0; c],
            bs: [Vec::new(), Vec::new()],
            bq: [Vec::new(), Vec::new()],
            virt: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            ref_y,
            awake: true,
            still: 0,
            idle_t: 0.0,
            ver: 0,
            gver: 0,
            geom: true,
            geom_rect: None,
            speed: vec![0.0; c],
            sk: vec![0.0; c],
            settled: false,
            fed: LONG_AGO,
            held: false,
            setting: false,
        }
    }
    /// The column over (x, z) (global m).
    fn col_at(&self, x: f32, z: f32) -> usize {
        let (ox, oz) = self.origin();
        let at = |v: f32| ((v / self.s).floor() as i32).clamp(0, self.n as i32 - 1) as usize;
        at(x - ox) + self.n * at(z - oz)
    }
    /// Only open water, asleep: it takes what runs into it.
    fn open_only(&self) -> bool {
        !self.awake && self.d.iter().enumerate().all(|(c, &d)| d <= FILM || self.lake[c])
    }
    /// Global metres of the page's corner.
    pub fn origin(&self) -> (f32, f32) {
        (self.key.0 as f32 * PAGE_M, self.key.1 as f32 * PAGE_M)
    }
    /// Centre (global m) of column (i, j).
    pub fn centre(&self, i: usize, j: usize) -> (f32, f32) {
        let (ox, oz) = self.origin();
        (ox + (i as f32 + 0.5) * self.s, oz + (j as f32 + 0.5) * self.s)
    }
    /// Surface height of column `c` (its bed if dry).
    #[inline]
    pub fn level(&self, c: usize) -> f32 {
        self.bed[c] + self.d[c]
    }
    /// Volume (m³) of liquid in the page.
    pub fn volume(&self) -> f32 {
        self.d.iter().sum::<f32>() * self.s * self.s
    }
    /// Surface heights at the four corners of column `c` ((x0, z0), (x0, z1), (x1, z1), (x1, z0)): the mean level of
    /// the wet columns sharing each corner, brought down to the ground of a dry column there (never above the
    /// water), so an edge on flat ground thins to nothing instead of ending in a 1 m step. The renderer's surface and
    /// liquid setting into voxels both use it.
    pub fn corners(&self, c: usize) -> [f32; 4] {
        self.corners_by(c, |k| self.bed[k])
    }
    /// The same for liquid that sets there: against a thin wall it stands as high as it did, it only tapers down to dry
    /// ground it could run on to (by the ground behind the wall a third of a walled pool was lost as it set).
    fn set_corners(&self, c: usize) -> [f32; 4] {
        let n = self.n;
        let sill = |a: usize, b: usize| {
            let (a, b) = (a.min(b), a.max(b));
            if b == a + n { self.sz[a] } else { self.sx[a] }
        };
        self.corners_by(c, |k| {
            let (k0, c0) = (k % n + n * (c / n), c % n + n * (k / n));
            let over = |m: usize| (if m == c { f32::MIN } else { sill(c, m) }).max(if m == k { f32::MIN } else { sill(m, k) });
            self.bed[k].max(over(k0).min(over(c0)))
        })
    }
    /// `ground`: how high dry column `k` beside column `c` counts.
    fn corners_by(&self, c: usize, ground: impl Fn(usize) -> f32) -> [f32; 4] {
        let n = self.n;
        let (i, j) = ((c % n) as i32, (c / n) as i32);
        let own = self.level(c);
        [(i, j), (i, j + 1), (i + 1, j + 1), (i + 1, j)].map(|(a, b)| {
            let (mut sum, mut cnt, mut dry) = (0.0f32, 0.0f32, f32::MIN);
            for (x, z) in [(a - 1, b - 1), (a, b - 1), (a - 1, b), (a, b)] {
                if x < 0 || z < 0 || x >= n as i32 || z >= n as i32 {
                    continue;
                }
                let k = x as usize + n * z as usize;
                if self.d[k] > FILM {
                    sum += self.level(k);
                    cnt += 1.0;
                } else if self.bed[k] < WALL {
                    dry = dry.max(ground(k));
                }
            }
            let l = if cnt > 0.0 { sum / cnt } else { own };
            if dry > f32::MIN { l.min(dry.max(self.bed[c])) } else { l }
        })
    }
    fn wet(&self) -> bool {
        self.d.iter().any(|&d| d > FILM)
    }
}

/// Liquid that set: write `mat` into the air under the surface over the square at `(x0, z0)` side `s`; the surface
/// runs between the corner heights `top` ((x0, z0), (x0, z1), (x1, z1), (x1, z0): `Page::corners`).
#[derive(Clone, Copy, Debug)]
pub struct Freeze {
    pub x0: f32,
    pub z0: f32,
    pub s: f32,
    pub top: [f32; 4],
    pub mat: u8,
    /// Lowest height written (m); `f32::MIN` = down to what it lies on (a pour setting whole). A crust sets as a band
    /// at the surface over the liquid still under it.
    pub bot: f32,
}

/// What a step leaves for the game to do (it owns the world, fires and effects).
#[derive(Default)]
pub struct Events {
    pub freeze: Vec<Freeze>,
    /// Where hot liquid touches something (edge columns of hot pages): points to set alight.
    pub hot_edges: Vec<V3>,
    /// Where a kind boiled off meeting another (steam puffs): point, volume (m³), kind that boiled.
    pub boiled: Vec<(V3, f32, u8)>,
}

/// One metre or so of edge liquid falls off: the edge's two ends (x, z), the way it leaves, where it starts and lands
/// (m), how fast it goes over (m/s), its flow (m²/s: m³/s per metre of edge; eased, so it swells and thins instead of
/// blinking) and depth on the edge.
#[derive(Clone, Copy, Debug)]
pub struct Fall {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub dir: [f32; 2],
    pub top: f32,
    pub foot: f32,
    pub v: f32,
    pub q: f32,
    pub d: f32,
    pub kind: u8,
    pub e: f32,
    want: f32,
}

impl Fall {
    /// How far out (m) it is after share `k` of its flight.
    pub fn reach(&self, k: f32) -> f32 {
        fall_reach(self.v, ((self.top - self.foot).max(0.0) * 2.0 / G).sqrt() * k)
    }
}

/// How far out (m) liquid that left an edge at `v` m/s is after `t` s: air soon takes its sideways speed.
pub fn fall_reach(v: f32, t: f32) -> f32 {
    const AIR: f32 = 1.4;
    v * (1.0 - (-AIR * t).exp()) / AIR
}

/// Least drop (m) off something built that is a fall, and off natural ground (steep ground carries a sheet, only a
/// cliff lets go of it).
const FALL_BUILT: f32 = 0.6;
const FALL_GROUND: f32 = 2.2;
/// Least flow (m²/s) that starts one, and the flow at which one ends.
const FALL_Q: f32 = 0.004;
const FALL_END: f32 = 0.0015;
/// Falls are looked for this near the player (m).
const FALL_M: f32 = 260.0;

/// Counters for F3 and tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct ColStats {
    pub pages: usize,
    pub awake: usize,
    pub columns: usize,
    pub made: usize,
    pub dropped: usize,
    pub volume: f32,
    pub ms: f32,
    pub geom_ms: f32,
    /// Columns of liquid set into voxels so far, and the voxels written.
    pub set: usize,
    pub set_cells: usize,
    /// Melt particles quenched by the liquid they fell into (lava into water).
    pub quenched: usize,
    /// Particles thrown up out of the columns by blasts and impacts (`splash_cols`).
    pub splashed: usize,
}

/// A water (pages that touch) being brought to rest: where it ends is found in shares, then its surface moves there.
struct Rest {
    keys: Vec<(i32, i32)>,
    /// Kinds of liquid still to do, one after the other (the others stand like walls).
    kinds: Vec<u8>,
    stage: RestStage,
    /// It still runs as it did while the search goes on (until its deadline; what may set meanwhile is held at once).
    runs: bool,
    fed: f32,
    /// How far the last search came before it needed more ground: depths by page, and what runs on (x, z, m³).
    plan: crate::coarse::FxMap<(i32, i32), Vec<f32>>,
    on: Vec<(f32, f32, f64)>,
}
/// Ground beside a water with no page yet: its node, its page, how high the liquid passes, and where (x, z).
type Beyond = (usize, (i32, i32), f32, (f32, f32));
enum RestStage {
    /// Pages it runs on to are being made: then it is looked at again.
    Wait(Vec<(i32, i32)>),
    /// Searching; ground not known yet at the end of the nodes, with the page it is on.
    Find(Box<crate::ends::Still>, Vec<Beyond>, Vec<usize>),
    /// Seconds left, depth each column ends with.
    Move(f32, Vec<Vec<f32>>),
}

/// Every liquid column in the world.
#[derive(Default)]
pub struct Columns {
    pub pages: Vec<Page>,
    map: FixMap<(i32, i32), usize>,
    /// The big world's generator (open water) and its water line; none in a room level.
    pub terrain: Option<Arc<Terrain>>,
    /// Pages to make: key, the level their bed scans start from.
    want: Vec<((i32, i32), f32)>,
    tick: u32,
    pub stats: ColStats,
    /// Effect throttles: seconds until the next hot-edge sample and fall spray per page (shared).
    hot_t: f32,
    /// Seconds since the craters' water last stepped (`pool_step`).
    pool_t: f32,
    pub ambient: f32,
    /// Liquid waiting to set, cells written so far of the first job.
    pub freeze_q: Vec<Freeze>,
    /// Steam and spray waiting for the game.
    pub ev: Events,
    /// Player position (pages pick their level by distance to it).
    pub focus: V3,
    /// Rings spreading from impacts on liquid (x, z, game time, radius of the hit): drawn only (`fluid.wgsl`
    /// ripples), the newest `RIPPLES`.
    pub ripples: Vec<[f32; 4]>,
    /// Where liquid comes off an edge and falls free, by the face it crosses (`find_falls`): drawn as falling sheets.
    pub falls: FixMap<(i32, i32, u8), Fall>,
    /// Seconds stepped, and waters being brought to rest (`end_flows`).
    clock: f32,
    rests: Vec<Rest>,
    /// Liquid (m³) that soaked into the ground as a thin sheet, and that ran into open water, where flows ended.
    pub soaked: f32,
    pub to_open: f32,
    /// Page the next bed refresh starts from (`REFRESH_PER_STEP`).
    geom_at: usize,
}

/// Impact rings kept for the renderer, and how long one lasts (s).
pub const RIPPLES: usize = 16;
pub const RIPPLE_S: f32 = 7.0;

fn page_key(x: f32, z: f32) -> (i32, i32) {
    ((x / PAGE_M).floor() as i32, (z / PAGE_M).floor() as i32)
}

/// Reads solid/air for the bed and sill scans. A stored (edited or written) world page is read as it is; elsewhere
/// in a big world the generator answers directly (ground under the terrain height, structures, scars) without
/// building 5 cm pages: a 16 m page's scans would otherwise generate hundreds of them (hundreds of ms).
pub struct Probe<'a> {
    w: &'a World,
    t: Option<&'a Terrain>,
    /// Ground height per 25 cm cell (x, z in 5-cell units), filled as asked.
    h: FixMap<(i32, i32), f32>,
    /// Whether structures stand anywhere in the probed box.
    structs: bool,
    /// Blocks of one storage page asked about so far: nothing stored and nothing built there.
    bare: FixMap<(i32, i32, i32), bool>,
}

impl<'a> Probe<'a> {
    pub fn new(w: &'a World, t: Option<&'a Terrain>, lo: [i32; 3], hi: [i32; 3]) -> Self {
        let structs = t.is_some_and(|t| !t.structures.overlapping(lo, hi).is_empty());
        Probe { w, t, h: FixMap::default(), structs, bare: FixMap::default() }
    }
    /// The lowest cell of (x, z) that is surely air going straight down from the air cell `y` (`y` itself if nothing is
    /// known): whole blocks nobody built in or changed are passed at once (cell by cell down the side of a tower, a
    /// flood's pages took 60 ms).
    fn air_to(&mut self, x: i32, y: i32, z: i32) -> i32 {
        let Some(t) = self.t else { return y };
        let cs = crate::world::CS;
        let k = (x.div_euclid(cs), y.div_euclid(cs), z.div_euclid(cs));
        let (w, structs) = (self.w, self.structs);
        let bare = *self.bare.entry(k).or_insert_with(|| {
            let lo = [k.0 * cs, k.1 * cs, k.2 * cs];
            !w.mat.has_page(crate::world::idx(lo[0], lo[1], lo[2])) && (!structs || t.structures.overlapping(lo, [lo[0] + cs, lo[1] + cs, lo[2] + cs]).is_empty())
        });
        if !bare {
            return y;
        }
        let g = (x.div_euclid(5), z.div_euclid(5));
        let h = *self.h.entry(g).or_insert_with(|| t.height((g.0 * 5) as f32 * VS + 0.125, (g.1 * 5) as f32 * VS + 0.125));
        // (the ground's top cell is the first with its middle at or under the height)
        let top = (h / VS - 0.5).floor() as i32;
        (k.1 * cs).max(top + 1).min(y)
    }
    #[inline]
    pub fn solid(&mut self, x: i32, y: i32, z: i32) -> bool {
        if y < self.w.floor() {
            return true;
        }
        let Some(t) = self.t else { return self.w.solid(x, y, z) };
        if self.w.mat.has_page(crate::world::idx(x, y, z)) {
            return self.w.solid(x, y, z);
        }
        let k = (x.div_euclid(5), z.div_euclid(5));
        let h = *self.h.entry(k).or_insert_with(|| t.height((k.0 * 5) as f32 * VS + 0.125, (k.1 * 5) as f32 * VS + 0.125));
        if self.structs {
            if let Some(m) = t.structures.cell(x, y, z) {
                let cut = t.scar_cut((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS, h);
                return m != 0 && !cut.is_some_and(|c| c.has((y as f32 + 0.5) * VS));
            }
        }
        (y as f32 + 0.5) * VS <= h || t.heap_count() > 0 && t.cell(x, y, z) != 0
    }
}

/// First solid cell under (x, z) from height `ref_y` (m): the bed height (top of that cell). Starting inside solid it
/// looks up for air first; `WALL` if there is none within `SCAN_UP` (a column inside a hill or a wall).
pub fn scan_bed(w: &mut Probe, x: f32, z: f32, ref_y: f32) -> f32 {
    let (cx, cz) = ((x / VS).floor() as i32, (z / VS).floor() as i32);
    let mut y = ((ref_y / VS).floor() as i32).max(w.w.floor());
    if w.solid(cx, y, cz) {
        let mut up = 1;
        while up <= SCAN_UP && w.solid(cx, y + up, cz) {
            up += 1;
        }
        if up > SCAN_UP {
            return WALL;
        }
        return (y + up) as f32 * VS;
    }
    let end = y - SCAN_DOWN;
    while y > end && y >= w.w.floor() && !w.solid(cx, y, cz) {
        y = w.air_to(cx, y, cz) - 1;
    }
    (y.max(end) + 1) as f32 * VS
}

/// Lowest height (m) at or above `base` where the straight line from `a` to `b` (global m) is open, looking along two
/// lines `half` m to either side of it; `WALL` if both stay blocked for `SILL_UP` cells. `step` = cells between samples.
fn scan_sill(w: &mut Probe, a: (f32, f32), b: (f32, f32), base: f32, half: f32, step: i32) -> f32 {
    if base >= WALL {
        return WALL;
    }
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dz * dz).sqrt().max(1e-3);
    let (px, pz) = (-dz / len * half, dx / len * half);
    let n = ((len / VS) as i32 / step).max(1);
    let y0 = (base / VS).floor() as i32;
    let mut best = WALL;
    for off in [-1.0f32, 1.0] {
        let mut pts: Vec<(i32, i32)> = Vec::with_capacity(n as usize + 1);
        for k in 0..=n {
            let t = k as f32 / n as f32;
            let (x, z) = (a.0 + dx * t + px * off, a.1 + dz * t + pz * off);
            let c = ((x / VS).floor() as i32, (z / VS).floor() as i32);
            if pts.last() != Some(&c) {
                pts.push(c);
            }
        }
        let mut y = y0;
        while y <= y0 + SILL_UP && (y as f32 * VS) < best {
            if pts.iter().all(|&(x, z)| !w.solid(x, y, z)) {
                best = best.min(y as f32 * VS);
                break;
            }
            y += 1;
        }
    }
    best
}

/// Sample spacing (cells) along a sill line, by column width: fine enough to catch a 20 cm wall near, cheap far.
fn sill_step(s: f32) -> i32 {
    if s <= 1.0 {
        2
    } else if s <= 4.0 {
        3
    } else {
        4
    }
}

/// Bed of a column of width `s` centred at (x, z): the centre's bed for 1 m columns; the middle value of five samples
/// for wider ones (one sample on a roof must not lift a whole 16 m column).
fn column_bed(w: &mut Probe, x: f32, z: f32, s: f32, ref_y: f32) -> f32 {
    if s <= 1.0 {
        return scan_bed(w, x, z, ref_y);
    }
    let q = s * 0.3;
    let mut b = [(0.0, 0.0), (-q, -q), (q, -q), (-q, q), (q, q)].map(|(a, c)| scan_bed(w, x + a, z + c, ref_y));
    b.sort_by(|a, c| a.total_cmp(c));
    b[2]
}

impl Columns {
    pub fn new() -> Self {
        Columns { ambient: 15.0, ..Default::default() }
    }

    /// Nothing to step: no pages, none to make, nothing waiting to set.
    pub fn idle(&self) -> bool {
        self.pages.is_empty() && self.want.is_empty() && self.freeze_q.is_empty()
    }

    pub fn clear(&mut self) {
        let (t, a) = (self.terrain.take(), self.ambient);
        *self = Columns::new();
        self.terrain = t;
        self.ambient = a;
    }

    /// Generator open water at (x, z) (no page there): its level.
    pub fn lake_level(&self, x: f32, z: f32) -> Option<f32> {
        let t = self.terrain.as_ref()?;
        t.open_level(x, z)
    }

    pub fn page_at(&self, x: f32, z: f32) -> Option<&Page> {
        self.map.get(&page_key(x, z)).map(|&i| &self.pages[i])
    }

    /// The column under (x, z): page, column index.
    pub fn column_at(&self, x: f32, z: f32) -> Option<(&Page, usize)> {
        let pg = self.page_at(x, z)?;
        let (ox, oz) = pg.origin();
        let i = (((x - ox) / pg.s) as usize).min(pg.n - 1);
        let j = (((z - oz) / pg.s) as usize).min(pg.n - 1);
        Some((pg, i + pg.n * j))
    }

    /// Take up to `vol` m³ out of the column under (x, z) (a splash lifting it out); returns what was there to take.
    /// Open lake water with no page over it is the reservoir: all of it.
    pub fn take(&mut self, x: f32, z: f32, vol: f32) -> f32 {
        let Some(&i) = self.map.get(&page_key(x, z)) else { return vol };
        let pg = &mut self.pages[i];
        let (ox, oz) = pg.origin();
        let c = (((x - ox) / pg.s) as usize).min(pg.n - 1) + pg.n * (((z - oz) / pg.s) as usize).min(pg.n - 1);
        let a = pg.s * pg.s;
        let got = (pg.d[c] * a).min(vol).max(0.0);
        pg.d[c] -= got / a;
        pg.fed = self.clock;
        pg.awake = true;
        pg.still = 0;
        pg.settled = false;
        pg.ver = pg.ver.wrapping_add(1);
        got
    }

    /// Liquid surface over (x, z): (level, bed, kind, heat content). A page decides where it exists (dry there =
    /// none); elsewhere the generator's open water.
    pub fn surface(&self, x: f32, z: f32) -> Option<(f32, f32, u8, f32)> {
        if let Some((pg, c)) = self.column_at(x, z) {
            return (pg.d[c] > FILM).then(|| (pg.level(c), pg.bed[c], pg.kind[c], pg.e[c]));
        }
        let l = self.lake_level(x, z)?;
        Some((l, f32::MIN, crate::fluids::fluid::WATER, self.ambient))
    }

    /// Keep `falls` current: faces of awake pages whose flow goes over a drop; the ones that stopped thin out.
    pub fn find_falls(&mut self, dt: f32) {
        for f in self.falls.values_mut() {
            f.want = 0.0;
        }
        let mut found: Vec<((i32, i32, u8), Fall)> = Vec::new();
        for pg in &self.pages {
            let (ox, oz) = pg.origin();
            if !pg.awake || pg.lvl > 1 || (ox + 8.0 - self.focus.x).hypot(oz + 8.0 - self.focus.z) > FALL_M {
                continue;
            }
            let (n, s) = (pg.n, pg.s);
            for ax in 0..2usize {
                let (dx, dz) = SIDES[ax * 2 + 1];
                let next = self.map.get(&(pg.key.0 + dx, pg.key.1 + dz)).map(|&j| &self.pages[j]).filter(|p| p.n == n && pg.bq[ax].len() == n);
                for j in 0..n {
                    for i in 0..n {
                        let c = i + n * j;
                        let (at, along) = if ax == 0 { (i, j) } else { (j, i) };
                        // the other column: in the page, or the next page's edge
                        let (q, op, o) = if at + 1 < n {
                            (if ax == 0 { pg.qx[c] } else { pg.qz[c] }, pg, if ax == 0 { c + 1 } else { c + n })
                        } else if let Some(p) = next {
                            (pg.bq[ax][along], p, if ax == 0 { n * j } else { i })
                        } else {
                            continue;
                        };
                        if q.abs() / s < FALL_END || pg.bed[c] >= WALL || op.bed[o] >= WALL {
                            continue;
                        }
                        let ((fp, f), (tp, t), sg) = if q > 0.0 { ((pg, c), (op, o), 1.0) } else { ((op, o), (pg, c), -1.0) };
                        let (top, foot) = (fp.level(f), tp.level(t));
                        let drop = (top - foot).min(fp.bed[f] - tp.bed[t]);
                        if drop < FALL_BUILT || fp.d[f] <= FILM {
                            continue;
                        }
                        let (x, z) = pg.centre(i, j);
                        if drop < FALL_GROUND {
                            if let Some(t) = &self.terrain {
                                let (hx, hz) = (if ax == 0 { s } else { 0.0 }, if ax == 0 { 0.0 } else { s });
                                let (fx, fz) = if q > 0.0 { (x, z) } else { (x + hx, z + hz) };
                                if (fp.bed[f] - t.height(fx, fz)).abs() < 0.3 {
                                    continue;
                                }
                            }
                        }
                        let h = s * 0.5;
                        let (a, b, dir) = if ax == 0 { ([x + h, z - h], [x + h, z + h], [sg, 0.0]) } else { ([x - h, z + h], [x + h, z + h], [0.0, sg]) };
                        let key = ((a[0] * 2.0).round() as i32, (a[1] * 2.0).round() as i32, ax as u8);
                        let q = q.abs() / s;
                        let v = (q / fp.d[f].max(0.02)).clamp(0.4, 6.0);
                        found.push((key, Fall { a, b, dir, top, foot, v, q: 0.0, d: fp.d[f], kind: fp.kind[f], e: fp.e[f], want: q }));
                    }
                }
            }
        }
        let k = |r: f32| 1.0 - (-r * dt).exp();
        let (soft, up, down) = (k(6.0), k(5.0), k(1.6));
        for (key, n) in found {
            match self.falls.get_mut(&key) {
                Some(f) => {
                    let (q, top, foot, v) = (f.q, f.top + (n.top - f.top) * soft, f.foot + (n.foot - f.foot) * soft, f.v + (n.v - f.v) * soft);
                    *f = Fall { q, top, foot, v, ..n };
                }
                None if n.want > FALL_Q => {
                    self.falls.insert(key, n);
                }
                None => {}
            }
        }
        self.falls.retain(|_, f| {
            f.q += (f.want - f.q) * if f.want > f.q { up } else { down };
            f.want > 0.0 || f.q > FALL_END
        });
    }

    /// Total liquid volume in pages (m³), and of one kind.
    pub fn volume(&self, kind: Option<u8>) -> f32 {
        let mut v = 0.0;
        for pg in &self.pages {
            let a = pg.s * pg.s;
            for c in 0..pg.d.len() {
                if kind.is_none_or(|k| pg.kind[c] == k) {
                    v += pg.d[c] * a;
                }
            }
        }
        v
    }

    fn level_for(&self, key: (i32, i32)) -> usize {
        let (cx, cz) = ((key.0 as f32 + 0.5) * PAGE_M, (key.1 as f32 + 0.5) * PAGE_M);
        let dist = (cx - self.focus.x).hypot(cz - self.focus.z);
        LEVEL_M.iter().position(|&m| dist < m).unwrap_or(LEVEL_M.len())
    }

    /// Make the page at `key` now (beds found on the spot): for pours, which must land this step.
    fn make_now(&mut self, w: &World, key: (i32, i32), ref_y: f32) -> usize {
        if let Some(&i) = self.map.get(&key) {
            return i;
        }
        let lvl = self.level_for(key);
        let mut pg = Page::new(key, lvl, ref_y);
        self.geometry(w, &mut pg);
        self.fill_lake(&mut pg);
        let i = self.pages.len();
        self.pages.push(pg);
        self.map.insert(key, i);
        self.stats.made += 1;
        self.neighbours_changed(key, true);
        i
    }

    /// A new page: lake columns start full to the water line.
    /// Water rising in craters (`terrain::Pool`): their levels, and the pages over them.
    fn pool_step(&mut self, dt: f32) {
        self.pool_t += dt;
        if self.pool_t < POOL_EVERY {
            return;
        }
        let dt = std::mem::take(&mut self.pool_t);
        let Some(t) = self.terrain.clone() else { return };
        if !t.step_pools(dt) {
            return;
        }
        let pools = t.pools();
        for pg in &mut self.pages {
            let (ox, oz) = pg.origin();
            let near = |p: &&crate::terrain::Pool| p.x + p.r > ox - PAGE_M && p.x - p.r < ox + PAGE_M * 2.0 && p.z + p.r > oz - PAGE_M && p.z - p.r < oz + PAGE_M * 2.0;
            let here: Vec<crate::terrain::Pool> = pools.iter().filter(near).cloned().collect();
            if here.is_empty() {
                continue;
            }
            let at = |x: f32, z: f32| crate::terrain::Pool::over(&here, x, z).filter(|p| p.wet()).map(|p| p.level);
            let mut up = false;
            for j in 0..pg.n {
                for i in 0..pg.n {
                    let (x, z) = pg.centre(i, j);
                    let c = i + pg.n * j;
                    let Some(l) = at(x, z).filter(|l| pg.bed[c] < l - 0.02) else { continue };
                    (pg.lake[c], pg.wl[c]) = (true, l);
                    if pg.level(c) < l - 0.005 && (pg.d[c] <= FILM || pg.kind[c] == crate::fluids::fluid::WATER) {
                        if pg.d[c] <= FILM {
                            pg.kind[c] = crate::fluids::fluid::WATER;
                            pg.e[c] = self.ambient;
                        }
                        pg.d[c] = l - pg.bed[c];
                        up = true;
                    }
                }
            }
            for side in 0..4 {
                let (dx, dz) = SIDES[side];
                for k in 0..pg.virt[side].len() {
                    let c = edge_col(pg.n, side, k);
                    let a = pg.centre(c % pg.n, c / pg.n);
                    let v = &mut pg.virt[side][k];
                    if let Some(l) = at(a.0 + dx as f32 * pg.s, a.1 + dz as f32 * pg.s).filter(|l| v.bed < l - 0.02) {
                        (v.lake, v.wl) = (true, l);
                    }
                }
            }
            if up {
                pg.fed = self.clock;
                pg.ver = pg.ver.wrapping_add(1);
                pg.awake = true;
                pg.still = 0;
            }
        }
    }

    fn fill_lake(&self, pg: &mut Page) {
        for c in 0..pg.d.len() {
            if pg.lake[c] && pg.bed[c] < pg.wl[c] {
                pg.d[c] = pg.wl[c] - pg.bed[c];
                pg.kind[c] = crate::fluids::fluid::WATER;
                pg.e[c] = self.ambient;
            }
        }
    }

    /// The pages around `key` gained or lost a neighbour: their borders are worked out again.
    fn neighbours_changed(&mut self, key: (i32, i32), wake: bool) {
        for (dx, dz) in SIDES {
            if let Some(&j) = self.map.get(&(key.0 + dx, key.1 + dz)) {
                self.pages[j].geom = true;
                self.pages[j].geom_rect = None;
                self.pages[j].awake |= wake;
            }
        }
    }

    /// Beds, lake flags, inner sills and the faces to absent neighbours of one page (borders to present neighbours
    /// are `borders`).
    fn geometry(&self, w: &World, pg: &mut Page) {
        let t = self.terrain.clone();
        geometry_of(w, t.as_deref(), pg);
    }

    /// Pour `vol` m³ of fluid `kind` at `p` (global m): it lands on the bed of the column under `p`.
    /// Returns false if there is only wall (nothing poured).
    pub fn add(&mut self, w: &World, p: V3, vol: f32, kind: u8, e: Option<f32>) -> bool {
        if vol <= 0.0 || !col_ok(kind) {
            return false;
        }
        let key = page_key(p.x, p.z);
        // water into open water is part of it
        if kind == crate::fluids::fluid::WATER && !self.map.contains_key(&key) && self.lake_level(p.x, p.z).is_some_and(|l| p.y < l + 0.3) {
            return true;
        }
        let i = self.make_now(w, key, p.y + 0.5);
        let fd = &FLUIDS[kind as usize];
        let e = e.unwrap_or_else(|| liquid_e(fd, if fd.t0.is_nan() { self.ambient } else { fd.t0 }));
        let pg = &mut self.pages[i];
        let (ox, oz) = pg.origin();
        let ci = (((p.x - ox) / pg.s) as usize).min(pg.n - 1) + pg.n * (((p.z - oz) / pg.s) as usize).min(pg.n - 1);
        if pg.bed[ci] >= WALL {
            return false;
        }
        let a = pg.s * pg.s;
        let mut out = Events::default();
        receive(pg, ci, kind, vol / a, e, self.ambient, &mut out);
        pg.fed = self.clock;
        pg.setting = false;
        pg.awake = true;
        pg.still = 0;
        pg.settled = false;
        pg.ver = pg.ver.wrapping_add(1);
        self.ev.boiled.append(&mut out.boiled);
        self.freeze_q.append(&mut out.freeze);
        true
    }

    /// Heat `mj` (MJ, − = cold) into the skin of the column under `p` (what a drop of another liquid traded with it):
    /// the page is made if the liquid there is the generator's open water. Returns false if no liquid is there.
    pub fn heat(&mut self, w: &World, p: V3, mj: f32) -> bool {
        let Some((l, b, ..)) = self.surface(p.x, p.z) else { return false };
        if l - b <= FILM {
            return false;
        }
        let i = self.make_now(w, page_key(p.x, p.z), l + 0.5);
        let pg = &mut self.pages[i];
        let (ox, oz) = pg.origin();
        let ci = (((p.x - ox) / pg.s) as usize).min(pg.n - 1) + pg.n * (((p.z - oz) / pg.s) as usize).min(pg.n - 1);
        if pg.bed[ci] >= WALL || pg.d[ci] <= FILM {
            return false;
        }
        pg.sk[ci] += mj / (pg.s * pg.s);
        pg.fed = self.clock;
        pg.awake = true;
        pg.still = 0;
        pg.settled = false;
        true
    }

    /// Something changed the world in global cell box `lo..hi` (edits, a scar): pages over it find their beds and
    /// walls again and wake up.
    pub fn region_changed(&mut self, lo: [i32; 3], hi: [i32; 3]) {
        let (k0, k1) = (page_key(lo[0] as f32 * VS - 1.0, lo[2] as f32 * VS - 1.0), page_key(hi[0] as f32 * VS + 1.0, hi[2] as f32 * VS + 1.0));
        for kz in k0.1..=k1.1 {
            for kx in k0.0..=k1.0 {
                if let Some(&i) = self.map.get(&(kx, kz)) {
                    let pg = &mut self.pages[i];
                    // the columns the box touches, one more each way (their sills look across)
                    let (ox, oz) = pg.origin();
                    let n = pg.n as i32;
                    let col = |v: f32, o: f32| (((v - o) / pg.s).floor() as i32).clamp(0, n - 1) as usize;
                    let r = [
                        col(lo[0] as f32 * VS - pg.s, ox),
                        col(lo[2] as f32 * VS - pg.s, oz),
                        col(hi[0] as f32 * VS + pg.s, ox),
                        col(hi[2] as f32 * VS + pg.s, oz),
                    ];
                    pg.geom_rect = match (pg.geom, pg.geom_rect) {
                        (false, _) => Some(r),
                        (true, Some(o)) => Some([o[0].min(r[0]), o[1].min(r[1]), o[2].max(r[2]), o[3].max(r[3])]),
                        (true, None) => None,
                    };
                    pg.geom = true;
                    pg.awake = true;
                    self.pages[i].still = 0;
                }
            }
        }
    }

    /// A big-event scar: pages over it are refreshed, and where it reaches the generator's open water, pages are
    /// made at the water's edge so the lake runs into the hole (the hole stays dry if it does not reach it).
    pub fn scar(&mut self, w: &World, lo: [i32; 3], hi: [i32; 3]) {
        // open water needs no columns: where a crater opens in it, the lake and the crater keep their own levels (`Pool`)
        let gone: Vec<usize> = (0..self.pages.len())
            .filter(|&i| {
                let pg = &self.pages[i];
                let (ox, oz) = pg.origin();
                let over = ox + PAGE_M > lo[0] as f32 * VS && ox < hi[0] as f32 * VS && oz + PAGE_M > lo[2] as f32 * VS && oz < hi[2] as f32 * VS;
                over && (0..pg.d.len()).all(|c| pg.d[c] <= FILM || (pg.lake[c] && pg.kind[c] == crate::fluids::fluid::WATER))
            })
            .collect();
        if !gone.is_empty() {
            self.drop_pages(&gone);
        }
        self.region_changed(lo, hi);
        let Some(t) = self.terrain.clone() else { return };
        let wy = t.d.water_y;
        let (k0, k1) = (page_key(lo[0] as f32 * VS, lo[2] as f32 * VS), page_key(hi[0] as f32 * VS, hi[2] as f32 * VS));
        let mut want = Vec::new();
        let keys: Vec<(i32, i32)> = (k0.1 - 1..=k1.1 + 1).flat_map(|kz| (k0.0 - 1..=k1.0 + 1).map(move |kx| (kx, kz))).filter(|k| !self.map.contains_key(k)).collect();
        let mut wet = vec![false; keys.len()];
        // (a Titan's hole is thousands of pages of ground heights: on every core)
        crate::pool::par_each(&mut wet, |i, out| {
            let (kx, kz) = keys[i];
            {
                // a page that holds both open water and ground the scar cut below the water line
                let (ox, oz) = (kx as f32 * PAGE_M, kz as f32 * PAGE_M);
                let mut lake = false;
                let mut low = false;
                for (a, b) in [(2.0, 2.0), (14.0, 2.0), (2.0, 14.0), (14.0, 14.0), (8.0, 8.0)] {
                    let (x, z) = (ox + a, oz + b);
                    if t.lake(x, z) {
                        lake = true;
                    } else if t.open_level(x, z).is_none() && !t.in_pool(x, z) && t.height(x, z) < wy - 0.1 {
                        low = true;
                    }
                }
                *out = lake && low;
            }
        });
        want.extend(keys.iter().zip(&wet).filter(|e| *e.1).take(65).map(|e| (*e.0, wy + 1.0)));
        self.want.append(&mut want);
        let _ = w;
    }

    /// Chunks the world changed (`World::take_col_edits`): the pages over them refresh.
    pub fn edits(&mut self, chunks: &[usize]) {
        if self.pages.is_empty() {
            return;
        }
        for &c in chunks {
            let (x, y, z) = crate::world::xyz(c);
            let cs = crate::world::CS;
            self.region_changed([x, y, z], [x + cs, y + cs, z + cs]);
        }
    }

    /// One step (`dt` = 1/60 s). Returns what the game must do (set liquid into the world, light fires, steam).
    pub fn step(&mut self, w: &World, dt: f32) {
        let t0 = std::time::Instant::now();
        self.tick = self.tick.wrapping_add(1);
        self.clock += dt;
        self.end_flows(dt);
        // pages to make (spills over an edge, lake edges a scar opened), a few per step
        if !self.want.is_empty() {
            let mut want = std::mem::take(&mut self.want);
            want.sort_by_key(|w| w.0);
            want.dedup_by_key(|w| w.0);
            want.retain(|w| !self.map.contains_key(&w.0));
            let rest = if want.len() > MAKE_PER_STEP { want.split_off(MAKE_PER_STEP) } else { Vec::new() };
            let mut made: Vec<Page> = want.iter().map(|&(k, r)| Page::new(k, self.level_for(k), r)).collect();
            let tg = std::time::Instant::now();
            let terrain = self.terrain.clone();
            // (one page after the other: each spreads its rows over every core)
            made.iter_mut().for_each(|pg| geometry_of(w, terrain.as_deref(), pg));
            self.stats.geom_ms += tg.elapsed().as_secs_f32() * 1e3;
            for mut pg in made {
                self.fill_lake(&mut pg);
                let key = pg.key;
                let i = self.pages.len();
                self.pages.push(pg);
                self.map.insert(key, i);
                self.stats.made += 1;
                self.neighbours_changed(key, true);
            }
            self.want = rest;
        }
        self.pool_step(dt);
        // level changes as the player moves: a few pages per step
        self.relevel(w);
        // geometry refresh (edits, scars, new neighbours, level changes), on the pool
        let np = self.pages.len();
        let from = self.geom_at;
        let need: Vec<usize> = (0..np).map(|k| (from + k) % np.max(1)).filter(|&i| self.pages[i].geom).take(REFRESH_PER_STEP).collect();
        if let Some(l) = need.last() {
            self.geom_at = l + 1;
        }
        if !need.is_empty() {
            let tg = std::time::Instant::now();
            let terrain = self.terrain.clone();
            for &i in &need {
                let pg = &mut self.pages[i];
                let was = (pg.bed.clone(), pg.sx.clone(), pg.sz.clone());
                refresh_geometry(w, terrain.as_deref(), pg);
                // (only where the ground gives way: what sets, or falls in, raises it)
                let less = |a: &[f32], b: &[f32]| a.iter().zip(b).any(|(a, b)| *b < *a - 0.02);
                if less(&was.0, &pg.bed) || less(&was.1, &pg.sx) || less(&was.2, &pg.sz) {
                    pg.fed = self.clock;
                }
            }
            self.borders(w, &need);
            self.stats.geom_ms = tg.elapsed().as_secs_f32() * 1e3;
        }
        // interior faces of due pages, in parallel
        let tick = self.tick;
        let ambient = self.ambient;
        let hot_sample = {
            self.hot_t -= dt;
            if self.hot_t <= 0.0 {
                self.hot_t = 0.5;
                true
            } else {
                false
            }
        };
        let mut evs: Vec<Events> = Vec::new();
        {
            let due: Vec<usize> = (0..self.pages.len()).filter(|&i| self.pages[i].awake && tick % EVERY[self.pages[i].lvl] == 0).collect();
            evs.resize_with(due.len(), Events::default);
            let base = self.pages.as_mut_ptr() as usize;
            crate::pool::par_each(&mut evs, |k, ev| {
                // SAFETY: each task gets its own page
                let pg = unsafe { &mut *(base as *mut Page).add(due[k]) };
                let pdt = dt * EVERY[pg.lvl] as f32;
                interior(pg, pdt, ambient, hot_sample, ev);
            });
        }
        // borders between pages and to the absent neighbours, serially (they write into two pages)
        self.border_step(dt, &mut evs);
        // sleep, drop
        let mut drop: Vec<usize> = Vec::new();
        for (i, pg) in self.pages.iter_mut().enumerate() {
            if !pg.awake && !pg.held {
                pg.idle_t += dt;
                let lake_only = pg.d.iter().enumerate().all(|(c, &d)| d <= FILM || (pg.lake[c] && (pg.level(c) - pg.wl[c]).abs() < 0.05));
                if pg.idle_t > DROP_AFTER && lake_only && pg.virt.iter().flatten().all(|v| v.q.abs() < 1e-4) {
                    drop.push(i);
                }
            } else {
                pg.idle_t = 0.0;
            }
        }
        if !drop.is_empty() {
            self.drop_pages(&drop);
        }
        for mut e in evs {
            self.ev.freeze.append(&mut e.freeze);
            self.ev.hot_edges.append(&mut e.hot_edges);
            self.ev.boiled.append(&mut e.boiled);
        }
        let fq = std::mem::take(&mut self.ev.freeze);
        self.freeze_q.extend(fq);
        self.stats.pages = self.pages.len();
        self.stats.awake = self.pages.iter().filter(|p| p.awake).count();
        self.stats.columns = self.pages.iter().map(|p| p.n * p.n).sum();
        self.stats.ms = t0.elapsed().as_secs_f32() * 1e3;
    }

    /// Waters with something awake: their pages, and when one of them was last fed. Dry pages count (they are run into),
    /// sleeping open water ends them.
    fn waters(&self) -> Vec<(Vec<usize>, f32)> {
        let mut seen = vec![false; self.pages.len()];
        let mut out = Vec::new();
        for i in 0..self.pages.len() {
            if seen[i] || !self.pages[i].awake && !self.pages[i].held {
                continue;
            }
            out.push(self.water_of(i, &mut seen));
        }
        out
    }

    fn water_of(&self, i: usize, seen: &mut [bool]) -> (Vec<usize>, f32) {
        let mut of = vec![i];
        seen[i] = true;
        let (mut k, mut fed) = (0, LONG_AGO);
        while k < of.len() {
            let pg = &self.pages[of[k]];
            k += 1;
            if pg.d.iter().any(|&d| d > FILM) {
                fed = fed.max(pg.fed);
            }
            if k > 1 && pg.open_only() && pg.wet() {
                continue;
            }
            for (dx, dz) in SIDES {
                if let Some(&j) = self.map.get(&(pg.key.0 + dx, pg.key.1 + dz)) {
                    if !seen[j] {
                        seen[j] = true;
                        of.push(j);
                    }
                }
            }
        }
        (of, fed)
    }

    /// Flows past their time (`ENDS[FLOW]` after their source stopped; big world): where each water comes to
    /// rest is worked out from its beds and sills (`ends::Still`), and its surface moves there: level pools in the
    /// hollows, the volume it had. A sheet too thin to lie (`SHEET`) soaks in, as it would by itself; lava then sets.
    fn end_flows(&mut self, dt: f32) {
        if self.terrain.is_none() {
            return;
        }
        let secs = crate::ends::ENDS[crate::ends::FLOW].secs;
        if self.tick % LOOK == 0 {
            let heat = self.clock - crate::ends::ENDS[crate::ends::HEAT].secs;
            let ambient = self.ambient;
            for pg in self.pages.iter_mut().filter(|p| p.fed < heat) {
                rest_heat(pg, ambient);
            }
            if self.rests.len() < RESTS && self.want.is_empty() {
                for (of, fed) in self.waters() {
                    // (dry pages fall asleep by themselves, and one that only sets is at rest already)
                    if fed == LONG_AGO || self.clock - fed < secs - REST_S - REST_FIND || of.iter().any(|&i| self.pages[i].held) || of.iter().all(|&i| !self.pages[i].awake || self.pages[i].setting) {
                        continue;
                    }
                    self.rest(&of, fed);
                    if self.rests.len() >= RESTS {
                        break;
                    }
                }
            }
        }
        self.set_old();
        let mut work = REST_WORK;
        for mut r in std::mem::take(&mut self.rests) {
            if self.rest_step(&mut r, dt, &mut work) {
                self.rests.push(r);
            }
        }
    }

    /// Hold the pages `of` one water and begin bringing it to rest.
    fn rest(&mut self, of: &[usize], fed: f32) {
        let mut vol = [0.0f32; 256];
        for &i in of {
            let pg = &mut self.pages[i];
            (pg.held, pg.setting) = (true, false);
            for c in 0..pg.d.len() {
                vol[pg.kind[c] as usize] += pg.d[c] * pg.s * pg.s;
            }
        }
        let mut kinds: Vec<u8> = (0..=255u8).filter(|&k| vol[k as usize] > 0.0).collect();
        // (the most of it last: `pop`)
        kinds.sort_by(|&a, &b| vol[a as usize].total_cmp(&vol[b as usize]));
        let runs = !kinds.iter().any(|&k| sets(k, self.ambient));
        self.rests.push(Rest { runs, fed, keys: of.iter().map(|&i| self.pages[i].key).collect(), kinds, plan: Default::default(), on: Vec::new(), stage: RestStage::Wait(Vec::new()) });
    }

    /// One tick of bringing a water to rest; false once it lies still, or something moved it again.
    fn rest_step(&mut self, r: &mut Rest, dt: f32, work: &mut usize) -> bool {
        let of: Vec<usize> = r.keys.iter().filter_map(|k| self.map.get(k).copied()).collect();
        let waiting = matches!(r.stage, RestStage::Wait(_));
        r.runs &= self.clock - r.fed < crate::ends::ENDS[crate::ends::FLOW].secs;
        if waiting && !r.runs {
            of.iter().for_each(|&i| self.pages[i].awake = false);
        }
        let still = matches!(r.stage, RestStage::Move(..));
        if of.len() < r.keys.len() || of.iter().any(|&i| self.pages[i].fed > r.fed && self.pages[i].wet() || still && self.pages[i].awake) {
            return self.let_go(&of);
        }
        // (its ground or what lies beside it changed: looked at again)
        if !waiting && of.iter().any(|&i| self.pages[i].geom) {
            (r.plan, r.on) = Default::default();
            r.stage = RestStage::Wait(Vec::new());
            return true;
        }
        match &mut r.stage {
            RestStage::Wait(made) => {
                if made.iter().any(|k| !self.map.contains_key(k)) {
                    return true;
                }
                // with the pages made since, and all it touches now
                let mut seen = vec![false; self.pages.len()];
                let (now, fed) = self.water_of(of[0], &mut seen);
                if self.clock - fed < crate::ends::ENDS[crate::ends::FLOW].secs - REST_S - REST_FIND || now.iter().any(|&i| self.pages[i].held && !of.contains(&i)) {
                    return self.let_go(&of);
                }
                // (all of it anew if other water joined that moves, or the ground it goes on to is no way after all)
                let good = |i: usize| r.plan.get(&self.pages[i].key).map_or(!self.pages[i].awake || !self.pages[i].wet(), |p| p.len() == self.pages[i].d.len());
                let lands = |o: &(f32, f32, f64)| self.map.get(&page_key(o.0, o.1)).is_some_and(|&i| {
                    let (pg, c) = (&self.pages[i], self.pages[i].col_at(o.0, o.1));
                    pg.bed[c] < WALL && (pg.d[c] <= 0.0 || r.kinds.last() == Some(&pg.kind[c]))
                });
                if !now.iter().all(|&i| good(i)) || !r.on.iter().all(lands) {
                    r.plan.clear();
                    r.on.clear();
                }
                r.keys = now.iter().map(|&i| self.pages[i].key).collect();
                for &i in &now {
                    self.pages[i].held = true;
                    self.pages[i].awake &= r.runs;
                }
                r.fed = fed;
                if now.iter().any(|&i| self.pages[i].geom) {
                    return true;
                }
                let Some(&kind) = r.kinds.last() else {
                    self.at_rest(&now);
                    return false;
                };
                let (s, out, first) = self.still_of(&now, kind, &r.plan, &r.on);
                r.stage = RestStage::Find(Box::new(s), out, first);
            }
            RestStage::Find(s, out, first) => {
                if !s.run(work) {
                    return true;
                }
                // over the edge of what there is: those pages first
                let mut made: Vec<(i32, i32)> = out.iter().filter(|e| s.took[e.0] > 1e-6).map(|e| e.1).collect();
                if !made.is_empty() {
                    made.sort_unstable();
                    made.dedup();
                    let over = |k: (i32, i32)| out.iter().filter(|e| e.1 == k).map(|e| e.2).fold(f32::MIN, f32::max) + 1.0;
                    let mut want: Vec<((i32, i32), f32)> = made.iter().map(|&k| (k, over(k))).collect();
                    // (and the way down from there: page by page it was looked at anew for each)
                    if let Some(t) = &self.terrain {
                        let y = |k: (i32, i32)| t.height((k.0 as f32 + 0.5) * PAGE_M, (k.1 as f32 + 0.5) * PAGE_M);
                        for i in 0..made.len() {
                            let (mut k, mut r) = want[i];
                            for _ in 0..REST_AHEAD {
                                let Some(low) = SIDES.iter().map(|d| (k.0 + d.0, k.1 + d.1)).min_by(|a, b| y(*a).total_cmp(&y(*b))) else { break };
                                if y(low) >= y(k) {
                                    break;
                                }
                                r = r.min(y(k) + 1.0);
                                k = low;
                                want.push((k, r));
                            }
                        }
                    }
                    want.retain(|w| !self.map.contains_key(&w.0));
                    made.extend(want.iter().map(|w| w.0));
                    made.sort_unstable();
                    made.dedup();
                    self.want.append(&mut want);
                    // (within its time it is searched anew with that ground: what went over an edge not known yet went
                    // all that one way. Past it, it goes on from here)
                    if !r.runs {
                        r.on = out.iter().filter(|e| s.took[e.0] > 0.0).map(|e| (e.3 .0, e.3 .1, s.took[e.0])).collect();
                        let deep = s.depths();
                        r.plan = of.iter().zip(first.iter()).map(|(&i, &o)| (self.pages[i].key, deep[o..o + self.pages[i].d.len()].to_vec())).collect();
                        self.to_open += (0..s.sink.len()).filter(|&i| s.sink[i] && !out.iter().any(|e| e.0 == i)).map(|i| s.took[i]).sum::<f64>() as f32;
                    }
                    r.stage = RestStage::Wait(made);
                    return true;
                }
                // (it ran on to other pages meanwhile: with those)
                if of.iter().any(|&i| self.pages[i].awake) {
                    let mut seen = vec![false; self.pages.len()];
                    if self.water_of(of[0], &mut seen).0.iter().any(|&i| !self.pages[i].held && self.pages[i].wet()) {
                        (r.plan, r.on) = Default::default();
                        r.stage = RestStage::Wait(Vec::new());
                        return true;
                    }
                }
                let kind = r.kinds.pop().unwrap_or(0);
                r.runs = false;
                (r.plan, r.on) = Default::default();
                let (deep, water) = (s.depths(), kind == crate::fluids::fluid::WATER);
                self.to_open += s.took.iter().sum::<f64>() as f32;
                let (mut to, mut heat, mut vol) = (Vec::new(), 0.0, 0.0);
                for (&i, &o) in of.iter().zip(first.iter()) {
                    let pg = &self.pages[i];
                    let mut t: Vec<f32> = (0..pg.d.len()).map(|c| if pg.kind[c] != kind && pg.d[c] > 0.0 { pg.d[c] } else { deep[o + c] }).collect();
                    let sheets = water && (0..t.len()).all(|c| t[c] < SHEET_PAGE);
                    for c in 0..t.len() {
                        if pg.kind[c] == kind {
                            heat += pg.d[c] * pg.s * pg.s * pg.e[c];
                            vol += pg.d[c] * pg.s * pg.s;
                        }
                        if pg.lake[c] && pg.d[c] > FILM && pg.kind[c] == kind {
                            t[c] = (pg.wl[c] - pg.bed[c]).max(0.0);
                        } else if sheets && t[c] < SHEET && (pg.kind[c] == kind || pg.d[c] <= 0.0) {
                            self.soaked += t[c] * pg.s * pg.s;
                            t[c] = 0.0;
                        }
                    }
                    to.push(t);
                }
                for &i in &of {
                    let pg = &mut self.pages[i];
                    pg.awake = false;
                    pg.qx.fill(0.0);
                    pg.qz.fill(0.0);
                    pg.bq.iter_mut().for_each(|q| q.fill(0.0));
                    pg.virt.iter_mut().flatten().for_each(|v| v.q = 0.0);
                    // (dry columns take the kind of what comes)
                    for c in 0..pg.d.len() {
                        if pg.d[c] <= 0.0 {
                            (pg.kind[c], pg.e[c]) = (kind, heat / f32::max(vol, 1e-6));
                        }
                    }
                }
                r.stage = RestStage::Move(REST_S, to);
            }
            RestStage::Move(left, to) => {
                let k = (dt / *left).min(1.0);
                *left -= dt;
                let end = *left < 1e-4;
                for (&i, to) in of.iter().zip(to.iter()) {
                    let pg = &mut self.pages[i];
                    for c in 0..to.len() {
                        // (every column goes its share of the way, so the volume stays)
                        pg.d[c] = if end { to[c] } else { pg.d[c] + (to[c] - pg.d[c]) * k };
                        pg.speed[c] *= 0.95;
                    }
                    pg.ver = pg.ver.wrapping_add(1);
                }
                if end {
                    r.stage = RestStage::Wait(Vec::new());
                }
            }
        }
        true
    }

    /// Pages held for a water something moved again: they run on.
    fn let_go(&mut self, of: &[usize]) -> bool {
        for &i in of {
            let pg = &mut self.pages[i];
            (pg.held, pg.awake, pg.still) = (false, true, 0);
        }
        false
    }

    /// The water on pages `of` lies still: they sleep, and what sets there does.
    fn at_rest(&mut self, of: &[usize]) {
        for &i in of {
            let ambient = self.ambient;
            let pg = &mut self.pages[i];
            rest_heat(pg, ambient);
            pg.sk.fill(0.0);
            pg.speed.fill(0.0);
            (pg.held, pg.awake, pg.settled, pg.still) = (false, false, true, SLEEP_STEPS);
            pg.ver = pg.ver.wrapping_add(1);
            pg.setting = (0..pg.d.len()).any(|c| pg.d[c] > FILM && sets(pg.kind[c], ambient));
            pg.awake = pg.setting;
        }
    }

    /// Liquid at rest past its time gives up its heat, a page a step: it sets (`interior`).
    fn set_old(&mut self) {
        // (the ones before have to be in the world first)
        if !self.freeze_q.is_empty() {
            return;
        }
        let ambient = self.ambient;
        let Some(pg) = self.pages.iter_mut().find(|p| p.setting && !p.geom) else { return };
        let mut more = false;
        for c in 0..pg.d.len() {
            if pg.d[c] > FILM && sets(pg.kind[c], ambient) {
                pg.e[c] = pg.e[c].min(FLUIDS[pg.kind[c] as usize].melt);
                more = true;
            }
        }
        (pg.awake, pg.setting) = (true, more);
    }

    /// The columns of pages `of` as nodes for liquid `kind`: other liquids stand like walls, open water and ground
    /// without a page take what reaches them (the latter listed: node, page, height).
    /// Goes on from `plan` and `on` (`Rest`) if there are any.
    fn still_of(&self, of: &[usize], kind: u8, plan: &crate::coarse::FxMap<(i32, i32), Vec<f32>>, on: &[(f32, f32, f64)]) -> (crate::ends::Still, Vec<Beyond>, Vec<usize>) {
        let mut s = crate::ends::Still::default();
        let (mut vol, mut edges, mut out, mut first) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut node: FixMap<(i32, i32), usize> = FixMap::default();
        for &i in of {
            let pg = &self.pages[i];
            node.insert(pg.key, first.len());
            first.push(s.bed.len());
            for c in 0..pg.d.len() {
                let open = pg.lake[c] && pg.d[c] > FILM && pg.kind[c] == kind;
                s.bed.push(if open { pg.wl[c] } else { pg.bed[c] } as f64);
                s.area.push((pg.s * pg.s) as f64);
                s.sink.push(open);
                let d = match plan.get(&pg.key) {
                    Some(p) => p[c],
                    // (new since: what ran in meanwhile is in the plan already)
                    None if !plan.is_empty() && pg.awake => 0.0,
                    None => pg.d[c],
                };
                vol.push(if pg.kind[c] == kind && !open || plan.contains_key(&pg.key) { (d * pg.s * pg.s) as f64 } else { 0.0 });
            }
        }
        // (a column of another liquid, or filled in: no way through)
        let free = |pg: &Page, c: usize| pg.bed[c] < WALL && (pg.kind[c] == kind || pg.d[c] <= 0.0);
        for (at, &i) in of.iter().enumerate() {
            let (pg, o) = (&self.pages[i], first[at]);
            let n = pg.n;
            for c in 0..n * n {
                for (d, sill, inside) in [(1, pg.sx[c], c % n + 1 < n), (n, pg.sz[c], c / n + 1 < n)] {
                    if inside && sill < WALL && free(pg, c) && free(pg, c + d) {
                        edges.push(((o + c) as u32, (o + c + d) as u32, sill.max(pg.bed[c]).max(pg.bed[c + d]) as f64));
                    }
                }
            }
            for b in 0..2 {
                let Some(&k) = node.get(&(pg.key.0 + (b == 0) as i32, pg.key.1 + (b == 1) as i32)) else { continue };
                let (q, m) = (&self.pages[of[k]], pg.bs[b].len());
                for (f, &sill) in pg.bs[b].iter().enumerate() {
                    let ca = edge_col(n, if b == 0 { 1 } else { 3 }, f * n / m);
                    let cb = edge_col(q.n, if b == 0 { 0 } else { 2 }, f * q.n / m);
                    if sill < WALL && free(pg, ca) && free(q, cb) {
                        edges.push(((o + ca) as u32, (first[k] + cb) as u32, sill.max(pg.bed[ca]).max(q.bed[cb]) as f64));
                    }
                }
            }
            for (side, (dx, dz)) in SIDES.into_iter().enumerate() {
                let key = (pg.key.0 + dx, pg.key.1 + dz);
                if self.map.contains_key(&key) {
                    continue;
                }
                for k in 0..pg.virt[side].len() {
                    let (c, v) = (edge_col(n, side, k), pg.virt[side][k]);
                    if v.sill >= WALL || v.bed >= WALL || !free(pg, c) {
                        continue;
                    }
                    let p = pg.centre(c % n, c / n);
                    // (a far crater's own water already counts what runs in: `border_step`)
                    let open = v.lake && v.bed < v.wl || pg.lvl > 1 && self.terrain.as_ref().is_some_and(|t| t.in_pool(p.0 + dx as f32 * pg.s, p.1 + dz as f32 * pg.s));
                    let at = s.bed.len();
                    // (ground without a page is dry: it is run on to from `EDGE` over it, as any other)
                    let y = if !open { v.bed + crate::ends::EDGE as f32 } else if v.lake { v.wl } else { v.bed };
                    s.bed.push(y as f64);
                    s.area.push((pg.s * pg.s) as f64);
                    s.sink.push(true);
                    vol.push(0.0);
                    edges.push(((o + c) as u32, at as u32, v.sill.max(pg.bed[c]).max(v.bed) as f64));
                    if !open {
                        out.push((at, key, v.sill.max(pg.bed[c]), (p.0 + dx as f32 * pg.s, p.1 + dz as f32 * pg.s)));
                    }
                }
            }
        }
        for &(x, z, v) in on {
            let key = page_key(x, z);
            if let Some(&k) = node.get(&key) {
                vol[first[k] + self.pages[of[k]].col_at(x, z)] += v;
            }
        }
        s.start(&vol, &edges);
        (s, out, first)
    }

    /// Waters that still run past their time, and ones asleep that are not level, a line each (`Game::unfinished`).
    pub(crate) fn unfinished(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.terrain.is_none() {
            return out;
        }
        let at = |i: usize| self.pages[i].centre(self.pages[i].n / 2, self.pages[i].n / 2);
        for (of, fed) in self.waters() {
            let age = self.clock - fed;
            if fed > LONG_AGO && age > crate::ends::ENDS[crate::ends::FLOW].secs + 2.0 {
                let ((x, z), v) = (at(of[0]), of.iter().map(|&i| self.pages[i].volume()).sum::<f32>());
                let what = if of.iter().any(|&i| self.pages[i].setting) { "sets" } else { "moves" };
                out.push(format!("liquid at {x:.0} {z:.0} ({v:.1} m3 on {} pages) still {what} {age:.0} s after its source", of.len()));
            }
        }
        for (i, pg) in self.pages.iter().enumerate().filter(|p| !p.1.awake && !p.1.held) {
            let n = pg.n;
            let worst = (0..n * n)
                .flat_map(|c| [(c, 1, pg.sx[c], c % n + 1 < n), (c, n, pg.sz[c], c / n + 1 < n)])
                .filter(|e| e.3 && e.2 < WALL)
                .map(|(c, d, sill, _)| {
                    let (a, b) = if pg.level(c) > pg.level(c + d) { (c, c + d) } else { (c + d, c) };
                    if pg.d[a] <= FILM || pg.bed[b] >= WALL { 0.0 } else { (pg.level(a) - pg.level(b).max(sill)).min(pg.level(a) - pg.level(b) - 0.01) }
                })
                .fold(0.0, f32::max);
            if worst > crate::ends::EDGE as f32 {
                let (x, z) = at(i);
                out.push(format!("liquid at {x:.0} {z:.0} lies {worst:.2} m over the way down"));
            }
        }
        out
    }

    fn drop_pages(&mut self, idx: &[usize]) {
        let mut keys: Vec<(i32, i32)> = idx.iter().map(|&i| self.pages[i].key).collect();
        let mut sorted = idx.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        for i in sorted {
            self.pages.swap_remove(i);
        }
        self.map.clear();
        for (i, pg) in self.pages.iter().enumerate() {
            self.map.insert(pg.key, i);
        }
        self.stats.dropped += keys.len();
        for k in keys.drain(..) {
            self.neighbours_changed(k, false);
        }
    }

    /// Pages whose level no longer fits their distance to the player are rebuilt at the new level, volume and heat
    /// kept (a few per step).
    fn relevel(&mut self, w: &World) {
        if self.pages.is_empty() {
            return;
        }
        let n = self.pages.len();
        let start = (self.tick as usize * 3) % n;
        let mut done = 0;
        for k in 0..n.min(24) {
            let i = (start + k) % n;
            let pg = &self.pages[i];
            let (cx, cz) = ((pg.key.0 as f32 + 0.5) * PAGE_M, (pg.key.1 as f32 + 0.5) * PAGE_M);
            let dist = (cx - self.focus.x).hypot(cz - self.focus.z);
            let want = LEVEL_M.iter().position(|&m| dist < m).unwrap_or(LEVEL_M.len());
            let fits = if want < pg.lvl { dist < LEVEL_M[want] - LEVEL_HYST.min(LEVEL_M[want] * 0.25) } else if want > pg.lvl { dist > LEVEL_M[want - 1] + LEVEL_HYST.min(LEVEL_M[want - 1] * 0.25) } else { true };
            if want == pg.lvl || !fits || pg.held || want > pg.lvl && pg.settled {
                continue;
            }
            if RES[want] == RES[pg.lvl] {
                self.pages[i].lvl = want;
                continue;
            }
            let old = std::mem::replace(&mut self.pages[i], Page::new((0, 0), 0, 0.0));
            let mut pg = Page::new(old.key, want, old.ref_y);
            geometry_of(w, self.terrain.as_deref(), &mut pg);
            resample(&old, &mut pg, self.ambient);
            (pg.fed, pg.setting) = (old.fed, old.setting);
            self.pages[i] = pg;
            let key = self.pages[i].key;
            self.neighbours_changed(key, true);
            done += 1;
            if done >= 2 {
                break;
            }
        }
    }

    /// Work out the border faces of pages `idx` toward present neighbours (sills along the finer page's faces).
    fn borders(&mut self, w: &World, idx: &[usize]) {
        let mut jobs: Vec<(usize, usize, usize)> = Vec::new();
        for &i in idx {
            for (b, (dx, dz)) in [(1, 0), (0, 1)].into_iter().enumerate() {
                let k = self.pages[i].key;
                if let Some(&j) = self.map.get(&(k.0 + dx, k.1 + dz)) {
                    jobs.push((i, j, b));
                }
            }
            // the pages behind (-x, -z) own the faces toward this one
            for (b, (dx, dz)) in [(-1, 0), (0, -1)].into_iter().enumerate() {
                let k = self.pages[i].key;
                if let Some(&j) = self.map.get(&(k.0 + dx, k.1 + dz)) {
                    if !idx.contains(&j) {
                        jobs.push((j, i, b));
                    }
                }
            }
        }
        let out: Vec<Vec<f32>> = {
            let pages = &self.pages;
            let mut out = vec![Vec::new(); jobs.len()];
            let t = self.terrain.as_deref();
            crate::pool::par_each(&mut out, |k, o| {
                let (i, j, b) = jobs[k];
                *o = border_sills(w, t, &pages[i], &pages[j], b);
            });
            out
        };
        for (k, s) in out.into_iter().enumerate() {
            let (i, _, b) = jobs[k];
            let m = s.len();
            let pg = &mut self.pages[i];
            if pg.bq[b].len() != m {
                pg.bq[b] = vec![0.0; m];
            }
            pg.bs[b] = s;
        }
        let _ = w;
    }

    /// Faces between pages (owned by the -x / -z page) and faces to absent neighbours, every step for awake pages.
    fn border_step(&mut self, dt: f32, evs: &mut [Events]) {
        let ambient = self.ambient;
        let mut spill: Vec<((i32, i32), f32)> = Vec::new();
        let mut wake: Vec<usize> = Vec::new();
        let mut ev = Events::default();
        for i in 0..self.pages.len() {
            for b in 0..2usize {
                let (dx, dz) = if b == 0 { (1, 0) } else { (0, 1) };
                let k = self.pages[i].key;
                let Some(&j) = self.map.get(&(k.0 + dx, k.1 + dz)) else { continue };
                if !self.pages[i].awake && !self.pages[j].awake {
                    continue;
                }
                let m = self.pages[i].bs[b].len();
                if m == 0 {
                    continue;
                }
                // two pages at once: split the borrow
                let (a, c) = if i < j {
                    let (l, r) = self.pages.split_at_mut(j);
                    (&mut l[i], &mut r[0])
                } else {
                    let (l, r) = self.pages.split_at_mut(i);
                    (&mut r[0], &mut l[j])
                };
                let moved = border_faces(a, c, b, dt, ambient, &mut ev);
                if moved {
                    if !a.awake {
                        wake.push(i);
                    }
                    if !c.awake {
                        wake.push(j);
                    }
                }
            }
            // faces to absent neighbours: the generator's open water flows in, a spill over the edge makes the page
            if !self.pages[i].awake {
                continue;
            }
            let coarse = self.pages[i].lvl > 1;
            let pg = &mut self.pages[i];
            let n = pg.n;
            let a = pg.s * pg.s;
            for side in 0..4 {
                let (dx, dz) = SIDES[side];
                if self.map.contains_key(&(pg.key.0 + dx, pg.key.1 + dz)) {
                    continue;
                }
                for k in 0..n {
                    let c = edge_col(n, side, k);
                    let v = pg.virt[side][k];
                    let hl = pg.level(c);
                    let (hv, lake) = if v.lake && v.bed < v.wl { (v.wl, true) } else { (v.bed, false) };
                    if !lake {
                        pg.virt[side][k].q = 0.0;
                        // liquid standing above a dry neighbour's ground spills over: make that page
                        if pg.d[c] > FILM * 2.0 && hl > v.bed + FILM && hl > v.sill {
                            // over the edge of a far crater: into its own water, which already counts it (`Pool`)
                            if coarse {
                                let p = pg.centre(c % n, c / n);
                                if self.terrain.as_ref().is_some_and(|t| t.in_pool(p.0 + dx as f32 * pg.s, p.1 + dz as f32 * pg.s)) {
                                    pg.d[c] = (v.bed.max(v.sill) - pg.bed[c]).clamp(0.0, pg.d[c]);
                                    continue;
                                }
                            }
                            spill.push(((pg.key.0 + dx, pg.key.1 + dz), hl + 1.0));
                        }
                        continue;
                    }
                    let sill = v.sill;
                    let up = if hl >= hv { pg.d[c] } else { (v.wl - v.bed).max(0.0) };
                    let hs_l = hl.max(sill);
                    let hs_v = hv.max(sill);
                    let head = hs_l - hs_v;
                    let mut q = v.q;
                    let flow_d = (if hl >= hv { hl } else { hv } - sill).clamp(0.0, up.max(0.0)).min(HC);
                    if flow_d <= FILM {
                        q = 0.0;
                    } else {
                        q += dt * G * pg.s * flow_d / pg.s * head;
                        let fd = &FLUIDS[pg.kind[c] as usize];
                        let v = q.abs() / (pg.s * flow_d.max(0.02));
                        q *= (-dt * (SETTLE + fd.damp * 0.2 + FRIC * v / flow_d.max(0.02))).exp();
                    }
                    // out of the page at most a share of the column; in from the lake without limit
                    let mut tv = q * dt;
                    if tv > 0.0 {
                        tv = tv.min(pg.d[c] * a * 0.24);
                    }
                    pg.virt[side][k].q = tv / dt;
                    if tv > 0.0 {
                        pg.d[c] -= tv / a;
                    } else if tv < 0.0 {
                        if -tv / dt > INFLOW {
                            pg.fed = self.clock;
                        }
                        receive(pg, c, crate::fluids::fluid::WATER, -tv / a, ambient, ambient, &mut ev);
                    }
                    // by the depth it moves, as the page's own sleep test (a fixed 1e-5 m³ kept a crater lake's 4 m
                    // columns trading float noise with the lake awake for good, play-test 7)
                    if tv.abs() / a > SLEEP_EPS {
                        pg.ver = pg.ver.wrapping_add(1);
                        pg.still = 0;
                    }
                }
            }
        }
        for i in wake {
            self.pages[i].awake = true;
            self.pages[i].still = 0;
        }
        for (k, r) in spill {
            if !self.map.contains_key(&k) && !self.want.iter().any(|w| w.0 == k) {
                self.want.push((k, r));
            }
        }
        if let Some(e) = evs.first_mut() {
            e.freeze.append(&mut ev.freeze);
            e.boiled.append(&mut ev.boiled);
        } else {
            self.ev.boiled.append(&mut ev.boiled);
            self.freeze_q.append(&mut ev.freeze);
        }
    }
}

/// Column index of the `k`-th column along a page's `side` edge.
fn edge_col(n: usize, side: usize, k: usize) -> usize {
    match side {
        0 => n * k,
        1 => n - 1 + n * k,
        2 => k,
        _ => k + n * (n - 1),
    }
}

/// Beds, lake flags and every sill of a fresh or changed page (and its faces to absent neighbours).
fn geometry_of(world: &World, t: Option<&Terrain>, pg: &mut Page) {
    let n = pg.n;
    let s = pg.s;
    let (ox, oz) = pg.origin();
    let c = |v: f32| (v / VS).floor() as i32;
    let lo = [c(ox - PAGE_M), 0, c(oz - PAGE_M)];
    let hi = [c(ox + 2.0 * PAGE_M), c(pg.ref_y + 8.0), c(oz + 2.0 * PAGE_M)];
    // the surface may have come near the scan start: start higher
    let top = (0..n * n).filter(|&c| pg.d[c] > 0.0 && pg.bed[c] < WALL).map(|c| pg.level(c)).fold(f32::MIN, f32::max);
    let mut rect = pg.geom_rect.take();
    if top > pg.ref_y - 0.5 {
        pg.ref_y = top + 1.0;
        rect = None;
    }
    let [i0, j0, i1, j1] = rect.unwrap_or([0, 0, n - 1, n - 1]);
    let open = |x: f32, z: f32, bed: f32| t.and_then(|t| t.open_level(x, z)).filter(|l| bed < l - 0.02);
    // a few rows a task, every core; what they find goes into the page after, in order
    const ROWS: usize = 2;
    let bands = |a: usize, b: usize| (a..=b).step_by(ROWS).map(|j| (j, (j + ROWS - 1).min(b))).collect::<Vec<_>>();
    let mut beds: Vec<((usize, usize), Vec<(f32, bool, Option<f32>)>)> = bands(j0, j1).into_iter().map(|r| (r, Vec::new())).collect();
    {
        let pg = &*pg;
        crate::pool::par_each(&mut beds, |_, (r, out)| {
            let w = &mut Probe::new(world, t, lo, hi);
            for j in r.0..=r.1 {
                for i in i0..=i1 {
                    let (x, z) = pg.centre(i, j);
                    let c = i + n * j;
                    let (old, lvl) = (pg.bed[c], pg.level(c));
                    let mut bed = column_bed(w, x, z, s, pg.ref_y);
                    // something set over liquid (a crust, a slab fallen across it): the liquid stays under its lid
                    // while its bed is still where it was
                    if pg.d[c] > FILM && old < WALL && bed > lvl - VS {
                        // looked for from just above the old bed (the level may be up in the lid: a lake refills to
                        // its line)
                        let under = column_bed(w, x, z, s, old + VS * 0.5);
                        if under < WALL && (under - old).abs() < 0.3 {
                            bed = under;
                        }
                    }
                    let land = bed < WALL && t.is_some_and(|t| (t.height(x, z) - bed).abs() < 0.15 + s * 0.35);
                    out.push((bed, land, open(x, z, bed)));
                }
            }
        });
    }
    for ((ja, jb), out) in beds {
        let mut it = out.into_iter();
        for j in ja..=jb {
            for i in i0..=i1 {
                let (bed, land, l) = it.next().unwrap();
                let c = i + n * j;
                pg.bed[c] = bed;
                pg.land[c] = land;
                pg.lake[c] = l.is_some();
                pg.wl[c] = l.unwrap_or(0.0);
            }
        }
    }
    let half = s * 0.25;
    let st = sill_step(s);
    let (ia, ja) = (i0.saturating_sub(1), j0.saturating_sub(1));
    let mut sills: Vec<((usize, usize), Vec<(f32, f32)>)> = bands(ja, j1).into_iter().map(|r| (r, Vec::new())).collect();
    let mut virt: Vec<Vec<Virt>> = vec![Vec::new(); 4];
    {
        let pg = &*pg;
        crate::pool::par_each(&mut sills, |_, (r, out)| {
            let w = &mut Probe::new(world, t, lo, hi);
            for j in r.0..=r.1 {
                for i in ia..=i1 {
                    let c = i + n * j;
                    let a = pg.centre(i, j);
                    out.push((
                        if i + 1 < n { scan_sill(w, a, pg.centre(i + 1, j), pg.bed[c].max(pg.bed[c + 1]), half, st) } else { WALL },
                        if j + 1 < n { scan_sill(w, a, pg.centre(i, j + 1), pg.bed[c].max(pg.bed[c + n]), half, st) } else { WALL },
                    ));
                }
            }
        });
        crate::pool::par_each(&mut virt, |side, v| {
            let w = &mut Probe::new(world, t, lo, hi);
            let (dx, dz) = SIDES[side];
            for k in 0..n {
                let c = edge_col(n, side, k);
                let (i, j) = (c % n, c / n);
                if rect.is_some() && pg.virt[side].len() == n && !((i0..=i1).contains(&i) && (j0..=j1).contains(&j)) {
                    v.push(pg.virt[side][k]);
                    continue;
                }
                let a = pg.centre(i, j);
                let b = (a.0 + dx as f32 * s, a.1 + dz as f32 * s);
                let bed = column_bed(w, b.0, b.1, s, pg.ref_y);
                let l = open(b.0, b.1, bed);
                let sill = scan_sill(w, a, b, pg.bed[c].max(bed), half, st);
                let q = pg.virt[side].get(k).map_or(0.0, |o| o.q);
                v.push(Virt { bed, lake: l.is_some(), wl: l.unwrap_or(0.0), sill, q });
            }
        });
    }
    for ((ja, jb), out) in sills {
        let mut it = out.into_iter();
        for j in ja..=jb {
            for i in ia..=i1 {
                (pg.sx[i + n * j], pg.sz[i + n * j]) = it.next().unwrap();
            }
        }
    }
    for (side, v) in virt.into_iter().enumerate() {
        pg.virt[side] = v;
    }
    pg.geom = false;
    pg.gver = pg.gver.wrapping_add(1);
    pg.ver = pg.ver.wrapping_add(1);
}

/// Geometry again after the world changed under a page: beds move, so depths change so that every column keeps its
/// volume (a column whose bed rose past its surface pushes its liquid up; one that fell drains into the hole).
fn refresh_geometry(w: &World, t: Option<&Terrain>, pg: &mut Page) {
    let level: Vec<f32> = (0..pg.d.len()).map(|c| pg.level(c)).collect();
    let old_bed = pg.bed.clone();
    geometry_of(w, t, pg);
    for c in 0..pg.d.len() {
        if pg.bed[c] >= WALL && pg.d[c] > 0.0 {
            // the column was filled in: its liquid goes to the nearest open neighbour (or is lost if none)
            let n = pg.n;
            let (i, j) = (c % n, c / n);
            let nb = [(i.wrapping_sub(1), j), (i + 1, j), (i, j.wrapping_sub(1)), (i, j + 1)]
                .into_iter()
                .filter(|&(a, b)| a < n && b < n)
                .map(|(a, b)| a + n * b)
                .find(|&k| pg.bed[k] < WALL);
            if let Some(k) = nb {
                pg.d[k] += pg.d[c];
            }
            pg.d[c] = 0.0;
        }
        let _ = (level[c], old_bed[c]);
    }
}

/// Fill a page at a new level from the old one: volume and heat per area kept, the kind of the most liquid.
fn resample(old: &Page, pg: &mut Page, ambient: f32) {
    let (on, nn) = (old.n, pg.n);
    let (oa, na) = (old.s * old.s, pg.s * pg.s);
    let mut vol = vec![0.0f32; nn * nn];
    let mut heat = vec![0.0f32; nn * nn];
    let mut kv: Vec<[(u8, f32); 2]> = vec![[(0, 0.0); 2]; nn * nn];
    if on > nn {
        // finer to coarser: sum the volumes of each block
        let r = on / nn;
        for c in 0..on * on {
            let (i, j) = (c % on / r, c / on / r);
            let k = i + nn * j;
            let v = old.d[c] * oa;
            vol[k] += v;
            heat[k] += v * old.e[c];
            if kv[k][0].0 == old.kind[c] || kv[k][0].1 == 0.0 {
                kv[k][0] = (old.kind[c], kv[k][0].1 + v);
            } else if kv[k][1].0 == old.kind[c] || kv[k][1].1 == 0.0 {
                kv[k][1] = (old.kind[c], kv[k][1].1 + v);
            }
        }
        for k in 0..nn * nn {
            let kind = if kv[k][1].1 > kv[k][0].1 { kv[k][1].0 } else { kv[k][0].0 };
            pg.kind[k] = kind;
            pg.e[k] = if vol[k] > 0.0 { heat[k] / vol[k] } else { ambient };
            pg.d[k] = if pg.bed[k] < WALL { vol[k] / na } else { 0.0 };
        }
    } else {
        // coarser to finer: each coarse column's volume over its open fine columns, to one level
        let r = nn / on;
        for oc in 0..on * on {
            let (oi, oj) = (oc % on, oc / on);
            let v = old.d[oc] * oa;
            let cells: Vec<usize> = (0..r * r).map(|q| (oi * r + q % r) + nn * (oj * r + q / r)).filter(|&k| pg.bed[k] < WALL).collect();
            if cells.is_empty() || v <= 0.0 {
                continue;
            }
            // the level that holds v over these beds (bisection)
            let (mut lo, mut hi) = (cells.iter().map(|&k| pg.bed[k]).fold(f32::MAX, f32::min), 0.0f32);
            hi = hi.max(lo + v / (na * cells.len() as f32) + cells.iter().map(|&k| pg.bed[k]).fold(f32::MIN, f32::max) - lo + 0.01);
            hi = hi.max(lo);
            let held = |l: f32| cells.iter().map(|&k| (l - pg.bed[k]).max(0.0) * na).sum::<f32>();
            hi = if held(hi) < v { lo + v / na + 1.0 } else { hi };
            for _ in 0..30 {
                let m = 0.5 * (lo + hi);
                if held(m) < v {
                    lo = m;
                } else {
                    hi = m;
                }
            }
            for &k in &cells {
                pg.d[k] = (hi - pg.bed[k]).max(0.0);
                pg.e[k] = old.e[oc];
                pg.kind[k] = old.kind[oc];
            }
        }
    }
    pg.awake = true;
}

/// Sills of the faces between page `a` and its +x (`b` = 0) or +z (`b` = 1) neighbour `c`: as many faces as the finer
/// of the two has along the edge.
fn border_sills(world: &World, t: Option<&Terrain>, a: &Page, c: &Page, b: usize) -> Vec<f32> {
    let m = a.n.max(c.n);
    let (ox0, oz0) = a.origin();
    let cv = |v: f32| (v / VS).floor() as i32;
    let w = &mut Probe::new(world, t, [cv(ox0), 0, cv(oz0)], [cv(ox0 + 2.0 * PAGE_M), cv(a.ref_y.max(c.ref_y) + 8.0), cv(oz0 + 2.0 * PAGE_M)]);
    let mut out = Vec::with_capacity(m);
    let fine = PAGE_M / m as f32;
    for k in 0..m {
        let along = (k as f32 + 0.5) * fine;
        let (ka, kc) = ((along / a.s) as usize, (along / c.s) as usize);
        let (ca, cc) = (edge_col(a.n, if b == 0 { 1 } else { 3 }, ka.min(a.n - 1)), edge_col(c.n, if b == 0 { 0 } else { 2 }, kc.min(c.n - 1)));
        let (ox, oz) = a.origin();
        // the two centres, on the line through this face
        let (pa, pc) = if b == 0 {
            ((ox + PAGE_M - a.s * 0.5, oz + along), (ox + PAGE_M + c.s * 0.5, oz + along))
        } else {
            ((ox + along, oz + PAGE_M - a.s * 0.5), (ox + along, oz + PAGE_M + c.s * 0.5))
        };
        out.push(scan_sill(w, pa, pc, a.bed[ca].max(c.bed[cc]), fine * 0.25, sill_step(a.s.min(c.s))));
    }
    out
}

/// One face's flow update: `q` (m³/s, + = from 1 to 2), the two surfaces and depths, the sill, face width and centre
/// distance, the upstream kind's damping. Returns the new flow and the volume to move this step (capped to a share of
/// the upstream column: `cap1` / `cap2` = most that may leave each side).
#[inline]
#[allow(clippy::too_many_arguments)]
fn face(q: f32, h1: f32, d1: f32, h2: f32, d2: f32, sill: f32, wdt: f32, dist: f32, damp: [f32; 2], dt: f32, cap1: f32, cap2: f32) -> (f32, f32) {
    if sill >= WALL {
        return (0.0, 0.0);
    }
    let (hs1, hs2) = (h1.max(sill), h2.max(sill));
    let up_d = if hs1 >= hs2 { (h1 - sill).min(d1) } else { (h2 - sill).min(d2) };
    if up_d <= FILM {
        return (0.0, 0.0);
    }
    let flow_d = up_d.min(HC);
    let mut q = q + dt * G * wdt * flow_d / dist * (hs1 - hs2);
    let k = if q > 0.0 { damp[0] } else { damp[1] };
    let v = q.abs() / (wdt * flow_d.max(0.02));
    let over = if q * (hs1 - hs2) < 0.0 { OVERSHOOT } else { 0.0 };
    q *= (-dt * (k + over + FRIC * v / flow_d.max(0.02))).exp();
    let tv = (q * dt).clamp(-cap2, cap1);
    (tv / dt, tv)
}

/// A fluid's damping (1/s) in columns: its bulk damping and viscosity slow the flow (water ~0, lava strongly).
#[inline]
fn kind_damp(k: u8, e: f32) -> f32 {
    let fd = &FLUIDS[k as usize];
    let mut d = SETTLE + fd.damp * 0.2 + fd.visc * 2.0;
    if fd.melt.is_finite() {
        // thickening toward its setting point
        let t = col_temp(fd, e);
        d += fd.stiff * 0.2 * (1.0 - ((t - fd.melt) / 150.0).clamp(0.0, 1.0));
    }
    d
}

/// Does liquid `k` set at the world temperature (lava does, water in the warm does not)?
fn sets(k: u8, ambient: f32) -> bool {
    let fd = &FLUIDS[k as usize];
    fd.freeze != 0 && fd.melt.is_finite() && fd.melt > ambient
}

/// Liquid that stays liquid at the world temperature is at it.
fn rest_heat(pg: &mut Page, ambient: f32) {
    for c in 0..pg.d.len() {
        if pg.d[c] > 0.0 && !sets(pg.kind[c], ambient) {
            pg.e[c] = liquid_e(&FLUIDS[pg.kind[c] as usize], ambient);
        }
    }
}

/// Column `c`'s skin (`Page::sk`): set into a crust once it has given up its latent heat, boiled off once it has
/// taken its heat of boiling, otherwise mixed into the column a little. Nothing here knows the kinds: the column's
/// `FluidDef` row decides (water sets to ice, boils to steam; lava's skin sets to basalt).
fn skin(pg: &mut Page, c: usize, dt: f32, ev: &mut Events) {
    let fd = &FLUIDS[pg.kind[c] as usize];
    let d = pg.d[c];
    if d <= FILM || pg.bed[c] >= WALL {
        pg.sk[c] = 0.0;
        return;
    }
    let cap = fd.therm.cap.max(0.1);
    let layer = SKIN.min(d);
    let es = pg.e[c] + pg.sk[c] / (cap * layer);
    let (n, s) = (pg.n, pg.s);
    let (i, j) = (c % n, c / n);
    let boil_e = if fd.boil.is_finite() { liquid_e(fd, fd.boil) + fd.vap / cap } else { f32::INFINITY };
    if fd.freeze != 0 && fd.melt.is_finite() && es <= fd.melt {
        // a crust at the surface over the liquid still under it; cold past setting goes on into the next layer
        let (ox, oz) = pg.origin();
        let top = pg.level(c);
        ev.freeze.push(Freeze { x0: ox + i as f32 * s, z0: oz + j as f32 * s, s, top: [top; 4], mat: fd.freeze, bot: top - layer });
        pg.d[c] -= layer;
        pg.sk[c] = ((es - fd.melt) * cap * layer).max(-cap * SKIN * 400.0);
    } else if es >= boil_e {
        let (x, z) = pg.centre(i, j);
        ev.boiled.push((v3(x, pg.level(c), z), layer * s * s, pg.kind[c]));
        pg.d[c] -= layer;
        pg.sk[c] = ((es - boil_e) * cap * layer).min(cap * SKIN * 4000.0);
    } else {
        let m = pg.sk[c] * (SKIN_MIX * dt).min(1.0);
        pg.sk[c] -= m;
        pg.e[c] += m / (cap * d);
        if pg.sk[c].abs() < 0.01 {
            pg.e[c] += pg.sk[c] / (cap * d);
            pg.sk[c] = 0.0;
        }
    }
    pg.ver = pg.ver.wrapping_add(1);
}

/// Interior faces, heat, drying, setting and sleep of one page for `dt`.
fn interior(pg: &mut Page, dt: f32, ambient: f32, hot_sample: bool, ev: &mut Events) {
    let n = pg.n;
    let s = pg.s;
    let a = s * s;
    let cells = n * n;
    let d0: Vec<f32> = pg.d.clone();
    // a page of only shallow sheets soaks them away (not a lake's shore: its lake refills it for good)
    let sheets = d0.iter().all(|&d| d < SHEET_PAGE);
    let damp: Vec<f32> = (0..cells).map(|c| kind_damp(pg.kind[c], pg.e[c])).collect();
    let mut dv = vec![0.0f32; cells];
    // inflow per column: same kind (volume, heat) and other kind (kind, volume, heat)
    let mut inflow: Vec<(f32, f32, u8, f32, f32)> = vec![(0.0, 0.0, 255, 0.0, 0.0); cells];
    let share = 0.24;
    let mut maxmove = 0.0f32;
    let mut set: Vec<usize> = Vec::new();
    for c in 0..cells {
        pg.speed[c] *= 0.9;
    }
    for j in 0..n {
        for i in 0..n {
            let c = i + n * j;
            if pg.bed[c] >= WALL {
                continue;
            }
            for (nb, sill, ax) in [(if i + 1 < n { Some(c + 1) } else { None }, pg.sx[c], 0), (if j + 1 < n { Some(c + n) } else { None }, pg.sz[c], 1)] {
                let Some(o) = nb else { continue };
                if pg.bed[o] >= WALL {
                    continue;
                }
                if d0[c] <= FILM && d0[o] <= FILM {
                    if ax == 0 { pg.qx[c] = 0.0 } else { pg.qz[c] = 0.0 }
                    continue;
                }
                let q0 = if ax == 0 { pg.qx[c] } else { pg.qz[c] };
                let (q, tv) = face(q0, pg.bed[c] + d0[c], d0[c], pg.bed[o] + d0[o], d0[o], sill, s, s, [damp[c], damp[o]], dt, d0[c] * a * share, d0[o] * a * share);
                if ax == 0 {
                    pg.qx[c] = q;
                } else {
                    pg.qz[c] = q;
                }
                if tv == 0.0 {
                    continue;
                }
                let (from, to, v) = if tv > 0.0 { (c, o, tv) } else { (o, c, -tv) };
                dv[from] -= v;
                let sp = v / dt / (s * (d0[from].min(HC)).max(0.01));
                pg.speed[from] = pg.speed[from].max(sp);
                pg.speed[to] = pg.speed[to].max(sp);
                let inn = &mut inflow[to];
                if pg.kind[from] == pg.kind[to] || d0[to] <= FILM {
                    if d0[to] <= FILM && inn.0 == 0.0 && pg.kind[from] != pg.kind[to] {
                        // a dry column takes the kind of what runs in
                        pg.kind[to] = pg.kind[from];
                        pg.e[to] = pg.e[from];
                    }
                    if pg.kind[from] == pg.kind[to] {
                        inn.0 += v;
                        inn.1 += v * pg.e[from];
                    } else {
                        inn.2 = pg.kind[from];
                        inn.3 += v;
                        inn.4 += v * pg.e[from];
                    }
                } else {
                    inn.2 = pg.kind[from];
                    inn.3 += v;
                    inn.4 += v * pg.e[from];
                }
            }
        }
    }
    for c in 0..cells {
        if pg.bed[c] >= WALL {
            continue;
        }
        let old = pg.d[c];
        let vol = (old * a + dv[c]).max(0.0);
        let (iv, ih, ok, ov, oh) = inflow[c];
        let keep = vol;
        let tot = keep + iv;
        if iv > 0.0 && tot > 0.0 {
            pg.e[c] = (pg.e[c] * keep + ih) / tot;
        }
        pg.d[c] = tot / a;
        if ov > 0.0 && ok != 255 {
            receive(pg, c, ok, ov / a, oh / ov, ambient, ev);
        }
        // the skin: what touched the top sets it, boils it off, or mixes into the column
        if pg.sk[c] != 0.0 {
            skin(pg, c, dt, ev);
        }
        // heat: what lies hot loses heat from its top (radiation and air, at the game's heat pace)
        let fd = &FLUIDS[pg.kind[c] as usize];
        if pg.d[c] > FILM {
            let t = col_temp(fd, pg.e[c]);
            if (t - ambient).abs() > 1.0 {
                let tk = t + 273.15;
                let ta = ambient + 273.15;
                let flux = (SIGMA * fd.therm.emis * (tk.powi(4) - ta.powi(4)) + H_AIR * (t - ambient)) * THERM_SPEED;
                let de = flux * dt / (fd.therm.cap.max(0.1) * 1e6 * pg.d[c]);
                pg.e[c] = if t > ambient { (pg.e[c] - de).max(ambient) } else { (pg.e[c] - de).min(ambient) };
            }
            // set: it has given up its latent heat
            if fd.freeze != 0 && fd.melt.is_finite() && pg.e[c] <= fd.melt {
                set.push(c);
            } else if hot_sample && t > 400.0 && ev.hot_edges.len() < 6 {
                // hot liquid against something: a dry neighbour or a face it cannot pass
                let (i, j) = (c % n, c / n);
                let edge = i == 0 || j == 0 || i + 1 == n || j + 1 == n || [c.wrapping_sub(1), c + 1, c.wrapping_sub(n), c + n].iter().any(|&o| o < cells && pg.d[o] <= FILM);
                if edge {
                    let (x, z) = pg.centre(i, j);
                    ev.hot_edges.push(v3(x, pg.level(c), z));
                }
            }
        } else if pg.d[c] > 0.0 {
            // a film dries (soaks in, evaporates)
            pg.d[c] = (pg.d[c] - DRY_RATE * dt).max(0.0);
        }
        // (only a sheet that stopped: water still running down a crater's side soaked away before it got to the
        // bottom, so a crater filled with the particle gun stayed dry, 2026-12-18)
        if sheets && pg.kind[c] == crate::fluids::fluid::WATER && pg.d[c] > FILM && pg.d[c] < SHEET && pg.speed[c] < SOAK_STILL {
            pg.d[c] = (pg.d[c] - SOAK_RATE * dt).max(0.0);
        }
        // less the float noise of a deep column (a 25 m crater lake jittered by ~1e-5 m a step and never slept: 18
        // pages at ~7 ms a step for good, play-test 7)
        maxmove = maxmove.max((pg.d[c] - old).abs() - pg.d[c] * 4.0e-6);
    }
    // (all of them by the surface they had together: one gone first, the next tapered down to its empty bed and most of a
    // lava pool was lost as it set)
    for &c in &set {
        let (i, j) = (c % n, c / n);
        let (ox, oz) = pg.origin();
        ev.freeze.push(Freeze { x0: ox + i as f32 * s, z0: oz + j as f32 * s, s, top: pg.set_corners(c), mat: FLUIDS[pg.kind[c] as usize].freeze, bot: f32::MIN });
    }
    for &c in &set {
        maxmove = maxmove.max(pg.d[c]);
        // (its ground is that high from now on: what sets beside it next does not taper down to the old bed)
        pg.bed[c] = pg.level(c);
        pg.d[c] = 0.0;
    }
    if maxmove > SLEEP_EPS * 0.5 {
        pg.ver = pg.ver.wrapping_add(1);
    }
    if maxmove < SLEEP_EPS {
        pg.still = pg.still.saturating_add(1);
        if pg.still > SLEEP_STEPS && !pg.sk.iter().any(|&k| k != 0.0) && !pg.d.iter().enumerate().any(|(c, &d)| d > FILM && (col_temp(&FLUIDS[pg.kind[c] as usize], pg.e[c]) > ambient + 30.0 || d < SHEET && pg.kind[c] == crate::fluids::fluid::WATER && pg.d.iter().all(|&e| e < SHEET_PAGE))) {
            pg.awake = false;
            pg.settled = true;
            pg.qx.iter_mut().for_each(|q| *q = 0.0);
            pg.qz.iter_mut().for_each(|q| *q = 0.0);
            pg.speed.iter_mut().for_each(|q| *q = 0.0);
            pg.ver = pg.ver.wrapping_add(1);
        }
    } else {
        pg.still = 0;
        pg.settled = false;
    }
}

/// Faces between page `a` and its +x (`b` = 0) / +z (`b` = 1) neighbour `c`. Returns whether anything moved.
fn border_faces(a: &mut Page, c: &mut Page, b: usize, dt: f32, ambient: f32, ev: &mut Events) -> bool {
    let m = a.bs[b].len();
    if a.bq[b].len() != m {
        a.bq[b] = vec![0.0; m];
    }
    let fine = PAGE_M / m as f32;
    let (aa, ca) = (a.s * a.s, c.s * c.s);
    let mut moved = false;
    for k in 0..m {
        let along = (k as f32 + 0.5) * fine;
        let ia = edge_col(a.n, if b == 0 { 1 } else { 3 }, ((along / a.s) as usize).min(a.n - 1));
        let ic = edge_col(c.n, if b == 0 { 0 } else { 2 }, ((along / c.s) as usize).min(c.n - 1));
        if a.bed[ia] >= WALL || c.bed[ic] >= WALL {
            a.bq[b][k] = 0.0;
            continue;
        }
        let (da, dc) = (a.d[ia], c.d[ic]);
        if da <= FILM && dc <= FILM {
            a.bq[b][k] = 0.0;
            continue;
        }
        // a face is a share of each column's side: cap by its share of the column's perimeter
        let (capa, capc) = (da * aa * 0.24 * fine / a.s, dc * ca * 0.24 * fine / c.s);
        let dist = (a.s + c.s) * 0.5;
        let (q, tv) = face(a.bq[b][k], a.level(ia), da, c.level(ic), dc, a.bs[b][k], fine, dist, [kind_damp(a.kind[ia], a.e[ia]), kind_damp(c.kind[ic], c.e[ic])], dt, capa, capc);
        a.bq[b][k] = q;
        if tv == 0.0 {
            continue;
        }
        moved |= tv.abs() > 1e-5;
        if tv > 0.0 {
            a.d[ia] -= tv / aa;
            let (k2, e2) = (a.kind[ia], a.e[ia]);
            receive(c, ic, k2, tv / ca, e2, ambient, ev);
        } else {
            c.d[ic] += tv / ca;
            let (k2, e2) = (c.kind[ic], c.e[ic]);
            receive(a, ia, k2, -tv / aa, e2, ambient, ev);
        }
    }
    if moved {
        a.ver = a.ver.wrapping_add(1);
        c.ver = c.ver.wrapping_add(1);
        a.still = 0;
        c.still = 0;
    }
    moved
}

/// Column `c` of `pg` takes `dd` m of depth of fluid `kind` with heat content `e`. Two kinds meeting: the mixed
/// temperature is found from both heat capacities; the smaller share boils off if that is past its boiling point,
/// sets if it is under its setting point, and otherwise joins the larger share (which may in turn set later).
fn receive(pg: &mut Page, c: usize, kind: u8, dd: f32, e: f32, ambient: f32, ev: &mut Events) {
    if dd <= 0.0 {
        return;
    }
    let d = pg.d[c];
    if d <= FILM * 0.5 || pg.kind[c] == kind {
        if d <= FILM * 0.5 {
            pg.kind[c] = kind;
            pg.e[c] = e;
        } else {
            pg.e[c] = (pg.e[c] * d + e * dd) / (d + dd);
        }
        pg.d[c] = d + dd;
        return;
    }
    let (fa, fb) = (&FLUIDS[pg.kind[c] as usize], &FLUIDS[kind as usize]);
    let (ta, tb) = (col_temp(fa, pg.e[c]), col_temp(fb, e));
    let (ca, cb) = (fa.therm.cap * d, fb.therm.cap * dd);
    let tm = (ta * ca + tb * cb) / (ca + cb).max(1e-6);
    // the larger share keeps the column
    let (big_k, big_d, small_k, small_d, small_f, big_f) = if d >= dd { (pg.kind[c], d, kind, dd, fb, fa) } else { (kind, dd, pg.kind[c], d, fa, fb) };
    let (n, s) = (pg.n, pg.s);
    let (i, j) = (c % n, c / n);
    let (x, z) = pg.centre(i, j);
    let mut tb2 = tm;
    let mut keep_d = big_d;
    if small_f.boil.is_finite() && tm >= small_f.boil {
        // the small share boils off, taking its heat of boiling from the rest
        let need = small_f.vap * small_d;
        tb2 = tm - need / (big_f.therm.cap * big_d).max(1e-6);
        ev.boiled.push((v3(x, pg.bed[c] + big_d, z), small_d * s * s, small_k));
    } else if small_f.freeze != 0 && small_f.melt.is_finite() && tm < small_f.melt {
        // the small share sets at the bottom
        ev.freeze.push(Freeze { x0: pg.origin().0 + i as f32 * s, z0: pg.origin().1 + j as f32 * s, s, top: [pg.bed[c] + small_d; 4], mat: small_f.freeze, bot: f32::MIN });
    } else {
        keep_d += small_d;
    }
    let _ = ambient;
    pg.kind[c] = big_k;
    pg.d[c] = keep_d;
    pg.e[c] = liquid_e(big_f, tb2);
}

/// Volume (m³) one fluid particle stands for (a 5 cm lattice cell).
pub const PARTICLE_M3: f32 = VS * VS * VS;
/// Particles looked at per step for joining columns (round robin over the pool).
const ABSORB_SCAN: usize = 1500;
/// Particles joining the columns in one tick, at most.
const ABSORB_PER_TICK: usize = 250;
/// A resting particle this far (m) from the player joins the columns once the pool is a quarter full (big worlds).
const ABSORB_FAR_M: f32 = 15.0;
/// Past this many particles (a crowd: a body of water, not a jet), resting ones farther than `ABSORB_NEAR_M` join too.
const ABSORB_CROWD: usize = 1500;
const ABSORB_NEAR_M: f32 = 1.5;

impl crate::game::Game {
    /// Water and lava columns: take the world's edits, let particles join, step, then do what the step asked for
    /// (set liquid into voxels, light fires at hot edges, steam, falls).
    /// People standing in hot liquid columns burn by the same rule as hot particles (`settle_fluids`): past 70 °C,
    /// heat (t − 40)/125 a second into the tissue at the surface line, up to that much.
    fn col_burns(&mut self, dt: f32) {
        let mut burns: Vec<(usize, V3, f32, f32)> = Vec::new();
        for (ci, c) in self.chars.iter().enumerate() {
            let m = c.center();
            let Some((level, bed, k, e)) = self.cols.surface(m.x, m.z) else { continue };
            if bed == f32::MIN || m.y - 1.0 > level {
                continue;
            }
            let t = col_temp(&FLUIDS[k as usize], e);
            if t > 70.0 {
                let hu = (t - 40.0) / 125.0;
                let y = level.min(m.y + 0.8) - 0.05;
                burns.push((ci, v3(m.x, y, m.z), hu * dt * 2.0, hu));
            }
        }
        for (ci, p, add, max) in burns {
            self.heat_char(ci, p, 0.25, add, max);
        }
    }

    pub(crate) fn update_cols(&mut self, dt: f32) {
        // (before anything makes a page: a page's column size follows the distance to the player, and a stale focus
        // from when the columns went idle made the first pour's pages 16 m columns, its water a film that dried in
        // seconds: the particle-gun crater that stayed dry, play-test 2026-12-18)
        self.cols.focus = self.pl.p;
        let edits = self.world.take_col_edits();
        self.cols.edits(&edits);
        self.fluids_in_cols(dt);
        self.absorb_particles();
        self.entries(dt);
        if self.cols.idle() {
            // (the craters fill whether or not anything runs on the land)
            self.cols.pool_step(dt);
            self.fall_spray(dt);
            self.cols.stats.ms = 0.0;
            return;
        }
        self.cols.ambient = self.water.ambient;
        self.cols.step(&self.world, dt);
        self.apply_freezes();
        let ev = std::mem::take(&mut self.cols.ev);
        for p in ev.hot_edges.iter().take(4) {
            self.ignite_area(*p - v3(0.0, 0.05, 0.0), 0.35);
        }
        for &(p, vol, k) in ev.boiled.iter().take(6) {
            let _ = k;
            let n = ((vol * 40.0) as usize).clamp(1, 6);
            self.fx_smoke(p + v3(0.0, 0.1, 0.0), n, 0.4, crate::fluids::SmokeKind::Steam);
        }
        self.col_burns(dt);
        self.cols.find_falls(dt);
        self.fall_spray(dt);
    }

    /// What a fall throws up where it lands: drops leaping off the surface or the ground, and mist that hangs about it,
    /// by how much comes down and how far it fell. Drawn only.
    fn fall_spray(&mut self, dt: f32) {
        /// Puffs a second per m³/s landing, and most made a tick (all falls together).
        const MIST: f32 = 3.5;
        const PER_TICK: usize = 5;
        let me = self.pl.p;
        self.crater_mist(dt);
        if self.cols.falls.is_empty() {
            return;
        }
        let mut left = PER_TICK;
        let falls: Vec<Fall> = self.cols.falls.values().filter(|f| v3(f.a[0], f.foot, f.a[1]).dist_sq(me) < 120.0 * 120.0).copied().collect();
        let skip = (self.fx.erng.f() * falls.len() as f32) as usize;
        for f in falls.iter().cycle().skip(skip).take(falls.len()) {
            if left == 0 {
                break;
            }
            let r = &mut self.fx.erng;
            let w = (f.b[0] - f.a[0]).hypot(f.b[1] - f.a[1]);
            let h = (f.top - f.foot).max(0.0);
            let rate = (f.q * w * MIST * (h / 4.0).sqrt().min(2.0) + 0.8).min(12.0);
            if r.f() > rate * dt {
                continue;
            }
            left -= 1;
            let u = r.f();
            let out = f.reach(1.0);
            let at = v3(f.a[0] + (f.b[0] - f.a[0]) * u + f.dir[0] * out, f.foot + 0.1, f.a[1] + (f.b[1] - f.a[1]) * u + f.dir[1] * out);
            if FLUIDS[f.kind as usize].look.emit > 0.0 {
                self.fx.sparks(at, 2, 0xff6a20, 1.5, V3::Y);
                continue;
            }
            let up = (2.0 * G * h).sqrt().min(14.0) * 0.16;
            let (sx, sz) = (r.r(0.8), r.r(0.8));
            let big = (0.5 + f.q.sqrt() * 0.8 + h * 0.03).min(1.8);
            self.add_puff_r(crate::rocket::puff::MIST, at, v3(sx + f.dir[0] * 0.8, up * 0.8, sz + f.dir[1] * 0.8), big);
            self.fx.spray(at, 3, up + 0.8, 0.3);
        }
    }

    /// Mist and drops where the lake pours into the craters near the player: along the foot of the fall, more with more
    /// water coming over the lip there. Drawn only.
    fn crater_mist(&mut self, dt: f32) {
        use crate::terrain::Pool;
        /// Puffs a second round one crater at most, and how far off it is still made (m, to the lip).
        const RATE: f32 = 90.0;
        const FAR: f32 = 260.0;
        let Some(t) = self.cols.terrain.clone().filter(|t| t.pool_version() != 0) else { return };
        let (me, wy) = (self.pl.p, t.d.water_y);
        for p in t.pools() {
            let d = ((p.x - me.x).hypot(p.z - me.z) - p.r).max(0.0);
            if p.feed <= 0.0 || p.level > wy - 0.3 || d > FAR {
                continue;
            }
            let n = RATE * (p.r / 40.0).clamp(0.3, 1.0) * dt * (1.0 - d / FAR);
            let n = n as usize + (self.fx.erng.f() < n.fract()) as usize;
            for _ in 0..n {
                let a = self.fx.erng.f() * std::f32::consts::TAU;
                let (s, c) = a.sin_cos();
                let (lip, h) = p.lip_at(c, s);
                let q = (p.x + c * lip * 1.06, p.z + s * lip * 1.06);
                let head = wy - h.max(p.level);
                if head < 0.1 || Pool::over(std::slice::from_ref(&p), q.0, q.1).is_some() || !t.natural_lake(q.0, q.1) {
                    continue;
                }
                let fall = (wy - p.level).max(0.0);
                let u = self.fx.erng.f();
                // most at the foot, some torn off on the way down
                let foot = p.r_at(p.level).min(lip * 0.97);
                let r = if u < 0.7 { foot - self.fx.erng.f() * 2.5 } else { foot + (lip - foot) * self.fx.erng.f() };
                let at = (p.x + c * r, p.z + s * r);
                let y = t.height(at.0, at.1).max(p.level) + 0.3;
                let e = &mut self.fx.erng;
                let size = (0.9 + head.sqrt() * 0.9 + fall * 0.03).min(4.5) * (0.7 + 0.6 * e.f());
                let v = v3(-c * (1.0 + e.f() * 2.0) + e.r(0.6), 0.8 + e.f() * (1.0 + fall * 0.06), -s * (1.0 + e.f() * 2.0) + e.r(0.6));
                self.add_puff_r(crate::rocket::puff::MIST, v3(at.0, y, at.1), v, size);
                if u < 0.25 {
                    self.fx.spray(v3(at.0, y, at.1), 4, 2.0 + fall.sqrt() * 0.4, 0.6);
                }
            }
        }
    }

    /// A thing entering column or open liquid at `p`: a ring on the surface and a little white spray, drawn only
    /// (nothing is simulated, so a pour or a thrown crate costs nothing). Entries close to a fresh ring join it (a
    /// stream of particles is one ring, not hundreds). `r` is the thing's radius (m), `v` how fast it went in (m/s).
    pub(crate) fn plop(&mut self, p: V3, r: f32, v: f32) {
        let Some((l, b, _, _)) = self.cols.surface(p.x, p.z) else { return };
        if l - b < 0.05 {
            return;
        }
        let now = self.now;
        let rp = &mut self.cols.ripples;
        let join = r.max(0.6);
        if rp.iter().any(|q| now - q[2] < 0.35 && (q[0] - p.x).hypot(q[1] - p.z) < join + q[3]) {
            return;
        }
        rp.retain(|q| now - q[2] < RIPPLE_S);
        if rp.len() >= RIPPLES {
            rp.remove(0);
        }
        rp.push([p.x, p.z, now, r.clamp(0.25, 3.0)]);
        let k = (v / 6.0).clamp(0.2, 1.5) * r.clamp(0.2, 2.0).sqrt();
        self.fx.spray(v3(p.x, l + 0.03, p.z), (40.0 * k) as usize + 4, 1.5 + 3.0 * k, r.clamp(0.15, 2.0));
    }

    /// Bodies and the player going in: a falling thing whose middle crossed a liquid surface this step `plop`s.
    fn entries(&mut self, dt: f32) {
        if self.cols.pages.is_empty() && self.outskirts.is_none() {
            return;
        }
        let mut hits: Vec<(V3, f32, f32)> = Vec::new();
        for b in self.bodies.iter() {
            if b.v.y > -1.5 {
                continue;
            }
            let Some((l, ..)) = self.cols.surface(b.pos.x, b.pos.z) else { continue };
            let (now_y, was_y) = (b.pos.y, b.pos.y - b.v.y * dt);
            if now_y <= l && was_y > l {
                hits.push((v3(b.pos.x, l, b.pos.z), b.rad.min(3.0), -b.v.y));
            }
        }
        let (p, v) = (self.pl.p, self.pl.v);
        if v.y < -2.0 {
            if let Some((l, ..)) = self.cols.surface(p.x, p.z) {
                if p.y <= l && p.y - v.y * dt > l {
                    hits.push((v3(p.x, l, p.z), 0.5, -v.y));
                }
            }
        }
        for (p, r, v) in hits {
            self.plop(p, r, v);
        }
    }

    /// A blast or impact at `p` (radius `r` m) on column or open liquid throws some of it up as particles: a crown
    /// out of the middle, spray from the ring, each part by how close to the centre it was; they fall back in and join
    /// the columns again (`absorb_particles`). The volume comes out of the columns, so nothing is made from nothing.
    pub(crate) fn splash_cols(&mut self, p: V3, r: f32) {
        /// Splash particles per blast at most, and the most liquid (m³) one particle stands for.
        const MAX_N: usize = 40;
        const MAX_MASS: f32 = 20.0;
        /// Splash particles in flight at most over all blasts (a meteor shower on a lake: 100 blasts in 12 s). Most of
        /// the look is the drawn spray and ring (`Fx::spray`, `ripples`), not simulated water.
        const IN_FLIGHT: usize = 250;
        if self.cols.pages.is_empty() && self.outskirts.is_none() || !self.detail_on(crate::detail::PARTICLES) {
            return;
        }
        let room = (crate::fluids::WMAX - crate::fluids::GRAIN_RESERVE).saturating_sub(self.water.n).min(IN_FLIGHT.saturating_sub(self.water.n));
        let n = ((MAX_N as f32 * (r / 3.0).clamp(0.25, 1.0)) as usize).min(room);
        let reach = r * 1.6;
        let mut made = 0;
        for _ in 0..n * 2 {
            if made >= n {
                break;
            }
            let rng = &mut self.fx.rng;
            let (a, q) = (rng.f() * std::f32::consts::TAU, rng.f().sqrt());
            let (x, z) = (p.x + a.cos() * q * reach, p.z + a.sin() * q * reach);
            let Some((l, b, k, e)) = self.cols.surface(x, z) else { continue };
            if l - b < 0.03 || (p.y - l).abs() > r + 0.5 {
                continue;
            }
            // the world may already be there (a stale bed, a crater rim thrown up): no splash out of the ground
            let sp = v3(x, l + 0.02, z);
            let (cx, cy, cz) = sp.cell();
            if self.world.fsolid(cx, cy, cz) {
                continue;
            }
            let near = 1.0 - q;
            let mass = 1.0 + (MAX_MASS - 1.0) * near;
            if self.cols.take(x, z, PARTICLE_M3 * mass) < PARTICLE_M3 * 0.5 {
                continue;
            }
            let rng = &mut self.fx.rng;
            let push = (r / 3.0).sqrt().min(2.0);
            let up = (2.0 + 9.0 * near * near + rng.f() * 2.0) * push;
            let out = (1.5 + 5.0 * q * (1.0 - q) * 4.0 * 0.5 + rng.f()) * push;
            let i = self.water.n;
            self.water.add_kind(sp, v3(a.cos() * out, up, a.sin() * out), k, V3::ZERO);
            if self.water.n > i {
                self.water.mass[i] = mass;
                self.water.temp[i] = e;
                made += 1;
            }
        }
        if made > 0 {
            self.cols.stats.splashed += made as usize;
        }
    }

    /// The look of a blast reaching `r` m at `p` in or over water: ring and plume. Asked before the blast digs its
    /// crater (the water is gone from there after). Returns how much of the blast the water took (0..1).
    pub(crate) fn splash_look(&mut self, p: V3, r: f32) -> f32 {
        let mut wet = 0.0;
        // the look, by how much of the blast the water feels: what goes off over it only as far as it reaches down, what
        // goes off under it less and less with depth
        if let Some((l, b, _, _)) = self.cols.surface(p.x, p.z) {
            let a = p.y - l;
            let k = if a > 0.0 { 1.0 - a / (r + 0.5) } else { (-(a / (r * 2.5)).powi(2)).exp() };
            if l - b > 0.03 && k > 0.08 {
                let now = self.now;
                let rp = &mut self.cols.ripples;
                rp.retain(|q| now - q[2] < RIPPLE_S);
                if rp.len() >= RIPPLES {
                    rp.remove(0);
                }
                rp.push([p.x, p.z, now, r]);
                // (a puddle has little to throw)
                wet = ((l - b) / (r * 0.4)).min(1.0).sqrt() * k.sqrt();
                let r = r * wet;
                self.plume(v3(p.x, l, p.z), r);
            }
        }
        wet
    }

    /// Water thrown up by a blast of radius `r` m under or on the surface at `p`: a column shot straight up, highest in
    /// the middle, a crown leaning out round it, drops, and mist left hanging as it falls back. Its height grows with
    /// the blast (`PLUME_H` radii). Drawn only.
    pub(crate) fn plume(&mut self, p: V3, r: f32) {
        use crate::rocket::puff;
        /// Height of the column in blast radii, and its limit (m).
        const PLUME_H: f32 = 4.6;
        const PLUME_MAX: f32 = 90.0;
        let h = (r * PLUME_H).min(PLUME_MAX);
        // (its own drag takes some of it: a little faster than a bare throw to that height)
        let v = (2.0 * G * h).sqrt() * 1.15;
        let size = (r * 0.5).clamp(0.5, 14.0);
        let n = (26.0 + r * 10.0).min(110.0) as usize;
        for i in 0..n {
            let e = &mut self.fx.erng;
            let (a, q, u) = (e.f() * std::f32::consts::TAU, e.f().sqrt(), e.f());
            let (pos, vel, s) = if i * 3 < n * 2 {
                // the column: narrow, some of it slower, so it stands as a pillar and not a ball
                let k = 0.25 + 0.75 * u;
                (r * 0.3 * q, v3(a.cos() * v * 0.07 * q, v * k * (1.0 - 0.35 * q), a.sin() * v * 0.07 * q), size * (0.55 + 0.5 * (1.0 - k)))
            } else {
                // the crown
                let k = 0.6 + 0.4 * u;
                (r * 0.55, v3(a.cos() * v * 0.38 * k, v * 0.5 * k, a.sin() * v * 0.38 * k), size * 0.6)
            };
            let at = p + v3(a.cos() * pos, 0.1, a.sin() * pos);
            self.add_puff_r(puff::SPRAY, at, vel, s);
            if i % 4 == 0 {
                self.add_puff_r(puff::MIST, at, vel * 0.35, s * 1.3);
            }
        }
        let k = (r / 3.0).clamp(0.3, 4.0);
        self.fx.spray(p + v3(0.0, 0.05, 0.0), (160.0 * k) as usize, v * 0.95, r * 0.5);
        self.fx.at_reach(p, 3.0, |fx| {
            fx.noise(0.9, crate::fx::Filter::Low, 700.0, (0.35 * k).min(0.9));
            fx.noise(1.6, crate::fx::Filter::Band, 1800.0, (0.18 * k).min(0.5));
        });
    }

    /// Particles of another kind inside column or open water: lift by the liquid's density over theirs (Archimedes;
    /// gravity is the particle step's), the liquid's drag (globules drift down or up slowly), and heat traded with the
    /// liquid: hot ones quench (steam, hiss) and set where they come to rest, cold ones warm, melt or boil off, by
    /// their own fluid rules. The heat a drop takes or gives goes into the column's skin (`Columns::heat`): a
    /// nitrogen jet freezes a crust on a lake, lava poured in boils its top off. A drop whose `spent` kind is the
    /// liquid's (acid in water) thins into it and then joins it.
    fn fluids_in_cols(&mut self, dt: f32) {
        /// Drag (1/s) of the liquid around a drop, and how fast its heat follows the liquid's (1/s).
        const DRAG: f32 = 3.0;
        const HEAT: f32 = 5.0;
        /// Strength (1/s) a drop loses in the liquid it is spent into.
        const DILUTE: f32 = 0.4;
        let n = self.water.n;
        if n == 0 || self.cols.pages.is_empty() && self.outskirts.is_none() {
            return;
        }
        let drag = (-DRAG * dt).exp();
        for i in 0..n {
            let k = self.water.kind[i];
            let p = self.water.p[i];
            let Some((l, b, ck, ce)) = self.cols.surface(p.x, p.z) else { continue };
            if ck == k || p.y >= l || p.y < b - 0.2 {
                continue;
            }
            let (fd, fc) = (&FLUIDS[k as usize], &FLUIDS[ck as usize]);
            let mut v = self.water.v[i] * drag;
            v.y += 9.81 * (fc.dens / fd.dens.max(1.0)).min(6.0) * dt;
            // a floater rests at the surface instead of jumping out of it
            if fc.dens > fd.dens && p.y > l - 0.04 {
                v.y = v.y.min(0.0);
            }
            self.water.v[i] = v;
            if fd.spent == ck {
                self.water.conc[i] -= DILUTE * dt;
                if self.water.conc[i] <= 0.05 {
                    self.water.kind[i] = ck;
                    self.water.conc[i] = 1.0;
                }
            }
            let (tc, tp) = (col_temp(fc, ce), self.water.temp_of(i));
            if (tc - tp).abs() > 0.5 {
                if tp > fc.boil && self.water.quench.len() < 48 && (i + self.tick as usize) % 7 == 0 {
                    self.water.quench.push(v3(p.x, l + 0.05, p.z));
                    self.cols.stats.quenched += 1;
                }
                let dtemp = (tc - tp) * (HEAT * dt).min(1.0);
                self.water.temp[i] += dtemp;
                // what the drop took, the liquid gave (heat content is in °C of the drop's own heat capacity)
                let mj = fd.therm.cap * PARTICLE_M3 * self.water.mass[i] * dtemp;
                self.cols.heat(&self.world, p, -mj);
            }
        }
    }

    /// Particles join the columns: ones that fall into column or open water deeper than a hand, and, in a big world,
    /// ones resting away from the player (nearer once the pool is a quarter full) (so a flood never fills the pool and the
    /// particle gun always has room). Small pours near the player stay particles.
    fn absorb_particles(&mut self) {
        let n = self.water.n;
        if n == 0 {
            return;
        }
        let big = self.outskirts.is_some();
        if self.cols.pages.is_empty() && !big {
            return;
        }
        let pressure = big && n > crate::fluids::WMAX / 4;
        // a crowd of particles is a body of water: settled ones join the columns right beside the player too
        // (2026-12-17: moving water stays particles, still water is the cheap sheet; 10k poured particles cost ~12 ms)
        let crowd = big && n > ABSORB_CROWD;
        let me = self.pl.p;
        let start = self.water.scan2 % n.max(1);
        let mut i = start;
        let mut looked = 0;
        let mut taken: Vec<usize> = Vec::new();
        while looked < ABSORB_SCAN.min(n) {
            let k = self.water.kind[i];
            if col_ok(k) {
                let p = self.water.p[i];
                let surf = self.cols.surface(p.x, p.z);
                // another kind in the liquid (honey, lava, snow, nitrogen in a lake) stays a particle: `fluids_in_cols`
                // floats or sinks it and trades its heat; joining would lay it as a column-sized slab or lose it
                if surf.is_some_and(|(l, b, ck, _)| ck != k && p.y < l && p.y > b - 0.2) {
                    i = (i + 1) % n;
                    looked += 1;
                    continue;
                }
                let into = surf.is_some_and(|(l, b, _, _)| p.y < l - 0.03 && p.y > b - 0.2 && l - b.max(p.y - 1.0) > 0.12);
                // resting particles past arm's length always join in a big world (a few hundred left round a crater stayed
                // particles for good while the pool was under a quarter full); under pressure the near ones go too
                let far = if crowd { ABSORB_NEAR_M } else if pressure { ABSORB_FAR_M * 0.5 } else { ABSORB_FAR_M };
                // in a crowd, water spreading over the ground (slow, not falling) is a flood the columns carry with its
                // flow and foam; only falling or fast water stays particles (round 8: 10k poured particles kept
                // solving at ~7 ms while they crept outward)
                let v = self.water.v[i];
                let calm = if crowd { v.len_sq() < 2.25 && v.y.abs() < 0.6 } else { v.len_sq() < 0.04 };
                let rest = big && calm && p.dist_sq(me) > far * far;
                if into || rest {
                    taken.push(i);
                    // a bounded handover a tick (each joins the column grid: a whole flood at once was a 17 ms step)
                    if taken.len() >= ABSORB_PER_TICK {
                        i = (i + 1) % n;
                        break;
                    }
                }
            }
            i = (i + 1) % n;
            looked += 1;
        }
        self.water.scan2 = i;
        if taken.is_empty() {
            return;
        }
        taken.sort_unstable_by(|a, b| b.cmp(a));
        taken.dedup();
        // a pour landing in liquid shows where it goes in (rings and spray, drawn only; near rings join, see `plop`)
        let plops: Vec<(V3, f32)> = taken.iter().filter(|&&i| self.water.v[i].y < -1.5 && self.water.p[i].dist_sq(me) < 120.0 * 120.0).map(|&i| (self.water.p[i], -self.water.v[i].y)).take(8).collect();
        for (p, v) in plops {
            self.plop(p, 0.35, v);
        }
        for i in taken {
            let (p, k, e, m) = (self.water.p[i], self.water.kind[i], self.water.temp[i], self.water.mass[i]);
            self.cols.add(&self.world, p, PARTICLE_M3 * m, k, Some(e));
            self.water.del_keep_prev(i);
        }
    }

    /// Write set liquid into the world (basalt where lava stopped), within a cell budget per step.
    fn apply_freezes(&mut self) {
        let mut budget = FREEZE_CELLS_PER_STEP;
        while budget > 0 {
            let Some(f) = self.cols.freeze_q.first().copied() else { break };
            let (x0, z0) = ((f.x0 / VS).round() as i32, (f.z0 / VS).round() as i32);
            // (ice in the warm is on the heat list, so it thaws: `ENDS[HEAT]`)
            let mt = crate::material::material(f.mat);
            let thaws = mt.melts() && mt.melt < self.ambient && self.outskirts.is_some() && self.detail_on(crate::detail::HEAT);
            let side = ((f.s / VS).round() as i32).max(1);
            if side > FREEZE_SIDE {
                let (h, t) = (f.s * 0.5, f.top);
                let mid = |a: usize, b: usize| (t[a] + t[b]) * 0.5;
                let all = (mid(0, 2) + mid(1, 3)) * 0.5;
                let q = [
                    Freeze { s: h, top: [t[0], mid(0, 1), all, mid(0, 3)], ..f },
                    Freeze { z0: f.z0 + h, s: h, top: [mid(0, 1), t[1], mid(1, 2), all], ..f },
                    Freeze { x0: f.x0 + h, z0: f.z0 + h, s: h, top: [all, mid(1, 2), t[2], mid(2, 3)], ..f },
                    Freeze { x0: f.x0 + h, s: h, top: [mid(0, 3), all, mid(2, 3), t[3]], ..f },
                ];
                self.cols.freeze_q.splice(0..1, q);
                continue;
            }
            for z in z0..z0 + side {
                for x in x0..x0 + side {
                    // the surface over this cell, between the corner heights
                    let (u, v) = (((x - x0) as f32 + 0.5) / side as f32, ((z - z0) as f32 + 0.5) / side as f32);
                    let t = &f.top;
                    let top = (t[0] * (1.0 - v) + t[1] * v) * (1.0 - u) + (t[3] * (1.0 - v) + t[2] * v) * u;
                    let ytop = (top / VS).round() as i32;
                    if f.bot > f32::MIN {
                        // a crust: a band under the surface (a lid over the liquid left under it); under the crust
                        // already there, so ice thickens downward
                        let thick = (ytop - (f.bot / VS).round() as i32).max(1);
                        let mut y = ytop - 1;
                        while y > ytop - 60 && y > self.world.floor() && self.world.solid(x, y, z) {
                            y -= 1;
                        }
                        for yy in (y - thick + 1).max(self.world.floor())..=y {
                            if !self.world.solid(x, yy, z) {
                                self.world.set(x, yy, z, f.mat);
                                self.world.mark_dirty(x, yy, z);
                                if thaws {
                                    let k = crate::world::idx(x, yy, z);
                                    self.heat.insert(k, mt.melt - 1.0);
                                    self.heat_fed(crate::probe::cell_pos(k));
                                }
                                budget = budget.saturating_sub(1);
                                self.cols.stats.set_cells += 1;
                            }
                        }
                        continue;
                    }
                    // down from the surface to what it lies on (at most 3 m: a column's bed is its own)
                    let mut y = ytop;
                    while y > ytop - 60 && y >= self.world.floor() && !self.world.solid(x, y, z) {
                        y -= 1;
                    }
                    if y < self.world.floor() || !self.world.solid(x, y, z) {
                        continue;
                    }
                    // it fills up from what it lies on, so it is held up: no support check (the 31 ms spike)
                    for yy in y + 1..ytop.max(y + 1) {
                        self.world.set(x, yy, z, f.mat);
                        self.world.mark_dirty(x, yy, z);
                        budget = budget.saturating_sub(1);
                        self.cols.stats.set_cells += 1;
                    }
                }
            }
            self.cols.stats.set += 1;
            self.cols.freeze_q.remove(0);
        }
    }

    /// Liquid surface over local point `p` that `p` is in or above (columns and the generator's open water): None
    /// under a column's bed (a dry cellar under a flooded street is dry).
    pub fn col_level(&self, p: V3) -> Option<f32> {
        let (l, bed, _, _) = self.cols.surface(p.x, p.z)?;
        (p.y > bed - 0.5).then_some(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fluids::fluid;
    use crate::material::id;

    /// Walls `h` m high and 20 cm thick around the rectangle x0..x1, z0..z1 (m) on the bedrock floor (y = 0).
    fn pit(w: &mut World, x0: f32, z0: f32, x1: f32, z1: f32, h: f32) {
        let c = |v: f32| (v / VS).round() as i32;
        let (hy, t) = (c(h), 4);
        w.fill(c(x0) - t, 0, c(z0) - t, c(x1) + t, hy, c(z0), id::CONCRETE, None);
        w.fill(c(x0) - t, 0, c(z1), c(x1) + t, hy, c(z1) + t, id::CONCRETE, None);
        w.fill(c(x0) - t, 0, c(z0), c(x0), hy, c(z1), id::CONCRETE, None);
        w.fill(c(x1), 0, c(z0), c(x1) + t, hy, c(z1), id::CONCRETE, None);
    }

    fn run(cols: &mut Columns, w: &World, secs: f32) {
        for _ in 0..(secs * 60.0) as i32 {
            cols.step(w, 1.0 / 60.0);
        }
    }

    #[test]
    fn a_pour_keeps_its_volume_levels_out_and_sleeps() {
        let mut w = World::new();
        pit(&mut w, 2.0, 2.0, 10.0, 10.0, 1.0);
        let mut c = Columns::new();
        c.focus = v3(6.0, 0.0, 6.0);
        for k in 0..240 {
            c.add(&w, v3(3.5 + (k % 4) as f32, 0.5, 3.5 + (k / 4 % 4) as f32), 0.05, fluid::WATER, None);
            c.step(&w, 1.0 / 60.0);
        }
        run(&mut c, &w, 25.0);
        let v = c.volume(None);
        println!("volume {v:.3} m³, pages {:?}, awake {}", c.pages.iter().map(|p| (p.key, p.volume())).collect::<Vec<_>>(), c.stats.awake);
        let levels: Vec<f32> = [(3.5, 3.5), (9.5, 9.5), (3.5, 9.5), (6.0, 6.0)].iter().map(|&(x, z)| c.surface(x, z).expect("wet inside").0).collect();
        let (lo, hi) = (levels.iter().cloned().fold(f32::MAX, f32::min), levels.iter().cloned().fold(f32::MIN, f32::max));
        println!("levels {levels:?}");
        assert!(hi - lo < 0.006, "flat: {levels:?}");
        assert!((lo - 12.0 / 64.0).abs() < 0.05, "depth about volume / area: {lo:.3}");
        assert!(c.surface(12.0, 6.0).is_none(), "dry outside the pit");
        assert_eq!(c.stats.awake, 0, "a still pond sleeps");
    }

    #[test]
    fn a_wall_keeps_water_out_and_a_door_lets_it_through() {
        let mut w = World::new();
        pit(&mut w, 2.0, 2.0, 14.0, 6.0, 1.5);
        // a dividing wall at x = 8 m, no door
        let c8 = (8.0 / VS) as i32;
        w.fill(c8, 0, (2.0 / VS) as i32, c8 + 4, 30, (6.0 / VS) as i32, id::CONCRETE, None);
        let mut c = Columns::new();
        for k in 0..160 {
            c.add(&w, v3(3.5 + (k % 3) as f32, 0.5, 3.5 + (k / 3 % 2) as f32), 0.05, fluid::WATER, None);
            c.step(&w, 1.0 / 60.0);
        }
        run(&mut c, &w, 15.0);
        assert!(c.surface(11.0, 4.0).is_none(), "the far room stays dry");
        // cut a 1 m door and tell the columns
        let (z0, z1) = ((3.5 / VS) as i32, (4.5 / VS) as i32);
        w.clear_box(c8, 0, z0, c8 + 4, 30, z1);
        c.region_changed([c8, 0, z0], [c8 + 4, 30, z1]);
        run(&mut c, &w, 25.0);
        let (a, b) = (c.surface(4.0, 4.0).unwrap().0, c.surface(11.0, 4.0).map_or(0.0, |s| s.0));
        println!("levels near {a:.3} far {b:.3}, volume {:.3}", c.volume(None));
        assert!((a - b).abs() < 0.01, "both rooms at one level: {a:.3} / {b:.3}");
        assert!((c.volume(None) - 8.0).abs() < 0.1, "volume kept");
    }

    #[test]
    fn lava_sets_into_basalt() {
        let mut w = World::new();
        pit(&mut w, 2.0, 2.0, 8.0, 8.0, 1.0);
        let mut c = Columns::new();
        c.add(&w, v3(5.0, 0.5, 5.0), 3.0, fluid::LAVA, None);
        let mut frozen = 0;
        for _ in 0..(120.0 * 60.0) as i32 {
            c.step(&w, 1.0 / 60.0);
            frozen += c.freeze_q.len();
            c.freeze_q.clear();
            if c.volume(None) < 1e-3 {
                break;
            }
        }
        println!("lava left {:.3} m³, {frozen} columns set", c.volume(None));
        assert!(c.volume(None) < 1e-3, "all set within two minutes of game time");
        assert!(frozen > 0, "it set into the world");
    }

    #[test]
    fn water_poured_on_lava_boils_and_the_lava_sets() {
        let mut w = World::new();
        pit(&mut w, 2.0, 2.0, 6.0, 6.0, 1.0);
        let mut c = Columns::new();
        c.add(&w, v3(4.0, 0.5, 4.0), 2.0, fluid::LAVA, None);
        run(&mut c, &w, 2.0);
        // spread over the pool (one 0.5 m column of it would be deeper than the lava under it)
        for k in 0..16 {
            c.add(&w, v3(2.5 + (k % 4) as f32, 0.5, 2.5 + (k / 4) as f32), 0.0125, fluid::WATER, None);
        }
        run(&mut c, &w, 1.0);
        let boiled: f32 = c.ev.boiled.iter().map(|b| b.1).sum();
        println!("boiled {boiled:.3} m³, water left {:.3}", c.volume(Some(fluid::WATER)));
        assert!(boiled > 0.1, "most of the water flashed to steam");
    }
}
