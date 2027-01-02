//! The epanet-oracle dump format, version 1 (`docs/ORACLE_FORMAT.md`).
//!
//! One implementation for both sides of the comparison: the C oracle's
//! dumps are read here (`oracle-diff`), and the Rust engine writes its dumps
//! here (`hm dump`). Reading a reference dump and writing it again gives the
//! same bytes; `tests/reference.rs` checks that on the corpus.
//!
//! ```text
//! "EPORACL1"  u32 header_len  header JSON  records...  'E' record
//! ```
#![forbid(unsafe_code)]

pub mod dump;
pub mod hash;
pub mod header;
pub mod registry;
pub mod writer;

pub use dump::{Dump, EndRecord, IterRecord, QualityRecord, StepInfo, StepRecord, read_summary};
pub use header::{Build, Header, Level, Quality, Resume};
pub use registry::{ArrSpec, ArrayData, Counts, DType, StepArray, iter_registry, quality_registry, step_registry};
pub use writer::Writer;

use std::fmt;

/// File magic.
pub const MAGIC: &[u8; 8] = b"EPORACL1";
/// The only format version.
pub const FORMAT_VERSION: u32 = 1;

/// Read or write failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// I/O failure (message includes the path where known).
    Io(String),
    /// Missing or wrong magic.
    NotADump,
    /// Header JSON missing a field or of an unsupported version.
    Header(String),
    /// File ends inside a record at this byte offset.
    Truncated(usize),
    /// No end record: the producing run was interrupted.
    NoEnd,
    /// Any other structural problem.
    Format(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(m) => write!(f, "{m}"),
            Error::NotADump => f.write_str("not an epanet-oracle file"),
            Error::Header(m) => write!(f, "header: {m}"),
            Error::Truncated(p) => write!(f, "truncated at byte {p}"),
            Error::NoEnd => f.write_str("no end record (run interrupted?)"),
            Error::Format(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

/// Re-encode a parsed dump: from the full arrays where present (hashes are
/// recomputed from the data), from the stored hashes otherwise. For a dump
/// written by the C oracle the result is byte-identical to the original file.
pub fn reencode(d: &Dump) -> Result<Vec<u8>, Error> {
    let mut w = Writer::new(Vec::new(), &d.header)?;
    // The oracle writes I records during runH, before the step's S/F record.
    let mut iters = d.iters.iter().peekable();
    // A live quality run's record follows its hydraulic step; a saved one's
    // records all follow the hydraulic run.
    let live = d.header.quality.as_ref().is_some_and(|q| q.mode == "live");
    let mut quality = d.quality.iter().peekable();
    let (mut chain, mut steps) = (hash::FNV_INIT, 0);
    let mut put = |w: &mut Writer<Vec<u8>>, q: &QualityRecord| -> Result<(), Error> {
        chain = hash::hash_word(chain, w.write_quality(q)?);
        steps += 1;
        Ok(())
    };
    if let Some(code) = d.error {
        w.write_error(code)?;
    }
    for s in &d.steps {
        while let Some(it) = iters.next_if(|it| it.step == s.info.step) {
            let arrays: Vec<ArrayData<'_>> = it.arrays.iter().map(|(_, b)| ArrayData::Raw(b)).collect();
            w.write_iter(it.step, it.iteration, it.stage, it.code, &arrays)?;
        }
        match &s.full {
            Some(full) => {
                let arrays: Vec<ArrayData<'_>> = full.iter().map(|b| ArrayData::Raw(b)).collect();
                w.write_step(&s.info, &arrays, true)?;
            }
            None => {
                w.write_step_hashes(&s.info, &s.hashes)?;
            }
        }
        if let Some(q) = quality.next_if(|q| live && q.info.step == s.info.step) {
            put(&mut w, q)?;
        }
    }
    if iters.next().is_some() {
        return Err(Error::Format("iteration records after the last step".into()));
    }
    for q in quality {
        put(&mut w, q)?;
    }
    if let Some(e) = d.quality_end {
        let end = EndRecord { n_steps: steps, run_hash: chain, ..e };
        if end != e {
            return Err(Error::Format(format!("quality end record differs after re-encoding: {end:?} vs {e:?}")));
        }
        w.write_quality_end(&end)?;
    }
    let (end, bytes) = w.finish()?;
    if end != d.end {
        return Err(Error::Format(format!("end record differs after re-encoding: {end:?} vs {:?}", d.end)));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_header() -> Header {
        let mut h = Header::new();
        h.case = "tiny".into();
        h.variant = "test".into();
        h.level = Level::Full;
        h.counts = Counts { nodes: 2, links: 1, junctions: 1, tanks: 1, pumps: 1, coeffs: 0 };
        h.step_arrays = step_registry(&h.counts);
        h.node_ids = vec!["J1".into(), "T1".into()];
        h.link_ids = vec!["PU1".into()];
        h
    }

    fn arrays(k: f64) -> (Vec<i64>, Vec<Vec<f64>>, Vec<u8>, Vec<u8>) {
        let ints = vec![3600, 4, 0];
        let f = |n: usize| (0..n).map(|i| k + i as f64 * 0.1).collect::<Vec<f64>>();
        let floats = vec![f(8), f(8), f(2), f(2), f(2), f(2), f(2), f(2), f(1), f(1), f(1), f(8)];
        (ints, floats, vec![3], vec![3, 2])
    }

    fn write(h: &Header, full: bool) -> Vec<u8> {
        let mut w = Writer::new(Vec::new(), h).unwrap();
        for step in 0..3u32 {
            let (ints, fl, ls, os) = arrays(step as f64);
            let a = [
                ArrayData::I64(&ints),
                ArrayData::F64(&fl[0]),
                ArrayData::F64(&fl[1]),
                ArrayData::F64(&fl[2]),
                ArrayData::F64(&fl[3]),
                ArrayData::F64(&fl[4]),
                ArrayData::F64(&fl[5]),
                ArrayData::F64(&fl[6]),
                ArrayData::F64(&fl[7]),
                ArrayData::F64(&fl[8]),
                ArrayData::F64(&fl[9]),
                ArrayData::U8(&ls),
                ArrayData::U8(&os),
                ArrayData::F64(&fl[10]),
                ArrayData::F64(&fl[11]),
            ];
            let info = StepInfo {
                step,
                t: step as i64 * 3600,
                tstep: if step < 2 { 3600 } else { 0 },
                run_code: 0,
                next_code: if step == 1 { 6 } else { 0 },
            };
            w.write_step(&info, &a, full).unwrap();
        }
        w.finish().unwrap().1
    }

    #[test]
    fn write_read_verify_reencode() {
        let h = tiny_header();
        let full = write(&h, true);
        let d = Dump::parse(&full).unwrap();
        assert_eq!(d.header, h);
        assert!(d.verify().is_empty(), "{:?}", d.verify());
        assert_eq!(d.end.n_steps, 3);
        assert_eq!(d.end.last_code, 6);
        assert_eq!(reencode(&d).unwrap(), full);

        // Hash-only and full dumps share the hash chain.
        let hashes = write(&h, false);
        let dh = Dump::parse(&hashes).unwrap();
        assert_eq!(dh.end, d.end);
        assert_eq!(reencode(&dh).unwrap(), hashes);
    }

    #[test]
    fn rejects_wrong_sizes_and_dtypes() {
        let h = tiny_header();
        let mut w = Writer::new(Vec::new(), &h).unwrap();
        let none: [ArrayData<'_>; 0] = [];
        assert!(w.write_step(&StepInfo::default(), &none, false).is_err());
        let (ints, fl, ls, os) = arrays(0.0);
        let mut a = vec![ArrayData::F64(&fl[0][..3])]; // IntScalars given as f64
        a.extend([ArrayData::F64(&fl[0]); 10]);
        a.extend([ArrayData::U8(&ls), ArrayData::U8(&os), ArrayData::F64(&fl[10]), ArrayData::F64(&fl[11])]);
        assert!(w.write_step(&StepInfo::default(), &a, false).is_err());
        a[0] = ArrayData::I64(&ints);
        assert!(w.write_step(&StepInfo::default(), &a, false).is_err(), "SolverScalars has 8, NodeHead 2");
    }

    #[test]
    fn error_case() {
        let mut h = Header::new();
        h.open_error = 200;
        h.step_arrays = step_registry(&h.counts);
        let mut w = Writer::new(Vec::new(), &h).unwrap();
        w.write_error(200).unwrap();
        let (end, bytes) = w.finish().unwrap();
        assert_eq!(end, EndRecord { n_steps: 0, run_hash: hash::FNV_INIT, last_code: 200 });
        let d = Dump::parse(&bytes).unwrap();
        assert_eq!(d.error, Some(200));
        assert_eq!(reencode(&d).unwrap(), bytes);
    }

    #[test]
    fn truncated_and_garbage() {
        let full = write(&tiny_header(), false);
        assert_eq!(Dump::parse(&full[..full.len() - 17]).unwrap_err(), Error::NoEnd);
        assert!(matches!(Dump::parse(&full[..full.len() - 3]), Err(Error::Truncated(_))));
        assert_eq!(Dump::parse(b"nope").unwrap_err(), Error::NotADump);
        let mut extra = full.clone();
        extra.push(0);
        assert!(Dump::parse(&extra).is_err());
    }
}
