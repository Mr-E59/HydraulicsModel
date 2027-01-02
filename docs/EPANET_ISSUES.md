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

## Input reader quirks the importer reproduces (M2)

`crates/hm-inp` is a literal port of EPANET's reader. These behaviours look like bugs but change the model, so they are kept until a deliberate, documented break:

- **Counting pass.** `netsize` tokenizes with `strtok` (no quotes, comments only at the start of a line) and creates patterns and curves in order of first appearance; that order is their index. Its `[OPTIONS] UNITS` and `HEADLOSS` handling calls `getunitsoption(pr, strtok(line, SEPSTR))`, which re-reads the first token, so it never changes anything.
- **Defaults depend on file order.** A pipe line without length, diameter or roughness gets defaults for the unit system and head-loss formula in effect *when that line is read*. With `[OPTIONS]` after `[PIPES]`, an SI or D-W network gets US / H-W defaults.
- **Node order.** Tanks and reservoirs are stored after the last junction position counted by the first pass, whatever the section order.
- **Keywords** are matched case-insensitively as prefixes after leading blanks (`match()`): `DURATION` matches `DURA`, and so does `DURABLE`.
- **Demands.** Every junction gets one demand from its own line. The first `[DEMANDS]` entry for it replaces that demand, later ones append. "Already replaced" is marked by setting the float `NodeDemand[j]` to `MISSING`. Demand category names come from the inline `;` comment (at most 31 characters).
- **Tokenizer.** Text after the first `;` is a comment, even inside quotes. Quotes group a token. On a last line without a newline, a quoted last token without blanks keeps its quotes.
- **Numbers** are `strtod` that must consume the whole token, minus hexadecimal, infinite and NaN values. Rust's `f64` parsing rounds identically; leading white space (possible in quoted tokens) is skipped as `strtod` does.
- **Index arithmetic while reading.** `[REACTIONS] TANK` and `[MIXING]` compute the tank as `node - Njuncs` and `[QUALITY]` ranges loop over node positions `1..Nnodes`. Before every junction has been read (a section placed before the end of `[JUNCTIONS]`) these address the wrong objects, or, in C, memory outside the tank array. The port follows the same arithmetic and ignores out-of-range indexes.

## Corpus coverage gaps found by the M2 gate

Closed on 8 Dec 2026 by `corpus/networks/coverage_dw_si.inp` (cases `coverage_dw`, `coverage_dw_1s`): with it, the minor-loss reordering below fails the gate at `links.km[2]`. The original finding:

- Only one pipe in the whole corpus (`coverage`) has a nonzero minor-loss coefficient, and for it the operation order of `Km = 0.02517 * Km / D² / D²` does not change the result. A reordering of that expression passes every corpus case. Differential fuzzing of the importer (M9) should include minor losses on pipes and valves, D-W roughness with a roughness correlation factor (the `log` in `adjustdata`), emitters (the `pow` in `convertunits`) and tank volume curves.

## `PI` depends on include order

`types.h` defines `PI` as `M_PI` only if `<math.h>` was included before it, and as `3.141592654` otherwise. Every EPANET source file that uses `PI` includes `<math.h>` first (checked at 57d8bd8), so the engine uses `std::f64::consts::PI` throughout. Re-check this if the pinned commit changes.

## Warning codes and rule evaluation: what the feature networks showed (8 Dec 2026)

Found while building `corpus/networks/features/` (see its README). All of these come from `report.c` (`writehydwarn`) and `rules.c` at 57d8bd8, and are visible in the feature cases.

**Warning codes returned by `EN_runH`**
- **3 is never returned.** `writehydwarn` calls `disconnected()` only to write report lines; the code it returns is unchanged. A stranded junction with demand returns 6 (`feat_isolation`), not 3. The engine must not return 3.
- **The last applicable check wins**, in this order: 2 (converged only during the extra trials: `iter > MaxIter` and `relerr <= Hacc`), then 6 (DDA: some junction has head below elevation and positive demand), then 5 (a valve status `>= XFCV`), then 4 (pump), then 1 (unbalanced). In `feat_pumps_trials3`, steps that converge late *and* have a pump out of range return 4, not 2.
- **Pump warning 4 is not only the XHEAD status.** For a pump with status `>= OPEN` it also fires when `flow > setting * Qmax` (XFLOW) or `flow < 0` (XHEAD). That is why `feat_pumps_energy` has 22 warning-4 steps but only 7 steps with an XHEAD status.
- **`Unbalanced Stop` halts the whole run** at the first non-converged step: one step, code 1 (`feat_pumps_halt`).

**Rules (`rules.c`)**
- **`AND` short-circuits and `OR` only rescues a false result.** `evalpremises` returns FALSE at an AND premise whose running result is already false, and evaluates an OR premise only if the running result is false.
- **`=` / `<>` against TIME or CLOCKTIME test an interval**, `[Htime - dt + 1, Htime]` for the rule step just completed, with the wrap past midnight handled. The rule intervals are counted from the start of the run, not aligned to the clock, so `CLOCKTIME = 2:00 AM` with a 7-min rule step and a 10 PM start fires at 2:05 AM (`feat_timing_rules`, rule BoostOn2AM).
- **Numeric comparisons use a 0.001 tolerance asymmetrically:** `<` fails when `x > v + tol`; `<=` fails when `x > v - tol`; `>` fails when `x < v - tol`; `>=` fails when `x < v + tol`. So `<=` and `>=` are slightly *stricter* than `<` and `>`. Don't "fix" this. At exactly the boundary (a pump setting of 1.0 against 1), `<=` and `>=` are false and `<` is true (`feat_rules_ties_tolerance`).
- **Conflicts on one link:** the action list keeps one action per link. A later rule replaces it only with a strictly higher priority, so on equal priority the earlier rule wins. `feat_rules_ties_tolerance` (TieClose/TieOpen) decides on this alone. Actions are taken from the head of a list built by prepending (reverse order of rules). In `feat_timing_rules`, LateFlowCut (priority 1) is overruled by PumpOnLowOrPeak (priority 3) whenever both are true; get the priorities wrong and the main pump visibly closes.
- **An action changes something only if it differs:** opening an open link, or setting a value within 0.001 of the current one, is not an action (not reported, no status change).
- **A pipe action given as a setting becomes a status:** `PIPE P9 SETTING IS 0` closes the pipe; any other value opens it.
- **FILLTIME / DRAINTIME premises are false** (not just unmet) when the tank is not filling or draining, or has no area. So a rule with an ELSE branch on FILLTIME flips back as soon as its action stops the filling. That chattered in an early draft of `timing_rules.inp`.
- **`DISABLED` rules are skipped** entirely.

**Valves and input**
- **A PSV goes ACTIVE only when its downstream head is below its setting**, and closes only on reverse flow. With fixed demands and no other supply downstream, a throttling PSV drives the downstream head to absurd values; `valves_all.inp` gives the PSV zone a low-head second supply for that reason.
- **Two pressure valves may not share the same node pair** (error 220); parallel PRVs need a short pipe between them.
- **`[DEMANDS]` category names are read from the trailing `;` comment.** A third token is always taken as a pattern name (error 205 if it doesn't exist).

## `[REPORT] STATUS` changes exported state (found in M4 step 3)

`runhyd` calls `writehydstat()` after every solve when `[REPORT] STATUS` is YES or FULL (`Statflag > 0`). Besides writing report lines, it updates `OldStatus`, and `OldStatus` is one of the exported step arrays:

- each tank's old status becomes CLOSED (|net inflow| < 0.001), EMPTYING, OVERFLOWING (inflow and head within 0.001 of Hmax) or FILLING;
- each link's old status becomes its current status.

With `STATUS NO` (the default), `OldStatus` keeps its initial values (link statuses from `EN_initH`, tanks TEMPCLOSED). KY12 and NW_Model set `Status Full`, GRID57460 sets `No`. So the importer keeps this "report" option in the model (`Model::report_status`), and the oracle's model dump records it (`report.statflag`). Every other use of `Statflag` only writes to the report.

## When energy and the flow balance first appear in a dump

A step record is captured after `EN_runH` and before `EN_nextH`. Pump energy (`getallpumpsenergy`, `addenergy`) and the flow balance (`updateflowbalance`) are updated by `EN_nextH`, so step k's record shows them as accumulated up to step k-1: zeros at step 0. A one-step run never exports them, and the end-of-run normalisation (`endflowbalance`, the ratio) is never in any record. The engine's energy and flow-balance code is therefore first checked by the manifest from step 1 of a multi-step case (M5).

## Error 110 also runs the status report's state effect (found reviewing #10, 8 Dec 2026)

When the linear solve fails (ill-conditioned matrix), `hydsolve()` calls `writehyderr()`, and that calls **`writehydstat(pr, 0, 0)` unconditionally**, whatever `[REPORT] STATUS` says. So on error 110 the exported `OldStatus` takes its report-time values: tanks become FILLING, EMPTYING, OVERFLOWING or CLOSED from their net inflow, and links take their current status. This happens before `hydsolve()` saves the junction outflows. Found with a gdb watchpoint on a tank's `OldStatus` while testing 229 random networks: all 33 that fail with 110 differed in `OldStatus` only, and none of the 45 corpus cases reached this path. `writehyderr()` also calls `disconnected()`, which only writes report lines (local arrays, no state). Case: `feat_ill_conditioned_110`.

## Oversized numbers become the type's minimum (found by the importer fuzz test, M9, 10 Dec 2026)

EPANET turns some input numbers into integers with a plain C cast: control times `(long)(3600*t + 0.5)`, `[TIMES]` values, and `CHECKFREQ`, `MAXCHECK` and `TRIALS` `(int)y`; the oracle harness does the same for `--set` values. For a value outside the type's range (for example a control time of `99999999999999999999` hours) C leaves the result undefined. On the reference platform, gcc on x86-64 (`cvttsd2si`), it is the type's **minimum**: `-9223372036854775808` or `-2147483648`, and the same for NaN. Rust's `as` saturates to the maximum instead. hm uses `hm_core::cconv::{c_int, c_long}`, which return the minimum, at every such cast. Regression test: `oversized_numbers_cast_as_in_c` in hm-inp.


## Quality beside the hydraulics (phase 2a, Q1, 2 Jan 2027)

Running quality *live* (`EN_runQ`/`EN_nextQ` beside `EN_runH`/`EN_nextH`) is not just a more precise version of running it *after the run* (`EN_solveQ`, from the 32-bit hydraulics file). On the quick-tier cases without rules and with the report start at 0, the node quality of the two agrees to 2e-6 of its maximum or better, mostly about 1e-7. In two situations they differ much more; a quality engine must reproduce each in its mode, except the time steps in the second point (decision there).

- **Rules act before the water has moved.** `EN_nextH` evaluates the rules at the end of the step and changes the link statuses. `EN_nextQ` runs after it and reads the *new* status for the step that has just passed: a pipe a rule closes at 1,440 s carries no flow from 0 to 1,440 s as far as quality is concerned. The hydraulics file holds the status from before `EN_nextH`, so the saved mode moves the water. In `q_rules` the node quality differs by up to 24 out of a maximum of 34 mass/ft³; `q_coverage` and `q_coverage_dw_age`, which also have a rule on a pipe, differ by 4% and 0.8% of the maximum.
- **Live quality can change the hydraulic time steps.** `EN_initH` sets the first report time to `Rstart % Rstep` (or `Rstep`), and the hydraulic steps end at report times. `EN_initQ` then sets it to `Rstart`. So with a report start later than the first report step, the steps before it are no longer cut at report times. `q_times` (report start 5:00, step 0:50, hydraulic step 1:00) has 107 hydraulic steps alone and 106 with live quality, at different times, and another hydraulic run hash. In every other case of `corpus/quality_cases.json` the hydraulics are identical with and without quality. **Decided (owner, 2 Jan 2027): hm keeps its rule that quality never changes a hydraulic run hash.** So hm's live mode will take the same hydraulic steps as without quality, and will differ from EPANET's live mode when the report start is later than the first report step (`q_times`). **Condition (owner, same day): the results should be within tolerance of EPANET.** Measured below: with the rule alone they are not.

  *Measured (2 Jan 2027), local experiment, no reference changed.* "Tolerance" is read here as the quality tolerance of the input (`[OPTIONS] Tolerance`, 0.01 in the units of the analysis); the owner has not defined it. The oracle's live mode was run twice: as it is, and with `Rtime` put back after `EN_initQ`, which gives the hydraulic steps and run hash of a run without quality, so it is what hm's live mode would compute under the rule. Compared at every report time, for `q_times` as it is and for 247 other combinations of a late report start with the quality cases (248 runs):
  - In `q_times`, 22 of 884 node values, 26 of 988 link values and 6 of 312 tank values are more than 0.01 mg/L apart; the median difference is 4e-7 (nodes, links) and 5e-5 mg/L (tanks). In moving water the largest are 0.052 mg/L at tank T4 and 0.126 mg/L in its neighbour PT2, both at 6:40. In standing water it is 1.13 mg/L, at JX (31:40), whose valve never carries a real flow.
  - 12 of the 248 runs take the same steps anyway and are identical. Of the other 236, 23 are within the tolerance everywhere (Net1 and Net2 chemical in all of theirs) and 213 are not: water age on KY12 is up to 0.20 h off in moving water, the trace on Net3 up to 8.4 percentage points, water age in the small tank networks up to 11 h.
  - Cause: EPANET holds the flows constant over a hydraulic step. Other steps before the report start mean other flows, other volumes into the tanks and other arrival times. Where a front passes, a small shift in time is a large difference in quality, even when the flows agree to 1e-5 at the report times. The differences do not come from the 32-bit file: in `q_times` the saved mode agrees with the second run to 2e-7 mg/L.
  - Both can be met if, only when the report start is later than the first report step, quality runs on a hydraulic solution of its own that takes EPANET's steps. Quality would then equal EPANET's live mode bit for bit and the run hash would stay, at the cost of solving the hydraulics twice in such runs. Not decided; needed before Q2's live mode.

Smaller points the quality engine must copy:

- **A mixed or two-compartment tank loses water above its maximum volume even without overflow.** `tankmix1`/`tankmix2` cut the volume at `Vmax` and count the excess as outflow for any tank; a tank that fills completely overshoots by the rounding of the fill time to whole seconds. FIFO and LIFO tanks do so only if `OVERFLOW` is `YES`.
- **Tank volumes are tracked separately** from the hydraulics (segment volumes and `Vq`), so they drift apart from `Tank.V`: by up to 1.6 ft³ in `q_react_b1_w1`.
- **A FIFO or LIFO tank never loses its last segment.** When an outflow takes as much as the last segment holds, or more, the segment stays with its old volume. After running empty, the tank holds that water for quality only (up to 639 ft³ in `q_tanks_empty`).
- **`segCount`** (the report's "Total Segments") is raised for every new segment but lowered only when a *link* segment is used up, so it drifts upwards with FIFO and LIFO tanks (799 against 279 real segments at the end of `q_tanks_empty`).
- **At the limiting concentration**, Michaelis-Menten kinetics (negative order) divide by a difference that is replaced by ±1e-6 near zero. A pipe that starts exactly at the limit loses everything in the first quality step; one within 1e-6 mass/ft³ above it does not react.

## `EN_set*` during a run (M11, 14 Dec 2026)

Found while porting the toolkit setters that hm's commands mirror (docs/COMMANDS.md); every one is reproduced and checked against the oracle's `--commands`:

- `EN_setnodevalue(EN_TANKLEVEL)` on a tank also sets the current volume (`Tank.V = V0`) and the head; on a reservoir it also sets the elevation, `Hmin` and `Hmax`. A level outside `[Hmin, Hmax]` gives 225 and changes nothing.
- `EN_setlinkvalue(EN_SETTING)` on a pipe is `EN_ROUGHNESS`: `Kc` and the resistance change, `LinkSetting` does not. The pipe's exported setting keeps its old value for the rest of the run.
- `EN_setnodevalue(EN_EMITTER)` on a tank or reservoir returns 0 and does nothing. On a junction whose emitter flow is 0 (a new emitter) it sets the emitter flow to 1 (as `inithyd` does at the start).
- `EN_setnodevalue(EN_PATTERN)` on a tank (not a reservoir) is stored and never read by hydraulics.
- `EN_setcurvevalue` refits nothing: 1- and 3-point pump curves keep their fit from `EN_openH`; custom pump curves, valve curves and tank volume curves see the new point (tanks with that volume curve get new `Vmin`, `V0`, `Vmax`). A point index past the end adds a point; hm does not port that (code 299).
- `EN_setlinkvalue(EN_STATUS)` accepts any value in [0, 1] and rounds it (0.4 closes, 0.5 opens); NaN gives 211. Check valves give 207.
- The `.out` file is written in `EN_saveH`, after the run. Its prolog shows the final model, and each period's node pressure is that period's head minus the **final** elevation, so a reservoir whose level a command changed reports every period against its last elevation (found by `feat_valves_all_commands` and `coverage_dw_commands`; the time statistics fold those same values). The report's node tables come from the same file, so they show it too; the corpus report cases list no reservoir, so this was checked by hand on `report_average.inp` and `report_base.inp` with `Nodes All` and `corpus/commands/report_reservoir.cmd`: hm's `.out` and `.rpt` equal EPANET's (reservoir R1 at its final elevation, 118, in every period).
