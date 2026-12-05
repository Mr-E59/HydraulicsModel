//! The EPANET `.inp` importer, the default and reference [`ModelSource`].
//!
//! M2 implements every section EPANET 2.3 reads, with EPANET's tokenizer,
//! number and time parsing and unit conversion order. In M1 it only fixes
//! the boundary.
#![forbid(unsafe_code)]

use hm_core::{ImportError, Model, ModelSource};

/// Reads EPANET `.inp` text.
#[derive(Clone, Copy, Debug, Default)]
pub struct InpSource;

impl ModelSource for InpSource {
    fn load(&self, _input: &[u8]) -> Result<Model, ImportError> {
        Err(ImportError::not_implemented("the .inp importer (milestone M2)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_not_implemented() {
        let e = InpSource.load(b"[TITLE]\n[END]\n").unwrap_err();
        assert!(e.is_not_implemented());
    }
}
