//! Subscriptions: what a reader wants, and the observer that copies it
//! into the ring at each step boundary (docs/INTEGRATION.md §6).

use crate::events::{DEFAULT_EVENT_MASK, event_row};
use crate::field::{Domain, Field, Units, domain_len, fill};
use crate::ring::{Acquire, Delivery, Reader, Ring};
use hm_core::{EventView, ObserverId, Simulation, StepObserver, StepPhase, StepView};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Which elements of a domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// All, in EPANET order (a block copy for raw fields).
    All,
    /// These 0-based indices, in this order (a gather).
    Some(Vec<u32>),
}

/// How often a snapshot is taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    /// Every `n`-th step boundary of the subscribed phase (1 = every one).
    EverySteps(u64),
    /// When at least `s` simulated seconds passed since the last snapshot
    /// (the first boundary always).
    EverySeconds(i64),
    /// At most `f` snapshots per wall-clock second (displays).
    MaxPerSecond(f64),
}

/// What a subscription carries and how.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    /// Fields, in column order.
    pub fields: Vec<Field>,
    /// Nodes for node fields.
    pub nodes: Selection,
    /// Links for link fields.
    pub links: Selection,
    /// Snapshot rate.
    pub rate: Rate,
    /// Units of the values.
    pub units: Units,
    /// Delivery mode.
    pub delivery: Delivery,
    /// Ring slots (at least 2; display mode always uses 2).
    pub slots: usize,
    /// The step boundary captured: [`StepPhase::Solved`] (after `run_h`,
    /// the values EPANET reports for the step) by default.
    pub phase: StepPhase,
    /// Event kinds to carry (bit `k` = kind `k`, [`crate::events::EVENT_KINDS`]);
    /// 0 for none.
    pub event_mask: u32,
    /// Room for events per snapshot; more are counted as dropped.
    pub max_events: usize,
}

impl Spec {
    /// Fields of all elements, every step after `run_h`, internal units,
    /// display delivery, default events.
    pub fn new(fields: &[Field]) -> Spec {
        Spec {
            fields: fields.to_vec(),
            nodes: Selection::All,
            links: Selection::All,
            rate: Rate::EverySteps(1),
            units: Units::Internal,
            delivery: Delivery::Display,
            slots: 4,
            phase: StepPhase::Solved,
            event_mask: DEFAULT_EVENT_MASK,
            max_events: 256,
        }
    }

    /// Every field of every element, every step, lossless: a recorder
    /// that sees everything the `.eor` dump holds (`hm check --observe`).
    pub fn everything() -> Spec {
        Spec { delivery: Delivery::Record, slots: 16, event_mask: u32::MAX, max_events: 4096, ..Spec::new(&Field::ALL) }
    }
}

/// The writing end: an observer to attach to a [`Simulation`].
pub struct Subscription {
    ring: Arc<Ring>,
    spec: Spec,
    nodes: Option<Vec<u32>>,
    links: Option<Vec<u32>>,
    seen: u64,
    published: u64,
    last_t: Option<i64>,
    last_wall: Option<Instant>,
    min_wall: Duration,
    // events since the last snapshot (preallocated)
    pending: Vec<crate::ring::EventRow>,
    pending_dropped: u32,
}

/// The number of values field `f` has per snapshot under `spec`.
pub fn column_len(m: &hm_core::Model, spec: &Spec, f: Field) -> usize {
    let n = match (f.domain(), &spec.nodes, &spec.links) {
        (Domain::Node, Selection::Some(v), _) => v.len(),
        (Domain::Link, _, Selection::Some(v)) => v.len(),
        (d, _, _) => domain_len(m, d),
    };
    n * f.width()
}

impl Subscription {
    /// Create a subscription for runs of `m`: allocates the whole ring now.
    pub fn new(m: &hm_core::Model, spec: Spec) -> Result<(Subscription, Reader), String> {
        if spec.fields.is_empty() {
            return Err("a subscription needs at least one field".into());
        }
        let check = |sel: &Selection, n: usize, what: &str| -> Result<Option<Vec<u32>>, String> {
            match sel {
                Selection::All => Ok(None),
                Selection::Some(v) => {
                    if let Some(&bad) = v.iter().find(|&&i| i as usize >= n) {
                        return Err(format!("{what} index {bad} out of range (the model has {n})"));
                    }
                    Ok(Some(v.clone()))
                }
            }
        };
        let nodes = check(&spec.nodes, m.nodes.len(), "node")?;
        let links = check(&spec.links, m.links.len(), "link")?;
        if let Rate::EverySteps(0) = spec.rate {
            return Err("rate: every 0 steps".into());
        }
        // wasm32-unknown-unknown has no clock: `Instant::now` would panic
        if cfg!(target_arch = "wasm32") && matches!(spec.rate, Rate::MaxPerSecond(_)) {
            return Err("rate: frames per wall-clock second needs a clock, which WASM does not have".into());
        }
        let min_wall = match spec.rate {
            Rate::MaxPerSecond(f) if f > 0.0 => Duration::from_secs_f64(1.0 / f),
            Rate::MaxPerSecond(_) => return Err("rate: frames per second must be positive".into()),
            _ => Duration::ZERO,
        };
        let lens: Vec<usize> = spec.fields.iter().map(|&f| column_len(m, &spec, f)).collect();
        let max_events = if spec.event_mask == 0 { 0 } else { spec.max_events };
        let fields = spec.fields.clone();
        let ring = Arc::new(Ring::new(spec.slots, spec.delivery, &fields, &lens, max_events));
        let reader = Reader { ring: ring.clone() };
        let sub = Subscription {
            ring,
            nodes,
            links,
            seen: 0,
            published: 0,
            last_t: None,
            last_wall: None,
            min_wall,
            pending: Vec::with_capacity(max_events),
            pending_dropped: 0,
            spec,
        };
        Ok((sub, reader))
    }

    /// The subscription's spec.
    pub fn spec(&self) -> &Spec {
        &self.spec
    }

    fn due(&mut self, v: &StepView<'_>) -> bool {
        let due = match self.spec.rate {
            Rate::EverySteps(n) => self.seen.is_multiple_of(n),
            Rate::EverySeconds(s) => self.last_t.is_none_or(|t| v.t - t >= s),
            Rate::MaxPerSecond(_) => {
                let now = Instant::now();
                let ok = self.last_wall.is_none_or(|w| now.duration_since(w) >= self.min_wall);
                if ok {
                    self.last_wall = Some(now);
                }
                ok
            }
        };
        self.seen += 1;
        if due {
            self.last_t = Some(v.t);
        }
        due
    }
}

impl StepObserver for Subscription {
    fn on_step(&mut self, v: &StepView<'_>) {
        if v.phase == self.spec.phase && self.due(v) {
            if let Acquire::Slot(i) = self.ring.acquire() {
                let mut s = self.ring.slot(i);
                s.step = v.step;
                s.t = v.t;
                s.tstep = v.tstep;
                s.code = v.code;
                s.phase = v.phase;
                for c in 0..self.spec.fields.len() {
                    let f = self.spec.fields[c];
                    let sel = match f.domain() {
                        Domain::Node => self.nodes.as_deref(),
                        Domain::Link => self.links.as_deref(),
                        _ => None,
                    };
                    fill(f, self.spec.units, v.model, v.state, sel, s.column_mut(c));
                }
                s.events.clear();
                s.events.extend_from_slice(&self.pending);
                s.events_dropped = self.pending_dropped;
                s.seq = self.published;
                drop(s);
                self.ring.publish(i);
                self.published += 1;
            }
            self.pending.clear();
            self.pending_dropped = 0;
        }
        if v.phase == StepPhase::Advanced && v.tstep == 0 {
            self.ring.close_writer();
        }
    }

    fn on_event(&mut self, e: &EventView<'_>) {
        if self.spec.event_mask == 0 {
            return;
        }
        if let Some(row) = event_row(e.t, &e.event)
            && self.spec.event_mask & (1 << row.kind) != 0
        {
            if self.pending.len() < self.pending.capacity() {
                self.pending.push(row);
            } else {
                self.pending_dropped += 1;
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.ring.close_writer();
    }
}

/// Create a subscription and attach it to `sim`.
pub fn subscribe(sim: &mut Simulation, spec: Spec) -> Result<(ObserverId, Reader), String> {
    let (sub, reader) = Subscription::new(sim.model(), spec)?;
    Ok((sim.attach(Box::new(sub)), reader))
}
