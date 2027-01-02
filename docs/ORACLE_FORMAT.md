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
| `force_no_quality` | `true` unless `--keep-quality` or `--quality` was given |
| `quality` | Only in a dump made with `--quality`: `mode` (`live` or `saved`), `analysis` (`chem`, `age`, `trace`), `type_option` (the `--quality-type` option, empty if the file's own analysis ran). See "Quality records". |
| `epanet_commit` | pinned EPANET commit the oracle was built from |
| `variant` | `pristine` or `instrumented` (with the iteration hook patch) for the C oracle; `hm` for the Rust engine |
| `mode` | Rust engine only: determinism mode, `D0` or `portable`. The C oracle does not write this key. |
| `resume` | Rust engine only, and only in a dump written by `hm resume` (docs/STATE_FORMAT.md): `{"step": N, "run_hash": "<16 hex>", "last_code": c}`. The file's first step record is step N; `run_hash` and `last_code` cover steps 0 to N-1, which ran before the pause. The end record's step count and run hash then cover the whole run, and verification continues the chain from `run_hash`. |
| `build` | `cc` (compiler version), `cflags`, `glibc`. For `hm`: `cc` is the rustc version, `cflags` is `hm <version> <profile>` |
| `open_error`, `setting_error`, `openh_error` | EPANET codes from `EN_open`, `--set`, and `EN_openH`/`EN_initH` |
| `level`, `from_step`, `to_step` | `hashes`, `full` or `iter`, and the step range for full/iter data (`to_step` -1 = to the end) |
| `counts` | `nodes`, `links`, `junctions`, `tanks` (tanks + reservoirs), `pumps`, `coeffs` (off-diagonal matrix entries) |
| `step_arrays`, `iter_arrays` | ordered array registry: `name`, `kind`, `dtype` (`f64`, `u8`, `i64`), `len` |
| `quality_arrays` | Only with `quality`: the registry of the quality arrays, in the same form. Kind `segment` has `len` 0: its length is in each record. |
| `node_ids`, `link_ids` | EPANET IDs in index order (index 1 first) |

## Records

| tag | body |
|---|---|
| `S` | `u32 step, i64 t, i64 tstep, i32 runH_code, i32 nextH_code, u64 hash[n_step_arrays], u64 step_hash` |
| `F` | same as `S`, then each step array's raw data in registry order |
| `I` | `u32 step, i32 iteration, u8 stage, i32 errcode`, then for each iter array: `u64 hash`, raw data |
| `Q` | Only with `--quality`: `u32 step, i64 t, i64 tstep, i32 runQ_code, i32 nextQ_code, u32 n_segments, u64 hash[n_quality_arrays], u64 step_hash` |
| `R` | same as `Q`, then each quality array's raw data in registry order |
| `Y` | Only with `--quality`, just before `E`: `u32 n_quality_steps, u64 quality_run_hash, i32 last_nonzero_code` (also a failed `EN_openQ` or `EN_initQ`) |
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

## Quality records (`--quality`, phase 2a)

`epanet-oracle --quality live|saved` also runs EPANET's water-quality engine and adds `Q` or `R` records with a hash chain of their own. The `S`/`F` records and the run hash stay those of the hydraulics. Without the option the dump is byte-identical to one from before the option existed.

| mode | how quality runs | hydraulics it reads | where the records are |
|---|---|---|---|
| `live` | `EN_openQ` and `EN_initQ` after `EN_initH`; then per step `EN_runH`, `EN_runQ`, `EN_nextH`, `EN_nextQ` | the solver's arrays in memory (64-bit) | each `Q` after its step's `S` |
| `saved` | the whole hydraulic run first, saved to EPANET's hydraulics file; `EN_closeH`; then `EN_openQ`, `EN_initQ` and the `EN_runQ`/`EN_nextQ` loop, as `EN_solveQ` does | the file (32-bit) | all `Q` after the last `S` |

The two modes give different bits, so each has its own reference hash in `results/manifest-quality.json`. With rules or a late report start they differ by more than rounding (docs/EPANET_ISSUES.md, "Quality beside the hydraulics"). `EN_stepQ` is not used.

Options: `--quality-type age | trace=NODE | chem[=NAME[,UNITS]]` replaces the file's analysis through `EN_setqualtype`, after the `--set` overrides. `--epanet-files` works with `saved` only, and then writes the quality results into `.out` and `.rpt`. `--level full` and the step range apply to both kinds of record. A failed `EN_runQ`/`EN_nextQ` (code above 100) ends the run.

One record covers one `EN_runQ`/`EN_nextQ` pair: the time `t` at which `EN_runQ` was called and the whole hydraulic step `tstep` over which `EN_nextQ` moved the water, in several quality time steps. Two capture points:

- **After `EN_runQ`** (live: before `EN_nextH`): the state at time `t`. `EN_runQ` has already turned round the segments of pipes whose flow reversed. These are the values EPANET writes to `.out` for time `t`, as 32-bit floats (it averages a link just before turning its segments round, so `LinkQual` can differ in the last bits).
- **After `EN_nextQ`**: what the transport from `t` to `t + tstep` produced. On the last step `tstep` is 0 and nothing moves.

| array | captured | kind | dtype | len | content |
|---|---|---|---|---|---|
| `QualIntScalars` | after `EN_runQ` | scalar | i64 | 2 | `Qtime`; `segCount`, EPANET's own count of segments (not decremented for tank segments, so not always `n_segments`) |
| `NodeQual` | after `EN_runQ` | node | f64 | nodes | `NodeQual` |
| `LinkQual` | after `EN_runQ` | link | f64 | links | average quality, EPANET's `avgqual()` |
| `TankQual` | after `EN_runQ` | tank | f64 | tanks | `Tank[i].C`: the quality of the water leaving (reservoirs: the initial value) |
| `SegCount` | after `EN_runQ` | link+tank | i64 | links + tanks | segments in each link, then in each tank or reservoir (0 for reservoirs) |
| `SegVolume`, `SegConc` | after `EN_runQ` | segment | f64 | `n_segments` | volume and concentration of every segment: link 1's from first to last, link 2's, …, then the tanks' |
| `PipeRate` | after `EN_nextQ` | link | f64 | links | `PipeRateCoeff`, the reaction rate (mass/ft³/day) of the last quality time step. `EN_runQ` may reset it, so `.out` shows it for the *next* time. |
| `SourceMass` | after `EN_nextQ` | node | f64 | nodes | `Smass`, a source's mass inflow rate (mass/s) in the last quality time step; 0 where there is no source |
| `MassBalance` | after `EN_nextQ` | scalar | f64 | 6 | `initial`, `inflow`, `outflow`, `reacted`, `final`, `ratio` |
| `ReactTotals` | after `EN_nextQ` | scalar | f64 | 4 | `Wbulk`, `Wwall`, `Wtank`, `Wsource` (running sums, from the report start on) |

**Segment order.** The first segment is the one at the link's downstream end, which leaves next; the last is at the upstream end. In a tank the first is the oldest water. A two-compartment tank has the stagnant zone first and the mixing zone last. Pumps and valves have no volume, but they hold a segment while water passes, so they have segments too.

**Units** are EPANET's internal ones: ft³, seconds, and mass per ft³ (`mg/L` × 28.317); hours for age, percent for a trace.

**Not dumped:** the flow directions, the sorted node order and the wall coefficients (`FlowDir`, `SortedNodes`, `Rc`). They show only through the arrays above. Adding an array later changes every quality hash.

## Hashes

```
h = 0xcbf29ce484222325
for each 8-byte little-endian word w of the data (last partial word zero-padded):
    h = (h XOR w) * 0x100000001b3   (mod 2^64)
```

- array hash = hash of that array's bytes
- step hash = hash of the concatenated array hashes (as u64 LE)
- run hash = hash of the concatenated step hashes
- quality step hash and quality run hash: the same over the quality arrays' hashes and the `Q`/`R` records; they never enter the run hash

This is a change detector, not a security hash. `tools/oracle-diff` recomputes the whole chain (`oracle-diff info FILE`), starting from the `resume` header's run hash when there is one.

The run hash depends only on the records, not on the header, so an `hm` dump and an oracle dump of the same case have the same run hash when their states are identical. `crates/hm-oracle-format/tests/reference.rs` checks that reading a reference dump and writing it again reproduces it byte for byte, at every level.
