//! The demo wing's loose and moving parts (the rooms themselves are built by `level::demo_wing`): ropes, a chain,
//! a cable holding a crate, a curtain, a flag and soft blobs in the soft room; the gas pockets in the gas room; the
//! radioactive goo; and the blacksmith's crucible and pickaxe. Everything is placed, nothing is scripted.

use crate::game::Game;
use crate::gas::{gas, CELL_L, GSIZE};
use crate::level::{B_BENCH, B_PIT, G_BELL, G_TANK, R_GOO, S_BEAM};
use crate::math::{v3, V3};
use crate::soft::soft;
use crate::world::VS;

/// Cell coordinate to metres (cell centre).
fn c(x: i32) -> f32 {
    (x as f32 + 0.5) * VS
}

impl Game {
    pub fn setup_demos(&mut self) {
        // ---- soft room: things hanging from the beam, blobs on the floor ----
        let [sx0, _, sy, sz] = S_BEAM;
        let under = |x: i32| v3(c(x), sy as f32 * VS - 0.03, c(sz) + 0.05);
        for (k, def) in [soft::ROPE, soft::CHAIN].into_iter().enumerate() {
            self.spawn_soft_at(def, under(sx0 + 10 + k as i32 * 12));
        }
        // a cable holding a crate off the floor
        let top = under(sx0 + 36);
        let bot = top - V3::Y * 1.2;
        if let Some(si) = self.spawn_strand(soft::CABLE, top, bot, 1.0) {
            self.pin_soft(si, 0);
            let crate_ = crate::sandbox::OBJECTS[3];
            if let Some(bid) = self.spawn_object(&crate_, bot - V3::Y * (crate_.size[1] + 0.02), 0.0, None) {
                let last = self.softs.list[si].x.len() - 1;
                self.tie_soft(si, last, bid);
            }
        }
        // a curtain from the beam
        self.spawn_soft_at(soft::CLOTH, under(sx0 + 60));
        // a flag on the pole by the door, pinned along its left edge
        let d = crate::soft::SOFTS[soft::FLAG];
        let (nu, nv) = (((0.7 / d.seg) as usize).max(2) + 1, ((0.45 / d.seg) as usize).max(2) + 1);
        let o = v3(c(356) + 0.04, 44.0 * VS - 0.05, c(340));
        if let Some(si) = self.spawn_sheet(soft::FLAG, o, v3(-1.0, 0.0, 0.0), v3(0.0, -1.0, 0.0), nu, nv) {
            for j in 0..nv {
                self.pin_soft(si, j * nu);
            }
        }
        for (k, def) in [soft::BALL, soft::BALL, soft::JELLY, soft::JELLY].into_iter().enumerate() {
            self.spawn_soft_at(def, v3(c(300 + k as i32 * 14), 0.6, c(410)));
        }
        // ---- gas room: carbon dioxide in the tank, hydrogen under the bell ----
        self.fill_gas(G_TANK, gas::CO2);
        self.fill_gas(G_BELL, gas::H2);
        // light things to blow about with the wind
        for (k, o) in [0usize, 2, 0, 2, 3].into_iter().enumerate() {
            let def = crate::sandbox::OBJECTS[o];
            self.spawn_object(&def, v3(c(110 + k as i32 * 12), 0.5, c(410)), k as f32, None);
        }
        // ---- radiation room: a tank of radioactive goo ----
        let [gx0, gx1, gy0, gy1, gz0, gz1] = R_GOO;
        for y in gy0..gy1 - 2 {
            for z in gz0..gz1 {
                for x in gx0..gx1 {
                    self.water.add_kind(v3(c(x), c(y), c(z)), V3::ZERO, crate::fluids::fluid::RADIOACTIVE, v3(c(x), c(y), c(z)));
                }
            }
        }
        // ---- blacksmith: the crucible beside the forge, the pickaxe on the bench ----
        let [px0, _, _, py1, pz0, _] = B_PIT;
        let cr = crate::sandbox::OBJECTS[crate::sandbox::CRUCIBLE];
        self.spawn_object(&cr, v3(c(px0 - 14), cr.size[1] + 0.21, c(pz0 - 12)), 0.0, None);
        let _ = py1;
        let [bx0, bx1, bz0, bz1, by] = B_BENCH;
        self.items.push(crate::interact::WorldItem { item: crate::interact::item::PICKAXE, p: v3(c((bx0 + bx1) / 2), by as f32 * VS + 0.04, c((bz0 + bz1) / 2)), yaw: 0.4 });
    }

    /// Fill a box of cells (x0, x1, y0, y1, z0, z1) with gas species `s`.
    fn fill_gas(&mut self, b: [i32; 6], s: u8) {
        let [x0, x1, y0, y1, z0, z1] = b;
        let step = GSIZE / VS;
        let mut y = y0 as f32 + step * 0.5;
        while y < y1 as f32 {
            let mut z = z0 as f32 + step * 0.5;
            while z < z1 as f32 {
                let mut x = x0 as f32 + step * 0.5;
                while x < x1 as f32 {
                    self.emit_gas(v3(x * VS, y * VS, z * VS), s, CELL_L * 0.9, 0.0);
                    x += step;
                }
                z += step;
            }
            y += step;
        }
    }
}
