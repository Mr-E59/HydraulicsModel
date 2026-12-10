//! M10: EPANET's `.out` and `.rpt` from `hm`, through the command line,
//! across a pause in one process and a resume in another. The corpus-wide
//! gate is `hm check --epanet-files --resume` (tools/check.sh); this test
//! checks the `hm run` / `hm resume` path against the oracle's own files.
//!
//! Needs `tools/setup.sh` (oracle built, corpus fetched).

use hm_cli::check::{Status, compare_file, compare_report};
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn run(cmd: &mut Command) {
    let out = cmd.current_dir(root()).output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn files_survive_pause_and_resume_in_separate_processes() {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("epanet_files");
    std::fs::create_dir_all(&tmp).unwrap();
    // a paginated report with STATUS FULL and a time statistic; Net1 with a
    // tank, a pump control and SERIES output
    for (case, inp, pause_at) in [
        ("report_minimum", "corpus/networks/features/report_minimum.inp", 30000),
        ("net1", "corpus/networks/Net1.inp", 45000),
    ] {
        let reff = tmp.join(format!("{case}.ref"));
        run(Command::new(root().join("oracle/build/epanet-oracle"))
            .args(["--inp", inp, "--out"])
            .arg(tmp.join(format!("{case}.ref.eor")))
            .arg("--epanet-files")
            .arg(&reff));
        let (out, rpt, state) =
            (tmp.join(format!("{case}.out")), tmp.join(format!("{case}.rpt")), tmp.join(format!("{case}.hms")));
        let hm = || Command::new(env!("CARGO_BIN_EXE_hm"));
        run(hm()
            .args(["run", "--inp", inp, "--pause-at", &pause_at.to_string(), "--save"])
            .arg(&state)
            .arg("--epanet-out")
            .arg(&out)
            .arg("--epanet-rpt")
            .arg(&rpt));
        run(hm()
            .args(["resume", "--inp", inp, "--state"])
            .arg(&state)
            .arg("--out")
            .arg(tmp.join(format!("{case}.eor")))
            .arg("--epanet-out")
            .arg(&out)
            .arg("--epanet-rpt")
            .arg(&rpt));
        // the oracle wrote PREFIX.out and PREFIX.rpt
        let want = |ext: &str| tmp.join(format!("{case}.ref.{ext}"));
        assert!(want("out").exists() && want("rpt").exists());
        assert_eq!(compare_file(&out, &want("out")), Status::Match, "{case} .out");
        assert_eq!(compare_report(&rpt, &want("rpt")), Status::Match, "{case} .rpt");
    }
}
