//! The engine driver shared by `hm` (hm-cli) and the WASM build (hm-wasm).
//!
//! - [`engine`]: import an input with the `--set` overrides as the oracle
//!   applies them, and run it ([`engine::EngineSource`] over
//!   [`hm_core::Simulation`]).
//! - [`dump`]: the dump loop, the twin of `oracle/src/oracle.c`, writing
//!   `.eor` v1 through `hm-oracle-format`, with pause/resume support.
//!
//! No file or OS access: callers pass bytes in and get bytes out, and fill
//! in the build information for the dump header ([`dump::DumpOptions::build`]).
#![forbid(unsafe_code)]

pub mod dump;
pub mod engine;
