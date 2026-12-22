//! The run state: every value a time step reads that an earlier step (or the
//! initialisation) wrote. Pause/resume (M7) serialises exactly this.
//!
//! Arrays are 0-based (node, link, tank order as in the model). Statuses
//! keep EPANET's codes.

pub mod blob;

use crate::model::{LinkType, MISSING, Model, Status};
use crate::prepare::Prepared;

/// `QZERO`: flow used for a closed link (cfs).
pub const QZERO: f64 = 1.0e-6;
const PI: f64 = std::f64::consts::PI;

/// Hydraulic state (EPANET `Hydraul` arrays, tank volumes, times).
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    /// Node heads (ft).
    pub node_head: Vec<f64>,
    /// Node demands (cfs).
    pub node_demand: Vec<f64>,
    /// Required (full) consumer demand.
    pub full_demand: Vec<f64>,
    /// Delivered consumer demand.
    pub demand_flow: Vec<f64>,
    /// Emitter flow.
    pub emitter_flow: Vec<f64>,
    /// Leakage flow.
    pub leakage_flow: Vec<f64>,
    /// Link flows (cfs).
    pub link_flow: Vec<f64>,
    /// Link settings.
    pub link_setting: Vec<f64>,
    /// Link statuses.
    pub link_status: Vec<Status>,
    /// Previous statuses: links, then tanks.
    pub old_status: Vec<Status>,
    /// Tank volumes (ft³).
    pub tank_v: Vec<f64>,
    /// Leakage carry-overs per junction (`qfa`, `qva`), if any pipe leaks.
    pub leak_q: Option<(Vec<f64>, Vec<f64>)>,
    /// Link resistance; a control that changes a PCV's setting changes its R.
    pub link_r: Vec<f64>,
    /// Pump head-loss coefficients: `pumpcoeff` rewrites them for custom
    /// curves on every iteration.
    pub pump_h0: Vec<f64>,
    /// Pump flow coefficient.
    pub pump_r: Vec<f64>,
    /// Pump flow exponent.
    pub pump_n: Vec<f64>,
    /// Solver results of the last solve (`SolverScalars`, `IntScalars`).
    pub solver: SolverScalars,
    /// Pump energy statistics, one record per pump.
    pub energy: Vec<PumpEnergy>,
    /// Flow balance over the run: total inflow, total outflow, consumer,
    /// emitter, leakage, deficit and storage demand, ratio.
    pub flow_balance: [f64; 8],
    /// Set when a step does not converge and `Unbalanced Stop` is in force:
    /// the run ends after this step.
    pub halt: bool,
    /// Current hydraulic time (s).
    pub htime: i64,
    /// Next reporting time (s).
    pub rtime: i64,
}

/// Scalars the solver leaves behind (EPANET `Hydraul` fields).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[allow(missing_docs)]
pub struct SolverScalars {
    pub relative_error: f64,
    pub max_head_error: f64,
    pub max_flow_change: f64,
    pub demand_reduction: f64,
    pub leakage_loss: f64,
    pub relax_factor: f64,
    pub dsystem: f64,
    pub emax: f64,
    pub iterations: i64,
    pub deficient_nodes: i64,
}

/// A pump's energy statistics (EPANET `Senergy`), in the dump's field order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[allow(missing_docs)]
pub struct PumpEnergy {
    pub time_on_line: f64,
    pub efficiency: f64,
    pub kwhrs_per_flow: f64,
    pub kwhrs: f64,
    pub max_kwatts: f64,
    pub total_cost: f64,
    pub current_power: f64,
    pub current_effic: f64,
}

impl PumpEnergy {
    /// The eight fields as the dump writes them.
    pub fn fields(&self) -> [f64; 8] {
        [
            self.time_on_line,
            self.efficiency,
            self.kwhrs_per_flow,
            self.kwhrs,
            self.max_kwatts,
            self.total_cost,
            self.current_power,
            self.current_effic,
        ]
    }

    /// The inverse of [`PumpEnergy::fields`].
    pub fn from_fields(f: [f64; 8]) -> Self {
        PumpEnergy {
            time_on_line: f[0],
            efficiency: f[1],
            kwhrs_per_flow: f[2],
            kwhrs: f[3],
            max_kwatts: f[4],
            total_cost: f[5],
            current_power: f[6],
            current_effic: f[7],
        }
    }
}

/// `initlinkflow(i, s, k)`.
fn initlinkflow(m: &Model, p: &Prepared, link: usize, s: Status, k: f64) -> f64 {
    if s == Status::Closed {
        QZERO
    } else if m.links.kind[link] == LinkType::Pump {
        k * p.pumps.q0[p.pump_of_link[link] as usize]
    } else {
        let d = m.links.diam[link];
        PI * (d * d) / 4.0
    }
}

impl State {
    /// The state after `EN_openH` (`openhyd`'s initial link flows) and
    /// `EN_initH(EN_NOSAVE)` (`inithyd`, `openleakage`).
    pub fn init(m: &Model, p: &Prepared) -> State {
        let (nn, nl, nt) = (m.nodes.len(), m.links.len(), m.tanks.len());
        // Before hydraulics run: heads are 0 except tanks (convertunits);
        // demands were zeroed by convertunits.
        let mut node_head = vec![0.0; nn];
        for t in 0..nt {
            node_head[m.tanks.node[t] as usize] = m.tanks.h0[t];
        }
        // openhyd(): initlinkflow(i, InitStatus, Kc)
        let mut link_flow: Vec<f64> =
            (0..nl).map(|i| initlinkflow(m, p, i, m.links.init_status[i], m.links.kc[i])).collect();

        // inithyd()
        let mut node_demand = vec![0.0; nn];
        let mut old_status = vec![Status::XHead; nl + nt];
        let tank_v = m.tanks.v0.clone();
        for t in 0..nt {
            node_head[m.tanks.node[t] as usize] = m.tanks.h0[t];
            node_demand[m.tanks.node[t] as usize] = 0.0;
            old_status[nl + t] = Status::TempClosed;
        }
        let demand_flow = vec![0.0; nn];
        let emitter_flow: Vec<f64> = m.nodes.ke.iter().map(|&ke| if ke > 0.0 { 1.0 } else { 0.0 }).collect();
        let leakage_flow = vec![0.0; nn];
        let mut link_status = m.links.init_status.clone();
        let mut link_setting = m.links.init_setting.clone();
        for i in 0..nl {
            let kind = m.links.kind[i];
            if kind > LinkType::Pump && kind != LinkType::Gpv && m.links.init_status[i] != Status::Active {
                link_setting[i] = MISSING;
            }
            if matches!(kind, LinkType::Prv | LinkType::Psv | LinkType::Fcv) && link_setting[i] != MISSING {
                link_status[i] = Status::Active;
            }
            if link_status[i] <= Status::Closed {
                link_flow[i] = QZERO;
            } else if link_flow[i].abs() <= QZERO {
                // EN_initH(EN_NOSAVE): flows are not re-initialised otherwise
                link_flow[i] = initlinkflow(m, p, i, link_status[i], link_setting[i]);
            }
            old_status[i] = link_status[i];
        }
        let leak_q = p.leakage.as_ref().map(|(cfa, cva)| {
            let q = |c: &Vec<f64>| c.iter().map(|&x| if x > 0.0 { 0.001 } else { 0.0 }).collect::<Vec<f64>>();
            (q(cfa), q(cva))
        });
        let t = &m.times;
        let mut rtime = t.rstart % t.rstep;
        if rtime == 0 {
            rtime = t.rstep;
        }
        State {
            node_head,
            node_demand,
            full_demand: vec![0.0; nn],
            demand_flow,
            emitter_flow,
            leakage_flow,
            link_flow,
            link_setting,
            link_status,
            old_status,
            tank_v,
            leak_q,
            link_r: p.link_r.clone(),
            pump_h0: p.pumps.h0.clone(),
            pump_r: p.pumps.r.clone(),
            pump_n: p.pumps.n.clone(),
            solver: SolverScalars::default(),
            energy: vec![PumpEnergy::default(); m.pumps.link.len()],
            flow_balance: [0.0; 8],
            halt: false,
            htime: 0,
            rtime,
        }
    }
}
