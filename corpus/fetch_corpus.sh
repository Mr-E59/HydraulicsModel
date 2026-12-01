#!/usr/bin/env bash
# Fetch the external test networks at pinned commits and verify their SHA-256.
# Networks from the KIOS collection carry no license file, so they are not
# stored in this repository; they are downloaded into corpus/networks/ext/.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
EXT="$HERE/networks/ext"
mkdir -p "$EXT"

KIOS_REPO=https://github.com/KIOS-Research/EPANET-Benchmarks
KIOS_COMMIT=aaa7346607f080ecea7fae834944739b3385ba32

# name | path in KIOS repo | sha256
KIOS_FILES=(
  "KY12.inp|asce-tf-wdst/ky12/ky12.inp|844c859a2e648220b636762fdebf002a03121af7cd8b5486bac9e38bd7a0eb64"
  "NW_Model.inp|collect-epanet-inp/NW_Model.inp|f44353f963f6149b289fe806564e380838dc35826639e8a9312f7146c7dc31a6"
  "PacificCity.inp|pangaea/PacificCity.inp|6ae8ae9b5816edb9c41f010b50159b65af4f41d80ebd4d6e27ac59413ca8960b"
  "BWSN2.inp|collect-epanet-inp/BWSN_Network_2.inp|232e17c02386dae436d8212346c757fa3ce52593837ef809caa29a3f73aceb3f"
  "GRID57460.inp|epanet-example-networks/epanet-tests/large/57460.inp|816714c2ec93a1a5fde112727eba5d61b9101fa4f28af168f82bc2087e906189"
  "EXNET.inp|collect-epanet-inp/exnet.inp|861c93347d5384ce9ed19447da20312abe17f30f7601bc67c9430509182efff5"
  "L-TOWN.inp|L-Town/L-TOWN.inp|0bfeaa806cd67a865014f0f7bb066dbde2b08664338f46ee57aa81043f2bad83"
)

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
git init -q "$TMP/kios"
git -C "$TMP/kios" remote add origin "$KIOS_REPO"
git -C "$TMP/kios" config core.sparseCheckout true
for f in "${KIOS_FILES[@]}"; do echo "${f#*|}" | cut -d'|' -f1 >> "$TMP/kios/.git/info/sparse-checkout"; done
git -C "$TMP/kios" fetch -q --depth 1 origin "$KIOS_COMMIT"
git -C "$TMP/kios" checkout -q FETCH_HEAD

fail=0
for f in "${KIOS_FILES[@]}"; do
  IFS='|' read -r name path sum <<< "$f"
  cp "$TMP/kios/$path" "$EXT/$name"
  got="$(sha256sum "$EXT/$name" | cut -c1-64)"
  if [ "$got" != "$sum" ]; then echo "CHECKSUM MISMATCH: $name"; fail=1; else echo "ok  $name"; fi
done

# Derived networks (documented, deterministic transformations)
# EXNET_fixed: replaces the invalid "Start ClockTime 20 PM" (EPANET error 213) with "8 PM".
sed -E 's/^([[:space:]]*Start ClockTime[[:space:]]+)20 PM/\18 PM/I' "$EXT/EXNET.inp" > "$EXT/EXNET_fixed.inp"
# BWSN2_r100: BWSN2 plus 100 rules (8 tank-level pump rules + 92 pressure/clocktime rules), seed 1.
python3 "$HERE/make_rules.py" "$EXT/BWSN2.inp" "$EXT/BWSN2_r100.inp" 100
echo "derived: EXNET_fixed.inp BWSN2_r100.inp"
exit $fail
