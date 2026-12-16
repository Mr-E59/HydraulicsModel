"""M13 gates over IPC (docs/INTEGRATION.md §10, docs/IPC.md).

Runs against a live ``hm-serve`` on every transport this platform has
(WebSocket and Unix socket here; the Windows named pipe is compile-checked
only, see docs/IPC.md). The client is ``clients/python/hm_client.py``:
standard library plus PyArrow, no compiled extension.

Environment (tools/ipc_check.sh sets it):
  HM_SERVE       the hm-serve binary
  HM_BIN         the hm CLI (for ``hm replay``)
  HM_ORACLE      oracle/build/epanet-oracle
  HM_STREAM_EOR  the C API example program (in-process recording)
  HM_ROOT        the repository
"""

import hashlib
import json
import os
import signal
import struct
import subprocess
import sys
import textwrap
import time

import pyarrow as pa
import pytest

ROOT = os.environ.get("HM_ROOT", os.path.abspath(os.path.join(os.path.dirname(__file__), "../../..")))
CLIENTS = os.path.join(ROOT, "plugins/hm-serve/clients/python")
sys.path.insert(0, CLIENTS)
from hm_client import Client, ServerError  # noqa: E402

SERVE = os.environ.get("HM_SERVE", os.path.join(ROOT, "target/release/hm-serve"))
HM_BIN = os.environ.get("HM_BIN", os.path.join(ROOT, "target/release/hm"))
ORACLE = os.environ.get("HM_ORACLE", os.path.join(ROOT, "oracle/build/epanet-oracle"))
STREAM_EOR = os.environ.get("HM_STREAM_EOR")

TRANSPORTS = ["ws", "unix"]


def corpus(*p):
    return os.path.join(ROOT, "corpus", *p)


def manifest():
    with open(os.path.join(ROOT, "results/manifest.json")) as f:
        return {c["case"]: c for c in json.load(f)["cases"]}


def cases(tier="quick"):
    with open(corpus("cases.json")) as f:
        return [c for c in json.load(f)["cases"] if c["tier"] == tier]


def case(name):
    with open(corpus("cases.json")) as f:
        return next(c for c in json.load(f)["cases"] if c["name"] == name)


# ---- the server ----

class Server:
    def __init__(self, tmp, *extra):
        self.sock = os.path.join(tmp, "hm.sock")
        self.p = subprocess.Popen(
            [SERVE, "--ws", "127.0.0.1:0", "--unix", self.sock, "--inp-root", corpus(), *extra],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.where = {}
        for line in self.p.stdout:
            kind, _, rest = line.strip().partition(" ")
            if kind == "ready":
                break
            self.where[kind] = rest
        assert "ws" in self.where and "unix" in self.where, self.where

    def connect(self, transport):
        return Client.connect(self.where["ws"] if transport == "ws" else "unix:" + self.where["unix"], timeout=120)

    def stop(self):
        self.p.terminate()
        self.p.wait(10)


@pytest.fixture(scope="module")
def server(tmp_path_factory):
    s = Server(str(tmp_path_factory.mktemp("serve")))
    yield s
    assert s.p.poll() is None, "the server died"
    s.stop()


# ---- the oracle's hash and the dump's layout, from IPC tables ----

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


def raw(arr):
    """The value bytes of a primitive array (a fixed-size list: its values)."""
    if pa.types.is_fixed_size_list(arr.type):
        arr = arr.flatten()
    w = arr.type.bit_width // 8
    buf = arr.buffers()[1]
    return buf.to_pybytes()[arr.offset * w:(arr.offset + len(arr)) * w]


INTS = ["Htime", "Iterations", "DeficientNodes"]
SOLVER = ["RelativeError", "MaxHeadError", "MaxFlowChange", "DemandReduction", "LeakageLoss", "RelaxFactor",
          "Dsystem", "Emax"]
BALANCE = ["totalInflow", "totalOutflow", "consumerDemand", "emitterDemand", "leakageDemand", "deficitDemand",
           "storageDemand", "ratio"]
# the .eor step arrays, in the dump's order: (table, column)
ARRAYS = [("nodes", "head"), ("nodes", "demand"), ("nodes", "demand_full"), ("nodes", "demand_delivered"),
          ("nodes", "emitter_flow"), ("nodes", "leakage_flow"), ("links", "flow"), ("links", "setting"),
          ("links", "status"), ("links_tanks", "old_status"), ("tanks", "tank_volume"), ("pumps", "energy")]


def step_arrays(b):
    """One step's 15 .eor arrays from its IPC record batches (dict by table)."""
    sc = b["scalars"]
    out = [b"".join(raw(sc.column(n)) for n in names) for names in (INTS, SOLVER, BALANCE)]
    out += [raw(b[t].column(c)) for t, c in ARRAYS]
    return out


class StepHasher:
    """Takes a subscription's batches as they arrive (``on_batch``, nothing
    kept) and rebuilds, step by step, the oracle's run hash and a sha256 of
    each step's 15 .eor arrays concatenated (the layout `stream_eor --full`
    writes), so memory stays flat however long the run."""

    def __init__(self):
        self.tables = None
        self.cur = {}
        self.steps, self.run, self.last = 0, FNV_INIT, 0
        self.sha = hashlib.sha256()

    def __call__(self, table, batch):
        self.cur[table] = batch
        if len(self.cur) == len(self.tables):  # every table of this snapshot
            arrays = step_arrays(self.cur)
            sh = FNV_INIT
            for x in arrays:
                sh = hash_bytes(sh, struct.pack("<Q", hash_bytes(FNV_INIT, x)))
            self.run = hash_bytes(self.run, struct.pack("<Q", sh))
            for x in arrays:
                self.sha.update(x)
            code = self.cur["steps"].column("code")[0].as_py()
            if code:
                self.last = code
            self.steps += 1
            self.cur = {}

    def result(self):
        return self.steps, f"{self.run:016x}", self.last


def stream_eor(c, tmp_path):
    """Run the C API example on case `c` (the in-process recording): its
    first output line and the sha256 of its --full output, read from a FIFO
    as it is written (nothing on disk, nothing in memory)."""
    fifo = tmp_path / f"{c['name']}.fifo"
    os.mkfifo(fifo)
    cmd = [STREAM_EOR, corpus(c["inp"]), "--full", str(fifo)]
    for x in c["set"]:
        cmd += ["--set", x]
    if c.get("commands"):
        cmd += ["--commands", corpus(c["commands"])]
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    sha = hashlib.sha256()
    with open(fifo, "rb") as f:
        while chunk := f.read(1 << 20):
            sha.update(chunk)
    out, err = p.communicate(timeout=600)
    assert p.returncode == 0, err
    fifo.unlink()
    return out.splitlines()[0], sha.hexdigest()


def read_commands(c):
    """A case's resolved command log: (step, t, client, line)."""
    out = []
    if c.get("commands"):
        with open(corpus(c["commands"])) as f:
            for line in f:
                if line.strip() and not line.startswith("#"):
                    step, t, client, rest = line.split(maxsplit=3)
                    out.append((int(step), int(t), int(client), rest.strip()))
    return out


# ---- gates ----

@pytest.mark.parametrize("transport", TRANSPORTS)
def test_values_over_ipc_equal_in_process_and_manifest(server, transport, tmp_path):
    """Every quick-tier case over IPC (internal units, record delivery, every
    field): the run hash rebuilt from the Arrow IPC values equals the
    manifest's, and the arrays equal the in-process recording (the C API
    example, itself equal to the full dump) byte for byte (sha256 of all 15
    .eor arrays of every step). Commanded cases queue their whole command
    log ahead, each at its step. The client hashes batches as they arrive
    and keeps nothing, so the test runs in little memory."""
    man = manifest()
    c0 = server.connect(transport)
    n = 0
    for c in cases():
        m = man[c["name"]]
        cl = server.connect(transport)
        # command logs hold model-unit values
        r = cl.request("open", inp_path=c["inp"], settings=c["set"], units="model")
        if m.get("expected_error") and r["open_error"] is not None:
            assert r["open_error"] == m["error"], c["name"]
            cl.request("close")
            cl.close()
            continue
        assert r["open_error"] is None
        hasher = StepHasher()
        sub = cl.subscribe(units="internal", delivery="record", events=False, keep=False, on_batch=hasher)
        hasher.tables = sub.tables
        for step, t, _client, line in read_commands(c):
            q = cl.request("command", line=line, step=step)
            assert q["applied"] == (step == 0)
        # (a run-time error such as 110 is the last step's code: the
        # manifest has the hash of the steps that ran)
        r = cl.request("run")
        cl.wait_sub_end(sub)
        assert r["stopped"] == "ended"
        want = (m["steps"], m["run_hash"], m["last_warning"])
        assert (r["hash"]["steps"], r["hash"]["run_hash"], r["hash"]["last_code"]) == want
        assert hasher.result() == want, c["name"]
        # the in-process recording through the C API, byte for byte
        if STREAM_EOR:
            first, sha = stream_eor(c, tmp_path)
            assert first == f"{want[0]} {want[1]} {want[2]}", c["name"]
            assert sha == hasher.sha.hexdigest(), f"{c['name']}: the .eor arrays over IPC differ from the in-process recording"
        cl.request("close")
        cl.close()
        n += 1
    assert n >= 40, n
    assert STREAM_EOR or os.environ.get("HM_ALLOW_NO_C") == "1", "HM_STREAM_EOR is not set"
    c0.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_protocol_operations(server, transport):
    """open, step {n}, run_until, pause and resume, pacing, run, subscribe
    and unsubscribe mid-run, commands immediate and queued ahead, status."""
    man = manifest()["net1"]
    c = server.connect(transport)
    h = c.request("hello")
    assert h["protocol"] == 1 and "epanet 57d8bd8" in h["engine"]
    with pytest.raises(ServerError, match="no session"):
        c.request("status")
    r = c.request("open", inp_text=open(corpus("networks/Net1.inp")).read())
    assert (r["step"], r["t"], r["done"]) == (0, 0, False)
    assert r["session"] in c.request("sessions")["sessions"]
    r = c.request("step", n=3)
    assert (r["stopped"], r["step"], r["steps_run"]) == ("steps", 3, 3) and r["engine_s"] > 0
    r = c.request("run_until", t=7 * 3600)
    assert r["stopped"] == "until" and r["t"] >= 7 * 3600
    t_until = r["t"]
    # subscribe mid-run, five steps, unsubscribe: exactly five snapshots
    sub = c.subscribe(fields=["head", "flow"], nodes=["10", "11"], delivery="record")
    ids = sub.catalog("nodes").column("id").to_pylist()  # the catalog lists every node
    c.request("step", n=5)
    c.unsubscribe(sub)
    assert sub.ended["snapshots"] == 5 and len(sub.batches("nodes")) == 5
    assert [ids[i - 1] for i in sub.batches("nodes")[0].column("index").to_pylist()] == ["10", "11"]
    assert sub.batches("steps")[0].column("t")[0].as_py() == t_until
    for name, s in sub.streams.items():
        assert s.ended, f"{name}: no end-of-stream marker"
    # each table's frames, concatenated, are a valid Arrow IPC stream
    t = pa.ipc.open_stream(sub.streams["nodes"].ipc_bytes()).read_all()
    assert t.num_rows == 5 * 2
    # metric by default: head in m
    assert sub.catalog("nodes").schema.metadata[b"units"].startswith(b"metric")
    # pacing: step refuses run; realtime runs slowly enough to pause
    c.request("set_pacing", mode="step")
    with pytest.raises(ServerError, match="pacing is step"):
        c.request("run")
    c.request("set_pacing", mode="realtime", factor=3600 * 20)  # 1 h of model time = 50 ms
    rid = c.send("run")
    time.sleep(0.2)
    p = c.request("pause")
    r = c.wait(rid)
    assert r["stopped"] == "paused" and not r["done"]
    paused_at = r["step"]
    assert paused_at < 26, paused_at
    ev = c.wait_event("stopped", lambda e: e["stopped"] == "paused")
    assert ev["step"] == paused_at and p["step"] == paused_at
    c.request("set_pacing", mode="free")
    # an immediate command (metric: m) and one queued ahead
    st = c.request("status")
    assert st["running"] is False and st["clients"] == 1
    r = c.request("command", line="tank_level 2 35.5")
    assert r["applied"] and r["code"] == 0 and r["step"] == paused_at
    q = c.request("command", line="link_status 10 0", step=paused_at + 2)
    assert q["applied"] is False
    q2 = c.request("command", line="link_status 10 1", t=86400 * 2)
    c.request("cancel_command", qid=q2["qid"])
    assert c.request("status")["queued"] == [q["qid"]]
    r = c.request("resume")
    assert r["stopped"] == "ended" and r["done"]
    ev = c.wait_event("command_applied", lambda e: e["qid"] == q["qid"])
    assert ev["step"] == paused_at + 2 and ev["code"] == 0
    log = c.request("command_log")["log"]
    assert "tank_level 2" in log and "link_status 10 0" in log and "link_status 10 1" not in log
    # the commands changed the run
    assert r["hash"]["run_hash"] != man["run_hash"]
    with pytest.raises(ServerError, match="run is over"):
        c.request("subscribe", spec={})
    c.request("close")
    with pytest.raises(ServerError, match="no session"):
        c.request("status")
    c.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_pause_resume_and_save_restore_reproduce_the_manifest(server, transport):
    """A run paused, saved, finished, then restored (in the same session and
    in a new one on another connection) and finished again: each gives the
    manifest's hash, and the values streamed after the restore equal the
    first run's."""
    c = case("net3")
    man = manifest()["net3"]
    want = (man["steps"], man["run_hash"], man["last_warning"])
    cl = server.connect(transport)
    cl.request("open", inp_path=c["inp"], units="internal")
    cl.request("run_until", t=10 * 3600)
    blob = cl.save_state()
    assert len(blob) > 100
    sub1 = cl.subscribe(fields=["head", "flow", "status"], delivery="record")
    r = cl.request("run")
    h = r["hash"]
    assert (h["steps"], h["run_hash"], h["last_code"]) == want
    cl.wait_sub_end(sub1)
    # restore in the same session
    r = cl.restore_state(blob)
    assert r["t"] == 10 * 3600 and not r["done"]
    sub2 = cl.subscribe(fields=["head", "flow", "status"], delivery="record")
    r = cl.request("run")
    h = r["hash"]
    assert (h["steps"], h["run_hash"], h["last_code"]) == want
    cl.wait_sub_end(sub2)
    for t in ("nodes", "links"):
        assert sub1.table(t).equals(sub2.table(t)), t
    # restore in a new session on the other transport
    other = server.connect("unix" if transport == "ws" else "ws")
    other.request("open", inp_path=c["inp"], units="internal")
    other.restore_state(blob)
    r = other.request("run")
    h = r["hash"]
    assert (h["steps"], h["run_hash"], h["last_code"]) == want
    for x in (cl, other):
        x.request("close")
        x.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_two_clients(server, transport):
    """A second client attaches (over the other transport too), subscribes,
    pauses the first client's run and commands it; both receive every
    snapshot and the stopped events."""
    a = server.connect(transport)
    b = server.connect("unix" if transport == "ws" else "ws")
    sid = a.request("open", inp_path="networks/Net1.inp", units="internal")["session"]
    r = b.request("attach", session=sid)
    assert r["session"] == sid and r["step"] == 0
    with pytest.raises(ServerError, match="already has a session"):
        b.request("attach", session=sid)
    sa = a.subscribe(fields=["flow"], delivery="record")
    sb = b.subscribe(fields=["flow"], delivery="record")
    assert a.request("status")["clients"] == 2
    a.request("set_pacing", mode="realtime", factor=3600 * 20)
    rid = a.send("run")
    time.sleep(0.15)
    b.request("pause")
    r = a.wait(rid)
    assert r["stopped"] == "paused"
    assert b.wait_event("stopped")["stopped"] == "paused"
    k = r["step"]
    assert b.request("command", line="link_status 10 0")["applied"]
    b.request("set_pacing", mode="free")
    r = b.request("resume")
    assert r["stopped"] == "ended"
    a.wait_event("stopped", lambda e: e["stopped"] == "ended")
    a.wait_sub_end(sa)
    b.wait_sub_end(sb)
    assert sa.ended["snapshots"] == sb.ended["snapshots"] == r["step"]
    assert sa.table("links").equals(sb.table("links"))
    log = a.request("command_log")["log"]
    assert f"{k} " in log and "link_status 10 0" in log
    a.request("close")
    assert b.wait_event("closed")["session"] == sid
    for x in (a, b):
        x.close()


KILLED = textwrap.dedent("""
    import sys, time
    sys.path.insert(0, sys.argv[1])
    from hm_client import Client
    c = Client.connect(sys.argv[2])
    c.request("attach", session=int(sys.argv[3]))
    sub = c.subscribe(delivery=sys.argv[4], units="internal")
    if sys.argv[5] == "run":
        c.send("run")
    print("ready", flush=True)
    # read a little, then stop reading: the server's queue to us fills up
    for _ in range(200):
        c.pump()
    time.sleep(600)
""")


@pytest.mark.parametrize("transport", TRANSPORTS)
@pytest.mark.parametrize("delivery,starts", [("record", False), ("display", False), ("record", True)])
def test_a_killed_client_does_not_stop_or_stall_the_run(server, transport, delivery, starts, tmp_path):
    """A client subscribed to every field stops reading mid-stream and is
    killed (SIGKILL). The other client's run goes on to the end with the
    manifest's hash and every snapshot of its own subscription. With
    `starts`, the killed client is the one that started the run."""
    c = case("net1_1s")
    man = manifest()["net1_1s"]
    a = server.connect(transport)
    sid = a.request("open", inp_path=c["inp"], settings=c["set"], units="internal")["session"]
    sa = a.subscribe(fields=["head"], delivery="record", rate={"every_steps": 600})
    where = server.where["ws"] if transport == "ws" else "unix:" + server.where["unix"]
    script = tmp_path / "killed.py"
    script.write_text(KILLED)
    k = subprocess.Popen([sys.executable, str(script), CLIENTS, where, str(sid), delivery, "run" if starts else "-"],
                         stdout=subprocess.PIPE, text=True)
    assert k.stdout.readline().strip() == "ready"
    if not starts:
        rid = a.send("run")
    # mid-stream: the run has started (a record client that stops reading
    # may hold the engine, so ask nothing of the engine thread until the kill)
    while len(sa.batches("nodes")) < 1:
        a.pump()
    time.sleep(0.5)
    assert not any(e["event"] == "stopped" for e in a.events)
    k.send_signal(signal.SIGKILL)
    k.wait()
    t0 = time.time()
    if starts:
        r = a.wait_event("stopped")
    else:
        r = a.wait(rid)
    assert time.time() - t0 < 120
    assert r["stopped"] == "ended"
    h = r["hash"]
    assert (h["steps"], h["run_hash"], h["last_code"]) == (man["steps"], man["run_hash"], man["last_warning"])
    a.wait_sub_end(sa)
    assert sa.ended["snapshots"] == len(sa.batches("nodes")) == man["steps"] // 600 + 1
    assert a.request("status")["clients"] == 1
    a.request("close")
    a.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_a_display_client_that_stops_reading_costs_the_run_nothing(server, transport, tmp_path):
    """A display client subscribed to every field stops reading and stays
    connected: the run goes on to its end, the end is not held up, and the
    other client's record stream is complete."""
    c = case("net1_1s")
    man = manifest()["net1_1s"]
    a = server.connect(transport)
    sid = a.request("open", inp_path=c["inp"], settings=c["set"], units="internal")["session"]
    sa = a.subscribe(fields=["head"], delivery="record", rate={"every_steps": 600})
    where = server.where["ws"] if transport == "ws" else "unix:" + server.where["unix"]
    script = tmp_path / "stuck.py"
    script.write_text(KILLED)
    k = subprocess.Popen([sys.executable, str(script), CLIENTS, where, str(sid), "display", "-"], stdout=subprocess.PIPE,
                         text=True)
    try:
        assert k.stdout.readline().strip() == "ready"
        t0 = time.time()
        r = a.request("run")
        assert time.time() - t0 < 60 and r["stopped"] == "ended"
        h = r["hash"]
        assert (h["steps"], h["run_hash"], h["last_code"]) == (man["steps"], man["run_hash"], man["last_warning"])
        a.wait_sub_end(sa)
        assert sa.ended["snapshots"] == man["steps"] // 600 + 1
        # commands while running apply at the boundary the engine is at
        a.restore_state(blob_at(server, c, 3600))
        a.request("set_pacing", mode="realtime", factor=20000)  # ~4 s for the rest
        rid = a.send("run")
        time.sleep(0.2)
        r2 = a.request("command", line="link_status 10 0")
        assert r2["applied"] and r2["code"] == 0
        a.request("pause")
        a.wait(rid)
        assert any(line.split()[3:5] == ["link_status", "10"] for line in a.request("command_log")["log"].splitlines()
                   if not line.startswith("#"))
        assert a.request("status")["clients"] == 2
        a.request("close")
    finally:
        k.kill()
        k.wait()
        a.close()


def blob_at(server, c, t):
    """A state blob of case `c` at time `t`, from a fresh session."""
    o = server.connect("unix")
    o.request("open", inp_path=c["inp"], settings=c["set"])
    o.request("run_until", t=t)
    b = o.save_state()
    o.request("close")
    o.close()
    return b


@pytest.fixture(scope="module")
def strict_server(tmp_path_factory):
    """A server with a short record timeout and orphan grace, for the tests
    of both."""
    s = Server(str(tmp_path_factory.mktemp("strict")), "--record-timeout", "3", "--orphan-grace", "2")
    yield s
    assert s.p.poll() is None, "the server died"
    s.stop()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_a_record_client_that_stops_reading_does_not_freeze_the_session(strict_server, transport):
    """Client A records every field and starts the run, then stops reading
    (and stays connected). Client B's attach, status, pause and close are
    each answered within the record timeout (3 s here): A's subscription
    ends with an error and the run goes on without it, to the manifest's
    hash. A finds the error when it reads again."""
    c = case("net1_1s")
    man = manifest()["net1_1s"]
    a = strict_server.connect(transport)
    sid = a.request("open", inp_path=c["inp"], settings=c["set"], units="internal")["session"]
    sa = a.subscribe(delivery="record")
    a.send("run")  # and A reads nothing more for now
    time.sleep(0.5)  # A's socket buffers fill; the record ring then holds the engine
    b = strict_server.connect("unix" if transport == "ws" else "ws")
    limit = 3 + 2  # the timeout, and a margin for this shared machine
    t0 = time.time()
    b.request("attach", session=sid)
    st = b.request("status")
    assert time.time() - t0 < limit, time.time() - t0
    assert st["subscriptions"] == [] and st["running"], st  # A's subscription was ended
    t0 = time.time()
    r = b.request("pause")
    assert time.time() - t0 < limit
    assert 0 < r["step"] < man["steps"] and not r["done"]
    # the abandoned subscription did not change the run
    b.request("set_pacing", mode="free")
    rid = b.send("resume")
    r = b.wait(rid)
    assert (r["hash"]["steps"], r["hash"]["run_hash"], r["hash"]["last_code"]) == (
        man["steps"], man["run_hash"], man["last_warning"])
    # A, reading again, gets what was queued, the end of each stream and the error
    a.wait_sub_end(sa)
    assert "--record-timeout" in sa.ended.get("error", ""), sa.ended
    assert 0 < sa.ended["snapshots"] < man["steps"]
    for name, s in sa.streams.items():
        assert s.ended, name
    t0 = time.time()
    b.request("close")
    assert time.time() - t0 < limit
    a.close()
    b.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_a_background_client_records_while_its_program_waits_elsewhere(strict_server, transport):
    """The reviewer's deadlock: one program records on one connection and,
    single-threaded, waits for a pause reply on another. With
    ``background=True`` the recorder keeps reading, so the subscription
    gets every snapshot, none lost to the record timeout."""
    c = case("net1_1s")
    man = manifest()["net1_1s"]
    where = strict_server.where["ws"] if transport == "ws" else "unix:" + strict_server.where["unix"]
    rec = Client.connect(where, background=True)
    sid = rec.request("open", inp_path=c["inp"], settings=c["set"], units="internal")["session"]
    sub = rec.subscribe(fields=["head", "flow"], delivery="record", keep=False)
    ctl = strict_server.connect("unix" if transport == "ws" else "ws")
    ctl.request("attach", session=sid)
    ctl.request("set_pacing", mode="realtime", factor=20000)
    rid = ctl.send("run")
    time.sleep(4)  # this thread does nothing with `rec` meanwhile: its reader thread does
    ctl.request("pause")
    ctl.wait(rid)
    ctl.request("set_pacing", mode="free")
    r = ctl.request("resume")
    assert r["stopped"] == "ended" and r["hash"]["run_hash"] == man["run_hash"]
    rec.wait_sub_end(sub)
    assert "error" not in sub.ended and sub.ended["snapshots"] == man["steps"], sub.ended
    ctl.request("close")
    ctl.close()
    rec.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_an_orphaned_session_pauses_stays_attachable_then_closes(strict_server, transport):
    """The last client leaves a session running at realtime pacing: it
    pauses at the next boundary and stays attachable for the orphan grace
    (2 s here). A new client attaches, finds it paused, resumes it to the
    manifest's hash and leaves; after the grace the session is gone."""
    c = case("net1_1s")
    man = manifest()["net1_1s"]
    a = strict_server.connect(transport)
    sid = a.request("open", inp_path=c["inp"], settings=c["set"])["session"]
    a.request("set_pacing", mode="realtime", factor=20000)
    a.send("run")
    time.sleep(0.5)
    a.close()  # no `close`: the connection just ends
    time.sleep(0.5)
    b = strict_server.connect("unix" if transport == "ws" else "ws")
    assert sid in b.request("sessions")["sessions"]
    r = b.request("attach", session=sid)
    assert not r["running"] and r["paused"] and 0 < r["step"] < man["steps"], r
    st1 = b.request("status")
    time.sleep(0.3)
    assert b.request("status")["step"] == st1["step"], "an orphaned session must not run on"
    b.request("set_pacing", mode="free")
    r = b.request("resume")
    assert (r["hash"]["steps"], r["hash"]["run_hash"]) == (man["steps"], man["run_hash"])
    b.close()
    # within the grace it is still there; after it, gone
    o = strict_server.connect(transport)
    time.sleep(1.0)
    assert sid in o.request("sessions")["sessions"]
    time.sleep(2.0)
    assert sid not in o.request("sessions")["sessions"]
    o.close()


@pytest.mark.parametrize("transport", TRANSPORTS)
def test_commanded_session_log_replays_through_hm_and_the_oracle(server, transport, tmp_path):
    """Commands sent over IPC in metric (immediate and queued ahead by step
    and by time): the session's log, rerun by `hm replay` and by the oracle
    through EN_set*, gives the session's run hash."""
    c = server.connect(transport)
    c.request("open", inp_path="networks/Net1.inp")
    assert c.request("command", line="tank_level 2 35.5")["applied"]
    c.request("command", line="base_demand 13 1 6.3", step=5)
    c.request("command", line="link_setting 9 0.9", t=12 * 3600)
    c.request("command", line="link_status 10 0", step=18)
    c.request("step", n=2)
    assert c.request("command", line="emitter 12 0.5")["applied"]
    r = c.request("run")
    assert r["stopped"] == "ended"
    applied = [e for e in c.events if e["event"] == "command_applied"]
    assert len(applied) == 3 and all(e["code"] == 0 for e in applied)
    steps, run_hash = r["hash"]["steps"], r["hash"]["run_hash"]
    log = c.request("command_log")["log"]
    assert len([x for x in log.splitlines() if x and not x.startswith("#")]) == 5
    f = tmp_path / "session.cmd"
    f.write_text(log)
    out = subprocess.run([HM_BIN, "replay", "--inp", corpus("networks/Net1.inp"), "--commands", str(f)],
                         capture_output=True, text=True, check=True).stdout
    assert f"{steps} steps, run hash {run_hash}" in out, out
    out = subprocess.run([ORACLE, "--inp", "corpus/networks/Net1.inp", "--out", str(tmp_path / "o.eor"),
                          "--commands", str(f)], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    assert f"{steps} steps, run hash {run_hash}" in out, out
    c.request("close")
    c.close()


def test_errors_are_replies_not_disconnects(server):
    c = server.connect("ws")
    for bad, msg in [({"op": "open"}, "inp_text or inp_path"),
                     ({"op": "open", "inp_path": "../results/manifest.json"}, "outside --inp-root"),
                     ({"op": "nonsense"}, "no session"),
                     ({"op": "attach", "session": 999999}, "no session 999999")]:
        rid = c.send(**bad)
        with pytest.raises(ServerError, match=msg):
            c.wait(rid)
    c.t.send_text("not json")
    c.pump()
    assert c.replies.pop(None)["ok"] is False
    c.request("open", inp_text="[JUNCTIONS]\nJ1 x\n")  # EPANET's input error: a session without steps
    r = c.request("status")
    assert r["done"] or r["step"] == 0
    c.request("close")
    c.request("open", inp_path="networks/Net1.inp")
    with pytest.raises(ServerError, match="unknown op"):
        c.request("frobnicate")
    for bad in ["a", None, [1], 0, -1, "1e9999"]:
        with pytest.raises(ServerError, match="pacing factor"):
            c.request("set_pacing", mode="realtime", factor=bad)
    assert c.request("set_pacing", mode="realtime", factor=2.5)["pacing"] == {"mode": "realtime", "factor": 2.5}
    with pytest.raises(ServerError, match="give step or t"):
        c.request("command", line="link_status 10 0", step=3, t=5)
    with pytest.raises(ServerError):
        c.request("command", line="no_such_command 1 2")
    with pytest.raises(ServerError):
        c.request("subscribe", spec={"fields": ["no_such_field"]})
    c.request("close")
    c.close()


def test_pure_python_client_loads_no_compiled_extension(server, tmp_path):
    """The client runs with the standard library and PyArrow only: no
    extension module of its own, no hm package."""
    probe = tmp_path / "probe.py"
    probe.write_text(textwrap.dedent("""
        import sys, os, sysconfig, importlib.util
        sys.path.insert(0, sys.argv[1])
        from hm_client import Client
        c = Client.connect(sys.argv[2])
        c.request("open", inp_path="networks/Net1.inp")
        sub = c.subscribe(fields=["head"], delivery="record")
        r = c.request("run")
        c.wait_sub_end(sub)
        assert len(sub.batches("nodes")) == int(sys.argv[3]), len(sub.batches("nodes"))
        stdlib = os.path.dirname(os.path.realpath(os.__file__))  # the standard library (lib-dynload inside)
        ext = []
        for name, m in list(sys.modules.items()):
            f = getattr(m, "__file__", None) or ""
            if f.endswith((".so", ".pyd", ".dylib")):
                ext.append((name, os.path.realpath(f)))
        bad = [(n, f) for n, f in ext
               if not f.startswith(stdlib) and "/pyarrow/" not in f and "/numpy/" not in f and "/numpy.libs/" not in f]
        assert not bad, bad
        assert "hm" not in sys.modules and importlib.util.find_spec("hm") is None
        client_file = sys.modules["hm_client"].__file__
        assert client_file.endswith(".py"), client_file
        print("ok", len(ext), r["hash"]["run_hash"])
    """))
    out = subprocess.run([sys.executable, str(probe), CLIENTS, server.where["ws"], str(manifest()["net1"]["steps"])], capture_output=True, text=True)
    assert out.returncode == 0, out.stderr
    assert out.stdout.startswith("ok") and manifest()["net1"]["run_hash"] in out.stdout


def test_server_survives_garbage_and_half_open_connections(server):
    import socket
    # an HTTP request that is not an upgrade, a broken frame, a silent socket
    host, port = server.where["ws"][5:].rstrip("/").rsplit(":", 1)
    s = socket.create_connection((host, int(port)))
    s.sendall(b"GET /nothing HTTP/1.1\r\nHost: x\r\n\r\n")
    assert b"404" in s.recv(100)
    s.close()
    u = socket.socket(socket.AF_UNIX)
    u.connect(server.where["unix"])
    u.sendall(struct.pack("<IB", 0xFFFFFFF0, 1))  # too large: dropped
    u.close()
    silent = socket.socket(socket.AF_UNIX)
    silent.connect(server.where["unix"])
    c = server.connect("unix")
    c.request("open", inp_path="networks/Net1.inp")
    assert c.request("run")["stopped"] == "ended"
    c.request("close")
    c.close()
    silent.close()
