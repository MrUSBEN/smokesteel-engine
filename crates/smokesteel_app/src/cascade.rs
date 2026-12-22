//! Water pouring into craters (`terrain::Pool`): one sheet a crater, running from the lake over the crater's lip, down
//! whatever ground is there and out over the water already in it. Worked out from the lip line and the ground alone, so
//! it looks the same from any distance and costs the simulation nothing. Drawn by `vs_fall` / `fs_fall`, like the falls
//! off roofs (`cols::falls_mesh`, where the vertex data is described).

use crate::mesh::{MeshData, Vertex};
use smokesteel_core::pool::par_each;
use smokesteel_core::terrain::{Pool, Terrain, LIPS};
use std::collections::HashMap;

const G: f32 = 9.81;
/// Ground heights kept from the lip inward, by share of the way to the middle.
const RINGS: usize = 72;
/// Rows of the sheet down the crater's side.
const ROWS: usize = 56;
/// Widest a column of the sheet is at the lip (m), and most columns round one crater.
const WIDE: f32 = 1.5;
const COLS_MAX: usize = 640;
/// Fastest the water gets on the ground (m/s): it breaks up and drags.
const V_MAX: f32 = 11.0;

/// The ground inside one crater in rings, kept until a new crater appears.
struct Ground {
    ver: usize,
    n: usize,
    lip: Vec<(f32, f32)>,
    h: Vec<f32>,
}

#[derive(Default)]
pub struct Cascades {
    ground: HashMap<[u32; 3], Ground>,
}

/// Share of the way from lip to middle of ring `i`: close together at the lip, where the ground is steepest.
fn ring(i: f32) -> f32 {
    (i / (RINGS - 1) as f32).powf(1.5)
}

fn key(p: &Pool) -> [u32; 3] {
    [p.x.to_bits(), p.z.to_bits(), p.r.to_bits()]
}

/// Is water still coming in over some of the lip?
pub fn runs(t: &Terrain, p: &Pool) -> bool {
    p.feed > 0.0 && p.level < t.d.water_y - 0.05
}

impl Cascades {
    pub fn build(&mut self, t: &Terrain, pools: &[Pool]) -> MeshData {
        let ver = t.pool_version();
        let mut m = MeshData::default();
        let live: Vec<&Pool> = pools.iter().filter(|p| runs(t, p)).collect();
        self.ground.retain(|k, _| live.iter().any(|p| key(p) == *k));
        for p in live {
            let g = self.ground.entry(key(p)).or_insert(Ground { ver: 0, n: 0, lip: Vec::new(), h: Vec::new() });
            if g.ver != ver {
                g.ver = ver;
                g.n = ((p.r * std::f32::consts::TAU / WIDE) as usize).clamp(48, COLS_MAX);
                let n = g.n;
                g.lip = (0..n)
                    .map(|k| {
                        let (s, c) = dir(k, n);
                        p.lip_at(c, s)
                    })
                    .collect();
                let mut rows: Vec<Vec<f32>> = vec![Vec::new(); n];
                let lip = &g.lip;
                par_each(&mut rows, |k, o| {
                    let (s, c) = dir(k, n);
                    *o = (0..RINGS)
                        .map(|i| {
                            let d = lip[k].0 * (1.0 - ring(i as f32));
                            t.height(p.x + c * d, p.z + s * d)
                        })
                        .collect();
                });
                g.h = rows.concat();
            }
            sheet(t, pools, p, g, &mut m);
        }
        m
    }
}

fn dir(k: usize, n: usize) -> (f32, f32) {
    (k as f32 / n as f32 * std::f32::consts::TAU).sin_cos()
}

fn sheet(t: &Terrain, pools: &[Pool], p: &Pool, g: &Ground, m: &mut MeshData) {
    let wy = t.d.water_y;
    let n = g.n;
    // water standing over the lip (m), by direction: the lake's, or a higher neighbour crater's
    let mut head: Vec<f32> = (0..n)
        .map(|k| {
            let (s, c) = dir(k, n);
            let (d, h) = g.lip[k];
            let at = |f: f32| (p.x + c * d * f, p.z + s * d * f);
            let q = at(1.06);
            let src = match Pool::over(pools, q.0, q.1) {
                Some(o) if o.wet() => o.level,
                Some(_) => f32::MIN,
                None if t.natural_lake(q.0, q.1) => wy,
                None => f32::MIN,
            };
            (src - h.max(p.level)).max(0.0)
        })
        .collect();
    for _ in 0..3 {
        let w = head.clone();
        for k in 0..n {
            head[k] = w[k] * 0.5 + (w[(k + n - 1) % n] + w[(k + 1) % n]) * 0.25;
        }
    }
    let base = m.verts.len() as u32;
    let row = ROWS + 3;
    let mut any = false;
    for k in 0..=n {
        let k = k % n;
        let (s, c) = dir(k, n);
        let (lip, lh) = g.lip[k];
        let hd = head[k];
        any |= hd > 0.02;
        // a weir: depth and speed at the edge follow from the head
        let v0 = (G * hd.max(0.05) * 0.67).sqrt();
        let q = v0 * hd * 0.67;
        let top = (lh.max(p.level) + hd).max(p.level);
        let on = (hd / 0.12).clamp(0.0, 1.0);
        let p0 = [p.x + c * lip, p.z + s * lip];
        let mut put = |d: f32, y: f32, t: f32, cover: f32, white: f32| {
            m.verts.push(Vertex { pos: [p.x + c * d, y, p.z + s * d], nrm: [p0[0], t, p0[1]], col: [-c, -s, 0.0, white], surf: cover * on });
        };
        // back on the lake it comes from: the surface draws down toward the edge
        put(lip + 1.5 + hd * 2.5, top + 0.02, -(1.5 + hd * 2.5) / v0 * 1.6, 0.0, 0.0);
        put(lip + 0.4 + hd * 0.8, top + 0.01, -(0.4 + hd * 0.8) / v0 * 1.2, 0.12, 0.0);
        // where it meets the water in the crater, and how far it runs out over that
        let foot = p.r_at(p.level).min(lip * 0.98);
        let run = (2.0 + 3.0 * q.sqrt()).min(foot * 0.6);
        let end = (foot - run).max(0.0);
        let ground = |d: f32| {
            let f = ((1.0 - d / lip).clamp(0.0, 1.0)).powf(1.0 / 1.5) * (RINGS - 1) as f32;
            let (i, a) = ((f as usize).min(RINGS - 2), f.fract());
            let r = &g.h[k * RINGS..(k + 1) * RINGS];
            r[i] + (r[i + 1] - r[i]) * a
        };
        let (mut d, mut y, mut v, mut vy, mut time) = (lip, top - hd * 0.3, v0, 0.0f32, 0.0f32);
        put(d, y, 0.0, 0.8, 0.08);
        for i in 1..=ROWS {
            let to = lip - (lip - end) * (i as f32 / ROWS as f32).powf(1.35);
            let ds = (d - to).max(1e-3);
            // small steps: it leaves ledges and lands again
            let steps = (ds / 0.6).ceil().clamp(1.0, 6.0);
            let mut air = 0.0f32;
            for _ in 0..steps as usize {
                let (dd, dt) = (ds / steps, ds / steps / v.max(0.3));
                d -= dd;
                vy -= G * dt;
                y += vy * dt;
                time += dt;
                let thick = (q / v.max(0.5)).clamp(0.05, 1.5);
                let floor = ground(d) + thick * 0.8 + 0.06 + ds * 0.04;
                if y <= floor.max(p.level) {
                    let was = y - vy * dt;
                    let slope = ((floor.max(p.level) - was) / dd).clamp(-6.0, 0.6);
                    y = floor.max(p.level + 0.14);
                    // along the ground: falling adds speed, the bed takes it
                    let sp = (v * v + vy * vy).sqrt();
                    let sp = (sp + (-slope * G / (1.0 + slope * slope).sqrt() - sp * sp * 0.075) * dt).clamp(1.0, V_MAX);
                    v = sp / (1.0 + slope * slope).sqrt();
                    vy = slope * v;
                } else {
                    air += 1.0 / steps;
                }
            }
            let fell = (top - y).max(0.0);
            let out = ((foot - d) / run.max(0.1)).clamp(0.0, 1.0);
            // (its own body near the lip, then torn; over the crater's water only the churn is left)
            let cover = (0.5 + q.sqrt() * 0.55).min(1.15) * (1.0 - 0.25 * (fell / 30.0).min(1.0)) * (1.0 - out).powf(0.7) * (d / (lip * 0.2)).min(1.0);
            let white = (0.12 + fell / (2.5 + hd * 2.0) + air * 0.3).min(1.0);
            put(d, y, time, cover, white);
        }
    }
    if !any {
        m.verts.truncate(base as usize);
        return;
    }
    for k in 0..n {
        if head[k] < 0.01 && head[(k + 1) % n] < 0.01 {
            continue;
        }
        for i in 0..row - 1 {
            let a = base + (k * row + i) as u32;
            let b = a + row as u32;
            m.idx.extend_from_slice(&[a, b, b + 1, a, b + 1, a + 1]);
        }
    }
}

/// The craters for the water shader (`fluid.wgsl` `FluidU`): middle, radius, floor; rise of the bowl, level; the lips.
pub fn rows(pools: &[Pool]) -> Vec<[f32; 4]> {
    use smokesteel_core::terrain::MAX_POOLS;
    let mut v = vec![[0.0f32; 4]; ROWS_N];
    for (i, p) in pools.iter().take(MAX_POOLS).enumerate() {
        v[i] = [p.x, p.z, p.r, p.floor];
        v[MAX_POOLS + i] = [p.top - p.floor, p.level, 0.0, 0.0];
        for k in 0..LIPS {
            v[MAX_POOLS * 2 + i * LIPS / 4 + k / 4][k % 4] = p.lip[k].0;
        }
    }
    v
}

/// How many rows `rows` makes.
pub const ROWS_N: usize = smokesteel_core::terrain::MAX_POOLS * (2 + LIPS / 4);
