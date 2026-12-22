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
//! or curve ID in the counting pass. With code 200, `ImportError::report_lines`
//! holds the lines EPANET's `readdata` writes to the report file: for each
//! error its message (`inperrmsg`, `ruleerrmsg`, or error 214's) and the
//! echoed input line. A successful read writes nothing to the report file;
//! what `EN_open` writes after it (the input summary) is derived from the
//! model by the report writer.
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
        let err = |(code, sizes, report_lines, messages): parser::ReadError| ImportError {
            code,
            section: None,
            line: None,
            message: format!("EPANET input error {code}"),
            sizes,
            report_lines,
            messages,
        };
        let p = parser::read(input).map_err(err)?;
        let messages = p.report.messages;
        finalize::finalize(p, libm).map_err(|(code, sizes)| err((code, sizes, vec![], messages)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hm_core::NetworkSizes;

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

    /// The report lines of `readdata` (checked against the oracle's report
    /// file in hm-cli's input_error_report test).
    #[test]
    fn input_error_report_lines() {
        let inp = b"[JUNCTIONS]\n J1 abc\n J2 1\n[FOO]\n[PIPES]\n P1 J1 J9 1 1 1\r\n[RULES]\nRULE 1\nIF NODE X LEVEL > 5\n[END]\n";
        let e = InpSource::default().load(inp).unwrap_err();
        let lines: Vec<&[u8]> = e.report_lines.iter().map(|l| l.as_slice()).collect();
        assert_eq!(
            lines,
            [
                &b"Error 202: illegal numeric value abc in [JUNCTIONS] section:"[..],
                b" J1 abc\n",
                b"Error 299: invalid section keyword [FOO]: section contents ignored.",
                b"[FOO]\n",
                b"Error 203: undefined node J9 in [PIPES] section:",
                b" P1 J1 J9 1 1 1\r\n",
                b"Input Error 203: undefined node in following line of Rule 1:",
                b"IF NODE X LEVEL > 5",
                b"Error 200: one or more errors in input file  in [RULES] section:",
                b"IF NODE X LEVEL > 5\n",
            ]
        );
    }

    /// The counts EPANET keeps after a failed `EN_open` (checked against the
    /// oracle's dump headers): `readdata` adds J2 although its elevation is
    /// bad, but not P2, whose end node does not exist; a `netsize` failure
    /// leaves every count at 0.
    #[test]
    fn failed_open_keeps_epanets_counts() {
        let inp = b"[JUNCTIONS]\n J1 10\n J2 abc\n J3 10\n[RESERVOIRS]\n R1 100\n[TANKS]\n T1 10 5 0 20 30 0\n[PIPES]\n P1 R1 J1 1 1 1\n P2 J1 J9 1 1 1\n[PUMPS]\n PU1 R1 J3 POWER 5\n[END]\n";
        let e = InpSource::default().load(inp).unwrap_err();
        assert_eq!(e.code, 200);
        assert_eq!(e.sizes, NetworkSizes { nodes: 5, links: 2, junctions: 3, tanks: 2, pumps: 1 });
        let long_id = b"[JUNCTIONS]\n J1 10\n[PATTERNS]\n P123456789012345678901234567890123 1\n[END]\n";
        let e = InpSource::default().load(long_id).unwrap_err();
        assert_eq!(e.code, 252);
        assert_eq!(e.sizes, NetworkSizes::default());
    }

    /// Found by the importer fuzz test: a number too large for C's (long)
    /// or (int) cast gives the type's minimum on the reference platform,
    /// not Rust's saturated maximum.
    #[test]
    fn oversized_numbers_cast_as_in_c() {
        let inp = "[JUNCTIONS]\n J1 10 1\n[RESERVOIRS]\n R1 100\n[PIPES]\n P1 R1 J1 100 12 100\n\
                   [CONTROLS]\n LINK P1 OPEN AT TIME 99999999999999999999\n\
                   [OPTIONS]\n CHECKFREQ 99999999999999999999\n[END]\n";
        let m = InpSource::default().load(inp.as_bytes()).unwrap();
        assert_eq!(m.controls.time[0], i64::MIN);
        assert_eq!(m.hyd.check_freq, i32::MIN);
    }
}
