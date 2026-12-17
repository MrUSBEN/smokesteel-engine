//! Fire clock: every fire ends 10–20 s after it started (user, 2026-12-17: fire is the decoration of a blast, not a
//! minutes-long sim hogging the frame). Burning cells belong to 2 m zones; a zone lit next to a live or spent zone
//! takes that zone's start time, so a whole connected fire runs on one clock however far it creeps. A zone's life
//! grows with how hard it burns (its peak burning-cell count): a lick of flame lasts `LIFE_MIN`, a fully involved
//! room `LIFE_MAX`. In the last `FADE` share of its life a zone stops spreading, burns its fuel faster (deeper char)
//! and shows fewer flames; at the end what still burns is charred and put out at once. A spent zone stays known
//! for `SPENT_KEEP` s so leftover heat cannot start the fire over.
//!
//! Nothing per material: fuel, ignition and spread stay the fire rule's own numbers (`fire.rs`); only the time the
//! fire may take is capped.

use std::collections::HashMap;

use crate::math::V3;

/// Zone size (m).
pub const ZONE_M: f32 = 2.0;
/// Shortest and longest life of a zone (s).
pub const LIFE_MIN: f32 = 10.0;
pub const LIFE_MAX: f32 = 20.0;
/// Burning cells in one zone that count as a fully involved fire (the longest life).
pub const ZONE_FULL: f32 = 1500.0;
/// Last share of a zone's life over which it dies down.
pub const FADE: f32 = 0.35;
/// How long a spent zone is remembered (s).
pub const SPENT_KEEP: f32 = 30.0;
/// Life scale while the bulk switch is on (too much burning at once: fires end sooner, never faster in motion).
pub const BULK_LIFE: f32 = 0.6;

#[derive(Clone, Copy, Debug)]
pub struct FireZone {
    pub t0: f32,
    pub life: f32,
    pub peak: f32,
    /// Burning cells counted this fire tick (scaled by the step's share when cells take turns).
    pub n: f32,
}

/// What a zone's age allows a burning cell this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Phase {
    /// Multiplies the heat it passes to neighbours (1 → 0 while dying down).
    pub spread: f32,
    /// Multiplies how fast it spends its fuel (1 → 4 while dying down).
    pub burn: f32,
    /// Share of its flames still shown (1 → 0.25).
    pub show: f32,
    /// The zone's time is up: char it and put it out.
    pub out: bool,
}

impl Phase {
    pub const FULL: Phase = Phase { spread: 1.0, burn: 1.0, show: 1.0, out: false };
}

#[derive(Default)]
pub struct FireClock {
    pub zones: HashMap<(i32, i32, i32), FireZone>,
    gc_t: f32,
}

#[inline]
pub fn key(p: V3) -> (i32, i32, i32) {
    ((p.x / ZONE_M).floor() as i32, (p.y / ZONE_M).floor() as i32, (p.z / ZONE_M).floor() as i32)
}

impl FireClock {
    /// The zone at `p`, made if new: it takes the earliest start of the zones around it (live or spent).
    pub fn zone(&mut self, p: V3, now: f32) -> &mut FireZone {
        let k = key(p);
        if !self.zones.contains_key(&k) {
            let mut t0 = now;
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        if let Some(z) = self.zones.get(&(k.0 + dx, k.1 + dy, k.2 + dz)) {
                            t0 = t0.min(z.t0);
                        }
                    }
                }
            }
            self.zones.insert(k, FireZone { t0, life: LIFE_MIN, peak: 0.0, n: 0.0 });
        }
        self.zones.get_mut(&k).unwrap()
    }

    /// The phase of the zone at `p` now (making it if new) and counts one burning cell worth `w` into it.
    pub fn phase(&mut self, p: V3, now: f32, w: f32, scale: f32) -> Phase {
        let z = self.zone(p, now);
        z.n += w;
        phase_of(z, now, scale)
    }

    /// End of a fire tick: zones take their counts as peaks (life grows with them), old spent zones are forgotten.
    pub fn end_tick(&mut self, now: f32) {
        for z in self.zones.values_mut() {
            if z.n > z.peak {
                z.peak = z.n;
                z.life = z.life.max(life_of(z.peak));
            }
            z.n = 0.0;
        }
        if now - self.gc_t > 1.0 {
            self.gc_t = now;
            self.zones.retain(|_, z| now - z.t0 < z.life + SPENT_KEEP);
        }
    }

    /// Whether the zone at `p` has run its time (nothing there may catch again until it is forgotten).
    pub fn spent(&self, p: V3, now: f32, scale: f32) -> bool {
        self.zones.get(&key(p)).is_some_and(|z| phase_of(z, now, scale).out)
    }

    pub fn clear(&mut self) {
        self.zones.clear();
    }
}

/// A zone's life from its peak burning-cell count.
pub fn life_of(peak: f32) -> f32 {
    LIFE_MIN + (LIFE_MAX - LIFE_MIN) * (peak / ZONE_FULL).sqrt().min(1.0)
}

pub fn phase_of(z: &FireZone, now: f32, scale: f32) -> Phase {
    let life = z.life * scale;
    let u = (now - z.t0) / life.max(1e-3);
    if u >= 1.0 {
        return Phase { spread: 0.0, burn: 4.0, show: 0.0, out: true };
    }
    let f = ((u - (1.0 - FADE)) / FADE).clamp(0.0, 1.0);
    Phase { spread: 1.0 - f, burn: 1.0 + 3.0 * f, show: 1.0 - 0.75 * f, out: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::v3;

    #[test]
    fn a_zone_lit_beside_another_shares_its_clock_and_every_fire_ends_by_life_max() {
        let mut c = FireClock::default();
        assert_eq!(c.phase(v3(1.0, 1.0, 1.0), 0.0, 1.0, 1.0), Phase::FULL);
        c.end_tick(0.0);
        // spreads into the next zone 8 s later: same start
        c.phase(v3(3.0, 1.0, 1.0), 8.0, 1.0, 1.0);
        assert_eq!(c.zones[&key(v3(3.0, 1.0, 1.0))].t0, 0.0);
        // a small fire dies down after ~65 % of LIFE_MIN and is out at LIFE_MIN
        let p = c.phase(v3(1.0, 1.0, 1.0), 8.0, 1.0, 1.0);
        assert!(p.spread < 1.0 && p.burn > 1.0 && !p.out, "{p:?}");
        assert!(c.phase(v3(1.0, 1.0, 1.0), life_of(2.0) + 0.01, 1.0, 1.0).out);
        // a fully involved zone lives LIFE_MAX, never longer
        let mut c = FireClock::default();
        c.phase(v3(1.0, 1.0, 1.0), 0.0, ZONE_FULL * 4.0, 1.0);
        c.end_tick(0.0);
        assert!(!c.phase(v3(1.0, 1.0, 1.0), LIFE_MAX - 0.1, 0.0, 1.0).out);
        assert!(c.phase(v3(1.0, 1.0, 1.0), LIFE_MAX + 0.01, 0.0, 1.0).out);
    }
}
