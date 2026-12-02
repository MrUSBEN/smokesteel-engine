# Smokesteel engine spec

The record of how every system works and the tuned numbers that make it feel right. The prototype
`prototype/vault-toy.html` is the reference implementation: when this doc and the prototype disagree, the
prototype's behaviour wins unless a section says **Locked** here. Grep a tag (`## [heat]`) and read only that section.

Status words: Idea, Planned, Built, Tested, Dropped (features); Draft, Locked, Superseded (decisions).

## [overview] What Smokesteel is
A custom Rust voxel engine and editor for small, fully destructible worlds, and the heist game built in it. Physics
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
- Core modules: `world`, `level`, `material`, `sheet`, `stability`, `raycast`, `tools`, `damage`, `heat`, `bodies`, `fx`, `fluids` (water PBF + smoke),
  `player`, `actions`, `math`, `game` (`Game::step`, per-system `Prof` timers), `pool` (worker pool).
- Planned splits once they grow: `smokesteel_render`, `smokesteel_game` (tools, economy, player), `levels/` data.

## [voxel] World grid (Built)
- Voxel edge **VS = 0.05 m** (5 cm). Locked: 10 cm looked too blocky for dented metal.
- Test room grid 320 × 80 × 320 = 16 m × 4 m × 16 m, index `x + NX*(z + NZ*y)`. Dense `Vec<u8>` per field.
- Per voxel: `mat` (material id), `shade` (colour variation 0-255), `crack` (0-3), `burn` (0-15), `owner` (sheet id, 0 = none).
- Floor = bedrock y 0..4 (top at 0.2 m). Perimeter bedrock walls to y 60. `get(y<0)` returns bedrock.
- `hash(x,y,z)` is bit-identical to the prototype so patterns match. `shade_for` gives brick courses + mortar (mortar shade < 40), wood planks, vault panel lines every 20 cells, mottled metal.
- Larger levels (Planned, M5): sparse 32³ bricks with a palette, same API.

## [materials] Material table (Built)
Ids 0-16, see `material.rs` (single source). Key columns: tier (tool power needed), class (SOFT/MASONRY/METAL/LOOT/FIXED),
span (support, cells), melt (heat to melt), sheet props (k stiffness, tear, pierce), tough (fatigue absorbed), value ($/voxel).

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
Loot (cash $3/8, jewels $10/8, gold $25/8 per voxel) has tier 99: never broken, only grabbed.

## [stability] Structural support (Built, Tested)
- 0-1 BFS from bedrock. Moving **up costs 0** (load rests on what is below); sideways or down costs 1. A voxel holds while cost ≤ its material's span.
- **Loot never supports non-loot** (fixed hovering dented metal resting on gold).
- Metal also links across the 12 voxel **edges** so stepped dents stay one piece: cost +1 if the edge step has a vertical part, +2 if both parts are horizontal (keeps cost ≥ horizontal distance).
- Regional recompute: box around the edit ± `MAX_SPAN + 2` (50) cells, full height, seeded from stored `dist` of the ring just outside. Tests prove it matches a full recompute.
- Unsupported connected components (6-neighbour, plus edges between metal) become loose bodies.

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
Per-voxel heat map. Beam tools add heat within radius r at `rate`/s up to their `maxT`: blowtorch rate 16, maxT 12; lance rate 30, maxT 40.
A voxel melts when heat ≥ its `melt` (so the torch can never melt armor 18 or vault 30). Heat spreads to neighbours, cools at **2.2/s**.
Hot voxels glow (additive instanced mesh, colour by heat). Wood burns (soot `burn`, smoke). Water hitting hot metal makes steam.
Lance is heavy: while firing, move speed ×0.4 and aim speed ×0.33, plus a spool-up. Beam heat uses elapsed-time ticks (frame-rate independent).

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

## [render] Renderer (M1 Built in app crate)
Chunks of 16³, one quad per exposed face, per-corner AO (0-3, diagonal flipped by AO), separate glass mesh (alpha .36); bedrock faces
in their own mesh so they receive but never cast shadows (prototype draws bedrock as planes).
Lighting matches three.js r128 with no output encoding: Lambert on raw sRGB numbers, written to a UNORM (non-sRGB) target.
Hemisphere e8f0ff/5a4c3e ×0.62, sun fff0d8 ×0.85 from (+4,14,−5) with a 3072² PCF shadow map (ortho ±11 m, near 1, far 40),
up to 3 point lights (flash, torch, muzzle; attenuation (1−d/range)²), linear fog 18–42 m in sky a9c3d6, FOV 72, MSAA 4×.
Everything else is instanced: bodies, lit debris cubes, additive glow (sparks, fire, hot voxels, lance beam, tracers), view-model parts
with depth squashed in front of the world.
Frame: shadow map → opaque + glass (MSAA, resolved to a scene texture, depth kept) → linear depth → water passes → half-res smoke
march → main pass (water composite, additive, smoke upsample, overlays) → egui. Chunk draws are frustum-culled (camera for the scene,
the sun's box for shadows). GPU timestamps around each pass feed the F3 overlay. Frames are driven from winit `about_to_wait`
(not `RedrawRequested`, which mouse input starves on Windows).
Planned (M6): sparse brick ray marching for far detail, SSAO.

## [juice] Feel (from the prototype, keep all of it)
Hit stop on heavy blows, camera shake scaled by impact, tool swing animations that visibly connect, sparks and chunks on every hit,
crack textures, dust puffs, sound per material (M4). Reference: Brad Woods "Juice" notes.

## [ui] UI
HUD (egui, Built): money with bump, mode pill, crosshair states (hit/bad/grab), look text, hint, tool bar 1-8, key help, "+$" pops,
exhibit labels projected from the world with an occlusion raycast and fog (font sizes snap to a 7% ladder so egui's text caches hit),
start/pause card, tool shop.
Debug (`debug.rs`, Built): **F3** perf overlay (fps, min/max, 1% low, spikes, frame graph, CPU per system, GPU per pass, worst frame
breakdown, counts); **` / F1** console with history (`help`, `perf`, `vsync`, `fpscap`, `timescale`, `shadows`, `smokeres`, `sandbox`,
`money`, `tool`, `boom`, `fire`, `water`, `clear`, `pos`, `tp`, `quit`). Game input pauses while the console is open. Fonts load from Windows
(Bahnschrift display, Segoe UI body). Later: shop at the van, editor panels.

## [testing] Testing
`cargo test -p smokesteel_core`: unit/integration tests that lock prototype numbers (hash, loot totals, support, regional = global).
Every ported system gets a headless test first. App changes are checked headlessly, never by opening windows on the user's screen:
`smokesteel --shot out.png [--size WxH] [--script "sandbox; pos 4.8 6.3; aim 4.8 1 7.2; tool 2; down 0; wait 1; shot a.png"]`
renders offscreen at a fixed 60 Hz (commands listed in `headless.rs`; `bench N` times N frames). `smokesteel --selftest` runs
300 frames in a hidden, never-focused window to check the real surface/egui/audio path.

## [perf] Performance targets
Details, budget, Teardown notes and the plan: `docs/PERFORMANCE.md`.
60 fps at 1080p on a mid GPU in the test room; 144 fps on the RTX 4070 at 1440p (now ~170 fps with fire, blast smoke and 2 600 water
particles). Measured (cloud CPU): build 17 ms, whole-room stability ~20 ms, full mesh 0.1 s / 0.92 M triangles.
RTX 4070, 1080p, sim + shadows + HUD, headless bench: ~200 fps idle, ~120 fps during a pipe-bomb blast (volumetric smoke + splashing
water), ~145 fps while spraying the water gun.
Edits remesh only touched chunks; stability runs regionally.

## [lessons] Engineering lessons (keep; each one cost a debugging round)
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
- **Measure in the real loop:** the "outside frame" figure (wall time minus own work) found the input-starvation bug that per-system
  timers could not see.

## [prototype-map] Where things live in the prototype
`MAT` materials · `TOOLS`, `AMMO` · `build()` level · `stab()` support · `deformSheet`, `rasterSheet` · `chipAt`/`wear` · heat (`heatAt`, glow) ·
bodies (`Body`, contacts, grab) · water (`RHO0 … WVMAX`, line ~787) · smoke · player (`PW, STAND, CROUCH, STEP` line ~844).
