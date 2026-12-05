//! Library half of the `hm` command, so the dump loop and the corpus check
//! can be tested without spawning the binary.
//!
//! - [`dump`]: writes `.eor` v1 dumps through `hm-oracle-format`, with the
//!   same loop as `oracle/src/oracle.c`.
//! - [`check`]: runs the corpus and compares run hashes with
//!   `results/manifest.json`.
//! - [`engine`]: connects the dump loop to the engine (an importer and,
//!   from M4, the solver).

pub mod check;
pub mod dump;
pub mod engine;
pub mod model_dump;
pub mod platform;
