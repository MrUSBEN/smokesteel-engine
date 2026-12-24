//! Big events at their own size (S2e, WORLD-REWORK §5): a nuke-sized blast is not 5 cm carving. Its consequence on
//! the land is a `terrain::Scar` written into the generator (crater, levelled ring: a few numbers every page, mesh and
//! tile made afterwards shows), cut once into what is already in memory; its blast wave throws, kills and lights
//! fires near the player; and how it looks is a spectacle recipe (`SHOWS`): flash, fireball, stem, rolling cap and a
//! ground ring of dust, drawn as scripted puffs (`Motion::Show`). Everything is a row: a nuke, a fuel-depot blast or
//! a meteor strike are different numbers in `BIG` and `SHOWS`.

use crate::game::Game;
use crate::math::{v3, Rng, V3};
use crate::terrain::Scar;
use crate::world::VS;

/// What a big event does to the world.
pub struct BigKind {
    pub name: &'static str,
    pub desc: &'static str,
    /// Crater radius and depth (m).
    pub crater_r: f32,
    pub depth: f32,
    /// Everything built is levelled out to here (m), leaving a stump of wall (m).
    pub level_r: f32,
    pub stump: f32,
    /// Blast wave: loose pieces and people within it are thrown (m); people within `kill_r` die.
    pub push_r: f32,
    pub kill_r: f32,
    /// Fires started on what burns between `level_r` and `burn_r` (inside the near bubble).
    pub burn_r: f32,
    pub fires: u32,
    /// Spectacle recipe (`SHOWS` row).
    pub show: usize,
    /// Air burst: a hole of this radius (m) through everything built, where it goes off (not on the ground under
    /// it: a mega missile hitting a tower's 40th floor holes the tower there, `Game::void_sphere`). Where the sphere
    /// reaches the ground it leaves a crater sized to its cut instead of the crater and ring columns. 0: none.
    pub air_r: f32,
}

pub static BIG: [BigKind; 6] = [
    BigKind { name: "Nuke", desc: "100 m blast: 40 m crater, everything levelled to 100 m, fires to 140 m, mushroom cloud", crater_r: 40.0, depth: 14.0, level_r: 100.0, stump: 0.6, push_r: 220.0, kill_r: 130.0, burn_r: 140.0, fires: 80, show: 0, air_r: 0.0 },
    BigKind { name: "Fuel depot", desc: "25 m blast: 10 m crater, levelled to 25 m, fireball", crater_r: 10.0, depth: 3.0, level_r: 25.0, stump: 1.2, push_r: 60.0, kill_r: 35.0, burn_r: 40.0, fires: 30, show: 1, air_r: 0.0 },
    BigKind { name: "Mega missile", desc: "50 m hole through anything built where it hits", crater_r: 0.0, depth: 0.0, level_r: 0.0, stump: 0.6, push_r: 140.0, kill_r: 70.0, burn_r: 80.0, fires: 30, show: 2, air_r: 50.0 },
    BigKind { name: "Tower breaker", desc: "150 m hole through anything built where it hits", crater_r: 0.0, depth: 0.0, level_r: 0.0, stump: 0.6, push_r: 380.0, kill_r: 200.0, burn_r: 220.0, fires: 60, show: 3, air_r: 150.0 },
    BigKind { name: "Titan missile", desc: "400 m hole through anything built where it hits", crater_r: 0.0, depth: 0.0, level_r: 0.0, stump: 0.6, push_r: 900.0, kill_r: 500.0, burn_r: 520.0, fires: 80, show: 4, air_r: 400.0 },
    BigKind { name: "Big meteor", desc: "a 30 m hole through what it hits first, a crater where it lands", crater_r: 0.0, depth: 0.0, level_r: 0.0, stump: 0.6, push_r: 90.0, kill_r: 45.0, burn_r: 50.0, fires: 12, show: 1, air_r: 30.0 },
];

/// How a big event looks (all lengths m, times s, colours linear rgb).
pub struct ShowRow {
    pub name: &'static str,
    /// Flash strength and how far the boom carries (×`fx::EAR_NEAR_M` reach).
    pub flash: f32,
    pub reach: f32,
    /// Fireball radius and how long it burns.
    pub ball_r: f32,
    pub ball_s: f32,
    /// Cap: final height, radius; time to rise most of the way.
    pub cap_h: f32,
    pub cap_r: f32,
    pub rise_s: f32,
    /// Stem radius.
    pub stem_r: f32,
    /// Ground ring of dust: speed and how far it runs.
    pub ring_v: f32,
    pub ring_r: f32,
    /// How long the cloud hangs after it has risen (s).
    pub life: f32,
    pub fire: [f32; 3],
    pub smoke: [f32; 3],
    pub dust: [f32; 3],
}

pub static SHOWS: [ShowRow; 5] = [
    ShowRow { name: "mushroom cloud", flash: 60.0, reach: 120.0, ball_r: 45.0, ball_s: 4.0, cap_h: 420.0, cap_r: 150.0, rise_s: 22.0, stem_r: 28.0, ring_v: 160.0, ring_r: 380.0, life: 70.0, fire: [1.0, 0.55, 0.2], smoke: [0.42, 0.36, 0.32], dust: [0.5, 0.45, 0.38] },
    ShowRow { name: "fireball", flash: 20.0, reach: 40.0, ball_r: 14.0, ball_s: 2.5, cap_h: 90.0, cap_r: 30.0, rise_s: 10.0, stem_r: 6.0, ring_v: 60.0, ring_r: 70.0, life: 35.0, fire: [1.0, 0.5, 0.15], smoke: [0.2, 0.18, 0.17], dust: [0.5, 0.45, 0.38] },
    ShowRow { name: "mega fireball", flash: 35.0, reach: 90.0, ball_r: 45.0, ball_s: 3.0, cap_h: 200.0, cap_r: 80.0, rise_s: 14.0, stem_r: 0.0, ring_v: 90.0, ring_r: 160.0, life: 45.0, fire: [1.0, 0.5, 0.15], smoke: [0.26, 0.23, 0.21], dust: [0.5, 0.45, 0.38] },
    ShowRow { name: "tower-breaker fireball", flash: 60.0, reach: 160.0, ball_r: 130.0, ball_s: 4.5, cap_h: 520.0, cap_r: 220.0, rise_s: 22.0, stem_r: 0.0, ring_v: 160.0, ring_r: 420.0, life: 70.0, fire: [1.0, 0.5, 0.15], smoke: [0.3, 0.27, 0.24], dust: [0.5, 0.45, 0.38] },
    ShowRow { name: "titan fireball", flash: 90.0, reach: 300.0, ball_r: 340.0, ball_s: 7.0, cap_h: 1400.0, cap_r: 600.0, rise_s: 30.0, stem_r: 0.0, ring_v: 260.0, ring_r: 1000.0, life: 90.0, fire: [1.0, 0.5, 0.15], smoke: [0.33, 0.29, 0.26], dust: [0.5, 0.45, 0.38] },
];

/// A spectacle running.
#[derive(Clone, Debug)]
pub struct Show {
    pub row: usize,
    /// Ground zero (global metres).
    pub at: V3,
    pub t: f32,
    boomed: bool,
}

impl Show {
    pub fn done(&self) -> bool {
        let r = &SHOWS[self.row];
        self.t > r.rise_s + r.life
    }
    /// Cap height at time `t`.
    pub fn cap_y(&self) -> f32 {
        let r = &SHOWS[self.row];
        r.cap_h * (1.0 - (-self.t * 3.0 / r.rise_s).exp())
    }
}

impl Game {
    /// What the ground is made of a little under the surface at global `p`.
    fn ground_mat(&self, p: V3) -> u8 {
        let Some(os) = self.outskirts.as_ref() else { return crate::material::id::SOIL };
        let t = &os.store.terrain;
        match t.mat_below(&t.column(p.x, p.z), p.x, p.z, 1.5) {
            0 => crate::material::id::SOIL,
            m => m,
        }
    }

    /// Set off big event `kind` (a `BIG` row) at global point `at` (on the ground under it).
    pub fn big_event(&mut self, kind: usize, at: V3) {
        let k = &BIG[kind.min(BIG.len() - 1)];
        let y = match self.outskirts.as_ref() {
            Some(os) => os.store.terrain.height(at.x, at.z),
            None => at.y,
        };
        // an air burst goes off where it hit; the rest on the ground under it
        let g = if k.air_r > 0.0 { v3(at.x, at.y.max(y), at.z) } else { v3(at.x, y, at.z) };
        self.events.log(self.now, "Big", "event", g, || format!("{} at ({:.0}, {:.0}): {}", k.name, at.x, at.z, k.desc));
        // landing in water throws it up before the crater opens under it (on the shore it throws ground, not lake)
        if let Some((l, ..)) = self.cols.surface(at.x, at.z) {
            self.splash_look(v3(at.x, l.max(y), at.z), k.crater_r.max(2.0));
            self.splash_cols(v3(at.x, l.max(y), at.z), k.crater_r.max(2.0));
        }
        let t0 = std::time::Instant::now();
        let mut split = [0.0f32; 4];
        self.chain_at = None;
        { let _t = crate::bodies::Tdbg::new("be_heaps"); self.heaps_out(g, k.crater_r.max(k.level_r).max(k.air_r)); }
        let tw = crate::bodies::Tdbg::new("be_weigh");
        let stood = self.weigh_ring(at.x, y, at.z, k.level_r.max(if k.air_r > g.y - y { k.air_r } else { 0.0 }));
        drop(tw);
        if self.outskirts.is_some() && k.air_r > 0.0 {
            // the part of the sphere under the ground: a crater the size of its cut (first, so the support check after
            // the hole sees the ground that is left)
            let h = g.y - y;
            if h < k.air_r {
                let cut = (k.air_r * k.air_r - h * h).sqrt();
                split = self.apply_scar(Scar { x: at.x, z: at.z, y, r: cut * 0.8, depth: (k.air_r - h) * 0.5, level_r: cut, stump: k.stump, ball: Some((g.y, k.air_r)) });
                self.throw(v3(at.x, y, at.z), cut * 0.6, 7.0 * cut.sqrt(), self.ground_mat(at), 200, 70);
            }
            self.spill_levelled(&stood, g);
            let built = self.void_sphere(g, k.air_r);
            if built > 0 {
                self.throw(g, k.air_r * 0.8, 8.0 * k.air_r.sqrt(), crate::material::id::CONCRETE, 200, 60);
                self.throw(g, k.air_r * 0.8, 9.0 * k.air_r.sqrt(), crate::material::id::GLASS, 60, 8);
            }
        } else if self.outskirts.is_some() {
            split = self.apply_scar(Scar { x: at.x, z: at.z, y, r: k.crater_r, depth: k.depth, level_r: k.level_r, stump: k.stump, ball: None });
            self.spill_levelled(&stood, g);
            self.throw(g, k.level_r * 0.5, 7.0 * k.level_r.sqrt(), self.ground_mat(at), 120, 30);
            self.throw(g, k.level_r * 0.7, 6.0 * k.level_r.sqrt(), crate::material::id::CONCRETE, 120, 20);
        }
        let t1 = std::time::Instant::now();
        // the blast wave: loose pieces in the levelled ring are gone with what they lay on, the rest are thrown
        let ids: Vec<(u32, V3)> = self.bodies.iter().map(|b| (b.id, b.pos)).collect();
        for (id, p) in ids {
            let d = hdist(p, g);
            if d < k.level_r && k.air_r == 0.0 {
                self.remove_body(id);
            } else if d < k.push_r {
                if let Some(b) = self.bodies.iter_mut().find(|b| b.id == id) {
                    let f = 1.0 - (d - k.level_r) / (k.push_r - k.level_r);
                    let dir = v3(p.x - g.x, 0.0, p.z - g.z).norm();
                    b.wake();
                    b.v += dir * (25.0 * f) + v3(0.0, 6.0 * f, 0.0);
                }
            }
        }
        for ci in 0..self.chars.len() {
            let c = self.chars[ci].center();
            let d = hdist(c, g);
            if d < k.kill_r {
                self.chars[ci].beating = false;
                self.chars[ci].collapse("blast");
            } else if d < k.push_r {
                self.chars[ci].collapse("blast");
            }
        }
        let dp = hdist(self.pl.p, g);
        if dp < k.push_r {
            let f = 1.0 - dp / k.push_r;
            let dir = v3(self.pl.p.x - g.x, 0.0, self.pl.p.z - g.z).norm();
            self.pl.v += dir * (14.0 * f) + v3(0.0, 4.0 * f, 0.0);
            self.hurt_player(if dp < k.kill_r { 1000.0 } else { 120.0 * f }, g);
        }
        // fires in the burn ring, near the player only (far ones would be resolved as charred at once anyway); lit
        // over the next steps (`update_shows`), not all in this one
        let mut rng = Rng::new(self.tick ^ 0x5eed_b16e);
        let eye = self.eye();
        for _ in 0..k.fires {
            let a = rng.f() * std::f32::consts::TAU;
            let d = k.level_r + rng.f() * (k.burn_r - k.level_r);
            let p = g + v3(a.cos() * d, 30.0, a.sin() * d);
            if eye.class(p) != crate::attention::Att::Far {
                self.blast_fires.push(p);
            }
        }
        let t2 = std::time::Instant::now();
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f32() * 1000.0;
        let (scar, rest, all) = (ms(t0, t1), ms(t1, t2), ms(t0, t2));
        self.events.log(self.now, "Big", "cost", g, || {
            format!("{all:.1} ms: scar {scar:.1} (store {:.1}, columns {:.1}, cut {:.1}, {} cells), blast wave {rest:.1}", split[0], split[1], split[2], split[3] as u64)
        });
        self.shows.push(Show { row: k.show, at: g, t: 0.0, boomed: false });
        let s = &SHOWS[k.show];
        self.flash.pos = g + v3(0.0, s.ball_r, 0.0);
        self.flash.intensity = s.flash;
        let near = (1.0 - hdist(self.cam_pos, g) / k.push_r).max(0.0);
        self.trauma = (self.trauma + near).min(1.0);
        // (what other big changes left to do waits for the next tick)
        self.heavy |= self.outskirts.is_some();
    }

    /// What of `stood` a scar has just levelled comes down as rubble.
    fn spill_levelled(&mut self, stood: &[(V3, f32, u8)], at: V3) {
        let _t = crate::bodies::Tdbg::new("be_spill");
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return };
        let mut parts: Vec<Vec<(V3, f32, u8)>> = vec![Vec::new(); stood.len().div_ceil(128)];
        crate::pool::par_each(&mut parts, |q, out| {
            let some = &stood[q * 128..(q * 128 + 128).min(stood.len())];
            out.extend(some.iter().filter(|e| { let c = (e.0 + v3(0.01, 0.01, 0.01)).cell(); t.cell(c.0, c.1, c.2) == 0 }));
        });
        let gone = parts.concat();
        self.spill_parts(gone, at, 6.0);
    }

    /// Write scar `sc` into the generator and cut it into what is already in memory: edited store chunks and world
    /// pages under it lose what stands above the new ground (or above the stump in the levelled ring); generated
    /// pages are made anew. The renderer takes `scar_boxes` to rebuild its meshes, tiles and far terrain there.
    /// Returns ms spent on the store, the columns, the cut, and the cells cut.
    pub(crate) fn apply_scar(&mut self, sc: Scar) -> [f32; 4] {
        use crate::store::{Chunk, SC};
        let _t = crate::bodies::Tdbg::new("be_scar");
        let ta = std::time::Instant::now();
        let Some(os) = self.outskirts.as_mut() else { return [0.0; 4] };
        os.store.terrain.add_scar(sc);
        let t = os.store.terrain.clone();
        let (lo, hi) = sc.cell_box();
        let over = |o: [i32; 3], n: i32| (0..3).all(|a| o[a] < hi[a] && o[a] + n > lo[a]);
        let keys: Vec<crate::store::Key> = os.store.edited.keys().copied().filter(|k| over([k.0 * SC, k.1 * SC, k.2 * SC], SC)).collect();
        // on every core (2026-12-17, play-test 7: a nuke on an edited town spent 0.5 s here on one thread)
        let mut done: Vec<Option<Chunk>> = (0..keys.len()).map(|_| None).collect();
        {
            let edited = &os.store.edited;
            crate::pool::par_each(&mut done, |q, out| {
                let k = keys[q];
                let mut v = edited[&k].to_vec();
                t.scar_filter([k.0 * SC, k.1 * SC, k.2 * SC], [SC, SC, SC], &mut v);
                *out = Some(Chunk::compact(v));
            });
        }
        for (k, c) in keys.into_iter().zip(done) {
            if let Some(c) = c {
                os.store.edited.insert(k, c);
                os.store.saved.push(k);
            }
        }
        // (only what it reaches: a charge's crater threw out every page made so far, and the next ticks made them again)
        self.world.mat.regen_box(lo, hi);
        self.world.shade.regen_box(lo, hi);
        let tb = std::time::Instant::now();
        { let _t = crate::bodies::Tdbg::new("sc_cols"); self.cols.scar(&self.world, lo, hi); }
        let tc = std::time::Instant::now();
        // pages in memory: cut per column
        let cs = crate::world::CS;
        let ids: Vec<usize> = self.world.mat.page_ids().filter(|&c| {
            let (x, y, z) = crate::world::xyz(c);
            over([x, y, z], cs)
        }).collect();
        // cleared cell by cell, but marked for re-mesh once per page and fires/heat dropped in one pass afterwards
        // (play-test 7: per-cell bookkeeping over 7.8 M cut cells took 1.4 s)
        // the cut height of each column once (not per page of a stack), on every core; the ground's height only
        // where a scar reaches (a scar's cut is the ground plus an offset)
        let mut cols_k: Vec<(i32, i32)> = ids.iter().map(|&c| { let (x, _, z) = crate::world::xyz(c); (x, z) }).collect();
        cols_k.sort_unstable();
        cols_k.dedup();
        let mut cuts: Vec<Vec<Option<crate::terrain::Cut>>> = vec![Vec::new(); cols_k.len()];
        crate::pool::par_each(&mut cuts, |q, out| {
            let (x0, z0) = cols_k[q];
            *out = (0..cs * cs)
                .map(|k| {
                    let (wx, wz) = (((x0 + k % cs) as f32 + 0.5) * VS, ((z0 + k / cs) as f32 + 0.5) * VS);
                    t.scar_cut(wx, wz, 0.0).map(|o| crate::terrain::Cut { from: o.from + t.height(wx, wz), ..o })
                })
                .collect();
        });
        let mut cut_n = 0usize;
        let mut rim: Vec<(i32, i32, i32)> = Vec::new();
        for c in ids {
            let (x0, y0, z0) = crate::world::xyz(c);
            let before = cut_n;
            let Ok(q) = cols_k.binary_search(&(x0, z0)) else { continue };
            let col = &cuts[q];
            // (straight in the page: looked up cell by cell this was most of a crater's 25 ms)
            let mut out: Vec<usize> = Vec::new();
            {
                let page = self.world.mat.page(c).unwrap();
                for k in 0..(cs * cs) as usize {
                    let Some(cut) = col[k] else { continue };
                    let ya = ((cut.from / VS).ceil() as i32).max(y0) - y0;
                    let yb = ((cut.to / VS).floor() as i32).min(y0 + cs) - y0;
                    out.extend((ya..yb).map(|y| k + (cs * cs * y) as usize).filter(|&q| page[q] != 0));
                }
            }
            if !out.is_empty() {
                for layer in [&mut self.world.mat, &mut self.world.shade, &mut self.world.crack, &mut self.world.burn] {
                    if layer.has_page(c) {
                        let p = layer.page_mut(c);
                        out.iter().for_each(|&q| p[q] = 0);
                    }
                }
                cut_n += out.len();
            }
            if cut_n > before {
                // the page's chunk and its neighbours (the two opposite corners mark both sides on every axis)
                self.world.mark_dirty(x0, y0, z0);
                self.world.mark_dirty(x0 + cs - 1, y0 + cs - 1, z0 + cs - 1);
                if col.iter().any(|c| c.is_none()) {
                    rim.push((x0, y0, z0));
                }
            }
        }
        // the crater's edge: a building cut there may hang from what was cut away (a slab whose pillars stood inside,
        // play-test 8 "floating slab after a nuke"), so its pages get a support check; only pages holding something
        // built above the ground outside the cut (bare ground at the edge needs none, and a check over the whole rim
        // would be one huge box)
        for (x0, y0, z0) in rim {
            let Ok(q) = cols_k.binary_search(&(x0, z0)) else { continue };
            let col = &cuts[q];
            let mut built = false;
            'p: for z in z0..z0 + cs {
                for x in x0..x0 + cs {
                    if col[((x - x0) + cs * (z - z0)) as usize].is_some() {
                        continue;
                    }
                    let gy = (t.height((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS) / VS) as i32 + 6;
                    for y in gy.max(y0)..y0 + cs {
                        if self.world.mat[crate::world::idx(x, y, z)] != 0 {
                            built = true;
                            break 'p;
                        }
                    }
                }
            }
            if built {
                self.world.mark_stab_box([x0 - 1, y0 - 1, z0 - 1], [x0 + cs, y0 + cs, z0 + cs]);
            }
        }
        // pieces resting in or over the crater lose what held them
        let (blo, bhi) = (v3(lo[0] as f32, lo[1] as f32, lo[2] as f32) * VS, v3(hi[0] as f32, hi[1] as f32, hi[2] as f32) * VS);
        for b in &mut self.bodies {
            if b.sleep && b.pos.x + b.rad > blo.x && b.pos.x - b.rad < bhi.x && b.pos.z + b.rad > blo.z && b.pos.z - b.rad < bhi.z && b.pos.y + b.rad > blo.y {
                b.wake();
            }
        }
        if cut_n > 0 {
            let in_box = |i: usize| {
                let (x, y, z) = crate::world::xyz(i);
                x >= lo[0] && x < hi[0] && y >= lo[1] && y < hi[1] && z >= lo[2] && z < hi[2]
            };
            let mat = &self.world.mat;
            self.fires.retain(|&i, _| mat[i] != 0 || !in_box(i));
            self.heat.retain(|&i, _| mat[i] != 0 || !in_box(i));
        }
        self.resolved.scar_cells += cut_n as u64;
        self.scar_boxes.push((lo, hi));
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f32() * 1000.0;
        [ms(ta, tb), ms(tb, tc), ms(tc, std::time::Instant::now()), cut_n as f32]
    }

    /// Run the spectacles: puffs owed by now along each one's recipe, the boom when its sound arrives.
    pub(crate) fn update_shows(&mut self, dt: f32) {
        /// Queued blast fires lit a step (about 2 ms).
        const FIRES: usize = 6;
        {
            for _ in 0..FIRES {
                let Some(p) = self.blast_fires.pop() else { break };
                let top = self.top_of_column(p);
                self.ignite_area(top - v3(0.0, 0.1, 0.0), 1.0);
            }
        }
        if self.shows.is_empty() {
            return;
        }
        let mut shows = std::mem::take(&mut self.shows);
        for s in &mut shows {
            s.t += dt;
            let r = &SHOWS[s.row];
            // the boom arrives at the speed of sound
            if !s.boomed && s.t >= self.cam_pos.dist(s.at) / 343.0 {
                s.boomed = true;
                let at = s.at;
                self.fx.at_reach(at, r.reach, |fx| {
                    fx.boom();
                    fx.noise_at(4.0, crate::fx::Filter::Low, 60.0, 0.9, 0.1);
                });
                let near = (1.0 - self.cam_pos.dist(s.at) / (r.ring_r * 1.5)).max(0.0);
                self.trauma = (self.trauma + 0.8 * near).min(1.0);
            }
        }
        shows.retain(|s| !s.done());
        self.shows = shows;
    }
}

/// A big smoke cloud the renderer ray-marches as a shape with world-pinned noise (no particles): a show at its time,
/// or the stand-in plume of a far fire. Positions in game metres.
#[derive(Clone, Copy, Debug)]
pub struct Cloud {
    /// 0 show (fireball, stem, rolling cap, skirt, ground ring), 1 plume (a leaning column).
    pub kind: u32,
    pub at: V3,
    pub t: f32,
    /// Show: cap height, cap radius, stem radius, fireball radius. Plume: height, radius, strength, 0.
    pub a: [f32; 4],
    /// Show: heat (fireball glow 0..1), ground ring radius, ring strength, overall fade. Plume: wind x, z, fade, 0.
    pub b: [f32; 4],
    pub smoke: [f32; 3],
    pub fire: [f32; 3],
    pub dust: [f32; 3],
}

/// Clouds drawn at most (nearest kept).
pub const CLOUDS_MAX: usize = 16;

impl Game {
    /// The big clouds to draw this frame, nearest first, at most `CLOUDS_MAX`.
    pub fn clouds(&self) -> Vec<Cloud> {
        let mut out = Vec::new();
        for s in &self.shows {
            let r = &SHOWS[s.row];
            let grow = (s.t / r.rise_s).min(1.0).sqrt();
            let heat = (-s.t / (r.ball_s * 1.5)).exp();
            let ring = (r.ring_v * s.t).min(r.ring_r);
            let ring_k = (1.0 - s.t / (r.ring_r / r.ring_v * 3.0)).clamp(0.0, 1.0);
            let fade = (1.0 - (s.t - r.rise_s) / r.life).clamp(0.0, 1.0);
            // while it fades the cap spreads out and thins (wind shear), then it is gone
            let cap_r = r.cap_r * (0.25 + 0.75 * grow) * (1.0 + 0.6 * (1.0 - fade));
            out.push(Cloud {
                kind: 0,
                at: s.at,
                t: s.t,
                a: [s.cap_y().max(r.ball_r * 0.8), cap_r, r.stem_r * (0.4 + 0.6 * grow), r.ball_r * (0.4 + 0.6 * (s.t / r.ball_s).min(1.0))],
                b: [heat, ring, ring_k, fade],
                smoke: r.smoke,
                fire: r.fire,
                dust: r.dust,
            });
        }
        for q in &self.plumes {
            let fade = (q.t / crate::attention::PLUME_S).clamp(0.0, 1.0);
            let w = self.wind;
            out.push(Cloud {
                kind: 1,
                at: q.p,
                t: q.t,
                a: [30.0 + 50.0 * q.k, 4.0 + 5.0 * q.k, q.k, 0.0],
                b: [w.x, w.z, fade, 0.0],
                smoke: [0.2, 0.19, 0.18],
                fire: [1.0, 0.45, 0.15],
                dust: [0.0; 3],
            });
        }
        for c in &self.fire_cols {
            let k = (c.rate / 2500.0).min(1.0);
            out.push(Cloud {
                kind: 1,
                at: v3(c.at.x, c.at.y - 1.0, c.at.z),
                t: 0.0,
                a: [(c.top - c.at.y) + 20.0 + 45.0 * k, 2.5 + 4.0 * k, (0.35 + 0.65 * k), 0.0],
                b: [self.wind.x, self.wind.z, (c.rate / 300.0).min(1.0), 0.0],
                smoke: [0.16, 0.15, 0.145],
                fire: [1.0, 0.45, 0.15],
                dust: [0.0; 3],
            });
        }
        let mut out = merge_clouds(out);
        let eye = self.cam_pos;
        out.sort_by(|a, b| a.at.dist_sq(eye).total_cmp(&b.at.dist_sq(eye)));
        out.truncate(CLOUDS_MAX);
        out
    }
}

/// Overlapping clouds become one: the renderer marches every cloud a ray meets at every step, so eleven blasts
/// stacked on one crater cost eleven times one (GPU 42-45 ms in play). Two shows whose caps overlap by half merge
/// (with every show touching either) into the hottest one (its fireball, place and age), with a cap as wide as all
/// together (areas add, at most 1.5 times the biggest) and the tallest column; plumes closer than their radii likewise.
pub fn merge_clouds(v: Vec<Cloud>) -> Vec<Cloud> {
    let close = |a: &Cloud, b: &Cloud| {
        let d = hdist(a.at, b.at);
        a.kind == b.kind && if a.kind == 0 { d < 0.5 * (a.a[1] + b.a[1]) } else { d < a.a[1] + b.a[1] }
    };
    // groups of clouds touching one another (directly or through others), then each group drawn as one
    let mut group: Vec<usize> = (0..v.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for i in 0..v.len() {
        for j in i + 1..v.len() {
            if close(&v[i], &v[j]) {
                let (a, b) = (root(&mut group, i), root(&mut group, j));
                group[b] = a;
            }
        }
    }
    let mut out: Vec<Cloud> = Vec::new();
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); v.len()];
    for i in 0..v.len() {
        let r = root(&mut group, i);
        members[r].push(i);
    }
    for m in members.iter().filter(|m| !m.is_empty()) {
        // the hottest show (strongest plume) leads: its place, age and fireball
        let lead = |c: &Cloud| if c.kind == 0 { c.b[0] } else { c.a[2] };
        let k = *m.iter().max_by(|&&x, &&y| lead(&v[x]).total_cmp(&lead(&v[y]))).unwrap();
        let mut c = v[k];
        let big = m.iter().map(|&i| v[i].a[1]).fold(0.0, f32::max);
        // areas add, but a stack of blasts is one cloud at most half as wide again as its biggest
        c.a[1] = m.iter().map(|&i| v[i].a[1] * v[i].a[1]).sum::<f32>().sqrt().min(big * 1.5);
        c.a[0] = m.iter().map(|&i| v[i].a[0]).fold(0.0, f32::max);
        if c.kind == 0 {
            c.a[2] = m.iter().map(|&i| v[i].a[2]).fold(0.0, f32::max);
            for f in 1..4 {
                c.b[f] = m.iter().map(|&i| v[i].b[f]).fold(0.0, f32::max);
            }
        } else {
            c.a[2] = m.iter().map(|&i| v[i].a[2]).sum::<f32>().min(1.0);
            c.b[2] = m.iter().map(|&i| v[i].b[2]).fold(0.0, f32::max);
        }
        out.push(c);
    }
    out
}

#[inline]
fn hdist(a: V3, b: V3) -> f32 {
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}
