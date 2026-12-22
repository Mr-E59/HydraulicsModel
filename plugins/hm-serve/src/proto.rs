//! Messages and frames (docs/IPC.md).
//!
//! - **Control:** JSON objects. A request has `op` and an optional `id`;
//!   its reply has the same `id` and `ok`; events have `event`.
//! - **Data:** `[u32 LE subscription][u8 table][one Arrow IPC message]`.
//!   A stream's frames, concatenated, are a valid Arrow IPC stream (schema,
//!   record batches, end-of-stream marker).
//! - **On byte-stream transports** (Unix socket, named pipe) every message
//!   is framed as `[u32 LE length][u8 type][payload]`, type 1 = JSON text,
//!   2 = data. WebSocket uses its text and binary messages.

use arrow_array::RecordBatch;
use arrow_ipc::writer::StreamWriter;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Table ids in data frames. Element tables follow the C API's names; the
/// catalog tables come once, right after the subscribe reply.
pub const TABLES: [(u8, &str); 8] = [
    (0, "steps"),
    (1, "nodes"),
    (2, "links"),
    (3, "tanks"),
    (4, "links_tanks"),
    (5, "pumps"),
    (6, "scalars"),
    (7, "events"),
];
pub const CATALOG: [(u8, &str); 3] = [(100, "nodes"), (101, "links"), (102, "codes")];

/// The id of a table name.
pub fn table_id(name: &str) -> Option<u8> {
    TABLES.iter().find(|(_, n)| *n == name).map(|(i, _)| *i)
}

/// Messages in flight for one subscription (one message = the frames of
/// one snapshot): the reader waits while the count is at its limit; the
/// writer counts them down as they leave (or are dropped for a dead
/// client).
#[derive(Default)]
pub struct InFlight {
    /// (messages in flight, messages that have left so far)
    n: Mutex<(usize, u64)>,
    cv: Condvar,
}

impl InFlight {
    pub fn add(&self, k: usize) {
        self.n.lock().unwrap_or_else(|e| e.into_inner()).0 += k;
    }
    pub fn done(&self) {
        let mut n = self.n.lock().unwrap_or_else(|e| e.into_inner());
        n.0 = n.0.saturating_sub(1);
        n.1 += 1;
        self.cv.notify_all();
    }
    /// Wait until fewer than `limit` messages are in flight, or `stop`.
    /// With `patience`, give up (`false`) once no message has left for
    /// that long: the client has stopped taking frames.
    pub fn wait_below(&self, limit: usize, stop: &AtomicBool, patience: Option<Duration>) -> bool {
        let mut n = self.n.lock().unwrap_or_else(|e| e.into_inner());
        let (mut seen, mut since) = (n.1, Instant::now());
        while n.0 >= limit && !stop.load(Ordering::Acquire) {
            if n.1 != seen {
                (seen, since) = (n.1, Instant::now());
            } else if patience.is_some_and(|p| since.elapsed() >= p) {
                return false;
            }
            n = self.cv.wait_timeout(n, Duration::from_millis(20)).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
}

/// Data frames on their way out (one snapshot's tables, or the catalog):
/// counted down in their subscription's [`InFlight`] when dropped (sent, or
/// discarded for a dead client). One message per snapshot keeps the
/// writer's wake-ups to one per snapshot.
pub struct Frame {
    pub frames: Vec<Vec<u8>>,
    inflight: Arc<InFlight>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        self.inflight.done();
    }
}

/// An outgoing message.
pub enum Out {
    Json(String),
    Data(Frame),
    /// A WebSocket pong (the payload of the ping).
    Pong(Vec<u8>),
    /// Close the connection (WebSocket close frame, then shutdown).
    Close,
}

/// A connected client: its outgoing queue (never blocks: backpressure is
/// per subscription, through [`InFlight`]).
pub struct Client {
    pub id: u32,
    pub tx: Sender<Out>,
    pub dead: Arc<AtomicBool>,
}

impl Client {
    /// Send a JSON message (dropped if the client is gone).
    pub fn send(&self, v: Value) {
        if !self.dead.load(Ordering::Acquire) {
            let _ = self.tx.send(Out::Json(v.to_string()));
        }
    }

    /// Send data frames as one message counted in `inflight`.
    pub fn send_data(&self, frames: Vec<Vec<u8>>, inflight: &Arc<InFlight>) {
        if self.dead.load(Ordering::Acquire) || frames.is_empty() {
            return;
        }
        inflight.add(1);
        // a failed send drops the message, which counts it down
        let _ = self.tx.send(Out::Data(Frame { frames, inflight: inflight.clone() }));
    }

    /// Reply to a request.
    pub fn reply(&self, id: &Value, ok: Result<Value, String>) {
        let v = match ok {
            Ok(mut v) => {
                v["id"] = id.clone();
                v["ok"] = json!(true);
                v
            }
            Err(e) => json!({"id": id, "ok": false, "error": e}),
        };
        self.send(v);
    }
}

/// A data frame.
pub fn data_frame(sub: u32, table: u8, ipc: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(5 + ipc.len());
    f.extend_from_slice(&sub.to_le_bytes());
    f.push(table);
    f.extend_from_slice(ipc);
    f
}

/// One table's Arrow IPC stream, message by message.
pub struct IpcOut {
    w: StreamWriter<Vec<u8>>,
}

impl IpcOut {
    /// Start a stream: returns it and its schema message.
    pub fn start(b: &RecordBatch) -> Result<(IpcOut, Vec<u8>), String> {
        let mut w = StreamWriter::try_new(Vec::new(), &b.schema()).map_err(|e| e.to_string())?;
        let schema = std::mem::take(w.get_mut());
        Ok((IpcOut { w }, schema))
    }

    /// The record batch message of `b`.
    pub fn batch(&mut self, b: &RecordBatch) -> Result<Vec<u8>, String> {
        self.w.write(b).map_err(|e| e.to_string())?;
        Ok(std::mem::take(self.w.get_mut()))
    }

    /// The end-of-stream marker.
    pub fn end(mut self) -> Vec<u8> {
        let _ = self.w.finish();
        std::mem::take(self.w.get_mut())
    }
}

/// A whole stream of one batch (schema, batch, end): the catalog tables.
pub fn whole_stream(b: &RecordBatch) -> Result<Vec<Vec<u8>>, String> {
    let (mut s, schema) = IpcOut::start(b)?;
    let batch = s.batch(b)?;
    Ok(vec![schema, batch, s.end()])
}

/// Message types on byte-stream transports.
pub const T_JSON: u8 = 1;
pub const T_DATA: u8 = 2;

/// The largest control message or WebSocket message accepted (and the
/// largest frame a byte-stream transport reads).
pub const MAX_MESSAGE: usize = 64 << 20;

/// Read one framed message; `None` at a clean end of stream. A frame that
/// claims more than [`MAX_MESSAGE`] bytes is refused before anything is
/// allocated for it.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut h = [0u8; 5];
    match r.read_exact(&mut h) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(h[..4].try_into().unwrap()) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut b = vec![0u8; len];
    r.read_exact(&mut b)?;
    Ok(Some((h[4], b)))
}

/// Write one framed message.
pub fn write_frame(w: &mut impl Write, t: u8, payload: &[u8]) -> io::Result<()> {
    let mut h = [0u8; 5];
    h[..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    h[4] = t;
    w.write_all(&h)?;
    w.write_all(payload)
}
