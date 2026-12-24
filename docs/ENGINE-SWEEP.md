# Engine sweep (2026-12-22)

> Status (2026-12-24): most of it is built (marked below). The direction from here is `docs/ARCHITECTURE-REVIEW.md`.

What stands between the engine and the game the user wants, after the play-test of `fa3b4d7`. Goal: anything can be
broken in any way, it comes down like the real thing and looks spectacular, and the player never waits for it.
Status words as in ROADMAP. "Now" describes the code; "Build" is the plan and is not built unless marked.

## 1. Why it felt scripted
Seven findings had one thing in common: a separate rule per kind of thing, each with its own blind spot.

| Seen | Cause | Status |
|---|---|---|
| Hole regrows up close | near meshes and occupancy ignored voided blocks | Fixed |
| Flicker everywhere | far depth had too little precision; see-through swaps between detail levels | Fixed at distance; street level still shimmers |
| tower side vanishes | a slice left out damaged clusters before their own mesh had arrived | Fixed |
| Pieces hanging, towers standing whole on the crater floor | falling towers were read as glass; past the piece cap nothing could break | Better: hard landings now crush |
| Water stands as towers after a titan | lake level was one constant for the map; the crater was "lake" down to its floor | Fixed: craters own a level |
| Empty world after a titan | edits high on a tower stretched the ground tiles under it: 19 s a batch, all others waited | Fixed |
| Mountains do not break | the same stuck ground queue, and craters that left sheer walls | Fixed: slopes slump |

## 2. Structure: a building must know what holds it up
**Now.** Support is connectivity: a part stands if any chain of solid cells reaches the ground (`[blocks]`), plus 5 cm
spans near the damage. One surviving column can carry a 600 m tower. Nothing is ever overloaded.

**What others do.**
- Red Faction: Guerrilla: buildings react to stress as well as impact, "none of it is scripted", and the artists had
  to learn to build structures that stand ([GeoMod 2.0](https://www.redfactionwiki.com/wiki/GeoMod_2.0),
  [interview](https://www.cbsnews.com/news/red-faction-guerrilla-q-a)). The solver itself is not published.
- Real buildings: columns and a core carry the weight, slabs and beams bring it to them. Design against progressive
  collapse gives them ties, strong key members and **alternate load paths**: lose one column and its load moves to the
  neighbours, which hold or fail in turn ([NIST IR 7396](https://nvlpubs.nist.gov/nistpubs/Legacy/IR/nistir7396.pdf),
  [GSA 2016](https://origin-www.gsa.gov/system/files/Progressive_Collapse_2016.pdf),
  [MIT thesis](https://dspace.mit.edu/handle/1721.1/89848)).

**Build: a load graph.**
1. The generator emits members with the shapes it already makes: column, core wall, beam, slab bay, facade panel. Each
   has a section, a material and links to what it rests on. Capacity = section × strength from the `MATERIALS` row.
2. Load runs down once when the building is made. Damage lowers a member's section by the share of its cells gone.
3. Over capacity, a member fails and its load moves to its neighbours, a few steps a tick. That gives the creak, the
   sag, then the collapse, floor by floor, with no script. A storey landing on the next adds its impact as load.
4. Failed members become pieces along member borders, so a tower breaks into slabs, columns and panels.
5. Things built by hand get a graph from their 0.8 m blocks. Connectivity stays as the safety net.

**Building generator.** Same members, better buildings: core plus column grid, transfer floors, setbacks, bracing on
tall ones, facades hung on slabs, roof plant. New `BUILDINGS` columns, not new code per kind.

**Done when:** one lost column does not fell a tower; a whole storey's columns do; a core cut on one side makes it lean
that way; no piece rests on nothing.

## 3. Blasts: energy against strength, one rule
**Now.** Big blasts remove a fixed sphere; small ones carve by rays. Rock, soil and buildings each go their own way.

**Build.** A blast has energy. What it does to a block depends on distance and the material's strength: vaporised,
broken into pieces that fly with the energy left over, cracked (section lost in the load graph), or only pushed.
Ground uses the same rule, then slumps to its slope of rest. A mountain differs from a tower only by its numbers.

## 4. Water that cannot break
**Now.** Craters in lakes have one level that fills from the lake (`Pool`). Pages of water columns run near the player,
particles make splashes. Built this round: craters, contained spills away from the player.

**What others do.** Enshrouded's water is voxel-based: a spring fills only to its own level and craters fill from the
shore ([PCGamesN](https://www.pcgamesn.com/enshrouded/wake-of-the-water-interview),
[Final Boss](https://finalboss.io/enshroudeds-wake-of-the-water-makes-voxel-fluids)); how it is solved is not public.
Chentanez & Müller 2010 list what keeps a height-field stable: depth never below zero, speed capped by cell size and
step, dry higher neighbours act as walls, edges absorb waves, particles for what a height-field cannot show
([paper](https://matthias-research.github.io/pages/publications/hfFluid.pdf)).

**Build: three tiers, one volume.**
1. **Bodies**: every lake, crater, flooded basement and tank is one volume and one level, linked by openings. Always
   stable, nearly free, any size.
2. **Columns** near the player and where water moves, with the limits above, exchanging volume with the bodies.
3. **Particles** for jets, falls and splashes, which give their volume back when they land.

Volume is counted across tiers and tested: nothing is created. Looks: waves that fade into the far surface, foam by
speed (built), shore wetness, and falls drawn as sheets (built).

## 5. Debris, dust and smoke
**Now (first version, `debris.rs`).** `THROWS` rows per material group decide shard size, spin, bounce, trail and dust.
Up to 900 shards and 700 puffs. Blasts, big landings and crushed pieces use it. Heavy missiles still look thin from
200 m away and shards are too clean.

**Build.**
- Three sizes: real pieces (physics), shards (visual, bounce on the ground), dust (sprites and smoke volume).
- Dust as cover: a collapse raises a cloud where detail is swapped, so mesh changes happen out of sight.
- Pressure wave: a ring of dust along the ground, windows breaking outward with distance, sound arriving late.
- Settled shards become part of a rubble layer instead of vanishing.

## 6. One feedback layer for every action
**Now.** About 45 places call sparks, dust or crumble directly, each with its own numbers. Many actions have none.

**Build.** One table, `FEEDBACK`: (action, material) → sparks, shards, dust, decal, light, sound, shake, hit stop. Code
only reports what happened (`feedback(Cut, STEEL, at, dir, energy)`); energy scales everything. Actions to cover: hit,
cut, drill, shoot, melt, burn, freeze, pour, splash, break, land, slide, bend, shock, corrode, place, pick up. A QA
sheet draws every row, so a missing one shows.

## 7. Tool effects
**Now.** New tool models, old effects: tracers are flat lines living 0.07 s, muzzle smoke is one puff, emitters are
plain particles.

**Build**, as columns of the tool tables: muzzle flash shape with a real light, tracers with a hot core and a fading
trail, a model for each projectile with exhaust and smoke trail, heat haze, beams with noise and an impact glow, shells,
barrel glow, and recoil that matches.

## 8. Materials and shaders
**Now.** Surfaces are computed from material rows (grain, veins, patterns). Large areas look flat, craters repeat one
blotch pattern, wet and burnt look alike.

**Build.** Detail by distance from the same rows: close grain, middle-range patterns (brick, panels, board marks),
far-range variation that breaks repetition. Fresh breaks show the inside of the material. Layers for dust, soot, wet
and snow over everything. Filter by pixel size, which also removes the street-level shimmer. Budget: under 1 ms GPU.

## 9. Never waiting
**Now.** Measured on an RTX 4070 this round: a downtown titan's worst frame was 108 ms, and frames averaged 25–29 ms in
the first seconds after it. An earlier run had 544 ms. Carving, voiding and detaching run on the main thread. The
target machine is several times weaker.

**Build.**
- Damage as jobs: the event returns at once (flash, dust, hole in the far mesh), workers compute cells, pieces and load,
  and results land in small slices. The dust hides the gap.
- Falling pieces: 69 pieces carried 25,000 contact points, 11–13 ms a tick. Use a few support points per piece and far
  pieces as simple boxes.
- One budget per system each frame, and no queue in which one slow item holds up the rest (the lesson of the 19 s tiles).
- Then measure 10 cm building cells.

## 10. Order (agreed with the user 2026-12-22)
| Step | What | Why here |
|---|---|---|
| 1 | Damage off the main thread; cheaper falling pieces (9). **Built 2026-12-22** (`[pileup]`): heavy scans on every core, not yet as jobs that return at once; the pile-up still averages 27–30 ms | everything below adds load |
| 2 | Feedback table, tool effects, better debris and dust (5, 6, 7) | the biggest visible gain, and the cover step 3 needs |
| 3 | Load graph and the new building generator (2); better procgen in general, better building designs | collapse that behaves; the user's priority |
| 4 | Energy rule for blasts (3) | uses the graph and the shards |
| 5 | Materials and shaders (8) | with the street shimmer |
| 6 | Water bodies and tiers (4). The look was redone early (`[pileup]`), falls, streams and splashes too (`[playtest5]`); one volume per body is left | craters already hold |
| 7 | Residents near the player as full people, then vegetation: a complete redo of how both look | the earlier order, moved behind this |

Each step ends with a test, a QA scenario, a shot and its cost in F3.

## 11. Asked for after play-test 2026-12-22 (night)
In this order; the user's words in brackets.
1. **Nothing is lost when it breaks** — built 2026-12-23 (`[rubble]`) ("conserve the mass ... with no performance loss"). Mass that does not survive as a chunk
   (blast holes, crushed storeys, crumpled ends, pieces a hole swallows, crumbs) becomes rubble: crude falling blocks metres
   across, in the material they came from, that settle as mounds on the first surface they meet, roofs too, and grow as more
   lands. Pieces that survive stay as they are. A fixed budget a tick; over it, rubble merges into fewer and bigger blocks.
   Way: falling blocks as a small list, settled mounds as placed structures (cones), so they are solid, breakable, carried by
   the roof under them and drawn at every distance.
2. **Bedrock kilometres down**: depth built 2026-12-23 (`[bigworld]`), the preset bowls still open ("deep digging is something i would surely want"). The world ends at height 0, ~33 m under the
   fields. A Titan's bowl is worked out to ~-150 m but cut off at 0; the next missile bursts at 0, far above that ground, and
   digs nothing. Also: big missiles write a preset bowl (`BIG`, `Scar`) whatever they hit; small blasts already go by energy
   against strength (`[blast]`). Both should.
3. **Surfaces first** — built 2026-12-23 for what is drawn (`near.rs`, ENGINE-SPEC "Surfaces first"); the simulation window still loads whole ("this should be everywhere"). Everything built loads its outer layer only; what is inside is made when
   something opens the surface or someone gets close enough to see in. Measure first what interiors cost to load.
4. **Residents and plants that belong in this world.** Better, but not there; plants are off until then (`veg on`).
