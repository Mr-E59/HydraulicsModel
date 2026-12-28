# Analysis 5: a trimmed step, and calmer valve and pump switching

28 Dec 2026. ACCURACY 1e-5 unless stated. Code: `solver/trim.rs` in the patch; letters `t` and `h` in `long.rs`. Numbers: `results/trim-calm/`.

## Trimmed step: same bits, less work

- Junction demands, outflows and their balance are recomputed only when the pattern period or a base demand changes.
- Status checks visit only links that can switch: check valves, pumps, flow-control valves and links to tanks.
- Matrix building, flow update and head-error check read one packed index table.
- The head-loss reuse test uses a "something changed" flag instead of comparing whole arrays.

With reuse and the exact-order schedule: **63/63 corpus cases and 291 resumed runs match EPANET's reference bit for bit.**

## Calmer switching: changes results slightly

What goes wrong today:
- **KY12, 1-h steps:** a pipe at an empty tank reopens and closes on every trial. 11 of 249 solves run to the 131-trial limit and use 43% of all iterations.
- **BWSN2, own settings, hour 27:** a pump, a pressure valve and two check valves chase each other in a 9-trial cycle until the run stops.

The two changes:
1. A link closed by an empty or full tank stays closed until the head difference would clearly drive flow the allowed way (beyond `Htol`). It closes only for a flow above `Qtol`.
2. After 30 trials, links that have switched four times or more may switch only one at a time, the first in input order.

| iterations | EPANET's logic | calmer |
|---|---|---|
| KY12, 1 h, week | 3,318 | 2,022 |
| KY12, 5 min, week | 9,061 | 8,004 |
| KY12, 1 min, week | 24,322 | 23,389 |
| BWSN2, 1 h, own settings | stops at hour 27 | 289, finishes 48 h |
| L-TOWN, 5 min, week | 7,202 | 7,202 |

**The 30-trial wait matters.** Without it, rule 2 moved KY12 to the other branch (21 ft in a tank). Both branches obey every physical check, but EPANET takes the first. Closing on `Qtol` alone, without the head test, made KY12 far worse (up to 35 ft).

## Speed against EPANET (median of 5, one core, steady demands)

| | step | hm today | EPANET-exact, trimmed (`tre`) | improved GGA, trimmed (`ptrve`) | the same + calmer (`ptrveh`) |
|---|---|---|---|---|---|
| L-TOWN | 1 s | 1.10 | 2.01 | 2.39 | 2.37 |
| | 5 min | 1.03 | 1.38 | 1.68 | 1.65 |
| KY12 | 1 s | 1.22 | 2.05 | 2.42 | 2.40 |
| | 5 min | 1.16 | 1.45 | 1.75 | 2.04 |
| | 1 h | 1.11 | 1.28 | 1.60 | 2.92 |
| BWSN2 | 1 s | 1.26 | 2.17 | 2.58 | 2.50 |
| | 5 min | 1.24 | 1.89 | 2.23 | 2.18 |
| | 1 h | 1.17 | 1.47 | 1.75 | 1.70 |
| GRID57460 | 1 s | 1.08 | 1.56 | 1.47 | 1.47 |

Demands that change every second, against the scratch baseline (4 to 8% slower than the real `hm`): `tre` 1.29 to 1.43, `ptrve` 1.56 to 1.72.

## Closeness of `ptrveh` to EPANET's results

- L-TOWN and BWSN2 (1 s, 5 min, 1 h): 99.9% of heads within 0.00006 ft, tanks within 0.000003 ft.
- KY12 (1 s, 5 min, 1 h, one week): 99.9% within 0.031 ft, tanks within 0.002 ft, energy within 0.0001%.
- Larger differences exist only at junctions that closed links cut off from every source, where the head is arbitrary (checked at 5-min and 1-h steps on KY12 and 1-h steps on BWSN2). Connected junctions there differ by at most 0.125 ft.
- BWSN2 finished with its own accuracy setting (`treh`): 99.9% within 0.03 ft of EPANET's logic at 1e-5.
- Physical checks at every solve: no flow into a full tank, no reverse flow through check valves or pumps, outflow from an empty tank at most 0.00004 cfs.

## Same bits

`ptrveh` gave the same bits in 4 runs (L-TOWN 5 min, KY12 1 min and 1 h, BWSN2 1 min) repeated with vector widths 2, 4 and 8, two pauses with resume, and FMA and AVX2 hidden: 16 of 16 variants.

## Loop flows, revised

Loops' lead on KY12 at 1-h steps came from missing the flipping tank pipe by luck: they needed 2,024 iterations, the same as calmer GGA. With the trimmed step GGA also passes the loops' earlier 2.0x at 1-s steps. Loops were not trimmed.

## Limits

- Rule 2 was triggered by one stuck solve (BWSN2); the 30-trial and 4-switch limits are my picks.
- Demand caching applies to demand-driven runs without emitters or leakage; other runs do the full work. Commands and rules go through the "something changed" flag, which a real build must test on its own.
- Three real networks, one machine, one core. The other CPU type was simulated.
