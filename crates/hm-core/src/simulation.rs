//! [`Simulation`]: one run of a model (docs/PHASE1_PLAN.md §1).
//!
//! It owns the model, what `EN_openH` derives from it, the run state and
//! the solver's scratch space, and picks the libm from the determinism mode.
//! `run_h` and `next_h` are `EN_runH` and `EN_nextH`; between them the run
//! can be saved and restored ([`Simulation::save_state`],
//! [`Simulation::restore_state`]). The same type drives the CLI and the
//! WASM build, so both run the same code.
//!
//! M11 adds the integration hooks (docs/INTEGRATION.md §4): observers
//! ([`Simulation::attach`]) see every step boundary and run event, read
//! only; commands ([`Simulation::apply`]) change the model or state only
//! between `next_h` and the next `run_h`, and every applied command is
//! recorded ([`Simulation::command_log`]). The log travels in the state
//! blob, and a restore replays it, so commanded runs pause and resume too.

use crate::command::{self, Command, CommandRecord};
use crate::mode::Mode;
use crate::model::Model;
use crate::observe::{EventView, ObserverId, StepObserver, StepPhase, StepView};
use crate::prepare::Prepared;
use crate::solver::{Event, IterHook, NoHook, NoLog, RunLog, RunResult, Workspace, next_hyd, run_hyd};
use crate::state::State;
use crate::state::blob::{BlobError, model_hash};
use hm_math::{Libm, SoftLibm, SystemLibm};
use std::cell::RefCell;
use std::fmt;

/// The libm a mode uses: the platform's for D0, the pinned software libm
/// for the portable mode (the only one available in WASM).
pub fn libm_for(mode: Mode) -> &'static dyn Libm {
    match mode {
        Mode::D0 => &SystemLibm,
        Mode::Portable => &SoftLibm,
    }
}

/// Where the run is in EPANET's `runH`/`nextH` cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Before a `run_h` (after `EN_initH` or a `next_h` that advanced):
    /// commands are allowed.
    Ready,
    /// After `run_h`, before `next_h`.
    Solved,
    /// `next_h` returned a time step of 0: the run is over.
    Ended,
}

/// Why a command was not applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// EPANET's error code for the `EN_set*` call (or
    /// [`command::NOT_SUPPORTED`]).
    Epanet(i32),
    /// Not between `next_h` and `run_h` (or before the first `run_h`).
    NotBetweenSteps,
    /// The run has ended.
    Ended,
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::Epanet(c) => write!(f, "EPANET error {c}"),
            ApplyError::NotBetweenSteps => f.write_str("commands apply only between next_h and run_h"),
            ApplyError::Ended => f.write_str("the run has ended"),
        }
    }
}

impl std::error::Error for ApplyError {}

type Observers = Vec<(ObserverId, Box<dyn StepObserver>)>;

/// The model as imported, kept once a command first changes the model, so
/// a restore can start from it again.
struct Base {
    model: Model,
    prepared: Prepared,
}

/// A model being run.
pub struct Simulation {
    model: Model,
    prepared: Prepared,
    state: State,
    ws: Workspace,
    mode: Mode,
    phase: Phase,
    step: u64,
    observers: Observers,
    next_observer: u64,
    log: Vec<CommandRecord>,
    base: Option<Box<Base>>,
    base_hash: Option<u64>,
}

/// Forwards run events to the caller's log and to every observer.
struct Tee<'a> {
    log: &'a dyn RunLog,
    observers: RefCell<&'a mut Observers>,
    step: u64,
}

impl RunLog for Tee<'_> {
    fn event(&self, m: &Model, p: &Prepared, s: &State, e: Event) {
        self.log.event(m, p, s, e);
        let v = EventView { step: self.step, t: s.htime, event: e, model: m, prepared: p, state: s };
        for (_, o) in self.observers.borrow_mut().iter_mut() {
            o.on_event(&v);
        }
    }
}

const LOG_MAGIC: &[u8; 4] = b"HMCL";

impl Simulation {
    /// `EN_initH` for a prepared model. `prepared` must come from `model`
    /// in `mode` ([`Prepared::new`]).
    pub fn new(model: Model, prepared: Prepared, mode: Mode) -> Self {
        let state = State::init(&model, &prepared);
        let ws = Workspace::new(&model, &prepared);
        Simulation {
            model,
            prepared,
            state,
            ws,
            mode,
            phase: Phase::Ready,
            step: 0,
            observers: Vec::new(),
            next_observer: 0,
            log: Vec::new(),
            base: None,
            base_hash: None,
        }
    }

    /// Prepare `model` and start a run; `Err` is EPANET's `EN_openH` code.
    pub fn open(model: Model, mode: Mode) -> Result<Self, i32> {
        let prepared = Prepared::new(&model, libm_for(mode))?;
        Ok(Self::new(model, prepared, mode))
    }

    /// The model (as changed by commands, if any).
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

    /// The number of `run_h` calls so far: the step the next `run_h` solves.
    pub fn step(&self) -> u64 {
        self.step
    }

    /// Attach an observer; it sees every later step boundary and event.
    /// Observers only read: attaching one never changes a result.
    pub fn attach(&mut self, observer: Box<dyn StepObserver>) -> ObserverId {
        let id = ObserverId(self.next_observer);
        self.next_observer += 1;
        self.observers.push((id, observer));
        id
    }

    /// Detach an observer and hand it back.
    pub fn detach(&mut self, id: ObserverId) -> Option<Box<dyn StepObserver>> {
        let i = self.observers.iter().position(|(x, _)| *x == id)?;
        Some(self.observers.remove(i).1)
    }

    /// Detach every observer and hand them back.
    pub fn detach_all(&mut self) -> Vec<Box<dyn StepObserver>> {
        self.observers.drain(..).map(|(_, o)| o).collect()
    }

    fn notify(&mut self, phase: StepPhase, step: u64, t: i64, tstep: i64, code: i32) {
        if self.observers.is_empty() {
            return;
        }
        let v =
            StepView { phase, step, t, tstep, code, model: &self.model, prepared: &self.prepared, state: &self.state };
        for (_, o) in self.observers.iter_mut() {
            o.on_step(&v);
        }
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
    /// to its report file to `log` (and to the observers).
    pub fn run_h_logged(&mut self, hook: &mut dyn IterHook, log: &dyn RunLog) -> RunResult {
        let libm = libm_for(self.mode);
        let r = if self.observers.is_empty() {
            run_hyd(&self.model, &self.prepared, &mut self.state, &mut self.ws, libm, hook, log)
        } else {
            let tee = Tee { log, observers: RefCell::new(&mut self.observers), step: self.step };
            run_hyd(&self.model, &self.prepared, &mut self.state, &mut self.ws, libm, hook, &tee)
        };
        self.phase = Phase::Solved;
        let step = self.step;
        self.step += 1;
        self.notify(StepPhase::Solved, step, r.t, 0, r.code);
        r
    }

    /// `EN_nextH`: advance. Returns the time step (0 at the end) and a code.
    pub fn next_h(&mut self) -> Result<(i64, i32), String> {
        self.next_h_logged(&NoLog)
    }

    /// [`Simulation::next_h`], reporting events (rule actions, the final
    /// flow balance) to `log` (and to the observers).
    pub fn next_h_logged(&mut self, log: &dyn RunLog) -> Result<(i64, i32), String> {
        let libm = libm_for(self.mode);
        // events of next_h belong to the step just solved
        let step = self.step.saturating_sub(1);
        let r = if self.observers.is_empty() {
            next_hyd(&self.model, &self.prepared, &mut self.state, &mut self.ws, libm, log)
        } else {
            let tee = Tee { log, observers: RefCell::new(&mut self.observers), step };
            next_hyd(&self.model, &self.prepared, &mut self.state, &mut self.ws, libm, &tee)
        };
        let (tstep, code) = r.clone()?;
        self.phase = if tstep > 0 { Phase::Ready } else { Phase::Ended };
        self.notify(StepPhase::Advanced, step, self.state.htime, tstep, code);
        r
    }

    /// Apply a command, as the matching `EN_set*` call would between
    /// `EN_nextH` and `EN_runH`, and record it with `client`. Allowed
    /// before the first `run_h` and after every `next_h` that advanced.
    pub fn apply(&mut self, cmd: Command, client: u32) -> Result<(), ApplyError> {
        match self.phase {
            Phase::Ready => {}
            Phase::Solved => return Err(ApplyError::NotBetweenSteps),
            Phase::Ended => return Err(ApplyError::Ended),
        }
        self.keep_base(&cmd);
        command::apply(&mut self.model, &mut self.prepared, &mut self.state, libm_for(self.mode), cmd)
            .map_err(ApplyError::Epanet)?;
        self.log.push(CommandRecord { step: self.step, t: self.state.htime, client, cmd });
        Ok(())
    }

    /// Before the first command that can change the model: remember the
    /// model as imported (and its hash, which state blobs carry).
    fn keep_base(&mut self, cmd: &Command) {
        if self.base_hash.is_none() {
            self.base_hash = Some(model_hash(&self.model));
        }
        if cmd.changes_model() && self.base.is_none() {
            self.base = Some(Box::new(Base { model: self.model.clone(), prepared: self.prepared.clone() }));
        }
    }

    /// The hash of the model as imported (before any command).
    fn base_hash(&self) -> u64 {
        match self.base_hash {
            Some(h) => h,
            None => model_hash(&self.model),
        }
    }

    /// Every command applied so far, in order.
    pub fn command_log(&self) -> &[CommandRecord] {
        &self.log
    }

    /// The complete run state as a blob (docs/STATE_FORMAT.md), with the
    /// command log and the caller's `ext` bytes. Call between `next_h` and
    /// the next `run_h`.
    pub fn save_state(&self, ext: &[u8]) -> Vec<u8> {
        let mut x = Vec::with_capacity(16 + 41 * self.log.len() + ext.len());
        x.extend_from_slice(LOG_MAGIC);
        x.extend_from_slice(&self.step.to_le_bytes());
        x.extend_from_slice(&(self.log.len() as u64).to_le_bytes());
        for r in &self.log {
            let (k, a, b, v, w) = r.cmd.to_raw();
            x.extend_from_slice(&r.step.to_le_bytes());
            x.extend_from_slice(&r.t.to_le_bytes());
            x.extend_from_slice(&r.client.to_le_bytes());
            x.push(k);
            x.extend_from_slice(&a.to_le_bytes());
            x.extend_from_slice(&b.to_le_bytes());
            x.extend_from_slice(&v.to_bits().to_le_bytes());
            x.extend_from_slice(&w.to_bits().to_le_bytes());
        }
        x.extend_from_slice(ext);
        self.state.save_hashed(&self.model, self.base_hash(), self.mode, &x)
    }

    /// Continue from a blob saved for the same model and mode (by this or
    /// any other build: native or WASM). Returns the blob's `ext` bytes.
    /// The model goes back to the imported one and the blob's command log
    /// is replayed on it, then the state is replaced by the blob's. The
    /// workspace is scrambled, so nothing but the blob carries over.
    pub fn restore_state(&mut self, blob: &[u8]) -> Result<Vec<u8>, BlobError> {
        let (state, x) = State::restore_hashed(&self.model, &self.prepared, self.base_hash(), self.mode, blob)?;
        let bad = |w: &str| BlobError::Malformed(format!("command log: {w}"));
        let mut d = x.as_slice();
        let mut take = |n: usize| -> Result<&[u8], BlobError> {
            if d.len() < n {
                return Err(bad("cut short"));
            }
            let (a, b) = d.split_at(n);
            d = b;
            Ok(a)
        };
        if take(4)? != LOG_MAGIC {
            return Err(bad("no HMCL magic"));
        }
        let u64v = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap());
        let step = u64v(take(8)?);
        let n = u64v(take(8)?);
        let mut log = Vec::new();
        for _ in 0..n {
            let rstep = u64v(take(8)?);
            let t = u64v(take(8)?) as i64;
            let client = u32::from_le_bytes(take(4)?.try_into().unwrap());
            let k = take(1)?[0];
            let a = u64v(take(8)?) as i64;
            let b = u64v(take(8)?) as i64;
            let v = f64::from_bits(u64v(take(8)?));
            let w = f64::from_bits(u64v(take(8)?));
            let cmd = Command::from_raw(k, a, b, v, w).ok_or_else(|| bad("unknown command"))?;
            log.push(CommandRecord { step: rstep, t, client, cmd });
        }
        let ext = d.to_vec();
        // back to the imported model, then the log's model changes
        if let Some(b) = &self.base {
            self.model = b.model.clone();
            self.prepared = b.prepared.clone();
        }
        let mut scratch = state.clone();
        for r in &log {
            self.keep_base(&r.cmd);
            command::apply(&mut self.model, &mut self.prepared, &mut scratch, libm_for(self.mode), r.cmd)
                .map_err(|c| bad(&format!("replaying a command gives error {c}")))?;
        }
        self.state = state;
        self.log = log;
        self.step = step;
        self.phase = Phase::Ready;
        self.ws.scramble();
        Ok(ext)
    }
}
