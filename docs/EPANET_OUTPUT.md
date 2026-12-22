# EPANET's output files from hm (M10)

`hm` writes EPANET's own binary output file (`.out`) and text report (`.rpt`), as `EN_runproject` would for a hydraulics-only run. The code is in `crates/hm-output` (no OS access: any `Write + Seek`), wired up in `crates/hm-cli/src/epanet_files.rs`.

```bash
hm dump --inp X.inp --out x.eor --epanet-out x.out --epanet-rpt x.rpt
```

```bash
hm run --inp X.inp --pause-at 43200 --save s.hms --epanet-out x.out --epanet-rpt x.rpt
```

```bash
hm resume --inp X.inp --state s.hms --out rest.eor --epanet-out x.out --epanet-rpt x.rpt
```

## Reference: what the oracle writes

`epanet-oracle --epanet-files PREFIX` opens the project with `PREFIX.rpt` and `PREFIX.out`, saves hydraulics (`EN_initH(EN_SAVE)`), runs the usual `EN_runH`/`EN_nextH` loop, then calls `EN_closeH`, `EN_saveH` and `EN_report`. The solver runs exactly as without the files: all 54 run hashes are unchanged. `tools/run_cases.py --epanet-files` writes them for every case into `results/runs/epanet/`; `tools/check.sh` regenerates them when they are missing or older than the oracle.

## The `.out` file (`output.c`)

EPANET writes it in two passes:
1. During the run, `savehyd` stores each hydraulic step's demands, heads, flows (0 in closed links), statuses and settings as 4-byte floats.
2. `EN_saveH` replays them through the quality engine with quality off, and writes one reporting period whenever a step's time reaches the next report time. It writes at most one period per hydraulic step, from Report Start onwards.

`hm-output::out::OutFile` does both at once for each solved step:
- it rounds the state to `f32` exactly as the hydraulics file does;
- it derives pressure, velocity, headloss and friction factor from the rounded values;
- the friction factor's `pow(d, 5)` goes through the mode's libm.

The layout is: prolog; energy; the periods, or one period of time statistics (`savetimestat`, accumulated in `f32` as EPANET does); reaction rates (0 with quality off); epilog with the period count, the warning flag and the magic number.

The energy section holds end-of-run totals but sits before the periods. It is therefore reserved when the file starts and filled in by `finish`.

As in EPANET:
- a run that ends with an error above 100 leaves no `.out`;
- a case that fails to open leaves no `.out`;
- the quality fields hold each node's initial quality, rescaled by `EN_setqualtype(NONE)`.

## The `.rpt` file (`report.c`)

The text comes in EPANET's order:
1. **`EN_open`:** the logo with the date; the input-error lines, one message and the echoed line per error (`ImportError::report_lines`, in `hm-inp`); and the summary. The summary is written from the model as read, before `--set` overrides and before quality is switched off.
2. **`EN_openH`:** set-up errors (e.g. error 234 for each unconnected node, then 233), or "Analysis begun".
3. **`EN_initH`:** the status table heading.
4. **The run:** the solver emits an `hm_core::solver::Event` at every point where EPANET writes report text, with the live state, before any state effect at that point. `hm-output::rpt::Report` turns each into EPANET's text under the same gates (`STATUS` YES/FULL, `MESSAGES`). This covers:
   - control and rule actions;
   - the trial log;
   - status and setting changes;
   - the balance report;
   - the step status report;
   - ill-conditioning;
   - warnings and disconnections, with the closed-link search over EPANET's adjacency order;
   - the final flow balance.
5. **`EN_saveH`:** "Analysis ended".
6. **`EN_report`:** the energy table and the node and link tables, read back from the `.out`, with page breaks, field precision and limits, and the time-statistic headings.

`printf` conversions follow glibc (`hm-output::cfmt`). Rust's fixed-precision formatting rounds the exact binary value with ties to even, as glibc does; only the exponent style and NaN or infinity spelling are converted. The three lines that carry the date and time are the only ones allowed to differ:
- the first page header;
- "Analysis begun";
- "Analysis ended".

`hm` writes its own time there, in UTC.

## Pause and resume

The writers' state goes into the state blob's extension after the dump's hash chain (`EPFILES1`):
- for the `.out`: the next report time, the period count, the warning flag, the statistic accumulators and the file length;
- for the `.rpt`: the page and line counters and the file length.

A resumed run cuts both files back to those lengths and continues them. The finished files are identical to an uninterrupted run's.

## Gates

- **`hm check --epanet-files`** (in `tools/check.sh`): every case's `.out` is byte-identical to the oracle's, and its `.rpt` is identical apart from the date lines. With `--resume`, so are the files of every paused-and-resumed run: they are copied at the pause and continued by a freshly opened engine. Full tier: 54/54 cases, 251 resumed runs.
- **`tests/epanet_files.rs`:** `hm run --pause-at` and then `hm resume` in separate processes reproduce the oracle's files (a paginated `STATUS FULL` report with a time statistic, and Net1).
- **`tests/input_error_report.rs`:** for 8,501 erroneous inputs (mutations of the corpus networks, reaching all 138 `setError` sites in input3.c), the input-error lines equal EPANET's byte for byte.
- **Mutations that fail the gate:**
  - skipping the `f32` rounding of heads, or reporting only when `htime > rtime`: 46 cases;
  - the trial-number width: 11 cases;
  - restoring the warning flag as 0 on resume: 3 cases;
  - restoring the page counter off by one, or reversing the closed-link search order: 4 of the 5 report cases. These were added for exactly these two gaps (see corpus/networks/features/README.md).

## Network validation (`validate.c`)

When `EN_openH` finds invalid data it writes one line per invalid object before "Error 110":
- tanks: 225 for invalid levels, 228 for an invalid volume curve;
- pumps: 226 for no curve or power, 227 for an invalid head curve;
- curves: 230 for repeated or falling x-values;
- GPVs: 231 for a one-point curve.

For an unconnected network (233) it writes 234, one line per junction, at most 10. `hm_core::Prepared::open` returns these lines with the error code.

**Tests:**
- `tests/validate_report.rs` mutates the corpus networks in 754 ways: tank levels, volume curves, curve points, pump curves, alone and in pairs. On the 682 that make EPANET fail, hm's whole report must equal EPANET's.
- The corpus cases `feat_tank_levels` (225 alone) and `feat_validate_errors` (228, 225 twice, 227, 226, 230 twice, 231) are checked by `hm check --epanet-files`.

**Only reachable through EPANET's API** (the input parser rejects them first with error 200): a pattern without data (232), a curve without data (231), and a GPV without a curve (206). hm writes their lines too, but no input file can produce them.
