//! One thread per subscription: takes snapshots from the C API, encodes
//! each table as an Arrow IPC record batch message and queues it to the
//! client.
//!
//! Backpressure: a display reader asks for the next snapshot only once
//! every frame it sent has left (so a slow client makes the engine copy
//! nothing); a record reader keeps at most [`RECORD_IN_FLIGHT`] snapshots
//! queued, then waits, and the engine waits for it (a record client may
//! slow the run). Frames for a client that is gone are dropped at once, so
//! a dead client never stalls the run.

use crate::capi::{SubRef, TableImport};
use crate::proto::{CATALOG, Client, InFlight, IpcOut, data_frame, table_id, whole_stream};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Snapshots a record subscription may have queued for its client.
pub const RECORD_IN_FLIGHT: usize = 16;

/// A running reader.
pub struct Reader {
    pub stop: Arc<AtomicBool>,
    pub thread: JoinHandle<()>,
}

/// Send the catalog tables (each a whole IPC stream) right away; then
/// start the reader thread.
/// Each snapshot sends `steps` (step, time, code, skipped frames), the
/// element tables, then `events` if the spec asked for them.
pub fn start(sub_id: u32, sub: SubRef, client: Arc<Client>, record: bool, events: bool) -> Result<Reader, String> {
    let inflight = Arc::new(InFlight::default());
    let mut cat = vec![];
    for (tid, name) in CATALOG {
        let b = sub.catalog(name)?;
        cat.extend(whole_stream(&b)?.iter().map(|m| data_frame(sub_id, tid, m)));
    }
    client.send_data(cat, &inflight);
    let mut names = vec!["steps".to_owned()];
    names.extend(sub.tables());
    if events {
        names.push("events".into());
    }
    let tables: Vec<(u8, String)> = names.into_iter().filter_map(|n| table_id(&n).map(|i| (i, n))).collect();
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let thread = std::thread::Builder::new()
        .name(format!("hm-serve-sub{sub_id}"))
        .spawn(move || run(sub_id, sub, client, record, tables, inflight, st))
        .map_err(|e| e.to_string())?;
    Ok(Reader { stop, thread })
}

fn run(
    sub_id: u32,
    sub: SubRef,
    client: Arc<Client>,
    record: bool,
    tables: Vec<(u8, String)>,
    inflight: Arc<InFlight>,
    stop: Arc<AtomicBool>,
) {
    let limit = if record { RECORD_IN_FLIGHT } else { 1 };
    let mut outs: Vec<Option<IpcOut>> = tables.iter().map(|_| None).collect();
    let mut imports = match tables.iter().map(|(_, n)| TableImport::new(n)).collect::<Result<Vec<_>, _>>() {
        Ok(i) => i,
        Err(e) => {
            client.send(json!({"event": "sub_end", "sub": sub_id, "snapshots": 0, "error": e}));
            return;
        }
    };
    let mut sent = 0u64;
    let mut error = None;
    loop {
        let stopping = stop.load(Ordering::Acquire);
        if !stopping {
            inflight.wait_below(limit, &stop);
        }
        // stopping: take only what is ready, then end
        let timeout = if stop.load(Ordering::Acquire) { 0 } else { 50 };
        let snap = match sub.next(timeout) {
            Ok(Some(s)) => s,
            Ok(None) => {
                if sub.closed() || stop.load(Ordering::Acquire) {
                    break;
                }
                continue;
            }
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        let mut frames = Vec::with_capacity(2 * tables.len());
        let r = (|| -> Result<(), String> {
            for (((tid, _), out), imp) in tables.iter().zip(outs.iter_mut()).zip(imports.iter_mut()) {
                let b = imp.table(&snap)?;
                if out.is_none() {
                    let (o, schema) = IpcOut::start(&b)?;
                    frames.push(data_frame(sub_id, *tid, &schema));
                    *out = Some(o);
                }
                let m = out.as_mut().map(|o| o.batch(&b)).transpose()?.unwrap_or_default();
                frames.push(data_frame(sub_id, *tid, &m));
            }
            Ok(())
        })();
        drop(snap);
        client.send_data(frames, &inflight);
        if let Err(e) = r {
            error = Some(e);
            break;
        }
        sent += 1;
    }
    let ends =
        tables.iter().zip(outs).filter_map(|((tid, _), o)| o.map(|o| data_frame(sub_id, *tid, &o.end()))).collect();
    client.send_data(ends, &inflight);
    let mut ev = json!({"event": "sub_end", "sub": sub_id, "snapshots": sent});
    if let Some(e) = error {
        ev["error"] = json!(e);
    }
    client.send(ev);
}
