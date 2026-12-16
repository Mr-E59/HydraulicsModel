//! M12 gate: an example C program receives every step of a corpus case
//! through the C API and its values equal the `.eor` dump.
//!
//! `examples/stream_eor.c` is compiled with the system C compiler against
//! the static library and `include/hm.h`. For every quick-tier case
//! (commanded cases with their command log, applied through `hm_command`)
//! it subscribes to every field of every element, receives each snapshot
//! as Arrow C Data Interface structs (on a callback thread; with `--poll`
//! through `hm_sub_next`), and rebuilds the run hash from the arrays as
//! the oracle does. That run hash, the step count and the last code must
//! equal the manifest's. For a few cases it also writes the arrays, which
//! must equal the `--level full` dump byte for byte.

use hm_oracle_format::{Dump, Level};
use hm_run::dump::{DumpOptions, write_dump};
use hm_run::engine;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// The directory of this test binary's profile (`target/<profile>`).
fn profile_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.parent().unwrap().parent().unwrap().to_path_buf()
}

fn build_example() -> PathBuf {
    // `cargo test` builds this crate as an rlib only, so build the static
    // library here, for this test's own profile and target directory. Always
    // building (a no-op when up to date) also avoids linking a stale library
    // left over from an earlier build.
    let pd = profile_dir();
    let mut cargo = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cargo.args(["build", "-q", "-p", "hm-capi", "--target-dir"]).arg(pd.parent().unwrap());
    if pd.file_name().is_some_and(|n| n == "release") {
        cargo.arg("--release");
    }
    assert!(cargo.status().expect("cargo").success(), "building libhm_capi.a failed");
    let lib = pd.join("libhm_capi.a");
    assert!(lib.exists(), "{} missing after cargo build", lib.display());
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stream_eor");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let st = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()))
        .args(["-O2", "-Wall", "-Wextra", "-Werror", "-std=c11", "-I"])
        .arg(dir.join("include"))
        .arg(dir.join("examples/stream_eor.c"))
        .arg(&lib)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(&out)
        .status()
        .expect("a C compiler (cc)");
    assert!(st.success(), "compiling stream_eor.c failed");
    out
}

#[test]
fn c_program_receives_every_step_equal_to_the_dump() {
    let r = root();
    let bin = build_example();
    let cases: Value = serde_json::from_slice(&std::fs::read(r.join("corpus/cases.json")).unwrap()).unwrap();
    let man: Value = serde_json::from_slice(&std::fs::read(r.join("results/manifest.json")).unwrap()).unwrap();
    let man = man["cases"].as_array().unwrap();
    let full_cases = ["net1", "net3", "coverage_dw", "feat_pumps_energy_commands"];
    let mut checked = 0;
    for c in cases["cases"].as_array().unwrap() {
        if c["tier"] != "quick" {
            continue;
        }
        let name = c["name"].as_str().unwrap();
        let m = man.iter().find(|m| m["case"] == name).unwrap();
        let inp = r.join("corpus").join(c["inp"].as_str().unwrap());
        let sets: Vec<String> = c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().into()).collect();
        let mut cmd = Command::new(&bin);
        cmd.arg(&inp);
        for s in &sets {
            cmd.args(["--set", s]);
        }
        if let Some(f) = c["commands"].as_str() {
            cmd.arg("--commands").arg(r.join("corpus").join(f));
        }
        if checked % 3 == 1 {
            cmd.arg("--poll");
        }
        let full = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.full"));
        let want_full = full_cases.contains(&name);
        if want_full {
            cmd.arg("--full").arg(&full);
        }
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "{name}: {}", String::from_utf8_lossy(&o.stderr));
        let out = String::from_utf8(o.stdout).unwrap();
        let first = out.lines().next().unwrap();
        if m["expected_error"].as_bool() == Some(true) {
            assert_eq!(first.split(' ').nth(2).unwrap(), m["error"].to_string(), "{name}: error code");
        } else {
            let want = format!("{} {} {}", m["steps"], m["run_hash"].as_str().unwrap(), m["last_warning"]);
            assert_eq!(first, want, "{name}: the C program's arrays do not give the manifest's run hash");
            assert_eq!(out.lines().nth(1).unwrap(), format!("session: {want}"), "{name}: the session's hash");
        }
        if want_full {
            // the dump's full arrays, written by hm-run
            let input = std::fs::read(&inp).unwrap();
            let settings: Vec<(String, String)> = sets.iter().map(|s| engine::parse_setting(s).unwrap()).collect();
            let mut src = engine::open(&input, &settings, hm_core::Mode::D0).unwrap();
            if let Some(f) = c["commands"].as_str() {
                src.set_commands(&std::fs::read_to_string(r.join("corpus").join(f)).unwrap()).unwrap();
            }
            let o = DumpOptions { level: Level::Full, to_step: -1, mode: "D0".into(), ..Default::default() };
            let mut bytes = vec![];
            write_dump(src.as_mut(), &o, &mut bytes).unwrap();
            let d = Dump::parse(&bytes).unwrap();
            let want: Vec<u8> = d.steps.iter().flat_map(|s| s.full.as_ref().unwrap().concat()).collect();
            let got = std::fs::read(&full).unwrap();
            assert!(got == want, "{name}: the arrays the C program received differ from the full dump");
        }
        checked += 1;
    }
    assert!(checked >= 40, "only {checked} cases");
    eprintln!("{checked} cases through the C API");
}
