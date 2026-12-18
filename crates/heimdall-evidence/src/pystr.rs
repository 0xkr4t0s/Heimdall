//! The Python string behaviours the text reader and the routes depend on.

/// Python's `str.isspace` for one character: Unicode White_Space plus U+001C..U+001F, which Python
/// counts as whitespace and Rust doesn't. It is also what `\s` matches in a Python `str` pattern.
pub(crate) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// The characters `str.splitlines()` breaks at; `\r\n` counts as one break.
fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// `str.splitlines()`: no empty last line for text that ends with a break.
pub(crate) fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if is_line_break(c) {
            out.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r'
                && let Some(&(j, '\n')) = chars.peek()
            {
                chars.next();
                end = j + 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `text[:n]`: the first `n` characters.
pub(crate) fn take_chars(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

/// `urllib.parse.quote(text)` with its default `safe='/'`: UTF-8, every byte outside
/// `A-Z a-z 0-9 _ . - ~ /` written as `%XX`.
pub(crate) fn url_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_breaks_where_python_breaks() {
        assert_eq!(splitlines("a\r\nb\rc\nd\u{1c}e\u{85}f\u{2028}g\n"), ["a", "b", "c", "d", "e", "f", "g"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(splitlines("\n\n"), ["", ""]);
        assert_eq!(splitlines("x\r"), ["x"]);
        assert_eq!(splitlines("\r\r\n"), ["", ""]);
    }

    #[test]
    fn strip_takes_python_whitespace() {
        assert_eq!(strip("\u{1f} \u{a0}x\u{3000}\u{1c}"), "x");
        assert_eq!(strip("\u{200b}x"), "\u{200b}x");
    }

    #[test]
    fn quote_keeps_the_safe_set() {
        assert_eq!(url_quote("a b/ü~"), "a%20b/%C3%BC~");
    }
}
