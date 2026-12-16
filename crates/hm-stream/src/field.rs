//! What a subscription can carry: fields, their domains and how each value
//! is read from the engine state (docs/INTEGRATION.md §5).
//!
//! Every value is carried as `f64` in the snapshot ring (status codes and
//! integer scalars are exact in an `f64`); the Arrow encoder gives codes
//! their `uint8`/`int64` types and narrows to `f32` on request, on the
//! reader's side.

use crate::units::{Quantity, metric_factor, setting_quantity};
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

pub use crate::units::Units;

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
    /// Head loss across the link (`EN_HEADLOSS`; 0 for closed links).
    Headloss,
    /// Unit head loss as EPANET reports it: per 1000 of length for pipes
    /// (m per 1000 m, the same number in every unit system), the head loss
    /// for pumps and valves; 0 for closed links.
    UnitHeadloss,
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
    pub const ALL: [Field; 20] = [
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
        Field::UnitHeadloss,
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
            Field::UnitHeadloss => "unit_headloss",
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
            Flow | Velocity | Headloss | UnitHeadloss | Status | Setting => Domain::Link,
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

/// The quantity of a field's values (for link fields, of link `k`; for
/// fields whose quantity differs by element type).
pub fn quantity(f: Field, m: &Model, k: usize) -> Quantity {
    match f {
        Field::Head => Quantity::Length,
        Field::Pressure => Quantity::Pressure,
        Field::Demand | Field::DemandFull | Field::DemandDelivered | Field::EmitterFlow | Field::LeakageFlow => {
            Quantity::Flow
        }
        Field::TankVolume => Quantity::Volume,
        Field::Flow => Quantity::Flow,
        Field::Velocity => Quantity::Velocity,
        Field::Headloss => Quantity::Headloss,
        Field::UnitHeadloss => {
            if m.links.kind[k] <= LinkType::Pipe {
                Quantity::None
            } else {
                Quantity::Headloss
            }
        }
        Field::Setting => setting_quantity(m, k),
        _ => Quantity::None,
    }
}

/// The engine's (internal) value of a node field.
#[inline]
fn node_internal(f: Field, m: &Model, s: &State, i: usize) -> f64 {
    match f {
        Field::Head => s.node_head[i],
        Field::Pressure => s.node_head[i] - m.nodes.el[i],
        Field::Demand => s.node_demand[i],
        Field::DemandFull => s.full_demand[i],
        Field::DemandDelivered => s.demand_flow[i],
        Field::EmitterFlow => s.emitter_flow[i],
        Field::LeakageFlow => s.leakage_flow[i],
        _ => unreachable!("not a node field"),
    }
}

/// The toolkit's value of a node field (`EN_getnodevalue`).
#[inline]
fn node_model(f: Field, m: &Model, s: &State, i: usize) -> f64 {
    let ucf = &m.units.ucf;
    match f {
        Field::Head => s.node_head[i] * ucf[HEAD],
        Field::Pressure => (s.node_head[i] - m.nodes.el[i]) * ucf[PRESSURE],
        _ => node_internal(f, m, s, i) * ucf[FLOW],
    }
}

/// The head loss across link `k` (0 if closed; pumps keep the sign).
#[inline]
fn head_loss(m: &Model, s: &State, k: usize) -> f64 {
    let mut h = s.node_head[m.links.n1[k] as usize] - s.node_head[m.links.n2[k] as usize];
    if m.links.kind[k] != LinkType::Pump {
        h = h.abs();
    }
    h
}

/// The engine's (internal) value of a link field.
#[inline]
fn link_internal(f: Field, m: &Model, s: &State, k: usize) -> f64 {
    let closed = s.link_status[k] <= Status::Closed;
    let kind = m.links.kind[k];
    match f {
        Field::Flow => s.link_flow[k],
        Field::Velocity => {
            if kind == LinkType::Pump || closed {
                0.0
            } else {
                let d = m.links.diam[k];
                s.link_flow[k].abs() / (PI * (d * d) / 4.0)
            }
        }
        Field::Headloss => {
            if closed {
                0.0
            } else {
                head_loss(m, s, k)
            }
        }
        Field::UnitHeadloss => {
            if closed {
                0.0
            } else if kind <= LinkType::Pipe {
                1000.0 * head_loss(m, s, k) / m.links.len[k]
            } else {
                head_loss(m, s, k)
            }
        }
        Field::Status => s.link_status[k].code() as f64,
        Field::Setting => s.link_setting[k],
        _ => unreachable!("not a link field"),
    }
}

/// The toolkit's value of a link field (`EN_getlinkvalue`; unit head loss
/// as EPANET's report computes it).
#[inline]
fn link_model(f: Field, m: &Model, s: &State, k: usize) -> f64 {
    let ucf = &m.units.ucf;
    let closed = s.link_status[k] <= Status::Closed;
    let kind = m.links.kind[k];
    match f {
        Field::Flow => {
            if closed {
                0.0
            } else {
                s.link_flow[k] * ucf[FLOW]
            }
        }
        Field::Velocity => link_internal(f, m, s, k) * ucf[VELOCITY],
        Field::Headloss => link_internal(f, m, s, k) * ucf[HEADLOSS],
        Field::UnitHeadloss => {
            let h = link_internal(f, m, s, k);
            if kind <= LinkType::Pipe { h } else { h * ucf[HEADLOSS] }
        }
        Field::Status => s.link_status[k].code() as f64,
        Field::Setting => match kind {
            LinkType::Pipe | LinkType::CvPipe => {
                // EN_ROUGHNESS
                let kc = m.links.kc[k];
                if m.hyd.formflag == HeadLoss::DarcyWeisbach { kc * (1000.0 * ucf[ELEV]) } else { kc }
            }
            _ => {
                let v = s.link_setting[k];
                let v = if v == MISSING { 0.0 } else { v };
                match kind {
                    LinkType::Prv | LinkType::Psv | LinkType::Pbv => v * ucf[PRESSURE],
                    LinkType::Fcv => v * ucf[FLOW],
                    _ => v,
                }
            }
        },
        _ => unreachable!("not a link field"),
    }
}

/// The metric value of a link field: `internal × factor` (a setting that
/// is `MISSING` stays `MISSING`).
#[inline]
fn link_metric(f: Field, flow: crate::units::MetricFlow, m: &Model, s: &State, k: usize) -> f64 {
    let v = link_internal(f, m, s, k);
    if f == Field::Setting && v == MISSING {
        return v;
    }
    v * metric_factor(quantity(f, m, k), flow)
}

/// Fill `out` with field `f` for the elements `sel` (`None` = all), from
/// state `s` of model `m`. `out` has exactly the right length. No
/// allocation.
pub fn fill(f: Field, u: Units, m: &Model, s: &State, sel: Option<&[u32]>, out: &mut [f64]) {
    match f.domain() {
        Domain::Node => {
            // raw fields of all nodes are a block copy (internal) or one
            // multiply per value (metric)
            let src = match f {
                Field::Head => Some(&s.node_head),
                Field::Demand => Some(&s.node_demand),
                Field::DemandFull => Some(&s.full_demand),
                Field::DemandDelivered => Some(&s.demand_flow),
                Field::EmitterFlow => Some(&s.emitter_flow),
                Field::LeakageFlow => Some(&s.leakage_flow),
                _ => None,
            };
            match (u, sel, src) {
                (Units::Internal, None, Some(src)) => out.copy_from_slice(src),
                (Units::Metric(fl), None, Some(src)) => {
                    let c = metric_factor(quantity(f, m, 0), fl);
                    for (o, &v) in out.iter_mut().zip(src.iter()) {
                        *o = v * c;
                    }
                }
                _ => {
                    let c = match u {
                        Units::Metric(fl) => metric_factor(quantity(f, m, 0), fl),
                        _ => 1.0,
                    };
                    let one = |i: usize| match u {
                        Units::Internal => node_internal(f, m, s, i),
                        Units::Metric(_) => node_internal(f, m, s, i) * c,
                        Units::Model => node_model(f, m, s, i),
                    };
                    match sel {
                        None => {
                            for (i, o) in out.iter_mut().enumerate() {
                                *o = one(i);
                            }
                        }
                        Some(ix) => {
                            for (o, &i) in out.iter_mut().zip(ix) {
                                *o = one(i as usize);
                            }
                        }
                    }
                }
            }
        }
        Domain::Link => {
            if sel.is_none() {
                let src = match f {
                    Field::Flow => Some(&s.link_flow),
                    Field::Setting => Some(&s.link_setting),
                    _ => None,
                };
                match (u, src) {
                    (Units::Internal, Some(src)) => {
                        out.copy_from_slice(src);
                        return;
                    }
                    (Units::Metric(fl), Some(src)) if f == Field::Flow => {
                        // one multiply per value, vectorised
                        let c = metric_factor(Quantity::Flow, fl);
                        for (o, &v) in out.iter_mut().zip(src.iter()) {
                            *o = v * c;
                        }
                        return;
                    }
                    _ => {}
                }
            }
            // a factor for the whole column where the quantity does not
            // depend on the link's type
            let c = match (u, f) {
                (Units::Metric(fl), Field::Flow | Field::Velocity | Field::Headloss) => {
                    Some(metric_factor(quantity(f, m, 0), fl))
                }
                _ => None,
            };
            let one = |k: usize| match (u, c) {
                (Units::Internal, _) => link_internal(f, m, s, k),
                (Units::Metric(_), Some(c)) => link_internal(f, m, s, k) * c,
                (Units::Metric(fl), None) => link_metric(f, fl, m, s, k),
                (Units::Model, _) => link_model(f, m, s, k),
            };
            match sel {
                None => {
                    for (k, o) in out.iter_mut().enumerate() {
                        *o = one(k);
                    }
                }
                Some(ix) => {
                    for (o, &k) in out.iter_mut().zip(ix) {
                        *o = one(k as usize);
                    }
                }
            }
        }
        Domain::Tank => match u {
            Units::Internal => out.copy_from_slice(&s.tank_v),
            Units::Metric(fl) => {
                let c = metric_factor(Quantity::Volume, fl);
                for (o, &v) in out.iter_mut().zip(&s.tank_v) {
                    *o = v * c;
                }
            }
            // EN_TANKVOLUME: the volume at the current head
            Units::Model => {
                let c = m.units.ucf[VOLUME];
                for (t, o) in out.iter_mut().enumerate() {
                    let h = s.node_head[m.tanks.node[t] as usize];
                    *o = hm_core::solver::tank_volume_at(m, t, h) * c;
                }
            }
        },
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
