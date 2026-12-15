#!/usr/bin/env python3
"""Run the reference cases with an oracle build and write a manifest.

    tools/run_cases.py [--oracle oracle/build/epanet-oracle] [--tier quick|full]
                       [--only NAME,...] [--out results/runs/reference]
                       [--manifest results/manifest.json] [--compare OTHER_MANIFEST]
                       [--epanet-files]

A case with "commands" (M11) applies that command log through the EPANET
toolkit (epanet-oracle --commands); the manifest records each command's code.

With --epanet-files, each case also writes EPANET's own report and binary
output (<out>/<case>.rpt, <out>/<case>.out; M10). The run hashes must not
change.

Run from the repository root. Input paths are written into each .eor header
relative to the repo root, so dumps are byte-identical across checkouts.
"""
import argparse, hashlib, json, os, struct, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def read_end(path):
    """Header JSON and the trailing 'E' record (tag u8, nsteps u32, runhash u64, code i32)."""
    with open(path, "rb") as f:
        magic = f.read(8)
        if magic != b"EPORACL1":
            raise ValueError(f"{path}: bad magic")
        (hl,) = struct.unpack("<I", f.read(4))
        hdr = json.loads(f.read(hl))
        f.seek(-17, os.SEEK_END)
        tag, nsteps, runhash, code = struct.unpack("<BIQi", f.read(17))
    if tag != ord("E"):
        raise ValueError(f"{path}: missing end record")
    return hdr, nsteps, runhash, code


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--oracle", default="oracle/build/epanet-oracle")
    ap.add_argument("--tier", default="full", choices=["quick", "full"])
    ap.add_argument("--only", default="")
    ap.add_argument("--out", default="results/runs/reference")
    ap.add_argument("--manifest", default="results/manifest.json")
    ap.add_argument("--compare", default="", help="manifest to compare run hashes against")
    ap.add_argument("--epanet-files", action="store_true", help="also write EPANET's .rpt and .out per case")
    a = ap.parse_args()
    os.chdir(ROOT)

    cases = json.load(open("corpus/cases.json"))["cases"]
    if a.tier == "quick":
        cases = [c for c in cases if c["tier"] == "quick"]
    if a.only:
        keep = set(a.only.split(","))
        cases = [c for c in cases if c["name"] in keep]
    os.makedirs(a.out, exist_ok=True)

    results, bad = [], 0
    for c in cases:
        inp = os.path.join("corpus", c["inp"])
        if not os.path.exists(inp):
            print(f"skip {c['name']}: {inp} missing (run corpus/fetch_corpus.sh)")
            continue
        insha = sha256(inp)
        out = os.path.join(a.out, c["name"] + ".eor")
        cmd = [a.oracle, "--inp", inp, "--out", out, "--case", c["name"], "--input-sha256", insha]
        for s in c["set"]:
            cmd += ["--set", s]
        if a.epanet_files:
            cmd += ["--epanet-files", os.path.join(a.out, c["name"])]
        codes_path = None
        if c.get("commands"):
            # M11: a command log applied through EN_set* between EN_nextH and EN_runH
            codes_path = os.path.join(a.out, c["name"] + ".codes")
            cmd += ["--commands", os.path.join("corpus", c["commands"]), "--command-codes", codes_path]
        t0 = time.perf_counter()
        p = subprocess.run(cmd, capture_output=True, text=True)
        dt = time.perf_counter() - t0
        if p.returncode != 0:
            print(f"FAIL {c['name']}: oracle exit {p.returncode}\n{p.stderr}")
            bad += 1
            continue
        hdr, nsteps, runhash, code = read_end(out)
        err = hdr["open_error"] if hdr["open_error"] > 100 else hdr["openh_error"] or (code if code > 100 else 0)
        ok = bool(err) == bool(c.get("expect_error", False))
        if not ok:
            bad += 1
        r = {
            "case": c["name"], "input": c["inp"], "input_sha256": insha, "set": c["set"],
            "steps": nsteps, "run_hash": f"{runhash:016x}", "last_warning": code,
            "open_error": hdr["open_error"], "openh_error": hdr["openh_error"],
            "error": err, "expected_error": c.get("expect_error", False),
            "nodes": hdr["counts"]["nodes"], "links": hdr["counts"]["links"],
            "eor_sha256": sha256(out), "seconds": round(dt, 3),
        }
        if codes_path:
            r["commands"] = c["commands"]
            r["commands_sha256"] = sha256(os.path.join("corpus", c["commands"]))
            r["command_codes"] = [int(x) for x in open(codes_path).read().split()]
        results.append(r)
        flag = "ok " if ok else "BAD"
        print(f"{flag} {c['name']:<20} steps={nsteps:<7} hash={r['run_hash']} code={code:<4} err={err:<4} {dt:7.2f}s")

    by = {r["case"]: r for r in results}
    for c in cases:
        o = c.get("same_as")
        if o and c["name"] in by and o in by:
            if by[c["name"]]["run_hash"] != by[o]["run_hash"]:
                print(f"BAD {c['name']}: run hash differs from {o}, which it must equal")
                bad += 1
            else:
                print(f"ok  {c['name']} == {o}")
    hdr0 = read_end(os.path.join(a.out, results[0]["case"] + ".eor"))[0] if results else {}
    man = {
        "format": "epanet-oracle-manifest", "version": 1,
        "epanet_commit": hdr0.get("epanet_commit"), "variant": hdr0.get("variant"),
        "build": hdr0.get("build"), "oracle": a.oracle,
        "cpu": next((l.split(":", 1)[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "?"),
        "cases": results,
    }
    os.makedirs(os.path.dirname(a.manifest) or ".", exist_ok=True)
    json.dump(man, open(a.manifest, "w"), indent=1)

    if a.compare:
        ref = {r["case"]: r for r in json.load(open(a.compare))["cases"]}
        diff = 0
        for r in results:
            o = ref.get(r["case"])
            if o is None:
                continue
            same = (o["run_hash"], o["steps"], o["last_warning"]) == (r["run_hash"], r["steps"], r["last_warning"])
            if not same:
                diff += 1
                print(f"DIFFERS {r['case']}: {o['run_hash']} ({o['steps']} steps) vs {r['run_hash']} ({r['steps']} steps)")
        print(f"compare: {len(results) - diff}/{len(results)} identical to {a.compare}")
        if diff:
            bad += 1
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
