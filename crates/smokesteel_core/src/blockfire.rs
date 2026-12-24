//! Block fires (user, 2026-12-17: "only use 5 cm for visual things, the sims run on way bigger blocks"). A fire starts
//! cell by cell (a match, a torch, a spark: small and exact), but once a 1 m block holds `TAKE` burning cells the
//! block takes over and burns as one thing: its fuel is the sum of its flammable cells' fuel, it burns at the rate of
//! its exposed surface, spends its room's air (`roomair`), runs on the fire clock (10–20 s), and spreads to the
//! blocks around it (fast up, slow sideways, hardly down). The 5 cm cells only take what shows: char deepening over
//! the surface in steps, the surface layer burning away when its fuel is spent (thin boards and cloth go, thick
//! beams char), flame points for the flame sprites, lights and the heat people and loose pieces feel. A house fire
//! is a few hundred blocks instead of half a million burning cells.

use crate::thermal::{FixMap, FixSet};

use crate::material::material;
use crate::math::{v3, V3};
use crate::world::{idx, in_bounds, World, VS};

/// Block edge (voxels): 1 m.
pub const B: i32 = 20;
/// Burning cells in one block that hand it to the block fire.
pub const TAKE: u32 = 24;
/// Flame points a burning block shows (at full flame).
pub const FLAMES: usize = 10;
/// Spread toward a neighbouring block (share of the way to lighting it per second at full burn): up, sideways, down.
pub const SPREAD_UP: f32 = 0.75;
pub const SPREAD_SIDE: f32 = 0.25;
pub const SPREAD_DOWN: f32 = 0.05;
/// Seconds for a block to go from first flames to fully involved.
pub const GROW_S: f32 = 3.0;
/// Most blocks lit by spreading in one fire tick (each costs one scan of 8000 cells).
pub const LIGHT_PER_TICK: usize = 12;

pub type BKey = (i32, i32, i32);

#[inline]
pub fn bkey(x: i32, y: i32, z: i32) -> BKey {
    (x.div_euclid(B), y.div_euclid(B), z.div_euclid(B))
}

#[inline]
pub fn bcentre(k: BKey) -> V3 {
    let s = B as f32 * VS;
    v3((k.0 as f32 + 0.5) * s, (k.1 as f32 + 0.5) * s, (k.2 as f32 + 0.5) * s)
}

#[derive(Clone, Debug)]
pub struct BlockFire {
    /// Fuel left (cell-seconds) and what it started with.
    pub fuel: f32,
    pub total: f32,
    /// Exposed flammable cells (index, air direction 0..6).
    pub surf: Vec<(usize, u8)>,
    /// Fuel of the surface layer, and how much of it is burnt.
    pub layer: f32,
    pub burnt: f32,
    /// Char shown on the surface (0..15).
    pub char_lv: u8,
    /// Share of its surface involved (grows from the cells that lit it to all of it over `GROW_S`).
    pub inv: f32,
    /// Water it has taken (`douse`): out past `surf.len() / 10 + 5`.
    pub wet: f32,
}

#[derive(Default)]
pub struct BlockFires {
    pub on: FixMap<BKey, BlockFire>,
    /// Spread progress toward blocks not burning yet (lights at 1).
    pub pre: FixMap<BKey, f32>,
    /// Blocks found to hold nothing that burns (until an edit).
    pub barren: FixSet<BKey>,
    /// Blocks lit (debug, tests).
    pub lit: u64,
    /// Fire ticks since the last full count of burning cells per block.
    pub count_n: u32,
    /// The rest of this fire tick's turn (`Game::block_share`): blocks still to step (last first), blocks to light, shares
    /// done; and the flame points and smoke of those stepped, taken over by the next fire tick.
    pub(crate) turn: Vec<BKey>,
    pub(crate) take: Vec<BKey>,
    pub(crate) share: usize,
    pub(crate) flames: Vec<crate::math::V3>,
    pub(crate) exhaust: Vec<(crate::math::V3, u8, f32)>,
}

pub const DIRS: [(i32, i32, i32); 6] = [(0, 1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, -1, 0)];

impl BlockFires {
    pub fn clear(&mut self) {
        self.on.clear();
        self.pre.clear();
        self.barren.clear();
        self.turn.clear();
        self.take.clear();
        self.flames.clear();
        self.exhaust.clear();
    }

    /// Is the cell at (x, y, z) in a burning block?
    #[inline]
    pub fn covers(&self, x: i32, y: i32, z: i32) -> bool {
        !self.on.is_empty() && self.on.contains_key(&bkey(x, y, z))
    }

    /// Burning-surface cells of all blocks (what the fire counts as, for smoke columns, sound and the governor).
    pub fn cells(&self) -> usize {
        self.on.values().map(|b| b.surf.len()).sum()
    }
}

/// Read block `k` and list what burns in it: (fuel, surface, surface-layer fuel). `None` if nothing burns.
pub fn scan(w: &World, k: BKey) -> Option<(f32, Vec<(usize, u8)>, f32)> {
    let n = B + 2;
    let lo = [k.0 * B - 1, k.1 * B - 1, k.2 * B - 1];
    let mut m = vec![0u8; (n * n * n) as usize];
    w.mat.read_box(lo, [n, n, n], &mut m);
    let at = |x: i32, y: i32, z: i32| (x + n * (z + n * y)) as usize;
    let mut fuel = 0.0;
    let mut layer = 0.0;
    let mut surf = Vec::new();
    for ly in 1..=B {
        for lz in 1..=B {
            for lx in 1..=B {
                let c = m[at(lx, ly, lz)];
                if c == 0 {
                    continue;
                }
                let mt = material(c);
                if mt.ignite <= 0.0 || mt.fuel <= 0.0 {
                    continue;
                }
                fuel += mt.fuel;
                let (x, y, z) = (lo[0] + lx, lo[1] + ly, lo[2] + lz);
                if !in_bounds(x, y, z) {
                    continue;
                }
                for (d, &(dx, dy, dz)) in DIRS.iter().enumerate() {
                    if m[at(lx + dx, ly + dy, lz + dz)] == 0 {
                        surf.push((idx(x, y, z), d as u8));
                        layer += mt.fuel;
                        break;
                    }
                }
            }
        }
    }
    (fuel > 0.0 && !surf.is_empty()).then_some((fuel, surf, layer))
}

/// Spread weight toward the neighbour `d` blocks away (each component -1..=1).
pub fn spread_w(d: (i32, i32, i32)) -> f32 {
    let base = match d.1 {
        1 => SPREAD_UP,
        -1 => SPREAD_DOWN,
        _ => SPREAD_SIDE,
    };
    let comps = d.0.abs() + d.1.abs() + d.2.abs();
    base * [0.0, 1.0, 0.6, 0.35][comps as usize]
}
