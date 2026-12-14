//! Characters: people built from jointed voxel parts at the world's 5 cm scale. Everything about them is data:
//! - `TISSUES`: what each voxel is made of (armour level, bullet drag, cut resistance, bleeding, vital organs);
//! - `BONES`: the skeleton (parent, joint position, joint limits, bleed rate and wound cap, tear strength);
//! - `CLIPS`: animations as channels of waves (bone, axis, base, amplitude, wave, frequency);
//! - `ROLES`: a look (colours and gear), walking speed, gait clip, the reaction to threats, props;
//! - spawns with routes in `level.rs`.
//! A part is a small voxel grid that moves rigidly with its bone. Alive, the bones follow the animation; down or dead,
//! the parts become an XPBD ragdoll (`ragdoll.rs`). Damage, bleeding and limb tearing live in `gore.rs`.

use crate::math::{v3, Quat, V3};
use crate::world::{hash, VS};

// ---------------- tissues ----------------
pub mod tis {
    pub const AIR: u8 = 0;
    pub const SKIN: u8 = 1;
    pub const CLOTH: u8 = 2;
    pub const HAIR: u8 = 3;
    pub const FLESH: u8 = 4;
    pub const BONE: u8 = 5;
    pub const BRAIN: u8 = 6;
    pub const HEART: u8 = 7;
    pub const KEVLAR: u8 = 8;
    pub const HARD: u8 = 9;
    pub const LEATHER: u8 = 10;
}

/// What a voxel of a body is made of. Every damage rule reads these numbers.
#[derive(Clone, Copy, Debug)]
pub struct Tissue {
    pub name: &'static str,
    /// Bullets need penetration above this to pass (FMJ 2, AP 4).
    pub armor: u8,
    /// Bullet energy lost passing one voxel.
    pub drag: f32,
    /// 0 = cuts like flesh, 1 = blades only mark it.
    pub cut: f32,
    /// Bleeding when this voxel is destroyed (litres/s, before the bone's factor).
    pub bleed: f32,
    /// Destroying it kills at once.
    pub vital: bool,
    /// Colour when a recipe does not give one (interior tissue).
    pub col: u32,
    /// Heat (same units as the beam tools' heat) at which it scorches dark, and at which it burns away.
    pub char_at: f32,
    pub burn_at: f32,
    /// Catches fire once scorched: burns on by itself for a while and heats what is around it.
    pub flammable: bool,
}

const fn t(name: &'static str, armor: u8, drag: f32, cut: f32, bleed: f32, vital: bool, col: u32) -> Tissue {
    Tissue { name, armor, drag, cut, bleed, vital, col, char_at: 4.0, burn_at: 10.0, flammable: false }
}
const fn burn(mut ts: Tissue, char_at: f32, burn_at: f32, flammable: bool) -> Tissue {
    ts.char_at = char_at;
    ts.burn_at = burn_at;
    ts.flammable = flammable;
    ts
}
pub static TISSUES: [Tissue; 11] = [
    t("air", 0, 0.0, 0.0, 0.0, false, 0),
    burn(t("skin", 0, 0.03, 0.0, 0.03, false, 0xd8a07a), 3.0, 9.0, false),
    burn(t("cloth", 0, 0.02, 0.1, 0.0, false, 0x808080), 2.0, 5.0, true),
    burn(t("hair", 0, 0.01, 0.0, 0.0, false, 0x3a2a1a), 1.0, 3.0, true),
    burn(t("flesh", 0, 0.05, 0.0, 0.05, false, 0x8e1d1d), 4.0, 10.0, false),
    burn(t("bone", 1, 0.3, 0.7, 0.03, false, 0xe8dfc4), 8.0, 30.0, false),
    burn(t("brain", 0, 0.05, 0.0, 0.2, true, 0xc98a92), 4.0, 10.0, false),
    burn(t("heart", 0, 0.06, 0.0, 0.9, false, 0x6e0d12), 4.0, 10.0, false),
    burn(t("kevlar", 3, 0.6, 1.0, 0.0, false, 0x2b2f2b), 10.0, 25.0, false),
    burn(t("hard", 2, 0.5, 0.8, 0.0, false, 0x1b1d20), 12.0, 35.0, false),
    burn(t("leather", 0, 0.05, 0.3, 0.0, false, 0x2a1d14), 4.0, 12.0, false),
];
/// Seconds a knocked-over person takes to get up (blend from lying to standing), and how long they lie still first.
pub const RISE_S: f32 = 1.1;
pub const GETUP_DELAY: f32 = 2.5;

#[inline]
pub fn tissue(id: u8) -> &'static Tissue {
    &TISSUES[id as usize]
}

// ---------------- skeleton ----------------
pub const NB: usize = 11;
pub mod bone {
    pub const PELVIS: usize = 0;
    pub const TORSO: usize = 1;
    pub const HEAD: usize = 2;
    pub const UARM_L: usize = 3;
    pub const FARM_L: usize = 4;
    pub const UARM_R: usize = 5;
    pub const FARM_R: usize = 6;
    pub const THIGH_L: usize = 7;
    pub const SHIN_L: usize = 8;
    pub const THIGH_R: usize = 9;
    pub const SHIN_R: usize = 10;
}

/// How a joint may bend (child axis measured in the parent's frame).
#[derive(Clone, Copy, Debug)]
pub enum Joint {
    Root,
    /// Any direction within this angle of rest.
    Cone(f32),
    /// Bends backwards only (foot towards -z), little sideways.
    Knee,
    /// Bends forwards only.
    Elbow,
}

#[derive(Clone, Copy, Debug)]
pub struct BoneDef {
    pub name: &'static str,
    pub parent: Option<usize>,
    /// This bone's pivot in the parent's frame (metres). Left side is +x (characters face +z).
    pub anchor: [f32; 3],
    /// +1: the part extends up from its pivot (torso, head); -1: hangs down (limbs).
    pub up: f32,
    pub joint: Joint,
    /// Bleeding multiplier for wounds here and the most one wound can lose (litres).
    pub bleed: f32,
    pub cap: f32,
    /// Impulse (N·s, accumulated, slowly forgiven) that tears this part off its parent.
    pub tear: f32,
    /// Where on screen damage text calls it.
    pub label: &'static str,
}

const fn bd(name: &'static str, parent: Option<usize>, anchor: [f32; 3], up: f32, joint: Joint, bleed: f32, cap: f32, tear: f32, label: &'static str) -> BoneDef {
    BoneDef { name, parent, anchor, up, joint, bleed, cap, tear, label }
}
pub static BONES: [BoneDef; NB] = [
    bd("pelvis", None, [0.0, 0.0, 0.0], 1.0, Joint::Root, 1.2, 0.9, 999.0, "hip"),
    bd("torso", Some(0), [0.0, 0.10, 0.0], 1.0, Joint::Cone(0.7), 1.3, 1.1, 999.0, "chest"),
    bd("head", Some(1), [0.0, 0.45, 0.0], 1.0, Joint::Cone(0.8), 1.0, 0.5, 70.0, "head"),
    bd("upper arm L", Some(1), [0.25, 0.40, 0.0], -1.0, Joint::Cone(2.8), 1.0, 0.6, 46.0, "left arm"),
    bd("forearm L", Some(3), [0.0, -0.30, 0.0], -1.0, Joint::Elbow, 0.7, 0.35, 34.0, "left forearm"),
    bd("upper arm R", Some(1), [-0.25, 0.40, 0.0], -1.0, Joint::Cone(2.8), 1.0, 0.6, 46.0, "right arm"),
    bd("forearm R", Some(5), [0.0, -0.30, 0.0], -1.0, Joint::Elbow, 0.7, 0.35, 34.0, "right forearm"),
    bd("thigh L", Some(0), [0.10, 0.0, 0.0], -1.0, Joint::Cone(1.6), 1.6, 1.0, 70.0, "left thigh"),
    bd("shin L", Some(7), [0.0, -0.45, 0.0], -1.0, Joint::Knee, 0.7, 0.4, 46.0, "left leg"),
    bd("thigh R", Some(0), [-0.10, 0.0, 0.0], -1.0, Joint::Cone(1.6), 1.6, 1.0, 70.0, "right thigh"),
    bd("shin R", Some(9), [0.0, -0.45, 0.0], -1.0, Joint::Knee, 0.7, 0.4, 46.0, "right leg"),
];
/// Shin length to the sole (feet stand on the ground at this distance below the knee).
pub const SOLE: f32 = 0.45;

// ---------------- animation clips (data) ----------------
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wave {
    /// constant
    K,
    S,
    C,
    /// max(0, cos)² and max(0, -cos)²: knees bend on the swing half of a step
    PosC,
    NegC,
    /// max(0, sin)²: occasional gestures
    PosS,
    /// slow look-around with dwell at the ends
    Sweep,
    /// fast tremble
    Jit,
}
/// One animated value: `base + amp * wave(freq * clock + phase)` on bone `b` (index NB = pelvis sideways offset),
/// axis 0/1/2 = pitch (x) / yaw (y) / roll (z).
#[derive(Clone, Copy, Debug)]
pub struct Ch {
    pub b: usize,
    pub a: usize,
    pub base: f32,
    pub amp: f32,
    pub w: Wave,
    pub f: f32,
    pub ph: f32,
}
const fn c(b: usize, a: usize, base: f32, amp: f32, w: Wave, f: f32) -> Ch {
    Ch { b, a, base, amp, w, f, ph: 0.0 }
}
const fn k(b: usize, a: usize, base: f32) -> Ch {
    Ch { b, a, base, amp: 0.0, w: Wave::K, f: 0.0, ph: 0.0 }
}
/// Clock a clip runs on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clock {
    /// seconds
    Time,
    /// walking phase (advances with distance walked)
    Gait,
}
pub struct Clip {
    pub name: &'static str,
    pub clock: Clock,
    pub ch: &'static [Ch],
}
pub const ROOT_X: usize = NB;
use bone::*;
use Wave::*;

pub mod clip {
    pub const WALK: usize = 0;
    pub const STROLL: usize = 1;
    pub const LOOK: usize = 2;
    pub const RADIO: usize = 3;
    pub const AIM: usize = 4;
    pub const PHONE: usize = 5;
    pub const COWER: usize = 6;
    pub const IDLE: usize = 7;
    /// Wounded: walking with one leg favoured.
    pub const LIMP: usize = 8;
    /// Down but conscious: on the knees, one hand on the wound, the other braced on the floor.
    pub const KNEEL: usize = 9;
    /// Down and moving: shuffling on the knees, reaching ahead.
    pub const CRAWL: usize = 10;
    /// Down and fighting back: aiming from the knees (a downed guard still shoots).
    pub const KNEEL_AIM: usize = 11;
    /// Down and pleading: on the knees, hands up.
    pub const KNEEL_COWER: usize = 12;
}

pub static CLIPS: [Clip; 13] = [
    Clip {
        name: "patrol walk",
        clock: Clock::Gait,
        ch: &[
            c(THIGH_L, 0, 0.0, -0.42, S, 1.0),
            c(THIGH_R, 0, 0.0, 0.42, S, 1.0),
            c(SHIN_L, 0, 0.06, 0.85, PosC, 1.0),
            c(SHIN_R, 0, 0.06, 0.85, NegC, 1.0),
            c(UARM_L, 0, 0.0, 0.3, S, 1.0),
            c(UARM_R, 0, 0.0, -0.3, S, 1.0),
            k(UARM_L, 2, 0.07),
            k(UARM_R, 2, -0.07),
            c(FARM_L, 0, -0.35, 0.1, S, 1.0),
            c(FARM_R, 0, -0.35, -0.1, S, 1.0),
            c(PELVIS, 1, 0.0, 0.08, S, 1.0),
            c(TORSO, 1, 0.0, -0.12, S, 1.0),
            k(TORSO, 0, 0.03),
            c(HEAD, 1, 0.0, 0.05, S, 1.0),
        ],
    },
    Clip {
        name: "stroll",
        clock: Clock::Gait,
        ch: &[
            c(THIGH_L, 0, 0.0, -0.36, S, 1.0),
            c(THIGH_R, 0, 0.0, 0.36, S, 1.0),
            c(SHIN_L, 0, 0.08, 0.75, PosC, 1.0),
            c(SHIN_R, 0, 0.08, 0.75, NegC, 1.0),
            c(UARM_L, 0, 0.0, 0.42, S, 1.0),
            c(UARM_R, 0, 0.0, -0.42, S, 1.0),
            k(UARM_L, 2, 0.1),
            k(UARM_R, 2, -0.1),
            c(FARM_L, 0, -0.2, 0.15, S, 1.0),
            c(FARM_R, 0, -0.2, -0.15, S, 1.0),
            c(PELVIS, 1, 0.0, 0.1, S, 1.0),
            c(TORSO, 1, 0.0, -0.1, S, 1.0),
            k(TORSO, 0, 0.08),
            k(HEAD, 0, -0.05),
            c(HEAD, 1, 0.0, 0.3, Sweep, 0.11),
        ],
    },
    Clip {
        name: "look around",
        clock: Clock::Time,
        ch: &[
            c(HEAD, 1, 0.0, 0.75, Sweep, 0.35),
            c(TORSO, 1, 0.0, 0.2, Sweep, 0.35),
            c(TORSO, 0, 0.0, 0.015, S, 1.6),
            k(UARM_L, 0, -0.25),
            k(UARM_L, 2, -0.12),
            k(FARM_L, 0, -1.25),
            k(UARM_R, 0, -0.25),
            k(UARM_R, 2, 0.12),
            k(FARM_R, 0, -1.25),
            k(THIGH_L, 2, 0.05),
            k(THIGH_R, 2, -0.05),
            k(SHIN_L, 2, -0.05),
            k(SHIN_R, 2, 0.05),
            c(ROOT_X, 0, 0.0, 0.015, S, 0.5),
            c(PELVIS, 2, 0.0, 0.03, S, 0.5),
        ],
    },
    Clip {
        name: "radio check",
        clock: Clock::Time,
        ch: &[
            k(UARM_L, 0, -0.6),
            k(UARM_L, 2, -0.15),
            k(FARM_L, 0, -2.2),
            k(HEAD, 2, 0.2),
            k(HEAD, 0, 0.15),
            c(HEAD, 0, 0.0, 0.05, S, 7.0),
            k(UARM_R, 0, -0.05),
            k(UARM_R, 2, -0.06),
            k(FARM_R, 0, -0.25),
            k(THIGH_L, 2, 0.05),
            k(THIGH_R, 2, -0.05),
            k(SHIN_L, 2, -0.05),
            k(SHIN_R, 2, 0.05),
            c(TORSO, 0, 0.0, 0.015, S, 1.6),
        ],
    },
    Clip {
        name: "aim pistol",
        clock: Clock::Time,
        ch: &[
            k(UARM_R, 0, -1.5),
            k(UARM_R, 2, 0.15),
            k(FARM_R, 0, -0.05),
            k(UARM_L, 0, -1.35),
            k(UARM_L, 2, -0.4),
            k(FARM_L, 0, -0.45),
            k(TORSO, 1, -0.1),
            k(HEAD, 0, 0.05),
            k(THIGH_L, 0, -0.18),
            k(THIGH_L, 2, 0.08),
            k(SHIN_L, 0, 0.3),
            k(THIGH_R, 0, 0.14),
            k(THIGH_R, 2, -0.08),
            k(SHIN_R, 0, 0.12),
            c(TORSO, 0, 0.03, 0.012, S, 1.3),
        ],
    },
    Clip {
        name: "phone call",
        clock: Clock::Time,
        ch: &[
            k(UARM_R, 0, -0.45),
            k(UARM_R, 2, -0.45),
            k(FARM_R, 0, -2.45),
            k(HEAD, 2, -0.15),
            c(HEAD, 1, 0.0, 0.25, Sweep, 0.25),
            c(UARM_L, 0, -0.15, -0.25, PosS, 0.9),
            k(UARM_L, 2, 0.08),
            c(FARM_L, 0, -0.5, -0.8, PosS, 0.9),
            c(ROOT_X, 0, 0.0, 0.02, S, 0.4),
            k(THIGH_L, 2, 0.04),
            k(THIGH_R, 2, -0.04),
            c(TORSO, 0, 0.04, 0.015, S, 1.5),
        ],
    },
    Clip {
        name: "hands up",
        clock: Clock::Time,
        ch: &[
            k(UARM_L, 2, 1.55),
            c(UARM_L, 0, -0.2, 0.04, Jit, 1.0),
            k(FARM_L, 2, 1.45),
            k(UARM_R, 2, -1.55),
            c(UARM_R, 0, -0.2, 0.04, Jit, 1.3),
            k(FARM_R, 2, -1.45),
            k(THIGH_L, 0, -0.55),
            k(THIGH_L, 2, 0.08),
            k(SHIN_L, 0, 0.95),
            k(THIGH_R, 0, -0.55),
            k(THIGH_R, 2, -0.08),
            k(SHIN_R, 0, 0.95),
            c(TORSO, 0, 0.3, 0.02, Jit, 0.7),
            k(HEAD, 0, 0.35),
        ],
    },
    Clip { name: "idle", clock: Clock::Time, ch: &[c(TORSO, 0, 0.0, 0.015, S, 1.6), k(UARM_L, 2, 0.05), k(UARM_R, 2, -0.05), k(FARM_L, 0, -0.15), k(FARM_R, 0, -0.15)] },
    Clip {
        name: "limp",
        clock: Clock::Gait,
        ch: &[
            // the left leg stays nearly straight and short-stepped; the body dips and leans over the good leg
            c(THIGH_L, 0, -0.05, -0.22, S, 1.0),
            k(SHIN_L, 0, 0.08),
            c(THIGH_R, 0, 0.0, 0.42, S, 1.0),
            c(SHIN_R, 0, 0.06, 0.9, NegC, 1.0),
            c(TORSO, 2, 0.04, 0.12, S, 1.0),
            k(TORSO, 0, 0.18),
            c(ROOT_X, 0, 0.0, 0.04, S, 1.0),
            k(UARM_L, 0, -0.35),
            k(FARM_L, 0, -1.3),
            k(UARM_L, 2, -0.1),
            c(UARM_R, 0, 0.0, -0.25, S, 1.0),
            k(UARM_R, 2, -0.12),
            k(HEAD, 0, 0.2),
        ],
    },
    Clip {
        name: "kneel hurt",
        clock: Clock::Time,
        ch: &[
            k(THIGH_L, 0, -0.15),
            k(THIGH_L, 2, 0.08),
            k(SHIN_L, 0, 1.5),
            k(THIGH_R, 0, -0.1),
            k(THIGH_R, 2, -0.08),
            k(SHIN_R, 0, 1.5),
            c(TORSO, 0, 0.45, 0.05, S, 0.45),
            c(TORSO, 2, 0.0, 0.04, Jit, 0.6),
            k(UARM_L, 0, -0.45),
            k(UARM_L, 2, -0.15),
            k(FARM_L, 0, -1.55),
            c(UARM_R, 0, -0.75, 0.05, S, 0.45),
            k(UARM_R, 2, -0.15),
            k(FARM_R, 0, -0.1),
            c(HEAD, 0, 0.3, 0.08, S, 0.45),
        ],
    },
    Clip {
        name: "knee crawl",
        clock: Clock::Gait,
        ch: &[
            c(THIGH_L, 0, -0.15, -0.3, S, 1.0),
            c(THIGH_R, 0, -0.15, 0.3, S, 1.0),
            k(SHIN_L, 0, 1.45),
            k(SHIN_R, 0, 1.45),
            k(TORSO, 0, 0.6),
            c(TORSO, 1, 0.0, 0.12, S, 1.0),
            c(UARM_L, 0, -0.95, 0.35, S, 1.0),
            c(UARM_R, 0, -0.95, -0.35, S, 1.0),
            k(UARM_L, 2, -0.1),
            k(UARM_R, 2, 0.1),
            k(FARM_L, 0, -0.2),
            k(FARM_R, 0, -0.2),
            c(PELVIS, 1, 0.0, 0.12, S, 1.0),
            k(HEAD, 0, -0.1),
        ],
    },
    Clip {
        name: "aim from knees",
        clock: Clock::Time,
        ch: &[
            k(THIGH_L, 0, -0.15),
            k(THIGH_L, 2, 0.08),
            k(SHIN_L, 0, 1.5),
            k(THIGH_R, 0, -0.1),
            k(THIGH_R, 2, -0.08),
            k(SHIN_R, 0, 1.5),
            c(TORSO, 0, 0.12, 0.03, Jit, 0.5),
            k(TORSO, 1, -0.1),
            c(UARM_R, 0, -1.45, 0.06, Jit, 0.7),
            k(UARM_R, 2, 0.15),
            k(FARM_R, 0, -0.05),
            k(UARM_L, 0, -1.3),
            k(UARM_L, 2, -0.4),
            k(FARM_L, 0, -0.45),
            k(HEAD, 0, 0.05),
        ],
    },
    Clip {
        name: "plead from knees",
        clock: Clock::Time,
        ch: &[
            k(THIGH_L, 0, -0.15),
            k(THIGH_L, 2, 0.08),
            k(SHIN_L, 0, 1.5),
            k(THIGH_R, 0, -0.1),
            k(THIGH_R, 2, -0.08),
            k(SHIN_R, 0, 1.5),
            c(TORSO, 0, 0.3, 0.03, Jit, 0.7),
            k(UARM_L, 2, 1.45),
            c(UARM_L, 0, -0.3, 0.05, Jit, 1.0),
            k(FARM_L, 2, 1.3),
            k(UARM_R, 2, -1.45),
            c(UARM_R, 0, -0.3, 0.05, Jit, 1.3),
            k(FARM_R, 2, -1.3),
            k(HEAD, 0, 0.4),
        ],
    },
];

fn wave(w: Wave, x: f32) -> f32 {
    match w {
        K => 0.0,
        S => x.sin(),
        C => x.cos(),
        PosC => x.cos().max(0.0).powi(2),
        NegC => (-x.cos()).max(0.0).powi(2),
        PosS => x.sin().max(0.0).powi(2),
        Sweep => (1.6 * x.sin()).clamp(-1.0, 1.0),
        Jit => (x * 37.0).sin() * 0.6 + (x * 23.0 + 1.3).sin() * 0.4,
    }
}

/// Bone rotations (pitch, yaw, roll per bone) and the pelvis sideways offset.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pose {
    pub r: [V3; NB],
    pub ox: f32,
}
impl Pose {
    pub fn eval(clip: &Clip, t: f32, gait: f32) -> Pose {
        let x = if clip.clock == Clock::Gait { gait } else { t * std::f32::consts::TAU };
        let mut p = Pose::default();
        for ch in clip.ch {
            let v = ch.base + ch.amp * wave(ch.w, x * if clip.clock == Clock::Gait { 1.0 } else { ch.f } + ch.ph);
            if ch.b == ROOT_X {
                p.ox += v;
            } else {
                let mut r = p.r[ch.b];
                r.set(ch.a, r.get(ch.a) + v);
                p.r[ch.b] = r;
            }
        }
        p
    }
    pub fn lerp(&self, o: &Pose, k: f32) -> Pose {
        let mut p = *self;
        for i in 0..NB {
            p.r[i] = self.r[i].lerp(o.r[i], k);
        }
        p.ox = self.ox + (o.ox - self.ox) * k;
        p
    }
}

// ---------------- looks and roles (data) ----------------
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub skin: u32,
    pub hair: u32,
    pub top: u32,
    pub long_sleeves: bool,
    pub bottom: u32,
    pub shoes: u32,
    pub belt: u32,
    pub vest: Option<u32>,
    pub cap: Option<u32>,
    pub badge: Option<u32>,
    pub radio: bool,
    pub long_hair: bool,
}

/// A prop drawn as boxes on a bone: (size, offset in the bone frame, colour).
pub struct PropDef {
    pub boxes: &'static [([f32; 3], [f32; 3], u32)],
    /// Bone and offset while one of `clips` plays; `other` (if any) the rest of the time.
    pub clips: &'static [usize],
    pub on: (usize, [f32; 3]),
    pub other: Option<(usize, [f32; 3])>,
}

/// Running for cover: how close counts as there (m), speed against the walk, and the kneel/stand cycle (s) behind it.
const COVER_REACHED: f32 = 0.35;
const COVER_RUN: f32 = 2.2;
const PEEK_DOWN: f32 = 1.6;
const PEEK_UP: f32 = 1.8;

pub struct RoleDef {
    pub name: &'static str,
    pub look: Look,
    pub walk_speed: f32,
    pub gait: usize,
    /// Clip played while a threat is fresh, and for how long a threat lasts.
    pub threat_clip: usize,
    pub threat_hold: f32,
    /// Stride length (m) per gait cycle.
    pub stride: f32,
    /// Litres of blood.
    pub blood: f32,
    pub props: &'static [PropDef],
    /// What blood loss does, as fractions of `blood` left.
    pub vitals: Vitals,
    /// Clip played on the knees while a threat is fresh (fight back or plead).
    pub down_threat_clip: usize,
    /// What they shoot back with (`combat.rs`), if anything.
    pub weapon: Option<&'static crate::combat::NpcWeapon>,
}

/// Stages of blood loss (fractions of the full blood volume). Above `limp` a person is fine; below it they limp
/// and slow; below `down` (or with a leg gone) they drop to their knees but stay awake — they crawl, turn to face a
/// threat and fight back; below `out` they pass out (ragdoll); below `dead` the heart stops.
#[derive(Clone, Copy, Debug)]
pub struct Vitals {
    pub limp: f32,
    pub down: f32,
    pub out: f32,
    pub dead: f32,
    /// Knee-crawl speed (m/s) while down.
    pub crawl: f32,
}

pub mod role {
    pub const GUARD: usize = 0;
    pub const CIVILIAN: usize = 1;
}

const PISTOL: &[([f32; 3], [f32; 3], u32)] = &[([0.03, 0.17, 0.034], [0.0, -0.03, 0.0], 0x1d1f22), ([0.028, 0.035, 0.09], [0.0, 0.03, -0.05], 0x2a2c2f)];
const PHONE: &[([f32; 3], [f32; 3], u32)] = &[([0.02, 0.13, 0.065], [0.0, 0.0, 0.0], 0x14171b)];

pub static ROLES: [RoleDef; 2] = [
    RoleDef {
        name: "Security guard",
        look: Look {
            skin: 0x8d5a3c,
            hair: 0x16120f,
            top: 0x2c3e5c,
            long_sleeves: true,
            bottom: 0x232a36,
            shoes: 0x141414,
            belt: 0x111111,
            vest: Some(0x30352f),
            cap: Some(0x24324a),
            badge: Some(0xd9b23c),
            radio: true,
            long_hair: false,
        },
        walk_speed: 1.25,
        gait: clip::WALK,
        threat_clip: clip::AIM,
        threat_hold: 7.0,
        stride: 1.5,
        blood: 5.2,
        props: &[PropDef { boxes: PISTOL, clips: &[clip::AIM, clip::KNEEL_AIM], on: (FARM_R, [0.0, -0.42, 0.02]), other: Some((PELVIS, [-0.19, -0.04, 0.0])) }],
        vitals: Vitals { limp: 0.82, down: 0.52, out: 0.34, dead: 0.24, crawl: 0.32 },
        down_threat_clip: clip::KNEEL_AIM,
        weapon: Some(&crate::combat::PISTOL),
    },
    RoleDef {
        name: "Civilian",
        look: Look {
            skin: 0xe0b08a,
            hair: 0x5a3a22,
            top: 0x2e8b7e,
            long_sleeves: false,
            bottom: 0x3d5f8f,
            shoes: 0xe6e6e6,
            belt: 0x3a2a1e,
            vest: None,
            cap: None,
            badge: None,
            radio: false,
            long_hair: true,
        },
        walk_speed: 1.0,
        gait: clip::STROLL,
        threat_clip: clip::COWER,
        threat_hold: 9.0,
        stride: 1.3,
        blood: 4.8,
        props: &[PropDef { boxes: PHONE, clips: &[clip::PHONE], on: (FARM_R, [0.0, -0.37, 0.05]), other: None }],
        vitals: Vitals { limp: 0.85, down: 0.58, out: 0.38, dead: 0.26, crawl: 0.28 },
        down_threat_clip: clip::KNEEL_COWER,
        weapon: None,
    },
];

/// A stop on a route: walk there, then optionally play a clip for some seconds.
#[derive(Clone, Copy, Debug)]
pub struct Waypoint {
    pub p: V3,
    pub act: Option<(usize, f32)>,
}

// ---------------- voxel recipe ----------------
/// A box of cells in a part's frame (pivot at cell corner 0). `solid` boxes make the shape; paint boxes only colour
/// voxels whose depth below the surface is within `dmin..=dmax`. Later boxes win.
#[derive(Clone, Copy, Debug)]
struct Bx {
    part: usize,
    a: [i32; 3],
    b: [i32; 3],
    tis: u8,
    col: u32,
    solid: bool,
    dmin: u8,
    dmax: u8,
}
fn sb(part: usize, a: [i32; 3], b: [i32; 3], tis: u8, col: u32) -> Bx {
    Bx { part, a, b, tis, col, solid: true, dmin: 0, dmax: 0 }
}
fn pb(part: usize, a: [i32; 3], b: [i32; 3], tis: u8, col: u32, dmin: u8, dmax: u8) -> Bx {
    Bx { part, a, b, tis, col, solid: false, dmin, dmax }
}

/// Mirror a left-side box to the right side part.
fn mirror(b: Bx, part: usize) -> Bx {
    Bx { part, a: [-b.b[0], b.a[1], b.a[2]], b: [-b.a[0], b.b[1], b.b[2]], ..b }
}

fn recipe(l: &Look) -> Vec<Bx> {
    let mut v = Vec::new();
    // pelvis
    v.push(sb(PELVIS, [-3, -1, -2], [3, 2, 2], tis::CLOTH, l.bottom));
    v.push(pb(PELVIS, [-3, 1, -2], [3, 2, 2], tis::LEATHER, l.belt, 0, 0));
    if l.badge.is_some() {
        v.push(pb(PELVIS, [0, 1, 1], [1, 2, 2], tis::HARD, 0xb8b8b0, 0, 0));
    }
    // torso
    v.push(sb(TORSO, [-4, 0, -2], [4, 9, 2], tis::CLOTH, l.top));
    v.push(sb(TORSO, [-3, 4, 2], [3, 8, 3], tis::CLOTH, l.top));
    v.push(sb(TORSO, [-1, 9, -1], [1, 10, 1], tis::SKIN, l.skin));
    if let Some(vc) = l.vest {
        v.push(sb(TORSO, [-4, 1, 2], [4, 8, 3], tis::KEVLAR, vc));
        v.push(sb(TORSO, [-4, 1, -3], [4, 8, -2], tis::KEVLAR, vc));
        v.push(pb(TORSO, [-4, 1, -3], [4, 8, 3], tis::KEVLAR, vc, 0, 0));
    }
    if let Some(bc) = l.badge {
        v.push(pb(TORSO, [-3, 6, 2], [-2, 7, 3], tis::HARD, bc, 0, 0));
    }
    if l.radio {
        v.push(sb(TORSO, [1, 6, 3], [3, 8, 4], tis::HARD, 0x15171a));
    }
    v.push(pb(TORSO, [0, 4, -1], [2, 6, 1], tis::HEART, TISSUES[tis::HEART as usize].col, 1, 9));
    // head
    v.push(sb(HEAD, [-1, 0, -1], [1, 1, 1], tis::SKIN, l.skin));
    v.push(sb(HEAD, [-2, 1, -2], [3, 6, 3], tis::SKIN, l.skin));
    v.push(sb(HEAD, [0, 3, 3], [1, 4, 4], tis::SKIN, l.skin));
    v.push(pb(HEAD, [-2, 5, -2], [3, 6, 3], tis::HAIR, l.hair, 0, 0));
    v.push(pb(HEAD, [-2, 2, -2], [3, 6, -1], tis::HAIR, l.hair, 0, 0));
    if l.long_hair {
        v.push(pb(HEAD, [-2, 3, -2], [-1, 6, 1], tis::HAIR, l.hair, 0, 0));
        v.push(pb(HEAD, [2, 3, -2], [3, 6, 1], tis::HAIR, l.hair, 0, 0));
    }
    v.push(pb(HEAD, [-1, 4, 2], [0, 5, 3], tis::SKIN, 0x1e1a18, 0, 0));
    v.push(pb(HEAD, [1, 4, 2], [2, 5, 3], tis::SKIN, 0x1e1a18, 0, 0));
    v.push(pb(HEAD, [0, 2, 2], [1, 3, 3], tis::SKIN, 0x9a5a50, 0, 0));
    v.push(pb(HEAD, [-1, 2, -1], [2, 5, 2], tis::BRAIN, TISSUES[tis::BRAIN as usize].col, 1, 9));
    if let Some(cc) = l.cap {
        v.push(sb(HEAD, [-2, 6, -2], [3, 7, 3], tis::CLOTH, cc));
        v.push(sb(HEAD, [-2, 6, 3], [3, 7, 5], tis::CLOTH, 0x111418));
    }
    // left arm (mirrored below)
    let arm = |v: &mut Vec<Bx>| {
        let n0 = v.len();
        v.push(sb(UARM_L, [-1, -6, -1], [1, 1, 1], tis::SKIN, l.skin));
        v.push(pb(UARM_L, [-1, if l.long_sleeves { -6 } else { -3 }, -1], [1, 1, 1], tis::CLOTH, l.top, 0, 9));
        v.push(sb(FARM_L, [-1, -8, -1], [1, 0, 1], tis::SKIN, l.skin));
        if l.long_sleeves {
            v.push(pb(FARM_L, [-1, -6, -1], [1, 0, 1], tis::CLOTH, l.top, 0, 9));
        }
        v.push(sb(THIGH_L, [-1, -9, -1], [1, 0, 2], tis::CLOTH, l.bottom));
        v.push(sb(SHIN_L, [-1, -9, -1], [1, 0, 1], tis::CLOTH, l.bottom));
        v.push(sb(SHIN_L, [-1, -9, 1], [1, -7, 3], tis::LEATHER, l.shoes));
        v.push(pb(SHIN_L, [-1, -9, -1], [1, -7, 1], tis::LEATHER, l.shoes, 0, 9));
        let left: Vec<Bx> = v[n0..].to_vec();
        for b in left {
            let rp = match b.part {
                UARM_L => UARM_R,
                FARM_L => FARM_R,
                THIGH_L => THIGH_R,
                _ => SHIN_R,
            };
            v.push(mirror(b, rp));
        }
    };
    arm(&mut v);
    v
}

// ---------------- parts ----------------
pub struct Part {
    /// Bone this part came from (severed pieces keep their source bone's stats).
    pub bone: usize,
    pub gw: i32,
    pub gh: i32,
    pub gd: i32,
    /// Cell coordinates of grid cell (0,0,0) relative to the pivot.
    pub o: [i32; 3],
    pub tis: Vec<u8>,
    pub col: Vec<[u8; 3]>,
    /// Blood soaked into the surface (0-255).
    pub gore: Vec<u8>,
    pub parent: Option<usize>,
    /// This part's pivot in the parent's frame.
    pub anchor: V3,
    /// Severed: no longer follows the animation.
    pub free: bool,
    /// Pivot position and orientation in the world.
    pub pos: V3,
    pub q: Quat,
    /// Velocity of the centre of mass and angular velocity (world).
    pub v: V3,
    pub av: V3,
    /// Centre of mass in the part frame, mass (kg), inverse principal inertia (part axes).
    pub com: V3,
    pub mass: f32,
    pub inv: [f32; 3],
    /// Contact sample points (part frame).
    pub samp: Vec<V3>,
    pub n: u32,
    /// Voxels near the joint when whole: losing them weakens the joint.
    pub slab0: u32,
    /// Parent voxels around this part's joint when whole (the other side of the joint).
    pub pslab0: u32,
    pub strain: f32,
    pub rev: u32,
}

impl Part {
    #[inline]
    pub fn idx(&self, i: i32, j: i32, k: i32) -> usize {
        (i + self.gw * (k + self.gd * j)) as usize
    }
    #[inline]
    pub fn get(&self, i: i32, j: i32, k: i32) -> u8 {
        if i < 0 || j < 0 || k < 0 || i >= self.gw || j >= self.gh || k >= self.gd {
            0
        } else {
            self.tis[self.idx(i, j, k)]
        }
    }
    #[inline]
    pub fn cell_of(&self, n: usize) -> (i32, i32, i32) {
        let n = n as i32;
        (n % self.gw, n / (self.gw * self.gd), (n / self.gw) % self.gd)
    }
    /// Centre of grid cell (i,j,k) in the part frame (metres, pivot = origin).
    #[inline]
    pub fn local(&self, i: i32, j: i32, k: i32) -> V3 {
        v3((self.o[0] + i) as f32 * VS + VS * 0.5, (self.o[1] + j) as f32 * VS + VS * 0.5, (self.o[2] + k) as f32 * VS + VS * 0.5)
    }
    /// Part-frame point to grid metres (for DDA).
    #[inline]
    pub fn to_grid(&self, l: V3) -> V3 {
        v3(l.x - self.o[0] as f32 * VS, l.y - self.o[1] as f32 * VS, l.z - self.o[2] as f32 * VS)
    }
    #[inline]
    pub fn to_world(&self, l: V3) -> V3 {
        self.pos + self.q.rot(l)
    }
    #[inline]
    pub fn to_local(&self, p: V3) -> V3 {
        self.q.conj().rot(p - self.pos)
    }
    /// Centre of mass in the world.
    #[inline]
    pub fn x(&self) -> V3 {
        self.pos + self.q.rot(self.com)
    }
    /// sRGB colour of a voxel with its soaked blood.
    pub fn color(&self, n: usize) -> [f32; 3] {
        let c = self.col[n];
        let g = self.gore[n] as f32 / 255.0 * 0.85;
        let b = [0.42, 0.03, 0.03];
        [
            (c[0] as f32 / 255.0) * (1.0 - g) + b[0] * g,
            (c[1] as f32 / 255.0) * (1.0 - g) + b[1] * g,
            (c[2] as f32 / 255.0) * (1.0 - g) + b[2] * g,
        ]
    }
    /// Voxels close to the joint (pivot).
    pub fn slab(&self) -> u32 {
        self.slab_at(V3::ZERO)
    }
    /// Voxels within 10 cm of local point `c` (what still holds a joint there).
    pub fn slab_at(&self, c: V3) -> u32 {
        let mut n = 0;
        for j in 0..self.gh {
            for kz in 0..self.gd {
                for i in 0..self.gw {
                    if self.tis[self.idx(i, j, kz)] != 0 && self.local(i, j, kz).dist(c) < 0.1 {
                        n += 1;
                    }
                }
            }
        }
        n
    }
    /// Recompute mass, centre, inertia and contact samples after the voxels changed.
    pub fn refresh(&mut self, vm: f32) {
        let (mut n, mut s) = (0u32, V3::ZERO);
        for j in 0..self.gh {
            for kz in 0..self.gd {
                for i in 0..self.gw {
                    if self.tis[self.idx(i, j, kz)] != 0 {
                        n += 1;
                        s += self.local(i, j, kz);
                    }
                }
            }
        }
        self.n = n;
        self.rev += 1;
        if n == 0 {
            self.mass = 0.0;
            self.samp.clear();
            return;
        }
        let com = s / n as f32;
        let (mut ix, mut iy, mut iz) = (0.0, 0.0, 0.0);
        let mut smp = Vec::new();
        for j in 0..self.gh {
            for kz in 0..self.gd {
                for i in 0..self.gw {
                    if self.tis[self.idx(i, j, kz)] == 0 {
                        continue;
                    }
                    let l = self.local(i, j, kz) - com;
                    ix += l.y * l.y + l.z * l.z;
                    iy += l.x * l.x + l.z * l.z;
                    iz += l.x * l.x + l.y * l.y;
                    for (a, b, c) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                        if self.get(i + a, j + b, kz + c) == 0 {
                            smp.push(self.local(i, j, kz) + v3(a as f32, b as f32, c as f32) * (VS * 0.45));
                        }
                    }
                }
            }
        }
        let e = n as f32 * VS * VS / 6.0;
        self.inv = [1.0 / ((ix + e) * vm), 1.0 / ((iy + e) * vm), 1.0 / ((iz + e) * vm)];
        // keep a spread of samples: every k-th plus the extremes along the part's long axis
        let step = smp.len().div_ceil(28).max(1);
        let mut out: Vec<V3> = smp.iter().copied().step_by(step).collect();
        for a in 0..3 {
            if let Some(m) = smp.iter().copied().min_by(|p, q| p.get(a).total_cmp(&q.get(a))) {
                out.push(m);
            }
            if let Some(m) = smp.iter().copied().max_by(|p, q| p.get(a).total_cmp(&q.get(a))) {
                out.push(m);
            }
        }
        // moving the centre of mass keeps the pivot where it is (pos is the pivot)
        self.com = com;
        self.mass = n as f32 * vm;
        self.samp = out;
    }
    /// Inverse inertia applied to a world vector.
    #[inline]
    pub fn iw(&self, v: V3) -> V3 {
        let mut l = self.q.conj().rot(v);
        l.x *= self.inv[0];
        l.y *= self.inv[1];
        l.z *= self.inv[2];
        self.q.rot(l)
    }
}

/// Voxelise a role's look into parts (pivot frames, unposed).
pub fn build_parts(l: &Look) -> Vec<Part> {
    let boxes = recipe(l);
    let mut parts = Vec::with_capacity(NB);
    for b in 0..NB {
        let mine: Vec<&Bx> = boxes.iter().filter(|x| x.part == b).collect();
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for x in mine.iter().filter(|x| x.solid) {
            for a in 0..3 {
                lo[a] = lo[a].min(x.a[a]);
                hi[a] = hi[a].max(x.b[a]);
            }
        }
        let (gw, gh, gd) = (hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]);
        let nn = (gw * gh * gd) as usize;
        let mut p = Part {
            bone: b,
            gw,
            gh,
            gd,
            o: lo,
            tis: vec![0; nn],
            col: vec![[0; 3]; nn],
            gore: vec![0; nn],
            parent: BONES[b].parent,
            anchor: v3(BONES[b].anchor[0], BONES[b].anchor[1], BONES[b].anchor[2]),
            free: false,
            pos: V3::ZERO,
            q: Quat::IDENTITY,
            v: V3::ZERO,
            av: V3::ZERO,
            com: V3::ZERO,
            mass: 0.0,
            inv: [1.0; 3],
            samp: Vec::new(),
            n: 0,
            slab0: 0,
            pslab0: 0,
            strain: 0.0,
            rev: 0,
        };
        let inside = |x: &Bx, c: [i32; 3]| (0..3).all(|a| c[a] >= x.a[a] && c[a] < x.b[a]);
        for j in 0..gh {
            for kz in 0..gd {
                for i in 0..gw {
                    let c = [lo[0] + i, lo[1] + j, lo[2] + kz];
                    if mine.iter().any(|x| x.solid && inside(x, c)) {
                        let n = p.idx(i, j, kz);
                        p.tis[n] = tis::FLESH;
                    }
                }
            }
        }
        // depth below the surface (0 = touches air)
        let mut depth = vec![255u8; nn];
        let mut queue = std::collections::VecDeque::new();
        for n in 0..nn {
            if p.tis[n] == 0 {
                continue;
            }
            let (i, j, kz) = p.cell_of(n);
            if [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)].iter().any(|&(a, b2, c2)| p.get(i + a, j + b2, kz + c2) == 0) {
                depth[n] = 0;
                queue.push_back(n);
            }
        }
        while let Some(n) = queue.pop_front() {
            let (i, j, kz) = p.cell_of(n);
            for (a, b2, c2) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (x, y, z) = (i + a, j + b2, kz + c2);
                if p.get(x, y, z) != 0 {
                    let m = p.idx(x, y, z);
                    if depth[m] == 255 {
                        depth[m] = depth[n] + 1;
                        queue.push_back(m);
                    }
                }
            }
        }
        for n in 0..nn {
            if p.tis[n] == 0 {
                continue;
            }
            let (i, j, kz) = p.cell_of(n);
            let c = [lo[0] + i, lo[1] + j, lo[2] + kz];
            let d = depth[n];
            let mut pick: Option<&Bx> = None;
            for x in &mine {
                if inside(x, c) && (x.solid && d == 0 || !x.solid && d >= x.dmin && d <= x.dmax) {
                    pick = Some(x);
                }
            }
            // solid boxes colour only their surface; deeper voxels are flesh unless something paints them
            let (tid, col) = match pick {
                Some(x) if x.solid && d > 0 => (tis::FLESH, TISSUES[tis::FLESH as usize].col),
                Some(x) => (x.tis, x.col),
                None => (tis::FLESH, TISSUES[tis::FLESH as usize].col),
            };
            // armour and hard gear are solid through
            let (tid, col) = if d > 0 && pick.is_some_and(|x| x.solid && (x.tis == tis::KEVLAR || x.tis == tis::HARD)) { (pick.unwrap().tis, pick.unwrap().col) } else { (tid, col) };
            p.tis[n] = tid;
            let h = hash(c[0] + b as i32 * 31, c[1], c[2]);
            let kk = 0.93 + h * 0.12;
            p.col[n] = [
                (((col >> 16) & 255) as f32 * kk).min(255.0) as u8,
                (((col >> 8) & 255) as f32 * kk).min(255.0) as u8,
                ((col & 255) as f32 * kk).min(255.0) as u8,
            ];
        }
        parts.push(p);
    }
    parts
}

// ---------------- the character ----------------
#[derive(Clone, Copy, Debug)]
pub struct Wound {
    pub part: usize,
    /// Position and outward normal in the part frame.
    pub lp: V3,
    pub ln: V3,
    /// Litres per second while the heart beats, litres it can still lose, litres it started with.
    pub rate: f32,
    pub left: f32,
    pub cap: f32,
    /// Spurts with the heartbeat.
    pub arterial: bool,
    /// Litres waiting to leave as the next droplet.
    pub acc: f32,
}

pub struct Character {
    pub id: u32,
    pub role: usize,
    pub parts: Vec<Part>,
    /// Kilograms per voxel (so every body weighs about the same whatever its voxel count).
    pub vm: f32,
    /// Ground point under the pelvis and facing (yaw 0 faces +z).
    pub pos: V3,
    pub yaw: f32,
    /// Awake and animated; false once out (ragdoll).
    pub conscious: bool,
    /// Awake but on the knees (blood loss or a lost leg): crawls, still turns on threats and fights back.
    pub downed: bool,
    pub ragdoll: bool,
    /// Heart beating (bleeding pulses).
    pub beating: bool,
    pub blood: f32,
    pub blood0: f32,
    pub wounds: Vec<Wound>,
    pub beat: f32,
    pub clip: usize,
    pub clip_t: f32,
    pub prev: Pose,
    pub pose: Pose,
    pub blend: f32,
    pub gait: f32,
    pub route: Vec<Waypoint>,
    pub wp: usize,
    pub hold: f32,
    pub hold_clip: Option<usize>,
    pub threat: f32,
    pub threat_at: V3,
    pub flinch: [V3; NB],
    pub rest_t: f32,
    pub asleep: bool,
    /// Knocked over but not badly hurt: seconds of lying still left before getting up (0 = staying down).
    pub getup: f32,
    /// Navigation (`nav.rs`): detour points to the next route point, seconds to the next check, the route point
    /// the path was made for, and where to head now (None = straight to the route point).
    pub path: Vec<V3>,
    pub nav_t: f32,
    pub nav_goal: usize,
    pub steer: Option<V3>,
    /// Seconds to the next shot (`combat.rs`).
    pub shot_t: f32,
    /// Where an armed person runs to get out of the player's line of fire (`combat.rs` `npc_cover`), if anywhere;
    /// time at it (they kneel behind it, then stand to fire over it) and until the next search.
    pub cover: Option<V3>,
    pub peek_t: f32,
    pub cover_t: f32,
    /// Getting up: progress 0..1 of the blend from where the ragdoll left each part into the animation, and those
    /// part placements.
    pub rise: f32,
    pub rise_from: Vec<(V3, Quat)>,
    /// What put them down ("" while fine).
    pub cause: String,
    /// Radiation dose soaked up (Sv; see `radiation`).
    pub dose: f32,
    /// Debug: hold position and the current clip.
    pub frozen: bool,
    /// Push gathered in the last moment (N·s, fades) and the sliding stagger it gives a standing person (m/s): see
    /// `contact::shove_char`.
    pub shove: V3,
    pub stagger: V3,
    /// Heat per voxel ((part, cell) -> heat), cooling like world heat.
    pub heat: std::collections::HashMap<(u16, u32), f32>,
    /// Burning clothing or hair: seconds left and where (part, part-frame point).
    pub fire: f32,
    pub fire_at: (usize, V3),
    /// Seconds until the next pain reaction to heat.
    pub pain_t: f32,
}


impl Character {
    /// The window moved (big worlds): move everything this person holds in world space by `d`.
    pub fn shift(&mut self, d: V3) {
        self.pos += d;
        self.threat_at += d;
        self.fire_at.1 += d;
        for w in &mut self.route {
            w.p += d;
        }
        for p in &mut self.path {
            *p += d;
        }
        for p in &mut self.parts {
            p.pos += d;
        }
    }

    pub fn new(id: u32, role: usize, pos: V3, yaw: f32, route: Vec<Waypoint>) -> Self {
        let r = &ROLES[role];
        let mut parts = build_parts(&r.look);
        let total: u32 = parts.iter().map(|p| p.tis.iter().filter(|&&t| t != 0).count() as u32).sum();
        let vm = 75.0 / total.max(1) as f32;
        for p in &mut parts {
            p.refresh(vm);
            p.slab0 = p.slab();
        }
        for k in 0..parts.len() {
            if let Some(pa) = parts[k].parent {
                parts[k].pslab0 = parts[pa].slab_at(parts[k].anchor);
            }
        }
        let mut c = Character {
            id,
            role,
            parts,
            vm,
            pos,
            yaw,
            conscious: true,
            dose: 0.0,
            downed: false,
            ragdoll: false,
            beating: true,
            blood: r.blood,
            blood0: r.blood,
            wounds: Vec::new(),
            beat: 0.0,
            clip: clip::IDLE,
            clip_t: 0.0,
            prev: Pose::default(),
            pose: Pose::default(),
            blend: 1.0,
            gait: 0.0,
            route,
            wp: 0,
            hold: 0.0,
            hold_clip: None,
            threat: 0.0,
            threat_at: V3::ZERO,
            flinch: [V3::ZERO; NB],
            rest_t: 0.0,
            asleep: false,
            getup: 0.0,
            path: Vec::new(),
            nav_t: 0.0,
            nav_goal: usize::MAX,
            steer: None,
            shot_t: 0.7,
            cover: None,
            peek_t: 0.0,
            cover_t: 0.0,
            rise: 1.0,
            rise_from: Vec::new(),
            cause: String::new(),
            frozen: false,
            shove: V3::ZERO,
            stagger: V3::ZERO,
            heat: Default::default(),
            fire: 0.0,
            fire_at: (0, V3::ZERO),
            pain_t: 0.0,
        };
        c.pose = Pose::eval(&CLIPS[c.clip], 0.0, 0.0);
        c.pose_parts(c.pose, 0.0);
        c
    }
    pub fn def(&self) -> &'static RoleDef {
        &ROLES[self.role]
    }
    /// Blood left as a fraction (the character's health).
    pub fn health(&self) -> f32 {
        (self.blood / self.blood0).clamp(0.0, 1.0)
    }
    pub fn dead(&self) -> bool {
        !self.beating
    }
    /// Centre (pelvis) in the world.
    pub fn center(&self) -> V3 {
        self.parts[PELVIS].x()
    }

    /// Switch clip with a short cross-fade.
    pub fn play(&mut self, clip: usize) {
        if clip != self.clip {
            self.prev = self.pose;
            self.blend = 0.0;
            self.clip = clip;
            self.clip_t = 0.0;
        }
    }

    /// Forward kinematics in the character's own frame (pelvis pivot over the origin); returns (pivot, rotation).
    fn fk(&self, p: &Pose) -> [(V3, Quat); NB] {
        let mut out = [(V3::ZERO, Quat::IDENTITY); NB];
        for b in 0..NB {
            let r = p.r[b] + self.flinch[b];
            let ql = Quat::from_euler_xyz(r.x, r.y, r.z);
            match BONES[b].parent {
                None => out[b] = (v3(p.ox, 0.0, 0.0), ql),
                Some(pa) => {
                    let (pp, pq) = out[pa];
                    let a = BONES[b].anchor;
                    out[b] = (pp + pq.rot(v3(a[0], a[1], a[2])), pq.mul(ql));
                }
            }
        }
        out
    }

    /// Put the attached parts where the pose says (kinematic), with velocities from the move.
    pub fn pose_parts(&mut self, p: Pose, dt: f32) {
        let f = self.fk(&p);
        // stand on the lowest sole
        let mut low = f32::MAX;
        for s in [SHIN_L, SHIN_R] {
            if self.parts[s].free {
                continue;
            }
            let (pv, q) = f[s];
            let y = (pv + q.rot(v3(0.0, -SOLE, 0.0))).y;
            low = low.min(y);
        }
        if low == f32::MAX {
            low = -0.9;
        }
        let yq = Quat::from_axis_angle(V3::Y, self.yaw);
        let base = self.pos + v3(0.0, -low, 0.0);
        for (b, (pv, q)) in f.iter().enumerate() {
            let part = &mut self.parts[b];
            if part.free {
                continue;
            }
            let mut np = base + yq.rot(*pv);
            let mut nq = yq.mul(*q);
            if self.rise < 1.0 {
                if let Some(&(fp, fq)) = self.rise_from.get(b) {
                    // getting up: from where the part lay to where the animation has it (pivot and centre)
                    let k = self.rise * self.rise * (3.0 - 2.0 * self.rise);
                    let s = if fq.x * nq.x + fq.y * nq.y + fq.z * nq.z + fq.w * nq.w < 0.0 { -1.0 } else { 1.0 };
                    nq = Quat { x: fq.x * (1.0 - k) + nq.x * k * s, y: fq.y * (1.0 - k) + nq.y * k * s, z: fq.z * (1.0 - k) + nq.z * k * s, w: fq.w * (1.0 - k) + nq.w * k * s }.normalize();
                    np = fp.lerp(np, k);
                }
            }
            if dt > 0.0 {
                let x0 = part.x();
                let x1 = np + nq.rot(part.com);
                part.v = (x1 - x0) / dt;
                let dq = nq.mul(part.q.conj());
                let s = if dq.w < 0.0 { -2.0 } else { 2.0 };
                part.av = v3(dq.x, dq.y, dq.z) * (s / dt);
            }
            part.pos = np;
            part.q = nq;
        }
    }

    /// Animation + routine for a conscious character. `player` is where the player stands.
    pub fn think(&mut self, dt: f32, ground: &dyn Fn(V3) -> f32) {
        let def = self.def();
        let vit = def.vitals;
        let mut speed = 0.0;
        let hurt = self.health() < vit.limp;
        if self.frozen {
            // hold still
        } else if self.downed {
            // on the knees: face a threat and fight back or plead; otherwise crawl on along the route
            if self.threat > 0.0 {
                self.threat -= dt;
                self.play(def.down_threat_clip);
                self.face(self.threat_at, dt, 1.6);
            } else if !self.route.is_empty() {
                let wpt = self.route[self.wp % self.route.len()];
                let to = v3(wpt.p.x - self.pos.x, 0.0, wpt.p.z - self.pos.z);
                if to.len() < 0.25 {
                    self.wp = (self.wp + 1) % self.route.len();
                    self.play(clip::KNEEL);
                } else {
                    self.play(clip::CRAWL);
                    let turn = self.face(self.steer.unwrap_or(wpt.p), dt, 1.2);
                    speed = vit.crawl * (1.0 - turn.abs().min(1.2) / 1.2 * 0.9) * (0.4 + 0.6 * self.health());
                    let fwd = v3(self.yaw.sin(), 0.0, self.yaw.cos());
                    self.pos += fwd * (speed * dt);
                }
            } else {
                self.play(clip::KNEEL);
            }
        } else if self.threat > 0.0 {
            self.threat -= dt;
            match self.cover {
                Some(c) if v3(c.x - self.pos.x, 0.0, c.z - self.pos.z).len() > COVER_REACHED => {
                    // run for cover
                    self.play(def.gait);
                    let turn = self.face(c, dt, 5.0);
                    speed = def.walk_speed * COVER_RUN * (1.0 - turn.abs().min(1.2) / 1.2 * 0.7);
                    let fwd = v3(self.yaw.sin(), 0.0, self.yaw.cos());
                    self.pos += fwd * (speed * dt);
                    self.peek_t = 0.0;
                }
                Some(_) => {
                    // behind cover: down, then up to fire over it
                    self.peek_t += dt;
                    let up = (self.peek_t % (PEEK_DOWN + PEEK_UP)) >= PEEK_DOWN;
                    self.play(if up { def.threat_clip } else { clip::KNEEL_AIM });
                    self.face(self.threat_at, dt, 4.0);
                }
                None => {
                    self.play(def.threat_clip);
                    self.face(self.threat_at, dt, 4.0);
                }
            }
        } else if self.hold > 0.0 {
            self.hold -= dt;
            if let Some(c) = self.hold_clip {
                self.play(c);
            }
        } else if !self.route.is_empty() {
            let wpt = self.route[self.wp % self.route.len()];
            let to = v3(wpt.p.x - self.pos.x, 0.0, wpt.p.z - self.pos.z);
            let d = to.len();
            if d < 0.2 {
                self.wp = (self.wp + 1) % self.route.len();
                if let Some((c, s)) = wpt.act {
                    self.hold = s;
                    self.hold_clip = Some(c);
                    self.play(c);
                }
            } else {
                self.play(if hurt { clip::LIMP } else { def.gait });
                let turn = self.face(self.steer.unwrap_or(wpt.p), dt, 2.6);
                // slow down while turning; wounded people limp slower
                let limp = if hurt { 0.45 } else { 1.0 };
                speed = def.walk_speed * limp * (1.0 - turn.abs().min(1.2) / 1.2 * 0.8) * (0.5 + 0.5 * self.health().powi(2));
                let fwd = v3(self.yaw.sin(), 0.0, self.yaw.cos());
                self.pos += fwd * (speed * dt);
            }
        } else {
            self.play(clip::IDLE);
        }
        self.pos.y += (ground(self.pos) - self.pos.y) * (dt * 12.0).min(1.0);
        self.clip_t += dt;
        let stride = if self.downed { 0.45 } else if hurt { def.stride * 0.6 } else { def.stride };
        self.gait += speed * dt / stride * std::f32::consts::TAU;
        self.blend = (self.blend + dt / 0.35).min(1.0);
        let cur = Pose::eval(&CLIPS[self.clip], self.clip_t, self.gait);
        let k = self.blend * self.blend * (3.0 - 2.0 * self.blend);
        self.pose = self.prev.lerp(&cur, k);
        for f in &mut self.flinch {
            *f *= 0.002f32.powf(dt);
        }
        if self.rise < 1.0 {
            self.rise = (self.rise + dt / RISE_S).min(1.0);
        }
        self.pose_parts(self.pose, dt);
    }

    /// Stand back up from a knock-down: awake and animated again where the pelvis lies (`ground` is the floor height
    /// there), facing the way the body lay; the parts blend from the ragdoll into the standing pose over `RISE_S`.
    pub fn stand_up(&mut self, ground: f32) {
        let pel = &self.parts[bone::PELVIS];
        let x = pel.x();
        let mut f = pel.q.rot(v3(0.0, 0.0, 1.0));
        if f.x * f.x + f.z * f.z < 0.1 {
            // lying flat on the back or front: the head end says which way to face
            f = pel.q.rot(V3::Y);
        }
        self.yaw = f.x.atan2(f.z);
        self.pos = v3(x.x, ground, x.z);
        self.rise_from = self.parts.iter().map(|p| (p.pos, p.q)).collect();
        self.rise = 0.0;
        self.conscious = true;
        self.ragdoll = false;
        self.asleep = false;
        self.getup = 0.0;
        self.cause.clear();
        self.shove = V3::ZERO;
        self.stagger = V3::ZERO;
        self.clip = clip::IDLE;
        self.clip_t = 0.0;
        self.blend = 1.0;
        for p in &mut self.parts {
            p.v = V3::ZERO;
            p.av = V3::ZERO;
        }
    }

    /// Turn towards a point; returns the remaining angle.
    fn face(&mut self, at: V3, dt: f32, rate: f32) -> f32 {
        let to = v3(at.x - self.pos.x, 0.0, at.z - self.pos.z);
        if to.len_sq() < 1e-4 {
            return 0.0;
        }
        let want = to.x.atan2(to.z);
        let mut d = want - self.yaw;
        while d > std::f32::consts::PI {
            d -= std::f32::consts::TAU;
        }
        while d < -std::f32::consts::PI {
            d += std::f32::consts::TAU;
        }
        self.yaw += d.clamp(-rate * dt, rate * dt);
        d
    }

    /// Props as boxes in the world: (centre, rotation, size, sRGB colour).
    pub fn props(&self, out: &mut Vec<(V3, Quat, V3, [f32; 3])>) {
        for pd in self.def().props {
            // in the hand while its clip plays; a drawn pistol stays in the hand when the body drops
            let slot = if pd.clips.contains(&self.clip) { Some(pd.on) } else { pd.other };
            let Some((b, off)) = slot else { continue };
            let p = &self.parts[b];
            if p.n == 0 {
                continue;
            }
            for &(size, o, col) in pd.boxes {
                let l = v3(off[0] + o[0], off[1] + o[1], off[2] + o[2]);
                let c = [((col >> 16) & 255) as f32 / 255.0, ((col >> 8) & 255) as f32 / 255.0, (col & 255) as f32 / 255.0];
                out.push((p.to_world(l), p.q, v3(size[0], size[1], size[2]), c));
            }
        }
    }

    /// Nearest voxel hit along a ray: (part, cell, t, world normal).
    pub fn raycast(&self, o: V3, d: V3, max: f32) -> Option<(usize, i32, i32, i32, f32, V3)> {
        // quick reject on a sphere around the body
        let c = self.center();
        let pc = c - o;
        let tc = pc.dot(d);
        let r = 1.6;
        if pc.len_sq() - tc * tc > r * r || tc < -r || tc - r > max {
            // severed pieces can be far from the body
            if self.parts.iter().all(|p| !p.free) {
                return None;
            }
        }
        let mut best: Option<(usize, i32, i32, i32, f32, V3)> = None;
        let mut max = max;
        for (pi, p) in self.parts.iter().enumerate() {
            if p.n == 0 {
                continue;
            }
            let lo = p.to_grid(p.to_local(o));
            let ld = p.q.conj().rot(d);
            let (mut t0, mut t1) = (0.0f32, max);
            for (a, l) in [(0, p.gw), (1, p.gh), (2, p.gd)] {
                let (la, dd, hi) = (lo.get(a), ld.get(a), l as f32 * VS);
                if dd.abs() < 1e-9 {
                    if la < 0.0 || la > hi {
                        t0 = 1.0;
                        t1 = 0.0;
                    }
                    continue;
                }
                let (mut ta, mut tb) = ((0.0 - la) / dd, (hi - la) / dd);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if t1 < t0 {
                continue;
            }
            let ts = t0 + 1e-5;
            let s = lo + ld * ts;
            if let Some((x, y, z, t, n)) = crate::raycast::dda(s, ld, max - ts, |x, y, z| p.get(x, y, z) != 0) {
                if t + ts < max {
                    max = t + ts;
                    best = Some((pi, x, y, z, max, p.q.rot(v3(n[0] as f32, n[1] as f32, n[2] as f32))));
                }
            }
        }
        best
    }

    /// Is a world point inside any part?
    pub fn contains(&self, p: V3) -> bool {
        self.parts.iter().any(|pt| {
            let g = pt.to_grid(pt.to_local(p));
            pt.get((g.x / VS).floor() as i32, (g.y / VS).floor() as i32, (g.z / VS).floor() as i32) != 0
        })
    }
}

// ---------- debug ----------

use crate::probe::{box_edges, CounterDef, Shape, ShapeDef, SystemDebug, View};

fn dbg_parts(g: &crate::game::Game, v: &View, out: &mut Vec<Shape>) {
    for c in &g.chars {
        if c.pos.dist(v.c) > v.r + 2.0 {
            continue;
        }
        let col = if c.dead() { [0.5, 0.5, 0.5] } else if !c.conscious { [0.9, 0.6, 0.2] } else { [0.3, 0.9, 1.0] };
        for p in &c.parts {
            let corner = |i: usize| {
                let (a, b, c) = (if i & 1 != 0 { p.gw } else { 0 }, if i & 2 != 0 { p.gh } else { 0 }, if i & 4 != 0 { p.gd } else { 0 });
                p.to_world(v3((p.o[0] + a) as f32 * VS, (p.o[1] + b) as f32 * VS, (p.o[2] + c) as f32 * VS))
            };
            box_edges([0, 1, 2, 3, 4, 5, 6, 7].map(corner), col, out);
        }
    }
}
pub static DEBUG: SystemDebug = SystemDebug {
    name: "People",
    bit: crate::probe::sys::PEOPLE,
    fields: &[],
    vectors: &[],
    shapes: &[ShapeDef { id: "people", name: "Body parts (cyan, orange out, grey dead)", collect: dbg_parts }],
    counters: &[
        CounterDef { name: "people", unit: "", get: |g| g.chars.len() as f32 },
        CounterDef { name: "conscious", unit: "", get: |g| g.chars.iter().filter(|c| c.conscious).count() as f32 },
    ],
    inspect: crate::probe::no_inspect,
};
