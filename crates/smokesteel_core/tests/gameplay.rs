//! Headless gameplay checks: each tool does to each material what the prototype does.

use smokesteel_core::material::id::*;
use smokesteel_core::math::{v3, V3};
use smokesteel_core::tools::*;
use smokesteel_core::world::{idx, NX, NY, NZ};
use smokesteel_core::{Game, Key};

const DT: f32 = 1.0 / 60.0;

fn game() -> Game {
    let mut g = Game::new(1);
    g.start(true);
    g
}

/// Stand at (x, z) metres and look at point t.
fn stand_and_aim(g: &mut Game, x: f32, z: f32, t: V3) {
    g.pl.p = v3(x, 0.2, z);
    g.pl.v = V3::ZERO;
    g.pl.eye = 0.2;
    g.pl.ground = true;
    for _ in 0..3 {
        let e = v3(g.pl.p.x, g.pl.eye + g.pl.h - 0.1, g.pl.p.z);
        let d = (t - e).norm();
        g.pl.yaw = (-d.x).atan2(-d.z);
        g.pl.pitch = d.y.asin();
        g.step(DT);
    }
}

fn count(g: &Game, m: u8) -> usize {
    g.world.mat.iter().filter(|&&v| v == m).count()
}
fn count_box(g: &Game, m: u8, x0: i32, x1: i32, y0: i32, y1: i32, z0: i32, z1: i32) -> usize {
    let mut n = 0;
    for y in y0..y1.min(NY) {
        for z in z0..z1.min(NZ) {
            for x in x0..x1.min(NX) {
                if g.world.mat[idx(x, y, z)] == m {
                    n += 1;
                }
            }
        }
    }
    n
}

fn hold_fire(g: &mut Game, secs: f32) {
    g.mouse_down(0);
    let n = (secs / DT) as i32;
    for _ in 0..n {
        g.step(DT);
    }
    g.mouse_up(0);
}
fn run(g: &mut Game, secs: f32) {
    for _ in 0..(secs / DT) as i32 {
        g.step(DT);
    }
}

#[test]
fn camera_starts_like_prototype() {
    let g = Game::new(1);
    assert!((g.cam_pos - v3(4.85, 1.8, 1.4)).len() < 1e-4, "{:?}", g.cam_pos);
    assert!(g.cam_dir.z > 0.99, "yaw pi looks down +z: {:?}", g.cam_dir);
}

#[test]
fn crowbar_shatters_the_shop_window() {
    let mut g = game();
    let before = count(&g, GLASS);
    stand_and_aim(&mut g, 1.2, 6.2, v3(1.2, 1.3, 7.25));
    g.select(CROWBAR);
    hold_fire(&mut g, 0.4);
    let shop_glass = count_box(&g, GLASS, 8, 40, 0, 60, 140, 150);
    assert_eq!(shop_glass, 0, "whole pane shatters");
    assert!(count(&g, GLASS) < before);
}

#[test]
fn crowbar_cannot_break_brick_but_sledge_can() {
    let mut g = game();
    // storeroom front wall at z 144..148, x 80..112
    let t = v3(4.8, 1.0, 7.2);
    stand_and_aim(&mut g, 4.8, 6.3, t);
    let b0 = count(&g, BRICK);
    g.select(CROWBAR);
    hold_fire(&mut g, 0.5);
    assert_eq!(count(&g, BRICK), b0, "crowbar only cracks brick");
    g.select(SLEDGE);
    hold_fire(&mut g, 1.2);
    let b1 = count(&g, BRICK);
    assert!(b1 < b0 - 50, "sledge knocks brick out: {b0} -> {b1}");
}

#[test]
fn sledge_dents_thin_sheet_without_losing_metal() {
    let mut g = game();
    // container front panel: x 116..148, z 144, y 4..47 (thin sheet, 1 cell)
    let t = v3(6.6, 1.2, 7.225);
    stand_and_aim(&mut g, 6.6, 6.0, t);
    let m0 = count(&g, THIN_SHEET);
    g.select(SLEDGE);
    hold_fire(&mut g, 0.7);
    let sid = g.world.owner[idx(132, 24, 144)].max(g.world.owner[idx(132, 24, 145)]);
    let deepest = g.sheets.list.iter().map(|s| s.d.iter().fold(0f32, |a, &d| a.max(d.abs()))).fold(0f32, f32::max);
    assert!(deepest >= 2.0, "dent depth {deepest}, sheet {sid}");
    let m1 = count(&g, THIN_SHEET);
    assert!(m1 + 5 >= m0, "metal is redrawn, not removed ({m0} -> {m1})");
}

#[test]
fn torch_melts_thin_sheet_but_not_armor() {
    let mut g = game();
    stand_and_aim(&mut g, 6.6, 6.4, v3(6.6, 1.2, 7.225));
    let m0 = count(&g, THIN_SHEET);
    g.select(TORCH);
    hold_fire(&mut g, 1.5);
    assert!(count(&g, THIN_SHEET) < m0, "torch melts thin sheet");
    // armored safe: x 208..226, z 120..138, front plate z 120..123
    let mut g = game();
    stand_and_aim(&mut g, 10.85, 5.4, v3(10.85, 0.6, 6.05));
    let a0 = count(&g, ARMOR);
    g.select(TORCH);
    hold_fire(&mut g, 3.0);
    assert_eq!(count(&g, ARMOR), a0, "torch cannot melt armor");
    g.select(LANCE);
    hold_fire(&mut g, 4.0);
    assert!(count(&g, ARMOR) < a0, "lance melts armor");
}

#[test]
fn pipe_bomb_blows_concrete() {
    let mut g = game();
    // bunker front wall x 152..184, z 144..150
    stand_and_aim(&mut g, 8.4, 6.6, v3(8.4, 0.22, 7.2));
    let c0 = count(&g, CONCRETE);
    g.select(BOMB);
    g.mouse_down(0);
    g.step(DT);
    g.mouse_up(0);
    run(&mut g, 0.35);
    // move away so the camera survives, wait for the fuse
    g.pl.p = v3(8.4, 0.2, 2.0);
    run(&mut g, 3.5);
    assert!(count(&g, CONCRETE) < c0 - 200, "bomb removes concrete: {} -> {}", c0, count(&g, CONCRETE));
}

#[test]
fn knocking_out_a_pillar_drops_the_slab_as_a_body() {
    let mut g = game();
    // right pillar x 172..180, z 72..80; remove it directly then let stability run
    for y in 4..40 {
        for z in 72..80 {
            for x in 172..180 {
                let i = idx(x, y, z);
                g.world.clear_cell(i);
            }
        }
    }
    run(&mut g, 0.3);
    assert!(!g.bodies.is_empty(), "overhanging slab became a loose body");
    let big = g.bodies.iter().map(|b| b.m).fold(0.0, f32::max);
    assert!(big > 500.0, "slab body mass {big}");
    let y0 = g.bodies.iter().find(|b| b.m == big).unwrap().pos.y;
    run(&mut g, 1.5);
    let y1 = g.bodies.iter().find(|b| b.m == big).map_or(-9.0, |b| b.pos.y);
    assert!(y1 < y0 - 0.2, "it falls: {y0} -> {y1}");
}

#[test]
fn looting_needs_an_opening_and_pays() {
    let mut g = game();
    // shop window jewels at x 14..18, y 14..18, z 162..166 (behind the glass)
    stand_and_aim(&mut g, 0.8, 6.2, v3(0.825, 0.825, 8.2));
    g.key_down(Key::E);
    g.key_up(Key::E);
    assert_eq!(g.money, 0, "glass is in the way");
    g.select(CROWBAR);
    stand_and_aim(&mut g, 0.8, 6.2, v3(0.8, 1.0, 7.25));
    hold_fire(&mut g, 0.4);
    stand_and_aim(&mut g, 0.8, 6.9, v3(0.825, 0.825, 8.2));
    g.key_down(Key::E);
    assert!(g.money > 0, "looted jewels: ${}", g.money);
}

#[test]
fn rifle_fmj_holes_thin_sheet_and_only_scratches_armor() {
    let mut g = game();
    // metal lab: thin sheet panel x 222..240, z 80 (k=1); armor panel x 266..284, z 80..83
    stand_and_aim(&mut g, 11.55, 3.0, v3(11.55, 1.2, 4.0));
    let s0 = count(&g, THIN_SHEET);
    g.select(RIFLE);
    hold_fire(&mut g, 0.2);
    assert!(count(&g, THIN_SHEET) < s0, "FMJ punches thin sheet");
    stand_and_aim(&mut g, 13.75, 3.0, v3(13.75, 1.2, 4.0));
    let a0 = count(&g, ARMOR);
    hold_fire(&mut g, 0.3);
    assert_eq!(count(&g, ARMOR), a0, "FMJ does not hole armor");
    g.ammo_ap = true;
    let p0 = count(&g, STEEL_PLATE);
    stand_and_aim(&mut g, 12.65, 3.0, v3(12.65, 1.2, 4.0));
    hold_fire(&mut g, 0.2);
    assert!(count(&g, STEEL_PLATE) < p0, "AP punches steel plate");
}

#[test]
fn water_stays_in_the_tank() {
    let mut g = game();
    let n0 = g.water.n;
    assert!(n0 > 1000, "water filled: {n0}");
    run(&mut g, 3.0);
    // tank inner x 21..31 cells, z 31..41
    let inside = (0..g.water.n).filter(|&i| {
        let p = g.water.p[i];
        let (x, _, z) = p.cell();
        ((21..31).contains(&x) && (31..41).contains(&z)) || ((41..51).contains(&x) && (31..41).contains(&z))
    });
    let k = inside.count();
    assert!(k as f32 > g.water.n as f32 * 0.98 && g.water.n == n0, "{k} of {} inside, started {n0}", g.water.n);
}

#[test]
fn player_walks_and_is_stopped_by_walls() {
    let mut g = game();
    g.pl.p = v3(4.85, 0.2, 1.4);
    g.pl.yaw = std::f32::consts::PI; // facing +z
    g.key_down(Key::W);
    run(&mut g, 1.0);
    assert!(g.pl.p.z > 2.6 && g.pl.p.z < 2.8, "walked forward until the vault wall: {:?}", g.pl.p);
    g.key_up(Key::W);
    g.pl.yaw = 0.0; // facing -z toward the bedrock wall at z 0.1
    g.key_down(Key::W);
    run(&mut g, 3.0);
    assert!(g.pl.p.z > 0.1 + 0.2 && g.pl.ground, "stopped by the wall: {:?}", g.pl.p);
}

#[test]
fn shop_buys_tools() {
    let mut g = Game::new(1);
    g.start(false);
    g.money = 500;
    assert!(!g.buy(TORCH + 3), "too expensive");
    assert!(g.buy(SLEDGE));
    assert_eq!(g.money, 350);
    assert_eq!(g.cur, SLEDGE);
}

#[test]
fn water_keeps_its_volume() {
    // a settled column must not squash: mean height in the tall tank stays within 10% of the fill
    let mut g = game();
    let tank2 = |g: &Game| {
        let ys: Vec<f32> = (0..g.water.n).map(|i| g.water.p[i]).filter(|p| (41..51).contains(&p.cell().0) && (31..41).contains(&p.cell().2)).map(|p| p.y).collect();
        ys.iter().sum::<f32>() / ys.len() as f32
    };
    let y0 = tank2(&g);
    run(&mut g, 4.0);
    let y1 = tank2(&g);
    assert!(y1 > y0 * 0.9, "mean water height {y0:.3} -> {y1:.3}");
}

#[test]
fn water_gun_sprays() {
    let mut g = game();
    g.start(true);
    g.select(smokesteel_core::tools::HOSE);
    let n0 = g.water.n;
    g.mouse_down(0);
    run(&mut g, 1.0);
    g.mouse_up(0);
    assert!(g.water.n > n0 + 300, "sprayed {} particles", g.water.n - n0);
    assert!(g.hiss.0 == 0.0 || g.spray_on, "hiss follows the spray");
}
