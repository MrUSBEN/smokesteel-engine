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
