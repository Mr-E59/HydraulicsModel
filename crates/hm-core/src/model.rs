//! The imported network and the importer interface.

use std::fmt;

/// A network as imported, in EPANET's internal units (feet, cfs, seconds).
/// Immutable once built.
///
/// M1 placeholder: the fields (struct of arrays, hot/cold split) arrive with
/// the `.inp` importer in M2.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {}

/// Anything that can produce a [`Model`]: `.inp` (the reference importer),
/// later EPANET JSON, GIS or vendor formats. Parsing stays out of the solver.
pub trait ModelSource {
    /// Parse and validate `input`.
    fn load(&self, input: &[u8]) -> Result<Model, ImportError>;
}

/// An import failure, carrying the EPANET error code so the expected-error
/// corpus cases can be matched exactly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportError {
    /// EPANET error code (200-series for input errors), or 0 when the
    /// importer is not implemented yet.
    pub code: i32,
    /// Input section, e.g. `"PIPES"`, if known.
    pub section: Option<String>,
    /// 1-based line number, if known.
    pub line: Option<u32>,
    /// Human-readable description.
    pub message: String,
}

impl ImportError {
    /// The importer exists as a boundary but cannot parse yet.
    pub fn not_implemented(what: &str) -> Self {
        ImportError { code: 0, section: None, line: None, message: format!("{what} is not implemented yet") }
    }

    /// True for [`ImportError::not_implemented`] errors.
    pub fn is_not_implemented(&self) -> bool {
        self.code == 0
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code != 0 {
            write!(f, "error {}: ", self.code)?;
        }
        if let Some(s) = &self.section {
            write!(f, "[{s}] ")?;
        }
        if let Some(l) = self.line {
            write!(f, "line {l}: ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for ImportError {}
