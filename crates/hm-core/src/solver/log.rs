//! Run events: the points where EPANET writes to its report file during a
//! run (M10). The solver calls [`RunLog::event`] at each such point, in
//! EPANET's order, with the state as it is right then (before any state
//! effect of the same C function). A report writer (hm-output) turns them
//! into EPANET's text, applying the same `[REPORT]` gates EPANET applies
//! (`Statflag`, `Messageflag`); the solver itself never depends on them.
//!
//! Indices are 0-based unless a field says otherwise.

use crate::model::{Model, Status};
use crate::prepare::Prepared;
use crate::state::State;

/// One reportable event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// `writecontrolaction`: simple control `control` changed `link`
    /// (written when `Statflag` is on).
    ControlAction {
        /// Link index.
        link: usize,
        /// Control index.
        control: usize,
    },
    /// `writerelerr(0)`: the trial log starts (`Statflag` FULL).
    TrialsStart,
    /// `writerelerr(iter, relerr)` after a trial (`Statflag` FULL).
    Trial {
        /// Trial number.
        iter: i32,
        /// Relative flow change.
        relerr: f64,
    },
    /// `writestatchange` during the status checks (`Statflag` FULL);
    /// `old` = `new` means a setting change.
    StatChange {
        /// Link index.
        link: usize,
        /// Status before the check.
        old: Status,
        /// Status after it.
        new: Status,
    },
    /// `badvalve`: the valve on `link` caused ill-conditioning (FMT61,
    /// `Statflag` FULL).
    BadValve {
        /// Link index.
        link: usize,
    },
    /// `reporthydbal` once converged (`Statflag` FULL). Indices are
    /// EPANET's (1-based, -1 for none).
    HydBalance {
        /// Largest flow change (cfs).
        max_flow_change: f64,
        /// Link with it, or -1.
        max_flow_link: i32,
        /// Node with it, or -1.
        max_flow_node: i32,
        /// Largest head error (ft).
        max_head_error: f64,
        /// Link with it.
        max_head_link: i32,
    },
    /// `writehydstat(iter, relerr)`: the status report of a solved step.
    /// `forced` when `writehyderr` calls it (written whatever `Statflag`).
    HydStat {
        /// Trials (0 from `writehyderr`).
        iter: i32,
        /// Relative flow change.
        relerr: f64,
        /// Written even when status reports are off.
        forced: bool,
    },
    /// `writehyderr`: ill-conditioned at `node` (FMT62, `Messageflag`).
    HydErr {
        /// Node index.
        node: usize,
    },
    /// `disconnected()`: report nodes cut off from every tank
    /// (`Messageflag`).
    Disconnected,
    /// `writehydwarn`: a warning (`Messageflag`).
    Warning(Warning),
    /// `writehydwarn` ended with a warning: the blank line after them
    /// (`Messageflag`).
    WarningsEnd,
    /// `writeruleaction`: rule `rule` changed `link` (`Statflag`).
    RuleAction {
        /// Link index.
        link: usize,
        /// Rule index.
        rule: usize,
    },
    /// `writeflowbalance` at the end of the run (`Statflag`).
    FlowBalance,
}

/// The warnings of `writehydwarn`, in its order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Warning {
    /// WARN02: balanced but unstable.
    Unstable,
    /// WARN06: negative pressures.
    NegativePressures,
    /// WARN05: a valve cannot deliver (`status` is XFCV or XPRESSURE).
    Valve {
        /// Link index.
        link: usize,
        /// Its status.
        status: Status,
    },
    /// WARN04: a pump out of range (`status` is XHEAD or XFLOW).
    Pump {
        /// Link index.
        link: usize,
        /// The status reported.
        status: Status,
    },
    /// WARN01: unbalanced (` EXECUTION HALTED.` added if `halted`).
    Unbalanced {
        /// `ExtraIter` is -1.
        halted: bool,
    },
}

/// Receives the run's events.
pub trait RunLog {
    /// One event; `s` is the state at that moment.
    fn event(&self, m: &Model, p: &Prepared, s: &State, e: Event);
}

/// Ignores every event (runs without a report file).
pub struct NoLog;

impl RunLog for NoLog {
    #[inline]
    fn event(&self, _: &Model, _: &Prepared, _: &State, _: Event) {}
}
