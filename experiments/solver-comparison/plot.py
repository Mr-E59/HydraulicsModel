"""Redraw the three figures. Needs matplotlib. Run: python3 plot.py"""
import re
from pathlib import Path
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt

HERE = Path(__file__).resolve().parent
OUT = HERE / "figures"
BLUE, ORANGE, GREY = "#0B6FA4", "#C2570C", "#6B6B6B"
plt.rcParams.update({"font.size": 8, "axes.titlesize": 9, "axes.labelsize": 9, "xtick.labelsize": 7, "ytick.labelsize": 7,
                     "legend.fontsize": 8, "legend.frameon": False, "axes.titlelocation": "left",
                     "axes.spines.top": False, "axes.spines.right": False})
NETS = ["BWSN2", "KY12", "L-TOWN", "GRID57460"]

# 1. Speed of the solve against today's GGA; ms per solve (steady, changing)
TODAY = [(1.3203, 2.5468), (.1906, .3072), (.0589, .0997), (36.7, 32.32)]
OPTS = [("GGA: reuse head losses (A1)", [(.9586, 2.1635), (.1370, .2502), (.0417, .0796), (35.9, 32.06)]),
        ("GGA: + vector pow,\nprecomputed factor (A1–A3)", [(.4757, 1.0480), (.0769, .1460), (.0245, .0466), "not run"]),
        ("GGA: + looped core only (A1–A4)", [(.4110, .8826), (.0428, .0968), (.0250, .0416), "not run"]),
        ("Loop flows, not GGA (B)", [(.4890, 1.4621), (.0334, .0893), (.0234, .0579), (34.7, 34.66)]),
        ("GGA: keep old factor + CG (C)", ["failed", (.1873, .7216), (.0476, .2011), (10.0, 8.84)])]
SIZE = ["12,523", "2,347", "782", "28,899"]
fig, axs = plt.subplots(1, 4, figsize=(7.2, 3), sharex=True, sharey=True)
for j, ax in enumerate(axs):
    ax.axvline(1, color="#8A8A8A", lw=.8, ls="--", zorder=0)
    for i, (_, vals) in enumerate(OPTS):
        v = vals[j]
        if isinstance(v, str):
            ax.text(1.15, i, v, va="center", color=GREY, fontsize=7)
            continue
        a, b = TODAY[j][0] / v[0], TODAY[j][1] / v[1]
        ax.plot([a, b], [i, i], color="#C9C9C9", lw=1, zorder=1)
        ax.plot(a, i, "o", color=BLUE, ms=6, zorder=3, label="Steady demands")
        ax.plot(b, i, "D", mfc="white", mec=ORANGE, mew=1.3, ms=5, zorder=4, label="Demands change every second")
    ax.set_xscale("log")
    ax.set_xlim(.33, 7.5)
    ax.set_xticks([.5, 1, 2, 5], ["0.5×", "1×", "2×", "5×"])
    ax.minorticks_off()
    ax.set_title(f"{NETS[j]}\n{SIZE[j]} junctions")
    ax.set_yticks(range(5), [o[0] for o in OPTS])
    ax.set_ylim(4.5, -.5)
fig.subplots_adjust(left=.28, right=.99, top=.72, bottom=.17, wspace=.1)
fig.supxlabel("Speed of the hydraulic solve relative to today's GGA (1× = today, right = faster)", fontsize=9, x=.63, y=.02)
h, l = axs[0].get_legend_handles_labels()
fig.legend(h[:2], l[:2], loc="upper left", bbox_to_anchor=(.27, .93), ncol=2, borderaxespad=0)
fig.suptitle("Improved GGA is fastest or close to it on the real networks; the grid needs its own method", x=.01, y=.995, ha="left", fontsize=9)
fig.savefig(OUT / "solver_speedup.png", dpi=300)

# 2. Where the time of one step goes today (%)
ROWS = [f"{n} {d}  ({ms} ms)" for (n, d), ms in zip([(n, d) for n in NETS for d in ("steady", "changing")],
        ["1.66", "3.20", "0.23", "0.81", "0.09", "0.13", "37.3", "36.8"])]
PARTS = [("Head-loss formulas", [39, 34, 43, 36, 41, 40, 6, 6], BLUE, ""), ("Cholesky factorisation", [22, 28, 14, 19, 14, 17, 84, 85], ORANGE, ""),
         ("Triangular solves", [8, 11, 12, 16, 9, 10, 5, 5], "#F0B27A", "///"), ("Matrix assembly", [9, 11, 9, 14, 8, 10, 2, 2], "#7A7A7A", ""),
         ("Everything else", [21, 15, 22, 14, 28, 23, 3, 3], "#D9D9D9", "")]
Y = [0, 1, 2.4, 3.4, 4.8, 5.8, 7.2, 8.2]
tot = [sum(p[1][k] for p in PARTS) for k in range(8)]  # rounded shares: 99 to 101
left = [0.0] * 8
fig, ax = plt.subplots(figsize=(7.2, 3.3))
for i, (name, v, c, hatch) in enumerate(PARTS):
    w = [100 * a / t for a, t in zip(v, tot)]
    ax.barh(Y, w, left=left, color=c, hatch=hatch, edgecolor="white", lw=.6, label=name)
    if i < 2:
        for y, a, ww, x in zip(Y, v, w, left):
            if a > 9:
                ax.text(x + ww / 2, y, f"{a}%", ha="center", va="center", color="white", fontsize=7)
    left = [a + b for a, b in zip(left, w)]
ax.set_yticks(Y, ROWS)
ax.invert_yaxis()
ax.set_xlim(0, 100.5)
ax.set_xlabel("Share of the time for one 1-s step (%)")
fig.subplots_adjust(left=.27, right=.985, top=.84, bottom=.14)
fig.text(.01, .955, "Head-loss formulas are the largest part on real networks; Cholesky dominates on the grid", fontsize=9)
fig.legend(*ax.get_legend_handles_labels(), ncol=5, loc="upper left", bbox_to_anchor=(.005, .94), columnspacing=.9, handlelength=1.1, handletextpad=.5, borderaxespad=.2)
fig.savefig(OUT / "time_per_step.png", dpi=300)

# 3. Step size
R = {}
for n, hs, wall, tank in re.findall(r"^(\S+)\.inp 24 h hstep +(\d+):.*?wall ([\d.]+) s.*?tank max ([\d.]+) ft", (HERE / "results/step-size.txt").read_text(), re.M):
    R.setdefault(n, []).append((int(hs), float(wall), float(tank)))
fig, (a, b) = plt.subplots(1, 2, figsize=(7.2, 3))
for n, c, m in (("BWSN2", BLUE, "o"), ("KY12", ORANGE, "s"), ("L-TOWN", GREY, "^")):
    a.plot([r[0] for r in R[n]], [r[1] for r in R[n]], color=c, marker=m, ms=5, label=n)
    b.plot([r[0] for r in R[n]][1:], [r[2] for r in R[n]][1:], color=c, marker=m, ms=5)
T, N = [1, 10, 60, 300, 900, 3600], ["1 s", "10 s", "1 min", "5 min", "15 min", "1 h"]
for ax, k in ((a, 0), (b, 1)):
    ax.set_xscale("log")
    ax.set_xticks(T[k:], N[k:])
    ax.minorticks_off()
    ax.set_xlabel("Hydraulic step")
a.set_yscale("log")
a.set_yticks([.1, 1, 10, 100], ["0.1", "1", "10", "100"])
a.minorticks_off()
a.set_ylim(.02, 300)
a.set_ylabel("Time to run one day (s)")
a.set_title("Longer steps cut the run time")
a.legend(loc="upper right")
b.set_ylim(-.12, 2.45)
b.set_ylabel("Largest tank-level difference\nfrom the 1-s run (ft)")
b.set_title("KY12's tanks react to the step")
b.text(9.2, 1, "BWSN2 and L-TOWN:\nat most 0.0002 ft\n(both on the zero line)", color="#4A4A4A")
b.annotate("KY12", (900, .71), xytext=(-6, 6), textcoords="offset points", ha="right", color="#A34709")
fig.subplots_adjust(left=.08, right=.99, top=.9, bottom=.17, wspace=.32)
fig.savefig(OUT / "step_size.png", dpi=300)
