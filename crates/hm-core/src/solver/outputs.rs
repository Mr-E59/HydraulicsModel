//! What a step reports besides the solution: warning codes and the halt
//! flag (`runhyd`, `writehydwarn` in report.c), and the end-of-period
//! bookkeeping of `nexthyd`: pump energy (`getenergy`, `addenergy`) and the
//! flow balance (flowbalance.c).

// A literal port: loops, assignments and if/else chains keep the shape of
// the C code so it can be reviewed line by line against it.
#![allow(clippy::needless_range_loop, clippy::assign_op_pattern, clippy::if_same_then_else)]

use super::{Ctx, Event, Warning, interp, pattern_factor};
use crate::model::field::FLOW;
use crate::model::{DemandModel, Status};
use crate::state::{QZERO, State};

const KW_PER_HP: f64 = 0.7457;

/// `writehydwarn(iter, relerr)`: the warning code of a solved step. The last
/// applicable check wins (2, 6, 5, 4, 1); code 3 is never returned (see
/// docs/EPANET_ISSUES.md). Under DDA it also counts `DeficientNodes`.
pub(crate) fn writehydwarn(c: &Ctx<'_>, s: &mut State, iter: i32, relerr: f64) -> i32 {
    let m = c.m;
    let h = &m.hyd;
    let mut flag = 0;
    if iter > h.max_iter && relerr <= h.hacc {
        c.event(s, Event::Warning(Warning::Unstable));
        flag = 2;
    }
    if h.demand_model == DemandModel::Dda {
        s.solver.deficient_nodes = 0;
        for i in 0..c.nj {
            if s.node_head[i] < m.nodes.el[i] && s.node_demand[i] > 0.0 {
                s.solver.deficient_nodes += 1;
            }
        }
        if s.solver.deficient_nodes > 0 {
            c.event(s, Event::Warning(Warning::NegativePressures));
            flag = 6;
        }
    }
    for v in 0..m.valves.link.len() {
        let j = m.valves.link[v] as usize;
        if s.link_status[j] >= Status::XFcv {
            c.event(s, Event::Warning(Warning::Valve { link: j, status: s.link_status[j] }));
            flag = 5;
        }
    }
    for i in 0..m.pumps.link.len() {
        let j = m.pumps.link[i] as usize;
        let mut st = s.link_status[j];
        if s.link_status[j] >= Status::Open {
            if s.link_flow[j] > s.link_setting[j] * c.p.pumps.qmax[i] {
                st = Status::XFlow;
            }
            if s.link_flow[j] < 0.0 {
                st = Status::XHead;
            }
        }
        if st == Status::XHead || st == Status::XFlow {
            c.event(s, Event::Warning(Warning::Pump { link: j, status: st }));
            flag = 4;
        }
    }
    if iter > h.max_iter && relerr > h.hacc {
        c.event(s, Event::Warning(Warning::Unbalanced { halted: h.extra_iter == -1 }));
        flag = 1;
    }
    if flag > 0 {
        c.event(s, Event::Disconnected);
        c.event(s, Event::WarningsEnd);
    }
    flag
}

/// `getenergy(k)` for pump `i`: (kW, efficiency fraction).
fn getenergy(c: &Ctx<'_>, s: &State, i: usize) -> (f64, f64) {
    let m = c.m;
    let k = m.pumps.link[i] as usize;
    if s.link_status[k] <= Status::Closed {
        return (0.0, 0.0);
    }
    let q = s.link_flow[k].abs();
    let dh = (s.node_head[m.links.n1[k] as usize] - s.node_head[m.links.n2[k] as usize]).abs();
    let mut e = m.hyd.epump;
    let speed = s.link_setting[k];
    if let Some(ci) = m.pumps.ecurve[i] {
        let q4eff = q / speed * m.units.ucf[FLOW];
        let cv = &m.curves[ci as usize];
        e = interp(&cv.x, &cv.y, q4eff);
        // Sarbu and Borza pump speed adjustment (hydraul.c:1045)
        e = 100.0 - ((100.0 - e) * c.libm.pow(1.0 / speed, 0.1));
    }
    e = if e <= 100.0 { e } else { 100.0 }; // MIN(e, 100.0)
    e = if e >= 1.0 { e } else { 1.0 }; // MAX(e, 1.0)
    e /= 100.0;
    let kw = dh * q * m.hyd.spgrav / 8.814 / e * KW_PER_HP;
    (kw, e)
}

/// `getallpumpsenergy()`.
pub(crate) fn getallpumpsenergy(c: &Ctx<'_>, s: &mut State) {
    for i in 0..c.m.pumps.link.len() {
        let (kw, e) = getenergy(c, s, i);
        s.energy[i].current_power = kw;
        s.energy[i].current_effic = e;
    }
}

/// `addenergy(hstep)`.
pub(crate) fn addenergy(c: &Ctx<'_>, s: &mut State, hstep: i64) {
    let m = c.m;
    let t = &m.times;
    let dt = if t.dur == 0 {
        1.0
    } else if s.htime < t.dur {
        hstep as f64 / 3600.0
    } else {
        0.0
    };
    if dt == 0.0 {
        return;
    }
    let n = (s.htime + t.pstart) / t.pstep;
    let c0 = m.hyd.ecost;
    let mut f0 = 1.0;
    if m.hyd.epat > 0 {
        f0 = pattern_factor(c.p, m.hyd.epat as usize, n);
    }
    let mut psum = 0.0;
    for j in 0..m.pumps.link.len() {
        let k = m.pumps.link[j] as usize;
        if s.energy[j].current_effic == 0.0 {
            continue;
        }
        let af = s.link_flow[k].abs();
        let q = if QZERO >= af { QZERO } else { af }; // MAX(QZERO, |q|)
        let mut cost = if m.pumps.ecost[j] > 0.0 { m.pumps.ecost[j] } else { c0 };
        let ip = m.pumps.epat[j] as usize;
        if ip > 0 {
            cost *= pattern_factor(c.p, ip, n);
        } else {
            cost *= f0;
        }
        let e = &mut s.energy[j];
        let p = e.current_power;
        let eff = e.current_effic;
        psum += p;
        e.time_on_line += dt;
        e.efficiency += eff * dt;
        e.kwhrs_per_flow += p / q * dt;
        e.kwhrs += p * dt;
        e.max_kwatts = if e.max_kwatts >= p { e.max_kwatts } else { p }; // MAX
        e.total_cost += cost * p * dt;
    }
    let emax = s.solver.emax;
    s.solver.emax = if emax >= psum { emax } else { psum };
}

/// `updateflowbalance(hstep)`.
pub(crate) fn updateflowbalance(c: &Ctx<'_>, s: &mut State, hstep: i64) {
    let m = c.m;
    let dt = if m.times.dur == 0 {
        1.0
    } else if s.htime < m.times.dur {
        hstep as f64
    } else {
        return;
    };
    // total in, total out, consumer, emitter, leakage, deficit, storage
    let (mut tin, mut tout, mut cons, mut emit, mut leak, mut defic, mut stor) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    s.solver.leakage_loss = 0.0;
    for i in 0..c.nj {
        let v = s.demand_flow[i];
        if v < 0.0 {
            tin += -v;
        } else {
            cons += v;
            tout += v;
        }
        let v = s.emitter_flow[i];
        emit += v;
        tout += v;
        let v = s.leakage_flow[i];
        leak += v;
        tout += v;
        if m.hyd.demand_model == DemandModel::Pda && s.full_demand[i] > 0.0 {
            let deficit = s.full_demand[i] - s.demand_flow[i];
            if deficit > 0.0 {
                defic += deficit;
            }
        }
    }
    for j in 0..m.tanks.len() {
        let i = m.tanks.node[j] as usize;
        let v = s.node_demand[i];
        if m.tanks.a[j] == 0.0 {
            if v >= 0.0 {
                tout += v;
            } else {
                tin += -v;
            }
        } else {
            stor += v;
        }
    }
    let mut v = tin;
    if stor < 0.0 {
        v += -stor;
    }
    if v > 0.0 {
        s.solver.leakage_loss = leak / v * 100.0;
    }
    let fb = &mut s.flow_balance;
    fb[0] += tin * dt;
    fb[1] += tout * dt;
    fb[2] += cons * dt;
    fb[3] += emit * dt;
    fb[4] += leak * dt;
    fb[5] += defic * dt;
    fb[6] += stor * dt;
}

/// `endflowbalance(tFinal)`.
pub(crate) fn endflowbalance(s: &mut State, tfinal: i64) {
    let seconds = if tfinal > 0 { tfinal as f64 } else { 1.0 };
    let fb = &mut s.flow_balance;
    for v in fb.iter_mut().take(7) {
        *v /= seconds;
    }
    let mut qin = fb[0];
    let mut qout = fb[1];
    let qstor = fb[6];
    if qstor > 0.0 {
        qout += qstor;
    } else {
        qin -= qstor;
    }
    fb[7] = if qin == qout {
        1.0
    } else if qin > 0.0 {
        qout / qin
    } else {
        0.0
    };
}

/// The state effect of `writehydstat()` (report.c), which runs after every
/// solve when `[REPORT] STATUS` is YES or FULL, and also, unconditionally,
/// when a solve fails with error 110 (via `writehyderr()`): old tank statuses become
/// FILLING/EMPTYING/OVERFLOWING/CLOSED from the tank's net inflow, and old
/// link statuses become the current ones. `OldStatus` is exported, so this
/// report option changes results (docs/EPANET_ISSUES.md).
pub(crate) fn writehydstat(c: &Ctx<'_>, s: &mut State) {
    let m = c.m;
    let nl = m.links.len();
    for i in 0..m.tanks.len() {
        let n = m.tanks.node[i] as usize;
        let d = s.node_demand[n];
        let old = s.old_status[nl + i];
        let newstat = if d.abs() < 0.001 {
            Status::Closed
        } else if d < 0.0 {
            Status::Emptying
        } else if d > 0.0 {
            if m.tanks.a[i] > 0.0 && (s.node_head[n] - m.tanks.hmax[i]).abs() < 0.001 {
                Status::Overflowing
            } else {
                Status::Filling
            }
        } else {
            old
        };
        if newstat != old {
            s.old_status[nl + i] = newstat;
        }
    }
    for i in 0..nl {
        if s.link_status[i] != s.old_status[i] {
            s.old_status[i] = s.link_status[i];
        }
    }
}
