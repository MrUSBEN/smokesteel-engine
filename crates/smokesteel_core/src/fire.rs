//! Fire: one rule for every flammable voxel, in the world and in loose bodies. A voxel whose heat passes its
//! material's `ignite` starts burning with `fuel` seconds of fuel. While it burns it needs air (a voxel walled in on
//! every side only smoulders), chars black, and heats its neighbours — most above it, least below — up to the flame's
//! heat, so fire climbs walls and creeps along floors at a pace set by the materials' numbers. It also heats loose
//! objects, people and the world cells it licks. Fluids with `douse` put it out. A voxel whose fuel is spent is gone,
//! and the structure rule decides what falls.

use std::collections::HashMap;

use crate::game::{Game, Light};
use crate::heat::Heated;
use crate::material::material;
use crate::math::{v3, V3};
use crate::world::{idx, in_bounds, xyz, VS};

/// Seconds between fire steps.
pub const FIRE_TICK: f32 = 0.1;
/// Heat a burning voxel gives a neighbour per second (kelvin on steel; wood, holding less heat, warms 4x faster):
/// beside it, above it (the flame rises), below it.
pub const SPREAD_SIDE: f32 = 60.0;
pub const SPREAD_UP: f32 = 160.0;
pub const SPREAD_DOWN: f32 = 4.0;
/// Flame temperature (°C): what fire can heat things up to (ignites wood and cloth, below wood's 600 °C char-away
/// point so a flame lights its neighbours rather than vaporising them; softens nothing structural,
/// never melts steel or fuses sand).
pub const FLAME_T: f32 = 500.0;
/// Heat per second flames give a person standing in them, and the most they can reach.
pub const FLAME_CHAR: f32 = 3.0;
pub const FLAME_CHAR_MAX: f32 = 4.0;
/// A voxel with no air beside it burns this much slower and spreads nothing.
pub const SMOULDER: f32 = 0.2;
/// Char a fire leaves on whatever it touched (burn channel, 15 = black): the surface layer next to a flame is
/// scorched in step with how far the flame has burnt, and the layer under a voxel that burnt away is left at this.
pub const SCORCH_LAYER: u8 = 9;
/// Most burning voxels stepped per tick (the rest wait their turn).
const BUDGET: usize = 4000;

const NB6: [(i32, i32, i32); 6] = [(0, 1, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];

fn spread_rate(dy: i32) -> f32 {
    match dy {
        1 => SPREAD_UP,
        -1 => SPREAD_DOWN,
        _ => SPREAD_SIDE,
    }
}

fn center(x: i32, y: i32, z: i32) -> V3 {
    v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS)
}

impl Game {
    /// Whether anything is burning (world voxels or loose bodies).
    pub fn any_fire(&self) -> bool {
        !self.fires.is_empty() || self.bodies.iter().any(|b| !b.fire.is_empty())
    }

    pub(crate) fn update_fires(&mut self, dt: f32) {
        self.fire_t += dt;
        if self.fire_t < FIRE_TICK {
            return;
        }
        let tick = self.fire_t;
        self.fire_t = 0.0;
        if !self.any_fire() {
            self.fire_lights.clear();
            return;
        }
        // flame points (where a burning voxel meets air) heat what is around them
        let mut flames: Vec<V3> = Vec::new();
        self.burn_world(tick, &mut flames);
        self.burn_bodies(tick, &mut flames);
        self.flames_heat(tick, &flames);
        self.fire_fx(&flames);
    }

    /// Step burning world voxels.
    fn burn_world(&mut self, tick: f32, flames: &mut Vec<V3>) {
        let mut keys: Vec<usize> = self.fires.keys().copied().collect();
        if keys.len() > BUDGET {
            keys.sort_unstable();
            let s = self.fire_scan % keys.len();
            keys.rotate_left(s);
            keys.truncate(BUDGET);
            self.fire_scan = self.fire_scan.wrapping_add(BUDGET);
        }
        let scale = (self.fires.len() as f32 / BUDGET as f32).max(1.0);
        let mut out: Vec<usize> = Vec::new();
        let mut heat: Vec<(usize, f32)> = Vec::new();
        let mut scorch: Vec<(usize, u8)> = Vec::new();
        for k in keys {
            let m = self.world.mat[k];
            let mt = material(m);
            if m == 0 || mt.ignite <= 0.0 {
                out.push(k);
                continue;
            }
            let (x, y, z) = xyz(k);
            let mut air = None;
            let mut near: [(usize, f32); 6] = [(0, 0.0); 6];
            let mut nn = 0;
            for &(dx, dy, dz) in &NB6 {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if !in_bounds(nx, ny, nz) {
                    continue;
                }
                let j = idx(nx, ny, nz);
                if self.world.mat[j] == 0 {
                    if air.is_none() || dy == 1 {
                        air = Some((dx, dy, dz));
                    }
                } else {
                    near[nn] = (j, spread_rate(dy) * tick * scale);
                    nn += 1;
                }
            }
            let burn = if air.is_some() { tick * scale } else { tick * scale * SMOULDER };
            let left = self.fires.get(&k).copied().unwrap_or(0.0) - burn;
            // no air: it smoulders, and the heat stays put instead of spreading
            if air.is_some() {
                heat.extend_from_slice(&near[..nn]);
            }
            if let Some((dx, dy, dz)) = air {
                let p = center(x, y, z) + v3(dx as f32, dy as f32, dz as f32) * (VS * 0.6);
                flames.push(p);
            }
            // char toward black as the fuel goes
            let ch = ((1.0 - left.max(0.0) / mt.fuel.max(0.1)) * 15.0).round().clamp(0.0, 15.0) as u8;
            let ch = ch / 3 * 3;
            if ch > self.world.burn[k] {
                self.world.burn[k] = ch;
                self.world.mark_dirty(x, y, z);
            }
            if air.is_some() {
                let sc = (ch * 2 / 3).min(SCORCH_LAYER) / 3 * 3;
                if sc > 0 {
                    scorch.extend(near[..nn].iter().map(|&(j, _)| (j, sc)));
                }
            }
            if left <= 0.0 {
                out.push(k);
                self.burn_out_world(k);
            } else {
                self.fires.insert(k, left);
            }
        }
        for k in out {
            self.fires.remove(&k);
        }
        for (j, sc) in scorch {
            self.scorch_world(j, sc);
        }
        for (j, add) in heat {
            self.heat_world(j, add, FLAME_T);
        }
    }

    /// Raise the char on world voxel `j` to `to` (never lowers it).
    pub(crate) fn scorch_world(&mut self, j: usize, to: u8) {
        if self.world.mat[j] > 1 && self.world.burn[j] < to {
            self.world.burn[j] = to;
            let (x, y, z) = xyz(j);
            self.world.mark_dirty(x, y, z);
        }
    }

    /// A world voxel's fuel is spent: it crumbles to ash and smoke, and whatever it held up is checked.
    fn burn_out_world(&mut self, k: usize) {
        let (x, y, z) = xyz(k);
        let p = center(x, y, z);
        if self.fx.rng.f() < 0.4 {
            self.fx.dust(p, [0.16, 0.14, 0.13], 2, 0.03, 0.2);
        }
        self.sheet_loss(k);
        self.world.clear_cell(k);
        self.heat.remove(&k);
        // the layer it burnt against keeps the char
        for &(dx, dy, dz) in &NB6 {
            if in_bounds(x + dx, y + dy, z + dz) {
                self.scorch_world(idx(x + dx, y + dy, z + dz), SCORCH_LAYER);
            }
        }
        self.wake_near(p, 0.3);
        self.stab_t = self.stab_t.max(0.3);
    }

    /// Step burning cells of loose bodies (same rule, in the body's own grid; flames also heat the world).
    fn burn_bodies(&mut self, tick: f32, flames: &mut Vec<V3>) {
        let mut split: Vec<u32> = Vec::new();
        let mut world_heat: Vec<V3> = Vec::new();
        for bi in 0..self.bodies.len() {
            if self.bodies[bi].fire.is_empty() {
                continue;
            }
            let b = &mut self.bodies[bi];
            let keys: Vec<usize> = b.fire.keys().copied().collect();
            let mut heat: Vec<(usize, f32)> = Vec::new();
            let mut gone = false;
            for k in keys {
                let m = b.gm[k];
                let mt = material(m);
                if m == 0 || mt.ignite <= 0.0 {
                    b.fire.remove(&k);
                    continue;
                }
                let (x, y, z) = b.cell_of(k);
                let mut air = None;
                // "up" is the world's up, whatever way the body lies
                let up_l = b.q.conj().rot(V3::Y);
                for &(dx, dy, dz) in &NB6 {
                    let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                    let up = v3(dx as f32, dy as f32, dz as f32).dot(up_l);
                    let wdy = if up > 0.5 { 1 } else if up < -0.5 { -1 } else { 0 };
                    if b.get(nx, ny, nz) == 0 {
                        if air.is_none() || wdy == 1 {
                            air = Some(v3(dx as f32, dy as f32, dz as f32));
                        }
                    } else {
                        heat.push((b.idx(nx, ny, nz), spread_rate(wdy) * tick));
                    }
                }
                let ch0 = (((1.0 - (b.fire.get(&k).copied().unwrap_or(0.0) - tick).max(0.0) / mt.fuel.max(0.1)) * 15.0).round().clamp(0.0, 15.0) as u8) / 3 * 3;
                let sc = if air.is_some() { (ch0 * 2 / 3).min(SCORCH_LAYER) / 3 * 3 } else { 0 };
                let out_now = b.fire.get(&k).copied().unwrap_or(0.0) - tick <= 0.0 && air.is_some();
                let sc = if out_now { SCORCH_LAYER } else { sc };
                if sc > 0 {
                    for &(dx, dy, dz) in &NB6 {
                        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                        if b.get(nx, ny, nz) != 0 {
                            let j = b.idx(nx, ny, nz);
                            if b.gb[j] < sc {
                                b.gb[j] = sc;
                                b.rev = b.rev.wrapping_add(1);
                            }
                        }
                    }
                }
                let burn = if air.is_some() { tick } else { tick * SMOULDER };
                let left = b.fire.get(&k).copied().unwrap_or(0.0) - burn;
                if let Some(a) = air {
                    let p = b.to_world(v3((x as f32 + 0.5) * VS, (y as f32 + 0.5) * VS, (z as f32 + 0.5) * VS) + a * (VS * 0.6));
                    flames.push(p);
                    world_heat.push(p);
                }
                let ch = (((1.0 - left.max(0.0) / mt.fuel.max(0.1)) * 15.0).round().clamp(0.0, 15.0) as u8) / 3 * 3;
                if ch > b.gb[k] {
                    b.gb[k] = ch;
                    b.rev = b.rev.wrapping_add(1);
                }
                if left <= 0.0 {
                    b.fire.remove(&k);
                    b.gm[k] = 0;
                    b.heat.remove(&k);
                    b.rev = b.rev.wrapping_add(1);
                    gone = true;
                } else {
                    b.fire.insert(k, left);
                }
            }
            for (j, add) in heat {
                gone |= self.heat_body(bi, j, add, FLAME_T) == Heated::Changed;
            }
            if gone {
                self.bodies[bi].wake();
                split.push(self.bodies[bi].id);
            }
        }
        // body flames heat the world cells they lick
        for p in world_heat {
            let (x, y, z) = p.cell();
            for &(dx, dy, dz) in &[(0, 0, 0), (0, 1, 0), (0, -1, 0)] {
                if in_bounds(x + dx, y + dy, z + dz) {
                    self.heat_world(idx(x + dx, y + dy, z + dz), SPREAD_SIDE * FIRE_TICK, FLAME_T);
                }
            }
        }
        for id in split {
            self.split_body(id);
        }
    }

    /// Flames heat loose bodies and people next to them (world fires set crates and vegetables alight).
    fn flames_heat(&mut self, tick: f32, flames: &[V3]) {
        if flames.is_empty() {
            return;
        }
        // bodies: bin flames at 0.5 m so each body only looks at flames near it
        let mut bins: HashMap<(i32, i32, i32), Vec<V3>> = HashMap::new();
        for &p in flames {
            bins.entry(((p.x * 2.0).floor() as i32, (p.y * 2.0).floor() as i32, (p.z * 2.0).floor() as i32)).or_default().push(p);
        }
        let mut hits: Vec<(usize, usize)> = Vec::new();
        for (bi, b) in self.bodies.iter().enumerate() {
            let r = b.rad + VS;
            let (x0, y0, z0) = (((b.pos.x - r) * 2.0).floor() as i32, ((b.pos.y - r) * 2.0).floor() as i32, ((b.pos.z - r) * 2.0).floor() as i32);
            let (x1, y1, z1) = (((b.pos.x + r) * 2.0).floor() as i32, ((b.pos.y + r) * 2.0).floor() as i32, ((b.pos.z + r) * 2.0).floor() as i32);
            for by in y0..=y1 {
                for bz in z0..=z1 {
                    for bx in x0..=x1 {
                        let Some(list) = bins.get(&(bx, by, bz)) else { continue };
                        for &p in list {
                            if p.dist_sq(b.pos) > r * r {
                                continue;
                            }
                            // the cells around the flame point in the body's grid
                            let l = b.to_grid(p);
                            let (cx, cy, cz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
                            for &(dx, dy, dz) in NB6.iter().chain(std::iter::once(&(0, 0, 0))) {
                                if b.get(cx + dx, cy + dy, cz + dz) != 0 {
                                    hits.push((bi, b.idx(cx + dx, cy + dy, cz + dz)));
                                }
                            }
                        }
                    }
                }
            }
        }
        hits.sort_unstable();
        hits.dedup();
        let mut changed: Vec<u32> = Vec::new();
        for (bi, k) in hits {
            if self.heat_body(bi, k, SPREAD_SIDE * tick, FLAME_T) == Heated::Changed {
                changed.push(self.bodies[bi].id);
            }
        }
        changed.dedup();
        for id in changed {
            self.split_body(id);
        }
        // people standing in flames
        let mut burns: Vec<(usize, V3)> = Vec::new();
        for (ci, c) in self.chars.iter().enumerate() {
            let cc = c.center();
            if let Some(&p) = flames.iter().find(|p| {
                let d = v3(p.x - cc.x, 0.0, p.z - cc.z);
                d.len_sq() < 0.3 * 0.3 && p.y > cc.y - 1.2 && p.y < cc.y + 0.9
            }) {
                burns.push((ci, p));
            }
        }
        for (ci, p) in burns {
            self.heat_char(ci, p, 0.12, FLAME_CHAR * tick, FLAME_CHAR_MAX);
        }
    }

    /// Flames, soot and crackle for a sample of the flame points, and lights for the biggest clusters.
    fn fire_fx(&mut self, flames: &[V3]) {
        let n = flames.len();
        let shown = n.div_ceil(4).min(18);
        for s in 0..shown {
            let p = flames[(s * 7919 + self.fx.rng.below(n.max(1))) % n];
            self.fx.fire(p, 1, 0.8, false);
            if self.fx.rng.f() < 0.35 {
                self.fx_smoke(p + v3(0.0, 0.06, 0.0), 1, 0.05, crate::fluids::SmokeKind::Soot);
            }
        }
        if n > 0 && self.now - self.crackle_t > 0.18 {
            self.crackle_t = self.now;
            let vol = (0.04 + n as f32 * 0.002).min(0.22);
            let f = 1800.0 + self.fx.rng.f() * 1400.0;
            self.fx.noise(vol, crate::fx::Filter::High, f, 0.05);
        }
        // lights: 0.6 m bins, biggest first
        let mut bins: HashMap<(i32, i32, i32), (V3, f32)> = HashMap::new();
        for &p in flames {
            let e = bins.entry(((p.x / 0.6).floor() as i32, (p.y / 0.6).floor() as i32, (p.z / 0.6).floor() as i32)).or_insert((V3::ZERO, 0.0));
            e.0 += p;
            e.1 += 1.0;
        }
        let mut v: Vec<(V3, f32)> = bins.into_values().map(|(s, c)| (s / c, c)).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v.truncate(4);
        self.fire_lights = v;
    }

    /// Lights from burning voxels (flicker each frame).
    pub fn fire_light_list(&self, out: &mut Vec<Light>) {
        for (k, &(p, c)) in self.fire_lights.iter().enumerate() {
            let f = 0.8 + 0.2 * (self.now * 17.0 + k as f32 * 2.3).sin() * (self.now * 7.3 + k as f32).cos();
            out.push(Light { pos: p + v3(0.0, 0.15, 0.0), color: [1.0, 0.55, 0.2], intensity: (0.35 + c.sqrt() * 0.1).min(1.4) * f, range: (1.2 + c.sqrt() * 0.25).min(4.5), ..Default::default() });
        }
    }

    /// Fluid particle at `p` with `douse` > 0 puts out fire in the cells around it (world and bodies); returns
    /// whether it hit fire.
    pub(crate) fn douse_at(&mut self, p: V3, douse: f32) -> bool {
        let (x, y, z) = p.cell();
        let mut hit = false;
        for &(dx, dy, dz) in NB6.iter().chain(std::iter::once(&(0, 0, 0))) {
            if !in_bounds(x + dx, y + dy, z + dz) {
                continue;
            }
            let k = idx(x + dx, y + dy, z + dz);
            if self.fires.contains_key(&k) && self.fx.rng.f() < douse {
                self.fires.remove(&k);
                self.heat.remove(&k);
                hit = true;
            }
        }
        for b in &mut self.bodies {
            if b.fire.is_empty() || b.pos.dist_sq(p) > (b.rad + VS) * (b.rad + VS) {
                continue;
            }
            let l = b.to_grid(p);
            let (cx, cy, cz) = ((l.x / VS).floor() as i32, (l.y / VS).floor() as i32, (l.z / VS).floor() as i32);
            for &(dx, dy, dz) in NB6.iter().chain(std::iter::once(&(0, 0, 0))) {
                let (nx, ny, nz) = (cx + dx, cy + dy, cz + dz);
                if nx < 0 || ny < 0 || nz < 0 || nx >= b.w || ny >= b.h || nz >= b.d {
                    continue;
                }
                let k = b.idx(nx, ny, nz);
                if b.fire.contains_key(&k) {
                    b.fire.remove(&k);
                    b.heat.remove(&k);
                    hit = true;
                }
            }
        }
        if hit && self.fx.rng.f() < 0.5 {
            self.fx_smoke(p + v3(0.0, 0.05, 0.0), 1, 0.04, crate::fluids::SmokeKind::Steam);
        }
        hit
    }

    /// A blast's fireball: flammable voxels near the centre may catch (world and bodies).
    pub(crate) fn blast_ignite(&mut self, c: V3, r: f32) {
        let rr = (r / VS).ceil() as i32;
        let (cx, cy, cz) = c.cell();
        for y in cy - rr..=cy + rr {
            for z in cz - rr..=cz + rr {
                for x in cx - rr..=cx + rr {
                    if !in_bounds(x, y, z) {
                        continue;
                    }
                    let k = idx(x, y, z);
                    let m = self.world.mat[k];
                    if m == 0 || material(m).ignite <= 0.0 || center(x, y, z).dist(c) > r {
                        continue;
                    }
                    if self.fx.rng.f() < 0.3 {
                        self.heat_world(k, material(m).ignite * 1.05, FLAME_T.max(material(m).ignite * 1.05));
                    }
                }
            }
        }
        for bi in 0..self.bodies.len() {
            let b = &self.bodies[bi];
            if b.pos.dist(c) > r + b.rad {
                continue;
            }
            let cand: Vec<usize> = (0..b.gm.len()).filter(|&k| b.gm[k] != 0 && material(b.gm[k]).ignite > 0.0).collect();
            for k in cand {
                if self.fx.rng.f() < 0.15 {
                    let ig = material(self.bodies[bi].gm[k]).ignite;
                    self.heat_body(bi, k, ig * 1.05, FLAME_T.max(ig * 1.05));
                }
            }
        }
    }
}

// ---------- debug ----------

use crate::probe::{body_mark, cell_pos, world_mark, CounterDef, FieldDef, Mark as PMark, Ramp, SystemDebug, Target, View};

fn dbg_fuel(g: &Game, v: &View, out: &mut Vec<PMark>) {
    for (&k, &f) in g.fires.iter() {
        if out.len() < v.budget && v.sees(cell_pos(k)) {
            out.push(world_mark(k, f));
        }
    }
    for b in &g.bodies {
        for (&k, &f) in b.fire.iter() {
            let m = body_mark(b, k, f);
            if out.len() < v.budget && v.sees(m.p) {
                out.push(m);
            }
        }
    }
}

fn dbg_char(g: &Game, v: &View, out: &mut Vec<PMark>) {
    let r = (v.r / VS).ceil() as i32;
    let (cx, cy, cz) = v.c.cell();
    let r = r.min(80);
    for y in (cy - r).max(0)..(cy + r).min(crate::world::NY) {
        for z in (cz - r).max(0)..(cz + r).min(crate::world::NZ) {
            for x in (cx - r).max(0)..(cx + r).min(crate::world::NX) {
                let k = idx(x, y, z);
                let b = g.world.burn[k];
                if b > 0 && g.world.mat[k] != 0 && out.len() < v.budget && v.sees(cell_pos(k)) {
                    out.push(world_mark(k, b as f32));
                }
            }
        }
    }
}

fn dbg_inspect(g: &Game, t: Target, out: &mut Vec<(String, String)>) {
    match t {
        Target::World(k) => {
            let mt = material(g.world.mat[k]);
            if mt.ignite > 0.0 {
                out.push(("ignites at".into(), format!("{:.0} °C · {:.0} s of fuel per voxel", mt.ignite, mt.fuel)));
            }
            if let Some(f) = g.fires.get(&k) {
                out.push(("burning".into(), format!("{f:.1} s of fuel left")));
            }
            if g.world.burn[k] > 0 {
                out.push(("char".into(), format!("{}/15", g.world.burn[k])));
            }
        }
        Target::Body(bi, k) => {
            if let Some(f) = g.bodies[bi].fire.get(&k) {
                out.push(("burning".into(), format!("{f:.1} s of fuel left")));
            }
        }
        Target::Particle(_) => {}
    }
}

pub static DEBUG: SystemDebug = SystemDebug {
    name: "Fire",
    bit: crate::probe::sys::FIRE,
    fields: &[
        FieldDef { id: "fuel", name: "Burning (fuel left)", unit: "s", lo: 0.0, hi: 10.0, ramp: Ramp::Seq, sample: dbg_fuel },
        FieldDef { id: "char", name: "Char / soot", unit: "0..15", lo: 0.0, hi: 15.0, ramp: Ramp::Seq, sample: dbg_char },
    ],
    vectors: &[],
    shapes: &[],
    counters: &[
        CounterDef { name: "burning world voxels", unit: "", get: |g| g.fires.len() as f32 },
        CounterDef { name: "burning body cells", unit: "", get: |g| g.bodies.iter().map(|b| b.fire.len()).sum::<usize>() as f32 },
    ],
    inspect: dbg_inspect,
};
