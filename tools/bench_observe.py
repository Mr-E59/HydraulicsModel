#!/usr/bin/env python3
"""Overhead of hm-stream subscriptions on the step loop (M11, docs/BENCHMARKS.md).

    tools/bench_observe.py [--repeat 5] [--out results/bench-observe.json]

Runs `target/release/hm bench` on BWSN2 at 1-s steps for two hours (7,201
steps) with a subscription to all heads and flows (27,358 values a step), in
metric units (the interfaces' default since M12: one multiply per value
while the slot is filled):

- record: every step, record mode (lossless), read by an in-process
  consumer thread;
- display: display mode, read by a deliberately slow reader that sleeps
  5 ms per frame (about 3.5 steps).

This sandbox shares its CPUs, and separate runs differ by several percent,
more than the gates. So `hm bench --observe` measures the overhead *paired*
inside one run: it attaches and detaches the same subscription in
alternate blocks of 100 steps and reports the median ratio of each observed
block to its unobserved neighbour (about 70 pairs). This script repeats that
`--repeat` times and takes the median.

Gates (docs/INTEGRATION.md §10): record at most 3%, display at most 1%. The
record reader must lose nothing. Run from the repository root after
`tools/setup.sh` and `cargo build --release -p hm-cli`.
"""
import argparse, json, statistics, subprocess, sys

INP = "corpus/networks/ext/BWSN2.inp"
SETS = ["DURATION=7200", "HYDSTEP=1", "RULESTEP=1"]
VARIANTS = {
    "record": ["--observe", "record"],
    "display": ["--observe", "display", "--slow-reader-us", "5000"],
}
LIMITS = {"record": 0.03, "display": 0.01}


def run(extra):
    cmd = ["target/release/hm", "bench", "--inp", INP] + sum((["--set", s] for s in SETS), []) + extra
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode != 0:
        sys.exit(f"{' '.join(cmd)}: exit {p.returncode}\n{p.stderr}")
    return json.loads(p.stdout.strip().splitlines()[-1])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repeat", type=int, default=5)
    ap.add_argument("--out", default="results/bench-observe.json")
    a = ap.parse_args()
    runs = {k: [] for k in VARIANTS}
    for _ in range(a.repeat):
        for k, extra in VARIANTS.items():
            runs[k].append(run(extra))
    ok = True
    cpu = next((l.split(":", 1)[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "?")
    res = {"network": INP, "settings": SETS, "repeat": a.repeat, "cpu": cpu, "values_per_step": 12527 + 14831,
           "variants": {}}
    for k, rs in runs.items():
        over = statistics.median(r["paired_overhead"] for r in rs)
        row = {
            "paired_overhead_median": round(over, 4),
            "paired_overhead_runs": [r["paired_overhead"] for r in rs],
            "pairs_per_run": rs[0]["pairs"],
            "step_us_median": round(1e6 * statistics.median(r["run_s"] / r["steps"] for r in rs), 1),
            "delivered": [r["observed"] for r in rs],
            "not_delivered": [r["lost"] for r in rs],
            "limit": LIMITS[k],
        }
        row["pass"] = over <= LIMITS[k] and (k != "record" or all(r["lost"] == 0 for r in rs))
        ok &= row["pass"]
        res["variants"][k] = row
        print(f"{k:<8} overhead {100 * over:+5.2f}% (limit {100 * LIMITS[k]:.0f}%; runs "
              + ", ".join(f"{100 * r['paired_overhead']:+.2f}%" for r in rs) + ")"
              + f"  step {row['step_us_median']} us  {'pass' if row['pass'] else 'FAIL'}")
    res["pass"] = ok
    json.dump(res, open(a.out, "w"), indent=1)
    print("PASS" if ok else "FAIL")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
