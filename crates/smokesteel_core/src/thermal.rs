//! Heat, in real units. Every voxel and fluid particle has a heat content `e` measured in °C of its own heat
//! capacity, with melting folded in: below its melting point `e` is its temperature; between `melt` and
//! `melt + lk` (`lk` = latent heat over heat capacity) it sits at the melting point, part melted; past that it is
//! liquid at `e - lk`. So a solid melts only once its latent heat is in, and a melt sets only once it has given its
//! latent heat back: molten metal stays runny at its melting point for as long as that takes.
//!
//! Voxels not listed in `Game::heat` (or a body's `heat`) are at the world temperature `Game::ambient`. Each
//! thermal tick a listed voxel
//!   - conducts to its six neighbours (series conductance of the two half cells, from each material's `cond`),
//!   - loses heat from every open face to the air: convection (`H_AIR`) and radiation (its `emis`, σT⁴ against the
//!     world temperature),
//! and voxels that drift back to the world temperature leave the list. Fluid particles exchange heat with what
//! they touch and with the air in `settle_fluids` by the same rules (`contact` conductance for the fluid side).
//! Nothing here is per-material code: steel, ice, wood and basalt differ only by their rows.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// A hasher for voxel indices: one multiply (the std one, built to resist crafted keys, costs several times more and
/// the heat list is looked up hundreds of thousands of times a tick in a big fire).
#[derive(Default)]
pub struct CellHash(u64);
impl Hasher for CellHash {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0.rotate_left(5) ^ x as u64).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
    }
    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.0 = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(26);
    }
}
/// Big worlds (WORLD-REWORK §5 L1/L2 by distance): world heat beyond `HEAT_NEAR_M` of the player steps on every
/// `HEAT_MID_EVERY`th thermal tick with that much longer a step, beyond `HEAT_FAR_M` every `HEAT_FAR_EVERY`th; cells
/// in one 1.6 m block share their turn (pairs inside a block stay exact), blocks are staggered so the work is even.
/// Conductance is limited per step (`limit_g`), so the long step stays stable: far heat moves a little slower.
pub const HEAT_NEAR_M: f32 = 16.0;
pub const HEAT_FAR_M: f32 = 64.0;
pub const HEAT_MID_EVERY: u32 = 4;
pub const HEAT_FAR_EVERY: u32 = 16;
/// Most the hot-cell budget stretches mid and far strides (`Game::therm_mul`).
pub const THERM_MUL_MAX: u32 = 16;
/// Lukewarm (K off the world temperature) for the aftermath pass in `resolve_far_heat`.
pub const AFTER_K: f32 = 40.0;
/// Thermal ticks between passes letting far warm cells go (`resolve_far_heat`).
pub const FAR_HEAT_EVERY: u32 = 8;
/// Warm cells one such pass looks at closely.
const HEAT_LOOKED: usize = 40_000;

/// How many thermal ticks world cell `k` waits between its steps (1 near the player, or in the test room), and
/// whether tick `n` is its turn.
#[inline]
pub fn heat_stride(k: usize, me: (f32, f32), big: bool, n: u32) -> (u32, bool) {
    heat_stride_r(k, me, big, n, HEAT_NEAR_M)
}

/// `heat_stride` with the full-rate radius `near` (shrunk under load: `Game::heat_near_m`).
#[inline]
pub fn heat_stride_r(k: usize, me: (f32, f32), big: bool, n: u32, near: f32) -> (u32, bool) {
    heat_stride_m(k, me, big, n, near, 1)
}

/// `heat_stride_r` with mid and far strides multiplied by `mul` (a power of two: the per-tick budget promoting a big
/// hot list to coarser, longer steps instead of queueing it, `Game::therm_mul`).
#[inline]
pub fn heat_stride_m(k: usize, me: (f32, f32), big: bool, n: u32, near: f32, mul: u32) -> (u32, bool) {
    if !big {
        return (1, true);
    }
    let (x, _, z) = crate::world::xyz(k);
    let (dx, dz) = ((x as f32 + 0.5) * VS - me.0, (z as f32 + 0.5) * VS - me.1);
    let d2 = dx * dx + dz * dz;
    let s = if d2 < near * near {
        return (1, true);
    } else if d2 < HEAT_FAR_M * HEAT_FAR_M {
        HEAT_MID_EVERY * mul
    } else {
        HEAT_FAR_EVERY * mul
    };
    let (_, y, _) = crate::world::xyz(k);
    let ph = (crate::world::hash(x >> 5, y >> 5, z >> 5) * s as f32) as u32;
    (s, (n + ph) % s == 0)
}

/// A map keyed by voxel index.
pub type CellMap<V> = HashMap<usize, V, BuildHasherDefault<CellHash>>;
/// Maps and sets walked in the same order every run: std's own start from a random seed, and where the order matters
/// (budgets, sums, what goes first) a replay went its own way.
pub type FixMap<K, V> = HashMap<K, V, BuildHasherDefault<crate::coarse::Fx>>;
pub type FixSet<K> = std::collections::HashSet<K, BuildHasherDefault<crate::coarse::Fx>>;
/// A set hashed the same way.
pub type CellSet<K> = std::collections::HashSet<K, BuildHasherDefault<CellHash>>;

use crate::game::Game;
use crate::material::{material, Therm};
use crate::world::{idx, in_bounds, xyz, VS};

/// Seconds between thermal steps.
pub const THERM_TICK: f32 = 0.1;
/// Where in their 0.1 s ticks the periodic systems run (share of a tick): heat at 0, fire at a third, gas at two
/// thirds, so a big fire spreads its work over different frames instead of all of it landing on every sixth one.
pub const TICK_PHASE: [f32; 3] = [0.0, 1.0 / 3.0, 2.0 / 3.0];
/// Game time compression for heat exchange (conduction, air, fluid contact): heat sources (tools, fire) are tuned to
/// game pace, so what takes heat away must run at the same pace or a melt sits liquid for real-world minutes. Each
/// game second exchanges `THERM_SPEED` seconds of real heat flow; `limit_g` keeps the explicit step stable.
pub const THERM_SPEED: f32 = 30.0;
/// Most of a temperature gap one exchange may close in one step (per pair, per face).
const STEP_SHARE: f32 = 0.15;
/// Still-air convection (W/m²·K).
pub const H_AIR: f32 = 10.0;
/// Stefan–Boltzmann (W/m²·K⁴).
pub const SIGMA: f32 = 5.67e-8;
/// Area of one voxel face (m²).
pub const FACE: f32 = VS * VS;
/// A voxel closer than this (K) to the world temperature is dropped from the heat list.
const SETTLE_K: f32 = 0.5;
/// One listed world cell's result from the parallel heat pass: its new energy, whether it stays listed, and what it
/// gave its unlisted neighbours (cell, joules).
#[derive(Clone, Copy, Default)]
struct WorldStep {
    e: f32,
    /// How far through melting it is (0..1), or below 0 when not melting.
    part: f32,
    state: Settle,
    out: [(usize, f32); 6],
    n: u8,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Settle {
    /// back at the world temperature (or no longer solid): leaves the list
    #[default]
    Drop,
    Keep,
    /// hot enough to melt: stays listed and melts after the pass
    Melt,
}

/// Whether a listed world cell of material `m` with energy `e` stays on the heat list: burning cells hold at least
/// their ignition energy, fed sources (`hold_t`) hold theirs, cells past melting melt, and the rest stay while they
/// are more than `SETTLE_K` from the world temperature.
fn settle(m: u8, k: usize, e: &mut f32, amb: f32, fires: &CellMap<f32>, floor: f32) -> Settle {
    let mt = material(m);
    if fires.contains_key(&k) {
        *e = e.max(mt.ignite);
        return Settle::Keep;
    }
    if mt.hold_t > 0.0 {
        *e = mt.hold_t;
        return Settle::Keep;
    }
    let lk = mt.therm.lk();
    if mt.melts() && *e >= mt.melt + lk {
        return Settle::Melt;
    }
    if (temp(*e, mt.melt, lk) - amb).abs() > floor { Settle::Keep } else { Settle::Drop }
}

/// Touching pieces (a crucible on forge coals, ore in the crucible, a casting on the floor) pass heat through their
/// contact at this share of a solid joint's conductance: rough surfaces meet at points, not across the whole face.
pub const CONTACT: f32 = 0.5;
/// Cells at least this far (K) from the world temperature drive contact heat.
const CONTACT_K: f32 = 5.0;
/// Farthest a surface takes radiation from a hot one across air (cells): a crucible in a coal pit, ore in a crucible.
const RAD_GAP: i32 = 2;
/// How far (cells) a body face looks along its normal for its own walls (see `thermal_bodies`).
const VIEW: i32 = 8;

/// Radiant conductance (W/K) between two facing voxel faces at `ta` and `tb` °C with emissivities `ea`, `eb`
/// (linearised σT⁴: what makes a forge heat what sits in it far faster than the touch of its coals).
pub fn rad_g(ta: f32, tb: f32, ea: f32, eb: f32) -> f32 {
    let (a, b) = (ta + 273.15, tb + 273.15);
    SIGMA * ea * eb * (a * a + b * b) * (a + b) * FACE
}

const NB6: [(i32, i32, i32); 6] = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];

/// Temperature of heat content `e` for something melting at `melt` with latent kelvin `lk`.
#[inline]
pub fn temp(e: f32, melt: f32, lk: f32) -> f32 {
    if !melt.is_finite() || e <= melt {
        e
    } else if e < melt + lk {
        melt
    } else {
        e - lk
    }
}

/// Heat content of something fully liquid at temperature `t` (melting at `melt`, latent kelvin `lk`).
#[inline]
pub fn liquid_e(t: f32, melt: f32, lk: f32) -> f32 {
    if melt.is_finite() && t >= melt {
        t + lk
    } else {
        t
    }
}

/// Heat lost (W) through one open face at temperature `t` into air at `amb`: convection and radiation.
#[inline]
pub fn air_loss(t: f32, amb: f32, emis: f32) -> f32 {
    let (a, b) = (t + 273.15, amb + 273.15);
    FACE * (H_AIR * (t - amb) + emis * SIGMA * (a * a * a * a - b * b * b * b))
}

/// Conductance `g` (W/K) capped so one step of `dt` seconds closes at most `STEP_SHARE` of the gap between heat
/// capacities `ca` and `cb` (J/K; INFINITY for a fixed reservoir): stable at any time scale, exact while slow.
#[inline]
pub fn limit_g(g: f32, ca: f32, cb: f32, dt: f32) -> f32 {
    g.min(STEP_SHARE * ca.min(cb) / dt.max(1e-6))
}

/// `air_loss` for something of heat capacity `c` (J/K) over a step of `dt`, never cooling past the air.
#[inline]
pub fn air_loss_dt(t: f32, amb: f32, emis: f32, c: f32, dt: f32) -> f32 {
    let q = air_loss(t, amb, emis);
    let cap = STEP_SHARE * c * (t - amb).abs() / dt.max(1e-6);
    q.clamp(-cap, cap)
}

/// Conductance (W/K) between the centres of two touching voxels.
#[inline]
pub fn cond_between(a: &Therm, b: &Therm) -> f32 {
    if a.cond <= 0.0 || b.cond <= 0.0 {
        return 0.0;
    }
    // two half cells in series: (VS/2)/(k A) each
    let r = 0.5 * VS / (a.cond * FACE) + 0.5 * VS / (b.cond * FACE);
    1.0 / r
}

/// Depth (m) of solid a fluid lying on it trades heat through over a few seconds (the thermal skin, √(α t)): a cold
/// or hot fluid works on the face of a cell first, not through half of it.
pub const SKIN: f32 = 0.005;

/// Conductance (W/K) between a fluid particle (surface coefficient `h`) and the solid voxel it touches.
#[inline]
pub fn contact_g(h: f32, solid: &Therm) -> f32 {
    if h <= 0.0 || solid.cond <= 0.0 {
        return 0.0;
    }
    1.0 / (1.0 / (h * FACE) + SKIN / (solid.cond * FACE))
}

/// Temperature of the face where a fluid (surface coefficient `h`, at `tf`) lies on a solid voxel whose centre is at
/// `tc`: the two resistances in series split the drop, so a poor conductor's face sits near the fluid's temperature.
#[inline]
pub fn surface_temp(h: f32, solid: &Therm, tc: f32, tf: f32) -> f32 {
    if h <= 0.0 || solid.cond <= 0.0 {
        return tc;
    }
    let rs = SKIN / (solid.cond * FACE);
    let rh = 1.0 / (h * FACE);
    tc + (tf - tc) * rs / (rs + rh)
}

impl Game {
    /// Heat content of world cell `k`.
    pub fn cell_e(&self, k: usize) -> f32 {
        self.heat.get(&k).copied().unwrap_or(self.ambient)
    }

    /// Temperature (°C) of world cell `k`.
    pub fn cell_temp(&self, k: usize) -> f32 {
        let mt = material(self.world.mat[k]);
        temp(self.cell_e(k), mt.melt, mt.therm.lk())
    }

    /// Temperature (°C) of cell `k` of body `bi`.
    pub fn body_temp(&self, bi: usize, k: usize) -> f32 {
        let b = &self.bodies[bi];
        let mt = material(b.cell_at(k).0);
        temp(b.heat.get(&k).copied().unwrap_or(self.ambient), mt.melt, mt.therm.lk())
    }

    /// Full-rate heat radius (m): `HEAT_NEAR_M`, shrunk as hot cells pass the work budget (√ of the ratio, down to a
    /// quarter): a 16 m fire ball around the player lists ~270k hot cells, all inside the full-rate radius.
    pub fn heat_near_m(&self) -> f32 {
        let (w, b) = (self.heat.len() as f32, self.gov.work_budget[1].max(1.0));
        HEAT_NEAR_M * (b / w.max(1.0)).sqrt().clamp(0.25, 1.0)
    }

    /// Smallest warmth (K off the world temperature) a world cell stays listed with: `SETTLE_K`, raised as the
    /// `heat_floor` knob drops under load (a barrage warms millions of soil cells by a degree or two).
    fn heat_floor(&self) -> f32 {
        let l = self.gov.get(crate::governor::knob::HEAT_FLOOR).max(0.05);
        (SETTLE_K / (l * l)).min(20.0)
    }

    pub(crate) fn update_thermal(&mut self, dt: f32) {
        self.therm_t += dt;
        // the contact pass runs on the frame after the rest of the tick, so a big fire's two costly passes never land
        // in the same frame
        if self.contact_due {
            self.contact_due = false;
            self.thermal_contact(THERM_TICK * THERM_SPEED);
        }
        if self.therm_t < THERM_TICK {
            return;
        }
        // a whole tick, the rest carried over (so the periodic systems keep their staggered frames: see `TICK_PHASE`)
        let dt = THERM_TICK * THERM_SPEED;
        self.therm_t = (self.therm_t - THERM_TICK).min(THERM_TICK);
        self.therm_n = self.therm_n.wrapping_add(1);
        if self.therm_n % FAR_HEAT_EVERY == 0 {
            self.resolve_far_heat();
        }
        if self.outskirts.is_some() && self.therm_n % (FAR_HEAT_EVERY / crate::ends::HEAT_TURNS) == 0 {
            self.end_heat();
        }
        self.thermal_world(dt);
        self.thermal_bodies(dt);
        self.contact_due = true;
    }

    /// Far warm cells (attention `Far`, not burning, not part-melted) are let go to the world temperature: up to
    /// `FAR_HEAT_PER_TICK` every `FAR_HEAT_EVERY` thermal ticks. Heat far away only mattered to fire and glow, and far
    /// fires are resolved.
    fn resolve_far_heat(&mut self) {
        let _t = crate::bodies::Tdbg::new("th_far");
        let eye = self.eye();
        if self.heat.is_empty() || !eye.big && self.fire_clock.zones.is_empty() {
            return;
        }
        let amb = self.ambient;
        let (w, fires, clock, now) = (&self.world, &self.fires, &self.fire_clock, self.now);
        // aftermath: over the hot-cell budget, lukewarm cells (under `AFTER_K` off the world temperature, not burning)
        // past `HIDE_M` are let go too, in the same coarse pass: what a burnt-out street leaves cools at once instead
        // of stepping hundreds of thousands of barely warm cells
        let after = self.heat.len() as f32 > self.gov.work_budget[1];
        let hide2 = crate::attention::HIDE_M * crate::attention::HIDE_M;
        // many warm cells are looked at a share a pass, turn about
        let share = ((self.heat.len() / HEAT_LOOKED).max(1) as u64).next_power_of_two().min(16);
        let turn = (self.therm_n / FAR_HEAT_EVERY) as u64 & (share - 1);
        let go: Vec<usize> = self
            .heat
            .iter()
            .filter(|(&k, &e)| {
                if share > 1 && (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40 & 63 & (share - 1) != turn {
                    return false;
                }
                let (x, y, z) = xyz(k);
                let p = crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                // a fire whose time is up leaves no heat to step (2026-12-17): its cells cool at once, unless they
                // glow or are part-melted (checked below); the char shows what happened
                eye.big && (eye.class(p) == crate::attention::Att::Far || after && eye.d2(p) > hide2 && (e - amb).abs() < AFTER_K)
                    || !clock.zones.is_empty() && clock.spent(p, now, 1.0) && e < crate::heat::GLOW_FROM
            })
            .filter(|(&k, &e)| {
                let m = w.mat[k];
                if m == 0 || fires.contains_key(&k) || material(m).hold_t > 0.0 {
                    return false;
                }
                let mt = material(m);
                let t = temp(e, mt.melt, mt.therm.lk());
                mt.melt <= 0.0 || t < mt.melt - 20.0 || t < amb
            })
            .map(|(&k, _)| k)
            .take(crate::attention::FAR_HEAT_PER_TICK)
            .collect();
        self.resolved.heat += go.len() as u64;
        for k in go {
            self.heat.remove(&k);
        }
    }

    /// List the fed heat sources (`Material::hold_t`) so they start at their temperature.
    pub(crate) fn seed_heat_sources(&mut self) {
        let _t = crate::bodies::Tdbg::new("th_seed");
        let fed: Vec<u8> = (0..crate::material::MATERIALS.len() as u8).filter(|&m| material(m).hold_t > 0.0).collect();
        if fed.is_empty() {
            return;
        }
        for k in self.world.find_cells(|m| fed.contains(&m)) {
            let m = self.world.mat[k];
            self.heat.insert(k, material(m).hold_t);
        }
    }

    /// Heat across contacts between loose pieces and the world, and between pieces: each hot (or cold) cell is
    /// filed by the world cell it sits in, then every piece near one checks its surface cells' neighbours against
    /// that file. Heat goes from the hotter side only (so each pair is counted once); a hot piece also warms the cold
    /// world cells it rests on.
    fn thermal_contact(&mut self, dt: f32) {
        let _t = crate::bodies::Tdbg::new("th_contact");
        if self.bodies.is_empty() {
            return;
        }
        let amb = self.ambient;
        // hot (or cold) cells of pieces, filed by the world cell they sit in: world cell -> (body index + 1, cell,
        // temperature). World cells are looked up in the heat list directly when a piece's surface meets them (a
        // barrage lists ~700k warm cells: filing them all cost 150–230 ms a contact pass)
        let mut hot: CellMap<(usize, usize, f32)> = CellMap::default();
        let (big, me, n, near) = (self.outskirts.is_some(), (self.pl.p.x, self.pl.p.z), self.therm_n, self.heat_near_m());
        for (bi, b) in self.bodies.iter().enumerate() {
            for (&k, &e) in &b.heat {
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let mt = material(m);
                let t = temp(e, mt.melt, mt.therm.lk());
                if (t - amb).abs() < CONTACT_K {
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let (cx, cy, cz) = b.to_world(crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)).cell();
                if !in_bounds(cx, cy, cz) {
                    continue;
                }
                let wi = idx(cx, cy, cz);
                if hot.get(&wi).map_or(true, |h| (h.2 - amb).abs() < (t - amb).abs()) {
                    hot.insert(wi, (bi + 1, k, t));
                }
            }
        }
        // a world cell's temperature, when it is listed and off the world temperature enough to matter
        let heat = &self.heat;
        let wmat = &self.world.mat;
        let world_hot = |wi: usize| -> Option<(usize, usize, f32)> {
            let e = *heat.get(&wi)?;
            let m = wmat[wi];
            if m == 0 {
                return None;
            }
            let mt = material(m);
            let t = temp(e, mt.melt, mt.therm.lk());
            ((t - amb).abs() >= CONTACT_K).then_some((0, wi, t))
        };
        // (0 = world / body index + 1, cell, joules). Each due piece works out its own flows on the pool (a burning
        // street's pieces walked serially cost 40-150 ms a contact pass); they are added in piece order after.
        // Far pieces take their turn like far world heat, with the longer step.
        let mul = self.therm_mul;
        // only pieces that are hot themselves or have something hot within reach walk their surface: a cold 45 m
        // chimney falling in pieces walked ~300k cells a tick looking for heat that was not there (play-test 8: the
        // kiln's 20-38 ms heat ticks). Hot things are filed by 1 m block; a huge world heat list counts as near all.
        const BLK: i32 = 20;
        let all_near = self.heat.len() > 60_000;
        let mut blocks: FixSet<(i32, i32, i32)> = FixSet::default();
        for &wi in hot.keys() {
            let (x, y, z) = xyz(wi);
            blocks.insert((x.div_euclid(BLK), y.div_euclid(BLK), z.div_euclid(BLK)));
        }
        if !all_near {
            for &wi in self.heat.keys() {
                if world_hot(wi).is_some() {
                    let (x, y, z) = xyz(wi);
                    blocks.insert((x.div_euclid(BLK), y.div_euclid(BLK), z.div_euclid(BLK)));
                }
            }
        }
        if blocks.is_empty() && !all_near {
            return;
        }
        let centres: Vec<crate::math::V3> = blocks.iter().map(|&(x, y, z)| crate::math::v3((x as f32 + 0.5) * BLK as f32 * VS, (y as f32 + 0.5) * BLK as f32 * VS, (z as f32 + 0.5) * BLK as f32 * VS)).collect();
        let mut jobs: Vec<(usize, f32, Vec<(usize, usize, f32)>)> = Vec::new();
        let mut thaw: Vec<usize> = Vec::new();
        for (bi, b) in self.bodies.iter().enumerate() {
            let (bx, by, bz) = b.pos.cell();
            let (stride, due) = if in_bounds(bx, by, bz) { heat_stride_m(idx(bx, by, bz), me, big, n, near, mul) } else { (1, true) };
            let reach = b.rad + BLK as f32 * VS + RAD_GAP as f32 * VS;
            if due && (all_near || !b.heat.is_empty() || centres.iter().any(|c| c.dist_sq(b.pos) < reach * reach)) {
                if b.is_cold() {
                    // a cold piece walks nothing unless a contact sample of its surface has hot world within reach
                    // (then it thaws: heat will change its cells)
                    let hot_by = b.samp.iter().any(|&sp| {
                        let (x, y, z) = b.to_world(sp).cell();
                        (-RAD_GAP..=RAD_GAP).any(|a| (-RAD_GAP..=RAD_GAP).any(|c| (-RAD_GAP..=RAD_GAP).any(|e| in_bounds(x + a, y + c, z + e) && world_hot(idx(x + a, y + c, z + e)).is_some())))
                    });
                    if !hot_by {
                        continue;
                    }
                    thaw.push(bi);
                }
                jobs.push((bi, dt * stride as f32, Vec::new()));
            }
        }
        for bi in thaw {
            self.bodies[bi].thaw();
        }
        let (bodies, world) = (&self.bodies, &self.world);
        crate::pool::par_each(&mut jobs, |_, (bi, dt, out)| {
            let (bi, dt) = (*bi, *dt);
            let b = &bodies[bi];
                for k in 0..b.gm.len() {
                    let m = b.gm[k];
                    if m == 0 {
                        continue;
                    }
                    let (x, y, z) = b.cell_of(k);
                    if NB6.iter().all(|&(a, bb, c)| b.get(x + a, y + bb, z + c) != 0) {
                        continue;
                    }
                    let mt = material(m);
                    let own = b.heat.get(&k).copied();
                    let tb = temp(own.unwrap_or(amb), mt.melt, mt.therm.lk());
                    let (cx, cy, cz) = b.to_world(crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)).cell();
                    for &(a, bb, c) in &NB6 {
                        // the face's neighbour, or across one cell of air: touching surfaces conduct and radiate, a
                        // surface facing a hot one across a small gap takes its radiation
                        for gap in 1..=RAD_GAP {
                            let (nx, ny, nz) = (cx + a * gap, cy + bb * gap, cz + c * gap);
                            if !in_bounds(nx, ny, nz) {
                                break;
                            }
                            let wi = idx(nx, ny, nz);
                            if let Some((tag, j, ts)) = hot.get(&wi).copied().or_else(|| world_hot(wi)) {
                                if tag == bi + 1 {
                                    break;
                                }
                                if ts <= tb {
                                    break;
                                }
                                let ms = if tag == 0 { world.mat[j] } else { bodies[tag - 1].gm[j] };
                                if ms == 0 {
                                    break;
                                }
                                let th = material(ms).therm;
                                let cond = if gap == 1 { cond_between(&mt.therm, &th) * CONTACT } else { 0.0 };
                                let g = limit_g(cond + rad_g(ts, tb, th.emis, mt.therm.emis), mt.therm.c(), th.c(), dt);
                                // and this face sees the hot thing instead of the room: give back what `thermal_bodies`
                                // counted it radiating to the room
                                let (ka, kb) = (tb + 273.15, amb + 273.15);
                                let back = (FACE * mt.therm.emis * SIGMA * (ka * ka * ka * ka - kb * kb * kb * kb)).max(0.0);
                                let back = back.min(STEP_SHARE * mt.therm.c() * (tb - amb).abs() / dt.max(1e-6));
                                let q = g * (ts - tb) * dt;
                                out.push((bi + 1, k, q + back * dt));
                                out.push((tag, j, -q));
                                break;
                            }
                            let wm = world.mat[wi];
                            if gap == 1 && own.is_some() && tb > amb + CONTACT_K && wm != 0 {
                                // a hot piece on cold ground warms it
                                let th = material(wm).therm;
                                let g = limit_g(cond_between(&mt.therm, &th) * CONTACT, mt.therm.c(), th.c(), dt);
                                let q = g * (tb - amb) * dt;
                                out.push((bi + 1, k, -q));
                                out.push((0, wi, q));
                            }
                            if wm != 0 {
                                break;
                            }
                        }
                    }
                }
        });
        let flows: Vec<(usize, usize, f32)> = jobs.into_iter().flat_map(|j| j.2).collect();
        // what the contact pushed past its melting heat melts now (the next step's air loss must not undo it)
        let mut melt_w: Vec<usize> = Vec::new();
        let mut melt_b: Vec<(usize, usize)> = Vec::new();
        for (tag, k, q) in flows {
            if tag == 0 {
                let m = self.world.mat[k];
                if m == 0 {
                    continue;
                }
                let mt = material(m);
                let e = self.heat.entry(k).or_insert(amb);
                *e += q / mt.therm.c().max(1.0);
                if mt.melts() && mt.hold_t <= 0.0 && *e >= mt.melt + mt.therm.lk() {
                    melt_w.push(k);
                }
            } else {
                let b = &mut self.bodies[tag - 1];
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let mt = material(m);
                let e = b.heat.entry(k).or_insert(amb);
                *e += q / mt.therm.c().max(1.0);
                if mt.melts() && *e >= mt.melt + mt.therm.lk() {
                    melt_b.push((tag - 1, k));
                }
            }
        }
        melt_w.sort_unstable();
        melt_w.dedup();
        for k in melt_w {
            let m = self.world.mat[k];
            if m != 0 {
                let (x, y, z) = xyz(k);
                let p = crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                self.melt_cell(k, p, m);
                self.wake_near(p, 0.4);
            }
        }
        melt_b.sort_unstable();
        melt_b.dedup();
        let mut split: Vec<u32> = Vec::new();
        for (bi, k) in melt_b {
            if self.bodies[bi].gm[k] != 0 && self.add_heat_body(bi, k, 0.0) == crate::heat::Heated::Changed {
                split.push(self.bodies[bi].id);
            }
        }
        split.sort_unstable();
        split.dedup();
        for id in split {
            self.split_body(id);
        }
    }

    fn thermal_world(&mut self, dt: f32) {
        let _t = crate::bodies::Tdbg::new("th_world");
        if self.heat.is_empty() {
            return;
        }
        let amb = self.ambient;
        let floor = self.heat_floor();
        let (w, heat, fires) = (&self.world, &self.heat, &self.fires);
        // each listed cell works out its own exchange with all six neighbours on the pool (a listed pair is seen
        // from both sides with the same conductance, so what one gains the other loses), its new energy and whether
        // it stays listed; what it gives to unlisted neighbours is handed back to be added after. Doing the update
        // and the settle test here keeps the serial part to one walk of the list (a burning house lists ~40k cells)
        // far cells only on their turn, with their longer step (`heat_stride`)
        let (big, me, n, near) = (self.outskirts.is_some(), (self.pl.p.x, self.pl.p.z), self.therm_n, self.heat_near_m());
        let mul = self.therm_mul;
        let all = heat.len();
        let keys: Vec<(usize, f32, f32)> = heat
            .iter()
            .filter_map(|(&k, &e)| {
                // a burning cell is the fire's: it is held at its ignition point and passes its heat on as flame
                // (`fire.rs`), so conducting it as well was the same heat twice and most of a big fire's heat step
                if fires.contains_key(&k) {
                    return None;
                }
                let (s, due) = heat_stride_m(k, me, big, n, near, mul);
                due.then_some((k, e, dt * s as f32))
            })
            .collect();
        // the budget promotes rather than queues: over it, mid and far cells take twice as long a step half as often
        // (up to 16x); well under it, they come back
        // (pieces' hot cells are added in `thermal_bodies`, which sets the next multiplier)
        self.therm_stepped = keys.len();
        let whole = keys.len() == all;
        let mut res: Vec<WorldStep> = vec![WorldStep::default(); keys.len()];
        crate::pool::par_for(&mut res, |i, r| {
            let (k, e, dt) = keys[i];
            let m = w.mat[k];
            if m == 0 {
                return;
            }
            let mt = material(m);
            let th = mt.therm;
            let t = temp(e, mt.melt, th.lk());
            let (x, y, z) = xyz(k);
            let mut q = 0.0f32;
            for &(a, b, c) in &NB6 {
                let (nx, ny, nz) = (x + a, y + b, z + c);
                if !in_bounds(nx, ny, nz) {
                    q -= air_loss_dt(t, amb, th.emis, th.c(), dt);
                    continue;
                }
                let j = idx(nx, ny, nz);
                let mj = w.mat[j];
                if mj == 0 {
                    q -= air_loss_dt(t, amb, th.emis, th.c(), dt);
                    continue;
                }
                let listed = heat.get(&j).copied();
                let mtj = material(mj);
                let tj = temp(listed.unwrap_or(amb), mtj.melt, mtj.therm.lk());
                let f = limit_g(cond_between(&th, &mtj.therm), th.c(), mtj.therm.c(), dt) * (tj - t);
                q += f;
                if listed.is_none() && f != 0.0 {
                    r.out[r.n as usize] = (j, -f * dt);
                    r.n += 1;
                }
            }
            r.e = e + q * dt / th.c().max(1.0);
            r.state = settle(m, k, &mut r.e, amb, fires, floor);
            r.part = if r.state == Settle::Keep && mt.melts() && mt.hold_t <= 0.0 && th.lk() > 0.0 && r.e > mt.melt { (r.e - mt.melt) / th.lk() } else { -1.0 };
        });
        // the listed cells come back in the order they were read (the map has not changed since), so no lookups when
        // every cell stepped; far cells skipping this tick leave gaps, so then each is looked up
        let mut gone: Vec<usize> = Vec::new();
        let mut melt: Vec<usize> = Vec::new();
        let mut apply = |k: usize, e: &mut f32, r: &WorldStep| match r.state {
            Settle::Keep => *e = r.e,
            Settle::Melt => {
                *e = r.e;
                melt.push(k);
            }
            Settle::Drop => gone.push(k),
        };
        for (&(k, ..), r) in keys.iter().zip(&res) {
            if r.part > 0.0 {
                self.melting.insert(k, r.part);
            } else if !self.melting.is_empty() {
                self.melting.remove(&k);
            }
        }
        if !self.melting.is_empty() {
            let heat = &self.heat;
            self.melting.retain(|k, _| heat.contains_key(k));
        }
        if whole {
            for ((&k, e), r) in self.heat.iter_mut().zip(&res) {
                apply(k, e, r);
            }
        } else {
            for (&(k, ..), r) in keys.iter().zip(&res) {
                if let Some(e) = self.heat.get_mut(&k) {
                    apply(k, e, r);
                }
            }
        }
        for k in &gone {
            self.heat.remove(k);
        }
        // what the listed cells gave their unlisted neighbours (summed per neighbour: several may touch one)
        let mut out: Vec<(usize, f32)> = Vec::with_capacity(res.iter().map(|r| r.n as usize).sum());
        for r in &res {
            out.extend_from_slice(&r.out[..r.n as usize]);
        }
        out.sort_unstable_by_key(|o| o.0);
        let mut i = 0;
        while i < out.len() {
            let k = out[i].0;
            let mut d = 0.0;
            while i < out.len() && out[i].0 == k {
                d += out[i].1;
                i += 1;
            }
            let m = self.world.mat[k];
            if m == 0 {
                continue;
            }
            let dk = d / material(m).therm.c().max(1.0);
            // a neighbour warmed or chilled by a listed voxel joins the list once it is measurably off, and stays if
            // it passes the same settle test as the rest
            if dk.abs() > 0.02_f32.max(floor) {
                let mut e = amb + dk;
                match settle(m, k, &mut e, amb, &self.fires, floor) {
                    Settle::Drop => {}
                    s => {
                        self.heat.insert(k, e);
                        if s == Settle::Melt {
                            melt.push(k);
                        }
                    }
                }
            }
        }
        for k in melt {
            let m = self.world.mat[k];
            if m == 0 {
                continue;
            }
            let (x, y, z) = xyz(k);
            let p = crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
            self.melt_cell(k, p, m);
            self.wake_near(p, 0.4);
        }
    }

    fn thermal_bodies(&mut self, dt: f32) {
        let _t = crate::bodies::Tdbg::new("th_bodies");
        let amb = self.ambient;
        let mut split: Vec<u32> = Vec::new();
        let gas = &self.gas;
        // hot pieces step on the pool, one task each; far ones only on their turn with the longer step, like world
        // heat (a burning street lists ~100 hot pieces: 13-16 ms a tick serially)
        let (big, me, n, near, mul) = (self.outskirts.is_some(), (self.pl.p.x, self.pl.p.z), self.therm_n, self.heat_near_m(), self.therm_mul);
        // aftermath, as for world cells: over the budget, pieces past `HIDE_M` let lukewarm cells go
        let after = big && self.heat.len() + self.bodies.iter().map(|b| b.heat.len()).sum::<usize>() > self.gov.work_budget[1] as usize;
        let mut jobs: Vec<(usize, &mut crate::bodies::Body, f32, Vec<usize>)> = Vec::new();
        for (bi, b) in self.bodies.iter_mut().enumerate() {
            if b.heat.is_empty() {
                continue;
            }
            let (bx, by, bz) = b.pos.cell();
            let (stride, due) = if in_bounds(bx, by, bz) { heat_stride_m(idx(bx, by, bz), me, big, n, near, mul) } else { (1, true) };
            if due {
                let far = after && {
                    let (dx, dz) = (b.pos.x - me.0, b.pos.z - me.1);
                    dx * dx + dz * dz > crate::attention::HIDE_M * crate::attention::HIDE_M
                };
                if far {
                    let (gm, fire) = (&b.gm, &b.fire);
                    b.heat.retain(|&k, e| fire.contains_key(&k) || gm[k] != 0 && (*e - amb).abs() >= AFTER_K);
                }
                jobs.push((bi, b, dt * stride as f32, Vec::new()));
            }
        }
        crate::pool::par_each(&mut jobs, |_, (_, b, dt, melted)| {
            let dt = *dt;
            let b: &mut crate::bodies::Body = b;
            let mut de: CellMap<f32> = CellMap::with_capacity_and_hasher(b.heat.len() * 2, Default::default());
            for (&k, &e) in b.heat.iter() {
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let mt = material(m);
                let th = mt.therm;
                let t = temp(e, mt.melt, th.lk());
                let (x, y, z) = b.cell_of(k);
                // the air it loses heat to is the air where it is: in a forge's hot gas a crucible keeps its heat
                let air = {
                    let p = b.to_world(crate::math::v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
                    let (gx, gy, gz) = crate::gas::gcell(p);
                    if crate::gas::gin(gx, gy, gz) { amb + if gas.active { gas.warm_at(gx, gy, gz) } else { gas.coarse_w(gx, gy, gz) } } else { amb }
                };
                let mut q = 0.0f32;
                for &(a, bb, c) in &NB6 {
                    let mj = b.get(x + a, y + bb, z + c);
                    if mj == 0 {
                        // a face looking into its own hollow (inside a crucible, a cup, a pipe) sees its own hot
                        // walls, not the room: it loses to the air by convection only
                        let enclosed = (2..=VIEW).any(|s| b.get(x + a * s, y + bb * s, z + c * s) != 0);
                        q -= air_loss_dt(t, air, if enclosed { 0.0 } else { th.emis }, th.c(), dt);
                        continue;
                    }
                    let j = b.idx(x + a, y + bb, z + c);
                    if j < k && b.heat.contains_key(&j) {
                        continue;
                    }
                    let mtj = material(mj);
                    let tj = temp(b.heat.get(&j).copied().unwrap_or(amb), mtj.melt, mtj.therm.lk());
                    let f = limit_g(cond_between(&th, &mtj.therm), th.c(), mtj.therm.c(), dt) * (tj - t);
                    q += f;
                    *de.entry(j).or_insert(0.0) -= f * dt;
                }
                *de.entry(k).or_insert(0.0) += q * dt;
            }
            for (k, d) in de {
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let dk = d / material(m).therm.c().max(1.0);
                match b.heat.get_mut(&k) {
                    Some(e) => *e += dk,
                    None => {
                        if dk.abs() > 0.02 {
                            b.heat.insert(k, amb + dk);
                        }
                    }
                }
            }
            let (gm, fire) = (&b.gm, &b.fire);
            b.heat.retain(|&k, e| {
                let m = gm[k];
                if m == 0 {
                    return false;
                }
                let mt = material(m);
                if fire.contains_key(&k) {
                    *e = e.max(mt.ignite);
                    return true;
                }
                let lk = mt.therm.lk();
                if mt.melts() && *e >= mt.melt + lk {
                    melted.push(k);
                    return true;
                }
                (temp(*e, mt.melt, lk) - amb).abs() > SETTLE_K
            });
        });
        let stepped = self.therm_stepped + jobs.iter().map(|j| j.1.heat.len()).sum::<usize>();
        let melted: Vec<(usize, usize)> = jobs.into_iter().flat_map(|(bi, _, _, m)| m.into_iter().map(move |k| (bi, k))).collect();
        // the budget promotes rather than queues: over it, mid and far cells (world and pieces) take twice as long a
        // step half as often (up to 16x); well under it, they come back
        let budget = self.gov.work_budget[1].max(5_000.0);
        let (mul, st) = (self.therm_mul, stepped as f32);
        self.therm_mul = if st > budget { (mul * 2).min(THERM_MUL_MAX) } else if st < budget * 0.3 { (mul / 2).max(1) } else { mul };
        for (bi, k) in melted {
            if bi < self.bodies.len() && self.bodies[bi].gm[k] != 0 {
                // already past its melting heat: any push melts it by the body rule
                if self.add_heat_body(bi, k, 0.0) == crate::heat::Heated::Changed {
                    split.push(self.bodies[bi].id);
                }
            }
        }
        split.sort_unstable();
        split.dedup();
        for id in split {
            self.split_body(id);
        }
    }
}

// ---------- debug ----------

use crate::probe::{body_mark, cell_pos, world_mark, Arrow, CounterDef, FieldDef, Mark, Ramp, SystemDebug, Target, VectorDef, View};

fn dbg_temp(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (&k, _) in g.heat.iter() {
        if out.len() >= v.budget {
            return;
        }
        if g.world.mat[k] != 0 && v.sees(cell_pos(k)) {
            out.push(world_mark(k, g.cell_temp(k)));
        }
    }
    for (bi, b) in g.bodies.iter().enumerate() {
        if b.pos.dist(v.c) > v.r + b.rad {
            continue;
        }
        for &k in b.heat.keys() {
            let m = body_mark(b, k, g.body_temp(bi, k));
            if out.len() < v.budget && b.gm[k] != 0 && v.sees(m.p) {
                out.push(m);
            }
        }
    }
    for i in 0..g.water.n {
        let p = g.water.p[i];
        // only fluid that is really hot or cold: a pour a few kelvin off the room would cover every puddle in dots
        if out.len() < v.budget && v.sees(p) && (g.water.temp_of(i) - g.ambient).abs() > 40.0 {
            out.push(Mark { p, q: crate::math::Quat::IDENTITY, s: 0.02, v: g.water.temp_of(i) });
        }
    }
}

/// How far through melting (0 = at its melting point, 1 = fully liquid); only what is inside its latent band.
fn dbg_melt(g: &Game, v: &View, out: &mut Vec<Mark>) {
    for (&k, &e) in g.heat.iter() {
        let mt = material(g.world.mat[k]);
        let lk = mt.therm.lk();
        if g.world.mat[k] != 0 && mt.melts() && lk > 0.0 && e > mt.melt && out.len() < v.budget && v.sees(cell_pos(k)) {
            out.push(world_mark(k, ((e - mt.melt) / lk).min(1.0)));
        }
    }
    for i in 0..g.water.n {
        let fd = &crate::fluids::FLUIDS[g.water.kind[i] as usize];
        let lk = fd.therm.lk();
        let e = g.water.temp[i];
        if fd.melt.is_finite() && lk > 0.0 && e < fd.melt + lk && e > fd.melt - 1.0 && out.len() < v.budget && v.sees(g.water.p[i]) {
            out.push(Mark { p: g.water.p[i], q: crate::math::Quat::IDENTITY, s: 0.04, v: ((e - fd.melt) / lk).clamp(0.0, 1.0) });
        }
    }
}

/// Net conductive heat flow out of each listed world cell (W), pointing where it goes.
fn dbg_flow(g: &Game, v: &View, out: &mut Vec<Arrow>) {
    for (&k, _) in g.heat.iter() {
        let m = g.world.mat[k];
        if m == 0 || out.len() >= v.budget || !v.sees(cell_pos(k)) {
            continue;
        }
        let mt = material(m);
        let t = g.cell_temp(k);
        let (x, y, z) = xyz(k);
        let mut q = crate::math::V3::ZERO;
        for &(a, b, c) in &NB6 {
            let (nx, ny, nz) = (x + a, y + b, z + c);
            if !in_bounds(nx, ny, nz) {
                continue;
            }
            let j = idx(nx, ny, nz);
            let mj = g.world.mat[j];
            if mj == 0 {
                continue;
            }
            let f = cond_between(&mt.therm, &material(mj).therm) * (t - g.cell_temp(j));
            q = q + crate::math::v3(a as f32, b as f32, c as f32) * f;
        }
        let w = q.len();
        if w > 0.5 {
            out.push(Arrow { p: cell_pos(k), d: q * (0.03 * (1.0 + w).log10() / w), v: w });
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    let line = |out: &mut Vec<(String, String)>, a: &str, b: String| out.push((a.to_string(), b));
    match t {
        Target::World(k) => {
            let mt = material(g.world.mat[k]);
            line(out, "temperature", format!("{:.1} °C", g.cell_temp(k)));
            line(out, "heat content", format!("{:.1} (listed: {})", g.cell_e(k), g.heat.contains_key(&k)));
            if mt.melts() {
                line(out, "melts at", format!("{:.0} °C + {:.0} K latent", mt.melt, mt.therm.lk()));
            }
            line(out, "therm", format!("cap {} MJ/m³K · cond {} W/mK · emis {}", mt.therm.cap, mt.therm.cond, mt.therm.emis));
        }
        Target::Body(bi, k) => {
            let b = &g.bodies[bi];
            let mt = material(b.cell_at(k).0);
            line(out, "temperature", format!("{:.1} °C", g.body_temp(bi, k)));
            if mt.melts() {
                line(out, "melts at", format!("{:.0} °C + {:.0} K latent", mt.melt, mt.therm.lk()));
            }
        }
        Target::Particle(i) => {
            let fd = &crate::fluids::FLUIDS[g.water.kind[i] as usize];
            line(out, "temperature", format!("{:.1} °C (content {:.1})", g.water.temp_of(i), g.water.temp[i]));
            if fd.melt.is_finite() {
                line(out, "sets at", format!("{:.0} °C, {:.0} K latent", fd.melt, fd.therm.lk()));
            }
            if fd.boil.is_finite() {
                line(out, "boils at", format!("{:.0} °C, {:.0} K to boil off", fd.boil, fd.vap / fd.therm.cap.max(0.01)));
            }
        }
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Heat",
    bit: crate::probe::sys::THERMAL,
    fields: &[
        FieldDef { id: "temp", name: "Temperature", unit: "°C", lo: -200.0, hi: 1600.0, ramp: Ramp::Thermal, sample: dbg_temp },
        FieldDef { id: "melt", name: "Melting progress", unit: "0..1", lo: 0.0, hi: 1.0, ramp: Ramp::Seq, sample: dbg_melt },
    ],
    vectors: &[VectorDef { id: "heatflow", name: "Heat flow (conduction)", unit: "W", lo: 0.0, hi: 500.0, sample: dbg_flow }],
    shapes: &[],
    counters: &[
        CounterDef { name: "hot/cold world cells", unit: "", get: |g| g.heat.len() as f32 },
        CounterDef { name: "hot/cold body cells", unit: "", get: |g| g.bodies.iter().map(|b| b.heat.len()).sum::<usize>() as f32 },
        CounterDef { name: "world temperature", unit: "°C", get: |g| g.ambient },
        CounterDef { name: "time scale", unit: "×", get: |_| THERM_SPEED },
    ],
    inspect: dbg_inspect,
};

#[cfg(test)]
mod stride_tests {
    use super::*;

    #[test]
    fn far_heat_steps_on_its_turn_with_every_cell_of_a_block_together() {
        let me = (0.0, 0.0);
        let near = crate::world::idx(100, 10, 100);
        assert_eq!(heat_stride(near, me, true, 7), (1, true));
        // 80 m away: every 4th tick; 200 m: every 16th; each exactly once per stride
        for (x, s) in [(600, HEAT_MID_EVERY), (2000, HEAT_FAR_EVERY)] {
            let k = crate::world::idx(x, 10, 100);
            let due = (0..s).filter(|&n| heat_stride(k, me, true, n).1).count();
            assert_eq!((heat_stride(k, me, true, 0).0, due), (s, 1));
            // a neighbour in the same 1.6 m block steps on the same tick
            let j = crate::world::idx(x + 1, 11, 101);
            assert!((0..s).all(|n| heat_stride(k, me, true, n).1 == heat_stride(j, me, true, n).1));
        }
        // the test room steps everything every tick
        assert_eq!(heat_stride(crate::world::idx(4000, 10, 100), me, false, 3), (1, true));
    }
}
