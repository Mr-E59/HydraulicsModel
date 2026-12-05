//! The EPANET `.inp` importer, the default and reference [`ModelSource`].
//!
//! A port of EPANET 2.3's reader (commit 57d8bd8): the counting pass, the
//! line reader and tokenizer, every section reader, the rule parser, then
//! `adjustdata`, `inittanks`, `initunits` and `convertunits` with EPANET's
//! floating-point operation order. The result equals what EPANET holds after
//! `EN_open`, bit for bit; the gate is the `open` stage of the oracle's model
//! dump (docs/MODEL_DUMP.md).
//!
//! Errors carry EPANET's code: 200 for any error in the input lines (EPANET
//! reads the whole file and reports each one), 252 for an over-long pattern
//! or curve ID in the counting pass.
#![forbid(unsafe_code)]

mod finalize;
mod parser;
pub mod text;

use hm_core::{ImportError, Mode, Model, ModelSource};
use hm_math::{Libm, SoftLibm, SystemLibm};

/// Reads EPANET `.inp` text.
#[derive(Clone, Copy, Debug, Default)]
pub struct InpSource {
    /// Which libm the unit conversion uses (`pow`, `log`).
    pub mode: Mode,
}

impl InpSource {
    /// An importer for the given determinism mode.
    pub fn new(mode: Mode) -> Self {
        InpSource { mode }
    }
}

impl ModelSource for InpSource {
    fn load(&self, input: &[u8]) -> Result<Model, ImportError> {
        let libm: &dyn Libm = match self.mode {
            Mode::D0 => &SystemLibm,
            Mode::Portable => &SoftLibm,
        };
        let err =
            |code: i32| ImportError { code, section: None, line: None, message: format!("EPANET input error {code}") };
        let p = parser::read(input).map_err(err)?;
        finalize::finalize(p, libm).map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY: &str = "[JUNCTIONS]\n J1 100 10\n J2 90 5 ; Residential\n[RESERVOIRS]\n R1 200\n[PIPES]\n P1 R1 J1 1000 12 100\n P2 J1 J2 500 8 100 0 CV\n[DEMANDS]\n J2 3 ;Commercial\n J2 4\n[OPTIONS]\n UNITS GPM\n[END]\n";

    #[test]
    fn tiny_network() {
        let m = InpSource::default().load(TINY.as_bytes()).unwrap();
        assert_eq!(m.meta.node_ids, ["J1", "J2", "R1"]);
        assert_eq!(m.njuncs(), 2);
        assert_eq!(m.links.n1, [2, 0]);
        assert_eq!(m.links.kind[1], hm_core::model::LinkType::CvPipe);
        // J2: first [DEMANDS] line replaces the junction demand, the next appends
        assert_eq!(&m.nodes.demand_start[..], &[0, 1, 3, 3]);
        assert_eq!(m.meta.demand_names[1], "Commercial");
        assert_eq!(m.nodes.demand_base[1], 3.0 / 448.831);
        assert_eq!(m.nodes.el[0], 100.0);
    }

    #[test]
    fn input_errors_are_200() {
        let e = InpSource::default().load(b"[JUNCTIONS]\n J1 abc\n[END]\n").unwrap_err();
        assert_eq!(e.code, 200);
        let e = InpSource::default().load(b"[PIPES]\n P1 X Y 1 1 1\n").unwrap_err();
        assert_eq!(e.code, 200);
        let e = InpSource::default().load(b"[NOSUCH]\n").unwrap_err();
        assert_eq!(e.code, 200);
    }
}
