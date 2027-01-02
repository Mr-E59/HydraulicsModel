#!/usr/bin/env bash
# One-command setup for a fresh checkout (Claude Code web sessions, WSL2, any Linux box).
#
#   tools/setup.sh          fetch EPANET + corpus, build oracle + oracle-diff, check toolchain, quick reference check
#   tools/setup.sh --full   same, but check all 23 cases against results/manifest.json (~30 s more)
#
# Safe to re-run: every step skips work that is already done.
# Exit codes: 0 = ready; 1 = setup failed; 2 = toolchain differs from the reference (D0 checks not valid here).
set -euo pipefail
cd "$(dirname "$0")/.."
TIER=quick; [ "${1:-}" = "--full" ] && TIER=full

say() { printf '\n== %s\n' "$*"; }

say "Toolchain"
need() { command -v "$1" >/dev/null || { echo "missing: $1"; exit 1; }; }
for t in gcc make patch git python3 cargo; do need "$t"; done
GCC=$(gcc -dumpfullversion); GLIBC=$(getconf GNU_LIBC_VERSION | awk '{print $2}'); ARCH=$(uname -m)
echo "gcc $GCC, glibc $GLIBC, $ARCH, $(cargo --version)"
REF_OK=1
[ "$ARCH" = x86_64 ] || REF_OK=0
[ "$GCC" = 13.3.0 ] || REF_OK=0
[ "$GLIBC" = 2.39 ] || REF_OK=0
if [ $REF_OK = 1 ]; then echo "matches the reference platform (x86_64, gcc 13.3.0, glibc 2.39)"; else
  echo "WARNING: differs from the reference platform (x86_64, gcc 13.3.0, glibc 2.39)."
  echo "         The manifest hashes may not reproduce here; D0 results from this machine are not authoritative."
fi

say "EPANET source (pinned)"
oracle/fetch_epanet.sh

say "Corpus networks"
if [ -f corpus/networks/ext/BWSN2_r100.inp ] && [ -f corpus/networks/ext/EXNET_fixed.inp ]; then echo "already fetched"; else corpus/fetch_corpus.sh; fi

say "Oracle builds"
make -s -C oracle >/dev/null 2>&1 || { echo "oracle build failed; run: make -C oracle"; exit 1; }
ls oracle/build/epanet-oracle oracle/build/epanet-oracle-iter

say "oracle-diff"
cargo build -q --release -p oracle-diff
ls target/release/oracle-diff

say "Reference check ($TIER tier vs results/manifest.json, then manifest-quality.json)"
if python3 tools/run_cases.py --tier "$TIER" --out results/runs/reference \
     --manifest results/check-setup.json --compare results/manifest.json | tail -1 \
   && python3 tools/run_quality_cases.py --tier "$TIER" --out results/runs/quality-reference \
     --manifest results/check-setup-quality.json --compare results/manifest-quality.json | tail -1; then
  echo "READY: the reference reproduces here."
else
  echo "Reference does NOT reproduce on this machine."
  [ $REF_OK = 1 ] && exit 1 || exit 2
fi
