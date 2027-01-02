#!/usr/bin/env node
// M8 gate: the portable mode gives the same results natively and in WASM,
// and state blobs cross between the two (docs/WASM_API.md).
//
//   node tools/wasm/portable_check.mjs [--tier quick|full] [--update]
//
// Needs target/release/hm and the release WASM module
// (cargo build --release -p hm-cli; cargo build --release --target
// wasm32-unknown-unknown -p hm-wasm); tools/check.sh builds both.
//
// For every case of the tier:
//   1. native `hm dump --mode portable`  vs  WASM load + run: same steps,
//      run hash and last code;
//   2. native `hm run --mode portable --pause-at T` (T = time of the middle
//      step), then the blob restored in WASM and run on: same end record;
//   3. WASM paused after a quarter of the steps, `save_state`, then native
//      `hm resume --mode portable`: same end record;
//   4. the result equals results/manifest-portable.json (with --update:
//      record it there instead; existing entries must not change).
// Also: the module imports nothing and declares neither simd128 nor
// relaxed-simd (relaxed-simd's relaxed_madd is WASM's only FMA).
//
// Exit 0 only if everything matches.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, mkdirSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadEngine, endRecord } from './hm.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '../..');
const args = process.argv.slice(2);
const tier = args.includes('--tier') ? args[args.indexOf('--tier') + 1] : 'quick';
const update = args.includes('--update');
const hmBin = join(root, 'target/release', process.platform === 'win32' ? 'hm.exe' : 'hm');
const wasmPath = join(root, 'target/wasm32-unknown-unknown/release/hm_wasm.wasm');
const tmp = join(root, 'results/runs/portable');
const manifestPath = join(root, 'results/manifest-portable.json');
mkdirSync(tmp, { recursive: true });

const failures = [];
const fail = (msg) => {
  failures.push(msg);
  console.log('  FAIL ' + msg);
};

// --- module checks
const module = new WebAssembly.Module(readFileSync(wasmPath));
const imports = WebAssembly.Module.imports(module);
if (imports.length) fail(`the module imports ${imports.map((i) => i.module + '.' + i.name).join(', ')}`);
const features = (() => {
  const s = WebAssembly.Module.customSections(module, 'target_features');
  if (!s.length) return null;
  const b = new Uint8Array(s[0]);
  let p = 0;
  const out = [];
  for (let n = b[p++], i = 0; i < n; i++) {
    const prefix = String.fromCharCode(b[p++]);
    const len = b[p++];
    out.push(prefix + new TextDecoder().decode(b.slice(p, p + len)));
    p += len;
  }
  return out;
})();
if (!features) fail('the module has no target_features section to check');
else {
  const bad = features.filter((f) => f.startsWith('+') && /simd/.test(f));
  if (bad.length) fail(`the module uses ${bad.join(', ')} (no SIMD or relaxed-SIMD allowed in WASM builds)`);
  console.log(`module: no imports; features ${features.join(' ')}`);
}

const engine = await loadEngine(wasmPath);
const hm = (...a) => execFileSync(hmBin, a, { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
// The dump's hash (FNV-1a over 64-bit little-endian words) in 32-bit limbs:
// h = (h ^ w) * 0x100000001b3 mod 2^64, as [lo, hi]
const TWO32 = 4294967296;
const FNV_INIT = () => [0x84222325, 0xcbf29ce4];
function mixWord(h, wlo, whi) {
  const lo = (h[0] ^ wlo) >>> 0;
  const hi = (h[1] ^ whi) >>> 0;
  const p = lo * 0x1b3;
  h[0] = p % TWO32;
  h[1] = (hi * 0x1b3 + Math.floor(p / TWO32) + lo * 256) % TWO32;
}
function hashBytes(bytes) {
  const h = FNV_INIT();
  const n = bytes.length;
  const full = n - (n % 8);
  const dv = new DataView(bytes.buffer, bytes.byteOffset, n);
  for (let i = 0; i < full; i += 8) mixWord(h, dv.getUint32(i, true), dv.getUint32(i + 4, true));
  if (full < n) {
    const tail = new Uint8Array(8);
    tail.set(bytes.subarray(full));
    const t = new DataView(tail.buffer);
    mixWord(h, t.getUint32(0, true), t.getUint32(4, true));
  }
  return h;
}
const hex = (h) => h[1].toString(16).padStart(8, '0') + h[0].toString(16).padStart(8, '0');
// the .eor step arrays as subscription fields, in the dump's order
const EOR_FIELDS = ['int_scalars', 'solver_scalars', 'flow_balance', 'head', 'demand', 'demand_full',
  'demand_delivered', 'emitter_flow', 'leakage_flow', 'flow', 'setting', 'status', 'old_status', 'tank_volume', 'energy'];
// the bytes the dump hashes for one field, from its Float64Array view
function fieldBytes(name, v) {
  if (name === 'status' || name === 'old_status') return Uint8Array.from(v);
  if (name === 'int_scalars') return new Uint8Array(BigInt64Array.from(v, (x) => BigInt(x)).buffer);
  return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
}
// 4. (M12) a subscribed WASM run, read through Float64Array views over the
// ring slots, must give native portable's run hash: the same values, bit
// for bit
function subscribedRun(inpBytes, set, cmds) {
  engine.load(inpBytes, set, 'hashes', cmds);
  if (engine.openError()) return null;
  const sub = engine.subscribe({ fields: EOR_FIELDS, units: 'internal', delivery: 'record', events: false });
  // the default units are metric: internal × EPANET's constant, bit for bit
  const met = engine.subscribe({ fields: ['head', 'demand', 'flow'], events: false });
  let metricChecked = 0;
  const run = FNV_INIT();
  let steps = 0;
  let views = 0;
  while (engine.step()) {
    const f = sub.frame();
    if (!f) throw new Error(`no frame at step ${steps}`);
    if (steps === 0) {
      // Arrow IPC stream bytes of a table: continuation marker, ends with the end-of-stream marker
      const ipc = sub.ipc('nodes');
      const dv = new DataView(ipc.buffer, ipc.byteOffset, ipc.length);
      if (dv.getUint32(0, true) !== 0xffffffff || dv.getUint32(ipc.length - 8, true) !== 0xffffffff || dv.getUint32(ipc.length - 4, true) !== 0)
        throw new Error('the frame\'s IPC bytes are not an Arrow IPC stream');
    }
    const sh = FNV_INIT();
    for (const name of EOR_FIELDS) {
      const a = hashBytes(fieldBytes(name, f.fields[name]));
      mixWord(sh, a[0], a[1]);
      views++;
    }
    mixWord(run, sh[0], sh[1]);
    const mf = met.frame();
    for (const [name, k] of [['head', 0.3048], ['demand', 28.317], ['flow', 28.317]]) {
      const a = f.fields[name];
      const b = mf.fields[name];
      for (let i = 0; i < a.length; i++)
        if (!Object.is(a[i] * k, b[i])) throw new Error(`metric ${name}[${i}] at step ${steps}: ${b[i]} != ${a[i]} * ${k}`);
      metricChecked += a.length;
    }
    steps++;
  }
  engine.finish();
  return { steps, runHash: hex(run), views, metricChecked };
}

// Q0: an input that asks for a quality analysis warns once after load()
for (const [net, want] of [['Net1.inp', 1], ['coverage_dw_si.inp', 0]]) {
  engine.load(readFileSync(join(root, 'corpus/networks', net)));
  let n = 0;
  for (let w; (w = engine.warning()); n++) if (!w.includes('hydraulics only')) fail(`${net}: unexpected warning: ${w}`);
  engine.finish();
  if (n !== want) fail(`${net}: ${n} quality warnings, expected ${want}`);
}

const same = (a, b) => a.steps === b.steps && a.runHash === b.runHash && a.lastCode === b.lastCode;
const show = (e) => `${e.steps} steps, ${e.runHash}, code ${e.lastCode}`;

const cases = JSON.parse(readFileSync(join(root, 'corpus/cases.json'))).cases.filter(
  (c) => tier === 'full' || c.tier === 'quick',
);
const d0 = Object.fromEntries(JSON.parse(readFileSync(join(root, 'results/manifest.json'))).cases.map((m) => [m.case, m]));
const old = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath)) : { cases: [] };
const oldBy = Object.fromEntries(old.cases.map((m) => [m.case, m]));
const results = [];
let crossings = 0;
let subscribedRuns = 0;

for (const c of cases) {
  const inp = join(root, 'corpus', c.inp);
  if (!existsSync(inp)) {
    fail(`${c.name}: ${c.inp} missing (run tools/setup.sh)`);
    continue;
  }
  // commanded cases (M11): the same command log natively and in WASM
  const cmds = c.commands ? readFileSync(join(root, 'corpus', c.commands), 'utf8') : '';
  const sets = [...c.set.flatMap((s) => ['--set', s]), ...(c.commands ? ['--commands', join(root, 'corpus', c.commands)] : [])];
  const t0 = Date.now();
  // 1. native and WASM, whole runs
  const nativeEor = join(tmp, `${c.name}.native.eor`);
  hm('dump', '--mode', 'portable', '--inp', inp, '--out', nativeEor, '--case', c.name, ...sets);
  const native = endRecord(new Uint8Array(readFileSync(nativeEor)));
  engine.load(readFileSync(inp), c.set, 'hashes', cmds);
  const times = [];
  while (engine.step()) times.push(engine.lastStep().t);
  const wasm = endRecord(engine.finish());
  let ok = same(native, wasm);
  if (!ok) fail(`${c.name}: native ${show(native)}, WASM ${show(wasm)}`);
  // 2. native blob -> WASM, 3. WASM blob -> native
  let crossed = 0;
  if (ok && times.length >= 2) {
    const mid = Math.floor(times.length / 2);
    const blob = join(tmp, `${c.name}.native.hms`);
    hm('run', '--mode', 'portable', '--inp', inp, '--pause-at', String(times[mid]), '--save', blob, ...sets);
    engine.load(readFileSync(inp), c.set, 'hashes', cmds);
    const at = engine.restoreState(new Uint8Array(readFileSync(blob)));
    const r2 = endRecord(engine.finish());
    if (!same(native, r2)) fail(`${c.name}: native blob (step ${at}) resumed in WASM: ${show(r2)}`);
    else crossed++;

    const k = Math.max(1, Math.floor(times.length / 4));
    engine.load(readFileSync(inp), c.set, 'hashes', cmds);
    for (let i = 0; i < k; i++) engine.step();
    const wblob = join(tmp, `${c.name}.wasm.hms`);
    writeFileSync(wblob, engine.saveState());
    engine.finish();
    const resumed = join(tmp, `${c.name}.resumed.eor`);
    hm('resume', '--mode', 'portable', '--inp', inp, '--state', wblob, '--out', resumed, ...sets);
    const r3 = endRecord(new Uint8Array(readFileSync(resumed)));
    if (!same(native, r3)) fail(`${c.name}: WASM blob (step ${k}) resumed natively: ${show(r3)}`);
    else crossed++;
  }
  crossings += crossed;
  // 4. subscriptions
  const subd = subscribedRun(readFileSync(inp), c.set, cmds);
  let subscribed = '';
  if (subd) {
    if (subd.steps !== native.steps || subd.runHash !== native.runHash)
      fail(`${c.name}: the WASM subscription read ${subd.steps} steps, ${subd.runHash}; native ${show(native)}`);
    else {
      subscribedRuns++;
      subscribed = '  subscription = native';
    }
  }
  const entry = {
    case: c.name,
    steps: native.steps,
    run_hash: native.runHash,
    last_code: native.lastCode,
    same_as_d0: d0[c.name] ? d0[c.name].run_hash === native.runHash : null,
  };
  const prev = oldBy[c.name];
  if (prev && !update && (prev.run_hash !== entry.run_hash || prev.steps !== entry.steps || prev.last_code !== entry.last_code))
    fail(`${c.name}: ${show(native)}, manifest-portable.json has ${prev.steps} steps, ${prev.run_hash}, code ${prev.last_code}`);
  if (prev && update && prev.run_hash !== entry.run_hash)
    fail(`${c.name}: the recorded portable hash ${prev.run_hash} changed to ${entry.run_hash}; --update only adds cases`);
  if (!prev && !update) fail(`${c.name}: not in manifest-portable.json (run with --update and commit it)`);
  results.push(entry);
  console.log(
    `${c.name.padEnd(26)} ${((Date.now() - t0) / 1000).toFixed(2).padStart(7)}s  ${ok ? 'same' : 'DIFFERENT'}  ${show(native)}` +
      `${entry.same_as_d0 ? '  (= D0)' : ''}  ${crossed} blob crossings${subscribed}`,
  );
}

if (update && !failures.length) {
  const keep = old.cases.filter((m) => !results.some((r) => r.case === m.case));
  const all = [...keep, ...results];
  const order = JSON.parse(readFileSync(join(root, 'corpus/cases.json'))).cases.map((c) => c.name);
  all.sort((a, b) => order.indexOf(a.case) - order.indexOf(b.case));
  const out = {
    comment:
      'Portable-mode (software libm) results of hm, identical natively and in WASM (tools/wasm/portable_check.mjs). same_as_d0: the portable run hash equals the D0 manifest (no transcendental result differs on that case).',
    engine: engine.version(),
    cases: all,
  };
  writeFileSync(manifestPath, JSON.stringify(out, null, 1) + '\n');
  console.log(`wrote ${manifestPath} (${all.length} cases)`);
}
const n = results.length;
console.log(`summary: ${n} cases, native = WASM on ${n - failures.filter((f) => /native .* WASM/.test(f)).length}; ${crossings} blob crossings matched; ${subscribedRuns} subscribed WASM runs = native; ${failures.length} failure(s)`);
console.log(failures.length ? 'FAIL' : 'PASS');
process.exit(failures.length ? 1 : 0);
