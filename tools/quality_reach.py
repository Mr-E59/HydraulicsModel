#!/usr/bin/env python3
"""Show that the water-quality cases reach EPANET's quality code (phase 2a).

    tools/quality_reach.py [--tier quick|full] [--table FILE.md]

Needs the oracle build (make -C oracle) and gcov. Nothing here is part of the
reference: everything is built in a temporary directory.

1. Mutations: one small change at a time in a copy of quality.c,
   qualroute.c or qualreact.c, compiled with the reference flags. A case
   "sees" the mutation if one of its two quality run hashes differs from
   results/manifest-quality.json. A mutation no case sees means that the
   feature is not tested.
2. Coverage: the lines of those files that no case executes, and the branches
   no case takes (gcov, -O0), except EN_stepQ's function, which is not ported.

Exit 0 only if every mutation is seen.
"""
import argparse, collections, glob, json, os, re, shutil, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

from run_cases import ROOT

SRC = "oracle/epanet-src/src"
FILES = ["quality.c", "qualroute.c", "qualreact.c"]
SAFE = ["-O2", "-ffp-contract=off", "-fno-fast-math", "-fexcess-precision=standard"]
INC = ["-Ioracle/epanet-src/include", f"-I{SRC}"]
Q, R, K = FILES


def only_type(t):
    return ("return (c * net->Pattern[i].F[k]);", f"return source->Type == {t} ? c : (c * net->Pattern[i].F[k]);")


# feature, file, text (must occur once; a leading "N:" takes the N-th), replacement
MUTATIONS = [
    ("chemical: initial pipe quality", R, "c = qual->NodeQual[j];", "c = qual->NodeQual[j] * 1.001;"),
    ("age: pipes", K, "1:dc = (double)dt / 3600.0;", "dc = (double)dt / 3601.0;"),
    ("age: tanks", K, "2:dc = (double)dt / 3600.0;", "dc = (double)dt / 3601.0;"),
    ("trace: from a reservoir", R, "if (net->Node[n].Type == RESERVOIR) qual->SourceQual = 100.0;",
     "if (net->Node[n].Type == RESERVOIR) qual->SourceQual = 99.0;"),
    ("trace: from a junction or tank", R, "else qual->SourceQual = MAX(100.0 - qual->NodeQual[n], 0.0);", "else qual->SourceQual = 1.0;"),
    ("source CONCEN at a junction", Q, "c = -c * hyd->NodeDemand[n] * tstep / volout;", "c = -1.001 * c * hyd->NodeDemand[n] * tstep / volout;"),
    ("source CONCEN at a junction without inflow", Q, "else c = 0.0;", "else c = c * 0.5;"),
    ("source MASS", Q, "c = c * tstep / volout;", "c = 1.001 * c * tstep / volout;"),
    ("source SETPOINT", Q, "c = MAX(c - qual->NodeQual[n], 0.0);", "c = MAX(1.001 * c - qual->NodeQual[n], 0.0);"),
    ("source FLOWPACED", Q, "case FLOWPACED:\n            break;", "case FLOWPACED:\n            c *= 1.001; break;"),
    ("source CONCEN with a pattern", Q, *only_type("CONCEN")),
    ("source MASS with a pattern", Q, *only_type("MASS")),
    ("source SETPOINT with a pattern", Q, *only_type("SETPOINT")),
    ("source FLOWPACED with a pattern", Q, *only_type("FLOWPACED")),
    ("source pattern start", Q, "(time->Qtime + time->Pstart)", "(time->Qtime)"),
    ("source at a tank", R, "return qual->NodeQual[n] + qual->SourceQual;", "return qual->NodeQual[n] + 1.001 * qual->SourceQual;"),
    ("source at a reservoir", R, "qual->NodeQual[n] = qual->SourceQual;\n", "qual->NodeQual[n] = 1.001 * qual->SourceQual;\n"),
    ("source at a node with stagnant outflow", Q, "if (volout / tstep <= Q_STAGNANT) return 0.0;", ""),
    ("mixing MIXED", K, "if (vnew > 0.0) seg->c = (seg->c * seg->v + win) / vnew;", "if (vnew > 0.0) seg->c = (seg->c * seg->v + 1.001 * win) / vnew;"),
    ("mixing 2COMP: filling the stagnant zone", K, "(mixzone->c) * vt) / (stagzone->v + vt);", "1.001 * (mixzone->c) * vt) / (stagzone->v + vt);"),
    ("mixing 2COMP: drawing from the stagnant zone", K, "(stagzone->c) * vt) / (mixzone->v + vin + vt);", "1.001 * (stagzone->c) * vt) / (mixzone->v + vin + vt);"),
    ("mixing 2COMP: starting below the mixing zone's volume", R, "v1 = MAX(0, v - net->Tank[j].V1frac * net->Tank[j].Vmax);", "v1 = fabs(v - net->Tank[j].V1frac * net->Tank[j].Vmax);"),
    ("mixing FIFO: new segment", K, "else addseg(pr, k, vin, cin);", "else addseg(pr, k, vin, 1.001 * cin);"),
    ("mixing FIFO: outflow quality", K, "if      (vsum > 0.0)                tank->C = wsum / vsum;", "if      (vsum > 0.0)                tank->C = 1.001 * wsum / vsum;"),
    ("mixing LIFO: new segment", K, "else addseg(pr, k, vnet, cin);", "else addseg(pr, k, vnet, 1.001 * cin);"),
    ("mixing LIFO: outflow quality", K, "tank->C = (wsum + win) / (vsum + vin);", "tank->C = 1.001 * (wsum + win) / (vsum + vin);"),
    ("overflow MIXED", K, "((seg->v) - tank->Vmax) * tank->C;", "1.001 * ((seg->v) - tank->Vmax) * tank->C;"),
    ("overflow 2COMP", K, "((stagzone->v) - vsz) * stagzone->c;", "1.001 * ((stagzone->v) - vsz) * stagzone->c;"),
    ("overflow FIFO", K, "qual->MassBalance.outflow += vover * tank->C;", "qual->MassBalance.outflow += 1.001 * vover * tank->C;"),
    ("overflow LIFO", K, "qual->MassBalance.outflow += wsum;", "qual->MassBalance.outflow += 1.001 * wsum;"),
    ("tank run empty: MIXED volume below zero", K, "seg->v = MAX(0.0, seg->v);", ""),
    ("tank run empty: 2COMP volume below zero", K, "mixzone->v = MAX(0.0, mixzone->v);", ""),
    ("bulk order 0", K, "if (order == 0.0) c = 1.0;", "if (order == 0.0) c = 1.001;"),
    ("bulk order 1", K, "if (order == 1.0) c = c1;", "if (order == 1.0) c = 1.001 * c1;"),
    ("bulk order 2", K, "else if (order == 2.0) c = c1 * c;", "else if (order == 2.0) c = 1.001 * c1 * c;"),
    ("bulk order fractional", K, "else c = c1 * pow(c, order - 1.0);", "else c = 1.001 * c1 * pow(c, order - 1.0);"),
    ("bulk order below 1 at zero concentration", K, "else if (c <= 0.0) c = 0.0;", "else if (c <= 0.0) c = 1.0;"),
    ("bulk order negative", K, "c = c / c1;", "c = 1.001 * c / c1;"),
    ("bulk order negative at the limiting concentration", K, "if (fabs(c1) < TINY) c1 = SGN(c1) * TINY;", "if (fabs(c1) < TINY) c1 = 1.0;"),
    ("limiting concentration, orders >= 1", K, "else c1 = MAX(0.0, SGN(kb) * (qual->Climit - c));", "else c1 = c;"),
    ("limiting concentration, growth stops at it", K, "MAX(0.0, SGN(kb) * (qual->Climit - c))", "fabs(SGN(kb) * (qual->Climit - c))"),
    ("bulk units factor (order not 1), pipes", K, "qual->BulkOrder) * qual->Bucf;", "qual->BulkOrder);"),
    ("bulk units factor (order not 1), tanks", K, "qual->TankOrder) * qual->Tucf;", "qual->TankOrder);"),
    ("wall order 0", K, "return (kw * 4.0 / d);", "return (1.001 * kw * 4.0 / d);"),
    ("wall order 0, limited by mass transfer", K, "if (fabs(kf) < fabs(kw)) kw = kf;", ""),
    ("wall order 0, zero diffusivity", K, "if (qual->WallOrder == 0.0) return BIG;", "if (qual->WallOrder == 0.0) return 1e-9;"),
    ("wall order 1", K, "else return (c * kf);", "else return (1.001 * c * kf);"),
    ("wall order 1, zero diffusivity", K, "else return (net->Link[k].Kw * (4.0 / d) / pr->Ucf[ELEV]);", "else return (1.001 * net->Link[k].Kw * (4.0 / d) / pr->Ucf[ELEV]);"),
    ("nonzero diffusivity (Schmidt number)", Q, "qual->Sc = hyd->Viscos / qual->Diffus;", "qual->Sc = 1.001 * hyd->Viscos / qual->Diffus;"),
    ("turbulent flow", K, "Sh = 0.0149 *", "Sh = 0.0150 *"),
    ("laminar flow", K, "Sh = 3.65 +", "Sh = 3.66 +"),
    ("stagnant flow (Re < 1)", K, "if (Re < 1.0) Sh = 2.0;", "if (Re < 1.0) Sh = 2.1;"),
    ("flow reversal: segments turned round", Q, "if (newdir * olddir < 0) reversesegs(pr, k);", ""),
    ("stagnant pipes: negligible flow is no flow", Q, "if (fabs(q) < Q_STAGNANT) newdir = 0;", ""),
    ("stagnant pipes: node quality without inflow", R, "if (kount > 0) c = c / (double)kount;", "if (kount > 0) c = 1.001 * c / (double)kount;"),
    ("node sorting: order", R, "stack[stacksize] = i;", "stack[stacksize] = net->Nnodes + 1 - i;"),
    ("node sorting: again when directions change", Q, "if (newdir != olddir) result = TRUE;", "if (newdir != olddir && pr->times.Qtime == 0) result = TRUE;"),
    ("flow cycle: next node from a sorted neighbour", R, "if (indegree[n] > 0) return n;", "if (0) return n;"),
    ("flow cycle: first node when none is sorted", R, "if (indegree[i] > 0) return i;", "if (indegree[i] > 0) return net->Nnodes;"),
    ("closed links have no flow (transport)", R, "((hyd->LinkStatus[k] <= CLOSED) ? 0.0 : hyd->LinkFlow[k])", "(hyd->LinkFlow[k])"),
    ("inflow by negative demand", R, "volin -= MIN(0.0, hyd->NodeDemand[n]) * tstep;", ""),
    ("segments merge within the tolerance", R, "if (fabs(seg->c - c) < qual->Ctol)", "if (0)"),
    ("FIFO segments merge within the tolerance", K, "if (fabs(seg->c - cin) < qual->Ctol) seg->v += vin;", "if (0) seg->v += vin;"),
    ("LIFO segments merge within the tolerance", K, "if (fabs(seg->c - cin) < qual->Ctol) seg->v += vnet;", "if (0) seg->v += vnet;"),
    ("links without volume: average of the end nodes", Q, "qual->NodeQual[net->Link[k].N2]) / 2.);", "qual->NodeQual[net->Link[k].N2]) / 2.001);"),
    ("totals: nothing counted before the report start", K, "1:if (pr->times.Qtime >= pr->times.Rstart)", "if (1)"),
    ("Wsource: nothing counted before the report start", Q, "if (time->Qtime >= time->Rstart)", "if (1)"),
    ("quality step not dividing the hydraulic step", Q, "dt = MIN(time->Qstep, hydstep - qtime);", "dt = time->Qstep;"),
    ("SI units: wall order 1", K, "kw = net->Link[k].Kw / pr->Ucf[ELEV]; ", "kw = net->Link[k].Kw; "),
    ("SI units: wall order 0", K, "kw = kw * SQR(pr->Ucf[ELEV]);", ""),
]


def mutate(text, old, new, what):
    m = re.match(r"(\d):", old)
    nth, old = (int(m[1]), old[2:]) if m else (0, old)
    n = text.count(old)
    if n == 0 or (n != 1 and not nth) or n < nth:
        sys.exit(f"{what}: the text occurs {n} times: {old!r}")
    at = -1
    for _ in range(nth or 1):
        at = text.index(old, at + 1)
    return text[:at] + new + text[at + len(old):]


def cc(args):
    p = subprocess.run(["gcc", *args], capture_output=True, text=True)
    if p.returncode:
        sys.exit(f"gcc {' '.join(args)}\n{p.stderr}")


def run_case(oracle, c, mode, out):
    cmd = [oracle, "--inp", "corpus/" + c["inp"], "--out", out, "--quality", mode, *[x for s in c["set"] for x in ("--set", s)]]
    if c.get("type"):
        cmd += ["--quality-type", c["type"]]
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    except subprocess.TimeoutExpired:
        return "timeout"
    m = re.search(r"quality \(\w+\): \d+ steps, run hash (\w+)", p.stdout)
    return m[1] if m else f"exit {p.returncode}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tier", default="quick", choices=["quick", "full"])
    ap.add_argument("--table", default="", help="write the mutation table as Markdown")
    a = ap.parse_args()
    if a.table:
        a.table = os.path.abspath(a.table)
    os.chdir(ROOT)
    cases = [c for c in json.load(open("corpus/quality_cases.json"))["cases"] if a.tier == "full" or c["tier"] == "quick"]
    ref = {(r["case"], r["mode"]): r["quality_hash"] for r in json.load(open("results/manifest-quality.json"))["cases"]}
    tmp = tempfile.mkdtemp(prefix="hm-quality-")
    defs = ['-DORACLE_CFLAGS="mutation"', '-DEPANET_COMMIT="mutation"']
    cc([*SAFE, *defs, *INC, "-c", "oracle/src/oracle.c", "-o", f"{tmp}/oracle.o"])

    def one(job):
        i, (what, f, old, new) = job
        d = f"{tmp}/m{i}"
        os.mkdir(d)
        open(f"{d}/{f}", "w").write(mutate(open(f"{SRC}/{f}").read(), old, new, what))
        # the mutated object takes the place of the library's own
        cc([*SAFE, "-w", *INC, "-c", f"{d}/{f}", "-o", f"{d}/mut.o"])
        cc([f"{tmp}/oracle.o", f"{d}/mut.o", "oracle/build/pristine.a", "-lm", "-o", f"{d}/oracle"])
        seen = [c["name"] for c in cases if any(run_case(f"{d}/oracle", c, m, f"{d}/x.eor") != ref[c["name"], m] for m in ("live", "saved"))]
        shutil.rmtree(d)
        return what, f, seen

    with ThreadPoolExecutor(os.cpu_count()) as pool:
        rows = list(pool.map(one, enumerate(MUTATIONS)))
    missed = [r for r in rows if not r[2]]
    table = ["| feature (one mutation each) | file | cases that see it |", "|---|---|---|"]
    for what, f, seen in rows:
        print(f"{'seen  ' if seen else 'MISSED'} {what:<56} {len(seen):>3}/{len(cases)}  {', '.join(seen[:3])}")
        names = ", ".join(f"`{s}`" for s in seen[:3]) + (", …" if len(seen) > 3 else "")
        table.append(f"| {what} | `{f}` | {len(seen)} of {len(cases)}: {names} |")
    if a.table:
        open(a.table, "w").write("\n".join(table) + "\n")
    print(f"mutations: {len(rows) - len(missed)}/{len(rows)} seen")

    # coverage
    cov = f"{tmp}/cov"
    os.mkdir(cov)
    for f in FILES:
        cc(["-O0", *SAFE[1:], *INC, "-w", "--coverage", "-c", f"{SRC}/{f}", "-o", f"{cov}/{f[:-2]}.o"])
    cc(["--coverage", f"{tmp}/oracle.o", *sorted(glob.glob(f"{cov}/*.o")), "oracle/build/pristine.a", "-lm", "-o", f"{cov}/oracle"])
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        list(pool.map(lambda x: run_case(f"{cov}/oracle", x[0], x[1], f"{cov}/{x[0]['name']}.{x[1]}.eor"),
                      [(c, m) for c in cases for m in ("live", "saved")]))
    print("\ncoverage (gcov): lines never executed and branches never taken, stepqual() left out")
    for f in FILES:
        g = subprocess.run(["gcov", "-b", "-c", "-t", f"{cov}/{f[:-2]}.o"], capture_output=True, text=True, check=True).stdout
        func, line, text, lines, hit, gaps = "", 0, "", 0, 0, collections.OrderedDict()
        for l in g.splitlines():
            if m := re.match(r"function (\w+) called", l):
                func = m[1]
            elif m := re.match(r"\s*([^:]+):\s*(\d+):(.*)", l):
                count, line, text = m[1].strip(), int(m[2]), m[3].strip()
                if count != "-" and func != "stepqual":
                    lines += 1
                    hit += not count.startswith("#")
                    if count.startswith("#"):
                        gaps[line] = ("line", text)
            elif re.match(r"branch\s+\d+ taken 0", l) and func != "stepqual":
                gaps.setdefault(line, ("branch", text))
        print(f"{f}: {hit} of {lines} lines executed")
        for n, (kind, t) in gaps.items():
            print(f"  {kind:<6} {n:>4}  {t[:100]}")
    shutil.rmtree(tmp)
    sys.exit(1 if missed else 0)


if __name__ == "__main__":
    main()
