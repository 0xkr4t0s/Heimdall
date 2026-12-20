//! The bits of Python the reference's text handling and error messages rely on.

use std::io;
use std::path::Path;

use heimdall_adapters::ai_extract::pycase;
pub use heimdall_ai::pystr::{is_py_space, py_repr, py_strip};

/// `str.split()` with no argument: runs of whitespace separate, none at either end.
pub fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_py_space).filter(|part| !part.is_empty())
}

/// `str.splitlines()`: lines without their ends, which are `\n`, `\r`, `\r\n`, `\v`, `\f`,
/// `\x1c`..`\x1e`, `\x85`, U+2028 and U+2029.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let end = match c {
            '\r' => {
                if let Some(&(_, '\n')) = chars.peek() {
                    chars.next();
                    at + 2
                } else {
                    at + 1
                }
            }
            '\n' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                at + c.len_utf8()
            }
            _ => continue,
        };
        lines.push(&text[start..at]);
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `str.casefold()` (Python 3.12's tables, from the `ai_extract` crate).
pub fn casefold(text: &str) -> String {
    pycase::casefold(text)
}

/// `bytes.decode("utf-8")`, with the text of Python's `UnicodeDecodeError` when it fails.
pub fn decode_utf8(data: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(data).map_err(|e| {
        let at = e.valid_up_to();
        let (len, reason) = match e.error_len() {
            None => (data.len() - at, "unexpected end of data"),
            Some(n) => {
                let first = data[at];
                let reason = if (0x80..=0xc1).contains(&first) || first >= 0xf5 {
                    "invalid start byte"
                } else {
                    "invalid continuation byte"
                };
                (n, reason)
            }
        };
        if len == 1 {
            format!("'utf-8' codec can't decode byte 0x{:02x} in position {at}: {reason}", data[at])
        } else {
            format!("'utf-8' codec can't decode bytes in position {at}-{}: {reason}", at + len - 1)
        }
    })
}

/// `str(OSError)` for a failed operation on `path`: `[Errno 2] No such file or directory: '/x'`.
pub fn os_error(err: &io::Error, path: &Path) -> String {
    let shown = py_repr(&path.to_string_lossy());
    match err.raw_os_error() {
        Some(code) => {
            let text = err.to_string();
            let suffix = format!(" (os error {code})");
            let message = text.strip_suffix(&suffix).unwrap_or(&text);
            format!("[Errno {code}] {message}: {shown}")
        }
        None => format!("{err}: {shown}"),
    }
}

/// Python's `str(path)` of a `Path` the command line was given (`--corpus x/` prints as `x`).
pub fn path_str(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text.is_empty() {
        return ".".to_owned();
    }
    let mut parts: Vec<&str> = Vec::new();
    let absolute = text.starts_with('/');
    for part in text.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    let joined = parts.join("/");
    match (absolute, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

/// `PurePosixPath(path).parent`, of a path as [`path_str`] prints it.
pub fn parent(path: &str) -> String {
    match path.rfind('/') {
        None => ".".to_owned(),
        Some(0) => "/".to_owned(),
        Some(at) => path[..at].to_owned(),
    }
}

/// `PurePosixPath(base) / name` for a plain file name.
pub fn join(base: &str, name: &str) -> String {
    match base {
        "." => name.to_owned(),
        "/" => format!("/{name}"),
        _ => format!("{base}/{name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_is_pythons() {
        assert_eq!(splitlines("a\nb\r\nc\rd\u{2028}e\n"), ["a", "b", "c", "d", "e"]);
        assert_eq!(splitlines("\n\nx"), ["", "", "x"]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn utf8_errors_read_as_pythons() {
        assert_eq!(
            decode_utf8(b"\xff").unwrap_err(),
            "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
        );
        assert_eq!(
            decode_utf8(b"ab\xe4\xb8").unwrap_err(),
            "'utf-8' codec can't decode bytes in position 2-3: unexpected end of data"
        );
        assert_eq!(
            decode_utf8(b"\xe4A").unwrap_err(),
            "'utf-8' codec can't decode byte 0xe4 in position 0: invalid continuation byte"
        );
    }

    #[test]
    fn paths_print_as_pathlib_does() {
        assert_eq!(path_str(Path::new("x/")), "x");
        assert_eq!(path_str(Path::new("./a//b/.")), "a/b");
        assert_eq!(path_str(Path::new("/tmp/x")), "/tmp/x");
        assert_eq!(path_str(Path::new("")), ".");
        assert_eq!(join(&parent("corpus"), "baseline.json"), "baseline.json");
        assert_eq!(join(&parent("/a"), "b"), "/b");
        assert_eq!(join(&parent("x/y/corpus"), "b"), "x/y/b");
    }
}
