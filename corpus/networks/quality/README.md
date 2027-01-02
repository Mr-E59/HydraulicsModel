# Water-quality networks

Small networks for the quality cases of phase 2a (`corpus/quality_cases.json`, run by `tools/run_quality_cases.py`). Written for this project, public domain. All are generated: `python3 make_quality.py`, run in this directory.

**The network.** 32 of the 35 files are variants of one network, `plant()` in `make_quality.py`: two reservoirs (one with a head pattern), a pump, two valves and four tanks, one per mixing model. The tanks fill at night and drain by day, so their pipes reverse. It also has a node with external inflow, a dead end without demand, a pipe with laminar flow, a closed pipe, and a junction behind a valve that never has flow. 48 h, 1-h hydraulic and 5-min quality steps unless stated.

| file | what it adds |
|---|---|
| `react_b1_w1`, `react_b0_w0`, `react_b2_w1_nodiff`, `react_b0_w0_nodiff` | bulk orders 1, 0, 2, 0 with wall orders 1, 0, 1, 0; the last two with zero diffusivity; decay and growth, also per pipe and per tank |
| `react_bfrac` | bulk order 1.5, tank order 0.5, down to zero concentration |
| `react_bneg` | negative order (Michaelis-Menten) with pipes that start exactly at, and just above, the limiting concentration |
| `react_limit_growth`, `react_limit_decay` | a limiting concentration with growth (order 1) and decay (orders 2 and 1.5), from both sides |
| `react_rough` | wall coefficients from the roughness correlation; viscosity 40, so much of the flow is laminar |
| `react_wall_only`, `react_tank_only` | only one kind of reaction; a two-compartment tank without a fraction |
| `age`, `trace_reservoir`, `trace_tank`, `trace_junction` | the other analyses, a trace from each node type |
| `sources`, `sources_patterns` | all 4 source types at junctions, without and with patterns (and a pattern start) |
| `sources_tanks`, `sources_tanks_patterns`, `sources_reservoirs` | all 4 source types at tanks, without and with patterns; each type at a reservoir; a concentration source at a node without inflow |
| `overflow_chem`, `overflow_age` | tanks that overflow, each mixing model |
| `tanks_empty`, `tanks_empty_age` | tanks that run empty, 168 h |
| `cycle_chem`, `cycle_age` | another network: a booster pump drives water in a circle, so the nodes cannot be sorted |
| `cycle_all` | a third network: every node is in the circle |
| `si_chem`, `si_wall0`, `si_age`, `si_trace` | the same network in L/s and metres |
| `times` | 7-min quality step, report start 5:00, report step 0:50. Live quality changes the hydraulic steps here (docs/EPANET_ISSUES.md). |
| `tolerance0` | quality tolerance 0: no segments are merged; 24 h |
| `rules` | rules close and open a pipe and the pump during a hydraulic step, where live and saved quality differ by far more than rounding |
| `snapshot` | duration 0: the initial state only |

## What the cases reach

`tools/quality_reach.py` (2 Jan 2027, quick tier). It changes EPANET's `quality.c`, `qualroute.c` and `qualreact.c` one line at a time and counts the cases whose quality hash changes.

| feature (one mutation each) | file | cases that see it |
|---|---|---|
| chemical: initial pipe quality | `qualroute.c` | 31 of 41: `q_net1`, `q_net2`, `q_net1_age`, … |
| age: pipes | `qualreact.c` | 7 of 41: `q_net1_age`, `q_coverage_dw_age`, `q_age`, … |
| age: tanks | `qualreact.c` | 6 of 41: `q_net1_age`, `q_coverage_dw_age`, `q_age`, … |
| trace: from a reservoir | `qualroute.c` | 3 of 41: `q_net3`, `q_trace_reservoir`, `q_si_trace` |
| trace: from a junction or tank | `qualroute.c` | 2 of 41: `q_trace_tank`, `q_trace_junction` |
| source CONCEN at a junction | `quality.c` | 5 of 41: `q_net2`, `q_sources`, `q_sources_patterns`, … |
| source CONCEN at a junction without inflow | `quality.c` | 1 of 41: `q_sources_reservoirs` |
| source MASS | `quality.c` | 7 of 41: `q_coverage`, `q_sources`, `q_sources_patterns`, … |
| source SETPOINT | `quality.c` | 8 of 41: `q_coverage`, `q_sources`, `q_sources_patterns`, … |
| source FLOWPACED | `quality.c` | 8 of 41: `q_coverage`, `q_sources`, `q_sources_patterns`, … |
| source CONCEN with a pattern | `quality.c` | 3 of 41: `q_net2`, `q_sources_patterns`, `q_sources_tanks_patterns` |
| source MASS with a pattern | `quality.c` | 3 of 41: `q_coverage`, `q_sources_patterns`, `q_sources_tanks_patterns` |
| source SETPOINT with a pattern | `quality.c` | 2 of 41: `q_sources_patterns`, `q_sources_tanks_patterns` |
| source FLOWPACED with a pattern | `quality.c` | 3 of 41: `q_coverage`, `q_sources_patterns`, `q_sources_tanks_patterns` |
| source pattern start | `quality.c` | 1 of 41: `q_sources_patterns` |
| source at a tank | `qualroute.c` | 3 of 41: `q_sources_tanks`, `q_sources_tanks_patterns`, `q_sources_reservoirs` |
| source at a reservoir | `qualroute.c` | 4 of 41: `q_coverage`, `q_sources_tanks`, `q_sources_tanks_patterns`, … |
| source at a node with stagnant outflow | `quality.c` | 6 of 41: `q_sources`, `q_sources_patterns`, `q_sources_tanks`, … |
| mixing MIXED | `qualreact.c` | 37 of 41: `q_net1`, `q_net2`, `q_net3`, … |
| mixing 2COMP: filling the stagnant zone | `qualreact.c` | 31 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| mixing 2COMP: drawing from the stagnant zone | `qualreact.c` | 30 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| mixing 2COMP: starting below the mixing zone's volume | `qualroute.c` | 30 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| mixing FIFO: new segment | `qualreact.c` | 31 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| mixing FIFO: outflow quality | `qualreact.c` | 31 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| mixing LIFO: new segment | `qualreact.c` | 31 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| mixing LIFO: outflow quality | `qualreact.c` | 31 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| overflow MIXED | `qualreact.c` | 31 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| overflow 2COMP | `qualreact.c` | 29 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| overflow FIFO | `qualreact.c` | 2 of 41: `q_overflow_chem`, `q_overflow_age` |
| overflow LIFO | `qualreact.c` | 2 of 41: `q_overflow_chem`, `q_overflow_age` |
| tank run empty: MIXED volume below zero | `qualreact.c` | 1 of 41: `q_tanks_empty` |
| tank run empty: 2COMP volume below zero | `qualreact.c` | 1 of 41: `q_tanks_empty` |
| bulk order 0 | `qualreact.c` | 2 of 41: `q_react_b0_w0`, `q_react_b0_w0_nodiff` |
| bulk order 1 | `qualreact.c` | 16 of 41: `q_net1`, `q_coverage`, `q_react_b1_w1`, … |
| bulk order 2 | `qualreact.c` | 3 of 41: `q_react_b2_w1_nodiff`, `q_react_limit_decay`, `q_si_wall0` |
| bulk order fractional | `qualreact.c` | 2 of 41: `q_react_bfrac`, `q_react_limit_decay` |
| bulk order below 1 at zero concentration | `qualreact.c` | 1 of 41: `q_react_bfrac` |
| bulk order negative | `qualreact.c` | 1 of 41: `q_react_bneg` |
| bulk order negative at the limiting concentration | `qualreact.c` | 1 of 41: `q_react_bneg` |
| limiting concentration, orders >= 1 | `qualreact.c` | 2 of 41: `q_react_limit_growth`, `q_react_limit_decay` |
| limiting concentration, growth stops at it | `qualreact.c` | 1 of 41: `q_react_limit_growth` |
| bulk units factor (order not 1), pipes | `qualreact.c` | 7 of 41: `q_react_b0_w0`, `q_react_b2_w1_nodiff`, `q_react_b0_w0_nodiff`, … |
| bulk units factor (order not 1), tanks | `qualreact.c` | 7 of 41: `q_react_b0_w0`, `q_react_b2_w1_nodiff`, `q_react_b0_w0_nodiff`, … |
| wall order 0 | `qualreact.c` | 4 of 41: `q_react_b0_w0`, `q_react_b0_w0_nodiff`, `q_react_limit_decay`, … |
| wall order 0, limited by mass transfer | `qualreact.c` | 4 of 41: `q_react_b0_w0`, `q_react_b0_w0_nodiff`, `q_react_limit_decay`, … |
| wall order 0, zero diffusivity | `qualreact.c` | 1 of 41: `q_react_b0_w0_nodiff` |
| wall order 1 | `qualreact.c` | 9 of 41: `q_net1`, `q_coverage`, `q_react_b1_w1`, … |
| wall order 1, zero diffusivity | `qualreact.c` | 1 of 41: `q_react_b2_w1_nodiff` |
| nonzero diffusivity (Schmidt number) | `quality.c` | 11 of 41: `q_net1`, `q_coverage`, `q_react_b1_w1`, … |
| turbulent flow | `qualreact.c` | 9 of 41: `q_net1`, `q_coverage`, `q_react_b1_w1`, … |
| laminar flow | `qualreact.c` | 11 of 41: `q_net1`, `q_coverage`, `q_react_b1_w1`, … |
| stagnant flow (Re < 1) | `qualreact.c` | 11 of 41: `q_net1`, `q_coverage`, `q_react_b1_w1`, … |
| flow reversal: segments turned round | `quality.c` | 37 of 41: `q_net1`, `q_net2`, `q_net3`, … |
| stagnant pipes: negligible flow is no flow | `quality.c` | 36 of 41: `q_net1`, `q_net2`, `q_net3`, … |
| stagnant pipes: node quality without inflow | `qualroute.c` | 29 of 41: `q_net1`, `q_net1_age`, `q_coverage`, … |
| node sorting: order | `qualroute.c` | 39 of 41: `q_net1`, `q_net2`, `q_net3`, … |
| node sorting: again when directions change | `quality.c` | 37 of 41: `q_net1`, `q_net2`, `q_net3`, … |
| flow cycle: next node from a sorted neighbour | `qualroute.c` | 4 of 41: `q_coverage`, `q_coverage_dw_age`, `q_cycle_chem`, … |
| flow cycle: first node when none is sorted | `qualroute.c` | 1 of 41: `q_cycle_all` |
| closed links have no flow (transport) | `qualroute.c` | 36 of 41: `q_net1`, `q_net3`, `q_net1_age`, … |
| inflow by negative demand | `qualroute.c` | 28 of 41: `q_net2`, `q_react_b1_w1`, `q_react_b0_w0`, … |
| segments merge within the tolerance | `qualroute.c` | 39 of 41: `q_net1`, `q_net2`, `q_net3`, … |
| FIFO segments merge within the tolerance | `qualreact.c` | 30 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| LIFO segments merge within the tolerance | `qualreact.c` | 30 of 41: `q_react_b1_w1`, `q_react_b0_w0`, `q_react_b2_w1_nodiff`, … |
| links without volume: average of the end nodes | `quality.c` | 40 of 41: `q_net1`, `q_net3`, `q_net1_age`, … |
| totals: nothing counted before the report start | `qualreact.c` | 1 of 41: `q_times` |
| Wsource: nothing counted before the report start | `quality.c` | 1 of 41: `q_times` |
| quality step not dividing the hydraulic step | `quality.c` | 35 of 41: `q_net1`, `q_net3`, `q_net1_age`, … |
| SI units: wall order 1 | `qualreact.c` | 1 of 41: `q_si_chem` |
| SI units: wall order 0 | `qualreact.c` | 1 of 41: `q_si_wall0` |

**Coverage (gcov).** Every line of `qualreact.c` and of `quality.c` runs, apart from `stepqual()` (`EN_stepQ`, not ported). In `qualroute.c` 241 of 246 lines run.

**Not reached,** with the reason:
- *Out of memory*, and the checks for failed allocations: `addseg`, `sortnodes`, `openqual` and the `OutOfMemory` tests.
- *Error returns:* an unreadable hydraulics file (307), a network without tanks or too few nodes (223, 224; `EN_openH` fails first), a failed output file.
- *Error 120* and `selectnonstacknode` returning 0. As far as the code shows these cannot happen: if no sorted node has an unsorted neighbour, either nothing is sorted yet, and then some node has an inflow, or everything is.
- *No quality analysis* (`Qualflag == NONE`) inside the quality functions. `--quality` requires one; EPANET takes that path in `EN_saveH`, which M10 covers.
- *Guards for states that other code rules out:* tanks without segments, a pipe diameter of 0, an unknown node, source or mixing type, a negative water age, `mixzone->v` above the zone's volume.
- *`runqual` called between hydraulic times:* only `EN_stepQ` does that.

Not covered as a combination: a chemical analysis on the large networks. KY12, L-TOWN and BWSN2 define no concentrations or sources, so they run age and traces only.
