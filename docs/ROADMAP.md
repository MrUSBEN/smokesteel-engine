# Smokesteel roadmap

Each milestone ends with something runnable and a short note in HANDOFF. Status words: Idea, Planned, Built, Tested, Dropped.

## [M0] Project setup — Built
Workspace, core crate with tests, app crate written, docs, ignore rules, scrub hook, prototype copied.

## [M1] Window and voxel render — Tested (145 fps on RTX 4070; matches the prototype look, sun shadows added in M3)
- `cargo run -p smokesteel_app --release` opens a window, builds the test room, meshes it, fly camera.
- Done when: it compiles on Windows, the room matches the prototype's look (screenshot compare), 60 fps.

## [M2] Port the simulation — Tested (all six parts in `smokesteel_core`, 12 gameplay tests + 6 room tests pass)
Order (each with headless tests ported from the prototype):
1. Raycast (world grid) + melee carving + debris remesh of touched chunks.
2. Sheet deformation: `deformSheet`, `rasterSheet`, fatigue, sheetLoss.
3. Surface wear and chipping.
4. Heat, melting, glow.
5. Loose rigid bodies: creation from stability components, contacts, sleep, split.
6. Explosions and bullets.

## [M3] Native toy — Tested (feature parity; the user played it: "ported perfectly from web and feels good to play")
Feature parity with `prototype/vault-toy.html`: player controller (crouch, step-over), all 7 tools, grab and flick, loot and money,
HUD, water and smoke. Done when the prototype's test checklist all behaves the same.
Built: renderer (bodies, particles, heat glow, smoke/water sprites, PCF sun shadows, point lights, view models, beam, tracers,
grab tether), egui HUD/menus/shop/labels, cpal synth audio, winit input with mouse lock, headless `--shot` mode, hidden-window `--selftest`.
Beyond the prototype: volumetric smoke, position-based water with a screen-space water surface, water gun (tool 8).

## [M4] Feel — Planned
Juice tuning on top of the ported prototype feel, first editor tools (paint voxels, place sheets).
Built early: F3 perf overlay + console (`debug.rs`); voxel people (guard, civilian) with animation, wounds, bleeding, blood decals,
limb tearing and XPBD ragdolls; property-driven fluid kinds (honey, tar, ice cream) with a fluid lab of taps and draining basins. Perf items for M4–M6 are ordered in `docs/PERFORMANCE.md` `[plan]`.

Built early (2026-12-03): material surfaces (roughness, metal, glow, grain, veins, patterns) and 11 building materials; voxel GI
with bounce, skylight and eye adaptation; dynamic point/spot lights and a flashlight; hinged doors and lids with locks and keys;
items with icons, a 30-slot inventory and a swappable quick bar; the museum test room.

Built early (2026-12-03, sandbox round): sandbox tools — particle gun with a Q radial menu (9 emitters incl. glowing lava, molten
metal, radioactive goo, sand), object gun (balls, crates, vegetables), remover, light tool (point/spot/area/laser + fog box);
volumetric fog with light shafts; falling sand; torch/lance burn people; melted metal pours, cools and sets into collectable
mixed metal; bullets wear through masonry by rule; deterministic GI (no crawling splotches). F = flashlight.

Built early (2026-12-03, interaction round): one heat path for every source with material heat rules (ignite/fuel, melt into
a phase: fluid or another material); spreading fire in the world and in loose objects, put out by water; lava and molten metal
melt metal and set things alight; sand fuses to glass, glass melts and sets again, rock melts to lava under the lance; knocked-
out sand keeps its mass as grains; lasers visible in clean air; wound stages (limp, kneel and fight back, out, dead).

Next demo (planned): blacksmith — forge, anvil, quench, pour into moulds, built on the real-unit heat model (`[thermo]`).

## [M4b] Big world — Built (base for the first level reached 2026-12-24, v0.11.0; history: phases 1–5 built 2026-12-05: commands/replay, sparse store + terrain, Outskirts start with a streaming window and far terrain, carry-over on moves, mountains, sky, shifted GPU data; async moves with no stutter, far LOD for structures and edits, villages and landmarks, flight, aerial perspective, open-air smoke; phase 6: world-side rockets and far blasts, gravity outside the window, full-detail LOD ring, edits in the far terrain, dev run log; phase 7: smoothed natural ground and no window seams, far shadow cascade; phase 8 in progress: hybrid terrain — one world-space ground texture and one surface-nets ground mesh at every distance built; bodies collide with the stored world past the window; coarse fire layer built: fires left behind keep burning and spreading, smoke from afar)
City-scale levels are the target, so this comes before the first level. Sparse chunked storage, procedural terrain + strata
table, streaming detail rings, `.vox` prefabs, cascaded shadows, GI cascades, atmosphere + time of day, aerial-perspective/height fog,
region LOD for fire/heat first, basic editor tools (in-world face: fly, place, voxel/terrain brushes, undo) and a
MagicaVoxel `.vox` import test spot. Multiplayer-ready rules from here on (commands into `Game::step`, many players, fixed tick,
stable ids, one edit log, seeded randomness, gameplay vs cosmetic state — ENGINE-SPEC `[netplan]`). Level/prefab storage is decided later (per-project stage). Proven on the "Outskirts" sandbox (~2 × 2 km terrain, sparse varied buildings). ENGINE-SPEC `[bigworld]`, `[simlod]`.

Added 2026-12-12 (user): coarse background layer for every sim, not only fire (ENGINE-SPEC `[simlod]`); weather control tools and fog levels at world scale (`[weather]`); engine tech gaps (`[gaps]`). Procedural generators as editable bases are an idea for the editor stage (`[procgen]`).

Next batch (2026-12-18, user agreed): draw-call merging, data tables into project files, edit mode v1, building generator
v1 (house, 20–30 floor apartment tower, shop, bank), flamethrower + remote charges + jeep, vegetation, city blocks, NPC
routines (50 in a block) — ENGINE-SPEC `[batch13]`, `[density]`. Steps 1–4 built 2026-12-18.

2026-12-24: architecture rounds 1–3 built (everything ends, optional detail sims, memory and resolution budget:
`docs/ARCHITECTURE-REVIEW.md`). The user calls it a decent base. Repo public and v0.11.0 released as a tech demo.

## [M5] First level — Planned, next (round 4 of `docs/ARCHITECTURE-REVIEW.md`)
A city block on the M4b big-world base, van + shop, saves of progress, the first real heist.

## [MP] Co-op multiplayer — Idea (after the first single-player game)
Host-authoritative co-op for 2–8 players: transport, lobby/join, replication of edits and entity state, local cosmetic sims,
prediction for own player and vehicle, lag/desync testing. ENGINE-SPEC `[netplan]`.

## [M6] Scale and ship — Idea
Region LOD for every sim (fluids, people, structure — `[simlod]`), ray-marched far detail, save/load of destroyed worlds, Windows installer.
