# Status

Update this file in every milestone PR or commit series. Newest first in the log.

## Milestones (docs/PHASE1_PLAN.md)

| milestone | status | gate |
|---|---|---|
| Phase 0: oracle, corpus, tools | done (1 Dec 2026) | reference reproducible: rerun, -O0, -O3, native without contraction, and the instrumented build all identical on 23/23 cases |
| M1: workspace, `.eor` writer, `hm check` | **next** | `hm-oracle-format` reproduces reference dump hashes; `hm check` runs and reports |
| M2: model dump + `.inp` importer | — | model dump bit-identical on every network; EXNET errors 200/233 |
| M3: sparse setup | — | ordering and symbolic arrays identical |
| M4: single-period GGA | — | step-0 Newton iterations identical; snapshot cases match |
| M5: extended period | — | all rule-free cases match |
| M6: rules (= D0) | — | all 23 cases match |
| M7: pause/resume | — | restored runs match at every pause point |
| M8: WASM + portable mode | — | native portable = WASM hashes |
| M9: baseline + hardening | — | benchmarks recorded, zero allocations per step |

## D0 per case

Filled in from M4 on (`hm check` output): `match`, `differs at step k`, or `—`.

| case | status |
|---|---|
| all 23 | — |

## Log

- 2026-12-03: Added importable GitHub rulesets (`.github/rulesets/`) for `main`/`test` and `dev`.
- 2026-12-03: Branching strategy adopted (`docs/BRANCHING.md`): `main` = releases, `test` = verification, `dev` = integration and default branch, work on named short-lived branches. `dev` and `test` were created from `main`.
- 2026-12-03: CI deferred by the owner; local `hm check` and `tools/setup.sh` are the gates for now. Coding moves to Claude Code on the web.
- 2026-12-01: Phase 0 complete; Phase 1 plan written.
