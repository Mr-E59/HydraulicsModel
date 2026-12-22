//! Values `EN_initH` computes from the model alone: link flow resistance
//! (`resistcoeff`, hydcoeffs.c) and node leakage coefficients
//! (`openleakage`, leakage.c). Nothing in a run changes them (only API
//! setters would), so they belong to `Prepared`.

use crate::model::{HeadLoss, LinkType, MISSING, Model, NodeType};
use hm_math::Libm;

const PI: f64 = std::f64::consts::PI;
pub(crate) const CSMALL: f64 = 1.0e-6;
pub(crate) const CBIG: f64 = 1.0e8;
const M_PER_FT: f64 = 0.3048;

/// `pcvlosscoeff(k, s)`: a positional control valve's loss coefficient at
/// percent-open setting `s`.
pub(crate) fn pcvlosscoeff(m: &Model, link: usize, s: f64) -> f64 {
    if s == MISSING {
        return 0.0;
    }
    let kmo = m.links.km[link];
    if s >= 100.0 {
        return kmo;
    }
    if s <= 0.0 {
        return CBIG;
    }
    let v = m.valves.link.iter().position(|&l| l as usize == link).expect("PCV without a valve record");
    let mut kvr = match m.valves.curve[v] {
        None => s,
        Some(c) => {
            let c = &m.curves[c as usize];
            let (x, y) = (&c.x, &c.y);
            let npts = x.len();
            if s < x[0] {
                s / x[0] * y[0]
            } else if s > x[npts - 1] {
                let k2 = npts - 1;
                (s - x[k2]) / (100. - x[k2]) * (100. - y[k2]) + y[k2]
            } else {
                let mut k2 = 0;
                while k2 < npts && x[k2] < s {
                    k2 += 1;
                }
                if k2 == 0 {
                    k2 += 1;
                } else if k2 == npts {
                    k2 -= 1;
                }
                let k1 = k2 - 1;
                let kvr = (y[k2] - y[k1]) / (x[k2] - x[k1]);
                y[k1] + kvr * (s - x[k1])
            }
        }
    };
    kvr /= 100.;
    kvr = if kvr <= 1.0 { kvr } else { 1.0 }; // MIN(kvr, 1.0)
    kvr = if kvr >= CSMALL { kvr } else { CSMALL }; // MAX(kvr, CSMALL)
    let km = kmo / (kvr * kvr);
    if km <= CBIG { km } else { CBIG } // MIN(km, CBIG)
}

/// `resistcoeff()` for every link.
pub(crate) fn resistance(m: &Model, libm: &dyn Libm) -> Vec<f64> {
    (0..m.links.len()).map(|k| resistcoeff(m, k, libm)).collect()
}

/// `resistcoeff(k)`: link `k`'s flow resistance.
pub(crate) fn resistcoeff(m: &Model, k: usize, libm: &dyn Libm) -> f64 {
    let l = &m.links;
    let hexp = m.hyd.hexp;
    match l.kind[k] {
        LinkType::CvPipe | LinkType::Pipe => {
            let (e, d, len) = (l.kc[k], l.diam[k], l.len[k]);
            match m.hyd.formflag {
                HeadLoss::HazenWilliams => 4.727 * len / libm.pow(e, hexp) / libm.pow(d, 4.871),
                HeadLoss::DarcyWeisbach => {
                    let a = PI * (d * d) / 4.0;
                    len / 2.0 / 32.2 / d / (a * a)
                }
                HeadLoss::ChezyManning => {
                    let t = 4.0 * e / (1.49 * PI * (d * d));
                    (t * t) * libm.pow(d / 4.0, -1.333) * len
                }
            }
        }
        LinkType::Pump => CBIG,
        LinkType::Pcv => pcvlosscoeff(m, k, l.kc[k]),
        _ => CSMALL,
    }
}

/// Node leakage coefficients (`openleakage`): `(cfa, cva)` per junction,
/// or `None` if no pipe leaks.
pub(crate) fn leakage(m: &Model, libm: &dyn Libm) -> Option<(Vec<f64>, Vec<f64>)> {
    let l = &m.links;
    // check_for_leakage
    let any = (0..l.len()).any(|i| l.kind[i] <= LinkType::Pipe && (l.leak_area[i] > 0.0 || l.leak_expan[i] > 0.0));
    if !any {
        return None;
    }
    let nj = m.njuncs();
    let mut cfa = vec![0.0; nj];
    let mut cva = vec![0.0; nj];
    // convert_pipe_to_node_leakage
    let c_orif = 4.8149766 * 1.0e-6;
    for i in 0..l.len() {
        if l.kind[i] > LinkType::Pipe {
            continue;
        }
        let (n1, n2) = (l.n1[i] as usize, l.n2[i] as usize);
        let j1 = m.nodes.kind[n1] == NodeType::Junction;
        let j2 = m.nodes.kind[n2] == NodeType::Junction;
        if !j1 && !j2 {
            continue;
        }
        if l.leak_area[i] == 0.0 && l.leak_expan[i] == 0.0 {
            continue;
        }
        let mut c_area = c_orif * l.leak_area[i] / (M_PER_FT * M_PER_FT);
        let mut c_expan = c_orif * l.leak_expan[i] / M_PER_FT;
        let mut len = l.len[i] / 100.;
        if j1 && j2 {
            len *= 0.5;
        }
        c_area *= len;
        c_expan *= len;
        if j1 {
            cfa[n1] += c_area;
            cva[n1] += c_expan;
        }
        if j2 {
            cfa[n2] += c_area;
            cva[n2] += c_expan;
        }
    }
    // init_node_leakage (coefficients; the flows are state)
    for i in 0..nj {
        let c_area = cfa[i];
        cfa[i] = if c_area > 0.0 { 1.0 / (c_area * c_area) } else { 0.0 };
        let c_expan = cva[i];
        cva[i] = if c_expan > 0.0 { 1.0 / libm.pow(c_expan, 2. / 3.) } else { 0.0 };
    }
    Some((cfa, cva))
}
