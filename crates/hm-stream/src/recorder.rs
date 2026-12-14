//! A consumer that rebuilds the `.eor` dump's hashes from a recorded
//! stream: the gate that a stream carries exactly the engine's values
//! (docs/INTEGRATION.md §10, M11).
//!
//! Fed with the snapshots of a [`crate::Spec::everything`] subscription
//! (internal units, every step after `run_h`), it hashes each step's
//! arrays exactly as `oracle/src/oracle.c` does, so its run hash equals
//! the manifest's only if every recorded value has the engine's bits.

use crate::field::Field;
use crate::ring::Snapshot;
use hm_core::StepPhase;
use hm_oracle_format::hash::{FNV_INIT, hash_bytes, hash_f64s, hash_i64s, hash_word, step_hash};
use hm_oracle_format::{Resume, StepArray};

/// The field carrying each `.eor` step array, in the dump's order.
pub const STEP_ARRAY_FIELDS: [(StepArray, Field); 15] = [
    (StepArray::IntScalars, Field::IntScalars),
    (StepArray::SolverScalars, Field::SolverScalars),
    (StepArray::FlowBalance, Field::FlowBalance),
    (StepArray::NodeHead, Field::Head),
    (StepArray::NodeDemand, Field::Demand),
    (StepArray::FullDemand, Field::DemandFull),
    (StepArray::DemandFlow, Field::DemandDelivered),
    (StepArray::EmitterFlow, Field::EmitterFlow),
    (StepArray::LeakageFlow, Field::LeakageFlow),
    (StepArray::LinkFlow, Field::Flow),
    (StepArray::LinkSetting, Field::Setting),
    (StepArray::LinkStatus, Field::Status),
    (StepArray::OldStatus, Field::OldStatus),
    (StepArray::TankVolume, Field::TankVolume),
    (StepArray::PumpEnergy, Field::PumpEnergy),
];

/// Rebuilds step and run hashes from snapshots.
#[derive(Clone, Debug)]
pub struct EorRecorder {
    /// Steps recorded (including those before a resume).
    pub steps: u32,
    /// Run hash so far.
    pub run_hash: u64,
    /// Last nonzero code.
    pub last_code: i32,
    /// The hash of every recorded step, in order.
    pub step_hashes: Vec<u64>,
    bytes: Vec<u8>,
    ints: Vec<i64>,
}

impl Default for EorRecorder {
    fn default() -> Self {
        Self::new(None)
    }
}

impl EorRecorder {
    /// Start a run, or continue one paused at `resume` (the dump's chain).
    pub fn new(resume: Option<Resume>) -> Self {
        let r = resume.unwrap_or(Resume { step: 0, run_hash: FNV_INIT, last_code: 0 });
        EorRecorder {
            steps: r.step,
            run_hash: r.run_hash,
            last_code: r.last_code,
            step_hashes: vec![],
            bytes: vec![],
            ints: vec![],
        }
    }

    /// The hash of one array of a snapshot.
    pub fn array_hash(&mut self, s: &Snapshot, a: StepArray) -> Result<u64, String> {
        let f = STEP_ARRAY_FIELDS.iter().find(|(x, _)| *x == a).unwrap().1;
        let v = s.field(f).ok_or_else(|| format!("field {} not subscribed", f.name()))?;
        Ok(match a {
            StepArray::LinkStatus | StepArray::OldStatus => {
                self.bytes.clear();
                self.bytes.extend(v.iter().map(|&x| x as u8));
                hash_bytes(FNV_INIT, &self.bytes)
            }
            StepArray::IntScalars => {
                self.ints.clear();
                self.ints.extend(v.iter().map(|&x| x as i64));
                hash_i64s(FNV_INIT, &self.ints)
            }
            _ => hash_f64s(FNV_INIT, v),
        })
    }

    /// Add one snapshot (must be a [`StepPhase::Solved`] one with every
    /// field). Returns its step hash.
    pub fn push(&mut self, s: &Snapshot) -> Result<u64, String> {
        if s.phase != StepPhase::Solved {
            return Err("the recorder takes snapshots after run_h".into());
        }
        if s.skipped != 0 {
            return Err(format!("{} snapshots were skipped: record mode is needed", s.skipped));
        }
        if s.step != self.steps as u64 {
            return Err(format!("expected step {}, got {}", self.steps, s.step));
        }
        let mut hs = [0u64; 15];
        for (i, (a, _)) in STEP_ARRAY_FIELDS.iter().enumerate() {
            hs[i] = self.array_hash(s, *a)?;
        }
        let h = step_hash(&hs);
        self.run_hash = hash_word(self.run_hash, h);
        self.steps += 1;
        if s.code != 0 {
            self.last_code = s.code;
        }
        self.step_hashes.push(h);
        Ok(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashing_matches_the_dump_hash() {
        // the same bytes through both paths
        let v = [1.5f64, -2.0, 0.0];
        let mut b = vec![];
        for x in v {
            b.extend_from_slice(&x.to_le_bytes());
        }
        assert_eq!(hash_f64s(FNV_INIT, &v), hash_bytes(FNV_INIT, &b));
    }
}
