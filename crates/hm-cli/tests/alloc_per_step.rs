//! M9: no heap allocation inside a time step. Every corpus case that runs
//! is opened and set up, then its steps (`EN_runH` + `EN_nextH` through
//! `hm_core::Simulation`) run under a counting global allocator: after the
//! first step, the count must not grow. (The first step is excluded only
//! for lazily sized buffers; none exist today, and the test reports it.)
//!
//! In release builds (`tools/check.sh` runs it so) every case runs to its
//! end; a debug build (plain `cargo test`) stops each case after 500 steps
//! and skips the grid.
//!
//! Needs `tools/setup.sh` (corpus fetched).

use hm_core::Simulation;
use hm_run::engine;
use serde_json::Value;
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};

/// Counts the allocations and reallocations of the thread that runs the
/// steps (other threads, e.g. the test harness's own, are not counted).
struct Counting;

thread_local! {
    static ALLOCS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn count() {
    // try_with: the slot may be gone while a thread exits
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

fn allocs() -> u64 {
    ALLOCS.with(|c| c.get())
}

// SAFETY: forwards to the system allocator unchanged; only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

#[test]
fn no_allocation_inside_a_step() {
    let r = root();
    let cases: Value = serde_json::from_slice(&std::fs::read(r.join("corpus/cases.json")).unwrap()).unwrap();
    let max_steps: u64 = if cfg!(debug_assertions) { 500 } else { u64::MAX };
    let mut failures = vec![];
    let mut checked = 0;
    for c in cases["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        if cfg!(debug_assertions) && name.starts_with("grid") {
            continue; // minutes of set-up in a debug build; run in release
        }
        let input = std::fs::read(r.join("corpus").join(c["inp"].as_str().unwrap())).unwrap();
        let settings: Vec<(String, String)> =
            c["set"].as_array().unwrap().iter().map(|s| engine::parse_setting(s.as_str().unwrap()).unwrap()).collect();
        let Some(model) = engine::import_model(&input, &settings, hm_core::Mode::D0).unwrap() else { continue };
        let Ok(mut sim) = Simulation::open(model, hm_core::Mode::D0) else { continue };
        let mut steps = 0u64;
        let mut first = None;
        let mut grew_at = None;
        loop {
            let before = allocs();
            let r = sim.run_h();
            let (tstep, ne) = sim.next_h().unwrap();
            let n = allocs() - before;
            if steps == 0 {
                first = Some(n);
            } else if n > 0 && grew_at.is_none() {
                grew_at = Some((steps, sim.time(), n));
            }
            steps += 1;
            if r.code > 100 || ne > 100 || tstep <= 0 || steps >= max_steps {
                break;
            }
        }
        checked += 1;
        if first.unwrap_or(0) > 0 {
            eprintln!("{name}: {} allocation(s) in the first step", first.unwrap());
        }
        if let Some((k, t, n)) = grew_at {
            failures.push(format!("{name}: {n} allocation(s) in step {k} (t = {t} s)"));
        }
    }
    eprintln!("{checked} cases checked");
    assert!(checked >= 40, "only {checked} cases ran");
    assert!(failures.is_empty(), "allocations inside steps:\n{}", failures.join("\n"));
}
