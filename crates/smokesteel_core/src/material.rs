//! Material table. Every voxel stores one `u8` material id that indexes [`MATERIALS`]. A row is everything the
//! game knows about a material: how it breaks (tier, class, span, melt, sheet), how it varies voxel to voxel
//! (`Pattern`) and how light treats it (`Surface`, uploaded to the renderer as a table). Rows 1-16 are the
//! prototype's values; behaviour comes only from these numbers, never from checks on a material's id.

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
    pub const MARBLE: u8 = 17;
    pub const PLASTER: u8 = 18;
    pub const DARK_WOOD: u8 = 19;
    pub const BRASS: u8 = 20;
    pub const LAMP: u8 = 21;
    pub const STONE: u8 = 22;
    pub const TILE: u8 = 23;
    pub const COPPER: u8 = 24;
    pub const STEEL_BARS: u8 = 25;
    pub const VELVET: u8 = 26;
    pub const WIRED_GLASS: u8 = 27;
    pub const SAND: u8 = 28;
    pub const MIXED_METAL: u8 = 29;
    pub const BASALT: u8 = 30;
    pub const RUBBER: u8 = 31;
    pub const TOMATO: u8 = 32;
    pub const CABBAGE: u8 = 33;
    pub const POTATO: u8 = 34;
    pub const CARROT: u8 = 35;
    pub const MELON: u8 = 36;
    pub const RADIOACTIVE_WASTE: u8 = 37;
    pub const SLAG: u8 = 38;
    pub const ICE: u8 = 39;
    pub const SNOW: u8 = 40;
}

/// Material class bit flags.
pub mod class {
    pub const SOFT: u8 = 1;
    pub const MASONRY: u8 = 2;
    pub const METAL: u8 = 4;
    pub const LOOT: u8 = 8;
    pub const FIXED: u8 = 16;
    /// Loose grains (sand): a voxel with nothing under it falls, and slides off a heap steeper than 45 degrees.
    /// Never part of a rigid piece: the structural solver leaves grains to the falling rule.
    pub const GRAIN: u8 = 32;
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

/// How a material varies from voxel to voxel (the per-voxel `shade`, 0..255; under 40 = mortar/grout when the
/// pattern has one). Every pattern is a generator with numbers, so new looks are new rows, not new code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pattern {
    /// `base + random * var`.
    Noise { base: u8, var: u8 },
    /// Running-bond courses `h` cells tall, units `len` long, offset half a unit per course, mortar lines between.
    Courses { h: i32, len: i32, mortar: u32 },
    /// Boards `h` cells tall and `len` long, each its own tone.
    Planks { h: i32, len: i32 },
    /// Flat panels with a dark seam every `grid` cells (vault steel).
    Panels { grid: i32 },
    /// Blotches `1 << shift` cells across (metal mottling).
    Mottle { shift: i32 },
    /// Cut blocks or tiles `size` cells across with grout lines.
    Blocks { size: i32, grout: u32 },
    /// Dark gas pores about `size` cells apart in a glassy body (slag, pumice).
    Pores { size: i32 },
}

/// Surface: how light treats it. Read by the renderer per pixel (the material row is uploaded as a table).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    /// 0 mirror .. 1 chalk.
    pub rough: f32,
    /// 0 dielectric .. 1 metal (metals tint their reflections with their colour and have no diffuse).
    pub metal: f32,
    /// Light given off, as a multiple of its colour (0 = none). Emissive voxels light the room through GI and
    /// clusters of them become point lights.
    pub emit: f32,
    /// Sub-voxel speckle strength (0 = smooth) and texels per voxel.
    pub grain: f32,
    pub grain_res: f32,
    /// Veins (marble, wood figure): colour, strength (0 = none) and frequency per metre.
    pub vein: u32,
    pub vein_k: f32,
    pub vein_f: f32,
}

const fn surf(rough: f32, metal: f32) -> Surface {
    Surface { rough, metal, emit: 0.0, grain: 0.05, grain_res: 4.0, vein: 0, vein_k: 0.0, vein_f: 0.0 }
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
    /// Catches fire under a torch (heats up, chars, pours soot) instead of only melting.
    pub burns: bool,
    pub sheet: Option<SheetProps>,
    /// Fatigue units a sheet column absorbs before it splits.
    pub tough: f32,
    /// Loot value per voxel in dollars.
    pub value: f32,
    pub pattern: Pattern,
    pub surf: Surface,
    /// Player-facing hint about what breaks it.
    pub how: &'static str,
    /// Restitution of loose pieces made of it (0 dead .. 0.9 rubber ball).
    pub bounce: f32,
    /// The player walks through it (small solidified lumps: no tripping on drips).
    pub pass: bool,
    /// Can be picked up with E into the inventory as this item id (0 = no).
    pub collect: u16,
    /// Heat at which it catches fire (0 = never) and seconds one burning voxel lasts. A burning voxel chars, heats
    /// its neighbours (most above it), lights what is near, and is gone when its fuel is spent.
    pub ignite: f32,
    pub fuel: f32,
    /// What it turns into at its `melt` heat.
    pub phase: Phase,
    /// Loose grains keep their mass when knocked out: a voxel broken off becomes a particle of this fluid kind
    /// (+1; 0 = it just breaks), which lands and settles back into voxels.
    pub loose: u8,
    /// Fragment size in cells when a piece of it breaks off (0 = comes away whole: metal, wood, wired glass). A
    /// falling piece is cut into irregular chunks about this big, so a wall crumbles instead of dropping as a panel.
    pub frag: u8,
    /// Cold it gives the fluid touching it while it is freshly formed (/s; ice that just froze keeps freezing the
    /// water around it, so a pool freezes through from where it started).
    pub chill: f32,
}

/// What heat turns a material into once it reaches its `melt` heat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Decomposes / vaporises (smoke, nothing left).
    Gone,
    /// Runs off as particles of this fluid kind (metal → molten metal, glass → molten glass, rock → lava).
    Fluid(u8),
    /// Turns into this material in place (sand fuses into glass).
    Solid(u8),
}

const fn m(name: &'static str, tier: u8, class: u8, span: u8, color: u32, melt: f32, how: &'static str) -> Material {
    Material {
        name,
        tier,
        class,
        span,
        color,
        glass: false,
        melt,
        burns: false,
        sheet: None,
        tough: 0.0,
        value: 0.0,
        pattern: Pattern::Noise { base: 80, var: 110 },
        surf: surf(0.85, 0.0),
        how,
        bounce: 0.2,
        pass: false,
        collect: 0,
        ignite: 0.0,
        fuel: 0.0,
        // metals run off as molten metal; anything else decomposes unless its row says otherwise
        // masonry and mineral boards melt into slag; anything else decomposes unless its row says otherwise
        phase: if class & METAL != 0 {
            Phase::Fluid(crate::fluids::fluid::MOLTEN)
        } else if class & MASONRY != 0 {
            Phase::Fluid(crate::fluids::fluid::SLAG)
        } else {
            Phase::Gone
        },
        loose: 0,
        frag: if class & MASONRY != 0 { 6 } else { 0 },
        chill: 0.0,
    }
}
/// Set the fragment size (see `Material::frag`).
const fn frag(mut mt: Material, n: u8) -> Material {
    mt.frag = n;
    mt
}
const fn sheet(mut mt: Material, k: f32, tear: f32, pierce: u8, tough: f32) -> Material {
    mt.sheet = Some(SheetProps { k, tear, pierce });
    mt.tough = tough;
    mt
}
const fn loot(name: &'static str, color: u32, value: f32) -> Material {
    let mut mt = m(name, 99, class::LOOT, 48, color, 0.0, "Press E to grab it");
    mt.value = value;
    mt.pattern = Pattern::Noise { base: 110, var: 130 };
    mt
}
/// Set the surface: roughness, metalness, grain.
const fn sf(mut mt: Material, rough: f32, metal: f32, grain: f32) -> Material {
    mt.surf.rough = rough;
    mt.surf.metal = metal;
    mt.surf.grain = grain;
    mt
}
const fn pat(mut mt: Material, p: Pattern) -> Material {
    mt.pattern = p;
    mt
}
const fn veins(mut mt: Material, col: u32, k: f32, f: f32) -> Material {
    mt.surf.vein = col;
    mt.surf.vein_k = k;
    mt.surf.vein_f = f;
    mt
}
const fn glow(mut mt: Material, e: f32) -> Material {
    mt.surf.emit = e;
    mt
}
/// Flammable: catches fire at `ignite` heat and burns for `fuel` seconds per voxel.
const fn burns(mut mt: Material) -> Material {
    mt.burns = true;
    mt.ignite = 1.2;
    mt.fuel = 7.0;
    mt
}
const fn fire(mut mt: Material, ignite: f32, fuel: f32) -> Material {
    mt.burns = true;
    mt.ignite = ignite;
    mt.fuel = fuel;
    mt
}
const fn phase(mut mt: Material, p: Phase) -> Material {
    mt.phase = p;
    mt
}
const fn bouncy(mut mt: Material, e: f32) -> Material {
    mt.bounce = e;
    mt
}
/// Produce: soft, squashy, a little bouncy, smashed by any blow; full of water, so slow to catch and quick to go out.
const fn veg(name: &'static str, color: u32, e: f32) -> Material {
    fire(bouncy(sf(m(name, 1, SOFT, 6, color, 3.0, "Anything squashes it · fire roasts it"), 0.55, 0.0, 0.1), e), 1.8, 3.0)
}
const MOLTEN_GLASS: Phase = Phase::Fluid(crate::fluids::fluid::MOLTEN_GLASS);
const LAVA: Phase = Phase::Fluid(crate::fluids::fluid::LAVA);
const METAL_MOTTLE: Pattern = Pattern::Mottle { shift: 2 };

use class::*;
pub static MATERIALS: [Material; 41] = [
    sf(m("Air", 0, 0, 0, 0x000000, 0.0, ""), 0.85, 0.0, 0.0),
    sf(m("Bedrock", 99, FIXED, 0, 0x3b4047, 0.0, "Indestructible"), 0.9, 0.0, 0.08),
    {
        let mut g = phase(sf(m("Glass", 1, SOFT, 4, 0xa8dcef, 5.0, "Crowbar or a bullet shatters it · torch melts it"), 0.05, 0.0, 0.0), MOLTEN_GLASS);
        g.glass = true;
        g.pattern = Pattern::Noise { base: 200, var: 0 };
        g
    },
    burns(veins(pat(sf(m("Wood", 1, SOFT, 16, 0xa8743f, 2.5, "Crowbar · bullets go through · torch burns it"), 0.75, 0.0, 0.1), Pattern::Planks { h: 3, len: 18 }), 0x7a5028, 0.35, 9.0)),
    frag(sf(m("Drywall", 1, SOFT, 6, 0xe4ddd0, 2.5, "Crowbar · bullets go through"), 0.95, 0.0, 0.05), 5),
    frag(pat(sf(m("Brick", 2, MASONRY, 8, 0xa4473a, 10.0, "Sledgehammer"), 0.85, 0.0, 0.16), Pattern::Courses { h: 3, len: 6, mortar: 0xc8bfae }), 5),
    pat(sf(sheet(m("Thin sheet", 3, METAL, 40, 0x9aa4ad, 4.0, "Dents deep · bullets punch holes · splits after heavy hammering · torch cuts it"), 1.0, 7.0, 2, 1.0), 0.3, 0.9, 0.05), METAL_MOTTLE),
    frag(sf(m("Concrete", 3, MASONRY, 20, 0x9c9b95, 13.0, "Pipe bomb"), 0.9, 0.0, 0.2), 7),
    frag(sf(m("Reinforced concrete", 4, MASONRY, 40, 0x74777b, 17.0, "Breaching charge, then torch the rebar"), 0.9, 0.0, 0.2), 9),
    {
        let mut r = pat(sf(m("Rebar", 4, METAL, 44, 0x8a4f2a, 7.0, "Torch"), 0.6, 0.55, 0.15), METAL_MOTTLE);
        r.tough = 5.0;
        r
    },
    pat(sf(sheet(m("Vault steel", 5, METAL, 40, 0x3f596c, 30.0, "Thermal lance only — slow"), 0.08, 99.0, 9, 60.0), 0.22, 0.9, 0.03), Pattern::Panels { grid: 20 }),
    sf(loot("Cash", 0x4f9a4a, 3.0 / 8.0), 0.85, 0.0, 0.1),
    sf(loot("Jewels", 0xc35ad8, 10.0 / 8.0), 0.08, 0.3, 0.0),
    sf(loot("Gold", 0xf0bd2c, 25.0 / 8.0), 0.14, 1.0, 0.02),
    pat(sf(sheet(m("Wire mesh", 3, METAL, 40, 0xa9b2b8, 3.0, "Bends easily · bullets cut wires · hammering breaks it · bombs tear it · torch"), 1.25, 6.0, 1, 0.5), 0.38, 0.85, 0.05), METAL_MOTTLE),
    pat(sf(sheet(m("Steel plate", 4, METAL, 48, 0x6c7a86, 9.0, "Dents · AP rounds punch it · charges rip it · torch melts it"), 0.45, 4.2, 3, 3.0), 0.3, 0.9, 0.06), METAL_MOTTLE),
    pat(sf(sheet(m("Armor plate", 5, METAL, 40, 0x4a5560, 18.0, "AP rounds dent it — keep hitting one spot to break through · charge rips a small hole · lance"), 0.25, 2.9, 5, 7.0), 0.38, 0.85, 0.08), METAL_MOTTLE),
    // museum and building materials
    frag(veins(pat(sf(m("Marble", 2, MASONRY, 20, 0xe9e5dd, 12.0, "Sledgehammer chips it · pipe bomb"), 0.12, 0.0, 0.02), Pattern::Blocks { size: 16, grout: 0xb9b4aa }), 0x6f6a66, 0.75, 7.0), 8),
    frag(sf(m("Plaster", 1, SOFT, 8, 0xd8d0bf, 2.5, "Crowbar · bullets go through"), 0.95, 0.0, 0.07), 5),
    burns(veins(pat(sf(m("Dark wood", 1, SOFT, 16, 0x5c3a22, 2.5, "Crowbar · bullets go through · torch burns it"), 0.4, 0.0, 0.08), Pattern::Planks { h: 4, len: 24 }), 0x3a2414, 0.45, 11.0)),
    pat(sf(m("Brass", 3, METAL, 30, 0xc9a24c, 6.0, "Torch melts it"), 0.2, 1.0, 0.04), METAL_MOTTLE),
    glow(pat(sf(m("Lamp", 1, SOFT, 4, 0xffc070, 2.0, "Crowbar or a bullet breaks it — and the light goes out"), 0.3, 0.0, 0.0), Pattern::Noise { base: 230, var: 20 }), 1.6),
    frag(phase(pat(sf(m("Stone", 3, MASONRY, 24, 0x8e8a82, 14.0, "Pipe bomb · the lance melts it to lava"), 0.85, 0.0, 0.25), Pattern::Blocks { size: 8, grout: 0x5f5b55 }), LAVA), 7),
    frag(pat(sf(m("Tile", 2, MASONRY, 10, 0x3f4a52, 9.0, "Sledgehammer"), 0.25, 0.0, 0.03), Pattern::Blocks { size: 6, grout: 0x9aa0a4 }), 4),
    pat(sf(m("Copper", 3, METAL, 30, 0xb8733a, 5.0, "Torch melts it"), 0.25, 1.0, 0.05), METAL_MOTTLE),
    pat(sf(sheet(m("Steel bars", 4, METAL, 40, 0x3c4147, 4.5, "Too stiff to bend · torch melts the bars"), 0.12, 3.0, 4, 20.0), 0.32, 0.9, 0.05), METAL_MOTTLE),
    fire(sf(m("Velvet", 1, SOFT, 6, 0x7a1626, 1.5, "Crowbar · torch burns it"), 1.0, 0.0, 0.12), 0.7, 3.0),
    {
        // glass with a steel wire mesh cast in: holds across a roof frame where plain glass would fall
        let mut g = phase(sf(m("Wired glass", 2, SOFT, 48, 0xb4dbe6, 6.0, "Sledgehammer or bullets break it · torch melts it"), 0.05, 0.0, 0.0), MOLTEN_GLASS);
        g.glass = true;
        g.pattern = Pattern::Noise { base: 200, var: 0 };
        g
    },
    {
        // loose grains: piles at 45 degrees, flows when undermined (class GRAIN)
        // fuses into glass where it gets hot enough (torch, lava, molten metal); knocked loose it flies as grains
        let mut s = phase(sf(m("Sand", 1, SOFT | GRAIN, 2, 0xd6bd86, 6.0, "Shovel it with any tool · heat fuses it into glass"), 0.95, 0.0, 0.3), Phase::Solid(id::GLASS));
        s.loose = crate::fluids::fluid::SAND + 1;
        s.pattern = Pattern::Noise { base: 90, var: 120 };
        s.bounce = 0.0;
        s
    },
    {
        // what molten metal of any kind solidifies into: remeltable with the torch, collectable with E
        let mut x = pat(sf(m("Mixed metal", 3, METAL, 20, 0x77726b, 3.5, "Torch remelts it · E collects it"), 0.42, 0.85, 0.12), METAL_MOTTLE);
        x.pass = true;
        x.collect = crate::interact::item::MIXED_METAL;
        x
    },
    frag(phase(pat(sf(m("Basalt", 3, MASONRY, 16, 0x2f2c2a, 14.0, "Pipe bomb · the lance melts it back to lava"), 0.9, 0.0, 0.3), Pattern::Noise { base: 60, var: 140 }), LAVA), 6),
    fire(bouncy(sf(m("Rubber", 1, SOFT, 6, 0xd0342c, 3.0, "Crowbar or bullets · burns smoky"), 0.6, 0.0, 0.0), 0.85), 1.6, 12.0),
    veg("Tomato", 0xd33a24, 0.25),
    veg("Cabbage", 0x86b44e, 0.3),
    veg("Potato", 0xb58d58, 0.2),
    veg("Carrot", 0xe8761e, 0.25),
    veg("Melon", 0x3f7d33, 0.3),
    {
        // left where radioactive goo dries: faintly glowing crust
        let mut r = glow(sf(m("Radioactive crust", 1, SOFT, 4, 0x5fe03a, 2.0, "Crowbar"), 0.7, 0.0, 0.2), 0.6);
        r.pattern = Pattern::Noise { base: 140, var: 110 };
        r
    },
    {
        // what molten masonry sets into: dark, glassy, full of gas pores; remelts back to slag
        let mut x = veins(pat(sf(m("Slag", 3, MASONRY, 14, 0x3a332e, 9.0, "Pipe bomb · torch remelts it"), 0.45, 0.0, 0.45), Pattern::Pores { size: 3 }), 0x6b4a2a, 0.5, 9.0);
        x.surf.grain_res = 8.0;
        x.frag = 4;
        x
    },
    {
        // water frozen by something colder (liquid nitrogen, or ice that just formed): clear, slick, melts back
        let mut i = phase(sf(m("Ice", 1, SOFT, 10, 0xd4ecf7, 0.8, "Crowbar or bullets crack it · any heat melts it"), 0.06, 0.0, 0.0), Phase::Fluid(crate::fluids::fluid::WATER));
        i.glass = true;
        i.pattern = Pattern::Noise { base: 215, var: 30 };
        i.chill = 0.9;
        i.bounce = 0.05;
        i
    },
    {
        // settled snow: loose white grains, melts to water at the faintest heat
        let mut s = phase(sf(m("Snow", 1, SOFT | GRAIN, 2, 0xf4f7fb, 0.4, "Shovel it with any tool · heat melts it"), 0.9, 0.0, 0.25), Phase::Fluid(crate::fluids::fluid::WATER));
        s.loose = crate::fluids::fluid::SNOW + 1;
        s.pattern = Pattern::Noise { base: 225, var: 30 };
        s.bounce = 0.0;
        s
    },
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
    let mt = &MATERIALS[mat as usize];
    let mortar = match mt.pattern {
        Pattern::Courses { mortar, .. } | Pattern::Blocks { grout: mortar, .. } if shade < 40 => Some(mortar),
        _ => None,
    };
    let mut c = if let Some(h) = mortar {
        let k = 0.9 + s / 255.0 * 0.5;
        [((h >> 16) & 255) as f32 / 255.0 * k, ((h >> 8) & 255) as f32 / 255.0 * k, (h & 255) as f32 / 255.0 * k]
    } else {
        let h = mt.color;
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
        // flammable stuff browns, then blackens into cracked char (blocks split by darker checks); anything else
        // only takes a soot film that keeps a hint of its own colour
        let b = burn as f32 / 15.0;
        let v = ((shade as u32).wrapping_mul(2654435761) >> 27) as f32 / 31.0;
        let soot = if mt.ignite > 0.0 {
            let check = burn >= 9 && (shade as u32 * 7) % 9 == 0;
            let k = if check { 0.45 } else { 0.75 + v * 0.5 };
            // brown first (scorch), black once it really burnt
            let brown = [0.30, 0.17, 0.08];
            let black = [0x14 as f32 / 255.0, 0x10 as f32 / 255.0, 0x0d as f32 / 255.0];
            let u = ((b - 0.3) / 0.4).clamp(0.0, 1.0);
            [(brown[0] + (black[0] - brown[0]) * u) * k, (brown[1] + (black[1] - brown[1]) * u) * k, (brown[2] + (black[2] - brown[2]) * u) * k]
        } else {
            let k = 0.8 + v * 0.4;
            [0x1d as f32 / 255.0 * k, 0x17 as f32 / 255.0 * k, 0x13 as f32 / 255.0 * k]
        };
        let t = if mt.ignite > 0.0 { (b * 1.6).min(0.95) } else { (b * 1.1).min(0.8) };
        c = [c[0] + (soot[0] - c[0]) * t, c[1] + (soot[1] - c[1]) * t, c[2] + (soot[2] - c[2]) * t];
    }
    c
}

/// A volumetric texture: two colours banded along the material coordinate's x and broken up by 3D value noise.
/// Evaluated per voxel or per fluid particle at a coordinate that moves with the material, so patterns travel with
/// what they paint (ice-cream swirls, marbling, wood grain later).
#[derive(Clone, Copy, Debug)]
pub struct VolTex {
    pub a: u32,
    pub b: u32,
    /// Noise frequency (per unit of material coordinate) and how far it bends the bands.
    pub freq: f32,
    pub warp: f32,
    /// Band count across x in -1..1 and edge softness.
    pub bands: f32,
    pub sharp: f32,
}

impl VolTex {
    /// Where material coordinate `t` sits between colour `a` (0) and `b` (1).
    pub fn mix(&self, t: crate::math::V3) -> f32 {
        let n = crate::math::noise3(t * self.freq) * 2.0 - 1.0;
        let v = (t.x * self.bands * std::f32::consts::FRAC_PI_2 + n * self.warp * std::f32::consts::PI).sin();
        let k = ((v / self.sharp.max(1e-3)) * 0.5 + 0.5).clamp(0.0, 1.0);
        k * k * (3.0 - 2.0 * k)
    }

    /// sRGB colour at material coordinate `t`.
    pub fn eval(&self, t: crate::math::V3) -> [f32; 3] {
        let k = self.mix(t);
        let (a, b) = (crate::fx::hex(self.a), crate::fx::hex(self.b));
        let g = 0.94 + 0.12 * crate::math::noise3(t * (self.freq * 3.1) + crate::math::v3(7.1, 3.3, 1.7));
        [(a[0] + (b[0] - a[0]) * k) * g, (a[1] + (b[1] - a[1]) * k) * g, (a[2] + (b[2] - a[2]) * k) * g]
    }
}
