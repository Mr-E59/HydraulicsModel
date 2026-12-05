//! The M2 gate: for every case in `corpus/cases.json`, the imported model
//! (`.inp` importer, unit conversion, `--set` overrides, quality off) equals
//! the `open` stage of the oracle's model dump bit for bit, and the expected
//! errors are reproduced (EXNET: 200 at input, 233 when hydraulics open).
//!
//! Needs `tools/setup.sh` (oracle built, full corpus fetched).

use hm_cli::engine::import;
use hm_cli::model_dump::{ModelDumpInfo, first_difference, model_dump};
use hm_core::Mode;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn check_case(c: &Value) -> Result<(), String> {
    let r = root();
    let name = c["name"].as_str().unwrap();
    let inp = format!("corpus/{}", c["inp"].as_str().unwrap());
    let sets: Vec<String> = c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let bin = r.join("oracle/build/epanet-oracle");
    assert!(bin.exists(), "{} is missing: run tools/setup.sh first", bin.display());
    assert!(r.join(&inp).exists(), "{inp} is missing: run tools/setup.sh first");
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.model.json"));
    let mut cmd = Command::new(&bin);
    cmd.current_dir(&r).args(["--level", "model", "--inp", &inp, "--out"]).arg(&out).args(["--case", name]);
    for s in &sets {
        cmd.args(["--set", s]);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name}: oracle failed: {}", String::from_utf8_lossy(&o.stderr));
    let oracle: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();

    let settings: Vec<(String, String)> = sets.iter().map(|s| hm_cli::engine::parse_setting(s).unwrap()).collect();
    let input = std::fs::read(r.join(&inp)).unwrap();
    let opened = import(&input, &settings, Mode::D0).map_err(|e| format!("{name}: {e}"))?;
    let ours = model_dump(
        &opened,
        &ModelDumpInfo { case: name.into(), input: inp, settings, mode: "D0".into(), ..Default::default() },
    );

    for k in ["open_error", "setting_error"] {
        if oracle[k] != ours[k] {
            return Err(format!("{name}: {k} {} (oracle) vs {} (hm)", oracle[k], ours[k]));
        }
    }
    // openh: only the unlinked-junction check (233) exists before M3
    let oh = oracle["openh_error"].as_i64().unwrap();
    if (oh == 233) != (ours["openh_error"] == 233) {
        return Err(format!("{name}: openh_error {oh} (oracle) vs {} (hm)", ours["openh_error"]));
    }
    match (oracle["stages"].get(0), ours["stages"].get(0)) {
        (None, None) => Ok(()),
        (Some(a), Some(b)) => match first_difference(a, b, "stages[open]") {
            None => Ok(()),
            Some(d) => Err(format!("{name}: {d}")),
        },
        (a, b) => Err(format!("{name}: open stage present: oracle {} hm {}", a.is_some(), b.is_some())),
    }
}

#[test]
fn imported_model_equals_oracle_open_stage_on_every_case() {
    let cases: Value = serde_json::from_slice(&std::fs::read(root().join("corpus/cases.json")).unwrap()).unwrap();
    let cases = cases["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 23);
    let failures: Vec<String> = cases.iter().filter_map(|c| check_case(c).err()).collect();
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
}
