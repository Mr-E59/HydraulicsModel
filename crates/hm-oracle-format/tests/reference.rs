//! hm-oracle-format against real dumps from the pinned C oracle.
//!
//! Needs `tools/setup.sh` to have run (EPANET built, corpus fetched). For
//! every quick-tier case and every expected-error case it runs the oracle
//! and checks that:
//! - the dump file is byte-identical to the reference (`eor_sha256` in
//!   `results/manifest.json`), so the run itself reproduced;
//! - parsing and `verify` find the hash chain intact;
//! - the run hash, step count and last code equal the manifest;
//! - writing the parsed dump again gives the same bytes. With `--level full`
//!   the writer recomputes every array hash from the raw arrays, which is
//!   exactly what `hm dump` does.

use hm_oracle_format::{Dump, Level, quality_registry, read_summary, reencode};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn need(p: &Path) {
    assert!(p.exists(), "{} is missing: run tools/setup.sh first", p.display());
}

struct Case {
    name: String,
    inp: String,
    set: Vec<String>,
    /// The case's command log (M11), applied with `--commands`.
    commands: Option<String>,
    manifest: Value,
}

fn cases(filter: impl Fn(&Value) -> bool) -> Vec<Case> {
    let r = root();
    let cases: Value = serde_json::from_slice(&std::fs::read(r.join("corpus/cases.json")).unwrap()).unwrap();
    let man: Value = serde_json::from_slice(&std::fs::read(r.join("results/manifest.json")).unwrap()).unwrap();
    cases["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| filter(c))
        .map(|c| {
            let name = c["name"].as_str().unwrap().to_string();
            let m = man["cases"].as_array().unwrap().iter().find(|m| m["case"] == c["name"]).cloned();
            Case {
                inp: format!("corpus/{}", c["inp"].as_str().unwrap()),
                set: c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect(),
                commands: c["commands"].as_str().map(|f| format!("corpus/{f}")),
                manifest: m.unwrap_or_else(|| panic!("{name} is not in results/manifest.json")),
                name,
            }
        })
        .collect()
}

fn run_oracle(c: &Case, level: Level, to_step: i32) -> (PathBuf, Vec<u8>) {
    let r = root();
    let bin =
        r.join(if level == Level::Iter { "oracle/build/epanet-oracle-iter" } else { "oracle/build/epanet-oracle" });
    need(&bin);
    need(&r.join(&c.inp));
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{}-{}.eor", c.name, level.name()));
    let mut cmd = Command::new(&bin);
    cmd.current_dir(&r).args(["--inp", &c.inp, "--out"]).arg(&out).args([
        "--case",
        &c.name,
        "--input-sha256",
        c.manifest["input_sha256"].as_str().unwrap(),
    ]);
    for s in &c.set {
        cmd.args(["--set", s]);
    }
    if let Some(f) = &c.commands {
        cmd.args(["--commands", f]);
    }
    if level != Level::Hashes {
        cmd.args(["--level", level.name(), "--to-step", &to_step.to_string()]);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{}: oracle failed: {}", c.name, String::from_utf8_lossy(&o.stderr));
    let bytes = std::fs::read(&out).unwrap();
    (out, bytes)
}

fn check(c: &Case, path: &Path, bytes: &[u8]) -> Dump {
    let d = Dump::parse(bytes).unwrap_or_else(|e| panic!("{}: {e}", c.name));
    let bad = d.verify();
    assert!(bad.is_empty(), "{}: {bad:?}", c.name);
    let m = &c.manifest;
    assert_eq!(format!("{:016x}", d.end.run_hash), m["run_hash"].as_str().unwrap(), "{}: run hash", c.name);
    assert_eq!(d.end.n_steps as u64, m["steps"].as_u64().unwrap(), "{}: steps", c.name);
    assert_eq!(d.end.last_code as i64, m["last_warning"].as_i64().unwrap(), "{}: last code", c.name);
    assert_eq!(d.header.counts.nodes as u64, m["nodes"].as_u64().unwrap());
    assert_eq!(d.header.counts.links as u64, m["links"].as_u64().unwrap());
    let err = m["error"].as_i64().unwrap();
    if m["expected_error"].as_bool().unwrap() {
        // An input or set-up error is an X record; a run-time error (EN_runH
        // above 100, e.g. 110) ends the run with that code instead.
        let got = d.error.map(i64::from).or_else(|| (d.end.last_code > 100).then_some(d.end.last_code as i64));
        assert_eq!(got, Some(err), "{}: error", c.name);
    } else {
        assert_eq!(d.error, None);
    }
    let (h, end) = read_summary(path).unwrap();
    assert_eq!((h, end), (d.header.clone(), d.end));
    assert!(reencode(&d).unwrap() == bytes, "{}: re-encoding changed the bytes", c.name);
    d
}

#[test]
fn hash_level_dumps_reproduce_and_reencode() {
    let cs = cases(|c| c["tier"] == "quick" || c["expect_error"] == true);
    assert!(cs.len() >= 10);
    for c in &cs {
        let (path, bytes) = run_oracle(c, Level::Hashes, -1);
        let sha = format!("{:x}", Sha256::digest(&bytes));
        assert_eq!(sha, c.manifest["eor_sha256"].as_str().unwrap(), "{}: dump differs from the reference", c.name);
        check(c, &path, &bytes);
    }
}

#[test]
fn full_level_dumps_reencode_from_raw_arrays() {
    let small = ["net1", "net2", "net3", "coverage"];
    for c in cases(|c| small.contains(&c["name"].as_str().unwrap())) {
        let (path, bytes) = run_oracle(&c, Level::Full, -1);
        let d = check(&c, &path, &bytes);
        assert!(d.steps.iter().all(|s| s.full.is_some()), "{}: expected F records", c.name);
    }
}

#[test]
fn iter_level_dumps_reencode() {
    for c in cases(|c| c["name"] == "net1" || c["name"] == "coverage") {
        let (path, bytes) = run_oracle(&c, Level::Iter, 1);
        let d = check(&c, &path, &bytes);
        assert!(!d.iters.is_empty(), "{}: expected iteration records", c.name);
        assert!(d.iters.iter().all(|i| i.step <= 1));
    }
}

/// Every quick-tier quality case, in both modes (phase 2a): the dump equals
/// `results/manifest-quality.json`, its hash chains are intact, and writing
/// it again gives the same bytes; with full arrays too.
#[test]
fn quality_dumps_reproduce_and_reencode() {
    let r = root();
    let read = |p: &str| -> Value { serde_json::from_slice(&std::fs::read(r.join(p)).unwrap()).unwrap() };
    let (cases, man) = (read("corpus/quality_cases.json"), read("results/manifest-quality.json"));
    let mut runs = 0;
    for c in cases["cases"].as_array().unwrap().iter().filter(|c| c["tier"] == "quick") {
        let name = c["name"].as_str().unwrap();
        for mode in ["live", "saved"] {
            let m = man["cases"].as_array().unwrap().iter().find(|m| m["case"] == c["name"] && m["mode"] == mode);
            let m = m.unwrap_or_else(|| panic!("{name} {mode} is not in results/manifest-quality.json"));
            for level in ["hashes", "full"] {
                let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{mode}-{level}.eor"));
                let mut cmd = Command::new(r.join("oracle/build/epanet-oracle"));
                let inp = format!("corpus/{}", c["inp"].as_str().unwrap());
                cmd.current_dir(&r).args(["--inp", &inp, "--case", name, "--quality", mode, "--out"]).arg(&out);
                cmd.args(["--input-sha256", m["input_sha256"].as_str().unwrap()]);
                for s in c["set"].as_array().unwrap() {
                    cmd.args(["--set", s.as_str().unwrap()]);
                }
                if let Some(t) = c["type"].as_str() {
                    cmd.args(["--quality-type", t]);
                }
                if level == "full" {
                    cmd.args(["--level", "full", "--to-step", "60"]);
                }
                let o = cmd.output().unwrap();
                assert!(o.status.success(), "{name}: oracle failed: {}", String::from_utf8_lossy(&o.stderr));
                let bytes = std::fs::read(&out).unwrap();
                if level == "hashes" {
                    let sha = format!("{:x}", Sha256::digest(&bytes));
                    assert_eq!(
                        sha,
                        m["eor_sha256"].as_str().unwrap(),
                        "{name} {mode}: dump differs from the reference"
                    );
                }
                let d = Dump::parse(&bytes).unwrap_or_else(|e| panic!("{name} {mode}: {e}"));
                let bad = d.verify();
                assert!(bad.is_empty(), "{name} {mode}: {bad:?}");
                let q = d.header.quality.as_ref().unwrap();
                assert_eq!((q.mode.as_str(), &q.arrays), (mode, &quality_registry(&d.header.counts)), "{name}");
                let end = d.quality_end.unwrap();
                assert_eq!(format!("{:016x}", end.run_hash), m["quality_hash"].as_str().unwrap(), "{name} {mode}");
                assert_eq!(format!("{:016x}", d.end.run_hash), m["run_hash"].as_str().unwrap(), "{name} {mode}");
                assert_eq!(d.quality.iter().filter(|q| q.full.is_some()).count() > 0, level == "full", "{name}");
                assert!(reencode(&d).unwrap() == bytes, "{name} {mode} {level}: re-encoding changed the bytes");
                let _ = std::fs::remove_file(&out);
                runs += 1;
            }
        }
    }
    assert!(runs >= 4 * 40, "{runs}");
}
