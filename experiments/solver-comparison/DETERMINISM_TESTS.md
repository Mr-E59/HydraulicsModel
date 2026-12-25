# Analysis 3: do the techniques stay deterministic?

25 Dec 2026. Every head and flow at every step was hashed and compared with the same technique's ordinary run. Networks: KY12 (a day of 1-s steps, including its branching point), L-TOWN (a day), BWSN2 (48 h of 60-s steps and short 1-s runs) and ten steps of GRID57460; steady demands, plus short runs with changing demands. Accuracy setting 1e-5. Figure: `figures/determinism_tests.png`; data: `results/determinism/`.

## Results (runs that match, bit for bit)

| technique | vector width 2, 4, 8 | 1 to 4 threads | 10 pauses and resumes | compiler settings | other CPU type |
|---|---|---|---|---|---|
| today's GGA | – | – | 4/4 | 16/16 | **0/8** |
| reuse + exact-order schedule | – | 24/24 | 4/4 | 16/16 | **0/8** |
| the same + vector pow | 14/14 | 21/21 | 4/4 | 14/14 | **5/7** |
| the same, in portable mode | 14/14 | 14/14 | 4/4 | 14/14 | 7/7 |
| adaptive step, its memory saved | – | – | 3/3 | – | – |
| adaptive step, its memory lost | – | – | **0/3** | – | – |
| sums split into 2 to 4 groups (wrong on purpose) | – | **0/24** | – | – | – |

"–" = not applicable or not run. Portable mode ran with 1 to 3 threads. The LDL schedule also passed its 4 pause tests. An immediate repeat of today's GGA matched 8 of 8 times.

## Findings

1. **D0 depends on the CPU, and so does EPANET.** glibc picks its `pow` code by CPU type. With FMA and AVX2 hidden (`GLIBC_TUNABLES=glibc.cpu.hwcaps=-FMA,-AVX2,-FMA4`), the EPANET oracle's own run hash changes on L-TOWN and KY12. hm in D0 mode follows it exactly. So D0 holds on any one machine, but a stored reference hash fits only CPUs of the same kind. docs/DETERMINISM.md already leaves D0 out of its cross-CPU level (D1+); this shows why.
2. **Vector pow in portable mode is the most reproducible combination:** same bits in every test. It ran 1.4 to 2.0x as fast as today's GGA, where portable mode alone is slower (0.6 to 0.8x).
3. **Threads can be exact.** Whole links or whole columns go to a thread, and each column keeps its own order. Splitting one sum changes the bits every time and for every thread count.
4. **Two threads pay off only on big networks:** 1.2x on the grid, 1.2 to 1.3x on BWSN2, but 0.8 to 0.9x on KY12 and L-TOWN. In the grid's factorisation only 38% of the work could be handed out as whole subtrees.
5. **Anything a technique remembers belongs in the saved state.** The adaptive step remembers the last tank inflows. Resuming without them gives a different run (58 of KY12's roughly 170 open/close changes in a day differed). Reused head losses don't need saving: they are recomputed exactly.
6. **The differences here were small:** split sums and the other CPU type moved tank levels by less than 0.000001 ft in these runs, with every open/close change at the same second. Analysis 2 shows that such differences can still tip KY12.

## Limits

- The other CPU type was simulated on one machine. No second CPU, Windows or WASM build was tested here.
- Threads were timed on a two-core machine with a simple hand-written pool; timings vary by up to 1.8x between repeats, so medians are used.
- Keeping an old factor and loop flows were not tested. A kept factor is memory too, so finding 5 should apply to it.
