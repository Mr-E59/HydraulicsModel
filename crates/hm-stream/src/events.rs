//! Run events as rows of the `events` stream (docs/INTEGRATION.md §5).

use crate::ring::EventRow;
use hm_core::solver::{Event, Warning};

/// Event kind codes and names (the catalog's dictionary).
pub const EVENT_KINDS: [(u8, &str); 15] = [
    (1, "control_action"),
    (2, "rule_action"),
    (3, "status_change"),
    (4, "trials_start"),
    (5, "trial"),
    (6, "bad_valve"),
    (7, "hyd_balance"),
    (8, "hyd_stat"),
    (9, "hyd_error"),
    (10, "disconnected"),
    (11, "warning_unstable"),
    (12, "warning_negative_pressures"),
    (13, "warning_valve"),
    (14, "warning_pump"),
    (15, "warning_unbalanced"),
];

/// Kind code of `WarningsEnd` and `FlowBalance`, which carry no data.
pub const KIND_OTHER: u8 = 0;

/// Bit mask of the kinds a subscription receives by default: actions,
/// status changes, errors and warnings (not the per-trial records).
pub const DEFAULT_EVENT_MASK: u32 = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 6) | (1 << 9) | (1 << 10) | (0b11111 << 11);

/// The row of an event at time `t`; `None` for events with no data.
pub fn event_row(t: i64, e: &Event) -> Option<EventRow> {
    let r = |kind: u8, element: i64, old: f64, new: f64, detail: i64| EventRow {
        t,
        kind,
        element: element as i32,
        old,
        new,
        detail: detail as i32,
    };
    Some(match *e {
        Event::ControlAction { link, control } => r(1, link as i64, 0.0, 0.0, control as i64),
        Event::RuleAction { link, rule } => r(2, link as i64, 0.0, 0.0, rule as i64),
        Event::StatChange { link, old, new } => r(3, link as i64, old.code() as f64, new.code() as f64, 0),
        Event::TrialsStart => r(4, -1, 0.0, 0.0, 0),
        Event::Trial { iter, relerr } => r(5, -1, 0.0, relerr, iter as i64),
        Event::BadValve { link } => r(6, link as i64, 0.0, 0.0, 0),
        Event::HydBalance { max_flow_change, max_flow_link, max_head_error, max_head_link, .. } => {
            r(7, max_flow_link as i64 - 1, max_flow_change, max_head_error, max_head_link as i64 - 1)
        }
        Event::HydStat { iter, relerr, forced } => r(8, -1, f64::from(u8::from(forced)), relerr, iter as i64),
        Event::HydErr { node } => r(9, node as i64, 0.0, 0.0, 0),
        Event::Disconnected => r(10, -1, 0.0, 0.0, 0),
        Event::Warning(w) => match w {
            Warning::Unstable => r(11, -1, 0.0, 0.0, 0),
            Warning::NegativePressures => r(12, -1, 0.0, 0.0, 0),
            Warning::Valve { link, status } => r(13, link as i64, 0.0, status.code() as f64, 0),
            Warning::Pump { link, status } => r(14, link as i64, 0.0, status.code() as f64, 0),
            Warning::Unbalanced { halted } => r(15, -1, 0.0, 0.0, i64::from(halted)),
        },
        Event::WarningsEnd | Event::FlowBalance => return None,
    })
}
