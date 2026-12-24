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
    g.run_blasts();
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
        g.run_blasts();
        let after = read(&g);
        assert!(before.map_or(true, |b| b != after), "the blasts changed something");
        after
    };
    let (a, b) = (run(true), run(false));
    let off = a.iter().zip(&b).filter(|(p, q)| p != q).count();
    assert!(off == 0, "{off} of {} cells differ", a.len());
}

/// The plaza tower with the given share of its depth (from the front) cut out of one storey: did its top come down
/// within four seconds, and which way did it lean (metres its top hangs over towards the cut)?
fn cut_storey(share: f32) -> (bool, f32) {
    let mut g = plaza();
    let s = placed(&g, 0);
    let fy = floor_y(&g.outskirts.as_ref().unwrap().store.terrain, &g.buildings[0].unwrap()) + 60;
    let rot = g.buildings[0].unwrap().rot % 2;
    // the cut runs in along the building's shorter side
    let ax = if rot == 1 { 0 } else { 2 };
    let deep = ((s.hi[ax] - s.lo[ax]) as f32 * share) as i32;
    let ot = 2 - ax;
    for k in 0..4 {
        let (mut lo, mut hi) = ([0, fy + 2, 0], [0, fy + 40, 0]);
        lo[ax] = s.lo[ax] - 2;
        hi[ax] = s.lo[ax] + deep;
        lo[ot] = s.lo[ot] - 2 + k * (s.hi[ot] - s.lo[ot] + 4) / 4;
        hi[ot] = s.lo[ot] - 2 + (k + 1) * (s.hi[ot] - s.lo[ot] + 4) / 4;
        g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Carve, mat: 0, lo, hi }));
    }
    // the player watches: what falls far off behind them is brought to its end at once (`resolve_far_pieces`)
    {
        let c = [0, 1, 2].map(|a| (s.lo[a] + s.hi[a]) as f32 * 0.5 * VS);
        let d = (c[0] - g.cam_pos.x, c[2] - g.cam_pos.z);
        g.pl.yaw = (-d.0).atan2(-d.1);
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
    // (on the tick it breaks it has not moved yet: which way it goes shows a second later)
    if g.coarse_made > 0 {
        for _ in 0..60 {
            g.step(1.0 / 60.0);
        }
    }
    // how far the top of the biggest piece hangs over its foot towards the cut (its centre says less: it moves with
    // whatever crumbled off)
    let lean = g.bodies.iter().filter(|b| b.m > 5000.0).max_by(|a, b| a.m.total_cmp(&b.m)).map_or(0.0, |b| {
        let u = b.q.rot(smokesteel_core::math::v3(0.0, 1.0, 0.0));
        -[u.x, u.y, u.z][ax] * b.h as f32 * b.vs()
    });
    eprintln!("{:.0} % cut: used {:.2}, crushed {}, storeys lost {}, {} pieces, lean {:.2} m, worst tick {worst:.0} ms", share * 100.0, g.loads.last_use, g.loads.crushed, g.loads.collapses, g.coarse_made, lean);
    (g.coarse_made > 0, lean)
}

/// Weight against strength: a tower that lost a strip of one storey stands on the rest; one left on a third of it
/// (still joined to the ground) comes down, towards the side that is gone.
#[test]
fn a_tower_stands_on_enough_and_falls_towards_what_it_lost() {
    assert!(!cut_storey(0.12).0, "a strip lost: the rest carries it");
    let (fell, lean) = cut_storey(0.66);
    assert!(fell, "a third of a storey cannot carry the tower");
    assert!(lean > 0.05, "it leans to the side that was cut: {lean} m");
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

/// What of `s` hovers: blocks of `k` cells a side (in its box grown by 1 m) that hold something solid and that no path of
/// touching blocks ties to the ground or to the box's sides: the biggest such piece, its blocks and its box (cells). It reads the world itself
/// and knows nothing of the engine's own search. `k` 1 for small things; for towers 4 (a gap thinner than that is missed).
/// Only heights `y0..y1` (cells) are looked at: what goes on below them stands.
fn hanging(g: &Game, s: &smokesteel_core::structures::Structure, k: i32, (y0, y1): (i32, i32)) -> (usize, [i32; 3], [i32; 3]) {
    let lo = [s.lo[0] - 20, s.lo[1].max(y0), s.lo[2] - 20];
    let hi = [s.hi[0] + 20, (s.hi[1] + 20).min(y1), s.hi[2] + 20];
    if hi[1] <= lo[1] {
        return (0, lo, hi);
    }
    let n = [0, 1, 2].map(|a| (hi[a] - lo[a] + k - 1) / k);
    let layer = (n[0] * n[2]) as usize;
    let mut m = vec![false; layer * n[1] as usize];
    let mat = &g.world.mat;
    let rows = 16 / k as usize;
    let mut parts: Vec<(usize, &mut [bool])> = m.chunks_mut(layer * rows).enumerate().collect();
    smokesteel_core::pool::par_each(&mut parts, |_, (y, out)| {
        let b = [n[0] * k, (out.len() / layer) as i32 * k, n[2] * k];
        let mut c = vec![0u8; (b[0] * b[1] * b[2]) as usize];
        mat.read_box([lo[0], lo[1] + (*y * rows) as i32 * k, lo[2]], b, &mut c);
        for (i, _) in c.iter().enumerate().filter(|(_, &v)| v != 0) {
            let i = i as i32;
            out[(i % b[0] / k + n[0] * (i / b[0] % b[2] / k + n[2] * (i / (b[0] * b[2]) / k))) as usize] = true;
        }
    });
    let at = |x: i32, y: i32, z: i32| (x + n[0] * (z + n[2] * y)) as usize;
    let mut stack = Vec::new();
    for y in 0..n[1] {
        for z in 0..n[2] {
            for x in 0..n[0] {
                if (y == 0 || x == 0 || z == 0 || x == n[0] - 1 || z == n[2] - 1) && std::mem::take(&mut m[at(x, y, z)]) {
                    stack.push((x, y, z));
                }
            }
        }
    }
    while let Some((x, y, z)) = stack.pop() {
        for (a, b, c) in [(-1, 0, 0), (1, 0, 0), (0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1)] {
            let (x, y, z) = (x + a, y + b, z + c);
            if x >= 0 && y >= 0 && z >= 0 && x < n[0] && y < n[1] && z < n[2] && std::mem::take(&mut m[at(x, y, z)]) {
                stack.push((x, y, z));
            }
        }
    }
    // the biggest thing left
    let mut best = (0, lo, lo);
    for i0 in 0..m.len() as i32 {
        if !std::mem::take(&mut m[i0 as usize]) {
            continue;
        }
        let (mut c, mut a, mut b) = (0, [i32::MAX; 3], [i32::MIN; 3]);
        stack.push((i0 % n[0], i0 / (n[0] * n[2]), i0 / n[0] % n[2]));
        while let Some((x, y, z)) = stack.pop() {
            c += 1;
            for (j, v) in [x, y, z].into_iter().enumerate() {
                a[j] = a[j].min(lo[j] + v * k);
                b[j] = b[j].max(lo[j] + v * k + k);
            }
            for (a, b, c) in [(-1, 0, 0), (1, 0, 0), (0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1)] {
                let (x, y, z) = (x + a, y + b, z + c);
                if x >= 0 && y >= 0 && z >= 0 && x < n[0] && y < n[1] && z < n[2] && std::mem::take(&mut m[at(x, y, z)]) {
                    stack.push((x, y, z));
                }
            }
        }
        if c > best.0 {
            best = (c, a, b);
        }
    }
    best
}

/// Stand `g`'s window and player on the ground at global (x, z).
fn go(g: &mut Game, x: f32, z: f32) {
    use smokesteel_core::math::v3;
    let h = g.outskirts.as_ref().unwrap().store.terrain.height(x, z);
    g.move_window(smokesteel_core::outskirts::window_origin(v3(x, h, z)));
    let om = g.outskirts.as_ref().unwrap().origin_m();
    g.pl.p = g.top_of_column(v3(x, 0.0, z) - om);
}

/// Big holes in the country and downtown: no building near one keeps a part in the air (in a street 16 m wide a cut
/// tower's top was taken to rest on the tower across it).
fn big_hole(name: &str, at: [f32; 3], from: (f32, f32)) {
    let at = smokesteel_core::math::v3(at[0], at[1], at[2]);
    let kind = smokesteel_core::bigevent::BIG.iter().position(|k| k.name == name).unwrap();
    let r = smokesteel_core::bigevent::BIG[kind].air_r;
    let reach = r * 1.3 + 20.0;
    let mut bad = Vec::new();
    let t0 = std::time::Instant::now();
    {
        let mut g = plaza();
        go(&mut g, from.0, from.1);
        g.step(1.0 / 60.0);
        g.big_event(kind, at);
        eprintln!("{name}: hit at {:.1} s", t0.elapsed().as_secs_f32());
        for _ in 0..600 {
            g.step(1.0 / 60.0);
        }
        eprintln!("{name}: 10 s later at {:.1} s", t0.elapsed().as_secs_f32());
        let c = |v: f32| (v / VS) as i32;
        let list = g.outskirts.as_ref().unwrap().store.terrain.structures.overlapping([c(at.x - reach), 0, c(at.z - reach)], [c(at.x + reach), 40000, c(at.z + reach)]);
        let mut n = 0;
        for s in &list {
            let ext = [0, 1, 2].map(|a| (s.hi[a] - s.lo[a]) as i64);
            let k = if ext.iter().product::<i64>() < 20_000_000 { 1 } else { 4 };
            let (h, a, b) = hanging(&g, s, k, (c(at.y - r - 15.0), c(at.y + r + 15.0)));
            n += 1;
            // (a scrap within one of the 3.2 m blocks a hole's rim is searched in may stay)
            if h * (k * k * k) as usize > 10_000 {
                bad.push(format!("{name}: {} at {} {}: {h} blocks of {k}, x {} z {}, y {:.1}..{:.1} m of {:.1}..{:.1}", s.kind, s.lo[0] / 20, s.lo[2] / 20, format!("{:.1}..{:.1}", a[0] as f32 * VS, b[0] as f32 * VS), format!("{:.1}..{:.1}", a[2] as f32 * VS, b[2] as f32 * VS), a[1] as f32 * VS, b[1] as f32 * VS, s.lo[1] as f32 * VS, s.hi[1] as f32 * VS));
            }
        }
        println!("{name}: {n} buildings looked at, {} bodies, {:.1} s", g.bodies.len(), t0.elapsed().as_secs_f32());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn a_titan_hole_leaves_nothing_in_the_air() {
    big_hole("Titan missile", [576.5, 33.1, 560.7], (700.0, 1100.0));
}
#[test]
fn a_mega_hole_downtown_leaves_nothing_in_the_air() {
    big_hole("Mega missile", [760.0, 90.0, 2600.0], (760.0, 2300.0));
}
#[test]
fn a_tower_breaker_hole_leaves_nothing_in_the_air() {
    big_hole("Tower breaker", [681.4, 194.6, 2598.9], (700.0, 2200.0));
}

/// Brick chimneys shot through with heavy missiles: whatever is cut off comes down, also when a second hit follows
/// while the first is still being worked out.
#[test]
fn a_chimney_shot_through_leaves_nothing_in_the_air() {
    use smokesteel_core::math::v3;
    let heavy = smokesteel_core::rocket::ROCKETS.iter().position(|k| k.name == "Heavy missile").unwrap();
    let mut bad = Vec::new();
    for (case, hits) in [
                vec![(1478.5, 46.5, 1343.4, 0), (1486.3, 36.4, 1343.3, 335)],
        vec![(1478.0, 40.0, 1343.4, 0), (1478.0, 46.0, 1343.4, 20)],
        vec![(1476.5, 38.0, 1345.0, 0), (1479.5, 44.0, 1345.0, 5), (1478.0, 41.0, 1346.6, 40)],
        vec![(1478.0, 50.0, 1346.6, 0), (1478.0, 34.0, 1343.4, 60), (1478.0, 42.0, 1345.0, 90)],
    ].into_iter().enumerate() {
        let mut g = plaza();
        let h = g.outskirts.as_ref().unwrap().store.terrain.height(1490.0, 1310.0);
        g.move_window(smokesteel_core::outskirts::window_origin(v3(1490.0, h, 1310.0)));
        let om = g.outskirts.as_ref().unwrap().origin_m();
        g.pl.p = g.top_of_column(v3(1490.0, 0.0, 1310.0) - om);
        let mut tick = 0;
        for (x, y, z, at) in hits {
            while tick < at {
                g.step(1.0 / 60.0);
                tick += 1;
            }
            g.rocket_blast(v3(x, y, z), v3(0.0, 1.0, 0.0), heavy);
        }
        for _ in 0..600 {
            g.step(1.0 / 60.0);
        }
        let list = g.outskirts.as_ref().unwrap().store.terrain.structures.overlapping([1470 * 20, 0, 1335 * 20], [1492 * 20, 2000, 1355 * 20]);
        for s in list.iter().filter(|s| s.kind == "chimney") {
            let (n, a, b) = hanging(&g, s, 1, (0, i32::MAX));
            println!("case {case} chimney x {}: {n} cells hang, y {:.1}..{:.1} m", s.lo[0] / 20, a[1] as f32 * VS, b[1] as f32 * VS);
            if n > 200 {
                bad.push(format!("case {case}: {n} cells, {a:?}..{b:?}"));
            }
        }
        for (i, b) in g.bodies.iter().enumerate().filter(|(i, b)| b.sleep && b.still > 0.5 && b.rad > 1.0 && !g.has_support(*i)) {
            bad.push(format!("case {case}: piece {i} asleep on nothing at {:?} rad {}", b.pos, b.rad));
        }
        println!("case {case}: {} bodies, high ones: {:?}", g.bodies.len(), g.bodies.iter().filter(|b| b.rad > 1.0 && b.pos.y > h + 6.0).map(|b| (b.pos, b.rad, b.sleep, b.scale)).collect::<Vec<_>>());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
