//! The hydraulic solver: a port of EPANET's `runhyd` (hydraul.c),
//! `hydsolve` (hydsolver.c) and their helpers, in EPANET's floating-point
//! order. One call of [`run_hyd`] is one `EN_runH`.
//!
//! An [`IterHook`] receives the solver's arrays at the three points where
//! the oracle's instrumented build dumps them (after matrix assembly, after
//! the linear solve, after the flow update), for the `--level iter` gate.

// A literal port: loops, assignments and if/else chains keep the shape of
// the C code so it can be reviewed line by line against it.
#![allow(clippy::needless_range_loop, clippy::assign_op_pattern, clippy::if_same_then_else)]

mod coeffs;
mod linsolve;
pub mod log;
mod outputs;
mod rules;
mod status;
mod timestep;

use crate::model::field::{HEAD, VOLUME};
use crate::model::{ControlType, DemandModel, LinkType, Model, PumpType, Status};
use crate::prepare::Prepared;
use crate::prepare::coeffs::pcvlosscoeff;
use crate::state::State;
use hm_math::Libm;
pub use log::{Event, NoLog, RunLog, Warning};
pub(crate) use timestep::round as c_round;

const SECPERDAY: i64 = 86400;
const TINY: f64 = 1.0e-6;

/// Scratch arrays of one solve. Overwritten every iteration; nothing in
/// here is read by the next time step.
#[derive(Clone, Debug)]
pub struct Workspace {
    /// Inverse head-loss gradient per link (0-based).
    pub p: Vec<f64>,
    /// Flow correction per link (0-based).
    pub y: Vec<f64>,
    /// Matrix diagonal, 1-based rows (`Nnodes + 1` entries as in EPANET).
    pub aii: Vec<f64>,
    /// Off-diagonal coefficients, 1-based (`Ncoeffs + 1`).
    pub aij: Vec<f64>,
    /// Right-hand side, then the head solution; 1-based rows.
    pub f: Vec<f64>,
    /// Node flow excess (0-based).
    pub xflow: Vec<f64>,
    temp: Vec<f64>,
    link: Vec<u32>,
    first: Vec<u32>,
    /// `checkrules`' action list: (rule, then/else, action), with room for
    /// every action of every rule, so evaluating rules never allocates.
    pub(crate) actions: Vec<(usize, bool, usize)>,
}

impl Workspace {
    /// Allocate for a prepared network (once; no allocation per step).
    pub fn new(m: &Model, p: &Prepared) -> Self {
        let (nn, nl) = (m.nodes.len(), m.links.len());
        Workspace {
            p: vec![0.0; nl],
            y: vec![0.0; nl],
            aii: vec![0.0; nn + 1],
            aij: vec![0.0; p.sparse.ncoeffs + 1],
            f: vec![0.0; nn + 1],
            xflow: vec![0.0; nn],
            temp: vec![0.0; nn + 1],
            link: vec![0; nn + 1],
            first: vec![0; nn + 1],
            actions: Vec::with_capacity(m.rules.iter().map(|r| r.then_actions.len() + r.else_actions.len()).sum()),
        }
    }

    /// Overwrite every scratch value: floats with NaN, indices with
    /// `u32::MAX`. Nothing a step reads may come from here, so a run must
    /// give the same results after this; the pause/resume gate scrambles
    /// the workspace of every restored run to prove it.
    pub fn scramble(&mut self) {
        for v in [&mut self.p, &mut self.y, &mut self.aii, &mut self.aij, &mut self.f, &mut self.xflow, &mut self.temp]
        {
            v.fill(f64::NAN);
        }
        self.link.fill(u32::MAX);
        self.first.fill(u32::MAX);
    }
}

/// Receives the solver state inside each Newton iteration.
pub trait IterHook {
    /// `stage`: 1 after matrix assembly, 2 after the linear solve (with its
    /// error code), 3 after the flow update.
    fn iteration(&mut self, stage: u8, iter: i32, code: i32, s: &State, w: &Workspace);
}

/// A hook that does nothing (normal runs).
pub struct NoHook;
impl IterHook for NoHook {
    fn iteration(&mut self, _: u8, _: i32, _: i32, _: &State, _: &Workspace) {}
}

/// Read-only inputs of the solver.
pub(crate) struct Ctx<'a> {
    pub m: &'a Model,
    pub p: &'a Prepared,
    pub libm: &'a dyn Libm,
    pub nj: usize,
    pub log: &'a dyn RunLog,
}

impl Ctx<'_> {
    /// Report an event with the current state.
    #[inline]
    pub(crate) fn event(&self, s: &State, e: Event) {
        self.log.event(self.m, self.p, s, e);
    }
}

/// `Hydbalance`.
#[derive(Default)]
struct Hydbalance {
    maxheaderror: f64,
    maxflowchange: f64,
    // EPANET's 1-based indices of the elements with the largest errors
    maxheadlink: i32,
    maxflownode: i32,
    maxflowlink: i32,
}

/// Result of one `runhyd`: the time and EPANET's code: 110 for an
/// ill-conditioned matrix, else the warning code (0, 1, 2, 4, 5, 6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunResult {
    /// Hydraulic time (s).
    pub t: i64,
    /// `hydsolve` error code.
    pub code: i32,
    /// Trials taken.
    pub iterations: i32,
    /// Final relative flow change.
    pub relerr: f64,
}

/// `interp()` (project.c).
pub(crate) fn interp(x: &[f64], y: &[f64], xx: f64) -> f64 {
    let n = x.len();
    if n == 0 {
        return 0.0;
    }
    let m = n - 1;
    if xx <= x[0] {
        return y[0];
    }
    for k in 1..=m {
        if x[k] >= xx {
            let dx = x[k] - x[k - 1];
            let dy = y[k] - y[k - 1];
            if dx.abs() < TINY {
                return y[k];
            }
            return y[k] - (x[k] - xx) * dy / dx;
        }
    }
    y[m]
}

/// `tankvolume(i, h)`: the volume of tank `i` at head `h` (as the toolkit's
/// `EN_TANKVOLUME` computes it from the current head).
pub fn tank_volume_at(m: &Model, i: usize, h: f64) -> f64 {
    tankvolume(m, i, h)
}

/// `tankvolume(i, h)`.
pub(crate) fn tankvolume(m: &Model, i: usize, h: f64) -> f64 {
    let t = &m.tanks;
    match t.vcurve[i] {
        None => t.vmin[i] + (h - t.hmin[i]) * t.a[i],
        Some(c) => {
            let c = &m.curves[c as usize];
            let y = (h - m.nodes.el[t.node[i] as usize]) * m.units.ucf[HEAD];
            interp(&c.x, &c.y, y) / m.units.ucf[VOLUME]
        }
    }
}

/// `resetpumpflow(k)`.
pub(crate) fn resetpumpflow(c: &Ctx<'_>, s: &mut State, k: usize) {
    let p = c.p.pump_of_link[k] as usize;
    if c.p.pumps.ptype[p] == PumpType::ConstHp {
        s.link_flow[k] = c.p.pumps.q0[p];
    }
}

/// `setlinksetting(k, value)` (status and setting of the state).
pub(crate) fn setlinksetting(c: &Ctx<'_>, s: &mut State, k: usize, mut value: f64) {
    let t = c.m.links.kind[k];
    if t == LinkType::Pump {
        if value < 0.0 {
            value = 0.0;
        }
        s.link_setting[k] = value;
        if value > 0.0 && s.link_status[k] <= Status::Closed {
            resetpumpflow(c, s, k);
            s.link_status[k] = Status::Open;
        }
        if value == 0.0 && s.link_status[k] > Status::Closed {
            s.link_status[k] = Status::Closed;
        }
    } else if t == LinkType::Fcv {
        s.link_setting[k] = value;
        s.link_status[k] = Status::Active;
    } else {
        if s.link_setting[k] == crate::model::MISSING && s.link_status[k] <= Status::Closed {
            s.link_status[k] = Status::Open;
        }
        if t == LinkType::Pcv {
            s.link_r[k] = pcvlosscoeff(c.m, k, value);
        }
        s.link_setting[k] = value;
    }
}

/// Pattern factor of pattern `j` at period `p` (`F[p % Length]`).
fn pattern_factor(pr: &Prepared, j: usize, p: i64) -> f64 {
    let start = pr.pattern_start[j] as usize;
    let len = (pr.pattern_start[j + 1] - pr.pattern_start[j]) as i64;
    pr.pattern_factor[start + (p % len) as usize]
}

/// `demands()`.
fn demands(c: &Ctx<'_>, s: &mut State) {
    let (m, pr) = (c.m, c.p);
    let t = &m.times;
    let p = (s.htime + t.pstart) / t.pstep;
    s.solver.dsystem = 0.0;
    for i in 0..c.nj {
        let mut sum = 0.0;
        for d in m.nodes.demand_start[i] as usize..m.nodes.demand_start[i + 1] as usize {
            let mut j = m.nodes.demand_pat[d] as usize;
            if j == 0 {
                j = m.hyd.def_pat as usize;
            }
            let djunc = m.nodes.demand_base[d] * pattern_factor(pr, j, p) * m.hyd.dmult;
            if djunc > 0.0 {
                s.solver.dsystem += djunc;
            }
            sum += djunc;
        }
        s.full_demand[i] = sum;
        s.demand_flow[i] = sum;
    }
    for n in 0..m.tanks.len() {
        if m.tanks.a[n] == 0.0 {
            let j = m.tanks.pat[n] as usize;
            if j > 0 {
                let i = m.tanks.node[n] as usize;
                s.node_head[i] = m.nodes.el[i] * pattern_factor(pr, j, p);
            }
        }
    }
    for n in 0..m.pumps.link.len() {
        let j = m.pumps.upat[n] as usize;
        if j > 0 {
            let k = m.pumps.link[n] as usize;
            setlinksetting(c, s, k, pattern_factor(pr, j, p));
        }
    }
}

/// `controls()`: simple controls on tank levels and times. Returns the
/// number of links changed.
fn controls(c: &Ctx<'_>, s: &mut State) -> i32 {
    let m = c.m;
    let ctl = &m.controls;
    let mut setsum = 0;
    for i in 0..ctl.link.len() {
        if !ctl.enabled[i] {
            continue;
        }
        let k = ctl.link[i] as usize;
        let mut reset = false;
        if let Some(n) = ctl.node[i] {
            let n = n as usize;
            if n >= c.nj {
                let h = s.node_head[n];
                let ti = n - c.nj;
                let (vplus, v1, v2);
                if m.tanks.a[ti] == 0.0 {
                    vplus = 0.0;
                    v1 = h;
                    v2 = ctl.grade[i];
                } else {
                    vplus = s.node_demand[n].abs();
                    v1 = tankvolume(m, ti, h);
                    v2 = tankvolume(m, ti, ctl.grade[i]);
                }
                if ctl.kind[i] == ControlType::LowLevel && v1 <= v2 + vplus {
                    reset = true;
                }
                if ctl.kind[i] == ControlType::HiLevel && v1 >= v2 - vplus {
                    reset = true;
                }
            }
        }
        if ctl.kind[i] == ControlType::Timer && ctl.time[i] == s.htime {
            reset = true;
        }
        if ctl.kind[i] == ControlType::TimeOfDay && (s.htime + m.times.tstart) % SECPERDAY == ctl.time[i] {
            reset = true;
        }
        if reset {
            let s1 = if s.link_status[k] <= Status::Closed { Status::Closed } else { Status::Open };
            let s2 = ctl.status[i];
            let k1 = s.link_setting[k];
            let mut k2 = k1;
            let kind = m.links.kind[k];
            if kind > LinkType::Pipe {
                k2 = ctl.setting[i];
            }
            if kind == LinkType::Pump && s1 == Status::Closed && s2 == Status::Open {
                resetpumpflow(c, s, k);
            }
            if s1 != s2 || k1 != k2 {
                s.link_status[k] = s2;
                s.link_setting[k] = k2;
                if kind == LinkType::Pcv {
                    s.link_r[k] = pcvlosscoeff(m, k, k2);
                }
                c.event(s, Event::ControlAction { link: k, control: i });
                setsum += 1;
            }
        }
    }
    setsum
}

/// `runhyd()`: demands, controls, the Newton iterations, then the halt flag
/// and the warning code.
pub fn run_hyd(
    m: &Model,
    p: &Prepared,
    s: &mut State,
    w: &mut Workspace,
    libm: &dyn Libm,
    hook: &mut dyn IterHook,
    log: &dyn RunLog,
) -> RunResult {
    let c = Ctx { m, p, libm, nj: m.njuncs(), log };
    let t = s.htime;
    demands(&c, s);
    controls(&c, s);
    let (mut code, iter, relerr) = hydsolve(&c, s, w, hook);
    if code == 0 {
        c.event(s, Event::HydStat { iter, relerr, forced: false });
        if m.report_status > 0 {
            outputs::writehydstat(&c, s);
        }
        if relerr > m.hyd.hacc && m.hyd.extra_iter == -1 {
            s.halt = true;
        }
        code = outputs::writehydwarn(&c, s, iter, relerr);
    }
    RunResult { t, code, iterations: iter, relerr }
}

/// `nexthyd()`: pump energy, the next time step (which also moves tank
/// levels and evaluates rules), energy and flow-balance accounting, the
/// clock. Returns (time step, code). The `Result` is kept for engines that
/// cannot advance; this port always can.
pub fn next_hyd(
    m: &Model,
    p: &Prepared,
    s: &mut State,
    w: &mut Workspace,
    libm: &dyn Libm,
    log: &dyn RunLog,
) -> Result<(i64, i32), String> {
    let c = Ctx { m, p, libm, nj: m.njuncs(), log };
    let t = &m.times;
    let tnow = s.htime;
    outputs::getallpumpsenergy(&c, s);
    if s.halt {
        s.htime = t.dur;
    }
    let mut hydstep = 0;
    if s.htime < t.dur {
        hydstep = timestep::timestep(&c, s, &mut w.actions);
    }
    if t.dur == 0 {
        outputs::addenergy(&c, s, 0);
    } else if s.htime < t.dur {
        outputs::addenergy(&c, s, hydstep);
    }
    outputs::updateflowbalance(&c, s, hydstep);
    if s.htime < t.dur {
        s.htime += hydstep;
        // water quality is never opened (hydraulics only)
        if s.htime >= s.rtime {
            s.rtime += t.rstep;
        }
    } else {
        outputs::endflowbalance(s, tnow);
        c.event(s, Event::FlowBalance);
        s.htime += 1;
    }
    Ok((hydstep, 0))
}

/// `hydsolve()`: returns (error code, trials, relative error).
fn hydsolve(c: &Ctx<'_>, s: &mut State, w: &mut Workspace, hook: &mut dyn IterHook) -> (i32, i32, f64) {
    let h = &c.m.hyd;
    let nj = c.nj;
    let mut nextcheck = h.check_freq;
    s.solver.relax_factor = 1.0;
    let mut hydbal = Hydbalance::default();
    s.solver.deficient_nodes = 0;
    s.solver.demand_reduction = 0.0;
    let mut maxtrials = h.max_iter;
    if h.extra_iter > 0 {
        maxtrials += h.extra_iter.min(i32::MAX - maxtrials);
    }
    let mut relerr = 0.0;
    let mut errcode = 0usize;
    c.event(s, Event::TrialsStart);
    let mut iter: i32 = 1;
    while iter <= maxtrials {
        coeffs::headlosscoeffs(c, s, w);
        coeffs::matrixcoeffs(c, s, w);
        hook.iteration(1, iter, 0, s, w);
        errcode = linsolve::linsolve(&c.p.sparse, w, nj);
        hook.iteration(2, iter, errcode as i32, s, w);
        if errcode > 0 {
            if status::badvalve(c, s, c.p.sparse.order[errcode] as usize) {
                continue;
            } else {
                break;
            }
        }
        for i in 0..nj {
            s.node_head[i] = w.f[c.p.sparse.row[i + 1] as usize];
        }
        let newerr = newflows(c, s, w, &mut hydbal);
        relerr = newerr;
        c.event(s, Event::Trial { iter, relerr });
        hook.iteration(3, iter, 0, s, w);

        s.solver.relax_factor = 1.0;
        let mut valve_change = false;
        if h.damp_limit > 0.0 {
            if relerr <= h.damp_limit {
                s.solver.relax_factor = 0.6;
                valve_change = status::valvestatus(c, s);
            }
        } else {
            valve_change = status::valvestatus(c, s);
        }
        if hasconverged(c, s, w, relerr, &mut hydbal) {
            if iter > h.max_iter {
                break;
            }
            let mut stat_change = false;
            if valve_change {
                stat_change = true;
            }
            if status::linkstatus(c, s) {
                stat_change = true;
            }
            if status::pswitch(c, s) {
                stat_change = true;
            }
            if !stat_change {
                break;
            }
            nextcheck = iter + h.check_freq;
        } else if iter <= h.max_check && iter == nextcheck {
            status::linkstatus(c, s);
            nextcheck += h.check_freq;
        }
        iter += 1;
    }
    // Iterations ended. On an ill-conditioned matrix EPANET calls
    // writehyderr(), which calls writehydstat() unconditionally (whatever
    // [REPORT] STATUS says), so OldStatus takes its report-time values here,
    // before the junction outflows below are saved (docs/EPANET_ISSUES.md).
    let code = if errcode > 0 {
        let node = c.p.sparse.order[errcode] as usize - 1;
        c.event(s, Event::HydErr { node });
        c.event(s, Event::HydStat { iter: 0, relerr: 0.0, forced: true });
        outputs::writehydstat(c, s);
        c.event(s, Event::Disconnected);
        110
    } else {
        0
    };
    for i in 0..nj {
        s.node_demand[i] = s.demand_flow[i] + s.emitter_flow[i] + s.leakage_flow[i];
    }
    s.solver.relative_error = relerr;
    s.solver.max_head_error = hydbal.maxheaderror;
    s.solver.max_flow_change = hydbal.maxflowchange;
    s.solver.iterations = iter as i64;
    (code, iter, relerr)
}

/// `newflows()`: update link, emitter, demand and leakage flows; returns
/// the relative flow change.
fn newflows(c: &Ctx<'_>, s: &mut State, w: &Workspace, hb: &mut Hydbalance) -> f64 {
    let m = c.m;
    let h = &m.hyd;
    let relax = s.solver.relax_factor;
    let mut qsum = 0.0;
    let mut dqsum = 0.0;
    hb.maxflowchange = 0.0;
    hb.maxflowlink = 1;
    hb.maxflownode = -1;

    // newlinkflows
    for n in c.nj..m.nodes.len() {
        s.node_demand[n] = 0.0;
    }
    for k in 0..m.links.len() {
        let n1 = m.links.n1[k] as usize;
        let n2 = m.links.n2[k] as usize;
        let dh = s.node_head[n1] - s.node_head[n2];
        let mut dq = w.y[k] - w.p[k] * dh;
        dq *= relax;
        if m.links.kind[k] == LinkType::Pump {
            let pi = c.p.pump_of_link[k] as usize;
            if c.p.pumps.ptype[pi] == PumpType::ConstHp && dq > s.link_flow[k] {
                dq = s.link_flow[k] / 2.0;
            }
        }
        s.link_flow[k] -= dq;
        qsum += s.link_flow[k].abs();
        dqsum += dq.abs();
        if dq.abs() > hb.maxflowchange {
            hb.maxflowchange = dq.abs();
            hb.maxflowlink = k as i32 + 1;
            hb.maxflownode = -1;
        }
        if s.link_status[k] > Status::Closed {
            if n1 >= c.nj {
                s.node_demand[n1] -= s.link_flow[k];
            }
            if n2 >= c.nj {
                s.node_demand[n2] += s.link_flow[k];
            }
        }
    }

    // newemitterflows
    for i in 0..c.nj {
        if m.nodes.ke[i] == 0.0 {
            continue;
        }
        let (hloss, hgrad) = coeffs::emitterheadloss(c, s, i);
        let dh = s.node_head[i] - m.nodes.el[i];
        let mut dq = (hloss - dh) / hgrad;
        dq *= relax;
        s.emitter_flow[i] -= dq;
        qsum += s.emitter_flow[i].abs();
        dqsum += dq.abs();
        if dq.abs() > hb.maxflowchange {
            hb.maxflowchange = dq.abs();
            hb.maxflownode = i as i32 + 1;
            hb.maxflowlink = -1;
        }
    }

    // newdemandflows
    if h.demand_model != DemandModel::Dda {
        let dp = h.preq - h.pmin;
        let n = 1.0 / h.pexp;
        for i in 0..c.nj {
            if s.full_demand[i] <= 0.0 {
                continue;
            }
            let (hloss, hgrad) = coeffs::demandheadloss(c, s, i, dp, n);
            let dh = s.node_head[i] - m.nodes.el[i] - h.pmin;
            let mut dq = (hloss - dh) / hgrad;
            dq *= relax;
            if dq.abs() > 0.4 * s.full_demand[i] {
                let sgn = if dq < 0.0 { -1.0 } else { 1.0 };
                dq = 0.4 * sgn * s.full_demand[i];
            }
            s.demand_flow[i] -= dq;
            qsum += s.demand_flow[i].abs();
            dqsum += dq.abs();
            if dq.abs() > hb.maxflowchange {
                hb.maxflowchange = dq.abs();
                hb.maxflownode = i as i32 + 1;
                hb.maxflowlink = -1;
            }
        }
    }

    // newleakageflows
    if c.p.leakage.is_some() {
        for i in 0..c.nj {
            let dq = leakageflowchange(c, s, i);
            if dq == 0.0 {
                continue;
            }
            qsum += s.leakage_flow[i].abs();
            dqsum += dq.abs();
            if dq.abs() > hb.maxflowchange {
                hb.maxflowchange = dq.abs();
                hb.maxflownode = i as i32 + 1;
                hb.maxflowlink = -1;
            }
        }
    }

    if qsum > h.hacc { dqsum / qsum } else { dqsum }
}

/// `leakageflowchange(i)`.
fn leakageflowchange(c: &Ctx<'_>, s: &mut State, i: usize) -> f64 {
    let Some((hfa, gfa, hva, gva)) = coeffs::leakage_headloss(c, s, i) else { return 0.0 };
    let relax = s.solver.relax_factor;
    let h = s.node_head[i] - c.m.nodes.el[i];
    let (qfa, qva) = s.leak_q.as_mut().unwrap();
    let mut dqfa = 0.0;
    if gfa > 0.0 {
        dqfa = (hfa - h) / gfa * relax;
        qfa[i] -= dqfa;
    }
    let mut dqva = 0.0;
    if gva > 0.0 {
        dqva = (hva - h) / gva * relax;
        qva[i] -= dqva;
    }
    s.leakage_flow[i] = qfa[i] + qva[i];
    dqfa + dqva
}

/// `hasconverged()`.
fn hasconverged(c: &Ctx<'_>, s: &mut State, w: &mut Workspace, relerr: f64, hb: &mut Hydbalance) -> bool {
    let h = &c.m.hyd;
    if relerr > h.hacc {
        return false;
    }
    // checkhydbalance (recomputes P and Y)
    hb.maxheaderror = 0.0;
    hb.maxheadlink = 1;
    coeffs::headlosscoeffs(c, s, w);
    for k in 0..c.m.links.len() {
        if s.link_status[k] <= Status::Closed || w.p[k] == 0.0 {
            continue;
        }
        let n1 = c.m.links.n1[k] as usize;
        let n2 = c.m.links.n2[k] as usize;
        let dh = s.node_head[n1] - s.node_head[n2];
        let headloss = w.y[k] / w.p[k];
        let headerror = (dh - headloss).abs();
        if headerror > hb.maxheaderror {
            hb.maxheaderror = headerror;
            hb.maxheadlink = k as i32 + 1;
        }
    }
    c.event(
        s,
        Event::HydBalance {
            max_flow_change: hb.maxflowchange,
            max_flow_link: hb.maxflowlink,
            max_flow_node: hb.maxflownode,
            max_head_error: hb.maxheaderror,
            max_head_link: hb.maxheadlink,
        },
    );
    if h.head_error_limit > 0.0 && hb.maxheaderror > h.head_error_limit {
        return false;
    }
    if h.flow_change_limit > 0.0 && hb.maxflowchange > h.flow_change_limit {
        return false;
    }
    if c.p.leakage.is_some() && !leakagehasconverged(c, s) {
        return false;
    }
    if h.demand_model == DemandModel::Pda {
        return pdaconverged(c, s);
    }
    true
}

fn leakagehasconverged(c: &Ctx<'_>, s: &State) -> bool {
    const QTOL: f64 = 0.0001;
    let (cfa, cva) = c.p.leakage.as_ref().unwrap();
    let (qfa, qva) = s.leak_q.as_ref().unwrap();
    for i in 0..c.nj {
        if cfa[i] == 0.0 && cva[i] == 0.0 {
            continue;
        }
        let h = s.node_head[i] - c.m.nodes.el[i];
        let mut qref = 0.0;
        if h > 0.0 {
            if cfa[i] > 0.0 {
                qref = (h / cfa[i]).sqrt();
            }
            if cva[i] > 0.0 {
                qref += c.libm.pow(h / cva[i], 1.5);
            }
        }
        let qtest = qfa[i] + qva[i];
        if (qref - qtest).abs() > QTOL {
            return false;
        }
    }
    true
}

fn pdaconverged(c: &Ctx<'_>, s: &mut State) -> bool {
    const QTOL: f64 = 0.0001;
    let h = &c.m.hyd;
    let mut converged = true;
    let mut total_demand = 0.0;
    let mut total_reduction = 0.0;
    let dp = h.preq - h.pmin;
    s.solver.deficient_nodes = 0;
    s.solver.demand_reduction = 0.0;
    for i in 0..c.nj {
        if s.full_demand[i] <= 0.0 {
            continue;
        }
        let p = s.node_head[i] - c.m.nodes.el[i];
        let q = if p <= h.pmin {
            0.0
        } else if p >= h.preq {
            s.full_demand[i]
        } else {
            let r = (p - h.pmin) / dp;
            s.full_demand[i] * c.libm.pow(r, h.pexp)
        };
        if (q - s.demand_flow[i]).abs() > QTOL {
            converged = false;
        }
        if s.demand_flow[i] + QTOL < s.full_demand[i] {
            s.solver.deficient_nodes += 1;
            total_demand += s.full_demand[i];
            total_reduction += s.full_demand[i] - s.demand_flow[i];
        }
    }
    if total_demand > 0.0 {
        s.solver.demand_reduction = total_reduction / total_demand * 100.0;
    }
    converged
}
