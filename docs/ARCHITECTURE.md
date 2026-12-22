# Architecture (as built, end of Phase 1)

docs/PHASE1_PLAN.md §1 is the plan; this is what exists. hm is a Rust port of EPANET 2.3's hydraulics (pinned commit 57d8bd8). Every case in `corpus/cases.json` is bit-identical to the C reference (D0), as are EPANET's own output files (M10).

## Crates

| crate | role | OS access |
|---|---|---|
| `hm-math` | The `Libm` trait: `SystemLibm` (glibc, D0) and `SoftLibm` (the pinned `libm` crate, portable mode and WASM). | none |
| `hm-core` | Model, set-up (`Prepared`), state, solver, time stepping, controls, rules, `Simulation`, the state blob, run events, the observer hook and commands (M11). `forbid(unsafe_code)`. | none (builds for wasm32) |
| `hm-inp` | The `.inp` importer, a literal port of EPANET's parser (counting pass, sections, rules, unit conversion), including its error messages. | none |
| `hm-oracle-format` | Reads and writes `.eor` dumps and their hash chain (docs/ORACLE_FORMAT.md). | none |
| `hm-output` | EPANET's `.out` (`output.c`) and `.rpt` (`report.c`), written as the run goes, to any `Write + Seek`. | none |
| `hm-run` | The engine driver: imports with the oracle's `--set` overrides, runs, and streams the dump loop (`Dumper`), with pause/resume. | none |
| `hm-stream` | Watching a run (M11): subscriptions, preallocated snapshot rings (display = pull, record = lossless), Arrow encoding (record batches, catalog, IPC streams), the `.eor` recorder, units (metric by default on the interfaces; `units.rs`). The pinned Arrow crates live here only. | threads, clock; no files |
| `hm-capi` | The public C API (M12): `include/hm.h`, `cdylib`/`staticlib`; its Rust layer (session, zero-copy Arrow export) is shared by hm-py (docs/BINDINGS.md). | files (`hm_open_file`), threads |
| `hm-py` | The Python package `hm` (M12): PyO3, `abi3`, Arrow PyCapsule Interface and buffer protocol; no NumPy. | threads |
| `hm-cli` | The `hm` command: `dump`, `run`/`resume`, `replay`, `check`, `bench`, `model-dump`. Files, timing, the corpus gates. | yes |
| `hm-wasm` | The WASM API (`Session`): exports with no imports and no `unsafe` blocks (docs/WASM_API.md); subscriptions as `Float64Array` views (M12). | none |
| `tools/oracle-diff` | Compares two `.eor` dumps and finds the first divergence. | yes |

The C side is `oracle/`: the pinned EPANET library with fixed flags, plus three harnesses:
- `epanet-oracle` writes dumps, model dumps and EPANET's own files;
- `epanet-oracle-iter` is the instrumented build with Newton-iteration records;
- `epanet-bench` does timing only.

## Data by lifetime

| type | what | changes |
|---|---|---|
| `Model` | the network as imported: struct of arrays per object kind, patterns, curves, controls, rules, options, report options | never during a step (the solver gets `&Model`); commands change it between steps (docs/COMMANDS.md) |
| `Prepared` | what `EN_openH` derives: pump fits, curve types, minimum-degree ordering, symbolic factorisation (CSR), adjacency, flattened patterns and curves | never during a step (`&Prepared`); pattern and curve commands update the flattened copies |
| `State` | everything a step reads that an earlier step wrote: heads, flows, statuses, settings, tank volumes, PCV resistance, pump coefficients, energy, flow balance, clock | every step; serialisable (docs/STATE_FORMAT.md) |
| `Workspace` | scratch for one solve: matrix, factor, right-hand side, temporaries, the rules' action list | overwritten; allocated once, scrambled on restore to prove nothing carries over |

**Allocation:** a step allocates nothing (`tests/alloc_per_step.rs`, every corpus case to its end). All buffers are sized at set-up.

## A step

`Simulation::run_h` (`EN_runH`) runs these in order:
1. demands;
2. simple controls;
3. Newton iterations, each one:
   - coefficient assembly;
   - Cholesky factorisation and solve (`linsolve`);
   - flow update;
   - valve and link status checks;
   - convergence;
4. the step's status effects;
5. the warning code.

`Simulation::next_h` (`EN_nextH`) runs these:
1. pump energy;
2. the time step: tank fill/drain, control and rule times; rules are evaluated on their own step, moving tank levels;
3. energy and flow-balance accounting;
4. the clock.

The floating-point operation order is EPANET's wherever a value is exported or decides a branch: no FMA, no reassociation, transcendentals through `Libm` (docs/DETERMINISM.md).

**Observers and commands (M11):** a `StepObserver` attached to a `Simulation` gets a read-only `StepView` after every `run_h` and `next_h`, and every run event; `Simulation::apply` takes a `Command` between `next_h` and `run_h` and logs it. docs/INTEGRATION.md §10 and docs/COMMANDS.md.

**Run events:** `RunLog` receives a `Copy` event at each point where EPANET writes report text (actions, trials, status changes, warnings). The `.rpt` writer formats them. `NoLog` leaves the hydraulics untouched.

## Outputs and checks

| artefact | written by | checked against | gate |
|---|---|---|---|
| `.eor` dump (hash chain of every step array) | `hm-run` `Dumper` | `results/manifest.json` (oracle run hashes) | `hm check` (D0) |
| model dump (JSON, hex floats) | `hm model-dump` | `epanet-oracle --level model` | `tests/model_gate.rs`, `tests/importer_fuzz.rs` |
| Newton iterations | `--level iter` | `epanet-oracle-iter` | `tests/newton_gate.rs` |
| `.out`, `.rpt` | `hm-output` | `epanet-oracle --epanet-files` | `hm check --epanet-files` |
| state blob | `State::save` | resumed run = uninterrupted run | `hm check --resume`, `tests/state_blob.rs` |
| recorded stream (`hm-stream`) | `--observe` | the manifest's run hashes, rebuilt from the stream | `hm check --observe` |
| bindings (M12) | C example, Python package, WASM subscriptions | the manifest's run hashes; the full dump; native portable | `tests/c_example.rs`, `tools/py_matrix.sh`, `portable_check.mjs` |
| commanded runs | `--commands` | `epanet-oracle --commands` (`EN_set*`) | `hm check` (commanded cases), `tests/command_fuzz.rs` |
| portable mode | `SoftLibm`, native and WASM | `results/manifest-portable.json` | `tools/wasm/portable_check.mjs` |

`tools/check.sh` runs all of them; docs/STATUS.md lists the current numbers.

## Performance

See docs/BENCHMARKS.md. A step takes between 0.69× and 0.97× EPANET's time on the benchmark networks, set-up is 11× faster on the 57k-pipe grid, and a step never allocates. Threads, SIMD across independent items and GPU solvers are Phase 2+; they must keep the floating-point order (docs/DETERMINISM.md).
