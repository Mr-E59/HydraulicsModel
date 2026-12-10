//! The imported network and the importer interface.

use std::fmt;

pub mod api;
pub mod canon;
pub mod errors;
pub mod types;

pub use api::TimeParam;

pub use types::*;

/// A network as imported, in EPANET's internal units (feet, cfs, seconds),
/// holding exactly what EPANET holds after `EN_open`. Immutable once built
/// (apart from the API-style overrides below, applied before a run).
///
/// Layout: struct of arrays. Nodes are ordered as EPANET orders them
/// (junctions, then tanks and reservoirs, in input order); links in input
/// order. Node and link indexes are 0-based `u32`. A pattern reference is
/// EPANET's pattern index (0 = the built-in pattern with the single factor
/// 1.0, stored at `patterns[0]`). Cold data (IDs, tags, names, coordinates)
/// lives in [`ModelMeta`].
///
/// Values that EPANET derives only when hydraulics open (`EN_openH`:
/// pump curve fits; `EN_initH`: pipe resistance) are not here: they belong
/// to `Prepared`.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// Node fields.
    pub nodes: Nodes,
    /// Link fields.
    pub links: Links,
    /// Tanks and reservoirs (EPANET's `Tank` array, same order as their nodes).
    pub tanks: Tanks,
    /// Pumps (EPANET's `Pump` array).
    pub pumps: Pumps,
    /// Valves (EPANET's `Valve` array).
    pub valves: Valves,
    /// Time patterns; `[0]` is the built-in pattern `[1.0]`.
    pub patterns: Vec<Pattern>,
    /// Data curves.
    pub curves: Vec<Curve>,
    /// Simple controls.
    pub controls: Controls,
    /// Rule-based controls.
    pub rules: Vec<Rule>,
    /// Time parameters.
    pub times: Times,
    /// Hydraulic options.
    pub hyd: HydOptions,
    /// Water-quality options.
    pub qual: QualOptions,
    /// Unit system, flow and pressure units, conversion factors.
    pub units: Units,
    /// `[REPORT] STATUS` (0 no, 1 yes, 2 full). Not only a report option:
    /// with 1 or 2 EPANET's status report updates `OldStatus` after every
    /// solve, and `OldStatus` is exported state.
    pub report_status: u8,
    /// The other `[REPORT]` options and `[TIMES] Statistic`: they shape
    /// EPANET's report and binary output files, not the hydraulics.
    pub report: ReportOptions,
    /// Cold data.
    pub meta: ModelMeta,
}

impl Model {
    /// A model with no components and EPANET's default options.
    pub fn empty() -> Self {
        Model {
            nodes: Nodes::default(),
            links: Links::default(),
            tanks: Tanks::default(),
            pumps: Pumps::default(),
            valves: Valves::default(),
            patterns: vec![Pattern { f: vec![1.0] }],
            curves: vec![],
            controls: Controls::default(),
            rules: vec![],
            times: Times::epanet_defaults(),
            hyd: HydOptions::default(),
            qual: QualOptions::default(),
            units: Units::default(),
            report_status: 0,
            report: ReportOptions::default(),
            meta: ModelMeta { pattern_ids: vec![String::new()], ..Default::default() },
        }
    }

    /// Number of junctions (the first `njuncs` nodes).
    pub fn njuncs(&self) -> usize {
        self.nodes.len() - self.tanks.len()
    }
}

/// Node fields (EPANET `Snode`), one vector per field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nodes {
    /// Junction, reservoir or tank.
    pub kind: Vec<NodeType>,
    /// Elevation (ft).
    pub el: Vec<f64>,
    /// Initial quality.
    pub c0: Vec<f64>,
    /// Emitter coefficient, converted to a head-loss coefficient.
    pub ke: Vec<f64>,
    /// Demand categories of node `i`: `demand_start[i]..demand_start[i + 1]`
    /// (in list order).
    pub demand_start: Vec<u32>,
    /// Base demand of each category (cfs).
    pub demand_base: Vec<f64>,
    /// Pattern index of each category.
    pub demand_pat: Vec<u32>,
    /// Quality source of each node.
    pub source: Vec<Option<Source>>,
}

impl Nodes {
    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.el.len()
    }
    /// True if there are no nodes.
    pub fn is_empty(&self) -> bool {
        self.el.is_empty()
    }
}

/// A water-quality source (EPANET `Ssource`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    /// Source type.
    pub kind: SourceType,
    /// Base concentration or mass rate.
    pub c0: f64,
    /// Pattern index.
    pub pat: u32,
}

/// Link fields (EPANET `Slink`), one vector per field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Links {
    /// Link type.
    pub kind: Vec<LinkType>,
    /// Start node.
    pub n1: Vec<u32>,
    /// End node.
    pub n2: Vec<u32>,
    /// Diameter (ft).
    pub diam: Vec<f64>,
    /// Length (ft).
    pub len: Vec<f64>,
    /// Roughness (pipes), speed (pumps) or setting (valves).
    pub kc: Vec<f64>,
    /// Minor-loss coefficient (Q² basis), or pump power.
    pub km: Vec<f64>,
    /// Bulk reaction coefficient.
    pub kb: Vec<f64>,
    /// Wall reaction coefficient.
    pub kw: Vec<f64>,
    /// Leak area.
    pub leak_area: Vec<f64>,
    /// Leak expansion.
    pub leak_expan: Vec<f64>,
    /// Initial status.
    pub init_status: Vec<Status>,
    /// Initial setting.
    pub init_setting: Vec<f64>,
}

impl Links {
    /// Number of links.
    pub fn len(&self) -> usize {
        self.n1.len()
    }
    /// True if there are no links.
    pub fn is_empty(&self) -> bool {
        self.n1.is_empty()
    }
}

/// Tank and reservoir fields (EPANET `Stank`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tanks {
    /// Node index.
    pub node: Vec<u32>,
    /// Cross-section area (ft²); 0 for a reservoir.
    pub a: Vec<f64>,
    /// Minimum head (ft).
    pub hmin: Vec<f64>,
    /// Maximum head (ft).
    pub hmax: Vec<f64>,
    /// Initial head (ft).
    pub h0: Vec<f64>,
    /// Minimum volume (ft³).
    pub vmin: Vec<f64>,
    /// Maximum volume (ft³).
    pub vmax: Vec<f64>,
    /// Initial volume (ft³).
    pub v0: Vec<f64>,
    /// Bulk reaction coefficient.
    pub kb: Vec<f64>,
    /// Head pattern (reservoirs).
    pub pat: Vec<u32>,
    /// Volume curve.
    pub vcurve: Vec<Option<u32>>,
    /// Mixing model.
    pub mix_model: Vec<MixModel>,
    /// Mixing compartment fraction.
    pub v1frac: Vec<f64>,
    /// Can overflow.
    pub can_overflow: Vec<bool>,
}

impl Tanks {
    /// Number of tanks plus reservoirs.
    pub fn len(&self) -> usize {
        self.node.len()
    }
    /// True if there are none.
    pub fn is_empty(&self) -> bool {
        self.node.is_empty()
    }
}

/// Pump fields as imported (EPANET `Spump`; curve fits come with `EN_openH`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pumps {
    /// Link index.
    pub link: Vec<u32>,
    /// Pump type as given in the input.
    pub ptype: Vec<PumpType>,
    /// Head curve.
    pub hcurve: Vec<Option<u32>>,
    /// Efficiency curve.
    pub ecurve: Vec<Option<u32>>,
    /// Speed pattern.
    pub upat: Vec<u32>,
    /// Energy price pattern.
    pub epat: Vec<u32>,
    /// Energy price.
    pub ecost: Vec<f64>,
}

/// Valve fields (EPANET `Svalve`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Valves {
    /// Link index.
    pub link: Vec<u32>,
    /// Curve (GPV head loss or PCV loss curve).
    pub curve: Vec<Option<u32>>,
}

/// A time pattern.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pattern {
    /// Multipliers.
    pub f: Vec<f64>,
}

/// A data curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    /// Curve type.
    pub kind: CurveType,
    /// x values.
    pub x: Vec<f64>,
    /// y values.
    pub y: Vec<f64>,
}

/// Simple controls (EPANET `Scontrol`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Controls {
    /// Controlled link.
    pub link: Vec<u32>,
    /// Node for level/pressure controls.
    pub node: Vec<Option<u32>>,
    /// Time (s) for timer controls.
    pub time: Vec<i64>,
    /// Grade (ft) for level/pressure controls.
    pub grade: Vec<f64>,
    /// New setting, or `MISSING`.
    pub setting: Vec<f64>,
    /// New status.
    pub status: Vec<Status>,
    /// Control type.
    pub kind: Vec<ControlType>,
    /// Enabled.
    pub enabled: Vec<bool>,
}

/// A rule premise, with EPANET's codes (rules.c enums).
#[derive(Clone, Debug, PartialEq)]
pub struct Premise {
    /// Logical operator: 2 = AND, 3 = OR (`Ruleword` indexes).
    pub logop: i32,
    /// Object: 6 = node, 7 = link, 8 = system (`Object` indexes).
    pub object: i32,
    /// Object index, EPANET 1-based (0 for the system).
    pub index: i32,
    /// Variable (`Varword` index).
    pub variable: i32,
    /// Relational operator (`Operator` index after synonyms).
    pub relop: i32,
    /// Status value (`Value` index), 0 if numeric.
    pub status: i32,
    /// Numeric value, or `MISSING`.
    pub value: f64,
}

/// A rule action.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    /// Link index, EPANET 1-based.
    pub link: i32,
    /// Status (`Value` index) or -1.
    pub status: i32,
    /// Setting, or `MISSING`.
    pub setting: f64,
}

/// A rule-based control.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// Label.
    pub label: String,
    /// Priority.
    pub priority: f64,
    /// Enabled.
    pub enabled: bool,
    /// Premises in order.
    pub premises: Vec<Premise>,
    /// THEN actions.
    pub then_actions: Vec<Action>,
    /// ELSE actions.
    pub else_actions: Vec<Action>,
}

/// Time parameters in seconds (EPANET `Times`; the run-time fields are not
/// part of the model).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Times {
    /// Start time of day.
    pub tstart: i64,
    /// Hydraulic step.
    pub hstep: i64,
    /// Pattern step.
    pub pstep: i64,
    /// Pattern start.
    pub pstart: i64,
    /// Report step.
    pub rstep: i64,
    /// Report start.
    pub rstart: i64,
    /// Quality step.
    pub qstep: i64,
    /// Rule step.
    pub rulestep: i64,
    /// Duration.
    pub dur: i64,
}

/// Hydraulic options (EPANET `Hydraul` scalars set at input).
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(missing_docs)]
pub struct HydOptions {
    pub htol: f64,
    pub qtol: f64,
    pub rqtol: f64,
    pub hexp: f64,
    pub qexp: f64,
    pub pexp: f64,
    pub pmin: f64,
    pub preq: f64,
    pub dmult: f64,
    pub hacc: f64,
    pub flow_change_limit: f64,
    pub head_error_limit: f64,
    pub damp_limit: f64,
    pub viscos: f64,
    pub spgrav: f64,
    pub epump: f64,
    pub ecost: f64,
    pub dcost: f64,
    /// Default demand pattern index.
    pub def_pat: u32,
    /// Energy price pattern index.
    pub epat: u32,
    pub demand_model: DemandModel,
    pub formflag: HeadLoss,
    pub emit_back_flag: i32,
    pub max_iter: i32,
    pub extra_iter: i32,
    pub check_freq: i32,
    pub max_check: i32,
}

/// Water-quality options.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub struct QualOptions {
    pub qualflag: QualityType,
    /// Trace node (0-based), if tracing.
    pub trace_node: Option<u32>,
    pub chem_name: String,
    pub chem_units: String,
    pub ctol: f64,
    pub diffus: f64,
    pub rfactor: f64,
    pub bulk_order: f64,
    pub wall_order: f64,
    pub tank_order: f64,
    pub kbulk: f64,
    pub kwall: f64,
    pub climit: f64,
}

/// Units of the input and the conversion factors to internal units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Units {
    /// US or SI.
    pub system: UnitSystem,
    /// Flow units.
    pub flow: FlowUnits,
    /// Pressure units.
    pub pressure: PressureUnits,
    /// Conversion factors (`Ucf`), indexed by [`field`].
    pub ucf: [f64; field::MAXVAR],
}

/// Cold data: never read by the solver.
/// One reported variable's options (`SField`).
#[derive(Clone, Debug, PartialEq)]
pub struct ReportField {
    /// Included in the results tables.
    pub enabled: bool,
    /// Decimal places.
    pub precision: i32,
    /// `BELOW` limit: values below it are reported (`RptLim[LOW]`).
    pub lim_low: f64,
    /// `ABOVE` limit (`RptLim[HI]`).
    pub lim_hi: f64,
}

/// `[REPORT]` options (EPANET's `Report` struct, `initreport` defaults)
/// and the `[TIMES] Statistic` flag.
#[derive(Clone, Debug, PartialEq)]
pub struct ReportOptions {
    /// Lines per page; 0 = no page breaks.
    pub page_size: i32,
    /// Write the summary.
    pub summary: bool,
    /// Write error and warning messages.
    pub messages: bool,
    /// Write the energy report.
    pub energy: bool,
    /// 0 = no nodes, 1 = all, 2 = those in `node_rpt`.
    pub nodeflag: u8,
    /// 0 = no links, 1 = all, 2 = those in `link_rpt`.
    pub linkflag: u8,
    /// Nodes named in `NODES` lines (`Node[].Rpt`), node order.
    pub node_rpt: Vec<bool>,
    /// Links named in `LINKS` lines (`Link[].Rpt`), link order.
    pub link_rpt: Vec<bool>,
    /// Per variable, in `field` order (`MAXVAR`).
    pub fields: Vec<ReportField>,
    /// `FILE`: secondary report file name (`Rpt2Fname`).
    pub rpt2_fname: String,
    /// `Statistic`: 0 = series, 1 = average, 2 = minimum, 3 = maximum,
    /// 4 = range (`Tstatflag`, EPANET's `SERIES`..`RANGE`).
    pub tstatflag: u8,
    /// Units text of the quality field, as `initunits` set it from the
    /// file's quality option (forcing quality off later leaves it).
    pub quality_units: String,
}

impl Default for ReportOptions {
    fn default() -> Self {
        let mut fields: Vec<ReportField> = (0..field::MAXVAR)
            .map(|_| ReportField { enabled: false, precision: 2, lim_low: 1e10 * 1e10, lim_hi: -(1e10 * 1e10) })
            .collect();
        fields[field::FRICTION].precision = 3;
        for f in &mut fields[field::DEMAND..=field::QUALITY] {
            f.enabled = true;
        }
        for f in &mut fields[field::FLOW..=field::HEADLOSS] {
            f.enabled = true;
        }
        ReportOptions {
            page_size: 0,
            summary: true,
            messages: true,
            energy: false,
            nodeflag: 0,
            linkflag: 0,
            node_rpt: vec![],
            link_rpt: vec![],
            fields,
            rpt2_fname: String::new(),
            tstatflag: 0,
            quality_units: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelMeta {
    /// Title lines.
    pub title: Vec<String>,
    /// Node IDs.
    pub node_ids: Vec<String>,
    /// Link IDs.
    pub link_ids: Vec<String>,
    /// Pattern IDs (`[0]` is the built-in pattern, ID "").
    pub pattern_ids: Vec<String>,
    /// Curve IDs.
    pub curve_ids: Vec<String>,
    /// Node x coordinates (`MISSING` if none).
    pub node_x: Vec<f64>,
    /// Node y coordinates.
    pub node_y: Vec<f64>,
    /// Node tags ("" if none).
    pub node_tags: Vec<String>,
    /// Link tags.
    pub link_tags: Vec<String>,
    /// Demand category names, parallel to `Nodes::demand_base`.
    pub demand_names: Vec<String>,
}

/// Anything that can produce a [`Model`]: `.inp` (the reference importer),
/// later EPANET JSON, GIS or vendor formats. Parsing stays out of the solver.
pub trait ModelSource {
    /// Parse and validate `input`.
    // An import happens once per run, so the error's size does not matter.
    #[allow(clippy::result_large_err)]
    fn load(&self, input: &[u8]) -> Result<Model, ImportError>;
}

/// An import failure, carrying the EPANET error code so the expected-error
/// corpus cases can be matched exactly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportError {
    /// EPANET error code (200-series for input errors), or 0 when the
    /// importer is not implemented yet.
    pub code: i32,
    /// Input section, e.g. `"PIPES"`, if known.
    pub section: Option<String>,
    /// 1-based line number, if known.
    pub line: Option<u32>,
    /// Human-readable description.
    pub message: String,
    /// The network sizes EPANET holds after the failed `EN_open` (the
    /// oracle writes them into the dump header of an expected-error case).
    pub sizes: NetworkSizes,
    /// The lines EPANET writes to its report file while reading the input,
    /// in order, each exactly as passed to `writeline`, i.e. without the
    /// leading "\n  " (for input errors: one message per error, each
    /// followed by the echoed input line).
    pub report_lines: Vec<Vec<u8>>,
    /// `[REPORT] MESSAGES` as read (`Messageflag`): it gates the final
    /// "Error 200" line EPANET writes, but not the lines above.
    pub messages: bool,
}

/// Element counts as EPANET's `Network` holds them (`Nnodes`, `Nlinks`,
/// `Njuncs`, `Ntanks`, `Npumps`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkSizes {
    /// All nodes.
    pub nodes: usize,
    /// All links.
    pub links: usize,
    /// Junctions.
    pub junctions: usize,
    /// Tanks plus reservoirs.
    pub tanks: usize,
    /// Pumps.
    pub pumps: usize,
}

impl ImportError {
    /// The importer exists as a boundary but cannot parse yet.
    pub fn not_implemented(what: &str) -> Self {
        ImportError {
            code: 0,
            section: None,
            line: None,
            message: format!("{what} is not implemented yet"),
            sizes: NetworkSizes::default(),
            report_lines: Vec::new(),
            messages: true,
        }
    }

    /// True for [`ImportError::not_implemented`] errors.
    pub fn is_not_implemented(&self) -> bool {
        self.code == 0
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code != 0 {
            write!(f, "error {}: ", self.code)?;
        }
        if let Some(s) = &self.section {
            write!(f, "[{s}] ")?;
        }
        if let Some(l) = self.line {
            write!(f, "line {l}: ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for ImportError {}
/// EPANET's `setdefaults()` (input1.c); `hexp` is set later by `adjustdata`.
impl Default for HydOptions {
    fn default() -> Self {
        HydOptions {
            htol: 0.0005,
            qtol: 0.0001,
            rqtol: 1e-7,
            hexp: 0.0,
            qexp: 2.0,
            pexp: 0.5,
            pmin: 0.0,
            preq: 0.1, // MINPDIFF
            dmult: 1.0,
            hacc: 0.001,
            flow_change_limit: 0.0,
            head_error_limit: 0.0,
            damp_limit: 0.0,
            viscos: MISSING,
            spgrav: 1.0,
            epump: 75.0,
            ecost: 0.0,
            dcost: 0.0,
            def_pat: 0,
            epat: 0,
            demand_model: DemandModel::Dda,
            formflag: HeadLoss::HazenWilliams,
            emit_back_flag: 1,
            max_iter: 200,
            extra_iter: -1,
            check_freq: 2,
            max_check: 10,
        }
    }
}

/// EPANET's `setdefaults()` for water quality.
impl Default for QualOptions {
    fn default() -> Self {
        QualOptions {
            qualflag: QualityType::None,
            trace_node: None,
            chem_name: "Chemical".into(),
            chem_units: "mg/L".into(),
            ctol: MISSING,
            diffus: MISSING,
            rfactor: 0.0,
            bulk_order: 1.0,
            wall_order: 1.0,
            tank_order: 1.0,
            kbulk: 0.0,
            kwall: 0.0,
            climit: 0.0,
        }
    }
}

/// EPANET's `setdefaults()` for units (US, GPM, pressure by unit system);
/// the conversion factors are set by `initunits`.
impl Default for Units {
    fn default() -> Self {
        Units {
            system: UnitSystem::Us,
            flow: FlowUnits::Gpm,
            pressure: PressureUnits::Default,
            ucf: [0.0; field::MAXVAR],
        }
    }
}

/// EPANET's `setdefaults()` for times.
impl Times {
    /// Defaults before reading `[TIMES]`.
    pub fn epanet_defaults() -> Self {
        Times { tstart: 0, hstep: 3600, pstep: 3600, pstart: 0, rstep: 3600, rstart: 0, qstep: 0, rulestep: 0, dur: 0 }
    }
}
