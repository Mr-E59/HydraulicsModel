//! EPANET's own output files from an `hm` run (M10): the binary `.out`
//! (and, later in M10, the `.rpt`), written while the dump loop runs.
//!
//! [`EpanetFiles::attach`] creates the files for a source that runs;
//! [`EpanetFiles::solved`] is the dump loop's per-step callback;
//! [`EpanetFiles::finish`] completes them. As in EPANET, a run that ends
//! with an error (a code above 100) leaves no `.out`, and neither does a
//! case that fails to open.

use hm_core::Mode;
use hm_core::simulation::libm_for;
use hm_math::Libm;
use hm_output::out::OutFile;
use hm_run::dump::DumpSource;
use std::fs;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};

/// Where to write EPANET's files.
#[derive(Clone, Debug, Default)]
pub struct EpanetPaths {
    /// The binary output file.
    pub out: Option<PathBuf>,
}

/// The files of one run.
pub struct EpanetFiles {
    paths: EpanetPaths,
    out: Option<OutFile<BufWriter<fs::File>>>,
    libm: &'static dyn Libm,
    err: Option<String>,
}

fn ioerr(p: &Path, e: io::Error) -> String {
    format!("{}: {e}", p.display())
}

impl EpanetFiles {
    /// Start the files for `src`. `input` is the input file name as given
    /// to the run (EPANET records it in the `.out` prolog). Nothing is
    /// created for a case that failed to open.
    pub fn attach(paths: EpanetPaths, src: &dyn DumpSource, input: &str, mode: Mode) -> Result<Self, String> {
        let mut out = None;
        if let (Some(p), Some(sim)) = (&paths.out, src.simulation()) {
            let f = fs::File::create(p).map_err(|e| ioerr(p, e))?;
            out = Some(OutFile::create(BufWriter::new(f), sim.model(), input).map_err(|e| ioerr(p, e))?);
        }
        if let Some(p) = &paths.out
            && out.is_none()
        {
            let _ = fs::remove_file(p);
        }
        Ok(EpanetFiles { paths, out, libm: libm_for(mode), err: None })
    }

    /// The dump loop's callback after each `runH`.
    pub fn solved(&mut self, src: &dyn DumpSource, run_code: i32) {
        if self.err.is_some() {
            return;
        }
        let Some(sim) = src.simulation() else { return };
        if let Some(w) = self.out.as_mut()
            && let Err(e) = w.step(sim.model(), sim.state(), run_code, self.libm)
        {
            self.err = Some(ioerr(self.paths.out.as_deref().unwrap(), e));
        }
    }

    /// Complete the files after the run ended with `last_code`.
    pub fn finish(self, src: &dyn DumpSource, last_code: i32) -> Result<(), String> {
        if let Some(e) = self.err {
            return Err(e);
        }
        if let (Some(w), Some(p)) = (self.out, &self.paths.out) {
            match src.simulation() {
                // EPANET writes no output file for a run that fails: EN_saveH
                // is not reached
                Some(sim) if last_code <= 100 => {
                    w.finish(sim.model(), sim.state()).map_err(|e| ioerr(p, e))?;
                }
                _ => {
                    drop(w);
                    let _ = fs::remove_file(p);
                }
            }
        }
        Ok(())
    }
}
