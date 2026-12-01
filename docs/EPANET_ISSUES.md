# EPANET behaviour that affects the reference cases

The new engine must reproduce the reference, including the quirks below, until a deliberate, documented break. Codes refer to `epanet2_enums.h`. 

## Sub-10-second steps (earlier note "SIM-12" not reproduced at 57d8bd8)

The feasibility study recorded that a hydraulic step under 10 s in the .inp makes the derived quality and rule steps 0 (`Hstep / 10`), causing a hang or a divide by zero. **At the pinned commit this does not happen:** `input1.c` derives both as `MAX(1, Hstep / 10)` and clamps them to `Hstep`. Retested in Phase 0 with a 5 s step, explicit `0` and `0.5 SEC` quality or rule steps, hydraulics plus quality: every run completes. The earlier observation probably came from a different path or build and is withdrawn until it is reproduced.

Two facts the engine must match:

- A 1-s step in the .inp and the same step set via the API give **identical** results (`net1_1s_inp` and `net1_1s` have the same run hash; `run_cases.py` checks this through `same_as`).
- `EN_settimeparam(EN_HYDSTEP)` clamps `Qstep` to `Hstep` but leaves `Rulestep` at the file's value. So 1-s API cases also set `RULESTEP=1`, otherwise rules are evaluated on the file's coarser rule step.

## EXNET as published does not load

- `exnet_raw`: `Start ClockTime 20 PM` is invalid, so `EN_open` fails with error 200 (input errors; 213 in the report).
- `exnet_fixed` (clock time changed to `8 PM`, see `corpus/fetch_corpus.sh`): `EN_openH`/`EN_initH` fails with error 233 (unconnected nodes).

Both are kept as expected-error cases. The new engine must reject them with the same codes.

## Warning codes the reference produces

The per-step code returned by `EN_runH` is part of the dump, so the engine must reproduce these:

| case | warnings (code: steps) |
|---|---|
| coverage | 4 (pumps cannot deliver): 1, 5 (valves cannot deliver): 69 |
| coverage_1s | 4: 3,811, 5: 39,390 |
| ky12_24h | 6 (negative pressures): 19 |
| bwsn2 | 1 (hydraulically unbalanced): 1, at t = 97,200 s |
| bwsn2_r100 | 5: 3, 1: 1 |

BWSN2 fails to converge at its final step (code 1) with EPANET's default 200 trials. A new engine that "fixes" this by converging is not D0. Better convergence belongs in an optional solver mode, compared at D2.

## Time steps are not uniform

With tanks, controls and rules, `EN_nextH` returns intermediate steps (tank fill or drain times, control times). For example, `coverage` has 172 steps over 24 h at a 1 h nominal step. The engine must reproduce the exact timeline: `oracle-diff` treats any difference in `t`/`tstep` as a timeline divergence.

## Snapshot networks

KY12 and NW_Model ship with `Duration 0` (one snapshot). The corpus runs each both as published and with `DURATION=86400`.
