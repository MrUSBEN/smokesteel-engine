//! Things the player handles rather than breaks: items (one table, `ITEMS`), the inventory and quick bar, items
//! lying in the world, and hinged parts (doors, lids) with locks and keys.
//!
//! Everything is data: an item is a row (name, what using it does, a box model the renderer and the icon painter
//! both draw from); a hinge is a set of world voxels, a hinge line and a quarter turn; a lock is a number that a
//! key item's number must match. Hinged parts stay ordinary voxels in the world except while swinging, so they
//! burn, melt, take bullets and light the GI like everything else.

use std::collections::HashSet;

use crate::game::{Game, HintKind, Pop};
use crate::math::{v3, V3};
use crate::world::{idx, in_bounds, World, VS};

/// One box of an item's model, in item-local metres (x is the long axis), with sRGB colour and glow.
#[derive(Clone, Copy, Debug)]
pub struct ModelBox {
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    pub col: u32,
    pub emit: f32,
}
const fn bx(lo: [f32; 3], hi: [f32; 3], col: u32) -> ModelBox {
    ModelBox { lo, hi, col, emit: 0.0 }
}
const fn lit(lo: [f32; 3], hi: [f32; 3], col: u32, emit: f32) -> ModelBox {
    ModelBox { lo, hi, col, emit }
}

/// What holding / owning an item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// Wields tool `TOOLS[i]` while selected.
    Tool(usize),
    /// Opens locks with this number while carried.
    Key(u32),
    /// A raw material carried in stacks (collected from the world).
    Stuff,
}

#[derive(Clone, Copy, Debug)]
pub struct ItemDef {
    pub name: &'static str,
    pub desc: &'static str,
    pub use_: Use,
    /// How many fit in one slot.
    pub stack: u16,
    pub model: &'static [ModelBox],
}

pub mod item {
    pub const CROWBAR: u16 = 0;
    pub const SLEDGE: u16 = 1;
    pub const TORCH: u16 = 2;
    pub const BOMB: u16 = 3;
    pub const CHARGE: u16 = 4;
    pub const LANCE: u16 = 5;
    pub const RIFLE: u16 = 6;
    pub const HOSE: u16 = 7;
    pub const OBJGUN: u16 = 8;
    pub const REMOVER: u16 = 9;
    pub const LIGHTER: u16 = 10;
    pub const GASGUN: u16 = 11;
    pub const PICKAXE: u16 = 12;
    pub const RPG: u16 = 13;
    pub const RADIO: u16 = 14;
    pub const GOLD_KEY: u16 = 15;
    pub const MIXED_METAL: u16 = 16;
    pub const COPPER_ORE: u16 = 17;
    /// Tools past the first fifteen come after the other items (their ids are kept): `tool_item`.
    pub const CUTTER: u16 = 18;
    pub const FLAMER: u16 = 20;
    pub const REMOTE: u16 = 21;
}

/// The item that wields tool `t` (the first fifteen tools share their index; later ones follow the other items).
pub fn tool_item(t: usize) -> u16 {
    if t < 15 {
        t as u16
    } else {
        item::CUTTER + (t - 15) as u16
    }
}

/// Tool items share the tool's index (`ITEMS[i]` wields `TOOLS[i]` for i < NTOOLS).
pub static ITEMS: [ItemDef; 22] = [
    ItemDef {
        name: "Crowbar",
        desc: "Glass, wood, drywall, plaster. Dents metal.",
        use_: Use::Tool(0),
        stack: 1,
        model: &[bx([-0.3, -0.015, -0.015], [0.27, 0.015, 0.015], 0x8c1c1c), bx([0.24, 0.015, -0.015], [0.3, 0.09, 0.015], 0x8c1c1c), bx([-0.3, -0.022, -0.022], [-0.17, 0.022, 0.022], 0x222222)],
    },
    ItemDef {
        name: "Sledgehammer",
        desc: "Adds brick, marble and tile. Dents metal deep.",
        use_: Use::Tool(1),
        stack: 1,
        model: &[bx([-0.33, -0.02, -0.02], [0.2, 0.02, 0.02], 0x9a6a3a), bx([0.18, -0.12, -0.055], [0.3, 0.12, 0.055], 0x3a3f45), bx([-0.33, -0.026, -0.026], [-0.21, 0.026, 0.026], 0x222222)],
    },
    ItemDef {
        name: "Blowtorch",
        desc: "Melts sheet, mesh, bars, rebar, brass, copper. Burns wood.",
        use_: Use::Tool(2),
        stack: 1,
        model: &[
            bx([-0.14, -0.1, -0.05], [0.02, 0.06, 0.05], 0xc0392b),
            bx([0.02, -0.0125, -0.0125], [0.24, 0.0125, 0.0125], 0x777777),
            lit([0.24, -0.02, -0.02], [0.29, 0.02, 0.02], 0x66ccff, 0.8),
        ],
    },
    ItemDef {
        name: "Pipe bomb",
        desc: "Thrown. Blows through brick, concrete, stone.",
        use_: Use::Tool(3),
        stack: 1,
        model: &[
            bx([-0.1, -0.035, -0.035], [0.1, 0.035, 0.035], 0x6f7378),
            bx([-0.12, -0.042, -0.042], [-0.09, 0.042, 0.042], 0x444444),
            bx([0.09, -0.042, -0.042], [0.12, 0.042, 0.042], 0x444444),
            bx([-0.004, 0.035, -0.004], [0.004, 0.09, 0.004], 0xdddddd),
        ],
    },
    ItemDef {
        name: "Breaching charge",
        desc: "Stick it to a wall. Reinforced concrete, steel plate.",
        use_: Use::Tool(4),
        stack: 1,
        model: &[bx([-0.1, -0.06, -0.03], [0.1, 0.06, 0.03], 0x5b6a3a), lit([-0.025, -0.015, 0.03], [0.025, 0.015, 0.04], 0xff2200, 1.0)],
    },
    ItemDef {
        name: "Thermal lance",
        desc: "Melts anything, slowly.",
        use_: Use::Tool(5),
        stack: 1,
        model: &[bx([-0.1, -0.015, -0.015], [0.45, 0.015, 0.015], 0x555a60), bx([-0.32, -0.06, -0.045], [-0.08, 0.04, 0.045], 0x2c2c2c), lit([0.45, -0.022, -0.022], [0.5, 0.022, 0.022], 0xffcc66, 0.7)],
    },
    ItemDef {
        name: "Rifle",
        desc: "FMJ or AP rounds (R switches).",
        use_: Use::Tool(6),
        stack: 1,
        model: &[
            bx([-0.2, -0.04, -0.03], [0.22, 0.04, 0.03], 0x2b2f33),
            bx([0.22, 0.0, -0.0125], [0.5, 0.025, 0.0125], 0x1c1e20),
            bx([-0.42, -0.05, -0.025], [-0.2, 0.03, 0.025], 0x4a3a2a),
            bx([-0.08, -0.16, -0.02], [-0.02, -0.04, 0.02], 0x2b2f33),
            bx([0.04, -0.14, -0.018], [0.1, -0.04, 0.018], 0x111111),
        ],
    },
    ItemDef {
        name: "Particle gun",
        desc: "Hold to spray. Q: emitter wheel.",
        use_: Use::Tool(7),
        stack: 1,
        model: &[
            bx([-0.12, 0.01, -0.055], [0.1, 0.12, 0.055], 0x2f7fc4),
            bx([-0.15, -0.05, -0.025], [0.2, 0.01, 0.025], 0xe0a12a),
            bx([0.2, -0.035, -0.016], [0.38, -0.003, 0.016], 0x3a3f45),
            bx([-0.12, -0.16, -0.02], [-0.06, -0.05, 0.02], 0x3a3f45),
        ],
    },
    ItemDef {
        name: "Object gun",
        desc: "Spawns loose objects. Q: pick one.",
        use_: Use::Tool(8),
        stack: 1,
        model: &[
            bx([-0.14, -0.05, -0.05], [0.12, 0.05, 0.05], 0x3d8c5a),
            bx([0.12, -0.065, -0.065], [0.2, 0.065, 0.065], 0x2a2e33),
            lit([0.2, -0.03, -0.03], [0.22, 0.03, 0.03], 0x9dffb0, 0.9),
            bx([-0.1, -0.16, -0.02], [-0.04, -0.05, 0.02], 0x2a2e33),
        ],
    },
    ItemDef {
        name: "Remover",
        desc: "Deletes what you point at. Q: voxel mode.",
        use_: Use::Tool(9),
        stack: 1,
        model: &[
            bx([-0.14, -0.04, -0.04], [0.16, 0.04, 0.04], 0x55595f),
            lit([0.16, -0.05, -0.05], [0.2, 0.05, 0.05], 0xff3a3a, 0.9),
            bx([-0.1, -0.16, -0.02], [-0.04, -0.04, 0.02], 0x2a2e33),
        ],
    },
    ItemDef {
        name: "Light tool",
        desc: "Places lights and fog. Q: pick, R: colour.",
        use_: Use::Tool(10),
        stack: 1,
        model: &[
            bx([-0.12, -0.04, -0.04], [0.12, 0.04, 0.04], 0xe0c050),
            lit([0.12, -0.06, -0.06], [0.17, 0.06, 0.06], 0xfff4d0, 1.2),
            bx([-0.1, -0.16, -0.02], [-0.04, -0.04, 0.02], 0x2a2e33),
        ],
    },
    ItemDef {
        name: "Gas gun",
        desc: "Blows wind or sprays a gas. Q: pick.",
        use_: Use::Tool(11),
        stack: 1,
        model: &[
            bx([-0.12, -0.045, -0.045], [0.1, 0.045, 0.045], 0x6f8fa8),
            bx([0.1, -0.03, -0.03], [0.2, 0.03, 0.03], 0x3a3f45),
            lit([0.2, -0.035, -0.035], [0.215, 0.035, 0.035], 0xbfe6ff, 0.8),
            bx([-0.1, -0.16, -0.02], [-0.04, -0.04, 0.02], 0x2a2e33),
        ],
    },
    ItemDef {
        name: "Pickaxe",
        desc: "Mines rock and ore into pieces you can pick up.",
        use_: Use::Tool(12),
        stack: 1,
        model: &[
            bx([-0.02, -0.2, -0.018], [0.02, 0.16, 0.018], 0x8a5a32),
            bx([-0.2, 0.12, -0.022], [0.2, 0.17, 0.022], 0x5d6168),
            bx([0.2, 0.13, -0.015], [0.25, 0.15, 0.015], 0x9aa0a8),
            bx([-0.25, 0.13, -0.015], [-0.2, 0.15, 0.015], 0x9aa0a8),
        ],
    },
    ItemDef {
        name: "RPG",
        desc: "Rocket launcher. Hits anything it reaches, however far.",
        use_: Use::Tool(13),
        stack: 1,
        model: &[
            bx([-0.5, -0.045, -0.045], [0.42, 0.045, 0.045], 0x4b5a32),
            bx([0.42, -0.07, -0.07], [0.62, 0.07, 0.07], 0x5f6b3a),
            bx([-0.08, -0.16, -0.02], [-0.02, -0.045, 0.02], 0x2a2e33),
            bx([0.1, -0.14, -0.02], [0.16, -0.045, 0.02], 0x2a2e33),
        ],
    },
    ItemDef {
        name: "Field radio",
        desc: "Calls in barrages, meteors, floods, fires and junk drops where you aim.",
        use_: Use::Tool(14),
        stack: 1,
        model: &[
            bx([-0.06, -0.12, -0.035], [0.06, 0.1, 0.035], 0x4a5236),
            bx([-0.045, 0.03, 0.035], [0.045, 0.08, 0.04], 0x1c2024),
            bx([0.03, 0.1, -0.008], [0.042, 0.32, 0.008], 0x2a2e33),
            bx([-0.04, -0.08, 0.035], [0.04, -0.01, 0.042], 0x30363c),
        ],
    },
    ItemDef {
        name: "Gold key",
        desc: "Opens a lock stamped 1 (the museum's display chest).",
        use_: Use::Key(1),
        stack: 1,
        model: &[
            bx([-0.09, -0.035, -0.008], [-0.03, 0.035, 0.008], 0xd8b040),
            lit([-0.07, -0.014, 0.008], [-0.05, 0.014, 0.012], 0x3fc6ff, 0.9),
            bx([-0.03, -0.008, -0.006], [0.08, 0.008, 0.006], 0xd8b040),
            bx([0.04, -0.035, -0.006], [0.054, -0.008, 0.006], 0xd8b040),
            bx([0.064, -0.03, -0.006], [0.08, -0.008, 0.006], 0xd8b040),
        ],
    },
    ItemDef {
        name: "Mixed metal",
        desc: "Solidified melt of whatever metal the torch cut. Raw stock for metal work.",
        use_: Use::Stuff,
        stack: 999,
        model: &[bx([-0.05, -0.025, -0.04], [0.04, 0.02, 0.035], 0x77726b), bx([-0.02, 0.02, -0.02], [0.03, 0.04, 0.02], 0x8a8279), bx([0.02, -0.025, -0.05], [0.07, 0.005, 0.0], 0x6a655e)],
    },
    ItemDef {
        name: "Copper ore",
        desc: "Rock veined with copper. Melts to copper in a crucible on the forge. Click to put a piece down.",
        use_: Use::Stuff,
        stack: 999,
        model: &[bx([-0.05, -0.03, -0.04], [0.04, 0.02, 0.035], 0x5b5248), bx([-0.03, 0.02, -0.02], [0.02, 0.035, 0.02], 0x2fa37a), bx([0.01, -0.03, -0.05], [0.06, 0.0, 0.0], 0x3c8f6a)],
    },
    ItemDef {
        name: "Cutter",
        desc: "Cuts a slot as deep as its head reaches: grinder, plasma, diamond saw, water jet, wire saw.",
        use_: Use::Tool(crate::tools::CUTTER),
        stack: 1,
        model: &[
            bx([-0.16, -0.035, -0.035], [0.06, 0.035, 0.035], 0x2f6fb0),
            bx([-0.2, -0.02, -0.02], [-0.16, 0.02, 0.02], 0x222222),
            bx([0.06, -0.09, -0.012], [0.2, 0.05, 0.012], 0xb8bcc0),
            lit([0.13, -0.095, -0.006], [0.15, -0.085, 0.006], 0xffb050, 0.6),
        ],
    },
    ItemDef {
        name: "Blade launcher",
        desc: "Fires plasma slicers, throws discs and spears: each cuts as far as its power lasts.",
        use_: Use::Tool(crate::tools::SLICER),
        stack: 1,
        model: &[bx([-0.16, -0.04, -0.05], [0.14, 0.04, 0.05], 0x3a3f46), lit([0.14, -0.03, -0.04], [0.18, 0.03, 0.04], 0x60d0ff, 0.9), bx([-0.06, -0.12, -0.02], [-0.02, -0.04, 0.02], 0x222222)],
    },
    ItemDef {
        name: "Flamethrower",
        desc: "A jet of burning fuel that sticks and burns about seven seconds.",
        use_: Use::Tool(crate::tools::FLAMER),
        stack: 1,
        model: &[bx([-0.18, -0.05, -0.05], [0.1, 0.05, 0.05], 0x4a5a2a), bx([0.1, -0.015, -0.015], [0.32, 0.015, 0.015], 0x555555), lit([0.32, -0.02, -0.02], [0.34, 0.02, 0.02], 0xff8a20, 0.9), bx([-0.12, -0.15, -0.06], [0.0, -0.05, 0.06], 0x8a2a1a)],
    },
    ItemDef {
        name: "Remote charges",
        desc: "Plant many, then R sets them off in order: controlled demolition.",
        use_: Use::Tool(crate::tools::REMOTE),
        stack: 1,
        model: &[bx([-0.06, -0.09, -0.03], [0.06, 0.09, 0.03], 0x2a2e33), lit([-0.03, 0.03, 0.03], [0.03, 0.06, 0.04], 0xff2200, 1.0), bx([0.03, 0.09, -0.008], [0.045, 0.2, 0.008], 0x111111)],
    },
];

/// The material a carried stack is made of (the material that collects into it), to put pieces of it back down.
pub fn item_material(it: u16) -> Option<u8> {
    (1..crate::material::MATERIALS.len() as u8).find(|&m| crate::material::material(m).collect == it)
}

#[inline]
pub fn item_def(i: u16) -> &'static ItemDef {
    &ITEMS[i as usize]
}

// ---------------- inventory ----------------

/// Quick bar slots (keys 1-9, 0) and backpack slots.
pub const BAR: usize = 10;
pub const BAG: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stack {
    pub item: u16,
    pub n: u16,
}

/// Slots 0..BAR are the quick bar, BAR..BAR+BAG the backpack. `sel` is the selected quick-bar slot.
#[derive(Clone, Debug)]
pub struct Inventory {
    pub slots: [Option<Stack>; BAR + BAG],
    pub sel: usize,
}

impl Default for Inventory {
    fn default() -> Self {
        Inventory { slots: [None; BAR + BAG], sel: 0 }
    }
}

impl Inventory {
    /// Put an item away: onto a matching stack, else the first free quick-bar slot, else the backpack.
    /// Returns the slot, or None when full.
    pub fn add(&mut self, item: u16) -> Option<usize> {
        let cap = item_def(item).stack;
        for (k, s) in self.slots.iter_mut().enumerate() {
            if let Some(s) = s {
                if s.item == item && s.n < cap {
                    s.n += 1;
                    return Some(k);
                }
            }
        }
        let k = self.slots.iter().position(|s| s.is_none())?;
        self.slots[k] = Some(Stack { item, n: 1 });
        Some(k)
    }
    pub fn find(&self, item: u16) -> Option<usize> {
        self.slots.iter().position(|s| s.is_some_and(|s| s.item == item))
    }
    /// How many of `item` are carried.
    pub fn count(&self, item: u16) -> u32 {
        self.slots.iter().flatten().filter(|s| s.item == item).map(|s| s.n as u32).sum()
    }
    pub fn has(&self, item: u16) -> bool {
        self.find(item).is_some()
    }
    /// A carried key that opens lock `lock`.
    pub fn key_for(&self, lock: u32) -> Option<u16> {
        self.slots.iter().flatten().map(|s| s.item).find(|&i| item_def(i).use_ == Use::Key(lock))
    }
    /// Move slot `a` onto slot `b` (merging stacks of the same item, else swapping).
    pub fn swap(&mut self, a: usize, b: usize) {
        if a == b || a >= self.slots.len() || b >= self.slots.len() {
            return;
        }
        if let (Some(x), Some(y)) = (self.slots[a], self.slots[b]) {
            if x.item == y.item {
                let cap = item_def(x.item).stack;
                let moved = x.n.min(cap - y.n);
                self.slots[b] = Some(Stack { item: y.item, n: y.n + moved });
                self.slots[a] = if x.n > moved { Some(Stack { item: x.item, n: x.n - moved }) } else { None };
                return;
            }
        }
        self.slots.swap(a, b);
    }
    pub fn selected(&self) -> Option<Stack> {
        self.slots[self.sel]
    }
    /// Take up to `n` from the selected slot; returns how many were taken.
    pub fn take_selected(&mut self, n: u16) -> u16 {
        let Some(s) = self.slots[self.sel] else { return 0 };
        let k = s.n.min(n);
        self.slots[self.sel] = if s.n > k { Some(Stack { item: s.item, n: s.n - k }) } else { None };
        k
    }
}

// ---------------- items in the world ----------------

/// An item lying in the world: picked up with E.
#[derive(Clone, Debug)]
pub struct WorldItem {
    pub item: u16,
    pub p: V3,
    pub yaw: f32,
}

/// Reach (m) for picking items up and working hinges.
pub const REACH: f32 = 2.6;
const ITEM_R: f32 = 0.13;
/// How wide a hand is (m): openings narrower than this cannot be reached through.
const HAND: f32 = 0.12;

// ---------------- hinged parts ----------------

/// One voxel of a hinged part: offset of its min corner from the pivot (closed pose) and its voxel data.
#[derive(Clone, Copy, Debug)]
pub struct HCell {
    pub o: [i32; 3],
    pub m: u8,
    pub s: u8,
    pub c: u8,
    pub b: u8,
}

/// A door, lid or hatch: voxels that turn a quarter turn about a hinge line. The line runs through grid point
/// `pivot` (cell-corner coordinates) along `axis` (0 x, 1 y, 2 z); opening turns `turn` quarter turns (+1/-1,
/// right-hand rule). `lock` 0 = no lock, else a key item with `Use::Key(lock)` opens it.
#[derive(Clone, Debug)]
pub struct Hinge {
    pub name: &'static str,
    pub pivot: [i32; 3],
    pub axis: usize,
    pub turn: i32,
    pub cells: Vec<HCell>,
    pub open: bool,
    pub locked: bool,
    pub lock: u32,
    /// Swing progress 0..1 while moving (towards `open`), and how long a swing takes.
    pub t: f32,
    pub moving: bool,
    pub secs: f32,
    /// Bumped whenever `cells` changes (the renderer remeshes the swinging part).
    pub rev: u32,
    /// World cells the part occupies now (empty while it swings).
    pub live: HashSet<(i32, i32, i32)>,
}

/// Rotate a cell's min-corner offset by `q` quarter turns about `axis` (through the pivot).
pub fn rot_cell(o: [i32; 3], axis: usize, q: i32) -> [i32; 3] {
    // centres in doubled coordinates rotate exactly
    let mut c = [2 * o[0] + 1, 2 * o[1] + 1, 2 * o[2] + 1];
    let (a, b) = match axis {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    for _ in 0..q.rem_euclid(4) {
        let (ca, cb) = (c[a], c[b]);
        c[a] = -cb;
        c[b] = ca;
    }
    [(c[0] - 1) / 2, (c[1] - 1) / 2, (c[2] - 1) / 2]
}

impl Hinge {
    /// Capture the voxels in `[lo, hi)` (cells) as a hinged part. They stay in the world.
    pub fn capture(w: &World, name: &'static str, lo: [i32; 3], hi: [i32; 3], pivot: [i32; 3], axis: usize, turn: i32, lock: u32) -> Hinge {
        let mut cells = Vec::new();
        let mut live = HashSet::new();
        for y in lo[1]..hi[1] {
            for z in lo[2]..hi[2] {
                for x in lo[0]..hi[0] {
                    let i = idx(x, y, z);
                    if w.mat[i] == 0 {
                        continue;
                    }
                    cells.push(HCell { o: [x - pivot[0], y - pivot[1], z - pivot[2]], m: w.mat[i], s: w.shade[i], c: w.crack[i], b: w.burn[i] });
                    live.insert((x, y, z));
                }
            }
        }
        Hinge { name, pivot, axis, turn, cells, open: false, locked: lock != 0, lock, t: 0.0, moving: false, secs: 0.55, rev: 1, live }
    }
    /// World cell of `c` in the closed (`open` false) or open pose.
    pub fn at(&self, c: &HCell, open: bool) -> (i32, i32, i32) {
        let o = if open { rot_cell(c.o, self.axis, self.turn) } else { c.o };
        (self.pivot[0] + o[0], self.pivot[1] + o[1], self.pivot[2] + o[2])
    }
    /// Current swing angle (radians) about the hinge axis.
    pub fn angle(&self) -> f32 {
        let k = if self.moving {
            let e = self.t * self.t * (3.0 - 2.0 * self.t);
            if self.open {
                e
            } else {
                1.0 - e
            }
        } else if self.open {
            1.0
        } else {
            0.0
        };
        k * self.turn as f32 * std::f32::consts::FRAC_PI_2
    }
    /// Pivot in world metres.
    pub fn pivot_m(&self) -> V3 {
        v3(self.pivot[0] as f32 * VS, self.pivot[1] as f32 * VS, self.pivot[2] as f32 * VS)
    }
}

impl Game {
    /// Index of the hinged part occupying a world cell.
    pub fn hinge_at(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        self.hinges.iter().position(|h| h.live.contains(&(x, y, z)))
    }

    /// Nearest world item along a ray (index, distance).
    /// The nearest item under a ray that a hand can actually reach (see `hand_clear`).
    pub fn item_on_ray(&self, o: V3, d: V3, max: f32) -> Option<(usize, f32)> {
        let mut best: Option<(usize, f32)> = None;
        for (k, it) in self.items.iter().enumerate() {
            let oc = it.p - o;
            let t = oc.dot(d);
            if t < 0.0 || t > max {
                continue;
            }
            if (oc - d * t).len_sq() < ITEM_R * ITEM_R && best.map_or(true, |b| t < b.1) && self.hand_clear(o, it.p) {
                best = Some((k, t));
            }
        }
        best
    }

    /// Whether a hand (`HAND` wide) fits from `o` to `p`: rays from around the eye must all arrive. A gap you can
    /// see through, such as between bars, is not one you can reach through.
    pub fn hand_clear(&self, o: V3, p: V3) -> bool {
        let d = (p - o).norm();
        let side = d.cross(v3(0.0, 1.0, 0.0)).norm();
        let up = side.cross(d);
        let dist = (p - o).len();
        [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)].iter().all(|&(a, b)| {
            let s = o + side * (a * HAND * 0.5) + up * (b * HAND * 0.5);
            let q = p + side * (a * HAND * 0.25) + up * (b * HAND * 0.25);
            let l = (q - s).len();
            self.raycast(s, (q - s).norm(), l, None).map_or(true, |h| h.t > l - 0.06)
        }) && dist > 0.0
    }

    /// E: pick up the item under the crosshair, else work the hinged part, else grab loot.
    pub fn interact(&mut self) {
        // getting into or out of a vehicle first
        if self.enter_or_exit_vehicle() {
            return;
        }
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let wall = self.raycast(cp, cd, REACH, None).map_or(REACH, |h| h.t);
        if let Some((k, _)) = self.item_on_ray(cp, cd, wall) {
            let it = self.items[k].item;
            match self.inv.add(it) {
                Some(slot) => {
                    self.items.swap_remove(k);
                    self.fx.grab();
                    self.fx.coin(0.0);
                    let where_ = if slot < BAR { format!("quick bar {}", (slot + 1) % 10) } else { "backpack".into() };
                    self.pops.push(Pop { text: format!("+ {}", item_def(it).name), t: 0.0 });
                    self.set_hint(format!("{} → {where_}", item_def(it).name), HintKind::Good);
                    self.refresh_hand();
                }
                None => {
                    self.set_hint("Inventory full", HintKind::Bad);
                    self.fx.deny();
                }
            }
            return;
        }
        if let Some(h) = self.raycast(cp, cd, REACH, None) {
            if h.body.is_none() {
                if let Some(k) = self.hinge_at(h.x, h.y, h.z) {
                    self.use_hinge(k);
                    return;
                }
            }
            if self.collect_at(&h) {
                return;
            }
        }
        self.grab_loot();
    }

    /// Unlock (with a carried key) and open or close hinged part `k`.
    pub fn use_hinge(&mut self, k: usize) {
        if self.hinges[k].moving {
            return;
        }
        let name = self.hinges[k].name;
        if self.hinges[k].locked {
            match self.inv.key_for(self.hinges[k].lock) {
                Some(key) => {
                    self.hinges[k].locked = false;
                    self.set_hint(format!("{name} unlocked with the {}", item_def(key).name), HintKind::Good);
                    self.fx.tone(900.0, 1400.0, 0.08, 0.08, crate::fx::Wave::Square);
                }
                None => {
                    self.set_hint(format!("{name} is locked"), HintKind::Bad);
                    self.fx.deny();
                    return;
                }
            }
        }
        let target = !self.hinges[k].open;
        // lift the part out of the world (dropping voxels that were destroyed or replaced since)
        let mut cells = std::mem::take(&mut self.hinges[k].cells);
        let open_now = self.hinges[k].open;
        cells.retain_mut(|c| {
            let (x, y, z) = self.hinges[k].at(c, open_now);
            if !in_bounds(x, y, z) {
                return false;
            }
            let i = idx(x, y, z);
            if self.world.mat[i] != c.m {
                return false;
            }
            c.s = self.world.shade[i];
            c.c = self.world.crack[i];
            c.b = self.world.burn[i];
            true
        });
        if cells.is_empty() {
            self.hinges[k].live.clear();
            self.set_hint(format!("Nothing is left of the {}", name.to_lowercase()), HintKind::Bad);
            return;
        }
        // the far pose must be empty (apart from the part itself) and clear of the player
        let own: HashSet<(i32, i32, i32)> = cells.iter().map(|c| self.hinges[k].at(c, open_now)).collect();
        let blocked = cells.iter().any(|c| {
            let (x, y, z) = self.hinges[k].at(c, target);
            !in_bounds(x, y, z) || (self.world.mat[idx(x, y, z)] != 0 && !own.contains(&(x, y, z))) || self.player_in_cell(x, y, z)
        });
        if blocked {
            self.hinges[k].cells = cells;
            self.set_hint("Something is in the way", HintKind::Bad);
            self.fx.deny();
            return;
        }
        for &(x, y, z) in &own {
            self.world.clear_cell(idx(x, y, z));
        }
        let h = &mut self.hinges[k];
        h.cells = cells;
        h.live.clear();
        h.open = target;
        h.moving = true;
        h.t = 0.0;
        h.rev += 1;
        let p = h.pivot_m();
        self.fx.mat_sound_at(h.cells[0].m, 0.5, 0.0);
        let _ = p;
    }

    fn player_in_cell(&self, x: i32, y: i32, z: i32) -> bool {
        let p = self.pl.p;
        let (lo, hi) = (v3(x as f32 * VS, y as f32 * VS, z as f32 * VS), v3((x + 1) as f32 * VS, (y + 1) as f32 * VS, (z + 1) as f32 * VS));
        let pw = crate::player::PW + 0.02;
        hi.x > p.x - pw && lo.x < p.x + pw && hi.z > p.z - pw && lo.z < p.z + pw && hi.y > p.y && lo.y < p.y + self.pl.h
    }

    /// Advance swinging parts; a finished swing writes the voxels back into the world in the new pose.
    pub(crate) fn update_hinges(&mut self, dt: f32) {
        for k in 0..self.hinges.len() {
            if !self.hinges[k].moving {
                continue;
            }
            let h = &mut self.hinges[k];
            h.t += dt / h.secs;
            if h.t < 1.0 {
                continue;
            }
            h.t = 1.0;
            h.moving = false;
            let open = h.open;
            let placed: Vec<((i32, i32, i32), HCell)> = h.cells.iter().map(|c| (h.at(c, open), *c)).collect();
            h.live = placed.iter().map(|(p, _)| *p).collect();
            for ((x, y, z), c) in placed {
                let i = idx(x, y, z);
                self.world.mat[i] = c.m;
                self.world.shade[i] = c.s;
                self.world.crack[i] = c.c;
                self.world.burn[i] = c.b;
                self.world.owner[i] = 0;
                self.world.mark_dirty(x, y, z);
                self.world.mark_stab(x, y, z);
            }
            self.fx.mat_sound_at(self.hinges[k].cells[0].m, 0.35, 0.0);
        }
    }

    /// Select quick-bar slot `k`: wield the tool in it, or hold the item (no tool) when it is not one.
    pub fn select_slot(&mut self, k: usize) {
        if k >= BAR {
            return;
        }
        if k != self.inv.sel {
            self.inv.sel = k;
            self.fx.tone(500.0, 700.0, 0.05, 0.04, crate::fx::Wave::Triangle);
        }
        self.refresh_hand();
    }

    /// Re-read what the selected slot holds (after selecting, picking up or moving items).
    pub fn refresh_hand(&mut self) {
        let tool = self.inv.selected().and_then(|s| match item_def(s.item).use_ {
            Use::Tool(t) => Some(t),
            _ => None,
        });
        match tool.filter(|_| !self.holstered) {
            Some(t) => {
                if t != self.cur || !self.armed {
                    self.cur = t;
                    self.swing = None;
                    self.recoil = 0.0;
                    self.pose[1] -= 0.25;
                }
                self.armed = true;
            }
            None => {
                self.armed = false;
                self.firing = false;
                self.swing = None;
            }
        }
        for (t, o) in self.owned.iter_mut().enumerate() {
            *o = self.inv.has(tool_item(t));
        }
    }

    /// Move an inventory slot onto another (drag and drop).
    pub fn inv_move(&mut self, a: usize, b: usize) {
        self.inv.swap(a, b);
        self.refresh_hand();
    }

    pub fn toggle_inventory(&mut self) {
        if self.inv_open {
            self.inv_open = false;
            self.playing = true;
        } else if self.playing {
            self.inv_open = true;
            self.playing = false;
            self.firing = false;
            self.keys.clear();
            self.release();
        }
    }

    /// Crosshair text for items and hinged parts (None = not one of those).
    pub(crate) fn interact_text(&self) -> Option<String> {
        let (cp, cd) = (self.cam_pos, self.cam_dir);
        let hit = self.raycast(cp, cd, 4.0, None);
        let wall = hit.as_ref().map_or(4.0, |h| h.t);
        if let Some((k, t)) = self.item_on_ray(cp, cd, wall) {
            let d = item_def(self.items[k].item);
            return Some(if t <= REACH { format!("{} — press E to pick up", d.name) } else { d.name.to_string() });
        }
        let h = hit?;
        if h.body.is_some() {
            return None;
        }
        let k = self.hinge_at(h.x, h.y, h.z)?;
        let hg = &self.hinges[k];
        let near = h.t <= REACH;
        Some(if hg.locked {
            match self.inv.key_for(hg.lock) {
                Some(key) if near => format!("{} · locked — E to unlock with the {}", hg.name, item_def(key).name),
                Some(_) => format!("{} · locked (you have the key)", hg.name),
                None => format!("{} · locked — find its key, or break in", hg.name),
            }
        } else if near {
            format!("{} · E to {}", hg.name, if hg.open { "close" } else { "open" })
        } else {
            hg.name.to_string()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quarter_turns_are_exact_and_invert() {
        for axis in 0..3 {
            for o in [[0, 0, 0], [3, -2, 5], [-1, 4, -7]] {
                let r = rot_cell(o, axis, 1);
                assert_eq!(rot_cell(r, axis, -1), o);
                assert_eq!(rot_cell(o, axis, 4), o);
                assert_eq!(o[axis], r[axis]);
            }
        }
        // a door one cell thick, 4 wide along +x from a hinge on y, opened +90°, lies along -z
        let cells: Vec<[i32; 3]> = (0..4).map(|x| rot_cell([x, 0, 0], 1, 1)).collect();
        assert!(cells.iter().all(|c| c[0] == 0 && c[2] < 0));
    }
    #[test]
    fn inventory_fills_bar_first_and_swaps() {
        let mut inv = Inventory::default();
        assert_eq!(inv.add(item::CROWBAR), Some(0));
        assert_eq!(inv.add(item::GOLD_KEY), Some(1));
        inv.swap(1, BAR + 3);
        assert_eq!(inv.slots[BAR + 3].map(|s| s.item), Some(item::GOLD_KEY));
        assert_eq!(inv.key_for(1), Some(item::GOLD_KEY));
        assert_eq!(inv.key_for(2), None);
    }
}
