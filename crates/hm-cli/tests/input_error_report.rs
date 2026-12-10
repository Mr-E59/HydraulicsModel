//! Input-error report lines: for inputs with errors, `ImportError::report_lines`
//! must be exactly what EPANET's `readdata` writes to its report file (one
//! message per error, each followed by the echoed input line; rule errors add
//! `ruleerrmsg`'s two lines).
//!
//! The inputs are corpus networks mutated in a fixed, deterministic list of
//! ways: bad numbers, unknown IDs and keywords, too few or too many tokens,
//! deleted and duplicated lines in every section, plus hand-written cases
//! (bad section headers, over-long lines and tokens, rule clauses out of
//! place, every option and time keyword with a bad value, files with many
//! errors). Each one goes through the oracle (`--epanet-files`, which makes
//! EPANET write its own `.rpt`); the part of the report between the logo and
//! the final "Error 200" line must equal the `writeline` output of hm's
//! report lines, byte for byte. Mutations for which the oracle does not
//! report error 200 are skipped (hm must then not report 200 either).
//!
//! Set `HM_INPUT_ERROR_DUMP=<dir>` to also write every input that was
//! compared into `<dir>` (to measure the oracle's coverage of `setError`).
//!
//! Needs `tools/setup.sh` (oracle built, corpus fetched).

use hm_core::{Mode, ModelSource};
use hm_inp::InpSource;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// What `errmsg(pr, 200)` writes at the end of the report.
const END: &[u8] = b"\n  Error 200: one or more errors in input file";

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    h.get(from..)?.windows(n.len()).position(|w| w == n).map(|k| k + from)
}

/// The report text after the logo block, without the final "Error 200"
/// line if there is one (`[REPORT] MESSAGES NO` suppresses it). The logo is
/// the "Page 1" line, then `writeline` of LOGO1..LOGO6 and "".
fn oracle_error_text(rpt: &[u8]) -> Vec<u8> {
    let v = find(rpt, b"Version ", 0).expect("logo version line");
    let stars = find(rpt, b"\n  ***", v).expect("logo LOGO6");
    let empty = find(rpt, b"\n  ", stars + 3).expect("logo empty line");
    let start = empty + 3;
    let end = if rpt.ends_with(END) { rpt.len() - END.len() } else { rpt.len() };
    rpt[start..end].to_vec()
}

/// `writeline` output of hm's report lines and the messages flag, if hm
/// reports error 200.
fn hm_error_text(input: &[u8]) -> Option<(Vec<u8>, bool)> {
    let e = InpSource::new(Mode::D0).load(input).err()?;
    if e.code != 200 {
        return None;
    }
    let mut out = vec![];
    for l in &e.report_lines {
        out.extend_from_slice(b"\n  ");
        out.extend_from_slice(l);
    }
    Some((out, e.messages))
}

/// One input to check.
struct Case {
    name: String,
    bytes: Vec<u8>,
}

/// Run the oracle on `bytes`; returns the report file and EPANET's
/// `EN_open` code (from the model dump), or None if EPANET
/// crashed (e.g. a `[SOURCES]` line "J1 MASS" makes `sourcedata` read the
/// missing token 2 through a NULL pointer). `--level model` stops after
/// `EN_open` (and the JSON model dump) instead of running the simulation,
/// which an input without errors would otherwise do.
fn oracle_report(oracle: &Path, dir: &Path, k: usize, bytes: &[u8]) -> Option<(Vec<u8>, i64)> {
    let inp = dir.join(format!("m{k}.inp"));
    let prefix = dir.join(format!("m{k}"));
    std::fs::write(&inp, bytes).unwrap();
    let o = Command::new(oracle)
        .arg("--inp")
        .arg(&inp)
        .arg("--out")
        .arg(dir.join(format!("m{k}.json")))
        .args(["--level", "model", "--epanet-files"])
        .arg(&prefix)
        .output()
        .unwrap();
    let rpt_path = prefix.with_extension("rpt");
    let rpt = std::fs::read(&rpt_path);
    let json = std::fs::read(dir.join(format!("m{k}.json"))).unwrap_or_default();
    for ext in ["inp", "json", "rpt", "out"] {
        let _ = std::fs::remove_file(prefix.with_extension(ext));
    }
    o.status.code()?; // None: killed by a signal
    let rpt = rpt.unwrap_or_else(|e| {
        panic!("{}: {e}; oracle stderr: {}", rpt_path.display(), String::from_utf8_lossy(&o.stderr))
    });
    // "open_error":N in the model dump
    let key = b"\"open_error\":";
    let at = find(&json, key, 0).map(|i| i + key.len());
    let code = at.map_or(0, |i| {
        let digits: Vec<u8> = json[i..].iter().take_while(|c| c.is_ascii_digit()).copied().collect();
        String::from_utf8_lossy(&digits).parse().unwrap_or(0)
    });
    Some((rpt, code))
}

// ------------------------------------------------------------ mutations

/// Lines of a file, each with its '\n'.
fn lines(b: &[u8]) -> Vec<&[u8]> {
    b.split_inclusive(|&c| c == b'\n').collect()
}

/// Whitespace tokens of a line before any ';' comment.
fn tokens(line: &[u8]) -> Vec<String> {
    let line = line.split(|&c| c == b';').next().unwrap();
    String::from_utf8_lossy(line).split_ascii_whitespace().map(str::to_owned).collect()
}

/// Upper-cased section name of a header token, e.g. "[PIPES]".
fn header(line: &[u8]) -> Option<String> {
    let t = tokens(line);
    let t0 = t.first()?;
    t0.starts_with('[').then(|| t0.to_ascii_uppercase())
}

/// Sections whose lines start with a keyword: one line per keyword is
/// mutated.
const KEYWORD_SECTIONS: [&str; 7] =
    ["[OPTIONS]", "[TIMES]", "[REPORT]", "[ENERGY]", "[REACTIONS]", "[TAGS]", "[RULES]"];

/// What makes two data lines of a section different kinds of line.
fn signature(sect: &str, t: &[String]) -> String {
    let up = |i: usize| t.get(i).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
    match sect {
        s if KEYWORD_SECTIONS.contains(&s) => format!("{} {} {}", up(0), up(1), t.len()),
        "[VALVES]" => format!("{} {}", up(4), t.len()),
        "[PUMPS]" => format!("{} {}", up(3), t.len()),
        "[SOURCES]" => format!("{} {}", up(1), t.len()),
        "[CONTROLS]" | "[STATUS]" | "[MIXING]" => format!("{} {} {}", up(2), up(4), t.len()),
        _ => t.len().to_string(),
    }
}

/// Token replacements tried at every position.
const BAD_TOKENS: [&str; 7] = ["abc", "-1", "0", "1e999", "0x10", "*", "99:99"];

/// Line-level mutations of one data line: (description, new line or None
/// to delete it, or the line twice).
fn line_mutations(t: &[String]) -> Vec<(String, Vec<Vec<u8>>)> {
    let join = |v: &[String]| -> Vec<u8> {
        let mut s = String::from(" ");
        s.push_str(&v.join("  "));
        s.push('\n');
        s.into_bytes()
    };
    let mut out = vec![];
    for i in 0..t.len() {
        for bad in BAD_TOKENS {
            let mut v = t.to_vec();
            v[i] = bad.into();
            out.push((format!("tok{i}={bad}"), vec![join(&v)]));
        }
    }
    for k in 1..t.len() {
        out.push((format!("keep{k}"), vec![join(&t[..k])]));
    }
    let mut v = t.to_vec();
    v.push("XYZ".into());
    out.push(("extra".into(), vec![join(&v)]));
    v.push("1".into());
    out.push(("extra2".into(), vec![join(&v)]));
    out.push(("delete".into(), vec![]));
    out.push(("duplicate".into(), vec![join(t), join(t)]));
    // An ID longer than MAXID (31) characters.
    let mut v = t.to_vec();
    v[0] = format!("{}_0123456789012345678901234567890123", v[0]);
    out.push(("longid".into(), vec![join(&v)]));
    out
}

/// A copy of `base` with line `li` replaced by `new` (0, 1 or 2 lines).
fn replaced(base: &[&[u8]], li: usize, new: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![];
    for (i, l) in base.iter().enumerate() {
        if i == li {
            for n in new {
                b.extend_from_slice(n);
            }
        } else {
            b.extend_from_slice(l);
        }
    }
    b
}

/// Generated mutations of the corpus networks. Each kind of mutation
/// (section, kind of line, mutation) is kept for at most two networks.
fn generated(bases: &[(String, Vec<u8>)], per_kind: usize) -> Vec<Case> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = vec![];
    for (name, bytes) in bases {
        let ls = lines(bytes);
        let mut sect = String::new();
        let mut sigs_done: HashSet<(String, String)> = HashSet::new();
        for (li, l) in ls.iter().enumerate() {
            if let Some(h) = header(l) {
                sect = h;
                if sect == "[END]" {
                    break;
                }
                continue;
            }
            let t = tokens(l);
            if t.is_empty() || sect.is_empty() || sect == "[TITLE]" {
                continue;
            }
            let sig = signature(&sect, &t);
            if !sigs_done.insert((sect.clone(), sig.clone())) {
                continue;
            }
            for (desc, new) in line_mutations(&t) {
                let kind = format!("{sect} {sig} {desc}");
                let n = seen.entry(kind).or_default();
                if *n >= per_kind {
                    continue;
                }
                *n += 1;
                out.push(Case { name: format!("{name}:{}:{sect}:{desc}", li + 1), bytes: replaced(&ls, li, &new) });
            }
        }
    }
    out
}

/// Insert `text` right after the header line of `sect` (or before [END]
/// when `sect` is "[END]").
fn insert_after(base: &[u8], sect: &str, text: &str) -> Vec<u8> {
    let ls = lines(base);
    let mut b = vec![];
    let mut done = false;
    for l in ls {
        if !done && sect == "[END]" && header(l).as_deref() == Some("[END]") {
            b.extend_from_slice(text.as_bytes());
            done = true;
        }
        b.extend_from_slice(l);
        if !done && header(l).as_deref() == Some(sect) {
            b.extend_from_slice(text.as_bytes());
            done = true;
        }
    }
    assert!(done, "no {sect} section");
    b
}

/// Hand-written mutations of the coverage network and Net1.
fn handwritten(cov: &[u8], net1: &[u8]) -> Vec<Case> {
    let mut out = vec![];
    let mut add = |name: String, bytes: Vec<u8>| out.push(Case { name, bytes });
    let long_token = "a".repeat(300);
    let long_num = "5".repeat(1100);
    let long_blank = format!(" J9 1 {}\n", " ".repeat(1100));
    let long_comment = format!(" J9 1 ;{}\n", "c".repeat(1100));
    let long_then_text = format!(" J9 1 {} x\n", " ".repeat(1100));
    // (section, text inserted after its header)
    let inserts: Vec<(&str, String)> = vec![
        // section headers
        ("[JUNCTIONS]", "[FOO]\n J99 1\n".into()),
        ("[JUNCTIONS]", "[J]\n".into()),
        ("[JUNCTIONS]", "[ JUNCTIONS]\n".into()),
        ("[JUNCTIONS]", "[]\n".into()),
        ("[JUNCTIONS]", "[JUNCTIONSXYZ]\n J98 1\n".into()),
        ("[JUNCTIONS]", "[junk] more tokens ; comment\n".into()),
        ("[END]", "[NOPE]\n".into()),
        // over-long lines
        ("[JUNCTIONS]", format!(" J97 1 {long_num}\n")),
        ("[JUNCTIONS]", long_blank.clone()),
        ("[JUNCTIONS]", long_comment.clone()),
        ("[JUNCTIONS]", long_then_text.clone()),
        ("[PIPES]", format!(" PX J1 J2 {long_num}\n")),
        ("[OPTIONS]", format!(" Trials {long_num}\n")),
        ("[RULES]", format!("RULE {long_num}\n")),
        ("[TITLE]", format!("title {long_num}\n")),
        ("[COORDINATES]", format!(" J1 1 {long_num}\n")),
        // long tokens: the message keeps 255 bytes
        ("[JUNCTIONS]", format!(" J96 {long_token}\n")),
        ("[PIPES]", format!(" PY J1 {long_token} 1 1 1\n")),
        ("[OPTIONS]", format!(" Units {long_token}\n")),
        ("[TIMES]", format!(" Statistic {long_token}\n")),
        // bytes the echo must keep
        ("[JUNCTIONS]", " J95\tabc\t\r\n".into()),
        ("[JUNCTIONS]", " J94 abc ; a comment\r\n".into()),
        ("[JUNCTIONS]", " \"J 93\" abc\n".into()),
        ("[JUNCTIONS]", " J92 \"1 2\"\n".into()),
        ("[JUNCTIONS]", " J91 1\0abc\n".into()),
        ("[JUNCTIONS]", " J90 \u{e9}\u{e8}\n".into()),
        ("[JUNCTIONS]", " J89 \x7f\n".into()),
        ("[PIPES]", " P\u{e9} J1 Jzz 1 1 1\n".into()),
        // pipes, pumps, valves
        ("[PIPES]", " PZ J1 J1 1 1 1\n".into()),
        ("[PIPES]", " PZ J1\n".into()),
        ("[PIPES]", " P1 J1 J2 1 1 1\n".into()),
        ("[PIPES]", " PZ J1 J2 1 1 1 0 Shut\n".into()),
        ("[PIPES]", " PZ J1 J2 1 1 1 CV OPEN\n".into()),
        ("[PUMPS]", " PUX J1 J2 HEAD\n".into()),
        ("[PUMPS]", " PUX J1 J2 POWER 5 SPEED\n".into()),
        ("[PUMPS]", " PUX J1 J2 FOO 5\n".into()),
        ("[PUMPS]", " PUX J1 J2 POWER 5 HEAD NOCURVE\n".into()),
        ("[PUMPS]", " PUX J1 J2 PATTERN NOPAT\n".into()),
        ("[PUMPS]", " PUX J1 J2 SPEED -1\n".into()),
        ("[VALVES]", " VX R1 J2 8 PRV 50\n".into()),
        ("[VALVES]", " VX J2 R1 8 PSV 50\n".into()),
        ("[VALVES]", " VX J1 J4 8 PRV 50\n".into()),
        ("[VALVES]", " VX J5 J4 8 PSV 20\n".into()),
        ("[VALVES]", " VX J2 J5 8 FCV 20\n".into()),
        ("[VALVES]", " VX J2 J5 8 XYZ 20\n".into()),
        ("[VALVES]", " VX J2 J5 8 GPV NOCURVE\n".into()),
        ("[VALVES]", " VX J2 J5 8 PCV 50 0 NOCURVE\n".into()),
        ("[VALVES]", " VX J2 J5 -8 TCV 50\n".into()),
        ("[VALVES]", " VX J2 J5 8 TCV 50 -1\n".into()),
        ("[VALVES]", " VX J2 J5 8 TCV\n".into()),
        // tanks and reservoirs
        ("[TANKS]", " TX 80\n".into()),
        ("[TANKS]", " TX 80 1 2\n".into()),
        ("[TANKS]", " TX 80 1 2 3\n".into()),
        ("[TANKS]", " TX 80 1 2 3 4 5 NOCURVE\n".into()),
        ("[TANKS]", " TX 80 1 2 3 4 5 * MAYBE\n".into()),
        ("[TANKS]", " TX 80 -1 2 3 4\n".into()),
        ("[TANKS]", " TX\n".into()),
        ("[RESERVOIRS]", " RX 10 NOPAT\n".into()),
        ("[RESERVOIRS]", " RX abc NOPAT\n".into()),
        ("[RESERVOIRS]", " J1 10\n".into()),
        // demands, patterns, curves
        ("[DEMANDS]", " J1\n".into()),
        ("[DEMANDS]", " J1 abc NOPAT\n".into()),
        ("[DEMANDS]", " JX 1\n".into()),
        ("[DEMANDS]", " R1 1 NOPAT\n".into()),
        ("[DEMANDS]", " J1 1 NOPAT\n".into()),
        ("[PATTERNS]", " NOPAT 1 2\n".into()),
        ("[PATTERNS]", " PAT1\n".into()),
        ("[PATTERNS]", " PAT1 1 x 3\n".into()),
        ("[CURVES]", " NOCURVE 1 2\n".into()),
        ("[CURVES]", " PCURVE 1\n".into()),
        ("[CURVES]", " PCURVE x 1\n".into()),
        ("[CURVES]", " PCURVE 1 y\n".into()),
        ("[CURVES]", " PCURVE 1 2 PUMP extra\n".into()),
        // controls
        ("[CONTROLS]", " LINK P2 OPEN IF NODE T1\n".into()),
        ("[CONTROLS]", " LINK PX OPEN AT TIME 1\n".into()),
        ("[CONTROLS]", " LINK P3 OPEN AT TIME 1\n".into()),
        ("[CONTROLS]", " LINK V5 1.0 AT TIME 1\n".into()),
        ("[CONTROLS]", " LINK P2 abc AT TIME 1\n".into()),
        ("[CONTROLS]", " LINK P2 -1 AT TIME 1\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN AT TIME -1\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN AT TIME 1 XM\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN AT CLOCKTIME 13 PM\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN IF NODE TX ABOVE 1\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN IF NODE T1 NEAR 1\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN IF NODE T1 ABOVE x\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN IF NODE T1 ABOVE 1 DISABLED\n".into()),
        ("[CONTROLS]", " LINK P2 OPEN IF NODE T1 DISABLED\n".into()),
        // sources, emitters, leakage, quality, mixing, status, tags
        ("[SOURCES]", " JX MASS 1\n".into()),
        ("[SOURCES]", " J1 MASS x\n".into()),
        ("[SOURCES]", " J1 x\n".into()),
        ("[SOURCES]", " J1 1 NOPAT\n".into()),
        ("[SOURCES]", " J1 MASS 1 NOPAT\n".into()),
        ("[SOURCES]", " J1\n".into()),
        ("[EMITTERS]", " JX 1\n".into()),
        ("[EMITTERS]", " J1 x\n".into()),
        ("[EMITTERS]", " J1 -1\n".into()),
        ("[EMITTERS]", " R1 x\n".into()),
        ("[LEAKAGE]", " PX 1 1\n".into()),
        ("[LEAKAGE]", " P2 x 1\n".into()),
        ("[LEAKAGE]", " P2 -1 1\n".into()),
        ("[LEAKAGE]", " P2 1 x\n".into()),
        ("[LEAKAGE]", " P2 1 -1\n".into()),
        ("[LEAKAGE]", " PU1 x x\n".into()),
        ("[LEAKAGE]", " P2 1\n".into()),
        ("[QUALITY]", " JX 1\n".into()),
        ("[QUALITY]", " J1 x\n".into()),
        ("[QUALITY]", " J1 -1\n".into()),
        ("[QUALITY]", " J1 J2 x\n".into()),
        ("[QUALITY]", " J1 J2 -1\n".into()),
        ("[MIXING]", " TX MIXED\n".into()),
        ("[MIXING]", " T1 STIRRED\n".into()),
        ("[MIXING]", " T2 2COMP x\n".into()),
        ("[MIXING]", " J1 STIRRED\n".into()),
        ("[STATUS]", " PX OPEN\n".into()),
        ("[STATUS]", " P3 OPEN\n".into()),
        ("[STATUS]", " V5 1.0\n".into()),
        ("[STATUS]", " P2 abc\n".into()),
        ("[STATUS]", " P2 -1\n".into()),
        ("[STATUS]", " P2\n".into()),
        ("[TAGS]", " NODE JX tag\n".into()),
        ("[TAGS]", " LINK PX tag\n".into()),
        ("[TAGS]", " NODE J1\n".into()),
        ("[TAGS]", " OTHER J1 tag\n".into()),
        // energy
        ("[ENERGY]", " Demand Charge x\n".into()),
        ("[ENERGY]", " Demand Charge -1\n".into()),
        ("[ENERGY]", " Pump PX Price 1\n".into()),
        ("[ENERGY]", " Pump P2 Price 1\n".into()),
        ("[ENERGY]", " Pump PU1 Price\n".into()),
        ("[ENERGY]", " Pump PU1 Price x\n".into()),
        ("[ENERGY]", " Pump PU1 Price -1\n".into()),
        ("[ENERGY]", " Pump PU1 Pattern NOPAT\n".into()),
        ("[ENERGY]", " Pump PU1 Efficiency NOCURVE\n".into()),
        ("[ENERGY]", " Pump PU1 Volume 1\n".into()),
        ("[ENERGY]", " Global Efficiency x\n".into()),
        ("[ENERGY]", " Global Efficiency 0\n".into()),
        ("[ENERGY]", " Global Price -1\n".into()),
        ("[ENERGY]", " Global Pattern NOPAT\n".into()),
        ("[ENERGY]", " Local Price 1\n".into()),
        ("[ENERGY]", " Global\n".into()),
        // reactions
        ("[REACTIONS]", " Order Bulk x\n".into()),
        ("[REACTIONS]", " Order Wall 2\n".into()),
        ("[REACTIONS]", " Order Pipe 1\n".into()),
        ("[REACTIONS]", " Global Bulk x\n".into()),
        ("[REACTIONS]", " Global Tank 1\n".into()),
        ("[REACTIONS]", " Roughness Correlation x\n".into()),
        ("[REACTIONS]", " Limiting Potential x\n".into()),
        ("[REACTIONS]", " Bulk P1 x\n".into()),
        ("[REACTIONS]", " Tank T1 x\n".into()),
        ("[REACTIONS]", " Pipe P1 1\n".into()),
        // report
        ("[REPORT]", " Page x\n".into()),
        ("[REPORT]", " Page 300\n".into()),
        ("[REPORT]", " Page -1\n".into()),
        ("[REPORT]", " Nodes J1 JX\n".into()),
        ("[REPORT]", " Links P1 PX\n".into()),
        ("[REPORT]", " Pressure Below x\n".into()),
        ("[REPORT]", " Pressure Near 1\n".into()),
        ("[REPORT]", " Pressure Below\n".into()),
        ("[REPORT]", " Flow Precision x\n".into()),
        ("[REPORT]", " Setting Yes\n".into()),
        ("[REPORT]", " Nothing Yes\n".into()),
        ("[REPORT]", " Status\n".into()),
        // times
        ("[TIMES]", " Duration x\n".into()),
        ("[TIMES]", " Duration -1\n".into()),
        ("[TIMES]", " Duration 1 XM\n".into()),
        ("[TIMES]", " Duration 1:30 XM\n".into()),
        ("[TIMES]", " Duration ::1:30:: XM:1\n".into()),
        ("[TIMES]", " Duration 25:99\n".into()),
        ("[TIMES]", " Duration 1e300\n".into()),
        ("[TIMES]", " Hydraulic Timestep x\n".into()),
        ("[TIMES]", " Pattern Foo 1\n".into()),
        ("[TIMES]", " Report Foo 1\n".into()),
        ("[TIMES]", " Start ClockTime 13 PM\n".into()),
        ("[TIMES]", " Statistic Mean\n".into()),
        ("[TIMES]", " Foo 1\n".into()),
        ("[TIMES]", " Duration\n".into()),
        // options
        ("[OPTIONS]", " Units XYZ\n".into()),
        ("[OPTIONS]", " Pressure XYZ\n".into()),
        ("[OPTIONS]", " Headloss XYZ\n".into()),
        ("[OPTIONS]", " Hydraulics XYZ file\n".into()),
        ("[OPTIONS]", " Quality Trace\n".into()),
        ("[OPTIONS]", " Quality Trace JX\n".into()),
        ("[OPTIONS]", " Unbalanced XYZ\n".into()),
        ("[OPTIONS]", " Demand Model XYZ\n".into()),
        ("[OPTIONS]", " Backflow Allowed Maybe\n".into()),
        ("[OPTIONS]", " Specific Gravity x\n".into()),
        ("[OPTIONS]", " Specific Gravity -1\n".into()),
        ("[OPTIONS]", " Specific Gravity 0\n".into()),
        ("[OPTIONS]", " Trials 0.5\n".into()),
        ("[OPTIONS]", " Trials 1e20\n".into()),
        ("[OPTIONS]", " Checkfreq 1e20\n".into()),
        ("[OPTIONS]", " Maxcheck 1e20\n".into()),
        ("[OPTIONS]", " RQtol 2\n".into()),
        ("[OPTIONS]", " Minimum Pressure 30\n".into()),
        ("[OPTIONS]", " Required Pressure 0\n".into()),
        ("[OPTIONS]", " Pressure Exponent 0\n".into()),
        ("[OPTIONS]", " Emitter Exponent 0\n".into()),
        ("[OPTIONS]", " Viscosity 0\n".into()),
        ("[OPTIONS]", " Foo 1\n".into()),
        ("[OPTIONS]", " Foo\n".into()),
        ("[OPTIONS]", " Damplimit -1\n".into()),
        // rules
        ("[RULES]", "IF TANK T1 LEVEL ABOVE 20\n".into()),
        ("[RULES]", "THEN PUMP PU1 STATUS IS CLOSED\n".into()),
        ("[RULES]", "WHEN TANK T1 LEVEL ABOVE 20\n".into()),
        ("[RULES]", "RULE\nIF TANK T1 LEVEL ABOVE 20\n".into()),
        ("[RULES]", "RULE a b\nIF TANK T1 LEVEL ABOVE 20\n".into()),
        ("[RULES]", "RULE Rule_with_a_label_longer_than_31_characters\nTHEN PUMP PU1 STATUS IS CLOSED\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE\n".into()),
        ("[RULES]", "RULE X\nIF TANK TX LEVEL ABOVE 20\n".into()),
        ("[RULES]", "RULE X\nIF LINK PX FLOW ABOVE 20\n".into()),
        ("[RULES]", "RULE X\nIF LINK P1 LEVEL ABOVE 20\n".into()),
        ("[RULES]", "RULE X\nIF SYSTEM TIME > :1:2:3:4 PM\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 FLOW ABOVE 20\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL NEAR 20\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE x\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL IS OPEN\n".into()),
        ("[RULES]", "RULE X\nIF JUNCTION J1 FILLTIME > 2\n".into()),
        ("[RULES]", "RULE X\nIF SYSTEM TIME > x\n".into()),
        ("[RULES]", "RULE X\nIF SYSTEM LEVEL > 2\n".into()),
        ("[RULES]", "RULE X\nIF THING T1 LEVEL > 2\n".into()),
        ("[RULES]", "RULE X\nIF SYSTEM CLOCKTIME > 25 PM\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PX STATUS IS CLOSED\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PIPE P3 STATUS IS CLOSED\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 SETTING IS -1\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 SETTING IS x\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN VALVE V5 SETTING IS 2\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 STATUS\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nELSE PUMP PU1 STATUS IS OPEN\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 STATUS IS OPEN\nPRIORITY x\n".into()),
        ("[RULES]", "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 STATUS IS OPEN\nPRIORITY\n".into()),
        (
            "[RULES]",
            "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 STATUS IS OPEN\nOR TANK T1 LEVEL ABOVE 20\n".into(),
        ),
        (
            "[RULES]",
            "RULE X\nIF TANK T1 LEVEL ABOVE 20\nTHEN PUMP PU1 STATUS IS OPEN\nDISABLED\nTHEN PUMP PU1 STATUS IS OPEN\n"
                .into(),
        ),
        ("[RULES]", "RULE X\nDISABLED\n".into()),
        ("[RULES]", "PRIORITY 1\n".into()),
        (
            "[RULES]",
            "RULE X\nIF TANK T1 LEVEL ABOVE x\nTHEN PUMP PU1 STATUS IS OPEN\nRULE Y\nIF TANK T1 LEVEL ABOVE y\n".into(),
        ),
        ("[RULES]", "RULE X\nIF \"TANK\" T1 LEVEL ABOVE x ; comment\r\n".into()),
        ("[RULES]", "RULE X\nIF\tTANK  T1\tLEVEL ABOVE x\n".into()),
        ("[RULES]", "RULE \u{e9}t\u{e9}\nIF TANK T1 LEVEL ABOVE x\n".into()),
        ("[END]", "[RULES]\nRULE 1\nIF TANK T1 LEVEL ABOVE x\n".into()),
        ("[END]", "[RULES]\nRULE 2\nIF TANK T1 LEVEL ABOVE x\n".into()),
        ("[END]", "[RULES]\nTHEN PUMP PU1 STATUS IS OPEN\n".into()),
        ("[END]", "[RULES]\nPRIORITY 3\n".into()),
        (
            "[END]",
            "[RULES]\nRULE 4\nIF TANK T1 LEVEL ABOVE 1\nTHEN PUMP PU1 STATUS IS OPEN\nIF TANK T1 LEVEL ABOVE 1\n"
                .into(),
        ),
    ];
    for (k, (sect, text)) in inserts.iter().enumerate() {
        add(format!("coverage+{k}:{sect}"), insert_after(cov, sect, text));
    }
    // Text before the first section is ignored; a line too long there is
    // not reported (sect < 0).
    let mut b = format!("junk before {long_num}\n").into_bytes();
    b.extend_from_slice(cov);
    b.extend_from_slice(b"\n[JUNCTIONS]\n J1 1\n");
    add("coverage:prefix".into(), b);
    // Text after [END] is not read.
    let mut b = insert_after(cov, "[JUNCTIONS]", " J88 x\n");
    b.extend_from_slice(b"[JUNCTIONS]\n J87 x\n");
    add("coverage:after-end".into(), b);
    // No [END]; the last line has no newline.
    let cut = find(cov, b"[END]", 0).unwrap();
    let mut b = cov[..cut].to_vec();
    b.extend_from_slice(b"[JUNCTIONS]\n J86 x");
    add("coverage:no-end-no-newline".into(), b);
    let mut b = cov[..cut].to_vec();
    b.extend_from_slice(b"[JUNCTIONS]\n J85 \"x");
    add("coverage:no-end-quote".into(), b);
    let mut b = cov[..cut].to_vec();
    b.extend_from_slice(format!("[JUNCTIONS]\n J84 {long_num}").as_bytes());
    add("coverage:no-end-long".into(), b);
    // Exactly at the line length limit: fgets(line, 1024) keeps 1023 bytes.
    for n in [1020usize, 1021, 1022, 1023, 1024, 1025] {
        let body = format!(" J83 {}", "7".repeat(n - 5));
        assert_eq!(body.len(), n);
        add(format!("coverage:len{n}"), insert_after(cov, "[JUNCTIONS]", &format!("{body}\n")));
        add(format!("coverage:len{n}crlf"), insert_after(cov, "[JUNCTIONS]", &format!("{body}\r\n")));
        let b = format!(" J83 x{}", " ".repeat(n - 6));
        add(format!("coverage:len{n}blank"), insert_after(cov, "[JUNCTIONS]", &format!("{b}\n")));
    }
    // CRLF everywhere, and many errors in one file (order of the messages).
    let crlf: Vec<u8> = cov.iter().flat_map(|&c| if c == b'\n' { vec![b'\r', b'\n'] } else { vec![c] }).collect();
    add("coverage:crlf-bad".into(), insert_after(&crlf, "[PIPES]", " PX J1 JX 1 1 1\r\n"));
    let mut b = cov.to_vec();
    for (sect, text) in inserts.iter().filter(|(s, _)| *s != "[END]").step_by(3) {
        b = insert_after(&b, sect, text);
    }
    add("coverage:many".into(), b);
    // Net1 with a junction removed: every reference to it is an error.
    let ls = lines(net1);
    let li = ls.iter().position(|l| tokens(l).first().map(String::as_str) == Some("10")).unwrap();
    add("net1:no-node-10".into(), replaced(&ls, li, &[]));
    out
}

#[test]
fn input_error_report_lines_equal_epanets() {
    let r = root();
    let oracle = r.join("oracle/build/epanet-oracle");
    assert!(oracle.exists(), "run tools/setup.sh first");
    let nets = r.join("corpus/networks");
    let mut bases: Vec<(String, Vec<u8>)> = vec![];
    for dir in [nets.clone(), nets.join("features")] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "inp"))
            .collect();
        files.sort();
        for f in files {
            let name = f.strip_prefix(&nets).unwrap().display().to_string();
            bases.push((name, std::fs::read(&f).unwrap()));
        }
    }
    // The coverage network first: it has every section.
    bases.sort_by_key(|(n, _)| (n != "coverage_all_sections.inp", n.clone()));
    let cov = bases[0].1.clone();
    let net1 = std::fs::read(nets.join("Net1.inp")).unwrap();

    let mut cases = generated(&bases, 2);
    cases.extend(handwritten(&cov, &net1));
    // The big networks, if fetched: the raw EXNET case as it is, and one
    // mutation of each kind of line.
    let ext = nets.join("ext");
    if ext.join("EXNET.inp").exists() {
        cases.push(Case { name: "exnet_raw".into(), bytes: std::fs::read(ext.join("EXNET.inp")).unwrap() });
        let big: Vec<(String, Vec<u8>)> = ["L-TOWN.inp", "EXNET_fixed.inp"]
            .iter()
            .map(|n| (format!("ext/{n}"), std::fs::read(ext.join(n)).unwrap()))
            .collect();
        let mut g = generated(&big, 1);
        // Keep a sample: every 7th mutation.
        g = g.into_iter().step_by(7).collect();
        cases.extend(g);
    }

    let dump = std::env::var_os("HM_INPUT_ERROR_DUMP").map(PathBuf::from);
    if let Some(d) = &dump {
        std::fs::create_dir_all(d).unwrap();
    }
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("input_error_report");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::<String>::new());
    // compared, skipped, page breaks, EPANET crashed
    let counts = Mutex::new((0usize, 0usize, 0usize, 0usize));
    let codes = Mutex::new(BTreeMap::<String, usize>::new());
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(c) = cases.get(k) else { break };
                    let Some((rpt, open_error)) = oracle_report(&oracle, &tmp, k, &c.bytes) else {
                        // EPANET crashed: nothing to compare (hm panics too).
                        counts.lock().unwrap().3 += 1;
                        continue;
                    };
                    let ours = hm_error_text(&c.bytes);
                    if open_error != 200 {
                        counts.lock().unwrap().1 += 1;
                        if ours.is_some() {
                            failures.lock().unwrap().push(format!("{}: hm reports error 200, EPANET does not", c.name));
                        }
                        continue;
                    }
                    // the final "Error 200" line only when messages are on
                    if let Some((_, messages)) = &ours
                        && rpt.ends_with(END) != *messages
                    {
                        failures.lock().unwrap().push(format!(
                            "{}: messages flag {messages}, but EPANET {} the Error 200 line",
                            c.name,
                            if rpt.ends_with(END) { "writes" } else { "omits" }
                        ));
                        continue;
                    }
                    let theirs = oracle_error_text(&rpt);
                    if theirs.contains(&b'\x0c') {
                        // A [REPORT] PAGESIZE made EPANET start a new page
                        // between the lines (not part of writeline's text).
                        counts.lock().unwrap().2 += 1;
                        continue;
                    }
                    counts.lock().unwrap().0 += 1;
                    if let Some(d) = &dump {
                        std::fs::write(d.join(format!("m{k}.inp")), &c.bytes).unwrap();
                    }
                    {
                        let mut cm = codes.lock().unwrap();
                        for l in theirs.split(|&b| b == b'\n') {
                            if let Some(rest) =
                                l.strip_prefix(b"  Error ").or_else(|| l.strip_prefix(b"  Input Error "))
                            {
                                let code = String::from_utf8_lossy(&rest[..3]).into_owned();
                                *cm.entry(code).or_default() += 1;
                            }
                        }
                    }
                    match ours {
                        None => {
                            failures.lock().unwrap().push(format!("{}: EPANET reports error 200, hm does not", c.name))
                        }
                        Some((o, _)) if o != theirs => {
                            let a = String::from_utf8_lossy(&theirs);
                            let b = String::from_utf8_lossy(&o);
                            let i = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
                            let from = i.saturating_sub(120);
                            let ctx =
                                |t: &str| t.chars().skip(from).take(240).collect::<String>().escape_debug().to_string();
                            failures.lock().unwrap().push(format!(
                                "{}: report lines differ at char {i}\n  EPANET: {}\n  hm:     {}",
                                c.name,
                                ctx(&a),
                                ctx(&b)
                            ));
                        }
                        Some(_) => {}
                    }
                }
            });
        }
    });
    let (compared, skipped, paged, crashed) = *counts.lock().unwrap();
    let failures = failures.into_inner().unwrap();
    eprintln!(
        "{} inputs: {compared} compared, {skipped} without error 200, {paged} with page breaks, \
         {crashed} crash EPANET; messages by code: {:?}",
        cases.len(),
        codes.lock().unwrap()
    );
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(failures.is_empty(), "{} of {compared} differ:\n{}", failures.len(), failures.join("\n"));
    assert!(compared >= 500, "only {compared} inputs with error 200");
    assert_eq!(paged, 0, "page breaks in the error lines");
}
