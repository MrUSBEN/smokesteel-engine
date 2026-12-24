//! The whole Vault Toy game state and its frame step: world, loose bodies, heat, fluids, player, tools,
//! economy and the feel ("juice") values the renderer reads. A 1:1 port of the prototype's frame loop.
//! Everything is headless: the app feeds input in and draws what is here.


use crate::bodies::Body;
use crate::fluids::{Smoke, Water};
use crate::fx::Fx;
use crate::level::Exhibit;
use crate::math::{v3, Quat, V3};
use crate::player::Player;
use crate::sheet::Sheets;
use crate::stability::{Region, Stability};
use crate::tools::{timing, Kind, TOOLS};
use crate::world::World;

/// Keys the game reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    W,
    A,
    S,
    D,
    Space,
    C,
    Shift,
    V,
    E,
    F,
    R,
    /// Build mode (the app's; F2 too).
    B,
    /// Tool shop.
    T,
    Esc,
    /// Inventory.
    Tab,
    /// Hold: radial menu of the held tool's options.
    Q,
    /// Legacy flashlight key (now F).
    L,
    Digit(u8),
    Left,
    Right,
    Up,
    Down,
    /// Holster the tool (bare hands) or take it out.
    H,
    /// Fly (no gravity, no collision; wheel sets the speed).
    N,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintKind {
    Plain,
    Bad,
    Good,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cross {
    Normal,
    Hit,
    Bad,
    Grab,
}

/// Held pieces: radians of turn per pixel of mouse while R is down, and the longest R press (s) that counts as a tap.
const TURN_K: f32 = 0.006;
const TAP_R: f32 = 0.25;

#[derive(Clone, Copy, Debug)]
pub struct Swing {
    pub t: f32,
    pub tool: usize,
    pub kind: Kind,
    pub done: bool,
    pub hit: bool,
}

pub struct Bomb {
    pub p: V3,
    pub v: V3,
    pub fuse: f32,
    pub beep: f32,
    pub spin: V3,
    pub rot: V3,
}

pub struct Charge {
    pub body: Option<u32>,
    pub lp: V3,
    pub ln: V3,
    pub wp: V3,
    pub wn: V3,
    pub fuse: f32,
    pub beep: f32,
    /// Planted on a sheet: (cell, normal) so the blast pushes that sheet directly.
    pub metal: Option<crate::raycast::Hit>,
    /// Stuck on a person: (character id, part, point and normal in that part's frame); it rides the part as they
    /// walk, fall or come apart.
    pub on_char: Option<(u32, usize, V3, V3)>,
    pub led_on: bool,
    /// A remote charge (its `actions::REMOTE_SIZES` row): no fuse until R sets the chain off.
    pub remote: Option<u8>,
}

/// Seconds a tracer is seen.
pub const TRACER_S: f32 = 0.16;

/// A shot's path, seen as a short bright streak flying along it and a thread of smoke left behind.
pub struct Tracer {
    pub a: V3,
    pub b: V3,
    /// Seconds left of `TRACER_S`.
    pub t: f32,
    pub ap: bool,
}

pub struct Held {
    pub body: u32,
    /// Grab point in body space.
    pub lp: V3,
    pub dist: f32,
    pub heavy: bool,
    pub far: f32,
    /// Orientation relative to the view's heading when grabbed (a hand keeps what it holds the way it took it).
    pub rel: Quat,
    /// The wrist: extra turn on top of `rel`, in the view's heading frame (hold R and move the mouse).
    pub turn: Quat,
    /// While R is down: how long (s) and how much the mouse moved (px) — a short still tap stands it upright.
    pub r_t: f32,
    pub r_moved: f32,
}

/// A dynamic light: a point light, or a spot light when `cone` > 0 (cosine of its half angle) along `dir`.
/// `kind` 1 is an area light: a glowing square `size` across facing `dir`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Light {
    pub pos: V3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub dir: V3,
    pub cone: f32,
    pub kind: u8,
    pub size: f32,
    /// Lasts (a placed lamp, the flashlight): shadowed at once instead of after the settle wait for brief flashes.
    pub steady: bool,
}

/// "+$120 gold" pop-ups.
pub struct Pop {
    pub text: String,
    pub t: f32,
}

/// Seconds to wait before the next support check per millisecond the last one took (with 0.09 s at least, 0.4 s
/// at most).
/// Seconds of wait before the next support check per column the last one covered (deterministic: work, not time).
const STAB_GAP: f32 = 4e-6;
/// Most unsupported cells broken off per tick in a big world (`Game::drain_detach`).
pub const DETACH_CELLS: usize = 150_000;
/// What breaking off one component costs beside its cells, in cells: 2,600 crumbs of a rocket hit (10 cells each) were
/// 41 ms in one frame by cells alone; they fall a frame or a few later instead. (Work, never the clock: replays.)
pub const DETACH_EACH: usize = 600;
/// Sim ticks between taking a support check's copy of the world and applying what it found (the solve runs on a
/// worker meanwhile; applied on exactly this tick whatever the worker's speed, so replays match).
pub const STAB_DELAY: u64 = 6;
/// Cells of support check a worker gets through per tick (generating fresh pages included), for its landing tick.
const STAB_CELLS_PER_TICK: usize = 400_000;
/// At most this many ticks added for a big box (0.25 s at 60 Hz).
const STAB_EXTRA_MAX: u64 = 15;

/// A support check running on a worker: the tick its result is applied, and where it comes back (the solver with
/// its updated costs, and the unsupported components).
pub(crate) struct StabJob {
    due: u64,
    rx: std::sync::mpsc::Receiver<(Stability, Vec<Vec<usize>>)>,
    got: Option<(Stability, Vec<Vec<usize>>)>,
}

impl StabJob {
    /// Whether the worker is done (takes its result if it is).
    fn ready(&mut self) -> bool {
        if self.got.is_none() {
            if let Ok(v) = self.rx.try_recv() {
                self.got = Some(v);
            }
        }
        self.got.is_some()
    }
    fn wait(self) -> Option<(Stability, Vec<Vec<usize>>)> {
        self.got.or_else(|| self.rx.recv().ok())
    }
}

/// Whether a big-world support check may land late (set by the app: a game running against the clock; tests step
/// faster than the worker and keep the fixed tick).
pub static STAB_LATE_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);


/// Per-system timings of the last `Game::step` in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Prof {
    pub total: f32,
    /// Player movement and the held tool (beams, sprays, swings, shots).
    pub tools: f32,
    pub explosives: f32,
    pub bodies: f32,
    pub heat: f32,
    pub water: f32,
    /// Part of `water`: liquid columns (floods, lakes, lava flows).
    pub cols: f32,
    /// Parts of `water`: the particle solver, and settling (heat traded, buoyancy, fluids in columns, absorbing).
    pub wsolve: f32,
    pub wsettle: f32,
    pub smoke: f32,
    pub stability: f32,
    pub fx: f32,
    /// People: animation, ragdolls, bleeding.
    pub chars: f32,
    /// Blood droplets and decals.
    pub blood: f32,
    /// Parts of `smoke`: the gas grid with its haze, and the soft bodies.
    pub gas: f32,
    pub softs: f32,
    /// Parts of `heat`: conduction (world, pieces, contacts) and fire.
    pub therm: f32,
    pub fire: f32,
}

impl Prof {
    /// (name, ms) per system, for logs.
    pub fn rows(&self) -> Vec<(&'static str, f32)> {
        vec![
            ("tools", self.tools),
            ("explosives", self.explosives),
            ("bodies", self.bodies),
            ("heat", self.heat),
            ("water", self.water),
            ("cols", self.cols),
            ("wsolve", self.wsolve),
            ("wsettle", self.wsettle),
            ("smoke", self.smoke),
            ("stability", self.stability),
            ("fx", self.fx),
            ("chars", self.chars),
            ("blood", self.blood),
            ("gas", self.gas),
            ("softs", self.softs),
            ("therm", self.therm),
            ("fire", self.fire),
        ]
    }
}

pub struct Game {
    pub world: World,
    pub sheets: Sheets,
    pub stab: Stability,
    pub exhibits: Vec<Exhibit>,
    pub bodies: Vec<Body>,
    pub next_body: u32,
    /// Heat content of voxels away from the world temperature (see `thermal`).
    pub heat: crate::thermal::CellMap<f32>,
    /// World cells part-way through melting (still solid, latent heat going in) and how far (0..1): kept by the
    /// thermal step so the renderer does not walk the whole heat list for them.
    pub melting: crate::thermal::CellMap<f32>,
    /// World temperature (°C): what everything not listed in `heat` is at, and what hot and cold things drift to.
    pub ambient: f32,
    /// Wind (m/s, world axes): far gas and smoke drift with it (`farsim.rs`); weather sets it each step.
    pub wind: V3,
    /// Weather and fog (`weather.rs`).
    pub weather: crate::weather::Weather,
    /// Buoyancy (`buoyancy.rs`): fluid columns, bodies floating.
    pub buoy: crate::buoyancy::Buoy,
    /// Navigation counters: paths planned, steps taken back.
    pub nav_plans: u32,
    pub nav_blocked: u32,
    /// Player health (`combat.rs`): points, seconds since the last hurt, where it came from, seconds left down,
    /// nobody can hurt the player (`god`), and NPC shots fired / hits.
    pub pl_hp: f32,
    pub pl_hurt_t: f32,
    pub pl_hit_dir: V3,
    pub pl_down: f32,
    pub god: bool,
    pub npc_shots: u32,
    pub npc_hits: u32,
    /// Blows NPCs struck at the player (close in).
    pub npc_strikes: u32,
    pub(crate) therm_t: f32,
    /// Thermal ticks run (far heat steps on some of them: `thermal::heat_stride`).
    pub(crate) therm_n: u32,
    /// Mid and far heat stride multiplier from the hot-cell budget (1 = no stretch).
    pub therm_mul: u32,
    /// World cells the last thermal tick stepped (pieces are added in `thermal_bodies`).
    pub therm_stepped: usize,
    /// The bulk switch (`attention::Eye::bulk`).
    pub bulk: bool,
    /// Fire sound level (smoothed, fades out when the fire does) and where it is heard from.
    pub fire_loud: f32,
    pub fire_ear: V3,
    /// The contact pass of the last thermal tick, still to run (it runs a frame after the rest: see `update_thermal`).
    pub(crate) contact_due: bool,
    /// Unsupported components waiting to break off (`drain_detach`).
    pub detach_q: std::collections::VecDeque<Vec<usize>>,
    /// Huge ones (`Game::drain_coarse`).
    pub coarse_q: std::collections::VecDeque<crate::coarse::Comp>,
    pub(crate) lifted: std::collections::VecDeque<crate::coarse::Lifted>,
    /// Resting pieces found hanging and woken (`wake_unsupported`), since the start.
    pub prof_hover: u64,
    /// Support on bricks (`coarse.rs`): big unsupported components found without the 5 cm solve.
    pub coarse: crate::coarse::Coarse,
    /// Weight against strength of damaged structures (`load.rs`).
    pub loads: crate::load::Loads,
    /// Coarse pieces made so far (`detach_coarse`).
    pub coarse_made: u64,
    /// How many columns the last support check covered: see `STAB_GAP`.
    pub(crate) stab_work: f32,
    /// The last support check left some of its changes for the next one.
    pub(crate) stab_more: bool,
    /// The last changed boxes (big world): a check of one part of a cut has to see the other parts (`Coarse::find`).
    pub(crate) stab_recent: std::collections::VecDeque<[i32; 6]>,
    /// Blasts waiting for a tick with room (centre in global metres, tool, radius, metal strength, tier), and what
    /// this tick's blasts cost so far (`damage::BLAST_WORK`).
    pub(crate) blast_q: std::collections::VecDeque<(V3, usize, f32, f32, u8)>,
    /// Later stages of big blasts that went off (`damage::Stage`), one a tick.
    pub(crate) blast_stages: std::collections::VecDeque<crate::damage::Stage>,
    /// Tick a falling piece last smashed into a building (`smash_built`).
    pub(crate) smash_at: u64,
    /// When the collapse going on began (`ends.rs`).
    pub(crate) chain_at: Option<f32>,
    pub(crate) chain_quiet: f32,
    /// This tick already holds a heavy job (a stage of a big blast, a huge piece breaking off): the others wait, at
    /// most `HEAVY_WAIT` ticks (`heavy_wait`: how many they have).
    pub heavy: bool,
    pub(crate) heavy_wait: u8,
    pub(crate) blast_work: f32,
    /// The support check in flight (`self.stab` is with it until it lands).
    pub(crate) stab_job: Option<StabJob>,
    /// Sim ticks since the start (one per `step`); commands are stamped with it.
    pub tick: u64,
    /// The seed this game was made with (replays start from it).
    pub seed: u64,
    /// Commands being recorded (`input.rs`).
    pub recording: Option<crate::input::Recording>,
    /// Commands for players this game does not hold yet (dropped).
    pub foreign_cmds: u32,
    pub wear: crate::thermal::FixMap<usize, f32>,
    pub fx: Fx,
    pub smoke: Smoke,
    pub water: Water,
    /// Big amounts of liquid as columns (`columns`): floods, lakes a crater opens, lava flows.
    pub cols: crate::columns::Columns,
    /// Fluid sources (the fluid lab's taps); drains live on `water`.
    pub taps: Vec<crate::fluids::Tap>,
    /// People in the level, blood droplets and splats.
    pub chars: Vec<crate::character::Character>,
    pub next_char: u32,
    pub blood: crate::fluids::Blood,
    /// Inventory and quick bar; items lying in the world; doors and lids.
    pub inv: crate::interact::Inventory,
    pub items: Vec<crate::interact::WorldItem>,
    pub hinges: Vec<crate::interact::Hinge>,
    /// The selected quick-bar slot holds a tool (false: an item such as a key, or nothing).
    pub armed: bool,
    /// Tool put away: bare hands even with a tool in the selected slot (see `hands`).
    pub holstered: bool,
    /// A punch or throw showing (s left), and how long the current grab has been held (charges a throw).
    pub punch_t: f32,
    /// Seconds since the last round of gas haze puffs (see `gasgun`).
    pub haze_t: f32,
    pub throw_charge: f32,
    /// Left button held while holding something bare-handed: winding up a throw (released, it flies).
    pub throw_charging: bool,
    pub inv_open: bool,
    pub flashlight: bool,
    pub pl: Player,
    pub keys: std::collections::HashSet<Key>,

    pub now: f32,
    pub stab_t: f32,
    pub last_boom: Option<(V3, f32, f32)>,
    pub snd_budget: f32,
    pub held: Option<Held>,

    pub cur: usize,
    pub cd: f32,
    pub firing: bool,
    pub beam_on: bool,
    /// Water gun: spraying this frame, and the fractional particle carry.
    pub spray_on: bool,
    /// Debug fires (position, seconds left): flames and a soot column, from the console or test scripts.
    pub debug_fires: Vec<(V3, f32)>,
    /// Burning world voxels (cell -> fuel seconds left), see `fire.rs`.
    pub fires: crate::thermal::CellMap<f32>,
    /// World cells formed by a process (see `cast.rs`) and when.
    pub cast: crate::thermal::FixMap<usize, f32>,
    pub cast_t: f32,
    pub fire_t: f32,
    pub fire_scan: usize,
    /// Over budget: the burning cells in cell order, taken `fire::BUDGET` at a time from `fire_scan` and sorted
    /// again once per pass (not every tick).
    pub fire_order: Vec<usize>,
    /// Far burning cells waiting to be resolved (attention `Far`), rebuilt every `fire::CLASS_EVERY` fire ticks.
    pub fire_far: Vec<usize>,
    pub fire_class_n: u32,
    pub(crate) fire_turn: u64,
    /// What the far queues finished (F3 budget panel) and the stand-in plumes of far fires.
    pub resolved: crate::attention::Resolved,
    pub plumes: Vec<crate::attention::Plume>,
    /// Smoke columns of a big near fire (its smoke skips the gas grid), and whether the fire counts as big now.
    pub fire_cols: Vec<crate::fire::FireCol>,
    /// Every fire ends 10–20 s after it started (`fireclock.rs`).
    pub fire_clock: crate::fireclock::FireClock,
    pub(crate) ends: crate::ends::Clocks,
    /// Air of enclosed rooms (fire oxygen; see `roomair`).
    pub rooms: crate::roomair::RoomAir,
    /// Fires burning as 1 m blocks (see `blockfire`).
    pub blocks: crate::blockfire::BlockFires,
    /// Soot/steam litres not yet drawn as a puff (`emit_gas`).
    pub vapour_l: f32,
    pub fire_big: bool,
    /// Spectacles running (`bigevent.rs`) and scar boxes (global cells) the renderer has not rebuilt yet.
    pub shows: Vec<crate::bigevent::Show>,
    /// Fires a big event set in its burn ring, lit a few each step (finding each one's ground costs ~2 ms).
    pub blast_fires: Vec<V3>,
    pub scar_boxes: Vec<([i32; 3], [i32; 3])>,
    /// Where rubble heaps changed (the renderer meshes those chunks again).
    pub heap_boxes: Vec<([i32; 3], [i32; 3])>,
    pub rubble: crate::rubble::Rubble,
    pub fire_lights: Vec<(V3, f32)>,
    pub crackle_t: f32,
    /// How long each part of the last `step` took (ms), for the performance overlay.
    pub prof: Prof,
    /// When `Some`, the player's commands (no mouse look) are collected here with the game time (developer log).
    pub cmd_log: Option<Vec<(f32, crate::input::Cmd)>>,
    /// Edit mode: undo/redo history, clipboard, mirror (`edit.rs`).
    pub edits: crate::edit::Edits,
    /// Buildings placed while playing (edit mode, `buildings.rs`), by id; None = removed.
    pub buildings: Vec<Option<crate::buildings::Plan>>,
    pub(crate) spray_acc: f32,
    pub money: i64,
    pub shown_money: f32,
    pub money_bump: f32,
    pub sandbox: bool,
    pub ap_owned: bool,
    pub ammo_ap: bool,
    pub owned: [bool; crate::tools::NTOOLS],
    /// Sandbox: each tool's radial-menu choice, the open menu, the light tool's colour, placed lights and fog.
    pub opt: [usize; crate::tools::NTOOLS],
    pub radial: Option<crate::sandbox::Radial>,
    pub light_col: usize,
    /// Particle gun flow (`sandbox::FLOWS` row): jet, pour, or lay on the surface.
    pub pg_flow: usize,
    /// Laying: the spot being laid on and when it was last laid (it follows the aim slowly; see `emit_tick`).
    pub lay_spot: Option<(V3, f32)>,
    /// Awake bodies' poses at the start of the frame (see `carry`).
    pub carry_prev: Vec<crate::carry::Pose>,
    pub lamps: Vec<crate::sandbox::Lamp>,
    pub fogs: Vec<crate::sandbox::FogBox>,
    pub(crate) sand_t: f32,
    pub bombs: Vec<Bomb>,
    /// Rockets in flight and smoke puffs (global metres: they live in the world, not the window; see `rocket`).
    pub rockets: Vec<crate::rocket::Rocket>,
    /// Blades in flight or stuck (`slicer`).
    pub slicers: Vec<crate::slicer::Slicer>,
    pub puffs: Vec<crate::rocket::Puff>,
    /// Detail governor: quality knobs, budgets, pool ceilings (`governor`).
    pub gov: crate::governor::Governor,
    /// Field radio calls running (`calls`), and the size step the radio is set to.
    pub calls: Vec<crate::calls::Call>,
    pub call_size: usize,
    /// Pieces broken off the world in the current burst: (start time, count) — `bodies::PIECES_PER_EVENT`.
    pub piece_burst: (f32, u32),
    /// Far blasts waiting for a window move to finish before they edit the store.
    pub far_blasts: Vec<(V3, usize)>,
    pub charges: Vec<Charge>,
    /// Cars (`vehicle.rs`) and the one the player drives.
    pub vehicles: Vec<crate::vehicle::Vehicle>,
    pub driving: Option<usize>,
    /// Trees and bushes round the player (`vegetation.rs`).
    pub veg: crate::vegetation::Vegetation,
    /// Residents on routines (`routines.rs`; their clock is `weather.now.hour`).
    pub people: crate::routines::People,
    pub tracers: Vec<Tracer>,

    pub hint: String,
    pub hint_kind: HintKind,
    pub hint_t: f32,
    pub look_text: String,
    look_key: String,
    pub cross: Cross,
    pub cross_t: f32,
    pub pops: Vec<Pop>,

    pub trauma: f32,
    pub kick_p: f32,
    pub kick_y: f32,
    pub fov_k: f32,
    pub stop_t: f32,
    pub recoil: f32,
    pub sway_x: f32,
    pub sway_y: f32,
    pub pose: [f32; 6],
    pub swing: Option<Swing>,
    pub lance_spool: f32,
    /// The cutter's cut in progress (`cutter`).
    pub cut: crate::cutter::CutState,
    pub beam_end: V3,
    /// How far the arm has reached out past its rest pose to bring a flame tool's flame to what is aimed at (m; less
    /// than 0 pulls it back from something close), and whether the flame touches anything.
    pub arm_ext: f32,
    pub flame_contact: bool,
    /// Where the hand holding a flame tool is (camera space, smoothed) and how far along the aim the flame is pointed
    /// (m from the eye: what is aimed at, or as far as it could reach).
    pub arm_grip: V3,
    pub flame_aim_t: f32,
    /// Velocity a beam's gas jet gives the melt it makes (zero outside `heat_at`): the melt is blown out of the kerf.
    pub(crate) melt_push: V3,
    /// Debug: systems held still (`probe::sys` bits) and the event log.
    pub frozen: u32,
    /// Optional sims that run, a bit per `detail::DETAILS` row (`set_detail`).
    pub(crate) detail: u32,
    /// Fire cells off: when the last cell set alight was handed to its block (`fires_to_blocks`).
    pub(crate) fires_clear: f32,
    /// Which reading of the project's `detail` line this game runs (0: none yet; kept by the app).
    pub detail_ver: u32,
    pub events: crate::probe::Events,
    /// Gases in the air (see `gas`) and water in solids (see `moisture`).
    pub gas: crate::gas::GasGrid,
    pub moist: crate::moisture::Moisture,
    pub rad: crate::radiation::Radiation,
    pub elec: crate::electric::Electric,
    pub softs: crate::soft::Softs,
    /// Partly reacted cells (see `react`).
    pub reacting: crate::react::Progress,
    /// Beam stall watch: when the aimed cell's temperature was last sampled, and what it was (see `beam_tick`).
    pub beam_watch: (f32, f32),
    pub beam_hint_t: f32,
    pub flash: Light,
    pub torch: Light,
    pub muzzle: Light,
    /// Water-on-hot-metal sizzle limiter and the beam hiss level/frequency for the app's audio.
    pub sizzle_t: f32,
    pub hiss: (f32, f32),

    pub cam_pos: V3,
    pub cam_dir: V3,
    pub cam_q: Quat,
    pub fov: f32,
    /// Mouse look sensitivity multiplier (settings).
    pub mouse_k: f32,
    /// Field of view before kicks and zoom (settings).
    pub base_fov: f32,
    /// View-model transform relative to the camera (position, rotation).
    pub vm_pos: V3,
    pub vm_q: Quat,
    /// Moving things as they were before the last tick, for drawing between ticks (`present.rs`).
    pub prev: Option<crate::present::Snap>,

    pub playing: bool,
    pub started: bool,
    pub shop_open: bool,
    pub paused_title: Option<String>,
    /// Big-world sandbox: the sparse store the active window streams from (`outskirts.rs`); None in the test room.
    pub outskirts: Option<Box<crate::outskirts::Outskirts>>,
}

pub const FOV: f32 = 72.0;
pub const REST: [f32; 6] = [0.3, -0.26, -0.45, 0.0, 0.0, 0.0];

impl Game {
    /// Build the test room, settle support, fill the water exhibits.
    pub fn new(seed: u64) -> Self {
        Self::new_with(seed, true)
    }

    /// The test room, with or without the demo wing and its props.
    pub fn new_with(seed: u64, demos: bool) -> Self {
        let mut world = World::new();
        let (sheets, exhibits) = crate::level::test_room_with(&mut world, demos);
        let mut stab = Stability::new();
        let loose = stab.run(&world, Region::whole());
        debug_assert!(loose.is_empty());
        world.take_dirty();
        world.clear_edits();
        world.stab_boxes.clear();
        let mut g = Game::blank(seed, world, sheets, exhibits, stab);
        g.seed_heat_sources();
        g.water.fill(&g.world, 21, 4, 31, 31, 16, 41, &mut g.fx.rng);
        g.water.fill(&g.world, 41, 4, 31, 51, 20, 41, &mut g.fx.rng);
        let (taps, drains) = crate::level::fluid_lab();
        g.taps = taps;
        g.water.drains = drains;
        g.spawn_people();
        let (hinges, items) = crate::level::museum_parts(&g.world);
        g.hinges = hinges;
        g.items = items;
        let (objs, lamps, fogs) = crate::level::sandbox_props();
        for (k, p, yaw) in objs {
            let o = crate::sandbox::OBJECTS[k];
            g.spawn_object(&o, p, yaw, None);
        }
        for (k, p, d, c) in lamps {
            g.place_lamp(k, p, d, crate::fx::hex(c));
        }
        g.fogs = fogs;
        if demos {
            g.setup_demos();
        }
        g.inv.add(crate::interact::item::CROWBAR);
        g.refresh_hand();
        g.update_camera(0.0);
        g.world.clear_edits();
        g
    }

    /// Every field at its start value around a built world (no props, people or fluids).
    pub(crate) fn blank(seed: u64, world: World, sheets: Sheets, exhibits: Vec<Exhibit>, stab: Stability) -> Game {
        Game {
            world,
            sheets,
            stab,
            exhibits,
            bodies: Vec::new(),
            next_body: 1,
            heat: Default::default(),
            melting: Default::default(),
            ambient: 20.0,
            wind: v3(1.5, 0.0, 0.5),
            weather: Default::default(),
            buoy: Default::default(),
            nav_plans: 0,
            nav_blocked: 0,
            pl_hp: crate::combat::PLAYER_HP,
            pl_hurt_t: 99.0,
            pl_hit_dir: V3::ZERO,
            pl_down: 0.0,
            god: false,
            npc_shots: 0,
            npc_hits: 0,
            npc_strikes: 0,
            therm_t: 0.0,
            therm_n: 0,
            therm_mul: 1,
            therm_stepped: 0,
            bulk: false,
            fire_loud: 0.0,
            fire_ear: V3::ZERO,
            contact_due: false,
            stab_work: 0.0,
            stab_more: false,
            stab_recent: Default::default(),
            blast_q: Default::default(),
            blast_stages: Default::default(),
            smash_at: 0,
            chain_at: None,
            chain_quiet: 0.0,
            heavy: false,
            heavy_wait: 0,
            blast_work: 0.0,
            stab_job: None,
            tick: 0,
            seed,
            recording: None,
            prev: None,
            foreign_cmds: 0,
            wear: Default::default(),
            fx: Fx::new(seed),
            smoke: Smoke::new(),
            water: Water::new(),
            cols: crate::columns::Columns::new(),
            taps: Vec::new(),
            chars: Vec::new(),
            next_char: 1,
            blood: crate::fluids::Blood::new(),
            inv: crate::interact::Inventory::default(),
            items: Vec::new(),
            hinges: Vec::new(),
            armed: true,
            holstered: false,
            punch_t: 0.0,
            haze_t: 0.0,
            throw_charge: 0.0,
            throw_charging: false,
            inv_open: false,
            flashlight: false,
            pl: Player::new(),
            keys: Default::default(),
            now: 0.0,
            stab_t: 0.0,
            last_boom: None,
            snd_budget: 0.0,
            held: None,
            cur: 0,
            cd: 0.0,
            firing: false,
            beam_on: false,
            spray_on: false,
            debug_fires: Vec::new(),
            fires: Default::default(),
            fire_t: crate::fire::FIRE_TICK * crate::thermal::TICK_PHASE[1],
            cast: Default::default(),
            cast_t: 0.0,
            fire_scan: 0,
            fire_order: Vec::new(),
            fire_far: Vec::new(),
            fire_class_n: 0,
            fire_turn: 0,
            resolved: Default::default(),
            plumes: Vec::new(),
            fire_cols: Vec::new(),
            fire_clock: Default::default(),
            ends: Default::default(),
            rooms: Default::default(),
            blocks: Default::default(),
            vapour_l: 0.0,
            detach_q: Default::default(),
            coarse_q: Default::default(),
            lifted: Default::default(),
            prof_hover: 0,
            coarse: Default::default(),
            loads: Default::default(),
            coarse_made: 0,
            fire_big: false,
            shows: Vec::new(),
            blast_fires: Vec::new(),
            scar_boxes: Vec::new(),
            heap_boxes: Vec::new(),
            rubble: Default::default(),
            fire_lights: Vec::new(),
            crackle_t: 0.0,
            prof: Prof::default(),
            spray_acc: 0.0,
            money: 0,
            shown_money: 0.0,
            money_bump: 0.0,
            sandbox: false,
            ap_owned: false,
            ammo_ap: false,
            owned: [false; crate::tools::NTOOLS],
            opt: crate::sandbox::NO_OPTS,
            radial: None,
            light_col: 0,
            pg_flow: 0,
            lay_spot: None,
            carry_prev: Vec::new(),
            lamps: Vec::new(),
            fogs: Vec::new(),
            sand_t: 0.0,
            bombs: Vec::new(),
            rockets: Vec::new(),
            slicers: Vec::new(),
            puffs: Vec::new(),
            gov: Default::default(),
            piece_burst: (-1.0, 0),
            calls: Vec::new(),
            call_size: 1,
            far_blasts: Vec::new(),
            charges: Vec::new(),
            vehicles: Vec::new(),
            driving: None,
            veg: Default::default(),
            people: Default::default(),
            tracers: Vec::new(),
            hint: String::new(),
            hint_kind: HintKind::Plain,
            hint_t: 0.0,
            look_text: String::new(),
            look_key: String::new(),
            cross: Cross::Normal,
            cross_t: 0.0,
            pops: Vec::new(),
            trauma: 0.0,
            kick_p: 0.0,
            kick_y: 0.0,
            fov_k: 0.0,
            stop_t: 0.0,
            recoil: 0.0,
            sway_x: 0.0,
            sway_y: 0.0,
            pose: REST,
            swing: None,
            lance_spool: 0.0,
            cut: Default::default(),
            beam_end: V3::ZERO,
            arm_ext: 0.0,
            flame_contact: false,
            arm_grip: v3(REST[0], REST[1], REST[2]),
            flame_aim_t: 1.0,
            melt_push: V3::ZERO,
            frozen: 0,
            detail: crate::detail::ALL,
            fires_clear: 0.0,
            detail_ver: 0,
            cmd_log: None,
            edits: Default::default(),
            buildings: Vec::new(),
            events: crate::probe::Events::default(),
            reacting: Default::default(),
            gas: Default::default(),
            moist: Default::default(),
            rad: Default::default(),
            elec: Default::default(),
            softs: Default::default(),
            beam_watch: (0.0, 0.0),
            beam_hint_t: -10.0,
            flash: Light { color: [1.0, 0.627, 0.251], range: 10.0, ..Default::default() },
            torch: Light { color: [1.0, 0.541, 0.188], range: 3.5, ..Default::default() },
            muzzle: Light { color: [1.0, 0.753, 0.439], range: 4.0, ..Default::default() },
            sizzle_t: -10.0,
            hiss: (0.0, 2500.0),
            cam_pos: V3::ZERO,
            cam_dir: v3(0.0, 0.0, -1.0),
            cam_q: Quat::IDENTITY,
            fov: FOV,
            mouse_k: 1.0,
            base_fov: FOV,
            vm_pos: v3(REST[0], REST[1], REST[2]),
            vm_q: Quat::IDENTITY,
            playing: false,
            started: false,
            shop_open: false,
            paused_title: None,
            outskirts: None,
        }
    }

    /// Start (or resume) play. `sandbox` unlocks every tool.
    pub fn start(&mut self, sandbox: bool) {
        if sandbox {
            self.sandbox = true;
            for t in 0..TOOLS.len() {
                let it = crate::interact::tool_item(t);
                if TOOLS[t].given && !self.inv.has(it) {
                    self.inv.add(it);
                }
            }
            self.ap_owned = true;
            self.refresh_hand();
        }
        self.started = true;
        self.playing = true;
        self.shop_open = false;
        self.paused_title = None;
    }
    pub fn pause(&mut self) {
        if !self.playing {
            return;
        }
        self.playing = false;
        self.firing = false;
        self.release();
        self.keys.clear();
        self.paused_title = Some("Paused".into());
    }
    pub fn open_shop(&mut self) {
        self.shop_open = true;
        self.playing = false;
        self.firing = false;
        self.keys.clear();
        self.release();
    }
    pub fn close_shop(&mut self) {
        self.shop_open = false;
        self.playing = true;
    }
    /// Buy tool `i` (or AP rounds when `i == AP_SHOP`). Returns whether it was bought.
    pub fn buy(&mut self, i: usize) -> bool {
        if i == crate::tools::AP_SHOP {
            if self.ap_owned || self.money < crate::tools::AP_PRICE {
                self.fx.deny();
                return false;
            }
            self.money -= crate::tools::AP_PRICE;
            self.ap_owned = true;
            self.ammo_ap = true;
            self.fx.buy();
            return true;
        }
        if self.owned[i] || self.money < TOOLS[i].price {
            self.fx.deny();
            return false;
        }
        if self.inv.add(crate::interact::tool_item(i)).is_none() {
            self.set_hint("Inventory full", HintKind::Bad);
            self.fx.deny();
            return false;
        }
        self.money -= TOOLS[i].price;
        self.fx.buy();
        self.refresh_hand();
        self.select(i);
        true
    }

    pub fn set_hint(&mut self, t: impl Into<String>, k: HintKind) {
        self.hint = t.into();
        self.hint_kind = k;
        self.hint_t = 2.2;
    }
    pub fn hit_feedback(&mut self, c: Cross) {
        self.cross = c;
        self.cross_t = if c == Cross::Bad { 0.22 } else { 0.11 };
    }

    // ---------------- input ----------------
    pub fn key_down(&mut self, k: Key) {
        if k == Key::Tab && self.started && !self.shop_open {
            self.toggle_inventory();
            return;
        }
        if k == Key::Esc && self.inv_open {
            self.toggle_inventory();
            return;
        }
        if k == Key::T && self.started && !self.inv_open {
            if self.shop_open {
                self.close_shop();
            } else {
                self.open_shop();
            }
            return;
        }
        if !self.playing {
            return;
        }
        self.keys.insert(k);
        match k {
            Key::Digit(n) if n <= 9 => {
                let k = (n as usize + 9) % 10;
                // pressing the wielded tool's key again holsters it (or takes it out)
                if k == self.inv.sel && self.inv.selected().is_some_and(|s| matches!(crate::interact::item_def(s.item).use_, crate::interact::Use::Tool(_))) {
                    self.toggle_holster();
                } else {
                    self.holstered = false;
                    self.select_slot(k);
                }
            }
            Key::H => self.toggle_holster(),
            Key::N => {
                self.pl.fly = !self.pl.fly;
                self.pl.v = crate::math::V3::ZERO;
                let t = if self.pl.fly { format!("Flying · {:.0} m/s · wheel: speed · Shift: ×4 · Space/C: up/down · N: land", self.pl.fly_speed) } else { "Walking".to_string() };
                self.set_hint(&t, HintKind::Plain);
            }
            Key::E => self.interact(),
            Key::F => {
                self.flashlight = !self.flashlight;
                self.fx.tone(1800.0, 1500.0, 0.03, 0.05, crate::fx::Wave::Square);
            }
            Key::Q => self.radial_open(),
            // R with a piece in hand turns the wrist: the mouse turns it while R is down (see `mouse_move`)
            Key::R if self.held.is_some() => {
                let h = self.held.as_mut().unwrap();
                h.r_t = 0.0;
                h.r_moved = 0.0;
            }
            Key::R if self.cur == crate::tools::LIGHTER => self.cycle_light_color(),
            Key::R if self.cur == crate::tools::RADIO => self.call_size = (self.call_size + 1) % crate::calls::SIZES.len(),
            Key::R if self.cur == crate::tools::PGUN => self.cycle_flow(),
            Key::R if self.cur == crate::tools::REMOTE => self.detonate_remote(),
            Key::R if self.cur == crate::tools::RIFLE => {
                if self.ap_owned {
                    self.ammo_ap = !self.ammo_ap;
                    self.fx.tone(600.0, 900.0, 0.06, 0.06, crate::fx::Wave::Square);
                    let n = if self.ammo_ap { "AP" } else { "FMJ" };
                    self.set_hint(format!("{n} rounds loaded"), HintKind::Good);
                } else {
                    self.set_hint("Buy AP rounds in the shop (T) to switch ammo", HintKind::Bad);
                }
            }
            _ => {}
        }
    }
    pub fn key_up(&mut self, k: Key) {
        self.keys.remove(&k);
        // a quick tap of R (no turning) stands what you hold upright again, facing the way it faced
        if k == Key::R {
            if let Some(h) = &mut self.held {
                if h.r_t < TAP_R && h.r_moved < 6.0 {
                    h.rel = crate::actions::heading_only(h.turn.mul(h.rel));
                    h.turn = Quat::IDENTITY;
                    self.set_hint("Stood upright", HintKind::Plain);
                }
            }
        }
        if k == Key::Q {
            self.radial_close();
        }
    }
    /// Mouse buttons: 0 left, 2 right.
    pub fn mouse_down(&mut self, b: u8) {
        if !self.playing {
            return;
        }
        if b == 0 && self.radial.is_some() {
            self.radial_close();
            return;
        }
        if b == 0 && (self.held.is_some() || self.softs.held.is_some()) {
            // holding something: a tool flicks it away at once; bare hands wind up a throw while the button is
            // held and throw on release (right mouse alone only ever sets things down)
            if self.armed {
                if self.softs.held.is_some() {
                    self.release_soft(V3::ZERO);
                } else {
                    self.throw_held();
                }
            } else {
                self.throw_charging = true;
                self.throw_charge = 0.0;
            }
            return;
        }
        if b == 0 {
            {
                self.firing = true;
            }
        }
        if b == 2 && self.held.is_none() && self.softs.held.is_none() {
            // a tool with options: right button held opens its radial menu (Q too); otherwise it grabs (a rope or
            // cloth first if the crosshair is on one, nearer than any loose piece)
            if self.armed && !crate::sandbox::radial_options(self.cur).is_empty() {
                self.radial_open();
            } else {
                let body_t = self.raycast(self.cam_pos, self.cam_dir, 3.2, None).map_or(3.2, |h| h.t);
                if !self.grab_soft(body_t) {
                    self.try_grab();
                }
            }
        }
    }
    pub fn mouse_up(&mut self, b: u8) {
        if b == 0 {
            self.firing = false;
            if std::mem::take(&mut self.throw_charging) {
                if self.softs.held.is_some() {
                    let k = (self.throw_charge / crate::hands::THROW_FULL).clamp(0.0, 1.0);
                    self.release_soft(self.cam_dir * (12.0 * k));
                } else if self.held.is_some() {
                    self.throw_charged();
                }
            }
        }
        if b == 2 {
            // letting go of the grab sets it down gently, whatever was being wound up
            self.throw_charging = false;
            if self.radial.is_some() {
                self.radial_close();
            } else if self.softs.held.is_some() {
                self.release_soft(V3::ZERO);
            } else {
                self.release();
            }
        }
    }
    pub fn mouse_move(&mut self, dx: f32, dy: f32) {
        if !self.playing {
            return;
        }
        if self.radial.is_some() {
            self.radial_move(dx, dy);
            return;
        }
        // R down with something in hand: the mouse turns it instead of the view — sideways tips it left or right,
        // forward and back tips it away or toward you (to pour where you like); it stays turned when R comes up
        if self.keys.contains(&Key::R) {
            if let Some(h) = &mut self.held {
                let k = TURN_K * self.mouse_k;
                let roll = Quat::from_axis_angle(v3(0.0, 0.0, 1.0), -dx * k);
                let pitch = Quat::from_axis_angle(v3(1.0, 0.0, 0.0), dy * k);
                h.turn = roll.mul(pitch).mul(h.turn).normalize();
                h.r_moved += dx.abs() + dy.abs();
                return;
            }
        }
        let lance = self.cur == crate::tools::LANCE;
        let k = 0.0022 * self.mouse_k * if lance && self.beam_on { 0.33 } else { 1.0 };
        let sw = if lance { 0.0009 } else { 0.0004 };
        self.pl.yaw -= dx * k;
        self.pl.pitch = (self.pl.pitch - dy * k).clamp(-1.5, 1.5);
        self.sway_x += dx * sw;
        self.sway_y += dy * sw;
    }
    pub fn wheel(&mut self, d: i32) {
        if !self.playing {
            return;
        }
        let d = d.signum();
        if self.pl.fly {
            // wheel up (towards the screen) = faster
            self.pl.fly_speed = (self.pl.fly_speed * 1.25f32.powi(-d)).clamp(1.0, 600.0);
            let t = format!("Fly speed {:.0} m/s", self.pl.fly_speed);
            self.set_hint(&t, HintKind::Plain);
            return;
        }
        if let Some(h) = &mut self.held {
            // fine steps: set a crucible down in a pit or lift it out of one
            h.dist = (h.dist - d as f32 * 0.1).clamp(0.6, 3.0);
            return;
        }
        let n = crate::interact::BAR as i32;
        for k in 1..=n {
            let i = ((self.inv.sel as i32 + d * k + n * 2) % n) as usize;
            if self.inv.slots[i].is_some() {
                self.select_slot(i);
                break;
            }
        }
    }
    pub fn focus_lost(&mut self) {
        self.keys.clear();
        self.radial = None;
        self.firing = false;
        self.release();
    }

    /// Wield tool `i` (by tool index): selects the quick-bar slot holding it.
    pub fn select(&mut self, i: usize) {
        if i >= TOOLS.len() {
            return;
        }
        match self.inv.find(crate::interact::tool_item(i)) {
            Some(k) if k < crate::interact::BAR => self.select_slot(k),
            Some(_) => self.set_hint(format!("{} is in your backpack — Tab, then drag it to the quick bar", TOOLS[i].name), HintKind::Bad),
            None => self.set_hint(format!("{} is locked — buy it in the shop (T) for ${}", TOOLS[i].name, fmt_money(TOOLS[i].price)), HintKind::Bad),
        }
    }

    /// Every dynamic light this frame: flash, torch flame, muzzle, flashlight, fires.
    pub fn lights(&self) -> Vec<Light> {
        let mut v: Vec<Light> = [self.flash, self.torch, self.muzzle].into_iter().filter(|l| l.intensity > 0.001).collect();
        if self.flashlight {
            let d = self.cam_dir;
            v.push(Light { pos: self.cam_to_world(v3(0.12, -0.12, 0.0)), color: [1.0, 0.96, 0.88], intensity: 1.0, range: 14.0, dir: d, cone: 0.88, steady: true, ..Default::default() });
        }
        for &(p, t) in &self.debug_fires {
            let f = 0.8 + 0.2 * ((self.now * 23.0 + p.x * 7.0).sin() * (self.now * 31.0).cos());
            v.push(Light { pos: p + v3(0.0, 0.25, 0.0), color: [1.0, 0.55, 0.2], intensity: 1.2 * f * t.min(1.0), range: 4.5, ..Default::default() });
        }
        // the strongest flares (muzzle flashes, sparks, fireballs)
        let mut hot: Vec<(f32, &crate::feedback::Flare)> = self.fx.flares.iter().filter(|f| f.light > 0.0).map(|f| (f.light * f.heat(), f)).filter(|f| f.0 > 0.05).collect();
        hot.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (k, f) in hot.into_iter().take(crate::feedback::FLARE_LIGHTS) {
            let c = f.hue;
            v.push(Light { pos: f.p, color: [1.0 - 0.45 * c, 0.62 + 0.18 * c, 0.3 + 0.7 * c], intensity: k, range: (3.0 + f.r1 * 9.0).min(40.0), ..Default::default() });
        }
        self.fire_light_list(&mut v);
        self.sandbox_lights(&mut v);
        self.slicer_lights(&mut v);
        v
    }

    // ---------------- frame ----------------
    /// Advance one frame of `raw` seconds (clamped to 50 ms like the prototype).
    pub fn step(&mut self, raw: f32) {
        let t_step = std::time::Instant::now();
        let raw = raw.min(0.05);
        self.snap();
        self.tick += 1;
        self.now += raw;
        self.fx.ear = self.cam_pos;
        self.blast_tick();
        if let Some((at, i)) = self.world.bad_cell.take() {
            let (x, y, z) = crate::world::xyz(i);
            self.events.log(self.now, "Bug", "bad cell", crate::math::V3::ZERO, || format!("clear_cell got index {i} (cell {x}, {y}, {z}) from {at}: skipped"));
        }
        let mut dt = raw;
        if self.stop_t > 0.0 {
            self.stop_t -= raw;
            dt = raw * 0.04;
        }
        let mut t = std::time::Instant::now();
        let lap = |t: &mut std::time::Instant| {
            let e = t.elapsed().as_secs_f32() * 1000.0;
            *t = std::time::Instant::now();
            e
        };
        self.carry_begin();
        if self.playing {
            self.move_player(dt);
            self.update_vehicles(dt);
            self.update_vegetation();
            self.update_people(dt);
            self.weather_step(dt);
            self.cd -= dt;
            self.beam_on = false;
            self.spray_on = false;
            let t = TOOLS[self.cur];
            if !self.firing || t.kind != Kind::Cut {
                self.cut.on = false;
            }
            self.punch_t = (self.punch_t - dt).max(0.0);
            if self.throw_charging && (self.held.is_some() || self.softs.held.is_some()) {
                self.throw_charge += dt;
            } else {
                self.throw_charge = 0.0;
                self.throw_charging = false;
            }
            if self.firing && self.held.is_none() && self.softs.held.is_none() && self.bare_fist() {
                self.punch();
            } else if self.firing && self.held.is_none() && self.softs.held.is_none() && !self.armed && self.stuff_in_hand().is_some() {
                self.put_down();
            }
            if self.firing && self.held.is_none() && self.armed && self.driving.is_none() {
                match t.kind {
                    Kind::Beam => {
                        self.beam_on = true;
                        if self.cd <= 0.0 {
                            let el = (t.cd - self.cd).min(0.12);
                            self.beam_tick(el);
                            self.cd = t.cd;
                        }
                    }
                    Kind::Spray => {
                        self.spray_on = true;
                        // a tool with a wind column blows (gas gun); the rest spray particles
                        if t.wind > 0.0 {
                            self.gas_gun_tick(dt);
                        } else {
                            self.emit_tick(dt);
                        }
                    }
                    Kind::Spawn | Kind::Remove | Kind::Build => {
                        if self.cd <= 0.0 {
                            match t.kind {
                                Kind::Spawn => self.spawn_tick(),
                                Kind::Remove => self.remove_tick(),
                                _ => {
                                    self.build_tick();
                                    // one placement per click
                                    self.firing = false;
                                }
                            }
                            self.cd = t.cd;
                        }
                    }
                    Kind::Cut => {
                        self.beam_on = true;
                        self.cut_tick(dt);
                    }
                    Kind::Slicer => {
                        if self.cd <= 0.0 {
                            self.fire_slicer();
                            self.cd = t.cd;
                        }
                        // one blade per click
                        self.firing = false;
                    }
                    Kind::Gun => {
                        if self.cd <= 0.0 {
                            self.fire_bullet();
                            self.cd = t.cd;
                        }
                    }
                    Kind::Call => {
                        if self.cd <= 0.0 {
                            if let Some((at, _)) = self.call_aim() {
                                self.call_in(self.opt[crate::tools::RADIO], at, self.call_size);
                            } else {
                                self.fx.deny();
                            }
                            self.cd = t.cd;
                        }
                        // one call per click
                        self.firing = false;
                    }
                    Kind::Launcher => {
                        if self.cd <= 0.0 {
                            self.fire_rocket();
                            self.cd = t.cd;
                        }
                        // one rocket per click
                        self.firing = false;
                    }
                    _ => {
                        if self.swing.is_none() && self.cd <= 0.0 {
                            self.start_swing();
                        }
                    }
                }
            }
        }
        // beam tools with a spool time wind up while held and run down when let go
        let sp = crate::tools::TOOLS[self.cur].spool;
        self.lance_spool = if sp > 0.0 && self.beam_on { (self.lance_spool + raw / sp).min(1.0) } else { (self.lance_spool - raw * 3.0).max(0.0) };
        if !self.beam_on {
            self.torch.intensity = 0.0;
        }
        if let Some(mut s) = self.swing {
            let tim = timing(s.tool);
            s.t += dt;
            self.swing = Some(s);
            if !s.done && s.t >= tim.w + tim.s {
                s.done = true;
                self.swing = Some(s);
                self.swing_impact();
                if let Some(sw) = self.swing {
                    if sw.kind != Kind::Melee {
                        self.cd = TOOLS[sw.tool].cd;
                    }
                }
            }
            if let Some(sw) = self.swing {
                if sw.t > tim.w + tim.s + tim.r {
                    self.swing = None;
                }
            }
        }
        self.prof.tools = lap(&mut t);
        { let _t = crate::bodies::Tdbg::new("ex_explosives"); self.update_explosives(dt); }
        { let _t = crate::bodies::Tdbg::new("ex_calls"); self.update_calls(dt); }
        { let _t = crate::bodies::Tdbg::new("ex_shows"); self.update_shows(dt); }
        { let _t = crate::bodies::Tdbg::new("ex_rockets"); self.update_rockets(dt); }
        { let _t = crate::bodies::Tdbg::new("ex_slicers"); self.update_slicers(dt); }
        { let _t = crate::bodies::Tdbg::new("ex_puffs"); self.update_puffs(dt); }
        self.prof.explosives = lap(&mut t);
        use crate::detail;
        use crate::probe::sys;
        if !self.is_frozen(sys::BODIES) {
            self.update_bodies(dt);
            self.end_pieces(dt);
            self.resolve_far_pieces();
            self.cap_awake_pieces();
            self.carry_apply(dt);
        }
        self.prof.bodies = lap(&mut t);
        let mut th = std::time::Instant::now();
        if !self.detail_on(detail::HEAT) {
            // (whatever still writes a temperature: nothing cools it)
            self.prune_clocks();
            if !self.heat.is_empty() {
                self.heat.clear();
            }
        } else if !self.is_frozen(sys::THERMAL) {
            self.update_thermal(dt);
        }
        self.prof.therm = lap(&mut th);
        if !self.is_frozen(sys::FIRE) {
            self.update_fires(dt);
            self.update_plumes(dt);
        }
        self.prof.fire = lap(&mut th);
        self.prof.heat = lap(&mut t);
        self.update_tracers(raw);
        self.update_hinges(dt);
        let mut tw = std::time::Instant::now();
        if !self.is_frozen(sys::FLUIDS) {
            if self.detail_on(detail::PARTICLES) {
                self.update_water(dt);
            } else {
                self.update_drops(dt);
            }
        }
        self.prof.wsolve = lap(&mut tw);
        let mut tc = std::time::Instant::now();
        if !self.is_frozen(sys::FLUIDS) {
            self.update_cols(dt);
        }
        self.prof.cols = lap(&mut tc);
        self.prof.water = lap(&mut t);
        let mut tw = std::time::Instant::now();
        if !self.is_frozen(sys::FLUIDS) && self.detail_on(detail::PARTICLES) {
            self.settle_fluids(dt);
        }
        self.prof.wsettle = lap(&mut tw);
        if !self.is_frozen(sys::CASTS) && self.detail_on(detail::CASTING) {
            self.update_casts(dt);
        }
        if !self.is_frozen(sys::SAND) {
            self.update_sand(dt);
        }
        self.update_char_heat(dt);
        self.update_lamps();
        self.kick_small_bodies();
        self.prof.water += lap(&mut t);
        if !self.is_frozen(sys::PEOPLE) {
            self.update_chars(dt);
            self.player_health_step(dt);
            self.update_contact(dt);
        }
        let _ = lap(&mut t);
        if !self.debug_fires.is_empty() {
            let fires = std::mem::take(&mut self.debug_fires);
            for &(p, _) in &fires {
                // a debug fire is a flame like any other: it heats what it touches
                let (x, y, z) = p.cell();
                for (a, b, c) in [(0, 0, 0), (0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
                    if crate::world::in_bounds(x + a, y + b, z + c) {
                        self.flame_world(crate::world::idx(x + a, y + b, z + c), crate::fire::FLAME_T, crate::fire::H_UP * crate::thermal::FACE, dt);
                    }
                }
                self.fx.fire(p, 2, 1.0, false);
                self.fx_smoke(p + v3(0.0, 0.08, 0.0), 1, 0.06, crate::fluids::SmokeKind::Soot);
            }
            self.debug_fires = fires.into_iter().map(|(p, t)| (p, t - dt)).filter(|f| f.1 > 0.0).collect();
        }
        if !self.is_frozen(sys::SMOKE) {
            self.smoke.open_sides = self.outskirts.is_some();
            self.smoke.origin = self.view_origin_m();
            self.smoke.wind = self.wind;
            self.smoke.ear = self.cam_pos;
            self.smoke.update(dt, self.now, &self.world, &mut self.fx.rng);
        }
        // the puffs alone (gas, moisture and the rest have their own rows)
        self.prof.smoke = lap(&mut t);
        let mut tg = std::time::Instant::now();
        self.gas.ticked = false;
        if !self.is_frozen(sys::GAS) {
            self.update_gas(dt);
            if self.detail_on(detail::GAS) {
                self.gas_haze(dt);
            }
        }
        self.prof.gas = lap(&mut tg);
        if !self.is_frozen(sys::MOISTURE) && self.detail_on(detail::MOISTURE) {
            self.update_moisture(dt);
        }
        if !self.is_frozen(sys::RADIATION) && self.detail_on(detail::RADIATION) {
            self.update_radiation(dt);
        }
        if !self.is_frozen(sys::ELECTRIC) && self.detail_on(detail::ELECTRICITY) {
            self.update_electric(dt);
        }
        let _ = lap(&mut tg);
        if !self.is_frozen(sys::SOFT) && self.detail_on(detail::SOFT) {
            self.update_softs(dt);
        }
        self.prof.softs = lap(&mut tg);
        t = tg;
        if self.playing && self.keys.contains(&Key::V) {
            let (p, d) = (self.cam_pos, self.cam_dir);
            for _ in 0..5 {
                let r = &mut self.fx.rng;
                let q = v3(p.x + d.x * 0.5 + r.r(0.04), p.y + d.y * 0.5 - 0.1 + r.r(0.04), p.z + d.z * 0.5 + r.r(0.04));
                let vel = v3(d.x * 3.5 + r.r(0.3), d.y * 3.5 + r.r(0.3), d.z * 3.5 + r.r(0.3));
                self.water.add(q, vel);
            }
        }
        self.stab_t += dt;
        self.step_rubble(dt);
        // (a tick breaks off what waits or looks for more, not both)
        let waiting = !self.detach_q.is_empty();
        if self.heavy && self.heavy_wait < HEAVY_WAIT {
            self.heavy_wait += 1;
        } else if !self.coarse_q.is_empty() || !self.lifted.is_empty() {
            self.heavy_wait = 0;
            self.heavy = true;
            self.drain_coarse(crate::coarse::COARSE_WORK);
        } else if !self.coarse.searches.is_empty() {
            self.step_searches();
        } else if !self.coarse.shells.is_empty() {
            self.step_shell();
        } else if !self.is_frozen(sys::STRUCTURE) {
            self.step_load();
        }
        if waiting {
            self.drain_detach();
        }
        // a support check that cost a lot (a whole burning room) waits longer before the next: what collapses still
        // collapses, a few frames later, instead of a heavy check every sixth frame (`STAB_GAP` s per column it covered)
        // (the rest of a check cut into parts follows at once: with the pause, a barrage's collapse trailed on for seconds)
        let gap = if self.stab_more { 0.0 } else { (0.09f32).max(self.stab_work * STAB_GAP).min(0.4) };
        if self.stab_job.as_ref().is_some_and(|j| self.tick >= j.due) {
            // in the big world a check still running at its tick lands when it is done (a few frames on) instead of
            // the frame waiting for it: a burning street's checks waited 50-220 ms; rooms keep the fixed tick so
            // replays stay the same. No cap on how late: a whole burning street's check (20-40 M cells, its worker
            // starved by the pool) ran past the old 90-tick cap and the frame then waited 55-65 ms for it; a collapse
            // landing a few frames later is not seen, a stutter is
            let (big, tick) = (self.outskirts.is_some() && STAB_LATE_OK.load(std::sync::atomic::Ordering::Relaxed), self.tick);
            let late = big && self.stab_job.as_mut().is_some_and(|j| tick >= j.due && !j.ready());
            if !late {
                self.land_stability();
            }
        }
        // (not on a frame the gas ticked: two heavy passes in one frame are a stutter)
        if self.stab_job.is_none() && !self.world.stab_boxes.is_empty() && self.stab_t > gap && !self.gas.ticked && (!self.heavy || self.stab_t > gap + 0.5) && !self.is_frozen(sys::STRUCTURE) {
            self.stab_t = 0.0;
            self.stab_work = self.launch_stability();
        }
        self.prof.stability = lap(&mut t);
        self.fx.debris.wind = self.wind;
        self.fx.update(dt, &self.world);
        self.prof.fx = lap(&mut t);
        // beam hiss for the audio thread
        self.hiss = if self.beam_on && self.firing {
            let lance = self.cur == crate::tools::LANCE;
            (if lance { 0.08 + 0.22 * self.lance_spool } else { 0.14 }, (if lance { 900.0 + 900.0 * self.lance_spool } else { 2500.0 }) + self.fx.rng.f() * 300.0)
        } else if self.spray_on {
            (0.07, 1300.0 + self.fx.rng.f() * 250.0)
        } else {
            (0.0, self.hiss.1)
        };
        self.update_pose(raw);
        self.flash.intensity *= 0.003f32.powf(raw);
        self.trauma = (self.trauma - raw * 1.6).max(0.0);
        self.kick_p *= 0.0004f32.powf(raw);
        self.kick_y *= 0.0004f32.powf(raw);
        self.fov_k *= 0.01f32.powf(raw);
        self.update_camera(raw);
        if self.playing {
            self.update_look();
        }
        if (self.shown_money - self.money as f32).abs() >= 1.0 {
            let was = self.shown_money.floor();
            self.shown_money += (self.money as f32 - self.shown_money) * (raw * 7.0).min(1.0);
            if (self.shown_money - self.money as f32).abs() < 1.0 {
                self.shown_money = self.money as f32;
            }
            if self.money as f32 > was && self.money_bump <= 0.0 {
                self.money_bump = 0.3;
            }
        }
        self.money_bump = (self.money_bump - raw).max(0.0);
        self.hint_t -= raw;
        if self.cross_t > 0.0 {
            self.cross_t -= raw;
            if self.cross_t <= 0.0 {
                self.cross = if self.held.is_some() { Cross::Grab } else { Cross::Normal };
            }
        }
        for p in &mut self.pops {
            p.t += raw;
        }
        self.pops.retain(|p| p.t < 1.3);
        self.govern();
        self.prof.total = t_step.elapsed().as_secs_f32() * 1000.0;
    }

    /// Feed the governor this tick's work units and pool use; hand effect levels to the effect spawners.
    /// The camera as the attention rules see it (`attention.rs`).
    pub fn eye(&self) -> crate::attention::Eye {
        // `far_levels` under load shrinks the full-sim bubble to as little as half
        let near = crate::attention::NEAR_M * (0.5 + 0.5 * self.gov.get(crate::governor::knob::FAR_LEVELS));
        crate::attention::Eye::new(self.cam_pos, self.cam_dir, self.outskirts.is_some()).with(near, self.bulk)
    }

    fn govern(&mut self) {
        use crate::governor::{knob, pool};
        let awake = self.bodies.iter().filter(|b| !b.sleep).count() as f32;
        let gas = if self.gas.active { self.gas.stepped as f32 } else { 0.0 };
        self.gov.work([awake, self.heat.len() as f32, self.fires.len() as f32, gas, self.water.n as f32]);
        {
            use crate::attention::{BULK_OFF, BULK_ON};
            let over = (self.fires.len() as f32 / self.gov.work_budget[2].max(1.0)).max(self.heat.len() as f32 / self.gov.work_budget[1].max(1.0) / 2.0);
            let bulk = if self.bulk { over > BULK_OFF } else { over > BULK_ON };
            if bulk != self.bulk {
                self.bulk = bulk;
                self.events.log(self.now, "Attention", if bulk { "bulk on" } else { "bulk off" }, self.cam_pos, || format!("load {over:.1}x budget"));
            }
        }
        let g = &mut self.gov;
        g.pools[pool::PUFFS].used = self.puffs.len();
        g.pools[pool::PUFFS].cap = crate::rocket::MAX_PUFFS;
        for (k, p) in [(pool::CHUNKS, &self.fx.chunks), (pool::GLOW, &self.fx.glow)] {
            g.pools[k] = crate::governor::Pool { used: p.live, cap: p.max, dropped: p.overwritten };
        }
        g.pools[pool::WATER].used = self.water.n;
        g.pools[pool::WATER].cap = crate::fluids::WMAX;
        g.pools[pool::WORLD_PAGES].used = self.world.mat.page_count();
        g.pools[pool::GAS_PAGES].used = self.gas.c.page_count();
        g.pools[pool::GAS_PAGES].cap = crate::gas::GAS_PAGE_CAP;
        g.pools[pool::BODIES].used = self.bodies.len();
        g.pools[pool::BODIES].cap = crate::bodies::MAX_BODIES;
        self.fx.detail = g.get(knob::FX_PARTICLES);
        self.fx.puff_detail = g.get(knob::SMOKE_PUFFS);
    }

    fn update_pose(&mut self, raw: f32) {
        let mut target = REST;
        if let Some(s) = self.swing {
            let tim = timing(s.tool);
            let k = swing_keys(s.kind);
            let t2 = s.t;
            let lerp = |a: &[f32; 6], b: &[f32; 6], k: f32| -> [f32; 6] {
                let mut o = [0.0; 6];
                for i in 0..6 {
                    o[i] = a[i] + (b[i] - a[i]) * k;
                }
                o
            };
            let ease_o = |k: f32| 1.0 - (1.0 - k) * (1.0 - k);
            let ease_i = |k: f32| k * k * k;
            let ease_io = |k: f32| if k < 0.5 { 2.0 * k * k } else { 1.0 - 2.0 * (1.0 - k) * (1.0 - k) };
            target = if t2 < tim.w {
                lerp(&REST, &k.0, ease_o(t2 / tim.w))
            } else if t2 < tim.w + tim.s {
                lerp(&k.0, &k.1, ease_i((t2 - tim.w) / tim.s))
            } else {
                lerp(if s.hit { &k.2 } else { &k.1 }, &REST, ease_io(((t2 - tim.w - tim.s) / tim.r).min(1.0)))
            };
            if self.cur == 1 && s.kind == Kind::Melee {
                target[3] *= 1.15;
            }
            self.pose = target;
        } else {
            for i in 0..6 {
                self.pose[i] += (target[i] - self.pose[i]) * (raw * 14.0).min(1.0);
            }
        }
        let rifle = self.cur == crate::tools::RIFLE;
        let lance = self.cur == crate::tools::LANCE;
        self.recoil *= (if rifle { 1e-5f32 } else { 0.001 }).powf(raw);
        let sd: f32 = if lance { 0.05 } else { 0.002 };
        self.sway_x *= sd.powf(raw);
        self.sway_y *= sd.powf(raw);
        let bob_a = if self.pl.ground { (self.pl.v.x.hypot(self.pl.v.z) / 4.0).min(1.0) } else { 0.0 };
        let bx = self.pl.bob.sin() * 0.012 * bob_a;
        let by = -self.pl.bob.cos().abs() * 0.014 * bob_a;
        let p = &self.pose;
        let mut pos = v3(p[0] - self.sway_x * 0.6 + bx, p[1] + self.sway_y * 0.6 + by + if self.held.is_some() { -0.12 } else { 0.0 }, p[2]);
        if self.beam_on {
            let j = if lance { 0.012 * self.lance_spool } else { 0.006 };
            pos.x += self.fx.rng.r(j);
            pos.y += self.fx.rng.r(j);
            if lance {
                pos.z += 0.03 * self.lance_spool;
            }
        }
        if rifle {
            pos.z += self.recoil * 0.06;
        }
        let base_q = Quat::from_euler_xyz(p[3] + self.recoil * 0.35, p[4] - self.sway_x, p[5]);
        // flame tools: an invisible arm brings the nozzle to half a flame's length from what is aimed at, as far as
        // the tool's reach allows, and points the tool at it, so the flame drawn is the flame that heats
        let tl = crate::tools::TOOLS[self.cur];
        if tl.flame_len > 0.0 && self.held.is_none() {
            let rest = pos;
            let tip_len = tl.tip.len().max(0.05);
            let rest_noz = rest + v3(0.0, 0.0, -tip_len);
            let far = -rest_noz.z + tl.reach + tl.flame_len;
            let mut aim_t = self.raycast(self.cam_pos, self.cam_dir, far, None).map_or(far, |h| h.t);
            // a rope or cloth in the way is what is aimed at
            if let Some((_, _, t)) = self.ray_soft(self.cam_pos, self.cam_dir, aim_t, 0.04) {
                aim_t = t;
            }
            self.flame_aim_t = aim_t;
            let a = v3(0.0, 0.0, -aim_t);
            let noz = a + (rest_noz - a).norm() * (tl.flame_len * 0.5);
            let mut grip = noz - (a - noz).norm() * tip_len;
            let off = grip - rest;
            if off.len() > tl.reach {
                grip = rest + off.norm() * tl.reach;
            }
            self.arm_grip = self.arm_grip + (grip - self.arm_grip) * (raw * 8.0).min(1.0);
            self.arm_ext = (self.arm_grip - rest).len();
            let dir = (a - self.arm_grip).norm();
            self.vm_pos = self.arm_grip + (pos - rest);
            self.vm_q = Quat::from_unit_vectors(v3(0.0, 0.0, -1.0), dir).mul(base_q);
        } else {
            self.arm_grip = pos;
            self.arm_ext = 0.0;
            self.vm_pos = pos;
            self.vm_q = base_q;
        }
    }

    /// Camera rotation from the current mouse look, recoil kick and shake.
    pub(crate) fn look_q(&self) -> Quat {
        let sh = self.trauma * self.trauma * 0.06;
        let n = self.now;
        Quat::from_euler_yxz(
            self.pl.pitch + self.kick_p + sh * (n * 47.0).sin(),
            self.pl.yaw + self.kick_y + sh * (n * 39.0 + 1.0).sin(),
            sh * 0.6 * (n * 31.0 + 2.0).sin(),
        )
    }

    pub(crate) fn update_camera(&mut self, raw: f32) {
        let bob_a = if self.pl.ground { (self.pl.v.x.hypot(self.pl.v.z) / 4.0).min(1.0) } else { 0.0 };
        self.pl.eye = if self.pl.ground { self.pl.eye + (self.pl.p.y - self.pl.eye) * (raw * 16.0).min(1.0) } else { self.pl.p.y };
        self.cam_pos = v3(self.pl.p.x, self.pl.eye + self.pl.h - 0.1 + self.pl.bob.sin().abs() * 0.025 * bob_a, self.pl.p.z);
        self.cam_q = self.look_q();
        self.cam_dir = self.cam_q.rot(v3(0.0, 0.0, -1.0));
        if let Some(c) = self.vehicle_camera(self.cam_dir) {
            self.cam_pos = c;
        }
        self.fov = self.base_fov + self.fov_k;
    }

    /// A flame tool's nozzle in the world (where its flame starts) and the way its flame points.
    pub fn nozzle(&self) -> V3 {
        self.vm_to_world(v3(0.0, 0.0, -crate::tools::TOOLS[self.cur].tip.len()))
    }
    pub fn flame_dir(&self) -> V3 {
        (self.cam_pos + self.cam_dir * self.flame_aim_t - self.nozzle()).norm()
    }

    /// A point given in view-model space (relative to the held tool) in world space.
    pub fn vm_to_world(&self, local: V3) -> V3 {
        self.cam_pos + self.cam_q.rot(self.vm_pos + self.vm_q.rot(local))
    }
    /// A point given in camera space in world space.
    pub fn cam_to_world(&self, local: V3) -> V3 {
        self.cam_pos + self.cam_q.rot(local)
    }

    /// Copy the queued support boxes out of the world and solve them on a worker (`STAB_DELAY` ticks to land);
    /// returns how many columns they cover.
    fn launch_stability(&mut self) -> f32 {
        let mut boxes = std::mem::take(&mut self.world.stab_boxes);
        // big world: changes whose reach overlaps are one check, and a check covers a few of them; the rest wait for
        // the next one (300 blasts on a tower were 280 overlapping solves of the same cells)
        if self.outskirts.is_some() {
            join_boxes(&mut boxes);
            for b in &boxes {
                if !self.stab_recent.iter().any(|r| [0, 2, 4].iter().all(|&k| r[k] <= b[k] && r[k + 1] >= b[k + 1])) {
                    self.stab_recent.push_back(*b);
                }
            }
            while self.stab_recent.len() > STAB_RECENT {
                self.stab_recent.pop_front();
            }
            split_boxes(&mut boxes);
            let (mut cells, mut n) = (0, 0);
            while n < boxes.len() && cells < STAB_CELLS {
                cells += check_cells(&boxes[n]);
                n += 1;
            }
            self.world.stab_boxes = boxes.split_off(n);
            self.stab_more = !self.world.stab_boxes.is_empty();
            for b in &boxes {
                self.note_load([b[0], b[4], b[2]], [b[1], b[5], b[3]]);
            }
        }
        let _tl = crate::bodies::Tdbg::new("stab_launch");
        // big world: what the changes left with no path to the ground is found on bricks first (`coarse.rs`) and
        // broken off now; the 5 cm solve then only covers each change's reach (spans, small pieces), not everything
        // stacked on it
        let bounded = self.outskirts.is_some();
        if let Some(t) = self.outskirts.as_ref().map(|o| o.store.terrain.clone()) {
            let _tc = crate::bodies::Tdbg::new("stab_coarse");
            let comps = self.coarse.find(&self.world, &t, &boxes, self.stab_recent.make_contiguous(), crate::coarse::B);
            if !comps.is_empty() {
                self.break_off(comps);
            }
        }
        let mut work = 0.0;
        // only the stored pages are copied here; the worker generates the rest and solves
        let mut cells = 0usize;
        let snaps: Vec<crate::stability::SnapSrc> = boxes
            .into_iter()
            .map(|b| {
                let sn = crate::stability::SnapSrc::take(&self.world, b, bounded);
                work += sn.columns() as f32;
                cells += sn.cells_guess();
                sn
            })
            .collect();
        let mut stab = std::mem::take(&mut self.stab);
        let waits_not = bounded && STAB_LATE_OK.load(std::sync::atomic::Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("smokesteel-stability".into())
            .spawn(move || {
                crate::pool::serial_here();
                // (where the tick waits for it - rooms, tests - it must not starve behind other programs)
                if waits_not {
                    crate::pool::behind();
                }
                let comps: Vec<Vec<usize>> = snaps
                    .into_iter()
                    .flat_map(|s| {
                        let f = {
                            let _t = crate::bodies::Tdbg::new("stab_fill");
                            s.fill()
                        };
                        let _t = crate::bodies::Tdbg::new("stab_solve");
                        stab.solve(f)
                    })
                    .collect();
                let _ = tx.send((stab, comps));
            })
            .expect("spawn stability worker");
        // a big box lands later (a tick per `STAB_CELLS_PER_TICK`), so the main thread does not wait on the worker;
        // still a fixed number of ticks, so replays stay the same
        let extra = ((cells / STAB_CELLS_PER_TICK) as u64).min(STAB_EXTRA_MAX);
        self.stab_job = Some(StabJob { due: self.tick + STAB_DELAY + extra, rx, got: None });
        work
    }

    /// Wait for the support check in flight and break off what it found unsupported. Cells changed since the copy
    /// was taken are left out (their own edits queued a new check).
    pub(crate) fn land_stability(&mut self) {
        let Some(job) = self.stab_job.take() else { return };
        let tw = crate::bodies::Tdbg::new("stab_wait");
        let Some((stab, comps)) = job.wait() else { return };
        drop(tw);
        self.stab = stab;
        self.detach_q.extend(comps);
        self.drain_detach();
    }

    /// Break off queued unsupported components. In a big world at most `DETACH_CELLS` cells a tick (at least one
    /// component): a burning street's collapse handed over 600k cells at once, a 45 ms frame; split over a few ticks
    /// it is not seen (a piece falls a frame or two later). Rooms break everything at once (tests, replays).
    pub(crate) fn drain_detach(&mut self) {
        let budget = if self.outskirts.is_some() { DETACH_CELLS } else { usize::MAX };
        let mut done = 0usize;
        let _td = crate::bodies::Tdbg::new("drain_detach");
        let mut ncomp = 0usize;
        while let Some(mut c) = self.detach_q.pop_front() {
            // a big component (a chimney: 13 ms) goes first in a tick, never after others
            if budget != usize::MAX && ncomp > 0 && c.len() >= crate::blocks::BLOCKS_FROM {
                self.detach_q.push_front(c);
                break;
            }
            // (page by page: a chimney is ~1.9M cells, looked up one by one through the page table it was ~10 ms)
            {
                let mat = &self.world.mat;
                let mut last: Option<(u64, crate::world::PageRef<'_>)> = None;
                c.retain(|&i| {
                    let k = crate::world::page_of(i);
                    if last.as_ref().map_or(true, |l| l.0 != k) {
                        last = Some((k, mat.page_ref(i)));
                    }
                    last.as_ref().unwrap().1.cell(i) != 0
                });
            }
            // a cast still forming (ice freezing in a crate, metal setting in a mould) rests on whatever it is
            // forming against; the cast rule lifts it out whole once it has set
            if c.is_empty() || c.iter().any(|&i| self.cast.contains_key(&(i as usize))) {
                continue;
            }
            done += c.len() + DETACH_EACH;
            ncomp += 1;
            self.detach_component(c);
            if done >= budget {
                break;
            }
        }
        if ncomp > 0 && std::env::var_os("SMOKESTEEL_TDBG").is_some() {
            println!("DRAIN {ncomp} components {done} cells, {} queued", self.detach_q.len());
        }
    }

    /// Run what big blasts still have to do now, on this thread (tests, tools).
    pub fn run_blasts(&mut self) {
        while !self.blast_stages.is_empty() || !self.blast_q.is_empty() {
            self.blast_tick();
        }
    }

    /// Run the queued support checks now, on this thread (tests, tools); returns how many columns they covered.
    pub fn run_stability(&mut self) -> f32 {
        self.land_stability();
        let mut work = self.launch_stability();
        self.land_stability();
        // (a big world's check takes a few changes at a time)
        for _ in 0..self.world.stab_boxes.len() {
            work += self.launch_stability();
            self.land_stability();
        }
        while !self.coarse_q.is_empty() || !self.lifted.is_empty() || !self.coarse.searches.is_empty() || !self.detach_q.is_empty() {
            self.step_searches();
            self.drain_detach();
            self.drain_coarse(usize::MAX);
        }
        work
    }
}

/// Ticks a heavy job waits for another at most (`Game::heavy`).
const HEAVY_WAIT: u8 = 40;
/// A support check in a big world takes waiting changes until it covers this many cells (always at least one).
const STAB_CELLS: i64 = 2_000_000;

/// Recent changed boxes kept for the checks after them.
const STAB_RECENT: usize = 48;

/// Cells a check around a changed box covers.
fn check_cells(b: &[i32; 6]) -> i64 {
    let m = crate::material::MAX_SPAN as i64 + 2;
    [0, 2, 4].iter().map(|&k| (b[k + 1] - b[k]) as i64 + 1 + 2 * m).product()
}

/// Halve boxes whose check would be far over `STAB_CELLS` (a whole shot-up front grown into one box: 130 ms to search):
/// each half is checked on its own, one after the other.
fn split_boxes(b: &mut Vec<[i32; 6]>) {
    let mut i = 0;
    while i < b.len() {
        let k = [0, 2, 4].into_iter().max_by_key(|&k| b[i][k + 1] - b[i][k]).unwrap();
        // (a side no longer than the reach around it gains nothing from a cut)
        if check_cells(&b[i]) <= 2 * STAB_CELLS || b[i][k + 1] - b[i][k] <= 2 * crate::material::MAX_SPAN as i32 {
            i += 1;
            continue;
        }
        let mid = (b[i][k] + b[i][k + 1]) / 2;
        let mut far = b[i];
        far[k] = mid + 1;
        b[i][k + 1] = mid;
        b.push(far);
    }
}

/// Join boxes (x0, x1, z0, z1, y0, y1) whose checks would mostly cover the same cells: where one check around both is
/// no bigger than the two apart.
fn join_boxes(b: &mut Vec<[i32; 6]>) {
    let vol = check_cells;
    let mut i = 0;
    while i < b.len() {
        let hit = (i + 1..b.len()).find_map(|j| {
            let u: [i32; 6] = std::array::from_fn(|k| if k % 2 == 0 { b[i][k].min(b[j][k]) } else { b[i][k].max(b[j][k]) });
            (vol(&u) <= (vol(&b[i]) + vol(&b[j])).min(STAB_CELLS)).then_some((j, u))
        });
        match hit {
            // (grown: look at the ones before it again)
            Some((j, u)) => {
                b[i] = u;
                b.swap_remove(j);
                i = 0;
            }
            None => i += 1,
        }
    }
}

/// Keyframes (wind, strike, hit pose) per swing kind.
fn swing_keys(k: Kind) -> ([f32; 6], [f32; 6], [f32; 6]) {
    match k {
        Kind::Throw => ([0.38, -0.08, -0.18, 0.9, 0.1, -0.1], [0.2, -0.18, -0.8, -0.6, 0.0, 0.1], [0.2, -0.18, -0.8, -0.6, 0.0, 0.1]),
        Kind::Place => ([0.28, -0.2, -0.38, 0.2, 0.0, 0.0], [0.12, -0.16, -0.7, -0.1, 0.0, 0.0], [0.12, -0.16, -0.68, -0.1, 0.0, 0.0]),
        _ => ([0.36, -0.1, -0.32, 1.05, 0.3, -0.25], [0.1, -0.3, -0.78, -1.2, -0.12, 0.3], [0.16, -0.27, -0.62, -0.75, -0.05, 0.2]),
    }
}

/// 12345 -> "12,345".
pub fn fmt_money(v: i64) -> String {
    let s = v.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if v < 0 {
        format!("-{out}")
    } else {
        out
    }
}

impl Game {
    pub(crate) fn look_key_mut(&mut self) -> &mut String {
        &mut self.look_key
    }
}
