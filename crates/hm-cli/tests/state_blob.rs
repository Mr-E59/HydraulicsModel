//! M7: the state blob (`hm_core::state::blob`) and the `hm run` / `hm resume`
//! commands. The corpus-wide gate is `hm check --resume` (tools/check.sh);
//! these tests cover the blob's checks and the command-line round trip.
//!
//! The CLI test needs `tools/setup.sh` (corpus fetched, manifest present).

use hm_cli::engine::{self, Opened};
use hm_core::state::blob::{self, BlobError};
use hm_core::{Mode, State};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

const NET: &[u8] = b"[JUNCTIONS]\nJ1 10 50\nJ2 12 80\n[RESERVOIRS]\nR1 100\n[TANKS]\nT1 60 10 0 20 30 0\n\
[PIPES]\nP1 R1 J1 1000 12 100\nP2 J1 J2 1000 8 100\nP3 J2 T1 1000 8 100\n[TIMES]\nDuration 6\n[END]\n";

fn opened(input: &[u8], settings: &[(String, String)]) -> Opened {
    let o = engine::import(input, settings, Mode::D0).ok().unwrap();
    assert!(o.codes.fatal().is_none());
    o
}

fn some_state(o: &Opened) -> State {
    let (m, p) = (o.model.as_ref().unwrap(), o.prepared.as_ref().unwrap());
    let mut s = State::init(m, p);
    // values a fresh state would not have, NaN and -0.0 included
    s.node_head[0] = -0.0;
    s.link_flow[1] = f64::from_bits(0x7ff8_0000_dead_beef);
    s.energy.iter_mut().for_each(|e| e.kwhrs = 1.5);
    s.flow_balance[3] = 1e-300;
    s.htime = 7200;
    s.rtime = 10800;
    s.halt = true;
    s
}

#[test]
fn round_trip_is_bit_exact() {
    let o = opened(NET, &[]);
    let (m, p) = (o.model.as_ref().unwrap(), o.prepared.as_ref().unwrap());
    let s = some_state(&o);
    let b = s.save(m, Mode::D0, b"ext bytes");
    let (r, ext) = State::restore(m, p, Mode::D0, &b).unwrap();
    assert_eq!(ext, b"ext bytes");
    // PartialEq cannot see NaN payloads or the sign of zero: compare bits
    // through a second save.
    assert_eq!(r.save(m, Mode::D0, b"ext bytes"), b);
    assert_eq!(r.node_head[0].to_bits(), (-0.0f64).to_bits());
    assert_eq!(r.link_flow[1].to_bits(), 0x7ff8_0000_dead_beef);
    assert!(r.halt);
    assert_eq!((r.htime, r.rtime), (7200, 10800));
}

#[test]
fn every_damaged_byte_is_detected() {
    let o = opened(NET, &[]);
    let (m, p) = (o.model.as_ref().unwrap(), o.prepared.as_ref().unwrap());
    let b = some_state(&o).save(m, Mode::D0, b"");
    for i in 0..b.len() {
        let mut d = b.clone();
        d[i] ^= 0x10;
        assert!(State::restore(m, p, Mode::D0, &d).is_err(), "byte {i} changed and restore accepted it");
    }
    for n in [0, 7, 8, 20, b.len() - 1] {
        assert!(State::restore(m, p, Mode::D0, &b[..n]).is_err(), "cut at {n} accepted");
    }
}

#[test]
fn another_model_mode_or_version_is_refused() {
    let o = opened(NET, &[]);
    let (m, p) = (o.model.as_ref().unwrap(), o.prepared.as_ref().unwrap());
    let b = some_state(&o).save(m, Mode::D0, b"");
    assert_eq!(State::restore(m, p, Mode::Portable, &b).unwrap_err(), BlobError::Mode);
    // the same network with another setting is another model
    let o2 = opened(NET, &[("DURATION".into(), "7200".into())]);
    let (m2, p2) = (o2.model.as_ref().unwrap(), o2.prepared.as_ref().unwrap());
    assert_ne!(blob::model_hash(m), blob::model_hash(m2));
    assert_eq!(State::restore(m2, p2, Mode::D0, &b).unwrap_err(), BlobError::Model);
    // a changed format version, with a valid checksum
    let mut v = b.clone();
    let next = blob::FORMAT_VERSION + 1;
    v[8..12].copy_from_slice(&next.to_le_bytes());
    reseal(&mut v);
    assert_eq!(State::restore(m, p, Mode::D0, &v).unwrap_err(), BlobError::FormatVersion(next));
    // a changed engine version (first byte of the string after its length)
    let mut v = b.clone();
    v[17] ^= 1;
    reseal(&mut v);
    assert!(matches!(State::restore(m, p, Mode::D0, &v).unwrap_err(), BlobError::EngineVersion(_)));
}

#[test]
fn model_hash_is_stable_and_sees_every_value() {
    let o = opened(NET, &[]);
    let m = o.model.as_ref().unwrap();
    assert_eq!(blob::model_hash(m), blob::model_hash(&m.clone()));
    let mut m2 = m.clone();
    m2.links.len[1] = f64::from_bits(m2.links.len[1].to_bits() + 1); // one ULP
    assert_ne!(blob::model_hash(m), blob::model_hash(&m2));
}

/// The model hash is a canonical encoding (review of #14): it must not
/// change with the compiler, the target or field names. This pinned value
/// fails if the encoding changes by accident; if it changes on purpose,
/// bump `blob::FORMAT_VERSION` and update the value. The WASM gate
/// (tools/wasm/check.mjs) checks the same hash inside WASM.
#[test]
fn model_hash_is_pinned() {
    let o = opened(NET, &[]);
    assert_eq!(format!("{:016x}", blob::model_hash(o.model.as_ref().unwrap())), "bb3b60ffce4b6058");
}

/// FNV-1a 64 checksum over everything but the last 8 bytes (blob.rs).
fn reseal(b: &mut [u8]) {
    let n = b.len() - 8;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in &b[..n] {
        h ^= x as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    b[n..].copy_from_slice(&h.to_le_bytes());
}

fn hm(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hm")).current_dir(root()).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "hm {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// `hm run --pause-at` then `hm resume` in separate processes gives the
/// manifest's run hash; the resumed dump verifies on its own.
#[test]
fn cli_pause_and_resume_reproduce_the_manifest() {
    let r = root();
    let manifest: Value = serde_json::from_slice(&std::fs::read(r.join("results/manifest.json")).unwrap()).unwrap();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    for (case, inp, pause_at) in
        [("net1", "corpus/networks/Net1.inp", 43200), ("net3", "corpus/networks/Net3.inp", 3600)]
    {
        let want = manifest["cases"].as_array().unwrap().iter().find(|e| e["case"] == case).unwrap();
        let state = tmp.join(format!("{case}.hms"));
        let out = tmp.join(format!("{case}.resumed.eor"));
        let said = hm(&["run", "--inp", inp, "--pause-at", &pause_at.to_string(), "--save", state.to_str().unwrap()]);
        assert!(said.contains("paused before step"), "{said}");
        hm(&[
            "resume",
            "--inp",
            inp,
            "--state",
            state.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--level",
            "full",
        ]);
        let d = hm_oracle_format::Dump::read(&out).unwrap();
        assert!(d.verify().is_empty(), "{:?}", d.verify());
        let resume = d.header.resume.expect("resume header");
        assert!(resume.step > 0 && d.steps[0].info.step == resume.step);
        assert_eq!(format!("{:016x}", d.end.run_hash), want["run_hash"].as_str().unwrap(), "{case}");
        assert_eq!(d.end.n_steps as u64, want["steps"].as_u64().unwrap(), "{case}");
        // the blob belongs to this input: another network refuses it
        let other = Command::new(env!("CARGO_BIN_EXE_hm"))
            .current_dir(&r)
            .args(["resume", "--inp", "corpus/networks/Net2.inp", "--state"])
            .arg(&state)
            .args(["--out"])
            .arg(tmp.join("refused.eor"))
            .output()
            .unwrap();
        assert!(!other.status.success());
        assert!(String::from_utf8_lossy(&other.stderr).contains("another model"));
    }
}
