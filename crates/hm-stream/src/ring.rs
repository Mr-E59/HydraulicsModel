//! The snapshot ring between the engine (one writer) and one reader
//! (docs/INTEGRATION.md §6).
//!
//! All slots are allocated when the subscription is created. The writer
//! fills a slot nobody reads, then publishes it; the reader takes a
//! published slot and releases it when done. A slot is reused only after
//! the reader released it.
//!
//! - [`Delivery::Display`]: lossy, newest wins, and pull: the writer never
//!   waits, and copies a frame only at a boundary where the reader has
//!   asked for one; the reader is told how many boundaries it missed.
//! - [`Delivery::Record`]: lossless. If no slot is free the writer waits
//!   for the reader (the run slows to the reader's speed). A sleeping
//!   reader is woken once half the ring is ready (it then takes them all
//!   in turn), when the writer would wait, and at the end: one wake-up per
//!   batch instead of one per step. A reader that wants every snapshot at
//!   once can poll with [`Reader::next_timeout`].
//!
//! The control block is a small mutex held for a few instructions; slot
//! data is copied outside it. Nothing here allocates after creation.

use crate::field::Field;
use arrow_buffer::MutableBuffer;
use hm_core::StepPhase;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How snapshots reach the reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Lossy, newest wins; the engine never waits (default).
    Display,
    /// Lossless; the engine waits when the ring is full.
    Record,
}

/// One run event in a snapshot (the `events` stream).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EventRow {
    /// Time (s).
    pub t: i64,
    /// Event kind code ([`crate::events::EVENT_KINDS`]).
    pub kind: u8,
    /// Element index (0-based link or node; -1 for none).
    pub element: i32,
    /// Old value (status code, or a number).
    pub old: f64,
    /// New value.
    pub new: f64,
    /// Extra detail (control or rule index, iteration, ...).
    pub detail: i32,
}

/// One captured step: metadata, one column per subscribed field, events.
pub struct Snapshot {
    /// Step number ([`hm_core::StepView::step`]).
    pub step: u64,
    /// Time (s).
    pub t: i64,
    /// Time step (after `next_h`; 0 after `run_h`).
    pub tstep: i64,
    /// EPANET's code of the call.
    pub code: i32,
    /// Where it was captured.
    pub phase: StepPhase,
    /// Sequence number of the snapshot within the subscription (0, 1, ...).
    pub seq: u64,
    /// Step boundaries the reader missed just before this one (display mode).
    pub skipped: u64,
    /// The subscribed fields, in the subscription's order.
    pub fields: Vec<Field>,
    columns: Vec<MutableBuffer>,
    lens: Vec<usize>,
    /// Run events since the previous snapshot (up to the capacity).
    pub events: Vec<EventRow>,
    /// Events that did not fit.
    pub events_dropped: u32,
}

impl Snapshot {
    pub(crate) fn new(fields: &[Field], lens: &[usize], max_events: usize) -> Self {
        Snapshot {
            step: 0,
            t: 0,
            tstep: 0,
            code: 0,
            phase: StepPhase::Solved,
            seq: 0,
            skipped: 0,
            fields: fields.to_vec(),
            // 64-byte aligned and padded: Arrow's buffer layout
            columns: lens.iter().map(|&n| MutableBuffer::from_len_zeroed(n * 8)).collect(),
            lens: lens.to_vec(),
            events: Vec::with_capacity(max_events),
            events_dropped: 0,
        }
    }

    /// Column `i` (the subscription's i-th field).
    pub fn column(&self, i: usize) -> &[f64] {
        &self.columns[i].typed_data::<f64>()[..self.lens[i]]
    }

    pub(crate) fn column_mut(&mut self, i: usize) -> &mut [f64] {
        let n = self.lens[i];
        &mut self.columns[i].typed_data_mut::<f64>()[..n]
    }

    /// The values of field `f`, if subscribed.
    pub fn field(&self, f: Field) -> Option<&[f64]> {
        self.fields.iter().position(|&x| x == f).map(|i| self.column(i))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotState {
    Free,
    Writing,
    Ready(u64),
    Held,
}

struct Ctrl {
    state: Vec<SlotState>,
    next_seq: u64,
    /// Step boundaries not delivered since the last read.
    missed: u64,
    /// Total boundaries not delivered.
    lost: u64,
    writer_closed: bool,
    reader_gone: bool,
    /// Display mode: the reader asked for a frame and has none yet.
    wanted: bool,
    /// Someone sleeps on the condition variable (notify only then: no
    /// system call per step otherwise).
    reader_waiting: bool,
    writer_waiting: bool,
    /// Published, unread snapshots.
    ready: usize,
    /// The thread that last took a snapshot.
    reader_thread: Option<std::thread::ThreadId>,
    /// Record mode: since when every slot has been held by an idle reader.
    stall_since: Option<std::time::Instant>,
    /// Record mode: the subscription stalled (see [`Ring::acquire`]); the
    /// message, until the session reports it.
    stalled: Option<String>,
    /// Display mode: a warning not yet reported, and whether one was given.
    warning: Option<String>,
    warned: bool,
}

/// How long a record-mode engine waits, with every ring slot held by an
/// idle reader, before it reports a stall: only another thread could still
/// release a slot.
pub const STALL_GRACE: Duration = Duration::from_secs(1);

/// What the writer is to do at a boundary.
pub(crate) enum Acquire {
    /// Fill this slot, then publish it.
    Slot(usize),
    /// Display mode, nobody asked: skip the copy.
    Skip,
    /// The reader is gone.
    Gone,
}

/// Shared between the writer (the subscription observer) and the reader.
pub(crate) struct Ring {
    ctrl: Mutex<Ctrl>,
    cv: Condvar,
    slots: Vec<Mutex<Snapshot>>,
    mode: Delivery,
    /// Record mode wakes a sleeping reader once this many snapshots are
    /// ready (half the ring): one wake-up per batch, not per step.
    wake_at: usize,
    fields: Vec<Field>,
    lens: Vec<usize>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Ring {
    pub(crate) fn new(n: usize, mode: Delivery, fields: &[Field], lens: &[usize], max_events: usize) -> Ring {
        // Display mode copies only on demand into the first free slot, so
        // extra slots cost nothing per step; they let a reader hold on to
        // frames (e.g. exported Arrow arrays) without starving the writer.
        let n = n.max(2);
        Ring {
            fields: fields.to_vec(),
            lens: lens.to_vec(),
            ctrl: Mutex::new(Ctrl {
                state: vec![SlotState::Free; n],
                next_seq: 0,
                missed: 0,
                lost: 0,
                writer_closed: false,
                reader_gone: false,
                wanted: false,
                reader_waiting: false,
                writer_waiting: false,
                ready: 0,
                reader_thread: None,
                stall_since: None,
                stalled: None,
                warning: None,
                warned: false,
            }),
            cv: Condvar::new(),
            slots: (0..n).map(|_| Mutex::new(Snapshot::new(fields, lens, max_events))).collect(),
            mode,
            wake_at: if mode == Delivery::Display { 1 } else { (n / 2).max(1) },
        }
    }

    /// What to do at a due step boundary.
    ///
    /// Display mode is pull: the engine copies a frame only when the reader
    /// has asked for one (it is waiting in [`Reader::next`], or called
    /// [`Reader::try_next`] since its last frame), so a slow display costs
    /// the engine one flag test per step; the reader gets the first
    /// boundary after it asked, never an older one. Record mode copies
    /// every boundary, waiting for a free slot if the ring is full.
    ///
    /// Snapshots the reader keeps hold their slots. In record mode, when
    /// every slot is held and the reader is idle (waiting for the next
    /// snapshot, or blocked in this very step on its own thread), nothing
    /// can free a slot but another thread dropping a snapshot. After
    /// [`STALL_GRACE`] the subscription is marked stalled, the frame is
    /// lost, and the engine goes on; the session reports the stall as an
    /// error from its step. In display mode the same situation only drops
    /// frames, and a one-time warning is recorded.
    pub(crate) fn acquire(&self) -> Acquire {
        let mut c = lock(&self.ctrl);
        loop {
            if c.reader_gone {
                return Acquire::Gone;
            }
            if self.mode == Delivery::Display && !c.wanted {
                c.missed += 1;
                c.lost += 1;
                return Acquire::Skip;
            }
            if c.stalled.is_some() {
                // stalled: frames are lost until the session has reported it
                c.missed += 1;
                c.lost += 1;
                return Acquire::Skip;
            }
            if let Some(i) = c.state.iter().position(|&s| s == SlotState::Free) {
                c.state[i] = SlotState::Writing;
                c.stall_since = None;
                return Acquire::Slot(i);
            }
            let n = c.state.len();
            if self.mode == Delivery::Display {
                // every slot is held by frames the reader kept
                if !c.warned {
                    c.warned = true;
                    c.warning = Some(format!(
                        "display subscription: all {n} ring slots are held by snapshots you kept, so frames are \
                         dropped until you release them; copy what you keep instead of keeping snapshots"
                    ));
                }
                c.missed += 1;
                c.lost += 1;
                return Acquire::Skip;
            }
            let all_held = c.state.iter().all(|&s| s == SlotState::Held);
            let idle = c.reader_waiting || c.reader_thread == Some(std::thread::current().id());
            c.writer_waiting = true;
            if c.reader_waiting {
                // the reader may be sleeping until a batch is complete
                self.cv.notify_all();
            }
            if all_held && idle {
                let now = std::time::Instant::now();
                let since = *c.stall_since.get_or_insert(now);
                if now.duration_since(since) >= STALL_GRACE {
                    c.writer_waiting = false;
                    c.stall_since = None;
                    c.stalled = Some(format!(
                        "record subscription stalled: all {n} ring slots are held by snapshots you kept, \
                         and the reader is waiting for the next one, so the engine cannot deliver it; copy \
                         what you keep (e.g. numpy.array(s['head'])) instead of keeping snapshots, or use \
                         more slots"
                    ));
                    c.missed += 1;
                    c.lost += 1;
                    return Acquire::Skip;
                }
                let left = STALL_GRACE - now.duration_since(since);
                c = self.cv.wait_timeout(c, left).unwrap_or_else(|e| e.into_inner()).0;
            } else {
                c.stall_since = None;
                // wake up now and then to look at the reader again
                c = self.cv.wait_timeout(c, STALL_GRACE).unwrap_or_else(|e| e.into_inner()).0;
            }
            c.writer_waiting = false;
        }
    }

    /// The stall message, once (cleared: the ring works again as soon as
    /// slots are released).
    pub(crate) fn take_stall(&self) -> Option<String> {
        lock(&self.ctrl).stalled.take()
    }

    /// The display warning, once.
    pub(crate) fn take_warning(&self) -> Option<String> {
        lock(&self.ctrl).warning.take()
    }

    pub(crate) fn slot(&self, i: usize) -> MutexGuard<'_, Snapshot> {
        lock(&self.slots[i])
    }

    /// Publish a filled slot.
    pub(crate) fn publish(&self, i: usize) {
        let mut c = lock(&self.ctrl);
        let q = c.next_seq;
        c.next_seq += 1;
        c.state[i] = SlotState::Ready(q);
        c.wanted = false;
        c.ready += 1;
        let wake = c.reader_waiting && c.ready >= self.wake_at;
        drop(c);
        if wake {
            self.cv.notify_all();
        }
    }

    pub(crate) fn close_writer(&self) {
        lock(&self.ctrl).writer_closed = true;
        self.cv.notify_all();
    }

    fn take(&self, timeout: Option<Duration>, wait: bool) -> Option<(usize, u64)> {
        let mut c = lock(&self.ctrl);
        c.reader_thread = Some(std::thread::current().id());
        let deadline = timeout.map(|d| std::time::Instant::now() + d);
        loop {
            let ready = (0..c.state.len()).filter_map(|i| match c.state[i] {
                SlotState::Ready(q) => Some((q, i)),
                _ => None,
            });
            let pick = match self.mode {
                Delivery::Display => ready.max(),
                Delivery::Record => ready.min(),
            };
            if let Some((_, i)) = pick {
                c.state[i] = SlotState::Held;
                c.ready -= 1;
                let skipped = std::mem::take(&mut c.missed);
                return Some((i, skipped));
            }
            if self.mode == Delivery::Display {
                c.wanted = true;
            }
            if c.writer_closed || !wait {
                return None;
            }
            c.reader_waiting = true;
            if c.writer_waiting {
                // the writer re-checks for a stall now that the reader idles
                self.cv.notify_all();
            }
            c = match deadline {
                None => self.cv.wait(c).unwrap_or_else(|e| e.into_inner()),
                Some(d) => {
                    let now = std::time::Instant::now();
                    if now >= d {
                        c.reader_waiting = false;
                        return None;
                    }
                    self.cv.wait_timeout(c, d - now).unwrap_or_else(|e| e.into_inner()).0
                }
            };
            c.reader_waiting = false;
        }
    }

    fn release(&self, i: usize) {
        let mut c = lock(&self.ctrl);
        c.state[i] = SlotState::Free;
        let wake = c.writer_waiting;
        drop(c);
        if wake {
            self.cv.notify_all();
        }
    }

    fn reader_gone(&self) {
        let mut c = lock(&self.ctrl);
        c.reader_gone = true;
        drop(c);
        self.cv.notify_all();
    }

    fn lost(&self) -> u64 {
        lock(&self.ctrl).lost
    }

    fn closed(&self) -> bool {
        lock(&self.ctrl).writer_closed
    }
}

/// The reading end of a subscription. Send it to another thread; the
/// engine never waits for it unless the subscription is in
/// [`Delivery::Record`] mode.
pub struct Reader {
    pub(crate) ring: std::sync::Arc<Ring>,
}

/// A handle on a subscription's ring for the session that drives the run:
/// it reports stalls and warnings ([`Ring::acquire`]).
#[derive(Clone)]
pub struct RingProbe(std::sync::Arc<Ring>);

impl RingProbe {
    /// A record-mode stall since the last call, if any.
    pub fn take_stall(&self) -> Option<String> {
        self.0.take_stall()
    }

    /// A display-mode warning not yet reported, if any.
    pub fn take_warning(&self) -> Option<String> {
        self.0.take_warning()
    }
}

/// A snapshot the reader owns, independent of any borrow: the ring slot
/// stays held (the engine never writes it) until this is dropped. It can be
/// sent to another thread, and its columns' memory can be lent out without
/// a copy ([`HeldSnapshot::column_addr`]): bindings export ring slots this
/// way as Arrow arrays (hm-capi, hm-py), keeping the `HeldSnapshot` alive
/// until the last array is released.
pub struct HeldSnapshot {
    ring: std::sync::Arc<Ring>,
    slot: usize,
    /// Step metadata and events, copied out when taken.
    pub meta: SnapshotMeta,
    addrs: Vec<(usize, usize)>,
}

/// A snapshot's step metadata and events.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotMeta {
    /// Step number.
    pub step: u64,
    /// Time (s).
    pub t: i64,
    /// Time step (after `next_h`).
    pub tstep: i64,
    /// EPANET's code of the call.
    pub code: i32,
    /// Where it was captured.
    pub phase: StepPhase,
    /// Sequence number within the subscription.
    pub seq: u64,
    /// Boundaries missed just before it (display mode).
    pub skipped: u64,
    /// Run events since the previous snapshot.
    pub events: Vec<EventRow>,
    /// Events that did not fit.
    pub events_dropped: u32,
}

impl HeldSnapshot {
    /// The subscribed fields, in column order.
    pub fn fields(&self) -> &[Field] {
        &self.ring.fields
    }

    /// Address and length (in `f64` values) of column `i` in the ring
    /// slot: 64-byte aligned, valid and unchanged until `self` is dropped.
    /// Reading it is the caller's (unsafe) business; everything here is
    /// safe because the slot is marked held, so the engine skips it.
    pub fn column_addr(&self, i: usize) -> (usize, usize) {
        self.addrs[i]
    }

    /// Column `i`, copied (safe; for readers that do not need zero-copy).
    pub fn column_copy(&self, i: usize) -> Vec<f64> {
        self.ring.slot(self.slot).column(i).to_vec()
    }

    /// Run `f` on the snapshot (locks the slot briefly).
    pub fn with<R>(&self, f: impl FnOnce(&Snapshot) -> R) -> R {
        f(&self.ring.slot(self.slot))
    }
}

impl Drop for HeldSnapshot {
    fn drop(&mut self) {
        self.ring.release(self.slot);
    }
}

/// A snapshot held by the reader; released when dropped.
pub struct SnapshotRef<'a> {
    guard: Option<MutexGuard<'a, Snapshot>>,
    ring: &'a Ring,
    slot: usize,
}

impl std::ops::Deref for SnapshotRef<'_> {
    type Target = Snapshot;
    fn deref(&self) -> &Snapshot {
        self.guard.as_ref().unwrap()
    }
}

impl Drop for SnapshotRef<'_> {
    fn drop(&mut self) {
        self.guard = None;
        self.ring.release(self.slot);
    }
}

impl Reader {
    fn own(&self, x: Option<(usize, u64)>) -> Option<HeldSnapshot> {
        let (i, skipped) = x?;
        let mut g = self.ring.slot(i);
        g.skipped = skipped;
        let meta = SnapshotMeta {
            step: g.step,
            t: g.t,
            tstep: g.tstep,
            code: g.code,
            phase: g.phase,
            seq: g.seq,
            skipped,
            events: g.events.clone(),
            events_dropped: g.events_dropped,
        };
        let addrs = (0..g.lens.len()).map(|c| (g.columns[c].as_ptr() as usize, g.lens[c])).collect();
        drop(g);
        Some(HeldSnapshot { ring: self.ring.clone(), slot: i, meta, addrs })
    }

    /// [`Reader::next`], as an owned [`HeldSnapshot`] (allocates its
    /// metadata on the reader's side; the engine is not involved).
    pub fn next_owned(&self) -> Option<HeldSnapshot> {
        self.own(self.ring.take(None, true))
    }

    /// [`Reader::next_timeout`], owned.
    pub fn next_owned_timeout(&self, timeout: Duration) -> Option<HeldSnapshot> {
        self.own(self.ring.take(Some(timeout), true))
    }

    /// [`Reader::try_next`], owned.
    pub fn try_next_owned(&self) -> Option<HeldSnapshot> {
        self.own(self.ring.take(None, false))
    }

    /// The subscribed fields, in column order.
    pub fn fields(&self) -> &[Field] {
        &self.ring.fields
    }

    /// Values per column (`f64`).
    pub fn column_lens(&self) -> &[usize] {
        &self.ring.lens
    }

    /// A probe for the session driving the run (stalls, warnings).
    pub fn probe(&self) -> RingProbe {
        RingProbe(self.ring.clone())
    }

    /// The delivery mode.
    pub fn delivery(&self) -> Delivery {
        self.ring.mode
    }

    fn hold(&self, x: Option<(usize, u64)>) -> Option<SnapshotRef<'_>> {
        let (i, skipped) = x?;
        let mut g = self.ring.slot(i);
        g.skipped = skipped;
        Some(SnapshotRef { guard: Some(g), ring: &self.ring, slot: i })
    }

    /// The next snapshot, waiting for it; `None` once the run has ended
    /// (or the subscription was detached) and nothing is left.
    pub fn next(&self) -> Option<SnapshotRef<'_>> {
        self.hold(self.ring.take(None, true))
    }

    /// [`Reader::next`] waiting at most `timeout`.
    pub fn next_timeout(&self, timeout: Duration) -> Option<SnapshotRef<'_>> {
        self.hold(self.ring.take(Some(timeout), true))
    }

    /// A snapshot if one is ready now. In display mode this also asks for
    /// a frame at the next boundary.
    pub fn try_next(&self) -> Option<SnapshotRef<'_>> {
        self.hold(self.ring.take(None, false))
    }

    /// Step boundaries not delivered so far (display mode only).
    pub fn lost(&self) -> u64 {
        self.ring.lost()
    }

    /// Whether the writer has finished (the run ended or the subscription
    /// was detached or dropped).
    pub fn is_closed(&self) -> bool {
        self.ring.closed()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.ring.reader_gone();
    }
}
