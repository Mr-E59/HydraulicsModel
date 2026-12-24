// Analysis 1: today's GGA at one accuracy setting.
// tol INP HACC HYDSTEP DURATION hold|persec NSAMPLES OUTPREFIX
// Per-solve error: at sampled steps the same pre-solve state is solved again to the rounding floor (settle at 1e-5, then 15 more iterations).
use hm_core::{Mode, Simulation, State, model::Status}; use hm_run::engine; use std::io::Write; use std::time::Instant;
fn h(mut x: u64) -> u64 { x ^= x >> 30; x = x.wrapping_mul(0xbf58476d1ce4e5b9); x ^= x >> 27; x = x.wrapping_mul(0x94d049bb133111eb); x ^ (x >> 31) }
fn live(s: &Simulation) -> Vec<bool> { let (m, st) = (&s.model, s.state()); let nn = m.nodes.len(); let mut adj = vec![vec![]; nn]; for k in 0..m.links.len() { if st.link_status[k] > Status::Closed { let (a, b) = (m.links.n1[k] as usize, m.links.n2[k] as usize); adj[a].push(b); adj[b].push(a); } }
    let mut l = vec![false; nn]; let mut q: Vec<usize> = (m.njuncs()..nn).collect(); for &i in &q { l[i] = true; } while let Some(u) = q.pop() { for &v in &adj[u] { if !l[v] { l[v] = true; q.push(v); } } } l }
fn dif(a: &State, b: &State, l: &[bool], nj: usize) -> [f64; 5] { let (mut mx, mut ss, mut n) = (0.0f64, 0.0, 0.0); for i in 0..nj { if l[i] { let d = (a.node_head[i] - b.node_head[i]).abs(); mx = mx.max(d); ss += d * d; n += 1.0; } }
    let (mut dq, mut q, mut mq) = (0.0, 0.0, 0.0f64); for (x, y) in a.link_flow.iter().zip(&b.link_flow) { let d = (x - y).abs(); dq += d; q += y.abs(); mq = mq.max(d); } let st = a.link_status.iter().zip(&b.link_status).filter(|(x, y)| (**x <= Status::Closed) != (**y <= Status::Closed)).count(); [mx, (ss / n as f64).sqrt(), dq / q, mq, st as f64] }
fn main() { hm_core::solver::REUSE.store(false, std::sync::atomic::Ordering::Relaxed);
    let a: Vec<String> = std::env::args().collect(); let hacc: f64 = a[2].parse().unwrap(); let hs: i64 = a[3].parse().unwrap(); let dur: i64 = a[4].parse().unwrap(); let per = a[5] == "persec"; let ns: i64 = a[6].parse().unwrap();
    let sets: Vec<_> = [format!("DURATION={dur}"), format!("HYDSTEP={hs}"), format!("RULESTEP={hs}")].iter().map(|s| engine::parse_setting(s).unwrap()).collect();
    let mut m = engine::import_model(&std::fs::read(&a[1]).unwrap(), &sets, Mode::D0).unwrap().unwrap(); m.hyd.hacc = hacc; let base = m.nodes.demand_base.clone(); let nj = m.njuncs();
    let mut sim = Simulation::open(m.clone(), Mode::D0).unwrap(); let mut rf = Simulation::open(m, Mode::D0).unwrap(); let (mi, ex) = (rf.model.hyd.max_iter, rf.model.hyd.extra_iter);
    let mut fs = std::io::BufWriter::new(std::fs::File::create(format!("{}_samples.csv", a[7])).unwrap()); writeln!(fs, "t,demand_changed,iters,head_max,head_rms,flow_rel,flow_max,status_diff,ref_head_max,ref_head_rms,ref_flow_rel").unwrap();
    let mut fe = std::io::BufWriter::new(std::fs::File::create(format!("{}_events.csv", a[7])).unwrap()); writeln!(fe, "t,link,open,setting").unwrap();
    let mut ft = std::io::BufWriter::new(std::fs::File::create(format!("{}_traj.csv", a[7])).unwrap());
    let stride = (dur / hs / ns.max(1)).max(1); let (mut n, mut it, mut unb, mut wall) = (0i64, 0i64, 0, 0.0); let mut last: Vec<(bool, u64)> = vec![]; let mut dold: Vec<f64> = vec![];
    loop { let t = sim.time();
        if per { for (i, b) in base.iter().enumerate() { let u = (h((t as u64).wrapping_mul(1_000_003) ^ (i as u64) << 32) >> 11) as f64 / (1u64 << 53) as f64; let d = b * (0.8 + 0.4 * u); sim.model.nodes.demand_base[i] = d; rf.model.nodes.demand_base[i] = d; } }
        let pre = sim.state.clone(); let u = Instant::now(); let r = sim.run_h(); wall += u.elapsed().as_secs_f64(); n += 1; it += sim.state().solver.iterations; if r.code == 1 || r.code >= 100 { unb += 1; }
        let ch = dold != sim.state().demand_flow; dold.clone_from(&sim.state().demand_flow);
        if ns > 0 && (n % stride == 0 || (ch && !per)) {
            rf.state = pre; rf.model.hyd.hacc = 1e-5; rf.model.hyd.max_iter = mi; rf.model.hyd.extra_iter = ex; rf.run_h();
            rf.model.hyd.hacc = 1e-30; rf.model.hyd.extra_iter = -1; rf.model.hyd.max_iter = 15; rf.run_h(); let r1 = rf.state().clone(); rf.model.hyd.max_iter = 4; rf.run_h();
            let l = live(&rf); let e = dif(sim.state(), rf.state(), &l, nj); let g = dif(&r1, rf.state(), &l, nj);
            writeln!(fs, "{t},{},{},{:e},{:e},{:e},{:e},{},{:e},{:e},{:e}", ch as u8, sim.state().solver.iterations, e[0], e[1], e[2], e[3], e[4], g[0], g[1], g[2]).unwrap(); }
        let s = sim.state(); let cur: Vec<(bool, u64)> = (0..s.link_status.len()).map(|k| (s.link_status[k] > Status::Closed, 0)).collect(); if !last.is_empty() { for k in 0..cur.len() { if cur[k] != last[k] { writeln!(fe, "{t},{k},{},{}", cur[k].0 as u8, s.link_setting[k]).unwrap(); } } } last = cur;
        if t % 3600 == 0 { write!(ft, "{t}").unwrap(); for x in &s.node_head[nj..] { write!(ft, ",{x}").unwrap(); } let e: f64 = s.energy.iter().map(|e| e.kwhrs).sum(); writeln!(ft, ",{e}").unwrap(); }
        let u = Instant::now(); let (ts, _) = sim.next_h().unwrap(); wall += u.elapsed().as_secs_f64(); if ts <= 0 { break; } }
    let e: f64 = sim.state().energy.iter().map(|e| e.kwhrs).sum();
    println!("{},{hacc:e},{hs},{},{n},{it},{unb},{wall:.4},{e},{}", a[1].rsplit('/').next().unwrap().trim_end_matches(".inp"), a[5], sim.time()); }
