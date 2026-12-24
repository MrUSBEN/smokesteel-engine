//! Room air (user, 2026-12-17: "gas only on demand"): a fire's oxygen is one number per enclosed space, not a 3D gas
//! grid. When a flame asks for air, the space around it is found once by a flood over 20 cm air cells (the gas grid's
//! cells and face rule, so a 5 cm wall closes a face). If the space is open sky, or bigger than `ROOM_MAX` cells
//! (about 50 m³: a hall counts as open), the fire has all the air it wants. Otherwise the space is a room: its
//! breathable share falls as its fires burn (litres a second over the room's volume) and slowly comes back through
//! leaks. Rooms nobody asked about for `ROOM_KEEP` seconds are forgotten once aired, and any world edit inside one forgets it
//! (a blown-out wall opens the room). Smoke is drawn by the fire's puffs and clouds; no gas cells are made.

use std::collections::VecDeque;

use crate::thermal::FixMap;

use crate::gas::{gcell, GC};
use crate::math::V3;
use crate::world::World;

/// Most 20 cm cells a room may have (8 L each): past it the space is open.
pub const ROOM_MAX: usize = 6000;
/// Seconds a room is kept after its last use.
pub const ROOM_KEEP: f32 = 5.0;
/// Share of the spent air a room gets back per second (leaks under doors, through cracks).
pub const LEAK: f32 = 0.003;
/// Height (voxels) over the asking cell that, all clear, is open sky (8 m).
const SKY_VOX: i32 = 160;
/// Litres in one cell.
const CELL_L: f32 = crate::gas::CELL_L;

#[derive(Clone, Debug)]
pub struct Room {
    pub cells: u32,
    pub vol_l: f32,
    /// Breathable share of its air (1 = fresh).
    pub air: f32,
    pub used: f32,
    /// An edit touched it: found again (keeping its air) the next time a flame asks.
    pub dirty: bool,
    /// When it was found (a dirty room is found again at most once a second: char marks edit a burning room
    /// every tick).
    pub at: f32,
    /// Its cells' box (gas cells, inclusive): an edit in it makes it dirty.
    pub lo: (i32, i32, i32),
    pub hi: (i32, i32, i32),
}

/// Which room a cell is in: `OPEN` = open air.
const OPEN: u32 = 0;

#[derive(Default)]
pub struct RoomAir {
    pub rooms: FixMap<u32, Room>,
    cell: FixMap<(i32, i32, i32), u32>,
    next: u32,
    /// Rooms an edit made stale: (box, air, when): a room found again inside one keeps its spent air (a fire burning
    /// its own walls edits the room every tick).
    stale: Vec<((i32, i32, i32), (i32, i32, i32), f32, f32)>,
    /// Edits waiting to clear the open-air cells near them (once a second).
    pending: Vec<((i32, i32, i32), (i32, i32, i32))>,
    purge_t: f32,
    /// Floods run (debug, tests).
    pub floods: u32,
}

impl RoomAir {
    pub fn clear(&mut self) {
        self.rooms.clear();
        self.cell.clear();
        self.stale.clear();
    }

    /// Breathable share of the air at `p` (1 outside any known room).
    pub fn air_at(&self, p: V3) -> f32 {
        match self.cell.get(&gcell(p)) {
            Some(&id) if id != OPEN => self.rooms.get(&id).map_or(1.0, |r| r.air),
            _ => 1.0,
        }
    }

    /// The room (or open air) of the air cell at gas cell `c`, found now if not known. `None`: not an air cell.
    pub fn room_of(&mut self, w: &World, c: (i32, i32, i32), now: f32) -> Option<u32> {
        if let Some(&id) = self.cell.get(&c) {
            let Some(r) = self.rooms.get_mut(&id) else { return Some(id) };
            r.used = now;
            if !r.dirty || now - r.at < 1.0 {
                return Some(id);
            }
            // walls changed: find the space again; it keeps its spent air unless it opened up
            let (lo, hi, air) = (r.lo, r.hi, r.air);
            self.rooms.remove(&id);
            self.cell.retain(|_, v| *v != id);
            self.stale.push((lo, hi, air, now));
            if open_share(w, c) <= 0.0 {
                return None;
            }
            return Some(self.flood(w, c, now));
        }
        if open_share(w, c) <= 0.0 {
            return None;
        }
        Some(self.flood(w, c, now))
    }

    fn flood(&mut self, w: &World, c: (i32, i32, i32), now: f32) -> u32 {
        self.floods += 1;
        let sky = |q: (i32, i32, i32)| {
            let (x, y, z) = (q.0 * GC + GC / 2, q.1 * GC + GC - 1, q.2 * GC + GC / 2);
            (1..=SKY_VOX).all(|h| w.get(x, y + h, z) == 0)
        };
        if sky(c) {
            self.cell.insert(c, OPEN);
            return OPEN;
        }
        let mut seen: Vec<(i32, i32, i32)> = vec![c];
        let mut set: crate::thermal::FixSet<(i32, i32, i32)> = crate::thermal::FixSet::from_iter([c]);
        let mut q = VecDeque::from([c]);
        let mut open = false;
        'f: while let Some(a) = q.pop_front() {
            for (d, ax, s) in [((1, 0, 0), 0, 1), ((-1, 0, 0), 0, -1), ((0, 1, 0), 1, 1), ((0, -1, 0), 1, -1), ((0, 0, 1), 2, 1), ((0, 0, -1), 2, -1)] {
                let b = (a.0 + d.0, a.1 + d.1, a.2 + d.2);
                if set.contains(&b) {
                    continue;
                }
                // the face between a and b, worked out from the lower cell
                let lo = if s > 0 { a } else { b };
                if face_open(w, lo, ax) <= 0.0 {
                    continue;
                }
                if let Some(&id) = self.cell.get(&b) {
                    // reached a known space: this is part of it
                    if id == OPEN {
                        open = true;
                        break 'f;
                    }
                }
                set.insert(b);
                seen.push(b);
                if seen.len() > ROOM_MAX || (d.1 == 1 && sky(b)) {
                    open = true;
                    break 'f;
                }
                q.push_back(b);
            }
        }
        if open {
            // every cell it reached is open air too: the next flame there costs nothing
            for s in seen {
                self.cell.insert(s, OPEN);
            }
            return OPEN;
        }
        self.next = self.next.wrapping_add(1).max(1);
        let id = self.next;
        let (mut lo, mut hi) = (c, c);
        for &s in &seen {
            lo = (lo.0.min(s.0), lo.1.min(s.1), lo.2.min(s.2));
            hi = (hi.0.max(s.0), hi.1.max(s.1), hi.2.max(s.2));
            self.cell.insert(s, id);
        }
        let n = seen.len();
        let air = self
            .stale
            .iter()
            .filter(|s| c.0 >= s.0 .0 && c.0 <= s.1 .0 && c.1 >= s.0 .1 && c.1 <= s.1 .1 && c.2 >= s.0 .2 && c.2 <= s.1 .2)
            .map(|s| s.2)
            .fold(1.0f32, f32::min);
        let vol: f32 = seen.iter().map(|&s| open_share(w, s)).sum::<f32>() * CELL_L;
        self.rooms.insert(id, Room { cells: n as u32, vol_l: vol.max(CELL_L), air, used: now, dirty: false, at: now, lo, hi });
        id
    }

    /// A fire in room `id` used `litres` of its air.
    pub fn breathe(&mut self, id: u32, litres: f32) {
        if id == OPEN {
            return;
        }
        if let Some(r) = self.rooms.get_mut(&id) {
            r.air = (r.air - litres / r.vol_l.max(1.0)).max(0.0);
        }
    }

    /// Leaks, forgetting unused rooms, and rooms an edit touched (`edits`: changed voxel boxes, min/max voxel).
    pub fn step(&mut self, dt: f32, now: f32, edits: &[((i32, i32, i32), (i32, i32, i32))]) {
        let mut gone: Vec<u32> = Vec::new();
        for (&id, r) in self.rooms.iter_mut() {
            r.air += (1.0 - r.air) * (LEAK * dt).min(1.0);
            let hit = edits.iter().any(|&(a, b)| {
                let (a, b) = ((a.0 / GC - 1, a.1 / GC - 1, a.2 / GC - 1), (b.0 / GC + 1, b.1 / GC + 1, b.2 / GC + 1));
                a.0 <= r.hi.0 && b.0 >= r.lo.0 && a.1 <= r.hi.1 && b.1 >= r.lo.1 && a.2 <= r.hi.2 && b.2 >= r.lo.2
            });
            if hit {
                r.dirty = true;
            } else if now - r.used > ROOM_KEEP && r.air > 0.98 {
                // (a room whose air is still spent is kept: a smothered fire's room stays stale until it airs)
                gone.push(id);
            }
        }
        self.stale.retain(|s| now - s.3 < ROOM_KEEP);
        if !gone.is_empty() {
            for id in &gone {
                self.rooms.remove(id);
            }
            self.cell.retain(|_, id| *id == OPEN || !gone.contains(id));
        }
        // open-air cells near an edit are found again (a wall built round them closes them in); all of them past a cap
        if self.cell.len() > 200_000 {
            self.cell.retain(|_, id| *id != OPEN);
        } else {
            self.pending.extend(edits.iter().map(|&(a, b)| ((a.0 / GC - 1, a.1 / GC - 1, a.2 / GC - 1), (b.0 / GC + 1, b.1 / GC + 1, b.2 / GC + 1))));
            self.purge_t += dt;
            if self.pending.is_empty() || self.purge_t < 1.0 {
                return;
            }
            self.purge_t = 0.0;
            self.pending.sort_unstable();
            self.pending.dedup();
            let near = std::mem::take(&mut self.pending);
            self.cell.retain(|c, id| {
                *id != OPEN || !near.iter().any(|&(a, b)| c.0 >= a.0 && c.0 <= b.0 && c.1 >= a.1 && c.1 <= b.1 && c.2 >= a.2 && c.2 <= b.2)
            });
        }
    }
}

fn open_share(w: &World, c: (i32, i32, i32)) -> f32 {
    let mut n = 0;
    for b in 0..GC {
        for cc in 0..GC {
            for a in 0..GC {
                if w.get(c.0 * GC + a, c.1 * GC + b, c.2 * GC + cc) == 0 {
                    n += 1;
                }
            }
        }
    }
    n as f32 / (GC * GC * GC) as f32
}

/// Share of straight voxel lines from cell `c`'s centre to the next cell's along axis `a` that are all air.
fn face_open(w: &World, c: (i32, i32, i32), a: usize) -> f32 {
    let base = [c.0 * GC, c.1 * GC, c.2 * GC];
    let mut n = 0;
    for u in 0..GC {
        for v in 0..GC {
            let mut clear = true;
            for t in GC / 2..GC + GC / 2 {
                let mut p = base;
                p[a] += t;
                p[(a + 1) % 3] += u;
                p[(a + 2) % 3] += v;
                if w.get(p[0], p[1], p[2]) != 0 {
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
