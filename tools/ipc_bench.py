#!/usr/bin/env python3
"""What a slow display client over IPC costs the engine (M13 gate,
docs/INTEGRATION.md §10: at most 1% on BWSN2; docs/BENCHMARKS.md).

    target/ipc-venv/bin/python tools/ipc_bench.py [--repeat 5] [--out results/bench-ipc.json]

Runs BWSN2 at 1-s steps (7,201 steps, as tools/bench_observe.py) in
`hm-serve`. Client A (Unix socket) drives the run in blocks of 100 steps
with `step {n: 100}`; each reply carries `engine_s`, the time spent in
`hm_step` for the block. Client B (WebSocket, another session client)
alternately subscribes and unsubscribes before each block: a display
subscription to every field of every element in metric units, which it
reads slowly (it sleeps 50 ms per data frame, so its queue is almost
always full and the server asks the engine for a frame only when B has
taken the last one).

Separate runs on this shared machine differ by several percent, so the
overhead is measured paired, inside one run: each block with B subscribed
against the mean of its two neighbours without, median over the run; the
result is the median of `--repeat` runs. Exit 1 if it exceeds 1%.

`--control` runs the same alternation without subscribing (the noise
floor of the paired figure; no gate, nothing written).

Needs target/release/hm-serve and PyArrow (the client's only dependency).
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import threading
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
sys.path.insert(0, os.path.join(ROOT, "plugins/hm-serve/clients/python"))
from hm_client import Client  # noqa: E402

INP = "networks/ext/BWSN2.inp"
SETS = ["DURATION=7200", "HYDSTEP=1", "RULESTEP=1"]
BLOCK = 100
LIMIT = 0.01


def start_server(tmp):
    sock = os.path.join(tmp, "bench.sock")
    p = subprocess.Popen([os.path.join(ROOT, "target/release/hm-serve"), "--ws", "127.0.0.1:0", "--unix", sock,
                          "--inp-root", os.path.join(ROOT, "corpus")], stdout=subprocess.PIPE, text=True)
    where = {}
    for line in p.stdout:
        k, _, v = line.strip().partition(" ")
        if k == "ready":
            break
        where[k] = v
    return p, where


class SlowClient:
    """B: sends its requests without waiting and reads everything slowly."""

    def __init__(self, url, session):
        self.c = Client.connect(url)
        self.c.request("attach", session=session)
        self.frames = 0
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        while True:
            m = self.c.t.recv()
            if m is None:
                return
            is_text, p = m
            if not is_text and p[4] < 100 and len(p) > 4096:  # a record batch of an element table: slowly
                self.frames += 1
                time.sleep(0.05)

    def send(self, op, **kw):
        kw.update(op=op, id=0)
        self.c.t.send_text(json.dumps(kw))


def one_run(where, control=False, spec=None):
    a = Client.connect("unix:" + where["unix"])
    sid = a.request("open", inp_path=INP, settings=SETS)["session"]
    b = SlowClient(where["ws"], sid)
    spec = spec or {"fields": "all", "delivery": "display"}

    def subs():
        return [s["sub"] for s in a.request("status")["subscriptions"]]

    blocks = []  # (with_b, engine_s)
    k = 0
    while True:
        with_b = k % 2 == 1
        if with_b and not control:
            b.send("subscribe", spec=spec)
            while not subs():
                time.sleep(0.002)
        if with_b and control:
            subs()  # the same requests, no subscription: the noise floor
            subs()
        r = a.request("step", n=BLOCK)
        if with_b and not control:
            b.send("unsubscribe", sub=subs()[0])
            while subs():
                time.sleep(0.002)
        if r["steps_run"] == BLOCK:
            blocks.append((with_b, r["engine_s"]))
        if r["done"] or r["steps_run"] < BLOCK:
            break
        k += 1
    ratios = []
    for i, (w, t) in enumerate(blocks):
        if w and 0 < i < len(blocks) - 1:
            ratios.append(t / ((blocks[i - 1][1] + blocks[i + 1][1]) / 2))
    a.request("close")
    a.close()
    return {"pairs": len(ratios), "paired_overhead": statistics.median(ratios) - 1, "frames_to_b": b.frames,
            "block_ms": 1000 * statistics.median(t for w, t in blocks if not w)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repeat", type=int, default=5)
    ap.add_argument("--out", default=os.path.join(ROOT, "results/bench-ipc.json"))
    ap.add_argument("--spec", help="the slow client's subscription spec (JSON; default every field, display)")
    ap.add_argument("--control", action="store_true",
                    help="B never subscribes: measures the noise floor of the paired figure (no gate)")
    a = ap.parse_args()
    import tempfile
    tmp = tempfile.mkdtemp()
    p, where = start_server(tmp)
    try:
        spec = json.loads(a.spec) if a.spec else None
        runs = [one_run(where, a.control, spec) for _ in range(a.repeat)]
    finally:
        p.terminate()
    over = statistics.median(r["paired_overhead"] for r in runs)
    if a.control:
        for r in runs:
            print(f"control run: {r['pairs']} pairs, {100 * r['paired_overhead']:+.2f}%")
        print(f"control (no subscription): {100 * over:+.2f}%")
        return
    cpu = next((l.split(":", 1)[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "?")
    res = {"network": INP, "settings": SETS, "block_steps": BLOCK, "repeat": a.repeat, "cpu": cpu,
           "slow_display_overhead": over, "limit": LIMIT, "runs": runs}
    with open(a.out, "w") as f:
        json.dump(res, f, indent=1)
        f.write("\n")
    for r in runs:
        print(f"run: {r['pairs']} pairs, overhead {100 * r['paired_overhead']:+.2f}%, {r['frames_to_b']} frames to "
              f"the slow client, {r['block_ms']:.1f} ms per {BLOCK}-step block")
    ok = over <= LIMIT
    print(f"{'pass' if ok else 'FAIL'}  slow display client over IPC: {100 * over:+.2f}% (limit {100 * LIMIT:.0f}%)")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
