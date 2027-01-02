# HydraulicsModel — working rules

A Rust rewrite of EPANET hydraulics for year-long, 1-second-step runs on 10k+ node networks with rules. Determinism comes first; speed second.

## Current work order
**Phase 1 is complete** (`docs/PHASE1_PLAN.md`, M1–M10). **Integration layer, `docs/INTEGRATION.md`:** M11 (observers, commands, `hm-stream`) and M12 (bindings `hm-capi`, `hm-py`, `hm-wasm` with metric units by default; docs/BINDINGS.md) are done, and so is M13, the IPC server `hm-serve` in `plugins/hm-serve` (docs/IPC.md), which is **experimental** (owner, 19 Dec 2026): frozen as built, not covered by release guarantees, its design to be reviewed later. **Next: release prep for v0.13.0**; then **M14: `hm-ipc`** (owner, 19 Dec 2026), a new plugin `plugins/hm-ipc` with one client over stdin/stdout, shipped in v0.14.0; then **Phase 2** (owner, 31 Dec 2026): **2a water quality** (#71, steps Q0–Q7 on the issue), then **2b the faster solver** (#63, after decision #55). 2a does not depend on M14. Progress is tracked in `docs/STATUS.md`. Plans and reviews are made in the claude.ai project; coding happens here.

## Start of every session (do this first)
0. `git switch dev && git pull`, then create a work branch named per `docs/BRANCHING.md` (e.g. `feature/m1-workspace-scaffold`). **Never commit to `main` or `test`.**
1. `tools/setup.sh`: fetches the pinned EPANET source and the networks, builds the oracle and `oracle-diff`, checks the toolchain, and confirms the reference reproduces. A fresh clone lacks all of these (they are gitignored). Exit 2 means this machine is not the reference platform, so D0 results from it don't count.
2. Read `docs/STATUS.md` to see where work stands, then continue with what the owner has scheduled next.
   The backlog is in GitHub issues, grouped by milestone (release, owner decisions, follow-ups, phases); the labels say who does what (`who: owner`, `who: claude-code`, `who: claude-review`). Work only on what the owner has scheduled, and write `Closes #N` in the pull request for the issue it finishes. Don't start issues labelled `status: on hold`, and leave `type: decision` issues to the owner.
3. Before the session ends: run `tools/check.sh` (all merge gates), update `docs/STATUS.md`, commit, **push the work branch**, and open a pull request into `dev` (or report the branch name). Cloud sessions don't keep unpushed work.

## Branches (full rules: `docs/BRANCHING.md`)
- `main` = releases only (owner merges from `test`, tag `v0.<milestone>.<patch>`). `test` = full verification of a finished milestone (owner promotes from `dev`). `dev` = integration of all development; default branch.
- Work branches start from the latest `dev`: `feature/`, `fix/`, `docs/`, `chore/`, `perf/`, `exp/` (never merged), plus `hotfix/` from `main`. Name: `<prefix>/m<N>-<short-description>`, lowercase with hyphens, ≤ 50 characters.
- Merging into `dev` needs: fmt, clippy, tests, `tools/setup.sh` READY, and no D0 regressions in `hm check`. Claude merges its own pull request only when every gate passes and the owner has allowed it for that session.
- Commit messages: `<type>(<scope>): <summary>`.

## Development environment
- Main: **Claude Code on the web** (Anthropic cloud Linux sandbox; was Ubuntu 24.04, gcc 13.3, glibc 2.39, x86-64 = the reference platform).
- Local alternative: the owner's Windows 11 laptop (i7-11370H) through **WSL2 Ubuntu 24.04**, with the clone on the Linux filesystem, not `/mnt/c`.
- Native Windows builds can only reach the portable mode (D1+).
- GitHub CI is deferred for now (owner, 3 Dec 2026).
- Details: `docs/PHASE1_PLAN.md` §5.

## Order of work (owner's decision)
1. The Rust core engine reaches D0 (bit-identical to the pinned EPANET C oracle on every case in `corpus/cases.json`) before any enhancement.
2. CPU before GPU. Water quality comes after hydraulics, and before the faster solver (owner, 31 Dec 2026). The quality engine is part of `hm-core`, in its own module beside the hydraulic solver; hydraulic run hashes never change because of it.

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
- Preallocate everything at setup; zero allocation per time step. One exception (owner, 31 Dec 2026): the water-quality segment pool may grow in rare large blocks, because the number of segments isn't known in advance.
- Keep cold data (IDs, comments, curves' raw text) out of the hot structs.
- Measure with real networks (BWSN2, L-TOWN, the 57k-pipe grid) before and after any layout change.

## Architecture requirements
- **Import:** the engine core takes a validated in-memory `Model`, never a file. `.inp` is the default importer and must stay complete. Other importers (e.g. EPANET JSON, GIS or vendor formats) come later behind a common trait such as `ModelSource`. Parser code never leaks into the solver.
- **Pause / resume:** the complete simulation state (every value the next step reads, including control and rule timers and statuses) is serializable. Save at step N, restore and continue must produce the same run hash as an uninterrupted run; add this as a test for every corpus case. The same mechanism serves Parareal windows.
- **WASM:** the core crate builds for `wasm32-unknown-unknown` with no OS dependencies. Threads, file I/O and GPU are optional features outside the core. In WASM, use the software-libm (D1+) path.
- The linear solver sits behind an interface: an EPANET-faithful Cholesky first, other backends later.

## Integration layer (see docs/INTEGRATION.md; non-negotiable)
- The engine is the only writer. Observers, callbacks and streams are read-only: attaching them never changes a run hash.
- Commands (EPANET `EN_set*` equivalents) act only between steps (after `next_h`, before `run_h`) and are recorded with their time. A replayed command log reproduces the run bit for bit, and commanded runs are checked against the oracle applying the same `EN_set*` calls.
- **What belongs in `hm-core`** (owner, 2 Jan 2027): only what computes results, i.e. hydraulics, water quality, their state and commands. Anything cosmetic or not needed to compute them (messages, formatting, views, extra tools) stays outside: in the command line, the bindings, or a separate program that talks to hm over IPC.
- `hm-core` gets no Arrow, threads, sockets, files or Python. Streaming lives in `hm-stream`; bindings in `hm-capi`, `hm-py`, `hm-wasm`.
- Scope: the core provides the interface only (M11–M12). The one component on top is the IPC server (M13, owner 16 Dec 2026): it lives in `plugins/hm-serve` and uses only the public C API, never core internals. Nothing more: no plugin loader, controller SDK or UI.
- `hm-serve` is **experimental and frozen** (owner, 19 Dec 2026): keep its gates passing and fix real bugs, but make no new features or redesigns until the owner's review. Its protocol may change without notice; the README and docs/IPC.md say so. Any HTTP/cloud component (`hm-http`) is on hold for that review.
- **`hm-ipc` (M14, owner 19 Dec 2026)** is a separate, new plugin in `plugins/hm-ipc`, beside the frozen `hm-serve` (don't refactor `hm-serve` to share code with it). One process = one client = one run, over stdin/stdout only; parallel runs are several processes; public C API only. Networking, multiple clients, broadcasting and web serving belong to apps built on top, never inside `hm-ipc`. It starts after v0.13.0 is promoted to `test`.
- Results travel as Apache Arrow columnar data (record batches, IPC stream, C Data/Stream Interface). Control messages are JSON. Never format result values as text on the data path, and never call across a language boundary once per element: hand over whole arrays.
- Snapshot buffers are preallocated when a subscription is created: still no allocation per step. Readers only read finished snapshots. A display subscriber drops frames; only a `record` subscriber may make the engine wait.
- Public order is EPANET's input order and IDs, whatever the internal storage order.
- Units (docs/INTEGRATION.md §5a): the engine computes in EPANET's internal units (ft, cfs), always. `.inp`, `.out` and `.rpt` keep EPANET's behaviour (the file's own units; no `Units` line = GPM). hm's own interfaces (C API, Python, WASM, streams, command values, CLI summaries) default to **metric** (L/s, m, mm, m/s), with `model` and `internal` as options; command values are converted to model units before apply, and the log stores what was applied.
- Live and streamed runs step serially; Parareal is for batch runs only.
- Python package: no build-time NumPy dependency (Arrow PyCapsule interface or the buffer protocol only), Python stable ABI (`abi3`), tests against NumPy 1.26 and 2.x and with no NumPy installed.

## Repo
- `oracle/`: pinned EPANET C reference (commit 57d8bd8, flags in `oracle/Makefile`). Do not change the flags.
- `corpus/`: cases and networks. `tools/verify_reference.sh` checks that the reference is reproducible.
- `docs/EPANET_ISSUES.md`: quirks the engine must reproduce (warning codes, API time-step behaviour).
