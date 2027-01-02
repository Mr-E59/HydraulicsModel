//! Writing a dump.
//!
//! The writer computes every array hash, the step hashes and the run hash
//! itself, so a producer only supplies array data. It reuses one scratch
//! buffer, so writing a step does not allocate once the buffer has grown.

use crate::dump::{EndRecord, QualityRecord, StepInfo};
use crate::hash::{FNV_INIT, hash_bytes, hash_word, step_hash};
use crate::header::{Header, Resume};
use crate::registry::{ArrSpec, ArrayData};
use crate::{Error, MAGIC};
use std::io::Write;

/// Streams records to `W` in run order.
pub struct Writer<W: Write> {
    w: W,
    step_arrays: Vec<ArrSpec>,
    iter_arrays: Vec<ArrSpec>,
    run_hash: u64,
    n_steps: u32,
    last_code: i32,
    hashes: Vec<u64>,
    staged_data: Vec<u8>,
    staged: Option<bool>,
    scratch: Vec<u8>,
}

fn io(e: std::io::Error) -> Error {
    Error::Io(e.to_string())
}

fn check(spec: &ArrSpec, a: &ArrayData<'_>) -> Result<(), Error> {
    if let Some(dt) = a.dtype()
        && dt != spec.dtype
    {
        return Err(Error::Format(format!("{}: dtype {dt}, registry says {}", spec.name, spec.dtype)));
    }
    if a.bytes() != spec.bytes() {
        return Err(Error::Format(format!("{}: {} bytes, registry says {}", spec.name, a.bytes(), spec.bytes())));
    }
    Ok(())
}

impl<W: Write> Writer<W> {
    /// Write the magic and header.
    pub fn new(mut w: W, header: &Header) -> Result<Self, Error> {
        let j = header.to_json();
        let len = u32::try_from(j.len()).map_err(|_| Error::Format("header too large".into()))?;
        w.write_all(MAGIC).map_err(io)?;
        w.write_all(&len.to_le_bytes()).map_err(io)?;
        w.write_all(j.as_bytes()).map_err(io)?;
        let r = header.resume.unwrap_or(Resume { step: 0, run_hash: FNV_INIT, last_code: 0 });
        Ok(Writer {
            w,
            hashes: Vec::with_capacity(header.step_arrays.len()),
            step_arrays: header.step_arrays.clone(),
            iter_arrays: header.iter_arrays.clone(),
            run_hash: r.run_hash,
            n_steps: r.step,
            last_code: r.last_code,
            staged_data: Vec::new(),
            staged: None,
            scratch: Vec::new(),
        })
    }

    fn note_code(&mut self, code: i32) {
        if code != 0 {
            self.last_code = code;
        }
    }

    /// Write one step from its arrays (registry order). `full` selects an
    /// `F` record (data included) instead of `S`. Returns the step hash.
    pub fn write_step(&mut self, info: &StepInfo, arrays: &[ArrayData<'_>], full: bool) -> Result<u64, Error> {
        self.stage_step(arrays, full)?;
        self.write_staged_step(info)
    }

    /// First half of [`Writer::write_step`]: hash the arrays (and keep their
    /// data for an `F` record) now, while the producer's state is the solved
    /// state; then advance the producer and call [`Writer::write_staged_step`]
    /// with the step's codes. This is how the oracle captures a step before
    /// `nextH` but writes it after. Reuses internal buffers: no allocation
    /// once they have grown.
    pub fn stage_step(&mut self, arrays: &[ArrayData<'_>], full: bool) -> Result<(), Error> {
        if arrays.len() != self.step_arrays.len() {
            return Err(Error::Format(format!(
                "{} step arrays given, registry has {}",
                arrays.len(),
                self.step_arrays.len()
            )));
        }
        self.hashes.clear();
        self.staged_data.clear();
        for (spec, a) in self.step_arrays.iter().zip(arrays) {
            check(spec, a)?;
            self.hashes.push(a.hash());
            if full {
                a.encode_into(&mut self.staged_data);
            }
        }
        self.staged = Some(full);
        Ok(())
    }

    /// Second half of [`Writer::write_step`]. Returns the step hash.
    pub fn write_staged_step(&mut self, info: &StepInfo) -> Result<u64, Error> {
        let full = self.staged.take().ok_or_else(|| Error::Format("no staged step".into()))?;
        let hashes = std::mem::take(&mut self.hashes);
        let data = std::mem::take(&mut self.staged_data);
        let r = self.put_step(info, &hashes, full.then_some(data.as_slice()));
        self.hashes = hashes;
        self.staged_data = data;
        r
    }

    /// Write an `S` record from precomputed array hashes (re-encoding a
    /// hash-only dump). Returns the step hash.
    pub fn write_step_hashes(&mut self, info: &StepInfo, hashes: &[u64]) -> Result<u64, Error> {
        if hashes.len() != self.step_arrays.len() {
            return Err(Error::Format("hash count differs from the registry".into()));
        }
        self.put_step(info, hashes, None)
    }

    fn put_step(&mut self, info: &StepInfo, hashes: &[u64], full: Option<&[u8]>) -> Result<u64, Error> {
        let sh = step_hash(hashes);
        let s = &mut self.scratch;
        s.clear();
        s.push(if full.is_some() { b'F' } else { b'S' });
        s.extend_from_slice(&info.step.to_le_bytes());
        s.extend_from_slice(&info.t.to_le_bytes());
        s.extend_from_slice(&info.tstep.to_le_bytes());
        s.extend_from_slice(&info.run_code.to_le_bytes());
        s.extend_from_slice(&info.next_code.to_le_bytes());
        for h in hashes {
            s.extend_from_slice(&h.to_le_bytes());
        }
        s.extend_from_slice(&sh.to_le_bytes());
        self.w.write_all(s).map_err(io)?;
        if let Some(data) = full {
            self.w.write_all(data).map_err(io)?;
        }
        self.run_hash = hash_word(self.run_hash, sh);
        self.n_steps += 1;
        self.note_code(info.run_code);
        self.note_code(info.next_code);
        Ok(sh)
    }

    /// Write an `I` record (iteration arrays in registry order).
    pub fn write_iter(
        &mut self,
        step: u32,
        iteration: i32,
        stage: u8,
        code: i32,
        arrays: &[ArrayData<'_>],
    ) -> Result<(), Error> {
        if arrays.len() != self.iter_arrays.len() {
            return Err(Error::Format("iteration array count differs from the registry".into()));
        }
        let s = &mut self.scratch;
        s.clear();
        s.push(b'I');
        s.extend_from_slice(&step.to_le_bytes());
        s.extend_from_slice(&iteration.to_le_bytes());
        s.push(stage);
        s.extend_from_slice(&code.to_le_bytes());
        for (spec, a) in self.iter_arrays.iter().zip(arrays) {
            check(spec, a)?;
            s.extend_from_slice(&a.hash().to_le_bytes());
            a.encode_into(s);
        }
        self.w.write_all(s).map_err(io)
    }

    /// Write a quality record: `R` with its data and the hashes recomputed
    /// from it, or `Q` with the hashes it has. Returns the step hash.
    pub fn write_quality(&mut self, r: &QualityRecord) -> Result<u64, Error> {
        let hashes: Vec<u64> = match &r.full {
            Some(full) => full.iter().map(|b| array_hash(b)).collect(),
            None => r.hashes.clone(),
        };
        let sh = step_hash(&hashes);
        let s = &mut self.scratch;
        s.clear();
        s.push(if r.full.is_some() { b'R' } else { b'Q' });
        s.extend_from_slice(&r.info.step.to_le_bytes());
        s.extend_from_slice(&r.info.t.to_le_bytes());
        s.extend_from_slice(&r.info.tstep.to_le_bytes());
        s.extend_from_slice(&r.info.run_code.to_le_bytes());
        s.extend_from_slice(&r.info.next_code.to_le_bytes());
        s.extend_from_slice(&r.segments.to_le_bytes());
        for h in hashes.iter().chain([&sh]) {
            s.extend_from_slice(&h.to_le_bytes());
        }
        for b in r.full.iter().flatten() {
            s.extend_from_slice(b);
        }
        self.w.write_all(s).map_err(io)?;
        Ok(sh)
    }

    /// Write the `Y` record: the end of the quality run.
    pub fn write_quality_end(&mut self, end: &EndRecord) -> Result<(), Error> {
        let s = &mut self.scratch;
        s.clear();
        put_end(s, b'Y', end);
        self.w.write_all(s).map_err(io)
    }

    /// Write an `X` record: the case failed at input or solver set-up.
    pub fn write_error(&mut self, code: i32) -> Result<(), Error> {
        self.w.write_all(b"X").map_err(io)?;
        self.w.write_all(&code.to_le_bytes()).map_err(io)?;
        self.note_code(code);
        Ok(())
    }

    /// The hash chain so far: what a dump resumed at the next step needs
    /// in its header ([`Header::resume`]).
    pub fn chain(&self) -> Resume {
        Resume { step: self.n_steps, run_hash: self.run_hash, last_code: self.last_code }
    }

    /// Run hash of the steps written so far.
    pub fn run_hash(&self) -> u64 {
        self.run_hash
    }

    /// Write the `E` record and flush. `last_code` is the last nonzero code
    /// seen in step records or the `X` record, as the oracle records it.
    pub fn finish(mut self) -> Result<(EndRecord, W), Error> {
        let end = EndRecord { n_steps: self.n_steps, run_hash: self.run_hash, last_code: self.last_code };
        let s = &mut self.scratch;
        s.clear();
        put_end(s, b'E', &end);
        self.w.write_all(s).map_err(io)?;
        self.w.flush().map_err(io)?;
        Ok((end, self.w))
    }
}

fn put_end(s: &mut Vec<u8>, tag: u8, end: &EndRecord) {
    s.push(tag);
    s.extend_from_slice(&end.n_steps.to_le_bytes());
    s.extend_from_slice(&end.run_hash.to_le_bytes());
    s.extend_from_slice(&end.last_code.to_le_bytes());
}

/// Hash of raw LE bytes as an array hash (helper for re-encoding).
pub fn array_hash(bytes: &[u8]) -> u64 {
    hash_bytes(FNV_INIT, bytes)
}
