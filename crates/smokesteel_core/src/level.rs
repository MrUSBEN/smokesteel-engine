//! The test room: a 1:1 port of the prototype's `build()`. Coordinates are in 5 cm cells.

use crate::material::{id::*, material};
use crate::sheet::Sheets;
use crate::world::{World, FLOOR, NX, NZ, WALL_H};

/// A labelled exhibit (x, z in cells, label height y in metres).
#[derive(Clone, Debug)]
pub struct Exhibit {
    pub x: f32,
    pub z: f32,
    pub y: f32,
    pub title: String,
    pub subtitle: String,
}

fn ex(x: f32, z: f32, y: f32, t: &str, s: &str) -> Exhibit {
    Exhibit { x, z, y, title: t.into(), subtitle: s.into() }
}

/// Mesh gap rule: wires every 4 cells along both in-plane axes.
fn wires(a: i32, b: i32) -> bool {
    !(a % 4 == 0 || b % 4 == 0)
}

/// Build the full test room into `w`, returning its sheets and exhibit labels.
pub fn test_room(w: &mut World) -> (Sheets, Vec<Exhibit>) {
    let mut sh = Sheets::default();
    let mut exs = Vec::new();
    w.fill(0, 0, 0, NX, FLOOR, NZ, BEDROCK, None);
    for y in FLOOR..WALL_H {
        for i in 0..NX {
            for z in [0, 1, NZ - 2, NZ - 1] {
                w.set(i, y, z, BEDROCK);
            }
        }
        for i in 0..NZ {
            for x in [0, 1, NX - 2, NX - 1] {
                w.set(x, y, i, BEDROCK);
            }
        }
    }
    let (z0, z1, y0, y1) = (144, 180, 4, 48);
    // A: shop window — wood + glass (crowbar)
    let b = 8;
    w.shell(b, z0, b + 32, z1, y0, y1, 2, WOOD, WOOD, 2, None);
    w.fill(b + 6, 14, z0, b + 26, 38, z0 + 2, GLASS, None);
    w.fill(b + 6, 4, 160, b + 26, 14, 166, WOOD, None);
    for x in [b + 8, b + 14, b + 20] {
        w.fill(x, 14, 162, x + 4, 18, 166, JEWELS, None);
    }
    exs.push(ex((b + 16) as f32, z0 as f32, 2.7, "Shop window", "Glass · wood  →  Crowbar"));
    // B: office — drywall skins over wood studs (crowbar)
    let b = 44;
    let studs = |_x: i32, _y: i32, _z: i32, l: i32, a: i32| -> u8 {
        if !(2..4).contains(&l) { DRYWALL } else if a % 8 < 2 { WOOD } else { 0 }
    };
    w.shell(b, z0, b + 32, z1, y0, y1, 6, DRYWALL, WOOD, 2, Some(&studs));
    for x in [b + 8, b + 18] {
        for z in [152, 164] {
            w.fill(x, 4, z, x + 8, 8, z + 6, CASH, None);
        }
    }
    exs.push(ex((b + 16) as f32, z0 as f32, 2.7, "Office", "Drywall · studs  →  Crowbar"));
    // C: storeroom — brick, concrete roof (sledgehammer)
    let b = 80;
    w.shell(b, z0, b + 32, z1, y0, y1, 4, BRICK, CONCRETE, 4, None);
    for x in [b + 6, b + 16] {
        for z in [150, 158, 166] {
            w.fill(x, 4, z, x + 8, 8, z + 6, CASH, None);
        }
    }
    exs.push(ex((b + 16) as f32, z0 as f32, 2.7, "Storeroom", "Brick  →  Sledgehammer"));
    // D: container — 5 cm thin sheet panels (torch)
    let b = 116;
    sh.metal_box(w, b, y0, z0, b + 32, y1, z1, 1, THIN_SHEET, None);
    for x in [b + 6, b + 12, b + 18, b + 24] {
        for z in [154, 166] {
            w.fill(x, 4, z, x + 4, 8, z + 4, JEWELS, None);
        }
    }
    exs.push(ex((b + 16) as f32, z0 as f32, 2.7, "Container", "Thin sheet  →  Blowtorch"));
    // E: bunker — concrete (pipe bomb)
    let b = 152;
    w.shell(b, z0, b + 32, z1, y0, y1, 6, CONCRETE, CONCRETE, 6, None);
    for x in [b + 8, b + 16] {
        for z in [152, 160, 168] {
            w.fill(x, 4, z, x + 6, 8, z + 4, GOLD, None);
        }
    }
    exs.push(ex((b + 16) as f32, z0 as f32, 2.7, "Bunker", "Concrete  →  Pipe bomb"));
    // Vault: reinforced concrete with a rebar cage, vault-steel strongroom inside
    let vault = |x: i32, y: i32, z: i32| -> u8 {
        let lx = (x - 60).min(133 - x);
        let lz = (z - 60).min(117 - z);
        let ly = 53 - y;
        let l = lx.min(lz).min(ly);
        if l >= 8 {
            return 0;
        }
        if l == 4 {
            let (a, c) = if l == lx { (y, z) } else if l == lz { (x, y) } else { (x, z) };
            if a % 8 == 0 || c % 8 == 0 {
                return REBAR;
            }
        }
        REINFORCED
    };
    w.fill(60, 4, 60, 134, 54, 118, 0, Some(&vault));
    sh.metal_box(w, 80, 4, 86, 116, 36, 110, 2, VAULT_STEEL, None);
    for x in [84, 94, 104] {
        for z in [90, 96, 102] {
            for y in [4, 8] {
                w.fill(x, y, z, x + 8, y + 4, z + 4, GOLD, None);
            }
        }
    }
    for x in [70, 118] {
        for z in [70, 76, 82, 88] {
            for y in [4, 10] {
                w.fill(x, y, z, x + 6, y + 6, z + 6, JEWELS, None);
            }
        }
    }
    exs.push(ex(97.0, 60.0, 3.05, "Bank vault", "Reinforced concrete → Charge · rebar → Torch · steel → Lance"));
    // Water: open-top glass tank and a sealed thin-sheet drum (water is filled in by the fluid system)
    let tank = |x: i32, _y: i32, z: i32| -> u8 { if x == 20 || x == 31 || z == 30 || z == 41 { GLASS } else { 0 } };
    w.fill(20, 4, 30, 32, 20, 42, 0, Some(&tank));
    sh.metal_box(w, 40, 4, 30, 52, 26, 42, 1, THIN_SHEET, None);
    exs.push(ex(26.0, 30.0, 1.25, "Water tank", "Glass  →  smash it"));
    exs.push(ex(46.0, 30.0, 1.55, "Water drum", "Thin sheet  →  shoot holes in it"));
    // Load test: concrete slab on two brick pillars
    w.fill(140, 4, 72, 148, 40, 80, BRICK, None);
    w.fill(172, 4, 72, 180, 40, 80, BRICK, None);
    w.fill(136, 40, 70, 186, 44, 82, CONCRETE, None);
    exs.push(ex(160.0, 70.0, 2.55, "Load test", "Knock out a pillar"));
    // Lookout: wooden platform on four legs
    for x in [20, 32] {
        for z in [76, 88] {
            w.fill(x, 4, z, x + 4, 32, z + 4, WOOD, None);
        }
    }
    w.fill(20, 32, 76, 36, 36, 92, WOOD, None);
    w.fill(24, 36, 80, 32, 40, 86, CASH, None);
    exs.push(ex(28.0, 76.0, 2.35, "Lookout", "Wood  →  kick out the legs"));
    // Metal lab: test panels facing the firing line
    let mesh_xy = |x: i32, y: i32, _z: i32| wires(x, y);
    let mesh_zy = |_x: i32, y: i32, z: i32| wires(z, y);
    for (k, (m, t)) in [(WIRE_MESH, 1), (THIN_SHEET, 1), (STEEL_PLATE, 2), (ARMOR, 3), (VAULT_STEEL, 4)].into_iter().enumerate() {
        let x0 = 200 + k as i32 * 22;
        let hole: Option<&dyn Fn(i32, i32, i32) -> bool> = if m == WIRE_MESH { Some(&mesh_xy) } else { None };
        sh.plate(w, m, x0, 4, 80, x0 + 18, 44, 80 + t, 2, hole);
        exs.push(ex((x0 + 9) as f32, 80.0, 2.55, material(m).name, material(m).how));
    }
    exs.push(ex(254.0, 44.0, 0.9, "Firing line", "Rifle: R switches FMJ / AP rounds"));
    // Armored safe (15 cm armor)
    sh.metal_box(w, 208, 4, 120, 226, 22, 138, 3, ARMOR, None);
    w.fill(212, 4, 124, 220, 8, 128, GOLD, None);
    w.fill(212, 4, 128, 220, 8, 132, GOLD, None);
    w.fill(212, 8, 124, 220, 12, 128, GOLD, None);
    exs.push(ex(217.0, 120.0, 1.5, "Armored safe", "AP rounds, charge or lance"));
    // Wire mesh cage
    sh.plate(w, WIRE_MESH, 244, 4, 120, 284, 32, 121, 2, Some(&mesh_xy));
    sh.plate(w, WIRE_MESH, 244, 4, 155, 284, 32, 156, 2, Some(&mesh_xy));
    sh.plate(w, WIRE_MESH, 244, 4, 121, 245, 32, 155, 0, Some(&mesh_zy));
    sh.plate(w, WIRE_MESH, 283, 4, 121, 284, 32, 155, 0, Some(&mesh_zy));
    w.fill(256, 4, 132, 264, 8, 138, CASH, None);
    w.fill(266, 4, 140, 274, 8, 146, CASH, None);
    exs.push(ex(264.0, 120.0, 1.95, "Mesh cage", "Hammer or bullets tear it"));
    // Steel plate locker (10 cm plate)
    sh.metal_box(w, 292, 4, 120, 312, 28, 140, 2, STEEL_PLATE, None);
    for x in [296, 302] {
        for z in [124, 130] {
            w.fill(x, 4, z, x + 4, 8, z + 4, JEWELS, None);
        }
    }
    exs.push(ex(302.0, 120.0, 1.85, "Plate locker", "Dent it · AP rounds · torch"));
    // Warehouse: brick walls, sheet-metal roll door, mesh windows, steel plate roof on steel columns
    w.shell(32, 216, 168, 300, 4, 60, 4, BRICK, 0, 0, None);
    for x in [80, 120] {
        for z in [242, 272] {
            w.fill(x, 4, z, x + 4, 60, z + 4, STEEL_PLATE, None);
        }
    }
    sh.plate(w, STEEL_PLATE, 32, 60, 216, 168, 62, 300, 1, None);
    w.clear_box(84, 4, 216, 116, 44, 220);
    sh.plate(w, THIN_SHEET, 84, 4, 217, 116, 44, 218, 2, None);
    for x0 in [44, 132] {
        w.clear_box(x0, 28, 216, x0 + 24, 46, 220);
        sh.plate(w, WIRE_MESH, x0, 28, 217, x0 + 24, 46, 218, 2, Some(&mesh_xy));
    }
    for x in [48, 60, 128, 144] {
        w.fill(x, 4, 280, x + 6, 10, 286, JEWELS, None);
    }
    for x in [56, 136] {
        w.fill(x, 4, 252, x + 8, 8, 258, CASH, None);
    }
    exs.push(ex(100.0, 216.0, 3.35, "Warehouse", "Brick · sheet-metal door · mesh windows · plate roof"));
    (sh, exs)
}
