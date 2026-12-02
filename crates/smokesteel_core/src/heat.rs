//! Heat and melting (prototype `heatAt`, `updateHeat`): beam tools add heat around the aim point up to their
//! maximum; a voxel melts when its heat reaches its material's `melt`. Heat cools at 2.2/s and glows.

use crate::fx::POpt;
use crate::game::Game;
use crate::material::{class, id, material};
use crate::math::{v3, Quat, V3};
use crate::raycast::Hit;
use crate::tools::{LANCE, TOOLS};
use crate::world::{in_bounds, idx, xyz, VS};

pub struct HeatResult {
    pub melted: u32,
    pub max_r: f32,
    pub cold: u32,
    pub cold_m: u8,
}

fn heatable(t: usize, m: u8) -> bool {
    if m == 0 || m == id::BEDROCK || material(m).class & class::LOOT != 0 {
        return false;
    }
    if t == LANCE {
        return true;
    }
    material(m).class & class::METAL != 0 || m == id::WOOD
}

/// Glow colour for heat fraction t (0..1) of the melting point.
pub fn glow_color(t: f32) -> [f32; 3] {
    let t = t.min(1.0);
    if t < 0.5 {
        [0.25 + t * 1.3, 0.03 + t * 0.25, 0.0]
    } else {
        [0.9 + t * 0.1, 0.15 + (t - 0.5) * 1.5, (t - 0.5) * 0.7]
    }
}

impl Game {
    /// Heat a sphere of radius r at point c with tool t for dt seconds.
    pub fn heat_at(&mut self, h: &Hit, c: V3, r: f32, t: usize, dt: f32) -> HeatResult {
        let tl = TOOLS[t];
        let rr = r / VS;
        let spool = if t == LANCE { self.lance_spool } else { 1.0 };
        let mut res = HeatResult { melted: 0, max_r: 0.0, cold: 0, cold_m: 0 };
        match h.body {
            None => {
                let (lx, ly, lz) = (c.x / VS, c.y / VS, c.z / VS);
                for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
                    for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                        for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                            let d = ((x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2)).sqrt();
                            if d > rr {
                                continue;
                            }
                            let m = self.world.get(x, y, z);
                            if m == 0 {
                                continue;
                            }
                            if !heatable(t, m) {
                                if m != id::BEDROCK && material(m).class & class::LOOT == 0 {
                                    res.cold += 1;
                                    res.cold_m = m;
                                }
                                continue;
                            }
                            if !in_bounds(x, y, z) {
                                continue;
                            }
                            let k = idx(x, y, z);
                            let f = 1.0 - d / rr * 0.75;
                            let v = (self.heat.get(&k).copied().unwrap_or(0.0) + tl.rate * dt * f * spool).min(tl.max_t);
                            self.heat.insert(k, v);
                            let mp = material(m).melt;
                            res.max_r = res.max_r.max(v / mp);
                            if v >= mp {
                                let p = v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                                self.melt_fx(p, m);
                                self.sheet_loss(k);
                                self.world.clear_cell(k);
                                self.heat.remove(&k);
                                res.melted += 1;
                            }
                        }
                    }
                }
                if res.melted > 0 {
                    let p = v3((h.x as f32 + 0.5) * VS, (h.y as f32 + 0.5) * VS, (h.z as f32 + 0.5) * VS);
                    self.wake_near(p, 0.6);
                }
            }
            Some(bid) => {
                let Some(bi) = self.body_index(bid) else { return res };
                let l = self.bodies[bi].to_grid(c);
                let (lx, ly, lz) = (l.x / VS, l.y / VS, l.z / VS);
                let mut melt_pts = Vec::new();
                {
                    let b = &mut self.bodies[bi];
                    for y in (ly - rr).floor() as i32..=(ly + rr).floor() as i32 {
                        for z in (lz - rr).floor() as i32..=(lz + rr).floor() as i32 {
                            for x in (lx - rr).floor() as i32..=(lx + rr).floor() as i32 {
                                let d = ((x as f32 + 0.5 - lx).powi(2) + (y as f32 + 0.5 - ly).powi(2) + (z as f32 + 0.5 - lz).powi(2)).sqrt();
                                if d > rr {
                                    continue;
                                }
                                let m = b.get(x, y, z);
                                if m == 0 {
                                    continue;
                                }
                                if !heatable(t, m) {
                                    if material(m).class & class::LOOT == 0 {
                                        res.cold += 1;
                                        res.cold_m = m;
                                    }
                                    continue;
                                }
                                let k = b.idx(x, y, z);
                                let f = 1.0 - d / rr * 0.75;
                                let v = (b.heat.get(&k).copied().unwrap_or(0.0) + tl.rate * dt * f * spool).min(tl.max_t);
                                b.heat.insert(k, v);
                                let mp = material(m).melt;
                                res.max_r = res.max_r.max(v / mp);
                                if v >= mp {
                                    melt_pts.push((b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)), m));
                                    b.gm[k] = 0;
                                    b.heat.remove(&k);
                                    res.melted += 1;
                                }
                            }
                        }
                    }
                }
                for (p, m) in melt_pts {
                    self.melt_fx(p, m);
                }
                if res.melted > 0 {
                    let (pos, rad) = (self.bodies[bi].pos, self.bodies[bi].rad);
                    self.bodies[bi].wake();
                    self.wake_near(pos, rad + 0.3);
                    self.split_body(bid);
                }
            }
        }
        res
    }

    fn melt_fx(&mut self, p: V3, m: u8) {
        let r = &mut self.fx.rng;
        if r.f() < 0.35 {
            let q = v3(p.x + r.r(0.03), p.y, p.z + r.r(0.03));
            let v = v3(r.r(0.6), -0.2 - r.f() * 0.4, r.r(0.6));
            let c = [1.0, 0.45 + r.f() * 0.3, 0.08];
            let s = 0.012 + r.f() * 0.012;
            let l = 0.9 + r.f() * 0.9;
            self.fx.glow.spawn(r, q, v, c, s, l, POpt { g: 9.8, sr: Some(0.0), ..Default::default() });
        }
        if m == id::WOOD && self.fx.rng.f() < 0.6 {
            self.fx_smoke(p, 1, 0.04, crate::fluids::SmokeKind::Soot);
        }
    }

    pub fn update_heat(&mut self, dt: f32) {
        let cool = dt * 2.2;
        let w = &self.world;
        self.heat.retain(|&k, v| {
            *v -= cool;
            *v > 0.15 && w.mat[k] != 0
        });
        for b in &mut self.bodies {
            if b.heat.is_empty() {
                continue;
            }
            let gm = &b.gm;
            b.heat.retain(|&k, v| {
                *v -= cool;
                *v > 0.15 && gm[k] != 0
            });
        }
    }

    /// Glowing hot voxels as (model matrix, colour) for additive drawing (max 3000).
    pub fn hot_instances(&self, out: &mut Vec<([[f32; 4]; 4], [f32; 3])>) {
        let s = VS * 1.08;
        let sc = v3(s, s, s);
        let emit = |p: V3, q: Quat, t: f32, out: &mut Vec<([[f32; 4]; 4], [f32; 3])>| {
            if out.len() >= 3000 || t < 0.12 {
                return;
            }
            let c = glow_color(t);
            let k = (t * 1.6).min(1.0);
            out.push((q.compose(p, sc), [c[0] * k, c[1] * k, c[2] * k]));
        };
        for (&k, &v) in &self.heat {
            let (x, y, z) = xyz(k);
            let m = self.world.mat[k];
            if m == 0 {
                continue;
            }
            emit(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS), Quat::IDENTITY, v / material(m).melt, out);
        }
        for b in &self.bodies {
            for (&k, &v) in &b.heat {
                let m = b.gm[k];
                if m == 0 {
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS));
                emit(p, b.q, v / material(m).melt, out);
            }
        }
    }
}
