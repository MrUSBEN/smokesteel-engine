//! Big-world checks (ENGINE-SPEC `[bigworld]`): terrain function, strata, sparse store, and the paged global world
//! every system runs on (WORLD-REWORK S1b: no active window).

use smokesteel_core::material::id::*;
use smokesteel_core::store::{Chunk, Store, SC};
use smokesteel_core::terrain::{Terrain, TerrainDesc};
use smokesteel_core::world::{idx, VS};

fn store() -> Store {
    Store::new(Terrain::new(TerrainDesc::outskirts()))
}

/// Top solid cell of a column (searching down from 60 m above the terrain).
fn top(w: &smokesteel_core::World, s: &Store, x: i32, z: i32) -> i32 {
    let h = s.terrain.height(x as f32 * VS, z as f32 * VS);
    let y0 = ((h + 60.0) / VS) as i32;
    (0..y0).rev().find(|&y| w.solid(x, y, z)).unwrap()
}

#[test]
fn terrain_is_continuous_and_layered() {
    let t = Terrain::new(TerrainDesc::outskirts());
    // no cliffs from noise alone: neighbouring 5 cm columns differ by little (quarry terraces excluded)
    let mut worst = 0.0f32;
    for i in 0..4000 {
        let (x, z) = (100.0 + i as f32 * 0.37, 300.0 + i as f32 * 0.21);
        worst = worst.max((t.height(x, z) - t.height(x + VS, z)).abs());
    }
    assert!(worst < 0.2, "steepest 5 cm step {worst} m");
    // grass on top, then soil, clay, rock going down (away from roads, river and quarry)
    let (x, z) = (300.0, 300.0);
    let c = t.column(x, z);
    let seq: Vec<u8> = [0.02, 0.5, 2.0, 8.0].iter().map(|&d| t.mat_below(&c, x, z, d)).collect();
    assert_eq!(seq, vec![GRASS, SOIL, CLAY, ROCK]);
    assert_eq!(t.mat_below(&c, x, z, -0.1), AIR);
}

#[test]
fn roads_river_and_quarry_show_up() {
    let t = Terrain::new(TerrainDesc::outskirts());
    let road = t.column(300.0, 890.0);
    assert_eq!(road.top, ASPHALT, "main road surface");
    // river bed under the water line somewhere along the channel
    let d = TerrainDesc::outskirts();
    let z = 1000.0;
    let rc = d.river_x + d.river_wiggle * (z / d.river_wave).sin() + 40.0 * (z / 97.0).sin();
    let bed = t.column(rc, z);
    assert!(bed.h < d.water_y, "river bed {} below water {}", bed.h, d.water_y);
    assert_eq!(bed.top, GRAVEL);
    // quarry floor exposes rock
    let q = t.column(1640.0, 1550.0);
    assert!(q.strip > 4.0);
    assert_eq!(t.mat_below(&q, 1640.0, 1550.0, 0.05), ROCK);
}

#[test]
fn store_is_sparse() {
    let s = store();
    // a 64 x 64 m patch, every chunk from 0 to 64 m up
    let (mut uniform, mut dense) = (0, 0);
    let n = (64.0 / (SC as f32 * VS)) as i32;
    for kz in 0..n {
        for kx in 0..n {
            for ky in 0..n {
                match s.generate((kx + 120, ky, kz + 120)) {
                    Chunk::Uniform(_) => uniform += 1,
                    Chunk::Dense(_) => dense += 1,
                }
            }
        }
    }
    let total = uniform + dense;
    println!("chunks {total}: uniform {uniform}, dense {dense}");
    assert!(dense * 10 < total, "only the surface band is dense ({dense}/{total})");
}

#[test]
fn the_world_reads_the_generator_and_pages_only_edits() {
    let s = store();
    let mut w = s.world_for();
    assert_eq!(w.mat.page_count(), 0, "nothing resident before anything changes");
    // every read matches the store, wherever it is
    for &(x, z) in &[(300.0f32, 300.0f32), (705.0, 912.0), (1640.0, 1550.0), (40.0, 1900.0)] {
        let (cx, cz) = ((x / VS) as i32, (z / VS) as i32);
        let h = (s.terrain.height(x, z) / VS) as i32;
        for y in [h - 30, h - 1, h, h + 1, h + 40] {
            assert_eq!(w.mat[idx(cx, y, cz)], s.cell(cx, y, cz), "cell ({cx}, {y}, {cz})");
        }
    }
    assert_eq!(w.mat.page_count(), 0, "reads never make pages");
    let (x, z) = ((300.0 / VS) as i32, (300.0 / VS) as i32);
    let y = top(&w, &s, x, z);
    w.set(x, y, z, 0);
    assert_eq!(w.mat.page_count(), 1, "one edit, one page");
    assert!(!w.solid(x, y, z));
    // a box read across pages and the generator agrees cell by cell
    let (lo, n) = ([x - 20, y - 20, z - 20], [40, 40, 40]);
    let mut b = vec![0u8; 64000];
    w.mat.read_box(lo, n, &mut b);
    for (i, &v) in b.iter().enumerate() {
        let i = i as i32;
        let (bx, bz, by) = (lo[0] + i % 40, lo[2] + (i / 40) % 40, lo[1] + i / 1600);
        assert_eq!(v, w.mat[idx(bx, by, bz)]);
    }
}

#[test]
fn edits_write_through_to_the_store_each_frame() {
    // the store holds what the world changed the moment it changed (material, burn, crack), so everything drawn from
    // the store sees it
    let mut s = store();
    let mut w = s.world_for();
    let (x, z) = ((712.0 / VS) as i32, (912.0 / VS) as i32);
    let y = top(&w, &s, x, z);
    w.set(x, y, z, 0);
    let i = idx(x + 1, y, z);
    w.burn[i] = 9;
    w.crack[i] = 3;
    w.mark_dirty(x + 1, y, z);
    let list = w.take_dirty();
    let mat = s.write_through(&w, &list);
    assert_eq!(mat.len(), 1, "one store chunk changed material");
    assert_eq!(s.cell(x, y, z), AIR);
    let k = Store::key_of(x + 1, y, z);
    let m = s.marks.get(&k).expect("marks stored");
    let li = ((x + 1).rem_euclid(SC) + SC * (z.rem_euclid(SC) + SC * y.rem_euclid(SC))) as usize;
    assert_eq!((m.burn[li], m.crack[li]), (9, 3));
    assert!(s.write_through(&w, &list).is_empty(), "nothing new: no change reported");
    // a world made from the store again has the edit and the marks
    let w2 = s.world_for();
    assert_eq!(w2.mat[idx(x, y, z)], AIR);
    assert_eq!((w2.burn[i], w2.crack[i]), (9, 3));
}

#[test]
fn restoring_terrain_drops_the_stored_copy() {
    let mut s = store();
    let mut w = s.world_for();
    let (x, z) = ((300.0 / VS) as i32, (300.0 / VS) as i32);
    let y = top(&w, &s, x, z) - 3;
    let m = w.mat[idx(x, y, z)];
    w.set(x, y, z, 0);
    w.mark_dirty(x, y, z);
    let l = w.take_dirty();
    s.write_through(&w, &l);
    assert!(!s.edited.is_empty());
    w.set(x, y, z, m);
    w.mark_dirty(x, y, z);
    let l = w.take_dirty();
    s.write_through(&w, &l);
    assert!(s.edited.is_empty(), "a chunk equal to the generated one is not stored");
}

#[test]
fn outskirts_starts_on_the_ground() {
    use smokesteel_core::Game;
    let t = std::time::Instant::now();
    let mut g = Game::new_outskirts(1);
    println!("outskirts start {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
    let p = g.pl.p;
    let h = g.outskirts.as_ref().unwrap().store.terrain.height(p.x, p.z);
    assert!((p.y - h).abs() < 0.3, "feet {} m, ground {h} m", p.y);
    let (x, y, z) = ((p.x / VS) as i32, (p.y / VS) as i32, (p.z / VS) as i32);
    assert!(g.world.solid(x, y - 1, z) && !g.world.solid(x, y, z), "standing on the surface");
    let mut st = smokesteel_core::Stability::new();
    let r = smokesteel_core::Region::around(&g.world, [x - 10, x + 10, z - 10, z + 10, y - 10, y]);
    assert!(st.run(&g.world, r).is_empty(), "terrain stands");
    g.start(true);
    for _ in 0..60 {
        g.step(1.0 / 60.0);
    }
    assert!(g.pl.ground, "player rests on the terrain");
    assert!((g.pl.p.y - p.y).abs() < 0.15, "did not fall through ({} → {})", p.y, g.pl.p.y);
    println!("pages resident: {}", g.world.mat.page_count());
}

#[test]
fn structures_are_placed_and_stand() {
    use smokesteel_core::stability::{Region, Stability};
    let t0 = std::time::Instant::now();
    let s = store();
    let list = &s.terrain.structures.list;
    let kinds = |k: &str| list.iter().filter(|x| x.kind == k).count();
    eprintln!("{} structures ({} houses, {} masts, {} silos, {} chimneys, {} halls) placed in {:?}", list.len(), kinds("house"), kinds("mast"), kinds("silo"), kinds("chimney"), kinds("hall"), t0.elapsed());
    assert!(kinds("house") >= 60, "villages too sparse");
    assert_eq!(kinds("mast") + kinds("silo") + kinds("chimney") + kinds("hall"), s.terrain.d.landmarks.len());
    // one of each kind holds itself up: a support check over all of it finds nothing loose
    let w = s.world_for();
    let mut seen = Vec::new();
    for st in list {
        if seen.contains(&st.kind) {
            continue;
        }
        seen.push(st.kind);
        let t = std::time::Instant::now();
        let r = Region::around(&w, [st.lo[0], st.hi[0] - 1, st.lo[2], st.hi[2] - 1, st.lo[1], st.hi[1] - 1]);
        let loose = Stability::new().run(&w, r);
        eprintln!("{}: support check {:?}", st.kind, t.elapsed());
        for c in &loose {
            let (x, y, z) = smokesteel_core::world::xyz(c[0]);
            eprintln!("  loose: {} cells of {} at ({x}, {y}, {z}), structure {:?}..{:?}", c.len(), w.mat[c[0]], st.lo, st.hi);
        }
        // (a tile or two where two roofs meet is nothing)
        let n: usize = loose.iter().map(|c| c.len()).sum();
        assert!(n <= 40, "{} has {} loose pieces, {n} cells", st.kind, loose.len());
    }
}

/// The nearest house at least `min` m (flat distance) from `p`: (lo, hi) in global cells.
fn house_from(g: &smokesteel_core::Game, p: smokesteel_core::V3, min: f32) -> ([i32; 3], [i32; 3]) {
    use smokesteel_core::v3;
    let os = g.outskirts.as_ref().unwrap();
    let d = |s: &smokesteel_core::structures::Structure| v3((s.lo[0] + s.hi[0]) as f32 * 0.5 * VS, 0.0, (s.lo[2] + s.hi[2]) as f32 * 0.5 * VS).dist(v3(p.x, 0.0, p.z));
    let s = os.store.terrain.structures.list.iter().filter(|s| s.kind == "house" && d(s) > min).min_by(|a, b| d(a).total_cmp(&d(b))).unwrap();
    (s.lo, s.hi)
}

fn count_in(g: &smokesteel_core::Game, lo: [i32; 3], hi: [i32; 3], f: impl Fn(u8) -> bool) -> usize {
    let n = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let mut b = vec![0u8; (n[0] * n[1] * n[2]) as usize];
    g.world.mat.read_box(lo, n, &mut b);
    b.iter().filter(|&&m| f(m)).count()
}

#[test]
fn a_rocket_far_away_blows_a_real_hole_in_a_house() {
    use smokesteel_core::rocket::Rocket;
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    let me = g.pl.p;
    let (lo, hi) = house_from(&g, me, 60.0);
    let (cx, cz) = ((lo[0] + hi[0]) as f32 * 0.5 * VS, (lo[2] + hi[2]) as f32 * 0.5 * VS);
    let c = v3(cx, g.outskirts.as_ref().unwrap().store.terrain.height(cx, cz) + 2.0, cz);
    let before = count_in(&g, lo, hi, |m| m != 0);
    let from = c + v3((hi[0] - lo[0]) as f32 * 0.5 * VS + 6.0, 0.5, 0.0);
    g.rockets.push(Rocket { kind: 0, p: from, v: (c - from).norm() * 150.0, age: 0.0, trail: 0.0 });
    for _ in 0..120 {
        g.step(1.0 / 60.0);
        if g.rockets.is_empty() {
            break;
        }
    }
    assert!(g.rockets.is_empty(), "rocket went off");
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    let after = count_in(&g, lo, hi, |m| m != 0);
    eprintln!("house {} m from the player: {before} solid cells before, {after} after, {} bodies", c.dist(me) as i32, g.bodies.len());
    assert!(before - after > 2000, "a real hole: {} cells gone", before - after);
}

#[test]
fn a_fire_far_from_the_player_is_resolved_with_a_plume() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(6);
    g.start(true);
    // a 2 x 1.5 x 2 m wood pile on open ground 150 m from the player (the old window reached 13 m)
    let (px, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.z / VS) as i32);
    let (x0, z0) = (px + 3000, pz - 20);
    let s = &g.outskirts.as_ref().unwrap().store;
    let y0 = top(&g.world, s, x0, z0) + 1;
    for y in y0..y0 + 30 {
        for z in z0..z0 + 40 {
            for x in x0..x0 + 40 {
                g.world.set(x, y, z, WOOD);
            }
        }
    }
    // set its open faces alight (its top and the bottom row of its sides): a fire inside the solid block would
    // choke on its own smoke
    for z in z0..z0 + 40 {
        for x in x0..x0 + 40 {
            let edge = x == x0 || z == z0 || x == x0 + 39 || z == z0 + 39;
            for y in [y0 + 29, y0] {
                if y == y0 + 29 || edge {
                    let k = idx(x, y, z);
                    g.fires.insert(k, 7.0);
                    g.heat.insert(k, 400.0);
                }
            }
        }
    }
    let (lo, hi) = ([x0, y0, z0], [x0 + 40, y0 + 30, z0 + 40]);
    let w0 = count_in(&g, lo, hi, |m| m == WOOD);
    let t = std::time::Instant::now();
    for s in 0..60 * 30 {
        g.step(1.0 / 60.0);
        if s % 60 == 0 && s < 600 {
            let c = smokesteel_core::v3((x0 + 20) as f32 * VS, (y0 + 31) as f32 * VS, (z0 + 20) as f32 * VS);
            println!("t {:>3}s  fires {:>5}  wood {:>5}  air {:.2}  intake {:.2}  T {:.0}  clouds {:?}", s / 60, g.fires.len(), count_in(&g, lo, hi, |m| m == WOOD), g.breathable(c), g.intake_air(c), g.air_temp(c), g.gas.boxes);
        }
    }
    let w1 = count_in(&g, lo, hi, |m| m == WOOD);
    println!("30 s of a fire 150 m away: {:.1} ms a step", t.elapsed().as_secs_f32() * 1000.0 / 1800.0);
    // far from the player (attention Far, S2a): the fire is finished, not simulated — charred black and out within
    // a few fire ticks, the pile still there, a stand-in plume smoking over it
    assert!(g.fires.is_empty(), "far fire resolved: {} still burning", g.fires.len());
    assert!(g.resolved.fires >= 1500, "its cells went through the resolve queue: {}", g.resolved.fires);
    assert!(w1 > w0 * 9 / 10, "resolved fire chars, it does not eat the pile: {w0} → {w1}");
    let k = idx(x0, y0 + 29, z0);
    assert_eq!(g.world.burn[k], 15, "burning top charred black");
    assert!(g.gas.boxes.is_empty(), "no far cloud on the grid: {:?}", g.gas.boxes);
    assert!(g.clouds().iter().any(|c| c.kind == 1), "smoke still shows as a plume cloud");
}

#[test]
fn a_cut_far_away_drops_what_it_held_and_settles() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(3);
    g.start(true);
    // a concrete post with a slab on it, 100 m from the player; cutting the post drops the slab
    let (px, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.z / VS) as i32);
    let (x0, z0) = (px - 2000, pz + 30);
    let s = &g.outskirts.as_ref().unwrap().store;
    let y0 = top(&g.world, s, x0 + 2, z0 + 2) + 1;
    for y in y0..y0 + 30 {
        for z in z0..z0 + 4 {
            for x in x0..x0 + 4 {
                g.world.set(x, y, z, CONCRETE);
            }
        }
    }
    for z in z0 - 8..z0 + 12 {
        for x in x0 - 8..x0 + 12 {
            g.world.set(x, y0 + 30, z, CONCRETE);
        }
    }
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    let n0 = g.bodies.len();
    assert_eq!(count_in(&g, [x0 - 8, y0 + 30, z0 - 8], [x0 + 12, y0 + 31, z0 + 12], |m| m == CONCRETE), 400, "slab stands on its post");
    for y in y0 + 10..y0 + 12 {
        for z in z0..z0 + 4 {
            for x in x0..x0 + 4 {
                g.world.clear_cell(idx(x, y, z));
            }
        }
    }
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    let left = count_in(&g, [x0 - 8, y0 + 30, z0 - 8], [x0 + 12, y0 + 31, z0 + 12], |m| m == CONCRETE);
    assert_eq!(left, 0, "slab came loose");
    // far (attention Far): a loose slab in view falls under the full rules (what you can see, you can bring down),
    // one out of view drops straight down; either way, once at rest it settles into the world there
    for _ in 0..900 {
        g.step(1.0 / 60.0);
        if g.resolved.pieces > 0 && g.bodies.len() <= n0 {
            break;
        }
    }
    assert!(g.resolved.pieces > 0 && g.bodies.len() <= n0, "it dropped and settled: {} resolved, {} bodies (was {n0})", g.resolved.pieces, g.bodies.len());
    // (it falls for real now, so it may tip off its post: look around it, down to the ground)
    let low = count_in(&g, [x0 - 40, y0, z0 - 40], [x0 + 44, y0 + 30, z0 + 44], |m| m == CONCRETE) - 4 * 4 * 10;
    assert!(low > 300, "the slab lies lower down now: {low} cells");
}

#[test]
fn a_long_fall_reaches_terminal_speed_and_lands() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(5);
    g.start(true);
    g.pl.p += v3(0.0, 150.0, 0.0);
    g.pl.v = v3(0.0, 0.0, 0.0);
    // falling never stalls while the window catches up: speed only grows until it nears terminal speed
    let mut prev = 0.0f32;
    let mut top = 0.0f32;
    for k in 0..240 {
        g.step(1.0 / 60.0);
        let s = -g.pl.v.y;
        if k > 5 && s > 1.0 {
            assert!(s >= prev - 0.5 || g.pl.ground, "fall stalled at step {k}: {prev:.1} -> {s:.1} m/s");
        }
        prev = s;
        top = top.max(s);
    }
    assert!(top > 40.0, "a 150 m fall gets fast: top speed {top:.1} m/s");
    for _ in 0..600 {
        g.step(1.0 / 60.0);
    }
    let os = g.outskirts.as_ref().unwrap();
    let gp = os.to_global(g.pl.p);
    let h = os.store.terrain.height(gp.x, gp.z);
    assert!((gp.y - h).abs() < 2.5, "landed on the ground: feet {:.2}, ground {h:.2}", gp.y);
}

#[test]
fn a_nuke_is_a_scar_in_the_generator_not_billions_of_cells() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    // the village centre, and a house cell standing there before
    let (cx, cz) = (826.0f32, 1005.0f32);
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let h0 = t.height(cx, cz);
    let built = |g: &Game| {
        let mut n = 0;
        for z in (((cz - 60.0) / VS) as i32..((cz + 60.0) / VS) as i32).step_by(8) {
            for x in (((cx - 60.0) / VS) as i32..((cx + 60.0) / VS) as i32).step_by(8) {
                let y = ((t.height((x as f32 + 0.5) * VS, (z as f32 + 0.5) * VS) + 3.0) / VS) as i32;
                if g.world.mat[idx(x, y, z)] != 0 {
                    n += 1;
                }
            }
        }
        n
    };
    let before = built(&g);
    assert!(before > 20, "houses stand 3 m up around the centre: {before}");
    // read some pages first, so the cut into memory is exercised too
    for _ in 0..10 {
        g.step(1.0 / 60.0);
    }
    let t0 = std::time::Instant::now();
    g.big_event(0, v3(cx, 0.0, cz));
    let ms = t0.elapsed().as_secs_f32() * 1000.0;
    println!("nuke applied in {ms:.1} ms, {} cells cut from memory", g.resolved.scar_cells);
    let h1 = t.height(cx, cz);
    assert!(h1 < h0 - 10.0, "a crater: {h0:.1} → {h1:.1}");
    assert_eq!(built(&g), 0, "everything 3 m up within 60 m is levelled");
    // a stump stays in the ring (60 cm of wall over the ground)
    assert!(!g.shows.is_empty() && !g.scar_boxes.is_empty(), "a spectacle runs and the renderer is told");
    for _ in 0..120 {
        g.step(1.0 / 60.0);
    }
    assert!(g.clouds().iter().any(|c| c.kind == 0), "the mushroom cloud shows");
    assert!(ms < 200.0, "applying it is cheap: {ms:.1} ms");
}

#[test]
fn a_body_in_the_lake_floats() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    // a deep spot of the lake by the start
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let wy = t.d.water_y;
    let (x, z) = [(760.0f32, 1180.0f32), (770.0, 1200.0), (750.0, 1210.0), (780.0, 1220.0)]
        .into_iter()
        .max_by(|a, b| t.height(b.0, b.1).total_cmp(&t.height(a.0, a.1)))
        .unwrap();
    let bed = t.height(x, z);
    assert!(wy - bed > 1.5, "deep enough to float in: bed {bed:.1}, water {wy:.1}");
    let n0 = g.chars.len();
    g.spawn_person(0, v3(x, wy + 0.3, z), 0.0, Vec::new());
    let ci = n0;
    g.chars[ci].ragdoll = true;
    g.chars[ci].conscious = false;
    g.chars[ci].frozen = true;
    let mut deepest = f32::MAX;
    for _ in 0..(10.0 * 60.0) as i32 {
        g.step(1.0 / 60.0);
        deepest = deepest.min(g.chars[ci].center().y);
    }
    let c = g.chars[ci].center();
    println!("water {wy:.2}, bed {bed:.2}, sank to {deepest:.2}, body centre {:.2}", c.y);
    assert!(deepest > bed + 0.5, "never reached the bed: {deepest:.2}");
    assert!(c.y > wy - 0.6, "floats near the surface, not on the bed: centre {:.2}, water {wy:.2}", c.y);
    assert!(c.y < wy + 0.5, "not lifted out: {:.2}", c.y);
}

#[test]
fn a_crater_away_from_the_lake_stays_dry_and_one_beside_it_fills() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let wy = t.d.water_y;
    // away from the lake: the village (its crater floor goes far below the water line)
    let (cx, cz) = (826.0f32, 1005.0f32);
    g.big_event(0, v3(cx, 0.0, cz));
    for _ in 0..120 {
        g.step(1.0 / 60.0);
    }
    let floor = t.height(cx, cz);
    assert!(floor < wy - 1.0, "the crater floor is below the water line: {floor:.1} / {wy:.1}");
    assert!(g.open_water_level(v3(cx, floor + 0.2, cz)).is_none(), "no water appears in it");
    assert!(g.cols.volume(None) < 1.0, "and none flows in: {:.1} m³", g.cols.volume(None));
    // beside the lake: walk out from a lake point until the shore, and blast just past it
    let (lx, lz) = (760.0f32, 1180.0f32);
    assert!(t.lake(lx, lz), "a lake point to start from");
    // the shore direction with the lowest land 25 m past the water's edge
    let mut best = (f32::MAX, v3(0.0, 0.0, 0.0));
    for k in 0..24 {
        let a = k as f32 / 24.0 * std::f32::consts::TAU;
        let (dx, dz) = (a.cos(), a.sin());
        let mut r = 0.0;
        while r < 400.0 && t.lake(lx + dx * r, lz + dz * r) {
            r += 2.0;
        }
        let p = v3(lx + dx * (r + 25.0), 0.0, lz + dz * (r + 25.0));
        let h = t.height(p.x, p.z);
        // dry land there, low enough that a 14 m deep crater reaches well under the water line
        let dry = (0..8).all(|q| !t.lake(p.x + (q as f32 * 0.8).cos() * 8.0, p.z + (q as f32 * 0.8).sin() * 8.0)) && !t.lake(p.x, p.z);
        if r < 400.0 && dry && h < best.0 {
            best = (h, p);
        }
    }
    let (x, at) = (best.1.x, best.1);
    assert!(!t.lake(at.x, at.z) && best.0 < wy + 8.0, "a dry, low shore: {:.1}", best.0);
    let mut h = Game::new_outskirts(7);
    h.start(true);
    h.big_event(0, at);
    let th = h.outskirts.as_ref().unwrap().store.terrain.clone();
    let floor = th.height(at.x, at.z);
    println!("shore at x {x:.0}, crater floor {floor:.1}, water {wy:.1}");
    let t0 = std::time::Instant::now();
    let mut worst = 0.0f32;
    for _ in 0..(60.0 * 60.0) as i32 {
        let s = std::time::Instant::now();
        h.step(1.0 / 60.0);
        let ms = s.elapsed().as_secs_f32() * 1e3;
        if ms > 30.0 {
            println!("slow step {ms:.1} ms: cols {:.1} (geom {:.1}), water {:.1}, pages {}", h.prof.cols, h.cols.stats.geom_ms, h.prof.water, h.cols.pages.len());
        }
        worst = worst.max(ms);
    }
    let lvl = h.open_water_level(v3(at.x, floor + 0.2, at.z));
    assert!(floor < wy - 3.0, "the crater goes well under the water line: {floor:.1}");
    println!("after 60 s: level {lvl:?}, {:.0} m³ in {} pages, cols {:.2} ms, worst step {worst:.1} ms, total {:.1} s", h.cols.volume(None), h.cols.pages.len(), h.cols.stats.ms, t0.elapsed().as_secs_f32());
    assert!(lvl.is_some_and(|l| l > floor + 5.0), "the lake runs into the crater: {lvl:?}");
    assert!(worst < 33.0, "no step over 33 ms: {worst:.1}");
}

#[test]
fn a_flood_call_fills_columns_not_the_particle_pool() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    let at = g.pl.p + v3(12.0, 0.0, 0.0);
    g.call_in(smokesteel_core::calls::find("water").unwrap(), at, 1);
    for _ in 0..(10.0 * 60.0) as i32 {
        g.step(1.0 / 60.0);
    }
    let v = g.cols.volume(None);
    println!("flood: {v:.0} m³ in columns, {} particles, {} pages, cols {:.2} ms", g.water.n, g.cols.pages.len(), g.cols.stats.ms);
    assert!(v > 400.0, "the flood is in the columns: {v:.0} m³");
    assert!(g.water.n < 100, "and not in the particle pool: {}", g.water.n);
    // a particle shot into the flood joins it
    let (l, _, _, _) = g.cols.surface(at.x, at.z).expect("wet where it was poured");
    g.water.add(v3(at.x, l - 0.05, at.z), v3(0.0, 0.0, 0.0));
    for _ in 0..10 {
        g.step(1.0 / 60.0);
    }
    assert_eq!(g.water.n, 0, "a particle in the flood joins it");
}

#[test]
fn a_person_in_a_lava_flood_burns() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    let at = g.pl.p + v3(14.0, 0.0, 0.0);
    g.call_in(smokesteel_core::calls::find("lava").unwrap(), at, 1);
    let n0 = g.chars.len();
    g.spawn_person(0, at + v3(0.0, 0.2, 0.0), 0.0, Vec::new());
    for _ in 0..(5.0 * 60.0) as i32 {
        g.step(1.0 / 60.0);
    }
    let c = &g.chars[n0];
    let hot = c.heat.values().fold(0.0f32, |a, &b| a.max(b));
    println!("lava under them: {:?}, hottest tissue {hot:.2}", g.cols.surface(at.x, at.z).map(|s| s.0));
    assert!(hot > 1.0, "the lava burns them: {hot:.2}");
}

#[test]
fn nitrogen_poured_on_the_lake_freezes_a_crust_over_water() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::material::id;
    use smokesteel_core::{v3, Game, V3};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let wy = t.d.water_y;
    let (x, z) = [(760.0f32, 1180.0f32), (770.0, 1200.0), (750.0, 1210.0), (780.0, 1220.0)]
        .into_iter()
        .max_by(|a, b| t.height(b.0, b.1).total_cmp(&t.height(a.0, a.1)))
        .unwrap();
    let bed = t.height(x, z);
    assert!(wy - bed > 1.5);
    // the player beside it (drops farther than the attention range are not stepped)
    g.pl.p = v3(x + 3.0, wy + 1.0, z);
    g.pl.fly = true;
    // a nitrogen jet: ~150 drops a second onto one spot for 20 s
    let mut ice = 0;
    for s in 0..(20 * 60) {
        if s % 2 == 0 {
            for k in 0..5 {
                let o = k as f32 * 0.07;
                g.water.add_kind(v3(x + o, wy + 0.4, z - o), v3(0.0, -2.0, 0.0), fluid::NITROGEN, V3::ZERO);
            }
        }
        g.step(1.0 / 60.0);
    }
    let (cx, cz) = ((x / 0.05) as i32, (z / 0.05) as i32);
    let wyc = (wy / 0.05) as i32;
    for dz in -30..=30 {
        for dx in -30..=30 {
            for y in wyc - 6..=wyc + 3 {
                if g.world.get(cx + dx, y, cz + dz) == id::ICE {
                    ice += 1;
                }
            }
        }
    }
    let under = g.cols.surface(x, z).map(|(l, b, k, _)| (l, b, k));
    println!("ice cells {ice}, column under {under:?}, water line {wy:.2}, bed {bed:.2}");
    assert!(ice > 400, "a crust froze where the nitrogen landed: {ice} ice cells");
    let (l, b, k) = under.expect("liquid still under the crust");
    assert_eq!(k, fluid::WATER);
    assert!((b - bed).abs() < 0.3, "the bed stayed the lake bed, not the crust: {b:.2} vs {bed:.2}");
    assert!(l > bed + 1.0, "water stays under the ice: level {l:.2}");
}

#[test]
fn poured_particles_keep_their_water_after_the_player_moved() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(7);
    g.start(true);
    // the columns went idle far from here (a stale focus made the first pour's pages 16 m columns: a film that dried)
    g.pl.p += v3(300.0, 0.0, 0.0);
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    let at = g.pl.p + v3(0.0, 0.0, 20.0);
    let n = 4000;
    for i in 0..n {
        let o = v3((i % 20) as f32 * 0.05, 3.0 + (i / 400) as f32 * 0.05, ((i / 20) % 20) as f32 * 0.05);
        g.water.add(at + o, v3(0.0, 0.0, 0.0));
    }
    let poured = n as f32 * smokesteel_core::columns::PARTICLE_M3;
    // (on flat ground a spill spreads and dries in time; the handover itself must keep it)
    for _ in 0..(3.0 * 60.0) as i32 {
        g.step(1.0 / 60.0);
    }
    let kept = g.cols.volume(None) + g.water.n as f32 * smokesteel_core::columns::PARTICLE_M3;
    let lvl = g.cols.pages.iter().map(|p| p.lvl).min();
    println!("poured {poured:.2} m³, kept {kept:.2} m³ ({} particles), finest page level {lvl:?}", g.water.n);
    assert_eq!(lvl, Some(0), "pages beside the player are fine");
    assert!(kept > poured * 0.8, "the water stays (not a film that dries): {kept:.2} of {poured:.2} m³");
}

/// Vegetation (batch 14 step 8): trees and bushes grow round the start on grass only (none on roads, in water or under
/// buildings), the same every time (seeded, nothing stored), and a blast clears the ones it reaches for good.
#[test]
fn plants_grow_on_grass_and_blasts_clear_them() {
    use smokesteel_core::math::v3;
    use smokesteel_core::vegetation::{PLANTS, VEG_R};
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.step(1.0 / 60.0);
    assert_eq!(g.veg.tiles.len(), 0, "off, nothing grows");
    g.veg.on = true;
    for _ in 0..240 {
        g.step(1.0 / 60.0);
    }
    let n = g.veg.count;
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let all: Vec<_> = g.veg.tiles.values().flatten().copied().collect();
    let trees = all.iter().filter(|p| PLANTS[p.kind as usize].h_min > 3.0).count();
    eprintln!("plants {n} ({trees} trees) in {} tiles", g.veg.tiles.len());
    assert!(n > 2000 && trees > 200, "a green world: {n} plants, {trees} trees");
    for p in &all {
        assert_eq!(t.mat_below(&t.column(p.pos.x, p.pos.z), p.pos.x, p.pos.z, 0.01), smokesteel_core::material::id::GRASS, "on grass");
        assert!(!t.lake(p.pos.x, p.pos.z), "not in water");
        assert!((p.pos.y - t.height(p.pos.x, p.pos.z)).abs() < 0.05, "on the ground");
    }
    let me = g.pl.p;
    assert!(all.iter().all(|p| v3(p.pos.x - me.x, 0.0, p.pos.z - me.z).len() < VEG_R + 100.0), "only round the player");
    // a blast where a tree stands clears it (and its neighbours in reach), and it does not grow back
    let tree = *all.iter().find(|p| PLANTS[p.kind as usize].h_min > 3.0).unwrap();
    g.blast_vegetation(tree.pos + v3(0.0, 1.0, 0.0), 2.0);
    let ids: Vec<u64> = g.veg.tiles.values().flatten().map(|p| p.id).collect();
    assert!(!ids.contains(&tree.id), "cleared");
    g.veg.tiles.clear();
    for _ in 0..400 {
        g.step(1.0 / 60.0);
    }
    assert!(g.veg.tiles.values().flatten().all(|p| p.id != tree.id), "stays cleared when its tile is made again");
    g.veg.on = false;
    g.step(1.0 / 60.0);
    assert!(g.veg.tiles.is_empty() && g.veg.count == 0, "switched off, the plants go");
}

/// NPC routines (batch 14 step 8): homes get residents and workplaces near them; at night the streets are empty
/// (everyone home), the morning commute fills them, a blast kills those outdoors in reach and makes the rest run;
/// the day clock (`weather day`) moves the hour.
#[test]
fn residents_follow_the_clock_and_flee_blasts() {
    use smokesteel_core::math::v3;
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.step(1.0 / 60.0);
    let n = g.people.residents.len();
    assert!(n > 200, "residents: {n}");
    let outdoors = |g: &mut Game, h: f32| {
        let mut c = 0;
        for r in &g.people.residents {
            if smokesteel_core::routines::outdoors(r, h).is_some() {
                c += 1;
            }
        }
        c
    };
    let night = outdoors(&mut g, 3.0);
    let rush = outdoors(&mut g, 7.8);
    eprintln!("residents {n}: outdoors at 3 h {night}, at 7.8 h {rush}");
    assert_eq!(night, 0, "nobody out at 3 am");
    assert!(rush > n / 5, "the morning commute: {rush}");
    // near the player in the rush: walk the crowd to someone, then blast there
    g.weather.now.hour = 7.8;
    g.weather.target.hour = 7.8;
    let r0 = g.people.residents.iter().find(|r| smokesteel_core::routines::outdoors(r, 7.8).is_some()).copied().unwrap();
    let (p, ..) = smokesteel_core::routines::outdoors(&r0, 7.8).unwrap();
    g.pl.p = v3(p.x + 20.0, g.pl.p.y, p.z);
    g.step(1.0 / 60.0);
    assert!(!g.people.crowd.is_empty(), "people walking round the player");
    g.blast_people(p, 2.0);
    let dead = g.people.residents.iter().filter(|r| r.dead).count();
    let fleeing = g.people.residents.iter().filter(|r| r.flee.is_some()).count();
    eprintln!("blast: {dead} dead, {fleeing} running");
    assert!(dead >= 1 && fleeing >= 1);
    // the day clock
    g.weather.day_min = 1.0;
    for _ in 0..60 {
        g.step(1.0 / 60.0);
    }
    assert!((g.weather.now.hour - 8.2).abs() < 0.05, "an hour of a 1-minute day per 2.5 s: {}", g.weather.now.hour);
}

#[test]
fn a_blast_in_the_lake_throws_water_not_smoke() {
    use smokesteel_core::rocket::puff;
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    let (x, z) = (795.0, 1285.0);
    let l = g.open_water_level(v3(x, 20.0, z)).expect("a lake point");
    // (the smoke and spray budget is for what is near the player)
    g.pl.p = g.top_of_column(v3(770.0, 0.0, 1310.0));
    g.step(1.0 / 60.0);
    let plume = |g: &Game| g.puffs.iter().filter(|p| p.kind == puff::SPRAY).count();
    // well over the water: nothing
    g.rocket_blast(v3(x, l + 30.0, z), v3(0.0, 1.0, 0.0), 1);
    // (one blast a tick: a step each)
    g.step(1.0 / 60.0);
    assert_eq!(plume(&g), 0, "an air burst 30 m up throws no water");
    g.rocket_blast(v3(x, l, z), v3(0.0, 1.0, 0.0), 1);
    g.step(1.0 / 60.0);
    let n = plume(&g);
    assert!(n > 15, "a small rocket throws a plume: {n} puffs");
    assert!(!g.cols.ripples.is_empty(), "and a ring runs out from it");
    let mut top = 0.0f32;
    for _ in 0..90 {
        g.step(1.0 / 60.0);
        top = g.puffs.iter().filter(|p| p.kind == puff::SPRAY).map(|p| p.p.y - l).fold(top, f32::max);
    }
    println!("plume {top:.1} m high");
    assert!(top > 5.0 && top < 40.0, "as high as a few of its own radii: {top:.1} m");
}

#[test]
fn water_poured_on_a_roof_falls_off_its_edge() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.pl.p = g.top_of_column(v3(610.0, 0.0, 2366.0));
    g.pl.v = v3(0.0, 0.0, 0.0);
    g.step(1.0 / 60.0);
    let at = g.top_of_column(v3(645.0, 0.0, 2379.0));
    g.call_in(smokesteel_core::calls::find("water").unwrap(), at, 1);
    let mut tall = 0.0f32;
    for _ in 0..600 {
        g.step(1.0 / 60.0);
        tall = g.cols.falls.values().map(|f| f.top - f.foot).fold(tall, f32::max);
    }
    println!("{} falls, the tallest {tall:.1} m", g.cols.falls.len());
    assert!(tall > 5.0, "it comes off the roof as a fall: {tall:.1} m");
    for f in g.cols.falls.values() {
        assert!(f.top > f.foot && f.q.is_finite() && f.v > 0.0, "{f:?}");
    }
}

#[test]
fn falling_towers_smash_what_they_land_on_and_crumple() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.events.on = true;
    g.rocket_blast(v3(650.0, 115.8, 2564.0), v3(0.0, 1.0, 0.0), 7);
    let (mut smashed, mut crumpled) = (false, false);
    for _ in 0..720 {
        g.step(1.0 / 60.0);
        smashed |= g.events.buf.iter().any(|e| e.msg.contains("smashed"));
        crumpled |= g.events.buf.iter().any(|e| e.msg.contains("crumpled"));
        if smashed && crumpled {
            break;
        }
    }
    assert!(crumpled, "a piece past the cap crumples and stays instead of vanishing");
    assert!(smashed, "and one breaks into what it lands on");
}

/// Missiles into the same spot keep digging: the ground gets lower with each one, hundreds of metres down, and rock
/// still lies under it (play-test 2026-12-22: a Titan's crater reached the end of the world and nothing dug after it).
#[test]
fn missiles_into_a_titan_crater_keep_digging() {
    use smokesteel_core::game::Game;
    use smokesteel_core::math::v3;
    let kind = |n: &str| smokesteel_core::bigevent::BIG.iter().position(|k| k.name == n).unwrap();
    let mut g = Game::new_outskirts(3);
    let (x, z) = (576.5, 560.7);
    let ground = |g: &Game| g.outskirts.as_ref().unwrap().store.terrain.height(x, z);
    let first = ground(&g);
    let mut last = first;
    for n in ["Titan missile", "Mega missile", "Mega missile", "Mega missile", "Titan missile", "Titan missile"] {
        let t = std::time::Instant::now();
        g.big_event(kind(n), v3(x, last, z));
        let now = ground(&g);
        eprintln!("{n}: ground {:.0} -> {:.0} m, {:.0} ms", last - first, now - first, t.elapsed().as_secs_f32() * 1e3);
        assert!(now < last - 10.0, "{n} digs");
        let at = |y: f32| g.world.get((x / VS) as i32, (y / VS).floor() as i32, (z / VS) as i32);
        assert_eq!(at(now + 1.0), 0, "open above the new ground");
        assert_eq!(at(now - 5.0), smokesteel_core::material::id::ROCK, "rock under it");
        last = now;
    }
    assert!(first - last > 400.0, "{} m deep", first - last);
}

/// What a break does not leave as pieces comes down as rubble and none of it is lost: a big hole through a tower leaves
/// mounds under it, solid and standing on something, and the books balance.
#[test]
fn broken_mass_lies_there_as_rubble() {
    use smokesteel_core::game::Game;
    use smokesteel_core::math::v3;
    let kind = |n: &str| smokesteel_core::bigevent::BIG.iter().position(|k| k.name == n).unwrap();
    let mut g = Game::new_outskirts(3);
    let ground = g.outskirts.as_ref().unwrap().store.terrain.height(835.0, 852.0);
    g.pl.p = v3(835.0, ground + 1.0, 760.0);
    g.god = true;
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    g.big_event(kind("Mega missile"), v3(835.0, ground + 60.0, 852.0));
    let mut worst = 0.0f32;
    for _ in 0..60 * 25 {
        let t = std::time::Instant::now();
        g.step(1.0 / 60.0);
        worst = worst.max(t.elapsed().as_secs_f32() * 1e3);
    }
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let heaps = t.heaps();
    let lying: f32 = heaps.iter().map(|h| h.vol + h.more).sum();
    let air: f32 = g.rubble.lumps.iter().map(|l| l.vol).sum();
    let (made, wait) = (g.rubble.made, g.rubble.waiting());
    eprintln!("made {made:.0} m3: {lying:.0} in {} heaps, {air:.0} in {} lumps, {wait:.1} waiting; worst tick {worst:.0} ms", heaps.len(), g.rubble.lumps.len());
    assert!(made > 50.0, "a mega missile leaves rubble");
    assert!((lying + air + wait - made).abs() < made * 0.05, "nothing lost");
    let mut standing = 0;
    for h in heaps.iter().filter(|h| h.r > 0.5) {
        let c = v3(h.x, h.y + h.h * 0.3, h.z).cell();
        standing += (t.cell(c.0, c.1, c.2) != 0) as usize;
        if t.cell(c.0, c.1, c.2) == 0 {
            let lim: Vec<f32> = h.reach.iter().map(|&v| 1e4 / v as f32).collect();
            eprintln!("not solid: {:.1} {:.1} {:.1} r {:.1} h {:.1} vol {:.1} hops {} skirt {:.1} reach {lim:.1?}", h.x, h.y, h.z, h.r, h.h, h.vol, h.hops, h.skirt);
        }
    }
    assert!(standing > 0 && standing == heaps.iter().filter(|h| h.r > 0.5).count(), "heaps are solid");
}

/// Everything ends (`ends.rs`): some time after a big hit nothing falls, hangs, waits or sticks out over nothing.
fn all_ends(name: &str, at: V3Arg, secs: usize) {
    use smokesteel_core::math::v3;
    let kind = smokesteel_core::bigevent::BIG.iter().position(|k| k.name == name).unwrap();
    let mut g = smokesteel_core::game::Game::new_outskirts(3);
    let ground = g.outskirts.as_ref().unwrap().store.terrain.height(at.0, at.2);
    g.pl.p = v3(at.0, ground + 1.0, at.2 - 90.0);
    g.god = true;
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    g.events.on = true;
    g.big_event(kind, v3(at.0, ground + at.1, at.2));
    for s in 0..secs {
        for _ in 0..60 {
            g.step(1.0 / 60.0);
        }
        if s % 5 == 4 {
            eprintln!("{name} {} s: {} pieces, {} awake, {} lumps, {} heaps, {} unfinished", s + 1, g.bodies.len(), g.bodies.iter().filter(|b| !b.sleep).count(), g.rubble.lumps.len(), g.outskirts.as_ref().unwrap().store.terrain.heap_count(), g.unfinished().len());
            for e in g.events.buf.iter().rev().filter(|e| s > 12 && e.t > g.now - 5.0).take(14) {
                eprintln!("   {:.1} {} {} {:?} {} x{}", e.t, e.sys, e.kind, e.p, e.msg, e.n);
            }
        }
    }
    let left = g.unfinished();
    assert!(left.is_empty(), "{} unfinished:\n{}", left.len(), left.join("\n"));
    let awake = g.bodies.iter().filter(|b| !b.sleep).count();
    assert!(awake <= 5, "{awake} pieces still move {secs} s after");
}
type V3Arg = (f32, f32, f32);
#[test]
fn a_mega_missile_into_a_tower_ends() {
    all_ends("Mega missile", (835.0, 60.0, 852.0), 30);
}
#[test]
fn a_tower_breaker_downtown_ends() {
    all_ends("Tower breaker", (681.4, 160.0, 2598.9), 30);
}

/// Rubble on the corner of a roof lies on the roof; what has no room there falls to the street (play-test v0.10.0: the
/// mound's foot stuck out over the edge).
#[test]
fn a_mound_on_a_roof_corner_stays_on_the_roof() {
    use smokesteel_core::math::v3;
    let mut g = smokesteel_core::game::Game::new_outskirts(3);
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    let s = t.structures.overlapping([800 * 20, 0, 830 * 20], [870 * 20, 4000, 880 * 20]).into_iter().max_by_key(|s| s.hi[1]).unwrap();
    g.pl.p = v3(s.lo[0] as f32 * VS, 40.0, s.lo[2] as f32 * VS - 60.0);
    g.god = true;
    let c = |k: usize, far: bool, m: f32| if far { s.hi[k] as f32 * VS - m } else { s.lo[k] as f32 * VS + m };
    for (i, vol) in [2.0f32, 12.0, 40.0, 150.0].into_iter().enumerate() {
        let (x, z) = (c(0, i & 1 != 0, 2.5), c(2, i & 2 != 0, 2.5));
        g.spill(v3(x, s.hi[1] as f32 * VS + 2.0, z), 0.3, vol, smokesteel_core::material::id::CONCRETE, v3(0.0, 0.0, 0.0));
    }
    for _ in 0..60 * 20 {
        g.step(1.0 / 60.0);
    }
    let heaps = t.heaps();
    let high = heaps.iter().filter(|h| h.y > 60.0).count();
    let lying: f32 = heaps.iter().map(|h| h.vol + h.more).sum();
    eprintln!("{} heaps, {high} up there, {lying:.0} of {:.0} m3 lying", heaps.len(), g.rubble.made);
    assert!(high > 0, "some of it stays on the roof");
    assert!((lying + g.rubble.waiting() - g.rubble.made).abs() < g.rubble.made * 0.02, "nothing lost");
    let left = g.unfinished();
    assert!(left.is_empty(), "{}", left.join("\n"));
}
