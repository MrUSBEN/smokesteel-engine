//! Tool and ammo tables, and which tool can break which material (prototype `TOOLS`, `AMMO`, `canBreak`).

use crate::material::{class, material};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Melee,
    Beam,
    Throw,
    Place,
    Gun,
    /// Hold to spray (particle gun: the emitter picked in its radial menu).
    Spray,
    /// Click to spawn the object picked in its radial menu (object gun).
    Spawn,
    /// Click to delete what it points at (remover).
    Remove,
    /// Click to place the light or fog volume picked in its radial menu (light tool).
    Build,
}

#[derive(Clone, Copy, Debug)]
pub struct Tool {
    pub name: &'static str,
    pub price: i64,
    pub kind: Kind,
    pub range: f32,
    /// Cooldown after use (s).
    pub cd: f32,
    /// Effect radius (m).
    pub r: f32,
    /// Breaking power (material tier it can break).
    pub p: u8,
    /// Deepest dent (cells, before the metal's stiffness) and dent radius (cells).
    pub cap: f32,
    pub dr: f32,
    /// Fatigue per blow and surface wear per blow.
    pub fat: f32,
    pub wear: f32,
    /// Beam heating rate (kelvin per second on steel at the centre of the beam; see `thermal::REF_CAP`) and its flame
    /// temperature (°C), the hottest it can make anything.
    pub rate: f32,
    pub max_t: f32,
    /// Material classes a beam can heat (`material::class` bits; anything that burns is always heated): a torch flame
    /// spreads over masonry and only scorches it, the lance's oxygen-iron burn eats through anything.
    pub heats: u8,
    /// Fuse (s) for explosives.
    pub fuse: f32,
    pub desc: &'static str,
    /// Sold in the shop (sandbox tools are only handed out in sandbox mode).
    pub shop: bool,
}

const fn t(name: &'static str, price: i64, kind: Kind) -> Tool {
    Tool { name, price, kind, range: 0.0, cd: 0.0, r: 0.0, p: 0, cap: 0.0, dr: 0.0, fat: 0.0, wear: 0.0, rate: 0.0, max_t: 0.0, heats: 0, fuse: 0.0, desc: "", shop: true }
}

pub const CROWBAR: usize = 0;
pub const SLEDGE: usize = 1;
pub const TORCH: usize = 2;
pub const BOMB: usize = 3;
pub const CHARGE: usize = 4;
pub const LANCE: usize = 5;
pub const RIFLE: usize = 6;
/// Particle gun (was the water gun).
pub const HOSE: usize = 7;
pub const PGUN: usize = 7;
pub const OBJGUN: usize = 8;
pub const REMOVER: usize = 9;
pub const LIGHTER: usize = 10;
/// Shop row index for AP rounds (after the tools).
pub const AP_SHOP: usize = 11;
pub const NTOOLS: usize = 11;

pub static TOOLS: crate::live::LiveTable<Tool, NTOOLS> = crate::live::LiveTable::new([
    Tool { range: 2.5, r: 0.17, p: 1, cap: 3.0, dr: 5.0, fat: 0.06, wear: 1.5, desc: "Glass, wood and drywall. Dents metal up to 15 cm; only scratches armor. Splitting metal takes a very long time.", ..t("Crowbar", 0, Kind::Melee) },
    Tool { range: 2.8, r: 0.3, p: 2, cap: 6.0, dr: 9.0, fat: 0.16, wear: 3.0, desc: "Adds brick. Dents metal up to 30 cm. Keep hammering a dent and thin sheet eventually splits; plate and armor take far longer.", ..t("Sledgehammer", 150, Kind::Melee) },
    Tool { range: 1.7, cd: 0.05, r: 0.12, rate: 6000.0, max_t: 1550.0, heats: class::METAL | class::SOFT | class::GRAIN, desc: "Hold to heat metal until it melts (flame tops out at 1550 °C): sheet, mesh, rebar, steel plate. Armor (1650 °C) and vault steel (2400 °C) melt higher. Burns wood.", ..t("Blowtorch", 400, Kind::Beam) },
    Tool { cd: 0.9, fuse: 2.2, r: 0.85, p: 3, cap: 9.0, dr: 16.0, desc: "Thrown. Blows through brick and concrete. Bulges metal and rips thin sheet.", ..t("Pipe bomb", 900, Kind::Throw) },
    Tool { range: 2.3, cd: 1.2, fuse: 3.0, r: 1.05, p: 4, cap: 12.0, dr: 18.0, desc: "Stick it to a wall. Blows reinforced concrete, rips steel plate open, only a small tear in armor.", ..t("Breaching charge", 1800, Kind::Place) },
    Tool { range: 1.8, cd: 0.05, r: 0.15, rate: 5000.0, max_t: 3500.0, heats: 0xff, desc: "Heavy and slow to spool up, but burns at 3500 °C: melts anything, including armor and vault steel. Thick steel takes time.", ..t("Thermal lance", 4000, Kind::Beam) },
    Tool { range: 60.0, cd: 0.16, desc: "Hold to fire. FMJ holes glass, wood, mesh and thin sheet. AP rounds pierce steel plate and dent armor; a burst on one spot breaks through armor. R switches ammo.", ..t("Rifle", 300, Kind::Gun) },
    Tool { range: 6.0, desc: "Hold to spray. Hold right mouse (or Q) for the emitter wheel: water, honey, tar, ice cream, lava, molten metal, radioactive goo, sand, smoke.", ..t("Particle gun", 250, Kind::Spray) },
    Tool { range: 12.0, cd: 0.18, desc: "Click to spawn a loose object where you aim. Hold right mouse (or Q) to pick: ball, crate, vegetables.", shop: false, ..t("Object gun", 0, Kind::Spawn) },
    Tool { range: 30.0, cd: 0.15, desc: "Click to delete what you point at: lights, fog, objects, people, fluid. Hold right mouse (or Q) for voxel mode.", shop: false, ..t("Remover", 0, Kind::Remove) },
    Tool { range: 12.0, cd: 0.25, desc: "Click to place a light or a fog volume. Hold right mouse (or Q) to pick the kind, R to cycle its colour.", shop: false, ..t("Light tool", 0, Kind::Build) },
]);

pub const AP_PRICE: i64 = 1500;

#[derive(Clone, Copy, Debug)]
pub struct Ammo {
    pub name: &'static str,
    pub pc: u8,
    pub cap: f32,
    pub fat: f32,
    pub wear: f32,
    /// Wear a hit spalls off masonry too hard to punch through (a crater a few cm deep and wide per round).
    pub spall: f32,
}
pub const FMJ: Ammo = Ammo { name: "FMJ", pc: 2, cap: 2.0, fat: 0.1, wear: 2.0, spall: 6.0 };
pub const AP: Ammo = Ammo { name: "AP", pc: 4, cap: 4.0, fat: 0.5, wear: 3.0, spall: 8.0 };

/// Swing timing per tool: wind-up, strike, recover (s), hit-stop and camera kick.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub w: f32,
    pub s: f32,
    pub r: f32,
    pub stop: f32,
    pub kick: f32,
}
pub fn timing(tool: usize) -> Timing {
    match tool {
        0 => Timing { w: 0.08, s: 0.06, r: 0.2, stop: 0.05, kick: 0.025 },
        1 => Timing { w: 0.17, s: 0.08, r: 0.34, stop: 0.085, kick: 0.055 },
        3 => Timing { w: 0.14, s: 0.08, r: 0.25, stop: 0.0, kick: 0.0 },
        4 => Timing { w: 0.1, s: 0.1, r: 0.25, stop: 0.0, kick: 0.0 },
        _ => Timing { w: 0.1, s: 0.08, r: 0.25, stop: 0.0, kick: 0.0 },
    }
}

/// Can tool `t` with power `p` break material `m` outright?
pub fn can_break(t: usize, m: u8, p: u8) -> bool {
    let mt = material(m);
    if m == 0 || mt.tier == 0 || mt.tier >= 90 {
        return false;
    }
    match t {
        0 | 1 | 3 | 4 => mt.class & class::METAL == 0 && mt.tier <= p,
        2 => (mt.class & class::METAL != 0 && mt.melt <= TOOLS[2].max_t) || mt.burns,
        5 => true,
        7..=10 => false,
        _ => mt.glass,
    }
}

/// Surface wear needed to chip one voxel off.
pub fn chip_at(m: u8) -> f32 {
    let mt = material(m);
    mt.tier as f32 * 5.0 + if mt.class & class::METAL != 0 { 6.0 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::id::*;
    #[test]
    fn tool_tiers() {
        assert!(can_break(CROWBAR, GLASS, 1) && can_break(CROWBAR, WOOD, 1) && !can_break(CROWBAR, BRICK, 1));
        assert!(can_break(SLEDGE, BRICK, 2) && !can_break(SLEDGE, CONCRETE, 2));
        assert!(can_break(BOMB, CONCRETE, 3) && !can_break(BOMB, REINFORCED, 3));
        assert!(can_break(CHARGE, REINFORCED, 4) && !can_break(CHARGE, REBAR, 4));
        assert!(can_break(TORCH, THIN_SHEET, 0) && can_break(TORCH, STEEL_PLATE, 0) && !can_break(TORCH, ARMOR, 0) && !can_break(TORCH, VAULT_STEEL, 0));
        assert!(can_break(LANCE, VAULT_STEEL, 0) && !can_break(LANCE, GOLD, 0) && !can_break(LANCE, BEDROCK, 0));
    }
}

/// Editable columns of `TOOLS` (see `live`).
pub static KNOBS: [crate::live::Knob<Tool>; 6] = {
    use crate::live::Knob;
    [
        Knob { name: "range", get: |t| t.range, set: |t, v| t.range = v },
        Knob { name: "cooldown", get: |t| t.cd, set: |t, v| t.cd = v },
        Knob { name: "radius", get: |t| t.r, set: |t, v| t.r = v },
        Knob { name: "rate", get: |t| t.rate, set: |t, v| t.rate = v },
        Knob { name: "max_t", get: |t| t.max_t, set: |t, v| t.max_t = v },
        Knob { name: "fuse", get: |t| t.fuse, set: |t, v| t.fuse = v },
    ]
};
