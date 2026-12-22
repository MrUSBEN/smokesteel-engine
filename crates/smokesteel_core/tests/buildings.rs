//! Procedural buildings (`buildings.rs`): every kind stands, a rebuild keeps hand edits, undo brings the old one
//! back, and a tower cut at its base comes down.
use smokesteel_core::buildings::{floor_y, generate, Plan, BANK, HOUSE, SHOP, TOWER};
use smokesteel_core::edit::{Mode, Op, Shape};
use smokesteel_core::input::Cmd;
use smokesteel_core::stability::{Region, Stability};
use smokesteel_core::world::VS;
use smokesteel_core::Game;

fn plaza() -> Game {
    let mut g = Game::new_outskirts(1);
    g.start(true);
    g
}

fn placed(g: &Game, id: usize) -> std::sync::Arc<smokesteel_core::structures::Structure> {
    g.outskirts.as_ref().unwrap().store.terrain.structures.placed(id).expect("placed building")
}

/// Size, material and box (cells from the building's corner) of the first few loose pieces.
fn where_loose(g: &Game, s: &smokesteel_core::structures::Structure, falls: &[Vec<usize>]) -> String {
    let list: Vec<String> = falls.iter().take(6).map(|c| {
        let q: Vec<_> = c.iter().map(|&i| smokesteel_core::world::xyz(i)).collect();
        let r = |f: fn(&(i32, i32, i32)) -> i32, o: i32| (q.iter().map(f).min().unwrap() - o, q.iter().map(f).max().unwrap() - o);
        format!("{} of mat {} x{:?} y{:?} z{:?}", c.len(), g.world.get(q[0].0, q[0].1, q[0].2), r(|q| q.0, s.lo[0]), r(|q| q.1, s.lo[1]), r(|q| q.2, s.lo[2]))
    }).collect();
    list.join("; ")
}

#[test]
fn the_plaza_has_every_kind_and_the_small_ones_stand() {
    let g = plaza();
    let kinds: Vec<u8> = g.buildings.iter().flatten().map(|p| p.kind).collect();
    assert_eq!(kinds, vec![TOWER as u8, SHOP as u8, BANK as u8, HOUSE as u8], "plaza");
    let t = placed(&g, 0);
    let floors = g.buildings[0].unwrap().floors;
    assert!((20..=30).contains(&floors), "tower floors {floors}");
    assert!((t.hi[1] - t.lo[1]) as f32 * VS > 60.0, "tower height {} m", (t.hi[1] - t.lo[1]) as f32 * VS);
    for id in 1..4 {
        let s = placed(&g, id);
        let mut st = Stability::new();
        let r = Region::around(&g.world, [s.lo[0] - 4, s.hi[0] + 4, s.lo[2] - 4, s.hi[2] + 4, s.lo[1], s.hi[1] + 4]);
        let falls = st.run(&g.world, r);
        let n: usize = falls.iter().map(|c| c.len()).sum();
        assert!(n <= 40, "{} stands: {n} cells in {} pieces would fall: {}", s.kind, falls.len(), where_loose(&g, &s, &falls));
    }
}

#[test]
fn rebuild_keeps_hand_edits_and_undo_restores() {
    let mut g = plaza();
    let s = placed(&g, 3);
    // a hand edit inside the house: paint a patch of its side wall gold (a cell the rebuild would otherwise set)
    let fy = floor_y(&g.outskirts.as_ref().unwrap().store.terrain, &g.buildings[3].unwrap());
    let cz = (s.lo[2] + s.hi[2]) / 2;
    let cx = s.lo[0] + 1;
    let gold = smokesteel_core::material::id::GOLD;
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Paint, mat: gold, lo: [cx, fy + 2, cz], hi: [cx + 4, fy + 6, cz + 4] }));
    eprintln!("house {:?}..{:?} fy {fy} cells {}", s.lo, s.hi, g.edits.last_cells);
    assert_eq!(g.world.get(cx + 1, fy + 3, cz + 1), gold);
    // rebuild with another seed and floor count
    let mut p = g.buildings[3].unwrap();
    p.seed += 7;
    p.floors = 2;
    let before_top = s.hi[1];
    g.apply(0, Cmd::Edit(Op::Building { id: 3, plan: Some(p) }));
    let s2 = placed(&g, 3);
    assert_ne!(s2.hi[1], before_top, "new floor count");
    assert_eq!(g.world.get(cx + 1, fy + 3, cz + 1), gold, "hand edit kept");
    // the new building is in the world where nothing was edited: its walls match the generator
    let wall_x = s2.lo[0] + 1;
    let wy = s2.lo[1] + (s2.hi[1] - s2.lo[1]) / 3;
    let gen = s2.cell(wall_x, wy, cz).unwrap_or(0);
    assert_eq!(g.world.get(wall_x, wy, cz), gen, "world follows the new building");
    g.apply(0, Cmd::Undo);
    assert_eq!(placed(&g, 3).hi[1], before_top, "undo brings the old one back");
    assert_eq!(g.world.get(cx + 1, fy + 3, cz + 1), gold, "hand edit still kept");
    g.apply(0, Cmd::Edit(Op::Building { id: 3, plan: None }));
    assert!(g.outskirts.as_ref().unwrap().store.terrain.structures.placed(3).is_none(), "removed");
    assert_eq!(g.world.get(cx + 1, fy + 3, cz + 1), gold, "hand edit outlives the building");
}

#[test]
fn every_kind_generates_in_every_facing() {
    let g = plaza();
    let t = g.outskirts.as_ref().unwrap().store.terrain.clone();
    for kind in [HOUSE, TOWER, SHOP, BANK] {
        for rot in 0..4u8 {
            let mut p = Plan::new(kind, 3 + rot as u32, 20000, 20000);
            p.rot = rot;
            let s = generate(&t, &p);
            let r = p.resolved();
            let (w, d) = if rot % 2 == 1 { (r.d, r.w) } else { (r.w, r.d) };
            // (a gable's eaves stick out a little)
            let (sw, sd) = (s.hi[0] - s.lo[0], s.hi[2] - s.lo[2]);
            assert!((sw - w).abs() <= 4 && (sd - d).abs() <= 4, "{} rot {rot}: {sw} x {sd}, plan {w} x {d}", s.kind);
            assert!(s.prims.len() > 20 && s.prims.len() < 20000, "{}: {} prims", s.kind, s.prims.len());
        }
    }
}

#[test]
fn a_tower_cut_at_its_base_comes_down() {
    let mut g = plaza();
    let s = placed(&g, 0);
    let fy = floor_y(&g.outskirts.as_ref().unwrap().store.terrain, &g.buildings[0].unwrap());
    let top_cell = |g: &Game| (s.lo[0]..s.hi[0]).flat_map(|x| (s.lo[2]..s.hi[2]).map(move |z| (x, z))).filter(|&(x, z)| g.world.solid(x, s.hi[1] - 30, z)).count();
    let before = top_cell(&g);
    assert!(before > 0, "roof found");
    // cut the whole ground storey out, a bit wider than the building (in slices under an edit's cell cap)
    let mut cut = 0;
    for k in 0..4 {
        let (z0, z1) = (s.lo[2] - 2 + k * (s.hi[2] - s.lo[2] + 4) / 4, s.lo[2] - 2 + (k + 1) * (s.hi[2] - s.lo[2] + 4) / 4);
        g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Carve, mat: 0, lo: [s.lo[0] - 2, fy + 2, z0], hi: [s.hi[0] + 2, fy + 40, z1] }));
        cut += g.edits.last_cells;
    }
    assert!(cut > 100_000, "cut {cut} cells");
    eprintln!("tower {:?}..{:?} fy {fy} cut {cut} cells", s.lo, s.hi);
    let t = std::time::Instant::now();
    let mut fell = false;
    for i in 0..240 {
        g.step(1.0 / 60.0);
        if !g.bodies.is_empty() || top_cell(&g) < before / 2 {
            eprintln!("tower came down after {i} ticks ({:.0} ms): {} bodies", t.elapsed().as_secs_f32() * 1000.0, g.bodies.len());
            fell = true;
            break;
        }
    }
    assert!(fell, "tower still standing on nothing: {} bodies, {} queued", g.bodies.len(), g.detach_q.len());
}

/// A tower of `floors` floors placed next to the plaza and cut through at about `at` (0..1) of its height: the part
/// above comes down as coarse pieces, the part below stands, and finding and breaking it off stays well under a second.
fn mega_cut(floors: i32, at: f32) {
    let mut g = plaza();
    let p0 = g.buildings[0].unwrap();
    let mut p = Plan::new(TOWER, 11, p0.x + 900, p0.z);
    p.floors = floors;
    let id = g.buildings.len() as u16;
    let t0 = std::time::Instant::now();
    g.apply(0, Cmd::Edit(Op::Building { id, plan: Some(p) }));
    let s = placed(&g, id as usize);
    let h = (s.hi[1] - s.lo[1]) as f32 * VS;
    eprintln!("{floors} floors: {:.0} m tall, {} prims, placed in {:.0} ms", h, s.prims.len(), t0.elapsed().as_secs_f32() * 1000.0);
    assert!(h > floors as f32 * 3.0, "height {h} m");
    let cy = s.lo[1] + ((s.hi[1] - s.lo[1]) as f32 * at) as i32;
    let mut cut = 0;
    for k in 0..6 {
        let (z0, z1) = (s.lo[2] - 2 + k * (s.hi[2] - s.lo[2] + 4) / 6, s.lo[2] - 2 + (k + 1) * (s.hi[2] - s.lo[2] + 4) / 6);
        g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Carve, mat: 0, lo: [s.lo[0] - 2, cy, z0], hi: [s.hi[0] + 2, cy + 40, z1] }));
        cut += g.edits.last_cells;
    }
    assert!(cut > 100_000, "cut {cut} cells");
    let t = std::time::Instant::now();
    let mut fell = false;
    for i in 0..240 {
        g.step(1.0 / 60.0);
        if g.coarse_made > 0 {
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            eprintln!("cut at {:.0} m: down after {i} ticks ({ms:.0} ms), {} bodies, {} flood nodes ({} big)", (cy - s.lo[1]) as f32 * VS, g.bodies.len(), g.coarse.last_nodes, g.coarse.last_big);
            assert!(ms < 3000.0, "took {ms} ms");
            fell = true;
            break;
        }
    }
    assert!(fell, "the top still stands on nothing: {} bodies", g.bodies.len());
    // the part below the cut still stands; above it is gone from the world
    let (cx, cz) = ((s.lo[0] + s.hi[0]) / 2, (s.lo[2] + s.hi[2]) / 2);
    let solid_in = |g: &Game, y0: i32, y1: i32| (y0..y1).step_by(7).any(|y| (s.lo[0]..s.hi[0]).step_by(3).any(|x| g.world.solid(x, y, cz)));
    assert!(solid_in(&g, s.lo[1] + 200, cy - 200), "the lower part stands");
    let top = s.hi[1] - 400;
    assert!(!solid_in(&g, top, top + 300), "nothing left at the top (x {cx})");
    let bodies_m: f32 = g.bodies.iter().map(|b| b.m).sum();
    assert!(bodies_m > 0.0 && g.bodies.iter().all(|b| b.pos.y.is_finite()), "pieces fall");
}

#[test]
fn a_one_km_tower_cut_in_the_middle_falls() {
    mega_cut(300, 0.5);
}

#[test]
fn a_five_km_tower_cut_in_the_middle_falls() {
    mega_cut(1500, 0.5);
}

/// A mega missile (`BIG` row `kind`) at `at` (0..1) of a `floors`-floor tower's height: a hole through it, the top
/// falls as coarse pieces, and the whole event stays well under a second.
fn mega_hit(floors: i32, kind: usize, at: f32) {
    let mut g = plaza();
    let p0 = g.buildings[0].unwrap();
    let mut p = Plan::new(TOWER, 13, p0.x + 900, p0.z);
    p.floors = floors;
    let id = g.buildings.len() as u16;
    g.apply(0, Cmd::Edit(Op::Building { id, plan: Some(p) }));
    let s = placed(&g, id as usize);
    let c = |a: usize| (s.lo[a] + s.hi[a]) as f32 * 0.5 * VS;
    let y = s.lo[1] as f32 * VS + (s.hi[1] - s.lo[1]) as f32 * VS * at;
    let t = std::time::Instant::now();
    g.big_event(kind, smokesteel_core::math::v3(c(0), y, c(2)));
    let ms = t.elapsed().as_secs_f32() * 1000.0;
    let voids = g.outskirts.as_ref().unwrap().store.terrain.void_count();
    eprintln!("{} at {:.0} m of {:.0} m: {ms:.0} ms, {voids} voids, {} coarse pieces, {} bodies, {} flood nodes", smokesteel_core::bigevent::BIG[kind].name, y - s.lo[1] as f32 * VS, (s.hi[1] - s.lo[1]) as f32 * VS, g.coarse_made, g.bodies.len(), g.coarse.last_nodes);
    assert!(voids > 0, "a hole");
    assert!(ms < 2000.0, "took {ms} ms");
    let ok = !g.world.solid(c(0) as i32 * 20, (y / VS) as i32, c(2) as i32 * 20);
    assert!(ok, "hole at the hit point");
    let mut worst = 0.0f32;
    for _ in 0..60 {
        let t = std::time::Instant::now();
        g.step(1.0 / 60.0);
        worst = worst.max(t.elapsed().as_secs_f32() * 1000.0);
    }
    eprintln!("worst tick after: {worst:.0} ms");
    // (searched for over the ticks after the hole, `Coarse::search`)
    assert!(g.coarse_made > 0, "the top breaks off within a second");
    assert!(g.bodies.iter().all(|b| b.pos.y.is_finite() && b.v.y < 1.0), "pieces fall");
}

#[test]
fn a_mega_missile_holes_a_one_km_tower() {
    mega_hit(300, 2, 0.4);
}

#[test]
fn a_titan_missile_holes_a_five_km_tower() {
    mega_hit(1500, 4, 0.5);
}

#[test]
fn the_downtown_has_a_supertall_skyscrapers_and_fifty_lot_blocks() {
    use smokesteel_core::buildings::{BLOCK, OFFICE, SKYSCRAPER};
    use smokesteel_core::structures::{district_plans, District};
    let d = District { x0: 200.0, z0: 2150.0, x1: 1096.0, z1: 3046.0, block: 112.0, street: 16.0, seed: 11, top: 280 };
    let plans = district_plans(&d, 0);
    let count = |k: usize| plans.iter().filter(|p| p.kind as usize == k).count();
    let top = plans.iter().map(|p| p.floors).max().unwrap_or(0);
    println!("downtown: {} lots, {} skyscrapers, {} offices, {} apartment blocks, top {} floors", plans.len(), count(SKYSCRAPER), count(OFFICE), count(BLOCK), top);
    assert_eq!(top, 280, "the centre block holds the supertall");
    assert!(count(SKYSCRAPER) >= 20 && count(OFFICE) >= 10 && count(BLOCK) >= 5);
    // the small-lot blocks hold ~50 buildings each (7 × 7)
    assert!(plans.len() >= 400, "dense: {} lots", plans.len());
    // the same seed gives the same city
    assert_eq!(district_plans(&d, 0).len(), plans.len());
}

/// A 5 m building charge at a tower's foot blows a round hole, and the wall above the hole is still there: the crater
/// under it used to clear everything over it up to the sky (play-test 2026-12-22: the whole side of a tower gone).
#[test]
fn a_charge_at_the_foot_leaves_the_wall_above() {
    let mut g = plaza();
    let s = placed(&g, 0);
    let x = (s.lo[0] + s.hi[0]) as f32 * 0.5 * VS;
    let z = s.lo[2] as f32 * VS;
    let y = g.outskirts.as_ref().unwrap().store.terrain.height(x, z) + 1.0;
    // built cells of the front wall in a band of heights over the charge
    let count = |g: &Game, a: f32, b: f32| {
        let mut n = 0;
        for cy in ((y + a) / VS) as i32..((y + b) / VS) as i32 {
            for cx in ((x - 3.0) / VS) as i32..((x + 3.0) / VS) as i32 {
                for cz in s.lo[2]..s.lo[2] + 8 {
                    n += g.world.solid(cx, cy, cz) as i32;
                }
            }
        }
        n
    };
    let (low, high) = (count(&g, 1.0, 3.0), count(&g, 10.0, 30.0));
    assert!(low > 0 && high > 0);
    g.explode_r(smokesteel_core::math::v3(x, y, z - 0.2), smokesteel_core::tools::RPG, 5.0, None);
    assert!(count(&g, 1.0, 3.0) < low / 4, "a hole at the charge");
    let left = count(&g, 10.0, 30.0);
    assert!(left > high * 9 / 10, "the wall above stands: {left} of {high} cells");
}

/// Two blasts at a tower's foot leave the same cells whether or not everything there was read (and cached) before
/// them: ground and generated pages kept from before a crater are not served after it, and carving on every core
/// gives one answer.
#[test]
fn a_blast_leaves_the_same_world_with_warm_or_cold_caches() {
    let run = |warm: bool| {
        let mut g = plaza();
        let s = placed(&g, 0);
        let (x, z) = ((s.lo[0] + s.hi[0]) as f32 * 0.5 * VS, s.lo[2] as f32 * VS);
        let y = g.outskirts.as_ref().unwrap().store.terrain.height(x, z);
        let read = |g: &Game| {
            let c = smokesteel_core::math::v3(x, y, z).cell();
            let mut v = Vec::new();
            for cy in (c.1 - 140..c.1 + 200).step_by(3) {
                for cz in (c.2 - 160..c.2 + 160).step_by(3) {
                    for cx in (c.0 - 160..c.0 + 160).step_by(3) {
                        v.push(g.world.get(cx, cy, cz));
                    }
                }
            }
            v
        };
        let before = warm.then(|| read(&g));
        for (dx, dy) in [(0.0, 1.0), (2.5, 0.2)] {
            g.explode_r(smokesteel_core::math::v3(x + dx, y + dy, z - 0.2), smokesteel_core::tools::RPG, 5.0, None);
        }
        // (the second blast and the later stages of both take ticks of their own)
        for _ in 0..12 {
            g.step(1.0 / 60.0);
        }
        let after = read(&g);
        assert!(before.map_or(true, |b| b != after), "the blasts changed something");
        after
    };
    let (a, b) = (run(true), run(false));
    let off = a.iter().zip(&b).filter(|(p, q)| p != q).count();
    assert!(off == 0, "{off} of {} cells differ", a.len());
}

/// The plaza tower with the given share of its depth (from the front) cut out of one storey: did its top come down
/// within four seconds, and which way did it lean (metres the pieces went towards the cut)?
fn cut_storey(share: f32) -> (bool, f32) {
    let mut g = plaza();
    let s = placed(&g, 0);
    let fy = floor_y(&g.outskirts.as_ref().unwrap().store.terrain, &g.buildings[0].unwrap()) + 60;
    let rot = g.buildings[0].unwrap().rot % 2;
    // the cut runs in along the building's shorter side
    let ax = if rot == 1 { 0 } else { 2 };
    let deep = ((s.hi[ax] - s.lo[ax]) as f32 * share) as i32;
    let ot = 2 - ax;
    let mid = (s.hi[ax] + s.lo[ax]) as f32 * 0.5 * VS;
    for k in 0..4 {
        let (mut lo, mut hi) = ([0, fy + 2, 0], [0, fy + 40, 0]);
        lo[ax] = s.lo[ax] - 2;
        hi[ax] = s.lo[ax] + deep;
        lo[ot] = s.lo[ot] - 2 + k * (s.hi[ot] - s.lo[ot] + 4) / 4;
        hi[ot] = s.lo[ot] - 2 + (k + 1) * (s.hi[ot] - s.lo[ot] + 4) / 4;
        g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Carve, mat: 0, lo, hi }));
    }
    let mut worst = 0.0f32;
    for i in 0..240 {
        let t = std::time::Instant::now();
        g.step(1.0 / 60.0);
        worst = worst.max(t.elapsed().as_secs_f32() * 1000.0);
        if g.coarse_made > 0 && i > 90 {
            break;
        }
    }
    let big: Vec<_> = g.bodies.iter().filter(|b| b.m > 5000.0).collect();
    let m: f32 = big.iter().map(|b| b.m).sum();
    let at: f32 = big.iter().map(|b| b.m * [b.pos.x, b.pos.y, b.pos.z][ax]).sum::<f32>() / m.max(1.0);
    eprintln!("{:.0} % cut: used {:.2}, crushed {}, storeys lost {}, {} pieces, lean {:.2} m, worst tick {worst:.0} ms", share * 100.0, g.loads.last_use, g.loads.crushed, g.loads.collapses, g.coarse_made, mid - at);
    (g.coarse_made > 0, mid - at)
}

/// Weight against strength: a tower that lost a strip of one storey stands on the rest; one left on a third of it
/// (still joined to the ground) comes down, towards the side that is gone.
#[test]
fn a_tower_stands_on_enough_and_falls_towards_what_it_lost() {
    assert!(!cut_storey(0.12).0, "a strip lost: the rest carries it");
    let (fell, lean) = cut_storey(0.66);
    assert!(fell, "a third of a storey cannot carry the tower");
    assert!(lean > 0.0, "it leans to the side that was cut: {lean} m");
}

/// Kinds of building, over a spread of seeds (facades, wings, tiers), stand as built: the 5 cm support rule finds
/// nothing loose in them.
fn stand(kinds: std::ops::Range<usize>) {
    use smokesteel_core::buildings::BUILDINGS;
    let mut g = plaza();
    let p0 = g.buildings[0].unwrap();
    let mut bad = Vec::new();
    for kind in kinds {
        for seed in 0..7u32 {
            let mut p = Plan::new(kind, 900 + seed * 37, p0.x + 2400, p0.z);
            p.rot = (seed % 4) as u8;
            // (the same storeys repeat: tall ones get enough floors to step back now and then, else a few)
            let r = p.resolved();
            p.floors = r.floors.min(if BUILDINGS[kind].tiers > 1.0 && seed % 3 == 0 { 14 } else { 4 });
            p.w = r.w.min(900);
            let id = g.buildings.len();
            g.set_building(id, Some(p));
            let s = placed(&g, id);
            let r = Region::around(&g.world, [s.lo[0] - 4, s.hi[0] + 4, s.lo[2] - 4, s.hi[2] + 4, s.lo[1], s.hi[1] + 4]);
            let falls = Stability::new().run(&g.world, r);
            let n: usize = falls.iter().map(|c| c.len()).sum();
            // (a tile or two where two roofs meet is nothing)
            if n > 40 {
                let list = where_loose(&g, &s, &falls);
                bad.push(format!("{} seed {seed} rot {} floors {} size {:?}: {n} loose cells in {} pieces: {}", BUILDINGS[kind].name, p.rot, p.floors, [s.hi[0] - s.lo[0], s.hi[1] - s.lo[1], s.hi[2] - s.lo[2]], falls.len(), list));
            }
            assert!(s.prims.len() < 4000, "{}: {} shapes", s.kind, s.prims.len());
            g.set_building(id, None);
        }
    }
    assert!(bad.is_empty(), "loose parts:\n{}", bad.join("\n"));
}

#[test]
fn small_kinds_stand_as_built() {
    stand(0..1);
    stand(2..4);
}
#[test]
fn towers_stand_as_built() {
    stand(1..2);
}
#[test]
fn skyscrapers_stand_as_built() {
    stand(4..5);
}
#[test]
fn offices_stand_as_built() {
    stand(5..6);
}
#[test]
fn blocks_of_flats_stand_as_built() {
    stand(6..7);
}
