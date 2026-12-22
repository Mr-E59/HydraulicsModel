//! `--observe` (M11): record a run through `hm-stream` while it runs, and
//! rebuild the `.eor` hashes from what the stream carried.
//!
//! [`Recording::attach`] subscribes to every field of every element, every
//! step, in record mode (lossless) and internal units, and hands the
//! snapshots to an [`EorRecorder`] on another thread, as an outside reader
//! would. The run's own dump must not change (observers only read), and the
//! recorder's run hash must equal it: then every recorded value has the
//! engine's bits.

use hm_oracle_format::Resume;
use hm_run::dump::DumpSource;
use hm_stream::recorder::EorRecorder;
use hm_stream::{Spec, subscribe};
use std::thread::JoinHandle;

/// A recording in progress.
pub struct Recording {
    id: hm_core::ObserverId,
    thread: JoinHandle<Result<EorRecorder, String>>,
}

impl Recording {
    /// Subscribe to everything in `src` and start the reader thread. With
    /// `resume`, the recorder continues the dump's hash chain.
    pub fn attach(src: &mut dyn DumpSource, resume: Option<Resume>) -> Result<Recording, String> {
        Self::attach_with(src, resume, Spec::everything())
    }

    /// [`Recording::attach`] with another spec (it must hold every field
    /// the dump hashes).
    pub fn attach_with(src: &mut dyn DumpSource, resume: Option<Resume>, spec: Spec) -> Result<Recording, String> {
        let sim = src.simulation_mut().ok_or("this source has no simulation to observe")?;
        let (id, reader) = subscribe(sim, spec)?;
        let thread = std::thread::spawn(move || {
            let mut rec = EorRecorder::new(resume);
            while let Some(s) = reader.next() {
                rec.push(&s)?;
            }
            Ok(rec)
        });
        Ok(Recording { id, thread })
    }

    /// Detach the subscription (ending the stream) and return what the
    /// reader recorded.
    pub fn finish(self, src: &mut dyn DumpSource) -> Result<EorRecorder, String> {
        if let Some(sim) = src.simulation_mut() {
            drop(sim.detach(self.id));
        }
        self.thread.join().map_err(|_| "the recorder thread panicked".to_string())?
    }
}
