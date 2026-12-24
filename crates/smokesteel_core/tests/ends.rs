//! Everything ends (`ends.rs`): past their deadlines fire, gas, flowing liquid and heat are at their end state in the
//! big world, nothing is lost on the way, and what is still fed goes on.
use smokesteel_core::ends::{ENDS, FIRE, FLOW, GAS, HEAT};
use smokesteel_core::fluids::fluid;
use smokesteel_core::gas::gas;
use smokesteel_core::material::id;
use smokesteel_core::math::{v3, V3};
use smokesteel_core::world::{idx, VS};
use smokesteel_core::Game;

/// The plaza, the player `off` from its start.
fn world() -> Game {
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g.god = true;
    run(&mut g, 0.5);
    g
}

fn run(g: &mut Game, secs: f32) {
    for _ in 0..(secs * 60.0) as i32 {
        g.step(1.0 / 60.0);
    }
}

fn all_ended(g: &Game) {
    let left = g.unfinished();
    assert!(left.is_empty(), "{} unfinished:\n{}", left.len(), left.join("\n"));
}

/// Cells of a box in metres.
fn cells(lo: V3, hi: V3) -> [i32; 6] {
    let c = |v: f32| (v / VS).round() as i32;
    [c(lo.x), c(lo.y), c(lo.z), c(hi.x), c(hi.y), c(hi.z)]
}

/// Concrete walls `h` high round a floor of `w` × `d` m on the ground near the player; returns the middle of the floor.
fn basin(g: &mut Game, off: V3, w: f32, d: f32, h: f32) -> V3 {
    let at = g.top_of_column(g.pl.p + off);
    let y = at.y + 0.6;
    let (hw, hd, t) = (w * 0.5, d * 0.5, 0.3);
    let [x0, y0, z0, x1, y1, z1] = cells(v3(at.x - hw - t, at.y - 1.0, at.z - hd - t), v3(at.x + hw + t, y + h, at.z + hd + t));
    g.world.fill(x0, y0, z0, x1, y1, z1, id::CONCRETE, None);
    let [x0, y0, z0, x1, y1, z1] = cells(v3(at.x - hw, y, at.z - hd), v3(at.x + hw, y + h, at.z + hd));
    g.world.clear_box(x0, y0, z0, x1, y1, z1);
    run(g, 0.2);
    v3(at.x, y, at.z)
}

#[test]
fn a_house_fire_ends_charred_and_cold() {
    let mut g = world();
    // the nearest house: lit in a dozen places on every floor, the player before it
    let (p, t) = (g.pl.p, g.outskirts.as_ref().unwrap().store.terrain.clone());
    let mid = |s: &smokesteel_core::structures::Structure| v3((s.lo[0] + s.hi[0]) as f32, 0.0, (s.lo[2] + s.hi[2]) as f32) * (VS * 0.5);
    let far = |s: &smokesteel_core::structures::Structure| mid(s).dist(v3(p.x, 0.0, p.z));
    let s = t.structures.list.iter().filter(|s| s.kind == "house").min_by(|a, b| far(a).total_cmp(&far(b))).unwrap();
    g.pl.p = g.top_of_column(v3(mid(s).x, 0.0, s.hi[2] as f32 * VS + 8.0));
    run(&mut g, 0.5);
    let wood: Vec<V3> = (s.lo[1]..s.hi[1])
        .step_by(3)
        .flat_map(|y| (s.lo[2]..s.hi[2]).step_by(3).flat_map(move |z| (s.lo[0]..s.hi[0]).step_by(3).map(move |x| (x, y, z))))
        .filter(|c| smokesteel_core::material::material(g.world.get(c.0, c.1, c.2)).ignite > 0.0)
        .map(|c| v3(c.0 as f32, c.1 as f32, c.2 as f32) * VS)
        .collect();
    let lit: usize = wood.iter().step_by((wood.len() / 40).max(1)).map(|&p| g.ignite_area(p, 0.4)).sum();
    assert!(lit > 200, "it burns: {lit} cells");
    let mut most = 0;
    let mut hot = 0;
    for _ in 0..(ENDS[FIRE].secs as i32 + 3) {
        run(&mut g, 1.0);
        most = most.max(g.burning_cells().len());
        hot = hot.max(g.heat.len());
    }
    println!("lit {lit}, at most {most} burning, {hot} hot; now {} burning, {} hot", g.burning_cells().len(), g.heat.len());
    assert!(!g.any_fire(), "the fire is out: {} cells", g.burning_cells().len());
    run(&mut g, ENDS[HEAT].secs + 2.0);
    all_ended(&g);
    assert!(!g.any_fire() && g.heat.is_empty(), "{} cells still off the world temperature", g.heat.len());
    assert!(g.bodies.iter().all(|b| b.heat.is_empty()));
}

#[test]
fn a_pour_in_a_basin_ends_level_with_all_its_water() {
    let mut g = world();
    let at = basin(&mut g, v3(24.0, 0.0, 0.0), 12.0, 8.0, 2.0);
    let poured = 24.0;
    // at one end, all in two seconds
    for i in 0..120 {
        g.cols.add(&g.world, at + v3(-5.0, 0.2, (i % 6) as f32 - 2.5), poured / 120.0, fluid::WATER, None);
        g.step(1.0 / 60.0);
    }
    run(&mut g, ENDS[FLOW].secs + 1.0);
    let v = g.cols.volume(None);
    let l: Vec<f32> = [-5.0, 0.0, 5.0].iter().map(|&x| g.cols.surface(at.x + x, at.z).map_or(0.0, |s| s.0 - at.y)).collect();
    println!("{v:.3} of {poured} m3, levels {l:?}, {} awake, soaked {:.3}", g.cols.stats.awake, g.cols.soaked);
    assert!((v - poured).abs() < poured * 0.01, "all the water is there: {v:.3} of {poured}");
    assert!(l.iter().all(|a| (a - l[0]).abs() < 0.01 && *a > 0.15), "level: {l:?}");
    assert_eq!(g.cols.stats.awake, 0, "at rest");
    all_ended(&g);
    // a hole in the wall lets it out: it runs again, and ends again
    let [a, b, c, d, e, f] = cells(at + v3(5.5, 0.0, -0.5), at + v3(7.0, 1.5, 0.5));
    for (x, y, z) in (b..e).flat_map(|y| (c..f).flat_map(move |z| (a..d).map(move |x| (x, y, z)))) {
        g.world.set(x, y, z, 0);
        g.world.mark_dirty(x, y, z);
    }
    run(&mut g, 2.0);
    assert!(g.cols.stats.awake > 0, "it runs out");
    run(&mut g, ENDS[FLOW].secs + 5.0);
    let left = g.cols.surface(at.x, at.z).map_or(0.0, |s| s.0 - at.y);
    println!("after the hole {left:.3} m deep, {:.3} m3, soaked {:.3}, to open water {:.3}", g.cols.volume(None), g.cols.soaked, g.cols.to_open);
    assert!(left < 0.1, "it ran out: {left:.2} m left");
    all_ended(&g);
}

#[test]
fn a_flood_on_open_ground_ends_and_a_running_one_does_not() {
    let mut g = world();
    let at = g.pl.p + v3(14.0, 0.0, 0.0);
    // it runs for longer than its deadline: not cut off
    let secs = ENDS[FLOW].secs + 8.0;
    let mut poured = 0.0;
    for i in 0..(secs * 60.0) as i32 {
        g.cols.add(&g.world, at + v3((i % 3) as f32, 0.2, 0.0), 0.05, fluid::WATER, None);
        poured += 0.05;
        g.step(1.0 / 60.0);
    }
    assert!(g.cols.stats.awake > 0, "it still runs");
    all_ended(&g);
    let v0 = g.cols.volume(None);
    run(&mut g, ENDS[FLOW].secs + 3.0);
    let (v, s, o) = (g.cols.volume(None), g.cols.soaked, g.cols.to_open);
    println!("poured {poured:.1}, {v0:.1} when it stopped, {v:.1} lie, {s:.1} soaked in, {o:.1} in open water, {} pages", g.cols.pages.len());
    all_ended(&g);
    assert_eq!(g.cols.stats.awake, 0, "at rest");
    assert!((v + s + o - v0).abs() < v0 * 0.05, "none vanished: {v:.1} + {s:.1} + {o:.1} of {v0:.1} m3");
}

#[test]
fn lava_sets_where_it_came_to_rest() {
    let mut g = world();
    let at = basin(&mut g, v3(24.0, 0.0, 0.0), 6.0, 6.0, 2.0);
    let [a, b, c, d, e, f] = cells(at + v3(-3.0, 0.0, -3.0), at + v3(3.0, 2.0, 3.0));
    for i in 0..60 {
        g.cols.add(&g.world, at + v3((i % 5) as f32 - 2.0, 0.2, -2.0), 0.3, fluid::LAVA, None);
        g.step(1.0 / 60.0);
    }
    run(&mut g, ENDS[FLOW].secs + 3.0);
    let rock = (b..e).flat_map(|y| (c..f).flat_map(move |z| (a..d).map(move |x| (x, y, z)))).filter(|p| g.world.solid(p.0, p.1, p.2)).count();
    let v = rock as f32 * VS * VS * VS;
    println!("{v:.2} m3 of rock from 18, {:.3} still liquid", g.cols.volume(None));
    assert!(g.cols.volume(None) < 0.1);
    assert!((v - 18.0).abs() < 18.0 * 0.03, "{v:.2} m3 of rock");
    all_ended(&g);
    run(&mut g, ENDS[HEAT].secs + 1.0);
    all_ended(&g);
}

#[test]
fn gas_in_the_open_goes_and_gas_shut_in_stays() {
    let mut g = world();
    let room = basin(&mut g, v3(8.0, 0.0, 0.0), 2.0, 2.0, 1.6);
    let [a, _, c, d, e, f] = cells(room + v3(-1.2, 0.0, -1.2), room + v3(1.2, 1.6, 1.2));
    g.world.fill(a, e, c, d, e + 10, f, id::CONCRETE, None);
    run(&mut g, 0.2);
    // a hollow it pools in, open above
    let pit = basin(&mut g, v3(-8.0, 0.0, 0.0), 4.0, 4.0, 1.2);
    let fill = |g: &mut Game, at: V3, l: f32| {
        for i in 0..27 {
            let o = v3((i % 3) as f32 - 1.0, (i / 9) as f32 * 0.7 + 0.3, (i / 3 % 3) as f32 - 1.0) * 0.6;
            g.emit_gas(at + v3(o.x, o.y, o.z), gas::CO2, l, 0.0);
        }
    };
    fill(&mut g, room, 60.0);
    // the source in the pit runs past the deadline
    for _ in 0..(ENDS[GAS].secs as i32 + 5) * 2 {
        fill(&mut g, pit, 4.0);
        run(&mut g, 0.5);
    }
    let at = |g: &Game, p: V3| g.gas.at(p + v3(0.0, 0.3, 0.0), gas::CO2);
    let (r0, p0) = (at(&g, room), at(&g, pit));
    all_ended(&g);
    assert!(p0 > 0.05 && r0 > 0.05, "fed gas stays: pit {p0:.3}, room {r0:.3}");
    run(&mut g, ENDS[GAS].secs + 1.0);
    let (r1, p1) = (at(&g, room), at(&g, pit));
    println!("pit {p0:.3} -> {p1:.4}, room {r0:.3} -> {r1:.3}, {:.0} l", g.gas.total.iter().sum::<f32>());
    all_ended(&g);
    assert_eq!(p1, 0.0, "gone from the pit");
    // (carbon dioxide this thin is taken up slowly wherever it is: `GasDef::settle`)
    assert!(r1 > r0 * 0.2, "shut in it stays: {r0:.3} -> {r1:.3}");
}

#[test]
fn heat_ends_unless_it_is_fed() {
    let mut g = world();
    let y = g.top_of_column(g.pl.p + v3(5.0, 0.0, 0.0));
    let block = |g: &mut Game, x: f32| {
        let [a, b, c, d, e, f] = cells(y + v3(x, 0.0, 0.0), y + v3(x + 0.5, 0.5, 0.5));
        g.world.fill(a, b, c, d, e, f, id::VAULT_STEEL, None);
        idx(a + 2, e - 1, c + 2)
    };
    let (once, fed) = (block(&mut g, 0.0), block(&mut g, 8.0));
    let heat = |g: &mut Game, k: usize| {
        for i in 0..3 {
            g.flame_world(k + i, 1400.0, 5.0, 1.0);
        }
    };
    heat(&mut g, once);
    // molten metal and nitrogen on the ground
    for i in 0..40 {
        let p = y + v3(2.0 + (i % 5) as f32 * 0.06, 0.1 + (i / 25) as f32 * 0.06, 2.0 + (i / 5 % 5) as f32 * 0.06);
        g.water.add_kind(p, V3::ZERO, fluid::MOLTEN, V3::ZERO);
        g.water.add_kind(p + v3(0.0, 0.0, 3.0), V3::ZERO, fluid::NITROGEN, V3::ZERO);
    }
    assert!(g.cell_temp(once) > 300.0, "{:.0}", g.cell_temp(once));
    for _ in 0..(ENDS[HEAT].secs as i32 + 6) * 2 {
        heat(&mut g, fed);
        run(&mut g, 0.5);
    }
    let amb = g.ambient;
    println!("once {:.0}, fed {:.0}, {} warm cells, {} drops", g.cell_temp(once), g.cell_temp(fed), g.heat.len(), g.water.n);
    all_ended(&g);
    assert!((g.cell_temp(once) - amb).abs() < 1.0, "back at the world temperature: {:.0}", g.cell_temp(once));
    assert!(g.cell_temp(fed) > 300.0, "what is heated stays hot: {:.0}", g.cell_temp(fed));
    run(&mut g, ENDS[HEAT].secs + 3.0);
    println!("{} warm cells, {} drops", g.heat.len(), g.water.n);
    all_ended(&g);
    assert!(g.heat.is_empty(), "{} cells", g.heat.len());
}

/// Everything at once in the test room or the big world: a fire, every liquid, gas, ropes, cloth and dough, a crate
/// that burns, a blast. `state_hash` and a hash of each fine sim, every 20 ticks.
fn everything(big: bool) -> Vec<[u64; 7]> {
    let mut g = if big { Game::new_outskirts(1) } else { Game::new_with(3, false) };
    g.start(true);
    g.god = true;
    let c = if big { g.top_of_column(g.pl.p + v3(9.0, 0.0, 0.0)) } else { v3(12.0, 0.3, 3.0) };
    let [x, y, z, x1, y1, z1] = cells(c + v3(-1.0, 0.0, 1.0), c + v3(1.0, 1.2, 2.0));
    g.world.fill(x, y, z, x1, y1, z1, id::WOOD, None);
    g.spawn_object(&smokesteel_core::sandbox::OBJECTS[3], c + v3(0.0, 1.6, 1.5), 0.0, None);
    for d in 0..3 {
        g.spawn_soft_at(d, c + v3(d as f32 - 1.0, 1.8, 0.0));
    }
    let mut out = Vec::new();
    for t in 0..360 {
        match t {
            10 => {
                g.ignite_area(c + v3(0.0, 1.2, 1.0), 0.8);
            }
            20..=60 => {
                for k in 0..smokesteel_core::fluids::FLUIDS.len() {
                    let o = v3((k % 5) as f32 * 0.4 - 0.8, 0.9 + (t % 4) as f32 * 0.1, (k / 5) as f32 * 0.4 - 0.8);
                    g.water.add_kind(c + o, V3::ZERO, k as u8, V3::ZERO);
                }
                g.emit_gas(c + v3(0.0, 0.5, 0.0), (t % 6) as u8, 6.0, 5.0);
                g.cols.add(&g.world, c + v3(3.0, 0.2, 0.0), 0.05, fluid::WATER, None);
            }
            150 => g.explode(c + v3(0.5, 0.6, 0.5), smokesteel_core::tools::BOMB, None),
            _ => {}
        }
        g.step(1.0 / 60.0);
        if t % 20 == 19 {
            let h = |v: Vec<u64>| v.iter().fold(7u64, |h, v| (h ^ v).wrapping_mul(0x100000001b3));
            let f = |v: f32| v.to_bits() as u64;
            let mut heat: Vec<_> = g.heat.iter().map(|(&k, &e)| (k as u64, f(e))).collect();
            heat.sort_unstable();
            let mut fires: Vec<_> = g.fires.iter().map(|(&k, &e)| (k as u64, f(e))).collect();
            fires.sort_unstable();
            out.push([
                g.state_hash(),
                h(heat.iter().flat_map(|h| [h.0, h.1]).collect()),
                h(fires.iter().flat_map(|h| [h.0, h.1]).collect()),
                h((0..g.water.n).flat_map(|i| [f(g.water.p[i].x), f(g.water.p[i].y), f(g.water.temp[i])]).collect()),
                h(g.gas.total.iter().map(|&v| f(v)).collect()),
                h(vec![f(g.cols.volume(None))]),
                h(g.bodies.iter().flat_map(|b| [f(b.pos.x), f(b.pos.y), b.fire.len() as u64, b.heat.len() as u64]).collect()),
            ]);
        }
    }
    out
}

fn replays(big: bool) {
    let a = everything(big);
    let mut off = 0;
    for r in 1..6 {
        let b = everything(big);
        if let Some(i) = a.iter().zip(&b).position(|(a, b)| a != b) {
            let which: Vec<&str> = ["state", "heat", "fires", "liquid", "gas", "columns", "pieces"].into_iter().enumerate().filter(|(k, _)| a[i][*k] != b[i][*k]).map(|n| n.1).collect();
            println!("run {r} differs at tick {}: {which:?}", (i + 1) * 20);
            off += 1;
        }
    }
    assert_eq!(off, 0, "{off} of 5 runs differ from the first");
}

#[test]
fn everything_at_once_replays_the_same_in_a_room() {
    replays(false);
}

#[test]
fn everything_at_once_replays_the_same_in_the_big_world() {
    replays(true);
}

/// 600 m³ of water, near and 150 m away: at rest a few seconds past the deadline, and it stays so.
#[test]
fn a_big_flood_ends_near_and_far() {
    for (x, z) in [(20.0, 0.0), (150.0, 60.0), (-60.0, -90.0)] {
        let mut g = world();
        let at = g.top_of_column(g.pl.p + v3(x, 0.0, z));
        g.call_in(smokesteel_core::calls::find("water").unwrap(), at, 1);
        run(&mut g, 9.0);
        let v0 = g.cols.volume(None);
        run(&mut g, ENDS[FLOW].secs + 2.0);
        for _ in 0..4 {
            run(&mut g, 4.0);
            all_ended(&g);
            assert_eq!(g.cols.stats.awake, 0, "it stays at rest");
        }
        let (v, s, o) = (g.cols.volume(None), g.cols.soaked, g.cols.to_open);
        println!("{x} {z}: {v0:.1} poured, {v:.1} lie, {s:.1} soaked in, {o:.1} in open water");
        assert!(v0 > 500.0 && (v + s + o - v0).abs() < v0 * 0.02, "{v:.1} + {s:.1} + {o:.1} of {v0:.1} m3");
    }
}

#[test]
fn a_burning_crate_ends_out_and_cold() {
    let mut g = world();
    let at = g.top_of_column(g.pl.p + v3(6.0, 0.0, 0.0));
    let id = g.spawn_object(&smokesteel_core::sandbox::OBJECTS[3], at + v3(0.0, 0.1, 0.0), 0.0, None).expect("crate");
    run(&mut g, 1.0);
    let bi = g.bodies.iter().position(|b| b.id == id).unwrap();
    g.bodies[bi].thaw();
    for k in 0..g.bodies[bi].grid_len() {
        let m = g.bodies[bi].cell_at(k).0;
        if m != 0 && k % 7 == 0 {
            g.heat_body(bi, k, 1.0e6, 400.0);
        }
    }
    println!("lit {} of {}", g.bodies[bi].fire.len(), g.bodies[bi].grid_len());
    run(&mut g, 1.0);
    let hot: usize = g.bodies.iter().map(|b| b.heat.len()).sum();
    let lit: usize = g.bodies.iter().map(|b| b.fire.len()).sum();
    assert!(lit > 0 && hot > 0, "it burns: {lit} cells, {hot} hot");
    run(&mut g, ENDS[FIRE].secs + 1.0);
    assert!(g.bodies.iter().all(|b| b.fire.is_empty()), "out");
    run(&mut g, ENDS[HEAT].secs + 2.0);
    println!("{lit} cells burned, {hot} were hot, {} pieces left", g.bodies.len());
    assert!(g.bodies.iter().all(|b| b.heat.is_empty()) && g.heat.is_empty(), "cold");
    all_ended(&g);
}

/// Water chilled until a crust of ice sets on it: the ice thaws again, and the water is all there.
#[test]
fn a_crust_of_ice_thaws_in_the_warm() {
    let mut g = world();
    let at = basin(&mut g, v3(20.0, 0.0, 0.0), 6.0, 4.0, 1.5);
    for i in 0..60 {
        g.cols.add(&g.world, at + v3((i % 5) as f32 - 2.0, 0.2, (i % 3) as f32 - 1.0), 0.2, fluid::WATER, None);
        g.step(1.0 / 60.0);
    }
    run(&mut g, 2.0);
    let ice = |g: &Game| {
        let [x0, y0, z0, x1, y1, z1] = cells(at + v3(-3.0, 0.0, -2.0), at + v3(3.0, 1.5, 2.0));
        (y0..y1).flat_map(|y| (z0..z1).flat_map(move |z| (x0..x1).map(move |x| (x, y, z)))).filter(|c| g.world.get(c.0, c.1, c.2) == id::ICE).count()
    };
    for t in 0..240 {
        for i in 0..24 {
            g.cols.heat(&g.world, at + v3((i % 6) as f32 - 2.5, 0.3, (i / 6) as f32 - 1.5), -0.8);
        }
        g.step(1.0 / 60.0);
        if t > 30 && ice(&g) > 2000 {
            break;
        }
    }
    let most = ice(&g);
    assert!(most > 300, "a crust set: {most} cells");
    run(&mut g, ENDS[HEAT].secs + 12.0);
    println!("{most} cells of ice, {} left, {:.2} m3 of water, {} drops, soaked {:.2}, open {:.2}", ice(&g), g.cols.volume(None), g.water.n, g.cols.soaked, g.cols.to_open);
    assert_eq!(ice(&g), 0, "the ice is gone");
    all_ended(&g);
}

/// A fire while a piece hundreds of metres big is in the world: a fire tick went through every half metre of its box
/// (3.8 s a tick after a tower breaker downtown).
#[test]
fn a_fire_beside_a_huge_piece_does_not_freeze() {
    let mut g = world();
    let at = g.top_of_column(g.pl.p + v3(8.0, 0.0, 0.0));
    let [x, y, z, x1, y1, z1] = cells(at + v3(-1.0, 0.0, -1.0), at + v3(1.0, 1.0, 1.0));
    g.world.fill(x, y, z, x1, y1, z1, id::WOOD, None);
    let id = g.spawn_object(&smokesteel_core::sandbox::OBJECTS[3], at + v3(4.0, 0.1, 0.0), 0.0, None).expect("crate");
    assert!(g.ignite_area(at + v3(0.0, 1.0, 0.0), 0.8) > 0);
    let t = std::time::Instant::now();
    for _ in 0..60 {
        if let Some(b) = g.bodies.iter_mut().find(|b| b.id == id) {
            b.rad = 300.0;
        }
        g.step(1.0 / 60.0);
    }
    assert!(g.any_fire(), "it burns");
    let s = t.elapsed().as_secs_f32();
    assert!(s < 8.0, "a second took {s:.1} s");
}
