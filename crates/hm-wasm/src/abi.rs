//! The exported functions a JavaScript host calls (docs/WASM_API.md).
//!
//! Data crosses the boundary through two byte buffers owned by this
//! module: the host asks for an input buffer of some length (`hm_in`),
//! writes into WASM memory there, and calls a function that reads it; a
//! function that returns bytes leaves them in the output buffer, whose
//! address and length the host reads with `hm_out_ptr` / `hm_out_len`.
//! Rust never dereferences a pointer from the host, so there is no
//! `unsafe` block here. The only unsafe-flagged items are the
//! `#[unsafe(no_mangle)]` attributes that keep the export names.
//!
//! One session at a time (WASM instances are single-threaded). Functions
//! returning `i32` give 0 or a positive count on success and -1 on failure;
//! `hm_error` then puts the message in the output buffer.
#![allow(unsafe_code)]

use crate::{Session, Step};
use hm_oracle_format::Level;
use std::cell::RefCell;

thread_local! {
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static LAST: RefCell<Option<Step>> = const { RefCell::new(None) };
    static ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

fn put(bytes: &[u8]) {
    OUTPUT.with_borrow_mut(|o| {
        o.clear();
        o.extend_from_slice(bytes);
    });
}

fn fail(msg: impl Into<String>) -> i32 {
    ERROR.with_borrow_mut(|e| *e = msg.into());
    -1
}

/// Run `f` on the loaded session.
fn with_session<T>(f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
    SESSION.with_borrow_mut(|s| match s {
        Some(s) => f(s),
        None => Err("no model loaded (call hm_load first)".into()),
    })
}

fn f64s(v: &[f64]) -> i32 {
    OUTPUT.with_borrow_mut(|o| {
        o.clear();
        for x in v {
            o.extend_from_slice(&x.to_le_bytes());
        }
    });
    v.len() as i32
}

/// Make the input buffer `len` bytes long and return its address.
#[unsafe(no_mangle)]
pub extern "C" fn hm_in(len: u32) -> *mut u8 {
    INPUT.with_borrow_mut(|i| {
        i.clear();
        i.resize(len as usize, 0);
        i.as_mut_ptr()
    })
}

/// Address of the output buffer.
#[unsafe(no_mangle)]
pub extern "C" fn hm_out_ptr() -> *const u8 {
    OUTPUT.with_borrow(|o| o.as_ptr())
}

/// Length of the output buffer.
#[unsafe(no_mangle)]
pub extern "C" fn hm_out_len() -> u32 {
    OUTPUT.with_borrow(|o| o.len() as u32)
}

/// The last error message, into the output buffer; returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn hm_error() -> i32 {
    let e = ERROR.with_borrow(|e| e.clone());
    put(e.as_bytes());
    e.len() as i32
}

/// The engine version, into the output buffer; returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn hm_version() -> i32 {
    put(crate::version().as_bytes());
    crate::version().len() as i32
}

/// `load_inp`. The input buffer holds the `.inp` text (`text_len` bytes),
/// then optional `KEY=VALUE` settings, one per line, then optionally a line
/// `--commands` and a command log (docs/COMMANDS.md). `level`: 0 = hashes,
/// 1 = full arrays in the dump. Returns 0; an input or set-up error is not
/// a failure (see `hm_open_error`).
#[unsafe(no_mangle)]
pub extern "C" fn hm_load(text_len: u32, level: u32) -> i32 {
    let level = match level {
        0 => Level::Hashes,
        1 => Level::Full,
        _ => return fail("level must be 0 (hashes) or 1 (full)"),
    };
    let r = INPUT.with_borrow(|i| {
        let n = (text_len as usize).min(i.len());
        let (text, rest) = i.split_at(n);
        let rest = std::str::from_utf8(rest).map_err(|_| "settings are not UTF-8".to_string())?;
        // settings, then optionally a `--commands` line and a command log
        let (sets, commands) = match rest.split_once("--commands\n") {
            Some((a, b)) => (a, b),
            None => (rest, ""),
        };
        let settings: Vec<&str> = sets.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        Session::load_inp_with(text, &settings, commands, level)
    });
    LAST.with_borrow_mut(|l| *l = None);
    match r {
        Ok(s) => {
            SESSION.with_borrow_mut(|x| *x = Some(s));
            0
        }
        Err(e) => {
            SESSION.with_borrow_mut(|x| *x = None);
            fail(e)
        }
    }
}

/// EPANET's error code if the input or set-up failed, else 0.
#[unsafe(no_mangle)]
pub extern "C" fn hm_open_error() -> i32 {
    with_session(|s| Ok(s.open_error().unwrap_or(0))).unwrap_or(0)
}

/// The session's next warning into the output buffer (after `hm_load`: the
/// input asks for a quality analysis hm does not run); returns its length,
/// 0 if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn hm_warning() -> i32 {
    let w = with_session(|s| Ok(s.take_warning())).unwrap_or(None).unwrap_or_default();
    put(w.as_bytes());
    w.len() as i32
}

/// The model hash a state blob for this model carries (0 if none).
#[unsafe(no_mangle)]
pub extern "C" fn hm_model_hash() -> u64 {
    with_session(|s| Ok(s.model_hash().unwrap_or(0))).unwrap_or(0)
}

/// `step`: 1 if a step ran, 0 if the run had ended, -1 on failure.
#[unsafe(no_mangle)]
pub extern "C" fn hm_step() -> i32 {
    match with_session(|s| s.step()) {
        Ok(Some(st)) => {
            LAST.with_borrow_mut(|l| *l = Some(st));
            1
        }
        Ok(None) => 0,
        Err(e) => fail(e),
    }
}

fn last() -> Step {
    LAST.with_borrow(|l| l.unwrap_or(Step { t: 0, tstep: 0, run_code: 0, next_code: 0 }))
}

/// Time of the last solved step (s).
#[unsafe(no_mangle)]
pub extern "C" fn hm_step_t() -> i64 {
    last().t
}

/// Time to the next step (s) after the last step; 0 at the end.
#[unsafe(no_mangle)]
pub extern "C" fn hm_step_tstep() -> i64 {
    last().tstep
}

/// `EN_runH` code of the last step.
#[unsafe(no_mangle)]
pub extern "C" fn hm_step_run_code() -> i32 {
    last().run_code
}

/// `heads`: node heads of the last solved step as f64 LE into the output
/// buffer; returns the count.
#[unsafe(no_mangle)]
pub extern "C" fn hm_heads() -> i32 {
    with_session(|s| Ok(f64s(s.heads()))).unwrap_or_else(fail)
}

/// `flows`: link flows of the last solved step, as `hm_heads`.
#[unsafe(no_mangle)]
pub extern "C" fn hm_flows() -> i32 {
    with_session(|s| Ok(f64s(s.flows()))).unwrap_or_else(fail)
}

/// Node IDs, one per line, into the output buffer; returns the count.
#[unsafe(no_mangle)]
pub extern "C" fn hm_node_ids() -> i32 {
    with_session(|s| {
        let ids = s.ids().0;
        put(ids.join("\n").as_bytes());
        Ok(ids.len() as i32)
    })
    .unwrap_or_else(fail)
}

/// Link IDs, as `hm_node_ids`.
#[unsafe(no_mangle)]
pub extern "C" fn hm_link_ids() -> i32 {
    with_session(|s| {
        let ids = s.ids().1;
        put(ids.join("\n").as_bytes());
        Ok(ids.len() as i32)
    })
    .unwrap_or_else(fail)
}

/// `save_state`: the state blob into the output buffer; returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn hm_save_state() -> i32 {
    match with_session(|s| s.save_state()) {
        Ok(b) => {
            put(&b);
            b.len() as i32
        }
        Err(e) => fail(e),
    }
}

/// `restore_state` from the first `len` bytes of the input buffer (a blob
/// from `hm_save_state` or from native `hm run --pause-at`). Returns the
/// step the run continues at.
#[unsafe(no_mangle)]
pub extern "C" fn hm_restore_state(len: u32) -> i32 {
    let blob = INPUT.with_borrow(|i| i[..(len as usize).min(i.len())].to_vec());
    match with_session(|s| s.restore_state(&blob)) {
        Ok(chain) => chain.step as i32,
        Err(e) => fail(e),
    }
}

/// Run to the end and put the `.eor` dump into the output buffer; returns
/// its length. The session is closed.
#[unsafe(no_mangle)]
pub extern "C" fn hm_finish() -> i32 {
    let Some(s) = SESSION.with_borrow_mut(Option::take) else {
        return fail("no model loaded (call hm_load first)");
    };
    match s.finish() {
        Ok((_, bytes)) => {
            put(&bytes);
            bytes.len() as i32
        }
        Err(e) => fail(e),
    }
}

/// Subscribe with the JSON spec in the input buffer (`len` bytes;
/// docs/BINDINGS.md). Returns the subscription's number.
#[unsafe(no_mangle)]
pub extern "C" fn hm_subscribe(len: u32) -> i32 {
    let json = INPUT.with_borrow(|i| String::from_utf8_lossy(&i[..(len as usize).min(i.len())]).into_owned());
    match with_session(|s| s.subscribe(&json)) {
        Ok(k) => k as i32,
        Err(e) => fail(e),
    }
}

/// End subscription `k`.
#[unsafe(no_mangle)]
pub extern "C" fn hm_unsubscribe(k: u32) -> i32 {
    match with_session(|s| s.unsubscribe(k)) {
        Ok(()) => 0,
        Err(e) => fail(e),
    }
}

/// The field names of subscription `k`, one per line, into the output
/// buffer; returns their number.
#[unsafe(no_mangle)]
pub extern "C" fn hm_sub_fields(k: u32) -> i32 {
    match with_session(|s| s.sub_fields(k)) {
        Ok(f) => {
            put(f.join("\n").as_bytes());
            f.len() as i32
        }
        Err(e) => fail(e),
    }
}

/// 1 if the last step gave subscription `k` a frame, else 0. With a frame,
/// the output buffer holds its step, t, tstep, code and seq as five f64.
#[unsafe(no_mangle)]
pub extern "C" fn hm_sub_frame(k: u32) -> i32 {
    match with_session(|s| Ok(s.frame(k)?.map(|f| f.meta.clone()))) {
        Ok(None) => 0,
        Ok(Some(m)) => {
            f64s(&[m.step as f64, m.t as f64, m.tstep as f64, m.code as f64, m.seq as f64]);
            1
        }
        Err(e) => fail(e),
    }
}

/// Address in WASM memory of field `i` of subscription `k`'s frame: f64
/// values (codes and integers as f64 too), valid until the next step.
#[unsafe(no_mangle)]
pub extern "C" fn hm_sub_ptr(k: u32, i: u32) -> u32 {
    with_session(|s| Ok(s.frame(k)?.map_or(0, |f| f.column_addr(i as usize).0 as u32))).unwrap_or(0)
}

/// Number of f64 values of field `i` of subscription `k`'s frame.
#[unsafe(no_mangle)]
pub extern "C" fn hm_sub_len(k: u32, i: u32) -> i32 {
    match with_session(|s| Ok(s.frame(k)?.map_or(0, |f| f.column_addr(i as usize).1 as i32))) {
        Ok(n) => n,
        Err(e) => fail(e),
    }
}

/// Table (name in the input buffer, `len` bytes) of subscription `k`'s
/// frame as Arrow IPC stream bytes, into the output buffer; returns the
/// length.
#[unsafe(no_mangle)]
pub extern "C" fn hm_sub_ipc(k: u32, len: u32) -> i32 {
    let table = INPUT.with_borrow(|i| String::from_utf8_lossy(&i[..(len as usize).min(i.len())]).into_owned());
    match with_session(|s| s.frame_ipc(k, &table)) {
        Ok(b) => {
            put(&b);
            b.len() as i32
        }
        Err(e) => fail(e),
    }
}

/// Choose the session's units: the input buffer (`len` bytes) holds
/// `metric`, `model` or `internal`, optionally followed by a space and a
/// metric flow unit (`metric CMH`).
#[unsafe(no_mangle)]
pub extern "C" fn hm_set_units(len: u32) -> i32 {
    let t = INPUT.with_borrow(|i| String::from_utf8_lossy(&i[..(len as usize).min(i.len())]).into_owned());
    let mut w = t.split_whitespace();
    let (u, f) = (w.next().unwrap_or(""), w.next());
    match with_session(|s| s.set_units(u, f)) {
        Ok(()) => 0,
        Err(e) => fail(e),
    }
}

/// Apply the command in the input buffer (`len` bytes; `KIND ID [INDEX]
/// VALUE [VALUE]`, session units). Returns EPANET's code (0 = applied).
#[unsafe(no_mangle)]
pub extern "C" fn hm_command(len: u32, client: u32) -> i32 {
    let t = INPUT.with_borrow(|i| String::from_utf8_lossy(&i[..(len as usize).min(i.len())]).into_owned());
    match with_session(|s| s.command(&t, client)) {
        Ok(c) => c,
        Err(e) => fail(e),
    }
}

/// The command log as text, into the output buffer; returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn hm_command_log() -> i32 {
    match with_session(|s| s.command_log()) {
        Ok(t) => {
            put(t.as_bytes());
            t.len() as i32
        }
        Err(e) => fail(e),
    }
}
