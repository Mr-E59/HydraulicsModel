//! hm-stream on small networks: delivery modes, Arrow round trips, and that
//! observers and commands behave as specified.

use hm_core::{Command, Mode, ModelSource, Simulation, StepObserver, StepPhase, StepView};
use hm_stream::encode::{Encoder, IpcStream, Layout, Precision, catalog, read_ipc};
use hm_stream::recorder::EorRecorder;
use hm_stream::{Delivery, Domain, Field, Rate, Selection, Spec, subscribe};
use std::thread;
use std::time::Duration;

const NET: &[u8] = b"[JUNCTIONS]\nJ1 10 100 P1\nJ2 12 50 P1\n[RESERVOIRS]\nR1 120\n[TANKS]\nT1 100 10 2 20 30 0\n\
[PIPES]\nP1 R1 J1 1000 12 100\nP2 J1 J2 800 10 100\nP3 J2 T1 500 10 100\n[VALVES]\nV1 J1 T1 8 TCV 5\n\
[PATTERNS]\nP1 1.0 1.4 0.7 1.1\n[CONTROLS]\nLINK P3 CLOSED AT TIME 5\n[TIMES]\nDuration 24\nPattern Timestep 2\n[REPORT]\nSTATUS YES\n[END]\n";

fn sim() -> Simulation {
    let m = hm_inp::InpSource::new(Mode::D0).load(NET).unwrap();
    Simulation::open(m, Mode::D0).unwrap()
}

/// Run to the end; returns the per-step heads at the Solved point.
fn run(s: &mut Simulation, mut between: impl FnMut(&mut Simulation)) -> Vec<Vec<f64>> {
    let mut out = vec![];
    loop {
        between(s);
        s.run_h();
        out.push(s.state().node_head.clone());
        let (tstep, _) = s.next_h().unwrap();
        if tstep == 0 {
            break;
        }
    }
    out
}

#[test]
fn record_mode_delivers_every_step_and_changes_nothing() {
    let plain = run(&mut sim(), |_| {});
    let mut s = sim();
    let (_, reader) = subscribe(&mut s, Spec { slots: 2, ..Spec::everything() }).unwrap();
    let h = thread::spawn(move || {
        let mut rec = EorRecorder::new(None);
        let mut heads = vec![];
        while let Some(snap) = reader.next() {
            thread::sleep(Duration::from_millis(1)); // a slow reader
            rec.push(&snap).unwrap();
            heads.push(snap.field(Field::Head).unwrap().to_vec());
        }
        (rec, heads)
    });
    let observed = run(&mut s, |_| {});
    drop(s); // closes the ring
    let (rec, heads) = h.join().unwrap();
    assert_eq!(observed, plain, "an observer changed the run");
    assert_eq!(heads, plain, "the recorded heads are not the engine's");
    assert_eq!(rec.steps as usize, plain.len());
}

#[test]
fn display_mode_never_blocks_and_reports_skips() {
    let mut s = sim();
    let spec = Spec { delivery: Delivery::Display, ..Spec::new(&[Field::Head, Field::Flow]) };
    let (_, reader) = subscribe(&mut s, spec).unwrap();
    // nobody asks during the run: the engine finishes and copies nothing
    let n = run(&mut s, |_| {}).len() as u64;
    assert!(reader.try_next().is_none());
    assert_eq!(reader.lost(), n);
    drop(s);
    assert!(reader.next().is_none());

    // a slow reader gets the first boundary after it asked, never older
    let mut s = sim();
    let spec = Spec { delivery: Delivery::Display, ..Spec::new(&[Field::IntScalars]) };
    let (_, reader) = subscribe(&mut s, spec).unwrap();
    let h = thread::spawn(move || {
        let mut got = vec![];
        while let Some(snap) = reader.next() {
            got.push((snap.step, snap.skipped, snap.field(Field::IntScalars).unwrap()[0]));
            thread::sleep(Duration::from_millis(2));
        }
        (got, reader.lost())
    });
    let mut steps = 0u64;
    run(&mut s, |_| {
        steps += 1;
        thread::sleep(Duration::from_micros(300));
    });
    drop(s);
    let (got, lost) = h.join().unwrap();
    assert!(!got.is_empty());
    assert!(got.windows(2).all(|w| w[1].0 > w[0].0), "frames out of order: {got:?}");
    // every boundary is either delivered or counted as skipped
    let skipped: u64 = got.iter().map(|g| g.1).sum();
    assert_eq!(got.len() as u64 + lost, steps);
    assert!(skipped <= lost);
}

#[test]
fn selections_units_and_rates() {
    let mut s = sim();
    let spec = Spec {
        nodes: Selection::Some(vec![1, 0]),
        links: Selection::Some(vec![2]),
        units: hm_stream::Units::Model,
        rate: Rate::EverySeconds(7200),
        delivery: Delivery::Record,
        slots: 64,
        ..Spec::new(&[Field::Head, Field::Pressure, Field::Flow, Field::Status, Field::TankVolume])
    };
    let (_, reader) = subscribe(&mut s, spec).unwrap();
    let mut times = vec![];
    run(&mut s, |_| {});
    drop(s);
    while let Some(snap) = reader.next() {
        times.push(snap.t);
        assert_eq!(snap.field(Field::Head).unwrap().len(), 2);
        assert_eq!(snap.field(Field::Flow).unwrap().len(), 1);
    }
    assert!(times.windows(2).all(|w| w[1] - w[0] >= 7200), "{times:?}");
    assert_eq!(times[0], 0);
}

#[test]
fn arrow_round_trip_is_exact() {
    let mut s = sim();
    let spec = Spec { delivery: Delivery::Record, slots: 64, ..Spec::new(&Field::ALL) };
    let model = s.model().clone();
    let (_, reader) = subscribe(&mut s, spec.clone()).unwrap();
    run(&mut s, |_| {});
    drop(s);
    let cat = catalog(&model, &spec).unwrap();
    assert_eq!(cat[0].1.num_rows(), model.nodes.len());
    let mut enc = Encoder::new(&model, &spec, Precision::F64, Layout::PerStep);
    let mut stream = IpcStream::new(&enc.schema(Domain::Node).unwrap()).unwrap();
    let mut heads = vec![];
    let mut changes = 0;
    while let Some(snap) = reader.next() {
        heads.push(snap.field(Field::Head).unwrap().to_vec());
        for (d, b) in enc.encode(&snap).unwrap() {
            if d == Domain::Node {
                stream.write(&b).unwrap();
            }
        }
        changes += enc.changes_batch(&snap).unwrap().num_rows();
        enc.events_batch(&snap).unwrap();
        enc.steps_batch(&snap).unwrap();
    }
    assert!(changes > model.links.len(), "the control should add changes after the first snapshot");
    let bytes = stream.finish().unwrap();
    let batches = read_ipc(&bytes).unwrap();
    assert_eq!(batches.len(), heads.len());
    for (b, h) in batches.iter().zip(&heads) {
        let col = b.column_by_name("head").unwrap();
        let col = col.as_any().downcast_ref::<arrow_array::Float64Array>().unwrap();
        let bits: Vec<u64> = col.values().iter().map(|x| x.to_bits()).collect();
        let want: Vec<u64> = h.iter().map(|x| x.to_bits()).collect();
        assert_eq!(bits, want);
    }
}

#[test]
fn batched_layout_holds_many_steps() {
    let mut s = sim();
    let spec = Spec {
        nodes: Selection::Some(vec![0]),
        delivery: Delivery::Record,
        slots: 8,
        event_mask: 0,
        ..Spec::new(&[Field::Head])
    };
    let model = s.model().clone();
    let (_, reader) = subscribe(&mut s, spec.clone()).unwrap();
    let h = thread::spawn(move || {
        let mut enc = Encoder::new(&model, &spec, Precision::F32, Layout::Batched { max_rows: 10 });
        let mut rows = vec![];
        while let Some(snap) = reader.next() {
            rows.extend(enc.encode(&snap).unwrap().into_iter().map(|(_, b)| b.num_rows()));
        }
        rows.extend(enc.flush().unwrap().into_iter().map(|(_, b)| b.num_rows()));
        rows
    });
    let n = run(&mut s, |_| {}).len();
    drop(s);
    let rows = h.join().unwrap();
    assert_eq!(rows.iter().sum::<usize>(), n);
    assert!(rows[..rows.len() - 1].iter().all(|&r| r == 10));
}

struct Count(Vec<(StepPhase, u64, i64)>);
impl StepObserver for Count {
    fn on_step(&mut self, v: &StepView<'_>) {
        self.0.push((v.phase, v.step, v.t));
    }
}

#[test]
fn commands_only_between_steps_and_replayed_on_restore() {
    let mut s = sim();
    s.attach(Box::new(Count(vec![])));
    // allowed before the first run_h
    s.apply(Command::LinkSetting { link: 3, value: 2.5 }, 0).unwrap();
    s.run_h();
    assert_eq!(s.apply(Command::LinkStatus { link: 0, value: 0.0 }, 0), Err(hm_core::ApplyError::NotBetweenSteps));
    s.next_h().unwrap();
    // EPANET's codes
    let e = |c| Err(hm_core::ApplyError::Epanet(c));
    assert_eq!(s.apply(Command::LinkStatus { link: 99, value: 0.0 }, 0), e(204));
    assert_eq!(s.apply(Command::LinkStatus { link: 0, value: 2.0 }, 0), e(211));
    assert_eq!(s.apply(Command::TankLevel { node: 0, value: 1.0 }, 0), e(263));
    assert_eq!(s.apply(Command::TankLevel { node: 3, value: 99.0 }, 0), e(225));
    assert_eq!(s.apply(Command::PatternValue { pattern: 1, period: 9, value: 1.0 }, 0), e(251));
    assert_eq!(s.apply(Command::BaseDemand { node: 0, category: 2, value: 1.0 }, 0), e(253));
    s.apply(Command::BaseDemand { node: 0, category: 1, value: 150.0 }, 7).unwrap();
    s.apply(Command::PatternValue { pattern: 1, period: 2, value: 2.0 }, 7).unwrap();
    s.apply(Command::Emitter { node: 1, value: 0.5 }, 7).unwrap();
    s.apply(Command::LinkSetting { link: 1, value: 110.0 }, 7).unwrap();
    s.apply(Command::TankLevel { node: 3, value: 12.0 }, 7).unwrap();
    assert_eq!(s.command_log().len(), 6);
    let blob = s.save_state(b"x");
    let rest = run(&mut s, |_| {});

    // restore into a fresh run: the model changes come back from the log
    let mut r = sim();
    assert_eq!(r.restore_state(&blob).unwrap(), b"x");
    assert_eq!(r.command_log(), s.command_log());
    let again = run(&mut r, |_| {});
    assert_eq!(again, rest);
    // and into the same run, after it went on (the model is reset first)
    assert_eq!(s.restore_state(&blob).unwrap(), b"x");
    assert_eq!(run(&mut s, |_| {}), rest);

    // the text log names elements by ID and round-trips
    let text = hm_core::command::format_log(r.model(), r.command_log());
    assert_eq!(hm_core::command::parse_log(r.model(), &text).unwrap(), r.command_log());
}
