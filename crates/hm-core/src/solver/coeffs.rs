//! Head-loss and matrix coefficients: a port of EPANET's `hydcoeffs.c` and
//! the solver half of `leakage.c`, in EPANET's floating-point order.
//!
//! Link and node arrays are 0-based; the matrix arrays (`aii`, `aij`, `f`)
//! are 1-based like EPANET's (`[0]` unused), indexed through `Prepared`'s
//! `row` and `ndx`.

// A literal port: loops, assignments and if/else chains keep the shape of
// the C code so it can be reviewed line by line against it.
#![allow(clippy::needless_range_loop, clippy::assign_op_pattern, clippy::if_same_then_else)]

use super::{Ctx, Workspace};
use crate::model::field::{FLOW, HEAD};
use crate::model::{DemandModel, HeadLoss, LinkType, MISSING, PumpType, Status};
use crate::prepare::coeffs::{CBIG, CSMALL};
use crate::state::State;

const PI: f64 = std::f64::consts::PI;
const TINY: f64 = 1.0e-6;
// hydcoeffs.c constants, copied verbatim: the same decimal text rounds to
// the same double in C and Rust, and keeps the port checkable against C.
#[allow(clippy::excessive_precision)]
const A1: f64 = 3.14159265358979323850e+03; // 1000*PI
#[allow(clippy::excessive_precision)]
const A2: f64 = 1.57079632679489661930e+03; // 500*PI
#[allow(clippy::excessive_precision)]
const A8: f64 = 4.61841319859066668690e+00; // 5.74*(PI/4)^.9
#[allow(clippy::excessive_precision)]
const A9: f64 = -8.68588963806503655300e-01; // -2/ln(10)
#[allow(clippy::excessive_precision)]
const AB: f64 = 3.28895476345399058690e-03; // 5.74/(4000^.9)
#[allow(clippy::excessive_precision)]
const AC: f64 = -5.14214965799093883760e-03; // AA*AB

/// `SGN(x)` as a double.
#[inline]
fn sgn(x: f64) -> f64 {
    if x < 0.0 { -1.0 } else { 1.0 }
}

pub(crate) fn addlowerbarrier(dq: f64, hloss: &mut f64, hgrad: &mut f64) {
    let a = 1.0e9 * dq;
    let b = (a * a + 1.0e-6).sqrt();
    *hloss += (a - b) / 2.;
    *hgrad += (1.0e9 / 2.) * (1.0 - a / b);
}

pub(crate) fn addupperbarrier(dq: f64, hloss: &mut f64, hgrad: &mut f64) {
    let a = 1.0e9 * dq;
    let b = (a * a + 1.0e-6).sqrt();
    *hloss += (a + b) / 2.;
    *hgrad += (1.0e9 / 2.) * (1.0 + a / b);
}

/// `headlosscoeffs()`: P and Y of every link.
pub(crate) fn headlosscoeffs(c: &Ctx<'_>, s: &mut State, w: &mut Workspace) {
    let m = c.m;
    for k in 0..m.links.len() {
        match m.links.kind[k] {
            LinkType::CvPipe | LinkType::Pipe => pipecoeff(c, s, w, k),
            LinkType::Pump => pumpcoeff(c, s, w, k),
            LinkType::Pbv => pbvcoeff(c, s, w, k),
            LinkType::Tcv => tcvcoeff(c, s, w, k),
            LinkType::Pcv => pcvcoeff(c, s, w, k),
            LinkType::Gpv => gpvcoeff(c, s, w, k),
            LinkType::Fcv | LinkType::Prv | LinkType::Psv => {
                if s.link_setting[k] == MISSING {
                    valvecoeff(c, s, w, k, m.links.km[k]);
                } else {
                    w.p[k] = 0.0;
                }
            }
        }
    }
}

/// `matrixcoeffs()`.
pub(crate) fn matrixcoeffs(c: &Ctx<'_>, s: &mut State, w: &mut Workspace) {
    w.aii.fill(0.0);
    w.aij.fill(0.0);
    w.f.fill(0.0);
    w.xflow.fill(0.0);
    linkcoeffs(c, s, w);
    emittercoeffs(c, s, w);
    demandcoeffs(c, s, w);
    if c.p.leakage.is_some() {
        leakagecoeffs(c, s, w);
    }
    nodecoeffs(c, s, w);
    valvecoeffs(c, s, w);
}

fn linkcoeffs(c: &Ctx<'_>, s: &State, w: &mut Workspace) {
    let (m, sp) = (c.m, &c.p.sparse);
    let nj = c.nj;
    for k in 0..m.links.len() {
        if w.p[k] == 0.0 {
            continue;
        }
        let n1 = m.links.n1[k] as usize;
        let n2 = m.links.n2[k] as usize;
        let r1 = sp.row[n1 + 1] as usize;
        let r2 = sp.row[n2 + 1] as usize;
        w.xflow[n1] -= s.link_flow[k];
        w.xflow[n2] += s.link_flow[k];
        w.aij[sp.ndx[k + 1] as usize] -= w.p[k];
        if n1 < nj {
            w.aii[r1] += w.p[k];
            w.f[r1] += w.y[k];
        } else {
            w.f[r2] += w.p[k] * s.node_head[n1];
        }
        if n2 < nj {
            w.aii[r2] += w.p[k];
            w.f[r2] -= w.y[k];
        } else {
            w.f[r1] += w.p[k] * s.node_head[n2];
        }
    }
}

fn nodecoeffs(c: &Ctx<'_>, s: &State, w: &mut Workspace) {
    let sp = &c.p.sparse;
    for i in 0..c.nj {
        w.xflow[i] -= s.demand_flow[i];
        w.f[sp.row[i + 1] as usize] += w.xflow[i];
    }
}

fn valvecoeffs(c: &Ctx<'_>, s: &mut State, w: &mut Workspace) {
    let m = c.m;
    for v in 0..m.valves.link.len() {
        let k = m.valves.link[v] as usize;
        if s.link_setting[k] == MISSING {
            continue;
        }
        let n1 = m.links.n1[k] as usize;
        let n2 = m.links.n2[k] as usize;
        match m.links.kind[k] {
            LinkType::Prv => prvcoeff(c, s, w, k, n1, n2),
            LinkType::Psv => psvcoeff(c, s, w, k, n1, n2),
            LinkType::Fcv => fcvcoeff(c, s, w, k, n1, n2),
            _ => continue,
        }
    }
}

fn emittercoeffs(c: &Ctx<'_>, s: &State, w: &mut Workspace) {
    let m = c.m;
    for i in 0..c.nj {
        if m.nodes.ke[i] == 0.0 {
            continue;
        }
        let (hloss, hgrad) = emitterheadloss(c, s, i);
        let row = c.p.sparse.row[i + 1] as usize;
        w.aii[row] += 1.0 / hgrad;
        w.f[row] += (hloss + m.nodes.el[i]) / hgrad;
        w.xflow[i] -= s.emitter_flow[i];
    }
}

/// `emitterheadloss()`.
pub(crate) fn emitterheadloss(c: &Ctx<'_>, s: &State, i: usize) -> (f64, f64) {
    let h = &c.m.hyd;
    let kei = c.m.nodes.ke[i];
    let ke = if CSMALL >= kei { CSMALL } else { kei }; // MAX(CSMALL, Ke)
    let q = s.emitter_flow[i];
    let mut hgrad = h.qexp * ke * c.libm.pow(q.abs(), h.qexp - 1.0);
    let mut hloss;
    if hgrad < h.rqtol {
        hgrad = h.rqtol / h.qexp;
        hloss = hgrad * q;
    } else {
        hloss = hgrad * q / h.qexp;
    }
    if h.emit_back_flag == 0 {
        addlowerbarrier(q, &mut hloss, &mut hgrad);
    }
    (hloss, hgrad)
}

fn demandcoeffs(c: &Ctx<'_>, s: &State, w: &mut Workspace) {
    let h = &c.m.hyd;
    if h.demand_model == DemandModel::Dda {
        return;
    }
    let dp = h.preq - h.pmin;
    let n = 1.0 / h.pexp;
    for i in 0..c.nj {
        if s.full_demand[i] <= 0.0 {
            continue;
        }
        let (hloss, hgrad) = demandheadloss(c, s, i, dp, n);
        if hgrad > 0.0 {
            let row = c.p.sparse.row[i + 1] as usize;
            w.aii[row] += 1.0 / hgrad;
            w.f[row] += (hloss + c.m.nodes.el[i] + h.pmin) / hgrad;
        }
    }
}

/// `demandheadloss()`.
pub(crate) fn demandheadloss(c: &Ctx<'_>, s: &State, i: usize, dp: f64, n: f64) -> (f64, f64) {
    let d = s.demand_flow[i];
    let dfull = s.full_demand[i];
    let r = d.abs() / dfull;
    let mut hgrad = n * dp * c.libm.pow(r, n - 1.0) / dfull;
    let mut hloss = hgrad * d / n;
    addlowerbarrier(d, &mut hloss, &mut hgrad);
    addupperbarrier(d - dfull, &mut hloss, &mut hgrad);
    (hloss, hgrad)
}

fn pipecoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize) {
    let h = &c.m.hyd;
    if s.link_status[k] <= Status::Closed {
        w.p[k] = 1.0 / CBIG;
        w.y[k] = s.link_flow[k];
        return;
    }
    if h.formflag == HeadLoss::DarcyWeisbach {
        dwpipecoeff(c, s, w, k);
        return;
    }
    let q = s.link_flow[k].abs();
    let ml = c.m.links.km[k];
    let r = s.link_r[k];
    let mut hgrad = h.hexp * r * c.libm.pow(q, h.hexp - 1.0);
    let mut hloss;
    if hgrad < h.rqtol {
        hgrad = h.rqtol / h.hexp;
        hloss = hgrad * q;
    } else {
        hloss = hgrad * q / h.hexp;
    }
    if ml > 0.0 {
        hloss += ml * q * q;
        hgrad += 2.0 * ml * q;
    }
    hloss *= sgn(s.link_flow[k]);
    w.p[k] = 1.0 / hgrad;
    w.y[k] = hloss / hgrad;
}

fn dwpipecoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize) {
    let l = &c.m.links;
    let flow = s.link_flow[k];
    let q = flow.abs();
    let mut r = s.link_r[k];
    let ml = l.km[k];
    let e = l.kc[k] / l.diam[k];
    let sv = c.m.hyd.viscos * l.diam[k];
    let (hloss, hgrad);
    if q <= A2 * sv {
        r = 16.0 * PI * sv * r;
        hloss = flow * (r + ml * q);
        hgrad = r + 2.0 * ml * q;
    } else {
        let mut dfdq = 0.0;
        let f = friction_factor(c, q, e, sv, &mut dfdq);
        let r1 = f * r + ml;
        hloss = r1 * q * flow;
        hgrad = (2.0 * r1 * q) + (dfdq * r * q * q);
    }
    w.p[k] = 1.0 / hgrad;
    w.y[k] = hloss / hgrad;
}

/// `frictionFactor()`: Swamee-Jain, or Dunlop's transition polynomial.
fn friction_factor(c: &Ctx<'_>, q: f64, e: f64, s: f64, dfdq: &mut f64) -> f64 {
    let w = q / s;
    if w >= A1 {
        let y1 = A8 / c.libm.pow(w, 0.9);
        let y2 = e / 3.7 + y1;
        let y3 = A9 * c.libm.log(y2);
        let f = 1.0 / (y3 * y3);
        *dfdq = 1.8 * f * y1 * A9 / y2 / y3 / q;
        f
    } else {
        let y2 = e / 3.7 + AB;
        let y3 = A9 * c.libm.log(y2);
        let fa = 1.0 / (y3 * y3);
        let fb = (2.0 + AC / (y2 * y3)) * fa;
        let r = w / A2;
        let x1 = 7.0 * fa - fb;
        let x2 = 0.128 - 17.0 * fa + 2.5 * fb;
        let x3 = -0.128 + 13.0 * fa - (fb + fb);
        let x4 = 0.032 - 3.0 * fa + 0.5 * fb;
        let f = x1 + r * (x2 + r * (x3 + r * x4));
        *dfdq = (x2 + r * (2.0 * x3 + r * 3.0 * x4)) / s / A2;
        f
    }
}

fn pumpcoeff(c: &Ctx<'_>, s: &mut State, w: &mut Workspace, k: usize) {
    let h = &c.m.hyd;
    let setting = s.link_setting[k];
    if s.link_status[k] <= Status::Closed || setting == 0.0 {
        w.p[k] = 1.0 / CBIG;
        w.y[k] = s.link_flow[k];
        return;
    }
    let q = s.link_flow[k].abs();
    let pi = c.p.pump_of_link[k] as usize;
    let ptype = c.p.pumps.ptype[pi];
    if ptype == PumpType::NoCurve {
        w.p[k] = 1.0 / CSMALL;
        w.y[k] = s.link_flow[k];
        return;
    }
    let (hgrad, hloss);
    if ptype == PumpType::Custom {
        let ci = c.m.pumps.hcurve[pi].unwrap() as usize;
        let (h0, r) = curvecoeff(c, ci, q / setting);
        s.pump_h0[pi] = -h0;
        s.pump_r[pi] = -r;
        s.pump_n[pi] = 1.0;
        hgrad = s.pump_r[pi] * setting;
        hloss = s.pump_h0[pi] * (setting * setting) + hgrad * s.link_flow[k];
    } else {
        let h0 = (setting * setting) * s.pump_h0[pi];
        let mut n = s.pump_n[pi];
        if (n - 1.0).abs() < TINY {
            n = 1.0;
        }
        let r = s.pump_r[pi] * c.libm.pow(setting, 2.0 - n);
        if ptype == PumpType::ConstHp {
            let g = -r / q / q;
            if g > CBIG {
                w.p[k] = 1.0 / CBIG;
                w.y[k] = s.link_flow[k];
                return;
            } else if g < CSMALL {
                w.p[k] = 1.0 / CSMALL;
                w.y[k] = s.link_flow[k];
                return;
            }
            hgrad = g;
            hloss = r / s.link_flow[k];
        } else if n != 1.0 {
            let g = n * r * c.libm.pow(q, n - 1.0);
            if g < h.rqtol {
                hgrad = h.rqtol;
                hloss = h0 + hgrad * s.link_flow[k];
            } else {
                hgrad = g;
                hloss = h0 + hgrad * s.link_flow[k] / n;
            }
        } else {
            hgrad = r;
            hloss = h0 + hgrad * s.link_flow[k];
        }
    }
    w.p[k] = 1.0 / hgrad;
    w.y[k] = hloss / hgrad;
}

/// `curvecoeff()`: intercept and slope (internal units) of the curve
/// segment containing flow `q` (internal units).
fn curvecoeff(c: &Ctx<'_>, ci: usize, q: f64) -> (f64, f64) {
    let ucf = &c.m.units.ucf;
    let q = q * ucf[FLOW];
    let cv = &c.m.curves[ci];
    let (x, y) = (&cv.x, &cv.y);
    let npts = x.len();
    let mut k2 = 0;
    while k2 < npts && x[k2] < q {
        k2 += 1;
    }
    if k2 == 0 {
        k2 += 1;
    } else if k2 == npts {
        k2 -= 1;
    }
    let k1 = k2 - 1;
    let r = (y[k2] - y[k1]) / (x[k2] - x[k1]);
    let h0 = y[k1] - r * x[k1];
    (h0 / ucf[HEAD], r * ucf[FLOW] / ucf[HEAD])
}

fn gpvcoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize) {
    if s.link_status[k] <= Status::Closed {
        valvecoeff(c, s, w, k, c.m.links.km[k]);
    } else {
        let v = c.p.valve_of_link[k] as usize;
        let ci = c.m.valves.curve[v].unwrap() as usize;
        let q = s.link_flow[k].abs();
        let q = if q >= TINY { q } else { TINY };
        let (h0, r) = curvecoeff(c, ci, q);
        let r = if r >= TINY { r } else { TINY };
        w.p[k] = 1.0 / r;
        w.y[k] = (h0 / r + q) * sgn(s.link_flow[k]);
    }
}

fn pbvcoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize) {
    let km = c.m.links.km[k];
    let set = s.link_setting[k];
    if s.link_status[k] <= Status::Closed || set == MISSING || set == 0.0 {
        valvecoeff(c, s, w, k, km);
    } else if km * (s.link_flow[k] * s.link_flow[k]) > set {
        valvecoeff(c, s, w, k, km);
    } else {
        w.p[k] = CBIG;
        w.y[k] = set * CBIG;
    }
}

fn tcvcoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize) {
    let mut km = c.m.links.km[k];
    if s.link_setting[k] != MISSING {
        let d = c.m.links.diam[k];
        km = 0.02517 * s.link_setting[k] / ((d * d) * (d * d));
    }
    valvecoeff(c, s, w, k, km);
}

fn pcvcoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize) {
    let mut km = c.m.links.km[k];
    if s.link_setting[k] != MISSING {
        km = s.link_r[k];
    }
    valvecoeff(c, s, w, k, km);
}

fn prvcoeff(c: &Ctx<'_>, s: &mut State, w: &mut Workspace, k: usize, n1: usize, n2: usize) {
    let sp = &c.p.sparse;
    let i = sp.row[n1 + 1] as usize;
    let j = sp.row[n2 + 1] as usize;
    let hset = c.m.nodes.el[n2] + s.link_setting[k];
    if s.link_status[k] == Status::Active {
        w.p[k] = 0.0;
        w.y[k] = s.link_flow[k] + w.xflow[n2];
        w.f[j] += hset * CBIG;
        w.aii[j] += CBIG;
        if w.xflow[n2] < 0.0 {
            w.f[i] += w.xflow[n2];
        }
        return;
    }
    valvecoeff(c, s, w, k, c.m.links.km[k]);
    w.aij[sp.ndx[k + 1] as usize] -= w.p[k];
    w.aii[i] += w.p[k];
    w.aii[j] += w.p[k];
    w.f[i] += w.y[k] - s.link_flow[k];
    w.f[j] -= w.y[k] - s.link_flow[k];
}

fn psvcoeff(c: &Ctx<'_>, s: &mut State, w: &mut Workspace, k: usize, n1: usize, n2: usize) {
    let sp = &c.p.sparse;
    let i = sp.row[n1 + 1] as usize;
    let j = sp.row[n2 + 1] as usize;
    let hset = c.m.nodes.el[n1] + s.link_setting[k];
    if s.link_status[k] == Status::Active {
        w.p[k] = 0.0;
        w.y[k] = s.link_flow[k] - w.xflow[n1];
        w.f[i] += hset * CBIG;
        w.aii[i] += CBIG;
        if w.xflow[n1] > 0.0 {
            w.f[j] += w.xflow[n1];
        }
        w.aij[sp.ndx[k + 1] as usize] -= 1.0 / CBIG;
        w.aii[j] += 1.0 / CBIG;
        return;
    }
    valvecoeff(c, s, w, k, c.m.links.km[k]);
    w.aij[sp.ndx[k + 1] as usize] -= w.p[k];
    w.aii[i] += w.p[k];
    w.aii[j] += w.p[k];
    w.f[i] += w.y[k] - s.link_flow[k];
    w.f[j] -= w.y[k] - s.link_flow[k];
}

fn fcvcoeff(c: &Ctx<'_>, s: &mut State, w: &mut Workspace, k: usize, n1: usize, n2: usize) {
    let sp = &c.p.sparse;
    let q = s.link_setting[k];
    let i = sp.row[n1 + 1] as usize;
    let j = sp.row[n2 + 1] as usize;
    if s.link_status[k] == Status::Active {
        w.xflow[n1] -= q;
        w.xflow[n2] += q;
        w.y[k] = s.link_flow[k] - q;
        w.f[i] -= q;
        w.f[j] += q;
        w.p[k] = 1.0 / CBIG;
        w.aij[sp.ndx[k + 1] as usize] -= w.p[k];
        w.aii[i] += w.p[k];
        w.aii[j] += w.p[k];
    } else {
        valvecoeff(c, s, w, k, c.m.links.km[k]);
        w.aij[sp.ndx[k + 1] as usize] -= w.p[k];
        w.aii[i] += w.p[k];
        w.aii[j] += w.p[k];
        w.f[i] += w.y[k] - s.link_flow[k];
        w.f[j] -= w.y[k] - s.link_flow[k];
    }
}

/// `valvecoeff()` with the minor-loss coefficient passed in (EPANET patches
/// `link->Km` temporarily for TCVs and PCVs).
fn valvecoeff(c: &Ctx<'_>, s: &State, w: &mut Workspace, k: usize, km: f64) {
    let flow = s.link_flow[k];
    if s.link_status[k] <= Status::Closed {
        w.p[k] = 1.0 / CBIG;
        w.y[k] = flow;
        return;
    }
    if km > 0.0 {
        let q = flow.abs();
        let mut hgrad = 2.0 * km * q;
        let hloss;
        if hgrad < c.m.hyd.rqtol {
            hgrad = c.m.hyd.rqtol / 2.0;
            hloss = flow * hgrad;
        } else {
            hloss = flow * hgrad / 2.0;
        }
        w.p[k] = 1.0 / hgrad;
        w.y[k] = hloss / hgrad;
    } else {
        w.p[k] = 1.0 / CSMALL;
        w.y[k] = flow;
    }
}

// ------------------------------------------------------------- leakage

/// `eval_leak_headloss()`.
fn eval_leak_headloss(c: &Ctx<'_>, q: f64, cc: f64, n: f64) -> (f64, f64) {
    let n = 1.0 / n;
    let mut hgrad = n * cc * c.libm.pow(q.abs(), n - 1.0);
    let mut hloss = hgrad * q / n;
    addlowerbarrier(q, &mut hloss, &mut hgrad);
    (hloss, hgrad)
}

/// `leakage_headloss()`: `None` if the junction does not leak.
pub(crate) fn leakage_headloss(c: &Ctx<'_>, s: &State, i: usize) -> Option<(f64, f64, f64, f64)> {
    let (cfa, cva) = c.p.leakage.as_ref()?;
    let (qfa, qva) = s.leak_q.as_ref()?;
    if cfa[i] == 0.0 && cva[i] == 0.0 {
        return None;
    }
    let (hfa, gfa) = if cfa[i] == 0.0 { (0.0, 0.0) } else { eval_leak_headloss(c, qfa[i], cfa[i], 0.5) };
    let (hva, gva) = if cva[i] == 0.0 { (0.0, 0.0) } else { eval_leak_headloss(c, qva[i], cva[i], 1.5) };
    Some((hfa, gfa, hva, gva))
}

fn leakagecoeffs(c: &Ctx<'_>, s: &State, w: &mut Workspace) {
    for i in 0..c.nj {
        let Some((hfa, gfa, hva, gva)) = leakage_headloss(c, s, i) else { continue };
        let el = c.m.nodes.el[i];
        let row = c.p.sparse.row[i + 1] as usize;
        if gfa > 0.0 {
            w.aii[row] += 1.0 / gfa;
            w.f[row] += (hfa + el) / gfa;
        }
        if gva > 0.0 {
            w.aii[row] += 1.0 / gva;
            w.f[row] += (hva + el) / gva;
        }
        let (qfa, qva) = s.leak_q.as_ref().unwrap();
        w.xflow[i] -= qfa[i] + qva[i];
    }
}
