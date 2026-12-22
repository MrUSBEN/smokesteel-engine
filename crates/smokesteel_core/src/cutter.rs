//! Cutters: hold to cut a 5 cm kerf where you aim, as deep as the head reaches. Every head is a row (`CUTTERS`): how
//! deep it cuts from the surface it first touched, how fast (cells a second against tier-1 material), the hardest tier
//! it cuts, and how well it cuts each class of material (metal, masonry and stone, soft things like wood, glass); a
//! cell takes `tier / factor` of its rate, 0 = it cannot cut that at all. Sweep the aim to draw the cut; what the cut
//! frees falls by the support rule like anything else.

use crate::feedback::Act;
use crate::game::Game;
use crate::material::{class, material};
use crate::math::{v3, V3};
use crate::world::idx;

#[derive(Clone, Copy, Debug)]
pub struct CutterHead {
    pub name: &'static str,
    /// How deep it cuts from the surface (m).
    pub depth: f32,
    /// Cells a second through tier-1 material at factor 1.
    pub rate: f32,
    /// Hardest tier it cuts.
    pub max_tier: u8,
    /// Factor per class: metal, masonry/stone, soft (wood, plaster), glass.
    pub metal: f32,
    pub masonry: f32,
    pub soft: f32,
    pub glass: f32,
    /// Spark colour (sRGB hex) and whether it throws a spray of water (water jet).
    pub spark: u32,
    pub wet: bool,
    pub icon: u32,
}

/// Cutter heads, in the cutter's radial menu order.
pub static CUTTERS: [CutterHead; 5] = [
    CutterHead { name: "Angle grinder", depth: 0.06, rate: 24.0, max_tier: 4, metal: 1.0, masonry: 0.5, soft: 1.5, glass: 1.0, spark: 0xffc060, wet: false, icon: 0x3c8fd8 },
    CutterHead { name: "Plasma cutter", depth: 0.15, rate: 30.0, max_tier: 5, metal: 2.0, masonry: 0.0, soft: 0.6, glass: 0.0, spark: 0xa8d8ff, wet: false, icon: 0x9ad0ff },
    CutterHead { name: "Diamond saw", depth: 0.35, rate: 16.0, max_tier: 5, metal: 0.4, masonry: 1.6, soft: 2.0, glass: 1.5, spark: 0xffe0b0, wet: false, icon: 0xe0c060 },
    CutterHead { name: "Water jet", depth: 0.8, rate: 14.0, max_tier: 5, metal: 1.0, masonry: 1.0, soft: 1.0, glass: 1.0, spark: 0xd0e8ff, wet: true, icon: 0x40a0ff },
    CutterHead { name: "Wire saw", depth: 2.5, rate: 10.0, max_tier: 5, metal: 0.8, masonry: 1.0, soft: 1.0, glass: 1.0, spark: 0xffd090, wet: false, icon: 0xb0b0b0 },
];

/// Seconds a cell of material `m` takes for head `k` (None: it cannot cut it).
pub fn cut_time(k: &CutterHead, m: u8) -> Option<f32> {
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
    (f > 0.0).then(|| mt.tier.max(1) as f32 / (f * k.rate))
}

/// The cut in progress: distance to the surface it started on (along the aim), where the eye was, time owed.
#[derive(Clone, Copy, Debug, Default)]
pub struct CutState {
    pub on: bool,
    pub t0: f32,
    pub eye: V3,
    pub acc: f32,
    /// Cells cut since the trigger went down (HUD, tests).
    pub cells: u32,
    /// The last cut stopped at its depth (HUD).
    pub at_depth: bool,
}

impl Game {
    /// One frame of the cutter held down: cells along the aim come out at the head's rate (a frame may take several,
    /// one after another, the next found by the aim again) until the cut is as deep as the head reaches.
    pub(crate) fn cut_tick(&mut self, dt: f32) {
        let k = CUTTERS[self.opt[crate::tools::CUTTER].min(CUTTERS.len() - 1)];
        let (o, d) = (self.cam_pos, self.cam_dir);
        let range = crate::tools::TOOLS[crate::tools::CUTTER].range;
        self.cut.acc += dt;
        for step in 0..8 {
            let Some(h) = self.raycast(o, d, range, None) else {
                self.cut.on = false;
                self.cut.acc = 0.0;
                return;
            };
            let p = o + d * h.t;
            if h.body.is_some() {
                // loose pieces: it skids off them
                self.fx.jet(p, -d, 3.0, k.spark, 4.0, 0.6, 0.5);
                self.cut.acc = 0.0;
                return;
            }
            // the surface it started on: the nearest hit along the aim since the trigger went down (walking moves it)
            if !self.cut.on {
                self.cut = CutState { on: true, t0: h.t, eye: o, acc: self.cut.acc, ..Default::default() };
            }
            self.cut.t0 -= (o - self.cut.eye).dot(d);
            self.cut.eye = o;
            self.cut.t0 = self.cut.t0.min(h.t);
            let i = idx(h.x, h.y, h.z);
            let m = self.world.mat[i];
            if h.t - self.cut.t0 > k.depth {
                self.cut.at_depth = true;
                self.cut.acc = 0.0;
                if self.fx.rng.f() < 0.2 {
                    self.fx.sparks(p, 2, k.spark, 1.5, -d);
                }
                return;
            }
            self.cut.at_depth = false;
            let Some(per) = cut_time(&k, m) else {
                // it cannot cut this: it skids and sparks
                self.cut.acc = 0.0;
                if self.fx.rng.f() < 0.4 {
                    self.fx.jet(p, -d, 6.0, k.spark, 5.0, 0.4, 0.5);
                    self.fx.at(p, |fx| fx.clang());
                }
                return;
            };
            let n = v3(h.n.x, h.n.y, h.n.z);
            if self.cut.acc < per {
                // (between cells the wheel still throws what it grinds off, down and back at you)
                if step == 0 && !k.wet {
                    self.fx.feedback(Act::Cut, m, p, (n * 0.5 + self.cam_q.rot(v3(0.5, -0.7, 0.3))).norm(), 0.6);
                }
                return;
            }
            self.cut.acc -= per;
            let col = crate::material::color_of(m, self.world.shade[i], self.world.crack[i], self.world.burn[i]);
            self.sheet_loss(i);
            self.wear.remove(&i);
            self.heat.remove(&i);
            self.world.clear_cell(i);
            self.cut.cells += 1;
            if k.wet {
                let j = v3(self.fx.rng.r(0.6), 0.4, self.fx.rng.r(0.6));
                self.water.add(p + n * 0.03, n * 1.5 + j);
            } else {
                let _ = col;
                self.fx.feedback(Act::Cut, m, p, (n * 0.5 + self.cam_q.rot(v3(0.5, -0.7, 0.3))).norm(), 1.2);
            }
        }
        // (a frame owes at most 8 cells)
        self.cut.acc = self.cut.acc.min(1.0);
    }
}
