# HydraulicsModel — working rules

A Rust rewrite of EPANET hydraulics for year-long, 1-second-step runs on 10k+ node networks with rules. Determinism comes first; speed second.

## Current work order
**Phase 1: see `docs/PHASE1_PLAN.md`** (milestones M1–M9, gates, workflow). Progress is tracked in `docs/STATUS.md`. Plans and reviews are made in the claude.ai project; coding happens here.

## Development environment
The owner's machine runs Windows 11 (i7-11370H). Build and test inside **WSL2 Ubuntu 24.04**, on the Linux filesystem, not `/mnt/c`. That matches the reference platform (gcc 13.3, glibc 2.39), so D0 checks are exact locally. Native Windows builds can only reach the portable mode (D1+). Details: `docs/PHASE1_PLAN.md` §5.

## Order of work (owner's decision)
1. The Rust core engine reaches D0 (bit-identical to the pinned EPANET C oracle on every case in `corpus/cases.json`) before any enhancement.
2. CPU before GPU. Water quality comes after hydraulics.

## Determinism (see docs/DETERMINISM.md; non-negotiable)
- No FMA: no `mul_add`, no compiler contraction, and no relaxed-simd FMA in WASM.
- No fast-math or reassociation. Float reductions run in a fixed order: no rayon float reductions and no atomics.
- SIMD and threads only across independent items (links, nodes, scenarios); never split one sum.
- Float operation order mirrors EPANET's C wherever the result is exported or feeds a branch.
- Transcendentals: glibc for D0; a pinned software libm (Rust `libm`) for the portable D1+ mode, which is also the WASM mode.
- Anything random is a pure function of (node, time, seed).
- The gate is `tools/oracle-diff`. Do not loosen a test to make it pass.

## Memory and performance
- Struct-of-arrays for nodes and links: contiguous `Vec<f64>` per field. No `Vec<Node>` of large structs in hot loops.
- Topology as CSR/adjacency arrays built once; no pointer-chasing linked lists like EPANET's `Adjlist`.
- Hot loops stream arrays linearly. Storage order may be permuted for locality (e.g. by solver ordering), **but floating-point accumulation order must still match EPANET's** (keep an explicit accumulation-order index where they differ).
- Preallocate everything at setup; zero allocation per time step.
- Keep cold data (IDs, comments, curves' raw text) out of the hot structs.
- Measure with real networks (BWSN2, L-TOWN, the 57k-pipe grid) before and after any layout change.

## Architecture requirements
- **Import:** the engine core takes a validated in-memory `Model`, never a file. `.inp` is the default importer and must stay complete. Other importers (e.g. EPANET JSON, GIS or vendor formats) come later behind a common trait such as `ModelSource`. Parser code never leaks into the solver.
- **Pause / resume:** the complete simulation state (every value the next step reads, including control and rule timers and statuses) is serializable. Save at step N, restore and continue must produce the same run hash as an uninterrupted run; add this as a test for every corpus case. The same mechanism serves Parareal windows.
- **WASM:** the core crate builds for `wasm32-unknown-unknown` with no OS dependencies. Threads, file I/O and GPU are optional features outside the core. In WASM, use the software-libm (D1+) path.
- The linear solver sits behind an interface: an EPANET-faithful Cholesky first, other backends later.

## Repo
- `oracle/`: pinned EPANET C reference (commit 57d8bd8, flags in `oracle/Makefile`). Do not change the flags.
- `corpus/`: cases and networks. `tools/verify_reference.sh` checks that the reference is reproducible.
- `docs/EPANET_ISSUES.md`: quirks the engine must reproduce (warning codes, API time-step behaviour).
