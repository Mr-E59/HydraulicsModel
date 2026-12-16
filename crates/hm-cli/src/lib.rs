//! Library half of the `hm` command, so the dump loop and the corpus check
//! can be tested without spawning the binary.
//!
//! - [`dump`]: writes `.eor` v1 dumps through `hm-oracle-format`, with the
//!   same loop as `oracle/src/oracle.c`.
//! - [`check`]: runs the corpus and compares run hashes with
//!   `results/manifest.json`.
//! - [`engine`]: connects the dump loop to the engine.
//!
//! `dump` and `engine` live in `hm-run` (no OS access, shared with the WASM
//! build) and are re-exported here under their old paths.

pub mod check;
pub mod epanet_files;
pub mod model_dump;
pub mod observe;
pub mod platform;
pub mod summary;

pub use hm_run::{dump, engine};

/// This build's information for dump headers: rustc, `hm` version and
/// profile, and the glibc version.
pub fn build_info() -> hm_oracle_format::Build {
    hm_oracle_format::Build {
        cc: env!("HM_RUSTC_VERSION").to_string(),
        cflags: format!(
            "hm {} {}",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) { "debug" } else { "release" }
        ),
        glibc: platform::glibc_version(),
    }
}
