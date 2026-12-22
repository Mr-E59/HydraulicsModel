//! Every transcendental function the engine needs, behind one trait.
//!
//! `hm-core` never calls `f64::powf`, `ln` or `exp` directly (clippy denies
//! it, see `clippy.toml`). It calls a [`Libm`] instead, one call site per
//! EPANET call site, so the determinism mode decides which implementation
//! produces the bits:
//!
//! | mode | implementation | expected bits |
//! |---|---|---|
//! | D0 | [`SystemLibm`]: the platform libm (glibc on the reference platform) | identical to the EPANET oracle |
//! | portable (D1+, WASM) | [`SoftLibm`]: the pinned `libm` crate | identical across OSes, CPUs and WASM |
//!
//! `sqrt` is not here: IEEE-754 requires it to be correctly rounded, so every
//! platform gives the same bits.
#![forbid(unsafe_code)]

/// The transcendental functions EPANET's hydraulics call (`pow`, `log`, `exp`).
///
/// Implementations must be pure functions of their arguments.
pub trait Libm {
    /// C `pow(x, y)`.
    fn pow(&self, x: f64, y: f64) -> f64;
    /// C `log(x)` (natural logarithm).
    fn log(&self, x: f64) -> f64;
    /// C `exp(x)`.
    fn exp(&self, x: f64) -> f64;
}

/// The platform's libm, as the C oracle uses it. Required for D0, which is
/// defined only on the reference platform (x86-64 Linux, glibc 2.39).
///
/// Rust's `f64::powf`, `ln` and `exp` lower to calls to the C library's
/// `pow`, `log` and `exp` when the arguments are not compile-time constants.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemLibm;

#[allow(clippy::disallowed_methods)] // the one sanctioned call site
impl Libm for SystemLibm {
    #[inline]
    fn pow(&self, x: f64, y: f64) -> f64 {
        x.powf(y)
    }
    #[inline]
    fn log(&self, x: f64) -> f64 {
        x.ln()
    }
    #[inline]
    fn exp(&self, x: f64) -> f64 {
        x.exp()
    }
}

/// A software libm compiled into the binary (the `libm` crate, version pinned
/// in `Cargo.lock`). Gives the same bits on every OS, CPU and in WASM, but not
/// the same bits as glibc, so it cannot reach D0.
#[derive(Clone, Copy, Debug, Default)]
pub struct SoftLibm;

impl Libm for SoftLibm {
    #[inline]
    fn pow(&self, x: f64, y: f64) -> f64 {
        libm::pow(x, y)
    }
    #[inline]
    fn log(&self, x: f64) -> f64 {
        libm::log(x)
    }
    #[inline]
    fn exp(&self, x: f64) -> f64 {
        libm::exp(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exact cases every correct libm must get right.
    fn exact_cases(m: &dyn Libm) {
        assert_eq!(m.pow(2.0, 10.0), 1024.0);
        assert_eq!(m.pow(9.0, 0.5), 3.0);
        assert_eq!(m.pow(1.5, 0.0), 1.0);
        assert_eq!(m.log(1.0), 0.0);
        assert_eq!(m.exp(0.0), 1.0);
    }

    #[test]
    fn system_exact() {
        exact_cases(&SystemLibm);
    }

    #[test]
    fn soft_exact() {
        exact_cases(&SoftLibm);
    }

    /// Pins the soft libm's bits for EPANET-typical arguments (Hazen-Williams
    /// exponent 1.852, Darcy-Weisbach logs, an exp), so a `libm` crate update
    /// that changes results fails here rather than in the portable hashes.
    #[test]
    fn soft_bits_pinned() {
        let m = SoftLibm;
        assert_eq!(m.pow(0.123456789, 1.852).to_bits(), POW_BITS);
        assert_eq!(m.log(123.456).to_bits(), LOG_BITS);
        assert_eq!(m.exp(-2.5).to_bits(), EXP_BITS);
    }
    const POW_BITS: u64 = 0x3f95_4559_26e1_d036;
    const LOG_BITS: u64 = 0x4013_4377_4f3e_2362;
    const EXP_BITS: u64 = 0x3fb5_0385_c094_f425;

    /// On the reference platform glibc's pow (accurate to about 0.52 ULP
    /// since glibc 2.28, but not guaranteed correctly rounded) gives a result
    /// one ULP away from the soft libm for this input: the reason D0 and the
    /// portable mode are separate.
    #[test]
    #[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
    fn system_differs_from_soft_by_one_ulp() {
        let x = std::hint::black_box(0.123456789);
        assert_eq!(SystemLibm.pow(x, 1.852).to_bits(), 0x3f95_4559_26e1_d037);
        assert_eq!(SystemLibm.pow(x, 1.852).to_bits() - SoftLibm.pow(x, 1.852).to_bits(), 1);
    }
}
