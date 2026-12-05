//! The `hm` command.
//!
//! ```text
//! hm dump  --inp FILE --out FILE [--case NAME] [--input-sha256 HEX] [--set KEY=VALUE]...
//!          [--mode D0|portable] [--level hashes|full] [--from-step N] [--to-step N]
//! hm check [--tier quick|full] [--only NAME,...] [--root DIR] [--manifest FILE]
//!          [--baseline FILE] [--update-baseline]
//! hm model-dump --inp FILE --out FILE [--case NAME] [--set KEY=VALUE]... [--mode D0|portable]
//! hm version
//! ```
//!
//! `hm dump` takes the same options as `epanet-oracle`, so the two dumps of a
//! case can be compared with `oracle-diff diff`.
//!
//! Exit codes: 0 = success; 1 = usage error, or `check` found a regression
//! or failure; 2 = runtime error; 3 = the engine cannot run this yet.

use hm_cli::check::{self, CheckOptions, Status};
use hm_cli::dump::{DumpOptions, write_dump};
use hm_cli::model_dump::{ModelDumpInfo, model_dump};
use hm_cli::{engine, platform};
use hm_core::Mode;
use hm_oracle_format::Level;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::BufWriter;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  hm dump  --inp FILE --out FILE [--case NAME] [--input-sha256 HEX] [--set KEY=VALUE]...
           [--mode D0|portable] [--level hashes|full] [--from-step N] [--to-step N]
  hm check [--tier quick|full] [--only NAME,...] [--root DIR] [--manifest FILE]
           [--baseline FILE] [--update-baseline]
  hm model-dump --inp FILE --out FILE [--case NAME] [--set KEY=VALUE]... [--mode D0|portable]
  hm version";

enum Fail {
    Usage(String),
    Runtime(String),
    NotImplemented(String),
    CheckFailed,
}

fn value<'a>(args: &'a [String], i: &mut usize) -> Result<&'a str, Fail> {
    *i += 1;
    args.get(*i).map(String::as_str).ok_or_else(|| Fail::Usage(format!("{} needs a value", args[*i - 1])))
}

fn int(s: &str, what: &str) -> Result<i32, Fail> {
    s.parse().map_err(|_| Fail::Usage(format!("{what}: not an integer: {s}")))
}

fn cmd_dump(args: &[String]) -> Result<(), Fail> {
    let mut inp = None;
    let mut out = None;
    let mut sha = None;
    let mut o = DumpOptions { mode: Mode::D0.name().into(), to_step: -1, ..Default::default() };
    let mut mode = Mode::D0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--inp" => inp = Some(value(args, &mut i)?.to_string()),
            "--out" => out = Some(PathBuf::from(value(args, &mut i)?)),
            "--case" => o.case = value(args, &mut i)?.to_string(),
            "--input-sha256" => sha = Some(value(args, &mut i)?.to_string()),
            "--set" => o.settings.push(engine::parse_setting(value(args, &mut i)?).map_err(Fail::Usage)?),
            "--mode" => {
                let v = value(args, &mut i)?;
                mode = Mode::parse(v).ok_or_else(|| Fail::Usage(format!("unknown mode {v}")))?;
            }
            "--level" => {
                let v = value(args, &mut i)?;
                o.level = match Level::parse(v) {
                    Some(Level::Iter) => {
                        return Err(Fail::NotImplemented(
                            "--level iter needs the solver's iteration hook (milestone M4)".into(),
                        ));
                    }
                    Some(l) => l,
                    None => return Err(Fail::Usage(format!("unknown level {v}"))),
                };
            }
            "--from-step" => o.from_step = int(value(args, &mut i)?, "--from-step")?,
            "--to-step" => o.to_step = int(value(args, &mut i)?, "--to-step")?,
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    let inp = inp.ok_or_else(|| Fail::Usage("--inp is required".into()))?;
    let out = out.ok_or_else(|| Fail::Usage("--out is required".into()))?;
    let input = fs::read(&inp).map_err(|e| Fail::Runtime(format!("{inp}: {e}")))?;
    o.input_sha256 = sha.unwrap_or_else(|| format!("{:x}", Sha256::digest(&input)));
    o.input = inp;
    o.mode = mode.name().into();
    if mode == Mode::D0 && !platform::is_reference_platform() {
        eprintln!(
            "warning: not the reference platform (x86-64 Linux, glibc 2.39; this is glibc {}): D0 results are not authoritative",
            platform::glibc_version()
        );
    }
    let mut src = engine::open(&input, &o.settings, mode).map_err(|u| Fail::NotImplemented(u.to_string()))?;
    let f = fs::File::create(&out).map_err(|e| Fail::Runtime(format!("{}: {e}", out.display())))?;
    let end = write_dump(src.as_mut(), &o, BufWriter::new(f)).map_err(|e| Fail::Runtime(e.to_string()))?;
    let name = if o.case.is_empty() { &o.input } else { &o.case };
    println!("{name}: {} steps, run hash {:016x}, last code {}", end.n_steps, end.run_hash, end.last_code);
    Ok(())
}

/// `hm model-dump`: the imported model as the `open` stage of the oracle's
/// `--level model` JSON (docs/MODEL_DUMP.md).
fn cmd_model_dump(args: &[String]) -> Result<(), Fail> {
    let mut inp = None;
    let mut out = None;
    let mut info = ModelDumpInfo::default();
    let mut mode = Mode::D0;
    let mut sha = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--inp" => inp = Some(value(args, &mut i)?.to_string()),
            "--out" => out = Some(PathBuf::from(value(args, &mut i)?)),
            "--case" => info.case = value(args, &mut i)?.to_string(),
            "--input-sha256" => sha = Some(value(args, &mut i)?.to_string()),
            "--set" => info.settings.push(engine::parse_setting(value(args, &mut i)?).map_err(Fail::Usage)?),
            "--mode" => {
                let v = value(args, &mut i)?;
                mode = Mode::parse(v).ok_or_else(|| Fail::Usage(format!("unknown mode {v}")))?;
            }
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    let inp = inp.ok_or_else(|| Fail::Usage("--inp is required".into()))?;
    let out = out.ok_or_else(|| Fail::Usage("--out is required".into()))?;
    let input = fs::read(&inp).map_err(|e| Fail::Runtime(format!("{inp}: {e}")))?;
    info.input_sha256 = sha.unwrap_or_else(|| format!("{:x}", Sha256::digest(&input)));
    info.input = inp;
    info.mode = mode.name().into();
    let opened = engine::import(&input, &info.settings, mode).map_err(|u| Fail::NotImplemented(u.to_string()))?;
    let mut s = model_dump(&opened, &info).to_string();
    s.push('\n');
    fs::write(&out, s).map_err(|e| Fail::Runtime(format!("{}: {e}", out.display())))?;
    let c = opened.codes;
    println!(
        "{}: open_error {}, setting_error {}, openh_error {}",
        info.input, c.open_error, c.setting_error, c.openh_error
    );
    Ok(())
}

fn cmd_check(args: &[String]) -> Result<(), Fail> {
    let mut o = CheckOptions::new(".");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tier" => {
                o.full_tier = match value(args, &mut i)? {
                    "quick" => false,
                    "full" => true,
                    v => return Err(Fail::Usage(format!("unknown tier {v}"))),
                }
            }
            "--only" => o.only = value(args, &mut i)?.split(',').map(str::to_string).collect(),
            "--root" => o.root = PathBuf::from(value(args, &mut i)?),
            "--manifest" => o.manifest = PathBuf::from(value(args, &mut i)?),
            "--baseline" => o.baseline = PathBuf::from(value(args, &mut i)?),
            "--update-baseline" => o.update_baseline = true,
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    if !o.root.join("corpus/cases.json").exists() {
        return Err(Fail::Usage("run from the repository root, or pass --root DIR".into()));
    }
    let tier = if o.full_tier { "full" } else { "quick" };
    if platform::is_reference_platform() {
        println!("hm check: {tier} tier, D0, reference platform (glibc {})", platform::glibc_version());
    } else {
        println!(
            "hm check: {tier} tier, D0. WARNING: not the reference platform (glibc {}); results are not authoritative",
            platform::glibc_version()
        );
    }
    let r = check::run(&o).map_err(Fail::Runtime)?;
    for c in &r.results {
        println!("{:<20} {:>8.2}s  {}", c.case, c.seconds, c.status);
    }
    let not_run = r.results.iter().filter(|c| matches!(c.status, Status::NotRun(_))).count();
    println!(
        "summary: {}/{} match, {} not run yet, {} regression(s)",
        r.matching(),
        r.results.len(),
        not_run,
        r.regressions.len()
    );
    for name in &r.regressions {
        println!("REGRESSION: {name} is in the D0 baseline ({}) and no longer matches", o.baseline.display());
    }
    if !r.unlisted_matches.is_empty() {
        println!(
            "UNLISTED: {} case(s) now match but are not in the D0 baseline ({}): {}. Run `hm check --update-baseline` and commit the baseline file.",
            r.unlisted_matches.len(),
            o.baseline.display(),
            r.unlisted_matches.join(", ")
        );
    }
    if !r.baseline_not_run.is_empty() {
        println!("note: baseline cases not in this run: {}", r.baseline_not_run.join(", "));
    }
    let report = o.root.join("results/check-hm.json");
    let mut s = serde_json::to_string_pretty(&check::report_json(&r, o.full_tier)).unwrap();
    s.push('\n');
    fs::write(&report, s).map_err(|e| Fail::Runtime(format!("{}: {e}", report.display())))?;
    if r.passed() {
        println!("PASS (no regressions, baseline up to date)");
        Ok(())
    } else {
        println!("FAIL");
        Err(Fail::CheckFailed)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or(&[]);
    let res = match args.first().map(String::as_str) {
        Some("dump") => cmd_dump(rest),
        Some("check") => cmd_check(rest),
        Some("model-dump") => cmd_model_dump(rest),
        Some("version") | Some("--version") => {
            println!(
                "hm {} ({}; targets EPANET {})",
                env!("CARGO_PKG_VERSION"),
                env!("HM_RUSTC_VERSION"),
                hm_core::EPANET_COMMIT
            );
            Ok(())
        }
        Some("help") | Some("--help") | Some("-h") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(Fail::Usage("no command".into())),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail::Usage(m)) => {
            eprintln!("error: {m}\n{USAGE}");
            ExitCode::from(1)
        }
        Err(Fail::CheckFailed) => ExitCode::from(1),
        Err(Fail::Runtime(m)) => {
            eprintln!("error: {m}");
            ExitCode::from(2)
        }
        Err(Fail::NotImplemented(m)) => {
            eprintln!("hm: {m}");
            ExitCode::from(3)
        }
    }
}
