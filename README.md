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
```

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
