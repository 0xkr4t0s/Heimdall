//! What the runtime decides with that needs no database (13 §4, §6; GEO-011, GEO-014): which
//! adapters are tools, which of them run without asking, and how a finished call is cut down for
//! the next round. Port of `geoint/agent.py`.

use std::collections::HashSet;

use heimdall_core::canonical::{canonical_json, py_float_repr};
use heimdall_geoint_types::ToolRequest;
use heimdall_geoint_types::vocab::{CASE_TOOLS, TOOLS};
use serde_json::{Map, Value, json};

/// Results of one call the next round gets.
pub const RESULTS_MAX: i64 = 20;
/// A result payload longer than this (as the reference writes it in JSON) is cut.
pub const RESULT_CHARS: usize = 4000;
/// Evidence of one call the next round gets.
pub const EVIDENCE_MAX: i64 = 30;
/// A detail (an error message, a summary) longer than this is cut.
pub const DETAIL_CHARS: usize = 500;

/// True when `name` is one of `patterns`; a pattern ending in `*` matches a prefix (`revimg_*`).
pub fn matches<S: AsRef<str>>(name: &str, patterns: &[S]) -> bool {
    patterns.iter().any(|pattern| {
        let pattern = pattern.as_ref();
        match pattern.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == pattern,
        }
    })
}

/// Whether an adapter is in the closed tool list (13 §6): only those are ever offered to the agent.
pub fn is_tool(adapter: &str) -> bool {
    matches(adapter, &TOOLS)
}

/// Whether an investigation can be offered the adapter: one of a case (AI-009) also has the lookups of
/// people, companies, addresses and pages, all of them only within its approved plan.
pub fn is_offered(adapter: &str, case: bool) -> bool {
    is_tool(adapter) || (case && matches(adapter, &CASE_TOOLS))
}

/// Whether the tool runs without asking (`HEIMDALL_GEOINT__AUTO_TOOLS`); the rest are outside tools.
pub fn is_auto<S: AsRef<str>>(adapter: &str, auto_tools: &[S]) -> bool {
    matches(adapter, auto_tools)
}

/// A round's requests without repeats of the same tool on the same input; the first one stays. Two
/// requests repeat each other when the reference's `json.dumps([tool, input], sort_keys=True)`
/// writes them the same (so `1`, `1.0` and `true` are different inputs).
pub fn unique_requests(requests: &[ToolRequest]) -> Vec<ToolRequest> {
    let mut seen = HashSet::new();
    requests.iter().filter(|r| seen.insert(request_key(r))).cloned().collect()
}

/// The same for two requests that repeat each other.
pub fn request_key(request: &ToolRequest) -> String {
    canonical_json(&json!([request.tool, Value::Object(request.input.clone())]))
}

/// The id of a round's call by its place, from 0, among the round's unique requests.
pub fn call_id(round: i64, place: usize) -> String {
    format!("{round}.{}", place + 1)
}

/// Python's `str.isspace`: Unicode white space plus the four information separators.
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `cut`: the text stripped, and when it is longer than `limit` characters, its start and `…`.
pub fn cut(text: Option<&str>, limit: usize) -> String {
    let text = text.unwrap_or_default().trim_matches(py_space);
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// One run result for the next round: whole when short, else the start of its JSON. `stored` is
/// the payload as Postgres prints the `jsonb` it is kept in; its length is measured as the
/// reference measures `json.dumps(payload, separators=(",", ":"))` of the dict it read from there.
pub fn cut_result(kind: &str, stored: &str) -> Result<Map<String, Value>, serde_json::Error> {
    let text = py_dumps_jsonb(stored)?;
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    if text.len() <= RESULT_CHARS {
        out.insert("payload".into(), serde_json::from_str(stored)?);
    } else {
        out.insert("truncated".into(), json!(true));
        // The text is ASCII (`ensure_ascii`), so bytes are characters.
        out.insert("text".into(), json!(text[..RESULT_CHARS]));
    }
    Ok(out)
}

/// Writes `s` as the reference's `json.dumps` writes a string (`ensure_ascii`).
fn py_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7f => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `json.dumps(json.loads(stored), separators=(",", ":"))`, keeping the order of `stored`'s keys
/// (Python's dict keeps the order Postgres printed them in): numbers without a fraction or an
/// exponent stay as written (Python reads them as `int`), the others are read as a double and
/// written as Python's `repr` writes it.
pub fn py_dumps_jsonb(stored: &str) -> Result<String, serde_json::Error> {
    let bytes = stored.as_bytes();
    let mut out = String::with_capacity(stored.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                let s: String = serde_json::from_str(&stored[start..i.min(bytes.len())])?;
                py_string(&mut out, &s);
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && matches!(bytes[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                let token = &stored[start..i];
                if token.contains(['.', 'e', 'E']) {
                    let x: f64 = serde_json::from_str(token)?;
                    out.push_str(&py_float_repr(x));
                } else {
                    let digits = token.strip_prefix('-').unwrap_or(token).trim_start_matches('0');
                    if digits.is_empty() {
                        out.push('0');
                    } else {
                        if token.starts_with('-') {
                            out.push('-');
                        }
                        out.push_str(digits);
                    }
                }
            }
            _ => {
                out.push(char::from(b));
                i += 1;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dumps_like_python() {
        assert_eq!(
            py_dumps_jsonb(r#"{"a": 1.50, "bb": [true, null, "é\n😀"], "c": 10000000000000000}"#).unwrap(),
            r#"{"a":1.5,"bb":[true,null,"\u00e9\n\ud83d\ude00"],"c":10000000000000000}"#
        );
        assert_eq!(py_dumps_jsonb(r#"{"x": 0.0000001, "y": -0}"#).unwrap(), r#"{"x":1e-07,"y":0}"#);
    }

    #[test]
    fn cut_counts_characters() {
        assert_eq!(cut(Some("  abc \u{1c}"), 500), "abc");
        assert_eq!(cut(Some("ééé"), 2), "é…");
        assert_eq!(cut(None, 5), "");
    }
}
