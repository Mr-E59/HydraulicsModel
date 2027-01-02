#!/usr/bin/env bash
# Build the pinned reference and its comparison variants, run every case with
# each, and write results/manifest.json, results/manifest-quality.json and
# results/determinism-matrix.json. The water-quality cases
# (corpus/quality_cases.json, phase 2a) run in both modes, live and saved,
# and must pass the same way as the hydraulic ones.
#
#   tools/verify_reference.sh [quick|full]
#
# Pass criteria (exit 0):
#   reference rerun, -O0, -O3, -march=native -ffp-contract=off and the
#   instrumented build are all bit-identical to the reference on every case;
#   the negative control (-O2 -march=native, FMA contraction allowed) differs
#   on at least one case, proving the check can see a one-flag change.
set -euo pipefail
cd "$(dirname "$0")/.."
TIER="${1:-full}"
SAFE="-ffp-contract=off -fno-fast-math -fexcess-precision=standard"

[ -d corpus/networks/ext ] || corpus/fetch_corpus.sh
cargo build -q --release -p oracle-diff

build() { make -s -C oracle BUILD="$1" PIN_FLAGS="$2" >/dev/null 2>&1; }
build build "-O2 $SAFE"
build build-O0 "-O0 $SAFE"
build build-O3 "-O3 $SAFE"
build build-native-nofma "-O2 -march=native $SAFE"
build build-native-fma "-O2 -march=native"

python3 tools/run_cases.py --tier "$TIER" --manifest results/manifest.json --out results/runs/reference
python3 tools/run_quality_cases.py --tier "$TIER" --manifest results/manifest-quality.json --out results/runs/quality-reference

declare -A EXPECT=([rerun]=same [O0]=same [O3]=same [native-nofma]=same [instrumented]=same [native-fma]=differ)
declare -A BIN=([rerun]=build/epanet-oracle [O0]=build-O0/epanet-oracle [O3]=build-O3/epanet-oracle
                [native-nofma]=build-native-nofma/epanet-oracle [instrumented]=build/epanet-oracle-iter
                [native-fma]=build-native-fma/epanet-oracle)
fail=0
rows=()
# count LINE: "IDENTICAL TOTAL" from a "compare:" line; no line counts as a failure
count() { [[ "$1" =~ ^compare:\ ([0-9]+)/([0-9]+)\  ]] && echo "${BASH_REMATCH[1]} ${BASH_REMATCH[2]}" || echo "-1 0"; }
judge() { # EXPECT SAME TOTAL
  if [ "$2" -lt 0 ]; then echo FAIL
  elif [ "$1" = same ] && [ "$2" != "$3" ]; then echo FAIL
  elif [ "$1" = differ ] && [ "$2" = "$3" ]; then echo FAIL
  else echo pass; fi
}
for v in rerun O0 O3 native-nofma instrumented native-fma; do
  set +e
  line=$(python3 tools/run_cases.py --tier "$TIER" --oracle "oracle/${BIN[$v]}" --out "results/runs/$v" \
           --manifest "results/check-$v.json" --compare results/manifest.json | grep '^compare:')
  qline=$(python3 tools/run_quality_cases.py --tier "$TIER" --oracle "oracle/${BIN[$v]}" --out "results/runs/quality-$v" \
           --manifest "results/check-quality-$v.json" --compare results/manifest-quality.json | grep '^compare:')
  set -e
  read -r same total < <(count "$line"); read -r qsame qtotal < <(count "$qline")
  verdict=$(judge "${EXPECT[$v]}" "$same" "$total"); qverdict=$(judge "${EXPECT[$v]}" "$qsame" "$qtotal")
  if [ "$verdict$qverdict" != passpass ]; then fail=1; fi
  printf '%-14s expect %-6s hydraulics identical %s/%s  %s   quality identical %s/%s  %s\n' \
    "$v" "${EXPECT[$v]}" "$same" "$total" "$verdict" "$qsame" "$qtotal" "$qverdict"
  rows+=("{\"variant\":\"$v\",\"expect\":\"${EXPECT[$v]}\",\"identical\":$same,\"cases\":$total,\"verdict\":\"$verdict\",\"quality_identical\":$qsame,\"quality_runs\":$qtotal,\"quality_verdict\":\"$qverdict\"}")
done
python3 - "${rows[@]}" <<'EOF'
import json, sys, glob
rows = [json.loads(r) for r in sys.argv[1:]]
for r in rows:
    m = json.load(open(f"results/check-{r['variant']}.json"))
    r["cflags"] = m["build"]["cflags"]; r["build_variant"] = m["variant"]
ref = json.load(open("results/manifest.json"))
json.dump({"reference": {"epanet_commit": ref["epanet_commit"], "build": ref["build"], "cpu": ref["cpu"]},
           "variants": rows}, open("results/determinism-matrix.json", "w"), indent=1)
EOF
exit $fail
