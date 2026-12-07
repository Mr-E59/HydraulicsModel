# Status

Update this file in every milestone PR or commit series. Newest first in the log.

## Milestones (docs/PHASE1_PLAN.md)

| milestone | status | gate |
|---|---|---|
| Phase 0: oracle, corpus, tools | done (1 Dec 2026) | reference reproducible: rerun, -O0, -O3, native without contraction, and the instrumented build all identical on 23/23 cases |
| M1: workspace, `.eor` writer, `hm check` | **done**, merged into `dev` (PR #2, 7 Dec 2026) | met: `hm-oracle-format` re-encodes every quick-tier and error-case reference dump byte for byte with manifest run hashes (hashes, full and iter levels); `hm check` runs and reports 0/8 match, 8 not run, 0 regressions |
| M2: model dump + `.inp` importer | **done**, merged into `dev` (PR #4, 7 Dec 2026) | met: `hm model-dump` equals the oracle's `open` stage (docs/MODEL_DUMP.md) bit for bit on all 23 cases; EXNET fails with 200 and 233 |
| M3: sparse setup | **next** | ordering and symbolic arrays identical |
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
| exnet_raw | match (error 200 at input) |
| exnet_fixed | match (error 233 when hydraulics open) |
| other 21 | — (not run until the solver exists, M4) |

## Notes for M2 and later

- The engine plugs into `hm dump`/`hm check` by implementing `hm_cli::dump::DumpSource` (counts, IDs, open codes, `run_h`, `step_array`, `next_h`) and returning it from `hm_cli::engine::open`. The dump loop already mirrors the oracle's; `crates/hm-cli/tests/replay.rs` proves it with replayed oracle dumps.
- `engine::import` applies `--set` time parameters as `EN_settimeparam` does; option settings (`EN_setoption`: TRIALS, ACCURACY, ...) are not implemented yet (the corpus uses none) and report "not implemented".
- `openh_error` from `hm` covers only the unlinked-junction check (233). M3 ports the rest of `EN_openH`: `validateproject` (curves, pumps, tanks, valves; it also fills in the pump curve parameters, see the `openh` stage) and `createsparse`.
- A failed open must still report EPANET's counts and IDs (the EXNET cases have 1894 nodes in the oracle header) so that `oracle-diff diff` does not report "different networks". `hm check` compares only codes and hashes, so it already matches both EXNET cases through `FailedOpen`.
- `hm dump --level iter` needs the solver's iteration hook (M4); it exits with code 3 until then.
- When a case first matches, `hm check` (and so `tools/check.sh`) **fails** until it is in the baseline: run `hm check --update-baseline` and commit `results/d0-baseline.json` in the same PR.
- M4 watch item (review of PR #2): LLVM may rewrite `pow` with a literal exponent (2.0 → `x*x`, maybe 0.5 → `sqrt`). Check every constant-exponent `pow` call site against the oracle with `--level iter`.

## Log

- 2026-12-07: PRs #2 (M1), #3 (review follow-ups) and #4 (M2) reviewed in the planning chat and squash-merged into `dev`. Independent checks: oracle `.eor` files byte-identical on 23/23 after the oracle change; model dumps 0 differences over ~1.9M values on BWSN2_r100, L-TOWN 1-s, coverage and GRID57460; 30 truncated inputs give EPANET's error codes, no panics.
- 2026-12-05: M2 on `feature/m2-model-dump-and-inp`: oracle `--level model` (open/openh/inith JSON snapshots; `.eor` hashes proven unchanged by `verify_reference.sh full`), `Model` as struct of arrays, a literal port of EPANET's `.inp` reader, `hm model-dump`, gate test over all 23 cases (bit-identical), EXNET cases matching in `hm check` and added to the D0 baseline.
- 2026-12-05: Review follow-ups to PR #2 on `chore/m1-review-followups`: `hm check` also fails on matches missing from the D0 baseline; `hm-math` comment on glibc pow accuracy corrected; Docker base image pinned by digest (amd64, checked: READY, all gates pass).
- 2026-12-04: M1 on `feature/m1-workspace-scaffold`: Cargo workspace (`hm-core`, `hm-math`, `hm-inp`, `hm-oracle-format`, `hm-cli`, `hm-wasm`, `oracle-diff`), rustc pinned to 1.97.0, clippy bans `mul_add` and direct transcendentals, `hm-oracle-format` shared by `oracle-diff` and `hm dump`, `hm check` with a D0 baseline, `tools/check.sh` (all gates), Dockerfile (built and checked: READY, all gates pass). `oracle-diff` now builds to `target/release/oracle-diff`.
- 2026-12-03: Added importable GitHub rulesets (`.github/rulesets/`) for `main`/`test` and `dev`.
- 2026-12-03: Branching strategy adopted (`docs/BRANCHING.md`): `main` = releases, `test` = verification, `dev` = integration and default branch, work on named short-lived branches. `dev` and `test` were created from `main`.
- 2026-12-03: CI deferred by the owner; local `hm check` and `tools/setup.sh` are the gates for now. Coding moves to Claude Code on the web.
- 2026-12-01: Phase 0 complete; Phase 1 plan written.
