//! Observers: read-only views of a run at each step boundary
//! (docs/INTEGRATION.md §4).
//!
//! A [`StepObserver`] attached to a [`crate::Simulation`] is called once
//! after each `run_h` ([`StepPhase::Solved`]: the results of the step, the
//! values the oracle dumps) and once after each `next_h`
//! ([`StepPhase::Advanced`]: time has moved on), plus once per run event
//! (rule and control actions, status changes, warnings) as the solver
//! reports it. Observers get shared references only: they cannot change
//! the run, so attaching any number of them leaves every result unchanged.
//! The calls go through `&mut dyn`, one per step, never per element.

use crate::model::Model;
use crate::prepare::Prepared;
use crate::solver::Event;
use crate::state::State;

/// Where in the step cycle an observer is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPhase {
    /// After `run_h`: the step's solution (the oracle's dump point).
    Solved,
    /// After `next_h`: time advanced, tank levels moved; commands may now
    /// be applied before the next `run_h`.
    Advanced,
}

/// A read-only view of the run at a step boundary.
#[derive(Clone, Copy)]
pub struct StepView<'a> {
    /// Which boundary.
    pub phase: StepPhase,
    /// Step number: the number of `run_h` calls before the one this view
    /// belongs to (0 for the first step; [`StepPhase::Advanced`] carries
    /// the step that was just advanced from).
    pub step: u64,
    /// Time (s): the solved time, or the new time after `next_h`.
    pub t: i64,
    /// The time step `next_h` returned (0 after `run_h`, and at the end).
    pub tstep: i64,
    /// EPANET's code of the call (`EN_runH` or `EN_nextH`).
    pub code: i32,
    /// The model (it may differ from the imported one after commands).
    pub model: &'a Model,
    /// The prepared data.
    pub prepared: &'a Prepared,
    /// The run state.
    pub state: &'a State,
}

/// A run event as the solver reports it, with the state at that moment.
#[derive(Clone, Copy)]
pub struct EventView<'a> {
    /// The step it happened in.
    pub step: u64,
    /// The state's time when reported.
    pub t: i64,
    /// The event (`Copy`; allocates nothing).
    pub event: Event,
    /// The model.
    pub model: &'a Model,
    /// The prepared data.
    pub prepared: &'a Prepared,
    /// The state at that moment.
    pub state: &'a State,
}

/// Receives a run's step boundaries and events. Must not allocate per call
/// if the run is to stay allocation-free (docs/INTEGRATION.md §1.5).
pub trait StepObserver {
    /// One step boundary.
    fn on_step(&mut self, view: &StepView<'_>);
    /// One run event; the default ignores it.
    fn on_event(&mut self, _event: &EventView<'_>) {}
}

/// Identifies an attached observer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ObserverId(pub u64);
