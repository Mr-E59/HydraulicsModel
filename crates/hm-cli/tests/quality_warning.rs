//! An input that asks for a water-quality analysis gets one warning on
//! stderr from every command that runs it (hm runs hydraulics only);
//! stdout and the results stay as they were.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn hm(args: &[&str]) -> Output {
    let o = Command::new(env!("CARGO_BIN_EXE_hm")).args(args).current_dir(root()).output().unwrap();
    assert!(o.status.success(), "hm {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    o
}

/// The stderr lines about quality. (Away from the reference platform, `hm
/// dump` also warns about that.)
fn quality_lines(o: &Output) -> Vec<String> {
    assert!(!String::from_utf8_lossy(&o.stdout).contains("quality"), "stdout holds results only");
    let e = String::from_utf8_lossy(&o.stderr);
    e.lines().filter(|l| l.contains("quality")).map(str::to_string).collect()
}

#[test]
fn every_command_that_runs_warns_once() {
    let dir = std::env::temp_dir().join(format!("hm-qw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = |n: &str| dir.join(n).to_str().unwrap().to_string();
    let (eor, hms, cmd) = (f("a.eor"), f("a.hms"), f("a.cmd"));
    std::fs::write(&cmd, "").unwrap();
    // Net1 asks for chlorine; coverage_dw_si has `Quality None`
    for (inp, want) in [("corpus/networks/Net1.inp", 1), ("corpus/networks/coverage_dw_si.inp", 0)] {
        for args in [
            vec!["dump", "--inp", inp, "--out", &eor],
            vec!["run", "--inp", inp, "--pause-at", "7200", "--save", &hms],
            vec!["resume", "--inp", inp, "--state", &hms, "--out", &eor],
            vec!["replay", "--inp", inp, "--commands", &cmd],
            vec!["summary", "--inp", inp],
            vec!["bench", "--inp", inp],
        ] {
            let o = hm(&args);
            let w = quality_lines(&o);
            assert_eq!(w.len(), want, "hm {args:?}: {w:?}");
            for l in &w {
                assert!(l.starts_with("warning: ") && l.contains("(chemical)") && l.contains("not results"), "{l}");
            }
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
