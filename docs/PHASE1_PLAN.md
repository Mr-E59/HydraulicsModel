# Phase 1 plan: Rust core engine to D0

**Goal:** a Rust hydraulic engine whose results are bit-identical to the pinned EPANET C oracle (D0) on every case in `corpus/cases.json`. It must also pause and resume without changing a single bit, build for WebAssembly, and use memory-friendly data layouts from day one.

**Who does what:** planning and review happen in the claude.ai project "Hydrolic modeling". Coding happens in Claude Code against this repository. Claude Code: read `CLAUDE.md` first; this file is your work order.

**Done means** all of the following:
1. `hm dump` produces, for every case, the same `run_hash` as `results/manifest.json`. That covers every array, every step, warning codes, the timeline and the expected errors.
2. Save → restore → continue reproduces the uninterrupted run hash for every case, at several pause points.
3. `hm-core` builds for `wasm32-unknown-unknown`, and the portable (soft-libm) mode gives the same run hash natively and under WASM.
4. No allocation inside a time step.
5. `hm` writes EPANET's binary output file (`.out`) byte for byte as the oracle does, for every case (M10).
6. `hm check` runs all of the above locally with one command. (GitHub CI is deferred by the owner, 3 Dec 2026; add it later.)

---

## 1. Architecture

### Crates (Cargo workspace)

| crate | role | depends on |
|---|---|---|
| `hm-core` | Model, setup, solver, time stepping, controls, rules, state. No file or OS access, no threads. Builds for wasm32. | `hm-math` |
| `hm-math` | The `Libm` trait: `pow`, `log`, `exp`, etc. `SystemLibm` (std, i.e. glibc on Linux; needed for D0) and `SoftLibm` (the `libm` crate; D1+ and WASM). | `libm` |
| `hm-inp` | `.inp` importer → `Model`. The default and reference importer. | `hm-core` |
| `hm-oracle-format` | Read and write the `.eor` format (docs/ORACLE_FORMAT.md). Extracted from `tools/oracle-diff` so both sides share one implementation. | — |
| `hm-cli` | The `hm` binary: `run`, `dump` (writes `.eor`), `pause`/`resume`, `bench`. | all |
| `hm-wasm` | wasm-bindgen API: load a model from text, step, read results, save/restore state. | `hm-core`, `hm-inp` |
| `tools/oracle-diff` | Existing; switch it to `hm-oracle-format`. | |

Rust 2024 edition, stable toolchain pinned in `rust-toolchain.toml`. `#![forbid(unsafe_code)]` in `hm-core` until a measured need appears.

### The four kinds of data

Pause/resume, Parareal and threading all get simple if the data is split by lifetime from the start:

| kind | what | mutability |
|---|---|---|
| `Model` | the network as imported: components, patterns, curves, controls, rules, options, times; in EPANET's internal units | immutable after import |
| `Prepared` | values derived once from the Model: unit-converted coefficients, adjacency, node ordering, sparse structure (symbolic factorisation) | immutable during a run |
| `State` | **every value that one time step reads and an earlier step wrote**: heads, flows, statuses, settings, tank volumes, times, control and rule timers, energy accumulators, iteration carry-overs | changes each step; serialisable |
| `Workspace` | scratch buffers: matrix values, P/Y coefficients, factor storage | overwritten each step; **never** carries information to the next step |

Rule: if a value is read at step k+1 and was written at step k, it belongs in `State`, not `Workspace`. The pause/resume test enforces this. (In the Parareal prototype, a restart that missed one hidden value drifted 0.09 ft.)

### Memory layout (optimised from the start)

- **Struct of arrays.** One `Vec<f64>` per node field and per link field, indexed by the same 0-based order as EPANET: junctions first, then tanks and reservoirs; links in input order. Never `Vec<Node>` of fat structs in hot code.
- **Subsets get compact index lists plus dense parameter arrays.** For example `pump_link: Vec<u32>` with `pump_curve_a/b/c: Vec<f64>`. Valves and tanks work the same way, so a pass over pumps touches only pump data.
- **Hot/cold split.** IDs, comments, tags, raw curve and pattern text, and report options live in a cold `ModelMeta`. Hot loops never touch strings or hash maps; ID lookup happens only at import.
- **u32 indices** throughout; adjacency in CSR form (offsets plus targets), built once in `Prepared`.
- **Sparse matrix** in EPANET's compressed column layout (`XLNZ`/`NZSUB`/`LNZ`, plus `Ndx` link→coefficient and `Row` node→row maps). It is already compact; keep it.
- **Split each solver pass into two kinds of work:**
  1. *Independent per-item work* (link coefficients P and Y, friction factors, pump and valve coefficients). Each link's result depends only on that link, so these loops may be reordered, grouped by link type, vectorised and later threaded without changing any bits.
  2. *Order-dependent accumulation* (assembling `Aii`, `Aij`, `F`; flow-balance sums; any reduction). These run sequentially in **exactly EPANET's order** (link index order for the matrix scatter), because float addition order changes results.
- **Zero allocation per step.** Every buffer is sized in `Prepared` or `Workspace::new`. A test with a counting global allocator asserts 0 allocations across N steps for every corpus case.
- Measure, don't guess: `hm bench` reports ms/step and peak memory on BWSN2 1-s, L-TOWN 1-s and the 57k grid, next to EPANET C. Phase 1 records the baseline; Phase 2 optimises.

### Import architecture

- `hm-core` exposes `Model` plus a `ModelBuilder` that validates and canonicalises. Importers produce a `Model` and never touch solver code.
- `trait ModelSource { fn load(&self, input: &[u8]) -> Result<Model, ImportError>; }`. `.inp` is the default and reference implementation. Later importers (EPANET JSON, GIS/GeoJSON, vendor formats) go behind the same trait in their own crates (Phase 5).
- `ImportError` carries the EPANET error code (200-series), section, line and message, so the expected-error cases match the code EPANET returns.
- D0 covers valid inputs and the corpus error cases. For the parser bugs found in the code review (`[MIXING]` before the last junction, `J1 CONCEN` with no value, tank with diameter 0 plus a volume curve), the new parser does the correct thing and documents the difference in `docs/EPANET_ISSUES.md`. None of these affect the corpus.

### Pause and resume

- `Simulation::save_state() -> StateBlob` and `Simulation::restore(&Model, StateBlob)`.
- The blob format is versioned and little-endian, with a header (format version, model hash, engine version, determinism mode) and a checksum. It holds raw f64 bits, never text.
- CLI: `hm run X.inp --pause-at 43200 --save s.hms`, then `hm resume X.inp s.hms --dump out.eor`.
- The same mechanism later gives Parareal window starts (Phase 3) and checkpoints for long runs.

### Determinism modes

| mode | libm | target | expected bits |
|---|---|---|---|
| `D0` (default on Linux x86-64) | system (glibc) | native | identical to the EPANET oracle |
| `D1+` / portable | `SoftLibm` (`libm` crate) | native and wasm32 | identical across OSes, CPUs and WASM; **not** identical to EPANET |

All transcendental calls go through `hm-math`, one call site per EPANET call site; never call `f64::powf` directly in `hm-core`. The dump header records the mode.

---

## 2. Milestones

Work follows `docs/BRANCHING.md`: each piece of work goes on its own `feature/m<N>-…` (or `fix/`, `chore/`, …) branch from `dev`, through a pull request into `dev`. A milestone is promoted `dev` → `test` when its gate is met, and `test` → `main` (tagged `v0.<N>.0`) by the owner after full verification. Gates are checked with `oracle-diff` or the manifest, never by eye.

### M1 — Scaffold and the Rust side of the oracle format
- Create the workspace and crates above, `rust-toolchain.toml` and `hm-oracle-format`; switch `tools/oracle-diff` to it.
- `hm dump` writes `.eor` v1 with the same array registry (names, kinds, dtypes, lengths, order) and the same hash chain. Unit-test that `hm-oracle-format` reproduces the hashes of existing reference dumps.
- `hm check`: runs the engine on every case and compares run hashes with `results/manifest.json`. It only reports in M1, while the engine is still empty. Locally also: `cargo fmt --check`, `cargo clippy`, `cargo test`, and a `wasm32-unknown-unknown` build of `hm-core` (`rustup target add wasm32-unknown-unknown`).
- *Deferred (owner, 3 Dec 2026):* GitHub Actions CI. When it is added, use `ubuntu-24.04` (matches the reference) and run `tools/setup.sh` plus `hm check`; add a `windows-latest` build for the portable mode in M8.
- A `Dockerfile` for the reference platform (fallback for machines that are not on it; see §5).
- `docs/STATUS.md`: a milestone checklist and a per-case D0 table, updated by each pull request into `dev`.

### M2 — Model dump in the oracle, and the `.inp` importer
- **Oracle extension (C, read-only):** `epanet-oracle --level model` writes JSON with every float as hex bits. It covers the network as EPANET holds it after `EN_open` and after `EN_openH`: node and link parameters in internal units, derived coefficients (pipe resistance R, minor loss Km after conversion, pump curve coefficients, tank area, Vmin and Vmax), patterns, curves, controls, rules (parsed form), times, options, unit factors, plus the sparse structures (`Order`, `Row`, `Ndx`, `XLNZ`, `NZSUB`, `LNZ`, `Ncoeffs`). Adding this does not change existing `.eor` hashes; `verify_reference.sh` proves it.
- **`hm-inp`:** every section EPANET 2.3 reads, matching EPANET's parsing rules:
  - tokenizer and comment handling as in EPANET;
  - numbers via Rust `parse::<f64>`, which rounds correctly like glibc `strtod`, but reject what `getfloat` rejects (hex, inf, nan, trailing characters);
  - times as in `hour()`;
  - unit conversion in EPANET's exact operation order.
- **Gate:** `hm model-dump` matches the oracle model dump bit for bit on every corpus network. Both EXNET cases fail with codes 200 and 233.

### M3 — Sparse setup (ordering and symbolic factorisation)
- Port the adjacency build, node reordering (`genmmd.c`, multiple minimum degree; about 1,000 lines) and symbolic factorisation **exactly**. Ties in the ordering change float results, so "a good ordering" is not enough.
- The C setup takes 12 s on the 57k grid. The Rust version may use faster data structures (the marker-array approach measured 5× in the study), **as long as the resulting arrays are identical**.
- **Gate:** `Order`, `Row`, `Ndx`, `XLNZ`, `NZSUB`, `LNZ` identical to the model dump on every network; setup time recorded.

### M4 — Single-period solve (GGA)
- Port, keeping EPANET's floating-point order:
  - head-loss coefficients: Hazen-Williams; Darcy-Weisbach (laminar, Swamee-Jain, transition interpolation); Chezy-Manning;
  - minor losses;
  - pumps: constant HP, power function, three-point and multi-point curves, speed;
  - all valves: PRV, PSV, PBV, FCV, TCV, GPV, PCV;
  - check valves;
  - emitters, pressure-driven demand, leakage (`leakage.c`);
  - matrix assembly, `linsolve` (numeric Cholesky in EPANET's loop order), `newflows`, relaxation and damping, convergence tests (accuracy, head error, flow change), status checks (`valvestatus`, `linkstatus`, `pswitch`, `CheckFreq`/`MaxCheck`), extra trials and the unbalanced handling;
  - flow balance.
- **Gate:** for step 0 of every case, the Newton iterations are identical (`--level iter`: P, Y, Aii, Aij, F, flows, heads, statuses at every stage), and the snapshot cases (`ky12_snapshot`, `nw_model_snapshot`, `grid57460`) match the manifest.

### M5 — Extended period: time steps, patterns, tanks, simple controls, energy
- Pattern and demand-multiplier evaluation.
- Tank level integration and limits.
- The time-step rule: hydraulic step, pattern and report boundaries, tank fill and drain times, control times.
- Simple controls: timer, clock time, tank level, node pressure.
- Pump energy accounting: every field of `PumpEnergy` in the dump.
- Warning codes from `runH`, and the `EN_settimeparam` behaviour for API overrides (`docs/EPANET_ISSUES.md`).
- **Gate:** every case without rules matches the manifest. That includes all 1-s cases on rule-free networks, and the timeline (`t`, `tstep`) step for step.

### M6 — Rules
- Rule parser (premises, AND/OR, THEN/ELSE actions, priorities) and evaluation on the rule step, including clock time, time of day, tank and node conditions, link status and setting, and EPANET's action conflict resolution.
- **Gate:** every case in `corpus/cases.json` (25 since 8 Dec 2026) matches the manifest. **This is D0.**

### M7 — Pause and resume
- `State` and `StateBlob` as in §1. Audit every EPANET global that hydraulics writes during a run, and classify each one as `State` or `Workspace`.
- **Gate:** for every case, pause at about 25%, 50% and 90% of the steps, at the step right after the first control or rule action, and (for 1-s cases) mid-hour. Each restored run's hash equals the manifest. Also check that a blob saved by one binary restores in another (CLI to WASM in M8).

### M8 — WASM and portable mode
- `SoftLibm` path; `--mode portable` in the CLI.
- `hm-wasm` with a minimal API: `load_inp(text)`, `step()`, `heads()`, `flows()`, `save_state()`, `restore_state()`.
- **Gate:** for every quick-tier case, the portable native run hash equals the portable WASM run hash (run WASM under wasmtime or node locally). Record the portable hashes in `results/manifest-portable.json`. No relaxed-SIMD or FMA in WASM builds.

### M9 — Baseline numbers and hardening
- `hm bench` baseline vs EPANET C (ms/step, iterations/step, peak RSS) on BWSN2 1-s, L-TOWN 1-s, KY12 1-s and the grid. Commit as `results/bench-baseline.json`.
- Allocation test across the corpus.
- Differential fuzzing of the importer against the oracle: mutated corpus `.inp` files; the error codes, or the model dump, must agree.
- Update docs: architecture, the state format and the WASM API.

### M10 — EPANET-compatible output files
Owner decision (10 Dec 2026): results come out as they do from EPANET. Report Timestep controls the volume, as in EPANET; on BWSN2 a year of `.out` is about 6 GB at 1-h reporting, 24 GB at 15 min, 350 GB at 1 min and 21 TB at 1 s.
- **Binary output file (`.out`):** port `output.c`: the prolog, the per-period node and link results at each reporting time (Report Start, then every Report Timestep) as 4-byte floats, the energy section and the epilog. Quality is not run, so the quality fields hold what EPANET writes when quality is off. Write it while the run goes (streaming, no allocation per step), and keep it working across pause and resume.
- **Text report (`.rpt`):** port the `report.c` parts that hydraulics-only runs use: the `[REPORT]` options (nodes, links, status, summary, energy, fields and limits). Status-report text that EPANET writes during a run (`writehydstat`, `writeruleaction`) comes from the same code paths the engine already mirrors.
- **Oracle:** add an option to the harness that also writes EPANET's own `.out` and `.rpt` for a case. Harness code only; the oracle's compiler flags stay as they are (`oracle/Makefile`).
- **Gate:** for every case in `corpus/cases.json`, hm's `.out` is byte-identical to the oracle's, and its `.rpt` is identical apart from the lines with the run's date and time. Add one feature network whose `[REPORT]` section uses non-default options. Also check that a run paused and resumed writes the same `.out` as an uninterrupted run.
- **Order:** after M8; it can run alongside M9.

Rough size: about 10,500 lines of EPANET C (hydraulics, input, rules, sparse, leakage, flow balance) become an estimated 9,000–12,000 lines of Rust plus tests. M4 and M6 are the largest milestones.

---

## 3. How to work (Claude Code)

**Loop for every port step:**
1. Port one function or group, keeping EPANET's operation order (write `a*b + c` exactly as C does, never `mul_add`; keep the same temporaries where rounding could differ).
2. `cargo test`, then `hm dump` on the quick tier, then compare with the manifest.
3. On a mismatch:
   - `oracle-diff diff ref.eor hm.eor` gives the first divergent step and arrays.
   - Re-run both sides with `--level full --from-step k --to-step k` to see the elements.
   - Then with `--level iter` to see which Newton iteration and stage diverged first.
   - Fix the code at that point; never widen a tolerance.
4. Small commits (`<type>(<scope>): <summary>`), one topic per branch, a pull request into `dev`, and `docs/STATUS.md` updated (see `docs/BRANCHING.md`).

**Commands:**
```bash
oracle/fetch_epanet.sh && corpus/fetch_corpus.sh && make -C oracle   # once
tools/verify_reference.sh quick                                      # reference still reproducible
cargo run --release -p hm-cli -- check --tier quick                 # added in M1
tools/check.sh                                                       # every merge gate at once (M1)
```
`hm check` (added in M1) runs every case and compares run hashes with the manifest directly, so pass/fail needs no C build. The C oracle is only needed for drill-down.

**Never:**
- change `oracle/Makefile` flags or the pinned commits;
- regenerate `results/manifest.json` (only `verify_reference.sh` writes it, and only when the oracle deliberately changes, explained in the PR);
- use `mul_add`, fast-math, float atomics or parallel float reductions;
- call libm directly from `hm-core`.

**Risks to watch:**

| risk | mitigation |
|---|---|
| Compilers rewrite `pow` (e.g. GCC turns `pow(x, 2.0)` into `x*x` at -O2; LLVM does too) | Both rewrites are exact. Still, check each of the 11 `pow` and 3 `log` call sites with iteration dumps in M4. |
| Hidden state breaks pause/resume | The §1 classification rule plus the M7 tests at many pause points. |
| Ordering ties in `genmmd` | Exact port, gated on integer array equality in M3. |
| Status checks amplify 1-ULP differences | That is why the gate is exact. Use the iteration drill-down. |
| Rule and control timing corner cases | 1-s cases with 100 rules on BWSN2, plus the coverage network. |
| D0 checks on the Windows dev machine | Use Claude Code on the web or WSL2 Ubuntu 24.04 (§5); `tools/setup.sh` refuses to call results authoritative on a different toolchain. Docker is the fallback. |

---

## 4. Owner decisions (2 Dec 2026)

1. **Development machine:** Windows 11 on an Intel i7-11370H (Tiger Lake, 4 cores / 8 threads, AVX2, AVX-512, FMA).
2. **Naming:** the crate prefix `hm-` and the binary name `hm` are approved.
3. **Networks:** use public networks only. No private networks will be added. The corpus stays as it is (EPANET examples plus the KIOS benchmark collection, fetched by pinned commit). Further public networks may be added the same way, with a pinned source and a SHA-256.

### Owner decisions (10 Dec 2026)

4. **Demands:** as in EPANET: base demand × pattern, changing every Pattern Timestep. There is no separate source of 1-s demands. A 1-s Pattern Timestep works as in EPANET, if wanted.
5. **Outputs:** as in EPANET: the binary `.out` file and the `.rpt` report at each Report Timestep (milestone M10).
6. **Runs:** one run at a time, as in EPANET. Running many scenarios side by side is a later option.
7. **Team and timeline:** one owner, no deadline. This is a research project: a modern, upgraded hydraulic engine and tools. Correctness against EPANET comes first, then the research improvements (Phase 2 onwards).

## 5. Development environment (Windows 11)

D0 needs the reference platform: x86-64 Linux with glibc. Native Windows builds use Microsoft's C runtime maths library, whose `pow`/`log` results differ from glibc's, so a native Windows `hm` can reach the portable mode (D1+) but never D0. Therefore:

- **Claude Code on the web (current choice, 3 Dec 2026):** sessions run in an Anthropic cloud Linux sandbox. The Phase 0 sandbox was Ubuntu 24.04.5, gcc 13.3.0, glibc 2.39 on x86-64, which is exactly the reference platform. Every session starts from a fresh clone, so run `tools/setup.sh` first. It fetches EPANET and the networks, builds the oracle and `oracle-diff`, checks the toolchain, and confirms the reference still reproduces (exit 2 if the toolchain differs). Commit and push before a session ends: anything not pushed is lost.
- **WSL2 with Ubuntu 24.04 (for local work on Windows).** It ships gcc 13.3 and glibc 2.39, the same as the reference build, so D0 checks run locally with exact results.
  - Install once from PowerShell: `wsl --install -d Ubuntu-24.04`.
  - Inside Ubuntu: `sudo apt install build-essential git python3 patch`, then rustup.
- **Keep the clone on the Linux filesystem** (e.g. `~/src/HydraulicsModel`), not under `/mnt/c/...`. Builds and file access across the Windows mount are many times slower, and they also affect timing.
- **Run Claude Code inside the WSL2 Ubuntu shell** in that folder, so its builds, tests and `oracle-diff` runs use the reference toolchain. Editors on Windows can open the folder through `\\wsl$\Ubuntu-24.04\...` or VS Code's WSL extension.
- **Authority for D0:** a machine on which `tools/setup.sh --full` reports READY. That is a cloud session or WSL2 today, and an `ubuntu-24.04` CI runner once CI exists. The Dockerfile from M1 is a fallback.
- **Native Windows (MSVC) builds** can only reach the portable mode (D1+); checking them is part of M8.
- **Benchmarks on this laptop CPU:** run on mains power, in Windows' high-performance power mode, with other heavy apps closed. Repeat each run at least 5 times and report the median, because laptop boost clocks and thermal limits vary from run to run. Record the CPU, the power mode and the WSL2 kernel in `results/bench-*.json`. Cloud-session timings are not comparable with laptop timings (the Phase 0 sandbox had 2 cores).
