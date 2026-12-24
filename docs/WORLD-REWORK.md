# World rework: no active box (design, 2026-12-12)

> Status (2026-12-24): built. This is the design it was built from; how it works now is in ENGINE-SPEC `[bigworld]`, `[ends]`, `[detail]`.

## Why
The big world is a dense 24 × 4 × 25.6 m voxel **window** (480 × 80 × 512 cells, 5 cm) that follows the player.
Everything else is different: stored chunks drawn as far LOD (`lod.rs`, 20/40/80 cm), lit by open-sky ambient instead
of the window's GI, and simulated by coarse layers (`coarse.rs`, `farsim.rs`, `collapse.rs`). The user's play-test
(2026-12-12) shows what that costs:

- **The box shows.** Walls change lighting at the window's top (4 m: half a house), roofs above it are 20 cm LOD with
  hard steps, and moving fast streams the window and pops detail and light.
- **Sims stop at the box.** A rocket hole, fire or collapse is only full detail inside it; half a house simulates.
- **Every system pays twice.** Each sim has a window version and a coarse version with down/up converters; each
  renderer feature has a window and a far path. Bugs live in the hand-offs (smoke cloud, out-of-window indices).

The fix is the one the ground already got: **one representation for the whole world, detail chosen by distance and
activity, never by a box.**

## Goals
1. Nothing about the look depends on where a box is: same meshing, materials and lighting near and far; detail fades
   by screen size with no hard switch, and no light band anywhere.
2. Any voxel anywhere can be edited and simulated. What simulates is decided by **activity** (fire, heat, fluid, loose
   structure, bodies, people); *how finely* it simulates is decided by **attention and budget** (section 5): full 5 cm
   detail where the player is and what they touch, the same rules at coarser sizes elsewhere. Never scripted.
3. Cost scales with what is happening and what is on screen, not with world size; GTX 1060 / Steam Deck budget holds.
4. Multiplayer-ready: no single "player box"; several players or cameras are just several interest points.

## Decisions (user, 2026-12-12)
- **Infinite procedural worlds** must be supported (not only the 2 × 2 km Outskirts): 64-bit global cell coordinates,
  generators as the base of every chunk, edits stored on disk and streamed.
- **Hard budgets, dynamic allocation**: every system gets a per-frame ms budget and memory cap, shared out by priority;
  far or overloaded activity slows down, the frame does not. Steam Deck stays smooth.
- **Order**: look first (R1, R2), then storage and sims (S1–S3).
- **Far activity keeps running** (user changed this the same day: long-range artillery and spotting need far results
  to be real and visible). Far activity runs under the budgets with coarser time steps (sim LOD of the same rules).
  Interest points are players plus anything that observes for them (spotters, drones, cameras, artillery targets).
  Freeze-and-catch-up is only an overload fallback and an optional per-game setting, never the default.
- **Saves hold edits, never meshes**: recipe + edits (big deterministic events as brush operations, chaotic sim results
  as compressed cell diffs, compacted over time); meshes and far-view mips are rebuilt or kept as a disposable cache.
  Save size levers, in order: store state layers only (material, fill, char; shade and owner are derived); per-chunk
  palette + bit packing + zstd; dedupe identical chunks; rubble and burnt interiors stored at 20 cm with seeded 5 cm
  detail regenerated on load; settled debris bodies as source + transform; optional per-game reclaim of tiny debris.
  Estimates (to be measured in S4): burnt house ~20–100 KB, nuked town ~1–5 MB, 30 h of heavy play ~5–30 MB. The same
  compact edits are what multiplayer will send.
- **Look**: voxels are the sim substrate; what is drawn is a mesh made from them, smooth or sharp-edged per material
  (ground, rock, snow, debris smooth; masonry, wood, metal, glass sharp). Cells carry a fill amount so burning,
  corrosion, melting and freezing move surfaces gradually. Untouched content is a recipe (generator or prefab) with a
  cached mesh from the same mesher; touched chunks are voxelised, simulated, re-meshed and saved as edits.
- **Fidelity levels (user, 2026-12-13, after the S1b/round-1 play-test: one RPG'd house = 8 fps):** full 5 cm detail
  everywhere is right for sim tools, not for a game world. Detail follows attention; everything else runs the same
  rules at coarser sizes, conserving what it carries, so results stay emergent (not scripted) and a nuke must keep the
  game running. Design: section 5. Replaces S1b's "full sims run everywhere".
- Open, being discussed before any work starts: voxels as the sim substrate only, with lazily voxelised content and
  smooth/sharp meshes as the look (see the chat of 2026-12-12; to be written up once decided).

## Design

### 1. Storage: the sparse store is the world
- The world is the sparse chunk store (`store.rs`, 32³ cells = 1.6 m chunks), generated on demand from terrain and
  structures, edited chunks kept. Every cell layer the window has (material, shade, crack, burn, owner) moves into
  chunks; untouched chunks stay implicit (generator + "uniform" flag: all air, all solid).
- `World` becomes an API over chunks: `get/set(global x, y, z)`, chunk iteration, dirty and edit tracking per chunk.
  Global integer cell coordinates (i64-safe at 2 km) replace window indices; per-cell maps (heat, fire, cast, wear,
  moisture) key on global cells or live in chunk side-tables.
- A small hot cache of decoded chunks (LRU, bounded MB) serves the sims and the mesher; compressed or implicit beyond.

### 2. Rendering: one mesh path, continuous LOD
- **Chunk meshes at every distance** from the store with the window's mesher and material shading. LOD = voxel mips
  per chunk (5, 10, 20, 40, 80 cm) built on workers; level picked by projected size (screen-space error), not rings.
- **No pops:** a chunk changing level cross-fades over ~0.3 s (dithered, both levels drawn), and coarse levels keep
  silhouettes (a mip cell is solid if any child is, sloped roofs meshed with surface nets at ≥ 20 cm so they read as
  slopes, not stairs).
- Meshing is budgeted per frame, nearest-and-most-visible first; edits re-mesh their chunk and its mips only.
- Far terrain and ground tiles stay as they are (they already follow this model) and share the LOD selection.

### 3. Lighting: world-space, camera-centred, no box
- **Per-vertex sky visibility + AO baked at meshing** from the store's occupancy (works at every distance, costs nothing
  per frame, updates with edits). This replaces the window-only GI as the base ambient everywhere.
- **Bounce/indirect light from a clipmap**: 3–4 nested probe volumes around the camera (e.g. 0.4 / 1.6 / 6.4 m cells),
  each fed from voxel mips, blended across its outer 20 % so no edge shows; updated a few slices per frame. Replaces
  `gi.rs`'s fixed window volume. Reflections trace the same clipmap.
- Sun: cascaded shadow maps over all chunk meshes (the far cascade already does this). Lamps keep their shadow grids.

### 4. Simulation: activity islands, not a window
- **Active set** = chunks with something happening (fire, heat off ambient, fluid, gas, unstable or loose structure,
  bodies, people) plus a margin. Systems iterate active chunks only; quiet chunks cost nothing at any distance.
- **Budget scheduler**: each system has a per-frame ms budget; islands are ticked by priority (near or visible to a
  player first, the rest at a lower rate with larger dt) — the same rules near and far, so a far fire is the real fire
  at a slower tick, not a different model. Coarse layers (`coarse.rs`, `farsim.rs`) become only an overload fallback
  for when the budget is exceeded, then are removed if unneeded.
- **Structure** runs on whole buildings: support is computed per connected component across chunks (a burnt house
  falls as a whole, wherever it is).
- Gas/smoke: sparse 25 cm cells in active chunks, wind-driven outside; fluids: particles anywhere, store-backed when
  at rest. Bodies already work against the store.

### 5. Fidelity levels: one rule set, several sizes (decided 2026-12-13)
What the play-test showed: one house hit by four rockets gives ~160 debris pieces (bodies 14–16 ms, body re-mesh
40 ms in a frame, ~2300 draws), ~40k hot cells, a gas cloud box of 640k cells; 250 m away nothing sleeps and it all
still costs the same. A nuke is that ×1000. Fixing systems one by one only moves the bottleneck.

**Rules.**
1. **Same rules, coarser cells.** Each system has levels: **L0** detail (5 cm, today's sims), **L1** summary
   (20–40 cm or per piece), **L2** coarse (~1–2 m zones), **L3** settled (written into the store, costs nothing).
   Every level reads the same table columns (`MATERIALS`, `GASES`, `FLUIDS`…); a coarse cell carries totals (mass,
   energy, fuel, litres per species, material mix), never a scripted outcome.
2. **Conserve at every switch.** Demoting sums the fine cells into the coarse one; promoting spreads the totals back
   over the real geometry (fuel only where there is wood, water only where there is room) with seeded detail. Nothing
   is gained or lost by a level change, so a far fire burns exactly as long and a far flood fills the same crater.
3. **Attention picks the level, per island, not per box.** An island (connected activity: one fire, one cloud, one
   debris pile, one pool) gets a score from: distance to interest points (players, spotters, drones, cameras, targets),
   on screen and projected size, player contact (touched, aimed at, carried, standing in it: always L0), how fast it
   changes, and its size (a nuke-sized event starts coarse). Hysteresis and minimum dwell times stop flicker.
4. **Budgets in work units, not milliseconds.** Each system gets a per-frame budget of cells/bodies/particles
   (calibrated against ms on the target machines). Islands are served by score; what does not fit steps at a longer
   dt or is demoted one level; nothing waits and the frame never stalls. Work units keep it deterministic (replays,
   multiplayer); measured ms only re-tune the calibration between sessions.
5. **Sleep is level L3's doorway.** Anything at rest (bodies still, water level, heat within `SETTLE_K`, gas below
   trace) stops costing anything at once, at any distance, and wakes on contact or an event.
6. **Big events resolve at their own size.** A blast is an energy field applied at the coarsest level covering it:
   per coarse cell, energy falloff against material strength (the same columns an RPG uses) decides broken, rubble,
   charred, burning; the result is written straight into the store as edits, debris spawns as L1/L2 within caps
   (proportional to broken mass), fires and gas start as L2 zones. Then attention promotes what the player looks at.
   A nuke and a grenade run the same code; only the starting level differs.

**Per system.**
| System | L0 detail | L1 summary | L2 coarse | L3 settled |
|---|---|---|---|---|
| Debris | voxel body: per-cell heat, fracture, own mesh | proxy: hull/box collider, one temperature, cached mesh, fractures only on a big hit | rubble particle: ballistic + ground, no body–body contact | baked into the store as rubble fill (save: source + transform); pieces under N voxels go straight to dust |
| Fire | per-voxel burning | 40 cm zones | 1–2 m zones: fuel left, temperature, burning share; spread by neighbour fuel/ignite; char written in bulk | burnt out, char in the store |
| Heat | per voxel near tools/fires | zone temperature | zone temperature | ambient, dropped |
| Gas/smoke | 20 cm grid | 40 cm cells | 1–2 m cells, puffs | below trace, gone |
| Water | particles | — | shallow-water columns (volume per cell) | fill cells, still surface |
| Structure | dense solve near edits | — | support graph per building (walls, floors) | standing |
| People/traffic | full characters | — | agents | — |

Rendering follows: sleeping debris and rubble batch into chunk meshes (draw calls stay flat), L2 fire and smoke
draw as emitters/sprites.

**Near field (decided 2026-12-13, second talk).** What tanks near the player is debris, not voxel size: 156 pieces
from four rockets cost 14 ms sim, 40 ms re-mesh in one frame and ~2300 draws. Decisions:
- **Keep 5 cm for shape and edits**; heat, fire and gas run on 20 cm cells by default even near (L1 is the near
  default), 5 cm only where a tool is in contact.
- **Detail by intent, a `detail` column on tools and explosives.** Precision tools (torch, lance, laser, heavy cannon
  round) work at 5 cm where they hit: exact cuts, fine cracks, melt. Area weapons (artillery, grenades, RPG, bombs)
  break into material-sized chunks plus dust; the player enjoys them falling, nobody counts debris.
- **Brush operations.** Edits are shapes applied in one pass: a cut is a plane slab through the connected piece
  (classify cells by side, remove the kerf, find islands, make bodies; the cut face drawn flat through cell fill),
  a blast is a sphere with noise, a drill a cylinder. Cost scales with the piece, not the beam's path; heat goes only
  into the kerf. Saves already plan to store big events as brush operations.
- **Fracture into material-sized chunks**: a `chunk` size column per material (brick ~25 cm, concrete ~40 cm, wood
  splinters, glass shards); everything finer is dust/rubble particles; pieces per event capped (~20–40), extra broken
  mass goes straight to rubble or dust.
- **Cheap pieces**: body–body contact on simple shapes (box/hull), voxels only for drawing and the next hit; no
  per-cell heat on a cold piece; sleep at rest; settled pieces bake into rubble; meshes built once on a worker and
  drawn batched.

**Any scenario, no tanking, no crash (decided 2026-12-13, third talk).** RPG spam is one stress test, not the
target. The engine must hold up under whatever a player or a creation throws at it: a city flooded with water or
lava, buoyancy of every material in a big lake, 10 artillery trucks firing 8 big missiles each into a city, 100
meteors on a dense city. The player should never have to worry about breaking the game. Three parts:

- **Real vs effect.** Everything an event makes is one of two kinds, chosen by table, not code:
  - *Real* (simulated, in replays and saves): it changes play. It blocks sight or movement, carries heat or gas,
    hurts, can be picked up, holds something up, floats or sinks. Big pieces, rubble you walk on, smoke density
    where it chokes or hides, water that floods.
  - *Effect* (drawn only, never in replays): fine dust, small fragments, sparks, puffs, spray, splash. Particles with
    no physics state beyond a fall and a ground stop, cut freely.
  A blast makes ~10–30 real pieces and thousands of effect particles: it looks bigger than today and costs less.
  Tables say per material how it breaks (`chunk` size, dust amount, what counts as real) and per tool or cause how
  much detail it gets (`detail` column).
- **Detail governor.** One engine-wide controller over every system's quality knobs (effect particles per event,
  smoke puffs, how many pieces stay real, how soon resting pieces merge, near-detail radius, gas/fire/fluid cell
  size, how far each level reaches). Each knob states its cost. A frame budget (from the quality preset and target
  fps) is shared; over budget it gives up quality in a fixed order:
  1. effects (particle and puff counts, splash, debris particles);
  2. far detail (regions drop to coarser levels sooner, wider zones);
  3. near detail (fewer live pieces, quicker merging, coarser cells near);
  4. never truth: mass, heat, water volume, collapses and damage always happen, at a coarser size if they must.
  Sim knobs follow **work units** (cells, pieces, events handled), never measured time, so every machine and replay
  makes the same choices; only effect knobs follow real frame time. Creations can mark what matters ("this bridge
  collapse is the show") and the governor spends there first. F3 shows budget, spend and every knob's current level.
- **Hard limits, graceful under any load.** Every pool has a ceiling and a plan for what happens at it, instead of
  growing until the frame or memory dies:
  - *Events coalesce and queue.* Many blasts in one place and time become one bigger blast field (100 meteors
    overlap; 80 missiles hit one district); big events resolve over several ticks in a fixed order (deterministic),
    nearest and most visible first.
  - *Pieces*: past the cap, the oldest resting ones merge into rubble or the world; new breakage turns straight into
    rubble and dust instead of new bodies.
  - *Fluids at scale*: particles only near the player and where water splashes or falls; standing and flowing
    volume as coarse fill cells (L1, 20 cm–1 m), lakes and floods as a water height field (L2), lava the same with
    its heat. Volume is conserved across levels. A city flood is a height field rising through streets with
    particles only at the fronts the player sees. Buoyancy reads whichever level is there: a body in a big lake
    floats on the height field, no particles needed (today: 10k particles at most, `WMAX`).
  - *Memory*: edited pages, bodies, particles and gas pages have caps; at the cap the oldest settled data demotes
    to the store (L3) or merges. Never a crash: a full pool degrades, logs a note in F3, and carries on.

**Stress suite** (in QA, each with a frame and memory budget, run headless; a change that helps one and hurts another
is caught). Each prints per-system cost, governor levels and memory, and fails on non-finite values or a crash:
| Scenario | What it loads |
|---|---|
| RPG spam on a house | debris, fire, gas, collapse up close |
| Big building collapse, no weapons | stability, pieces, dust |
| Street fire spreading | heat, fire, gas, smoke at scale |
| Gas or steam filling a closed building | gas grid, condensing |
| Digging a tunnel / mining | brush edits, re-mesh, store |
| Warehouse or junkyard: hundreds of resting objects | sleep, merging, draw batching |
| Flooding a city: water, then lava | fluid levels, volume, heat, ignition, buoyancy |
| Buoyancy lake: every material dropped in | floating and sinking by density on the height field |
| Artillery barrage: 10 trucks × 8 big missiles on a city | event queue and coalescing, piece caps |
| 100 meteors on a dense city | big-event resolution, memory caps |
| 100 m nuke on the village | the S2e acceptance test below |

**Acceptance test:** a nuke-sized blast (100 m) on the Outskirts village keeps ≥ 60 fps and no frame over 33.3 ms
(user raised it from 30 fps / 50 ms on 2026-12-14: weak machines must run all of it), then stays in budget after
flying away; Steam Deck / GTX 1060 profile set before S2 ends.
F3 shows per system: budget, work done, islands per level, demotions/promotions.

## Plan (each phase ships, QA green, play-tested; perf checked against a Steam Deck–class budget profile)
0. **P0 — Look test (one round, decision gate).** Prototype the per-material smooth/sharp mesher with fill amounts on
   one house: blast a hole, burn and corrode it, freeze and melt water. Headless shots beside today's look, re-mesh
   time per chunk. The user picks the look before R1 starts.
   **Prototype done 2026-12-13** (`pmesh.rs`, console `mstyle 0|1|2`, headless `mstyle`/`mtime`/`gboom`/`gacid`/`gfillbox`):
   surface nets through each cell's fill (1 = whole; wood thins as it chars; acid progress and melting latent heat
   lower it), glass and ice in their own transparent surface pass, bedrock stays cubes. Style 1 = smooth normals
   (wide stencil), style 2 = flat facets for non-ground materials. Findings: blast holes become clean rounded openings
   instead of stairs; roof outlines are straight slopes (faint ribbing from 5 cm steps remains); box edges get a
   one-voxel bevel. Cost per 16³ chunk, single thread: cubes 0.17 ms, smooth 0.41 ms, flat 0.26 ms, triangles −5 %.
   Known prototype faults, all fixed by R1's one mesher: seams where the window meets the LOD clusters, a hairline
   crack where a wall foot meets the ground tiles, thin glass panes look bevelled. Acid recession not seen in the shot
   (the acid ran off before eating far). **User's pick (2026-12-13): style 2, flat facets.** User noted it shows
   seams along building joints and that window glass no longer shades right; both are to be fixed in R1 (glass panes go
   back to flat faces, joint seams are tracked down rather than assumed to be box seams).
1. **R1 — One mesher, continuous LOD, everywhere.** Store chunks meshed with the chosen mesher at every distance;
   level by projected size with cross-fade; mesh style column in `MATERIALS`; fill byte in cells. Window meshing
   becomes "chunk, level 0". Kills roof steps and detail pops.
   **Built 2026-12-13 (first cut):** flat facets everywhere, margins across window and cluster edges, surface far levels,
   dithered cross-fade on level changes (ENGINE-SPEC `[bigworld]` "World rework R1 + R2"). Not yet: meshing store chunks
   directly at every distance (the window and the clusters are still two paths that now meet without seams), a fill
   byte in cells, a mesh-style column in `MATERIALS`, level by projected size.
2. **R2 — Box-free lighting.** Sky visibility and AO baked into meshes from the store; camera-centred clipmap GI and
   reflections with blended cascades; window GI retired. Kills the light band and light pops when moving fast.
   **Built 2026-12-13 (first cut):** baked sky visibility from world occupancy for window chunks, far clusters and ground
   (`occ.rs`); the light band at window height is gone. Not yet: the clipmap bounce light (coloured bounce and glow
   are absent outdoors; lamps and fires still light through dynamic lights), reflections still trace the window.
3. **S1 — World storage.** *Step S1a (started 2026-12-13, user: "permanent fix, no quick fixes"): the store is the
   world for everything drawn.* Store chunks are shared (`Arc`) and carry burn/crack marks beside the material; the
   window writes its changed cells through to the store every frame (not only on moves); one world mesher draws store
   chunks everywhere in a big world — 5 cm chunk meshes near (32³, an edit re-meshes its chunk at once, no fade),
   surface clusters far (fade only on a level change) — and the window's own chunk meshes are no longer drawn there.
   Glass is transparent at every near distance, every world mesh casts sun shadows, sky light reads the store only.
   Result: nothing drawn depends on the window. The window stays as the simulation working set until S2/S3.
   **S1b built 2026-12-13 (with the box-related parts of S2/S3):** the window is gone. `World` is paged and global:
   packed 63-bit cell ids (x, z biased by 2^20, y up to 2^20), 16³ pages made on first write, reads of untouched cells
   come from the generator (terrain + structures, `store::gen_box`) through a shared page cache (16 MB a layer; reads
   no longer run terrain noise each time). Every sim (fire, heat, gas, fluids, bodies, damage, rockets) runs on global
   cells: a fire 60 m away burns with the full sim. Stability solves a dense box around each edit (`Region::around`:
   48 cells sideways and down, up to the first open layer; undamaged generated cells span 48 so buildings stand). Gas is
   sparse pages (`paged.rs`) stepped per cloud box; smoke lives in global space (open-air dispersion from a sky check).
   Deleted: coarse fire, far heat/gas/fluids, collapse layers, window streaming, parking, the window mesher in big worlds.
   The renderer keeps only a *view volume* (480×80×512 cells, follows the player with 3 chunks of slack) for GI,
   fog/lamp occupancy, reflections and the volumetric smoke grid; everything drawn and simulated is global. Smoke
   outside that grid draws as soft sprites. Left for later: recipes/prefabs as data, a memory cap on edited pages.
4. **S2 — Fidelity levels and budgets** (section 5). In order, each shipped and play-tested:
   **S2.0 first: measure.** Full GPU frame timing (the in-game overlay misses part of it), the stress suite in QA,
   the governor's frame (knobs, budget, F3 panel) with the effect knobs wired;
   **S2.0 built 2026-12-13:** GPU frame period + queue-write KB in F3, `gpu wall` in benches; `qa/stress.txt` (7 of 11
   scenarios, the rest need S2d/S2e or new commands); `governor.rs` with effect knobs live and work knobs computed
   (ENGINE-SPEC `[governor]`). First numbers (PERFORMANCE.md `[stress]`): all CPU-bound; big events are smoke + gas +
   heat; the street fire is burning pieces (639);
   **S2b started 2026-12-13:** resting rubble settles into the world (L3), pieces per burst capped, the hard body cap
   settles before it dissolves; Field radio tool (`[calls]`) to play every stress scenario by hand;
   **S2b 2026-12-14:** `detail` column on tools, blast carve as one brush pass, area blasts roughen the hole and throw
   capped rim chunks + dust, rest timers survive calm wakes;
   **S2b** (near field, see "Near field" above; real vs effect and the piece cap go through the governor): brush operations (plane cut, shaped blast), material-sized
   fracture + dust + caps, `detail` column on tools, cheap pieces (proxy contacts, sleep, settle to rubble, batched
   meshes), heat/fire on 20 cm cells near;
   **S2b–S2d round 2 2026-12-14** (ENGINE-SPEC `[levels]`): fixed-tick catch-up capped by tick cost; heat by distance
   (full 16 m, ×4 to 64 m, ×16 beyond), gas grid within 32 m with far smoke as puffs, far puffs as effects, area
   fireballs flash bare ground in the core only, crater/lava ground skips support checks, fire budget order per pass,
   crumbs, touch wakes, ground tiles via worker, sound falloff. Stress: barrage 359 → 14 ms, meteors 225 → 12,
   street fire 179 → 84, lava 39 → 27. Left: near inferno (fire/heat on 20 cm cells), support-check landing spikes,
   far LOD re-mesh, plane-cut brush, batched rubble meshes; S2a; S2e big events at their own size (coarse store edits).
   **S2 round 3 2026-12-14** (user: no full sims in the background; ENGINE-SPEC `[attention]`, `[bigevents]`): far
   work resolved at once (fires charred with stand-in plumes, pieces dropped and settled, warm cells let go), hidden
   work ×4, near hard budgets (burning pieces take turns, awake-piece cap, heat radius, moisture turns, gas half-tick
   heat + double step, gas page cap), nuke and fuel depot as generator scars + table spectacles (the acceptance test
   passes: 6.3 / 12.6 ms). Walk-away 20 → 8 ms, street fire 84 → 49 / 96. Left: the street fire's single gas box
   tick, support-check spikes, 20 cm fire/heat cells, batched rubble meshes, plane-cut brush, event coalescing.
   **S2a** islands, attention score, work-unit budgets, sleep for every system, F3 budget panel;
   **S2c** fire and heat zones; **S2d** gas/smoke coarse cells, fluid levels (fill cells, lake/flood height field,
   lava, buoyancy on any level); **S2e** big-event resolution (event queue, coalescing, memory caps) and the nuke
   acceptance test, plus the flood, barrage and meteor scenarios in budget.
   **S2 round 4 (agreed 2026-12-14, next chat; "Round 4 plan" below).**
5. **S3 — Whole-world systems.** Structure per building across chunks (today: per-edit dense box solve);
   resting water and ice as fill cells, converting to and from particles. Done in S1b: gas and smoke everywhere,
   window streaming / parking / converters deleted.
6. **S4 — Saves.** Recipe + edits format: operations, packed diffs (palette, bit packing, zstd), coarse rubble with
   seeded detail, debris as references, dedupe, compaction; edits streamed from disk for infinite worlds; save size
   and load time tracked in QA.

Risk: S1 touches every core system (done behind the `World` API so it stays incremental); the mesher (P0/R1) decides
the look of everything, hence the gate. Perf targets per phase go into PERFORMANCE.md before each phase starts.

## Round 4 plan (agreed with the user 2026-12-14, after the S2 round 3 play-test)
**Rules for every sim** (user):
- **Static until touched.** The world costs nothing until something acts on it.
- **Coarse and fast when touched.** Cell / piece size = max(what the event's size calls for, what distance allows):
  5 cm for player-scale work near the player, 1–20 m for big or far events; the sim gets to its result quickly and
  goes still again.
- **Fixed budgets that promote, not queue.** Over budget, the least important parts go up a level first (farthest,
  unseen, inside); state is carried over (burnt share, heat, fuel, volume); a margin stops flicker; parts refine as
  the player walks up. Cost holds whether it is one house or a whole village. A finished coarse cell writes its
  result back into the 5 cm world (charring, rubble) so the aftermath stays detailed.
- **Visuals carry the look.** Shaders and effects (volume noise, waves, foam, flames, dust, debris) do the detail, are
  pinned to world positions, and never feed back into the sim.
- **No special-case rules.** If something needs one (the "crater rule"), the system underneath is wrong: fix it.
- **Close-up detail stays.** Lance, carving, small breaks (pipe bomb, RPG on a wall), small pours, room gas and
  per-voxel burning near the player are unchanged.
- **Target ≥ 60 fps, no frame over 33.3 ms, on weak machines** (GTX 1060 / Steam Deck class).

Play-test findings it answers (user screenshots 2026-12-14): walking away recovers (good); ~47 fps in barrage wreckage
was water 11.3 ms (7.7k flood particles left elsewhere) + heat 8.5 ms (aftermath cooling) + 2.3k draws / 3.9M tris
(GPU 13 ms), not the loose crates (0.15 ms); the particle gun stopped (pool full of leftover flood water: a pour stops
at 8000/10000; QA never chained a flood with the gun); floods add tiny amounts; lakes don't look like water; the nuke
crater shows a flat blue plane (the "below river level = water" shortcut) and a sky-coloured base from afar (far
meshes not rebuilt); the mushroom looks fake and lags; loose-soil shading; fire sound from fires out of sight; fire
and acid simmer for minutes.

**Steps** (commit after each; QA green; headless shots; F3 costs):
1. **Water and lava as columns.** Shallow-water columns (water height + flow to 4 neighbours, volume kept), cells 1 m
   near growing to 16 m far, a few spans per column (a flooded basement under a dry floor), falling streams as
   effects. Lakes are one still level per basin until touched; disturbed cells wake, then sleep. Floods, house-sized
   spammable blocks and big pours go into columns; small pours near the player stay particles, and the two convert
   both ways. Frees the particle pool (particle gun fixed). A crater cut into a lake drains it, otherwise stays dry.
   Lava on the same columns (thick, crusting, ignites). Buoyancy, swimming, ragdolls read columns. Look: surface mesh +
   shader waves, reflection, depth colour, foam where fast, waterfalls at edges, lava glow. Fix far meshes not rebuilt
   after a nuke. Retires `open_water_level`'s terrain shortcut.
   **Built 2026-12-14** (ENGINE-SPEC `[water]` "Liquid columns"): columns, lakes as reservoirs, floods and lava in
   columns, particles join them, lava crusts and sets, burns people, water boils on lava; far meshes do rebuild after
   a nuke (checked from 275 m). Not yet: spans under floors, waterfall meshes.
2. **Breaking by size and drawing.** Piece size grows with hit size and distance (big events: 1–10 m chunks with debris
   and dust effects; small near hits stay 5 cm). Resting pieces and rubble drawn as a few batched meshes. Support checks
   at piece scale (the 25–30 ms spikes). Loose-soil shading.
   **Built 2026-12-14** (ENGINE-SPEC `[levels]`): support checks moved to the worker (main thread ≤ 2.3 ms), pieces by
   distance (16 near → whole past 150 m), near draws merged per 3.2 m group, crater ground as churned soil/clay/stones
   with streaks. Resting rubble already bakes back into the world (S2b), so it rides the merged near draws.
   **Changed 2026-12-18** (seen in play: a chimney hit from 240 m stood unmoved): pieces are capped by size too, 1 m
   near growing to 10 m at 300 m (`piece_m`), so a long component past 150 m still breaks into a few big blocks; once an
   event's piece cap is spent, big components still break at the 10 m size (`far_k`). Far pieces in front of the
   camera keep falling under the full rules (the awake-piece cap bounds the cost); behind the camera, or at rest,
   they still drop and settle as before.
3. **Smoke, gas, clouds.** Cell size by event size and distance (20 cm leak near, 10–20 m nuke, one blob far), hard cell
   cap; drawn as a lit ray-marched volume with world-pinned noise, lit from inside by fire and blasts. Mushroom cloud
   rebuilt on it (fireball core, stem, rolling cap, skirt ring). Fixes the street fire's single-gas-box spike.
   **Built 2026-12-14** (ENGINE-SPEC `[bigevents]` "Clouds"): big clouds (`Game::clouds`, ≤ 16) are analytic shapes
   (mushroom: torus cap + dome, flared stem, ground ring, base surge, glowing core; plume: a column leaning downwind)
   eroded by world-pinned noise that rises and rolls, marched in the half-res smoke pass behind the near smoke, lit by
   sun (single + multiple scattering, forward phase), sky/ground ambient and the fireball's glow. Show puffs and far
   plume puffs removed. A fire past 6000 burning cells sends its smoke to plume clouds per 6 m column instead of the gas
   grid (street fire 60 → 30 ms avg). Not done: the 20 cm gas grid itself is not yet coarsened by distance (big fires
   bypass it instead).
4. **Fire, heat, speed-ups, sound.** Fire and heat promote by the same rules (a village burns as 1–4 m cells past what
   the player looks at). Lifetime per row for fire, acid and other spreading effects: they finish fast and coarse;
   aftermath heat cools in one coarse pass. Anything unseen fast-forwards; past a load threshold ("bulk switch")
   everything does. Fire sound only from audible fires, fading. Wire `far_levels`, `zone_size`.
   **Built 2026-12-14** (ENGINE-SPEC `[attention]` "Round 4 step 4"): bulk switch, hot-cell budget that stretches
   strides (promotes, no queue), hot pieces on the pool with strides, aftermath cooling pass, fire sound by earshot
   with fade and roar, `far_levels` → bubble radius, `zone_size` → big-fire threshold and column size. Street fire
   step 30 → ~8 ms (frame 27 ms: the rest is sync stream ~6 ms and CPU render); a burning house collapsing still lands
   a 72 ms stability apply + 84 ms piece mesh in one frame (step 5 stress row). Not done: fire as 1–4 m cells past
   view (far fires resolve, near big fires stay 5 cm within budget); per-row lifetimes beyond fuel.
5. **QA that chains actions.** Scenarios: flood → walk away → particle gun and other tools; nuke beside a lake; spam
   water and lava blocks; walk through barrage wreckage. Stress rows: village inferno started from the lance,
   skyscraper rocket hit, city flood, nuke, wreckage walk. Target 16.7 / 33.3 ms.
   **Built 2026-12-14:** scenarios `outskirts-chain-flood-walk-gun`, `-chain-nuke-river`, `-chain-pour-spam`,
   `-chain-wreckage-walk` (no water/lava block objects exist: spam is repeated pours); stress rows `village-inferno`
   (lance lights a ceiling, which smothers indoors as it should, then three houses are lit), `tall-hit` (no skyscraper
   in the generator: RPG on the 46 m chimney), `city-flood` (three L floods), `wreckage-walk`. Fixes found on the way:
   burning pieces re-meshed every tick (a mass change skipped the wait; budget now by grid box: body mesh 29 → 8 ms
   avg), the piece↔world contact pass ran serially over every cell of every piece (38–148 ms; now per piece on the
   pool with strides), and pieces' hot cells now count in the heat budget and get the aftermath pass. Over target:
   village inferno ~70 ms avg (one huge burning house piece: 25–97 ms heat pass when due, ~50 ms first mesh; GPU ~18 ms),
   street fire, flood-lava, meteors worst (one 27 ms LOD stream rebuild). Measured while another game ran on the
   machine for part of it: re-measure idle before accepting baselines.
6. **Finish.** Docs, full QA, shots, exe to `dist/`, commits; no push.
After step 6: glass seen through glass (`[gaps]` has the plan; user 2026-12-14: "should not be too complex", check how
Blender (Eevee) and other engines layer transparent surfaces before building it).

**Play-test 2 fixes (2026-12-15).** Water look (bank strip, white steep runs, shore foam, light-blue clear under water),
lava quenching in water as particles, explosion clouds that settle and thin, and the stutter (radio aim) fixed; perf:
real parallel body meshing, batched far rescans, late-landing support checks (PERFORMANCE "Fixes round 2"). Still open
for round 4's budgets: flood-lava particle water (10 ms), the 160k-cell collapse detach (85 ms), village-inferno heat
(70 ms avg, 122 ms thermal ticks, fire in 250–380k cells).

**Play-test 3 fixes (2026-12-15).** Tower collapse at 4 fps (fluid binning over whole bodies) fixed and the support
rule given tension (a cut mast leg hangs); smoke columns of finished fires fade; other fluids in water as buoyant,
dragged, heat-trading particles; 0.5 m near columns with a cleaner surface (no curtains, banks only above the line,
falls over ground drops, shallow films soak away); splashes from blasts; generated air/rock pages cached as one value.
Open: pop-in after fast travel (not reproduced headless), spray cost on a lake under a meteor shower, village inferno.

**Coarse sims round (2026-12-15).** Fire got its coarse layers: warm air with no gas on 1.6 m cells, big burning
pieces burned by 30 cm zones (village-inferno 74/193 → 22/44 ms). Collapse detach on the pool, support checks never
block. New: metal-bending warheads (one blast rule for all solid metal), the cutter, the blade launcher. A pool task
panic no longer hangs the game. Open: street-fire's one-piece house collapse (122 ms worst: detach + mesh of 200k cells).

## Round 5 plan (from play-test 4, 2026-12-15)
Same rules as round 4. Evidence: user screenshots + run logs `084140` (19 min: floods, nuke, depots, blades) and
`095111` (15 min: 3 nukes, 8 depots, meteors, floods, kiln and village with rockets), both on the 14:08 build.

Findings (user + logs):
- **Leftover water never sleeps.** After 16 floods, ~1140 particles stayed for the rest of the session at 9–10 ms a
  tick, also 500 m away; that pushed frames over 16.7 ms, so 2 ticks ran a frame (~30 fps). Water was the top cost in
  3113 of 4563 frames over 33 ms. Meteors on a lake: water 2400 particles, 20–25 ms.
- **Clouds add up.** 3 nukes + 8 depots: GPU 42–45 ms, main+smoke pass 21 ms (screenshot 1).
- **Stacked big events freeze.** Each depot after the first few: 620–725 ms frames, but HITCH accounts for ~10 ms
  (the scar/carve work is untimed).
- **Water look.** Waves break the surface into separate squares; floods look like dancing squares; white square
  edges on settled water; foam reads as light-blue water; meteor impacts show no splash particles (fx knob throttled
  to 0.15 by the frame drive, 1887 sparks dropped) and barely any waves.
- **Breaking.** A kiln shot from far fell as one tube and stayed whole on landing (landing only cracks cells at the
  contact point; nothing splits a big piece by its impact energy). Close-up breaking: remesh 82 ms, GPU 38 ms,
  6.3 M tris. Target: break whole villages at 60 fps.
- **Fast flight:** 64–80 chunks remeshed in one frame (200–280 ms).
- **Blades:** plasma adds 1.5 m/s per cut step (pieces fly off); disc always drawn flat (`render.rs` uses a Y rotation
  only); spear shaft is half length, so the point floats ahead of it.
- **Log:** 36k `Fire/ignite` lines (7.5 MB); sum per second.
- (Older log `034212`, build before the 11:29 splash/page-cache fix: water 230–280 ms with 24 particles; not seen on
  the newer build. Recheck with the meteor-on-lake stress row.)

**Steps** (commit after each; QA green; headless shots; F3 costs):
1. **Quick fixes:** blade disc oriented to the aim (spins about its own normal), spear shaft full length, plasma push
   one mass-scaled impulse per hit; fire events summed per second in the log.
2. **Water sleeps and costs little:** resting particles join columns; settled columns sleep; far/unseen water
   fast-forwards; meteor/blast spray on its own budget. Stress rows: 16 floods in a crater then fly 500 m away
   (water ≤ 1 ms once settled), meteors on a lake (≤ 33 ms worst).
3. **Water look as one continuous surface:** shared corner heights smoothed across columns (no squares), rendered
   heights eased over time (no dancing), normals from the smoothed field; flow-driven scrolling noise normals
   (two-phase flow map) showing direction; foam as its own white breakup texture from speed, steepness, shore and
   impacts; ring ripples from impacts (visual only); find and fix the white edge squares. Headless before/after shots.
4. **Clouds merge:** overlapping big clouds merge into one volume (kept energy/size), a shared march budget, lower
   march resolution with many on screen, a governor knob. Stress row: 3 nukes + 8 depots (GPU ≤ 16 ms on a 4070).
5. **Big events cost:** time scar/carve work in HITCH/F3; move it to the pool or spread it over frames; explosions
   cheaper (meteors 12–16 ms) so effects are not starved; effects keep a floor.
6. **Breaking by impact and cheap pieces:** a hard landing splits a big piece into a few big chunks by impact energy
   and size (same `fracture`, `kmax` from energy; fewer, bigger far away); body remesh budgeted and spread; far pieces
   drawn from coarse meshes; remesh cap while flying; streaming and detail-level changes keep the old mesh drawn until
   the new one is ready (user: empty chunks flicker for a moment while flying fast before the area loads). Stress row: rockets through a village (≥ 60 fps avg, ≤ 33 ms
   worst).
7. **QA + docs:** chained stress rows above in full QA, PERFORMANCE round 5, HANDOFF.

**Round 5 done (2026-12-15):** 1 blades + log summing; 2 water sleeps; 3 one continuous water surface (corner means
across pages, eased levels, flow-advected ripples, white foam texture, impact rings and drawn spray); 4 clouds merge
(group then combine; fewer light samples and coarser far steps in the march); 5 big-event fires spread over steps;
6 impact breaking by energy, no empty clusters while streaming. Open: body remesh budget and coarse far piece
meshes; meteor explosions 12–16 ms; the flicker and the kiln drop rechecked in play.

## Round 6 plan (from play-test 5, 2026-12-15, user notes; done in round 7 below)
1. **Empty chunks while flying fast, after world edits.** Not at the start of a session; it begins after explosions
   and water sims. Holes are bigger the farther away (smaller near a house), last under a second, then fill. User's
   reading: the more the world is modified, the longer the state switch takes when moving fast between sky and
   ground. Leads: edited clusters are `stale` in `lod.rs` (far rebuild waits until the camera nears the near edge,
   then each build copies the cluster's edited store chunks plus a 2-chunk ring to the worker: more edits = slower
   batches); check whether a cluster's far mesh is removed before the new level arrives (`lod_todo` loop: a `None`
   mesh removes the old one), whether `near.dropped` / `region_changed` drop near meshes of edited clusters before the
   far one is ready, and whether water column page meshes are involved. Reproduce headless: edit (blasts + floods)
   around the village, then fly away/back fast at altitude, shots every few frames; count holes. Fix: never remove a
   drawn mesh until its replacement is uploaded; edited far clusters rebuilt ahead (by predicted camera path) with
   their edited chunks cached on the worker instead of re-sent.
2. **Water surface still shows disjointed squares** (round 5 corner smoothing not enough in play; foam, ripples and
   splash particles now look good). Check in play-like views (low angle, settled flood, moving flood) which squares:
   page/column level steps (corner means only reach neighbours within one STEP: 0.5/1/4 m columns by distance meet at
   LOD borders with different steps), bank quads, drawn-level easing per page, or the thickness pass. Option: render
   the surface from a smoothed height texture sampled in the vertex shader (one continuous field, LOD-independent)
   instead of per-page meshes.
3. Open from round 5: body remesh budget when many pieces break at once, coarse meshes for far pieces, meteor
   explosion cost 12-16 ms, kiln drop recheck in play.

## Round 7: sim layer vs visual layer (user, 2026-12-17; built the same day, play-test pending)
User: most sim layers (heat, temperature, gas) are not needed most of the time; blasts, dents and falling pieces are
what the player notices, particles/debris/smoke/fire decorate them. Rules agreed:
1. Layers nothing visible needs are off unless something needs them; fire ends in 10-20 s by size and intensity.
2. Fast-forward is for the hidden layer only (fuel, cooling, lifetimes); visible things never move faster (a far
   barrage's smoke zoomed diagonally).
3. What cannot be turned off and costs a lot is made coarser and ended sooner.
4. Effects of one kind close together merge into one grid or cloud (as the nuke clouds do).
5. Fluids likewise: beauty first, the invisible part coarse; water still looked bad.
6. Water surface built like the ground (one continuous field, smooth level switching), not per-page squares.

Done (ENGINE-SPEC `[smoke]`, `[thermo]` fire clock and open sky, `[water]` surface sheet, `[attention]`):
- Zooming smoke was a bug, not fast-forward: only 8 blast plumes, and a new blast reusing a slot pulled the old
  blast's puffs across to it. Puffs are now released on reuse, and blasts merge into a live plume nearby.
- Fire clock: per 2 m zone, one start per connected fire, life 10-20 s, fade (no spread, faster burn, fewer flames),
  then charred out; spent zones keep no heat and cannot relight. The bulk switch now shortens lives instead of making
  in-view things Hidden. Burning cells skip the heat step; open-air exhaust skips the gas grid; gas warmth is sampled
  (40k cells a tick). Village inferno worst 110 -> ~60 ms, all fire out by ~20 s (was minutes).
- Water: continuous sheet per page (distance-spaced grid, bilinear across pages, stitched edges, smoothing, no cells
  across level jumps); settled particle crowds join the columns.
- Round 6 item 1: the renderer let an edited cluster's near meshes go (camera past the drop distance in a frame or
  two) without checking its far mesh existed; they are now held until it does (`near_hold`, 3 s at most), and changed
  clusters' far meshes are built first. Not reproduced headless (a straight 60 m/s flight shows no hole): play-check.
- Collapse detaches spread over ticks (150k cells a tick in big worlds); far pieces re-mesh marks up to 8x less often.

Open: one collapse component of ~500k cells still detaches in one frame (street-fire 50 ms); a fire of 560k burning
cells (scripted ignite R 8 x3) still spikes its fire step ~40 ms on its classification sort; gas grid spikes 7-16 ms
next to blasts in rooms (rpg-house); headless stress numbers include GPU waits (the render column), so compare like
with like.

### Round 7b: coarse sims (user, 2026-12-17, same day)
User: budgets of 100k+ cells are compute the player never sees; gas "never was meant to be always there"; the 5 cm
grid is for visuals, sims run on big blocks, fine detail only on demand. Built (ENGINE-SPEC `[thermo]` "Coarse sims,
fine looks"): room air replaces the gas grid for fire oxygen; fire gases are puffs only; fires hand over to 1 m block
fires at 24 burning cells; block fires char instead of removing cells and char no longer weakens support (that was
what brought charred houses down in ~100 pieces). Stress after: village-inferno 14.0/37 ms (was 31/65), street-fire
16/27 (was 26/131), rpg-house 15.6/26, every fire and collapse row under the 33 ms worst target.
Not done: collapse support on 1 m blocks. With fire no longer collapsing houses no row shows a collapse spike (worst
26 ms); a support rewrite waits for a scenario that needs it. Heat at 5 cm stays for tools, blasts and lava (on
demand); fire heat lives in its block. Still over target: the water rows (flood-water 26/36, flood-lava 21/34) and
the inferno's 37 ms worst. The fire column's orange glow is a flat blob (look, pre-existing).

## Round 8: play-test 6 (user, 2026-12-17)

User: much faster; water squares remain in the most turbulent spots; empty cells rarer but not gone (they show for
1-2 s after dropping down from 600 m/s flight over a much-edited map); once stood under a grass "ceiling"; fire looks
like a flat glow. Done:

- **Ground tiles: never nothing.** A tile counts as built only once uploaded (`Ground::uploaded`); old tiles are
  dropped only then. Before, a tile counted on arrival from the worker, its parent was dropped, and the upload queue
  (LIFO, 2 ms a frame) starved its oldest entries: square holes for seconds while moving. Uploads now go oldest first.
- **Stale ground over craters.** Tiles changed under them (edits, scars) rebuilt only after every missing tile, so at
  speed never; the old surface stayed over a crater (the ceiling). Now stale tiles rank at 2x distance, and one under
  the camera goes first. A/B: the old build draws the pre-nuke surface over the crater.
- **Water sheet: one body never splits.** Columns over the same floor blend and stay one sheet however steep (a
  surge is steep and foamy, not torn into squares); only water at different floors (roof vs ground) splits. Three
  smoothing passes, steep neighbours pull harder.
- **Fire column look, no added cost.** The glow at a fire column's foot was one even orange band over the plume's
  whole width. Now flame tongues follow the billow noise the shader already samples, narrow to the core, yellow at
  the base going deep orange-red up; the smoke above is only lit from below.
- **Streaming spikes** (see PERFORMANCE round 8): near `changed` sets, pooled bounded cluster content, far column walk
  skips unedited chunks.
- **Flood particles join the columns sooner** in a crowd (calm, not falling); a bounded handover a tick.
- **Play log:** HITCH lines time one frame end to end and split sync, so the next log names the stage.

Open: speed-adaptive streaming (not built: the fixes above may be enough; check the next play log), render
recording ~1800 draws (12-18 ms record in the RPG and village shots), flood-lava avg 23.5 ms, the underwater view
(headless cannot get the eye under: the player floats), the kiln drop (play).

## Round 9: play-test 7 (user, 2026-12-17)

User: no empty chunks any more; water acceptable; things settle down. Fire still weird; odd terrain after a nuke (a
floating slab); deep pits: the water look stops and thin lines see through the world; white water boxes in the deep
crater lake; settled water wakes and runs again after flying away and back; no splash or ripples for pours or thrown
things; the kiln lags up close. Log: the water sheet rebuild was the top cost by far. Done:

- **Water sheet on every core** (`render.rs`, `cols::page_mesh` takes `Sync` closures): 18-22 ms a slow frame near
  water was one thread building up to 48 pages.
- **Nuke on an edited town** (`bigevent::apply_scar`): store chunks filtered on the pool; a scar's cut is the ground
  plus an offset, so the ground's height is read only inside one (`terrain::scar_filter` too); each column's cut once,
  on the pool; re-mesh marked per page; fires and heat dropped in one pass. 1.9 s in play, 508 -> 223 ms headless.
- **Kiln up close** (`fog::sync_bodies`): pieces are re-stamped into the fog occupancy within 120k cells a frame,
  stalest first (all 120 tumbling pieces every frame took 24-46 ms). Heat spikes (30-47 ms every few frames near the
  hot bricks) are still open: no headless repro (rockets did not topple the kiln).
- **Settled water stays put** (`columns::Page::settled`): a page asleep since it last moved is not made coarser when
  the player leaves (it costs nothing asleep); before, coming back spread each coarse column to one level and the
  lake ran again. A/B: crater lake 0 -> 36 pages awake after flying 800 m away and back, now stays 0.
- **Deep water sleeps**: the sleep test allows a deep column's float noise, and lake faces wake a page by the depth
  they move, not a fixed volume (18 crater-lake pages stayed awake for good, ~7-10 ms a step).
- **Level-0 water columns 1 m** (were 0.5 m): the sheet is drawn on its own 0.5 m grid anyway.
- **Bed scan 200 m deep** (was 80 m): stacked nukes dug past it and the lake hung over the pit.
- **Splashes** (`columns::plop`, `entries`): a body or the player falling through a liquid surface, and poured
  particles landing in it, draw a ring and white spray (drawn only; close entries join one ring).
- **Falling curtains**: a sheet cell across a drop is drawn when the water there moves (a crater's inflow showed as a
  white band full of square holes); still water on two floors still splits.
- **Fire foot**: thin licks from a ridge of the billow noise drifting up; the broad orange glow cut to a third.
- Headless: `gobjs ... [DROP_M]` drops objects from a height over ground or liquid; `cols X Z` also prints the
  column's page, level, awake, depth, speed.

Open: kiln heat spikes; the floating slab after a nuke and the see-through lines in deep pits (not reproduced);
the underwater look in a deep pit (the bed fix should fill it: play check); render recording ~1800 draws.

## Round 10: play-test 8 (user, 2026-12-17)

User: liquid nitrogen no longer freezes water; other fluids do not interact with water ("are you scripting
behaviours?"); fire looks like fast yellow wind; the kiln still lags while falling, burning and smoking; z-fighting
on water surfaces; see-through lines in deep holes and the underwater look not reaching the bottom; ice and glass
chunks too clear. Then: "why heat thousands of voxels in a blast?", "were bodies never made coarse?" and the rule
restated: **coarse for everything big, taxing or huge; high detail only on demand**. Log `run-20261217-094458`.
Done (all general rules, none per case):

- **Liquids meet column water both ways** (`columns::Page::sk`, `skin`, `Columns::heat`): a drop of another liquid in
  a column (lake, flood, crater lake) used to change only its own heat ("the lake is far bigger"). Now what it takes,
  the column's top `SKIN` (one voxel) gives. A skin past its kind's setting point sets into a crust of its `freeze`
  material over the liquid still under it (water -> ice), past its boiling point boils off (steam); otherwise it
  mixes in at `SKIN_MIX` 0.05/s. A drop whose `spent` kind is the liquid's (acid in water) dilutes and joins.
  Test `nitrogen_poured_on_the_lake_freezes_a_crust_over_water` (~150 drops/s for 20 s: 1600 ice cells, water and
  the lake bed still under them).
- **Lids** (`geometry_of`): a bed rescan keeps a wet column's bed when the old bed is still there under something
  that set or fell over the liquid (a crust): the lake refilled into the ice and the ice top became its bed.
  Crusts (`Freeze::bot`) set as a band under the surface, under ice already there (ice thickens downward).
- **Fire tongues** (`smoke.wgsl`): own narrow tall noise rising ~3 m/s, leaning downwind with height, thinning as it
  rises. The old licks were contour lines of the billow noise, which scrolls with the wind: sideways orange streaks.
- **Kiln heat**: the repro is the 45 m chimney at (770, 790) (`grocket 5 769 33 788`). Nothing was hot (`heatstat`,
  new headless command) yet the heat step cost 20-38 ms: `thermal_contact` walked every cell of every piece each
  tick looking for heat. Now a piece walks only if it or something within reach is hot (hot things filed by 1 m
  block). Heat avg 1.78 -> under 0.06 ms per frame in the repro.
- **Blast flash** (`fire::flash_heats`, `FLASH_MELT` 300 °C): a fireball heats only what burns or melts low (wood,
  ice, plastics); brick, stone, concrete, soil and metal take a soot mark instead of thousands of listed hot cells.
- **Water z-fighting** (`fluid.wgsl` `fs_wcomp`): water nearly flush with the ground fades by a thickness that grows
  with distance (and so does the shore foam); a sheet cell is not drawn across a drop over `MAX_DROP` 1.5 m (the flat
  white wall over a crater edge).
- **Water sheet pacing** (`render.rs` `col_built`): a sheet is remade at most every 1/3/8/20 frames by distance (a
  deep pit filling from a lake rebuilt every page each frame: 16-20 ms).
- **See-through lines** (`nets::mesh_ex` skirts): skirts hang into the surface (against the normal, tilted down), not
  straight down: on a vertical pit wall a downward skirt had no area.
- **Ice and glass wear** (`glass_shade` reads `Surface::scuff`): frosted patches, scratches, uneven face; Ice 0.75,
  Glass 0.3.

**Not done: pieces and structure are still 5 cm everywhere.** Coarse sims so far cover gas warmth, room air, fire
(blocks, zones, clock), water (columns) and far/hidden resolution. Loose pieces (fracture, split, contacts, settle,
mesh), structure support/detach, heat conduction and impact damage still walk 5 cm cells, near or far. In the
chimney repro: `impact_damage` 113 ms on a 1.9 M-cell piece (fracture up to ~33 ms, carving), `settle_rubble`
52 ms, piece meshing 30-66 ms. This is round 11: pieces and structure on coarse blocks, 5 cm detail on demand.

Open: underwater look not reaching a deep pit's bottom (not reproduced: the eye counts as dry below a column's bed);
ice look not checked headlessly (nitrogen vapour hid it).

## Round 11 plan: mesh-first solids (agreed 2026-12-17)
User (2026-12-17): "normally everything stays a solid 3d mesh rather than a dense voxel grid and only when forces
act on it does the voxel engine get used on that particular area/part of the mesh", and "coarse for everything big,
taxing or huge; high detail only on demand". Today a resting piece's smooth look is a shader over its full 5 cm
grid: a fallen chimney holds ~1.9 M cells and every system that touches it walks them (chimney repro, round 10:
impact 113 ms, settle 52 ms, mesh 30–66 ms, stability 95–107 ms).

### The rule
- **At rest, a solid is a shell**: its mesh (what you see) + a coarse block grid (what the sims read). No 5 cm grid is
  walked, ever, while it rests or falls whole.
- **Forces open a bubble**: a hit, cut, blast or tool turns only the touched region (≤ ~2–4 m) into 5 cm cells. The
  existing voxel rules run there unchanged (carve, crack, char, melt, cast, fracture faces).
- **A settled bubble closes**: re-meshed once into the shell (marks kept as vertex colour / mask), cells dropped.
  Budget: N open bubbles near the player; oldest close first.
- **Breaking happens on blocks**: support, fracture, splitting and contact run on the block grid; a new piece gets the
  parent's mesh cut along block boundaries plus a bubble on the fresh break faces only (rough edges up close).

### Blocks (25 cm = 5³ cells)
Per block: fill (0..125 cells), main material, mass, strength (min over the block), heat (one value), char/crack
level, burning flag. The material table rules apply per block with block-scaled numbers (same rows, no new rules).
- Mass, inertia, contact samples: from blocks (samples on surface blocks only, as `samp`/`bsamp` now).
- Heat and fire: per block (burnzone is already 30 cm; heat contact goes per block).
- Impact damage: the hit block opens a bubble; `impact_fracture` splits by Voronoi over block centres.
- Support (`stability.rs`): the same flood on blocks: 64–125× fewer nodes.
- Settling: a resting piece stays a static shell (collision from blocks, drawn from its mesh), never written back
  into the 5 cm store; touching it wakes it. Replaces `settle_rubble`'s bake.

### Where 5 cm cells come from when a bubble opens
- Phase A (round 11): each shell keeps its 5 cm cells **cold**: compressed per block (run-length; most blocks are
  full or empty and cost 1 byte), never walked by a sim. A bubble decompresses only its blocks. Exact, simple,
  and memory falls ~10–50× (most of a chimney is full blocks).
- Phase B (round 12): cold cells dropped for generator-made solids (the generator rebuilds them) and for settled
  bubbles (re-voxelised from the shell mesh + block material). The world store's edited 5 cm pages get the same
  treatment: settled edits close into shells.

### Meshing
- A shell's mesh is built once (off-thread, from its cells, the current mesher + smoothing) when it is made, then only
  when a bubble closes on it, and only for the closed region's sub-mesh (shells are meshed per 1 m block group).
- Far shells (> ~60 m): mesh from blocks only (cheap, smoothed, noise shading), as far terrain already does.

### Order of work
1. `Blocks` on `Body` (built alongside the grid; tests that block mass/inertia match cells).
2. Sims to blocks: impact fracture, heat contact, support/detach, contact samples. Chimney repro target: no step
   over 8 ms from pieces.
3. Cold cells + bubbles on pieces (carve/cut/fire open them; close after `BUBBLE_REST_S`).
4. Resting shells instead of the bake (`settle_rubble`), collision from blocks.
5. Meshes per block group, rebuilt only for closed bubbles.
6. Round 12: world store edits close into shells; generator solids drop cold cells; vegetation on the same shell rule.

### Risks
- Seams/pops when a bubble opens or closes: the shell mesh and bubble mesh must agree at the bubble's edge (the
  bubble mesh covers whole 1 m block groups so the swap is per group, not per cell).
- Many small wounds = many bubbles: closed by age under a budget (oldest first), so cost tracks what is happening.
- Tests that reach into `gm`/`gs` of pieces need the bubble API; every existing behaviour test must stay green.

### Round 11 progress (2026-12-17)
Agreed: rounds 11 and 12 back to back, one play-test at the end, then draw-call merging.
Built (steps 1–2, `blocks.rs`; pieces over `BLOCKS_FROM` = 24k grid cells; small pieces keep the exact cell path):
- Mass, centre, inertia in one pass; contact samples from 25 cm blocks (`refresh_blocks`).
- Fracture on the grid (`fracture_grid`): owner per block, per-cell ragged cracks only in blocks beside another
  chunk, chunks joined by blocks; `cut_parts` copies parts grid to grid (no `Cell` lists). Used by impact breaks,
  break-offs of big components (one body, then broken) and split (exact hybrid flood: full blocks are one node).
- Break-off reads and clears world cells a page at a time (generated pages went through a shared cache per cell).
- Body mesher walks only blocks that can hold surface (same triangles; a quad diagonal may flip). Fog occupancy
  stamps only a piece's shell.
- Chimney repro (two heavy missiles, 45 m chimney; noisy, another game was running): fracture 120 → ~10 ms, impact
  break 153 → ~18–28 ms, refresh 12 → ~4 ms, break-off 80 → ~40 ms, fog body stamps 23–91 → ~0 ms; worst sim step
  245 → ~40–60 ms.
Step 3 (same day): big resting pieces stay as sleeping shells (`MAX_SHELLS` 24; never baked back, where a bake
cost ~10 ms plus a world re-mesh); split skips the full flood when the changed blocks' cells still join up within a
block around them (`still_one`, exact: a path through the change passes that ring); grid fracture, part cuts and
block summaries run on the pool; break-off buckets cells by page and finds hot cells by binary search (46 → 27 ms);
store write-through reads a page at a time (32 → 15 ms). Pool race fixed (a late worker could take a chunk of the
next run). Chimney repro now: fracture 3, cut 4–7, impact break ≤ 13, split ≤ 7 (true splits ~20), break-off ~27,
store write ~15 ms.
Step 4 (same day), cold cells: a big piece resting `FREEZE_S` (4 s) with no heat, fire or burn zones packs its four
layers per 25 cm block (`blocks::Cold`: one value, a 16-colour palette at 4 bits, or raw bytes) and drops its grids;
chimney rubble 8.2 MB → 1.4 MB. Point reads (`Body::get`, `color`, `cell_at`) decode one cell (contacts, raycasts,
the mesher and fog stamps read through them). Anything that changes or walks cells thaws the whole piece first
(`wake`, carve, heat, ignite, reactions, fluids that trade heat, casts, splits, bakes); heat contact thaws a cold piece
only when one of its surface samples has hot world within reach, a blast flash only when it holds something the flash
heats. Freeze 1–4 ms, thaw about the same, on the pool. Not done as planned: a bubble thaws the whole piece, not only
the touched blocks (about 45 functions walk the grids directly; block-local bubbles need them on a block API: round 12
work alongside world shells).
Step 5 (same day), meshes per group: a big piece's mesh is kept per 1 m group (20 cells, `mesh::GROUP`) with a hash
of each group's cells and a 2-cell margin; a re-mesh hashes every group (~3 ms on the pool for a chimney piece) and
re-meshes only those whose hash changed (a rocket into rubble: 1–13 of ~360). Group meshes are in grid space and the
piece is drawn in up to 8 pages along its longest side (`mesh::PAGES`), the centre of mass in the draw's transform:
a change re-joins and uploads only its pages, and a carve that moves the centre touches none of the others. Group
meshes stay on the CPU only for pieces re-meshed in the last ~10 s (cold pieces drop them). With it: fog stamps of
moving pieces on the pool, merged dirty boxes and at most every 3 frames for a piece that only moved (rubble pushed
by a hit was 30 ms a frame of stamping); big-event scars hide far LOD and near meshes wholly inside the levelled ring
at once and send changed clusters to the LOD worker in batches of 16 (a fuel-depot blast's houses stood ~60 frames
behind 96-cluster batches; flat on the first frame now, the ring's edge within ~20).
Left for round 12: break-off still copies ~2M world cells (~27 ms: world shells remove it); first mesh of a new big
piece ~20 ms (pooled).

## Round 12 plan: measured first (2026-12-17)
The round 11 plan said "world store edits close into shells". Measured before building it (`mem` now breaks memory
down): the outskirts load at 2.8 GB with no edit at all; an RPG fight on a house adds 63 MB (28 store chunks, 93
world pages); a village fire 30 MB of world pages. Edited world cells are not where memory or time goes. Where it does:
- **Renderer near-chunk CPU copies: 471 MB** (1,094 chunks), kept to rebuild merged cluster buffers; the same meshes
  are 11 MB of their own GPU buffers. Far LOD 111 MB and ground tiles 109 MB of GPU buffers.
- **Break-off**: a chimney breaking off cost 33 ms (a `Cell` list of ~2M cells) plus 19 ms of store write-through
  (each touched store chunk made again from the terrain, ~1 ms each).
Order:
1. Break-off without a cell list, store write-through without making chunks again. **Done** (below).
2. Near meshes without CPU copies: merge cluster buffers on the GPU (buffer-to-buffer copies) and drop `near_cpu`
   (target −~450 MB); this is the first half of draw-call merging. **Done** (−~650 MB).
3. A compact vertex (44 → ~20 bytes: quantised position, packed normal and colour) for world and piece meshes: about
   half the mesh memory and upload time everywhere. **Done** (24 bytes).
4. Block-local bubbles: cold pieces thaw only the touched blocks (the ~45 grid walkers move to a block API).
   **Measured, not needed** (no scene leaves a piece cold).
5. Quiet edited world pages pack like cold piece cells (small today; after 2–4). **Measured, not needed** (≤36 MB).
6. Vegetation on the same rule (check what it costs first).

### Round 12 progress (2026-12-17)
Step 1: a big component (`BLOCKS_FROM` cells and up) goes from the world's pages straight into the new piece's grids
(`detach_big`: a row of world pages per task on the pool, no `Cell` list), with page-level dirty marks (a 27-bit mask
of neighbour chunks per page). Store write-through takes what the terrain makes from the world's cache of generated
pages instead of generating each chunk again, and groups world chunks by a map (was a list scan). Chimney break
frame: detach 33 → 12 ms, store write 19 → 5 ms; the first rocket's worst frame 66 → 12 ms.
Step 2 (2026-12-18): near meshes keep only each chunk's vertex count and indices on the CPU (`near_idx`). A group
merge copies vertices on the GPU from its old merged buffer (unchanged chunks) or a changed chunk's own upload (its
positions from the group's corner), and builds the index buffer on the CPU. Near CPU copies 471 → 46 MB; process at
the outskirts load 2.82 → 2.48 GB; stress rows 600–700 MB lower (rpg-house 2.95 → 2.31 GB). The load shot is
pixel-identical to before. Indices are ~12% of a mesh; a GPU index rebase (compute) would take the last 46 MB, left
for the vertex work (step 3).
Step 3 (2026-12-18): lit geometry is drawn from 24-byte vertices (`mesh::GpuVertex`, was 44): position as f32,
normal as snorm16 with the surface row in w, colour as the square root of the linear value in unorm8 (dark shades
keep their steps) with corner shade in alpha. Meshers still build `Vertex`; near, LOD and ground meshes are packed on
the worker that built them (`MeshData::seal`): packing at upload cost ~3 ms a frame in a burning village. Water
surfaces keep full vertices (their fields are data). GPU meshes: near merged 471 → 278 MB, LOD 108 → 65, ground
109 → 75; process at the outskirts load 2.49 → 1.79–1.87 GB. Shots differ in ≤36 of 921,600 pixels (max 30/255).
Steps 4–5 measured, not built (2026-12-18): no stress scene or rocket test leaves a piece cold (pieces settle into
the world or stay small: 0–8 MB of piece cells, no thaw over 2 ms), and edited world pages peak at ~36 MB (barrage)
of ~1.5 GB. Block-local bubbles would move ~45 grid walkers to a block API for nothing measurable; packing quiet
pages would slow every sim read for ~25 MB. Revisit if a scene shows either (`mem` reports both).
Instead, rubble-hit spikes (a rocket into a chimney and its rubble: 50–81 ms frames, on the previous build too):
- Break-off crumbs: a rocket's 2,600 crumbs (10 cells each) took 41 ms in one frame, ~10 µs each making a 16³
  generated shade page; a crumb's shade now comes from `shade_for` where no shade page is stored (what the store
  already does; matched the generator on 27,148 cells checked). Draining takes at most `DETACH_MS` (4 ms) a tick in a
  big world, and a big component (≥ `BLOCKS_FROM`) only goes first in a tick. Dropping emptied cells reads page by
  page (was ~10 ms for a 1.9M-cell chimney, cell by cell).
- New big pieces: a 1.9M-cell chimney meshed its 369 groups in one frame (32 ms + join + upload). A piece not drawn
  yet waits its first frame, then meshes at most `FRESH_GROUPS` (80) groups a frame and draws when all are done; near
  chunk meshes over it wait meanwhile (`piece_hold`), so the world keeps drawing it: shots frame by frame show no gap.
- Piece meshes are packed on their mesh workers (`seal`) and join packed: worst join 9–11 → 6 ms, upload 8–9 → 5 ms.
Result, three runs: worst frames 28–31 ms (were 50–81) over the four phases of the chimney test.

**Next: step 6, vegetation** (own session: the user has more to add to the world first).
