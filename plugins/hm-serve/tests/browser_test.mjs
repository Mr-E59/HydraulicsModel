// M13 gate: the browser page (clients/web/index.html, apache-arrow JS)
// runs against `hm serve` in a headless browser (docs/INTEGRATION.md §10).
//
//   node plugins/hm-serve/tests/browser_test.mjs HM_SERVE ARROW_DIR [SCREENSHOT]
//
// ARROW_DIR holds Arrow.es2015.min.js (npm apache-arrow). Starts the
// server with the page and Arrow as static files, opens the page in
// headless Chromium (Playwright), and:
//  1. drives the page's own controls: open Net1, run; the page shows the
//     end of the run with the manifest's run hash and a table of heads;
//  2. through the page's client, runs Net1 with a record subscription in
//     internal units; this script, as its own WebSocket client with Node's
//     apache-arrow, does the same; the head and flow bytes the page decoded
//     equal this script's, and the run hash equals the manifest's.
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const [serveBin, arrowDir, shot] = process.argv.slice(2).map((p) => p && path.resolve(p));
const Arrow = require(path.join(arrowDir, "Arrow.node.js"));
const { chromium } = require("playwright");
const manifest = Object.fromEntries(JSON.parse(readFileSync(path.join(ROOT, "results/manifest.json"))).cases.map((c) => [c.case, c]));
const NET1 = manifest.net1;

function fail(msg) {
  console.error("FAIL " + msg);
  process.exitCode = 1;
}
function check(ok, msg) {
  if (!ok) throw new Error(msg);
}

// ---- the server ----
const server = spawn(serveBin, ["--ws", "127.0.0.1:0", "--static", path.join(ROOT, "plugins/hm-serve/clients/web"),
  "--static", arrowDir, "--inp-root", path.join(ROOT, "corpus")], { stdio: ["ignore", "pipe", "inherit"] });
const url = await new Promise((resolve, reject) => {
  let out = "";
  server.stdout.on("data", (d) => {
    out += d;
    const m = out.match(/^ws (ws:\/\/\S+)$/m);
    if (m && /^ready$/m.test(out)) resolve(m[1]);
  });
  server.on("exit", (c) => reject(new Error(`hm-serve exited (${c})`)));
});
const http = url.replace("ws://", "http://");

// ---- this script's own client (Node's WebSocket and apache-arrow) ----
function nodeClient() {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    const c = { ws, id: 1, pending: new Map(), streams: {} };
    c.request = (op, args = {}) => {
      const id = c.id++;
      ws.send(JSON.stringify({ ...args, op, id }));
      return new Promise((res, rej) => c.pending.set(id, { res, rej }));
    };
    ws.onmessage = (e) => {
      if (typeof e.data === "string") {
        const v = JSON.parse(e.data);
        if (v.event) return;
        const p = c.pending.get(v.id);
        c.pending.delete(v.id);
        v.ok ? p.res(v) : p.rej(new Error(v.error));
        return;
      }
      const b = new Uint8Array(e.data);
      const key = `${new DataView(e.data).getUint32(0, true)}/${b[4]}`;
      (c.streams[key] ??= []).push(b.slice(5));
    };
    ws.onopen = () => resolve(c);
    ws.onerror = () => reject(new Error("node WebSocket error"));
  });
}
const TABLE_ID = { nodes: 1, links: 2 };
function nodeColumn(c, sub, table, column) {
  const msgs = c.streams[`${sub}/${TABLE_ID[table]}`];
  const t = Arrow.tableFromIPC(Buffer.concat(msgs));
  const parts = t.batches.map((b) => {
    const v = b.getChild(column).data[0].values;
    return Buffer.from(v.buffer, v.byteOffset, v.byteLength);
  });
  return { b64: Buffer.concat(parts).toString("base64"), batches: t.batches.length };
}

const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  await page.goto(http);
  check(await page.evaluate(() => typeof Arrow.tableFromIPC === "function"), "apache-arrow did not load");

  // 1. the page's own controls
  await page.click("#open");
  await page.waitForFunction(() => /session \d+ open: 11 nodes/.test(document.getElementById("status").textContent));
  await page.click("#run");
  await page.waitForFunction(() => /^ended at step/.test(document.getElementById("status").textContent), null, { timeout: 30000 });
  const status = await page.textContent("#status");
  check(status.includes(`run hash ${NET1.run_hash}`), `the page shows ${status}`);
  const rows = await page.$$eval("#nodes tbody tr", (r) => r.length);
  check(rows > 0, "the page shows no heads");
  const unit = await page.textContent("#nodes thead th:nth-child(2)");
  check(unit === "Head (m)", `metric by default: ${unit}`);
  if (shot) await page.screenshot({ path: shot, fullPage: true });
  console.log(`page: ${status}; ${rows} rows of heads in m`);

  // 2. the page's client and this script's client, same run, same bytes
  const spec = { fields: ["head", "flow"], delivery: "record", units: "internal", events: false };
  const pageRes = await page.evaluate(async (spec) => {
    const p = window.hmPage;
    await p.request("close");
    await p.request("open", { inp_path: "networks/Net1.inp", units: "internal" });
    const s = await p.request("subscribe", { spec });
    const r = await p.request("run");
    // every frame of the subscription has come before `stopped`
    return { sub: s.sub, hash: r.hash, head: p.columnBase64(s.sub, "nodes", "head"), flow: p.columnBase64(s.sub, "links", "flow"),
             batches: p.subs[s.sub].streams.nodes.batches.length };
  }, spec);
  const c = await nodeClient();
  await c.request("open", { inp_path: "networks/Net1.inp", units: "internal" });
  const s = await c.request("subscribe", { spec });
  const r = await c.request("run");
  const head = nodeColumn(c, s.sub, "nodes", "head");
  const flow = nodeColumn(c, s.sub, "links", "flow");
  check(r.hash.run_hash === NET1.run_hash && pageRes.hash.run_hash === NET1.run_hash, "run hash");
  check(pageRes.batches === NET1.steps && head.batches === NET1.steps, `${pageRes.batches} / ${head.batches} snapshots, want ${NET1.steps}`);
  check(pageRes.head === head.b64, "head: the page's bytes differ from Node's");
  check(pageRes.flow === flow.b64, "flow: the page's bytes differ from Node's");
  c.ws.close();
  check(errors.length === 0, "page errors: " + errors.join("; "));
  console.log(`browser: ${pageRes.batches} snapshots of head and flow equal Node's bit for bit; run hash ${NET1.run_hash}`);
  console.log("PASS browser");
} catch (e) {
  fail(e.message);
} finally {
  await browser.close();
  server.kill();
}
