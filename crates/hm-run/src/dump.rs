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
    /// The engine's simulation, if this source runs one (for writers that
    /// need the model and state, such as EPANET's output files).
    fn simulation(&self) -> Option<&hm_core::Simulation> {
        None
    }
    /// The simulation, to attach observers (`hm check --observe`).
    fn simulation_mut(&mut self) -> Option<&mut hm_core::Simulation> {
        None
    }
    /// Send the run's report events (what EPANET writes to its report file
    /// during `runH` and `nextH`) to `log`. Sources without a solver ignore it.
    fn set_run_log(&mut self, _log: std::rc::Rc<dyn hm_core::solver::RunLog>) {}
    /// Commands to apply as the oracle's `--commands` does: before each
    /// `run_h`, those recorded for that step (text form: docs/COMMANDS.md).
    fn set_commands(&mut self, _log: &str) -> Result<(), String> {
        Err("this source cannot apply commands".into())
    }
    /// The code of every command applied so far (0 = applied), as the
    /// oracle's `--command-codes` writes them; `Err` if a command's time
    /// did not match the run.
    fn command_codes(&self) -> Result<Vec<i32>, String> {
        Ok(vec![])
    }
    /// The run's command log (applied commands, docs/COMMANDS.md) and the
    /// script as resolved (every command tried, with its actual step and
    /// time), as text.
    fn command_texts(&self) -> Option<(String, String)> {
        None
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

/// [`chain_ext`] followed by `extra` bytes (a caller's own writer state,
/// e.g. EPANET's output files; see [`ext_extra`]).
pub fn chain_ext_with(r: &Resume, extra: &[u8]) -> Vec<u8> {
    let mut v = chain_ext(r);
    v.extend_from_slice(extra);
    v
}

/// The bytes after the hash chain in an extension ([`chain_ext_with`]).
pub fn ext_extra(b: &[u8]) -> &[u8] {
    b.get(24..).unwrap_or(&[])
}

/// The hash chain at the start of an extension ([`chain_ext`]).
pub fn parse_chain_ext(b: &[u8]) -> Result<Resume, String> {
    if b.len() < 24 || &b[..8] != CHAIN_TAG {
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
    /// The producer's build information for the header (`hm` fills in
    /// rustc, its version and profile, and glibc; the WASM build its own).
    pub build: Build,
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
    h.build = o.build.clone();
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
    write_dump_observed(src, o, out, at_boundary, &mut |_, _| {})
}

/// [`write_dump_with`], also calling `solved` after every `runH` with the
/// solved source and the step's `runH` code.
pub fn write_dump_observed<W: Write>(
    src: &mut dyn DumpSource,
    o: &DumpOptions,
    out: W,
    at_boundary: &mut dyn FnMut(&Resume, &mut dyn DumpSource) -> Boundary,
    solved: &mut dyn FnMut(&dyn DumpSource, i32),
) -> Result<EndRecord, DumpError> {
    let mut d = Dumper::new(src, o, out)?;
    let first = d.next_step();
    while !d.is_done() {
        if d.next_step() > first && at_boundary(&d.chain(), src) == Boundary::Stop {
            break;
        }
        d.step(src, solved)?;
    }
    Ok(d.finish()?.0)
}

/// The dump loop one step at a time (the WASM API's `step()` drives it).
/// The header, or the `X` record of a failed open, is written by
/// [`Dumper::new`]; each [`Dumper::step`] runs `runH`, captures the step
/// arrays, runs `nextH` and writes the step record.
pub struct Dumper<W: Write> {
    w: Writer<W>,
    header: Header,
    level: Level,
    step: u32,
    done: bool,
}

impl<W: Write> Dumper<W> {
    /// Write the header for `src` (and the `X` record if it failed to open).
    pub fn new(src: &dyn DumpSource, o: &DumpOptions, out: W) -> Result<Self, DumpError> {
        let header = header_for(src, o);
        let mut w = Writer::new(out, &header)?;
        let mut done = false;
        if let Some(code) = src.codes().fatal() {
            w.write_error(code)?;
            done = true;
        }
        Ok(Dumper { w, header, level: o.level, step: o.resume.map_or(0, |r| r.step), done })
    }

    /// The number of the next step to run.
    pub fn next_step(&self) -> u32 {
        self.step
    }

    /// True once the run has ended (last step written, an error code above
    /// 100, or a failed open).
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// The hash chain so far (what a resumed dump needs).
    pub fn chain(&self) -> Resume {
        self.w.chain()
    }

    /// Run one step and write it. `solved` sees the source right after
    /// `runH` (the state the step record captures) and the `runH` code.
    /// Returns `None` if the run had already ended.
    pub fn step(
        &mut self,
        src: &mut dyn DumpSource,
        solved: &mut dyn FnMut(&dyn DumpSource, i32),
    ) -> Result<Option<StepInfo>, DumpError> {
        if self.done {
            return Ok(None);
        }
        let step = self.step;
        let (t, run_code) = if self.level == Level::Iter && self.header.in_range(step) {
            let mut sink = IterWriter { w: &mut self.w, step, err: None };
            let r = src.run_h(Some(&mut sink));
            if let Some(e) = sink.err {
                return Err(e.into());
            }
            r
        } else {
            src.run_h(None)
        };
        solved(src, run_code);
        let full = self.level != Level::Hashes && self.header.in_range(step);
        // Capture the solved state now: nextH moves tank volumes and energy.
        self.w.stage_step(&StepArray::ALL.map(|a| src.step_array(a)), full)?;
        let (tstep, next_code) = src.next_h().map_err(DumpError::Unavailable)?;
        let info = StepInfo { step, t, tstep, run_code, next_code };
        self.w.write_staged_step(&info)?;
        self.step += 1;
        if run_code > 100 || next_code > 100 || tstep <= 0 {
            self.done = true;
        }
        Ok(Some(info))
    }

    /// Write the end record; returns it and the output.
    pub fn finish(self) -> Result<(EndRecord, W), Error> {
        self.w.finish()
    }
}
