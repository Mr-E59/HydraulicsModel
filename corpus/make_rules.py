# Adds N rules to an EPANET .inp (tank-level pump rules + rarely-firing pressure/clocktime rules).
# usage: python3 make_rules.py in.inp out.inp N
import re, random, sys
random.seed(1)
src = open(sys.argv[1]).read(); nrules = int(sys.argv[3])
def section(name):
    m = re.search(r'^\[' + name + r'\][^\n]*\n(.*?)(?=^\[)', src, re.S | re.M | re.I)
    return [l.split() for l in m.group(1).splitlines() if l.strip() and not l.strip().startswith(';')] if m else []
J = [r[0] for r in section('JUNCTIONS')]; P = [r[0] for r in section('PIPES')]
T = [r[0] for r in section('TANKS')]; PU = [r[0] for r in section('PUMPS')]
rules, k = [], 1
for i, p in enumerate(PU):
    t = T[i % len(T)]
    rules.append(f"RULE R{k}\nIF TANK {t} LEVEL BELOW 3\nTHEN PUMP {p} STATUS IS OPEN\nPRIORITY 2\n"); k += 1
    rules.append(f"RULE R{k}\nIF TANK {t} LEVEL ABOVE 15\nTHEN PUMP {p} STATUS IS CLOSED\nPRIORITY 2\n"); k += 1
while k <= nrules:
    j1, j2 = random.sample(J, 2); p = random.choice(P)
    rules.append(f"RULE R{k}\nIF JUNCTION {j1} PRESSURE BELOW -500\nAND SYSTEM CLOCKTIME >= 2 AM\nOR JUNCTION {j2} HEAD BELOW -500\nTHEN PIPE {p} STATUS IS CLOSED\nPRIORITY 1\n"); k += 1
open(sys.argv[2], 'w').write(re.sub(r'^\[END\]', "[RULES]\n" + "\n".join(rules) + "\n[END]", src, flags=re.M | re.I))
