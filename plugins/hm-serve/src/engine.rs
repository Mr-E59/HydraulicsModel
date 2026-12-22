//! The engine thread: one per session. It owns the `hm_session` (the C
//! API's one-thread rule), serves requests between steps, applies queued
//! commands at their step, paces the run and owns the subscriptions.

use crate::capi::{Session, Sub};
use crate::proto::Client;
use crate::reader::{self, Reader};
use crate::server::Server;
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A request for an engine thread.
pub enum Req {
    /// A client's control message.
    Msg(Arc<Client>, Value),
    /// A second client joins (`attach`).
    Attach(Arc<Client>, Value),
    /// A client's connection ended.
    Gone(u32),
}

/// What the session is doing.
enum Goal {
    /// `step {n}`: `left` steps to go.
    Steps { left: u64, ran: u64, engine: Duration, client: Arc<Client>, id: Value },
    /// `run` / `run_until {t}`.
    Run { until: Option<i64>, client: Arc<Client>, id: Value },
}

#[derive(Clone, Copy, PartialEq)]
enum Pacing {
    Free,
    Realtime(f64),
    Step,
}

impl Pacing {
    fn json(self) -> Value {
        match self {
            Pacing::Free => json!({"mode": "free"}),
            Pacing::Realtime(k) => json!({"mode": "realtime", "factor": k}),
            Pacing::Step => json!({"mode": "step"}),
        }
    }
}

/// A paused goal.
enum Resumable {
    Steps(u64),
    Run(Option<i64>),
}

/// When a queued command applies.
enum At {
    Step(u64),
    Time(i64),
}

struct Queued {
    qid: u64,
    at: At,
    line: String,
    client: Arc<Client>,
}

struct SubEntry {
    sub: Sub,
    reader: Reader,
    client: u32,
    record: bool,
}

struct Engine {
    id: u32,
    s: Session,
    track_hash: bool,
    clients: Vec<Arc<Client>>,
    subs: BTreeMap<u32, SubEntry>,
    server: Arc<Server>,
    queue: Vec<Queued>,
    next_qid: u64,
    goal: Option<Goal>,
    /// What `resume` continues: the goal `pause` stopped.
    paused: Option<Resumable>,
    pacing: Pacing,
    /// Realtime pacing's origin: wall clock and simulation time.
    origin: Option<(Instant, i64)>,
    /// Since when the session has had no client (see `serve`).
    orphan_since: Option<Instant>,
    closing: bool,
}

/// Open a session from an `open` request (telling `ready` whether it
/// opened) and serve it until it closes.
pub fn run(
    server: Arc<Server>,
    id: u32,
    client: Arc<Client>,
    req: Value,
    rx: Receiver<Req>,
    open_flag: Arc<Mutex<bool>>,
    ready: SyncSender<bool>,
) {
    let rid = req.get("id").cloned().unwrap_or(Value::Null);
    match open(&server, id, &client, &req) {
        Ok(mut e) => {
            client.reply(
                &rid,
                Ok(e.state(json!({"session": id, "open_error": match e.s.open_error() {
                    0 => Value::Null,
                    c => json!(c),
                }}))),
            );
            let _ = ready.send(true);
            e.serve(&rx);
            e.shutdown();
        }
        Err(err) => {
            client.reply(&rid, Err(err));
            let _ = ready.send(false);
        }
    }
    server.remove_session(id);
    // closed: nothing more comes in; answer what is still queued
    let mut open = open_flag.lock().unwrap_or_else(|e| e.into_inner());
    *open = false;
    while let Ok(r) = rx.try_recv() {
        if let Req::Msg(c, v) | Req::Attach(c, v) = r {
            c.reply(v.get("id").unwrap_or(&Value::Null), Err("no session: the session has closed".into()));
        }
    }
    drop(open);
}

fn open(server: &Arc<Server>, id: u32, client: &Arc<Client>, req: &Value) -> Result<Engine, String> {
    let inp = match (req.get("inp_text"), req.get("inp_path")) {
        (Some(Value::String(t)), None) => t.clone().into_bytes(),
        (None, Some(Value::String(p))) => server.read_inp(p)?,
        _ => return Err("open needs inp_text or inp_path (one of them, a string)".into()),
    };
    let settings: Vec<String> = match req.get("settings") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or("settings: KEY=VALUE strings"))
            .collect::<Result<_, _>>()?,
        _ => return Err("settings: a list of KEY=VALUE strings".into()),
    };
    let mode = match req.get("mode").and_then(Value::as_str).unwrap_or("d0") {
        "d0" => 0,
        "portable" => 1,
        m => return Err(format!("mode {m:?}: d0 or portable")),
    };
    let track_hash = req.get("track_hash").and_then(Value::as_bool).unwrap_or(true);
    let s = Session::open(&inp, &settings, mode, track_hash)?;
    if let Some(u) = req.get("units").and_then(Value::as_str) {
        s.set_units(u, req.get("flow_units").and_then(Value::as_str))?;
    } else if let Some(f) = req.get("flow_units").and_then(Value::as_str) {
        s.set_units("metric", Some(f))?;
    }
    let mut e = Engine {
        id,
        s,
        track_hash,
        clients: vec![client.clone()],
        subs: BTreeMap::new(),
        server: server.clone(),
        queue: vec![],
        next_qid: 1,
        goal: None,
        paused: None,
        pacing: Pacing::Free,
        origin: None,
        orphan_since: None,
        closing: false,
    };
    if let Some(p) = req.get("pacing") {
        e.pacing = pacing(p)?;
    }
    Ok(e)
}

fn pacing(p: &Value) -> Result<Pacing, String> {
    match p.get("mode").and_then(Value::as_str) {
        Some("free") => Ok(Pacing::Free),
        Some("step") => Ok(Pacing::Step),
        Some("realtime") => {
            let k = match p.get("factor") {
                None => 1.0,
                Some(f) => f.as_f64().ok_or("pacing factor: a number > 0")?,
            };
            if k.is_finite() && k > 0.0 { Ok(Pacing::Realtime(k)) } else { Err("pacing factor: a number > 0".into()) }
        }
        _ => Err("pacing mode: free, realtime (with factor) or step".into()),
    }
}

fn hex(h: u64) -> String {
    format!("{h:016x}")
}

impl Engine {
    /// The session's position, merged into `v`.
    fn state(&self, mut v: Value) -> Value {
        v["step"] = json!(self.s.step_index());
        v["t"] = json!(self.s.time());
        v["done"] = json!(self.s.is_done());
        v
    }

    fn broadcast(&self, v: &Value) {
        for c in &self.clients {
            c.send(v.clone());
        }
    }

    fn serve(&mut self, rx: &Receiver<Req>) {
        loop {
            if self.closing {
                return;
            }
            self.reap();
            if self.clients.is_empty() {
                // orphaned: pause at this boundary, stay attachable for the
                // grace period (--orphan-grace), then close
                if self.goal.is_some() {
                    self.stop("paused", None);
                }
                let since = *self.orphan_since.get_or_insert_with(Instant::now);
                let left = self.server.orphan_grace.saturating_sub(since.elapsed());
                if left.is_zero() {
                    return;
                }
                match rx.recv_timeout(left) {
                    Ok(r) => self.handle(r),
                    Err(_) => return,
                }
                continue;
            }
            self.orphan_since = None;
            if self.goal.is_none() {
                match rx.recv() {
                    Ok(r) => self.handle(r),
                    Err(_) => return,
                }
                continue;
            }
            // running: take what came in, then one step
            while let Ok(r) = rx.try_recv() {
                self.handle(r);
                if self.closing {
                    return;
                }
            }
            if self.goal.is_none() {
                continue;
            }
            if let Some(wait) = self.pace_wait() {
                match rx.recv_timeout(wait.min(Duration::from_millis(50))) {
                    Ok(r) => self.handle(r),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                continue;
            }
            self.advance();
        }
    }

    /// How long realtime pacing must still wait before the next step.
    fn pace_wait(&mut self) -> Option<Duration> {
        let Pacing::Realtime(k) = self.pacing else { return None };
        let t = self.s.time();
        let (w0, t0) = *self.origin.get_or_insert((Instant::now(), t));
        let due = w0 + Duration::from_secs_f64(((t - t0) as f64 / k).max(0.0));
        let now = Instant::now();
        (due > now).then(|| due - now)
    }

    /// One step of the current goal, with the boundary's commands first.
    fn advance(&mut self) {
        self.apply_due();
        // a goal reached at this boundary
        let reached = match &self.goal {
            Some(Goal::Steps { left, .. }) => *left == 0,
            Some(Goal::Run { until: Some(u), .. }) => self.s.time() >= *u,
            _ => false,
        };
        if reached || self.s.is_done() {
            let why = if self.s.is_done() {
                "ended"
            } else if matches!(self.goal, Some(Goal::Steps { .. })) {
                "steps"
            } else {
                "until"
            };
            self.stop(why, None);
            return;
        }
        let t0 = Instant::now();
        let r = self.s.step();
        let dt = t0.elapsed();
        if let Some(Goal::Steps { left, ran, engine, .. }) = &mut self.goal {
            *engine += dt;
            if matches!(r, Ok(true)) {
                *left -= 1;
                *ran += 1;
            }
        }
        while let Some(w) = self.s.warning() {
            self.broadcast(&json!({"event": "warning", "message": w}));
        }
        match r {
            Err(e) => self.stop("error", Some(e)),
            Ok(false) => self.stop("ended", None),
            Ok(true) if self.s.is_done() => self.stop("ended", None),
            Ok(true) => {}
        }
    }

    /// End the current goal: reply to its request and tell every client.
    fn stop(&mut self, why: &str, error: Option<String>) {
        let ended = self.s.is_done();
        if ended {
            self.finish_streams();
        }
        let Some(goal) = self.goal.take() else { return };
        self.origin = None;
        self.paused = match (&goal, why) {
            (Goal::Steps { left, .. }, "paused") => Some(Resumable::Steps(*left)),
            (Goal::Run { until, .. }, "paused") => Some(Resumable::Run(*until)),
            _ => None,
        };
        let mut v = self.state(json!({"stopped": why}));
        if let Some(e) = &error {
            v["error"] = json!(e);
        }
        if ended {
            v["hash"] = self.hash_json();
        }
        let (client, id) = match goal {
            Goal::Steps { ran, engine, client, id, .. } => {
                v["steps_run"] = json!(ran);
                v["engine_s"] = json!(engine.as_secs_f64());
                (client, id)
            }
            Goal::Run { client, id, .. } => (client, id),
        };
        match &error {
            Some(e) => client.reply(&id, Err(e.clone())),
            None => client.reply(&id, Ok(v.clone())),
        }
        v["event"] = json!("stopped");
        self.broadcast(&v);
    }

    /// Free the subscriptions whose reader gave up on its client (record
    /// timeout): the reader has already sent `sub_end` with the error.
    fn reap(&mut self) {
        let gone: Vec<u32> =
            self.subs.iter().filter(|(_, e)| e.reader.abandoned.load(Ordering::Acquire)).map(|(k, _)| *k).collect();
        for k in gone {
            if let Some(e) = self.subs.remove(&k) {
                self.end_sub(e);
            }
        }
    }

    /// The run is over: every stream has ended; wait until each reader
    /// has queued what was left (so `stopped` follows the last frame),
    /// then free the subscriptions.
    fn finish_streams(&mut self) {
        for (_, e) in std::mem::take(&mut self.subs) {
            // a record reader delivers everything; a display reader takes
            // what is ready and ends, so a display client that has stopped
            // reading cannot hold the end of the run
            if !e.record {
                e.reader.stop.store(true, Ordering::Release);
            }
            let _ = e.reader.thread.join();
            self.s.unsubscribe(e.sub);
        }
    }

    fn hash_json(&self) -> Value {
        if !self.track_hash {
            return Value::Null;
        }
        match self.s.run_hash() {
            Ok((n, h, l)) => json!({"steps": n, "run_hash": hex(h), "last_code": l}),
            Err(_) => Value::Null,
        }
    }

    /// Apply the queued commands due at this boundary, in queue order.
    fn apply_due(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let (step, t) = (self.s.step_index(), self.s.time());
        let due: Vec<Queued>;
        (due, self.queue) = std::mem::take(&mut self.queue).into_iter().partition(|q| match q.at {
            At::Step(k) => k <= step,
            At::Time(x) => x <= t,
        });
        for q in due {
            let r = self.s.command(&q.line, q.client.id);
            let mut v = json!({"event": "command_applied", "qid": q.qid, "line": q.line, "step": step, "t": t});
            match r {
                Ok(code) => v["code"] = json!(code),
                Err(e) => v["error"] = json!(e),
            }
            q.client.send(v);
        }
    }

    fn handle(&mut self, r: Req) {
        self.reap();
        match r {
            Req::Gone(cid) => self.client_gone(cid),
            Req::Attach(c, v) => {
                let id = v.get("id").cloned().unwrap_or(Value::Null);
                self.clients.push(c.clone());
                let st = self.state(
                    json!({"session": self.id, "running": self.goal.is_some(), "paused": self.paused.is_some()}),
                );
                c.reply(&id, Ok(st));
            }
            Req::Msg(c, v) => {
                let id = v.get("id").cloned().unwrap_or(Value::Null);
                let op = v.get("op").and_then(Value::as_str).unwrap_or("").to_owned();
                if let Some(r) = self.op(&op, &c, &id, &v) {
                    c.reply(&id, r);
                }
            }
        }
    }

    /// One request; `None` if the reply comes later (step, run).
    fn op(&mut self, op: &str, c: &Arc<Client>, id: &Value, v: &Value) -> Option<Result<Value, String>> {
        let busy = || Err::<Value, String>("the session is running: pause it first".into());
        Some(match op {
            "step" | "run" | "run_until" => {
                if self.goal.is_some() {
                    return Some(busy());
                }
                if self.s.is_done() {
                    return Some(Ok(self.state(json!({"stopped": "ended", "steps_run": 0, "engine_s": 0.0, "hash": self.hash_json()}))));
                }
                self.goal = Some(match op {
                    "step" => {
                        let n = v.get("n").map_or(Some(1), Value::as_u64);
                        match n {
                            Some(n) => Goal::Steps { left: n, ran: 0, engine: Duration::ZERO, client: c.clone(), id: id.clone() },
                            None => return Some(Err("step: n must be a whole number >= 0".into())),
                        }
                    }
                    _ if self.pacing == Pacing::Step => return Some(Err("pacing is step: advance with step {n}".into())),
                    "run" => Goal::Run { until: None, client: c.clone(), id: id.clone() },
                    _ => match v.get("t").and_then(Value::as_i64) {
                        Some(t) => Goal::Run { until: Some(t), client: c.clone(), id: id.clone() },
                        None => return Some(Err("run_until: t (seconds) is required".into())),
                    },
                });
                return None;
            }
            "pause" => {
                if self.goal.is_some() {
                    self.stop("paused", None);
                }
                Ok(self.state(json!({})))
            }
            "resume" => {
                // continue what pause stopped; the reply comes when it stops again
                if self.goal.is_some() {
                    return Some(busy());
                }
                self.goal = Some(match self.paused.take() {
                    Some(Resumable::Steps(left)) => Goal::Steps { left, ran: 0, engine: Duration::ZERO, client: c.clone(), id: id.clone() },
                    Some(Resumable::Run(_)) if self.pacing == Pacing::Step => {
                        return Some(Err("pacing is step: advance with step {n}".into()));
                    }
                    Some(Resumable::Run(until)) => Goal::Run { until, client: c.clone(), id: id.clone() },
                    None => return Some(Err("nothing to resume: no run was paused".into())),
                });
                return None;
            }
            "set_pacing" => match pacing(v) {
                Ok(p) => {
                    if p == Pacing::Step && matches!(self.goal, Some(Goal::Run { .. })) {
                        self.stop("paused", None);
                    }
                    self.pacing = p;
                    self.origin = None;
                    Ok(json!({"pacing": p.json()}))
                }
                Err(e) => Err(e),
            },
            "status" => Ok(self.state(json!({
                "session": self.id,
                "running": self.goal.is_some(),
                "paused": self.paused.is_some(),
                "pacing": self.pacing.json(),
                "clients": self.clients.len(),
                "subscriptions": self.subs.iter().map(|(k, e)| json!({"sub": k, "client": e.client})).collect::<Vec<_>>(),
                "queued": self.queue.iter().map(|q| q.qid).collect::<Vec<_>>(),
                "hash": self.hash_json(),
            }))),
            "subscribe" => return self.subscribe(c, v),
            "unsubscribe" => match v.get("sub").and_then(Value::as_u64) {
                Some(k) => match self.subs.remove(&(k as u32)) {
                    Some(e) => {
                        self.end_sub(e);
                        Ok(json!({"sub": k}))
                    }
                    None => Err(format!("no subscription {k}")),
                },
                None => Err("unsubscribe: sub is required".into()),
            },
            "command" => self.command(c, v),
            "cancel_command" => match v.get("qid").and_then(Value::as_u64) {
                Some(q) => {
                    let n = self.queue.len();
                    self.queue.retain(|x| x.qid != q);
                    if self.queue.len() < n { Ok(json!({"qid": q})) } else { Err(format!("no queued command {q}")) }
                }
                None => Err("cancel_command: qid is required".into()),
            },
            "command_log" => self.s.command_log().map(|l| json!({"log": l})),
            "save_state" => {
                if self.goal.is_some() {
                    return Some(busy());
                }
                self.s.save_state().map(|b| self.state(json!({"state": base64::engine::general_purpose::STANDARD.encode(b)})))
            }
            "restore_state" => {
                if self.goal.is_some() {
                    return Some(busy());
                }
                let blob = match v.get("state").and_then(Value::as_str).map(|s| base64::engine::general_purpose::STANDARD.decode(s)) {
                    Some(Ok(b)) => b,
                    _ => return Some(Err("restore_state: state (base64) is required".into())),
                };
                self.s.restore_state(&blob).map(|()| self.state(json!({})))
            }
            "close" => {
                if self.goal.is_some() {
                    self.stop("closed", None);
                }
                self.closing = true;
                let ev = json!({"event": "closed", "session": self.id});
                for o in self.clients.iter().filter(|o| o.id != c.id) {
                    o.send(ev.clone());
                }
                Ok(json!({"session": self.id}))
            }
            "" => Err("a request needs op".into()),
            _ => Err(format!("unknown op {op:?}")),
        })
    }

    /// `subscribe`: replies itself (before the catalog frames), so `None`
    /// on success.
    fn subscribe(&mut self, c: &Arc<Client>, v: &Value) -> Option<Result<Value, String>> {
        if self.s.is_done() {
            return Some(Err("the run is over: restore a state to subscribe again".into()));
        }
        let spec = v.get("spec").cloned().unwrap_or_else(|| json!({}));
        if !spec.is_object() {
            return Some(Err("subscribe: spec must be an object".into()));
        }
        // hm-stream's default is display
        let record = spec.get("delivery").and_then(Value::as_str) == Some("record");
        let sub = match self.s.subscribe(&spec.to_string()) {
            Ok(s) => s,
            Err(e) => return Some(Err(e)),
        };
        let k = self.server.next_sub.fetch_add(1, Ordering::Relaxed);
        // the reply goes first, then the catalog and the data frames
        let events = !matches!(spec.get("events"), Some(Value::Bool(false)))
            && spec.get("events").and_then(Value::as_u64) != Some(0);
        let mut tables = vec!["steps".to_owned()];
        tables.extend(sub.reader().tables());
        if events {
            tables.push("events".into());
        }
        c.reply(
            v.get("id").unwrap_or(&Value::Null),
            Ok(json!({"sub": k, "tables": tables, "delivery": if record {"record"} else {"display"}})),
        );
        match reader::start(k, sub.reader(), c.clone(), record.then_some(self.server.record_timeout), events) {
            Ok(r) => {
                self.subs.insert(k, SubEntry { sub, reader: r, client: c.id, record });
            }
            Err(e) => {
                self.s.unsubscribe(sub);
                c.send(json!({"event": "sub_end", "sub": k, "snapshots": 0, "error": e}));
            }
        }
        None
    }

    /// End a subscription: its reader takes what is ready, sends the end
    /// of each stream and `sub_end`; then the C handle is freed.
    fn end_sub(&mut self, e: SubEntry) {
        e.reader.stop.store(true, Ordering::Release);
        let _ = e.reader.thread.join();
        self.s.unsubscribe(e.sub);
    }

    fn command(&mut self, c: &Arc<Client>, v: &Value) -> Result<Value, String> {
        let Some(line) = v.get("line").and_then(Value::as_str) else {
            return Err("command: line is required".into());
        };
        let at = match (v.get("step").and_then(Value::as_u64), v.get("t").and_then(Value::as_i64)) {
            (Some(_), Some(_)) => return Err("command: give step or t, not both".into()),
            (Some(k), None) => Some(At::Step(k)),
            (None, Some(t)) => Some(At::Time(t)),
            (None, None) => None,
        };
        let (step, t) = (self.s.step_index(), self.s.time());
        let now = match at {
            None => true,
            Some(At::Step(k)) => k <= step,
            Some(At::Time(x)) => x <= t,
        };
        // requests are served between steps, also while running: a command
        // due now applies now
        if now {
            if let Some(At::Step(k)) = at
                && k < step
            {
                return Err(format!("command: step {k} has passed (the session is at step {step})"));
            }
            if let Some(At::Time(x)) = at
                && x < t
            {
                return Err(format!("command: t {x} has passed (the session is at t {t})"));
            }
            let code = self.s.command(line, c.id)?;
            return Ok(json!({"applied": true, "code": code, "step": step, "t": t}));
        }
        // queued: applies at its boundary
        let qid = self.next_qid;
        self.next_qid += 1;
        self.queue.push(Queued { qid, at: at.unwrap_or(At::Step(step)), line: line.to_owned(), client: c.clone() });
        Ok(json!({"applied": false, "qid": qid}))
    }

    fn client_gone(&mut self, cid: u32) {
        self.clients.retain(|c| c.id != cid);
        self.queue.retain(|q| q.client.id != cid);
        let gone: Vec<u32> = self.subs.iter().filter(|(_, e)| e.client == cid).map(|(k, _)| *k).collect();
        for k in gone {
            if let Some(e) = self.subs.remove(&k) {
                self.end_sub(e);
            }
        }
        // a run this client started goes on (its reply goes nowhere); if
        // it was the last client, `serve` pauses the session
    }

    fn shutdown(&mut self) {
        for (_, e) in std::mem::take(&mut self.subs) {
            e.reader.stop.store(true, Ordering::Release);
            let _ = e.reader.thread.join();
            self.s.unsubscribe(e.sub);
        }
    }
}
