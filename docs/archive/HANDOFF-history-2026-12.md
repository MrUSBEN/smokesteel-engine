# Handoff history to 2026-12-05 (read-only archive)

Moved out of HANDOFF.md on 2026-12-12 to keep it under 100 lines. Search, don't load.

## [state-table] Full state table as of 2026-12-05
| Topic | Decision | Status |
|---|---|---|
| Engine | Custom Rust: winit 0.30 + wgpu 22 + glam + egui 0.29 + cpal 0.15 (own synth, no kira) | Locked |
| Voxel size | 5 cm, test room 480×80×512 dense (24×25.6 m; east strip x 16–24 m is the fluid lab, walkway z 16–19.3 m, demo wing z 19.3–25.5 m) | Locked |
| Modular stats | every sim/material driven by a property table (`FLUIDS`, `TISSUES`, `BONES`, `CLIPS`, `ROLES`, `STATIONS`, `MATERIALS`); new behaviour = new numbers | Locked |
| People | guard + civilian on the plaza: voxel parts, wave-channel clips, patrol/phone routes, threat reactions; bullets/slashes/crush/blasts open wounds, bleed from blood = health, limbs tear, XPBD ragdoll | Built, 4 tests + headless shots; waiting for the user's feel test |
| Fluid kinds | one PBF solver, `FLUIDS` rows: honey heaps then sags, tar flows flat, ice cream stacks (VolTex pink/blue); taps + delayed drains in the fluid lab | Built, tested (pile height/spread) + shots |
| Core crate | no dependencies, all rules unit-tested | Locked |
| Metal | sheets as height fields; weak tools only scratch; repeated hits fatigue → slow holes | Locked |
| Loose debris | persistent rigid bodies, never re-voxelised | Locked |
| smokesteel_core | full prototype sim: world, sheets, stability, tools, damage, heat, bodies, fluids, player, actions, `Game::step`, plus people (character, ragdoll, gore) — 28 tests pass; PBF water with boundary particles and film evaporation; smoke columns/plumes | Tested |
| smokesteel_app | the playable Vault Toy: renderer with shadows/lights/particles/sprites/view models, egui HUD+shop+labels, cpal audio, input | Played by the user ("ported perfectly, feels good"); volumetric smoke (half-res), screen-space water, water gun; ~170 fps at 1440p under load |
| Mesher | checked headless: 0.92 M tris, 0 bad windings, 0.1 s | Tested |
| Visual checks | headless `--shot` scripts and `--selftest` (hidden window); never open visible windows | Locked |
| Smoke behaviour | columns for fires, plume + ring vortex mushroom for blasts, dense dark soot | Built: headless shots; waiting for the user's feel test |
| Materials | 44 rows (+ frosted, opal, rolled glass: haze/wave surfaces; metals have scuff/brush finishes — steel plate mill scale, armor shot-blasted, vault brushed); was 38 rows (+ sand, mixed metal, basalt, rubber, vegetables, radioactive crust; `bounce`, `pass`, `collect`); `Pattern` + `Surface` (rough, metal, emit, grain, veins) per row, read by the shaders from a storage buffer | Built, shots |
| Lighting | voxel GI (20 cm probes, 6 bins + sun cache, bounce per update, baked at load, re-traced around edits, rolling refresh), eye adaptation, up to 64 dynamic point/spot lights, flashlight F; deterministic coverage tracing + change-aware hysteresis (no crawling noise) | Built: shots; ~0.4 ms GPU |
| Interaction | items (`ITEMS`), 10-slot quick bar + 20-slot bag, Tab drag-and-drop, icons from item models; E picks up / works hinges / loots; hinged doors and lids, locks + keys | Built, tested |
| Museum | dark skylit hall east of the plaza: door, guard room behind steel bars (torch), key on the desk, locked chest with lamps and gold; three windows in the south wall (frosted, opal, rolled glass) | Built, tested; waiting for the user's play test |
| Sandbox | radial menu on right mouse hold (or Q) for tools with options, right mouse grabs otherwise; particle gun (9 emitters), object gun, remover, light tool (point/spot/area/laser + fog box); yard with sand, veg crate, fog shed | Built, 35 core tests; headless shots; waiting for the user's play test |
| Fog | fog boxes with in-scatter grid + per-light voxel DDA visibility → light shafts; ~2.5 ms GPU when filling the screen | Built, shots |
| Heat rules | real units (`thermal.rs`): heat content with latent heat, °C melt/ignite, `Therm` rows (cap, cond, latent, emis) on materials and fluids, conduction + convection + radiation, world temperature `Game::ambient` (Settings → World); one `heat_world`/`heat_body` path for every source; exchange runs at game pace (`THERM_SPEED` 30, stability-limited); tool `heats` class mask (torch: metal/glass/sand) | Built, tested (ENGINE-SPEC `[thermo]`) |
| Wounds | `vitals` per role: limp → on the knees but fighting/pleading → out → dead; arm loss keeps them up, leg loss puts them on their knees | Built, tested, shots |
| Melt / burn | melted metal → molten particles → mixed metal (collectable); torch/lance char and burn people by tissue table | Built, tested |
| Image | scene in HDR (`Rgba16Float`) → `post.rs`: view metering (log average + share of the view above 1.3, so looking out of a dark room darkens), 5-mip bloom, soft shoulder tone map, vignette, brightness | Built: shots |
| Reflections | `reflect_trace` in voxel.wgsl: 5 cm DDA over the fog occupancy texture, then the 20 cm GI grid, then sky; roughness blends sharp ↔ probe; glass gets Fresnel + sun glint; metals' roughness lowered | Built: shots; ~0.4 ms GPU at 1440p |
| Settings | pause menu → Settings: preset Low/Medium/High/Ultra + shadows, shadow size, GI, reflections, fog, smoke res, vsync, bloom, eye adaptation, view metering, vignette, brightness, FOV, master/effects/tools volume, mouse, world temperature; saved to `settings.txt` next to the exe (`settings.rs`) | Built: headless shot of the card |
| Cast solids | anything a process forms (freeze rows, `Phase::Solid` melts) is tracked in `game.cast`; a connected cast of 4–30000 cells that has cured 1.5 s with no setting fluid touching leaves the world as one loose body (metal lump, basalt slab, glass nugget) — `cast.rs` | Built, tested, shots |
| Char | fire chars what it touches (neighbours of burning cells, `SCORCH_LAYER` on burnout, browning before ignition), only that layer; flammables go brown → cracked black, others get soot | Built, tested |
| Lamp shadows | loose bodies are stamped into the occupancy (lamp in a safe/crate stays inside); every dynamic light gets a 64³ visibility grid over its reach, traced on the GPU through the 5 cm occupancy (`lshadow.rs`/`.wgsl`); surfaces and smoke sample it one grid cell off the surface, so lamps never light through walls; cached per light, ≤4 traces a frame (1 refresh), setting "Lamp shadows" | Built: shots, ~0.2 ms in the museum |
| Fracture | material `frag` (cells): a piece that breaks off is cut into ≤16 irregular chunks (jittered Voronoi, crumbs merged), so walls crumble instead of dropping as panels; metal/wood stay whole | Built, tested |
| Cold | same heat model: nitrogen at −196 °C boils off as it draws heat, water freezes once its latent heat is out (minutes, ~2.5 N₂ per water); ice thaws above 0 °C; a cast only takes bodies embedded in it (≥ 60 % of faces), so an ice block lifts out of its crate | Built, tested |
| Slag | masonry melts to molten slag (fluid row) which sets into porous dark slag (`Pores` pattern), liftable like any cast | Built, tested |
| Fluids vs bodies | fluids collide with loose bodies (body cells rasterised into `world.fmask` each frame near fluid) — crates hold water | Built, tested |
| Debug | F3 perf overlay (CPU per system, GPU per pass, worst frame), ` / F1 console | Built; used by the user |
| Performance | taken seriously from now on: every system timed in F3, plan in docs/PERFORMANCE.md | Locked |
| Round 9 systems | debug layer, reactions, gas grid + moisture, acid, radiation, electricity, physical flames, bare hands/throw/impacts, gas gun (wind), soft bodies, contact/radiant heat + `hold_t`, mining, put-down, centre hold + R tilt pouring, fluid carry — ENGINE-SPEC `[systems9]` | Built, tested |
| Demo wing | four rooms past a 3 m walkway: electricity, gases, soft things, blacksmith (mine → smelt → pour → cast); radiation room removed; heat view on by itself there (F5 off) | Built, tested; the pour into the knife mould is flaky (test ignored) |
| People contact | fluids collide with and push people, scald/corrode/douse them; thrown pieces and wind shove or knock them down (`contact.rs`) | Built, tested |
| Carrying | `carry.rs`: what sits in an upright moving body's cup rides with it (pose + velocity, no state); tipped > 40° it pours; first version for crates now, truck beds later | Built, tested (hard yank keeps 23/30 water, all veg) |
| Round 11 | black goo (acid residue), gas tint colour code + tinted smoke volume, blue electricity + sparks, lamps with filaments, melt sets at once, particle gun Jet/Pour/Lay (R), acid fume shimmer, rock/ore/mould looks — ENGINE-SPEC `[round11]` | Built, tested, shots |
| Big worlds | region LOD plan: Active / Coarse (1 m cells) / Dormant regions, down/up converters, fast-forward on wake, plausible-not-exact, budget scheduler; needs sparse chunked world first — ENGINE-SPEC `[simlod]` | Draft (discussed with the user 2026-12-05) |
| City-scale worlds | user wants whole-city maps with dynamic lighting; plan in ENGINE-SPEC `[bigworld]` (sparse chunks, procedural terrain, rings, cascades, atmosphere fog) + "Outskirts" 2×2 km test sandbox; ROADMAP `[M4b]` | In progress: phases 1–5 built — start menu "Outskirts (big world)": async window moves (worker prepares, ~2 ms swap; walking 0 frames over 16.7 ms), far heightfield to 2.2 km, far LOD for buildings/edits/parked things, 99 houses in 9 villages + masts/silos/chimneys/hall, fly mode (N, wheel speed), aerial-perspective haze, smoke rises into open air; phase 6: RPG rockets fly and blow holes anywhere (far blasts edit the store), puff smoke at any distance, gravity outside the window, 5 cm LOD ring to 40 m, edits in the far terrain, dev run log; waiting for the user's test |
| Game needs | vehicles, NPC crowds/traffic, weather all wanted; low-end first (proposed min GTX 1060 / Steam Deck); Claude makes test `.vox` models; multiplayer-ready now, host-authoritative co-op later (ENGINE-SPEC `[netplan]`, ROADMAP `[MP]`) | Locked |
| Making games | ENGINE-SPEC `[editor]`: projects own their data; one editor with a Gmod-style in-world face + docked workbench; logic as When/If/Do blocks, Claude-written scripts and Rust modules (user does not code). Earlier direction: level files + `.vox` import, chunked world, in-exe editor mode with play-from-here, data-driven triggers/objectives, game shell, first heist drives the tools; user has several game ideas, still discussing scope | Discussing |
| Git | repo started 2026-12-02 with one commit marking the project start; HANDOFF.md, personal/, dist/, target/ ignored | Built |

## [checks] User test checklists, rounds 0 to 9 of M4b (newest first)
000000000000000000000. User tests round 9 (`dist/smokesteel.exe` → "Outskirts (big world)"): throw a rubber ball or
   wood block hard in any direction, also on a mountain: it flies past the old box edge with no wall and rests on the
   real ground; fly down through the ground and back: things lying around stay put, none lost. Set a wooden house alight
   (wood floors burn; the brown house near (826, 1014) has wooden walls), walk 30+ m away: a smoke column keeps rising,
   flames and gaps grow; come back while it burns: it is still alight with the full fire; come back later: charred gaps.
   Known: hot (not burning) cells, gas and smoke grids are still dropped when they leave; the coarse fire has no
   structural collapse offline (a burnt-through house falls when the window reaches it).
00000000000000000000. User tests round 8 (`dist/smokesteel.exe` → "Outskirts (big world)"): ground is one smooth
   surface at every distance: no box outline, no blue gap lines, no detail bands on mountains or roads; dig or blast a
   crater, walk/fly away and it stays visible. Next: the coarse fire/smoke/gas layer (`[simlod]`) so reactions keep
   going outside the box.
0000000000000000000. User tests round 7 (`dist/smokesteel.exe` → "Outskirts (big world)"): walk up a mountain: no 5 cm
   terraces or dotted lines on rock and soil, no flat box edge where the slope leaves the 4 m window, far mountains now
   take shadows (shading matches near ground); wheel up = faster flight; jumping off a peak falls at full speed and
   lands. Not reproduced headless: brief black rectangles when flying fast — if seen, note time and send the run log.
000000000000000000. User tests round 6 (`dist/smokesteel.exe` → "Outskirts (big world)"): RPG is in the backpack (Tab,
   drag to the quick bar): fire at a house 30–150 m away (outside the voxel window) → a hole appears in the house after
   a second or two, dark cloud rises, boom arrives late; the trail hangs as a thin line ~2.5 s, then spreads and is gone;
   a crate placed in the air falls; silos/chimneys/houses keep full detail above the 4 m band out to 40 m; craters show
   from far away; mountains no longer change shape while flying; no crash after long flights (GI shift fix). Every run
   writes `dist/logs/run-*.log` (last 3) — send it with any crash or hitch. Known: ground/roads near the window still
   jagged (1 m heightfield; next), a blasted far house has no collapse yet, far blasts cost ~7 ms on impact, flight
   ~75–80 fps.
00000000000000000. User walks and flies the Outskirts (`dist/smokesteel.exe` → "Outskirts (big world)"): no stutter on
   chunk changes; N to fly, mouse wheel for speed (Shift ×4, Space/C up/down); villages, masts, silos, chimneys and the
   factory hall visible from far away (LOD), voxels take over up close; blue layered haze toward the mountains instead
   of fog; blast smoke rises past 4 m and thins out with no flat top; C4 holes show soil at any depth. Known: digging
   at the window's side edge can show the window wall; flying faster than the window streams has no collisions (the
   far terrain covers); flight ~80 fps (CPU render side); buildings taller than the 4 m window show LOD above it;
   far LOD shows additions only (craters far away look intact); slopes show faint terrace bands up close.
0000000000000000. User re-walks the Outskirts (`dist/smokesteel.exe` → "Outskirts (big world)"): mountains to the
   north/east in blue haze, sun + clouds, slopes lit smoothly (no dark terrace lines), crates/water/people left
   behind are there on return, move hitch ~100 ms (was ~350). Known: still a short hitch every ~5 m; next is
   streaming the slab ahead on a worker (ENGINE-SPEC `[bigworld]` phase 4 "Next").
00000000000000. M4b next round: stream the next slab ahead on a worker (a move only swaps data), smaller moves, taller
   window, fixed tick with interpolation, Outskirts buildings/.vox, time of day, editor tools, far-fire region LOD.
0000000000000. User checks the multi-fire lag fix (`dist/smokesteel.exe`): several charges + fires should hold far
   better framerate; if it still drops, an F3 shot shows which row (heat / smoke bucket / smoke volume / record / GPU).
000000000000. User checks round 13 (`dist/smokesteel.exe`): no glowing drops left in set glass/slag; nitrogen laid on
   an ice crust keeps thickening it (slowly: water's freezing heat is ~1.7× what boiling nitrogen takes, and it has
   to cross the crust); breaching charge sticks to a person and rides along.
00000000000. User checks round 12 (`dist/smokesteel.exe`): Lay (particle gun, R to cycle) heaps at the ring and
   follows the aim slowly; acid shimmer is faint and low, fizz no longer climbs walls; soft things settle after a
   knock; grab a crucible: it is held upright, hold R and move the mouse to tip it any way, tap R to stand it up,
   wheel to bring it nearer; the breaching-charge-on-snow crash did not reproduce (5 variants, release and debug) —
   if it happens again, send `dist/crash.log`. Known: nitrogen does cool water in snow (test), but the snow's own
   meltwater sits at 0 °C and freezing needs ~2.5 nitrogen per water drop; the white puffs are boil-off fog and the
   cyan haze is nitrogen gas pooling on the floor (both expected).
0000000000. User checks round 11 (`dist/smokesteel.exe`): no blue dots in fluids; nitrogen/acid clouds thin out on
   time; acid on a veg crate → black goo, less mass; electricity room: mains lamp glows, battery lamp stays dark, live
   wires pulse blue, arc gap cracks with bolts and sparks; gas tints lime/magenta/orange/cyan; rock shows copper-orange
   ore; mould is light grey; no click at start; ropes/cloth never tear or pass their pins; particle gun R → Pour / Lay
   (lay nitrogen on water: water stays in); drag a crate of veg and water hard (contents ride along); acid pools shimmer;
   molten metal/lava sets as one piece. Known limits: carrying is per frame, so a crate flung or tipped spills (by
   design); fume shimmer is screen-space (shows through walls in front of a pool); copper ore's green vein reads only up close.
000000000. User checks round 10 (`dist/smokesteel.exe`): no black patches anywhere (shader world size was stale); water and
   acid look like clear liquid again; nitrogen haze fades; gas gun spray starts at the nozzle, wind stronger (90 m/s);
   cloth flutters instead of whipping, a grab never tears rope or cloth (it slips); punch knocks boxes and bruises/staggers
   people; grab = right mouse (let go sets down), throw = hold left while holding, release; crucible survives drops;
   hose/acid/hot fluid/thrown blocks/wind act on people; walk south from the plaza: wide walkway, 2.4 m doorways, heat
   view on in the demo area (F5 turns it off). Known limits: knocked-down people still never get up; people standing in a
   pool don't float; the knife casting is still flaky.
00000000. User checks round 9 (`dist/smokesteel.exe`, Sandbox, walk south through the doors at z ~16 m): flames must touch
   to work and reach out; H holsters (punch, grab, hold right mouse and release to throw — glass shatters, soft metal dents);
   gas gun wind pushes the flag/curtain/light objects; ropes, chain, cable+crate, cloth, balls, jellies; CO₂ tank, H₂ bell
   (bring a flame); radiation room dose shadows behind wood/concrete/lead; electricity room. Blacksmith: take the pickaxe
   from the bench, mine the rock (ore pieces, E collects), put the crucible in the forge pit, hold ore and left click to drop
   it in, wait ~30 s, grab the crucible bare-handed, carry it over the mould and hold R to tip. Known limits: the pour
   spreads drops over the funnel and often sets in small spatters instead of one knife casting
   (`blacksmith_mines_smelts_and_casts` is `#[ignore]` until tuned: melt amount vs knife size, funnel treads, pour height).
0000000. User checks round 8 (`dist/smokesteel.exe`): molten metal / slag / lava set within ~10–20 s and fade from glowing to
   dark within a minute; nitrogen boils off (steam) within ~20 s and freezes what it soaks; torch on concrete only gives the
   "can't cut" hint (lance still melts it); torch-cut bars blow the melt out and come free; bomb in the sand pile throws sand
   and leaves a crater even after lots of pouring. Sand "stiffness" was the same cause as the weak blasts (pool full of
   never-setting fluid); if sand still feels stiff with an empty pool, it is something else — report it.
000000. User checks round 7 (`dist/smokesteel.exe`): pour water in a crate, nitrogen over it for ~30 s → the ice block lifts out
   and the crate stays; lamps inside the armored safe or a crate stay inside; museum south-wall windows (frosted blurs, opal
   glows milky, rolled bends what is behind); Settings → World temperature (below 0 water freezes slowly, ice melts above);
   lance thick metal — the kerf stays liquid long enough to separate pieces, molten pours take minutes to set; right mouse hold
   opens the radial; steel plate / armor / vault look different (metal lab panels). Known limits: glass behind glass and water
   behind frosted glass see only the opaque scene; heat exchange of particles is sampled (bodies only when > 30 K off ambient);
   no buoyancy yet; blacksmith demo (anvil, mould, forging) is next.
00000. User checks round 6 (`dist/smokesteel.exe`): lamps behind walls stay behind walls (museum, shed); spots are dimmer; smoke near
   lava/lamps stays a shaded cloud; blow the sand heap (no 1 s hitch); bomb brick/concrete walls (they crumble into chunks); particle
   gun options Molten slag / Liquid nitrogen / Snow: water + ball in a crate, pour nitrogen → one ice block; lance on concrete → slag.
   Known limits: lamp grids are 64³ over a light's reach (soft shadow edges, a big spot's cells ~25 cm); bodies don't block lamp light
   (only world voxels do); water doesn't push bodies (no buoyancy); no ambient temperature (ice only melts from heat sources).
0000. User checks round 5 (`dist/smokesteel.exe`): Esc → Settings (try presets, bloom off, volumes); look out of the shed door
   (view metering dims it); museum marble/gold and metal panels now reflect; two placed spots in the fog shed stay readable; burn
   the veg crate (char layer stays); pour lava/molten metal (a slab you can lift once it cures); shoot a guard's limb at the joint
   (it drops). Known limits: reflections miss things outside the 20 cm grid/fog texture (they fall back to sky); no screen-space
   reflections yet; the debug `burn` command heats world cells only (not bodies).
000. User plays the interaction round: torch the veg crate or the shed slats (fire spreads, smoke, water from the particle gun
   douses it), pour lava/molten metal onto sheet metal, wood and sand (melts, ignites, fuses to glass), blast the sand pile (it
   flies and settles), wound the guard (limps, then kneels and aims). Known limits: fire step is on the main thread (~3 ms with a
   few hundred burning voxels); hinged doors (HCell) don't carry fire; knocked-down people never get back up; downed guard
   aims but does not shoot yet (no NPC weapons).
00. User plays the sandbox round (`dist/smokesteel.exe`, Sandbox): fog shed north-east of the plaza (doorway ~x 16.6 m, z 2.5 m) —
   watch the spot cone, slat shafts, sun bars and green laser; hold Q on tools 8–11 for options; R cycles light colour; place lights
   in the fog. Keys changed: F flashlight, right mouse grab only, Q radial. Known limits: fog grid is 7 cm (soft shaft edges),
   no fog culling yet (~2.5 ms GPU), lights still cast no shadows on surfaces (only in fog), sand is a cellular rule (no momentum).
0. User plays the museum (east of the plaza, ~x 20 m, z 8 m door): open the door (E), walk the dark hall, L flashlight, cut the guard-room bars with the torch (sweep low and high, cut the cross bar ends, pull the panel with right mouse), take the key (it goes to the quick bar), open the chest, take the gold; Tab inventory drag and drop. Known limits: GI is 20 cm coarse (thin walls can leak a little light; slight blotchiness on flat walls); dynamic lights cast no shadows; lamps light only through GI (no sharp highlights on the gold); the hall view still pays for the fluid lab's passes when it is in the frustum behind walls.
1. User checks the new people (plaza behind the metal lab: shoot, slash, blast them) and the fluid lab (walk east past x 16 m). Known limits: viscous piles still show soft lumps/terraces up close (the depth blur keeps 5 cm steps as edges); ice cream colour is per particle, blurred; people have no navigation/obstacle avoidance and the guard does not shoot back yet.
1. User plays `dist/smokesteel.exe` and checks F3 while turning fast near labels and in dense smoke (the perf round fixes); feel feedback on smoke columns/mushroom and water evaporation.
2. Next perf items in docs/PERFORMANCE.md `[plan]`: fixed-rate sim tick, smoke splat + instance building off the main thread, merged chunk draws.
3. Known limits: smoke grid is 10 cm (noise adds detail); smoke above the 4 m walls leaves the volume; thin floor films read as glints; water inside glass refracts the glass too. Known gaps vs the prototype: no backdrop blur behind menus; exhibit labels are screen-space (hidden when their centre is occluded, not per pixel); no pointer-lock fallback arrow-look mode.
4. Claude commits at the end of each round (never pushes unless told).
5. M4: juice tuning, first editor tools.

## [log] Log entries before the last three (newest first)
- 2026-12-05 — M4b phase 8 step 4 (round 9): bodies collide with the store outside the window (`bodies::solid_at`), stay live until settled or 24 m out (`park_strays`); `coarse.rs` coarse fire layer (1 m cells, 0.5 s tick, spreads, burns store voxels, up-converts when the window returns); smoke/flames/lights over coarse fires. Headless `ignite`. 19 bigworld tests.
- 2026-12-12 — Phase A step 0: QA system (`tools/qa.sh`, `--qa`, `expect`/`soak`, 5 scenarios, 9 views, 5 perf scenes, 3 soaks); full run green.
- 2026-12-12 — Brainstorm noted (no code): content creation `[editor]`, `[procgen]`, `[weather]`, `[gaps]`, every-sim coarse layer `[simlod]`, perf plan status.
- 2026-12-12 — Project structure tidied (project-setup): handoff cut to ≤100 lines with a code map, old state/checks/log moved to docs/archive, headless command list moved to ENGINE-SPEC `[testing]`, CLAUDE.md pointer added.
- 2026-12-05 — M4b phase 8 step 2: `ground.rs` quadtree of surface-nets tiles (`nets.rs`) draws all natural ground from one field; no box edge, no gap lines, craters visible from afar.
- 2026-12-05 — M4b phase 8 step 1 (round 8): hybrid terrain plan agreed (ENGINE-SPEC `[bigworld]` phase 8); one
  world-space ground texture (`ground_albedo`) for voxel, LOD and far ground; Globals `origin`. Next: smooth ring mesher
  for all natural ground, then the coarse fire/smoke layer.
- 2026-12-05 — M4b phase 7 (round 7 feedback): surface-nets style smoothing of natural ground (`mesh_grid_soft`,
  window + 5 cm LOD ring; rock now smooth), no cut faces at the window sides/top, far terrain overlaps the top 40 cm
  with matched ambient, far shadow cascade (2048² over 1.6 km), wheel direction, terminal-speed falls
  (`store_floor`). 14 bigworld tests.
- 2026-12-05 — M4b phase 6 (round 6 feedback): GI shift crash fixed (hot boxes intersected on shift; zeroed bands;
  fresh probes → hemisphere, no black flicker); far rings on global grid lines (no mountain morphing); far terrain
  shows edits (`column_tops`); parked things fall (`sim_parked`) and the window floor is real (`World::get(y<0)`);
  `rocket.rs`: RPG (tool 13), global-space rockets with store DDA hits, `far_carve` via `Store::edit_box`, puff sprites
  (trail holds then disperses, blast cloud, dust, back-blast), far blast fx with delayed boom; LOD level 0 = full 5 cm
  voxels to 40 m; `devlog.rs` run logs (last 3, `--nolog`). Headless: `gaim`, `structs`, `rockets`. 13 bigworld tests.
- 2026-12-05 — M4b phase 5 (round 5 feedback): async window moves (slabs + floor on a worker, layer copies spread over
  frames, support on a worker, ~2 ms swap; walking 0 frames over 16.7 ms, was ~180 ms), GPU texture shifts, budgeted
  nearest-first meshing, far terrain hidden per pixel where chunks are ready; floor under the window (holes show soil,
  window follows down); `structures.rs` villages + landmarks in the terrain function; `lod.rs` far LOD on a worker;
  parked things drawn; fly mode; Rayleigh/Mie aerial perspective; 16 m smoke volume with soft fades. 106 core tests pass; selftest ok.
- 2026-12-05 — M4b phase 4 (user feedback round): things leaving the window are parked and come back (bodies, items,
  lamps, people, water); smooth-lit natural ground (`Material::smooth`, gradient normals, AO ignores smooth cells);
  mountain ranges + rock/snow lines; sky pass (sun, glow, clouds) and exponential height fog; renderer shifts chunk
  meshes (per-chunk offsets), GI summaries and occupancy instead of reloading; parallel support seeding, fog upload,
  far build, GI summary. Move hitch ~350 → ~100 ms worst frame; shifted render = fresh load.
- 2026-12-05 — M4b phase 3: Outskirts start (`outskirts.rs`), window follows the player (in-place shift of the dense
  arrays, new slabs generated in parallel, support rechecked around them, heat/fire maps re-keyed, `Game::shift`),
  far heightfield mesh to 2.2 km (`far.rs`) with skirts, per-level view range/fog, GI hemi blend outside the window,
  spread GI bake on moves, F3 window row, headless `outskirts`/`gpos`/`winfo`/`winhold`. Fixed: terrain had no
  support (no bedrock in the window) so the first edit dropped it; edits shaded with window coords. Move hitch
  1.1 s → ~350 ms. 102 core tests pass.
- 2026-12-05 — M4b started. Phase 1: input as `Cmd` via `Game::apply`, recording/replay + `state_hash`, world edit log,
  deterministic support pacing (tests/determinism.rs). Phase 2 core: `store.rs` sparse 32³ chunks as the backing for the
  dense active window, `terrain.rs` (TerrainDesc + STRATA, Outskirts 2 km), materials soil/grass/clay/gravel/asphalt
  (tests/bigworld.rs). 99 core tests pass; selftest ok; exe in dist/. Nothing visible changed in the game yet.
- 2026-12-05 — City-scale worlds noted: ENGINE-SPEC `[bigworld]` + Outskirts test map spec, ROADMAP `[M4b]` Big world before M5.
- 2026-12-05 — Discussion: how to make games on Smokesteel (editor in the exe + level files + data-driven logic) and
  far-away simulation (region LOD, written to ENGINE-SPEC `[simlod]`). No code changes.
- 2026-12-04 — Many fires + blasts lag: fireball heated whole wall depth (43k hot cells → 27k: surface only), fast
  cell hasher, contact pass on its own frame, gas tick parallel (worst ~9 → <1 ms), smoke volume per-cluster + row
  parallel + 2-voxel sun steps (7.9 → 2.1 ms). 5-blast + 3-fire bench at 2560x1369: avg frame 25.7 → 19.1 ms.
  `diag_blasts_cost` (ignored test) profiles the sim side. Left: GPU gi/opaque at the user's view (~11 ms).
- 2026-12-04 — Fire lag + lime floor haze: CO2 haze only past 15 % and in cool air; heat/fire/gas ticks staggered,
  world conduction parallel, contact heat binned, support checks spaced by cost. Shop-room fire bench: spikes 46 → 21
  per 5 s, 1% low 26 → 31 fps; average frame unchanged (~18 ms headless) — smoke volume (~2–3 ms CPU) and fire
  rendering are the remaining steady cost. `diag_fire_cost` (ignored test) profiles it.
- 2026-12-04 — Crash fix: a thrown body that shattered on impact left stale body indices (bodies.rs impact_damage and
  the contact loops); now found again by id. Test thrown_ice_shatters_without_crashing reproduced it.
- 2026-12-04 — Round 13: "re-melting" drops were drops squeezed into one-cell pockets that never counted as resting
  (REST_GAP); nitrogen crust stall fixed (FRONT ×8, no stirring within 4 K of setting); charges stick to people.
- 2026-12-04 — Round 12 (user's 7 notes + snow crash): Lay anchored with a ring marker (no climbing/trailing),
  softer acid shimmer and fizz capped at ~5/s, soft rest damping + sheet tether fix (flag swung for ever), held
  pieces upright / R+mouse turn / tap R / fine wheel, crash.log + release line tables. Snow crash not reproduced.
  New tests: charge on snow, nitrogen in a snow bowl, soft things settle, held piece turns, laying stays put.
  86 core tests pass (1 ignored); selftest ok; exe in dist/.
- 2026-12-04 — Round 11 (user's 10 notes + carrying, blue electricity, acid fumes, re-melt): heat-view dots off fluids
  near ambient; gas `settle_below` + rolling refresh, meaningful gas tints in a new smoke tint texture; acid → black goo
  (`keep`), acid eats loose bodies; electric room rebuilt as lamps (filament) + arc gap, blue live wires, arc bolts and
  sparks; rock/copper ore/light grey mould; startup click muted; soft grips clamped to pin reach + sheet tethers;
  particle gun Jet/Pour/Lay; `carry.rs`; melt caps (no re-melt); acid fume shimmer in the tone pass. Material ids 54/55
  were swapped against their rows (the lamp had no filament) — now guarded by a test. 82 core tests pass (1 ignored);
  selftest ok; exe in dist/.
- 2026-12-04 — Docs and learnings logged for a fresh chat (ENGINE-SPEC `[lessons]`, memory). Start a new chat from
  this file: state table, then Next steps item 000000000 (round 10 check). Open ideas: people get back up after a
  knock-down, buoyancy for people and bodies, a reliable knife casting.
- 2026-12-04 — Round 10 (user's 11 notes): black patches and dark water were shaders still sized for the 16 m world
  (GI/fog/occupancy strides) — fixed and guarded; Geiger off, radiation room removed, wing moved 3 m south (world 25.6 m)
  with wide doorways; nitrogen settles out; gas gun from its nozzle, 90 m/s wind; cloth drag/tear tuned, grip slips;
  punch units bug (8× weak) + reach 1.7 m; right-release drops, left-hold throws; tough crucible; `contact.rs` (people vs
  fluids, thrown pieces, wind); faster acid; demo-area heat view with clearer legend. 75 core tests pass (1 ignored);
  bench 118 fps in the blacksmith room with the heat view on; exe in dist/.
- 2026-12-04 — Round 9 (user's six ideas): physical flames with reach, demo wing (5 rooms, world 22.4 m deep), soft bodies,
  bare hands + throw + impact rules, gas gun with wind and tinted gases, blacksmith demo (pickaxe mining into pieces, copper
  ore, forge with fed heat, contact/radiant body heat, crucible held by its centre and tipped with R, fluid carried by moving
  bodies, warm funnel mould). Fixed unsupported cells in the demo wing (rock mound columns, full-height door openings, wired
  glass bell). 72 core tests pass, 1 ignored (knife casting is flaky); bench ~104 fps in the blacksmith room; exe in dist/.
- 2026-12-04 — Round 8 (user report: metal never cools, torch melts concrete in one burst, nitrogen never boils, blasts no
  longer crater sand). Cause: round 7 put heat sources at game pace but sinks at real time (molten metal ~10 min, nitrogen
  ~8 min), so fluid piled up and filled the pool, and knocked-loose sand needed free slots. Fixes: `THERM_SPEED` 30 with
  `limit_g`/`air_loss_dt`, fluid contact through a 5 mm skin, tool `heats` mask (torch off masonry), beam jet blows melt out
  of the kerf + `SET_AGE`, pours (gun, taps) stop 2000 slots early so grains always fit. 3 new tests; 50 core tests pass; exe in dist/.
- 2026-12-04 — Round 7: committed round 6 (3715f93). Real-unit heat (`thermal.rs`: latent heat, conduction, convection, radiation, °C rows, world temperature setting) — metal stays molten for minutes, lava no longer melts steel; ice block lifts out of its crate (embed rule); every opaque material and every loose body blocks lamp light (DDA step fix + body occupancy stamps); frosted/opal/rolled glass windows in the museum; radial menu on right mouse hold; metal finishes (scuff/brush), distinct steel/armor/vault. Hot fluids ignite flammables by contact-face temperature. Tests rewritten to physical timescales; 47 core tests pass, exe in dist/.
- 2026-12-03 — Round 6: committed round 5 (60d6a2c). Lamp shadow grids (no light through walls, smoke too), spot 5→3 / area 2→1.5, smoke light knee; sand blast hitch fixed (GI edit boxes merged + 14 k probe budget sliced by z, stability boxes per edit cluster, settling grains skip the support check, lamp grids matched without direction for point lights); fracture by material `frag`; slag; cold (nitrogen, ice, snow) with frozen-in bodies; fluids collide with bodies; casts exempt from the support rule while forming. 47 core tests pass, exe in dist/. GPU timings this round were taken while another program held the GPU at ~98 %.
- 2026-12-03 — Round 5: limbs shot loose at the joint now drop (parent-side slab check); GI flicker in dark rooms fixed (no accelerated blend on rolling refresh, higher noise floor); shadow ortho fitted (warehouse corner leak); HDR + post (view metering, bloom, shoulder tone map); fog light knee (stacked spots no longer white out); fire chars only what it touched; cast solids come loose as bodies (min 4 cells); voxel reflections for metal/glass/polished floors; settings card with presets and volumes saved to settings.txt. 44 core tests pass, exe in dist/.
- 2026-12-03 — Interaction round: unified heat rules (`heat_world`/`heat_body`; material `ignite`, `fuel`, `phase`, `loose`), fire system (`fire.rs`: spread by direction, air, char, burnout, douse, blast ignition, fire lights), hot fluids melt metal and ignite bodies, molten glass fluid, sand → glass, rock → lava, grains keep mass, heat/fire carried into broken-off pieces, lasers in clean air (+ a red yard laser), wound stages with LIMP/KNEEL/CRAWL/KNEEL_AIM/KNEEL_COWER clips. 41 core tests pass, exe in dist/.
- 2026-12-03 — Sandbox round: torch/lance burn people (tissue char/burn/flammable); bullets wear through masonry (rule-based spall); GI noise fixed (coverage compositing, change-aware hysteresis; research: Teardown, DDGI, Flax); F flashlight; sandbox tools with Q radial (particle gun with lava/molten/radioactive/sand, object gun, remover, light tool point/spot/area/laser); fog boxes with light shafts (fog shed in the yard); falling sand; vegetables/balls/crates; molten metal sets into collectable mixed metal; small bodies and mixed-metal lumps never block the player. 35 core tests pass, exe in dist/.
- 2026-12-03 — Materials got surfaces and patterns (rough/metal/emit/grain/veins) + 11 building materials; voxel GI with bounce, sun cache, edit-driven updates, eye adaptation; dynamic light buffer + flashlight; items, inventory, quick bar with icons, Tab drag-and-drop; hinges with locks and keys; museum room (skylight, door, barred guard room, key, locked lamp-lit chest with gold). 31 core tests pass, selftest ok, GI 0.42 ms GPU, exe in dist/.
- 2026-12-02 — Project set up: workspace, core crate ported (6 tests pass), app crate written, ENGINE-SPEC, ROADMAP, README, ignore rules, scrub hook, prototype copied.
- 2026-12-02 — Installed Rust (rustup, stable MSVC). Core tests 6/6 pass; app builds in release with no errors or warnings, no code changes needed. Not launched yet.
- 2026-12-02 — First run: 145 fps, same framing as the prototype. Shader re-matched to the prototype (sRGB-space Lambert, AO table, linear fog, sky colour, sun dir, FOV 72). Added SMOKESTEEL_CAM. M1 done except shadows.
- 2026-12-02 — M2 + M3: whole prototype sim ported to `smokesteel_core` (12 gameplay tests); app rebuilt around `Game` with shadows, point lights, particles, smoke/water, view models, egui HUD/shop/labels, cpal audio, headless screenshots and hidden-window self-test. All checked without opening windows.
- 2026-12-02 — Water rewritten as position-based fluid (boundary particles from solid voxels, worker pool, keeps its volume, ~2.4 ms); screen-space water rendering (refraction, absorption, Fresnel, foam); volumetric raymarched smoke with self-shadowing; water gun tool 8. 20 core tests pass; checked with headless shots and the hidden-window self-test.
- 2026-12-02 — Smoke rewritten: fire columns, blast plumes with a ring-vortex mushroom cap, denser soot; water films evaporate outside containers; F3 perf overlay and console added.
- 2026-12-02 — Perf round from the user's F3 screenshot: frames driven from about_to_wait (input no longer starves redraws), pool workers yield-spin, HUD labels use cached font sizes (2.6 → 0.1 ms), half-res smoke march (1.89 → 0.64 ms GPU), chunk frustum culling. ~170 fps at 1440p in the dense smoke + water scene. Teardown research and plan in docs/PERFORMANCE.md. 23 core tests pass, selftest ok.
- 2026-12-03 — Characters: guard + civilian (voxel parts, tissues/organs, clips, roles, routes, threat), wounds and bleeding with blood = health, blood drops → procedural splat decals, limb tearing, XPBD ragdolls. Fluids made property-driven (`FLUIDS`: visc, yield, drag, damp, evap, lone life, boils, look) with taps, delayed drains and VolTex; world widened to 24 m with a fluid lab (honey, tar, ice cream). Renderer: per-part character meshes, decal and blob pipelines, F3 rows. 28 core tests pass, selftest ok, exe in dist/.
- 2026-12-02 — Learnings logged (ENGINE-SPEC `[lessons]`, memory); docs refreshed for a fresh chat; git repo initialised with the project-start commit.
- 2026-12-03 — All fluids now render through the one screen-space surface: `FluidLook` is a row of shading numbers (colour/VolTex, size, smoothing, absorption, refraction, Fresnel, mirror, highlight, wrap, foam, trail) uploaded as a uniform; blob impostors removed. Motion trail keeps falling streams continuous. Fluid lab 3.9–4.1 ms/frame, GPU fluid pass 0.36–0.52 ms. 28 core tests pass, selftest ok, exe in dist/.

## Log moved from HANDOFF 2026-12-17 (2026-12-13 to 2026-12-14)
- 2026-12-14 — Glass behind glass: researched Eevee and Unreal (both refract one layer in screen space; what is behind comes from what was drawn before). Built two layers: nearest-glass depth, panes behind drawn over the opaque copy and resolved again, front layer samples that. Museum exhibit "Glass behind glass". QA views + tests green.
- 2026-12-14 — Fixes after user play: loose pieces/doors meshed with a cell of air round them (low-side faces were
  missing: balls, crates, blocks showed their insides); `Material.apart` (loot) meshed in its own pass (cash no longer
  melts into tables); fire: burn-out lights the exposed fuel, wood fuel 2 s, oxygen limit 0.45–0.7 (solid wood block
  ~2 min, was 10+); mushroom fades after 70 s (cap spreads); `render record` split in F3/bench/HITCH log;
  `--selftest fly` (hidden 2560x1369 window, big world, flying) to hunt live-only stutter. Open: user's 150–225 ms
  record spikes while flying/looking after a nuke were not reproduced — read the next play log's HITCH lines.
- 2026-12-14 — Round 4 step 5: chained scenarios (flood → walk away → gun, nuke by the river, pour spam, wreckage walk) and stress rows (village-inferno, tall-hit, city-flood, wreckage-walk); fixes: burning pieces no longer re-mesh every tick (body mesh 29 → 8 ms), contact pass per piece on the pool, pieces' hot cells in the heat budget + aftermath. Village inferno ~70 ms avg is the big open item (one huge burning house piece). Perf partly measured with another game running.
- 2026-12-14 — Round 4 step 4: hot-cell budget stretches mid/far heat strides (`therm_mul`), hot pieces step on the pool with strides (13–16 → ≤ 4.6 ms a tick), aftermath pass lets lukewarm cells go over budget (street fire hot 250k → 10k), bulk switch fast-forwards everything past 18 m under heavy load, `far_levels` shrinks the bubble, `zone_size` drives big-fire columns, fire sound by earshot with fade and roar. Known spike: burning house collapse (72 ms stability apply + 84 ms piece mesh). Tests + QA quick green.
- 2026-12-14 — Round 4 step 3: big clouds as analytic ray-marched volumes (`Game::clouds`, `smoke.wgsl` `cloud_march`): new mushroom (rolling torus cap, stem, ground ring, glowing fireball), far plumes; show/plume puffs removed; a big fire's smoke goes to plume columns, not the gas grid (street fire 60 → 30 ms avg; heat/thermal left for step 4). Step profile "smoke" is now the puffs only. Tests + QA quick green (scenarios check `clouds`).
- 2026-12-14 — Round 4 step 2: support checks off the main thread (copy stored pages only; worker finds the top, generates, solves; lands later for big boxes): 16–31 → ≤ 2.3 ms; pieces by distance; near chunk draws merged per 2³ chunks with changing chunks drawn alone until still; crater bowl/ring as churned soil, clay, stones with streaks and tufted grass edge. Tests + QA quick green.
- 2026-12-14 — Round 4 step 1: water and lava as shallow-water columns (`columns.rs`): floods/lava calls and resting far particles go into columns (pool freed, particle gun works after a flood), lakes are reservoirs a crater opens, lava crusts/sets into basalt (no support check: 64 → 23 ms worst), burns people, boils water; surface meshes with waves/foam/sky reflection, lava crust seams, far lakes through the water passes. QA quick green + scenarios `outskirts-flood-columns`, `outskirts-lava-sets`; stress rows `flood-call` 14/26, `lava-call` 15/23.
- 2026-12-14 — Play-test of round 3 (walk-away recovers; wreckage 47 fps = leftover flood water 11 ms + aftermath heat 8.5 ms + draws; particle gun dead from a full pool; nuke crater looks wrong; mushroom fake and laggy). Agreed round 4 plan and rules (WORLD-REWORK "Round 4 plan"); target raised to ≥ 60 fps / 33.3 ms on weak machines (QA `STRESS_AVG`/`STRESS_WORST`).
- 2026-12-14 — S2 round 3 (user: fps never recovered after walking away; "no full sims in the background"): attention classes (far fires/pieces/heat resolved at once with plumes, hidden ×4), near budgets (burning pieces take turns, awake cap, heat radius, moisture turns, gas half-tick heat + double step, gas page cap), S2e nuke/fuel depot as generator scars + mushroom spectacle, buoyancy per 20 cm cell, water page cache, smoke grid/sprite blend, ragdolls float, NPC melee + cover. Walk-away 20 → 8 ms, street fire 84 → 49 ms, nuke 6 ms, flood 23.5 ms.
- 2026-12-14 — S2b–S2d round 2 (user: barrage still 5 fps, far sounds): catch-up ticks capped by tick cost (the 5 fps); heat/gas/puffs by distance, contact heat lookup, area fireballs, crater/lava support skip, fire order per pass, crumbs, touch wakes, ground tiles via worker, sound falloff (`[levels]`). Stress: barrage 359 → 14 ms, meteors 225 → 12, street fire 179 → 84, lava 39 → 27. QA quick green. Play-test: barrage near/far, house fire, sounds.
- 2026-12-14 — S2b area detail: lamps/flashlight shadowed at once (fog-shed QA fixed); tool `detail` column; blast carve as one brush pass (RPG 14 → ~10 ms); area blasts roughen the hole, throw ≤6 rim chunks + dust (~16 pieces a hit); rubble rest timers survive calm wakes; `bodylist`, `pieces_made`, scenario `outskirts-rpg-chunks`. Play-test: does an RPG hole look and feel right?
- 2026-12-13 — Radio play-test: barrage/meteors/firestorm fell to 1–3 fps. Fixed: lamp grids only for lights lasting 8 frames (165 → ~5 ms GPU), GI copies the stale box only, knobs follow their own work unit, `heat_floor` + `gas_floor` knobs, floods a 4 s surge. Barrage S peak 300 → 70 ms; M aftermath ~9 fps (gas, S2d). Stress not re-run; QA quick fails view fog-shed (a lamp just switched on is unshadowed for 8 frames: fix, e.g. trace at once when few new lights, before accepting).
- 2026-12-13 — S2b start: play-test of S2.0 good (spam settles after peaks). Resting rubble settles back into the world (`bake_body`), 32 pieces per burst, hard cap settles before dissolving; Field radio tool 15 + `call` console (barrage, meteors, water/lava flood, firestorm, junk drop) with aim/area markers; shells and meteors as rocket kinds.
- 2026-12-13 — S2.0 measure: GPU frame-to-frame period + queue-write KB in F3, `gpu wall` in benches; detail governor (`governor.rs`: knob table, frame drive for effects on their own random stream, work drive computed, pools + drops, F3 panel, `gov` console); stress suite `qa/stress.txt` (7 scenarios, baselines) in full QA; headless `blasts`/`gpour`/`gobjs`/`mem`.
- 2026-12-15 — Fixes after user play 2: radio-held stutter (aim was a 2 km voxel walk, 100–155 ms looking at the sky: now voxels to 64 m then the height field, ≤ 4 ms); water surface runs over the bank strip (shore is a curve, no 1 m squares), steep runs white, shore foam, clearer water, underwater light blue ~40 m; lava into lake water quenches as particles (steam, hiss, 5 cm basalt) instead of column-sized slabs; explosion billows settle and the base spreads and thins; body meshing really parallel (`par_for` was serial under 512 items) + big bodies in slabs + new-piece budget (340 → 46 ms); far-terrain rescans batched on the pool (meteors 45 → 19 ms worst); big-world support checks land late instead of the frame waiting (50–220 ms waits). `--selftest nuke`, `aimtime`, `geye`, build split in HITCH lines. Open: flood-lava water 10 ms (particles), street-fire collapse detach 65–85 ms (160k-cell piece), village-inferno thermal tick spikes (122 ms) and 70 ms avg. Tests + QA quick green.
- 2026-12-15 — Fixes after user play 3: tower at 4 fps after a lance cut = `settle_fluids` binning bodies over their whole sphere + fluid mask over whole grid boxes (225 ms → 1.5 ms); support rule: metal hanging under metal is free (tension), intact generated metal spans 3.2 m (a cut mast leg hangs from its ring beams); barrage smoke columns hung forever (fade skipped once no fire was left); other fluids in lake/flood water stay particles: rise/sink by the new `dens` column, liquid drag, heat traded (snow/ice cream float, nitrogen boils, honey/tar/goo sink as globules, lava quenches); 0.5 m columns within 32 m; surface mesh smooths only levels within 35 cm, banks only above the water line, falls where water runs over a ground drop; films < 8 mm hidden, shallow sheets soak away; page geometry rescans only edited columns (12 → 1 ms; flood-lava passes); splashes (blasts/impacts throw column water up as particles, ≤ 2500 in flight); flat generated pages cached as one value (spray read thousands of air pages a step: 600 → 18 ms a substep). `gslice`, `water_y`, `cols_geom_ms`, `cols_splashed`. Open: streaming pop-in after fast travel did not reproduce headless (teleport shots full at 0.05 s; flat-page cache may help: retest), meteor shower right on a lake ~34 ms water with 2400 spray drops, village-inferno heat. Tests + QA quick + stress green.
- 2026-12-15 — Coarse sims and new weapons (stress: all 14 rows pass; village-inferno 22/44 ms, street-fire 26/122 ms) (user: "dynamic coarse sim ... for every sim", "powerful blasts that bend tough metal", "slicer plasmas, disc thrower, spears"). Gas: warmth with no gas in it moved to a coarse 1.6 m grid (`gas.coarse`, energy kept; rises, spreads, cools, held by ceilings); the burnt-village plume was 1.06 M 20 cm cells a tick, 1.04 M holding no gas. Fire: big burning loose pieces (> 1500 burning cells) burn by 30 cm zones (`burnzone.rs`; flame cells per lit zone, char per zone, zone ash; back to cells before a split). village-inferno 74/193 → 23–25/53–67 ms. Collapse: detach reads cells on the pool, marks dirty chunks once each (`World::mark_dirty_many`), big-world support checks never block the frame (no late cap); street-fire worst still ~135 ms (one 200k-cell house piece: ~45 ms detach + ~20 ms mesh; open). Metal: one blast rule for all solid metal (`metalblast.rs`: push = strength × falloff × the metal's `k` × fatigue; wear < 1 cell, bend ≥ 1, tear ≥ `tear`; repeat hits fatigue); warheads are `rocket::ROCKETS` rows picked in the RPG's radial (RPG, HE missile, bunker buster, heavy missile); fireball flash capped at 4 m. Tools 15 Cutter (`cutter.rs`: held, kerf to the head's depth: grinder/plasma/diamond/water jet/wire saw) and 16 Blade launcher (`slicer.rs`: plasma slicer, disc, spear: each cuts as far as its power lasts, then fizzles or sticks; slashes people, takes limbs). Tools 15+ map to items 18+ (`interact::tool_item`). Headless `grocket K x y z`, metrics `zones_lit`, `zoned`. A stress run once hung with one core spinning: a pool task had panicked and the caller waited for ever. The pool now catches a panicking task, finishes the run and raises the panic on the caller; that showed the cause, body mesh slabs starting past the piece's end (a negative box, `render.rs` slab loop; far likelier with the smaller 50k-cell slabs), fixed.
- 2026-12-15 — Round 5 (play-test 4; user: "water visuals and general physics need careful look and huge optimizations"). Blades: disc in its flight plane, spear shaft full length, plasma push by cut momentum; noisy events summed per second in the run log. Water sleeps (still, grounded, unsqueezed particles not solved; wake on push, fast neighbours, lost support, moving pieces); flood-water 13.5 → 6.8 ms. Water look: every surface vertex value is a grid-corner mean read across pages (no squares), drawn levels ease (no dancing), two-phase flow-map ripples, white streaked foam, impact rings (`Columns::ripples`, 16 in the fluid uniform) + drawn spray kept ≥ half by the governor. Clouds: touching clouds drawn as one (`bigevent::merge_clouds`), 11 stacked blasts → 1 cloud. Nuke step 149 → 25 ms (ring fires queued, `Game::blast_fires`); `Big/cost` event. Impact breaking: `impact_fracture` splits a brittle 1500+ cell piece when the hit brings more than impact_j × cells^(2/3) × 0.25. Streaming: near meshes held until the far mesh exists; unbuilt far clusters show meshed near chunks. QA quick green (GPU free); perf failures earlier were another game on the GPU. Open: body remesh budget, coarse far pieces, meteor explosion cost, flicker recheck in play.
- 2026-12-15 — Play-test 5 (user): round 5 better but needs more work. Empty chunks came back after explosions and water sims (not at session start), bigger the farther away, sub-second; water still has disjointed squares; foam, ripples, particles look better. Logged as round 6 plan; user resumes later.
- 2026-12-17 — Round 7 (user: heat/gas/temperature layers off unless needed, fire 10–20 s, no visible fast-forward, coarse+short what cannot be off, merge close effects, water like the ground tech). Zooming barrage smoke was plume-slot reuse pulling old puffs to new blasts: released on reuse, blasts merge into live plumes, far blasts fewer bigger puffs. `fireclock.rs`: 2 m zones, one start per connected fire, 10–20 s, fade then charred out, spent zones keep no heat. Bulk no longer fast-forwards in view; burning cells skip the heat step; open-air exhaust skips the gas grid; gas warmth sampled. Water: continuous sheet per page (bilinear over column centres, distance grid, stitched, smoothed). Round 6: near meshes held until the far mesh exists (`near_hold`), changed clusters built first. Collapse detaches by cell budget; far pieces re-mesh marks less. Inferno worst 110 → ~60 ms. Tests green.
- 2026-12-17 — Round 7b coarse sims (user: 100k+ cell budgets are waste; gas only on demand; 5 cm for visuals, sims on big blocks). Room air (`roomair.rs`) replaces the gas grid for fire oxygen; fire gases are puffs; fires hand over to 1 m block fires (`blockfire.rs`) at 24 cells; block fires char (14) instead of removing cells; char no longer weakens support (only 15 = burnt through). Stress: inferno 14/37, street-fire 16/27, rpg-house 15.6/26; all fire/collapse rows under 33 ms worst. Tests + QA green.
- 2026-12-17 — Round 8 (play-test 6: faster; water squares in surges; empty cells rarer, 1–2 s after diving from 600 m/s over an edited map; a grass ceiling over a crater; fire a flat glow). Ground tiles count as built only once uploaded (old dropped only then; the upload queue was LIFO and starved); stale tiles no longer starve behind missing ones, one under the camera first. Water sheet blends by shared floor (one body never splits). Fire column foot: noise flame tongues, no added cost. Streaming spikes after a nuke: near `changed` sets (20 ms), pooled cluster content (51 ms), far column walk skips unedited chunks (40 ms); worst 52.9 → 20.2. Calm crowd particles join columns (flood-water 25.9 → 19.5 avg). HITCH lines time one frame end to end. All stress rows under 33 ms worst; tests + QA quick green.
- 2026-12-17 — Round 9 (play-test 7: no empty chunks; water acceptable; fire weird; deep-pit water; white boxes in crater lake; settled water wakes on return; no splashes; kiln lags close). Log: water sheet rebuild 18–22 ms/frame on one thread → pool. Nuke scar: pooled store filter, cut per column once, per-page dirty, one-pass fire/heat drop (508 → 223 ms headless; 1.9 s in play). Fog occupancy body stamps budgeted (kiln 24–46 ms). Water: settled pages not coarsened, deep pages sleep (float-noise and lake-face tests), level 0 = 1 m, bed scan 200 m, `plop` splashes, curtains over drops. Fire licks. All stress rows < 33 ms worst; tests + QA quick green.
- 2026-12-17 — Round 10 (play-test 8). Liquids meet column water both ways through a skin (nitrogen freezes a crust over a lake, lava boils it, acid dilutes); lids keep the bed under a crust. Fire tongues: own rising noise. Kiln: the heat step walked every piece cell with nothing hot (gate by nearby heat); blast flash heats only what burns or melts low. Water: distance-scaled edge fade, no quad over a 1.5 m drop, sheet rebuilds paced by distance. Ground skirts hang into the surface (pit see-through lines). Ice/glass wear. Found: pieces and structure were never made coarse (round 11). Tests + QA quick green.
- 2026-12-17 — Near flames (play: fire looked far away up close): flame cards on burning faces within 40 m (block fires sampled, binned 50 cm, along walls, turned to the camera on tops), plume tongues fade in past ~15 m; ~0.25 ms every 3rd frame in a village inferno. Round 11 mesh-first plan written for the user's OK.
- 2026-12-17 — Round 11 steps 1–2 (mesh-first solids): big pieces work on 25 cm blocks (`blocks.rs`: refresh, grid fracture, grid-to-grid cuts, hybrid split flood), page-batched break-off, block-skipping body mesher, shell-only fog stamps. Chimney repro worst sim step 245 → ~40–60 ms. Left: break-off copy (round 12), chunk re-mesh, bubbles, resting shells.
- 2026-12-17 — Play-test 9 (round 10 + near flames): deep water look fixed; near flames "look very good", fire works. Not tried: lava flood, barrage + nuke.
- 2026-12-17 — Round 11 step 3: resting shells (big rubble stays a sleeping piece), local split check, block passes on the pool, break-off/store-write page reads, pool race fix (a chunk could run twice), nuke crater edge gets support checks + wakes pieces. Stress rows start after `ready` (they timed the load tail: lava flood 23 → 16 ms); baselines re-accepted, all < 17 ms avg; worst > 33 only barrage 34, village-inferno 36, wreckage-walk 33. Tests + QA quick green.
- 2026-12-17 — Round 11 step 4: cold cells. Resting big pieces (4 s, no heat/fire) pack per 25 cm block (`blocks::Cold`) and drop their grids (chimney rubble 8.2 → 1.4 MB); point reads decode one cell; carve/heat/fire/reactions/fluids/casts thaw the piece (1–4 ms). Thaw is whole-piece, not per block (45 grid walkers). Tests (round trip, cold piece reads and carves) + QA quick green.
- 2026-12-18 — Round 12 step 2: near meshes keep only indices on the CPU; group merges copy vertices on the GPU (old merged buffer or the changed chunk upload). Near CPU 471 → 46 MB, load 2.82 → 2.48 GB, stress rows −600–700 MB. Load shot pixel-identical. Tests + QA quick + stress green.
- 2026-12-18 — Round 12 step 3: 24-byte GPU vertices (`mesh::GpuVertex`), packed on mesh workers (`MeshData::seal`); water keeps full vertices. Load ~2.49 → 1.8 GB, stress rows −120–570 MB, frame times same or better. Fixed a flaky pair of mesh tests (global `pmesh::set_style`; now a test lock).
- 2026-12-18 — Round 12 steps 4–5 measured, not built (no cold pieces in any scene; edited pages ≤36 MB). Fixed rubble-hit spikes instead: crumbs read shade without making generated pages, detach drain capped at 4 ms a tick (big component alone), new big pieces mesh 80 groups a frame with the world mesh held meanwhile. Chimney test worst 50–81 → 28–31 ms. Tests green; QA quick perf rows slow on machine state (old build same side by side).
- 2026-12-18 — Play-test fixes for every big hit, not one weapon. Smoke volume made at most 250k voxels a frame (big clouds in slabs over frames): heavy-missile smoke spike 5–12 ms → under 2. Far hits: pieces capped at 1 m near → 10 m far by size, far pieces in view keep falling (chimney from 230 m now falls as ~7 blocks, was standing), big pieces past the event cap break at 10 m (near chimney fell whole, now ~14 blocks). Tests + QA quick + stress green.
- 2026-12-18 — Released v0.8.0 (GitHub release, smokesteel.exe) after user sign-off: core base performant and satisfactory. Next: user adds and tests more world content in a new chat; round 12 step 6 (vegetation) still to discuss.
- 2026-12-18 — Batch 13 steps 1–4: draw-call merging (2,700 draws → 355 calls), project folders with live table files, edit mode v1 (F2: brushes, ground, extrude, copy/paste, prefabs, undo), building generator v1 (`BUILDINGS` rows; village houses use it; placed buildings rebase keeping hand edits; test plaza). Tower collapse works but stalls ~9 s (measured, logged). Tests + QA quick green (village views accepted; house-rpg `hot` threshold 1000 → 200 for the new house).
- 2026-12-18 — Batch 14 steps 1–2: nothing hangs (pieces rest only on support, audit wakes them); support on 0.8 m bricks before the 5 cm solve (25-floor tower cut: falls in 5 ticks not 26, find 6.5 s → 0.8 s; detach of 46.8 M cells still 2.3 s — step 3).
- 2026-12-18 — Batch 14 step 5: water research; crater fills no longer vanish (stale column focus made 16 m columns beside the player: 0 → 4.6 of 5 m³ kept, smooth pool); falls drawn as white curtains (roofs, floor edges, page borders). Layered pages logged, not built.
- 2026-12-18 — Batch 14 step 4: 900 m downtown (704 buildings, supertall ~1 km), stand-ins past 160 m, adaptive near reach (downtown 8.5 ms avg, 14 worst, 2.7 GB), meteor storm call (each big meteor still 45–160 ms: logged). Office/apartment frames now stand (2.4 m grid, core floors).
- 2026-12-18 — Batch 14 step 3: block hierarchy to 819 m, coarse pieces (scaled grids) + generator voids, mega/tower-breaker/titan missiles; 1 km and 4.5 km towers cut or holed fall and break on landing (events 17–26 ms, worst frames ≤ 34 ms).
- 2026-12-18 — Batch 14 step 6: fire/smoke/gas/heat already coarse far (measured); village fire spike 107 ms → capped block lighting (frame 10.4 / 25 ms). Fire tick spreading tried, reverted (worse).
- 2026-12-18 — Batch 14 step 8: flamethrower (napalm fluid row), remote charges (3 sizes, R chains them 0.2 s apart; big blasts void + scar), jeep (raycast wheels, curbs at 19 m/s, self-rights; 2 by the start), vegetation (6.7k plants in 320 m, 3 draws), residents on routines (1180, commute/stroll by the hour, flee blasts), day–night clock. QA scenarios pass; perf rows not rerun (user gaming).
- 2026-12-18 — Batch 14 step 7: build mode on B (shop → T): free cursor aims, hold RMB look, strokes, drag boxes, Ctrl = opposite, no game HUD; procgen gallery (every kind × seeds). QA `outskirts-buildmode`.
- 2026-12-23 — The big world goes 2.4 km down; missiles into one crater keep digging.
- 2026-12-22 — Hovering chimneys and towers: the support search crossed streets and could not see round shapes; four tests.
