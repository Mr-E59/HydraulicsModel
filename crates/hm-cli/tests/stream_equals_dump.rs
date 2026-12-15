//! M11 gate: the values recorded through hm-stream (internal units, f64)
//! equal the `.eor` full dump bit for bit.
//!
//! Every quick-tier case that runs (commanded ones with their commands) is
//! dumped at `--level full` for its first steps, while a record-mode
//! subscription to every field of every element is read on another
//! thread. Each step array of the dump (whose hashes `hm check` ties to the
//! oracle's) must equal, byte for byte, the array rebuilt from the stream:
//! the same values, in the same order, with the same bits. `hm check
//! --observe` covers whole runs and resumed runs through the hashes.

use hm_cli::dump::{DumpOptions, write_dump};
use hm_cli::engine;
use hm_core::Mode;
use hm_oracle_format::{Dump, Level, StepArray};
use hm_stream::recorder::STEP_ARRAY_FIELDS;
use hm_stream::{Spec, subscribe};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

const STEPS: usize = 300;

/// A snapshot's field as the dump encodes the step array.
fn encode(a: StepArray, v: &[f64]) -> Vec<u8> {
    match a {
        StepArray::LinkStatus | StepArray::OldStatus => v.iter().map(|&x| x as u8).collect(),
        StepArray::IntScalars => v.iter().flat_map(|&x| (x as i64).to_le_bytes()).collect(),
        _ => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}

#[test]
fn recorded_stream_equals_the_full_dump() {
    let r = root();
    let cases: Value = serde_json::from_slice(&std::fs::read(r.join("corpus/cases.json")).unwrap()).unwrap();
    let mut checked = 0;
    let mut values = 0usize;
    for c in cases["cases"].as_array().unwrap() {
        if c["tier"] != "quick" {
            continue;
        }
        let name = c["name"].as_str().unwrap();
        let input = std::fs::read(r.join("corpus").join(c["inp"].as_str().unwrap())).unwrap();
        let settings: Vec<(String, String)> =
            c["set"].as_array().unwrap().iter().map(|s| engine::parse_setting(s.as_str().unwrap()).unwrap()).collect();
        let mut src = engine::open(&input, &settings, Mode::D0).unwrap();
        if src.codes().fatal().is_some() {
            continue;
        }
        if let Some(f) = c["commands"].as_str() {
            src.set_commands(&std::fs::read_to_string(r.join("corpus").join(f)).unwrap()).unwrap();
        }
        let (id, reader) = subscribe(src.simulation_mut().unwrap(), Spec::everything()).unwrap();
        let consumer = std::thread::spawn(move || {
            let mut steps: Vec<Vec<Vec<u8>>> = vec![];
            while let Some(s) = reader.next() {
                if steps.len() < STEPS {
                    steps.push(STEP_ARRAY_FIELDS.iter().map(|&(a, f)| encode(a, s.field(f).unwrap())).collect());
                }
            }
            steps
        });
        let o = DumpOptions { level: Level::Full, to_step: STEPS as i32 - 1, mode: "D0".into(), ..Default::default() };
        let mut bytes = vec![];
        write_dump(src.as_mut(), &o, &mut bytes).unwrap();
        drop(src.simulation_mut().unwrap().detach(id));
        let streamed = consumer.join().unwrap();
        let dump = Dump::parse(&bytes).unwrap();
        let full: Vec<_> = dump.steps.iter().filter_map(|s| s.full.as_ref()).collect();
        assert_eq!(full.len(), streamed.len().min(dump.steps.len()), "{name}: steps");
        assert!(!full.is_empty(), "{name}: no full steps");
        for (k, (d, s)) in full.iter().zip(&streamed).enumerate() {
            for (j, (a, _)) in STEP_ARRAY_FIELDS.iter().enumerate() {
                assert!(d[j] == s[j], "{name}: step {k}, {a:?}: the stream differs from the dump");
                values += d[j].len();
            }
        }
        checked += 1;
    }
    eprintln!("{checked} cases, {values} bytes compared");
    assert!(checked >= 40, "only {checked} cases ran");
}
