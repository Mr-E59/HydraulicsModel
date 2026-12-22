//! The report lines of EPANET's network validation (validate.c, run by
//! `EN_openH`): for mutated corpus networks with invalid tank levels,
//! volume curves, pump curves, curve data or GPV curves, hm's whole `.rpt`
//! must equal the oracle's apart from the date lines.
//!
//! Each mutation runs through both binaries (`epanet-oracle --epanet-files`
//! and `hm dump --epanet-rpt`) with `DURATION=0`, so a mutation that leaves
//! the network valid costs one snapshot. Only mutations on which EPANET's
//! set-up fails with error 110 count as compared; on the others the reports
//! must match too (they are compared all the same).
//!
//! Needs `tools/setup.sh` (oracle built, corpus fetched).

use hm_cli::check::{Status, compare_report};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Lines of a file, each without its '\n'.
fn lines(s: &str) -> Vec<String> {
    s.lines().map(str::to_string).collect()
}

/// Index range of the lines of `section` (after its header, up to the next).
fn section(ls: &[String], name: &str) -> Option<(usize, usize)> {
    let start = ls.iter().position(|l| l.trim().eq_ignore_ascii_case(name))? + 1;
    let end = ls[start..].iter().position(|l| l.trim_start().starts_with('[')).map_or(ls.len(), |k| start + k);
    Some((start, end))
}

/// Data lines (not blank, not comments) of a section: (index, tokens).
fn data(ls: &[String], name: &str) -> Vec<(usize, Vec<String>)> {
    let Some((a, b)) = section(ls, name) else { return vec![] };
    (a..b)
        .filter_map(|i| {
            let l = ls[i].split(';').next().unwrap_or("");
            let t: Vec<String> = l.split_whitespace().map(str::to_string).collect();
            (!t.is_empty()).then_some((i, t))
        })
        .collect()
}

/// Add `extra` lines at the end of a section (creating it before [END]).
fn add_to(ls: &mut Vec<String>, name: &str, extra: &[String]) {
    match section(ls, name) {
        Some((_, b)) => {
            for (k, e) in extra.iter().enumerate() {
                ls.insert(b + k, e.clone());
            }
        }
        None => {
            let end = ls.iter().position(|l| l.trim().eq_ignore_ascii_case("[END]")).unwrap_or(ls.len());
            ls.insert(end, name.to_string());
            for (k, e) in extra.iter().enumerate() {
                ls.insert(end + 1 + k, e.clone());
            }
        }
    }
}

/// One-change mutations of a network that make validate.c fail.
fn mutations(name: &str, src: &str) -> Vec<(String, Vec<String>)> {
    let ls = lines(src);
    let mut out: Vec<(String, Vec<String>)> = vec![];
    let tanks: Vec<_> = data(&ls, "[TANKS]").into_iter().filter(|(_, t)| t.len() >= 6).collect();
    let curves = data(&ls, "[CURVES]");
    let mut curve_ids: Vec<String> = vec![];
    for (_, t) in &curves {
        if !curve_ids.contains(&t[0]) {
            curve_ids.push(t[0].clone());
        }
    }
    // tank levels (error 225)
    for (i, t) in &tanks {
        let (init, min, max): (f64, f64, f64) = match (t[2].parse(), t[3].parse(), t[4].parse()) {
            (Ok(a), Ok(b), Ok(c)) => (a, b, c),
            _ => continue,
        };
        for (what, ni, nmin) in [
            ("init>max", max + 1.0, min),
            ("min>max", init, max + 1.0),
            ("init<min", min - 1.0, min),
            ("init=max+tiny", max + 1e-9, min),
        ] {
            let mut m = ls.clone();
            let mut tt = t.clone();
            tt[2] = format!("{ni}");
            tt[3] = format!("{nmin}");
            m[*i] = format!(" {}", tt.join(" "));
            out.push((format!("{name}:{}:{what}", t[0]), m));
        }
        // a volume curve: every curve of the file, and an invalid new one
        // (errors 228, 225, 230)
        let mut with = |cid: &str, extra: Option<Vec<String>>, tag: &str| {
            let mut m = ls.clone();
            let mut tt: Vec<String> = t.iter().take(7).cloned().collect();
            while tt.len() < 7 {
                tt.push("0".into());
            }
            tt.push(cid.to_string());
            m[*i] = format!(" {}", tt.join(" "));
            if let Some(e) = extra {
                add_to(&mut m, "[CURVES]", &e);
            }
            out.push((format!("{name}:{}:vcurve={tag}", t[0]), m));
        };
        for c in curve_ids.clone() {
            with(&c, None, &c);
        }
        with("VBAD", Some(vec![" VBAD 0 0".into(), " VBAD 10 50".into(), " VBAD 5 100".into()]), "nonincreasing");
        with("VFLAT", Some(vec![" VFLAT 0 0".into(), " VFLAT 10 0".into()]), "flat");
        with("VONE", Some(vec![" VONE 0 0".into()]), "one point");
        with("VSHORT", Some(vec![" VSHORT 0 0".into(), " VSHORT 1 10".into()]), "short");
    }
    // curves (error 230, and 227/228/231 through their users)
    for cid in &curve_ids {
        let pts: Vec<&(usize, Vec<String>)> = curves.iter().filter(|(_, t)| &t[0] == cid).collect();
        if pts.len() >= 2 {
            let mut m = ls.clone();
            let mut t = pts[1].1.clone();
            t[1] = pts[0].1[1].clone(); // x1 = x0
            m[pts[1].0] = format!(" {}", t.join(" "));
            out.push((format!("{name}:{cid}:x repeated"), m));
            let mut m = ls.clone();
            let (a, b) = (pts[0].1.clone(), pts[1].1.clone());
            let mut ta = a.clone();
            let mut tb = b.clone();
            ta[2] = b[2].clone(); // swap the y values of the first two points
            tb[2] = a[2].clone();
            m[pts[0].0] = format!(" {}", ta.join(" "));
            m[pts[1].0] = format!(" {}", tb.join(" "));
            out.push((format!("{name}:{cid}:y swapped"), m));
            // one point only (a GPV curve needs two)
            let mut m = ls.clone();
            for p in pts.iter().skip(1).rev() {
                m.remove(p.0);
            }
            out.push((format!("{name}:{cid}:one point"), m));
        }
    }
    // pumps (errors 226, 227)
    for (i, t) in data(&ls, "[PUMPS]") {
        for (what, params, extra) in [
            ("no curve", vec![], vec![]),
            ("1-point zero head", vec!["HEAD".to_string(), "PZ".into()], vec![" PZ 100 0".to_string()]),
            ("1-point zero flow", vec!["HEAD".to_string(), "PQ".into()], vec![" PQ 0 100".to_string()]),
            (
                "3-point rising",
                vec!["HEAD".to_string(), "P3".into()],
                vec![" P3 0 100".to_string(), " P3 50 120".into(), " P3 100 50".into()],
            ),
            (
                "3-point too steep",
                vec!["HEAD".to_string(), "PS".into()],
                vec![" PS 0 100".to_string(), " PS 50 99.9999999".into(), " PS 100 0".into()],
            ),
            (
                "multi-point rising",
                vec!["HEAD".to_string(), "PM".into()],
                vec![" PM 0 100".to_string(), " PM 50 90".into(), " PM 100 95".into(), " PM 150 10".into()],
            ),
        ] {
            let mut m = ls.clone();
            let mut tt: Vec<String> = t.iter().take(3).cloned().collect();
            tt.extend(params);
            m[i] = format!(" {}", tt.join(" "));
            if !extra.is_empty() {
                add_to(&mut m, "[CURVES]", &extra);
            }
            out.push((format!("{name}:{}:{what}", t[0]), m));
        }
    }
    out
}

/// Two mutations at once, from different groups, so that messages of
/// several validate functions come out in EPANET's order.
fn pairs(name: &str, src: &str, single: &[(String, Vec<String>)]) -> Vec<(String, Vec<String>)> {
    let ls = lines(src);
    let mut out = vec![];
    let tank = single.iter().find(|(n, _)| n.contains("init>max"));
    let pump = single.iter().find(|(n, _)| n.contains("multi-point rising"));
    let curve = single.iter().find(|(n, _)| n.ends_with("x repeated"));
    let combine = |a: &Vec<String>, b: &Vec<String>| -> Option<Vec<String>> {
        // apply b's changed lines onto a (same length only: plain edits)
        (a.len() == ls.len() && b.len() == ls.len())
            .then(|| (0..ls.len()).map(|i| if b[i] != ls[i] { b[i].clone() } else { a[i].clone() }).collect())
    };
    for (x, y) in [(tank, curve), (tank, pump), (curve, pump)] {
        if let (Some((nx, a)), Some((ny, b))) = (x, y)
            && let Some(m) = combine(a, b)
        {
            out.push((format!("{name}: {nx} + {ny}"), m));
        }
    }
    out
}

fn run(cmd: &mut Command) -> bool {
    cmd.current_dir(root()).output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn validate_report_lines_equal_epanets() {
    let r = root();
    let oracle = r.join("oracle/build/epanet-oracle");
    let mut files: Vec<PathBuf> = vec![];
    for dir in ["corpus/networks", "corpus/networks/features"] {
        let mut v: Vec<PathBuf> = std::fs::read_dir(r.join(dir))
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "inp"))
            .collect();
        v.sort();
        files.extend(v);
    }
    let mut cases: Vec<(String, String)> = vec![];
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let single = mutations(&name, &src);
        let both = pairs(&name, &src, &single);
        for (n, ls) in single.into_iter().chain(both) {
            cases.push((n, ls.join("\n") + "\n"));
        }
    }
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("validate_report");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(vec![]);
    let codes: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());
    let compared = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some((name, text)) = cases.get(k) else { break };
                    let inp = tmp.join(format!("v{k}.inp"));
                    std::fs::write(&inp, text).unwrap();
                    let prefix = tmp.join(format!("v{k}.ref"));
                    let rpt = tmp.join(format!("v{k}.rpt"));
                    let set = ["--set", "DURATION=0"];
                    let ok_o = run(Command::new(&oracle)
                        .arg("--inp")
                        .arg(&inp)
                        .arg("--out")
                        .arg(tmp.join(format!("v{k}.ref.eor")))
                        .args(set)
                        .arg("--epanet-files")
                        .arg(&prefix));
                    if !ok_o {
                        continue; // EPANET crashed on this input
                    }
                    let ok_h = run(Command::new(env!("CARGO_BIN_EXE_hm"))
                        .arg("dump")
                        .arg("--inp")
                        .arg(&inp)
                        .arg("--out")
                        .arg(tmp.join(format!("v{k}.eor")))
                        .args(set)
                        .arg("--epanet-rpt")
                        .arg(&rpt));
                    let want = tmp.join(format!("v{k}.ref.rpt"));
                    let text = std::fs::read_to_string(&want).unwrap_or_default();
                    if text.contains("Error 110:") {
                        compared.fetch_add(1, Ordering::Relaxed);
                        let mut c = codes.lock().unwrap();
                        for l in text.lines() {
                            if let Some(rest) = l.trim_start().strip_prefix("Error ")
                                && !rest.starts_with("110")
                            {
                                *c.entry(rest[..3].to_string()).or_default() += 1;
                            }
                        }
                    }
                    let st = if ok_h { compare_report(&rpt, &want) } else { Status::Failed("hm failed".into()) };
                    if st != Status::Match {
                        failures.lock().unwrap().push(format!("{name}: {st}"));
                    }
                    for f in [&inp, &rpt, &want] {
                        let _ = std::fs::remove_file(f);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    let codes = codes.into_inner().unwrap();
    let compared = compared.into_inner();
    eprintln!("{} mutations, {compared} with error 110; validate messages by code: {codes:?}", cases.len());
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(failures.is_empty(), "{} reports differ:\n{}", failures.len(), failures.join("\n"));
    for code in ["225", "226", "227", "228", "230", "231"] {
        assert!(codes.get(code).copied().unwrap_or(0) > 0, "no mutation reached error {code}");
    }
    assert!(compared >= 200, "only {compared} mutations reached error 110");
}
