//! Material table. Every voxel stores one `u8` material id that indexes [`MATERIALS`].
//! Values are ported 1:1 from the Vault Toy prototype (`prototype/vault-toy.html`, `MAT`).

/// Material ids (the `u8` stored per voxel).
pub mod id {
    pub const AIR: u8 = 0;
    pub const BEDROCK: u8 = 1;
    pub const GLASS: u8 = 2;
    pub const WOOD: u8 = 3;
    pub const DRYWALL: u8 = 4;
    pub const BRICK: u8 = 5;
    pub const THIN_SHEET: u8 = 6;
    pub const CONCRETE: u8 = 7;
    pub const REINFORCED: u8 = 8;
    pub const REBAR: u8 = 9;
    pub const VAULT_STEEL: u8 = 10;
    pub const CASH: u8 = 11;
    pub const JEWELS: u8 = 12;
    pub const GOLD: u8 = 13;
    pub const WIRE_MESH: u8 = 14;
    pub const STEEL_PLATE: u8 = 15;
    pub const ARMOR: u8 = 16;
}

/// Material class bit flags.
pub mod class {
    pub const SOFT: u8 = 1;
    pub const MASONRY: u8 = 2;
    pub const METAL: u8 = 4;
    pub const LOOT: u8 = 8;
    pub const FIXED: u8 = 16;
}

/// Extra properties of metals that behave as deformable sheets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetProps {
    /// Stiffness: the fraction of a tool's dent depth this metal takes.
    pub k: f32,
    /// Stretch limit in cells: a column whose dent would pass this rips (explosions only).
    pub tear: f32,
    /// Bullet penetration needed to hole it in one hit.
    pub pierce: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub name: &'static str,
    /// Hardness tier (99 = unbreakable by tools: bedrock, loot).
    pub tier: u8,
    pub class: u8,
    /// Max support span in cells (see `stability`).
    pub span: u8,
    /// Base colour, sRGB hex.
    pub color: u32,
    pub glass: bool,
    /// Heat needed to melt one voxel (0 = never melts).
    pub melt: f32,
    pub sheet: Option<SheetProps>,
    /// Fatigue units a sheet column absorbs before it splits.
    pub tough: f32,
    /// Loot value per voxel in dollars.
    pub value: f32,
    /// Player-facing hint about what breaks it.
    pub how: &'static str,
}

const fn m(name: &'static str, tier: u8, class: u8, span: u8, color: u32, melt: f32, how: &'static str) -> Material {
    Material { name, tier, class, span, color, glass: false, melt, sheet: None, tough: 0.0, value: 0.0, how }
}
const fn sheet(mut mt: Material, k: f32, tear: f32, pierce: u8, tough: f32) -> Material {
    mt.sheet = Some(SheetProps { k, tear, pierce });
    mt.tough = tough;
    mt
}
const fn loot(name: &'static str, color: u32, value: f32) -> Material {
    let mut mt = m(name, 99, class::LOOT, 48, color, 0.0, "Press E to grab it");
    mt.value = value;
    mt
}

use class::*;
pub static MATERIALS: [Material; 17] = [
    m("Air", 0, 0, 0, 0x000000, 0.0, ""),
    m("Bedrock", 99, FIXED, 0, 0x3b4047, 0.0, "Indestructible"),
    {
        let mut g = m("Glass", 1, SOFT, 4, 0xa8dcef, 5.0, "Crowbar or a bullet shatters it");
        g.glass = true;
        g
    },
    m("Wood", 1, SOFT, 16, 0xa8743f, 2.5, "Crowbar · bullets go through · torch burns it"),
    m("Drywall", 1, SOFT, 6, 0xe4ddd0, 2.5, "Crowbar · bullets go through"),
    m("Brick", 2, MASONRY, 8, 0xa4473a, 10.0, "Sledgehammer"),
    sheet(m("Thin sheet", 3, METAL, 40, 0x9aa4ad, 4.0, "Dents deep · bullets punch holes · splits after heavy hammering · torch cuts it"), 1.0, 7.0, 2, 1.0),
    m("Concrete", 3, MASONRY, 20, 0x9c9b95, 13.0, "Pipe bomb"),
    m("Reinforced concrete", 4, MASONRY, 40, 0x74777b, 17.0, "Breaching charge, then torch the rebar"),
    {
        let mut r = m("Rebar", 4, METAL, 44, 0x8a4f2a, 7.0, "Torch");
        r.tough = 5.0;
        r
    },
    sheet(m("Vault steel", 5, METAL, 40, 0x3f596c, 30.0, "Thermal lance only — slow"), 0.08, 99.0, 9, 60.0),
    loot("Cash", 0x4f9a4a, 3.0 / 8.0),
    loot("Jewels", 0xc35ad8, 10.0 / 8.0),
    loot("Gold", 0xf0bd2c, 25.0 / 8.0),
    sheet(m("Wire mesh", 3, METAL, 40, 0xa9b2b8, 3.0, "Bends easily · bullets cut wires · hammering breaks it · bombs tear it · torch"), 1.25, 6.0, 1, 0.5),
    sheet(m("Steel plate", 4, METAL, 48, 0x6c7a86, 9.0, "Dents · AP rounds punch it · charges rip it · torch melts it"), 0.45, 4.2, 3, 3.0),
    sheet(m("Armor plate", 5, METAL, 40, 0x4a5560, 18.0, "AP rounds dent it — keep hitting one spot to break through · charge rips a small hole · lance"), 0.25, 2.9, 5, 7.0),
];

/// Largest span of any material; bounds how far a structural change can reach.
pub const MAX_SPAN: u8 = 48;

#[inline]
pub fn material(id: u8) -> &'static Material {
    &MATERIALS[id as usize]
}
#[inline]
pub fn is_metal(id: u8) -> bool {
    id != 0 && MATERIALS[id as usize].class & METAL != 0
}
#[inline]
pub fn is_loot(id: u8) -> bool {
    MATERIALS[id as usize].class & LOOT != 0
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
/// Hex sRGB colour to linear RGB (renderers draw into an sRGB target).
pub fn hex_linear(hex: u32) -> [f32; 3] {
    let f = |s: u32| srgb_to_linear(((hex >> s) & 255) as f32 / 255.0);
    [f(16), f(8), f(0)]
}

/// Voxel colour (sRGB, 0..1) from material, per-voxel shade, crack level (0-3) and burn (0-15).
/// Same formula as the prototype's `colorOf`: brick mortar, per-voxel tone, crack speckle, soot.
pub fn color_of(mat: u8, shade: u8, crack: u8, burn: u8) -> [f32; 3] {
    let s = shade as f32;
    let mut c = if mat == id::BRICK && shade < 40 {
        [0xc8 as f32 / 255.0, 0xbf as f32 / 255.0, 0xae as f32 / 255.0]
    } else {
        let h = MATERIALS[mat as usize].color;
        let k = 0.8 + s / 255.0 * 0.32;
        [((h >> 16) & 255) as f32 / 255.0 * k, ((h >> 8) & 255) as f32 / 255.0 * k, (h & 255) as f32 / 255.0 * k]
    };
    if crack > 0 {
        let cr = crack as u32;
        let sel = ((shade as u32 * 13 + cr * 7) % 6) < cr * 2;
        let k = if sel { 0.6 - cr as f32 * 0.06 } else { 1.0 - cr as f32 * 0.05 };
        c = [c[0] * k, c[1] * k, c[2] * k];
    }
    if burn > 0 {
        let t = (burn as f32 / 15.0).min(0.88);
        let soot = [0x1d as f32 / 255.0, 0x17 as f32 / 255.0, 0x13 as f32 / 255.0];
        c = [c[0] + (soot[0] - c[0]) * t, c[1] + (soot[1] - c[1]) * t, c[2] + (soot[2] - c[2]) * t];
    }
    c
}
