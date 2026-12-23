//! What happens to people: bullet channels, blade gashes, blunt craters and blast damage carved out of their voxel
//! parts; wounds that bleed into the blood droplet system (`fluids::Blood`) at a rate set by the destroyed tissues
//! and the bone (`TISSUES`, `BONES`); blood left is health; joints that tear under strain; parts that split when cut
//! through. All numbers come from the tables in `character.rs`.

use crate::character::{bone, tissue, tis, Character, Waypoint, Wound, BONES, NB, ROLES};
use crate::fluids::DROP_L;
use crate::fx::Filter;
use crate::game::Game;
use crate::math::{v3, Quat, V3};
use crate::world::VS;

/// A ray hit on a character voxel.
#[derive(Clone, Copy, Debug)]
pub struct CharHit {
    pub c: usize,
    pub part: usize,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub t: f32,
    pub n: V3,
}

/// How a blow cuts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Blow {
    /// A gash along `dir` (crowbar hook).
    Slash,
    /// A crushing crater (sledgehammer).
    Crush,
}

impl Game {
    /// Put the level's people in.
    pub fn spawn_people(&mut self) {
        self.chars.clear();
        for (role, pos, yaw, route) in crate::level::people() {
            let id = self.next_char;
            self.next_char += 1;
            self.chars.push(Character::new(id, role, pos, yaw, route));
        }
    }
    /// Spawn one person standing at `p` facing `yaw` (console).
    pub fn spawn_person(&mut self, role: usize, p: V3, yaw: f32, route: Vec<Waypoint>) {
        let id = self.next_char;
        self.next_char += 1;
        let g = self.ground_y(p);
        self.chars.push(Character::new(id, role, v3(p.x, g, p.z), yaw, route));
    }

    /// Something loud happened at `p`: everyone within `r` reacts to the player.
    pub fn alert(&mut self, p: V3, r: f32) {
        let at = self.pl.p;
        for c in &mut self.chars {
            if c.conscious && c.pos.dist(p) < r {
                c.threat = c.def().threat_hold;
                c.threat_at = at;
            }
        }
    }

    /// Height of the floor under a point (top of the highest solid cell within 0.5 m below `p.y + 0.4`).
    pub fn ground_y(&self, p: V3) -> f32 {
        let (x, _, z) = p.cell();
        let top = ((p.y + 0.4) / VS).floor() as i32;
        let mut y = top;
        while y > top - 30 {
            if self.world.solid(x, y, z) {
                return (y + 1) as f32 * VS;
            }
            y -= 1;
        }
        p.y
    }

    /// Nearest character voxel along a ray.
    pub fn raycast_chars(&self, o: V3, d: V3, max: f32) -> Option<CharHit> {
        let mut best: Option<CharHit> = None;
        let mut max = max;
        for (ci, c) in self.chars.iter().enumerate() {
            if let Some((part, x, y, z, t, n)) = c.raycast(o, d, max) {
                max = t;
                best = Some(CharHit { c: ci, part, x, y, z, t, n });
            }
        }
        best
    }

    // ---------------- per frame ----------------
    pub fn update_chars(&mut self, dt: f32) {
        let t0 = std::time::Instant::now();
        let n = self.chars.len();
        for ci in 0..n {
            if self.chars[ci].conscious {
                self.nav_plan(ci, dt);
                let w = &self.world;
                let ground = |p: V3| {
                    let (x, _, z) = p.cell();
                    let top = ((p.y + 0.4) / VS).floor() as i32;
                    let mut y = top;
                    while y > top - 30 {
                        if w.solid(x, y, z) {
                            return (y + 1) as f32 * VS;
                        }
                        y -= 1;
                    }
                    p.y
                };
                let before = self.chars[ci].pos;
                self.chars[ci].think(dt, &ground);
                self.nav_check(ci, before);
                self.npc_cover(ci, dt);
                self.npc_fire(ci, dt);
            }
            // the water surface over each part (ragdolls float: people are about as dense as water)
            let wet: Vec<Option<f32>> = if self.chars[ci].asleep && !self.chars[ci].ragdoll {
                Vec::new()
            } else {
                let open = self.open_water_level(self.chars[ci].center());
                self.chars[ci].parts.iter().map(|p| self.water_level_with(p.x(), open)).collect()
            };
            if wet.iter().flatten().next().is_some() && self.chars[ci].asleep {
                // a body lying where water came: it moves again
                self.chars[ci].wake();
            }
            self.chars[ci].simulate_wet(dt, &self.world, &wet);
            self.bleed(ci, dt);
            self.maybe_get_up(ci, dt);
            for p in &mut self.chars[ci].parts {
                p.strain *= 0.5f32.powf(dt);
            }
        }
        // the player cannot walk through people who are standing
        for c in &self.chars {
            if !c.conscious {
                continue;
            }
            let d = v3(self.pl.p.x - c.pos.x, 0.0, self.pl.p.z - c.pos.z);
            let l = d.len();
            let rr = crate::player::PW + 0.22;
            if l < rr && (self.pl.p.y - c.pos.y).abs() < 1.6 {
                let push = if l > 1e-4 { d / l } else { v3(1.0, 0.0, 0.0) };
                self.pl.p += push * (rr - l);
            }
        }
        self.prof.chars = t0.elapsed().as_secs_f32() * 1000.0;
        let t1 = std::time::Instant::now();
        let (bodies, world) = (&self.bodies, &self.world);
        let body_at = |p: V3| bodies.iter().any(|b| b.pos.dist_sq(p) < b.rad * b.rad && b.contains(p));
        self.blood.step(dt, world, &body_at);
        self.prof.blood = t1.elapsed().as_secs_f32() * 1000.0;
    }

    /// A knocked-over person who is not badly hurt gets up once they have lain still for `GETUP_DELAY` seconds.
    fn maybe_get_up(&mut self, ci: usize, dt: f32) {
        let c = &mut self.chars[ci];
        if c.getup <= 0.0 || !c.ragdoll {
            return;
        }
        let vit = c.def().vitals;
        let legs = [bone::THIGH_L, bone::SHIN_L, bone::THIGH_R, bone::SHIN_R].iter().any(|&b| c.parts.iter().any(|p| p.bone == b && (p.free || p.n == 0)));
        if !c.beating || c.health() < vit.down || legs || c.fire > 0.0 || c.dose > 4.0 {
            c.getup = 0.0;
            return;
        }
        let moving = c.parts.iter().any(|p| !p.free && p.v.len() > 0.6);
        if !moving || c.asleep {
            c.getup -= dt;
        }
        if c.getup > 0.0 {
            return;
        }
        let x = c.parts[bone::PELVIS].x();
        let w = &self.world;
        let (gx, _, gz) = x.cell();
        let mut y = ((x.y + 0.5) / VS).floor() as i32;
        let floor = loop {
            if y < w.floor() || w.solid(gx, y, gz) {
                break (y + 1).max(w.floor()) as f32 * VS;
            }
            y -= 1;
        };
        c.stand_up(floor);
        self.events.log(self.now, "People", "get up", x, || "got back up".to_string());
    }

    /// Wounds pour blood out with the heartbeat; blood left is health.
    fn bleed(&mut self, ci: usize, dt: f32) {
        let c = &mut self.chars[ci];
        let health = c.health();
        let mut pulse = 0.0;
        if c.beating {
            c.beat += dt * (1.15 + (1.0 - health) * 2.2);
            pulse = (-(c.beat.fract()) * 6.0).exp();
        }
        let mut drops: Vec<(V3, V3)> = Vec::new();
        let mut k = 0;
        while k < c.wounds.len() {
            let wd = c.wounds[k];
            let p = &c.parts[wd.part];
            if p.n == 0 {
                c.wounds.swap_remove(k);
                continue;
            }
            let mut r = wd.rate * (wd.left / wd.cap).max(0.0).sqrt();
            if c.beating {
                if wd.arterial {
                    r *= 0.35 + 1.8 * pulse;
                }
            } else {
                r *= 0.12;
            }
            let amount = (r * dt).min(wd.left).min(c.blood);
            let w = &mut c.wounds[k];
            w.left -= amount;
            w.acc += amount;
            c.blood -= amount;
            let pos = p.to_world(wd.lp);
            let nrm = p.q.rot(wd.ln);
            let pv = p.v;
            while c.wounds[k].acc >= DROP_L {
                c.wounds[k].acc -= DROP_L;
                let sp = if c.beating && wd.arterial { 0.6 + 2.8 * pulse } else if c.beating { 0.3 } else { 0.06 };
                drops.push((pos + nrm * 0.03, nrm * sp + pv));
            }
            if c.wounds[k].left <= 1e-5 {
                c.wounds.swap_remove(k);
            } else {
                k += 1;
            }
        }
        let health = c.health();
        let vit = c.def().vitals;
        // a lost or useless leg puts them on their knees too
        let legs = [bone::THIGH_L, bone::SHIN_L, bone::THIGH_R, bone::SHIN_R].iter().any(|&b| c.parts.iter().any(|p| p.bone == b && (p.free || p.n == 0)));
        if c.conscious && !c.downed && (health < vit.down || legs) {
            c.downed = true;
            c.play(crate::character::clip::KNEEL);
            if c.cause.is_empty() {
                c.cause = if legs { "leg wound".into() } else { "blood loss".into() };
            }
        }
        let down = c.conscious && health < vit.out;
        let dead = c.beating && health < vit.dead;
        for (p, v) in drops {
            let r = &mut self.fx.rng;
            let j = v3(r.r(0.25), r.r(0.25), r.r(0.25));
            self.blood.add(p, v + j, DROP_L);
        }
        let c = &mut self.chars[ci];
        if down {
            c.collapse("blood loss");
        }
        if dead {
            c.beating = false;
        }
    }

    // ---------------- damage ----------------
    /// Spray `n` droplets from `p` along `dir` (taken from the body's blood).
    fn spray(&mut self, ci: usize, p: V3, dir: V3, n: usize, speed: f32, spread: f32) {
        let c = &mut self.chars[ci];
        let n = n.min((c.blood / DROP_L) as usize);
        c.blood -= n as f32 * DROP_L;
        for _ in 0..n {
            let r = &mut self.fx.rng;
            let d = (dir + v3(r.r(spread), r.r(spread), r.r(spread))).norm();
            let s = speed * (0.5 + r.f());
            self.blood.add(p, d * s, DROP_L);
        }
    }

    /// Remove voxels of a part; soak the edges in blood; open a wound. Returns litres/s of bleeding added.
    fn open(&mut self, ci: usize, pi: usize, cells: &[usize], lp: V3, ln: V3) -> bool {
        if cells.is_empty() {
            return false;
        }
        let c = &mut self.chars[ci];
        let vm = c.vm;
        let b = c.parts[pi].bone;
        let (mut rate, mut vital, mut heart) = (0.0, false, false);
        {
            let p = &mut c.parts[pi];
            for &k in cells {
                let ts = tissue(p.tis[k]);
                rate += ts.bleed;
                vital |= ts.vital;
                heart |= p.tis[k] == tis::HEART;
                p.tis[k] = 0;
            }
            // soak blood into the voxels around the hole
            for &k in cells {
                let (i, j, kz) = p.cell_of(k);
                for dz in -2..=2 {
                    for dy in -2..=2 {
                        for dx in -2..=2i32 {
                            let (x, y, z) = (i + dx, j + dy, kz + dz);
                            if p.get(x, y, z) == 0 {
                                continue;
                            }
                            let d = ((dx * dx + dy * dy + dz * dz) as f32).sqrt();
                            let g = (255.0 - d * 70.0).max(0.0) as u8;
                            let m = p.idx(x, y, z);
                            p.gore[m] = p.gore[m].max(g);
                        }
                    }
                }
            }
            p.refresh(vm);
        }
        let bd = BONES[b];
        let rate = rate * bd.bleed;
        let cap = bd.cap * (0.35 + cells.len() as f32 / 10.0).min(1.0) * if heart { 3.0 } else { 1.0 };
        let arterial = heart || rate > 0.22;
        // merge with a wound already there
        if let Some(w) = c.wounds.iter_mut().find(|w| w.part == pi && w.lp.dist(lp) < 0.07) {
            w.rate += rate;
            w.cap += cap * 0.5;
            w.left += cap * 0.5;
            w.arterial |= arterial;
        } else if rate > 0.0 {
            c.wounds.push(Wound { part: pi, lp, ln, rate, left: cap, cap, arterial, acc: 0.0 });
        }
        if vital && c.beating {
            c.beating = false;
            c.collapse("head shot");
        }
        self.after_damage(ci, pi);
        true
    }

    /// After voxels went: split cut-through parts and tear weakened joints.
    fn after_damage(&mut self, ci: usize, pi: usize) {
        self.split_part(ci, pi);
        let n = self.chars[ci].parts.len();
        for k in 0..n {
            self.check_tear(ci, k);
        }
    }

    /// Strain a part (impulse in N·s) and maybe tear it off.
    fn strain(&mut self, ci: usize, pi: usize, j: f32) {
        self.chars[ci].parts[pi].strain += j;
        self.check_tear(ci, pi);
    }

    fn check_tear(&mut self, ci: usize, pi: usize) {
        let p = &self.chars[ci].parts[pi];
        if p.parent.is_none() || p.n == 0 {
            return;
        }
        // a joint holds by the voxels on both sides of it: shot away on either side, the limb hangs by a thread
        let slab = p.slab();
        let ratio = if p.slab0 > 0 { slab as f32 / p.slab0 as f32 } else { 1.0 };
        let pslab = match p.parent {
            Some(pa) if p.pslab0 > 0 => self.chars[ci].parts[pa].slab_at(p.anchor),
            _ => 1,
        };
        let pratio = if p.pslab0 > 0 { pslab as f32 / p.pslab0 as f32 } else { 1.0 };
        let ratio = ratio.min(pratio);
        let limit = BONES[p.bone].tear * ratio.max(0.12);
        if slab == 0 || pslab == 0 || ratio < JOINT_HOLD || p.strain > limit {
            self.tear_off(ci, pi);
        }
    }

    /// Rip a part (and whatever hangs from it) off its parent.
    pub fn tear_off(&mut self, ci: usize, pi: usize) {
        let c = &mut self.chars[ci];
        let Some(pa) = c.parts[pi].parent.take() else { return };
        // the whole sub-tree stops following the animation
        let mut sub = vec![pi];
        let mut k = 0;
        while k < sub.len() {
            let s = sub[k];
            for (j, p) in c.parts.iter().enumerate() {
                if p.parent == Some(s) && !sub.contains(&j) {
                    sub.push(j);
                }
            }
            k += 1;
        }
        for &s in &sub {
            c.parts[s].free = true;
        }
        let b = c.parts[pi].bone;
        let up = BONES[b].up;
        let child_ln = v3(0.0, -up, 0.0);
        let anchor = c.parts[pi].anchor;
        let towards = c.parts[pa].q.conj().rot(c.parts[pi].q.rot(v3(0.0, up, 0.0)));
        // raw stumps on both sides
        for (part, lp, ln, rate, cap) in [(pa, anchor, towards, 0.5 * BONES[b].bleed, BONES[b].cap * 1.6), (pi, V3::ZERO, child_ln, 0.12, 0.25)] {
            c.wounds.push(Wound { part, lp, ln, rate, left: cap, cap, arterial: true, acc: 0.0 });
            let p = &mut c.parts[part];
            for n in 0..p.tis.len() {
                if p.tis[n] != 0 {
                    let (i, j, kz) = p.cell_of(n);
                    if p.local(i, j, kz).dist(lp) < 0.12 {
                        p.gore[n] = 255;
                    }
                }
            }
            p.rev += 1;
        }
        let at = c.parts[pa].to_world(anchor);
        let dir = c.parts[pa].q.rot(towards);
        let head = b == bone::HEAD;
        if head {
            c.beating = false;
            c.collapse("decapitated");
        } else {
            // losing a limb is a shock, not the end: a leg puts them on their knees (see `bleed`), an arm leaves
            // them standing; blood loss decides the rest
            c.cause = format!("lost the {}", BONES[b].label);
            c.threat = c.def().threat_hold;
        }
        self.spray(ci, at, dir, 22, 3.0, 0.9);
        self.fx.noise(0.25, Filter::Low, 380.0, 0.5);
        self.fx.noise_at(0.15, Filter::Band, 900.0, 0.25, 0.03);
    }

    /// A part cut through falls apart: the piece holding the joint stays, the rest become free pieces.
    fn split_part(&mut self, ci: usize, pi: usize) {
        let comps = {
            let p = &self.chars[ci].parts[pi];
            let mut seen = vec![false; p.tis.len()];
            let mut comps: Vec<Vec<usize>> = Vec::new();
            for s in 0..p.tis.len() {
                if p.tis[s] == 0 || seen[s] {
                    continue;
                }
                let mut cpt = vec![s];
                let mut st = vec![s];
                seen[s] = true;
                while let Some(k) = st.pop() {
                    let (i, j, kz) = p.cell_of(k);
                    for (a, b, c2) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                        if p.get(i + a, j + b, kz + c2) != 0 {
                            let m = p.idx(i + a, j + b, kz + c2);
                            if !seen[m] {
                                seen[m] = true;
                                st.push(m);
                                cpt.push(m);
                            }
                        }
                    }
                }
                comps.push(cpt);
            }
            comps
        };
        if comps.len() < 2 {
            return;
        }
        // keep the piece with the most voxels at the joint, else the biggest
        let p = &self.chars[ci].parts[pi];
        let near = |cpt: &Vec<usize>| {
            cpt.iter()
                .filter(|&&k| {
                    let (i, j, kz) = p.cell_of(k);
                    p.local(i, j, kz).len() < 0.1
                })
                .count()
        };
        let keep = (0..comps.len()).max_by_key(|&k| (near(&comps[k]), comps[k].len())).unwrap();
        let vm = self.chars[ci].vm;
        for (k, cpt) in comps.iter().enumerate() {
            if k == keep {
                continue;
            }
            let c = &mut self.chars[ci];
            if cpt.len() < 8 {
                // crumbs: off as gore bits
                let mut fxs = Vec::new();
                {
                    let p = &mut c.parts[pi];
                    for &m in cpt {
                        let (i, j, kz) = p.cell_of(m);
                        fxs.push((p.to_world(p.local(i, j, kz)), p.color(m)));
                        p.tis[m] = 0;
                    }
                }
                for (wp, col) in fxs {
                    self.fx.chunk(wp, col, 0.0, 0.5, 0.0, 1.5);
                }
                continue;
            }
            let src = &c.parts[pi];
            let mut np = crate::character::Part {
                bone: src.bone,
                gw: src.gw,
                gh: src.gh,
                gd: src.gd,
                o: src.o,
                tis: vec![0; src.tis.len()],
                col: src.col.clone(),
                gore: src.gore.clone(),
                parent: None,
                anchor: src.anchor,
                free: true,
                pos: src.pos,
                q: src.q,
                v: src.v,
                av: src.av,
                com: src.com,
                mass: 0.0,
                inv: [1.0; 3],
                samp: Vec::new(),
                n: 0,
                slab0: 0,
                pslab0: 0,
                strain: 0.0,
                rev: 0,
            };
            for &m in cpt {
                np.tis[m] = src.tis[m];
            }
            let p = &mut c.parts[pi];
            for &m in cpt {
                p.tis[m] = 0;
            }
            np.refresh(vm);
            let ni = c.parts.len();
            // children hanging from the lost piece go with it
            let cells: Vec<(i32, i32, i32)> = cpt.iter().map(|&m| np.cell_of(m)).collect();
            for j in 0..ni {
                if c.parts[j].parent != Some(pi) {
                    continue;
                }
                let a = c.parts[j].anchor;
                let d_lost = cells.iter().map(|&(x, y, z)| np.local(x, y, z).dist(a)).fold(f32::MAX, f32::min);
                if d_lost < 0.08 {
                    c.parts[j].parent = Some(ni);
                    c.parts[j].free = true;
                }
            }
            c.parts.push(np);
            let wp = c.parts[pi].pos;
            c.collapse("cut apart");
            let _ = wp;
        }
        let vm = self.chars[ci].vm;
        self.chars[ci].parts[pi].refresh(vm);
    }

    /// A bullet entering a character at `h` along `d` with penetration `pc` and energy `e`.
    /// Returns where it leaves the body and its energy left, or None if it stopped inside.
    pub fn bullet_char(&mut self, h: CharHit, d: V3, pc: u8, e: f32) -> Option<(V3, f32)> {
        let ci = h.c;
        let pi = h.part;
        let mut e = e;
        let (cells, entry_l, exit_l, stopped, armor_hit, ld) = {
            let p = &self.chars[ci].parts[pi];
            let ld = p.q.conj().rot(d);
            let start = p.local(h.x, h.y, h.z) - ld * (VS * 0.6);
            let mut cells: Vec<usize> = Vec::new();
            let (mut stopped, mut armor_hit) = (false, false);
            let mut last = start;
            let span = (p.gw.max(p.gh).max(p.gd) as f32 + 2.0) * VS * 1.8;
            let mut s = 0.0;
            while s < span {
                let l = start + ld * s;
                s += VS * 0.35;
                let g = p.to_grid(l);
                let (i, j, kz) = ((g.x / VS).floor() as i32, (g.y / VS).floor() as i32, (g.z / VS).floor() as i32);
                let ts = p.get(i, j, kz);
                if ts == 0 {
                    continue;
                }
                let k = p.idx(i, j, kz);
                if cells.contains(&k) {
                    continue;
                }
                let tt = tissue(ts);
                if tt.armor >= pc {
                    stopped = true;
                    armor_hit = true;
                    break;
                }
                e -= tt.drag;
                cells.push(k);
                last = l;
                if e <= 0.0 {
                    stopped = true;
                    break;
                }
            }
            let entry = cells.first().map(|&k| {
                let (i, j, kz) = p.cell_of(k);
                p.local(i, j, kz)
            });
            (cells, entry, last, stopped, armor_hit, ld)
        };
        let hp = {
            let p = &self.chars[ci].parts[pi];
            p.to_world(p.local(h.x, h.y, h.z))
        };
        let imp = 2.5 + pc as f32 * 0.6;
        self.hit_reaction(ci, pi, d, hp, imp);
        if armor_hit && cells.is_empty() {
            // the vest or gear took it: a scuff, a thud, no hole
            let p = &mut self.chars[ci].parts[pi];
            let k = p.idx(h.x, h.y, h.z);
            for ch in p.col[k].iter_mut() {
                *ch = (*ch as f32 * 0.7) as u8;
            }
            p.rev += 1;
            self.fx.noise(0.08, Filter::Low, 260.0, 0.35);
            self.fx.dust(hp, [0.25, 0.26, 0.25], 3, 0.02, 0.3);
            return None;
        }
        let pw = |c: &Character, l: V3| c.parts[pi].to_world(l);
        let exit_w = pw(&self.chars[ci], exit_l);
        if let Some(en) = entry_l {
            self.open(ci, pi, &cells, en, -ld);
            if !stopped && cells.len() > 1 {
                let ci2 = ci;
                let c = &mut self.chars[ci2];
                if let Some(w) = c.wounds.last().copied() {
                    // the exit hole bleeds too
                    c.wounds.push(Wound { lp: exit_l, ln: ld, ..w });
                }
            }
        }
        // a little mist back out of the entry, a cone of spatter out of the exit
        self.spray(ci, hp - d * 0.02, -d, 4, 1.8, 0.8);
        if !stopped {
            self.spray(ci, exit_w + d * 0.03, d, 14, 4.5, 0.35);
        }
        self.fx.noise(0.06, Filter::Low, 520.0, 0.4);
        if stopped {
            None
        } else {
            Some((exit_w + d * 0.02, e))
        }
    }

    /// Flinch (standing) or shove (down), strain the joint, and make them aware of the player.
    pub(crate) fn hit_reaction(&mut self, ci: usize, pi: usize, d: V3, at: V3, imp: f32) {
        let pl = self.pl.p;
        let c = &mut self.chars[ci];
        c.wake();
        if c.conscious {
            let r = at - c.parts[pi].x();
            let ax = r.cross(d);
            let l = ax.len();
            if l > 1e-5 {
                let yq = Quat::from_axis_angle(V3::Y, -c.yaw);
                let a = yq.rot(ax / l) * (0.06 * imp).min(0.5);
                let b = c.parts[pi].bone.min(NB - 1);
                c.flinch[b] += a;
                c.flinch[bone::TORSO] += a * 0.4;
            }
            c.threat = c.def().threat_hold;
            c.threat_at = pl;
        }
        if !c.conscious || c.parts[pi].free {
            c.push(pi, d * imp, at);
        }
        self.strain(ci, pi, imp);
        let p = self.chars[ci].pos;
        self.alert(p, 8.0);
    }

    /// A melee blow on a character.
    pub fn melee_char(&mut self, h: CharHit, d: V3, slash: V3, kind: Blow) {
        let ci = h.c;
        let pi = h.part;
        let (cells, lp, hp) = {
            let p = &self.chars[ci].parts[pi];
            let hp = p.local(h.x, h.y, h.z);
            let ld = p.q.conj().rot(d);
            let ls = p.q.conj().rot(slash);
            let mut cells = Vec::new();
            for n in 0..p.tis.len() {
                let ts = p.tis[n];
                if ts == 0 {
                    continue;
                }
                let (i, j, kz) = p.cell_of(n);
                let l = p.local(i, j, kz) - hp;
                let depth = l.dot(ld);
                let tt = tissue(ts);
                let take = match kind {
                    Blow::Slash => {
                        // within 4 cm of a 16 cm cut line along the swing, 1-2 voxels deep
                        let along = l.dot(ls).clamp(-0.08, 0.08);
                        let off = l - ls * along;
                        let perp = off - ld * off.dot(ld);
                        perp.len() < 0.04 && depth > -0.03 && depth < 0.065 && tt.cut < 0.5
                    }
                    Blow::Crush => l.len() < 0.085 && tt.armor < 2,
                };
                if take {
                    cells.push(n);
                }
            }
            (cells, hp, p.to_world(hp))
        };
        let imp = if kind == Blow::Crush { 60.0 } else { 14.0 };
        self.hit_reaction(ci, pi, d, hp, imp);
        let ld = self.chars[ci].parts[pi].q.conj().rot(d);
        if cells.is_empty() {
            self.fx.noise(0.1, Filter::Low, 200.0, 0.5);
        } else {
            self.open(ci, pi, &cells, lp, -ld);
            let n = cells.len().min(12) + 4;
            self.spray(ci, hp - d * 0.02, (slash * 0.7 - d * 0.5).norm(), n, 2.4, 0.7);
            self.fx.noise(0.12, Filter::Low, if kind == Blow::Crush { 180.0 } else { 650.0 }, 0.6);
        }
        // a sledge to the body puts people down; to the head, out
        let c = &mut self.chars[ci];
        if kind == Blow::Crush && c.conscious {
            let b = c.parts[pi].bone;
            if b == bone::HEAD || b == bone::TORSO || b == bone::PELVIS || b >= bone::THIGH_L {
                c.collapse("knocked down");
                c.push(pi, d * imp, hp);
            }
        }
    }

    /// Explosion at `p` with blast radius `r`.
    pub fn blast_chars(&mut self, p: V3, r: f32) {
        for ci in 0..self.chars.len() {
            if self.chars[ci].center().dist(p) > r * 4.0 {
                continue;
            }
            let dc = self.chars[ci].center().dist(p);
            if dc < r * 1.1 {
                self.chars[ci].beating = false;
                self.chars[ci].collapse("blast");
            } else if dc < r * 2.4 {
                self.chars[ci].collapse("blast");
            }
            let np = self.chars[ci].parts.len();
            for pi in 0..np {
                let (x, n) = (self.chars[ci].parts[pi].x(), self.chars[ci].parts[pi].n);
                if n == 0 {
                    continue;
                }
                let dv = x - p;
                let dist = dv.len().max(0.05);
                if dist > r * 3.0 {
                    continue;
                }
                let k = 1.0 - dist / (r * 3.0);
                let imp = 90.0 * k * k;
                // carve what was inside the fireball, soot what faces it
                let (cells, lp, ln) = {
                    let pt = &mut self.chars[ci].parts[pi];
                    let mut cells = Vec::new();
                    let rr = r * 0.55;
                    for m in 0..pt.tis.len() {
                        if pt.tis[m] == 0 {
                            continue;
                        }
                        let (i, j, kz) = pt.cell_of(m);
                        let wp = pt.to_world(pt.local(i, j, kz));
                        let dd = wp.dist(p);
                        if dd < rr && tissue(pt.tis[m]).armor < 3 {
                            cells.push(m);
                        } else if dd < r * 1.6 {
                            for ch in pt.col[m].iter_mut() {
                                *ch = (*ch as f32 * (0.55 + 0.45 * (dd / (r * 1.6)))) as u8;
                            }
                        }
                    }
                    pt.rev += 1;
                    let lp = pt.to_local(p).norm() * 0.05;
                    (cells, lp, pt.q.conj().rot(-dv / dist))
                };
                if !cells.is_empty() {
                    self.open(ci, pi, &cells, lp, ln);
                }
                if pi < self.chars[ci].parts.len() {
                    let c = &mut self.chars[ci];
                    c.push(pi, dv / dist * imp + v3(0.0, imp * 0.3, 0.0), x);
                    self.strain(ci, pi, imp);
                }
            }
            let cpos = self.chars[ci].center();
            self.spray(ci, cpos, (cpos - p).norm() + v3(0.0, 0.5, 0.0), 30, 4.0, 1.2);
        }
    }

    /// Text for the crosshair when looking at a person.
    pub fn person_text(&self, h: &CharHit) -> String {
        let c = &self.chars[h.c];
        let p = &c.parts[h.part];
        let what = BONES[p.bone].label;
        let state = if !c.beating {
            format!("dead ({})", c.cause)
        } else if !c.conscious {
            format!("out cold ({})", c.cause)
        } else if c.downed {
            format!("on the knees ({})", c.cause)
        } else if c.health() < c.def().vitals.limp {
            "wounded, limping".to_string()
        } else if c.threat > 0.0 {
            "alarmed".to_string()
        } else {
            "unaware".to_string()
        };
        format!("{} · {} · blood {:.1} L ({}%) · aiming at the {}", ROLES[c.role].name, state, c.blood, (c.health() * 100.0).round(), what)
    }
}

// ---------------- heat and fire ----------------
// Beams, hot fluids and burning clothes heat a person's voxels the same way they heat the world: heat builds per
// voxel and cools at the world rate. Past the tissue's `char_at` it scorches dark (and flammable tissue catches
// fire), past `burn_at` it is gone (a wound, mostly cauterised). Everything comes from the tissue table.

/// Soot colour scorched tissue darkens towards.
/// Below this share of its joint voxels (either side) a limb can't carry its own weight and drops off.
const JOINT_HOLD: f32 = 0.22;
const SCORCH: [f32; 3] = [26.0, 20.0, 16.0];
/// Heat lost per second (same as world voxels).
const CHAR_COOL: f32 = 2.2;
/// Fraction of a burn wound's bleeding left after cauterising.
const CAUTERISE: f32 = 0.25;

impl Game {
    /// Heat person `ci`'s voxels within `r` of world point `p` by `add` (falling off to a quarter at the edge),
    /// capped at `max`. Returns how many voxels burned away.
    pub fn heat_char(&mut self, ci: usize, p: V3, r: f32, add: f32, max: f32) -> u32 {
        if ci >= self.chars.len() || add <= 0.0 {
            return 0;
        }
        let rr = r / VS;
        let mut gone: Vec<(usize, Vec<usize>, V3)> = Vec::new();
        let mut ignite = None;
        let mut hottest = (0.0f32, 0usize);
        {
            let c = &mut self.chars[ci];
            for pi in 0..c.parts.len() {
                let part = &mut c.parts[pi];
                if part.n == 0 || part.x().dist(p) > 0.8 {
                    continue;
                }
                let g = part.to_grid(part.to_local(p)) / VS;
                let (i0, i1) = (((g.x - rr).floor() as i32).max(0), ((g.x + rr).floor() as i32).min(part.gw - 1));
                let (j0, j1) = (((g.y - rr).floor() as i32).max(0), ((g.y + rr).floor() as i32).min(part.gh - 1));
                let (k0, k1) = (((g.z - rr).floor() as i32).max(0), ((g.z + rr).floor() as i32).min(part.gd - 1));
                let mut cells = Vec::new();
                let mut lp = V3::ZERO;
                let mut dirty = false;
                for j in j0..=j1 {
                    for k in k0..=k1 {
                        for i in i0..=i1 {
                            let ts = part.get(i, j, k);
                            if ts == 0 {
                                continue;
                            }
                            let d = ((i as f32 + 0.5 - g.x).powi(2) + (j as f32 + 0.5 - g.y).powi(2) + (k as f32 + 0.5 - g.z).powi(2)).sqrt();
                            if d > rr {
                                continue;
                            }
                            let n = part.idx(i, j, k);
                            let key = (pi as u16, n as u32);
                            let v = (c.heat.get(&key).copied().unwrap_or(0.0) + add * (1.0 - d / rr * 0.75)).min(max);
                            c.heat.insert(key, v);
                            let tt = tissue(ts);
                            if v > hottest.0 {
                                hottest = (v, pi);
                            }
                            if v >= tt.char_at {
                                let col = &mut part.col[n];
                                for a in 0..3 {
                                    col[a] = (col[a] as f32 * 0.9 + SCORCH[a] * 0.1) as u8;
                                }
                                dirty = true;
                                if tt.flammable && c.fire <= 0.0 && ignite.is_none() {
                                    ignite = Some((pi, part.local(i, j, k)));
                                }
                            }
                            if v >= tt.burn_at {
                                cells.push(n);
                                lp = part.local(i, j, k);
                            }
                        }
                    }
                }
                if dirty {
                    part.rev += 1;
                }
                if !cells.is_empty() {
                    for &n in &cells {
                        c.heat.remove(&(pi as u16, n as u32));
                    }
                    gone.push((pi, cells, lp));
                }
            }
            if let Some(f) = ignite {
                c.fire = 7.0;
                c.fire_at = f;
            }
        }
        let mut n = 0;
        for (pi, cells, lp) in gone {
            n += cells.len() as u32;
            let ln = (lp - self.chars[ci].parts[pi].com).norm();
            let before = self.chars[ci].wounds.len();
            self.open(ci, pi, &cells, lp, ln);
            // a burn seals most of the vessels it opens
            for w in self.chars[ci].wounds.iter_mut().skip(before.saturating_sub(1)) {
                if w.part == pi && w.lp.dist(lp) < 0.07 {
                    w.rate *= CAUTERISE;
                    w.arterial = false;
                }
            }
        }
        // pain: flinch away and know who did it, at most a few times a second
        if hottest.0 > 1.0 && self.chars[ci].pain_t <= 0.0 && ci < self.chars.len() {
            self.chars[ci].pain_t = 0.35;
            let ctr = self.chars[ci].center();
            let d = (ctr - p).norm();
            self.hit_reaction(ci, hottest.1.min(self.chars[ci].parts.len() - 1), d, p, 3.0);
        }
        n
    }

    /// Cool people's voxels and run their fires (called once a frame).
    pub(crate) fn update_char_heat(&mut self, dt: f32) {
        for ci in 0..self.chars.len() {
            let c = &mut self.chars[ci];
            c.pain_t -= dt;
            if !c.heat.is_empty() {
                c.heat.retain(|_, v| {
                    *v -= CHAR_COOL * dt;
                    *v > 0.15
                });
            }
            if c.fire <= 0.0 {
                continue;
            }
            c.fire -= dt;
            let (pi, lp) = c.fire_at;
            if pi >= c.parts.len() {
                c.fire = 0.0;
                continue;
            }
            let p = c.parts[pi].to_world(lp);
            // water puts it out
            let wt = &self.water;
            if (0..wt.n).any(|i| wt.p[i].dist_sq(p) < 0.25 * 0.25 && crate::fluids::FLUIDS[wt.kind[i] as usize].douse > 0.3) {
                self.chars[ci].fire = 0.0;
                self.fx_smoke(p, 3, 0.05, crate::fluids::SmokeKind::Steam);
                continue;
            }
            // the flame creeps to the next flammable voxel nearby (upwards first, as flames do)
            let fuel = {
                let part = &self.chars[ci].parts[pi];
                let mut best: Option<(f32, V3)> = None;
                for n in 0..part.tis.len() {
                    let ts = part.tis[n];
                    if ts == 0 || !tissue(ts).flammable {
                        continue;
                    }
                    let (i, j, k) = part.cell_of(n);
                    let l = part.local(i, j, k);
                    let d = l.dist(lp);
                    if d > 0.14 {
                        continue;
                    }
                    let score = d - (part.to_world(l).y - p.y) * 0.6 + self.fx.rng.f() * 0.05;
                    if best.map_or(true, |b| score < b.0) {
                        best = Some((score, l));
                    }
                }
                best.map(|b| b.1)
            };
            match fuel {
                Some(l) => {
                    let k = (dt * 1.5).min(1.0);
                    self.chars[ci].fire_at.1 = lp + (l - lp) * k;
                }
                None => {
                    self.chars[ci].fire = self.chars[ci].fire.min(0.6);
                }
            }
            self.heat_char(ci, p, 0.08, 5.0 * dt, 8.0);
            if self.fx.rng.f() < 0.7 {
                self.fx.fire(p, 2, 1.0, false);
            }
            if self.fx.rng.f() < 0.25 {
                self.fx_smoke(p + v3(0.0, 0.06, 0.0), 1, 0.03, crate::fluids::SmokeKind::Soot);
            }
        }
    }

    /// Flames on burning people, as lights.
    pub fn char_fires(&self) -> impl Iterator<Item = V3> + '_ {
        self.chars.iter().filter(|c| c.fire > 0.0 && c.fire_at.0 < c.parts.len()).map(|c| c.parts[c.fire_at.0].to_world(c.fire_at.1))
    }
}
