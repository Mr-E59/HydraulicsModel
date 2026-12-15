//! The WebAssembly API (milestone M8, docs/WASM_API.md).
//!
//! WASM always runs the portable mode: the pinned software libm, no glibc.
//! [`Session`] is the API in Rust; [`abi`] exports it to a JavaScript host
//! with plain numbers and one byte buffer each way (no generated glue).
//!
//! A session runs the model through the same code as `hm dump`
//! (`hm-run`'s dump loop over `hm_core::Simulation`), so it produces the
//! same `.eor` records and run hash as a native `hm dump --mode portable`,
//! and its state blobs are interchangeable with `hm run` / `hm resume`.
#![deny(unsafe_code)]

pub mod abi;

use hm_core::Mode;
use hm_core::state::blob::model_hash;
use hm_oracle_format::{ArrayData, Build, EndRecord, Level, Resume, StepArray, StepInfo};
use hm_run::dump::{DumpOptions, DumpSource, Dumper, chain_ext, parse_chain_ext};
use hm_run::engine;

/// Engine version, for the host page to display.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The determinism mode of every WASM session.
pub const MODE: Mode = Mode::Portable;

/// Build information for dump headers written in WASM.
fn build() -> Build {
    Build {
        cc: "wasm32-unknown-unknown".into(),
        cflags: format!("hm-wasm {} {}", version(), if cfg!(debug_assertions) { "debug" } else { "release" }),
        glibc: String::new(),
    }
}

/// One step's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// Hydraulic time of the solved state (s).
    pub t: i64,
    /// Time to the next step (s); 0 on the last step.
    pub tstep: i64,
    /// `EN_runH` code (warnings 1–6; above 100 is an error).
    pub run_code: i32,
    /// `EN_nextH` code.
    pub next_code: i32,
}

impl From<StepInfo> for Step {
    fn from(i: StepInfo) -> Self {
        Step { t: i.t, tstep: i.tstep, run_code: i.run_code, next_code: i.next_code }
    }
}

/// A model loaded from `.inp` text and being run, with its `.eor` dump
/// written as it goes.
pub struct Session {
    src: Box<dyn DumpSource>,
    opts: DumpOptions,
    dumper: Dumper<Vec<u8>>,
    model_hash: Option<u64>,
    heads: Vec<f64>,
    flows: Vec<f64>,
}

fn copy(a: ArrayData<'_>, to: &mut Vec<f64>) {
    to.clear();
    if let ArrayData::F64(x) = a {
        to.extend_from_slice(x);
    }
}

impl Session {
    /// `load_inp`: import `.inp` text with `--set`-style overrides
    /// (`KEY=VALUE`, as `hm dump` takes them), prepare and initialise. An
    /// input or set-up error is not an `Err`: the session then has no steps
    /// and its dump holds EPANET's error code, as the oracle's does. `Err`
    /// is only for a bad setting or a part of the engine not written yet.
    pub fn load_inp(text: &[u8], settings: &[&str], level: Level) -> Result<Session, String> {
        Self::load_inp_with(text, settings, "", level)
    }

    /// [`Session::load_inp`] with a command log (docs/COMMANDS.md), applied
    /// before each step as `hm replay` applies it; empty for none.
    pub fn load_inp_with(text: &[u8], settings: &[&str], commands: &str, level: Level) -> Result<Session, String> {
        let settings = settings.iter().map(|s| engine::parse_setting(s)).collect::<Result<Vec<_>, _>>()?;
        let opened = engine::import(text, &settings, MODE).map_err(|u| u.to_string())?;
        let model_hash = opened.model.as_ref().map(model_hash);
        let mut src = engine::source(opened, MODE);
        if !commands.trim().is_empty() && src.codes().fatal().is_none() {
            src.set_commands(commands)?;
        }
        let opts = DumpOptions {
            settings,
            mode: MODE.name().into(),
            level,
            to_step: -1,
            build: build(),
            ..Default::default()
        };
        let dumper = Dumper::new(src.as_ref(), &opts, Vec::new()).map_err(|e| e.to_string())?;
        Ok(Session { src, opts, dumper, model_hash, heads: vec![], flows: vec![] })
    }

    /// The model hash a state blob must carry (None if the input failed).
    pub fn model_hash(&self) -> Option<u64> {
        self.model_hash
    }

    /// EPANET's error code if the model failed to open or set up.
    pub fn open_error(&self) -> Option<i32> {
        self.src.codes().fatal()
    }

    /// `step`: solve at the current time (`EN_runH`), keep the heads and
    /// flows of that solution, and advance (`EN_nextH`). `None` once the run
    /// has ended.
    pub fn step(&mut self) -> Result<Option<Step>, String> {
        let (heads, flows) = (&mut self.heads, &mut self.flows);
        let r = self.dumper.step(self.src.as_mut(), &mut |s, _| {
            copy(s.step_array(StepArray::NodeHead), heads);
            copy(s.step_array(StepArray::LinkFlow), flows);
        });
        r.map(|o| o.map(Step::from)).map_err(|e| e.to_string())
    }

    /// True once the run has ended.
    pub fn is_done(&self) -> bool {
        self.dumper.is_done()
    }

    /// Node heads (ft) of the last solved step, in node order.
    pub fn heads(&self) -> &[f64] {
        &self.heads
    }

    /// Link flows (cfs) of the last solved step, in link order.
    pub fn flows(&self) -> &[f64] {
        &self.flows
    }

    /// Node and link IDs, in index order.
    pub fn ids(&self) -> (&[String], &[String]) {
        (self.src.node_ids(), self.src.link_ids())
    }

    /// `save_state`: the complete state between two steps, as a blob that
    /// `restore_state` here or `hm resume` natively can continue from. It
    /// carries the dump's hash chain, so the resumed dump ends with the
    /// whole run's hash.
    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        self.src.save_state(&chain_ext(&self.dumper.chain())).ok_or_else(|| "this model has no run to save".into())
    }

    /// `restore_state`: continue from a blob saved here or by `hm run
    /// --pause-at` for the same input and settings. The dump starts again
    /// at the paused step and continues the blob's hash chain.
    pub fn restore_state(&mut self, blob: &[u8]) -> Result<Resume, String> {
        let ext = self.src.restore_state(blob)?;
        let chain = parse_chain_ext(&ext)?;
        let opts = DumpOptions { resume: Some(chain), ..self.opts.clone() };
        self.dumper = Dumper::new(self.src.as_ref(), &opts, Vec::new()).map_err(|e| e.to_string())?;
        self.heads.clear();
        self.flows.clear();
        Ok(chain)
    }

    /// Run to the end, then return the end record and the `.eor` bytes
    /// written since loading (or since the last restore). The session is
    /// used up.
    pub fn finish(mut self) -> Result<(EndRecord, Vec<u8>), String> {
        while self.step()?.is_some() {}
        self.dumper.finish().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET: &[u8] = b"[JUNCTIONS]\nJ1 10 50\nJ2 12 80\n[RESERVOIRS]\nR1 100\n[TANKS]\nT1 60 10 0 20 30 0\n\
[PIPES]\nP1 R1 J1 1000 12 100\nP2 J1 J2 1000 8 100\nP3 J2 T1 1000 8 100\n[EMITTERS]\nJ1 0.5\n[TIMES]\nDuration 6\n[END]\n";

    fn run(s: Session) -> EndRecord {
        s.finish().unwrap().0
    }

    #[test]
    fn steps_and_resumes_like_one_run() {
        let whole = run(Session::load_inp(NET, &[], Level::Hashes).unwrap());
        assert!(whole.n_steps > 3, "{whole:?}");
        let mut s = Session::load_inp(NET, &[], Level::Hashes).unwrap();
        let first = s.step().unwrap().unwrap();
        assert_eq!(first.t, 0);
        assert!(first.tstep > 0);
        assert_eq!(s.heads().len(), 4);
        assert_eq!(s.flows().len(), 3);
        s.step().unwrap();
        s.step().unwrap();
        let blob = s.save_state().unwrap();
        // the rest of this session, and a fresh session restored from the blob
        assert_eq!(run(s), whole);
        let mut r = Session::load_inp(NET, &[], Level::Hashes).unwrap();
        assert_eq!(r.restore_state(&blob).unwrap().step, 3);
        assert_eq!(run(r), whole);
    }

    #[test]
    fn errors_are_results() {
        let s = Session::load_inp(b"[JUNCTIONS]\nJ1 x\n", &[], Level::Hashes).unwrap();
        assert_eq!(s.open_error(), Some(200));
        assert!(s.save_state().is_err());
        assert_eq!(run(s).last_code, 200);
        assert!(Session::load_inp(NET, &["NOPE=1"], Level::Hashes).is_err());
    }
}
