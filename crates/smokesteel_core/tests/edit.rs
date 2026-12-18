//! Edit mode (`edit.rs`, ENGINE-SPEC `[editmode]`): brushes, undo/redo, mirror, copy/paste, ground and extrude, all as
//! commands.
use smokesteel_core::edit::{GroundKind, Mode, Op, Shape};
use smokesteel_core::input::Cmd;
use smokesteel_core::material::id::*;
use smokesteel_core::Game;

fn game() -> Game {
    let mut g = Game::new_with(1, false);
    g.start(true);
    g
}

/// An empty spot high above the test room's floor.
const LO: [i32; 3] = [200, 60, 200];

fn count(g: &Game, lo: [i32; 3], hi: [i32; 3], m: u8) -> usize {
    let mut n = 0;
    for y in lo[1]..hi[1] {
        for z in lo[2]..hi[2] {
            for x in lo[0]..hi[0] {
                n += (g.world.get(x, y, z) == m) as usize;
            }
        }
    }
    n
}

#[test]
fn brushes_undo_redo() {
    let mut g = game();
    g.edits.no_support = true;
    let hi = [LO[0] + 10, LO[1] + 10, LO[2] + 10];
    assert_eq!(count(&g, LO, hi, AIR), 1000, "test spot not empty");
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Fill, mat: BRICK, lo: LO, hi }));
    assert_eq!(count(&g, LO, hi, BRICK), 1000);
    // a sphere carved out of the box, then painted
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Sphere, mode: Mode::Carve, mat: 0, lo: LO, hi }));
    let hollow = count(&g, LO, hi, AIR);
    assert!(hollow > 400 && hollow < 600, "sphere of {hollow} cells");
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Paint, mat: CONCRETE, lo: LO, hi }));
    assert_eq!(count(&g, LO, hi, CONCRETE), 1000 - hollow);
    // undo three times: back to empty; redo all: back to concrete
    for _ in 0..3 {
        g.apply(0, Cmd::Undo);
    }
    assert_eq!(count(&g, LO, hi, AIR), 1000);
    assert!(!g.edits.can_undo());
    for _ in 0..3 {
        g.apply(0, Cmd::Redo);
    }
    assert_eq!(count(&g, LO, hi, CONCRETE), 1000 - hollow);
    // a new edit after undo drops the redo steps
    g.apply(0, Cmd::Undo);
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Cylinder, mode: Mode::Fill, mat: WOOD, lo: [LO[0] + 20, LO[1], LO[2]], hi: [LO[0] + 30, LO[1] + 5, LO[2] + 10] }));
    assert!(!g.edits.can_redo());
}

#[test]
fn mirror_copy_paste_extrude() {
    let mut g = game();
    g.edits.no_support = true;
    let p = LO[0] + 50;
    g.apply(0, Cmd::Edit(Op::Mirror(Some(p))));
    // a 3-wide block left of the plane appears right of it too
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Fill, mat: BRICK, lo: [p - 10, LO[1], LO[2]], hi: [p - 7, LO[1] + 2, LO[2] + 2] }));
    assert_eq!(count(&g, [p + 7, LO[1], LO[2]], [p + 10, LO[1] + 2, LO[2] + 2], BRICK), 12);
    g.apply(0, Cmd::Edit(Op::Mirror(None)));
    // copy it and paste it turned a quarter: 3x2x2 becomes 2x2x3
    g.apply(0, Cmd::Edit(Op::Copy { lo: [p - 10, LO[1], LO[2]], hi: [p - 7, LO[1] + 2, LO[2] + 2] }));
    let at = [LO[0], LO[1], LO[2] + 30];
    g.apply(0, Cmd::Edit(Op::Paste { at, rot: 1, mirror: false, air: false }));
    assert_eq!(count(&g, at, [at[0] + 2, at[1] + 2, at[2] + 3], BRICK), 12);
    // extrude the block's top face up by 4 cells
    g.apply(0, Cmd::Edit(Op::Extrude { c: [p - 9, LO[1] + 1, LO[2]], n: [0, 1, 0], r: 3, d: 4 }));
    assert!(count(&g, [p - 10, LO[1] + 2, LO[2]], [p - 7, LO[1] + 6, LO[2] + 2], BRICK) >= 12);
}

#[test]
fn ground_raise_and_flatten() {
    let mut g = game();
    g.edits.no_support = true;
    // a floor slab to stand for ground, then raise a hill on it and flatten it back
    let (y0, c) = (LO[1], [LO[0] + 100, LO[1], LO[2] + 100]);
    g.apply(0, Cmd::Edit(Op::Brush { shape: Shape::Box, mode: Mode::Fill, mat: SOIL, lo: [c[0] - 20, y0 - 4, c[2] - 20], hi: [c[0] + 21, y0, c[2] + 21] }));
    g.apply(0, Cmd::Edit(Op::Ground { kind: GroundKind::Raise, mat: 0, c: [c[0], y0 - 1, c[2]], r: 10, step: 6 }));
    assert_eq!(g.world.get(c[0], y0 + 5, c[2]), SOIL, "hill top");
    assert_eq!(g.world.get(c[0] + 10, y0, c[2]), AIR, "hill edge stays low");
    g.apply(0, Cmd::Edit(Op::Ground { kind: GroundKind::Flatten, mat: 0, c: [c[0] + 15, y0 - 1, c[2]], r: 16, step: 0 }));
    assert_eq!(g.world.get(c[0], y0 + 2, c[2]), AIR, "flattened");
}
