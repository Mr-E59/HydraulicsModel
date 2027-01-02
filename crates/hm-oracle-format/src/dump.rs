//! Reading a dump.

use crate::hash::{FNV_INIT, hash_bytes, hash_word, step_hash};
use crate::header::Header;
use crate::{Error, MAGIC};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Step identity and EPANET return codes (the fixed part of `S`/`F` records).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepInfo {
    /// 0-based step number.
    pub step: u32,
    /// Hydraulic time from `runH` (s).
    pub t: i64,
    /// Step to the next time from `nextH` (s); 0 on the last step.
    pub tstep: i64,
    /// `runH` return code.
    pub run_code: i32,
    /// `nextH` return code.
    pub next_code: i32,
}

/// An `S` (hashes only) or `F` (hashes and data) record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepRecord {
    /// Step identity and codes.
    pub info: StepInfo,
    /// Hash of each step array, registry order.
    pub hashes: Vec<u64>,
    /// Hash of `hashes`.
    pub step_hash: u64,
    /// Raw LE data of each step array (`F` records only).
    pub full: Option<Vec<Vec<u8>>>,
}

/// A `Q` (hashes only) or `R` (hashes and data) record: one `EN_runQ` /
/// `EN_nextQ` pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QualityRecord {
    /// The step: time and codes of `EN_runQ` and `EN_nextQ`.
    pub info: StepInfo,
    /// Segments of all links and tanks.
    pub segments: u32,
    /// Hash of each quality array, registry order.
    pub hashes: Vec<u64>,
    /// Hash of `hashes`.
    pub step_hash: u64,
    /// Raw LE data of each quality array (`R` records only).
    pub full: Option<Vec<Vec<u8>>>,
}

/// An `I` record (one Newton-iteration hook call).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IterRecord {
    /// Step number.
    pub step: u32,
    /// Newton iteration.
    pub iteration: i32,
    /// 1 = after assembly, 2 = after linear solve, 3 = after flow update.
    pub stage: u8,
    /// Error code at the hook.
    pub code: i32,
    /// Hash and raw data of each iteration array.
    pub arrays: Vec<(u64, Vec<u8>)>,
}

/// The `E` record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndRecord {
    /// Number of steps.
    pub n_steps: u32,
    /// Hash of the step hashes.
    pub run_hash: u64,
    /// Last nonzero warning or error code (0 if none).
    pub last_code: i32,
}

/// A whole dump in memory.
#[derive(Clone, Debug)]
pub struct Dump {
    /// Parsed header.
    pub header: Header,
    /// Step records in order.
    pub steps: Vec<StepRecord>,
    /// Iteration records in order.
    pub iters: Vec<IterRecord>,
    /// Quality records in order (dumps made with `--quality`).
    pub quality: Vec<QualityRecord>,
    /// `Y` record: the quality run's steps, run hash and last code.
    pub quality_end: Option<EndRecord>,
    /// `X` record code: the case failed at input or solver set-up.
    pub error: Option<i32>,
    /// End record.
    pub end: EndRecord,
}

struct Cursor<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.b.len() - self.p < n {
            return Err(Error::Truncated(self.p));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    fn i32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    fn i64(&mut self) -> Result<i64, Error> {
        Ok(i64::from_le_bytes(self.arr()?))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
}

fn read_preamble(c: &mut Cursor<'_>) -> Result<Header, Error> {
    if c.take(8).map_err(|_| Error::NotADump)? != MAGIC {
        return Err(Error::NotADump);
    }
    let hl = c.u32()? as usize;
    Header::from_json(c.take(hl)?)
}

impl Dump {
    /// Parse a dump from bytes. Structural checks only; see [`Dump::verify`].
    pub fn parse(b: &[u8]) -> Result<Dump, Error> {
        let mut c = Cursor { b, p: 0 };
        let header = read_preamble(&mut c)?;
        let nstep = header.step_arrays.len();
        let mut steps = vec![];
        let mut iters = vec![];
        let mut quality = vec![];
        let mut quality_end = None;
        let mut error = None;
        let mut end = None;
        while c.p < b.len() {
            if end.is_some() {
                return Err(Error::Format(format!("{} trailing bytes after the end record", b.len() - c.p)));
            }
            match c.u8()? {
                tag @ (b'S' | b'F') => {
                    let info = StepInfo {
                        step: c.u32()?,
                        t: c.i64()?,
                        tstep: c.i64()?,
                        run_code: c.i32()?,
                        next_code: c.i32()?,
                    };
                    let hashes = (0..nstep).map(|_| c.u64()).collect::<Result<Vec<_>, _>>()?;
                    let sh = c.u64()?;
                    let full = if tag == b'F' {
                        let mut v = Vec::with_capacity(nstep);
                        for a in &header.step_arrays {
                            v.push(c.take(a.bytes())?.to_vec());
                        }
                        Some(v)
                    } else {
                        None
                    };
                    steps.push(StepRecord { info, hashes, step_hash: sh, full });
                }
                b'I' => {
                    let step = c.u32()?;
                    let iteration = c.i32()?;
                    let stage = c.u8()?;
                    let code = c.i32()?;
                    let mut arrays = Vec::with_capacity(header.iter_arrays.len());
                    for a in &header.iter_arrays {
                        let h = c.u64()?;
                        arrays.push((h, c.take(a.bytes())?.to_vec()));
                    }
                    iters.push(IterRecord { step, iteration, stage, code, arrays });
                }
                tag @ (b'Q' | b'R') => {
                    let q = header
                        .quality
                        .as_ref()
                        .ok_or_else(|| Error::Format("quality record without a header".into()))?;
                    let info = StepInfo {
                        step: c.u32()?,
                        t: c.i64()?,
                        tstep: c.i64()?,
                        run_code: c.i32()?,
                        next_code: c.i32()?,
                    };
                    let segments = c.u32()?;
                    let hashes = q.arrays.iter().map(|_| c.u64()).collect::<Result<Vec<_>, _>>()?;
                    let step_hash = c.u64()?;
                    let full = if tag == b'R' {
                        let data = q.arrays.iter().map(|a| Ok(c.take(a.len_in(segments) * a.dtype.size())?.to_vec()));
                        Some(data.collect::<Result<Vec<_>, Error>>()?)
                    } else {
                        None
                    };
                    quality.push(QualityRecord { info, segments, hashes, step_hash, full });
                }
                b'Y' => {
                    quality_end = Some(EndRecord { n_steps: c.u32()?, run_hash: c.u64()?, last_code: c.i32()? });
                }
                b'X' => error = Some(c.i32()?),
                b'E' => end = Some(EndRecord { n_steps: c.u32()?, run_hash: c.u64()?, last_code: c.i32()? }),
                other => {
                    return Err(Error::Format(format!("unknown record tag 0x{other:02x} at byte {}", c.p - 1)));
                }
            }
        }
        let end = end.ok_or(Error::NoEnd)?;
        Ok(Dump { header, steps, iters, quality, quality_end, error, end })
    }

    /// Read and parse a file.
    pub fn read(path: impl AsRef<Path>) -> Result<Dump, Error> {
        let b = std::fs::read(path.as_ref()).map_err(|e| Error::Io(format!("{}: {e}", path.as_ref().display())))?;
        Dump::parse(&b)
    }

    /// Recompute every hash from the data present; returns the problems found.
    pub fn verify(&self) -> Vec<String> {
        let mut bad = vec![];
        for s in &self.steps {
            if step_hash(&s.hashes) != s.step_hash {
                bad.push(format!("step {}: step hash does not match array hashes", s.info.step));
            }
            if let Some(full) = &s.full {
                for (k, data) in full.iter().enumerate() {
                    if hash_bytes(FNV_INIT, data) != s.hashes[k] {
                        bad.push(format!(
                            "step {}: {} data does not match its hash",
                            s.info.step, self.header.step_arrays[k].name
                        ));
                    }
                }
            }
        }
        for it in &self.iters {
            for (k, (h, data)) in it.arrays.iter().enumerate() {
                if hash_bytes(FNV_INIT, data) != *h {
                    bad.push(format!(
                        "step {} iter {} stage {}: {} data does not match its hash",
                        it.step, it.iteration, it.stage, self.header.iter_arrays[k].name
                    ));
                }
            }
        }
        // A resumed dump continues the hash chain of the steps before it.
        let (first, seed) = self.header.resume.map_or((0, FNV_INIT), |r| (r.step as usize, r.run_hash));
        if self.end.n_steps as usize != first + self.steps.len() {
            bad.push(format!(
                "end record says {} steps, file has {} after {first}",
                self.end.n_steps,
                self.steps.len()
            ));
        }
        for (k, s) in self.steps.iter().enumerate() {
            if s.info.step as usize != first + k {
                bad.push(format!("record {k} is step {}, expected {}", s.info.step, first + k));
                break;
            }
        }
        let rh = self.steps.iter().map(|s| s.step_hash).fold(seed, hash_word);
        if rh != self.end.run_hash {
            bad.push(format!("run hash {:016x} != recomputed {rh:016x}", self.end.run_hash));
        }
        self.verify_quality(&mut bad);
        bad
    }

    fn verify_quality(&self, bad: &mut Vec<String>) {
        let Some(q) = &self.header.quality else { return };
        for (k, r) in self.quality.iter().enumerate() {
            let step = r.info.step;
            if step as usize != k {
                bad.push(format!("quality record {k} is step {step}"));
            }
            if step_hash(&r.hashes) != r.step_hash {
                bad.push(format!("quality step {step}: step hash does not match array hashes"));
            }
            for ((a, data), h) in q.arrays.iter().zip(r.full.iter().flatten()).zip(&r.hashes) {
                if hash_bytes(FNV_INIT, data) != *h {
                    bad.push(format!("quality step {step}: {} data does not match its hash", a.name));
                }
                if a.name == "SegCount" {
                    let n: i64 = data.chunks_exact(8).map(|b| i64::from_le_bytes(b.try_into().unwrap())).sum();
                    if n != r.segments as i64 {
                        bad.push(format!("quality step {step}: {} segments, SegCount adds up to {n}", r.segments));
                    }
                }
            }
        }
        let rh = self.quality.iter().map(|r| r.step_hash).fold(FNV_INIT, hash_word);
        match self.quality_end {
            None if self.error.is_none() => bad.push("no quality end record".into()),
            Some(e) if e.n_steps as usize != self.quality.len() || e.run_hash != rh => bad.push(format!(
                "quality end record says {} steps, run hash {:016x}; the file has {} and {rh:016x}",
                e.n_steps,
                e.run_hash,
                self.quality.len()
            )),
            _ => {}
        }
    }
}

/// Header and end record only, without reading the records in between (the
/// end record is the file's last 17 bytes). For checking run hashes of large
/// dumps quickly.
pub fn read_summary(path: impl AsRef<Path>) -> Result<(Header, EndRecord), Error> {
    let path = path.as_ref();
    let io = |e: std::io::Error| Error::Io(format!("{}: {e}", path.display()));
    let mut f = File::open(path).map_err(io)?;
    let mut pre = [0u8; 12];
    f.read_exact(&mut pre).map_err(|_| Error::NotADump)?;
    if &pre[..8] != MAGIC {
        return Err(Error::NotADump);
    }
    let hl = u32::from_le_bytes(pre[8..].try_into().unwrap()) as usize;
    let mut hb = vec![0u8; hl];
    f.read_exact(&mut hb).map_err(io)?;
    let header = Header::from_json(&hb)?;
    let mut e = [0u8; 17];
    f.seek(SeekFrom::End(-17)).map_err(io)?;
    f.read_exact(&mut e).map_err(io)?;
    let mut c = Cursor { b: &e, p: 0 };
    if c.u8()? != b'E' {
        return Err(Error::NoEnd);
    }
    Ok((header, EndRecord { n_steps: c.u32()?, run_hash: c.u64()?, last_code: c.i32()? }))
}
