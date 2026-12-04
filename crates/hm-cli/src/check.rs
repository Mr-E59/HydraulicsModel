//! `hm check`: run the corpus with the engine and compare with the manifest.
//!
//! Every case in `corpus/cases.json` (of the chosen tier) is run with the
//! engine into `results/runs/hm/<case>.eor`, and its run hash, step count
//! and last code are compared with `results/manifest.json`. Expected-error
//! cases must fail with the manifest's code.
//!
//! The gate for merging into `dev` is **no regressions**: every case listed
//! in `results/d0-baseline.json` must still match. Cases that do not match
//! yet are reported, not failed; until the engine runs (M4) every case is
//! "not run".

use crate::dump::{DumpOptions, write_dump};
use crate::engine;
use hm_core::Mode;
use hm_oracle_format::{Level, read_summary};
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
}

/// The whole check.
#[derive(Clone, Debug)]
pub struct Report {
    /// Per case, in corpus order.
    pub results: Vec<CaseResult>,
    /// Baseline cases (run in this check) that no longer match.
    pub regressions: Vec<String>,
    /// Baseline cases that were not part of this run (other tier or `--only`).
    pub baseline_not_run: Vec<String>,
}

impl Report {
    /// Number of matching cases.
    pub fn matching(&self) -> usize {
        self.results.iter().filter(|r| r.status == Status::Match).count()
    }

    /// True when nothing regressed and nothing failed unexpectedly.
    pub fn passed(&self) -> bool {
        self.regressions.is_empty()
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

fn run_case(o: &CheckOptions, c: &Value, m: Option<&Value>) -> Status {
    let name = c["name"].as_str().unwrap_or("?");
    let Some(m) = m else {
        return Status::Failed("not in the manifest".into());
    };
    let inp_rel = format!("corpus/{}", c["inp"].as_str().unwrap_or(""));
    let inp = o.root.join(&inp_rel);
    let input = match fs::read(&inp) {
        Ok(b) => b,
        Err(_) => return Status::MissingInput(format!("{inp_rel} (run tools/setup.sh)")),
    };
    let mut settings = vec![];
    for s in c["set"].as_array().into_iter().flatten() {
        match engine::parse_setting(s.as_str().unwrap_or("")) {
            Ok(kv) => settings.push(kv),
            Err(e) => return Status::Failed(e),
        }
    }
    let mut src = match engine::open(&input, &settings, Mode::D0) {
        Ok(s) => s,
        Err(u) => return Status::NotRun(u.to_string()),
    };
    let out_dir = o.path(&o.out_dir);
    if let Err(e) = fs::create_dir_all(&out_dir) {
        return Status::Failed(format!("{}: {e}", out_dir.display()));
    }
    let out = out_dir.join(format!("{name}.eor"));
    let opts = DumpOptions {
        case: name.to_string(),
        input: inp_rel,
        input_sha256: format!("{:x}", Sha256::digest(&input)),
        settings,
        mode: Mode::D0.name().into(),
        level: Level::Hashes,
        from_step: 0,
        to_step: -1,
    };
    let file = match fs::File::create(&out) {
        Ok(f) => f,
        Err(e) => return Status::Failed(format!("{}: {e}", out.display())),
    };
    if let Err(e) = write_dump(src.as_mut(), &opts, BufWriter::new(file)) {
        return Status::Failed(e.to_string());
    }
    compare(&out, m)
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
        let got = if h.open_error > 100 { h.open_error } else { h.openh_error };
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
        results.push(CaseResult { case: name, status, seconds: t0.elapsed().as_secs_f64() });
    }

    let ran: BTreeSet<&str> = results.iter().map(|r| r.case.as_str()).collect();
    let regressions = results
        .iter()
        .filter(|r| baseline.contains(&r.case) && r.status != Status::Match)
        .map(|r| r.case.clone())
        .collect();
    let baseline_not_run = baseline.iter().filter(|b| !ran.contains(b.as_str())).cloned().collect();
    let report = Report { results, regressions, baseline_not_run };

    if o.update_baseline {
        let mut b = baseline;
        b.extend(report.results.iter().filter(|r| r.status == Status::Match).map(|r| r.case.clone()));
        write_baseline(&baseline_path, &b)?;
    }
    Ok(report)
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
        })).collect::<Vec<_>>(),
        "regressions": r.regressions,
        "baseline_not_run": r.baseline_not_run,
        "passed": r.passed(),
    })
}
