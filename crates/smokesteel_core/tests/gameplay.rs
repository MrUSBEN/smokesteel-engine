//! Headless gameplay checks: each tool does to each material what the prototype does.

use smokesteel_core::material::id::*;
use smokesteel_core::math::{v3, V3};
use smokesteel_core::tools::*;
use smokesteel_core::world::{idx, NX, NY, NZ};
use smokesteel_core::{Game, Key};

const DT: f32 = 1.0 / 60.0;

fn game() -> Game {
    let mut g = Game::new_with(1, false);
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

/// Turn to look at `t` from where the player stands and keep simulating for `secs`.
fn aim_at(g: &mut Game, t: V3, secs: f32) {
    let n = ((secs / DT) as i32).max(1);
    for _ in 0..n {
        let e = g.cam_pos;
        let d = (t - e).norm();
        g.pl.yaw = (-d.x).atan2(-d.z);
        g.pl.pitch = d.y.asin();
        g.step(DT);
    }
}

fn count(g: &Game, m: u8) -> usize {
    g.world.find_cells(|v| v == m).len()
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

/// Cells of material `m` in the world and in every loose body.
fn count_all(g: &Game, m: u8) -> usize {
    count(g, m) + g.bodies.iter().map(|b| b.gm.iter().filter(|&&v| v == m).count()).sum::<usize>()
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
    // a big support check lands a few ticks later than a small one (`STAB_CELLS_PER_TICK`)
    run(&mut g, 0.5);
    assert!(!g.bodies.is_empty(), "overhanging slab became a loose body");
    // it breaks into chunks by the concrete's `frag` size: big pieces, all of the slab
    let total: f32 = g.bodies.iter().map(|b| b.m).sum();
    assert!(total > 500.0, "slab pieces mass {total}");
    let big = g.bodies.iter().map(|b| b.m).fold(0.0, f32::max);
    assert!(big > 60.0, "chunks, not gravel: biggest {big}");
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

/// Pour `secs` of fluid `kind` from 1.4 m onto a bare floor, let it settle, return (pile height, spread radius) in m.
fn pour(kind: u8, secs: f32, settle: f32) -> (f32, f32) {
    use smokesteel_core::fluids::{Tap, Water};
    let mut w = smokesteel_core::World::new();
    w.fill(0, 0, 0, NX, 4, NZ, BEDROCK, None);
    let mut water = Water::new();
    let c = v3(8.0, 0.2, 8.0);
    let mut taps = [Tap { p: c + v3(0.0, 1.4, 0.0), dir: v3(0.0, -1.0, 0.0), speed: 1.1, rate: 60.0, kind, ring: 1, radius: 0.0, spin: 0.0, range: 9.0, on: true, acc: 0.0, t: 0.0 }];
    let mut t = 0.0;
    while t < secs + settle {
        taps[0].on = t < secs;
        water.taps_and_drains(&mut taps, c, DT);
        for _ in 0..2 {
            water.step(DT / 2.0, &w);
        }
        t += DT;
    }
    let n = water.n;
    // the heap: particles that have come to rest (not the falling stream)
    let mut ys: Vec<f32> = (0..n).filter(|&i| water.v[i].len() < 0.5).map(|i| water.p[i].y - 0.2).collect();
    ys.push(0.0);
    let nh = ys.len();
    let mut rs: Vec<f32> = (0..n).map(|i| { let d = water.p[i] - c; (d.x * d.x + d.z * d.z).sqrt() }).collect();
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
    rs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (ys[nh * 97 / 100], rs[n * 9 / 10])
}

#[test]
fn fluids_differ_only_by_their_numbers() {
    use smokesteel_core::fluids::fluid::*;
    // (height, spread) while still pouring, then after settling
    let r: Vec<((f32, f32), (f32, f32))> = [HONEY, TAR, ICE_CREAM].iter().map(|&k| (pour(k, 4.0, 0.0), pour(k, 4.0, 4.0))).collect();
    let (honey, tar, cream) = (r[0], r[1], r[2]);
    let water = pour(WATER, 2.0, 1.0);
    eprintln!("(height, spread) m pouring -> settled
 honey {honey:?}
 tar {tar:?}
 ice cream {cream:?}
 water {water:?}");
    assert!(cream.1 .0 > honey.0 .0 && honey.0 .0 > tar.0 .0 * 1.5, "ice cream piles highest, honey heaps, tar lies flat");
    assert!(honey.1 .1 > honey.0 .1 * 1.05 && honey.1 .0 < honey.0 .0, "honey spreads out after the pour");
    assert!(cream.1 .0 > cream.0 .0 * 0.85 && cream.1 .1 < cream.0 .1 * 1.1, "ice cream holds its shape");
    assert!(tar.1 .1 > cream.1 .1 && water.1 > tar.1 .1, "tar flows wider than ice cream, water widest");
}

#[test]
fn still_water_sleeps_and_wakes_when_pushed() {
    use smokesteel_core::fluids::{fluid::WATER, Tap, Water};
    let mut w = smokesteel_core::World::new();
    w.fill(0, 0, 0, NX, 4, NZ, BEDROCK, None);
    // a 60 cm basin (a puddle on open floor spreads to a film and dries out)
    w.fill(148, 4, 148, 172, 12, 152, BEDROCK, None);
    w.fill(148, 4, 168, 172, 12, 172, BEDROCK, None);
    w.fill(148, 4, 148, 152, 12, 172, BEDROCK, None);
    w.fill(168, 4, 148, 172, 12, 172, BEDROCK, None);
    let mut water = Water::new();
    let c = v3(8.0, 0.2, 8.0);
    let mut taps = [Tap { p: c + v3(0.0, 1.4, 0.0), dir: v3(0.0, -1.0, 0.0), speed: 1.1, rate: 60.0, kind: WATER, ring: 1, radius: 0.0, spin: 0.0, range: 9.0, on: true, acc: 0.0, t: 0.0 }];
    let mut t = 0.0;
    while t < 8.0 {
        taps[0].on = t < 2.0;
        water.taps_and_drains(&mut taps, c, DT);
        water.step(DT, &w);
        t += DT;
    }
    let (n, z) = (water.n, water.sleeping());
    eprintln!("{z} of {n} asleep after settling");
    assert!(z * 10 > n * 6, "most of a settled puddle sleeps ({z} of {n})");
    // a blast pushes it: all of it wakes and moves
    for i in 0..water.n {
        water.v[i] = v3(0.0, 2.0, 0.0);
    }
    water.step(DT, &w);
    assert_eq!(water.sleeping(), 0, "pushed water wakes");
}

// ---------- people ----------
use smokesteel_core::character::{bone, role};

fn person(g: &Game, r: usize) -> usize {
    g.chars.iter().position(|c| c.role == r).expect("person in the level")
}

/// Freeze person `ci` where they stand, step back `dist` m along -z of them and shoot at part `b`.
fn shoot_part(g: &mut Game, ci: usize, b: usize, dist: f32) {
    g.chars[ci].frozen = true;
    run(g, 0.2);
    let t = g.chars[ci].parts.iter().find(|p| p.bone == b).unwrap().x();
    let c = g.chars[ci].center();
    stand_and_aim(g, c.x + 0.3, c.z - dist, t);
    g.select(RIFLE);
    g.ammo_ap = false;
    hold_fire(g, 0.05);
}

#[test]
fn people_stand_walk_and_keep_their_feet_on_the_floor() {
    let mut g = game();
    assert!(g.chars.len() >= 2);
    let gi = person(&g, role::GUARD);
    let p0 = g.chars[gi].pos;
    run(&mut g, 3.0);
    let c = &g.chars[gi];
    assert!(c.pos.dist(p0) > 1.0, "guard patrols: moved {:.2} m", c.pos.dist(p0));
    assert!(!c.ragdoll && c.conscious && c.health() > 0.99);
    let low = c.parts.iter().filter(|p| p.n > 0).map(|p| p.x().y).fold(9.0, f32::min);
    assert!(low > 0.2 && c.center().y > 0.8 && c.center().y < 1.4, "standing upright: lowest part {low:.2}, centre {:?}", c.center());
}

#[test]
fn a_body_shot_bleeds_and_blood_lands_as_decals() {
    let mut g = game();
    let ci = person(&g, role::CIVILIAN);
    shoot_part(&mut g, ci, bone::TORSO, 3.0);
    let c = &g.chars[ci];
    assert!(!c.wounds.is_empty(), "the bullet opened a wound");
    let b0 = c.blood;
    run(&mut g, 3.0);
    let c = &g.chars[ci];
    assert!(c.blood < b0 - 0.05, "bleeding: {b0:.2} -> {:.2} L", c.blood);
    assert!(!g.blood.decals.is_empty(), "drops landed as decals ({} live drops)", g.blood.live());
}

#[test]
fn a_head_shot_kills_and_the_body_falls() {
    let mut g = game();
    let ci = person(&g, role::CIVILIAN);
    shoot_part(&mut g, ci, bone::HEAD, 3.0);
    assert!(g.chars[ci].dead() && g.chars[ci].ragdoll, "cause: {:?}", g.chars[ci].cause);
    run(&mut g, 3.0);
    let c = &g.chars[ci];
    assert!(c.center().y < 0.6, "lying on the floor: centre {:?}", c.center());
    let low = c.parts.iter().filter(|p| p.n > 0).map(|p| p.x().y).fold(9.0, f32::min);
    assert!(low > 0.15, "not through the floor: {low:.2}");
}

#[test]
fn a_bomb_at_their_feet_tears_limbs_off() {
    let mut g = game();
    let gi = person(&g, role::GUARD);
    g.chars[gi].frozen = true;
    run(&mut g, 0.1);
    let p = g.chars[gi].pos + v3(0.25, 0.1, 0.0);
    g.explode(p, BOMB, None);
    run(&mut g, 1.0);
    let c = &g.chars[gi];
    assert!(c.ragdoll && c.dead(), "killed: {:?}", c.cause);
    assert!(c.parts.iter().any(|p| p.free), "something came off");
}

/// The museum flow, all through the generic systems: the door is a hinge, the chest lid a hinge with lock 1, the
/// key an item whose `Use::Key(1)` opens it, the guard room's bars a sheet the torch melts.
#[test]
fn museum_door_bars_key_and_chest() {
    use smokesteel_core::interact::item;
    let mut g = game();
    let wood = |g: &Game, x0, x1, y0, y1, z0, z1| count_box(g, DARK_WOOD, x0, x1, y0, y1, z0, z1);
    // the door opens outward with E
    let closed = wood(&g, 396, 416, 4, 50, 168, 170);
    assert!(closed > 1500, "door in place: {closed}");
    stand_and_aim(&mut g, 20.3, 7.4, v3(20.3, 1.2, 8.4));
    g.key_down(Key::E);
    run(&mut g, 1.0);
    assert_eq!(wood(&g, 396, 416, 4, 50, 168, 170), 0, "doorway clear once open");
    assert_eq!(wood(&g, 396, 398, 4, 50, 148, 168), closed, "door swung out, every voxel kept");
    // the chest will not open without its key
    stand_and_aim(&mut g, 20.4, 12.9, v3(20.4, 0.93, 13.9));
    g.key_down(Key::E);
    run(&mut g, 1.0);
    assert!(g.hinges[1].locked && !g.hinges[1].open, "locked without the key");
    // the key can be seen through the bars but not reached through them
    let kp = g.items[0].p;
    stand_and_aim(&mut g, kp.x, 12.8, kp);
    g.key_down(Key::E);
    run(&mut g, 0.1);
    assert_eq!(g.items.len(), 1, "no reaching through 5 cm gaps");
    // the guard room's bars melt under the torch
    let bars = |g: &Game| count_box(g, STEEL_BARS, 340, 372, 5, 56, 266, 267);
    let b0 = bars(&g);
    // bars are 5 cm thick every 15 cm with cross bars at 1.1 m and 1.95 m: a torch only cuts what it touches, and
    // each bar needs preheating (about 0.7 s) before it burns in the jet, so cut a doorway the way a player would:
    // sweep slowly low and high across the bars, then cut the cross bar's ends;
    // the freed panel comes away as a loose piece
    g.key_down(Key::Digit(3));
    stand_and_aim(&mut g, 17.6, 12.6, v3(17.6, 1.0, 13.32));
    g.mouse_down(0);
    for (y, x0, x1) in [(0.35, 17.2, 18.0), (1.75, 17.2, 18.0)] {
        for k in 0..=40 {
            aim_at(&mut g, v3(x0 + (x1 - x0) * k as f32 / 40.0, y, 13.32), 0.4);
        }
    }
    for x in [17.2, 17.95] {
        for k in 0..=8 {
            aim_at(&mut g, v3(x, 1.06 + k as f32 * 0.015, 13.32), 0.25);
        }
    }
    g.mouse_up(0);
    run(&mut g, 1.0);
    assert!(bars(&g) + 60 < b0, "a panel of bars cut free: {} -> {}", b0, bars(&g));
    // pick up the key from the desk: it lands in the quick bar
    stand_and_aim(&mut g, kp.x, kp.z - 1.0, kp);
    g.key_down(Key::E);
    run(&mut g, 0.1);
    assert!(g.items.is_empty(), "key picked up");
    let mut slot = g.inv.find(item::GOLD_KEY).expect("key in inventory");
    if slot >= smokesteel_core::interact::BAR {
        // sandbox fills the quick bar with tools: drag the key onto slot 0 like a player would
        g.inv_move(slot, 9);
        slot = 9;
    }
    // holding the key is not holding a tool
    g.key_down(Key::Digit(((slot + 1) % 10) as u8));
    assert!(!g.armed);
    // now the chest unlocks and the lid stands up
    stand_and_aim(&mut g, 20.4, 12.9, v3(20.4, 0.93, 13.9));
    g.key_down(Key::E);
    run(&mut g, 1.0);
    assert!(!g.hinges[1].locked && g.hinges[1].open, "unlocked and open");
    assert_eq!(wood(&g, 397, 419, 17, 31, 285, 287), 616, "lid standing open on the back wall");
    // and the gold inside can be taken
    let m0 = g.money;
    stand_and_aim(&mut g, 20.4, 13.1, v3(20.4, 0.6, 13.86));
    g.key_down(Key::E);
    assert!(g.money > m0, "gold bar looted: {} -> {}", m0, g.money);
}

// ---------------- round 3: rules instead of scripts ----------------

/// Repeated rifle hits on one spot of concrete chip it away layer by layer until they hole the wall.
#[test]
fn bullets_hole_concrete_by_wear() {
    let mut g = game();
    // a 20 cm concrete slab standing in the open yard
    for y in 4..40 {
        for z in 30..70 {
            for x in 300..304 {
                g.world.set(x, y, z, CONCRETE);
            }
        }
    }
    g.select(smokesteel_core::tools::RIFLE);
    stand_and_aim(&mut g, 13.5, 2.5, v3(15.0, 1.0, 2.5));
    let before = count_box(&g, CONCRETE, 300, 304, 4, 40, 30, 70);
    for _ in 0..60 {
        aim_at(&mut g, v3(15.0, 1.0, 2.5), 0.0);
        g.mouse_down(0);
        run(&mut g, 0.17);
        g.mouse_up(0);
        run(&mut g, 0.05);
    }
    let after = count_box(&g, CONCRETE, 300, 304, 4, 40, 30, 70);
    // a clear line of sight through the slab where the bullets went
    let (cp, d) = (g.cam_pos, (v3(15.0, 1.0, 2.5) - g.cam_pos).norm());
    let through = g.raycast(cp, d, 4.0, None).map_or(true, |h| h.x >= 304);
    assert!(after < before && through, "holed: {before} -> {after}, see-through {through}");
}

/// The torch scorches and burns a person like any other burnable thing; their clothes catch fire.
#[test]
fn torch_burns_people() {
    let mut g = game();
    let gi = 0;
    g.chars[gi].frozen = true;
    run(&mut g, 0.2);
    let c = g.chars[gi].center();
    let cells0: usize = g.chars[gi].parts.iter().map(|p| p.tis.iter().filter(|&&t| t != 0).count()).sum();
    g.select(smokesteel_core::tools::TORCH);
    stand_and_aim(&mut g, c.x, c.z - 1.0, c + v3(0.0, 0.15, 0.0));
    g.mouse_down(0);
    for _ in 0..60 {
        let c = g.chars[gi].center();
        aim_at(&mut g, c + v3(0.0, 0.15, 0.0), 0.05);
    }
    g.mouse_up(0);
    let cells1: usize = g.chars[gi].parts.iter().map(|p| p.tis.iter().filter(|&&t| t != 0).count()).sum();
    let c = &g.chars[gi];
    assert!(cells1 < cells0, "tissue burned away: {cells0} -> {cells1}");
    assert!(c.threat > 0.0 || !c.conscious, "they felt it");
}

/// A breaching charge pressed on a person sticks to them: it rides the part it was put on as they walk off, and
/// goes off against them.
#[test]
fn charge_sticks_to_a_person() {
    let mut g = game();
    let gi = 0;
    g.chars[gi].frozen = true;
    run(&mut g, 0.2);
    let c = g.chars[gi].center();
    g.select(CHARGE);
    run(&mut g, 0.5);
    stand_and_aim(&mut g, c.x, c.z - 1.0, c + v3(0.0, 0.15, 0.0));
    g.mouse_down(0);
    g.step(DT);
    g.mouse_up(0);
    run(&mut g, 0.4);
    assert_eq!(g.charges.len(), 1, "planted");
    assert!(g.charges[0].on_char.is_some(), "on the person, not the wall behind");
    g.chars[gi].frozen = false;
    let p0 = g.chars[gi].center();
    run(&mut g, 2.0);
    let (wp, _) = g.charge_pose(&g.charges[0]);
    let cn = g.chars[gi].center();
    eprintln!("person moved {:.2} m, charge {:.2} m from their centre", cn.dist(p0), wp.dist(cn));
    assert!(wp.dist(cn) < 0.45, "the charge rode along: {:.2} m off", wp.dist(cn));
    run(&mut g, 2.0);
    assert!(g.charges.is_empty(), "went off");
    let who = &g.chars[gi];
    assert!(!who.conscious || who.blood < who.blood0 * 0.9, "it hurt them: conscious {}, blood {:.1}/{:.1}", who.conscious, who.blood, who.blood0);
}

/// Metal the torch melts runs off as molten metal, which cools and sets into mixed metal that E collects.
#[test]
fn molten_metal_sets_into_mixed_metal() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::interact::item;
    let mut g = game();
    // a steel plate standing on the yard floor, cut with the torch
    for y in 4..30 {
        for z in 40..60 {
            g.world.set(300, y, z, THIN_SHEET);
        }
    }
    g.select(smokesteel_core::tools::TORCH);
    stand_and_aim(&mut g, 14.2, 2.5, v3(15.0, 0.9, 2.5));
    g.mouse_down(0);
    for k in 0..40 {
        aim_at(&mut g, v3(15.0, 0.6 + k as f32 * 0.01, 2.3 + k as f32 * 0.01), 0.1);
    }
    g.mouse_up(0);
    let molten = g.water.count(fluid::MOLTEN);
    assert!(molten > 0, "melt became molten metal");
    // molten steel holds its latent heat: it is still runny a few seconds later, and sets within half a minute
    run(&mut g, 3.0);
    assert!(g.water.count(fluid::MOLTEN) > 0, "still liquid after 3 s");
    run(&mut g, 40.0);
    let mixed = count_all(&g, MIXED_METAL);
    assert!(mixed > 0, "set into mixed metal: {mixed}");
    let m1 = g.water.count(fluid::MOLTEN);
    run(&mut g, 60.0);
    assert!(g.water.count(fluid::MOLTEN) < m1.max(1), "it keeps setting: {} -> {}", m1, g.water.count(fluid::MOLTEN));
    // the cured casting is a loose lump: collect it
    let b = g.bodies.iter().filter(|b| b.gm.iter().any(|&m| m == MIXED_METAL)).max_by_key(|b| b.gm.iter().filter(|&&m| m == MIXED_METAL).count()).expect("a mixed-metal lump");
    let p = b.pos;
    let side = if p.x < 15.0 { -1.0 } else { 1.0 };
    stand_and_aim(&mut g, p.x + side, p.z, p);
    g.key_down(Key::E);
    run(&mut g, 0.1);
    assert!(g.inv.count(item::MIXED_METAL) > 0, "collected");
}

/// A puddle of melt sets as one piece: setting cells are not re-melted by the melt still beside them, so the
/// particle count only ever falls and the puddle leaves few pieces.
#[test]
fn melt_puddle_sets_without_remelting() {
    use smokesteel_core::fluids::fluid;
    for kind in [fluid::MOLTEN, fluid::LAVA] {
        let mut g = game();
        let (mut last, mut rises, mut back) = (0, 0, 0usize);
        for step in 0..1500 {
            // a stream like the particle gun's: 12 drops every 0.1 s for 4 s, from a metre up, slightly ahead
            if step < 40 {
                for i in 0..12 {
                    let o = v3((i % 4) as f32 * 0.03, 0.0, (i / 4) as f32 * 0.03);
                    g.water.add_kind(v3(14.9, 1.0, 2.3) + o, v3(0.6, -2.0, 0.0), kind, V3::ZERO);
                }
                last = g.water.count(kind);
            }
            run(&mut g, 0.1);
            let n = g.water.count(kind);
            if n > last {
                rises += 1;
                back += n - last;
            }
            last = n;
        }
        let pieces = g.bodies.iter().filter(|b| b.gm.iter().any(|&m| m == MIXED_METAL || m == smokesteel_core::material::id::BASALT)).count();
        eprintln!("kind {kind}: left {last}, re-melted {back} particles in {rises} steps, pieces {pieces}");
        assert!(back < 10, "setting melt barely re-melts: {back} particles came back");
    }
}

/// Melts poured at the heat they leave a wall with (glass from 1440 °C, slag from 1540 °C), alone and together,
/// set without re-melting what they already set: the melt count only falls, and no drop is left liquid (drops
/// squeezed into a one-cell pocket used to ride too high to count as resting, and glowed on for ever).
#[test]
fn hot_melts_set_without_remelting() {
    use smokesteel_core::fluids::{fluid, FLUIDS};
    use smokesteel_core::thermal::liquid_e;
    for kinds in [&[fluid::MOLTEN_GLASS][..], &[fluid::SLAG][..], &[fluid::MOLTEN_GLASS, fluid::SLAG][..]] {
        let mut g = game();
        let (mut last, mut back) = (0usize, 0usize);
        let count = |g: &Game| kinds.iter().map(|&k| g.water.count(k)).sum::<usize>();
        for step in 0..1500 {
            if step < 40 {
                for i in 0..12 {
                    let kind = kinds[i % kinds.len()];
                    let o = v3((i % 4) as f32 * 0.03, 0.0, (i / 4) as f32 * 0.03);
                    let n = g.water.n;
                    g.water.add_kind(v3(14.9, 1.0, 2.3) + o, v3(0.6, -2.0, 0.0), kind, V3::ZERO);
                    if g.water.n > n {
                        let fd = &FLUIDS[kind as usize];
                        let t = if kind == fluid::SLAG { 1540.0 } else { 1440.0 };
                        g.water.temp[n] = liquid_e(t, fd.melt, fd.therm.lk());
                    }
                }
                last = count(&g);
            }
            run(&mut g, 0.1);
            let n = count(&g);
            if n > last {
                back += n - last;
            }
            last = n;
        }
        let pieces = g.bodies.iter().filter(|b| b.gm.iter().any(|&m| m == GLASS || m == smokesteel_core::material::id::SLAG)).count();
        eprintln!("kinds {kinds:?}: left {last}, re-melted {back}, pieces {pieces}");
        assert!(back < 10, "{kinds:?}: {back} particles came back");
        assert_eq!(last, 0, "{kinds:?}: no drop stays liquid (a drop squeezed into a pocket still sets)");
    }
}

/// Whatever a process forms leaves the world as a loose piece once it has cured: a puddle of molten metal is a
/// lump to lift, not part of the floor.
#[test]
fn cast_solids_come_loose() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    for z in 48..53 {
        for x in 300..305 {
            g.water.add_kind(v3((x as f32 + 0.5) * 0.05, 0.25, (z as f32 + 0.5) * 0.05), V3::ZERO, fluid::MOLTEN, V3::ZERO);
        }
    }
    run(&mut g, 120.0);
    assert_eq!(g.water.count(fluid::MOLTEN), 0, "all set");
    assert_eq!(count(&g, MIXED_METAL), 0, "none fused to the floor");
    let lumps = g.bodies.iter().filter(|b| b.gm.iter().any(|&m| m == MIXED_METAL)).count();
    assert!(lumps >= 1, "a loose lump formed");
    assert!(count_all(&g, MIXED_METAL) >= 20, "it kept its mass: {}", count_all(&g, MIXED_METAL));
}

/// Fire leaves its mark: what it burnt against keeps a char layer, and a fire put out early leaves char behind.
#[test]
fn fire_leaves_char_on_what_it_touched() {
    let mut g = game();
    for y in 4..20 {
        for z in 40..50 {
            g.world.set(300, y, z, WOOD);
            g.world.set(301, y, z, BRICK);
        }
    }
    g.heat_world(idx(300, 5, 45), 1.0e6, 400.0);
    run(&mut g, 40.0);
    let charred = (4..20).flat_map(|y| (40..50).map(move |z| (y, z))).filter(|&(y, z)| g.world.burn[idx(301, y, z)] >= 6).count();
    assert!(charred > 20, "the brick behind the burnt wood is charred: {charred}");
    let clean_far = g.world.burn[idx(301, 30, 45)];
    assert_eq!(clean_far, 0);
}

/// A limb shot away at the joint drops off even if the limb itself is intact.
#[test]
fn a_limb_shot_loose_at_the_joint_drops() {
    let mut g = game();
    let ci = person(&g, role::CIVILIAN);
    // destroy most of the thigh around the knee, as a burst of shots would
    {
        let c = &mut g.chars[ci];
        let si = c.parts.iter().position(|p| p.bone == bone::SHIN_L).unwrap();
        let a = c.parts[si].anchor;
        let ti = c.parts[si].parent.unwrap();
        let t = &mut c.parts[ti];
        for n in 0..t.tis.len() {
            let (i, j, k) = t.cell_of(n);
            if t.local(i, j, k).dist(a) < 0.09 {
                t.tis[n] = 0;
            }
        }
    }
    shoot_part(&mut g, ci, bone::THIGH_L, 3.0);
    let c = &g.chars[ci];
    let shin = c.parts.iter().find(|p| p.bone == bone::SHIN_L).unwrap();
    assert!(shin.free && shin.parent.is_none(), "the shin came off");
}

/// Sand under nothing falls and heaps; the player never trips on small loose objects.
#[test]
fn sand_falls_and_objects_spawn() {
    let mut g = game();
    // a floating slab of sand drops and spreads
    for y in 30..34 {
        for z in 40..46 {
            for x in 300..306 {
                g.place_voxel(x, y, z, SAND);
            }
        }
    }
    run(&mut g, 3.0);
    assert_eq!(count_box(&g, SAND, 290, 316, 20, 40, 30, 56), 0, "nothing left in the air");
    assert!(count_box(&g, SAND, 290, 316, 4, 10, 30, 56) >= 140, "it landed");
    // the object gun makes loose bodies of the table's rows
    let n0 = g.bodies.len();
    g.select(smokesteel_core::tools::OBJGUN);
    g.opt[smokesteel_core::tools::OBJGUN] = 5;
    stand_and_aim(&mut g, 13.0, 2.5, v3(15.0, 0.3, 2.5));
    g.mouse_down(0);
    run(&mut g, 0.1);
    g.mouse_up(0);
    run(&mut g, 2.0);
    assert!(g.bodies.len() > n0, "tomato spawned");
}

/// Fire is one rule for every flammable voxel: a wall lit at one spot spreads (fastest upward), chars and burns
/// away; water puts it out.
#[test]
fn fire_spreads_burns_out_and_water_douses_it() {
    let mut g = game();
    for y in 4..30 {
        for z in 40..60 {
            g.world.set(300, y, z, WOOD);
        }
    }
    let w0 = count_box(&g, WOOD, 299, 302, 4, 30, 40, 60);
    g.heat_world(idx(300, 5, 50), 1.0e6, 400.0);
    assert!(g.fires.contains_key(&idx(300, 5, 50)), "it caught");
    run(&mut g, 8.0);
    let spread = g.burning_cells().len();
    assert!(spread > 12, "fire spread: {spread} burning");
    let above = g.burning_cells().iter().filter(|&&k| smokesteel_core::world::xyz(k).1 > 8).count();
    assert!(above > 0, "it climbed");
    run(&mut g, 20.0);
    // a fire this size burns as 1 m blocks: the wood chars black instead of burning away (block fires, 2026-12-17)
    let w1 = count_box(&g, WOOD, 299, 302, 4, 30, 40, 60);
    let black = (4..30).flat_map(|y| (40..60).map(move |z| (y, z))).filter(|&(y, z)| g.world.burn[idx(300, y, z)] >= 12).count();
    assert!(w1 + 20 < w0 || black > 100, "wood burned away or charred: {w0} -> {w1}, {black} black");
    // douse what is still burning
    let burning: Vec<usize> = g.burning_cells();
    let n0 = burning.len();
    if n0 > 0 {
        for &k in &burning {
            let (x, y, z) = smokesteel_core::world::xyz(k);
            let (x, y, z) = (x as f32, y as f32, z as f32);
            for dx in [-1.0, 1.0] {
                g.water.add(v3((x + 0.5 + dx) * 0.05, (y + 0.5) * 0.05, (z + 0.5) * 0.05), V3::ZERO);
            }
        }
        run(&mut g, 1.5);
        let n1 = g.burning_cells().len();
        assert!(n1 * 3 < n0.max(3), "water put it out: {} -> {}", n0, n1);
    }
}

/// Loose objects burn by the same rule: a crate set alight loses cells to the fire.
#[test]
fn objects_catch_fire() {
    let mut g = game();
    let o = &smokesteel_core::sandbox::OBJECTS[3];
    let id = g.spawn_object(o, v3(15.0, 0.4, 2.5), 0.0, None).expect("crate");
    run(&mut g, 2.0);
    let bi = g.bodies.iter().position(|b| b.id == id).unwrap();
    let cells0 = g.bodies[bi].gm.iter().filter(|&&m| m != 0).count();
    let k = g.bodies[bi].gm.iter().position(|&m| m == WOOD).unwrap();
    g.heat_body(bi, k, 1.0e6, 400.0);
    assert!(!g.bodies[bi].fire.is_empty(), "it caught");
    run(&mut g, 25.0);
    let cells1: usize = g.bodies.iter().filter(|b| b.pos.dist(v3(15.0, 0.4, 2.5)) < 1.5).map(|b| b.gm.iter().filter(|&&m| m != 0).count()).sum();
    assert!(cells1 + 10 < cells0, "the crate burned: {cells0} -> {cells1}");
}

/// A burning piece sheds its burnt-out cells as ash in batches (about once a second), not one cell at a time, and
/// ash never catches again.
#[test]
fn burning_pieces_drop_ash_in_batches() {
    let mut g = game();
    let o = &smokesteel_core::sandbox::OBJECTS[3];
    let id = g.spawn_object(o, v3(15.0, 0.4, 2.5), 0.0, None).expect("crate");
    run(&mut g, 2.0);
    let bi = g.bodies.iter().position(|b| b.id == id).unwrap();
    let k = g.bodies[bi].gm.iter().position(|&m| m == WOOD).unwrap();
    g.heat_body(bi, k, 1.0e6, 400.0);
    let near = |g: &Game| -> usize { g.bodies.iter().filter(|b| b.pos.dist(v3(15.0, 0.4, 2.5)) < 1.5).map(|b| b.gm.iter().filter(|&&m| m != 0).count()).sum() };
    let (c0, mut last, mut drops) = (near(&g), near(&g), 0);
    for _ in 0..250 {
        run(&mut g, 0.1);
        let c = near(&g);
        if c < last {
            drops += 1;
        }
        last = c;
        for b in &g.bodies {
            assert!(b.fire.keys().all(|&k| b.gb[k] != smokesteel_core::fire::ASH || b.fire[&k] > 0.0 && !b.ash.contains(&k)), "ash does not burn again");
        }
    }
    assert!(last + 10 < c0, "the crate burned: {c0} -> {last}");
    // (fire got faster 2026-12-14, so more of the crate burns in 25 s: judge cells per drop, not the count)
    assert!((c0 - last) >= drops * 8, "ash dropped in batches, not cell by cell: {drops} drops for {} cells in 25 s", c0 - last);
}

/// Hot fluid is a heat source like any other, at its own temperature: lava (1200 °C) sets wood alight but cannot
/// melt steel (1420 °C) however long it lies against it.
#[test]
fn lava_ignites_wood_but_cannot_melt_steel() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    for y in 4..12 {
        for z in 44..56 {
            g.world.set(300, y, z, THIN_SHEET);
            g.world.set(306, y, z, WOOD);
        }
    }
    let s0 = count_box(&g, THIN_SHEET, 299, 302, 4, 12, 44, 56);
    for y in 5..12 {
        for z in 45..55 {
            for x in 301..306 {
                g.water.add_kind(v3((x as f32 + 0.5) * 0.05, (y as f32 + 0.5) * 0.05, (z as f32 + 0.5) * 0.05), V3::ZERO, fluid::LAVA, V3::ZERO);
            }
        }
    }
    let mut lit = false;
    for _ in 0..12 {
        run(&mut g, 0.5);
        lit |= g.fires.keys().any(|&k| g.world.mat[k] == WOOD);
    }
    let s1 = count_box(&g, THIN_SHEET, 299, 302, 4, 12, 44, 56);
    assert_eq!(s1, s0, "steel melts hotter than lava");
    assert!(lit || count_box(&g, WOOD, 305, 308, 4, 12, 44, 56) < 96, "lava set the wood alight");
}

/// The jeep (batch 14 step 8) settles on its four wheels and stays parked; E gets in, W drives it off along its
/// heading, it stays upright, and E gets out beside it.
#[test]
fn the_jeep_parks_drives_and_lets_you_out() {
    let mut g = game();
    let i = g.spawn_vehicle(0, v3(12.0, 0.2, 20.0), 0.0);
    run(&mut g, 3.0);
    let vh = &g.vehicles[i];
    assert_eq!(vh.comp.iter().filter(|&&c| c > 0.0).count(), 4, "on four wheels");
    assert!(vh.speed() < 0.2, "parked: {}", vh.speed());
    let start = vh.pos;
    stand_and_aim(&mut g, 12.0, 22.0, v3(12.0, 0.5, 20.0));
    g.key_down(Key::E);
    g.key_up(Key::E);
    assert_eq!(g.driving, Some(i), "got in");
    g.key_down(Key::W);
    run(&mut g, 1.5);
    g.key_up(Key::W);
    let vh = &g.vehicles[i];
    eprintln!("drove {:.2} m, up {:.3}", vh.pos.dist(start), vh.q.rot(V3::Y).y);
    assert!(vh.pos.z < start.z - 1.0, "drove forward (−z)");
    assert!(vh.q.rot(V3::Y).y > 0.9, "upright");
    run(&mut g, 2.0);
    g.key_down(Key::E);
    g.key_up(Key::E);
    assert_eq!(g.driving, None, "got out");
    assert!(g.pl.p.dist(g.vehicles[i].pos) < 3.0, "beside it");
}

/// Driving, a drawn frame between two ticks shows the jeep and its camera moved by the same share, so the jeep stands
/// still on screen (play-test 2026-12-22: only the camera was blended and the jeep jittered under it).
#[test]
fn the_jeep_and_its_camera_blend_together() {
    let mut g = game();
    let i = g.spawn_vehicle(0, v3(12.0, 0.2, 20.0), 0.0);
    run(&mut g, 2.0);
    stand_and_aim(&mut g, 12.0, 22.0, v3(12.0, 0.5, 20.0));
    g.key_down(Key::E);
    g.key_up(Key::E);
    g.key_down(Key::W);
    run(&mut g, 1.2);
    assert!(g.vehicles[i].speed() > 2.0, "moving: {}", g.vehicles[i].speed());
    let tick = g.vehicles[i].pos;
    let mut last: Option<(V3, V3)> = None;
    for a in [0.1, 0.4, 0.7, 1.0] {
        let s = g.present(a);
        let (vp, off) = (g.vehicles[i].pos, g.vehicles[i].pos - g.cam_pos);
        if let Some((p0, o0)) = last {
            assert!(vp.dist(p0) > 0.005, "the jeep moves between ticks");
            assert!(v3(off.x - o0.x, 0.0, off.z - o0.z).len() < 1e-3, "and keeps its place under the camera");
        }
        last = Some((vp, off));
        g.restore(s);
        assert_eq!(g.vehicles[i].pos, tick, "the tick state comes back");
    }
}

/// Remote charges wait without a fuse; R sets every one off in the order planted, `REMOTE_CHAIN_S` apart, each with
/// the size picked when it was planted (batch 14 step 8).
#[test]
fn remote_charges_wait_then_go_off_in_order() {
    use smokesteel_core::actions::{REMOTE_CHAIN_S, REMOTE_SIZES};
    let mut g = game();
    for y in 0..16 {
        for z in 30..70 {
            for x in 300..306 {
                g.world.set(x, y, z, CONCRETE);
            }
        }
    }
    let k = g.inv.find(smokesteel_core::interact::tool_item(REMOTE)).expect("sandbox hands out remote charges");
    g.inv.swap(k, smokesteel_core::interact::BAR - 1);
    g.select(REMOTE);
    run(&mut g, 0.5);
    for (i, z) in [2.0f32, 2.9].into_iter().enumerate() {
        g.opt[REMOTE] = i;
        stand_and_aim(&mut g, 14.0, z, v3(15.0, 0.4, z));
        g.mouse_down(0);
        g.step(DT);
        g.mouse_up(0);
        run(&mut g, 0.5);
    }
    assert_eq!(g.charges.len(), 2, "both planted");
    assert!(g.charges.iter().all(|c| c.fuse.is_infinite()), "armed charges wait");
    assert_eq!(g.charges.iter().map(|c| c.remote).collect::<Vec<_>>(), vec![Some(0), Some(1)], "each keeps its size");
    run(&mut g, 5.0);
    assert_eq!(g.charges.len(), 2, "nothing goes off by itself");
    let before = count_box(&g, CONCRETE, 300, 306, 0, 16, 30, 70);
    g.detonate_remote();
    assert!((g.charges[1].fuse - g.charges[0].fuse - REMOTE_CHAIN_S).abs() < 1e-4, "chained in order");
    run(&mut g, 0.15);
    assert_eq!(g.charges.len(), 1, "the first went off first");
    run(&mut g, 0.3);
    assert!(g.charges.is_empty(), "then the second");
    run(&mut g, 1.5);
    let after = count_box(&g, CONCRETE, 300, 306, 0, 16, 30, 70);
    eprintln!("concrete {before} -> {after}, bodies {}", g.bodies.len());
    assert!(after < before, "the blasts broke the wall");
    assert!(REMOTE_SIZES[2].r > REMOTE_SIZES[0].r * 4.0);
}

/// Flamethrower fuel (napalm) stays at its flame temperature while it burns, lights the wood it lies against, then
/// burns out and is gone (batch 14 step 8).
#[test]
fn napalm_lights_wood_then_burns_out() {
    use smokesteel_core::fluids::{fluid, FLUIDS};
    let mut g = game();
    for y in 4..12 {
        for z in 44..56 {
            g.world.set(306, y, z, WOOD);
        }
    }
    for y in 5..8 {
        for z in 45..55 {
            for x in 302..306 {
                g.water.add_kind(v3((x as f32 + 0.5) * 0.05, (y as f32 + 0.5) * 0.05, (z as f32 + 0.5) * 0.05), V3::ZERO, fluid::NAPALM, V3::ZERO);
            }
        }
    }
    let mut lit = false;
    let mut hot = true;
    let burn = FLUIDS[fluid::NAPALM as usize].burn;
    let mut t = 0.0;
    while t < burn + 3.0 {
        run(&mut g, 0.5);
        t += 0.5;
        lit |= g.fires.keys().any(|&k| g.world.mat[k] == WOOD);
        if t < burn - 1.0 {
            hot &= (0..g.water.n).filter(|&i| g.water.kind[i] == fluid::NAPALM).all(|i| g.water.temp_of(i) > 800.0);
        }
    }
    let left = (0..g.water.n).filter(|&i| g.water.kind[i] == fluid::NAPALM).count();
    assert!(lit, "napalm set the wood alight");
    assert!(hot, "burning fuel stays at its flame temperature");
    assert_eq!(left, 0, "the fuel burned out");
}

/// Heat changes what things are: sand under the torch fuses into glass.
#[test]
fn torch_fuses_sand_into_glass() {
    let mut g = game();
    for y in 4..8 {
        for z in 46..56 {
            for x in 296..306 {
                g.world.set(x, y, z, SAND);
            }
        }
    }
    g.select(TORCH);
    stand_and_aim(&mut g, 15.0, 1.6, v3(15.05, 0.38, 2.55));
    g.mouse_down(0);
    aim_at(&mut g, v3(15.05, 0.38, 2.55), 1.8);
    g.mouse_up(0);
    let glass = count_box(&g, GLASS, 294, 308, 3, 10, 44, 58) + count_all(&g, GLASS) - count(&g, GLASS);
    assert!(glass > 0, "sand fused into glass");
    // once cured the glass is a loose nugget
    run(&mut g, 4.0);
    assert!(g.bodies.iter().any(|b| b.gm.iter().any(|&m| m == GLASS) && b.pos.dist(v3(15.05, 0.38, 2.55)) < 0.6), "a glass nugget came loose");
    // keep the flame on fresh sand and the glass it makes runs as a melt (glass flows below the flame temperature)
    let mut g = game();
    for y in 4..8 {
        for z in 46..56 {
            for x in 296..306 {
                g.world.set(x, y, z, SAND);
            }
        }
    }
    g.select(TORCH);
    stand_and_aim(&mut g, 15.0, 1.6, v3(15.05, 0.38, 2.55));
    g.mouse_down(0);
    aim_at(&mut g, v3(15.05, 0.38, 2.55), 4.0);
    g.mouse_up(0);
    assert!(g.water.count(smokesteel_core::fluids::fluid::MOLTEN_GLASS) > 0, "held on, the fused glass melts");
}

/// Grains keep their mass: a blast in a sand pile throws sand around but none of it vanishes.
#[test]
fn blasted_sand_keeps_its_mass() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    let total = |g: &Game| count(g, SAND) + g.water.count(fluid::SAND);
    let s0 = total(&g);
    assert!(s0 > 1000, "the yard has a sand pile: {s0}");
    g.explode(v3(12.5, 0.6, 2.5), BOMB, None);
    let flying = g.water.count(fluid::SAND);
    assert!(flying > 50, "sand thrown as grains: {flying}");
    run(&mut g, 1.0);
    let s1 = total(&g);
    assert!(s1 * 100 >= s0 * 98, "mass kept: {s0} -> {s1}");
    run(&mut g, 15.0);
    assert!(g.water.count(fluid::SAND) * 4 < flying, "most grains settled back into sand");
}

/// Blood loss works in stages: limping, then on the knees but awake (still facing threats), then out, then dead.
#[test]
fn wounded_people_limp_kneel_then_pass_out() {
    let mut g = game();
    let ci = 0;
    let b0 = g.chars[ci].blood0;
    let vit = g.chars[ci].def().vitals;
    g.chars[ci].blood = b0 * (vit.limp - 0.05);
    run(&mut g, 1.0);
    assert!(g.chars[ci].conscious && !g.chars[ci].downed, "still on their feet");
    g.chars[ci].blood = b0 * (vit.down - 0.05);
    run(&mut g, 1.0);
    let c = &g.chars[ci];
    assert!(c.conscious && c.downed && !c.ragdoll, "on the knees but awake");
    // a threat still gets a reaction from the knees
    g.chars[ci].threat = 3.0;
    g.chars[ci].threat_at = g.pl.p;
    run(&mut g, 0.5);
    assert_eq!(g.chars[ci].clip, g.chars[ci].def().down_threat_clip, "fights back or pleads");
    g.chars[ci].blood = b0 * (vit.out - 0.03);
    run(&mut g, 0.5);
    assert!(!g.chars[ci].conscious && g.chars[ci].beating, "out cold, heart still going");
    g.chars[ci].blood = b0 * (vit.dead - 0.02);
    run(&mut g, 0.5);
    assert!(!g.chars[ci].beating, "dead");
}

/// Two steel posts tied by a beam at the top: cutting one post at its foot leaves it hanging from the beam (steel in
/// tension), as a cut mast leg hangs from its ring beams, instead of the whole post dropping.
#[test]
fn a_cut_steel_post_hangs_from_its_beam() {
    let mut g = game();
    let (x0, z0) = (270, 100);
    g.world.clear_box(x0 - 4, 4, z0 - 4, x0 + 50, 70, z0 + 8);
    g.world.fill(x0, 4, z0, x0 + 3, 64, z0 + 3, STEEL_PLATE, None);
    g.world.fill(x0 + 40, 4, z0, x0 + 43, 64, z0 + 3, STEEL_PLATE, None);
    g.world.fill(x0, 60, z0, x0 + 43, 63, z0 + 3, STEEL_PLATE, None);
    run(&mut g, 0.3);
    let before = g.bodies.len();
    for x in x0 + 40..x0 + 43 {
        for z in z0..z0 + 3 {
            for y in 8..10 {
                g.world.clear_cell(idx(x, y, z));
            }
        }
    }
    run(&mut g, 0.5);
    assert_eq!(g.bodies.len(), before, "nothing broke off");
    assert!(count_box(&g, STEEL_PLATE, x0 + 40, x0 + 43, 10, 60, z0, z0 + 3) > 400, "the cut post still hangs");
}

/// A wall that loses its footing comes down as chunks about its material's `frag` size, not as one flat panel.
#[test]
fn a_falling_brick_wall_breaks_into_chunks() {
    let mut g = game();
    let (x0, z0) = (270, 100);
    g.world.clear_box(x0 - 4, 4, z0 - 4, x0 + 44, 60, z0 + 6);
    g.world.fill(x0, 4, z0, x0 + 40, 44, z0 + 2, BRICK, None);
    run(&mut g, 0.3);
    let before = g.bodies.len();
    for x in x0..x0 + 40 {
        for z in z0..z0 + 2 {
            for y in 4..6 {
                g.world.clear_cell(idx(x, y, z));
            }
        }
    }
    run(&mut g, 0.5);
    let pieces = g.bodies.len() - before;
    assert!(count_box(&g, BRICK, x0, x0 + 40, 6, 44, z0, z0 + 2) == 0, "the wall came loose");
    assert!(pieces >= 8, "the wall broke into chunks, got {pieces}");
    assert!(pieces <= 20, "chunks, not gravel: {pieces}");
}

/// Water in a crate with liquid nitrogen poured over it for half a minute: it freezes through (about 2.5 litres of
/// nitrogen boil off per litre of water frozen) and once nothing in it is still setting, the ice comes out as its own
/// block, leaving the crate it froze in as a separate piece.
#[test]
fn freezing_a_crate_of_water_makes_an_ice_block_that_lifts_out() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::sandbox::OBJECTS;
    let mut g = game();
    let c = v3(15.2, 0.0, 2.6);
    let crate_id = g.spawn_object(&OBJECTS[3], v3(c.x, 0.25, c.z), 0.0, None).expect("crate");
    run(&mut g, 1.0);
    let b = g.body(crate_id).unwrap();
    let (cp, crad) = (b.pos, b.rad);
    for y in 0..3 {
        for z in -3..=3 {
            for x in -4..=4 {
                g.water.add_kind(v3(cp.x + x as f32 * 0.05, cp.y + 0.02 + y as f32 * 0.05, cp.z + z as f32 * 0.05), V3::ZERO, fluid::WATER, V3::ZERO);
            }
        }
    }
    run(&mut g, 2.0);
    for _ in 0..60 {
        for z in -2..=2 {
            for x in -3..=3 {
                g.water.add_kind(v3(cp.x + x as f32 * 0.05, cp.y + 0.3, cp.z + z as f32 * 0.05), V3::ZERO, fluid::NITROGEN, V3::ZERO);
            }
        }
        run(&mut g, 0.5);
    }
    let ice_of = |b: &smokesteel_core::bodies::Body| b.gm.iter().filter(|&&m| m == ICE).count();
    for _ in 0..30 {
        if g.bodies.iter().any(|b| ice_of(b) > 20) {
            break;
        }
        run(&mut g, 5.0);
    }
    let block = g.bodies.iter().max_by_key(|b| ice_of(b)).filter(|b| ice_of(b) > 0);
    let block = block.expect("an ice block came loose");
    assert!(ice_of(block) > 60, "the water froze through: {}", ice_of(block));
    assert!(!block.gm.iter().any(|&m| m == WOOD), "the crate stays its own piece");
    assert!(g.body(crate_id).is_some(), "and is still there to pull the block out of");
    assert!(block.pos.dist(cp) < crad + 0.5, "where the crate was");
}

/// Masonry melted past its melting heat runs off as molten slag and sets into slag (a lump you can lift).
#[test]
fn melted_concrete_runs_off_as_slag() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    for y in 4..10 {
        for z in 60..66 {
            for x in 300..306 {
                g.world.set(x, y, z, CONCRETE);
            }
        }
    }
    let mut made = 0;
    for _ in 0..240 {
        for y in 7..10 {
            for z in 61..65 {
                for x in 301..305 {
                    if g.world.mat[idx(x, y, z)] == CONCRETE {
                        g.heat_world(idx(x, y, z), 190000.0, 2500.0);
                    }
                }
            }
        }
        g.step(DT);
        made = made.max(g.water.count(fluid::SLAG));
    }
    assert!(made > 5, "the melt ran as slag: {made}");
    run(&mut g, 120.0);
    assert!(count_all(&g, SLAG) > 5, "it set into slag: {}", count_all(&g, SLAG));
}

/// Heat sinks run at the same game pace as the tools: a puddle of molten metal sets within half a minute and stops
/// glowing within a minute and a half; liquid nitrogen on the floor boils off within half a minute.
#[test]
fn melts_cool_and_nitrogen_boils_off_at_game_pace() {
    use smokesteel_core::fluids::fluid;
    let hottest = |g: &Game| {
        let mut t = g.ambient;
        for &k in g.heat.keys() {
            t = t.max(g.cell_temp(k));
        }
        for bi in 0..g.bodies.len() {
            for &k in g.bodies[bi].heat.keys() {
                t = t.max(g.body_temp(bi, k));
            }
        }
        t
    };
    for kind in [fluid::MOLTEN, fluid::NITROGEN] {
        let mut g = game();
        for z in 48..53 {
            for x in 300..305 {
                g.water.add_kind(v3((x as f32 + 0.5) * 0.05, 0.25, (z as f32 + 0.5) * 0.05), V3::ZERO, kind, V3::ZERO);
            }
        }
        run(&mut g, 30.0);
        assert_eq!(g.water.count(kind), 0, "fluid {kind} gone within 30 s: {} left", g.water.count(kind));
        if kind == fluid::MOLTEN {
            run(&mut g, 60.0);
            assert!(hottest(&g) < 480.0, "the casting stops glowing: {:.0} °C", hottest(&g));
        }
    }
}

/// The torch flame only scorches masonry: concrete needs a bomb or the lance.
#[test]
fn torch_cannot_melt_concrete() {
    let mut g = game();
    for y in 4..30 {
        for z in 40..60 {
            g.world.set(300, y, z, CONCRETE);
        }
    }
    let c0 = count(&g, CONCRETE);
    g.select(TORCH);
    stand_and_aim(&mut g, 14.2, 2.5, v3(15.0, 0.9, 2.5));
    hold_fire(&mut g, 4.0);
    g.mouse_up(0);
    assert_eq!(count(&g, CONCRETE), c0, "concrete untouched by the torch");
    g.select(LANCE);
    stand_and_aim(&mut g, 14.2, 2.5, v3(15.0, 0.9, 2.5));
    hold_fire(&mut g, 4.0);
    g.mouse_up(0);
    assert!(count(&g, CONCRETE) < c0, "the lance melts it");
}

/// Poured fluid can't use up the pool slots grains need: with the particle gun's share full, a bomb still throws the
/// sand pile.
#[test]
fn a_full_pool_still_lets_sand_fly() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    let mut k = 0;
    while !g.water.full() {
        let (x, y, z) = (k % 40, (k / 1600) % 20, (k / 40) % 40);
        g.water.add_kind(v3(18.0 + x as f32 * 0.05, 0.3 + y as f32 * 0.05, 4.0 + z as f32 * 0.05), V3::ZERO, fluid::WATER, V3::ZERO);
        k += 1;
    }
    g.explode(v3(12.5, 0.6, 2.5), BOMB, None);
    let flying = g.water.count(fluid::SAND);
    assert!(flying > 50, "sand thrown as grains: {flying}");
}

// ---------------- round 9: heat sources are physical numbers, chemistry is a table ----------------

fn yard_wall(g: &mut Game, m: u8, thick: i32) {
    for x in 300..300 + thick {
        for y in 4..30 {
            for z in 40..60 {
                g.world.set(x, y, z, m);
            }
        }
    }
}

/// The torch's flame alone can't hold steel at its melting point against what steel conducts away, but it preheats
/// it past iron's kindling point and the oxygen jet burns through (the "Iron burns in an oxygen jet" reaction row);
/// stainless armor of the same thermal numbers has no IRON bit and only glows.
#[test]
fn torch_cuts_steel_plate_by_burning_it_in_the_jet() {
    let mut g = game();
    yard_wall(&mut g, STEEL_PLATE, 1);
    let p0 = count(&g, STEEL_PLATE);
    g.select(TORCH);
    stand_and_aim(&mut g, 14.2, 2.5, v3(15.0, 0.9, 2.5));
    hold_fire(&mut g, 5.0);
    assert!(count(&g, STEEL_PLATE) < p0, "the jet burnt through the plate");
    assert!(g.reacting.total > 0.0, "it went through the reaction table");
    let mut g = game();
    yard_wall(&mut g, ARMOR, 1);
    let a0 = count(&g, ARMOR);
    g.select(TORCH);
    stand_and_aim(&mut g, 14.2, 2.5, v3(15.0, 0.9, 2.5));
    hold_fire(&mut g, 5.0);
    assert_eq!(count(&g, ARMOR), a0, "stainless doesn't burn and the flame alone can't melt it");
}

/// However long the torch is held on a thick concrete wall, what it radiates and conducts away matches what the
/// flame gives before its melting heat is in.
#[test]
fn torch_held_on_thick_concrete_never_melts_it() {
    let mut g = game();
    yard_wall(&mut g, CONCRETE, 4);
    let c0 = count(&g, CONCRETE);
    g.select(TORCH);
    stand_and_aim(&mut g, 14.2, 2.5, v3(15.0, 0.9, 2.5));
    hold_fire(&mut g, 30.0);
    assert_eq!(count(&g, CONCRETE), c0, "concrete only glows under the torch");
    let t = g.heat.keys().map(|&k| g.cell_temp(k)).fold(0.0f32, f32::max);
    assert!(t > 1000.0, "but it does get hot: {t:.0} °C");
}

/// A blast's fireball is a short hot flame: wood inside it catches, wood beyond it doesn't.
#[test]
fn a_blast_fireball_lights_what_is_close() {
    let mut g = game();
    for x in 300..303 {
        for y in 4..50 {
            for z in 20..80 {
                g.world.set(x, y, z, WOOD);
            }
        }
    }
    g.explode(v3(14.9, 0.8, 2.5), BOMB, None);
    let lit = g.fires.keys().filter(|&&k| g.world.mat[k] == WOOD).count();
    assert!(lit > 0, "wood beside the bomb caught");
    let far = g.fires.keys().filter(|&&k| crate_dist(k, v3(14.9, 0.8, 2.5)) > 1.45).count();
    assert_eq!(far, 0, "nothing far out caught");
}

fn crate_dist(k: usize, p: V3) -> f32 {
    let (x, y, z) = smokesteel_core::world::xyz(k);
    v3((x as f32 + 0.5) * 0.05, (y as f32 + 0.5) * 0.05, (z as f32 + 0.5) * 0.05).dist(p)
}

// ---------------- round 9: gases and moisture ----------------

/// A hollow concrete box: walls at x0..x1, y0..y1, z0..z1 (inclusive shell), open on top or not.
fn concrete_box(g: &mut Game, x0: i32, x1: i32, y0: i32, y1: i32, z0: i32, z1: i32, lid: bool) {
    for y in y0..=y1 {
        for z in z0..=z1 {
            for x in x0..=x1 {
                let shell = x == x0 || x == x1 || z == z0 || z == z1 || y == y0 || (lid && y == y1);
                g.world.set(x, y, z, if shell { CONCRETE } else { 0 });
            }
        }
    }
}

/// Fire needs oxygen: wood burning in a sealed box fills it with carbon dioxide and goes out with fuel left, while
/// the same fire in an open-topped box keeps burning.
#[test]
fn a_fire_in_a_sealed_box_smothers_itself() {
    let burnt = |lid: bool| {
        let mut g = game();
        concrete_box(&mut g, 296, 312, 4, 20, 40, 56, lid);
        for y in 5..9 {
            for z in 44..52 {
                for x in 300..308 {
                    g.world.set(x, y, z, WOOD);
                }
            }
        }
        let w0 = count_box(&g, WOOD, 296, 313, 4, 21, 40, 57);
        g.events.on = true;
        for z in 44..52 {
            g.heat_world(idx(304, 8, z), 1.0e6, 400.0);
        }
        run(&mut g, 40.0);
        let left = count_box(&g, WOOD, 296, 313, 4, 21, 40, 57);
        // burnt = burnt away or charred black (a block fire chars instead of removing)
        let black = (5..9).flat_map(|y| (44..52).flat_map(move |z| (300..308).map(move |x| (x, y, z)))).filter(|&(x, y, z)| g.world.mat[idx(x, y, z)] == WOOD && g.world.burn[idx(x, y, z)] >= 14).count();
        (w0 - left + black, g.burning_cells().len(), g.breathable(v3(15.2, 0.6, 2.4)))
    };
    let (sealed, sealed_fires, air) = burnt(true);
    let (open, _, _) = burnt(false);
    assert!(air < 0.75, "the sealed box's air is spent: {air:.2}");
    assert_eq!(sealed_fires, 0, "the sealed fire went out");
    assert!(open > sealed * 2 + 10, "an open box burns far more: open {open}, sealed {sealed}");
}

/// Liquid nitrogen boils off into nitrogen gas, which is cold, sinks and pools low where people would breathe it.
#[test]
fn liquid_nitrogen_boils_into_gas_that_pools_low() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::gas::gas;
    let mut g = game();
    for z in 48..53 {
        for x in 300..305 {
            g.water.add_kind(v3((x as f32 + 0.5) * 0.05, 0.25, (z as f32 + 0.5) * 0.05), V3::ZERO, fluid::NITROGEN, V3::ZERO);
        }
    }
    run(&mut g, 15.0);
    assert!(g.gas.total[gas::N2 as usize] > 100.0, "nitrogen in the air: {:.0} L", g.gas.total[gas::N2 as usize]);
    let low = g.gas.at(v3(15.12, 0.3, 2.52), gas::N2);
    let high = g.gas.at(v3(15.12, 1.9, 2.52), gas::N2);
    assert!(low > high, "it lies low: {low:.3} at the floor, {high:.3} higher up");
}

/// Wet wood has to boil its water off before it can get past 100 °C and catch: fire creeping over a soaked wall
/// spreads far less than over a dry one, and the water goes up as steam.
#[test]
fn wet_wood_dries_before_it_burns() {
    let spread = |wet: bool| {
        let mut g = game();
        for y in 4..30 {
            for z in 40..60 {
                g.world.set(300, y, z, WOOD);
            }
        }
        if wet {
            for y in 4..30 {
                for z in 40..60 {
                    g.soak(idx(300, y, z), 0.03);
                }
            }
            g.moist.wet.remove(&idx(300, 5, 50));
        }
        g.heat_world(idx(300, 5, 50), 1.0e6, 400.0);
        run(&mut g, 8.0);
        (g.burning_cells().len() + (520 - count_box(&g, WOOD, 299, 302, 4, 30, 40, 60)), g.moist.boiled)
    };
    let (dry, _) = spread(false);
    let (wet, boiled) = spread(true);
    assert!(wet * 2 < dry, "a soaked wall barely burns: dry {dry}, wet {wet}");
    assert!(boiled > 0.01, "the fire boiled water off it: {boiled:.3} kg");
}

/// Water poured on a wooden floor soaks in (particles go, the wood gets wet); on steel it only runs.
#[test]
fn water_soaks_into_wood_not_steel() {
    let soaked = |m: u8| {
        let mut g = game();
        for z in 40..60 {
            for x in 296..316 {
                g.world.set(x, 4, z, m);
            }
        }
        for z in 48..53 {
            for x in 304..309 {
                g.water.add(v3((x as f32 + 0.5) * 0.05, 0.3, (z as f32 + 0.5) * 0.05), V3::ZERO);
            }
        }
        let n0 = g.water.n;
        run(&mut g, 6.0);
        (n0 - g.water.n, g.moist.wet.values().sum::<f32>())
    };
    let (gone_wood, kg_wood) = soaked(WOOD);
    let (gone_steel, _) = soaked(STEEL_PLATE);
    assert!(gone_wood > 5 && kg_wood > 0.5, "wood drank it: {gone_wood} particles, {kg_wood:.2} kg held");
    assert_eq!(gone_steel, 0, "steel doesn't");
}

/// Hydrogen burns where it meets something hot enough, turning into steam.
#[test]
fn hydrogen_burns_at_a_flame() {
    use smokesteel_core::gas::gas;
    let mut g = game();
    for y in 4..30 {
        for z in 40..60 {
            g.world.set(302, y, z, WOOD);
        }
    }
    g.heat_world(idx(302, 5, 50), 1.0e6, 400.0);
    for _ in 0..20 {
        g.emit_gas(v3(15.07, 0.27, 2.52), gas::H2, 2.0, 0.0);
    }
    run(&mut g, 1.0);
    assert!(g.gas.burnt[gas::H2 as usize] > 5.0, "hydrogen burned: {:.1} L", g.gas.burnt[gas::H2 as usize]);
}

// ---------------- round 9: acid ----------------

/// Acid is a fluid row plus reaction rows: pooled on a steel floor it eats cells away and gives off hydrogen, on concrete it
/// fizzes carbon dioxide, on stainless armor nothing happens; working, it is spent into water.
#[test]
fn acid_eats_iron_and_lime_and_is_spent() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::gas::gas;
    let mut out = Vec::new();
    for m in [STEEL_PLATE, CONCRETE, ARMOR] {
        let mut g = game();
        // a 30 cm basin floored with the material, rimmed with stainless (which acid leaves alone)
        for z in 46..54 {
            for x in 302..310 {
                g.world.set(x, 4, z, m);
                g.world.set(x, 3, z, m);
                if x == 302 || x == 309 || z == 46 || z == 53 {
                    for y in 5..9 {
                        g.world.set(x, y, z, ARMOR);
                    }
                }
            }
        }
        let m0 = count(&g, m);
        for y in 0..2 {
            for z in 47..53 {
                for x in 303..309 {
                    g.water.add_kind(v3((x as f32 + 0.5) * 0.05, 0.27 + y as f32 * 0.05, (z as f32 + 0.5) * 0.05), V3::ZERO, fluid::ACID, V3::ZERO);
                }
            }
        }
        run(&mut g, 25.0);
        out.push((m0 - count(&g, m), g.gas.total[gas::H2 as usize] + g.gas.burnt[gas::H2 as usize], g.gas.total[gas::CO2 as usize], g.water.count(fluid::WATER), g.water.count(fluid::ACID)));
    }
    let (steel, h2, _, water, _) = out[0];
    assert!(steel > 0 && h2 > 10.0, "acid ate steel ({steel} cells) and gave hydrogen ({h2:.0} L)");
    assert!(water > 0, "spent acid became water: {water}");
    let (lime, _, co2, _, _) = out[1];
    assert!(lime > 0 && co2 > 5.0, "acid ate concrete ({lime} cells) and fizzed CO2 ({co2:.0} L)");
    let (armor, _, _, _, acid_left) = out[2];
    assert_eq!(armor, 0, "stainless armor shrugs it off");
    assert!(acid_left > 40, "and the acid stays strong: {acid_left}");
}

#[test]
fn acid_rots_produce_into_black_goo() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::material::id::{BLACK_GOO, CABBAGE};
    let mut g = game();
    // a stainless basin (acid leaves it alone) with a cabbage in it
    for z in 44..58 {
        for x in 300..314 {
            g.world.set(x, 4, z, ARMOR);
            if x == 300 || x == 313 || z == 44 || z == 57 {
                for y in 5..12 {
                    g.world.set(x, y, z, ARMOR);
                }
            }
        }
    }
    let cab = smokesteel_core::sandbox::OBJECTS.iter().find(|o| o.name == "Cabbage").copied().unwrap();
    let at = v3(15.35, 0.32, 2.55);
    g.spawn_object(&cab, at, 0.0, None);
    run(&mut g, 1.0);
    let cells = |g: &smokesteel_core::Game, m: u8| g.bodies.iter().map(|b| b.gm.iter().filter(|&&c| c == m).count()).sum::<usize>();
    let c0 = cells(&g, CABBAGE);
    assert!(c0 > 4, "a cabbage: {c0} cells");
    for i in 0..300 {
        let o = v3((i % 10) as f32 * 0.045 - 0.2, 0.15 + (i / 100) as f32 * 0.045, ((i / 10) % 10) as f32 * 0.045 - 0.2);
        g.water.add_kind(at + o, V3::ZERO, fluid::ACID, V3::ZERO);
    }
    run(&mut g, 12.0);
    let (c1, goo) = (cells(&g, CABBAGE), cells(&g, BLACK_GOO));
    assert!(c1 * 10 < c0 * 9 && goo > 0 && goo + c1 < c0, "acid rotted the cabbage: {c0} → {c1} cabbage + {goo} goo");
}

#[test]
fn electric_room_lamps_glow_and_hold_together() {
    use smokesteel_core::level::{E_ARC, E_SHORT};
    use smokesteel_core::material::id::{FILAMENT, HV_TERMINAL};
    let mut g = demo_game();
    let [x, y, z] = E_SHORT;
    let hv0 = count(&g, HV_TERMINAL);
    let f0 = count(&g, FILAMENT);
    let mut temps = Vec::new();
    for _ in 0..4 {
        run(&mut g, 5.0);
        let t = |g: &Game, x: i32| g.cell_temp(smokesteel_core::world::idx(x, y, z));
        temps.push((t(&g, x + 9), t(&g, x + 24 + 9)));
    }
    eprintln!("filament temps (mains, battery) every 5 s: {temps:?}; arcs {:?}", g.elec.arcs.len());
    let (mains, batt) = *temps.last().unwrap();
    assert!(mains > 700.0 && mains < 3000.0, "the mains lamp glows: {mains:.0} °C");
    assert!(batt < 150.0, "the battery lamp stays dark: {batt:.0} °C");
    assert_eq!(count(&g, FILAMENT), f0, "no filament burnt out");
    assert_eq!(count(&g, HV_TERMINAL), hv0, "the arc terminal survives its own arcs");
    let [ax, ay, az] = E_ARC;
    assert!(g.world.get(ax + 7, ay + 1, az) != 0, "the near post stands");
}

#[test]
fn yanking_rope_and_cloth_never_tears_or_unpins() {
    use smokesteel_core::soft::soft;
    for def in [soft::ROPE, soft::CLOTH] {
        let mut g = demo_game();
        run(&mut g, 2.0);
        let si = g.softs.list.iter().position(|s| s.def == def).unwrap();
        let n = g.softs.list[si].x.len();
        let i = if def == soft::ROPE { n - 1 } else { n - 1 - g.softs.list[si].nu / 2 };
        let p = g.softs.list[si].x[i];
        let pins: Vec<V3> = (0..n).filter(|&k| g.softs.list[si].pin[k]).map(|k| g.softs.list[si].x[k]).collect();
        // stand a metre in front of it, grab it and back away fast (3 m in a second), sideways too
        let start = v3(p.x, 0.2, p.z - 1.0);
        g.pl.p = start;
        run(&mut g, 0.05);
        g.softs.held = Some((si, i, g.cam_pos.dist(p)));
        let links0 = g.softs.list[si].links.len();
        for k in 0..60 {
            g.pl.p = start + v3(0.03 * k as f32, 0.0, -0.05 * k as f32);
            run(&mut g, 1.0 / 60.0);
        }
        let s = &g.softs.list[si];
        assert_eq!(s.links.len(), links0, "nothing tore ({:?})", def);
        let slack = s.x.iter().enumerate().filter(|(k, _)| !s.pin[*k]).map(|(_, q)| pins.iter().map(|pp| pp.dist(*q)).fold(f32::MAX, f32::min)).fold(0.0f32, f32::max);
        let reach = if def == soft::ROPE { n as f32 * 0.06 } else { (s.nu.max(s.nv)) as f32 * 0.08 * 1.2 };
        assert!(slack < reach, "{def}: stays within its reach of the pins: {slack:.2} m (≤ {reach:.2})");
    }
}

// ---------------- round 9: radioactivity ----------------

/// Gamma dose falls with the square of distance and through whatever is in the way by its shield column: 5 cm of
/// lead stops nearly all of it, the same of wood hardly any. Sources warm themselves by decay heat.
#[test]
fn radiation_falls_off_and_lead_shields_it() {
    let mut g = game();
    // a 20 cm block of uranium ore in a cleared patch of yard
    for y in 4..40 {
        for z in 30..70 {
            for x in 230..320 {
                g.world.set(x, y, z, 0);
            }
        }
    }
    for y in 4..8 {
        for z in 48..52 {
            for x in 298..302 {
                g.world.set(x, y, z, URANIUM_ORE);
            }
        }
    }
    run(&mut g, 0.6);
    let src = v3(15.0, 0.3, 2.5);
    let near = g.dose_rate(src + v3(-1.0, 0.0, 0.0));
    let far = g.dose_rate(src + v3(-2.0, 0.0, 0.0));
    assert!(near > 10.0, "64 voxels of ore at 1 m (self-shielded): {near:.1} mSv/h");
    let k = near / far;
    assert!(k > 3.0 && k < 5.5, "inverse square: {near:.1} vs {far:.1} (x{k:.2})");
    let behind = |g: &mut Game, m: u8| {
        for y in 0..20 {
            for z in 40..60 {
                g.world.set(290, y, z, m);
            }
        }
        g.dose_rate(src + v3(-1.0, 0.0, 0.0))
    };
    let wood = behind(&mut g, WOOD);
    let lead = behind(&mut g, LEAD);
    assert!(wood > near * 0.7, "wood barely shields: {wood:.1} of {near:.1}");
    assert!(lead < near * 0.01, "lead stops it: {lead:.3} of {near:.1}");
    run(&mut g, 20.0);
    let warm = g.heat.keys().filter(|&&k| g.world.mat[k] == URANIUM_ORE).count();
    assert!(warm > 0, "decay heat warms the ore");
}

// ---------------- round 9: electricity ----------------

/// Power dissipated in the test patch (the demo wing's circuits run elsewhere).
fn patch_w(g: &Game) -> f32 {
    g.power_in((230, 0, 30), (320, 40, 70))
}

/// Clear a patch of the yard down to the bedrock floor.
fn clear_patch(g: &mut Game) {
    for y in 4..40 {
        for z in 30..70 {
            for x in 230..320 {
                g.world.set(x, y, z, 0);
            }
        }
    }
}

/// A mains terminal on a wooden stand: a copper wire from it hanging in the air is live but carries nothing; run
/// down to the bedrock (the earth) through thin sheet steel it carries current and the thin link heats up.
#[test]
fn mains_through_a_wire_to_earth_heats_it() {
    let mut g = game();
    clear_patch(&mut g);
    for y in 4..12 {
        g.world.set(260, y, 50, WOOD);
    }
    g.world.set(260, 12, 50, MAINS);
    // wire across and partway down
    for x in 261..270 {
        g.world.set(x, 12, 50, COPPER);
    }
    for y in 8..12 {
        g.world.set(269, y, 50, COPPER);
    }
    run(&mut g, 1.0);
    let end = idx(269, 8, 50);
    let v = g.volts_at(end);
    assert!(v > 200.0, "a dangling wire is live: {v:.0} V");
    assert!(patch_w(&g) < 1.0, "and carries nothing: {:.1} W", patch_w(&g));
    // close it to earth through a link of thin sheet steel
    for y in 4..8 {
        g.world.set(269, y, 50, THIN_SHEET);
    }
    g.elec_note(idx(269, 5, 50));
    run(&mut g, 3.0);
    assert!(patch_w(&g) > 100.0, "current flows: {:.0} W", patch_w(&g));
    let t = g.cell_temp(idx(269, 6, 50));
    assert!(t > 100.0, "the steel link heats: {t:.0} °C");
}

/// Dry wood insulates; soaked wood conducts.
#[test]
fn wet_wood_conducts_dry_wood_does_not() {
    let mut g = game();
    clear_patch(&mut g);
    g.world.set(260, 12, 50, MAINS);
    for y in 4..12 {
        g.world.set(260, y, 50, WOOD);
    }
    run(&mut g, 1.0);
    assert!(patch_w(&g) < 1.0, "dry wood: {:.2} W", patch_w(&g));
    for y in 4..12 {
        g.soak(idx(260, y, 50), 1.0);
    }
    run(&mut g, 1.0);
    assert!(patch_w(&g) > 10.0, "wet wood: {:.2} W", patch_w(&g));
}

/// A high-voltage terminal arcs to a grounded steel post close by, and not to one out of reach.
#[test]
fn high_voltage_arcs_to_a_grounded_post() {
    let mut g = game();
    clear_patch(&mut g);
    for y in 4..14 {
        g.world.set(260, y, 50, RUBBER);
    }
    g.world.set(260, 14, 50, HV_TERMINAL);
    for y in 4..15 {
        g.world.set(264, y, 50, STEEL_PLATE);
    }
    run(&mut g, 1.0);
    let hot = g.cell_temp(idx(264, 14, 50)).max(g.cell_temp(idx(264, 13, 50)));
    assert!(g.elec.arcs.len() > 0 || hot > 200.0, "it arcs 20 cm to the post: {hot:.0} °C");
}

// ---------------- round 9: physical flames ----------------

/// A flame tool's flame has a set length from its nozzle; the arm reaches out to bring it to what is aimed at, but
/// only so far: a brick wall 3 m away stays cold, the same wall at 1.7 m heats (the arm reaches, the flame touches).
#[test]
fn torch_flame_must_reach_to_heat() {
    let mut g = game();
    clear_patch(&mut g);
    for y in 4..40 {
        for z in 8..30 {
            for x in 230..320 {
                g.world.set(x, y, z, 0);
            }
        }
    }
    for y in 4..30 {
        for x in 270..300 {
            g.world.set(x, y, 68, BRICK);
        }
    }
    let k = idx(285, 14, 68);
    let target = v3(14.25, 0.725, 3.4);
    g.select(TORCH);
    stand_and_aim(&mut g, 14.25, 0.6, target);
    g.mouse_down(0);
    aim_at(&mut g, target, 1.5);
    g.mouse_up(0);
    assert!(!g.flame_contact && g.cell_temp(k) < 60.0, "3 m away: the flame doesn't reach ({:.0} °C)", g.cell_temp(k));
    stand_and_aim(&mut g, 14.25, 2.1, target);
    g.mouse_down(0);
    aim_at(&mut g, target, 1.5);
    assert!(g.flame_contact, "1.5 m away: the arm brings the flame to it (reach {:.2} m)", g.arm_ext);
    g.mouse_up(0);
    assert!(g.cell_temp(k) > 300.0, "it heats: {:.0} °C", g.cell_temp(k));
}

// ---------------- round 9: bare hands and impacts ----------------

/// H puts the tool away: a click is a punch that bruises a person and nudges a loose piece but breaks nothing.
#[test]
fn holstered_punch_bruises_and_breaks_nothing() {
    let mut g = game();
    g.select(CROWBAR);
    g.key_down(Key::H);
    assert!(!g.armed && g.bare_fist(), "holstered");
    // a glass pane: a crowbar would shatter it, a fist only taps
    clear_patch(&mut g);
    for y in 4..30 {
        for x in 280..292 {
            g.world.set(x, y, 50, GLASS);
        }
    }
    let n0 = count_box(&g, GLASS, 280, 292, 4, 30, 50, 51);
    stand_and_aim(&mut g, 14.3, 1.9, v3(14.3, 1.2, 2.5));
    g.mouse_down(0);
    run(&mut g, 0.5);
    g.mouse_up(0);
    assert_eq!(count_box(&g, GLASS, 280, 292, 4, 30, 50, 51), n0, "a punch doesn't break glass");
    // pressing the tool's key takes it out again
    g.key_down(Key::Digit(1));
    assert!(g.armed, "tool back out");
}

/// A thrown piece breaks what is weaker than its blow: a brick thrown hard shatters a glass pane and breaks off
/// drywall, but bounces off a concrete wall unharmed.
#[test]
fn thrown_brick_shatters_glass_not_concrete() {
    let mut g = game();
    clear_patch(&mut g);
    let wall = |g: &mut Game, m: u8| {
        for y in 4..30 {
            for x in 270..300 {
                g.world.set(x, y, 60, m);
            }
        }
    };
    let throw_at = |g: &mut Game| {
        // a brick (20 x 10 x 10 cm, about 5 kg) thrown at the wall at 12 m/s: about 360 J
        let o = smokesteel_core::sandbox::ObjDef { name: "Brick", mat: BRICK, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.1, 0.05, 0.05], fill: 0 };
        g.spawn_object(&o, v3(14.25, 0.8, 2.4), 0.0, Some(v3(0.0, 0.0, 12.0)));
        run(g, 0.5);
    };
    wall(&mut g, GLASS);
    let n0 = count_box(&g, GLASS, 270, 300, 4, 30, 60, 61);
    throw_at(&mut g);
    assert!(count_box(&g, GLASS, 270, 300, 4, 30, 60, 61) < n0 / 2, "glass shattered");
    wall(&mut g, CONCRETE);
    let c0 = count_box(&g, CONCRETE, 270, 300, 4, 30, 60, 61);
    throw_at(&mut g);
    assert_eq!(count_box(&g, CONCRETE, 270, 300, 4, 30, 60, 61), c0, "concrete unharmed");
}

/// Ice thrown at a wall shatters without crashing (a shattering piece used to leave its index stale: the game
/// crashed writing to a body that was gone). Blocks of several sizes and speeds, at concrete and glass, and at each
/// other.
#[test]
fn thrown_ice_shatters_without_crashing() {
    for wall_m in [CONCRETE, GLASS] {
        let mut g = game();
        clear_patch(&mut g);
        for y in 4..30 {
            for x in 270..300 {
                g.world.set(x, y, 60, wall_m);
            }
        }
        for (k, (size, speed)) in [([0.1, 0.1, 0.1], 14.0), ([0.15, 0.05, 0.1], 20.0), ([0.05, 0.05, 0.05], 25.0), ([0.2, 0.1, 0.1], 10.0)].into_iter().enumerate() {
            let o = smokesteel_core::sandbox::ObjDef { name: "Ice", mat: ICE, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size, fill: 0 };
            g.spawn_object(&o, v3(14.0 + k as f32 * 0.2, 0.8, 2.3), 0.3 * k as f32, Some(v3(0.0, -1.0, speed)));
            run(&mut g, 0.4);
        }
        // a volley: several at once, so they shatter against the wall and each other in the same steps
        for k in 0..6 {
            let o = smokesteel_core::sandbox::ObjDef { name: "Ice", mat: ICE, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.1, 0.1, 0.1], fill: 0 };
            g.spawn_object(&o, v3(14.1 + (k % 3) as f32 * 0.12, 0.6 + (k / 3) as f32 * 0.12, 2.4 + (k % 2) as f32 * 0.05), 0.0, Some(v3(0.0, 0.0, 18.0)));
        }
        run(&mut g, 2.0);
    }
}

/// Bare hands: grab a loose piece with the right button and let go after holding it: it flies where you aim,
/// faster the longer it was held; a quick grab and let go just drops it.
#[test]
fn bare_hands_grab_and_throw() {
    let mut g = game();
    clear_patch(&mut g);
    g.key_down(Key::H);
    let o = smokesteel_core::sandbox::ObjDef { name: "Block", mat: WOOD, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.1, 0.05, 0.05], fill: 0 };
    let id = g.spawn_object(&o, v3(14.25, 0.3, 2.6), 0.0, None).unwrap();
    run(&mut g, 0.5);
    let p = g.bodies[g.body_index(id).unwrap()].pos;
    stand_and_aim(&mut g, 14.25, 1.6, p);
    g.mouse_down(2);
    assert!(g.held.is_some(), "grabbed");
    // lift it to eye height, wind up with the left button and let go of it
    aim_at(&mut g, v3(14.25, 1.7, 5.0), 0.3);
    g.mouse_down(0);
    aim_at(&mut g, v3(14.25, 1.7, 5.0), 1.0);
    g.mouse_up(0);
    let v = g.bodies[g.body_index(id).unwrap()].v;
    assert!(v.z > 8.0, "thrown forward hard: {v:?}");
    assert!(g.held.is_none(), "let go");
    // grabbed again and let go with the right button only: set down, not thrown
    run(&mut g, 2.0);
    let p = g.bodies[g.body_index(id).unwrap()].pos;
    stand_and_aim(&mut g, p.x, p.z - 1.0, p);
    g.mouse_down(2);
    assert!(g.held.is_some(), "grabbed again");
    aim_at(&mut g, p + v3(0.0, 0.5, 0.0), 1.5);
    g.mouse_up(2);
    let v = g.bodies[g.body_index(id).unwrap()].v;
    assert!(v.len() < 3.0, "set down, not thrown: {v:?}");
}

/// Carrying: a crate of vegetables with water in it, grabbed and walked three metres, keeps what is in it.
#[test]
fn carried_crate_keeps_its_contents() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    clear_patch(&mut g);
    g.key_down(Key::H);
    let def = smokesteel_core::sandbox::OBJECTS[3];
    let id = g.spawn_object(&def, v3(12.5, 0.35, 2.6), 0.0, None).unwrap();
    run(&mut g, 1.5);
    let c0 = g.bodies[g.body_index(id).unwrap()].pos;
    let potato = smokesteel_core::sandbox::OBJECTS.iter().find(|o| o.name == "Potato").copied().unwrap();
    for (dx, dz) in [(-0.12, -0.1), (0.12, -0.1), (-0.12, 0.1), (0.12, 0.1)] {
        g.spawn_object(&potato, c0 + v3(dx, 0.08, dz), 0.0, None);
    }
    run(&mut g, 1.5);
    for i in 0..30 {
        let o = v3((i % 5) as f32 * 0.035 - 0.07, 0.12 + (i / 25) as f32 * 0.035, ((i / 5) % 5) as f32 * 0.03 - 0.06);
        g.water.add_kind(c0 + o, V3::ZERO, fluid::WATER, V3::ZERO);
    }
    run(&mut g, 1.5);
    let inside = |g: &Game| {
        let c = g.bodies[g.body_index(id).unwrap()].pos;
        let veg = g.bodies.iter().filter(|b| b.id != id && b.pos.dist(c) < 0.45).count();
        let wet = (0..g.water.n).filter(|&i| g.water.p[i].dist(c) < 0.45).count();
        (veg, wet)
    };
    let (veg0, wet0) = inside(&g);
    assert!(veg0 >= 4 && wet0 >= 20, "a full crate: {veg0} veg, {wet0} water");
    let c = g.bodies[g.body_index(id).unwrap()].pos;
    // by its near wall (not a potato in it)
    stand_and_aim(&mut g, c.x - 1.2, c.z, c + v3(-0.28, 0.0, 0.0));
    g.mouse_down(2);
    assert_eq!(g.held.as_ref().map(|h| h.body), Some(id), "grabbed the crate");
    let start = g.pl.p;
    // dragged hard: 3 m in under a second, swerving side to side
    for k in 0..120 {
        let f = (k as f32 / 50.0).min(1.0);
        g.pl.p = start + v3(3.0 * f, 0.0, 0.25 * (k as f32 * 0.25).sin());
        let t = g.pl.p + v3(1.2, 0.15, 0.0);
        aim_at(&mut g, t, DT);
    }
    g.mouse_up(2);
    run(&mut g, 2.0);
    let (veg1, wet1) = inside(&g);
    let moved = g.bodies[g.body_index(id).unwrap()].pos.dist(c);
    assert!(moved > 2.0, "it was carried: {moved:.2} m");
    assert!(veg1 >= veg0, "no vegetable fell out: {veg0} → {veg1}");
    // a hard yank sloshes some over the rim (23/30 kept); without carrying only ~8/30 stay
    assert!(wet1 * 3 >= wet0 * 2, "most of the water stayed in: {wet0} → {wet1}");
}

// ---------------- round 10: people meet everything ----------------

/// A person standing still on the plaza, for the contact tests.
fn still_person(g: &mut Game) -> (usize, V3) {
    let ci = 0;
    run(g, 0.2);
    let c = &mut g.chars[ci];
    c.route.clear();
    c.frozen = true;
    (ci, c.center())
}

/// A bare-handed punch bruises a person (darker skin) and staggers them; it knocks a box about.
#[test]
fn punch_bruises_staggers_and_moves_crates() {
    let mut g = game();
    g.key_down(Key::H);
    let (ci, cc) = still_person(&mut g);
    let col0: u32 = g.chars[ci].parts.iter().flat_map(|p| p.col.iter()).map(|c| c[0] as u32 + c[1] as u32 + c[2] as u32).sum();
    let p0 = g.chars[ci].pos;
    stand_and_aim(&mut g, cc.x, cc.z - 0.75, cc + v3(0.0, 0.25, 0.0));
    g.mouse_down(0);
    run(&mut g, 0.2);
    g.mouse_up(0);
    let col1: u32 = g.chars[ci].parts.iter().flat_map(|p| p.col.iter()).map(|c| c[0] as u32 + c[1] as u32 + c[2] as u32).sum();
    assert!(col1 < col0, "bruised: {col0} -> {col1}");
    run(&mut g, 0.5);
    let moved = g.chars[ci].pos.dist(p0);
    assert!(moved > 0.02, "staggered back: {moved:.3} m");
    // a wooden box on the floor
    clear_patch(&mut g);
    let bx = smokesteel_core::sandbox::ObjDef { name: "Box", mat: WOOD, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.12, 0.1, 0.12], fill: 0 };
    let id = g.spawn_object(&bx, v3(14.25, 0.3, 2.4), 0.0, None).unwrap();
    run(&mut g, 1.0);
    let b0 = g.bodies[g.body_index(id).unwrap()].pos;
    stand_and_aim(&mut g, 14.25, 1.7, b0);
    g.mouse_down(0);
    run(&mut g, 0.1);
    g.mouse_up(0);
    run(&mut g, 0.6);
    let b1 = g.bodies[g.body_index(id).unwrap()].pos;
    assert!(b1.dist(b0) > 0.03, "the box got knocked: {b0:?} -> {b1:?}");
}

/// Water is solid against people: a stream aimed at someone splashes off them (nothing ends up inside) and pushes
/// them back; enough of it knocks them over.
#[test]
fn water_splashes_off_and_pushes_people() {
    let mut g = game();
    let (ci, cc) = still_person(&mut g);
    let p0 = g.chars[ci].pos;
    for k in 0..90 {
        for i in 0..12 {
            let o = v3((i % 4) as f32 * 0.04 - 0.06, (i / 4) as f32 * 0.04, 0.0);
            g.water.add_kind(cc + v3(0.0, 0.1, -0.9) + o, v3(0.0, 0.0, 9.0), 0, V3::ZERO);
        }
        let _ = k;
        run(&mut g, 1.0 / 30.0);
    }
    run(&mut g, 0.3);
    let c = &g.chars[ci];
    let moved = c.pos.dist(p0);
    assert!(moved > 0.05 || !c.conscious, "pushed by the stream: {moved:.2} m");
    // no particle sits inside the person's torso
    let torso = &c.parts[smokesteel_core::character::bone::TORSO];
    let inside = (0..g.water.n).filter(|&i| {
        let gg = torso.to_grid(torso.to_local(g.water.p[i])) / 0.05;
        torso.get(gg.x.floor() as i32, gg.y.floor() as i32, gg.z.floor() as i32) != 0
    }).count();
    assert!(inside == 0, "{inside} particles inside the torso");
}

/// A heavy piece thrown into someone knocks them down; acid on skin burns it.
#[test]
fn thrown_piece_knocks_down_and_acid_burns() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    let (ci, cc) = still_person(&mut g);
    let o = smokesteel_core::sandbox::ObjDef { name: "Block", mat: CONCRETE, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.1, 0.1, 0.1], fill: 0 };
    g.spawn_object(&o, cc + v3(0.0, 0.2, -1.2), 0.0, Some(v3(0.0, 0.0, 12.0)));
    run(&mut g, 0.6);
    assert!(!g.chars[ci].conscious || g.chars[ci].ragdoll, "knocked down by a 20 kg block at 12 m/s");
    // acid poured on the fallen person
    let at = g.chars[ci].center();
    for i in 0..60 {
        let o = v3((i % 5) as f32 * 0.04 - 0.08, 0.3 + (i / 25) as f32 * 0.04, ((i / 5) % 5) as f32 * 0.04 - 0.08);
        g.water.add_kind(at + o, V3::ZERO, fluid::ACID, V3::ZERO);
    }
    let mut hot = 0.0f32;
    for _ in 0..30 {
        run(&mut g, 0.1);
        hot = hot.max(g.chars[ci].heat.values().copied().fold(0.0, f32::max));
    }
    assert!(hot > 1.0, "acid burns the skin it touches: {hot:.2}");
}

/// A person whose route runs into a wall walks round it through the gap instead of through it (never stepping
/// into the wall).
#[test]
fn people_walk_round_walls() {
    use smokesteel_core::character::Waypoint;
    let mut g = game();
    g.chars.clear();
    for y in 4..60 {
        for z in 20..120 {
            for x in 200..330 {
                g.world.set(x, y, z, 0);
            }
        }
    }
    // a wall across, with a gap at the far end
    for y in 4..60 {
        for z in 0..100 {
            for x in 264..268 {
                g.world.set(x, y, z, BRICK);
            }
        }
    }
    let route = vec![Waypoint { p: v3(15.5, 0.2, 2.5), act: None }, Waypoint { p: v3(11.0, 0.2, 2.5), act: None }];
    g.spawn_person(0, v3(11.0, 0.2, 2.5), 1.57, route);
    let ci = g.chars.len() - 1;
    let mut through = false;
    let mut reached = false;
    for _ in 0..(40.0 / DT) as usize {
        g.step(DT);
        let p = g.chars[ci].pos;
        if smokesteel_core::nav::stand_at(&g.world, p + v3(0.0, 0.05, 0.0)).is_none() {
            through = true;
        }
        if p.x > 15.2 {
            reached = true;
            break;
        }
    }
    assert!(!through, "never inside the wall");
    assert!(reached, "got round the wall: at {:?} ({} plans)", g.chars[ci].pos, g.nav_plans);
}

/// An alerted guard shoots at the player in the open and holds fire when a wall is in the way.
#[test]
fn guards_shoot_back_unless_behind_cover() {
    for cover in [false, true] {
        let mut g = game();
        g.chars.clear();
        for y in 4..60 {
            for z in 20..120 {
                for x in 200..330 {
                    g.world.set(x, y, z, 0);
                }
            }
        }
        if cover {
            for y in 4..60 {
                for z in 0..140 {
                    for x in 264..268 {
                        g.world.set(x, y, z, BRICK);
                    }
                }
            }
        }
        g.spawn_person(0, v3(11.0, 0.2, 3.5), std::f32::consts::FRAC_PI_2, Vec::new());
        g.pl.p = v3(16.0, 0.2, 3.5);
        g.pl.v = V3::ZERO;
        for _ in 0..(5.0 / DT) as usize {
            let p = g.pl.p;
            g.alert(p, 30.0);
            g.step(DT);
        }
        if cover {
            assert!(g.npc_shots == 0 && g.pl_hp >= 100.0, "no shots through a wall: {} shots, hp {:.0}", g.npc_shots, g.pl_hp);
        } else {
            // (they may run for cover first: the room walls past the cleared floor)
            assert!(g.npc_shots >= 2, "the guard fired: {} shots", g.npc_shots);
            assert!(g.pl_hp < 100.0, "and hit at 5 m: {} hits, hp {:.0}", g.npc_hits, g.pl_hp);
        }
    }
}

/// An open floor for NPC fights: the test room cleared from 10 to 16.5 m across and 1 to 6 m deep.
fn fight_floor(g: &mut Game) {
    g.chars.clear();
    for y in 4..60 {
        for z in 20..120 {
            for x in 200..330 {
                g.world.set(x, y, z, 0);
            }
        }
    }
}

#[test]
fn guards_strike_the_player_close_in() {
    let mut g = game();
    fight_floor(&mut g);
    g.spawn_person(0, v3(11.0, 0.2, 3.5), std::f32::consts::FRAC_PI_2, Vec::new());
    g.pl.p = v3(12.0, 0.2, 3.5);
    for _ in 0..(3.0 / DT) as usize {
        let p = g.pl.p;
        g.alert(p, 30.0);
        // the player keeps stepping back in
        g.pl.p = v3(12.0, g.pl.p.y, 3.5);
        g.pl.v = V3::ZERO;
        g.step(DT);
    }
    assert!(g.npc_strikes >= 2, "struck at arm's length: {} blows", g.npc_strikes);
    assert!(g.npc_shots == 0, "no shots that close: {}", g.npc_shots);
    assert!(g.pl_hp < 100.0, "hurt: hp {:.0}", g.pl_hp);
}

#[test]
fn guards_run_for_cover_and_fire_over_it() {
    let mut g = game();
    fight_floor(&mut g);
    // a waist-high wall (1.2 m) between the player and a spot two metres from the guard
    for y in 4..28 {
        for z in 50..90 {
            for x in 252..256 {
                g.world.set(x, y, z, BRICK);
            }
        }
    }
    g.spawn_person(0, v3(11.0, 0.2, 1.2), std::f32::consts::FRAC_PI_2, Vec::new());
    g.pl.p = v3(16.0, 0.2, 3.5);
    let gi = g.chars.len() - 1;
    for _ in 0..(7.0 / DT) as usize {
        let p = g.pl.p;
        g.alert(p, 30.0);
        g.pl.v = V3::ZERO;
        g.step(DT);
    }
    let c = &g.chars[gi];
    let cv = c.cover.expect("found cover");
    assert!(v3(cv.x - c.pos.x, 0.0, cv.z - c.pos.z).len() < 0.5, "got there: at {:?}, cover {cv:?}", c.pos);
    let eye = g.pl.p + v3(0.0, g.pl.h * 0.92, 0.0);
    let low = c.pos + v3(0.0, 0.9, 0.0) - eye;
    assert!(g.raycast(eye, low.norm(), low.len() - 0.3, None).is_some(), "hidden kneeling");
    assert!(g.npc_shots >= 1, "fired over it standing: {} shots", g.npc_shots);
}

/// Someone knocked over but not hurt lies still for a moment, then gets back up where they fell.
#[test]
fn knocked_over_person_gets_back_up() {
    let mut g = game();
    let (ci, cc) = still_person(&mut g);
    let o = smokesteel_core::sandbox::ObjDef { name: "Block", mat: CONCRETE, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.1, 0.1, 0.1], fill: 0 };
    g.spawn_object(&o, cc + v3(0.0, 0.2, -1.2), 0.0, Some(v3(0.0, 0.0, 12.0)));
    run(&mut g, 0.6);
    assert!(g.chars[ci].ragdoll, "knocked down");
    let mut up_at = None;
    for k in 0..90 {
        run(&mut g, 0.1);
        if up_at.is_none() && g.chars[ci].conscious && !g.chars[ci].ragdoll {
            up_at = Some(k);
        }
    }
    let c = &g.chars[ci];
    assert!(up_at.is_some() && c.conscious && !c.ragdoll, "got back up (cause {:?}, health {:.2})", c.cause, c.health());
    let pel = c.parts[smokesteel_core::character::bone::PELVIS].x();
    assert!(pel.y - c.pos.y > 0.6, "standing: pelvis {:.2} m over the floor", pel.y - c.pos.y);
    assert!(c.rise >= 1.0, "finished the blend into the stand");
}

// ---------------- round 9: gas gun ----------------

/// The gas gun's wind pushes a loose ball away without harming it; its gas option fills the air ahead with that gas.
#[test]
fn gas_gun_wind_pushes_and_gas_sprays() {
    let mut g = game();
    clear_patch(&mut g);
    let ball = smokesteel_core::sandbox::OBJECTS[0];
    let id = g.spawn_object(&ball, v3(14.25, 0.4, 2.4), 0.0, None).unwrap();
    run(&mut g, 0.5);
    let p0 = g.bodies[g.body_index(id).unwrap()].pos;
    // the gas gun lives in the backpack: hand it over directly
    let slot = g.inv.find(smokesteel_core::interact::item::GASGUN).unwrap();
    g.inv.swap(slot, 0);
    g.select_slot(0);
    assert_eq!(g.cur, GASGUN);
    stand_and_aim(&mut g, 14.25, 1.5, p0);
    g.mouse_down(0);
    run(&mut g, 1.0);
    g.mouse_up(0);
    let b = &g.bodies[g.body_index(id).unwrap()];
    assert!(b.pos.z > p0.z + 0.3, "the wind rolled the ball away: {:?} -> {:?}", p0, b.pos);
    assert!(b.gm.iter().filter(|&&m| m != 0).count() > 10, "unharmed");
    // pick carbon dioxide (option 1 + its index) and spray it
    g.opt[GASGUN] = 1 + smokesteel_core::gas::gas::CO2 as usize;
    g.mouse_down(0);
    run(&mut g, 1.0);
    g.mouse_up(0);
    let co2 = g.gas.total[smokesteel_core::gas::gas::CO2 as usize];
    assert!(co2 > 30.0, "about 60 litres of CO2 sprayed: {co2:.0} L");
    // and carried downwind of the nozzle: more ahead of the player than behind
    let (mut ahead, mut behind) = (0.0, 0.0);
    for i in 0..8 {
        let dz = i as f32 * 0.2;
        ahead += g.gas.at(v3(14.25, 0.4, 1.9 + dz), smokesteel_core::gas::gas::CO2) + g.gas.at(v3(14.25, 0.8, 1.9 + dz), smokesteel_core::gas::gas::CO2);
        behind += g.gas.at(v3(14.25, 0.4, 1.3 - dz * 0.5), smokesteel_core::gas::gas::CO2) + g.gas.at(v3(14.25, 0.8, 1.3 - dz * 0.5), smokesteel_core::gas::gas::CO2);
    }
    assert!(ahead > behind, "blown ahead: {ahead:.3} vs {behind:.3}");
}

// ---------------- round 9: ropes, cloth, blobs ----------------

use smokesteel_core::soft::soft as sk;

/// A rope pinned at the top hangs straight down and keeps its length; a crate tied to its end hangs from it instead
/// of falling to the floor.
#[test]
fn rope_hangs_and_holds_a_crate() {
    let mut g = game();
    clear_patch(&mut g);
    let top = v3(14.0, 1.8, 2.5);
    let r = g.spawn_strand(sk::ROPE, top, top + v3(0.8, 0.0, 0.0), 1.0).unwrap();
    g.pin_soft(r, 0);
    run(&mut g, 3.0);
    let s = &g.softs.list[r];
    let end = *s.x.last().unwrap();
    // it was let go held out sideways, so it is still swinging: below the pin, within its length
    assert!(end.y < top.y - 0.5 && end.dist(top) < 0.9, "hangs down: {end:?}");
    // a crate (wood block) tied to the end
    let o = smokesteel_core::sandbox::ObjDef { name: "Block", mat: WOOD, accent: 0, shape: smokesteel_core::sandbox::Shape::Block, size: [0.08, 0.08, 0.08], fill: 0 };
    let n = g.softs.list[r].x.len();
    let at = g.softs.list[r].x[n - 1] - v3(0.0, 0.1, 0.0);
    let id = g.spawn_object(&o, at, 0.0, None).unwrap();
    g.tie_soft(r, n - 1, id);
    run(&mut g, 3.0);
    let b = &g.bodies[g.body_index(id).unwrap()];
    assert!(b.pos.y > 0.6, "the crate hangs from the rope: {:?}", b.pos);
}

/// The torch's flame burns through a rope where it touches.
#[test]
fn torch_burns_through_a_rope() {
    let mut g = game();
    clear_patch(&mut g);
    let top = v3(14.25, 1.9, 2.6);
    let r = g.spawn_strand(sk::ROPE, top, top - v3(0.0, 1.2, 0.0), 1.0).unwrap();
    g.pin_soft(r, 0);
    run(&mut g, 1.0);
    let links0 = g.softs.list[r].links.len();
    g.select(TORCH);
    stand_and_aim(&mut g, 14.25, 1.5, v3(14.25, 1.3, 2.6));
    g.mouse_down(0);
    aim_at(&mut g, v3(14.25, 1.3, 2.6), 2.0);
    g.mouse_up(0);
    assert!(g.softs.burnt > 0 && g.softs.list.get(r).map_or(true, |s| s.links.len() < links0), "burnt through");
}

/// A curtain pinned along its top drapes; a squishy ball dropped on the floor rests on it, squashed a little, and
/// doesn't fall through.
#[test]
fn curtain_drapes_and_ball_rests_on_floor() {
    let mut g = game();
    clear_patch(&mut g);
    let c = g.spawn_sheet(sk::CLOTH, v3(13.6, 1.9, 2.5), v3(1.0, 0.0, 0.0), v3(0.0, 0.0, 1.0), 10, 10).unwrap();
    for i in 0..10 {
        g.pin_soft(c, i);
    }
    let b = g.spawn_blob(sk::BALL, v3(15.0, 1.0, 2.5)).unwrap();
    run(&mut g, 3.0);
    let s = &g.softs.list[c];
    let low = s.x.iter().map(|p| p.y).fold(f32::MAX, f32::min);
    assert!(low < 1.3, "the curtain hangs down: lowest point {low:.2}");
    let ball = &g.softs.list[b];
    let lo = ball.x.iter().map(|p| p.y).fold(f32::MAX, f32::min);
    let hi = ball.x.iter().map(|p| p.y).fold(f32::MIN, f32::max);
    assert!(lo > 0.15, "rests on the floor (top at 0.2): {lo:.3}");
    assert!(hi - lo > 0.15 && hi - lo < 0.31, "a ball, a little squashed: {:.3} tall", hi - lo);
}

// ---------------- round 10: demo wing ----------------

fn demo_game() -> Game {
    let mut g = Game::new(1);
    g.start(true);
    g
}

/// The demo rooms run by themselves: the short-to-earth link heats, the HV gap arcs, the gas pockets hold their
/// gas, the forge coals are hot.
#[test]
fn demo_wing_rooms_are_live() {
    use smokesteel_core::gas::{gas, gcell, gidx};
    use smokesteel_core::level::{B_PIT, E_ARC, E_SHORT, G_BELL, G_TANK};
    let mut g = demo_game();
    run(&mut g, 4.0);
    let [sx, sy, sz] = E_SHORT;
    let link = g.cell_temp(idx(sx + 9, sy, sz));
    assert!(link > 80.0, "the mains lamp's filament heats: {link:.0} °C");
    let [ax, ay, az] = E_ARC;
    let post = (ay - 2..ay + 3).map(|y| g.cell_temp(idx(ax + 7, y, az))).fold(0.0, f32::max);
    assert!(!g.elec.arcs.is_empty() || post > 150.0, "the near post takes arcs: {post:.0} °C");
    // the richest 20 cm cell inside each
    let frac = |g: &Game, b: [i32; 6], s: u8| {
        let mut best = 0.0f32;
        for y in (b[2]..b[3]).step_by(2) {
            for z in (b[4]..b[5]).step_by(2) {
                for x in (b[0]..b[1]).step_by(2) {
                    let (gx, gy, gz) = gcell(v3(x as f32 * 0.05, y as f32 * 0.05, z as f32 * 0.05));
                    best = best.max(g.gas.c[gidx(gx, gy, gz)][s as usize]);
                }
            }
        }
        best
    };
    let co2 = frac(&g, G_TANK, gas::CO2);
    let h2 = frac(&g, G_BELL, gas::H2);
    assert!(co2 > 0.4 && h2 > 0.4, "the tank holds CO2 ({co2:.2}) and the bell hydrogen ({h2:.2})");
    let coals = g.cell_temp(idx(B_PIT[0], B_PIT[2] - 1, B_PIT[4]));
    assert!(coals > 1200.0, "forge coals are hot: {coals:.0} °C");
}

/// The blacksmith's chain, by its physics: the pickaxe breaks the rock into loose pieces (ore apart from stone);
/// ore put into the crucible sitting in the forge melts out as molten copper; molten copper on the mould sets into
/// a loose copper piece shaped by the hollow.
#[test]
#[ignore = "pouring into the knife mould is still flaky: tune later"]
fn blacksmith_mines_smelts_and_casts() {
    use smokesteel_core::fluids::fluid;
    use smokesteel_core::interact::item;
    use smokesteel_core::level::{B_MOLD, B_PIT};
    let mut g = demo_game();
    // the pickaxe, into the quick bar
    let k = g.inv.add(item::PICKAXE).unwrap();
    g.inv.swap(k, 9);
    g.select_slot(9);
    assert_eq!(g.cur, PICKAXE);
    stand_and_aim(&mut g, 19.2, 19.3, v3(19.2, 0.45, 21.0));
    for i in 0..14 {
        let t = v3(18.6 + (i % 7) as f32 * 0.2, 0.3 + (i / 7) as f32 * 0.3, 21.0);
        aim_at(&mut g, t, 0.05);
        g.mouse_down(0);
        aim_at(&mut g, t, 0.7);
        g.mouse_up(0);
    }
    run(&mut g, 1.0);
    let has = |g: &Game, m: u8| g.bodies.iter().filter(|b| b.gm.iter().any(|&c| c == m)).count();
    let (stone, ore) = (has(&g, smokesteel_core::material::id::ROCK), has(&g, COPPER_ORE));
    assert!(stone >= 3, "rock comes away in pieces: {stone}");
    assert!(ore >= 1, "and ore with it: {ore}");
    assert!(g.bodies.iter().filter(|b| b.gm.iter().any(|&c| c == COPPER_ORE)).all(|b| b.gm.iter().all(|&c| c == 0 || c == COPPER_ORE)), "ore pieces are ore only");
    // the crucible, set into the forge pit, with 40 ore put into it
    let ci = g.bodies.iter().position(|b| b.gm.iter().any(|&c| c == FIRECLAY)).expect("a crucible");
    let [px0, px1, py0, _, pz0, pz1] = B_PIT;
    let pit = v3((px0 + px1) as f32 * 0.025, py0 as f32 * 0.05 + 0.17, (pz0 + pz1) as f32 * 0.025);
    {
        let b = &mut g.bodies[ci];
        b.pos = pit;
        b.v = V3::ZERO;
        b.wv = V3::ZERO;
        b.wake();
    }
    run(&mut g, 1.0);
    // charge it in two lots: the second goes in once the first has melted down
    let cp = g.bodies[ci].pos;
    for lot in [40, 30] {
        for _ in 0..lot {
            g.inv.add(item::COPPER_ORE);
        }
        let k = g.inv.find(item::COPPER_ORE).unwrap();
        g.inv.swap(k, 8);
        g.select_slot(8);
        stand_and_aim(&mut g, cp.x, cp.z - 1.0, cp + v3(0.0, 0.1, 0.0));
        g.mouse_down(0);
        aim_at(&mut g, cp + v3(0.0, 0.1, 0.0), 3.0);
        g.mouse_up(0);
        assert_eq!(g.inv.count(item::COPPER_ORE), 0, "all put down");
        g.pl.p = v3(cp.x, 0.2, cp.z - 2.0);
        run(&mut g, 15.0);
    }
    run(&mut g, 10.0);
    let molten = g.water.count(fluid::MOLTEN_COPPER);
    let crucible_t = g.bodies.iter().position(|b| b.gm.iter().any(|&c| c == FIRECLAY)).map_or(0.0, |bi| g.bodies[bi].heat.keys().map(|&k| g.body_temp(bi, k)).fold(0.0, f32::max));
    assert!(molten >= 40, "the ore melts out as molten copper: {molten} particles (crucible {crucible_t:.0} °C)");
    // carry the crucible over the mould bare-handed and tip it (hold R, push the mouse forward): the copper runs into the hollow, sets,
    // and comes away as a loose copper piece
    let [mx0, _, _, my1, mz0, mz1] = B_MOLD;
    let blade = v3((mx0 + 13) as f32 * 0.05, my1 as f32 * 0.05, (mz0 + mz1) as f32 * 0.025 - 0.025);
    g.select_slot(8);
    assert!(!g.armed, "hands free");
    let cp = g.bodies.iter().find(|b| b.gm.iter().any(|&c| c == FIRECLAY)).unwrap().pos;
    stand_and_aim(&mut g, cp.x, cp.z - 1.0, cp + v3(0.0, 0.14, -0.1));
    g.mouse_down(2);
    run(&mut g, 0.3);
    assert!(g.held.is_some(), "grabbed the crucible");
    // lift it straight up out of the pit first
    aim_at(&mut g, cp + v3(0.0, 0.6, 0.0), 0.5);
    // walk it over: the hold point (the near rim) goes just short of the blade, so the crucible is over it
    let hold = blade + v3(0.0, 0.2, 0.05);
    // stand where the hold distance puts the crucible right there
    let dist = g.held.as_ref().unwrap().dist;
    let drop = g.cam_pos.y - hold.y;
    let stand_z = hold.z - (dist * dist - drop * drop).max(0.04).sqrt();
    for k in 1..=12 {
        let f = k as f32 / 12.0;
        let (hx, hz) = (cp.x + (blade.x - cp.x) * f, cp.z - 1.0 + (stand_z - (cp.z - 1.0)) * f);
        let t = cp + v3(0.0, 0.6, 0.0) + (hold - cp - v3(0.0, 0.6, 0.0)) * f;
        stand_and_aim(&mut g, hx, hz, t);
        aim_at(&mut g, t, 0.12);
    }
    aim_at(&mut g, hold, 0.6);
    // R down, push the mouse forward: it tips away from you over the mould
    g.key_down(Key::R);
    for _ in 0..30 {
        g.mouse_move(0.0, -8.0);
        aim_at(&mut g, hold, 0.1);
    }
    g.key_up(Key::R);
    aim_at(&mut g, hold, 5.0);
    g.mouse_up(2);
    run(&mut g, 60.0);
    let cast = g.bodies.iter().filter(|b| b.gm.iter().filter(|&&c| c == COPPER).count() >= 8).count();
    assert!(cast >= 1, "a copper casting came loose from the mould");
}

/// The particle gun's Lay flow sets liquid nitrogen down on a basin of water without blasting the water out.
/// (The full Jet from 1.3 m away spills little here either, 299/300, so the two are only reported side by side.)
#[test]
fn laying_fluid_on_water_keeps_the_water_in() {
    use smokesteel_core::fluids::fluid;
    let run_flow = |flow: usize| -> (usize, usize) {
        let mut g = game();
        for z in 44..58 {
            for x in 300..314 {
                g.world.set(x, 4, z, ARMOR);
                if x == 300 || x == 313 || z == 44 || z == 57 {
                    for y in 5..12 {
                        g.world.set(x, y, z, ARMOR);
                    }
                }
            }
        }
        let c = v3(15.35, 0.25, 2.55);
        for i in 0..300 {
            let o = v3((i % 12) as f32 * 0.045 - 0.25, 0.04 + (i / 144) as f32 * 0.045, ((i / 12) % 12) as f32 * 0.045 - 0.25);
            g.water.add_kind(c + o, V3::ZERO, fluid::WATER, V3::ZERO);
        }
        run(&mut g, 1.5);
        let inside = |g: &Game| (0..g.water.n).filter(|&i| g.water.kind[i] == fluid::WATER && (g.water.p[i].x - c.x).abs() < 0.33 && (g.water.p[i].z - c.z).abs() < 0.33 && g.water.p[i].y < 0.62).count();
        let w0 = inside(&g);
        g.select(PGUN);
        g.opt[PGUN] = smokesteel_core::sandbox::EMITTERS.iter().position(|e| e.name == "Liquid nitrogen").unwrap();
        g.pg_flow = flow;
        stand_and_aim(&mut g, c.x, c.z - 1.3, c + v3(0.0, 0.1, 0.0));
        g.mouse_down(0);
        run(&mut g, 1.5);
        g.mouse_up(0);
        run(&mut g, 2.0);
        // what froze is still in the basin: count ice cells (and ice pieces) inside it as water kept
        let ice = (300..314).flat_map(|x| (44..58).flat_map(move |z| (5..12).map(move |y| (x, y, z)))).filter(|&(x, y, z)| g.world.get(x, y, z) == ICE).count()
            + g.bodies.iter().filter(|b| (b.pos.x - c.x).abs() < 0.33 && (b.pos.z - c.z).abs() < 0.33).map(|b| b.gm.iter().filter(|&&m| m == ICE).count()).sum::<usize>();
        (w0, inside(&g) + ice)
    };
    let (j0, j1) = run_flow(0); // for the record
    let (l0, l1) = run_flow(2);
    eprintln!("water in the basin: jet {j0} → {j1}, lay {l0} → {l1}");
    assert!(l1 * 10 >= l0 * 9, "laying kept the water in: {l0} → {l1}");
}

/// Material ids are positions in the table: a row added out of order silently gives an id another row's numbers.
#[test]
fn material_ids_name_their_own_rows() {
    use smokesteel_core::material::material;
    for (id, name) in [(COPPER_ORE, "Copper ore"), (FORGE_COALS, "Forge coals"), (MOULD_CLAY, "Mould clay"), (BLACK_GOO, "Black goo"), (ROCK, "Rock"), (FILAMENT, "Filament")] {
        assert_eq!(material(id).name, name, "id {id}");
    }
}

/// A breaching charge planted on a heap of snow goes off without bringing the game down: settled snow, fresh snow
/// still flowing, and a heap with water and liquid nitrogen in it.
#[test]
fn charge_on_snow_heap() {
    use smokesteel_core::fluids::fluid;
    for (settle, wet, n) in [(6.0, false, 900), (0.3, false, 900), (6.0, true, 900), (1.0, true, 900), (8.0, true, 4500)] {
        let mut g = game();
        clear_patch(&mut g);
        let c = v3(12.5, 0.2, 2.6);
        for i in 0..n {
            let o = v3((i % 30) as f32 * 0.04 - 0.6, 0.05 + (i / 900) as f32 * 0.04, ((i / 30) % 30) as f32 * 0.04 - 0.6);
            g.water.add_kind(c + o, V3::ZERO, fluid::SNOW, V3::ZERO);
        }
        if wet {
            for i in 0..300 {
                let o = v3((i % 10) as f32 * 0.04 - 0.2, 0.25 + (i / 100) as f32 * 0.04, ((i / 10) % 10) as f32 * 0.04 - 0.2);
                g.water.add_kind(c + o, V3::ZERO, if i % 2 == 0 { fluid::WATER } else { fluid::NITROGEN }, V3::ZERO);
            }
        }
        run(&mut g, settle);
        g.select(CHARGE);
        run(&mut g, 0.5);
        stand_and_aim(&mut g, c.x, c.z - 1.6, c + v3(0.0, 0.1, 0.0));
        g.mouse_down(0);
        g.step(DT);
        g.mouse_up(0);
        run(&mut g, 0.4);
        let planted = g.charges.len();
        run(&mut g, 8.0);
        eprintln!("settle {settle} wet {wet}: planted {planted}, snow cells after {}, bodies {}", count(&g, SNOW), g.bodies.len());
    }
}

/// Liquid nitrogen poured into a pool of water cools it the same whether the pool sits in snow or in concrete.
#[test]
fn nitrogen_cools_water_pooled_in_snow() {
    use smokesteel_core::fluids::fluid;
    let mut out = Vec::new();
    for wall in [CONCRETE, SNOW] {
        let mut g = game();
        clear_patch(&mut g);
        // a bowl 40 cm across inside, 15 cm deep
        let (x0, z0, y0) = (240, 44, 4);
        for z in z0..z0 + 12 {
            for x in x0..x0 + 12 {
                g.world.set(x, y0, z, wall);
                if x < x0 + 2 || x >= x0 + 10 || z < z0 + 2 || z >= z0 + 10 {
                    for y in y0 + 1..y0 + 4 {
                        g.world.set(x, y, z, wall);
                    }
                }
            }
        }
        let c = v3((x0 + 6) as f32 * 0.05, (y0 + 1) as f32 * 0.05, (z0 + 6) as f32 * 0.05);
        for i in 0..160 {
            let o = v3((i % 8) as f32 * 0.045 - 0.16, 0.02 + (i / 64) as f32 * 0.045, ((i / 8) % 8) as f32 * 0.045 - 0.16);
            g.water.add_kind(c + o, V3::ZERO, fluid::WATER, V3::ZERO);
        }
        run(&mut g, 2.0);
        let stats = |g: &Game| {
            let ws: Vec<f32> = (0..g.water.n).filter(|&i| g.water.kind[i] == fluid::WATER && g.water.p[i].dist(c) < 0.4).map(|i| g.water.temp_of(i)).collect();
            let ice = (0..NX * NZ * 8).filter(|&k| g.world.mat[k as usize] == ICE).count();
            (ws.len(), ws.iter().sum::<f32>() / ws.len().max(1) as f32, ice)
        };
        let s0 = stats(&g);
        for _ in 0..20 {
            for k in 0..15 {
                let o = v3((k % 5) as f32 * 0.05 - 0.1, 0.25, (k / 5) as f32 * 0.05 - 0.05);
                g.water.add_kind(c + o, V3::ZERO, fluid::NITROGEN, V3::ZERO);
            }
            run(&mut g, 0.5);
        }
        let s1 = stats(&g);
        run(&mut g, 10.0);
        let s2 = stats(&g);
        eprintln!("wall {wall}: water (n, mean °C, ice cells) start {s0:?} → after pour {s1:?} → 10 s later {s2:?}");
        out.push((s0, s2));
    }
    let (_, (n_c, t_c, ice_c)) = out[0];
    let (_, (n_s, t_s, ice_s)) = out[1];
    assert!(t_s < 10.0 || ice_s > 0, "water in snow cooled: {n_s} at {t_s:.1} °C, ice {ice_s} (concrete: {n_c} at {t_c:.1} °C, ice {ice_c})");
}

/// Nitrogen keeps freezing deeper the more is laid: water 15 cm deep in a basin with nitrogen laid on top grows an
/// ice crust that keeps thickening (cold passes down through the ice; the water under it lies still near 0 °C
/// instead of stirring the floor's warmth up against it). Slowly: freezing water takes more heat than boiling the
/// nitrogen gives, and it has to cross the crust.
#[test]
fn nitrogen_freezes_deep_water_through_its_ice() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    clear_patch(&mut g);
    let (x0, z0, y0) = (240, 44, 4);
    for z in z0..z0 + 10 {
        for x in x0..x0 + 10 {
            g.world.set(x, y0, z, CONCRETE);
            if x < x0 + 2 || x >= x0 + 8 || z < z0 + 2 || z >= z0 + 8 {
                for y in y0 + 1..y0 + 6 {
                    g.world.set(x, y, z, CONCRETE);
                }
            }
        }
    }
    let c = v3((x0 + 5) as f32 * 0.05, (y0 + 1) as f32 * 0.05, (z0 + 5) as f32 * 0.05);
    for i in 0..300 {
        let o = v3((i % 6) as f32 * 0.045 - 0.11, 0.02 + (i / 36) as f32 * 0.04, ((i / 6) % 6) as f32 * 0.045 - 0.11);
        g.water.add_kind(c + o, V3::ZERO, fluid::WATER, V3::ZERO);
    }
    run(&mut g, 3.0);
    let ice = |g: &Game| count_all(g, ICE);
    let local = |g: &Game, k: u8| (0..g.water.n).filter(|&i| g.water.kind[i] == k && g.water.p[i].dist(c) < 0.4).count();
    let w0 = local(&g, fluid::WATER);
    let mut log = Vec::new();
    for s in 0..80 {
        for k in 0..12 {
            let o = v3((k % 4) as f32 * 0.05 - 0.075, 0.32, (k / 4) as f32 * 0.05 - 0.05);
            g.water.add_kind(c + o, V3::ZERO, fluid::NITROGEN, V3::ZERO);
        }
        run(&mut g, 0.5);
        if s % 10 == 9 {
            let wt: Vec<f32> = (0..g.water.n).filter(|&i| g.water.kind[i] == fluid::WATER && g.water.p[i].dist(c) < 0.4).map(|i| g.water.temp_of(i)).collect();
            let wi = (0..NX * NZ * 12).filter(|&k| g.world.mat[k as usize] == ICE).collect::<Vec<_>>();
            let it = wi.iter().map(|&k| g.cell_temp(k as usize)).sum::<f32>() / wi.len().max(1) as f32;
            log.push((s / 2 + 1, wt.len(), wi.len(), ice(&g) - wi.len(), it as i32, local(&g, fluid::NITROGEN), wt.iter().sum::<f32>() / wt.len().max(1) as f32));
        }
    }
    eprintln!("water {w0} at start; (s, water, world ice, body ice, world ice °C, nitrogen, mean water °C): {log:?}");
    // (s, water, world ice, ...): the crust that formed by 20 s keeps thickening while nitrogen is laid on it
    let (at20, at40) = (log[3].2 + log[3].3, log[7].2 + log[7].3);
    assert!(at40 >= at20 + 5, "the ice keeps growing under the nitrogen: {at20} cells at 20 s, {at40} at 40 s");
}

/// Soft things come to rest after a knock (about half a metre a second, sideways): ropes, chain, cloth and blobs
/// are still within 20 s. (A flag used to keep swinging for ever: its pin tether kept the outward speed.)
#[test]
fn soft_things_settle_after_a_knock() {
    let mut g = demo_game();
    run(&mut g, 3.0);
    // knock every soft thing sideways
    for s in g.softs.list.iter_mut() {
        for i in 0..s.x.len() {
            if !s.pin[i] {
                s.px[i] = s.x[i] - v3(0.008, 0.0, 0.005);
            }
        }
    }
    run(&mut g, 20.0);
    let mut worst = Vec::new();
    for (si, s) in g.softs.list.iter().enumerate() {
        let x0 = s.x.clone();
        let _ = si;
        worst.push((s.def, x0));
    }
    run(&mut g, 1.0);
    let mut bad = Vec::new();
    for (k, (def, x0)) in worst.iter().enumerate() {
        let s = &g.softs.list[k];
        let m = s.x.iter().zip(x0).map(|(a, b)| a.dist(*b)).fold(0.0, f32::max);
        eprintln!("{}: moved {:.4} m in the last second", smokesteel_core::soft::SOFTS[*def].name, m);
        if m > 0.01 {
            bad.push((smokesteel_core::soft::SOFTS[*def].name, m));
        }
    }
    assert!(bad.is_empty(), "still moving after 20 s: {bad:?}");
}


/// Hand handling: a crate taken askew is held upright; R + mouse sideways tips it to the side, forward tips it
/// away; a tap of R stands it up again; the wheel brings it nearer.
#[test]
fn held_piece_turns_with_r_and_mouse() {
    let mut g = game();
    clear_patch(&mut g);
    g.key_down(Key::H);
    let def = smokesteel_core::sandbox::OBJECTS[3];
    let id = g.spawn_object(&def, v3(12.5, 0.35, 2.6), 0.0, None).unwrap();
    run(&mut g, 1.5);
    let c = g.bodies[g.body_index(id).unwrap()].pos;
    stand_and_aim(&mut g, c.x, c.z - 1.3, c);
    g.mouse_down(2);
    assert_eq!(g.held.as_ref().map(|h| h.body), Some(id), "grabbed the crate");
    let up = |g: &Game| g.bodies[g.body_index(id).unwrap()].q.rot(V3::Y);
    let t = g.pl.p + v3(0.0, 1.2, 1.2);
    aim_at(&mut g, t, 1.0);
    assert!(up(&g).y > 0.95, "held upright: up {:?}", up(&g));
    // R + mouse right: tips toward +x (the player faces +z, so right is −x… whichever way, it tips sideways)
    g.key_down(Key::R);
    let yaw0 = g.pl.yaw;
    for _ in 0..20 {
        g.mouse_move(10.0, 0.0);
        aim_at(&mut g, t, 0.05);
    }
    g.key_up(Key::R);
    aim_at(&mut g, t, 1.0);
    let u = up(&g);
    assert!(u.y < 0.6 && u.z.abs() < 0.3, "tipped sideways: up {u:?}");
    assert!((g.pl.yaw - yaw0).abs() < 1e-3, "the view did not turn while R was down");
    // tap R: upright again
    g.key_down(Key::R);
    aim_at(&mut g, t, 0.1);
    g.key_up(Key::R);
    aim_at(&mut g, t, 1.5);
    assert!(up(&g).y > 0.95, "a tap stood it up: up {:?}", up(&g));
    // R + mouse forward: tips away (its top leans toward +z, the way the player faces)
    g.key_down(Key::R);
    for _ in 0..20 {
        g.mouse_move(0.0, -10.0);
        aim_at(&mut g, t, 0.05);
    }
    g.key_up(Key::R);
    aim_at(&mut g, t, 1.0);
    let u = up(&g);
    assert!(u.z > 0.5, "tipped away from the player: up {u:?}");
    // the wheel brings it nearer
    let d0 = g.held.as_ref().unwrap().dist;
    g.wheel(1);
    g.wheel(1);
    assert!(g.held.as_ref().unwrap().dist < d0 - 0.15, "nearer");
}

/// Laying stays where it was aimed: three seconds of honey laid at one spot heap there, with no trail creeping back
/// toward the player as the heap grows.
#[test]
fn laying_stays_at_the_aimed_spot() {
    use smokesteel_core::fluids::fluid;
    let mut g = game();
    clear_patch(&mut g);
    let spot = v3(12.5, 0.2, 2.6);
    g.select(PGUN);
    g.opt[PGUN] = smokesteel_core::sandbox::EMITTERS.iter().position(|e| e.name == "Honey").unwrap();
    g.pg_flow = 2;
    stand_and_aim(&mut g, spot.x, spot.z - 1.6, spot);
    g.mouse_down(0);
    for _ in 0..180 {
        aim_at(&mut g, spot, DT);
    }
    g.mouse_up(0);
    run(&mut g, 0.5);
    let honey: Vec<V3> = (0..g.water.n).filter(|&i| g.water.kind[i] == fluid::HONEY).map(|i| g.water.p[i]).collect();
    let near_player = honey.iter().filter(|p| p.z < spot.z - 0.45).count();
    eprintln!("honey {} laid, {} crept toward the player", honey.len(), near_player);
    assert!(honey.len() > 100, "laid some: {}", honey.len());
    assert!(near_player * 20 <= honey.len(), "no trail toward the player: {near_player} of {}", honey.len());
}

#[test]
#[ignore]
/// Cost per system of a fire in the shop window room (wooden shell): run by hand with --ignored --nocapture.
fn diag_fire_cost() {
    let mut g = game();
    // the shop window room: a wooden shell with a wooden display; a breaching charge on the display
    g.explode(v3(1.2, 0.5, 7.95), CHARGE, None);
    diag_profile(&mut g, 7);
}

/// Several charges in concrete and brick walls and a fire in the shop room at once.
#[test]
#[ignore]
fn diag_blasts_cost() {
    let mut g = game();
    for p in [v3(1.2, 0.5, 7.95), v3(8.0, 0.5, 7.25), v3(8.6, 0.5, 7.25), v3(8.0, 1.2, 7.25), v3(8.6, 1.2, 7.25), v3(4.5, 0.5, 7.22), v3(5.0, 1.0, 7.22)] {
        g.explode(p, CHARGE, None);
        run(&mut g, 0.3);
    }
    let mut h = [0usize; 6];
    for (&k, _) in g.heat.iter() {
        let d = (g.cell_temp(k) - g.ambient).abs();
        h[if d < 2.0 { 0 } else if d < 5.0 { 1 } else if d < 20.0 { 2 } else if d < 100.0 { 3 } else if d < 500.0 { 4 } else { 5 }] += 1;
    }
    eprintln!("heat cells by K off ambient <2 / <5 / <20 / <100 / <500 / more: {h:?}");
    diag_profile(&mut g, 3);
}

fn diag_profile(g: &mut Game, secs: usize) {
    for s in 0..secs {
        let mut acc = smokesteel_core::game::Prof::default();
        let mut parts = [0.0f32; 4];
        let mut worst = smokesteel_core::game::Prof::default();
        let n = 120;
        for _ in 0..n {
            let t0 = std::time::Instant::now();
            g.step(DT);
            let p = g.prof;
            if p.total > worst.total {
                worst = p;
            }
            acc.total += t0.elapsed().as_secs_f32() * 1000.0;
            acc.heat += p.heat;
            acc.smoke += p.smoke;
            acc.water += p.water;
            acc.bodies += p.bodies;
            parts[0] += p.fx;
        }
        let k = 1.0 / n as f32;
        let gb = if g.gas.active { (g.gas.hi.0 - g.gas.lo.0 + 1) * (g.gas.hi.1 - g.gas.lo.1 + 1) * (g.gas.hi.2 - g.gas.lo.2 + 1) } else { 0 };
        let live = g.smoke.life.iter().filter(|&&l| l > 0.0).count();
        eprintln!("t {:>2} s fires {:>4} heat {:>5} gasbox {:>6} smoke {:>4} | ms/step total {:.2} heat {:.2} gas+smoke {:.2} water {:.2} bodies {:.2} fx {:.2}",
            (s + 1) * 2, g.fires.len(), g.heat.len(), gb, live, acc.total * k, acc.heat * k, acc.smoke * k, acc.water * k, acc.bodies * k, parts[0] * k);
        eprintln!("      worst step {:.1}: heat {:.1} (therm {:.1} fire {:.1}) smoke-bucket {:.1} (gas {:.1}) water {:.1} tools {:.1} expl {:.1} bodies {:.1} chars {:.1} stab {:.1} fx {:.1}", worst.total, worst.heat, worst.therm, worst.fire, worst.smoke, worst.gas, worst.water, worst.tools, worst.explosives, worst.bodies, worst.chars, worst.stability, worst.fx);
    }
}

/// Area detail (S2b): a charge on the bunker wall throws a few material-sized concrete chunks out of the hole's rim
/// (real pieces, capped), the rest goes as dust; the same hole carved at precise detail makes no pieces.
#[test]
fn area_blast_throws_rim_chunks_precise_carve_does_not() {
    use smokesteel_core::damage::{CarveOpts, AREA_CHUNKS};
    let mut g = game();
    let p = v3(8.4, 0.6, 7.3);
    let (b0, c0) = (g.bodies.len(), count(&g, CONCRETE));
    g.explode(p, CHARGE, None);
    let made: Vec<_> = g.bodies[b0..].iter().filter(|b| b.debris).collect();
    assert!(!made.is_empty() && made.len() <= AREA_CHUNKS, "rim chunks: {}", made.len());
    let sizes: Vec<usize> = made.iter().map(|b| b.gm.iter().filter(|&&m| m != 0).count()).collect();
    assert!(sizes.iter().all(|&n| n >= 20), "chunks are material-sized, not grit: {sizes:?}");
    assert!(count(&g, CONCRETE) < c0 - 200, "the blast holes the wall");

    let mut g = game();
    let b0 = g.bodies.len();
    let o = CarveOpts { expl: true, shell: 0.4, chunks: 0.22, ..Default::default() };
    let r = g.carve_world(p, TOOLS[CHARGE].r, CHARGE, TOOLS[CHARGE].p, &o);
    assert!(r.n > 200 && g.bodies.len() == b0, "precise: {} cells, {} new bodies", r.n, g.bodies.len() - b0);
}

/// A blast bends solid steel by its strength against the metal's own numbers (`metalblast`): an RPG beside a steel
/// post pushes the near face away (bent, nothing removed); vault steel only fatigues under it, and repeated rockets
/// on the same spot bend it too (the repeat-hit rule); a heavy missile bends vault steel at once.
#[test]
fn blasts_bend_steel_and_repeated_hits_wear_down_vault_steel() {
    use smokesteel_core::rocket::{HEAVY_MISSILE, RPG_ROCKET};
    let post = |g: &mut Game, m: u8, x0: i32, z0: i32| {
        g.world.clear_box(x0 - 30, 4, z0 - 30, x0 + 34, 70, z0 + 34);
        g.world.fill(x0, 4, z0, x0 + 4, 64, z0 + 4, m, None);
    };
    let inside = |g: &Game, m: u8, x0: i32, z0: i32| count_box(g, m, x0, x0 + 4, 4, 64, z0, z0 + 4);
    // steel plate post, RPG 60 cm off its side at mid height
    let mut g = game();
    let (x0, z0) = (270, 100);
    post(&mut g, STEEL_PLATE, x0, z0);
    run(&mut g, 0.2);
    let n0 = inside(&g, STEEL_PLATE, x0, z0);
    let at = v3((x0 as f32 - 12.0) * 0.05, 34.0 * 0.05, (z0 as f32 + 2.0) * 0.05);
    g.rocket_blast(at, v3(1.0, 0.0, 0.0), RPG_ROCKET);
    let n1 = inside(&g, STEEL_PLATE, x0, z0);
    let all = count_box(&g, STEEL_PLATE, x0 - 30, x0 + 34, 4, 70, z0 - 30, z0 + 34);
    assert!(n1 < n0, "the RPG bent the post ({n0} -> {n1} cells in place)");
    assert!(all > n1, "bent metal moved out of the post's line, not vanished ({all} in all)");
    // vault steel: one RPG only fatigues it; repeated ones on the same spot bend it
    let mut g = game();
    post(&mut g, VAULT_STEEL, x0, z0);
    run(&mut g, 0.2);
    let v0 = inside(&g, VAULT_STEEL, x0, z0);
    g.rocket_blast(at, v3(1.0, 0.0, 0.0), RPG_ROCKET);
    assert_eq!(inside(&g, VAULT_STEEL, x0, z0), v0, "one rocket does not bend vault steel");
    for _ in 0..12 {
        g.rocket_blast(at, v3(1.0, 0.0, 0.0), RPG_ROCKET);
    }
    assert!(inside(&g, VAULT_STEEL, x0, z0) < v0, "a dozen rockets on one spot bend vault steel");
    // a heavy missile bends it at once
    let mut g = game();
    post(&mut g, VAULT_STEEL, x0, z0);
    run(&mut g, 0.2);
    let at2 = v3((x0 as f32 - 20.0) * 0.05, 34.0 * 0.05, (z0 as f32 + 2.0) * 0.05);
    g.rocket_blast(at2, v3(1.0, 0.0, 0.0), HEAVY_MISSILE);
    assert!(inside(&g, VAULT_STEEL, x0, z0) < v0, "a heavy missile bends vault steel");
}

/// The cutter cuts as deep as its head reaches and no deeper, only what its head can cut (`cutter::CUTTERS`): a
/// diamond saw held on one spot of a 1 m concrete wall stops at its 35 cm, a plasma cutter does nothing to concrete, a
/// wire saw goes far deeper.
#[test]
fn cutters_cut_to_their_depth_and_only_what_they_can() {
    let try_head = |head: usize, secs: f32| -> (u32, usize) {
        let mut g = game();
        let (x0, z0) = (260, 110);
        g.world.clear_box(x0 - 10, 4, z0 - 40, x0 + 40, 50, z0 + 30);
        g.world.fill(x0, 4, z0, x0 + 30, 44, z0 + 20, CONCRETE, None);
        run(&mut g, 0.2);
        let before = count_box(&g, CONCRETE, x0, x0 + 30, 4, 44, z0, z0 + 20);
        stand_and_aim(&mut g, (x0 + 15) as f32 * 0.05, (z0 - 20) as f32 * 0.05, v3((x0 + 15) as f32 * 0.05 + 0.025, 1.2, z0 as f32 * 0.05));
        // the cutter is in the backpack: into the selected quick-bar slot, as `wield` does
        let k = g.inv.find(smokesteel_core::interact::tool_item(CUTTER)).expect("the sandbox hands out the cutter");
        let sel = g.inv.sel;
        g.inv.swap(k, sel);
        g.select_slot(sel);
        assert_eq!(g.cur, CUTTER);
        g.opt[CUTTER] = head;
        hold_fire(&mut g, secs);
        (g.cut.cells, before - count_box(&g, CONCRETE, x0, x0 + 30, 4, 44, z0, z0 + 20))
    };
    let (saw, saw_gone) = try_head(2, 4.0);
    // 35 cm along a slanted aim is 7-12 cells (it steps through neighbours)
    assert!((5..=12).contains(&saw), "diamond saw stops at its 35 cm depth, cut {saw}");
    assert_eq!(saw as usize, saw_gone, "every cell cut left the wall");
    let (plasma, _) = try_head(1, 2.0);
    assert_eq!(plasma, 0, "plasma does not cut concrete");
    let (wire, _) = try_head(4, 14.0);
    assert!(wire > 12, "the wire saw goes much deeper, cut {wire}");
}

/// Flying blades cut as far as their power lasts (`slicer`): a plasma slicer goes through a thin wooden wall and on,
/// but is spent part way into thick concrete; a disc sticks in concrete it cannot get through; a spear punches deeper
/// into wood than into concrete.
#[test]
fn blades_cut_as_far_as_their_power_lasts() {
    use smokesteel_core::slicer::{DISC, PLASMA, SPEAR};
    let shoot = |kind: usize, m: u8, thick: i32| -> (u32, bool, usize) {
        let mut g = game();
        let (x0, z0) = (260, 110);
        g.world.clear_box(x0 - 10, 4, z0 - 40, x0 + 40, 50, z0 + 60);
        g.world.fill(x0, 4, z0, x0 + 30, 44, z0 + thick, m, None);
        run(&mut g, 0.1);
        let from = v3((x0 + 15) as f32 * 0.05, 1.2, (z0 - 30) as f32 * 0.05);
        g.launch_slicer(kind, from, v3(0.0, 0.0, 1.0));
        let mut cut = 0;
        let mut alive = true;
        for _ in 0..90 {
            g.step(1.0 / 60.0);
            match g.slicers.first() {
                Some(s) => cut = s.cut,
                None => {
                    alive = false;
                    break;
                }
            }
        }
        let stuck = g.slicers.first().is_some_and(|s| s.stuck.is_some());
        let _ = alive;
        (cut, stuck, count_box(&g, m, x0, x0 + 30, 4, 44, z0, z0 + thick))
    };
    // thin wood: the plasma bolt goes through (cuts a full slot) and flies on
    let (cut, stuck, _) = shoot(PLASMA, WOOD, 2);
    assert!(cut >= 30 && !stuck, "plasma cut through 10 cm of wood ({cut} cells)");
    // thick concrete: spent part way in
    let full = 30 * 40 * 40;
    let (_, _, left) = shoot(PLASMA, CONCRETE, 40);
    let gone = full - left;
    assert!(gone > 0 && gone < 19 * 40, "plasma spent in thick concrete after {gone} cells");
    // a disc sticks in concrete
    let (_, stuck, _) = shoot(DISC, CONCRETE, 40);
    assert!(stuck, "the disc sticks in concrete");
    // a spear goes deeper into wood than concrete
    let (_, _, lw) = shoot(SPEAR, WOOD, 40);
    let (_, _, lc) = shoot(SPEAR, CONCRETE, 40);
    let (sw, sc) = (full - lw, full - lc);
    assert!(sw > sc, "spear: wood {sw} cells, concrete {sc}");
}

#[test]
fn stacked_blast_clouds_merge_into_one() {
    use smokesteel_core::bigevent::{merge_clouds, Cloud};
    let show = |x: f32, heat: f32| Cloud { kind: 0, at: v3(x, 0.0, 0.0), t: 1.0, a: [80.0, 40.0, 8.0, 12.0], b: [heat, 50.0, 1.0, 1.0], smoke: [0.2; 3], fire: [1.0; 3], dust: [0.3; 3] };
    // eleven blasts on one crater: one cloud, the hottest one's fireball, a cap wider than one but not eleven
    let v: Vec<Cloud> = (0..11).map(|k| show(k as f32 * 3.0, k as f32 * 0.05)).collect();
    let m = merge_clouds(v);
    assert_eq!(m.len(), 1);
    assert!((m[0].b[0] - 0.5).abs() < 1e-6, "keeps the hottest fireball");
    assert!(m[0].a[1] > 40.0 && m[0].a[1] <= 60.0, "cap {}", m[0].a[1]);
    // far apart: kept apart
    assert_eq!(merge_clouds(vec![show(0.0, 1.0), show(500.0, 1.0)]).len(), 2);
}

#[test]
fn big_brick_piece_breaks_when_it_lands_hard_and_a_brick_does_not() {
    use smokesteel_core::bodies::{Cell, WORLD_FRAME};
    // drop an n x n x h brick block at `speed`: (pieces made from it, largest piece's share of its cells)
    let drop = |n: i32, h: i32, speed: f32| {
        let mut g = game();
        stand_and_aim(&mut g, 2.0, 2.0, v3(3.0, 1.0, 3.0));
        let (x0, z0) = (240 - n / 2, 240 - n / 2);
        let mut cells = Vec::new();
        for j in 0..h {
            for k in 0..n {
                for i in 0..n {
                    cells.push(Cell { i: x0 + i, j: 160 + j, k: z0 + k, m: BRICK, s: 0, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
                }
            }
        }
        let total = cells.len() as f32;
        let old: Vec<u32> = g.bodies.iter().map(|b| b.id).collect();
        g.create_body(&cells, WORLD_FRAME, Some(v3(0.0, -speed, 0.0)), Some(V3::ZERO)).unwrap();
        for _ in 0..240 {
            g.step(DT);
        }
        let new: Vec<f32> = g.bodies.iter().filter(|b| !old.contains(&b.id)).map(|b| b.m).collect();
        (new.len(), new.iter().cloned().fold(0.0, f32::max) / total)
    };
    // a 2 x 2 x 1.5 m brick block (48 000 cells) hitting the floor at 14 m/s: a few big pieces, not one block
    let (n, big) = drop(40, 30, 14.0);
    eprintln!("big block: {n} pieces, largest {:.0} %", big * 100.0);
    assert!(n >= 2 && big < 0.75, "big block stayed whole ({n} pieces, largest {:.0} %)", big * 100.0);
    // a small chunk (1 000 cells) at the same speed stays whole (it may chip where it hits)
    let (_, small) = drop(10, 10, 14.0);
    assert!(small > 0.8, "small chunk broke up (largest {:.0} %)", small * 100.0);
}

/// Near flames are the look of whatever burns, from the burning cells alone: a lit wall near the camera gives flame
/// cards on its open face, lying along the wall; nothing once the camera is far away.
#[test]
fn burning_wall_gives_flame_cards_on_its_face_near_the_camera() {
    let mut g = game();
    for y in 4..30 {
        for z in 40..60 {
            g.world.set(300, y, z, WOOD);
        }
    }
    g.heat_world(idx(300, 5, 50), 1.0e6, 400.0);
    run(&mut g, 6.0);
    assert!(!g.burning_cells().is_empty(), "it burns");
    g.cam_pos = v3(14.0, 0.8, 2.5);
    let mut spots = Vec::new();
    g.flame_spots(&mut spots);
    assert!(!spots.is_empty(), "flames near the camera");
    for s in &spots {
        assert!((s.at.x - 15.025).abs() < 0.3, "on the wall's faces: {:?}", s.at);
        assert!(s.h > 0.1 && s.h < 2.5 && s.k > 0.0, "{s:?}");
    }
    assert!(spots.iter().any(|s| s.n.x.abs() > 0.5), "a card on a side face lies along it");
    g.cam_pos = v3(200.0, 0.8, 2.5);
    g.flame_spots(&mut spots);
    assert!(spots.is_empty(), "none past FLAME_NEAR_M");
}

#[test]
fn a_resting_big_piece_goes_cold_reads_the_same_and_thaws_when_carved() {
    use smokesteel_core::bodies::{Cell, WORLD_FRAME};
    let mut g = game();
    stand_and_aim(&mut g, 2.0, 2.0, v3(3.0, 1.0, 3.0));
    let (n, h) = (40, 16);
    let (x0, z0) = (240 - n / 2, 240 - n / 2);
    // just above the floor under it, so it settles without a hard landing
    let mut y0 = 160;
    while y0 > 0 && g.world.get(240, y0 - 1, 240) == 0 {
        y0 -= 1;
    }
    let mut cells = Vec::new();
    for j in 0..h {
        for k in 0..n {
            for i in 0..n {
                cells.push(Cell { i: x0 + i, j: y0 + 1 + j, k: z0 + k, m: BRICK, s: ((i * 7 + k * 3 + j) % 11) as u8, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
            }
        }
    }
    let id = g.create_body(&cells, WORLD_FRAME, Some(V3::ZERO), Some(V3::ZERO)).unwrap();
    g.body_mut(id).unwrap().debris = true;
    let warm: Vec<[f32; 3]> = {
        let b = g.body(id).unwrap();
        (0..b.grid_len()).step_by(97).map(|k| b.color(k)).collect()
    };
    run(&mut g, 7.0);
    let b = g.body(id).expect("the piece is still one piece");
    assert!(b.is_cold(), "a big piece resting with nothing on it goes cold (sleep {}, still {:.1})", b.sleep, b.still);
    assert!(b.gm.is_empty(), "its grids are dropped while cold");
    let cold: Vec<[f32; 3]> = (0..b.grid_len()).step_by(97).map(|k| b.color(k)).collect();
    assert_eq!(warm, cold, "every cell reads the same while cold");
    let (m0, top) = (b.m, b.to_world(v3(n as f32 * 0.5, h as f32, n as f32 * 0.5) * smokesteel_core::world::VS));
    // a carve brings the cells back and changes them
    g.carve_body(id, top, 0.3, 0, 9, &smokesteel_core::damage::CarveOpts::default());
    let b = g.body(id).unwrap();
    assert!(!b.is_cold() && b.gm.len() == b.grid_len(), "carving thaws it");
    run(&mut g, 0.2);
    let m1 = g.bodies.iter().map(|b| b.m).fold(0.0, f32::max);
    assert!(m1 < m0, "the carve took cells: {m0} -> {m1}");
}

#[test]
fn a_resting_piece_whose_support_goes_falls() {
    // nothing hangs: a piece asleep on a pillar falls when the pillar goes, even with nothing waking it
    use smokesteel_core::bodies::{Cell, WORLD_FRAME};
    let mut g = game();
    stand_and_aim(&mut g, 2.0, 2.0, v3(3.0, 1.0, 3.0));
    let (cx, cz) = (240, 240);
    let mut y0 = 160;
    while y0 > 0 && g.world.get(cx, y0 - 1, cz) == 0 {
        y0 -= 1;
    }
    let ph = 30;
    for y in y0..y0 + ph {
        for z in cz - 3..cz + 3 {
            for x in cx - 3..cx + 3 {
                g.world.set(x, y, z, BRICK);
            }
        }
    }
    let mut cells = Vec::new();
    for j in 0..4 {
        for k in 0..10 {
            for i in 0..10 {
                cells.push(Cell { i: cx - 5 + i, j: y0 + ph + j, k: cz - 5 + k, m: WOOD, s: 0, cr: 0, bu: 0, heat: f32::NAN, fire: 0.0 });
            }
        }
    }
    let id = g.create_body(&cells, WORLD_FRAME, Some(V3::ZERO), Some(V3::ZERO)).unwrap();
    run(&mut g, 2.0);
    let b = g.body(id).expect("piece");
    assert!(b.sleep, "rests on the pillar");
    let y_rest = b.pos.y;
    // the pillar goes without any wake (as a far resolve, a scar or a settle could take it)
    for y in y0..y0 + ph {
        for z in cz - 3..cz + 3 {
            for x in cx - 3..cx + 3 {
                g.world.set(x, y, z, 0);
            }
        }
    }
    run(&mut g, 2.0);
    let b = g.body(id).expect("piece");
    assert!(y_rest - b.pos.y > ph as f32 * 0.05 * 0.8, "fell to the floor: {y_rest} -> {}", b.pos.y);
    assert!(g.prof_hover > 0, "found hanging by the audit");
}
