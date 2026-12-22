//! NPC routines (ENGINE-SPEC `[density]`, batch 14 step 8, first cut): the big world's residents live on schedules.
//! Every house and apartment building is home to a few residents, every shop, bank, office and skyscraper a
//! workplace; each resident has a `ROUTINES` row (a day of activities by hour). Where someone is is a closed-form
//! function of the day clock (`weather.now.hour`, `Weather::day_min`): at home or at work they are inside (not drawn); commuting they
//! walk the streets between the two doors (along x, then z); strolling they walk a loop round their home block. So
//! nothing is stepped per person: the far world costs nothing, hidden areas are always exactly up to date, and only
//! people outdoors near the player are placed each tick (`crowd`) for the renderer. A blast kills those in its reach
//! and sends the rest near it running away for a while (alarms override schedules).
//! Not yet: promoting near people to full `character.rs` people, sidewalk/lane graphs, traffic, night lights in
//! windows.
use crate::game::Game;
use crate::math::{v3, V3};
use crate::world::hash;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Home,
    Work,
    /// Walk from home to work (or back, `Commute` after `Work`).
    Commute,
    /// Walk a loop round the home block.
    Stroll,
}

#[derive(Clone, Copy, Debug)]
pub struct Routine {
    pub name: &'static str,
    /// From each hour on, what they do (the first entry from 0 h; in order).
    pub day: [(f32, Act); 6],
    /// Strolling speed (m/s at the playing day length; commutes take their whole window), shirt and trousers colours (sRGB).
    pub speed: f32,
    pub shirt: u32,
    pub legs: u32,
    /// Share of residents with this routine.
    pub share: f32,
}

pub static ROUTINES: [Routine; 3] = [
    Routine { name: "Office worker", day: [(0.0, Act::Home), (7.4, Act::Commute), (8.4, Act::Work), (17.0, Act::Commute), (18.0, Act::Stroll), (19.5, Act::Home)], speed: 1.4, shirt: 0x3a5a8c, legs: 0x2a2a30, share: 0.55 },
    Routine { name: "Shopkeeper", day: [(0.0, Act::Home), (8.0, Act::Commute), (8.8, Act::Work), (19.0, Act::Commute), (19.8, Act::Home), (24.0, Act::Home)], speed: 1.3, shirt: 0x8c3a2a, legs: 0x3a3228, share: 0.25 },
    Routine { name: "Retiree", day: [(0.0, Act::Home), (9.5, Act::Stroll), (12.0, Act::Home), (15.0, Act::Stroll), (17.5, Act::Home), (24.0, Act::Home)], speed: 1.0, shirt: 0x6a7a5a, legs: 0x4a4a4a, share: 0.2 },
];

/// Residents per home building (a house; apartment buildings take this times their floors / 4).
pub const PER_HOME: u32 = 2;
/// People outdoors within this range (m) of the player are placed each tick.
pub const CROWD_R: f32 = 260.0;
/// The stroll loop's half side (m) round home, and how far (m) work may be from home.
pub const STROLL_M: f32 = 35.0;
pub const WORK_M: f32 = 300.0;
/// Panic: radius (m, beyond the blast) people run from a blast, for how long (s), how fast (m/s).
pub const PANIC_R: f32 = 60.0;
pub const PANIC_S: f32 = 20.0;
pub const PANIC_V: f32 = 5.5;

#[derive(Clone, Copy, Debug)]
pub struct Resident {
    pub routine: u8,
    /// Doors (ground point in front of the building, global metres, y unused).
    pub home: V3,
    pub work: V3,
    /// A blast ended them (gone from the routine).
    pub dead: bool,
    /// Running from a blast: from where, and until when (s of `Game::now`); where they were when it started.
    pub flee: Option<(V3, f32, V3, f32)>,
}

/// Walking phase (rad) per metre walked and run: two steps a turn, as long as the drawn legs reach (`people.rs`).
pub const STRIDE_WALK: f32 = 4.3;
pub const STRIDE_RUN: f32 = 2.5;

/// One person drawn this tick: where (on the ground), facing (rad), walking phase (rad), routine row, which resident
/// (their looks), running.
#[derive(Clone, Copy, Debug, Default)]
pub struct Walker {
    pub pos: V3,
    pub yaw: f32,
    pub phase: f32,
    pub routine: u8,
    pub who: u32,
    pub run: bool,
}

#[derive(Default)]
pub struct People {
    pub residents: Vec<Resident>,
    pub crowd: Vec<Walker>,
    pub made: bool,
}

/// What resident `r` is doing at hour `h` and how far into it (0..1, by the activity's span).
fn act_at(rt: &Routine, h: f32) -> (Act, usize, f32) {
    let mut i = 0;
    while i + 1 < rt.day.len() && rt.day[i + 1].0 <= h {
        i += 1;
    }
    let t0 = rt.day[i].0;
    let t1 = if i + 1 < rt.day.len() { rt.day[i + 1].0 } else { 24.0 };
    (rt.day[i].1, i, ((h - t0) / (t1 - t0).max(1e-3)).clamp(0.0, 1.0))
}

/// Where along the street path from `a` to `b` (x first, then z) a walker is after `d` metres, and their heading.
fn along(a: V3, b: V3, d: f32) -> (V3, f32) {
    let lx = (b.x - a.x).abs();
    let lz = (b.z - a.z).abs();
    if d < lx {
        let s = (b.x - a.x).signum();
        (v3(a.x + s * d, 0.0, a.z), if s > 0.0 { -std::f32::consts::FRAC_PI_2 } else { std::f32::consts::FRAC_PI_2 })
    } else {
        let e = (d - lx).min(lz);
        let s = (b.z - a.z).signum();
        (v3(b.x, 0.0, a.z + s * e), if s > 0.0 { std::f32::consts::PI } else { 0.0 })
    }
}

/// Where resident `r` is outdoors at hour `h` (None: inside), with heading and how far they have walked (m).
pub fn outdoors(r: &Resident, h: f32) -> Option<(V3, f32, f32)> {
    let rt = &ROUTINES[r.routine as usize];
    let (act, i, k) = act_at(rt, h);
    match act {
        Act::Home | Act::Work => None,
        Act::Commute => {
            // to work after home, home after work
            let to_work = i == 0 || rt.day[i - 1].1 != Act::Work;
            let (a, b) = if to_work { (r.home, r.work) } else { (r.work, r.home) };
            let len = (b.x - a.x).abs() + (b.z - a.z).abs();
            if len < 1.0 {
                return None;
            }
            // game hours are compressed (a day in `DAY_MIN` minutes), so a walk takes its whole window: each leaves
            // at their own moment in the first third and arrives by the end
            let start = 0.33 * hash(a.x as i32, b.z as i32, r.routine as i32);
            let k = ((k - start) / (1.0 - start)).clamp(0.0, 1.0);
            if k <= 0.0 || k >= 1.0 {
                return None;
            }
            let d = k * len;
            let (p, yaw) = along(a, b, d);
            Some((p, yaw, d))
        }
        Act::Stroll => {
            let span_h = rt.day.get(i + 1).map_or(24.0, |d| d.0) - rt.day[i].0;
            // (at the playing day length's pace: real seconds per game hour)
            let d = k * span_h * (crate::weather::DAY_MIN * 60.0 / 24.0) * rt.speed;
            let side = STROLL_M * 2.0;
            let u = d % (side * 4.0);
            let c = r.home;
            let (p, yaw) = match (u / side) as i32 {
                0 => (v3(c.x - STROLL_M + u, 0.0, c.z - STROLL_M), -std::f32::consts::FRAC_PI_2),
                1 => (v3(c.x + STROLL_M, 0.0, c.z - STROLL_M + (u - side)), std::f32::consts::PI),
                2 => (v3(c.x + STROLL_M - (u - 2.0 * side), 0.0, c.z + STROLL_M), std::f32::consts::FRAC_PI_2),
                _ => (v3(c.x - STROLL_M, 0.0, c.z + STROLL_M - (u - 3.0 * side)), 0.0),
            };
            Some((p, yaw, d))
        }
    }
}

impl Game {
    /// Give every home its residents and each a workplace near it (seeded: the same map gives the same people).
    pub(crate) fn make_residents(&mut self) {
        let Some(os) = self.outskirts.as_ref() else { return };
        let all = os.store.terrain.structures.all();
        let vs = crate::world::VS;
        let door = |s: &crate::structures::Structure| v3((s.lo[0] + s.hi[0]) as f32 * 0.5 * vs, 0.0, s.lo[2] as f32 * vs - 1.5);
        let works: Vec<V3> = all.iter().filter(|s| matches!(s.kind, "shop" | "bank" | "office" | "skyscraper")).map(|s| door(s)).collect();
        let mut out = Vec::new();
        for (si, s) in all.iter().enumerate() {
            let n = match s.kind {
                "house" => PER_HOME,
                "apartment tower" | "apartment block" => PER_HOME * (((s.hi[1] - s.lo[1]) as f32 * vs / 3.0 / 4.0).ceil() as u32).clamp(1, 12),
                _ => 0,
            };
            let home = door(s);
            for j in 0..n {
                let hsh = |k: i32| hash(si as i32, j as i32, k);
                let mut acc = 0.0;
                let pick = hsh(1);
                let routine = ROUTINES.iter().position(|r| {
                    acc += r.share;
                    pick < acc
                }).unwrap_or(0) as u8;
                // a workplace within reach (the best of a few tried), else somewhere out of town 150–250 m away
                let a = hsh(20) * std::f32::consts::TAU;
                let mut work = home + v3(a.cos(), 0.0, a.sin()) * (150.0 + 100.0 * hsh(21));
                if !works.is_empty() {
                    let mut best = f32::MAX;
                    for k in 0..6 {
                        let w = works[(hsh(10 + k) * works.len() as f32) as usize % works.len()];
                        let d = w.dist(home);
                        if d < WORK_M && d < best {
                            best = d;
                            work = w;
                        }
                    }
                }
                out.push(Resident { routine, home, work, dead: false, flee: None });
            }
        }
        self.people.residents = out;
        self.people.made = true;
    }

    /// Place the people outdoors near the player for this tick (schedule maths only; nobody is stepped).
    pub(crate) fn update_people(&mut self, dt: f32) {
        if self.outskirts.is_none() {
            return;
        }
        if !self.people.made {
            self.make_residents();
        }
        let _ = dt;
        let h = self.weather.now.hour;
        let me = self.pl.p;
        let now = self.now;
        let Some(os) = self.outskirts.as_ref() else { return };
        let t = &os.store.terrain;
        let mut crowd = std::mem::take(&mut self.people.crowd);
        crowd.clear();
        for (who, r) in self.people.residents.iter_mut().enumerate() {
            let who = who as u32;
            if r.dead {
                continue;
            }
            // running from a blast: straight away from it, then back to the schedule
            if let Some((from, until, start, t0)) = r.flee {
                if now < until {
                    let d = (start - from).norm_xz();
                    let p = start + d * (PANIC_V * (now - t0));
                    if v3(p.x - me.x, 0.0, p.z - me.z).len() < CROWD_R {
                        crowd.push(Walker { pos: v3(p.x, t.height(p.x, p.z), p.z), yaw: (-d.x).atan2(-d.z), phase: (now - t0) * PANIC_V * STRIDE_RUN, routine: r.routine, who, run: true });
                    }
                    continue;
                }
                r.flee = None;
            }
            // quick reject: someone whose home and work are both far cannot be near
            let reach = CROWD_R + STROLL_M * 1.5;
            let far = |p: V3| v3(p.x - me.x, 0.0, p.z - me.z).len() > reach + WORK_M;
            if far(r.home) && far(r.work) {
                continue;
            }
            let Some((p, yaw, d)) = outdoors(r, h) else { continue };
            if v3(p.x - me.x, 0.0, p.z - me.z).len() > CROWD_R {
                continue;
            }
            crowd.push(Walker { pos: v3(p.x, t.height(p.x, p.z), p.z), yaw, phase: d * STRIDE_WALK, routine: r.routine, who, run: false });
        }
        self.people.crowd = crowd;
    }

    /// Where residents are right now (outdoors or not), for blasts: (index, ground point).
    fn resident_pos(&self, r: &Resident) -> V3 {
        if let Some((from, until, start, t0)) = r.flee {
            if self.now < until {
                return start + (start - from).norm_xz() * (PANIC_V * (self.now - t0));
            }
        }
        match outdoors(r, self.weather.now.hour) {
            Some((p, ..)) => p,
            None => match act_at(&ROUTINES[r.routine as usize], self.weather.now.hour).0 {
                Act::Work => r.work,
                _ => r.home,
            },
        }
    }

    /// A blast at `p` of radius `r`: residents outdoors in reach die, the rest near it run (inside or out: an alarm).
    pub fn blast_people(&mut self, p: V3, r: f32) {
        if self.people.residents.is_empty() {
            return;
        }
        let now = self.now;
        let (kill, panic) = (r * 2.0 + 1.0, r * 2.0 + PANIC_R);
        for i in 0..self.people.residents.len() {
            let res = self.people.residents[i];
            if res.dead {
                continue;
            }
            let q = self.resident_pos(&res);
            let d = v3(q.x - p.x, 0.0, q.z - p.z).len();
            let outside = res.flee.is_some() || outdoors(&res, self.weather.now.hour).is_some();
            if d < kill && outside {
                self.people.residents[i].dead = true;
            } else if d < panic {
                self.people.residents[i].flee = Some((p, now + PANIC_S, q, now));
            }
        }
    }
}

trait NormXz {
    fn norm_xz(self) -> V3;
}
impl NormXz for V3 {
    fn norm_xz(self) -> V3 {
        let l = self.x.hypot(self.z);
        if l < 1e-4 {
            v3(1.0, 0.0, 0.0)
        } else {
            v3(self.x / l, 0.0, self.z / l)
        }
    }
}
