use hm_core::{Mode, Simulation};
use hm_core::model::Status;
use hm_run::engine;
fn h(mut x: u64) -> u64 { x ^= x >> 30; x = x.wrapping_mul(0xbf58476d1ce4e5b9); x ^= x >> 27; x = x.wrapping_mul(0x94d049bb133111eb); x ^ (x >> 31) }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (inp, dur, hs, mode) = (&a[1], &a[2], &a[3], a[4].as_str());
    if std::env::var("REUSE").is_ok() { hm_core::solver::REUSE.store(true, std::sync::atomic::Ordering::Relaxed); }
    let hstep: u64 = hs.parse().unwrap();
    let sets: Vec<_> = [format!("DURATION={dur}"), format!("HYDSTEP={hs}"), format!("RULESTEP={hs}")].iter().map(|s| engine::parse_setting(s).unwrap()).collect();
    let m = engine::import_model(&std::fs::read(inp).unwrap(), &sets, Mode::D0).unwrap().unwrap();
    let base = m.nodes.demand_base.clone();
    let mut sim = Simulation::open(m, Mode::D0).unwrap();
    let (mut steps, mut iters, mut hist) = (0u64, 0i64, [0u64; 12]);
    let c0 = hm_core::lab::now(); let w0 = std::time::Instant::now();
    let mut gen_c = 0u64; let mut warn=[0u64;8]; let mut digest=0u64;
    loop {
        if mode == "persec" {
            let g = hm_core::lab::now();
            let t = sim.time() as u64;
            for (i, b) in base.iter().enumerate() { let u = (h(t.wrapping_mul(1_000_003) ^ (i as u64) << 32) >> 11) as f64 / (1u64 << 53) as f64; sim.model.nodes.demand_base[i] = b * (0.8 + 0.4 * u); }
            gen_c += hm_core::lab::now() - g;
        }
        let r = sim.run_h();
        let it = sim.state().solver.iterations; iters += it; hist[(it as usize).min(11)] += 1;
        if r.code<8 {warn[r.code as usize]+=1;}
        for v in &sim.state().node_head { digest = h(digest ^ v.to_bits()); }
        for v in &sim.state().link_flow { digest = h(digest ^ v.to_bits()); }
        let (ts, _) = sim.next_h().unwrap(); steps += 1;
        if ts <= 0 { break; }
    }
    let _ = hstep; println!("skips {} of {iters} iterations", hm_core::solver::SKIPS.load(std::sync::atomic::Ordering::Relaxed));
    let c = (hm_core::lab::now() - c0 - gen_c) as f64; let wall = w0.elapsed().as_secs_f64();
    let ghz = (c + gen_c as f64) / wall / 1e3; // cycles per us
    let s = steps as f64;
    let names = ["demands","controls","headloss (iter)","zero matrix","link assembly","node/valve/emit assembly","Cholesky factor","tri-solves","copy heads","new flows","valve status","headloss (conv check)","head-error loop","link status","pressure switches","junction outflow","warnings","pump energy","time step+tanks+controls","energy acct","flow balance"];
    #[allow(static_mut_refs)] let t = unsafe { hm_core::lab::T };
    let tot: f64 = (0..21).map(|i| t[i] as f64).sum();
    println!("## {inp} dur={dur} hstep={hs} {mode}: steps {steps} it/step {:.3} hist {:?} warn {:?} digest {digest:016x}", iters as f64 / s, hist, warn);
    println!("total(timed) {:.2} us/step  nodes {} links {} ncoef {}", tot / ghz / s, sim.model.nodes.len(), sim.model.links.len(), sim.prepared.sparse.ncoeffs);
    for i in 0..21 { println!("  {:28} {:9.3} us {:5.1}%", names[i], t[i] as f64 / ghz / s, 100.0 * t[i] as f64 / tot); }
    let st = sim.state(); let mut c=[0;10]; for x in &st.link_status { c[*x as usize]+=1; }
    let v: Vec<_> = sim.model.valves.link.iter().map(|&k| (format!("{:?}",sim.model.links.kind[k as usize]), format!("{:?}",st.link_status[k as usize]))).collect();
    println!("  status counts {:?} open={}; valves {:?}", c, Status::Open as usize, v);
}
