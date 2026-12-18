//! Python's `format()` with a `,` thousands separator: `f"{n:,}"` and `f"{x:,.1f}"`.

fn group(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `f"{n:,}"`.
pub fn grouped(n: u64) -> String {
    group(&n.to_string())
}

/// `f"{x:,.1f}"` for a finite `x`: rounded half to even on the exact value, as Python rounds.
pub fn grouped_1dp(x: f64) -> String {
    let text = format!("{:.1}", x.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, "0"));
    let sign = if x.is_sign_negative() { "-" } else { "" };
    format!("{sign}{}.{frac}", group(int))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_as_python() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(grouped_1dp(0.25), "0.2");
        assert_eq!(grouped_1dp(1_234_567.25), "1,234,567.2");
        assert_eq!(grouped_1dp(12.0), "12.0");
    }
}
