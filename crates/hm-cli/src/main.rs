//! The `hm` command.
//!
//! ```text
//! hm dump  --inp FILE --out FILE [--case NAME] [--input-sha256 HEX] [--set KEY=VALUE]...
//!          [--mode D0|portable] [--level hashes|full] [--from-step N] [--to-step N]
//! hm check [--tier quick|full] [--only NAME,...] [--root DIR] [--manifest FILE]
//!          [--baseline FILE] [--update-baseline] [--resume] [--epanet-files]
//! hm model-dump --inp FILE --out FILE [--case NAME] [--set KEY=VALUE]... [--mode D0|portable]
//! hm run    --inp FILE --pause-at SECONDS --save FILE.hms [--set KEY=VALUE]... [--mode D0|portable]
//!           [--epanet-out FILE.out] [--epanet-rpt FILE.rpt]
//! hm resume --inp FILE --state FILE.hms --out FILE [dump options]
//! hm replay --inp FILE --commands LOG [--out FILE] [dump options]
//! hm bench  --inp FILE [--set KEY=VALUE]... [--mode D0|portable] [--observe record|display] [--slow-reader-us N] [--ring-slots N] [--units metric|model|internal]
//! hm version
//! ```
//!
//! M11: `dump`, `resume`, `run` and `replay` take `--commands LOG` (a
//! command log, docs/COMMANDS.md: each line is applied before the `run_h`
//! of its step, as `epanet-oracle --commands` applies it through EN_set*)
//! and `--command-codes FILE` (one EPANET code per command). `--observe`
//! records the run through an hm-stream subscription and checks that the
//! stream gives the dump's run hash. `hm replay` reruns a recorded session
//! and prints its run hash; `--out` is optional. A script may give `*` for
//! the step ("the first boundary at or after TIME"); `--log-out` writes the
//! commands as applied and recorded, `--resolved-out` every command tried,
//! both with their actual steps and times.
//!
//! ```text
//! hm version
//! ```
//!
//! `hm run` stops before the first step at or after `--pause-at` and saves
//! the complete state (docs/STATE_FORMAT.md). `hm resume` restores it and
//! writes the rest of the run as a dump whose end record covers the whole
//! run, so its run hash equals an uninterrupted run's. Give both the same
//! input and `--set` values: the blob refuses another model. With
//! `--epanet-out`/`--epanet-rpt`, `hm run` leaves EPANET's files as they
//! stand at the pause and `hm resume` (given the same paths) continues them.
//!
//! `hm dump` takes the same options as `epanet-oracle`, so the two dumps of a
//! case can be compared with `oracle-diff diff`.
//!
//! If the input asks for a water-quality analysis, the commands that run it
//! (`dump`, `run`, `resume`, `replay`, `bench`, `summary`) say once on
//! stderr that hm runs hydraulics only.
//!
//! Exit codes: 0 = success; 1 = usage error, or `check` found a regression
//! or failure; 2 = runtime error; 3 = the engine cannot run this yet.

use hm_cli::check::{self, CheckOptions, Status};
use hm_cli::dump::{
    Boundary, DumpError, DumpOptions, DumpSource, chain_ext_with, ext_extra, parse_chain_ext, write_dump_observed,
};
use hm_cli::epanet_files::{EpanetFiles, EpanetPaths};
use hm_cli::model_dump::{ModelDumpInfo, model_dump};
use hm_cli::{engine, platform};
use hm_core::Mode;
use hm_oracle_format::{ArrayData, Level, StepArray};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::BufWriter;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  hm dump  --inp FILE --out FILE [--case NAME] [--input-sha256 HEX] [--set KEY=VALUE]...
           [--mode D0|portable] [--level hashes|full] [--from-step N] [--to-step N]
           [--epanet-out FILE.out] [--epanet-rpt FILE.rpt]
  hm check [--tier quick|full] [--only NAME,...] [--root DIR] [--manifest FILE]
           [--baseline FILE] [--update-baseline] [--resume] [--epanet-files]
  hm model-dump --inp FILE --out FILE [--case NAME] [--set KEY=VALUE]... [--mode D0|portable]
  hm run    --inp FILE --pause-at SECONDS --save FILE.hms [--set KEY=VALUE]... [--mode D0|portable]
           [--epanet-out FILE.out] [--epanet-rpt FILE.rpt]
  hm resume --inp FILE --state FILE.hms --out FILE [--case NAME] [--input-sha256 HEX]
           [--set KEY=VALUE]... [--mode D0|portable] [--level hashes|full] [--from-step N] [--to-step N]
  hm replay --inp FILE --commands LOG [--out FILE] [dump options]
  hm bench  --inp FILE [--set KEY=VALUE]... [--mode D0|portable] [--observe record|display] [--slow-reader-us N] [--ring-slots N] [--units metric|model|internal]
  hm summary --inp FILE [--set KEY=VALUE]... [--commands LOG] [--mode D0|portable]
           [--units metric|model|internal] [--flow-units LPS|LPM|MLD|CMH|CMD|CMS]
  hm version
  dump, resume, run and replay also take --commands LOG [--command-codes FILE] [--observe]
    [--log-out FILE] (the applied commands, recorded) [--resolved-out FILE] (every command tried);
  check also takes --observe";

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

/// Warnings go to stderr: stdout holds results only.
fn warn(message: Option<String>) {
    if let Some(m) = message {
        eprintln!("warning: {m}");
    }
}

/// Open a case for a run, saying once if the input asks for a quality
/// analysis (hm runs hydraulics only).
fn open(input: &[u8], settings: &[(String, String)], mode: Mode) -> Result<Box<dyn DumpSource>, Fail> {
    let opened = engine::import(input, settings, mode).map_err(|u| Fail::NotImplemented(u.to_string()))?;
    warn(opened.quality_warning());
    Ok(engine::source(opened, mode))
}

fn cmd_dump(args: &[String], resume: bool, replay: bool) -> Result<(), Fail> {
    let mut state = None;
    let mut commands: Option<PathBuf> = None;
    let mut codes_out: Option<PathBuf> = None;
    let mut log_out: Option<PathBuf> = None;
    let mut resolved_out: Option<PathBuf> = None;
    let mut observe = false;
    let mut epanet_out: Option<PathBuf> = None;
    let mut epanet_rpt: Option<PathBuf> = None;
    let mut inp = None;
    let mut out = None;
    let mut sha = None;
    let mut o =
        DumpOptions { mode: Mode::D0.name().into(), to_step: -1, build: hm_cli::build_info(), ..Default::default() };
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
                o.level = Level::parse(v).ok_or_else(|| Fail::Usage(format!("unknown level {v}")))?;
            }
            "--from-step" => o.from_step = int(value(args, &mut i)?, "--from-step")?,
            "--to-step" => o.to_step = int(value(args, &mut i)?, "--to-step")?,
            "--state" if resume => state = Some(PathBuf::from(value(args, &mut i)?)),
            "--epanet-out" => epanet_out = Some(PathBuf::from(value(args, &mut i)?)),
            "--epanet-rpt" => epanet_rpt = Some(PathBuf::from(value(args, &mut i)?)),
            "--commands" => commands = Some(PathBuf::from(value(args, &mut i)?)),
            "--command-codes" => codes_out = Some(PathBuf::from(value(args, &mut i)?)),
            "--log-out" => log_out = Some(PathBuf::from(value(args, &mut i)?)),
            "--resolved-out" => resolved_out = Some(PathBuf::from(value(args, &mut i)?)),
            "--observe" => observe = true,
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    let inp = inp.ok_or_else(|| Fail::Usage("--inp is required".into()))?;
    if replay && commands.is_none() {
        return Err(Fail::Usage("--commands is required".into()));
    }
    let out = match out {
        Some(o) => Some(o),
        None if replay => None,
        None => return Err(Fail::Usage("--out is required".into())),
    };
    if resume && state.is_none() {
        return Err(Fail::Usage("--state is required".into()));
    }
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
    let mut src = open(&input, &o.settings, mode)?;
    if let Some(c) = &commands {
        let text = fs::read_to_string(c).map_err(|e| Fail::Runtime(format!("{}: {e}", c.display())))?;
        if src.codes().fatal().is_none() {
            src.set_commands(&text).map_err(Fail::Runtime)?;
        }
    }
    let mut ext = None;
    if let Some(state) = &state {
        let blob = fs::read(state).map_err(|e| Fail::Runtime(format!("{}: {e}", state.display())))?;
        let e = src.restore_state(&blob).map_err(|e| Fail::Runtime(format!("{}: {e}", state.display())))?;
        o.resume = Some(parse_chain_ext(&e).map_err(Fail::Runtime)?);
        ext = Some(e);
    }
    let f: Box<dyn std::io::Write> = match &out {
        Some(out) => Box::new(fs::File::create(out).map_err(|e| Fail::Runtime(format!("{}: {e}", out.display())))?),
        None => Box::new(std::io::sink()),
    };
    let recording = if observe && src.codes().fatal().is_none() {
        Some(hm_cli::observe::Recording::attach(src.as_mut(), o.resume).map_err(Fail::Runtime)?)
    } else {
        None
    };
    // EPANET's own output files, written as the run goes (M10)
    let paths = EpanetPaths { out: epanet_out.clone(), rpt: epanet_rpt.clone() };
    let mut files = match (paths.out.is_some() || paths.rpt.is_some(), &ext) {
        // continue the files the paused run wrote
        (true, Some(e)) => Some(EpanetFiles::resume(paths, src.as_mut(), ext_extra(e), mode).map_err(Fail::Runtime)?),
        (true, None) => Some(EpanetFiles::attach(paths, src.as_mut(), &input, &o.input, mode).map_err(Fail::Runtime)?),
        _ => None,
    };
    let end = match write_dump_observed(
        src.as_mut(),
        &o,
        BufWriter::new(f),
        &mut |_, _| Boundary::Continue,
        &mut |s, code| {
            if let Some(f) = files.as_mut() {
                f.solved(s, code)
            }
        },
    ) {
        Ok(end) => end,
        Err(DumpError::Unavailable(m)) => {
            // no partial dumps: a file without an end record is useless
            if let Some(out) = &out {
                let _ = fs::remove_file(out);
            }
            return Err(Fail::NotImplemented(m));
        }
        Err(e) => return Err(Fail::Runtime(e.to_string())),
    };
    if let Some(f) = files {
        f.finish(src.as_mut(), end.last_code).map_err(Fail::Runtime)?;
    }
    let name = if o.case.is_empty() { &o.input } else { &o.case };
    println!("{name}: {} steps, run hash {:016x}, last code {}", end.n_steps, end.run_hash, end.last_code);
    if commands.is_some() {
        let codes = src.command_codes().map_err(Fail::Runtime)?;
        let failed = codes.iter().filter(|&&c| c != 0).count();
        println!("commands: {} applied, {failed} refused", codes.len() - failed);
        if let Some(p) = &codes_out {
            let text: String = codes.iter().map(|c| format!("{c}\n")).collect();
            fs::write(p, text).map_err(|e| Fail::Runtime(format!("{}: {e}", p.display())))?;
        }
        // a run that cannot open applies nothing: its logs are the header alone
        let header = || hm_core::command::LOG_HEADER.to_string();
        if let Some((log, resolved)) = src.command_texts().or_else(|| Some((header(), header()))) {
            for (p, t) in [(&log_out, log), (&resolved_out, resolved)] {
                if let Some(p) = p {
                    fs::write(p, t).map_err(|e| Fail::Runtime(format!("{}: {e}", p.display())))?;
                }
            }
        }
    }
    if let Some(r) = recording {
        let rec = r.finish(src.as_mut()).map_err(Fail::Runtime)?;
        if rec.run_hash != end.run_hash || rec.steps != end.n_steps {
            return Err(Fail::Runtime(format!(
                "observer: the recorded stream gives run hash {:016x} over {} steps, the dump {:016x}",
                rec.run_hash, rec.steps, end.run_hash
            )));
        }
        println!("observe: the recorded stream gives the same run hash");
    }
    Ok(())
}

/// `hm run --pause-at T --save FILE`: run to the first step boundary at or
/// after time `T` and save the state there, with the dump's hash chain.
fn cmd_run(args: &[String]) -> Result<(), Fail> {
    let mut inp = None;
    let mut save = None;
    let mut pause_at = None;
    let mut paths = EpanetPaths::default();
    let mut commands: Option<PathBuf> = None;
    let mut o = DumpOptions { to_step: -1, build: hm_cli::build_info(), ..Default::default() };
    let mut mode = Mode::D0;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--inp" => inp = Some(value(args, &mut i)?.to_string()),
            "--save" => save = Some(PathBuf::from(value(args, &mut i)?)),
            "--epanet-out" => paths.out = Some(PathBuf::from(value(args, &mut i)?)),
            "--epanet-rpt" => paths.rpt = Some(PathBuf::from(value(args, &mut i)?)),
            "--commands" => commands = Some(PathBuf::from(value(args, &mut i)?)),
            "--pause-at" => {
                let v = value(args, &mut i)?;
                pause_at = Some(
                    v.parse::<i64>().map_err(|_| Fail::Usage(format!("--pause-at: not a number of seconds: {v}")))?,
                );
            }
            "--set" => o.settings.push(engine::parse_setting(value(args, &mut i)?).map_err(Fail::Usage)?),
            "--mode" => {
                let v = value(args, &mut i)?;
                mode = Mode::parse(v).ok_or_else(|| Fail::Usage(format!("unknown mode {v}")))?;
            }
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    let inp = inp.ok_or_else(|| Fail::Usage("--inp is required".into()))?;
    let save = save.ok_or_else(|| Fail::Usage("--save is required".into()))?;
    let pause_at = pause_at.ok_or_else(|| Fail::Usage("--pause-at is required".into()))?;
    let input = fs::read(&inp).map_err(|e| Fail::Runtime(format!("{inp}: {e}")))?;
    o.mode = mode.name().into();
    let mut src = open(&input, &o.settings, mode)?;
    if let Some(code) = src.codes().fatal() {
        return Err(Fail::Runtime(format!("{inp}: the run cannot start (EPANET error {code})")));
    }
    if let Some(c) = &commands {
        let text = fs::read_to_string(c).map_err(|e| Fail::Runtime(format!("{}: {e}", c.display())))?;
        src.set_commands(&text).map_err(Fail::Runtime)?;
    }
    o.input = inp.clone();
    // EPANET's files so far, left as they stand at the pause (M10)
    let files = if paths.out.is_some() || paths.rpt.is_some() {
        Some(EpanetFiles::attach(paths, src.as_mut(), &input, &inp, mode).map_err(Fail::Runtime)?)
    } else {
        None
    };
    let files = std::cell::RefCell::new(files);
    let mut saved = None;
    let mut files_err = None;
    write_dump_observed(
        src.as_mut(),
        &o,
        std::io::sink(),
        &mut |chain, src| {
            let ArrayData::I64(ints) = src.step_array(StepArray::IntScalars) else { unreachable!() };
            if ints[0] < pause_at {
                return Boundary::Continue;
            }
            let mut extra = vec![];
            if let Some(f) = files.borrow_mut().as_mut() {
                if let Err(e) = f.flush() {
                    files_err = Some(e);
                }
                extra = f.state_bytes();
            }
            saved = Some((chain.step, ints[0], src.save_state(&chain_ext_with(chain, &extra))));
            Boundary::Stop
        },
        &mut |s, code| {
            if let Some(f) = files.borrow_mut().as_mut() {
                f.solved(s, code)
            }
        },
    )
    .map_err(|e| match e {
        DumpError::Unavailable(m) => Fail::NotImplemented(m),
        e => Fail::Runtime(e.to_string()),
    })?;
    if let Some(e) = files_err {
        return Err(Fail::Runtime(e));
    }
    let Some((step, t, blob)) = saved else {
        return Err(Fail::Runtime(format!("the run ended before t = {pause_at} s; nothing saved")));
    };
    let blob = blob.ok_or_else(|| Fail::NotImplemented("this engine cannot save its state".into()))?;
    fs::write(&save, &blob).map_err(|e| Fail::Runtime(format!("{}: {e}", save.display())))?;
    println!("{inp}: paused before step {step} (t = {t} s); saved {} ({} bytes)", save.display(), blob.len());
    Ok(())
}

/// Peak resident set size of this process in kB (Linux `VmHWM`; 0
/// elsewhere).
fn peak_rss_kb() -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        })
        .unwrap_or(0)
}

/// `hm bench --inp FILE [--set K=V]... [--mode M]`: time a run as
/// `epanet-bench` times EPANET's (docs/BENCHMARKS.md): import, set-up
/// (`EN_openH` + `EN_initH`), the step loop; no dump, no files. Prints one
/// JSON object with the same keys.
fn cmd_bench(args: &[String]) -> Result<(), Fail> {
    let mut inp = None;
    let mut settings = vec![];
    let mut mode = Mode::D0;
    let mut observe: Option<hm_stream::Delivery> = None;
    let mut slow_us = 0u64;
    let mut ring_slots = 8usize;
    let mut units = hm_stream::Units::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--inp" => inp = Some(value(args, &mut i)?.to_string()),
            "--set" => settings.push(engine::parse_setting(value(args, &mut i)?).map_err(Fail::Usage)?),
            "--mode" => {
                let v = value(args, &mut i)?;
                mode = Mode::parse(v).ok_or_else(|| Fail::Usage(format!("unknown mode {v}")))?;
            }
            "--observe" => {
                observe = Some(match value(args, &mut i)? {
                    "record" => hm_stream::Delivery::Record,
                    "display" => hm_stream::Delivery::Display,
                    v => return Err(Fail::Usage(format!("--observe: record or display, not {v}"))),
                })
            }
            "--units" => {
                let v = value(args, &mut i)?;
                units = hm_stream::Units::parse(v, None).map_err(Fail::Usage)?;
            }
            "--ring-slots" => {
                let v = value(args, &mut i)?;
                ring_slots = v.parse().map_err(|_| Fail::Usage(format!("--ring-slots: not a number: {v}")))?;
            }
            "--slow-reader-us" => {
                let v = value(args, &mut i)?;
                slow_us = v.parse().map_err(|_| Fail::Usage(format!("--slow-reader-us: not a number: {v}")))?;
            }
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    let inp = inp.ok_or_else(|| Fail::Usage("--inp is required".into()))?;
    let input = fs::read(&inp).map_err(|e| Fail::Runtime(format!("{inp}: {e}")))?;
    let clock = std::time::Instant::now;
    // EN_open (+ settings, quality off): the importer
    let t0 = clock();
    let opened = engine::import_model(&input, &settings, mode).map_err(|u| Fail::NotImplemented(u.to_string()))?;
    let t1 = clock();
    let Some((model, quality)) = opened else {
        return Err(Fail::Runtime(format!("{inp}: the input does not open")));
    };
    warn(engine::quality_warning(quality));
    // EN_openH + EN_initH
    let t2 = clock();
    let mut sim = hm_core::Simulation::open(model, mode)
        .map_err(|code| Fail::Runtime(format!("{inp}: EN_openH error {code}")))?;
    let mut observer = None;
    // M11 overhead: all heads and flows every step, an in-process reader
    // on another thread that copies each snapshot out (and sleeps, if asked)
    let reader = match observe {
        None => None,
        Some(d) => {
            let spec = hm_stream::Spec {
                delivery: d,
                slots: ring_slots,
                units,
                event_mask: 0,
                ..hm_stream::Spec::new(&[hm_stream::Field::Head, hm_stream::Field::Flow])
            };
            let (id, r) = hm_stream::subscribe(&mut sim, spec).map_err(Fail::Runtime)?;
            observer = Some(id);
            Some(std::thread::spawn(move || {
                let (mut n, mut sum) = (0u64, 0.0f64);
                while let Some(s) = r.next() {
                    sum += s.column(0)[0] + s.column(1)[0];
                    n += 1;
                    if slow_us > 0 {
                        std::thread::sleep(std::time::Duration::from_micros(slow_us));
                    }
                }
                (n, r.lost(), sum)
            }))
        }
    };
    let t3 = clock();
    let (mut steps, mut iters, mut last) = (0u64, 0i64, 0i32);
    // With an observer, it is attached and detached in alternate blocks of
    // BLOCK steps (the same subscription, so no allocation): the overhead
    // is the median ratio of adjacent blocks' times, which cancels the
    // drift of a shared machine.
    const BLOCK: u64 = 100;
    let mut parked: Option<Box<dyn hm_core::StepObserver>> = None;
    let (mut block_t0, mut blocks) = (clock(), Vec::<(bool, f64)>::new());
    loop {
        if let Some(id) = observer
            && steps > 0
            && steps % BLOCK == 0
        {
            let now = clock();
            blocks.push((parked.is_none(), (now - block_t0).as_secs_f64()));
            block_t0 = now;
            match parked.take() {
                Some(o) => observer = Some(sim.attach(o)),
                None => parked = sim.detach(id),
            }
        }
        let r = sim.run_h();
        iters += sim.state().solver.iterations;
        let (tstep, ne) = sim.next_h().map_err(Fail::Runtime)?;
        if r.code != 0 {
            last = r.code;
        }
        if ne != 0 {
            last = ne;
        }
        steps += 1;
        if r.code > 100 || ne > 100 || tstep <= 0 {
            break;
        }
    }
    let t4 = clock();
    // ratio of each observed block to the unobserved block next to it
    let mut ratios: Vec<f64> = blocks
        .windows(2)
        .filter(|w| w[0].0 != w[1].0)
        .map(|w| if w[0].0 { w[0].1 / w[1].1 } else { w[1].1 / w[0].1 })
        .collect();
    ratios.sort_by(f64::total_cmp);
    let paired = ratios.get(ratios.len() / 2).map(|r| r - 1.0);
    drop(parked);
    drop(sim); // ends the stream
    let observed = match reader {
        None => String::new(),
        Some(h) => {
            let (n, lost, _) = h.join().map_err(|_| Fail::Runtime("reader thread panicked".into()))?;
            format!(
                ",\"observed\":{n},\"lost\":{lost},\"paired_overhead\":{:.5},\"pairs\":{}",
                paired.unwrap_or(f64::NAN),
                ratios.len()
            )
        }
    };
    println!(
        "{{\"open_s\":{:.6},\"setup_s\":{:.6},\"run_s\":{:.6},\"steps\":{steps},\"iterations\":{iters},\"last_code\":{last},\"peak_rss_kb\":{}{observed}}}",
        (t1 - t0).as_secs_f64(),
        (t3 - t2).as_secs_f64(),
        (t4 - t3).as_secs_f64(),
        peak_rss_kb()
    );
    Ok(())
}

/// `hm summary`: the run's extremes, in metric units unless asked
/// otherwise (docs/INTEGRATION.md §5a). `--commands` takes a command log
/// (model units, as logs hold them).
fn cmd_summary(args: &[String]) -> Result<(), Fail> {
    let mut inp = None;
    let mut sets = vec![];
    let mut commands = None;
    let mut mode = Mode::D0;
    let (mut units, mut flow) = ("metric".to_string(), None);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--inp" => inp = Some(value(args, &mut i)?.to_string()),
            "--set" => {
                let v = value(args, &mut i)?;
                engine::parse_setting(v).map_err(Fail::Usage)?;
                sets.push(v.to_string());
            }
            "--commands" => commands = Some(PathBuf::from(value(args, &mut i)?)),
            "--mode" => {
                let v = value(args, &mut i)?;
                mode = Mode::parse(v).ok_or_else(|| Fail::Usage(format!("unknown mode {v}")))?;
            }
            "--units" => units = value(args, &mut i)?.to_string(),
            "--flow-units" => flow = Some(value(args, &mut i)?.to_string()),
            other => return Err(Fail::Usage(format!("unknown option {other}"))),
        }
        i += 1;
    }
    let inp = inp.ok_or_else(|| Fail::Usage("--inp is required".into()))?;
    let units = hm_stream::Units::parse(&units, flow.as_deref()).map_err(Fail::Usage)?;
    let input = fs::read(&inp).map_err(|e| Fail::Runtime(format!("{inp}: {e}")))?;
    let text = match &commands {
        Some(c) => Some(fs::read_to_string(c).map_err(|e| Fail::Runtime(format!("{}: {e}", c.display())))?),
        None => None,
    };
    let sets: Vec<&str> = sets.iter().map(String::as_str).collect();
    let out = hm_cli::summary::summary(&input, &inp, &sets, text.as_deref(), mode, units).map_err(Fail::Runtime)?;
    print!("{out}");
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
            "--resume" => o.resume = true,
            "--epanet-files" => o.epanet_files = true,
            "--observe" => o.observe = true,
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
        if o.resume && c.status == Status::Match {
            println!("{:<20} {:>8.2}s  {} ({} resumed runs)", c.case, c.seconds, c.status, c.resumed);
        } else {
            println!("{:<20} {:>8.2}s  {}", c.case, c.seconds, c.status);
        }
    }
    let not_run = r.results.iter().filter(|c| matches!(c.status, Status::NotRun(_))).count();
    println!(
        "summary: {}/{} match, {} not run yet, {} regression(s)",
        r.matching(),
        r.results.len(),
        not_run,
        r.regressions.len()
    );
    if o.resume {
        let n: usize = r.results.iter().map(|c| c.resumed).sum();
        println!("resume: {n} paused-and-resumed runs matched the manifest");
    }
    if o.observe {
        println!(
            "observe: every matching run (and resumed run) was recorded through hm-stream and gave the same hashes"
        );
    }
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
        Some("dump") => cmd_dump(rest, false, false),
        Some("resume") => cmd_dump(rest, true, false),
        Some("replay") => cmd_dump(rest, false, true),
        Some("run") => cmd_run(rest),
        Some("bench") => cmd_bench(rest),
        Some("summary") => cmd_summary(rest),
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
