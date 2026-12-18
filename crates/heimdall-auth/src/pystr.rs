//! Python's `str.lower()`, which the failed sign-in counter's key is made from.

/// `str.lower()` of Python 3.12 (Unicode 15.0): Rust's `to_lowercase` (the same full mappings and
/// the same final-sigma rule), less the capitals Unicode added after 15.0, which Python leaves as
/// they are.
pub fn py_lower(s: &str) -> String {
    if !s.chars().any(is_newer_capital) {
        return s.to_lowercase();
    }
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    for c in s.chars() {
        if is_newer_capital(c) {
            out.push_str(&lower_run(&run, &out));
            run.clear();
            out.push(c);
        } else {
            run.push(c);
        }
    }
    out.push_str(&lower_run(&run, &out));
    out
}

/// Lowercases a run that may start after one of the newer capitals. The final-sigma rule looks at
/// the letters around a sigma, so the run is lowered with the text before it in front.
fn lower_run(run: &str, before: &str) -> String {
    if run.is_empty() {
        return String::new();
    }
    let joined = format!("{before}{run}");
    let lowered = joined.to_lowercase();
    let prefix = before.to_lowercase();
    lowered.strip_prefix(&prefix).map_or_else(|| run.to_lowercase(), str::to_owned)
}

/// Capitals with a lowercase mapping in Unicode 16 or later and none in Unicode 15.0.
fn is_newer_capital(c: char) -> bool {
    matches!(u32::from(c),
        0x1C89 // CYRILLIC CAPITAL LETTER TJE (16.0)
        | 0xA7CB | 0xA7CC | 0xA7DA | 0xA7DC // Latin capitals (16.0)
        | 0xA7CE | 0xA7D2 | 0xA7D4 // Latin capitals (17.0)
        | 0x10D50..=0x10D65 // Garay capitals (16.0)
        | 0x16EA0..=0x16EB8 // Beria Erfe capitals (17.0)
    )
}
