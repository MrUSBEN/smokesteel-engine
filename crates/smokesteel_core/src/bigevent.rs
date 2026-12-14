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
}

pub static BIG: [BigKind; 2] = [
    BigKind { name: "Nuke", desc: "100 m blast: 40 m crater, everything levelled to 100 m, fires to 140 m, mushroom cloud", crater_r: 40.0, depth: 14.0, level_r: 100.0, stump: 0.6, push_r: 220.0, kill_r: 130.0, burn_r: 140.0, fires: 80, show: 0 },
    BigKind { name: "Fuel depot", desc: "25 m blast: 10 m crater, levelled to 25 m, fireball", crater_r: 10.0, depth: 3.0, level_r: 25.0, stump: 1.2, push_r: 60.0, kill_r: 35.0, burn_r: 40.0, fires: 30, show: 1 },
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
    /// Puffs over the whole show, and how long they hang.
    pub puffs: u32,
    pub life: f32,
    pub fire: [f32; 3],
    pub smoke: [f32; 3],
    pub dust: [f32; 3],
}

pub static SHOWS: [ShowRow; 2] = [
    ShowRow { name: "mushroom cloud", flash: 60.0, reach: 120.0, ball_r: 45.0, ball_s: 4.0, cap_h: 420.0, cap_r: 150.0, rise_s: 22.0, stem_r: 28.0, ring_v: 160.0, ring_r: 380.0, puffs: 900, life: 150.0, fire: [1.0, 0.55, 0.2], smoke: [0.42, 0.36, 0.32], dust: [0.5, 0.45, 0.38] },
    ShowRow { name: "fireball", flash: 20.0, reach: 40.0, ball_r: 14.0, ball_s: 2.5, cap_h: 90.0, cap_r: 30.0, rise_s: 10.0, stem_r: 6.0, ring_v: 60.0, ring_r: 70.0, puffs: 260, life: 60.0, fire: [1.0, 0.5, 0.15], smoke: [0.2, 0.18, 0.17], dust: [0.5, 0.45, 0.38] },
];

/// A spectacle running.
#[derive(Clone, Debug)]
pub struct Show {
    pub row: usize,
    /// Ground zero (global metres).
    pub at: V3,
    pub t: f32,
    /// Puffs owed so far (fractional carry).
    owed: f32,
    boomed: bool,
    rng: Rng,
}

impl Show {
    pub fn done(&self) -> bool {
        let r = &SHOWS[self.row];
        self.t > r.rise_s * 1.4 + 2.0
    }
    /// Cap height at time `t`.
    pub fn cap_y(&self) -> f32 {
        let r = &SHOWS[self.row];
        r.cap_h * (1.0 - (-self.t * 3.0 / r.rise_s).exp())
    }
}

impl Game {
    /// Set off big event `kind` (a `BIG` row) at global point `at` (on the ground under it).
    pub fn big_event(&mut self, kind: usize, at: V3) {
        let k = &BIG[kind.min(BIG.len() - 1)];
        let y = match self.outskirts.as_ref() {
            Some(os) => os.store.terrain.height(at.x, at.z),
            None => at.y,
        };
        let g = v3(at.x, y, at.z);
        self.events.log(self.now, "Big", "event", g, || format!("{} at ({:.0}, {:.0}): {}", k.name, at.x, at.z, k.desc));
        if self.outskirts.is_some() {
            self.apply_scar(Scar { x: at.x, z: at.z, y, r: k.crater_r, depth: k.depth, level_r: k.level_r, stump: k.stump });
        }
        // the blast wave: loose pieces in the levelled ring are gone with what they lay on, the rest are thrown
        let ids: Vec<(u32, V3)> = self.bodies.iter().map(|b| (b.id, b.pos)).collect();
        for (id, p) in ids {
            let d = hdist(p, g);
            if d < k.level_r {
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
        // fires in the burn ring, near the player only (far ones would be resolved as charred at once anyway)
        let mut rng = Rng::new(self.tick ^ 0x5eed_b16e);
        let eye = self.eye();
        for _ in 0..k.fires {
            let a = rng.f() * std::f32::consts::TAU;
            let d = k.level_r + rng.f() * (k.burn_r - k.level_r);
            let p = g + v3(a.cos() * d, 30.0, a.sin() * d);
            if eye.class(p) == crate::attention::Att::Far {
                continue;
            }
            let top = self.top_of_column(p);
            self.ignite_area(top - v3(0.0, 0.1, 0.0), 1.0);
        }
        self.shows.push(Show { row: k.show, at: g, t: 0.0, owed: 0.0, boomed: false, rng: Rng::new(self.tick ^ 0xb16_5_0000) });
        let s = &SHOWS[k.show];
        self.flash.pos = g + v3(0.0, s.ball_r, 0.0);
        self.flash.intensity = s.flash;
        let near = (1.0 - hdist(self.cam_pos, g) / k.push_r).max(0.0);
        self.trauma = (self.trauma + near).min(1.0);
    }

    /// Write scar `sc` into the generator and cut it into what is already in memory: edited store chunks and world
    /// pages under it lose what stands above the new ground (or above the stump in the levelled ring); generated
    /// pages are made anew. The renderer takes `scar_boxes` to rebuild its meshes, tiles and far terrain there.
    pub(crate) fn apply_scar(&mut self, sc: Scar) {
        use crate::store::{Chunk, SC};
        let Some(os) = self.outskirts.as_mut() else { return };
        os.store.terrain.add_scar(sc);
        let t = os.store.terrain.clone();
        let (lo, hi) = sc.cell_box();
        let over = |o: [i32; 3], n: i32| (0..3).all(|a| o[a] < hi[a] && o[a] + n > lo[a]);
        let keys: Vec<crate::store::Key> = os.store.edited.keys().copied().filter(|k| over([k.0 * SC, k.1 * SC, k.2 * SC], SC)).collect();
        for k in keys {
            let mut v = os.store.edited[&k].to_vec();
            t.scar_filter([k.0 * SC, k.1 * SC, k.2 * SC], [SC, SC, SC], &mut v);
            os.store.edited.insert(k, Chunk::compact(v));
            os.store.saved.push(k);
        }
        self.world.mat.regen();
        self.world.shade.regen();
        self.cols.scar(&self.world, lo, hi);
        // pages in memory: cut per column
        let cs = crate::world::CS;
        let ids: Vec<usize> = self.world.mat.page_ids().filter(|&c| {
            let (x, y, z) = crate::world::xyz(c);
            over([x, y, z], cs)
        }).collect();
        let mut cut_n = 0usize;
        for c in ids {
            let (x0, y0, z0) = crate::world::xyz(c);
            for z in z0..z0 + cs {
                for x in x0..x0 + cs {
                    let (wx, wz) = ((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS);
                    let Some(cut) = t.scar_cut(wx, wz, t.height(wx, wz)) else { continue };
                    let ya = ((cut / VS).ceil() as i32).max(y0);
                    for y in ya..y0 + cs {
                        let i = crate::world::idx(x, y, z);
                        if self.world.mat[i] == 0 {
                            continue;
                        }
                        self.world.mat[i] = 0;
                        self.world.shade[i] = 0;
                        self.world.crack[i] = 0;
                        self.world.burn[i] = 0;
                        self.fires.remove(&i);
                        self.heat.remove(&i);
                        self.world.mark_dirty(x, y, z);
                        cut_n += 1;
                    }
                }
            }
        }
        self.resolved.scar_cells += cut_n as u64;
        self.scar_boxes.push((lo, hi));
    }

    /// Run the spectacles: puffs owed by now along each one's recipe, the boom when its sound arrives.
    pub(crate) fn update_shows(&mut self, dt: f32) {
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
            // puffs owed: front-loaded over the rise (most while the cloud builds)
            let total = r.puffs as f32;
            let k = |t: f32| 1.0 - (-t * 2.5 / r.rise_s).exp();
            s.owed += total * (k(s.t) - k(s.t - dt));
            let lvl = self.gov.get(crate::governor::knob::SMOKE_PUFFS).max(0.4);
            while s.owed >= 1.0 {
                s.owed -= 1.0;
                if s.rng.f() > lvl {
                    continue;
                }
                show_puff(&mut self.smoke, s, r);
            }
        }
        shows.retain(|s| !s.done());
        self.shows = shows;
    }
}

/// One puff of a show at its current time: fireball early, then stem, cap and ground ring.
fn show_puff(sm: &mut crate::fluids::Smoke, s: &mut Show, r: &ShowRow) {
    let t = s.t;
    let cy = s.cap_y();
    let rng = &mut s.rng;
    let pick = rng.f();
    let life = r.life * (0.7 + rng.f() * 0.3);
    let mix = |a: [f32; 3], b: [f32; 3], k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k];
    if t < r.ball_s || pick < 0.12 && t < r.ball_s * 2.0 {
        // fireball: a glowing ball growing over ground zero, lifting
        let q = v3(rng.r(1.0), rng.f() * 0.8, rng.r(1.0)) * (r.ball_r * (0.3 + 0.7 * (t / r.ball_s).min(1.0)));
        let c = mix(r.fire, r.smoke, (t / (r.ball_s * 2.0)).min(1.0));
        sm.spawn_show(s.at + q + v3(0.0, cy * 0.5, 0.0), v3(0.0, r.cap_h / r.rise_s, 0.0), c, 0.95, r.ball_r * 0.35, r.ball_r * 0.7, life * 0.4, 0.3);
    } else if t < r.ring_r / r.ring_v && pick < 0.45 {
        // ground ring of dust racing out
        let a = rng.f() * std::f32::consts::TAU;
        let d = r.ring_v * t;
        let dir = v3(a.cos(), 0.0, a.sin());
        sm.spawn_show(s.at + dir * d + v3(0.0, 2.0 + rng.f() * 6.0, 0.0), dir * (r.ring_v * 0.25) + v3(0.0, 1.5, 0.0), r.dust, 0.7, r.stem_r * 0.4, r.stem_r * 1.2, life * 0.5, 0.5);
    } else if pick < 0.5 {
        // stem: from the ground up to the cap
        let y = rng.f() * cy;
        let w = r.stem_r * (0.6 + 0.4 * (y / cy.max(1.0)));
        let q = v3(rng.r(w), y, rng.r(w));
        let c = mix(r.fire, r.smoke, ((t - r.ball_s) / 6.0).clamp(0.0, 1.0));
        sm.spawn_show(s.at + q, v3(rng.r(1.0), r.cap_h / r.rise_s * 0.6, rng.r(1.0)), c, 0.8, r.stem_r * 0.6, r.stem_r * 1.4, life, 0.2);
    } else {
        // cap: a torus rolling out over the top
        let a = rng.f() * std::f32::consts::TAU;
        let grow = (t / r.rise_s).min(1.0).sqrt();
        let big = r.cap_r * grow;
        let th = rng.f() * std::f32::consts::TAU;
        let small = big * 0.4;
        let dir = v3(a.cos(), 0.0, a.sin());
        let q = dir * (big * 0.75 + small * th.cos()) + v3(0.0, cy + small * 0.55 * th.sin(), 0.0);
        // rolling: up the middle, out over the top, down the outside
        let roll = dir * (-th.sin()) + v3(0.0, th.cos(), 0.0);
        let c = mix(r.fire, r.smoke, ((t - r.ball_s) / 4.0).clamp(0.0, 1.0));
        // puffs sized by the final cap (a cap built from small puffs reads as scattered dots from afar)
        sm.spawn_show(s.at + q, roll * (small / 14.0) + v3(0.0, r.cap_h / r.rise_s * 0.3, 0.0), c, 0.9, r.cap_r * 0.25, r.cap_r * 0.55, life, 0.3);
    }
}

#[inline]
fn hdist(a: V3, b: V3) -> f32 {
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}
