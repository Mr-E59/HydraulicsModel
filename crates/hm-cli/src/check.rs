//! `hm check`: run the corpus with the engine and compare with the manifest.
//!
//! Every case in `corpus/cases.json` (of the chosen tier) is run with the
//! engine into `results/runs/hm/<case>.eor`, and its run hash, step count
//! and last code are compared with `results/manifest.json`. Expected-error
//! cases must fail with the manifest's code.
//!
//! The baseline `results/d0-baseline.json` is a ratchet, and the check fails
//! in both directions:
//! - a **regression**: a listed case no longer matches;
//! - an **unlisted match**: a case matches but is not listed. Run
//!   `hm check --update-baseline` and commit the file, so the case is
//!   protected from then on.
//!
//! Cases that do not match yet (and are not listed) are reported, not failed;
//! until the engine runs (M4) every case is "not run".
//!
//! With `--resume` (M7) each case also pauses and resumes: the run saves a
//! state blob at the pause points below, and each blob is restored into an
//! engine opened afresh from the input, with a scrambled workspace. Every
//! resumed run must end with the manifest's run hash, step count and last
//! code, or the case does not match. Pause points (docs/PHASE1_PLAN.md M7):
//! - about 25 %, 50 % and 90 % of the manifest's steps;
//! - the first step boundary after step 1 where a link status or setting
//!   changed (a control, a rule or a status check acted), and the one after
//!   it; and the first boundary where a link setting changed;
//! - the first boundary at half past an hour (mid-hour in the 1-s cases).

use crate::dump::{
    Boundary, DumpError, DumpOptions, DumpSource, chain_ext_with, ext_extra, parse_chain_ext, write_dump_observed,
};
use crate::engine;
use crate::epanet_files::{EpanetFiles, EpanetPaths};
use crate::observe::Recording;
use hm_core::Mode;
use hm_oracle_format::{ArrayData, Level, StepArray, read_summary};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Options for [`run`]. Paths are relative to `root` unless absolute.
#[derive(Clone, Debug)]
pub struct CheckOptions {
    /// Repository root.
    pub root: PathBuf,
    /// Case list.
    pub cases: PathBuf,
    /// Reference manifest.
    pub manifest: PathBuf,
    /// Cases that matched before and must keep matching.
    pub baseline: PathBuf,
    /// Where the engine's dumps go.
    pub out_dir: PathBuf,
    /// `quick` or `full`.
    pub full_tier: bool,
    /// Restrict to these case names (empty = all of the tier).
    pub only: Vec<String>,
    /// Add newly matching cases to the baseline.
    pub update_baseline: bool,
    /// Also pause and resume every case (see the module docs).
    pub resume: bool,
    /// Also write EPANET's own files and compare them with the oracle's
    /// in `epanet_ref` (M10).
    pub epanet_files: bool,
    /// The oracle's files (`tools/run_cases.py --epanet-files`).
    pub epanet_ref: PathBuf,
    /// Also record every run (resumed runs too) through an `hm-stream`
    /// subscription to every field of every element, and require the
    /// hashes rebuilt from the stream to equal the manifest's (M11).
    pub observe: bool,
}

impl CheckOptions {
    /// Defaults for a repository root.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        CheckOptions {
            root: root.into(),
            cases: "corpus/cases.json".into(),
            manifest: "results/manifest.json".into(),
            baseline: "results/d0-baseline.json".into(),
            out_dir: "results/runs/hm".into(),
            full_tier: false,
            only: vec![],
            update_baseline: false,
            resume: false,
            epanet_files: false,
            epanet_ref: "results/runs/epanet".into(),
            observe: false,
        }
    }

    fn path(&self, p: &Path) -> PathBuf {
        if p.is_absolute() { p.to_path_buf() } else { self.root.join(p) }
    }
}

/// Outcome for one case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Run hash, steps and last code (or the expected error) all equal.
    Match,
    /// The engine ran but the result differs.
    Differs(String),
    /// The engine cannot run this case yet.
    NotRun(String),
    /// The input network is missing (`tools/setup.sh` not run).
    MissingInput(String),
    /// Unexpected failure (I/O, a dump the format rejects, ...).
    Failed(String),
}

impl Status {
    /// Short name for tables and the JSON report.
    pub fn name(&self) -> &'static str {
        match self {
            Status::Match => "match",
            Status::Differs(_) => "differs",
            Status::NotRun(_) => "not run",
            Status::MissingInput(_) => "missing input",
            Status::Failed(_) => "failed",
        }
    }

    fn detail(&self) -> &str {
        match self {
            Status::Match => "",
            Status::Differs(d) | Status::NotRun(d) | Status::MissingInput(d) | Status::Failed(d) => d,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Status::Match => f.write_str("match"),
            s => write!(f, "{}: {}", s.name(), s.detail()),
        }
    }
}

/// One case's result.
#[derive(Clone, Debug)]
pub struct CaseResult {
    /// Case name.
    pub case: String,
    /// Outcome.
    pub status: Status,
    /// Wall time in seconds.
    pub seconds: f64,
    /// Resumed runs that matched (`--resume`).
    pub resumed: usize,
}

/// The whole check.
#[derive(Clone, Debug)]
pub struct Report {
    /// Per case, in corpus order.
    pub results: Vec<CaseResult>,
    /// Baseline cases (run in this check) that no longer match.
    pub regressions: Vec<String>,
    /// Cases that match but are not in the baseline (empty after
    /// `--update-baseline`, which adds them).
    pub unlisted_matches: Vec<String>,
    /// Baseline cases that were not part of this run (other tier or `--only`).
    pub baseline_not_run: Vec<String>,
}

impl Report {
    /// Number of matching cases.
    pub fn matching(&self) -> usize {
        self.results.iter().filter(|r| r.status == Status::Match).count()
    }

    /// True when nothing regressed, every match is in the baseline, and
    /// nothing failed unexpectedly.
    pub fn passed(&self) -> bool {
        self.regressions.is_empty()
            && self.unlisted_matches.is_empty()
            && !self.results.iter().any(|r| matches!(r.status, Status::Failed(_) | Status::MissingInput(_)))
    }
}

fn read_json(p: &Path) -> Result<Value, String> {
    let b = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", p.display()))
}

/// Names in the baseline file (empty if it does not exist).
pub fn read_baseline(p: &Path) -> Result<BTreeSet<String>, String> {
    if !p.exists() {
        return Ok(BTreeSet::new());
    }
    let v = read_json(p)?;
    v["matching"]
        .as_array()
        .ok_or_else(|| format!("{}: no \"matching\" list", p.display()))?
        .iter()
        .map(|x| x.as_str().map(str::to_string).ok_or_else(|| format!("{}: names must be strings", p.display())))
        .collect()
}

fn write_baseline(p: &Path, names: &BTreeSet<String>) -> Result<(), String> {
    let v = json!({
        "comment": "Corpus cases on which the engine is bit-identical to the reference (D0). hm check fails if any of them stops matching. Updated with hm check --update-baseline; never remove a name to make a check pass.",
        "matching": names.iter().collect::<Vec<_>>(),
    });
    let mut s = serde_json::to_string_pretty(&v).unwrap();
    s.push('\n');
    fs::write(p, s).map_err(|e| format!("{}: {e}", p.display()))
}

/// A case's input bytes, its path relative to the root, its settings and
/// its command log (M11; empty if none).
type CaseInput = (Vec<u8>, String, Vec<(String, String)>, String);

fn open_case(o: &CheckOptions, c: &Value) -> Result<CaseInput, Status> {
    let inp_rel = format!("corpus/{}", c["inp"].as_str().unwrap_or(""));
    let inp = o.root.join(&inp_rel);
    let input = fs::read(&inp).map_err(|_| Status::MissingInput(format!("{inp_rel} (run tools/setup.sh)")))?;
    let mut settings = vec![];
    for s in c["set"].as_array().into_iter().flatten() {
        settings.push(engine::parse_setting(s.as_str().unwrap_or("")).map_err(Status::Failed)?);
    }
    let commands = match c["commands"].as_str() {
        Some(f) => fs::read_to_string(o.root.join("corpus").join(f))
            .map_err(|e| Status::MissingInput(format!("corpus/{f}: {e}")))?,
        None => String::new(),
    };
    Ok((input, inp_rel, settings, commands))
}

/// Give a source the case's commands, if any.
fn set_commands(src: &mut dyn DumpSource, commands: &str) -> Result<(), Status> {
    if commands.is_empty() {
        return Ok(());
    }
    src.set_commands(commands).map_err(Status::Failed)
}

/// The command codes must equal the oracle's (manifest `command_codes`).
fn check_command_codes(src: &dyn DumpSource, commands: &str, m: &Value, from: usize) -> Status {
    if commands.is_empty() {
        return Status::Match;
    }
    let got = match src.command_codes() {
        Ok(c) => c,
        Err(e) => return Status::Failed(e),
    };
    let want: Vec<i64> = m["command_codes"].as_array().into_iter().flatten().filter_map(|v| v.as_i64()).collect();
    let want = want.get(from..).unwrap_or(&[]);
    let got: Vec<i64> = got.iter().map(|&c| c as i64).collect();
    if got == want { Status::Match } else { Status::Differs(format!("command codes {got:?}, the oracle's {want:?}")) }
}

/// The recorded stream must give the manifest's hashes.
fn check_recording(rec: Result<hm_stream::recorder::EorRecorder, String>, m: &Value) -> Status {
    let rec = match rec {
        Ok(r) => r,
        Err(e) => return Status::Failed(format!("observer: {e}")),
    };
    let got = format!("{:016x}", rec.run_hash);
    let want = m["run_hash"].as_str().unwrap_or("");
    if got != want || Some(rec.steps as u64) != m["steps"].as_u64() {
        return Status::Differs(format!(
            "recorded stream: run hash {got} over {} steps, expected {want} over {}",
            rec.steps, m["steps"]
        ));
    }
    Status::Match
}

/// A state saved during the run, and why that step was chosen.
struct Pause {
    step: u32,
    why: &'static str,
    blob: Vec<u8>,
}

/// Chooses the pause points while the run goes (module docs).
struct PausePicker {
    fixed: Vec<(u32, &'static str)>,
    prev: (u64, u64),
    first_change: Option<u32>,
    setting_change: bool,
    mid_hour: bool,
    pauses: Vec<Pause>,
}

fn status_signature(src: &dyn DumpSource) -> (u64, u64) {
    (src.step_array(StepArray::LinkStatus).hash(), src.step_array(StepArray::LinkSetting).hash())
}

impl PausePicker {
    fn new(n_steps: u32, src: &dyn DumpSource, active: bool) -> Self {
        let fixed = [(n_steps / 4, "25%"), (n_steps / 2, "50%"), (n_steps * 9 / 10, "90%")]
            .into_iter()
            .filter(|&(k, _)| k >= 1 && k < n_steps)
            .collect();
        PausePicker {
            fixed,
            prev: if active { status_signature(src) } else { (0, 0) },
            first_change: None,
            setting_change: false,
            mid_hour: false,
            pauses: vec![],
        }
    }

    fn at(&mut self, step: u32, src: &dyn DumpSource) {
        let mut why = vec![];
        if let Some(&(_, w)) = self.fixed.iter().find(|&&(k, _)| k == step) {
            why.push(w);
        }
        let sig = status_signature(src);
        if step >= 2 && sig != self.prev && self.first_change.is_none() {
            self.first_change = Some(step);
            why.push("first status/setting change");
        } else if self.first_change.is_some_and(|k| k + 1 == step) {
            why.push("after the first change");
        }
        if !self.setting_change && sig.1 != self.prev.1 {
            self.setting_change = true;
            why.push("first setting change");
        }
        self.prev = sig;
        let ArrayData::I64(ints) = src.step_array(StepArray::IntScalars) else { unreachable!() };
        if !self.mid_hour && ints[0] % 3600 == 1800 {
            self.mid_hour = true;
            why.push("mid-hour");
        }
        if let Some(&why) = why.first() {
            // the chain goes in later: it is known only to the dump loop
            self.pauses.push(Pause { step, why, blob: vec![] });
        }
    }
}

fn run_case(o: &CheckOptions, c: &Value, m: Option<&Value>) -> (Status, usize) {
    let name = c["name"].as_str().unwrap_or("?");
    let Some(m) = m else {
        return (Status::Failed("not in the manifest".into()), 0);
    };
    let (input, inp_rel, settings, commands) = match open_case(o, c) {
        Ok(x) => x,
        Err(s) => return (s, 0),
    };
    let mut src = match engine::open(&input, &settings, Mode::D0) {
        Ok(s) => s,
        Err(u) => return (Status::NotRun(u.to_string()), 0),
    };
    if src.codes().fatal().is_none()
        && let Err(s) = set_commands(src.as_mut(), &commands)
    {
        return (s, 0);
    }
    let recording = if o.observe && src.codes().fatal().is_none() {
        match Recording::attach(src.as_mut(), None) {
            Ok(r) => Some(r),
            Err(e) => return (Status::Failed(e), 0),
        }
    } else {
        None
    };
    let out_dir = o.path(&o.out_dir);
    if let Err(e) = fs::create_dir_all(&out_dir) {
        return (Status::Failed(format!("{}: {e}", out_dir.display())), 0);
    }
    let out = out_dir.join(format!("{name}.eor"));
    let opts = DumpOptions {
        case: name.to_string(),
        input: inp_rel,
        input_sha256: format!("{:x}", Sha256::digest(&input)),
        settings: settings.clone(),
        mode: Mode::D0.name().into(),
        level: Level::Hashes,
        from_step: 0,
        to_step: -1,
        build: crate::build_info(),
        resume: None,
    };
    let file = match fs::File::create(&out) {
        Ok(f) => f,
        Err(e) => return (Status::Failed(format!("{}: {e}", out.display())), 0),
    };
    let n_steps = m["steps"].as_u64().unwrap_or(0) as u32;
    // A case that fails at open has no steps, so nothing to pause.
    let resume = o.resume && src.codes().fatal().is_none();
    let mut picker = PausePicker::new(if resume { n_steps } else { 0 }, src.as_ref(), resume);
    let paths = EpanetPaths {
        out: o.epanet_files.then(|| out_dir.join(format!("{name}.out"))),
        rpt: o.epanet_files.then(|| out_dir.join(format!("{name}.rpt"))),
    };
    let files = if o.epanet_files {
        match EpanetFiles::attach(paths.clone(), src.as_mut(), &input, &opts.input, Mode::D0) {
            Ok(f) => Some(f),
            Err(e) => return (Status::Failed(e), 0),
        }
    } else {
        None
    };
    // shared by the boundary hook (pauses) and the per-step callback
    let files = std::cell::RefCell::new(files);
    let mut copy_err = None;
    let r = if resume {
        write_dump_observed(
            src.as_mut(),
            &opts,
            BufWriter::new(file),
            &mut |chain, src| {
                let before = picker.pauses.len();
                picker.at(chain.step, src);
                if picker.pauses.len() > before {
                    let p = picker.pauses.last_mut().unwrap();
                    let mut extra = vec![];
                    if let Some(f) = files.borrow_mut().as_mut() {
                        // the files as they stand at the pause, for the resumed run
                        let r = f.flush().and_then(|()| copy_partial(&paths, chain.step));
                        if let Err(e) = r {
                            copy_err.get_or_insert(e);
                        }
                        extra = f.state_bytes();
                    }
                    p.blob = src.save_state(&chain_ext_with(chain, &extra)).unwrap_or_default();
                }
                Boundary::Continue
            },
            &mut |s, code| {
                if let Some(f) = files.borrow_mut().as_mut() {
                    f.solved(s, code)
                }
            },
        )
    } else {
        write_dump_observed(
            src.as_mut(),
            &opts,
            BufWriter::new(file),
            &mut |_, _| Boundary::Continue,
            &mut |s, code| {
                if let Some(f) = files.borrow_mut().as_mut() {
                    f.solved(s, code)
                }
            },
        )
    };
    if let Some(e) = copy_err {
        return (Status::Failed(e), 0);
    }
    let recorded = recording.map(|r| r.finish(src.as_mut()));
    let last_code = match &r {
        Ok(end) => end.last_code,
        Err(_) => 0,
    };
    if let Some(f) = files.into_inner()
        && let Err(e) = f.finish(src.as_mut(), last_code)
    {
        return (Status::Failed(e), 0);
    }
    match r {
        Ok(_) => {}
        Err(DumpError::Unavailable(m)) => {
            let _ = fs::remove_file(&out);
            return (Status::NotRun(m), 0);
        }
        Err(e) => return (Status::Failed(e.to_string()), 0),
    }
    let mut status = compare(&out, m);
    if status == Status::Match {
        status = check_command_codes(src.as_ref(), &commands, m, 0);
    }
    if status == Status::Match
        && let Some(r) = recorded
    {
        status = check_recording(r, m);
    }
    if status == Status::Match
        && let Some(p) = &paths.out
    {
        status = compare_file(p, &o.path(&o.epanet_ref).join(format!("{name}.out")));
    }
    if status == Status::Match
        && let Some(p) = &paths.rpt
    {
        status = compare_report(p, &o.path(&o.epanet_ref).join(format!("{name}.rpt")));
    }
    if status != Status::Match || !resume {
        return (status, 0);
    }
    let mut resumed = 0;
    for p in &picker.pauses {
        match resume_case(o, &input, &opts, p, m, &paths, &commands) {
            Status::Match => resumed += 1,
            s => {
                let d = format!("resumed at step {} ({}): {s}", p.step, p.why);
                return (Status::Differs(d), resumed);
            }
        }
    }
    (Status::Match, resumed)
}

/// The partial files of a pause at `step`: where they are copied to and
/// where the resumed run continues them.
fn partial_paths(paths: &EpanetPaths, step: u32) -> EpanetPaths {
    let at = |p: &Option<PathBuf>| {
        p.as_ref().map(|p| p.with_file_name(format!("{}.{step}", p.file_name().unwrap().to_string_lossy())))
    };
    EpanetPaths { out: at(&paths.out), rpt: at(&paths.rpt) }
}

/// Copy the files written so far (flushed) for a pause at `step`.
fn copy_partial(paths: &EpanetPaths, step: u32) -> Result<(), String> {
    let to = partial_paths(paths, step);
    for (from, to) in [(&paths.out, &to.out), (&paths.rpt, &to.rpt)] {
        if let (Some(a), Some(b)) = (from, to) {
            fs::copy(a, b).map_err(|e| format!("{}: {e}", a.display()))?;
        }
    }
    Ok(())
}

/// Restore `p` into an engine opened afresh and run it to the end; with
/// EPANET's files, continue the partial files of the pause and compare
/// them with the oracle's too.
fn resume_case(
    o: &CheckOptions,
    input: &[u8],
    opts: &DumpOptions,
    p: &Pause,
    m: &Value,
    paths: &EpanetPaths,
    commands: &str,
) -> Status {
    let mut src = match engine::open(input, &opts.settings, Mode::D0) {
        Ok(s) => s,
        Err(u) => return Status::NotRun(u.to_string()),
    };
    if let Err(s) = set_commands(src.as_mut(), commands) {
        return s;
    }
    let ext = match src.restore_state(&p.blob) {
        Ok(e) => e,
        Err(e) => return Status::Failed(format!("restore at step {}: {e}", p.step)),
    };
    let chain = match parse_chain_ext(&ext) {
        Ok(c) => c,
        Err(e) => return Status::Failed(format!("restore at step {}: {e}", p.step)),
    };
    if chain.step != p.step {
        return Status::Failed(format!("blob saved at step {} says step {}", p.step, chain.step));
    }
    // commands applied before the pause came back with the blob's log
    // (failed ones included: the codes are per script line)
    let applied_before = match src.simulation() {
        Some(sim) if !commands.is_empty() => hm_core::command::parse_log(sim.model(), commands)
            .map(|v| v.iter().filter(|r| r.step < chain.step as u64).count())
            .unwrap_or(0),
        _ => 0,
    };
    let recording = if o.observe {
        match Recording::attach(src.as_mut(), Some(chain)) {
            Ok(r) => Some(r),
            Err(e) => return Status::Failed(e),
        }
    } else {
        None
    };
    let parts = partial_paths(paths, p.step);
    let files = if o.epanet_files {
        match EpanetFiles::resume(parts.clone(), src.as_mut(), ext_extra(&ext), Mode::D0) {
            Ok(f) => Some(f),
            Err(e) => return Status::Failed(e),
        }
    } else {
        None
    };
    let files = std::cell::RefCell::new(files);
    let dir = o.path(&o.out_dir).with_file_name("hm-resume");
    if let Err(e) = fs::create_dir_all(&dir) {
        return Status::Failed(format!("{}: {e}", dir.display()));
    }
    let out = dir.join(format!("{}.eor", opts.case));
    let file = match fs::File::create(&out) {
        Ok(f) => f,
        Err(e) => return Status::Failed(format!("{}: {e}", out.display())),
    };
    let o2 = DumpOptions { resume: Some(chain), ..opts.clone() };
    let r =
        write_dump_observed(src.as_mut(), &o2, BufWriter::new(file), &mut |_, _| Boundary::Continue, &mut |s, c| {
            if let Some(f) = files.borrow_mut().as_mut() {
                f.solved(s, c)
            }
        });
    let end = match r {
        Ok(end) => end,
        Err(e) => return Status::Failed(e.to_string()),
    };
    let recorded = recording.map(|r| r.finish(src.as_mut()));
    if let Some(f) = files.into_inner()
        && let Err(e) = f.finish(src.as_mut(), end.last_code)
    {
        return Status::Failed(e);
    }
    let mut status = compare(&out, m);
    if status == Status::Match {
        status = check_command_codes(src.as_ref(), commands, m, applied_before);
    }
    if status == Status::Match
        && let Some(r) = recorded
    {
        status = check_recording(r, m);
    }
    let name = &opts.case;
    if status == Status::Match
        && let Some(p) = &parts.out
    {
        status = compare_file(p, &o.path(&o.epanet_ref).join(format!("{name}.out")));
    }
    if status == Status::Match
        && let Some(p) = &parts.rpt
    {
        status = compare_report(p, &o.path(&o.epanet_ref).join(format!("{name}.rpt")));
    }
    if status == Status::Match {
        for p in [&parts.out, &parts.rpt].into_iter().flatten() {
            let _ = fs::remove_file(p);
        }
    }
    status
}

/// Compare one of EPANET's files written by hm with the oracle's: equal
/// bytes, or neither file exists (EPANET writes no `.out` for a failed run).
pub fn compare_file(got: &Path, want: &Path) -> Status {
    match (fs::read(got).ok(), fs::read(want).ok()) {
        (None, None) => Status::Match,
        (Some(_), None) => {
            Status::Differs(format!("{} written, but the oracle wrote no {}", got.display(), want.display()))
        }
        (None, Some(_)) => Status::Differs(format!("no {}; the oracle wrote {}", got.display(), want.display())),
        (Some(a), Some(b)) if a == b => Status::Match,
        (Some(a), Some(b)) => {
            let at = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
            Status::Differs(format!(
                "{} differs from {} at byte {at} ({} vs {} bytes)",
                got.display(),
                want.display(),
                a.len(),
                b.len()
            ))
        }
    }
}

/// True for the report lines that carry the run's date and time: the
/// first page header and "Analysis begun" / "Analysis ended".
fn date_line(l: &[u8]) -> bool {
    l.starts_with(b"  Page 1  ") || l.starts_with(b"  Analysis begun ") || l.starts_with(b"  Analysis ended ")
}

/// Compare a report written by hm with the oracle's, line by line, apart
/// from the lines with the date and time.
pub fn compare_report(got: &Path, want: &Path) -> Status {
    let (a, b) = match (fs::read(got), fs::read(want)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) => return Status::Failed(format!("{}: {e}", got.display())),
        (_, Err(e)) => return Status::Failed(format!("{}: {e}", want.display())),
    };
    let la: Vec<&[u8]> = a.split(|&c| c == b'\n').collect();
    let lb: Vec<&[u8]> = b.split(|&c| c == b'\n').collect();
    for (k, (x, y)) in la.iter().zip(&lb).enumerate() {
        if x != y && !(date_line(x) && date_line(y)) {
            return Status::Differs(format!(
                "{} line {} differs from {}: {:?} vs {:?}",
                got.display(),
                k + 1,
                want.display(),
                String::from_utf8_lossy(x),
                String::from_utf8_lossy(y)
            ));
        }
    }
    if la.len() != lb.len() {
        return Status::Differs(format!(
            "{} has {} lines, {} has {}",
            got.display(),
            la.len(),
            want.display(),
            lb.len()
        ));
    }
    Status::Match
}

/// Compare a dump with its manifest entry.
pub fn compare(dump: &Path, m: &Value) -> Status {
    let (h, end) = match read_summary(dump) {
        Ok(x) => x,
        Err(e) => return Status::Failed(format!("{}: {e}", dump.display())),
    };
    let mut diffs = vec![];
    if m["expected_error"].as_bool() == Some(true) {
        let want = m["error"].as_i64().unwrap_or(-1);
        // Same rule as tools/run_cases.py: an input error, else a set-up error,
        // else a run-time error (EN_runH code above 100, e.g. 110).
        let got = if h.open_error > 100 {
            h.open_error
        } else if h.openh_error != 0 {
            h.openh_error
        } else if end.last_code > 100 {
            end.last_code
        } else {
            0
        };
        if got as i64 != want {
            diffs.push(format!("error {got}, expected {want}"));
        }
    }
    let want_hash = m["run_hash"].as_str().unwrap_or("");
    let got_hash = format!("{:016x}", end.run_hash);
    if got_hash != want_hash {
        diffs.push(format!("run hash {got_hash}, expected {want_hash}"));
    }
    if Some(end.n_steps as u64) != m["steps"].as_u64() {
        diffs.push(format!("{} steps, expected {}", end.n_steps, m["steps"]));
    }
    if Some(end.last_code as i64) != m["last_warning"].as_i64() {
        diffs.push(format!("last code {}, expected {}", end.last_code, m["last_warning"]));
    }
    if diffs.is_empty() {
        Status::Match
    } else {
        Status::Differs(format!(
            "{} (find the first step: oracle-diff diff <ref.eor> {})",
            diffs.join("; "),
            dump.display()
        ))
    }
}

/// Run the check.
pub fn run(o: &CheckOptions) -> Result<Report, String> {
    let cases = read_json(&o.path(&o.cases))?;
    let manifest = read_json(&o.path(&o.manifest))?;
    let baseline_path = o.path(&o.baseline);
    let baseline = read_baseline(&baseline_path)?;
    let all = cases["cases"].as_array().ok_or("cases.json: no cases")?;
    for n in &o.only {
        if !all.iter().any(|c| c["name"] == n.as_str()) {
            return Err(format!("unknown case {n}"));
        }
    }
    let selected: Vec<&Value> = all
        .iter()
        .filter(|c| o.full_tier || c["tier"] == "quick")
        .filter(|c| o.only.is_empty() || o.only.iter().any(|n| c["name"] == n.as_str()))
        .collect();
    let man_cases = manifest["cases"].as_array().ok_or("manifest: no cases")?;

    let mut results = vec![];
    for c in &selected {
        let name = c["name"].as_str().unwrap_or("?").to_string();
        let m = man_cases.iter().find(|m| m["case"] == name.as_str());
        let t0 = Instant::now();
        let status = run_case(o, c, m);
        let (status, resumed) = status;
        results.push(CaseResult { case: name, status, seconds: t0.elapsed().as_secs_f64(), resumed });
    }

    let (report, new_baseline) = judge(results, &baseline, o.update_baseline);
    if new_baseline != baseline {
        write_baseline(&baseline_path, &new_baseline)?;
    }
    Ok(report)
}

/// Compare results with the baseline. With `update`, matching cases are
/// added to the baseline (never removed) and so are not reported as
/// unlisted. Returns the report and the baseline to keep.
pub fn judge(results: Vec<CaseResult>, baseline: &BTreeSet<String>, update: bool) -> (Report, BTreeSet<String>) {
    let mut new_baseline = baseline.clone();
    if update {
        new_baseline.extend(results.iter().filter(|r| r.status == Status::Match).map(|r| r.case.clone()));
    }
    let ran: BTreeSet<&str> = results.iter().map(|r| r.case.as_str()).collect();
    let regressions = results
        .iter()
        .filter(|r| new_baseline.contains(&r.case) && r.status != Status::Match)
        .map(|r| r.case.clone())
        .collect();
    let unlisted_matches = results
        .iter()
        .filter(|r| r.status == Status::Match && !new_baseline.contains(&r.case))
        .map(|r| r.case.clone())
        .collect();
    let baseline_not_run = new_baseline.iter().filter(|b| !ran.contains(b.as_str())).cloned().collect();
    (Report { results, regressions, unlisted_matches, baseline_not_run }, new_baseline)
}

/// The report as JSON (written to `results/check-hm.json` by the CLI).
pub fn report_json(r: &Report, full_tier: bool) -> Value {
    json!({
        "tier": if full_tier { "full" } else { "quick" },
        "reference_platform": crate::platform::is_reference_platform(),
        "matching": r.matching(),
        "cases": r.results.iter().map(|c| json!({
            "case": c.case,
            "status": c.status.name(),
            "detail": c.status.detail(),
            "seconds": (c.seconds * 1000.0).round() / 1000.0,
            "resumed": c.resumed,
        })).collect::<Vec<_>>(),
        "regressions": r.regressions,
        "unlisted_matches": r.unlisted_matches,
        "baseline_not_run": r.baseline_not_run,
        "passed": r.passed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(cases: &[(&str, Status)]) -> Vec<CaseResult> {
        cases
            .iter()
            .map(|(c, s)| CaseResult { case: c.to_string(), status: s.clone(), seconds: 0.0, resumed: 0 })
            .collect()
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn nothing_runs_yet_passes() {
        let (r, b) = judge(res(&[("net1", Status::NotRun("M2".into()))]), &set(&[]), false);
        assert!(r.passed());
        assert!(b.is_empty());
    }

    #[test]
    fn regression_fails() {
        let (r, _) = judge(res(&[("net1", Status::Differs("x".into()))]), &set(&["net1"]), false);
        assert_eq!(r.regressions, ["net1"]);
        assert!(!r.passed());
        // --update-baseline never removes a name, so it cannot hide a regression.
        let (r, b) = judge(res(&[("net1", Status::Differs("x".into()))]), &set(&["net1"]), true);
        assert!(!r.passed());
        assert!(b.contains("net1"));
    }

    #[test]
    fn unlisted_match_fails_until_baseline_updated() {
        let results = res(&[("net1", Status::Match), ("net2", Status::Match), ("net3", Status::NotRun("".into()))]);
        let (r, b) = judge(results.clone(), &set(&["net1"]), false);
        assert_eq!(r.unlisted_matches, ["net2"]);
        assert!(!r.passed());
        assert_eq!(b, set(&["net1"]));

        let (r, b) = judge(results, &set(&["net1"]), true);
        assert!(r.unlisted_matches.is_empty());
        assert!(r.passed());
        assert_eq!(b, set(&["net1", "net2"]));
    }

    #[test]
    fn baseline_cases_outside_the_run_are_noted() {
        let (r, _) = judge(res(&[("net1", Status::Match)]), &set(&["net1", "ky12_24h"]), false);
        assert_eq!(r.baseline_not_run, ["ky12_24h"]);
        assert!(r.passed());
    }
}
