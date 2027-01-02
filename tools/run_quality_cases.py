#!/usr/bin/env python3
"""Run the water-quality cases (corpus/quality_cases.json) with an oracle build.

    tools/run_quality_cases.py [--oracle oracle/build/epanet-oracle] [--tier quick|full]
                               [--only NAME,...] [--out results/runs/quality]
                               [--manifest results/manifest-quality.json]
                               [--compare OTHER_MANIFEST] [--jobs N]

Every case runs in both modes of `epanet-oracle --quality` (live, saved;
docs/ORACLE_FORMAT.md "Quality records"). The manifest holds one entry per
case and mode: the quality run hash, and the hydraulic run hash of the same
run. Hydraulics must not change because quality runs:
- a case that names a hydraulic case ("hydraulics") must give that case's
  steps, run hash and code from results/manifest.json, in both modes;
- any other case must give the same hydraulics in both modes;
- except with "live_timeline_differs": EPANET then takes other hydraulic
  steps in live mode (docs/EPANET_ISSUES.md), and the two must differ.

With --compare, exits 1 unless every entry is in that manifest and equal.
"""
import argparse, json, os, struct, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor

from run_cases import ROOT, read_end, sha256

MODES = ["live", "saved"]
KEYS = ["quality_steps", "quality_hash", "quality_code", "steps", "run_hash", "last_code"]


def run(a, c, mode):
    inp = os.path.join("corpus", c["inp"])
    out = os.path.join(a.out, f"{c['name']}.{mode}.eor")
    cmd = [a.oracle, "--inp", inp, "--out", out, "--case", c["name"], "--input-sha256", sha256(inp), "--quality", mode]
    for s in c["set"]:
        cmd += ["--set", s]
    if c.get("type"):
        cmd += ["--quality-type", c["type"]]
    t0 = time.perf_counter()
    p = subprocess.run(cmd, capture_output=True, text=True)
    dt = time.perf_counter() - t0
    if p.returncode != 0:
        return None, f"oracle exit {p.returncode}: {p.stderr.strip()}"
    hdr, steps, run_hash, code = read_end(out)
    # the quality end record ('Y') stands just before the end record
    with open(out, "rb") as f:
        f.seek(-34, os.SEEK_END)
        tag, qsteps, qhash, qcode = struct.unpack("<BIQi", f.read(17))
    if tag != ord("Y"):
        return None, "no quality end record"
    return {
        "case": c["name"], "mode": mode, "input": c["inp"], "input_sha256": hdr["input_sha256"], "set": c["set"],
        "analysis": hdr["quality"]["analysis"], "type": c.get("type", ""),
        "quality_steps": qsteps, "quality_hash": f"{qhash:016x}", "quality_code": qcode,
        "steps": steps, "run_hash": f"{run_hash:016x}", "last_code": code,
        "nodes": hdr["counts"]["nodes"], "links": hdr["counts"]["links"], "eor_sha256": sha256(out), "seconds": round(dt, 3),
        "_build": (hdr["epanet_commit"], hdr["variant"], hdr["build"]),
    }, None


def check_hydraulics(c, live, saved, hyd):
    """What is wrong with the hydraulics of a case's two runs, if anything."""
    h = lambda r: (r["steps"], r["run_hash"], r["last_code"])
    bad = []
    if c.get("hydraulics"):
        m = hyd[c["hydraulics"]]
        want = (m["steps"], m["run_hash"], m["last_warning"])
        bad += [f"{r['mode']}: hydraulics {h(r)}, {c['hydraulics']} has {want}" for r in (live, saved) if h(r) != want]
    elif c.get("live_timeline_differs"):
        if h(live) == h(saved):
            bad.append("the live run's hydraulics equal the saved run's; they are expected to differ")
    elif h(live) != h(saved):
        bad.append(f"hydraulics differ: live {h(live)}, saved {h(saved)}")
    if live["quality_hash"] == saved["quality_hash"] and not c.get("same_in_both_modes"):
        bad.append("live and saved give the same quality hash")
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--oracle", default="oracle/build/epanet-oracle")
    ap.add_argument("--tier", default="full", choices=["quick", "full"])
    ap.add_argument("--only", default="")
    ap.add_argument("--out", default="results/runs/quality")
    ap.add_argument("--manifest", default="results/manifest-quality.json")
    ap.add_argument("--compare", default="")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    a = ap.parse_args()
    os.chdir(ROOT)
    cases = json.load(open("corpus/quality_cases.json"))["cases"]
    if a.tier == "quick":
        cases = [c for c in cases if c["tier"] == "quick"]
    if a.only:
        cases = [c for c in cases if c["name"] in a.only.split(",")]
    hyd = {r["case"]: r for r in json.load(open("results/manifest.json"))["cases"]}
    os.makedirs(a.out, exist_ok=True)

    bad, results = 0, []
    with ThreadPoolExecutor(a.jobs) as pool:
        futures = [(c, [pool.submit(run, a, c, m) for m in MODES]) for c in cases]
        for c, fs in futures:
            pair = [f.result() for f in fs]
            wrong = [f"{m}: {e}" for m, (_, e) in zip(MODES, pair) if e]
            if not wrong:
                wrong = check_hydraulics(c, pair[0][0], pair[1][0], hyd)
            results += [r for r, _ in pair if r]
            for w in wrong:
                print(f"BAD {c['name']}: {w}")
            bad += bool(wrong)
            for r, _ in pair:
                if r:
                    print(f"{'BAD' if wrong else 'ok '} {c['name']:<28} {r['mode']:<5} {r['analysis']:<5} steps={r['quality_steps']:<6}"
                          f" quality={r['quality_hash']} hydraulics={r['run_hash']} {r['seconds']:7.2f}s")
    commit, variant, build = results[0].pop("_build") if results else (None, None, None)
    for r in results[1:]:
        r.pop("_build")
    man = {"format": "epanet-oracle-quality-manifest", "version": 1, "epanet_commit": commit, "variant": variant, "build": build,
           "oracle": a.oracle, "cases": results}
    os.makedirs(os.path.dirname(a.manifest) or ".", exist_ok=True)
    with open(a.manifest, "w") as f:
        json.dump(man, f, indent=1)

    if a.compare:
        ref = {(r["case"], r["mode"]): r for r in json.load(open(a.compare))["cases"]}
        diff = 0
        for r in results:
            o = ref.get((r["case"], r["mode"]))
            if o is None or any(o[k] != r[k] for k in KEYS):
                diff += 1
                print(f"DIFFERS {r['case']} {r['mode']}: " + ("not in the manifest" if o is None else
                      ", ".join(f"{k} {o[k]} vs {r[k]}" for k in KEYS if o[k] != r[k])))
        # a run that failed counts as not identical
        total = len(MODES) * len(cases)
        print(f"compare: {len(results) - diff}/{total} identical to {a.compare}")
        bad += bool(diff)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
