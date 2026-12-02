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
Built early: F3 perf overlay + console (`debug.rs`). Perf items for M4–M6 are ordered in `docs/PERFORMANCE.md` `[plan]`.

## [M5] First level — Planned
Sparse world storage, `.vox` import, a small city block, van + shop, saves of progress, the first real heist.

## [M6] Scale and ship — Idea
Ray-marched far detail, save/load of destroyed worlds, Windows installer.
