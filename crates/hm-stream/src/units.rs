//! Units of hm's own interfaces (docs/INTEGRATION.md §5a).
//!
//! The engine computes in EPANET's internal units (ft, cfs) always: that is
//! D0. The interfaces (streams, catalogs, the C API, Python, WASM, command
//! values, `hm` summaries) offer three unit systems:
//!
//! - [`Units::Metric`] (the default of the bindings): L/s (or another of
//!   EPANET's SI flow units), m, m of water, mm, m/s, m³. A value is
//!   `internal × factor` with EPANET's own constant (`types.h`): one
//!   multiply, so the result is reproducible bit for bit.
//! - [`Units::Model`]: the `.inp`'s units, as the toolkit's
//!   `EN_getnodevalue`/`EN_getlinkvalue` return them, quirks included.
//! - [`Units::Internal`]: the engine's values unchanged (as the `.eor`
//!   dump holds them).

use hm_core::model::field::{DIAM, ELEV, FLOW, HEADLOSS, PRESSURE, VELOCITY, VOLUME};
use hm_core::model::{FlowUnits, HeadLoss, LinkType, Model, PressureUnits, UnitSystem};

/// EPANET's constants (`types.h` at 57d8bd8).
pub mod consts {
    /// `MperFT`
    pub const M_PER_FT: f64 = 0.3048;
    /// `LPSperCFS`
    pub const LPS_PER_CFS: f64 = 28.317;
    /// `LPMperCFS`
    pub const LPM_PER_CFS: f64 = 1699.0;
    /// `MLDperCFS`
    pub const MLD_PER_CFS: f64 = 2.4466;
    /// `CMHperCFS`
    pub const CMH_PER_CFS: f64 = 101.94;
    /// `CMDperCFS`
    pub const CMD_PER_CFS: f64 = 2446.6;
    /// `CMSperCFS`
    pub const CMS_PER_CFS: f64 = 0.028317;
    /// `M3perFT3`
    pub const M3_PER_FT3: f64 = 0.028317;
    /// mm per ft: EPANET's SI diameter factor, `1000.0 * MperFT`.
    pub const MM_PER_FT: f64 = 1000.0 * M_PER_FT;
}
use consts::*;

/// The flow unit of the metric system: EPANET's SI flow units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MetricFlow {
    /// L/s (the default).
    #[default]
    Lps,
    /// L/min.
    Lpm,
    /// ML/day.
    Mld,
    /// m³/h.
    Cmh,
    /// m³/day.
    Cmd,
    /// m³/s.
    Cms,
}

impl MetricFlow {
    /// EPANET's factor from cfs.
    pub fn per_cfs(self) -> f64 {
        match self {
            MetricFlow::Lps => LPS_PER_CFS,
            MetricFlow::Lpm => LPM_PER_CFS,
            MetricFlow::Mld => MLD_PER_CFS,
            MetricFlow::Cmh => CMH_PER_CFS,
            MetricFlow::Cmd => CMD_PER_CFS,
            MetricFlow::Cms => CMS_PER_CFS,
        }
    }

    /// From EPANET's keyword (`LPS`, `LPM`, `MLD`, `CMH`, `CMD`, `CMS`).
    pub fn parse(s: &str) -> Option<MetricFlow> {
        Some(match s.to_ascii_uppercase().as_str() {
            "LPS" => MetricFlow::Lps,
            "LPM" => MetricFlow::Lpm,
            "MLD" => MetricFlow::Mld,
            "CMH" => MetricFlow::Cmh,
            "CMD" => MetricFlow::Cmd,
            "CMS" => MetricFlow::Cms,
            _ => return None,
        })
    }

    /// EPANET's keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            MetricFlow::Lps => "LPS",
            MetricFlow::Lpm => "LPM",
            MetricFlow::Mld => "MLD",
            MetricFlow::Cmh => "CMH",
            MetricFlow::Cmd => "CMD",
            MetricFlow::Cms => "CMS",
        }
    }

    /// The unit's symbol.
    pub fn symbol(self) -> &'static str {
        match self {
            MetricFlow::Lps => "L/s",
            MetricFlow::Lpm => "L/min",
            MetricFlow::Mld => "ML/d",
            MetricFlow::Cmh => "m3/h",
            MetricFlow::Cmd => "m3/d",
            MetricFlow::Cms => "m3/s",
        }
    }
}

/// Units of the values an interface carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Units {
    /// EPANET's internal units (ft, cfs, ft³): the engine's values,
    /// bit-identical to the `.eor` dump.
    Internal,
    /// The `.inp`'s units, as `EN_getnodevalue`/`EN_getlinkvalue` return
    /// them.
    Model,
    /// Metric (§5a): `internal × EPANET's constant`, with this flow unit.
    Metric(MetricFlow),
}

impl Default for Units {
    /// Metric with L/s: the default of hm's interfaces (§5a).
    fn default() -> Self {
        Units::Metric(MetricFlow::Lps)
    }
}

impl Units {
    /// From the names the interfaces use: `metric`, `model`, `internal`,
    /// and for metric an optional flow unit (`LPS`, ..., `CMS`).
    pub fn parse(units: &str, flow: Option<&str>) -> Result<Units, String> {
        let u = match units {
            "metric" => Units::Metric(match flow {
                None => MetricFlow::Lps,
                Some(f) => MetricFlow::parse(f)
                    .ok_or_else(|| format!("flow units: {f} is not one of LPS, LPM, MLD, CMH, CMD, CMS"))?,
            }),
            "model" => Units::Model,
            "internal" => Units::Internal,
            _ => return Err(format!("units: {units} (metric, model or internal)")),
        };
        if flow.is_some() && !matches!(u, Units::Metric(_)) {
            return Err("flow units apply to the metric system only".into());
        }
        Ok(u)
    }

    /// The name (`metric`, `model`, `internal`).
    pub fn name(self) -> &'static str {
        match self {
            Units::Internal => "internal",
            Units::Model => "model",
            Units::Metric(_) => "metric",
        }
    }
}

/// A physical quantity, for conversions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantity {
    /// A flow rate.
    Flow,
    /// Head, elevation, length, tank level.
    Length,
    /// Pressure (as head of water).
    Pressure,
    /// Velocity.
    Velocity,
    /// Volume.
    Volume,
    /// Pipe diameter.
    Diameter,
    /// Head loss of a pump or valve (the toolkit's `HEADLOSS` factor).
    Headloss,
    /// Darcy-Weisbach roughness (mm in metric, millifeet in US models).
    Roughness,
    /// Without units (or carried as stored).
    None,
}

/// The metric factor of a quantity: `metric = internal × factor`.
pub fn metric_factor(q: Quantity, flow: MetricFlow) -> f64 {
    match q {
        Quantity::Flow => flow.per_cfs(),
        Quantity::Length | Quantity::Pressure | Quantity::Velocity | Quantity::Headloss => M_PER_FT,
        Quantity::Volume => M3_PER_FT3,
        Quantity::Diameter | Quantity::Roughness => MM_PER_FT,
        Quantity::None => 1.0,
    }
}

/// The model's factor of a quantity (EPANET's `Ucf`): `model = internal ×
/// factor`. Roughness: millifeet (US) or mm (SI), as `EN_ROUGHNESS`.
pub fn model_factor(q: Quantity, m: &Model) -> f64 {
    let ucf = &m.units.ucf;
    match q {
        Quantity::Flow => ucf[FLOW],
        Quantity::Length => ucf[ELEV],
        Quantity::Pressure => ucf[PRESSURE],
        Quantity::Velocity => ucf[VELOCITY],
        Quantity::Volume => ucf[VOLUME],
        Quantity::Diameter => ucf[DIAM],
        Quantity::Headloss => ucf[HEADLOSS],
        Quantity::Roughness => 1000.0 * ucf[ELEV],
        Quantity::None => 1.0,
    }
}

/// The factor of `units` (internal = 1).
pub fn factor(q: Quantity, units: Units, m: &Model) -> f64 {
    match units {
        Units::Internal => 1.0,
        Units::Model => model_factor(q, m),
        Units::Metric(f) => metric_factor(q, f),
    }
}

/// The quantity of a link's setting (or roughness, for a pipe).
pub fn setting_quantity(m: &Model, k: usize) -> Quantity {
    match m.links.kind[k] {
        LinkType::Prv | LinkType::Psv | LinkType::Pbv => Quantity::Pressure,
        LinkType::Fcv => Quantity::Flow,
        LinkType::Pipe | LinkType::CvPipe if m.hyd.formflag == HeadLoss::DarcyWeisbach => Quantity::Roughness,
        _ => Quantity::None,
    }
}

/// Convert a value given in `units` to the model's units, as an `EN_set*`
/// call takes it: `v × (model factor / factor of units)`. With equal
/// factors (e.g. metric L/s on an L/s model, or `model` itself) the value
/// is unchanged, bit for bit.
pub fn to_model(q: Quantity, v: f64, units: Units, m: &Model) -> f64 {
    convert(q, v, units, Units::Model, m)
}

/// The symbol of a quantity in `units` for model `m` (catalogs).
pub fn symbol(q: Quantity, units: Units, m: &Model) -> String {
    let us = m.units.system == UnitSystem::Us;
    match (units, q) {
        (_, Quantity::None) => String::new(),
        (Units::Metric(f), Quantity::Flow) => f.symbol().into(),
        (Units::Metric(_), Quantity::Length | Quantity::Headloss) => "m".into(),
        (Units::Metric(_), Quantity::Pressure) => "m".into(),
        (Units::Metric(_), Quantity::Velocity) => "m/s".into(),
        (Units::Metric(_), Quantity::Volume) => "m3".into(),
        (Units::Metric(_), Quantity::Diameter | Quantity::Roughness) => "mm".into(),
        (Units::Internal, Quantity::Flow) => "cfs".into(),
        (Units::Internal, Quantity::Length | Quantity::Pressure | Quantity::Headloss | Quantity::Diameter) => {
            "ft".into()
        }
        (Units::Internal, Quantity::Velocity) => "ft/s".into(),
        (Units::Internal, Quantity::Volume) => "ft3".into(),
        (Units::Internal, Quantity::Roughness) => "ft".into(),
        (Units::Model, Quantity::Flow) => match m.units.flow {
            FlowUnits::Cfs => "cfs",
            FlowUnits::Gpm => "gpm",
            FlowUnits::Mgd => "MGD",
            FlowUnits::Imgd => "IMGD",
            FlowUnits::Afd => "AFD",
            FlowUnits::Lps => "L/s",
            FlowUnits::Lpm => "L/min",
            FlowUnits::Mld => "ML/d",
            FlowUnits::Cmh => "m3/h",
            FlowUnits::Cmd => "m3/d",
            FlowUnits::Cms => "m3/s",
        }
        .into(),
        (Units::Model, Quantity::Pressure) => match m.units.pressure {
            PressureUnits::Psi => "psi",
            PressureUnits::Kpa => "kPa",
            PressureUnits::Meters => "m",
            PressureUnits::Bar => "bar",
            PressureUnits::Feet => "ft",
            PressureUnits::Default => {
                if us {
                    "psi"
                } else {
                    "m"
                }
            }
        }
        .into(),
        (Units::Model, Quantity::Length | Quantity::Headloss) => (if us { "ft" } else { "m" }).into(),
        (Units::Model, Quantity::Velocity) => (if us { "ft/s" } else { "m/s" }).into(),
        (Units::Model, Quantity::Volume) => (if us { "ft3" } else { "m3" }).into(),
        (Units::Model, Quantity::Diameter) => (if us { "in" } else { "mm" }).into(),
        (Units::Model, Quantity::Roughness) => (if us { "millifeet" } else { "mm" }).into(),
    }
}

/// Convert a value from one unit system to another (`v × (to / from)`;
/// unchanged when the factors are equal).
pub fn convert(q: Quantity, v: f64, from: Units, to: Units, m: &Model) -> f64 {
    if from == to {
        return v;
    }
    let (a, b) = (factor(q, from, m), factor(q, to, m));
    if a == b { v } else { v * (b / a) }
}

/// An emitter coefficient's flow factor and pressure factor (`ecf`) in a
/// unit system, as `EN_EMITTER` uses them.
fn emitter_factors(units: Units, m: &Model) -> (f64, f64) {
    match units {
        Units::Model => {
            let ecf = if m.units.system == UnitSystem::Us {
                0.4333 * m.hyd.spgrav // PSIperFT * SpGrav
            } else {
                M_PER_FT
            };
            (m.units.ucf[FLOW], ecf)
        }
        Units::Metric(fl) => (fl.per_cfs(), M_PER_FT),
        Units::Internal => (1.0, 1.0),
    }
}

/// A command with its values converted from `from` units to `to` units
/// (docs/COMMANDS.md). With `to` = [`Units::Model`] this is what a session
/// does before applying a command given in its units: the command log then
/// records the model-unit value actually applied, so `hm replay` and the
/// oracle reproduce the run bit for bit whatever unit the caller used.
/// `curve_kinds` are the curves' types after validation
/// (`Prepared::curve_kind`); `libm` is the run's (emitter coefficients
/// convert through EPANET's internal coefficient, with `pow`). Commands
/// naming unknown elements are left as they are (applying them gives
/// EPANET's code).
pub fn command_convert(
    cmd: hm_core::Command,
    from: Units,
    to: Units,
    m: &Model,
    curve_kinds: &[hm_core::model::CurveType],
    libm: &dyn hm_math::Libm,
) -> hm_core::Command {
    use hm_core::Command as C;
    use hm_core::model::CurveType;
    if from == to {
        return cmd;
    }
    let conv = |q, v| convert(q, v, from, to, m);
    match cmd {
        C::LinkSetting { link, value } if link < m.links.len() => {
            C::LinkSetting { link, value: conv(setting_quantity(m, link), value) }
        }
        C::BaseDemand { node, category, value } => C::BaseDemand { node, category, value: conv(Quantity::Flow, value) },
        C::TankLevel { node, value } => C::TankLevel { node, value: conv(Quantity::Length, value) },
        C::Emitter { node, value } if value > 0.0 => {
            // through EPANET's internal coefficient: Ke = (f / v)^Qexp / ecf
            let qexp = m.hyd.qexp;
            let ((f1, e1), (f2, e2)) = (emitter_factors(from, m), emitter_factors(to, m));
            if f1 == f2 && e1 == e2 {
                return cmd;
            }
            let ke = libm.pow(f1 / value, qexp) / e1;
            C::Emitter { node, value: f2 / libm.pow(ke * e2, 1.0 / qexp) }
        }
        C::CurveValue { curve, point, x, y } if curve >= 1 && (curve as usize) <= curve_kinds.len() => {
            let (qx, qy) = match curve_kinds[curve as usize - 1] {
                CurveType::Volume => (Quantity::Length, Quantity::Volume),
                CurveType::Pump => (Quantity::Flow, Quantity::Length),
                CurveType::Efficiency => (Quantity::Flow, Quantity::None),
                CurveType::HeadLoss => (Quantity::Flow, Quantity::Length),
                CurveType::Valve | CurveType::Generic => (Quantity::None, Quantity::None),
            };
            C::CurveValue { curve, point, x: conv(qx, x), y: conv(qy, y) }
        }
        c => c,
    }
}

/// A command given in `units`, converted to the model's units
/// ([`command_convert`] to [`Units::Model`]).
pub fn command_to_model(
    cmd: hm_core::Command,
    units: Units,
    m: &Model,
    curve_kinds: &[hm_core::model::CurveType],
    libm: &dyn hm_math::Libm,
) -> hm_core::Command {
    command_convert(cmd, units, Units::Model, m, curve_kinds, libm)
}
