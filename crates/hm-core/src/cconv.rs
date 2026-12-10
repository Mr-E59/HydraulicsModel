//! C's conversions of a `double` to `int` and `long`, as EPANET's reference
//! build performs them (gcc on x86-64: `cvttsd2si`). Truncation toward
//! zero; a value out of range, or NaN, gives the "integer indefinite"
//! value, the type's minimum. C leaves that case undefined, but the
//! reference results depend on it (an input time of 1e20 hours makes a
//! control time of `i64::MIN`, not `i64::MAX` as Rust's saturating `as`
//! would). Found by the importer fuzz test (M9).

/// `(int)x` on x86-64.
pub fn c_int(x: f64) -> i32 {
    // NaN is in no range; -2147483649.0 itself truncates out of range, but
    // Rust's saturation gives i32::MIN for it too
    if (-2147483649.0..2147483648.0).contains(&x) { x as i32 } else { i32::MIN }
}

/// `(long)x` on x86-64 Linux (64-bit `long`).
pub fn c_long(x: f64) -> i64 {
    if (-9223372036854775808.0..9223372036854775808.0).contains(&x) { x as i64 } else { i64::MIN }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_cvttsd2si() {
        assert_eq!(c_int(2.9), 2);
        assert_eq!(c_int(-2.9), -2);
        assert_eq!(c_int(2147483647.9), 2147483647);
        assert_eq!(c_int(2147483648.0), i32::MIN);
        assert_eq!(c_int(-2147483648.9), -2147483648);
        assert_eq!(c_int(-2147483649.0), i32::MIN);
        assert_eq!(c_int(f64::NAN), i32::MIN);
        assert_eq!(c_long(3.6e23), i64::MIN);
        assert_eq!(c_long(-9223372036854775808.0), i64::MIN);
        assert_eq!(c_long(9.2e18), 9200000000000000000);
        assert_eq!(c_long(f64::INFINITY), i64::MIN);
    }
}
