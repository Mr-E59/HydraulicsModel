// JavaScript wrapper for the hm WebAssembly module (docs/WASM_API.md).
//
//   import { loadEngine } from './hm.mjs';
//   const hm = await loadEngine('target/wasm32-unknown-unknown/release/hm_wasm.wasm');
//   hm.load(inpText, ['DURATION=7200']);
//   while (hm.step()) { const heads = hm.heads(); ... }
//   const eor = hm.finish();               // the .eor dump (Uint8Array)
//
// The module needs no imports (no WASI): it is pure computation.
import { readFile } from 'node:fs/promises';

export async function loadEngine(wasmPath) {
  const bytes = await readFile(wasmPath);
  const { instance } = await WebAssembly.instantiate(bytes, {});
  return new Engine(instance.exports);
}

export class Engine {
  constructor(x) {
    this.x = x;
  }
  // bytes -> the module's input buffer
  #input(bytes) {
    const p = this.x.hm_in(bytes.length);
    new Uint8Array(this.x.memory.buffer, p, bytes.length).set(bytes);
  }
  // the module's output buffer -> a copy
  #output() {
    return new Uint8Array(this.x.memory.buffer, this.x.hm_out_ptr(), this.x.hm_out_len()).slice();
  }
  #check(r) {
    if (r < 0) {
      this.x.hm_error();
      throw new Error(new TextDecoder().decode(this.#output()));
    }
    return r;
  }
  version() {
    this.x.hm_version();
    return new TextDecoder().decode(this.#output());
  }
  // .inp text (string or bytes) and KEY=VALUE settings; level 'hashes' or 'full';
  // commands: an optional command log (docs/COMMANDS.md) as text
  load(inp, settings = [], level = 'hashes', commands = '') {
    const enc = new TextEncoder();
    const text = typeof inp === 'string' ? enc.encode(inp) : inp;
    const set = enc.encode(settings.map((s) => s + '\n').join('') + (commands ? '--commands\n' + commands : ''));
    const all = new Uint8Array(text.length + set.length);
    all.set(text);
    all.set(set, text.length);
    this.#input(all);
    this.#check(this.x.hm_load(text.length, level === 'full' ? 1 : 0));
  }
  openError() {
    return this.x.hm_open_error();
  }
  // the next warning, or null: after load(), that the input asks for a
  // water-quality analysis (hm runs hydraulics only)
  warning() {
    return this.x.hm_warning() ? new TextDecoder().decode(this.#output()) : null;
  }
  modelHash() {
    return this.x.hm_model_hash();
  }
  // one step; false once the run has ended
  step() {
    return this.#check(this.x.hm_step()) === 1;
  }
  lastStep() {
    return { t: Number(this.x.hm_step_t()), tstep: Number(this.x.hm_step_tstep()), code: this.x.hm_step_run_code() };
  }
  #f64s(n) {
    const b = this.#output();
    return new Float64Array(b.buffer, b.byteOffset, n);
  }
  heads() {
    return this.#f64s(this.#check(this.x.hm_heads()));
  }
  flows() {
    return this.#f64s(this.#check(this.x.hm_flows()));
  }
  nodeIds() {
    this.#check(this.x.hm_node_ids());
    return new TextDecoder().decode(this.#output()).split('\n');
  }
  linkIds() {
    this.#check(this.x.hm_link_ids());
    return new TextDecoder().decode(this.#output()).split('\n');
  }
  saveState() {
    this.#check(this.x.hm_save_state());
    return this.#output();
  }
  // returns the step the run continues at
  restoreState(blob) {
    this.#input(blob);
    return this.#check(this.x.hm_restore_state(blob.length));
  }
  // run to the end; the .eor bytes
  finish() {
    this.#check(this.x.hm_finish());
    return this.#output();
  }
  // Units of later subscriptions and of command values: 'metric' (the
  // default), 'model' or 'internal'; flowUnits (metric) e.g. 'CMH'.
  setUnits(units, flowUnits = '') {
    const t = new TextEncoder().encode(flowUnits ? `${units} ${flowUnits}` : units);
    this.#input(t);
    this.#check(this.x.hm_set_units(t.length));
  }
  // A command between steps, values in the session's units; EPANET's code.
  command(line, client = 0) {
    const t = new TextEncoder().encode(line);
    this.#input(t);
    const c = this.x.hm_command(t.length, client);
    this.#check(c);
    return c;
  }
  commandLog() {
    this.#check(this.x.hm_command_log());
    return new TextDecoder().decode(this.#output());
  }
  // Subscribe (M12; spec as in docs/BINDINGS.md, an object or JSON text).
  // Delivery is always 'record'; read the frame after each step().
  subscribe(spec = {}) {
    const text = new TextEncoder().encode(typeof spec === 'string' ? spec : JSON.stringify(spec));
    this.#input(text);
    const k = this.x.hm_subscribe(text.length);
    this.#check(k);
    const n = this.x.hm_sub_fields(k);
    const names = n ? new TextDecoder().decode(this.#output()).split('\n') : [];
    return new Subscription(this, k, names);
  }
  // used by Subscription
  _sub(k) {
    const x = this.x;
    if (x.hm_sub_frame(k) === 0) return null;
    const m = new Float64Array(x.memory.buffer, x.hm_out_ptr(), 5);
    return { step: m[0], t: m[1], tstep: m[2], code: m[3], seq: m[4] };
  }
  _view(k, i) {
    const n = this.x.hm_sub_len(k, i);
    this.#check(n);
    return new Float64Array(this.x.memory.buffer, this.x.hm_sub_ptr(k, i), n);
  }
  _ipc(k, table) {
    const t = new TextEncoder().encode(table);
    this.#input(t);
    this.#check(this.x.hm_sub_ipc(k, t.length));
    return this.#output();
  }
  _unsub(k) {
    this.#check(this.x.hm_unsubscribe(k));
  }
}

// The end record of an .eor dump: { steps, runHash (16 hex), lastCode }.
export function endRecord(eor) {
  const v = new DataView(eor.buffer, eor.byteOffset, eor.length);
  const at = eor.length - 17;
  if (eor[at] !== 0x45) throw new Error('no end record');
  return {
    steps: v.getUint32(at + 1, true),
    runHash: v.getBigUint64(at + 5, true).toString(16).padStart(16, '0'),
    lastCode: v.getInt32(at + 13, true),
  };

}

// A subscription. frame() gives the last step's frame, or null: its fields
// are Float64Array views straight over the ring slots in WASM memory (no
// copy). A view is valid until the next step(), or until a call that grows
// WASM memory (e.g. ipc()); read frame.fields.x again for a fresh one.
export class Subscription {
  constructor(engine, k, fields) {
    this.engine = engine;
    this.k = k;
    this.fields = fields;
  }
  frame() {
    const f = this.engine._sub(this.k);
    if (!f) return null;
    // getters: each access makes a fresh view, so a view is never one that
    // memory growth (any call that allocates) has detached
    f.fields = {};
    this.fields.forEach((name, i) =>
      Object.defineProperty(f.fields, name, { enumerable: true, get: () => this.engine._view(this.k, i) }),
    );
    return f;
  }
  // one table of the frame as Arrow IPC stream bytes (a copy), for apache-arrow JS
  ipc(table) {
    return this.engine._ipc(this.k, table);
  }
  close() {
    this.engine._unsub(this.k);
  }
}
