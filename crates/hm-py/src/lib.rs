//! The Python package `hm` (docs/INTEGRATION.md §7, §9; docs/BINDINGS.md).
//!
//! Built with PyO3 on the stable ABI (`abi3`, Python 3.11 and later: one
//! wheel per platform). No NumPy at build or run time: data leaves through
//! the Arrow PyCapsule Interface (`__arrow_c_array__`,
//! `__arrow_c_schema__`, `__arrow_c_stream__`), which PyArrow, Polars,
//! DuckDB, pandas and nanoarrow import without a copy, and through the
//! buffer protocol (`memoryview`, `numpy.frombuffer`). `f64` columns are
//! the ring slots' memory; a snapshot and everything taken from it keep
//! the slot held until they are all gone.
//!
//! The session layer is hm-capi's ([`hm_capi::session`]).

use arrow_array::ffi::FFI_ArrowSchema;
use arrow_array::ffi_stream::FFI_ArrowArrayStream;
use arrow_array::{Array, ArrayRef, RecordBatch, StructArray};
use hm_capi::export::{Exporter, TableStream, domain};
use hm_capi::session::{Session, Stop};
use hm_core::{Mode, ObserverId};
use hm_stream::{Field, HeldSnapshot, Reader};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyCapsule, PyDict, PyTuple};
use std::ffi::{CStr, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn err(e: impl std::fmt::Display) -> PyErr {
    PyRuntimeError::new_err(e.to_string())
}

/// A session that may move between threads. It is `!Send` only because
/// the engine source may hold `Rc`s (a report writer's run log), all of
/// them owned by the session itself; none ever leaves it. Behind the
/// `Mutex` of [`Simulation`] only one thread uses it at a time.
struct SendSession(Session);
// SAFETY: see above: every `Rc` is internal to the session and is only
// touched by the thread holding the mutex.
unsafe impl Send for SendSession {}

/// One run of one model.
///
/// `Simulation(inp, settings=None, mode="D0", track_hash=False)`: `inp` is
/// the path of an `.inp` file (str or os.PathLike) or its text as bytes;
/// `settings` a list of `"KEY=VALUE"` (as `hm dump --set`). An input or
/// set-up error still makes a Simulation, without steps: see `open_error`.
///
/// Thread use: `pause()` works from any thread at any time (e.g. a
/// subscription callback during `run()`); every other method raises
/// RuntimeError while another thread is running the simulation.
#[pyclass(frozen, module = "hm")]
struct Simulation {
    s: Mutex<SendSession>,
    pause: Arc<AtomicBool>,
    callback_error: Arc<Mutex<Option<PyErr>>>,
    /// The callback threads of its subscriptions (shared with them).
    callbacks: Mutex<Vec<CallbackSlot>>,
}

/// A subscription's callback thread, if it has one.
type CallbackSlot = Arc<Mutex<Option<std::thread::JoinHandle<()>>>>;

/// Wait (GIL released) until a callback thread has delivered everything;
/// its stream must have ended.
fn join(py: Python<'_>, slot: &CallbackSlot) -> PyResult<()> {
    let t = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    match t {
        Some(t) => py.detach(|| t.join()).map_err(|_| err("a callback thread panicked")),
        None => Ok(()),
    }
}

impl Simulation {
    /// End every stream and wait until every callback has delivered the
    /// snapshots left in its ring.
    fn drain(&self, py: Python<'_>) -> PyResult<()> {
        self.lock()?.0.close_streams();
        let slots: Vec<CallbackSlot> = self.callbacks.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for c in &slots {
            join(py, c)?;
        }
        Ok(())
    }

    /// Issue the session's warnings as Python RuntimeWarnings.
    fn warn(&self, py: Python<'_>) -> PyResult<()> {
        let w = self.lock()?.0.take_warnings();
        for msg in w {
            let cat = py.get_type::<pyo3::exceptions::PyRuntimeWarning>();
            py.import("warnings")?.call_method1("warn", (msg, cat, 2))?;
        }
        Ok(())
    }

    fn lock(&self) -> PyResult<std::sync::MutexGuard<'_, SendSession>> {
        match self.s.try_lock() {
            Ok(g) => Ok(g),
            Err(std::sync::TryLockError::Poisoned(p)) => Ok(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                Err(err("the simulation is running in another thread: pause it first"))
            }
        }
    }
}

#[pymethods]
impl Simulation {
    #[new]
    #[pyo3(signature = (inp, settings=None, mode="D0", track_hash=false, units="metric", flow_units=None))]
    fn new(
        inp: &Bound<'_, PyAny>,
        settings: Option<Vec<String>>,
        mode: &str,
        track_hash: bool,
        units: &str,
        flow_units: Option<&str>,
    ) -> PyResult<Self> {
        let bytes: Vec<u8> = if let Ok(b) = inp.cast::<PyBytes>() {
            b.as_bytes().to_vec()
        } else {
            let path: std::path::PathBuf = inp.extract()?;
            std::fs::read(&path).map_err(|e| PyValueError::new_err(format!("{}: {e}", path.display())))?
        };
        let mode = Mode::parse(mode).ok_or_else(|| PyValueError::new_err(format!("unknown mode {mode}")))?;
        let settings = settings.unwrap_or_default();
        let sets: Vec<&str> = settings.iter().map(String::as_str).collect();
        let mut s = Session::open(&bytes, &sets, mode, track_hash).map_err(PyValueError::new_err)?;
        s.set_units(hm_stream::Units::parse(units, flow_units).map_err(PyValueError::new_err)?);
        let pause = s.pause_handle();
        let sim = Simulation {
            s: Mutex::new(SendSession(s)),
            pause,
            callback_error: Arc::new(Mutex::new(None)),
            callbacks: Mutex::new(vec![]),
        };
        // e.g. the input asks for a quality analysis, which hm does not run
        sim.warn(inp.py())?;
        Ok(sim)
    }

    /// EPANET's error code if the input or set-up failed, else None.
    #[getter]
    fn open_error(&self) -> PyResult<Option<i32>> {
        Ok(self.lock()?.0.open_error())
    }

    /// The hydraulic time (s).
    #[getter]
    fn time(&self) -> PyResult<i64> {
        Ok(self.lock()?.0.time())
    }

    /// Steps run so far.
    #[getter]
    fn step_index(&self) -> PyResult<u64> {
        Ok(self.lock()?.0.step_index())
    }

    /// True once the run is over.
    #[getter]
    fn done(&self) -> PyResult<bool> {
        Ok(self.lock()?.0.is_done())
    }

    /// Node IDs in EPANET's order.
    #[getter]
    fn node_ids(&self) -> PyResult<Vec<String>> {
        Ok(self.lock()?.0.model().map_err(err)?.meta.node_ids.clone())
    }

    /// Link IDs in EPANET's order.
    #[getter]
    fn link_ids(&self) -> PyResult<Vec<String>> {
        Ok(self.lock()?.0.model().map_err(err)?.meta.link_ids.clone())
    }

    fn check_callbacks(&self) -> PyResult<()> {
        match self.callback_error.lock().unwrap().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// One step (`EN_runH` + `EN_nextH`): a dict (step, t, tstep, code),
    /// or None once the run is over.
    fn step<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
        let mut g = self.lock()?;
        let sess: &mut SendSession = &mut g;
        let r = py.detach(move || {
            let sess = sess; // capture the whole SendSession, not the field
            sess.0.step()
        });
        let done = g.0.is_done();
        drop(g);
        self.warn(py)?;
        if done {
            // the run is over: every callback delivers what is left first
            self.drain(py)?;
        }
        self.check_callbacks()?;
        let Some(r) = r.map_err(err)? else { return Ok(None) };
        let d = PyDict::new(py);
        d.set_item("step", r.step)?;
        d.set_item("t", r.t)?;
        d.set_item("tstep", r.tstep)?;
        d.set_item("code", r.code)?;
        Ok(Some(d))
    }

    /// Run until the end ("ended"), a `pause()` ("paused") or, with
    /// `until`, the first step boundary at or after `until` s
    /// ("reached"). The GIL is released while stepping, so subscription
    /// callbacks run meanwhile; an exception in one stops the run and is
    /// raised here.
    #[pyo3(signature = (until=None))]
    fn run(&self, py: Python<'_>, until: Option<i64>) -> PyResult<&'static str> {
        let mut g = self.lock()?;
        let sess: &mut SendSession = &mut g;
        let r = py.detach(move || {
            let sess = sess;
            sess.0.run(until)
        });
        drop(g);
        self.warn(py)?;
        if matches!(r, Ok(Stop::Ended)) {
            // "ended" means every callback has delivered everything
            self.drain(py)?;
        }
        self.check_callbacks()?;
        Ok(match r.map_err(err)? {
            Stop::Ended => "ended",
            Stop::Paused => "paused",
            Stop::Reached => "reached",
        })
    }

    /// Ask `run()` to stop at the next step boundary (any thread, e.g. a
    /// callback).
    fn pause(&self) {
        self.pause.store(true, Ordering::Release);
    }

    /// Apply a command between steps: `"KIND ID [INDEX] VALUE [VALUE]"`
    /// (docs/COMMANDS.md), e.g. `"link_status P1 0"`, values in the
    /// simulation's units (metric by default), logged in the model's units
    /// as applied. Returns EPANET's code
    /// (0 = applied and logged).
    #[pyo3(signature = (line, client=0))]
    fn command(&self, line: &str, client: u32) -> PyResult<i32> {
        self.lock()?.0.apply_text(line, client).map_err(err)
    }

    /// The command log as text, for `hm replay`.
    fn command_log(&self) -> PyResult<String> {
        self.lock()?.0.command_log_text().map_err(err)
    }

    /// (steps, run hash as hex, last code), as `hm` and the manifest give
    /// them (needs `track_hash=True`).
    fn run_hash(&self) -> PyResult<(u32, String, i32)> {
        let r = self.lock()?.0.run_hash().map_err(err)?;
        Ok((r.step, format!("{:016x}", r.run_hash), r.last_code))
    }

    /// The state blob between two steps.
    fn save_state<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let b = self.lock()?.0.save_state().map_err(err)?;
        Ok(PyBytes::new(py, &b))
    }

    /// The units of this simulation's interfaces: "metric" (the default),
    /// "model" or "internal" (docs/INTEGRATION.md §5a), with the metric
    /// flow unit (e.g. "metric LPS").
    #[getter]
    fn units(&self) -> PyResult<String> {
        Ok(match self.lock()?.0.units() {
            hm_stream::Units::Metric(f) => format!("metric {}", f.keyword()),
            u => u.name().to_string(),
        })
    }

    /// Choose the units of later subscriptions (without `units`) and of
    /// command values.
    #[pyo3(signature = (units, flow_units=None))]
    fn set_units(&self, units: &str, flow_units: Option<&str>) -> PyResult<()> {
        let u = hm_stream::Units::parse(units, flow_units).map_err(PyValueError::new_err)?;
        self.lock()?.0.set_units(u);
        Ok(())
    }

    /// Continue from a state blob of the same input and settings.
    fn restore_state(&self, blob: &[u8]) -> PyResult<()> {
        self.lock()?.0.restore_state(blob).map_err(err)
    }

    /// Subscribe: `fields` (names, default all), `nodes`/`links` (IDs or
    /// 0-based indices, default all), `units` ("metric", "model" or
    /// "internal"; default: the simulation's, metric unless chosen
    /// otherwise) and `flow_units` (metric: "LPS", "LPM", "MLD", "CMH",
    /// "CMD", "CMS"),
    /// `delivery` ("record": every step, lossless, the engine waits for a
    /// slow reader; "display": frames on demand, the engine never waits),
    /// `slots`, `rate` ({"every_steps": n} | {"every_seconds": s} |
    /// {"per_second": f}), `phase`, `events`. With `callback`, a reader
    /// thread calls `callback(snapshot)` for every snapshot.
    #[pyo3(signature = (fields=None, nodes=None, links=None, units=None, flow_units=None, delivery="record", slots=8, rate=None, phase="solved", events=true, callback=None))]
    #[allow(clippy::too_many_arguments)]
    fn subscribe(
        &self,
        py: Python<'_>,
        fields: Option<Bound<'_, PyAny>>,
        nodes: Option<Bound<'_, PyAny>>,
        links: Option<Bound<'_, PyAny>>,
        units: Option<&str>,
        flow_units: Option<&str>,
        delivery: &str,
        slots: usize,
        rate: Option<Bound<'_, PyAny>>,
        phase: &str,
        events: bool,
        callback: Option<Py<PyAny>>,
    ) -> PyResult<Subscription> {
        let d = PyDict::new(py);
        if let Some(f) = fields {
            d.set_item("fields", f)?;
        }
        if let Some(n) = nodes {
            d.set_item("nodes", n)?;
        }
        if let Some(l) = links {
            d.set_item("links", l)?;
        }
        if let Some(u) = units {
            d.set_item("units", u)?;
        }
        if let Some(f) = flow_units {
            d.set_item("flow_units", f)?;
        }
        d.set_item("delivery", delivery)?;
        d.set_item("slots", slots)?;
        if let Some(r) = rate {
            d.set_item("rate", r)?;
        }
        d.set_item("phase", phase)?;
        d.set_item("events", events)?;
        let json: String = py.import("json")?.call_method1("dumps", (d,))?.extract()?;
        let mut g = self.lock()?;
        let m = g.0.model().map_err(err)?;
        let spec = hm_capi::spec::spec_from_json(m, &json, g.0.units()).map_err(PyValueError::new_err)?;
        let exporter = Arc::new(Exporter::new(m, &spec));
        let catalog = hm_stream::encode::catalog(m, &spec).map_err(err)?;
        let (id, reader) = g.0.subscribe(spec).map_err(err)?;
        drop(g);
        let reader = Arc::new(reader);
        let thread: CallbackSlot = Arc::default();
        self.callbacks.lock().unwrap_or_else(|e| e.into_inner()).push(thread.clone());
        if let Some(cb) = callback {
            let (r, e, errs, pause) =
                (reader.clone(), exporter.clone(), self.callback_error.clone(), self.pause.clone());
            *thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::spawn(move || {
                // This loop must not die: in record mode the engine waits
                // for it. A failing callback (an exception, or a panic that
                // PyO3 re-raises) stops the run through the pause flag, and
                // the snapshots after it are released unread.
                while let Some(s) = r.next_owned() {
                    let snap = Snapshot { snap: Arc::new(s), exporter: e.clone() };
                    if errs.lock().map(|e| e.is_some()).unwrap_or(true) {
                        continue;
                    }
                    let call = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        Python::attach(|py| cb.call1(py, (snap,)).err())
                    }));
                    let failed = match call {
                        Ok(e) => e,
                        Err(_) => Some(err("the subscription callback panicked")),
                    };
                    if let Some(x) = failed {
                        if let Ok(mut e) = errs.lock() {
                            e.get_or_insert(x);
                        }
                        pause.store(true, Ordering::Release);
                    }
                }
            }));
        }
        let has_callback = thread.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        Ok(Subscription { id: Some(id), reader, exporter, catalog, thread, has_callback })
    }

    /// End a subscription (its stream ends; a callback thread finishes).
    fn unsubscribe(&self, py: Python<'_>, sub: &mut Subscription) -> PyResult<()> {
        if let Some(id) = sub.id.take() {
            // already ended (e.g. with the run, or by close_streams): fine
            let _ = self.lock()?.0.unsubscribe(id);
        }
        join(py, &sub.thread)?;
        self.callbacks.lock().unwrap_or_else(|e| e.into_inner()).retain(|c| !Arc::ptr_eq(c, &sub.thread));
        self.check_callbacks()
    }

    /// End every subscription's stream and wait until each callback has
    /// delivered the snapshots left in its ring (a recorder is then
    /// complete). The run itself stays usable. `run()` and `step()` do the
    /// same when the run ends.
    fn close_streams(&self, py: Python<'_>) -> PyResult<()> {
        self.drain(py)?;
        self.check_callbacks()
    }
}

/// A subscription: iterate it (or call `next`) for snapshots; `stream(table)`
/// gives an Arrow stream of one table; `catalog(name)` the IDs and codes.
#[pyclass(module = "hm")]
struct Subscription {
    id: Option<ObserverId>,
    reader: Arc<Reader>,
    exporter: Arc<Exporter>,
    catalog: Vec<(&'static str, RecordBatch)>,
    thread: CallbackSlot,
    has_callback: bool,
}

#[pymethods]
impl Subscription {
    /// The next snapshot (waits; `timeout` in seconds), or None when the
    /// stream has ended (or the timeout passed).
    #[pyo3(signature = (timeout=None))]
    fn next(&self, py: Python<'_>, timeout: Option<f64>) -> PyResult<Option<Snapshot>> {
        if self.has_callback {
            return Err(err("this subscription delivers to its callback"));
        }
        let r = self.reader.clone();
        let s = py.detach(move || match timeout {
            None => r.next_owned(),
            Some(t) => r.next_owned_timeout(Duration::from_secs_f64(t.max(0.0))),
        });
        Ok(s.map(|s| Snapshot { snap: Arc::new(s), exporter: self.exporter.clone() }))
    }

    /// A snapshot if one is ready now (display mode: also asks for one).
    fn try_next(&self) -> Option<Snapshot> {
        self.reader.try_next_owned().map(|s| Snapshot { snap: Arc::new(s), exporter: self.exporter.clone() })
    }

    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Snapshot>> {
        self.next(py, None)
    }

    /// The element tables (`nodes`, `links`, ...).
    #[getter]
    fn tables(&self) -> Vec<&'static str> {
        self.exporter.tables()
    }

    /// True once the stream has ended.
    #[getter]
    fn closed(&self) -> bool {
        self.reader.is_closed()
    }

    /// Steps not delivered (display mode).
    #[getter]
    fn lost(&self) -> u64 {
        self.reader.lost()
    }

    /// The catalog table `nodes`, `links` or `codes` (an Arrow array).
    fn catalog(&self, name: &str) -> PyResult<ArrowTable> {
        let b = self
            .catalog
            .iter()
            .find(|(n, _)| n.strip_prefix("catalog_") == Some(name))
            .ok_or_else(|| PyValueError::new_err(format!("no catalog table {name:?}")))?;
        Ok(ArrowTable::new(b.1.clone()))
    }

    /// One table as an Arrow stream (`__arrow_c_stream__`), one batch per
    /// snapshot; reading blocks for the next. Subscribe once per streamed
    /// table: other tables are not in it.
    fn stream(&self, table: &str) -> PyResult<ArrowStream> {
        let d = domain(table).ok_or_else(|| PyValueError::new_err(format!("unknown table {table:?}")))?;
        let ts = TableStream::new(self.reader.clone(), self.exporter.clone(), d).map_err(PyValueError::new_err)?;
        Ok(ArrowStream { inner: Mutex::new(Some(ts)) })
    }
}

/// One step's results. `table(name)` gives a table and `column(field)` one
/// field (both Arrow arrays; `f64` columns are the ring slot's memory);
/// `step`, `t`, `tstep`, `code`, `skipped`, `seq` describe the step.
#[pyclass(module = "hm", frozen)]
struct Snapshot {
    snap: Arc<HeldSnapshot>,
    exporter: Arc<Exporter>,
}

#[pymethods]
impl Snapshot {
    #[getter]
    fn step(&self) -> u64 {
        self.snap.meta.step
    }
    #[getter]
    fn t(&self) -> i64 {
        self.snap.meta.t
    }
    #[getter]
    fn tstep(&self) -> i64 {
        self.snap.meta.tstep
    }
    #[getter]
    fn code(&self) -> i32 {
        self.snap.meta.code
    }
    #[getter]
    fn seq(&self) -> u64 {
        self.snap.meta.seq
    }
    #[getter]
    fn skipped(&self) -> u64 {
        self.snap.meta.skipped
    }
    /// The subscribed field names.
    #[getter]
    fn fields(&self) -> Vec<&'static str> {
        self.snap.fields().iter().map(|f| f.name()).collect()
    }

    /// A table (`nodes`, `links`, `tanks`, `links_tanks`, `pumps`,
    /// `scalars`, `steps`, `events`) as an Arrow struct array.
    fn table(&self, name: &str) -> PyResult<ArrowTable> {
        let b = match name {
            "steps" => self.exporter.steps_batch(&self.snap.meta),
            "events" => self.exporter.events_batch(&self.snap.meta),
            t => {
                let d = domain(t).ok_or_else(|| PyValueError::new_err(format!("unknown table {t:?}")))?;
                self.exporter.batch(&self.snap, d)
            }
        }
        .map_err(err)?;
        Ok(ArrowTable::new(b))
    }

    /// One field's values, all elements of the subscription, as an Arrow
    /// array that also offers the buffer protocol.
    fn column(&self, field: &str) -> PyResult<Column> {
        let f = Field::from_name(field).ok_or_else(|| PyValueError::new_err(format!("unknown field {field:?}")))?;
        let a = self
            .exporter
            .field_array(&self.snap, f)
            .ok_or_else(|| PyValueError::new_err(format!("{field} is not subscribed")))?;
        Ok(Column::new(a))
    }

    fn __getitem__(&self, field: &str) -> PyResult<Column> {
        self.column(field)
    }
}

fn capsule<'py, T: 'static + Send>(py: Python<'py>, v: T, name: &'static CStr) -> PyResult<Bound<'py, PyCapsule>> {
    PyCapsule::new_with_value(py, v, name)
}

fn export<'py>(py: Python<'py>, a: &dyn Array) -> PyResult<Bound<'py, PyTuple>> {
    let (arr, sch) = arrow_array::ffi::to_ffi(&a.to_data()).map_err(err)?;
    let s = capsule(py, sch, c"arrow_schema")?;
    let a = capsule(py, arr, c"arrow_array")?;
    PyTuple::new(py, [s.into_any(), a.into_any()])
}

fn schema_capsule<'py>(py: Python<'py>, dt: &arrow_schema::DataType) -> PyResult<Bound<'py, PyCapsule>> {
    let s = FFI_ArrowSchema::try_from(dt).map_err(err)?;
    capsule(py, s, c"arrow_schema")
}

/// An Arrow struct array (a table of one snapshot, or a catalog table):
/// `pyarrow.array(t)`, `pyarrow.record_batch(t)`, `polars.DataFrame(...)`.
#[pyclass(module = "hm", frozen)]
struct ArrowTable {
    array: Arc<StructArray>,
    batch: RecordBatch,
}

impl ArrowTable {
    fn new(b: RecordBatch) -> ArrowTable {
        ArrowTable { array: Arc::new(StructArray::from(b.clone())), batch: b }
    }
}

#[pymethods]
impl ArrowTable {
    #[pyo3(signature = (requested_schema=None))]
    fn __arrow_c_array__<'py>(
        &self,
        py: Python<'py>,
        requested_schema: Option<Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyTuple>> {
        let _ = requested_schema; // the producer's own schema is offered
        let (a, sc) = hm_capi::export::ffi_batch(self.batch.clone()).map_err(err)?;
        let s = capsule(py, sc, c"arrow_schema")?;
        let a = capsule(py, a, c"arrow_array")?;
        PyTuple::new(py, [s.into_any(), a.into_any()])
    }

    fn __arrow_c_schema__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyCapsule>> {
        let sc = hm_capi::export::ffi_batch(self.batch.slice(0, 0)).map_err(err)?.1;
        capsule(py, sc, c"arrow_schema")
    }

    fn __len__(&self) -> usize {
        self.array.len()
    }

    /// The column names.
    #[getter]
    fn names(&self) -> Vec<String> {
        self.array.column_names().iter().map(|s| s.to_string()).collect()
    }

    /// One column (an Arrow array with the buffer protocol).
    fn column(&self, name: &str) -> PyResult<Column> {
        let a = self.array.column_by_name(name).ok_or_else(|| PyValueError::new_err(format!("no column {name:?}")))?;
        Ok(Column::new(a.clone()))
    }

    fn __getitem__(&self, name: &str) -> PyResult<Column> {
        self.column(name)
    }
}

/// One Arrow array (a column). Besides the PyCapsule interface it offers
/// the buffer protocol: `memoryview(c)` / `numpy.frombuffer(c)` read its
/// values (`f64` columns without a copy, format `d`; codes `B`, integers
/// `q`; a fixed-size list gives its flat values). `address` is the values'
/// memory address.
#[pyclass(module = "hm", frozen)]
struct Column {
    array: ArrayRef,
    // the flat primitive values behind the buffer protocol
    values: ArrayRef,
    shape: [ffi::Py_ssize_t; 1],
    strides: [ffi::Py_ssize_t; 1],
}

impl Column {
    fn new(array: ArrayRef) -> Column {
        let values = match array.as_any().downcast_ref::<arrow_array::FixedSizeListArray>() {
            Some(l) => l.values().slice(l.offset() * l.value_length() as usize, l.len() * l.value_length() as usize),
            None => array.clone(),
        };
        let item = values.data_type().primitive_width().unwrap_or(1) as ffi::Py_ssize_t;
        let n = values.len() as ffi::Py_ssize_t;
        Column { array, values, shape: [n], strides: [item] }
    }

    fn ptr_len(&self) -> (*const u8, usize, &'static CStr, usize) {
        let d = self.values.to_data();
        let w = self.values.data_type().primitive_width().unwrap_or(1);
        let fmt: &'static CStr = match self.values.data_type() {
            arrow_schema::DataType::Float64 => c"d",
            arrow_schema::DataType::Float32 => c"f",
            arrow_schema::DataType::UInt8 => c"B",
            arrow_schema::DataType::Int64 => c"q",
            arrow_schema::DataType::Int32 => c"i",
            arrow_schema::DataType::UInt64 => c"Q",
            _ => c"B",
        };
        let b = &d.buffers()[0];
        // SAFETY: the offset is within the buffer (arrow's invariant).
        let p = unsafe { b.as_ptr().add(d.offset() * w) };
        (p, d.len() * w, fmt, w)
    }
}

#[pymethods]
impl Column {
    #[pyo3(signature = (requested_schema=None))]
    fn __arrow_c_array__<'py>(
        &self,
        py: Python<'py>,
        requested_schema: Option<Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyTuple>> {
        let _ = requested_schema;
        export(py, self.array.as_ref())
    }

    fn __arrow_c_schema__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyCapsule>> {
        schema_capsule(py, self.array.data_type())
    }

    fn __len__(&self) -> usize {
        self.array.len()
    }

    /// The memory address of the first value.
    #[getter]
    fn address(&self) -> usize {
        self.ptr_len().0 as usize
    }

    /// The values as a list (a copy; for small selections).
    fn to_list(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let d = self.values.to_data();
        let n = d.len();
        let v = &self.values;
        Ok(match v.data_type() {
            arrow_schema::DataType::Float64 => {
                let a = v.as_any().downcast_ref::<arrow_array::Float64Array>().unwrap();
                a.values()[..n].to_vec().into_pyobject(py)?.into_any().unbind()
            }
            arrow_schema::DataType::UInt8 => {
                let a = v.as_any().downcast_ref::<arrow_array::UInt8Array>().unwrap();
                a.values()[..n].to_vec().into_pyobject(py)?.into_any().unbind()
            }
            arrow_schema::DataType::Int64 => {
                let a = v.as_any().downcast_ref::<arrow_array::Int64Array>().unwrap();
                a.values()[..n].to_vec().into_pyobject(py)?.into_any().unbind()
            }
            arrow_schema::DataType::Int32 => {
                let a = v.as_any().downcast_ref::<arrow_array::Int32Array>().unwrap();
                a.values()[..n].to_vec().into_pyobject(py)?.into_any().unbind()
            }
            t => return Err(err(format!("to_list: {t} not supported"))),
        })
    }

    /// The buffer protocol (read-only, one-dimensional, C-contiguous).
    ///
    /// # Safety
    /// Called by CPython with a valid `view`.
    unsafe fn __getbuffer__(slf: Bound<'_, Self>, view: *mut ffi::Py_buffer, flags: c_int) -> PyResult<()> {
        if (flags & ffi::PyBUF_WRITABLE) == ffi::PyBUF_WRITABLE {
            return Err(pyo3::exceptions::PyBufferError::new_err("the values are read-only"));
        }
        let me = slf.get();
        let (p, len, fmt, w) = me.ptr_len();
        // SAFETY: CPython passes a writable Py_buffer; the pointers we
        // store stay valid while `obj` (a reference to this Column, which
        // owns the array and so the ring slot) is held by the view.
        unsafe {
            (*view).obj = slf.clone().into_any().into_ptr();
            (*view).buf = p as *mut std::ffi::c_void;
            (*view).len = len as ffi::Py_ssize_t;
            (*view).readonly = 1;
            (*view).itemsize = w as ffi::Py_ssize_t;
            (*view).format = if (flags & ffi::PyBUF_FORMAT) == ffi::PyBUF_FORMAT {
                fmt.as_ptr() as *mut _
            } else {
                std::ptr::null_mut()
            };
            (*view).ndim = 1;
            (*view).shape = if (flags & ffi::PyBUF_ND) == ffi::PyBUF_ND {
                me.shape.as_ptr() as *mut _
            } else {
                std::ptr::null_mut()
            };
            (*view).strides = if (flags & ffi::PyBUF_STRIDES) == ffi::PyBUF_STRIDES {
                me.strides.as_ptr() as *mut _
            } else {
                std::ptr::null_mut()
            };
            (*view).suboffsets = std::ptr::null_mut();
            (*view).internal = std::ptr::null_mut();
        }
        Ok(())
    }

    /// # Safety
    /// Called by CPython.
    unsafe fn __releasebuffer__(&self, _view: *mut ffi::Py_buffer) {}
}

/// An Arrow stream of one table (`__arrow_c_stream__`; usable once).
#[pyclass(module = "hm", frozen)]
struct ArrowStream {
    inner: Mutex<Option<TableStream>>,
}

#[pymethods]
impl ArrowStream {
    #[pyo3(signature = (requested_schema=None))]
    fn __arrow_c_stream__<'py>(
        &self,
        py: Python<'py>,
        requested_schema: Option<Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyCapsule>> {
        let _ = requested_schema;
        let ts = self.inner.lock().unwrap().take().ok_or_else(|| err("the stream was already taken"))?;
        let s = FFI_ArrowArrayStream::new(Box::new(ts));
        capsule(py, s, c"arrow_array_stream")
    }
}

/// The engine and EPANET versions.
#[pyfunction]
fn version() -> String {
    format!("hm {} (abi3; EPANET {})", env!("CARGO_PKG_VERSION"), hm_core::EPANET_COMMIT)
}

#[pymodule]
fn hm(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Simulation>()?;
    m.add_class::<Subscription>()?;
    m.add_class::<Snapshot>()?;
    m.add_class::<ArrowTable>()?;
    m.add_class::<Column>()?;
    m.add_class::<ArrowStream>()?;
    m.add_function(wrap_pyfunction!(version, m)?)?;
    Ok(())
}
