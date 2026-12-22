# Integration layer: observers, commands and bindings (M11–M12)

Owner's requirement (10–11 Dec 2026): keep full EPANET compatibility (`.inp`, `.out`, `.rpt`, D0), **and** let other applications work with a run while it happens:
- pause and resume a run;
- stream results to a display;
- receive callbacks from language bindings (Python first);
- send changes back while the run continues (two-way control, e.g. close a valve from a UI).

This document is the design. M11 and M12 implement it; their gates are in §10.

**Scope (owner, 11 Dec 2026): the core only provides the interface.** hm gives other software the means to watch a run (observers, Arrow snapshots), steer it (commands between steps, recorded) and embed it (C API, Python, WASM). Anything built *on* that interface is out of scope for the core. The one exception allowed is an **IPC server**: optional, not scheduled, and if built it lives in `plugins/hm-serve` and uses only the public C API (§11 has the sketch). Nothing more: no plugin loader, controller SDK or UI. In real-world use such components would be separate projects.

## 1. Principles (binding; summarised in CLAUDE.md)

1. **The engine is the only writer.** Observers (callbacks, subscribers, streams) get read-only views or copies. Attaching any number of them never changes a result: the run hash with observers equals the run hash without.
2. **Commands act only between steps, and every command is recorded.** A command (close a link, change a pump speed, set a demand) is applied after `next_h` and before the next `run_h`, exactly where an EPANET toolkit user would call `EN_setlinkvalue`. Each one is logged with its simulation time. Replaying the log reproduces the run bit for bit, and the oracle can apply the same log through the EPANET API, so commanded runs stay D0-verifiable (§8).
3. **`hm-core` stays small.** No Arrow, threads, sockets, files or Python in the core. The core only gains the step-boundary hook and the command entry point (§4). Everything else lives in outer crates.
4. **Binary data path, text only for control.** Results travel as Apache Arrow columnar data. Control messages (load, run, pause, subscribe, commands, replies) are small JSON objects.
5. **No allocation per step, still.** Snapshot buffers are allocated when a subscription is created, never inside the time loop. The M9 allocation gate is extended to runs with observers attached.
6. **Stable public order.** Streams and APIs address nodes and links by EPANET index (input order) and ID. If Phase 2 permutes storage internally, a permutation gather restores the public order; apps never see internal order.
7. **Live means serial.** Interactive and streamed runs step forward in order. Parareal (Phase 3) is for batch runs and is not used when a live client is attached.
8. **The slow side never slows the engine.** Formatting, networking and other languages run on other threads and read only finished snapshots. Display subscribers drop frames; only a recorder that asks for lossless delivery may make the engine wait (§6).

## 2. Measured costs that drive the design

On BWSN2 size (12,527 nodes, 14,831 links); sandbox measurements (11 Dec 2026, claude.ai project). One 1-s step takes about 1.3 ms in hm (M9).

| Getting one step's heads and flows out | Cost |
|---|---|
| copy the arrays (213 KB, f64) | 5.5 µs |
| convert to f32 | 19 µs |
| gather 500 chosen nodes | 0.2 µs |
| Python callback once per step, whole array as a view | 0.07 µs |
| Python callback once per element (empty body) | 2.1 ms |
| format every value as text (JSON-like) | 7.7 ms |
| Arrow IPC message header | ~192 bytes |
| read one step from an Arrow stream into a zero-copy NumPy view | 3.9 µs |

Conclusions:
- Moving data in its own shape is nearly free.
- Reshaping it (text, per-element calls) costs more than the solve. So: whole arrays only, binary only, never per element across a language boundary.
- Small subscriptions put many steps in one Arrow batch; otherwise the 192-byte header dominates (5 nodes: 184 bytes per 40 bytes of data).

## 3. Crates

| Crate | Role | Depends on |
|---|---|---|
| `hm-core` | engine; gains `StepObserver` and `Command` (§4) | nothing new |
| `hm-stream` (new) | subscriptions, snapshot rings, Arrow encoding (record batches, IPC stream), command log | `hm-core`, `arrow` (minimal features) |
| `hm-capi` (new) | C ABI: open, run, step, pause, commands, subscriptions; Arrow C Data and C Stream Interface export. The one public interface everything else builds on | `hm-stream` |
| `hm-py` (new) | Python package (PyO3, stable ABI `abi3`); Arrow PyCapsule export | `hm-stream` |
| `hm-wasm` | gains subscriptions: `Float64Array` views; optional Arrow IPC bytes | `hm-stream` (no threads in WASM) |

Pin the `arrow` crate version in one place (workspace dependency) and use only the features needed (`ipc`, `ffi`). Arrow makes frequent major releases, so an upgrade should touch only `hm-stream`.

## 4. Core additions (`hm-core`)

- **`StepObserver`:** `fn on_step(&mut self, view: &StepView)`, called once after each `run_h` (results of the step) and once after each `next_h` (time advanced). `StepView` borrows the state arrays read-only and carries the time, step length and code. It is called through `&mut dyn`: one call per step, never per element.
- **Events:** the M10 `RunLog` events (rule and control actions, status changes, warnings) are forwarded to observers as they happen. Events are `Copy` and allocate nothing.
- **`Command`:** an enum of what the EPANET toolkit allows between steps:
  - link status;
  - link setting (pump speed, valve setting, pipe roughness if wanted);
  - node base demand or demand pattern;
  - tank level;
  - emitter coefficient;
  - pattern and curve values.

  `Simulation::apply(cmd)` validates it and changes the model or state exactly as the corresponding `EN_set*` call does in EPANET 2.3, including its side effects. Doing it at any other point in the cycle is an error.
- **Determinism notes:**
  - An `EN_set*` call can change derived data (for example `EN_setlinkvalue` on a pump curve, or tank geometry).
  - Port only commands whose EPANET semantics are clear. Each command needs a D0 test against the oracle (§8). Record each EPANET quirk found in `docs/EPANET_ISSUES.md`. The existing API quirk (`EN_settimeparam(EN_HYDSTEP)` leaves `Rulestep`) shows these exist.
  - Model changes from commands are part of the resumable state: the blob extension holds the command log, and restore replays it.

## 5. Data contract (Arrow)

Three streams per subscription, each an Arrow schema:

| Stream | Rows | Columns (subset chosen by the subscriber) |
|---|---|---|
| `nodes` | selected nodes in EPANET order | `head`, `pressure`, `demand`, `demand_full`, `emitter_flow`, `leakage_flow`, `tank_volume` (tanks only) |
| `links` | selected links in EPANET order | `flow`, `velocity`, `headloss`, `status` (uint8 code), `setting`, `energy_power` (pumps) |
| `events` | one row per event | `t` (int64 s), `kind` (uint8 code), `element` (int32 index), `old`, `new` (f64), `detail` (int32) |

- **One step per batch** for large selections: batch metadata holds `t`, `step`, `tstep` and `code`.
- **Many steps per batch** for small selections (rows = steps × elements, with columns `t` and `index`), up to a size or time limit the subscriber sets.
- **Catalog message, sent once before the data:** IDs, element types, units, the status-code and event-code names (Arrow dictionary style), the model hash and the engine version.
- **Types:**
  - f64 by default, which is exact, so a recorded stream gives the engine's bits;
  - f32 on request for displays;
  - statuses and kinds as uint8 codes.
- **Units: metric by default (owner, 15 Dec 2026), see §5a.** Per subscription, `metric` (default), `model` (the `.inp`'s units, as `EN_getnodevalue` returns them) or `internal` (EPANET's ft and cfs, for exact comparison with `.eor` dumps). Every conversion is one multiply per value with EPANET's own constants, so it is deterministic.
- **Buffers:** 64-byte aligned and padded, so the ring slots can be exported as Arrow buffers without copying.

## 5a. Units (owner decision, 15 Dec 2026: metric by default)

Units live in three places. Only the third changes:

| Where | Units | Why |
|---|---|---|
| **Inside the engine** | EPANET's internal units (ft, cfs), always | D0: EPANET converts every input value to ft and cfs and computes in them; any other internal unit changes the floating-point operations and breaks bit-identity |
| **EPANET files:** reading `.inp`, writing `.out` and `.rpt` | the `.inp`'s own units; an `.inp` with no `Units` line is GPM, as in EPANET | compatibility: the same file must give the same answer and the same files as EPANET. hm may warn when `Units` is missing, but does not change the default |
| **hm's own interfaces:** C API, Python, WASM, Arrow streams and catalogs, command values, `hm` command-line summaries | **metric by default**, whatever the `.inp` uses | the owner's preference; these are new surfaces with no EPANET file to stay compatible with |

**The metric set** (EPANET's SI conventions with flow in L/s):

| Quantity | Unit |
|---|---|
| flow, demand, emitter flow, leakage | L/s |
| head, elevation, length, tank level | m |
| pressure | m (of water, as EPANET's SI default). EPANET also offers kPa and bar (`KPAperPSI`; corpus networks use both): offering them as metric pressure options is a small follow-up |
| diameter | mm |
| velocity | m/s |
| head loss | m per 1000 m (pipes); m (pumps and valves) |
| volume | m³ |
| power, energy | kW, kWh (as EPANET in both systems) |
| roughness | as given (unitless for H-W and C-M; mm for D-W) |

- **Choosing:** a session (C, Python, WASM) and each subscription choose `metric` (default), `model` or `internal`. Python, for example, gets `units="metric"` by default. The catalog always states the units of every field.
- **Another metric flow unit:** a session may name one of EPANET's SI flow units instead of L/s: `LPM`, `MLD`, `CMH`, `CMD` or `CMS`.
- **Conversion constants:** EPANET's own (`MperFT`, `LPSperCFS` and so on in `types.h`). A value converted to metric is `internal × factor`, one multiply. Bit-exact checks keep using `internal`.
- **Commands given in metric** (or any non-model unit) are converted to the model's units before `Simulation::apply`. The command log records the model-unit value actually applied. That keeps `hm replay` and the oracle's `EN_set*` replay bit-exact, whatever unit the caller used.
- **Not planned:** converting an `.inp` file itself to metric (what `EN_setflowunits` does). It could be a small tool later. A converted file gives D0 against EPANET running *that* file, but not the original's numbers, because the conversion rounds.

## 6. Subscriptions and snapshots

- **What a subscription chooses:**
  - elements;
  - fields;
  - rate: every step, every N simulated seconds, or at most F frames per wall-clock second;
  - precision;
  - batching;
  - delivery mode.
- **Snapshot ring:** at the end of each step, `hm-stream` copies the selected fields into the next slot of a preallocated ring: a gather for chosen elements, a block copy for all. Readers only read slots the engine has finished; a slot is reused only after every reader has released it.
- **Delivery modes:**
  - `display` (default): lossy, newest wins. If a reader falls behind, intermediate slots are skipped and the reader is told how many.
  - `record`: lossless. If the ring is full, the engine waits. Use it only for recorders that must keep every step, and expect it to slow the run to the recorder's speed.
- **Change-only fields:** status, setting and event streams can send only changes since the previous message. The catalog says which fields are change-only.

## 7. Connecting

**In the same process:**
- **C API (`hm-capi`):**
  - functions to open, run, step, pause, apply commands and subscribe;
  - callbacks are C function pointers called on a reader thread with an `ArrowArray` and `ArrowSchema` (Arrow C Data Interface), or pulled through an `ArrowArrayStream` (C Stream Interface).
  - The structs are the ones from the Arrow specification, copied into our header; no Arrow library is needed by C callers.
- **Python (`hm-py`):**
  - Snapshot and stream objects implement `__arrow_c_array__` and `__arrow_c_stream__` (Arrow PyCapsule Interface), so PyArrow, Polars, DuckDB, pandas (ArrowDtype) and nanoarrow take them without copying.
  - Callbacks are Python callables receiving such objects, once per delivered step or batch.
  - A buffer-protocol fallback gives `memoryview`s that `numpy.frombuffer` reads, for users with no Arrow library.
  - An optional EPANET-toolkit-style layer (`getnodevalue`, `setlinkvalue`, `runH`, `nextH`, …) eases porting of existing scripts.
- **JavaScript (`hm-wasm`):** `Float64Array` views over WASM memory, one per subscribed field and step, plus optional Arrow IPC bytes for `apache-arrow` JS.

## 8. Command recording, replay and D0 (M11)

- Every applied command is appended to the run's command log: simulation time, step number, the command, and the client that sent it.
- `hm replay --inp NET.inp --commands LOG` reruns a session and must give the same run hash.
- **Oracle side:** the harness gains `--commands LOG`, applying the same commands through `EN_setlinkvalue`, `EN_setnodevalue` and so on between `EN_nextH` and `EN_runH`. The manifest gains commanded cases. So a run with interactive changes is still bit-identical to EPANET doing the same calls.
- Random command scripts (time, element, kind, value) join the random-network tests used in reviews.

## 9. Python packaging rules

- **No build-time dependency on NumPy.** EPANET Python tooling compiled against NumPy's 1.x C API stopped working with NumPy 2.0 (its ABI break). hm's package must not have that trap. Data crosses only through the Arrow C Data/Stream Interface (PyCapsule protocol) or the Python buffer protocol.
- **Python's stable ABI (`abi3`, via PyO3):** one wheel per platform covers all supported Python versions.
- **Test matrix:** NumPy 1.26 and the latest 2.x, pandas, Polars, PyArrow, and an environment with no NumPy at all.

## 10. Milestones and gates

**M11: observers and commands (`hm-core`, `hm-stream`).**
- **D0 unchanged:** the full corpus with a recording observer attached gives the manifest's run hashes. `hm check --observe` subscribes to every field of every element.
- **A recorded stream equals the engine:** the values recorded through `hm-stream` (internal units, f64) equal the `.eor` full dump bit for bit on every case, also across pause and resume.
- **No allocation per step** with subscriptions attached (the M9 test, extended).
- **Overhead:** a full subscription (all heads and flows, every step, `record` mode, consumer in-process) adds at most 3% to BWSN2's step time; a `display` subscription with a deliberately slow reader adds at most 1%. Recorded in `docs/BENCHMARKS.md`.
- **Commands:** `Simulation::apply` for the command set of §4, each with an oracle test.
- **Replay:** `hm replay` reproduces a recorded command log bit for bit, and the command log is in the state blob, so pause and resume work in commanded runs.
- **D0 with commands:** the oracle `--commands` option is added; commanded corpus cases are bit-identical to EPANET, and random command scripts on random networks agree with the oracle.

**M12: bindings (`hm-capi`, `hm-py`, `hm-wasm`).**
- **C API:** open, run, step, pause, commands and subscriptions, with snapshots through the Arrow C Data and C Stream Interface. An example C program receives every step of a corpus case and its values equal the `.eor` dump.
- **Python:**
  - the test matrix of §9 passes;
  - a callback receives each step;
  - `pyarrow`, `polars` and `numpy.frombuffer` read the data without copying (checked by memory addresses);
  - commands from Python give the same run hash as the same command log through `hm replay`.
- **WASM:** subscriptions as `Float64Array` views; native portable and WASM give the same values for a subscribed run.
- **Units (§5a):**
  - metric is the default in C, Python and WASM, and the catalog says so;
  - metric values equal `internal × EPANET's constant` bit for bit, on a US-unit case and an SI-unit case;
  - `model` equals `EN_getnodevalue`/`EN_getlinkvalue` from the oracle;
  - commands given in metric are logged in model units, and the log replays bit-exactly through `hm replay` and the oracle;
  - the conversion happens while the engine fills the slot (one multiply per value), so slots stay exportable without a copy, and the M11 overhead budget still holds (≤ 3% record, ≤ 1% display, BWSN2).

**M13: IPC server (`plugins/hm-serve`; owner, 16 Dec 2026).** Why: every language the owner wants to support would otherwise need its own native binding. IPC gives them all one route that needs nothing compiled against hm. The C API and the Python binding stay for in-process use (per-step controllers, notebooks, zero copy). It is built **only on the public C API**, outside the core (§11 has the original sketch). Design rules:
- **Few round trips.** A local round trip costs about 37 µs (measured 16 Dec), against 0.05 µs in process. So the protocol has `run_until`, `step {n}`, commands sent ahead with the step or time they apply at, and server-side subscriptions, all streaming without a request per step.
- **Commands stay replayable.** They are applied at step boundaries and logged exactly as in M11, whichever client sent them. A session's log replays bit for bit through `hm replay` and the oracle.
- **Transports, first:**
  - WebSocket: browsers, plus a client library in nearly every language;
  - Unix domain socket (Linux, WSL);
  - Windows named pipe.

  TCP on localhost comes with the WebSocket. A shared-memory ring for heavy same-machine streaming is later and optional.
- **Example clients:** a pure-Python client (socket + PyArrow, nothing compiled) and a minimal browser page (`apache-arrow` JS) showing live values. Other languages (C#, Java, Go, …) need only a socket, JSON and their Arrow library; examples for them come when asked for.
- **Units:** sessions default to metric, as on every interface (§5a).

Gates:
- **The protocol works on every transport:**
  - open, run, `run_until`, `step`, pause and resume;
  - commands ahead and immediate;
  - subscribe and unsubscribe;
  - save and restore over IPC;
  - two clients at once;
  - a client killed mid-stream doesn't stop or stall the run.
- **The values received over IPC equal the in-process recording bit for bit** (`internal` units), and their run hash equals the manifest's.
- **Commanded sessions over IPC:** the session log replays through `hm replay` and the oracle to the same run hash.
- **A slow display client costs the engine ≤ 1%** on BWSN2; a `record` client may slow it, as in M11.
- **The pure-Python client runs with no compiled extension.** The browser page runs against `hm serve` in a headless browser test.

### M11 as built (14 Dec 2026)

Status and gates: docs/STATUS.md. Details: docs/COMMANDS.md (commands, log, replay, oracle), docs/BENCHMARKS.md (overhead), docs/STATE_FORMAT.md (the log in the blob). Where the build refines the design above:

- **Core hook:** `hm_core::StepObserver` (`on_step`, `on_event`), `StepView`/`EventView`, `Simulation::attach`/`detach`. `StepPhase::Solved` after `run_h`, `StepPhase::Advanced` after `next_h`. Events come from the same `RunLog` calls the report writer uses.
- **Display delivery is pull:** the engine copies a frame only at a step boundary where the reader has asked for one (`Reader::next` waiting, or `try_next` since its last frame); the reader gets the first boundary after it asked and the number skipped. "Newest wins" holds, and a slow display costs the engine a flag test per step instead of a copy (measured: the copy alone is about 1.2% of a BWSN2 step). Record mode wakes the reader once half the ring is ready.
- **Arrow tables:** `nodes`, `links`, `tanks`, `links_tanks` (`old_status`), `pumps` and `scalars`, plus `steps` (one row per snapshot: the step metadata, since Arrow IPC streams carry no per-batch metadata in arrow-rs), `events`, and `changes` (the change-only fields as rows: step, table, index, field, old, new). Rows carry EPANET's 1-based `index`. Tank volume is a `tanks` table, not a node column. f32 and the batched layout are done by the encoder, on the reader's side; the engine always copies f64.
- **Units:** internal (bit-identical to `.eor`) or the model's, as `EN_getnodevalue`/`EN_getlinkvalue` give them (`flow` 0 for closed links, `velocity`, `headloss` and model-unit `setting` as EPANET computes them). **M12 adds `metric` and makes it the default** (§5a).
- **Slots** are 64-byte aligned `arrow_buffer::MutableBuffer`s. Exporting them through the Arrow C Data Interface without a copy is M12 (`hm-capi`); M11's encoder copies into record batches.
- **Commands:** link status and setting, base demand, demand pattern, tank level, emitter, pattern value, curve value (existing points). Authored scripts may write `*` for the step; hm resolves them.
- **Clocks:** `Rate::MaxPerSecond` uses `std::time::Instant`, which `wasm32-unknown-unknown` lacks; the M12 WASM subscriptions need another clock or no wall-clock rate.

### M12 as built (15 Dec 2026)

Reference: docs/BINDINGS.md. Where the build refines the design above:

- **One Rust layer under all three bindings:** `hm_capi::session` (run, step, pause, commands, state, the optional `.eor` hash chain), `hm_capi::export` (zero-copy Arrow arrays) and `hm_stream::spec` (the JSON subscription spec). hm-py builds on hm-capi's Rust layer rather than its C symbols.
- **Zero copy:** a snapshot leaves the ring as a `HeldSnapshot` (its slot stays held), and every f64 column is an Arrow buffer over the slot whose owner is that snapshot, so the slot is released when the consumer releases the last array. Codes (`uint8`) and integer scalars are converted (small copies); the `index` column is shared. Exports are f64 only (f32 remains an encoder option, with a copy).
- **Schemas:** the pump statistics are one `energy` fixed-size list column (contiguous in the slot, so exportable without a copy); the IPC encoder uses the same schemas. A table travels as one struct array; its top-level `ArrowSchema` carries the schema metadata, so the catalog's model hash and units survive a C Data export.
- **C Stream Interface:** one table per stream (`hm_sub_stream(table)`); subscribe once per streamed table.
- **Python threads:** `run()` releases the GIL, so callbacks (on a reader thread) run during it. `pause()` works from any thread. A failing callback pauses the run, and its exception is raised by `run()`; the reader keeps draining, so a record-mode engine never stalls on it. Minimum Python 3.11 (the buffer protocol joined the stable ABI there).
- **WASM:** one thread, so the session takes each step's snapshot itself and holds it until the next step; delivery is always `record`; frames are `Float64Array` views over the slots, plus Arrow IPC bytes on request.

### M12 units and kept snapshots, as built (16 Dec 2026)

Reference: docs/BINDINGS.md "Units" and "Kept snapshots". Where the build refines §5a and the review of #24:

- **One module, `hm_stream::units`:** the metric set with EPANET's constants, the SI flow alternatives, per-quantity factors for metric and for the model's `Ucf`, catalog symbols, and the command-value conversion (`command_convert`). Sessions (C, Python, WASM) hold a `Units`, default `Metric(Lps)`; `Spec::new` in Rust stays internal, and the JSON spec takes the session's units when it names none.
- **`model` follows the toolkit getters exactly**, quirks included: `EN_TANKVOLUME` recomputes the volume from the head, and `EN_FLOW` is 0 for closed links. `internal` and `metric` carry the engine's values. The oracle gained `--values FILE` (the `EN_get*` values after every `EN_runH`) for this gate.
- **Head loss:** §5a's "m per 1000 m (pipes); m (pumps and valves)" is EPANET's report quantity. It is the new field `unit_headloss`; `headloss` stays `EN_HEADLOSS`, the head loss across the link.
- **Not converted:** pump energy statistics, solver scalars and the flow balance stay as EPANET stores them; the catalog says so.
- **Command values** are converted in the session before `Simulation::apply`, so the log holds model units. Emitter coefficients go through EPANET's internal coefficient (`pow` from the run's libm), curve points by curve type.
- **CLI summaries:** `hm summary`, metric by default (no earlier `hm` output carried physical values).
- **Kept snapshots:** in record mode, when every slot is held and the reader is idle (waiting, or on the engine's own thread), the engine waits one second (`STALL_GRACE`), then marks the subscription stalled, loses that frame and finishes the step. The session turns the stall into an error from `step`/`run`. In display mode a one-time warning is recorded instead.
- **Draining:** when a run ends, and in `close_streams`/`hm_close_streams`, every stream ends and the call returns only after every callback thread has delivered the snapshots left in its ring.

### M13 as built (16 Dec 2026)

**Experimental (owner, 19 Dec 2026):** `hm-serve` is frozen as built and its design will be reviewed later; it is not covered by release guarantees. On hold for that review: any HTTP/cloud component (`hm-http`). Planned beside it as **M14** (owner, 19 Dec 2026): `hm-ipc` in `plugins/hm-ipc`, one client per process over stdin/stdout, after v0.13.0.

Reference: docs/IPC.md. Where the build refines the design above:

- **A binary, not a subcommand:** the server is `hm-serve` (`plugins/hm-serve`), so the core CLI does not depend on the plugin. Its only hm dependency is hm-capi, and it calls only the `hm_*` functions of `hm.h` (checked by `tests/c_api_only.rs`). Two small C API additions came with it: `hm_step_index` and `hm_is_done`, and `hm_snapshot_table` now accepts a NULL schema, so a reader that kept a table's schema imports only the array each step.
- **One engine thread per session** owns the `hm_session` and serves requests between steps, so `pause`, commands and subscriptions take effect at the next step boundary even during `run`. One reader thread per subscription turns snapshots into Arrow IPC messages.
- **Framing:** WebSocket text and binary messages. Unix sockets and named pipes use `[u32 length][u8 type]` frames. A data frame is `[u32 subscription][u8 table][one IPC message]`; each (subscription, table) is a complete IPC stream. The catalog follows the subscribe reply as three whole streams.
- **Backpressure per subscription, not per connection:**
  - A display reader asks the engine for a frame only when the client has taken the last one, so a slow display client costs almost nothing.
  - A record reader keeps at most 16 snapshots queued, then the engine waits. That wait lasts at most `--record-timeout` (30 s) without progress: then the subscription ends with an error and the reader drains the ring until the engine frees it (fix/m13-ipc-robustness, review of #27).
  - A dead client's queue drops everything at once.
  - The engine never waits on a socket.
- **Orphaned sessions:** when the last client leaves, a running session pauses at the next boundary and stays attachable for `--orphan-grace` (10 min), then closes (review of #27).
- **Commands ahead:** `command` with `step` or `t` queues the command. It applies at that boundary during whatever request is running, and is logged exactly as in M11.
- **Pacing:**
  - `realtime` sleeps between steps while still serving requests;
  - `step` refuses `run`/`run_until`.
- **WebSocket:** a small RFC 6455 codec of its own (tungstenite only derives the handshake key), so that one thread reads while another writes. The port also serves static files for the browser page. Loopback only; an `Origin` from another site is refused.
- **Named pipe:** overlapped I/O, compile-checked and linted for Windows but not run (Linux sandbox); see docs/IPC.md.
- **Throughput** (this sandbox): a Net1 1-s run streaming every field of every element, 86,401 snapshots of 8 tables, takes about 9 s over either transport (about 0.1 ms per snapshot, mostly per-table export and IPC encoding, against 0.1 s for the run alone). Large networks are bound by the copy instead.

## 11. Out of scope for the core, and open points

- **Not in the core:** a plugin loader, a controller SDK, UIs. They can all be built on the C API, and in real-world use others build such components as separate projects. **The IPC server is M13** (§10), in `plugins/hm-serve`, on the public C API only; **experimental** since 19 Dec 2026, its design to be reviewed by the owner.
- **The IPC server as sketched on 10–11 Dec (M13 builds on this):**

**`hm serve` (`plugins/hm-serve`, M13):**
- **Control channel:** JSON messages with request ids and replies: `open`, `run`, `pause`, `resume`, `step {n}`, `run_until {t}`, `set_pacing`, `subscribe`, `unsubscribe`, `command`, `save_state`, `restore_state`, `close`.
- **Data channel:** one Arrow IPC stream per subscription.
- **Transports:**
  - Unix domain socket (Linux, WSL);
  - Windows named pipe;
  - TCP on localhost;
  - WebSocket for browser UIs.

  A shared-memory ring for same-machine clients is an optional later addition: the Arrow buffers can live in shared memory and be read with no copy.
- **Pacing:**
  - `free` (as fast as possible);
  - `realtime ×k` (k simulated seconds per wall second);
  - `step` (only on request).
- **Pause:**
  - In memory, the engine stops at the next step boundary.
  - `save_state` writes the M7 blob (with the command log), so a paused run can also be closed and resumed later, in this or another process.

- **Open points (owner to decide when they come up):**
  - the exact command set, beyond link status and setting, demand and tank level;
  - whether the EPANET-toolkit-style Python layer is wanted, and how complete it should be.
