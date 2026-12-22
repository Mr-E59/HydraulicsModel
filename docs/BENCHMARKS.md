# Benchmarks (M9)

`hm` against the EPANET C reference on the big networks. The numbers are in `results/bench-baseline.json`.

```bash
tools/bench.py --repeat 5
```

It needs `tools/setup.sh` (for the oracle and the networks) and `cargo build --release -p hm-cli`.

## What is measured

Two programs time the same phases of a run, and neither writes dumps or result files:
- `oracle/build/epanet-bench`: the pinned EPANET library with the reference flags, the same build as `epanet-oracle`;
- `hm bench`.

The phases and figures are:

| key | phase |
|---|---|
| `open_s` | `EN_open` and the `--set` overrides, quality off (hm: the `.inp` importer) |
| `setup_s` | `EN_openH` + `EN_initH`: validation, pump fits, ordering, symbolic factorisation, initial state |
| `run_s` | the `EN_runH`/`EN_nextH` loop to the end |
| `steps`, `iterations` | hydraulic steps and Newton trials. These must be equal on both sides: the runs are the same run (D0), so `tools/bench.py` stops if they differ. |
| `peak_rss_kb` | peak resident memory of the process (`VmHWM`) |

`tools/bench.py` runs the two programs alternately, `--repeat` times each, and records medians. It also records the CPU, core count, kernel, rustc, gcc and glibc. **Timings from different machines are not comparable**: compare runs from one machine, made on mains power with other heavy work stopped (docs/PHASE1_PLAN.md §5).

## Cases

| case | network | run |
|---|---|---|
| `bwsn2_1s_1h` | BWSN2 (12,523 nodes) | 1-s steps, 1 h |
| `bwsn2_r100_1s_1h` | BWSN2 with 100 rules | 1-s steps (rule step 1 s), 1 h |
| `ltown_1s_6h` | L-TOWN (785 nodes) | 1-s steps, 6 h |
| `ky12_1s_1h` | KY12 | 1-s steps, 1 h |
| `grid57460_snapshot` | GRID57460 (57,460 pipes) | one step |
| `grid57460_1s_1min` | GRID57460 | 1-s steps, 1 min |

## Baseline (10 Dec 2026, cloud sandbox, Xeon 2.3 GHz, 4 cores)

| case | ms/step EPANET | ms/step hm | hm/EPANET | set-up EPANET | set-up hm | peak RSS EPANET / hm (MB) |
|---|---|---|---|---|---|---|
| BWSN2 1-s | 1.75 | 1.20 | 0.69 | 8 ms | 6 ms | 13.2 / 19.6 |
| BWSN2 + 100 rules 1-s | 1.72 | 1.19 | 0.69 | 8 ms | 6 ms | 13.3 / 19.7 |
| L-TOWN 1-s | 0.067 | 0.065 | 0.97 | < 1 ms | < 1 ms | 3.3 / 4.8 |
| KY12 1-s | 0.19 | 0.17 | 0.90 | 1 ms | 1 ms | 4.7 / 6.6 |
| GRID57460 snapshot | 103 | 97 | 0.94 | 12.2 s | 1.1 s | 71 / 57 |
| GRID57460 1-s | 35.5 | 33.6 | 0.95 | 12.2 s | 1.1 s | 71 / 56 |

(The table rounds `results/bench-baseline.json`, which holds the current figures.)

- **Steps:** between 0.69× and 0.97× EPANET's time (an earlier run on this branch, before the last two commits, gave 1.03× on L-TOWN and 1.01× on the grid: expect a few percent of noise between runs), with an identical sequence of floating-point operations. The 31% on BWSN2 is probably the struct-of-arrays data and the adjacency arrays in place of EPANET's linked lists; this has not been profiled. The grid's steps were 1.4× EPANET's time until M9, because of bounds checks in `linsolve`'s inner loops. Iterating zipped slices removed most of them, and the floating-point order did not change.
- **Set-up:** 11× faster on the grid, because a marker array replaces EPANET's list scans in the symbolic factorisation (M3).
- **Memory:** about 1.4× EPANET's on the small and medium networks. That is the Rust binary plus the model, prepared data and state held separately. On the grid it is 21% less, where EPANET's linked adjacency lists dominate.
- **Rules:** the 100 rules on BWSN2 cost almost nothing at a 1-s rule step.

## Observer overhead (M11, 14 Dec 2026, same sandbox)

`tools/bench_observe.py` (results in `results/bench-observe.json`): BWSN2 at 1-s steps for two hours (7,201 steps), with an `hm-stream` subscription to all heads and flows (12,527 + 14,831 values a step) read by a consumer thread in the same process.

| subscription | overhead (median of 7 runs) | single runs | gate |
|---|---|---|---|
| record: every step, lossless, ring of 8 | +1.76% | +0.88% to +2.18% | ≤ 3% |
| display: a reader that sleeps 5 ms per frame | +0.89% | +0.06% to +1.26% | ≤ 1% |

- **How it is measured.** Separate runs in this shared sandbox differ by up to 20% (other tenants), far more than the gates. So `hm bench --observe record|display` attaches and detaches the same subscription in alternate blocks of 100 steps of one run and reports the median ratio of each observed block to its unobserved neighbour (71 pairs); the script takes the median over runs. On this measure the display gate passes with little room: individual runs range up to +1.26%.
- **What it costs.** Copying 220 KB a step costs about 5 µs with warm caches and about 18 µs while the solver keeps them busy (a separate micro-benchmark), that is 1.2% of a 1.4 ms step. The first version also woke the reader thread on every step and copied every step in display mode too: +3.3% (record) and +1.0–1.5% (display).
- **What changed.** Display mode is pull: the engine copies a frame only at a boundary where the reader has asked for one, so a slow display costs a flag test on the other steps. Record mode wakes a sleeping reader once half the ring is full rather than on every step, and the condition variable is signalled only when somebody waits (no system call per step otherwise).
- No allocation per step with both subscriptions attached (`tests/alloc_per_step.rs`).
- **Metric units (16 Dec 2026, M12):** the subscription now fills the slots in metric units, the interfaces' default: one multiply per value. `tools/bench_observe.py` gives record +2.22% (runs +1.85% to +2.81%) and display +0.99% (+0.73% to +1.19%), in `results/bench-observe.json`. Within the budget, with the same thin display margin. A first version converted link flows through the generic per-element path and cost +9.1% and +2.3%. Flow, velocity and head loss now use one factor per column, and metric flow is a straight multiply like the node fields.
- **Re-measured on 15 Dec 2026 (M12)**, alternating the M11 binary (`dev`) and the M12 branch's, four runs each, same machine. M11: record +1.75% to +2.63%, display +0.77% to +1.11%. M12: record +1.86% to +2.83%, display +1.00% to +1.19%. `tools/bench_observe.py` on the M12 binary: record +2.61%, display +1.04% (median of 7). The bindings did not change the engine's side (the two binaries overlap). The solver ran faster that day (1.25 ms a step instead of 1.4 ms), so the same copy is a larger share of a step. Under that load the display figure sits at its 1% limit for both builds; the owner should know that it is not a comfortable margin. The record figure stays within 3%.

## A slow display client over IPC (M13, 16 Dec 2026, same sandbox)

Gate (docs/INTEGRATION.md §10): a slow display client costs the engine at most 1% on BWSN2. `tools/ipc_bench.py` (in `tools/ipc_check.sh`, so in `tools/check.sh`) runs BWSN2 at 1-s steps (7,201 steps) in `hm-serve`.
- **Client A** (Unix socket) drives it in blocks of 100 steps with `step {n: 100}`. Each reply carries `engine_s`, the time spent inside `hm_step`.
- **Client B** (WebSocket, attached to the same session) subscribes before every other block and unsubscribes after it: display delivery, every field of every element, metric units. It reads slowly (50 ms per record batch), so its queue is nearly always full. The server then asks the engine for a frame only when B has taken the last one.
- **The figure:** the median ratio of each block with B subscribed to the mean of its two neighbours without (35 pairs a run); the gate takes the median of 5 runs.

| variant | median | runs |
|---|---|---|
| every field, display (the gate) | **+0.76%** | −0.88% to +0.99% (`results/bench-ipc.json`) |
| every field, no events | +0.57% | −0.14% to +0.68% (3 runs) |
| heads only | −0.47% | −0.93% to −0.34% (3 runs) |
| control: the same requests, no subscription (`--control`) | −0.02% | −0.11% to +0.03% |

- The control shows that the paired figure has almost no noise floor.
- The cost grows with the size of the frames the slow client is sent: about one full snapshot of every field (several MB) per 100-step block, copied by the engine and encoded by the reader thread on another core while the solver runs.
- Within the gate, but individual runs come close to 1%, as with M11's in-process display figure. A display client that subscribes to the fields it shows costs nothing measurable.

## Not covered yet

- **The laptop:** benchmarks on the owner's Windows laptop (WSL2) are for the owner to run, with the same command.
- **Run events:** the report-event path (`RunLog`, M10) is not timed separately. `hm bench` runs without a report (`NoLog`), like `epanet-bench`, which writes its report to `/dev/null`.
