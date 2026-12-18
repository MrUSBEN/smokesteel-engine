//! Attention (S2a, WORLD-REWORK §5): where the player is looking decides how each piece of work runs.
//!
//! - **View**: inside the near bubble (`NEAR_M`) and in front of the camera: the full sim, within its budget.
//! - **Hidden**: inside the bubble but behind the camera and beyond `HIDE_M`: runs fast-forwarded (`FF` times the
//!   rate, same rules) so it is done before the player turns back; what they see is a later, consistent state.
//! - **Far**: beyond the bubble: finished in one step through a queue with a fixed budget per tick (`resolve`), with
//!   a cheap stand-in (a smoke plume) while it finishes. Nothing far is simulated step by step.
//!
//! Distances are horizontal, from the camera. The test room (no big world) is always View: everything runs fully.

use crate::math::V3;

/// Full-sim bubble radius (m).
pub const NEAR_M: f32 = 80.0;
/// Behind the camera and beyond this (m) counts as hidden; closer is always View (you hear and feel it).
pub const HIDE_M: f32 = 18.0;
/// Hidden work runs this many times faster.
pub const FF: f32 = 4.0;
/// In front: within this angle of the view direction (cos), wider than any field of view so turning a little never
/// shows a fast-forwarded edge.
pub const VIEW_COS: f32 = -0.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Att {
    View,
    Hidden,
    Far,
}

/// The camera as the sims see it.
#[derive(Clone, Copy, Debug)]
pub struct Eye {
    pub p: V3,
    /// Horizontal view direction (unit, or zero when looking straight up or down: then nothing is hidden).
    pub dir: (f32, f32),
    /// A big world (the test room runs everything fully).
    pub big: bool,
    /// Full-sim bubble radius (m): `NEAR_M`, shrunk by the governor's `far_levels` under load.
    pub near: f32,
    /// The bulk switch (round 4 step 4; changed 2026-12-17): past a load threshold fires end sooner
    /// (`fireclock::BULK_LIFE`). It never fast-forwards what is in view: speeding up visible things (smoke, flames,
    /// debris) looks wrong, so only hidden state is ever sped up.
    pub bulk: bool,
}

impl Eye {
    pub fn new(p: V3, dir: V3, big: bool) -> Eye {
        let l = (dir.x * dir.x + dir.z * dir.z).sqrt();
        let dir = if l > 0.2 { (dir.x / l, dir.z / l) } else { (0.0, 0.0) };
        Eye { p, dir, big, near: NEAR_M, bulk: false }
    }
    /// The same eye with a bubble radius and the bulk switch.
    pub fn with(mut self, near: f32, bulk: bool) -> Eye {
        self.near = near;
        self.bulk = bulk;
        self
    }

    /// Horizontal distance squared to `q`.
    #[inline]
    pub fn d2(&self, q: V3) -> f32 {
        let (dx, dz) = (q.x - self.p.x, q.z - self.p.z);
        dx * dx + dz * dz
    }

    #[inline]
    pub fn class(&self, q: V3) -> Att {
        if !self.big {
            return Att::View;
        }
        let (dx, dz) = (q.x - self.p.x, q.z - self.p.z);
        let d2 = dx * dx + dz * dz;
        if d2 > self.near * self.near {
            return Att::Far;
        }
        if d2 < HIDE_M * HIDE_M {
            return Att::View;
        }
        let d = d2.sqrt();
        if (dx * self.dir.0 + dz * self.dir.1) / d < VIEW_COS {
            Att::Hidden
        } else {
            Att::View
        }
    }

    /// In front of the camera (within `VIEW_COS` of the view direction), at any distance.
    #[inline]
    pub fn in_front(&self, q: V3) -> bool {
        let (dx, dz) = (q.x - self.p.x, q.z - self.p.z);
        let d = (dx * dx + dz * dz).sqrt();
        d < 1e-3 || self.dir == (0.0, 0.0) || (dx * self.dir.0 + dz * self.dir.1) / d >= VIEW_COS
    }

    /// Rate multiplier for a class (Far work does not step; it is resolved).
    #[inline]
    pub fn rate(a: Att) -> f32 {
        if a == Att::Hidden {
            FF
        } else {
            1.0
        }
    }
}

/// What the far queues finished, since start (F3 budget panel).
#[derive(Clone, Copy, Debug, Default)]
pub struct Resolved {
    /// Burning cells charred and put out.
    pub fires: u64,
    /// Loose pieces dropped and settled into the world.
    pub pieces: u64,
    /// Warm cells let go to the world temperature.
    pub heat: u64,
    /// Fire cells stepped fast-forwarded (hidden), last fire tick.
    pub hidden_fires: u32,
    /// Far fires waiting in the queue.
    pub fire_queue: u32,
    /// Stand-in plumes alive.
    pub plumes: u32,
    /// Cells cut by big-event scars from what was in memory.
    pub scar_cells: u64,
}

/// Bulk switch: on when burning cells pass `BULK_ON` × the fire budget (or hot cells that × the heat budget), off
/// again under `BULK_OFF` ×.
pub const BULK_ON: f32 = 3.0;
pub const BULK_OFF: f32 = 1.5;

/// Burning cells resolved per fire tick (each: char it black, put it out; no gas, heat or flames).
pub const FAR_FIRES_PER_TICK: usize = 4000;
/// Far loose pieces dropped and settled per tick.
pub const FAR_PIECES_PER_TICK: usize = 4;
/// Far warm cells let go per thermal tick.
pub const FAR_HEAT_PER_TICK: usize = 60_000;

/// A cheap stand-in for a far fire being resolved: a smoke column puffing at `p` until `t` runs out.
#[derive(Clone, Copy, Debug)]
pub struct Plume {
    pub p: V3,
    pub t: f32,
    /// Strength 0..1 (how much burnt there).
    pub k: f32,
}
/// Seconds a stand-in plume keeps smoking after its fire was resolved.
pub const PLUME_S: f32 = 40.0;
/// Fires within this (m) share one plume.
pub const PLUME_CELL_M: f32 = 12.0;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::v3;

    #[test]
    fn bulk_never_fast_forwards_what_is_in_view_and_a_smaller_bubble_resolves_more() {
        let e = Eye::new(v3(0.0, 2.0, 0.0), v3(0.0, 0.0, -1.0), true);
        assert_eq!(e.class(v3(0.0, 0.0, -30.0)), Att::View);
        let b = e.with(NEAR_M, true);
        assert_eq!(b.class(v3(0.0, 0.0, -30.0)), Att::View, "in view stays at its pace in bulk");
        assert_eq!(b.class(v3(0.0, 0.0, -10.0)), Att::View, "right beside the player stays at its pace");
        assert_eq!(e.with(40.0, false).class(v3(0.0, 0.0, -60.0)), Att::Far);
    }

    #[test]
    fn classes_by_distance_and_view() {
        let e = Eye::new(v3(0.0, 2.0, 0.0), v3(0.0, 0.0, -1.0), true);
        assert_eq!(e.class(v3(0.0, 0.0, -30.0)), Att::View);
        assert_eq!(e.class(v3(0.0, 0.0, 30.0)), Att::Hidden);
        assert_eq!(e.class(v3(0.0, 0.0, 10.0)), Att::View, "close behind is still felt");
        assert_eq!(e.class(v3(0.0, 0.0, -200.0)), Att::Far);
        assert_eq!(e.class(v3(200.0, 0.0, 0.0)), Att::Far);
        let room = Eye::new(v3(0.0, 2.0, 0.0), v3(0.0, 0.0, -1.0), false);
        assert_eq!(room.class(v3(0.0, 0.0, 500.0)), Att::View, "the test room runs fully");
        let up = Eye::new(v3(0.0, 2.0, 0.0), v3(0.0, 1.0, 0.0), true);
        assert_eq!(up.class(v3(0.0, 0.0, 30.0)), Att::View, "looking up hides nothing");
    }
}
