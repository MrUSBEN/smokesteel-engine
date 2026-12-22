//! Blasts against solid metal: one rule for every metal and every blast (a pipe bomb, an RPG, a bunker buster, a
//! shell, a meteor). Explosives never break metal by tier (`tools::can_break`); what a blast does to the metal it
//! reaches comes from how hard it pushes there against the metal's own numbers, the same `SheetProps` that dent and tear
//! sheets (stiffness `k`, stretch limit `tear`, toughness `tough`), and the repeat-hit rule every surface follows (the
//! `wear` map):
//!
//! * push at a cell = the blast's strength (`cap`, dent depth in cells) × falloff with distance × the metal's `k`,
//!   raised by the fatigue already in that cell (`1 + wear / chip_at`);
//! * under one cell: it only fatigues (wear builds, the skin cracks): enough small blasts and it gives;
//! * one cell or more: it bends: the exposed metal is pushed away from the blast by that many cells (up to `MAX_BEND`),
//!   farthest cells first, so a beam or plate moves as a piece and bows instead of scattering;
//! * at or past `tear` (or fatigue past `chip_at × (1 + tough/10)`): it rips (the cell is torn out).
//!
//! Generated tower legs and plates (steel plate: k 0.45, tear 4.2) bend under an RPG's edge and rip at its centre;
//! armour bends; vault steel (k 0.08) barely bends under a heavy missile and takes many to tear.

use crate::damage::cell_center;
use crate::game::Game;
use crate::material::{class, color_of, id, material};
use crate::math::{v3, V3};
use crate::tools::chip_at;
use crate::world::{idx, in_bounds, VS};

/// Farthest a blast reaches metal (m), as a share of its radius, and at most.
const REACH_K: f32 = 1.8;
const REACH_MAX: f32 = 3.0;
/// Most cells one bend moves a cell.
const MAX_BEND: f32 = 3.0;
/// Metal cells one blast works on at most (a big blast against a steel tank).
const BUDGET: usize = 40_000;

/// How a metal answers a push: stiffness, stretch limit (cells), toughness. Metals without sheet numbers (rebar,
/// brass, copper, lead, scrap) take these.
fn response(m: u8) -> (f32, f32, f32) {
    let mt = material(m);
    match mt.sheet {
        Some(s) => (s.k, s.tear, mt.tough),
        None => (0.6, 3.0, 3.0),
    }
}

/// What a blast did to metal (for tests and the event log).
#[derive(Clone, Copy, Debug, Default)]
pub struct MetalBlast {
    pub worn: u32,
    pub bent: u32,
    pub torn: u32,
}

impl Game {
    /// A blast of strength `cap` (dent depth in cells, as the tools' `cap`) and radius `r` (m) at `p` against the solid
    /// metal around it (sheet metal has its own height-field rule: `blast_metal`).
    pub fn blast_solid_metal(&mut self, p: V3, r: f32, cap: f32) -> MetalBlast {
        let mut out = MetalBlast::default();
        let reach = (r * REACH_K).min(REACH_MAX);
        if cap <= 0.0 || reach <= 0.0 {
            return out;
        }
        let lo = [((p.x - reach) / VS).floor() as i32, ((p.y - reach) / VS).floor().max(0.0) as i32, ((p.z - reach) / VS).floor() as i32];
        let hi = [((p.x + reach) / VS).floor() as i32, ((p.y + reach) / VS).floor() as i32, ((p.z + reach) / VS).floor() as i32];
        if hi[1] < lo[1] {
            return out;
        }
        let n = [hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1];
        let mut mb = vec![0u8; (n[0] * n[1] * n[2]) as usize];
        self.world.mat.read_box(lo, n, &mut mb);
        let at = |x: i32, y: i32, z: i32| -> Option<usize> {
            let (a, b, c) = (x - lo[0], y - lo[1], z - lo[2]);
            (a >= 0 && b >= 0 && c >= 0 && a < n[0] && b < n[1] && c < n[2]).then(|| (a + n[0] * (c + n[2] * b)) as usize)
        };
        // exposed metal cells in reach, with their push
        let mut cand: Vec<(f32, i32, i32, i32, f32)> = Vec::new();
        let (world, wear) = (&self.world, &self.wear);
        let mut found: Vec<Vec<(f32, i32, i32, i32, f32)>> = vec![Vec::new(); n[1] as usize];
        crate::pool::par_each(&mut found, |ly, cand| {
            let y = lo[1] + ly as i32;
            for z in lo[2]..=hi[2] {
                for x in lo[0]..=hi[0] {
                    let m = mb[at(x, y, z).unwrap()];
                    if m == 0 || m == id::BEDROCK || material(m).class & class::METAL == 0 {
                        continue;
                    }
                    let c = cell_center(x, y, z);
                    let d = c.dist(p);
                    if d > reach {
                        continue;
                    }
                    let open = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(a, b, cc)| at(x + a, y + b, z + cc).map_or(!world.solid(x + a, y + b, z + cc), |k| mb[k] == 0));
                    if !open {
                        continue;
                    }
                    let i = idx(x, y, z);
                    if world.owner[i] != 0 {
                        // sheets dent by their own rule
                        continue;
                    }
                    let (k, _, _) = response(m);
                    let e = 1.0 - d / reach;
                    let fat = wear.get(&i).copied().unwrap_or(0.0) / chip_at(m);
                    let push = cap * e * k * (1.0 + fat);
                    if push < 0.05 {
                        continue;
                    }
                    cand.push((d, x, y, z, push));
                }
            }
        });
        found.into_iter().for_each(|l| cand.extend(l));
        cand.truncate(BUDGET);
        // farthest first: the cells in front move out of the way of the ones behind them
        cand.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut sparks: Vec<(V3, V3)> = Vec::new();
        for (d, x, y, z, push) in cand {
            let i = idx(x, y, z);
            let m = self.world.mat[i];
            if m == 0 || material(m).class & class::METAL == 0 {
                continue;
            }
            let (k, tear, tough) = response(m);
            let c = cell_center(x, y, z);
            let dir = if d > 1e-3 { (c - p) * (1.0 / d) } else { v3(0.0, 1.0, 0.0) };
            // every blast fatigues what it reaches (the repeat-hit rule)
            let w = self.wear.get(&i).copied().unwrap_or(0.0) + push / k.max(0.05) * 0.5;
            let limit = chip_at(m) * (1.0 + tough / 10.0);
            if push >= tear || w >= limit {
                // torn out
                let col = color_of(m, self.world.shade[i], 3, self.world.burn[i]);
                self.fx.chunk(c, col, dir.x, dir.y + 0.3, dir.z, 2.5);
                self.wear.remove(&i);
                self.heat.remove(&i);
                self.world.clear_cell(i);
                if sparks.len() < 24 {
                    sparks.push((c, dir));
                }
                out.torn += 1;
                continue;
            }
            self.wear.insert(i, w);
            if push < 1.0 {
                if self.world.crack[i] < 3 {
                    self.world.crack[i] += 1;
                    self.world.mark_dirty(x, y, z);
                }
                out.worn += 1;
                continue;
            }
            // bent: pushed along the blast by up to `MAX_BEND` cells, to the farthest free cell on the way
            let s = push.min(MAX_BEND).floor() as i32;
            let mut to = None;
            for step in 1..=s {
                let q = c + dir * (step as f32 * VS);
                let (qx, qy, qz) = ((q.x / VS).floor() as i32, (q.y / VS).floor() as i32, (q.z / VS).floor() as i32);
                if (qx, qy, qz) == (x, y, z) {
                    continue;
                }
                if !in_bounds(qx, qy, qz) || self.world.solid(qx, qy, qz) || self.world.mat[idx(qx, qy, qz)] != 0 {
                    break;
                }
                to = Some((qx, qy, qz));
            }
            let Some((qx, qy, qz)) = to else {
                out.worn += 1;
                continue;
            };
            let j = idx(qx, qy, qz);
            let (sh, cr, bu) = (self.world.shade[i], self.world.crack[i], self.world.burn[i]);
            let heat = self.heat.remove(&i);
            self.wear.remove(&i);
            self.world.clear_cell(i);
            self.world.set(qx, qy, qz, m);
            self.world.shade[j] = sh;
            self.world.crack[j] = cr.max(1);
            self.world.burn[j] = bu;
            self.world.mark_dirty(qx, qy, qz);
            self.world.mark_stab(qx, qy, qz);
            self.wear.insert(j, w);
            if let Some(h) = heat {
                self.heat.insert(j, h);
            }
            out.bent += 1;
        }
        for (c, dir) in sparks {
            self.fx.feedback(crate::feedback::Act::Tear, crate::material::id::STEEL_PLATE, c, dir, 0.5);
        }
        if out.torn > 0 {
            self.fx.at(p, |fx| fx.tear());
        } else if out.bent > 0 {
            self.fx.at(p, |fx| fx.dent(out.bent.min(8) as f32));
        }
        if out.bent + out.torn > 0 {
            let o = out;
            self.events.log(self.now, "Blast", "metal", p, || format!("metal: {} bent, {} torn, {} fatigued", o.bent, o.torn, o.worn));
        }
        out
    }
}
