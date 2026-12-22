//! What a job or a run works on: the evidence its input names, or the text it looks up.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;
use serde_json::Value;

/// The input fields that say what is looked up, the most telling first.
const TEXT_FIELDS: [&str; 6] = ["query", "username", "domain", "url", "start_url", "message"];
/// The longest `text`, in characters.
const TEXT_CHARS: usize = 300;

/// An evidence item an input names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub sha256: String,
    /// The item's original name, when it has one.
    pub name: Option<String>,
}

/// What a job or run works on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct About {
    /// The first evidence item the input names.
    pub evidence: Option<Named>,
    /// How many different ones it names.
    pub evidence_total: usize,
    /// The query, username, domain or address it looks up.
    pub text: Option<String>,
}

/// The names of evidence items, by case and SHA-256.
pub type Names = HashMap<(String, String), Option<String>>;

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The input itself, then each item of a job's `each`.
fn layers(input: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(input).chain(input.get("each").and_then(Value::as_array).into_iter().flatten())
}

/// The evidence items an input names, each once, in the order they appear.
pub fn evidence_of(input: &Value) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    layers(input)
        .filter_map(Value::as_object)
        .flat_map(|fields| fields.values())
        .filter_map(Value::as_str)
        .filter(|text| is_sha256(text) && seen.insert(*text))
        .collect()
}

fn text_of(input: &Value) -> Option<String> {
    TEXT_FIELDS.iter().find_map(|field| {
        layers(input)
            .filter_map(|layer| layer.get(field)?.as_str())
            .map(str::trim)
            .find(|text| !text.is_empty())
            .map(|text| text.chars().take(TEXT_CHARS).collect())
    })
}

/// What `input`, of a job or run in `case_id`, is about.
pub fn about(case_id: &str, input: &Value, names: &Names) -> About {
    let evidence = evidence_of(input);
    About {
        evidence_total: evidence.len(),
        evidence: evidence.first().map(|sha256| Named {
            sha256: (*sha256).to_owned(),
            name: names.get(&(case_id.to_owned(), (*sha256).to_owned())).cloned().flatten(),
        }),
        text: text_of(input),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn a_job_is_about_the_evidence_it_names_or_the_text_it_looks_up() {
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let names = Names::from([(("c1".to_owned(), a.clone()), Some("harbor.webp".to_owned()))]);

        let search = json!({"each": [{"frame_sha256": a}, {"frame_sha256": b}, {"frame_sha256": a}]});
        let found = about("c1", &search, &names);
        assert_eq!(found.evidence_total, 2);
        assert_eq!(
            found.evidence.unwrap(),
            Named { sha256: a.clone(), name: Some("harbor.webp".to_owned()) }
        );
        assert_eq!(found.text, None);

        // Another case's name for the same file is not this case's.
        assert_eq!(about("c2", &json!({"image_sha256": a}), &names).evidence.unwrap().name, None);

        let lookup = about("c1", &json!({"domain": " port.example ", "include_expired": true}), &names);
        assert_eq!((lookup.evidence, lookup.text.as_deref()), (None, Some("port.example")));
        assert_eq!(about("c1", &json!({"latitude": 1.5}), &names), About::default());
        assert_eq!(about("c1", &json!([]), &names), About::default());
    }

    #[test]
    fn a_long_text_is_cut_between_characters() {
        let text = about("c1", &json!({"query": "é".repeat(400)}), &Names::new()).text.unwrap();
        assert_eq!(text, "é".repeat(TEXT_CHARS));
    }
}
