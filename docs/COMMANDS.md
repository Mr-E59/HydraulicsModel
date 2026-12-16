# Commands: changing a run between steps (M11)

docs/INTEGRATION.md §4 and §8 are the design; this is what was built. Code: `crates/hm-core/src/command.rs` (the commands and the log's text form), `Simulation::apply` (`crates/hm-core/src/simulation.rs`), the oracle's `--commands` (`oracle/src/oracle.c`), `hm replay` and the `--commands` options of `hm` (`crates/hm-cli/src/main.rs`).

## Where a command applies

Only between `EN_nextH` and the next `EN_runH`, and before the first `EN_runH`: exactly where a toolkit user calls `EN_set*`. `Simulation::apply` returns `ApplyError::NotBetweenSteps` after `run_h` and `ApplyError::Ended` after the last `next_h`. Each applied command is appended to the run's log with the step it precedes (the number of `run_h` calls so far), the time and a client number. Refused commands change nothing and are not logged.

## The command set

Each command is a literal port of one branch of EPANET 2.3 (57d8bd8) with the solver open (`OpenHflag` set): the same validation, error codes, unit conversions and side effects. Values are in the model's units, as the toolkit takes them.

| command | EPANET call | effect | codes |
|---|---|---|---|
| `link_status` | `EN_setlinkvalue(EN_STATUS)` | `setlinkstatus`: open (1) or close (0); pumps get speed 1 or 0 and a re-opened closed constant-power pump its flow reset (`resetpumpflow`); valves lose their setting (`MISSING`) | 204, 207 (check valve), 211 (outside [0, 1], NaN) |
| `link_setting` | `EN_setlinkvalue(EN_SETTING)` | pumps: speed (`setlinksetting`); PRV, PSV, PBV: pressure (÷ `Ucf[PRESSURE]`); FCV: flow (÷ `Ucf[FLOW]`); TCV, PCV: as given (a PCV's resistance follows); pipes: the roughness (`EN_ROUGHNESS`: D-W ÷ 1000 `Ucf[ELEV]`, then `resistcoeff`; the pipe's `LinkSetting` keeps its old value, as in EPANET) | 204, 207 (GPV), 211 |
| `base_demand` | `EN_setbasedemand(node, category)` | base demand ÷ `Ucf[FLOW]` | 203, 253 (no such category; tanks have none) |
| `demand_pattern` | `EN_setnodevalue(EN_PATTERN)` | the first demand category's pattern; for a tank or reservoir its head pattern (used for reservoirs only); `*` = none | 203, 205 |
| `tank_level` | `EN_setnodevalue(EN_TANKLEVEL)` | reservoir: head, also its elevation, min and max; tank: level above the bottom, initial volume and **current volume**, head | 203, 263 (junction), 225 (outside min/max) |
| `emitter` | `EN_setnodevalue(EN_EMITTER)` | coefficient → `pow(Ucf[FLOW]/v, Qexp)/ecf` (through the mode's libm); a new emitter gets a starting flow of 1 | 203, 209 (negative); tanks and reservoirs: no effect, code 0 |
| `pattern_value` | `EN_setpatternvalue` | one factor | 205, 251 (period) |
| `curve_value` | `EN_setcurvevalue` | one existing point; tanks with that volume curve get new `Vmin`, `V0`, `Vmax` (fitted pump curves are not refitted, as in EPANET) | 206, 251, 230 (x out of order) |

Not ported: `EN_setcurvevalue` past the end of a curve, which adds a point in EPANET; hm returns its own code 299 (`command::NOT_SUPPORTED`) instead, because curve sizes are fixed for the run. Also not ported (no clear need yet, owner to decide, INTEGRATION.md §11): other `EN_set*` properties (diameters, lengths, minor losses, tank geometry, controls and rules, options). Adding one means a literal port plus random command scripts that use it (below).

Commands that change the model or `Prepared` (all but `link_status`) make the simulation keep a copy of the model as imported, so a restore can start from it.

## Units of command values (M12)

The `EN_set*` semantics above take values in the model's units, and so do command logs and `hm replay`. The bindings' `command` calls (C `hm_command`, Python `sim.command`, WASM `hm.command`) take values in the session's units: **metric by default** (docs/INTEGRATION.md §5a, docs/BINDINGS.md). Before applying, they convert the values to the model's units (`hm_stream::units::command_convert`):
- link settings by link type (PRV/PSV/PBV pressure, FCV flow, D-W pipe roughness);
- base demands and tank levels;
- emitter coefficients, through EPANET's internal coefficient;
- curve points, by curve type.

The log records the model-unit value actually applied, so a session driven in metric replays bit for bit through `hm replay` and the oracle.

## The command log (text)

One command per line, `#` starts a comment:

```text
STEP TIME CLIENT KIND ID [INDEX] VALUE [VALUE]
```

- `STEP`: the step the command precedes (0 = before the first `run_h`); `TIME`: the hydraulic time then, in seconds; `CLIENT`: a number for the sender.
- `ID`: the node, link, pattern or curve ID; `*` for "no pattern". An unknown ID gives EPANET's code for an unknown element (203, 204, 205, 206); hm writes it as `?`.
- `INDEX`: the demand category (`base_demand`), period (`pattern_value`) or point (`curve_value`), 1-based.
- Values are written in Rust's shortest round-trip form, so C's `strtod` reads the same bits.

| kind | arguments |
|---|---|
| `link_status` | link, value (0 or 1) |
| `link_setting` | link, value |
| `base_demand` | node, category, value |
| `demand_pattern` | node, pattern |
| `tank_level` | node, value |
| `emitter` | node, value |
| `pattern_value` | pattern, period, value |
| `curve_value` | curve, point, x, y |

An **authored script** may write `*` for every step: such a line applies at the first step boundary at or after its time. hm resolves it: `--resolved-out FILE` writes every command tried, with its actual step and time (refused ones too), and `--log-out FILE` the run's log (applied ones only). The corpus scripts are in `corpus/commands/*.script`, and their resolved forms, which the cases use, in `*.cmd`.

## Replay and the oracle

```bash
hm replay --inp corpus/networks/Net1.inp --commands corpus/commands/net1.cmd --command-codes net1.codes
```

```bash
oracle/build/epanet-oracle --inp corpus/networks/Net1.inp --out net1.eor --commands corpus/commands/net1.cmd --command-codes net1.codes
```

`hm replay` (also `hm dump`, `hm resume` and `hm run` with `--commands`) applies each line before the `run_h` of its step, as `epanet-oracle --commands` applies it through `EN_set*` before `EN_runH`. Both write one code per line with `--command-codes`. A line whose time does not match the run is an error on both sides, and so are lines left after the last step.

The command log is part of the state blob (docs/STATE_FORMAT.md), so `hm run --pause-at T --commands LOG --save F` and `hm resume --state F --commands LOG` continue a commanded run; the commands before the pause come from the blob and are skipped in the script.

## Verification

- **Corpus:** cases with a `commands` field (`net1_commands`, `net1_1s_commands`, `coverage_dw_commands`, `feat_valves_all_commands`, `feat_pumps_energy_commands`, `feat_report_average_commands`, `feat_report_range_commands`) cover every command kind, every valve type, SI and US units, both head-loss formulas used, a custom pump curve, a volume-curve tank, reservoirs, 1-s steps, and refusals with codes 204, 207, 211, 225, 230, 253. The manifest records each command's code (`command_codes`); `hm check` requires the same run hash and the same codes, also for every paused-and-resumed run and with `--observe`, and EPANET's `.out` and `.rpt` from `--epanet-files` (the two report cases move a reservoir under a time statistic). All seven reproduce on every reference build variant, and native portable equals WASM on them (`tools/wasm/portable_check.mjs` passes the log to both).
- **Random scripts on random networks** (`crates/hm-cli/tests/command_fuzz.rs`, part of `cargo test`): seeded random networks (loops, a reservoir with a head pattern, a tank, a pump with a 1- or 3-point curve, 0–3 valves of random types, emitters, patterns, a control; random units and H-W or D-W) and random scripts (every kind, unknown elements, invalid values, random times). The run hash, steps, last code and every code must equal the oracle's. The default is 25 networks × 3 scripts. With `HM_CMD_FUZZ_N=2000` and seeds 1, 2 and 4 (14 Dec 2026): 6,000 networks, 17,946 commanded runs, 89,280 commands of which 21,296 refused; all agreed. Removing any one of the side effects `tank_v`, emitter start flow, `link_status` on close, the pipe's new resistance or the pattern factor in `Prepared` fails the test.

## EPANET behaviour worth knowing (also in docs/EPANET_ISSUES.md)

- `EN_TANKLEVEL` on a tank sets the current volume, not only the initial one; on a reservoir it moves the elevation too.
- `EN_SETTING` on a pipe changes its roughness and resistance but not `LinkSetting`, so the exported setting of the pipe keeps its old value.
- `EN_EMITTER` on a tank or reservoir does nothing and returns 0.
- `EN_PATTERN` on a tank (not a reservoir) is stored but never used by hydraulics.
- `EN_setcurvevalue` does not refit 1- and 3-point pump curves; only custom (multi-point) pump curves, valve curves and tank volume curves see the change.
- EPANET writes the `.out` file in `EN_saveH`, after the run: its prolog holds the final model, and every period's pressure is computed from that period's head and the **final** elevation. A reservoir moved by `tank_level` therefore gets all its reported pressures against its last elevation. `hm-output` reproduces this at `finish` (it keeps each period's reservoir heads, also across a pause).
