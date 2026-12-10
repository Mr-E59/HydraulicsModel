#!/usr/bin/env python3
"""Benchmark hm against the EPANET C oracle (M9, docs/BENCHMARKS.md).

    tools/bench.py [--repeat 5] [--only NAME,...] [--out results/bench-baseline.json]

Runs `oracle/build/epanet-bench` and `target/release/hm bench` on the big
networks, each case `--repeat` times alternately, and records the median of
every timing, the step and iteration counts (which must be equal on both
sides: the runs are identical, D0) and the peak RSS. Run from the repository
root after `tools/setup.sh` and `cargo build --release -p hm-cli`. Timings
from different machines are not comparable; the file records the machine.
"""
import argparse, json, os, platform, statistics, subprocess, sys, time

CASES = [
    # name, input, settings
    ("bwsn2_1s_1h", "corpus/networks/ext/BWSN2.inp", ["DURATION=3600", "HYDSTEP=1", "RULESTEP=1"]),
    ("bwsn2_r100_1s_1h", "corpus/networks/ext/BWSN2_r100.inp", ["DURATION=3600", "HYDSTEP=1", "RULESTEP=1"]),
    ("ltown_1s_6h", "corpus/networks/ext/L-TOWN.inp", ["DURATION=21600", "HYDSTEP=1", "RULESTEP=1"]),
    ("ky12_1s_1h", "corpus/networks/ext/KY12.inp", ["DURATION=3600", "HYDSTEP=1", "RULESTEP=1"]),
    ("grid57460_snapshot", "corpus/networks/ext/GRID57460.inp", []),
    ("grid57460_1s_1min", "corpus/networks/ext/GRID57460.inp", ["DURATION=60", "HYDSTEP=1"]),
]
KEYS = ["open_s", "setup_s", "run_s", "peak_rss_kb"]


def run(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode != 0:
        sys.exit(f"{' '.join(cmd)}: exit {p.returncode}\n{p.stderr}")
    return json.loads(p.stdout.strip().splitlines()[-1])


def cmdout(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True).stdout.strip().splitlines()[0]
    except (OSError, IndexError):
        return ""


def cpu_model():
    try:
        for l in open("/proc/cpuinfo"):
            if l.startswith("model name"):
                return l.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repeat", type=int, default=5)
    ap.add_argument("--only", default="")
    ap.add_argument("--out", default="results/bench-baseline.json")
    a = ap.parse_args()
    only = set(filter(None, a.only.split(",")))
    results = []
    for name, inp, sets in CASES:
        if only and name not in only:
            continue
        if not os.path.exists(inp):
            sys.exit(f"{inp} missing (run tools/setup.sh)")
        setargs = [x for s in sets for x in ("--set", s)]
        runs = {"epanet": [], "hm": []}
        for _ in range(a.repeat):
            runs["epanet"].append(run(["oracle/build/epanet-bench", "--inp", inp] + setargs))
            runs["hm"].append(run(["target/release/hm", "bench", "--inp", inp] + setargs))
        row = {"case": name, "input": inp, "set": sets}
        for side, rs in runs.items():
            counts = {(r["steps"], r["iterations"], r["last_code"]) for r in rs}
            if len(counts) != 1:
                sys.exit(f"{name}/{side}: runs differ in steps or iterations: {counts}")
            steps, iters, code = counts.pop()
            med = {k: statistics.median(r[k] for r in rs) for k in KEYS}
            row[side] = {
                **{k: round(v, 6) for k, v in med.items()},
                "steps": steps,
                "iterations": iters,
                "last_code": code,
                "ms_per_step": round(1000 * med["run_s"] / steps, 4),
                "iterations_per_step": round(iters / steps, 4),
            }
        e, h = row["epanet"], row["hm"]
        if (e["steps"], e["iterations"], e["last_code"]) != (h["steps"], h["iterations"], h["last_code"]):
            sys.exit(f"{name}: hm and EPANET runs differ: {e} vs {h}")
        row["hm_over_epanet"] = {
            "run": round(h["run_s"] / e["run_s"], 3),
            "setup": round(h["setup_s"] / e["setup_s"], 3) if e["setup_s"] > 0 else None,
            "peak_rss": round(h["peak_rss_kb"] / e["peak_rss_kb"], 3),
        }
        results.append(row)
        print(f"{name:20} steps {e['steps']:6}  ms/step EPANET {e['ms_per_step']:9.4f}  hm {h['ms_per_step']:9.4f}"
              f"  ({row['hm_over_epanet']['run']:.2f}x)  setup {e['setup_s']:.3f}s / {h['setup_s']:.3f}s"
              f"  RSS {e['peak_rss_kb']} / {h['peak_rss_kb']} kB", flush=True)
    out = {
        "comment": "Median of --repeat alternating runs of oracle/build/epanet-bench and hm bench (tools/bench.py, "
                   "docs/BENCHMARKS.md). Not comparable across machines.",
        "date": time.strftime("%Y-%m-%d"),
        "repeat": a.repeat,
        "machine": {
            "cpu": cpu_model(),
            "cores": os.cpu_count(),
            "kernel": platform.release(),
            "rustc": cmdout(["rustc", "--version"]),
            "gcc": cmdout(["gcc", "--version"]),
            "glibc": platform.libc_ver()[1],
        },
        "cases": results,
    }
    with open(a.out, "w") as f:
        f.write(json.dumps(out, indent=1) + "\n")
    print(f"wrote {a.out}")


if __name__ == "__main__":
    main()
