//! Writing `.eor` dumps from a running simulation.
//!
//! [`write_dump`] is the Rust twin of the main loop in `oracle/src/oracle.c`:
//!
//! ```text
//! do {
//!     runH            -> t, code        (Newton solve at time t)
//!     capture arrays  (solved state at t, before nextH moves tanks)
//!     nextH           -> tstep, code
//!     write S/F record
//!     stop on a code > 100
//! } while tstep > 0
//! ```
//!
//! A run that fails at input or set-up writes an `X` record instead.
//!
//! Pause and resume (M7): [`write_dump_with`] calls a hook at every step
//! boundary (after `nextH`, before the next `runH`), where the source's
//! state can be saved with [`DumpSource::save_state`]. The dump's hash
//! chain ([`Resume`]) goes into the blob's extension ([`chain_ext`]), so a
//! dump written after [`DumpSource::restore_state`] starts at the paused
//! step and still ends with the run hash of the whole run.

use hm_oracle_format::{
    ArrayData, Build, Counts, EndRecord, Error, Header, Level, Resume, StepArray, StepInfo, Writer, iter_registry,
};
use std::io::Write;

/// EPANET codes from opening the model and hydraulics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenCodes {
    /// `EN_open` (input) code; above 100 is an error.
    pub open_error: i32,
    /// First error from applying the `--set` overrides.
    pub setting_error: i32,
    /// `EN_openH`/`EN_initH` code; nonzero is an error.
    pub openh_error: i32,
}

impl OpenCodes {
    /// The code of the `X` record, if the run cannot start.
    pub fn fatal(&self) -> Option<i32> {
        if self.open_error > 100 {
            Some(self.open_error)
        } else if self.openh_error != 0 {
            Some(self.openh_error)
        } else {
            None
        }
    }
}

/// Receives the solver's arrays inside each Newton iteration (`--level iter`),
/// in the iteration registry's order.
pub trait IterSink {
    /// One hook call.
    fn record(&mut self, iteration: i32, stage: u8, code: i32, arrays: &[ArrayData<'_>]);
}

/// Why a dump could not be completed.
#[derive(Debug)]
pub enum DumpError {
    /// Writing failed or the source broke the format.
    Format(Error),
    /// The engine cannot run this case to the end yet.
    Unavailable(String),
}

impl From<Error> for DumpError {
    fn from(e: Error) -> Self {
        DumpError::Format(e)
    }
}

impl std::fmt::Display for DumpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DumpError::Format(e) => write!(f, "{e}"),
            DumpError::Unavailable(m) => f.write_str(m),
        }
    }
}

/// A simulation that can be dumped: the engine, or a replay of an existing
/// dump (tests).
pub trait DumpSource {
    /// Network sizes; `coeffs` is 0 if hydraulics did not open.
    fn counts(&self) -> Counts;
    /// Node IDs in index order (empty if the input did not open).
    fn node_ids(&self) -> &[String];
    /// Link IDs in index order.
    fn link_ids(&self) -> &[String];
    /// Codes from opening.
    fn codes(&self) -> OpenCodes;
    /// `EN_runH`: solve at the current time. Returns the time and the code.
    /// With a sink, report every Newton iteration to it.
    fn run_h(&mut self, iters: Option<&mut dyn IterSink>) -> (i64, i32);
    /// One array of the solved state, exactly as the registry describes it.
    fn step_array(&self, a: StepArray) -> ArrayData<'_>;
    /// `EN_nextH`: advance. Returns the time step (0 at the end) and the
    /// code, or why the source cannot advance.
    fn next_h(&mut self) -> Result<(i64, i32), String>;
    /// The complete run state as a blob (between steps), carrying `ext`.
    /// `None` if this source cannot save.
    fn save_state(&self, _ext: &[u8]) -> Option<Vec<u8>> {
        None
    }
    /// Continue from a blob written by [`DumpSource::save_state`] for the
    /// same input and settings. Returns its `ext`.
    fn restore_state(&mut self, _blob: &[u8]) -> Result<Vec<u8>, String> {
        Err("this source cannot restore a saved state".into())
    }
}

const CHAIN_TAG: &[u8; 8] = b"EORCHAIN";

/// The dump's hash chain as blob extension bytes: tag, step, run hash,
/// last code (little-endian).
pub fn chain_ext(r: &Resume) -> Vec<u8> {
    let mut v = CHAIN_TAG.to_vec();
    v.extend_from_slice(&r.step.to_le_bytes());
    v.extend_from_slice(&r.run_hash.to_le_bytes());
    v.extend_from_slice(&r.last_code.to_le_bytes());
    v
}

/// The inverse of [`chain_ext`].
pub fn parse_chain_ext(b: &[u8]) -> Result<Resume, String> {
    if b.len() != 24 || &b[..8] != CHAIN_TAG {
        return Err("the state blob carries no dump hash chain (not written by `hm run --pause-at`)".into());
    }
    Ok(Resume {
        step: u32::from_le_bytes(b[8..12].try_into().unwrap()),
        run_hash: u64::from_le_bytes(b[12..20].try_into().unwrap()),
        last_code: i32::from_le_bytes(b[20..24].try_into().unwrap()),
    })
}

/// What [`write_dump_with`]'s boundary hook asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    /// Run the next step.
    Continue,
    /// End the dump here (no further steps).
    Stop,
}

/// What to put into the dump besides the simulation.
#[derive(Clone, Debug, Default)]
pub struct DumpOptions {
    /// Case name.
    pub case: String,
    /// Input path as given on the command line.
    pub input: String,
    /// SHA-256 of the input, hex.
    pub input_sha256: String,
    /// `--set` overrides: key and raw value text, in order.
    pub settings: Vec<(String, String)>,
    /// Determinism mode name (`D0` or `portable`).
    pub mode: String,
    /// `hashes` or `full`.
    pub level: Level,
    /// First step with full arrays.
    pub from_step: i32,
    /// Last step with full arrays; -1 = to the end.
    pub to_step: i32,
    /// Set when the source was restored from a paused run: the dump starts
    /// at `resume.step` and continues its hash chain.
    pub resume: Option<Resume>,
}

/// The header `hm` writes for `src`.
pub fn header_for(src: &dyn DumpSource, o: &DumpOptions) -> Header {
    let codes = src.codes();
    let counts = src.counts();
    let mut h = Header::new();
    h.case = o.case.clone();
    h.input = o.input.clone();
    h.input_sha256 = o.input_sha256.clone();
    h.settings = o.settings.clone();
    h.epanet_commit = hm_core::EPANET_COMMIT.to_string();
    h.variant = "hm".into();
    h.mode = Some(o.mode.clone());
    h.resume = o.resume;
    h.build = Build {
        cc: env!("HM_RUSTC_VERSION").to_string(),
        cflags: format!(
            "hm {} {}",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) { "debug" } else { "release" }
        ),
        glibc: crate::platform::glibc_version(),
    };
    h.open_error = codes.open_error;
    h.setting_error = codes.setting_error;
    h.openh_error = codes.openh_error;
    h.level = o.level;
    h.from_step = o.from_step;
    h.to_step = o.to_step;
    h.counts = counts;
    h.step_arrays = hm_oracle_format::step_registry(&counts);
    if o.level == Level::Iter {
        h.iter_arrays = iter_registry(&counts);
    }
    h.node_ids = src.node_ids().to_vec();
    h.link_ids = src.link_ids().to_vec();
    h
}

/// Writes `I` records for the current step.
struct IterWriter<'w, W: Write> {
    w: &'w mut Writer<W>,
    step: u32,
    err: Option<Error>,
}

impl<W: Write> IterSink for IterWriter<'_, W> {
    fn record(&mut self, iteration: i32, stage: u8, code: i32, arrays: &[ArrayData<'_>]) {
        if self.err.is_none()
            && let Err(e) = self.w.write_iter(self.step, iteration, stage, code, arrays)
        {
            self.err = Some(e);
        }
    }
}

/// Run `src` to the end and write the dump to `out`.
pub fn write_dump<W: Write>(src: &mut dyn DumpSource, o: &DumpOptions, out: W) -> Result<EndRecord, DumpError> {
    write_dump_with(src, o, out, &mut |_, _| Boundary::Continue)
}

/// [`write_dump`], calling `at_boundary` before every step after the first
/// one written, with the hash chain up to that step. The hook may save the
/// source's state, or replace its state, or stop the dump.
pub fn write_dump_with<W: Write>(
    src: &mut dyn DumpSource,
    o: &DumpOptions,
    out: W,
    at_boundary: &mut dyn FnMut(&Resume, &mut dyn DumpSource) -> Boundary,
) -> Result<EndRecord, DumpError> {
    let header = header_for(src, o);
    let mut w = Writer::new(out, &header)?;
    if let Some(code) = src.codes().fatal() {
        w.write_error(code)?;
        return Ok(w.finish()?.0);
    }
    let mut step: u32 = o.resume.map_or(0, |r| r.step);
    let first = step;
    loop {
        if step > first && at_boundary(&w.chain(), src) == Boundary::Stop {
            break;
        }
        let (t, run_code) = if o.level == Level::Iter && header.in_range(step) {
            let mut sink = IterWriter { w: &mut w, step, err: None };
            let r = src.run_h(Some(&mut sink));
            if let Some(e) = sink.err {
                return Err(e.into());
            }
            r
        } else {
            src.run_h(None)
        };
        let full = o.level != Level::Hashes && header.in_range(step);
        // Capture the solved state now: nextH moves tank volumes and energy.
        w.stage_step(&StepArray::ALL.map(|a| src.step_array(a)), full)?;
        let (tstep, next_code) = src.next_h().map_err(DumpError::Unavailable)?;
        w.write_staged_step(&StepInfo { step, t, tstep, run_code, next_code })?;
        step += 1;
        if run_code > 100 || next_code > 100 || tstep <= 0 {
            break;
        }
    }
    Ok(w.finish()?.0)
}
