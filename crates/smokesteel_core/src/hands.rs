//! Bare hands: holster the tool (H, or press its quick-bar key again) to poke, punch, grab and throw without the
//! harm a tool does. A punch bruises a person and shoves them, knocks a loose piece about and pokes cloth; a grab
//! (right button) holds a piece and letting go sets it down gently; while holding, the left button winds up a throw
//! and releasing it throws, harder the longer it was held (up to `THROW_FULL` s).
//!
//! What a thrown (or any fast) piece does to what it hits is the material table's call, not this file's: the hit's
//! energy against the material's `impact_j`, failing the way the material fails (`bodies::impact_damage`).

use crate::game::{Cross, Game, HintKind};
use crate::math::{v3, V3};

/// Reach for a punch or a poke (m from the eye): an arm plus a lean, enough to hit something on the floor ahead.
pub const PUNCH_REACH: f32 = 1.7;
/// Seconds between punches, and how long the jab shows.
const PUNCH_CD: f32 = 0.42;
pub const PUNCH_SHOW: f32 = 0.25;
/// A punch's impulse on a loose piece (N·s) and on a person (as `hit_reaction`'s impulse).
const PUNCH_IMP: f32 = 30.0;
const PUNCH_PERSON: f32 = 40.0;
/// Seconds of holding for a full-strength throw, and the speed of a full throw of a light piece (m/s), capped by
/// what an arm can give a heavy one (`THROW_J` joules).
pub const THROW_FULL: f32 = 0.8;
const THROW_SPEED: f32 = 16.0;
const THROW_J: f32 = 900.0;
/// Voxels of a carried stack one click puts down (a 2×2×2 piece), how far away at most, and seconds between.
const PUT_PIECE: u16 = 8;
const PUT_REACH: f32 = 1.6;
const PUT_CD: f32 = 0.3;
/// How fast R tips a held piece forward (rad/s): tips a crucible to pour.
pub const TILT_RATE: f32 = 1.6;

impl Game {
    /// Put the tool away (or take it out again).
    pub fn toggle_holster(&mut self) {
        self.holstered = !self.holstered;
        self.refresh_hand();
        self.fx.tone(if self.holstered { 600.0 } else { 450.0 }, if self.holstered { 400.0 } else { 650.0 }, 0.05, 0.04, crate::fx::Wave::Triangle);
        self.set_hint(if self.holstered { "Hands free: click punches · hold right mouse to grab, let go to set it down · while holding, hold left mouse and release to throw (longer, harder) · H takes the tool out" } else { "Tool out" }, HintKind::Plain);
    }

    /// Bare-handed: no tool out and nothing in hand.
    pub fn bare_hands(&self) -> bool {
        !self.armed
    }

    /// Bare fist showing: hands free with no item held up (a tool put away, or an empty slot).
    pub fn bare_fist(&self) -> bool {
        !self.armed && self.inv.selected().map_or(true, |s| matches!(crate::interact::item_def(s.item).use_, crate::interact::Use::Tool(_)))
    }

    /// A jab: bruises a person, nudges a loose piece, taps a wall.
    pub(crate) fn punch(&mut self) {
        if self.cd > 0.0 {
            return;
        }
        self.cd = PUNCH_CD;
        self.punch_t = PUNCH_SHOW;
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let wh = self.raycast(cp, cd, PUNCH_REACH, None);
        if let Some(ch) = self.raycast_chars(cp, cd, wh.as_ref().map_or(PUNCH_REACH, |h| h.t)) {
            let hp = cp + cd * ch.t;
            self.bruise_at(ch.c, ch.part, hp, 1.0);
            self.hit_reaction(ch.c, ch.part, cd, hp, PUNCH_PERSON);
            self.shove_char(ch.c, ch.part, cd * PUNCH_PERSON, hp);
            self.fx.noise(0.06, crate::fx::Filter::Low, 260.0, 0.45);
            self.kick_p += 0.01;
            self.hit_feedback(Cross::Hit);
            return;
        }
        // cloth and rope in reach take the poke
        if let Some((_, _, t)) = self.ray_soft(cp, cd, wh.as_ref().map_or(PUNCH_REACH, |h| h.t), 0.06) {
            self.blast_softs(cp + cd * t, 0.2, 3.0);
            self.fx.whoosh(0.4);
            return;
        }
        let Some(h) = wh else {
            self.fx.whoosh(0.5);
            return;
        };
        let hp = cp + cd * h.t;
        let m = self.cell_mat(&h);
        self.fx.mat_sound(m, 0.18);
        self.kick_p += 0.008;
        if let Some(bid) = h.body {
            if let Some(b) = self.body_mut(bid) {
                b.wake();
                // a punch drives forward more than down (the arm swings level), in N·s on the body's real mass
                let dir = v3(cd.x, cd.y.max(-0.25), cd.z).norm();
                let r = hp - b.pos;
                b.impulse(dir, PUNCH_IMP / crate::bodies::KG_PER_M, r);
            }
        }
        self.fx.dust(hp, crate::fx::mat_rgb(m), 2, 0.02, 0.2);
    }

    /// The material of the stack in hand, if it is raw stuff that can be put down as a piece.
    pub fn stuff_in_hand(&self) -> Option<u8> {
        let s = self.inv.selected()?;
        if crate::interact::item_def(s.item).use_ != crate::interact::Use::Stuff {
            return None;
        }
        crate::interact::item_material(s.item)
    }

    /// Put a piece of the carried stuff down where the crosshair is (into a crucible, onto the floor): the items
    /// become voxels of their material again, as one loose piece.
    pub(crate) fn put_down(&mut self) {
        if self.cd > 0.0 {
            return;
        }
        let Some(m) = self.stuff_in_hand() else { return };
        self.cd = PUT_CD;
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let t = self.raycast(cp, cd, PUT_REACH, None).map_or(PUT_REACH, |h| h.t);
        let p = cp + cd * (t - 0.1).max(0.3);
        let n = self.inv.take_selected(PUT_PIECE);
        if n == 0 {
            return;
        }
        let mut cells = Vec::with_capacity(n as usize);
        for c in 0..n as i32 {
            let (i, j, k) = (c % 2 - 1, c / 4 - 1, (c / 2) % 2 - 1);
            cells.push(crate::bodies::Cell { i, j, k, m, s: crate::world::shade_for(m, i + 7, j + 3, k + 5), cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
        }
        let f = crate::bodies::Frame { pos: p, q: crate::math::Quat::IDENTITY, c: V3::ZERO };
        self.build_body(&cells, f, Some(cd * 0.5), Some(V3::ZERO));
        self.fx.drop();
        self.punch_t = PUNCH_SHOW;
        // holding the button keeps putting pieces down until the stack is gone
        if self.inv.selected().is_none() {
            self.refresh_hand();
        }
    }

    /// Let go of a held piece with a throw, as hard as the grab has charged.
    pub(crate) fn throw_charged(&mut self) {
        let Some(h) = &self.held else { return };
        let bid = h.body;
        let k = (self.throw_charge / THROW_FULL).clamp(0.0, 1.0);
        if k < 0.15 {
            self.release();
            return;
        }
        let cd = self.cam_dir;
        let spin = {
            let r = &mut self.fx.rng;
            v3(r.r(4.0), r.r(4.0), r.r(4.0))
        };
        if let Some(b) = self.body_mut(bid) {
            // what an arm can give: a light piece flies at full speed, a heavy one at what the arm's energy allows
            let kg = (b.m / 8.0).max(0.05);
            let sp = THROW_SPEED.min((2.0 * THROW_J / kg).sqrt()) * k;
            b.v = b.v * 0.3 + cd * sp;
            b.wv += spin * k;
            b.wake();
        }
        self.release();
        self.fx.whoosh(0.6 + k);
        self.punch_t = PUNCH_SHOW;
        self.kick_p += 0.02 * k;
        self.fov_k += 1.5 * k;
    }
}
