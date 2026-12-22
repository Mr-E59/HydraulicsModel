"""A pure-Python client for hm-serve (docs/IPC.md).

Standard library sockets plus PyArrow; no compiled extension of its own.
Transports: WebSocket (``ws://127.0.0.1:PORT/``), Unix socket, and Windows
named pipe (``\\\\.\\pipe\\NAME``, opened as a file).

    from hm_client import Client
    c = Client.connect("ws://127.0.0.1:8765/")
    c.request("open", inp_text=open("Net1.inp").read())
    sub = c.subscribe(fields=["head", "flow"])
    c.request("run_until", t=3600)
    heads = sub.table("nodes")      # a pyarrow.Table of every snapshot so far
    c.request("close")

Replies are matched by id. While waiting for one, the client takes in
everything that arrives before it: events go to ``client.events`` (and
``on_event``), data frames to their :class:`Subscription`.

**Keep reading while you record.** The server sends data frames only as
fast as the client takes them in. With ``delivery: "record"`` the engine
waits for a client that falls behind, and a client that takes no frame
for the server's ``--record-timeout`` (30 s by default) loses the
subscription: it ends with ``sub_end`` and an error, and the run goes on
without it. This client takes frames in only while it waits for something
(``request``, ``wait``, ``wait_event``, ``wait_sub_end``, ``pump``). So a
program that records and also blocks elsewhere (on another connection, a
sleep, user input) should either call :meth:`Client.pump` regularly or
connect with ``background=True``: a thread of the client then reads the
connection all the time, and ``on_batch``/``on_event`` callbacks run on that
thread, so they must not call ``request()`` on their own client (its reply
could only arrive through the thread they block): use another client or a
queue. Display subscriptions never hold the engine.
"""

import base64
import hashlib
import json
import os
import socket
import struct
import threading

import pyarrow as pa

T_JSON, T_DATA = 1, 2
EOS = b"\xff\xff\xff\xff\x00\x00\x00\x00"
TABLES = {0: "steps", 1: "nodes", 2: "links", 3: "tanks", 4: "links_tanks", 5: "pumps", 6: "scalars", 7: "events"}
CATALOG = {100: "nodes", 101: "links", 102: "codes"}
WS_GUID = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


class ServerError(RuntimeError):
    """A request the server refused (``ok: false``)."""


# ---------------------------------------------------------------- transports

class _Stream:
    """Length-prefixed frames over a byte stream (Unix socket, named pipe)."""

    def __init__(self, rfile, wfile, closer, sock=None):
        self.r, self.w, self.closer, self.sock = rfile, wfile, closer, sock

    def send_text(self, s):
        b = s.encode()
        self.w.write(struct.pack("<IB", len(b), T_JSON) + b)
        self.w.flush()

    def recv(self):
        """(is_text, payload) or None at the end."""
        h = _read_exact(self.r, 5)
        if h is None:
            return None
        n, t = struct.unpack("<IB", h)
        p = _read_exact(self.r, n)
        if p is None:
            return None
        return (t == T_JSON, p)

    def close(self):
        self.closer()


class _WebSocket:
    """A minimal RFC 6455 client: masked frames out, fragments joined."""

    def __init__(self, sock, rfile):
        self.sock, self.r = sock, rfile

    @classmethod
    def connect(cls, url, timeout=None):
        assert url.startswith("ws://"), "only ws:// (the server listens on localhost)"
        hostport, _, path = url[5:].partition("/")
        host, _, port = hostport.rpartition(":")
        host = host.strip("[]")
        sock = socket.create_connection((host, int(port)), timeout=timeout)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        key = base64.b64encode(os.urandom(16))
        sock.sendall(
            b"GET /" + path.encode() + b" HTTP/1.1\r\nHost: " + hostport.encode()
            + b"\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: " + key
            + b"\r\nSec-WebSocket-Version: 13\r\n\r\n")
        r = sock.makefile("rb")
        status = r.readline()
        headers = {}
        while True:
            line = r.readline()
            if line in (b"\r\n", b""):
                break
            k, _, v = line.decode().partition(":")
            headers[k.strip().lower()] = v.strip()
        want = base64.b64encode(hashlib.sha1(key + WS_GUID).digest()).decode()
        if b" 101 " not in status or headers.get("sec-websocket-accept") != want:
            raise ConnectionError(f"WebSocket handshake failed: {status!r}")
        return cls(sock, r)

    def _send(self, op, payload):
        n = len(payload)
        h = bytes([0x80 | op])
        if n < 126:
            h += bytes([0x80 | n])
        elif n <= 0xFFFF:
            h += bytes([0x80 | 126]) + struct.pack(">H", n)
        else:
            h += bytes([0x80 | 127]) + struct.pack(">Q", n)
        mask = os.urandom(4)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(h + mask + masked)

    def send_text(self, s):
        self._send(0x1, s.encode())

    def recv(self):
        parts, kind = [], None
        while True:
            h = _read_exact(self.r, 2)
            if h is None:
                return None
            fin, op, n = h[0] & 0x80, h[0] & 0x0F, h[1] & 0x7F
            if n == 126:
                n = struct.unpack(">H", _read_exact(self.r, 2))[0]
            elif n == 127:
                n = struct.unpack(">Q", _read_exact(self.r, 8))[0]
            p = _read_exact(self.r, n) if n else b""
            if p is None:
                return None
            if op == 0x8:
                return None
            if op == 0x9:
                self._send(0xA, p)
                continue
            if op == 0xA:
                continue
            if op in (0x1, 0x2):
                kind = op
            parts.append(p)
            if fin:
                return (kind == 0x1, b"".join(parts))

    def close(self):
        try:
            self._send(0x8, b"")
        except OSError:
            pass
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.sock.close()


def _read_exact(f, n):
    b = f.read(n)
    if not b or len(b) < n:
        return None
    return b


# --------------------------------------------------------------- data frames

class _TableStream:
    """One table's Arrow IPC stream: schema, record batches, end. Messages
    are kept as received and decoded when asked for (all at once, which is
    fast), or one by one if a callback wants each batch as it comes."""

    def __init__(self):
        self.schema = None
        self.raw = []  # the IPC messages as received
        self.ended = False
        self._batches = None
        self._decoded = 0

    def feed(self, msg, keep=True, live=False):
        if keep:
            self.raw.append(msg)
            self._batches = None
        if msg == EOS:
            self.ended = True
            return None
        if self.schema is None or live:
            m = pa.ipc.read_message(pa.py_buffer(msg))
            if m.type == "schema":
                self.schema = pa.ipc.read_schema(m)
                return None
            if m.type == "record batch":
                return pa.ipc.read_record_batch(m, self.schema)
            raise ValueError(f"unexpected IPC message {m.type}")
        return None

    @property
    def batches(self):
        if self._batches is None:
            if self.schema is None or len(self.raw) < 2:
                self._batches = []
            else:
                b = self.ipc_bytes() + (b"" if self.ended else EOS)
                self._batches = list(pa.ipc.open_stream(b))
        return self._batches

    def ipc_bytes(self):
        """The whole stream as bytes (readable with pyarrow.ipc.open_stream)."""
        return b"".join(self.raw)


class Subscription:
    """A subscription's catalog and data, filled in as frames arrive."""

    def __init__(self, sid, tables, delivery, keep=True):
        self.id, self.tables, self.delivery, self.keep = sid, tables, delivery, keep
        self.streams = {}
        self.catalog_streams = {}
        self.ended = None  # the sub_end event, once it came
        self.on_batch = None  # callable(table_name, RecordBatch)

    def _feed(self, table_id, msg):
        if table_id in CATALOG:
            self.catalog_streams.setdefault(CATALOG[table_id], _TableStream()).feed(msg)
            return
        name = TABLES.get(table_id, str(table_id))
        live = self.on_batch is not None
        b = self.streams.setdefault(name, _TableStream()).feed(msg, self.keep, live)
        if b is not None and live:
            self.on_batch(name, b)

    def catalog(self, name):
        s = self.catalog_streams[name]
        return pa.Table.from_batches(s.batches, s.schema)

    def batches(self, name):
        return self.streams[name].batches if name in self.streams else []

    def table(self, name):
        s = self.streams.get(name)
        if s is None or s.schema is None:
            return None
        return pa.Table.from_batches(s.batches, s.schema)


# -------------------------------------------------------------------- client

class Client:
    def __init__(self, transport):
        self.t = transport
        self.next_id = 1
        self.replies = {}
        self.events = []
        self.subs = {}
        self.pending_data = {}  # frames that came before their subscribe reply was read
        self.on_event = None
        self.closed = False
        self._cv = threading.Condition()  # guards everything above in background mode
        self._bg = None

    @classmethod
    def connect(cls, where, timeout=None, background=False):
        """``ws://HOST:PORT/``, ``unix:PATH`` or a path to a Unix socket, or
        ``\\\\.\\pipe\\NAME``. With ``background=True`` a thread reads the
        connection all the time (see the module's note on recording)."""
        c = cls._open(where, timeout)
        if background:
            c.start_background()
        return c

    @classmethod
    def _open(cls, where, timeout):
        if where.startswith("ws://"):
            return cls(_WebSocket.connect(where, timeout))
        if where.startswith("\\\\.\\pipe\\"):
            f = open(where, "r+b", buffering=0)
            return cls(_Stream(f, f, f.close))
        path = where[5:] if where.startswith("unix:") else where
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(timeout)
        s.connect(path)
        r, w = s.makefile("rb"), s.makefile("wb")

        def close():
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            s.close()
        return cls(_Stream(r, w, close, s))

    def start_background(self):
        """Read the connection on a thread of its own from now on; waiting
        calls then only wait. Callbacks run on that thread."""
        if self._bg is not None:
            return
        sock = getattr(self.t, "sock", None)
        if sock is not None:
            sock.settimeout(None)  # the reader blocks; a timeout would cut a frame

        def loop():
            while True:
                try:
                    m = self.t.recv()
                except (OSError, ValueError):
                    m = None
                with self._cv:
                    if m is None:
                        self.closed = True
                    else:
                        self._take(m)
                    self._cv.notify_all()
                if m is None:
                    return

        self._bg = threading.Thread(target=loop, name="hm_client-reader", daemon=True)
        self._bg.start()

    # -- messages
    def send(self, op, **kw):
        """Send a request; return its id (the reply comes later: :meth:`wait`)."""
        rid = self.next_id
        self.next_id += 1
        kw.update(op=op, id=rid)
        self.t.send_text(json.dumps(kw))
        return rid

    def wait(self, rid):
        """The reply to request ``rid``; raises :class:`ServerError` if refused."""
        while rid not in self.replies:
            if not self.pump():
                raise ConnectionError("the server closed the connection")
        r = self.replies.pop(rid)
        if not r.get("ok"):
            raise ServerError(r.get("error"))
        return r

    def request(self, op, **kw):
        return self.wait(self.send(op, **kw))

    def pump(self, timeout=0.05):
        """Take in one message; False once the connection has ended. In
        background mode, wait (up to ``timeout``) for the reader thread to
        take in more instead."""
        if self._bg is not None:
            with self._cv:
                if not self.closed:
                    self._cv.wait(timeout)
                return not self.closed
        m = self.t.recv()
        if m is None:
            self.closed = True
            return False
        self._take(m)
        return True

    def _take(self, m):
        is_text, p = m
        if is_text:
            v = json.loads(p)
            if "event" in v:
                self.events.append(v)
                if v["event"] == "sub_end" and v["sub"] in self.subs:
                    self.subs[v["sub"]].ended = v
                if self.on_event is not None:
                    self.on_event(v)
            else:
                self.replies[v.get("id")] = v
        else:
            sid, table = struct.unpack_from("<IB", p)
            msg = p[5:]
            sub = self.subs.get(sid)
            if sub is None:
                self.pending_data.setdefault(sid, []).append((table, msg))
            else:
                sub._feed(table, msg)

    def wait_event(self, name, pred=lambda e: True):
        """The first event ``name`` (already received or next) matching ``pred``."""
        i = 0
        while True:
            while i < len(self.events):
                e = self.events[i]
                i += 1
                if e["event"] == name and pred(e):
                    self.events.remove(e)
                    return e
            if not self.pump():
                raise ConnectionError("the server closed the connection")

    # -- conveniences
    def subscribe(self, keep=True, on_batch=None, **spec):
        """Subscribe (spec keys as in docs/BINDINGS.md); returns a
        :class:`Subscription`. ``on_batch(table, RecordBatch)`` is called for
        each table of each snapshot as it arrives; with ``keep=False`` nothing
        is kept, so memory stays flat however long the run."""
        r = self.request("subscribe", spec=spec)
        sub = Subscription(r["sub"], r["tables"], r["delivery"], keep)
        sub.on_batch = on_batch
        with self._cv:
            self.subs[sub.id] = sub
            for table, msg in self.pending_data.pop(sub.id, []):
                sub._feed(table, msg)
        # the catalog streams come right after the reply
        while not (len(sub.catalog_streams) == len(CATALOG) and all(s.ended for s in sub.catalog_streams.values())):
            if not self.pump():
                raise ConnectionError("the server closed the connection")
        return sub

    def unsubscribe(self, sub):
        """End a subscription; returns once its last frame has arrived."""
        self.request("unsubscribe", sub=sub.id)
        while sub.ended is None:
            if not self.pump():
                break
        return sub

    def wait_sub_end(self, sub):
        while sub.ended is None:
            if not self.pump():
                raise ConnectionError("the server closed the connection")
        return sub

    def save_state(self):
        return base64.b64decode(self.request("save_state")["state"])

    def restore_state(self, blob):
        return self.request("restore_state", state=base64.b64encode(blob).decode())

    def close(self):
        self.t.close()
