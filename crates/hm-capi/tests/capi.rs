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
