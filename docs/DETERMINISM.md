# Determinism contract

The point of the engine is a simulation whose result is a pure function of its inputs. That is checked, not assumed: every claim below has a test in this repository.

## Levels

| level | statement | how it is checked |
|---|---|---|
| **D0** | The Rust CPU engine is **bit-identical** to the pinned EPANET C reference on the reference platform (x86-64 Linux, glibc libm). | `oracle-diff diff ref.eor rust.eor`: exact, every step, every exported array. |
| **D1** | Same machine, same build: results are bit-identical for any thread count, SIMD lane count, batch size or run order. | Run the same case with 1, 2, N threads and lane widths; the run hashes must match. |
| **D1+** | Same build on different CPUs and operating systems is bit-identical. | Requires the engine's own software libm (no platform `pow`/`log`/`exp`), so it is a separate mode from D0. Checked across CI machines. |
| **D2** | GPU results match the CPU engine within stated tolerances; the step timeline, statuses and control actions are identical. | `oracle-diff diff --rtol R --atol A` on full dumps. |
| **D3** | Results match EPANET builds on other platforms or compilers within tolerance. | Same, against third-party builds. |

D0 is the gate for Phase 1: the Rust core must reach it on every corpus case before any parallel or GPU work starts.

## Engine rules that follow from this

1. No fused multiply-add: no `mul_add`, and no compiler contraction (Rust does not contract by default; keep it that way).
2. No fast-math, no reassociation, no `-ffast-math`-style intrinsics.
3. Reductions run in a fixed order. No rayon `sum()` over floats, no atomics on floats, no work-stealing order dependence in anything that produces a float.
4. SIMD and threads apply only across **independent** items (links, nodes, ensemble members, batched scenarios), never by splitting one sum.
5. Transcendentals (`pow`, `log`, `exp`) come from the same implementation as the reference: glibc for D0, and a pinned software libm for D1+.
6. Anything random (stochastic demands) is a pure function of (node, time, seed). No shared RNG state.
7. Operation order mirrors EPANET's C code wherever it produces a float that is exported or feeds a branch.

## Evidence from Phase 0 (this machine)

Reference: EPANET 57d8bd8, gcc 13.3.0, glibc 2.39, `-O2 -ffp-contract=off -fno-fast-math -fexcess-precision=standard`, Intel Xeon @ 2.30 GHz (AVX2, FMA present). 23 cases (`corpus/cases.json`), about 381k hydraulic steps in total.

| variant | flags | identical to reference | expected |
|---|---|---|---|
| rerun | reference | 23 / 23, dump files byte-identical | same |
| -O0 | `-O0` + safe flags | 23 / 23 | same |
| -O3 | `-O3` + safe flags | 23 / 23 | same |
| native, no contraction | `-O2 -march=native` + safe flags | 23 / 23 | same |
| instrumented | reference + iteration hook | 23 / 23 | same |
| **native with FMA** | `-O2 -march=native` | **2 / 23** (only the two error cases) | differ |

`results/determinism-matrix.json` holds the machine-readable version; `tools/verify_reference.sh` regenerates it.

**Re-run with 25 cases (8 Dec 2026),** after `coverage_dw` and `coverage_dw_1s` were added (`corpus/networks/coverage_dw_si.inp`): rerun, -O0, -O3, native without contraction and instrumented are 25 / 25 identical. Native with FMA matches only the 2 error cases. The 23 earlier cases kept every manifest field (run hash, steps, codes, `eor_sha256`).

**Re-run with 45 cases (8 Dec 2026),** after the 20 `feat_*` cases were added (`corpus/networks/features/`): rerun, -O0, -O3, native without contraction and instrumented are 45 / 45 identical. Native with FMA matches only the 2 error cases. The 25 earlier cases kept every manifest field and their order.

**Re-run with the water-quality cases (2 Jan 2027, phase 2a Q1).** The 48 quality cases, each live and saved, are 96 / 96 identical on rerun, -O0, -O3, native without contraction and instrumented; native with FMA matches 0 / 96. The 63 hydraulic cases are 63 / 63 on the same variants (native with FMA: 5), and their manifest entries are unchanged.

### What the FMA build shows

Net3, step 0: the matrix assembly is identical. The first difference is inside the first linear solve, where FMA changes rounding in the Cholesky factorisation (largest change 2.4e-12 relative). After Newton converges, heads differ by up to 3.6e-6 ft and flows by up to 2e-4 relative on a near-zero flow. Thereafter every step differs. One compiler flag is enough to break D0, which is why the flags are part of the reference.

### Tolerance comparisons need an absolute floor

A relative-only tolerance fails on near-zero flows: link 101 in Net3 carries 2e-7 cfs and differs by 2e-4 relative under FMA. Use `--rtol` together with `--atol` (or `--max-ulps`) for D2/D3.
