//! Values derived once from a [`Model`] when hydraulics open (`EN_openH`):
//! validation and pump curve fits, the sparse matrix structure
//! (minimum-degree ordering and symbolic factorisation) and adjacency, plus
//! flattened patterns and curves for streaming lookups. Immutable during a
//! run.

pub(crate) mod coeffs;
mod genmmd;
pub mod sparse;
mod validate;

pub use sparse::{Adjacency, Sparse};
pub use validate::PumpParams;

use crate::model::{CurveType, Model};
use hm_math::Libm;

/// Everything `EN_openH` derives from the model.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    /// Pump curve fits.
    pub pumps: PumpParams,
    /// Curve types after validation (pump head curves become `Pump`).
    pub curve_kind: Vec<CurveType>,
    /// Sparse matrix structure.
    pub sparse: Sparse,
    /// Adjacency lists as `buildadjlists` leaves them, in list order.
    pub adjacency: Adjacency,
    /// Pattern `p`'s factors are `pattern_factor[pattern_start[p]..pattern_start[p + 1]]`
    /// (index 0 is the built-in pattern).
    pub pattern_start: Vec<u32>,
    /// All pattern factors, pattern after pattern.
    pub pattern_factor: Vec<f64>,
    /// Curve `c`'s points are `curve_start[c]..curve_start[c + 1]` in `curve_x`/`curve_y`.
    pub curve_start: Vec<u32>,
    /// All curve x values.
    pub curve_x: Vec<f64>,
    /// All curve y values.
    pub curve_y: Vec<f64>,
    /// Link flow resistance (`resistcoeff`, computed by `EN_initH`).
    pub link_r: Vec<f64>,
    /// Node leakage coefficients per junction (`cfa`, `cva`), if any pipe leaks.
    pub leakage: Option<(Vec<f64>, Vec<f64>)>,
    /// Pump index of each link (`u32::MAX` if not a pump): EPANET's `findpump`.
    pub pump_of_link: Vec<u32>,
    /// Valve index of each link (`u32::MAX` if not a valve): `findvalve`.
    pub valve_of_link: Vec<u32>,
}

impl Prepared {
    /// `EN_openH` up to and including the unconnected-node check. Returns
    /// EPANET's error code on failure: 223 (fewer than 2 nodes), 224 (no
    /// tank or reservoir), 110 (invalid data), 233 (unconnected junction).
    pub fn new(m: &Model, libm: &dyn Libm) -> Result<Prepared, i32> {
        Self::open(m, libm).map_err(|(code, _)| code)
    }

    /// [`Prepared::new`], also returning on failure the lines EPANET's
    /// `EN_openH` writes to its report before the error message: one per
    /// invalid tank, pump, pattern, curve or GPV (validate.c), or one per
    /// unconnected junction, at most 10 (error 234, `unlinked`).
    pub fn open(m: &Model, libm: &dyn Libm) -> Result<Prepared, (i32, Vec<String>)> {
        let mut msgs = vec![];
        let (pumps, curve_kind) = validate::validate(m, libm, &mut msgs).map_err(|c| (c, msgs))?;
        // EPANET node numbers are 1-based
        let n1: Vec<u32> = m.links.n1.iter().map(|&n| n + 1).collect();
        let n2: Vec<u32> = m.links.n2.iter().map(|&n| n + 1).collect();
        let topo = sparse::Topology { nnodes: m.nodes.len(), njuncs: m.njuncs(), n1: &n1, n2: &n2 };
        let (sparse, lists) = sparse::createsparse(&topo);
        let adjacency = lists.to_csr(m.nodes.len());
        // unlinked(): a junction with an empty adjacency list
        let unlinked: Vec<String> = (0..m.njuncs())
            .filter(|&i| adjacency.start[i] == adjacency.start[i + 1])
            .take(10)
            .map(|i| {
                format!("Error 234: {} {}", crate::model::errors::geterrmsg(234), validate::id(&m.meta.node_ids, i))
            })
            .collect();
        if !unlinked.is_empty() {
            return Err((233, unlinked));
        }
        let mut pattern_start = vec![0u32];
        let mut pattern_factor = vec![];
        for p in &m.patterns {
            pattern_factor.extend_from_slice(&p.f);
            pattern_start.push(pattern_factor.len() as u32);
        }
        let mut curve_start = vec![0u32];
        let (mut curve_x, mut curve_y) = (vec![], vec![]);
        for c in &m.curves {
            curve_x.extend_from_slice(&c.x);
            curve_y.extend_from_slice(&c.y);
            curve_start.push(curve_x.len() as u32);
        }
        let link_r = coeffs::resistance(m, libm);
        let mut pump_of_link = vec![u32::MAX; m.links.len()];
        for (i, &l) in m.pumps.link.iter().enumerate() {
            pump_of_link[l as usize] = i as u32;
        }
        let mut valve_of_link = vec![u32::MAX; m.links.len()];
        for (i, &l) in m.valves.link.iter().enumerate() {
            valve_of_link[l as usize] = i as u32;
        }
        let leakage = coeffs::leakage(m, libm);
        Ok(Prepared {
            pump_of_link,
            valve_of_link,
            link_r,
            leakage,
            pumps,
            curve_kind,
            sparse,
            adjacency,
            pattern_start,
            pattern_factor,
            curve_start,
            curve_x,
            curve_y,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;
    use hm_math::SystemLibm;

    /// Junctions 0..nj, then one reservoir; links (a, b) 0-based.
    fn net(nj: usize, links: &[(u32, u32)]) -> Model {
        let mut m = Model::empty();
        let n = nj + 1;
        for i in 0..n {
            m.nodes.kind.push(if i < nj { NodeType::Junction } else { NodeType::Reservoir });
            m.nodes.el.push(0.0);
            m.nodes.c0.push(0.0);
            m.nodes.ke.push(0.0);
            m.nodes.source.push(None);
            m.nodes.demand_start.push(0);
        }
        m.nodes.demand_start.push(0);
        m.tanks.node.push(nj as u32);
        m.tanks.a.push(0.0);
        for f in [
            &mut m.tanks.hmin,
            &mut m.tanks.hmax,
            &mut m.tanks.h0,
            &mut m.tanks.vmin,
            &mut m.tanks.vmax,
            &mut m.tanks.v0,
            &mut m.tanks.kb,
        ] {
            f.push(0.0);
        }
        m.tanks.pat.push(0);
        m.tanks.vcurve.push(None);
        m.tanks.mix_model.push(MixModel::Mix1);
        m.tanks.v1frac.push(1.0);
        m.tanks.can_overflow.push(false);
        for &(a, b) in links {
            m.links.kind.push(LinkType::Pipe);
            m.links.n1.push(a);
            m.links.n2.push(b);
            for f in [
                &mut m.links.km,
                &mut m.links.kb,
                &mut m.links.kw,
                &mut m.links.leak_area,
                &mut m.links.leak_expan,
                &mut m.links.init_setting,
            ] {
                f.push(0.0);
            }
            m.links.diam.push(1.0);
            m.links.len.push(1000.0);
            m.links.kc.push(100.0);
            m.links.init_status.push(Status::Open);
        }
        m
    }

    #[test]
    fn error_codes() {
        let one = Model::empty();
        assert_eq!(Prepared::new(&one, &SystemLibm).unwrap_err(), 223);
        let mut no_tank = net(2, &[(0, 1)]);
        no_tank.tanks = Tanks::default();
        assert_eq!(Prepared::new(&no_tank, &SystemLibm).unwrap_err(), 224);
        let unlinked = net(2, &[(2, 0)]);
        assert_eq!(Prepared::new(&unlinked, &SystemLibm).unwrap_err(), 233);
        let mut pump_without_curve = net(1, &[(1, 0)]);
        pump_without_curve.links.kind[0] = LinkType::Pump;
        pump_without_curve.pumps.link.push(0);
        pump_without_curve.pumps.ptype.push(PumpType::NoCurve);
        pump_without_curve.pumps.hcurve.push(None);
        pump_without_curve.pumps.ecurve.push(None);
        pump_without_curve.pumps.upat.push(0);
        pump_without_curve.pumps.epat.push(0);
        pump_without_curve.pumps.ecost.push(0.0);
        assert_eq!(Prepared::new(&pump_without_curve, &SystemLibm).unwrap_err(), 110);
    }

    #[test]
    fn parallel_links_share_a_coefficient_and_patterns_are_flattened() {
        // reservoir 2 -> junction 0 twice (parallel), junction 0 -> junction 1
        let mut m = net(2, &[(2, 0), (0, 2), (0, 1)]);
        m.hyd.hexp = 1.852;
        m.patterns.push(Pattern { f: vec![0.5, 1.5] });
        let p = Prepared::new(&m, &SystemLibm).unwrap();
        assert_eq!(&p.sparse.ndx[1..], &[1, 1, 3]);
        assert_eq!(p.adjacency.start, [0, 3, 4, 6]);
        assert_eq!(p.pattern_start, [0, 1, 3]);
        assert_eq!(p.pattern_factor, [1.0, 0.5, 1.5]);
    }
}
