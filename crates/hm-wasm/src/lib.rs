//! WebAssembly API (milestone M8): `load_inp(text)`, `step()`, `heads()`,
//! `flows()`, `save_state()`, `restore_state()`, using the portable
//! (soft-libm) mode. Not a default workspace member; M1 only fixes the crate.
#![forbid(unsafe_code)]

/// Engine version, for the host page to display.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Proves the core and the importer link into the WASM build.
pub fn determinism_mode() -> &'static str {
    // WASM always runs the portable mode (no glibc).
    hm_core::Mode::Portable.name()
}

#[cfg(test)]
mod tests {
    use hm_core::ModelSource;

    #[test]
    fn portable_import() {
        assert_eq!(super::determinism_mode(), "portable");
        let inp =
            b"[JUNCTIONS]\nJ1 10 1\n[RESERVOIRS]\nR1 100\n[PIPES]\nP1 R1 J1 100 12 100\n[EMITTERS]\nJ1 0.5\n[END]\n";
        let m = hm_inp::InpSource::new(hm_core::Mode::Portable).load(inp).unwrap();
        assert_eq!(m.nodes.len(), 2);
        assert!(m.nodes.ke[0] > 0.0); // emitter conversion goes through the soft libm's pow
    }
}
