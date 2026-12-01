//! oracle-diff: read, verify and compare epanet-oracle dumps (.eor, format v1).
//!
//!   oracle-diff info   FILE              header, step count, hash-chain check
//!   oracle-diff verify FILE              recompute every hash from the data present
//!   oracle-diff diff   A B [--rtol X] [--atol X] [--max-ulps N] [--all]
//!
//! `diff` is exact by default (determinism level D0/D1): it reports the first
//! step whose state differs, which arrays differ, and (when both files carry
//! full arrays for that step) the elements, with absolute, relative and ULP
//! distance. With tolerances (D2/D3) it compares every full-array step and
//! fails only when an element exceeds them; step timing and integer/status
//! arrays must still match exactly.
//!
//! The hash is FNV-1a over little-endian 64-bit words with a zero-padded
//! trailing word; it must stay identical to oracle/src/oracle.c.

use serde_json::Value;
use std::fs;
use std::process::ExitCode;

const FNV_INIT: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

fn hash_bytes(mut h: u64, data: &[u8]) -> u64 {
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        h ^= u64::from_le_bytes(c.try_into().unwrap());
        h = h.wrapping_mul(FNV_PRIME);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut w = [0u8; 8];
        w[..rem.len()].copy_from_slice(rem);
        h ^= u64::from_le_bytes(w);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum DType {
    F64,
    U8,
    I64,
}
impl DType {
    fn size(self) -> usize {
        match self {
            DType::F64 | DType::I64 => 8,
            DType::U8 => 1,
        }
    }
}

#[derive(Clone, Debug)]
struct ArrSpec {
    name: String,
    kind: String,
    dtype: DType,
    len: usize,
}
impl ArrSpec {
    fn bytes(&self) -> usize {
        self.len * self.dtype.size()
    }
}

#[derive(Debug)]
struct Step {
    step: u32,
    t: i64,
    tstep: i64,
    run_err: i32,
    next_err: i32,
    hashes: Vec<u64>,
    step_hash: u64,
    full: Option<Vec<Vec<u8>>>,
}

#[derive(Debug)]
struct Iter {
    step: u32,
    iter: i32,
    stage: u8,
    err: i32,
    arrays: Vec<(u64, Vec<u8>)>,
}

struct Dump {
    path: String,
    header: Value,
    step_arrays: Vec<ArrSpec>,
    iter_arrays: Vec<ArrSpec>,
    node_ids: Vec<String>,
    link_ids: Vec<String>,
    steps: Vec<Step>,
    iters: Vec<Iter>,
    error_record: Option<i32>,
    end: Option<(u32, u64, i32)>,
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.p + n > self.b.len() {
            return Err(format!("truncated at byte {}", self.p));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

fn specs(v: &Value) -> Result<Vec<ArrSpec>, String> {
    let arr = v.as_array().ok_or("array registry missing")?;
    arr.iter()
        .map(|a| {
            Ok(ArrSpec {
                name: a["name"].as_str().ok_or("name")?.to_string(),
                kind: a["kind"].as_str().ok_or("kind")?.to_string(),
                dtype: match a["dtype"].as_str() {
                    Some("f64") => DType::F64,
                    Some("u8") => DType::U8,
                    Some("i64") => DType::I64,
                    other => return Err(format!("unknown dtype {other:?}")),
                },
                len: a["len"].as_u64().ok_or("len")? as usize,
            })
        })
        .collect()
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().map(|x| x.as_str().unwrap_or("").to_string()).collect())
        .unwrap_or_default()
}

fn load(path: &str) -> Result<Dump, String> {
    let b = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let mut r = Reader { b: &b, p: 0 };
    if r.take(8)? != b"EPORACL1" {
        return Err(format!("{path}: not an epanet-oracle file"));
    }
    let hl = r.u32()? as usize;
    let header: Value =
        serde_json::from_slice(r.take(hl)?).map_err(|e| format!("{path}: header: {e}"))?;
    if header["format_version"].as_u64() != Some(1) {
        return Err(format!("{path}: unsupported format_version {}", header["format_version"]));
    }
    let step_arrays = specs(&header["step_arrays"])?;
    let iter_arrays = specs(&header["iter_arrays"])?;
    let mut d = Dump {
        path: path.to_string(),
        node_ids: ids(&header["node_ids"]),
        link_ids: ids(&header["link_ids"]),
        header,
        step_arrays,
        iter_arrays,
        steps: vec![],
        iters: vec![],
        error_record: None,
        end: None,
    };
    while r.p < b.len() {
        let tag = r.u8()?;
        match tag {
            b'S' | b'F' => {
                let step = r.u32()?;
                let t = r.i64()?;
                let tstep = r.i64()?;
                let run_err = r.i32()?;
                let next_err = r.i32()?;
                let hashes = (0..d.step_arrays.len()).map(|_| r.u64()).collect::<Result<Vec<_>, _>>()?;
                let step_hash = r.u64()?;
                let full = if tag == b'F' {
                    let mut v = vec![];
                    for a in &d.step_arrays {
                        v.push(r.take(a.bytes())?.to_vec());
                    }
                    Some(v)
                } else {
                    None
                };
                d.steps.push(Step { step, t, tstep, run_err, next_err, hashes, step_hash, full });
            }
            b'I' => {
                let step = r.u32()?;
                let iter = r.i32()?;
                let stage = r.u8()?;
                let err = r.i32()?;
                let mut arrays = vec![];
                for a in &d.iter_arrays {
                    let h = r.u64()?;
                    arrays.push((h, r.take(a.bytes())?.to_vec()));
                }
                d.iters.push(Iter { step, iter, stage, err, arrays });
            }
            b'X' => d.error_record = Some(r.i32()?),
            b'E' => {
                d.end = Some((r.u32()?, r.u64()?, r.i32()?));
                if r.p != b.len() {
                    return Err(format!("{path}: {} trailing bytes after end record", b.len() - r.p));
                }
            }
            other => return Err(format!("{path}: unknown record tag 0x{other:02x} at byte {}", r.p - 1)),
        }
    }
    if d.end.is_none() {
        return Err(format!("{path}: no end record (run interrupted?)"));
    }
    Ok(d)
}

/// Check the hash chain; returns a list of problems.
fn verify(d: &Dump) -> Vec<String> {
    let mut bad = vec![];
    let mut run = FNV_INIT;
    for s in &d.steps {
        let mut sh = FNV_INIT;
        for h in &s.hashes {
            sh = hash_bytes(sh, &h.to_le_bytes());
        }
        if sh != s.step_hash {
            bad.push(format!("step {}: step hash does not match array hashes", s.step));
        }
        if let Some(full) = &s.full {
            for (k, data) in full.iter().enumerate() {
                if hash_bytes(FNV_INIT, data) != s.hashes[k] {
                    bad.push(format!("step {}: {} data does not match its hash", s.step, d.step_arrays[k].name));
                }
            }
        }
        run = hash_bytes(run, &s.step_hash.to_le_bytes());
    }
    for it in &d.iters {
        for (k, (h, data)) in it.arrays.iter().enumerate() {
            if hash_bytes(FNV_INIT, data) != *h {
                bad.push(format!(
                    "step {} iter {} stage {}: {} data does not match its hash",
                    it.step, it.iter, it.stage, d.iter_arrays[k].name
                ));
            }
        }
    }
    let (n, rh, _) = d.end.unwrap();
    if n as usize != d.steps.len() {
        bad.push(format!("end record says {n} steps, file has {}", d.steps.len()));
    }
    if rh != run {
        bad.push(format!("run hash {rh:016x} != recomputed {run:016x}"));
    }
    bad
}

fn ulps(a: f64, b: f64) -> u64 {
    if a.is_nan() || b.is_nan() {
        return u64::MAX;
    }
    // map to a monotonic integer line
    let m = |x: f64| {
        let i = x.to_bits() as i64;
        if i < 0 { i64::MIN - i } else { i }
    };
    (m(a) as i128 - m(b) as i128).unsigned_abs().min(u64::MAX as u128) as u64
}

fn label(d: &Dump, a: &ArrSpec, i: usize) -> String {
    let id = |v: &Vec<String>, j: usize| v.get(j).cloned().unwrap_or_default();
    let scalar_names: &[&str] = match a.name.as_str() {
        "IntScalars" => &["Htime", "Iterations", "DeficientNodes"],
        "SolverScalars" => &[
            "RelativeError", "MaxHeadError", "MaxFlowChange", "DemandReduction",
            "LeakageLoss", "RelaxFactor", "Dsystem", "Emax",
        ],
        "FlowBalance" => &[
            "totalInflow", "totalOutflow", "consumerDemand", "emitterDemand",
            "leakageDemand", "deficitDemand", "storageDemand", "ratio",
        ],
        _ => &[],
    };
    match a.kind.as_str() {
        "node" => format!("node {}", id(&d.node_ids, i)),
        "link" => format!("link {}", id(&d.link_ids, i)),
        "link+tank" => {
            if i < d.link_ids.len() {
                format!("link {}", id(&d.link_ids, i))
            } else {
                format!("tank #{}", i - d.link_ids.len() + 1)
            }
        }
        "tank" => format!("tank #{}", i + 1),
        "pump*8" => {
            const F: [&str; 8] = [
                "TimeOnLine", "Efficiency", "KwHrsPerFlow", "KwHrs",
                "MaxKwatts", "TotalCost", "CurrentPower", "CurrentEffic",
            ];
            format!("pump #{} {}", i / 8 + 1, F[i % 8])
        }
        "scalar" => scalar_names.get(i).map(|s| s.to_string()).unwrap_or(format!("[{i}]")),
        _ => format!("[{}]", i + 1),
    }
}

#[derive(Clone, Copy)]
struct Tol {
    rtol: f64,
    atol: f64,
    max_ulps: u64,
    exact: bool,
}

struct ElemDiff {
    idx: usize,
    a: String,
    b: String,
    abs: f64,
    rel: f64,
    ulps: u64,
    over: bool,
}

fn compare_array(a: &ArrSpec, x: &[u8], y: &[u8], tol: Tol) -> Vec<ElemDiff> {
    let mut out = vec![];
    match a.dtype {
        DType::F64 => {
            for (i, (cx, cy)) in x.chunks_exact(8).zip(y.chunks_exact(8)).enumerate() {
                let (u, v) = (f64::from_le_bytes(cx.try_into().unwrap()), f64::from_le_bytes(cy.try_into().unwrap()));
                if u.to_bits() == v.to_bits() {
                    continue;
                }
                let abs = (u - v).abs();
                let rel = abs / u.abs().max(v.abs()).max(f64::MIN_POSITIVE);
                let ul = ulps(u, v);
                let over = tol.exact || !(abs <= tol.atol || rel <= tol.rtol || ul <= tol.max_ulps);
                out.push(ElemDiff { idx: i, a: format!("{u:.17e}"), b: format!("{v:.17e}"), abs, rel, ulps: ul, over });
            }
        }
        DType::U8 => {
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                if u != v {
                    out.push(ElemDiff { idx: i, a: u.to_string(), b: v.to_string(), abs: f64::NAN, rel: f64::NAN, ulps: 0, over: true });
                }
            }
        }
        DType::I64 => {
            for (i, (cx, cy)) in x.chunks_exact(8).zip(y.chunks_exact(8)).enumerate() {
                let (u, v) = (i64::from_le_bytes(cx.try_into().unwrap()), i64::from_le_bytes(cy.try_into().unwrap()));
                if u != v {
                    out.push(ElemDiff { idx: i, a: u.to_string(), b: v.to_string(), abs: (u - v).abs() as f64, rel: f64::NAN, ulps: 0, over: true });
                }
            }
        }
    }
    out
}

fn print_elems(d: &Dump, a: &ArrSpec, diffs: &[ElemDiff], limit: usize) {
    let mut sorted: Vec<&ElemDiff> = diffs.iter().collect();
    sorted.sort_by(|p, q| q.rel.partial_cmp(&p.rel).unwrap_or(std::cmp::Ordering::Equal));
    println!("      {} of {} elements differ; largest first:", diffs.len(), a.len);
    for e in sorted.iter().take(limit) {
        if a.dtype == DType::F64 {
            println!(
                "        {:<28} A={:<24} B={:<24} abs={:.3e} rel={:.3e} ulps={}{}",
                label(d, a, e.idx), e.a, e.b, e.abs, e.rel, e.ulps, if e.over { "" } else { " (within tol)" }
            );
        } else {
            println!("        {:<28} A={} B={}", label(d, a, e.idx), e.a, e.b);
        }
    }
}

fn header_line(d: &Dump) -> String {
    let h = &d.header;
    format!(
        "{} | case {} | variant {} | build {} {} | settings {}",
        d.path, h["case"], h["variant"], h["build"]["cc"], h["build"]["cflags"], h["settings"]
    )
}

fn cmd_info(path: &str) -> Result<bool, String> {
    let d = load(path)?;
    let h = &d.header;
    println!("{}", header_line(&d));
    println!("epanet {} | glibc {} | input sha256 {}", h["epanet_commit"], h["build"]["glibc"], h["input_sha256"]);
    println!("counts {}", h["counts"]);
    println!("open_error {} openh_error {} setting_error {}", h["open_error"], h["openh_error"], h["setting_error"]);
    let nfull = d.steps.iter().filter(|s| s.full.is_some()).count();
    let (n, rh, code) = d.end.unwrap();
    println!("steps {n} (full arrays for {nfull}), iteration records {}, run hash {rh:016x}, last warning/error {code}", d.iters.len());
    if let (Some(f), Some(l)) = (d.steps.first(), d.steps.last()) {
        println!("time {}..{} s", f.t, l.t);
    }
    let warn: Vec<String> = d.steps.iter().filter(|s| s.run_err != 0).take(5).map(|s| format!("step {} t={} code {}", s.step, s.t, s.run_err)).collect();
    if !warn.is_empty() {
        println!("first warnings: {}", warn.join("; "));
    }
    let bad = verify(&d);
    if bad.is_empty() {
        println!("hash chain OK");
    } else {
        for b in &bad {
            println!("HASH PROBLEM: {b}");
        }
    }
    Ok(bad.is_empty())
}

fn cmd_diff(pa: &str, pb: &str, tol: Tol, all: bool) -> Result<bool, String> {
    let a = load(pa)?;
    let b = load(pb)?;
    println!("A: {}", header_line(&a));
    println!("B: {}", header_line(&b));
    for d in [&a, &b] {
        let v = verify(d);
        if !v.is_empty() {
            return Err(format!("{}: corrupt dump: {}", d.path, v[0]));
        }
    }
    if a.header["input_sha256"] != b.header["input_sha256"] {
        println!("note: input sha256 differs ({} vs {})", a.header["input_sha256"], b.header["input_sha256"]);
    }
    if a.header["counts"] != b.header["counts"] || a.node_ids != b.node_ids || a.link_ids != b.link_ids {
        println!("DIFFERENT NETWORKS: counts or IDs differ; nothing else to compare");
        return Ok(false);
    }
    if a.error_record != b.error_record {
        println!("error records differ: {:?} vs {:?}", a.error_record, b.error_record);
        return Ok(false);
    }
    let names: Vec<&str> = a.step_arrays.iter().map(|s| s.name.as_str()).collect();
    if names != b.step_arrays.iter().map(|s| s.name.as_str()).collect::<Vec<_>>() {
        return Err("array registries differ (different format revision?)".into());
    }

    let mut ok = true;
    let mut reported = 0;
    let n = a.steps.len().min(b.steps.len());
    for i in 0..n {
        let (sa, sb) = (&a.steps[i], &b.steps[i]);
        if (sa.t, sa.tstep) != (sb.t, sb.tstep) || (sa.run_err, sa.next_err) != (sb.run_err, sb.next_err) {
            println!(
                "step {i}: TIMELINE DIFFERS  A t={} next={} codes={}/{}  B t={} next={} codes={}/{}",
                sa.t, sa.tstep, sa.run_err, sa.next_err, sb.t, sb.tstep, sb.run_err, sb.next_err
            );
            ok = false;
            reported += 1;
            if !all {
                break;
            }
        }
        if sa.step_hash == sb.step_hash {
            continue;
        }
        let diff_arrays: Vec<usize> = (0..sa.hashes.len()).filter(|&k| sa.hashes[k] != sb.hashes[k]).collect();
        match (&sa.full, &sb.full) {
            (Some(fa), Some(fb)) => {
                let mut step_over = false;
                let mut lines = vec![];
                for &k in &diff_arrays {
                    let spec = &a.step_arrays[k];
                    let ds = compare_array(spec, &fa[k], &fb[k], tol);
                    let over = ds.iter().any(|e| e.over);
                    step_over |= over;
                    lines.push((k, ds, over));
                }
                if step_over || tol.exact {
                    ok = false;
                    reported += 1;
                    println!("step {i} (t={} s): state differs in {}", sa.t, diff_arrays.iter().map(|&k| names[k]).collect::<Vec<_>>().join(", "));
                    for (k, ds, over) in &lines {
                        println!("    {}{}", names[*k], if *over { "" } else { "  (all within tolerance)" });
                        print_elems(&a, &a.step_arrays[*k], ds, 8);
                    }
                }
            }
            _ => {
                if !tol.exact {
                    // hash-only steps cannot be checked against a tolerance
                    continue;
                }
                ok = false;
                reported += 1;
                println!(
                    "step {i} (t={} s): FIRST DIVERGENCE in {}",
                    sa.t,
                    diff_arrays.iter().map(|&k| names[k]).collect::<Vec<_>>().join(", ")
                );
                println!(
                    "    hashes only; to see elements, re-run both builds with:\n      --level full --from-step {i} --to-step {i}   (or --level iter for the Newton iterations)"
                );
            }
        }
        if reported > 0 && !all {
            break;
        }
    }
    if a.steps.len() != b.steps.len() {
        println!("step count differs: A {} vs B {}", a.steps.len(), b.steps.len());
        ok = false;
    }

    // iteration records (only when both have them)
    if !a.iters.is_empty() && !b.iters.is_empty() {
        let m = a.iters.len().min(b.iters.len());
        for j in 0..m {
            let (ia, ib) = (&a.iters[j], &b.iters[j]);
            if (ia.step, ia.iter, ia.stage, ia.err) != (ib.step, ib.iter, ib.stage, ib.err) {
                println!(
                    "iteration record {j}: sequence differs  A step {} iter {} stage {}  B step {} iter {} stage {}",
                    ia.step, ia.iter, ia.stage, ib.step, ib.iter, ib.stage
                );
                ok = false;
                break;
            }
            let dk: Vec<usize> = (0..ia.arrays.len()).filter(|&k| ia.arrays[k].0 != ib.arrays[k].0).collect();
            if !dk.is_empty() {
                ok = false;
                println!(
                    "FIRST ITERATION DIVERGENCE: step {} Newton iteration {} stage {} ({})",
                    ia.step,
                    ia.iter,
                    match ia.stage { 1 => "after matrix assembly", 2 => "after linear solve", _ => "after flow update" },
                    dk.iter().map(|&k| a.iter_arrays[k].name.as_str()).collect::<Vec<_>>().join(", ")
                );
                for &k in &dk {
                    let spec = &a.iter_arrays[k];
                    println!("    {}", spec.name);
                    let ds = compare_array(spec, &ia.arrays[k].1, &ib.arrays[k].1, Tol { exact: true, ..tol });
                    print_elems(&a, spec, &ds, 6);
                }
                break;
            }
        }
        if a.iters.len() != b.iters.len() {
            println!("iteration record count differs: A {} vs B {}", a.iters.len(), b.iters.len());
            ok = false;
        }
    }

    if ok {
        let mode = if tol.exact { "bit-identical" } else { "within tolerance" };
        println!("RESULT: {mode} over {n} steps");
    } else {
        println!("RESULT: DIFFERENT");
    }
    Ok(ok)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: oracle-diff info FILE | verify FILE | diff A B [--rtol X] [--atol X] [--max-ulps N] [--all]";
    let res = match args.get(1).map(String::as_str) {
        Some("info") | Some("verify") if args.len() == 3 => cmd_info(&args[2]),
        Some("diff") if args.len() >= 4 => {
            let mut tol = Tol { rtol: 0.0, atol: 0.0, max_ulps: 0, exact: true };
            let mut all = false;
            let mut i = 4;
            let mut err = None;
            while i < args.len() {
                let next = |i: usize| args.get(i + 1).cloned().unwrap_or_default();
                match args[i].as_str() {
                    "--rtol" => { tol.rtol = next(i).parse().unwrap_or(0.0); tol.exact = false; i += 2 }
                    "--atol" => { tol.atol = next(i).parse().unwrap_or(0.0); tol.exact = false; i += 2 }
                    "--max-ulps" => { tol.max_ulps = next(i).parse().unwrap_or(0); tol.exact = false; i += 2 }
                    "--all" => { all = true; i += 1 }
                    o => { err = Some(format!("unknown option {o}")); break }
                }
            }
            match err {
                Some(e) => Err(e),
                None => cmd_diff(&args[2], &args[3], tol, all),
            }
        }
        _ => Err(usage.to_string()),
    };
    match res {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
