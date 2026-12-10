# Status

Update this file in every milestone PR or commit series. Newest first in the log.

## Milestones (docs/PHASE1_PLAN.md)

| milestone | status | gate |
|---|---|---|
| Phase 0: oracle, corpus, tools | done (1 Dec 2026) | reference reproducible: rerun, -O0, -O3, native without contraction, and the instrumented build all identical on 23/23 cases |
| M1: workspace, `.eor` writer, `hm check` | **done**, merged into `dev` (PR #2, 7 Dec 2026) | met: `hm-oracle-format` re-encodes every quick-tier and error-case reference dump byte for byte with manifest run hashes (hashes, full and iter levels); `hm check` runs and reports 0/8 match, 8 not run, 0 regressions |
| M2: model dump + `.inp` importer | **done**, merged into `dev` (PR #4, 7 Dec 2026) | met: `hm model-dump` equals the oracle's `open` stage (docs/MODEL_DUMP.md) bit for bit on all 23 cases; EXNET fails with 200 and 233 |
| M3: sparse setup | **done**, merged into `dev` (PR #5, 8 Dec 2026) | met: `Order`, `Row`, `Ndx`, `XLNZ`, `NZSUB`, `LNZ`, adjacency lists, pump curve fits and curve types equal the oracle's `openh` stage on all 23 cases; `openh_error` equal; set-up time recorded below |
| M4: single-period GGA | **done**, merged into `dev` (PRs #7, #9, #10, 8 Dec 2026) | met: step-0 Newton iterations identical; the single-step cases match the manifest |
| M5: extended period | **done**, merged into `dev` (PR #11, 8 Dec 2026) | met: all 38 cases without rules match the manifest (every step, the timeline, warning codes, energy and flow balance), 1-s cases included; the 9 cases with rules wait for M6 |
| M6: rules (= D0) | **done**, merged into `dev` (PR #12, 9 Dec 2026) | met: **D0** — all 48 cases match the manifest (run hash, steps, last code), 1-s and full-tier cases included |
| M7: pause/resume | **done**, merged into `dev` (PR #14, 10 Dec 2026) | met: `hm check --tier full --resume` pauses all 49 cases at up to 7 points each (25/50/90 % of the steps, the first status or setting change and the step after it, the first setting change, mid-hour); all 226 resumed runs, each restored into a freshly opened engine with a scrambled workspace, reproduce the manifest's run hash, steps and last code. Blob format and audit: docs/STATE_FORMAT.md. CLI→WASM restore is M8. |
| M8: WASM + portable mode | **done on `feature/m8-wasm-portable`** (10 Dec 2026), awaiting merge into `dev` | met: on all 49 cases (the plan asks for the quick tier), native `--mode portable` and WASM under node give the same steps, run hash and last code, recorded in `results/manifest-portable.json`. In both directions (native → WASM, WASM → native), 82 state blobs restore on the other side and reproduce the run. The module imports nothing and declares no SIMD or relaxed-SIMD. API: docs/WASM_API.md |
| M9: baseline + hardening | **next** | benchmarks recorded, zero allocations per step |
| M10: EPANET output files | — (added 10 Dec 2026, owner decision) | `.out` byte-identical to the oracle's on every case; `.rpt` identical apart from date and time lines |

## D0 per case

Filled in from M4 on (`hm check` output): `match`, `differs at step k`, or `—`.

| case | status |
|---|---|
| all 49 cases (error cases included) | match, and every paused-and-resumed run matches too; listed in `results/d0-baseline.json` |

## Set-up time (M3)

`EN_openH` work only (validation, ordering, symbolic factorisation), median of 3, Claude Code cloud sandbox (4 vCPU, 7 Dec 2026). C: the pinned oracle library with the reference flags; hm: `cargo run --release -p hm-cli --example setup_time -- FILE.inp`.

| network | C `EN_openH` | hm `Prepared::new` | coefficients |
|---|---|---|---|
| GRID57460 | 12.15 s | 1.03 s | 676,036 |
| BWSN2 | 0.008 s | 0.005 s | 25,153 |
| PacificCity | 0.005 s | 0.005 s | 19,598 |
| L-TOWN | < 0.001 s | < 0.001 s | 1,833 |

The speed-up on the grid comes from one change that keeps the arrays identical: EPANET's `linked()` list scans during symbolic factorisation are replaced by a stamped marker array.

## M4 plan (steps, each gated before the next)

1. **Initial state** (done, 8 Dec 2026): link resistance R, node leakage coefficients (`Prepared`), `State::init` (`openhyd`'s initial flows plus `inithyd`). Gate: the `inith` stage of the model dump, all cases.
2. **Newton iterations of step 0** (done, 8 Dec 2026): `demands()`, `controls()`, head-loss and matrix coefficients (H-W, D-W, C-M, minor losses, pumps, valves, emitters, PDA, leakage), `linsolve`, `newflows`, convergence tests, status checks. Gate (`crates/hm-cli/tests/newton_gate.rs`): the `--level iter` records of step 0 (P, Y, Aii, Aij, F, Xflow, flows, heads, statuses at every stage), 945 records over all cases, identical.
   - **Not covered by any corpus case** (so unverified): the Chezy-Manning formula (head loss and R), and the `HEADERROR` and `FLOWCHANGE` convergence limits. Close with a small feature network in its own `chore/` PR before M5. Whether step 0 reaches rarer branches (e.g. `badvalve` on an ill-conditioned matrix) is not measured; coverage tooling is not installed in the sandbox.
3. **Step outputs and snapshot cases** (done, 8 Dec 2026): warning codes (`writehydwarn`: last applicable check wins, 3 never returned, pump warning 4 includes XFLOW and negative flow, DDA sets `DeficientNodes`), the halt flag, `writehydstat`'s effect on `OldStatus` (see EPANET_ISSUES), pump energy (`getenergy` with the speed correction `pow(1/speed, 0.1)` through `Libm`, review of PR #9; `addenergy`), the flow balance, and `nexthyd` for the end of a run. `hm dump` runs the engine through `DumpSource`, including `--level iter` (identical to the oracle's iteration records under `oracle-diff`). Gate: the four single-step cases match the manifest and are in the D0 baseline (6/45 with the EXNET error cases).
   - Energy and flow-balance arithmetic is not visible in any single-step dump (they are updated by `nextH`, after the step is captured); the manifest first checks it from step 1 on (M5).
   - Multi-step cases stop cleanly with "not implemented" at the first `nextH` that must advance time (`timestep()`, M5); `hm dump` then exits 3 and leaves no partial file.

## Notes for M2 and later

- The engine plugs into `hm dump`/`hm check` by implementing `hm_cli::dump::DumpSource` (counts, IDs, open codes, `run_h`, `step_array`, `next_h`) and returning it from `hm_cli::engine::open`. The dump loop already mirrors the oracle's; `crates/hm-cli/tests/replay.rs` proves it with replayed oracle dumps.
- `engine::import` applies `--set` time parameters as `EN_settimeparam` does; option settings (`EN_setoption`: TRIALS, ACCURACY, ...) are not implemented yet (the corpus uses none) and report "not implemented".
- `Prepared` holds the sparse structures 1-based, as EPANET does, so that the Cholesky port (M4) can follow EPANET's loops index for index. Patterns and curves are flattened (`pattern_start`/`pattern_factor`, `curve_start`/`curve_x`/`curve_y`) for streaming lookups.
- Done before M4 (review of PR #4): `corpus/networks/coverage_dw_si.inp` adds SI/kPa units, Darcy-Weisbach with a roughness correlation, minor losses on most pipes and valves, emitters, leakage, a volume-curve tank, PDA with active deficits and curve-fitted pumps as cases `coverage_dw` and `coverage_dw_1s` (quick tier). The manifest gained the two cases; the 23 earlier ones are unchanged.
- `EN_openH` also runs `initlinkflow` for every link; that is initial state (M4, the `inith` stage), not part of `Prepared`.
- A failed open reports EPANET's counts, array registry and IDs, as the oracle's header does (fixed after the review of #11/#12): after an input error, the counts `readdata` reached and no IDs (all zero after a `netsize` failure); after an `EN_openH` error, the model's counts and IDs with `coeffs` 0. `crates/hm-cli/tests/error_dump_gate.rs` compares every expected-error case with the oracle at file level (header minus the build fields, then every record byte for byte), so `oracle-diff diff` now compares these dumps instead of reporting "different networks".
- `hm dump --level iter` needs the solver's iteration hook (M4); it exits with code 3 until then.
- When a case first matches, `hm check` (and so `tools/check.sh`) **fails** until it is in the baseline: run `hm check --update-baseline` and commit `results/d0-baseline.json` in the same PR.
- M4 watch item (review of PR #2): LLVM may rewrite `pow` with a literal exponent (2.0 → `x*x`, maybe 0.5 → `sqrt`). Check every constant-exponent `pow` call site against the oracle with `--level iter`.

## Log

- 2026-12-10: M8 on `feature/m8-wasm-portable`:
  - **Model hash (review of #14):** now a canonical byte encoding of every model field (`model/canon.rs`, exhaustive destructuring) instead of the `Debug` text, so it no longer depends on rustc or on field names. Blob format version 2; a test pins the hash of one model.
  - **`hm_core::Simulation`** (model, prepared data, state, workspace, mode, libm choice). The engine driver and dump loop moved from hm-cli to the new OS-free crate `hm-run`, re-exported under the old paths, so CLI and WASM run the same code. The dump loop is a steppable `Dumper`.
  - **`hm-wasm`:** `Session` with `load_inp`, `step`, `heads`, `flows`, `save_state`, `restore_state` and `finish` (`.eor` bytes), exported to JavaScript through two byte buffers, with no imports and no `unsafe` blocks; `tools/wasm/hm.mjs` wraps it. Docs: docs/WASM_API.md.
  - **Gate:** `tools/wasm/portable_check.mjs`, in tools/check.sh. All 49 cases: native portable = WASM; 82 blob crossings, native → WASM and WASM → native, all reproduce the run. Portable hashes are recorded in `results/manifest-portable.json`; only the three error cases equal their D0 hash, because soft-libm `pow` differs from glibc's in the last bits. A 1-ULP change to `pow` in WASM only fails every case it reaches. The full tier takes about 2¼ min.
  - **Not done:** a native Windows (MSVC) build checked against the portable manifest. It needs the owner's laptop: build `hm` there, then run `node tools/wasm/portable_check.mjs`.
- 2026-12-10: M7 on `feature/m7-pause-resume`:
  - **State blob** (`hm_core::state::blob`, docs/STATE_FORMAT.md): versioned little-endian layout with mode, engine version, a model hash (FNV-1a over the model's exact `Debug` text, so the `--set` values count), every `State` field as raw bits, an opaque caller extension and an FNV-1a checksum. Restore checks all of these and every array length. The API is `State::save` / `State::restore`; the `Simulation` wrapper from the plan comes with the WASM API (M8).
  - **Audit** of EPANET's run-time globals (table in docs/STATE_FORMAT.md): every value a step reads from an earlier one is in `State`, because the solver gets `Model` and `Prepared` read-only. The dead field `State::hydstep` (never read or written) was removed.
  - **Dumps across a pause:** the `.eor` header gains an optional `resume` field (the hash chain before the pause), so `hm resume` writes the rest of a run whose end record has the whole run's hash. New commands `hm run --pause-at T --save F` and `hm resume --state F`.
  - **Gate:** `hm check --resume` (now in tools/check.sh). The quick tier gives 158 resumed runs, the full tier 226; all match. The CLI round trip in separate processes (`tests/state_blob.rs`) gives the manifest hash for Net1 and Net3.
  - **Mutations:** restoring each field from `State::init` instead of the blob breaks the gate for 14 fields. Nine are equivalent by construction (rewritten before read, or constant), as docs/STATE_FORMAT.md explains. `link_r` was not caught at first, because every PCV in the corpus has a minor loss of 0, so PCV settings have no hydraulic effect (`LINK VPCV 20 AT TIME 12` in `valves_all.inp` changes nothing). `corpus/networks/features/pcv_control.inp` (case `feat_pcv_control`, quick) closes that gap: manifest additions only, the 48 entries unchanged, 49/49 identical on every build variant. With it the `link_r` mutation fails.
  - Also fixed during the gate: pause points are not picked for cases that fail at open.
- 2026-12-10: `fix/m6-error-dump-header`: error-case dumps carry EPANET's header (counts, step-array registry, IDs). The importer's `ImportError` now carries `NetworkSizes`. New gate `error_dump_gate.rs` on the 3 expected-error cases; mutations dropping the IDs or miscounting junctions each fail it.
- 2026-12-09: M6 on `feature/m6-rules`: `ruletimestep` and `checkrules` (`solver/rules.rs`, a literal port of rules.c's run-time part): premises with AND short-circuit and OR only rescuing a false result, TIME/CLOCKTIME interval tests, the asymmetric 0.001 tolerance, the action list (earlier rule keeps a link on equal priority), and `takeactions` counting only real changes. All 47 existing cases match (**D0**). Mutation runs showed that no case tied priorities or hit the `<=`/`>=` tolerance at exactly the boundary, so `corpus/networks/features/rules_ties_tolerance.inp` adds case `feat_rules_ties_tolerance` (manifest: additions only, the 47 entries unchanged; reproduces on all build variants). With it, flipping the tie-break, making `<=` or `>=` symmetric, and evaluating OR always each break at least one case; reordering actions within a rule is equivalent (each action touches its own link). 48/48 match.
- 2026-12-08: M5 on `feature/m5-extended-period`: `timestep()` (pattern, report and duration boundaries, tank fill/drain times with C's `ROUND`, control times), `tanklevels`/`tankgrade`, and `nexthyd` for every step (energy for the step, flow balance, clock, report time). All 38 rule-free cases match the manifest on the first run (baseline 38/47); the 9 cases with rules stop cleanly until M6. Mutations of the fill-time rounding, the energy accumulation and the report-time advance each break 5 to 15 cases.
- 2026-12-08: Review of #10 (planning chat): end-to-end check on 229 random snapshot networks found that on error 110 EPANET runs writehydstat()'s state effect unconditionally (via writehyderr()); 33 networks differed in OldStatus only. Fixed in `hydsolve`; `hm check` now also counts a run-time error (code > 100) for expected-error cases. Two cases added (`feat_random_cm_flowchange`, `feat_ill_conditioned_110`), 47 in total; manifest regenerated (the 45 existing entries unchanged); both match, so the D0 baseline is 8/47.
- 2026-12-08: M4 step 3 on `feature/m4-step0-outputs`: warnings, halt flag, `writehydstat`'s `OldStatus` side effect (new quirk; `[REPORT] STATUS` is now part of the model and the model dump), pump energy and flow balance, end-of-run `nexthyd`, the engine behind `hm dump`/`hm check` including `--level iter`. The four single-step cases match the manifest (baseline: 6/45). **M4 gate met.**
- 2026-12-08: M4 step 2 on `feature/m4-newton-step0`: the step solver (`runhyd` up to `hydsolve`: demands, controls, all coefficient types, `linsolve`, flow updates, convergence and status checks) ported; link R and pump coefficients moved to `State` (PCV controls and custom pumps change them). Gate: step-0 `--level iter` records identical on all 45 cases (945 records). Coverage gap: C-M, `HEADERROR`, `FLOWCHANGE`.
- 2026-12-08: M4 step 1 on `feature/m4-single-period-gga`: `Prepared` gains link resistance and node leakage coefficients, `State::init` gives the initial hydraulic state; the gate compares the `inith` stage on all 23 cases (identical; also checked by hand on `coverage_dw`). Oracle model dump fixed to write node leakage for junctions only (it read past EPANET's `Leakage` array); `verify_reference.sh full` unchanged.
- 2026-12-08: Feature networks added from the planning chat (`chore/m4-feature-networks`): 18 networks in `corpus/networks/features/` and 20 new cases (45 total), covering every valve and pump type, energy, warnings 2/4/5/6 and halting, isolation, timing and rules quirks, and all 11 flow units. Manifest regenerated (additions only: the 25 existing entries are identical, `.eor` checksums included); all 45 reproduce across rerun, -O0, -O3, native-no-FMA and instrumented builds. The M2/M3 model gate passes on all 45. New EPANET quirks recorded in docs/EPANET_ISSUES.md.
- 2026-12-08: `chore/m4-coverage-network`: second coverage network, two new quick-tier cases (25 in total); manifest regenerated with `verify_reference.sh full` (all variants pass; existing 23 entries unchanged). The importer and set-up gate passes on it, and now catches the minor-loss reordering the M2 gate missed.
- 2026-12-07: M3 on `feature/m3-sparse-setup`: `Prepared` (validation and pump curve fits, literal ports of `genmmd` and `createsparse`, flattened patterns and curves); `hm model-dump` writes the `openh` stage; the gate compares `open` and `openh` on all 23 cases (identical). Set-up on GRID57460: 1.0 s (C: 12.1 s).
- 2026-12-07: PRs #2 (M1), #3 (review follow-ups) and #4 (M2) reviewed in the planning chat and squash-merged into `dev`. Independent checks: oracle `.eor` files byte-identical on 23/23 after the oracle change; model dumps 0 differences over ~1.9M values on BWSN2_r100, L-TOWN 1-s, coverage and GRID57460; 30 truncated inputs give EPANET's error codes, no panics.
- 2026-12-05: M2 on `feature/m2-model-dump-and-inp`: oracle `--level model` (open/openh/inith JSON snapshots; `.eor` hashes proven unchanged by `verify_reference.sh full`), `Model` as struct of arrays, a literal port of EPANET's `.inp` reader, `hm model-dump`, gate test over all 23 cases (bit-identical), EXNET cases matching in `hm check` and added to the D0 baseline.
- 2026-12-05: Review follow-ups to PR #2 on `chore/m1-review-followups`: `hm check` also fails on matches missing from the D0 baseline; `hm-math` comment on glibc pow accuracy corrected; Docker base image pinned by digest (amd64, checked: READY, all gates pass).
- 2026-12-04: M1 on `feature/m1-workspace-scaffold`: Cargo workspace (`hm-core`, `hm-math`, `hm-inp`, `hm-oracle-format`, `hm-cli`, `hm-wasm`, `oracle-diff`), rustc pinned to 1.97.0, clippy bans `mul_add` and direct transcendentals, `hm-oracle-format` shared by `oracle-diff` and `hm dump`, `hm check` with a D0 baseline, `tools/check.sh` (all gates), Dockerfile (built and checked: READY, all gates pass). `oracle-diff` now builds to `target/release/oracle-diff`.
- 2026-12-03: Added importable GitHub rulesets (`.github/rulesets/`) for `main`/`test` and `dev`.
- 2026-12-03: Branching strategy adopted (`docs/BRANCHING.md`): `main` = releases, `test` = verification, `dev` = integration and default branch, work on named short-lived branches. `dev` and `test` were created from `main`.
- 2026-12-03: CI deferred by the owner; local `hm check` and `tools/setup.sh` are the gates for now. Coding moves to Claude Code on the web.
- 2026-12-01: Phase 0 complete; Phase 1 plan written.
