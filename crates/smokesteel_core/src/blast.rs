//! What a blast does to what it reaches: energy against hold, one rule for every weapon, building and mountain
//! (`[blast]`).
//!
//! A blast of radius `r` breaks everything it beats easily out to `r`. Against something that holds better it reaches
//! less, by the cube root of strength against strength (energy spreads through a volume). Cracked cells hold less, so
//! what one blast only cracks the next ones break. What it breaks flies the faster the more it was beaten by. Metal
//! bends and tears by its own numbers (`metalblast.rs`).

use crate::material::{class, material};

/// `Material::hold` by tier: what a material has unless its row says otherwise.
pub const HOLD: [f32; 6] = [0.5, 2.0, 10.0, 30.0, 90.0, 300.0];
/// A warhead's strength by its power tier (`Tool::p`, `RocketKind::tier`).
pub const PUSH: [f32; 6] = [0.2, 0.7, 3.0, 10.0, 30.0, 100.0];
/// Under this share of its radius a blast makes no hole: it only cracks.
const LEAST: f32 = 0.5;
/// Hold lost with each level of cracks (3 levels).
const CRACKED: f32 = 0.28;

/// How far a blast of tier `p` beats material `m`: 1 = breaks it out to the blast's radius, more = to spare.
/// 0 = it never breaks this way (metal, loot, bedrock, air).
pub fn beats(m: u8, p: u8) -> f32 {
    let mt = material(m);
    if m == 0 || mt.tier == 0 || mt.tier >= 90 || mt.class & class::METAL != 0 {
        return 0.0;
    }
    (PUSH[(p as usize).min(PUSH.len() - 1)] / mt.hold.max(0.01)).cbrt()
}

/// Share of its radius out to which a blast breaks a material it beats by `b`, with `crack` levels of cracks in it.
pub fn bite(b: f32, crack: u8) -> f32 {
    let k = b * WEAKER[crack.min(3) as usize];
    if k < LEAST { 0.0 } else { k.min(1.0) }
}

/// Cube root of what the hold is divided by, per crack level.
const WEAKER: [f32; 4] = [1.0, weaker(1.0), weaker(2.0), weaker(3.0)];
const fn weaker(n: f32) -> f32 {
    // (cube root by Newton: `cbrt` is not const)
    let v = 1.0 / (1.0 - CRACKED * n);
    let (mut x, mut i) = (1.0f32, 0);
    while i < 20 {
        x = (2.0 * x + v / (x * x)) / 3.0;
        i += 1;
    }
    x
}

/// Speed of pieces against the usual, from how far the blast beat them.
pub fn fling(b: f32) -> f32 {
    b.clamp(0.7, 1.8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::material::id;

    #[test]
    fn blasts_reach_by_strength_against_hold() {
        // a pipe bomb (3): all of a brick wall, a smaller hole in concrete, cracks in reinforced concrete
        assert!(bite(beats(id::BRICK, 3), 0) > 0.95);
        let c = bite(beats(id::CONCRETE, 3), 0);
        assert!(c > 0.6 && c < 0.8, "{c}");
        assert_eq!(bite(beats(id::REINFORCED, 3), 0), 0.0);
        // a stronger warhead always reaches at least as far, a better hold never further
        for m in 1..crate::material::MATERIALS.len() as u8 {
            for p in 1..5 {
                assert!(beats(m, p + 1) >= beats(m, p));
            }
        }
        assert!(beats(id::SOIL, 3) > beats(id::STONE, 3));
        // cracks help, metal is not this rule's business
        assert!(bite(beats(id::CONCRETE, 3), 3) > c);
        assert_eq!(beats(id::STEEL_PLATE, 5), 0.0);
        assert_eq!(beats(id::BEDROCK, 5), 0.0);
    }

    #[test]
    fn what_one_blast_cracks_the_next_ones_break() {
        // a second pipe bomb gets into reinforced concrete, a much weaker blast needs it badly cracked
        assert!(bite(beats(id::REINFORCED, 3), 1) > 0.5);
        assert_eq!(bite(beats(id::REINFORCED, 2), 1), 0.0);
        assert!(bite(beats(id::REINFORCED, 2), 3) > 0.5);
    }
}
