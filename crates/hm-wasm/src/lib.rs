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
    #[test]
    fn portable() {
        assert_eq!(super::determinism_mode(), "portable");
        let _ = hm_inp::InpSource;
    }
}
