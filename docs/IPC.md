# The IPC server: `hm-serve` (M13)

> **Experimental** (owner, 19 Dec 2026). `hm-serve` works and passes its gates, but its design is under review: the protocol, the transports and the multi-client model may change or be removed without notice, and it is not covered by release guarantees. For stable use, call hm in-process through the C API, Python or WASM (docs/BINDINGS.md). On hold until the review: any HTTP or cloud component (`hm-http`). A separate, simpler process interface is planned as M14: `hm-ipc` in `plugins/hm-ipc`, one client over stdin/stdout, beside this server.

docs/INTEGRATION.md §10 (M13) and §11 are the design; this is the protocol as built. The server lives in `plugins/hm-serve` and drives the engine **only through the public C API** (`hm.h`: the `hm_*` functions and the Arrow C Data Interface). `plugins/hm-serve/tests/c_api_only.rs` checks this. Any language that has a socket, JSON and an Arrow library can run hm through it without anything compiled against hm.

```text
hm-serve [--ws ADDR] [--unix PATH] [--pipe NAME] [--static DIR]... [--inp-root DIR]
         [--record-timeout SECONDS] [--orphan-grace SECONDS]
```

| option | |
|---|---|
| `--ws 127.0.0.1:8765` | WebSocket. Loopback addresses only, because the server has no authentication; port 0 picks a free port. The same port serves `--static` files over plain HTTP `GET` (the browser page). |
| `--unix PATH` | Unix domain socket (Linux, macOS, WSL). An existing file at PATH is replaced. |
| `--pipe NAME` | Windows named pipe `\\.\pipe\NAME`, local clients only (`PIPE_REJECT_REMOTE_CLIENTS`). |
| `--static DIR` | Directories served on the WebSocket port. Repeatable; the first directory that holds a path wins. |
| `--inp-root DIR` | Lets `open {inp_path}` read `.inp` files below DIR (paths are resolved and must stay inside it). Without it, clients send `inp_text`. |
| `--record-timeout SECONDS` | A record subscription whose client takes no frame for this long ends with an error, and the run goes on without it (default 30; 0 = wait for the client as long as it takes). See "Subscriptions". |
| `--orphan-grace SECONDS` | A session whose last client has left is paused and stays attachable this long, then closes (default 600). See "Several clients". |

On start the server prints one line per transport (`ws ws://127.0.0.1:PORT/`, `unix PATH`, `pipe \\.\pipe\NAME`) and then `ready`.

WebSocket upgrades are accepted only without an `Origin` header (programs) or from a page served by localhost, so a page on another site cannot drive the engine.

## Messages

A connection carries two kinds of message:

- **Control:** a JSON object (UTF-8).
  - A **request** has `op` and an optional `id`.
  - Its **reply** has the same `id` and `"ok": true` with the results, or `"ok": false` and `error`. A bad request gets an error reply; the connection stays open.
  - An **event** has `event` and no `id`.
  - A message may be at most 64 MiB. On the Unix socket and the named pipe, a frame that claims more is refused before anything is allocated for it, and the connection is closed.
- **Data:** a binary message.

  | bytes | |
  |---|---|
  | 0–3 | subscription id, u32 little-endian |
  | 4 | table id, u8 (below) |
  | 5– | one Arrow IPC stream message |

  The frames of one (subscription, table), concatenated, are a valid **Arrow IPC stream**: the schema message, one record batch per snapshot, then the end-of-stream marker `FF FF FF FF 00 00 00 00`. Pass them to `pyarrow.ipc.open_stream`, `arrow::ipc::RecordBatchStreamReader`, `apache-arrow`'s `tableFromIPC`, and so on, or decode each batch as it comes with the schema message.

**Framing per transport.**
- **WebSocket:** control = text messages, data = binary messages.
- **Unix socket and named pipe:** each message is `[u32 LE length][u8 type][payload]`, where type 1 = JSON and type 2 = data.

**Table ids.**

| id | table | rows |
|---|---|---|
| 0 | `steps` | one per snapshot: `seq`, `step`, `t`, `tstep`, `code`, `phase`, `skipped`, `events_dropped` |
| 1 | `nodes` | the selected nodes |
| 2 | `links` | the selected links |
| 3 | `tanks` | all tanks |
| 4 | `links_tanks` | links, then tanks (`old_status`) |
| 5 | `pumps` | all pumps (`energy` is a fixed-size list of 8) |
| 6 | `scalars` | one: the integer, solver and flow-balance scalars |
| 7 | `events` | one per run event (if the spec asks for events) |
| 100, 101, 102 | catalog `nodes`, `links`, `codes` | IDs, element types and code names; schema metadata holds the units, model hash and engine version |

The columns and their meaning are those of docs/BINDINGS.md ("Tables"). A snapshot sends `steps`, then the element tables the subscription has, then `events`. Only tables with at least one subscribed field are sent.

## Sessions

A connection works on one session at a time. `open` starts one; `attach` joins one that another connection opened. Every client of a session may steer it. A session has its own engine thread, which serves requests between steps: a running session reacts to `pause` (and every other request) at the next step boundary.

| op | arguments | reply |
|---|---|---|
| `hello` | | `server`, `protocol` (1), `engine` (`hm_version`), `client` (this connection's id) |
| `sessions` | | `sessions`: ids |
| `open` | `inp_text` or `inp_path`; `settings` (`["DURATION=7200", ...]`, as `hm dump --set`); `mode` (`d0` default, or `portable`); `units` (`metric` default, `model`, `internal`); `flow_units` (metric: `LPS` default, `LPM`, `MLD`, `CMH`, `CMD`, `CMS`); `track_hash` (default true); `pacing` | `session`, `open_error` (EPANET's code, or null: an input error still opens a session without steps), `step`, `t`, `done` |
| `attach` | `session` | `session`, `step`, `t`, `done`, `running` |
| `status` | | `step`, `t`, `done`, `running`, `pacing`, `clients`, `subscriptions` (`{sub, client}`), `queued` (command ids), `hash` |
| `close` | | the session ends; other clients get the `closed` event |

`step` is the number of steps run so far (also the step the next run solves), `t` the session time (s), `done` true once the run is over. `hash` is `{steps, run_hash, last_code}`, the `.eor` run hash of the manifest (hex string), or null without `track_hash`.

## Running

| op | arguments | reply (when it stops) |
|---|---|---|
| `step` | `n` (default 1) | after n steps: `stopped: "steps"`, `steps_run`, `engine_s` (time inside `hm_step` for these steps) |
| `run_until` | `t` (s) | at the first step boundary at or after t: `stopped: "until"` |
| `run` | | at the end: `stopped: "ended"`, `hash` |
| `pause` | | immediately; the running request replies `stopped: "paused"` first |
| `resume` | | continues what `pause` stopped (the rest of the `step {n}`, or the `run`/`run_until`); replies when it stops again |
| `set_pacing` | `mode`: `free`, `realtime` (with `factor`: simulated seconds per wall second, a number > 0, default 1), `step` | `pacing` |

- **Replies:** each of these replies with the session's `step`, `t` and `done`, and the run's `hash` once it has ended. The reply to a running request comes when it stops. Every client also gets a `stopped` event with the same fields; it comes after the last data frame of the steps run.
- **Pacing:** `step` pacing refuses `run`, `run_until` and a `resume` of them: the session moves only on `step {n}`. Under `realtime`, the engine sleeps between steps; requests are still served while it waits.
- **While running:** `step`, `run`, `run_until`, `resume`, `save_state` and `restore_state` are refused until the session pauses or stops.
- **Errors:** a step error (for example a stalled record subscription, docs/BINDINGS.md) ends the request with an error reply and a `stopped: "error"` event. A run-time EPANET code such as 110 is not an error here: it is the code of the last step, as in the manifest.

## Commands

| op | arguments | reply |
|---|---|---|
| `command` | `line` (`KIND ID [INDEX] VALUE...`, docs/COMMANDS.md, values in the session's units); optionally `step` or `t` | applied now: `applied: true`, `code` (EPANET's), `step`, `t`. Queued: `applied: false`, `qid` |
| `cancel_command` | `qid` | |
| `command_log` | | `log`: the session's log, as `hm replay` and `epanet-oracle --commands` take it |

- **When a command applies:**
  - Without `step`/`t`, it applies at once. Requests are served between steps, so this holds while the session runs too: the command applies at the boundary the engine is at.
  - With `step: k`, it applies just before step k runs (at the boundary where `status.step == k`).
  - With `t`, it applies at the first boundary whose time is at or after t.
- **Queued commands** apply in the order they were sent, at their boundary, during any `step`, `run` or `run_until`. The sending client gets `command_applied` (`qid`, `line`, `code` or `error`, `step`, `t`).
- **Errors:** a `step` or `t` already past is an error.
- **The log:** applied commands are logged with their step, time and the connection's client id, in model units, exactly as in M11. So a session's log replays bit for bit through `hm replay` and the oracle, whichever clients sent the commands.

## Subscriptions

| op | arguments | reply |
|---|---|---|
| `subscribe` | `spec`: the JSON spec of docs/BINDINGS.md (`fields`, `nodes`, `links`, `units`, `flow_units`, `delivery`, `slots`, `rate`, `phase`, `events`, `max_events`) | `sub` (unique on the server), `tables`, `delivery` |
| `unsubscribe` | `sub` | once the subscription's streams have ended |

- **After `subscribe`:** the reply comes first. Then the three catalog tables follow, each as a whole IPC stream (schema, one batch, end), and then the data frames.
- **Delivery:**
  - `record`: every snapshot, lossless. The server keeps at most 16 snapshots queued per record subscription. Beyond that the engine waits for the client, as M11's record mode does. A record client may slow the run, but it cannot freeze the session:
    - If the client takes no frame for `--record-timeout` (30 s by default), the subscription ends. The client gets what was already queued, the end marker of each stream, and `sub_end` with an `error` that says so.
    - The engine goes on without that subscription, and the other clients' requests are answered again. The run itself is unchanged: subscriptions only read.
    - While the engine waits for such a client, it serves no request. So another client's `status`, `pause` or `close` can take up to the timeout to be answered.
    - So **keep reading a connection that records**. `hm_client.py` reads only while it waits for something. A program that records and also blocks elsewhere (on another connection, a sleep, input) calls `pump()` regularly, or connects with `background=True`, which reads the connection on a thread of its own.
  - `display` (the default, as in hm-stream): the server asks the engine for a new frame only once the client has taken the last one. A slow display client therefore makes the engine copy almost nothing (gate: ≤ 1% on BWSN2, docs/BENCHMARKS.md). A frame's `steps.skipped` counts the boundaries it skipped.
- **Units:** a spec without `units` uses the session's (metric by default).
- **The end of a stream:** at `unsubscribe`, at the end of the run, and when the session closes. At the end of the run a record stream delivers everything first; a display stream sends what is ready, so a display client that has stopped reading never holds up the end. Each table's stream gets its end marker, then the client gets `sub_end` (`sub`, `snapshots`, and `error` if the reader failed). At the end of a run the subscriptions are freed. After a `restore_state`, subscribe again.

## Save and restore

| op | arguments | reply |
|---|---|---|
| `save_state` | | `state`: the M7 state blob (docs/STATE_FORMAT.md, with the command log and the hash chain), base64 |
| `restore_state` | `state` | `step`, `t`, `done` |

A blob restores in the same session or in a new one opened on the same input (this or another server, or `hm resume`).

## Events

| event | fields |
|---|---|
| `stopped` | `stopped` (`steps`, `until`, `paused`, `ended`, `error`, `closed`), `step`, `t`, `done`, `hash` at the end |
| `command_applied` | `qid`, `line`, `code` or `error`, `step`, `t` (to the client that queued it) |
| `sub_end` | `sub`, `snapshots`, `error` (to the subscriber, after the stream's end markers) |
| `warning` | `message` (`hm_warning`, e.g. a display subscription's ring held by kept snapshots) |
| `closed` | `session` (another client closed it) |

## Several clients, and clients that go away

- **Two or more clients** can be on one session, over any mix of transports. Each subscribes for itself; `stopped` and `warning` go to all of them.
- **A dead client:** when a client's connection ends (closed, killed, or a failed write), the server marks it dead. From then on, its queued frames are dropped instead of written, so its subscription readers never wait for it. At the next step boundary the engine thread ends that client's subscriptions and queued commands. A run it started goes on: the reply goes nowhere, and the other clients still get `stopped`.
- **The last client:** when the last client leaves, the session pauses at the next step boundary if it was running (the request that started the run gets no reply; `resume` continues it).
  - It then stays attachable for `--orphan-grace` (10 min by default): `sessions` lists it, and `attach` finds it with `running: false` and `paused: true`.
  - If nobody attaches within the grace, it closes and its state is gone. To keep a run for longer, `save_state` before leaving.
  - So an orphaned run, at realtime pacing say, never runs on alone for its whole simulated duration.
- **Gates:**
  - a record or display client killed mid-stream does not stop or stall the run;
  - a display client that stops reading costs the run nothing;
  - a record client that stops reading delays other clients' requests by at most the record timeout;
  - an orphaned session pauses, stays attachable, then closes.

## Example clients

- **Python** (`plugins/hm-serve/clients/python/hm_client.py`): the standard library's sockets (WebSocket per RFC 6455, Unix socket, named pipe opened as a file) and PyArrow. It has no compiled extension and does not need the `hm` package.

  ```python
  from hm_client import Client
  c = Client.connect("ws://127.0.0.1:8765/")            # or "unix:/tmp/hm.sock"
  c.request("open", inp_path="networks/Net1.inp")        # metric by default
  sub = c.subscribe(fields=["head", "flow"], delivery="record")
  c.request("command", line="link_status 10 0", step=12)   # queued ahead
  r = c.request("run")                                   # one round trip for the whole run
  heads = sub.table("nodes")                             # pyarrow.Table, one batch per snapshot
  ```

  - **Long runs:** `subscribe(keep=False, on_batch=f)` hands each batch to `f(table, batch)` as it arrives and keeps nothing, so memory stays flat.
  - **Recording from a program that also blocks elsewhere:** use `Client.connect(..., background=True)`. A thread then reads the connection all the time, and callbacks run on it.

- **Browser** (`plugins/hm-serve/clients/web/index.html`): one page, using `apache-arrow`'s UMD build (`Arrow.es2015.min.js`, served with `--static`; not vendored in the repository). It opens a network, runs it at a chosen pacing, and shows the heads live with a display subscription. Run it with:

  ```bash
  hm-serve --ws 127.0.0.1:8765 --static plugins/hm-serve/clients/web --static node_modules/apache-arrow --inp-root corpus
  ```

  Then open `http://127.0.0.1:8765/`.

## Gates and tests (docs/INTEGRATION.md §10)

`tools/ipc_check.sh` runs them all; `tools/check.sh` calls it.

| gate | test |
|---|---|
| the protocol on every transport | `tests/test_ipc.py` on WebSocket and Unix socket: open, step, run_until, pause and resume, pacing, run, subscribe and unsubscribe mid-run, commands immediate and queued ahead (by step and by time), save and restore (same session, and a new session on the other transport), two clients (across transports), a client killed mid-stream (record and display, and the client that started the run), a display client that stops reading but stays connected, a record client that stops reading (the other client's attach, status, pause and close are answered within the record timeout; the run still gives the manifest's hash), a background-pumped recorder in a program that waits on another connection, an orphaned session (paused, attachable, closed after the grace), and pacing factors that are not numbers |
| values = in-process recording, run hash = manifest | every quick-tier case over each transport, internal units, every field, record delivery, commanded cases with their logs queued ahead: the run hash rebuilt from the IPC values equals the manifest's, and the 15 `.eor` arrays equal byte for byte those the C API example (`stream_eor`, in process) records. The client hashes each step as its batches arrive (`on_batch`, `keep=False`) and compares a sha256 of all arrays with `stream_eor --full` (read through a FIFO), so the test runs in little memory |
| commanded sessions replay | metric commands over IPC (immediate and queued); the session's log gives the session's run hash through `hm replay` and through `epanet-oracle --commands` |
| a slow display client ≤ 1% | `tools/ipc_bench.py`: BWSN2 at 1-s steps, paired 100-step blocks with and without a slow display client subscribed to every field: +0.76% (median of 5 runs; docs/BENCHMARKS.md) |
| pure Python, browser | `test_pure_python_client_loads_no_compiled_extension` (every loaded extension module is the standard library's or PyArrow's/NumPy's; no `hm`); `tests/browser_test.mjs` (headless Chromium via Playwright: the page runs Net1 and shows the manifest's hash; its decoded bytes equal Node's own client's) |
| only the public C API | `tests/c_api_only.rs` |

**Windows named pipe:** the code (overlapped I/O, so one thread reads while another writes) is compiled and linted for `x86_64-pc-windows-gnu` (`cargo clippy --target x86_64-pc-windows-gnu`, in `tools/ipc_check.sh` when the target is installed). It has **not been run**: this sandbox is Linux. To try it on Windows, run `hm-serve --pipe hm`, then connect with `Client.connect(r"\\.\pipe\hm")`. The pipe uses the same framing as the Unix socket, so the test suite needs only a pipe entry in `TRANSPORTS` to run there.

## Not done

- A shared-memory ring for heavy same-machine streaming (§10: later, optional).
- Authentication and TLS: the server listens on loopback, Unix sockets and local pipes only.
- Client examples in other languages (C#, Java, Go: when asked for).
