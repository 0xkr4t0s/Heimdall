//! The `Cookie` header as Starlette reads it (`starlette.requests.cookie_parser`).

use std::collections::HashMap;

use axum::http::{HeaderMap, header};

/// The cookies of a request: the first `Cookie` header, read as Latin-1, split on `;`, each part at
/// its first `=` (a part without one is a value with an empty name), names and values stripped of
/// Python's whitespace, quoted values unquoted; a later cookie of the same name wins.
pub fn request_cookies(headers: &HeaderMap) -> HashMap<String, String> {
    headers
        .get(header::COOKIE)
        .map(|v| parse(&v.as_bytes().iter().map(|&b| char::from(b)).collect::<String>()))
        .unwrap_or_default()
}

/// `cookie_parser(cookie_string)`.
pub fn parse(cookie_string: &str) -> HashMap<String, String> {
    let mut cookies = HashMap::new();
    for chunk in cookie_string.split(';') {
        let (key, val) = chunk.split_once('=').unwrap_or(("", chunk));
        let (key, val) = (py_strip(key), py_strip(val));
        if !key.is_empty() || !val.is_empty() {
            cookies.insert(key.to_owned(), unquote(val));
        }
    }
    cookies
}

/// `str.strip()`: Python's whitespace includes the separators U+001C to U+001F, which Rust's
/// doesn't.
fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// `http.cookies._unquote`: a value in double quotes loses them, `\ooo` (octal, first digit 0-3)
/// becomes that character and `\x` becomes `x` (but not before a newline).
fn unquote(s: &str) -> String {
    if s.len() < 2 || !s.starts_with('"') || !s.ends_with('"') {
        return s.to_owned();
    }
    let inner: Vec<char> = s[1..s.len() - 1].chars().collect();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        if inner[i] == '\\' && i + 1 < inner.len() {
            let octal = inner.get(i + 1..i + 4).filter(|d| {
                ('0'..='3').contains(&d[0]) && ('0'..='7').contains(&d[1]) && ('0'..='7').contains(&d[2])
            });
            if let Some(d) = octal {
                let code = d.iter().fold(0, |acc, c| acc * 8 + c.to_digit(8).unwrap_or(0));
                out.extend(char::from_u32(code));
                i += 4;
                continue;
            }
            if inner[i + 1] != '\n' {
                out.push(inner[i + 1]);
                i += 2;
                continue;
            }
        }
        out.push(inner[i]);
        i += 1;
    }
    out
}
