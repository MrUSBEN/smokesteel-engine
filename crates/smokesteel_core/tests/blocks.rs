//! Big pieces' 25 cm block paths (`blocks.rs`) against the exact per-cell answers.

use smokesteel_core::blocks::{components, fracture, summarise, BK};
use smokesteel_core::bodies::Cell;
use smokesteel_core::math::Rng;
use smokesteel_core::world::VS;

/// A lumpy shape: a hollow tower with a bite out of it and a separate block beside it.
fn shape(w: i32, h: i32, d: i32) -> Vec<u8> {
    let mut g = vec![0u8; (w * h * d) as usize];
    for y in 0..h {
        for z in 0..d {
            for x in 0..w {
                let wall = x < 4 || z < 4 || x >= w - 9 - 4 || z >= d - 4;
                let tower = x < w - 9 && wall && !(y > 20 && y < 30 && x < 4 && z > 8 && z < 16);
                let lump = x >= w - 6 && y < 7 && z < 6;
                if tower || lump {
                    g[(x + w * (z + d * y)) as usize] = if (x + y + z) % 7 == 0 { 3 } else { 2 };
                }
            }
        }
    }
    g
}

#[test]
fn block_summary_matches_the_cells() {
    let (w, h, d) = (37, 41, 23);
    let g = shape(w, h, d);
    let s = summarise(&g, w, h, d);
    let (mut n, mut c) = (0usize, [0f64; 3]);
    for y in 0..h {
        for z in 0..d {
            for x in 0..w {
                if g[(x + w * (z + d * y)) as usize] != 0 {
                    n += 1;
                    c[0] += (x as f64 + 0.5) * VS as f64;
                    c[1] += (y as f64 + 0.5) * VS as f64;
                    c[2] += (z as f64 + 0.5) * VS as f64;
                }
            }
        }
    }
    assert_eq!(s.n, n);
    let cn = s.centre();
    for (a, v) in [cn.x, cn.y, cn.z].into_iter().enumerate() {
        assert!((v as f64 - c[a] / n as f64).abs() < 1e-4, "centre axis {a}");
    }
    // second moments against a direct sum
    let mut m = [0f64; 3];
    for y in 0..h {
        for z in 0..d {
            for x in 0..w {
                if g[(x + w * (z + d * y)) as usize] != 0 {
                    let p = [(x as f64 + 0.5) * VS as f64 - cn.x as f64, (y as f64 + 0.5) * VS as f64 - cn.y as f64, (z as f64 + 0.5) * VS as f64 - cn.z as f64];
                    for a in 0..3 {
                        m[a] += p[a] * p[a];
                    }
                }
            }
        }
    }
    let mo = s.moments();
    for a in 0..3 {
        assert!((mo[a] as f64 - m[a]).abs() < m[a] * 1e-3 + 1e-6, "moment {a}: {} vs {}", mo[a], m[a]);
    }
    let fill: usize = s.blocks.fill.iter().map(|&f| f as usize).sum();
    assert_eq!(fill, n, "every cell in a block");
    assert_eq!(s.blocks.nx, (w + BK - 1) / BK);
}

/// Plain face flood (no metal) for comparison.
fn flood(g: &[u8], w: i32, h: i32, d: i32) -> Vec<Vec<usize>> {
    let mut seen = vec![false; g.len()];
    let mut out = Vec::new();
    for s in 0..g.len() {
        if g[s] == 0 || seen[s] {
            continue;
        }
        seen[s] = true;
        let mut st = vec![s];
        let mut c = Vec::new();
        while let Some(k) = st.pop() {
            c.push(k);
            let (x, y, z) = (k as i32 % w, k as i32 / (w * d), (k as i32 / w) % d);
            for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (a, b, e) = (x + dx, y + dy, z + dz);
                if a < 0 || b < 0 || e < 0 || a >= w || b >= h || e >= d {
                    continue;
                }
                let j = (a + w * (e + d * b)) as usize;
                if g[j] != 0 && !seen[j] {
                    seen[j] = true;
                    st.push(j);
                }
            }
        }
        c.sort_unstable();
        out.push(c);
    }
    out.sort();
    out
}

#[test]
fn block_components_match_the_cell_flood() {
    let (w, h, d) = (37, 41, 23);
    let mut g = shape(w, h, d);
    // a kerf right through the tower's walls at one height: it falls apart in two above and below
    for z in 0..d {
        for x in 0..w - 9 {
            g[(x + w * (z + d * 17)) as usize] = 0;
        }
    }
    let mut got = components(&g, w, h, d, &|_| false, &[]);
    for c in &mut got {
        c.sort_unstable();
    }
    got.sort();
    let want = flood(&g, w, h, d);
    assert_eq!(got.len(), want.len(), "same number of parts");
    assert_eq!(got, want, "same parts");
    assert!(want.len() >= 3, "the kerf and the lump make parts: {}", want.len());
}

#[test]
fn block_fracture_keeps_every_cell_once() {
    let (w, h, d) = (37, 41, 23);
    let g = shape(w, h, d);
    let mut cells = Vec::new();
    for y in 0..h {
        for z in 0..d {
            for x in 0..w {
                let m = g[(x + w * (z + d * y)) as usize];
                if m != 0 {
                    cells.push(Cell { i: x, j: y, k: z, m, s: 0, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
                }
            }
        }
    }
    let n = cells.len();
    let mut rng = Rng::new(3);
    let seeds: Vec<[f32; 3]> = (0..6)
        .map(|_| {
            let c = &cells[(rng.f() * n as f32) as usize % n];
            [c.i as f32, c.j as f32, c.k as f32]
        })
        .collect();
    let parts = fracture(cells, &seeds, 6.0);
    assert!(parts.len() >= 4, "breaks into several: {}", parts.len());
    let mut all: Vec<(i32, i32, i32)> = parts.iter().flatten().map(|c| (c.i, c.j, c.k)).collect();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), n, "every cell exactly once");
    assert!(parts.iter().all(|p| p.len() >= 3), "no crumbs");
    // the cracks are ragged: some 25 cm block holds cells of two parts
    let mut owner = std::collections::HashMap::new();
    for (pi, p) in parts.iter().enumerate() {
        for c in p {
            owner.entry((c.i / BK, c.j / BK, c.k / BK)).or_insert_with(std::collections::HashSet::new).insert(pi);
        }
    }
    assert!(owner.values().any(|s| s.len() > 1), "a crack runs through a block, not only along block faces");
}
