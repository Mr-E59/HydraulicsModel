//! The next time step and tank levels: a port of `timestep`,
//! `tanktimestep`, `controltimestep`, `tanklevels` and `tankgrade`
//! (hydraul.c). Rule-based controls (`ruletimestep`) are in `rules.rs`.

// A literal port: loops, assignments and if/else chains keep the shape of
// the C code so it can be reviewed line by line against it.
#![allow(clippy::needless_range_loop, clippy::assign_op_pattern, clippy::if_same_then_else)]

use super::{Ctx, interp, tankvolume};
use crate::model::field::{HEAD, VOLUME};
use crate::model::{ControlType, LinkType};
use crate::state::{QZERO, State};

const SECPERDAY: i64 = 86400;

/// C's `ROUND(x)` macro (types.h): `(int)(x + .5)` / `(int)(x - .5)`,
/// clamped to the `int` range (NaN gives INT_MIN).
pub(crate) fn round(x: f64) -> i64 {
    let r = if x >= i32::MAX as f64 {
        i32::MAX
    } else if x >= 0.0 {
        (x + 0.5) as i32
    } else if x > i32::MIN as f64 {
        (x - 0.5) as i32
    } else {
        i32::MIN
    };
    r as i64
}

/// `tankgrade(i, v)`: water level of tank `i` at volume `v`.
pub(crate) fn tankgrade(c: &Ctx<'_>, i: usize, v: f64) -> f64 {
    let m = c.m;
    let t = &m.tanks;
    match t.vcurve[i] {
        None => t.hmin[i] + (v - t.vmin[i]) / t.a[i],
        Some(cv) => {
            let cv = &m.curves[cv as usize];
            let y = interp(&cv.y, &cv.x, v * m.units.ucf[VOLUME]);
            m.nodes.el[t.node[i] as usize] + y / m.units.ucf[HEAD]
        }
    }
}

/// `timestep()`: the next step length; tank levels are advanced by it
/// (through the rule-step walk when there are rules).
pub(crate) fn timestep(c: &Ctx<'_>, s: &mut State, actions: &mut Vec<(usize, bool, usize)>) -> i64 {
    let t = &c.m.times;
    let mut tstep = t.hstep;
    let n = ((s.htime + t.pstart) / t.pstep) + 1;
    let d = n * t.pstep - (s.htime + t.pstart);
    if d > 0 && d < tstep {
        tstep = d;
    }
    let d = s.rtime - s.htime;
    if d > 0 && d < tstep {
        tstep = d;
    }
    let d = t.dur - s.htime;
    if d > 0 && d < tstep {
        tstep = d;
    }
    tanktimestep(c, s, &mut tstep);
    controltimestep(c, s, &mut tstep);
    if !c.m.rules.is_empty() {
        tstep = super::rules::ruletimestep(c, s, tstep, actions);
    } else {
        tanklevels(c, s, tstep);
    }
    tstep
}

/// `tanktimestep()`: shorten the step to the first tank fill or drain time.
fn tanktimestep(c: &Ctx<'_>, s: &State, tstep: &mut i64) {
    let m = c.m;
    let tk = &m.tanks;
    for i in 0..tk.len() {
        if tk.a[i] == 0.0 {
            continue;
        }
        let n = tk.node[i] as usize;
        let h = s.node_head[n];
        let q = s.node_demand[n];
        if q.abs() <= QZERO {
            continue;
        }
        let v = if q > 0.0 && h < tk.hmax[i] {
            tk.vmax[i] - s.tank_v[i]
        } else if q < 0.0 && h > tk.hmin[i] {
            tk.vmin[i] - s.tank_v[i]
        } else {
            continue;
        };
        let xt = v / q;
        if xt.abs() > (*tstep + 1) as f64 {
            continue;
        }
        let t = round(xt);
        if t > 0 && t < *tstep {
            *tstep = t;
        }
    }
}

/// `controltimestep()`: shorten the step to the first simple control that
/// would change its link.
fn controltimestep(c: &Ctx<'_>, s: &State, tstep: &mut i64) {
    let m = c.m;
    let ctl = &m.controls;
    for i in 0..ctl.link.len() {
        let mut t: i64 = 0;
        if !ctl.enabled[i] {
            continue;
        }
        if let Some(n) = ctl.node[i] {
            let n = n as usize;
            if n < c.nj {
                continue; // not a tank or reservoir
            }
            let j = n - c.nj;
            let h = s.node_head[n];
            let q = s.node_demand[n];
            if q.abs() <= QZERO {
                continue;
            }
            let g = ctl.grade[i];
            if (h < g && ctl.kind[i] == ControlType::HiLevel && q > 0.0)
                || (h > g && ctl.kind[i] == ControlType::LowLevel && q < 0.0)
            {
                let v = tankvolume(m, j, g) - s.tank_v[j];
                t = round(v / q);
            }
        }
        if ctl.kind[i] == ControlType::Timer && ctl.time[i] > s.htime {
            t = ctl.time[i] - s.htime;
        }
        if ctl.kind[i] == ControlType::TimeOfDay {
            let t1 = (s.htime + m.times.tstart) % SECPERDAY;
            let t2 = ctl.time[i];
            t = if t2 >= t1 { t2 - t1 } else { SECPERDAY - t1 + t2 };
        }
        if t > 0 && t < *tstep {
            let k = ctl.link[i] as usize;
            if (m.links.kind[k] > LinkType::Pipe && s.link_setting[k] != ctl.setting[i])
                || s.link_status[k] != ctl.status[i]
            {
                *tstep = t;
            }
        }
    }
}

/// `tanklevels(tstep)`: integrate tank volumes over `tstep` seconds.
pub(crate) fn tanklevels(c: &Ctx<'_>, s: &mut State, tstep: i64) {
    let m = c.m;
    let tk = &m.tanks;
    for i in 0..tk.len() {
        if tk.a[i] == 0.0 {
            continue;
        }
        let n = tk.node[i] as usize;
        let q = s.node_demand[n];
        if q.abs() <= QZERO {
            continue;
        }
        let dv = q * tstep as f64;
        s.tank_v[i] += dv;
        if s.tank_v[i] + q >= tk.vmax[i] {
            s.tank_v[i] = tk.vmax[i];
        } else if s.tank_v[i] + q <= tk.vmin[i] {
            s.tank_v[i] = tk.vmin[i];
        }
        s.node_head[n] = tankgrade(c, i, s.tank_v[i]);
    }
}
