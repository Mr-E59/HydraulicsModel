# Bindings: C, Python, WebAssembly (M12)

docs/INTEGRATION.md §7, §9 and §10 are the design; this is what was built. The three bindings share one Rust layer (`hm_capi::session`, `hm_capi::export`, `hm_stream::spec`), so they behave the same:

| crate | what | tests |
|---|---|---|
| `hm-capi` | the C ABI (`include/hm.h`; `cdylib` and `staticlib`) and the Rust session and export layer | `tests/c_example.rs` (compiles and runs `examples/stream_eor.c`), `tests/capi.rs` |
| `hm-py` | the Python package `hm` (PyO3, `abi3`, Python ≥ 3.11) | `crates/hm-py/tests/test_hm.py`, run by `tools/py_matrix.sh` |
| `hm-wasm` | subscriptions in the WASM session (`tools/wasm/hm.mjs`) | `tools/wasm/portable_check.mjs` |

## A session

One run of one model, driven from one thread:
- **open**: `.inp` text or a file, `KEY=VALUE` settings as `hm dump --set`, mode D0 or portable. With `track_hash`, the session keeps the `.eor` hash chain (the run hash the manifest holds). An input or set-up error still opens a session without steps; its EPANET code is `open_error`.
- **step**: `EN_runH` + `EN_nextH`. **run**: step until the end, a pause, or a time (at a step boundary).
- **pause**: a flag that `run` checks at every step boundary. It can be set from any thread, for example a subscription callback.
- **commands**: a command-log line without step and time, `KIND ID [INDEX] VALUE [VALUE]` (docs/COMMANDS.md), applied between steps. The result is EPANET's code; applied commands are logged (`command_log`, which `hm replay` reruns).
- **save / restore**: the state blob (docs/STATE_FORMAT.md), with the command log and the hash chain.
- **units**: the session's unit system (below), **metric by default**. Subscriptions that name no units use it, and command values are given in it.
- **the end of a run**: when `run` or `step` ends the run, every subscription's stream ends and the call returns only after every callback has delivered everything. `close_streams` does the same mid-run.

## Units (docs/INTEGRATION.md §5a)

The engine computes in EPANET's internal units (ft, cfs) always: that is D0. Every interface here offers three unit systems:

| system | values | use |
|---|---|---|
| `metric` (**default**) | flow in L/s (or `LPM`, `MLD`, `CMH`, `CMD`, `CMS`), head and lengths m, pressure m of water, velocity m/s, volume m³, diameter and D-W roughness mm | people and new tools |
| `model` | the `.inp`'s own units, exactly as `EN_getnodevalue` / `EN_getlinkvalue` return them | toolkit-compatible values |
| `internal` | the engine's values (ft, cfs, ft³), as the `.eor` dump holds them | bit-exact checks |

- **metric** = `internal × EPANET's constant` (`MperFT`, `LPSperCFS`, ..., `M3perFT3` from `types.h`). That is one multiply per value while the engine fills the slot, so slots stay exportable without a copy. A valve setting that is `MISSING` stays `MISSING`.
- **model** mirrors the toolkit getters, quirks included: `flow` is 0 for a closed link, and `tank_volume` is recomputed from the head (`EN_TANKVOLUME`), where internal and metric give the engine's stored volume.
- **head loss:** `headloss` is the head loss across the link (`EN_HEADLOSS`). `unit_headloss` is EPANET's report quantity: per 1000 of length for pipes (the same number in every system), the head loss for pumps and valves.
- **Not converted:** pump energy statistics, solver scalars and the flow balance stay as EPANET stores them. The catalog's `field_units` metadata states the unit of every subscribed field, and `units` the system (e.g. `metric (L/s)`).
- **Command values** are given in the session's units. They are converted to the model's units before they are applied (`hm_stream::units::command_convert`): emitter coefficients go through EPANET's internal coefficient with `pow` from the run's libm, curve points by curve type. The command log records the model-unit value actually applied, so `hm replay` and the oracle's `EN_set*` replay reproduce the run bit for bit whatever units the caller used.
- **Choosing:** C `hm_set_units(s, "metric", "CMH")`; Python `Simulation(..., units="metric", flow_units=None)` or `sim.set_units(...)`; WASM `hm.setUnits('model')`. Per subscription: `"units"` and `"flow_units"` in the spec, or the `units=`/`flow_units=` keywords.
- **`hm summary --inp NET.inp [--units model|internal] [--flow-units CMH]`** prints a run's extremes (pressure, head, demand, flow, velocity, tank volumes), metric by default.

**Gates** (`crates/hm-capi/tests/units.rs`, `crates/hm-cli/tests/summary.rs`, the Python and WASM tests):
- `model` equals the oracle's `EN_get*` values (`epanet-oracle --values`) bit for bit at every step, on 56,522 values of 7 cases: Net1 (US), `coverage_dw` (SI, kPa, D-W), `coverage`, all valve types, pumps, and two commanded runs.
- `metric` equals internal × constant bit for bit on 24,994 values: US and SI cases, in L/s, m³/h and ML/d.
- Commands given in metric on four commanded cases (US and SI; valves, pumps, emitters, curves, tank levels) are logged in model units. The log replays to the same run hash through `hm replay`'s engine and through the oracle's `EN_set*`. The same holds in Python against `hm replay`.
- Metric is the default in C, Python and WASM: the WASM gate compares every frame's metric head, demand and flow with internal × constant on 44 cases.

## Subscriptions

A JSON spec, the same for C, Python (as keyword arguments) and WASM:

```json
{"fields": ["head", "flow"], "nodes": ["J1", 3], "links": "all",
 "units": "metric", "flow_units": "LPS", "delivery": "record", "slots": 8,
 "rate": {"every_steps": 1}, "phase": "solved", "events": true, "max_events": 256}
```

- **fields:** default all (`hm_stream::Field`). Nodes and links are IDs or 0-based indices.
- **units:** `metric` (with `flow_units`), `model` or `internal`; without it, the session's (metric unless chosen otherwise).
- **delivery:**
  - `record`: every snapshot, lossless; the engine waits for a slow reader.
  - `display`: frames on demand; the engine never waits (docs/INTEGRATION.md "M11 as built").
- **rate:** `every_steps`, `every_seconds`, or `per_second` (wall clock; not in WASM).
- Ring slots are allocated when you subscribe; a step never allocates.

### Tables

Every snapshot has element tables and two more. They are the same schemas as the IPC encoder's (`hm_stream::encode`):

| table | rows | columns |
|---|---|---|
| `nodes`, `links` | selected elements, EPANET order | `index` (int32, EPANET's 1-based index), one column per field |
| `tanks`, `links_tanks`, `pumps` | all tanks / links then tanks / pumps | `index`, the fields of that domain (`energy` is a fixed-size list of the 8 statistics) |
| `scalars` | one | `Htime`, `Iterations`, `DeficientNodes` (int64), the solver scalars and the flow balance (f64) |
| `steps` | one | `seq`, `step`, `t`, `tstep`, `code`, `phase`, `skipped`, `events_dropped` |
| `events` | one per event | `t`, `kind`, `element`, `old`, `new`, `detail` |

Status codes are `uint8`. The catalog (`nodes`, `links`, `codes`) gives IDs, element types and code names. Its schema metadata holds the model hash, engine version, EPANET commit and units.

### Zero copy

A snapshot taken from the ring keeps its slot held until it, and everything exported from it, is released. The engine skips held slots: in record mode it waits for a free one; in display mode it skips the frame.
- Every **f64 column** (all float fields, in either unit system, and the pump `energy` list) is an Arrow buffer pointing straight into the slot: 64-byte aligned, no copy.
- **Codes** (`uint8`) and **integer scalars** (`int64`) are converted: small copies. The `index` column is built once per subscription and shared.
- So keep a snapshot only as long as you need it, and copy what you keep, or you hold ring slots.

### Kept snapshots: stalls and warnings

In record mode the engine waits for a free slot. If every slot is held by snapshots the reader kept, and the reader itself is idle, nothing can free a slot. The reader is idle when it is waiting for the next snapshot, or when it runs on the engine's own thread (a `step()` then `next()` loop). After a one-second grace (another thread could still drop a snapshot), the subscription is marked stalled and loses that step's snapshot, the engine finishes the step, and `step`/`run`/`hm_step`/`hm_run` fail with a clear message instead of hanging:

> record subscription stalled: all 3 ring slots are held by snapshots you kept, and the reader is waiting for the next one, so the engine cannot deliver it; copy what you keep (e.g. numpy.array(s['head'])) instead of keeping snapshots, or use more slots

Releasing the snapshots lets the run continue. In display mode the same situation only drops frames, and a one-time warning reports it: a Python `RuntimeWarning`, or C `hm_warning(s)`.

### Water quality is requested but not run

hm runs hydraulics only. If the `.inp` asks for a quality analysis (chemical, age or trace), every interface says so once, right after opening: C `hm_warning(s)`, a Python `RuntimeWarning` from `Simulation(...)`, WASM `hm.warning()` (`hm_warning`), and the command line on stderr (`dump`, `run`, `resume`, `replay`, `summary`, `bench`). Any quality values in the output, such as the quality columns of a `.out` file, are not results. An input that cannot open gives its error code and no warning.

## C (`hm.h`)

```bash
cargo build --release -p hm-capi
```

```bash
cc -I crates/hm-capi/include prog.c target/release/libhm_capi.a -lpthread -ldl -lm
```

`hm.h` copies the Arrow C Data and C Stream Interface structs from the Arrow specification (guarded, so Arrow's own header can come first). No Arrow library is needed. Functions return 0 (or a count or flag) on success and −1 on error; `hm_last_error()` gives the thread's last message.

- **Sessions:** `hm_open`, `hm_open_file`, `hm_open_error`, `hm_set_units`, `hm_step`, `hm_run(until)` (0 ended, 1 paused, 2 reached), `hm_pause`, `hm_close_streams`, `hm_warning`, `hm_time`, `hm_step_index` (steps run so far), `hm_is_done`, `hm_run_hash`, `hm_command`, `hm_command_log`, `hm_save_state`, `hm_restore_state`, `hm_close`.
- **Subscriptions:**
  - `hm_subscribe(spec_json)` and `hm_unsubscribe`;
  - `hm_sub_next(timeout_ms)` returns a snapshot handle; `hm_sub_closed`;
  - `hm_sub_set_callback(cb, user)`: `cb` runs on a reader thread for every snapshot;
  - `hm_sub_stream(table)`: an `ArrowArrayStream`, one struct array per snapshot;
  - `hm_sub_catalog(name)`.
- **Snapshots:** `hm_snapshot_get_info` and `hm_snapshot_table(name, ArrowArray*, ArrowSchema*)`; a snapshot from `hm_sub_next` is freed with `hm_snapshot_release`. The schema pointer may be NULL: a table's schema is the same for every snapshot, so a reader that kept it from the first call imports later arrays with it and skips rebuilding the schema each step (M13: the IPC server does this).
- **Threads:** a session is used by one thread at a time. `hm_pause` and everything on subscriptions and snapshots may be called from any thread. Closing a session ends its streams; a subscription handle is then freed with `hm_unsubscribe(NULL, sub)`.

`examples/stream_eor.c` runs a case (and, given one, its command log through `hm_command`). It receives every step on a callback thread (or with `--poll`, through `hm_sub_next`), rebuilds the oracle's run hash from the Arrow arrays, and can write the arrays.

**Gate:** all 46 quick-tier cases, commanded ones included, give the manifest's run hash, steps and last code through the C program. The arrays it received equal the `--level full` dump byte for byte (Net1, Net3, `coverage_dw`, `feat_pumps_energy_commands`).

## Python (`hm`)

```bash
uvx --from 'maturin>=1.9,<2' maturin build --release -m crates/hm-py/Cargo.toml -o target/wheels
```

One wheel per platform (`cp311-abi3`) covers Python 3.11 and later. It links neither libpython nor NumPy, and depends on nothing. Python 3.11 is the floor because the buffer protocol entered the stable ABI then.

```python
import hm, numpy as np, pyarrow as pa

sim = hm.Simulation("corpus/networks/Net1.inp", track_hash=True)
sub = sim.subscribe(fields=["head", "flow", "status"], delivery="record",
                    callback=lambda s: print(s.step, np.frombuffer(s["head"])[:3]))
sim.run()                        # the GIL is released; the callback runs meanwhile
print(sim.run_hash())            # (steps, run hash, last code), as hm and the manifest give them

sim = hm.Simulation("corpus/networks/Net1.inp")
sub = sim.subscribe(fields=["head"], nodes=["10", "11"])
sim.step()
snap = sub.next(timeout=1)
batch = pa.record_batch(snap.table("nodes"))   # no copy of head
sim.command("link_status 12 0")                 # EPANET's code: 0
```

- `Simulation(inp, settings=None, mode="D0", track_hash=False, units="metric", flow_units=None)`: `step()`, `run(until=None)`, `pause()` (any thread, also during `run`), `command(line)` (values in the simulation's units), `command_log()`, `run_hash()`, `save_state()`, `restore_state(blob)`, `subscribe(...)`, `unsubscribe(sub)`, `close_streams()` (waits until callbacks have delivered everything), `set_units(units, flow_units=None)`; `units`, `time`, `step_index`, `done`, `open_error`, `node_ids`, `link_ids`. Other methods raise RuntimeError while another thread is running the simulation.
- `Subscription`: `next(timeout)`, `try_next()`, iteration, `stream(table)` (`__arrow_c_stream__`), `catalog(name)`, `tables`, `closed`, `lost`.
  - With `callback=`, a reader thread calls it for every snapshot.
  - An exception in a callback pauses the run and is raised by `run()` or `step()`. The reader keeps draining, so a record-mode engine never stalls on it.
- `Snapshot`: `table(name)` and `column(field)` (also `snap[field]`); `step`, `t`, `tstep`, `code`, `seq`, `skipped`, `fields`.
- Tables and columns implement the Arrow PyCapsule Interface (`__arrow_c_array__`, `__arrow_c_schema__`). Columns also implement the buffer protocol: format `d` for f64 (no copy), `B` codes, `q` integers, read-only. Each column also has `address`, the memory address of its values, and `to_list()`.

**Test matrix** (`tools/py_matrix.sh`, 16 Dec 2026). One wheel, three fresh uv environments:

| environment | versions | result |
|---|---|---|
| np126 | Python 3.12.3, NumPy 1.26.4, PyArrow 21.0.0, Polars 2.2.0, pandas 2.2.3 | 22 passed |
| np2 | Python 3.13.18, NumPy 2.5.5, PyArrow 26.0.1, Polars 2.2.0, pandas 3.1.2 | 22 passed |
| nonumpy | Python 3.11.18, no NumPy, PyArrow, Polars or pandas | 17 passed, 5 skipped (the library tests) |

PyArrow 22 and later refuse to load next to NumPy 1.x, so the NumPy 1.26 environment uses PyArrow 21.

What the tests check:
- **A callback receives every step:** the values it reads (through `memoryview`, pure Python) give the manifest's run hash, on 5 cases including two commanded ones.
- **Commands from Python:** they give the manifest's run hash on all 7 commanded cases. The session's command log, rerun by `hm replay`, gives the same hash.
- **No copies, checked by memory address:**
  - `numpy.frombuffer(column)`;
  - `pyarrow.array`, `pyarrow.record_batch(table)`;
  - `polars.Series(column)`, `polars.DataFrame(table)`;
  - pandas through `ArrowDtype`.

  Each points at the column's own memory, and a held slot stays unchanged while the run goes on.
- **No NumPy:** the buffer protocol and the capsules work without NumPy or Arrow installed.
- **Units:** metric by default (values = internal × constant, in L/s and m³/h), the catalog's units, and metric commands logged in model units that `hm replay` reproduces.
- **Kept snapshots:** a record callback keeping every snapshot raises (no hang), as does a one-thread loop that keeps them; kept display frames warn; `run()` and `close_streams()` return after a slow callback has delivered everything.
- Also pause from a callback, save and restore, display delivery with selections, the C Stream Interface read by PyArrow in another thread, the catalog's metadata, and errors.

## WebAssembly

`tools/wasm/hm.mjs`:

```js
const sub = hm.subscribe({ fields: ['head', 'flow'] });   // metric: m, L/s
while (hm.step()) {
  const f = sub.frame();                 // { step, t, tstep, code, seq, fields }
  draw(f.fields.head);                   // Float64Array over WASM memory: no copy
}
const bytes = sub.ipc('nodes');          // Arrow IPC stream bytes for apache-arrow JS (a copy)
```

`hm.warning()` returns the next warning or null. `hm.setUnits(units, flowUnits)`, `hm.command(line)` (values in the session's units, metric by default) and `hm.commandLog()` work as in C and Python.

WASM has one thread, so the session takes each step's snapshot itself, right after the step. It keeps the snapshot until the next step, so delivery is always `record` and the ring never fills. Every field is a `Float64Array`; codes and integers appear as f64 values. A view is valid until the next step or until WASM memory grows. `frame.fields.x` is a getter that makes a fresh view on each read. `per_second` rates are refused: there is no clock.

**Gate:** `portable_check.mjs` reads every runnable case through a WASM subscription of every field, step by step: 44 cases in the quick tier, 59 in the full tier (BWSN2 and the 57k-pipe grid included). It rebuilds the dump's run hash in JavaScript from the views, and it must equal native portable's. It also checks that the IPC bytes form an Arrow IPC stream.

## Not done

- **Python toolkit layer:** an EPANET-toolkit-style layer (`getnodevalue`, `setlinkvalue`, ...) is not built; that is an open point for the owner (INTEGRATION.md §11).
- **`requested_schema`:** it is accepted and ignored: the producer's own schema is offered, as the PyCapsule protocol allows.
- **f32:** f32 output exists only in the IPC encoder; the zero-copy exports are f64.
- **Other platforms:** the wheel and libraries were built and tested on x86-64 Linux only. A Windows or macOS build is untested.
