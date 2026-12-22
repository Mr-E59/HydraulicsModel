//! `hm model-dump`: the `open` and `openh` stages of the oracle's model
//! dump (docs/MODEL_DUMP.md), written from an imported [`Model`] and its
//! [`Prepared`] data.
//!
//! Values EPANET computes only later (`r`, `rc`, run-time times; pump
//! curve fits before `openh`) are 0, and a tank's `v` is its `v0`.

use hm_core::model::*;
use hm_core::{Prepared, State};
use serde_json::{Map, Value, json};

fn hex(v: f64) -> Value {
    Value::String(format!("{:016x}", v.to_bits()))
}
fn hexes(v: &[f64]) -> Value {
    Value::Array(v.iter().map(|&x| hex(x)).collect())
}
fn ints<T: Copy + Into<i64>>(v: &[T]) -> Value {
    Value::Array(v.iter().map(|&x| json!(x.into())).collect())
}
fn codes<T: Copy>(v: &[T], f: impl Fn(T) -> i64) -> Value {
    Value::Array(v.iter().map(|&x| json!(f(x))).collect())
}
fn idx1(v: &[u32]) -> Value {
    codes(v, |x| x as i64 + 1)
}
fn opt1(v: &[Option<u32>]) -> Value {
    codes(v, |x: Option<u32>| x.map(|i| i as i64 + 1).unwrap_or(0))
}
fn zeros(n: usize) -> Value {
    Value::Array(vec![hex(0.0); n])
}
fn strs(v: &[String]) -> Value {
    json!(v)
}

/// The `open` stage of `m` as a JSON object.
pub fn open_stage(m: &Model) -> Value {
    network_stage(m, "open", None, None)
}

/// The `openh` stage: the network after `EN_openH` (pump curve fits, curve
/// types) plus the sparse structures and adjacency lists.
pub fn openh_stage(m: &Model, p: &Prepared) -> Value {
    with_sparse(network_stage(m, "openh", Some(p), None), m, p)
}

/// The `inith` stage: after `EN_initH` (link resistance, initial state).
pub fn inith_stage(m: &Model, p: &Prepared, st: &State) -> Value {
    let mut v = with_sparse(network_stage(m, "inith", Some(p), Some(st)), m, p);
    let o = v.as_object_mut().unwrap();
    let mut s = json!({
        "node_head": hexes(&st.node_head), "node_demand": hexes(&st.node_demand),
        "demand_flow": hexes(&st.demand_flow), "emitter_flow": hexes(&st.emitter_flow),
        "leakage_flow": hexes(&st.leakage_flow), "link_flow": hexes(&st.link_flow),
        "link_setting": hexes(&st.link_setting),
        "link_status": codes(&st.link_status, |x: Status| x.code() as i64),
        "old_status": codes(&st.old_status, |x: Status| x.code() as i64),
        "has_leakage": p.leakage.is_some() as i64,
    });
    if let (Some((cfa, cva)), Some((qfa, qva))) = (&p.leakage, &st.leak_q) {
        let so = s.as_object_mut().unwrap();
        so.insert("leak_cfa".into(), hexes(cfa));
        so.insert("leak_cva".into(), hexes(cva));
        so.insert("leak_qfa".into(), hexes(qfa));
        so.insert("leak_qva".into(), hexes(qva));
    }
    o.insert("state".into(), s);
    v
}

fn with_sparse(mut v: Value, m: &Model, p: &Prepared) -> Value {
    let s = &p.sparse;
    let tail = |v: &[u32]| ints(&v[1..]);
    let nj = m.njuncs();
    let nnz = s.xlnz[nj + 1] as usize - 1;
    let o = v.as_object_mut().unwrap();
    o.insert(
        "sparse".into(),
        json!({
            "ncoeffs": s.ncoeffs, "order": tail(&s.order), "row": tail(&s.row), "ndx": tail(&s.ndx),
            "xlnz": ints(&s.xlnz[1..=nj + 1]), "nzsub": ints(&s.nzsub[1..=nnz]), "lnz": ints(&s.lnz[1..=nnz]),
        }),
    );
    let a = &p.adjacency;
    o.insert("adjacency".into(), json!({ "start": ints(&a.start), "node": ints(&a.node), "link": ints(&a.link) }));
    v
}

fn network_stage(m: &Model, stage: &str, prep: Option<&Prepared>, state: Option<&State>) -> Value {
    let (nn, nl) = (m.nodes.len(), m.links.len());
    let nodes = &m.nodes;
    let links = &m.links;
    let t = &m.tanks;
    let p = &m.pumps;
    let c = &m.controls;
    let h = &m.hyd;
    let q = &m.qual;
    let mut st = Map::new();
    st.insert("stage".into(), json!(stage));
    st.insert(
        "counts".into(),
        json!({
            "nodes": nn, "tanks": t.len(), "junctions": m.njuncs(), "links": nl,
            "pipes": links.kind.iter().filter(|k| **k <= LinkType::Pipe).count(),
            "pumps": p.link.len(), "valves": m.valves.link.len(), "controls": c.link.len(),
            "rules": m.rules.len(), "patterns": m.patterns.len() - 1, "curves": m.curves.len(),
        }),
    );
    st.insert(
        "nodes".into(),
        json!({
            "id": strs(&m.meta.node_ids),
            "type": codes(&nodes.kind, |k: NodeType| k.code() as i64),
            "el": hexes(&nodes.el),
            "x": hexes(&m.meta.node_x),
            "y": hexes(&m.meta.node_y),
            "c0": hexes(&nodes.c0),
            "ke": hexes(&nodes.ke),
            "tag": strs(&m.meta.node_tags),
            "demand_start": ints(&nodes.demand_start),
            "demand_base": hexes(&nodes.demand_base),
            "demand_pat": ints(&nodes.demand_pat),
            "demand_name": strs(&m.meta.demand_names),
            "source_type": codes(&nodes.source, |s: Option<Source>| s.map(|s| s.kind.code() as i64).unwrap_or(-1)),
            "source_c0": Value::Array(nodes.source.iter().map(|s| hex(s.map(|s| s.c0).unwrap_or(0.0))).collect()),
            "source_pat": codes(&nodes.source, |s: Option<Source>| s.map(|s| s.pat as i64).unwrap_or(0)),
        }),
    );
    st.insert(
        "links".into(),
        json!({
            "id": strs(&m.meta.link_ids),
            "type": codes(&links.kind, |k: LinkType| k.code() as i64),
            "n1": idx1(&links.n1), "n2": idx1(&links.n2),
            "diam": hexes(&links.diam), "len": hexes(&links.len), "kc": hexes(&links.kc), "km": hexes(&links.km),
            "kb": hexes(&links.kb), "kw": hexes(&links.kw),
            "r": if state.is_some() { hexes(&prep.unwrap().link_r) } else { zeros(nl) }, "rc": zeros(nl),
            "leak_area": hexes(&links.leak_area), "leak_expan": hexes(&links.leak_expan),
            "init_status": codes(&links.init_status, |s: Status| s.code() as i64),
            "init_setting": hexes(&links.init_setting),
            "tag": strs(&m.meta.link_tags),
        }),
    );
    st.insert(
        "tanks".into(),
        json!({
            "node": idx1(&t.node), "a": hexes(&t.a), "hmin": hexes(&t.hmin), "hmax": hexes(&t.hmax),
            "h0": hexes(&t.h0), "vmin": hexes(&t.vmin), "vmax": hexes(&t.vmax), "v0": hexes(&t.v0),
            "kb": hexes(&t.kb), "v": hexes(state.map(|s| &s.tank_v).unwrap_or(&t.v0)), "pat": ints(&t.pat), "vcurve": opt1(&t.vcurve),
            "mix_model": codes(&t.mix_model, |k: MixModel| k.code() as i64), "v1frac": hexes(&t.v1frac),
            "can_overflow": codes(&t.can_overflow, |b: bool| b as i64),
        }),
    );
    let np = p.link.len();
    let (ptype, q0, qmax, hmax, h0, r, n) = match prep {
        Some(pp) => {
            let pf = &pp.pumps;
            (
                codes(&pf.ptype, |k: PumpType| k.code() as i64),
                hexes(&pf.q0),
                hexes(&pf.qmax),
                hexes(&pf.hmax),
                hexes(&pf.h0),
                hexes(&pf.r),
                hexes(&pf.n),
            )
        }
        None => (
            codes(&p.ptype, |k: PumpType| k.code() as i64),
            zeros(np),
            zeros(np),
            zeros(np),
            zeros(np),
            zeros(np),
            zeros(np),
        ),
    };
    st.insert(
        "pumps".into(),
        json!({
            "link": idx1(&p.link), "ptype": ptype,
            "q0": q0, "qmax": qmax, "hmax": hmax, "h0": h0, "r": r, "n": n,
            "hcurve": opt1(&p.hcurve), "ecurve": opt1(&p.ecurve), "upat": ints(&p.upat), "epat": ints(&p.epat),
            "ecost": hexes(&p.ecost),
        }),
    );
    st.insert("valves".into(), json!({ "link": idx1(&m.valves.link), "curve": opt1(&m.valves.curve) }));
    st.insert(
        "patterns".into(),
        Value::Array(
            m.patterns
                .iter()
                .zip(&m.meta.pattern_ids)
                .skip(1)
                .map(|(pt, id)| json!({ "id": id, "f": hexes(&pt.f) }))
                .collect(),
        ),
    );
    st.insert(
        "curves".into(),
        Value::Array(
            m.curves
                .iter()
                .zip(&m.meta.curve_ids)
                .enumerate()
                .map(|(i, (cv, id))| {
                    let kind = prep.map(|pp| pp.curve_kind[i]).unwrap_or(cv.kind);
                    json!({ "id": id, "type": kind.code(), "x": hexes(&cv.x), "y": hexes(&cv.y) })
                })
                .collect(),
        ),
    );
    st.insert(
        "controls".into(),
        json!({
            "link": idx1(&c.link), "node": opt1(&c.node), "time": ints(&c.time), "grade": hexes(&c.grade),
            "setting": hexes(&c.setting), "status": codes(&c.status, |s: Status| s.code() as i64),
            "type": codes(&c.kind, |k: ControlType| k.code() as i64), "enabled": codes(&c.enabled, |b: bool| b as i64),
        }),
    );
    let act = |a: &[Action]| -> Value {
        Value::Array(
            a.iter().map(|a| json!({ "link": a.link, "status": a.status, "setting": hex(a.setting) })).collect(),
        )
    };
    st.insert(
        "rules".into(),
        Value::Array(
            m.rules
                .iter()
                .map(|r| {
                    json!({
                        "label": r.label, "priority": hex(r.priority), "enabled": r.enabled as i64,
                        "premises": Value::Array(r.premises.iter().map(|p| json!({
                            "logop": p.logop, "object": p.object, "index": p.index, "variable": p.variable,
                            "relop": p.relop, "status": p.status, "value": hex(p.value),
                        })).collect()),
                        "then": act(&r.then_actions), "else": act(&r.else_actions),
                    })
                })
                .collect(),
        ),
    );
    let tm = &m.times;
    st.insert(
        "times".into(),
        json!({
            "tstart": tm.tstart, "hstep": tm.hstep, "pstep": tm.pstep, "pstart": tm.pstart, "rstep": tm.rstep,
            "rstart": tm.rstart, "rtime": state.map(|s| s.rtime).unwrap_or(0), "htime": 0, "hydstep": 0, "qstep": tm.qstep, "qtime": 0,
            "rulestep": tm.rulestep, "dur": tm.dur,
        }),
    );
    st.insert(
        "hydraul".into(),
        json!({
            "htol": hex(h.htol), "qtol": hex(h.qtol), "rqtol": hex(h.rqtol), "hexp": hex(h.hexp), "qexp": hex(h.qexp),
            "pexp": hex(h.pexp), "pmin": hex(h.pmin), "preq": hex(h.preq), "dmult": hex(h.dmult), "hacc": hex(h.hacc),
            "flow_change_limit": hex(h.flow_change_limit), "head_error_limit": hex(h.head_error_limit),
            "damp_limit": hex(h.damp_limit), "viscos": hex(h.viscos), "spgrav": hex(h.spgrav), "epump": hex(h.epump),
            "ecost": hex(h.ecost), "dcost": hex(h.dcost), "def_pat": h.def_pat, "epat": h.epat,
            "demand_model": h.demand_model.code(), "formflag": h.formflag.code(), "emit_back_flag": h.emit_back_flag,
            "max_iter": h.max_iter, "extra_iter": h.extra_iter, "check_freq": h.check_freq, "max_check": h.max_check,
        }),
    );
    st.insert(
        "quality".into(),
        json!({
            "qualflag": q.qualflag.code(), "trace_node": q.trace_node.map(|t| t as i64 + 1).unwrap_or(0),
            "chem_name": q.chem_name, "chem_units": q.chem_units, "ctol": hex(q.ctol), "diffus": hex(q.diffus),
            "rfactor": hex(q.rfactor), "bulk_order": hex(q.bulk_order), "wall_order": hex(q.wall_order),
            "tank_order": hex(q.tank_order), "kbulk": hex(q.kbulk), "kwall": hex(q.kwall), "climit": hex(q.climit),
        }),
    );
    st.insert("report".into(), json!({ "statflag": m.report_status }));
    let u = &m.units;
    st.insert(
        "units".into(),
        json!({ "unitsflag": u.system.code(), "flowflag": u.flow.code(), "pressflag": u.pressure.code(), "ucf": hexes(&u.ucf) }),
    );
    Value::Object(st)
}

/// First difference between two JSON values, as a path and both values
/// (hex floats decoded for reading).
pub fn first_difference(a: &Value, b: &Value, path: &str) -> Option<String> {
    let show = |v: &Value| -> String {
        if let Value::String(s) = v
            && s.len() == 16
            && let Ok(bits) = u64::from_str_radix(s, 16)
        {
            return format!("{s} ({:e})", f64::from_bits(bits));
        }
        let t = v.to_string();
        if t.len() > 80 { format!("{}...", &t[..80]) } else { t }
    };
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in x {
                match y.get(k) {
                    None => return Some(format!("{path}.{k}: missing in the second")),
                    Some(w) => {
                        if let Some(d) = first_difference(v, w, &format!("{path}.{k}")) {
                            return Some(d);
                        }
                    }
                }
            }
            y.keys().find(|k| !x.contains_key(*k)).map(|k| format!("{path}.{k}: missing in the first"))
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (v, w)) in x.iter().zip(y).enumerate() {
                if let Some(d) = first_difference(v, w, &format!("{path}[{i}]")) {
                    return Some(d);
                }
            }
            (x.len() != y.len()).then(|| format!("{path}: length {} vs {}", x.len(), y.len()))
        }
        _ => (a != b).then(|| format!("{path}: {} vs {}", show(a), show(b))),
    }
}

/// Header fields of a model dump.
#[derive(Clone, Debug, Default)]
pub struct ModelDumpInfo {
    /// Case name.
    pub case: String,
    /// Input path as given.
    pub input: String,
    /// SHA-256 of the input.
    pub input_sha256: String,
    /// `--set` overrides (key, raw value text).
    pub settings: Vec<(String, String)>,
    /// Determinism mode name.
    pub mode: String,
}

/// The whole model dump: header, the `open` stage (if the input opened),
/// the `openh` stage (if hydraulics opened) and the codes.
pub fn model_dump(opened: &crate::engine::Opened, info: &ModelDumpInfo) -> Value {
    let settings: Map<String, Value> = info
        .settings
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::from_str(v).unwrap_or(Value::String(v.clone()))))
        .collect();
    let mut stages: Vec<Value> = opened.model.iter().map(open_stage).collect();
    if let (Some(m), Some(p)) = (&opened.model, &opened.prepared) {
        stages.push(openh_stage(m, p));
        stages.push(inith_stage(m, p, &State::init(m, p)));
    }
    json!({
        "format": "epanet-oracle-model",
        "format_version": 1,
        "case": info.case,
        "input": info.input,
        "input_sha256": info.input_sha256,
        "settings": settings,
        "epanet_commit": hm_core::EPANET_COMMIT,
        "variant": "hm",
        "mode": info.mode,
        "build": {
            "cc": env!("HM_RUSTC_VERSION"),
            "cflags": format!("hm {}", env!("CARGO_PKG_VERSION")),
            "glibc": crate::platform::glibc_version(),
        },
        "open_error": opened.codes.open_error,
        "setting_error": opened.codes.setting_error,
        "stages": stages,
        "openh_error": opened.codes.openh_error,
        "inith_error": 0,
    })
}
