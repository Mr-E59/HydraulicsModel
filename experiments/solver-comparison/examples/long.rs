// Analysis 2: long runs with real switching, one technique at a time.
// long INP TECH HACC HYDSTEP DURATION hold|persec OUTPREFIX [ATOL ft]
// TECH: letters r reuse, v vector pow, l precomputed LDL, s the same with summed updates, e EPANET's exact operations with a precomputed schedule, p portable math library (control), a adaptive step; "-" none
use hm_core::{Mode, Simulation, model::Status, solver::{REUSE, SKIPS, fast}}; use hm_run::engine; use std::io::Write; use std::sync::atomic::Ordering::Relaxed; use std::time::Instant;
fn h(mut x: u64) -> u64 { x ^= x >> 30; x = x.wrapping_mul(0xbf58476d1ce4e5b9); x ^= x >> 27; x = x.wrapping_mul(0x94d049bb133111eb); x ^ (x >> 31) }
fn main() { let a: Vec<String> = std::env::args().collect(); let tech = a[2].as_str(); let on = |c: char| tech.contains(c);
    REUSE.store(on('r'), Relaxed); fast::VEC.store(if on('v') { 4 } else { 0 }, Relaxed); fast::LDL.store(if on('e') { 3 } else if on('s') { 2 } else { on('l') as u8 }, Relaxed); let mode = if on('p') { Mode::Portable } else { Mode::D0 };
    let sets: Vec<_> = [format!("DURATION={}", a[5]), format!("HYDSTEP={}", a[4]), format!("RULESTEP={}", a[4]), "REPORTSTEP=3600".into()].iter().map(|s| engine::parse_setting(s).unwrap()).collect();
    let mut m = engine::import_model(&std::fs::read(&a[1]).unwrap(), &sets, mode).unwrap().unwrap(); m.hyd.hacc = a[3].parse().unwrap(); let per = a[6] == "persec"; if let Ok(z) = std::env::var("PERT") { let z: u64 = z.parse().unwrap(); for (i, d) in m.nodes.demand_base.iter_mut().enumerate() { let u = (h(z.wrapping_mul(7_919) ^ (i as u64) << 20) >> 11) as f64 / (1u64 << 53) as f64; *d *= 1.0 + 2e-13 * (u - 0.5); } } let base = m.nodes.demand_base.clone(); let nj = m.njuncs();
    let atol: f64 = a.get(8).map_or(0.01, |x| x.parse().unwrap());
    let mut sim = Simulation::open(m, mode).unwrap();
    let mk = |e: &str| std::io::BufWriter::new(std::fs::File::create(format!("{}_{e}", a[7])).unwrap()); let (mut fh, mut fe, mut ft) = (mk("heads.f64"), mk("events.csv"), mk("traj.csv")); writeln!(fe, "t,link,open").unwrap();
    let (mut n, mut it, mut unb, mut wall, mut dig, mut hmin, mut hmax) = (0u64, 0i64, 0, 0.0, 0u64, i64::MAX, 0i64); let mut last: Vec<bool> = vec![];
    let nt = sim.model.nodes.len() - nj; let mut qold: Vec<f64> = vec![]; let mut dtold = 0i64; let mut stold: Vec<Status> = vec![]; let mut dold: Vec<f64> = vec![];
    loop { let t = sim.time();
        if per { for (i, b) in base.iter().enumerate() { let u = (h((t as u64).wrapping_mul(1_000_003) ^ (i as u64) << 32) >> 11) as f64 / (1u64 << 53) as f64; sim.model.nodes.demand_base[i] = b * (0.8 + 0.4 * u); } }
        let u = Instant::now(); let r = sim.run_h();
        if on('a') { // step from the last two solves: 0.5 |dQ/dt| dt^2 / A <= atol; restart at 10 s after a demand or status change
            let s = &sim.state; let q: Vec<f64> = s.node_demand[nj..].to_vec(); let smooth = dtold > 0 && stold == s.link_status && dold == s.demand_flow; let mut dt = 10.0f64;
            if smooth { dt = 3600.0f64.min(4.0 * dtold as f64); for i in 0..nt { let ar = sim.model.tanks.a[i]; if ar > 0.0 { let sl = (q[i] - qold[i]).abs() / dtold as f64 / ar; if sl > 0.0 { dt = dt.min((2.0 * atol / sl).sqrt()); } } } }
            stold.clone_from(&s.link_status); dold.clone_from(&s.demand_flow); qold = q; sim.model.times.hstep = (dt.floor() as i64).max(1); }
        wall += u.elapsed().as_secs_f64(); n += 1; it += sim.state().solver.iterations; if r.code == 1 || r.code >= 100 { unb += 1; }
        let s = sim.state(); for v in s.node_head.iter().chain(&s.link_flow) { dig = h(dig ^ v.to_bits()); }
        if last.is_empty() { last = s.link_status.iter().map(|x| *x > Status::Closed).collect(); } else { for k in 0..last.len() { let o = s.link_status[k] > Status::Closed; if o != last[k] { writeln!(fe, "{t},{k},{}", o as u8).unwrap(); last[k] = o; } } }
        if t % 3600 == 0 { for v in &s.node_head { fh.write_all(&v.to_le_bytes()).unwrap(); } for k in 0..last.len() { fh.write_all(&(last[k] as u8 as f64).to_le_bytes()).unwrap(); } write!(ft, "{t}").unwrap(); for x in &s.node_head[nj..] { write!(ft, ",{x}").unwrap(); } writeln!(ft, ",{}", s.energy.iter().map(|e| e.kwhrs).sum::<f64>()).unwrap(); }
        let u = Instant::now(); let (ts, _) = sim.next_h().unwrap(); wall += u.elapsed().as_secs_f64(); if ts <= 0 { break; } dtold = ts; hmin = hmin.min(ts); hmax = hmax.max(ts); }
    println!("{},{tech},{},{},{},{n},{it},{unb},{wall:.4},{dig:016x},{},{hmin},{hmax},{}", a[1].rsplit('/').next().unwrap().trim_end_matches(".inp"), a[3], a[4], a[6], SKIPS.load(Relaxed), a.get(8).map_or("", |x| x)); }
