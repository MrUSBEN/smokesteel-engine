# Research: simulation at any scale (batch 14)

What shipped engines and papers do about huge destruction, water and crowds, what we take from each and why. Read
with ENGINE-SPEC `[batch14]` (the plan) and `[blocks]` (what was built).

## Destruction and structural support

| Source | What it does | What we take |
|---|---|---|
| NVIDIA Blast (GameWorks, replaced APEX Destruction) — [docs](https://docs.nvidia.com/gameworks/content/gameworkslibrary/blast/blast.htm), [stress solver](https://docs.nvidia.com/gameworks/content/gameworkslibrary/blast/1.1/api_docs/files/pageextstress.html) | Pre-fractured chunks joined by **bonds** in a support graph; island detection finds groups no longer connected and makes them new actors; a stress solver spreads forces over bonds (tension/compression/shear limits). A smaller graph lets the solver do more per frame but cracks get sparser. | Support is a **graph problem over chunks, not cells**. Our blocks are the chunks; connectivity to ground is island detection on block bonds. Graph size is the cost knob — exactly the budget-picks-the-block-size rule. |
| Unreal Chaos Destruction — [overview](https://dev.epicgames.com/documentation/en-us/unreal-engine/destruction-overview) | Geometry collections with **cluster levels**: clustering joins mass and inertia of connected pieces into one rigid body; a connection graph of nearest neighbours with strain per edge; edges break when impulses exceed strain; levels set how far a collection breaks. | **Hierarchy of clusters**: a falling chunk is one rigid body until an impact's energy exceeds its bonds, then it splits one level down. Breakup by impact energy, level by level. |
| Red Faction: Guerrilla, Geo-Mod 2.0 (GDC 2009 coverage, [Game Developer](https://www.gamedeveloper.com/design/gdc-2009---day-5-4---those-who-seek-destruction-find-luke)) | Pre-broken building pieces with a stress model: big buildings with few supports must collapse; without stress, destruction felt "lovely but not realistic". Design problem: buildings collapsing on their own under weak columns. | Collapse must follow support, and generated buildings must be checked to stand (our generator tests do). |
| Teardown (Tuxedo Labs) — [80.lv](https://80.lv/articles/teardown-developer-breaks-down-multiplayer-and-voxel-destruction-tech), [prototype](https://80.lv/articles/this-real-time-voxel-building-demolition-is-so-satisfying/) | Voxel volumes everywhere; shipped game has no structural stability (buildings held by one voxel); a structural integrity prototype uses a solver inspired by Erin Catto's Box3D; sub-stepping instead of iterations ("temporal Gauss-Seidel"), parallel solver for big piles; multiplayer relies on determinism. | Our 5 cm voxels are the same idea; we already have support. Keep determinism (replays, later netplay). Sub-stepped soft-step physics is the direction if piles get unstable. |
| THE FINALS (Embark) — GDC 2024 "Engineering Mayhem" (Isaksson); [80.lv](https://80.lv/articles/the-finals-new-destruction-system-brings-realism-and-simply-epic-vibes) | Destruction simulated on servers; a building-integrity layer ("Strain") plus general physics for falling debris; suspended structures sway and eventually collapse; later falling structures damage other buildings ("Smooth Destruction"). | Falling chunks must hit and break what they land on (chain collapse) — a block-level impact rule, not a special case. |
| Battlefield (DICE/Frostbite) — [SIGGRAPH 2010 destruction masking](https://www.advances.realtimerendering.com/s2010/Kihl-Destruction%20in%20Frostbite(SIGGRAPH%202010%20Advanced%20RealTime%20Rendering%20Course).pdf), [BF6 write-up](https://www.ea.com/news/how-battlefield-6-redefined-destruction) | Part-based destruction, debris spawning with prioritisation and culling (networked), buildings "apple-core" (core stays, rubble piles around), rubble persists as cover. | Debris is prioritised and culled by budget; rubble stays as world (our settle/bake). Visual detail on surfaces (masking) is a look, not sim. |
| Rainbow Six Siege, RealBlast — [GDC 2016](https://gdcvault.com/play/1023003/The-Art-of-Destruction-in) | Procedural destruction core to gameplay; blast range limited by blockers. | Already ours (blasts are rays/voxels). |
| 7 Days to Die / Medieval Engineers — [7DtD guide](https://gamever.io/knowledge-base/how-structural-integrity-works-in-7-days-to-die), [ME](https://support.keenswh.com/medievalengineers/topic/structural-integrity) | Block games: integrity = max load / mass per block, anchored by ground-connected columns; recomputed only when a block changes; ME uses mass, materials and torque; tiny voxels inside walls do not trigger it. | Same as our span rule; "recompute only on change" and "small voxels inside walls don't matter" = coarse blocks are enough away from damage. |
| Carlson & Hodgins, "Simulation Levels of Detail for Real-time Animation" (GI 1997) — [paper](https://graphicsinterface.org/proceedings/gi1997/gi1997-1) | Lower levels of a simulation: fewer degrees of freedom, hybrid kinematic/dynamic, or kinematic; switching between levels let many more creatures run in real time. | The founding idea of our whole plan: every sim runs at the level of detail the viewer needs; far = fewer degrees of freedom (one rigid chunk), or kinematic (drop and settle). |
| Box2D v3 / Box3D (Erin Catto) — [Solver2D](https://box2d.org/posts/2024/02/solver2d/), [v3.0](https://box2d.org/posts/2024/08/releasing-box2d-3.0) | Soft Step: soft constraints + sub-stepping, stable for large stacks and mass ratios, multithreaded by islands, SIMD. | If many big chunks pile up, island-parallel soft-step solving is the proven way; our bodies already sleep by islands of rest. |
| Sparse voxel octrees: Laine & Karras 2010 ([NVIDIA](https://research.nvidia.com/sites/default/files/publications/laine2010tr1_paper.pdf)); Domaradzki & Martyn, fracturing SVOs ([pdf](https://dspace5old.zcu.cz/bitstream/11025/29529/1/Domaradzki.pdf)) | Hierarchical voxel storage; Voronoi fracture of octree objects for games. | Blocks of power-of-two sizes nest like an octree: a node is a leaf unless something happens inside it. |

No source does km-scale structural collapse in real time; the shipped ones cap scale by authoring (pre-fractured
assets, few collapsible buildings). Our generator-made world lets the hierarchy be built on demand instead.

## Design taken from this (ENGINE-SPEC `[blocks]`)
1. **Support on blocks.** Bricks of 16³ cells (0.8 m, one world page) and power-of-two blocks above them. A block's
   occupancy comes from the generator's shapes (sampled inside each overlapping shape, any block size), the terrain
   (anchors) and stored pages (exact). After an edit, blocks near it are refined to bricks; far ones stay big. Island
   detection (flood from the edit's neighbours to an anchor) finds unsupported components in milliseconds.
2. **Fine detail only at the damage.** The 5 cm solve runs in the edit box plus the span reach, no longer up to the
   top of whatever stands on it (that was 255 M cells for a 25-floor tower).
3. **Pieces of blocks.** An unsupported component becomes bodies of coarse voxels (a power-of-two number of cells per
   voxel, picked so a piece stays small) — a 100 m chunk is thousands of voxels, not tens of millions of cells. The
   world loses it through generator **voids** (air boxes) plus clearing stored pages, not cell by cell.
4. **Breakup by energy, level by level** (Chaos clusters): an impact splits a piece one level finer where it hits;
   near the player pieces reach fine voxels from their source (generator + stored cells), far ones stay coarse and
   settle as coarse rubble.

## Water (step 5)
What shipped games and papers do for big water (searched 2026-12-18):
- **Virtual pipes / shallow water columns** (O'Brien & Hodgins 1995; Mei et al. 2007; Kellomäki, *Large-Scale Water
  Simulation in Games*, 2015): the standard for big water in games — one depth per column, flow through "pipes" to the
  4 neighbours. Fast, stable, GPU-friendly, cost follows the surface not the volume. Limits: one layer (no water on a
  floor above other water), no falls; 3D effects (splash, falls) are added as particles. Kellomäki extends it to big
  moving bodies (dams built/broken at run time) and one extra blocking layer.
- **Multi-layered heightfields** (Beneš & Forsbach 2001; Nilles et al. 2024 "3D real-time hydraulic erosion using
  multi-layered heightmaps", 6 ms a step at 2048² on an RTX 3070; Moulder et al. 2018 "extended virtual pipes",
  flooded passages, up to 5 layers): each column is a short stack of (bed, depth) layers; pipes join layers that
  overlap in height with the neighbour's; a layer whose water runs off an edge feeds the layer below. This is what
  gives water on every floor of a building and falls between them, at heightfield cost.
- **Tall-cell grids** (Irving et al. 2006; Chentanez & Müller 2011, real-time on GPU, > 30 fps): 3D cubic cells near
  the surface on one tall cell per column below — full 3D flow at the surface, the deep part one number. Narita &
  Kanai 2025 extend it adaptively (~1/5 the cells). Our columns already are "all tall cell"; 3D detail near the player
  is the particle fluid.
- **Octree / adaptive liquids** (Ando & Batty 2020; Aanjaneya et al. 2017; Flynn et al. 2018): offline; resolution
  follows the surface and the camera, cells split and merge. Taken: resolution by distance *and* activity.
- **Voxel / cellular games** (DwarfCorp: a fill level per voxel cell, surface drawn from averaged heights; GPU voxel
  sandboxes: cells fall, then spread sideways): simple and 3D, but cost per voxel and blocky unless the surface is
  drawn from fill levels.

## Design taken from this (ENGINE-SPEC `[water]`, batch 14 step 5)
1. Keep the virtual-pipe columns (they already are tall cells with distance-adaptive width, 0.5–16 m) and add
   **layers**: a page may have more than one layer over the same ground — water on a floor, a roof, a balcony, the
   street under it. A layer's beds are scanned from its own top down; a column whose bed lies far under the layer's
   floor (a stairwell, a window, the building's edge) is a **drop**: water reaching it falls to the layer below (made if
   needed) and is drawn as a white falling sheet from the upper surface to the lower one.
2. **Settled particles join columns everywhere** (not only in crowds far away), and the nearest pages use 0.25 m
   columns, so a crater filled with the particle gun becomes one smooth surface with ramps at the edges instead of
   lumps of particles. Moving water stays particles (splashes, jets).
3. Resolution follows action and distance: fine pages where water moves near the player, coarse when far or still
   (already by distance; settled pages keep their level).

## Crowds and cities (steps 4, 8)
See ENGINE-SPEC `[density]` (Horizon Zero Dawn GPU placement, Ghost of Tsushima grass, impostors, AC Unity, Hitman,
Kingdom Come AI LOD).
