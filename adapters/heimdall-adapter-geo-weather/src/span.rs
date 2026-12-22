//! Spans of time in whole Unix seconds, and lists of them in order without overlaps.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// A closed span; `None` is an open end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    #[serde(default, with = "opt_utc")]
    pub from: Option<i64>,
    #[serde(default, with = "opt_utc")]
    pub to: Option<i64>,
}

impl Span {
    pub const ALWAYS: Self = Self { from: None, to: None };

    pub const fn new(from: i64, to: i64) -> Self {
        Self { from: Some(from), to: Some(to) }
    }

    pub fn is_empty(&self) -> bool {
        matches!((self.from, self.to), (Some(a), Some(b)) if a > b)
    }

    fn intersect(&self, other: &Self) -> Option<Self> {
        // `None` sorts first, which is right for a start (open = earliest) and not for an end.
        let to = match (self.to, other.to) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let both = Self { from: self.from.max(other.from), to };
        (!both.is_empty()).then_some(both)
    }
}

/// The spans in order, those that touch or overlap joined.
pub fn normalise(mut spans: Vec<Span>) -> Vec<Span> {
    spans.retain(|s| !s.is_empty());
    spans.sort_by_key(|s| s.from);
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        match out.last_mut() {
            Some(last) if last.to.is_none_or(|end| span.from.is_none_or(|start| start <= end)) => {
                last.to = match (last.to, span.to) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    _ => None,
                };
            }
            _ => out.push(span),
        }
    }
    out
}

/// What two lists have in common.
pub fn intersect(a: &[Span], b: &[Span]) -> Vec<Span> {
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        out.extend(x.intersect(y));
        // The one that ends first can meet nothing further on.
        if x.to.unwrap_or(i64::MAX) <= y.to.unwrap_or(i64::MAX) {
            i += 1;
        } else {
            j += 1;
        }
    }
    normalise(out)
}

/// `2024-06-01T12:00:00Z`.
pub fn iso(unix: i64) -> String {
    OffsetDateTime::from_unix_timestamp(unix).ok().and_then(|t| t.format(&Rfc3339).ok()).unwrap_or_default()
}

/// `2024-06-01 12:00`, for messages.
pub fn short(unix: i64) -> String {
    iso(unix).get(..16).unwrap_or_default().replace('T', " ")
}

/// The UTC day a moment is in.
pub fn day(unix: i64) -> String {
    iso(unix).get(..10).unwrap_or_default().to_owned()
}

mod opt_utc {
    use super::*;

    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's signature
    pub fn serialize<S: Serializer>(at: &Option<i64>, s: S) -> Result<S::Ok, S::Error> {
        at.map(iso).serialize(s)
    }

    /// RFC 3339 with an offset; a fraction of a second is cut.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        let Some(text) = Option::<String>::deserialize(d)? else { return Ok(None) };
        let at = OffsetDateTime::parse(&text, &Rfc3339)
            .map_err(|_| serde::de::Error::custom(format!("{text:?} is not a time with an offset")))?;
        Ok(Some(at.unix_timestamp()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_joined_and_cut_piece_by_piece() {
        let until = Span { from: None, to: Some(10) };
        let after = Span { from: Some(40), to: None };
        let list = normalise(vec![after, Span::new(5, 12), until, Span::new(20, 15)]);
        assert_eq!(list, [Span { from: None, to: Some(12) }, after]);
        assert_eq!(intersect(&list, &[Span::new(0, 50)]), [Span::new(0, 12), Span::new(40, 50)]);
        assert_eq!(intersect(&list, &[Span::new(13, 39)]), []);
        assert_eq!(intersect(&list, &[Span::ALWAYS]), list);
        let hours = [Span::new(0, 3), Span::new(5, 6), Span::new(8, 9)];
        assert_eq!(
            intersect(&hours, &[Span::new(2, 5), Span::new(9, 9)]),
            [Span::new(2, 3), Span::new(5, 5), Span::new(9, 9)]
        );
    }

    #[test]
    fn times_are_written_and_read_in_utc() {
        let span: Span = serde_json::from_str(r#"{"from": "2024-06-01T14:00:00.5+02:00"}"#).unwrap();
        assert_eq!(span, Span { from: Some(1_717_243_200), to: None });
        assert_eq!(serde_json::to_string(&span).unwrap(), r#"{"from":"2024-06-01T12:00:00Z","to":null}"#);
        assert!(serde_json::from_str::<Span>(r#"{"from": "2024-06-01"}"#).is_err());
        assert_eq!(
            (short(1_717_243_200), day(1_717_243_200)),
            ("2024-06-01 12:00".into(), "2024-06-01".into())
        );
    }
}
