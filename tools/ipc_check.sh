#!/usr/bin/env bash
# The M13 gates: the IPC server (docs/IPC.md, docs/INTEGRATION.md §10).
#
#   tools/ipc_check.sh [--no-bench]
#
# 1. builds hm-serve, hm, the C API and its example program `stream_eor`
#    (the in-process recording the IPC values are compared with);
# 2. checks that the Windows named-pipe code compiles and passes clippy
#    for x86_64-pc-windows-gnu (when that target is installed; it cannot
#    run here);
# 3. runs plugins/hm-serve/tests/test_ipc.py with a pure-Python client
#    (standard library + PyArrow, nothing compiled, no `hm` package) in a
#    fresh environment, on the WebSocket and Unix-socket transports;
# 4. runs the browser page against hm-serve in headless Chromium
#    (plugins/hm-serve/tests/browser_test.mjs; apache-arrow from npm);
# 5. measures what a slow display client costs the engine on BWSN2
#    (tools/ipc_bench.py, limit 1%), unless --no-bench.
# Needs uv and PyPI, node and npm, Playwright's Chromium (preinstalled
# here), a C compiler, and tools/setup.sh's oracle. Exit 0 only if all pass.
set -uo pipefail
cd "$(dirname "$0")/.."
V=target/ipc-venv
W=target/web-vendor
fail=0
ok() { echo "pass  $1"; }
bad() { echo "FAIL  $1"; fail=1; }

cargo build -q --release -p hm-serve -p hm-cli -p hm-capi || exit 1
mkdir -p target/ipc
cc -O2 -Wall -Wextra -Werror -std=c11 -I crates/hm-capi/include crates/hm-capi/examples/stream_eor.c \
  target/release/libhm_capi.a -lpthread -ldl -lm -o target/ipc/stream_eor || exit 1

if rustup target list --installed 2>/dev/null | grep -q x86_64-pc-windows-gnu; then
  if cargo clippy -q -p hm-serve --target x86_64-pc-windows-gnu -- -D warnings; then
    ok "named pipe: compiles and passes clippy for Windows (not run: see docs/IPC.md)"
  else bad "named pipe: Windows build"; fi
else
  echo "skip  named pipe: rustup target add x86_64-pc-windows-gnu to compile-check it"
fi

if [ ! -x "$V/bin/python" ]; then
  uv venv -q -p 3.12 "$V" && uv pip install -q -p "$V/bin/python" pytest pyarrow || exit 1
fi
if HM_ROOT="$PWD" HM_SERVE="$PWD/target/release/hm-serve" HM_BIN="$PWD/target/release/hm" \
    HM_ORACLE="$PWD/oracle/build/epanet-oracle" HM_STREAM_EOR="$PWD/target/ipc/stream_eor" PYTHONDONTWRITEBYTECODE=1 \
    timeout 2400 "$V/bin/python" -m pytest -q -p no:cacheprovider plugins/hm-serve/tests/test_ipc.py; then
  ok "IPC protocol, values, commands, clients (WebSocket, Unix socket)"
else bad "IPC tests"; fi

if [ ! -f "$W/node_modules/apache-arrow/Arrow.es2015.min.js" ]; then
  mkdir -p "$W" && (cd "$W" && npm init -y >/dev/null && npm install -q --no-audit --no-fund apache-arrow@21.2.0) || exit 1
fi
if timeout 300 node plugins/hm-serve/tests/browser_test.mjs target/release/hm-serve "$W/node_modules/apache-arrow" target/ipc/browser.png; then
  ok "browser page in headless Chromium"
else bad "browser page"; fi

if [ "${1:-}" != "--no-bench" ]; then
  if "$V/bin/python" tools/ipc_bench.py --repeat 5 --out target/ipc/bench-ipc.json; then ok "slow display client <= 1% (BWSN2)"; else bad "slow display client"; fi
fi
exit $fail
