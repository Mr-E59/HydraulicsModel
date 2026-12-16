//! Safe wrappers over the public C API (`hm.h`): the server's only access
//! to the engine. Every `unsafe` block that touches the engine is in this
//! file (the only other `unsafe` code is the Windows pipe's system calls).
//!
//! A [`Session`] belongs to one engine thread (the C API's rule: one thread
//! at a time per session). A [`Sub`]'s reading functions and [`Snapshot`]s
//! may be used from any thread.

use arrow_array::ffi::{FFI_ArrowArray, FFI_ArrowSchema, from_ffi, from_ffi_and_data_type};
use arrow_array::{RecordBatch, StructArray};
use arrow_schema::{DataType, SchemaRef};
use hm_capi as c;
use std::ffi::{CStr, CString};
use std::ptr::null_mut;

fn last_error() -> String {
    // SAFETY: hm_last_error returns a valid C string.
    unsafe { CStr::from_ptr(c::hm_last_error()) }.to_string_lossy().into_owned()
}

fn cs(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| "a string contains NUL".to_string())
}

fn ok(r: i32) -> Result<i32, String> {
    if r < 0 { Err(last_error()) } else { Ok(r) }
}

/// An open run (`hm_session*`).
pub struct Session(*mut c::HmSession);

// SAFETY: the C API allows a session to move between threads as long as one
// thread uses it at a time; the server keeps each session on its engine
// thread.
unsafe impl Send for Session {}

impl Session {
    /// `hm_open` with settings (`KEY=VALUE` lines), mode 0 (D0) or 1
    /// (portable) and `track_hash`.
    pub fn open(inp: &[u8], settings: &[String], mode: i32, track_hash: bool) -> Result<Session, String> {
        let sets = cs(&settings.join("\n"))?;
        let mut s = null_mut();
        // SAFETY: valid pointers and lengths.
        ok(unsafe { c::hm_open(inp.as_ptr(), inp.len(), sets.as_ptr(), mode, i32::from(track_hash), &mut s) })?;
        Ok(Session(s))
    }

    /// EPANET's open error, or 0.
    pub fn open_error(&self) -> i32 {
        // SAFETY: an open session.
        unsafe { c::hm_open_error(self.0) }
    }

    /// `hm_set_units`.
    pub fn set_units(&self, units: &str, flow: Option<&str>) -> Result<(), String> {
        let u = cs(units)?;
        let f = flow.map(cs).transpose()?;
        // SAFETY: valid strings.
        ok(unsafe { c::hm_set_units(self.0, u.as_ptr(), f.as_ref().map_or(std::ptr::null(), |f| f.as_ptr())) })?;
        Ok(())
    }

    /// One step: `true` if a step ran, `false` once the run is over.
    pub fn step(&self) -> Result<bool, String> {
        // SAFETY: an open session; a null info is allowed.
        Ok(ok(unsafe { c::hm_step(self.0, std::ptr::null_mut()) })? == 1)
    }

    pub fn time(&self) -> i64 {
        // SAFETY: an open session.
        unsafe { c::hm_time(self.0) }
    }

    pub fn step_index(&self) -> u64 {
        // SAFETY: an open session.
        unsafe { c::hm_step_index(self.0) }.max(0) as u64
    }

    pub fn is_done(&self) -> bool {
        // SAFETY: an open session.
        (unsafe { c::hm_is_done(self.0) }) == 1
    }

    /// (steps, run hash, last code); needs `track_hash`.
    pub fn run_hash(&self) -> Result<(u32, u64, i32), String> {
        let (mut n, mut h, mut l) = (0u32, 0u64, 0i32);
        // SAFETY: writable out pointers.
        ok(unsafe { c::hm_run_hash(self.0, &mut n, &mut h, &mut l) })?;
        Ok((n, h, l))
    }

    /// `hm_command`: EPANET's code.
    pub fn command(&self, line: &str, client: u32) -> Result<i32, String> {
        let l = cs(line)?;
        // SAFETY: a valid string.
        ok(unsafe { c::hm_command(self.0, l.as_ptr(), client) })
    }

    fn copy_out(
        &self,
        f: unsafe extern "C" fn(*mut c::HmSession, *mut u8, usize, *mut usize) -> i32,
    ) -> Result<Vec<u8>, String> {
        let mut len = 0usize;
        // SAFETY: a null buffer of capacity 0 asks for the length.
        unsafe { f(self.0, null_mut(), 0, &mut len) };
        let mut b = vec![0u8; len];
        // SAFETY: the buffer has `len` bytes.
        ok(unsafe { f(self.0, b.as_mut_ptr(), len, &mut len) })?;
        b.truncate(len);
        Ok(b)
    }

    pub fn command_log(&self) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.copy_out(c::hm_command_log)?).into_owned())
    }

    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        self.copy_out(c::hm_save_state)
    }

    pub fn restore_state(&self, blob: &[u8]) -> Result<(), String> {
        // SAFETY: valid pointer and length.
        ok(unsafe { c::hm_restore_state(self.0, blob.as_ptr(), blob.len()) })?;
        Ok(())
    }

    /// The next subscription warning, if any.
    pub fn warning(&self) -> Option<String> {
        // SAFETY: an open session; the string is valid until the next call.
        let w = unsafe { c::hm_warning(self.0) };
        // SAFETY: non-null C string.
        (!w.is_null()).then(|| unsafe { CStr::from_ptr(w) }.to_string_lossy().into_owned())
    }

    /// `hm_subscribe` with a JSON spec.
    pub fn subscribe(&self, spec: &str) -> Result<Sub, String> {
        let sp = cs(spec)?;
        let mut sub = null_mut();
        // SAFETY: valid pointers.
        ok(unsafe { c::hm_subscribe(self.0, sp.as_ptr(), &mut sub) })?;
        Ok(Sub(sub))
    }

    /// `hm_unsubscribe`: ends the stream and frees the handle.
    pub fn unsubscribe(&self, sub: Sub) {
        // SAFETY: a subscription of this session, not used afterwards.
        unsafe { c::hm_unsubscribe(self.0, sub.0) };
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session from hm_open, closed once.
        unsafe { c::hm_close(self.0) };
    }
}

/// A subscription (`hm_subscription*`). The engine thread creates and
/// frees it; its reader thread uses [`SubRef`].
pub struct Sub(*mut c::HmSubscription);

impl Sub {
    /// A reference for the reader thread. The engine thread frees the
    /// subscription only after joining that thread.
    pub fn reader(&self) -> SubRef {
        SubRef(self.0)
    }
}

/// The reading side of a subscription, for its reader thread.
#[derive(Clone, Copy)]
pub struct SubRef(*mut c::HmSubscription);

// SAFETY: the C API allows the subscription functions from any thread; the
// handle outlives the reader thread (see `Sub::reader`).
unsafe impl Send for SubRef {}

/// A snapshot (`hm_snapshot*`), released when dropped.
pub struct Snapshot(*mut c::HmSnapshot);

impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: from hm_sub_next, released once.
        unsafe { c::hm_snapshot_release(self.0) };
    }
}

impl SubRef {
    /// The next snapshot, waiting up to `timeout_ms`.
    pub fn next(&self, timeout_ms: i64) -> Result<Option<Snapshot>, String> {
        let mut s = null_mut();
        // SAFETY: a live subscription; `s` writable.
        Ok(match ok(unsafe { c::hm_sub_next(self.0, timeout_ms, &mut s) })? {
            1 => Some(Snapshot(s)),
            _ => None,
        })
    }

    pub fn closed(&self) -> bool {
        // SAFETY: a live subscription.
        (unsafe { c::hm_sub_closed(self.0) }) == 1
    }

    /// The element tables' names.
    pub fn tables(&self) -> Vec<String> {
        // SAFETY: a live subscription.
        let n = unsafe { c::hm_sub_tables(self.0) }.max(0);
        (0..n)
            .filter_map(|i| {
                // SAFETY: a live subscription; static strings.
                let p = unsafe { c::hm_sub_table_name(self.0, i) };
                // SAFETY: non-null C string.
                (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
            })
            .collect()
    }

    /// A catalog table (`nodes`, `links`, `codes`) as a record batch.
    pub fn catalog(&self, name: &str) -> Result<RecordBatch, String> {
        let n = cs(name)?;
        let (mut a, mut sc) = (FFI_ArrowArray::empty(), FFI_ArrowSchema::empty());
        // SAFETY: valid pointers; we own the exported structs.
        ok(unsafe { c::hm_sub_catalog(self.0, n.as_ptr(), &mut a, &mut sc) })?;
        import(a, sc)
    }
}

/// One table's import from snapshots: the schema is read from the first
/// export only (a table's schema never changes within a subscription), so
/// later snapshots import just the array.
pub struct TableImport {
    name: CString,
    schema: Option<(DataType, SchemaRef)>,
}

impl TableImport {
    pub fn new(name: &str) -> Result<TableImport, String> {
        Ok(TableImport { name: cs(name)?, schema: None })
    }

    /// The table of `snap` as a record batch (`f64` columns point into the
    /// ring slot until the batch is dropped).
    pub fn table(&mut self, snap: &Snapshot) -> Result<RecordBatch, String> {
        let mut a = FFI_ArrowArray::empty();
        let Some((dt, schema)) = &self.schema else {
            let mut sc = FFI_ArrowSchema::empty();
            // SAFETY: valid pointers; we own the exported structs.
            ok(unsafe { c::hm_snapshot_table(snap.0, self.name.as_ptr(), &mut a, &mut sc) })?;
            let b = import(a, sc)?;
            self.schema = Some((DataType::Struct(b.schema().fields().clone()), b.schema()));
            return Ok(b);
        };
        // the array only: hm.h allows a null schema
        // SAFETY: valid pointers; we own the exported array.
        ok(unsafe { c::hm_snapshot_table(snap.0, self.name.as_ptr(), &mut a, null_mut()) })?;
        // SAFETY: exported by hm with the data type read from the first export.
        let data = unsafe { from_ffi_and_data_type(a, dt.clone()) }.map_err(|e| e.to_string())?;
        RecordBatch::from(StructArray::from(data)).with_schema(schema.clone()).map_err(|e| e.to_string())
    }
}

/// Import a C Data Interface struct array as a record batch, keeping the
/// top-level schema metadata.
fn import(a: FFI_ArrowArray, sc: FFI_ArrowSchema) -> Result<RecordBatch, String> {
    let field = arrow_schema::Field::try_from(&sc).map_err(|e| e.to_string())?;
    // SAFETY: both structs were just exported by hm.
    let data = unsafe { from_ffi(a, &sc) }.map_err(|e| e.to_string())?;
    let s = StructArray::from(data);
    let b = RecordBatch::from(s);
    let schema = arrow_schema::Schema::new(b.schema().fields().clone()).with_metadata(field.metadata().clone());
    b.with_schema(std::sync::Arc::new(schema)).map_err(|e| e.to_string())
}

/// The engine's version (`hm_version`).
pub fn version() -> String {
    // SAFETY: a static C string.
    unsafe { CStr::from_ptr(c::hm_version()) }.to_string_lossy().into_owned()
}
