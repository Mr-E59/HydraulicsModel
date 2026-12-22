//! The session registry and the transport-independent part of a
//! connection: parse control messages, open or attach a session, forward
//! the rest to its engine thread.

use crate::engine::{self, Req};
use crate::proto::{Client, Out};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The protocol version in `hello` (docs/IPC.md).
pub const PROTOCOL: u32 = 1;

/// Shared by every connection.
pub struct Server {
    sessions: Mutex<BTreeMap<u32, SessionTx>>,
    next_session: AtomicU32,
    next_client: AtomicU32,
    /// Subscription ids are unique across sessions, so that a connection
    /// that closes one session and opens another never sees one id twice.
    pub next_sub: AtomicU32,
    /// `open {inp_path}` reads only below this directory (none: refused).
    pub inp_root: Option<PathBuf>,
    /// Directories served over plain HTTP on the WebSocket port.
    pub static_dirs: Vec<PathBuf>,
    /// How long a record subscription waits for a client that takes no
    /// frame before it ends (`None`: as long as it takes).
    pub record_timeout: Option<Duration>,
    /// How long a session without clients stays attachable (paused).
    pub orphan_grace: Duration,
}

impl Server {
    pub fn new(
        inp_root: Option<PathBuf>,
        static_dirs: Vec<PathBuf>,
        record_timeout: Option<Duration>,
        orphan_grace: Duration,
    ) -> Arc<Server> {
        Arc::new(Server {
            sessions: Mutex::new(BTreeMap::new()),
            next_session: AtomicU32::new(1),
            next_client: AtomicU32::new(1),
            next_sub: AtomicU32::new(1),
            inp_root: inp_root.map(|r| r.canonicalize().unwrap_or(r)),
            static_dirs,
            record_timeout,
            orphan_grace,
        })
    }

    pub fn remove_session(&self, id: u32) {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }

    fn session(&self, id: u32) -> Option<SessionTx> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
    }

    /// An `.inp` file below `--inp-root`.
    pub fn read_inp(&self, p: &str) -> Result<Vec<u8>, String> {
        let root = self.inp_root.as_ref().ok_or("inp_path is refused: the server has no --inp-root (send inp_text)")?;
        let full = root.join(p).canonicalize().map_err(|e| format!("inp_path {p:?}: {e}"))?;
        if !full.starts_with(root) {
            return Err(format!("inp_path {p:?} is outside --inp-root"));
        }
        std::fs::read(&full).map_err(|e| format!("inp_path {p:?}: {e}"))
    }
}

/// The way into a session's engine thread. Requests go in only while the
/// session is open: the engine closes it (under the same lock) before it
/// answers what is left in its queue, so no request is ever lost unanswered.
#[derive(Clone)]
pub struct SessionTx {
    tx: Sender<Req>,
    open: Arc<Mutex<bool>>,
}

impl SessionTx {
    pub fn new() -> (SessionTx, Receiver<Req>, Arc<Mutex<bool>>) {
        let (tx, rx) = channel();
        let open = Arc::new(Mutex::new(true));
        (SessionTx { tx, open: open.clone() }, rx, open)
    }

    /// Queue a request; gives it back if the session has closed.
    fn send(&self, r: Req) -> Result<(), Req> {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if !*open {
            return Err(r);
        }
        self.tx.send(r).map_err(|e| e.0)
    }
}

/// One client connection, whatever the transport. The transport calls
/// [`Conn::on_text`] for each control message and [`Conn::on_close`] once,
/// and writes out what the returned receiver yields.
pub struct Conn {
    server: Arc<Server>,
    pub client: Arc<Client>,
    session: Option<(u32, SessionTx)>,
    closed: bool,
}

impl Conn {
    pub fn new(server: &Arc<Server>) -> (Conn, Receiver<Out>) {
        let (tx, rx) = channel();
        let id = server.next_client.fetch_add(1, Ordering::Relaxed);
        let client = Arc::new(Client { id, tx, dead: Arc::new(AtomicBool::new(false)) });
        (Conn { server: server.clone(), client, session: None, closed: false }, rx)
    }

    /// A control message (a JSON object).
    pub fn on_text(&mut self, text: &str) {
        let v: Value = match serde_json::from_str(text) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => return self.client.reply(&Value::Null, Err("a request is a JSON object".into())),
            Err(e) => return self.client.reply(&Value::Null, Err(format!("not JSON: {e}"))),
        };
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let op = v.get("op").and_then(Value::as_str).unwrap_or("");
        match op {
            "hello" => self.client.reply(
                &id,
                Ok(json!({"server": "hm-serve", "protocol": PROTOCOL, "engine": crate::capi::version(), "client": self.client.id})),
            ),
            "sessions" => {
                let ids: Vec<u32> = self.server.sessions.lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
                self.client.reply(&id, Ok(json!({"sessions": ids})));
            }
            "open" | "attach" if self.has_session() => {
                self.client.reply(&id, Err("this connection already has a session: close it first (or use another connection)".into()))
            }
            "open" => {
                let sid = self.server.next_session.fetch_add(1, Ordering::Relaxed);
                let (tx, rx, open) = SessionTx::new();
                self.server.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(sid, tx.clone());
                let (server, client) = (self.server.clone(), self.client.clone());
                // wait for the open's outcome: this connection has the
                // session only if it opened
                let (ready, opened) = sync_channel(1);
                let spawned = std::thread::Builder::new()
                    .name(format!("hm-serve-session{sid}"))
                    .spawn(move || engine::run(server, sid, client, v, rx, open, ready));
                match spawned {
                    Ok(_) => {
                        if opened.recv() == Ok(true) {
                            self.session = Some((sid, tx));
                        }
                    }
                    Err(e) => {
                        self.server.remove_session(sid);
                        self.client.reply(&id, Err(format!("cannot start the session: {e}")));
                    }
                }
            }
            "attach" => {
                let sid = v.get("session").and_then(Value::as_u64).unwrap_or(0) as u32;
                match self.server.session(sid) {
                    Some(tx) if tx.send(Req::Attach(self.client.clone(), v.clone())).is_ok() => self.session = Some((sid, tx)),
                    _ => self.client.reply(&id, Err(format!("no session {sid}"))),
                }
            }
            _ => match &self.session {
                Some((_, tx)) => {
                    let close = op == "close";
                    if tx.send(Req::Msg(self.client.clone(), v)).is_err() {
                        self.session = None;
                        self.client.reply(&id, Err("no session: the session has closed".into()));
                    } else if close {
                        self.session = None;
                    }
                }
                None => self.client.reply(&id, Err("no session: open or attach first".into())),
            },
        }
    }

    fn has_session(&mut self) -> bool {
        // a session that closed itself (or failed to open) no longer counts
        if let Some((sid, _)) = &self.session
            && self.server.session(*sid).is_none()
        {
            self.session = None;
        }
        self.session.is_some()
    }

    /// The connection ended (or failed): nothing more is sent to it, and
    /// its session forgets it.
    pub fn on_close(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        self.client.dead.store(true, Ordering::Release);
        if let Some((_, tx)) = self.session.take() {
            let _ = tx.send(Req::Gone(self.client.id));
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.on_close();
    }
}
