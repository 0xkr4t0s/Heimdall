//! The few Python string operations the reference applies to text: `str.isspace`, `str.strip`,
//! `str.lower`, `str.splitlines`, and `re.sub(r"\s+", " ", ...)`.

/// `str.isspace` for one character: Unicode's White_Space (what `char::is_whitespace` answers) plus
/// the four information separators U+001C to U+001F, which Python counts as whitespace and Rust
/// doesn't.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `str.lower()`. Both languages take the lower case from Unicode's tables, with the final-sigma
/// rule; the tables are those of each language's Unicode version.
pub fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// The line breaks `str.splitlines` splits on (`\r\n` counts as one).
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

/// `str.splitlines()`: the lines without their breaks; no empty last line for a trailing break.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if is_line_break(c) {
            lines.push(&text[start..i]);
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
        lines.push(&text[start..]);
    }
    lines
}

/// `re.sub(r"\s+", " ", text)`: every run of whitespace as one space.
pub fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_includes_the_separators() {
        assert_eq!(strip("\u{1c}\u{1d} x \u{1e}\u{1f}"), "x");
        assert_eq!(strip("\u{200b}x"), "\u{200b}x");
        assert_eq!(strip("\u{feff}x\u{3000}"), "\u{feff}x");
    }

    #[test]
    fn splitlines_as_python() {
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(splitlines("a\n\nb"), vec!["a", "", "b"]);
        assert_eq!(splitlines("a\u{2028}b\u{1c}c"), vec!["a", "b", "c"]);
        assert_eq!(splitlines("\r"), vec![""]);
    }

    #[test]
    fn collapse() {
        assert_eq!(collapse_spaces("a \t\n b\u{3000}"), "a b ");
    }
}
