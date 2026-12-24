# Play-test list

## v0.11.0 (2026-12-24)
Checked headlessly only; needs eyes and hands. Outskirts, sandbox.
1. **Endings**: burn a house, flood a street, pour lava: each comes to its end and nothing is left that vanishes as you walk up.
2. **Settings**: 3D resolution at 67 %, 50 % and Auto; the Weak preset. Is Auto calm, or does the picture keep changing?
3. **Detail sims**: F3, Systems tab: switch some off in the middle of a fire or flood, and on again.
4. **Long session**: fly through downtown for ten minutes, blast, leave, come back: no holes, no missing walls.

# Phase A (2026-12-12) and later rounds, kept for reference

Each item was checked headlessly (tests, QA scenarios, shots); these need eyes and hands. Console: ` or F1.

1. **Fixed 60 Hz tick**: walk, fly, mouse look, carry and throw things at high and low frame rates (`fpscap 30`).
   Movement and objects should look smooth, mouse look instant.
2. **Far layers** (Outskirts): set a house on fire (`gpos 826 1004`, lance or `fire`), walk 300 m away and back:
   smoke drifts downwind, the ground stays hot, a burnt-out house may fall in while you are away. F3 window line:
   far fire/heat/gas/water cells and collapses.
3. **Weather**: F4 → Weather tab, or `weather storm`, `weather foggy morning`, `weather blizzard`, `weather dusk`,
   `hour 21`, `weather clear now`. Rain streaks, snow flakes, wet and snowy ground, valley fog banks drifting with
   the wind, dusk light, night. Window smoke leans with the wind.
4. **River**: `gpos 1128 1000`. You float with the head out, jump swims up; fly (N) below the surface for the green underwater view. Throw a
   crate (floats) and a steel ball (sinks). Pour water in a box and drop a wood block in.
5. **Getting up**: knock someone over with a thrown block or the gas gun: they lie still ~2.5 s, then stand up.
6. **Guards shoot back**: alert a guard (shoot near them): they fire when they can see you; hide behind a wall and
   they hold fire. Health bar, red flash, "You are down" at zero; `god` turns damage off.
7. **Navigation**: block a guard's or visitor's route with a wall (build or drop a slab): they walk round it.
8. **Acid fumes**: an acid pool behind a wall no longer shimmers through it.

Known gaps: glass seen through glass, ragdolls in water, NPC cover/melee (ENGINE-SPEC `[gaps]`).

## S2b stress by hand (2026-12-13)
Outskirts, sandbox. Field radio = tool 15 (Tab, drag to the bar, or console `call`). Q picks the call, R the size,
click calls it in where the ring is. F3 shows the governor column (pieces broke off / settled).
- Artillery barrage M on the village, then L: frame recovers after the last shell? Rubble settles (pieces count falls)?
- Meteor shower over the village from the hill.
- Water flood at a street, lava flood beside a house: lava sets wood alight?
- Firestorm M on a house row; junk drop L on the green: crates come to rest and stop costing (awake → 0).
- RPG spam up close, walk 15 m away: pieces settle within ~10 s; walk back: nothing pops in your face.
