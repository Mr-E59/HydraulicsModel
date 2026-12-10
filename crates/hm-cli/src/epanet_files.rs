//! EPANET's own output files from an `hm` run (M10): the binary `.out`
//! and the text `.rpt`, written while the dump loop runs, in the order the
//! oracle harness (`--epanet-files`) makes EPANET write them: `EN_open`,
//! `EN_openH`, `EN_initH`, the run, `EN_saveH`, `EN_report`.
//!
//! [`EpanetFiles::attach`] writes what precedes the run; [`EpanetFiles::solved`]
//! is the dump loop's per-step callback; [`EpanetFiles::finish`] completes
//! both files. As in EPANET, a run that ends with an error (a code above
//! 100) leaves no `.out` and no "Analysis ended", and a case that fails to
//! open leaves only the report's error messages.

use hm_core::model::{Model, ModelSource};
use hm_core::simulation::libm_for;
use hm_core::{ImportError, Mode};
use hm_math::Libm;
use hm_output::out::{OutFile, OutState};
use hm_output::rpt::{Report, RptState};
use hm_run::dump::DumpSource;
use std::fs;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const FILES_TAG: &[u8; 8] = b"EPFILES1";

/// Where to write EPANET's files.
#[derive(Clone, Debug, Default)]
pub struct EpanetPaths {
    /// The binary output file.
    pub out: Option<PathBuf>,
    /// The report file.
    pub rpt: Option<PathBuf>,
}

type Rpt = Report<BufWriter<fs::File>>;

/// The files of one run.
pub struct EpanetFiles {
    paths: EpanetPaths,
    /// The `.out` path actually written (a temporary one when only the
    /// report was asked for: the report's tables are read from it).
    out_path: Option<PathBuf>,
    out: Option<OutFile<BufWriter<fs::File>>>,
    rpt: Option<Rc<Rpt>>,
    libm: &'static dyn Libm,
    err: Option<String>,
}

fn ioerr(p: &Path, e: io::Error) -> String {
    format!("{}: {e}", p.display())
}

/// The current time as C's `ctime()` prints it (UTC here), with its
/// trailing newline. The report's date lines are the only ones that may
/// differ from EPANET's.
pub fn ctime_now() -> String {
    let secs =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    let wd = (days + 4).rem_euclid(7);
    const WD: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MO: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{} {} {:2} {:02}:{:02}:{:02} {}\n",
        WD[wd as usize],
        MO[(mo - 1) as usize],
        d,
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        y
    )
}

/// The lines EPANET writes while reading an input with errors.
fn input_error_lines(_e: &ImportError) -> Vec<Vec<u8>> {
    // filled in by the importer's error messages (in progress)
    vec![]
}

/// `unlinked()`'s report lines (error 234 per unconnected junction, at
/// most 10).
fn unlinked_lines(m: &Model) -> Vec<String> {
    let mut linked = vec![false; m.nodes.len()];
    for k in 0..m.links.len() {
        linked[m.links.n1[k] as usize] = true;
        linked[m.links.n2[k] as usize] = true;
    }
    let mut v = vec![];
    for (i, &l) in linked.iter().enumerate().take(m.njuncs()) {
        if !l {
            v.push(format!("Error 234: {} {}", hm_output::errors::geterrmsg(234), m.meta.node_ids[i]));
        }
        if v.len() >= 10 {
            break;
        }
    }
    v
}

impl EpanetFiles {
    /// Start the files for `src`, which was opened from `input` with
    /// `--set` overrides in `mode`. `inp_name` is the input file name as
    /// given to the run (EPANET records it in both files).
    pub fn attach(
        paths: EpanetPaths,
        src: &mut dyn DumpSource,
        input: &[u8],
        inp_name: &str,
        mode: Mode,
    ) -> Result<Self, String> {
        let mut f =
            EpanetFiles { out_path: None, out: None, rpt: None, libm: libm_for(mode), err: None, paths: paths.clone() };
        let date = ctime_now();
        // EN_open: the report starts with the model as read, before any
        // setting is applied
        if let Some(p) = &paths.rpt {
            let file = BufWriter::new(fs::File::create(p).map_err(|e| ioerr(p, e))?);
            let raw: Result<Model, ImportError> = hm_inp::InpSource::new(mode).load(input);
            let rpt = match &raw {
                Ok(m) => {
                    let r = Report::open(file, m, &date);
                    r.summary(m, inp_name);
                    r
                }
                Err(e) => {
                    let r = Report::open_failed(file, &date);
                    r.lines(&input_error_lines(e));
                    r.errmsg(e.code);
                    r
                }
            };
            if let (Ok(m), Some(code)) = (&raw, src.codes().fatal()) {
                // EN_openH failed (an input error was reported above)
                if src.codes().open_error <= 100 {
                    let lines = if code == 233 { unlinked_lines(m) } else { vec![] };
                    rpt.openh_failed(&lines, code);
                }
            }
            if src.simulation().is_some() {
                rpt.time_line("Analysis begun ", &date);
                rpt.inith();
            }
            let rpt = Rc::new(rpt);
            if src.simulation().is_some() {
                src.set_run_log(rpt.clone());
            }
            f.rpt = Some(rpt);
        }
        // the .out (a temporary one if only the report needs it)
        let out_path = match (&paths.out, &paths.rpt) {
            (Some(o), _) => Some(o.clone()),
            (None, Some(r)) => Some(r.with_extension("out.tmp")),
            _ => None,
        };
        if let (Some(p), Some(sim)) = (&out_path, src.simulation()) {
            let file = fs::File::create(p).map_err(|e| ioerr(p, e))?;
            f.out = Some(OutFile::create(BufWriter::new(file), sim.model(), inp_name).map_err(|e| ioerr(p, e))?);
            f.out_path = Some(p.clone());
        } else if let Some(p) = &paths.out {
            let _ = fs::remove_file(p);
        }
        Ok(f)
    }

    /// Flush both files (a pause point: their bytes so far are final,
    /// apart from the `.out` energy section, which `finish` fills in).
    pub fn flush(&mut self) -> Result<(), String> {
        if let (Some(w), Some(p)) = (self.out.as_mut(), &self.out_path) {
            w.flush().map_err(|e| ioerr(p, e))?;
        }
        if let (Some(r), Some(p)) = (&self.rpt, &self.paths.rpt) {
            r.flush().map_err(|e| ioerr(p, e))?;
        }
        Ok(())
    }

    /// The writers' state between two steps, for a state blob's extension
    /// (after the dump's hash chain). Call [`EpanetFiles::flush`] first if
    /// the files are to be copied.
    pub fn state_bytes(&self) -> Vec<u8> {
        let mut v = FILES_TAG.to_vec();
        match &self.out {
            Some(w) => {
                let b = w.state().to_bytes();
                v.push(1);
                v.extend_from_slice(&(b.len() as u64).to_le_bytes());
                v.extend_from_slice(&b);
            }
            None => v.push(0),
        }
        match &self.rpt {
            Some(r) => {
                v.push(1);
                v.extend_from_slice(&r.state().to_bytes());
            }
            None => v.push(0),
        }
        v
    }

    /// Continue the files of a paused run: `src` has been restored from a
    /// blob whose extension carried `state` ([`EpanetFiles::state_bytes`]),
    /// and the files at `paths` hold what the paused run had written (they
    /// are cut back to the lengths recorded in `state`).
    pub fn resume(paths: EpanetPaths, src: &mut dyn DumpSource, state: &[u8], mode: Mode) -> Result<Self, String> {
        let bad =
            || "the state blob carries no EPANET file state (paused without --epanet-out/--epanet-rpt?)".to_string();
        let b = state.strip_prefix(FILES_TAG.as_slice()).ok_or_else(bad)?;
        let sim = src.simulation().ok_or("the restored run has no simulation")?;
        let m = sim.model();
        let mut at = 0;
        let mut f =
            EpanetFiles { paths: paths.clone(), out_path: None, out: None, rpt: None, libm: libm_for(mode), err: None };
        let has_out = *b.get(at).ok_or_else(bad)? == 1;
        at += 1;
        if has_out {
            let n = u64::from_le_bytes(b.get(at..at + 8).ok_or_else(bad)?.try_into().unwrap()) as usize;
            at += 8;
            let st = OutState::from_bytes(b.get(at..at + n).ok_or_else(bad)?).ok_or_else(bad)?;
            at += n;
            let p = match (&paths.out, &paths.rpt) {
                (Some(o), _) => o.clone(),
                (None, Some(r)) => r.with_extension("out.tmp"),
                _ => return Err("the paused run wrote a .out: give --epanet-out (or --epanet-rpt)".into()),
            };
            let file = fs::OpenOptions::new().read(true).write(true).open(&p).map_err(|e| ioerr(&p, e))?;
            file.set_len(st.len).map_err(|e| ioerr(&p, e))?;
            f.out = Some(OutFile::resume(BufWriter::new(file), m, st).map_err(|e| ioerr(&p, e))?);
            f.out_path = Some(p);
        }
        let has_rpt = *b.get(at).ok_or_else(bad)? == 1;
        at += 1;
        if has_rpt {
            let st = RptState::from_bytes(b.get(at..at + 24).ok_or_else(bad)?).ok_or_else(bad)?;
            let p = paths.rpt.clone().ok_or("the paused run wrote a report: give --epanet-rpt")?;
            let mut file = fs::OpenOptions::new().write(true).open(&p).map_err(|e| ioerr(&p, e))?;
            file.set_len(st.len).map_err(|e| ioerr(&p, e))?;
            use std::io::Seek;
            file.seek(io::SeekFrom::End(0)).map_err(|e| ioerr(&p, e))?;
            let rpt = Rc::new(Report::resume(BufWriter::new(file), m, st));
            src.set_run_log(rpt.clone());
            f.rpt = Some(rpt);
        }
        Ok(f)
    }

    /// The dump loop's callback after each `runH`.
    pub fn solved(&mut self, src: &dyn DumpSource, run_code: i32) {
        if run_code > 100
            && let Some(r) = &self.rpt
        {
            // EN_runH's errmsg()
            r.errmsg(run_code);
        }
        if self.err.is_some() {
            return;
        }
        let Some(sim) = src.simulation() else { return };
        if let Some(w) = self.out.as_mut()
            && let Err(e) = w.step(sim.model(), sim.state(), run_code, self.libm)
        {
            self.err = Some(ioerr(self.out_path.as_deref().unwrap(), e));
        }
    }

    /// Complete the files after the run ended with `last_code`.
    pub fn finish(mut self, src: &mut dyn DumpSource, last_code: i32) -> Result<(), String> {
        if let Some(e) = self.err.take() {
            return Err(e);
        }
        // the report's run log is released before the report is finished
        let ok = last_code <= 100 && src.simulation().is_some();
        let out_written = match (self.out.take(), &self.out_path, src.simulation()) {
            (Some(w), Some(p), Some(sim)) if ok => {
                w.finish(sim.model(), sim.state()).map_err(|e| ioerr(p, e))?;
                true
            }
            (Some(w), Some(p), _) => {
                drop(w);
                let _ = fs::remove_file(p);
                false
            }
            _ => false,
        };
        if let Some(rpt) = self.rpt.take() {
            if src.simulation().is_some() {
                // drop the engine's reference to the report
                src.set_run_log(Rc::new(hm_core::solver::NoLog));
                let sim = src.simulation().unwrap();
                let rpt = Rc::try_unwrap(rpt).map_err(|_| "report still in use".to_string())?;
                if ok && out_written {
                    rpt.time_line("Analysis ended ", &ctime_now());
                    let p = self.out_path.as_ref().unwrap();
                    let mut f = fs::File::open(p).map_err(|e| ioerr(p, e))?;
                    rpt.results(sim.model(), sim.state(), &mut f).map_err(|e| ioerr(p, e))?;
                }
                let rp = self.paths.rpt.as_ref().unwrap();
                rpt.finish().map_err(|e| ioerr(rp, e))?;
            } else {
                let rp = self.paths.rpt.as_ref().unwrap();
                let rpt = Rc::try_unwrap(rpt).map_err(|_| "report still in use".to_string())?;
                rpt.finish().map_err(|e| ioerr(rp, e))?;
            }
            if self.paths.out.is_none()
                && let Some(p) = &self.out_path
            {
                let _ = fs::remove_file(p);
            }
        }
        Ok(())
    }
}
