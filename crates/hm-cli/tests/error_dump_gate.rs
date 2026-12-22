//! Expected-error cases at file level: `hm dump` writes the same `.eor` as
//! the oracle, apart from the fields that name the build (`variant`,
//! `build`, and hm's `mode`). The header's counts, array registry and IDs
//! must be EPANET's, so that `oracle-diff diff` compares the files instead of
//! reporting "different networks"; every record after the header must be
//! identical byte for byte.
//!
//! Covers input errors (counts as `readdata` left them, no IDs), set-up
//! errors (counts and IDs, `coeffs` 0) and run-time errors (a full run).
//!
//! Needs `tools/setup.sh` (oracle built, corpus fetched).

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Header JSON and the bytes after it (`EPORACL1`, u32 length, JSON).
fn split(path: &Path) -> (Value, Vec<u8>) {
    let b = std::fs::read(path).unwrap();
    assert_eq!(&b[..8], b"EPORACL1", "{}: not an .eor file", path.display());
    let n = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    let h: Value = serde_json::from_slice(&b[12..12 + n]).unwrap();
    (h, b[12 + n..].to_vec())
}

/// Run `exe` (`sub` = its subcommand, if any) on a case and split the dump.
fn run(exe: &Path, sub: Option<&str>, name: &str, inp: &str, sets: &[String]) -> (Value, Vec<u8>) {
    let tag = if sub.is_some() { "hm" } else { "ref" };
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.{tag}.eor"));
    let mut cmd = Command::new(exe);
    cmd.current_dir(root()).args(sub).args(["--inp", inp, "--out"]).arg(&out);
    cmd.args(["--case", name, "--level", "full", "--input-sha256", "0"]);
    for s in sets {
        cmd.args(["--set", s]);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name} ({tag}): {}", String::from_utf8_lossy(&o.stderr));
    split(&out)
}

#[test]
fn expected_error_dumps_equal_the_oracle_file() {
    let r = root();
    let cases: Value = serde_json::from_slice(&std::fs::read(r.join("corpus/cases.json")).unwrap()).unwrap();
    let oracle = r.join("oracle/build/epanet-oracle");
    let hm = PathBuf::from(env!("CARGO_BIN_EXE_hm"));
    let mut n = 0;
    let mut failures = vec![];
    for c in cases["cases"].as_array().unwrap().iter().filter(|c| c["expect_error"] == true) {
        let name = c["name"].as_str().unwrap();
        let inp = format!("corpus/{}", c["inp"].as_str().unwrap());
        let sets: Vec<String> = c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().into()).collect();
        let (mut ha, ra) = run(&oracle, None, name, &inp, &sets);
        let (mut hb, rb) = run(&hm, Some("dump"), name, &inp, &sets);
        for h in [&mut ha, &mut hb] {
            let o = h.as_object_mut().unwrap();
            for k in ["variant", "build", "mode"] {
                o.remove(k);
            }
        }
        if ha != hb {
            let (oa, ob) = (ha.as_object().unwrap(), hb.as_object().unwrap());
            let keys: std::collections::BTreeSet<_> =
                oa.keys().chain(ob.keys()).filter(|k| oa.get(*k) != ob.get(*k)).collect();
            failures.push(format!("{name}: header differs in {keys:?}"));
        } else if ra != rb {
            failures.push(format!("{name}: records differ ({} vs {} bytes)", ra.len(), rb.len()));
        }
        n += 1;
    }
    // exnet_raw (input error), exnet_fixed, feat_tank_levels and
    // feat_validate_errors (set-up errors), feat_ill_conditioned_110 (run time)
    assert_eq!(n, 5, "expected-error cases in corpus/cases.json");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
