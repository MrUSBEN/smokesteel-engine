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
