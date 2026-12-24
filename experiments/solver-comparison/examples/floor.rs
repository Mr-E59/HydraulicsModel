// How far does today's GGA converge? Relative flow change per iteration at a tolerance no solve can meet.
use hm_core::{Mode, Simulation, State, solver::{IterHook, Workspace}}; use hm_run::engine;
#[derive(Default)] struct H { q: Vec<f64>, r: Vec<f64>, st: Vec<hm_core::model::Status>, ch: Vec<(i32, Vec<usize>)> }
impl IterHook for H { fn iteration(&mut self, stage: u8, it: i32, _e: i32, s: &State, _w: &Workspace) { if stage == 1 { if !self.st.is_empty() { let c: Vec<usize> = (0..s.link_status.len()).filter(|&k| s.link_status[k] != self.st[k]).collect(); if !c.is_empty() { self.ch.push((it, c)); } } self.st = s.link_status.clone(); self.q = s.link_flow.clone(); } if stage == 3 { let (a, b) = self.q.iter().zip(&s.link_flow).fold((0.0, 0.0), |t, (x, y)| (t.0 + (x - y).abs(), t.1 + y.abs())); self.r.push(a / b); } } }
fn main() { hm_core::solver::REUSE.store(false, std::sync::atomic::Ordering::Relaxed); let a: Vec<String> = std::env::args().collect();
    let sets: Vec<_> = ["DURATION=86400", "HYDSTEP=3600", "RULESTEP=360"].iter().map(|s| engine::parse_setting(s).unwrap()).collect();
    let m = engine::import_model(&std::fs::read(&a[1]).unwrap(), &sets, Mode::D0).unwrap().unwrap(); let hacc = m.hyd.hacc;
    let mut sim = Simulation::open(m, Mode::D0).unwrap(); println!("## {} own hacc {hacc} max_iter {} extra {}", a[1].rsplit('/').next().unwrap(), sim.model.hyd.max_iter, sim.model.hyd.extra_iter);
    for step in 0..6 { let keep = sim.state.clone(); let (mi, ex) = (sim.model.hyd.max_iter, sim.model.hyd.extra_iter); sim.model.hyd.hacc = 1e-30; sim.model.hyd.max_iter = 60; sim.model.hyd.extra_iter = 0;
        let mut h = H::default(); sim.run_h_with(&mut h); println!("step {step} t {}: {}", sim.time(), h.r.iter().map(|x| format!("{x:.0e}")).collect::<Vec<_>>().join(" ")); println!("   status changes (iter, links) {:?}; max head error at end {:.1e} ft", h.ch.iter().take(6).collect::<Vec<_>>(), sim.state().solver.max_head_error);
        sim.state = keep; sim.model.hyd.hacc = hacc; sim.model.hyd.max_iter = mi; sim.model.hyd.extra_iter = ex; sim.run_h(); if sim.next_h().unwrap().0 <= 0 { break; } } }
