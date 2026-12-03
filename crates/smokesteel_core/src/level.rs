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
    exs.push(ex(250.0, 186.0, 2.6, "People", "Guard on patrol · civilian on the phone · shoot, slash or blast"));
    exs.push(ex(100.0, 216.0, 3.35, "Warehouse", "Brick · sheet-metal door · mesh windows · plate roof"));
    // Fluid lab (the east extension): a tap over a draining basin per fluid
    for s in &STATIONS {
        let (x, z) = (s.x, s.z);
        let r = BASIN / 2;
        // concrete basin, open top
        w.shell(x - r - 2, z - r - 2, x + r + 2, z + r + 2, FLOOR, FLOOR + 7, 2, CONCRETE, 0, 0, None);
        // steel column behind the basin and an arm over its centre
        let ty = FLOOR + s.tap_h;
        w.fill(x - 1, FLOOR, z + r + 3, x + 1, ty + 3, z + r + 5, STEEL_PLATE, None);
        w.fill(x - 1, ty + 1, z - 1, x + 1, ty + 3, z + r + 5, STEEL_PLATE, None);
        exs.push(ex(x as f32, (z - r - 2) as f32, 2.15, crate::fluids::FLUIDS[s.kind as usize].name, s.note));
    }
    exs.push(ex(400.0, 40.0, 2.6, "Fluid lab", "One solver · each fluid is a row of numbers"));
    museum(w, &mut sh, &mut exs);
    sandbox_yard(w, &mut exs);
    (sh, exs)
}

// ---------------- museum (east end, behind the fluid lab) ----------------
// A closed stone-and-plaster hall lit only through a glass skylight: the test for sky light and bounce (the far
// north-east corner should fall dark). Outward-opening oak door, marble floor, stone columns holding a reinforced
// roof, a guard room behind steel bars with the chest key on its desk, and a locked display chest lit from inside.

/// Hall outer box (cells): x, z ranges; walls from the floor to `MUSEUM_TOP` with a 4-cell roof on top.
pub const MUSEUM: [i32; 4] = [336, 472, 168, 312];
const MUSEUM_TOP: i32 = 68;
/// Entrance door (x range, top) in the south wall; it is 2 cells thick on the outer face and opens outward.
const DOOR: [i32; 3] = [396, 416, 50];
/// Display chest box (x0, x1, z0, z1), body top and lid thickness.
const CHEST: [i32; 4] = [396, 420, 270, 286];
const CHEST_Y: i32 = 17;
/// Guard room (x0, x1, z0, z1) in the north-west corner, barred on its south side.
const GUARD: [i32; 4] = [340, 372, 266, 308];
/// Desk top (cells) in the guard room, where the key lies.
const DESK: [i32; 5] = [346, 362, 292, 304, 20];

fn museum(w: &mut World, sh: &mut Sheets, exs: &mut Vec<Exhibit>) {
    let [x0, x1, z0, z1] = MUSEUM;
    let y0 = FLOOR;
    // walls: two stone layers outside, two plaster inside; reinforced concrete roof
    let walls = |_x: i32, _y: i32, _z: i32, l: i32, _a: i32| -> u8 { if l < 2 { STONE } else { PLASTER } };
    w.shell(x0, z0, x1, z1, y0, MUSEUM_TOP, 4, STONE, REINFORCED, 4, Some(&walls));
    // marble floor (one layer) inside
    w.fill(x0 + 4, y0, z0 + 4, x1 - 4, y0 + 1, z1 - 4, MARBLE, None);
    // stone columns carrying the roof (reinforced concrete spans 2 m from a support)
    for cx in [377, 425] {
        for cz in [205, 237, 269] {
            w.fill(cx, y0 + 1, cz, cx + 6, MUSEUM_TOP - 4, cz + 6, STONE, None);
        }
    }
    // skylight: a steel grid (every 8 cells) glazed between, set into the roof
    let (sx0, sx1, sz0, sz1) = (370, 422, 186, 230);
    w.clear_box(sx0, MUSEUM_TOP - 4, sz0, sx1, MUSEUM_TOP, sz1);
    for z in sz0..sz1 {
        for x in sx0..sx1 {
            let frame = (x - sx0) % 8 == 0 || (z - sz0) % 8 == 0 || x == sx1 - 1 || z == sz1 - 1;
            if frame {
                w.fill(x, MUSEUM_TOP - 4, z, x + 1, MUSEUM_TOP - 1, z + 1, STEEL_PLATE, None);
            } else {
                w.set(x, MUSEUM_TOP - 2, z, WIRED_GLASS);
            }
        }
    }
    // three test windows in the south wall, one pane in the middle of the wall's depth: frosted, milky opal and
    // uneven rolled glass (east of the door), so the sun and the lamps can be judged through each
    for (k, gm) in [FROSTED_GLASS, OPAL_GLASS, ROLLED_GLASS].into_iter().enumerate() {
        let wx0 = 424 + k as i32 * 16;
        w.clear_box(wx0, y0 + 14, z0, wx0 + 12, y0 + 40, z0 + 4);
        w.fill(wx0, y0 + 14, z0 + 2, wx0 + 12, y0 + 40, z0 + 3, gm, None);
        exs.push(ex((wx0 + 6) as f32, z0 as f32, 2.4, material(gm).name, "Window"));
    }
    // entrance: clear the opening, hang an oak door on the outer half with a brass handle
    let [dx0, dx1, dtop] = DOOR;
    w.clear_box(dx0, y0, z0, dx1, dtop, z0 + 4);
    w.fill(dx0, y0, z0, dx1, dtop, z0 + 2, DARK_WOOD, None);
    w.fill(dx1 - 4, y0 + 18, z0, dx1 - 2, y0 + 21, z0 + 1, BRASS, None);
    // guard room: plaster side wall, concrete ceiling, tile floor, steel bars on the south side
    let [gx0, gx1, gz0, gz1] = GUARD;
    w.fill(gx1, y0 + 1, gz0, gx1 + 2, 56, gz1, PLASTER, None);
    w.fill(gx0, 56, gz0, gx1 + 2, 58, gz1, CONCRETE, None);
    w.fill(gx0, y0, gz0 + 1, gx1, y0 + 1, gz1, TILE, None);
    let bars = |x: i32, y: i32, _z: i32| !(x % 3 == 0 || y % 17 == 5);
    sh.plate(w, STEEL_BARS, gx0, y0 + 1, gz0, gx1, 56, gz0 + 1, 2, Some(&bars));
    // desk: dark wood top on four legs
    let [kx0, kx1, kz0, kz1, ky] = DESK;
    w.fill(kx0, ky - 2, kz0, kx1, ky, kz1, DARK_WOOD, None);
    for (lx, lz) in [(kx0, kz0), (kx1 - 2, kz0), (kx0, kz1 - 2), (kx1 - 2, kz1 - 2)] {
        w.fill(lx, y0 + 1, lz, lx + 2, ky - 2, lz + 2, DARK_WOOD, None);
    }
    // display chest: dark wood with brass corners and lock plate, velvet lining, warm lamp strips, a gold bar
    let [cx0, cx1, cz0, cz1] = CHEST;
    let base = y0 + 1;
    w.fill(cx0, base, cz0, cx1, CHEST_Y, cz1, DARK_WOOD, None);
    w.clear_box(cx0 + 2, base + 2, cz0 + 2, cx1 - 2, CHEST_Y, cz1 - 2);
    for (ex_, ez) in [(cx0, cz0), (cx1 - 1, cz0), (cx0, cz1 - 1), (cx1 - 1, cz1 - 1)] {
        w.fill(ex_, base, ez, ex_ + 1, CHEST_Y + 2, ez + 1, BRASS, None);
    }
    w.fill(cx0 + 10, CHEST_Y - 4, cz0 - 1, cx0 + 14, CHEST_Y - 1, cz0, BRASS, None);
    w.fill(cx0 + 2, base + 2, cz0 + 2, cx1 - 2, base + 5, cz1 - 2, VELVET, None);
    // lamp strips along the sides and back (the front stays clear to reach in)
    for x in [cx0 + 2, cx1 - 3] {
        w.fill(x, CHEST_Y - 2, cz0 + 3, x + 1, CHEST_Y - 1, cz1 - 3, LAMP, None);
    }
    w.fill(cx0 + 3, CHEST_Y - 2, cz1 - 3, cx1 - 3, CHEST_Y - 1, cz1 - 2, LAMP, None);
    w.fill(cx0 + 6, base + 5, cz0 + 6, cx1 - 6, base + 8, cz1 - 7, GOLD, None);
    w.fill(cx0 + 1, CHEST_Y, cz0 + 1, cx1 - 1, CHEST_Y + 2, cz1 - 1, DARK_WOOD, None);
    // a pedestal with a copper piece under the skylight, to catch the sun
    w.fill(392, base, 214, 400, base + 20, 222, MARBLE, None);
    w.fill(393, base + 20, 215, 399, base + 27, 221, COPPER, None);
    exs.push(ex(((dx0 + dx1) / 2) as f32, z0 as f32, 3.0, "Museum", "Skylight only · find the key, open the chest · L flashlight"));
    exs.push(ex(((gx0 + gx1) / 2) as f32, gz0 as f32, 2.65, "Guard room", "Steel bars  →  Blowtorch"));
    exs.push(ex(((cx0 + cx1) / 2) as f32, cz0 as f32, 2.0, "Display chest", "Gold bar inside · the guard keeps the key"));
}

/// The museum's moving parts and loose items: the entrance door, the chest lid (lock 1) and the gold key.
pub fn museum_parts(w: &World) -> (Vec<crate::interact::Hinge>, Vec<crate::interact::WorldItem>) {
    use crate::interact::{item, Hinge, WorldItem};
    use crate::math::v3;
    use crate::world::VS;
    let [dx0, dx1, dtop] = DOOR;
    let z0 = MUSEUM[2];
    let door = Hinge::capture(w, "Oak door", [dx0, FLOOR, z0], [dx1, dtop, z0 + 2], [dx0, FLOOR, z0], 1, 1, 0);
    let [cx0, cx1, cz0, cz1] = CHEST;
    let lid = Hinge::capture(w, "Display chest", [cx0 + 1, CHEST_Y, cz0 + 1], [cx1 - 1, CHEST_Y + 2, cz1 - 1], [cx0 + 1, CHEST_Y, cz1 - 1], 0, 1, 1);
    let [kx0, kx1, kz0, kz1, ky] = DESK;
    let key = WorldItem { item: item::GOLD_KEY, p: v3((kx0 + kx1) as f32 * 0.5 * VS, ky as f32 * VS + 0.02, (kz0 + kz1) as f32 * 0.5 * VS), yaw: 0.6 };
    (vec![door, lid], vec![key])
}

/// Inner width of a fluid-lab basin (cells).
pub const BASIN: i32 = 20;

/// A fluid-lab station: where it stands (cells), which fluid, and how the tap and drain run.
pub struct Station {
    pub x: i32,
    pub z: i32,
    pub kind: u8,
    /// Nozzle height above the floor (cells).
    pub tap_h: i32,
    /// Particles per second, nozzle count / ring radius / spin (soft-serve swirl), exit speed.
    pub rate: f32,
    pub ring: u8,
    pub radius: f32,
    pub spin: f32,
    pub speed: f32,
    /// Seconds fluid sits in the basin before the drain takes it.
    pub delay: f32,
    pub note: &'static str,
}

pub static STATIONS: [Station; 3] = [
    Station { x: 350, z: 100, kind: crate::fluids::fluid::HONEY, tap_h: 24, rate: 100.0, ring: 1, radius: 0.0, spin: 0.0, speed: 2.4, delay: 4.0, note: "Viscous · low yield  →  piles, then slowly spreads" },
    Station { x: 400, z: 100, kind: crate::fluids::fluid::TAR, tap_h: 22, rate: 100.0, ring: 1, radius: 0.0, spin: 0.0, speed: 2.4, delay: 4.0, note: "Viscous · no yield  →  creeps flat, never piles" },
    Station { x: 450, z: 100, kind: crate::fluids::fluid::ICE_CREAM, tap_h: 16, rate: 90.0, ring: 6, radius: 0.03, spin: 3.0, speed: 1.6, delay: 6.0, note: "High yield  →  stacks and holds its swirl" },
];

/// The fluid lab's taps and drains, built from `STATIONS`.
pub fn fluid_lab() -> (Vec<crate::fluids::Tap>, Vec<crate::fluids::Drain>) {
    use crate::fluids::{Drain, Tap};
    use crate::math::v3;
    use crate::world::VS;
    let mut taps = Vec::new();
    let mut drains = Vec::new();
    for s in &STATIONS {
        let (cx, cz) = (s.x as f32 * VS, s.z as f32 * VS);
        taps.push(Tap {
            p: v3(cx, (FLOOR + s.tap_h) as f32 * VS - 0.03, cz),
            dir: v3(0.0, -1.0, 0.0),
            speed: s.speed,
            rate: s.rate,
            kind: s.kind,
            ring: s.ring,
            radius: s.radius,
            spin: s.spin,
            range: 9.0,
            on: true,
            acc: 0.0,
            t: 0.0,
        });
        // the drain covers the basin and its rim, so splashes over the edge go too
        let h = (BASIN / 2 + 5) as f32 * VS;
        drains.push(Drain { lo: v3(cx - h, 0.0, cz - h), hi: v3(cx + h, (FLOOR + s.tap_h) as f32 * VS - 0.1, cz + h), delay: s.delay });
    }
    (taps, drains)
}

/// People in the test room: (role, ground position, yaw, route). Routes are data: walk to each point, then play
/// the point's clip for its seconds. They live on the open plaza behind the metal lab.
pub fn people() -> Vec<(usize, crate::math::V3, f32, Vec<crate::character::Waypoint>)> {
    use crate::character::{clip, role, Waypoint};
    use crate::math::v3;
    let wp = |x: f32, z: f32, act: Option<(usize, f32)>| Waypoint { p: v3(x, 0.2, z), act };
    vec![
        (
            role::GUARD,
            v3(10.6, 0.2, 9.6),
            0.0,
            vec![wp(14.4, 9.6, Some((clip::LOOK, 6.0))), wp(14.4, 13.8, None), wp(10.6, 13.8, Some((clip::RADIO, 5.0))), wp(10.6, 9.6, None)],
        ),
        (
            role::CIVILIAN,
            v3(12.3, 0.2, 11.4),
            1.2,
            vec![wp(12.3, 11.4, Some((clip::PHONE, 9.0))), wp(13.4, 12.6, None), wp(11.6, 12.9, Some((clip::IDLE, 3.0))), wp(11.4, 10.9, None)],
        ),
    ]
}

// ---------------- sandbox yard (north strip, east of the start) ----------------
// A sand heap, a crate of vegetables and some balls to throw around, and a dark concrete shed full of fog with
// slits in its roof and lights inside: the volumetric test (sun shafts through the slits, a spot cone, a laser line).

/// Fog shed inner box (cells): x0, x1, z0, z1, roof underside.
pub const SHED: [i32; 5] = [334, 428, 24, 76, 60];
/// Sand heap centre (cells) and radius.
const HEAP: [i32; 3] = [250, 50, 18];

fn sandbox_yard(w: &mut World, exs: &mut Vec<Exhibit>) {
    // sand heap: a 45-degree cone of loose grains
    let (hx, hz, hr) = (HEAP[0], HEAP[1], HEAP[2]);
    for z in hz - hr..=hz + hr {
        for x in hx - hr..=hx + hr {
            let d = (((x - hx) * (x - hx) + (z - hz) * (z - hz)) as f32).sqrt();
            let top = (hr as f32 - d) as i32;
            for y in FLOOR..FLOOR + top.max(0) {
                w.set(x, y, z, SAND);
            }
        }
    }
    exs.push(ex(hx as f32, hz as f32 + hr as f32 + 6.0, 1.2, "Sand", "Loose grains: dig it, shoot it, pour more with the particle gun"));
    // the shed: 10 cm concrete walls, a reinforced roof with 10 cm slits every 40 cm, a doorway on the west side
    let [x0, x1, z0, z1, top] = SHED;
    w.shell(x0 - 2, z0 - 2, x1 + 2, z1 + 2, FLOOR, top, 2, CONCRETE, 0, 0, None);
    w.fill(x0 - 2, top, z0 - 2, x1 + 2, top + 2, z1 + 2, REINFORCED, None);
    let mut x = x0 + 8;
    while x < x1 - 4 {
        w.clear_box(x, top, z0 + 4, x + 2, top + 2, z1 - 4);
        x += 8;
    }
    // doorway, 1 m wide and 2.2 m tall
    w.clear_box(x0 - 2, FLOOR, z0 + 16, x0, FLOOR + 44, z0 + 36);
    // a slatted screen across the middle: shafts from the lights inside break into bars
    let sx = (x0 + x1) / 2 + 8;
    for z in (z0 + 6..z1 - 6).step_by(6) {
        w.fill(sx, FLOOR, z, sx + 1, top, z + 3, DARK_WOOD, None);
    }
    exs.push(ex(x0 as f32 - 6.0, (z0 + 26) as f32, 2.6, "Fog shed", "Volumetric light test: sun through the roof slits, a spot and a laser"));
}

/// The yard's loose objects (object row, position, yaw), placed lights (kind row, position, direction, colour)
/// and fog volumes.
pub fn sandbox_props() -> (Vec<(usize, crate::math::V3, f32)>, Vec<(usize, crate::math::V3, crate::math::V3, u32)>, Vec<crate::sandbox::FogBox>) {
    use crate::math::v3;
    let c = |x: i32| x as f32 * crate::world::VS;
    let objs = vec![
        (4, v3(9.6, 0.45, 2.6), 0.3),
        (0, v3(10.5, 0.4, 3.4), 0.0),
        (1, v3(10.7, 0.35, 1.7), 0.0),
        (9, v3(9.0, 0.35, 1.5), 0.8),
    ];
    let [x0, x1, z0, z1, top] = SHED;
    let lamps = vec![
        // a spot high in the far corner aimed down across the room, through the slats
        (1, v3(c(x1) - 0.25, c(top) - 0.3, c(z1) - 0.3), v3(-0.75, -0.45, -0.35), 0xfff0dc),
        // a green laser across the room
        (3, v3(c(x0) + 0.3, 1.3, c(z0) + 0.3), v3(0.93, 0.05, 0.37), 0x38ff5a),
        // a red laser in clean air outside the shed, across the yard (a thin line, no fog needed)
        (3, v3(c(x0) - 0.12, 1.15, c(z1) - 0.35), v3(-1.0, -0.06, 0.04), 0xff2a20),
        // a low blue point light near the door
        (0, v3(c(x0) + 0.8, 0.4, c(z1) - 0.5), v3(0.0, 1.0, 0.0), 0x3a78ff),
    ];
    let fogs = vec![crate::sandbox::FogBox {
        lo: v3(c(x0), c(FLOOR), c(z0)),
        hi: v3(c(x1), c(top), c(z1)),
        density: crate::sandbox::FOG_DENSITY,
        color: [0.82, 0.84, 0.86],
    }];
    (objs, lamps, fogs)
}
