//! What differs between what a monitor knows and what a check found. Pure.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::{Map, Value};
use time::OffsetDateTime;

use crate::watch::{Found, Watch};

/// An item as the monitor last saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub title: String,
    pub url: Option<String>,
    pub watched: Map<String, Value>,
    /// The last check that reports absence didn't have it.
    pub gone: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    New,
    Changed,
    Gone,
}

/// A watched field with another value than before.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldChange {
    pub field: String,
    pub before: Value,
    pub after: Value,
}

/// One thing that is new, changed or gone.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    pub change: ChangeKind,
    pub title: String,
    pub url: Option<String>,
    pub evidence_sha256: Option<String>,
    /// For a changed one, each field that changed.
    pub fields: Vec<FieldChange>,
    /// What identifies it and what is watched; of one that is gone only the latter is known.
    pub values: Map<String, Value>,
    /// The saved photos of it, by hash, in the order the source gave them (CORE-015).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub photos: Vec<String>,
}

/// What a check brought.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Diff {
    /// New first, then changed, then gone; each in the order the check gave them.
    pub changes: Vec<Change>,
    /// The keys that are no longer there (only where the watch reports that).
    pub gone: Vec<String>,
}

/// Drops results that repeat a key, keeping the first.
pub fn distinct(found: Vec<Found>) -> Vec<Found> {
    let mut seen = HashSet::new();
    found.into_iter().filter(|f| seen.insert(f.key.clone())).collect()
}

/// Compares a check with what the monitor knows. `found` holds each key once ([`distinct`]). A result
/// that no check had but that is from before `since` was missed until now, and is no news.
pub fn diff(
    watch: &Watch,
    known: &HashMap<String, Known>,
    found: &[Found],
    since: Option<OffsetDateTime>,
) -> Diff {
    let mut out = Diff::default();
    let mut changed = Vec::new();
    for item in found {
        let change = |change, fields| Change {
            change,
            title: item.title.clone(),
            url: item.url.clone(),
            evidence_sha256: item.evidence_sha256.clone(),
            fields,
            values: item.values.clone(),
            photos: item.photos.clone(),
        };
        match known.get(&item.key).filter(|k| !k.gone) {
            None => {
                let old = item.dated.zip(since).is_some_and(|(dated, since)| dated < since);
                if watch.reports.new && !old {
                    out.changes.push(change(ChangeKind::New, Vec::new()));
                }
            }
            Some(before) => {
                let fields = field_changes(&before.watched, &item.watched);
                if watch.reports.changed && !fields.is_empty() {
                    changed.push(change(ChangeKind::Changed, fields));
                }
            }
        }
    }
    out.changes.append(&mut changed);
    if watch.reports.gone {
        let here: HashSet<&str> = found.iter().map(|f| f.key.as_str()).collect();
        let mut missing: Vec<(&String, &Known)> =
            known.iter().filter(|(key, k)| !k.gone && !here.contains(key.as_str())).collect();
        missing.sort_by(|a, b| (&a.1.title, a.0).cmp(&(&b.1.title, b.0)));
        for (key, k) in missing {
            out.changes.push(Change {
                change: ChangeKind::Gone,
                title: k.title.clone(),
                url: k.url.clone(),
                evidence_sha256: None,
                fields: Vec::new(),
                values: k.watched.clone(),
                photos: Vec::new(),
            });
            out.gone.push(key.clone());
        }
    }
    out
}

/// A field the monitor has no earlier value of (the watch has come to include it since) is no change.
fn field_changes(before: &Map<String, Value>, after: &Map<String, Value>) -> Vec<FieldChange> {
    after
        .iter()
        .filter_map(|(field, now)| {
            let was = before.get(field)?;
            (was != now).then(|| FieldChange {
                field: field.clone(),
                before: was.clone(),
                after: now.clone(),
            })
        })
        .collect()
}

/// "2 new pages, 1 fact check changed, 3 records gone".
pub fn in_words(watch: &Watch, changes: &[Change]) -> String {
    let count = |kind| changes.iter().filter(|c| c.change == kind).count();
    let (new, changed, gone) = (count(ChangeKind::New), count(ChangeKind::Changed), count(ChangeKind::Gone));
    let mut parts = Vec::new();
    if new > 0 {
        parts.push(format!("{new} new {}", watch.noun(new)));
    }
    if changed > 0 {
        parts.push(format!("{changed} {} changed", watch.noun(changed)));
    }
    if gone > 0 {
        parts.push(format!("{gone} {} gone", watch.noun(gone)));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::watch::Reports;

    const RECORDS: Watch = Watch {
        adapter: "t",
        result: "Record",
        noun: ("record", "records"),
        key: &["name"],
        watched: &["value"],
        title: |r| r["name"].as_str().unwrap_or_default().to_owned(),
        url: None,
        reports: Reports { new: true, changed: true, gone: true },
        dated: Some("at"),
        switches: &[],
        unused: &[],
        media: None,
    };

    fn found(items: &[(&str, &str)]) -> Vec<Found> {
        items.iter().filter_map(|(n, v)| RECORDS.read(&json!({"name": n, "value": v}))).collect()
    }

    fn known(items: &[(&str, &str)]) -> HashMap<String, Known> {
        found(items)
            .into_iter()
            .map(|f| (f.key, Known { title: f.title, url: None, watched: f.watched, gone: false }))
            .collect()
    }

    fn kinds(d: &Diff) -> Vec<(ChangeKind, &str)> {
        d.changes.iter().map(|c| (c.change, c.title.as_str())).collect()
    }

    #[test]
    fn core008_new_changed_and_gone_are_told_apart() {
        let d = diff(
            &RECORDS,
            &known(&[("a", "1"), ("b", "1"), ("c", "1")]),
            &found(&[("b", "2"), ("d", "1"), ("a", "1")]),
            None,
        );
        assert_eq!(kinds(&d), [(ChangeKind::New, "d"), (ChangeKind::Changed, "b"), (ChangeKind::Gone, "c")]);
        assert_eq!(
            d.changes[1].fields,
            [FieldChange { field: "value".into(), before: json!("1"), after: json!("2") }]
        );
        assert_eq!(in_words(&RECORDS, &d.changes), "1 new record, 1 record changed, 1 record gone");
    }

    #[test]
    fn core008_the_same_answer_again_is_no_news() {
        let same = [("a", "1"), ("b", "2")];
        assert_eq!(diff(&RECORDS, &known(&same), &found(&same), None), Diff::default());
    }

    #[test]
    fn core008_what_is_gone_is_reported_once_and_is_new_when_it_returns() {
        let mut k = known(&[("a", "1")]);
        for item in k.values_mut() {
            item.gone = true;
        }
        assert_eq!(diff(&RECORDS, &k, &[], None), Diff::default());
        assert_eq!(kinds(&diff(&RECORDS, &k, &found(&[("a", "1")]), None)), [(ChangeKind::New, "a")]);
    }

    #[test]
    fn core008_a_source_with_partial_answers_never_reports_absence() {
        let partial = Watch { reports: Reports { new: true, changed: false, gone: false }, ..RECORDS };
        let d = diff(&partial, &known(&[("a", "1"), ("b", "1")]), &found(&[("a", "2")]), None);
        assert_eq!(d, Diff::default());
    }

    #[test]
    fn ti006_what_a_source_left_out_before_is_no_news_when_it_is_old() {
        let at = |name: &str, at: Value| RECORDS.read(&json!({"name": name, "at": at})).into_iter();
        let mut found: Vec<Found> = at("old", json!("2026-01-01T00:00:00")).collect();
        found.extend(at("new", json!("2026-03-01T00:00:00.5")));
        found.extend(at("undated", Value::Null));
        let since = Some(time::macros::datetime!(2026-02-01 0:00 UTC));
        let d = diff(&RECORDS, &HashMap::new(), &found, since);
        assert_eq!(kinds(&d), [(ChangeKind::New, "new"), (ChangeKind::New, "undated")]);
    }

    #[test]
    fn a_field_that_was_never_recorded_is_no_change() {
        let mut k = known(&[("a", "1")]);
        for item in k.values_mut() {
            item.watched.clear();
        }
        assert_eq!(diff(&RECORDS, &k, &found(&[("a", "1")]), None), Diff::default());
    }

    #[test]
    fn a_repeated_key_counts_once() {
        assert_eq!(distinct(found(&[("a", "1"), ("a", "2"), ("b", "1")])).len(), 2);
    }
}
