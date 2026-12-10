# epanet-oracle dump format, version 1

One file (`.eor`) per simulation case. Written by the C oracle (`oracle/src/oracle.c`) and by the Rust engine (`hm dump`); both sides are read and written by one Rust implementation, `crates/hm-oracle-format`, which `oracle-diff` also uses. All integers and floats are little-endian; floats are IEEE-754 binary64 written bit for bit.

## Layout

```
"EPORACL1"            8 bytes magic
u32 header_len
header_len bytes      UTF-8 JSON header
records...            tagged records, in run order
'E' record            always last
```

## Header (JSON)

| key | meaning |
|---|---|
| `format_version` | `1` |
| `case`, `input`, `input_sha256` | case name, input path (relative to repo root), SHA-256 of the .inp |
| `settings` | `--set` overrides applied after `EN_open`, in order (seconds for times) |
| `force_no_quality` | `true` unless `--keep-quality` was given |
| `epanet_commit` | pinned EPANET commit the oracle was built from |
| `variant` | `pristine` or `instrumented` (with the iteration hook patch) for the C oracle; `hm` for the Rust engine |
| `mode` | Rust engine only: determinism mode, `D0` or `portable`. The C oracle does not write this key. |
| `resume` | Rust engine only, and only in a dump written by `hm resume` (docs/STATE_FORMAT.md): `{"step": N, "run_hash": "<16 hex>", "last_code": c}`. The file's first step record is step N; `run_hash` and `last_code` cover steps 0 to N-1, which ran before the pause. The end record's step count and run hash then cover the whole run, and verification continues the chain from `run_hash`. |
| `build` | `cc` (compiler version), `cflags`, `glibc`. For `hm`: `cc` is the rustc version, `cflags` is `hm <version> <profile>` |
| `open_error`, `setting_error`, `openh_error` | EPANET codes from `EN_open`, `--set`, and `EN_openH`/`EN_initH` |
| `level`, `from_step`, `to_step` | `hashes`, `full` or `iter`, and the step range for full/iter data (`to_step` -1 = to the end) |
| `counts` | `nodes`, `links`, `junctions`, `tanks` (tanks + reservoirs), `pumps`, `coeffs` (off-diagonal matrix entries) |
| `step_arrays`, `iter_arrays` | ordered array registry: `name`, `kind`, `dtype` (`f64`, `u8`, `i64`), `len` |
| `node_ids`, `link_ids` | EPANET IDs in index order (index 1 first) |

## Records

| tag | body |
|---|---|
| `S` | `u32 step, i64 t, i64 tstep, i32 runH_code, i32 nextH_code, u64 hash[n_step_arrays], u64 step_hash` |
| `F` | same as `S`, then each step array's raw data in registry order |
| `I` | `u32 step, i32 iteration, u8 stage, i32 errcode`, then for each iter array: `u64 hash`, raw data |
| `X` | `i32 code`: the case failed at input or solver set-up (an expected outcome for error cases) |
| `E` | `u32 n_steps, u64 run_hash, i32 last_nonzero_code` |

`t` is the hydraulic time returned by `EN_runH`; `tstep` is the step returned by `EN_nextH` (0 on the last step). A step's state is captured **after `runH` and before `nextH`**, so it is the solved state at time `t`. Tank volumes are pre-update (`nextH` integrates them to `t + tstep`).

## Step arrays

EPANET arrays are 1-based; elements `1..N` are exported (index 0 is dropped). Element `k` of a node or link array is the node or link with ID `node_ids[k]` or `link_ids[k]`.

| name | kind | dtype | len | content |
|---|---|---|---|---|
| `IntScalars` | scalar | i64 | 3 | `Htime`, `Iterations`, `DeficientNodes` |
| `SolverScalars` | scalar | f64 | 8 | `RelativeError`, `MaxHeadError`, `MaxFlowChange`, `DemandReduction`, `LeakageLoss`, `RelaxFactor`, `Dsystem`, `Emax` |
| `FlowBalance` | scalar | f64 | 8 | `totalInflow`, `totalOutflow`, `consumerDemand`, `emitterDemand`, `leakageDemand`, `deficitDemand`, `storageDemand`, `ratio` |
| `NodeHead`, `NodeDemand`, `FullDemand`, `DemandFlow`, `EmitterFlow`, `LeakageFlow` | node | f64 | nodes | |
| `LinkFlow`, `LinkSetting` | link | f64 | links | |
| `LinkStatus` | link | u8 | links | EPANET StatusType |
| `OldStatus` | link+tank | u8 | links + tanks | |
| `TankVolume` | tank | f64 | tanks | `Tank[i].V` (reservoirs included) |
| `PumpEnergy` | pump*8 | f64 | 8 × pumps | `TimeOnLine`, `Efficiency`, `KwHrsPerFlow`, `KwHrs`, `MaxKwatts`, `TotalCost`, `CurrentPower`, `CurrentEffic` |

Internal units are EPANET's: feet, cfs, seconds, regardless of the input's units.

## Iteration arrays (instrumented build, `--level iter`)

One `I` record per hook call inside `hydsolve()`:

| stage | captured after | meaning of the matrix arrays |
|---|---|---|
| 1 | `matrixcoeffs()` | `Aii`, `Aij`, `F` = assembled system; `P`, `Y` = link coefficients |
| 2 | `linsolve()` | `Aii`/`Aij` overwritten by the Cholesky factor, `F` by the head solution (EPANET solves in place) |
| 3 | `newflows()` and the convergence test | `LinkFlow`, `NodeHead` updated |

Arrays: `P`, `Y` (links), `Aii`, `F` (junction rows, in the solver's reordered row order), `Aij` (`coeffs`), `Xflow` (nodes), `LinkFlow`, `NodeHead`, `LinkStatus`. The matrix arrays are in EPANET's minimum-degree order, so element indexes do not map to node IDs.

## Hashes

```
h = 0xcbf29ce484222325
for each 8-byte little-endian word w of the data (last partial word zero-padded):
    h = (h XOR w) * 0x100000001b3   (mod 2^64)
```

- array hash = hash of that array's bytes
- step hash = hash of the concatenated array hashes (as u64 LE)
- run hash = hash of the concatenated step hashes

This is a change detector, not a security hash. `tools/oracle-diff` recomputes the whole chain (`oracle-diff info FILE`), starting from the `resume` header's run hash when there is one.

The run hash depends only on the records, not on the header, so an `hm` dump and an oracle dump of the same case have the same run hash when their states are identical. `crates/hm-oracle-format/tests/reference.rs` checks that reading a reference dump and writing it again reproduces it byte for byte, at every level.
