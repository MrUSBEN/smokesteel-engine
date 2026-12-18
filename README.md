# Smokesteel

A custom Rust voxel sandbox engine and editor for fully destructible worlds, where metal dents, fatigues and tears,
heat melts, and loose pieces keep their shape. The heist game is built in it.

## Build and run
Requires Rust (stable, 1.80+).

```
cargo run -p smokesteel_app --release     # the game (Vault Toy test room)
cargo test -p smokesteel_core             # simulation tests
target/release/smokesteel --shot out.png --script "sandbox; tool 2; fire 1"   # headless screenshot, no window
target/release/smokesteel --shot out.png --script "outskirts; winfo"            # big-world sandbox (2 km terrain)
target/release/smokesteel --selftest      # 300 frames in a hidden window, writes selftest.log
```

Every run writes a developer log to `logs/` next to the exe (last 3 runs kept; `--nolog` turns it off).

Controls (same as the prototype): WASD move, Shift sprint, Space jump, hold C crouch, mouse aim, left click/hold use the tool,
right mouse grab and flick (left click throws), E grab loot, T tool shop, B build mode, flamethrower and remote charges (plant many, R sets them off in order) in the backpack (Tab); two jeeps park by the Outskirts start (E get in/out, WASD, Space handbrake); Outskirts has trees and bushes, residents who commute and stroll by the clock, and a day–night cycle (a day in 24 minutes, F4 Weather tab to stop or set it), 1–8 or wheel switch tool (8 = water gun), R rifle ammo,
hold V pour water, Esc pause. Clicking Start captures the mouse. Hold right mouse (or Q) on a tool with options for its radial
menu (RPG warheads up to the heavy missile, cutter heads, blade launcher: plasma slicer, disc, spear).
Debug: F3 performance overlay, ` or F1 console (`help` lists commands).

Build mode (big world): B (or F2) on/off, flies; the cursor aims, hold right mouse to look; 1–7 tools (brush, box,
ground, extrude, select, paste, building); left click applies, hold to paint or drag a box, Ctrl+left the opposite
(building: pick; the Gallery button places every building kind); Ctrl+Z/Y undo/redo, Ctrl+C/X/V, R turn,
M mirror, [ ] size. Project tables live in `projects/smokesteel/tables/` and reload when saved.

## Layout
- `crates/smokesteel_core`: the simulation (no dependencies, unit tested)
- `crates/smokesteel_app`: the desktop app (winit + wgpu + egui + cpal)
- `docs/`: engine spec, roadmap, performance notes and plan (`PERFORMANCE.md`)
- `prototype/vault-toy.html`: the browser prototype and reference for behaviour (open it in a browser)
- `tools/`: scrub check and git hooks

## QA
```
sh tools/qa.sh quick      # tests, build, scenarios, screenshots vs references, perf vs baselines
sh tools/qa.sh full       # + long random-input soak runs
sh tools/qa.sh accept     # store current screenshots/perf as the references (per machine, qa/local/)
```

## Git hook (once per clone)
```
git config core.hooksPath tools/hooks
```
The pre-commit hook runs `node tools/scrub-check.mjs` to keep personal paths and names out of commits.
