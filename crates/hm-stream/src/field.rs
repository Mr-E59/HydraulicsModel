//! What a subscription can carry: fields, their domains and how each value
//! is read from the engine state (docs/INTEGRATION.md §5).
//!
//! Every value is carried as `f64` in the snapshot ring (status codes and
//! integer scalars are exact in an `f64`); the Arrow encoder gives codes
//! their `uint8`/`int64` types and narrows to `f32` on request, on the
//! reader's side.

use hm_core::model::field::{ELEV, FLOW, HEAD, HEADLOSS, PRESSURE, VELOCITY, VOLUME};
use hm_core::model::{HeadLoss, LinkType, MISSING, Status};
use hm_core::{Model, State};

/// The elements a field has one value (or [`Field::width`] values) for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Domain {
    /// Nodes (subject to the subscription's node selection).
    Node,
    /// Links (subject to the link selection).
    Link,
    /// Tanks and reservoirs, all, in model order.
    Tank,
    /// Links, then tanks (`OldStatus`), all.
    LinkTank,
    /// Pumps, all, in model order.
    Pump,
    /// Run-wide values.
    Scalar,
}

impl Domain {
    /// Stream name of the domain.
    pub fn name(self) -> &'static str {
        match self {
            Domain::Node => "nodes",
            Domain::Link => "links",
            Domain::Tank => "tanks",
            Domain::LinkTank => "links_tanks",
            Domain::Pump => "pumps",
            Domain::Scalar => "scalars",
        }
    }
}

/// Units of the values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    /// EPANET's internal units (ft, cfs, ft³): bit-identical to the `.eor`
    /// dumps (and the oracle) for the raw state fields.
    Internal,
    /// The model's units, as `EN_getnodevalue`/`EN_getlinkvalue` return
    /// them (one multiply per value).
    Model,
}

/// A field a subscription can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    /// Node head (`NodeHead`).
    Head,
    /// Pressure: head minus elevation.
    Pressure,
    /// Node demand (`NodeDemand`; tanks: net inflow).
    Demand,
    /// Required consumer demand (`FullDemand`).
    DemandFull,
    /// Delivered consumer demand (`DemandFlow`).
    DemandDelivered,
    /// Emitter flow.
    EmitterFlow,
    /// Leakage flow.
    LeakageFlow,
    /// Tank volume (tanks and reservoirs).
    TankVolume,
    /// Link flow (`LinkFlow`; model units: 0 for a closed link, as `EN_FLOW`).
    Flow,
    /// Flow velocity (`EN_VELOCITY`; 0 for pumps and closed links).
    Velocity,
    /// Head loss (`EN_HEADLOSS`; 0 for closed links).
    Headloss,
    /// Link status code (`StatusType`).
    Status,
    /// Link setting (`LinkSetting`; model units as `EN_SETTING`).
    Setting,
    /// Previous status of links, then tanks (`OldStatus`).
    OldStatus,
    /// Pump power (`CurrentPower`, kW).
    EnergyPower,
    /// The eight energy statistics per pump (`Senergy`, `.eor` order).
    PumpEnergy,
    /// `Htime`, `Iterations`, `DeficientNodes`.
    IntScalars,
    /// The solver scalars of the `.eor` dump.
    SolverScalars,
    /// The flow balance.
    FlowBalance,
}

impl Field {
    /// Every field, in a fixed order.
    pub const ALL: [Field; 19] = [
        Field::Head,
        Field::Pressure,
        Field::Demand,
        Field::DemandFull,
        Field::DemandDelivered,
        Field::EmitterFlow,
        Field::LeakageFlow,
        Field::TankVolume,
        Field::Flow,
        Field::Velocity,
        Field::Headloss,
        Field::Status,
        Field::Setting,
        Field::OldStatus,
        Field::EnergyPower,
        Field::PumpEnergy,
        Field::IntScalars,
        Field::SolverScalars,
        Field::FlowBalance,
    ];

    /// Column name.
    pub fn name(self) -> &'static str {
        match self {
            Field::Head => "head",
            Field::Pressure => "pressure",
            Field::Demand => "demand",
            Field::DemandFull => "demand_full",
            Field::DemandDelivered => "demand_delivered",
            Field::EmitterFlow => "emitter_flow",
            Field::LeakageFlow => "leakage_flow",
            Field::TankVolume => "tank_volume",
            Field::Flow => "flow",
            Field::Velocity => "velocity",
            Field::Headloss => "headloss",
            Field::Status => "status",
            Field::Setting => "setting",
            Field::OldStatus => "old_status",
            Field::EnergyPower => "energy_power",
            Field::PumpEnergy => "energy",
            Field::IntScalars => "int_scalars",
            Field::SolverScalars => "solver_scalars",
            Field::FlowBalance => "flow_balance",
        }
    }

    /// The field with this column name.
    pub fn from_name(s: &str) -> Option<Field> {
        Field::ALL.into_iter().find(|f| f.name() == s)
    }

    /// Its domain.
    pub fn domain(self) -> Domain {
        use Field::*;
        match self {
            Head | Pressure | Demand | DemandFull | DemandDelivered | EmitterFlow | LeakageFlow => Domain::Node,
            TankVolume => Domain::Tank,
            Flow | Velocity | Headloss | Status | Setting => Domain::Link,
            OldStatus => Domain::LinkTank,
            EnergyPower | PumpEnergy => Domain::Pump,
            IntScalars | SolverScalars | FlowBalance => Domain::Scalar,
        }
    }

    /// Values per element: 8 for [`Field::PumpEnergy`]; for scalars, the
    /// number of scalars; else 1.
    pub fn width(self) -> usize {
        match self {
            Field::PumpEnergy | Field::SolverScalars | Field::FlowBalance => 8,
            Field::IntScalars => 3,
            _ => 1,
        }
    }

    /// The Arrow type the values have: a status code, an integer, or a float.
    pub fn kind(self) -> ValueKind {
        match self {
            Field::Status | Field::OldStatus => ValueKind::Code,
            Field::IntScalars => ValueKind::Int,
            _ => ValueKind::Float,
        }
    }

    /// Whether a value can change only when the run's discrete state does
    /// (statuses, settings): a reader may send only changes.
    pub fn change_only(self) -> bool {
        matches!(self, Field::Status | Field::Setting | Field::OldStatus)
    }
}

/// The type of a field's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// `f64` (or `f32` on request).
    Float,
    /// A status code (`uint8`).
    Code,
    /// An integer (`int64`).
    Int,
}

/// Number of elements of a domain (before selection).
pub fn domain_len(m: &Model, d: Domain) -> usize {
    match d {
        Domain::Node => m.nodes.len(),
        Domain::Link => m.links.len(),
        Domain::Tank => m.tanks.len(),
        Domain::LinkTank => m.links.len() + m.tanks.len(),
        Domain::Pump => m.pumps.link.len(),
        Domain::Scalar => 1,
    }
}

const PI: f64 = std::f64::consts::PI;

/// Value of a per-node field at node `i`.
#[inline]
fn node_value(f: Field, u: Units, m: &Model, s: &State, i: usize) -> f64 {
    let ucf = &m.units.ucf;
    let model = u == Units::Model;
    match f {
        Field::Head => {
            if model {
                s.node_head[i] * ucf[HEAD]
            } else {
                s.node_head[i]
            }
        }
        Field::Pressure => {
            let p = s.node_head[i] - m.nodes.el[i];
            if model { p * ucf[PRESSURE] } else { p }
        }
        Field::Demand | Field::DemandFull | Field::DemandDelivered | Field::EmitterFlow | Field::LeakageFlow => {
            let v = match f {
                Field::Demand => s.node_demand[i],
                Field::DemandFull => s.full_demand[i],
                Field::DemandDelivered => s.demand_flow[i],
                Field::EmitterFlow => s.emitter_flow[i],
                _ => s.leakage_flow[i],
            };
            if model { v * ucf[FLOW] } else { v }
        }
        _ => unreachable!("not a node field"),
    }
}

/// Value of a per-link field at link `k`.
#[inline]
fn link_value(f: Field, u: Units, m: &Model, s: &State, k: usize) -> f64 {
    let ucf = &m.units.ucf;
    let model = u == Units::Model;
    let closed = s.link_status[k] <= Status::Closed;
    let kind = m.links.kind[k];
    match f {
        Field::Flow => {
            if !model {
                s.link_flow[k]
            } else if closed {
                0.0
            } else {
                s.link_flow[k] * ucf[FLOW]
            }
        }
        Field::Velocity => {
            if kind == LinkType::Pump || closed {
                0.0
            } else {
                let d = m.links.diam[k];
                let v = s.link_flow[k].abs() / (PI * (d * d) / 4.0);
                if model { v * ucf[VELOCITY] } else { v }
            }
        }
        Field::Headloss => {
            if closed {
                0.0
            } else {
                let mut h = s.node_head[m.links.n1[k] as usize] - s.node_head[m.links.n2[k] as usize];
                if kind != LinkType::Pump {
                    h = h.abs();
                }
                if model { h * ucf[HEADLOSS] } else { h }
            }
        }
        Field::Status => s.link_status[k].code() as f64,
        Field::Setting => {
            let v = s.link_setting[k];
            if !model {
                return v;
            }
            match kind {
                LinkType::Pipe | LinkType::CvPipe => {
                    // EN_ROUGHNESS
                    let kc = m.links.kc[k];
                    if m.hyd.formflag == HeadLoss::DarcyWeisbach { kc * (1000.0 * ucf[ELEV]) } else { kc }
                }
                _ => {
                    let v = if v == MISSING { 0.0 } else { v };
                    match kind {
                        LinkType::Prv | LinkType::Psv | LinkType::Pbv => v * ucf[PRESSURE],
                        LinkType::Fcv => v * ucf[FLOW],
                        _ => v,
                    }
                }
            }
        }
        _ => unreachable!("not a link field"),
    }
}

/// Fill `out` with field `f` for the elements `sel` (`None` = all), from
/// state `s` of model `m`. `out` has exactly the right length. No
/// allocation.
pub fn fill(f: Field, u: Units, m: &Model, s: &State, sel: Option<&[u32]>, out: &mut [f64]) {
    match f.domain() {
        Domain::Node => {
            // raw fields of all nodes are a block copy
            if sel.is_none() && u == Units::Internal {
                let src = match f {
                    Field::Head => Some(&s.node_head),
                    Field::Demand => Some(&s.node_demand),
                    Field::DemandFull => Some(&s.full_demand),
                    Field::DemandDelivered => Some(&s.demand_flow),
                    Field::EmitterFlow => Some(&s.emitter_flow),
                    Field::LeakageFlow => Some(&s.leakage_flow),
                    _ => None,
                };
                if let Some(src) = src {
                    out.copy_from_slice(src);
                    return;
                }
            }
            match sel {
                None => {
                    for (i, o) in out.iter_mut().enumerate() {
                        *o = node_value(f, u, m, s, i);
                    }
                }
                Some(ix) => {
                    for (o, &i) in out.iter_mut().zip(ix) {
                        *o = node_value(f, u, m, s, i as usize);
                    }
                }
            }
        }
        Domain::Link => {
            if sel.is_none() && u == Units::Internal {
                let src = match f {
                    Field::Flow => Some(&s.link_flow),
                    Field::Setting => Some(&s.link_setting),
                    _ => None,
                };
                if let Some(src) = src {
                    out.copy_from_slice(src);
                    return;
                }
            }
            match sel {
                None => {
                    for (k, o) in out.iter_mut().enumerate() {
                        *o = link_value(f, u, m, s, k);
                    }
                }
                Some(ix) => {
                    for (o, &k) in out.iter_mut().zip(ix) {
                        *o = link_value(f, u, m, s, k as usize);
                    }
                }
            }
        }
        Domain::Tank => {
            let c = if u == Units::Model { m.units.ucf[VOLUME] } else { 1.0 };
            if u == Units::Internal {
                out.copy_from_slice(&s.tank_v);
            } else {
                for (o, &v) in out.iter_mut().zip(&s.tank_v) {
                    *o = v * c;
                }
            }
        }
        Domain::LinkTank => {
            for (o, x) in out.iter_mut().zip(&s.old_status) {
                *o = x.code() as f64;
            }
        }
        Domain::Pump => match f {
            Field::EnergyPower => {
                for (o, e) in out.iter_mut().zip(&s.energy) {
                    *o = e.current_power;
                }
            }
            _ => {
                for (o, e) in out.chunks_exact_mut(8).zip(&s.energy) {
                    o.copy_from_slice(&e.fields());
                }
            }
        },
        Domain::Scalar => match f {
            Field::IntScalars => {
                out[0] = s.htime as f64;
                out[1] = s.solver.iterations as f64;
                out[2] = s.solver.deficient_nodes as f64;
            }
            Field::SolverScalars => {
                let v = &s.solver;
                out.copy_from_slice(&[
                    v.relative_error,
                    v.max_head_error,
                    v.max_flow_change,
                    v.demand_reduction,
                    v.leakage_loss,
                    v.relax_factor,
                    v.dsystem,
                    v.emax,
                ]);
            }
            _ => out.copy_from_slice(&s.flow_balance),
        },
    }
}
