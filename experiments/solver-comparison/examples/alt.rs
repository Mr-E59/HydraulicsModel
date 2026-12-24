// Throwaway experiment (issue #57): frozen-status step sequences solved by several methods.
use hm_core::model::{HeadLoss, LinkType, MISSING, Model, Status};
use hm_core::prepare::{Prepared, Sparse, sparse::{Topology, createsparse}};
use hm_core::solver::{Ctx, NoLog, Workspace, coeffs, linsolve::linsolve};
use hm_core::{Mode, Simulation, State};
use hm_math::SystemLibm;
use hm_run::engine;
use std::collections::{HashMap, VecDeque};
use std::time::Instant;
fn hsh(mut x: u64) -> u64 { x ^= x >> 30; x = x.wrapping_mul(0xbf58476d1ce4e5b9); x ^= x >> 27; x = x.wrapping_mul(0x94d049bb133111eb); x ^ (x >> 31) }

// ---- vector pow, plain * + only (no FMA): lane width cannot change the bits
#[inline(always)]
fn vpow(x: f64, y: f64) -> f64 {
    // x > 0 normal
    let b = x.to_bits();
    let off = b.wrapping_sub(0x3FE6A09E667F3BCD);
    let e = ((off as i64) >> 52) as i64;
    let m = f64::from_bits(b.wrapping_sub((e as u64) << 52));
    // i64->f64 by the magic-number trick (vectorises without AVX-512)
    let ef = f64::from_bits((e.wrapping_add(0x4338000000000000)) as u64) - 6755399441055744.0;
    let s = (m - 1.0) / (m + 1.0);
    let z = s * s;
    let mut p = 2.0 / 21.0;
    p = p * z + 2.0 / 19.0; p = p * z + 2.0 / 17.0; p = p * z + 2.0 / 15.0; p = p * z + 2.0 / 13.0; p = p * z + 2.0 / 11.0;
    p = p * z + 2.0 / 9.0; p = p * z + 2.0 / 7.0; p = p * z + 2.0 / 5.0; p = p * z + 2.0 / 3.0;
    let ln = s * 2.0 + s * z * p;
    let l2 = ln * std::f64::consts::LOG2_E;
    let t0 = y * ef; let t = t0 + y * l2;
    let k = (t + 6755399441055744.0) - 6755399441055744.0;
    let r = ((t0 - k) + y * l2) * std::f64::consts::LN_2;
    let mut q = 1.0 / 6227020800.0;
    q = q * r + 1.0 / 479001600.0; q = q * r + 1.0 / 39916800.0; q = q * r + 1.0 / 3628800.0; q = q * r + 1.0 / 362880.0; q = q * r + 1.0 / 40320.0;
    q = q * r + 1.0 / 5040.0; q = q * r + 1.0 / 720.0; q = q * r + 1.0 / 120.0; q = q * r + 1.0 / 24.0; q = q * r + 1.0 / 6.0; q = q * r + 0.5; q = q * r + 1.0; q = q * r + 1.0;
    let kb = (k + 6755399441055744.0).to_bits();
    q * f64::from_bits(kb.wrapping_add(1023) << 52)
}
struct Packed { k: Vec<u32>, r: Vec<f64>, km: Vec<f64>, q: Vec<f64>, p: Vec<f64>, y: Vec<f64>, rest: Vec<u32>, hexp: f64, rq: f64 }
#[inline(always)]
fn hw_body(a: &mut Packed) {
    let n = a.k.len(); let (h, rq) = (a.hexp, a.rq); let ex = h - 1.0;
    let (r, km, q, p, y) = (&a.r[..n], &a.km[..n], &a.q[..n], &mut a.p[..n], &mut a.y[..n]);
    for i in 0..n {
        let aq = q[i].abs();
        let g0 = h * r[i] * vpow(if aq > 1e-300 { aq } else { 1e-300 }, ex);
        let lo = g0 < rq;
        let g = if lo { rq / h } else { g0 };
        let hl = if lo { (rq / h) * aq } else { g0 * aq / h };
        let hl = hl + km[i] * aq * aq; let g = g + 2.0 * km[i] * aq;
        p[i] = 1.0 / g; y[i] = (if q[i] < 0.0 { -hl } else { hl }) / g;
    }
}
#[target_feature(enable = "avx2")] fn hw_avx2(a: &mut Packed) { hw_body(a) }
#[target_feature(enable = "avx512f,avx512dq")] fn hw_avx512(a: &mut Packed) { hw_body(a) }
fn hw_sse2(a: &mut Packed) { hw_body(a) }

#[target_feature(enable = "avx2")]
fn moc(h: &[f64], q: &[f64], h2: &mut [f64], q2: &mut [f64]) { let (b, r) = (std::hint::black_box(3.7), std::hint::black_box(0.002)); let n = h.len(); let (hl, hr, ql, qr) = (&h[..n - 2], &h[2..n], &q[..n - 2], &q[2..n]); let (ho, qo) = (&mut h2[1..n - 1], &mut q2[1..n - 1]);
    for i in 0..n - 2 { let cp = hl[i] + ql[i] * (b - r * ql[i].abs()); let cm = hr[i] - qr[i] * (b - r * qr[i].abs()); ho[i] = 0.5 * (cp + cm); qo[i] = (cp - cm) * (0.5 / b); } }
struct Prob<'a> { m: &'a Model, c: Ctx<'a>, nj: usize, nn: usize, nl: usize, pseudo: Vec<(usize, f64, f64)>, hacc: f64 }
struct Step { d: Vec<f64>, hf: Vec<f64> }

struct HL { list: Vec<u32>, vec: Option<Packed>, lanes: u8 }
impl HL {
    fn new(p: &Prob, list: Vec<u32>, s: &State, lanes: u8) -> HL {
        if lanes == 0 || p.m.hyd.formflag != HeadLoss::HazenWilliams { return HL { list, vec: None, lanes: 0 }; }
        let mut a = Packed { k: vec![], r: vec![], km: vec![], q: vec![], p: vec![], y: vec![], rest: vec![], hexp: p.m.hyd.hexp, rq: p.m.hyd.rqtol };
        for &k in &list { let ku = k as usize;
            if matches!(p.m.links.kind[ku], LinkType::Pipe | LinkType::CvPipe) && s.link_status[ku] > Status::Closed { a.k.push(k); a.r.push(s.link_r[ku]); a.km.push(p.m.links.km[ku]); } else { a.rest.push(k); } }
        let n = a.k.len(); a.q = vec![0.0; n]; a.p = vec![0.0; n]; a.y = vec![0.0; n];
        HL { list, vec: Some(a), lanes }
    }
    fn eval(&mut self, p: &Prob, s: &mut State, w: &mut Workspace) {
        if let Some(a) = &mut self.vec {
            for (q, &k) in a.q.iter_mut().zip(&a.k) { *q = s.link_flow[k as usize]; }
            match self.lanes { 8 => unsafe { hw_avx512(a) }, 4 => unsafe { hw_avx2(a) }, _ => hw_sse2(a) }
            for i in 0..a.k.len() { let k = a.k[i] as usize; w.p[k] = a.p[i]; w.y[k] = a.y[i]; }
            coeffs::headloss_list(&p.c, s, w, &a.rest);
        } else { coeffs::headloss_list(&p.c, s, w, &self.list); }
        for &(k, dh, q0) in &p.pseudo { let g = 1e-6; w.p[k] = 1.0 / g; w.y[k] = (dh + g * (s.link_flow[k] - q0)) / g; }
    }
}

/// GGA on a set of links with some nodes unknown
struct Gga { links: Vec<u32>, un: Vec<u32>, a: Vec<u32>, b: Vec<u32>, ndx: Vec<u32>, sp: Sparse, n: usize, r1: Vec<u32>, r2: Vec<u32> }
impl Gga {
    fn new(p: &Prob, links: Vec<u32>, unknown: &[bool]) -> Gga {
        let mut id = vec![0u32; p.nn]; let mut un = vec![]; 
        for &k in &links { for n in [p.m.links.n1[k as usize], p.m.links.n2[k as usize]] { if unknown[n as usize] && id[n as usize] == 0 { id[n as usize] = 1; } } }
        for i in 0..p.nn { if id[i] == 1 { un.push(i as u32); id[i] = un.len() as u32; } }
        let n = un.len(); let mut nn = n;
        for &k in &links { for v in [p.m.links.n1[k as usize], p.m.links.n2[k as usize]] { if id[v as usize] == 0 { nn += 1; id[v as usize] = nn as u32; } } }
        let a: Vec<u32> = links.iter().map(|&k| id[p.m.links.n1[k as usize] as usize]).collect();
        let b: Vec<u32> = links.iter().map(|&k| id[p.m.links.n2[k as usize] as usize]).collect();
        let (sp, _) = createsparse(&Topology { nnodes: nn, njuncs: n, n1: &a, n2: &b });
        let r = |x: &u32| if *x as usize <= n { sp.row[*x as usize] } else { 0 };
        let r1 = a.iter().map(r).collect(); let r2 = b.iter().map(r).collect();
        let ndx = sp.ndx[1..].to_vec();
        Gga { links, un, a, b, ndx, sp, n, r1, r2 }
    }
    fn assemble(&self, p: &Prob, s: &State, w: &mut Workspace, d: &[f64]) {
        w.aii[..=self.n].fill(0.0); w.aij[..=self.sp.ncoeffs].fill(0.0); w.f[..=self.n].fill(0.0);
        for i in 0..self.links.len() {
            let k = self.links[i] as usize; let (r1, r2) = (self.r1[i] as usize, self.r2[i] as usize);
            let (pk, e) = (w.p[k], w.y[k] - s.link_flow[k]);
            w.aij[self.ndx[i] as usize] -= pk;
            if r1 > 0 { w.aii[r1] += pk; w.f[r1] += e; } else if r2 > 0 { w.f[r2] += pk * s.node_head[p.m.links.n1[k] as usize]; }
            if r2 > 0 { w.aii[r2] += pk; w.f[r2] -= e; } else if r1 > 0 { w.f[r1] += pk * s.node_head[p.m.links.n2[k] as usize]; }
        }
        for (i, &u) in self.un.iter().enumerate() { w.f[self.sp.row[i + 1] as usize] -= d[u as usize]; }
    }
    fn update(&self, p: &Prob, s: &mut State, w: &Workspace) -> (f64, f64) {
        for (i, &u) in self.un.iter().enumerate() { s.node_head[u as usize] = w.f[self.sp.row[i + 1] as usize]; }
        self.flows(p, s, w)
    }
    fn flows(&self, p: &Prob, s: &mut State, w: &Workspace) -> (f64, f64) {
        let (mut dq, mut q) = (0.0, 0.0);
        for &k in &self.links { let k = k as usize;
            let dh = s.node_head[p.m.links.n1[k] as usize] - s.node_head[p.m.links.n2[k] as usize];
            let x = w.y[k] - w.p[k] * dh; s.link_flow[k] -= x; dq += x.abs(); q += s.link_flow[k].abs(); }
        (dq, q)
    }
}
struct Stat { n: usize, xl: Vec<u32>, ri: Vec<u32>, src: Vec<u32>, tgt: Vec<u32>, l: Vec<f64>, d: Vec<f64> }
impl Stat {
    fn new(sp: &Sparse, n: usize) -> Stat {
        let xl: Vec<u32> = (0..n).map(|j| sp.xlnz[j + 1] - 1).chain([sp.xlnz[n + 1] - 1]).collect(); let nz = xl[n] as usize;
        let ri: Vec<u32> = (1..=nz).map(|i| sp.nzsub[i] - 1).collect(); let src: Vec<u32> = (1..=nz).map(|i| sp.lnz[i]).collect();
        let mut pos = vec![u32::MAX; n]; let mut cols: Vec<Vec<(usize, usize)>> = vec![vec![]; n]; // for target column c: (j, a index)
        for j in 0..n { for a in xl[j] as usize..xl[j + 1] as usize { cols[ri[a] as usize].push((j, a)); } }
        let mut st = vec![0usize; nz + 1]; for j in 0..n { for a in xl[j] as usize..xl[j + 1] as usize { st[a + 1] = xl[j + 1] as usize - a - 1; } } for i in 0..nz { st[i + 1] += st[i]; }
        let mut tgt = vec![0u32; st[nz]];
        for c in 0..n { for q in xl[c]..xl[c + 1] { pos[ri[q as usize] as usize] = q; } for &(j, a) in &cols[c] { let mut t = st[a]; for b in a + 1..xl[j + 1] as usize { tgt[t] = pos[ri[b] as usize]; t += 1; } } }
        Stat { n, xl, ri, src, tgt, l: vec![0.0; nz], d: vec![0.0; n] }
    }
    fn solve(&mut self, w: &mut Workspace) {
        let n = self.n; for (l, &s) in self.l.iter_mut().zip(&self.src) { *l = w.aij[s as usize]; } self.d.copy_from_slice(&w.aii[1..=n]);
        let mut t = 0usize; let b = &mut w.f[1..=n]; let ri = &self.ri;
        for j in 0..n { let (i0, i1) = (self.xl[j] as usize, self.xl[j + 1] as usize); let dj = self.d[j]; let di = 1.0 / dj; let bj = b[j];
            let (cj, rest) = self.l.split_at_mut(i1); let cj = &mut cj[i0..]; let rj = &ri[i0..i1];
            for a in 0..cj.len() { let lv = cj[a]; let lj = lv * di; let ia = rj[a] as usize; self.d[ia] -= lv * lj; b[ia] -= lj * bj;
                let m = cj.len() - a - 1; for (&x, &tg) in cj[a + 1..].iter().zip(&self.tgt[t..t + m]) { rest[tg as usize - i1] -= x * lj; } t += m; cj[a] = lj; }
            b[j] = bj * di; }
        for j in (0..n).rev() { let (i0, i1) = (self.xl[j] as usize, self.xl[j + 1] as usize); let mut x = b[j]; for (&i, &l) in ri[i0..i1].iter().zip(&self.l[i0..i1]) { x -= l * b[i as usize]; } b[j] = x; }
    }
}
#[derive(Default, Clone, Debug)]
struct Tm { hl: f64, asm: f64, fac: f64, upd: f64, other: f64, it: u64, fac_n: u64, cg: u64 }
fn el(t: Instant) -> f64 { t.elapsed().as_secs_f64() }

struct Graph { par: Vec<u32>, pl: Vec<u32>, ord: Vec<u32>, bridge: Vec<bool>, merged: Vec<u32> }
/// BFS tree of the graph with all fixed nodes merged into node nn (root); closed links last
fn graph(p: &Prob, s: &State) -> Graph {
    let root = p.nj; // merged id
    let mg = |n: u32| if (n as usize) < p.nj { n } else { root as u32 };
    let nn = p.nj + 1; let mut adj = vec![vec![]; nn];
    let bad = |k: usize| s.link_status[k] <= Status::Closed;
    for k in 0..p.nl { let (a, b) = (mg(p.m.links.n1[k]), mg(p.m.links.n2[k])); adj[a as usize].push((b, k as u32)); if a != b { adj[b as usize].push((a, k as u32)); } }
    let (mut par, mut pl, mut ord) = (vec![u32::MAX; nn], vec![u32::MAX; nn], vec![root as u32]);
    let mut seen = vec![false; nn]; seen[root] = true; let mut head = 0;
    for pass in 0..2 { if pass == 1 { head = 0; }
        while head < ord.len() { let u = ord[head]; head += 1;
            for &(v, k) in &adj[u as usize] { if !seen[v as usize] && (pass == 1 || !bad(k as usize)) { seen[v as usize] = true; par[v as usize] = u; pl[v as usize] = k; ord.push(v); } } } }
    assert_eq!(ord.len(), nn);
    // proper topological order after pass 2 is preserved (parents pushed first)
    // bridges: count of cotree cycles covering each tree edge (xor hashing)
    let mut x = vec![0u64; nn]; let mut intree = vec![false; p.nl]; for v in 0..nn { if pl[v] != u32::MAX { intree[pl[v] as usize] = true; } }
    let mut bridge = vec![false; p.nl];
    for k in 0..p.nl { if !intree[k] { let (a, b) = (mg(p.m.links.n1[k]), mg(p.m.links.n2[k])); let h = hsh(k as u64 + 7); if a != b { x[a as usize] ^= h; x[b as usize] ^= h; } } }
    for &v in ord.iter().rev() { if v as usize == root { continue; } if x[v as usize] == 0 { bridge[pl[v as usize] as usize] = true; } let t = x[v as usize]; x[par[v as usize] as usize] ^= t; }
    let merged = (0..p.nn as u32).map(mg).collect();
    Graph { par, pl, ord, bridge, merged }
}

/// Flows on tree edges carry the demand change
fn route(p: &Prob, g: &Graph, s: &mut State, dd: &mut [f64], only_bridge: bool) {
    for &v in g.ord.iter().rev() { let v = v as usize; if g.par[v] == u32::MAX { break; }
        let k = g.pl[v] as usize; let x = dd[v];
        if !only_bridge || g.bridge[k] { if g.merged[p.m.links.n2[k] as usize] as usize == v { s.link_flow[k] += x; } else { s.link_flow[k] -= x; } }
        dd[g.par[v] as usize] += x; }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (inp, mode, nsteps) = (&a[1], a[2].as_str(), a[3].parse::<usize>().unwrap());
    let start: usize = a.get(4).map_or(5, |x| x.parse().unwrap());
    let sets: Vec<_> = ["DURATION=86400", "HYDSTEP=1", "RULESTEP=1"].iter().map(|s| engine::parse_setting(s).unwrap()).collect();
    let m = engine::import_model(&std::fs::read(inp).unwrap(), &sets, Mode::D0).unwrap().unwrap();
    let base = m.nodes.demand_base.clone();
    let mut sim = Simulation::open(m, Mode::D0).unwrap();
    let nj = sim.model.njuncs();
    let mut steps = vec![]; let mut s0: Option<State> = None; let mut heads_eng = vec![]; let mut changed = 0;
    for t in 0..start + nsteps {
        if mode == "persec" { for (i, b) in base.iter().enumerate() { let u = (hsh((t as u64).wrapping_mul(1_000_003) ^ (i as u64) << 32) >> 11) as f64 / (1u64 << 53) as f64; sim.model.nodes.demand_base[i] = b * (0.8 + 0.4 * u); } }
        let hf0: Vec<f64> = sim.state().node_head[nj..].to_vec();
        sim.run_h();
        if t + 1 == start { s0 = Some(sim.state().clone()); }
        if t >= start { steps.push(Step { d: sim.state().demand_flow[..nj].to_vec(), hf: hf0 }); heads_eng.push(sim.state().node_head.clone());
            if sim.state().link_status != s0.as_ref().unwrap().link_status { changed += 1; } }
        sim.next_h().unwrap();
    }
    let s0 = s0.unwrap(); let (m, pr): (Model, Prepared) = (sim.model.clone(), sim.prepared.clone());
    let (nn, nl) = (m.nodes.len(), m.links.len());
    let mut st = s0.clone();
    let mut pseudo = vec![]; let mut shift = vec![0.0; nj];
    for &k in &m.valves.link { let k = k as usize; if s0.link_status[k] == Status::Active && s0.link_setting[k] != MISSING { let (a, b) = (m.links.n1[k] as usize, m.links.n2[k] as usize);
        match m.links.kind[k] { LinkType::Fcv => { let q = s0.link_setting[k]; shift[a] += q; shift[b] -= q; st.link_status[k] = Status::Closed; st.link_flow[k] = 0.0; }
            LinkType::Prv | LinkType::Psv => pseudo.push((k, s0.node_head[a] - s0.node_head[b], s0.link_flow[k])), _ => {} } } }
    for &k in &m.valves.link { let k = k as usize; if matches!(m.links.kind[k], LinkType::Fcv | LinkType::Prv | LinkType::Psv) && st.link_status[k] != Status::Active { st.link_setting[k] = MISSING; } }
    for x in steps.iter_mut() { for i in 0..nj { x.d[i] += shift[i]; } }
    let c = Ctx { m: &m, p: &pr, libm: &SystemLibm, nj, log: &NoLog };
    let p = Prob { m: &m, c, nj, nn, nl, pseudo, hacc: m.hyd.hacc };
    let maxc = 3_000_000usize;
    let mut w = Workspace::lab(nn.max(nl), nl, maxc);
    let all: Vec<u32> = (0..nl as u32).collect();
    let mut unk = vec![true; nn]; for u in unk.iter_mut().skip(nj) { *u = false; }
    let full = Gga::new(&p, all.clone(), &unk);
    let g = graph(&p, &st);
    if let Ok(f) = std::env::var("DUMP") { let mut s = st.clone(); s.node_head[nj..].copy_from_slice(&steps[0].hf); let mut hl = HL::new(&p, all.clone(), &s, 0); let mut b = vec![];
        for x in [&steps[0], &steps[steps.len() - 1]] { s.node_head[nj..].copy_from_slice(&x.hf); hl.eval(&p, &mut s, &mut w); full.assemble(&p, &s, &mut w, &x.d);
        let mut t: Vec<(u64, u64, f64)> = (1..=full.n).map(|i| (i as u64 - 1, i as u64 - 1, w.aii[full.sp.row[i] as usize])).collect(); let mut seen = std::collections::HashSet::new();
        for i in 0..nl { let (a, c) = (full.a[i] as usize, full.b[i] as usize); if a <= full.n && c <= full.n && a != c && seen.insert(full.ndx[i]) { t.push((a.max(c) as u64 - 1, a.min(c) as u64 - 1, w.aij[full.ndx[i] as usize])); } }
        b.extend((full.n as u64).to_le_bytes()); b.extend((t.len() as u64).to_le_bytes()); for (i, j, v) in t { b.extend(i.to_le_bytes()); b.extend(j.to_le_bytes()); b.extend(v.to_le_bytes()); } let mut o = vec![0u8; 0]; for i in 1..=full.n { o.extend(w.f[full.sp.row[i] as usize].to_le_bytes()); } b.extend(o); linsolve(&full.sp, &mut w, full.n); full.update(&p, &mut s, &w); }
        std::fs::write(f, b).unwrap(); return; }
    // core
    let core: Vec<u32> = all.iter().copied().filter(|&k| !g.bridge[k as usize]).collect();
    let bridges: Vec<u32> = all.iter().copied().filter(|&k| g.bridge[k as usize]).collect();
    // component entry nodes: v whose parent link is a bridge
    let mut unkc = unk.clone(); for v in 0..nj { if g.bridge[g.pl[v] as usize] { unkc[v] = false; } }
    let red = Gga::new(&p, core.clone(), &unkc);
    let mut deg = vec![0; nn]; for &k in &core { deg[m.links.n1[k as usize] as usize] += 1; deg[m.links.n2[k as usize] as usize] += 1; }
    let ser = red.un.iter().filter(|&&u| deg[u as usize] == 2).count();
    let mut deg1 = vec![0; nn]; for k in 0..nl { deg1[m.links.n1[k] as usize] += 1; deg1[m.links.n2[k] as usize] += 1; }
    let flops = |sp: &Sparse, n: usize| -> f64 { (1..=n).map(|j| { let c = (sp.xlnz[j + 1] - sp.xlnz[j]) as f64; c * c + 3.0 * c }).sum() };
    let lnz = |sp: &Sparse, n: usize| sp.xlnz[n + 1] - sp.xlnz[1];
    println!("## {inp} {mode} steps {nsteps} hacc {} status-changed {changed}", p.hacc);
    println!("nodes {nn} (nj {nj}) links {nl}; cycles(merged) {}; bridges {} core links {} core unknowns {} of which degree-2 {}", nl - nj, bridges.len(), core.len(), red.n, ser);
    println!("full GGA: n {} nnz(L) {} flops {:.3e} | core GGA: n {} nnz(L) {} flops {:.3e}", full.n, lnz(&full.sp, full.n), flops(&full.sp, full.n), red.n, lnz(&red.sp, red.n), flops(&red.sp, red.n));
    // ---- cycle bases
    let intree: Vec<bool> = { let mut t = vec![false; nl]; for v in 0..nj { t[g.pl[v] as usize] = true; } t };
    let mut depth = vec![0u32; nj + 1]; for &v in &g.ord { if g.par[v as usize] != u32::MAX { depth[v as usize] = depth[g.par[v as usize] as usize] + 1; } }
    let e = |k: usize| (g.merged[m.links.n1[k] as usize] as usize, g.merged[m.links.n2[k] as usize] as usize);
    let fund = |k: usize| -> Vec<(u32, bool)> { // cycle: along k from n1 to n2, back n2 -> n1 through the tree. true = sign +
        let (mut a, mut b) = e(k); let mut c = vec![(k as u32, true)];
        while a != b { if depth[b] >= depth[a] { let l = g.pl[b] as usize; c.push((l as u32, e(l).0 == b)); b = g.par[b] as usize; } else { let l = g.pl[a] as usize; c.push((l as u32, e(l).1 == a)); a = g.par[a] as usize; } } c };
    let chords: Vec<usize> = (0..nl).filter(|&k| !intree[k]).collect();
    let tb = Instant::now();
    let fcyc: Vec<Vec<(u32, bool)>> = chords.iter().map(|&k| fund(k)).collect();
    let mut order: Vec<usize> = (0..chords.len()).collect(); order.sort_by_key(|&i| (fcyc[i].len(), i));
    let mut adj = vec![vec![]; nj + 1]; for k in 0..nl { if intree[k] { let (a, b) = e(k); adj[a].push((b, k)); adj[b].push((a, k)); } }
    let (mut stamp, mut from) = (vec![0u32; nj + 1], vec![(0usize, 0usize); nj + 1]);
    let mut scyc = vec![];
    for (ii, &i) in order.iter().enumerate() { let k = chords[i]; let (a, b) = e(k); let id = ii as u32 + 1;
        let mut cyc = vec![(k as u32, true)];
        if a != b { let mut q = VecDeque::from([b]); stamp[b] = id; 
            'o: while let Some(u) = q.pop_front() { for &(v, l) in &adj[u] { if stamp[v] != id { stamp[v] = id; from[v] = (u, l); if v == a { break 'o; } q.push_back(v); } } }
            let mut v = a; while v != b { let (u, l) = from[v]; cyc.push((l as u32, e(l).0 == u && e(l).1 == v)); v = u; }
            adj[a].push((b, k)); adj[b].push((a, k)); }
        scyc.push(cyc); }
    println!("cycle basis built in {:.2} s", el(tb));
    // tight reference: full GGA to 1e-13
    let tight = { let mut s = st.clone(); let mut hl = HL::new(&p, all.clone(), &s, 0); let mut out = vec![];
        for x in &steps { s.node_head[nj..].copy_from_slice(&x.hf); for _ in 0..60 { hl.eval(&p, &mut s, &mut w); full.assemble(&p, &s, &mut w, &x.d); linsolve(&full.sp, &mut w, full.n); let (d, q) = full.update(&p, &mut s, &w); if d / q < 1e-12 { break; } } out.push(s.node_head.clone()); } out };
    let live: Vec<bool> = { // nodes held only through closed links are ill-defined; skip
        let mut l = vec![true; nn]; for &v in &g.ord { let v = v as usize; if g.par[v] != u32::MAX && (st.link_status[g.pl[v] as usize] <= Status::Closed || !l[g.par[v] as usize]) { l[v] = false; } } l };
    let err = |h: &Vec<Vec<f64>>| -> (f64, f64) { let mut mx: f64 = 0.0; let mut ss = 0.0; let mut n = 0.0; for (x, y) in h.iter().zip(&tight) { for i in 0..nj { if live[i] { let d = (x[i] - y[i]).abs(); mx = mx.max(d); ss += d * d; n += 1.0; } } } (mx, (ss / n as f64).sqrt()) };
    let rep = |name: &str, wall: f64, t: &Tm, h: &Vec<Vec<f64>>, extra: String| { let n = steps.len() as f64; let e = err(h);
        println!("{name:34} {:9.4} ms/step it {:5.2} | headloss {:.4} asm {:.4} factor+solve {:.4} update {:.4} other {:.4} | err max {:.1e} ft rms {:.1e} {extra}", wall / n * 1e3, t.it as f64 / n, t.hl / n * 1e3, t.asm / n * 1e3, t.fac / n * 1e3, t.upd / n * 1e3, t.other / n * 1e3, e.0, e.1); };
    println!("engine vs tight: max {:.1e} rms {:.1e}", err(&heads_eng).0, err(&heads_eng).1);
    let reps = 3;
    // ---- GGA variants
    for (name, reuse, lanes, useCore, stat) in [("GGA as EPANET", false, 0u8, false, false), ("GGA + head loss reuse", true, 0, false, false), ("GGA + reuse + vec pow SSE2", true, 2, false, false), ("GGA + reuse + vec pow AVX2", true, 4, false, false), ("GGA + reuse + vec pow AVX512", true, 8, false, false), ("core GGA + reuse", true, 0, true, false), ("core GGA + reuse + AVX2", true, 4, true, false), ("GGA + reuse + static LDL", true, 0, false, true), ("GGA + reuse + AVX2 + static LDL", true, 4, false, true), ("core GGA + reuse + static LDL", true, 0, true, true), ("core GGA+reuse+AVX2+static LDL", true, 4, true, true)] {
        if std::env::var("RWC").is_ok() || lanes > 0 && m.hyd.formflag != HeadLoss::HazenWilliams { continue; }
        let mut best: Option<(f64, Tm, Vec<Vec<f64>>)> = None;
        for _ in 0..reps {
            let mut s = st.clone(); let mut t = Tm::default(); let mut out: Vec<Vec<f64>> = steps.iter().map(|_| vec![0.0; nn]).collect();
            let sys = if useCore { &red } else { &full };
            if stat && flops(&sys.sp, sys.n) > 1e7 { continue; }
            let mut sl = if stat { Some(Stat::new(&sys.sp, sys.n)) } else { None };
            let mut hl = HL::new(&p, if useCore { core.clone() } else { all.clone() }, &s, lanes); let mut hb = HL::new(&p, bridges.clone(), &s, lanes);
            let mut dprev = steps[0].d.clone(); let mut dd = vec![0.0; nj + 1]; let mut dsub = vec![0.0; nj + 1];
            
            let mut dn = vec![0.0; nn]; let mut have = false;
            // component entries take the demand of everything beyond the bridges
            let mut ent = vec![nj as u32; nj + 1]; for &v in &g.ord { let v = v as usize; if g.par[v] != u32::MAX { ent[v] = if g.bridge[g.pl[v] as usize] { v as u32 } else { ent[g.par[v] as usize] }; } }
            // (entry node, bridge link, sign of flow toward the entry, upstream node)
            let ents: Vec<(u32, u32, f64, u32)> = g.ord.iter().filter(|&&v| (v as usize) < nj && ent[v as usize] == v).map(|&v| { let k = g.pl[v as usize]; let to = m.links.n2[k as usize] == v; (v, k, if to { 1.0 } else { -1.0 }, if to { m.links.n1[k as usize] } else { m.links.n2[k as usize] }) }).collect();
            let inner: Vec<(u32, u32)> = (0..nj).filter(|&v| ent[v] as usize != v && (ent[v] as usize) < nj).map(|v| (v as u32, ent[v])).collect();
            let agg = |d: &[f64], dn: &mut Vec<f64>, comp: &mut Vec<f64>, s: &mut State| { dn[..nj].copy_from_slice(d); for &(v, ..) in &ents { comp[v as usize] = d[v as usize]; } for &(v, e) in &inner { comp[e as usize] += d[v as usize]; }
                for &(v, k, sg, up) in ents.iter().rev() { let x = comp[v as usize]; s.link_flow[k as usize] = sg * x; let up = up as usize; if up < nj { dn[up] += x; comp[ent[up] as usize] += x; } } };
            if useCore { agg(&dprev, &mut dn, &mut dsub, &mut s); hb.eval(&p, &mut s, &mut w); }
            let t0 = Instant::now();
            for (x, o) in steps.iter().zip(out.iter_mut()) {
                let u = Instant::now();
                s.node_head[nj..].copy_from_slice(&x.hf);
                if useCore { if x.d != dprev { dprev.copy_from_slice(&x.d); agg(&x.d, &mut dn, &mut dsub, &mut s); hb.eval(&p, &mut s, &mut w); }
                    for &(v, ..) in &ents { s.node_head[v as usize] = 0.0; } }
                t.other += el(u);
                loop {
                    if !(reuse && have) { let u = Instant::now(); hl.eval(&p, &mut s, &mut w); t.hl += el(u); }
                    let u = Instant::now(); sys.assemble(&p, &s, &mut w, if useCore { &dn } else { &x.d }); t.asm += el(u);
                    let u = Instant::now(); if let Some(q) = &mut sl { q.solve(&mut w); } else { assert_eq!(linsolve(&sys.sp, &mut w, sys.n), 0); } t.fac += el(u);
                    let u = Instant::now(); let (dq, q) = sys.update(&p, &mut s, &w); t.upd += el(u); t.it += 1; have = false;
                    if dq / q <= p.hacc { let u = Instant::now(); hl.eval(&p, &mut s, &mut w); t.hl += el(u); have = true; break; }
                }
                let u = Instant::now();
                if useCore { for &(v, k, sg, up) in &ents { let k = k as usize; s.node_head[v as usize] = 0.0; let up = up as usize; let base = if up < nj && ent[up] as usize != up && (ent[up] as usize) < nj { s.node_head[ent[up] as usize] } else { 0.0 }; s.node_head[v as usize] = s.node_head[up] + base - sg * w.y[k] / w.p[k]; }
                    for &(v, e) in &inner { s.node_head[v as usize] += s.node_head[e as usize]; } }
                t.other += el(u);
                o.copy_from_slice(&s.node_head);
            }
            let wall = el(t0); if best.as_ref().is_none_or(|b| wall < b.0) { best = Some((wall, t, out)); }
        }
        let Some(b) = best else { continue }; rep(name, b.0, &b.1, &b.2, String::new());
    }
    // ---- inertia (rigid water column), implicit in time, in GGA form: g' = g + I/dt, h' = h + I/dt (Q - Qold)
    if std::env::var("RWC").is_ok() { let inert: Vec<f64> = (0..nl).map(|k| if matches!(m.links.kind[k], LinkType::Pipe | LinkType::CvPipe) { let d = m.links.diam[k]; m.links.len[k] / (32.2 * std::f64::consts::FRAC_PI_4 * d * d) } else { 0.0 }).collect();
        let mut s = st.clone(); let mut hl = HL::new(&p, all.clone(), &s, 0); hl.eval(&p, &mut s, &mut w);
        let mut tau: Vec<f64> = (0..nl).filter(|&k| inert[k] > 0.0 && st.link_status[k] > Status::Closed).map(|k| inert[k] * w.p[k]).collect(); tau.sort_by(f64::total_cmp); let q = |f: f64| tau[((tau.len() - 1) as f64 * f) as usize];
        println!("pipe inertia time constant L/(gA)/h'(Q), s: p10 {:.3} median {:.3} p90 {:.3} p99 {:.2} max {:.1}; share > 1 s: {:.1}%", q(0.1), q(0.5), q(0.9), q(0.99), q(1.0), 100.0 * tau.iter().filter(|x| **x > 1.0).count() as f64 / tau.len() as f64);
        for dt in [1.0, 0.1, 0.01, 0.001] { let mut s = st.clone(); let mut sl = Stat::new(&full.sp, full.n); let big = flops(&full.sp, full.n) > 1e7; let mut it = 0; let t0 = Instant::now(); let mut out = vec![];
            for x in &steps { let old = s.link_flow.clone(); s.node_head[nj..].copy_from_slice(&x.hf); for _ in 0..30 { hl.eval(&p, &mut s, &mut w); for k in 0..nl { if inert[k] > 0.0 { let g = 1.0 / w.p[k]; let h = w.y[k] * g; let j = inert[k] / dt; w.p[k] = 1.0 / (g + j); w.y[k] = (h + j * (s.link_flow[k] - old[k])) * w.p[k]; } }
                full.assemble(&p, &s, &mut w, &x.d); if big { linsolve(&full.sp, &mut w, full.n); } else { sl.solve(&mut w); } let (d, q) = full.update(&p, &mut s, &w); it += 1; if d / q <= p.hacc { break; } } out.push(s.node_head.clone()); }
            let e = err(&out); println!("RWC implicit dt {dt} s: {:.3} ms/step it {:.2}; heads differ from quasi-steady: max {:.2} ft rms {:.3} ft", el(t0) / steps.len() as f64 * 1e3, it as f64 / steps.len() as f64, e.0, e.1); }
        // method of characteristics: reaches at a = 1200 m/s
        for dt in [0.1f64, 0.01, 0.001] { let a = 1200.0 / 0.3048; let (mut r, mut short, mut np) = (0.0, 0, 0); for k in 0..nl { if inert[k] > 0.0 { np += 1; let x = m.links.len[k] / (a * dt); if x < 1.0 { short += 1; } r += x.round().max(1.0); } } println!("MOC dt {dt} s: reaches {:.3e}, pipes shorter than one reach {short}/{np}", r);
            let n = (r as usize).min(20_000_000).max(16); let (mut h, mut qv) = (vec![100.0f64; n + 2], vec![1.0f64; n + 2]); let (mut h2, mut q2) = (h.clone(), qv.clone()); let reps = (40_000_000 / n).clamp(3, 20000); let t0 = Instant::now();
            for _ in 0..reps { unsafe { moc(&h, &qv, &mut h2, &mut q2) }; std::mem::swap(&mut h, &mut h2); std::mem::swap(&mut qv, &mut q2); } let ns = el(t0) / reps as f64 / n as f64 * 1e9; println!("   interior kernel {ns:.2} ns/reach -> {:.4} ms/step, x real time {:.2} (h[1]={})", ns * r / 1e6, dt / (ns * r / 1e9), h[1]); }
        return; }
    // ---- GGA with a kept factor as CG preconditioner
    { let mut s = st.clone(); let mut t = Tm::default(); let mut out = vec![]; let n = full.n;
        let mut hl = HL::new(&p, all.clone(), &s, 0); let mut fw = Workspace::lab(n, 1, full.sp.ncoeffs); let mut have_f = false; let mut last = 0; let mut have = false;
        let solve = |fw: &Workspace, b: &mut [f64]| { let sp = &full.sp; for j in 1..=n { let bj = b[j] / fw.aii[j]; b[j] = bj; let (i0, i1) = (sp.xlnz[j] as usize, sp.xlnz[j + 1] as usize); for (&i, &l) in sp.nzsub[i0..i1].iter().zip(&sp.lnz[i0..i1]) { b[i as usize] -= fw.aij[l as usize] * bj; } }
            for j in (1..=n).rev() { let mut bj = b[j]; let (i0, i1) = (sp.xlnz[j] as usize, sp.xlnz[j + 1] as usize); for (&i, &l) in sp.nzsub[i0..i1].iter().zip(&sp.lnz[i0..i1]) { bj -= fw.aij[l as usize] * b[i as usize]; } b[j] = bj / fw.aii[j]; } };
        let (mut r, mut z, mut pp, mut ap, mut xx) = (vec![0.0; n + 1], vec![0.0; n + 1], vec![0.0; n + 1], vec![0.0; n + 1], vec![0.0; n + 1]);
        let t0 = Instant::now();
        for x in &steps { s.node_head[nj..].copy_from_slice(&x.hf);
            loop { if !have { let u = Instant::now(); hl.eval(&p, &mut s, &mut w); t.hl += el(u); }
                let u = Instant::now(); full.assemble(&p, &s, &mut w, &x.d); t.asm += el(u); let u = Instant::now();
                if !have_f || last > 8 { fw.aii[..=n].copy_from_slice(&w.aii[..=n]); let nc = full.sp.ncoeffs; fw.aij[..=nc].copy_from_slice(&w.aij[..=nc]); fw.f[..=n].copy_from_slice(&w.f[..=n]); linsolve(&full.sp, &mut fw, n); have_f = true; last = 0; t.fac_n += 1; w.f[..=n].copy_from_slice(&fw.f[..=n]); }
                else { let mv = |v: &[f64], o: &mut [f64], w: &Workspace| { for i in 1..=n { o[i] = w.aii[i] * v[i]; } for i in 0..full.links.len() { let (a, b) = (full.r1[i] as usize, full.r2[i] as usize); if a > 0 && b > 0 { let c = w.p[full.links[i] as usize]; o[a] -= c * v[b]; o[b] -= c * v[a]; } } };
                    for (i, &u) in full.un.iter().enumerate() { xx[full.sp.row[i + 1] as usize] = s.node_head[u as usize]; }
                    mv(&xx, &mut ap, &w); for i in 1..=n { r[i] = w.f[i] - ap[i]; } z.copy_from_slice(&r); solve(&fw, &mut z); pp.copy_from_slice(&z);
                    let mut rz: f64 = (1..=n).map(|i| r[i] * z[i]).sum(); let rz0 = rz; let mut it = 0;
                    while it < 40 && rz > 1e-24 { mv(&pp, &mut ap, &w); let al = rz / (1..=n).map(|i| pp[i] * ap[i]).sum::<f64>(); for i in 1..=n { xx[i] += al * pp[i]; r[i] -= al * ap[i]; } it += 1; z.copy_from_slice(&r); solve(&fw, &mut z); let rn: f64 = (1..=n).map(|i| r[i] * z[i]).sum(); if rn <= 1e-6 * rz0 { break; } let be = rn / rz; rz = rn; for i in 1..=n { pp[i] = z[i] + be * pp[i]; } }
                    last = it; t.cg += it as u64; w.f[..=n].copy_from_slice(&xx); }
                t.fac += el(u); let u = Instant::now(); let (dq, q) = full.update(&p, &mut s, &w); t.upd += el(u); t.it += 1; have = false;
                if dq / q <= p.hacc { let u = Instant::now(); hl.eval(&p, &mut s, &mut w); t.hl += el(u); have = true; break; } if t.it > 30 * steps.len() as u64 { break; } }
            out.push(s.node_head.clone()); }
        rep("GGA + reuse + kept factor + CG", el(t0), &t, &out, format!("refactored {} times, CG its/linear solve {:.1}", t.fac_n, t.cg as f64 / (t.it - t.fac_n).max(1) as f64)); }
    // ---- loop-flow Newton (co-tree)
    for (name, cyc, lanes, stat) in [("loops, BFS-tree cycles", &fcyc, 0u8, false), ("loops, short cycles", &scyc, 0, false), ("loops, short + AVX2", &scyc, 4, false), ("loops, short + AVX2 + static LDL", &scyc, 4, true)] {
        if lanes > 0 && m.hyd.formflag != HeadLoss::HazenWilliams { continue; }
        let nc = cyc.len(); let tot: usize = cyc.iter().map(|c| c.len()).sum();
        let mut on: Vec<Vec<(u32, f64)>> = vec![vec![]; nl]; for (i, c) in cyc.iter().enumerate() { for &(k, sg) in c { on[k as usize].push((i as u32 + 1, if sg { 1.0 } else { -1.0 })); } }
        let mut pairs: HashMap<(u32, u32), u32> = HashMap::new(); let (mut a1, mut b1) = (vec![], vec![]); let mut too = false;
        for l in &on { for i in 0..l.len() { for j in 0..i { let q = (l[j].0.min(l[i].0), l[j].0.max(l[i].0)); if !pairs.contains_key(&q) { a1.push(q.0); b1.push(q.1); pairs.insert(q, a1.len() as u32); } } } if pairs.len() > 1_500_000 { too = true; break; } }
        if too { println!("{name:34} cycles {nc}, total cycle length {tot}: matrix > 1.5 M off-diagonals, skipped"); continue; }
        // createsparse needs one unused fixed node
        let ts = Instant::now(); let (sp, _) = createsparse(&Topology { nnodes: nc + 1, njuncs: nc, n1: &a1, n2: &b1 }); 
        println!("{name}: n {nc} cycle length mean {:.1} offdiag(A) {} nnz(L) {} flops {:.3e} (set-up {:.2} s)", tot as f64 / nc as f64, a1.len(), lnz(&sp, nc), flops(&sp, nc), el(ts));
        if sp.ncoeffs >= maxc || flops(&sp, nc) > 3e10 { println!("  too dense, not timed"); continue; }
        if stat && flops(&sp, nc) > 1e7 { continue; }
        let mut sl = if stat { Some(Stat::new(&sp, nc)) } else { None };
        // flat assembly program per core link: diag rows, offdiag idx
        let cl: Vec<u32> = core.clone(); let (mut ds, mut di, mut dsg) = (vec![0u32], vec![], vec![]); let (mut os, mut oi, mut osg) = (vec![0u32], vec![], vec![]);
        for &k in &cl { let l = &on[k as usize]; for &(c, sg) in l { di.push(sp.row[c as usize]); dsg.push(sg); } ds.push(di.len() as u32);
            for i in 0..l.len() { for j in 0..i { let q = (l[j].0.min(l[i].0), l[j].0.max(l[i].0)); oi.push(sp.ndx[pairs[&q] as usize]); osg.push(l[i].1 * l[j].1); } } os.push(oi.len() as u32); }
        let fixed = |n: u32, s: &State| if n as usize >= nj { s.node_head[n as usize] } else { 0.0 };
        let mut best: Option<(f64, Tm, Vec<Vec<f64>>)> = None;
        for _ in 0..reps { let mut s = st.clone(); let mut t = Tm::default(); let mut out: Vec<Vec<f64>> = steps.iter().map(|_| vec![0.0; nn]).collect();
            // start: continuity-satisfying flows at the previous step's solution
            let mut dprev = steps[0].d.clone(); let mut dd = vec![0.0; nj + 1];
            { let mut bal = vec![0.0; nj + 1]; for k in 0..nl { let (a, b) = e(k); bal[a] += s.link_flow[k]; bal[b] -= s.link_flow[k]; } for i in 0..nj { dd[i] = dprev[i] + bal[i]; } dd[nj] = 0.0; route(&p, &g, &mut s, &mut dd, false); }
            let mut hc = HL::new(&p, cl.clone(), &s, lanes); let mut hb = HL::new(&p, bridges.clone(), &s, lanes); hb.eval(&p, &mut s, &mut w); let mut have = false;
            let t0 = Instant::now();
            for (x, o) in steps.iter().zip(out.iter_mut()) { let u = Instant::now(); s.node_head[nj..].copy_from_slice(&x.hf);
                if x.d != dprev { for i in 0..nj { dd[i] = x.d[i] - dprev[i]; } dd[nj] = 0.0; route(&p, &g, &mut s, &mut dd, false); dprev.copy_from_slice(&x.d); hb.eval(&p, &mut s, &mut w); have = false; }
                t.other += el(u);
                loop { if !have { let u = Instant::now(); hc.eval(&p, &mut s, &mut w); t.hl += el(u); }
                    let u = Instant::now(); w.aii[..=nc].fill(0.0); w.aij[..=sp.ncoeffs].fill(0.0); w.f[..=nc].fill(0.0);
                    for i in 0..cl.len() { let k = cl[i] as usize; let gk = 1.0 / w.p[k]; let mut h = w.y[k] * gk; let (a, b) = (m.links.n1[k], m.links.n2[k]); if a as usize >= nj { h -= fixed(a, &s); } if b as usize >= nj { h += fixed(b, &s); }
                        for j in ds[i] as usize..ds[i + 1] as usize { let r = di[j] as usize; w.aii[r] += gk; w.f[r] -= dsg[j] * h; } for j in os[i] as usize..os[i + 1] as usize { w.aij[oi[j] as usize] += osg[j] * gk; } }
                    t.asm += el(u); let u = Instant::now(); if let Some(q) = &mut sl { q.solve(&mut w); } else { assert_eq!(linsolve(&sp, &mut w, nc), 0); } t.fac += el(u);
                    let u = Instant::now(); let (mut dqs, mut qs) = (0.0, 0.0); for i in 0..cl.len() { let mut dq = 0.0; for j in ds[i] as usize..ds[i + 1] as usize { dq += dsg[j] * w.f[di[j] as usize]; } let k = cl[i] as usize; s.link_flow[k] += dq; dqs += dq.abs(); qs += s.link_flow[k].abs(); }
                    t.upd += el(u); t.it += 1; have = false;
                    if dqs / qs <= p.hacc { let u = Instant::now(); hc.eval(&p, &mut s, &mut w); t.hl += el(u); have = true; break; } if t.it > 30 * steps.len() as u64 { break; } }
                let u = Instant::now(); for &v in &g.ord { let v = v as usize; if v >= nj { continue; } let k = g.pl[v] as usize; let h = w.y[k] / w.p[k]; s.node_head[v] = if m.links.n2[k] as usize == v { s.node_head[m.links.n1[k] as usize] - h } else { s.node_head[m.links.n2[k] as usize] + h }; } t.other += el(u);
                o.copy_from_slice(&s.node_head); }
            let wall = el(t0); if best.as_ref().is_none_or(|b| wall < b.0) { best = Some((wall, t, out)); } }
        let b = best.unwrap(); rep(name, b.0, &b.1, &b.2, String::new());
    }
    if m.hyd.formflag == HeadLoss::HazenWilliams { // pow accuracy, lane independence
        let mut s = st.clone(); let run = |l: u8, s: &mut State, w: &mut Workspace| { let mut h = HL::new(&p, all.clone(), s, l); h.eval(&p, s, w); (w.p.clone(), w.y.clone()) };
        let a = run(0, &mut s, &mut w); let b = run(2, &mut s, &mut w); let c4 = run(4, &mut s, &mut w); let c8 = run(8, &mut s, &mut w);
        let e = a.0.iter().zip(&b.0).map(|(x, y)| ((x - y) / x).abs()).fold(0.0, f64::max);
        println!("vec pow: max rel diff of P against glibc {e:.1e}; SSE2=AVX2 {} AVX2=AVX512 {}", b == c4, c4 == c8); }
}
