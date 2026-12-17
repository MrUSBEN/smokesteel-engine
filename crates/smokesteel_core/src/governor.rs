//! Detail governor (WORLD-REWORK §5 "Any scenario"): one engine-wide controller over every system's quality knobs.
//!
//! Each knob is a row in `KNOBS`: what it trades, its tier (the order quality is given up in: 1 effects, 2 far
//! detail, 3 near detail; truth — mass, heat, water volume, collapses, damage — is never a knob), its floor, and what
//! drives it:
//! - **Frame** knobs change only what is drawn (effect particles, puffs, sprites). They follow measured frame time,
//!   so they may differ between machines and runs; nothing they touch is in replays or the state hash (effects draw
//!   from their own random stream, `Fx::erng`).
//! - **Work** knobs change what is simulated. They follow work units counted in the sim (awake pieces, hot cells,
//!   fires, gas cells, fluid particles) against per-preset budgets, never time, so every machine and replay makes
//!   the same choices.
//!
//! Pools (`POOLS`) are the hard limits: every one has a ceiling, and a full pool degrades (drops, merges) and leaves a
//! note here instead of growing.
//!
//! S2.0 builds the frame: the table, both drives, the F3 panel and the effect knobs. Work knobs are computed and shown
//! but act only once their systems take them (S2a–S2e: `wired: false`).

/// What moves a knob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drive {
    /// Measured frame time (effects only).
    Frame,
    /// Work units counted in the sim (deterministic).
    Work,
}

pub struct KnobRow {
    pub id: &'static str,
    pub name: &'static str,
    /// Order quality is given up in: 1 effects, 2 far detail, 3 near detail.
    pub tier: u8,
    pub drive: Drive,
    /// Lowest level (1 = full quality).
    pub min: f32,
    /// What it costs at full level, for the F3 panel.
    pub cost: &'static str,
    /// A system reads it today.
    pub wired: bool,
    /// Work knobs: the work unit (`WORK_NAMES` index) it follows; None = the worst over budget.
    pub unit: Option<usize>,
}

pub mod knob {
    pub const FX_PARTICLES: usize = 0;
    pub const SMOKE_PUFFS: usize = 1;
    pub const SMOKE_SPRITES: usize = 2;
    pub const FAR_LEVELS: usize = 3;
    pub const ZONE_SIZE: usize = 4;
    pub const LIVE_PIECES: usize = 5;
    pub const MERGE_REST: usize = 6;
    pub const NEAR_RADIUS: usize = 7;
    pub const HEAT_FLOOR: usize = 8;
    pub const GAS_FLOOR: usize = 9;
}
pub const NK: usize = 10;

pub const KNOBS: [KnobRow; NK] = [
    KnobRow { id: "fx_particles", name: "effect particles per event", tier: 1, drive: Drive::Frame, min: 0.15, cost: "dust, sparks, flames, chips: CPU update + instances", wired: true, unit: None },
    KnobRow { id: "smoke_puffs", name: "smoke puffs per event", tier: 1, drive: Drive::Frame, min: 0.25, cost: "rocket trails, back-blast: sorted alpha sprites (fill rate)", wired: true, unit: None },
    KnobRow { id: "smoke_sprites", name: "far smoke sprites drawn", tier: 1, drive: Drive::Frame, min: 0.25, cost: "smoke outside the volume grid: sorted alpha sprites", wired: true, unit: None },
    KnobRow { id: "far_levels", name: "how far each level reaches", tier: 2, drive: Drive::Work, min: 0.25, cost: "full-sim bubble radius (80 m, down to 40 m): fire, pieces and heat past it are resolved", wired: true, unit: None },
    KnobRow { id: "zone_size", name: "gas/fire/fluid cell size", tier: 2, drive: Drive::Work, min: 0.25, cost: "fire smoke: how big a fire must be (6000 cells) to rise as plume columns, and the column size (6 m)", wired: true, unit: Some(3) },
    KnobRow { id: "live_pieces", name: "pieces kept real", tier: 3, drive: Drive::Work, min: 0.2, cost: "body contacts, re-mesh, draws: soft cap on loose pieces before resting rubble settles (S2b)", wired: true, unit: Some(0) },
    KnobRow { id: "merge_rest", name: "how long resting pieces stay loose", tier: 3, drive: Drive::Work, min: 0.2, cost: "seconds resting rubble stays loose before it settles into the world (S2b)", wired: true, unit: Some(0) },
    KnobRow { id: "near_radius", name: "5 cm detail radius", tier: 3, drive: Drive::Work, min: 0.3, cost: "per-voxel heat/fire near tools (S2b)", wired: false, unit: Some(1) },
    KnobRow { id: "heat_floor", name: "smallest warmth tracked", tier: 2, drive: Drive::Work, min: 0.2, cost: "hot cells: warmth under 0.5 K / level² is let go to the world temperature", wired: true, unit: Some(1) },
    KnobRow { id: "gas_floor", name: "faintest gas tracked", tier: 2, drive: Drive::Work, min: 0.2, cost: "gas cells: traces under 0.02 % / level² are let go (a burning village's smoke spreads over millions of cells)", wired: true, unit: Some(3) },
];

/// Work units per tick a preset allows (deterministic budget for Work knobs).
#[derive(Clone, Copy, Debug)]
pub struct WorkBudget {
    pub pieces: f32,
    pub hot: f32,
    pub fires: f32,
    pub gas: f32,
    pub water: f32,
}

/// Per preset (Low, Medium, High, Ultra): target fps for the frame drive and the work budget.
pub const PRESET_FPS: [f32; 4] = [30.0, 60.0, 60.0, 60.0];
pub const PRESET_WORK: [WorkBudget; 4] = [
    WorkBudget { pieces: 40.0, hot: 20_000.0, fires: 2_000.0, gas: 200_000.0, water: 3_000.0 },
    WorkBudget { pieces: 80.0, hot: 40_000.0, fires: 4_000.0, gas: 400_000.0, water: 6_000.0 },
    WorkBudget { pieces: 120.0, hot: 60_000.0, fires: 6_000.0, gas: 640_000.0, water: 10_000.0 },
    WorkBudget { pieces: 200.0, hot: 100_000.0, fires: 10_000.0, gas: 1_000_000.0, water: 10_000.0 },
];
pub const WORK_NAMES: [&str; 5] = ["awake pieces", "hot cells", "fires", "gas cells", "fluid particles"];

/// A pool with a ceiling (hard limits). `used`/`cap` are filled by the game each tick.
pub mod pool {
    pub const PUFFS: usize = 0;
    pub const CHUNKS: usize = 1;
    pub const GLOW: usize = 2;
    pub const WATER: usize = 3;
    pub const WORLD_PAGES: usize = 4;
    pub const GAS_PAGES: usize = 5;
    pub const BODIES: usize = 6;
}
pub const POOLS: [&str; 7] = ["smoke puffs", "effect chips/dust", "effect sparks/flames", "fluid particles", "edited world pages", "gas pages", "loose pieces"];

#[derive(Clone, Copy, Debug, Default)]
pub struct Pool {
    pub used: usize,
    /// 0 = no ceiling yet (S2e adds one).
    pub cap: usize,
    /// Things refused or overwritten at the ceiling since start.
    pub dropped: u64,
}

#[derive(Clone, Debug)]
pub struct Governor {
    /// Level per `KNOBS` row: 1 = full quality, down to the row's `min`.
    pub level: [f32; NK],
    /// Preset index (`PRESET_FPS`, `PRESET_WORK`).
    pub preset: usize,
    /// Frame drive on (the app turns it on; headless shots keep it off so views stay deterministic).
    pub frame_on: bool,
    /// Frame budget (ms) and smoothed measured frame (ms).
    pub budget_ms: f32,
    pub frame_ms: f32,
    /// Work spent last tick per `WORK_NAMES` and the budget it is measured against.
    pub work: [f32; 5],
    pub work_budget: [f32; 5],
    /// Hard-limit pools.
    pub pools: [Pool; 7],
    /// Pieces broken off the world, and pieces settled back into it, since start.
    pub pieces_made: u64,
    pub pieces_baked: u64,
    /// Resting big pieces whose cells went cold (`Body::freeze`).
    pub pieces_frozen: u64,
    /// Knob steps taken (down, up) since start.
    pub steps: (u32, u32),
    /// Seconds until the frame drive may step again.
    cool: f32,
}

impl Default for Governor {
    fn default() -> Self {
        let mut g = Governor { level: [1.0; NK], preset: 2, frame_on: false, budget_ms: 1000.0 / 60.0, frame_ms: 0.0, work: [0.0; 5], work_budget: [1.0; 5], pools: [Pool::default(); 7], pieces_made: 0, pieces_baked: 0, pieces_frozen: 0, steps: (0, 0), cool: 0.0 };
        g.set_preset(2);
        g
    }
}

/// Over this share of the budget the frame drive gives up quality; under `RAISE_AT` it takes it back.
const DROP_AT: f32 = 1.0;
const RAISE_AT: f32 = 0.8;
/// Frame smoothing time constant (s), step sizes and the wait between steps (s).
const FRAME_TAU: f32 = 0.25;
const DROP_STEP: f32 = 0.15;
const RAISE_STEP: f32 = 0.05;
const COOL: f32 = 0.15;

impl Governor {
    pub fn set_preset(&mut self, p: usize) {
        self.preset = p.min(PRESET_FPS.len() - 1);
        self.budget_ms = 1000.0 / PRESET_FPS[self.preset];
        let w = PRESET_WORK[self.preset];
        self.work_budget = [w.pieces, w.hot, w.fires, w.gas, w.water];
    }

    pub fn get(&self, k: usize) -> f32 {
        self.level[k]
    }

    /// Scale an effect count by a knob: deterministic rounding is not needed (effects only), but small counts must
    /// not vanish at once, so the fraction becomes a chance drawn from the caller's effect stream.
    pub fn scale(&self, k: usize, n: usize, r01: f32) -> usize {
        let x = n as f32 * self.level[k];
        let base = x.floor();
        base as usize + ((x - base) > r01) as usize
    }

    /// The real frame took `ms` (CPU work or GPU, whichever is longer). Frame knobs step down in tier order when over
    /// budget and back up (last tier first) when well under. Called by the app once per drawn frame.
    pub fn frame(&mut self, ms: f32, dt: f32) {
        if !ms.is_finite() || !self.frame_on {
            return;
        }
        let a = 1.0 - (-dt.max(0.0) / FRAME_TAU).exp();
        self.frame_ms += (ms - self.frame_ms) * a;
        self.cool -= dt;
        if self.cool > 0.0 {
            return;
        }
        let frame_knobs = || (0..KNOBS.len()).filter(|&k| KNOBS[k].drive == Drive::Frame && KNOBS[k].wired);
        if self.frame_ms > self.budget_ms * DROP_AT {
            // lowest tier first, then table order
            let mut ks: Vec<usize> = frame_knobs().filter(|&k| self.level[k] > KNOBS[k].min + 1e-4).collect();
            ks.sort_by_key(|&k| KNOBS[k].tier);
            if let Some(&k) = ks.first() {
                self.level[k] = (self.level[k] - DROP_STEP).max(KNOBS[k].min);
                self.steps.0 += 1;
                self.cool = COOL;
            }
        } else if self.frame_ms < self.budget_ms * RAISE_AT {
            // take back the last thing given up first
            let mut ks: Vec<usize> = frame_knobs().filter(|&k| self.level[k] < 1.0 - 1e-4).collect();
            ks.sort_by_key(|&k| std::cmp::Reverse((KNOBS[k].tier, k)));
            if let Some(&k) = ks.first() {
                self.level[k] = (self.level[k] + RAISE_STEP).min(1.0);
                self.steps.1 += 1;
                self.cool = COOL;
            }
        }
    }

    /// Hold every frame knob at full (headless views, `gov off`).
    pub fn reset_frame(&mut self) {
        for k in 0..KNOBS.len() {
            if KNOBS[k].drive == Drive::Frame {
                self.level[k] = 1.0;
            }
        }
        self.frame_ms = 0.0;
    }

    /// Work units of this tick (deterministic): each work knob follows its own unit's over-budget ratio (or the
    /// worst one), so a heavy gas cloud does not take away detail from pieces.
    pub fn work(&mut self, work: [f32; 5]) {
        self.work = work;
        let ratio = |i: usize| work[i] / self.work_budget[i].max(1.0);
        let worst = (0..5).map(ratio).fold(0.0f32, f32::max);
        for k in 0..KNOBS.len() {
            let r = &KNOBS[k];
            if r.drive != Drive::Work {
                continue;
            }
            let over = r.unit.map_or(worst, ratio);
            self.level[k] = if over > 1.0 { (1.0 / over).max(r.min) } else { 1.0 };
        }
    }

    /// The share of the frame budget in use (smoothed).
    pub fn spend(&self) -> f32 {
        self.frame_ms / self.budget_ms.max(1e-3)
    }

    /// Lines for logs and the headless `gov` command.
    pub fn report(&self) -> Vec<String> {
        let mut out = vec![format!(
            "governor: preset {} · frame {:.1} / {:.1} ms ({:.0} %) · frame drive {} · steps down {} up {}",
            self.preset,
            self.frame_ms,
            self.budget_ms,
            self.spend() * 100.0,
            if self.frame_on { "on" } else { "off" },
            self.steps.0,
            self.steps.1
        )];
        for (k, r) in KNOBS.iter().enumerate() {
            out.push(format!("  knob {} {:.2} (tier {}, {:?}{})", r.id, self.level[k], r.tier, r.drive, if r.wired { "" } else { ", not wired" }));
        }
        let w: Vec<String> = (0..5).map(|i| format!("{} {:.0}/{:.0}", WORK_NAMES[i], self.work[i], self.work_budget[i])).collect();
        out.push(format!("  work: {}", w.join(", ")));
        let p: Vec<String> = (0..POOLS.len())
            .map(|i| {
                let q = self.pools[i];
                let cap = if q.cap > 0 { format!("/{}", q.cap) } else { String::new() };
                let drop = if q.dropped > 0 { format!(" ({} dropped)", q.dropped) } else { String::new() };
                format!("{} {}{cap}{drop}", POOLS[i], q.used)
            })
            .collect();
        out.push(format!("  pools: {}", p.join(", ")));
        out.push(format!("  pieces: {} broke off, {} settled into the world, {} kept cold", self.pieces_made, self.pieces_baked, self.pieces_frozen));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_drive_gives_effects_up_first_and_takes_them_back() {
        let mut g = Governor { frame_on: true, ..Default::default() };
        for _ in 0..200 {
            g.frame(40.0, 1.0 / 60.0);
        }
        assert!(g.level[knob::FX_PARTICLES] < 0.5, "effects dropped under load");
        // work knobs never follow frame time
        assert_eq!(g.level[knob::LIVE_PIECES], 1.0);
        for _ in 0..2000 {
            g.frame(5.0, 1.0 / 60.0);
        }
        assert!(KNOBS.iter().enumerate().all(|(k, _)| g.level[k] > 0.999), "all back to full: {:?}", g.level);
    }

    #[test]
    fn work_drive_follows_each_knobs_own_unit() {
        let mut g = Governor::default();
        let b = g.work_budget;
        // twice the piece budget: piece knobs halve, heat and gas knobs keep full detail
        g.work([b[0] * 2.0, 0.0, 0.0, 0.0, 0.0]);
        assert!((g.level[knob::LIVE_PIECES] - 0.5).abs() < 1e-5);
        assert_eq!(g.level[knob::HEAT_FLOOR], 1.0, "heavy pieces do not take heat detail");
        assert_eq!(g.level[knob::ZONE_SIZE], 1.0);
        // knobs without a unit follow the worst one
        assert!((g.level[knob::FAR_LEVELS] - 0.5).abs() < 1e-5);
        // ten times the hot-cell budget: the heat floor goes to its floor
        g.work([0.0, b[1] * 10.0, 0.0, 0.0, 0.0]);
        assert_eq!(g.level[knob::HEAT_FLOOR], KNOBS[knob::HEAT_FLOOR].min);
        assert_eq!(g.level[knob::LIVE_PIECES], 1.0);
        // effects untouched by work
        assert_eq!(g.level[knob::FX_PARTICLES], 1.0);
    }
}
