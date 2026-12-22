#!/usr/bin/env bash
# The merge gate for dev, in one command (docs/BRANCHING.md). Run tools/setup.sh first.
#
#   tools/check.sh          fmt, clippy, tests, wasm32 build of hm-core, hm check --tier quick --resume --epanet-files --observe
#   tools/check.sh --full   same, with hm check --tier full
#
# --resume also pauses every case at several steps, restores the saved state
# into a fresh engine and requires the manifest's run hash again (M7).
# --epanet-files also writes EPANET's .out and .rpt for every case (and
# every resumed run) and compares them with the oracle's (M10).
# --observe records every run (and every resumed run) through an hm-stream
# subscription to every field of every element, and requires the hashes
# rebuilt from the stream to equal the manifest's (M11). Commanded cases
# (corpus/cases.json "commands") must also give the oracle's command codes.
# The observer overhead gate (tools/bench_observe.py) is timing, so it is
# run by hand, like tools/bench.py (docs/BENCHMARKS.md).
#
# The portable gate (M8) runs every case of the tier in the portable mode,
# natively and as WASM under node, and moves state blobs both ways between
# them; both must give results/manifest-portable.json. It needs node (18+).
# Since M12 it also reads every case through a WASM subscription
# (Float64Array views) and requires native portable's run hash.
#
# The IPC server's gates (M13) are tools/ipc_check.sh (needs uv, node and
# npm, and Playwright's Chromium).
#
# The C API's example program (M12) runs in `cargo test`
# (crates/hm-capi/tests/c_example.rs; needs a C compiler).
#
# Exit 0 only if every step passes. hm check fails only on regressions against
# results/d0-baseline.json (cases that matched before must still match).
set -uo pipefail
cd "$(dirname "$0")/.."
TIER=quick; [ "${1:-}" = "--full" ] && TIER=full

fail=0
results=()
step() {
  local name="$1"; shift
  printf '\n== %s\n' "$name"
  if "$@"; then results+=("pass  $name"); else results+=("FAIL  $name"); fail=1; fi
}

step "cargo fmt --check"        cargo fmt --all --check
step "cargo clippy -D warnings" cargo clippy --workspace --all-targets -- -D warnings
step "cargo test"               cargo test --workspace
step "no allocation per step (release, every case to its end)" cargo test -q --release -p hm-cli --test alloc_per_step
step "wasm32 build (hm-core)"   cargo build --target wasm32-unknown-unknown -p hm-core -p hm-wasm -p hm-output
# EPANET's own .out and .rpt for every case (M10), written by the oracle
# harness; regenerated when missing or older than the oracle or the corpus
epanet_refs() {
  local stamp=results/runs/epanet/.stamp
  if [ ! -f "$stamp" ] || [ oracle/build/epanet-oracle -nt "$stamp" ] || [ corpus/cases.json -nt "$stamp" ]; then
    python3 tools/run_cases.py --tier full --epanet-files --out results/runs/epanet \
      --manifest results/check-epanet-files.json --compare results/manifest.json | tail -1 || return 1
    touch "$stamp"
  fi
}
step "oracle .out/.rpt references" epanet_refs
step "hm check --tier $TIER --resume --epanet-files --observe" cargo run -q --release -p hm-cli -- check --tier "$TIER" --resume --epanet-files --observe
portable_gate() {
  command -v node >/dev/null || { echo "node not found: the portable gate runs the WASM build under node"; return 1; }
  cargo build -q --release --target wasm32-unknown-unknown -p hm-wasm && node tools/wasm/portable_check.mjs --tier "$TIER"
}
step "portable: native = WASM ($TIER), subscriptions included" portable_gate
# M12: one abi3 wheel tested with NumPy 1.26, NumPy 2.x and no NumPy
# (needs uv and PyPI; docs/BINDINGS.md)
step "Python package matrix (NumPy 1.26, 2.x, none)" tools/py_matrix.sh
# M13: the IPC server over WebSocket and Unix socket (protocol, values =
# in-process recording, commanded sessions through hm replay and the
# oracle, killed clients, pure-Python client), the browser page in headless
# Chromium, the named pipe compile-checked for Windows, and the slow display
# client's cost on BWSN2 (docs/IPC.md)
step "IPC server (M13)" tools/ipc_check.sh

printf '\n== Summary\n'
printf '%s\n' "${results[@]}"
if [ $fail = 0 ]; then echo "ALL GATES PASS"; else echo "GATES FAILED"; fi
exit $fail
