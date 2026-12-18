//! Tool use: melee swings, beams, the rifle, explosives, grab & flick, looting and the crosshair text.
//! Prototype `startSwing` … `updLook`.

use crate::bodies::{GRAB_F, GRAB_MAX};
use crate::damage::{CarveOpts, MetalOpts};
use crate::fluids::SmokeKind;
use crate::fx::{hex, mat_rgb, POpt, DUSTC};
use crate::game::{fmt_money, Bomb, Charge, Cross, Game, Held, HintKind, Pop, Swing, Tracer};
use crate::material::{class, id, material};
use crate::math::{v3, V3};
use crate::raycast::Hit;
use crate::tools::{timing, Kind, AP, FMJ, LANCE, TOOLS};
use crate::world::{xyz, VS};

/// How hard a hand turns what it holds back to the way it holds it (1/s).
const HOLD_K: f32 = 14.0;

fn is_metal(m: u8) -> bool {
    m != 0 && material(m).class & class::METAL != 0
}
fn low(s: &str) -> String {
    s.to_lowercase()
}

/// View-model points (relative to the tool) used for effects.
pub const MUZZLE: V3 = v3(0.0, 0.015, -0.72);
pub const LANCE_TIP: V3 = v3(0.0, 0.0, -0.88);
pub const HAND: V3 = v3(0.22, -0.2, -0.4);

/// A piece lifted with its up axis within ~35° of vertical is held upright.
const LIFT_UPRIGHT: f32 = 0.82;

/// Only the heading (turn about the vertical) of an orientation: the same thing stood upright.
pub(crate) fn heading_only(q: crate::math::Quat) -> crate::math::Quat {
    let l = (q.y * q.y + q.w * q.w).sqrt();
    if l < 1e-4 {
        return crate::math::Quat::IDENTITY;
    }
    crate::math::Quat { x: 0.0, y: q.y / l, z: 0.0, w: q.w / l }
}


/// A remote charge size (radial menu of the remote charges): blast radius (m), deepest dent (cells), menu colour.
#[derive(Clone, Copy, Debug)]
pub struct RemoteSize {
    pub name: &'static str,
    pub r: f32,
    pub cap: f32,
    pub icon: u32,
}

pub const REMOTE_SIZES: [RemoteSize; 3] = [
    RemoteSize { name: "Breaching (1 m)", r: 1.05, cap: 12.0, icon: 0x5b6a3a },
    RemoteSize { name: "Demolition (2.5 m)", r: 2.5, cap: 14.0, icon: 0xc0a040 },
    RemoteSize { name: "Building charge (5 m)", r: 5.0, cap: 16.0, icon: 0xe05030 },
];

/// Seconds between charges of a remote chain.
pub const REMOTE_CHAIN_S: f32 = 0.2;

impl Game {
    fn blocked_hint(&mut self, m: u8) {
        let t = format!("{} is too tough for the {} — {}", material(m).name, low(TOOLS[self.cur].name), low(material(m).how));
        self.set_hint(t, HintKind::Bad);
    }

    pub(crate) fn start_swing(&mut self) {
        let k = TOOLS[self.cur].kind;
        self.swing = Some(Swing { t: 0.0, tool: self.cur, kind: k, done: false, hit: false });
        if k == Kind::Melee {
            let w = timing(self.cur).w * 0.9;
            self.fx.whoosh_at(if self.cur == 1 { 1.3 } else { 0.8 }, w);
        }
    }

    pub(crate) fn swing_impact(&mut self) {
        let Some(sw) = self.swing else { return };
        let tl = TOOLS[sw.tool];
        let tim = timing(sw.tool);
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        match sw.kind {
            Kind::Melee => {
                let wh = self.raycast(cp, cd, tl.range, None);
                if let Some(ch) = self.raycast_chars(cp, cd, wh.map_or(tl.range, |h| h.t)) {
                    let slash = self.cam_q.rot(v3(-0.45, -0.9, 0.0)).norm();
                    let kind = if sw.tool == 1 { crate::gore::Blow::Crush } else { crate::gore::Blow::Slash };
                    self.melee_char(ch, cd, slash, kind);
                    self.set_swing_hit(true);
                    self.stop_t = tim.stop * 1.3;
                    self.kick_p += tim.kick * 0.6;
                    self.kick_y += self.fx.rng.r(tim.kick);
                    self.trauma = (self.trauma + if sw.tool == 1 { 0.3 } else { 0.15 }).min(1.0);
                    self.hit_feedback(Cross::Hit);
                    return;
                }
                let Some(h) = wh else { return };
                let hp = cp + cd * h.t;
                let m0 = self.cell_mat(&h);
                let c = hp + cd * (tl.r * 0.55);
                if is_metal(m0) {
                    let res = self.metal_hit(&h, hp, cd, &MetalOpts { cap: tl.cap, r: tl.dr, no_tear: true, step: 0.55, fat: tl.fat, wear: tl.wear, ..Default::default() });
                    self.set_swing_hit(true);
                    self.kick_p += tim.kick * 0.7;
                    self.kick_y += self.fx.rng.r(tim.kick);
                    if res.tore {
                        self.stop_t = tim.stop * 1.2;
                        self.trauma = (self.trauma + 0.3).min(1.0);
                        self.hit_feedback(Cross::Hit);
                    } else if res.inc > 0 {
                        self.stop_t = tim.stop;
                        self.trauma = (self.trauma + 0.22).min(1.0);
                        self.hit_feedback(Cross::Hit);
                        self.recoil = 0.6;
                    } else {
                        self.stop_t = tim.stop * 0.6;
                        self.trauma = (self.trauma + 0.12).min(1.0);
                        self.hit_feedback(Cross::Bad);
                        self.recoil = 1.0;
                        self.set_swing_hit(false);
                        let mt = material(m0);
                        if res.fat > 0.0 {
                            let t = format!("Dented as deep as the {} can go — metal fatigue {}%", low(tl.name), ((res.fat * 100.0).round() as i32).min(99));
                            self.set_hint(t, if res.fat > 0.6 { HintKind::Good } else { HintKind::Bad });
                        } else if res.chips > 0 {
                            self.set_hint(format!("Chipped the surface — {}", low(mt.how)), HintKind::Bad);
                        } else {
                            self.set_hint(format!("{} only scratches — {}", mt.name, low(mt.how)), HintKind::Bad);
                        }
                    }
                    return;
                }
                let res = self.carve_at(&h, c, tl.r, sw.tool, tl.p, &CarveOpts { shell: if sw.tool == 1 { 0.16 } else { 0.1 }, chunks: 0.6, push: sw.tool as f32, keep: sw.tool == crate::tools::PICKAXE, ..Default::default() });
                self.set_swing_hit(true);
                self.stop_t = tim.stop;
                self.kick_p += tim.kick * 0.6;
                self.kick_y += self.fx.rng.r(tim.kick);
                if let Some(bid) = h.body {
                    if let Some(b) = self.body_mut(bid) {
                        b.wake();
                        let r = hp - b.pos;
                        let j = (b.m * 3.0).min(if sw.tool == 1 { 440.0 } else { 200.0 });
                        b.impulse(cd, j, r);
                    }
                }
                if res.n > 0 {
                    self.fx.mat_sound(res.last_m, 1.0);
                    if sw.tool == 1 {
                        self.fx.tone(90.0, 45.0, 0.18, 0.35, crate::fx::Wave::Sine);
                    }
                    self.trauma = (self.trauma + if sw.tool == 1 { 0.32 } else { 0.16 }).min(1.0);
                    self.hit_feedback(Cross::Hit);
                    self.fx.dust(hp, mat_rgb(res.last_m), if sw.tool == 1 { 10 } else { 5 }, 0.12, 0.6);
                    if material(res.last_m).class & class::SOFT == 0 {
                        self.fx.sparks(hp, 4, 0xffe0a0, 2.0, h.n);
                    }
                } else {
                    let mt = material(m0);
                    self.fx.mat_sound(m0, 0.7);
                    self.trauma = (self.trauma + 0.1).min(1.0);
                    self.hit_feedback(Cross::Bad);
                    if m0 != 0 && m0 != id::BEDROCK && mt.class & class::LOOT == 0 && h.body.is_none() {
                        self.surface_wear(&h, tl.wear, 1.5);
                    }
                    self.fx.sparks(hp, 12, 0xffd27a, 3.0, h.n);
                    self.set_swing_hit(false);
                    self.recoil = 1.0;
                    if mt.class & class::LOOT != 0 {
                        self.set_hint("Loot — press E to grab it", HintKind::Good);
                    } else if m0 != 0 && m0 != id::BEDROCK {
                        self.blocked_hint(m0);
                    } else {
                        self.set_hint("Bedrock — the test room walls are indestructible", HintKind::Plain);
                    }
                }
            }
            Kind::Throw => {
                let r = &mut self.fx.rng;
                let spin = v3(r.r(20.0), r.r(20.0), r.r(20.0));
                self.bombs.push(Bomb { p: cp + cd * 0.4, v: cd * 8.5 + v3(self.pl.v.x, 1.6, self.pl.v.z), fuse: tl.fuse, beep: 0.0, spin, rot: V3::ZERO });
                self.fx.whoosh(1.2);
                self.kick_p += 0.015;
            }
            Kind::Place => {
                let h = self.raycast(cp, cd, tl.range, None);
                // a person in front of the wall takes it: it sticks to the part it was pressed on
                if let Some(c) = self.raycast_chars(cp, cd, h.as_ref().map_or(tl.range, |h| h.t)) {
                    let hp = cp + cd * c.t;
                    let who = &self.chars[c.c];
                    let part = &who.parts[c.part];
                    let on = (who.id, c.part, part.to_local(hp), part.q.conj().rot(c.n));
                    let (fuse, remote) = self.charge_fuse(tl.fuse);
                    self.charges.push(Charge { body: None, lp: V3::ZERO, ln: V3::ZERO, wp: hp, wn: c.n, fuse, beep: 0.0, metal: None, led_on: true, on_char: Some(on), remote });
                    self.fx.beep();
                    self.set_hint("Charge stuck on them", HintKind::Good);
                    return;
                }
                let Some(h) = h else {
                    self.set_hint("Aim at a wall to plant the charge", HintKind::Plain);
                    return;
                };
                let hp = cp + cd * h.t;
                let (fuse, remote) = self.charge_fuse(tl.fuse);
                let mut ch = Charge { body: h.body, lp: V3::ZERO, ln: V3::ZERO, wp: hp, wn: h.n, fuse, beep: 0.0, metal: None, led_on: true, on_char: None, remote };
                if let Some(bid) = h.body {
                    if let Some(b) = self.body(bid) {
                        ch.lp = b.to_grid(hp) - b.c;
                        ch.ln = b.q.conj().rot(h.n);
                    }
                } else if is_metal(self.cell_mat(&h)) {
                    ch.metal = Some(h);
                }
                self.charges.push(ch);
                if remote.is_some() {
                    let n = self.charges.iter().filter(|c| c.remote.is_some() && c.fuse.is_infinite()).count();
                    self.set_hint(format!("{n} remote charge{} planted · R sets them off in order", if n == 1 { "" } else { "s" }), HintKind::Good);
                }
                self.fx.beep();
                self.fx.tone(300.0, 200.0, 0.08, 0.15, crate::fx::Wave::Square);
                self.trauma = (self.trauma + 0.05).min(1.0);
            }
            _ => {}
        }
    }

    fn set_swing_hit(&mut self, hit: bool) {
        if let Some(s) = &mut self.swing {
            s.hit = hit;
        }
    }

    /// The fuse a charge is planted with: the tool's own, or none (an armed remote charge of the picked size).
    fn charge_fuse(&self, fuse: f32) -> (f32, Option<u8>) {
        if self.cur == crate::tools::REMOTE {
            (f32::INFINITY, Some(self.opt[crate::tools::REMOTE].min(REMOTE_SIZES.len() - 1) as u8))
        } else {
            (fuse, None)
        }
    }

    /// R with remote charges: every armed one goes off, in the order planted, `REMOTE_CHAIN_S` apart.
    pub fn detonate_remote(&mut self) {
        let mut k = 0;
        for c in self.charges.iter_mut().filter(|c| c.remote.is_some() && c.fuse.is_infinite()) {
            c.fuse = 0.05 + k as f32 * REMOTE_CHAIN_S;
            c.beep = 0.0;
            k += 1;
        }
        if k == 0 {
            self.set_hint("No remote charges planted: click walls and columns to plant them", HintKind::Plain);
        } else {
            self.set_hint(format!("Detonating {k} charge{}", if k == 1 { "" } else { "s" }), HintKind::Bad);
            self.fx.tone(900.0, 1400.0, 0.1, 0.12, crate::fx::Wave::Square);
        }
    }

    /// Where a charge currently sits (it rides on a loose body).
    pub fn charge_pose(&self, c: &Charge) -> (V3, V3) {
        if let Some((id, pi, lp, ln)) = c.on_char {
            if let Some(p) = self.chars.iter().find(|ch| ch.id == id).and_then(|ch| ch.parts.get(pi)) {
                return (p.to_world(lp), p.q.rot(ln));
            }
        }
        if let Some(bid) = c.body {
            if let Some(b) = self.body(bid) {
                return (b.q.rot(c.lp) + b.pos, b.q.rot(c.ln));
            }
        }
        (c.wp, c.wn)
    }

    pub(crate) fn beam_tick(&mut self, el: f32) {
        let tl = TOOLS[self.cur];
        let lance = self.cur == LANCE;
        let spool = if tl.spool > 0.0 { self.lance_spool } else { 1.0 };
        // the flame is physical: it starts at the nozzle (where the arm has brought it) and is `flame_len` long; only
        // what lies within it is heated, fully in its inner 60 %, fading to nothing at its tip
        let (cp, cd) = (self.nozzle(), self.flame_dir());
        let tip_t = tl.flame_len;
        let h = self.raycast(cp, cd, tip_t, None);
        let contact = |t: f32| {
            let d = t / tl.flame_len.max(1e-3);
            if d <= 0.6 { 1.0 } else { ((1.0 - d) / 0.4).clamp(0.0, 1.0) }
        };
        self.torch.intensity = 0.0;
        self.beam_end = cp + cd * h.map_or(tip_t, |h| h.t);
        self.flame_contact = h.is_some();
        // ropes and cloth in the flame take its heat and burn through
        if spool >= 0.35 {
            if let Some((si, i, t)) = self.ray_soft(cp, cd, h.as_ref().map_or(tip_t, |h| h.t), tl.r * 0.5) {
                let p = self.softs.list[si].x[i];
                self.heat_softs(p, tl.r * 0.6, tl.power * el * contact(t));
                self.flame_contact = true;
            }
        }
        if tl.spool > 0.0 && self.lance_spool < 0.35 {
            if self.fx.rng.f() < 0.5 {
                self.fx.sparks(self.beam_end, 1, 0xffe0a0, 1.0, V3::ZERO);
            }
            return;
        }
        // a person in the way takes the flame first (same heat rule as the world, tissue numbers instead)
        if let Some(ch) = self.raycast_chars(cp, cd, h.as_ref().map_or(tip_t, |h| h.t)) {
            let hp = cp + cd * ch.t;
            self.beam_end = hp;
            self.flame_contact = true;
            let el = el * contact(ch.t);
            // the same flame as on anything: power, capped by what its heat transfer passes into a body-warm surface
            let q = tl.power.min(tl.flame_h * 3.0 * crate::thermal::FACE * (tl.flame_t - 37.0).max(0.0)) * crate::thermal::THERM_SPEED;
            self.heat_char(ch.c, hp + cd * 0.02, tl.r, q * el * spool / crate::heat::CHAR_J, tl.flame_t / crate::heat::CHAR_TEMP_K);
            self.torch.pos = hp + ch.n * 0.15;
            self.torch.color = if lance { hex(0xffc070) } else { hex(0xff8a30) };
            self.torch.intensity = (if lance { 4.5 * self.lance_spool } else { 2.0 }) * (0.7 + self.fx.rng.f() * 0.6);
            self.fx.fire(hp + ch.n * 0.03, 3, 1.2, false);
            if self.fx.rng.f() < 0.4 {
                self.fx_smoke(hp + ch.n * 0.05, 1, 0.03, SmokeKind::Soot);
            }
            if lance {
                self.fx.sparks(hp, 5, 0xfff3c0, 5.0, ch.n);
            }
            return;
        }
        let Some(h) = h else {
            // burning in the air: its exhaust and heat go up, nothing is touched
            let end = self.beam_end;
            self.emit_gas(end, tl.exhaust, tl.exhaust_l * el * spool, tl.flame_t * 0.3);
            self.torch.pos = end;
            self.torch.color = hex(tl.sheath_col);
            self.torch.intensity = (if lance { 2.5 * self.lance_spool } else { 1.0 }) * (0.7 + self.fx.rng.f() * 0.6);
            self.beam_watch = (self.now, 0.0);
            if self.now - self.beam_hint_t > 2.5 {
                self.beam_hint_t = self.now;
                self.set_hint(format!("Out of reach — the {}'s flame ends {:.0} cm past the nozzle", low(tl.name), tl.flame_len * 100.0), HintKind::Plain);
            }
            return;
        };
        let hp = self.beam_end;
        let c = hp + cd * 0.02;
        let n = h.n;
        let el = el * contact(h.t);
        let res = self.heat_at(&h, c, tl.r, self.cur, el);
        // the flame's exhaust and heat go into the air
        self.emit_gas(hp + n * 0.1, tl.exhaust, tl.exhaust_l * el * spool, tl.flame_t * 0.3);
        self.torch.pos = hp + n * 0.15;
        self.torch.color = if lance { hex(0xffc070) } else { hex(0xff8a30) };
        let fl = 0.7 + self.fx.rng.f() * 0.6;
        self.torch.intensity = (if lance { 4.5 } else { 2.0 }) * fl * if lance { self.lance_spool } else { 1.0 };
        if lance {
            self.fx.sparks(hp, 9, 0xfff3c0, 7.0, n);
            self.fx.sparks(hp, 5, 0xff9a40, 4.0, n);
            for _ in 0..2 {
                let r = &mut self.fx.rng;
                let v = v3(n.x * 2.0 + r.r(3.0), n.y * 2.0 + r.f() * 2.0, n.z * 2.0 + r.r(3.0));
                let s = 0.018 + r.f() * 0.018;
                let l = 0.5 + r.f() * 0.7;
                self.fx.glow.spawn(r, hp, v, [1.0, 0.5, 0.1], s, l, POpt { g: 9.8, sr: Some(0.0), ..Default::default() });
            }
            if self.fx.rng.f() < 0.6 {
                let k = if self.fx.rng.f() < 0.5 { SmokeKind::Soot } else { SmokeKind::Grey };
                self.fx_smoke(hp + n * 0.08, 1, 0.04, k);
            }
            self.trauma = self.trauma.max(0.32);
        } else {
            self.fx.fire(hp + n * 0.03, 3, 1.2, false);
            // burning wood pours out a steady soot column; hot metal only wisps
            if material(self.cell_mat(&h)).burns {
                self.fx_smoke(hp + n * 0.06, 1, 0.03, SmokeKind::Soot);
            } else if self.fx.rng.f() < 0.15 {
                self.fx_smoke(hp + n * 0.06, 1, 0.03, SmokeKind::Grey);
            }
        }
        if res.melted > 0 {
            self.fx.sparks(hp, if lance { 4 } else { 3 }, if lance { 0xfff1b0 } else { 0xffb060 }, 3.0, n);
            if self.fx.rng.f() < 0.25 {
                self.fx.noise(0.08, crate::fx::Filter::High, 3000.0, 0.12);
            }
        }
        // a beam that has stopped making headway says so: the aimed cell has hardly warmed in the last 1.5 s and is
        // still short of melting or catching (what the flame gives, what the material conducts and radiates away)
        if res.melted > 0 || res.hot_m == 0 {
            self.beam_watch = (self.now, res.hot_t);
        } else if self.now - self.beam_watch.0 > 1.5 {
            let (t0, t1) = (self.beam_watch.1, res.hot_t);
            self.beam_watch = (self.now, t1);
            let m = res.hot_m;
            if t1 - t0 < 15.0 && t1 < crate::heat::goal_t(m) && self.now - self.beam_hint_t > 1.4 {
                self.beam_hint_t = self.now;
                let mt = material(m);
                self.set_hint(format!("{} holds at {:.0} °C — it sheds heat as fast as the {} gives it", mt.name, t1, low(tl.name)), HintKind::Plain);
                self.hit_feedback(Cross::Bad);
            }
        }
    }

    pub(crate) fn update_explosives(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.bombs.len() {
            let mut b = std::mem::replace(&mut self.bombs[i], Bomb { p: V3::ZERO, v: V3::ZERO, fuse: 0.0, beep: 0.0, spin: V3::ZERO, rot: V3::ZERO });
            b.fuse -= dt;
            b.v.y -= 9.8 * dt;
            for ax in 0..3 {
                let o = b.p.get(ax);
                b.p.set(ax, o + b.v.get(ax) * dt);
                if self.solid_any(b.p) {
                    b.p.set(ax, o);
                    b.v.set(ax, b.v.get(ax) * -0.3);
                    b.v *= 0.7;
                    b.spin *= 0.6;
                    if b.v.get(ax).abs() > 1.0 {
                        self.fx.tone(700.0, 500.0, 0.05, 0.06, crate::fx::Wave::Triangle);
                    }
                }
            }
            b.rot.x += b.spin.x * dt;
            b.rot.z += b.spin.z * dt;
            b.beep -= dt;
            if b.beep <= 0.0 {
                b.beep = if b.fuse < 0.8 { 0.12 } else { 0.4 };
                self.fx.beep();
            }
            if self.fx.rng.f() < 0.5 {
                let r = &mut self.fx.rng;
                let v = v3(r.r(0.3), 0.4, r.r(0.3));
                self.fx.glow.spawn(r, b.p + v3(0.0, 0.09, 0.0), v, hex(0xffaa44), 0.012, 0.2, POpt { g: -1.0, sr: Some(0.0), ..Default::default() });
            }
            if self.fx.rng.f() < 0.25 {
                self.smoke.spawn(b.p + v3(0.0, 0.09, 0.0), v3(0.0, 0.2, 0.0), [0.55, 0.55, 0.56], 0.3, 0.03, 0.2, 1.2, 0.4);
            }
            if b.fuse <= 0.0 {
                self.bombs.remove(i);
                self.explode(b.p, 3, None);
                continue;
            }
            self.bombs[i] = b;
            i += 1;
        }
        let mut i = 0;
        while i < self.charges.len() {
            self.charges[i].fuse -= dt;
            self.charges[i].beep -= dt;
            let (wp, wn) = self.charge_pose(&self.charges[i]);
            let c = &mut self.charges[i];
            c.wp = wp;
            c.wn = wn;
            c.led_on = if c.fuse.is_infinite() { ((self.now * 1.5) as i32) % 2 == 0 } else { ((c.fuse * if c.fuse < 1.0 { 10.0 } else { 4.0 }) as i32) % 2 == 0 };
            // (an armed remote charge waits in silence)
            if c.beep <= 0.0 && c.fuse.is_finite() {
                c.beep = if c.fuse < 1.0 { 0.12 } else { 0.5 };
                self.fx.beep();
            }
            if self.charges[i].fuse <= 0.0 {
                let c = self.charges.remove(i);
                if let Some(s) = c.remote {
                    let rs = REMOTE_SIZES[(s as usize).min(REMOTE_SIZES.len() - 1)];
                    let tier = crate::tools::TOOLS[crate::tools::REMOTE].p;
                    let metal = c.metal.filter(|m| m.win_cell().is_some_and(|k| self.world.owner[k] != 0));
                    let at = if metal.is_some() { c.wp + c.wn * 0.06 } else if c.on_char.is_some() { c.wp + c.wn * 0.02 } else { c.wp - c.wn * 0.12 };
                    self.explode_with(at, crate::tools::REMOTE, rs.r, rs.cap, tier, metal);
                    continue;
                }
                match c.metal {
                    Some(m) if m.win_cell().is_some_and(|k| self.world.owner[k] != 0) => self.explode(c.wp + c.wn * 0.06, 4, Some(m)),
                    // on a person it goes off against them, not buried in a wall behind
                    _ if c.on_char.is_some() => self.explode(c.wp + c.wn * 0.02, 4, None),
                    _ => self.explode(c.wp - c.wn * 0.12, 4, None),
                }
                continue;
            }
            i += 1;
        }
    }

    pub(crate) fn fire_bullet(&mut self) {
        let a = if self.ammo_ap { AP } else { FMJ };
        let mz = self.vm_to_world(MUZZLE);
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let mut o = cp;
        let mut d = {
            let r = &mut self.fx.rng;
            (cd + v3(r.r(0.006), r.r(0.006), r.r(0.006))).norm()
        };
        let mut pc = a.pc as i32;
        let mut from = mz;
        let mut ric = 0;
        let mut e = 1.0f32;
        self.fx.gun(self.ammo_ap);
        self.muzzle.pos = mz;
        self.muzzle.intensity = 4.0;
        self.recoil = 1.0;
        self.kick_p += 0.022;
        self.kick_y += self.fx.rng.r(0.01);
        self.trauma = (self.trauma + 0.08).min(1.0);
        self.fx.fire(mz, 5, 1.5, false);
        self.smoke.spawn(mz, v3(cd.x * 0.8, 0.2, cd.z * 0.8), [0.6, 0.6, 0.6], 0.25, 0.03, 0.18, 0.8, 0.3);
        let side = self.cam_q.rot(v3(0.08, 0.02, 0.0));
        {
            let r = &mut self.fx.rng;
            let v = v3(side.x * 25.0 + r.r(0.5), 1.5 + r.f(), side.z * 25.0 + r.r(0.5));
            let sr = r.r(30.0);
            self.fx.chunks.spawn(r, v3(mz.x - cd.x * 0.4, mz.y - 0.05, mz.z - cd.z * 0.4), v, hex(0xc9a24a), 0.018, 1.5, POpt { dr: 0.2, sr: Some(sr), ..Default::default() });
        }
        let ap = self.ammo_ap;
        let pp = self.pl.p;
        self.alert(pp, 18.0);
        let ek = if ap { 1.6 } else { 1.0 };
        for seg in 0..8 {
            let wh = self.raycast(o, d, 60.0, None);
            if let Some(ch) = self.raycast_chars(o, d, wh.map_or(60.0, |h| h.t)) {
                let hp = o + d * ch.t;
                self.tracers.push(Tracer { a: from, b: hp, t: 0.07, ap });
                from = hp;
                self.hit_feedback(Cross::Hit);
                match self.bullet_char(ch, d, pc.max(0) as u8, e * ek) {
                    Some((exit, e2)) => {
                        e = e2 / ek;
                        o = exit;
                        continue;
                    }
                    None => break,
                }
            }
            let Some(h) = wh else {
                self.tracers.push(Tracer { a: from, b: o + d * 60.0, t: 0.07, ap });
                break;
            };
            let hp = o + d * h.t;
            let m = self.cell_mat(&h);
            let mt = material(m);
            self.tracers.push(Tracer { a: from, b: hp, t: 0.07, ap });
            from = hp;
            if let Some(bid) = h.body {
                if let Some(b) = self.body_mut(bid) {
                    b.wake();
                    let r = hp - b.pos;
                    let j = b.m.min(60.0 * e);
                    b.impulse(d, j, r);
                }
            }
            if is_metal(m) {
                let res = self.metal_hit(&h, hp, d, &MetalOpts { cap: a.cap, r: 2.5, pc: pc.max(0) as u8, bullet: true, step: 0.4, fat: a.fat, wear: a.wear, no_tear: false });
                if res.tore {
                    e *= 0.75;
                    pc -= 1;
                    o = hp + d * 0.04;
                    continue;
                }
                if res.fat > 0.0 && seg == 0 {
                    let t = format!("{} is holding — metal fatigue {}% at that spot", mt.name, ((res.fat * 100.0).round() as i32).min(99));
                    self.set_hint(t, if res.fat > 0.6 { HintKind::Good } else { HintKind::Bad });
                } else if res.scratch && seg == 0 && !ap {
                    self.set_hint(format!("{} only scratches — try AP rounds", mt.name), HintKind::Bad);
                }
                if res.inc == 0 && ric < 1 && d.dot(h.n).abs() < 0.55 {
                    ric += 1;
                    d = (d - h.n * (2.0 * d.dot(h.n))).norm();
                    o = hp + h.n * 0.02;
                    pc = 0;
                    e *= 0.5;
                    self.fx.ric();
                    continue;
                }
                if res.inc == 0 {
                    self.fx.ric();
                }
                break;
            }
            if mt.glass || mt.class & class::SOFT != 0 {
                self.carve_at(&h, hp + d * 0.03, 0.04, 0, 1, &CarveOpts { shell: 0.03, chunks: 2.0, ..Default::default() });
                self.fx.mat_sound(m, 0.5);
                self.fx.dust(hp, mat_rgb(m), 3, 0.03, 0.4);
                e *= 0.75;
                o = hp + d * 0.05;
                continue;
            }
            if mt.class & class::MASONRY != 0 {
                if mt.tier <= if ap { 3 } else { 2 } {
                    self.carve_at(&h, hp + d * 0.03, 0.035, if ap { 3 } else { 1 }, mt.tier, &CarveOpts { shell: 0.04, chunks: 3.0, ..Default::default() });
                } else {
                    self.surface_wear(&h, a.spall, 1.2);
                }
                self.fx.mat_sound(m, 0.45);
                self.fx.dust(hp, mat_rgb(m), 6, 0.04, 0.5);
                self.fx.sparks(hp, 3, 0xffe0a0, 2.0, h.n);
                break;
            }
            self.fx.dust(hp, if m == 0 { DUSTC } else { mat_rgb(m) }, 4, 0.03, 0.4);
            if mt.class & class::LOOT != 0 {
                self.fx.sparks(hp, 6, 0xfff0a0, 2.0, h.n);
            }
            break;
        }
    }

    pub(crate) fn update_tracers(&mut self, dt: f32) {
        for t in &mut self.tracers {
            t.t -= dt;
        }
        self.tracers.retain(|t| t.t > 0.0);
        self.muzzle.intensity *= 0.0001f32.powf(dt);
    }

    // ---------- grab & flick ----------

    pub fn try_grab(&mut self) {
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let h = self.raycast(cp, cd, 3.2, None);
        let Some(h) = h.filter(|h| h.body.is_some()) else {
            self.set_hint(if h.is_some() { "Only loose pieces can be grabbed — break something first" } else { "Nothing in reach" }, HintKind::Plain);
            self.hit_feedback(Cross::Bad);
            return;
        };
        let bid = h.body.unwrap();
        let hp = cp + cd * h.t;
        let yaw = self.pl.yaw;
        let Some(b) = self.body_mut(bid) else { return };
        let heavy = b.m > GRAB_MAX;
        // a piece you can lift is held whole, by its middle, the way you took it; a heavy one is dragged by the
        // point you got hold of
        let (lp, dist) = if heavy { (b.q.conj().rot(hp - b.pos), h.t.max(1.0)) } else { (V3::ZERO, (b.pos - cp).len().max(1.0)) };
        let kg = (b.m / 8.0).round();
        b.wake();
        let mut rel = crate::math::Quat::from_axis_angle(V3::Y, yaw).conj().mul(b.q);
        // taken nearly upright, it is held upright (a crucible, a crate, a bucket): no carrying it askew
        if b.q.rot(V3::Y).y > LIFT_UPRIGHT {
            rel = heading_only(rel);
        }
        self.held = Some(Held { body: bid, lp, dist, heavy, far: 0.0, rel, turn: crate::math::Quat::IDENTITY, r_t: 0.0, r_moved: 0.0 });
        self.fx.grab();
        self.cross = Cross::Grab;
        if heavy {
            self.set_hint(format!("Too heavy to lift ({kg} kg-ish) — you can still drag it"), HintKind::Bad);
        }
    }
    pub fn release(&mut self) {
        if self.held.take().is_none() {
            return;
        }
        self.cross = Cross::Normal;
        self.fx.drop();
    }
    pub(crate) fn throw_held(&mut self) {
        let Some(h) = &self.held else { return };
        let bid = h.body;
        let cd = self.cam_dir;
        let spin = {
            let r = &mut self.fx.rng;
            v3(r.r(6.0), r.r(6.0), r.r(6.0))
        };
        if let Some(b) = self.body_mut(bid) {
            let sp = (7200.0 / b.m).clamp(1.5, 15.0);
            b.v += cd * sp;
            b.wv += spin;
        }
        self.release();
        self.fx.whoosh(1.4);
        self.swing = Some(Swing { t: 0.0, tool: self.cur, kind: Kind::Throw, done: true, hit: false });
        self.kick_p += 0.02;
        self.fov_k += 1.5;
    }
    pub(crate) fn update_held(&mut self, dt: f32) {
        let Some(h) = &self.held else { return };
        let (bid, lp, dist, heavy, rel) = (h.body, h.lp, h.dist, h.heavy, h.rel);
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        // the wrist (R + mouse) turns it on top of how it was taken, in the frame of where you face
        let turn = {
            let hd = self.held.as_mut().unwrap();
            if self.keys.contains(&crate::game::Key::R) {
                hd.r_t += dt;
            }
            hd.turn
        };
        let yq = crate::math::Quat::from_axis_angle(V3::Y, self.pl.yaw);
        let want = yq.mul(turn).mul(rel);
        let Some(b) = self.body_mut(bid) else {
            self.release();
            return;
        };
        let target = cp + cd * dist;
        let p = b.q.rot(lp) + b.pos;
        let r = p - b.pos;
        let vp = b.wv.cross(r) + b.v;
        let mut des = (target - p) * 14.0;
        if des.len() > 11.0 {
            des = des.with_len(11.0);
        }
        let dv = des - vp;
        let l = dv.len();
        if l > 1e-4 {
            let n = dv / l;
            let bb = {
                let mut x = b.q.conj().rot(r.cross(n));
                x.x *= b.inv[0];
                x.y *= b.inv[1];
                x.z *= b.inv[2];
                b.q.rot(x)
            };
            let k = 1.0 / b.m + bb.cross(r).dot(n);
            let j = (l / k).min(if heavy { 0.45 } else { 1.0 } * GRAB_F * dt);
            b.impulse(n, j, r);
        }
        if heavy {
            b.wv *= 0.94;
        } else {
            // the hand holds its orientation: spin toward the wanted one (shortest way round)
            let mut e = want.mul(b.q.conj());
            if e.w < 0.0 {
                e = crate::math::Quat { x: -e.x, y: -e.y, z: -e.z, w: -e.w };
            }
            let w_des = v3(e.x, e.y, e.z) * (2.0 * HOLD_K);
            b.wv += (w_des - b.wv) * (dt * 60.0).min(1.0);
        }
        b.rest = 0;
        b.sleep = false;
        let far = p.dist(target);
        let hd = self.held.as_mut().unwrap();
        hd.far = if far > 2.4 { hd.far + dt } else { 0.0 };
        if hd.far > 0.8 || far > 5.0 {
            self.set_hint("Lost grip", HintKind::Plain);
            self.release();
        }
    }
    /// Grab tether endpoints (hand, grab point) for drawing.
    pub fn held_line(&self) -> Option<(V3, V3)> {
        let h = self.held.as_ref()?;
        let b = self.body(h.body)?;
        Some((self.cam_to_world(HAND), b.q.rot(h.lp) + b.pos))
    }

    // ---------- loot ----------
    fn reach_clear(&self, h: &Hit) -> bool {
        let t = h.t;
        let right = self.cam_q.rot(v3(1.0, 0.0, 0.0));
        let up = self.cam_q.rot(v3(0.0, 1.0, 0.0));
        for (a, b) in [(0.09, 0.0), (-0.09, 0.0), (0.0, 0.09), (0.0, -0.09)] {
            let o = self.cam_pos + right * a + up * b;
            if let Some(h2) = self.raycast(o, self.cam_dir, t + 0.25, None) {
                if h2.t < t - 0.04 && material(self.cell_mat(&h2)).class & class::LOOT == 0 {
                    return false;
                }
            }
        }
        true
    }

    pub fn grab_loot(&mut self) {
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let Some(h) = self.raycast(cp, cd, 2.6, None) else { return };
        let m = self.cell_mat(&h);
        if m == 0 || material(m).class & class::LOOT == 0 {
            return;
        }
        if !self.reach_clear(&h) {
            self.set_hint("The opening is too small to reach through — make it wider", HintKind::Bad);
            self.hit_feedback(Cross::Bad);
            self.fx.deny();
            return;
        }
        let mut pts = Vec::new();
        let count;
        if let Some(bid) = h.body {
            let Some(bi) = self.body_index(bid) else { return };
            let b = &mut self.bodies[bi];
            b.thaw();
            let start = b.idx(h.x, h.y, h.z);
            let mut st = vec![start];
            let mut seen = std::collections::HashSet::from([start]);
            let mut cells = Vec::new();
            while let Some(k) = st.pop() {
                if cells.len() >= 3200 {
                    break;
                }
                cells.push(k);
                let (x, y, z) = b.cell_of(k);
                for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                    if b.get(x + dx, y + dy, z + dz) != m {
                        continue;
                    }
                    let j = b.idx(x + dx, y + dy, z + dz);
                    if seen.insert(j) {
                        st.push(j);
                    }
                }
            }
            for &k in &cells {
                let (x, y, z) = b.cell_of(k);
                pts.push(b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)));
                b.gm[k] = 0;
            }
            count = cells.len();
            self.split_body(bid);
        } else {
            let w = &self.world;
            let cells = match h.win_cell() {
                Some(k) => self.flood(k, |j| w.mat[j] == m, 3200),
                None => Vec::new(),
            };
            for &j in &cells {
                let (x, y, z) = xyz(j);
                pts.push(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
                self.world.clear_cell(j);
            }
            count = cells.len();
        }
        for p in pts {
            self.loot_fly(p, m);
        }
        let v = (count as f32 * material(m).value).round() as i64;
        self.money += v;
        for i in 0..((1 + v / 150).min(6)) {
            self.fx.coin(i as f32 * 0.055);
        }
        self.pops.push(Pop { text: format!("+${} {}", fmt_money(v), low(material(m).name)), t: 0.0 });
    }

    fn loot_fly(&mut self, p: V3, m: u8) {
        if self.fx.rng.f() > 0.08 {
            return;
        }
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let (tx, ty, tz) = (cp.x + cd.x * 0.3 - p.x, cp.y - 0.15 - p.y, cp.z + cd.z * 0.3 - p.z);
        let c = mat_rgb(m);
        let r = &mut self.fx.rng;
        let v = v3(tx * 2.6 + r.r(0.6), ty * 2.6 + 1.2, tz * 2.6 + r.r(0.6));
        self.fx.glow.spawn(r, p, v, [c[0] * 1.3, c[1] * 1.3, c[2] * 1.3], 0.025, 0.4, POpt { g: 2.5, sr: Some(0.0), ..Default::default() });
    }

    /// Crosshair text: what you are looking at and what it needs.
    pub(crate) fn update_look(&mut self) {
        if self.held.is_some() {
            self.look_text = if self.armed { "Let go to set it down · left click flicks it away · R + mouse turns it · tap R stands it up · wheel nearer/farther" } else { "Let go to set it down · hold left click and release to throw · R + mouse turns it · tap R stands it up · wheel nearer/farther" }.into();
            return;
        }
        if let Some(t) = self.interact_text() {
            self.look_key_mut().clear();
            self.look_text = t;
            return;
        }
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let Some(h) = self.raycast(cp, cd, 4.0, None) else {
            if let Some(ch) = self.raycast_chars(cp, cd, 4.0) {
                self.look_text = self.person_text(&ch);
                return;
            }
            self.look_key_mut().clear();
            self.look_text.clear();
            return;
        };
        if let Some(ch) = self.raycast_chars(cp, cd, h.t) {
            self.look_key_mut().clear();
            self.look_text = self.person_text(&ch);
            return;
        }
        let m = self.cell_mat(&h);
        let mt = material(m);
        let key = format!("{}:{},{},{}:{}", h.body.map_or("w".to_string(), |b| format!("b{b}:{}", self.body(b).map_or(0.0, |b| b.m))), h.x, h.y, h.z, m);
        if *self.look_key_mut() == key {
            return;
        }
        let t = if mt.class & class::LOOT != 0 {
            if h.body.is_none() {
                let w = &self.world;
                let n = h.win_cell().map_or(0, |k| self.flood(k, |j| w.mat[j] == m, 3200).len());
                format!("{} · ${} — press E", mt.name, fmt_money((n as f32 * mt.value).round() as i64))
            } else {
                format!("{} — press E", mt.name)
            }
        } else if m == id::BEDROCK {
            "Bedrock · indestructible".into()
        } else if let Some(bid) = h.body {
            let heavy = self.body(bid).is_some_and(|b| b.m > GRAB_MAX);
            format!("Loose {} · {}", low(mt.name), if heavy { "too heavy to lift" } else { "right mouse to grab" })
        } else {
            let mut t = format!("{} · {}", mt.name, mt.how);
            let k = h.win_cell().unwrap_or(usize::MAX);
            if self.heat.contains_key(&k) {
                let tc = self.cell_temp(k);
                t += &format!(" · {:.0} °C", tc);
                if mt.melts() && tc >= mt.melt {
                    let e = self.cell_e(k);
                    t += &format!(" · {}% melted", (((e - mt.melt) / mt.therm.lk().max(1e-3)) * 100.0).clamp(0.0, 100.0).round() as i32);
                } else if mt.melts() {
                    t += &format!(" (melts at {:.0} °C)", mt.melt);
                }
            }
            t
        };
        *self.look_key_mut() = key;
        self.look_text = t;
    }
}
