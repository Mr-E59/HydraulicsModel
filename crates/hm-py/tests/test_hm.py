"""Tests of the Python package `hm` (M12, docs/INTEGRATION.md §9, §10).

Run by tools/py_matrix.sh in three environments: NumPy 1.26 (Python 3.12),
the latest NumPy 2.x (Python 3.13), and no NumPy at all (Python 3.11). The
same wheel (abi3) is installed in each. Tests that need NumPy, PyArrow,
Polars or pandas skip where they are not installed, except that the
`HM_EXPECT` environment variable names what must be present (or absent).

Repository root: HM_ROOT (default: three levels up). The hm binary for the
replay comparison: HM_BIN (default target/release/hm).
"""
import json
import os
import struct
import subprocess
import tempfile
import threading

import pytest

import hm

ROOT = os.environ.get("HM_ROOT", os.path.abspath(os.path.join(os.path.dirname(__file__), "../../..")))
HM_BIN = os.environ.get("HM_BIN", os.path.join(ROOT, "target/release/hm"))
EXPECT = set(filter(None, os.environ.get("HM_EXPECT", "").split(",")))


def corpus(*p):
    return os.path.join(ROOT, "corpus", *p)


def manifest():
    with open(os.path.join(ROOT, "results/manifest.json")) as f:
        return {c["case"]: c for c in json.load(f)["cases"]}


def cases():
    with open(corpus("cases.json")) as f:
        return json.load(f)["cases"]


def optional(name):
    """Import an optional library; skip unless HM_EXPECT says it must be there."""
    if name in EXPECT:
        return __import__(name)
    return pytest.importorskip(name)


# ---- the oracle's hash, in pure Python ----
FNV_INIT = 0xCBF29CE484222325
PRIME = 0x100000001B3
MASK = (1 << 64) - 1


def hash_bytes(h, b):
    n = len(b) // 8 * 8
    for (w,) in struct.iter_unpack("<Q", b[:n]):
        h = ((h ^ w) * PRIME) & MASK
    if n < len(b):
        w = int.from_bytes(b[n:] + bytes(8 - (len(b) - n)), "little")
        h = ((h ^ w) * PRIME) & MASK
    return h


# the .eor step arrays, in the dump's order, as subscription fields
EOR_FIELDS = [
    "int_scalars", "solver_scalars", "flow_balance", "head", "demand", "demand_full", "demand_delivered",
    "emitter_flow", "leakage_flow", "flow", "setting", "status", "old_status", "tank_volume", "energy",
]


def step_hash(snap):
    hs = [hash_bytes(FNV_INIT, memoryview(snap.column(f)).tobytes()) for f in EOR_FIELDS]
    h = FNV_INIT
    for x in hs:
        h = ((h ^ x) * PRIME) & MASK
    return h


def run_case(c, callback=None, record=True):
    """Run a corpus case with its commands; return (sim, hashes from the stream)."""
    sim = hm.Simulation(corpus(c["inp"]), settings=c["set"], track_hash=True)
    hashes = []
    sub = None
    if record and sim.open_error is None:
        sub = sim.subscribe(callback=lambda s: hashes.append(step_hash(s)), events=False)
    cmds = []
    if c.get("commands"):
        with open(corpus(c["commands"])) as f:
            for line in f:
                if line.strip() and not line.startswith("#"):
                    step, t, client, rest = line.split(maxsplit=3)
                    cmds.append((int(step), int(t), int(client), rest.strip()))
    while not sim.done:
        while cmds and cmds[0][0] == sim.step_index:
            step, t, client, rest = cmds.pop(0)
            assert sim.time == t
            sim.command(rest, client)
        sim.step()
    if sub is not None:
        sim.unsubscribe(sub)
    return sim, hashes


def test_environment():
    """The matrix's environment is what it claims to be."""
    if "nonumpy" in EXPECT:
        with pytest.raises(ImportError):
            import numpy  # noqa: F401
    if "numpy" in EXPECT:
        import numpy

        want = os.environ.get("HM_NUMPY_MAJOR")
        if want:
            assert numpy.__version__.split(".")[0] == want, numpy.__version__
    assert hm.version().startswith("hm ")


@pytest.mark.parametrize("name", ["net1", "net3", "coverage_dw", "feat_valves_all_commands", "feat_pumps_energy_commands"])
def test_callback_receives_each_step_with_the_engines_values(name):
    c = next(c for c in cases() if c["name"] == name)
    m = manifest()[name]
    sim, hashes = run_case(c)
    steps, run_hash, last = sim.run_hash()
    assert (steps, run_hash, last) == (m["steps"], m["run_hash"], m["last_warning"])
    assert len(hashes) == m["steps"], "the callback missed steps"
    h = FNV_INIT
    for x in hashes:
        h = ((h ^ x) * PRIME) & MASK
    assert f"{h:016x}" == m["run_hash"], "the values the callback read are not the engine's"


def test_commands_from_python_equal_hm_replay(tmp_path):
    man = manifest()
    for c in cases():
        if not c.get("commands"):
            continue
        sim, _ = run_case(c, record=False)
        steps, run_hash, last = sim.run_hash()
        m = man[c["name"]]
        assert (steps, run_hash, last) == (m["steps"], m["run_hash"], m["last_warning"]), c["name"]
        # the log recorded by the session, rerun by `hm replay`
        log = tmp_path / f"{c['name']}.cmd"
        log.write_text(sim.command_log())
        cmd = [HM_BIN, "replay", "--inp", corpus(c["inp"]), "--commands", str(log)]
        for s in c["set"]:
            cmd += ["--set", s]
        out = subprocess.run(cmd, capture_output=True, text=True, check=True).stdout
        assert f"{steps} steps, run hash {run_hash}, last code {last}" in out, out


def test_pause_save_restore():
    sim = hm.Simulation(corpus("networks/Net1.inp"), track_hash=True)
    seen = []

    def cb(s):
        seen.append(s.step)
        if s.step == 5:
            sim_pause()

    sim_pause = sim.pause
    sub = sim.subscribe(fields=["head"], callback=cb)
    assert sim.run() == "paused"
    assert sim.command("link_status 12 0") == 0
    assert sim.command("link_status NOSUCH 0") == 204
    blob = sim.save_state()
    assert sim.run() == "ended"
    end = sim.run_hash()
    sim.unsubscribe(sub)
    other = hm.Simulation(corpus("networks/Net1.inp"), track_hash=True)
    other.restore_state(blob)
    assert other.run() == "ended"
    assert other.run_hash() == end
    assert seen[:6] == [0, 1, 2, 3, 4, 5]


def test_callback_exceptions_stop_the_run():
    sim = hm.Simulation(corpus("networks/Net1.inp"))

    def cb(s):
        if s.step == 3:
            raise ValueError("boom")

    sim.subscribe(fields=["head"], callback=cb)
    with pytest.raises(ValueError, match="boom"):
        sim.run()


def test_display_mode_and_selections():
    sim = hm.Simulation(corpus("networks/Net3.inp"))
    sub = sim.subscribe(fields=["head", "pressure", "flow"], nodes=["10", "15"], links=[0], units="model",
                        delivery="display")
    got = []
    while not sim.done:
        sim.step()
        s = sub.try_next()
        if s is not None:
            got.append(s)
    assert got, "display frames on demand"
    s = got[-1]
    assert len(s["head"]) == 2 and len(s["flow"]) == 1
    assert s.table("nodes").names == ["index", "head", "pressure"]
    assert memoryview(s.table("nodes")["index"]).tolist() == [1 + sim.node_ids.index("10"), 1 + sim.node_ids.index("15")]


def test_buffer_protocol_without_numpy():
    sim = hm.Simulation(corpus("networks/Net1.inp"))
    sub = sim.subscribe(fields=["head", "status"])
    sim.step()
    s = sub.next(timeout=5)
    head = s["head"]
    mv = memoryview(head)
    assert mv.format == "d" and mv.readonly and mv.nbytes == 8 * len(sim.node_ids)
    assert mv.tolist() == head.to_list()
    st = memoryview(s["status"])
    assert st.format == "B" and len(st) == len(sim.link_ids)
    # the capsules exist without any Arrow library
    schema, array = head.__arrow_c_array__()
    assert type(schema).__name__ == "PyCapsule" and type(array).__name__ == "PyCapsule"


def test_numpy_frombuffer_is_zero_copy():
    np = optional("numpy")
    sim = hm.Simulation(corpus("networks/Net1.inp"))
    sub = sim.subscribe(fields=["head", "flow", "energy"])
    sim.step()
    s = sub.next(timeout=5)
    for f in ["head", "flow", "energy"]:
        col = s[f]
        a = np.frombuffer(col, dtype=np.float64)
        assert a.ctypes.data == col.address, f
        assert a.tolist() == col.to_list()
    # the array keeps the ring slot: later steps do not touch it
    a = np.frombuffer(s["head"], dtype=np.float64)
    before = a.copy()
    del s
    for _ in range(5):
        sim.step()
    assert (a == before).all()


def test_pyarrow_imports_without_copy():
    pa = optional("pyarrow")
    sim = hm.Simulation(corpus("networks/Net1.inp"))
    sub = sim.subscribe(fields=["head", "flow", "status", "energy"])
    sim.step()
    s = sub.next(timeout=5)
    col = s["head"]
    arr = pa.array(col)
    assert arr.buffers()[1].address == col.address
    rb = pa.record_batch(s.table("nodes"))
    assert rb.column("head").buffers()[1].address == col.address
    assert rb.column("index").type == pa.int32()
    links = pa.record_batch(s.table("links"))
    assert links.column("status").type == pa.uint8()
    pumps = pa.record_batch(s.table("pumps"))
    assert pumps.column("energy").type == pa.list_(pa.field("item", pa.float64(), nullable=False), 8)
    cat = pa.record_batch(sub.catalog("nodes"))
    assert cat.column("id").to_pylist() == sim.node_ids
    assert cat.schema.metadata[b"engine_version"].startswith(b"hm-core")


def test_pyarrow_reads_the_c_stream():
    pa = optional("pyarrow")
    sim = hm.Simulation(corpus("networks/Net3.inp"))
    sub = sim.subscribe(fields=["head"], nodes=["10"])
    reader = pa.RecordBatchReader.from_stream(sub.stream("nodes"))
    rows = []
    t = threading.Thread(target=lambda: rows.extend(b.num_rows for b in reader))
    t.start()
    sim.run()
    sim.close_streams()
    t.join(30)
    assert not t.is_alive()
    assert len(rows) == sim.step_index and set(rows) == {1}


def test_polars_imports_without_copy():
    pl = optional("polars")
    sim = hm.Simulation(corpus("networks/Net1.inp"))
    sub = sim.subscribe(fields=["head", "flow"])
    sim.step()
    s = sub.next(timeout=5)
    col = s["head"]
    series = pl.Series("head", col)
    assert series.to_list() == col.to_list()
    assert polars_address(series) == col.address, "polars copied the column"
    df = pl.DataFrame(s.table("nodes"))
    assert df["head"].to_list() == col.to_list()
    assert polars_address(df["head"]) == col.address


def polars_address(series):
    """The address of a Series' values (the API moved between versions)."""
    if hasattr(series._s, "as_single_ptr"):
        return series._s.as_single_ptr()
    ptr, offset, _ = series._get_buffer_info()
    return ptr + 8 * offset


def test_pandas_arrow_dtype():
    pd = optional("pandas")
    pa = optional("pyarrow")
    sim = hm.Simulation(corpus("networks/Net1.inp"))
    sub = sim.subscribe(fields=["head"])
    sim.step()
    s = sub.next(timeout=5)
    df = pa.record_batch(s.table("nodes")).to_pandas(types_mapper=pd.ArrowDtype)
    assert df["head"].tolist() == s["head"].to_list()
    chunk = df["head"].array._pa_array.chunks[0]
    assert chunk.buffers()[1].address == s["head"].address


def test_errors():
    with pytest.raises(ValueError):
        hm.Simulation(corpus("networks/Net1.inp"), settings=["FOO=1"])
    bad = hm.Simulation(b"[JUNCTIONS]\nJ1 x\n")
    assert bad.open_error == 200 and bad.step() is None
    sim = hm.Simulation(corpus("networks/Net1.inp"))
    with pytest.raises(ValueError):
        sim.subscribe(fields=["nonsense"])
    with pytest.raises(RuntimeError):
        sim.command("frobnicate 1 2")
