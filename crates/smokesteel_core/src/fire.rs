//! Fire: one rule for every flammable voxel, in the world and in loose bodies. A voxel whose heat passes its
//! material's `ignite` starts burning with `fuel` seconds of fuel. While it burns it needs air (a voxel walled in on
//! every side only smoulders), chars black, and heats its neighbours — most above it, least below — up to the flame's
//! heat, so fire climbs walls and creeps along floors at a pace set by the materials' numbers. It also heats loose
//! objects, people and the world cells it licks. Fluids with `douse` put it out. A voxel whose fuel is spent is gone,
//! and the structure rule decides what falls.

use crate::thermal::FixMap;

use crate::attention::{Att, Eye, Plume, FAR_FIRES_PER_TICK, PLUME_CELL_M, PLUME_S};
use crate::game::{Game, Light};
use crate::heat::Heated;
use crate::material::material;
use crate::math::{v3, V3};
use crate::thermal::FACE;
use crate::world::{idx, in_bounds, xyz, VS};

/// Fire ticks between attention passes (which burning cells are far).
pub const CLASS_EVERY: u32 = 5;

/// Seconds between fire steps.
pub const FIRE_TICK: f32 = 0.1;
/// Heat-transfer coefficient (W/m²·K, at the game's heat pace) of a burning voxel's flame on a neighbour's face:
/// above it (the flame rises), beside it, below it. A flame at `FLAME_T` gives `h·face·(FLAME_T − T)`: a cold
/// neighbour takes heat fast, one near the flame temperature hardly any.
pub const H_UP: f32 = 2100.0;
pub const H_SIDE: f32 = 790.0;
pub const H_DOWN: f32 = 53.0;
/// A flame as an ignition source for gas (°C): the flame itself is far hotter than what it passes to a solid
/// neighbour (`FLAME_T`), so it lights hydrogen or carbon monoxide that drifts into it.
pub const PILOT_T: f32 = 1000.0;
/// How long a blast's fireball plays on what is around it (s), and its radius over the blast's: the ball of burning
/// gas reaches past the crater the blast carves.
pub const FIREBALL_S: f32 = 0.1;
pub const FIREBALL_R: f32 = 1.6;
/// Farthest a blast's fireball flashes surfaces (m), whatever its size.
pub const FLASH_MAX_M: f32 = 4.0;
/// Flame temperature (°C): what fire can heat things up to (ignites wood and cloth, below wood's 600 °C char-away
/// point so a flame lights its neighbours rather than vaporising them; softens nothing structural,
/// never melts steel or fuses sand).
pub const FLAME_T: f32 = 500.0;
/// Burn mark of a loose piece's burnt-out cell (ash): it no longer catches and drops off with its batch.
pub const ASH: u8 = 15;
/// Longest a burnt-out cell waits on a loose piece before its batch drops (s).
pub const ASH_S: f32 = 1.0;
/// Heat per second flames give a person standing in them, and the most they can reach.
pub const FLAME_CHAR: f32 = 3.0;
pub const FLAME_CHAR_MAX: f32 = 4.0;
/// A voxel with no air beside it burns this much slower and spreads nothing.
pub const SMOULDER: f32 = 0.2;
/// What one burning voxel gives the air per second (litres; see `gas`): with air, carbon dioxide, steam and soot,
/// and the heat that carries them up; smouldering without air, carbon monoxide.
pub const BURN_CO2: f32 = 6.0;
pub const BURN_STEAM: f32 = 3.0;
/// Share of an area weapon's fireball radius that flashes bare ground (`blast_ignite`).
pub const AREA_BARE: f32 = 0.3;
/// Melting point (°C) under which a fireball's flash still heats what cannot burn (ice, wax, plastics). Everything
/// else that cannot burn (brick, stone, concrete, soil, metal) takes only a soot mark: a 0.3 s fireball warms it
/// millimetres deep, and listing those cells as hot (a kiln: ~13k, stepped for seconds and carried by every falling
/// piece) was the heat step's whole cost after a blast (play-test 8, user: "why heat thousands of voxels?").
pub const FLASH_MELT: f32 = 300.0;

/// Does a fireball's flash heat this material (else it only soots it)?
#[inline]
pub fn flash_heats(m: u8) -> bool {
    let mt = crate::material::material(m);
    mt.ignite > 0.0 || mt.melt < FLASH_MELT
}
pub const BURN_SMOKE: f32 = 1.0;
pub const SMOULDER_CO: f32 = 3.0;
/// Char that means burnt through (support counts the cell as damaged); block fires char up to `BLOCK_CHAR`.
pub const BURNT_THROUGH: u8 = 15;
pub const BLOCK_CHAR: u8 = 14;
/// Oxygen factor under which a flame goes out (the air never quite reaches the cut-off when burning slows with it).
pub const SMOTHER_O2: f32 = 0.06;
/// Air one burning voxel uses up per second (litres): what its carbon dioxide, steam and soot displace.
pub const BURN_AIR: f32 = BURN_CO2 + BURN_STEAM + BURN_SMOKE;
pub const PLUME_K: f32 = 400.0;
/// Flames need oxygen: how hard a fire burns in air of breathable share `b` (`Game::breathable`): fully above 0.7,
/// out below 0.45 (was 0.8 / 0.66: a fire's own exhaust round it choked it, so a big wooden thing in a room smouldered
/// for many minutes; a sealed room still puts a fire out).
pub fn oxygen_factor(b: f32) -> f32 {
    ((b - 0.45) / 0.25).clamp(0.0, 1.0)
}
/// Char a fire leaves on whatever it touched (burn channel, 15 = black): the surface layer next to a flame is
/// scorched in step with how far the flame has burnt, and the layer under a voxel that burnt away is left at this.
pub const SCORCH_LAYER: u8 = 9;
/// Most burning voxels stepped per tick (the rest wait their turn).
const BUDGET: usize = 2000;
/// Cells put out for the work of one that burns.
const SPENT_PER_CELL: usize = 2;
/// Most block fires started from one per-block count (`burn_world`).
const BLOCKS_PER_PASS: usize = 6;
/// A cell's place in a fixed sample of cells.
fn cell_mix(k: usize) -> u64 {
    (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40
}
/// Block fires whose surface goes a step darker, or out, in one tick.
const CHARRED_PER_TICK: usize = 6;
/// Ticks the block fires' step is spread over (a fire tick is six; the cells have the first): a house on fire took one
/// frame in six to 20 ms, the others had nothing to do.
const BLOCK_SHARES: usize = 4;
/// A list of burning cells this long is made in one fire tick and sorted in the next.
const ORDER_APART: usize = 40_000;
/// Burning cells past which a fire's smoke goes to plume clouds instead of the gas grid (and back under `OFF`).
pub const BIG_FIRE_ON: usize = 6000;
pub const BIG_FIRE_OFF: usize = 4000;
/// Height (m) over a fire's exhaust that must be clear, every cell, for open sky (the exhaust is then not simulated).
pub const OPEN_SKY_M: f32 = 8.0;
/// Plume column size (m).
pub const FIRE_COL_M: f32 = 6.0;
/// Flames farther than this (m) from the ear make no sound.
pub const FIRE_HEAR_M: f32 = 60.0;

/// A big fire's smoke column (`Game::clouds` draws it).
#[derive(Clone, Debug)]
pub struct FireCol {
    pub key: (i32, i32),
    pub at: V3,
    pub top: f32,
    /// Smoke per second (burning cells' worth), smoothed.
    pub rate: f32,
    pub seen: f32,
}
/// Burning cells of loose pieces stepped a fire tick before they take turns (`burn_bodies`).
const BODY_BUDGET: usize = 3000;

const NB6: [(i32, i32, i32); 6] = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];

/// Flame conductance (W/K) onto the face of a neighbour `dy` above (1), below (-1) or beside (0) a burning voxel.
fn spread_ha(dy: i32) -> f32 {
    FACE * match dy {
        1 => H_UP,
        -1 => H_DOWN,
        _ => H_SIDE,
    }
}

/// How much of a fireball's heat reaches `d` from the centre of a ball of radius `r`: all of it in the inner 60 %,
/// fading to nothing at the edge.
fn fireball_edge(d: f32, r: f32) -> f32 {
    ((1.0 - d / r.max(1e-3)) * 2.5).clamp(0.0, 1.0)
}

fn cell_pos_of(k: usize) -> V3 {
    let (x, y, z) = xyz(k);
    center(x, y, z)
}

fn center(x: i32, y: i32, z: i32) -> V3 {
    v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)
}

impl Game {
    /// Whether anything is burning (world voxels or loose bodies).
    /// Every burning world cell: lit cells and the burning surface of block fires (tests, debug).
    pub fn burning_cells(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.fires.keys().copied().collect();
        for b in self.blocks.on.values() {
            v.extend(b.surf.iter().map(|s| s.0));
        }
        v
    }

    pub fn any_fire(&self) -> bool {
        !self.fires.is_empty() || !self.blocks.on.is_empty() || self.bodies.iter().any(|b| !b.fire.is_empty())
    }

    /// Columns that stopped smoking fade out.
    fn fade_fire_cols(&mut self, tick: f32) {
        let now = self.now;
        for c in &mut self.fire_cols {
            if now - c.seen > 0.5 {
                c.rate *= 0.97f32.powf(tick * 30.0);
            }
        }
        self.fire_cols.retain(|c| c.rate > 5.0);
    }

    pub(crate) fn update_fires(&mut self, dt: f32) {
        self.fire_t += dt;
        let tick = FIRE_TICK;
        if self.fire_t < FIRE_TICK {
            self.block_share(tick);
            return;
        }
        // (longer steps than 1/60 s: what is left of the last fire tick's turn)
        while !self.blocks.turn.is_empty() || !self.blocks.take.is_empty() {
            self.block_share(tick);
        }
        self.fire_t = (self.fire_t - FIRE_TICK).min(FIRE_TICK);
        if !self.any_fire() {
            self.fire_lights.clear();
            self.blocks.flames.clear();
            self.blocks.exhaust.clear();
            self.fire_fx(&[]);
            // the smoke columns of a fire that is out (or was resolved far away) still fade: they hung in the sky
            // for good once the last burning cell was gone
            self.fade_fire_cols(tick);
            return;
        }
        // flame points (where a burning voxel meets air) heat what is around them
        let mut flames: Vec<V3> = Vec::new();
        self.burn_world(tick, &mut flames);
        self.burn_bodies(tick, &mut flames);
        self.fire_clock.end_tick(self.now);
        self.flames_heat(tick, &flames);
        self.fire_fx(&flames);
    }

    /// Step burning world voxels.
    fn burn_world(&mut self, tick: f32, flames: &mut Vec<V3>) {
        let _t = crate::bodies::Tdbg::new("fi_world");
        // over budget: the next `BUDGET` in cell order, so a region burns through together (spread evenly, every
        // part of a big fire draws the air down at once and most of it smothers). The order is sorted once a pass,
        // not every tick (a house fire lists 240k cells: that sort was most of the fire step); fires lit since wait
        // for the next pass.
        // attention: far cells go to the resolve queue (charred and put out, a few thousand a tick, with a stand-in
        // plume), hidden ones burn fast-forwarded; only what is near and in view burns at its own pace
        if !self.detail_on(crate::detail::FIRE_CELLS) {
            self.fires_to_blocks(BLOCKS_PER_PASS);
        }
        let eye = self.eye();
        if eye.big {
            self.fire_class_n += 1;
            if self.fire_class_n >= CLASS_EVERY || self.fire_far.is_empty() && self.fire_class_n == 1 {
                self.fire_class_n = 0;
                let _t = crate::bodies::Tdbg::new("fw_far");
                // (many cells: a share a pass, turn about)
                let share = ((self.fires.len() / 20_000).max(1) as u64).next_power_of_two().min(16);
                self.fire_turn = self.fire_turn.wrapping_add(1);
                let turn = self.fire_turn & (share - 1);
                self.fire_far = self.fires.keys().copied().filter(|&k| cell_mix(k) & (share - 1) == turn && eye.class(cell_pos_of(k)) == Att::Far).collect();
                self.fire_far.sort_unstable();
            }
            self.resolve_far_fires(&eye);
        } else {
            self.fire_far.clear();
        }
        self.resolved.fire_queue = self.fire_far.len() as u32;
        // a big fire (more cells than one step takes) is counted per block every half second: blocks with enough
        // burning cells burn as one (the per-step count only sees the cells it steps)
        self.blocks.count_n += 1;
        if self.fires.len() > BUDGET && self.blocks.count_n >= 5 {
            self.blocks.count_n = 0;
            let tn = crate::bodies::Tdbg::new("fw_count");
            // (a fixed sample of a big fire's cells: counting them all was up to 20 ms)
            let step = ((self.fires.len() / 20_000).max(1) as u64).next_power_of_two().min(16);
            let mut per: crate::coarse::FxMap<crate::blockfire::BKey, u32> = Default::default();
            for &k in self.fires.keys().filter(|&&k| cell_mix(k) & (step - 1) == 0) {
                let (x, y, z) = xyz(k);
                *per.entry(crate::blockfire::bkey(x, y, z)).or_insert(0) += step as u32;
            }
            drop(tn);
            let mut take: Vec<crate::blockfire::BKey> = per.into_iter().filter(|&(_, n)| n >= crate::blockfire::TAKE).map(|(k, _)| k).collect();
            take.sort_unstable();
            // at most `BLOCKS_PER_PASS` a pass (the rest are counted again in half a second): a village fire took ~50
            // blocks at once, ~2 ms each, a 107 ms step (2026-12-18)
            take.truncate(BLOCKS_PER_PASS);
            self.blocks.take = take;
        }
        let to = crate::bodies::Tdbg::new("fw_order");
        let n = self.fires.len().saturating_sub(self.fire_far.len());
        let keys: Vec<usize> = if n > BUDGET {
            // (`usize::MAX`: made, not sorted yet)
            if self.fire_scan == usize::MAX {
                self.fire_order.sort_unstable();
                self.fire_scan = 0;
            } else if self.fire_scan >= self.fire_order.len() {
                self.fire_order = self.fires.keys().copied().collect();
                if self.fire_order.len() > ORDER_APART {
                    self.fire_scan = usize::MAX;
                } else {
                    self.fire_order.sort_unstable();
                    self.fire_scan = 0;
                }
            }
            // (a cell whose time is up costs little: more of them a tick, so a big fire is out when it should be)
            let from = self.fire_scan.min(self.fire_order.len());
            let (mut end, mut work) = (from, 0);
            while end < self.fire_order.len() && work < BUDGET * SPENT_PER_CELL {
                work += if self.fire_clock.spent(cell_pos_of(self.fire_order[end]), self.now, 1.0) { 1 } else { SPENT_PER_CELL };
                end += 1;
            }
            let ks: Vec<usize> = self.fire_order[from..end].iter().copied().filter(|k| self.fires.contains_key(k)).collect();
            if self.fire_scan != usize::MAX {
                self.fire_scan = end;
            }
            ks
        } else {
            self.fire_order.clear();
            self.fire_scan = 0;
            self.fires.keys().copied().collect()
        };
        drop(to);
        let tc = crate::bodies::Tdbg::new("fw_cells");
        let base = (n as f32 / BUDGET as f32).max(1.0);
        let life_scale = if self.bulk { crate::fireclock::BULK_LIFE } else { 1.0 };
        let mut spent: Vec<usize> = Vec::new();
        let mut hidden = 0u32;
        let mut out: Vec<usize> = Vec::new();
        let mut heat: Vec<(usize, f32)> = Vec::new();
        let mut scorch: Vec<(usize, u8)> = Vec::new();
        let mut exhaust: Vec<(V3, u8, f32)> = Vec::new();
        let mut smothered: Vec<usize> = Vec::new();
        let mut per_block: FixMap<crate::blockfire::BKey, u32> = FixMap::default();
        for k in keys {
            let m = self.world.mat[k];
            let mt = material(m);
            if m == 0 || mt.ignite <= 0.0 {
                out.push(k);
                continue;
            }
            let (x, y, z) = xyz(k);
            if self.blocks.covers(x, y, z) {
                // its block burns as one now
                out.push(k);
                continue;
            }
            *per_block.entry(crate::blockfire::bkey(x, y, z)).or_insert(0) += 1;
            let att = eye.class(center(x, y, z));
            if att == Att::Far {
                // waits in the resolve queue
                continue;
            }
            if att == Att::Hidden {
                hidden += 1;
            }
            let ph = self.fire_clock.phase(center(x, y, z), self.now, base, life_scale);
            if ph.out {
                // time is up: charred and out, cooled under its ignition point so leftover heat cannot relight it
                spent.push(k);
                continue;
            }
            let scale = base * Eye::rate(att);
            let mut air = None;
            let mut near: [(usize, f32); 6] = [(0, 0.0); 6];
            let mut nn = 0;
            for &(dx, dy, dz) in &NB6 {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if !in_bounds(nx, ny, nz) {
                    continue;
                }
                let j = idx(nx, ny, nz);
                if self.world.mat[j] == 0 {
                    if air.is_none() || dy == 1 {
                        air = Some((dx, dy, dz));
                    }
                } else {
                    near[nn] = (j, spread_ha(dy) * scale * ph.spread);
                    nn += 1;
                }
            }
            // starved of oxygen it burns slower, spreads less, and goes out: its room's air (`roomair`), one number per
            // enclosed space, drawn down by what burns in it
            let ap = match air {
                Some((dx, dy, dz)) => center(x, y, z) + v3(dx as f32, dy as f32, dz as f32) * VS,
                None => center(x, y, z),
            };
            let o2 = oxygen_factor(self.fire_breathe(ap, BURN_AIR * scale, tick));
            if o2 <= SMOTHER_O2 {
                smothered.push(k);
                continue;
            }
            for e in &mut near[..nn] {
                e.1 *= o2;
            }
            let burn = if air.is_some() { tick * scale * o2 } else { tick * scale * SMOULDER } * ph.burn;
            if air.is_some() {
                // (smoke columns of a big fire; a small fire's smoke is its `fire_fx` puffs)
                exhaust.push((ap, crate::gas::gas::SMOKE, BURN_SMOKE * tick * scale * o2));
            }
            let left = self.fires.get(&k).copied().unwrap_or(0.0) - burn;
            // no air: it smoulders, and the heat stays put instead of spreading
            if air.is_some() {
                heat.extend_from_slice(&near[..nn]);
            }
            if let Some((dx, dy, dz)) = air {
                // a dying fire shows fewer flames (a fixed share per cell, so the same ones stay lit)
                if ph.show >= 1.0 || crate::world::hash(x, y, z) < ph.show {
                    let p = center(x, y, z) + v3(dx as f32, dy as f32, dz as f32) * (VS * 0.6);
                    flames.push(p);
                }
            }
            // char toward black as the fuel goes
            let ch = ((1.0 - left.max(0.0) / mt.fuel.max(0.1)) * 15.0).round().clamp(0.0, 15.0) as u8;
            let ch = ch / 3 * 3;
            if ch > self.world.burn[k] {
                self.world.burn[k] = ch;
                self.world.mark_dirty(x, y, z);
            }
            if air.is_some() {
                let sc = (ch * 2 / 3).min(SCORCH_LAYER) / 3 * 3;
                if sc > 0 {
                    scorch.extend(near[..nn].iter().map(|&(j, _)| (j, sc)));
                }
            }
            if left <= 0.0 {
                out.push(k);
                self.burn_out_world(k);
            } else {
                self.fires.insert(k, left);
            }
        }
        drop(tc);
        let ta = crate::bodies::Tdbg::new("fw_apply");
        self.resolved.hidden_fires = hidden;
        for k in out {
            self.fires.remove(&k);
        }
        for k in spent {
            self.put_out_world(k);
        }
        for (j, sc) in scorch {
            self.scorch_world(j, sc);
        }
        for (j, ha) in heat {
            self.flame_world(j, FLAME_T, ha, tick);
        }
        drop(ta);
        let tb = crate::bodies::Tdbg::new("fw_burn");
        // a block with enough burning cells burns as one from now on (`blockfire`)
        // (a few a tick, in cell order: the rest are counted again next tick; a street catching at once was 44 ms)
        let mut take: Vec<crate::blockfire::BKey> = per_block.into_iter().filter(|&(_, n)| n >= crate::blockfire::TAKE).map(|(k, _)| k).collect();
        take.sort_unstable();
        take.truncate(BLOCKS_PER_PASS);
        self.blocks.take.append(&mut take);
        // the block fires' own step comes in the ticks after this one (`block_share`); their flames and smoke of the last
        // one are drawn now
        flames.append(&mut self.blocks.flames);
        exhaust.append(&mut self.blocks.exhaust);
        self.blocks.turn = self.blocks.on.keys().copied().collect();
        // (some have to wait a tick: the same ones every run; the last come first)
        self.blocks.turn.sort_unstable_by(|a, b| b.cmp(a));
        self.blocks.share = 0;
        drop(tb);
        // a big fire's smoke rises as plume clouds per column (`Game::clouds`), not through the 20 cm gas grid:
        // the grid is for leaks, rooms and small fires (round 4 step 3: cell size by the event's size)
        // `zone_size` under load: smaller fires count as big, in coarser columns
        let zl = self.gov.get(crate::governor::knob::ZONE_SIZE).max(0.25);
        let (on, off, col) = (BIG_FIRE_ON as f32 * zl, BIG_FIRE_OFF as f32 * zl, FIRE_COL_M / zl);
        let burning = (self.fires.len() + self.blocks.cells()) as f32;
        let big = if self.fire_big { burning > off } else { burning > on };
        self.fire_big = big;
        if big {
            let mut cols: FixMap<(i32, i32), (V3, f32, f32)> = FixMap::default();
            for (p, s, l) in exhaust {
                if s == crate::gas::gas::SMOKE {
                    let k = ((p.x / col).floor() as i32, (p.z / col).floor() as i32);
                    let e = cols.entry(k).or_insert((V3::ZERO, 0.0, f32::MIN));
                    e.0 += p * l;
                    e.1 += l;
                    e.2 = e.2.max(p.y);
                }
            }
            for (k, (sum, l, top)) in cols {
                let rate = l / tick.max(1e-4);
                let at = sum * (1.0 / l.max(1e-6));
                match self.fire_cols.iter_mut().find(|c| c.key == k) {
                    Some(c) => {
                        c.at = c.at + (at - c.at) * 0.2;
                        c.top = c.top.max(top);
                        c.rate += (rate - c.rate) * 0.3;
                        c.seen = self.now;
                    }
                    None => self.fire_cols.push(FireCol { key: k, at, top, rate: rate * 0.3, seen: self.now }),
                }
            }
        }
        self.fade_fire_cols(tick);
        for k in smothered {
            if self.fires.remove(&k).is_some() {
                let mt = material(self.world.mat[k]);
                self.events.log(self.now, "Fire", "smothered", cell_pos_of(k), || format!("{} went out: not enough oxygen", mt.name));
            }
        }
    }

    /// Finish far fires (attention `Far`): up to `FAR_FIRES_PER_TICK` queued cells are charred black and put out, no
    /// gas, heat or flames; each burnt spot keeps a stand-in plume smoking for `PLUME_S`. A cell that came back into
    /// the bubble before its turn burns normally again (it is skipped here and picked up by the near step).
    fn resolve_far_fires(&mut self, eye: &Eye) {
        let _t = crate::bodies::Tdbg::new("fi_far");
        let take = self.fire_far.len().min(FAR_FIRES_PER_TICK);
        if take == 0 {
            return;
        }
        let batch: Vec<usize> = self.fire_far.drain(..take).collect();
        for k in batch {
            let Some(left) = self.fires.get(&k).copied() else { continue };
            let p = cell_pos_of(k);
            if eye.class(p) != Att::Far {
                continue;
            }
            self.fires.remove(&k);
            self.resolved.fires += 1;
            if self.world.mat[k] != 0 && self.world.burn[k] < 15 {
                self.world.burn[k] = 15;
                let (x, y, z) = xyz(k);
                self.world.mark_dirty(x, y, z);
            }
            let k_ = (left / 5.0).clamp(0.2, 1.0);
            match self.plumes.iter_mut().find(|q| q.p.dist_sq(p) < PLUME_CELL_M * PLUME_CELL_M) {
                Some(q) => {
                    q.t = PLUME_S;
                    q.k = (q.k + 0.002 * k_).min(1.0);
                }
                None => self.plumes.push(Plume { p, t: PLUME_S, k: 0.15 }),
            }
        }
    }

    /// Stand-in plumes of resolved far fires: column puffs (effects) thinning out over `PLUME_S`.
    pub(crate) fn update_plumes(&mut self, dt: f32) {
        if self.plumes.is_empty() {
            self.resolved.plumes = 0;
            return;
        }
        let mut ps = std::mem::take(&mut self.plumes);
        // (`PLUME_S` is the life of the fire it stands for and `ENDS[GAS]` after it)
        for q in &mut ps {
            q.t -= dt;
            // drawn as a cloud (`Game::clouds`), no puffs
        }
        ps.retain(|q| q.t > 0.0);
        self.resolved.plumes = ps.len() as u32;
        self.plumes = ps;
    }

    /// Light block `k` as a block fire (`blockfire`): its burning cells and their heat go to it. False if it already
    /// burns, holds nothing that burns, or its fire is spent.
    pub(crate) fn light_block(&mut self, k: crate::blockfire::BKey) -> bool {
        use crate::blockfire::{bcentre, scan, BlockFire, B};
        if self.blocks.on.contains_key(&k) || self.blocks.barren.contains(&k) || self.fire_clock.spent(bcentre(k), self.now, 1.0) {
            return false;
        }
        let Some((fuel, mut surf, mut layer)) = scan(&self.world, k) else {
            self.blocks.barren.insert(k);
            return false;
        };
        // wet cells do not burn until they have dried (their water boils off in the heat rule first)
        if !self.moist.wet.is_empty() {
            surf.retain(|s| !self.moist.wet.contains_key(&s.0));
            layer = surf.iter().map(|s| material(self.world.mat[s.0]).fuel).sum();
            if surf.is_empty() {
                return false;
            }
        }
        if !self.fires.is_empty() || !self.heat.is_empty() {
            for y in k.1 * B..(k.1 + 1) * B {
                for z in k.2 * B..(k.2 + 1) * B {
                    for x in k.0 * B..(k.0 + 1) * B {
                        if !in_bounds(x, y, z) {
                            continue;
                        }
                        let i = idx(x, y, z);
                        if self.fires.remove(&i).is_some() || material(self.world.mat[i]).ignite > 0.0 {
                            self.heat.remove(&i);
                        }
                    }
                }
            }
        }
        self.blocks.pre.remove(&k);
        let inv = (crate::blockfire::TAKE as f32 / surf.len() as f32).clamp(0.08, 1.0);
        self.blocks.on.insert(k, BlockFire { fuel, total: fuel, surf, layer, burnt: 0.0, char_lv: 0, inv, wet: 0.0 });
        self.blocks.lit += 1;
        true
    }

    /// One fire tick of the block fires: burn by exposed surface on the fire clock and the room's air, char the
    /// surface in steps, burn the surface layer away when its fuel is spent, flame points, smoke, and spread to the
    /// blocks around (`blockfire`).
    fn block_share(&mut self, tick: f32) {
        if self.blocks.turn.is_empty() && self.blocks.take.is_empty() {
            return;
        }
        let left = BLOCK_SHARES.saturating_sub(self.blocks.share).max(1);
        self.blocks.share += 1;
        let n = self.blocks.take.len().div_ceil(left);
        for k in self.blocks.take.drain(..n).collect::<Vec<_>>() {
            self.light_block(k);
        }
        let n = self.blocks.turn.len() - self.blocks.turn.len().div_ceil(left);
        let mut keys = self.blocks.turn.split_off(n);
        keys.reverse();
        keys.retain(|k| self.blocks.on.contains_key(k));
        let last = self.blocks.turn.is_empty() && self.blocks.take.is_empty();
        let (mut flames, mut exhaust) = (std::mem::take(&mut self.blocks.flames), std::mem::take(&mut self.blocks.exhaust));
        let life_scale = if self.bulk { crate::fireclock::BULK_LIFE } else { 1.0 };
        self.burn_blocks(tick, keys, last, &mut flames, &mut exhaust, life_scale);
        (self.blocks.flames, self.blocks.exhaust) = (flames, exhaust);
    }

    /// The step of block fires `keys`, a share of them (`last`: the fire tick's last share).
    fn burn_blocks(&mut self, tick: f32, keys: Vec<crate::blockfire::BKey>, last: bool, flames: &mut Vec<V3>, exhaust: &mut Vec<(V3, u8, f32)>, life_scale: f32) {
        let _t = crate::bodies::Tdbg::new("fi_blocks");
        use crate::blockfire::{bcentre, spread_w, DIRS, FLAMES, LIGHT_PER_TICK};
        if self.blocks.on.is_empty() {
            self.blocks.pre.clear();
            return;
        }
        let now = self.now;
        let rot = (now * 2.0) as usize;
        let mut done: Vec<(crate::blockfire::BKey, &'static str)> = Vec::new();
        let mut peel: Vec<crate::blockfire::BKey> = Vec::new();
        let mut chars: Vec<crate::blockfire::BKey> = Vec::new();
        let mut spread: Vec<(crate::blockfire::BKey, f32)> = Vec::new();
        let air_pt = |i: usize, d: u8, k: f32| {
            let (x, y, z) = xyz(i);
            let (dx, dy, dz) = DIRS[d as usize];
            center(x, y, z) + v3(dx as f32, dy as f32, dz as f32) * (VS * k)
        };
        let eye = self.eye();
        for k in keys {
            // past the bubble (attention Far) a block fire is finished at once: charred, out, a stand-in plume
            if eye.big && eye.class(bcentre(k)) == Att::Far {
                let c = bcentre(k);
                self.resolved.fires += self.blocks.on[&k].surf.len() as u64;
                match self.plumes.iter_mut().find(|q| q.p.dist_sq(c) < PLUME_CELL_M * PLUME_CELL_M) {
                    Some(q) => {
                        q.t = PLUME_S;
                        q.k = (q.k + 0.02).min(1.0);
                    }
                    None => self.plumes.push(Plume { p: c, t: PLUME_S, k: 0.15 }),
                }
                done.push((k, ""));
                continue;
            }
            let (n, wet_out, ap) = {
                let b = &self.blocks.on[&k];
                let (i, d) = b.surf[(rot * 31) % b.surf.len()];
                (b.surf.len(), b.wet > (b.surf.len() / 10 + 5) as f32, air_pt(i, d, 1.0))
            };
            if wet_out {
                done.push((k, "doused"));
                continue;
            }
            let ph = self.fire_clock.phase(bcentre(k), now, n as f32, life_scale);
            if ph.out {
                // (it burns no more; the char on its cells is work of its own, some blocks a tick)
                if done.len() < CHARRED_PER_TICK.div_ceil(BLOCK_SHARES) {
                    done.push((k, ""));
                }
                continue;
            }
            let inv = self.blocks.on[&k].inv;
            let o2 = oxygen_factor(self.fire_breathe(ap, BURN_AIR * n as f32 * inv, tick));
            if o2 <= SMOTHER_O2 {
                done.push((k, "smothered"));
                continue;
            }
            let b = self.blocks.on.get_mut(&k).unwrap();
            b.inv = (b.inv + tick * o2 / crate::blockfire::GROW_S).min(1.0);
            let inv = b.inv;
            let burn = tick * o2 * ph.burn * n as f32 * inv;
            b.fuel -= burn;
            b.burnt += burn;
            let f = (b.burnt / b.layer.max(1e-3)).min(1.0);
            let ch = (((f * 15.0) as u8).max(b.char_lv) / 3 * 3).min(BLOCK_CHAR);
            if ch > b.char_lv && chars.len() < CHARRED_PER_TICK.div_ceil(BLOCK_SHARES) {
                b.char_lv = ch;
                chars.push(k);
            }
            if b.burnt >= b.layer || b.fuel <= 0.0 {
                // (out of fuel too: the last layer still burns away; the rescan then finds nothing and it is done)
                peel.push(k);
            }
            // flames: a fixed spread of surface cells, turning over slowly; fewer as it dies down
            let shown = ((FLAMES as f32 * ph.show * inv).ceil() as usize).min(n);
            for j in 0..shown {
                let (i, d) = b.surf[(j * n / FLAMES.max(1) + rot) % n];
                flames.push(air_pt(i, d, 0.6));
            }
            exhaust.push((ap, crate::gas::gas::SMOKE, BURN_SMOKE * tick * o2 * n as f32 * inv));
            if ph.spread > 0.0 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            if (dx, dy, dz) != (0, 0, 0) {
                                spread.push(((k.0 + dx, k.1 + dy, k.2 + dz), tick * o2 * ph.spread * inv * spread_w((dx, dy, dz))));
                            }
                        }
                    }
                }
            }
        }
        for k in chars {
            let (lv, cells): (u8, Vec<usize>) = {
                let b = &self.blocks.on[&k];
                (b.char_lv, b.surf.iter().map(|s| s.0).collect())
            };
            for i in cells {
                self.scorch_world(i, lv);
            }
        }
        // the surface layer's fuel is spent: it stays charred black and the fire works on into the wood behind it
        // (no cells removed: whole layers burning away cut houses into dozens of falling pieces that cost far more than
        // the fire; small fires, cell by cell, still burn through); out when the block's fuel is gone
        for k in peel {
            let b = self.blocks.on.get_mut(&k).unwrap();
            if b.fuel <= 0.0 {
                done.push((k, ""));
            } else {
                b.burnt = 0.0;
                b.layer = b.layer.min(b.fuel);
            }
        }
        for (k, why) in done {
            let Some(b) = self.blocks.on.remove(&k) else { continue };
            let lv = if why.is_empty() { BLOCK_CHAR } else { b.char_lv.min(BLOCK_CHAR) };
            for (i, _) in b.surf {
                self.scorch_world(i, lv);
                // what it burnt against is scorched too
                let (x, y, z) = xyz(i);
                for &(dx, dy, dz) in &NB6 {
                    if in_bounds(x + dx, y + dy, z + dz) {
                        self.scorch_world(idx(x + dx, y + dy, z + dz), SCORCH_LAYER.min(lv));
                    }
                }
            }
            if !why.is_empty() {
                self.events.log(now, "Fire", why, bcentre(k), || format!("block fire {why}"));
            }
        }
        // spread: progress toward each neighbour; the ones that get there light (nearest the eye first, a few a tick)
        for (nb, a) in spread {
            if !self.blocks.on.contains_key(&nb) && !self.blocks.barren.contains(&nb) {
                *self.blocks.pre.entry(nb).or_insert(0.0) += a;
            }
        }
        let eye = self.cam_pos;
        let mut ready: Vec<(f32, crate::blockfire::BKey)> = self.blocks.pre.iter().filter(|(_, &v)| v >= 1.0).map(|(&k, _)| (bcentre(k).dist_sq(eye), k)).collect();
        ready.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, nb) in ready.iter().take(LIGHT_PER_TICK.div_ceil(BLOCK_SHARES)) {
            if !self.light_block(nb) {
                self.blocks.pre.remove(&nb);
            }
        }
        if !last {
            return;
        }
        // progress fades where nothing burns beside it any more
        self.blocks.pre.retain(|_, v| {
            *v -= 0.05 * tick;
            *v > 0.0
        });
    }

    /// Raise the char on world voxel `j` to `to` (never lowers it).
    pub(crate) fn scorch_world(&mut self, j: usize, to: u8) {
        if self.world.mat[j] > 1 && self.world.burn[j] < to {
            self.world.burn[j] = to;
            let (x, y, z) = xyz(j);
            self.world.mark_dirty(x, y, z);
        }
    }

    /// A burning world voxel whose fire clock ran out: charred black, out, and cooled under its ignition point.
    pub(crate) fn put_out_world(&mut self, k: usize) {
        if self.fires.remove(&k).is_none() {
            return;
        }
        let mt = material(self.world.mat[k]);
        if self.world.mat[k] != 0 && self.world.burn[k] < 15 {
            self.world.burn[k] = 15;
            let (x, y, z) = xyz(k);
            self.world.mark_dirty(x, y, z);
        }
        if let Some(e) = self.heat.get_mut(&k) {
            *e = e.min(mt.ignite * 0.8);
        }
    }

    /// A world voxel's fuel is spent: it crumbles to ash and smoke, and whatever it held up is checked.
    fn burn_out_world(&mut self, k: usize) {
        let (x, y, z) = xyz(k);
        let p = center(x, y, z);
        if self.fx.rng.f() < 0.4 {
            self.fx.dust(p, [0.16, 0.14, 0.13], 2, 0.03, 0.2);
        }
        self.sheet_loss(k);
        self.world.clear_cell(k);
        self.heat.remove(&k);
        // the layer it burnt against keeps the char, and flammable cells it laid bare catch: the char front moves into
        // the wood instead of waiting for the flames beside it to heat the next layer (thick wood burnt for minutes)
        for &(dx, dy, dz) in &NB6 {
            if in_bounds(x + dx, y + dy, z + dz) {
                let j = idx(x + dx, y + dy, z + dz);
                self.scorch_world(j, SCORCH_LAYER);
                let mt = material(self.world.mat[j]);
                if mt.ignite > 0.0 && mt.fuel > 0.0 && !self.fires.contains_key(&j) && !self.blocks.covers(x + dx, y + dy, z + dz) {
                    self.fires.insert(j, mt.fuel);
                    let t = self.heat.get(&j).copied().unwrap_or(f32::MIN);
                    self.heat.insert(j, t.max(mt.ignite));
                }
            }
        }
        self.wake_near(p, 0.3);
        self.stab_t = self.stab_t.max(0.3);
    }

    /// Step burning cells of loose bodies (same rule, in the body's own grid; flames also heat the world).
    fn burn_bodies(&mut self, tick: f32, flames: &mut Vec<V3>) {
        let _t = crate::bodies::Tdbg::new("fi_bodies");
        let now = self.now;
        let mut split: Vec<u32> = Vec::new();
        let mut world_heat: Vec<V3> = Vec::new();
        // budget: over `BODY_BUDGET` burning body cells each steps on every `stride`th fire tick with that much more
        // burn and heat (a collapsed burning house is ~90k cells on 250 pieces: stepping all was most of the fire
        // step); hidden pieces burn fast-forwarded like world fires
        let total: usize = self.bodies.iter().filter(|b| b.zones.is_none()).map(|b| b.fire.len()).sum();
        let stride = total.div_ceil(BODY_BUDGET).max(1);
        let phase = (now / FIRE_TICK).round() as usize;
        let eye = self.eye();
        let tick0 = tick;
        let amb = self.ambient;
        for bi in 0..self.bodies.len() {
            if self.bodies[bi].fire.is_empty() {
                continue;
            }
            // the fire clock of where the piece is (a piece falling off a burning house shares the house's clock)
            let life_scale = if self.bulk { crate::fireclock::BULK_LIFE } else { 1.0 };
            let ph = self.fire_clock.phase(self.bodies[bi].pos, now, self.bodies[bi].fire.len() as f32, life_scale);
            let since = self.body_burns_since(self.bodies[bi].id, self.bodies[bi].pos);
            if ph.out || now - since > crate::ends::ENDS[crate::ends::FIRE].secs {
                let big = self.outskirts.is_some();
                let b = &mut self.bodies[bi];
                for k in b.fire.keys().copied().collect::<Vec<_>>() {
                    if b.gb[k] < 12 {
                        b.gb[k] = 12;
                    }
                }
                b.fire.clear();
                if big {
                    // (as in the world: what no longer glows cools at once)
                    b.heat.retain(|_, e| *e >= crate::heat::GLOW_FROM);
                }
                b.zones = None;
                b.rev = b.rev.wrapping_add(1);
                continue;
            }
            // big burning pieces burn by zones (`burnzone`): one step per zone instead of per cell
            if self.bodies[bi].zones.is_none() && (self.bodies[bi].fire.len() > crate::burnzone::ZONE_ON || !self.detail_on(crate::detail::FIRE_CELLS)) {
                crate::burnzone::zone_body(&mut self.bodies[bi], amb);
            }
            if self.bodies[bi].zones.is_some() {
                let tz = tick0 * Eye::rate(eye.class(self.bodies[bi].pos)) * ph.burn;
                let gas = &self.gas;
                let zt = crate::burnzone::tick_zones(&mut self.bodies[bi], tz, amb, &|p| gas.intake_air(p));
                world_heat.extend_from_slice(&zt.flames);
                flames.extend(zt.flames);
                if zt.gone {
                    split.push(self.bodies[bi].id);
                }
                continue;
            }
            let tick = tick0 * stride as f32 * Eye::rate(eye.class(self.bodies[bi].pos)) * ph.burn;
            let b = &mut self.bodies[bi];
            let keys: Vec<usize> = b.fire.keys().copied().filter(|&k| stride == 1 || (k + phase) % stride == 0).collect();
            let mut heat: Vec<(usize, f32)> = Vec::new();
            let mut gone = false;
            for k in keys {
                let m = b.gm[k];
                let mt = material(m);
                if m == 0 || mt.ignite <= 0.0 {
                    b.fire.remove(&k);
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let mut air = None;
                // "up" is the world's up, whatever way the body lies
                let up_l = b.q.conj().rot(V3::Y);
                for &(dx, dy, dz) in &NB6 {
                    let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                    let up = v3(dx as f32, dy as f32, dz as f32).dot(up_l);
                    let wdy = if up > 0.5 { 1 } else if up < -0.5 { -1 } else { 0 };
                    if b.get(nx, ny, nz) == 0 {
                        if air.is_none() || wdy == 1 {
                            air = Some(v3(dx as f32, dy as f32, dz as f32));
                        }
                    } else {
                        heat.push((b.idx(nx, ny, nz), spread_ha(wdy) * ph.spread));
                    }
                }
                let ch0 = (((1.0 - (b.fire.get(&k).copied().unwrap_or(0.0) - tick).max(0.0) / mt.fuel.max(0.1)) * 15.0).round().clamp(0.0, 15.0) as u8) / 3 * 3;
                let sc = if air.is_some() { (ch0 * 2 / 3).min(SCORCH_LAYER) / 3 * 3 } else { 0 };
                let out_now = b.fire.get(&k).copied().unwrap_or(0.0) - tick <= 0.0 && air.is_some();
                let sc = if out_now { SCORCH_LAYER } else { sc };
                if sc > 0 {
                    for &(dx, dy, dz) in &NB6 {
                        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                        if b.get(nx, ny, nz) != 0 {
                            let j = b.idx(nx, ny, nz);
                            if b.gb[j] < sc {
                                b.gb[j] = sc;
                                b.rev = b.rev.wrapping_add(1);
                            }
                        }
                    }
                }
                let burn = if air.is_some() { tick } else { tick * SMOULDER };
                let left = b.fire.get(&k).copied().unwrap_or(0.0) - burn;
                if let Some(a) = air.filter(|_| ph.show >= 1.0 || crate::world::hash(x, y, z) < ph.show) {
                    let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS) + a * (VS * 0.6));
                    flames.push(p);
                    world_heat.push(p);
                }
                let ch = (((1.0 - left.max(0.0) / mt.fuel.max(0.1)) * 15.0).round().clamp(0.0, 15.0) as u8) / 3 * 3;
                if ch > b.gb[k] {
                    b.gb[k] = ch;
                    b.rev = b.rev.wrapping_add(1);
                }
                if left <= 0.0 {
                    // burnt out: ash, dropped with the rest of the batch below; flammable cells it touched catch (the
                    // char front moves in, as in the world)
                    for &(dx, dy, dz) in &NB6 {
                        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                        let nm = b.get(nx, ny, nz);
                        if nm != 0 {
                            let j = b.idx(nx, ny, nz);
                            let nt = material(nm);
                            if nt.ignite > 0.0 && nt.fuel > 0.0 && b.gb[j] != ASH && !b.fire.contains_key(&j) {
                                b.fire.insert(j, nt.fuel);
                            }
                        }
                    }
                    b.fire.remove(&k);
                    if b.gb[k] != ASH {
                        b.gb[k] = ASH;
                        b.rev = b.rev.wrapping_add(1);
                    }
                    if b.ash.is_empty() {
                        b.ash_t = now;
                    }
                    b.ash.push(k);
                } else {
                    b.fire.insert(k, left);
                }
            }
            // ash drops off in batches: a twelfth of the piece, or a second after the first cell burnt out
            let b = &mut self.bodies[bi];
            if !b.ash.is_empty() && (b.ash.len() as f32 * 12.0 >= b.m || now - b.ash_t >= ASH_S) {
                for k in std::mem::take(&mut b.ash) {
                    b.gm[k] = 0;
                    b.heat.remove(&k);
                    b.fire.remove(&k);
                }
                b.rev = b.rev.wrapping_add(1);
                gone = true;
            }
            for (j, ha) in heat {
                if self.bodies[bi].gb[j] != ASH {
                    gone |= self.flame_body(bi, j, FLAME_T, ha, tick) == Heated::Changed;
                }
            }
            if gone {
                // (no wake: a piece at rest losing ash stays put; the split makes any parts that come apart, awake)
                split.push(self.bodies[bi].id);
            }
        }
        // body flames heat the world cells they lick
        for p in world_heat {
            let (x, y, z) = p.cell();
            for &(dx, dy, dz) in &[(0, 0, 0), (0, 1, 0), (0, -1, 0)] {
                if in_bounds(x + dx, y + dy, z + dz) {
                    self.flame_world(idx(x + dx, y + dy, z + dz), FLAME_T, spread_ha(0), FIRE_TICK * stride as f32);
                }
            }
        }
        for id in split {
            self.split_body(id);
        }
    }

    /// Flames heat loose bodies and people next to them (world fires set crates and vegetables alight).
    fn flames_heat(&mut self, tick: f32, flames: &[V3]) {
        let _t = crate::bodies::Tdbg::new("fi_heat");
        if flames.is_empty() {
            return;
        }
        // bodies: bin flames at 0.5 m so each body only looks at flames near it
        let mut bins: FixMap<(i32, i32, i32), Vec<V3>> = FixMap::default();
        for &p in flames {
            bins.entry(((p.x * 2.0).floor() as i32, (p.y * 2.0).floor() as i32, (p.z * 2.0).floor() as i32)).or_default().push(p);
        }
        let mut hits: Vec<(usize, usize)> = Vec::new();
        for (bi, b) in self.bodies.iter().enumerate() {
            let r = b.rad + VS;
            let (x0, y0, z0) = (((b.pos.x - r) * 2.0).floor() as i32, ((b.pos.y - r) * 2.0).floor() as i32, ((b.pos.z - r) * 2.0).floor() as i32);
            let (x1, y1, z1) = (((b.pos.x + r) * 2.0).floor() as i32, ((b.pos.y + r) * 2.0).floor() as i32, ((b.pos.z + r) * 2.0).floor() as i32);
            // (a tower's top has a box of a billion bins, a fire a few hundred: whichever is less is gone through. Any fire
            // anywhere while one fell froze the game for seconds)
            let boxed = (x1 - x0 + 1) as i64 * (y1 - y0 + 1) as i64 * (z1 - z0 + 1) as i64;
            let near: Vec<&Vec<V3>> = if boxed > bins.len() as i64 {
                bins.iter().filter(|(k, _)| k.0 >= x0 && k.0 <= x1 && k.1 >= y0 && k.1 <= y1 && k.2 >= z0 && k.2 <= z1).map(|(_, l)| l).collect()
            } else {
                (y0..=y1).flat_map(|y| (z0..=z1).flat_map(move |z| (x0..=x1).map(move |x| (x, y, z)))).filter_map(|k| bins.get(&k)).collect()
            };
            for &p in near.into_iter().flatten() {
                if p.dist_sq(b.pos) > r * r {
                    continue;
                }
                // the cells around the flame point in the body's grid
                let l = b.to_grid(p);
                let (cx, cy, cz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
                for &(dx, dy, dz) in NB6.iter().chain(std::iter::once(&(0, 0, 0))) {
                    if b.get(cx + dx, cy + dy, cz + dz) != 0 {
                        hits.push((bi, b.idx(cx + dx, cy + dy, cz + dz)));
                    }
                }
            }
        }
        hits.sort_unstable();
        hits.dedup();
        let mut changed: Vec<u32> = Vec::new();
        for (bi, k) in hits {
            if self.flame_body(bi, k, FLAME_T, spread_ha(0), tick) == Heated::Changed {
                changed.push(self.bodies[bi].id);
            }
        }
        changed.dedup();
        for id in changed {
            self.split_body(id);
        }
        // people standing in flames
        let mut burns: Vec<(usize, V3)> = Vec::new();
        for (ci, c) in self.chars.iter().enumerate() {
            let cc = c.center();
            if let Some(&p) = flames.iter().find(|p| {
                let d = v3(p.x - cc.x, 0.0, p.z - cc.z);
                d.len_sq() < 0.3 * 0.3 && p.y > cc.y - 1.2 && p.y < cc.y + 0.9
            }) {
                burns.push((ci, p));
            }
        }
        for (ci, p) in burns {
            self.heat_char(ci, p, 0.12, FLAME_CHAR * tick, FLAME_CHAR_MAX);
        }
    }

    /// Flames, soot and crackle for a sample of the flame points, and lights for the biggest clusters.
    fn fire_fx(&mut self, flames: &[V3]) {
        let _t = crate::bodies::Tdbg::new("fi_fx");
        let n = flames.len();
        let shown = n.div_ceil(4).min(18);
        for s in 0..shown {
            let p = flames[(s * 7919 + self.fx.rng.below(n.max(1))) % n];
            self.fx.fire(p, 1, 0.8, false);
            if self.fx.rng.f() < 0.35 {
                self.fx_smoke(p + v3(0.0, 0.06, 0.0), 1, 0.05, crate::fluids::SmokeKind::Soot);
            }
        }
        // sound: only flames in earshot count, the level eases toward them and fades out after the fire; crackles
        // from the nearest flame, and a low roar once a fire is big
        let ear = self.fx.ear;
        let mut heard = 0usize;
        let mut best = (f32::MAX, self.fire_ear);
        for &p in flames {
            let d = p.dist_sq(ear);
            if d < FIRE_HEAR_M * FIRE_HEAR_M {
                heard += 1;
            }
            if d < best.0 {
                best = (d, p);
            }
        }
        self.fire_ear = best.1;
        let want = if heard > 0 { (0.04 + heard as f32 * 0.002).min(0.22) } else { 0.0 };
        self.fire_loud += (want - self.fire_loud) * if want > self.fire_loud { 0.5 } else { 0.15 };
        if self.fire_loud > 0.01 && self.now - self.crackle_t > 0.18 {
            self.crackle_t = self.now;
            let (vol, at) = (self.fire_loud, self.fire_ear);
            let f = 1800.0 + self.fx.rng.f() * 1400.0;
            self.fx.at(at, |fx| fx.noise(vol, crate::fx::Filter::High, f, 0.05));
            if vol > 0.12 {
                let r = 90.0 + self.fx.rng.f() * 60.0;
                self.fx.at(at, |fx| fx.noise(0.3, crate::fx::Filter::Low, r, (vol - 0.1) * 0.5));
            }
        }
        // lights: 0.6 m bins, biggest first
        let mut bins: FixMap<(i32, i32, i32), (V3, f32)> = FixMap::default();
        for &p in flames {
            let e = bins.entry(((p.x / 0.6).floor() as i32, (p.y / 0.6).floor() as i32, (p.z / 0.6).floor() as i32)).or_insert((V3::ZERO, 0.0));
            e.0 += p;
            e.1 += 1.0;
        }
        let mut v: Vec<(V3, f32)> = bins.into_values().map(|(s, c)| (s / c, c)).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v.truncate(4);
        self.fire_lights = v;
    }

    /// Lights from burning voxels (flicker each frame).
    pub fn fire_light_list(&self, out: &mut Vec<Light>) {
        for (k, &(p, c)) in self.fire_lights.iter().enumerate() {
            let f = 0.8 + 0.2 * (self.now * 17.0 + k as f32 * 2.3).sin() * (self.now * 7.3 + k as f32).cos();
            out.push(Light { pos: p + v3(0.0, 0.15, 0.0), color: [1.0, 0.55, 0.2], intensity: (0.35 + c.sqrt() * 0.1).min(1.4) * f, range: (1.2 + c.sqrt() * 0.25).min(4.5), ..Default::default() });
        }
    }

    /// Fluid particle at `p` with `douse` > 0 puts out fire in the cells around it (world and bodies); returns
    /// whether it hit fire.
    pub(crate) fn douse_at(&mut self, p: V3, douse: f32) -> bool {
        let (x, y, z) = p.cell();
        let mut hit = false;
        for &(dx, dy, dz) in NB6.iter().chain(std::iter::once(&(0, 0, 0))) {
            if !in_bounds(x + dx, y + dy, z + dz) {
                continue;
            }
            let k = idx(x + dx, y + dy, z + dz);
            if let Some(b) = self.blocks.on.get_mut(&crate::blockfire::bkey(x + dx, y + dy, z + dz)) {
                b.wet += douse;
                hit = true;
            }
            if self.fires.contains_key(&k) && self.fx.rng.f() < douse {
                self.fires.remove(&k);
                self.heat.remove(&k);
                hit = true;
            }
        }
        for b in &mut self.bodies {
            if b.fire.is_empty() || b.pos.dist_sq(p) > (b.rad + VS) * (b.rad + VS) {
                continue;
            }
            let l = b.to_grid(p);
            let (cx, cy, cz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
            for &(dx, dy, dz) in NB6.iter().chain(std::iter::once(&(0, 0, 0))) {
                let (nx, ny, nz) = (cx + dx, cy + dy, cz + dz);
                if nx < 0 || ny < 0 || nz < 0 || nx >= b.w || ny >= b.h || nz >= b.d {
                    continue;
                }
                let k = b.idx(nx, ny, nz);
                if b.fire.contains_key(&k) {
                    b.fire.remove(&k);
                    b.heat.remove(&k);
                    hit = true;
                }
            }
        }
        if hit && self.fx.rng.f() < 0.5 {
            self.fx_smoke(p + v3(0.0, 0.05, 0.0), 1, 0.04, crate::fluids::SmokeKind::Steam);
        }
        hit
    }

    /// A blast's fireball: everything within `r` of the centre sees a flame at `tf` with coefficient `h` for
    /// `FIREBALL_S` seconds, fading over the outer part of the ball: what burns catches, metal barely warms.
    /// `area`: an area weapon (`Tool::detail` 1) flashes bare ground (what cannot burn) only in the crater core
    /// (`AREA_BARE` of the ball): a 0.3 s fireball warms soil a few millimetres deep, and listing every 5 cm ground
    /// cell it touched was most of a barrage's heat work (~700k cells).
    pub(crate) fn blast_ignite(&mut self, c: V3, r: f32, tf: f32, h: f32, area: bool) {
        if tf <= 0.0 || h <= 0.0 {
            return;
        }
        // the flash reaches surfaces 4 m out at most (a heavy missile's 7 m ball read 24 M cells: 15-27 ms); past that
        // the fire and heat spread from what it lit
        let r = r.min(FLASH_MAX_M);
        let rr = (r / VS).ceil() as i32;
        let (cx, cy, cz) = c.cell();
        // under load (`heat_floor` knob) the flash on what cannot burn only reaches the inner part of the ball: a
        // barrage would otherwise list hundreds of thousands of warm soil cells; what burns is still lit all the way
        let bare_r = r * self.gov.get(crate::governor::knob::HEAT_FLOOR) * if area { AREA_BARE } else { 1.0 };
        // the ball's box (and a one-cell border) read once: the surface test looks at neighbours there
        let lo = [cx - rr - 1, cy - rr - 1, cz - rr - 1];
        let n = 2 * rr + 3;
        let mut mat = vec![0u8; (n * n * n) as usize];
        self.world.mat.read_box(lo, [n, n, n], &mut mat);
        let at = |x: i32, y: i32, z: i32| (x + n * (z + n * y)) as usize;
        let mut lit: Vec<(usize, f32)> = Vec::new();
        let mut soot: Vec<(usize, u8)> = Vec::new();
        // a big ball (a heavy missile's is 7 m: 24 M cells) flashes every `st`th cell each way, each taking the heat of
        // the cells it stands for along the surface (st²); the heat rule spreads it from there
        let st = (((n * n * n) as f32 / 4.0e6).cbrt().ceil() as i32).max(1);
        let h = h * (st * st) as f32;
        // a layer at a time on every core, joined in layer order
        let mut found: Vec<(i32, Vec<(usize, f32)>, Vec<(usize, u8)>)> = (1..n - 1).step_by(st as usize).map(|ly| (ly, Vec::new(), Vec::new())).collect();
        crate::pool::par_each(&mut found, |_, (ly, lit, soot)| {
            let ly = *ly;
            for lz in (1..n - 1).step_by(st as usize) {
                for lx in (1..n - 1).step_by(st as usize) {
                    let i = at(lx, ly, lz);
                    if mat[i] == 0 {
                        continue;
                    }
                    let (x, y, z) = (lo[0] + lx, lo[1] + ly, lo[2] + lz);
                    let d = center(x, y, z).dist(c);
                    if d > r || !in_bounds(x, y, z) {
                        continue;
                    }
                    let heats = flash_heats(mat[i]);
                    if d > bare_r && !heats {
                        continue;
                    }
                    // the fireball plays on surfaces: a cell buried in the wall (no open face) is not touched by it
                    let (sy, sz) = ((n * n) as usize, n as usize);
                    if mat[i - 1] != 0 && mat[i + 1] != 0 && mat[i - sz] != 0 && mat[i + sz] != 0 && mat[i - sy] != 0 && mat[i + sy] != 0 {
                        continue;
                    }
                    if heats {
                        lit.push((idx(x, y, z), d));
                    } else {
                        // soot, darker toward the middle (a few cells around the sample it stands for)
                        let lv = ((1.0 - d / r) * 2.0 + 1.0) as u8 * 3;
                        soot.push((idx(x, y, z), lv.min(SCORCH_LAYER)));
                    }
                }
            }
        });
        for (_, l, s) in found {
            lit.extend(l);
            soot.extend(s);
        }
        for (k, d) in lit {
            self.flame_world(k, tf, h * FACE * fireball_edge(d, r), FIREBALL_S);
        }
        for (k, lv) in soot {
            self.scorch_world(k, lv);
        }
        // by id: a body splitting (or burning away) changes the list under us
        let near: Vec<u32> = self.bodies.iter().filter(|b| b.pos.dist(c) <= r + b.rad).map(|b| b.id).collect();
        for id in near {
            let Some(bi) = self.bodies.iter().position(|b| b.id == id) else { continue };
            if self.bodies[bi].is_cold() {
                // a cold piece thaws only if it holds something the flash heats
                if !self.bodies[bi].cold.as_ref().is_some_and(|c| c.has_any(flash_heats)) {
                    continue;
                }
                self.bodies[bi].thaw();
            }
            let b = &self.bodies[bi];
            let cand: Vec<(usize, f32)> = (0..b.gm.len())
                .filter(|&k| b.gm[k] != 0 && flash_heats(b.gm[k]))
                .filter(|&k| {
                    let (x, y, z) = b.cell_of(k);
                    [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(a, bb, e)| b.get(x + a, y + bb, z + e) == 0)
                })
                .filter_map(|k| {
                    let (x, y, z) = b.cell_of(k);
                    let d = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)).dist(c);
                    (d < r).then_some((k, d))
                })
                .collect();
            let mut changed = false;
            for (k, d) in cand {
                changed |= self.flame_body(bi, k, tf, h * FACE * fireball_edge(d, r), FIREBALL_S) == Heated::Changed;
            }
            if changed {
                self.split_body(id);
            }
        }
    }
}

// ---------- debug ----------

use crate::probe::{body_mark, cell_pos, world_mark, CounterDef, FieldDef, Mark as PMark, Ramp, SystemDebug, Target, View};

fn dbg_fuel(g: &Game, v: &View, out: &mut Vec<PMark>) {
    for (&k, &f) in g.fires.iter() {
        if out.len() < v.budget && v.sees(cell_pos(k)) {
            out.push(world_mark(k, f));
        }
    }
    for b in &g.bodies {
        for (&k, &f) in b.fire.iter() {
            let m = body_mark(b, k, f);
            if out.len() < v.budget && v.sees(m.p) {
                out.push(m);
            }
        }
    }
}

fn dbg_char(g: &Game, v: &View, out: &mut Vec<PMark>) {
    let r = (v.r / VS).ceil() as i32;
    let (cx, cy, cz) = v.c.cell();
    let r = r.min(80);
    for y in (cy - r).max(crate::world::Y_MIN)..cy + r {
        for z in cz - r..cz + r {
            for x in cx - r..cx + r {
                let k = idx(x, y, z);
                let b = g.world.burn[k];
                if b > 0 && g.world.mat[k] != 0 && out.len() < v.budget && v.sees(cell_pos(k)) {
                    out.push(world_mark(k, b as f32));
                }
            }
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    match t {
        Target::World(k) => {
            let mt = material(g.world.mat[k]);
            if mt.ignite > 0.0 {
                out.push(("ignites at".into(), format!("{:.0} °C · {:.0} s of fuel per voxel", mt.ignite, mt.fuel)));
            }
            if let Some(f) = g.fires.get(&k) {
                out.push(("burning".into(), format!("{f:.1} s of fuel left")));
            }
            if g.world.burn[k] > 0 {
                out.push(("char".into(), format!("{}/15", g.world.burn[k])));
            }
        }
        Target::Body(bi, k) => {
            if let Some(f) = g.bodies[bi].fire.get(&k) {
                out.push(("burning".into(), format!("{f:.1} s of fuel left")));
            }
        }
        Target::Particle(_) => {}
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Fire",
    bit: crate::probe::sys::FIRE,
    fields: &[
        FieldDef { id: "fuel", name: "Burning (fuel left)", unit: "s", lo: 0.0, hi: 10.0, ramp: Ramp::Seq, sample: dbg_fuel },
        FieldDef { id: "char", name: "Char / soot", unit: "0..15", lo: 0.0, hi: 15.0, ramp: Ramp::Seq, sample: dbg_char },
    ],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "burning world voxels", unit: "", get: |g| g.fires.len() as f32 },
        CounterDef { name: "burning body cells", unit: "", get: |g| g.bodies.iter().map(|b| b.fire.len()).sum::<usize>() as f32 },
    ],
    inspect: dbg_inspect,
};

/// Near flames (drawn as flame cards on burning surfaces): nothing past this (m) from the camera.
pub const FLAME_NEAR_M: f32 = 40.0;
/// At most this many flame cards a frame (nearest first).
pub const FLAME_CARDS: usize = 480;
/// Burning faces are merged into one card per bin of this size (m); about 2 in 3 bins show one (a sheet of evenly
/// spaced cards read as a tiled wall of flame).
const FLAME_BIN: f32 = 0.5;

/// One flame card: where it stands (on the burning face), the face's outward normal (a card on a wall lies along
/// the wall; one on a floor or top turns to the camera), its height and width (m) and its strength (0..1).
#[derive(Clone, Copy, Debug)]
pub struct FlameSpot {
    pub at: V3,
    pub n: V3,
    pub h: f32,
    pub w: f32,
    pub k: f32,
}

impl Game {
    /// Flame cards for the burning surfaces near the camera: world fire cells, block fires' burning faces and
    /// loose pieces' fire cells, merged per 30 cm bin (a bigger bin of fire is a taller flame), nearest
    /// `FLAME_CARDS`. No sim state: the look only (the plume's flame tongues carry fires past `FLAME_NEAR_M`).
    pub fn flame_spots(&self, out: &mut Vec<FlameSpot>) {
        /// World fire cells looked at.
        const FLAME_SAMPLES: usize = 3_000;
        let _t = crate::bodies::Tdbg::new("flame_spots");
        out.clear();
        let cam = self.cam_pos;
        let far2 = FLAME_NEAR_M * FLAME_NEAR_M;
        // (sum of positions, sum of normals, weight) per bin and facing (up / ±x / ±z)
        type Bins = FixMap<(i32, i32, i32, u8), (V3, V3, f32)>;
        let mut bins: Bins = FixMap::default();
        let add = |p: V3, n: V3, k: f32, bins: &mut Bins| {
            if p.dist_sq(cam) > far2 {
                return;
            }
            let face = if n.y > 0.5 { 0 } else if n.x.abs() > n.z.abs() { 1 + (n.x > 0.0) as u8 } else { 3 + (n.z > 0.0) as u8 };
            // a wall's fire is binned twice as tall: one flame runs up it, not a stack of rows
            let by = if face == 0 { FLAME_BIN } else { FLAME_BIN * 2.0 };
            let key = ((p.x / FLAME_BIN).floor() as i32, (p.y / by).floor() as i32, (p.z / FLAME_BIN).floor() as i32, face);
            let e = bins.entry(key).or_insert((V3::ZERO, V3::ZERO, 0.0));
            e.0 = e.0 + p * k;
            e.1 = e.1 + n * k;
            e.2 += k;
        };
        // the face a burning world cell burns on: the first open side (up first)
        let open = |x: i32, y: i32, z: i32| -> Option<(i32, i32, i32)> {
            crate::blockfire::DIRS[..5].iter().copied().find(|&(dx, dy, dz)| self.world.get(x + dx, y + dy, z + dz) == 0)
        };
        let half = VS * 0.5;
        // a big fire: a fixed sample of its cells stands for all (the bins only need where)
        let share = |n: usize| (n / FLAME_SAMPLES).max(1);
        let pick = |k: usize, step: usize| step == 1 || (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40 as u64 & 0xFFFF < (65_536 / step) as u64;
        let step = share(self.fires.len());
        for &k in self.fires.keys() {
            if !pick(k, step) {
                continue;
            }
            let (x, y, z) = xyz(k);
            let c = center(x, y, z);
            if c.dist_sq(cam) > far2 {
                continue;
            }
            if let Some((dx, dy, dz)) = open(x, y, z) {
                let n = v3(dx as f32, dy as f32, dz as f32);
                add(c + n * half, n, step as f32, &mut bins);
            }
        }
        let reach = FLAME_NEAR_M + crate::blockfire::B as f32 * VS;
        for (&bk, b) in &self.blocks.on {
            if crate::blockfire::bcentre(bk).dist_sq(cam) > reach * reach {
                continue;
            }
            // the involved share of the surface burns (it grows from where it lit); a dying fire burns lower
            let n = ((b.surf.len() as f32 * b.inv).ceil() as usize).min(b.surf.len());
            let k = (b.fuel / b.total.max(1e-3)).sqrt().clamp(0.3, 1.0);
            // a sample of its faces stands for all (a 1 m block holds up to ~2400; the bins only need where): every
            // `step`-th, weighted by `step` (walking all of them was 1-3 ms a frame in a village inferno)
            let step = (n / 48).max(1);
            let k = k * step as f32;
            for &(i, d) in b.surf[..n].iter().step_by(step) {
                if d == 5 {
                    continue;
                }
                let (x, y, z) = xyz(i);
                let (dx, dy, dz) = crate::blockfire::DIRS[d as usize];
                let n = v3(dx as f32, dy as f32, dz as f32);
                add(center(x, y, z) + n * half, n, k, &mut bins);
            }
        }
        for b in &self.bodies {
            if b.fire.is_empty() || b.pos.dist_sq(cam) > (FLAME_NEAR_M + b.rad).powi(2) {
                continue;
            }
            let step = share(b.fire.len() * 4);
            for &k in b.fire.keys() {
                if !pick(k as usize, step) {
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let Some(&(dx, dy, dz)) = crate::blockfire::DIRS[..5].iter().find(|&&(dx, dy, dz)| b.get(x + dx, y + dy, z + dz) == 0) else {
                    continue;
                };
                let n = b.q.rot(v3(dx as f32, dy as f32, dz as f32));
                add(b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)) + n * half, n, step as f32, &mut bins);
            }
        }
        let mut v: Vec<(f32, FlameSpot)> = bins
            .into_iter()
            .filter_map(|(key, (s, ns, n))| {
                // which bins flame is fixed per bin (no flicker); a lone small fire always shows
                let hsh = (key.0.wrapping_mul(73856093) ^ key.1.wrapping_mul(19349663) ^ key.2.wrapping_mul(83492791)) as u32;
                if n > 6.0 && (hsh.wrapping_mul(2654435761) >> 24) > 170 {
                    return None;
                }
                // jittered along the face by the bin's hash, so the cards do not line up in a grid
                let j = ((hsh >> 8) & 255) as f32 / 255.0 - 0.5;
                let jy = ((hsh >> 16) & 255) as f32 / 255.0 - 0.5;
                let at = s * (1.0 / n) + if key.3 == 0 { v3(j, 0.0, jy) * (FLAME_BIN * 0.5) } else if key.3 <= 2 { v3(0.0, jy * 0.3, j * FLAME_BIN * 0.5) } else { v3(j * FLAME_BIN * 0.5, jy * 0.3, 0.0) };
                let nl = ns.dist_sq(V3::ZERO).sqrt();
                let nrm = if nl > 1e-4 { ns * (1.0 / nl) } else { v3(0.0, 1.0, 0.0) };
                // a lone burning cell: a 30 cm lick; a full 50 cm bin of faces (~100): a ~1.5 m flame
                let r = n.sqrt();
                let tall = if key.3 == 0 { 1.0 } else { 1.4 };
                let spot = FlameSpot { at, n: nrm, h: (0.25 + r * 0.13).min(1.6) * tall, w: (0.18 + r * 0.035).min(0.55), k: (0.4 + r * 0.06).min(1.0) };
                Some((at.dist_sq(cam), spot))
            })
            .collect();
        if v.len() > FLAME_CARDS {
            v.select_nth_unstable_by(FLAME_CARDS, |a, b| a.0.total_cmp(&b.0));
            v.truncate(FLAME_CARDS);
        }
        out.extend(v.into_iter().map(|(_, s)| s));
    }
}
