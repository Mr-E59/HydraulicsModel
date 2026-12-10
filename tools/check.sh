#!/usr/bin/env bash
# The merge gate for dev, in one command (docs/BRANCHING.md). Run tools/setup.sh first.
#
#   tools/check.sh          fmt, clippy, tests, wasm32 build of hm-core, hm check --tier quick --resume
#   tools/check.sh --full   same, with hm check --tier full --resume
#
# --resume also pauses every case at several steps, restores the saved state
# into a fresh engine and requires the manifest's run hash again (M7).
#
# The portable gate (M8) runs every case of the tier in the portable mode,
# natively and as WASM under node, and moves state blobs both ways between
# them; both must give results/manifest-portable.json. It needs node (18+).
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
step "wasm32 build (hm-core)"   cargo build --target wasm32-unknown-unknown -p hm-core -p hm-wasm
step "hm check --tier $TIER --resume" cargo run -q --release -p hm-cli -- check --tier "$TIER" --resume
portable_gate() {
  command -v node >/dev/null || { echo "node not found: the portable gate runs the WASM build under node"; return 1; }
  cargo build -q --release --target wasm32-unknown-unknown -p hm-wasm && node tools/wasm/portable_check.mjs --tier "$TIER"
}
step "portable: native = WASM ($TIER)" portable_gate

printf '\n== Summary\n'
printf '%s\n' "${results[@]}"
if [ $fail = 0 ]; then echo "ALL GATES PASS"; else echo "GATES FAILED"; fi
exit $fail
