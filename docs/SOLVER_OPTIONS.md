# Solver options for Phase 2

Input for the owner's decision in #55 (issue #57, 22 Dec 2026). It measures where hm's time goes on four networks, compares ways to solve faster, solvers other than GGA included, and says where each one wins. **Later results (24–25 Dec) replace parts of this document,** above all the loop-flow numbers and the estimated gains: see `experiments/solver-comparison/SPEED_AGAINST_ERROR.md`. **Nothing here is built.** The D0 path stays as it is; every option would be a separate mode beside it.

## Summary

1. **No single solver is best everywhere.** Real networks (BWSN2, KY12, L-TOWN) spend most of a step in head-loss formulas and other loops. The dense grid (GRID57460) spends 84% in the Cholesky factorisation. The known "65% loops, 17% Cholesky" describes EPANET C on BWSN2, not hm and not the grid.
2. **When demands hold still for minutes, the biggest gain is fewer solves, not faster ones.** One day of BWSN2 takes 147 s at 1-s steps and 2.3 s at 60-s steps, with the same tank levels. This needs no new solver.
3. **When demands change every second, a better-built GGA is the safest gain:** about 2–3× per step on the real networks, by estimate. The method and its convergence stay the same.
4. **Loop-flow solvers beat GGA only on nearly tree-shaped networks.** On KY12 the solve was 22% faster than the best GGA with steady demands, and about equal with changing ones. On BWSN2 they were slower.
5. **Big, dense meshes need their own linear solver.** Keeping an old factor made the grid's solve 3.7× faster.
6. **Sub-second steps are a question of physics, not speed (#84).** GGA has no inertia and no pressure waves. Steps below 1 s need a rigid-column or a water-hammer model.

**Recommendation:** build 2 and 3 first, 5 only if large dense meshes matter to you, and leave loop solvers and transients for later. The decisions needed are [at the end](#decisions-for-55).

## What every solver has to solve

At each step the demands and tank levels are known. Unknown are the flow in every link and the head at every junction. Two laws fix them: flows balance at every junction, and the head loss along each link matches its flow. The second law is nonlinear, so every method repeats three things until the flows stop changing:

1. evaluate the head-loss formula of each link (a `pow` per pipe);
2. build and solve a sparse linear system;
3. update the flows, then check valves, pumps and tanks.

**GGA** (EPANET's method) has one unknown per junction. **Loop methods** have one unknown per independent loop. **Transient models** add the water's inertia, or pressure waves.

## Where the time goes

Measured with timers in a scratch copy of 588946b, at 1-s steps, on one core of the cloud sandbox (Xeon 2.1 GHz, 2 cores). Two run types:
- **steady:** the network's own demand patterns, which change every 5 minutes or every hour;
- **changing:** every junction's demand multiplied by a random factor from 0.8 to 1.2, redrawn each second.

| | BWSN2 steady | BWSN2 changing | KY12 steady | KY12 changing | L-TOWN steady | L-TOWN changing | GRID steady | GRID changing |
|---|---|---|---|---|---|---|---|---|
| **ms per step** | 1.66 | 3.20 | 0.23 | 0.81 | 0.09 | 0.13 | 37.3 | 36.8 |
| Iterations per step | 1.00 | 2.59 | 1.01 | 4.95 | 1.00 | 1.87 | 1.03 | 1.03 |
| Head-loss formulas | **39%** | **34%** | **43%** | **36%** | **41%** | **40%** | 6% | 6% |
| Cholesky factorisation | 22% | 28% | 14% | 19% | 14% | 17% | **84%** | **85%** |
| Triangular solves | 8% | 11% | 12% | 16% | 9% | 10% | 5% | 5% |
| Matrix assembly | 9% | 11% | 9% | 14% | 8% | 10% | 2% | 2% |
| Flow and head update | 5% | 6% | 6% | 8% | 5% | 7% | 1% | 1% |
| Convergence and status checks | 6% | 4% | 7% | 4% | 7% | 5% | 1% | 1% |
| Demands | 6% | 3% | 4% | 1% | 12% | 8% | 0% | 0% |
| Tanks, energy, flow balance | 4% | 2% | 5% | 1% | 4% | 3% | 1% | 1% |

The untouched `hm bench` gives 1.60 (BWSN2), 0.24 (KY12), 0.094 (L-TOWN) and 37.4 ms (grid), so the timers barely disturb the figures. Runs on this shared machine vary by about 10%.

**What stands out**
- **At steady demands, half the head-loss work is repeated.** The convergence check evaluates every link at the final flows. The next step then starts by evaluating the same links at the same flows.
- **A steady 1-s step is one iteration that changes almost nothing.** Only the tank levels have moved.
- **Controls cost nothing measurable,** even BWSN2's 1,067.

### The networks' shape decides which solver suits them

| | BWSN2 | KY12 | L-TOWN | GRID57460 |
|---|---|---|---|---|
| Junctions | 12,523 | 2,347 | 782 | 28,899 |
| Links | 14,831 | 2,463 | 909 | 57,460 |
| Independent loops (with tanks and reservoirs joined) | 2,308 | 116 | 127 | 28,561 |
| Loops per junction | 0.18 | 0.05 | 0.16 | 0.99 |
| Links in no loop | 26% | 55% | 7% | 0% |
| Non-zeros in the Cholesky factor | 24,638 | 3,395 | 1,829 | 676,034 |
| Operations per factorisation | 140,000 | 16,000 | 11,000 | 64,000,000 |

## The options, measured

**Method.** Each option solved the same 200–400 consecutive steps (10 on the grid) from the same start, with the tolerance from the network's file. Valve and pump statuses were held fixed, and active PRVs and PSVs were replaced by a fixed head loss. Times cover the hydraulic solve only, not demands, status checks or accounting. Accuracy is against the same problem solved to 1e-12.

**ms per solve; lower is better:**

| option | BWSN2 steady | BWSN2 changing | KY12 steady | KY12 changing | L-TOWN steady | L-TOWN changing | GRID steady | GRID changing |
|---|---|---|---|---|---|---|---|---|
| GGA as today | 1.32 | 2.55 | 0.191 | 0.307 | 0.059 | 0.100 | 36.7 | 32.3 |
| A1. Reuse head losses | 0.96 | 2.16 | 0.137 | 0.250 | 0.042 | 0.080 | 35.9 | 32.1 |
| A1 + A2 (vector `pow`, AVX2) + A3 (precomputed factorisation) | 0.48 | 1.05 | 0.077 | 0.146 | **0.025** | 0.047 | – | – |
| A1–A4: also solve only the looped core | **0.41** | **0.88** | 0.043 | 0.097 | **0.025** | **0.042** | – | – |
| B. Loop flows, with A1–A3 | 0.49 | 1.46 | **0.033** | 0.089 | **0.023** | 0.058 | 34.7 | 34.7 |
| C. Keep an old factor, correct with CG | failed | failed | 0.187 | 0.722 | 0.048 | 0.201 | **10.0** | **8.8** |

A2 was built for Hazen-Williams only, and A3 for small factors only, so neither was run on the grid (Darcy-Weisbach). B on the grid is without A2 and A3. Differences under about 10% are noise.

### A. GGA, built better

Same equations and same iterations; only the work per iteration shrinks.

- **A1. Reuse head losses.** Keep the values from the convergence check for the next step.
  - Tried in the engine itself: **all 63 corpus cases and 291 resumed runs stay bit-identical**, and steps get about 15% faster even with a crude version.
  - It must be dropped whenever a flow, status, setting or resistance changes, or a command is applied. My first version missed commands, and a commanded case caught it.
- **A2. Vector `pow`.** Our own `pow` for 2, 4 or 8 pipes at a time makes the head-loss part about 2× faster with AVX2.
  - It gives the same bits at every vector width and uses no FMA, so it fits level D1. It differs from glibc by at most 2e-15 relative, so it can't be D0.
- **A3. Precomputed factorisation.** List every multiply-add once at set-up, then run the list. Factor and solve get 2–3× faster on the real networks.
  - The list has about 32 million entries on the grid, so it suits sparse networks only.
- **A4. Core only.** Where demands are known, flows in links outside every loop follow by adding up demands. The nonlinear solve then covers only the looped core (published as forest-core and bridge-block partitioning [1, 2]).
  - It pays in proportion to the links in no loop: most on KY12, nothing on the grid.
  - It doesn't hold where outflow depends on pressure (PDA, emitters, leakage). Those parts must stay in the core.

**Estimated full step** (the best A row plus the unchanged rest of a step):

| | today | with A1–A4 | gain |
|---|---|---|---|
| BWSN2 steady | 1.6 ms | 0.7 ms | 2.3× |
| BWSN2 changing | 2.8 ms | 1.2 ms | 2.4× |
| KY12 steady | 0.23 ms | 0.08 ms | 2.8× |
| L-TOWN steady | 0.08 ms | 0.04 ms | 1.8× |

At these rates a year of 1-s steps on BWSN2 drops from about 14 to 6 hours with steady demands, and from about 25 to 10 hours with changing ones. KY12 with changing demands is left out: the engine needs 5 iterations per step there because of its valves, and the test with fixed statuses needs 2.

### B. Loop-flow methods (not GGA)

Start from flows that balance everywhere, then correct one flow per loop. The linear system has one row per loop: 116 on KY12, against 2,347.

- **Wins** on KY12, nearly tree-shaped, with steady demands (22%).
- **Ties** on KY12 with changing demands and on L-TOWN with steady ones.
- **Loses** on BWSN2, most clearly with changing demands: 3.1 iterations instead of 2.6. At the same tolerance its worst head error was 5 ft, against 0.002 ft for GGA, so it would need a tighter stopping rule.
- **No gain on the grid,** which has about as many loops as junctions.
- **The choice of loops matters.** Short loops were nearly twice as fast as the textbook ones on BWSN2. On the grid the textbook ones gave a matrix too dense to try.
- **Unproven here: valves.** An active PRV changes which loops exist. Published work handles this [3], but my test avoided it. Pressure-dependent outflow would add one loop per such junction.

A published comparison found a loop method 15–82% faster than GGA on eight networks [4]. My gain is smaller because it is measured against an improved GGA. Against today's GGA, loops are 2.7× faster on BWSN2 and 5.7× on KY12 with steady demands.

### C. Other linear solvers inside GGA

- **Keep an old factor and correct with conjugate gradients (CG).**
  - Grid: 3.7× faster, one factorisation and about one correction per step.
  - KY12 and L-TOWN: slower than factorising again.
  - BWSN2: my version broke down. Closed links and valves make the matrix entries differ by a factor of up to 1e14.
- **General sparse libraries**, factorisation only, on the matrices of these networks:

| ms per factorisation | BWSN2 | KY12 | L-TOWN | GRID57460 |
|---|---|---|---|---|
| hm today | 0.37 | 0.031 | 0.012 | 31.5 |
| faer 0.24 (Rust) | 1.06 | 0.093 | 0.030 | 20.7 |
| CHOLMOD, supernodal (yardstick only) | 4.2 | 0.38 | 0.15 | 13.9 |

- **Libraries lose on real networks,** where the factor is too sparse for their block methods. Published tests agree: no library beat EPANET's solver on 12 real networks, but some won on large artificial grids [5].
- **faer uses FMA** in its Cholesky code, which docs/DETERMINISM.md forbids. For the grid we would have to write our own block factorisation. The owner's rule also excludes SuiteSparse, which CHOLMOD belongs to.
- **Better orderings don't help:** AMD is within 1% of EPANET's fill on all four networks. Nested dissection saves 7% of the operations on the grid and costs more on the others.

### D. Fewer solves: step from event to event

With steady demands, only the tank levels move between events (a pattern change, a control, a full or empty tank). EPANET already shortens a long step to the next event for simple controls. Rules are checked on their own time step.

One day, compared with the 1-s run at every full hour (engine as it is, only the step changed):

| step | BWSN2 time | BWSN2 tanks | KY12 time | KY12 tanks | L-TOWN time | L-TOWN tanks |
|---|---|---|---|---|---|---|
| 1 s | 147 s | – | 27.3 s | – | 9.0 s | – |
| 10 s | 15.1 s | 0.000 ft | 2.6 s | 0.005 ft | 0.98 s | 0.000 ft |
| 60 s | 2.3 s | 0.000 ft | 0.54 s | 0.04 ft | 0.17 s | 0.000 ft |
| 300 s | 0.49 s | 0.000 ft | 0.18 s | 0.21 ft | 0.04 s | 0.000 ft |
| 3,600 s | 0.10 s | 0.000 ft | 0.07 s | 2.2 ft | 0.04 s (stops every 300 s anyway) | 0.000 ft |

"Tanks" is the largest tank-level difference.

- **Wins** whenever demands hold for a minute or more: 50–65× at 60 s. BWSN2 at 60 s is about 14 minutes per simulated year.
- **No gain** when demands change every second, or when commands arrive every second.
- **KY12 shows the limit.** Its tanks react to the step, so a fixed long step isn't safe. The mode needs to choose its step from an error estimate.
- **Junction heads at 60 s** stayed within 0.1 ft of the 1-s run, with two exceptions:
  - BWSN2: three nodes (`JUNCTION-12511`, `-12513`, `-12514`), up to 6.8 ft. They sit between closed pumps and a closed valve, where the head isn't determined.
  - KY12: 22 of 58,675 hourly values, at six nodes, up to 2.2 ft. The two worst sit at either end of the pipe between pumps 1 and 4. I didn't trace the cause.
- **1-s output** would be interpolated between solves. That would have to be stated clearly.
- BWSN2's first 24 hours contain almost no control actions, so a longer comparison is needed before relying on this.

### E. Models with inertia or pressure waves (not GGA, different physics)

GGA assumes flows settle instantly. Smaller steps alone never add inertia or water hammer.

| | rigid column (RWC) | water hammer (method of characteristics) |
|---|---|---|
| Adds | the water's inertia | inertia and pressure waves |
| Useful step | about 0.1 s to minutes | 1–10 ms, set by pipe length and wave speed |
| Linear system | GGA's, with one extra term per pipe | none |
| Cost per step | the same as GGA in my test | BWSN2: 0.24 ms at 10 ms steps, 2.5 ms at 1 ms steps |
| One simulated year, BWSN2 | as GGA at the same step | about 9 days at 10 ms, 2.5 years at 1 ms |
| Checked by EPANET | no | no |

The water-hammer costs cover pipe interiors only (wave speed 1,200 m/s, one core). Junctions, valves and pumps come on top.

**This matters at 1-s steps too.** A typical pipe's flow takes from 53 s (L-TOWN) to 268 s (BWSN2) to settle: the median pipe, taken alone. With the random per-second demands above, adding inertia changed heads by 0.6 ft on L-TOWN, 3.7 ft on KY12 and 50 ft on BWSN2 (rms). The test exaggerates: every junction jumps at once and the pipes can't stretch. But it does mean that **GGA results for second-by-second demands are more precise than they are realistic.**

A published hybrid switches between GGA and rigid column as the flow requires [6]. That is the natural route if sub-second steps are wanted.

### F. Considered, not measured

- **Threads inside one step:** the earlier study found 1.2–1.3× on 2 cores for EPANET C, with a ceiling of 2–2.5×. After A1–A4 there is less left to share, so expect less.
- **Parareal (Phase 3) and GPU batches (Phase 4)** multiply with a faster step rather than competing with it. A long-step run as in D could also serve as Parareal's coarse run.
- **Series-pipe reduction:** 63–86% of the junctions in the real networks' cores join only two links. The matrix ordering already removes them cheaply, so little is left to gain.
- **Hardy Cross, linear theory:** converge more slowly than Newton's method.
- **Optimisation-based solvers:** strong for proofs and difficult valve states, but each iteration costs more. No case for them in long runs.

## Which solver for which run

| network | demands steady for a minute or more | demands change every second | single snapshot |
|---|---|---|---|
| Real, with loops (BWSN2, L-TOWN) | D, with A inside | A | A; already a few ms |
| Nearly tree-shaped (KY12) | D, with A inside | A; loops (B) about equal | A; already a few ms |
| Large dense mesh (GRID57460) | D, with C inside | C | set-up (1.1 s) outweighs the solve (0.1 s) |
| Pressure-dependent demand, emitters, leakage | D, with A1–A3 | A1–A3, A4 only in part | A1–A3 |
| Live runs with commands | A; D between commands | A | – |
| Sub-second steps | GGA adds nothing | E | – |

## How each option fits the project's rules

| option | determinism | oracle check | size of the work |
|---|---|---|---|
| A1 | bit-identical, could even go into D0 | full D0 gate | small |
| A2–A4 | D1; not D0 | within tolerance | medium |
| B | D1; not D0 | within tolerance, needs its own stopping rule | large (valves, loops, statuses) |
| C, kept factor | D1 if the refactoring rule depends only on the data | within tolerance | medium |
| D | D1; not D0 | against the 1-s run | medium |
| E | D1 | none from EPANET; needs other references | very large |

All of these are single-threaded and use fixed-order sums. Pause and resume must also save any kept factor, or drop it and recompute at fixed points.

## Decisions for #55

1. **Which options first?** My proposal is A and D together: A helps every run, D helps steady-demand runs most. They don't depend on each other.
2. **What demands will the year-long runs use?** If hourly or 5-minute patterns, D alone reaches minutes per year on BWSN2. If second-by-second, A gives 2–3× and Parareal has to do the rest.
3. **May A1 go into the D0 path?** It passed the full gate bit for bit, but the agreed rule is that D0 stays untouched. Without your word it goes into the fast mode only.
4. **Do large dense meshes matter?** The grid is artificial. If your networks look like the other three, skip C.
5. **Are sub-second steps wanted, and for what (#84)?** If for water hammer or valve closures, that is option E and a project of its own.

## Limits of these measurements

- One machine, one core, noise of about 10%. The laptop will differ.
- A2–A4, B and C were tried in throwaway code with fixed statuses. Status changes will reduce the gains, most of all for B and C.
- "Changing" demands are synthetic. Real second-by-second demands are pulses at a few junctions.
- Demand-driven runs only: PDA, emitters and leakage weren't timed.

## Sources

1. Simpson, Elhay, Alexander: [Forest-core partitioning algorithm](https://ascelibrary.com/doi/10.1061/%28ASCE%29WR.1943-5452.0000336), J. Water Resour. Plann. Manage. 140(4).
2. [Bridge-block partitioning algorithm](https://ascelibrary.com/doi/abs/10.1061/%28ASCE%29WR.1943-5452.0001083), same journal, 145(9), 2019.
3. Alvarruiz, Martínez-Alzamora, Vidal: [Active control valves with the loop method](https://riunet.upv.es/handle/10251/136956?show=full), same journal, 144(10), 2018. Abstract only.
4. Elhay et al.: [Reformulated co-tree flows method](https://research.tue.nl/en/publications/a-reformulated-co-tree-flows-method-competitive-with-the-global-g/), 2014. Abstract only.
5. Burger et al.: [Quest for a new solver for EPANET 2](https://ascelibrary.com/doi/10.1061/%28ASCE%29WR.1943-5452.0000596), same journal, 142(3).
6. Nault, Karney: [Adaptive hybrid transient formulation](https://experts.mcmaster.ca/scholarly-works/167457), J. Hydraul. Eng. 142(11), 2016. Abstract only.
