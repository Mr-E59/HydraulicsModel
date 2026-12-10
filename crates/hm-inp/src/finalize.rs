//! After reading: `adjustdata`, `inittanks`, `initunits`, `convertunits`
//! (input1.c), keeping EPANET's floating-point operation order, then the
//! conversion to the 0-based struct-of-arrays [`Model`].

use crate::parser::{Parser, RTank};
use hm_core::model::field::*;
use hm_core::model::*;
use hm_math::Libm;

const PI: f64 = std::f64::consts::PI;
const TINY: f64 = 1.0e-6;
const SECPERDAY: f64 = 86400.0;
const VISCOS: f64 = 1.1e-5;
const DIFFUS: f64 = 1.3e-8;
const AGETOL: f64 = 0.01;
const CHEMTOL: f64 = 0.01;
const GPM_PER_CFS: f64 = 448.831;
const AFD_PER_CFS: f64 = 1.9837;
const MGD_PER_CFS: f64 = 0.64632;
const IMGD_PER_CFS: f64 = 0.5382;
const LPS_PER_CFS: f64 = 28.317;
const LPM_PER_CFS: f64 = 1699.0;
const CMS_PER_CFS: f64 = 0.028317;
const CMH_PER_CFS: f64 = 101.94;
const CMD_PER_CFS: f64 = 2446.6;
const MLD_PER_CFS: f64 = 2.4466;
const M_PER_FT: f64 = 0.3048;
const PSI_PER_FT: f64 = 0.4333;
const KPA_PER_PSI: f64 = 6.895;
const BAR_PER_PSI: f64 = 0.068948;
const KW_PER_HP: f64 = 0.7457;

/// `interp()` (project.c): linear interpolation without extrapolation.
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

/// `validtankcurve()` (validate.c).
fn validtankcurve(x: &[f64], y: &[f64]) -> bool {
    if x.len() < 2 {
        return false;
    }
    (1..x.len()).all(|i| !(x[i] <= x[i - 1] || y[i] <= y[i - 1]))
}

fn findpattern(p: &Parser, id: &[u8]) -> i64 {
    p.patterns.iter().position(|(pid, _)| pid == id).map(|i| i as i64).unwrap_or(-1)
}

/// `adjustdata()`.
fn adjustdata(p: &mut Parser, libm: &dyn Libm) {
    let t = &mut p.times;
    if t.pstep <= 0 {
        t.pstep = 3600;
    }
    if t.rstep == 0 {
        t.rstep = t.pstep;
    }
    if t.hstep <= 0 {
        t.hstep = 3600;
    }
    if t.hstep > t.pstep {
        t.hstep = t.pstep;
    }
    if t.hstep > t.rstep {
        t.hstep = t.rstep;
    }
    if t.rstart > t.dur {
        t.rstart = 0;
    }
    if t.qstep == 0 {
        t.qstep = 1.max(t.hstep / 10);
    }
    if t.rulestep == 0 {
        t.rulestep = 1.max(t.hstep / 10);
    }
    t.rulestep = t.rulestep.min(t.hstep);
    t.qstep = t.qstep.min(t.hstep);

    let q = &mut p.qual;
    if q.ctol == MISSING {
        q.ctol = if q.qualflag == QualityType::Age { AGETOL } else { CHEMTOL };
    }
    p.unitsflag = match p.flowflag {
        FlowUnits::Lps | FlowUnits::Lpm | FlowUnits::Mld | FlowUnits::Cmh | FlowUnits::Cmd | FlowUnits::Cms => {
            UnitSystem::Si
        }
        _ => UnitSystem::Us,
    };
    if p.pressflag == PressureUnits::Default {
        p.pressflag = if p.unitsflag == UnitSystem::Si { PressureUnits::Meters } else { PressureUnits::Psi };
    }
    let mut ucf = 1.0;
    if p.unitsflag == UnitSystem::Si {
        ucf = M_PER_FT * M_PER_FT;
    }
    let h = &mut p.hyd;
    if h.viscos == MISSING {
        h.viscos = VISCOS;
    } else if h.viscos > 1.0e-3 {
        h.viscos *= VISCOS;
    } else {
        h.viscos /= ucf;
    }
    if q.diffus == MISSING {
        q.diffus = DIFFUS;
    } else if q.diffus > 1.0e-4 {
        q.diffus *= DIFFUS;
    } else {
        q.diffus /= ucf;
    }
    h.hexp = if h.formflag == HeadLoss::HazenWilliams { 1.852 } else { 2.0 };

    for l in p.links.iter_mut().skip(1) {
        if l.kind > LinkType::Pipe {
            continue;
        }
        if l.kb == MISSING {
            l.kb = q.kbulk;
        }
        if l.kw == MISSING {
            if q.rfactor == 0.0 {
                l.kw = q.kwall;
            } else if l.kc > 0.0 && l.diam > 0.0 {
                match h.formflag {
                    HeadLoss::HazenWilliams => l.kw = q.rfactor / l.kc,
                    HeadLoss::DarcyWeisbach => l.kw = q.rfactor / libm.log(l.kc / l.diam).abs(),
                    HeadLoss::ChezyManning => l.kw = q.rfactor * l.kc,
                }
            } else {
                l.kw = 0.0;
            }
        }
    }
    for t in p.tanks.iter_mut().skip(1) {
        if t.kb == MISSING {
            t.kb = q.kbulk;
        }
    }
    let i = findpattern(p, &p.def_pat_id.clone());
    if i > 0 {
        p.hyd.def_pat = i as u32;
    }
}

/// `inittanks()`.
fn inittanks(p: &mut Parser) {
    for j in 1..p.tanks.len() {
        let tank: &mut RTank = &mut p.tanks[j];
        if tank.a == 0.0 {
            continue;
        }
        let i = tank.vcurve;
        if i > 0 {
            let c = &p.curves[i];
            if !validtankcurve(&c.x, &c.y) {
                continue;
            }
            let n = c.x.len() - 1;
            tank.vmin = interp(&c.x, &c.y, tank.hmin);
            tank.vmax = interp(&c.x, &c.y, tank.hmax);
            tank.v0 = interp(&c.x, &c.y, tank.h0);
            let a = (c.y[n] - c.y[0]) / (c.x[n] - c.x[0]);
            tank.a = (4.0 * a / PI).sqrt();
        }
    }
}

/// `initunits()`: the conversion factors.
fn initunits(p: &Parser) -> [f64; MAXVAR] {
    let (dcf, qcf, hcf, wcf);
    if p.unitsflag == UnitSystem::Si {
        dcf = 1000.0 * M_PER_FT;
        qcf = match p.flowflag {
            FlowUnits::Lpm => LPM_PER_CFS,
            FlowUnits::Mld => MLD_PER_CFS,
            FlowUnits::Cmh => CMH_PER_CFS,
            FlowUnits::Cmd => CMD_PER_CFS,
            FlowUnits::Cms => CMS_PER_CFS,
            _ => LPS_PER_CFS,
        };
        hcf = M_PER_FT;
        wcf = KW_PER_HP;
    } else {
        dcf = 12.0;
        qcf = match p.flowflag {
            FlowUnits::Gpm => GPM_PER_CFS,
            FlowUnits::Mgd => MGD_PER_CFS,
            FlowUnits::Imgd => IMGD_PER_CFS,
            FlowUnits::Afd => AFD_PER_CFS,
            _ => 1.0,
        };
        hcf = 1.0;
        wcf = 1.0;
    }
    let sg = p.hyd.spgrav;
    let pcf = match p.pressflag {
        PressureUnits::Meters => M_PER_FT,
        PressureUnits::Kpa => KPA_PER_PSI * PSI_PER_FT * sg,
        PressureUnits::Bar => BAR_PER_PSI * PSI_PER_FT * sg,
        PressureUnits::Feet => 1.0,
        _ => PSI_PER_FT * sg,
    };
    let ccf = if p.qual.qualflag == QualityType::Chem { 1.0 / 28.317 } else { 1.0 };
    let mut u = [0.0; MAXVAR];
    u[DEMAND] = qcf;
    u[ELEV] = hcf;
    u[HEAD] = hcf;
    u[PRESSURE] = pcf;
    u[QUALITY] = ccf;
    u[LENGTH] = hcf;
    u[DIAM] = dcf;
    u[FLOW] = qcf;
    u[VELOCITY] = hcf;
    u[HEADLOSS] = hcf;
    u[LINKQUAL] = ccf;
    u[REACTRATE] = ccf;
    u[FRICTION] = 1.0;
    u[POWER] = wcf;
    u[VOLUME] = hcf * hcf * hcf;
    u[TIME] = if p.times.hstep < 1800 { 1.0 / 60.0 } else { 1.0 / 3600.0 };
    u
}

/// `convertunits()`.
fn convertunits(p: &mut Parser, ucf: &[f64; MAXVAR], libm: &dyn Libm) {
    let njuncs = p.njuncs;
    let max_juncs = p.max_juncs;
    // nodes 1..Nnodes by position: junctions 1..Njuncs, tanks MaxJuncs+1..
    let positions: Vec<usize> = (1..=njuncs).chain((1..=p.ntanks).map(|t| max_juncs + t)).collect();
    for &i in &positions {
        let nd = &mut p.nodes[i];
        nd.el /= ucf[ELEV];
        nd.c0 /= ucf[QUALITY];
    }
    for i in 1..=njuncs {
        for d in &mut p.nodes[i].demands {
            d.0 /= ucf[DEMAND];
        }
    }
    p.hyd.pmin /= ucf[PRESSURE];
    p.hyd.preq /= ucf[PRESSURE];
    let ecf = if p.unitsflag == UnitSystem::Us { PSI_PER_FT * p.hyd.spgrav } else { M_PER_FT };
    for i in 1..=njuncs {
        let nd = &mut p.nodes[i];
        if nd.ke > 0.0 {
            nd.ke = libm.pow(ucf[FLOW] / nd.ke, p.hyd.qexp) / ecf;
        }
    }
    for j in 1..p.tanks.len() {
        let i = p.tanks[j].node;
        let el = p.nodes[i].el;
        let t = &mut p.tanks[j];
        t.h0 = el + t.h0 / ucf[ELEV];
        t.hmin = el + t.hmin / ucf[ELEV];
        t.hmax = el + t.hmax / ucf[ELEV];
        let a = t.a / ucf[ELEV];
        t.a = PI * (a * a) / 4.0;
        t.v0 /= ucf[VOLUME];
        t.vmin /= ucf[VOLUME];
        t.vmax /= ucf[VOLUME];
        t.kb /= SECPERDAY;
    }
    p.hyd.flow_change_limit /= ucf[FLOW];
    p.hyd.head_error_limit /= ucf[HEAD];
    p.qual.climit /= ucf[QUALITY];
    p.qual.ctol /= ucf[QUALITY];
    p.qual.kbulk /= SECPERDAY;
    p.qual.kwall /= SECPERDAY;
    let form = p.hyd.formflag;
    for l in p.links.iter_mut().skip(1) {
        if l.kind <= LinkType::Pipe {
            if form == HeadLoss::DarcyWeisbach {
                l.kc /= 1000.0 * ucf[ELEV];
            }
            l.diam /= ucf[DIAM];
            l.len /= ucf[LENGTH];
            l.km = 0.02517 * l.km / (l.diam * l.diam) / (l.diam * l.diam);
            l.kb /= SECPERDAY;
            l.kw /= SECPERDAY;
            l.leak_area *= ucf[LENGTH];
            l.leak_expan *= ucf[LENGTH];
        } else if l.kind == LinkType::Pump {
            l.km /= ucf[POWER];
        } else {
            l.diam /= ucf[DIAM];
            l.km = 0.02517 * l.km / (l.diam * l.diam) / (l.diam * l.diam);
            if l.kc != MISSING {
                match l.kind {
                    LinkType::Fcv => l.kc /= ucf[FLOW],
                    LinkType::Prv | LinkType::Psv | LinkType::Pbv => l.kc /= ucf[PRESSURE],
                    _ => {}
                }
            }
        }
        l.init_setting = l.kc;
    }
    for c in p.controls.iter_mut().skip(1) {
        let k = c.link;
        if k == 0 {
            continue;
        }
        let j = c.node;
        if j > 0 {
            let el = p.nodes[j].el;
            // j > Njuncs: a tank level, else a junction pressure
            if j > njuncs {
                c.grade = el + c.grade / ucf[ELEV];
            } else {
                c.grade = el + c.grade / ucf[PRESSURE];
            }
        }
        if c.setting != MISSING {
            match p.links[k].kind {
                LinkType::Prv | LinkType::Psv | LinkType::Pbv => c.setting /= ucf[PRESSURE],
                LinkType::Fcv => c.setting /= ucf[FLOW],
                _ => {}
            }
        }
    }
}

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Run `getdata`'s post-processing and build the [`Model`].
pub(crate) fn finalize(mut p: Parser, libm: &dyn Libm) -> Result<Model, (i32, NetworkSizes)> {
    // reindextanks: only needed when some junction lines did not create a
    // junction, which always comes with an input error (already reported).
    if p.max_juncs != p.njuncs {
        return Err((200, p.sizes()));
    }
    adjustdata(&mut p, libm);
    inittanks(&mut p);
    let ucf = initunits(&p);
    convertunits(&mut p, &ucf, libm);

    // Node position (1-based, as read) -> 0-based model index. With
    // max_juncs == njuncs, positions are already contiguous.
    let nn = p.njuncs + p.ntanks;
    let node0 = |pos: usize| (pos - 1) as u32;
    let mut m = Model::empty();
    let nodes = &mut m.nodes;
    let meta = &mut m.meta;
    nodes.demand_start.push(0);
    for pos in 1..=nn {
        let nd = &p.nodes[pos];
        nodes.kind.push(NodeType::from_code(nd.kind as i32).unwrap());
        nodes.el.push(nd.el);
        nodes.c0.push(nd.c0);
        nodes.ke.push(nd.ke);
        for (b, pat, name) in &nd.demands {
            nodes.demand_base.push(*b);
            nodes.demand_pat.push(*pat);
            meta.demand_names.push(s(name));
        }
        nodes.demand_start.push(nodes.demand_base.len() as u32);
        nodes.source.push(nd.source);
        meta.node_ids.push(s(&nd.id));
        meta.node_x.push(nd.x);
        meta.node_y.push(nd.y);
        meta.node_tags.push(s(&nd.tag));
    }
    for l in p.links.iter().skip(1) {
        let k = &mut m.links;
        k.kind.push(l.kind);
        k.n1.push(node0(l.n1));
        k.n2.push(node0(l.n2));
        k.diam.push(l.diam);
        k.len.push(l.len);
        k.kc.push(l.kc);
        k.km.push(l.km);
        k.kb.push(l.kb);
        k.kw.push(l.kw);
        k.leak_area.push(l.leak_area);
        k.leak_expan.push(l.leak_expan);
        k.init_status.push(l.init_status);
        k.init_setting.push(l.init_setting);
        meta.link_ids.push(s(&l.id));
        meta.link_tags.push(s(&l.tag));
    }
    let curve0 = |c: usize| if c == 0 { None } else { Some((c - 1) as u32) };
    for t in p.tanks.iter().skip(1) {
        let k = &mut m.tanks;
        k.node.push(node0(t.node));
        k.a.push(t.a);
        k.hmin.push(t.hmin);
        k.hmax.push(t.hmax);
        k.h0.push(t.h0);
        k.vmin.push(t.vmin);
        k.vmax.push(t.vmax);
        k.v0.push(t.v0);
        k.kb.push(t.kb);
        k.pat.push(t.pat);
        k.vcurve.push(curve0(t.vcurve));
        k.mix_model.push(MixModel::from_code(t.mix_model as i32).unwrap());
        k.v1frac.push(t.v1frac);
        k.can_overflow.push(t.can_overflow);
    }
    for pu in p.pumps.iter().skip(1) {
        let k = &mut m.pumps;
        k.link.push((pu.link - 1) as u32);
        k.ptype.push(pu.ptype);
        k.hcurve.push(curve0(pu.hcurve));
        k.ecurve.push(curve0(pu.ecurve));
        k.upat.push(pu.upat);
        k.epat.push(pu.epat);
        k.ecost.push(pu.ecost);
    }
    for &(l, c) in p.valves.iter().skip(1) {
        m.valves.link.push((l - 1) as u32);
        m.valves.curve.push(curve0(c));
    }
    m.patterns = p.patterns.iter().map(|(_, f)| Pattern { f: f.clone() }).collect();
    m.meta.pattern_ids = p.patterns.iter().map(|(id, _)| s(id)).collect();
    m.curves = p.curves.iter().skip(1).map(|c| Curve { kind: c.kind, x: c.x.clone(), y: c.y.clone() }).collect();
    m.meta.curve_ids = p.curves.iter().skip(1).map(|c| s(&c.id)).collect();
    for c in p.controls.iter().skip(1) {
        let k = &mut m.controls;
        k.link.push((c.link - 1) as u32);
        k.node.push(if c.node == 0 { None } else { Some(node0(c.node)) });
        k.time.push(c.time);
        k.grade.push(c.grade);
        k.setting.push(c.setting);
        k.status.push(c.status);
        k.kind.push(c.kind);
        k.enabled.push(c.enabled);
    }
    m.rules = std::mem::take(&mut p.rules);
    m.times = p.times;
    m.hyd = p.hyd;
    m.qual = p.qual.clone();
    m.qual.trace_node = p.qual.trace_node.map(|t| t - 1);
    m.units = Units { system: p.unitsflag, flow: p.flowflag, pressure: p.pressflag, ucf };
    m.meta.title = std::mem::take(&mut p.title);
    m.report_status = p.report_status;
    let mut report = std::mem::take(&mut p.report);
    if report.nodeflag == 2 {
        report.node_rpt = vec![false; m.nodes.len()];
        for &j in &p.report_nodes {
            report.node_rpt[j - 1] = true;
        }
    }
    if report.linkflag == 2 {
        report.link_rpt = vec![false; m.links.len()];
        for &j in &p.report_links {
            report.link_rpt[j - 1] = true;
        }
    }
    // initunits: the quality field's units come from the file's quality
    // option; adjustdata: no quality field without a quality analysis
    report.quality_units = match m.qual.qualflag {
        QualityType::Chem => m.qual.chem_units.chars().take(31).collect(),
        QualityType::Age => "hrs".into(),
        QualityType::Trace => "% from".into(),
        QualityType::None => String::new(),
    };
    if m.qual.qualflag == QualityType::None {
        report.fields[hm_core::model::field::QUALITY].enabled = false;
    }
    m.report = report;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation() {
        let x = [0.0, 10.0, 20.0];
        let y = [0.0, 100.0, 300.0];
        assert_eq!(interp(&x, &y, -5.0), 0.0);
        assert_eq!(interp(&x, &y, 5.0), 50.0);
        assert_eq!(interp(&x, &y, 15.0), 200.0);
        assert_eq!(interp(&x, &y, 25.0), 300.0);
        assert_eq!(interp(&[], &[], 1.0), 0.0);
    }
}
