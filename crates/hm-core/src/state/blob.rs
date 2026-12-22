//! `StateBlob`: the complete run state as bytes, for pause and resume
//! (docs/PHASE1_PLAN.md §1, M7; layout in docs/STATE_FORMAT.md).
//!
//! The blob holds raw `f64` bits, never text, so a restored run continues
//! bit for bit. Everything is little-endian:
//!
//! | part | content |
//! |---|---|
//! | magic | `HMSTATE\0` |
//! | `u32` | format version ([`FORMAT_VERSION`]) |
//! | `u8` | determinism mode (0 = D0, 1 = portable) |
//! | `u32` + bytes | engine version ([`ENGINE_VERSION`]) |
//! | `u64` | model hash ([`model_hash`]) |
//! | `u32` × 4 | nodes, links, tanks, pumps |
//! | fields | every [`State`] field, in declaration order |
//! | `u32` + bytes | caller's extension (opaque; e.g. the dump's hash chain) |
//! | `u64` | FNV-1a 64 checksum of everything before it |
//!
//! Restoring checks every one of these against the model it is given, and
//! every array length against the state that model initialises, so a blob
//! can only continue the run it came from.

use super::{PumpEnergy, SolverScalars, State};
use crate::mode::Mode;
use crate::model::canon::{Canon, Sink};
use crate::model::{Model, Status};
use crate::prepare::Prepared;
use std::fmt;

/// File magic.
pub const MAGIC: &[u8; 8] = b"HMSTATE\0";
/// Layout version; bump on any change to the layout or to what a field means.
pub const FORMAT_VERSION: u32 = 4;
/// The engine that wrote the blob. A state is only meaningful to the engine
/// version (and the EPANET commit it reproduces) that produced it.
pub const ENGINE_VERSION: &str = concat!("hm-core ", env!("CARGO_PKG_VERSION"), " epanet 57d8bd8");

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a 64 over bytes.
fn fnv1a(mut h: u64, data: &[u8]) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

struct FnvSink(u64);
impl Sink for FnvSink {
    fn put(&mut self, b: &[u8]) {
        self.0 = fnv1a(self.0, b);
    }
}

/// A fingerprint of everything in the model: FNV-1a 64 over a domain tag
/// and the model's canonical encoding ([`crate::model::canon`]). It depends
/// only on the values, not on the compiler or the target, so a blob saved
/// by a native build restores in the WASM build and across rustc upgrades.
/// Two models with the same hash ran from the same input and settings.
pub fn model_hash(m: &Model) -> u64 {
    let mut s = FnvSink(FNV_OFFSET);
    s.put(b"hm-model\0");
    m.canon(&mut s);
    s.0
}

/// Why a blob cannot be restored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlobError {
    /// Not a state blob, or cut short.
    Malformed(String),
    /// The checksum does not match: the bytes were changed.
    Checksum,
    /// Written by another format version.
    FormatVersion(u32),
    /// Written by another engine version.
    EngineVersion(String),
    /// Written in another determinism mode.
    Mode,
    /// Written for another model (input or settings differ).
    Model,
}

impl fmt::Display for BlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlobError::Malformed(m) => write!(f, "not a valid state blob: {m}"),
            BlobError::Checksum => f.write_str("state blob checksum mismatch (the file was changed or damaged)"),
            BlobError::FormatVersion(v) => {
                write!(f, "state blob format version {v}; this engine reads {FORMAT_VERSION}")
            }
            BlobError::EngineVersion(v) => write!(f, "state blob written by {v}; this is {ENGINE_VERSION}"),
            BlobError::Mode => f.write_str("state blob was written in another determinism mode"),
            BlobError::Model => f.write_str("state blob was written for another model (input or settings differ)"),
        }
    }
}

impl std::error::Error for BlobError {}

fn mode_code(m: Mode) -> u8 {
    match m {
        Mode::D0 => 0,
        Mode::Portable => 1,
    }
}

struct Enc(Vec<u8>);
impl Enc {
    fn u8(&mut self, x: u8) {
        self.0.push(x);
    }
    fn u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    fn u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    fn i64(&mut self, x: i64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    fn f64(&mut self, x: f64) {
        self.u64(x.to_bits());
    }
    fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("array longer than u32::MAX"));
    }
    fn bytes(&mut self, b: &[u8]) {
        self.len(b.len());
        self.0.extend_from_slice(b);
    }
    fn f64s(&mut self, v: &[f64]) {
        self.len(v.len());
        for &x in v {
            self.f64(x);
        }
    }
    fn statuses(&mut self, v: &[Status]) {
        self.len(v.len());
        for &x in v {
            self.u8(x.code() as u8);
        }
    }
}

struct Dec<'a> {
    b: &'a [u8],
    at: usize,
}

type R<T> = Result<T, BlobError>;

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize, what: &str) -> R<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len());
        let Some(end) = end else {
            return Err(BlobError::Malformed(format!("cut short in {what}")));
        };
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }
    fn u8(&mut self, what: &str) -> R<u8> {
        Ok(self.take(1, what)?[0])
    }
    fn u32(&mut self, what: &str) -> R<u32> {
        Ok(u32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }
    fn u64(&mut self, what: &str) -> R<u64> {
        Ok(u64::from_le_bytes(self.take(8, what)?.try_into().unwrap()))
    }
    fn i64(&mut self, what: &str) -> R<i64> {
        Ok(i64::from_le_bytes(self.take(8, what)?.try_into().unwrap()))
    }
    fn f64(&mut self, what: &str) -> R<f64> {
        Ok(f64::from_bits(self.u64(what)?))
    }
    fn bytes(&mut self, what: &str) -> R<&'a [u8]> {
        let n = self.u32(what)? as usize;
        self.take(n, what)
    }
    /// A length that must equal `expect`.
    fn len(&mut self, what: &str, expect: usize) -> R<usize> {
        let n = self.u32(what)? as usize;
        if n != expect {
            return Err(BlobError::Malformed(format!("{what}: {n} entries, the model has {expect}")));
        }
        Ok(n)
    }
    fn f64s(&mut self, what: &str, expect: usize) -> R<Vec<f64>> {
        let n = self.len(what, expect)?;
        (0..n).map(|_| self.f64(what)).collect()
    }
    fn statuses(&mut self, what: &str, expect: usize) -> R<Vec<Status>> {
        let n = self.len(what, expect)?;
        (0..n)
            .map(|_| {
                let c = self.u8(what)?;
                Status::from_code(c as i32).ok_or_else(|| BlobError::Malformed(format!("{what}: status code {c}")))
            })
            .collect()
    }
}

fn counts(m: &Model) -> [usize; 4] {
    [m.nodes.len(), m.links.len(), m.tanks.len(), m.pumps.link.len()]
}

impl State {
    /// Serialise the complete state for `m`, run in `mode`. `ext` is stored
    /// verbatim and returned by [`State::restore`]; callers keep their own
    /// run bookkeeping there (the CLI keeps the dump's hash chain).
    pub fn save(&self, m: &Model, mode: Mode, ext: &[u8]) -> Vec<u8> {
        self.save_hashed(m, model_hash(m), mode, ext)
    }

    /// [`State::save`] with the model hash given: a commanded run stores
    /// the hash of the model as imported, before any command changed it
    /// (the commands are replayed on restore).
    pub fn save_hashed(&self, m: &Model, hash: u64, mode: Mode, ext: &[u8]) -> Vec<u8> {
        // Destructured without `..`: a new State field fails to compile here
        // until it is written to the blob.
        let State {
            node_head,
            node_demand,
            full_demand,
            demand_flow,
            emitter_flow,
            leakage_flow,
            link_flow,
            link_setting,
            link_status,
            old_status,
            tank_v,
            leak_q,
            link_r,
            pump_h0,
            pump_r,
            pump_n,
            solver,
            energy,
            flow_balance,
            halt,
            htime,
            rtime,
        } = self;
        let mut e = Enc(Vec::with_capacity(256 + 8 * (8 * m.nodes.len() + 4 * m.links.len())));
        e.0.extend_from_slice(MAGIC);
        e.u32(FORMAT_VERSION);
        e.u8(mode_code(mode));
        e.bytes(ENGINE_VERSION.as_bytes());
        e.u64(hash);
        for n in counts(m) {
            e.len(n);
        }
        for v in [node_head, node_demand, full_demand, demand_flow, emitter_flow, leakage_flow, link_flow, link_setting]
        {
            e.f64s(v);
        }
        e.statuses(link_status);
        e.statuses(old_status);
        e.f64s(tank_v);
        match leak_q {
            None => e.u8(0),
            Some((qfa, qva)) => {
                e.u8(1);
                e.f64s(qfa);
                e.f64s(qva);
            }
        }
        for v in [link_r, pump_h0, pump_r, pump_n] {
            e.f64s(v);
        }
        let SolverScalars {
            relative_error,
            max_head_error,
            max_flow_change,
            demand_reduction,
            leakage_loss,
            relax_factor,
            dsystem,
            emax,
            iterations,
            deficient_nodes,
        } = *solver;
        for x in [
            relative_error,
            max_head_error,
            max_flow_change,
            demand_reduction,
            leakage_loss,
            relax_factor,
            dsystem,
            emax,
        ] {
            e.f64(x);
        }
        e.i64(iterations);
        e.i64(deficient_nodes);
        e.len(energy.len());
        for p in energy {
            for x in p.fields() {
                e.f64(x);
            }
        }
        for &x in flow_balance {
            e.f64(x);
        }
        e.u8(u8::from(*halt));
        e.i64(*htime);
        e.i64(*rtime);
        e.bytes(ext);
        let sum = fnv1a(FNV_OFFSET, &e.0);
        e.u64(sum);
        e.0
    }

    /// Restore a state saved by [`State::save`] for the same model, prepared
    /// as for the run, in the same mode. Returns the state and the caller's
    /// extension bytes.
    pub fn restore(m: &Model, p: &Prepared, mode: Mode, blob: &[u8]) -> Result<(State, Vec<u8>), BlobError> {
        Self::restore_hashed(m, p, model_hash(m), mode, blob)
    }

    /// [`State::restore`] checking the blob against a given model hash
    /// (see [`State::save_hashed`]).
    pub fn restore_hashed(
        m: &Model,
        p: &Prepared,
        hash: u64,
        mode: Mode,
        blob: &[u8],
    ) -> Result<(State, Vec<u8>), BlobError> {
        if blob.len() < MAGIC.len() + 8 || &blob[..MAGIC.len()] != MAGIC {
            return Err(BlobError::Malformed("no HMSTATE magic".into()));
        }
        let (body, sum) = blob.split_at(blob.len() - 8);
        if fnv1a(FNV_OFFSET, body) != u64::from_le_bytes(sum.try_into().unwrap()) {
            return Err(BlobError::Checksum);
        }
        let mut d = Dec { b: body, at: MAGIC.len() };
        let v = d.u32("format version")?;
        if v != FORMAT_VERSION {
            return Err(BlobError::FormatVersion(v));
        }
        if d.u8("mode")? != mode_code(mode) {
            return Err(BlobError::Mode);
        }
        let ev = d.bytes("engine version")?;
        if ev != ENGINE_VERSION.as_bytes() {
            return Err(BlobError::EngineVersion(String::from_utf8_lossy(ev).into_owned()));
        }
        if d.u64("model hash")? != hash {
            return Err(BlobError::Model);
        }
        for (n, what) in counts(m).into_iter().zip(["nodes", "links", "tanks", "pumps"]) {
            d.len(what, n)?;
        }
        // The shapes a run of this model has.
        let t = State::init(m, p);
        let (nn, nl) = (t.node_head.len(), t.link_flow.len());
        let node_head = d.f64s("node_head", nn)?;
        let node_demand = d.f64s("node_demand", nn)?;
        let full_demand = d.f64s("full_demand", nn)?;
        let demand_flow = d.f64s("demand_flow", nn)?;
        let emitter_flow = d.f64s("emitter_flow", nn)?;
        let leakage_flow = d.f64s("leakage_flow", nn)?;
        let link_flow = d.f64s("link_flow", nl)?;
        let link_setting = d.f64s("link_setting", nl)?;
        let link_status = d.statuses("link_status", nl)?;
        let old_status = d.statuses("old_status", t.old_status.len())?;
        let tank_v = d.f64s("tank_v", t.tank_v.len())?;
        let leak_q = match (d.u8("leak_q")?, &t.leak_q) {
            (0, None) => None,
            (1, Some((a, b))) => Some((d.f64s("qfa", a.len())?, d.f64s("qva", b.len())?)),
            _ => return Err(BlobError::Malformed("leakage carry-overs do not fit the model".into())),
        };
        let link_r = d.f64s("link_r", t.link_r.len())?;
        let pump_h0 = d.f64s("pump_h0", t.pump_h0.len())?;
        let pump_r = d.f64s("pump_r", t.pump_r.len())?;
        let pump_n = d.f64s("pump_n", t.pump_n.len())?;
        let mut f = [0.0; 8];
        for x in &mut f {
            *x = d.f64("solver scalars")?;
        }
        let solver = SolverScalars {
            relative_error: f[0],
            max_head_error: f[1],
            max_flow_change: f[2],
            demand_reduction: f[3],
            leakage_loss: f[4],
            relax_factor: f[5],
            dsystem: f[6],
            emax: f[7],
            iterations: d.i64("iterations")?,
            deficient_nodes: d.i64("deficient_nodes")?,
        };
        let np = d.len("energy", t.energy.len())?;
        let mut energy = Vec::with_capacity(np);
        for _ in 0..np {
            let mut x = [0.0; 8];
            for v in &mut x {
                *v = d.f64("energy")?;
            }
            energy.push(PumpEnergy::from_fields(x));
        }
        let mut flow_balance = [0.0; 8];
        for x in &mut flow_balance {
            *x = d.f64("flow_balance")?;
        }
        let halt = match d.u8("halt")? {
            0 => false,
            1 => true,
            c => return Err(BlobError::Malformed(format!("halt flag {c}"))),
        };
        let htime = d.i64("htime")?;
        let rtime = d.i64("rtime")?;
        let ext = d.bytes("extension")?.to_vec();
        if d.at != body.len() {
            return Err(BlobError::Malformed(format!("{} trailing bytes", body.len() - d.at)));
        }
        let s = State {
            node_head,
            node_demand,
            full_demand,
            demand_flow,
            emitter_flow,
            leakage_flow,
            link_flow,
            link_setting,
            link_status,
            old_status,
            tank_v,
            leak_q,
            link_r,
            pump_h0,
            pump_r,
            pump_n,
            solver,
            energy,
            flow_balance,
            halt,
            htime,
            rtime,
        };
        Ok((s, ext))
    }
}
