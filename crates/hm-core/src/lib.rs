//! The hydraulic engine core.
//!
//! No file or OS access and no threads: this crate builds for
//! `wasm32-unknown-unknown`. Importers (`hm-inp`, …) produce a [`Model`];
//! the engine never sees a file.
//!
//! Data is split by lifetime (docs/PHASE1_PLAN.md §1):
//!
//! | kind | module | mutability |
//! |---|---|---|
//! | [`Model`] | [`model`] | immutable after import |
//! | [`Prepared`] | [`prepare`] | immutable during a run |
//! | [`State`] | [`state`] | every value a step reads that an earlier step wrote; serialisable |
//! | [`solver::Workspace`] | [`solver`] | scratch, never carries information to the next step |
//!
//! Milestone M1 only fixes the crate boundaries; the content arrives from M2.
#![forbid(unsafe_code)]

pub mod cconv;
pub mod command;
pub mod mode;
pub mod model;
pub mod observe;
pub mod prepare;
pub mod simulation;
pub mod solver;
pub mod state;

pub use command::{Command, CommandRecord};
pub use mode::Mode;
pub use model::{ImportError, Model, ModelSource, NetworkSizes, TimeParam};
pub use observe::{EventView, ObserverId, StepObserver, StepPhase, StepView};
pub use prepare::Prepared;
pub use simulation::{ApplyError, Simulation};
pub use state::State;
pub use state::blob::BlobError;

/// The EPANET commit whose results this engine reproduces in [`Mode::D0`].
pub const EPANET_COMMIT: &str = "57d8bd8ad60e89b57f2a1ac591f05c8e13589866";
