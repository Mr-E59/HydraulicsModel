//! The `hm dump` path end to end, before the engine exists.
//!
//! A `ReplaySource` plays back a full-level dump from the C oracle through
//! the `DumpSource` interface the engine will implement. `write_dump` must
//! then reproduce the oracle's records exactly (same registry, step info,
//! hashes, data, end record) and `check::compare` must report a match with
//! `results/manifest.json`. Expected-error cases go through `FailedOpen`.
//!
//! Needs `tools/setup.sh` to have run.

use hm_cli::check::{Status, compare};
use hm_cli::dump::{DumpOptions, DumpSource, IterSink, OpenCodes, write_dump};
use hm_cli::engine::FailedOpen;
use hm_oracle_format::{ArrayData, Counts, Dump, Level, StepArray};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn manifest_entry(case: &str) -> Value {
    let man: Value = serde_json::from_slice(&std::fs::read(root().join("results/manifest.json")).unwrap()).unwrap();
    man["cases"].as_array().unwrap().iter().find(|m| m["case"] == case).unwrap().clone()
}

fn oracle_full(case: &str, inp: &str, set: &[&str]) -> Dump {
    let r = root();
    let bin = r.join("oracle/build/epanet-oracle");
    assert!(bin.exists(), "{} is missing: run tools/setup.sh first", bin.display());
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("replay-{case}.eor"));
    let mut cmd = Command::new(bin);
    cmd.current_dir(&r).args(["--inp", inp, "--out"]).arg(&out).args(["--case", case, "--level", "full"]);
    for s in set {
        cmd.args(["--set", s]);
    }
    assert!(cmd.status().unwrap().success());
    Dump::read(&out).unwrap()
}

struct ReplaySource {
    d: Dump,
    next: usize,
}

impl DumpSource for ReplaySource {
    fn counts(&self) -> Counts {
        self.d.header.counts
    }
    fn node_ids(&self) -> &[String] {
        &self.d.header.node_ids
    }
    fn link_ids(&self) -> &[String] {
        &self.d.header.link_ids
    }
    fn codes(&self) -> OpenCodes {
        let h = &self.d.header;
        OpenCodes { open_error: h.open_error, setting_error: h.setting_error, openh_error: h.openh_error }
    }
    fn run_h(&mut self, _: Option<&mut dyn IterSink>) -> (i64, i32) {
        let s = &self.d.steps[self.next].info;
        (s.t, s.run_code)
    }
    fn step_array(&self, a: StepArray) -> ArrayData<'_> {
        let k = StepArray::ALL.iter().position(|x| *x == a).unwrap();
        ArrayData::Raw(&self.d.steps[self.next].full.as_ref().unwrap()[k])
    }
    fn next_h(&mut self) -> Result<(i64, i32), String> {
        let s = self.d.steps[self.next].info;
        self.next += 1;
        Ok((s.tstep, s.next_code))
    }
}

fn replay(case: &str, inp: &str, set: &[&str], level: Level) {
    let reference = oracle_full(case, inp, set);
    let mut src = ReplaySource { d: reference.clone(), next: 0 };
    let o = DumpOptions {
        case: case.into(),
        input: inp.into(),
        settings: set
            .iter()
            .map(|s| {
                let (k, v) = s.split_once('=').unwrap();
                (k.to_string(), v.to_string())
            })
            .collect(),
        mode: "D0".into(),
        level,
        to_step: -1,
        ..Default::default()
    };
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("hm-{case}-{}.eor", level.name()));
    let end = write_dump(&mut src, &o, std::fs::File::create(&path).unwrap()).unwrap();
    assert_eq!(src.next, reference.steps.len(), "{case}: the loop must stop where the oracle's did");

    let ours = Dump::read(&path).unwrap();
    assert!(ours.verify().is_empty());
    assert_eq!(end, reference.end, "{case}: end record");
    let (h, r) = (&ours.header, &reference.header);
    assert_eq!((h.variant.as_str(), h.mode.as_deref()), ("hm", Some("D0")));
    assert_eq!(
        (&h.step_arrays, &h.counts, &h.node_ids, &h.link_ids),
        (&r.step_arrays, &r.counts, &r.node_ids, &r.link_ids)
    );
    assert_eq!(h.settings, r.settings, "{case}: settings as the oracle writes them");
    for (a, b) in ours.steps.iter().zip(&reference.steps) {
        assert_eq!((a.info, &a.hashes, a.step_hash), (b.info, &b.hashes, b.step_hash), "{case}");
        if level == Level::Full {
            assert_eq!(a.full, b.full);
        } else {
            assert!(a.full.is_none());
        }
    }
    assert_eq!(compare(&path, &manifest_entry(case)), Status::Match, "{case}");
}

#[test]
fn replayed_dumps_match_the_manifest() {
    replay("net1", "corpus/networks/Net1.inp", &[], Level::Hashes);
    replay("net3", "corpus/networks/Net3.inp", &[], Level::Full);
    // warnings in the step codes (last code 5)
    replay("coverage", "corpus/networks/coverage_all_sections.inp", &[], Level::Hashes);
}

#[test]
fn replayed_one_second_case_matches_the_manifest() {
    replay("net1_1s", "corpus/networks/Net1.inp", &["HYDSTEP=1", "RULESTEP=1"], Level::Hashes);
}

#[test]
fn expected_error_cases_match_the_manifest() {
    for case in ["exnet_raw", "exnet_fixed"] {
        let m = manifest_entry(case);
        let code = m["error"].as_i64().unwrap() as i32;
        // EXNET_raw fails at input (open_error), EXNET_fixed at hydraulics set-up.
        let codes = if m["open_error"].as_i64().unwrap() > 100 {
            OpenCodes { open_error: code, ..Default::default() }
        } else {
            OpenCodes { open_error: m["open_error"].as_i64().unwrap() as i32, openh_error: code, ..Default::default() }
        };
        let mut src = FailedOpen { codes, counts: Counts::default(), node_ids: vec![], link_ids: vec![] };
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("hm-{case}.eor"));
        let o = DumpOptions { case: case.into(), mode: "D0".into(), to_step: -1, ..Default::default() };
        write_dump(&mut src, &o, std::fs::File::create(&path).unwrap()).unwrap();
        assert_eq!(compare(&path, &m), Status::Match, "{case}");
    }
}

#[test]
fn compare_reports_differences() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("hm-wrong.eor");
    let mut src = FailedOpen {
        codes: OpenCodes { open_error: 200, ..Default::default() },
        counts: Counts::default(),
        node_ids: vec![],
        link_ids: vec![],
    };
    write_dump(&mut src, &DumpOptions { to_step: -1, ..Default::default() }, std::fs::File::create(&path).unwrap())
        .unwrap();
    assert!(matches!(compare(&path, &manifest_entry("net1")), Status::Differs(_)));
}
