//! Status checks: a port of EPANET's `hydstatus.c` (valve, link, check
//! valve, pump, FCV and tank-link statuses) and of `badvalve` and `pswitch`
//! from `hydsolver.c`.

// A literal port: loops, assignments and if/else chains keep the shape of
// the C code so it can be reviewed line by line against it.
#![allow(clippy::needless_range_loop, clippy::assign_op_pattern, clippy::if_same_then_else)]

use super::{Ctx, Event};
use crate::model::{ControlType, LinkType, MISSING, PumpType, Status};
use crate::state::State;

const BIG: f64 = 1.0e10;
const TINY: f64 = 1.0e-6;

/// `valvestatus()`: PRV and PSV statuses. True if any changed.
pub(crate) fn valvestatus(c: &Ctx<'_>, s: &mut State) -> bool {
    let m = c.m;
    let mut change = false;
    for v in 0..m.valves.link.len() {
        let k = m.valves.link[v] as usize;
        if s.link_setting[k] == MISSING {
            continue;
        }
        let n1 = m.links.n1[k] as usize;
        let n2 = m.links.n2[k] as usize;
        let status = s.link_status[k];
        match m.links.kind[k] {
            LinkType::Prv => {
                let hset = m.nodes.el[n2] + s.link_setting[k];
                s.link_status[k] = prvstatus(c, s, k, status, hset, s.node_head[n1], s.node_head[n2]);
            }
            LinkType::Psv => {
                let hset = m.nodes.el[n1] + s.link_setting[k];
                s.link_status[k] = psvstatus(c, s, k, status, hset, s.node_head[n1], s.node_head[n2]);
            }
            _ => continue,
        }
        if status != s.link_status[k] {
            c.event(s, Event::StatChange { link: k, old: status, new: s.link_status[k] });
            change = true;
        }
    }
    change
}

/// `linkstatus()`: CVs, pumps, FCVs and links to tanks. True if any changed.
pub(crate) fn linkstatus(c: &Ctx<'_>, s: &mut State) -> bool {
    let m = c.m;
    let mut change = false;
    for k in 0..m.links.len() {
        let n1 = m.links.n1[k] as usize;
        let n2 = m.links.n2[k] as usize;
        let dh = s.node_head[n1] - s.node_head[n2];
        let status = s.link_status[k];
        if status == Status::XHead || status == Status::TempClosed {
            s.link_status[k] = Status::Open;
        }
        let kind = m.links.kind[k];
        if kind == LinkType::CvPipe {
            s.link_status[k] = cvstatus(c, s.link_status[k], dh, s.link_flow[k]);
        }
        if kind == LinkType::Pump && s.link_status[k] >= Status::Open && s.link_setting[k] > 0.0 {
            s.link_status[k] = pumpstatus(c, s, k, -dh);
        }
        if kind == LinkType::Fcv && s.link_setting[k] != MISSING {
            s.link_status[k] = fcvstatus(c, s, k, status, s.node_head[n1], s.node_head[n2]);
        }
        if n1 >= c.nj {
            tankstatus(c, s, k, n1, s.link_flow[k]);
        }
        if n2 >= c.nj {
            tankstatus(c, s, k, n2, -s.link_flow[k]);
        }
        if status != s.link_status[k] {
            change = true;
            c.event(s, Event::StatChange { link: k, old: status, new: s.link_status[k] });
        }
    }
    change
}

fn cvstatus(c: &Ctx<'_>, st: Status, dh: f64, q: f64) -> Status {
    let h = &c.m.hyd;
    if dh.abs() > h.htol {
        if dh < -h.htol {
            Status::Closed
        } else if q < -h.qtol {
            Status::Closed
        } else {
            Status::Open
        }
    } else if q < -h.qtol {
        Status::Closed
    } else {
        st
    }
}

fn pumpstatus(c: &Ctx<'_>, s: &State, k: usize, dh: f64) -> Status {
    let p = c.p.pump_of_link[k] as usize;
    let hmax;
    if c.p.pumps.ptype[p] == PumpType::ConstHp {
        hmax = BIG;
        if s.link_flow[k] < TINY {
            return Status::TempClosed;
        }
    } else {
        let set = s.link_setting[k];
        hmax = (set * set) * c.p.pumps.hmax[p];
    }
    if dh > hmax + c.m.hyd.htol {
        return Status::XHead;
    }
    Status::Open
}

fn prvstatus(c: &Ctx<'_>, s: &State, k: usize, st: Status, hset: f64, h1: f64, h2: f64) -> Status {
    let (htol, qtol) = (c.m.hyd.htol, c.m.hyd.qtol);
    let q = s.link_flow[k];
    let hml = c.m.links.km[k] * (q * q);
    match st {
        Status::Active => {
            if q < -qtol {
                Status::Closed
            } else if h1 - hml < hset - htol {
                Status::Open
            } else {
                Status::Active
            }
        }
        Status::Open => {
            if q < -qtol {
                Status::Closed
            } else if h2 >= hset + htol {
                Status::Active
            } else {
                Status::Open
            }
        }
        Status::Closed => {
            if h1 >= hset + htol && h2 < hset - htol {
                Status::Active
            } else if h1 < hset - htol && h1 > h2 + htol {
                Status::Open
            } else {
                Status::Closed
            }
        }
        Status::XPressure => {
            if q < -qtol {
                Status::Closed
            } else {
                st
            }
        }
        _ => st,
    }
}

fn psvstatus(c: &Ctx<'_>, s: &State, k: usize, st: Status, hset: f64, h1: f64, h2: f64) -> Status {
    let (htol, qtol) = (c.m.hyd.htol, c.m.hyd.qtol);
    let q = s.link_flow[k];
    let hml = c.m.links.km[k] * (q * q);
    match st {
        Status::Active => {
            if q < -qtol {
                Status::Closed
            } else if h2 + hml > hset + htol {
                Status::Open
            } else {
                Status::Active
            }
        }
        Status::Open => {
            if q < -qtol {
                Status::Closed
            } else if h1 < hset - htol {
                Status::Active
            } else {
                Status::Open
            }
        }
        Status::Closed => {
            if h2 > hset + htol && h1 > h2 + htol {
                Status::Open
            } else if h1 >= hset + htol && h1 > h2 + htol {
                Status::Active
            } else {
                Status::Closed
            }
        }
        Status::XPressure => {
            if q < -qtol {
                Status::Closed
            } else {
                st
            }
        }
        _ => st,
    }
}

fn fcvstatus(c: &Ctx<'_>, s: &State, k: usize, st: Status, h1: f64, h2: f64) -> Status {
    let (htol, qtol) = (c.m.hyd.htol, c.m.hyd.qtol);
    let q = s.link_flow[k];
    let mut status = st;
    if h1 - h2 < -htol {
        status = Status::XFcv;
    } else if q < -qtol {
        status = Status::XFcv;
    } else if st == Status::XFcv && q >= s.link_setting[k] {
        status = Status::Active;
    } else if status == Status::Active && (h1 - h2) / (q * q) < c.m.links.km[k] {
        status = Status::XFcv;
    }
    status
}

fn tankstatus(c: &Ctx<'_>, s: &mut State, k: usize, n: usize, q: f64) {
    if s.link_status[k] <= Status::Closed {
        return;
    }
    let i = n - c.nj;
    let t = &c.m.tanks;
    if t.a[i] == 0.0 {
        return;
    }
    if s.tank_v[i] >= t.vmax[i] && !t.can_overflow[i] && q < 0.0 {
        s.link_status[k] = Status::TempClosed;
    } else if s.tank_v[i] <= t.vmin[i] && q > 0.0 {
        s.link_status[k] = Status::TempClosed;
    }
}

/// `badvalve(n)`: `n` is the 1-based node of the ill-conditioned row. If an
/// ACTIVE PRV/PSV/FCV ends there, it gets status XPRESSURE/XFCV (true).
pub(crate) fn badvalve(c: &Ctx<'_>, s: &mut State, n: usize) -> bool {
    let m = c.m;
    for v in 0..m.valves.link.len() {
        let k = m.valves.link[v] as usize;
        let n1 = m.links.n1[k] as usize + 1;
        let n2 = m.links.n2[k] as usize + 1;
        if n == n1 || n == n2 {
            let t = m.links.kind[k];
            if matches!(t, LinkType::Prv | LinkType::Psv | LinkType::Fcv) && s.link_status[k] == Status::Active {
                c.event(s, Event::BadValve { link: k });
                s.link_status[k] = if t == LinkType::Fcv { Status::XFcv } else { Status::XPressure };
                return true;
            }
            return false;
        }
    }
    false
}

/// `pswitch()`: controls on junction pressure. True if any acted.
pub(crate) fn pswitch(c: &Ctx<'_>, s: &mut State) -> bool {
    let m = c.m;
    let ctl = &m.controls;
    let htol = m.hyd.htol;
    let mut anychange = false;
    for i in 0..ctl.link.len() {
        let k = ctl.link[i] as usize;
        let mut reset = false;
        if let Some(n) = ctl.node[i] {
            let n = n as usize;
            if n < c.nj {
                if ctl.kind[i] == ControlType::LowLevel && s.node_head[n] <= ctl.grade[i] + htol {
                    reset = true;
                }
                if ctl.kind[i] == ControlType::HiLevel && s.node_head[n] >= ctl.grade[i] - htol {
                    reset = true;
                }
            }
        }
        if reset {
            let st = s.link_status[k];
            let kind = m.links.kind[k];
            let mut change = false;
            if kind == LinkType::Pipe && st != ctl.status[i] {
                change = true;
            }
            if kind == LinkType::Pump && s.link_setting[k] != ctl.setting[i] {
                change = true;
            }
            if kind >= LinkType::Prv {
                if s.link_setting[k] != ctl.setting[i] {
                    change = true;
                } else if s.link_setting[k] == MISSING && st != ctl.status[i] {
                    change = true;
                }
            }
            if change {
                s.link_status[k] = ctl.status[i];
                if kind > LinkType::Pipe {
                    s.link_setting[k] = ctl.setting[i];
                }
                c.event(s, Event::StatChange { link: k, old: st, new: s.link_status[k] });
                anychange = true;
            }
        }
    }
    anychange
}
