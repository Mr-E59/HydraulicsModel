//! Connects the dump loop to the engine.
//!
//! In M1 the engine cannot run yet: the importer arrives in M2 and the
//! solver in M4. [`open`] reports which part is missing, so `hm check` can
//! say "not run" instead of failing.

use crate::dump::{DumpSource, OpenCodes};
use hm_core::{Mode, ModelSource};
use hm_oracle_format::{ArrayData, Counts, StepArray};
use std::fmt;

/// The `--set` keys the oracle accepts (`KEYS` in oracle.c), in the same
/// spelling. `true` = a time parameter (seconds).
pub const SETTING_KEYS: [(&str, bool); 22] = [
    ("DURATION", true),
    ("HYDSTEP", true),
    ("QUALSTEP", true),
    ("PATTERNSTEP", true),
    ("PATTERNSTART", true),
    ("REPORTSTEP", true),
    ("REPORTSTART", true),
    ("RULESTEP", true),
    ("STARTTIME", true),
    ("TRIALS", false),
    ("ACCURACY", false),
    ("TOLERANCE", false),
    ("EMITEXPON", false),
    ("DEMANDMULT", false),
    ("HEADERROR", false),
    ("FLOWCHANGE", false),
    ("CHECKFREQ", false),
    ("MAXCHECK", false),
    ("DAMPLIMIT", false),
    ("SP_GRAVITY", false),
    ("SP_VISCOS", false),
    ("UNBALANCED", false),
];

/// Split `KEY=VALUE` and check the key. The value text is kept verbatim: it
/// goes into the header as the oracle writes it.
pub fn parse_setting(kv: &str) -> Result<(String, String), String> {
    let (k, v) = kv.split_once('=').ok_or_else(|| format!("bad --set {kv}: expected KEY=VALUE"))?;
    if !SETTING_KEYS.iter().any(|(name, _)| *name == k) {
        return Err(format!("bad --set {kv}: unknown key {k}"));
    }
    if v.trim().parse::<f64>().is_err() {
        return Err(format!("bad --set {kv}: value is not a number"));
    }
    Ok((k.to_string(), v.to_string()))
}

/// Why the engine cannot run a case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// A part of the engine that is not written yet.
    NotImplemented(String),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unavailable::NotImplemented(m) => f.write_str(m),
        }
    }
}

/// Open a case: import `input`, apply `settings`, prepare hydraulics.
pub fn open(input: &[u8], settings: &[(String, String)], mode: Mode) -> Result<Box<dyn DumpSource>, Unavailable> {
    let _ = (settings, mode);
    match hm_inp::InpSource.load(input) {
        Err(e) if e.is_not_implemented() => Err(Unavailable::NotImplemented(e.message)),
        // An input error is a result, not a failure: the dump gets an X
        // record with EPANET's code (the expected-error corpus cases).
        Err(e) => Ok(Box::new(FailedOpen { codes: OpenCodes { open_error: e.code, ..Default::default() } })),
        Ok(_model) => Err(Unavailable::NotImplemented("the hydraulic solver (milestone M4)".into())),
    }
}

/// A case that failed at input or set-up: its dump has only an `X` record.
pub struct FailedOpen {
    /// The failure codes.
    pub codes: OpenCodes,
}

impl DumpSource for FailedOpen {
    fn counts(&self) -> Counts {
        Counts::default()
    }
    fn node_ids(&self) -> &[String] {
        &[]
    }
    fn link_ids(&self) -> &[String] {
        &[]
    }
    fn codes(&self) -> OpenCodes {
        self.codes
    }
    fn run_h(&mut self) -> (i64, i32) {
        unreachable!("a failed open has no steps")
    }
    fn step_array(&self, _: StepArray) -> ArrayData<'_> {
        unreachable!("a failed open has no steps")
    }
    fn next_h(&mut self) -> (i64, i32) {
        unreachable!("a failed open has no steps")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(parse_setting("HYDSTEP=1"), Ok(("HYDSTEP".into(), "1".into())));
        assert!(parse_setting("HYDSTEP").is_err());
        assert!(parse_setting("FOO=1").is_err());
        assert!(parse_setting("DURATION=abc").is_err());
    }

    #[test]
    fn m1_engine_reports_missing_importer() {
        let e = open(b"[END]\n", &[], Mode::D0).err().unwrap();
        assert!(matches!(e, Unavailable::NotImplemented(m) if m.contains("M2")));
    }
}
