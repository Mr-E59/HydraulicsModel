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
//!
//! Subscriptions (M12): [`Session::subscribe`] takes the JSON spec of
//! docs/BINDINGS.md. WASM has one thread, so the session itself takes each
//! step's snapshot from the ring right after the step and keeps it until
//! the next one; the host reads its fields as `Float64Array` views straight
//! over the ring slots in WASM memory (no copy), or as Arrow IPC bytes for
//! `apache-arrow` JS (a copy). Delivery is always `record`, and rates in
//! frames per wall-clock second are refused (no clock in WASM).
#![deny(unsafe_code)]

pub mod abi;

use hm_core::Mode;
use hm_core::state::blob::model_hash;
use hm_oracle_format::{ArrayData, Build, EndRecord, Level, Resume, StepArray, StepInfo};
use hm_run::dump::{DumpOptions, DumpSource, Dumper, chain_ext, parse_chain_ext};
use hm_run::engine;
use hm_stream::encode::{Encoder, IpcStream, Layout, Precision};
use hm_stream::{Delivery, HeldSnapshot, Reader};

/// A subscription of a WASM session.
struct WasmSub {
    id: hm_core::ObserverId,
    reader: Reader,
    encoder: Encoder,
    /// The snapshot of the last step, if the subscription took one.
    current: Option<HeldSnapshot>,
}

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
    subs: Vec<Option<WasmSub>>,
    units: hm_stream::Units,
    warning: Option<String>,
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
        let warning = opened.quality_warning();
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
        Ok(Session {
            src,
            opts,
            dumper,
            model_hash,
            heads: vec![],
            flows: vec![],
            subs: vec![],
            units: hm_stream::Units::default(),
            warning,
        })
    }

    /// The model hash a state blob must carry (None if the input failed).
    pub fn model_hash(&self) -> Option<u64> {
        self.model_hash
    }

    /// EPANET's error code if the model failed to open or set up.
    pub fn open_error(&self) -> Option<i32> {
        self.src.codes().fatal()
    }

    /// The session's warning, once: after loading, that the input asks for
    /// a quality analysis hm does not run.
    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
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
        let r = r.map(|o| o.map(Step::from)).map_err(|e| e.to_string())?;
        // each subscription takes this step's snapshot (if any) and lets
        // the previous one go; the ring never fills, so the engine never
        // waits (it could not: WASM has one thread)
        for sub in self.subs.iter_mut().flatten() {
            sub.current = None;
            sub.current = sub.reader.try_next_owned();
        }
        Ok(r)
    }

    /// Subscribe with a JSON spec (docs/BINDINGS.md): delivery is always
    /// `record`. Returns the subscription's number.
    pub fn subscribe(&mut self, json: &str) -> Result<u32, String> {
        let sim = self.src.simulation_mut().ok_or("the model did not open: no run")?;
        let mut spec = hm_stream::spec::spec_from_json(sim.model(), json, self.units)?;
        spec.delivery = Delivery::Record;
        spec.slots = spec.slots.max(3);
        let encoder = Encoder::new(sim.model(), &spec, Precision::F64, Layout::PerStep);
        let (id, reader) = hm_stream::subscribe(sim, spec)?;
        self.subs.push(Some(WasmSub { id, reader, encoder, current: None }));
        Ok((self.subs.len() - 1) as u32)
    }

    /// Choose the units of later subscriptions (without `units`) and of
    /// command values: "metric" (the default), "model" or "internal", with
    /// an optional metric flow unit (docs/INTEGRATION.md §5a).
    pub fn set_units(&mut self, units: &str, flow: Option<&str>) -> Result<(), String> {
        self.units = hm_stream::Units::parse(units, flow)?;
        Ok(())
    }

    /// Apply a command between steps (`KIND ID [INDEX] VALUE [VALUE]`, in
    /// the session's units; logged in the model's units). Returns EPANET's
    /// code.
    pub fn command(&mut self, line: &str, client: u32) -> Result<i32, String> {
        let sim = self.src.simulation_mut().ok_or("the model did not open: no run")?;
        let parsed =
            hm_core::command::parse_log(sim.model(), &format!("{} {} {client} {line}", sim.step(), sim.time()))?;
        let [r] = parsed.as_slice() else { return Err("one command expected".into()) };
        let libm = hm_core::simulation::libm_for(sim.mode());
        let cmd = hm_stream::units::command_to_model(r.cmd, self.units, sim.model(), &sim.prepared().curve_kind, libm);
        match sim.apply(cmd, client) {
            Ok(()) => Ok(0),
            Err(hm_core::ApplyError::Epanet(c)) => Ok(c),
            Err(e) => Err(e.to_string()),
        }
    }

    /// The command log as text (docs/COMMANDS.md).
    pub fn command_log(&self) -> Result<String, String> {
        let sim = self.src.simulation().ok_or("the model did not open: no run")?;
        Ok(hm_core::command::format_log(sim.model(), sim.command_log()))
    }

    /// End a subscription.
    pub fn unsubscribe(&mut self, k: u32) -> Result<(), String> {
        let sub = self.subs.get_mut(k as usize).and_then(Option::take).ok_or("no such subscription")?;
        if let Some(sim) = self.src.simulation_mut() {
            drop(sim.detach(sub.id));
        }
        Ok(())
    }

    fn sub(&self, k: u32) -> Result<&WasmSub, String> {
        self.subs.get(k as usize).and_then(Option::as_ref).ok_or_else(|| "no such subscription".into())
    }

    /// The snapshot the last step gave subscription `k`, if any.
    pub fn frame(&self, k: u32) -> Result<Option<&HeldSnapshot>, String> {
        Ok(self.sub(k)?.current.as_ref())
    }

    /// The subscribed field names, in column order.
    pub fn sub_fields(&self, k: u32) -> Result<Vec<&'static str>, String> {
        Ok(self.sub(k)?.reader.fields().iter().map(|f| f.name()).collect())
    }

    /// Table `table` of the current frame as an Arrow IPC stream (schema,
    /// one batch, end marker), for `apache-arrow` JS. A copy.
    pub fn frame_ipc(&mut self, k: u32, table: &str) -> Result<Vec<u8>, String> {
        let sub = self.subs.get_mut(k as usize).and_then(Option::as_mut).ok_or("no such subscription")?;
        let d = hm_stream::encode::TABLES
            .into_iter()
            .find(|d| d.name() == table)
            .ok_or_else(|| format!("unknown table {table:?}"))?;
        let schema = sub.encoder.schema(d).ok_or_else(|| format!("the subscription has no {table} table"))?;
        let snap = sub.current.as_ref().ok_or("no frame")?;
        let enc = &mut sub.encoder;
        let batches = snap.with(|s| enc.encode(s)).map_err(|e| e.to_string())?;
        let b = batches.into_iter().find(|(x, _)| *x == d).ok_or("no batch")?.1;
        let mut st = IpcStream::new(&schema).map_err(|e| e.to_string())?;
        st.write(&b).map_err(|e| e.to_string())?;
        st.finish().map_err(|e| e.to_string())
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
    fn a_requested_quality_analysis_warns_once() {
        let inp = |f: &str| std::fs::read(format!("{}/../../corpus/networks/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut s = Session::load_inp(&inp("Net1.inp"), &[], Level::Hashes).unwrap();
        assert!(s.take_warning().unwrap().contains("hydraulics only"));
        while s.step().unwrap().is_some() {}
        assert_eq!(s.take_warning(), None);
        let mut s = Session::load_inp(&inp("coverage_dw_si.inp"), &[], Level::Hashes).unwrap();
        assert_eq!(s.take_warning(), None);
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
