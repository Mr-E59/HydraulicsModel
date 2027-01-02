# WASM build and API

M8 of docs/PHASE1_PLAN.md. The engine builds for `wasm32-unknown-unknown` as `crates/hm-wasm`. It runs the **portable mode**: the pinned software libm (Rust `libm`) instead of glibc. That mode gives the same bits on every platform, so a WASM run equals a native `hm dump --mode portable` run, but not the D0 (EPANET) results. Only the error cases have the same hash in both modes. `results/manifest-portable.json` records the portable results of every corpus case.

## Build

```bash
cargo build --release --target wasm32-unknown-unknown -p hm-wasm
```

The module is `target/wasm32-unknown-unknown/release/hm_wasm.wasm`. It imports nothing (no WASI, no JavaScript glue), so any WebAssembly host can run it.

Never build it with SIMD target features (`+simd128`, `+relaxed-simd`): relaxed-SIMD's `relaxed_madd` is the only fused multiply-add WASM has. The portable gate reads the module's `target_features` section and fails if any SIMD feature is listed.

## Rust API: `hm_wasm::Session`

| function | what it does |
|---|---|
| `Session::load_inp(text, settings, level)` | Import `.inp` text with `KEY=VALUE` overrides (as `hm dump --set`), prepare, and initialise. An input or set-up error is not an `Err`: the session then has no steps, `open_error()` gives EPANET's code, and the dump holds it. |
| `step()` | One hydraulic step: solve at the current time (`EN_runH`), keep that solution's heads and flows, advance (`EN_nextH`). Returns `t`, `tstep` and the codes, or `None` once the run has ended. |
| `heads()`, `flows()` | Node heads (ft) and link flows (cfs) of the last solved step, in index order (`ids()` gives the IDs). |
| `save_state()` | The state blob (docs/STATE_FORMAT.md) between two steps, carrying the dump's hash chain. |
| `restore_state(blob)` | Continue from a blob saved here or by native `hm run --mode portable --pause-at`. The run continues at the paused step. |
| `finish()` | Run to the end; returns the end record and the `.eor` bytes written since loading (or since the restore). |

The session runs through the same code as `hm dump`: `hm-run`'s dump loop over `hm_core::Simulation`. Its `.eor` records and run hash are therefore those of the native portable run.

## Exported functions (for JavaScript)

`tools/wasm/hm.mjs` wraps them:

```js
import { loadEngine, endRecord } from './tools/wasm/hm.mjs';
const hm = await loadEngine('target/wasm32-unknown-unknown/release/hm_wasm.wasm');
hm.load(inpText, ['DURATION=7200']);          // throws on a bad setting
const warning = hm.warning();                 // e.g. the input asks for water quality; or null
while (hm.step()) {
  const { t } = hm.lastStep();
  const heads = hm.heads();                   // Float64Array
}
const blob = hm.saveState();                  // between steps
const { steps, runHash, lastCode } = endRecord(hm.finish());
```

Data crosses the boundary through two buffers owned by the module:
- `hm_in(len)` sizes the input buffer and returns its address; the host writes the bytes there;
- functions that return bytes leave them in the output buffer (`hm_out_ptr`, `hm_out_len`).

Functions that return `i32` give -1 on failure, and `hm_error` then puts the message in the output buffer. The Rust side never dereferences a host pointer. The only `unsafe`-flagged items are the `#[unsafe(no_mangle)]` export attributes.

| export | |
|---|---|
| `hm_subscribe(len)`, `hm_unsubscribe(k)`, `hm_sub_fields(k)`, `hm_sub_frame(k)`, `hm_sub_ptr(k, i)`, `hm_sub_len(k, i)`, `hm_sub_ipc(k, len)` | Subscriptions (M12): a JSON spec in the input buffer; after each step, the frame's fields as f64 arrays in WASM memory (pointer and length), or one table as Arrow IPC bytes. `hm.subscribe(spec)` in `hm.mjs` wraps them (docs/BINDINGS.md). |
| `hm_load(text_len, level)` | The input buffer holds the `.inp` text, then settings one per line, then optionally a line `--commands` and a command log (docs/COMMANDS.md; `hm.load(inp, settings, level, commandsText)` in `hm.mjs`). `level`: 0 = hashes, 1 = full arrays. |
| `hm_warning()` | The next warning as text in the output buffer; returns its length, 0 if there is none. After `hm_load`, it says that the input asks for a water-quality analysis, which hm does not run. `hm.warning()` in `hm.mjs` returns the text or null. |
| `hm_open_error()`, `hm_model_hash()` | EPANET's open/set-up error (0 if none), and the model hash a blob must carry. |
| `hm_step()` | 1 = a step ran, 0 = the run had ended. Then `hm_step_t()`, `hm_step_tstep()` (i64), `hm_step_run_code()`. |
| `hm_heads()`, `hm_flows()` | f64 little-endian into the output buffer; returns the count. |
| `hm_node_ids()`, `hm_link_ids()` | IDs, one per line. |
| `hm_save_state()`, `hm_restore_state(len)` | Blob out; blob in from the input buffer. `hm_restore_state` returns the step the run continues at. |
| `hm_finish()` | Runs to the end; returns the length of the `.eor` bytes in the output buffer. |
| `hm_version()`, `hm_error()` | Strings into the output buffer. |

One session at a time per instance.

## The portable gate

`tools/check.sh` runs it after `hm check`; it needs node 18 or later. You can also run it on its own:

```bash
node tools/wasm/portable_check.mjs --tier full
```

For every case of the tier, the script checks four things:
1. **Whole run:** native `hm dump --mode portable` and the WASM run give the same steps, run hash and last code.
2. **Native blob into WASM:** a blob saved by native `hm run --mode portable --pause-at T`, at the middle step, is restored in WASM and run on. It must end with the same record.
3. **WASM blob into native:** a blob saved by WASM after a quarter of the steps is resumed by native `hm resume --mode portable`. It must end with the same record.
4. **Recorded results:** the end record equals `results/manifest-portable.json`. `--update` adds new cases to that file, but refuses to change an existing hash.

A blob restores on the other side only if the model hash, the mode and the engine version agree. So steps 2 and 3 also check that the canonical model hash is the same natively and in WASM.

On Windows the script runs `target\release\hm.exe`. It is the way to check a native MSVC build against the same portable manifest (docs/PHASE1_PLAN.md §5).
