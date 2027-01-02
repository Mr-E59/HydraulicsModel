//! The C ABI, called from Rust: zero-copy export, the C Stream Interface,
//! pause, commands, save and restore, errors.

use arrow_array::ffi::{FFI_ArrowArray, FFI_ArrowSchema, from_ffi};
use arrow_array::ffi_stream::{FFI_ArrowArrayStream, RecordBatchStreamReader};
use arrow_array::{Array, Float64Array, StructArray};
use hm_capi::*;
use std::ffi::{CStr, CString, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn open(name: &str, settings: &str) -> *mut HmSession {
    let path = CString::new(root().join("corpus/networks").join(name).to_str().unwrap()).unwrap();
    let set = CString::new(settings).unwrap();
    let mut s = null_mut();
    // SAFETY: valid strings and out pointer.
    assert_eq!(unsafe { hm_open_file(path.as_ptr(), set.as_ptr(), 0, 1, &mut s) }, 0, "{}", err());
    s
}

fn err() -> String {
    // SAFETY: hm_last_error returns a valid C string.
    unsafe { CStr::from_ptr(hm_last_error()) }.to_string_lossy().into_owned()
}

fn subscribe(s: *mut HmSession, spec: &str) -> *mut HmSubscription {
    let spec = CString::new(spec).unwrap();
    let mut sub = null_mut();
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_subscribe(s, spec.as_ptr(), &mut sub) }, 0, "{}", err());
    sub
}

fn table(snap: *const HmSnapshot, name: &str) -> StructArray {
    let n = CString::new(name).unwrap();
    let mut a = FFI_ArrowArray::empty();
    let mut sc = FFI_ArrowSchema::empty();
    // SAFETY: valid pointers; we own the exported structs.
    assert_eq!(unsafe { hm_snapshot_table(snap, n.as_ptr(), &mut a, &mut sc) }, 0, "{}", err());
    // SAFETY: a and sc were just exported by hm.
    StructArray::from(unsafe { from_ffi(a, &sc) }.unwrap())
}

#[test]
fn f64_columns_are_the_ring_slots_memory() {
    let s = open("Net1.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head", "flow", "status"], "delivery": "record", "slots": 4}"#);
    let mut info = HmStepInfo { step: 0, t: 0, tstep: 0, code: 0 };
    // SAFETY: open session.
    assert_eq!(unsafe { hm_step(s, &mut info) }, 1);
    let mut snap = null_mut();
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_sub_next(sub, 1000, &mut snap) }, 1);
    let nodes = table(snap, "nodes");
    let head = nodes.column_by_name("head").unwrap().as_any().downcast_ref::<Float64Array>().unwrap().clone();
    let links = table(snap, "links");
    let flow_ptr = links.column_by_name("flow").unwrap().to_data().buffers()[0].as_ptr();
    // the same snapshot exported twice points at the same memory: no copy
    let again = table(snap, "nodes");
    let head2 = again.column_by_name("head").unwrap().to_data().buffers()[0].as_ptr();
    assert_eq!(head.values().inner().as_ptr(), head2);
    assert_eq!(head.values().inner().as_ptr() as usize % 64, 0, "64-byte aligned");
    assert_ne!(flow_ptr, head2);
    // a null schema exports the array alone; with the first call's data
    // type it is the same table, on the same memory
    let n = CString::new("nodes").unwrap();
    let mut a = FFI_ArrowArray::empty();
    // SAFETY: valid pointers; a null schema is allowed.
    assert_eq!(unsafe { hm_snapshot_table(snap, n.as_ptr(), &mut a, null_mut()) }, 0, "{}", err());
    // SAFETY: exported by hm with this data type.
    let alone =
        StructArray::from(unsafe { arrow_array::ffi::from_ffi_and_data_type(a, nodes.data_type().clone()) }.unwrap());
    assert_eq!(alone, nodes);
    assert_eq!(alone.column_by_name("head").unwrap().to_data().buffers()[0].as_ptr(), head2);
    drop(alone);
    // the values are the engine's
    // SAFETY: snapshot from hm_sub_next.
    unsafe { hm_snapshot_release(snap) };
    drop((nodes, links, again));
    // the slot is held while `head` lives: run on, the values stay put
    let before: Vec<f64> = head.values().to_vec();
    for _ in 0..3 {
        // SAFETY: open session.
        assert_eq!(unsafe { hm_step(s, null_mut()) }, 1);
    }
    assert_eq!(head.values().to_vec(), before, "a held slot was overwritten");
    drop(head);
    // SAFETY: valid handles.
    unsafe {
        assert_eq!(hm_unsubscribe(s, sub), 0);
        hm_close(s);
    }
}

#[test]
fn c_stream_interface_delivers_every_step() {
    let s = open("Net3.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head", "pressure"], "nodes": ["10", "15"], "delivery": "record"}"#);
    let mut stream = FFI_ArrowArrayStream::empty();
    let t = CString::new("nodes").unwrap();
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_sub_stream(sub, t.as_ptr(), &mut stream) }, 0, "{}", err());
    // SAFETY: the stream was exported by hm.
    let reader = unsafe { RecordBatchStreamReader::from_raw(&mut stream) }.unwrap();
    let consumer = std::thread::spawn(move || {
        let mut n = 0;
        for b in reader {
            let b = b.unwrap();
            assert_eq!(b.num_rows(), 2);
            n += 1;
        }
        n
    });
    let mut steps = 0;
    // SAFETY: open session.
    while unsafe { hm_step(s, null_mut()) } == 1 {
        steps += 1;
    }
    // SAFETY: valid handles.
    unsafe { hm_close(s) };
    assert_eq!(consumer.join().unwrap(), steps);
    // SAFETY: the session is closed; the handle is freed.
    assert_eq!(unsafe { hm_unsubscribe(null_mut(), sub) }, 0);
}

extern "C" fn pause_at_ten(user: *mut c_void, snap: *const HmSnapshot) {
    let s = user as *const HmSession;
    let mut i =
        HmSnapshotInfo { step: 0, t: 0, tstep: 0, code: 0, phase: 0, seq: 0, skipped: 0, events: 0, events_dropped: 0 };
    // SAFETY: valid snapshot; the session outlives the callback thread.
    unsafe {
        assert_eq!(hm_snapshot_get_info(snap, &mut i), 0);
        if i.step == 10 {
            hm_pause(s);
        }
    }
}

#[test]
fn pause_from_a_callback_save_restore_and_commands() {
    let s = open("Net1.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head"], "delivery": "record"}"#);
    // SAFETY: the session pointer is valid for the callback's lifetime.
    assert_eq!(unsafe { hm_sub_set_callback(sub, Some(pause_at_ten), s.cast()) }, 0);
    // SAFETY: open session.
    let r = unsafe { hm_run(s, -1) };
    assert_eq!(r, 1, "paused");
    // the record ring lets the engine run at most a few steps ahead of the callback
    // SAFETY: open session.
    let t = unsafe { hm_time(s) };
    assert!(t > 0);
    // commands: EPANET's codes, and errors for bad lines
    let c = |line: &str| {
        let l = CString::new(line).unwrap();
        // SAFETY: valid pointers.
        unsafe { hm_command(s, l.as_ptr(), 3) }
    };
    assert_eq!(c("link_status 12 0"), 0);
    assert_eq!(c("link_status NOSUCH 0"), 204);
    assert_eq!(c("tank_level 2 1000"), 225);
    assert_eq!(c("frobnicate 2 1"), -1);
    let mut len = 0usize;
    // SAFETY: a null buffer of capacity 0 asks for the length.
    assert_eq!(unsafe { hm_command_log(s, null_mut(), 0, &mut len) }, -1);
    let mut log = vec![0u8; len];
    // SAFETY: the buffer has `len` bytes.
    assert_eq!(unsafe { hm_command_log(s, log.as_mut_ptr(), len, &mut len) }, 0);
    let log = String::from_utf8(log).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(log.lines().nth(1).unwrap().ends_with(" 3 link_status 12 0.0"), "{log}");
    // save, run to the end, restore, run again: the same run hash
    // SAFETY: as above.
    unsafe { hm_save_state(s, null_mut(), 0, &mut len) };
    let mut blob = vec![0u8; len];
    // SAFETY: the buffer has `len` bytes.
    assert_eq!(unsafe { hm_save_state(s, blob.as_mut_ptr(), len, &mut len) }, 0);
    let hash = |s| {
        let (mut n, mut h, mut lc) = (0u32, 0u64, 0i32);
        // SAFETY: valid pointers.
        assert_eq!(unsafe { hm_run_hash(s, &mut n, &mut h, &mut lc) }, 0);
        (n, h, lc)
    };
    // SAFETY: open session.
    assert_eq!(unsafe { hm_run(s, -1) }, 0);
    let end = hash(s);
    let s2 = open("Net1.inp", "");
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_restore_state(s2, blob.as_ptr(), blob.len()) }, 0, "{}", err());
    // SAFETY: open session.
    assert_eq!(unsafe { hm_run(s2, -1) }, 0);
    assert_eq!(hash(s2), end);
    // SAFETY: valid handles; the callback thread ends with the stream.
    unsafe {
        hm_close(s);
        assert_eq!(hm_unsubscribe(null_mut(), sub), 0);
        hm_close(s2);
    }
}

#[test]
fn errors_are_reported() {
    let bad = CString::new("[JUNCTIONS]\nJ1 x\n").unwrap();
    let mut s = null_mut();
    // SAFETY: valid pointers.
    let n = bad.as_bytes().len();
    assert_eq!(unsafe { hm_open(bad.as_ptr().cast(), n, std::ptr::null(), 0, 0, &mut s) }, 0);
    // SAFETY: open session.
    unsafe {
        assert_eq!(hm_open_error(s), 200);
        assert_eq!(hm_step(s, null_mut()), 0);
        let mut sub = null_mut();
        assert_eq!(hm_subscribe(s, std::ptr::null(), &mut sub), -1);
        assert!(err().contains("did not open"), "{}", err());
        hm_close(s);
    }
    // a bad setting is an error, not a session
    let path = CString::new(root().join("corpus/networks/Net1.inp").to_str().unwrap()).unwrap();
    let set = CString::new("FOO=1").unwrap();
    let mut s = null_mut();
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_open_file(path.as_ptr(), set.as_ptr(), 0, 0, &mut s) }, -1);
    assert!(err().contains("unknown key FOO"), "{}", err());
}

#[test]
fn kept_snapshots_stall_record_mode_with_a_clear_error() {
    // the reader keeps every snapshot on the engine's own thread
    let s = open("Net1.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head"], "delivery": "record", "slots": 3}"#);
    let mut kept = vec![];
    let t0 = std::time::Instant::now();
    let mut r;
    loop {
        // SAFETY: open session.
        r = unsafe { hm_step(s, null_mut()) };
        if r != 1 {
            break;
        }
        let mut snap = null_mut();
        // SAFETY: valid pointers.
        if unsafe { hm_sub_next(sub, 0, &mut snap) } == 1 {
            kept.push(snap);
        }
    }
    assert_eq!(r, -1, "a stall is an error, not a hang");
    let e = err();
    assert!(e.contains("stalled") && e.contains("all 3 ring slots"), "{e}");
    assert!(t0.elapsed() < std::time::Duration::from_secs(10));
    // releasing them lets the run go on
    for k in kept {
        // SAFETY: snapshots from hm_sub_next.
        unsafe { hm_snapshot_release(k) };
    }
    let mut steps = 0;
    // SAFETY: open session.
    while unsafe { hm_step(s, null_mut()) } == 1 {
        let mut snap = null_mut();
        // SAFETY: valid pointers.
        if unsafe { hm_sub_next(sub, 0, &mut snap) } == 1 {
            // SAFETY: from hm_sub_next.
            unsafe { hm_snapshot_release(snap) };
        }
        steps += 1;
    }
    assert!(steps > 10);
    // SAFETY: valid handles.
    unsafe {
        hm_close(s);
        hm_unsubscribe(null_mut(), sub);
    }
}

struct Keep(std::sync::Mutex<Vec<(FFI_ArrowArray, FFI_ArrowSchema)>>, std::sync::atomic::AtomicBool);

extern "C" fn keep_arrays(user: *mut c_void, snap: *const HmSnapshot) {
    // SAFETY: `user` is a &Keep that outlives the callback thread.
    let k = unsafe { &*(user as *const Keep) };
    let n = CString::new("nodes").unwrap();
    let mut a = FFI_ArrowArray::empty();
    let mut sc = FFI_ArrowSchema::empty();
    // SAFETY: valid pointers; the arrays are kept, so the slot stays held.
    assert_eq!(unsafe { hm_snapshot_table(snap, n.as_ptr(), &mut a, &mut sc) }, 0);
    if k.1.load(std::sync::atomic::Ordering::SeqCst) {
        k.0.lock().unwrap().push((a, sc));
    }
}

#[test]
fn a_callback_keeping_arrays_stalls_with_a_clear_error() {
    let s = open("Net1.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head"], "delivery": "record", "slots": 2}"#);
    let keep = Box::new(Keep(std::sync::Mutex::new(vec![]), std::sync::atomic::AtomicBool::new(true)));
    let kp: *const Keep = &*keep;
    // SAFETY: `keep` outlives the callback thread (joined below).
    assert_eq!(unsafe { hm_sub_set_callback(sub, Some(keep_arrays), kp as *mut c_void) }, 0);
    // SAFETY: open session.
    assert_eq!(unsafe { hm_run(s, -1) }, -1);
    assert!(err().contains("stalled"), "{}", err());
    // stop keeping, release the kept arrays (dropping them calls release),
    // then finish
    keep.1.store(false, std::sync::atomic::Ordering::SeqCst);
    keep.0.lock().unwrap().clear();
    // SAFETY: open session.
    assert_eq!(unsafe { hm_run(s, -1) }, 0, "{}", err());
    // SAFETY: valid handles.
    unsafe {
        hm_close(s);
        hm_unsubscribe(null_mut(), sub);
    }
    drop(keep);
}

/// Every warning waiting in the session.
fn warnings(s: *mut HmSession) -> Vec<String> {
    std::iter::from_fn(|| {
        // SAFETY: open session; the string is copied before the next call.
        let w = unsafe { hm_warning(s) };
        // SAFETY: a valid C string if not null.
        (!w.is_null()).then(|| unsafe { CStr::from_ptr(w) }.to_string_lossy().into_owned())
    })
    .collect()
}

#[test]
fn a_requested_quality_analysis_warns_once() {
    // Net1 asks for chlorine; coverage_dw_si has `Quality None`
    for (net, want) in [("Net1.inp", 1), ("coverage_dw_si.inp", 0)] {
        let s = open(net, "");
        let w = warnings(s);
        assert_eq!(w.len(), want, "{net}: {w:?}");
        assert!(w.iter().all(|w| w.contains("(chemical)") && w.contains("hydraulics only")), "{net}: {w:?}");
        // SAFETY: open session.
        assert_eq!(unsafe { hm_run(s, -1) }, 0, "{}", err());
        assert_eq!(warnings(s), Vec::<String>::new(), "{net}: not again while running");
        // SAFETY: open session, not used afterwards.
        unsafe { hm_close(s) };
    }
}

#[test]
fn kept_display_frames_give_a_warning() {
    let s = open("Net1.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head"], "delivery": "display", "slots": 2}"#);
    let mut kept = vec![];
    let mut warning = None;
    // SAFETY: valid pointers throughout.
    unsafe {
        while hm_step(s, null_mut()) == 1 {
            let mut snap = null_mut();
            if hm_sub_next(sub, 0, &mut snap) == 1 {
                kept.push(snap);
            }
            let w = hm_warning(s);
            if !w.is_null() {
                warning = Some(CStr::from_ptr(w).to_string_lossy().into_owned());
            }
        }
    }
    let w = warning.expect("a warning");
    assert!(w.contains("all 2 ring slots are held"), "{w}");
    assert_eq!(kept.len(), 2, "display frames stop, the run does not");
    // SAFETY: valid handles.
    unsafe {
        for k in kept {
            hm_snapshot_release(k);
        }
        hm_close(s);
        hm_unsubscribe(null_mut(), sub);
    }
}

static DELIVERED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

extern "C" fn slow_count(_: *mut c_void, _: *const HmSnapshot) {
    std::thread::sleep(std::time::Duration::from_millis(20));
    DELIVERED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

#[test]
fn callbacks_have_delivered_everything_when_the_run_or_close_streams_returns() {
    use std::sync::atomic::Ordering::SeqCst;
    let s = open("Net1.inp", "");
    let sub = subscribe(s, r#"{"fields": ["head"], "delivery": "record", "slots": 16}"#);
    DELIVERED.store(0, SeqCst);
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_sub_set_callback(sub, Some(slow_count), null_mut()) }, 0);
    let mut steps = 0;
    // SAFETY: open session.
    while unsafe { hm_step(s, null_mut()) } == 1 {
        steps += 1;
        if steps == 10 {
            break;
        }
    }
    // mid-run: close the streams; every snapshot taken so far is delivered
    // SAFETY: open session.
    assert_eq!(unsafe { hm_close_streams(s) }, 0);
    assert_eq!(DELIVERED.load(SeqCst), 10);
    // a new subscription, then run to the end: hm_run returns after delivery
    let sub2 = subscribe(s, r#"{"fields": ["head"], "delivery": "record", "slots": 16}"#);
    DELIVERED.store(0, SeqCst);
    // SAFETY: valid pointers.
    assert_eq!(unsafe { hm_sub_set_callback(sub2, Some(slow_count), null_mut()) }, 0);
    // SAFETY: open session.
    assert_eq!(unsafe { hm_run(s, -1) }, 0);
    assert_eq!(DELIVERED.load(SeqCst), 27 - 10);
    // SAFETY: valid handles.
    unsafe {
        assert_eq!(hm_unsubscribe(s, sub), 0);
        assert_eq!(hm_unsubscribe(s, sub2), 0);
        hm_close(s);
    }
}
