# HydraulicsModel

A Rust rewrite of the EPANET hydraulic engine (working name during Phase 0: epanet-next), aimed at year-long runs at 1-second steps on networks of 10k+ nodes with rules, and at deterministic results.

**Phase 0 (this commit): the reference oracle.** Before any Rust engine code exists, this repo pins what "correct" means: a fixed EPANET C build that dumps its full solver state at every hydraulic step, a corpus of test cases, and tools that report the first point where two runs differ.

## Quick start

```bash
oracle/fetch_epanet.sh            # EPANET at the pinned commit 57d8bd8
corpus/fetch_corpus.sh            # external networks, verified by SHA-256
make -C oracle                    # build/epanet-oracle and build/epanet-oracle-iter
tools/verify_reference.sh full    # reference + 5 comparison builds over every case (~4 min)
```

Requirements: gcc, make, patch, git, python3, cargo. The reference platform is x86-64 Linux with glibc. Results on other platforms belong to determinism levels D1+/D3, not D0.

## The Rust engine (Phase 1)

```bash
tools/setup.sh                    # every fresh clone: EPANET, corpus, oracle builds; must print READY
tools/check.sh                    # the merge gate: fmt, clippy, tests, wasm32 build, hm check
target/release/hm check           # run the corpus with the engine, compare run hashes with results/manifest.json
target/release/hm dump --inp X.inp --out x.eor [--set HYDSTEP=1] [--level full]   # same options as the oracle
target/release/hm model-dump --inp X.inp --out x.json           # the imported model, as oracle --level model writes it
```

Work order: `docs/PHASE1_PLAN.md`; progress: `docs/STATUS.md`. Docker fallback for machines that are not the reference platform: `docker build -t hydraulicsmodel . && docker run --rm -v "$PWD":/src hydraulicsmodel`.

## Layout

| path | what |
|---|---|
| `oracle/fetch_epanet.sh` | fetches OWA EPANET at the pinned commit |
| `oracle/patches/iter-hook.patch` | three read-only hook calls inside `hydsolve()` for per-Newton-iteration dumps |
| `oracle/src/oracle.c` | the dump tool: runs a case, writes `.eor` |
| `oracle/Makefile` | pinned flags `-O2 -ffp-contract=off -fno-fast-math -fexcess-precision=standard`; `BUILD=` and `PIN_FLAGS=` override for comparison builds |
| `corpus/cases.json` | the reference cases (network, overrides, tier, expected errors) |
| `corpus/networks/` | vendored networks (EPANET examples, MIT; our coverage network) |
| `corpus/fetch_corpus.sh` | external networks at a pinned commit, SHA-256 checked, plus derived variants |
| `Cargo.toml`, `rust-toolchain.toml`, `clippy.toml` | Rust workspace; pinned rustc 1.97.0; clippy bans `mul_add` and direct transcendental calls |
| `crates/hm-core` | engine core: model, setup, solver, state (no I/O; builds for wasm32) |
| `crates/hm-math` | `Libm` trait: system libm (D0) or soft libm (portable/WASM) |
| `crates/hm-inp` | `.inp` importer: a literal port of EPANET's reader |
| `crates/hm-oracle-format` | read/write `.eor` v1; shared by `oracle-diff` and `hm` |
| `crates/hm-cli` | the `hm` command: `dump`, `check` |
| `crates/hm-wasm` | WebAssembly API (M8) |
| `tools/check.sh` | the merge gate in one command |
| `results/d0-baseline.json` | cases that match D0; `hm check` fails if one stops matching |
| `Dockerfile` | the reference platform (Ubuntu 24.04, gcc 13.3.0, glibc 2.39) as a fallback |
| `tools/run_cases.py` | runs cases with any oracle build, writes a manifest, compares manifests |
| `tools/oracle-diff/` | Rust: `info`, `verify`, `diff` (exact or with tolerances); built to `target/release/oracle-diff` |
| `tools/verify_reference.sh` | the full determinism matrix |
| `results/manifest.json` | reference run hashes for every case |
| `results/determinism-matrix.json` | outcome of the build-variant checks |
| `docs/` | `ORACLE_FORMAT.md`, `DETERMINISM.md`, `EPANET_ISSUES.md` |

## Using the oracle

```bash
# hashes of every array at every step (default; small)
oracle/build/epanet-oracle --inp corpus/networks/Net3.inp --out net3.eor

# override times/options after opening (seconds)
oracle/build/epanet-oracle --inp X.inp --out x.eor --set HYDSTEP=1 --set RULESTEP=1 --set DURATION=3600

# full arrays for steps 100..110
oracle/build/epanet-oracle --inp X.inp --out x.eor --level full --from-step 100 --to-step 110

# every Newton iteration of step 100 (instrumented build)
oracle/build/epanet-oracle-iter --inp X.inp --out x.eor --level iter --from-step 100 --to-step 100

# also EPANET's own report and binary output: x.rpt, x.out (M10)
oracle/build/epanet-oracle --inp X.inp --out x.eor --epanet-files x
```

`hm dump` takes the same options, plus `--epanet-out FILE.out` and `--epanet-rpt FILE.rpt` for EPANET's files written by `hm` (docs/EPANET_OUTPUT.md).

## Finding a divergence

```bash
target/release/oracle-diff diff ref.eor other.eor
#   step 412 (t=412 s): FIRST DIVERGENCE in NodeHead, LinkFlow ...
# rerun both sides with --level full --from-step 412 --to-step 412 for element detail
#   (node/link ID, both values, abs/rel difference, ULPs),
# then --level iter to see which Newton iteration and stage first differs.
oracle-diff diff a.eor b.eor --rtol 1e-9 --atol 1e-9   # tolerance mode for D2/D3
```

## Status

- Reference reproducible: reruns, -O0, -O3, `-march=native` without contraction, and the instrumented build are all bit-identical on every case. Reruns give byte-identical dump files.
- The negative control (`-O2 -march=native`, FMA allowed) differs on every runnable case, so the check detects a one-flag change.
- Next: Phase 1, the Rust core engine, gated on `oracle-diff` reporting bit-identical on the whole corpus (D0).
