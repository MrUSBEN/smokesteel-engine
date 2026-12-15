//! Flying blades: a plasma slicer bolt, a big spinning disc, a spear. One rule for all of them: a blade flies with a
//! power budget and cuts what its edge sweeps through, each cell costing its material's tier over the blade's factor
//! for that class (metal, masonry and stone, soft things, glass; 0 = it cannot cut it), so it cuts as deep as the power
//! it has left. When the next cell costs more than it has, it stops: plasma fizzles out, a disc or spear sticks where it
//! stopped. People in its path are slashed, and a blade with power to spare takes the limb off. New blades (arrows,
//! heavier variants) are new rows of `SLICERS`.

use crate::game::{Game, Light};
use crate::material::{class, material};
use crate::math::{v3, V3};
use crate::world::{idx, in_bounds, VS};

#[derive(Clone, Copy, Debug)]
pub struct SlicerKind {
    pub name: &'static str,
    /// Launch speed (m/s), gravity on it (m/s²), seconds before it is gone in flight.
    pub speed: f32,
    pub grav: f32,
    pub life: f32,
    /// Cutting power it starts with (cell-tier units: a tier-4 steel cell costs 4 / `metal`).
    pub power: f32,
    /// Half the edge's width (m), across its flight and level with the ground (a spear's point is one cell).
    pub half_w: f32,
    /// Hardest tier it cuts, and its factor per class: metal, masonry/stone, soft (wood, flesh, plaster), glass.
    pub max_tier: u8,
    pub metal: f32,
    pub masonry: f32,
    pub soft: f32,
    pub glass: f32,
    /// An energy bolt (glows and lights its surroundings, fizzles out when spent) or a solid blade (sticks, for
    /// `stick_s` seconds, where it stops).
    pub plasma: bool,
    pub stick_s: f32,
    /// Power a person costs it, and the least power it needs left to take a limb off (0: never).
    pub flesh: f32,
    pub sever: f32,
    /// Drawn: length (spear) or size, spin (rad/s), body colour and glow (sRGB hex).
    pub size: f32,
    pub spin: f32,
    pub col: u32,
    pub glow: u32,
}

pub const PLASMA: usize = 0;
pub const DISC: usize = 1;
pub const SPEAR: usize = 2;

/// Every blade is a row (the slicer's radial menu, in order).
/// Speed (m/s) a cut gives a loose piece per cell cut away and per cell of the piece's mass.
pub const CUT_PUSH: f32 = 4.0;

pub static SLICERS: [SlicerKind; 3] = [
    SlicerKind { name: "Plasma slicer", speed: 70.0, grav: 0.0, life: 3.0, power: 90.0, half_w: 0.45, max_tier: 5, metal: 1.2, masonry: 1.0, soft: 1.5, glass: 2.0, plasma: true, stick_s: 0.0, flesh: 6.0, sever: 20.0, size: 0.9, spin: 0.0, col: 0x60d0ff, glow: 0x7fe0ff },
    SlicerKind { name: "Disc", speed: 32.0, grav: 1.5, life: 6.0, power: 45.0, half_w: 0.3, max_tier: 4, metal: 0.8, masonry: 0.7, soft: 1.5, glass: 2.0, plasma: false, stick_s: 20.0, flesh: 5.0, sever: 12.0, size: 0.6, spin: 40.0, col: 0xc8ccd0, glow: 0 },
    SlicerKind { name: "Spear", speed: 30.0, grav: 9.8, life: 8.0, power: 30.0, half_w: 0.0, max_tier: 4, metal: 0.6, masonry: 0.6, soft: 1.6, glass: 2.0, plasma: false, stick_s: 30.0, flesh: 8.0, sever: 0.0, size: 1.8, spin: 0.0, col: 0x6b4a2a, glow: 0 },
];

/// Power one cell of `m` costs blade `k` (None: it cannot cut it).
pub fn cell_cost(k: &SlicerKind, m: u8) -> Option<f32> {
    let mt = material(m);
    if m == 0 || mt.tier == 0 || mt.tier >= 90 || mt.tier > k.max_tier || mt.class & class::LOOT != 0 {
        return None;
    }
    let f = if mt.glass {
        k.glass
    } else if mt.class & class::METAL != 0 {
        k.metal
    } else if mt.class & (class::MASONRY | class::FIXED | class::GRAIN) != 0 {
        k.masonry
    } else {
        k.soft
    };
    (f > 0.0).then(|| mt.tier.max(1) as f32 / f)
}

/// A blade in flight (or stuck). Window metres.
#[derive(Clone, Copy, Debug)]
pub struct Slicer {
    pub kind: usize,
    pub p: V3,
    pub v: V3,
    /// Its edge's direction across the flight (level with the ground), fixed at launch.
    pub edge: V3,
    pub power: f32,
    pub age: f32,
    /// Stuck where it stopped (seconds left), or still flying (None).
    pub stuck: Option<f32>,
    /// Cells cut so far (tests, the event log).
    pub cut: u32,
}

impl Game {
    /// Throw or fire the blade picked in the slicer's radial menu.
    pub fn fire_slicer(&mut self) {
        let kind = self.opt[crate::tools::SLICER].min(SLICERS.len() - 1);
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        self.launch_slicer(kind, cp + cd * 0.6, cd);
        let k = &SLICERS[kind];
        if k.plasma {
            self.fx.noise(0.25, crate::fx::Filter::Band, 1800.0, 0.6);
        } else {
            self.fx.noise(0.15, crate::fx::Filter::Band, 700.0, 0.5);
        }
        self.recoil = 0.6;
    }

    /// Launch blade `kind` from `p` along `d` (also tests and scripts).
    pub fn launch_slicer(&mut self, kind: usize, p: V3, d: V3) {
        let k = &SLICERS[kind];
        let d = d.norm();
        let side = d.cross(V3::Y);
        let edge = if side.len() > 1e-3 { side.norm() } else { v3(1.0, 0.0, 0.0) };
        let v = d * k.speed + self.pl.v * 0.5;
        self.slicers.push(Slicer { kind, p, v, edge, power: k.power, age: 0.0, stuck: None, cut: 0 });
        self.events.log(self.now, "Blade", "launch", p, || format!("{} launched", k.name));
    }

    /// Fly, cut, stop and stick.
    pub(crate) fn update_slicers(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.slicers.len() {
            let mut s = self.slicers[i];
            let k = SLICERS[s.kind];
            s.age += dt;
            if let Some(t) = s.stuck {
                let t = t - dt;
                if t <= 0.0 {
                    self.slicers.swap_remove(i);
                    continue;
                }
                s.stuck = Some(t);
                self.slicers[i] = s;
                i += 1;
                continue;
            }
            if s.age > k.life {
                self.slicers.swap_remove(i);
                continue;
            }
            s.v.y -= k.grav * dt;
            let travel = s.v.len() * dt;
            let dir = s.v.norm();
            // in steps under a cell, so the edge sweeps every cell in its path
            let n = ((travel / (VS * 0.8)).ceil() as usize).max(1);
            let step = travel / n as f32;
            let mut stopped = false;
            for _ in 0..n {
                // people first: the edge passes through them
                if let Some(ch) = self.raycast_chars(s.p, dir, step) {
                    if s.power >= k.flesh {
                        s.power -= k.flesh;
                        self.melee_char(ch, dir, s.edge, crate::gore::Blow::Slash);
                        if k.sever > 0.0 && s.power >= k.sever {
                            self.tear_off(ch.c, ch.part);
                        }
                        self.hit_feedback(crate::game::Cross::Hit);
                    } else {
                        stopped = true;
                        break;
                    }
                }
                // loose pieces: cut a slot where it meets them, or stop in them
                if let Some(h) = self.raycast(s.p, dir, step, None) {
                    if let Some(bid) = h.body {
                        let at = s.p + dir * h.t;
                        let m = self.cell_mat(&h);
                        match cell_cost(&k, m) {
                            Some(c) if s.power >= c * 4.0 => {
                                let o = crate::damage::CarveOpts { shell: 0.02, chunks: 0.3, ..Default::default() };
                                let r = self.carve_body(bid, at, k.half_w.max(VS).min(0.12), crate::tools::SLICER, k.max_tier, &o);
                                s.power -= c * r.n.max(1) as f32;
                                // the cut pushes the piece by the momentum of what it cut away, not a fixed speed per step
                                // (a long cut through a light piece used to add 1.5 m/s per step and fling it)
                                if let Some(b) = self.body_mut(bid) {
                                    b.wake();
                                    b.v += dir * (CUT_PUSH * r.n.max(1) as f32 / b.m.max(1.0)).min(0.1);
                                }
                            }
                            _ => {
                                stopped = true;
                                s.p = at - dir * 0.02;
                                break;
                            }
                        }
                    }
                }
                s.p += dir * step;
                // the edge: every cell it is in now
                let w = (k.half_w / VS).round() as i32;
                for e in -w..=w {
                    let q = s.p + s.edge * (e as f32 * VS);
                    let (x, y, z) = q.cell();
                    if !in_bounds(x, y, z) {
                        continue;
                    }
                    let ci = idx(x, y, z);
                    let m = self.world.mat[ci];
                    if m == 0 {
                        continue;
                    }
                    let cost = cell_cost(&k, m);
                    match cost {
                        Some(c) if s.power >= c => {
                            s.power -= c;
                            s.cut += 1;
                            let mt = material(m);
                            if mt.class & class::METAL != 0 {
                                self.fx.sparks(q, 3, if k.plasma { k.glow } else { 0xffd890 }, 4.0, -dir);
                            } else if self.fx.rng.f() < 0.3 {
                                let col = crate::material::color_of(m, self.world.shade[ci], 0, self.world.burn[ci]);
                                self.fx.dust(q, col, 1, 0.03, 0.2);
                            }
                            self.sheet_loss(ci);
                            self.wear.remove(&ci);
                            self.heat.remove(&ci);
                            self.world.clear_cell(ci);
                        }
                        _ => {
                            // the centre of the edge met what it cannot cut (or it ran out): it stops there
                            if e == 0 || s.power < 1.0 {
                                stopped = true;
                            }
                        }
                    }
                }
                if stopped {
                    break;
                }
            }
            if stopped {
                let p = s.p;
                if k.plasma {
                    self.fx.sparks(p, 24, k.glow, 6.0, -dir);
                    self.fx.at(p, |fx| fx.clang());
                    self.events.log(self.now, "Blade", "spent", p, || format!("{} spent after {} cells", k.name, s.cut));
                    self.slicers.swap_remove(i);
                    continue;
                }
                self.fx.sparks(p, 8, 0xfff0c0, 3.0, -dir);
                self.fx.at(p, |fx| fx.clang());
                s.stuck = Some(k.stick_s);
                s.v = dir * 0.001;
                self.events.log(self.now, "Blade", "stuck", p, || format!("{} stuck after {} cells", k.name, s.cut));
            }
            self.slicers[i] = s;
            i += 1;
        }
    }

    /// Plasma bolts light what they pass.
    pub(crate) fn slicer_lights(&self, out: &mut Vec<Light>) {
        for s in self.slicers.iter().filter(|s| SLICERS[s.kind].plasma && s.stuck.is_none()).take(6) {
            let c = SLICERS[s.kind].glow;
            let col = [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0];
            out.push(Light { pos: s.p, color: col, intensity: 1.6, range: 5.0, ..Default::default() });
        }
    }
}
