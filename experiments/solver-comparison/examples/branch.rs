// Replays the 30 s before a critical moment from a saved state, nudged at rounding level, and counts which open/closed pattern each technique ends in.
// branch INP HACC TIME NSEEDS NUDGE
use hm_core::{Mode, Simulation, model::Status, solver::{REUSE, fast, loops}}; use hm_run::engine; use std::collections::BTreeMap; use std::sync::atomic::Ordering::Relaxed;
fn h(mut x: u64) -> u64 { x ^= x >> 30; x = x.wrapping_mul(0xbf58476d1ce4e5b9); x ^= x >> 27; x = x.wrapping_mul(0x94d049bb133111eb); x ^ (x >> 31) }
fn main() { let a: Vec<String> = std::env::args().collect(); let hacc: f64 = a[2].parse().unwrap(); let tc: i64 = a[3].parse().unwrap(); let ns: u64 = a[4].parse().unwrap(); let nu: f64 = a[5].parse().unwrap();
    let sets: Vec<_> = ["DURATION=604800", "HYDSTEP=1", "RULESTEP=1", "REPORTSTEP=3600"].iter().map(|s| engine::parse_setting(s).unwrap()).collect(); let by = std::fs::read(&a[1]).unwrap();
    REUSE.store(false, Relaxed); let open = |m| { let mut x = engine::import_model(&by, &sets, m).unwrap().unwrap(); x.hyd.hacc = 1e-5; Simulation::open(x, m).unwrap() };
    let mut s0 = open(Mode::D0); while s0.time() < tc - 30 { s0.run_h(); s0.next_h().unwrap(); } let st = s0.state().clone();
    let mut names: BTreeMap<u64, usize> = BTreeMap::new();
    for (nm, v, l, md) in [("GGA", 0u8, 0u8, Mode::D0), ("loop flows", 0, 9, Mode::D0), ("vector pow + loop flows", 4, 9, Mode::D0), ("other math library", 0, 0, Mode::Portable), ("vector pow", 4, 0, Mode::D0), ("LDL", 0, 1, Mode::D0), ("exact-order schedule", 0, 3, Mode::D0), ("vector pow + exact-order schedule", 4, 3, Mode::D0), ("vector pow + LDL", 4, 1, Mode::D0), ("LDL summed", 0, 2, Mode::D0), ("vector pow + LDL summed", 4, 2, Mode::D0)] {
        fast::VEC.store(v, Relaxed); fast::LDL.store(if l == 9 { 0 } else { l }, Relaxed); loops::ON.store(l == 9, Relaxed); loops::forget(); let mut sim = open(md); sim.model.hyd.hacc = hacc; let mut cnt: BTreeMap<usize, u64> = BTreeMap::new(); let (mut itx, mut nerr) = (0i64, 0u64);
        for z in 0..ns { sim.state = st.clone(); if z > 0 { for (i, q) in sim.state.link_flow.iter_mut().enumerate() { let u = (h(z.wrapping_mul(7_919) ^ (i as u64) << 20) >> 11) as f64 / (1u64 << 53) as f64; *q *= 1.0 + 2.0 * nu * (u - 0.5); } }
            while sim.state().htime <= tc + 1 { let r = sim.run_h(); if r.code == 1 || r.code >= 100 { nerr += 1; } itx = itx.max(sim.state().solver.iterations); sim.next_h().unwrap(); }
            let mut d = 1u64; for (k, x) in sim.state().link_status.iter().enumerate() { if *x > Status::Closed { d = h(d ^ k as u64); } } let nn = names.len(); let id = *names.entry(d).or_insert(nn); *cnt.entry(id).or_default() += 1; }
        println!("{hacc:e},{nu:e},{nm},{ns},{itx},{nerr},{}", cnt.iter().map(|(k, v)| format!("{}:{v}", (b'A' + *k as u8) as char)).collect::<Vec<_>>().join(" ")); } }
