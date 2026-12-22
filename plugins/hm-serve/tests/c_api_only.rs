//! M13 rule (docs/INTEGRATION.md §10, CLAUDE.md): hm-serve uses only the
//! public C API, never the engine's internals.
//!
//! hm-serve links hm-capi as a Rust crate (the same library a C program
//! links), so this test checks the source:
//! - the only hm crate it depends on is hm-capi;
//! - only `src/capi.rs` names it (`use hm_capi as c;`), and every item it
//!   reaches through it is a function declared in `include/hm.h` or one of
//!   the header's opaque handle and info types;
//! - no source names hm-core, hm-stream, hm-run or hm-capi's Rust modules.

use std::collections::BTreeSet;
use std::path::Path;

fn dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Identifiers that follow `prefix` in `text` (where `prefix` starts a
/// word).
fn after(text: &str, prefix: &str) -> Vec<String> {
    text.match_indices(prefix)
        .filter(|(i, _)| !text[..*i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        .map(|(i, _)| text[i + prefix.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect())
        .collect()
}

#[test]
fn hm_serve_uses_only_the_public_c_api() {
    let header = std::fs::read_to_string(dir().join("../../crates/hm-capi/include/hm.h")).unwrap();
    // the header's functions: every `hm_name(`
    let allowed: BTreeSet<String> = after(&header, "hm_")
        .into_iter()
        .map(|n| format!("hm_{n}"))
        .filter(|n| header.contains(&format!("{n}(")))
        .collect();
    assert!(allowed.len() >= 30 && allowed.contains("hm_sub_next"), "{allowed:?}");
    // the opaque handles and plain info structs the header declares
    let types = [
        ("HmSession", "hm_session"),
        ("HmSubscription", "hm_subscription"),
        ("HmSnapshot", "hm_snapshot"),
        ("HmStepInfo", "hm_step_info"),
        ("HmSnapshotInfo", "hm_snapshot_info"),
    ];
    for (_, c) in types {
        assert!(header.contains(c), "{c} not in hm.h");
    }

    let cargo = std::fs::read_to_string(dir().join("Cargo.toml")).unwrap();
    let hm_deps: Vec<&str> = cargo.lines().filter(|l| l.trim_start().starts_with("hm-")).collect();
    assert_eq!(hm_deps.len(), 1, "hm crates in Cargo.toml: {hm_deps:?}");
    assert!(hm_deps[0].trim_start().starts_with("hm-capi"));

    let mut used = BTreeSet::new();
    for e in std::fs::read_dir(dir().join("src")).unwrap() {
        let p = e.unwrap().path();
        let src = std::fs::read_to_string(&p).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        for bad in ["hm_core", "hm_stream", "hm_run::", "hm_inp", "hm_oracle_format", "hm_capi::"] {
            assert!(!src.contains(bad), "{name} names {bad}");
        }
        if name == "capi.rs" {
            assert!(src.contains("use hm_capi as c;"));
            used.extend(after(&src, "c::"));
        } else {
            assert!(!src.contains("hm_capi"), "{name} names hm_capi: only capi.rs may");
            // the Windows pipe's system calls are the one other unsafe code
            let checked = src.split("mod pipe {").next().unwrap();
            assert!(!checked.contains("unsafe"), "{name} has unsafe code: only capi.rs (and the Windows pipe) may");
        }
    }
    let types: BTreeSet<&str> = types.iter().map(|(r, _)| *r).collect();
    for u in &used {
        assert!(allowed.contains(u) || types.contains(u.as_str()), "capi.rs uses c::{u}, which is not in hm.h");
    }
    assert!(used.len() >= 25, "{used:?}");
    eprintln!("hm-serve uses {} items of the C API, all in hm.h", used.len());
}
