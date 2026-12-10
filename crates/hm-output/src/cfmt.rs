//! The few `printf` conversions EPANET's report uses, with glibc's output:
//! `%.Nf`, `%.Ne` (exponent of at least two digits) and the width,
//! justification and precision rules for strings and numbers.
//!
//! Rust's fixed-precision formatting rounds the exact binary value to
//! nearest, ties to even, as glibc does; only the exponent style and the
//! spelling of NaN and infinity differ, and are converted here.

/// `nan`, `-nan`, `inf` or `-inf` as glibc prints them, or `None`.
fn special(x: f64) -> Option<String> {
    if x.is_nan() {
        Some(if x.is_sign_negative() { "-nan" } else { "nan" }.into())
    } else if x.is_infinite() {
        Some(if x < 0.0 { "-inf" } else { "inf" }.into())
    } else {
        None
    }
}

/// `%.{prec}f`.
pub fn f(x: f64, prec: usize) -> String {
    special(x).unwrap_or_else(|| format!("{x:.prec$}"))
}

/// `%.{prec}e`.
pub fn e(x: f64, prec: usize) -> String {
    if let Some(s) = special(x) {
        return s;
    }
    let s = format!("{x:.prec$e}");
    let (mant, exp) = s.split_once('e').expect("exponent");
    let (sign, digits) = match exp.strip_prefix('-') {
        Some(d) => ('-', d),
        None => ('+', exp),
    };
    format!("{mant}e{sign}{digits:0>2}")
}

/// `%{w}s`: right-justified in `w` columns (never truncated).
pub fn rjust(s: &str, w: usize) -> String {
    format!("{s:>w$}")
}

/// `%-{w}s`: left-justified in `w` columns (never truncated).
pub fn ljust(s: &str, w: usize) -> String {
    format!("{s:<w$}")
}

/// `%.{n}s` on bytes: at most `n` bytes.
pub fn trunc(s: &[u8], n: usize) -> &[u8] {
    &s[..s.len().min(n)]
}

/// `clocktime`: `%01ld:%02ld:%02ld` of hours, minutes, seconds.
pub fn clocktime(seconds: i64) -> String {
    let h = seconds / 3600;
    let m = seconds % 3600 / 60;
    let s = seconds - 3600 * h - 60 * m;
    format!("{h:01}:{m:02}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_glibc() {
        // values and glibc's output (checked against printf on the
        // reference platform)
        assert_eq!(f(0.125, 2), "0.12");
        assert_eq!(f(0.375, 2), "0.38");
        assert_eq!(f(2.5, 0), "2");
        assert_eq!(f(3.5, 0), "4");
        assert_eq!(f(-0.0, 2), "-0.00");
        assert_eq!(e(0.125, 3), "1.250e-01");
        assert_eq!(e(123456789.125, 3), "1.235e+08");
        assert_eq!(e(5e-324, 3), "4.941e-324");
        assert_eq!(e(-0.0, 2), "-0.00e+00");
        assert_eq!(f(f64::NAN, 2), "nan");
        assert_eq!(rjust("ab", 5), "   ab");
        assert_eq!(ljust("ab", 5), "ab   ");
        assert_eq!(clocktime(45296), "12:34:56");
        assert_eq!(clocktime(360000), "100:00:00");
    }
}
