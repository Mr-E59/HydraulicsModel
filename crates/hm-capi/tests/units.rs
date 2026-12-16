//! M12 unit gates (docs/INTEGRATION.md §5a, §10):
//!
//! - `model` values equal the toolkit's `EN_getnodevalue` /
//!   `EN_getlinkvalue` (`epanet-oracle --values`) bit for bit, every step;
//! - `metric` values equal `internal × EPANET's constant` bit for bit, on
//!   US-unit and SI-unit cases, with L/s and another SI flow unit;
//! - commands given in metric are logged in model units, and the log
//!   replays bit for bit through `hm replay`'s engine path and through the
//!   oracle's `EN_set*` calls;
//! - the catalog and the session default to metric and say so.

use hm_capi::session::Session;
use hm_core::Mode;
use hm_core::model::{LinkType, MISSING};
use hm_stream::units::{MetricFlow, Quantity, Units, command_convert, consts, metric_factor, setting_quantity};
use hm_stream::{Delivery, Field, Spec};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn case(name: &str) -> Value {
    let cases: Value = serde_json::from_slice(&std::fs::read(root().join("corpus/cases.json")).unwrap()).unwrap();
    cases["cases"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap().clone()
}

fn manifest(name: &str) -> Value {
    let m: Value = serde_json::from_slice(&std::fs::read(root().join("results/manifest.json")).unwrap()).unwrap();
    m["cases"].as_array().unwrap().iter().find(|c| c["case"] == name).unwrap().clone()
}

fn open(c: &Value, units: Units) -> Session {
    let inp = std::fs::read(root().join("corpus").join(c["inp"].as_str().unwrap())).unwrap();
    let sets: Vec<String> = c["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().into()).collect();
    let sets: Vec<&str> = sets.iter().map(String::as_str).collect();
    let mut s = Session::open(&inp, &sets, Mode::D0, true).unwrap();
    s.set_units(units);
    s
}

/// The case's command log lines (step, rest), if any.
fn commands(c: &Value) -> Vec<(u64, String)> {
    let Some(f) = c["commands"].as_str() else { return vec![] };
    std::fs::read_to_string(root().join("corpus").join(f))
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let t: Vec<&str> = l.splitn(4, ' ').collect();
            (t[0].parse().unwrap(), t[3].to_string())
        })
        .collect()
}

/// Run a session to the end, reading every snapshot of each spec; apply
/// `cmds` (session units) at their steps. Returns per-spec, per-step,
/// per-field values.
fn run(s: &mut Session, specs: Vec<Spec>, cmds: &[(u64, String)]) -> Vec<Vec<Vec<Vec<f64>>>> {
    let readers: Vec<_> = specs.into_iter().map(|sp| s.subscribe(sp).unwrap().1).collect();
    let mut got = vec![vec![]; readers.len()];
    let mut next = 0;
    loop {
        while next < cmds.len() && cmds[next].0 == s.step_index() {
            s.apply_text(&cmds[next].1, 1).unwrap();
            next += 1;
        }
        if s.step().unwrap().is_none() {
            break;
        }
        for (r, g) in readers.iter().zip(got.iter_mut()) {
            let snap = r.try_next_owned().expect("a snapshot every step");
            g.push((0..snap.fields().len()).map(|i| snap.column_copy(i)).collect());
        }
    }
    got
}

const MODEL_FIELDS: [Field; 12] = [
    Field::Head,
    Field::Pressure,
    Field::Demand,
    Field::DemandFull,
    Field::DemandDelivered,
    Field::EmitterFlow,
    Field::LeakageFlow,
    Field::TankVolume,
    Field::Flow,
    Field::Velocity,
    Field::Headloss,
    Field::Setting,
];

fn spec(fields: &[Field], units: Units) -> Spec {
    Spec { units, delivery: Delivery::Record, slots: 4, event_mask: 0, ..Spec::new(fields) }
}

#[test]
fn model_units_equal_the_toolkits_getters() {
    let r = root();
    let oracle = r.join("oracle/build/epanet-oracle");
    assert!(oracle.exists(), "run tools/setup.sh");
    let mut compared = 0usize;
    for name in [
        "net1",
        "coverage_dw",
        "coverage",
        "feat_valves_all",
        "feat_pumps_energy",
        "net1_commands",
        "coverage_dw_commands",
    ] {
        let c = case(name);
        // the oracle's EN_get* values
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.values"));
        let mut cmd = Command::new(&oracle);
        cmd.current_dir(&r)
            .args(["--inp", &format!("corpus/{}", c["inp"].as_str().unwrap()), "--out"])
            .arg(out.with_extension("eor"))
            .arg("--values")
            .arg(&out);
        for s in c["set"].as_array().unwrap() {
            cmd.args(["--set", s.as_str().unwrap()]);
        }
        if let Some(f) = c["commands"].as_str() {
            cmd.args(["--commands", &format!("corpus/{f}")]);
        }
        assert!(cmd.output().unwrap().status.success(), "{name}: oracle");
        let bytes = std::fs::read(&out).unwrap();
        let want: Vec<u64> = bytes.chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect();
        // hm, model units (commands in model units, as logged)
        let mut s = open(&c, Units::Model);
        let got = run(&mut s, vec![spec(&MODEL_FIELDS, Units::Model)], &commands(&c));
        let flat: Vec<u64> = got[0].iter().flatten().flatten().map(|x| x.to_bits()).collect();
        assert_eq!(flat.len(), want.len(), "{name}: value count");
        if let Some(i) = flat.iter().zip(&want).position(|(a, b)| a != b) {
            panic!(
                "{name}: model value {i} differs: hm {} vs EN_get* {}",
                f64::from_bits(flat[i]),
                f64::from_bits(want[i])
            );
        }
        compared += flat.len();
    }
    eprintln!("{compared} values equal to EN_get*");
}

#[test]
fn metric_is_internal_times_epanets_constant() {
    let fields: Vec<Field> = [
        Field::Head,
        Field::Pressure,
        Field::Demand,
        Field::DemandFull,
        Field::DemandDelivered,
        Field::EmitterFlow,
        Field::LeakageFlow,
        Field::TankVolume,
        Field::Flow,
        Field::Velocity,
        Field::Headloss,
        Field::UnitHeadloss,
        Field::Setting,
        Field::Status,
        Field::EnergyPower,
    ]
    .to_vec();
    let mut checked = 0usize;
    // US (Net1: GPM, H-W) and SI (coverage_dw: LPS, D-W, every valve type)
    for (name, flow) in [
        ("net1", MetricFlow::Lps),
        ("coverage_dw", MetricFlow::Lps),
        ("coverage_dw", MetricFlow::Cmh),
        ("feat_valves_all", MetricFlow::Mld),
    ] {
        let c = case(name);
        let mut s = open(&c, Units::Model);
        let got = run(&mut s, vec![spec(&fields, Units::Internal), spec(&fields, Units::Metric(flow))], &[]);
        let m = s.model().unwrap();
        for (step, (int, met)) in got[0].iter().zip(&got[1]).enumerate() {
            for (j, f) in fields.iter().enumerate() {
                for (k, (&a, &b)) in int[j].iter().zip(&met[j]).enumerate() {
                    let q = match f {
                        Field::Setting | Field::UnitHeadloss => hm_stream::field::quantity(*f, m, k),
                        f => hm_stream::field::quantity(*f, m, 0),
                    };
                    let want = if *f == Field::Setting && a == MISSING { a } else { a * metric_factor(q, flow) };
                    assert_eq!(b.to_bits(), want.to_bits(), "{name} {flow:?}: step {step}, {} [{k}]", f.name());
                    checked += 1;
                }
            }
        }
        // spot checks of the factors themselves
        assert_eq!(metric_factor(Quantity::Length, flow), consts::M_PER_FT);
        assert_eq!(metric_factor(Quantity::Volume, flow), consts::M3_PER_FT3);
        if let Some(k) = (0..m.links.len()).find(|&k| m.links.kind[k] == LinkType::Fcv) {
            assert_eq!(setting_quantity(m, k), Quantity::Flow);
        }
    }
    eprintln!("{checked} metric values = internal × constant");
}

#[test]
fn metric_commands_are_logged_in_model_units_and_replay() {
    let r = root();
    let oracle = r.join("oracle/build/epanet-oracle");
    let mut cases = 0;
    for name in ["net1_commands", "coverage_dw_commands", "feat_valves_all_commands", "feat_pumps_energy_commands"] {
        let c = case(name);
        // the corpus log (model units) as metric command lines
        let probe = open(&c, Units::Model);
        let sim = probe.simulation().unwrap();
        let libm = hm_core::simulation::libm_for(Mode::D0);
        let m = sim.model();
        let text = std::fs::read_to_string(r.join("corpus").join(c["commands"].as_str().unwrap())).unwrap();
        let log = hm_core::command::parse_log(m, &text).unwrap();
        let metric: Vec<(u64, String)> = log
            .iter()
            .map(|rec| {
                let cmd = command_convert(rec.cmd, Units::Model, Units::default(), m, &sim.prepared().curve_kind, libm);
                let line = hm_core::command::format_record(m, &hm_core::CommandRecord { cmd, ..*rec });
                (rec.step, line.splitn(4, ' ').nth(3).unwrap().to_string())
            })
            .collect();
        drop(probe);
        // a metric session applies them
        let mut s = open(&c, Units::default());
        assert_eq!(s.units(), Units::Metric(MetricFlow::Lps), "metric is the default");
        run(&mut s, vec![], &metric);
        let hash = s.run_hash().unwrap();
        let logged = s.command_log_text().unwrap();
        // logged in model units: within rounding of the corpus values (the
        // session logs applied commands only: the manifest's code-0 ones)
        let back = hm_core::command::parse_log(s.model().unwrap(), &logged).unwrap();
        let codes = manifest(name)["command_codes"].as_array().unwrap().clone();
        let applied: Vec<_> = log.iter().zip(&codes).filter(|(_, c)| c.as_i64() == Some(0)).map(|(r, _)| r).collect();
        assert_eq!(back.len(), applied.len(), "{name}: applied commands");
        for (a, b) in back.iter().zip(applied) {
            assert_eq!(a.cmd.keyword(), b.cmd.keyword());
            let (va, vb) = (value(&a.cmd), value(&b.cmd));
            assert!((va - vb).abs() <= 1e-9 * vb.abs().max(1.0), "{name}: logged {va}, model value {vb}");
        }
        // hm replay's engine path
        let inp = std::fs::read(r.join("corpus").join(c["inp"].as_str().unwrap())).unwrap();
        let settings: Vec<(String, String)> = c["set"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| hm_run::engine::parse_setting(x.as_str().unwrap()).unwrap())
            .collect();
        let mut src = hm_run::engine::open(&inp, &settings, Mode::D0).unwrap();
        src.set_commands(&logged).unwrap();
        let o = hm_run::dump::DumpOptions { to_step: -1, mode: "D0".into(), ..Default::default() };
        let end = hm_run::dump::write_dump(src.as_mut(), &o, std::io::sink()).unwrap();
        assert_eq!(
            (end.n_steps, end.run_hash),
            (hash.step, hash.run_hash),
            "{name}: hm replay of the metric session's log"
        );
        // the oracle's EN_set* replay
        let lf = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.metric.cmd"));
        std::fs::write(&lf, &logged).unwrap();
        let mut cmd = Command::new(&oracle);
        cmd.current_dir(&r)
            .args(["--inp", &format!("corpus/{}", c["inp"].as_str().unwrap()), "--out"])
            .arg(lf.with_extension("eor"))
            .arg("--commands")
            .arg(&lf);
        for x in c["set"].as_array().unwrap() {
            cmd.args(["--set", x.as_str().unwrap()]);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
        let line = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            line.contains(&format!("{} steps, run hash {:016x}", hash.step, hash.run_hash)),
            "{name}: the oracle gives {line}"
        );
        // the original model-unit run, for comparison
        assert_eq!(manifest(name)["steps"].as_u64().unwrap() as u32, hash.step, "{name}: same timeline");
        cases += 1;
    }
    assert_eq!(cases, 4);
}

fn value(c: &hm_core::Command) -> f64 {
    use hm_core::Command as C;
    match *c {
        C::LinkStatus { value, .. }
        | C::LinkSetting { value, .. }
        | C::BaseDemand { value, .. }
        | C::TankLevel { value, .. }
        | C::Emitter { value, .. }
        | C::PatternValue { value, .. } => value,
        C::DemandPattern { pattern, .. } => pattern as f64,
        C::CurveValue { x, y, .. } => x + y,
    }
}

#[test]
fn catalog_and_session_default_to_metric() {
    let c = case("coverage_dw");
    let s = open(&c, Units::default());
    let m = s.model().unwrap();
    let spec = hm_stream::spec::spec_from_json(m, "", s.units()).unwrap();
    assert_eq!(spec.units, Units::Metric(MetricFlow::Lps));
    let cat = hm_stream::encode::catalog(m, &spec).unwrap();
    let md = cat[0].1.schema().metadata().clone();
    assert_eq!(md["units"], "metric (L/s)");
    for want in ["head:m", "pressure:m", "flow:L/s", "tank_volume:m3", "velocity:m/s", "demand:L/s"] {
        assert!(md["field_units"].split(';').any(|x| x == want), "{want} in {}", md["field_units"]);
    }
    let cmh = hm_stream::spec::spec_from_json(m, r#"{"flow_units": "CMH"}"#, s.units()).unwrap();
    assert_eq!(cmh.units, Units::Metric(MetricFlow::Cmh));
    let model = hm_stream::spec::spec_from_json(m, r#"{"units": "model"}"#, s.units()).unwrap();
    let cat = hm_stream::encode::catalog(m, &model).unwrap();
    // the model's own units: this network gives pressure in kPa
    assert!(cat[0].1.schema().metadata()["field_units"].split(';').any(|x| x == "pressure:kPa"));
    assert!(hm_stream::spec::spec_from_json(m, r#"{"units": "model", "flow_units": "CMH"}"#, s.units()).is_err());
}
