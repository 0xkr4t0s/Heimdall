//! Spans of time and sets of them: what a time claim allows, and what is left when claims are put
//! together.

use heimdall_graph::routes::output::opt_time;
use serde::Serialize;
use time::OffsetDateTime;

/// A span of time with both ends in it; `None` is an open end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Span {
    #[serde(serialize_with = "opt_time")]
    pub start: Option<OffsetDateTime>,
    #[serde(serialize_with = "opt_time")]
    pub end: Option<OffsetDateTime>,
}

impl Span {
    /// All of time.
    pub const ALWAYS: Self = Self { start: None, end: None };

    pub const fn new(start: OffsetDateTime, end: OffsetDateTime) -> Self {
        Self { start: Some(start), end: Some(end) }
    }

    /// Up to and including `end`.
    pub const fn until(end: OffsetDateTime) -> Self {
        Self { start: None, end: Some(end) }
    }

    /// From `start` on.
    pub const fn from(start: OffsetDateTime) -> Self {
        Self { start: Some(start), end: None }
    }

    fn is_empty(&self) -> bool {
        matches!((self.start, self.end), (Some(s), Some(e)) if s > e)
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        // `None` sorts first, which is right for a start (open = earliest) and not for an end.
        let start = self.start.max(other.start);
        let end = match (self.end, other.end) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let both = Self { start, end };
        (!both.is_empty()).then_some(both)
    }
}

/// The spans in order, those that touch or overlap joined.
pub fn normalise(mut spans: Vec<Span>) -> Vec<Span> {
    spans.retain(|s| !s.is_empty());
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = out.last_mut()
            && last.end.is_none_or(|end| span.start.is_none_or(|start| start <= end))
        {
            last.end = match (last.end, span.end) {
                (Some(a), Some(b)) => Some(a.max(b)),
                _ => None,
            };
            continue;
        }
        out.push(span);
    }
    out
}

/// What two sets (each in order, without overlaps) have in common; empty when nothing is.
pub fn intersect(a: &[Span], b: &[Span]) -> Vec<Span> {
    normalise(a.iter().flat_map(|x| b.iter().filter_map(|y| x.intersect(y))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const A: OffsetDateTime = datetime!(2026-10-01 00:00 UTC);
    const B: OffsetDateTime = datetime!(2026-10-02 00:00 UTC);
    const C: OffsetDateTime = datetime!(2026-10-03 00:00 UTC);
    const D: OffsetDateTime = datetime!(2026-10-04 00:00 UTC);

    #[test]
    fn open_ends_reach_as_far_as_they_can() {
        assert_eq!(intersect(&[Span::until(C)], &[Span::from(B)]), [Span::new(B, C)]);
        assert_eq!(intersect(&[Span::ALWAYS], &[Span::until(B)]), [Span::until(B)]);
        assert_eq!(intersect(&[Span::until(A)], &[Span::from(B)]), []);
    }

    #[test]
    fn a_shared_end_is_in_both() {
        assert_eq!(intersect(&[Span::until(B)], &[Span::from(B)]), [Span::new(B, B)]);
    }

    #[test]
    fn sets_are_joined_and_cut_piece_by_piece() {
        assert_eq!(
            normalise(vec![Span::new(C, D), Span::until(A), Span::new(A, B), Span::new(D, C)]),
            [Span::until(B), Span::new(C, D)]
        );
        let either = [Span::until(A), Span::new(B, C), Span::from(D)];
        assert_eq!(
            intersect(&either, &[Span::new(A, D)]),
            [Span::new(A, A), Span::new(B, C), Span::new(D, D)]
        );
        assert_eq!(normalise(vec![Span::from(A), Span::new(B, C)]), [Span::from(A)]);
    }
}
