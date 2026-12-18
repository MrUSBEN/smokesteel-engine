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
        assert!(n == 0, "{} stands: {n} cells in {} pieces would fall", s.kind, falls.len());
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
