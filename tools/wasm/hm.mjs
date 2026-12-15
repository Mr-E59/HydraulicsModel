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
