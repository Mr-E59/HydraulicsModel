//! `hm summary` is metric by default (docs/INTEGRATION.md §5a) and offers
//! the model's and the internal units.

use hm_core::Mode;
use hm_stream::{MetricFlow, Units};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn first_number(text: &str, label: &str) -> f64 {
    let l = text.lines().find(|l| l.trim_start().starts_with(label)).unwrap();
    l[label.len() + 2..].split_whitespace().next().unwrap().parse().unwrap()
}

#[test]
fn summaries_are_metric_by_default() {
    let inp = std::fs::read(root().join("corpus/networks/Net1.inp")).unwrap();
    let s = |u| hm_cli::summary::summary(&inp, "net1", &[], None, Mode::D0, u).unwrap();
    let metric = s(Units::default());
    assert!(metric.contains("units: metric (L/s, m, m3)"), "{metric}");
    assert!(metric.contains("run hash 600a1407f72246f2"), "the manifest's run");
    assert!(metric.contains("pressure, min") && metric.contains(" m      at"), "{metric}");
    let model = s(Units::Model);
    assert!(model.contains("units: the model's (gpm, psi)"), "{model}");
    let internal = s(Units::Internal);
    let (pm, pu, pi) = (
        first_number(&metric, "pressure, min"),
        first_number(&model, "pressure, min"),
        first_number(&internal, "pressure, min"),
    );
    // the same pressure in m, psi and ft (printed to 4 decimals)
    assert!((pm - pi * 0.3048).abs() < 1e-3 && (pu - pi * 0.4333).abs() < 1e-3, "{pm} {pu} {pi}");
    let cmh = s(Units::Metric(MetricFlow::Cmh));
    let (qs, qh) = (first_number(&metric, "|flow|, max"), first_number(&cmh, "|flow|, max"));
    assert!((qh - qs / 28.317 * 101.94).abs() < 1e-2, "{qs} L/s vs {qh} m3/h");
}
