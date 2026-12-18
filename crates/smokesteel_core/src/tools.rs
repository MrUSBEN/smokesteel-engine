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
    /// Click to launch a rocket (`rocket`): a physical projectile that flies on in the world wherever it goes.
    Launcher,
    /// Click to call in the event picked in its radial menu where you aim (`calls`: barrage, meteors, floods…).
    Call,
    /// Hold to cut a kerf where you aim, as deep as the head picked in its radial menu reaches (`cutter`).
    Cut,
    /// Click to fire or throw the blade picked in its radial menu (`slicer`): it cuts as far as its power lasts.
    Slicer,
}

use crate::math::{v3, V3};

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
    /// Beam heat: the power (W, real) the flame puts into what it touches, shared over the cells in its spot (most at the
    /// centre); its flame temperature (°C) and heat-transfer coefficient (W/m²K), so a cell near the flame temperature
    /// takes less (`q = min(share, h·A·(T_flame − T))`). See `heat::heat_at`.
    pub power: f32,
    pub flame_t: f32,
    pub flame_h: f32,
    /// Oxygen jet (agent `Jet` in `react::REACTIONS`): cells per second of what reacts with it (iron burns), shared over
    /// the spot like the power.
    pub jet: f32,
    /// Seconds to spool up to full power (0 = instant).
    pub spool: f32,
    /// What its flame gives off (`gas::GASES` species) and how much (litres per second): a torch burns acetylene
    /// into carbon dioxide, a lance's burning iron makes oxide smoke.
    pub exhaust: u8,
    pub exhaust_l: f32,
    /// Blast fireball: temperature (°C) and heat-transfer coefficient (W/m²K) it gives what is inside its radius for
    /// `fire::FIREBALL_S` seconds (explosives only).
    pub fire_t: f32,
    pub fire_h: f32,
    /// A flame tool's physical flame: where its nozzle is on the held model (view-model space), how long the flame is
    /// (m: it heats only what lies within it, most in the inner 60 %), and how far the arm reaches out past the rest
    /// pose to bring the flame to what is aimed at (m). Colours of the flame's core and sheath.
    pub tip: V3,
    pub flame_len: f32,
    pub reach: f32,
    pub core_col: u32,
    pub sheath_col: u32,
    /// Gas gun: the air speed (m/s) its jet leaves the nozzle at, like a leaf blower's (wind pushes what it meets by
    /// its dynamic pressure, ½ρv²); the gas it sprays comes out at `exhaust_l` litres per second.
    pub wind: f32,
    /// Handed out in the sandbox (false: found in the world, like the pickaxe).
    pub given: bool,
    /// Fuse (s) for explosives.
    pub fuse: f32,
    pub desc: &'static str,
    /// Sold in the shop (sandbox tools are only handed out in sandbox mode).
    pub shop: bool,
    /// How finely it breaks what it hits (WORLD-REWORK §5 near field): 0 precise (5 cm: exact holes, fine cracks), 1 area
    /// (blasts: a rough hole in 20 cm blocks, a few material-sized chunks thrown out, the rest dust).
    pub detail: u8,
}

const fn t(name: &'static str, price: i64, kind: Kind) -> Tool {
    Tool { name, price, kind, range: 0.0, cd: 0.0, r: 0.0, p: 0, cap: 0.0, dr: 0.0, fat: 0.0, wear: 0.0, power: 0.0, flame_t: 0.0, flame_h: 0.0, jet: 0.0, spool: 0.0, exhaust: crate::gas::NO_GAS, exhaust_l: 0.0, fire_t: 0.0, fire_h: 0.0, tip: V3::ZERO, flame_len: 0.0, reach: 0.0, core_col: 0, sheath_col: 0, wind: 0.0, given: true, fuse: 0.0, desc: "", shop: true, detail: 0 }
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
pub const GASGUN: usize = 11;
pub const PICKAXE: usize = 12;
pub const RPG: usize = 13;
pub const RADIO: usize = 14;
pub const CUTTER: usize = 15;
pub const SLICER: usize = 16;
/// Flamethrower: a jet of burning fuel (`sandbox::FLAMER_EMIT`).
pub const FLAMER: usize = 17;
/// Remote charges: planted without a fuse, set off together as a timed chain (`actions::REMOTE_SIZES`).
pub const REMOTE: usize = 18;
pub const AP_SHOP: usize = 19;
pub const NTOOLS: usize = 19;

pub static TOOLS: crate::live::LiveTable<Tool, NTOOLS> = crate::live::LiveTable::new([
    Tool { range: 2.5, r: 0.17, p: 1, cap: 3.0, dr: 5.0, fat: 0.06, wear: 1.5, desc: "Glass, wood and drywall. Dents metal up to 15 cm; only scratches armor. Splitting metal takes a very long time.", ..t("Crowbar", 0, Kind::Melee) },
    Tool { range: 2.8, r: 0.3, p: 2, cap: 6.0, dr: 9.0, fat: 0.16, wear: 3.0, desc: "Adds brick. Dents metal up to 30 cm. Keep hammering a dent and thin sheet eventually splits; plate and armor take far longer.", ..t("Sledgehammer", 150, Kind::Melee) },
    Tool { range: 2.0, cd: 0.05, r: 0.12, tip: v3(0.0, 0.03, -0.43), flame_len: 0.25, reach: 0.8, core_col: 0x9fd4ff, sheath_col: 0x3f6bff, power: 60000.0, flame_t: 1800.0, flame_h: 2000.0, jet: 3.0, exhaust: crate::gas::gas::CO2, exhaust_l: 2.4, desc: "Oxy-fuel torch: its flame (about 1800 °C where it spreads over the work) preheats iron and steel until they burn in its oxygen jet: sheet, mesh, rebar, bars, steel plate. Melts glass and brass, fuses sand, burns wood. Stainless armor and vault alloy don't burn and shed the flame's heat; masonry only glows. Copper conducts it all away.", ..t("Blowtorch", 400, Kind::Beam) },
    Tool { detail: 1, cd: 0.9, fuse: 2.2, r: 0.85, p: 3, cap: 9.0, dr: 16.0, fire_t: 1400.0, fire_h: 4000.0, desc: "Thrown. Blows through brick and concrete. Bulges metal and rips thin sheet.", ..t("Pipe bomb", 900, Kind::Throw) },
    Tool { detail: 1, range: 2.3, cd: 1.2, fuse: 3.0, r: 1.05, p: 4, cap: 12.0, dr: 18.0, fire_t: 1600.0, fire_h: 5000.0, desc: "Stick it to a wall. Blows reinforced concrete, rips steel plate open, only a small tear in armor.", ..t("Breaching charge", 1800, Kind::Place) },
    Tool { range: 2.5, cd: 0.05, r: 0.15, tip: v3(0.0, 0.0, -0.88), flame_len: 0.3, reach: 0.7, core_col: 0xfff6dc, sheath_col: 0xff6a10, power: 140000.0, flame_t: 4000.0, flame_h: 20000.0, jet: 6.0, spool: 0.6, exhaust: crate::gas::gas::SMOKE, exhaust_l: 3.0, desc: "Heavy and slow to spool up: a 4000 °C flame with over ten times the torch's power. Melts anything, including armor, vault steel and concrete. Thick steel takes time.", ..t("Thermal lance", 4000, Kind::Beam) },
    Tool { range: 60.0, cd: 0.16, desc: "Hold to fire. FMJ holes glass, wood, mesh and thin sheet. AP rounds pierce steel plate and dent armor; a burst on one spot breaks through armor. R switches ammo.", ..t("Rifle", 300, Kind::Gun) },
    Tool { range: 6.0, desc: "Hold to spray. Hold right mouse (or Q) for the emitter wheel: water, honey, tar, ice cream, lava, molten metal, radioactive goo, sand, smoke.", ..t("Particle gun", 250, Kind::Spray) },
    Tool { range: 12.0, cd: 0.18, desc: "Click to spawn a loose object where you aim. Hold right mouse (or Q) to pick: ball, crate, vegetables.", shop: false, ..t("Object gun", 0, Kind::Spawn) },
    Tool { range: 30.0, cd: 0.15, desc: "Click to delete what you point at: lights, fog, objects, people, fluid. Hold right mouse (or Q) for voxel mode.", shop: false, ..t("Remover", 0, Kind::Remove) },
    Tool { range: 12.0, cd: 0.25, desc: "Click to place a light or a fog volume. Hold right mouse (or Q) to pick the kind, R to cycle its colour.", shop: false, ..t("Light tool", 0, Kind::Build) },
    Tool { range: 8.0, wind: 90.0, tip: v3(0.0, 0.0, -0.51), exhaust_l: 60.0, desc: "Hold to blow. Wind pushes loose things, fluids and gas without harming them; hold right mouse (or Q) to spray a gas instead (each has its own tint).", shop: false, ..t("Gas gun", 0, Kind::Spray) },
    Tool { range: 2.4, r: 0.12, p: 3, cap: 2.0, dr: 3.0, fat: 0.04, wear: 1.0, desc: "Mines rock and ore: what it breaks off comes away as pieces to pick up (E). Chips brick and concrete.", shop: false, given: false, ..t("Pickaxe", 0, Kind::Melee) },
    Tool { detail: 1, range: 1000.0, cd: 1.8, r: 1.3, p: 4, cap: 12.0, dr: 18.0, fire_t: 1600.0, fire_h: 5000.0, desc: "Click to launch. Hold right mouse (or Q) to pick the warhead: RPG rocket (rips steel plate where it hits, bends it around), HE missile (wider), bunker buster (bends and tears armour), heavy missile (bends even vault steel). Every blast also fatigues the metal it reaches: hit the same beam again and it gives sooner. It flies on its own motor anywhere in the world; its smoke trail hangs, then thins out.", ..t("RPG", 2500, Kind::Launcher) },
    Tool { range: 2000.0, cd: 0.6, desc: "Field radio: click to call in what you picked where you aim, up to 2 km away. Hold right mouse (or Q) to pick: artillery barrage, meteor shower, water or lava flood, firestorm, junk drop. R changes the size. The ring (or the column for floods) shows where it lands.", shop: false, ..t("Field radio", 0, Kind::Call) },
    Tool { range: 2.5, desc: "Hold to cut a 5 cm slot where you aim; sweep to draw the cut. Hold right mouse (or Q) to pick the head: angle grinder (6 cm, metal and wood), plasma cutter (15 cm, any metal, fast), diamond saw (35 cm, concrete, stone and brick), water jet (80 cm, anything, slow), wire saw (2.5 m, anything, slowest). What the cut frees falls.", shop: false, ..t("Cutter", 0, Kind::Cut) },
    Tool { range: 60.0, cd: 0.45, p: 5, desc: "Click to fire or throw a blade. Hold right mouse (or Q) to pick: plasma slicer (an energy bolt that cuts a wide slot through anything until its power is spent, then fizzles), disc (a big spinning blade: slices through wood and people, takes limbs, sticks in what it cannot cut), spear (heavy, arcs, punches deep through soft things and sticks). Each cuts as far as the power it has left.", shop: false, ..t("Blade launcher", 0, Kind::Slicer) },
    Tool { range: 18.0, desc: "Hold to throw a jet of burning fuel up to ~18 m. It sticks where it lands and burns about seven seconds at 900 °C: wood, furniture, grass and people catch; masonry and steel only heat. Water doesn't put the fuel out.", ..t("Flamethrower", 1200, Kind::Spray) },
    Tool { detail: 1, range: 3.0, cd: 0.35, r: 1.05, p: 4, cap: 12.0, dr: 18.0, fire_t: 1600.0, fire_h: 5000.0, desc: "Plant as many as you like (click a wall, column or floor), then press R: they go off one after another in the order you planted them, a fifth of a second apart, for controlled demolition. Hold right mouse (or Q) to pick the size: breaching (1 m), demolition (2.5 m), building charge (5 m).", ..t("Remote charges", 2500, Kind::Place) },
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
        0 | 1 | 3 | 4 | 12 | 13 | REMOTE => mt.class & class::METAL == 0 && mt.tier <= p,
        // what the torch cuts: what burns in its jet or in air
        2 => mt.chem & crate::material::chem::IRON != 0 || mt.burns,
        5 => true,
        7..=11 => false,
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
pub static KNOBS: [crate::live::Knob<Tool>; 15] = {
    use crate::live::Knob;
    [
        Knob { name: "range", get: |t| t.range, set: |t, v| t.range = v },
        Knob { name: "flame_len", get: |t| t.flame_len, set: |t, v| t.flame_len = v },
        Knob { name: "reach", get: |t| t.reach, set: |t, v| t.reach = v },
        Knob { name: "wind", get: |t| t.wind, set: |t, v| t.wind = v },
        Knob { name: "cooldown", get: |t| t.cd, set: |t, v| t.cd = v },
        Knob { name: "radius", get: |t| t.r, set: |t, v| t.r = v },
        Knob { name: "power", get: |t| t.power, set: |t, v| t.power = v },
        Knob { name: "flame_t", get: |t| t.flame_t, set: |t, v| t.flame_t = v },
        Knob { name: "fuse", get: |t| t.fuse, set: |t, v| t.fuse = v },
        Knob { name: "flame_h", get: |t| t.flame_h, set: |t, v| t.flame_h = v },
        Knob { name: "jet", get: |t| t.jet, set: |t, v| t.jet = v },
        Knob { name: "spool", get: |t| t.spool, set: |t, v| t.spool = v },
        Knob { name: "fire_t", get: |t| t.fire_t, set: |t, v| t.fire_t = v },
        Knob { name: "fire_h", get: |t| t.fire_h, set: |t, v| t.fire_h = v },
        Knob { name: "detail", get: |t| t.detail as f32, set: |t, v| t.detail = v.round().clamp(0.0, 1.0) as u8 },
    ]
};
