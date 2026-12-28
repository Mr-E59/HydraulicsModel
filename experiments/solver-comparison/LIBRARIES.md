# Would a library such as Intel MKL help?

25 Dec 2026, oneMKL 2026.3.0, Intel Xeon 2.1 GHz with AVX-512, 2 cores. Code: `mkl-bench/bench.c`; numbers: `results/mkl/solve.csv` and the tables below. MKL was timed on its own, on the saved matrices, not inside the engine.

## Sparse solver (PARDISO), factorisation plus solve, ms, one thread

| | L-TOWN | KY12 | BWSN2 | GRID57460 |
|---|---|---|---|---|
| hm today | 0.022 | 0.062 | 0.51 | 45.0 |
| hm, exact-order schedule (same bits as today) | 0.017 | 0.053 | 0.39 | 25.3 |
| MKL, best ordering (minimum degree) | 0.27 | 0.77 | 4.3 | 14.1 |

Medians of 5 runs. The grid's 45.0 is too high (scratch engine, see `VERSUS_EPANET.md`). With 2 threads and METIS ordering MKL takes 0.17, 0.48, 2.6 and 10.3 ms; on the grid, minimum degree gives 9.2 ms. Real networks give a very sparse factor (2 to 3 entries per junction; the grid has about 25), so MKL's block methods have nothing to work on.

## Vector `pow`, ns per value (14,822 values, one thread)

| glibc | our vector pow | MKL default (AVX-512) | MKL, AVX2 mode | MKL, compatible mode |
|---|---|---|---|---|
| 13 | 5.3 | 1.9 | 3.8 | 9.7 |

"Ours" is a C port of the AVX2 version. MKL's high-accuracy setting is used; the results are correct to 2e-16.

## Same bits?

| MKL setting | 1 or 2 threads | AVX-512 or AVX2 CPU (simulated) |
|---|---|---|
| default | differ on KY12, BWSN2, GRID57460 | differ on all four |
| `MKL_CBWR=AVX2` | same | same; Intel documents it for Intel CPUs only |
| `MKL_CBWR=COMPATIBLE` | same | same |

4 runs per setting and network, solution vectors compared by hash. In compatible mode the grid takes 19.6 ms with minimum degree, and 2 threads didn't help there. Intel promises same bits only for a fixed thread count, so the match between 1 and 2 threads is an observation. No MKL setting gives EPANET's bits, and a new MKL version may change them (not tested).

## Conclusion

Not worth it for real networks. On a dense grid MKL's solver is 1.8x faster than our best, 1.3x in compatible mode. Estimated whole step there: 24 ms (default) or 30 ms (compatible), against 28 ms measured for loop flows, which need no library. MKL is closed source, x86 only and has no WebAssembly build.
