//! Big pieces' 25 cm block paths (`blocks.rs`) against the exact per-cell answers.

use smokesteel_core::blocks::{components, fracture_grid, still_one, summarise, BK};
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
    let n = g.iter().filter(|&&m| m != 0).count();
    let mut rng = Rng::new(3);
    let seeds: Vec<[f32; 3]> = (0..6)
        .map(|_| loop {
            let k = (rng.f() * g.len() as f32) as usize % g.len();
            if g[k] != 0 {
                let k = k as i32;
                break [(k % w) as f32, (k / (w * d)) as f32, ((k / w) % d) as f32];
            }
        })
        .collect();
    let (part, np) = fracture_grid(&g, w, h, d, &seeds, 6.0);
    assert!(np >= 4, "breaks into several: {np}");
    for (k, &p) in part.iter().enumerate() {
        assert_eq!(p == u32::MAX, g[k] == 0, "a part for every solid cell, none for air");
        assert!(p == u32::MAX || (p as usize) < np);
    }
    let mut size = vec![0usize; np];
    for &p in part.iter().filter(|&&p| p != u32::MAX) {
        size[p as usize] += 1;
    }
    assert_eq!(size.iter().sum::<usize>(), n);
    assert!(size.iter().all(|&s| s >= 3), "no crumbs: {size:?}");
    // the cracks are ragged: some 25 cm block holds cells of two parts
    let mut owner = std::collections::HashMap::new();
    for (k, &p) in part.iter().enumerate() {
        if p != u32::MAX {
            let k = k as i32;
            owner.entry(((k % w) / BK, (k / (w * d)) / BK, ((k / w) % d) / BK)).or_insert_with(std::collections::HashSet::new).insert(p);
        }
    }
    assert!(owner.values().any(|s| s.len() > 1), "a crack runs through a block, not only along block faces");
}

#[test]
fn a_small_carve_is_shown_one_piece_locally_and_a_cut_through_is_not() {
    let (w, h, d) = (60, 50, 50);
    let mut g = vec![1u8; (w * h * d) as usize];
    let at = |x: i32, y: i32, z: i32| (x + w * (z + d * y)) as usize;
    let n18: Vec<(i32, i32, i32)> = {
        let mut v = vec![(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
        for a in -1..=1i32 {
            for b in -1..=1i32 {
                for c in -1..=1i32 {
                    if a.abs() + b.abs() + c.abs() == 2 {
                        v.push((a, b, c));
                    }
                }
            }
        }
        v
    };
    let before = summarise(&g, w, h, d).blocks;
    let metal = |_m: u8| false;
    // a notch in the middle of a face
    for y in 20..26 {
        for z in 0..4 {
            for x in 20..30 {
                g[at(x, y, z)] = 0;
            }
        }
    }
    assert!(still_one(&g, w, h, d, &before, &metal, &n18));
    assert_eq!(components(&g, w, h, d, &metal, &n18).len(), 1);
    // a cut right through
    let mut g2 = vec![1u8; (w * h * d) as usize];
    for y in 0..h {
        for z in 0..d {
            g2[at(31, y, z)] = 0;
        }
    }
    assert!(!still_one(&g2, w, h, d, &before, &metal, &n18));
    assert_eq!(components(&g2, w, h, d, &metal, &n18).len(), 2);
}

#[test]
fn cold_cells_come_back_exactly_and_read_one_by_one() {
    use smokesteel_core::blocks::Cold;
    let (w, h, d) = (37, 41, 23);
    let gm = shape(w, h, d);
    let mut rng = Rng::new(9);
    // shade noisy (raw blocks), crack in a few values (palette), burn mostly zero (uniform)
    let gs: Vec<u8> = gm.iter().map(|&m| if m != 0 { (rng.f() * 255.0) as u8 } else { 0 }).collect();
    let gc: Vec<u8> = gm.iter().map(|&m| if m != 0 && rng.f() < 0.3 { (rng.f() * 3.0) as u8 + 1 } else { 0 }).collect();
    let gb: Vec<u8> = (0..gm.len()).map(|k| if k % 997 == 0 { 7 } else { 0 }).collect();
    let c = Cold::pack([&gm, &gs, &gc, &gb], w, h, d);
    let [a, b, cc, dd] = c.unpack(w, h, d);
    assert!(a == gm && b == gs && cc == gc && dd == gb, "round trip is exact");
    for y in 0..h {
        for z in 0..d {
            for x in 0..w {
                let k = (x + w * (z + d * y)) as usize;
                assert_eq!(c.get(0, x, y, z, w, h, d), gm[k]);
                assert_eq!(c.get(1, x, y, z, w, h, d), gs[k]);
                assert_eq!(c.get(2, x, y, z, w, h, d), gc[k]);
                assert_eq!(c.get(3, x, y, z, w, h, d), gb[k]);
            }
        }
    }
    // a plain solid piece (one material, quiet shade) packs far below its 4 bytes a cell
    let n = (60 * 60 * 60) as usize;
    let (pm, ps, z0) = (vec![3u8; n], (0..n).map(|k| (k % 5) as u8).collect::<Vec<u8>>(), vec![0u8; n]);
    let c = Cold::pack([&pm, &ps, &z0, &z0], 60, 60, 60);
    assert!(c.bytes() * 4 < n * 4, "solid piece: {} bytes for {} cells (4 bytes a cell warm)", c.bytes(), n);
}
