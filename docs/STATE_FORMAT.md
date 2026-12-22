# State blob (pause and resume)

M7 of docs/PHASE1_PLAN.md. The engine's complete run state can be saved between two time steps and restored, in this process or another one, and in a native build or the WASM build (M8). The restored run continues bit for bit: its run hash equals an uninterrupted run's. The code is in `crates/hm-core/src/state/blob.rs`; the blob is produced by `State::save` and read by `State::restore`.

## Where a run can pause

A run pauses at a step boundary: after `EN_nextH` has advanced the clock and before the next `EN_runH`. At that point everything the next step reads is in `State`:

- `run_hyd` and `next_hyd` take the `Model` and `Prepared` as shared references, so a run cannot change them;
- `Workspace` is scratch, and the next step writes it before reading it;
- the libm is stateless.

So `State` plus the model is the whole simulation. Commands (M11, docs/COMMANDS.md) are the one way the model and `Prepared` change during a run, and only between steps: their log travels in the blob (below) and is replayed on restore. `hm check --resume` tests both claims: it restores every blob into an engine opened afresh from the input file, and it overwrites the new workspace with NaN and `u32::MAX` (`Workspace::scramble`) before continuing.

## Layout (format version 4)

Little-endian throughout; floats are raw IEEE-754 bits (NaN payloads and the sign of zero survive).

| part | content |
|---|---|
| magic | `HMSTATE\0` (8 bytes) |
| `u32` | format version: 4. Version 1 (M7) hashed the model's `Debug` text; version 3 (M10) added the report options to the model, which changes every model hash; version 4 (M11) puts the command log at the start of the extension and hashes the model as imported (see "Commands"). |
| `u8` | determinism mode: 0 = D0, 1 = portable |
| `u32` + bytes | engine version, e.g. `hm-core 0.13.0 epanet 57d8bd8` |
| `u64` | model hash of the model as imported, before any command (see below) |
| `u32` × 4 | nodes, links, tanks, pumps |
| `State` fields | in declaration order (below); each array as `u32` length + elements |
| `u32` + bytes | extension: the command log (`HMCL`, below), then opaque bytes from the caller |
| `u64` | checksum: FNV-1a 64 over every byte before it |

`State` fields, in order:

- `f64` arrays: `node_head`, `node_demand`, `full_demand`, `demand_flow`, `emitter_flow`, `leakage_flow` (nodes), `link_flow`, `link_setting` (links);
- `u8` status codes: `link_status` (links), `old_status` (links, then tanks);
- `tank_v` (tanks);
- leakage carry-overs: a `u8` flag (0 = none, 1 = present), then `qfa` and `qva`;
- `link_r` (links), then `pump_h0`, `pump_r`, `pump_n` (pumps);
- solver scalars: 8 `f64` (relative error, max head error, max flow change, demand reduction, leakage loss, relax factor, `Dsystem`, `Emax`), then `iterations` and `deficient_nodes` as `i64`;
- pump energy: count, then 8 `f64` per pump, in the dump's field order;
- flow balance: 8 `f64`;
- `halt` as `u8`, then `htime` and `rtime` as `i64`.

`State::save` destructures `State` without `..`, so a new field does not compile until it is written to the blob. Bump the format version whenever the layout, or the meaning of a field, changes.

### What restore refuses

`State::restore` checks, in order:

1. the magic and the checksum. Any damaged byte is caught; the tests flip every byte of a blob in turn.
2. the format version;
3. the mode: a D0 state is not a portable state;
4. the engine version;
5. the model hash;
6. every count and array length, against the state the given model initialises;
7. every status code, and that no bytes trail.

The **model hash** is FNV-1a 64 over the tag `hm-model\0` and a canonical byte encoding of the whole `Model` (`crates/hm-core/src/model/canon.rs`):
- `f64` as raw IEEE-754 bits, little-endian;
- integers little-endian at their own width (`usize` as `u64`);
- `bool` and enum codes as one byte;
- strings and vectors as a `u64` length followed by the elements;
- `Option` as a 0/1 byte followed by the value;
- structs as their fields in declaration order.

Each struct is encoded by destructuring it without `..`, so a new model field does not compile until it is encoded. So the hash covers every imported value, the `--set` overrides included; a one-ULP change to one pipe length changes it.

The encoding depends only on the values, not on how rustc prints them or on field names, so a native build and the WASM build agree, and so do builds before and after a compiler upgrade. M7's version printed the model with `Debug`, which the review of #14 flagged. `tests/state_blob.rs` pins the hash of a test model, so an accidental change to the encoding fails. A deliberate change needs a new format version.

### The extension

`Simulation::save_state` writes the run's command log first (M11):

| part | content |
|---|---|
| magic | `HMCL` |
| `u64` | step: the number of `run_h` calls so far |
| `u64` | number of commands |
| per command | `step` `u64`, `t` `i64`, `client` `u32`, kind `u8`, two indices `i64`, two values `f64` (bits) |

The rest is the caller's. `Simulation::restore_state` checks the blob against the hash of the model as imported, puts the model and `Prepared` back to the imported ones (a copy is kept once a command first changes them), replays the log's commands on them (their state effects land on a scratch copy and are discarded), and only then takes the state from the blob. So a commanded run pauses and resumes like any other: `hm check --resume` pauses the commanded corpus cases too.

The core does not read the caller's part. `hm` puts the dump's hash chain there (`EORCHAIN`, the paused step, the run hash of the steps before it, and the last nonzero code). `hm resume` can then write a dump that starts at the paused step and still ends with the whole run's step count and run hash. The resumed `.eor` records that chain in an optional `resume` header field (docs/ORACLE_FORMAT.md), so it verifies on its own.

## Command line

```bash
hm run --inp corpus/networks/Net1.inp --pause-at 43200 --save net1.hms
```

```bash
hm resume --inp corpus/networks/Net1.inp --state net1.hms --out net1.resumed.eor
```

`hm run` stops before the first step at or after `--pause-at` seconds of simulated time. Give `hm resume` the same input and `--set` values; any other model is refused.

## Audit: what EPANET writes during a run

Every value that EPANET's hydraulics (57d8bd8, `hydraul.c`, `hydsolve.c`, `rules.c`, `report.c` state effects) write while a run is in progress, and where it lives here. Inputs that a run never writes (network data, curves, patterns, options, controls, rules) are in `Model`. What `EN_openH` derives (sparse structure, pump curve fits) is in `Prepared`.

| EPANET | here | kind |
|---|---|---|
| `NodeHead`, `NodeDemand`, `FullDemand`, `DemandFlow`, `EmitterFlow`, `LeakageFlow` | `node_head`, `node_demand`, `full_demand`, `demand_flow`, `emitter_flow`, `leakage_flow` | State |
| `LinkFlow`, `LinkSetting`, `LinkStatus`, `OldStatus` | `link_flow`, `link_setting`, `link_status`, `old_status` | State |
| `Tank[].V` | `tank_v` | State |
| `Leakage[].qfa`, `.qva` | `leak_q` | State |
| `LinkR` of a PCV (`setlinksetting`, controls, rules) | `link_r` | State |
| `Pump[].H0`, `.R`, `.N` (`pumpcoeff` rewrites them for custom curves) | `pump_h0`, `pump_r`, `pump_n` | State |
| `RelativeError`, `MaxHeadError`, `MaxFlowChange`, `DemandReduction`, `LeakageLoss`, `RelaxFactor`, `Dsystem`, `Emax`, `Iterations`, `DeficientNodes` | `solver` | State |
| `Pump[].Energy` | `energy` | State |
| `FlowBalance` | `flow_balance` | State |
| `Haltflag` | `halt` | State |
| `Htime`, `Rtime` | `htime`, `rtime` | State |
| `Hydstep` | local to `next_hyd` | not state: recomputed every step (a dead `State::hydstep` field was removed in M7) |
| `P`, `Y`, `Xflow`, `Aii`, `Aij`, `F`, the factorisation's temporaries | `Workspace` | scratch |
| the rule action list, `Hydbalance` | locals | freed within the step |
| `Qtime`, quality arrays | — | quality is never opened (hydraulics only) |
| report-file state (`writehydstat`, `writeruleaction` text) | — | text only; the one state effect (`OldStatus`) is in `old_status` |

### Which fields the gate can see

To show that the gate can fail, each field was in turn restored from `State::init` instead of from the blob (the mutation runs in the M7 log). These fields then broke the gate:

- `node_head`, `link_flow`, `tank_v`, `htime` and `flow_balance` break almost every case;
- `link_status`, `link_setting`, `solver`, `energy` and `rtime` break 14 to 27 of the 31 quick cases (counted before `feat_pcv_control` was added);
- `node_demand`, `emitter_flow` and `leak_q` break 2 to 4 cases;
- `link_r` breaks only `feat_pcv_control`, which was added for it. Every other PCV in the corpus has a minor loss of 0, which makes its setting irrelevant.

These mutations change nothing, for reasons the code shows:

- `full_demand`, `demand_flow`, `leakage_flow`: `demands()` and the solver rewrite the junction entries before reading them, and the other entries stay 0. Restoring them as NaN does break the gate, because those other entries are exported.
- `old_status`: it changes only through `writehydstat`, which rewrites it every step when `[REPORT] STATUS` is on, and on error 110, which ends the run.
- `pump_h0`, `pump_r`, `pump_n`: constant except for custom-curve pumps, whose coefficients `pumpcoeff` rewrites on every iteration.
- `halt`: when it is set, `next_hyd` ends the run, so no boundary ever sees it true.

They stay in the blob anyway, so that it is a complete snapshot and does not depend on these arguments.
