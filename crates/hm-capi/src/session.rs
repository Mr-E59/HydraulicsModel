//! The session behind the C API and the Python package: one run of one
//! model, driven step by step from the caller's thread.
//!
//! - **Steps** are `EN_runH` + `EN_nextH`, as the oracle runs them. With
//!   `track_hash` the session also keeps the `.eor` dump's hash chain (the
//!   run hash `hm check` compares with the manifest); it costs a hash of
//!   every step array per step, so it is off unless asked for.
//! - **Pause** is a flag ([`Session::pause_handle`]) that any thread may
//!   set; [`Session::run`] stops at the next step boundary. Save the state
//!   there to stop for good ([`Session::save_state`]).
//! - **Commands** apply between steps and are logged (docs/COMMANDS.md).
//! - **Subscriptions** are hm-stream subscriptions on the run.

use hm_core::command::{self, Command, CommandRecord};
use hm_core::{ApplyError, Mode, Model, ObserverId, Simulation};
use hm_oracle_format::{Level, Resume};
use hm_run::dump::{DumpOptions, DumpSource, Dumper, chain_ext, parse_chain_ext};
use hm_run::engine;
use hm_stream::units::{Units, command_to_model};
use hm_stream::{Reader, RingProbe, Spec};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Why [`Session::run`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The run has ended (or stopped on an error code above 100).
    Ended,
    /// The pause flag was set.
    Paused,
    /// The requested time was reached (at a step boundary).
    Reached,
}

/// One step's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepResult {
    /// The step number (0 = the first).
    pub step: u64,
    /// The solved time (s).
    pub t: i64,
    /// The time step `next_h` returned (0 at the end).
    pub tstep: i64,
    /// `EN_runH`'s code.
    pub code: i32,
}

/// One run.
pub struct Session {
    src: Box<dyn DumpSource>,
    dumper: Option<Dumper<std::io::Sink>>,
    opts: DumpOptions,
    pause: Arc<AtomicBool>,
    done: bool,
    steps: u64,
    last_code: i32,
    units: Units,
    probes: Vec<RingProbe>,
    warnings: Vec<String>,
}

impl Session {
    /// Import `.inp` text with `KEY=VALUE` settings (as `hm dump --set`)
    /// and start a run. An input or set-up error is not an `Err`: the
    /// session then has no steps and [`Session::open_error`] gives
    /// EPANET's code. `Err` is a bad setting or an unavailable feature.
    pub fn open(inp: &[u8], settings: &[&str], mode: Mode, track_hash: bool) -> Result<Session, String> {
        let settings = settings.iter().map(|s| engine::parse_setting(s)).collect::<Result<Vec<_>, _>>()?;
        let opened = engine::import(inp, &settings, mode).map_err(|u| u.to_string())?;
        let warnings = opened.quality_warning().into_iter().collect();
        let src = engine::source(opened, mode);
        let opts =
            DumpOptions { settings, mode: mode.name().into(), level: Level::Hashes, to_step: -1, ..Default::default() };
        let dumper = if track_hash {
            Some(Dumper::new(src.as_ref(), &opts, std::io::sink()).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let done = src.codes().fatal().is_some();
        Ok(Session {
            src,
            dumper,
            opts,
            pause: Arc::new(AtomicBool::new(false)),
            done,
            steps: 0,
            last_code: 0,
            units: Units::default(),
            probes: vec![],
            warnings,
        })
    }

    /// EPANET's code if the model failed to open or set up.
    pub fn open_error(&self) -> Option<i32> {
        self.src.codes().fatal()
    }

    fn sim(&self) -> Result<&Simulation, String> {
        self.src.simulation().ok_or_else(|| "the model did not open: no run".into())
    }

    fn sim_mut(&mut self) -> Result<&mut Simulation, String> {
        self.src.simulation_mut().ok_or_else(|| "the model did not open: no run".into())
    }

    /// The model (as commands left it).
    pub fn model(&self) -> Result<&Model, String> {
        Ok(self.sim()?.model())
    }

    /// The simulation (read-only).
    pub fn simulation(&self) -> Result<&Simulation, String> {
        self.sim()
    }

    /// The current hydraulic time (s).
    pub fn time(&self) -> i64 {
        self.src.simulation().map_or(0, |s| s.time())
    }

    /// Steps run so far (since the start, also across a restore).
    pub fn step_index(&self) -> u64 {
        self.src.simulation().map_or(0, |s| s.step())
    }

    /// True once the run has ended.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// One step: `EN_runH`, then `EN_nextH`. `None` once the run is over.
    pub fn step(&mut self) -> Result<Option<StepResult>, String> {
        if self.done {
            return Ok(None);
        }
        let step = self.step_index();
        let r = match &mut self.dumper {
            Some(d) => {
                let Some(i) = d.step(self.src.as_mut(), &mut |_, _| {}).map_err(|e| e.to_string())? else {
                    self.done = true;
                    return Ok(None);
                };
                if d.is_done() {
                    self.done = true;
                }
                StepResult { step, t: i.t, tstep: i.tstep, code: i.run_code }
            }
            None => {
                let (t, code) = self.src.run_h(None);
                let (tstep, ne) = self.src.next_h()?;
                if code > 100 || ne > 100 || tstep <= 0 {
                    self.done = true;
                }
                if ne != 0 {
                    self.last_code = ne;
                }
                StepResult { step, t, tstep, code }
            }
        };
        if r.code != 0 {
            self.last_code = r.code;
        }
        self.steps += 1;
        self.check_streams()?;
        Ok(Some(r))
    }

    /// Report a stalled subscription as an error (the step itself ran; the
    /// stalled subscription lost that step's snapshot) and keep warnings.
    fn check_streams(&mut self) -> Result<(), String> {
        let mut stall = None;
        for p in &self.probes {
            if let Some(w) = p.take_warning() {
                self.warnings.push(w);
            }
            if let Some(e) = p.take_stall() {
                stall.get_or_insert(e);
            }
        }
        match stall {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Keep a warning for a later [`Session::take_warnings`].
    pub fn push_warning(&mut self, w: String) {
        self.warnings.push(w);
    }

    /// Warnings since the last call: once after opening, that the input
    /// asks for a quality analysis hm does not run; later, those of
    /// subscriptions (e.g. a display subscription whose slots are all held
    /// by kept snapshots).
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Step until the run ends, the pause flag is set (it is cleared
    /// then), or, with `until`, the time reaches it at a step boundary.
    pub fn run(&mut self, until: Option<i64>) -> Result<Stop, String> {
        loop {
            if self.pause.swap(false, Ordering::AcqRel) {
                return Ok(Stop::Paused);
            }
            if until.is_some_and(|u| self.time() >= u) && !self.done {
                return Ok(Stop::Reached);
            }
            if self.step()?.is_none() {
                return Ok(Stop::Ended);
            }
        }
    }

    /// A flag that pauses [`Session::run`] at the next step boundary;
    /// safe to set from any thread (a callback, a UI thread).
    pub fn pause_handle(&self) -> Arc<AtomicBool> {
        self.pause.clone()
    }

    /// Apply a command (a log line without step and time: `KIND ID
    /// [INDEX] VALUE [VALUE]`, docs/COMMANDS.md) between steps. Returns
    /// EPANET's code: 0 if applied (and logged).
    ///
    /// Values are in the session's units ([`Session::units`]: metric by
    /// default) and are converted to the model's units before they are
    /// applied; the log records the model-unit value applied.
    pub fn apply_text(&mut self, line: &str, client: u32) -> Result<i32, String> {
        let (step, t) = (self.step_index(), self.time());
        let parsed = command::parse_log(self.model()?, &format!("{step} {t} {client} {line}"))?;
        let [r] = parsed.as_slice() else {
            return Err("one command expected".into());
        };
        let sim = self.sim()?;
        let libm = hm_core::simulation::libm_for(sim.mode());
        let cmd = command_to_model(r.cmd, self.units, sim.model(), &sim.prepared().curve_kind, libm);
        self.apply(cmd, client)
    }

    /// The units of the session's interfaces: subscriptions without
    /// `units`, and command values (docs/INTEGRATION.md §5a). Metric (L/s)
    /// unless set otherwise.
    pub fn units(&self) -> Units {
        self.units
    }

    /// Choose the session's units.
    pub fn set_units(&mut self, units: Units) {
        self.units = units;
    }

    /// Apply a command whose values are in the model's units (indices:
    /// docs/COMMANDS.md). Returns EPANET's code.
    pub fn apply(&mut self, cmd: Command, client: u32) -> Result<i32, String> {
        match self.sim_mut()?.apply(cmd, client) {
            Ok(()) => Ok(0),
            Err(ApplyError::Epanet(c)) => Ok(c),
            Err(e) => Err(e.to_string()),
        }
    }

    /// The commands applied so far.
    pub fn command_log(&self) -> Result<&[CommandRecord], String> {
        Ok(self.sim()?.command_log())
    }

    /// The command log as text (docs/COMMANDS.md), for `hm replay`.
    pub fn command_log_text(&self) -> Result<String, String> {
        let sim = self.sim()?;
        Ok(command::format_log(sim.model(), sim.command_log()))
    }

    /// The dump's hash chain so far: steps, run hash, last code (as the
    /// `.eor` end record and the manifest give them). Needs `track_hash`.
    pub fn run_hash(&self) -> Result<Resume, String> {
        match &self.dumper {
            Some(d) => Ok(d.chain()),
            None => Err("open the session with track_hash to get run hashes".into()),
        }
    }

    /// The complete state between two steps (docs/STATE_FORMAT.md), with
    /// the command log and, with `track_hash`, the dump's hash chain.
    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        let chain = self.dumper.as_ref().map(|d| d.chain()).unwrap_or_default();
        self.src.save_state(&chain_ext(&chain)).ok_or_else(|| "the model did not open: no state".into())
    }

    /// Continue from a blob saved for the same input and settings (here,
    /// by `hm run --pause-at`, or by the WASM build in the same mode).
    pub fn restore_state(&mut self, blob: &[u8]) -> Result<(), String> {
        let ext = self.src.restore_state(blob)?;
        let chain = parse_chain_ext(&ext)?;
        if self.dumper.is_some() {
            let opts = DumpOptions { resume: Some(chain), ..self.opts.clone() };
            self.dumper = Some(Dumper::new(self.src.as_ref(), &opts, std::io::sink()).map_err(|e| e.to_string())?);
        }
        self.done = false;
        self.last_code = chain.last_code;
        Ok(())
    }

    /// Subscribe (hm-stream). The reader may go to another thread.
    pub fn subscribe(&mut self, spec: Spec) -> Result<(ObserverId, Reader), String> {
        let (id, reader) = hm_stream::subscribe(self.sim_mut()?, spec)?;
        self.probes.push(reader.probe());
        Ok((id, reader))
    }

    /// End every subscription: their readers see the end of the stream.
    pub fn close_streams(&mut self) {
        if let Some(sim) = self.src.simulation_mut() {
            drop(sim.detach_all());
        }
    }

    /// End a subscription: its reader sees the end of the stream.
    pub fn unsubscribe(&mut self, id: ObserverId) -> Result<(), String> {
        let o = self.sim_mut()?.detach(id).ok_or("no such subscription")?;
        drop(o);
        Ok(())
    }
}
