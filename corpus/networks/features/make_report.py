#!/usr/bin/env python3
"""Generate report_<VARIANT>.inp: one network whose [REPORT] and [TIMES]
sections use non-default options, for EPANET's .rpt and .out (M10).

The network (written for this project) has a pumped supply, a tank, a PRV,
an FCV, a check valve and two loops. Timer controls close pipes P7 and P8
at 6:00, cutting junctions J7, J10 and J8 (all with demand) off from
every source until P7 reopens at 12:00. While they are cut off EPANET
reports them as disconnected and names the closed link its depth-first
search from J8 (the last of them) reaches first: J8 joins two branches,
one ending at P7 and one at P8, so the order of the adjacency lists
decides which link is named, and the case checks that order. The stranded junctions get heads of about -1e7,
printed in exponent form in the node tables.

Variants (one case each):
  base      Page 30 (page breaks), Status Yes, Energy Yes, node list, all
            links, field precision, BELOW/ABOVE limits, Report Start and
            Report Timestep, Statistic none
  average   Statistic AVERAGE   (time statistic in the .out and the tables)
  minimum   Statistic MINIMUM, Status Full (trial log, status changes)
  maximum   Statistic MAXIMUM, Messages No (no warnings)
  range     Statistic RANGE, Summary No, Page 0

Run from this directory:  python3 make_report.py
"""

BASE = """\
[TITLE]
Report options feature network ({variant}): page breaks, node and link
selections, field precision and limits, energy, time statistics
(written for this project, M10)

[JUNCTIONS]
;ID  Elev  Demand  Pattern
 J1   60    0
 J2   55    150     D1
 J3   50    200     D1
 J4   45    100     D1
 J5   40    120     D1
 J6   45    80      D1
 J7   40    60      D1
 J10  38    30      D1
 J8   35    50      D1
 J9   50    -40

[RESERVOIRS]
;ID  Head
 R1   120

[TANKS]
;ID  Elev  InitLvl  MinLvl  MaxLvl  Diam  MinVol
 T1   150   10       2       25      40    0

[PIPES]
;ID  N1  N2  Length  Diam  Rough  MLoss  Status
 P1   J1  J2  1200    12    100    0      Open
 P2   J2  J3  1000    10    100    0      Open
 P3   J3  J4  1000    8     100    0      Open
 P4   J4  J5  800     8     100    0      Open
 P5   J2  J6  1500    8     100    0      Open
 P6   J6  J5  1000    6     100    0      Open
 P7   J6  J7  700     6     100    0      Open
 P8   J5  J10 900     6     100    0      Open
 P9   J7  J8  600     6     100    0      Open
 P13  J10 J8  400     6     100    0      Open
 P10  T1  J2  2000    10    100    0      Open
 P11  J9  J3  500     6     100    0      CV
 P12  J4b J4c 50      8     100    0      Open

[PUMPS]
;ID  N1  N2  Parameters
 PU1  R1  J1  HEAD C1

[VALVES]
;ID  N1  N2  Diam  Type  Setting  MinorLoss
 V1   J3  J4b 8     PRV   40       0
 V2   J4c J5  6     FCV   150      0

[CURVES]
 C1   500   140

[PATTERNS]
 D1   0.8  1.0  1.3  1.1  0.9  0.7

[CONTROLS]
 LINK P7 CLOSED AT TIME 6
 LINK P8 CLOSED AT TIME 6
 LINK P7 OPEN AT TIME 12

[ENERGY]
 Global Price 0.12
 Global Efficiency 70
 Demand Charge 8

[TIMES]
 Duration            18:00
 Hydraulic Timestep  1:00
 Pattern Timestep    3:00
 Report Timestep     2:00
 Report Start        1:00
 Start ClockTime     6 AM
{statistic}
[REPORT]
{report}
[OPTIONS]
 Units     GPM
 Headloss  H-W

[END]
"""

COMMON = """\
 Nodes      J2 J5 J7 J10 J8 T1
 Links      All
 Elevation  Yes
 Demand     Precision 3
 Pressure   Below 70
 Pressure   Precision 1
 Quality    No
 Length     Yes
 Diameter   Precision 1
 Velocity   Precision 4
 Velocity   Above 0.05
 Headloss   No
 Setting    Yes
 F-Factor   Yes
"""

VARIANTS = {
    "base": ("", " Page       30\n Status     Yes\n Summary    Yes\n Energy     Yes\n" + COMMON),
    "average": (" Statistic  AVERAGE\n", " Page       40\n Status     Yes\n Energy     Yes\n" + COMMON),
    "minimum": (" Statistic  MINIMUM\n", " Page       55\n Status     Full\n Energy     Yes\n" + COMMON),
    "maximum": (" Statistic  MAXIMUM\n", " Page       30\n Status     Yes\n Messages   No\n" + COMMON),
    "range": (" Statistic  RANGE\n", " Page       0\n Status     Yes\n Summary    No\n Energy     Yes\n" + COMMON),
}

for name, (stat, report) in VARIANTS.items():
    # the PRV and the FCV, with a short pipe between them
    text = BASE.format(variant=name, statistic=stat, report=report)
    text = text.replace(" J9   50    -40\n", " J9   50    -40\n J4b  45    0\n J4c  45    0\n")
    with open(f"report_{name}.inp", "w") as f:
        f.write(text)
