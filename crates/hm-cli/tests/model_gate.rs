//! The M2 and M3 gates: for every case in `corpus/cases.json`,
//! - M2: the imported model (`.inp` importer, unit conversion, `--set`
//!   overrides, quality off) equals the `open` stage of the oracle's model
//!   dump bit for bit;
//! - M3: the prepared data (validation and pump curve fits, minimum-degree
//!   ordering, symbolic factorisation, adjacency lists) equals the `openh`
//!   stage: `Order`, `Row`, `Ndx`, `XLNZ`, `NZSUB`, `LNZ` and the network;
//! - M4 (first step): the initial hydraulic state (link resistance, initial
//!   flows, statuses and settings, tank volumes, leakage coefficients)
//!   equals the `inith` stage;
//! - the error codes match (EXNET: 200 at input, 233 when hydraulics open).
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

    for k in ["open_error", "setting_error", "openh_error"] {
        if oracle[k] != ours[k] {
            return Err(format!("{name}: {k} {} (oracle) vs {} (hm)", oracle[k], ours[k]));
        }
    }
    let (a, b) = (oracle["stages"].as_array().unwrap(), ours["stages"].as_array().unwrap());
    let want: Vec<&Value> = a.iter().collect();
    for k in ["inith_error"] {
        if oracle[k] != ours[k] {
            return Err(format!("{name}: {k} {} (oracle) vs {} (hm)", oracle[k], ours[k]));
        }
    }
    if want.len() != b.len() {
        return Err(format!("{name}: {} stages (oracle) vs {} (hm)", want.len(), b.len()));
    }
    for (x, y) in want.iter().zip(b) {
        if let Some(d) = first_difference(x, y, &format!("stages[{}]", x["stage"].as_str().unwrap())) {
            return Err(format!("{name}: {d}"));
        }
    }
    Ok(())
}

#[test]
fn model_and_sparse_setup_equal_the_oracle_on_every_case() {
    let cases: Value = serde_json::from_slice(&std::fs::read(root().join("corpus/cases.json")).unwrap()).unwrap();
    let cases = cases["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 47);
    let failures: Vec<String> = cases.iter().filter_map(|c| check_case(c).err()).collect();
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
}
