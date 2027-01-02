//! oracle-diff: read, verify and compare epanet-oracle dumps (.eor, format v1).
//!
//!   oracle-diff info   FILE              header, step count, hash-chain check
//!   oracle-diff verify FILE              recompute every hash from the data present
//!   oracle-diff diff   A B [--rtol X] [--atol X] [--max-ulps N] [--all]
//!
//! Dumps made with `--quality` carry a second sequence of records, the
//! quality steps; `info`, `verify` and `diff` cover both.
//!
//! `diff` is exact by default (determinism level D0/D1): it reports the first
//! step whose state differs, which arrays differ, and (when both files carry
//! full arrays for that step) the elements, with absolute, relative and ULP
//! distance. With tolerances (D2/D3) it compares every full-array step and
//! fails only when an element exceeds them; step timing and integer/status
//! arrays must still match exactly.
//!
//! Reading, hashing and verifying come from `hm-oracle-format`, the same
//! implementation `hm dump` writes with.

use hm_oracle_format::registry::{PUMP_ENERGY_FIELDS, scalar_names};
use hm_oracle_format::{ArrSpec, DType, Dump, Quality, QualityRecord, StepInfo, StepRecord};
use std::process::ExitCode;

/// A parsed dump and the path it came from.
struct Loaded {
    path: String,
    d: Dump,
}

fn load(path: &str) -> Result<Loaded, String> {
    let d = Dump::read(path).map_err(|e| match e {
        hm_oracle_format::Error::Io(m) => m,
        e => format!("{path}: {e}"),
    })?;
    Ok(Loaded { path: path.to_string(), d })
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

/// Name of element `i`. `seg_counts` is the record's `SegCount` array, which
/// says whose segment `i` is.
fn label(d: &Dump, a: &ArrSpec, i: usize, seg_counts: Option<&[u8]>) -> String {
    let h = &d.header;
    let id = |v: &Vec<String>, j: usize| v.get(j).cloned().unwrap_or_default();
    let link_or_tank = |i: usize| match i.checked_sub(h.link_ids.len()) {
        None => format!("link {}", id(&h.link_ids, i)),
        Some(t) => format!("tank #{}", t + 1),
    };
    match a.kind.as_str() {
        "node" => format!("node {}", id(&h.node_ids, i)),
        "link" => format!("link {}", id(&h.link_ids, i)),
        "link+tank" => link_or_tank(i),
        "segment" => {
            let mut left = i as i64;
            for (k, n) in seg_counts.unwrap_or_default().chunks_exact(8).enumerate() {
                let n = i64::from_le_bytes(n.try_into().unwrap());
                if left < n {
                    return format!("{} segment {}", link_or_tank(k), left + 1);
                }
                left -= n;
            }
            format!("[{}]", i + 1)
        }
        "tank" => format!("tank #{}", i + 1),
        "pump*8" => format!("pump #{} {}", i / 8 + 1, PUMP_ENERGY_FIELDS[i % 8]),
        "scalar" => scalar_names(&a.name).get(i).map(|s| s.to_string()).unwrap_or(format!("[{i}]")),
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
                    out.push(ElemDiff {
                        idx: i,
                        a: u.to_string(),
                        b: v.to_string(),
                        abs: f64::NAN,
                        rel: f64::NAN,
                        ulps: 0,
                        over: true,
                    });
                }
            }
        }
        DType::I64 => {
            for (i, (cx, cy)) in x.chunks_exact(8).zip(y.chunks_exact(8)).enumerate() {
                let (u, v) = (i64::from_le_bytes(cx.try_into().unwrap()), i64::from_le_bytes(cy.try_into().unwrap()));
                if u != v {
                    out.push(ElemDiff {
                        idx: i,
                        a: u.to_string(),
                        b: v.to_string(),
                        abs: (u as f64 - v as f64).abs(),
                        rel: f64::NAN,
                        ulps: 0,
                        over: true,
                    });
                }
            }
        }
    }
    out
}

fn print_elems(d: &Dump, a: &ArrSpec, seg_counts: Option<&[u8]>, diffs: &[ElemDiff], limit: usize) {
    let mut sorted: Vec<&ElemDiff> = diffs.iter().collect();
    sorted.sort_by(|p, q| q.rel.partial_cmp(&p.rel).unwrap_or(std::cmp::Ordering::Equal));
    // segment arrays have no fixed length
    let of = if a.kind == "segment" { String::new() } else { format!(" of {}", a.len) };
    println!("      {}{of} elements differ; largest first:", diffs.len());
    for e in sorted.iter().take(limit) {
        if a.dtype == DType::F64 {
            println!(
                "        {:<28} A={:<24} B={:<24} abs={:.3e} rel={:.3e} ulps={}{}",
                label(d, a, e.idx, seg_counts),
                e.a,
                e.b,
                e.abs,
                e.rel,
                e.ulps,
                if e.over { "" } else { " (within tol)" }
            );
        } else {
            println!("        {:<28} A={} B={}", label(d, a, e.idx, seg_counts), e.a, e.b);
        }
    }
}

fn settings_text(d: &Dump) -> String {
    let kv: Vec<String> = d.header.settings.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
    format!("{{{}}}", kv.join(","))
}

fn header_line(l: &Loaded) -> String {
    let h = &l.d.header;
    let mode = h.mode.as_ref().map(|m| format!(" | mode {m}")).unwrap_or_default();
    format!(
        "{} | case {:?} | variant {:?}{mode} | build {:?} {:?} | settings {}",
        l.path,
        h.case,
        h.variant,
        h.build.cc,
        h.build.cflags,
        settings_text(&l.d)
    )
}

fn cmd_info(path: &str) -> Result<bool, String> {
    let l = load(path)?;
    let (d, h) = (&l.d, &l.d.header);
    println!("{}", header_line(&l));
    println!("epanet {:?} | glibc {:?} | input sha256 {:?}", h.epanet_commit, h.build.glibc, h.input_sha256);
    let c = &h.counts;
    println!(
        "counts nodes {} links {} junctions {} tanks {} pumps {} coeffs {}",
        c.nodes, c.links, c.junctions, c.tanks, c.pumps, c.coeffs
    );
    println!("open_error {} openh_error {} setting_error {}", h.open_error, h.openh_error, h.setting_error);
    let nfull = d.steps.iter().filter(|s| s.full.is_some()).count();
    let e = d.end;
    println!(
        "steps {} (full arrays for {nfull}), iteration records {}, run hash {:016x}, last warning/error {}",
        e.n_steps,
        d.iters.len(),
        e.run_hash,
        e.last_code
    );
    if let (Some(q), Some(e)) = (&h.quality, d.quality_end) {
        let nfull = d.quality.iter().filter(|s| s.full.is_some()).count();
        let most = d.quality.iter().map(|s| s.segments).max().unwrap_or(0);
        println!(
            "quality {} {}: steps {} (full arrays for {nfull}), run hash {:016x}, last error {}, at most {most} segments",
            q.mode, q.analysis, e.n_steps, e.run_hash, e.last_code
        );
    }
    if let (Some(f), Some(l)) = (d.steps.first(), d.steps.last()) {
        println!("time {}..{} s", f.info.t, l.info.t);
    }
    let warn: Vec<String> = d
        .steps
        .iter()
        .filter(|s| s.info.run_code != 0)
        .take(5)
        .map(|s| format!("step {} t={} code {}", s.info.step, s.info.t, s.info.run_code))
        .collect();
    if !warn.is_empty() {
        println!("first warnings: {}", warn.join("; "));
    }
    let bad = d.verify();
    if bad.is_empty() {
        println!("hash chain OK");
    } else {
        for b in &bad {
            println!("HASH PROBLEM: {b}");
        }
    }
    Ok(bad.is_empty())
}

fn stage_name(stage: u8) -> &'static str {
    match stage {
        1 => "after matrix assembly",
        2 => "after linear solve",
        _ => "after flow update",
    }
}

/// A step or quality record, as far as comparing goes.
struct Rec<'a> {
    info: &'a StepInfo,
    hashes: &'a [u64],
    step_hash: u64,
    full: Option<&'a [Vec<u8>]>,
}

fn step_recs(d: &Dump) -> Vec<Rec<'_>> {
    fn rec(s: &StepRecord) -> Rec<'_> {
        Rec { info: &s.info, hashes: &s.hashes, step_hash: s.step_hash, full: s.full.as_deref() }
    }
    d.steps.iter().map(rec).collect()
}

fn quality_recs(d: &Dump) -> Vec<Rec<'_>> {
    fn rec(r: &QualityRecord) -> Rec<'_> {
        Rec { info: &r.info, hashes: &r.hashes, step_hash: r.step_hash, full: r.full.as_deref() }
    }
    d.quality.iter().map(rec).collect()
}

/// Compare two sequences of records: the first that differs, or with `all`
/// every one. `what` names a record (`step`, `quality step`).
fn compare_records(d: &Dump, what: &str, specs: &[ArrSpec], a: &[Rec<'_>], b: &[Rec<'_>], tol: Tol, all: bool) -> bool {
    let (mut ok, mut reported) = (true, 0);
    let n = a.len().min(b.len());
    for i in 0..n {
        let (sa, sb) = (&a[i], &b[i]);
        let (ia, ib) = (sa.info, sb.info);
        if (ia.t, ia.tstep) != (ib.t, ib.tstep) || (ia.run_code, ia.next_code) != (ib.run_code, ib.next_code) {
            println!(
                "{what} {i}: TIMELINE DIFFERS  A t={} next={} codes={}/{}  B t={} next={} codes={}/{}",
                ia.t, ia.tstep, ia.run_code, ia.next_code, ib.t, ib.tstep, ib.run_code, ib.next_code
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
        match (sa.full, sb.full) {
            (Some(fa), Some(fb)) => {
                let seg_counts = specs.iter().position(|s| s.name == "SegCount").map(|k| fa[k].as_slice());
                let mut step_over = false;
                let mut lines = vec![];
                for &k in &diff_arrays {
                    let spec = &specs[k];
                    let ds = compare_array(spec, &fa[k], &fb[k], tol);
                    let over = ds.iter().any(|e| e.over);
                    step_over |= over;
                    lines.push((k, ds, over));
                }
                if step_over || tol.exact {
                    ok = false;
                    reported += 1;
                    println!(
                        "{what} {i} (t={} s): state differs in {}",
                        ia.t,
                        diff_arrays.iter().map(|&k| specs[k].name.as_str()).collect::<Vec<_>>().join(", ")
                    );
                    for (k, ds, over) in &lines {
                        println!("    {}{}", specs[*k].name, if *over { "" } else { "  (all within tolerance)" });
                        print_elems(d, &specs[*k], seg_counts, ds, 8);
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
                    "{what} {i} (t={} s): FIRST DIVERGENCE in {}",
                    ia.t,
                    diff_arrays.iter().map(|&k| specs[k].name.as_str()).collect::<Vec<_>>().join(", ")
                );
                let iter = if what == "step" { "   (or --level iter for the Newton iterations)" } else { "" };
                println!(
                    "    hashes only; to see elements, re-run both builds with:\n      --level full --from-step {i} --to-step {i}{iter}"
                );
            }
        }
        if reported > 0 && !all {
            break;
        }
    }
    if a.len() != b.len() {
        println!("{what} count differs: A {} vs B {}", a.len(), b.len());
        ok = false;
    }
    ok
}

fn cmd_diff(pa: &str, pb: &str, tol: Tol, all: bool) -> Result<bool, String> {
    let la = load(pa)?;
    let lb = load(pb)?;
    println!("A: {}", header_line(&la));
    println!("B: {}", header_line(&lb));
    for l in [&la, &lb] {
        let v = l.d.verify();
        if !v.is_empty() {
            return Err(format!("{}: corrupt dump: {}", l.path, v[0]));
        }
    }
    let (a, b) = (&la.d, &lb.d);
    let (ha, hb) = (&a.header, &b.header);
    if ha.input_sha256 != hb.input_sha256 {
        println!("note: input sha256 differs ({:?} vs {:?})", ha.input_sha256, hb.input_sha256);
    }
    if ha.counts != hb.counts || ha.node_ids != hb.node_ids || ha.link_ids != hb.link_ids {
        println!("DIFFERENT NETWORKS: counts or IDs differ; nothing else to compare");
        return Ok(false);
    }
    if a.error != b.error {
        println!("error records differ: {:?} vs {:?}", a.error, b.error);
        return Ok(false);
    }
    let names: Vec<&str> = ha.step_arrays.iter().map(|s| s.name.as_str()).collect();
    if names != hb.step_arrays.iter().map(|s| s.name.as_str()).collect::<Vec<_>>() {
        return Err("array registries differ (different format revision?)".into());
    }

    let n = a.steps.len().min(b.steps.len());
    let mut ok = compare_records(a, "step", &ha.step_arrays, &step_recs(a), &step_recs(b), tol, all);

    // quality records (dumps made with --quality)
    match (&ha.quality, &hb.quality) {
        (Some(qa), Some(qb)) => {
            if (&qa.mode, &qa.analysis) != (&qb.mode, &qb.analysis) {
                println!("note: quality runs differ: A {} {}, B {} {}", qa.mode, qa.analysis, qb.mode, qb.analysis);
            }
            let names = |q: &Quality| q.arrays.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
            if names(qa) != names(qb) {
                return Err("quality-array registries differ (different format revision?)".into());
            }
            ok &= compare_records(a, "quality step", &qa.arrays, &quality_recs(a), &quality_recs(b), tol, all);
        }
        (None, None) => {}
        (qa, _) => {
            println!("only {} has a quality run", if qa.is_some() { "A" } else { "B" });
            ok = false;
        }
    }

    // iteration records (only when both have them)
    if !a.iters.is_empty() && !b.iters.is_empty() {
        let m = a.iters.len().min(b.iters.len());
        for j in 0..m {
            let (ia, ib) = (&a.iters[j], &b.iters[j]);
            if (ia.step, ia.iteration, ia.stage, ia.code) != (ib.step, ib.iteration, ib.stage, ib.code) {
                println!(
                    "iteration record {j}: sequence differs  A step {} iter {} stage {}  B step {} iter {} stage {}",
                    ia.step, ia.iteration, ia.stage, ib.step, ib.iteration, ib.stage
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
                    ia.iteration,
                    stage_name(ia.stage),
                    dk.iter().map(|&k| ha.iter_arrays[k].name.as_str()).collect::<Vec<_>>().join(", ")
                );
                for &k in &dk {
                    let spec = &ha.iter_arrays[k];
                    println!("    {}", spec.name);
                    let ds = compare_array(spec, &ia.arrays[k].1, &ib.arrays[k].1, Tol { exact: true, ..tol });
                    print_elems(a, spec, None, &ds, 6);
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
                    "--rtol" => {
                        tol.rtol = next(i).parse().unwrap_or(0.0);
                        tol.exact = false;
                        i += 2
                    }
                    "--atol" => {
                        tol.atol = next(i).parse().unwrap_or(0.0);
                        tol.exact = false;
                        i += 2
                    }
                    "--max-ulps" => {
                        tol.max_ulps = next(i).parse().unwrap_or(0);
                        tol.exact = false;
                        i += 2
                    }
                    "--all" => {
                        all = true;
                        i += 1
                    }
                    o => {
                        err = Some(format!("unknown option {o}"));
                        break;
                    }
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
