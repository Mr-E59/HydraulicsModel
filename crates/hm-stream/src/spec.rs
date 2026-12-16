//! Subscription specs as JSON control messages (docs/INTEGRATION.md §4,
//! docs/BINDINGS.md):
//!
//! ```json
//! {"fields": ["head", "flow"],       // or "all"; names: crate::Field
//!  "nodes": "all",                    // or ["J1", 3, ...]: IDs or 0-based indices
//!  "links": ["P1"],
//!  "units": "metric",                 // or "model", "internal"; default: the session's
//!  "flow_units": "LPS",               // metric only: LPS, LPM, MLD, CMH, CMD or CMS
//!  "delivery": "record",              // or "display"
//!  "slots": 8,
//!  "rate": {"every_steps": 1},        // or {"every_seconds": 3600}, {"per_second": 30}
//!  "phase": "solved",                 // or "advanced"
//!  "events": true,                    // false, true (the default kinds) or a bit mask
//!  "max_events": 256}
//! ```
//!
//! Every key is optional; the defaults are [`Spec::new`]'s with all
//! fields. Shared by the C API, the Python package and the WASM build.

use crate::events::DEFAULT_EVENT_MASK;
use crate::{Delivery, Field, Rate, Selection, Spec, Units};
use hm_core::{Model, StepPhase};
use serde_json::Value;

fn selection(v: &Value, ids: &[String], what: &str) -> Result<Selection, String> {
    match v {
        Value::Null => Ok(Selection::All),
        Value::String(s) if s == "all" => Ok(Selection::All),
        Value::Array(a) => a
            .iter()
            .map(|x| match x {
                Value::String(id) => ids
                    .iter()
                    .position(|i| i == id)
                    .map(|i| i as u32)
                    .ok_or_else(|| format!("{what} {id:?}: no such ID")),
                Value::Number(n) => n
                    .as_u64()
                    .filter(|&i| (i as usize) < ids.len())
                    .map(|i| i as u32)
                    .ok_or_else(|| format!("{what} index {n} out of range")),
                _ => Err(format!("{what}: IDs or indices expected")),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Selection::Some),
        _ => Err(format!("{what}: \"all\" or a list expected")),
    }
}

/// Parse a JSON spec for a run of `m`. Without `units`, the spec takes
/// `default_units` (a session's: metric unless the session chose others).
pub fn spec_from_json(m: &Model, json: &str, default_units: Units) -> Result<Spec, String> {
    let v: Value = if json.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_str(json).map_err(|e| format!("subscription spec: {e}"))?
    };
    let o = v.as_object().ok_or("subscription spec: a JSON object expected")?;
    for k in o.keys() {
        if ![
            "fields",
            "nodes",
            "links",
            "units",
            "flow_units",
            "delivery",
            "slots",
            "rate",
            "phase",
            "events",
            "max_events",
        ]
        .contains(&k.as_str())
        {
            return Err(format!("subscription spec: unknown key {k:?}"));
        }
    }
    let fields = match o.get("fields") {
        None => Field::ALL.to_vec(),
        Some(Value::String(s)) if s == "all" => Field::ALL.to_vec(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| x.as_str().and_then(Field::from_name).ok_or_else(|| format!("unknown field {x}")))
            .collect::<Result<_, _>>()?,
        Some(x) => return Err(format!("fields: {x} is not a list")),
    };
    let mut spec = Spec::new(&fields);
    spec.nodes = selection(o.get("nodes").unwrap_or(&Value::Null), &m.meta.node_ids, "node")?;
    spec.links = selection(o.get("links").unwrap_or(&Value::Null), &m.meta.link_ids, "link")?;
    let flow = match o.get("flow_units") {
        None | Some(Value::Null) => None,
        Some(f) => Some(f.as_str().ok_or("flow_units: a string expected")?),
    };
    spec.units = match o.get("units") {
        None | Some(Value::Null) => match (default_units, flow) {
            (Units::Metric(_), Some(f)) => Units::parse("metric", Some(f))?,
            (u, None) => u,
            (_, Some(_)) => return Err("flow_units apply to the metric system only".into()),
        },
        Some(u) => Units::parse(u.as_str().ok_or("units: a string expected")?, flow)?,
    };
    if let Some(d) = o.get("delivery") {
        spec.delivery = match d.as_str() {
            Some("record") => Delivery::Record,
            Some("display") => Delivery::Display,
            _ => return Err(format!("delivery: {d}")),
        };
    }
    if let Some(n) = o.get("slots") {
        spec.slots = n.as_u64().ok_or("slots: a number expected")? as usize;
    }
    if let Some(r) = o.get("rate") {
        let r = r.as_object().ok_or("rate: an object expected")?;
        spec.rate = match (r.get("every_steps"), r.get("every_seconds"), r.get("per_second")) {
            (Some(n), None, None) => Rate::EverySteps(n.as_u64().ok_or("every_steps: a number")?),
            (None, Some(s), None) => Rate::EverySeconds(s.as_i64().ok_or("every_seconds: a number")?),
            (None, None, Some(f)) => Rate::MaxPerSecond(f.as_f64().ok_or("per_second: a number")?),
            _ => return Err("rate: one of every_steps, every_seconds, per_second".into()),
        };
    }
    if let Some(p) = o.get("phase") {
        spec.phase = match p.as_str() {
            Some("solved") => StepPhase::Solved,
            Some("advanced") => StepPhase::Advanced,
            _ => return Err(format!("phase: {p}")),
        };
    }
    if let Some(e) = o.get("events") {
        spec.event_mask = match e {
            Value::Bool(true) => DEFAULT_EVENT_MASK,
            Value::Bool(false) => 0,
            Value::Number(n) => n.as_u64().and_then(|x| u32::try_from(x).ok()).ok_or("events: a 32-bit mask")?,
            _ => return Err(format!("events: {e}")),
        };
    }
    if let Some(n) = o.get("max_events") {
        spec.max_events = n.as_u64().ok_or("max_events: a number expected")? as usize;
    }
    Ok(spec)
}
