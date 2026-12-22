//! Zero-copy export of snapshots as Arrow arrays (docs/INTEGRATION.md §5,
//! §7; M12).
//!
//! A snapshot taken from the ring ([`HeldSnapshot`]) keeps its slot held
//! (the engine skips it) until dropped. Every `f64` column of a table is an
//! Arrow buffer pointing straight into the slot, owned by an
//! `Arc<HeldSnapshot>`: the slot is released when the last array, buffer
//! or exported C struct referring to it is released. Status codes (`uint8`)
//! and integer scalars (`int64`) are converted, so they are copies; the row
//! index column is built once per subscription and shared. The schemas are
//! the encoder's ([`hm_stream::encode::TableLayout`]), so a batch exported
//! here equals the IPC encoder's batch for the same snapshot.

use arrow_array::{
    ArrayRef, FixedSizeListArray, Float64Array, Int32Array, Int64Array, RecordBatch, RecordBatchReader, UInt8Array,
};
use arrow_buffer::{Buffer, ScalarBuffer};
use arrow_schema::{ArrowError, DataType, Field as AField, SchemaRef};
use hm_core::Model;
use hm_stream::encode::{Encoder, Layout, Precision, TableLayout};
use hm_stream::field::ValueKind;
use hm_stream::{Domain, HeldSnapshot, Reader, SnapshotMeta, Spec};
use std::ptr::NonNull;
use std::sync::Arc;

/// Builds Arrow arrays over a subscription's snapshots.
pub struct Exporter {
    layouts: Vec<TableLayout>,
    index: Vec<Buffer>,
    steps_schema: SchemaRef,
    events_schema: SchemaRef,
}

/// A table's domain from its name (`nodes`, `links`, ...).
pub fn domain(name: &str) -> Option<Domain> {
    hm_stream::encode::TABLES.into_iter().find(|d| d.name() == name)
}

/// The buffer of column `c`, lent from the ring slot without a copy.
fn lent(snap: &Arc<HeldSnapshot>, c: usize) -> Buffer {
    let (addr, len) = snap.column_addr(c);
    let ptr = NonNull::new(addr as *mut u8).expect("a ring slot buffer is never null");
    // SAFETY: the slot's buffer is 64-byte aligned, `len` f64 values long,
    // never reallocated, and not written while the slot is held; the owner
    // (the HeldSnapshot) keeps it held until the last Buffer referring to
    // it is dropped.
    unsafe { Buffer::from_custom_allocation(ptr, len * 8, snap.clone()) }
}

impl Exporter {
    /// An exporter for a subscription with `spec` on `m`.
    pub fn new(m: &Model, spec: &Spec) -> Exporter {
        let enc = Encoder::new(m, spec, Precision::F64, Layout::PerStep);
        let layouts: Vec<TableLayout> = enc.layouts().cloned().collect();
        let index = layouts.iter().map(|l| Buffer::from_vec(l.index.clone())).collect();
        Exporter { layouts, index, steps_schema: enc.steps_schema(), events_schema: enc.events_schema() }
    }

    /// The tables the subscription has, in order.
    pub fn tables(&self) -> Vec<&'static str> {
        self.layouts.iter().map(|l| l.domain.name()).collect()
    }

    /// The schema of a table.
    pub fn schema(&self, d: Domain) -> Option<SchemaRef> {
        self.layouts.iter().find(|l| l.domain == d).map(|l| l.schema.clone())
    }

    /// The `steps` table's schema (one row per snapshot).
    pub fn steps_schema(&self) -> SchemaRef {
        self.steps_schema.clone()
    }

    /// The `events` table's schema.
    pub fn events_schema(&self) -> SchemaRef {
        self.events_schema.clone()
    }

    /// Table `d` of a snapshot as a record batch; `f64` columns without a
    /// copy.
    pub fn batch(&self, snap: &Arc<HeldSnapshot>, d: Domain) -> Result<RecordBatch, ArrowError> {
        let (k, l) =
            self.layouts.iter().enumerate().find(|(_, l)| l.domain == d).ok_or_else(|| {
                ArrowError::InvalidArgumentError(format!("the subscription has no {} table", d.name()))
            })?;
        let mut arrays: Vec<ArrayRef> = vec![];
        if d != Domain::Scalar {
            let n = l.index.len();
            arrays.push(Arc::new(Int32Array::new(ScalarBuffer::new(self.index[k].clone(), 0, n), None)));
        }
        for c in &l.columns {
            arrays.push(column_array(snap, d, c.snapshot_col, c.width, c.sub, c.kind)?);
        }
        RecordBatch::try_new(l.schema.clone(), arrays)
    }

    /// One field's values (all elements of the snapshot column) as a
    /// single array: `f64` without a copy, codes and integers converted;
    /// the pump statistics as a fixed-size list.
    pub fn field_array(&self, snap: &Arc<HeldSnapshot>, field: hm_stream::Field) -> Option<ArrayRef> {
        let c = snap.fields().iter().position(|&f| f == field)?;
        let sub = if field.width() > 1 && field.domain() != Domain::Scalar { None } else { Some(0) };
        let (_, len) = snap.column_addr(c);
        let width = if sub.is_none() { field.width() } else { 1 };
        if field.domain() == Domain::Scalar {
            // all scalars of the field, as one array
            return match field.kind() {
                ValueKind::Float => {
                    Some(Arc::new(Float64Array::new(ScalarBuffer::new(lent(snap, c), 0, len), None)) as ArrayRef)
                }
                _ => Some(Arc::new(Int64Array::from_iter_values(snap.column_copy(c).iter().map(|&x| x as i64)))),
            };
        }
        column_array(snap, field.domain(), c, width, sub, field.kind()).ok()
    }

    /// The `steps` row of a snapshot.
    pub fn steps_batch(&self, m: &SnapshotMeta) -> Result<RecordBatch, ArrowError> {
        use arrow_array::{Int64Array as I64, UInt64Array as U64};
        let phase = match m.phase {
            hm_core::StepPhase::Solved => 0u8,
            hm_core::StepPhase::Advanced => 1,
        };
        RecordBatch::try_new(
            self.steps_schema.clone(),
            vec![
                Arc::new(U64::from(vec![m.seq])),
                Arc::new(U64::from(vec![m.step])),
                Arc::new(I64::from(vec![m.t])),
                Arc::new(I64::from(vec![m.tstep])),
                Arc::new(arrow_array::Int32Array::from(vec![m.code])),
                Arc::new(UInt8Array::from(vec![phase])),
                Arc::new(U64::from(vec![m.skipped])),
                Arc::new(U64::from(vec![m.events_dropped as u64])),
            ],
        )
    }

    /// The run events carried by a snapshot.
    pub fn events_batch(&self, m: &SnapshotMeta) -> Result<RecordBatch, ArrowError> {
        let e = &m.events;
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
}

fn column_array(
    snap: &Arc<HeldSnapshot>,
    d: Domain,
    c: usize,
    width: usize,
    sub: Option<usize>,
    kind: ValueKind,
) -> Result<ArrayRef, ArrowError> {
    let (_, len) = snap.column_addr(c);
    let float = |off: usize, n: usize| Float64Array::new(ScalarBuffer::new(lent(snap, c), off, n), None);
    Ok(match (kind, sub) {
        (ValueKind::Float, None) => {
            let item = Arc::new(AField::new("item", DataType::Float64, false));
            Arc::new(FixedSizeListArray::try_new(item, width as i32, Arc::new(float(0, len)), None)?)
        }
        (ValueKind::Float, Some(k)) if d == Domain::Scalar => Arc::new(float(k, 1)),
        (ValueKind::Float, Some(0)) if width == 1 => Arc::new(float(0, len)),
        (kind, Some(k)) => {
            let v = snap.column_copy(c);
            let it = || -> Box<dyn Iterator<Item = f64> + '_> {
                if d == Domain::Scalar {
                    Box::new(std::iter::once(v[k]))
                } else {
                    Box::new(v.iter().skip(k).step_by(width).copied())
                }
            };
            match kind {
                ValueKind::Code => Arc::new(UInt8Array::from_iter_values(it().map(|x| x as u8))),
                ValueKind::Int => Arc::new(Int64Array::from_iter_values(it().map(|x| x as i64))),
                ValueKind::Float => Arc::new(Float64Array::from_iter_values(it())),
            }
        }
        (_, None) => return Err(ArrowError::NotYetImplemented("lists of codes".into())),
    })
}

/// A table of a subscription as a stream of record batches, one per
/// snapshot (the Arrow C Stream Interface's producer). Reading blocks until
/// the next snapshot; the stream ends with the run or the subscription.
pub struct TableStream {
    reader: Arc<Reader>,
    exporter: Arc<Exporter>,
    domain: Domain,
    schema: SchemaRef,
}

impl TableStream {
    /// A stream of table `d`. Other tables of the same snapshots are not in
    /// it: subscribe once per table you stream.
    pub fn new(reader: Arc<Reader>, exporter: Arc<Exporter>, d: Domain) -> Result<TableStream, String> {
        let schema = exporter.schema(d).ok_or_else(|| format!("the subscription has no {} table", d.name()))?;
        Ok(TableStream { reader, exporter, domain: d, schema })
    }
}

impl Iterator for TableStream {
    type Item = Result<RecordBatch, ArrowError>;
    fn next(&mut self) -> Option<Self::Item> {
        let snap = Arc::new(self.reader.next_owned()?);
        Some(self.exporter.batch(&snap, self.domain))
    }
}

impl RecordBatchReader for TableStream {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }
}

/// A record batch as a C Data Interface struct array, without its schema
/// (a table's schema is the same for every snapshot).
pub fn ffi_array(b: RecordBatch) -> arrow_array::ffi::FFI_ArrowArray {
    let data: arrow_data::ArrayData = arrow_array::StructArray::from(b).into();
    arrow_array::ffi::FFI_ArrowArray::new(&data)
}

/// A record batch as C Data Interface structs: one struct array whose
/// top-level `ArrowSchema` carries the batch schema's metadata (so a
/// consumer that builds a record batch from it, as PyArrow does, keeps the
/// catalog's model hash, engine version and units).
pub fn ffi_batch(
    b: RecordBatch,
) -> Result<(arrow_array::ffi::FFI_ArrowArray, arrow_array::ffi::FFI_ArrowSchema), ArrowError> {
    let schema = b.schema();
    let array = ffi_array(b);
    let field =
        AField::new("", DataType::Struct(schema.fields().clone()), false).with_metadata(schema.metadata().clone());
    let sc = arrow_array::ffi::FFI_ArrowSchema::try_from(&field)?;
    Ok((array, sc))
}
