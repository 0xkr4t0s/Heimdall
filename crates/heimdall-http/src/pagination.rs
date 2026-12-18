//! Cursor pagination (docs/07 §1): `?limit=50&cursor=<opaque>` answers
//! `{"items": [...], "next_cursor": "..." | null}`.
//!
//! The list routes fetch one row more than `limit` to learn whether there is a next page
//! ([`Page::from_overfetch`]). A cursor is either a row's ULID as is (jobs, notes) or a small JSON
//! value in URL-safe base64 (evidence: `[captured_at, sha256]`; search: `[offset, q]`), written and
//! read here byte for byte as the Python routes do, so cursors clients hold stay valid across the
//! switch. What a decoded cursor must contain is for the route to check.

use serde::Serialize;
use serde_json::Value;

use crate::pyjson::{self, Separators};

/// One page of a list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

impl<T> Page<T> {
    /// A page from rows fetched with `LIMIT limit + 1`: if the extra row came back there is a next
    /// page, and its cursor is made from the last row kept.
    pub fn from_overfetch(mut rows: Vec<T>, limit: usize, cursor: impl FnOnce(&T) -> String) -> Self {
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = if more { rows.last().map(cursor) } else { None };
        Self { items: rows, next_cursor }
    }

    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page { items: self.items.into_iter().map(f).collect(), next_cursor: self.next_cursor }
    }
}

/// `base64.urlsafe_b64encode(json.dumps(value).encode()).decode()`.
pub fn encode_cursor<T: Serialize + ?Sized>(value: &T) -> String {
    let text = pyjson::dumps(value, Separators::Default).unwrap_or_default();
    pyjson::urlsafe_b64encode(text.as_bytes())
}

/// `json.loads(base64.urlsafe_b64decode(cursor.encode()))`, `None` where Python raises. The route
/// answers `None` with its own 400.
pub fn decode_cursor(cursor: &str) -> Option<Value> {
    pyjson::loads(&pyjson::urlsafe_b64decode(cursor.as_bytes())?)
}
