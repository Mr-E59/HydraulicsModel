//! Arrow encoding of snapshots (docs/INTEGRATION.md §5). Runs on the
//! reader's side: the engine only fills the ring.
//!
//! Tables (one Arrow schema each, one IPC stream per table):
//!
//! | table | rows | columns |
//! |---|---|---|
//! | `steps` | one per snapshot | `seq`, `step`, `t`, `tstep`, `code`, `phase`, `skipped`, `events_dropped` |
//! | `nodes`, `links`, `tanks`, `links_tanks`, `pumps` | the selected elements, EPANET order | `index` (EPANET's 1-based index), one column per field (`energy`: the 8 pump statistics as a fixed-size list) |
//! | `scalars` | one per snapshot | one column per scalar |
//! | `events` | one per event | `t`, `kind`, `element`, `old`, `new`, `detail` |
//! | `changes` | one per changed status or setting | `step`, `t`, `table`, `index`, `field`, `old`, `new` |
//!
//! In [`Layout::PerStep`] the n-th batch of every element table belongs to
//! the n-th row of `steps`. In [`Layout::Batched`] (small selections) the
//! element tables also get `step` and `t` columns and hold many steps per
//! batch, up to a row limit; the 192-byte batch header then no longer
//! dominates.
//!
//! The catalog ([`catalog`]) is sent once before the data: IDs, element
//! types, code names, units and the run's identity.

use crate::events::EVENT_KINDS;
use crate::field::{Domain, Field, Units, ValueKind};
use crate::ring::Snapshot;
use crate::subscription::{Selection, Spec};
use arrow_array::{
    ArrayRef, Float32Array, Float64Array, Int32Array, Int64Array, RecordBatch, StringArray, UInt8Array, UInt64Array,
};
use arrow_schema::{ArrowError, DataType, Field as AField, Schema, SchemaRef};
use hm_core::{Model, StepPhase};
use hm_oracle_format::registry::{PUMP_ENERGY_FIELDS, scalar_names};
use std::collections::HashMap;
use std::sync::Arc;

/// Float precision of the encoded values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    /// `f64`: exact, a recorded stream holds the engine's bits.
    F64,
    /// `f32`, for displays.
    F32,
}

/// One step per batch, or many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// One batch per snapshot per table.
    PerStep,
    /// Many snapshots per batch (with `step` and `t` columns), flushed at
    /// `max_rows` rows.
    Batched {
        /// Rows per batch.
        max_rows: usize,
    },
}

/// The element tables, in order.
pub const TABLES: [Domain; 6] =
    [Domain::Node, Domain::Link, Domain::Tank, Domain::LinkTank, Domain::Pump, Domain::Scalar];

/// The status code names (the catalog's dictionary).
pub const STATUS_NAMES: [(u8, &str); 11] = [
    (0, "XHEAD"),
    (1, "TEMPCLOSED"),
    (2, "CLOSED"),
    (3, "OPEN"),
    (4, "ACTIVE"),
    (5, "XFLOW"),
    (6, "XFCV"),
    (7, "XPRESSURE"),
    (8, "FILLING"),
    (9, "EMPTYING"),
    (10, "OVERFLOWING"),
];

/// Output columns of field `f`: (name, sub-index) pairs; `None` = all of
/// an element's values as one fixed-size list (the pump energy statistics,
/// which lie contiguously in the snapshot, so they export without a copy).
fn sub_columns(f: Field) -> Vec<(String, Option<usize>)> {
    let named = |names: &[&str]| names.iter().enumerate().map(|(i, n)| (n.to_string(), Some(i))).collect();
    match f {
        Field::PumpEnergy => vec![("energy".to_string(), None)],
        Field::IntScalars => named(scalar_names("IntScalars")),
        Field::SolverScalars => named(scalar_names("SolverScalars")),
        Field::FlowBalance => named(scalar_names("FlowBalance")),
        _ => vec![(f.name().to_string(), Some(0))],
    }
}

/// One output column of a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnLayout {
    /// The snapshot column it comes from.
    pub snapshot_col: usize,
    /// Values per element in that snapshot column.
    pub width: usize,
    /// `Some(k)`: the k-th value of each element (scalars: the k-th
    /// scalar); `None`: all `width` values as a fixed-size list.
    pub sub: Option<usize>,
    /// The values' type.
    pub kind: ValueKind,
}

/// A table's layout: the schema and where each column comes from. The
/// zero-copy exports of hm-capi and hm-py build their arrays from it, so
/// they have the same schemas as the encoder's batches.
#[derive(Clone, Debug)]
pub struct TableLayout {
    /// Its domain (and so its name, [`Domain::name`]).
    pub domain: Domain,
    /// The Arrow schema ([`Layout::PerStep`] form for [`Encoder::layouts`]).
    pub schema: SchemaRef,
    /// The columns after `index` (none for scalars), in schema order.
    pub columns: Vec<ColumnLayout>,
    /// EPANET's 1-based index of each row (empty for scalars).
    pub index: Vec<i32>,
}

/// A table with its batched-layout buffers.
struct Table {
    layout: TableLayout,
    /// The schema of the batched layout (with `step` and `t`).
    batched_schema: SchemaRef,
    buf: Vec<Vec<f64>>,
    buf_index: Vec<i32>,
    buf_step: Vec<u64>,
    buf_t: Vec<i64>,
}

/// Turns snapshots into Arrow record batches.
pub struct Encoder {
    precision: Precision,
    layout: Layout,
    tables: Vec<Table>,
    steps_schema: SchemaRef,
    events_schema: SchemaRef,
    changes_schema: SchemaRef,
    // change-only fields: (snapshot column, table name, field name) and the previous values
    change_cols: Vec<(usize, &'static str, &'static str, Option<Vec<i32>>)>,
    prev: Vec<Option<Vec<f64>>>,
}

fn float_type(p: Precision) -> DataType {
    match p {
        Precision::F64 => DataType::Float64,
        Precision::F32 => DataType::Float32,
    }
}

fn data_type(k: ValueKind, p: Precision) -> DataType {
    match k {
        ValueKind::Float => float_type(p),
        ValueKind::Code => DataType::UInt8,
        ValueKind::Int => DataType::Int64,
    }
}

/// The Arrow type of a column: its values' type, or a fixed-size list of
/// `width` of them.
pub fn column_type(c: &ColumnLayout, p: Precision) -> DataType {
    match c.sub {
        Some(_) => data_type(c.kind, p),
        None => DataType::FixedSizeList(Arc::new(AField::new("item", data_type(c.kind, p), false)), c.width as i32),
    }
}

/// Wrap `values` (`width` per row) as a fixed-size list array.
fn list(values: ArrayRef, width: usize) -> Result<ArrayRef, ArrowError> {
    let item = Arc::new(AField::new("item", values.data_type().clone(), false));
    Ok(Arc::new(arrow_array::FixedSizeListArray::try_new(item, width as i32, values, None)?))
}

fn values(k: ValueKind, p: Precision, v: impl Iterator<Item = f64>) -> ArrayRef {
    match (k, p) {
        (ValueKind::Code, _) => Arc::new(UInt8Array::from_iter_values(v.map(|x| x as u8))),
        (ValueKind::Int, _) => Arc::new(Int64Array::from_iter_values(v.map(|x| x as i64))),
        (ValueKind::Float, Precision::F64) => Arc::new(Float64Array::from_iter_values(v)),
        (ValueKind::Float, Precision::F32) => Arc::new(Float32Array::from_iter_values(v.map(|x| x as f32))),
    }
}

fn selection_index(sel: &Selection, n: usize) -> Vec<i32> {
    match sel {
        Selection::All => (1..=n as i32).collect(),
        Selection::Some(v) => v.iter().map(|&i| i as i32 + 1).collect(),
    }
}

impl Encoder {
    /// An encoder for snapshots of a subscription with `spec` on `m`.
    pub fn new(m: &Model, spec: &Spec, precision: Precision, layout: Layout) -> Encoder {
        let mut tables = vec![];
        for d in TABLES {
            let fields: Vec<(usize, Field)> =
                spec.fields.iter().copied().enumerate().filter(|(_, f)| f.domain() == d).collect();
            if fields.is_empty() {
                continue;
            }
            let index = match d {
                Domain::Node => selection_index(&spec.nodes, m.nodes.len()),
                Domain::Link => selection_index(&spec.links, m.links.len()),
                Domain::Tank => m.tanks.node.iter().map(|&n| n as i32 + 1).collect(),
                Domain::LinkTank => (1..=(m.links.len() + m.tanks.len()) as i32).collect(),
                Domain::Pump => m.pumps.link.iter().map(|&l| l as i32 + 1).collect(),
                Domain::Scalar => vec![],
            };
            let mut afields = vec![];
            if d != Domain::Scalar {
                afields.push(AField::new("index", DataType::Int32, false));
            }
            let mut columns = vec![];
            for (c, f) in fields {
                for (name, sub) in sub_columns(f) {
                    let col = ColumnLayout {
                        snapshot_col: c,
                        width: if d == Domain::Scalar && sub.is_some() { 1 } else { f.width() },
                        sub,
                        kind: f.kind(),
                    };
                    let mut af = AField::new(name, column_type(&col, precision), false);
                    if f == Field::PumpEnergy {
                        let names = PUMP_ENERGY_FIELDS.join(",");
                        af = af.with_metadata(HashMap::from([("item_names".to_string(), names)]));
                    }
                    afields.push(af);
                    columns.push(col);
                }
            }
            let ncols = columns.len();
            let meta: HashMap<String, String> =
                [("table".to_string(), d.name().to_string()), ("units".to_string(), units_name(spec.units))].into();
            let schema = Arc::new(Schema::new(afields.clone()).with_metadata(meta.clone()));
            let mut bf = vec![AField::new("step", DataType::UInt64, false), AField::new("t", DataType::Int64, false)];
            bf.extend(afields);
            let batched_schema = Arc::new(Schema::new(bf).with_metadata(meta));
            tables.push(Table {
                layout: TableLayout { domain: d, schema, columns, index },
                batched_schema,
                buf: vec![vec![]; ncols],
                buf_index: vec![],
                buf_step: vec![],
                buf_t: vec![],
            });
        }
        let steps_schema = Arc::new(Schema::new(vec![
            AField::new("seq", DataType::UInt64, false),
            AField::new("step", DataType::UInt64, false),
            AField::new("t", DataType::Int64, false),
            AField::new("tstep", DataType::Int64, false),
            AField::new("code", DataType::Int32, false),
            AField::new("phase", DataType::UInt8, false),
            AField::new("skipped", DataType::UInt64, false),
            AField::new("events_dropped", DataType::UInt64, false),
        ]));
        let events_schema = Arc::new(Schema::new(vec![
            AField::new("t", DataType::Int64, false),
            AField::new("kind", DataType::UInt8, false),
            AField::new("element", DataType::Int32, false),
            AField::new("old", DataType::Float64, false),
            AField::new("new", DataType::Float64, false),
            AField::new("detail", DataType::Int32, false),
        ]));
        let changes_schema = Arc::new(Schema::new(vec![
            AField::new("step", DataType::UInt64, false),
            AField::new("t", DataType::Int64, false),
            AField::new("table", DataType::Utf8, false),
            AField::new("index", DataType::Int32, false),
            AField::new("field", DataType::Utf8, false),
            AField::new("old", DataType::Float64, false),
            AField::new("new", DataType::Float64, false),
        ]));
        let change_cols = spec
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.change_only())
            .map(|(c, f)| {
                let ix = match f.domain() {
                    Domain::Link => Some(selection_index(&spec.links, m.links.len())),
                    _ => None,
                };
                (c, f.domain().name(), f.name(), ix)
            })
            .collect::<Vec<_>>();
        let prev = vec![None; change_cols.len()];
        Encoder { precision, layout, tables, steps_schema, events_schema, changes_schema, change_cols, prev }
    }

    /// The schema of an element table, if the subscription has one (in
    /// the encoder's layout).
    pub fn schema(&self, d: Domain) -> Option<SchemaRef> {
        self.tables.iter().find(|t| t.layout.domain == d).map(|t| match self.layout {
            Layout::PerStep => t.layout.schema.clone(),
            Layout::Batched { .. } => t.batched_schema.clone(),
        })
    }

    /// The element tables' layouts ([`Layout::PerStep`] schemas).
    pub fn layouts(&self) -> impl Iterator<Item = &TableLayout> {
        self.tables.iter().map(|t| &t.layout)
    }

    /// The `steps` table's schema.
    pub fn steps_schema(&self) -> SchemaRef {
        self.steps_schema.clone()
    }

    /// The `events` table's schema.
    pub fn events_schema(&self) -> SchemaRef {
        self.events_schema.clone()
    }

    /// The `changes` table's schema.
    pub fn changes_schema(&self) -> SchemaRef {
        self.changes_schema.clone()
    }

    /// The `steps` row of a snapshot.
    pub fn steps_batch(&self, s: &Snapshot) -> Result<RecordBatch, ArrowError> {
        let phase = match s.phase {
            StepPhase::Solved => 0u8,
            StepPhase::Advanced => 1,
        };
        RecordBatch::try_new(
            self.steps_schema.clone(),
            vec![
                Arc::new(UInt64Array::from(vec![s.seq])),
                Arc::new(UInt64Array::from(vec![s.step])),
                Arc::new(Int64Array::from(vec![s.t])),
                Arc::new(Int64Array::from(vec![s.tstep])),
                Arc::new(Int32Array::from(vec![s.code])),
                Arc::new(UInt8Array::from(vec![phase])),
                Arc::new(UInt64Array::from(vec![s.skipped])),
                Arc::new(UInt64Array::from(vec![s.events_dropped as u64])),
            ],
        )
    }

    /// The snapshot's events.
    pub fn events_batch(&self, s: &Snapshot) -> Result<RecordBatch, ArrowError> {
        let e = &s.events;
        RecordBatch::try_new(
            self.events_schema.clone(),
            vec![
                Arc::new(Int64Array::from_iter_values(e.iter().map(|r| r.t))),
                Arc::new(UInt8Array::from_iter_values(e.iter().map(|r| r.kind))),
                Arc::new(Int32Array::from_iter_values(e.iter().map(|r| r.element))),
                Arc::new(Float64Array::from_iter_values(e.iter().map(|r| r.old))),
                Arc::new(Float64Array::from_iter_values(e.iter().map(|r| r.new))),
                Arc::new(Int32Array::from_iter_values(e.iter().map(|r| r.detail))),
            ],
        )
    }

    /// Statuses and settings that changed since the previous snapshot
    /// (all of them at the first one).
    pub fn changes_batch(&mut self, s: &Snapshot) -> Result<RecordBatch, ArrowError> {
        let (mut st, mut tt, mut tab, mut ix, mut fname, mut old, mut new) =
            (vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
        for (k, (c, table, field, index)) in self.change_cols.iter().enumerate() {
            let cur = s.column(*c);
            let prev = self.prev[k].get_or_insert_with(|| vec![f64::NAN; cur.len()]);
            for (i, (&a, b)) in cur.iter().zip(prev.iter_mut()).enumerate() {
                if a.to_bits() != b.to_bits() {
                    st.push(s.step);
                    tt.push(s.t);
                    tab.push(*table);
                    ix.push(index.as_ref().map_or(i as i32 + 1, |v| v[i]));
                    fname.push(*field);
                    old.push(*b);
                    new.push(a);
                    *b = a;
                }
            }
        }
        RecordBatch::try_new(
            self.changes_schema.clone(),
            vec![
                Arc::new(UInt64Array::from(st)),
                Arc::new(Int64Array::from(tt)),
                Arc::new(StringArray::from(tab)),
                Arc::new(Int32Array::from(ix)),
                Arc::new(StringArray::from(fname)),
                Arc::new(Float64Array::from(old)),
                Arc::new(Float64Array::from(new)),
            ],
        )
    }

    /// Encode a snapshot. [`Layout::PerStep`]: one batch per table.
    /// [`Layout::Batched`]: batches only for tables that reached the row
    /// limit (call [`Encoder::flush`] at the end).
    pub fn encode(&mut self, s: &Snapshot) -> Result<Vec<(Domain, RecordBatch)>, ArrowError> {
        let p = self.precision;
        let mut out = vec![];
        match self.layout {
            Layout::PerStep => {
                for t in &self.tables {
                    let l = &t.layout;
                    let mut arrays: Vec<ArrayRef> = vec![];
                    if l.domain != Domain::Scalar {
                        arrays.push(Arc::new(Int32Array::from(l.index.clone())));
                    }
                    for c in &l.columns {
                        let col = s.column(c.snapshot_col);
                        arrays.push(match c.sub {
                            None => list(values(c.kind, p, col.iter().copied()), c.width)?,
                            Some(k) if l.domain == Domain::Scalar => values(c.kind, p, std::iter::once(col[k])),
                            Some(k) => values(c.kind, p, col.iter().skip(k).step_by(c.width).copied()),
                        });
                    }
                    out.push((l.domain, RecordBatch::try_new(l.schema.clone(), arrays)?));
                }
            }
            Layout::Batched { max_rows } => {
                for t in &mut self.tables {
                    let l = &t.layout;
                    let rows = if l.domain == Domain::Scalar { 1 } else { l.index.len() };
                    for (j, c) in l.columns.iter().enumerate() {
                        let col = s.column(c.snapshot_col);
                        match c.sub {
                            None => t.buf[j].extend_from_slice(col),
                            Some(k) if l.domain == Domain::Scalar => t.buf[j].push(col[k]),
                            Some(k) => t.buf[j].extend(col.iter().skip(k).step_by(c.width)),
                        }
                    }
                    t.buf_index.extend_from_slice(&l.index);
                    t.buf_step.extend(std::iter::repeat_n(s.step, rows));
                    t.buf_t.extend(std::iter::repeat_n(s.t, rows));
                    if t.buf_step.len() >= max_rows {
                        out.push((t.layout.domain, flush_table(t, p)?));
                    }
                }
            }
        }
        Ok(out)
    }

    /// The rows a batched encoder still holds.
    pub fn flush(&mut self) -> Result<Vec<(Domain, RecordBatch)>, ArrowError> {
        let p = self.precision;
        let mut out = vec![];
        for t in &mut self.tables {
            if !t.buf_step.is_empty() {
                out.push((t.layout.domain, flush_table(t, p)?));
            }
        }
        Ok(out)
    }
}

fn flush_table(t: &mut Table, p: Precision) -> Result<RecordBatch, ArrowError> {
    let mut arrays: Vec<ArrayRef> = vec![
        Arc::new(UInt64Array::from(std::mem::take(&mut t.buf_step))),
        Arc::new(Int64Array::from(std::mem::take(&mut t.buf_t))),
    ];
    let idx = std::mem::take(&mut t.buf_index);
    if t.layout.domain != Domain::Scalar {
        arrays.push(Arc::new(Int32Array::from(idx)));
    }
    for (j, c) in t.layout.columns.iter().enumerate() {
        let v = std::mem::take(&mut t.buf[j]);
        let a = values(c.kind, p, v.into_iter());
        arrays.push(if c.sub.is_none() { list(a, c.width)? } else { a });
    }
    RecordBatch::try_new(t.batched_schema.clone(), arrays)
}

fn units_name(u: Units) -> String {
    match u {
        Units::Metric(f) => format!("metric ({})", f.symbol()),
        u => u.name().to_string(),
    }
}

/// The unit of each subscribed field in `units` for model `m`, as the
/// catalog states it: `name:unit` pairs separated by `;` (unitless fields
/// have an empty unit; fields whose unit depends on the element type
/// describe it).
pub fn field_units(m: &Model, fields: &[Field], units: Units) -> String {
    use crate::units::{Quantity, symbol};
    let sym = |q| symbol(q, units, m);
    fields
        .iter()
        .map(|&f| {
            let u = match f {
                Field::Setting => format!(
                    "PRV/PSV/PBV {}, FCV {}, pipes {}, pumps/TCV/PCV/GPV unitless",
                    sym(Quantity::Pressure),
                    sym(Quantity::Flow),
                    if m.hyd.formflag == hm_core::model::HeadLoss::DarcyWeisbach {
                        format!("roughness {}", sym(Quantity::Roughness))
                    } else {
                        "roughness (unitless)".to_string()
                    }
                ),
                Field::UnitHeadloss => format!("pipes per 1000 of length, pumps/valves {}", sym(Quantity::Headloss)),
                Field::EnergyPower => "kW".into(),
                Field::PumpEnergy => "as EPANET stores them".into(),
                Field::IntScalars => "s, count, count".into(),
                Field::SolverScalars | Field::FlowBalance => "internal (cfs, ft)".into(),
                Field::Status | Field::OldStatus => "code".into(),
                f => sym(crate::field::quantity(f, m, 0)),
            };
            format!("{}:{}", f.name(), u)
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// The catalog, sent once before the data: `catalog_nodes` (index, id,
/// type), `catalog_links` (index, id, type, from, to) and `catalog_codes`
/// (dictionary, code, name: status codes, event kinds, fields). The
/// schemas' metadata hold the run's identity: model hash, engine version,
/// EPANET commit, units.
pub fn catalog(m: &Model, spec: &Spec) -> Result<Vec<(&'static str, RecordBatch)>, ArrowError> {
    let meta: HashMap<String, String> = [
        ("model_hash", format!("{:016x}", hm_core::state::blob::model_hash(m))),
        ("engine_version", hm_core::state::blob::ENGINE_VERSION.to_string()),
        ("epanet_commit", hm_core::EPANET_COMMIT.to_string()),
        ("units", units_name(spec.units)),
        ("field_units", field_units(m, &spec.fields, spec.units)),
        ("unit_system", format!("{:?}", m.units.system)),
        ("flow_units", format!("{:?}", m.units.flow)),
        ("pressure_units", format!("{:?}", m.units.pressure)),
        (
            "fields",
            spec.fields
                .iter()
                .map(|f| {
                    format!("{}:{}{}", f.name(), f.domain().name(), if f.change_only() { ":change_only" } else { "" })
                })
                .collect::<Vec<_>>()
                .join(","),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let nodes = RecordBatch::try_new(
        Arc::new(
            Schema::new(vec![
                AField::new("index", DataType::Int32, false),
                AField::new("id", DataType::Utf8, false),
                AField::new("type", DataType::UInt8, false),
            ])
            .with_metadata(meta.clone()),
        ),
        vec![
            Arc::new(Int32Array::from_iter_values(1..=m.nodes.len() as i32)),
            Arc::new(StringArray::from_iter_values(m.meta.node_ids.iter())),
            Arc::new(UInt8Array::from_iter_values(m.nodes.kind.iter().map(|k| k.code() as u8))),
        ],
    )?;
    let links = RecordBatch::try_new(
        Arc::new(
            Schema::new(vec![
                AField::new("index", DataType::Int32, false),
                AField::new("id", DataType::Utf8, false),
                AField::new("type", DataType::UInt8, false),
                AField::new("from", DataType::Int32, false),
                AField::new("to", DataType::Int32, false),
            ])
            .with_metadata(meta.clone()),
        ),
        vec![
            Arc::new(Int32Array::from_iter_values(1..=m.links.len() as i32)),
            Arc::new(StringArray::from_iter_values(m.meta.link_ids.iter())),
            Arc::new(UInt8Array::from_iter_values(m.links.kind.iter().map(|k| k.code() as u8))),
            Arc::new(Int32Array::from_iter_values(m.links.n1.iter().map(|&n| n as i32 + 1))),
            Arc::new(Int32Array::from_iter_values(m.links.n2.iter().map(|&n| n as i32 + 1))),
        ],
    )?;
    let mut dict = vec![];
    let mut code = vec![];
    let mut name = vec![];
    for (c, n) in STATUS_NAMES {
        dict.push("status");
        code.push(c as i32);
        name.push(n.to_string());
    }
    for (c, n) in EVENT_KINDS {
        dict.push("event_kind");
        code.push(c as i32);
        name.push(n.to_string());
    }
    for (i, f) in spec.fields.iter().enumerate() {
        dict.push("field");
        code.push(i as i32);
        name.push(f.name().to_string());
    }
    let codes = RecordBatch::try_new(
        Arc::new(
            Schema::new(vec![
                AField::new("dictionary", DataType::Utf8, false),
                AField::new("code", DataType::Int32, false),
                AField::new("name", DataType::Utf8, false),
            ])
            .with_metadata(meta),
        ),
        vec![Arc::new(StringArray::from(dict)), Arc::new(Int32Array::from(code)), Arc::new(StringArray::from(name))],
    )?;
    Ok(vec![("catalog_nodes", nodes), ("catalog_links", links), ("catalog_codes", codes)])
}

/// An Arrow IPC stream (one schema) written into memory.
pub struct IpcStream {
    w: arrow_ipc::writer::StreamWriter<Vec<u8>>,
}

impl IpcStream {
    /// Start a stream: writes the schema message.
    pub fn new(schema: &Schema) -> Result<IpcStream, ArrowError> {
        Ok(IpcStream { w: arrow_ipc::writer::StreamWriter::try_new(Vec::new(), schema)? })
    }

    /// Append a batch.
    pub fn write(&mut self, b: &RecordBatch) -> Result<(), ArrowError> {
        self.w.write(b)
    }

    /// The bytes written so far (taken out of the stream).
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(self.w.get_mut())
    }

    /// End the stream and return the remaining bytes.
    pub fn finish(mut self) -> Result<Vec<u8>, ArrowError> {
        self.w.finish()?;
        self.w.into_inner()
    }
}

/// Read every batch of an IPC stream.
pub fn read_ipc(bytes: &[u8]) -> Result<Vec<RecordBatch>, ArrowError> {
    arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(bytes), None)?.collect()
}
