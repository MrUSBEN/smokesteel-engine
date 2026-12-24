//! Detail sims (ENGINE-SPEC `[detail]`): with any of them off the same things happen on the coarse core, and one turned
//! off in the middle of its work hands it over: nothing hangs, burns, glows or flows on in a sim that no longer runs.

use smokesteel_core::columns::PARTICLE_M3;
use smokesteel_core::detail::{self, ALL, DETAILS};
use smokesteel_core::fluids::{fluid, FLUIDS};
use smokesteel_core::gas::gas;
use smokesteel_core::material::material;
use smokesteel_core::math::{v3, V3};
use smokesteel_core::tools::{BOMB, FLAMER, HOSE, LANCE, TORCH};
use smokesteel_core::world::VS;
use smokesteel_core::{Cmd, Game};

const DT: f32 = 1.0 / 60.0;
/// The test room's wooden corner, and its concrete floor (porous, and acid fizzes on it).
const WOODEN: V3 = v3(1.6, 0.3, 8.3);
const FLOOR: V3 = v3(6.0, 0.3, 3.0);

fn room() -> Game {
    let mut g = Game::new(1);
    g.start(true);
    g
}

fn steps(g: &mut Game, secs: f32) {
    for _ in 0..(secs / DT).round() as usize {
        g.step(DT);
    }
}

/// `n` drops of `kind` over `p`.
fn pour(g: &mut Game, p: V3, kind: u8, n: usize) {
    for i in 0..n {
        let o = v3((i % 8) as f32, (i / 64) as f32, (i / 8 % 8) as f32) * VS;
        g.water.add_kind(p + o, V3::ZERO, kind, V3::ZERO);
    }
}

/// Something for every sim to do around `p` (standing room, 3 m clear).
fn trouble(g: &mut Game, p: V3) {
    g.ignite_area(p, 1.0);
    for kind in 0..FLUIDS.len() {
        let a = kind as f32 * 0.42;
        pour(g, p + v3(a.cos() * 1.5, 1.0, a.sin() * 1.5), kind as u8, 60);
    }
    for s in 0..smokesteel_core::gas::GASES.len() {
        g.emit_gas(p + V3::Y, s as u8, 200.0, 20.0);
    }
    for def in 0..smokesteel_core::soft::SOFTS.len() {
        g.spawn_soft_at(def, p + v3(0.4 * def as f32 - 1.0, 1.2, 0.8));
    }
}

/// What rows that are off still hold.
fn left(g: &Game) -> Vec<String> {
    let mut v = g.detail_left();
    for (i, d) in DETAILS.iter().enumerate() {
        if !g.detail_on(i) && d.bit == 0 {
            v.push(format!("{} has no system", d.name));
        }
    }
    v
}

fn liquid(g: &Game, kind: u8) -> f32 {
    let pool: f32 = (0..g.water.n).filter(|&i| g.water.kind[i] == kind).map(|i| g.water.mass[i]).sum();
    pool * PARTICLE_M3 + g.cols.volume(Some(kind))
}

#[test]
fn the_core_alone_takes_everything_and_leaves_nothing() {
    let mut g = room();
    g.set_detail(0);
    assert_eq!(left(&g), Vec::<String>::new());
    let p = WOODEN;
    trouble(&mut g, p);
    // every tool that works on a detail sim, for a moment
    for t in [TORCH, LANCE, HOSE, FLAMER] {
        g.select(t);
        g.apply(0, Cmd::MouseDown(0));
        steps(&mut g, 0.5);
        g.apply(0, Cmd::MouseUp(0));
    }
    g.explode(p + V3::Y * 0.3, BOMB, None);
    steps(&mut g, 1.0);
    trouble(&mut g, p);
    let mut most = 0;
    for _ in 0..60 {
        steps(&mut g, 1.0);
        most = most.max(g.blocks.on.len());
    }
    assert!(most > 0, "fire burns in blocks");
    assert_eq!(g.unfinished(), Vec::<String>::new());
    // (fire cells: a tray that every fire tick empties, `detail_left`)
    for (i, d) in DETAILS.iter().enumerate().filter(|(i, _)| *i != detail::FIRE_CELLS) {
        assert_eq!((d.live)(&g), 0, "{} ({i})", d.name);
    }
}

#[test]
fn each_row_off_alone_runs_on_and_holds_nothing() {
    for (i, d) in DETAILS.iter().enumerate() {
        let mut g = room();
        let p = WOODEN;
        trouble(&mut g, p);
        for kind in [fluid::WATER, fluid::ACID] {
            pour(&mut g, FLOOR, kind, 200);
        }
        steps(&mut g, 1.5);
        // (metal takes its time to set: a bar that just did)
        let (x, y, z) = (FLOOR + v3(1.5, 0.5, 0.0)).cell();
        for x in x..x + 6 {
            g.place_voxel(x, y, z, FLUIDS[fluid::MOLTEN as usize].freeze);
            g.cast.insert(smokesteel_core::world::idx(x, y, z), g.now);
        }
        let had = (d.live)(&g);
        assert!(had > 0, "{} has something to hand over", d.name);
        g.set_detail(ALL & !(1 << i));
        // (cells of a big fire may wait for their block for a few seconds)
        let wait = if i == detail::FIRE_CELLS { 6.0 } else { 0.5 };
        steps(&mut g, wait);
        assert_eq!(left(&g), Vec::<String>::new(), "{} had {had}", d.name);
        g.explode(p + V3::Y * 0.3, BOMB, None);
        steps(&mut g, wait);
        assert_eq!(left(&g), Vec::<String>::new(), "{} after a blast", d.name);
        println!("{}: had {had}", d.name);
        // and back on: it works again
        g.set_detail(ALL);
        trouble(&mut g, p);
        steps(&mut g, 0.5);
    }
}

#[test]
fn water_keeps_its_volume_when_the_particles_go() {
    let mut g = room();
    pour(&mut g, v3(6.0, 0.6, 3.0), fluid::WATER, 2000);
    steps(&mut g, 0.3);
    let was = liquid(&g, fluid::WATER);
    assert!(g.water.n > 1500, "still falling: {}", g.water.n);
    g.set_detail(ALL & !(1 << detail::PARTICLES));
    assert_eq!(g.water.n, 0);
    let now = liquid(&g, fluid::WATER);
    assert!((now - was).abs() < was * 0.01, "{was} m³ before, {now} after");
    // and what comes later goes the same way
    pour(&mut g, v3(6.0, 0.6, 3.0), fluid::WATER, 2000);
    let was = liquid(&g, fluid::WATER);
    steps(&mut g, 0.1);
    let now = liquid(&g, fluid::WATER);
    assert!(g.water.n == 0 && (now - was).abs() < was * 0.03, "{was} m³ before, {now} after");
}

#[test]
fn sand_and_metal_lie_as_cells_without_particles() {
    let mut g = room();
    g.set_detail(ALL & !(1 << detail::PARTICLES));
    for kind in [fluid::SAND, fluid::MOLTEN] {
        let m = FLUIDS[kind as usize].freeze;
        let count = |g: &Game| {
            let (cx, _, cz) = v3(6.0, 0.0, 3.0).cell();
            let mut n = 0;
            for y in 0..60 {
                for z in cz - 40..cz + 40 {
                    for x in cx - 40..cx + 40 {
                        n += (g.world.get(x, y, z) == m) as i32;
                    }
                }
            }
            n
        };
        let was = count(&g);
        pour(&mut g, v3(6.0, 1.0, 3.0), kind, 400);
        steps(&mut g, 0.05);
        assert_eq!(count(&g) - was, 400, "{}", material(m).name);
    }
}

#[test]
fn fire_and_heat_end_when_turned_off() {
    let mut g = room();
    g.ignite_area(WOODEN, 1.0);
    steps(&mut g, 1.0);
    let lit: Vec<usize> = g.fires.keys().copied().collect();
    assert!(!lit.is_empty() && !g.heat.is_empty());
    g.set_detail(ALL & !(1 << detail::FIRE_CELLS) & !(1 << detail::HEAT));
    assert!(g.heat.is_empty() && g.melting.is_empty());
    steps(&mut g, 2.0);
    assert_eq!(g.detail_left(), Vec::<String>::new());
    // each is charred, burnt away or in a burning block
    for k in lit {
        let (x, y, z) = smokesteel_core::world::xyz(k);
        assert!(g.world.mat[k] == 0 || g.world.burn[k] > 0 || g.blocks.covers(x, y, z), "cell {x} {y} {z} is as if it never burned");
    }
}

#[test]
fn a_torch_still_lights_and_cuts_without_heat() {
    use smokesteel_core::heat::Heated;
    let mut g = room();
    g.set_detail(0);
    let find = |want: u8| g.world.find_cells(move |m| m == want).into_iter().min().unwrap();
    let wood = find(smokesteel_core::material::id::WOOD);
    let steel = find(smokesteel_core::material::id::STEEL_BARS);
    for (k, want) in [(wood, Heated::Ignited), (steel, Heated::Changed)] {
        let mt = material(g.world.mat[k]);
        let to = if mt.ignite > 0.0 { mt.ignite } else { mt.melt + mt.therm.lk() };
        let need = (to - g.ambient) * mt.therm.c();
        // (a twentieth of the heat at a time: the odds of not once in 400 goes are nil)
        let got = (0..400).map(|_| g.heat_world(k, need / 20.0, 3000.0)).find(|h| *h != Heated::Nothing);
        assert_eq!(got, Some(want), "{}", mt.name);
        assert!(g.heat.is_empty());
    }
}

#[test]
fn gas_is_puffs_without_its_grid() {
    let mut g = room();
    g.emit_gas(v3(6.0, 1.0, 3.0), gas::H2, 500.0, 0.0);
    steps(&mut g, 0.5);
    assert!(g.gas.active);
    let was = g.smoke.live();
    g.set_detail(ALL & !(1 << detail::GAS));
    assert!(!g.gas.active && g.gas.boxes.is_empty() && g.smoke.live() > was);
    g.emit_gas(v3(6.0, 1.0, 3.0), gas::H2, 500.0, 0.0);
    steps(&mut g, 0.5);
    assert!(!g.gas.active);
}

#[test]
fn turning_sims_on_and_off_replays() {
    let run = |rec: Option<&smokesteel_core::input::Recording>| {
        let mut g = Game::new_with(3, false);
        g.start(true);
        g.start_recording();
        let mut cur = 0;
        let mut hashes = Vec::new();
        for t in 0..300u32 {
            if let Some(r) = rec {
                g.replay_tick(r, &mut cur);
            } else if t == 90 {
                g.set_detail(1 << detail::GAS);
            } else if t == 200 {
                g.set_detail(ALL);
            }
            // (no fire in it: a mixed pile that burns does not always replay, with every sim on either)
            if t == 30 || t == 120 {
                for kind in [fluid::WATER, fluid::SAND, fluid::MOLTEN] {
                    pour(&mut g, FLOOR + v3(kind as f32 * 0.4 - 1.0, 1.0, 1.0), kind, 100);
                }
                g.emit_gas(FLOOR + V3::Y, gas::CO2, 200.0, 20.0);
                g.spawn_soft_at(smokesteel_core::soft::soft::ROPE, FLOOR + V3::Y);
            }
            if t == 60 || t == 150 {
                g.explode(v3(6.0, 0.6, 3.0), BOMB, None);
            }
            g.step(DT);
            if t % 30 == 29 {
                hashes.push(g.state_hash());
            }
        }
        (hashes, g.stop_recording().unwrap())
    };
    let (a, rec) = run(None);
    assert!(rec.cmds.iter().any(|c| matches!(c.cmd, Cmd::Detail(_))));
    let (b, _) = run(Some(&rec));
    assert_eq!(a, b);
}

#[test]
fn a_big_world_runs_on_the_core_alone() {
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.set_detail(0);
    steps(&mut g, 0.5);
    let p = g.pl.p + v3(4.0, 0.3, 0.0);
    trouble(&mut g, p);
    g.explode(p + v3(3.0, 0.5, 0.0), BOMB, None);
    for _ in 0..45 {
        steps(&mut g, 1.0);
    }
    assert_eq!(g.unfinished(), Vec::<String>::new());
    for (_, d) in DETAILS.iter().enumerate().filter(|(i, _)| *i != detail::FIRE_CELLS) {
        assert_eq!((d.live)(&g), 0, "{}", d.name);
    }
}
