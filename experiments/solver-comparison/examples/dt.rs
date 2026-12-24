// Throwaway: effect of the hydraulic step on results, compared at every full hour with the 1-s run.
use hm_core::{Mode, Simulation, model::Status}; use hm_run::engine; use std::time::Instant;
fn main() { let a: Vec<String> = std::env::args().collect(); let hours: i64 = a[2].parse().unwrap();
    let mut refh: Vec<(Vec<f64>, Vec<f64>, Vec<Status>)> = vec![];
    for hs in ["1", "10", "60", "300", "900", "3600"] {
        let sets: Vec<_> = [format!("DURATION={}", hours * 3600), format!("HYDSTEP={hs}"), format!("RULESTEP={hs}"), "REPORTSTEP=3600".into()].iter().map(|s| engine::parse_setting(s).unwrap()).collect();
        let mut m = engine::import_model(&std::fs::read(&a[1]).unwrap(), &sets, Mode::D0).unwrap().unwrap(); let nj = m.njuncs(); if let Some(x) = a.get(3) { m.hyd.hacc = x.parse().unwrap(); }
        let mut sim = Simulation::open(m, Mode::D0).unwrap(); let mut out = vec![]; let (mut n, mut it) = (0, 0); let mut ev = 0; let mut last: Vec<Status> = vec![]; let t0 = Instant::now();
        loop { let t = sim.time(); sim.run_h(); n += 1; it += sim.state().solver.iterations; let s = sim.state(); if !last.is_empty() && s.link_status != last { ev += 1; } last.clone_from(&s.link_status);
            if t % 3600 == 0 { out.push((s.node_head.clone(), s.link_flow.clone(), s.link_status.clone())); } if sim.next_h().unwrap().0 <= 0 { break; } }
        let w = t0.elapsed().as_secs_f64(); if hs == "1" { refh = out.clone(); }
        let (mut mj, mut mt, mut ss, mut c, mut sd) = (0.0f64, 0.0f64, 0.0, 0.0, 0);
        for (x, y) in out.iter().zip(&refh) { if x.2 != y.2 { sd += 1; } for i in 0..x.0.len() { let d = (x.0[i] - y.0[i]).abs(); if i < nj { mj = mj.max(d); ss += d * d; c += 1.0; } else { mt = mt.max(d); } } }
        println!("{} {hours} h hstep {hs:>4}: solves {n} iterations {it} wall {w:.3} s status-change steps {ev} | hourly diff to 1-s run: junction max {mj:.3} ft rms {:.4} ft, tank max {mt:.4} ft, hours with different statuses {sd}/{}", a[1].rsplit('/').next().unwrap(), (ss / c as f64).sqrt(), out.len()); if hs == "1" { let n = out[0].0.len(); println!("  tank heads first/last hour {:?} {:?}", &out[0].0[nj..n], &out[out.len() - 1].0[nj..n]); } else if hs == "60" { let mut worst: Vec<(f64, usize, usize)> = vec![]; for (h, (x, y)) in out.iter().zip(&refh).enumerate() { for i in 0..nj { worst.push(((x.0[i] - y.0[i]).abs(), i, h)); } } worst.sort_by(|a, b| b.0.total_cmp(&a.0)); println!("  worst (ft, node, hour) {:?}; count > 0.1 ft: {} of {} on nodes {:?}", &worst[..5], worst.iter().filter(|w| w.0 > 0.1).count(), worst.len(), worst.iter().filter(|w| w.0 > 0.1).map(|w| w.1).collect::<std::collections::BTreeSet<_>>()); } } }
