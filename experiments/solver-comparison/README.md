# Solver comparison (exploratory)

Parked here on `exp/p2-solver-comparison` (owner, 24 Dec 2026). **Never merged**; the owner will revise it later. The purpose is to understand how performance differs between solving approaches. The write-up is `docs/SOLVER_OPTIONS.md` (issue #57).

| path | what it is |
|---|---|
| `engine-instrumentation.patch` | timers, the technique switches (`solver/fast.rs`) and public internals for `hm-core`; not applied on this branch |
| `examples/prof.rs` | time per solver phase |
| `examples/alt.rs` | the methods compared on the same steps; `RWC=1` runs the inertia and water-hammer tests, `DUMP=file` writes the matrix |
| `examples/dt.rs` | effect of the hydraulic step |
| `ACCURACY.md`, `examples/tol.rs`, `examples/floor.rs`, `results/accuracy/` | analysis 1: how exact today's GGA is at each accuracy setting |
| `TECHNIQUES.md`, `examples/long.rs`, `examples/branch.rs`, `results/long-runs/` | analysis 2: techniques in long runs with real switching |
| `DETERMINISM_TESTS.md`, `results/determinism/` | analysis 3: vector width, threads, pause/resume, compiler and CPU type (`long.rs` with `LANES`, `THREADS`, `SPLIT`, `PAUSE`, `CTRL`) |
| `SPEED_AGAINST_ERROR.md`, `results/final/` | analysis 4: every technique in one chart, loop flows included (`solver/loops.rs` in the patch; technique letter `c` in `long.rs`). **Start here for the conclusions.** |
| `LIBRARIES.md`, `mkl-bench/`, `results/mkl/` | Intel MKL's sparse solver and vector pow against ours |
| `VERSUS_EPANET.md`, `results/epanet/` | speed against EPANET at 1-s, 5-min and 1-h steps, and a correction to the earlier grid gain |
| `TRIMMED_AND_CALMER.md`, `results/trim-calm/` | analysis 5: a bit-identical trimmed step, and switching that no longer gets stuck (`solver/trim.rs`; `examples/trace.rs` prints every trial). **Fastest results so far.** |
| `faer-bench/`, `orderings.py` | sparse libraries and orderings on the dumped matrices |
| `results/` | raw output of the runs |
| `figures/`, `plot.py` | the graphs; `plot.py` draws all except `accuracy_setting.png`, `techniques_long_runs.png` , `determinism_tests.png` and `speed_against_error.png` |

## Run it again

After `tools/setup.sh`, from the repository root, on a scratch copy or a branch you will throw away:

```
git apply experiments/solver-comparison/engine-instrumentation.patch
cp experiments/solver-comparison/examples/*.rs crates/hm-cli/examples/
cargo build --release -p hm-cli --examples
N=corpus/networks/ext
target/release/examples/prof $N/BWSN2.inp 3600 1 hold      # or persec
target/release/examples/alt  $N/BWSN2.inp hold 200
target/release/examples/dt   $N/BWSN2.inp 24
```

`hold` is the network's own demands; `persec` redraws every junction's demand each second (±20%). `REUSE=1` turns on head-loss reuse in `prof`.

## Known limits

- Valve and pump statuses are fixed in `alt.rs`, and active PRVs and PSVs are a fixed head loss.
- Keeping an old factor with CG breaks down on BWSN2.
- On the grid, vector `pow` and the precomputed factorisation were not run.
- `prof.rs`, and so `results/phases.txt`, labels times `us`; the values are ms.
- Not saved as raw output: the grid with changing demands, the sparse-library timings and the orderings. Their numbers are only in the write-up.
- The code is unpolished and x86-64 only.
