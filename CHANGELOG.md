# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow docs/BRANCHING.md: `0.<milestone>.<patch>` during Phase 1 and the integration layer, so 0.13.0 is the state after milestone M13.

## [Unreleased]

### Added
- **Oracle, water quality:** `epanet-oracle --quality live|saved` dumps EPANET's quality arrays for every step, beside the hydraulics or after them. 48 quality cases with reference hashes for both modes (`corpus/quality_cases.json`, `results/manifest-quality.json`), and `oracle-diff` compares them. hm itself still runs hydraulics only.

## [0.13.0] - 2026-12-19

The first release: a Rust EPANET hydraulic engine that is bit-identical (D0) to the pinned EPANET C build on all 63 corpus cases, with bindings for C, Python and WebAssembly.

### Added

#### Reference (Phase 0)
- **Oracle:** the pinned EPANET C reference (OWA EPANET at commit `57d8bd8`, fixed compiler flags), with a dump tool that writes every hydraulic step's arrays and hashes (`.eor`), optionally every Newton iteration.
- **Corpus:** the case corpus (`corpus/cases.json`), with reference run hashes in `results/manifest.json`.
- **`oracle-diff`:** finds the first divergence between two runs.
- **Reproducibility:** `tools/verify_reference.sh` checks that the reference reproduces across build variants. `tools/setup.sh` sets up a fresh clone.

#### Engine (Phase 1, M1–M10)
- **M1:** Cargo workspace, the `.eor` writer in Rust, and `hm check`, which compares runs with the manifest.
- **M2:** the `.inp` importer (a literal port of EPANET's reader, errors and report lines included) and `hm model-dump`.
- **M3:** sparse set-up: node ordering and symbolic factorisation identical to EPANET's, and up to 11× faster on a 57k-pipe grid.
- **M4:** single-period GGA solve: head-loss formulas, minor losses, pumps, every valve type, emitters, pressure-driven demand and leakage, status checks, warnings, pump energy and the flow balance.
- **M5:** extended-period simulation: time steps, patterns, tanks, simple controls and energy.
- **M6:** rule-based controls. **D0 reached:** every corpus case is bit-identical to the oracle.
- **M7:** pause and resume. The complete state is saved as a versioned blob (docs/STATE_FORMAT.md), and a restored run gives the same run hash as an uninterrupted one (`hm run --pause-at`, `hm resume`).
- **M8:** the WebAssembly build (`hm-wasm`) and the portable mode (a pinned software libm, D1+). Native portable and WASM give identical results, and state blobs move between them.
- **M9:** performance baseline (steps at 0.69–0.97× EPANET's time on the benchmark networks; docs/BENCHMARKS.md), no allocation per step (tested over the whole corpus), and differential fuzzing of the importer against the oracle.
- **M10:** EPANET's own output files from `hm`: `.out` byte-identical to EPANET's, `.rpt` identical except for its date lines.

#### Integration layer (M11–M13)
- **M11:** observers, commands and `hm-stream`.
  - Read-only step observers and subscriptions: preallocated snapshot rings, record (lossless) or display (drops frames) delivery, Arrow encoding.
  - Commands, the `EN_set*` equivalents applied between steps: link status and setting, base demand, demand pattern, tank level, emitter, pattern value, curve value.
  - Commands are logged with their step and time. `hm replay` reruns a log, and the oracle's `--commands` option applies the same log through `EN_set*` for comparison (docs/COMMANDS.md).
- **M12:** bindings (docs/BINDINGS.md).
  - **C API** (`hm-capi`, `include/hm.h`): snapshots through the Arrow C Data and C Stream Interfaces, with zero-copy `f64` columns.
  - **Python package** `hm` (`hm-py`): PyO3 `abi3` for Python 3.11+. It needs no NumPy (Arrow PyCapsule interface and buffer protocol) and is tested with NumPy 1.26, NumPy 2.x and without NumPy.
  - **WASM subscriptions:** `Float64Array` views.
  - **Metric units by default** on hm's own interfaces (docs/INTEGRATION.md §5a), with `model` and `internal` as options. Command values are converted to model units before they are applied.
  - **Kept snapshots** that would block a record subscription raise a clear error instead of hanging.
  - **`hm summary`:** a run's extremes, in metric by default.
- **M13 (experimental):** `hm-serve`, an IPC server in `plugins/hm-serve`, built only on the public C API.
  - JSON control messages, Arrow IPC data, transports WebSocket (localhost), Unix socket and Windows named pipe.
  - A pure-Python client and a browser page.
  - Robustness: per-subscription record timeout, orphaned-session grace period, input checks.
  - **Experimental:** working and tested, but its design is under review. Its protocol, transports and multi-client model may change or be removed, and it is not covered by this release's guarantees (docs/IPC.md).

### Known limitations
- Hydraulics only: no water quality yet.
- The bindings and `hm-serve` are built and tested on x86-64 Linux only. A native Windows build has not been checked, and the named pipe has not been run.
- Commands cover the subset of `EN_set*` listed above (docs/COMMANDS.md).
- Live and streamed runs step serially. Parallel-in-time batch runs are not built yet.
- WebAssembly runs the portable mode (D1+), not D0.

[Unreleased]: https://github.com/Mr-E59/HydraulicsModel/compare/v0.13.0...dev
[0.13.0]: https://github.com/Mr-E59/HydraulicsModel/releases/tag/v0.13.0
