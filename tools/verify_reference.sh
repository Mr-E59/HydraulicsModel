#!/usr/bin/env bash
# Build the pinned reference and its comparison variants, run every case with
# each, and write results/manifest.json and results/determinism-matrix.json.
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
(cd tools/oracle-diff && cargo build -q --release)

build() { make -s -C oracle BUILD="$1" PIN_FLAGS="$2" >/dev/null 2>&1; }
build build "-O2 $SAFE"
build build-O0 "-O0 $SAFE"
build build-O3 "-O3 $SAFE"
build build-native-nofma "-O2 -march=native $SAFE"
build build-native-fma "-O2 -march=native"

python3 tools/run_cases.py --tier "$TIER" --manifest results/manifest.json --out results/runs/reference

declare -A EXPECT=([rerun]=same [O0]=same [O3]=same [native-nofma]=same [instrumented]=same [native-fma]=differ)
declare -A BIN=([rerun]=build/epanet-oracle [O0]=build-O0/epanet-oracle [O3]=build-O3/epanet-oracle
                [native-nofma]=build-native-nofma/epanet-oracle [instrumented]=build/epanet-oracle-iter
                [native-fma]=build-native-fma/epanet-oracle)
fail=0
rows=()
for v in rerun O0 O3 native-nofma instrumented native-fma; do
  set +e
  line=$(python3 tools/run_cases.py --tier "$TIER" --oracle "oracle/${BIN[$v]}" --out "results/runs/$v" \
           --manifest "results/check-$v.json" --compare results/manifest.json | grep '^compare:')
  set -e
  same=$(echo "$line" | sed -E 's/compare: ([0-9]+)\/([0-9]+).*/\1/'); total=$(echo "$line" | sed -E 's/compare: ([0-9]+)\/([0-9]+).*/\2/')
  if [ "${EXPECT[$v]}" = same ] && [ "$same" != "$total" ]; then verdict=FAIL; fail=1
  elif [ "${EXPECT[$v]}" = differ ] && [ "$same" = "$total" ]; then verdict=FAIL; fail=1
  else verdict=pass; fi
  printf '%-14s expect %-6s identical %s/%s  %s\n' "$v" "${EXPECT[$v]}" "$same" "$total" "$verdict"
  rows+=("{\"variant\":\"$v\",\"expect\":\"${EXPECT[$v]}\",\"identical\":$same,\"cases\":$total,\"verdict\":\"$verdict\"}")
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
