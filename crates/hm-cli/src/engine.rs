//! Connects the dump loop to the engine.
//!
//! In M1 the engine cannot run yet: the importer arrives in M2 and the
//! solver in M4. [`open`] reports which part is missing, so `hm check` can
//! say "not run" instead of failing.

use crate::dump::{DumpSource, OpenCodes};
use hm_core::{Mode, Model, ModelSource, Prepared, TimeParam};
use hm_math::{Libm, SoftLibm, SystemLibm};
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

/// A model after the same steps the oracle takes before running a case:
/// `EN_open`, the `--set` overrides, `EN_setqualtype(NONE)`.
pub struct Opened {
    /// The model, if the input opened (`open_error` <= 100).
    pub model: Option<Model>,
    /// What `EN_openH` derives, if it succeeded.
    pub prepared: Option<Prepared>,
    /// Codes from `EN_open`, the settings and `EN_openH`.
    pub codes: OpenCodes,
}

/// Import `input` and apply `settings` as the oracle does. Settings that are
/// options (`EN_setoption`) are not implemented yet.
pub fn import(input: &[u8], settings: &[(String, String)], mode: Mode) -> Result<Opened, Unavailable> {
    let mut codes = OpenCodes::default();
    let mut model = match hm_inp::InpSource::new(mode).load(input) {
        Ok(m) => m,
        Err(e) => {
            codes.open_error = e.code;
            return Ok(Opened { model: None, prepared: None, codes });
        }
    };
    for (k, v) in settings {
        let Some(p) = TimeParam::from_key(k) else {
            return Err(Unavailable::NotImplemented(format!("setting {k} (EN_setoption) is not implemented yet")));
        };
        // oracle.c: atof(value), then (long) for time parameters
        let x: f64 = v.trim().parse().unwrap_or(0.0);
        if let Err(e) = model.set_time_param(p, x as i64)
            && codes.setting_error == 0
        {
            codes.setting_error = e;
        }
    }
    model.set_quality_none();
    let libm: &dyn Libm = match mode {
        Mode::D0 => &SystemLibm,
        Mode::Portable => &SoftLibm,
    };
    let prepared = match Prepared::new(&model, libm) {
        Ok(p) => Some(p),
        Err(code) => {
            codes.openh_error = code;
            None
        }
    };
    Ok(Opened { model: Some(model), prepared, codes })
}

/// Open a case for a run: import, apply settings, prepare hydraulics.
pub fn open(input: &[u8], settings: &[(String, String)], mode: Mode) -> Result<Box<dyn DumpSource>, Unavailable> {
    let opened = import(input, settings, mode)?;
    // An input or set-up error is a result, not a failure: the dump gets an
    // X record with EPANET's code (the expected-error corpus cases).
    if opened.codes.fatal().is_some() {
        return Ok(Box::new(FailedOpen { codes: opened.codes }));
    }
    Err(Unavailable::NotImplemented("the hydraulic solver (milestone M4) is not implemented yet".into()))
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
    fn engine_reports_missing_solver() {
        let inp = b"[JUNCTIONS]\nJ1 10\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[END]\n";
        let e = open(inp, &[], Mode::D0).err().unwrap();
        assert!(matches!(e, Unavailable::NotImplemented(m) if m.contains("M4")));
    }

    #[test]
    fn input_and_setup_errors_become_results() {
        let bad = open(b"[JUNCTIONS]\nJ1 x\n", &[], Mode::D0).ok().unwrap();
        assert_eq!(bad.codes().fatal(), Some(200));
        let unlinked = b"[JUNCTIONS]\nJ1 10\nJ2 10\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[END]\n";
        let src = open(unlinked, &[], Mode::D0).ok().unwrap();
        assert_eq!(src.codes(), OpenCodes { open_error: 0, setting_error: 0, openh_error: 233 });
    }
}
