//! M4 step 2 gate: the Newton iterations of step 0 equal the oracle's.
//!
//! For every case in `corpus/cases.json`, the instrumented oracle dumps
//! `--level iter` records for step 0: at every iteration, after matrix
//! assembly (stage 1), after the linear solve (2) and after the flow
//! update (3), the arrays P, Y, Aii, Aij, F, Xflow, LinkFlow, NodeHead and
//! LinkStatus. The Rust solver records the same through its `IterHook`;
//! the sequences must be identical: same iterations, stages and codes,
//! every array bit for bit.
//!
//! Needs `tools/setup.sh` (instrumented oracle built, corpus fetched).

use hm_cli::engine::import;
use hm_core::solver::{IterHook, Workspace, run_hyd};
use hm_core::{Mode, State};
use hm_oracle_format::{ArrayData, Counts, Dump, iter_registry};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// One hook call: (iteration, stage, code, arrays as LE bytes).
type Rec = (i32, u8, i32, Vec<Vec<u8>>);

struct Recorder {
    nj: usize,
    ncoeffs: usize,
    recs: Vec<Rec>,
}

fn bytes(a: ArrayData<'_>) -> Vec<u8> {
    let mut v = vec![];
    a.encode_into(&mut v);
    v
}

impl IterHook for Recorder {
    fn iteration(&mut self, stage: u8, iter: i32, code: i32, s: &State, w: &Workspace) {
        let status: Vec<u8> = s.link_status.iter().map(|x| x.code() as u8).collect();
        let arrays = vec![
            bytes(ArrayData::F64(&w.p)),
            bytes(ArrayData::F64(&w.y)),
            bytes(ArrayData::F64(&w.aii[1..=self.nj])),
            bytes(ArrayData::F64(&w.aij[1..=self.ncoeffs])),
            bytes(ArrayData::F64(&w.f[1..=self.nj])),
            bytes(ArrayData::F64(&w.xflow)),
            bytes(ArrayData::F64(&s.link_flow)),
            bytes(ArrayData::F64(&s.node_head)),
            status,
        ];
        self.recs.push((iter, stage, code, arrays));
    }
}

fn first_diff(name: &str, dtype_u8: bool, a: &[u8], b: &[u8]) -> String {
    if dtype_u8 {
        let i = a.iter().zip(b).position(|(x, y)| x != y).unwrap_or(0);
        return format!("{name}[{i}]: {} (oracle) vs {} (hm)", a[i], b[i]);
    }
    let fa: Vec<f64> = a.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect();
    let fb: Vec<f64> = b.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect();
    let i = fa.iter().zip(&fb).position(|(x, y)| x.to_bits() != y.to_bits()).unwrap_or(0);
    let n = fa.iter().zip(&fb).filter(|(x, y)| x.to_bits() != y.to_bits()).count();
    format!("{name}[{i}]: {:e} (oracle) vs {:e} (hm), {n} of {} elements differ", fa[i], fb[i], fa.len())
}

/// Expected-error cases that fail before the solver runs (input or set-up
/// error in the manifest) have no iterations to compare. A run-time error
/// (e.g. 110 from an ill-conditioned matrix) is still compared up to the failure.
fn fails_before_solve(name: &str) -> bool {
    let m: Value = serde_json::from_slice(&std::fs::read(root().join("results/manifest.json")).unwrap()).unwrap();
    let e = m["cases"].as_array().unwrap().iter().find(|e| e["case"] == name).expect("case in manifest");
    e["open_error"].as_i64().unwrap_or(0) > 100 || e["openh_error"].as_i64().unwrap_or(0) != 0
}

fn check_case(c: &Value) -> Result<usize, String> {
    let r = root();
    let name = c["name"].as_str().unwrap();
    if c["expect_error"] == true && fails_before_solve(name) {
        return Ok(0);
    }
    let inp = format!("corpus/{}", c["inp"].as_str().unwrap());
    let sets: Vec<String> = c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
    let bin = r.join("oracle/build/epanet-oracle-iter");
    assert!(bin.exists(), "{} is missing: run tools/setup.sh first", bin.display());
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.iter0.eor"));
    let mut cmd = Command::new(&bin);
    cmd.current_dir(&r)
        .args(["--level", "iter", "--from-step", "0", "--to-step", "0", "--inp", &inp, "--out"])
        .arg(&out)
        .args(["--case", name]);
    for s in &sets {
        cmd.args(["--set", s]);
    }
    let o = cmd.output().unwrap();
    assert!(o.status.success(), "{name}: oracle failed: {}", String::from_utf8_lossy(&o.stderr));
    let d = Dump::read(&out).map_err(|e| format!("{name}: {e}"))?;
    let oracle: Vec<_> = d.iters.iter().filter(|it| it.step == 0).collect();

    let settings: Vec<(String, String)> = sets.iter().map(|s| hm_cli::engine::parse_setting(s).unwrap()).collect();
    let input = std::fs::read(r.join(&inp)).unwrap();
    let opened = import(&input, &settings, Mode::D0).map_err(|e| format!("{name}: {e}"))?;
    let (m, p) = (opened.model.unwrap(), opened.prepared.unwrap());
    let mut s = State::init(&m, &p);
    let mut w = Workspace::new(&m, &p);
    let mut rec = Recorder { nj: m.njuncs(), ncoeffs: p.sparse.ncoeffs, recs: vec![] };
    run_hyd(&m, &p, &mut s, &mut w, &hm_math::SystemLibm, &mut rec, &hm_core::solver::NoLog);

    let counts = Counts {
        nodes: m.nodes.len(),
        links: m.links.len(),
        junctions: m.njuncs(),
        tanks: m.tanks.len(),
        pumps: m.pumps.link.len(),
        coeffs: p.sparse.ncoeffs,
    };
    let reg = iter_registry(&counts);
    for (j, (o, h)) in oracle.iter().zip(&rec.recs).enumerate() {
        if (o.iteration, o.stage, o.code) != (h.0, h.1, h.2) {
            return Err(format!(
                "{name}: record {j}: oracle iteration {} stage {} code {}, hm iteration {} stage {} code {}",
                o.iteration, o.stage, o.code, h.0, h.1, h.2
            ));
        }
        for (k, spec) in reg.iter().enumerate() {
            if o.arrays[k].1 != h.3[k] {
                let d = first_diff(&spec.name, spec.dtype == hm_oracle_format::DType::U8, &o.arrays[k].1, &h.3[k]);
                return Err(format!("{name}: iteration {} stage {}: {d}", o.iteration, o.stage));
            }
        }
    }
    if oracle.len() != rec.recs.len() {
        return Err(format!("{name}: {} records (oracle) vs {} (hm)", oracle.len(), rec.recs.len()));
    }
    Ok(oracle.len())
}

#[test]
fn step0_newton_iterations_equal_the_oracle_on_every_case() {
    let cases: Value = serde_json::from_slice(&std::fs::read(root().join("corpus/cases.json")).unwrap()).unwrap();
    let cases = cases["cases"].as_array().unwrap();
    let mut failures = vec![];
    let mut records = 0;
    for c in cases {
        match check_case(c) {
            Ok(n) => records += n,
            Err(e) => failures.push(e),
        }
    }
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), cases.len(), failures.join("\n"));
    assert!(records > 0);
    eprintln!("{records} iteration records identical across {} cases", cases.len());
}
