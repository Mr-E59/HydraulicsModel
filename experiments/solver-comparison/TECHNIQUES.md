# Analysis 2: techniques in long runs with real switching

24 Dec 2026. The techniques were put into a scratch copy of the full engine (`engine-instrumentation.patch`), so pumps, valves and tanks switch as usual. Accuracy setting 1e-5. Runs: one week on KY12 and L-TOWN, 48 hours on BWSN2, compared with today's GGA at 1-s steps. Changing demands: 24 hours (6 on BWSN2). Loop flows, "looped core only" and the kept factor were not included.

## Techniques

| name | what it does |
|---|---|
| reuse | keeps the head losses from the convergence check for the next step |
| exact-order schedule | EPANET's Cholesky with its bookkeeping precomputed; the same operations in the same order |
| vector pow | our own `pow`, four pipes at a time |
| LDL schedule | a different factorisation with every multiply-add listed in advance |
| adaptive step | step chosen from how fast each tank's inflow changes |
| control | today's GGA with another math library: only the last digits differ |

## Findings

1. **Reuse and the exact-order schedule keep every bit.** With both on: 63/63 corpus cases and 291 resumed runs match EPANET's reference.
2. **Speed of a whole 1-s step** (median of 7 interleaved runs, one core; steady / changing demands):

| | BWSN2 | KY12 | L-TOWN | GRID57460 |
|---|---|---|---|---|
| reuse + exact-order schedule (same bits) | 1.28 / 1.16 | 1.28 / 1.09 | 1.33 / 1.16 | 1.67 / – |
| the same + vector pow | 1.46 / 1.36 | 1.46 / 1.27 | 1.51 / 1.39 | not run |
| reuse + vector pow + LDL schedule | 1.84 / 1.80 | 1.68 / 1.61 | 1.63 / 1.57 | not run |

Gains are against the scratch engine's baseline, which is slower than the real `hm`, above all on the grid: see `VERSUS_EPANET.md`.

3. **On BWSN2 and L-TOWN no technique changed anything that matters** at 1-s steps: heads within 0.0003 ft, every open/close change at the same second.
4. **KY12 has a branching point.** At t = 72,830 s one solve can end with two different sets of open pipes around tanks T-4 and T-7. The two paths are up to 21 ft apart in a tank and stay more than 1 ft apart for about 24 hours, then come back together (0.18 ft apart after 48 hours).
   - Replaying that moment 500 times with rounding-level nudges, today's GGA takes the other path once. So does the control.
   - Exact-order schedule: once. Vector pow: never. LDL schedule: 19 times. LDL with updates summed first: 88 times.
   - In the week-long run, reuse + vector pow + LDL took the other path.
   - Why LDL is more sensitive is not known. Summing before subtracting, my first idea, made it worse.
5. **Longer steps change more than the arithmetic does, but smoothly.** KY12, one week, largest tank-level difference and speed against 1-s steps: 10 s 0.008 ft, 8x; 60 s 0.04 ft, 34x; 300 s 0.20 ft, 101x; 3,600 s 2.2 ft, 282x; adaptive 0.08 ft, 117x. BWSN2 is unaffected at any step (below 0.000002 ft in the tanks); L-TOWN 0.0004 ft.
6. **Valves flutter on KY12.** At 1-s steps it logs 1,701 open/close changes a week, at 60-s steps 363. Energy still agrees within 0.002% up to 300-s steps.

## What this means

- Deterministic is not the same as robust. Every run here is repeatable to the bit, yet KY12 can land on either path after a change in the last digit.
- Prefer techniques that keep EPANET's operation order. The exact-order schedule is the safe gain; the LDL schedule is faster but not recommended until its sensitivity is understood.
- Such branching points come from the status logic (tanks full or empty, check valves), not from the linear solver. Any faster method will meet them.

## Limits

- One branching point on one network was studied. Others may exist.
- Step-size speeds (finding 5) come from single runs with another run alongside; the speeds in finding 2 don't.
- The grid has no tanks or switching, so it was only timed, and only with steady demands.
- Hourly heads were compared, not every second.
