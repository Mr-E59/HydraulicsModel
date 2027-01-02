//! The array registry: which arrays a dump carries, in which order.
//!
//! The order and names are part of the format: [`step_registry`] and
//! [`iter_registry`] reproduce the `add_spec` calls in `oracle/src/oracle.c`.

use std::fmt;

/// Element type of an exported array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DType {
    /// IEEE-754 binary64, little-endian.
    F64,
    /// Unsigned byte (EPANET status codes).
    U8,
    /// Signed 64-bit integer, little-endian.
    I64,
}

impl DType {
    /// Bytes per element.
    pub fn size(self) -> usize {
        match self {
            DType::F64 | DType::I64 => 8,
            DType::U8 => 1,
        }
    }

    /// Name in the header JSON.
    pub fn name(self) -> &'static str {
        match self {
            DType::F64 => "f64",
            DType::U8 => "u8",
            DType::I64 => "i64",
        }
    }

    /// Parse a header name.
    pub fn parse(s: &str) -> Option<DType> {
        match s {
            "f64" => Some(DType::F64),
            "u8" => Some(DType::U8),
            "i64" => Some(DType::I64),
            _ => None,
        }
    }
}

impl fmt::Display for DType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One registry entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrSpec {
    /// Array name, e.g. `NodeHead`.
    pub name: String,
    /// What the elements index: `scalar`, `node`, `link`, `link+tank`,
    /// `tank`, `pump*8`, `matrow`, `coeff`, `segment`.
    pub kind: String,
    /// Element type.
    pub dtype: DType,
    /// Number of elements; 0 for kind `segment`, whose arrays have as many
    /// elements as the record has segments ([`ArrSpec::len_in`]).
    pub len: usize,
}

impl ArrSpec {
    /// Construct an entry.
    pub fn new(name: &str, kind: &str, dtype: DType, len: usize) -> Self {
        ArrSpec { name: name.to_string(), kind: kind.to_string(), dtype, len }
    }

    /// Size of the array data in bytes.
    pub fn bytes(&self) -> usize {
        self.len * self.dtype.size()
    }

    /// Number of elements in a quality record with `segments` segments.
    pub fn len_in(&self, segments: u32) -> usize {
        if self.kind == "segment" { segments as usize } else { self.len }
    }
}

/// Network sizes recorded in the header (`counts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// All nodes (junctions, then tanks and reservoirs).
    pub nodes: usize,
    /// All links.
    pub links: usize,
    /// Junctions.
    pub junctions: usize,
    /// Tanks plus reservoirs.
    pub tanks: usize,
    /// Pumps.
    pub pumps: usize,
    /// Off-diagonal matrix entries (`Ncoeffs`); 0 when hydraulics did not open.
    pub coeffs: usize,
}

/// The per-step arrays, in registry order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepArray {
    /// `Htime`, `Iterations`, `DeficientNodes` (i64).
    IntScalars,
    /// `RelativeError`, `MaxHeadError`, `MaxFlowChange`, `DemandReduction`,
    /// `LeakageLoss`, `RelaxFactor`, `Dsystem`, `Emax`.
    SolverScalars,
    /// `totalInflow`, `totalOutflow`, `consumerDemand`, `emitterDemand`,
    /// `leakageDemand`, `deficitDemand`, `storageDemand`, `ratio`.
    FlowBalance,
    /// Node heads.
    NodeHead,
    /// Node demands.
    NodeDemand,
    /// Full (requested) demands.
    FullDemand,
    /// Delivered demand flows.
    DemandFlow,
    /// Emitter flows.
    EmitterFlow,
    /// Leakage flows.
    LeakageFlow,
    /// Link flows.
    LinkFlow,
    /// Link settings.
    LinkSetting,
    /// Link statuses (u8).
    LinkStatus,
    /// Previous statuses of links, then tanks (u8).
    OldStatus,
    /// Tank volumes (reservoirs included).
    TankVolume,
    /// Eight energy fields per pump.
    PumpEnergy,
}

impl StepArray {
    /// Every step array in registry order.
    pub const ALL: [StepArray; 15] = [
        StepArray::IntScalars,
        StepArray::SolverScalars,
        StepArray::FlowBalance,
        StepArray::NodeHead,
        StepArray::NodeDemand,
        StepArray::FullDemand,
        StepArray::DemandFlow,
        StepArray::EmitterFlow,
        StepArray::LeakageFlow,
        StepArray::LinkFlow,
        StepArray::LinkSetting,
        StepArray::LinkStatus,
        StepArray::OldStatus,
        StepArray::TankVolume,
        StepArray::PumpEnergy,
    ];

    /// Registry entry for a network of the given size.
    pub fn spec(self, c: &Counts) -> ArrSpec {
        use DType::*;
        let (name, kind, dt, len) = match self {
            StepArray::IntScalars => ("IntScalars", "scalar", I64, 3),
            StepArray::SolverScalars => ("SolverScalars", "scalar", F64, 8),
            StepArray::FlowBalance => ("FlowBalance", "scalar", F64, 8),
            StepArray::NodeHead => ("NodeHead", "node", F64, c.nodes),
            StepArray::NodeDemand => ("NodeDemand", "node", F64, c.nodes),
            StepArray::FullDemand => ("FullDemand", "node", F64, c.nodes),
            StepArray::DemandFlow => ("DemandFlow", "node", F64, c.nodes),
            StepArray::EmitterFlow => ("EmitterFlow", "node", F64, c.nodes),
            StepArray::LeakageFlow => ("LeakageFlow", "node", F64, c.nodes),
            StepArray::LinkFlow => ("LinkFlow", "link", F64, c.links),
            StepArray::LinkSetting => ("LinkSetting", "link", F64, c.links),
            StepArray::LinkStatus => ("LinkStatus", "link", U8, c.links),
            StepArray::OldStatus => ("OldStatus", "link+tank", U8, c.links + c.tanks),
            StepArray::TankVolume => ("TankVolume", "tank", F64, c.tanks),
            StepArray::PumpEnergy => ("PumpEnergy", "pump*8", F64, 8 * c.pumps),
        };
        ArrSpec::new(name, kind, dt, len)
    }
}

/// The step-array registry (`step_arrays` in the header).
pub fn step_registry(c: &Counts) -> Vec<ArrSpec> {
    StepArray::ALL.iter().map(|a| a.spec(c)).collect()
}

/// The iteration-array registry (`iter_arrays`) for `--level iter`; empty
/// for other levels.
pub fn iter_registry(c: &Counts) -> Vec<ArrSpec> {
    use DType::*;
    vec![
        ArrSpec::new("P", "link", F64, c.links),
        ArrSpec::new("Y", "link", F64, c.links),
        ArrSpec::new("Aii", "matrow", F64, c.junctions),
        ArrSpec::new("Aij", "coeff", F64, c.coeffs),
        ArrSpec::new("F", "matrow", F64, c.junctions),
        ArrSpec::new("Xflow", "node", F64, c.nodes),
        ArrSpec::new("LinkFlow", "link", F64, c.links),
        ArrSpec::new("NodeHead", "node", F64, c.nodes),
        ArrSpec::new("LinkStatus", "link", U8, c.links),
    ]
}

/// The quality arrays (`quality_arrays` in the header of a dump made with
/// `--quality`), in the order of `quality_specs` in `oracle/src/oracle.c`.
pub fn quality_registry(c: &Counts) -> Vec<ArrSpec> {
    use DType::*;
    vec![
        ArrSpec::new("QualIntScalars", "scalar", I64, 2),
        ArrSpec::new("NodeQual", "node", F64, c.nodes),
        ArrSpec::new("LinkQual", "link", F64, c.links),
        ArrSpec::new("TankQual", "tank", F64, c.tanks),
        ArrSpec::new("SegCount", "link+tank", I64, c.links + c.tanks),
        ArrSpec::new("SegVolume", "segment", F64, 0),
        ArrSpec::new("SegConc", "segment", F64, 0),
        ArrSpec::new("PipeRate", "link", F64, c.links),
        ArrSpec::new("SourceMass", "node", F64, c.nodes),
        ArrSpec::new("MassBalance", "scalar", F64, 6),
        ArrSpec::new("ReactTotals", "scalar", F64, 4),
    ]
}

/// Element names of the scalar arrays, for labels in diffs.
pub fn scalar_names(array: &str) -> &'static [&'static str] {
    match array {
        "IntScalars" => &["Htime", "Iterations", "DeficientNodes"],
        "SolverScalars" => &[
            "RelativeError",
            "MaxHeadError",
            "MaxFlowChange",
            "DemandReduction",
            "LeakageLoss",
            "RelaxFactor",
            "Dsystem",
            "Emax",
        ],
        "FlowBalance" => &[
            "totalInflow",
            "totalOutflow",
            "consumerDemand",
            "emitterDemand",
            "leakageDemand",
            "deficitDemand",
            "storageDemand",
            "ratio",
        ],
        "QualIntScalars" => &["Qtime", "segCount"],
        "MassBalance" => &["initial", "inflow", "outflow", "reacted", "final", "ratio"],
        "ReactTotals" => &["Wbulk", "Wwall", "Wtank", "Wsource"],
        _ => &[],
    }
}

/// Field names of the eight `PumpEnergy` values per pump.
pub const PUMP_ENERGY_FIELDS: [&str; 8] =
    ["TimeOnLine", "Efficiency", "KwHrsPerFlow", "KwHrs", "MaxKwatts", "TotalCost", "CurrentPower", "CurrentEffic"];

/// Borrowed array data of any dtype, as an engine exports it.
#[derive(Clone, Copy, Debug)]
pub enum ArrayData<'a> {
    /// f64 values.
    F64(&'a [f64]),
    /// u8 values.
    U8(&'a [u8]),
    /// i64 values.
    I64(&'a [i64]),
    /// Already-encoded little-endian bytes (e.g. read back from a dump).
    Raw(&'a [u8]),
}

impl ArrayData<'_> {
    /// Size in bytes once encoded.
    pub fn bytes(&self) -> usize {
        match self {
            ArrayData::F64(v) => v.len() * 8,
            ArrayData::I64(v) => v.len() * 8,
            ArrayData::U8(v) | ArrayData::Raw(v) => v.len(),
        }
    }

    /// The dtype, or `None` for raw bytes.
    pub fn dtype(&self) -> Option<DType> {
        match self {
            ArrayData::F64(_) => Some(DType::F64),
            ArrayData::I64(_) => Some(DType::I64),
            ArrayData::U8(_) => Some(DType::U8),
            ArrayData::Raw(_) => None,
        }
    }

    /// Array hash (as over the encoded bytes).
    pub fn hash(&self) -> u64 {
        use crate::hash::*;
        match self {
            ArrayData::F64(v) => hash_f64s(FNV_INIT, v),
            ArrayData::I64(v) => hash_i64s(FNV_INIT, v),
            ArrayData::U8(v) | ArrayData::Raw(v) => hash_bytes(FNV_INIT, v),
        }
    }

    /// Append the little-endian encoding to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            ArrayData::F64(v) => v.iter().for_each(|x| out.extend_from_slice(&x.to_le_bytes())),
            ArrayData::I64(v) => v.iter().for_each(|x| out.extend_from_slice(&x.to_le_bytes())),
            ArrayData::U8(v) | ArrayData::Raw(v) => out.extend_from_slice(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_order_and_lengths() {
        let c = Counts { nodes: 11, links: 13, junctions: 9, tanks: 2, pumps: 1, coeffs: 14 };
        let r = step_registry(&c);
        let names: Vec<&str> = r.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "IntScalars",
                "SolverScalars",
                "FlowBalance",
                "NodeHead",
                "NodeDemand",
                "FullDemand",
                "DemandFlow",
                "EmitterFlow",
                "LeakageFlow",
                "LinkFlow",
                "LinkSetting",
                "LinkStatus",
                "OldStatus",
                "TankVolume",
                "PumpEnergy"
            ]
        );
        assert_eq!(r[12].len, 15);
        assert_eq!(r[14].bytes(), 64);
        assert_eq!(iter_registry(&c)[3].len, 14);
    }
}
