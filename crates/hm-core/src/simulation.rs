//! [`Simulation`]: one run of a model (docs/PHASE1_PLAN.md §1).
//!
//! It owns the model, what `EN_openH` derives from it, the run state and
//! the solver's scratch space, and picks the libm from the determinism mode.
//! `run_h` and `next_h` are `EN_runH` and `EN_nextH`; between them the run
//! can be saved and restored ([`Simulation::save_state`],
//! [`Simulation::restore_state`]). The same type drives the CLI and the
//! WASM build, so both run the same code.

use crate::mode::Mode;
use crate::model::Model;
use crate::prepare::Prepared;
use crate::solver::{IterHook, NoHook, NoLog, RunLog, RunResult, Workspace, next_hyd, run_hyd};
use crate::state::State;
use crate::state::blob::BlobError;
use hm_math::{Libm, SoftLibm, SystemLibm};

/// The libm a mode uses: the platform's for D0, the pinned software libm
/// for the portable mode (the only one available in WASM).
pub fn libm_for(mode: Mode) -> &'static dyn Libm {
    match mode {
        Mode::D0 => &SystemLibm,
        Mode::Portable => &SoftLibm,
    }
}

/// A model being run.
pub struct Simulation {
    model: Model,
    prepared: Prepared,
    state: State,
    ws: Workspace,
    mode: Mode,
}

impl Simulation {
    /// `EN_initH` for a prepared model. `prepared` must come from `model`
    /// in `mode` ([`Prepared::new`]).
    pub fn new(model: Model, prepared: Prepared, mode: Mode) -> Self {
        let state = State::init(&model, &prepared);
        let ws = Workspace::new(&model, &prepared);
        Simulation { model, prepared, state, ws, mode }
    }

    /// Prepare `model` and start a run; `Err` is EPANET's `EN_openH` code.
    pub fn open(model: Model, mode: Mode) -> Result<Self, i32> {
        let prepared = Prepared::new(&model, libm_for(mode))?;
        Ok(Self::new(model, prepared, mode))
    }

    /// The model.
    pub fn model(&self) -> &Model {
        &self.model
    }

    /// What `EN_openH` derived.
    pub fn prepared(&self) -> &Prepared {
        &self.prepared
    }

    /// The run state (heads, flows, statuses, time, ...).
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The determinism mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The current hydraulic time (s).
    pub fn time(&self) -> i64 {
        self.state.htime
    }

    /// `EN_runH`: solve at the current time.
    pub fn run_h(&mut self) -> RunResult {
        self.run_h_with(&mut NoHook)
    }

    /// [`Simulation::run_h`], reporting every Newton iteration to `hook`.
    pub fn run_h_with(&mut self, hook: &mut dyn IterHook) -> RunResult {
        self.run_h_logged(hook, &NoLog)
    }

    /// [`Simulation::run_h_with`], also reporting the events EPANET writes
    /// to its report file to `log`.
    pub fn run_h_logged(&mut self, hook: &mut dyn IterHook, log: &dyn RunLog) -> RunResult {
        run_hyd(&self.model, &self.prepared, &mut self.state, &mut self.ws, libm_for(self.mode), hook, log)
    }

    /// `EN_nextH`: advance. Returns the time step (0 at the end) and a code.
    pub fn next_h(&mut self) -> Result<(i64, i32), String> {
        self.next_h_logged(&NoLog)
    }

    /// [`Simulation::next_h`], reporting events (rule actions, the final
    /// flow balance) to `log`.
    pub fn next_h_logged(&mut self, log: &dyn RunLog) -> Result<(i64, i32), String> {
        next_hyd(&self.model, &self.prepared, &mut self.state, &mut self.ws, libm_for(self.mode), log)
    }

    /// The complete run state as a blob (docs/STATE_FORMAT.md), with the
    /// caller's `ext` bytes. Call between `next_h` and the next `run_h`.
    pub fn save_state(&self, ext: &[u8]) -> Vec<u8> {
        self.state.save(&self.model, self.mode, ext)
    }

    /// Continue from a blob saved for the same model and mode (by this or
    /// any other build: native or WASM). Returns the blob's `ext` bytes.
    /// The workspace is scrambled, so nothing but the blob carries over.
    pub fn restore_state(&mut self, blob: &[u8]) -> Result<Vec<u8>, BlobError> {
        let (state, ext) = State::restore(&self.model, &self.prepared, self.mode, blob)?;
        self.state = state;
        self.ws.scramble();
        Ok(ext)
    }
}
