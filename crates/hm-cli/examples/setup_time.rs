//! Times import and the `EN_openH`-equivalent set-up for one network:
//! `cargo run --release -p hm-cli --example setup_time -- FILE.inp`
use hm_core::{Mode, ModelSource, Prepared};
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).expect("usage: setup_time FILE.inp");
    let input = std::fs::read(&path).unwrap();
    let t0 = Instant::now();
    let mut m = hm_inp::InpSource::new(Mode::D0).load(&input).unwrap();
    m.set_quality_none();
    let t1 = Instant::now();
    let p = Prepared::new(&m, &hm_math::SystemLibm).unwrap();
    let t2 = Instant::now();
    println!(
        "hm  open {:.3}s  openH {:.3}s  (ncoeffs {})",
        (t1 - t0).as_secs_f64(),
        (t2 - t1).as_secs_f64(),
        p.sparse.ncoeffs
    );
}
