//! EPANET's text primitives, ported byte for byte (input2.c, project.c):
//! the tokenizer, keyword matching, number and time parsing. Everything works
//! on bytes, as the C code does.

/// Token separators (`SEPSTR`).
const SEP: &[u8] = b" \t\n\r";
/// Max. characters kept from one input line by `fgets(line, MAXLINE, f)`.
pub const MAXLINE: usize = 1024;
/// Max. tokens per line (`MAXTOKS`).
pub const MAXTOKS: usize = MAXLINE / 2 + 1;
/// Max. characters in an ID (`MAXID`).
pub const MAXID: usize = 31;
/// Max. characters in a message or comment (`MAXMSG`).
pub const MAXMSG: usize = 255;

/// Uppercase an ASCII letter (`UCHAR`).
#[inline]
fn uchar(c: u8) -> u8 {
    if c.is_ascii_lowercase() { c & !32 } else { c }
}

/// `match(str, substr)`: true if `substr` matches the start of `str` after
/// leading blanks, ignoring case. An empty `substr` never matches.
pub fn matches(s: &[u8], substr: &str) -> bool {
    let sub = substr.as_bytes();
    if sub.is_empty() {
        return false;
    }
    let start = s.iter().take_while(|&&c| c == b' ').count();
    for (j, &c) in sub.iter().enumerate() {
        let i = start + j;
        if i >= s.len() || s[i] == 0 || uchar(s[i]) != uchar(c) {
            return false;
        }
    }
    true
}

/// `findmatch(line, keyword[])`: index of the first keyword that matches.
pub fn findmatch(s: &[u8], keywords: &[&str]) -> Option<usize> {
    keywords.iter().position(|k| matches(s, k))
}

/// `strcomp(s1, s2)`: case-insensitive equality.
pub fn strcomp(a: &[u8], b: &str) -> bool {
    a.len() == b.len() && a.iter().zip(b.bytes()).all(|(x, y)| uchar(*x) == uchar(y))
}

/// One line as `fgets(line, MAXLINE, f)` returns it, and whether
/// `skiprestofline` dropped non-blank characters (the line was too long).
pub struct Line<'a> {
    /// At most `MAXLINE - 1` bytes, including the `\n` if it fitted.
    pub text: &'a [u8],
    /// Characters other than blanks were cut off.
    pub lost: bool,
}

/// Split input into lines exactly as repeated `fgets` + `skiprestofline` do.
pub fn lines(input: &[u8]) -> Vec<Line<'_>> {
    let mut out = vec![];
    let mut p = 0;
    while p < input.len() {
        // fgets: up to MAXLINE-1 bytes, stopping after a '\n'.
        let end_nl = input[p..].iter().position(|&c| c == b'\n').map(|k| p + k + 1).unwrap_or(input.len());
        let take = (end_nl - p).min(MAXLINE - 1);
        let text = &input[p..p + take];
        p += take;
        let mut lost = false;
        // skiprestofline tests strchr(line, '\n'), which stops at a NUL byte:
        // after a NUL, the line's '\n' is not seen and the next line is
        // skipped as the rest of this one.
        if !cstr(text).contains(&b'\n') && p < input.len() {
            // skiprestofline: read to the end of the line (the '\n' is consumed)
            while p < input.len() {
                let c = input[p];
                p += 1;
                if c == b'\n' {
                    break;
                }
                if c != b' ' && c != b'\t' && c != b'\r' {
                    lost = true;
                }
            }
        }
        out.push(Line { text, lost });
    }
    out
}

/// C `strlen` on a byte slice that may contain NUL.
pub fn cstr(s: &[u8]) -> &[u8] {
    match s.iter().position(|&c| c == 0) {
        Some(k) => &s[..k],
        None => s,
    }
}

/// `gettokens(s, Tok, MAXTOKS, comment)`: tokens and the inline comment.
/// Text after the first `;` is the comment (up to the end of line, at most
/// `MAXMSG` bytes). Quotes group a token, except when the quoted token is the
/// line's last blank-free segment with no newline after it (the file's last
/// line): C then takes it whole, quotes included.
pub fn gettokens(line: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut s: Vec<u8> = cstr(line).to_vec();
    let mut comment = vec![];
    if let Some(c) = s.iter().position(|&ch| ch == b';') {
        let after = &s[c + 1..];
        if !after.is_empty() {
            let len = after.iter().position(|&ch| ch == b'\n' || ch == b'\r').unwrap_or(after.len()).min(MAXMSG);
            comment = after[..len].to_vec();
        }
        s.truncate(c);
    }
    let mut toks = vec![];
    // Port of the C loop over a NUL-terminated buffer; `p` is `s`.
    s.push(0);
    let strlen = |b: &[u8], from: usize| b[from..].iter().position(|&c| c == 0).unwrap_or(b.len() - from) as isize;
    let strcspn = |b: &[u8], from: usize, set: &[u8]| -> usize {
        b[from..].iter().position(|&c| c == 0 || set.contains(&c)).unwrap_or(b.len() - from)
    };
    let mut p = 0usize;
    let mut len = strlen(&s, p);
    while len > 0 && toks.len() < MAXTOKS {
        let mut m = strcspn(&s, p, SEP);
        if m as isize == len {
            toks.push(cstr(&s[p..]).to_vec());
            break;
        }
        len -= m as isize + 1;
        if m == 0 {
            p += 1;
        } else {
            if s[p] == b'"' {
                p += 1;
                m = strcspn(&s, p, b"\"\n\r");
                len = strlen(&s, p + m) - 1;
            }
            let end = p + m;
            let tok = s[p..end].to_vec();
            if end < s.len() {
                s[end] = 0;
            }
            toks.push(tok);
            p = end + 1;
        }
    }
    (toks, comment)
}

/// First token of a line as `strtok(line, SEPSTR)` finds it (no quote or
/// comment handling): used by EPANET's counting pass.
pub fn strtok_first(line: &[u8]) -> Option<&[u8]> {
    let line = cstr(line);
    let start = line.iter().position(|c| !SEP.contains(c))?;
    let end = line[start..].iter().position(|c| SEP.contains(c)).map(|k| start + k).unwrap_or(line.len());
    Some(&line[start..end])
}

/// C `isspace` in the "C" locale.
fn c_isspace(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `getfloat(s, &y)`: `strtod` must consume the whole token; hexadecimal,
/// infinite and NaN values are rejected. Rust's `f64` parsing is correctly
/// rounded like glibc's `strtod`; what differs is handled here: `strtod`
/// skips leading white space, and accepts `inf`/`nan` (rejected anyway).
pub fn getfloat(s: &[u8]) -> Option<f64> {
    let s = cstr(s);
    if s.iter().any(|&c| c == b'x' || c == b'X') {
        return None;
    }
    let start = s.iter().position(|&c| !c_isspace(c)).unwrap_or(s.len());
    let body = std::str::from_utf8(&s[start..]).ok()?;
    if body.is_empty() || !body.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
        return None;
    }
    let y: f64 = body.parse().ok()?;
    if !y.is_finite() {
        return None;
    }
    Some(y)
}

/// C `atol` (glibc `strtol`, base 10, saturating).
pub fn atol(s: &[u8]) -> i64 {
    let s = cstr(s);
    let mut i = s.iter().position(|&c| !c_isspace(c)).unwrap_or(s.len());
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut v: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        let d = (s[i] - b'0') as i64;
        v = if neg { v.saturating_mul(10).saturating_sub(d) } else { v.saturating_mul(10).saturating_add(d) };
        i += 1;
    }
    v
}

/// C `atoi`: glibc computes `(int) strtol(...)`.
pub fn atoi(s: &[u8]) -> i32 {
    atol(s) as i32
}

/// `hour(time, units)`: a time in hours, or -1 on error. `hh:mm:ss`, a
/// decimal number with SEC/MIN/HOU/DAY units, or a clock time with AM/PM.
pub fn hour(time: &[u8], units: &[u8]) -> f64 {
    let time = cstr(time);
    let units = cstr(units);
    let mut y = [0.0f64; 3];
    let mut n = 0;
    // strtok(time, ":") skips empty fields
    for part in time.split(|&c| c == b':').filter(|p| !p.is_empty()) {
        if n == 3 {
            return -1.0;
        }
        match getfloat(part) {
            Some(v) => y[n] = v,
            None => return -1.0,
        }
        n += 1;
    }
    if n == 1 {
        if units.is_empty() {
            return y[0];
        }
        if matches(units, "SEC") {
            return y[0] / 3600.0;
        }
        if matches(units, "MIN") {
            return y[0] / 60.0;
        }
        if matches(units, "HOU") {
            return y[0];
        }
        if matches(units, "DAY") {
            return y[0] * 24.0;
        }
    }
    if n > 1 {
        y[0] = y[0] + y[1] / 60.0 + y[2] / 3600.0;
    }
    if units.is_empty() {
        return y[0];
    }
    if matches(units, "AM") {
        if y[0] >= 13.0 {
            return -1.0;
        }
        return if y[0] >= 12.0 { y[0] - 12.0 } else { y[0] };
    }
    if matches(units, "PM") {
        if y[0] >= 13.0 {
            return -1.0;
        }
        return if y[0] >= 12.0 { y[0] } else { y[0] + 12.0 };
    }
    -1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<String> {
        gettokens(s.as_bytes()).0.into_iter().map(|t| String::from_utf8(t).unwrap()).collect()
    }

    #[test]
    fn tokenizer() {
        assert_eq!(toks(" J1\t710  150 ;comment\n"), ["J1", "710", "150"]);
        assert_eq!(gettokens(b"J1 1 ;  Residential \r\n").1, b"  Residential ");
        assert_eq!(toks("\"my id\" 1\n"), ["my id", "1"]);
        // A quoted last token without blanks on an unterminated line (the
        // file's last line) is taken whole, quotes included, as in C.
        assert_eq!(toks("a \"bc\""), ["a", "\"bc\""]);
        assert_eq!(toks("a \"bc\"\n"), ["a", "bc"]);
        assert_eq!(toks("a \"b c\""), ["a", "b c"]);
        assert_eq!(toks(";only a comment\n"), Vec::<String>::new());
        assert_eq!(toks("\n"), Vec::<String>::new());
        assert_eq!(toks("x"), ["x"]);
    }

    #[test]
    fn keyword_match_is_case_insensitive_prefix() {
        assert!(matches(b"Duration", "DURA"));
        assert!(matches(b"  hydraulic", "HYDR"));
        assert!(!matches(b"DUR", "DURA"));
        assert!(!matches(b"x", ""));
        assert_eq!(findmatch(b"<=", &["=", "<>", "<=", ">=", "<", ">"]), Some(2));
    }

    #[test]
    fn numbers() {
        assert_eq!(getfloat(b"1.5"), Some(1.5));
        assert_eq!(getfloat(b".5"), Some(0.5));
        assert_eq!(getfloat(b"5."), Some(5.0));
        assert_eq!(getfloat(b"-1e-3"), Some(-0.001));
        assert_eq!(getfloat(b"+2E2"), Some(200.0));
        assert_eq!(getfloat(b" 3"), Some(3.0));
        for bad in [&b""[..], b"0x10", b"inf", b"nan", b"1e999", b"1,5", b"12abc", b"1e", b"-"] {
            assert_eq!(getfloat(bad), None, "{}", String::from_utf8_lossy(bad));
        }
        assert_eq!(atol(b"12abc"), 12);
        assert_eq!(atol(b"-7"), -7);
        assert_eq!(atol(b"abc"), 0);
    }

    #[test]
    fn hours() {
        assert_eq!(hour(b"24", b""), 24.0);
        assert_eq!(hour(b"1:30", b""), 1.5);
        assert_eq!(hour(b"90", b"MIN"), 1.5);
        assert_eq!(hour(b"12", b"AM"), 0.0);
        assert_eq!(hour(b"12", b"PM"), 12.0);
        assert_eq!(hour(b"8", b"PM"), 20.0);
        assert_eq!(hour(b"20", b"PM"), -1.0); // EXNET as published
        assert_eq!(hour(b"1:2:3:4", b""), -1.0);
        assert_eq!(hour(b"5:30", b"hours"), -1.0);
    }

    #[test]
    fn long_lines() {
        let mut long = vec![b'a'; 1500];
        long.push(b'\n');
        long.extend_from_slice(b"next\n");
        let l = lines(&long);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].text.len(), MAXLINE - 1);
        assert!(l[0].lost);
        assert_eq!(l[1].text, b"next\n");
    }

    /// A NUL byte hides the line's '\n' from skiprestofline, which then
    /// swallows the next line (checked against the oracle).
    #[test]
    fn nul_byte_swallows_next_line() {
        let l = lines(b" J1 1\0x\n J2 1\n J3 1\n");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].text, b" J1 1\0x\n");
        assert!(l[0].lost);
        assert_eq!(l[1].text, b" J3 1\n");
    }
}

/// `geterrmsg(errcode, msg)` (project.c): the text of an EPANET error code
/// from `errors.dat`, or "" for an unknown code.
pub fn geterrmsg(code: i32) -> &'static str {
    match code {
        0 => "ok",
        101 => "insufficient memory available",
        102 => "no network data available",
        103 => "hydraulic solver not opened",
        104 => "no hydraulics for water quality analysis",
        105 => "water quality solver not opened",
        106 => "no results saved to report on",
        107 => "hydraulics supplied from external file",
        108 => "cannot use external file while hydraulics solver is active",
        110 => "cannot solve network hydraulic equations",
        120 => "cannot solve water quality transport equations",
        200 => "one or more errors in input file",
        201 => "syntax error",
        299 => "invalid section keyword",
        202 => "illegal numeric value",
        203 => "undefined node",
        204 => "undefined link",
        205 => "undefined time pattern",
        206 => "undefined curve",
        207 => "attempt to control CV/GPV link",
        208 => "illegal PDA pressure limits",
        209 => "illegal node property value",
        211 => "illegal link property value",
        212 => "undefined trace node",
        213 => "invalid option value",
        214 => "too many characters in input line",
        215 => "duplicate ID label",
        216 => "reference to undefined pump",
        217 => "invalid pump energy data",
        219 => "illegal valve connection to tank node",
        220 => "illegal valve connection to another valve",
        221 => "mis-placed rule clause in rule-based control",
        222 => "same start and end nodes for link",
        223 => "not enough nodes in network",
        224 => "no tanks or reservoirs in network",
        225 => "invalid lower/upper levels for tank",
        226 => "no head curve or power rating for pump",
        227 => "invalid head curve for pump",
        228 => "invalid volume curve for tank",
        230 => "nonincreasing x-values for curve",
        231 => "no data provided for curve",
        232 => "no data provided for pattern",
        233 => "network has unconnected nodes",
        234 => "network has an unconnected node with ID: ",
        240 => "nonexistent source",
        241 => "nonexistent control",
        250 => "invalid format",
        251 => "invalid parameter code",
        252 => "invalid ID name",
        253 => "nonexistent demand category",
        254 => "node with no coordinates",
        255 => "invalid link vertex",
        257 => "nonexistent rule",
        258 => "nonexistent rule clause",
        259 => "attempt to delete a node that still has links connected to it",
        260 => "attempt to delete node assigned as a Trace Node",
        261 => "attempt to delete a node or link contained in a control",
        262 => "attempt to modify network structure while solver is active",
        263 => "node is not a tank",
        264 => "link is not a valve",
        301 => "identical file names",
        302 => "cannot open input file",
        303 => "cannot open report file",
        304 => "cannot open binary output file",
        305 => "cannot open hydraulics file",
        306 => "hydraulics file does not match network data",
        307 => "cannot read hydraulics file",
        308 => "cannot save results to file",
        309 => "cannot save results to report file",
        _ => "",
    }
}
