//! Watching a run: subscriptions, preallocated snapshot rings and Arrow
//! encoding, on top of `hm-core`'s observer hook (docs/INTEGRATION.md
//! §3, §5, §6; milestone M11).
//!
//! ```text
//! engine thread                         reader thread
//! Simulation ── on_step ──> Subscription ──ring──> Reader ──> Encoder ──> Arrow batches / IPC
//!   (StepObserver, read-only)   (copies the chosen     (newest or        (record batches,
//!                                fields into a slot)    every slot)       catalog, events)
//! ```
//!
//! - [`subscribe`] attaches a [`Subscription`] built from a [`Spec`]: the
//!   fields ([`Field`]), elements, rate, units, delivery mode
//!   ([`Delivery`]) and events. Its whole ring is allocated then; the
//!   engine copies into it at the end of a step and never allocates.
//! - A [`Reader`] (any thread) gets [`ring::SnapshotRef`]s: the newest in
//!   display mode, every one in record mode.
//! - [`encode::Encoder`] turns snapshots into Arrow record batches;
//!   [`encode::catalog`] gives the IDs and code names, sent once first.
//! - [`recorder::EorRecorder`] rebuilds the `.eor` dump's hashes from a
//!   recorded stream (the M11 gate).
//! - Command logs: [`hm_core::command`] (re-exported here as [`commands`]).
//!
//! `hm-core` knows nothing of this crate: Arrow, threads and clocks stay
//! out of the core.
#![forbid(unsafe_code)]

pub mod encode;
pub mod events;
pub mod field;
pub mod recorder;
pub mod ring;
pub mod spec;
pub mod subscription;
pub mod units;

pub use field::{Domain, Field};
pub use hm_core::command as commands;
pub use ring::{Delivery, HeldSnapshot, Reader, RingProbe, Snapshot, SnapshotMeta};
pub use subscription::{Rate, Selection, Spec, Subscription, subscribe};
pub use units::{MetricFlow, Units};
