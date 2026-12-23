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
    pub const FROSTED_GLASS: u8 = 41;
    pub const OPAL_GLASS: u8 = 42;
    pub const ROLLED_GLASS: u8 = 43;
    pub const LEAD: u8 = 44;
    pub const URANIUM_ORE: u8 = 45;
    pub const BATTERY: u8 = 46;
    pub const MAINS: u8 = 47;
    pub const HV_TERMINAL: u8 = 48;
    pub const FIRECLAY: u8 = 49;
    pub const COPPER_ORE: u8 = 50;
    pub const FORGE_COALS: u8 = 51;
    pub const MOULD_CLAY: u8 = 52;
    pub const BLACK_GOO: u8 = 53;
    pub const ROCK: u8 = 54;
    pub const FILAMENT: u8 = 55;
    // terrain (big world, `[bigworld]` strata)
    pub const SOIL: u8 = 56;
    pub const GRASS: u8 = 57;
    pub const CLAY: u8 = 58;
    pub const GRAVEL: u8 = 59;
    pub const ASPHALT: u8 = 60;
    // cladding and streets
    pub const SANDSTONE: u8 = 61;
    pub const DARK_BRICK: u8 = 62;
    pub const CERAMIC: u8 = 63;
    pub const TINTED_GLASS: u8 = 64;
    pub const ZINC: u8 = 65;
    pub const PAVING: u8 = 66;
    pub const ROAD_PAINT: u8 = 67;
    // what broken buildings leave (`rubble.rs`)
    pub const RUBBLE: u8 = 68;
    pub const BRICK_RUBBLE: u8 = 69;
    pub const PALE_RUBBLE: u8 = 70;
    pub const DARK_RUBBLE: u8 = 71;
}

/// What a material is made of, for chemistry (`react::REACTIONS` target bits): a reaction acts on anything whose
/// `chem` shares a bit with its row, whatever the material is called.
pub mod chem {
    /// Plain iron / carbon steel: burns in an oxygen jet once hot (stainless and tool alloys are not marked).
    pub const IRON: u16 = 1;
    /// Limestone, cement and marble: fizzes in acid, gives off CO2 when calcined.
    pub const CARBONATE: u16 = 2;
    /// Wood, cloth, rubber, food.
    pub const ORGANIC: u16 = 4;
    /// Glass, sand, brick and rock.
    pub const SILICA: u16 = 8;
    /// Copper, brass.
    pub const COPPER: u16 = 16;
    /// What acid leaves behind (black goo): acid still dissolves it, slowly.
    pub const RESIDUE: u16 = 32;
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
    /// Glass: light scattered inside it (0 clear .. 1 milky opal: lit through, nothing seen through).
    pub haze: f32,
    /// Glass: how far the surface wanders off flat (rolled / cathedral glass bends what is behind it) and the
    /// ripples per metre.
    pub wave: f32,
    pub wave_f: f32,
    /// Wear: scratches, pits and patches of different roughness (0 = flawless polish).
    pub scuff: f32,
    /// Rolling / grinding streaks along one axis (0 = none): brushed steel, mill-scale bands on plate.
    pub brush: f32,
}

const fn surf(rough: f32, metal: f32) -> Surface {
    Surface { rough, metal, emit: 0.0, grain: 0.05, grain_res: 4.0, vein: 0, vein_k: 0.0, vein_f: 0.0, haze: 0.0, wave: 0.0, wave_f: 0.0, scuff: 0.0, brush: 0.0 }
}

#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub name: &'static str,
    /// Natural ground (soil, grass, sand…): meshed with smooth slope normals and no corner darkening between its own
    /// cells, so 5 cm steps on a gentle slope light like a smooth hill instead of dark contour lines.
    pub smooth: bool,
    /// A separate thing lying on whatever is under it (loot: cash bundles, jewels, gold): its surface is meshed on
    /// its own, never blended into the neighbouring cells' surface.
    pub apart: bool,
    /// Hardness tier (99 = unbreakable by tools: bedrock, loot).
    pub tier: u8,
    pub class: u8,
    /// Max support span in cells (see `stability`).
    pub span: u8,
    /// Base colour, sRGB hex.
    pub color: u32,
    pub glass: bool,
    /// Temperature (°C) at which it melts, burns away or decomposes into its `phase` (`NEVER` = it does not).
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
    /// Temperature (°C) at which it catches fire (0 = never) and seconds one burning voxel lasts. A burning voxel chars, heats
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
    /// How it holds and passes heat (see `Therm`).
    pub therm: Therm,
    /// What it is made of (`chem` bits), for `react::REACTIONS`.
    pub chem: u16,
    /// Water (kg) one voxel soaks up (see `moisture`): porous things a lot, metal and glass only a surface film.
    pub absorb: f32,
    /// Radioactivity (see `radiation`): gamma dose rate one voxel gives at 1 m (mSv/h), the seconds it takes to halve
    /// (0 = it doesn't, on a game's scale), and how strongly it stops gamma rays passing through (1/m).
    pub activity: f32,
    pub half_life: f32,
    pub shield: f32,
    /// Electricity (see `electric`): how well it conducts (S/m, on the game's scale: copper 4000, steel 400, dry wood
    /// and stone nothing; water held in it adds to this), the voltage it holds itself at if it is a power source
    /// (0 = not one), and whether it is the earth everything returns current to.
    pub sigma: f32,
    pub volts: f32,
    pub earth: bool,
    /// Energy (J) of a blow or impact one hit needs to do it harm (0 = nothing does): above it glass shatters, metal
    /// dents (`sheet`), anything else breaks off in pieces (`frag`). A thrown brick (5 kg at 10 m/s) is about 250 J.
    pub impact_j: f32,
    /// A fed heat source (see `thermal`): the temperature (°C) it holds itself at, like a forge bed kept glowing by
    /// fuel and bellows the game doesn't model (0 = not one). Everything else heats from it by the usual conduction.
    pub hold_t: f32,
    /// Density (kg/m³): what floats (below water's 1000) and what sinks. Set from the class (metal 7800, masonry
    /// 2300, grains 1600, anything else 900), flammable things 600, glass 2500; `dens` overrides a row.
    pub density: f32,
    /// What it bears under pressure before it is crushed (MPa; 0 = carries nothing: panes, boards, loose ground).
    pub strength: f32,
    /// How hard it is to blast apart (`blast::bite`; same scale as a warhead's `blast::PUSH`).
    pub hold: f32,
}

/// Thermal properties, in real units, of a material or a fluid. One voxel (or particle) is 5 cm across: it holds
/// `cap` × 125 J per kelvin, passes heat to a neighbour by `cond` × 0.05 W per kelvin, needs `latent` × 125 J on top
/// to melt (given back when it sets), and radiates from its open faces by `emis`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Therm {
    /// Volumetric heat capacity (MJ/m³·K).
    pub cap: f32,
    /// Thermal conductivity (W/m·K).
    pub cond: f32,
    /// Latent heat of melting (MJ/m³; 0 = none: glass and things that burn or decompose).
    pub latent: f32,
    /// Emissivity (0..1): how strongly it radiates heat away when hot (bare liquid metal is low, so it keeps its heat).
    pub emis: f32,
}

impl Therm {
    /// Latent heat as kelvin of its own heat capacity: how far past `melt` its heat content goes before it is liquid.
    pub fn lk(&self) -> f32 {
        if self.cap > 0.0 { self.latent / self.cap } else { 0.0 }
    }
    /// Heat capacity of one voxel (J/K).
    pub fn c(&self) -> f32 {
        self.cap * 1e6 * crate::world::VS * crate::world::VS * crate::world::VS
    }
}

/// `melt` of a material heat never changes.
pub const NEVER: f32 = f32::INFINITY;

pub const STEEL: Therm = Therm { cap: 3.8, cond: 45.0, latent: 2100.0, emis: 0.7 };
const STONE_T: Therm = Therm { cap: 2.1, cond: 1.8, latent: 900.0, emis: 0.9 };
const SOFT_T: Therm = Therm { cap: 1.2, cond: 0.3, latent: 0.0, emis: 0.9 };
const WOOD_T: Therm = Therm { cap: 0.9, cond: 0.15, latent: 0.0, emis: 0.9 };

impl Material {
    /// Whether heat ever changes it.
    pub fn melts(&self) -> bool {
        self.melt.is_finite()
    }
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
        density: if class & class::METAL != 0 {
            7800.0
        } else if class & class::MASONRY != 0 {
            2300.0
        } else if class & class::GRAIN != 0 {
            1600.0
        } else {
            900.0
        },
        hold: crate::blast::HOLD[if tier as usize >= crate::blast::HOLD.len() { crate::blast::HOLD.len() - 1 } else { tier as usize }],
        strength: if class & class::METAL != 0 {
            250.0
        } else if class & class::MASONRY != 0 {
            30.0
        } else {
            0.0
        },
        name,
        smooth: false,
        apart: false,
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
        therm: if class & METAL != 0 {
            STEEL
        } else if class & MASONRY != 0 {
            STONE_T
        } else {
            SOFT_T
        },
        chem: 0,
        absorb: if class & METAL != 0 {
            0.0005
        } else if class & MASONRY != 0 {
            0.012
        } else if class & (LOOT | FIXED) != 0 || class == 0 {
            0.0
        } else {
            0.004
        },
        activity: 0.0,
        half_life: 0.0,
        shield: if class & METAL != 0 {
            50.0
        } else if class & MASONRY != 0 {
            15.0
        } else if class & LOOT != 0 {
            60.0
        } else if class & FIXED != 0 {
            25.0
        } else if class == 0 {
            0.0
        } else {
            5.0
        },
        sigma: if class & METAL != 0 { 400.0 } else { 0.0 },
        volts: 0.0,
        earth: false,
        impact_j: if class & (LOOT | FIXED | GRAIN) != 0 || class == 0 {
            0.0
        } else if class & METAL != 0 {
            90.0
        } else if class & MASONRY != 0 {
            220.0
        } else {
            45.0
        },
        hold_t: 0.0,
    }
}
/// Set how well it conducts electricity (S/m, game scale).
const fn cond_e(mut mt: Material, s: f32) -> Material {
    mt.sigma = s;
    mt
}
/// A power source: holds itself at `v` volts against the earth, conducting like copper.
const fn source(mut mt: Material, v: f32) -> Material {
    mt.volts = v;
    mt.sigma = 4000.0;
    mt
}
/// Strength override (MPa).
const fn bears(mut mt: Material, s: f32) -> Material {
    mt.strength = s;
    mt
}
/// Harder or softer to blast apart than its tier says.
const fn holds(mut mt: Material, h: f32) -> Material {
    mt.hold = h;
    mt
}
/// Density override (kg/m³).
const fn dens(mut mt: Material, d: f32) -> Material {
    mt.density = d;
    mt
}
/// Set how much water a voxel soaks up (kg).
const fn absorb(mut mt: Material, kg: f32) -> Material {
    mt.absorb = kg;
    mt
}
/// Set what it is made of (see `chem`).
const fn chem(mut mt: Material, c: u16) -> Material {
    mt.chem = c;
    mt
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
    let mut mt = m(name, 99, class::LOOT, 48, color, NEVER, "Press E to grab it");
    mt.value = value;
    mt.apart = true;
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
const fn smooth(mut mt: Material) -> Material {
    mt.smooth = true;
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
/// Glass finish: haze (milky), wave amplitude and ripples per metre.
const fn glazed(mut mt: Material, haze: f32, wave: f32, wave_f: f32) -> Material {
    mt.glass = true;
    mt.density = 2500.0;
    mt.impact_j = 6.0;
    mt.absorb = 0.0003;
    mt.surf.haze = haze;
    mt.surf.wave = wave;
    mt.surf.wave_f = wave_f;
    mt
}
/// Metal finish: wear (scratches, pits, roughness patches) and directional streaks.
const fn worn(mut mt: Material, scuff: f32, brush: f32) -> Material {
    mt.surf.scuff = scuff;
    mt.surf.brush = brush;
    mt
}
/// Thermal properties.
const fn th(mut mt: Material, cap: f32, cond: f32, latent: f32, emis: f32) -> Material {
    mt.therm = Therm { cap, cond, latent, emis };
    mt
}
const fn glow(mut mt: Material, e: f32) -> Material {
    mt.surf.emit = e;
    mt
}
/// Flammable: catches fire at `ignite` heat and burns for `fuel` seconds per voxel.
const fn burns(mut mt: Material) -> Material {
    mt.burns = true;
    if mt.density == 900.0 {
        mt.density = 600.0;
    }
    mt.ignite = 300.0;
    // seconds per 5 cm cell (was 7: a big wooden thing burnt for many minutes; the char front now moves in too)
    mt.fuel = 2.0;
    mt.therm = WOOD_T;
    mt.chem = chem::ORGANIC;
    mt.absorb = 0.03;
    mt
}
const fn fire(mut mt: Material, ignite: f32, fuel: f32) -> Material {
    mt.chem = chem::ORGANIC;
    mt.absorb = 0.03;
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
    absorb(th(fire(bouncy(sf(m(name, 1, SOFT, 6, color, 500.0, "Anything squashes it · fire roasts it"), 0.55, 0.0, 0.1), e), 450.0, 3.0), 3.7, 0.5, 0.0, 0.9), 0.0)
}
const MOLTEN_GLASS: Phase = Phase::Fluid(crate::fluids::fluid::MOLTEN_GLASS);
const LAVA: Phase = Phase::Fluid(crate::fluids::fluid::LAVA);
const METAL_MOTTLE: Pattern = Pattern::Mottle { shift: 2 };

use class::*;
pub static MATERIALS: crate::live::LiveTable<Material, 72> = crate::live::LiveTable::new([
    sf(m("Air", 0, 0, 0, 0x000000, NEVER, ""), 0.85, 0.0, 0.0),
    { let mut b = sf(m("Bedrock", 99, FIXED, 0, 0x3b4047, NEVER, "Indestructible"), 0.9, 0.0, 0.08); b.earth = true; b.sigma = 2.0; b },
    {
        let mut g = chem(phase(sf(m("Glass", 1, SOFT, 4, 0xa8dcef, 1400.0, "Crowbar or a bullet shatters it · torch melts it"), 0.05, 0.0, 0.0), MOLTEN_GLASS), chem::SILICA);
        g.therm = Therm { cap: 2.0, cond: 1.0, latent: 0.0, emis: 0.9 };
        g.glass = true;
        g.impact_j = 6.0;
        g.absorb = 0.0003;
        g.pattern = Pattern::Noise { base: 200, var: 0 };
        // faint wear: a pane or a broken chunk shows its surface (play-test 8: clear chunks looked like holes)
        g.surf.scuff = 0.3;
        g
    },
    burns(veins(pat(sf(bears(m("Wood", 1, SOFT, 16, 0xa8743f, 600.0, "Crowbar · bullets go through · torch burns it"), 8.0), 0.75, 0.0, 0.1), Pattern::Planks { h: 3, len: 18 }), 0x7a5028, 0.35, 9.0)),
    absorb(th(frag(sf(m("Drywall", 1, SOFT, 6, 0xe4ddd0, 700.0, "Crowbar · bullets go through"), 0.95, 0.0, 0.05), 5), 0.8, 0.2, 0.0, 0.9), 0.04),
    chem(th(frag(pat(sf(bears(m("Brick", 2, MASONRY, 8, 0xa4473a, 1600.0, "Sledgehammer"), 10.0), 0.85, 0.0, 0.16), Pattern::Courses { h: 3, len: 6, mortar: 0xc8bfae }), 5), 1.6, 0.7, 900.0, 0.9), chem::SILICA),
    // a couple of millimetres of sheet in a 5 cm cell: the cell holds and passes a sheet's worth of heat
    cond_e(chem(th(worn(pat(sf(sheet(m("Thin sheet", 3, METAL, 40, 0x9aa4ad, 1420.0, "Dents deep · bullets punch holes · splits after heavy hammering · torch cuts it"), 1.0, 7.0, 2, 1.0), 0.3, 0.9, 0.05), METAL_MOTTLE), 0.45, 0.35), 0.4, 5.0, 210.0, 0.7), chem::IRON), 20.0),
    chem(th(frag(sf(m("Concrete", 3, MASONRY, 20, 0x9c9b95, 1500.0, "Pipe bomb"), 0.9, 0.0, 0.2), 7), 2.0, 1.4, 900.0, 0.9), chem::CARBONATE),
    chem(th(frag(sf(m("Reinforced concrete", 4, MASONRY, 40, 0x74777b, 1550.0, "Breaching charge, then torch the rebar"), 0.9, 0.0, 0.2), 9), 2.1, 2.0, 900.0, 0.9), chem::CARBONATE),
    {
        let mut r = pat(sf(m("Rebar", 4, METAL, 44, 0x8a4f2a, 1450.0, "Torch"), 0.6, 0.55, 0.15), METAL_MOTTLE);
        r.surf.scuff = 0.8;
        r.surf.brush = 0.0;
        r.tough = 5.0;
        r.chem = chem::IRON;
        r
    },
    worn(th(pat(sf(sheet(m("Vault steel", 5, METAL, 40, 0x3f596c, 2400.0, "Thermal lance only — slow"), 0.08, 99.0, 9, 60.0), 0.26, 0.95, 0.03), Pattern::Panels { grid: 20 }), 4.5, 30.0, 3000.0, 0.6), 0.15, 0.9),
    sf(loot("Cash", 0x4f9a4a, 3.0 / 8.0), 0.85, 0.0, 0.1),
    sf(loot("Jewels", 0xc35ad8, 10.0 / 8.0), 0.08, 0.3, 0.0),
    sf(loot("Gold", 0xf0bd2c, 25.0 / 8.0), 0.14, 1.0, 0.02),
    // wires a few millimetres thick: the cell holds a mesh's worth of heat
    cond_e(chem(th(worn(pat(sf(sheet(m("Wire mesh", 3, METAL, 40, 0xa9b2b8, 1420.0, "Bends easily · bullets cut wires · hammering breaks it · bombs tear it · torch"), 1.25, 6.0, 1, 0.5), 0.38, 0.85, 0.05), METAL_MOTTLE), 0.4, 0.0), 0.4, 5.0, 210.0, 0.7), chem::IRON), 20.0),
    chem(worn(pat(sf(sheet(m("Steel plate", 4, METAL, 48, 0x5a6168, 1480.0, "Dents · AP rounds punch it · charges rip it · torch cuts it"), 0.45, 4.2, 3, 3.0), 0.48, 0.8, 0.1), METAL_MOTTLE), 0.85, 0.6), chem::IRON),
    worn(th(pat(sf(sheet(m("Armor plate", 5, METAL, 40, 0x55584c, 1650.0, "AP rounds dent it — keep hitting one spot to break through · charge rips a small hole · stainless: it won't burn in the torch's jet — lance"), 0.25, 2.9, 5, 7.0), 0.68, 0.7, 0.16), METAL_MOTTLE), 3.9, 30.0, 2100.0, 0.7), 0.35, 0.0),
    // museum and building materials
    chem(th(frag(veins(pat(sf(holds(m("Marble", 2, MASONRY, 20, 0xe9e5dd, 1400.0, "Sledgehammer chips it · pipe bomb"), 16.0), 0.12, 0.0, 0.02), Pattern::Blocks { size: 16, grout: 0xb9b4aa }), 0x6f6a66, 0.75, 7.0), 8), 2.2, 2.6, 900.0, 0.9), chem::CARBONATE),
    absorb(th(frag(sf(bears(m("Plaster", 1, SOFT, 8, 0xd8d0bf, 700.0, "Crowbar · bullets go through"), 3.0), 0.95, 0.0, 0.07), 5), 0.9, 0.4, 0.0, 0.9), 0.04),
    burns(veins(pat(sf(bears(m("Dark wood", 1, SOFT, 16, 0x5c3a22, 600.0, "Crowbar · bullets go through · torch burns it"), 9.0), 0.4, 0.0, 0.08), Pattern::Planks { h: 4, len: 24 }), 0x3a2414, 0.45, 11.0)),
    cond_e(chem(worn(th(pat(sf(m("Brass", 3, METAL, 30, 0xc9a24c, 930.0, "Torch melts it"), 0.2, 1.0, 0.04), METAL_MOTTLE), 3.2, 110.0, 1400.0, 0.5), 0.45, 0.25), chem::COPPER), 1500.0),
    th(glow(pat(sf(m("Lamp", 1, SOFT, 4, 0xffc070, 600.0, "Crowbar or a bullet breaks it — and the light goes out"), 0.3, 0.0, 0.0), Pattern::Noise { base: 230, var: 20 }), 1.6), 2.0, 1.0, 0.0, 0.9),
    chem(th(frag(phase(pat(sf(m("Stone", 3, MASONRY, 24, 0x8e8a82, 1250.0, "Pipe bomb · the lance melts it to lava"), 0.85, 0.0, 0.25), Pattern::Blocks { size: 8, grout: 0x5f5b55 }), LAVA), 7), 2.2, 2.5, 1000.0, 0.9), chem::SILICA),
    chem(th(frag(pat(sf(bears(m("Tile", 2, MASONRY, 10, 0x3f4a52, 1500.0, "Sledgehammer"), 15.0), 0.25, 0.0, 0.03), Pattern::Blocks { size: 6, grout: 0x9aa0a4 }), 4), 2.0, 1.3, 900.0, 0.9), chem::SILICA),
    cond_e(chem(phase(worn(th(pat(sf(m("Copper", 3, METAL, 30, 0xb8733a, 1085.0, "Conducts the torch's heat away · the lance melts it"), 0.25, 1.0, 0.05), METAL_MOTTLE), 3.45, 390.0, 1830.0, 0.5), 0.55, 0.2), Phase::Fluid(crate::fluids::fluid::MOLTEN_COPPER)), chem::COPPER), 4000.0),
    chem(worn(pat(sf(sheet(m("Steel bars", 4, METAL, 40, 0x3c4147, 1460.0, "Too stiff to bend · torch cuts the bars"), 0.12, 3.0, 4, 20.0), 0.32, 0.9, 0.05), METAL_MOTTLE), 0.5, 0.0), chem::IRON),
    fire(sf(m("Velvet", 1, SOFT, 6, 0x7a1626, 400.0, "Crowbar · torch burns it"), 1.0, 0.0, 0.12), 250.0, 3.0),
    {
        // glass with a steel wire mesh cast in: holds across a roof frame where plain glass would fall
        let mut g = chem(phase(sf(m("Wired glass", 2, SOFT, 48, 0xb4dbe6, 1400.0, "Sledgehammer or bullets break it · torch melts it"), 0.05, 0.0, 0.0), MOLTEN_GLASS), chem::SILICA);
        g.therm = Therm { cap: 2.0, cond: 1.0, latent: 0.0, emis: 0.9 };
        g.glass = true;
        g.impact_j = 6.0;
        g.absorb = 0.0003;
        g.pattern = Pattern::Noise { base: 200, var: 0 };
        g
    },
    {
        // loose grains: piles at 45 degrees, flows when undermined (class GRAIN)
        // fuses into glass where it gets hot enough (torch, lava, molten metal); knocked loose it flies as grains
        let mut s = smooth(phase(sf(m("Sand", 1, SOFT | GRAIN, 2, 0xd6bd86, 1250.0, "Shovel it with any tool · heat fuses it into glass"), 0.95, 0.0, 0.3), Phase::Solid(id::GLASS)));
        s.therm = Therm { cap: 1.3, cond: 0.3, latent: 0.0, emis: 0.9 };
        s.loose = crate::fluids::fluid::SAND + 1;
        s.chem = chem::SILICA;
        s.absorb = 0.025;
        s.pattern = Pattern::Noise { base: 90, var: 120 };
        s.bounce = 0.0;
        s
    },
    {
        // what molten metal of any kind solidifies into: remeltable with the torch, collectable with E
        let mut x = pat(sf(m("Mixed metal", 3, METAL, 20, 0x77726b, 1400.0, "Torch remelts it · E collects it"), 0.42, 0.85, 0.12), METAL_MOTTLE);
        x.surf.scuff = 0.9;
        x.surf.brush = 0.0;
        x.pass = true;
        x.collect = crate::interact::item::MIXED_METAL;
        x.chem = chem::IRON;
        x
    },
    chem(th(frag(phase(pat(sf(holds(m("Basalt", 3, MASONRY, 16, 0x2f2c2a, 1150.0, "Pipe bomb · the lance melts it back to lava"), 45.0), 0.9, 0.0, 0.3), Pattern::Noise { base: 60, var: 140 }), LAVA), 6), 2.4, 1.7, 1080.0, 0.9), chem::SILICA),
    th(fire(bouncy(sf(m("Rubber", 1, SOFT, 6, 0xd0342c, 500.0, "Crowbar or bullets · burns smoky"), 0.6, 0.0, 0.0), 0.85), 320.0, 12.0), 1.9, 0.15, 0.0, 0.9),
    veg("Tomato", 0xd33a24, 0.25),
    veg("Cabbage", 0x86b44e, 0.3),
    veg("Potato", 0xb58d58, 0.2),
    veg("Carrot", 0xe8761e, 0.25),
    veg("Melon", 0x3f7d33, 0.3),
    {
        // left where radioactive goo dries: faintly glowing crust
        let mut r = glow(sf(m("Radioactive crust", 1, SOFT, 4, 0x5fe03a, 400.0, "Crowbar"), 0.7, 0.0, 0.2), 0.6);
        r.therm = Therm { cap: 1.5, cond: 0.5, latent: 0.0, emis: 0.9 };
        r.pattern = Pattern::Noise { base: 140, var: 110 };
        r.activity = 2.0;
        r.half_life = 900.0;
        r
    },
    {
        // what molten masonry sets into: dark, glassy, full of gas pores; remelts back to slag
        let mut x = veins(pat(sf(m("Slag", 3, MASONRY, 14, 0x3a332e, 1200.0, "Pipe bomb · torch remelts it"), 0.45, 0.0, 0.45), Pattern::Pores { size: 3 }), 0x6b4a2a, 0.5, 9.0);
        x.therm = Therm { cap: 2.3, cond: 1.2, latent: 800.0, emis: 0.85 };
        x.surf.grain_res = 8.0;
        x.chem = chem::SILICA;
        x.frag = 4;
        x
    },
    {
        // water frozen by something colder (liquid nitrogen, or ice that just formed): clear, slick, melts back
        let mut i = dens(phase(sf(holds(m("Ice", 1, SOFT, 10, 0xd4ecf7, 0.0, "Crowbar or bullets crack it · any heat melts it"), 1.0), 0.06, 0.0, 0.0), Phase::Fluid(crate::fluids::fluid::WATER)), 917.0);
        i.glass = true;
        i.impact_j = 6.0;
        i.pattern = Pattern::Noise { base: 215, var: 30 };
        i.therm = Therm { cap: 1.9, cond: 2.2, latent: 306.0, emis: 0.97 };
        i.bounce = 0.05;
        i.absorb = 0.0;
        // frosted patches and cracks: ice reads as ice, not clear glass
        i.surf.scuff = 0.75;
        i
    },
    {
        // settled snow: loose white grains, melts to water at the faintest heat
        let mut s = smooth(phase(sf(m("Snow", 1, SOFT | GRAIN, 2, 0xf4f7fb, 0.0, "Shovel it with any tool · heat melts it"), 0.9, 0.0, 0.25), Phase::Fluid(crate::fluids::fluid::WATER)));
        s.loose = crate::fluids::fluid::SNOW + 1;
        s.absorb = 0.0;
        s.therm = Therm { cap: 0.6, cond: 0.15, latent: 100.0, emis: 0.97 };
        s.pattern = Pattern::Noise { base: 225, var: 30 };
        s.bounce = 0.0;
        s
    },
    // sandblasted pane: light through, shapes behind only as blurs
    chem(th(pat(phase(glazed(sf(m("Frosted glass", 1, SOFT, 4, 0xdfeef3, 1400.0, "Crowbar or a bullet shatters it · torch melts it"), 0.55, 0.0, 0.0), 0.15, 0.0, 0.0), MOLTEN_GLASS), Pattern::Noise { base: 220, var: 10 }), 2.0, 1.0, 0.0, 0.9), chem::SILICA),
    // milky opal glass: glows with whatever lights it, nothing seen through
    chem(th(pat(phase(glazed(sf(m("Opal glass", 1, SOFT, 4, 0xf2efe6, 1400.0, "Crowbar or a bullet shatters it · torch melts it"), 0.35, 0.0, 0.0), 0.96, 0.0, 0.0), MOLTEN_GLASS), Pattern::Noise { base: 235, var: 6 }), 2.0, 1.0, 0.0, 0.9), chem::SILICA),
    // rolled (cathedral) glass: clear but uneven, bends what is behind it
    chem(th(pat(phase(glazed(sf(m("Rolled glass", 1, SOFT, 4, 0xbfe3d8, 1400.0, "Crowbar or a bullet shatters it · torch melts it"), 0.04, 0.0, 0.0), 0.0, 0.3, 9.0), MOLTEN_GLASS), Pattern::Noise { base: 205, var: 14 }), 2.0, 1.0, 0.0, 0.9), chem::SILICA),
    {
        // soft, heavy, low-melting: the best gamma shield per thickness (5 cm stops about 99.8 %)
        let mut l = worn(pat(sf(bears(m("Lead", 2, METAL, 16, 0x5d6168, 327.0, "Soft: hammers dent it deep · melts at the torch's touch · stops radiation"), 15.0), 0.5, 0.85, 0.08), METAL_MOTTLE), 0.6, 0.0);
        l.therm = Therm { cap: 1.45, cond: 35.0, latent: 260.0, emis: 0.4 };
        l.shield = 125.0;
        l
    },
    {
        // pitchblende in rock: dense, faintly radioactive for good
        let mut u = frag(pat(sf(m("Uranium ore", 3, MASONRY, 16, 0x39402c, 1300.0, "Pipe bomb · radioactive: shield it with lead or thick concrete"), 0.8, 0.1, 0.3), Pattern::Noise { base: 70, var: 150 }), 5);
        u.activity = 6.0;
        u.shield = 40.0;
        u.surf.vein = 0xb6c23a;
        u.surf.vein_k = 0.4;
        u.surf.vein_f = 12.0;
        u
    },
    // power sources: each holds itself at its voltage against the earth (the bedrock under everything), so a wire
    // from it to anything grounded carries current; the source's own resistance limits how much
    source(pat(sf(m("Battery", 3, METAL, 16, 0x2f5f9e, 900.0, "24 V source · wire it to the ground and it drives current"), 0.4, 0.3, 0.2), Pattern::Noise { base: 120, var: 40 }), 24.0),
    source(glow(pat(sf(m("Mains terminal", 3, METAL, 16, 0xd6b22a, 900.0, "230 V source · shorts heat thin wires red · shocks people"), 0.35, 0.6, 0.1), Pattern::Noise { base: 150, var: 40 }), 0.15), 230.0),
    source(glow(pat(sf(m("HV terminal", 4, METAL, 16, 0xe5452c, 1400.0, "10 kV source · arcs across air to what is near"), 0.3, 0.7, 0.1), Pattern::Noise { base: 160, var: 50 }), 0.3), 10000.0),
    // the blacksmith's corner: a fireclay crucible that takes forge heat without melting, copper ore that melts out
    // as molten copper, and a forge bed held glowing hot
    {
        // graphite-bonded clay is tough: a dropped or tossed crucible survives, a hard throw into a wall doesn't
        let mut c = th(frag(phase(pat(sf(m("Clay-graphite", 3, MASONRY, 16, 0x4a4744, 1750.0, "Crucible stuff: holds a melt at forge heat and passes heat through fast · a pickaxe or sledge breaks it"), 0.7, 0.1, 0.3), Pattern::Noise { base: 120, var: 60 }), Phase::Gone), 0), 1.8, 25.0, 0.0, 0.9);
        c.impact_j = 900.0;
        c
    },
    {
        let mut o = chem(th(frag(phase(veins(pat(sf(m("Copper ore", 3, MASONRY, 16, 0x9a5a2e, 1085.0, "Pickaxe mines it into pieces · E collects them · melts to copper in a forge"), 0.55, 0.45, 0.35), Pattern::Noise { base: 120, var: 130 }), 0x22e0a8, 0.9, 22.0), Phase::Fluid(crate::fluids::fluid::MOLTEN_COPPER)), 2), 2.6, 6.0, 350.0, 0.85), chem::COPPER);
        o.collect = crate::interact::item::COPPER_ORE;
        o
    },
    {
        let mut c = th(glow(pat(sf(m("Forge coals", 1, SOFT, 4, 0x3a2418, NEVER, "A fed forge bed: holds itself near 1450 °C"), 0.95, 0.0, 0.4), Pattern::Noise { base: 60, var: 160 }), 0.2), 1.0, 2.0, 0.0, 0.95);
        c.hold_t = 1450.0;
        c.impact_j = 0.0;
        c
    },
    {
        // a casting mould kept warm on the hearth, so poured metal runs into the shape before it sets
        let mut c = th(frag(pat(sf(m("Mould clay", 3, MASONRY, 16, 0xc8c6c1, NEVER, "Kept warm (about 550 °C) by the hearth: poured metal runs into the shape before it sets"), 0.9, 0.0, 0.12), Pattern::Noise { base: 220, var: 25 }), 0), 2.0, 1.5, 0.0, 0.9);
        // just under a visible glow, so it reads as pale clay, not as hot metal
        c.hold_t = 550.0;
        c
    },
    {
        // what acid leaves of what it ate (the placeholder product of every acid reaction, as mixed metal is of every
        // melt): a wet black sludge, lighter than what it was, that acid keeps dissolving slowly
        let mut g = chem(th(pat(sf(m("Black goo", 1, SOFT, 3, 0x17140f, 300.0, "Acid residue · crowbar scrapes it off · acid dissolves it slowly"), 0.25, 0.0, 0.05), Pattern::Noise { base: 200, var: 90 }), 1.8, 0.3, 0.0, 0.95), chem::RESIDUE);
        g.bounce = 0.0;
        g
    },
    // natural rock for the mine: the same stuff as stone, without the cut-block look
    smooth(chem(th(frag(phase(pat(sf(m("Rock", 3, MASONRY, 24, 0x6e6962, 1250.0, "Pickaxe breaks it · the lance melts it to lava"), 0.92, 0.0, 0.3), Pattern::Noise { base: 70, var: 110 }), LAVA), 7), 2.2, 2.5, 1000.0, 0.9), chem::SILICA)),
    // a lamp filament (tungsten-like): resists current enough to turn it into heat, melts only past 3400 °C and
    // sheds little by radiation, so it runs white-hot where steel would drip
    cond_e(th(pat(sf(m("Filament", 3, METAL, 8, 0x8d8f96, 3400.0, "Lamp filament: current through it makes it glow · cut its wire and it goes dark"), 0.35, 0.9, 0.05), METAL_MOTTLE), 0.4, 0.3, 0.0, 0.04), 2.9),
    // ---- terrain (big world strata, `[bigworld]`) ----
    smooth(th(pat(sf(holds(m("Soil", 1, SOFT, 3, 0x6b4f35, 1200.0, "Dig it with any tool"), 1.0), 0.97, 0.0, 0.35), Pattern::Noise { base: 80, var: 120 }), 1.4, 0.6, 0.0, 0.95)),
    smooth(th(pat(sf(holds(m("Grass", 1, SOFT, 3, 0x5d7f3c, 1200.0, "Turf over soil · dig it with any tool"), 1.0), 0.98, 0.0, 0.4), Pattern::Noise { base: 70, var: 150 }), 1.4, 0.5, 0.0, 0.95)),
    smooth(th(pat(sf(m("Clay", 2, SOFT, 6, 0x9a6e4f, 1250.0, "Dense wet clay · slow to dig, fires hard in great heat"), 0.9, 0.0, 0.25), Pattern::Noise { base: 90, var: 90 }), 1.6, 1.0, 0.0, 0.92)),
    smooth(th(pat(sf(m("Gravel", 1, SOFT | GRAIN, 2, 0x8a857c, 1300.0, "Loose stones · shovel it with any tool"), 0.95, 0.0, 0.5), Pattern::Noise { base: 50, var: 190 }), 1.5, 0.7, 0.0, 0.92)),
    smooth(th(pat(sf(bears(holds(m("Asphalt", 2, MASONRY, 10, 0x313133, 900.0, "Road surface · breaks under blasts and picks"), 14.0), 2.0), 0.85, 0.0, 0.3), Pattern::Noise { base: 90, var: 70 }), 1.8, 0.8, 0.0, 0.95)),
    // ---- cladding and streets (`[buildings]`) ----
    chem(th(frag(pat(sf(bears(holds(m("Sandstone", 2, MASONRY, 20, 0xc2a57c, 1400.0, "Sledgehammer · pipe bomb"), 8.0), 25.0), 0.88, 0.0, 0.16), Pattern::Blocks { size: 12, grout: 0xa38a66 }), 7), 2.0, 1.8, 900.0, 0.9), chem::SILICA),
    chem(th(frag(pat(sf(bears(m("Dark brick", 2, MASONRY, 8, 0x5a4038, 1600.0, "Sledgehammer"), 10.0), 0.85, 0.0, 0.14), Pattern::Courses { h: 3, len: 6, mortar: 0x8d857c }), 6), 1.9, 0.8, 800.0, 0.92), chem::SILICA),
    chem(th(frag(pat(sf(bears(m("Ceramic panel", 3, MASONRY, 20, 0xd9d8d2, 1500.0, "Sledgehammer · pipe bomb"), 25.0), 0.35, 0.0, 0.04), Pattern::Blocks { size: 20, grout: 0xa9a8a2 }), 7), 1.9, 1.2, 900.0, 0.9), chem::SILICA),
    chem(th(phase(glazed(sf(m("Tinted glass", 1, SOFT, 4, 0x4d6b74, 1400.0, "Crowbar or a bullet shatters it · torch melts it"), 0.04, 0.0, 0.0), 0.0, 0.0, 0.0), MOLTEN_GLASS), 0.84, 1.0, 0.0, 0.9), chem::SILICA),
    chem(worn(th(pat(sf(sheet(m("Zinc cladding", 3, METAL, 44, 0x3d434a, 1420.0, "Dents · bullets punch holes · torch cuts it"), 0.3, 1.2, 2, 6.0), 0.5, 0.7, 0.06), METAL_MOTTLE), 0.5, 45.0, 250.0, 0.6), 0.15, 0.2), chem::IRON),
    smooth(chem(th(frag(pat(sf(bears(m("Paving", 2, MASONRY, 10, 0x8f8d88, 1500.0, "Sledgehammer · picks"), 10.0), 0.88, 0.0, 0.16), Pattern::Blocks { size: 12, grout: 0x6d6b67 }), 6), 2.0, 1.4, 900.0, 0.9), chem::CARBONATE)),
    smooth(th(pat(sf(bears(m("Road paint", 2, MASONRY, 10, 0xc9c7bd, 900.0, "Road surface · breaks under blasts and picks"), 2.0), 0.75, 0.0, 0.2), Pattern::Noise { base: 100, var: 60 }), 1.8, 0.8, 0.0, 0.92)),
    // ---- rubble (`[rubble]`) ----
    th(frag(pat(sf(m("Rubble", 1, SOFT, 3, 0x8a8882, 1500.0, "What a broken building leaves · dig it with any tool"), 0.95, 0.0, 0.6), Pattern::Noise { base: 40, var: 210 }), 6), 1.8, 0.9, 0.0, 0.93),
    th(frag(pat(sf(m("Brick rubble", 1, SOFT, 3, 0x8c5743, 1500.0, "What a broken building leaves · dig it with any tool"), 0.95, 0.0, 0.6), Pattern::Noise { base: 40, var: 210 }), 6), 1.8, 0.9, 0.0, 0.93),
    th(frag(pat(sf(m("Pale rubble", 1, SOFT, 3, 0xbdb6a6, 1500.0, "What a broken building leaves · dig it with any tool"), 0.95, 0.0, 0.6), Pattern::Noise { base: 40, var: 210 }), 6), 1.8, 0.9, 0.0, 0.93),
    th(frag(pat(sf(m("Dark rubble", 1, SOFT, 3, 0x45444a, 1500.0, "What a broken building leaves · dig it with any tool"), 0.95, 0.0, 0.6), Pattern::Noise { base: 40, var: 210 }), 6), 1.8, 0.9, 0.0, 0.93),
]);

/// Largest span of any material; bounds how far a structural change can reach (intact generated metal: a 3 m ring
/// beam between mast legs holds a cut leg).
pub const MAX_SPAN: u8 = 64;
/// Span of an intact generated cell that is not metal (what the builders keep their spans under).
pub const INTACT_SPAN: u8 = 48;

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

/// Editable columns of `MATERIALS` (see `live`).
pub static KNOBS: [crate::live::Knob<Material>; 19] = {
    use crate::live::Knob;
    [
        Knob { name: "melt", get: |m| m.melt, set: |m, v| m.melt = v },
        Knob { name: "ignite", get: |m| m.ignite, set: |m, v| m.ignite = v },
        Knob { name: "fuel", get: |m| m.fuel, set: |m, v| m.fuel = v },
        Knob { name: "cap", get: |m| m.therm.cap, set: |m, v| m.therm.cap = v },
        Knob { name: "cond", get: |m| m.therm.cond, set: |m, v| m.therm.cond = v },
        Knob { name: "latent", get: |m| m.therm.latent, set: |m, v| m.therm.latent = v },
        Knob { name: "emis", get: |m| m.therm.emis, set: |m, v| m.therm.emis = v },
        Knob { name: "tier", get: |m| m.tier as f32, set: |m, v| m.tier = v.clamp(0.0, 255.0) as u8 },
        Knob { name: "frag", get: |m| m.frag as f32, set: |m, v| m.frag = v.clamp(0.0, 255.0) as u8 },
        Knob { name: "bounce", get: |m| m.bounce, set: |m, v| m.bounce = v },
        Knob { name: "tough", get: |m| m.tough, set: |m, v| m.tough = v },
        Knob { name: "absorb", get: |m| m.absorb, set: |m, v| m.absorb = v },
        Knob { name: "activity", get: |m| m.activity, set: |m, v| m.activity = v },
        Knob { name: "half_life", get: |m| m.half_life, set: |m, v| m.half_life = v },
        Knob { name: "shield", get: |m| m.shield, set: |m, v| m.shield = v },
        Knob { name: "sigma", get: |m| m.sigma, set: |m, v| m.sigma = v },
        Knob { name: "volts", get: |m| m.volts, set: |m, v| m.volts = v },
        Knob { name: "impact_j", get: |m| m.impact_j, set: |m, v| m.impact_j = v },
        Knob { name: "hold_t", get: |m| m.hold_t, set: |m, v| m.hold_t = v },
    ]
};
