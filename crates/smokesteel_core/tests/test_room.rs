//! Behaviour locked in from the prototype's headless tests.

use smokesteel_core::material::id::*;
use smokesteel_core::world::{hash, idx, NX, NY, NZ};
use smokesteel_core::{test_room, Region, Stability, World};

fn room() -> (World, smokesteel_core::Sheets) {
    let mut w = World::new();
    let (sheets, _) = test_room(&mut w);
    (w, sheets)
}

#[test]
fn hash_matches_prototype() {
    // Values printed by the prototype's JS hash(): keeps colours identical across ports.
    assert_eq!(hash(0, 0, 0), 0.0);
    for ((x, y, z), want) in [((12, 34, 56), 0.3586807306855917), ((319, 79, 319), 0.923389658331871), ((-3, 5, 7), 0.6884117815643549)] {
        assert!((hash(x, y, z) as f64 - want).abs() < 1e-6, "hash({x},{y},{z})");
    }
}

#[test]
fn whole_room_is_supported_at_load() {
    let (w, sheets) = room();
    assert!(sheets.len() > 30, "expected the metal exhibits as sheets, got {}", sheets.len());
    let mut st = Stability::new();
    let comps = st.run(&w, Region::whole());
    assert!(comps.is_empty(), "unsupported at load: {} components, first size {}", comps.len(), comps[0].len());
}

#[test]
fn loot_totals_match_prototype() {
    let (w, _) = room();
    let v = |x0, x1, z0, z1| w.loot_value(x0, x1, z0, z1).round() as i32;
    assert_eq!(v(8, 40, 144, 180), 240, "shop window");
    assert_eq!(v(44, 76, 144, 180), 288, "office");
    assert_eq!(v(80, 112, 144, 180), 432, "storeroom");
    assert_eq!(v(116, 148, 144, 180), 640, "container");
    assert_eq!(v(152, 184, 144, 180), 1800, "bunker");
    assert_eq!(v(80, 116, 86, 110), 7200, "vault strongroom");
}

#[test]
fn regional_recompute_matches_global() {
    let (mut w, _) = room();
    let mut st = Stability::new();
    assert!(st.run(&w, Region::whole()).is_empty());
    // knock out the right pillar of the load test
    for y in 4..40 {
        for z in 72..80 {
            for x in 172..180 {
                w.mat[idx(x, y, z)] = AIR;
            }
        }
    }
    let comps = st.run(&w, Region::around(&w, [172, 179, 72, 79, 0, NY - 1]));
    assert_eq!(comps.len(), 1, "the slab overhang should fall as one piece");
    assert!(comps[0].len() > 100);
    for c in &comps {
        for &i in c {
            w.mat[i as usize] = AIR;
        }
    }
    assert!(st.run(&w, Region::whole()).is_empty(), "a full recompute must find nothing the regional one missed");
}

#[test]
fn cutting_the_roll_door_drops_the_brick_above_it() {
    let (mut w, _) = room();
    let mut st = Stability::new();
    st.run(&w, Region::whole());
    for y in 4..44 {
        for x in 84..116 {
            w.mat[idx(x, y, 217)] = AIR;
        }
    }
    let comps = st.run(&w, Region::around(&w, [84, 115, 217, 217, 4, 43]));
    let bricks: usize = comps.iter().filter(|c| w.mat[c[0] as usize] == BRICK).map(|c| c.len()).sum();
    assert!(bricks > 1000, "brick above the door should fall, got {bricks}");
}

#[test]
fn loot_never_holds_anything_up() {
    let mut w = World::new();
    w.fill(0, 0, 0, NX, 4, NZ, BEDROCK, None);
    // a gold bar on the floor with a thin sheet resting only against its side, floating otherwise
    w.fill(100, 4, 100, 104, 8, 104, GOLD, None);
    w.fill(104, 6, 100, 105, 8, 104, THIN_SHEET, None);
    let mut st = Stability::new();
    let comps = st.run(&w, Region::whole());
    assert_eq!(comps.len(), 1);
    assert_eq!(w.mat[comps[0][0] as usize], THIN_SHEET);
}
