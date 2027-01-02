//! Connects the dump loop to the engine: [`import`] and [`open`] take an
//! input file's bytes and the `--set` overrides as the oracle applies them;
//! [`EngineSource`] runs a [`Simulation`] for the dump loop. A part of the
//! engine that is not written yet is reported as [`Unavailable`], so
//! `hm check` can say "not run" instead of failing.

use crate::dump::{DumpSource, IterSink, OpenCodes};
use hm_core::model::QualityType;
use hm_core::simulation::libm_for;
use hm_core::solver::{IterHook, NoHook, RunLog, Workspace};
use hm_core::{
    ApplyError, CommandRecord, Mode, Model, ModelSource, NetworkSizes, Prepared, Simulation, State, TimeParam,
};
use hm_oracle_format::{ArrayData, Counts, StepArray};
use std::fmt;
use std::rc::Rc;

/// The `--set` keys the oracle accepts (`KEYS` in oracle.c), in the same
/// spelling. `true` = a time parameter (seconds).
pub const SETTING_KEYS: [(&str, bool); 22] = [
    ("DURATION", true),
    ("HYDSTEP", true),
    ("QUALSTEP", true),
    ("PATTERNSTEP", true),
    ("PATTERNSTART", true),
    ("REPORTSTEP", true),
    ("REPORTSTART", true),
    ("RULESTEP", true),
    ("STARTTIME", true),
    ("TRIALS", false),
    ("ACCURACY", false),
    ("TOLERANCE", false),
    ("EMITEXPON", false),
    ("DEMANDMULT", false),
    ("HEADERROR", false),
    ("FLOWCHANGE", false),
    ("CHECKFREQ", false),
    ("MAXCHECK", false),
    ("DAMPLIMIT", false),
    ("SP_GRAVITY", false),
    ("SP_VISCOS", false),
    ("UNBALANCED", false),
];

/// Split `KEY=VALUE` and check the key. The value text is kept verbatim: it
/// goes into the header as the oracle writes it.
pub fn parse_setting(kv: &str) -> Result<(String, String), String> {
    let (k, v) = kv.split_once('=').ok_or_else(|| format!("bad --set {kv}: expected KEY=VALUE"))?;
    if !SETTING_KEYS.iter().any(|(name, _)| *name == k) {
        return Err(format!("bad --set {kv}: unknown key {k}"));
    }
    if v.trim().parse::<f64>().is_err() {
        return Err(format!("bad --set {kv}: value is not a number"));
    }
    Ok((k.to_string(), v.to_string()))
}

/// Why the engine cannot run a case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// A part of the engine that is not written yet.
    NotImplemented(String),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unavailable::NotImplemented(m) => f.write_str(m),
        }
    }
}

/// A model after the same steps the oracle takes before running a case:
/// `EN_open`, the `--set` overrides, `EN_setqualtype(NONE)`.
pub struct Opened {
    /// The model, if the input opened (`open_error` <= 100).
    pub model: Option<Model>,
    /// What `EN_openH` derives, if it succeeded.
    pub prepared: Option<Prepared>,
    /// Codes from `EN_open`, the settings and `EN_openH`.
    pub codes: OpenCodes,
    /// The counts EPANET keeps after a failed `EN_open` (no model then).
    pub open_sizes: NetworkSizes,
    /// The quality analysis the input asked for, before it was turned off.
    pub quality: QualityType,
}

impl Opened {
    /// The [`quality_warning`] of this input; `None` also if the run cannot
    /// start (its error code says why).
    pub fn quality_warning(&self) -> Option<String> {
        if self.codes.fatal().is_some() { None } else { quality_warning(self.quality) }
    }
}

/// What to tell the user once when an input asks for a water-quality
/// analysis: hm runs hydraulics only. `None` if it asks for none.
pub fn quality_warning(asked: QualityType) -> Option<String> {
    let what = match asked {
        QualityType::None => return None,
        QualityType::Chem => "chemical",
        QualityType::Age => "water age",
        QualityType::Trace => "source trace",
    };
    Some(format!(
        "the input asks for a water-quality analysis ({what}), but hm runs hydraulics only: \
         quality is not computed, and any quality values in the output are not results"
    ))
}

/// Import `input` and apply `settings` as the oracle does. Settings that are
/// options (`EN_setoption`) are not implemented yet.
pub fn import(input: &[u8], settings: &[(String, String)], mode: Mode) -> Result<Opened, Unavailable> {
    let mut codes = OpenCodes::default();
    let mut model = match hm_inp::InpSource::new(mode).load(input) {
        Ok(m) => m,
        Err(e) => {
            codes.open_error = e.code;
            return Ok(Opened { model: None, prepared: None, codes, open_sizes: e.sizes, quality: QualityType::None });
        }
    };
    for (k, v) in settings {
        let Some(p) = TimeParam::from_key(k) else {
            return Err(Unavailable::NotImplemented(format!("setting {k} (EN_setoption) is not implemented yet")));
        };
        // oracle.c: atof(value), then (long) for time parameters
        let x: f64 = v.trim().parse().unwrap_or(0.0);
        if let Err(e) = model.set_time_param(p, hm_core::cconv::c_long(x))
            && codes.setting_error == 0
        {
            codes.setting_error = e;
        }
    }
    let quality = model.qual.qualflag;
    model.set_quality_none();
    let prepared = match Prepared::new(&model, libm_for(mode)) {
        Ok(p) => Some(p),
        Err(code) => {
            codes.openh_error = code;
            None
        }
    };
    Ok(Opened { model: Some(model), prepared, codes, open_sizes: NetworkSizes::default(), quality })
}

/// The model as the oracle holds it before `EN_openH`: imported, the
/// `--set` overrides applied, quality off. `None` if the input does not open
/// (or a setting fails). Also the quality analysis the input asked for. For
/// timing set-up separately (`hm bench`).
pub fn import_model(
    input: &[u8],
    settings: &[(String, String)],
    mode: Mode,
) -> Result<Option<(Model, QualityType)>, Unavailable> {
    let mut model = match hm_inp::InpSource::new(mode).load(input) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };
    for (k, v) in settings {
        let Some(p) = TimeParam::from_key(k) else {
            return Err(Unavailable::NotImplemented(format!("setting {k} (EN_setoption) is not implemented yet")));
        };
        let x: f64 = v.trim().parse().unwrap_or(0.0);
        if model.set_time_param(p, hm_core::cconv::c_long(x)).is_err() {
            return Ok(None);
        }
    }
    let quality = model.qual.qualflag;
    model.set_quality_none();
    Ok(Some((model, quality)))
}

/// Open a case for a run: import, apply settings, prepare hydraulics,
/// initialise the state (`EN_open`, `--set`, `EN_openH`, `EN_initH`).
pub fn open(input: &[u8], settings: &[(String, String)], mode: Mode) -> Result<Box<dyn DumpSource>, Unavailable> {
    Ok(source(import(input, settings, mode)?, mode))
}

/// The run of an imported case (`EN_initH`), or its failure. `mode` must be
/// the one it was imported in.
pub fn source(opened: Opened, mode: Mode) -> Box<dyn DumpSource> {
    // An input or set-up error is a result, not a failure: the dump gets an
    // X record with EPANET's code (the expected-error corpus cases).
    if opened.codes.fatal().is_some() {
        return Box::new(FailedOpen::new(&opened));
    }
    let (model, prepared) = (opened.model.unwrap(), opened.prepared.unwrap());
    Box::new(EngineSource::new(model, prepared, opened.codes, mode))
}

/// The engine behind the dump loop: one `run_h` is `EN_runH`, one `next_h`
/// is `EN_nextH`.
pub struct EngineSource {
    sim: Simulation,
    log: Option<Rc<dyn RunLog>>,
    codes: OpenCodes,
    counts: Counts,
    // step arrays that are not stored in this form in the state
    int_scalars: [i64; 3],
    solver_scalars: [f64; 8],
    link_status: Vec<u8>,
    old_status: Vec<u8>,
    pump_energy: Vec<f64>,
    // the command script of `set_commands`, its cursor, the codes so far
    script: Vec<CommandRecord>,
    next_cmd: usize,
    cmd_codes: Vec<i32>,
    cmd_error: Option<String>,
    attempts: Vec<CommandRecord>,
}

impl EngineSource {
    /// Start a run of a prepared model.
    pub fn new(model: Model, prepared: Prepared, codes: OpenCodes, mode: Mode) -> Self {
        let counts = Counts {
            nodes: model.nodes.len(),
            links: model.links.len(),
            junctions: model.njuncs(),
            tanks: model.tanks.len(),
            pumps: model.pumps.link.len(),
            coeffs: prepared.sparse.ncoeffs,
        };
        let mut e = EngineSource {
            link_status: vec![0; model.links.len()],
            old_status: vec![0; model.links.len() + model.tanks.len()],
            pump_energy: vec![0.0; 8 * model.pumps.link.len()],
            sim: Simulation::new(model, prepared, mode),
            log: None,
            codes,
            counts,
            int_scalars: [0; 3],
            solver_scalars: [0.0; 8],
            script: vec![],
            next_cmd: 0,
            cmd_codes: vec![],
            cmd_error: None,
            attempts: vec![],
        };
        e.refresh();
        e
    }

    /// The simulation being run.
    pub fn simulation(&self) -> &Simulation {
        &self.sim
    }

    /// The simulation, to attach observers or apply commands.
    pub fn simulation_mut(&mut self) -> &mut Simulation {
        &mut self.sim
    }

    /// Apply the script's commands for the step about to run (oracle.c's
    /// `apply_commands`). Commands of earlier steps (before a restore) are
    /// in the restored log already and are skipped. A `*` line applies at
    /// the first boundary at or after its time.
    fn apply_script(&mut self) {
        use hm_core::command::ANY_STEP;
        let (step, now) = (self.sim.step(), self.sim.time());
        while self.next_cmd < self.script.len() && self.script[self.next_cmd].step < step {
            self.next_cmd += 1;
        }
        while let Some(&r) = self.script.get(self.next_cmd) {
            let due = if r.step == ANY_STEP { r.t <= now } else { r.step == step };
            if !due {
                break;
            }
            self.next_cmd += 1;
            if r.step != ANY_STEP && r.t != now && self.cmd_error.is_none() {
                self.cmd_error = Some(format!("command for step {} at t={}, but the time is {now}", r.step, r.t));
            }
            let code = match self.sim.apply(r.cmd, r.client) {
                Ok(()) => 0,
                Err(ApplyError::Epanet(c)) => c,
                Err(e) => {
                    if self.cmd_error.is_none() {
                        self.cmd_error = Some(e.to_string());
                    }
                    -1
                }
            };
            self.cmd_codes.push(code);
            self.attempts.push(CommandRecord { step, t: now, ..r });
        }
    }

    /// Every command tried so far, with the step and time it was applied
    /// at (refused ones too, in order): a script with `*` lines, resolved.
    pub fn attempts(&self) -> &[CommandRecord] {
        &self.attempts
    }

    /// Copy the state into the dump's array layouts.
    fn refresh(&mut self) {
        let s = self.sim.state();
        self.int_scalars = [s.htime, s.solver.iterations, s.solver.deficient_nodes];
        let v = &s.solver;
        self.solver_scalars = [
            v.relative_error,
            v.max_head_error,
            v.max_flow_change,
            v.demand_reduction,
            v.leakage_loss,
            v.relax_factor,
            v.dsystem,
            v.emax,
        ];
        for (d, x) in self.link_status.iter_mut().zip(&s.link_status) {
            *d = x.code() as u8;
        }
        for (d, x) in self.old_status.iter_mut().zip(&s.old_status) {
            *d = x.code() as u8;
        }
        for (i, e) in s.energy.iter().enumerate() {
            self.pump_energy[8 * i..8 * i + 8].copy_from_slice(&e.fields());
        }
    }
}

/// Forwards the solver's iteration hook to a dump's iteration sink.
struct HookToSink<'a> {
    sink: &'a mut dyn IterSink,
    nj: usize,
    ncoeffs: usize,
    status: Vec<u8>,
}

impl IterHook for HookToSink<'_> {
    fn iteration(&mut self, stage: u8, iter: i32, code: i32, s: &State, w: &Workspace) {
        for (d, x) in self.status.iter_mut().zip(&s.link_status) {
            *d = x.code() as u8;
        }
        let arrays = [
            ArrayData::F64(&w.p),
            ArrayData::F64(&w.y),
            ArrayData::F64(&w.aii[1..=self.nj]),
            ArrayData::F64(&w.aij[1..=self.ncoeffs]),
            ArrayData::F64(&w.f[1..=self.nj]),
            ArrayData::F64(&w.xflow),
            ArrayData::F64(&s.link_flow),
            ArrayData::F64(&s.node_head),
            ArrayData::U8(&self.status),
        ];
        self.sink.record(iter, stage, code, &arrays);
    }
}

impl DumpSource for EngineSource {
    fn counts(&self) -> Counts {
        self.counts
    }
    fn node_ids(&self) -> &[String] {
        &self.sim.model().meta.node_ids
    }
    fn link_ids(&self) -> &[String] {
        &self.sim.model().meta.link_ids
    }
    fn codes(&self) -> OpenCodes {
        self.codes
    }
    fn run_h(&mut self, iters: Option<&mut dyn IterSink>) -> (i64, i32) {
        if self.next_cmd < self.script.len() {
            self.apply_script();
        }
        let r = match iters {
            Some(sink) => {
                let mut hook = HookToSink {
                    sink,
                    nj: self.counts.junctions,
                    ncoeffs: self.counts.coeffs,
                    status: vec![0; self.counts.links],
                };
                match &self.log {
                    Some(l) => self.sim.run_h_logged(&mut hook, l.as_ref()),
                    None => self.sim.run_h_with(&mut hook),
                }
            }
            None => match &self.log {
                Some(l) => self.sim.run_h_logged(&mut NoHook, l.as_ref()),
                None => self.sim.run_h(),
            },
        };
        self.refresh();
        (r.t, r.code)
    }
    fn step_array(&self, a: StepArray) -> ArrayData<'_> {
        let s = self.sim.state();
        match a {
            StepArray::IntScalars => ArrayData::I64(&self.int_scalars),
            StepArray::SolverScalars => ArrayData::F64(&self.solver_scalars),
            StepArray::FlowBalance => ArrayData::F64(&s.flow_balance),
            StepArray::NodeHead => ArrayData::F64(&s.node_head),
            StepArray::NodeDemand => ArrayData::F64(&s.node_demand),
            StepArray::FullDemand => ArrayData::F64(&s.full_demand),
            StepArray::DemandFlow => ArrayData::F64(&s.demand_flow),
            StepArray::EmitterFlow => ArrayData::F64(&s.emitter_flow),
            StepArray::LeakageFlow => ArrayData::F64(&s.leakage_flow),
            StepArray::LinkFlow => ArrayData::F64(&s.link_flow),
            StepArray::LinkSetting => ArrayData::F64(&s.link_setting),
            StepArray::LinkStatus => ArrayData::U8(&self.link_status),
            StepArray::OldStatus => ArrayData::U8(&self.old_status),
            StepArray::TankVolume => ArrayData::F64(&s.tank_v),
            StepArray::PumpEnergy => ArrayData::F64(&self.pump_energy),
        }
    }
    fn next_h(&mut self) -> Result<(i64, i32), String> {
        let r = match &self.log {
            Some(l) => self.sim.next_h_logged(l.as_ref()),
            None => self.sim.next_h(),
        };
        self.refresh();
        r
    }
    fn save_state(&self, ext: &[u8]) -> Option<Vec<u8>> {
        Some(self.sim.save_state(ext))
    }
    fn simulation(&self) -> Option<&Simulation> {
        Some(&self.sim)
    }
    fn simulation_mut(&mut self) -> Option<&mut Simulation> {
        Some(&mut self.sim)
    }
    fn set_run_log(&mut self, log: Rc<dyn RunLog>) {
        self.log = Some(log);
    }
    fn set_commands(&mut self, log: &str) -> Result<(), String> {
        self.script = hm_core::command::parse_log(self.sim.model(), log)?;
        use hm_core::command::ANY_STEP;
        let explicit = self.script.iter().filter(|r| r.step != ANY_STEP).count();
        if explicit != 0 && explicit != self.script.len() {
            return Err("command log: either every line has a step or none (`*`)".into());
        }
        if self.script.windows(2).any(|w| w[1].step < w[0].step || (w[0].step == ANY_STEP && w[1].t < w[0].t)) {
            return Err("command log: steps (or times of `*` lines) must not decrease".into());
        }
        self.next_cmd = 0;
        Ok(())
    }
    fn command_texts(&self) -> Option<(String, String)> {
        let m = self.sim.model();
        Some((hm_core::command::format_log(m, self.sim.command_log()), hm_core::command::format_log(m, &self.attempts)))
    }
    fn command_codes(&self) -> Result<Vec<i32>, String> {
        if let Some(e) = &self.cmd_error {
            return Err(e.clone());
        }
        // a resolved log must be used up (the oracle insists too); an
        // authored `*` script may name times the run never reached
        let explicit = self.script.first().is_some_and(|r| r.step != hm_core::command::ANY_STEP);
        if explicit && self.next_cmd < self.script.len() && self.sim.state().htime > self.sim.model().times.dur {
            return Err(format!("{} commands after the last step were not applied", self.script.len() - self.next_cmd));
        }
        Ok(self.cmd_codes.clone())
    }
    fn restore_state(&mut self, blob: &[u8]) -> Result<Vec<u8>, String> {
        let ext = self.sim.restore_state(blob).map_err(|e| e.to_string())?;
        self.refresh();
        Ok(ext)
    }
}

/// A case that failed at input or set-up: its dump has only an `X` record,
/// after the header the oracle writes for it (oracle.c): the counts EPANET
/// holds, the step arrays registered at those sizes, `coeffs` 0, and the
/// node and link IDs only if the input opened (`open_error` <= 100).
pub struct FailedOpen {
    /// The failure codes.
    pub codes: OpenCodes,
    /// The header counts (`coeffs` 0).
    pub counts: Counts,
    /// Node IDs; empty after an input error.
    pub node_ids: Vec<String>,
    /// Link IDs; empty after an input error.
    pub link_ids: Vec<String>,
}

impl FailedOpen {
    /// The failed case as `import` left it.
    pub fn new(opened: &Opened) -> Self {
        let (counts, node_ids, link_ids) = match &opened.model {
            // EN_open succeeded, EN_openH failed: Ncoeffs is not used
            Some(m) => (
                Counts {
                    nodes: m.nodes.len(),
                    links: m.links.len(),
                    junctions: m.njuncs(),
                    tanks: m.tanks.len(),
                    pumps: m.pumps.link.len(),
                    coeffs: 0,
                },
                m.meta.node_ids.clone(),
                m.meta.link_ids.clone(),
            ),
            None => {
                let s = opened.open_sizes;
                let counts = Counts {
                    nodes: s.nodes,
                    links: s.links,
                    junctions: s.junctions,
                    tanks: s.tanks,
                    pumps: s.pumps,
                    coeffs: 0,
                };
                (counts, vec![], vec![])
            }
        };
        FailedOpen { codes: opened.codes, counts, node_ids, link_ids }
    }
}

impl DumpSource for FailedOpen {
    fn counts(&self) -> Counts {
        self.counts
    }
    fn node_ids(&self) -> &[String] {
        &self.node_ids
    }
    fn link_ids(&self) -> &[String] {
        &self.link_ids
    }
    fn codes(&self) -> OpenCodes {
        self.codes
    }
    fn run_h(&mut self, _: Option<&mut dyn IterSink>) -> (i64, i32) {
        unreachable!("a failed open has no steps")
    }
    fn step_array(&self, _: StepArray) -> ArrayData<'_> {
        unreachable!("a failed open has no steps")
    }
    fn next_h(&mut self) -> Result<(i64, i32), String> {
        unreachable!("a failed open has no steps")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(parse_setting("HYDSTEP=1"), Ok(("HYDSTEP".into(), "1".into())));
        assert!(parse_setting("HYDSTEP").is_err());
        assert!(parse_setting("FOO=1").is_err());
        assert!(parse_setting("DURATION=abc").is_err());
    }

    #[test]
    fn extended_period_runs_with_and_without_rules() {
        let inp = b"[JUNCTIONS]\nJ1 10 1\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[END]\n";
        let mut src = open(inp, &[], Mode::D0).ok().unwrap();
        assert_eq!(src.run_h(None), (0, 0));
        assert_eq!(src.next_h(), Ok((0, 0)));
        // two hours at the default 1-h step: t = 0, 3600, 7200
        let mut src = open(inp, &[("DURATION".into(), "7200".into())], Mode::D0).ok().unwrap();
        let mut times = vec![];
        loop {
            times.push(src.run_h(None).0);
            let (tstep, _) = src.next_h().unwrap();
            if tstep == 0 {
                break;
            }
        }
        assert_eq!(times, [0, 3600, 7200]);
        let with_rule = b"[JUNCTIONS]\nJ1 10 1\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[RULES]\nRULE 1\nIF SYSTEM TIME > 1\nTHEN PIPE P1 STATUS IS CLOSED\n[TIMES]\nDuration 2\n[END]\n";
        // The default rule step is 360 s (a tenth of the hydraulic step); the
        // rule first holds at 3960 s, where the step is cut short.
        let mut src = open(with_rule, &[], Mode::D0).ok().unwrap();
        let mut times = vec![];
        loop {
            times.push(src.run_h(None).0);
            let (tstep, _) = src.next_h().unwrap();
            if tstep == 0 {
                break;
            }
        }
        assert_eq!(times, [0, 3600, 3960, 7200]);
    }

    #[test]
    fn a_requested_quality_analysis_gives_a_warning() {
        let inp = |quality: &str| {
            format!(
                "[JUNCTIONS]\nJ1 10 1\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[OPTIONS]\n{quality}\n[END]\n"
            )
        };
        let warning = |q: &str| import(inp(q).as_bytes(), &[], Mode::D0).unwrap().quality_warning();
        assert_eq!(warning(""), None);
        assert_eq!(warning("Quality None mg/L"), None);
        for (q, what) in [
            ("Quality Chlorine mg/L", "(chemical)"),
            ("Quality Age", "(water age)"),
            ("Quality Trace R1", "(source trace)"),
        ] {
            let w = warning(q).unwrap();
            assert!(w.contains(what) && w.contains("hydraulics only") && w.contains("not results"), "{w}");
        }
        // a run that cannot start says so with its error code, nothing else
        assert_eq!(
            import(b"[JUNCTIONS]\nJ1 x\n[OPTIONS]\nQuality Age\n", &[], Mode::D0).unwrap().quality_warning(),
            None
        );
    }

    #[test]
    fn input_and_setup_errors_become_results() {
        let bad = open(b"[JUNCTIONS]\nJ1 x\n", &[], Mode::D0).ok().unwrap();
        assert_eq!(bad.codes().fatal(), Some(200));
        let unlinked = b"[JUNCTIONS]\nJ1 10\nJ2 10\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[END]\n";
        let src = open(unlinked, &[], Mode::D0).ok().unwrap();
        assert_eq!(src.codes(), OpenCodes { open_error: 0, setting_error: 0, openh_error: 233 });
    }
}
