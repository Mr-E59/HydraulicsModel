# Analysis 4: speed against error, loop flows included

25 Dec 2026. All techniques in the full engine with real switching, accuracy setting 1e-5, steady demands unless stated. Figure: `figures/speed_against_error.png`; numbers: `results/final/`.

## How loop flows were added

Inside each iteration, the loop method solves the same linear step as GGA with one unknown per independent loop. Pumps, valves, tanks and the stopping rule stay the engine's own. An active PRV or PSV becomes an extra link to a fixed head; a closed link stays as a very high resistance. The set of loops depends only on which links are open, and is kept for reuse (KY12 needed 238 sets in a week and switched between them about 74,000 times).

**This replaces the loop-flow results in `docs/SOLVER_OPTIONS.md`.** There the prototype re-routed the flows before each solve, which cost extra iterations and up to 5 ft of error. Done this way, iterations match GGA's within 0.6% in the long runs and the error is gone.

## Speed of a whole 1-s step against today's GGA (steady / changing demands)

| | BWSN2 | KY12 | L-TOWN | same bits on another CPU type |
|---|---|---|---|---|
| Reuse + exact-order GGA (same bits as today) | 1.29 / 1.16 | 1.34 / 0.97 | 1.26 / 1.20 | no |
| the same + vector pow, portable mode | **1.35 / 1.32** | 1.55 / 1.10 | 1.39 / 1.40 | yes |
| Loops + vector pow, portable mode | 1.29 / 1.20 | **1.93 / 1.54** | **1.60 / 1.43** | yes |
| LDL schedule + vector pow (not recommended) | 1.72 / 1.76 | 1.76 / 1.42 | 1.56 / 1.57 | not tested |

Median of 7 interleaved runs. Differences under about 10% are noise; KY12 with changing demands was the noisiest.

GRID57460: exact-order GGA 1.7x (about 1.3x against the real `hm`, see `VERSUS_EPANET.md`). Loops took 28 ms per step against 36 ms for exact-order GGA, but from a single run, and need about 1 s of set-up.

## Longer and adaptive steps (steady demands)

| | BWSN2 | KY12 | L-TOWN |
|---|---|---|---|
| 60-s steps | 56x | 32x | 47x |
| 300-s steps | 221x | 94x | 120x |
| adaptive | 317x | 102x | 52x |
| adaptive + exact-order GGA + vector pow | 414x | 133x | 75x |
| adaptive + loops + vector pow | 301x | 169x | 75x |

## Difference from today's GGA with 1-s steps

Head difference that 99.9% of junctions and hours stay below:

| | BWSN2 | KY12 | L-TOWN |
|---|---|---|---|
| improved GGA with vector pow | 0.00005 ft | 0.012 ft | 0.00001 ft |
| loops | 0.0001 ft | 0.025 ft | 0.00001 ft |
| adaptive (all three versions) | 0.0001 ft | 0.11 to 0.16 ft | 0.0004 ft |
| *today's GGA at the file's own accuracy setting* | *0.007 ft* | *0.029 ft* | *0.005 ft* |

The BWSN2 run at its own setting stops after 27 hours (see `ACCURACY.md`).

## Determinism of loop flows

Same bits with 1 to 3 threads, vector widths 2, 4 and 8, two other compiler settings and 10 pauses with resume, in every run. With FMA and AVX2 hidden: portable mode 7/7, otherwise 0/8 (3/7 with vector pow). At KY12's branching point, loops took the usual path in all 500 nudged replays (today's GGA: 499).

## Conclusions

1. **The step length matters most.** With steady demands, adaptive steps give 50 to 400x; no solver change comes near that.
2. **At 1-s steps every safe technique stays within the error today's GGA already has** at the files' own settings. The real choice is speed and determinism, not accuracy.
3. **Loops or GGA depends on the network.** Loops win on KY12 (few loops), are level on L-TOWN and slightly behind on BWSN2.
4. **Portable mode costs nothing once vector pow is in,** and it is the only one that keeps its bits across CPU types.
5. **KY12's tanks are what limit longer steps.** Its adaptive runs differ more than today's own error, so the step rule needs a tighter tank criterion there.

## Limits

- Loop flows support demand-driven runs only: no emitters, leakage or pressure-dependent demand.
- One machine, one core. The other CPU type was simulated.
- "Looped core only" (A4) and the kept factor were not put into the full engine.
- The reference is today's GGA at 1e-5, not an exact solution.
