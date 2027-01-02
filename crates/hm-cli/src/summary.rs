//! `hm summary`: a run's extremes in metric units by default
//! (docs/INTEGRATION.md §5a: hm's command-line summaries are metric unless
//! asked otherwise). Text for people; the data path stays Arrow.

use hm_capi::session::Session;
use hm_core::Mode;
use hm_stream::units::{Quantity, Units, symbol};
use hm_stream::{Delivery, Field, Spec};

/// One extreme: value, element, time.
#[derive(Clone, Copy)]
struct Ext {
    v: f64,
    at: usize,
    t: i64,
}

fn upd(slot: &mut Option<Ext>, v: f64, at: usize, t: i64, max: bool) {
    let better = match slot {
        None => true,
        Some(e) => (max && v > e.v) || (!max && v < e.v),
    };
    if better {
        *slot = Some(Ext { v, at, t });
    }
}

/// Run `inp` (with `--set` settings and, optionally, a command log in
/// model units) and return the summary text in `units`. The session's
/// warnings (the input asks for a quality analysis) go to stderr.
pub fn summary(
    inp: &[u8],
    name: &str,
    settings: &[&str],
    commands: Option<&str>,
    mode: Mode,
    units: Units,
) -> Result<String, String> {
    let mut s = Session::open(inp, settings, mode, true)?;
    if let Some(code) = s.open_error() {
        return Ok(format!("{name}: the run cannot start (EPANET error {code})\n"));
    }
    for w in s.take_warnings() {
        eprintln!("warning: {w}");
    }
    let fields = [Field::Head, Field::Pressure, Field::Demand, Field::Flow, Field::Velocity, Field::TankVolume];
    let spec = Spec { units, delivery: Delivery::Record, slots: 4, event_mask: 0, ..Spec::new(&fields) };
    let (_, reader) = s.subscribe(spec)?;
    let m = s.model()?.clone();
    let nj = m.njuncs();
    let log = match commands {
        Some(t) => hm_core::command::parse_log(&m, t)?,
        None => vec![],
    };
    let mut next = 0;
    let (mut pmin, mut pmax, mut hmax, mut qmax, mut vmax) = (None, None, None, None, None);
    let (mut dmin, mut dmax) = (None, None);
    let nt = m.tanks.len();
    let mut tank: Vec<(Option<Ext>, Option<Ext>)> = vec![(None, None); nt];
    let (mut t0, mut t1, mut steps) = (0, 0, 0u64);
    loop {
        while next < log.len() && log[next].step == s.step_index() {
            s.apply(log[next].cmd, log[next].client)?;
            next += 1;
        }
        let Some(r) = s.step()? else { break };
        let snap = reader.try_next_owned().ok_or("no snapshot")?;
        if steps == 0 {
            t0 = r.t;
        }
        t1 = r.t;
        steps += 1;
        let col = |f: Field| snap.column_copy(snap.fields().iter().position(|&x| x == f).unwrap());
        let (h, p, d, q, v, tv) = (
            col(Field::Head),
            col(Field::Pressure),
            col(Field::Demand),
            col(Field::Flow),
            col(Field::Velocity),
            col(Field::TankVolume),
        );
        for (i, &x) in p[..nj].iter().enumerate() {
            upd(&mut pmin, x, i, r.t, false);
            upd(&mut pmax, x, i, r.t, true);
        }
        for (i, &x) in h.iter().enumerate() {
            upd(&mut hmax, x, i, r.t, true);
        }
        let total: f64 = d[..nj].iter().sum();
        upd(&mut dmin, total, 0, r.t, false);
        upd(&mut dmax, total, 0, r.t, true);
        for (k, &x) in q.iter().enumerate() {
            upd(&mut qmax, x.abs(), k, r.t, true);
        }
        for (k, &x) in v.iter().enumerate() {
            upd(&mut vmax, x, k, r.t, true);
        }
        for (j, &x) in tv.iter().enumerate() {
            upd(&mut tank[j].0, x, j, r.t, false);
            upd(&mut tank[j].1, x, j, r.t, true);
        }
    }
    let hash = s.run_hash()?;
    let sym = |q| symbol(q, units, &m);
    let unit_line = match units {
        Units::Metric(f) => format!("metric ({}, m, m3)", f.symbol()),
        Units::Model => format!("the model's ({}, {})", sym(Quantity::Flow), sym(Quantity::Pressure)),
        Units::Internal => "internal (cfs, ft, ft3)".into(),
    };
    let node = |i: usize| m.meta.node_ids[i].as_str();
    let link = |k: usize| m.meta.link_ids[k].as_str();
    let line = |label: &str, e: Option<Ext>, u: String, id: &dyn Fn(usize) -> String| match e {
        Some(e) => format!("  {label:<22} {:>14.4} {u:<6} at {} (t = {} s)\n", e.v, id(e.at), e.t),
        None => format!("  {label:<22} -\n"),
    };
    let mut o = format!(
        "{name}: {steps} steps, t = {t0}..{t1} s, run hash {:016x}, last code {}\nunits: {unit_line}\n",
        hash.run_hash, hash.last_code
    );
    let n = |i: usize| node(i).to_string();
    let l = |k: usize| link(k).to_string();
    let none = |_: usize| "all junctions".to_string();
    o += &line("pressure, min", pmin, sym(Quantity::Pressure), &n);
    o += &line("pressure, max", pmax, sym(Quantity::Pressure), &n);
    o += &line("head, max", hmax, sym(Quantity::Length), &n);
    o += &line("total demand, min", dmin, sym(Quantity::Flow), &none);
    o += &line("total demand, max", dmax, sym(Quantity::Flow), &none);
    o += &line("|flow|, max", qmax, sym(Quantity::Flow), &l);
    o += &line("velocity, max", vmax, sym(Quantity::Velocity), &l);
    for (j, (lo, hi)) in tank.iter().enumerate() {
        let id = node(m.tanks.node[j] as usize);
        let kind = if m.tanks.a[j] == 0.0 { "reservoir" } else { "tank" };
        if kind == "tank" {
            o += &line(&format!("{kind} {id} volume, min"), *lo, sym(Quantity::Volume), &n_from_tank(&m));
            o += &line(&format!("{kind} {id} volume, max"), *hi, sym(Quantity::Volume), &n_from_tank(&m));
        }
    }
    Ok(o)
}

fn n_from_tank(m: &hm_core::Model) -> impl Fn(usize) -> String + '_ {
    move |j| m.meta.node_ids[m.tanks.node[j] as usize].clone()
}
