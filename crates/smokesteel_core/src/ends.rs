//! Everything ends (ENGINE-SPEC `[ends]`): each process that costs time while it runs has a deadline and a state it ends
//! in. Past the deadline it is brought there in one step, never frozen halfway: mass is kept, and what lies there touches
//! what it lies on. `Game::unfinished` counts whatever is past its deadline or hangs; QA expects none after an event.

use crate::bodies::Tdbg;
use crate::game::Game;
use crate::math::{v3, V3};
use crate::rubble::Lump;
use crate::world::VS;

/// A process, the seconds it may take, and what it ends as.
pub struct End {
    pub name: &'static str,
    pub secs: f32,
    pub ends: &'static str,
}
pub const PIECE: usize = 0;
pub const CHAIN: usize = 1;
pub const LUMP: usize = 2;
pub const HEAP: usize = 3;
pub const ENDS: [End; 4] = [
    End { name: "piece on the ground", secs: 3.0, ends: "lies on what is under it, or is rubble" },
    // (a kilometre of tower takes 14 s to fall)
    End { name: "collapse", secs: 14.0, ends: "landings break no more buildings, what still falls lands as rubble" },
    End { name: "rubble in the air", secs: 20.0, ends: "lies on a mound" },
    End { name: "mound", secs: 7.0, ends: "solid, inside its surface" },
];

/// Coarse pieces (`Body::scale` > 1) that move, and that lie about, at once: past it the ones that show least are
/// rubble. (Each costs what a house full of small ones does; past two dozen nobody can tell them apart.)
pub const BIG_LIVE: usize = 24;
pub const BIG_REST: usize = 32;
/// Most turned to rubble a tick, and lumps one makes.
const BIG_PER_TICK: usize = 24;
/// Big pieces seated a tick: each looks under all its columns.
const SEAT_PER_TICK: usize = 1;
const BIG_LUMPS: f32 = 5.0;
/// No big piece falling and no storey going for this long (s): the collapse is over.
const CHAIN_QUIET: f32 = 3.0;
/// Slower than this (m/s) a piece that touches something is on the ground, faster it still tumbles.
const DOWN_V: f32 = 3.0;
/// A big piece is seated so deep that this share of its underside touches, at most `SEAT_CELLS` of its cells deep.
const SEAT_SHARE: f32 = 0.25;
const SEAT_CELLS: f32 = 1.0;

impl Game {
    /// One tick: pieces past their deadline or over the counts end.
    pub(crate) fn end_pieces(&mut self, dt: f32) {
        let _t = Tdbg::new("ub_ends");
        let held = self.held.as_ref().map(|h| h.body);
        let mut late = Vec::new();
        let (mut live, mut rest) = (Vec::new(), Vec::new());
        let cam = self.cam_pos;
        let eye = self.eye();
        for b in &mut self.bodies {
            if b.scale > 1 {
                // how large it looks (behind the camera: not at all)
                let d = (b.pos.dist(cam) - b.rad).max(1.0);
                let k = if eye.in_front(b.pos) { b.rad / d } else { b.rad / d * 0.01 };
                if b.sleep { rest.push((k, b.id)) } else { live.push((k, b.id)) }
            }
            if !b.debris || Some(b.id) == held {
                b.landed = 0.0;
                continue;
            }
            if b.sleep {
                // (its time counts on if a neighbour nudges it: a pile woke itself for as long as it liked)
                b.landed = b.landed.min(ENDS[PIECE].secs);
                continue;
            }
            if b.hits > 0 && b.v.len() < DOWN_V {
                b.landed += dt;
            } else if b.hits == 0 && b.v.len() > DOWN_V {
                b.landed = 0.0;
            }
            if b.landed > ENDS[PIECE].secs {
                late.push((b.id, b.scale > 1));
            }
        }
        // a chain of collapses starts with the first big piece that falls (never with a mere look at the loads: a house
        // shot at for a while had its deadline behind it before anything fell) and ends once none has for `CHAIN_QUIET`
        if !live.is_empty() || self.loads.falling() {
            self.chain_quiet = 0.0;
            self.chain_at = self.chain_at.or(Some(self.now));
        } else {
            self.chain_quiet += dt;
            if self.chain_quiet > CHAIN_QUIET {
                self.chain_at = None;
            }
        }
        let (mut n, mut seated) = (0, 0);
        if !self.chain_open() {
            let down = self.bodies.iter().filter(|b| b.scale > 1 && !b.sleep && b.hits > 0 && b.debris);
            let down: Vec<u32> = down.map(|b| b.id).take(BIG_PER_TICK).collect();
            for id in down {
                // (one that hardly moves lies down as it is)
                if !self.body(id).is_some_and(|b| b.v.len() < DOWN_V) {
                    self.rubble_big(id);
                } else if seated < SEAT_PER_TICK {
                    seated += 1;
                    self.rest_big(id);
                }
            }
        }
        for (id, big) in late {
            if big {
                if seated < SEAT_PER_TICK {
                    seated += 1;
                    self.rest_big(id);
                }
            } else if let Some(bi) = self.body_index(id) {
                if self.has_support(bi) {
                    let b = &mut self.bodies[bi];
                    b.sleep = true;
                    b.v = V3::ZERO;
                    b.wv = V3::ZERO;
                } else if self.bodies[bi].landed > 2.0 * ENDS[PIECE].secs && n < BIG_PER_TICK {
                    n += 1;
                    self.crumble_body(id);
                }
            }
        }
        for (mut v, most) in [(live, BIG_LIVE), (rest, BIG_REST)] {
            if v.len() > most {
                v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                for &(_, id) in v.iter().take((v.len() - most).min(BIG_PER_TICK)) {
                    self.rubble_big(id);
                }
            }
        }
        // a big piece that came to rest by itself is seated once
        let loose: Vec<u32> = self.bodies.iter().filter(|b| b.scale > 1 && b.sleep && !b.seated).map(|b| b.id).take(SEAT_PER_TICK - seated).collect();
        for id in loose {
            self.rest_big(id);
        }
    }

    /// May a landing still break what it lands on (the collapse is not past its deadline)?
    pub(crate) fn chain_open(&self) -> bool {
        self.chain_at.is_none_or(|t| self.now - t < ENDS[CHAIN].secs)
    }

    /// Coarse piece `id` comes to its rest: straight down onto what is under it, seated so that it touches, asleep.
    pub(crate) fn rest_big(&mut self, id: u32) {
        let gaps = self.under_gaps(id);
        let Some(bi) = self.body_index(id) else { return };
        let b = &mut self.bodies[bi];
        b.v = V3::ZERO;
        b.wv = V3::ZERO;
        let Some(&(least, _)) = gaps.first() else {
            // nothing near under it
            return self.rubble_big(id);
        };
        let deep = (b.vs() * SEAT_CELLS / VS) as i32;
        let g = gaps[((gaps.len() as f32 * SEAT_SHARE) as usize).min(gaps.len() - 1)].0.min(least + deep);
        b.pos.y -= g as f32 * VS;
        b.sleep = true;
        b.seated = true;
        let at = b.pos;
        b.feet = gaps.iter().filter(|e| e.0 <= g).step_by(gaps.len() / 16 + 1).map(|e| e.1 - at).collect();
        b.landed = 0.0;
        b.rest = b.rest.max(30);
    }

    /// Air cells under the columns of a coarse piece's underside (sampled) and the cell they end on, least first; empty
    /// if nothing is near under it.
    fn under_gaps(&mut self, id: u32) -> Vec<(i32, V3)> {
        const COLS: usize = 48;
        // (higher up than this it does not rest: it is still falling)
        const FAR: i32 = 200;
        let _t = Tdbg::new("end_gaps");
        let Some(bi) = self.body_index(id) else { return Vec::new() };
        self.bodies[bi].thaw();
        let b = &self.bodies[bi];
        let (vs, n) = (b.vs(), b.scale);
        // the lowest point of the piece over each square of its cell size
        let mut low: crate::coarse::FxMap<(i32, i32), i32> = Default::default();
        for k in 0..b.grid_len() {
            if b.gm[k] == 0 {
                continue;
            }
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * vs) - v3(0.0, vs * 0.5, 0.0);
            let (cx, cy, cz) = p.cell();
            let e = low.entry((cx.div_euclid(n), cz.div_euclid(n))).or_insert(cy);
            *e = (*e).min(cy);
        }
        // (the lowest few are where it touches first)
        let mut v: Vec<((i32, i32), i32)> = low.into_iter().collect();
        v.sort_by_key(|e| (e.1, e.0));
        let step = v.len().div_ceil(COLS).max(1);
        let floor = self.world.floor();
        // every column on a core of its own (one by one this was up to 38 ms a piece)
        let mut cols: Vec<((i32, i32, i32), i32)> =
            v.into_iter().enumerate().filter(|(i, _)| *i < 16 || i % step == 0).map(|(_, ((x, z), y))| ((x * n + n / 2, y - 1, z * n + n / 2), 0)).collect();
        let t = self.outskirts.as_ref().map(|o| o.store.terrain.clone());
        if let Some(t) = &t {
            self.coarse.refresh(&self.world, t);
        }
        let (w, coarse) = (&self.world, &self.coarse);
        crate::pool::par_each(&mut cols, |_, (at, g)| *g = Game::drop_gap(w, coarse, t.as_deref(), *at, FAR + 4 * n));
        let mut out: Vec<(i32, V3)> = Vec::new();
        let mut least = i32::MAX;
        for ((x, y, z), g) in cols {
            // (deeper than the piece may sink past the least gap does not matter)
            let most = least.saturating_add(4 * n).min(FAR + 4 * n);
            if y - g >= floor && g < most {
                least = least.min(g);
                out.push((g, v3(x as f32 + 0.5, (y - g) as f32 + 0.5, z as f32 + 0.5) * VS));
            }
        }
        out.sort_by_key(|e| e.0);
        out
    }

    /// Coarse piece `id` is rubble now: lumps of what it weighs, from where it was, moving as it moved.
    pub(crate) fn rubble_big(&mut self, id: u32) {
        let _t = Tdbg::new("end_rubble");
        let Some(bi) = self.body_index(id) else { return };
        self.bodies[bi].thaw();
        let b = &self.bodies[bi];
        let (vol, mat) = (b.volume(), b.main_mat());
        let solid: Vec<usize> = (0..b.gm.len()).filter(|&k| b.gm[k] != 0).collect();
        let n = ((vol / 3.0).powf(0.4).clamp(1.0, BIG_LUMPS) as usize).min(solid.len().max(1));
        let mut at = Vec::new();
        for i in 0..n {
            let Some(&k) = solid.get((2 * i + 1) * solid.len() / (2 * n)) else { continue };
            let (x, y, z) = b.cell_of(k);
            let p = b.to_world(v3(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * b.vs());
            at.push((p, b.v + b.wv.cross(p - b.pos)));
        }
        let (pos, rad) = (b.pos, b.rad);
        self.remove_body(id);
        self.wake_near(pos, rad + 0.2);
        self.gov.pools[crate::governor::pool::BODIES].dropped += 1;
        let all = self.rubble_made(vol);
        let mat = crate::rubble::rubble_of(mat);
        for &(p, v) in &at {
            self.fx.dust(p, crate::fx::mat_rgb(mat), 6, (rad / n as f32).max(1.0), 0.8);
            self.add_lump(Lump { p, v, vol: all / at.len() as f32, mat, hops: 0, age: 0.0, seed: 0, clear: 0.0 });
        }
    }

    /// What has not ended as it should: a line for each (`unfinished` in headless scripts, F3).
    pub fn unfinished(&self) -> Vec<String> {
        let om = self.world_origin();
        let mut out = self.detail_left();
        for i in 0..self.bodies.len() {
            let b = &self.bodies[i];
            let p = b.pos + om;
            let what = if b.sleep && b.still > 0.5 && !self.has_support(i) {
                "hangs"
            } else if b.sleep && b.scale > 1 && b.still > 0.5 && !b.seated {
                "is not seated"
            } else if !b.sleep && b.landed > 2.0 * ENDS[PIECE].secs + 1.0 {
                "does not come to rest"
            } else {
                continue;
            };
            out.push(format!("piece #{} scale {} at {:.1} {:.1} {:.1} {what}", b.id, b.scale, p.x, p.y, p.z));
        }
        for l in self.rubble.lumps.iter().filter(|l| l.age > ENDS[LUMP].secs) {
            out.push(format!("lump at {:.1} {:.1} {:.1} still falls after {:.0} s", l.p.x, l.p.y, l.p.z, l.age));
        }
        let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) else { return out };
        for h in t.heaps() {
            if h.more > h.vol * 0.02 && self.now - h.at > ENDS[HEAP].secs && self.now - h.fed > 2.0 {
                out.push(format!("mound {} at {:.1} {:.1} {:.1} still waits for its shape, fed {:.1} s ago, shaped {:.1} s ago", h.id, h.x, h.y, h.z, self.now - h.fed, self.now - h.at));
            }
            let n = Game::overhang(&self.world, &t, &h);
            // (of 144: a point or two is a crack in the ground)
            // (one just shaped is looked at within half a second and drawn in)
            if n > 2 && self.now - h.at > 1.0 {
                out.push(format!("mound {} at {:.1} {:.1} {:.1} r {:.1} sticks out over nothing at {n} points, {:.1} s after it was shaped", h.id, h.x, h.y, h.z, h.r, self.now - h.at));
            }
        }
        out
    }
}
