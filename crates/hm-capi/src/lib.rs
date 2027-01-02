//! The public C API (docs/INTEGRATION.md §7, docs/BINDINGS.md; M12).
//!
//! Header: `crates/hm-capi/include/hm.h`. Handles are opaque; every
//! function returns a status (`0` or a count on success, `-1` on error,
//! with [`hm_last_error`] giving the message) unless documented otherwise.
//! A session is driven from one thread at a time; [`hm_pause`] and the
//! subscription readers may be used from any thread. Snapshots travel as
//! Arrow C Data Interface structs (`ArrowArray` + `ArrowSchema`, one struct
//! array per table) or through the C Stream Interface (`ArrowArrayStream`);
//! `f64` columns point into the ring slot (no copy), which stays held until
//! the consumer calls the array's `release`.
//!
//! The Rust layer ([`session`], [`export`], [`spec`]) is public: hm-py
//! builds on it.

pub mod export;
pub mod session;
pub mod spec;

use arrow_array::RecordBatch;
use arrow_array::ffi::{FFI_ArrowArray, FFI_ArrowSchema};
use arrow_array::ffi_stream::FFI_ArrowArrayStream;
use export::{Exporter, TableStream};
use hm_core::{Mode, ObserverId};
use hm_stream::{HeldSnapshot, Reader};
use session::{Session, Stop};
use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_error(m: impl Into<String>) {
    let s = m.into().replace('\0', " ");
    LAST_ERROR.with_borrow_mut(|e| *e = CString::new(s).unwrap_or_default());
}

/// Run `f`, turning `Err` and panics into `-1` with a message.
fn guard(f: impl FnOnce() -> Result<c_int, String>) -> c_int {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            set_error(e);
            -1
        }
        Err(_) => {
            set_error("internal error (panic); please report it");
            -1
        }
    }
}

/// # Safety
/// `p` is null or a valid NUL-terminated string.
unsafe fn cstr<'a>(p: *const c_char) -> Result<Option<&'a str>, String> {
    if p.is_null() {
        return Ok(None);
    }
    // SAFETY: the caller's contract.
    let s = unsafe { CStr::from_ptr(p) };
    s.to_str().map(Some).map_err(|_| "a string is not UTF-8".into())
}

/// An open run.
pub struct HmSession {
    s: Session,
    pause: Arc<AtomicBool>,
    /// The callback threads of its subscriptions (shared with them).
    callbacks: Vec<CallbackSlot>,
    /// The last warning handed out by [`hm_warning`].
    warning: CString,
}

/// A subscription's callback thread, if it has one.
type CallbackSlot = Arc<std::sync::Mutex<Option<JoinHandle<()>>>>;

/// Wait for a callback thread to deliver everything (its stream must have
/// ended).
fn join(slot: &CallbackSlot) -> Result<(), String> {
    let t = slot.lock().map_err(|_| "a callback thread panicked")?.take();
    match t {
        Some(t) => t.join().map_err(|_| "a callback thread panicked".to_string()),
        None => Ok(()),
    }
}

impl HmSession {
    fn pending_warning(&mut self, w: String) {
        self.s.push_warning(w);
    }

    /// End every stream and wait until every callback thread has delivered
    /// the snapshots left in its ring.
    fn close_streams(&mut self) -> Result<(), String> {
        self.s.close_streams();
        for c in &self.callbacks {
            join(c)?;
        }
        Ok(())
    }
}

/// A subscription: its reader, exporter and (optionally) callback thread.
pub struct HmSubscription {
    id: ObserverId,
    reader: Arc<Reader>,
    exporter: Arc<Exporter>,
    catalog: Vec<(&'static str, RecordBatch)>,
    thread: CallbackSlot,
}

/// A snapshot handed to C: it keeps its ring slot until released (and
/// until every array exported from it is released).
pub struct HmSnapshot {
    snap: Arc<HeldSnapshot>,
    exporter: Arc<Exporter>,
}

/// Step metadata (`hm_snapshot_info` in hm.h).
#[repr(C)]
pub struct HmSnapshotInfo {
    pub step: u64,
    pub t: i64,
    pub tstep: i64,
    pub code: i32,
    pub phase: u8,
    pub seq: u64,
    pub skipped: u64,
    pub events: u32,
    pub events_dropped: u32,
}

/// One step's result (`hm_step_info` in hm.h).
#[repr(C)]
pub struct HmStepInfo {
    pub step: u64,
    pub t: i64,
    pub tstep: i64,
    pub code: i32,
}

/// The library's version (static string).
#[unsafe(no_mangle)]
pub extern "C" fn hm_version() -> *const c_char {
    static V: &str = concat!("hm-capi ", env!("CARGO_PKG_VERSION"), " epanet 57d8bd8\0");
    V.as_ptr().cast()
}

/// The last error on this thread (valid until the next call that fails).
#[unsafe(no_mangle)]
pub extern "C" fn hm_last_error() -> *const c_char {
    LAST_ERROR.with_borrow(|e| e.as_ptr())
}

fn open_impl(inp: &[u8], settings: *const c_char, mode: c_int, track_hash: c_int) -> Result<*mut HmSession, String> {
    // SAFETY: the caller passes null or a C string.
    let settings = unsafe { cstr(settings) }?.unwrap_or("");
    let sets: Vec<&str> = settings.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mode = match mode {
        0 => Mode::D0,
        1 => Mode::Portable,
        _ => return Err("mode: 0 (D0) or 1 (portable)".into()),
    };
    let s = Session::open(inp, &sets, mode, track_hash != 0)?;
    let pause = s.pause_handle();
    Ok(Box::into_raw(Box::new(HmSession { s, pause, callbacks: vec![], warning: CString::default() })))
}

/// Open `.inp` text (`len` bytes) with settings (`KEY=VALUE` lines, or
/// null), `mode` 0 = D0, 1 = portable, `track_hash` != 0 to keep the dump's
/// run hash. An input or set-up error still opens a session (with no
/// steps): see [`hm_open_error`].
///
/// # Safety
/// `inp` points to `len` bytes; `settings` is null or a C string; `out` is
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_open(
    inp: *const u8,
    len: usize,
    settings: *const c_char,
    mode: c_int,
    track_hash: c_int,
    out: *mut *mut HmSession,
) -> c_int {
    guard(|| {
        if inp.is_null() || out.is_null() {
            return Err("null argument".into());
        }
        // SAFETY: the caller's contract.
        let inp = unsafe { std::slice::from_raw_parts(inp, len) };
        let h = open_impl(inp, settings, mode, track_hash)?;
        // SAFETY: `out` is writable.
        unsafe { *out = h };
        Ok(0)
    })
}

/// [`hm_open`] reading the `.inp` file at `path`.
///
/// # Safety
/// `path` is a C string; `settings` null or a C string; `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_open_file(
    path: *const c_char,
    settings: *const c_char,
    mode: c_int,
    track_hash: c_int,
    out: *mut *mut HmSession,
) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let path = unsafe { cstr(path) }?.ok_or("null path")?;
        if out.is_null() {
            return Err("null argument".into());
        }
        let inp = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let h = open_impl(&inp, settings, mode, track_hash)?;
        // SAFETY: `out` is writable.
        unsafe { *out = h };
        Ok(0)
    })
}

/// # Safety
/// `s` is a session from [`hm_open`] (not closed).
unsafe fn sess<'a>(s: *mut HmSession) -> Result<&'a mut HmSession, String> {
    // SAFETY: the caller's contract.
    unsafe { s.as_mut() }.ok_or_else(|| "null session".into())
}

/// EPANET's error code if the input or set-up failed, else 0.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_open_error(s: *mut HmSession) -> c_int {
    // SAFETY: the caller's contract.
    guard(|| Ok(unsafe { sess(s) }?.s.open_error().unwrap_or(0)))
}

/// Close a session (its subscriptions' streams end; their handles stay
/// valid until [`hm_unsubscribe`]).
///
/// # Safety
/// `s` is null or an open session, not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_close(s: *mut HmSession) {
    if !s.is_null() {
        // SAFETY: the caller's contract; the box came from hm_open.
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(s) })));
    }
}

/// One step (`EN_runH` + `EN_nextH`): 1 if a step ran (`info` filled if
/// not null), 0 if the run is over.
///
/// # Safety
/// `s` is an open session; `info` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_step(s: *mut HmSession, info: *mut HmStepInfo) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let s = unsafe { sess(s) }?;
        let r = s.s.step()?;
        if s.s.is_done() {
            // the run is over: every callback delivers what is left first
            s.close_streams()?;
        }
        match r {
            None => Ok(0),
            Some(r) => {
                if !info.is_null() {
                    // SAFETY: writable.
                    unsafe { *info = HmStepInfo { step: r.step, t: r.t, tstep: r.tstep, code: r.code } };
                }
                Ok(1)
            }
        }
    })
}

/// Run until the end (returns 0), a pause (1, see [`hm_pause`]) or, if
/// `until` >= 0, the first step boundary at or after `until` seconds (2).
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_run(s: *mut HmSession, until: i64) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let s = unsafe { sess(s) }?;
        Ok(match s.s.run((until >= 0).then_some(until))? {
            Stop::Ended => {
                // every callback has delivered everything when hm_run returns
                s.close_streams()?;
                0
            }
            Stop::Paused => 1,
            Stop::Reached => 2,
        })
    })
}

/// End every subscription's stream and wait until each callback has
/// delivered the snapshots left in its ring (a recorder is then complete).
/// The run itself stays usable. [`hm_run`] and [`hm_step`] do this
/// themselves when the run ends. Do not call it from a callback.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_close_streams(s: *mut HmSession) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        unsafe { sess(s) }?.close_streams()?;
        Ok(0)
    })
}

/// The session's next warning, or null if there is none: after `hm_open`,
/// that the input asks for a quality analysis hm does not run; later, those
/// of subscriptions (e.g. a display subscription whose ring slots are all
/// held by kept snapshots). Valid until the next call.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_warning(s: *mut HmSession) -> *const c_char {
    // SAFETY: the caller's contract.
    let Some(s) = (unsafe { s.as_mut() }) else { return std::ptr::null() };
    let mut w = s.s.take_warnings();
    if w.is_empty() {
        return std::ptr::null();
    }
    let first = w.remove(0);
    for rest in w {
        // keep the others for later calls
        s.pending_warning(rest);
    }
    s.warning = CString::new(first.replace('\0', " ")).unwrap_or_default();
    s.warning.as_ptr()
}

/// Ask [`hm_run`] to stop at the next step boundary. Safe from any thread
/// (e.g. a subscription callback) while the session is open.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_pause(s: *const HmSession) {
    // SAFETY: the caller's contract; only the atomic flag is touched.
    if let Some(s) = unsafe { s.as_ref() } {
        s.pause.store(true, Ordering::Release);
    }
}

/// The hydraulic time (s), or -1 on error.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_time(s: *mut HmSession) -> i64 {
    // SAFETY: the caller's contract.
    match unsafe { s.as_ref() } {
        Some(s) => s.s.time(),
        None => -1,
    }
}

/// The number of steps run so far (also across a restore), or -1 on error.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_step_index(s: *mut HmSession) -> i64 {
    // SAFETY: the caller's contract.
    match unsafe { s.as_ref() } {
        Some(s) => s.s.step_index() as i64,
        None => -1,
    }
}

/// 1 once the run is over (or the model did not open), else 0; -1 on error.
///
/// # Safety
/// `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_is_done(s: *mut HmSession) -> c_int {
    // SAFETY: the caller's contract.
    match unsafe { s.as_ref() } {
        Some(s) => c_int::from(s.s.is_done()),
        None => -1,
    }
}

/// The dump's hash chain so far (needs `track_hash`): steps, run hash and
/// last code, as the `.eor` end record and the manifest give them.
///
/// # Safety
/// `s` is an open session; the out pointers are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_run_hash(s: *mut HmSession, steps: *mut u32, hash: *mut u64, last_code: *mut i32) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let r = unsafe { sess(s) }?.s.run_hash()?;
        if steps.is_null() || hash.is_null() || last_code.is_null() {
            return Err("null argument".into());
        }
        // SAFETY: writable.
        unsafe {
            *steps = r.step;
            *hash = r.run_hash;
            *last_code = r.last_code;
        }
        Ok(0)
    })
}

/// Choose the session's units (docs/INTEGRATION.md §5a): `units` is
/// `"metric"` (the default), `"model"` or `"internal"`; `flow_units`
/// (metric only, or null for L/s) one of `"LPS"`, `"LPM"`, `"MLD"`,
/// `"CMH"`, `"CMD"`, `"CMS"`. They apply to later subscriptions without
/// `units` and to the values of later commands.
///
/// # Safety
/// `s` is an open session; `units` a C string; `flow_units` null or a C
/// string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_set_units(s: *mut HmSession, units: *const c_char, flow_units: *const c_char) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let s = unsafe { sess(s) }?;
        // SAFETY: the caller's contract.
        let u = unsafe { cstr(units) }?.ok_or("null units")?;
        // SAFETY: the caller's contract.
        let f = unsafe { cstr(flow_units) }?;
        s.s.set_units(hm_stream::Units::parse(u, f)?);
        Ok(0)
    })
}

/// Apply a command between steps: a command-log line without step and
/// time, `KIND ID [INDEX] VALUE [VALUE]` (docs/COMMANDS.md), values in
/// the session's units (metric by default; see [`hm_set_units`]). Returns
/// EPANET's code (0 = applied and logged), or -1 (not between steps, a
/// malformed line).
///
/// # Safety
/// `s` is an open session; `line` a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_command(s: *mut HmSession, line: *const c_char, client: u32) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let s = unsafe { sess(s) }?;
        // SAFETY: the caller's contract.
        let line = unsafe { cstr(line) }?.ok_or("null command")?;
        s.s.apply_text(line, client)
    })
}

/// Copy `bytes` to `buf` (capacity `cap`), always setting `len`; -1 if
/// `buf` is too small (call again with `len` bytes).
///
/// # Safety
/// `buf` has `cap` writable bytes (or is null with `cap` 0); `len` writable.
unsafe fn copy_out(bytes: &[u8], buf: *mut u8, cap: usize, len: *mut usize) -> Result<c_int, String> {
    if len.is_null() {
        return Err("null length".into());
    }
    // SAFETY: writable.
    unsafe { *len = bytes.len() };
    if bytes.len() > cap || (buf.is_null() && !bytes.is_empty()) {
        return Err(format!("buffer too small: {} bytes needed", bytes.len()));
    }
    // SAFETY: `buf` has room for `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len()) };
    Ok(0)
}

/// The command log as text (docs/COMMANDS.md; `hm replay` reruns it).
///
/// # Safety
/// As [`copy_out`]; `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_command_log(s: *mut HmSession, buf: *mut u8, cap: usize, len: *mut usize) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let t = unsafe { sess(s) }?.s.command_log_text()?;
        // SAFETY: the caller's contract.
        unsafe { copy_out(t.as_bytes(), buf, cap, len) }
    })
}

/// The state blob between two steps (docs/STATE_FORMAT.md).
///
/// # Safety
/// As [`copy_out`]; `s` is an open session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_save_state(s: *mut HmSession, buf: *mut u8, cap: usize, len: *mut usize) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let b = unsafe { sess(s) }?.s.save_state()?;
        // SAFETY: the caller's contract.
        unsafe { copy_out(&b, buf, cap, len) }
    })
}

/// Continue from a state blob saved for the same input and settings.
///
/// # Safety
/// `s` is an open session; `buf` points to `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_restore_state(s: *mut HmSession, buf: *const u8, len: usize) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let s = unsafe { sess(s) }?;
        if buf.is_null() {
            return Err("null buffer".into());
        }
        // SAFETY: the caller's contract.
        s.s.restore_state(unsafe { std::slice::from_raw_parts(buf, len) })?;
        Ok(0)
    })
}

/// Subscribe with a JSON spec (docs/BINDINGS.md; null or "" = every field
/// of every element, display delivery). Ring slots are allocated now.
///
/// # Safety
/// `s` is an open session; `spec` null or a C string; `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_subscribe(s: *mut HmSession, spec: *const c_char, out: *mut *mut HmSubscription) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let s = unsafe { sess(s) }?;
        // SAFETY: the caller's contract.
        let json = unsafe { cstr(spec) }?.unwrap_or("");
        if out.is_null() {
            return Err("null argument".into());
        }
        let m = s.s.model()?;
        let spec = spec::spec_from_json(m, json, s.s.units())?;
        let exporter = Arc::new(Exporter::new(m, &spec));
        let catalog = hm_stream::encode::catalog(m, &spec).map_err(|e| e.to_string())?;
        let (id, reader) = s.s.subscribe(spec)?;
        let thread: CallbackSlot = Arc::default();
        s.callbacks.push(thread.clone());
        let h = HmSubscription { id, reader: Arc::new(reader), exporter, catalog, thread };
        // SAFETY: writable.
        unsafe { *out = Box::into_raw(Box::new(h)) };
        Ok(0)
    })
}

/// End a subscription and free its handle: the stream ends, a callback
/// thread is joined. `s` may be null if the session is already closed.
///
/// # Safety
/// `s` null or an open session; `sub` a subscription of it, not used
/// afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_unsubscribe(s: *mut HmSession, sub: *mut HmSubscription) -> c_int {
    guard(|| {
        if sub.is_null() {
            return Err("null subscription".into());
        }
        // SAFETY: the caller's contract; the box came from hm_subscribe.
        let sub = unsafe { Box::from_raw(sub) };
        // SAFETY: the caller's contract.
        if let Some(s) = unsafe { s.as_mut() } {
            let _ = s.s.unsubscribe(sub.id);
            s.callbacks.retain(|c| !Arc::ptr_eq(c, &sub.thread));
        }
        join(&sub.thread)?;
        Ok(0)
    })
}

/// # Safety
/// `sub` is a live subscription.
unsafe fn subr<'a>(sub: *mut HmSubscription) -> Result<&'a mut HmSubscription, String> {
    // SAFETY: the caller's contract.
    unsafe { sub.as_mut() }.ok_or_else(|| "null subscription".into())
}

/// The next snapshot: waits up to `timeout_ms` (< 0: until one comes or the
/// stream ends). Returns 1 and sets `out`, or 0 (timeout, or the stream
/// ended: see [`hm_sub_closed`]). Release it with [`hm_snapshot_release`].
///
/// # Safety
/// `sub` is a live subscription; `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_next(sub: *mut HmSubscription, timeout_ms: i64, out: *mut *mut HmSnapshot) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let sub = unsafe { subr(sub) }?;
        if out.is_null() {
            return Err("null argument".into());
        }
        let r = &sub.reader;
        let snap = if timeout_ms < 0 {
            r.next_owned()
        } else {
            r.next_owned_timeout(Duration::from_millis(timeout_ms as u64))
        };
        Ok(match snap {
            None => 0,
            Some(s) => {
                let h = HmSnapshot { snap: Arc::new(s), exporter: sub.exporter.clone() };
                // SAFETY: writable.
                unsafe { *out = Box::into_raw(Box::new(h)) };
                1
            }
        })
    })
}

/// 1 once the stream has ended (the run is over or the subscription was
/// ended), else 0.
///
/// # Safety
/// `sub` is a live subscription.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_closed(sub: *mut HmSubscription) -> c_int {
    // SAFETY: the caller's contract.
    guard(|| Ok(c_int::from(unsafe { subr(sub) }?.reader.is_closed())))
}

/// The number of element tables of the subscription; their names through
/// [`hm_sub_table_name`].
///
/// # Safety
/// `sub` is a live subscription.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_tables(sub: *mut HmSubscription) -> c_int {
    // SAFETY: the caller's contract.
    guard(|| Ok(unsafe { subr(sub) }?.exporter.tables().len() as c_int))
}

/// The name of table `i` (static string), or null.
///
/// # Safety
/// `sub` is a live subscription.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_table_name(sub: *mut HmSubscription, i: c_int) -> *const c_char {
    // SAFETY: the caller's contract.
    let Some(sub) = (unsafe { sub.as_ref() }) else { return std::ptr::null() };
    match sub.exporter.tables().get(i as usize) {
        Some(&n) => table_cname(n),
        None => std::ptr::null(),
    }
}

fn table_cname(n: &str) -> *const c_char {
    let s: &'static str = match n {
        "nodes" => "nodes\0",
        "links" => "links\0",
        "tanks" => "tanks\0",
        "links_tanks" => "links_tanks\0",
        "pumps" => "pumps\0",
        _ => "scalars\0",
    };
    s.as_ptr().cast()
}

fn export_batch(b: RecordBatch, array: *mut FFI_ArrowArray, schema: *mut FFI_ArrowSchema) -> Result<c_int, String> {
    if array.is_null() {
        return Err("null ArrowArray".into());
    }
    if schema.is_null() {
        // the array only: the caller has the table's schema from an earlier call
        // SAFETY: writable; the caller owns the moved struct and releases it.
        unsafe { std::ptr::write(array, export::ffi_array(b)) };
        return Ok(0);
    }
    let (a, sc) = export::ffi_batch(b).map_err(|e| e.to_string())?;
    // SAFETY: both are writable; the caller owns the moved structs and
    // calls their release callbacks.
    unsafe {
        std::ptr::write(array, a);
        std::ptr::write(schema, sc);
    }
    Ok(0)
}

/// The catalog (`nodes`, `links` or `codes`: IDs, element types, code
/// names; the schema metadata holds model hash, engine version and units)
/// as one struct array.
///
/// # Safety
/// `sub` is a live subscription; `name` a C string; `array` and `schema`
/// writable (the caller releases them).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_catalog(
    sub: *mut HmSubscription,
    name: *const c_char,
    array: *mut FFI_ArrowArray,
    schema: *mut FFI_ArrowSchema,
) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let sub = unsafe { subr(sub) }?;
        // SAFETY: the caller's contract.
        let name = unsafe { cstr(name) }?.ok_or("null name")?;
        let b = sub
            .catalog
            .iter()
            .find(|(n, _)| n.strip_prefix("catalog_") == Some(name))
            .ok_or_else(|| format!("no catalog table {name:?} (nodes, links, codes)"))?
            .1
            .clone();
        export_batch(b, array, schema)
    })
}

/// A stream of one table, one struct array per snapshot (Arrow C Stream
/// Interface). `get_next` blocks for the next snapshot and ends with the
/// stream. Other tables of the subscription are not in it.
///
/// # Safety
/// `sub` is a live subscription; `table` a C string; `out` writable (the
/// caller releases it).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_stream(
    sub: *mut HmSubscription,
    table: *const c_char,
    out: *mut FFI_ArrowArrayStream,
) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let sub = unsafe { subr(sub) }?;
        // SAFETY: the caller's contract.
        let table = unsafe { cstr(table) }?.ok_or("null table")?;
        let d = export::domain(table).ok_or_else(|| format!("unknown table {table:?}"))?;
        if out.is_null() {
            return Err("null ArrowArrayStream".into());
        }
        let ts = TableStream::new(sub.reader.clone(), sub.exporter.clone(), d)?;
        // SAFETY: writable; the caller owns it.
        unsafe { std::ptr::write(out, FFI_ArrowArrayStream::new(Box::new(ts))) };
        Ok(0)
    })
}

/// A snapshot callback: called on the subscription's reader thread, once
/// per delivered snapshot. The snapshot is released when it returns
/// (arrays exported from it stay valid until their own release).
pub type HmSnapshotCallback = extern "C" fn(user: *mut c_void, snap: *const HmSnapshot);

struct SendPtr(*mut c_void);
// SAFETY: the C caller promises that `user` may be used from the reader
// thread (hm.h documents this).
unsafe impl Send for SendPtr {}

/// Start a reader thread that calls `cb(user, snapshot)` for every
/// snapshot until the stream ends. One callback per subscription.
///
/// # Safety
/// `sub` is a live subscription; `cb` callable from another thread with
/// `user`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_sub_set_callback(
    sub: *mut HmSubscription,
    cb: Option<HmSnapshotCallback>,
    user: *mut c_void,
) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let sub = unsafe { subr(sub) }?;
        let cb = cb.ok_or("null callback")?;
        let mut slot = sub.thread.lock().map_err(|_| "a callback thread panicked")?;
        if slot.is_some() {
            return Err("the subscription already has a callback".into());
        }
        let (reader, exporter) = (sub.reader.clone(), sub.exporter.clone());
        let user = SendPtr(user);
        *slot = Some(std::thread::spawn(move || {
            let user = user;
            while let Some(s) = reader.next_owned() {
                let h = HmSnapshot { snap: Arc::new(s), exporter: exporter.clone() };
                cb(user.0, &h);
            }
        }));
        Ok(0)
    })
}

/// # Safety
/// `s` is a live snapshot.
unsafe fn snapr<'a>(s: *const HmSnapshot) -> Result<&'a HmSnapshot, String> {
    // SAFETY: the caller's contract.
    unsafe { s.as_ref() }.ok_or_else(|| "null snapshot".into())
}

/// The snapshot's step metadata.
///
/// # Safety
/// `snap` is a live snapshot; `info` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_snapshot_get_info(snap: *const HmSnapshot, info: *mut HmSnapshotInfo) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let m = &unsafe { snapr(snap) }?.snap.meta;
        if info.is_null() {
            return Err("null argument".into());
        }
        let phase = u8::from(m.phase == hm_core::StepPhase::Advanced);
        // SAFETY: writable.
        unsafe {
            *info = HmSnapshotInfo {
                step: m.step,
                t: m.t,
                tstep: m.tstep,
                code: m.code,
                phase,
                seq: m.seq,
                skipped: m.skipped,
                events: m.events.len() as u32,
                events_dropped: m.events_dropped,
            }
        };
        Ok(0)
    })
}

/// A table of the snapshot (`nodes`, `links`, `tanks`, `links_tanks`,
/// `pumps`, `scalars`, or `steps` and `events`) as one struct array. `f64`
/// columns point into the ring slot: no copy; the slot stays held until
/// `array->release`. `schema` may be null: a table's schema is the same for
/// every snapshot of a subscription, so a reader that kept it from an
/// earlier call can skip building it again.
///
/// # Safety
/// `snap` is a live snapshot; `table` a C string; `array` writable,
/// `schema` writable or null (the caller releases what it gets).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_snapshot_table(
    snap: *const HmSnapshot,
    table: *const c_char,
    array: *mut FFI_ArrowArray,
    schema: *mut FFI_ArrowSchema,
) -> c_int {
    guard(|| {
        // SAFETY: the caller's contract.
        let h = unsafe { snapr(snap) }?;
        // SAFETY: the caller's contract.
        let table = unsafe { cstr(table) }?.ok_or("null table")?;
        let b = match table {
            "steps" => h.exporter.steps_batch(&h.snap.meta),
            "events" => h.exporter.events_batch(&h.snap.meta),
            t => {
                let d = export::domain(t).ok_or_else(|| format!("unknown table {t:?}"))?;
                h.exporter.batch(&h.snap, d)
            }
        }
        .map_err(|e| e.to_string())?;
        export_batch(b, array, schema)
    })
}

/// Release a snapshot from [`hm_sub_next`].
///
/// # Safety
/// `snap` is null or a snapshot from [`hm_sub_next`], not used afterwards
/// (never one passed to a callback).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hm_snapshot_release(snap: *mut HmSnapshot) {
    if !snap.is_null() {
        // SAFETY: the caller's contract; the box came from hm_sub_next.
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(snap) })));
    }
}
