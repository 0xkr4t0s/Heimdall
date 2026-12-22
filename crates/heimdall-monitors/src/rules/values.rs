//! What a rule takes from an alert. Pure.
//!
//! An alert's payload is mostly text from outside, so a rule names where each field of its input comes from
//! out of a short list, and nothing is made up from several of them.

use std::collections::{BTreeMap, HashSet};

use reqwest::Url;
use serde_json::{Map, Value};

use crate::watch::is_sha256;

/// The sources without a name of their own, as a rule writes them.
pub const SOURCES: [&str; 5] = ["evidence_sha256", "host", PHOTO, "title", "url"];

/// [`Source::Photo`], as a rule writes it.
pub const PHOTO: &str = "photo_sha256";

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The title, the address and the evidence of the change.
    Title,
    Url,
    Evidence,
    /// The first of its saved photos that the rules haven't had located yet.
    Photo,
    /// The host of the address, which a domain recipe starts from.
    Host,
    /// `values.<field>`: a field of the result that identifies it or is watched.
    Value(String),
    /// `input.<field>`: a field of the monitor's own input.
    Input(String),
}

impl Source {
    pub fn parse(text: &str) -> Option<Self> {
        let named = |prefix: &str| text.strip_prefix(prefix).filter(|f| !f.is_empty()).map(str::to_owned);
        match text {
            "title" => Some(Self::Title),
            "url" => Some(Self::Url),
            "evidence_sha256" => Some(Self::Evidence),
            PHOTO => Some(Self::Photo),
            "host" => Some(Self::Host),
            _ => named("values.").map(Self::Value).or_else(|| named("input.").map(Self::Input)),
        }
    }

    /// The value in this change, when there is one and it is text.
    fn read(
        &self,
        change: &Value,
        monitor_input: &Map<String, Value>,
        located: &HashSet<String>,
    ) -> Option<String> {
        let url = || change["url"].as_str();
        let text = match self {
            Self::Title => change["title"].as_str().map(str::to_owned),
            Self::Url => url().map(str::to_owned),
            Self::Evidence => change["evidence_sha256"].as_str().filter(|s| is_sha256(s)).map(str::to_owned),
            Self::Photo => photos(change).find(|s| !located.contains(*s)).map(str::to_owned),
            Self::Host => Url::parse(url()?).ok()?.host_str().map(str::to_owned),
            Self::Value(field) => change["values"][field.as_str()].as_str().map(str::to_owned),
            Self::Input(field) => monitor_input.get(field)?.as_str().map(str::to_owned),
        }?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// The saved photos a change names.
fn photos(change: &Value) -> impl Iterator<Item = &str> {
    change["photos"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| is_sha256(s))
}

/// What a rule got out of an alert.
#[derive(Debug, Clone, PartialEq)]
pub struct Taken {
    pub values: Map<String, Value>,
    /// What the rule could have taken besides what it took, as it starts once per alert: changes of the
    /// kinds it looks at, or for a rule that takes a photo the other photos that aren't located yet.
    pub left_out: i32,
}

/// Reads the values from the first change of `kinds` that has them all; the error says why none has.
/// `located` are photos to pass over: a repost is no news.
pub fn take(
    payload: &Value,
    monitor_input: &Map<String, Value>,
    kinds: &[String],
    sources: &BTreeMap<String, String>,
    located: &HashSet<String>,
) -> Result<Taken, String> {
    let fits = |c: &&Value| c["change"].as_str().is_some_and(|kind| kinds.iter().any(|k| k == kind));
    let changes: Vec<&Value> = payload["changes"].as_array().into_iter().flatten().filter(fits).collect();
    if changes.is_empty() {
        return Err(format!("nothing in the alert is {}", kinds.join(" or ")));
    }
    let of = |change: &Value| -> Result<Map<String, Value>, String> {
        sources
            .iter()
            .map(|(field, source)| {
                let value = Source::parse(source).and_then(|s| s.read(change, monitor_input, located));
                value.map(|v| (field.clone(), Value::String(v))).ok_or_else(|| source.clone())
            })
            .collect()
    };
    let mut missing = None;
    for change in &changes {
        match of(change) {
            Ok(values) => {
                let of_photos = sources.values().any(|s| s == PHOTO);
                let left_out = if of_photos {
                    photos_left(payload, &changes, located)
                } else {
                    left_out(payload, kinds, changes.len())
                };
                return Ok(Taken { values, left_out });
            }
            Err(source) => missing = missing.or(Some(source)),
        }
    }
    let missing = missing.unwrap_or_default();
    if missing == PHOTO && changes.iter().any(|c| photos(c).next().is_some()) {
        return Err("a rule has had every photo in the alert located before".to_owned());
    }
    Err(format!("the alert has no {missing}"))
}

/// The photos besides the one that was taken. Those the alert only counts are taken for new ones.
fn photos_left(payload: &Value, changes: &[&Value], located: &HashSet<String>) -> i32 {
    let named: Vec<&str> = changes.iter().flat_map(|c| photos(c)).collect();
    let open: HashSet<&str> = named.iter().copied().filter(|s| !located.contains(*s)).collect();
    let all = payload["photos"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
    let left = open.len() + all.saturating_sub(named.len());
    i32::try_from(left.saturating_sub(1)).unwrap_or(i32::MAX)
}

/// An alert names only the first changes; its counts cover all of them.
fn left_out(payload: &Value, kinds: &[String], named: usize) -> i32 {
    let counted: i64 = kinds.iter().filter_map(|kind| payload["counts"][kind.as_str()].as_i64()).sum();
    let all = counted.max(i64::try_from(named).unwrap_or(i64::MAX));
    i32::try_from(all - 1).unwrap_or(i32::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sources(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(f, s)| ((*f).to_owned(), (*s).to_owned())).collect()
    }

    fn kinds(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn alert() -> Value {
        json!({
            "counts": {"new": 60, "changed": 1, "gone": 0},
            "changes": [
                {"change": "new", "title": "No address", "url": null, "evidence_sha256": null, "values": {}},
                {"change": "new", "title": " Quay ", "url": "https://User@Shop.Example:8443/a?b",
                 "evidence_sha256": "short", "values": {"username": "quay_7", "nameservers": ["ns1"], "n": 4}},
                {"change": "changed", "title": "Pier", "url": "https://pier.example/",
                 "evidence_sha256": "ab".repeat(32), "values": {"username": ""}},
            ],
        })
    }

    #[test]
    fn core016_values_come_from_the_first_change_that_has_them_all() {
        let input = json!({"query": "harbour"}).as_object().unwrap().clone();
        let new = kinds(&["new"]);
        let got = take(
            &alert(),
            &input,
            &new,
            &sources(&[
                ("a", "title"),
                ("b", "url"),
                ("c", "host"),
                ("d", "values.username"),
                ("e", "input.query"),
            ]),
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(
            Value::Object(got.values),
            json!({"a": "Quay", "b": "https://User@Shop.Example:8443/a?b", "c": "shop.example",
                   "d": "quay_7", "e": "harbour"})
        );
        assert_eq!(got.left_out, 59);
        let both = kinds(&["new", "changed"]);
        let got =
            take(&alert(), &input, &both, &sources(&[("e", "evidence_sha256")]), &HashSet::new()).unwrap();
        assert_eq!((got.values["e"].as_str().unwrap().len(), got.left_out), (64, 60));
    }

    #[test]
    fn core016_what_isnt_there_or_isnt_text_starts_nothing() {
        let none = Map::new();
        for (kind, source, says) in [
            ("gone", "title", "nothing in the alert is gone"),
            ("new", "evidence_sha256", "no evidence_sha256"),
            ("new", "values.nameservers", "no values.nameservers"),
            ("new", "values.n", "no values.n"),
            ("changed", "values.username", "no values.username"),
            ("new", "input.query", "no input.query"),
            ("new", "photo_sha256", "the alert has no photo_sha256"),
        ] {
            let why = take(&alert(), &none, &kinds(&[kind]), &sources(&[("f", source)]), &HashSet::new())
                .unwrap_err();
            assert!(why.contains(says), "{why}");
        }
        assert!(take(&json!({}), &none, &kinds(&["new"]), &sources(&[]), &HashSet::new()).is_err());
    }

    #[test]
    fn core016_the_first_photo_not_located_yet_is_taken_and_the_others_are_counted() {
        let [a, b, c] = ["a", "b", "c"].map(|s| s.repeat(64));
        // Fifty posts can be named; the last two photos are on one that isn't.
        let payload = json!({"photos": 6, "changes": [
            {"change": "new", "title": "Text only"},
            {"change": "new", "title": "Two", "photos": [a, b]},
            {"change": "new", "title": "A repost and one more", "photos": [a, c]},
        ]});
        let from = sources(&[("subject_sha256", PHOTO)]);
        let of = |located: &[&String]| {
            let located = located.iter().map(|s| (*s).clone()).collect();
            take(&payload, &Map::new(), &kinds(&["new"]), &from, &located)
                .map(|t| (t.values["subject_sha256"].as_str().unwrap().to_owned(), t.left_out))
        };
        assert_eq!(of(&[]), Ok((a.clone(), 4)));
        assert_eq!(of(&[&a]), Ok((b.clone(), 3)));
        assert_eq!(of(&[&a, &b]), Ok((c.clone(), 2)));
        assert_eq!(of(&[&a, &b, &c]).unwrap_err(), "a rule has had every photo in the alert located before");
    }

    #[test]
    fn core016_only_the_listed_sources_can_be_named() {
        for known in SOURCES.iter().chain(&["values.a", "input.b"]) {
            assert!(Source::parse(known).is_some(), "{known}");
        }
        for unknown in ["", "values", "values.", "input.", "payload.title", "monitor"] {
            assert_eq!(Source::parse(unknown), None, "{unknown}");
        }
    }
}
