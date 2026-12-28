# hm against EPANET

28 Dec 2026. Pinned EPANET C, the real `hm` program from `dev` (588946b) and the scratch engine, run in turn on one core; medians of 5 runs. ACCURACY 1e-5 in all, the networks' own demands, step loop only (no file reading or set-up). Numbers: `results/epanet/`.

Speed against EPANET (higher is faster):

| | step | hm today | improved GGA | loop flows |
|---|---|---|---|---|
| L-TOWN | 1 s | 1.11 | 1.46 | 1.55 |
| | 5 min | 1.02 | 1.31 | 1.31 |
| KY12 | 1 s | 1.21 | 1.68 | 2.03 |
| | 5 min | 1.13 | 1.36 | 1.58 |
| | 1 h | 1.11 | 1.33 | 1.41 |
| BWSN2 | 1 s | 1.20 | 1.68 | 1.62 |
| | 5 min | 1.18 | 1.61 | 1.25 |
| | 1 h | 1.13 | 1.40 | 0.83 |
| GRID57460 | 1 s | 1.23 | 1.61 | not run |

"Improved GGA" = head-loss reuse, exact-order schedule, vector pow, portable mode (`prve`); "loop flows" = `prvc`. L-TOWN has no 1-h row: its input limits steps to 5 minutes, so the runs are the same.

Adaptive steps with improved GGA (`aprve`), against EPANET at 1-s steps, steady demands (medians of 3): L-TOWN 78x and KY12 122x over a day, BWSN2 554x over 6 hours.

Results of the improved versions were not compared at 5-min and 1-h steps. At 1 h on KY12, loops needed far fewer iterations than GGA (2,024 against 3,318), so they may take another path there.

## Correction: the scratch engine is a slow baseline

The earlier analyses measured gains against "today's GGA" inside the scratch engine. That is slower than the real `hm`: by 4 to 8% on the three real networks, but by about 1.5x on GRID57460. So the grid's gain from the exact-order schedule is about 1.3x, not 1.7x, and "hm today" for the grid in `LIBRARIES.md` (45 ms) is too high. Comparisons among the improved versions are not affected.
