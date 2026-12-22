#!/usr/bin/env bash
# The Python package's test matrix (M12, docs/INTEGRATION.md §9).
#
#   tools/py_matrix.sh [--keep]
#
# Builds ONE wheel (PyO3 abi3, Python >= 3.11; no NumPy at build time) and
# installs it in three fresh environments (uv), each running
# crates/hm-py/tests:
#   np126    Python 3.12, NumPy 1.26, pandas 2.2, PyArrow 21, Polars
#   np2      Python 3.13, the latest NumPy 2.x, pandas, PyArrow, Polars
#   nonumpy  Python 3.11 with nothing but pytest (NumPy must be absent)
# Also checks the wheel: abi3 tag, no libpython or NumPy linked.
# Needs uv, network access to PyPI, and target/release/hm (for the replay
# comparison). Exit 0 only if all three pass.
set -euo pipefail
cd "$(dirname "$0")/.."
V=target/py-matrix
rm -rf target/wheels-matrix
uvx --from 'maturin>=1.9,<2' maturin build --release -q -m crates/hm-py/Cargo.toml -o target/wheels-matrix
WHL=$(ls target/wheels-matrix/hm-*-cp311-abi3-*.whl)
echo "wheel: $WHL"
python3 - "$WHL" <<'EOF'
import sys, zipfile, subprocess, tempfile, os
z = zipfile.ZipFile(sys.argv[1])
so = [n for n in z.namelist() if n.endswith(".so")]
assert so, "no extension module in the wheel"
d = tempfile.mkdtemp()
p = z.extract(so[0], d)
needed = subprocess.run(["readelf", "-d", p], capture_output=True, text=True).stdout
bad = [l for l in needed.splitlines() if "NEEDED" in l and ("libpython" in l or "numpy" in l)]
assert not bad, f"the extension links {bad}"
print("wheel: abi3, links no libpython and no NumPy")
EOF
cargo build -q --release -p hm-cli
fail=0
run_env() {
  local name=$1 py=$2 expect=$3 major=$4; shift 4
  echo "== $name (Python $py: $*)"
  rm -rf "$V/$name"
  uv venv -q -p "$py" "$V/$name"
  uv pip install -q -p "$V/$name/bin/python" pytest "$@" "$WHL"
  if HM_EXPECT="$expect" HM_NUMPY_MAJOR="$major" HM_ROOT="$PWD" HM_BIN="$PWD/target/release/hm" \
      PYTHONDONTWRITEBYTECODE=1 timeout 900 "$V/$name/bin/python" -m pytest -q -p no:cacheprovider crates/hm-py/tests -rs; then
    echo "pass  $name"
  else
    echo "FAIL  $name"; fail=1
  fi
}
# PyArrow 22 and later require NumPy 2 when NumPy is installed: 21 is the
# newest PyArrow for NumPy 1.26
run_env np126 3.12 numpy,pyarrow,polars,pandas 1 "numpy==1.26.*" "pandas==2.2.*" "pyarrow<22" polars
run_env np2 3.13 numpy,pyarrow,polars,pandas 2 "numpy>=2,<3" pandas pyarrow polars
run_env nonumpy 3.11 nonumpy ""
[ "${1:-}" = "--keep" ] || rm -rf "$V"
exit $fail
