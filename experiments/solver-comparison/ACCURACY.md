# Analysis 1: how exact is today's GGA?

24 Dec 2026. Purpose: a yardstick for judging other techniques. A technique's error only matters if it is larger than the error GGA already has. Engine: hm at 588946b in D0 mode, so these are EPANET's own results.

**Method.** At sampled steps, the same solve was repeated from the same starting state: settled at accuracy 1e-5, then iterated 15 to 19 more times, down to the rounding floor. The difference is the error. Junctions with no open path to a tank or reservoir are left out. Raw numbers: `results/accuracy/`. Figure: `figures/accuracy_setting.png`.

## Findings

1. **There is a rounding floor.** The relative flow change stops shrinking at about 2e-6 on BWSN2, 2e-7 on KY12 and L-TOWN, and 1e-9 on the grid. EPANET's `.inp` limit for ACCURACY is 1e-5.
2. **The same setting gives very different errors.** 95th percentile of the largest head error, 1-s steps, demands changing every second:

| ACCURACY | BWSN2 | KY12 | L-TOWN | GRID57460 |
|---|---|---|---|---|
| 1e-2 | 0.016 ft | 4.9 ft | **0.029 ft** | **0.00006 ft** |
| 1e-3 | **0.0016 ft** | 3.1 ft | 0.0001 ft | < 1e-7 ft |
| 1e-4 | 0.0002 ft | **0.56 ft** | 0.00001 ft | < 1e-7 ft |
| 1e-5 | 0.00006 ft | 0.012 ft | 0.00001 ft | < 1e-7 ft |

Bold: the network's own setting.

3. **The cost of tightening depends on the demands.** With steady demands, 1-s steps need one iteration at any setting down to 1e-5. With changing demands, iterations per step at 1e-2, 1e-3, 1e-4 and 1e-5:

| BWSN2 | KY12 | L-TOWN | GRID57460 |
|---|---|---|---|
| 2.0, 2.6, 3.2, 3.7 | 1.0, 2.2, 4.9, 7.3 | 1.6, 2.8, 3.4, 3.9 | 1.1, 2.1, 2.1, 2.1 |

4. **Over a week (60-s steps), totals are steadier than single events.** KY12 at its own setting against 1e-5: tank levels within 0.0064 ft, pump energy within 0.001%, but only 180 of about 360 open/close changes at the same minute. L-TOWN from 1e-3 on: every change at the same time.
5. **BWSN2 stops at 27:00 with its own settings.** One solve cycles for 201 trials without converging, and the file says `Unbalanced Stop`. EPANET does the same (60-s steps: 1,623 steps and 1,897 iterations in both). hm stopped at every step tried: 1, 10, 30, 60, 300, 900 and 3,600 s. At 1e-4 the run passes 27:00 (60-s steps to 48 h, 1-s steps to 28 h). At 1e-2 it finishes, but some solves take over 200 trials and end up to 26 ft off.

## What this means for the next analyses

- Compare techniques by head error in feet, not by the same ACCURACY value.
- Use ACCURACY 1e-5 for every network as the common baseline.
- A technique that changes the last digit of a formula can change flows by about 1e-6 on BWSN2, because the linear solve amplifies rounding. Bit-identical and "last digits only" are different things.
- Compare long runs by tank levels, energy and number of switches, not by exact switching times.
- The BWSN2 runs in `docs/SOLVER_OPTIONS.md` covered at most 24 hours, so they missed the stop. The per-year times there assume ACCURACY 1e-4 or tighter, or `Unbalanced Continue`.

## Limits

- KY12's reference did not settle on about 30 of 350 samples in the 60-s runs (valves switching back and forth). Those samples are left out of the error figures.
- Wall times were noisy on this machine, so cost is given in iterations.
- Changing demands are synthetic (±20% per junction, redrawn each second), run for one hour. The grid ran for 30 steps.
