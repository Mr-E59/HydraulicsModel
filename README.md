# HydraulicsModel (`hm`)

A Rust rewrite of the EPANET 2.3 hydraulic engine. It is built for long runs (a year at 1-second steps) on large networks (10k+ nodes) with rules, and for results you can reproduce bit for bit.

**Version 0.13.0**, the first release (CHANGELOG.md). Hydraulics only: there is no water quality yet.

## The guarantee: D0

On the reference platform, `hm` is **bit-identical** to a pinned build of EPANET's C code (OWA EPANET at commit `57d8bd8`, built with fixed flags in `oracle/`): every exported array, at every hydraulic step, of every case in the corpus.

- **Corpus:** 63 cases in `corpus/cases.json`. They include EPANET's examples, BWSN2, L-TOWN, a 57k-pipe grid, 1-second runs, rules, every valve type, pumps with energy, PDA and leakage, and runs with commands.
- **Exported arrays:** heads, demands, flows, settings, statuses, tank volumes, pump energy, solver scalars and the flow balance.
- **What is checked:**
  - **Run hashes.** Each case's run hash (a hash chain over those arrays) is in `results/manifest.json`. `hm check` must reproduce it, and so must every run paused, saved and resumed at several points.
  - **EPANET's files.** `.out` matches byte for byte; `.rpt` matches except for its date lines.
  - **Commanded runs** (EPANET `EN_set*` equivalents between steps) match the oracle making the same calls.
- **Divergences:** `oracle-diff` reports the first array, element and Newton iteration where two runs differ.

The contract and its levels are in docs/DETERMINISM.md; the engine's design is in docs/ARCHITECTURE.md.

## Quick start

Requirements: x86-64 Linux, gcc, make, patch, git, python3, and rustup (the toolchain, rustc 1.97.0, is pinned in `rust-toolchain.toml`).

```bash
tools/setup.sh
```

This fetches EPANET at the pinned commit and the external networks, builds the oracle and `oracle-diff`, and checks that the reference reproduces. It must print `READY`. Exit 2 means this machine is not the reference platform.

```bash
cargo build --release -p hm-cli
```

```bash
target/release/hm check
```

This runs the quick tier and compares every run hash with `results/manifest.json`. `--tier full` adds the large networks; `--resume` also pauses and resumes every case.

```bash
target/release/hm summary --inp corpus/networks/Net1.inp
```

This prints the run hash and the run's extremes, in metric units.

```bash
target/release/hm run --inp corpus/networks/Net1.inp --pause-at 43200 --save net1.hms
```

```bash
target/release/hm resume --inp corpus/networks/Net1.inp --state net1.hms --out net1.eor
```

These two commands pause a run, save its complete state, and continue it from the blob. The resumed run gives the same run hash as an uninterrupted one.

```bash
target/release/hm replay --inp corpus/networks/Net1.inp --commands corpus/commands/net1.cmd
```

This reruns a recorded command log (docs/COMMANDS.md).

```bash
target/release/hm dump --inp X.inp --out x.eor --epanet-out x.out --epanet-rpt x.rpt
```

This writes the `.eor` dump (the same options as the oracle: `--set HYDSTEP=1`, `--level full`, ...) and EPANET's own `.out` and `.rpt` files.

`tools/check.sh` runs every merge gate. It needs node, uv, network access to PyPI and npm, and a C compiler. `hm` without arguments prints the usage of every command.

## Using hm from other code

The engine core takes a validated in-memory model and has no I/O. You watch a run through **subscriptions**, which copy chosen results into preallocated ring buffers at each step and hand them over as **Apache Arrow** columns. Floating-point columns are handed over without a copy. You steer a run with **commands** between steps. Commands are logged, and the log replays bit for bit.

### C API

`crates/hm-capi`, header `include/hm.h`. It provides sessions (open, step, run, pause from any thread, commands, save and restore) and subscriptions. Snapshots are exported through the Arrow C Data Interface and C Stream Interface. No Arrow library is needed to build.

```bash
cargo build --release -p hm-capi
```

```bash
cc -I crates/hm-capi/include prog.c target/release/libhm_capi.a -lpthread -ldl -lm
```

Reference and example program: docs/BINDINGS.md.

### Python

`crates/hm-py`, the package `hm`. It is one `abi3` wheel for Python 3.11 and later, and it **needs no NumPy**: columns come as Arrow PyCapsule objects and through the buffer protocol. NumPy, PyArrow, Polars and pandas read them without a copy if you have them. It is tested with NumPy 1.26, NumPy 2.x and without NumPy.

```bash
uvx --from 'maturin>=1.9,<2' maturin build --release -m crates/hm-py/Cargo.toml -o target/wheels
```

```python
import hm
sim = hm.Simulation("corpus/networks/Net1.inp", track_hash=True)
sub = sim.subscribe(fields=["head", "flow"], delivery="record", callback=lambda s: print(s.step))
sim.run()
print(sim.run_hash())
```

Reference: docs/BINDINGS.md.

### WebAssembly

`crates/hm-wasm` builds for `wasm32-unknown-unknown`, imports nothing, and has subscriptions with `Float64Array` views. It runs the portable mode (see "Determinism levels" below).

```bash
cargo build --release --target wasm32-unknown-unknown -p hm-wasm
```

A JavaScript wrapper is in `tools/wasm/hm.mjs`. Reference: docs/WASM_API.md and docs/BINDINGS.md.

### hm-serve (experimental)

`plugins/hm-serve` is an IPC server, built only on the C API. It speaks JSON control messages and Arrow IPC data over WebSocket (localhost), Unix sockets and Windows named pipes. It comes with a pure-Python client and a browser page.

**It is experimental.** It works and passes its gates, but its design is under review. Its protocol, transports and multi-client model may change or be removed, and it is not covered by this release's guarantees. For stable use, call hm in-process (C, Python, WASM). Details: docs/IPC.md.

## Units

The engine always computes in EPANET's internal units (ft, cfs), as EPANET does. `.inp`, `.out` and `.rpt` keep EPANET's behaviour: the file's own units, and GPM when an `.inp` file names none.

hm's own interfaces **default to metric**. That covers the C API, Python, WASM, subscriptions, command values and `hm summary`:
- flow in L/s (or `LPM`, `MLD`, `CMH`, `CMD`, `CMS`);
- head and lengths in m, velocity in m/s, diameters in mm.

Two other unit systems are options:
- `model`: the `.inp` file's units, exactly as `EN_get*` returns them;
- `internal`: the engine's values, bit for bit as in the `.eor` dump.

Command values given in metric are converted to model units before they are applied, and the log stores what was applied (docs/INTEGRATION.md §5a, docs/BINDINGS.md "Units").

## Reference platform and determinism levels

The reference platform is **x86-64 Linux, Ubuntu 24.04, gcc 13.3, glibc 2.39**, with rustc 1.97.0. There:
- the oracle is built with `-O2 -ffp-contract=off -fno-fast-math`;
- hm uses glibc's `pow`, `log` and `exp`, as EPANET does.

`Dockerfile` reproduces this platform on other machines.

| level | meaning | status in 0.13.0 |
|---|---|---|
| **D0** | bit-identical to the pinned EPANET build on the reference platform | **met** on all 63 corpus cases, resumed runs and commanded runs included |
| **D1** | same build, same machine: identical for any thread count, lane width or run order | holds by construction (hm steps serially; there is no parallel stepping yet) |
| **D1+** (portable mode) | identical across CPUs and operating systems, using a pinned software libm instead of glibc | `--mode portable` natively and WASM give identical results on every case (`results/manifest-portable.json`), and state blobs move between them. It has not yet been checked on other operating systems or CPUs. Portable run hashes equal D0's on 5 of the 63 cases only, because the software `pow` differs from glibc's in the last bits. |
| D2, D3 | GPU, or other EPANET builds, within stated tolerances | not started |

The determinism rules: no fused multiply-add, no fast-math, float sums in EPANET's order, and transcendentals from a fixed implementation (docs/DETERMINISM.md). D0 results from a machine other than the reference platform do not count.

## Known limits

- **Hydraulics only.** There is no water quality (chemicals, age, source tracing) yet.
- **Bindings are built and tested on x86-64 Linux only.** That covers the C API, the Python wheel and hm-serve. The WASM module is portable by nature. A native Windows (MSVC) build has not been checked, and hm-serve's named pipe compiles for Windows but has not been run.
- **Commands cover a subset of `EN_set*`:**
  - link status and setting;
  - base demand and demand pattern;
  - tank level, emitter coefficient;
  - pattern values and existing curve points.

  Each matches EPANET's codes and side effects. Other `EN_set*` calls (adding elements, controls, options) are not supported (docs/COMMANDS.md).
- **Live and streamed runs step serially.** Parallel-in-time (Parareal) batch runs are planned, not built.
- **WASM runs the portable mode (D1+), not D0.** Its results equal native `--mode portable`, not EPANET's bits.
- **hm-serve is experimental** (see above).
- **Speed:** steps take 0.69–0.97× EPANET's time on the benchmark networks, and set-up is up to 11× faster (docs/BENCHMARKS.md). Year-long 1-second runs are the target; the GPU and parallel work that aims at them comes later.

## Repository layout

| path | what |
|---|---|
| `crates/hm-core` | engine core: model, set-up, solver, rules, state blobs, observers, commands (no I/O; builds for wasm32) |
| `crates/hm-inp` | `.inp` importer, a literal port of EPANET's reader |
| `crates/hm-math` | the `Libm` trait: glibc (D0) or a pinned software libm (portable, WASM) |
| `crates/hm-run`, `crates/hm-output` | the run loop behind `hm dump`; EPANET's `.out` and `.rpt` writers |
| `crates/hm-stream` | subscriptions, snapshot rings, Arrow encoding, units |
| `crates/hm-capi`, `crates/hm-py`, `crates/hm-wasm` | C API, Python package, WebAssembly build |
| `crates/hm-cli` | the `hm` command |
| `crates/hm-oracle-format`, `tools/oracle-diff` | the `.eor` dump format; finding the first divergence |
| `plugins/hm-serve` | the IPC server (experimental) |
| `oracle/` | the pinned EPANET C reference: fetch script, read-only iteration hook, dump tool, fixed build flags |
| `corpus/` | cases, networks (vendored, or fetched and SHA-256 checked) and command logs |
| `results/` | reference run hashes (`manifest.json`, `manifest-portable.json`), the D0 baseline, benchmarks |
| `tools/` | `setup.sh`, `check.sh` (every merge gate), test matrices, benchmarks |
| `docs/` | design, formats, contracts and status (`docs/STATUS.md` for where work stands) |

## Using the oracle and finding a divergence

```bash
oracle/build/epanet-oracle --inp corpus/networks/Net3.inp --out net3.eor
```

This writes the hash of every array at every step. The same options as `hm dump` apply: `--set`, `--level full`, `--from-step`, `--to-step`, `--epanet-files`, `--commands`.

```bash
target/release/oracle-diff diff ref.eor other.eor
```

This reports the first diverging step and array. Rerun both sides with `--level full` for element detail, then with `oracle/build/epanet-oracle-iter --level iter` for the Newton iteration. docs/ORACLE_FORMAT.md describes the dump format.

## Licence

MIT, like EPANET. EPANET's source is fetched at build time and is not part of this repository.
