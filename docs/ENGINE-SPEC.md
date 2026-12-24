# Smokesteel engine spec

The record of how every system works and the tuned numbers that make it feel right. The prototype
`prototype/vault-toy.html` is the reference implementation: when this doc and the prototype disagree, the
prototype's behaviour wins unless a section says **Locked** here. Grep a tag (`## [heat]`) and read only that section.

Status words: Idea, Planned, Built, Tested, Dropped (features); Draft, Locked, Superseded (decisions).

## [modular] Property tables, not scripts (Locked)
Every simulation and material is one reusable system driven by a table of properties; a new behaviour is a new row of numbers,
never a new code path. Tables so far: `MATERIALS` (material.rs), `FLUIDS` (fluids.rs), `TISSUES`, `BONES`, `CLIPS`, `ROLES`
(character.rs), `STATIONS` (level.rs fluid lab), `TOOLS` (tools.rs). When adding a feature: define its table first, make the code read
only those stats, document the table here.

## [overview] What Smokesteel is
A custom Rust voxel engine and editor for fully destructible worlds, from one room to a city (a coarse core that is always on,
and fine sims a game switches on: `[detail]`), and the heist game built in it. Physics
of materials is the point: masonry crumbles, wood splinters and burns, metal **dents, fatigues and tears** instead
of breaking like clay, thermal tools melt, loose pieces stay rigid bodies with their shape, water and smoke move.
Game loop: break into buildings, loot, sell, buy stronger tools, end with a reinforced bank vault.

## [stack] Libraries (Locked)
| Need | Crate | Notes |
|---|---|---|
| Window, input | winit 0.30 | `ApplicationHandler` API |
| GPU | wgpu 22 | Vulkan/DX12/Metal; WGSL shaders |
| Math | glam 0.29 | `bytemuck` feature |
| Parallel | own persistent worker pool (`pool.rs`, std only) with `par_for` | water, smoke splat; rayon not needed so far |
| UI / editor | egui 0.29 + egui-wgpu + egui-winit (match wgpu 22 / winit 0.30) | HUD and menus Built (M3) |
| Audio | cpal 0.15 + own synth (filtered noise bursts, swept tones, beam hiss) | Built (M3); kira dropped: the prototype's sounds are all procedural |
| Saves | serde + bincode/ron | M6 |
| Models | `.vox` reader (dot_vox) | MagicaVoxel import, M5 |
Dependency-light by rule: the simulation core has **no** dependencies so it builds and tests anywhere.

## [layout] Code layout
- `crates/smokesteel_core`: simulation only. No graphics, no deps, fully unit tested.
- `crates/smokesteel_app`: binary `smokesteel`. `main.rs` window + input, `render.rs` wgpu renderer (+ `voxel.wgsl`, `fluid.wgsl` water, `smoke.wgsl` + `smoke_vol.rs` volumetric smoke), `mesh.rs` mesher + primitives,
  `hud.rs` egui HUD/menus, `debug.rs` F3 perf overlay + console, `audio.rs` cpal synth, `headless.rs` offscreen screenshots/scripts.
- Core modules: `world`, `level`, `material`, `sheet`, `stability`, `raycast`, `tools`, `damage`, `heat`, `bodies`, `fx`, `fluids` (fluid PBF with
  the `FLUIDS` table, taps, drains, blood drops and decals, smoke), `character` (tissues, bones, clips, roles, voxel parts, AI), `ragdoll`
  (XPBD), `gore` (wounds, bleeding, tearing, weapon hits on people), `player`, `actions`, `math`, `game` (`Game::step`, per-system `Prof`
  timers), `pool` (worker pool).
- Added since: `detail` (which fine sims run), `ends` (deadlines), `coarse`, `load`, `blast`, `rubble` (breaking), `columns`
  (water), `blockfire`, `fireclock`, `roomair` (fire), `terrain`, `store`, `structures`, `buildings` (big world); app `budget.rs`, `arena.rs`,
  `near.rs`, `lod.rs`, `segments.rs`, `standin.rs` (what is drawn at which size), `editor.rs`, `project.rs`. The current list: HANDOFF code map.
- Release exe: `sh tools/release.sh` (own target folder; takes this machine's paths out of the exe and fails if any is left).
- Planned splits once they grow: `smokesteel_render`, `smokesteel_game` (tools, economy, player), `levels/` data.

## [voxel] World grid (Built)
- Voxel edge **VS = 0.05 m** (5 cm). Locked: 10 cm looked too blocky for dented metal.
- Test room grid 480 × 80 × 320 = 24 m × 4 m × 16 m (x 16–24 m is the fluid lab, added 2026-12-03), index `x + NX*(z + NZ*y)`.
  Dense `Vec<u8>` per field. `smoke.wgsl` `ROOM` must match the room size.
- Per voxel: `mat` (material id), `shade` (colour variation 0-255), `crack` (0-3), `burn` (0-15), `owner` (sheet id, 0 = none).
- Floor = bedrock y 0..4 (top at 0.2 m). Perimeter bedrock walls to y 60. `get(y<0)` returns bedrock.
- `hash(x,y,z)` is bit-identical to the prototype so patterns match. `shade_for` gives brick courses + mortar (mortar shade < 40), wood planks, vault panel lines every 20 cells, mottled metal.
- Larger levels (Planned, M5): sparse 32³ bricks with a palette, same API.

## [materials] Material table (Built)
Ids 0-27, see `material.rs` (single source; behaviour comes only from these numbers: `burns`, `glass`, `sheet`, `melt`...).
Each row also carries a `Pattern` (how `shade` varies over the block: Noise, Courses/mortar, Planks, Panels, Mottle, Blocks/grout)
and a `Surface` (rough 0 mirror..1 chalk, metal 0..1, emit ×colour, grain strength + texels per voxel, vein colour/strength/frequency;
glass: haze (milky scatter), wave + wave_f (uneven surface that bends what is behind); metal: scuff (roughness patches, scratches,
pits, wavy normal) and brush (rolling/grinding streaks along the face))
that the shaders read from a storage buffer (`mats`, one row per id; mesh vertices carry the id, 0 = plain for tools/props/people). Key columns: tier (tool power needed), class (SOFT/MASONRY/METAL/LOOT/FIXED),
span (support, cells), melt (°C), therm (heat capacity, conductivity, latent heat, emissivity: see [thermo]), sheet props (k stiffness, tear, pierce), tough (fatigue absorbed), value ($/voxel).

| Material | Tier | Span | Melt | Sheet k / tear / pierce / tough |
|---|---|---|---|---|
| Glass | 1 | 4 | 5 | — |
| Wood | 1 | 16 | 2.5 (burns) | — |
| Drywall | 1 | 6 | 2.5 | — |
| Brick | 2 | 8 | 10 | — |
| Thin sheet | 3 | 40 | 4 | 1 / 7 / 2 / 1 |
| Concrete | 3 | 20 | 13 | — |
| Reinforced | 4 | 40 | 17 | — |
| Rebar | 4 | 44 | 7 | tough 5 |
| Vault steel | 5 | 40 | 30 | 0.08 / 99 / 9 / 60 |
| Wire mesh | 3 | 40 | 3 | 1.25 / 6 / 1 / 0.5 |
| Steel plate | 4 | 48 | 9 | 0.45 / 4.2 / 3 / 3 |
| Armor | 5 | 40 | 18 | 0.25 / 2.9 / 5 / 7 |
| Marble | 2 | 20 | 12 | — (blocks + grey veins, rough .12) |
| Plaster | 1 | 8 | 2.5 | — |
| Dark wood | 1 | 16 | 2.5 (burns) | — (planks, rough .4) |
| Brass / Copper | 3 | 30 | 6 / 5 | — (metal 1) |
| Lamp | 1 | 4 | 2 | — (emit 1.6: lights the room through GI) |
| Stone | 3 | 24 | 14 | — (blocks + grout) |
| Tile | 2 | 10 | 9 | — |
| Steel bars | 4 | 40 | 4.5 | 0.12 / 3 / 4 / 20 (torch melts; cut low + high to free a panel) |
| Velvet | 1 | 6 | 1.5 (burns) | — |
| Wired glass | 2 | 48 | 6 | — (glass that spans a roof frame) |
Loot (cash $3/8, jewels $10/8, gold $25/8 per voxel) has tier 99: never broken, only grabbed. Gold: rough .18, metal 1.

## [stability] Structural support (Built, Tested)
- 0-1 BFS from bedrock. Moving **up costs 0** (load rests on what is below); sideways or down costs 1. A voxel holds while cost ≤ its material's span.
- **Loot never supports non-loot** (fixed hovering dented metal resting on gold).
- Metal also links across the 12 voxel **edges** so stepped dents stay one piece: cost +1 if the edge step has a vertical part, +2 if both parts are horizontal (keeps cost ≥ horizontal distance).
- Regional recompute: box around the edit ± `MAX_SPAN + 2` (50) cells, full height, seeded from stored `dist` of the ring just outside. Tests prove it matches a full recompute.
- **Tension:** moving down from metal into metal is free (a hanger: a cut post hangs from its beam). Intact generated
  cells span `INTACT_SPAN` = 48 (2.4 m), metal `MAX_SPAN` = 64 (3.2 m), so a generated mast cut at one leg's foot hangs
  from its ring beams (test `a_cut_steel_post_hangs_from_its_beam`).
- Unsupported connected components (6-neighbour, plus edges between metal) become loose bodies.
- **Off the main thread:** in play the box is copied out of the world (`stability::snap`, rows in parallel on the pool)
  and solved on a worker; the game applies the result exactly `STAB_DELAY` = 6 ticks (0.1 s) later, whatever the
  worker's speed, so replays match. Cells changed since the copy are left out (their edits queued a new check).
  `Game::run_stability` still runs one synchronously (tests, tools).

## [sheets] Sheet metal as height fields (Built in prototype; data ported)
Every metal panel is a `Sheet`: thickness axis `ax`, in-plane axes `ua`,`va`, size U×V, thickness T (1-4 cells). Per column:
`D` displacement (cells, signed), `F` fatigue, `mask` gone layers (bit 7 = bridge gone), `lo`/`hi` drawn range, `crk`.
Voxels are **redrawn** from the field (`rasterSheet`), so metal never gains or loses volume when dented.

`deformSheet(sheet, cell, side, cap, R, opts)`:
1. `Dmax = cap * k` (tool dent cap in cells × stiffness). If `Dmax < 0.95` and it is not a piercing bullet: **scratch only** (goes to `[wear]`).
2. For each column within radius R: `want = Dmax * (1 - (r/R)²)²`.
3. Bullet with `pc ≥ material.pierce` and r < 0.8 → hole. Explosion (`noTear` off) with `want > tear * (0.92..1.08 hash)` → rip (hole).
4. If the column is already at `want` (cap reached): add fatigue `opts.fat / tough * max(0, 1 - (r/2.2)²)`; crack level = 1 + F·3. At **F ≥ 1 + 0.15·hash** the column splits and each 4-neighbour gets +0.3 F. Repeated blows on one spot are the only way weak tools hole metal: possible but slow (Locked design rule).
5. Otherwise step towards `want`: `nd = min(want, cur + max(0.5, want * step))` with step = 0.55 melee, 0.4 bullets, 1 explosives. Stop at any foreign voxel in the way.
6. Redraw the touched region. Bridging voxels are drawn only where neighbouring columns differ by more than 1 cell (edge connectivity covers 1-cell steps; Locked, avoids volume inflation).
Melee always passes `noTear`. `sheetLoss` marks voxels that other systems (heat, bombs) removed so redraws respect them.

## [fatigue] Tool fatigue values
`fat` per blow: crowbar 0.06, sledge 0.16, FMJ 0.1, AP 0.5. Divided by `tough`. Thin sheet splits after ~6 sledge blows on one spot; armor needs many AP hits on one spot.

## [wear] Surface wear (Built in prototype)
For blows a material shrugs off (scratch mode or tool too weak): crack texture appears **immediately**; `wear` accumulates per voxel
(`tool.wear`: crowbar 1.5, sledge 3, FMJ 2, AP 3). A voxel chips off when `wear ≥ chipAt = tier*5 + (metal ? 6 : 0)`, only on faces
facing the blow and only if **two solid layers remain behind it**, so wear never breaks through. Pure visual/physical flavour.

## [heat] Heat and melting (Built in prototype)
Coarse layers (2026-12-15): warm air with no gas in it is on 1.6 m cells (`gas.coarse`, `GasGrid::warm_at` = fine + coarse); a loose piece with more than 1500 burning cells burns by 30 cm zones (`burnzone.rs`: summed fuel, air cells burn, buried smoulder, oxygen-scaled, neighbour zones heated up 0.6/s, side 0.18/s, down 0.025/s, front ramp 0.25/s).
Per-voxel heat map. Beam tools add heat within radius r at `rate`/s up to their `maxT`: blowtorch rate 16, maxT 12; lance rate 30, maxT 40.
A voxel melts when heat ≥ its `melt` (so the torch can never melt armor 18 or vault 30). Heat spreads to neighbours, cools at **2.2/s**.
Hot voxels glow (additive instanced mesh, colour by heat). Wood burns (soot `burn`, smoke). Water hitting hot metal makes steam.
Lance is heavy: while firing, move speed ×0.4 and aim speed ×0.33, plus a spool-up. Beam heat uses elapsed-time ticks (frame-rate independent).
Engine (2026-12-13): `thermal_world` works out each listed cell's exchange, new energy and settle test (`settle`: fire,
`hold_t`, melt, ±`SETTLE_K`) on the pool; the serial part is one walk of the list plus the sorted neighbour hand-outs.
A burning house lists ~40k cells: 4 ms a tick (was 8).
Loose pieces burn out as **ash** (`fire::ASH`, burn mark 15, never catches again) and shed it in batches: a twelfth of
the piece or `ASH_S` = 1 s after the first cell, with one split check and no wake (a piece at rest stays asleep). The
app re-meshes a piece whose mass did not change (only burn/crack marks) at most every 8 frames (`MARK_FRAMES`).

## [bodies] Loose rigid bodies (Built in prototype)
Unsupported components become **persistent rigid voxel bodies**: own small grid, position + quaternion, velocity, angular velocity,
inertia from voxels. Never re-voxelised on settle (Locked: re-voxelising turned rubble to sand). Contacts by sample points (surface voxels)
against the world and other bodies, impulse response with friction, sleep when slow, wake on contact or edit. Bodies split when carved.
Grab & flick: grab up to **2800 voxels** (GRAB_F = 2800·9.8·1.7), spring tether, time-based grip loss, throw on release.

## [raycast] Raycasts
DDA through the world grid, then through each body's local grid (transform ray to body space). Returns cell, face normal, body id.

## [carving] Melee carving
Melee hits within range: `canBreak(tool, mat)` decides. Non-metal of tier ≤ tool power is removed in a sphere radius r; metal goes to `deformSheet`;
anything harder goes to `[wear]`. Removed voxels spawn debris chunks (particles) with material colour.

## [explosions] Explosions
Solid metal (2026-12-15, `metalblast.rs`): every blast pushes the exposed metal it reaches (radius × 1.8, ≤ 3 m) by its strength (`cap`, dent cells) × falloff × the metal's `SheetProps::k` (no sheet: k 0.6, tear 3), raised by fatigue (`1 + wear/chip_at`). Under 1 cell: it fatigues (wear, crack); ≥ 1: the cell is pushed away up to 3 cells, farthest first, so members bow; ≥ `tear` or fatigue past `chip_at·(1+tough/10)`: torn out. Warheads are `rocket::ROCKETS` rows (`cap`, `tier`, radius). Fireball flash reaches 4 m at most (`fire::FLASH_MAX_M`).

## [blades] Cutters and flying blades (Built, Tested)
`cutter.rs` (tool 15, held): a 5 cm kerf along the aim to the head's depth from the surface it first touched; a cell takes `tier / (factor × rate)` s, factor per class (metal, masonry, soft, glass; 0 = cannot). `slicer.rs` (tool 16): blades fly with a power budget, the edge (level, across the flight) cuts every cell it sweeps at `tier / factor` power each; when the next cell costs more than is left it stops (plasma fizzles, disc/spear stick for `stick_s`). People cost `flesh` power and lose a limb if `sever` power is left. New blades and arrows are rows.

Pipe bomb (r 0.85 m, power 3, dent cap 9, dent radius 16), breaching charge (r 1.05 m, power 4, cap 12, radius 18, sticks to walls).
Removes breakable voxels in radius with falloff, then finds the **nearest metal per sheet** (mesh gaps would miss rays) and calls deformSheet with noTear off.
Throws nearby bodies, shakes camera, spawns smoke + debris.

## [bullets] Bullets
Rifle cooldown 0.16 s, range 60 m. FMJ pc 2, cap 2, fat 0.1. AP pc 4, cap 4, fat 0.5. Through glass/wood/drywall: holes and continues.
Metal: pierce if `pc ≥ material.pierce`, else dent (cap × k) then fatigue. AP: pierces thin/mesh/plate, dents armor, breaks armor only with repeated hits on one spot.

## [player] Player controller
Capsule-ish: radius PW 0.24, height **1.7** standing / **1.05** crouched. Step-over **0.32 m** with smooth ground following (no jitter on rubble).
Loot grab needs an arm-sized opening: 4 rays offset ±0.09 m must reach it.

## [tools] Tools and economy
| Tool | Price | Kind | Range | r | Power | Dent cap | Notes |
|---|---|---|---|---|---|---|---|
| Crowbar | 0 | melee | 2.5 | .17 | 1 | 3 (15 cm) | scratches armor only |
| Sledgehammer | 150 | melee | 2.8 | .3 | 2 | 6 | brick |
| Blowtorch | 400 | beam | 1.7 | .12 | — | — | rate 16 maxT 12 |
| Pipe bomb | 900 | throw | — | .85 | 3 | 9 | fuse 2.2 s |
| Breaching charge | 1800 | place | 2.3 | 1.05 | 4 | 12 | fuse 3 s |
| Thermal lance | 4000 | beam | 1.8 | .15 | — | — | rate 30 maxT 40, heavy |
| Rifle | 300 | gun | 60 | — | — | FMJ 2 / AP 4 | R swaps ammo |
| RPG (sandbox) | — | launcher | — | warhead row | — | `cap` per row | radial: RPG, HE missile (28), bunker buster (60), heavy missile (110) |
| Cutter (15) | — | held cut | 2.5 | 5 cm kerf | — | — | radial: grinder, plasma, diamond saw, water jet, wire saw (`[blades]`) |
| Blade launcher (16) | — | projectile | — | edge width | power budget | — | radial: plasma slicer, disc, spear (`[blades]`) |
Tools 15+ are items 18+ (`interact::tool_item`).
Loot is carried to the van and sold; money buys tools. The vault is the end goal.

## [particles] Particles
Instanced cubes for debris chunks (coloured by material, collide with floor, fade); point-sprite ShaderMaterial for sparks, embers, beam spray;
lance beam = additive core + wild sparks on contact.

## [smoke] Smoke (Built: volumetric in the app)
Particle smoke in the sim (`fluids.rs`), each puff has a motion kind:
- **Column** (fires, burning wood, torch on wood, steam): rises at its own speed (ht + 0.5 m/s), lateral damping, a wobble that grows
  with age, so burning makes a narrow rising column that widens near the top. Soot is dark (0.22, 0.21, 0.2).
- **Blast** (explosions, `Smoke::blast`): up to 8 **plumes** (hot rising centres: buoyancy 3.2·heat, heat ×0.6/s, radius grows
  0.22 m/s, flattens and spreads when it hits the ceiling (3.7 m) or a solid). Cap puffs (70·scale in a flattened upper half-ball)
  orbit a ring vortex around the plume and are pulled together → a small mushroom / wide rising cloud; 22·scale stem puffs rise as a
  column under it.
- **Drift** (muzzle, dust, fuses): slow lift with drag.
- **One cloud per place** (2026-12-17): a blast within (both radii) × 1.6 + `MERGE_GAP` 2 m of a live plume younger than
  `MERGE_AGE` 5 s joins it (radius to the summed volume up to `MERGE_R_MAX` 9 m, heat added, its life renewed) and only
  tops its puffs up to what one blast of that size has; a plume slot that must be reused first lets its puffs go as
  drift (they used to fly to the new blast: the "zooming diagonal clouds" of a far barrage). Past `PUFF_NEAR_M` a blast
  uses a quarter of the puffs at 1.6× size.
Puffs inside solids float out; alpha fades in fast and out with age.
Rendering (`smoke_vol.rs` + `smoke.wgsl`): each frame the puffs are splatted into a 10 cm grid over the room (160×40×160): extinction
from the puff's opacity (τ = −ln(1−a), kernel (1−d²/r²)², small puffs spread to ≥12 cm keeping their mass) and albedo; every filled voxel
gets its sun transmittance through the smoke toward the sun (self-shadowing). Only the occupied box is uploaded (RGBA8 3D texture,
sqrt-encoded density). A fullscreen raymarch (≤110 steps, jittered, clipped to the smoke box and the scene depth) lights each sample with
sky ambient, sun × smoke transmittance × world shadow map and the dynamic point lights (blasts light their own smoke), with three octaves
of rising value noise carving billows and wisps. The march runs at **half resolution** (one ray per 2×2 block to its farthest depth,
RGBA16F colour + R32F depth) and a depth-aware bilinear upsample composites it (`smokeres full` = reference full-res path).
Skipped entirely when there is no smoke.

## [water] Water (Built: position-based fluid in core, screen-space surface in the app)
Solver (`fluids.rs`, replaces the prototype's stiff SPH-lite): position-based fluids (Macklin & Müller 2013). h = 0.1 m (two 5 cm
spacings), rest density = poly6 sum of the fill lattice, 4 Jacobi iterations per 60 Hz substep, unilateral constraint (surfaces separate
cleanly), relaxation ε 60, XSPH viscosity 0.04 (runs and sloshes), speed cap 16 m/s, up to 10 000 particles. **Solid voxels near a
particle act as fixed boundary particles** (same 5 cm spacing), so water against walls/floors has full density and the tanks keep their
volume (settled level within ~10% of the fill; test `water_keeps_its_volume`). Collision is an axis **sweep** through the voxel grid
(never tunnels, even a 16 m/s jet). Neighbour lists and the solve run on a persistent std-only worker pool (`pool.rs`): ~2.4 ms per frame
for 2 800 particles. Lone droplets evaporate after 3 s. **Films evaporate**: a particle resting on a surface (slow, |v|² < 0.25) with no
neighbour above or below it (no water column) loses mass over 8 s and is removed; water in containers keeps its volume. Water on hot metal → steam and cooling.
Rendering (`fluid.wgsl`): particles → sphere-impostor depth (R32F) and additive thickness/foam (RG16F), both occluded by the scene depth;
separable bilateral blur (~4 cm, depth-aware); composite reconstructs normals from the smoothed depth and shades: refraction of the
resolved opaque scene (glass included), Beer–Lambert absorption (red first), blue-green in-scatter, Fresnel reflection of walls/sky,
shadowed sun specular, foam on fast water; writes its own depth. Lone droplets draw smaller.
Water gun (tool 8, $250): ~450 particles/s at ~11 m/s from the nozzle plus the player's velocity, pushes light loose bodies, hiss sound.

**Liquid columns** (`columns.rs`, Built 2026-12-14, S2 round 4 step 1; look and lava rule revised 2026-12-15: the
surface mesh runs over the dry bank strip so the shore is where water meets the ground, quads steeper than ~0.35 are
white water, thin water at the shore gets broken foam; under water is light blue, clear to ~40 m and darker with depth;
a melt particle that would set in the liquid it falls into, lava into water, is not absorbed: it is quenched to just
under its setting point, slowed, makes steam and a hiss and sets where it lands at 5 cm). Big amounts of liquid (radio floods, lakes a
crater opens, lava flows, particles that come to rest far away or join a column) are shallow-water columns (virtual
pipes, Mei et al. 2007): 16 m pages of 0.5, 1, 4 or 16 m columns by distance to the player (0.5 m within 32 m; volume kept when a page changes
level), each column one depth, heat content and kind, flowing to its 4 neighbours over sills (walls crossing the line
between column centres; a door lets water through). Damping: quadratic bed friction, a settle term and overshoot
damping on flow against the slope. Pages sleep when still and are dropped when dry; a generator lake is an endless
reservoir at `water_y` until a page touches it (`Terrain::lake`). Page beds come from stored world pages or straight from
the generator (`Probe`: no 5 cm page generated; making a page is ≤ 3 ms). Kinds mix by the `FLUIDS` rows (the smaller
share boils, sets or joins the larger); columns cool by radiation and air; a cool enough column of a setting kind
writes its `freeze` material into the world under the surface (`Page::corners`, 120k cells a step, no support check:
it fills up from what it lies on). Hot edges ignite what they touch, hot columns burn people in them by the hot-particle
rule, water on lava boils to steam, falls make spray or sparks near the player. Buoyancy, swimming and ragdolls read
`col_level`. Floods: 600 × 1 m³ water / 240 × 0.5 m³ lava over 8 s, no particles. Cost: a settled flood 0.05–0.1 ms a
step, a lake filling a crater ~0.01 ms. Look (`cols.rs` + `fluid.wgsl` `vs_wsurf`): each page a quad mesh at the
corner heights (edges thin out on flat ground), drawn into the same water depth/thickness passes as particles; waves
from world-pinned sines + noise scaled by depth and speed, foam where fast, sky reflection in big worlds; lava a
world-pinned crust that closes to glowing seams as it cools. Far lakes are quads in the far mesh's lake mesh, drawn
through the same passes. QA: `outskirts-flood-columns`, `outskirts-lava-sets`; stress `flood-call`, `lava-call`.
Revised 2026-12-15 (play 3): a particle of another kind inside column or lake liquid is never absorbed: it gets lift by
the liquid's density over its own (`FLUIDS.dens`), the liquid's drag and its heat (`fluids_in_cols`), so honey, tar and
goo sink as globules, snow and ice cream float and thaw, nitrogen boils, lava quenches; the column's own heat is left
alone. Blasts and big events landing in liquid throw it up as particles (`splash_cols`: volume taken out of the
columns, crown from the middle, spray from the ring, ≤ 2500 in flight). Mesh: a corner averages only columns within
35 cm of each other; a dry column gets a bank quad only where its ground is above the water line; water flowing over a
drop in the ground is drawn as a falling white sheet; films under 8 mm are not drawn and pages of only shallow water
soak it away (0.5 mm/s under 3 cm). Edits under a page rescan only the columns they touch (`geom_rect`).
Surface sheet (2026-12-17, play-test 5 "disjointed squares"): `cols.rs` `page_mesh` is one continuous grid per page at
`spacing` by distance (0.5 m under 48 m, 1 m under 120, 2 m under 260, then 4 m), independent of column size; each
vertex is a bilinear blend of the four nearest column centres across page borders (`sample`; wet ones within `SPLIT`
0.8 m of the heaviest), depth fading with the wet share (edges thin out, no squares); edges toward a coarser page sit on
its edge line (no cracks); two smoothing passes over inner vertices; cells across a level jump (roof water beside
ground water) are not drawn; foam from speed and slope. A page rebuilds when it or a neighbour changes or eases.
Particles in a big world join the columns once settled when more than `ABSORB_CROWD` 1500 exist (past 1.5 m from the
player): moving water stays particles.
Falls (2026-12-18): a face where water runs out over a drop ≥ `CURTAIN_DROP` (1 m) at ≥ `CURTAIN_Q` (0.01 m³/s a metre)
is drawn as a white curtain from the upper surface to the lower one (or its bed), its foot thrown out by the flow
speed; border faces read the flows of the page toward −x/−z (`bq`). The columns' focus is set every tick (it went stale
while idle: first pours made 16 m columns beside the player).
Not yet: layers (water on a floor above other water, a flooded basement under a dry floor), currents pushing bodies.

## [fluids] Fluid kinds (Built, Tested)
All fluids are particles of the one PBF solver; each particle carries a `kind` (row of `FLUIDS`) and a material coordinate `tex`.
| Stat | Meaning | Water | Honey | Tar | Ice cream |
|---|---|---|---|---|---|
| `visc` | XSPH: velocity shared with neighbours per substep | 0.04 | 0.6 | 0.3 | 0.75 |
| `yield_v` | m/s; a *grounded* particle slower than this stops dead (Bingham) | 0 | 0.012 | 0 | 0.3 |
| `drag` | sliding speed lost per substep on a surface | 0.005 | 0.2 | 0.03 | 0.7 |
| `damp` | 1/s bulk damping while grounded | 0 | 80 | 2.5 | 6 |
| `evap` / `lone_life` | film drying s / lone droplet life s (0 = never) | 8 / 3 | 0 / 0 | 0 / 0 | 0 / 0 |
| `boils` | steams off hot metal | yes | no | no | no |
| look | `FluidLook` row (below) | clear blue | amber, translucent | black mirror | matte, `VolTex` pink/blue |
**Grounded** = resting on a solid, or on fluid that was grounded last step, and not falling faster than 1 m/s (falling streams are never
grounded, so they fall freely and only the pile is held). Measured by `fluids_differ_only_by_their_numbers` (240 particles poured from
1.4 m): honey heaps 8.8 cm and sags to 8.0 cm while widening, tar lies one particle deep and spreads widest, ice cream stacks 26–29 cm
and keeps its footprint.
**Taps** (`Tap`): emit whole layers at rest spacing (0.95 × 5 cm), each a sunflower disc of `rate / (speed / spacing)` particles, so
streams start at rest density (overlapping emission explodes); `radius` + `spin` move the nozzle (soft-serve), `ring` splits the mouth
into sectors recorded in `tex`; run only within `range` of the player. **Drains** (`Drain`): a box; particles inside longer than
`delay` s are removed (keeps a basin full and the count flat). **VolTex** (material.rs): two colours banded along `tex.x`, bent by 3D
value noise (`math::noise3`); evaluated per particle (or voxel later), so the pattern moves with the material.
Fluid lab (`level::STATIONS`): honey / tar / ice cream basins (1 m inside, 35 cm walls) at x 17.5 / 20 / 22.5 m, z 5 m; rates 100 /
100 / 90 per s, delays 4 / 4 / 6 s → ~400 / 400 / 600 particles steady.
Rendering: every kind goes through the one screen-space surface (`fluid.wgsl`); the renderer uploads one `FluidLook` row per kind
(uniform `looks`, binding 5) and each pixel is shaded by the row of the nearest particle (look code = kind + 0.99 × texture mix, in the
surface depth target's g channel). No per-fluid shader code.
| Look | Meaning | Water | Honey | Tar | Ice cream |
|---|---|---|---|---|---|
| `col` / `tex` | body colour; `VolTex` gives two colours mixed per particle (mix blurred within the same fluid) | 0x0f384c | 0xd07a10 | 0x0c0a09 | pink/blue |
| `size` | splat diameter m (× 0.55 lone, × film left) | 0.085 | 0.095 | 0.095 | 0.1 |
| `smooth` | bilateral depth blur radius m (≤ 32 px) | 0.04 | 0.075 | 0.06 | 0.06 |
| `absorb` | Beer-Lambert 1/m (r, g, b); ~400 = opaque | 3.2 1.25 0.75 | 3 14 60 | 400 | 400 |
| `refract` | background bend | 0.035 | 0.025 | 0 | 0 |
| `f0` / `mirror` | Fresnel at normal / room reflection share | 0.02 / 1 | 0.04 / 0.7 | 0.05 / 1 | 0.02 / 0.08 |
| `spec_pow` / `spec` | sun highlight sharpness / strength | 220 / 1.6 | 160 / 1.4 | 260 / 2 | 14 / 0.2 |
| `wrap` | wrapped diffuse | 0 | 0.35 | 0 | 0.6 |
| `foam` | speed/spray → foam | 1 | 0 | 0 | 0 |
| `trail` | s of motion smeared into extra splats (≤ 4) so a stretched stream stays one rope | 0 | 0.04 | 0.04 | 0.04 |


## [people] Characters (Built, Tested)
Voxel people at 5 cm, built from a recipe of boxes per bone (`build_parts`): solid boxes paint the surface, the interior becomes
`FLESH` except armour (`KEVLAR`, `HARD`) which stays solid; paint boxes place organs by depth (`HEART` in the torso, `BRAIN` in the
head); right side mirrored from the left. 11 bones (`BONES`): pelvis, torso, head, upper/fore arms, thighs, shins; each with anchor,
joint (`Cone`, `Knee`, `Elbow`), bleed factor, blood cap and tear strength (head 70, upper arm 46, forearm 34, thigh 70, shin 46).
`TISSUES`: armor, drag (bullet energy lost per voxel), cut, bleed, vital, colour. Body mass 75 kg spread over the voxels.
Animation: `CLIPS` are channels of waves per bone (Time or Gait clock), crossfaded 0.35 s; WALK, STROLL, LOOK, RADIO, AIM, PHONE,
COWER, IDLE. `ROLES`: **guard** (navy uniform, kevlar vest, cap, badge, radio, holstered pistol; patrols a rectangle, LOOK 6 s, RADIO
5 s; on threat draws the pistol and AIMs, 5.2 L blood) and **civilian** (teal polo, jeans; PHONE 9 s, IDLE, strolls; on threat COWERs,
4.8 L). Routes are data (`level::people`, plaza at 10.6–14.4 × 9.6–13.8 m). Threat: shots within 18 m, blasts within 25 m, hits.
Ragdoll (`ragdoll.rs`): XPBD rigid bodies (Müller 2020), 10 substeps, position joints + swing limits (child axis clamped in the parent
frame), contacts = surface sample points pushed out of voxels with positional friction 0.9, sleep after 1.2 s calm.
Health = blood / blood0: below 0.62 the body collapses (ragdoll), below 0.45 the heart stops. Vital tissue hit = dead ("head shot").

## [blood] Wounds and blood (Built, Tested)
Wounds are where voxels were removed: rate = Σ tissue.bleed × bone.bleed (L/s), limited by the bone's blood cap; arterial wounds
pulse with the heartbeat; flow eases as the cap empties (√left/cap); dead bodies ooze at ×0.12. Bullets step through the part
voxel by voxel losing energy by tissue drag, stop on armour ≥ penetration (vest scuff), open entry and exit wounds with mist and exit
spatter. Melee: crowbar slashes a gash, sledge crushes a 8.5 cm crater and knocks down. Blasts kill within 1.1 r, collapse within
2.4 r, carve within 0.55 r, add impulse and strain. Strain above tear × remaining joint voxels tears the subtree off as a free
body with arterial stumps both sides; split parts break into new free parts; crumbs < 8 voxels become chunk particles.
Blood (`Blood` in fluids.rs): 4 ml droplets with gravity and drag, swept through the voxel grid; on landing a droplet becomes a
decal and is deleted. Decals: 0.5 m² per litre, max radius 0.5 m on floors / 0.16 m on walls, stretched by tangential speed; a drop
landing on a coplanar decal grows it into a pool; ring of 900; 48 per frame checked and dropped if their voxel is gone.
Rendering: drops are dark-red streaks along the velocity; decals are a procedural splat shader (`fs_decal`: ragged rim from angular
noise, satellite droplets, darker deep centre, wet specular that fades, fresh red drying to brown over 45 s), alpha-blended at
LessEqual depth 3 mm off the surface.

## [render] Renderer (M1 Built in app crate)
Chunks of 16³, one quad per exposed face, per-corner AO (0-3, diagonal flipped by AO), separate glass mesh (alpha .36); bedrock faces
in their own mesh so they receive but never cast shadows (prototype draws bedrock as planes).
Lighting matches three.js r128 with no output encoding: Lambert on raw sRGB numbers, written to a UNORM (non-sRGB) target.
Ambient comes from the GI volume (`[gi]`; with GI off, the hemisphere e8f0ff/5a4c3e ×0.62), sun fff0d8 ×0.85 from (+4,14,−5) with a
3072² PCF shadow map (ortho ±15 × ±11 m, near 1, far 44), dynamic lights from a storage buffer (below), linear fog 18–42 m in sky a9c3d6, FOV 72, MSAA 4×.
Character parts are meshed per part (keyed by character id + part, remeshed when the part's `rev` changes) and drawn with the
part's transform; props are cubes. Everything else is instanced: bodies, lit debris cubes, blood drops, decals (`Pipe::Decal`), additive glow (sparks, fire, hot voxels, lance beam, tracers), view-model parts
with depth squashed in front of the world.
Frame: shadow map → GI probe updates (compute) → opaque + glass (MSAA, resolved to a scene texture, depth kept) → linear depth → water passes → half-res smoke
march → main pass (water composite, additive, smoke upsample, overlays) → egui. Chunk draws are frustum-culled (camera for the scene,
the sun's box for shadows). GPU timestamps around each pass feed the F3 overlay. Frames are driven from winit `about_to_wait`
(not `RedrawRequested`, which mouse input starves on Windows).
Surface shading (`surface()` in voxel.wgsl): Blinn-Phong with shininess from roughness, metals tint their reflections and lose
diffuse, a GI reflection term (irradiance volume sampled along the reflection), emissive = colour × emit, grain (3D value noise per
sub-voxel texel) and veins (warped noise bands) — all from the `mats` row.
Dynamic lights: storage buffer of up to 64 (`Game::lights()`: flash, torch, muzzle, flashlight spot (L), fires), nearest first;
point or spot (cone cosine + direction), attenuation (1−d/range)². They cast no shadows, so glowing voxels light only through GI.
Planned (M6): sparse brick ray marching for far detail, SSAO.
Look sweep (2026-12-22, big worlds): stronger, warmer sun against a cooler sky (`SUN_COL1`, `SKY_AMB1`, `GROUND_AMB1`), deeper
zenith, softened ground normals on meadows. Glass: `mats` `c.w` = -1. Far panes are drawn like near ones: the same Fresnel
(`PANE_F0` 0.26) and sky reflection, with a room faked behind each (`room_view`), lit at night (36 %). Shader files are joined
into one module, so names must be unique across them, and errors only show at run time.
Tools (`toolmodels.rs`): 19 models from bevelled blocks, turned profiles, plates and tubes, with a gloved hand; finishes
(`FINISHES`) are rows after the materials; the same meshes make the dropped items and, drawn in software, the hotbar icons.

## [lshadow] Lamp shadows (Built, headless shots)
`lshadow.rs` + `lshadow.wgsl`. Each dynamic light (range ≥ 1 m) gets a 64³ R8 grid over its reach clipped to the world (a spot:
its cone's box), slots in a 24-grid atlas (64×64×1536). `cs_lvis` marches the 5 cm occupancy from each cell centre to the light
(solid stops, glass ×0.7; a cell starting in solid is dark), 4 cells per thread into a 256-byte-row staging buffer copied into the
atlas. `light_vis(i, p, n)` samples it trilinearly at `p + n · cell` (one cell off the surface, per axis, so the filter never reaches
behind a wall); smoke samples with n = 0 and now also honours spot cones and area facing. Caching: a light matches the nearest grid
of the same range (±30 %), cone and kind (direction only for spots/areas); re-traced when moved > 0.1 m or its range changed (≥ 2
frames apart) or a voxel edit touched its box (≥ 10 frames apart); new lights first, ≤ 4 traces a frame: ≤ 2 new, ≤ 1 refresh
(point lights refresh only every 4th frame). A light gets a grid only after lasting 8 frames (`SETTLE_FRAMES`): blast flashes
stay unshadowed (a grid is ~30 ms of GPU on a big light; a barrage traced 5 a frame, 165 ms). More lights than grids stay
unshadowed rather than evicting each other. Setting "Lamp shadows" (off on Low). Fog keeps its own
per-cell DDA (sharper shafts).
Every opaque material blocks lamp light; only `glass` rows pass it (×0.7). Loose bodies are stamped into the occupancy
(`fog.sync_bodies`: cells by pose, re-stamped when a body moves or changes; the dirty boxes re-trace the grids they touch), so a
lamp inside a crate or safe stays inside. DDA step count is |Δx|+|Δy|+|Δz| cells (counting by distance skipped diagonal cells and
leaked through armor).

## [post] HDR, metering, bloom, tone (Built, headless shots)
`post.rs` + `post.wgsl` + `meter.wgsl`. Every scene pass renders into `Rgba16Float` (`post::HDR`); values above 1 survive.
Metering compute (one 16×16 group, 64×36 centre-weighted samples, 3-slot readback): log-average + the share of the view above
1.3. View exposure target `min((0.34/m)^0.8, 1 − 1.4·(hot − 0.06))` clamped 0.35–1, eased with tau 0.5 s — it stacks on the GI eye
adaptation and only ever darkens (a lit doorway seen from a dark room). Bloom: 5 mips, 13-tap Karis downsample with a soft
threshold at 1.0, tent upsample added back. Tone: identity to 0.72, exponential shoulder by the brightest channel (hue kept),
far-over-white washes toward white, vignette, brightness. Headless shots settle the metering before saving.
Since 2026-12-22: a contrast curve (0.22) and saturation 0.93 after the shoulder; bloom input clamped (one bad pixel spread
into black blocks).

## [reflect] Reflections (Built, headless shots)
`reflect_trace` in voxel.wgsl: a 5 cm DDA over the fog occupancy texture (16 or 48 steps by quality), then a 20 cm march over the
GI occupancy/emission grids, composited by coverage, then sky. Hits are shaded with GI + shadow-mapped sun + glow (`rfl_hit`).
Rough surfaces blend toward the GI probe reflection (split-sum style), Fresnel × (1 − rough); glass (`fs_glass`) gets Fresnel
reflection and a sun glint. Glass is drawn after the opaque resolve and samples the scene behind it: clear glass refracts slightly,
frosted (`rough`) blurs it with a 12-tap disc, opal (`haze` 0.96) scatters light (lambert on both faces), rolled glass (`wave`)
bends it by a noise normal with a depth guard (nothing in front is pulled in). Glass behind glass (2026-12-14): two
layers, the way Eevee and Unreal layer screen-space refraction (a refracting surface samples what was drawn before it):
`fs_glass_z` writes the nearest glass in front of the opaque scene (linear depth, R32 + its own depth buffer), the
panes behind that layer are drawn over the opaque scene (`fs_glass_back`) and resolved into a second copy, and the
front layer (`fs_glass`) samples that copy, so it bends and blurs the panes behind it. A third layer shows through
the second without being bent by it. Water behind glass still sees the opaque scene. Museum exhibit "Glass behind
glass" (rolled pane in front of the frosted and opal windows). ~1.9 ms GPU at 1080p there (measured under load). Quality 0 = probes only. ~0.4 ms GPU at 1440p (quality 2).

## [settings] Settings (Built; 3D resolution and the Weak preset: `[drawbudget]`)
`settings.rs`, pause menu card in `hud.rs`. Presets Low/Medium/High/Ultra set shadows, shadow size (1–4K), GI (off/low/high:
rays 24/16 vs full), reflections (0–2), fog steps, smoke res, bloom; then per option. Image: bloom, eye adaptation, view metering,
vignette, brightness, FOV. Sound: master/effects/tools (`Audio::set_volumes`). Controls: mouse. World: world temperature −40..60 °C (`Game::ambient`). Saved to `settings.txt` beside
the exe; `apply` pushes to renderer, audio and `Game` (`base_fov`, `mouse_k`).

## [gi] Global illumination (Built, headless shots)
`gi.rs` + `gi.wgsl`. Coarse grid 120×20×80 cells (4³ voxels = 20 cm): average colour, opaque coverage per face direction (three 0..16
counts packed in one float, so a one-voxel floor blocks rays going down but not along it), glow and glass coverage.
Probes at cell centres hold six directional bins (+x −x +y −y +z −z, cosine-weighted average radiance, validity in alpha) plus a
seventh slab of sun visibility, in two Rgba16Float 3D textures (120 × 140 × 80) ping-ponged per update.
Each update traces rays per probe (DDA ≤128 cells): miss → sky (zenith SKY_AMB, horizon fog, below ground GROUND_AMB);
hit → glow + albedo × (sun × cached sun visibility of the cell in front + that cell's previous irradiance) — so each update adds a
bounce. Glass dims 22 % per cell, partial cells block stochastically. Probes inside walls are invalid; shading renormalises.
Schedule: load = 14 full passes (48 rays, running average; ~150 ms once); an edit (any remeshed chunk: digging, melting, doors) =
a box padded 10 cells re-traced at once (blend .6) then refined for 40 frames (.2); background = one z-slab of 2 rows per frame
(24 rays, blend .15; whole grid every 40 frames). Cost ~0.4 ms GPU per frame (RTX 4070).
Eye adaptation: the camera's probe is read back a few frames late (no stall); exposure = (0.42 / its brightness)^0.8 clamped 1..5,
eased over 0.6 s, applied to sky, bounce and sun light only (not to hand/effect lights or glow). Headless shots settle it first.
Console/headless: `gi off|on|<strength>`, `exposure off|on`; F3 shows lights · probes · exposure and a `gi` GPU segment.
Noise fix (2026-12-03, after research into Teardown, DDGI and Flax): partial cells no longer block stochastically — a ray
composites coverage (`acc += thru·cv·light; thru *= 1 − cv`, stop below 3 %), so the same probe gives the same answer every update.
Hysteresis is change-aware: rolling blend 0.06 at 32 rays, raised up to ×7 only where the new value differs a lot (lights moved,
walls opened), so stable areas stop crawling while edits still update fast. Area lights: `Light.size > 0` faces `d`.

## [interact] Interaction, items and inventory (Built, Tested)
`interact.rs`. Items are rows of `ITEMS` (name, desc, `Use::Tool(i)` or `Use::Key(lock)`, stack size, model boxes used for the
world mesh, the held view and the HUD icon). Inventory: 10 quick-bar slots + 20 bag slots of stacks; pick-ups go to the bar first.
Keys 1–9, 0 and the wheel select bar slots; a slot without a tool leaves you unarmed (holding a key shows its model).
Tab opens the inventory (drag any item to any slot to move/swap, click a bar slot to hold, hover for the description).
E: pick up the item under the crosshair (only if a 12 cm hand fits along the way: no reaching through bars), else work a hinge,
else grab loot. Hinges: captured voxel sets that turn by exact quarter turns about a pivot edge (doubled-centre rotation, so
every voxel is kept); while swinging they leave the world and draw as a mesh, then are written back (stability and GI update).
A hinge with a lock number opens only if a carried item has `Use::Key(lock)`; it refuses to swing into the player or solid cells.

## [museum] Museum room (test_room, east side)
x 336–472, z 168–312 cells; stone + plaster walls, reinforced roof, marble floor, six stone columns. Only light: a steel-framed
wired-glass skylight (x 370–422, z 186–230), so sun patch, bounce and a dark far corner come from GI alone. Oak door (hinge,
opens outward). Guard room (north-west) behind 5 cm steel bars every 15 cm with cross bars at 1.1 / 1.95 m; the gold key lies
on its desk. Display chest: dark wood + brass, locked lid (lock 1) on its back edge, lamp strips inside, gold on velvet.

## [sandbox] Sandbox tools (Built, Tested)
`sandbox.rs`, all table rows. Hold right mouse (or Q) for a radial menu of the selected tool's options (release, or left click, to pick); tools without options still grab with right mouse.
- Particle gun (tool 8, was the water gun): `EMITTERS` rows — water, honey, tar, ice cream, lava, molten metal, radioactive goo,
  sand, smoke. Each row names a fluid kind (or grain/smoke) and a rate.
- Object gun (9): `OBJECTS` rows (shape Ball/Block/Crate/Taper, size, material, fill) — rubber/steel balls, wood block, crate,
  crate of vegetables, tomato, cabbage, potato, carrot, melon. Objects are ordinary loose bodies built from material cells, so they
  break, burn, bounce (`Material.bounce`, mass-averaged restitution) and get removed by the same rules as everything else.
- Remover (10): deletes what it points at, nearest first: lamp → item → person → body → fluid near the ray → (mode 2) voxels →
  fog box. Keeps scenes clean for perf.
- Light tool (11): `LIGHT_KINDS` Point / Spot (cone) / Area (size, faces its direction) / Laser (raycast end, analytic glow); R
  cycles `LIGHT_COLORS`; the fifth option places a fog box (`FOG_SIZE` 4×3×4 m, `FOG_DENSITY` 0.3 /m) on the surface aimed at.
  Lamps are drawn as small lit cubes; max 24.
- The yard (`level::sandbox_yard`, north of the plaza): a sand cone, the veg crate and balls, and the "Fog shed" — 2-cell concrete
  shell with a doorway, roof slits every 8 cells (sun bars), dark-wood slats, a spot light, a green laser and a blue point light,
  all inside one fog box.
- Small bodies (< `SMALL_BODY` 120 voxels: limbs, vegetables, chunks) never block the player; tiny bodies are kicked aside.

## [grain] Loose grains (Built, Tested)
Class `GRAIN` (sand). Grains keep their mass: a sand voxel knocked out by any tool, bullet or blast leaves as a particle of its
`loose` fluid kind (thrown outward) that lands and sets back into sand (2000 pool slots stay reserved). Falling-sand rule at 30 Hz over `world.grain_wake`: a grain with air below falls, else slides diagonally
(span 2) if a side-below cell is free. `clear_cell` wakes grain neighbours above and beside, so digging under a pile makes it
slump. Detached components skip grain cells (they fall as grains, not as a rigid body).

## [melt] Melting into mixed metal (Built, Tested)
Metal the torch/lance melts (`heat::melt_cell`, also on bodies) no longer vanishes: each cell pours one MOLTEN fluid particle
(`pour_melt`) carrying the cell's heat (fully liquid, `MELT_SUPERHEAT` 40 K above the higher of the material's and the fluid's
melting point). The particle trades heat by the [thermo] rules, gets stiffer as it nears its setting point (`fluidity`), glows by
temperature, and sets into its `freeze` material once at rest and its latent heat is given back: molten → MIXED_METAL, lava →
BASALT, molten glass → GLASS, slag → SLAG. Mixed metal is collectable (E floods up to 64 connected cells into the inventory as item
MIXED_METAL, stack 999) and has `pass` so the player walks through small lumps.

## [vitals] Wound stages (Built, Tested)
`RoleDef.vitals` (fractions of blood): below `limp` (guard .82) they limp (`LIMP` clip, 45 % speed); below `down` (.52) or with a
leg lost they drop to their knees but stay awake — crawl on along their route (`CRAWL`, 0.3 m/s), kneel (`KNEEL`), and on a threat
face it with `down_threat_clip` (guard aims from the knees with the pistol drawn, civilian pleads); below `out` (.34) they pass
out (ragdoll); below `dead` (.24) the heart stops. Losing an arm no longer drops them. Head loss, sledge to the body and blasts
still knock them down.

## [burn] Burning people (Built, Tested)
Torch and lance raycast characters before the world. `gore::heat_char` adds heat per tissue cell: past `char_at` the colour
chars toward soot, past `burn_at` the cell burns away (wound cauterised: rate ×0.25, never arterial); `flammable` tissue (cloth,
hair) ignites and fire creeps to nearby flammable cells (upward bias) for 7 s; water within 0.25 m puts it out with steam; pain
reactions every 0.35 s. Hot fluids (lava, molten metal) burn people through the same function.

## [thermo] Heat in real units (Built, Tested)
`thermal.rs` + `heat.rs` + `fire.rs` + `settle_fluids` (sandbox.rs). One model for every voxel, body cell and fluid particle:
- **Heat content** `e` in °C of the thing's own heat capacity with latent heat folded in: `T = e` below `melt`, `T = melt` while
  `melt < e < melt + lk` (part melted), `T = e − lk` above (`lk = latent / cap`). A solid melts once `e ≥ melt + lk`; a fluid sets
  once at rest with `e ≤ melt`. So molten steel stays runny at its melting point until all its latent heat is out.
- **Rows** (`Therm` on materials and fluids): `cap` MJ/m³K, `cond` W/mK, `latent` MJ/m³, `emis`. Steel 3.8/45/2100/0.7, vault
  4.5/30/3000/0.6, copper 3.45/390/1830/0.5, stone 2.1/1.8/900/0.9, wood 0.9/0.15, ice 1.9/2.2/306/0.97; molten metal
  4.5/30/2100/0.35 (bare liquid metal radiates little), water 4.18/0.6/334. `melt` is °C (steel plate 1480, armor 1650, vault
  2400, brass 930, copper 1085, concrete 1500, wood 600 burn-away, ice 0); `ignite` °C (wood 300, velvet 250, rubber 320).
- **World temperature** `Game::ambient` (°C, Settings → World, headless `ambient X`): cells not in `Game::heat` / `Body::heat`
  are at it; new fluid with `t0` NaN (water uses 15) starts at it.
- **Time scale** `THERM_SPEED` 30: every exchange below runs 30 real seconds per game second, because the sources (tools,
  fire) are tuned to game pace; with real-time sinks a melt sat liquid for minutes while a torch melted a cell in 0.3 s.
  `limit_g` caps each pair's conductance (and `air_loss_dt` each face) so one step closes at most 15 % of the gap: stable
  for copper at this scale. Fluid–solid contact goes through the solid's thermal skin `SKIN` 5 mm, not half a cell.
- **Exchange** every `THERM_TICK` 0.1 s: listed cells conduct to 6 neighbours (series conductance of two half cells), lose heat
  from open faces by convection `H_AIR` 10 W/m²K + radiation εσ(T⁴−Ta⁴); neighbours join the list when changed by > 0.02 K; cells
  within 0.5 K of ambient leave it. Particles (`settle_fluids`) trade with touching cells (`contact_g`: fluid `contact` h in series
  with the cell's half conductance), nearby bodies, neighbour particles and the air (open faces estimated from neighbours).
- **Sources** give "kelvin per second on steel" (`REF_CAP` 3.8), scaled by `3.8 / cap`: torch 6000 to 1550 °C, lance 5000 to
  3500 °C. `heat_world(k, add, max)` can push past `melt` only if `max ≥ melt` (so the torch never melts armor or vault).
  Tool row `heats` (class bits) says what a beam heats besides what burns: torch metal | soft | grain (glass, sand; not
  boards that only decompose), lance everything — masonry shrugs off the torch. A beam's gas jet (`JET` 2.5 m/s along the
  beam) blows the melt it makes out of the kerf, and no fluid sets before `SET_AGE` 0.6 s, so a cut never re-welds.
- **Timescales** (25-particle puddles on the floor, 20 °C room, tested): molten metal sets in ~16 s and stops glowing at ~50 s,
  lava/slag set in ~10 s and go dark at ~30 s; 25 particles of liquid nitrogen boil off in ~20 s.
- Lava (1200 °C) ignites wood but cannot melt steel (1480 °C). Ignition by contact uses the face temperature (`surface_temp`:
  fluid film and half cell in series), not the cell average: a 5 cm wood cell barely warms, its face reaches the lava's heat.
**Fire clock** (`fireclock.rs`, 2026-12-17, user: fire is a blast's decoration, not a minutes-long sim): burning cells
belong to 2 m zones; a zone lit beside a live or spent zone takes its start time, so a whole connected fire runs on one
clock. A zone lives `LIFE_MIN` 10 s to `LIFE_MAX` 20 s by its peak burning-cell count (full at `ZONE_FULL` 1500); in
its last `FADE` 35 % it stops spreading, burns its fuel up to 4× faster and shows fewer flames; at the end what still
burns is charred black, put out and cooled under its ignition point. Spent zones stay known `SPENT_KEEP` 30 s (no
relighting from leftover heat), and their cells under `GLOW_FROM` 480 °C leave the heat list in the far-heat pass.
Pieces use the zone they are in. The bulk switch shortens lives (`BULK_LIFE` 0.6) instead of fast-forwarding what is
in view. Burning cells are not conducted by the heat step (the fire holds them and passes heat as flame).
**Coarse sims, fine looks** (2026-12-17, user: "only use 5 cm for visual things, the sims run on way bigger blocks";
"gas only on demand"). Fine-grained sim runs only where a tool or action needs it (cutter kerf, carving, blast hole,
a match lighting a few cells).
- **Room air** (`roomair.rs`): a fire's oxygen is one number per enclosed space, found once by a flood over 20 cm air
  cells with the gas grid's face rule (a 5 cm wall closes a face). Open sky (every voxel clear 8 m up) or more than
  `ROOM_MAX` 6000 cells (~50 m³) is open air. Fires draw a room's breathable share down by the litres they burn
  (`BURN_AIR` per burning cell) over its volume; leaks bring back `LEAK` 0.3 %/s. An edit makes a room dirty: it is
  found again at most once a second and keeps its spent air. Fires go out under oxygen factor `SMOTHER_O2`.
- **No fire gases in the grid**: fire exhaust, steam and soot (`emit_gas` SMOKE/STEAM) are drawn as puffs and
  smoke columns, never grid cells. The gas grid runs only for gameplay gases (gas gun, hydrogen, nitrogen, tanks,
  tool exhaust); warm air with no gas is not simulated.
- **Block fires** (`blockfire.rs`): a fire starts cell by cell; once a 1 m block (`B` 20 voxels) holds `TAKE` 24
  burning cells (counted per step, and over all cells every half second when a fire is bigger than one step), the
  block burns as one: fuel = its flammable cells' fuel, burn rate = exposed surface × involvement (ramps to 1 over
  `GROW_S` 3 s) × oxygen × fire-clock phase, smoke and air use likewise. It spreads to its 26 neighbours by
  progress per second (`SPREAD_UP` 0.75, `SPREAD_SIDE` 0.25, `SPREAD_DOWN` 0.05, diagonals less), a few blocks lit a
  tick, nearest the eye first; a block with nothing flammable is remembered as barren. Water douses it (`wet` past
  surface/10 + 5). The 5 cm cells get only what shows: char in steps of 3 up to `BLOCK_CHAR` 14, up to `FLAMES` 10
  flame points (sprites, lights, heat on people and loose pieces), the scorch on what it burnt against. Wet cells do
  not join a block fire. Block fires do not burn cells away (whole layers burning off cut houses into ~100 falling
  pieces); small cell fires still do.
- **Char is a look for support** (`[stability]`): only char 15 (`BURNT_THROUGH`) makes a generated cell count as
  damaged; surface char from a block fire leaves a house standing.
Fire (`fire.rs`, 10 Hz, ≤4000 voxels a tick round-robin): a burning voxel heats its neighbours toward `FLAME_T` 500 °C (`SPREAD_UP`
160, `SPREAD_SIDE` 60, `SPREAD_DOWN` 4 K/s on steel), chars (`burn` channel → black), needs air (enclosed voxels smoulder at 20 %
and do not spread) and is gone when its fuel is spent; a cell that burns out lights the flammable cells it lays bare (the char front moves into
the wood; wood fuel 2 s a cell, was 7; flames fed fully above 0.7 breathable air, out below 0.45, was 0.8 / 0.66: a solid
1 m³ block in the demo room burns down in about 2 min instead of smouldering 10+). Burning cells are held at ≥ `ignite`. Flame points heat loose bodies (0.5 m
bins), people (`heat_char`) and, from bodies, the world. `douse` on a fluid row puts fire out where its particles touch; blasts
ignite flammable voxels near the centre (30 %). Heat and fire ride along when pieces break off (`Cell.heat/fire`, NaN = ambient).
Char is a surface layer, not a whole-object state: neighbours of a burning cell char by ⅔ of its char, a cell that burns out
leaves `SCORCH_LAYER` (9) on its 6 neighbours, and flammables brown before they catch. `color_of` turns charred flammables brown →
cracked black and gives everything else a soot film. Hot cells glow by temperature (`glow_of_temp`: from 480 °C).
Cast solids (`cast.rs`): every cell a process forms (fluid `freeze` rows, `Phase::Solid` melts) goes into `game.cast` with the
time it formed. Every 0.5 s connected cast cells are checked: all older than `CURE_T` 1.5 s and no setting fluid (within
`SETTING_K` 2 K of its latent band, or drying) in or beside them → the component leaves the world as one loose body if it has
`CAST_MIN` 4 to `CAST_MAX` 30 000 cells. A loose body joins the cast only if embedded: ≥ `EMBED` 0.6 of its outer faces touch the
cast (a ball frozen in); what it merely set against (the crate around the water, the floor) stays its own piece.

## [cold] Cold, ice and snow (Built, Tested)
Cold is the same heat model: liquid nitrogen (t0 −196 °C, boils at −196 taking 161 MJ/m³, contact 5000) draws heat from what it
touches until it boils off; water (melt 0, latent 334 MJ/m³) freezes to ICE once at rest and its latent heat is out. Freezing a
crate of water takes about 2.5 particles of nitrogen per water particle and some seconds (game pace, see `THERM_SPEED`); a world temperature below 0 °C
freezes standing water slowly through the air. Ice (clear glass material, melt 0) thaws back to water above 0 °C. Snow (fluid row →
grain SNOW, t0 −5) settles like sand and thaws into water (`thaw`). Ice is a cast: it lifts out whole once no water is setting
against it, leaving the crate behind (see [thermo] cast rule).

## [slag] Slag (Built, Tested)
Masonry rows default to `phase: Fluid(SLAG)`: molten slag (hot 6.5, thick, glowing) sets into slag — dark, glassy, `Pores` pattern,
`frag` 4, remelts. Stone and basalt keep lava; glass and sand keep molten glass; metals molten metal; flammables burn.

## [fracture] Breaking into chunks (Built, Tested)
Material row `frag` (cells; 0 = stays whole). `detach_component` → `fracture`: seeds about `frag` apart (area-sized for thin
walls, 2–16 pieces), each cell to its nearest seed with a per-cell jitter (cracks wander), chunks split into connected parts,
1–2 cell crumbs merged into a neighbour; each chunk is its own body with its own blast push. Brick 5, drywall/plaster 5, concrete 7,
reinforced 9, marble 8, stone 7, tile 4, basalt 6, slag 4. Support boxes (`world.stab_boxes`) are kept per edit cluster (joined
within 16 cells), and grains moving never mark support unless a non-grain rests on them. Cast cells still forming are skipped by
the support rule (the cast rule lifts them out).
**Area detail (S2b, 2026-12-14):** tool column `detail` (0 precise, 1 area; pipe bomb, charge, RPG and every shell or
meteor that uses them are area; live knob `detail`). `carve_world` is one brush pass for every carve: the box's materials
read at once (`read_box`), removed cells cleared together (`World::clear_many`: one support box, `mark_stab_box`), grains
beside the hole woken from the pass; cracks and char only on shell cells that face air or the hole (buried ground stays
as generated). Area carves (`CarveOpts::area`): each 20 cm block's edge sits at its own radius (±`AREA_JITTER` 0.08 × r,
more left wall bits loose and doubled the pieces), up to `AREA_CHUNKS` (6 × `live_pieces`, within the burst cap)
frag-sized chunks of removed rim cells fly out as debris pieces (≥ 20 cells), the rest goes as dust (`fx.dust`, 4–40 by
mass). Bodies the blast carves are the ones there before it. RPG hit: carve 14 → ~10 ms, ~16 pieces a hit (was ~13).

## [fog] Fog volumes and light shafts (Built, headless shots)
`fog.rs` + `fog_cs.wgsl` + `fog.wgsl`. Up to 4 boxes. Per box a 64×48×64 in-scatter grid (Rgba16Float, boxes stacked along z),
filled every frame by `cs_fog`: rgb = GI ambient (up + down probes averaged) + every dynamic light in reach × falloff × cone /
area facing × visibility, where visibility is a DDA through a full-resolution R8Uint occupancy texture (0 air, 1 glass ×0.7,
2 solid; texel order x, z, y; re-uploaded per changed chunk) — so slats, bars and doorways cut sharp shafts; a = sun visibility
from the shadow map. In-scatter × 0.5 (sphere vs hemisphere). `fs_fog` marches each box the view ray crosses up to scene depth
(0.06 m steps, 6–72, jittered start), adds the sun with a Henyey-Greenstein phase (g 0.45), lasers analytically as thin
glowing cylinders (≥1.5 px wide; clean air scatters too, `AIR_SIG` 0.08, so a laser is a thin line without fog), and blends
premultiplied in the main pass after smoke. Fluids collide with loose bodies: each frame the cells bodies near the fluid fill
(each body cell sampled at 8 sub-points) go into `world.fmask`; the fluid solver's `fsolid` reads voxels or that mask. Stacked lights in one fog cell roll off past `FOG_KNEE` 2.0 (`light /= 1 + max(m − knee, 0)/knee`) so crossing spots stay a bright core, not a white wall. Step length from settings (0.06 / 0.11 m). The compute pass runs only with fog boxes; the screen pass with boxes or lasers.

## [systems9] Round 9 systems (Built, Tested) — each module's `//!` header is the full description
- **Debug layer** (`probe.rs`, `live.rs`): every system reports a probe table and an overlay; inspector, event log, live tuning
  of table knobs (`KNOBS`). Game overlays come later through in-game tools.
- **Reactions** (`react.rs`): rows of reactant pairs → products, heat, gas; acid is a fluid row with `strength` and reaction rows.
- **Gas** (`gas.rs`): 20 cm grid, a volume fraction per species in `GASES` + air warmth; diffuse, rise/sink, spill, vent,
  condense, burn past `lel`. Every gas has a tint (`col`) drawn as haze. **Moisture** (`moisture.rs`): kg of water per cell up
  to `absorb`; wet cells stay at 100 °C until dry; feeds conductivity.
- **Radiation** (`radiation.rs`): `activity`, `half_life`, `shield` columns; dose traced per 20 cm source cell; decay heat; Geiger.
- **Electricity** (`electric.rs`): `sigma` + moisture conductivity, sources hold `volts` to earth; Gauss-Seidel circuit, Joule
  heat, shocks through `BODY_R`, arcs past `BREAKDOWN` V/m.
- **Physical flames** (tools): a flame has a set length from the nozzle and only works where it touches; the arm auto-reaches up
  to the tool's reach so contact is made without standing close.
- **Hands** (`hands.rs`): H or the selected slot's key holsters; punch bruises people / nudges things; right-hold grab, release
  throws (charge up to `THROW_FULL`); what a hit breaks is the material's `impact_j` and failure mode (shatter, break, dent).
  Liftable pieces are held by their centre with orientation control (`HOLD_K` 14); hold R to tilt forward (`TILT_RATE` 1.6
  rad/s to `TILT_MAX` 2.0) — pouring. A Stuff item in hand + left click puts a 2×2×2 piece of its material down (`put_down`).
- **Gas gun** (`gasgun.rs`): default wind pushes bodies, particles, soft points and gas without harm, drawn as streaks; other
  options spray tinted gases.
- **Soft bodies** (`soft.rs`): rope, cable, chain, cloth, blob rows on one PBD solver; pins, ties to bodies, wind, burn-through, tear.
- **Contact heat** (`thermal_contact` in thermal.rs): bodies exchange with hot/cold world cells by contact conduction
  (`CONTACT` × `cond_between`, touching only) + linearised radiation across up to `RAD_GAP` cells, heat flowing from the hotter
  side; a face that looks into its own body within `VIEW` 8 cells (a hollow) loses by convection only; bodies lose to the local
  air temperature (`ambient + gas warmth`). Material `hold_t` (°C) makes a fed source (forge coals 1450, mould clay 1000).
- **Mining** (damage.rs): `CarveOpts.keep` (pickaxe) turns cut cells into loose pieces (`mine_out`, `MINE_PIECE` 2-cell blocks
  by material) instead of deleting them. Copper ore (mat 50) melts to molten copper (fluid 13), which sets to copper.
- **Fluid carry** (fluids.rs): particles near a body moving faster than `CARRY_V` 0.3 m/s take its velocity (slip
  `CARRY_SLIP` 0.1), so a lifted crucible carries its melt.
- **Demo wing** (`level::demo_wing`, `demos.rs`): world now 480×80×512 (24×25.6 m); a 3 m open walkway (`WZ` 64 cells)
  then a south strip z 386–510 with four rooms and 2.4 m doorways — electricity (short to earth, battery, wet-able wood
  post, arc gap), gases (CO₂ tank, H₂ under a wired-glass bell, light objects for wind), open floor where the radiation
  room was (removed: radiation stays a system, no room), soft (beam with rope/chain/cable+crate, curtain, flag, balls,
  jellies), blacksmith (ore rock, pickaxe on the bench, crucible, forge pit, knife mould with funnel). The walkway and
  wing show the heat view by themselves (`DbgView::auto`, F5 takes over). Geiger clicks are off.
  `Game::new_with(seed, demos)`; tests use the demo-free room except `demo_game()`.

## [contact] People meet everything (Built, Tested) — `contact.rs`
- Fluid particles that enter a person's part voxels are pushed out along the part grid's nearest face and bounce
  (`BOUNCE` 0.15) with the part's velocity; the momentum they lose (`KG_P` 0.085 kg each) pushes the person. Particles
  within `TOUCH` 0.7 cells act on the skin: scald above `SCALD_T` 55 °C, corrode at the rate of the fluid's reaction
  row on organics (`REACTIONS`, × `CORRODE_K`), douse a burning person by the row's `douse`.
- Flying loose pieces (> `HIT_V` 3 m/s) hit people with their momentum: bruise (`bruise_at`), push, bounce back.
- Wind (`gasgun::blow`) drags each part by ½ρv²·A like any body.
- Every push goes through `shove_char`: standing people gather it (`shove`, fades 1.5/s) and stagger (`stagger`,
  feet slide, stops 5/s); past `KNOCK` 95 N·s they go over as a ragdoll. People already down are pushed directly.
- Hands: right button grabs, letting go sets down; while holding, left button winds up a throw (`throw_charging`),
  release throws. Punch reach 1.7 m, 30 N·s on bodies (in kg: `impulse` takes cell-mass, divide by `KG_PER_M`),
  forward-biased; pokes soft things; bruises darken the colour whatever it is (cloth too).
- Soft things: a held point slips from the hand past `GRIP_SLIP` 1.6× stretch (links at the held point never tear);
  sheets catch wind at `SHEET_CD` 0.3 of their area and take at most 35 % of the wind's speed per step.

## [round11] Round 11 rules (Built, Tested)
- **Carrying** (`carry.rs`): a loose body that moved this frame while upright (up axis within ~40°, `UPRIGHT`) is a
  carrier; loose bodies whose centre, and fluid particles, sit in its cup (over one of its own columns, at most `ABOVE`
  0.2 m over its top) keep their pose relative to it and take its velocity at their point. No state: worked out each
  frame from the poses at its start (`carry_begin` before the sim, `carry_apply` after the bodies step). Tipped past 40°
  it pours. Heaviest carrier first (a crate on a truck bed rides the bed). Fluid is placed `v·dt` short of the carried
  spot because the fluid step still moves it. Hard yank (3 m in 0.8 s, swerving): 23/30 water and every vegetable stay
  (without the rule 8/30).
- **Reactions** keep: when a cell is fully reacted, `keep` is the share that becomes the product (else gone). Acid turns
  iron, lime and organics into **black goo** (`BLACK_GOO`, chem `RESIDUE`, a placeholder residue like mixed metal), and
  dissolves goo itself slowly (rate 0.02). Acid now reacts with loose-body cells too (`reacts_b`), fresh cells before
  residue; eaten bodies are split.
- **Gas**: `settle_below` per gas (light gases settle only while thin), trace cutoff 2e-4. Face/open are worked out
  when a cloud first reaches a cell and again only where the world changed (`World::take_gas_edits`, chunk list).
  A cloud's box only bounds it: a tick steps the 8³ pages holding gas or warm air and their six neighbours, and within
  them only cells holding something or next to one (pages copied out dense first). Hot cells and fires warm the air
  once a tick for all clouds. Empty pages are pruned every second. Stability waits a frame when gas ticked. Tints are meaningful, not realistic: CO₂ lime, CO orange, H₂ magenta, N₂ cyan, steam white.
  The smoke volume has an RGB tint texture so haze shows its gas's colour.
- **Electricity** looks like it: every node carrying > 3 mA draws a pulsing blue additive shell (brightness √(A/3));
  arcs are jagged bolts (white core + blue glow); a live node removed while carrying > 0.2 A throws sparks. Arcs heat
  only the struck end (`ARC_H` 0.25). Lamps: copper → `FILAMENT` (3 cells) → copper → stake to earth.
- **Melt sets at once**: heat flowing into a cell of the fluid's own solid, or into a fresh cast (< 30 s), is capped at
  what brings it to the melt point (no re-melting by the remaining pool); liquid pairs of one kind conduct 6× faster
  (`MELT_STIR`) so a puddle cools as one.
- **Particle gun flows** (`FLOWS`, R cycles): Jet (full), Pour (15 % speed, 60 % rate), Lay (set at rest just over the
  surface or fluid under the crosshair). The gun's push on loose bodies scales with the flow's speed.
- **Acid fumes**: acid particles binned into 0.5 m columns; each pool's surface + 0.45 m projects to a screen rectangle
  (≤ 14, nearest first) that the tone pass wobbles (animated screen-space ripples) with a yellow-green cast.
- **Laying** (round 12): the spot is fixed at the press and slides toward the crosshair's solid hit at ≤
  `LAY_FOLLOW` 0.8 m/s; the surface is probed straight down from a fixed height over the aimed ground, counting only
  fluid that has settled (age > 0.25 s, not falling), so drops never climb on themselves or trail toward the player;
  each drop goes to the lowest of three spots within `LAY_R` 0.15 m (heaps spread). A pulsing ring marks the spot.
- **Held pieces** (round 12): taken within ~35° of upright they are held upright; R + mouse turns them (sideways
  tips left/right, forward/back tips away/toward) without turning the view, and they stay turned; a tap of R stands
  them up; the wheel moves them nearer/farther in 10 cm steps.
- **Soft rest** (round 12): a soft thing whose fastest point is under `CALM_V` 0.12 m/s keeps `CALM_KEEP` 0.85 of
  its motion per substep; sheet pin tethers stop only the outward speed (keeping it all made flags swing for ever).
- **Crash log**: any panic writes `crash.log` (message, place, backtrace) next to the exe; release builds carry line
  tables for it, which live in `smokesteel.pdb`: copy it to `dist/` with the exe (`tools/qa.sh` does) or every frame
  reads `<unknown>`. `World::clear_cell` with an index outside the window no longer panics: it is skipped and logged
  once per step as event `Bug/bad cell` with the caller (`#[track_caller]`). Ray hits on the stored world under or
  around the window gave such indices (`Hit::win_cell` now returns None for them); the 2026-12-12 burning-house crash
  (cell y = −1) is the likely source (not reproduced headlessly).
- **Soft grips**: a hold target is clamped to the pins' reach (`reach_clamp`); sheets are tethered to every pin and
  held point by grid distance × seg × 1.06; the grip slips past 0.45 m.
- **Resting fluid** (round 13): a particle counts as resting on a surface up to `REST_GAP` 12 mm past its radius
  (drops squeezed into a one-cell pocket ride a few mm high and never set: glowing glass left among slag).
- **Freezing front** (round 13): a fluid trades heat with its own solid (water/ice, melt/casting) `FRONT` ×8 faster
  than with a foreign surface, and a melt stirs (`MELT_STIR`) only while both drops are > `STIR_K` 4 K above their
  setting point, so water under an ice crust lies still near 0 °C and keeps freezing from the cold side.
- **Gas haze** (round 13): a gas's signal tint shows only past its `haze_from` volume fraction (CO2 0.15, CO 0.06,
  others 0.012) and never in air warmer than `HAZE_WARM` 30 K: a fire's exhaust is shown by its flames and smoke,
  not a lime floor fog; a tank leak or a demo pocket still shows.
- **Periodic systems staggered** (round 13): heat, fire and gas tick every 0.1 s at phases 0, 1/3, 2/3 of a tick
  (`TICK_PHASE`), each carrying its remainder; world conduction runs on the pool (each listed cell sums its own six
  faces); contact heat only files hot cells in bins a loose piece reaches; a support check waits `STAB_GAP` 0.04 s
  per ms the last one took (0.09–0.4 s). F3 shows gas / therm / fire separately.
- **Many fires at once** (round 13): a fireball heats only the surface cells in its reach (a cell with an open face),
  not the wall behind them; the heat list and per-body heat use `CellMap` (one-multiply hasher); the contact pass
  runs the frame after the rest of its thermal tick; gas mixing and face refresh run on the pool (each cell works out
  what it keeps and sends, gathered after). Smoke volume: puffs are grouped by 8-voxel bricks into separate boxes
  (bricks within two of each other share one, at most `MAX_BOXES` 12), each splatted and shaded a row per task, the
  sun march in 2-voxel steps; a box from last frame with no smoke left is cleared on its own.
- **Charges on people** (round 13): the planting ray checks people before the wall behind; the charge keeps
  (character id, part, local point, local normal), rides that part and goes off 2 cm out from it.

## [simlod] Region LOD for big worlds (Draft, Planned M5–M6; first world-side pieces built 2026-12-05: rockets, far blasts, parked fall — `[bigworld]` phase 6)
Today the whole world is one dense 480×80×512 grid, fully simulated wherever something is active; only frustum culling and
chunked meshing exist. Big maps need the simulation itself to have levels of detail. Every region (a chunk group) is always in
one of three states, with converters between them:

| State | Where | What runs |
|---|---|---|
| Active | bubble around the player (~30–60 m) + anything flagged important | full 5 cm sim, as today |
| Coarse | visible or near but far | summary sim on ~1 m cells |
| Dormant | unloaded | nothing ticks; stores coarse state + timestamp |

- **Coarse cells** hold aggregates instead of 8000 voxels: fuel left, temperature, burning fraction, integrity, water volume,
  gas/smoke output. Rates come from the same `MATERIALS`/`Therm` rows per m³ (heat content, ignition, burn rate) — the
  `[modular]` rule is what makes a coarse twin of every sim possible without special cases.
- **Down-convert** (leaving the bubble): sum voxels into coarse cells. **Up-convert** (entering): carve/char/ignite voxels
  from the coarse fields with a per-region seed — burnt-out cells become char or air, still-burning cells get ignited voxels,
  temperatures seed the fine heat field, partly burnt cells lose fuel at random.
- **Fast-forward** (waking a dormant region): run the coarse sim over the elapsed time in large steps (ms on 1 m cells), then
  up-convert. Far coarse regions also tick at low rate with large steps, so catch-up and far ticking are one code path.
- **Plausible, not exact.** The player can never compare against the full sim; up-conversion only has to agree with what they
  last saw. The region seed keeps revisits stable. Precomputing a final result is just the degenerate case (no interaction
  expected); the coarse sim stays live so far fires can still spread, be doused, or be shot at from range.
- **Coarse forms per thing:** fire/heat/gas/smoke → coarse fields; fluids → volume per cell (back to particles as a settled
  puddle); loose debris → baked into static voxels or an object list; people → bodiless agents (route position, state,
  health — offline A-Life style); structure → per-cell integrity + collapse events (rubble baked as static voxels on up-convert).
- **Far visuals** driven by coarse state: impostor smoke columns, window glow, coarse LOD mesh losing chunks as integrity drops.
- **Budget scheduler:** one per-frame sim budget across regions, ranked by distance, visibility, importance (a marked vault,
  a fire by the van).
- **Order:** sparse/chunked world storage first (it is also the base for streaming, distance LOD meshes and occlusion), then a
  down/up converter per sim, starting with fire/heat (already in real units).
- **Every sim gets a coarse layer (user, 2026-12-12):** fire is the only one built (`coarse.rs`). Wanted, so the world is
  seamless: heat/temperature (hot metal cools, ice melts), smoke + gas (drift with wind, pool), fluids (volume per cell, flow
  downhill, fill basins, douse fire), structural collapse (burnt-through buildings fall offline), reactions (acid, electricity
  grids, radiation), people (schedule agents), vehicles/traffic (lane agents). Each needs a down- and up-converter.
- **Built 2026-12-12 (Phase A step 2):** far heat (`farsim.rs` `FarHeat`: hot/cold cells keep their heat content and
  relax to the world temperature, τ 45 s; back into `Game::heat` on return), far gas and smoke (`FarGas`: 1 m cells of
  litres per species from window moves, side venting and smoke particles; rise/sink, `Game::wind` drift, mixing and
  settling by `GASES` rows; far smoke drawn as puffs within 500 m; pours back into the gas grid), far fluids
  (`FarWater`: runny drops become litres per 1 m column, run off to lower neighbours, evaporate, douse coarse fire, come
  back as drops; thick fluids stay parked drops), far collapse (`collapse.rs`: stored edits by coarse fire and far
  blasts mark a box; it is read chunk by chunk under 1 ms a step into 25 cm blocks, flood-filled from the box floor
  and sides; unreached blocks fall and pile onto what is below). The gas grid and moisture are now re-keyed on window
  moves instead of cleared. Costs (far house fire): far gas ~0.7 ms per 0.5 s tick, collapse ≤ 2.3 ms a step, coarse
  fire tick up to ~12 ms (its `survey` generates untouched chunks — next to budget). Tests: bigworld.rs
  `*_left_behind_*`, `a_slab_whose_legs_burn_away_falls_outside_the_window`; QA `outskirts-far-layers`.
  Not yet: far reactions/electricity/radiation/soft things (still dropped on a move), people and traffic agents.
- **Far smoke fixes (2026-12-12, play-test):** a detached cloud hung over the plain: window moves parked every plume puff
  at full 25 L (a dense lump that took ~4 min to settle) and far smoke barely rose, while its puffs (`fire smoke`,
  lift 1.4) climbed another 30 m. Now: the hand-off scales by the puff's remaining life², rising species climb at
  `rise × PLUME_LIFT` (4) slowing over `PLUME_H` (18 m) and thin with height (`AIR_THIN` 40 s), far cells draw the
  lift-free `far smoke` puff, nearest cells first, and every puff in a big world rides `Game::wind` × 0.8 (rooms keep
  the fixed light drift). Far gas cells below 4 L are dropped, at most 8 000 kept; species shares are gathered per
  destination before the map writes. Cost: a house plume ~8 000 cells, ~4 ms per 0.5 s tick (next: worker or 2 m
  cells).

## [bigworld] City-scale worlds, terrain, lighting, fog (In progress, M4b)
- **Depth (Built 2026-12-23).** The big world goes down to `world::Y_MIN` (-2457.6 m, whole blocks of every size), then
  bedrock; a room's floor stays row 0 (`Layer::floor`, `World::floor()`: ask it, never write `y < 0`). Map heights did not
  move. Raising the land over height 0 instead was tried and dropped: at 2.4 km `f32` positions are too coarse for gravity
  over a substep (a body in the lake no longer floated right). Deep holes will meet the same limit. Test
  `missiles_into_a_titan_crater_keep_digging` (six missiles, 675 m).
Target: whole-city levels (the user's plan). Dense storage cannot hold them: 5 cm voxels are 8000 per m³, so 1 km² × 20 m of
ground is ~1.6e11 voxels. Region LOD for the simulation is `[simlod]`; this section is storage, terrain, rendering and light.

- **Terrain is a function, edits are data.** Heightfield (noise or editor-sculpted) + a layer table (`STRATA`: topsoil → clay →
  rock → ore veins, by depth/noise) generates chunk voxels on demand. Only edited chunks are saved, as diffs.
- **Sparse chunks.** Uniform chunks (all air, all rock) are one value; only surfaces and edits hold voxel data. Integer chunk
  coordinates; floating origin past ~10 km (f32 precision).
- **Detail rings:** near ~60–100 m full 5 cm voxels + full sim (Active); mid 20–40 cm voxel mips, render only; far heightfield
  clipmap mesh + building impostors. Dithered cross-fades between rings. Streaming loads/generates by ring on worker threads.
- **Prefabs.** Buildings and props are `.vox` (MagicaVoxel) or editor-made prefabs with a palette → `MATERIALS` mapping, stamped
  into chunks; each keeps an id for coarse far rendering and region LOD.
- **Occlusion culling** (hi-Z of last frame's depth) once streets of buildings block the view.
- **Lighting, fully dynamic:** cascaded sun shadow maps near, far shadows from heightfield/coarse voxels; GI as camera-centred
  cascades (20 cm → ~80 cm → ~3 m) moving with the player on the existing rolling refresh; far = sky light + coarse AO;
  reflections chain 5 cm → cascades → sky. Physically based sky/atmosphere with time of day; dynamic lights unchanged.
- **Distance fog = aerial perspective + height fog**, not linear: distance fades to blue-grey with a warm tint toward the sun,
  mist pools low; it hides LOD rings, the streaming edge and coarse terrain; view distance is a per-level + settings value.

### Current state (2026-12-13, world rework S1b) — supersedes the window, coarse and far layers below
- **One global world.** `World` (core `world.rs`) is paged: a cell id packs x and z (biased by 2^20) and y (0..2^20);
  each `Layer` holds 16³ pages created on first write. Untouched cells read the layer default: `Def::Const` or
  `Def::Gen` (the store's generator: terrain columns + `Structure::stamp`, `store::gen_box`), cached per layer in a
  sharded page cache (16 MB cap, deterministic so dropping is safe). `World::set` does not mark dirty: callers
  `mark_dirty`; `mark_stab(x, y, z)` queues support boxes. `read_box` / `read_box_with` / `write_box` move whole boxes.
- **Store** (`store.rs`): `world_for()` builds the world from the generator plus edited chunks and marks;
  `write_through(world, chunks)` copies changed chunks to the store every frame (the near mesher and LOD read it) and
  drops copies equal to the generated chunk.
- **Sims are global.** Fire, heat, gas, fluids, bodies, damage, rockets run wherever things happen; there is no window,
  parking or coarse/far layer any more (`coarse.rs`, `farsim.rs`, `collapse.rs` deleted). Stability: `Region::around`
  reads a dense box around each edit (48 cells sideways and down, up to the first open layer, on the pool) and solves
  it; cells still as generated span 48 (`MAX_SPAN`), edited or damaged cells their material's span. Gas: `Paged<T>`
  (8³ pages, `paged.rs`) stepped per cloud box (`GasBox`), unbounded in big worlds with 40 m of sky over a cloud. Smoke:
  global; in big worlds open-air dispersion comes from a sampled sky check, not a box top.
- **Renderer view volume.** The renderer's GPU volumes (GI 20 cm, fog/lamp occupancy 5 cm, reflections, volumetric
  smoke 10 cm) cover 480×80×512 cells from a corner `vo` that follows the player (`window_origin`, 3 chunks of slack
  sideways, 1 up/down); `shift_world` moves them on the GPU and refreshes new chunks within 3 ms a frame. Shaders draw
  in global metres; volume lookups subtract `g.origin` (= `vo` in metres). Big-world voxels are drawn only by the store
  meshers (`near.rs`, `lod.rs`, `ground.rs`); window chunk meshes exist only in the test room. Smoke past the volume's
  grid draws as soft sprites (`SmokeVol::outside`).

### Built so far (2026-12-05, M4b phases 1–2 core)
- **Active window over a sparse store (decision).** The full sim keeps running on the dense `World` grid unchanged; it
  becomes a window over `store.rs` (32³-cell chunks in global cell coordinates, `Uniform(mat)` or `Dense`, only chunks that
  differ from the terrain are stored). `load_window(world, origin)` fills it (shade from global coords),
  `save_window` writes chunks the edit log marked back, dropping copies equal to the generated terrain. No sim code changed.
- `terrain.rs`: `TerrainDesc` (numbers only: hills, river valley, flats, roads with grade, stepped quarry with `strip` so cuts
  expose deeper layers), `STRATA` table (grass 0.1 m → soil → clay → rock), `TerrainDesc::outskirts()` 2 × 2 km. New
  materials 56–60: soil, grass, clay, gravel (grain), asphalt.
- Measured: a 64 × 64 × 64 m block is 64 000 chunks, 4 135 dense (6.5 %) — surface band only. Dense surface for the whole map
  would still be terabytes, so only the near ring is ever voxels; mid/far rings must render from the heightfield.
- Tests: `tests/bigworld.rs` (continuity, strata order, roads/river/quarry, sparsity, window round trip with an unaligned
  origin, restored terrain not stored).
- **Open:** the window is only 4 m tall (NY 80) — buildings need a taller window (window shape becomes a setting, memory
  per preset); `World::set` is a raw setter that skips the edit log (callers mark dirty themselves).

### Built (2026-12-05, M4b phase 3: Outskirts start, streaming window, far terrain)
- **Outskirts start** (`outskirts.rs`, start menu "Outskirts (big world)", headless `outskirts`): `Game::new_outskirts`
  loads the window over the town pad at global (705, 912) m, player on the ground, all tools. `Game::blank` is the shared
  empty-game constructor (the test room builds on it).
- **Window follows the player:** `stream_window` (each step) moves it when the player is > `RECENTRE` 5 m from the
  window centre horizontally, or the feet leave the 0.5–2.2 m band above the window floor. Origins are aligned to render
  chunks (16 cells). `move_window`: save edits → `Store::shift_window` (dense arrays copied in place with their damage
  state, only the new slabs generated, chunks generated and cells written in parallel on the pool) → support costs
  shifted and rechecked only around the new slabs (whole window on vertical moves) → heat/fire/cast/wear maps re-keyed →
  `Game::shift` moves player, bodies, items, lamps, fog boxes, bombs (what leaves the window is dropped). Still dropped on
  a move: gas, moisture, smoke, fluids, particles, people, charges. Measured: ~64 ms sim per move (shift ~20, support
  ~45); a far jump (`gpos`) reloads the whole window (~400 ms).
- **Support from the window floor:** cells at window y = 0 count as resting on what is below (`World::get` already reads
  bedrock under the window); without it the first edit turned the whole terrain loose. No change in the test room.
- **Shade origin:** `World::shade_origin` = window origin, so patterns use global coordinates for edits too (an edited
  cell looks the same after the window moves; shift = fresh load exactly, tested).
- **Far terrain** (`far.rs`): one heightfield mesh to 2.2 km, a tensor grid of one axis list (0.8 m steps near, doubling
  with distance: no T-junction cracks), aligned to render chunks so the window footprint falls on grid lines; quads over
  the window whose ground is in its height band are holes, with 1 m soil skirts on the hole edges (the window has no side
  faces); colours averaged over each near cell (soft road edges), per-pixel grain only within 40 m (moire), flat
  water quads under the river/lake line. Rebuilt on every move (~10 ms). Lit by sun + open-sky ambient: GI blends to
  the hemisphere ambient over the last metre inside the window and outside it.
- **View range per level:** far plane 2.5 km and fog 90 m → 2.2 km in the Outskirts (60 m / 18–42 m in the test room);
  the far plane is passed to the fluid shader in `fog_far.w`.
- **Renderer on a move:** remesh all + GI summary + occupancy (~160 ms), GI bake spread over 7 frames (2 passes each)
  instead of 14 passes in one frame. Total hitch per move ~350 ms (was ~1.1 s). F3 shows a "window" row (origin, moves,
  last move sim + mesh/GI/far ms, stored chunks); headless `winfo`, `winhold` (stop following, for views from above),
  `gpos X Z` (global metres).
- Tests (`tests/bigworld.rs`): start on the ground and supported, window follows a walk keeping the player's global
  position, a crate and a dug pit (also after leaving and coming back), in-place shifts equal fresh loads (5 moves incl.
  vertical and negative).
- **Next:** shift chunk meshes and GI/occupancy textures with the window instead of reloading them (hitch → tens of ms);
  stream ahead on a worker thread; taller window; voxel terrace steps read as dark contour lines on gentle slopes
  (5 cm risers) — consider lighting risers like tops; aerial-perspective fog; buildings and `.vox`.

### Built (2026-12-05, M4b phase 4: carry-over, shifted GPU data, terrain shape, sky)
- **Nothing vanishes on a move:** `Game::shift` returns a `Parked` set (bodies, items, lamps, people, water drops as
  `fluids::Drop`) for what leaves the window; it is kept in global metres in `Outskirts::parked` and `unpark` brings back
  whatever the window covers again (0.3 m inset). Water shifts with the window (`Water::shift`, drains too); smoke,
  blood, particles, debug fires and fire lights shift; people shift with route, threat and part positions. Still reset
  on a move: gas, moisture, reactions, radiation, electricity, soft things. Tested (crate + person + water left
  behind and found again).
- **Smooth-lit natural ground:** `Material::smooth` (soil, grass, clay, gravel, asphalt, sand, snow). For these the
  mesher takes the vertex normal from the occupancy gradient of a 4³ neighbourhood (clamped to the face's side) and AO
  ignores smooth neighbours, so 5 cm terrace steps light like a slope instead of dark contour lines; geometry stays
  voxels. Mesh time ~70 → ~92 ms for a full window.
- **Mountains:** `TerrainDesc::ranges` (ridged-noise ranges along a polyline: amp, width, rock line, snow line) plus rough
  hills faded out on flats (`rough_amp` 5 m at 70 m scale). Above the rock line the surface turns to rock, above the
  snow line snow. Outskirts: north range (380 m, 520 m wide), east spur (260 m), a craggy hill (70 m) west. Far mesh
  blends steep ground (normal y < 0.82) to rock and tints large soft patches (170 m and 41 m noise).
- **Sky and aerial perspective (big world):** `vs_sky`/`fs_sky` draw after opaque geometry (depth LessEqual, no write):
  zenith-to-horizon gradient, sun disc (HDR) with a glow, fbm cloud layer at 1800 m drifting with time. Fog is
  exponential height fog (`big_fog`, density 1/1500, height falloff 1/380) coloured by the sky in that direction, fully
  faded at the far edge, so distant ranges sit blue-grey in haze. Lower afternoon sun; the shadow ortho box is fitted
  around the window.
- **GPU data shifted, not reloaded:** `World::shift_cells` re-indexes the dirty list and marks only fresh chunks and the
  seam row dirty (moves by whole chunks). The renderer moves `GpuChunk`s to their new index with a per-chunk offset
  drawn through one instance per distinct offset (`chunk_off`), remeshes only dirty chunks, shifts the GI summaries
  (`Gi::shift`: summarise only the new slabs, upload, re-bake over frames), reloads occupancy (parallel), rebuilds the
  far mesh (terrain sampled on the pool, ~4 ms). Shifted = fresh-load render (pixel diff mean 0.08).
- **Support seeding:** grounded runs (solid non-loot columns from the window floor up) get cost 0 directly in two
  parallel layer passes; only their frontier is queued. Regional support run ~37 → ~5 ms.
- Measured (RTX 4070): one 96-cell move ~100 ms worst frame (core ~30, mesh ~25, GI ~10, fog ~5, far ~4); was
  ~230–265 ms before this round and ~1.1 s in phase 3's first cut. Steady 190–210 fps at 2560×1369 in the Outskirts.
- **Next:** stream the next slab ahead on a worker so a move only swaps data (hitch → a few ms); smaller, more frequent
  moves; taller window; buildings and `.vox`; time of day.

### Phase 5 (Built 2026-12-05): no stutter, LOD, structures, flight, aerial perspective, open-air smoke
Approach taken from streaming engines (voxel-tools, Distant Horizons, Roxlap): generate and mesh on workers, apply
results under a per-frame budget, let coarse LOD cover anything not loaded yet; the main thread never waits.
- **Async window moves** (`outskirts.rs` `Transition`): a move starts at 3 m off centre. Worker `smokesteel-stream`
  generates the new slabs and the floor row (`Store::prepare`, own scoped threads: the shared pool belongs to the frame).
  The main thread copies the shifted cells into spare arrays 8 layers a step and writes the slabs the same way; worker
  `smokesteel-support` runs the support pass on the finished copy (`Stability::run_mat`, par=false). The swap copies again
  only chunks edited during the move (`World::start_tracking`/`take_touched`) and support regions recomputed meanwhile
  (`Stability::log`), swaps the arrays and shifts maps and entities: ~2 ms. Radiation/electric source scans use the
  parallel `World::find_cells` (was 17–26 ms serial after each move).
- **Renderer:** chunk meshes move with per-chunk offsets; GI and fog textures shift on the GPU
  (`copy_texture_to_texture` through scratch textures); chunks waiting for a mesh are done nearest first in 48-chunk
  batches under a 3 ms budget. The far terrain has no hole: the shader discards it per pixel only in window chunks whose
  ready bit is set (`ready` storage buffer, binding 12, `far_hidden`), so unmeshed chunks show far ground, never a gap.
  Far mesh rebuilt on worker `smokesteel-far` when the window is 10 m from its anchor.
- **Floor:** `World::floor` holds the material just under the window; the mesher meshes y = −1 for the bottom chunks
  so holes show soil, and the window follows the player down (feet band 0.9–3 m).
- **Structures** (`structures.rs`): villages and landmarks from `TerrainDesc::villages`/`landmarks` (data tables),
  built from primitive shapes (box, cylinder, cone, gable; `AIR` carves) in global cells and stamped into
  `Store::generate`/`Terrain::cell`, so they are part of the terrain function and cost nothing until edited. Houses (1–2
  storeys, partitions, windows, door, gable roof shell), steel masts, silos with cone caps, chimneys, a factory hall on
  a 4 m column grid. Builders keep spans inside `MAX_SPAN`; every kind stands when loaded (test). Outskirts: 99
  houses in 9 villages + 11 landmarks, placed in ~1 ms.
- **Far LOD** (`lod.rs`): clusters of 4³ store chunks (6.4 m) holding a structure or an edited chunk. Each chunk is
  reduced once on worker `smokesteel-lod` to an 8³ grid of 20 cm cells (only what stands above the natural ground, so
  the heightfield is not drawn twice; cached); clusters are meshed at 20/40/80 cm by distance (170/520 m, with
  hysteresis), uploaded under 1.5 ms a frame, drawn with the far flag so voxels replace them per pixel. Saved chunks
  (`Store::saved`) are redrawn. Parked bodies, people and items are drawn where they were left.
- **Flight:** N toggles fly; wheel sets speed (×1.25 a step, 1–600 m/s), Shift ×4, Space/C up/down; no collision.
  The player hovers while nothing is loaded under them.
- **Aerial perspective** (`big_fog`): per-channel Rayleigh extinction (blue ~3.5× red) towards a bright blue in-scatter
  plus a thin Mie glare toward the sun, both thinning with height; ridges stay readable as layered blue silhouettes
  instead of greying out. Only the far terrain's edge fades fully into the sky.
- **Open-air smoke:** the smoke volume reaches 16 m (`SMOKE_TOP`), puffs fade out over the top 5 m (and the window's sides
  in a big world) so no edge is seen; over the window top they grow and thin faster; plumes are no longer capped at 3.7 m.
- Measured (RTX 4070, 2560×1369): walking across many moves 0 frames over 16.7 ms (worst ~14.8 ms; was ~180 ms);
  flying ~57 m/s ~80 fps, ~1 % of frames 17–19 ms.
- **Next:** window walls when digging at the window edge (side cells come from the store), collisions when outrunning
  the window in flight, flight frame time (CPU render side), taller window, crater holes in far LOD (only additions are
  drawn), greedy LOD meshes, `.vox` prefabs, time of day.

### Phase 6 (Built 2026-12-05): the world does not wait for the player
User direction (round 6): "the world should not care about the player"; the active window is only the high-detail
simulation zone, and what happens outside it must still happen, coarser but not visibly so. Test case: a rocket fired
far away hits a building outside the window and really damages it.
- **Crash fix:** GI hot boxes are intersected with the grid on a texture shift (a box that left it is dropped); a box
  clamped to a bad size panicked in `encode` ("min > max") after a few hundred metres of travel. New GI bands are zeroed
  with `queue.write_texture` (no CLEAR_TEXTURE feature); fresh probes fall back to the hemisphere, which removed the
  brief black rectangles while flying.
- **Rockets** (`rocket.rs`, tool `RPG`, item 13, `Kind::Launcher`): `Rocket` lives in global metres on `Game`, flies on
  its motor (`ROCKETS` table: launch 70 m/s, 170 m/s² to 250 m/s, 6 s burn, self-destruct at 9 s, 2.5 m/s² sag) and is
  stepped every frame wherever it is. Hit test per step is one DDA (`rocket_cast`): window cells inside the window, the
  sparse store outside it (`Store::cell`), plus loose bodies and people. Near or inside the window it goes off with the
  full `explode`; the stored world outside the window is carved either way (`far_carve` → `Store::edit_box`, same
  `can_break` tiers as near blasts, outer shell one tier weaker), parked bodies in reach are thrown and fall again, and
  far away it shows as a fireball, flash, rising cloud, dust ring and a boom delayed by distance. Far blasts during a
  window move wait in `far_blasts` until the move finishes. Saved chunks redraw in far LOD and far terrain.
- **Puffs** (`rocket::PUFFS` table): soft smoke sprites in global metres, drawn at any distance (`vs_puff`/`fs_puff`:
  lumpy disc lit as a sphere by sun and sky, then the same aerial perspective as the land, back to front). Rocket
  trail: no lift, little growth for 2.6 s (holds its line), then spreads fast and thins with its spread and age (gone
  by ~6 s), riding a light wind. Blast cloud rises; dust ring rolls out; back-blast behind the tube.
- **Gravity everywhere:** parked bodies and items that are not resting fall onto the stored world (edits included) and
  rest (`sim_parked`); the window bottom is no longer an invisible floor (`World::get(y < 0)` returns `floor`, support
  seeds from it), so a crate placed in the air above the window falls.
- **Full-detail ring:** LOD level 0 (new) meshes clusters within `FINE_REACH` (40 m) from their full 5 cm cells, shaded
  like the window (`shade_for`), chunk by chunk; 20/40/80 cm levels beyond. Silos, chimneys and houses above, below or
  beside the 4 m window keep their brick courses and patterns instead of a coarse band. ~1 ms a frame extra when flying
  low over a village.
- **Far terrain shows edits:** `far::column_tops` scans each edited store column for its top solid smooth cell; the far
  mesh uses it for height and material, so craters and mounds show from far away. Far rings snap to global grid lines
  (`axis`), so a rebuild no longer morphs the mountains.
- **Dev run log** (`devlog.rs`): every run writes `logs/run-YYYYMMDD-HHMMSS.log` next to the exe (last 3 kept;
  `--nolog` turns it off; selftest writes `logs-selftest/`): build, system, GPU, settings, input commands, game events,
  level changes, window moves, hitches over 25 ms with the top systems, a once-a-second stat line (fps, worst frame,
  memory working set/peak/private, triangles, GPU, bodies, people, water, smoke, global position, store size, LOD,
  parked), an F3 report every 30 s, GPU validation errors and panics.
- **Next:** roads and ground near the window still come from the 1 m heightfield (jagged next to the voxel road): mesh
  the natural ground at full detail in the same ring; taller window (NY 80 → 160 costs ~2× memory and sim); far
  structural collapse (a blasted house keeps floating parts); far people hurt by far blasts; far blasts carve on the
  main thread (~7 ms for 6 chunks: move to a worker).

### Phase 7 (Built 2026-12-05): no visible detail seams
User direction (round 7): "LOD and detail systems should be not noticeable"; the window box, 5 cm terraces and the
grey-vs-orange shading jump between voxel ground and far terrain were obvious on mountains. Research: smooth voxel games
(Astroneer-style marching cubes with Transvoxel seams, surface nets with skirts) hide LOD by deriving every level from
one surface field and shading all levels the same way.
- **Smoothed natural ground** (`mesh::mesh_grid_soft`): in world chunks and the 5 cm LOD ring, every lattice corner of
  a `smooth` material moves along its 4³ slope normal to where the 4³ solid fraction puts the surface (plane cut of a
  box: s = (f − 0.5)·4·max|n|, clamped ±0.7 cell). Corners touching any non-smooth solid stay put, so walls, props and
  glass are exact and the mesh stays watertight. Rock is now `smooth` (mountains showed hard terraces and AO dots).
  Visual only: collision and simulation stay on the 5 cm cells.
- **No window box:** world-chunk meshing repeats the edge cell past the window's sides and top (`mesh_chunk`), so no cut
  faces; LOD ring clusters do the same for smoothing only (cluster faces unchanged).
- **Overlap band:** the far terrain also draws in the window's top 40 cm (`far_hidden` y < 72), and window GI fades to
  the same open-sky ambient as the far terrain over that band (and the last metre of the sides).
- **Far shadow cascade:** a 2048² sun map over 1.6 km (`SHADOW2_*`, `sun_vp2`, binding 13) holds the far terrain and
  LOD clusters; `shadow()` = min(near map, far map). Inside the window the far lookup starts 3.5 m up the sun ray, so
  the hidden far mesh under the voxels does not shade them.
- **Also:** mouse wheel up = faster flight; a long fall keeps its speed (terminal ~55 m/s) while the window catches up,
  landing on the stored ground instead of hovering (`store_floor`). Test: `a_long_fall_reaches_terminal_speed_and_lands`.
- **Next:** a faint shading line can still show where a slope leaves the 4 m window top; the far heightfield (0.8 m
  steps) and the voxels can differ by ~10 cm there. Black rectangles while flying fast were not reproduced headless.

### Phase 8 (In progress 2026-12-05): hybrid terrain — the window is a hidden compute area
User direction (round 8): the active window must not be visible or noticeable in any way; the ground should work like
Astroneer / Deep Rock Galactic (one smooth surface at every distance), while structures and objects keep 5 cm voxels.
Plan (agreed):
1. **One ground look (built):** natural ground (`smooth` materials, `Surf.c.w = 1`) is coloured by one world-space
   shader texture (`ground_albedo`): integer-hashed 5 cm cell tone and grain in global cells, fading out by pixel size,
   50 cm mottling, 41/170 m patches. Voxel window, 5 cm ring, coarse LOD and far heightfield all pass the plain
   material colour (shade 128) and the material id, so every level looks the same. Globals gained `origin` (window origin,
   global metres). The far terrain's fake steep-rock blend is gone (it disagreed with the real strata).
2. **One ground surface (built):** `ground.rs` + `nets.rs`. All natural ground, near and far, is one surface-nets mesh
   through one density field, cut into a quadtree of tiles around the camera: level `l` = 32×32 cells of 5 cm·2^l
   (0 = 5 cm … 8 = 12.8 m cells, 409.6 m tiles), split while the camera is closer than 3 tile widths, always level 0
   over the voxel window, out to `far::REACH`. Level 0 density = share of ground cells in the 4³ cells around a corner,
   read from the live window (a `WinPatch` copy, only where window chunks were edited), edited store chunks, structures,
   or the terrain function (cell centre below column height); coarser levels use the column height directly over a
   4-cell band (same surface) and sample cells where edits are. Tiles hang 3-cell skirts from open edges (cracks
   between levels); an old tile stays drawn until all tiles replacing it are built. Coarse tiles blend vertex colour over
   the four corner columns (soft road edges) and read the real material where edits are (craters show soil far away).
   Window edits rebuild their level-0 tiles on the main thread the same frame; `Store::saved` keys rebuild every tile
   that reads them. The voxel window and far LOD skip `smooth` cells (`mesh_grid_ex(no_ground)`), and faces of other
   solids against ground stay, so walls meet the smooth ground. Once every wanted tile is built the far heightfield
   draws only its water (`FAR_LAND` flag, `origin.w = 2`). The test room is unchanged (no store, cube ground).
   Cost: ~1–1.5 M ground triangles near the start, ~1 ms GPU; walking 0 frames over 16.7 ms.
3. **Edits anywhere:** digging and blasts carve the store everywhere (already true for rockets); ground rings re-mesh.
4. **Coarse simulation layer** (`[simlod]`, was planned M5–M6, now pulled forward; fire built 2026-12-05,
   `coarse.rs`): burning voxels leaving the window down-convert to 1 m coarse cells holding the burnt and burning
   shares of the cell's flammable voxels (and their mean `fuel`). Every 0.5 s a cell spends burning voxels after their
   fuel's seconds and takes unburnt ones at `SPREAD`; burning cells push ignition progress into neighbours (up 0.35/s,
   side 0.2/s, down 0.08/s at full burn; a cell lights at 1 if it holds fuel). The burnt share is applied to the store
   in a fixed per-voxel hash order (`order`), so far ground/LOD redraw the gaps and revisits agree. Fires on the window
   edge feed the cells past it; when the window covers a cell its voxels in the burning band are lit (spent ones
   cleared) and the full fire takes over. Shown from far: fire-smoke puffs (world space), flames within 90 m, the 6
   nearest as lights. Parked burning bodies keep burning (fuel spent, half-spent voxels light neighbours; mass and
   pieces re-checked on return). Cost ~0.35 ms per frame with a house burning. Still to do: heat (hot cells cool),
   gas/smoke grids, fluids, offline collapse.
   Bodies outside the window collide with the store (`bodies::solid_at`) and stay live until they rest or go 24 m out
   (`STRAY_FAR`); the old copied floor under/around the window (invisible walls, deletion below −3 m) is gone for them.

### Test map: "Outskirts" sandbox (planned)
A new start-menu sandbox next to the current test room, built to exercise all of the above at real scale:
- ~2 × 2 km procedural terrain: hills, a valley with a river/lake, a quarry face (exposed strata), flat land for a town edge.
- Roads linking sparse building clusters of different types and materials: wooden houses, brick terrace, concrete office block,
  steel warehouse/hangar, glass tower, gas station, bank (vault), farm with barn and fields, a few trees/forest patches.
- A MagicaVoxel import spot: a few `.vox` models (building, vehicle, props) placed on the map to prove the import path
  (palette → `MATERIALS` mapping, scale to 5 cm, stamping into chunks).
- Basic editor tools alongside (`[editor]` in-world face first): noclip fly, place/move/delete prefabs and `.vox` models,
  voxel brush/box/carve with any material, terrain raise/lower/flatten/paint, light placement, undo. Storage format for
  levels and prefabs is decided later, at the per-project stage (still tech testing).
- Purpose: streaming and ring LOD, sparse storage memory, region LOD (light a house fire and drive/walk away and back),
  cascaded shadows, GI cascades, time of day, distance fog hiding the edge; F3 rows for streaming, chunk counts, memory.
- Done when: walk/fly the full map at a steady frame rate, no visible pop past the fog, edits persist when you leave and return,
  a fire left burning far away is consistent on return.

### Game needs that shape M4b (user, 2026-12-05)
- **Vehicles: yes.** Streaming must stay ahead of a car (60+ km/h ≈ 17 m/s): load rings by speed and heading, bigger mid ring,
  far detail has to look right because it is seen moving. Vehicles are voxel bodies on wheels with suspension.
- **NPCs: yes, crowds and traffic.** Far people/cars are bodiless agents on routes (`[simlod]`); full voxel characters only in
  the Active ring; a crowd budget per ring.
- **Weather: yes.** Rain/snow/wind/storms as a world system feeding existing sims: moisture (wet materials, douses fire),
  puddles, wind into gas/smoke/fire/cloth, lightning as an ignition source; drives atmosphere and fog density.
- **Low-end first: support the widest range of PCs.** Every big-world feature gets a cheap path and a preset: smaller full-
  detail ring (~32 m on Low), earlier coarse rings, closer fog, GI cascades off or one coarse level, shadow cascades 1–2,
  half-res volumetrics. Proposed minimum: GTX 1060 / Steam Deck class at 1080p (720p on Deck), 30–60 fps; F3 must show cost per
  ring. Test with a forced Low preset and a capped resolution in headless benches.
- **Test `.vox` models:** Claude generates its own (house, car, props) — no outside assets.

### World rework R1 + R2 (Built 2026-12-13, `docs/WORLD-REWORK.md`)
- **Look:** flat facets (user's P0 pick). Solids are surface nets through each cell's fill (`pmesh.rs` + `nets::mesh_ex`),
  quads of non-ground materials drawn as flat facets; glass and ice stay cube faces (flat panes), bedrock its own pass.
  Fill: wood thins as it chars, acid progress and melting latent heat lower it. Console/headless `mstyle 0|1|2`.
- **Closed pieces:** the mesher makes a face from a cell towards +x/+y/+z only (the neighbour chunk owns the rest), so
  a standalone grid (loose piece, door, part: `mesh::mesh_grid`) is meshed with one cell of air around it, else its
  low-side faces were missing (balls, crates and blocks showed their insides, 2026-12-14).
- **Apart materials** (`Material.apart`, loot: cash, jewels, gold): each is meshed in a surface pass of its own, so a
  bundle lying on a table stays a separate bundle instead of melting into the wood.
- **No box seams:** a window chunk reads 2 cells past its edge (`mesh::Outside`: window, floor row, else the store, one
  terrain column per x/z), far clusters read their neighbour chunks (`lod.rs` `gather`), so a surface carries on across
  the window's and clusters' edges instead of closing there. Walls carry on below the ground line (natural ground counts
  as air for them) so no crack shows at their foot. Far meshes hide 6 mm inside drawn window chunks (overlap, no
  hairline gap).
- **Far levels** (20/40/80 cm) are the same surface (slopes, not stairs) with the near materials; a cluster's new mesh
  cross-fades with the old over 0.35 s (dithered, complementary pixels; fade in `emis.x` of the far instance).
- **Light without the box** (`occ.rs`): 20 cm occupancy of the whole world (store chunks cached; ground by column
  height, structures sampled 2³ per cell; the live window where read). Each vertex casts 10 rays (0.25–2.4 m), the
  result multiplies its AO; window chunks (`WORLD` instance flag), far clusters and ground tiles take open-sky ambient
  times that, never the window's GI probes. Edits re-mesh the 26 chunks around soon after. GI still runs for loose
  bodies, people, glass and eye adaptation. Small levels (no store) keep GI as before.

### World rework S1a: the store is what is drawn (Built 2026-12-13, `docs/WORLD-REWORK.md`)
- **Write-through:** every frame the window's changed render chunks go into the store (`Store::write_through`):
  material into the edited chunks, burn and crack into per-chunk `Marks` (only chunks that have any). Store chunks are
  `Arc` shared, so a snapshot for a worker is a reference count. The changed render chunks are grouped by store chunk
  and each store chunk is compared and rebuilt once, in parallel (`pool::par_each`: one heavy item per task); a store
  chunk not edited before is read from the terrain once and reused as the "same as generated?" reference.
  `apply_marks` puts marks back when the window loads
  or moves. `save_window` on a move now writes nothing already written through.
- **Surfaces first** (`near.rs` + `segments::shell`, built 2026-12-23): in buildings 16 m or more across, chunks that no outside air
  reaches sleep. A building slice (51 m tall) is flooded once on 20 cm cells by a worker: open sky, then `SHELL_DEEP` 8 m in through
  openings (without the limit a lobby's stairs opened the whole slice). Slices within 60 m are worked out ahead, nearest first.
  Rooms wake within `ROOMS` 10 m of the camera, on its floor when it is indoors, or for good where damage falls within 3 chunks.
  Panes before sleeping rooms show the far windows' shaded room (`fluid.wgsl` `glass_shade`): past 4.5-7 m, where what shows
  behind lies past the made rooms, or everywhere while the rooms load; past 12 m they cast shadow (else the sun shone through
  empty floors). Measured 4 m off the tallest tower: 1,086 chunks / 439 MB instead of 3,028 / 1,053, first load queue 1,730
  instead of 23,320, GPU 5.8 instead of 7.3 ms; a 30 m jump up its face is loaded in under 120 frames instead of over 200.
  Street level and houses gain little (most chunks there are seen from outside). Not covered: the simulation window still
  loads whole.
- **Near mesher** (`near.rs`): in a big world every store chunk within `FINE_REACH` (40 m) that a structure reaches
  or an edit touched is meshed at 5 cm from the store (structures, then terrain, edited chunks as stored, marks for
  char and cracks, the live fill of cells the simulation is thinning), with the baked sky light, on its own worker.
  An edit re-meshes its chunk the next frame or two, no fade; a material change re-meshes the 26 around it 0.4 s later
  for their sky light. The window's own chunk meshes are no longer drawn in a big world (`mesh::MESH_WINDOW` only for
  `mtime`). The first frame after a load is meshed on all cores (`Near::prime`, ~0.3 s at the village).
- **Far LOD** has no level 0 any more: it builds 20 cm meshes for the clusters inside 40 m too, so they are ready when
  the camera walks away. Per cluster the renderer cross-fades near ↔ far (dithered, 0.35 s) once every chunk of it is
  meshed; a far rebuild after an edit at the same level replaces the mesh without a fade.
- Near chunks cast into both sun shadow cascades; near glass is drawn in the glass pass (transparent at every near
  distance). Dynamic light boxes are not clipped to the window in a big world (past it they are unshadowed).
- **Still in the window (S2/S3):** the simulations (fire spread and char only inside it, heat, gas, water, collapse),
  GI probes, reflections, light shadow tracing, ground-tile craters.

## [netplan] Multiplayer (Locked 2026-12-05: multiplayer-ready now, host-authoritative co-op later)
User wants the option for some games, knows multiplayer is hard. Decision: build every system multiplayer-ready from M4b on
(the "ready now" list below is a rule for new code); real networking is its own milestone after the first single-player game.
Options weighed:
- **Lockstep** (every machine runs the full sim, only inputs sent): smallest bandwidth, but the whole sim must be bit-identical
  across machines (threads, float order, timing budgets) and a late joiner needs a full world snapshot. Too brittle for this sim.
- **Host-authoritative hybrid (recommended if built):** one player hosts and runs the real sim; clients receive what matters —
  voxel edit diffs, body/vehicle/character state, fire/heat cells, coarse fluid volumes — and run cosmetic sims (smoke,
  particles, splashes) locally from seeded sources. Clients predict their own movement and vehicle; everything else is
  interpolated. Co-op 2–8 players, no dedicated servers needed.
- **Multiplayer-ready now (cheap, useful anyway):** player input → commands into `Game::step` (replays, bots, tests); many
  players in `Game`; fixed-rate sim tick (PERFORMANCE plan item 1); stable ids for every entity (bodies already); every world
  change through one edit log (same diffs serve undo, saves, streaming and the network); seeded randomness, no wall-clock
  inside rules (today `Instant` drives some cost-based staggering — move to tick counts); gameplay state kept apart from
  cosmetic state. Estimated +5–10 % on the rounds it touches.
- **Built (2026-12-05):** `input.rs` — `Cmd`, `Game::apply(player, cmd)` (the app sends all input this way), tick-stamped
  recording + `replay_tick`, `state_hash` (gameplay state only); `Game::tick`/`seed`; world edit log (`take_edits`,
  `is_edited`, `clear_edits`); support-check pacing by columns covered, not wall-clock. `tests/determinism.rs`: a recorded
  session with a blast replays to the same hashes. **Still open:** fixed-rate tick with render interpolation (the
  step still takes the frame's dt, so replays only match at equal dt); more than one player in `Game`.
- **Real networking later** as its own milestone after the first single-player game: transport, lobby/join, replication,
  prediction, desync/lag testing. Roughly the size of M4b (several long rounds); PvP (anti-cheat, competitive prediction)
  is far more and not planned.

## [editor] Engine, editor and projects (Draft)
Decisions from the 2026-12-05 discussion with the user:
- **Layers, one exe:** core (sim) → runtime (render, streaming, audio, input, loading) → game modules → editor. Shipped game =
  exe + packed project, editor off.
- **Projects own their data** (like other engines): each game is a folder with its own levels, prefabs, tables (materials,
  fluids, items, roles, tools… moved out of Rust constants into data files with hot reload), logic and assets. A new project
  starts by copying a template's tables; nothing is shared afterwards.
- **One editor, two faces, same tools and same undo:**
  - *In-world (Gmod-style):* walk or noclip-fly in first person, radial tool menu, tool gun for place/weld/carve/paint/props,
    spawn menu, physics on the whole time. For playing around and quick building.
  - *Workbench (proper tools):* a key toggles docked panels — outliner, inspector, tables, terrain, logic graph, prefab editor,
    asset browser — with a free camera, snapping, gizmos, multi-select. For making games.
  - Play / pause / step and "keep the sim result into the level" from either face.
- **Custom logic without programming** (the user does not write code), three tiers:
  1. *Logic blocks* in the editor: When (event) → If (conditions) → Do (actions), plus variables and timers. Covers most
     mission logic (alarm, objectives, police, doors, spawns, win/lose).
  2. *Scripts* (Rhai or Lua, embedded) for anything the blocks can't say; the user asks Claude, Claude writes the script into the
     project; it hot-reloads and shows up in the editor as a new block/component with editable fields.
  3. *Rust game modules* for heavy or engine-level behaviour (new vehicle physics, a new sim); Claude writes them.
  Every tier exposes its knobs as table fields, so the user tunes numbers, never code.
- **How each kind of content gets made (2026-12-12 brainstorm, nothing decided):**
  - *Structures:* hand-built with in-world brushes/sheets/hinges; MagicaVoxel `.vox` import with palette → material rows;
    procedural (`[procgen]`); "keep the sim result" bakes a blown-up state into the level.
  - *Objects:* prefabs = voxels + behaviour components (hinge, lock, loot, container, light, item, breakable) as inspector fields.
  - *Characters:* per-bone voxel parts (MagicaVoxel or a small character editor), interior auto-filled with flesh; outfits are
    swappable parts + tissue rows; roles stay data.
  - *Rigging:* rigid parts on bones, no skin weights; the rig is the bone table (joint, limits).
  - *Animation:* three blended sources — procedural wave clips (now), keyframed pose editor with gizmos + timeline, imported
    mocap (BVH/glTF, Mixamo) retargeted to our bones; physics on top (ragdoll, active ragdoll get-up).
  - *Systems:* table rows; tables move from Rust constants to hot-reloaded project data; new sims are Claude-written modules.
  - *Missions:* logic blocks (When/If/Do, variables, timers) + zones, spawners, objective markers; scripts for the rest.
  - Open questions for the user: MagicaVoxel or Blender? bought mocap or hand-keyed animation?

## [procgen] Procedural generators as editable bases (Idea, 2026-12-12)
Goal: generators are not only scatter tools but the starting point of unique hand-tuned content — generate the base with the
needed layers, then edit, instead of building from scratch.
- **Layer stack per area:** generator layer (seed + settings) → override layer (hand edits stored as diffs on the edit log) →
  pins (locked things survive reseeding). Changing a setting or seed regenerates underneath and keeps edits (Houdini-like).
- **Constraint mode:** describe what the story needs ("bank, vault on the ground floor, 2 entrances, back alley") → several
  candidates → pick → edit.
- **Domains:** world (terrain/strata → biomes → rivers → roads → plots); nature (scatter by biome/slope/height; trees grown as
  voxel branches so they burn and fall); buildings (footprint → floors → rooms → facade/interior from style kits, real layered
  materials so destruction works); cars (chassis template + parts + tuning numbers); characters (body params + outfit parts +
  role); objects (furniture/prop kits with variation rules); weather (climate + timeline, drives the sim, see `[weather]`).
- Existing seeds of this: `terrain.rs` (TerrainDesc + STRATA), `structures.rs` (villages, landmarks), `outskirts.rs`.

## [batch13] Next batch: tools, buildings, living world, weapons, car (Planned 2026-12-18, user agreed)
Order: 1 draw-call merging → 2 data tables into project files → 3 edit mode v1 → 4 building generator v1 → 5 vegetation
→ 6 street/city-block generator + building LODs → 7 NPC routine layer.
Steps 1–4 built 2026-12-18 (`[project]`, `[editmode]`, `[buildings]`). Step 1: shared mesh pools + multi-draw indirect, far-cascade culling (PERFORMANCE "Draw-call merging"). Weapons and the car slot in after step 4 (they
stress-test the buildings): flamethrower, remote charges, jeep.
- **Edit mode v1 (in-world face first):** every edit is a command (undo/redo, replay, MP-ready); noclip fly, sim paused or
  running; brushes box/sphere/line fill+carve with material picker, paint, smooth, extrude, wall/floor drag, mirror/rotate;
  region select + gizmo → copy/paste/prefab (voxels + behaviour parts); terrain raise/lower/flatten/smooth/paint; generator
  placer with an inspector panel. Level = generator settings + edit diffs in a project folder. Workbench panels later.
- **Building generator v1:** `BUILDINGS` table rows, one pipeline: plot → footprint → floors → structure (columns, slabs,
  walls as real material layers) → rooms → doors/windows/stairs → facade → props. First types: house, **apartment tower
  20–30 floors** (user: test how a skyscraper collapses), shop, bank. A building = object with seed + settings; changing them
  regenerates underneath and keeps hand edits (override layer) and pins. Generated on demand through the page cache.
- **Weapons:** flamethrower (stream of burning fuel through the existing fluid/fire/heat rules; a `FLUIDS` row + a tool row);
  remote charges (place many, detonate one/all/in a timed chain from a detonator; shaped vs bulk charge as numbers) for
  controlled demolition of any building.
- **Jeep:** arcade raycast-wheel vehicle (suspension springs per wheel against the voxel world, grip curves, anti-roll,
  air control, self-righting), smooth on rough terrain and rubble; one rigid body, damage later. Numbers in a `VEHICLES` row.

## [batch14] Grand scale: block hierarchy for every sim (Planned 2026-12-18, user agreed; working through all 8)
Goal: worlds of any size (5 km towers, skyscraper cities, meteor storms, mega missiles) can be built, broken, flooded
and lived in at ≥ 60 fps, no frame over 33 ms, on weak machines. Cause today: every system works at 5 cm everywhere,
so cost follows size (a 25-floor tower: 46.6 M cells, ~9 s stall). Fix: one block hierarchy with no top size — things
split into small blocks only where something happens near the player and stay huge blocks (up to km) where calm or
far; the budget picks the block size, so load changes how finely far things break, never the frame rate.
1. No hovering (built 2026-12-18): a piece rests only on something (`Game::has_support`: world or a piece just under
   its lowest samples); over the awake cap an unsupported slow piece drops and settles instead of freezing in mid-air
   (the floating tower chunk of play-test 2026-12-18); each resting piece is re-checked every `AUDIT_TICKS` (16) and
   wakes when nothing holds it (`wake_unsupported`, count `prof_hover`); `drop_and_settle` searches down in 30 m steps
   to 1.9 km. Metric `hovering` (must be 0); stress row `tower-heavy`. Test `a_resting_piece_whose_support_goes_falls`.
2. Research (`docs/RESEARCH-SCALE.md`) and support on bricks (built 2026-12-18, `[blocks]`). `LIMITS` table (every cap
   and block size per distance band, F3 shows hits) moves to step 3, where the caps change.
3. Coarse destruction (built 2026-12-18, `[coarse]`): support on blocks up to 819 m, coarse pieces (cells up to 51 m),
   mega missiles (50 / 150 / 400 m holes), coarse pieces break on landing; stress rows `km-tower`, `giga-tower`.
   `LIMITS` table moves to step 4 with the map-size caps; far LOD of km towers builds slowly (step 4).
4. Dense skyscraper districts and meteor storm (built 2026-12-18, `[districts]`, `[standin]`): a 900 m downtown in
   Outskirts (704 buildings, 33 skyscrapers to a 1 km supertall), stand-ins draw tall structures past 160 m, LOD and
   near reach adapt to the load; meteor storm call (40 big meteors, 30 m holes). The world was already ±52 km wide and
   52 km high. Not built (moved on, time-boxed): `LIMITS` table (to the step that next changes caps); each big meteor
   still stalls 45–160 ms (hole + shell on the main thread: next, on a worker).
5. Research and water (built 2026-12-18, `docs/RESEARCH-SCALE.md` water; `[water]`): the columns already are
   distance-adaptive tall cells (1–16 m, unbounded depth). Fixed the jagged, vanishing crater fill: the columns' focus
   went stale while idle, so a pour 25 m away made 16 m columns (a film that dried); now fine pages beside the player,
   a crater keeps 4.6 of 5 m³ as one smooth pool (test `poured_particles_keep_their_water_after_the_player_moved`).
   Falls: water running over a drop ≥ 1 m (a roof, a floor's edge, a crater lip) was a white curtain on the column face (now `[playtest5]`),
   inside a page and across page borders (`cols.rs` `curtains`). Not built (time-boxed): layered pages (water on a
   floor above other water; a ground flood under a wet floor) — design in the research note.
6. Fire, smoke, gas, heat on the hierarchy (measured 2026-12-18): already coarse where it counts — far fires resolved
   with stand-in plumes, hidden ones fast-forwarded, 1 m block fires, 30 cm burn zones on pieces, 2 m fire clocks,
   warm air on 1.6 m cells, fire exhaust as puff columns (never grid gas). Downtown towers do not burn (concrete,
   steel, glass, no furniture). A village fire lit at 20 points: frame 11.5 / 31 ms, fire 1.3 ms; its spike was ~50
   block fires lit at once (107 ms): now at most `BLOCKS_PER_PASS` 6 a pass (frame 10.4 / 25 ms, fire 0.9 ms; stress
   `village-fire`). Tried and reverted: fire ticks 3× as often with a third of the cells (fixed costs per tick:
   worse). Open: a fire tick over budget is ~11 ms every sixth frame (4000 cells at ~2.7 µs); forests (step 8).
7. Editor controls + procgen gallery (done 2026-12-18, experimental, thin): B is build mode (F2 too), the tool shop
   moved to T. The cursor is free and aims (ray through it); hold right mouse to look, WASD fly; left click applies, held
   it paints a stroke (brush / ground / extrude repeat where the aim moves, one undo step each), Ctrl+left the
   opposite; Box and Select drag (press → release). No game HUD or tool in hand. Building tool: "Gallery" places every
   kind × 4 seeds in rows at the aim (towers cut to 40 floors), "Clear gallery" removes them. QA `outskirts-buildmode`.
8. Flamethrower, remote charges, jeep, vegetation, NPC routines (`[batch13]`, `[density]`).
   - Flamethrower (built 2026-12-18): tool row 17 (`tools::FLAMER`, item 20), a particle-gun jet of `fluid::NAPALM`
     (`sandbox::FLAMER_EMIT`, 420/s at 17 m/s). New fluid column `burn` (s): a burning particle's heat is held at `t0`
     (900 °C) so it lights what it lies on by the usual contact rule, smokes a little, and is gone after `burn` (7 s);
     burning fuel never joins the water columns. Test `napalm_lights_wood_then_burns_out`, QA
     `outskirts-flamethrower`, stress `flamethrower` (11.1 / 16.1 ms).
   - Remote charges (built 2026-12-18): tool row 18 (`tools::REMOTE`, item 21). Planted like the breaching charge but
     with no fuse (`Charge::remote` = its `actions::REMOTE_SIZES` row, picked in the radial menu: breaching 1 m,
     demolition 2.5 m, building charge 5 m); R sets every armed one off in planting order, `REMOTE_CHAIN_S` (0.2 s)
     apart. `tools::can_break` lists blast tools by index (the new tool first only broke glass: fixed; a table column
     would be better). Blasts ≥ `BIG_BLAST_R` (2.5 m) in a big world clear their inside as block voids
     (`void_sphere`) and their underground half as a terrain scar, the cell pass only cuts the rim and the building
     (a 5 m charge at a wall's foot carved ~4 M cells, ~250 ms; now ~160 ms, measured while the user played: still
     over budget, open with the big-hole-on-a-worker item). Test `remote_charges_wait_then_go_off_in_order`, QA
     `outskirts-remote-charges`, stress `tower-demolition` (26 building charges round and inside the plaza tower).
     Found: the tower stays up on what is left of its base: support is connectivity and span (`stability.rs`), not
     load, so a few columns hold 25 floors. Load-based crushing is a follow-up. Measured quiet (2026-12-18, stress
     `tower-demolition`, 26 building charges): 30 ms avg, 406 ms worst; each 5 m charge's `blast_carve` 139 ms avg
     (184 max: it walks ~4M 5 cm cells, building cells are not voided like terrain), `stab_fill` up to 1.4 s on the
     worker and `stab_solve` up to 182 ms in a frame. Open: void building cells at block level for big blasts,
     coarse stability first for big regions.
   - Jeep (built 2026-12-18, core `vehicle.rs`, `VEHICLES` row): one rigid chassis box; four wheels are rays down
     from their mounts against the world and loose pieces (spring + damper + anti-roll), tyres push along their
     heading (4WD engine, brakes, handbrake on the rear) and kill sideways slip up to a friction limit; steering lock
     eases off with speed; tyre forces act nearer the centre of mass (`roll_cut` 0.8: hard cornering at 28 m/s
     rolled it); chassis corners push out of what they hit; air control; rights itself when on its side, roof or
     hung on its belly. E gets in/out, chase camera orbits with the mouse, blasts throw it. Two park by the start of
     Outskirts; headless `jeep X Z [YAW]`, metrics `vehicles`, `driving`, `vehicle_speed|up|wheels|x|z`. Test
     `the_jeep_parks_drives_and_lets_you_out`, QA `outskirts-jeep` (25 cm curbs at speed). Not yet: collision with
     people and loose pieces (they pass through), damage, sound.
   - Vegetation, first cut (built 2026-12-18, core `vegetation.rs`, `PLANTS` rows oak, pine, bush, shrub): seeded
     scatter per 64 m tile (a jittered grid per row, density per 1000 m²), only on grass (not road, water, slopes
     past the row's limit, or under a structure), kept within `VEG_R` 320 m of the player (2 tiles made a tick,
     nearest first), nothing stored but the ids of plants a blast cleared. Drawn as instances (trunk cylinders,
     crown balls, conifer cones) cached per `Vegetation::version`, three draw calls. Blasts clear plants in reach
     (chips of leaves); the instances stay resident in the instance buffer (uploaded only when tiles change),
     bushes are one ball past 60 m, gone past 220 m (shrubs 120 m), and cast no shadow: +0.6 ms on the Outskirts
     walk (9.0 → 9.6 ms, measured against the pre-step-8 build). Test `plants_grow_on_grass_and_blasts_clear_them`. Not yet: grass blades (GPU), impostors
     past 320 m, trees as voxels when touched, burning trees. Off after the 2026-12-22 play-test (looked bad), redrawn and on again the same day (`[density]`):
     `Vegetation::on`, console and headless `veg [on|off]`.
   - Play-test 2026-12-22, investigated, not fixed yet: (1) skyscrapers near the player load about two floors at a time.
     Play log: far LOD built 32 clusters/s downtown (up to 320/s elsewhere) = one `LEVEL_BATCH` a second, frames fine.
     Cause: `occ.rs` `build` and `near.rs` `mesh_key` call `Structure::cell` for every cell, which walks the whole 64-cell
     height band: 348 shapes on average (max 1213) where 4.3 reach the chunk (counted over the downtown's towers).
     `lod.rs` `reduce` already stamps instead; these two do not. A batch is also shown only when all of it is done.
     Trial 2026-12-22 (stamping in both, reverted): LOD batch 4100 → 130 ms, near reach whole within 5 s instead of
     over 20 s. But the fast load shows what the slow one hid: a far cluster's mesh is ~0.8 MB (20 cm surface nets, flat
     walls not merged, interiors included) and nothing caps them. Standing at (640, 2540): 602 → 3983 clusters in 20 s
     and still growing, LOD meshes 0.4 → 3.2 GB, GPU 8.7 → 18.8 ms; left alone it filled 11.5 GB VRAM. So the
     `[districts]` numbers timed a mostly unloaded city (346 clusters), and `ready` can stop before LOD is done.
     The lookup fix must land together with small meshes (merged flat faces, outside only) and a mesh memory cap.
     (2) Jeep stutter: `present.rs` `Snap` blends the camera but not `vehicles`, so the jeep is drawn at tick
     positions under a blended camera (up to 0.5 m apart at 30 m/s); the chase camera also follows every suspension move.
     Both fixed 2026-12-22: slices and caps (`[slices]`), vehicles blended between ticks with a softer chase camera.
   - NPC routines, first cut (built 2026-12-18, core `routines.rs`, `ROUTINES` rows office worker, shopkeeper,
     retiree): houses and apartment buildings get residents (2 a house, more by floors), each a workplace (a shop,
     bank, office or skyscraper within 300 m, else a spot 150–250 m out of town). Where someone is is a closed-form
     function of the hour: home or work → inside, not drawn; commute → walking the streets between the doors (x then
     z, each leaving at their own moment, arriving by the window's end); stroll → a loop round home. Nothing is
     stepped per person: only people outdoors within 260 m are placed each tick (boxes + a ball, two draws). A blast
     kills residents outdoors in reach and sends those nearby (inside too: the alarm) running for 20 s. Test
     `residents_follow_the_clock_and_flee_blasts` (1180 residents, 0 out at 3 h, 423 at 7.8 h), QA `outskirts-life`.
     Not yet: near people promoted to full `character.rs` people, sidewalk/lane graphs, traffic, lit windows at night.
   - Day–night cycle (2026-12-18, user ask): `Weather::day_min` real minutes per game day (`DAY_MIN` 24 in the
     playing game, 0 = stopped in tests and headless scripts) moves `weather.now.hour` (and the target) each tick; the
     sun, moon and sky already follow the hour, and the routines read it. Weather tab: run/stop, day length, hour
     now; console `weather day MIN|stop`, headless `clock H`.

## [blocks] Support on bricks (Built 2026-12-18, batch 14 step 2; `coarse.rs`)
- Big world only. Before the 5 cm support solve, `Coarse::find` floods **bricks** (16³ cells, one page, 0.8 m) from
  the changed boxes: bricks within 16 cells of a change are split into their cell-connected parts (exact bonds: cells
  touching across a face); every other brick is one node, solid / anchored, read without generating pages — a stored
  page exactly, else terrain samples (anchor below the ground) and samples inside each structure shape overlapping it
  (`Structure::prims_in`, height bands; `Layer::gen_cell` reads one generated cell). Far bonds are generous (two solid
  bricks side by side hold). The flood goes down first; a part that reaches an anchor stands; a component that cannot
  is detached at once (all its cells). Cached far bricks reset when structures or scars change
  (`Terrain::version`); stored-page bricks are always read fresh. Over `MAX_NODES` (2 M) counts as standing (levels
  above bricks come with km towers, step 3).
- The 5 cm solve then covers only the change's reach (box ± `MAX_SPAN`+2, no climb to the first all-air layer):
  `SnapSrc::take(.., bounded)`. Spans and small pieces stay its job.
- Measured (test `a_tower_cut_at_its_base_comes_down`, 25 floors, 46.8 M cells): falls after 5 ticks instead of 26;
  finding it ~0.8 s instead of 6.5 s (still reading every cell of the falling part — pieces of blocks, step 3, remove
  that); the detach of 46.8 M cells is the other 2.3 s. Timers `stab_coarse`, `stab_fill`, `stab_solve` (TDBG).

## [coarse] Blocks, coarse pieces, mega missiles (Built 2026-12-18, batch 14 step 3; `coarse.rs`)
- Blocks: level l is 4^l bricks a side (l ≤ `MAX_L` 5: 0.8, 3.2, 12.8, 51, 205, 819 m). The support flood
  (`Coarse::find`) uses the biggest block whose box is ≥ `NEAR`·side from every change (2:1 balance), bricks and split
  bricks next to it; a block is solid if a structure shape or a stored page is in it, anchored below the ground.
- Break-off: a component under `COARSE_FROM` (3 M cells) detaches cell by cell as before; a bigger one becomes a
  **coarse piece** (`Body::scale` = world cells per grid cell, doubled until the grid ≤ 1.5 M cells): stored pages read
  exactly, shapes rasterised per block, then its blocks become **voids** in the generator (`Terrain::voids`, air from
  then on; `store.generate`, `gen_box`, far LOD all skip them). Mass and inertia count world cells (`cell_w`).
- Coarse pieces: contacts ask block occupancy first (`Coarse::maybe_solid_at`, block size ≈ the piece's cell; ≥ 0.8 m
  cells collide on blocks alone), so a fall never makes pages; settling skips empty bricks (`drop_gap`); a landing
  breaks them on their grid (`impact_fracture`), at most `COARSE_PIECES` (48) coarse pieces at once.
- Mega missiles: `BIG` rows with `air_r` (Mega 50 m, Tower breaker 150 m, Titan 400 m; launcher rows in `ROCKETS`
  with `big`). `Game::void_sphere` voids the biggest blocks inside the sphere (rim no finer than r/8, and 3.2 m blocks
  from a 10 m hole up: a 20 m hole on bricks took 100–270 ms in the downtown), clears stored
  pages there, then floods from the shell (top-down: only blocks that hold something) and breaks off what hangs.
- Measured: 1 km tower holed by a tower breaker: event 17 ms (was 161: shell seeds asked one by one), ticks after
  ≤ 34 ms; 4.5 km tower holed by a titan at 2.2 km: event ~26 ms, worst frame 9 ms (far LOD forgets whole clusters on
  the worker: 87 → 6 ms). Tests `a_one_km_tower_cut_in_the_middle_falls`, `a_five_km_tower_…`,
  `a_mega_missile_holes_a_one_km_tower`, `a_titan_missile_holes_a_five_km_tower`. Headless `tower FLOORS X Z [SEED]`,
  `pieces`, `hovers`; metrics `coarse`, `voids`.
- Not yet: far LOD of km towers (20–80 cm only; a 1 km tower takes ~15 s to appear from afar), coarse pieces' looks
  (blocky at scale 32), coarse water/fire on them (steps 5–6). Flaky: `tower-heavy` left one piece hovering in 2 of 4
  suite runs, never alone (time-boxed).

## [districts] Dense districts (Built 2026-12-18, batch 14 step 4; `structures.rs`, `buildings.rs`)
- `TerrainDesc::districts`: a box cut into blocks (`block` m + `street` m) on flattened ground; `district_plans` picks
  one layout per block from its hash: the centre block holds the supertall (`top` floors), others 4 skyscrapers, 6
  offices, 3 apartment blocks, or 7 × 7 = 49 small lots (house, shop, bank, low tower); floors grow toward the centre.
  New `BUILDINGS` rows: skyscraper (60–160 floors), office (15–45), apartment block (8–18 floors, 50–96 m long).
  Plans are generated on the pool (814 structures, 540k shapes, 11 ms); `store.generate` stamps whole chunks.
- Outskirts downtown: (200, 2150)–(1096, 3046), blocks 112 m, streets 16 m, supertall 280 floors (~1 km), reached by a
  road from the town. Test `the_downtown_has_a_supertall_skyscrapers_and_fifty_lot_blocks`.
- Frames: offices and skyscrapers use a 2.4 m column grid (at 4.8 m the slab between columns is beyond concrete's
  span: loose in the support check); cores keep their floors with a stairwell opening and a wall between the flights.
  The stair flights that read loose above ~25 floors are fixed since 2026-12-22 (`[buildings]`).
- Measured (stress rows): `downtown` avg 8.5 / worst 14 ms, 2.7 GB; `downtown-fly` 8.4 / 13; `skyscraper-mega` 11 /
  18–31; `meteor-storm` 17–19 / 160–190 (over target: the hole and shell search of each meteor run on the main
  thread, 45–160 ms; next: on a worker).

## [standin] Stand-ins for tall structures (Built 2026-12-18, batch 14 step 4; `standin.rs`)
- A structure ≥ `TALL_M` (40 m) is drawn past `STANDIN_M` (160 m) as its stand-in: its solid shapes (massing only,
  no interiors) rasterised at 1.6 m cells, cut into 51 m segments (each its own mesh, frustum-culled, in the shadow
  pass), built on a worker (`BATCH` a request), uploaded within 1 ms a frame. Voided blocks and big-event scars show
  (rebuilt when a change touches it). 431 segments for the downtown: 242 MB.
- Far LOD builds clusters of tall structures only within `TALL_REACH` (190 m); clusters past it are dropped every
  30 frames. LOD picks work from a sorted list rebuilt when the camera moves 16 m (the nearest 64 batches kept).
- The near mesher's reach adapts: it shrinks 2 m while more than `MAX_CHUNKS` (1200) content chunks are inside and
  grows back under 2/3 of that (downtown: 5.1 GB → 2.7 GB, worst frame 38 → 14 ms).
- Test `segments_cover_a_supertall_and_follow_voids` (app). Not yet: stand-in looks (flat glass colour with dark
  flecks), the stand-in / LOD hand-off can show a segment-sized gap for a few seconds while LOD fills in.
- Since 2026-12-22 (`[slices]`): stand-ins start at 450 m; nearer, buildings are slices. The bullets above on
  `TALL_REACH` and 160 m describe the old hand-off.

## [slices] Buildings as slices (Built 2026-12-22; `segments.rs`, `facemesh.rs`, `lod.rs`)
- Every box-shaped or tall building is cut into slices 51 m tall. A slice is built in one job from the structure's
  shapes, stamped once into a coarse grid, and only its outside surface is kept, merged into big rectangles
  (`facemesh.rs`; `UNSEEN` cells make no face). Level 1 = 20 cm (< 60 m) gives one mesh per cluster so the 5 cm near
  mesher can take clusters over; levels 2 and 3 (< 450 m, beyond) are one mesh per slice.
- Damage: edited chunks replace the stamp (`reduce_edited`, at most 24 a frame and 1.5 ms); a damaged slice is built
  again 0.7 s after the last edit. Rooms show up to 8 m behind a hole (`HOLE_M`).
- `occ.rs` and `near.rs` stamp structures once a chunk too (they asked every shape for every cell: 2 floors a second).
- Memory caps: far meshes 500 MB (`LOD_MB`, pulls the stand-in distance in); near meshes 900 MB (`NEAR_MB`, pulls the
  5 cm reach in from 40 m to at least 10 m; judged by tracked chunks x their average weight, so it does not overshoot).
- Near chunks live in the shared mesh pools (`arena.rs`) and draw in batches. The merged group buffers are gone: after
  hundreds of edits they left a merge backlog and one draw a chunk (12 ms a frame). Near meshes fill pools from the
  back; empty pools are given back every 240 frames (`trim`). Pools still fragment: 1.2 GB used of 2.3 GB held.
- Measured (RTX 4070, 1280x720): downtown fully built 8.3 ms avg / 9.2 worst, 3.3 GB process.

## [storm] Hundreds of edits (Built 2026-12-22)
- Test rows `city-loaded`, `edit-spam`, `edit-spam-after` in `qa/stress.txt`; headless `spam N PER X Y Z R [TOOL]`
  sets off PER blasts a frame during the next benches. Values: `far_todo`, `far_mb`, `near_pending`.
- 300 rockets into one tower, two a frame: 81 ms avg / 441 worst before, 32 / 85 after; the frame time used to stay at
  58 ms after it, now it is back near 11 ms within ~17 s of game time.
- What did it: `bigalloc.rs` (global allocator keeping 32 KB-32 MB blocks: the Windows heap returned each to the OS, and
  with workers doing that all the time every other thread waited; recording a frame 15 -> 6 ms); blasts past 5 ms a
  tick go off in the next ticks (`BLAST_MS`); support checks join overlapping boxes, split huge ones and take ~2 M
  cells at a time (`STAB_CELLS`); `write_back` compares rows of 16; ground columns are rescanned on a thread.
- Lesson: a cut checked in parts must see its other parts in detail (`stab_recent`), else the search reads them as
  whole blocks and a tower cut through its middle stands.
- Open: over 33 ms while blasts land (carving is on the main thread, ~6 ms a rocket, up to 220 ms for a 5 m charge:
  `tower-demolition` 32 / 348). `skyscraper-mega` sometimes catches the tower top asleep between two support audits
  (`hovering` 1, gone 3 s later). One ~800 ms GPU frame while the outskirts load, cause unknown.

## [playtest4] Repairs after the 2026-12-22 play-test (Built 2026-12-22)
Seven findings on `fa3b4d7`; what comes next is in `docs/ENGINE-SWEEP.md`.
- **Ground tiles** (`ground.rs`): two worker lanes, tiles over edits (12 a batch) and plain ones (64), so edits never
  hold up missing ground. `edits_in` skips edited chunks above the natural surface unless they hold ground: a tower's
  damage 400 m up had stretched its tiles to 19 s a batch, now ~50 ms.
- **Voids up close**: `near.rs` and `occ.rs` run `Terrain::void_filter` after stamping structures, so a hole blown from
  far off is still there when the player arrives.
- **Depth**: main view is reversed with an infinite far plane (near 0.02 m, cleared to 0, `Greater`); `fluid.wgsl`
  converts both ways. Both shadow maps keep the normal direction (cleared to 1, `Less`). A new detail level is drawn
  solid at once and the old one fades out over it.
- **Slices** leave out a damaged cluster only once its own mesh is there (`Lod::own_mesh`).
- **Scars** (`terrain.rs`): from 12 m radius the ground outside slumps to a slope of 1.15 (`SLUMP*`).
- **Crater water** (`Pool`): a crater from 4 m radius owns one water level. It starts dry, fills through its rim from the
  lake (`SEEP`, `BREACH`) and evens out with craters it overlaps; the step is an exponential, stable at any size.
  `open_level(x, z)` replaces the single map-wide water height. Column pages take their level from it near the player
  and do not follow spills into a crater far off. `far.rs` draws the surface. Metric `pool_volume`.
- **Debris** (`debris.rs`): `THROWS` rows (masonry, glass, metal, wood, earth, soft); `Game::throw` sends shards and dust
  from carving, big voids, craters and heavy landings. Looks only: 900 shards and 700 puffs at most.
- **Coarse landings**: a falling piece takes its real material (window glass was written over the concrete, and glass
  pieces never broke). Past the piece caps a landing over `CRUSH_OVER` times the cracking energy crushes the piece.
- Tests: `craters_fill_from_the_lake_and_stay_stable`, `mountains_slump_into_big_craters`,
  `voided_bricks_stay_gone_up_close`, `only_ground_edits_stretch_a_tile`, `debris_is_capped_and_ends`. QA scenario
  `outskirts-titan-lake`, stress row `titan-downtown`.
- Lesson: one queue with one slow item stalls everything behind it; give slow work its own lane.

## [pileup] Blasts, falling pieces and water after the pile-up test (Built 2026-12-22)
The user piled holes, water, lava and a meteor shower on one downtown block: 5–9 fps in their log. Stress row `pile-up`:
about 41 → 27–30 ms on average, worst about 130 → 87–109 ms over three runs (RTX 4070). Still over the 16.7 / 33.3 ms
target: what is left is spread out (carving 35–55 ms a big blast, columns up to 60 ms, a 12 ms GPU), and needs blasts as
jobs that return at once.
- **Carving** (`damage.rs` `carve_world`), the flash (`fire.rs` `blast_ignite`) and the metal scan (`metalblast.rs`) work a
  layer at a time on every core; the results are applied in layer order on the main thread, so the answer never varies.
- **Glass** (`shatter`): found in a fixed order (a set's own order had made runs differ); one break takes at most `PANE`
  cells beyond those hit, and the untouched pages it reaches are made on every core first (60 ms one by one).
- **Rockets and meteors**: one blast a tick in the big world; others landing with it go off a tick or two later.
- **Craters** clear only what the blast's sphere reaches (`Scar.ball`, `Cut`); `None` levels to the sky (nukes).
- **Soil layers** stay where they were under a crater, slump or rim (`Column.strip`, below zero = heaped on top). They used
  to be laid again under the new floor, and pages below the refreshed box kept the old ones.
- **Caches**: ground patches are shared by all threads and dropped only where a scar reaches (`Terrain::patch`);
  `Layer::regen_box` drops only the pages in a box. Pages well above the ground are air without working out 256 columns
  (0.8 ms a tick for every flying meteor).
- **Falling pieces**: in clear air a few block lookups replace all contact points (`Coarse::maybe_near`); coarse pieces
  carry at most `COARSE_SAMPLES`. The seconds after a downtown titan: 25–29 → 12–15 ms.
- **Huge break-offs** wait in `coarse_q`, `COARSE_MS` a tick; the hole's rim is searched on every core. The titan's own
  tick: 346 → 110 ms.
- **Water look** (`fluid.wgsl`): dark clear body, five sizes of small waves (`wavelets`) that fade into roughness when too
  small to see, sky with clouds and what is on screen mirrored (`water_ssr`), light net on the bed, lace foam that
  averages out far off, sheet edges that thin to nothing, a round window of sky from below. Level sheets mark themselves
  in the look code and take their slope from the wave functions, not from depth. Banks and beds are stones. About 0.2 ms.
- Tests: `a_charge_at_the_foot_leaves_the_wall_above`, `a_blast_leaves_the_same_world_with_warm_or_cold_caches`.
- Lesson: `pool::par_for` runs lists under 512 items on one thread; use `par_each` for a few heavy items.
- Lesson: compare a run that read everything first with one that read nothing; it finds stale caches at once.

## [playtest5] Water core, landings, shower after the play-test of `df057e2` (Built 2026-12-22)
- **Carving seen from close** (`lod.rs`): the far mesh skipped rebuilding damaged clusters inside 30 m, but memory can
  shrink the 5 cm reach to 10 m, so the uncarved coarse wall stayed. The renderer now says which clusters it draws
  fine (`Lod::near`); all others are rebuilt.
- **Falls** (`columns.rs` `find_falls`, `Columns::falls`): faces whose flow goes over a drop (`FALL_BUILT` 0.6 m off
  something built, `FALL_GROUND` 2.2 m off natural ground), eased so they swell and thin. `cols.rs` `falls_mesh` joins
  the edges into one smoothed line and throws two sheets off it on a ballistic arc; `fs_fall` tears them into strands
  and white drops, with the streaks fixed to the moment the water left. Mist and drops at the foot (`fall_spray`).
  Replaces the per-column curtains.
- **Streams**: thin water on sloping ground takes its height from the terrain (`cols.rs` `drape`, `ground_of` cached per
  page by `Page::gver`), so it runs down a crater's side as one sheet. Foam goes by speed against the water's own wave
  speed (`foam_of`), not speed alone.
- **Splashes** (`splash_look`, `plume`): before the crater opens, a blast in or over water throws a column, a crown,
  drops, mist and a ring, sized by its radius and by how much of it the water takes; that share also cuts its smoke.
  Puff kinds `SPRAY` and `MIST`. A rocket goes off at the surface where the water is deeper than its blast (`water_hit`).
- **Landings** (`bodies.rs`): past the piece cap a piece crumples from the struck end (`CRUMPLE*`) and stays; a coarse
  piece breaks a hole into what it lands on by its energy (`smash_built`, `SMASH_*`).
- **Meteor shower** (flooded roof, 900 frames, 1280x720, RTX 4070): 28.6 → 25.6 ms on average, worst 119 → 78 ms. Rim,
  metal and fire of a blast from 2.5 m run one a tick (`Stage`); at most 40 simulated drops a splash; slices reduced on
  every core; 2 water pages made and 3 re-read a step. Still over target: `blast_carve` is ~18 ms a blast.
- Tests: `a_blast_in_the_lake_throws_water_not_smoke`, `water_poured_on_a_roof_falls_off_its_edge`,
  `falling_towers_smash_what_they_land_on_and_crumple`. QA scenario `outskirts-waterfall`; metrics `falls`, `ripples`,
  `puffs`. Script: `gboom x y z R` sets off a building charge, `events on` turns the event log on.
- Open: a first flood still costs one ~35 ms tick; no single water body yet (sweep step 6).

## [water2] Crater water and water edges, rewritten (2026-12-22)
Every jagged edge had one cause: water ended where a mesh cell ended. Now sheets are drawn a little too big and cut per pixel.
- **Lip:** each `terrain::Pool` keeps `lip` (128 directions: distance, ground height). The lake ends there, the crater's water begins
  there. Where craters overlap the lowest bowl owns the point (`Pool::over`; the same rule in `fluid.wgsl` `pool_over`). 24 pools at
  most; the smallest goes back to being lake.
- **Cutting:** `sheet_cut` in `fs_wsdepth` / `fs_wsthick`. `surf` says whose sheet it is (0 columns, -1 lake, k+1 crater k). A column
  sheet is dropped where nothing is close under it. Overlapping sheets take the thickest (blend Max), not the sum.
- **Inflow:** `cascade.rs`, one polar sheet a crater from the lip line and the ground alone: weir speed from the head, free fall and
  ground contact, spreading over the crater's water. No simulation cost, same from any distance. `fs_fall` draws it and roof falls.
- **Columns** hold only water poured on land: none inside pools or open lake, `add` gives water there back to the lake.
- **Beds:** `Probe::air_to` skips empty 16-cell blocks and rows run on every core: worst flood step 62 -> 10 ms.
- **Budgets count work, never the clock** (`BLAST_WORK`, `DETACH_EACH`, `COARSE_WORK`, blast fires): a busy machine used to put a
  second blast in a later tick, so the same barrage came out differently.
- Tests: `the_lake_ends_at_a_craters_lip`, `a_blast_leaves_the_same_world_with_warm_or_cold_caches`.

## [feedback] One effects table for every action (Built 2026-12-22)
- `feedback.rs` `FEEDBACK`: (action, material family) -> sparks, shards, dust, flare, light. Code calls
  `fx.feedback(Act, material, at, direction, energy)`; nothing simulated changes (own random stream, governor thins it).
- Used by melee, punches, bullets, bullets of armed people, cutters, slicers, beams (melt), metal dents and tears, shocks, catching
  fire, landings. Rows exist for freeze, corrode, break, slide, place and take, but nothing calls those yet.
- **Flares** (`Fx::flares`): hot balls that boil, cool to smoke and light the scene (4 strongest). Blasts (`blast_fire`), muzzle
  flashes. Drawn by `fs_puff` where red > 1.5 (not 2: a cooled flare sits on 2 and rounding turned it into red smoke).
- **Tracers** fly along their path (`TRACER_S`), white core in a coloured glow, a vapour thread behind.
- Script `feedback [E]` draws every row in a grid; test `every_action_shows_on_every_material`.
- **Blasts:** broken panes shatter in a tick of their own (`Stage::Glass`), at most 6 fire blocks light a tick. `--bench` also prints
  "in play": the longer of CPU and GPU per frame, as a window overlaps them (the plain figure adds them). Flood + shower: 16.4 ms
  in play, 25.3 added up; **worst still 80-90**, 65 of 900 frames over 33.3.

## [load] Weight against strength (Built 2026-12-22)
- Connectivity (`[blocks]`) still says what touches the ground; `load.rs` says whether what is left can **bear** what stands on it.
- Any generator structure, no member list: horizontal **sections** are sampled (10 or 20 cm). Each solid sample bears its material's
  `strength` (MPa column in `MATERIALS`); the weight above is kept per height band, as built and as now.
- Stress by the straight-line rule: `a + b x + c z`, so a section that lost one side is worst there. Past 1 a sample is crushed and the
  rest takes over; weight outside everything left, or nothing left = the storey goes in `STAGES` steps from its loaded side.
- As built a section bears its materials' strength, held between `RESERVE` 1.8 and `SPARE` 2.4 times its load.
- What breaks off turns about its foot towards the lost side (`Comp::lean`, `LEAN_V` cap) and keeps its windows (`detach_coarse`).
- Every world change notes its box (`note_load`); one structure is checked a tick, never in a tick that also breaks a piece off.
- Hand-built things have no built load to compare with: connectivity only. Falling mass is not added as load on what it lands on.
- Test `a_tower_stands_on_enough_and_falls_towards_what_it_lost`; stress rows `tower-stands`, `tower-foot`; metrics `load`, `collapses`;
  `SMOKESTEEL_TDBG=1` prints each verdict. Cost: 2-4 ms a check, 8-20 ms the tick a storey is lost.

- **Searches over ticks (Built 2026-12-22, evening).** What a crushed storey or a blown hole left hanging is searched for by
  `coarse.rs Search`: `SEARCH_WORK` neighbours a tick, the rest on the next ones (one search was up to 450 ms); a hole and its
  rim are separate ticks, a tower is weighed the tick before it is judged, falling pieces punch a hole at most every
  `SMASH_GAP` ticks. A hole forgets the occupancy known around it only (`Coarse::forget`), not the whole city's.
  (Its timings and today's: `[ends]`.)
- **A tall check over ticks (Built 2026-12-24).** A 600 m tower judged at once was 104 ms: weighing goes `BANDS_PER_TICK`
  bands a tick, then `JUDGE_WORK` samples a tick, the worst section kept (`Going`). Changes made meanwhile are their own check.
- **What a search calls joined (Built 2026-12-22, night).** Chimney tops and tower parts stayed in the air because the search
  thought they stood. Now: a block is taken whole only if nothing in it is edited or voided and it reaches into one structure
  (`Coarse::mixed`, `shared`); between blocks above bricks something solid must go across the face, cell against cell
  (`touches`) - before, a cut tower was carried by its neighbour across the street; round and sloped shapes are sampled on
  their skin (`Prim::any_skin`) - a hollow chimney read as air; a crushed storey asks what stood on all its stages, not the
  last one's. Known rest: a scrap under ~1 m3 inside one 3.2 m rim block may stay. Tests `a_chimney_shot_through_*`,
  `a_*_hole_*leaves_nothing_in_the_air` (they flood the world cell by cell, not through `coarse.rs`).
- `has_support` asks a coarse piece about bricks, which is what it rests on; before, resting pieces were woken for ever.
- The far mesh cache (`LOD_MB`) trims by its overshoot and waits for the result (`TALL_SETTLE`): it used to drop and rebuild
  ~100 MB of downtown in a loop.

## [rubble] What breaking leaves (Built 2026-12-23; `rubble.rs`)
The user, 2026-12-23: mass that would vanish must come down as crude, sand-like rubble in the building's colours, pour onto the
first surface (roofs too) and pile up as more lands; pieces that survive stay as they are.
- **Where from** (`Game::spill`, `spill_parts`): blocks a hole or a crushed storey takes (`weigh_blocks`, sampled: 40 blocks x 27
  points), what a scar levels (`weigh_ring`: points shared out by size, or one point of a 4 km tower is a mountain), the crumpled end of a coarse piece (`SHARE` = 0.1 of its cells is solid), blast
  cells that did not fly as chunks, debris that crumbles, crumbs under 20 cells (pooled by 3.2 m tile until 0.6 m3). Natural
  ground is left out. Big world only.
- **Lumps** (`Lump`, 96 at most; over it they join): fall, slide down walls, land on the first solid cell. Drawn as 14 rocks
  strung out behind the fall, trailing dust. They hurt who they land on.
- **Heaps** (`Heap`, 256 at most; over it the smallest joins its neighbour): a bumpy cone, height 0.6 of its radius, a few numbers in
  `Terrain`, stamped last by `gen_box` and `Terrain::cell` into empty cells only: solid, diggable, any size. `room` measures the
  surface; past an edge the excess runs on as a new lump (3 edges at most, `HOPS`, but always over a real drop:
  roofs grew mushroom caps). A heap 45 m in radius is full (`FULL_M`): more rolls to its foot.
  A heap swallows small debris in it, comes down again when its footing goes (`check_heaps`, 4 a tick), and is thrown up
  by a hole that reaches it. Debris under 0.8 m resting on one joins it (`join_heap`).
- **Cost, and why it is built so.** Falling is free; writing a heap into cells is not. So it grows as one mesh and turns solid
  once nothing has landed for 0.8 s (`STILL_S`; 5 s at most). `Terrain::cell` finds heaps by 3.2 m tile behind a bit test;
  the shape is a table. Its cells are marked `World::mark_shown` (mesh, air, water), never `mark_dirty`: as edits they
  set off store writes, load checks and whole tower slices. Measured against the build before, alternating runs (the machine
  drifts 4 ms between runs: single ones lie): `meteor-storm` the same, `tower-demolition` (26 charges) about 20 against 17 ms
  on average, worst frame the same; what is left is more pieces staying alive on the mounds.
- Coarse pieces do not feel heaps: they sink in to what lies under.
- **Drawing**: far off or still growing, one shared mesh a shape and material (`mesh::heap`); near, voxels, meshed again
  once it has lain still 0.5 s (`Near::heap_changed`). Broken blocks half buried in it are drawn only.
- **Books**: `Rubble::made` = air + heaps + crumbs (test `broken_mass_lies_there_as_rubble`: mega missile, 9500 m3).
- `has_support` knows pieces balanced on something under their middle (`balanced`), which mounds made common.
- Script: `heaplist`; metrics `heaps`, `lumps`, `rubble`. QA `outskirts-rubble-heaps`.
- Open: stress `titan-downtown` reports `hovering` 1: a big coarse piece lying in a pile of others, woken by the audit and
  at rest again in the same place (it does not float or move). `has_support` and the pair contacts still disagree there.
- Not yet: heaps are not saved with a project; digging one does not make the rest slide.

## [ends] Everything ends, nothing stalls (Built 2026-12-24; `ends.rs`, rounds 1 and 2 of ARCHITECTURE-REVIEW.md)
- **Every process has a deadline and an end** (`ENDS` rows: piece 3 s on the ground, collapse 14 s, rubble in the air 20 s,
  mound 7 s). A big piece lies down on what is under it (`rest_big`: seated so that a quarter of its underside touches) or
  is rubble (`rubble_big`). At most 24 big pieces move and 32 lie about; past it the ones that show least are rubble.
- A collapse's deadline starts with the first big piece that falls or storey that goes, and is over after 3 s of quiet
  (`CHAIN_QUIET`). Started by any load check, it stopped later collapses upright.
- **`unfinished`** (script metric, `Game::unfinished`): what hangs, is not seated, does not come to rest or sticks out over
  nothing. 0 is expected after an event; right after one a small piece in a jostling pile may show for some seconds. A mound
  counts only 1 s after it was shaped and 2 s after it was last fed (it is being corrected until then).
- Mounds: `EDGES` 10 a tick are looked at for overhang, those that do are shaped anew, longest waiting first. One a tick left
  them sticking out of roofs for 5-10 s after a storm; now under half a second. Shaping and landing take turns.
- **One heavy job a tick** (`Game::heavy`): a blast stage, a big event, a big piece breaking off, a support check wait for
  each other (`HEAVY_WAIT` 40 ticks at most). A blast is stages: crater, hole, then its rim in layers of 1.2 m (`RIM_LAYER_M`).
  Huge pieces leave the world one tick and are built the next (`Lifted`); smaller ones are found one tick, detached the next.
- **Searches carry on**: the support check's own search does `FIND_WORK`, then waits its turn like the others.
- **Ask in bulk**: `Coarse::solids` asks what blocks hold on every core. One by one, after a hole emptied the cache, a
  tower's bricks were 40-230 ms. Rasterising a piece, mounds' cells and `weigh_ring` also run on every core.
- **Effects never make the world**: particles land on pages at hand and may have `FX_PAGES` made a tick. A crater drops
  the generated pages in its own box only (it dropped all of them).
- Big fires count a fixed sample of their cells (`cell_mix`); `BUDGET` 2000 cells a tick.
- Background threads run below normal priority (`pool::behind`), so workers do not take the frame's core. Not the support
  worker where the tick waits for it (rooms, tests): beside other busy programs it starved, 14 s instead of 0.4 s.
- **Measured** (RTX 4070, 2560x1369, headless, CPU and GPU overlapping; worst frame, frames over 33.3 ms):

| Scene | Before round 2 | Now |
|---|---|---|
| Titan missile downtown, 1500 frames | worst 218 (v0.10.0) | 41-44, 1-2 over |
| 5 charges at once, 720 frames | worst 57, 8 over | 37-43, 3 over |
| House fire, 600 frames | worst 52 (v0.10.0, three houses) | 21-25, 0 over |
| Meteor storm (40), 1800 frames | worst 237, 45 over | 43-86, 17-22 over |

- Runs differ (support results land when ready): judge by several. Tools: `SMOKESTEEL_TDBG=1` prints jobs over 2 ms and a
  `SLOWFRAME` line for frames over 25 ms.
- Left: ticks where meteors land together (`ub_world`, `be_*`), a charge's crater with its store writes in one frame.

## [blast] Energy against hold (Built 2026-12-22; `blast.rs`)
One rule for what any blast breaks: every material has a `hold` (by tier: 0.5, 2, 10, 30, 90, 300; rows override: soil,
grass, ice 1, sandstone 8, asphalt 14, marble 16, basalt 45), every power tier a `PUSH` (0.2, 0.7, 3, 10, 30, 100).
- Reach = blast radius × (push / hold)^⅓, at most the radius; under half of it no hole, only cracks. A pipe bomb takes a
  whole brick wall, a 0.7 hole in concrete, and only cracks reinforced concrete.
- Each crack level takes 28 % off the hold, so the next blast breaks what this one cracked (the second pipe bomb is
  through reinforced concrete). Rim pieces fly up to 1.8× faster the more they were beaten by.
- Loose bodies follow the same rule. Hand tools still break by tier (`can_break`), metal by `metalblast.rs`. Blasts from
  2.5 m up still clear their inside whole (`void_sphere`); the rule shapes their rim.

## [surfaces] Surfaces that hold up near and far (Built 2026-12-22; `voxel.wgsl surface`, `render.rs surf_rows`)
- Every material row carries its mean colour (`e.rgb`). Voxel tones, joints and speckle melt into it as a pixel grows past
  half a voxel: kept, they shimmered in every street. Soot and deep cracks lie far off the mean and stay.
- Plain materials (noise, mottle) lose 55 % of their voxel-to-voxel tone close up too, so concrete reads as one surface.
- Rough non-metals get hand-sized stains and a faint relief near the camera. Paving is slabs in running bond with joints
  filtered by pixel size (row kind 2). Material row 0 is every plain-coloured part: it takes none of this.
- **Shading cost (2026-12-22, RTX 4070, 1080p, district loaded).** Every detail layer is skipped once a pixel outgrows it.
  Mirrors are traced only inside the reflection grids round the player; beyond them metal mirrors sky and town
  (`outdoor_env`): far metal used to march 48 empty cells and return grey (5 ms of an aerial view). Lamps are told out of
  reach before their row is copied (2 ms). Street 16.5 → 11.6 ms, aerial 21.6 → 13.6, village 10.3 → 7.9.
- **Buildings load coarse first.** Slices without a stand-in are built at 80 cm at once (`SEG_FIRST`), then sharpened;
  tall ones keep their stand-in until the sharp mesh is in. Workers have `QUEUE` jobs each. A jump to downtown: blocks
  stood empty ~10 s, now all stand in ~1.5 s, sharp in ~5 s. Headless `ready` waits for these too.

## [project] Project folders (Built 2026-12-18, batch 13 step 2)
- A game's data lives in `projects/<name>/` (repo: `projects/smokesteel/`): `project.txt`, `tables/<table>.txt` (one
  file per live table: materials, fluids, tools, reactions, gases, softs), `prefabs/*.prefab` (edit mode), `levels/`.
- Table files hold every value (`live::write_table`: a `[row]` block per row, `knob = value` lines); loading resets the
  table to built-in values first, so a deleted line means "built-in" (`live::load_table`). Missing files are written
  from the built-in values on start. Rows and columns are named by the engine: new rows still need code (later step).
- Found next to the exe (`projects/`), one or two folders up (dist/, target/release in the repo) or in the working
  folder; `SMOKESTEEL_PROJECT` points elsewhere. No folder: built-in tables, nothing written.
- Hot reload: the app checks the files' change times once a second between steps and reloads a changed table
  (`project.rs`, devlog `PROJECT` lines). The debug panel's Tables tab saves into the project files; an old
  `tuning.txt` beside the exe still applies on top. Headless: `project`, `project reload`, `project save`.
- Test: core `tests/project.rs` (every table round-trips exactly; edits apply; missing lines revert; bad lines reported).

## [editmode] Edit mode, in-world face (Built 2026-12-18, batch 13 step 3)
- B (or F2) toggles it (in a game); since batch 14 step 7 it is "build mode": free cursor that aims, hold right mouse
  to look, left click applies / held paints a stroke / drags a Box or Select, Ctrl+left the opposite (carve / lower /
  pull in / pick). You fly (N speed via the wheel); the sim keeps running (F6 pauses). Headless: `edit press [ctrl]`,
  `edit hold`, `edit release`, `edit gallery N`, `edit ungallery`.
- Every change is `Cmd::Edit(Op)` / `Cmd::Undo` / `Cmd::Redo` (core `edit.rs`): recorded, replayable, MP-ready. Each op
  keeps the old value of every cell it wrote (undo history capped at 16M cells, oldest dropped), at most 4M cells an op.
- Tools (`editor.rs`, keys 1–6): **Brush** (box / sphere / cylinder; fill / carve / paint / smooth; size in cells,
  `[` `]` scale; fill sits against the aimed face), **Box** (two clicks span any box: walls, floors, rooms), **Ground**
  (raise / lower with a cosine falloff, flatten to the centre height, smooth; only natural ground materials, so walls
  and roads are left alone; Paint mode raises with the chosen material), **Extrude** (push the aimed face out by a
  depth over a disc; right click pulls in), **Select** (two clicks: Copy, Cut, Delete, Save prefab), **Paste**
  (R / right click turns, mirror, paste air). M sets a mirror plane at the aimed x: every brush repeats across it.
  "No falling" stops edits from marking support checks (build floating parts). Ctrl+Z/Y/C/X/V.
- Prefabs: `projects/<name>/prefabs/<name>.prefab` (text header + run-length cells), listed in the panel.
- Preview: outlines of what a click changes (green fill, red carve, blue paint, white selection, violet paste).
- Headless `edit …` commands (see headless.rs) and metrics `edit_cells`, `edit_undo`, `edit_redo`; QA scenario
  `outskirts-edit`; core `tests/edit.rs`.
- Not yet: Workbench panels, saving levels (edits live in the world store like any damage; level files come with the
  generator layer), terrain paint of strata, gizmos.

## [buildings] Procedural buildings (Built 2026-12-18; generator rewritten 2026-12-22)
Core `buildings.rs`. A building is a `Plan` (kind row, seed, centre, footprint, floors, facing; zeros = pick from the
row by seed) turned by one pipeline into a `Structure` of prims, layer by layer over the whole plan instead of a prim per
window: massing (wings: a box, a cross, an L for houses; tiers that step back by one grid bay) → facade per tier → ground
floor of its own material → inside cleared → columns, rooms, core, slabs, stairs → balconies, door, awning, portico →
roof, crown and what stands on it. Shapes run the whole height wherever they can (tests: < 4,000 prims a building).
All numbers are `BUILDINGS` rows (project file `tables/buildings.txt`); a new kind of building is a new row.
- Facades (`face_a..d`, one by seed): punched windows with sill courses, ribbon, curtain wall, piers, balconies. Four
  wall materials, `trim_mat`, `base_mat`, `glass_b`, `wings` (chance), `tiers` (most), `front` (room for porch, awning,
  portico). Roofs: parapet, lift house on the core's walls, air handlers, water tank, mast; gables with a chimney.
- Standing: columns on the grid under every tier, roof frames every 36 cells, the wall between a core's stair flights
  whole from bottom to top (cut on alternating sides its support ran out ~24 floors up). Tests `*_stand_as_built`: every
  kind × 7 seeds, 5 cm support rule, ≤ 40 loose cells.
- `Shape::StairX/Xn/Z/Zn`: a flight is one prim. `Structure::inside` marks prims only ever inside: stand-ins skip them;
  slices leave out parts thinner than a third of their cell.
- City ground (`District::ground`): asphalt with lane lines and crossings, 3.2 m pavements with a kerb, paved or lawn
  blocks. `District::layout` says how a block is built up. Materials 61–67: sandstone, dark brick, ceramic panel, tinted
  glass, zinc, paving, road paint.
- Structures index prims by 64-cell height band, so a 1,500-prim tower's cell lookups stay cheap.
- Placed buildings are part of the generator (`Structures::set_placed`), drawn by the far LOD like the villages.
  `Op::Building { id, plan }` places, changes or removes one (undoable); `Game::set_building` rebases what is in memory
  cell by cell: a stored cell still equal to the old generator value takes the new one, a cell changed by hand or by
  damage stays. So a new seed or floor count keeps hand edits.
- Test plaza: a 25-floor tower, a shop, a bank and a house a short walk from the Outskirts start (`place_plaza`, spots
  found by `find_spot`: flat, dry, off roads, clear of structures).
- Edit mode tool 7 "Building": kind, seed, floors, size, facing in the panel; left click places at the aim, Ctrl+left
  picks a placed one, Rebuild / Remove picked. Headless: `edit kind|seed|floors|rot N`, `edit place|pick|rebuild|remove`,
  `edit box fill|carve|paint [MAT] x0 y0 z0 x1 y1 z1` (metres); metrics `buildings`, `building_floors`.
- Tests: tests/buildings.rs (plaza kinds, small ones stand, rebuild keeps hand edits + undo, every kind in every
  facing, tower cut at its base comes down). QA scenario `outskirts-buildings`.
- Measured: a 25-floor tower is 46.6 M solid cells. Cutting its ground storey: support solve 6.1 s (worker), detach
  3.0 s on the main thread (one 3.4 s frame), then ~34 big pieces at ~32 fps. It comes down in big chunks, as it
  should; the cost is the open problem (PERFORMANCE "Skyscraper collapse").

## [density] Dense nature, cities and crowds at stable fps (Planned 2026-12-18)
Rule: a cheap stand-in at every distance; only what is touched becomes voxels (same as `[attention]`).
- **Research:** Horizon Zero Dawn places 100k+ objects of 500+ kinds on the GPU each frame from painted/generated density
  maps (~4 MB/km², ~0.25 ms GPU). Ghost of Tsushima draws grass fields as GPU-generated blades. Octahedral impostors replace
  far trees/props with one quad each (hemisphere bake for foliage). Multi-draw indirect draws all visible plants in one
  call; GPU culling picks the visible ones. Assassin's Creed Unity swaps NPCs between low and high detail from a pool
  (AI and animation, not just drawing); Hitman ran ~1200 crowd per zone, 500 on screen, heavily parallel; Kingdom Come
  runs thousands of NPCs on routines with AI LOD.
- **Grass:** no CPU objects; GPU blades in rings around the camera from a density map (biome/slope), baked into ground
  colour far; a small mask texture marks cut/burnt/flattened. **Bushes/trees:** seeded scatter per page (nothing stored),
  instanced pre-voxelized meshes near (same voxel look), octahedral impostors mid, ground colour far; a touched tree
  becomes voxel pieces (branches burn and fall).
- **Buildings:** 5 cm voxels within ~100 m (interiors only when near or broken into), merged meshes per city block mid,
  boxes with shader windows far. Draws: instancing + merged/indirect draws (wgpu `MULTI_DRAW_INDIRECT` on Vulkan/DX12).
- **NPCs:** far = schedule only (position from time of day, no tick); mid = crowd on sidewalk/lane graphs at 10–20 Hz,
  time-sliced, instanced animation; near = full `character.rs` people, capped (~32–64), promoted from a pool. Routines are
  `ROLES` schedule rows; hidden areas fast-forward exactly; alarms and blasts override schedules. First target: 50 people
  in one city block. Traffic uses the same tiers on lane splines.

**Plants, second cut (Built 2026-12-22, `plants.rs`):** one mesh per `PLANTS` row × 3 shapes × 3 distances (36 m, 120 m),
grown from numbers: bent trunk with furrowed bark, branches, leaves as small two-sided sprays lit as their clump's round;
conifers in hanging boughs. Instances scale, turn and tint them; `voxel.wgsl` sways them (instance flag `SWAY`). Levels are
picked again every 12 m walked. On by default again: +0.5 ms in the village (RTX 4070, 1080p). Not yet: grass blades,
far impostors, trees that break into pieces or burn.
**Residents, second cut (Built 2026-12-22, `people.rs`):** a jointed figure of rounded parts (knees, elbows, hands, shoes,
hair, face close up, coats, skirts, caps, bags), build, skin and clothes picked from tables by who it is
(`Walker::who`). Posed from metres walked (`STRIDE_WALK`, `STRIDE_RUN`), the body riding on the lower foot, so feet neither
slide nor float (test `feet_stay_on_the_ground`); those fleeing a blast run. Fewer parts past 45 m. Not yet: paths round
houses, pavements, reactions other than fleeing, full `character.rs` people near the player.

## [weather] Weather and fog control (Built 2026-12-12, Phase A step 3)
- Core `weather.rs`: `WeatherSet` (hour, cloud, rain, snow, wind, wind_dir, gust, ground_fog, ground_top, height_fog,
  height_base, banks, haze); `PRESETS` table (clear, overcast, storm, foggy morning, blizzard, dusk); `KNOBS` table drives
  the debug sliders and the `weather KEY V` command. Settings roll toward the target (~6 s); `now` jumps.
- Wind: `Game::wind` set each step from speed, direction and gusts. Far gas/smoke drift with it (`farsim.rs`); in big
  worlds window smoke puffs and plumes lean with it (more over the window top).
- Rain and snow: ground wetness (~20 s to soak, minutes to dry) and snow cover (~2 min, melts above 0 °C ambient); rain
  puts out window fires with open sky above and damps coarse fire. Drawn as streaks/flakes in a 36 m box around the
  camera, hidden under anything solid (render only); each drop sits at seed + fall × t + ∫wind dt (integrated in f64
  by the renderer — `wind × game time` made every gust jump the whole field). Wet ground darkens and glosses with the
  blurred sky; the traced mirror goes by the material's own roughness (tracing wet fields, far terrain included,
  flickered and showed dark GI-cell blocks). Snow whitens up-facing terrain, far terrain and far buildings.
- Time of day: hour → sun direction (mid-latitude, ~32° at noon; default 13.64 h = the engine's old fixed sun) and sun
  colour (warm and weak near the horizon, off at night); sky light and the sky itself darken at night and grey under
  cloud; cloud cover sets the cloud layer. Low sun (`sun_low`, sun below ~18° to ~10° under): warm horizon band toward
  the sun, pink-violet opposite, deeper zenith, clouds lit warm from below. The aerial haze dims with sky light and
  greys with cloud like the sky (it used to glow day-blue at night). Dusk preset is 17.6 h (sun ~3° up; 19.2 h was
  after sunset).
- Fog (big worlds, `voxel.wgsl` `weather_fog`): ground fog below a global height, broken into drifting banks (noise
  moving with the wind), exponential height fog from a base height, and a haze multiplier on the aerial perspective;
  applied to every surface and the sky. Cost at 1080p: ~+0.5 ms GPU for foggy morning, ~+1.2 ms for storm (rain).
- Controls: Debug panel (F4) → Weather tab; console and headless `weather [PRESET|KEY V] [now]`, `weather ground WET
  SNOW`, `hour H`; metrics wet, snow_cover, wind, hour, doused; F3 window line shows hour, wind, rain, snow, fog.
- Not yet: the window gas grid is not pushed by the wind; room levels ignore weather visuals (rooms keep their fixed
  sun); no puddles/streams from rain, no snow depth as voxels; fog volumes (`fog.wgsl`) ignore weather; no lightning;
  generated climates/timelines later (`[procgen]`).

## [gaps] Engine tech gaps (2026-12-12, Phase A step 4; demo-only issues such as the knife casting are dropped)
- **Buoyancy — Built** (`buoyancy.rs`): materials have a `density` column (by class: metal 7800, masonry 2300, grains
  1600, other 900, flammable 600, glass 2500, ice 917; `dens` overrides). Bodies keep their average (`Body::rho`).
  Water: open water in big worlds (liquid columns and the generator's lakes, `Game::col_level`; see `[water]`) and poured fluid
  summarised into 20 cm **cells** (count, densest fluid, highest particle; a cell needs 10 particles and a wet
  neighbour above or below; the surface is the top of the wet cells straight above). Per column (lowest..highest
  particle) made water resting on a chunk count as water all the way down, so chunks lifted themselves (fixed
  2026-12-14; unit test). A sample looks for fluid just outside itself, so a crate of water is not lifted by its own
  water. Lift at the submerged samples' middle (rights tipped boxes), water drag. The player floats ~60 % under with
  the head out, jump swims up (`Player::swim`); under open water the view turns murky green (`voxel.wgsl`
  `under_water`). **Ragdolls float** (`ragdoll.rs` `simulate_wet`): each part is lifted by its share under the
  surface at 0.9 of water's density, with drag 3/s; a body sinks ~1.5 m and comes back up (test
  `a_body_in_the_lake_floats`). Not yet: living people wading or swimming, currents, splash on entry.
- **Getting up — Built** (`character.rs` `stand_up`, `gore.rs` `maybe_get_up`): someone knocked over (`contact.rs`
  KNOCK) who is not badly hurt lies still `GETUP_DELAY` 2.5 s, then stands where the pelvis lies, facing the way the
  body lay; parts blend from the ragdoll into the standing pose over `RISE_S` 1.1 s. Badly hurt, burning, legless or
  irradiated people stay down. Not a balance-controlled active ragdoll (yet).
- **Navigation — Built** (`nav.rs`): no navmesh; when the straight line to the next route point is blocked, A* on a
  25 cm grid of standable cells (floor within 45 cm, 1.6 m head room, 20 cm clearance, no corner cutting) in a box
  round start and goal (6000 nodes max; unreachable = walk as close as possible), shortened by line of sight;
  re-checked every 1.5 s; any step into something solid is taken back and re-planned. Steering via
  `Character::steer`. Not yet: other people as obstacles, doors, ladders, jumping gaps, big-world long trips.
- **NPC combat — Built** (`combat.rs`): `RoleDef::weapon` (table `NpcWeapon`: range, interval, spread, damage, react
  time; guards carry `PISTOL`). Aiming people with a fresh threat fire at the player's chest when facing them, in
  range and with a clear line (cover blocks); spread per shot, a capsule hit test, tracers and sparks. Player health
  (`Game::pl_hp`, regenerates after 4 s, down for 3 s at zero then half health), HUD bar, red hit flash, "You are
  down"; console `god`. **Melee** (2026-12-14): within the weapon row's `melee_reach` (1.4 m) they strike instead
  (`melee` 12, `melee_interval` 1.1 s, a knock-back step). **Cover**: an armed person in the open with a fresh threat
  tries 16 directions × 2/3.5/5/7 m every 1.5 s for the nearest spot with a clear run that hides them from the
  player's eye kneeling (0.9 m) and, preferably, lets them fire over it standing (1.55 m); they run there (×2.2 walk
  speed), then kneel 1.6 s and stand 1.8 s to fire (`Character::cover`, `npc_cover`). Tests
  `guards_strike_the_player_close_in`, `guards_run_for_cover_and_fire_over_it`. Not yet: NPCs shooting each other,
  ammo/reload, flanking, a strike animation.
- **Acid shimmer through walls — Fixed** (`render.rs` `acid_fumes`): a fume pool is only drawn when a ray from the
  camera reaches it (middle or a corner); partly hidden pools still shimmer over the whole rectangle.
- **Glass seen through glass — Built 2026-12-14** (`[render]` glass): two layers as planned (nearest-glass depth,
  panes behind it over the opaque copy, resolved again, front layer samples that).

## [juice] Feel (from the prototype, keep all of it)
Hit stop on heavy blows, camera shake scaled by impact, tool swing animations that visibly connect, sparks and chunks on every hit,
crack textures, dust puffs, sound per material (M4). Reference: Brad Woods "Juice" notes.

## [ui] UI
HUD (egui, Built): money with bump, mode pill, crosshair states (hit/bad/grab), look text, hint, quick bar of 10 icon slots
(icons drawn from each item's model boxes: 3/4 view, back faces culled, painter-sorted) with the held item's name, Tab inventory
panel with drag and drop, key help, "+$" pops, exhibit labels projected from the world with an occlusion raycast and fog
(they fade out within ~3 m so they never cover what they name) (font sizes snap to a 7% ladder so egui's text caches hit),
start/pause card, tool shop.
Debug (`debug.rs`, Built): **F3** perf overlay (fps, min/max, 1% low, spikes, frame graph, CPU per system, GPU per pass, worst frame
breakdown, counts); **` / F1** console with history (`help`, `perf`, `vsync`, `fpscap`, `timescale`, `shadows`, `smokeres`, `sandbox`,
`money`, `tool`, `boom`, `fire`, `water`, `clear`, `pos`, `tp`, `quit`). Game input pauses while the console is open. Fonts load from Windows
(Bahnschrift display, Segoe UI body). Later: shop at the van, editor panels.

## [testing] Testing
`cargo test -p smokesteel_core`: unit/integration tests that lock prototype numbers (hash, loot totals, support, regional = global),
plus fluid kinds (pile height and spread per kind) and people (walk and stand, body shot bleeds into decals, head shot kills and the
body lands on the floor, bomb tears limbs), and the museum (door swings out keeping every voxel; chest stays locked without the
key; the key cannot be reached through the bars; torch sweeps cut a panel of bars free; key goes to the quick bar; chest unlocks,
lid stands open; gold looted): 31 tests. Headless script commands added: `freeze [off]` (people hold still).
Every ported system gets a headless test first. App changes are checked headlessly, never by opening windows on the user's screen:
`smokesteel --shot out.png [--size WxH] [--script "sandbox; pos 4.8 6.3; aim 4.8 1 7.2; tool 2; down 0; wait 1; shot a.png"]`
renders offscreen at a fixed 60 Hz (commands listed in `headless.rs`; `bench N` times N frames). `smokesteel --selftest` runs
300 frames in a hidden, never-focused window to check the real surface/egui/audio path.

Headless script commands (full list in `headless.rs`): start/sandbox, pos, eye, look, aim, tool, fire, freeze, down/up, key,
tap (incl. tab, f, q, 0-9), opt N (option of the selected tool), radial DX DY (open the Q menu), blood CI F, alarm CI, wait,
money, boom X Y Z, drop X Y Z, burn X Y Z S, ignite X Y Z R, clearsmoke, shop, ui, shadows, gi off|on|k, exposure off|on,
smokeres, lshadow on|off, obj ROW X Y Z, pour NAME [X Y Z N] (fluid by name prefix), meter on|off, bloom K, reflections 0-2,
settings [off], preset 0-3, lamp KIND X Y Z DX DY DZ, perf, console, say, dump, bench, shot. Big world: outskirts, gpos X Z,
gaim X Y Z (global m), structs N, rockets, winfo, winhold [off], winmove DX DY DZ, `wield 14` (RPG), `key n 0.02` (flight),
`wheel K`. `bench` renders frames (LOD/uploads advance), `wait` only steps the game; `bench N [key]` holds a key and reports
the worst frame split into step/sync/render, and the average of each sim system (`step systems avg`). `heathist` bins the
listed hot cells by |T − ambient|; `bench` also prints the worst frame's step systems and sync split; `gov [on|off|preset N|frame MS SECS]` prints the detail governor (and drives its frame knobs with a given frame time);
`mem` prints process memory and pool use (METRIC `mem_mb`); stress events in global metres: `blasts N X Z R SEED [TOOL]`
(N blasts at once on top of random columns, default RPG), `gpour NAME X Y Z N`, `gobjs ROW N X Z [SPACING]`; metrics
`mem_mb`, `gov_spend`, `gov_<knob id>`. `bench` also prints `gpu wall` (submit → idle) and queue-write KB. `bodystats` lists loose pieces (awake, contact samples, sizes, hot/burning cells), `bodylist` each one (debris, asleep, rest frames, still, speed, spin, contacts, fire, distance); `counters` prints every system's counters (gas box cells, pages). Without `shot` commands the `--shot` path is written at the end; always pass
`--shot` (without it the real window opens). Release builds have no console, so it also writes `out.log`.
Good views: museum inside `eye 22.4 1.7 14.6; aim 19.5 1.0 9.5`; chest `pos 20.4 12.6; aim 20.4 0.93 13.9`; fog shed
`pos 17.1 2.5; aim 21 1.2 2.4`; glowing fluids `pos 12 3.2; tool 8; aim 13.6 0 1.6; opt 4; fire 1`; smoke
`pos 1.0 1.6; aim 4.4 1.4 2.6; boom 3.4 0.3 1.6; burn 3.4 0.2 1.6 30`.

## [qa] QA system (Built 2026-12-12)
`sh tools/qa.sh quick|full|accept` — core tests, release build (copied to `dist/`), then `smokesteel --qa MODE` (`qa.rs`),
which runs this exe headless in a child process per check (a crash fails one check). `--only scenarios|views|perf|soak`.
- **Scenarios** `qa/scenarios/*.txt`: headless scripts with `expect METRIC OP VALUE` lines (metrics in `headless.rs`
  `metric`: bodies, people, ragdolls, water, smoke, fires, hot, player_y/gy, on_ground, nonfinite, moves, coarse_cells/
  burnt/removed, store_chunks, tris, hash, or any debug counter as `system:counter`). Any FAIL/error/crash fails. A first
  line containing `full-only` runs only in full. Turn every manual check that a script can see into a scenario.
- **Views** `qa/views.txt`: 480×270 shots vs approved references in `qa/local/refs/`; fail above mean channel diff 5 or 3 %
  changed pixels, a `diff-NAME.png` is written to `qa/local/out/`. Rendering is deterministic (repeat runs diff ≤ 0.03).
  Big-world views need `bench N` before the shot so streaming and LOD finish (`wait` only steps the game).
- **Perf** `qa/perf.txt`: last `bench` of each script vs `qa/local/baselines.txt`; fail when avg > base×1.25+0.5 ms or
  worst > base×1.6+3 ms. Warm up with a short bench first (the first frames compile pipelines).
- **Stress** `qa/stress.txt` (full, or `--only stress`; ~2.5 min): the any-scenario suite at 1280×720 (RPG house, street
  fire, junkyard, water and lava floods, barrage, meteors). Prints avg/worst, GPU wall, memory and the top step systems;
  fails on crash/FAIL/regression vs `qa/local/stress-baselines.txt` (`--qa accept --only stress`); over the S2e target
  (16.7 / 33.3 ms since 2026-12-14) is a note. Numbers: PERFORMANCE.md `[stress]`.
- **Soak** `qa/soak.txt` (full only): `soak SECONDS SEED` seeded random input (keys, look, tools, mouse, wheel), renders every
  20th frame, checks for non-finite positions every second. Same seed reruns the same way.
- `accept` stores the current views and perf numbers as references (after an intended change, or on a new machine).
  `qa/local/` is git-ignored (references are per machine). Every quick/full run appends a line to `docs/qa/LOG.md`.
- Times on the RTX 4070: core tests ~3.5 min (gameplay suite), QA quick ~1.5 min, full ~4 min more (soak).

## [governor] Detail governor (Built 2026-12-13, S2.0 frame)
Core `governor.rs`, `Game::gov`, design in WORLD-REWORK §5 "Any scenario". One table of quality knobs (`KNOBS`: id, tier
1 effects / 2 far detail / 3 near detail, drive, floor, cost, wired) and two drives:
- **Frame** knobs (effects only: `fx_particles`, `smoke_puffs`, `smoke_sprites`) follow the real frame (max of CPU work
  and GPU passes, smoothed 0.25 s) against the preset budget (`PRESET_FPS` Low 30, else 60): over budget the lowest
  tier steps down 0.15 every 0.15 s, under 80 % the last one given up steps back 0.05. They act through `Fx::detail`
  (recipe counts), `Fx::puff_detail` (puff skipping) and the renderer (far smoke sprites, nearest share kept). Effects
  draw from their own stream `Fx::erng`, so the state hash never depends on them (test `effect_detail_never_changes_the_simulation`).
  Only the real app turns the frame drive on (`Settings::apply` with audio); headless runs keep effects full.
- **Work** knobs (`far_levels`, `zone_size`, `live_pieces`, `merge_rest`, `near_radius`, `heat_floor`) follow work units
  per tick (awake pieces, hot cells, fires, gas cells stepped, fluid particles) against `PRESET_WORK`: each its own unit
  (`KnobRow::unit`; none = the worst), level = budget / work, floored. Deterministic.
  Wired: `live_pieces`, `merge_rest` (settling rubble, below) and `heat_floor` (hot cells): world cells within
  0.5 K / level² of the world temperature leave the heat list (at most 20 K), and a blast's fireball flashes ground that
  cannot burn only within level × its radius (a barrage listed 500k warm soil cells; now ~140k). `gas_floor` (gas cells):
  traces under 0.02 % / level² are dropped (at most 0.5 %), and smoke vents into open sky lower over its source
  (40 m × level, at least 12 m; gas left above is cleared once). Barrage M aftermath: 3.7M gas cells → 1.0M.
  `PRESET_WORK` numbers are first guesses (a 4 m house fire is already 42k fires / 90k hot cells): calibrate in S2a.
- **Pools** (hard limits): puffs, effect chips/sparks, fluid particles, world pages, gas pages, pieces — use, ceiling and
  drops (refused or overwritten at the ceiling) in F3 and `gov`/`mem`.
**Settling rubble (S2b):** pieces that broke off the world are `Body::debris`; asleep `SETTLE_FAR_S` (6 s) beyond 12 m
or `SETTLE_NEAR_S` (40 s) beyond 3 m of the player (× `merge_rest`), not burning or held, and resting on the world, they
bake back into it (`bake_body`: the rotated shape sampled at world cell centres, material/shade/crack/burn/heat kept)
twice a second, at most 6 a pass, farthest first; over the soft cap (160 × `live_pieces`) any resting rubble goes after
1 s, and at the hard cap (`MAX_BODIES` 250) rubble settles before anything is dissolved. A collapse burst makes at most
`PIECES_PER_EVENT` (32) pieces in 0.5 s; later components fall unbroken. `still` (seconds at rest) survives a wake that
leaves the piece calm (an edit or fire beside it) and resets only when it moves, so rubble beside a fire settles. F3/`gov`: pieces broke off / settled.
F3 shows a governor column beside the perf one (budget, spend, each knob, work over budget in orange, pools near their ceiling); console
`gov [on|off|preset N]`. Left: tools, rockets and fire spawn some particles straight into the pools (not scaled).

## [levels] Fidelity by distance and the near inferno (Built 2026-12-14, S2b–S2d round 2)
Distance is horizontal from the player (heat, gas) or from the camera (puffs, sound) in big worlds; the test room runs
everything at full rate. Each rule keeps totals (heat, gas, fuel) and only changes how often or how finely they step.
- **Fixed tick catch-up** (`present.rs`): ticks per frame capped by measured tick cost (`CATCHUP_MS` 30 / tick ms, 1–4);
  the rest is dropped (slow motion instead of a spiral). F3 worst frame: work, ticks, true outside-frame time.
- **Heat** (`thermal.rs`): full rate within `HEAT_NEAR_M` 16 m, every 4th thermal tick to 64 m (`HEAT_MID_EVERY`), every
  16th beyond (`HEAT_FAR_EVERY`), with the longer step; phase by 1.6 m block (`heat_stride`). Loose pieces in the
  contact pass take the same turns; their surfaces look up world heat directly (no map of every hot cell: 150–230 ms
  a pass in a barrage). `Game::melting` holds part-melted cells for the renderer. Glow instances skip cells > 120 m.
- **Fireballs** (`fire.rs` `blast_ignite`): an area weapon (tool `detail` 1) flashes bare ground only in the crater core
  (`AREA_BARE` 0.3 of the ball); what burns is lit all the way. Barrage hot cells 700k → 2k.
- **Gas** (`gas.rs`): the 20 cm grid within `GAS_NEAR_M` 32 m; smoke made beyond turns into column puffs
  (`far_smoke`, other species dropped), clouds wholly beyond `GAS_KEEP_M` 48 m leave the grid as puffs. Hot cells and
  fires are gathered once a gas tick over the thread pool (`gather_heat`).
- **Smoke puffs** (`fluids.rs`): beyond `PUFF_NEAR_M` 40 m from the camera a puff is an effect: open air, no collision
  tests (each could run the terrain generator for an unbuilt page: 40 ms frames under a far meteor shower).
- **Support** (`world.rs`): removing natural ground (`Material::smooth`) with nothing built on it queues no support
  check (craters, lava eating a field), in `clear_cell` and `clear_many`.
- **Fire budget**: over `BUDGET` (4000) burning cells, they step in cell order, `BUDGET` a tick, sorted once a pass
  (`Game::fire_order`); spread evenly instead, a house fire draws its air down everywhere and mostly smothers.
- **Pieces** (`bodies.rs`): rubble burnt or carved below `CRUMB` (20) cells crumbles to chips; a small wake (≤
  `WAKE_TOUCH_M` 0.45 m: a cell burning out, melting) wakes only pieces with a cell that close, not every bounding
  sphere; over `CROWD` (48) awake pieces the calm test loosens to 0.3 m/s, 0.8 rad/s.
- **Ground tiles** (app `ground.rs`): tiles over window edits go to the ground worker first in line (one built on the
  main thread cost 5–9 ms under flowing lava).
- **Sound** (`fx.rs`): `Fx::at(p, ..)` plays sim sounds as coming from `p`: full within `EAR_NEAR_M` 6 m of the camera
  (`Fx::ear`), then (6 / d)^1.3, dropped under 1 %; blasts (`at_reach` ×8) carry 8 times as far. Fire crackle comes from
  the nearest flame; impacts, crumble, glass, metal, gas flashes from where they happen. UI sounds stay full.
- **Support checks off the main thread** (round 4 step 2): the main thread copies only the stored pages over an edit
  box's columns (`SnapSrc::take`, ~1 ms); the worker finds the box's top, generates the rest and solves, landing
  `STAB_DELAY` + cells / `STAB_CELLS_PER_TICK` (400k, at most +15) ticks later. Main-thread cost 16–31 ms → ≤ 2.3 ms
  (RPG house, barrage, lava). Set liquid (`columns.rs`) queues no check: it fills up from what it lies on.
- **Pieces by distance** (`bodies.rs` `fracture_max`): a component breaks into up to 16 chunks within 30 m of the player,
  fewer and bigger past that (16 × 30 / d), whole past 150 m.
- **Near draws merged** (app `render.rs`): opaque near-chunk meshes are merged per 2³ chunks (3.2 m, `NEAR_GROUP`); a
  chunk that just changed draws on its own and its run of the group's index buffer is skipped until the group has been
  still for 0.75 s and is merged again (≤ 2 ms a frame). Barrage wreckage: near draws ~300 → ~90.
- **Crater ground** (`terrain.rs` scars): the bowl is churned soil with clay patches and stones (slag only at the very
  centre), the rim and levelled ring soil, clay and stones thrown out in radial streaks, grass surviving in tufts toward
  the outer edge; all pinned to the world by noise.
Open: the near inferno (street fire 49 / 96 ms after S2 round 3: one gas box stepping ~290k cells is a 40–50 ms tick;
splitting it needs a new design), coarse 20 cm fire/heat cells, plane-cut brush, event coalescing (sounds and
flashes merged per tick), governor knobs still unwired (`far_levels`, `zone_size`).

## [attention] Attention: what the player can see decides what runs (Built 2026-12-14, S2a)
Decision (user, 2026-12-17): **sim layer vs visual layer.** Every system's sim is coarse, can be fast-forwarded,
resolved, ended early or switched off; what the player sees always runs at real speed and only reads the sim.
Fast-forward shortens lifetimes and speeds hidden state (fuel, cooling, settling), never the motion of anything visible
(smoke drifts at its own speed and disperses sooner). Layers nothing visible needs (heat, warm air, gas) run only where
something needs them. Effects of one kind close together share one grid or cloud (merge, never overlap).
Decision (user, 2026-12-14): no full sims in the background, and no slow ones either (slow only hangs longer). Far
events are **resolved** to their end result at once and free their resources; hidden ones **fast-forward**; work near
the player has **hard budgets**, and work over budget is finished in one step or turned into an effect, never queued.
- **Classes** (core `attention.rs`, `Eye`): *View* (inside `NEAR_M` 80 m and in front, `VIEW_COS` −0.2), *Hidden* (behind
  the camera and past `HIDE_M` 18 m), *Far* (past 80 m). `Eye::rate`: Hidden runs ×`FF` 4 (only what is behind the camera; since 2026-12-17
the bulk switch no longer makes in-view things Hidden, it shortens fire lives).
- **Round 4 step 4 (2026-12-14):** the governor's `far_levels` knob shrinks the bubble to as little as 40 m
  (`Eye::near`). **Bulk switch** (`Game::bulk`): burning cells past `BULK_ON` 3× the fire budget (or hot cells 6× the
  heat budget) fast-forward everything past `HIDE_M`, in view or not, until under `BULK_OFF` 1.5×. **Hot-cell
  budget** (`Game::therm_mul`): when a thermal tick steps more cells than the heat budget, mid and far strides double
  (up to ×16, longer steps, `limit_g` keeps them stable), and halve again under 30 %. Hot pieces step on the pool
  with the same strides (`thermal_bodies`; a burning street's ~100 pieces cost 13–16 ms serially). **Aftermath**:
  over the heat budget, lukewarm cells (under `AFTER_K` 40 K, not burning) past `HIDE_M` are let go in the far-heat
  pass. **Fire sound**: only flames within `FIRE_HEAR_M` 60 m count; the level eases in, fades out after the fire,
  crackles from the nearest flame and adds a low roar when loud. `zone_size` scales the big-fire threshold and plume
  column size (`[bigevents]` Clouds).
- **Far resolve** (`Resolved` counters, F3 attention rows): far fires are charred to burn 15 and put out through a queue
  (4000 a tick, re-sorted every 5 fire ticks) with a stand-in smoke **plume** per 12 m cell (`PLUME_S` 40 s); far
  pieces (awake, burning or restless debris) **drop and settle**: the gap below each column is found, the piece moves
  down and bakes into the world or sleeps (4 a tick, farthest first); far warm cells that are not burning or fed let go
  (every 8 heat ticks).
- **Near budgets**: burning pieces take turns over 3000 cells (stride, tick scaled); an awake-piece hard cap
  (`work_budget[0]`) settles hidden debris, crumbles small pieces, rests slow ones (16 a tick, into `pools[BODIES]
  .dropped`); the full-rate heat radius shrinks with hot cells over budget (`heat_near_m`); wet cells take turns over
  15k (`MOIST_BUDGET`); gas gathers its heat half a tick ahead and steps every other tick with the double step past
  `GAS_HEAVY` 150k cells; gas pages are capped at `GAS_PAGE_CAP` 6000 (the keep radius shrinks over it). App: piece
  re-meshes in parallel with a cell budget, far-terrain column rescans and stale LOD clusters near the camera wait.
- QA: `outskirts-barrage-walk-away`, `outskirts-fire-behind`, `outskirts-fire-left-behind`; tests bigworld.rs.

## [bigevents] Big events at their own size (Built 2026-12-14, S2e)
A 100 m nuke cannot go through the 5 cm carve (billions of cells). What it does is written into the **generator**; how it
looks is a table-driven **spectacle** of scripted puffs.
- **Scars** (core `terrain.rs` `Scar`): crater (radius, depth; floor `y − depth·(1 − (d/r)²)`, slag top), a thrown-up
  rim to 1.3 r, a **levelled ring** to `level_r` where structures stand at most `stump` m and the ground is burnt to
  soil. The generator applies scars when it makes a column or a page (`scar_filter`), so near, LOD, ground, occupancy
  and far meshers all see it (each skips structure cells above `scar_cut`). Edited store chunks in range are filtered
  once; in-memory pages are cut column by column (`apply_scar`); the generator caches get a new id (`Layer::regen`);
  the renderer drains `Game::scar_boxes` to rebuild what overlaps.
- **Rows** (core `bigevent.rs` `BIG`): Nuke (crater 40 m, depth 14, levelled to 100 m, stumps 0.6 m, push 220 m,
  kills 130 m, burns 140 m, 80 ring fires) and Fuel depot (10 / 3 / 25 m). Bodies inside the ring are removed, the rest
  pushed; people killed or knocked over; ring fires outside the Far class.
- **Spectacles** (`SHOWS`): mushroom cloud (flash, fireball, ground ring at 160 m/s, stem, a rolling cap rising to
  420 m over 22 s, then 70 s while the cap spreads 60 % wider and thins away) and fireball (35 s), drawn as clouds (below). The boom arrives at distance / 343 m/s.
- **Clouds** (round 4 step 3): `Game::clouds()` lists up to 16 big clouds nearest the camera — shows (cap height and
  radius, stem, fireball, ground ring, heat, fade), far fire plumes and a big near fire's smoke columns (`fire_cols`:
  past `BIG_FIRE_ON` 6000 burning cells, back under 4000, smoke goes per `FIRE_COL_M` 6 m column to a plume, not the
  gas grid). The app passes them as a uniform (`smoke.wgsl` `CloudU`) and `cloud_march` marches them in the smoke
  pass (72 steps across the hit spheres, a third of that inside): shape × noise (lumps scale with the cloud, cap noise
  rotates round the tube so it rolls), sun light from 3 shape samples (single + multiple scattering), ambient from sky
  and ground, glow from fire colour × heat². Near smoke is composited over them. Radio calls `Nuke` and `Fuel depot blast` (`Effect::Big`).
- Cost: the nuke applies in ~70 ms of core time in a test, a 27 ms frame in the game; stress `nuke` 6.3 / 12.6 ms.
  Test `a_nuke_is_a_scar_in_the_generator_not_billions_of_cells`; QA `outskirts-nuke`.
Aging (2026-12-15): a show's billows run on a motion time that saturates at ~25 s (25·(1−e^(−t/25))), so they settle
instead of streaming through a fixed shape; the base surge spreads to 1.7× over ~45 s with its density divided by the spread²
(same smoke, wider and thinner).

## [calls] Field radio and calls (Built 2026-12-13, S2b)
Core `calls.rs` (`CALLS` table), tool 15 "Field radio" (`tools::RADIO`, Kind::Call, sandbox; in the backpack, Tab; its aim, `Game::call_aim`, is a voxel ray to 64 m then the terrain height field in 1 %-of-distance strides to 2 km, ≤ 4 ms):
click calls in the picked event where you aim (up to 2 km); Q wheel picks, R cycles size S/M/L (area ×0.5/1/2,
count likewise). Calls: artillery barrage (80 shells / 10 s, 30 m ring), meteor shower (100 / 12 s, 60 m), water flood
(9000 particles / 13 s at an entry point), lava flood (4500), firestorm (60 small ignitions on surfaces / 3 s, 8 m),
junk drop (120 crates / 4 s). Shells and meteors are `rocket::ROCKETS` rows (`SHELL`, `METEOR`: from 320/520 m up along
one bearing per call, blast radius 2.2/3.2 m via `explode_r`). Each call runs as ordinary simulation (in replays).
Markers (renderer, drawn through walls): aim ring with a dashed inner ring, centre cross and a post (areas), or a
small ring with a column of light (flood entry points); running calls keep a ring that fades as they finish. Console:
`call [list|clear|NAME [S|M|L]]` at the aim; headless `call NAME [S|M|L] [X Z]`. Max 8 calls at once.

## [perf] Performance targets
Details, budget, Teardown notes and the plan: `docs/PERFORMANCE.md`.
**Target (user, 2026-12-14): ≥ 60 fps average, no frame over 33.3 ms, in every scenario (stress suite included), on weak
machines (GTX 1060 / Steam Deck class).** QA `STRESS_AVG` 16.7 / `STRESS_WORST` 33.3 ms (notes until met).
60 fps at 1080p on a mid GPU in the test room; 144 fps on the RTX 4070 at 1440p (now ~170 fps with fire, blast smoke and 2 600 water
particles). Measured (cloud CPU): build 17 ms, whole-room stability ~20 ms, full mesh 0.1 s / 0.92 M triangles.
RTX 4070, 1080p, sim + shadows + HUD, headless bench: ~200 fps idle, ~120 fps during a pipe-bomb blast (volumetric smoke + splashing
water), ~145 fps while spraying the water gun.
Edits remesh only touched chunks; stability runs regionally.

## [lessons] Engineering lessons (keep; each one cost a debugging round)
- Contact heat must melt what it pushes past `melt + lk` in the same pass; applied after the melt check, cells sat over it.
- A small body cell group under 20 cells bursts into particles in `create_body`: mined pieces use `build_body`.
- Demo props break global-count tests: keep tests on the demo-free room and count locally.
- Shaders carry the world size as literals (voxel/gi/fog_cs/smoke.wgsl): resizing the world without them read the
  GI/occupancy with the wrong stride everywhere (black patches, dark water). `render::check_shader_dims` now asserts
  them at start.
- `Body::impulse` takes cell-mass units: an impulse in N·s must be divided by `KG_PER_M` (punches were 8× too weak).
- Grips must slip before anything tears: a held point pulled past `GRIP_SLIP` lets go, and links at the held point never
  tear. Otherwise every grab rips cloth and rope.
- Tune cloth against wind with a drag coefficient and a cap on how much of the wind speed a step can give, not with
  stiffness: stiff cloth still whips.
- Test hits on solid targets: a punch ray entered an open-topped crate and hit nothing, which looked like a weak punch.
- One input per intent: a grab that throws on release made people throw (and break) the crucible by accident. Grab and
  release = put down; throwing is its own deliberate hold.
- Time-box tuning of a single emergent result (the knife casting): mark the test `#[ignore]`, log the limit, move on.
- **Water:** plain SPH-lite was stiff; position-based fluids fixed feel. PBF compresses ~25% against walls unless solid voxels act
  as boundary particles in the density sum. Collide with an axis sweep, never a point test (fast jets tunnel). Spawning threads per
  parallel loop cost more than the loop: use the persistent pool.
- **Pool latency:** a condvar wake on Windows costs 0.1–1+ ms; workers must stay hot (spin, then yield) across a frame.
- **Screen-space water refraction** needs the glass in the opaque scene copy, or droplets in front of glass render black.
- **Smoke:** too much buoyancy empties the room in seconds; spawn blast puffs in the upper half-ball (lower half sticks in the floor)
  and float puffs out of solids. Shape comes from motion kinds (column / plume ring vortex / drift), not from more particles.
- **Frame pacing on Windows:** never drive frames from `RedrawRequested`; WM_PAINT is starved by raw mouse input. Use `about_to_wait`.
- **egui text** caches layouts by (text, size, colour): continuously scaled or tinted world labels re-layout and re-rasterise glyphs
  every frame. Quantise size and colour.
- **Half-res volumetrics** with a depth-aware upsample look identical to full res for soft smoke at a third of the cost.
- **egui Areas fade in** by default (`fade_in(false)` for debug UI), which also makes headless shots show them half transparent.
- **Light through walls:** a DDA that counts steps from the distance (not the summed cell span) skips cells on diagonal rays and
  leaks light through 15 cm armor. Step count = |Δx|+|Δy|+|Δz| cells. Loose bodies must be stamped into the occupancy too.
- **Heat in real units:** a hand-tuned cooling rate made metal set in seconds and re-weld a lance kerf. Latent heat + real heat
  capacity/conductivity/emissivity gives minutes, and every material/fluid differs by its row only. Watch thresholds that equal
  each other (fire `FLAME_T` = wood `melt` burned every flame away in 0.8 s).
- **Bash on Windows:** `cat > file` with no heredoc blocks on stdin forever; write scripts to the scratchpad with a heredoc.
- **Measure in the real loop:** the "outside frame" figure (wall time minus own work) found the input-starvation bug that per-system
  timers could not see.

- **A test must fail without the feature:** the first carry test passed with carrying switched off (a gentle walk
  spills nothing). Run every new test once with the rule disabled; a hard yank told them apart (8 vs 23 of 30).
- **Moving fluid by hand before the fluid step:** if you set both position and velocity, the step moves it again;
  place it `v·dt` short.

## [prototype-map] Where things live in the prototype
`MAT` materials · `TOOLS`, `AMMO` · `build()` level · `stab()` support · `deformSheet`, `rasterSheet` · `chipAt`/`wear` · heat (`heatAt`, glow) ·
bodies (`Body`, contacts, grab) · water (`RHO0 … WVMAX`, line ~787) · smoke · player (`PW, STAND, CROUCH, STEP` line ~844).

### Fire, gas, water and heat end too (Built 2026-12-24, round 3; big world only)
The test room keeps its sealed gas, slow melts and forge. A clock starts when the source stops: embers, fuel fires, taps,
open-water inflow and tools in use hold theirs at zero. Budgets count work, never time.
- **Fire**: a place burns 10-20 s (`fireclock`), a loose piece 20 s at most however far it rolls; then charred and out.
- **Gas**: gone 20 s after its last inflow, thinning over the last 5 s. Gas shut in a room (`roomair`) stays.
- **Flowing liquid**: 15 s after its last source it is brought to rest. `ends::Still` finds the level pools by fill and spill
  over beds and sills, a fixed number of steps a tick; the surface moves there in 2.5 s with its volume. Puddle edges stand up
  to 5 cm. Thin sheets soak in (`cols.soaked`), what reaches open water is `cols.to_open`. Lava then sets, 6,000 cells a tick.
- **Heat**: 30 s after its last source, world temperature. Clocks are per 2 m zone and loose piece; heat creeping from a fed
  place counts as fed. Trades that only even out heat (a puddle and the floor) use `trade_heat_*` and are no source.
- **Ice** that sets on water in the warm is on the heat list and thaws back into that water (it used to stay for ever).
- Found on the way: `thermal_world` cut 63-bit cell ids to 32 bits, so heat passed to a new neighbour warmed a cell deep in the
  rock instead. World cells really conduct now. A walled lava pool lost a third of its volume as it set; now none.
- **Replays**: fire, gas, wetness, casts, reactions and the like walked std maps in random order. Maps whose order matters use
  `thermal::FixMap` / `FixSet` / `CellMap`. Tests `everything_at_once_replays_the_same_*`.
- **The fire's step is spread out**: cells on the fire tick, block fires in 4 shares on the ticks after it (`block_share`), a long list
  of burning cells is made one fire tick and sorted the next, the warm cells' pass comes in turns by ground column. It all landed
  on one frame in six.
- **Never walk a piece's whole box**: it can be hundreds of metres. `flames_heat` looked in every half metre round each piece: 3.8 s a
  fire tick while a tower's top fell with anything burning anywhere (found by a QA run of 347 s; test `a_fire_beside_a_huge_piece_*`).
- **Measured** (as above, final build; other load on the PC moved the storm on both builds alike, compared back to back):

| Scene | Round 2 build | Round 3 build |
|---|---|---|
| Titan, 1500 frames | worst 41-44, 1-2 over | 42-43, 1-2 over |
| 5 charges, 720 frames | 37-43, 3 over | 35-54, 1 over |
| House fire, 600 frames | 25-26, average 8.8 | 18-22, average 9.0 |
| Meteor storm, 1800 frames | 60-78, 31-49 over | 65-97, 41-48 over |

- Not reached: a house fire wholly under 16.7 ms (its worst frames are the first half second after lighting).
- Tests `ends.rs`; QA `outskirts-sims-end`. Known: on a long slope the search can run past 15 s (`unfinished` allows 2 s for flow, 4 for heat,
  1 for fire and gas); lava rock still queued to be written and far fires' stand-in plumes (40 s) are not reported.

## [detail] The coarse core and optional detail sims (Built 2026-12-24; `detail.rs`, round 3 of ARCHITECTURE-REVIEW.md)
- The core always runs and is coarse. What is finer is a row of `DETAILS`: chemistry, heat, soft, electricity, radiation,
  moisture, fire-cells, casting, gas, particles. A row holds its name, what it does, what the core does without it (`off`),
  how much it has going (`live`), how it hands over (`end`) and starts (`begin`).
- **A project lists the ones it uses**: `detail = gas, heat` in project.txt (`all`, `none`; no such line = core only; read
  again while the game runs). Without a project folder all run. Smokesteel lists all ten.
- One that is off gets no update and no scan; what would feed it takes the core's result. Turned off in the middle, it hands
  over with its mass: drops join the columns, burning cells become block fires or char, ropes become stiff pieces, gas drifts
  off as puffs. Rows hand over in table order, so a later one takes what an earlier one leaves.
- `Game::fires` and `Game::water` are only trays when their sim is off, emptied into the core each tick (6 blocks, 1,500
  drops), so no caller asks which sim runs. Without heat a flame lights a cell with the odds of its share of the heat needed.
- `Cmd::Detail` is a command, so it is in recordings. The debug layer's freeze bits are something else: they hold a sim still.
- **To add a sim**: a row, a `detail_on` check where it is fed and updated, and an `end`.
- Script `detail all|none|NAMES`, metric `detail_left` (counted by `unfinished`), F3 Systems tab. Tests `detail.rs`, QA
  `outskirts-detail-off`. Known: liquid walled in on every side goes off as steam; no visible jet from a tap without particles.

## [drawbudget] Drawing size and memory (Built 2026-12-24; app `budget.rs`, round 3)
- **3D resolution**: the scene is drawn at 100/85/75/67/50 % of the window and scaled up in the tone pass by a 12-tap filter
  that follows edges; HUD and menus stay full size; 100 % takes the old path. `Auto` steps by the median GPU time of 31 frames
  against 13 ms, two steps down when far over, up only when the larger size should fit, waiting longer each time that fails.
  Drawing only; the simulation never reads it. Headless runs use 100 % unless a script says `renderscale SHARE|auto`.
- **`MEMORY`**: one row per limit, one number per preset, and what gives way: near meshes (900 MB, Weak 350; their reach comes in
  from 40 m, never under 10, so a dense place can exceed it), far meshes (500 / 300; tall buildings become stand-ins nearer),
  free room in mesh pools (220 / 110). What is let go is drawn coarser and built again on approach.
- **Mesh pools** are 61 MB. Over their free room the emptiest pool's meshes move out, 16 MB a call, and it is freed. They
  used to grow to 34 pools (2.4 GB) with a third in use: that was most of the memory.
- **Weak preset**: Auto resolution, the smaller column, 1K sun shadows, no lamp shadows, low GI and fog, no bloom. Picked on
  first start for integrated GPUs or under 6.5 GB of GPU budget; an existing settings file wins.
- `mem` splits the process into GPU, shared, heap and rest, with parts, pools and limits.
- Process MB at 2560x1369, before / High / Weak at 67 %: downtown 4200-4650 / 3050-3500 / 2450-2750, village 4384 / 2393 / 2037, Titan
  ~2200 / 1830 / 1425. **Not measured on a GTX 1060 or Steam Deck: we have none.**
