# QA log

One line per `tools/qa.sh` run (newest last). Failures are listed under their run.

- 2026-12-12 — qa full: 17 passed, 5 failed, 0 notes (210 s)
  - scenario outskirts-fire-left-behind: error: unknown command `#`
  - scenario outskirts-start: error: unknown command `#`
  - scenario outskirts-walk: error: unknown command `#`
  - scenario room-start: error: unknown command `#`
  - scenario sandbox-physics: error: unknown command `#`
- 2026-12-12 — qa quick: 19 passed, 0 failed, 0 notes (84 s)
- 2026-12-12 — qa quick: 20 passed, 0 failed, 0 notes (103 s)
- 2026-12-12 — qa quick: 20 passed, 0 failed, 0 notes (82 s)
- 2026-12-12 — qa quick: 20 passed, 1 failed, 2 notes (96 s)
  - scenario outskirts-weather: error: unknown command `the`
- 2026-12-12 — qa quick: 23 passed, 0 failed, 0 notes (96 s)
- 2026-12-12 — qa quick: 25 passed, 0 failed, 0 notes (106 s)
- 2026-12-12 — qa quick: 25 passed, 0 failed, 0 notes (106 s)
- 2026-12-12 — qa full: 28 passed, 0 failed, 0 notes (238 s)
- 2026-12-12 — qa quick: 24 passed, 1 failed, 0 notes (104 s)
  - view weather-storm: mean diff 5.46, changed 0.9 % (diff-weather-storm.png; `--qa accept` if intended)
- 2026-12-12 — qa quick after play-test fixes: 24/25, weather-storm view changed on purpose (grey haze, wet sky reflections) → accepted.
- 2026-12-13 — qa quick: 25 passed, 0 failed, 0 notes (107 s)
- 2026-12-13 — qa quick: 22 passed, 3 failed, 0 notes (122 s)
  - view fog-shed: mean diff 6.49, changed 0.6 % (diff-fog-shed.png; `--qa accept` if intended)
  - perf museum: avg 13.80 ms, worst 25.17 ms (baseline 11.20 / 13.77)
  - perf outskirts-walk: avg 9.22 ms, worst 29.88 ms (baseline 7.33 / 15.51)
- 2026-12-13 — qa quick: 24 passed, 1 failed, 0 notes (108 s)
  - view fog-shed: mean diff 6.49, changed 0.6 % (diff-fog-shed.png; `--qa accept` if intended)
- 2026-12-13 — qa quick: 23 passed, 2 failed, 0 notes (133 s)
  - perf outskirts-walk: avg 14.55 ms, worst 23.48 ms (baseline 7.33 / 15.51)
  - perf outskirts-fly: avg 19.85 ms, worst 25.00 ms (baseline 11.43 / 17.74)
- 2026-12-13 — qa quick: 25 passed, 0 failed, 0 notes (106 s)
- 2026-12-13 — S1a: first quick run failed big-world perf (walk 14.6 ms: cluster scan every frame); fixed, rerun 25 passed, walk 7.46/17.24, fly 12.30/16.64.
