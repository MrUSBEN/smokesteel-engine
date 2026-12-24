# Smokesteel performance

Performance is a feature: the test room is tiny next to the levels it has to grow into. This file holds how to measure, the
current budget, what was fixed and why, what other voxel engines do, and the ordered plan. Tags: grep `[tag]`.

## Barrage fixes (2026-12-13, after the S2b radio play-test)
User play-test: barrage/meteors/firestorm fell to 1–3 fps and did not recover. Headless barrage S at 7 s, per frame:
| | before | after |
|---|---|---|
| step | 65 ms (heat 35, therm 34, gas 27) | 23–37 ms |
| GPU | 101 ms (lamp grids 165 ms in some frames) | 4–18 ms |
| hot cells | 504k | 140k |
Causes: every blast flash was a new light traced into a 64³ shadow grid (~30 ms GPU each, 4–5 a frame); each fireball
flashed ~15k ground cells that then sat in the heat list; GI copied its whole texture once per job (now the stale box only).
Gas counted box volume (5.8M) as work, so every knob crashed; it now counts stepped cells.
Barrage M aftermath (burning village, 7–9k fires): gas 65 → 26 ms/frame (3.7M → 1.0M cells, `gas_floor`), ~9 fps headless.
Still open: the burning village's smoke (coarse gas cells far off, S2d), big floods (water levels, S2d: the particle
pool holds ~1.25 m³), draws/shadow of hundreds of rubble pieces (batched meshes, S2b). Stress suite not re-run yet.

## [measure] How to measure
- **F3** in game: fps, frame min/max, 1% low, spike count (frames over max(2× median, median + 8 ms)), a 300-frame graph with 60/30 fps lines,
  CPU time per system this frame, GPU time per pass (timestamp queries, a few frames late), the worst frame of the last 5 s broken
  down by system, and "outside frame" = wall time the game loop did not spend in its own work (OS, input, driver, presentation).
- **Console** (`` ` `` or F1): `perf dump` prints the report; `vsync`, `fpscap N`, `timescale X`, `shadows off`, `smokeres half|full`,
  `fire`, `boom`, `water N` make repeatable load. `help` lists everything.
- **Headless**: `smokesteel --shot out.png --size 2560x1369 --script "sandbox; ...; bench 300; dump; perf on; shot"`.
  `bench N` reports CPU avg/worst and GPU per pass; `dump` writes the same report as the console; `perf on` / `console on` draw them
  into the screenshot. Use a fixed scene script so numbers compare between builds (see [budget]).
- **GPU, whole frame** (S2.0): F3 shows the passes (first to last stamp), the GPU frame-to-frame period (period − passes = GPU
  idle or untimed work) and the KB of queue writes (`render::wbuf`/`wtex` count every `queue.write_*`; they run before the
  first stamp). Headless `bench` also prints `gpu wall` = submit to GPU idle, uploads included (the GPU is idle before each
  bench frame), METRICs `bench_gpu_ms`, `bench_gpu_wall_ms`, `bench_upload_kb`.
- **Stress suite** `qa/stress.txt` (`sh tools/qa.sh full` or `smokesteel --qa full --only stress`): see [stress] below.

## [budget] Current budget (RTX 4070, 2560×1369, vsync off)
Scene: `sandbox; pos 1.0 1.6; aim 4.4 1.4 2.6; boom 3.4 0.3 1.6; burn 3.4 0.2 1.6 30; burn 4.4 0.2 2.6 30; wait 2` + a water drum
(~2 600 water particles, ~600 smoke puffs).

| Part | ms | Note |
|---|---|---|
| sim (all systems) | ~1.0 | tools, bodies, heat, stability, fx |
| thermal (`update_thermal`, in F3 `heat`) | <0.1 idle | 10 Hz; only listed hot/cold cells and their neighbours; particle heat runs in `settle_fluids` (F3 `water`): a 600-particle molten pour + sandbox water ≈ 4.5 ms sim at 1280×720 |
| water (PBF) | ~1.6 | worker pool; scales with particles |
| smoke volume (CPU splat + sun march + upload) | ~1.2 | scales with puffs × puff volume |
| render record | ~1.6 | ~1 600 draws; instance + sprite upload |
| HUD | ~0.1 | was 2.6 ms while moving past labels |
| people + blood sim | <0.1 | 2 people, ~40 drops; F3 `people · blood` |
| people/blood instances | <0.1 | per-part meshes cached by rev; F3 `people/blood inst` |
| GPU total | ~2.1 | shadow .17, opaque .47, water+zres .6, main+smoke .9 |
| **frame** | **~5.9 (170 fps)** | 1% low limited by first-frame font atlas only |

Fluid lab (2026-12-03, `pos 20.0 2.6; aim 20.0 0.3 5.0; wait 8; bench 120`): 4 200 particles (lab ~1 200 + tanks), water sim 2.4 ms,
GPU 1.3 ms, frame 4.6 ms (216 fps). Shot + bomb on both people (225 decals, 2 ragdolls): frame 4.3 ms (232 fps).
After moving all fluids to the screen-space surface (same bench, 1600×900): frame 4.1 ms (244 fps), GPU 0.95 ms, fluid pass 0.52 ms
(blur radius cap 32 px; trail splats add ~1–4 per falling particle).

Museum + GI (2026-12-03, 2560×1369, `start; eye 20.3 1.7 14.6; aim 20 1.0 9.5; bench 240`): frame 5.6 ms (178 fps), GPU 2.9 ms
(shadow .23, gi .42, opaque 1.04, water 1.1 — fluid lab in the frustum behind walls, main .09). GI was 2.5 ms before: per-hit sun
marches replaced by a per-probe cached sun visibility, background refresh slowed to 1/40 of the grid per frame at 24 rays.
Fluid passes are skipped when no fluid particle is in the view frustum. Load-time GI bake: ~150 ms in the first frame.

Sandbox round (2026-12-03, 1920×1080, `bench 300`): fog shed interior frame 15.0 ms / GPU 7.45 ms (gi 2.44, water+fog cs 1.62,
main+smoke+fog 1.80); yard with lava/molten/goo pools 11.5 / 4.2 ms; museum 10.2 / 3.0 ms. Fog costs ~2.5 ms GPU when a box fills the
screen (per-pixel march + 196 k-cell in-scatter with 16 light DDAs). CPU avg ~10 ms here includes the blocking GPU poll per bench
frame. Next fog items: skip `cs_fog` when no box is in the frustum, half-res `fs_fog` with depth-aware upsample, update the grid at
half rate with temporal reprojection.

Fire (2026-12-03, 1920×1080, crate + vegetables burning, ~300 burning voxels): frame 9.9 ms (101 fps) vs 6.7 ms before
lighting it; GPU 3.9 ms. The extra CPU is the fire step (neighbour heating through `heat_world`, HashMap lookups) plus soot
puffs in the smoke volume. Next fire items: fire step on a worker, a dense heat array per active chunk instead of HashMaps.

Round 5 (2026-12-03, 2560×1369, start view, `bench 120`): GPU 4.51 ms with reflections high (opaque 1.28) vs 4.04 ms off
(opaque 0.90) — reflections cost ~0.4 ms; HDR post (metering + 5-mip bloom + tone) is folded into `hud`/frame time and is small.
Casts under 4 cells stay in the world: a splash used to become ~250 one-voxel bodies.

Round 6 (2026-12-03, 1280×720, sand heap blast `sandbox; pos 10.5 2.5; aim 12.5 0.3 2.5; bench 10; boom 12.5 0.4 2.5; bench 30`):
before, 60 ms avg / 133 ms worst (GPU 46 ms: GI hot boxes re-traced the whole grid several times a frame as sand landed
everywhere; CPU stab 45 ms: one support box around the whole spray). After: 13.5 ms avg / 17 ms worst, GPU ~4 ms. Fixes: GI edit
boxes merged per area and traced within a 14 k probe budget a frame (big boxes in z slices); support boxes per edit cluster;
settling grains skip the support check; lamp grids re-trace at most once a frame (and point lights no longer re-trace every frame
from a direction mismatch). Lamp shadows: ~0.2 ms in the museum A/B. First frame still pays the ~300 ms GI bake.

Target: 144 fps (6.9 ms) on this machine, 60 fps on a mid GPU at 1080p — keep each new system's steady cost visible in F3.

## [fixed] Fixed in the perf round (2026-12-02)
| Problem (from the user's F3 screenshot) | Cause | Fix | Result |
|---|---|---|---|
| Spikes to 30–40 ms while turning fast, 27.7 ms "outside frame" | Frames were driven by `RedrawRequested` = Windows WM_PAINT, the lowest-priority message; high-rate raw mouse input starved it | Render from `about_to_wait` after each drained batch of OS events; sleep when minimised | gaps gone in hidden-window test; check with F3 in play |
| Water step spikes (4.9 ms) | Pool workers fell asleep after 300 µs; a condvar wake costs 0.1–1+ ms on Windows, and the last-woken worker holds the frame | Workers spin 50 µs, then `yield_now` up to 8 ms (covers a whole frame), then sleep | steady ~1.6 ms |
| HUD 2.6 ms when moving near exhibit labels | Label text scaled continuously → egui re-laid out text and rasterised new glyph sizes into the atlas every frame; a shrink loop measured the subtitle several times; titles drawn twice for "bold" | Font sizes snap to a 7% ladder, fog tint quantised (colour is part of egui's layout cache key), one cached measurement, single draw | ~0.1 ms |
| Dense smoke costs GPU | Full-res raymarch, ≤110 steps × 3 noise octaves per pixel | Half-res march (one ray per 2×2, farthest depth) into RGBA16F + depth, depth-aware bilinear upsample | smoke pass 1.89 → 0.64 ms at 1440p, no visible halos |
| Every chunk drawn every frame | No culling | Camera frustum culling for chunk draws, sun-box culling for shadow draws | scales with level size; F3 shows "chunks culled" |
| Per-frame allocation in smoke splat | `Vec` built each frame | Kept as a field | — |

## [round11] Round 11 costs
- Gas grid: face/open masks refreshed one layer in ten per tick (rolling) instead of all layers; trace cutoff 2e-4 and
  warm cutoff 1 K let thin clouds end on time (nitrogen/acid clouds were lingering and lagging).
- Haze puffs capped at 45 live (`HAZE_MAX`), spawned only above 1.2 % concentration.
- Carrying: one pass over awake bodies + fluid per moving upright carrier (only while something is dragged).
- Acid fumes: CPU binning of acid particles (hash map, ≤ 25 m), ≤ 14 rectangles in the tone pass uniform.
- Electric shells: one additive cube per live node within 30 m.

## [teardown] What Teardown does (Dennis Gustafsson / Tuxedo Labs)
From two reverse-engineered frame breakdowns ([acko.net](https://acko.net/blog/teardown-frame-teardown/),
[juandiegomontoya](https://juandiegomontoya.github.io/teardown_breakdown.html)) and interviews
([80.lv](https://80.lv/articles/teardown-developer-breaks-down-multiplayer-and-voxel-destruction-tech),
[SE Daily](https://softwareengineeringdaily.com/2025/01/02/teardown-and-voxel-based-rendering-with-dennis-gustafsson/)):
- **No triangles for voxels.** Each object is a 3D texture, 1 byte per voxel (palette index). The renderer rasterises the object's
  bounding box and ray-marches the volume in the fragment shader (DDA), writing depth itself. Destruction = texture edits, no remesh.
- **Mips of occupancy** (½ and ¼ size) let rays skip 2³/4³ empty blocks.
- **One coarse world volume** (1 bit per 2×2×2 voxels + mips) for shadows, AO and reflections; updated with small sparse uploads.
- **Few rays, then reuse:** AO 2 rays/pixel, sun 1 ray/pixel with blue noise; volumetrics at quarter resolution; separate buffers
  per effect, each denoised (depth/normal-aware spatial blur) and **temporally accumulated** (reprojection + neighbourhood clamp, 50/50).
- **TAA everywhere:** jittered projection; transparency by blue-noise dithering resolved by TAA instead of sorted blending.
- **Cheap where it doesn't show:** smoke = CPU particles drawn as tiny meshes, water = flat quads with up to 64 shader ripples,
  bloom/DOF at low resolution, front-to-back draw with manual occlusion checks.
- **Physics:** Gustafsson's newer engine work moves to sub-stepping instead of solver iterations and a parallel solver for big piles.

## [general] General rules we follow
1. **Measure first, keep it visible** — every system has a timer in F3; no optimisation without a before/after number.
2. **Frame pacing beats average fps** — 1% lows and spikes are what players feel. Never block the main thread on the OS, files,
   shader compiles or GPU readbacks (timestamps are read back from a ring, a few frames late).
3. **No per-frame allocation in hot paths** — reuse `Vec`s, keep scratch buffers in structs.
4. **Data-oriented** — flat arrays (the voxel grid, particle SoA), index not pointers, work on dirty regions only (remesh touched
   chunks, regional stability, upload only the occupied smoke box).
5. **Parallel by default for big loops** — persistent pool, chunked `par_for`; keep the main thread for orchestration.
6. **Do less work per pixel** — lower resolution for soft effects, temporal reuse, early-outs (smoke skipped when empty).
7. **Cull before you draw** — frustum now; occlusion and distance LOD later.
8. **Amortise** — spread non-urgent work over frames (smoke lighting, far chunks, stability), budget per frame.

## [plan] Ordered plan as the game grows
Status 2026-12-12: built — #4 (as 32³ chunks, `store.rs`), #6 (far heightfield, far LOD, surface-nets ground), #9 cascades (far cascade; static-map caching not yet), #10 partly (window moves, LOD and budgeted meshing on workers; blast remeshing still on the main thread), #5 partly (5 cm GPU occupancy, no 1-bit mips). #1 built 2026-12-12 (`present.rs`: fixed 60 Hz tick, ≤4 ticks a frame, camera/bodies/people blended between ticks, mouse look per frame). #2 deferred: the smoke volume build is already parallel (~2.5 ms CPU in the heaviest smoke bench) and pipelining it needs the renderer restructured; record (~4.7 ms) is the bigger target → #3. Pending: #2, #3, #7, #8, #11. Bench prints the average step/sync/render split.

| # | Work | Why | When |
|---|---|---|---|
| 1 | Fixed-rate sim tick (60 Hz) decoupled from render + interpolation | stable physics; lets sim and render overlap | M4 |
| 2 | Pipeline frames: smoke splat and instance building on the pool while the main thread records | ~2–3 ms off the main thread | M4 |
| 3 | Merge chunk meshes into a few big buffers + `multi_draw_indexed_indirect` (or region batches) | draw count ~1 600 → tens; record time | M5 |
| 4 | Sparse world storage: 8³ bricks with occupancy bits, empty/solid bricks not stored | memory and meshing for big levels | M5 |
| 5 | Coarse occupancy volume (Teardown-style, 1 bit per 2³ + mips) on the GPU | cheap AO, soft shadows, smoke/water collision, far raymarch | M5 |
| 6 | Distance LOD: far chunks meshed at 2×/4× voxel size, or ray-marched bricks | levels larger than the fog range | M6 |
| 7 | Temporal reuse for smoke (quarter res + reprojection) and the sun transmittance every other frame | heavier smoke at the same cost | when smoke grows |
| 8 | Water on the GPU (compute PBF, counting-sort grid) beyond ~10 k particles | CPU PBF scales ~linearly per core | when needed |
| 9 | Shadow caching: re-render the static shadow map only when the world changes; cascades for big levels | shadow pass scales with level | M5 |
| 10 | Background meshing threads and async GPU uploads (staging belt) | no hitch when a blast remeshes 100+ chunks | M5 |
| 11 | Profiler integration (Tracy or puffin) behind a feature flag | per-thread timelines beyond F3 | M4 |

## Burning house in a big world (2026-12-12)
`bench` now prints a `sync split` (streaming: window / ground / LOD, chunk meshing, GI+fog+shadow updates, body boxes,
body meshing). A burning house cost 19 ms of `sync` per frame: every dirty chunk (char on a roof) rebuilt the ground
tiles under it on the main thread. `Ground::window_changed` now hashes each chunk's ground cells and skips chunks whose
ground did not change: ground 9.1 → 0.9 ms, frame 34.7 → 18.8 ms (same view, RTX 4070, 720p). Left: window streaming
~2.9 ms and LOD ~2.9 ms that are there without the fire too.

## World rework R1 + R2 (2026-12-13)
Window chunk meshing (flat facets + baked sky light): 0.17 ms per 16³ chunk (cubes) → ~0.46 ms; sky light shared per
10 cm lattice point (per vertex it cost 3×). Far LOD first batch after a jump: ~0.9 s meshing + 0.45 s fine grids on the
worker (level-0 clusters within 40 m hold ~7.5 M vertices: flat facets repeat vertices per quad, as cubes did). Fixed: the
LOD asked for the same clusters twice (levels noted after choosing the next batch). Edge chunks read terrain once per
column (per cell it cost 3 ms worst frame). QA quick: walk 8.1 / 18.0 ms, fly 12.7 / 19.1 ms (baseline 7.3/15.5,
11.4/17.7). Next levers: merge coplanar flat facets (vertex count), lower GI work in big worlds (only bodies + eye use it).

## World rework S1a (2026-12-13)
Near mesher: a 32³ store chunk with sky light ~3–5 ms on its worker (4–6 threads); the village (1169 chunks within
40 m) primes in ~0.3 s at load. Main thread: snapshot + uploads ~0.1 ms walking, ~1.4 ms with a burning house (fill
snapshot and a few chunk uploads a frame). First cut re-scanned ~9000 clusters every frame (walk 14.6 ms); now only
after the camera moves 1 m and content per cluster is cached: walk 7.5 / 16.4 ms (baseline 7.3/15.5), fly 12.3 / 16.6.
Burning house (same view as 2026-12-12): 16.7 ms frame, was 18.8. Window chunks are no longer meshed in big worlds.

## World rework S1b: paged global world (2026-12-13)
First cut: walk 17.9 ms. Sim step 6.6 ms standing still: every read of an untouched cell (player collision, weather,
GI) ran the terrain generator. Generated pages are now cached per layer (32 shards × 128 pages, a per-thread last-page
shortcut): step 0.18 ms. GI shade comes from the material read (`World::read_shade_box`), not a second generator pass.
View-volume refresh after a move: 8 chunks a batch within 3 ms (~0.2 ms a chunk: GI summary + fog occupancy). QA
quick: walk 8.5 / 14.0 ms (baseline 7.3/15.5), fly 9.8 / 13.4 (11.4/17.7). Known: room 12.7 ms vs 9.9 baseline and
museum 14.4 vs 11.2 — water does ~2× its old time (each `fsolid` is two page-hash lookups instead of dense indexing);
levers: a per-step dense snapshot of the water's box, or a page cache in the water grid. Stability: whole-structure
checks 0.25–1.3 s (hall), a blast near a house ~46 ms; levers: async solve, parallel BFS, cached generated boxes.


## S1b play-test (2026-12-13, user, 2560×1369, RTX 4070) — open items for the next round
The look is right (user: "very nice"); perf is not. F3 readings from the user's shots:
- **Building breaking up (RPG into a house):** 24 fps, sim 21 ms — heat 16.1 ms, bodies 4.9 ms (250 bodies), therm
  11.3 in the worst frame (117 ms). Back to 109 fps (sim 0.3 ms) once pieces settle. Lever: heat/therm over many fresh
  bodies and broken cells (why does heat cost 16 ms when nothing burns? likely every new body/cell seeded hot or
  re-scanned), body contact cost per new piece.
- **Water poured into a crater with debris:** 9 fps, sim 29 ms (water 7.3, smoke 3.9, heat 17.1), re-mesh 5.5 ms
  (16 chunks), GPU 28 ms (opaque 13, water 5.1).
- **It does not go away when flying far away** (now the sims are global, nothing ever leaves): 5 fps, sim 20 ms
  (heat 15.9, water 4.2 for 2170 particles still awake), re-mesh 14.3 ms (80 chunks), view volume 4176 chunks to
  refresh, GPU 41 ms (gi 15, opaque 16.6). Needs:
  1. **Sleep / settle:** water that has come to rest, heat that has reached ambient and bodies at rest must cost
     nothing (activity islands, `WORLD-REWORK` S2); find what keeps heat at ~16 ms with no fire.
  2. **Budgets and sim LOD by distance** (S2): far activity steps less often, within a per-system ms cap.
  3. **Re-mesh churn:** something re-meshes 80 chunks a frame far from the player (wet/settling cells marking dirty
     every frame?); the view-volume refresh backlog (4176) suggests the volume keeps being moved or invalidated.
  4. **GPU:** GI 15 ms and opaque 16.6 ms at 2560×1369 in the fly-away view (many near/LOD meshes drawn).

### Round 1 on it (2026-12-13, headless 1280×720, RTX 4070; repro = qa scenario `outskirts-house-rpg` + 2000 water)
Findings: the "heat with nothing burning" was a burning house (rockets set it alight: ~40k listed cells, 26k of them
100–500 K over ambient), so the list is real; the cost was serial passes. Gas was the biggest system: one cloud's box
grew to 640k cells over the burning house while 170 pages held gas, and the face/open refresh redid 1/10 of the box a tick.
| Item | Before | After |
|---|---|---|
| `thermal_world` at ~39k cells (per heat tick) | 8.1 ms (par 2.0, merge 2.9, retain 3.3) | 4.0 ms (settle test on the pool) |
| `fires` map | SipHash `HashMap` | `CellMap` (one multiply) |
| Gas per tick, house burning | ~60–130 ms (warmth walked 44k hot cells per cloud, whole box stepped) | ~30–47 ms |
| Gas avg per frame, far away | 17.5 ms | 5.5 ms |
| Gas + stability on one frame | 65 ms spikes | never together (stability waits a frame) |
| Frame avg near house / 300 m away (settled) | 52 / 53 ms | 36–40 / 23–32 ms |
Re-mesh "churn" far away was the view-volume backlog after a 300 m jump (all new chunks, 3 ms a frame): once drained,
0 chunks a frame. Still open: gas tick ~30–47 ms in one frame (spread it over frames: S2 budgets); stability 3–13 ms
avg while breaking (async, item 3); render CPU near the fire: smoke volume ~9 ms and record ~15 ms at 2.4 M tris;
stream window step ~3.5 ms a frame near a burning house; condensing steam ~6 ms a gas tick (64 world reads a cell).

### Round 2 (near field, debris) — 2026-12-13
The user's play-test (156–186 pieces: bodies 14–16 ms, piece re-mesh 40 ms in a frame, ~2300 draws) traced to
burning pieces: every burnt-out cell woke the piece, re-split it and bumped its mesh, so 51 of 56 pieces never slept.
Ash batches (see ENGINE-SPEC `[heat]`) + mark-only re-mesh every 8 frames: awake 51/56 → 24/44, bodies 3.9 → 2.2 ms
in the headless 13-rocket repro. Left: body–body contacts are per voxel sample (1.3–1.9 ms at ~45 pieces, grows with
pairs): simple-shape contacts are the "cheap pieces" step of S2b. Fixed a crash in `blast_ignite` (index into the body
list after a split removed one).

Second pass, rocket-hit frames (13-rocket repro, 2560×1369). Each hit was 150–266 ms; the worst-frame split showed
stability, the blast and the store write-back:
| Cost | Before | After | How |
|---|---|---|---|
| Piece–piece contacts | 1.3–1.9 ms/frame | ~0.3 ms | 96 spread samples per piece (`bsamp`), reach check first |
| Store write-back | 30–80 ms | 3–5 ms | grouped per store chunk, one terrain generate, `par_each` |
| Support check | 20–190 ms | 8–25 ms (copy only) | solved on a worker, applied 6 ticks later |
| Blast fireball ignite | ~30 ms | ~5 ms | one dense box read instead of 7 lookups a cell |
| Blast carve | 40–78 ms | 18–34 ms | `mark_dirty` skips chunks marked lately |
| Steam condensing | ~5 ms/gas tick | <1.5 ms | block read, direct share, `soak` only on overflow |
Result: hit frames 54–84 ms, burning house 23–30 ms avg (was 31–40). Left: render CPU 13–17 ms every frame, gas
tick ~12–17 ms every 6th frame (page setup, mix, gather each 2–5 ms), support copy 8–25 ms for 2–5M-cell boxes, and
carve still visits ~80k cells for an RPG (area weapons making chunks plus dust is the real fix).

## [stress] Stress suite, first numbers (S2.0, 2026-12-13, headless 1280×720, RTX 4070, effects at full)
Target (raised by the user 2026-12-14, weak machines must run all of it): **≥ 60 fps average (16.7 ms), no frame
over 33.3 ms** on the GTX 1060 / Steam Deck class; on the RTX 4070 that leaves ample headroom. (Was S2e: ≥ 30 fps,
50 ms.) Baselines in `qa/local/stress-baselines.txt`.
| Scenario | Avg / worst ms | GPU wall | Mem | Biggest step costs (ms avg) |
|---|---|---|---|---|
| rpg-house (4 RPG hits) | 18.5 / 32.2 | 6.8 | 1.96 GB | smoke 1.6, gas 1.2, heat 0.8 |
| street-fire (8 m ignite) | 179 / 342 | 57 | 2.19 GB | bodies 31.6, heat 26.3, therm 16.5, smoke 12.8, gas 10.8, fire 9.8 (639 pieces) |
| junkyard (300 crates) | 12.1 / 25.8 | 5.1 | 1.85 GB | — (all asleep) |
| flood-water (10k particles) | 29.4 / 40.3 | 9.4 | 1.95 GB | water 10.0 |
| flood-lava (5k particles) | 38.6 / 63.8 | 12.0 | 1.99 GB | water 6.8 |
| barrage (80 RPG blasts at once) | 359 / 692 | 91 | 1.63 GB | smoke 65, gas 59, heat 17.6, fx 6.1 |
| meteors (100 bombs over 120 m) | 225 / 342 | 73 | 1.48 GB | smoke 20, fx 15.8, heat 8 |
**Round 2 (2026-12-14, S2b–S2d, same setup; rules in ENGINE-SPEC `[levels]`):**
| Scenario | Avg / worst ms (S2.0 → now) | What did it |
|---|---|---|
| rpg-house | 18.5 / 32 → 14.6 / 32 | carve as one brush pass |
| street-fire | 179 / 342 → 84 / 151 | fire order sorted once a pass, crumbs, touch wakes, gas heat walk on the pool |
| junkyard | 12.1 / 26 → 11.6 / 23 | — |
| flood-water | 29.4 / 40 → 25.6 / 40 | — |
| flood-lava | 38.6 / 64 → 26.6 / 57 | ground tiles via worker, bare-ground clears skip support |
| barrage | 359 / 692 → 14.4 / 26 | contact pass looks up heat, area fireballs, crater support skip, heat/gas levels |
| meteors | 225 / 342 → 12.3 / 18 | far puffs skip collisions, gas puffs far |
User repro (40 blasts at 45 m, then 260 m away): near 104 → 34 ms; walked away 20 ms avg (worst 52: a far house's
support check). Over target: street fire (the near inferno), lava and far support-check spikes (25–30 ms). The bench
"window" stream cost (3.6 ms) is the GI/fog backlog after the scenario's teleport, not a steady cost.

**Round 3 (2026-12-14, S2 attention + budgets + big events; ENGINE-SPEC `[attention]`, `[bigevents]`):** run-to-run
noise on this machine is about ±15 % (the same build measured flood-water 23.5 and 26.7 ms, street fire 56 and 65).
| Scenario | Avg / worst ms (round 2 → now) | What did it |
|---|---|---|
| rpg-house | 14.6 / 32 → 15.0 / 30 | — |
| street-fire | 84 / 151 → 56–65 / 96–121 | burning pieces take turns, awake cap, heat radius, moisture turns (a 56 ms spike), gas half-tick heat + double step |
| junkyard | 11.6 / 23 → 11.6 / 29 | — |
| flood-water | 25.6 / 40 → 23.5–29 / 34–52 | water neighbourhood reads through a page cache |
| flood-lava | 26.6 / 57 → 26.1 / 56 | — |
| barrage | 14.4 / 26 → 13.1 / 21 | — |
| meteors | 12.3 / 18 → 12.2 / 18 | — |
| nuke (new, 100 m on the village) | 6.3–7.6 / 12.6–14.4 | a generator scar + a scripted spectacle, no carve |
User repro (far barrage, walk away): 20 → 8 ms after 8 s (fires 0, awake 0, hot 0). Still over target: the street
fire (one gas box stepping ~290k cells is a 40–50 ms tick) and lava's worst frame.

Findings: (1) GPU is not the wall: every scenario is CPU-bound (gpu wall ≤ ⅓ of the frame); queue writes are
0.2–1.3 MB a frame. The play-test's "hidden GPU time" in the live game is the pipelined frame (F3 now shows the GPU period).
(2) Big events are smoke + gas (S2d coarse cells) and heat (S2c zones); the street fire is pieces from burning
(S2b cheap pieces / settle to rubble). (3) Effect pools saturate in fire/blast scenarios (28k chips overwritten in the
street fire) and the effect update itself costs up to 16 ms (meteors): the governor's `fx_particles` now scales them in
the live game; the pool update walks every slot and checks the world (next: walk live slots only).
(4) Not scriptable yet: collapse without weapons, gas filling a building, tunnelling, buoyancy lake, nuke.

**Round 4 step 1 (2026-12-14, liquid columns; headless 1280×720, RTX 4070):**
| Scenario | Avg / worst ms | Note |
|---|---|---|
| flood-call (new, radio water L) | 14.2 / 26.0 | water 0.14, cols 0.13 ms a step; no particles |
| lava-call (new, radio lava L) | 14.7 / 23.5 | was 15.3 / 64.6: setting lava ran a 31 ms support check; it fills up from its bed, so none |
| lava setting (60 s on, 600 frames) | 12.0 / 21.5 | cols 1.3–2.9 ms a step while writing basalt (geometry refresh ~1.3 ms) |
| flood-water / flood-lava (10k / 5k particles, unchanged) | 24.0 / 37.5, 27.1 / 70.2 | the particle path for small pours near the player; still over target |

**Round 4 step 2 (2026-12-14, support checks, piece size, near draws):**
| Scenario | Before → after | What did it |
|---|---|---|
| support check, main thread (RPG house / barrage / lava) | 31 / 16 / 31 ms → 1 / 2.3 / 0 ms | only stored pages copied; top search, generation and solve on the worker, landing later for a big box |
| rpg-house | worst 30 → 24 ms | same |
| barrage wreckage (80 blasts, then 30 m away) | 12.0 / 20.9 → 11.5 / 22.0 ms; near draws ~300 → ~90 | near chunks merged per 3.2 m group |

**Round 4 step 3 (2026-12-14, clouds):**
| Scenario | Before → after | What did it |
|---|---|---|
| street fire (8 m ignite, 9 s in) | 60 / 100 → 30 / 59 ms (gas 7.4 → 0, puffs 8.5 → 0.1) | past 6000 burning cells a fire's smoke rises as plume clouds per 6 m column, not through the 20 cm gas grid |
| nuke mushroom, 1 km / under the cap | 900 puffs → 1 cloud; GPU 4.0–4.4 ms total, smoke pass 0.3–0.5 ms | analytic shape marched in the half-res smoke pass |
The step profile's "smoke" row used to include gas, moisture, radiation, electric and softs; it is now the puffs alone.
Still over: the street fire's heat + thermal (6.8 + 5.5 ms a step) — round 4 step 4.

**Round 4 step 4 (2026-12-14, heat budget, bulk, aftermath):**
| Scenario | Before → after | What did it |
|---|---|---|
| street fire, thermal tick | world 5–8 + pieces 13–16 ms → world 4–7 + pieces 0.1–4.6 ms; step avg heat 6.8 → 3.8 ms | pieces on the pool with strides; budget stretches strides |
| street fire, 33 s in | hot 250k → 10k cells; frame avg 13 ms | aftermath pass lets lukewarm cells go over budget |
| street fire frame | 30 → 27 ms avg | sync stream ~6 ms (window 3.6, lod 2) and CPU render ~10 ms remain |
Spike left: a burning house collapsing (stability apply 72 ms + piece mesh 84 ms in one frame).

**Round 4 step 5 (2026-12-14, chained QA, new stress rows):**
| Row | Avg / worst ms | Notes |
|---|---|---|
| village-inferno | 96 / 494 → ~70 / 220 | burning pieces re-mesh by grid box with a wait (body mesh 29 → 8 ms avg); contact pass per piece on the pool; pieces in the heat budget. Left: one huge burning house piece (heat pass 25–97 ms when due, ~50 ms first mesh), GPU ~18 ms |
| tall-hit (RPG on the 46 m chimney) | 9.5 / 15.1 | |
| city-flood (three L floods) | 11.1 / 16.6 | |
| wreckage-walk | 11.0 / 22.7 | |
| meteors | 13.5 / 48.5 | worst = one LOD stream rebuild (27 ms) |
| flood-lava | 31.9 / 43 (baseline 24) | particles 12 + columns 6.5 ms a step, sync 15 |
Part of these ran while another game was using the machine (QA perf rows 3–5× slow then): re-measured idle below.

**Round 4 idle re-measure (2026-12-14, `--qa full --only stress`, nothing else running):** QA quick 39/39 (perf room 12.5 / 16.1, museum 13.9 / 17.3, smoke 16.3 / 20.8).
| Row | Avg / worst ms | GPU ms | Notes |
|---|---|---|---|
| rpg-house | 17.0 / 30.3 | 6.8 | gas 0.9 |
| street-fire | 39.0 / 174.5 (baseline 55.4 / 113.4) | 10.6 | heat 5.6, therm 4.0, bodies 3.2; spike = house collapse |
| junkyard | 13.3 / 20.2 | 5.8 | |
| flood-water | 30.3 / 40.4 | 9.5 | water 9.5 |
| flood-lava | **33.2 / 42.1 (baseline 24.9) FAIL** | 10.6 | water 10.5, cols 4.0 — a real regression, not load |
| flood-call / lava-call | 17.3 / 26.1, 17.7 / 28.9 | 7.1 / 7.5 | |
| barrage | 15.0 / 22.0 | 5.6 | |
| meteors | 13.3 / 35.7 | 4.6 | worst = LOD stream rebuild |
| nuke | 9.3 / 15.9 | 4.3 | |
| village-inferno | 75.0 / 242.1 | 20.3 | heat 15.4, therm 13.2, gas 5.8, bodies 4.7 |
| tall-hit | 9.4 / 18.1 | 4.2 | |
| city-flood | 11.8 / 20.8 | 4.8 | |
| wreckage-walk | 11.5 / 24.8 | 4.6 | |
Baselines not accepted: accepting would hide the flood-lava regression. Open: village inferno, flood-lava/flood-water particle path, street-fire collapse spike.

**Fixes round (2026-12-14, after user play):** QA quick 39/39. Stress with faster fire: rpg-house 20.0 / 36.5 (was 17.0 /
30.3), street-fire 34.6 / 204 (39 / 175), village-inferno 79.8 / 277 (75 / 242: heat 15 + therm 12.6 ms, burn time was not
its cost), meteors worst 40.7 (one LOD rebuild), flood-lava 32.6 (regression stays). Fly-through stutter: the user's log
showed 150–225 ms `render record` frames while flying (many window refreshes) and after a nuke; not reproduced headless or
in `--selftest fly` (hidden 2560x1369 window, 57 m/s, 4800 to refresh: no hitch). Record is now split (lights / build /
upload / encode) in F3's worst frame, headless bench and the dev log's HITCH lines, to name the part next time.

**Fixes round 3 (2026-12-15, after user play 3):** a lance cut on a steel mast dropped a 15k-cell piece onto 23 melt
drops: `settle_fluids` binned the body over its whole bounding sphere and the fluid mask walked its whole grid box
(water stage 225 ms a frame, 4 fps): both now only where the fluid is (1.5 ms). The 0.5 m near columns made every
world edit under a page rescan all 1024 columns (12 ms each, lava setting cell by cell): now only the edited ones
(`geom_rect`, ~1 ms; flood-lava 36 → 26 ms avg, passes). Splash spray over a crater read thousands of generated air
pages a substep and the generated-page cache (128 a shard, emptied when full) built each again: pages of one value
are now kept as that value (32k a shard) and a full shard drops an eighth (water 600 → 18 ms a substep). Stress after:
rpg-house 17.2/29.1, street-fire 30.5/138, flood-water 28.7/41.5, flood-lava 26.1/34.3, meteors 11.2/19.6, nuke
7.4/14.3, village-inferno 73.8/193 (open). Meteor shower straight onto a crater lake: water ~34 ms with 2400 drops
in flight (sweeps through non-flat generated pages, a lock and lookup a cell).

**Fixes round 2 (2026-12-15, after user play 2):** the stutter was the Field radio: its aim ring cast a 2 km voxel ray a
frame (100–155 ms aimed at the sky, the 200–240 ms `record build` HITCH lines). Now voxels to 64 m then the terrain
height field (`aimtime`: ≤ 4 ms any way). Old lava-into-lake path wrote one column-sized basalt slab per particle (400
in a 400-particle pour); now quenched as particles (0 slabs). Body meshing: `par_for` is serial under 512 items, so the
"parallel" body mesh ran on one thread: now `par_each`, big bodies in slabs of 150k cells, new pieces under a 1.2 M
cell budget a frame (village inferno 340 → 46 ms worst body mesh). Far-terrain rescans batched 8 a frame on the pool
(meteors worst 44.9 → 19.4). Big-world support checks land when their worker is done (frames waited 50–220 ms).
Stress (`--qa full --only stress`, RTX 4070, 1280×720):
| Row | Avg / worst ms | Notes |
|---|---|---|
| rpg-house | 18.7 / 28.6 | ok |
| street-fire | 32.8 / 183.6 | ok vs baseline; spike = 160k-cell collapse detach (stability 85 ms) |
| flood-lava | 32.1 / 45.0 | FAIL: water particles 10.4 + cols 4.0 ms (open) |
| meteors | 11.5 / 19.4 | ok (was 13.0 / 37.2) |
| village-inferno | 70.1 / 161.2 | heat 14 + therm 11; one 122 ms thermal tick; 250–380k burning cells |
| others | | barrage, junkyard, flood-water, nuke ok; notes rows within 13–18 ms avg |


## Coarse sims round (2026-12-15, headless 1280×720, RTX 4070)
- village-inferno 73.8 / 193 → 22 / 44 ms (final suite run; 23–25 / 53–67 earlier runs). Late gas was 1.06 M stepped cells a tick (175–200 ms), 1.04 M holding no gas: warm-only air now lives on 1.6 m cells. Peak thermal 60–90 ms a tick was 300k burning body cells: pieces over 1500 burning cells burn by 30 cm zones.
- street-fire worst ~135 ms: a 200k-cell house breaking off whole (detach ~45 ms: heat removal 8, world writes 5, body build 18; mesh 10–20 ms on 16 threads). Parallel read, one dirty mark per chunk and sorted cells helped little; the frame no longer waits on a late support check (was 55–65 ms). Next: build big pieces over frames or as coarse blocks.
- Heavy missile blast 90 → 20 ms (sheet search box capped to the blast, fireball flash ≤ 4 m, radius 3.6 m).

## Round 5 (2026-12-15, headless, RTX 4070; perf rows taken while the GPU was free)
- Water sleeps: sandbox puddles solve 3.2 → 1.7 ms; flood-water 13.5 → 6.8 ms water; flood-lava 7.7 → 2.9 ms.
- Water look (continuous corner surface, easing, flow ripples, impact rings): city-flood 10.7 → 11.6 ms avg (meshing
  while levels ease), flood-call unchanged within noise. Simulated splash crown 400 → 150 a hit, 2500 → 1200 in
  flight; the look is drawn spray and rings.
- Clouds: 11 stacked blasts (3 nukes + 8 depots) march 1 cloud instead of 11 (6 nukes + fires: 14 → 4); cloud pass
  ~5 ms at 1080p for the stack. Note: the user's GPU numbers in play (42–45 ms) were at 2560×1369.
- Nuke step 149 → 25 ms (burn-ring fires queued 2 ms a step; scar itself 2.4 ms). `Big/cost` event per big event.
- Breaking: a brittle piece breaks across on a hard landing by energy (48k-cell brick block at 14 m/s: 2 pieces, was
  whole). Open: body remesh budget for many pieces at once, far pieces from coarse meshes.
- Streaming: near meshes stay until the far mesh exists; unbuilt far clusters show the near chunks meshed so far.
  The user's flicker did not reproduce headless (fast low flight shots clean); recheck in play.
- QA quick runs during another game on the GPU failed perf only (every scene 1.5–3× slower, room included); the
  final run with the GPU free passed in full.
- Play-test 5 (user, same day): better overall; empty-chunk holes return after edits (explosions, water) while flying
  fast, bigger with distance, sub-second; water squares still visible. Plan: WORLD-REWORK "Round 6 plan".

## Round 7 (2026-12-17, headless 1280x720, RTX 4070, GPU free; avg / worst ms, session start -> end)
| row | before | after | note |
|---|---|---|---|
| rpg-house | 18.4 / 32.4 | 19.4 / 38.6 | gas grid spikes by blasts in a room (open) |
| street-fire | 26.4 / 107 | 25.8 / 131 | one ~500k-cell collapse component in one frame (open) |
| junkyard | 14.1 / 30.5 | 14.9 / 29.9 | |
| flood-water | 26.3 / 42.4 | 29.3 / 39.0 | 10k poured particles still moving at bench |
| flood-lava | 23.5 / 29.1 | 22.4 / 27.7 | |
| flood-call | 17.4 / 31.6 | 19.4 / 38.5 | |
| lava-call | 17.8 / 28.6 | 19.3 / 28.2 | |
| barrage | 14.1 / 19.9 | 16.3 / 23.4 | merged plumes keep their puffs longer (smoke 1.0 -> 1.5 ms) |
| meteors | 11.2 / 19.1 | 12.1 / 17.4 | |
| nuke | 7.5 / 16.7 | 8.5 / 16.3 | |
| village-inferno | 21.6 / 50.0 | 31.1 / 64.8 | in-view fire no longer fast-forwarded (therm+fire 1.8 -> 5.2 ms); but every fire is out by ~20 s (16 ms avg after) |
| tall-hit | 8.5 / 16.7 | 9.8 / 17.5 | |
| city-flood | 12.1 / 19.6 | 14.5 / 23.3 | |
| wreckage-walk | 14.2 / 29.7 | 14.1 / 27.3 | |
Run-to-run spread is about +-1.5 ms avg. The ignite-heavy inferno script (R 8 x3, 560k burning cells) measured
110 ms worst mid-session before the fire clock. Tried: the spent-fire heat release every 8th tick instead of every
tick: worse (99 ms worst), reverted. Baselines not re-accepted.

### Round 7b, coarse sims (2026-12-17, same machine; avg / worst ms)
barrage 14.8/20.0 · city-flood 12.7/19.7 · flood-call 18.0/28.6 · flood-lava 21.4/34.1 · flood-water 25.9/36.0 ·
junkyard 13.6/30.2 · lava-call 18.0/27.8 · meteors 11.5/17.5 · nuke 7.3/15.3 · rpg-house 15.6/26.0 ·
street-fire 16.0/26.9 · tall-hit 8.2/17.4 · village-inferno 14.0/37.1 · wreckage-walk 9.2/17.4.
Block fires: the inferno's fire+heat step 5.2 -> ~0.8 ms, hot cells 134k -> ~4.6k, fine burning cells 250k -> 0.

### Round 8, play-test 6 fixes (2026-12-17, same machine; avg / worst ms)
barrage 15.3/25.1 · city-flood 13.0/22.4 · flood-call 17.3/30.3 · flood-lava 23.5/30.1 · flood-water 19.5/30.7 ·
junkyard 13.7/33.0 · lava-call 17.8/25.6 · meteors 11.6/15.0 · nuke 7.2/12.5 · rpg-house 15.1/25.0 ·
street-fire 16.3/32.0 · tall-hit 8.2/21.0 · village-inferno 13.5/30.3 · wreckage-walk 9.1/19.8. Every row's worst
is under 33 ms. Main-thread streaming spikes after a nuke + barrage, flying through at 300 m/s (headless): near
`changed` 20 ms for 823 keys (list scans, now sets), cluster content 51 ms in one frame (now on the pool, 96 a frame),
far column rescan 28-40 ms (walked ~2000 cells per column through a crater; now jumps unedited chunks): worst 52.9 ->
20.2 ms. Flood-water step 7.6 -> 3.0 ms: in a crowd, calm spreading particles (< 1.5 m/s, not falling) join the
columns, 250 a tick at most. Play log HITCH lines now time one frame end to end (`outside` gap + step/sync/render) and
split sync (stream/ground/lod/mesh/vol/boxes/bodies); the old `dt` paired the previous frame's work with this split.

### Round 9, play-test 7 log (2026-12-17, same machine; avg / worst ms)
barrage 16.0/21.3 · flood-call 16.9/24.9 · flood-lava 22.6/31.8 · flood-water 20.9/30.1 · junkyard 14.4/32.2 ·
lava-call 17.4/26.7 · meteors 12.5/21.0 · nuke 7.4/13.0 · rpg-house 16.0/28.4 · street-fire 17.1/28.9 ·
tall-hit 8.7/21.4 · village-inferno 14.1/30.2 · city-flood 11.3/22.5 · wreckage-walk 9.8/24.1. Every row under 33 ms
worst (barrage flags against its stale 12.5/20.9 baseline; it was 15.3/25.1 in round 8). From the 14-minute play log
(6436 hitches): the water sheet rebuild was the top cost, 18-22 ms in ~4500 slow frames near water (~85 s in all); now
built on the pool. A nuke on an edited town: 1.9 s (store 0.5 s + per-cell cut 1.4 s over 7.8 M cells) -> headless
508 -> 223 ms (store chunks on the pool, ground height only inside a scar, each column's cut once on the pool,
re-mesh marked per page, fires/heat dropped in one pass). Kiln: fog occupancy re-stamped 120 tumbling pieces every
frame (24-46 ms), now 120k body cells a frame stalest first. Crater lake: 18 deep pages never slept (float noise on
25 m columns and a fixed 1e-5 m3 lake-face test), ~7-10 ms a step for good; now sleep. Level-0 water columns 0.5 ->
1 m. Settled pages are no longer made coarser when the player leaves (coming back set a still lake running).

## Round 11 (2026-12-17): big pieces on 25 cm blocks; stress rows re-baselined
Chimney repro (two heavy missiles into a 45 m chimney, ~2M-cell pieces): worst sim step 245 → ~50 ms (fracture
120 → 3, impact break 153 → ≤ 13, refresh 12 → ~4, break-off 80 → ~27, split ≤ 7 unless it truly splits ~20, fog
body stamps 23–91 → ~0, store write-through 32 → 15 ms). Big resting pieces stay shells (no bake + world re-mesh).
Stress rows now start with `ready` (frames until the window, ground, LOD and near meshes have loaded): they had been
timing the load's tail (~3.7 ms window + ~2.5 ms LOD a frame; lava flood 23.5 → 16.1 ms avg at the same scene).
Baselines (1280x720, RTX 4070, avg / worst ms): barrage 12.1/34.1, city-flood 6.6/11.7, flood-call 10.1/17.7,
flood-lava 16.1/20.5, flood-water 13.2/18.9, junkyard 7.0/9.9, lava-call 9.3/11.9, meteors 7.7/9.6, nuke 6.2/12.1,
rpg-house 11.5/24.1, street-fire 11.9/26.8, tall-hit 5.6/7.8, village-inferno 15.5/35.8, wreckage-walk 10.3/33.1.
Over 33 ms worst: barrage, village-inferno (one spike each).
Step 5 (meshes per group, fog stamps, scar re-mesh): rockets into chimney rubble: piece meshing 329 → 242 ms over
the run, after-hit 40-frame averages 26.0/22.6/22.1 → 23.5/20.9/17.6 ms; fog stamping 30 → 0–3 ms a frame. Stress:
wreckage-walk 10.1/18.9 (worst was 33.1), nuke 5.6/8.7 (was 12.1), the rest within noise. Still heavy after a hit:
render CPU ~10 ms and sim ~6 ms a frame with the debris and smoke (not piece meshing).

## Round 12 step 1 (2026-12-17): break-off and store write
Chimney break: detach 32.9 → 11.9 ms (sort 4, grid 2.4, clear 3, dirty < 2), store write-through 18.9 → 4.9 ms
(regenerating touched store chunks was 41–62 ms of pool work). Stress (avg / worst ms): barrage 10.4/14.7 (was
12.9/36.8), village-inferno 12.8/23.7 (was 15.9/32.8), flood-lava 13.3/19.3, rpg-house 10.0/27.6, street-fire
10.3/20.9, wreckage-walk 8.6/22.7–25.3 (one run 50.9: not repeated in three reruns), nuke 5.1/7.6. Memory at the
outskirts load: 2.8 GB with no edits; the renderer keeps 471 MB of near-chunk CPU mesh copies (round 12 step 2).

## Round 12 step 2 (2026-12-18): near meshes without CPU copies
Near CPU copies 471 → 46 MB (indices only); outskirts load 2.82 → 2.48 GB. Stress memory (MB): rpg-house 2952 → 2306,
street-fire 2994 → 2350, flood-water 2911 → 2280, village-inferno 3253 → 2558, barrage 1642 → 1550, nuke 1438 → 1402.
Frame times within noise (flood-water's one 47.5 ms spike in the suite did not repeat: 15.6–16.7 worst in reruns,
old exe 17.1–17.4).

## Round 12 step 3 (2026-12-18): 24-byte vertices
GPU meshes: near merged 471 → 278 MB, LOD 108 → 65 MB, ground 109 → 75 MB; outskirts load 2.49 → ~1.8 GB. Stress
memory (MB): rpg-house 2306 → 1791, street-fire 2350 → 1842, flood-water 2280 → 1764, village-inferno 2558 → 1989,
barrage 1550 → 1432, nuke 1402 → 1220. First try packed at upload on the frame thread: village-inferno worst frames
35–48 ms (old 27–38). Packing on the mesh workers, without `round` (a library call per channel): avg 12.9 ms vs 13.7–14.4,
worst 27–29 vs 26–31 (three runs each).

## Rubble-hit spikes (2026-12-18)
Chimney test (`outskirts; gpos 748 768; gaim 770 40 790; ready; grocket 5 769 33 788; bench 400; grocket …`), worst
frame per phase, three runs: before 47–81 / 23–34 / 41–51 / 31–65 ms; after 29–31 / 17–20 / 20–26 / 28–31 ms.
Causes: break-off crumbs making generated shade pages (41 ms for 2,600 crumbs), a 1.9M-cell chimney checked cell by
cell and broken off with crumbs in one tick, and its 369 groups meshed in one frame. `SMOKESTEEL_TDBG=1` now also
prints `DRAIN` (components broken off a tick and each phase's total) and `BODY MESH` (groups meshed a frame).
QA quick on this machine state: museum and outskirts-walk over baseline, but the previous build measured the same
side by side (museum 13.7–13.9 new vs 12.1–14.7 old; flood-call worst 11.0–11.4 new vs 19.2–19.9 old). Baselines not
re-accepted from that run.

## Heavy-missile smoke spike (2026-12-18)
After a few heavy missiles (`ROCKETS[5]`) the smoke volume (10 cm grid, re-made from every puff each frame on the
CPU: splat, sun march, upload) covered 0.5–1.9 M voxels: 5–12 ms a frame (play log: "record lights" up to 52 ms with
the GPU at 7–11 ms). Now at most `VOX_FRAME` = 250k voxels are made a frame; a bigger cloud is made in 32-voxel slabs
over a few frames (each slab splats its sun side too, so shading has no seams). Four-hit replay: frames over 2 ms in
the smoke update 440 → 0; QA smoke view worst 26 → 18 ms; the look is the same (shots side by side). Applies to every
smoke source (fires, gas, any blast), not one weapon.

Far hits (same day): a far piece in view now falls under the full rules instead of being dropped and baked at once,
which also took the 300 ms bake hitch seen after a 240 m chimney hit out of play (bake happens when it comes to rest).


## Draw-call merging (2026-12-18, batch 13 step 1; headless 1280×720, RTX 4070)
Measured first (headless `draws`: draws by kind, main/shadow/far shadow). A plain Outskirts street: ~1,000 main draws +
~1,700 far-cascade draws: ground tiles 392/0/1184, LOD clusters 395/0/395, near clusters 134/0/134, near glass 73.
- Far-cascade casters are now culled against that cascade's box (ground 1184 → 1095; it is ~1.6 km wide, so little).
- Ground tiles and far LOD clusters live in shared pools (`arena.rs`: 48 MB vertex + 24 MB index each, first-fit free
  list, a slot frees itself when its map entry goes). A stretch of pooled draws is sorted by pool and recorded as one
  `multi_draw_indexed_indirect` per pool (`MULTI_DRAW_INDIRECT` + `INDIRECT_FIRST_INSTANCE`; without them, plain draws
  with no buffer switches; `SMOKESTEEL_NO_MDI=1` forces that path). F3 shows "N draws in M calls".
- Result: ~2,700 draws → 355 calls; encode 1.9 → 1.2–1.4 ms; frame 7.4 → 6.7 ms avg; shot identical (4 px of 921k
  differ by ≤ 51/765). Pools: 3, 142 of 216 MB used.
- Left on their own on purpose: near clusters (merged by GPU copies already, 134), glass (sorted), people parts (one
  draw per part: instanced people come with the crowd layer, `[density]`).

## Skyscraper collapse (2026-12-18, batch 13 step 4; measured, not fixed)
The test plaza's 25-floor tower (`[buildings]`) is 46.6 M solid 5 cm cells. Carving its ground storey (headless
`edit box carve`, or tests/buildings.rs `a_tower_cut_at_its_base_comes_down`):
- support check: box ~380×1,600×420 cells, solved on the worker in 6.1 s (the collapse shows ~8 s after the cut);
- detach of the one 46.6 M-cell component on the main thread: 3.0 s (sort 0.46, clear 0.40, grid 0.30, fracture 0.27,
  cut parts 0.39 s) — one 3.4 s frame; the drain's 4 ms budget cannot split a single component;
- after: ~34 big pieces, bodies ~35 ms a frame, 32 fps average over the next 20 s.
Ideas to weigh: solve support on a coarse grid (1 m bricks, 8,000× fewer cells) and only refine near cuts; let a
component over N cells break into big blocks straight from the generator's prims instead of per cell; detach big
components in slices over frames (hide the tower's cells as the pieces appear).

## Architecture rounds 1-3 (2026-12-24)
Frame times and memory before and after: ENGINE-SPEC `[ends]` and `[drawbudget]`. From here the stop rule of
ARCHITECTURE-REVIEW.md holds: performance work only when the level itself misses its budget. Test programs run five at a
time at most: with nine, `a_crater_away_from_the_lake_*` measured 53 ms steps that are 6 ms alone.
