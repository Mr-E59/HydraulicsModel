//! EPANET's own output files (milestone M10, docs/EPANET_OUTPUT.md).
//!
//! - [`out`]: the binary output file (`.out`), a port of `output.c`.
//! - [`rpt`]: the text report (`.rpt`), a port of `report.c`.
//!
//! Both are written while the run goes, from the solved state of each
//! hydraulic step, so a run never keeps its results in memory, and both
//! can be paused and resumed with the run (their writer state is small).
#![forbid(unsafe_code)]

pub mod cfmt;
/// EPANET's error texts (moved to hm-core, shared with the importer).
pub use hm_core::model::errors;
pub mod out;
pub mod rpt;
