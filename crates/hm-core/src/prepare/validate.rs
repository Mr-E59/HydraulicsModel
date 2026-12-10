//! `validateproject()` (validate.c), run by `EN_openH` before the sparse
//! set-up. Besides checking, it fits the pump curves (`updatepumpparams`),
//! which uses `log` and `pow`.

// A literal port: index loops mirror the C loops index for index.
#![allow(clippy::needless_range_loop)]

use crate::model::errors::geterrmsg;
use crate::model::field::{ELEV, FLOW, HEAD};
use crate::model::{CurveType, LinkType, Model, PumpType};
use hm_math::Libm;

const TINY: f64 = 1.0e-6;

/// An object's ID for a report line ("" if the importer gave none).
pub(crate) fn id(ids: &[String], i: usize) -> &str {
    ids.get(i).map_or("", String::as_str)
}
const BIG: f64 = 1.0e10;

/// Pump parameters derived when hydraulics open (EPANET `Spump`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PumpParams {
    /// Pump type after validation.
    pub ptype: Vec<PumpType>,
    /// Initial flow (cfs).
    pub q0: Vec<f64>,
    /// Maximum flow.
    pub qmax: Vec<f64>,
    /// Maximum head.
    pub hmax: Vec<f64>,
    /// Shutoff head (negative, as in EPANET).
    pub h0: Vec<f64>,
    /// Flow coefficient.
    pub r: Vec<f64>,
    /// Flow exponent.
    pub n: Vec<f64>,
}

fn validtankcurve(x: &[f64], y: &[f64]) -> bool {
    x.len() >= 2 && (1..x.len()).all(|i| !(x[i] <= x[i - 1] || y[i] <= y[i - 1]))
}

/// `powerfuncpump()`: fit h = a + b q^c through three points.
#[allow(clippy::too_many_arguments)]
fn powerfuncpump(libm: &dyn Libm, h0: f64, h1: f64, h2: f64, q1: f64, q2: f64) -> Option<(f64, f64, f64)> {
    if h0 < TINY || h0 - h1 < TINY || h1 - h2 < TINY || q1 < TINY || q2 - q1 < TINY {
        return None;
    }
    let a = h0;
    let h4 = h0 - h1;
    let h5 = h0 - h2;
    let c = libm.log(h5 / h4) / libm.log(q2 / q1);
    if c <= 0.0 || c > 20.0 {
        return None;
    }
    let b = -h4 / libm.pow(q1, c);
    if b >= 0.0 {
        return None;
    }
    Some((a, b, c))
}

/// `validateproject()`: Ok with the pump parameters and the curve types
/// after validation, or EPANET's error code (223, 224, 110). The lines
/// EPANET writes to its report for each invalid object go to `msgs`.
pub(crate) fn validate(
    m: &Model,
    libm: &dyn Libm,
    msgs: &mut Vec<String>,
) -> Result<(PumpParams, Vec<CurveType>), i32> {
    if m.nodes.len() < 2 {
        return Err(223);
    }
    if m.tanks.is_empty() {
        return Err(224);
    }
    let ucf = &m.units.ucf;
    let ids = &m.meta;
    let mut ok = true;
    let mut curve_kind: Vec<CurveType> = m.curves.iter().map(|c| c.kind).collect();

    // validatetanks
    for t in 0..m.tanks.len() {
        let tk = &m.tanks;
        if tk.a[t] == 0.0 {
            continue;
        }
        let mut levelerr = tk.h0[t] > tk.hmax[t] || tk.hmin[t] > tk.hmax[t] || tk.h0[t] < tk.hmin[t];
        let elev = m.nodes.el[tk.node[t] as usize];
        if let Some(ci) = tk.vcurve[t] {
            let c = &m.curves[ci as usize];
            if !validtankcurve(&c.x, &c.y) {
                msgs.push(format!("Error 228: {} node {}", geterrmsg(228), id(&ids.node_ids, tk.node[t] as usize)));
                ok = false;
                continue;
            }
            let n = c.x.len() - 1;
            if (tk.hmin[t] - elev) * ucf[ELEV] < c.x[0] - TINY || (tk.hmax[t] - elev) * ucf[ELEV] > c.x[n] + TINY {
                levelerr = true;
            }
        }
        if levelerr {
            msgs.push(format!("Error 225: {} node {}", geterrmsg(225), id(&ids.node_ids, tk.node[t] as usize)));
            ok = false;
        }
    }

    // validatepumps / updatepumpparams
    let np = m.pumps.link.len();
    let mut p = PumpParams {
        ptype: m.pumps.ptype.clone(),
        q0: vec![0.0; np],
        qmax: vec![0.0; np],
        hmax: vec![0.0; np],
        h0: vec![0.0; np],
        r: vec![0.0; np],
        n: vec![0.0; np],
    };
    for i in 0..np {
        let km = m.links.km[m.pumps.link[i] as usize];
        let err = if let Some(ci) = m.pumps.hcurve[i] {
            let c = &m.curves[ci as usize];
            curve_kind[ci as usize] = CurveType::Pump; // pumpcurvepump
            let npts = c.x.len();
            let pts = if npts == 1 {
                p.ptype[i] = PumpType::PowerFunc;
                let (q1, h1) = (c.x[0], c.y[0]);
                Some((1.33334 * h1, h1, 0.0, q1, 2.0 * q1))
            } else if npts == 3 && c.x[0] == 0.0 {
                p.ptype[i] = PumpType::PowerFunc;
                Some((c.y[0], c.y[1], c.y[2], c.x[1], c.x[2]))
            } else {
                None
            };
            match pts {
                Some((h0, h1, h2, q1, q2)) => match powerfuncpump(libm, h0, h1, h2, q1, q2) {
                    None => {
                        p.ptype[i] = PumpType::NoCurve;
                        227
                    }
                    Some((a, b, cc)) => {
                        p.h0[i] = -a / ucf[HEAD];
                        p.r[i] = -b * (libm.pow(ucf[FLOW], cc) / ucf[HEAD]);
                        p.n[i] = cc;
                        p.q0[i] = q1 / ucf[FLOW];
                        p.qmax[i] = libm.pow(-a / b, 1.0 / cc) / ucf[FLOW];
                        p.hmax[i] = h0 / ucf[HEAD];
                        0
                    }
                },
                None => {
                    // customcurvepump
                    p.ptype[i] = PumpType::Custom;
                    if (1..npts).any(|k| c.y[k] >= c.y[k - 1]) {
                        p.ptype[i] = PumpType::NoCurve;
                        227
                    } else {
                        p.qmax[i] = c.x[npts - 1];
                        p.q0[i] = (c.x[0] + p.qmax[i]) / 2.0 / ucf[FLOW];
                        p.qmax[i] /= ucf[FLOW];
                        p.hmax[i] = c.y[0] / ucf[HEAD];
                        0
                    }
                }
            }
        } else if km > 0.0 {
            // constpowerpump
            p.ptype[i] = PumpType::ConstHp;
            p.h0[i] = 0.0;
            p.r[i] = -8.814 * km;
            p.n[i] = -1.0;
            p.hmax[i] = BIG;
            p.qmax[i] = BIG;
            p.q0[i] = 1.0;
            0
        } else {
            p.ptype[i] = PumpType::NoCurve;
            226
        };
        if err != 0 {
            msgs.push(format!("Error {err}: {} {}", geterrmsg(err), id(&ids.link_ids, m.pumps.link[i] as usize)));
            ok = false;
        }
    }

    // validatepatterns (the built-in pattern 0 included)
    for (j, pt) in m.patterns.iter().enumerate() {
        if pt.f.is_empty() {
            msgs.push(format!("Error 232: {} {}", geterrmsg(232), id(&ids.pattern_ids, j)));
            ok = false;
        }
    }
    // validatecurves
    for (j, c) in m.curves.iter().enumerate() {
        if c.x.is_empty() {
            msgs.push(format!("Error 231: {} {}", geterrmsg(231), id(&ids.curve_ids, j)));
            ok = false;
        }
        if (1..c.x.len()).any(|i| c.x[i - 1] >= c.x[i]) {
            msgs.push(format!("Error 230: {} {}", geterrmsg(230), id(&ids.curve_ids, j)));
            ok = false;
        }
    }
    // validatevalves
    for v in 0..m.valves.link.len() {
        let k = m.valves.link[v] as usize;
        if m.links.kind[k] != LinkType::Gpv {
            continue;
        }
        match m.valves.curve[v] {
            None => {
                msgs.push(format!("Error 206: {} for GPV {}", geterrmsg(206), id(&ids.link_ids, k)));
                ok = false;
            }
            Some(c) if m.curves[c as usize].x.len() == 1 => {
                msgs.push(format!(
                    "Error 231: {} {} (a GPV curve needs 2 or more points)",
                    geterrmsg(231),
                    id(&ids.curve_ids, c as usize)
                ));
                ok = false;
            }
            _ => {}
        }
    }
    if !ok {
        return Err(110);
    }
    Ok((p, curve_kind))
}
