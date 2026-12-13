//! Big-world storage checks (ENGINE-SPEC `[bigworld]`): terrain function, strata, sparse store, active window.

use smokesteel_core::material::id::*;
use smokesteel_core::store::{Chunk, Store, SC};
use smokesteel_core::terrain::{Terrain, TerrainDesc};
use smokesteel_core::world::{idx, World, NX, NY, NZ, VS};

fn store() -> Store {
    Store::new(Terrain::new(TerrainDesc::outskirts()))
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
fn window_round_trip_keeps_edits() {
    let mut s = store();
    let mut w = World::new();
    // window over the town pad, its floor 2 m under the ground
    let (ox, oz) = ((700.0 / VS) as i32, (900.0 / VS) as i32);
    let gy = (s.terrain.height(700.0 + NX as f32 * VS * 0.5, 900.0 + NZ as f32 * VS * 0.5) / VS) as i32 - 40;
    let o = (ox, gy, oz);
    s.load_window(&mut w, o);
    assert!(w.has_dirty());
    let (x, z) = (NX / 2, NZ / 2);
    let top = (0..NY).rev().find(|&y| w.mat[idx(x, y, z)] != 0).expect("ground in the window");
    assert!(top > 20 && top < NY - 1, "ground surface inside the window (y {top})");
    assert_eq!(w.mat[idx(x, top, z)], GRASS);
    // dig a 1 m pit and carry it out of the window
    for y in top - 19..=top {
        for dz in -10..10 {
            for dx in -10..10 {
                w.set(x + dx, y, z + dz, 0);
                w.mark_dirty(x + dx, y, z + dz);
            }
        }
    }
    let changed = s.save_window(&mut w, o);
    assert!(changed > 0 && !s.edited.is_empty());
    let pit = s.cell(ox + x, gy + top - 5, oz + z);
    assert_eq!(pit, AIR, "the pit is in the store");
    // load somewhere else, then back with an unaligned origin: still there
    s.load_window(&mut w, (ox + 4000, gy, oz));
    let o2 = (ox + 7, gy + 3, oz - 5);
    s.load_window(&mut w, o2);
    let (lx, lz) = (x - 7, z + 5);
    assert_eq!(w.mat[idx(lx, top - 3 - 5, lz)], AIR);
    assert_ne!(w.mat[idx(lx + 15, top - 3 - 5, lz)], AIR, "ground next to the pit");
    println!("edited chunks {}, {} KB", s.edited.len(), s.edited_bytes() / 1024);
}

#[test]
fn edits_write_through_to_the_store_each_frame() {
    // S1: the store holds what the window changed the moment it changed (material, burn, crack), so everything drawn
    // from the store sees it without waiting for the window to move
    let mut s = store();
    let mut w = World::new();
    let (ox, oz) = ((700.0 / VS) as i32, (900.0 / VS) as i32);
    let gy = (s.terrain.height(700.0 + NX as f32 * VS * 0.5, 900.0 + NZ as f32 * VS * 0.5) / VS) as i32 - 40;
    let o = (ox, gy, oz);
    s.load_window(&mut w, o);
    w.take_dirty();
    let (x, z) = (NX / 2, NZ / 2);
    let top = (0..NY).rev().find(|&y| w.mat[idx(x, y, z)] != 0).unwrap();
    // a hole, and a charred cell next to it
    w.set(x, top, z, 0);
    w.mark_dirty(x, top, z);
    let i = idx(x + 1, top, z);
    w.burn[i] = 9;
    w.crack[i] = 3;
    w.mark_dirty(x + 1, top, z);
    let list = w.take_dirty();
    let mat = s.write_through(&w, o, &list);
    assert_eq!(mat.len(), 1, "one store chunk changed material");
    assert_eq!(s.cell(ox + x, gy + top, oz + z), AIR);
    let (gx, gyy, gz) = (ox + x + 1, gy + top, oz + z);
    let k = Store::key_of(gx, gyy, gz);
    let m = s.marks.get(&k).expect("marks stored");
    let li = (gx.rem_euclid(SC) + SC * (gz.rem_euclid(SC) + SC * gyy.rem_euclid(SC))) as usize;
    assert_eq!((m.burn[li], m.crack[li]), (9, 3));
    // nothing new: no change reported; the window's later save writes nothing twice
    let mat2 = s.write_through(&w, o, &list);
    assert!(mat2.is_empty());
    s.saved.clear();
    assert_eq!(s.save_window(&mut w, o), 0, "already written through");
    // marks come back with the cells when the window loads there again
    let mut w2 = World::new();
    s.load_window(&mut w2, o);
    s.apply_marks(&mut w2, o);
    assert_eq!((w2.burn[i], w2.crack[i]), (9, 3));
}

#[test]
fn restoring_terrain_drops_the_stored_copy() {
    let mut s = store();
    let mut w = World::new();
    let o = ((300.0 / VS) as i32, (s.terrain.height(312.0, 312.0) / VS) as i32 - 40, (300.0 / VS) as i32);
    s.load_window(&mut w, o);
    let (x, y, z) = (100, 30, 100);
    let m = w.mat[idx(x, y, z)];
    w.set(x, y, z, if m == 0 { ROCK } else { 0 });
    w.mark_dirty(x, y, z);
    s.save_window(&mut w, o);
    assert!(!s.edited.is_empty());
    w.set(x, y, z, m);
    w.mark_dirty(x, y, z);
    s.save_window(&mut w, o);
    assert!(s.edited.is_empty(), "a chunk equal to the generated one is not stored");
}

#[test]
fn outskirts_starts_on_the_ground() {
    use smokesteel_core::Game;
    let t = std::time::Instant::now();
    let mut g = Game::new_outskirts(1);
    println!("outskirts start {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
    let p = g.pl.p;
    let band = smokesteel_core::outskirts::FEET_BAND;
    assert!(p.y > band.0 && p.y < band.1, "feet {} m above the window floor", p.y);
    let (x, y, z) = ((p.x / VS) as i32, (p.y / VS) as i32, (p.z / VS) as i32);
    assert!(g.world.solid(x, y - 1, z) && !g.world.solid(x, y, z), "standing on the surface");
    let mut st = smokesteel_core::Stability::new();
    assert!(st.run(&g.world, smokesteel_core::Region::whole()).is_empty(), "terrain is supported by the window floor");
    g.start(true);
    for _ in 0..60 {
        g.step(1.0 / 60.0);
    }
    assert!(g.pl.ground, "player rests on the terrain");
    assert!((g.pl.p.y - p.y).abs() < 0.15, "did not fall through ({} → {})", p.y, g.pl.p.y);
    assert_eq!(g.outskirts.as_ref().unwrap().moves, 0, "standing still never moves the window");
}

#[test]
fn window_follows_the_player_and_keeps_edits() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    let gp0 = g.outskirts.as_ref().unwrap().to_global(g.pl.p);
    // dig a pit in front of the player and drop a crate next to it
    let (px, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.z / VS) as i32);
    let top = (0..NY).rev().find(|&y| g.world.solid(px + 30, y, pz)).unwrap();
    for y in top - 8..=top {
        for dz in -4..4 {
            for dx in 26..34 {
                g.world.clear_cell(idx(px + dx, y, pz + dz));
            }
        }
    }
    let pit_g = (g.outskirts.as_ref().unwrap().origin.0 + px + 30, g.outskirts.as_ref().unwrap().origin.1 + top - 2, g.outskirts.as_ref().unwrap().origin.2 + pz);
    let crate_p = g.pl.p + v3(-1.5, 0.6, 0.0);
    let id = g.spawn_object(&smokesteel_core::sandbox::OBJECTS[0], crate_p, 0.0, None).expect("crate");
    // let it land and settle first
    for _ in 0..240 {
        g.step(1.0 / 60.0);
    }
    let cg0 = g.outskirts.as_ref().unwrap().to_global(g.bodies.iter().find(|b| b.id == id).unwrap().pos);
    // walk the player 6 m east (teleport in steps; the window must follow)
    for k in 1..=12 {
        let p = g.pl.p;
        g.pl.p = g.top_of_column(p + v3(0.5, 0.0, 0.0));
        g.step(1.0 / 60.0);
        let _ = k;
    }
    // a move is prepared over a few steps (worker + spread copies): let it land
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < until {
        let os = g.outskirts.as_ref().unwrap();
        if os.moves >= 1 && os.transition.is_none() {
            break;
        }
        g.step(1.0 / 60.0);
    }
    let os = g.outskirts.as_ref().unwrap();
    assert!(os.moves >= 1, "window moved");
    println!("window moves {}, last move {:.0} ms", os.moves, os.move_ms);
    let gp1 = os.to_global(g.pl.p);
    assert!((gp1.x - gp0.x - 6.0).abs() < 0.3 && (gp1.z - gp0.z).abs() < 0.3, "global position kept across the move: {gp0:?} → {gp1:?}");
    assert!((g.pl.p.x - NX as f32 * VS * 0.5).abs() < smokesteel_core::outskirts::RECENTRE + 0.5, "player re-centred in the window (x {})", g.pl.p.x);
    // the crate moved with the window: same global place (it may have settled a little)
    let b = g.bodies.iter().find(|b| b.id == id).expect("crate kept");
    let cg1 = os.to_global(b.pos);
    assert!((cg1.x - cg0.x).abs() < 0.3 && (cg1.z - cg0.z).abs() < 0.3, "crate stays put in the world: {cg0:?} → {cg1:?}");
    // the pit is still there, read through the new window and through the store
    let o = os.origin;
    let (lx, ly, lz) = (pit_g.0 - o.0, pit_g.1 - o.1, pit_g.2 - o.2);
    assert!(!g.world.solid(lx, ly, lz), "pit kept in the window after the move");
    // far away and back
    let o_now = o;
    g.move_window((o_now.0 + 3000, o_now.1, o_now.2));
    g.move_window(o_now);
    assert!(!g.world.solid(lx, ly, lz), "pit kept after leaving and coming back");
    let col = |x: i32| (0..NY).rev().find(|&y| g.world.solid(x, y, lz));
    println!("pit cell ({lx},{ly},{lz}); column tops: pit {:?}, beside {:?}, origin {:?}", col(lx), col(lx + 40), o_now);
    assert!(g.world.solid(lx + 40, ly, lz) || g.world.solid(lx + 40, ly - 6, lz), "ground beside the pit");
}

#[test]
fn shifting_the_window_matches_a_fresh_load() {
    let mut s = store();
    let mut w = World::new();
    let o = ((700.0 / VS) as i32, (s.terrain.height(712.0, 912.0) / VS) as i32 - 30, (900.0 / VS) as i32);
    s.load_window(&mut w, o);
    // an edit that must ride along: a block of rock in the air, and a crack mark on a ground cell
    for y in 50..60 {
        for z in 200..210 {
            for x in 300..310 {
                w.set(x, y, z, ROCK);
                w.mark_dirty(x, y, z);
            }
        }
    }
    let mut cur = o;
    let mut fresh = World::new();
    for d in [(96, 0, 0), (-32, 0, 48), (0, 16, -64), (-112, -16, 0), (16, 0, 16)] {
        s.save_window(&mut w, cur);
        let n = (cur.0 + d.0, cur.1 + d.1, cur.2 + d.2);
        let t = std::time::Instant::now();
        assert!(s.shift_window(&mut w, cur, n));
        let ms = t.elapsed().as_secs_f32() * 1000.0;
        s.load_window(&mut fresh, n);
        let bad = (0..w.mat.len()).filter(|&i| w.mat[i] != fresh.mat[i] || w.shade[i] != fresh.shade[i]).count();
        println!("shift {d:?}: {ms:.0} ms, {bad} cells differ");
        assert_eq!(bad, 0, "shift {d:?} leaves the window as a fresh load would");
        cur = n;
    }
    let (rx, ry, rz) = (300 + o.0 - cur.0, 50 + o.1 - cur.1, 200 + o.2 - cur.2);
    assert_eq!(w.mat[idx(rx + 5, ry + 5, rz + 5)], ROCK, "the edit moved with the window");
}

#[test]
fn things_left_behind_are_parked_and_come_back() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    let p = g.pl.p;
    let id = g.spawn_object(&smokesteel_core::sandbox::OBJECTS[0], p + v3(-3.0, 0.6, 0.0), 0.0, None).expect("crate");
    for k in 0..200 {
        g.water.add(p + v3(2.0 + (k % 10) as f32 * 0.05, 0.3 + (k / 10) as f32 * 0.05, 0.0), v3(0.0, 0.0, 0.0));
    }
    for _ in 0..60 {
        g.step(1.0 / 60.0);
    }
    let os = g.outskirts.as_ref().unwrap();
    let crate_g = os.to_global(g.bodies.iter().find(|b| b.id == id).unwrap().pos);
    let n0 = g.water.n;
    assert!(n0 > 150, "water poured ({n0})");
    // a small move keeps both in the window
    let o = os.origin;
    g.move_window((o.0 + 32, o.1, o.2));
    assert_eq!(g.water.n, n0, "water rides along a small move");
    assert!(g.bodies.iter().any(|b| b.id == id));
    // far away: the crate parked, the water a far puddle (farsim.rs)
    g.move_window((o.0 + 2000, o.1, o.2));
    assert_eq!(g.water.n, 0);
    assert!(g.bodies.iter().all(|b| b.id != id));
    let os = g.outskirts.as_ref().unwrap();
    let litres: f32 = os.far.water.cells.values().map(|p| p.litres).sum();
    assert!(os.parked.bodies.len() == 1 && (litres - n0 as f32 * 0.125).abs() < 0.5, "parked: {} bodies, {litres} L of far water", os.parked.bodies.len());
    // back: restored where they were
    g.move_window(o);
    assert!((g.water.n as i64 - n0 as i64).abs() <= 2, "water back: {} of {n0}", g.water.n);
    let b = g.bodies.iter().find(|b| b.id == id).expect("crate back");
    let cg = g.outskirts.as_ref().unwrap().to_global(b.pos);
    assert!((cg - crate_g).len() < 0.05, "crate back in place: {crate_g:?} → {cg:?}");
    assert!(g.outskirts.as_ref().unwrap().parked.is_empty());
}

#[test]
fn edits_during_a_streamed_move_are_kept() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(3);
    g.start(true);
    // drift past the trigger: a move starts preparing
    let p = g.pl.p;
    g.pl.p = g.top_of_column(p + v3(3.6, 0.0, 0.0));
    g.step(1.0 / 60.0);
    assert!(g.outskirts.as_ref().unwrap().transition.is_some(), "move being prepared");
    // dig while the copy runs: the first layers are copied already, these edits must still reach the new window
    let (px, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.z / VS) as i32);
    let top = (0..NY).rev().find(|&y| g.world.solid(px - 20, y, pz)).unwrap();
    for y in top - 6..=top {
        for dz in -3..3 {
            for dx in -23..-17 {
                g.world.clear_cell(idx(px + dx, y, pz + dz));
            }
        }
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < until {
        if g.outskirts.as_ref().unwrap().transition.is_none() {
            break;
        }
        g.step(1.0 / 60.0);
    }
    let os = g.outskirts.as_ref().unwrap();
    assert_eq!(os.moves, 1);
    let o = os.origin;
    let mat = g.world.mat.clone();
    let floor = g.world.floor.clone();
    // reload the same window from the store: identical cells (the dug pit included) and floor
    g.move_window((o.0 + 4000, o.1, o.2));
    g.move_window(o);
    let diff = mat.iter().zip(&g.world.mat).filter(|(a, b)| a != b).count();
    assert_eq!(diff, 0, "streamed window equals a fresh load ({diff} cells differ)");
    assert!(floor == g.world.floor, "floor under the window matches");
    assert!(floor.iter().all(|&m| m != 0), "solid ground under the whole window");
}

#[test]
fn structures_are_placed_and_stand() {
    use smokesteel_core::outskirts::window_origin;
    use smokesteel_core::stability::{Region, Stability};
    let t0 = std::time::Instant::now();
    let s = store();
    let list = &s.terrain.structures.list;
    let kinds = |k: &str| list.iter().filter(|x| x.kind == k).count();
    eprintln!("{} structures ({} houses, {} masts, {} silos, {} chimneys, {} halls) placed in {:?}", list.len(), kinds("house"), kinds("mast"), kinds("silo"), kinds("chimney"), kinds("hall"), t0.elapsed());
    assert!(kinds("house") >= 60, "villages too sparse");
    assert_eq!(kinds("mast") + kinds("silo") + kinds("chimney") + kinds("hall"), s.terrain.d.landmarks.len());
    // one of each kind loaded into a window holds itself up: nothing comes loose
    let mut seen = Vec::new();
    for st in list {
        if seen.contains(&st.kind) {
            continue;
        }
        seen.push(st.kind);
        let mid = smokesteel_core::v3((st.lo[0] + st.hi[0]) as f32 * 0.5 * VS, st.lo[1] as f32 * VS + 2.0, (st.lo[2] + st.hi[2]) as f32 * 0.5 * VS);
        let o = window_origin(mid);
        let mut w = World::new();
        s.load_window(&mut w, o);
        // the structure is in the window
        let (x, y, z) = (((st.lo[0] + st.hi[0]) / 2 - o.0), st.lo[1] + 12 - o.1, ((st.lo[2] + st.hi[2]) / 2 - o.2));
        assert!(y >= 0 && y < NY, "{} not in the window", st.kind);
        let _ = (x, z);
        let mut stab = Stability::new();
        let loose = stab.run(&w, Region::whole());
        assert!(loose.is_empty(), "{} has {} loose cells", st.kind, loose.len());
    }
}

#[test]
fn things_above_or_outside_the_window_still_fall() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(5);
    g.start(true);
    let ground_g = |g: &Game, p: smokesteel_core::V3| {
        let os = g.outskirts.as_ref().unwrap();
        let gp = os.to_global(p);
        os.store.terrain.height(gp.x, gp.z)
    };
    // a crate placed well above the window top falls back down onto the ground
    let p = g.pl.p + v3(1.5, 6.0, 0.0);
    let id = g.spawn_object(&smokesteel_core::sandbox::OBJECTS[0], p, 0.0, None).expect("crate");
    for _ in 0..360 {
        g.step(1.0 / 60.0);
    }
    let os = g.outskirts.as_ref().unwrap();
    let gy = match g.bodies.iter().find(|b| b.id == id) {
        Some(b) => os.to_global(b.pos).y,
        None => os.parked.bodies.iter().find(|b| b.id == id).expect("crate kept somewhere").pos.y,
    };
    let floor = ground_g(&g, p);
    assert!(gy < floor + 1.0, "crate came down: at {gy:.2} m, ground {floor:.2} m");
    // one parked far away in the air falls onto the stored ground there and rests
    let o = g.outskirts.as_ref().unwrap().origin;
    let id2 = g.spawn_object(&smokesteel_core::sandbox::OBJECTS[0], g.pl.p + v3(0.0, 1.0, 0.0), 0.0, None).expect("crate");
    let b = g.bodies.iter().position(|b| b.id == id2).unwrap();
    let mut body = g.bodies.remove(b);
    let gx = (o.0 as f32 + 3000.0) * VS;
    let gz = o.2 as f32 * VS + 5.0;
    let h = g.outskirts.as_ref().unwrap().store.terrain.height(gx, gz);
    body.pos = v3(gx, h + 12.0, gz);
    body.sleep = false;
    g.outskirts.as_mut().unwrap().parked.bodies.push(body);
    for _ in 0..240 {
        g.step(1.0 / 60.0);
    }
    let pb = g.outskirts.as_ref().unwrap().parked.bodies.iter().find(|b| b.id == id2).expect("still parked");
    assert!(pb.sleep && (pb.pos.y - h).abs() < 1.0, "parked crate landed: y {:.2}, ground {h:.2}", pb.pos.y);
}

#[test]
fn a_rocket_far_outside_the_window_blows_a_hole_in_a_house() {
    struct House {
        lo: [i32; 3],
        hi: [i32; 3],
    }
    use smokesteel_core::rocket::Rocket;
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.outskirts.as_mut().unwrap().hold = true;
    let os = g.outskirts.as_ref().unwrap();
    let me = os.to_global(g.pl.p);
    // the nearest house that is wholly outside the window
    let st = os.store.terrain.structures.list.iter().filter(|s| s.kind == "house").min_by(|a, b| {
        let d = |s: &smokesteel_core::structures::Structure| v3((s.lo[0] + s.hi[0]) as f32 * 0.5 * VS, 0.0, (s.lo[2] + s.hi[2]) as f32 * 0.5 * VS).dist(v3(me.x, 0.0, me.z));
        d(a).total_cmp(&d(b))
    }).map(|s| (s.lo, s.hi)).unwrap();
    let st = House { lo: st.0, hi: st.1 };
    let (cx, cz) = ((st.lo[0] + st.hi[0]) as f32 * 0.5 * VS, (st.lo[2] + st.hi[2]) as f32 * 0.5 * VS);
    let c = v3(cx, g.outskirts.as_ref().unwrap().store.terrain.height(cx, cz) + 2.0, cz);
    let solid = |g: &Game| {
        let s = &g.outskirts.as_ref().unwrap().store;
        let mut n = 0;
        for y in st.lo[1]..st.hi[1] {
            for z in st.lo[2]..st.hi[2] {
                for x in st.lo[0]..st.hi[0] {
                    if s.cell(x, y, z) != 0 {
                        n += 1;
                    }
                }
            }
        }
        n
    };
    let before = solid(&g);
    // fired from just outside its wall straight at the house's middle (neighbours stand close)
    let from = c + v3((st.hi[0] - st.lo[0]) as f32 * 0.5 * VS + 6.0, 0.5, 0.0);
    let v = (c - from).norm() * 150.0;
    g.rockets.push(Rocket { kind: 0, p: from, v, age: 0.0, trail: 0.0 });
    for _ in 0..120 {
        g.step(1.0 / 60.0);
        if g.rockets.is_empty() {
            break;
        }
    }
    assert!(g.rockets.is_empty(), "rocket went off");
    let after = solid(&g);
    eprintln!("house {} m from the player: {} solid cells before, {} after", c.dist(me) as i32, before, after);
    assert!(before - after > 2000, "a real hole: {} cells gone", before - after);
    assert!(!g.puffs.is_empty(), "smoke where it went off");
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
fn things_thrown_past_the_window_edge_land_on_the_real_ground() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(3);
    g.start(true);
    let def = smokesteel_core::sandbox::OBJECTS.iter().find(|o| o.name == "Rubber ball").expect("ball");
    // throw balls hard in all four directions; each crosses the window edge long before it stops
    let dirs = [v3(1.0, 0.0, 0.0), v3(-1.0, 0.0, 0.0), v3(0.0, 0.0, 1.0), v3(0.0, 0.0, -1.0)];
    let mut ids = Vec::new();
    for d in dirs {
        let id = g.spawn_object(def, g.pl.p + d * 0.8 + v3(0.0, 1.2, 0.0), 0.0, Some(d * 16.0 + v3(0.0, 4.0, 0.0))).expect("ball");
        ids.push(id);
    }
    for _ in 0..60 * 12 {
        g.step(1.0 / 60.0);
    }
    let os = g.outskirts.as_ref().unwrap();
    for id in ids {
        let gp = match g.bodies.iter().find(|b| b.id == id) {
            Some(b) => os.to_global(b.pos),
            None => os.parked.bodies.iter().find(|b| b.id == id).expect("ball kept, not deleted").pos,
        };
        // the stored ground under the ball (structures included)
        let (cx, cz) = ((gp.x / VS).floor() as i32, (gp.z / VS).floor() as i32);
        let cy = (gp.y / VS).floor() as i32 + 40;
        let top = (0..400).map(|k| cy - k).find(|&y| os.store.cell(cx, y, cz) != 0).map(|y| (y + 1) as f32 * VS).expect("ground below");
        assert!(gp.y > top - 0.1 && gp.y < top + 0.6, "ball {id} rests on the ground: y {:.2}, ground {top:.2} at ({:.1}, {:.1})", gp.y, gp.x, gp.z);
    }
}

#[test]
fn flying_down_through_the_ground_leaves_things_where_they_lie() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(4);
    g.start(true);
    let names = ["Rubber ball", "Wood block", "Crate", "Tomato", "Steel ball", "Wood block"];
    let mut ids = Vec::new();
    for (i, n) in names.iter().enumerate() {
        let def = smokesteel_core::sandbox::OBJECTS.iter().find(|o| o.name == *n).unwrap();
        let a = i as f32 * 1.05;
        ids.push(g.spawn_object(def, g.pl.p + v3(a.cos() * 2.0, 0.6, a.sin() * 2.0), 0.0, None).unwrap());
    }
    for _ in 0..240 {
        g.step(1.0 / 60.0);
    }
    let where_is = |g: &Game, id: u32| {
        let os = g.outskirts.as_ref().unwrap();
        match g.bodies.iter().find(|b| b.id == id) {
            Some(b) => Some(os.to_global(b.pos)),
            None => os.parked.bodies.iter().find(|b| b.id == id).map(|b| b.pos),
        }
    };
    let before: Vec<_> = ids.iter().map(|&id| where_is(&g, id).unwrap()).collect();
    g.pl.fly = true;
    for k in 0..400 {
        // down 10 m, a pause, back up
        let dy = if k < 100 { -0.1 } else if k < 200 { 0.0 } else if k < 300 { 0.1 } else { 0.0 };
        g.pl.p.y += dy;
        g.pl.v = smokesteel_core::V3::ZERO;
        g.step(1.0 / 60.0);
        // real time, so the window's background moves land as they would in play
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    g.pl.fly = false;
    for _ in 0..240 {
        g.step(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    for (i, &id) in ids.iter().enumerate() {
        let p = where_is(&g, id).unwrap_or_else(|| panic!("{} was lost", names[i]));
        assert!(p.dist(before[i]) < 0.35, "{} stayed put: {:?} → {:?}", names[i], before[i], p);
    }
}

/// Wood voxels left in the store over the global cell box `lo..hi`.
fn wood_in(g: &smokesteel_core::Game, lo: [i32; 3], hi: [i32; 3]) -> usize {
    let os = g.outskirts.as_ref().unwrap();
    let mut n = 0;
    os.store.read_box(lo, hi, |_, _, _, m| n += (m == WOOD) as usize);
    n
}

#[test]
fn a_fire_left_behind_keeps_burning_in_the_coarse_layer() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(6);
    g.start(true);
    // a 2 x 1.5 x 2 m wood pile on the ground 4 m from the player
    let (px, py, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.y / VS) as i32, (g.pl.p.z / VS) as i32);
    let (x0, z0) = (px + 80, pz - 20);
    let y0 = (0..NY).rev().find(|&y| g.world.solid(x0, y, z0)).unwrap() + 1;
    assert!(y0 > 0 && y0 + 30 < NY, "pile fits the window ({y0}, feet {py})");
    for y in y0..y0 + 30 {
        for z in z0..z0 + 40 {
            for x in x0..x0 + 40 {
                g.world.set(x, y, z, WOOD);
            }
        }
    }
    // set its whole underside alight
    for z in z0..z0 + 40 {
        for x in x0..x0 + 40 {
            for (x, z) in [(x, z)] {
                let k = idx(x, y0, z);
                g.fires.insert(k, 7.0);
                g.heat.insert(k, 400.0);
            }
        }
    }
    for _ in 0..60 * 4 {
        g.step(1.0 / 60.0);
    }
    assert!(!g.fires.is_empty(), "pile burning");
    let o = g.outskirts.as_ref().unwrap().origin;
    let (lo, hi) = ([x0 + o.0, y0 + o.1, z0 + o.2], [x0 + o.0 + 40, y0 + o.1 + 30, z0 + o.2 + 40]);
    // walk away: the window moves 150 m off, the fire goes coarse
    g.outskirts.as_mut().unwrap().hold = true;
    g.move_window((o.0 + 3000, o.1, o.2));
    let os = g.outskirts.as_ref().unwrap();
    assert!(os.coarse.burning() > 0, "the fire went coarse");
    let w0 = wood_in(&g, lo, hi);
    println!("stored wood when it left: {w0} of 48000, coarse cells {}", os.coarse.burning());
    let mut peak = 0;
    for s in 0..60 * 90 {
        g.step(1.0 / 60.0);
        peak = peak.max(g.outskirts.as_ref().unwrap().coarse.burning());
        if s % 600 == 0 {
            let os = g.outskirts.as_ref().unwrap();
            println!("t {:>3}s  coarse cells {:>3}  wood {:>5}  removed {}", s / 60, os.coarse.burning(), wood_in(&g, lo, hi), os.coarse.removed);
        }
    }
    let w1 = wood_in(&g, lo, hi);
    assert!(w1 < w0 / 5, "the pile burnt down while away: {w0} → {w1}");
    assert!(peak >= 6, "fire spread through the pile's cells (peak {peak})");
    // come back: the store's charred pile is what the window shows
    g.move_window(o);
    let mut left = 0;
    for y in y0..y0 + 30 {
        for z in z0..z0 + 40 {
            for x in x0..x0 + 40 {
                left += (g.world.mat[idx(x, y, z)] == WOOD) as usize;
            }
        }
    }
    assert!(left <= w1, "window shows the burnt pile: {left} wood (store {w1})");
}

#[test]
fn coming_back_to_a_coarse_fire_lights_it_again() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(7);
    g.start(true);
    let (px, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.z / VS) as i32);
    let (x0, z0) = (px + 80, pz - 20);
    let y0 = (0..NY).rev().find(|&y| g.world.solid(x0, y, z0)).unwrap() + 1;
    for y in y0..y0 + 30 {
        for z in z0..z0 + 40 {
            for x in x0..x0 + 40 {
                g.world.set(x, y, z, WOOD);
            }
        }
    }
    for z in z0..z0 + 40 {
        for x in x0..x0 + 40 {
            let k = idx(x, y0, z);
            g.fires.insert(k, 7.0);
            g.heat.insert(k, 400.0);
        }
    }
    for _ in 0..60 * 3 {
        g.step(1.0 / 60.0);
    }
    let o = g.outskirts.as_ref().unwrap().origin;
    g.outskirts.as_mut().unwrap().hold = true;
    g.move_window((o.0 + 3000, o.1, o.2));
    for _ in 0..60 * 12 {
        g.step(1.0 / 60.0);
    }
    assert!(g.outskirts.as_ref().unwrap().coarse.burning() > 0, "still burning while away");
    g.move_window(o);
    let lit = g.fires.keys().filter(|&&k| {
        let (x, y, z) = smokesteel_core::world::xyz(k);
        x >= x0 && x < x0 + 40 && z >= z0 && z < z0 + 40 && y >= y0 && y < y0 + 30
    }).count();
    assert!(lit > 50, "the pile is alight again in the window ({lit} burning voxels)");
    assert_eq!(g.outskirts.as_ref().unwrap().coarse.burning(), 0, "cells the window covers went back to the full fire");
    for _ in 0..60 * 3 {
        g.step(1.0 / 60.0);
    }
    assert!(!g.fires.is_empty(), "and keeps burning with the full fire");
}

#[test]
fn a_burning_crate_left_behind_burns_down() {
    use smokesteel_core::{v3, Game};
    let mut g = Game::new_outskirts(8);
    g.start(true);
    let def = smokesteel_core::sandbox::OBJECTS.iter().find(|o| o.name == "Crate").unwrap();
    let id = g.spawn_object(def, g.pl.p + v3(2.0, 0.5, 0.0), 0.0, None).unwrap();
    for _ in 0..120 {
        g.step(1.0 / 60.0);
    }
    let b = g.bodies.iter_mut().find(|b| b.id == id).unwrap();
    let n0 = b.gm.iter().filter(|&&m| m != 0).count();
    let some: Vec<usize> = (0..b.gm.len()).filter(|&k| b.gm[k] != 0).take(20).collect();
    for k in some {
        b.fire.insert(k, 7.0);
    }
    let o = g.outskirts.as_ref().unwrap().origin;
    g.outskirts.as_mut().unwrap().hold = true;
    g.move_window((o.0 + 3000, o.1, o.2));
    assert!(g.outskirts.as_ref().unwrap().parked.bodies.iter().any(|b| b.id == id), "parked");
    for _ in 0..60 * 60 {
        g.step(1.0 / 60.0);
    }
    g.move_window(o);
    let n1 = g.bodies.iter().filter(|b| b.id == id || b.age > 0.0).map(|b| b.gm.iter().filter(|&&m| m != 0).count()).sum::<usize>();
    let burning = g.bodies.iter().any(|b| !b.fire.is_empty());
    println!("crate voxels {n0} → {n1}, still burning {burning}");
    assert!(n1 < n0 / 2, "the crate burnt while away: {n0} → {n1} voxels");
}

#[test]
fn heat_left_behind_cools_and_comes_back() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(6);
    g.start(true);
    let (px, pz) = ((g.pl.p.x / VS) as i32, (g.pl.p.z / VS) as i32);
    let y = (0..NY).rev().find(|&y| g.world.solid(px + 40, y, pz)).unwrap();
    let k = idx(px + 40, y, pz);
    g.heat.insert(k, 800.0);
    let o = g.outskirts.as_ref().unwrap().origin;
    g.outskirts.as_mut().unwrap().hold = true;
    g.move_window((o.0 + 3000, o.1, o.2));
    assert!(g.outskirts.as_ref().unwrap().far.heat.cells.len() >= 1, "the hot cell went far");
    for _ in 0..60 * 20 {
        g.step(1.0 / 60.0);
    }
    g.move_window(o);
    let e = g.heat.get(&k).copied().unwrap_or(g.ambient);
    assert!(e < 700.0 && e > g.ambient + 50.0, "came back cooler but still hot: {e}");
}

#[test]
fn gas_left_behind_drifts_and_comes_back() {
    use smokesteel_core::gas::gas::CO2;
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(6);
    g.start(true);
    g.wind = smokesteel_core::math::v3(0.0, 0.0, 0.0);
    let p = g.pl.p + smokesteel_core::math::v3(2.0, 0.5, 0.0);
    for _ in 0..20 {
        g.emit_gas(p, CO2, 400.0, 0.0);
    }
    for _ in 0..30 {
        g.step(1.0 / 60.0);
    }
    let o = g.outskirts.as_ref().unwrap().origin;
    g.outskirts.as_mut().unwrap().hold = true;
    g.move_window((o.0 + 3000, o.1, o.2));
    let far: f32 = g.outskirts.as_ref().unwrap().far.gas.cells.values().map(|l| l[CO2 as usize]).sum();
    assert!(far > 2000.0, "the gas went far: {far} L");
    for _ in 0..60 * 5 {
        g.step(1.0 / 60.0);
    }
    g.move_window(o);
    for _ in 0..12 {
        g.step(1.0 / 60.0);
    }
    assert!(g.gas.total[CO2 as usize] > 500.0, "gas back in the window: {} L", g.gas.total[CO2 as usize]);
}

#[test]
fn water_left_behind_flows_and_comes_back() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(6);
    g.start(true);
    let c = g.pl.p + smokesteel_core::math::v3(3.0, 1.0, 0.0);
    for i in 0..400 {
        let o = smokesteel_core::math::v3((i % 10) as f32 * 0.05, (i / 100) as f32 * 0.05, ((i / 10) % 10) as f32 * 0.05);
        g.water.add(c + o, smokesteel_core::math::V3::ZERO);
    }
    for _ in 0..60 {
        g.step(1.0 / 60.0);
    }
    let n0 = g.water.n;
    let o = g.outskirts.as_ref().unwrap().origin;
    g.outskirts.as_mut().unwrap().hold = true;
    g.move_window((o.0 + 3000, o.1, o.2));
    assert_eq!(g.water.n, 0, "all water left the window");
    let fw = &g.outskirts.as_ref().unwrap().far.water;
    let litres: f32 = fw.cells.values().map(|p| p.litres).sum();
    assert!(!fw.cells.is_empty() && litres > 0.0, "it became far puddles ({} drops, parked {})", n0, g.outskirts.as_ref().unwrap().parked.drops.len());
    for _ in 0..60 * 3 {
        g.step(1.0 / 60.0);
    }
    g.move_window(o);
    assert!(g.water.n > 0, "puddles came back as drops");
    assert!(g.water.n as f32 <= n0 as f32 * 1.5 + 10.0, "no water made: {} → {}", n0, g.water.n);
}

#[test]
fn a_slab_whose_legs_burn_away_falls_outside_the_window() {
    use smokesteel_core::Game;
    let mut g = Game::new_outskirts(6);
    g.start(true);
    let o = g.outskirts.as_ref().unwrap().origin;
    let (x0, z0) = (o.0 + 3000, o.2);
    let os = g.outskirts.as_mut().unwrap();
    let gy = (os.store.terrain.height(x0 as f32 * VS, z0 as f32 * VS) / VS) as i32 + 4;
    // a table: two 4×4 legs 3 m tall and a 2 m slab on top, standing on a concrete pad
    os.store.edit_box([x0 - 4, gy - 6, z0 - 4], [x0 + 44, gy, z0 + 44], |_, _, _, _| CONCRETE);
    os.store.edit_box([x0, gy, z0], [x0 + 40, gy + 64, z0 + 40], |x, y, z, m| {
        let leg = (x < x0 + 4 || x >= x0 + 36) && z < z0 + 4;
        if y >= gy + 60 || leg { WOOD } else if y < gy + 60 { m * 0 } else { m }
    });
    let slab_before = { let mut n = 0; os.store.read_box([x0, gy + 60, z0], [x0 + 40, gy + 64, z0 + 40], |_, _, _, m| n += (m == WOOD) as u32); n };
    assert!(slab_before > 6000, "slab built ({slab_before})");
    // the legs burn away
    os.store.edit_box([x0, gy, z0], [x0 + 40, gy + 60, z0 + 40], |_, _, _, _| 0);
    os.collapse.mark([x0 + 20, gy + 30, z0 + 20], gy);
    let mut os = g.outskirts.take().unwrap();
    for _ in 0..20_000 {
        g.collapse_step_for_test(&mut os);
        if !os.collapse.busy() {
            break;
        }
    }
    let (mut high, mut low) = (0u32, 0u32);
    os.store.read_box([x0, gy + 60, z0], [x0 + 40, gy + 64, z0 + 40], |_, _, _, m| high += (m == WOOD) as u32);
    os.store.read_box([x0, gy, z0], [x0 + 40, gy + 8, z0 + 40], |_, _, _, m| low += (m == WOOD) as u32);
    assert_eq!(os.collapse.falls, 1, "one collapse");
    assert_eq!(high, 0, "nothing left up where the slab was");
    assert!(low >= slab_before * 9 / 10, "the slab landed on the pad: {low} of {slab_before}");
    g.outskirts = Some(os);
}
