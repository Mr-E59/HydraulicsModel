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

const hm = (...a) => execFileSync(hmBin, a, { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
const same = (a, b) => a.steps === b.steps && a.runHash === b.runHash && a.lastCode === b.lastCode;
const show = (e) => `${e.steps} steps, ${e.runHash}, code ${e.lastCode}`;

const cases = JSON.parse(readFileSync(join(root, 'corpus/cases.json'))).cases.filter(
  (c) => tier === 'full' || c.tier === 'quick',
);
const d0 = Object.fromEntries(JSON.parse(readFileSync(join(root, 'results/manifest.json'))).cases.map((m) => [m.case, m]));
const old = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath)) : { cases: [] };
const oldBy = Object.fromEntries(old.cases.map((m) => [m.case, m]));
const engine = await loadEngine(wasmPath);
const results = [];
let crossings = 0;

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
      `${entry.same_as_d0 ? '  (= D0)' : ''}  ${crossed} blob crossings`,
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
console.log(`summary: ${n} cases, native = WASM on ${n - failures.filter((f) => /native .* WASM/.test(f)).length}; ${crossings} blob crossings matched; ${failures.length} failure(s)`);
console.log(failures.length ? 'FAIL' : 'PASS');
process.exit(failures.length ? 1 : 0);
