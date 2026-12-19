//! `json.dumps` over [`PyJson`], with the options the reference uses.

use std::fmt::Write as _;

use heimdall_core::canonical::py_float_repr;

use super::value::{PyJson, PyStr};

/// The keyword arguments of `json.dumps` that change its text. `DumpOptions::default()` is
/// `json.dumps(value)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DumpOptions {
    /// `indent=n` (`None`: all on one line).
    pub indent: Option<usize>,
    /// `sort_keys=True`: keys in code-point order.
    pub sort_keys: bool,
    /// `ensure_ascii` (Python's default `True`): everything outside printable ASCII as `\uXXXX`.
    pub ensure_ascii: bool,
    /// `separators=(item, key)`; `None` is Python's default: `(", ", ": ")`, or `(",", ": ")` with an
    /// indent.
    pub separators: Option<(&'static str, &'static str)>,
}

impl Default for DumpOptions {
    fn default() -> Self {
        Self { indent: None, sort_keys: false, ensure_ascii: true, separators: None }
    }
}

/// `json.dumps(value, **options)`. Floats are written as `repr` writes them, `NaN`, `Infinity` and
/// `-Infinity` by their JavaScript names (`allow_nan`). A lone surrogate is written as `\udXXX` with
/// `ensure_ascii`; without it Python writes the surrogate itself, which a Rust string can't hold, so
/// it comes out as U+FFFD: check [`PyJson::has_lone_surrogate`] first where the reference encodes the
/// text.
pub fn dumps(value: &PyJson, options: &DumpOptions) -> String {
    let (item, key) =
        options.separators.unwrap_or(if options.indent.is_some() { (",", ": ") } else { (", ", ": ") });
    let mut out = String::new();
    Writer { options, item, key }.value(value, 0, &mut out);
    out
}

struct Writer<'a> {
    options: &'a DumpOptions,
    item: &'a str,
    key: &'a str,
}

impl Writer<'_> {
    fn newline(&self, level: usize, out: &mut String) {
        if let Some(indent) = self.options.indent {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', indent * level));
        }
    }

    fn value(&self, value: &PyJson, level: usize, out: &mut String) {
        match value {
            PyJson::Null => out.push_str("null"),
            PyJson::Bool(true) => out.push_str("true"),
            PyJson::Bool(false) => out.push_str("false"),
            PyJson::Int(digits) => out.push_str(digits),
            PyJson::Float(f) => out.push_str(&py_float_repr(*f)),
            PyJson::Str(s) => self.string(s, out),
            PyJson::List(items) if items.is_empty() => out.push_str("[]"),
            PyJson::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(self.item);
                    }
                    self.newline(level + 1, out);
                    self.value(item, level + 1, out);
                }
                self.newline(level, out);
                out.push(']');
            }
            PyJson::Dict(pairs) if pairs.is_empty() => out.push_str("{}"),
            PyJson::Dict(pairs) => {
                let mut pairs: Vec<&(PyStr, PyJson)> = pairs.iter().collect();
                if self.options.sort_keys {
                    pairs.sort_by(|a, b| a.0.py_cmp(&b.0));
                }
                out.push('{');
                for (i, (k, v)) in pairs.into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(self.item);
                    }
                    self.newline(level + 1, out);
                    self.string(k, out);
                    out.push_str(self.key);
                    self.value(v, level + 1, out);
                }
                self.newline(level, out);
                out.push('}');
            }
        }
    }

    fn string(&self, s: &PyStr, out: &mut String) {
        out.push('"');
        if self.options.ensure_ascii {
            for p in s.code_points() {
                match p {
                    0x22 => out.push_str("\\\""),
                    0x5c => out.push_str("\\\\"),
                    0x0a => out.push_str("\\n"),
                    0x0d => out.push_str("\\r"),
                    0x09 => out.push_str("\\t"),
                    0x08 => out.push_str("\\b"),
                    0x0c => out.push_str("\\f"),
                    0x20..=0x7e => out.push(char::from(u8::try_from(p).unwrap_or(b'?'))),
                    0x10000.. => {
                        let v = p - 0x10000;
                        let _ = write!(out, "\\u{:04x}\\u{:04x}", 0xd800 | (v >> 10), 0xdc00 | (v & 0x3ff));
                    }
                    _ => {
                        let _ = write!(out, "\\u{p:04x}");
                    }
                }
            }
        } else {
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\x08' => out.push_str("\\b"),
                    '\x0c' => out.push_str("\\f"),
                    c if u32::from(c) < 0x20 => {
                        let _ = write!(out, "\\u{:04x}", u32::from(c));
                    }
                    c => out.push(c),
                }
            }
        }
        out.push('"');
    }
}
