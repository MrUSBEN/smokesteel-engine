# Architecture review (2026-12-23)

Asked for by the user after the v0.10.0 play-test: stop doing optimisation passes for ever; find what to cut, what to
make coarser, what to add, so this plays like a game. Goal in the user's words: "a very performant and fast core that is
capable of detail sims up close if needed by a game". Everything we speed up must still reach its end state.

Status: **rounds 1 and 2 built and tested (2026-12-24, numbers in ENGINE-SPEC `[ends]`); round 3 built and tested
(2026-12-24, ENGINE-SPEC `[ends]`, `[detail]`, `[drawbudget]`).** The stop rule below holds from here. Round 3 left: a house fire
averages 9 ms but its worst frames are 18-22, not under 16.7; nothing was measured on a weak machine (we have none). Not fully
reached: round 1's 2 ms sim after a Titan hit; round 2's "no frame over 33 ms" (0 in a fire, 1-3 a run in Titan and charges,
about 1 frame in 100 in a meteor storm).

## 1. Verdict
**The 5 cm voxels are not what makes it slow. Work that never ends is.** Standing still or shooting a house, the whole
simulation costs under 1 ms a frame. After a tower falls, it costs 4 to 17 ms a frame for as long as we measured, because
big pieces have no way to finish. Each optimisation pass made pieces cheaper; none gave them an end.

So: keep 5 cm for shape, damage and looks. Give every process an end and a deadline. Let one coarse core decide what
happens, and make the fine sims optional layers on top.

## 2. What was measured
RTX 4070, 2560x1369, headless, v0.10.0 code plus timers. "Sim" is the average step on the CPU; GPU is the average frame.

| Scene | Sim ms | GPU ms | Worst frame ms | What costs |
|---|---|---|---|---|
| Village, standing | 0.1 | 7.0 | 11 | drawing |
| Downtown, standing | 0.2 | 9.7 | 16 | drawing |
| Flying at 218 m/s | 0.1 | 7.1 | 16 | 4 ms moving the view volume |
| Three RPG hits on a house | 0.4–0.7 | 7.3–8.1 | 21 | drawing |
| Three houses burning | 2.9–3.1 | 8.0–8.4 | 52 | CPU side of drawing: 16–21 ms render against 8 ms GPU |
| Tower blown at its foot, first 2 s | 8.9 | 7.6 | 128 | breaking off, on the main thread |
| Same, 7 to 12 s later | 4.9 | 7.5 | 29 | 64 of 79 pieces still awake |
| Titan downtown, first 4 s | 17.1 | 10.6 | 218 | pieces, support |
| Same, 4 to 14 s | 17.4 | 10.3 | 101 | pieces, support, rubble |
| Same, 24 to 34 s | 8.6 | 7.2 | 86 | still collapsing; 27 awake, 194 pieces left |

The user's own session (v0.10.0, 14.6 minutes): 3,191 logged hitches. On average 26 ms of each was simulation (pieces
10.5, water columns 6.4, support 5.7), 7 ms drawing and 7 ms updating meshes. After the Titan: 5 fps for several seconds.

### Why it lingers (found in the code, confirmed by timers)
1. **Big pieces cannot finish.** `bake_body` refuses any coarse piece, so `drop_and_settle` drops it, fails, and tries
   again next tick: 8 ms a frame in the Titan replay, for nothing. Of 353 pieces, 1 settled in 34 s.
2. **The cap adds to it.** Over 120 awake pieces, `cap_awake_pieces` sends big ones through the same failing drop
   (5.6 ms a frame in the first second), so being over the limit costs more, not less.
3. **A collapse feeds itself.** A landing piece smashes a hole, the hole starts a support search, which drops more
   pieces. Nothing limits how long that goes on.
4. **Damage runs on the main thread**: 128 to 218 ms frames.

### What the user saw
| Seen | Cause | Certainty |
|---|---|---|
| Pieces not touching the ground | big pieces collide with whole 0.8 m bricks, and hidden ones are dropped by a sample of at most 64 or so columns | Read in the code |
| Pieces that vanish as you approach | at 250 pieces every new one deletes the lightest resting one with a puff of dust (`dissolve`), and its mass is lost. The user's session sat at 240 to 250 for minutes | Likely, not reproduced yet |
| Mounds sticking out over roof edges | a mound's foot is filled downwards from its full circle, also past the edge; a growing mound is drawn without asking about the edge at all | Read in the code |

## 3. The rule: everything ends
One table, `ENDS`: a row for each process with its deadline and its end state. Past the deadline it is finished in one
step, never frozen halfway. Finishing keeps mass, and the result must look the same near and far.

| Process | Deadline | End state |
|---|---|---|
| Piece in the air | its fall | lands, then the next row |
| Piece on the ground | 3 s | lies fully on what is under it, or breaks into rubble |
| Collapse, with all it sets off | 8 s, 20 s for a kilometre tower | stands or is down; what is left of the chain resolved in one go |
| Rubble lump, mound | 5 s | solid, inside its surface, no overhang |
| Fire | 10–20 s (exists) | burnt out, charred, no hot cells |
| Smoke, gas | 20 s after its source | gone |
| Flowing water | 15 s after its source | level surface, volume kept |
| Heat | 30 s after its source | world temperature |

**Check:** a metric `unfinished` counts anything past its deadline, hanging, not touching, overhanging or drawn from afar
but absent up close. QA expects 0 after every big event. This replaces hunting such bugs one play-test at a time.

## 4. Core, detail, cut
**Core** always runs, is coarse, and has a fixed budget. **Detail** is switched on by a project, near the player, and
hands its result back to the core when it ends. A game that lists no detail sims pays nothing for them.

| System | Today | Becomes |
|---|---|---|
| Voxel shape, edits, carving | 5 cm everywhere | **Core**, unchanged |
| Support and collapse | three systems: 5 cm spans, blocks, load | **Core**: one block graph with load. **Detail**: 5 cm spans at the player's own damage |
| Falling pieces | up to 250 real bodies, all with full contacts | **Core**: at most 24 real bodies, the biggest on screen. The rest fall on a path without contacts and land as rubble |
| Rubble | mounds, 256 | **Core**, and the end of every broken thing |
| Fire | 1 m blocks and 5 cm cells | **Core**: blocks. **Detail**: cells where a tool burns |
| Water, lava | columns and particles | **Core**: still bodies with one level, columns where it moves. **Detail**: particles for jets and splashes |
| Heat, melting | per cell | **Detail** only, around tools |
| Gas | 20 cm grid | **Detail** only; the core has puffs |
| Electricity, radiation, chemistry, moisture, casting, soft things | always compiled in, silent in these scenes | **Detail**, off unless a project lists them |
| People | full characters and routines | **Core**: routines far, full people near |

**Cut or shrink**
- Real bodies for events above 50 m. A Titan stays as big, but its result is worked out at its own size: hole, rubble
  field, dust, and 24 large pieces as the show.
- `dissolve`, freezing pieces in place, retry loops: every one of them leaves something unfinished.
- New sims, until the first level is playable.

**Not worth cutting for speed:** the small sims (electricity to soft things). They did not show up in any outdoor scene
measured. Making them optional is about a clean core, not about frames.

**Make coarser:** contacts of big pieces (a few support points each), collapse chains, view-volume moves in fast flight.
**Do not make coarser:** the voxels. 10 cm would change the look and save almost nothing of the costs above.

## 5. What to add
1. **Damage as jobs.** The blast shows at once (flash, dust, hole from afar); workers do the cells and results land in
   small slices behind the dust. Budgets count work, never the clock, so replays stay the same.
2. **A weak-machine budget for drawing.** Drawing costs 7 to 10 ms on an RTX 4070 while nothing happens, and memory is
   2 to 4.7 GB. A GTX 1060 is several times slower, so it likely misses 60 fps at this resolution standing still, whatever
   the sims do. It was never measured. Needs a real test there, a lower internal resolution, and a memory cap.
3. **The game.** Roadmap M5 has not started: no level, no goal, no way to win or lose. One city block, a van, a shop
   and one bank job would show what the engine must be good at, which no stress scene can.

## 6. Plan, and where optimising stops
| Round | Work | Done when |
|---|---|---|
| 1. Everything ends | `ENDS`, `unfinished`; big pieces finish as rest or rubble; 24 real bodies; overhangs, gaps, vanishing pieces | Titan replay: sim under 2 ms 20 s after impact, `unfinished` 0 |
| 2. Nothing stalls | damage as jobs, one support graph, collapse deadline | no frame over 33 ms in Titan, tower and storm scenes on the RTX 4070 |
| 3. Core and detail | sims listed by project, detail hands back to the core, drawing and memory budget | house fire under 16.7 ms; a measured run on a weak machine |
| 4. First level | M5: one block, one bank job | the user plays it from start to finish |

**Stop rule.** After round 3, performance work happens only when the level itself misses its budget. The stress scenes
stay as alarms, not as a to-do list. A new sim or bigger event must fit the core's budget as it is, or it waits.

**Risks.** Fewer real bodies may look less rich: dust, shards and rubble have to carry it, so round 1 needs a look check
with the user. Merging three support systems can bring back hanging pieces: the four tests from 2026-12-22 and
`unfinished` guard that.
