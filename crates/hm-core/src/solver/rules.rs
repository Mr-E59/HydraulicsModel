//! Rule-based controls: a port of `ruletimestep` (hydraul.c) and of the
//! evaluation half of `rules.c`: `checkrules`, `evalpremises`,
//! `checktime`, `checkstatus`, `checkvalue`, the action list and
//! `takeactions`. Premise values are in the input's units, as EPANET keeps
//! them: the state is converted with `Ucf` before comparing. Codes follow
//! `rules.c`'s enums (see `hm_core::model::Premise`). See the rules section
//! of docs/EPANET_ISSUES.md for the behaviour this reproduces.

// A literal port: loops, assignments and if/else chains keep the shape of
// the C code so it can be reviewed line by line against it.
#![allow(clippy::needless_range_loop, clippy::assign_op_pattern, clippy::if_same_then_else)]

use super::timestep::tanklevels;
use super::{Ctx, Event, resetpumpflow, setlinksetting};
use crate::model::field::{DEMAND, FLOW, HEAD, PRESSURE};
use crate::model::{Action, LinkType, MISSING, Premise, Status};
use crate::state::State;

const SECPERDAY: i64 = 86400;
const TINY: f64 = 1.0e-6;

// rules.c enums
const R_OR: i32 = 3;
const R_SYSTEM: i32 = 8;
const V_DEMAND: i32 = 0;
const V_HEAD: i32 = 1;
const V_GRADE: i32 = 2;
const V_LEVEL: i32 = 3;
const V_PRESSURE: i32 = 4;
const V_FLOW: i32 = 5;
const V_SETTING: i32 = 7;
const V_TIME: i32 = 9;
const V_CLOCKTIME: i32 = 10;
const V_FILLTIME: i32 = 11;
const V_DRAINTIME: i32 = 12;
const EQ: i32 = 0;
const NE: i32 = 1;
const LE: i32 = 2;
const GE: i32 = 3;
const LT: i32 = 4;
const GT: i32 = 5;
const IS_OPEN: i32 = 1;
const IS_CLOSED: i32 = 2;
const IS_ACTIVE: i32 = 3;

/// `ruletimestep(tstep)`: step through the period in rule steps, moving
/// tank levels, until a rule takes an action or the period ends. Returns
/// the (possibly shortened) time step; the clock is left unchanged.
pub(crate) fn ruletimestep(c: &Ctx<'_>, s: &mut State, tstep: i64, list: &mut Vec<(usize, bool, usize)>) -> i64 {
    let t = &c.m.times;
    let tnow = s.htime;
    let tmax = tnow + tstep;
    let (mut dt, mut dt1);
    if c.m.rules.is_empty() || t.rulestep <= 0 {
        dt = tstep;
        dt1 = dt;
    } else {
        dt = t.rulestep;
        dt1 = t.rulestep - (tnow % t.rulestep);
    }
    dt = dt.min(tstep);
    dt1 = dt1.min(tstep);
    if dt1 == 0 {
        dt1 = dt;
    }
    loop {
        s.htime += dt1;
        tanklevels(c, s, dt1);
        if checkrules(c, s, dt1, list) > 0 {
            break;
        }
        dt = dt.min(tmax - s.htime);
        dt1 = dt;
        if dt <= 0 {
            break;
        }
    }
    let new_step = s.htime - tnow;
    s.htime = tnow;
    new_step
}

/// `checkrules(dt)`: evaluate every enabled rule at the current time and
/// take the resulting actions. Returns the number of actions taken.
fn checkrules(c: &Ctx<'_>, s: &mut State, dt: i64, list: &mut Vec<(usize, bool, usize)>) -> i32 {
    let rules = &c.m.rules;
    let time1 = s.htime - dt + 1;
    // EPANET's action list: built by prepending, one entry per link.
    // Entries are (rule index, then/else, action index); the buffer has
    // room for every action (Workspace::actions), so this never allocates.
    list.clear();
    for i in 0..rules.len() {
        if !rules[i].enabled {
            continue;
        }
        if evalpremises(c, s, &rules[i].premises, time1) {
            updateactionlist(c, list, i, true);
        } else if !rules[i].else_actions.is_empty() {
            updateactionlist(c, list, i, false);
        }
    }
    if list.is_empty() {
        return 0;
    }
    takeactions(c, s, list)
}

fn action<'a>(c: &'a Ctx<'_>, item: (usize, bool, usize)) -> &'a Action {
    let r = &c.m.rules[item.0];
    if item.1 { &r.then_actions[item.2] } else { &r.else_actions[item.2] }
}

/// `updateactionlist(i, actions)`: add rule `i`'s actions, replacing a
/// listed action on the same link only for a strictly higher priority.
fn updateactionlist(c: &Ctx<'_>, list: &mut Vec<(usize, bool, usize)>, i: usize, then: bool) {
    let r = &c.m.rules[i];
    let actions = if then { &r.then_actions } else { &r.else_actions };
    for (ai, a) in actions.iter().enumerate() {
        // onactionlist(): the list is walked from its head, the most
        // recently added item; in this Vec the head is the last element.
        let mut found = false;
        for item in list.iter_mut().rev() {
            if action(c, *item).link == a.link {
                if r.priority > c.m.rules[item.0].priority {
                    *item = (i, then, ai);
                }
                found = true;
                break;
            }
        }
        if !found {
            list.push((i, then, ai)); // prepend = push at the head (the end)
        }
    }
}

/// `evalpremises()`: AND short-circuits; OR only rescues a false result.
fn evalpremises(c: &Ctx<'_>, s: &State, premises: &[Premise], time1: i64) -> bool {
    let mut result = true;
    for p in premises {
        if p.logop == R_OR {
            if !result {
                result = checkpremise(c, s, p, time1);
            }
        } else {
            if !result {
                return false;
            }
            result = checkpremise(c, s, p, time1);
        }
    }
    result
}

fn checkpremise(c: &Ctx<'_>, s: &State, p: &Premise, time1: i64) -> bool {
    if p.variable == V_TIME || p.variable == V_CLOCKTIME {
        checktime(c, s, p, time1)
    } else if p.status > 0 {
        checkstatus(s, p)
    } else {
        checkvalue(c, s, p)
    }
}

/// `checktime()`: `=`/`<>` test the interval [time1, Htime], with the wrap
/// past midnight for clock times.
fn checktime(c: &Ctx<'_>, s: &State, p: &Premise, time1: i64) -> bool {
    let tstart = c.m.times.tstart;
    let (t1, t2) = if p.variable == V_TIME {
        (time1, s.htime)
    } else {
        ((time1 + tstart) % SECPERDAY, (s.htime + tstart) % SECPERDAY)
    };
    let x = p.value;
    let (t1f, t2f) = (t1 as f64, t2 as f64);
    match p.relop {
        LT => {
            if t2f >= x {
                return false;
            }
        }
        LE => {
            if t2f > x {
                return false;
            }
        }
        GT => {
            if t2f <= x {
                return false;
            }
        }
        GE => {
            if t2f < x {
                return false;
            }
        }
        EQ | NE => {
            let flag = if t2 < t1 { x >= t1f || x <= t2f } else { x >= t1f && x <= t2f };
            if p.relop == EQ && !flag {
                return false;
            }
            if p.relop == NE && flag {
                return false;
            }
        }
        _ => {}
    }
    true
}

/// `checkstatus()`.
fn checkstatus(s: &State, p: &Premise) -> bool {
    match p.status {
        IS_OPEN | IS_CLOSED | IS_ACTIVE => {
            let i = s.link_status[(p.index - 1) as usize];
            let j = if i <= Status::Closed {
                IS_CLOSED
            } else if i == Status::Active {
                IS_ACTIVE
            } else {
                IS_OPEN
            };
            (j == p.status && p.relop == EQ) || (j != p.status && p.relop == NE)
        }
        _ => false,
    }
}

/// `checkvalue()`: compare a node, link or system value, in the input's
/// units, with a 0.001 tolerance applied asymmetrically.
fn checkvalue(c: &Ctx<'_>, s: &State, p: &Premise) -> bool {
    let m = c.m;
    let ucf = &m.units.ucf;
    let tol = 1.0e-3;
    let i = p.index as usize; // EPANET 1-based
    let x = match p.variable {
        V_DEMAND => {
            if p.object == R_SYSTEM {
                s.solver.dsystem * ucf[DEMAND]
            } else {
                s.node_demand[i - 1] * ucf[DEMAND]
            }
        }
        V_HEAD | V_GRADE => s.node_head[i - 1] * ucf[HEAD],
        V_PRESSURE => (s.node_head[i - 1] - m.nodes.el[i - 1]) * ucf[PRESSURE],
        V_LEVEL => (s.node_head[i - 1] - m.nodes.el[i - 1]) * ucf[HEAD],
        V_FLOW => s.link_flow[i - 1].abs() * ucf[FLOW],
        V_SETTING => {
            let k = i - 1;
            if s.link_setting[k] == MISSING {
                return false;
            }
            let x = s.link_setting[k];
            match m.links.kind[k] {
                LinkType::Prv | LinkType::Psv | LinkType::Pbv => x * ucf[PRESSURE],
                LinkType::Fcv => x * ucf[FLOW],
                _ => x,
            }
        }
        V_FILLTIME | V_DRAINTIME => {
            if i <= c.nj {
                return false;
            }
            let j = i - 1 - c.nj;
            if m.tanks.a[j] == 0.0 {
                return false;
            }
            let q = s.node_demand[i - 1];
            if p.variable == V_FILLTIME {
                if q <= TINY {
                    return false;
                }
                (m.tanks.vmax[j] - s.tank_v[j]) / q
            } else {
                if q >= -TINY {
                    return false;
                }
                (m.tanks.vmin[j] - s.tank_v[j]) / q
            }
        }
        _ => return false,
    };
    let v = p.value;
    // C: "if (condition) return 0;" (written as negations so NaN behaves alike)
    #[allow(clippy::nonminimal_bool, clippy::neg_cmp_op_on_partial_ord)]
    match p.relop {
        EQ => !((x - v).abs() > tol),
        NE => !((x - v).abs() < tol),
        LT => !(x > v + tol),
        LE => !(x > v - tol),
        GT => !(x < v - tol),
        GE => !(x < v + tol),
        _ => true,
    }
}

/// `setlinkstatus(k, value)`: 1 opens, 0 closes.
fn setlinkstatus(c: &Ctx<'_>, s: &mut State, k: usize, open: bool) {
    let t = c.m.links.kind[k];
    if open {
        if t == LinkType::Pump {
            s.link_setting[k] = 1.0;
            if s.link_status[k] == Status::Closed {
                resetpumpflow(c, s, k);
            }
        }
        if t > LinkType::Pump && t != LinkType::Gpv {
            s.link_setting[k] = MISSING;
        }
        s.link_status[k] = Status::Open;
    } else {
        if t == LinkType::Pump {
            s.link_setting[k] = 0.0;
        }
        if t > LinkType::Pump && t != LinkType::Gpv {
            s.link_setting[k] = MISSING;
        }
        s.link_status[k] = Status::Closed;
    }
}

/// `takeactions()`: apply the listed actions from the head of the list;
/// an action counts only if it changes the link.
fn takeactions(c: &Ctx<'_>, s: &mut State, list: &[(usize, bool, usize)]) -> i32 {
    let ucf = &c.m.units.ucf;
    let tol = 1.0e-3;
    let mut n = 0;
    for item in list.iter().rev() {
        let a = action(c, *item);
        let k = (a.link - 1) as usize;
        let st = s.link_status[k];
        let v = s.link_setting[k];
        let mut x = a.setting;
        let mut flag = false;
        if a.status == IS_OPEN && st <= Status::Closed {
            setlinkstatus(c, s, k, true);
            flag = true;
        } else if a.status == IS_CLOSED && st > Status::Closed {
            setlinkstatus(c, s, k, false);
            flag = true;
        } else if x != MISSING {
            match c.m.links.kind[k] {
                LinkType::Prv | LinkType::Psv | LinkType::Pbv => x /= ucf[PRESSURE],
                LinkType::Fcv => x /= ucf[FLOW],
                _ => {}
            }
            if (x - v).abs() > tol {
                setlinksetting(c, s, k, x);
                flag = true;
            }
        }
        if flag {
            n += 1;
            c.event(s, Event::RuleAction { link: k, rule: item.0 });
        }
    }
    n
}
