//! A canonical byte encoding of the [`Model`], for the state blob's model
//! hash ([`crate::state::blob::model_hash`]).
//!
//! The encoding depends only on the values, never on how Rust prints them
//! or on field names, so it is the same for every compiler version and
//! every target (native and WASM):
//! - `f64` as its IEEE-754 bits, little-endian (so -0.0, NaN payloads and
//!   one-ULP differences all count);
//! - integers little-endian at their own width, `usize` as `u64`;
//! - `bool` and enum codes as one byte;
//! - strings and vectors as a `u64` length, then the elements;
//! - `Option` as a 0/1 byte, then the value;
//! - structs as their fields in declaration order.
//!
//! Every struct is encoded by destructuring it without `..`, so a field
//! added to the model does not compile until it is part of the encoding.
//! Changing the encoding changes every model hash: bump the blob's format
//! version with it.

use super::*;

/// Receives the encoding (an FNV-1a hasher in practice).
pub trait Sink {
    /// Append bytes.
    fn put(&mut self, b: &[u8]);
}

/// A value with a canonical encoding.
pub trait Canon {
    /// Append the encoding of `self` to `s`.
    fn canon(&self, s: &mut dyn Sink);
}

macro_rules! canon_le {
    ($($t:ty),*) => {$(
        impl Canon for $t {
            fn canon(&self, s: &mut dyn Sink) {
                s.put(&self.to_le_bytes());
            }
        }
    )*};
}
canon_le!(u8, u32, i32, i64, u64);

impl Canon for usize {
    fn canon(&self, s: &mut dyn Sink) {
        (*self as u64).canon(s);
    }
}

impl Canon for f64 {
    fn canon(&self, s: &mut dyn Sink) {
        self.to_bits().canon(s);
    }
}

impl Canon for bool {
    fn canon(&self, s: &mut dyn Sink) {
        u8::from(*self).canon(s);
    }
}

impl Canon for String {
    fn canon(&self, s: &mut dyn Sink) {
        self.len().canon(s);
        s.put(self.as_bytes());
    }
}

impl<T: Canon> Canon for Vec<T> {
    fn canon(&self, s: &mut dyn Sink) {
        self.len().canon(s);
        for x in self {
            x.canon(s);
        }
    }
}

impl<T: Canon, const N: usize> Canon for [T; N] {
    fn canon(&self, s: &mut dyn Sink) {
        N.canon(s);
        for x in self {
            x.canon(s);
        }
    }
}

impl<T: Canon> Canon for Option<T> {
    fn canon(&self, s: &mut dyn Sink) {
        match self {
            None => 0u8.canon(s),
            Some(x) => {
                1u8.canon(s);
                x.canon(s);
            }
        }
    }
}

macro_rules! canon_code {
    ($($t:ty),*) => {$(
        impl Canon for $t {
            fn canon(&self, s: &mut dyn Sink) {
                (self.code() as u8).canon(s);
            }
        }
    )*};
}
canon_code!(
    NodeType,
    LinkType,
    Status,
    CurveType,
    PumpType,
    SourceType,
    ControlType,
    HeadLoss,
    UnitSystem,
    FlowUnits,
    PressureUnits,
    MixModel,
    QualityType,
    DemandModel
);

macro_rules! canon_struct {
    ($($t:ident { $($f:ident),* $(,)? })*) => {$(
        impl Canon for $t {
            fn canon(&self, s: &mut dyn Sink) {
                let $t { $($f),* } = self;
                $( $f.canon(s); )*
            }
        }
    )*};
}

canon_struct! {
    Model { nodes, links, tanks, pumps, valves, patterns, curves, controls, rules, times, hyd, qual, units, report_status, report, meta }
    Nodes { kind, el, c0, ke, demand_start, demand_base, demand_pat, source }
    Source { kind, c0, pat }
    Links { kind, n1, n2, diam, len, kc, km, kb, kw, leak_area, leak_expan, init_status, init_setting }
    Tanks { node, a, hmin, hmax, h0, vmin, vmax, v0, kb, pat, vcurve, mix_model, v1frac, can_overflow }
    Pumps { link, ptype, hcurve, ecurve, upat, epat, ecost }
    Valves { link, curve }
    Pattern { f }
    Curve { kind, x, y }
    Controls { link, node, time, grade, setting, status, kind, enabled }
    Premise { logop, object, index, variable, relop, status, value }
    Action { link, status, setting }
    Rule { label, priority, enabled, premises, then_actions, else_actions }
    Times { tstart, hstep, pstep, pstart, rstep, rstart, qstep, rulestep, dur }
    HydOptions {
        htol, qtol, rqtol, hexp, qexp, pexp, pmin, preq, dmult, hacc, flow_change_limit, head_error_limit,
        damp_limit, viscos, spgrav, epump, ecost, dcost, def_pat, epat, demand_model, formflag, emit_back_flag,
        max_iter, extra_iter, check_freq, max_check
    }
    QualOptions {
        qualflag, trace_node, chem_name, chem_units, ctol, diffus, rfactor, bulk_order, wall_order, tank_order,
        kbulk, kwall, climit
    }
    Units { system, flow, pressure, ucf }
    ReportField { enabled, precision, lim_low, lim_hi }
    ReportOptions {
        page_size, summary, messages, energy, nodeflag, linkflag, node_rpt, link_rpt, fields, rpt2_fname, tstatflag,
        quality_units
    }
    ModelMeta { title, node_ids, link_ids, pattern_ids, curve_ids, node_x, node_y, node_tags, link_tags, demand_names }
}
