//! M4 step 3: the step-0 record of every case equals the oracle's: the
//! `EN_runH` code (warnings 1, 2, 4, 5, 6) and the hash of every step array
//! (heads, demands, flows, settings, statuses, old statuses, tank volumes,
//! scalars, energy, flow balance). `tstep` and the `EN_nextH` code are left
//! out: multi-step cases need `timestep()` (M5) to produce them. Single-step
//! cases are checked whole by `hm check` against the manifest.
//!
//! Needs `tools/setup.sh` (oracle built, corpus fetched).

use hm_cli::engine;
use hm_core::Mode;
use hm_oracle_format::{Dump, StepArray, step_registry};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Expected-error cases that fail before the solver runs (input or set-up
/// error in the manifest) have no iterations to compare. A run-time error
/// (e.g. 110 from an ill-conditioned matrix) is still compared up to the failure.
fn fails_before_solve(name: &str) -> bool {
    let m: Value = serde_json::from_slice(&std::fs::read(root().join("results/manifest.json")).unwrap()).unwrap();
    let e = m["cases"].as_array().unwrap().iter().find(|e| e["case"] == name).expect("case in manifest");
    e["open_error"].as_i64().unwrap_or(0) > 100 || e["openh_error"].as_i64().unwrap_or(0) != 0
}

fn check_case(c: &Value) -> Result<Option<i32>, String> {
    let r = root();
    let name = c["name"].as_str().unwrap();
    if c["expect_error"] == true && fails_before_solve(name) {
        return Ok(None);
    }
    let inp = format!("corpus/{}", c["inp"].as_str().unwrap());
    let sets: Vec<String> = c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.step0.eor"));
    let mut cmd = Command::new(r.join("oracle/build/epanet-oracle"));
    cmd.current_dir(&r).args(["--inp", &inp, "--out"]).arg(&out).args(["--case", name]);
    for s in &sets {
        cmd.args(["--set", s]);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name}: oracle failed (run tools/setup.sh?)");
    let d = Dump::read(&out).map_err(|e| format!("{name}: {e}"))?;
    let s0 = &d.steps[0];

    let settings: Vec<(String, String)> = sets.iter().map(|s| engine::parse_setting(s).unwrap()).collect();
    let input = std::fs::read(r.join(&inp)).unwrap();
    let mut src = engine::open(&input, &settings, Mode::D0).map_err(|e| format!("{name}: {e}"))?;
    let (t, code) = src.run_h(None);
    if (t, code) != (s0.info.t, s0.info.run_code) {
        return Err(format!("{name}: t/code {t}/{code} (hm) vs {}/{} (oracle)", s0.info.t, s0.info.run_code));
    }
    let reg = step_registry(&src.counts());
    for (k, a) in StepArray::ALL.iter().enumerate() {
        if src.step_array(*a).hash() != s0.hashes[k] {
            return Err(format!("{name}: step 0 array {} differs", reg[k].name));
        }
    }
    Ok(Some(code))
}

#[test]
fn step0_records_equal_the_oracle_on_every_case() {
    let cases: Value = serde_json::from_slice(&std::fs::read(root().join("corpus/cases.json")).unwrap()).unwrap();
    let cases = cases["cases"].as_array().unwrap();
    let mut failures = vec![];
    let mut codes = std::collections::BTreeMap::new();
    for c in cases {
        match check_case(c) {
            Ok(Some(code)) => *codes.entry(code).or_insert(0) += 1,
            Ok(None) => {}
            Err(e) => failures.push(e),
        }
    }
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
    eprintln!("step-0 records identical; run codes (code: cases): {codes:?}");
}
