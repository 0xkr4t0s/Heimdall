//! What the operator chose to export.

use std::collections::BTreeSet;

use heimdall_adapter_sdk::{AdapterInput, InputError};
use serde::Serialize;
use serde_json::{Value, json};

pub const MAX_TITLE: usize = 300;
pub const MAX_OPENING: usize = 20_000;
/// Ids in one list. A larger selection is `"all"`.
pub const MAX_IDS: usize = 5_000;
/// An entity id is at most this long (`graph.entity.id`), and every other id is shorter.
const MAX_ID: usize = 80;

/// Entities or notes: every one of the case, or these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    All,
    Some(BTreeSet<String>),
}

/// Evidence: every item, what the chosen entities cite, or these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidencePick {
    All,
    Cited,
    Some(BTreeSet<String>),
}

/// The job input. In JSON a choice is `"all"` (evidence also `"cited"`) or a list of ids; an empty
/// list is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportInput {
    /// The report's title; empty for the case's.
    pub title: String,
    /// The operator's own words at the top of the report.
    pub opening: String,
    pub entities: Pick,
    pub evidence: EvidencePick,
    pub notes: Pick,
}

impl Default for ExportInput {
    fn default() -> Self {
        Self {
            title: String::new(),
            opening: String::new(),
            entities: Pick::All,
            evidence: EvidencePick::Cited,
            notes: Pick::All,
        }
    }
}

impl ExportInput {
    /// Nothing is held back: every entity, item and note.
    pub fn is_whole_case(&self) -> bool {
        self.entities == Pick::All && self.evidence == EvidencePick::All && self.notes == Pick::All
    }
}

fn ids(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn check_list(field: &str, value: &Value, words: &str, sha256: bool, errors: &mut Vec<InputError>) {
    let Some(list) = value.as_array() else {
        errors.push(InputError::at(field, format!("Input should be {words} or a list of ids")));
        return;
    };
    if list.len() > MAX_IDS {
        errors.push(InputError::at(field, format!("List should have at most {MAX_IDS} items")));
        return;
    }
    for (index, item) in list.iter().enumerate() {
        let good = item.as_str().is_some_and(|id| {
            if sha256 {
                id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            } else {
                !id.is_empty() && id.len() <= MAX_ID && !id.contains('\0')
            }
        });
        if !good {
            let what = if sha256 { "a lower-case SHA-256" } else { "an id" };
            errors.push(InputError::new(vec![field.into(), index.into()], format!("Input should be {what}")));
            return;
        }
    }
}

fn text(
    object: &serde_json::Map<String, Value>,
    field: &str,
    max: usize,
    errors: &mut Vec<InputError>,
) -> String {
    match object.get(field) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.contains('\0') => {
            errors.push(InputError::at(field, "String should not contain NUL"));
            String::new()
        }
        Some(Value::String(s)) if s.chars().count() <= max => s.trim().to_owned(),
        Some(Value::String(_)) => {
            errors.push(InputError::at(field, format!("String should have at most {max} characters")));
            String::new()
        }
        Some(_) => {
            errors.push(InputError::at(field, "Input should be a valid string"));
            String::new()
        }
    }
}

impl AdapterInput for ExportInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(Vec::new(), "Input should be an object")]);
        };
        let mut errors = Vec::new();
        let title = text(object, "title", MAX_TITLE, &mut errors);
        let opening = text(object, "opening", MAX_OPENING, &mut errors);
        let mut pick = |field: &str| match object.get(field) {
            None => Pick::All,
            Some(Value::String(s)) if s == "all" => Pick::All,
            Some(value) => {
                check_list(field, value, "'all'", false, &mut errors);
                Pick::Some(ids(value).into_iter().collect())
            }
        };
        let entities = pick("entities");
        let notes = pick("notes");
        let evidence = match object.get("evidence") {
            None => EvidencePick::Cited,
            Some(Value::String(s)) if s == "cited" => EvidencePick::Cited,
            Some(Value::String(s)) if s == "all" => EvidencePick::All,
            Some(value) => {
                check_list("evidence", value, "'all', 'cited'", true, &mut errors);
                EvidencePick::Some(ids(value).into_iter().collect())
            }
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        let none = |pick: &Pick| matches!(pick, Pick::Some(ids) if ids.is_empty());
        let no_evidence = match &evidence {
            EvidencePick::All => false,
            // What nothing cites is nothing.
            EvidencePick::Cited => none(&entities),
            EvidencePick::Some(ids) => ids.is_empty(),
        };
        if none(&entities) && none(&notes) && no_evidence {
            return Err(vec![InputError::new(Vec::new(), "nothing was chosen to export")]);
        }
        Ok(Self { title, opening, entities, evidence, notes })
    }

    fn json_schema() -> Value {
        let ids = |max: usize| json!({"type": "array", "maxItems": max, "items": {"type": "string"}});
        json!({
            "title": "ExportInput",
            "type": "object",
            "properties": {
                "title": {"type": "string", "maxLength": MAX_TITLE, "default": ""},
                "opening": {"type": "string", "maxLength": MAX_OPENING, "default": ""},
                "entities": {"anyOf": [{"const": "all"}, ids(MAX_IDS)], "default": "all"},
                "evidence": {"anyOf": [{"enum": ["all", "cited"]}, ids(MAX_IDS)], "default": "cited"},
                "notes": {"anyOf": [{"const": "all"}, ids(MAX_IDS)], "default": "all"},
            },
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

impl Serialize for ExportInput {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let pick = |pick: &Pick| match pick {
            Pick::All => json!("all"),
            Pick::Some(ids) => json!(ids),
        };
        json!({
            "title": self.title,
            "opening": self.opening,
            "entities": pick(&self.entities),
            "evidence": match &self.evidence {
                EvidencePick::All => json!("all"),
                EvidencePick::Cited => json!("cited"),
                EvidencePick::Some(ids) => json!(ids),
            },
            "notes": pick(&self.notes),
        })
        .serialize(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_out_is_all_that_belongs_together() {
        let input = ExportInput::validate(&json!({})).unwrap();
        assert_eq!(input, ExportInput::default());
        assert!(!input.is_whole_case());
        assert!(ExportInput::validate(&json!({"evidence": "all"})).unwrap().is_whole_case());
    }

    #[test]
    fn a_choice_reads_back_as_it_was_stored() {
        let sha = "a".repeat(64);
        let raw = json!({
            "title": " Harbour ", "opening": "Text", "entities": ["e2", "e1", "e1"], "evidence": [sha], "notes": []
        });
        let input = ExportInput::validate(&raw).unwrap();
        assert_eq!(input.title, "Harbour");
        let stored = input.dump().unwrap();
        assert_eq!(stored["entities"], json!(["e1", "e2"]));
        assert_eq!(ExportInput::validate(&stored).unwrap(), input);
    }

    #[test]
    fn what_cant_be_exported_is_refused_where_it_stands() {
        let refused = |raw: Value| -> Vec<String> {
            ExportInput::validate(&raw).unwrap_err().iter().map(ToString::to_string).collect()
        };
        assert_eq!(refused(json!({"evidence": ["x"]})), ["evidence.0: Input should be a lower-case SHA-256"]);
        assert_eq!(
            refused(json!({"entities": "cited"})),
            ["entities: Input should be 'all' or a list of ids"]
        );
        assert_eq!(refused(json!({"notes": [""]})), ["notes.0: Input should be an id"]);
        assert_eq!(refused(json!({"title": "x".repeat(301)})).len(), 1);
        assert_eq!(refused(json!({"entities": vec!["e"; MAX_IDS + 1]})).len(), 1);
        for nothing in [
            json!({"entities": [], "notes": [], "evidence": []}),
            json!({"entities": [], "notes": [], "evidence": "cited"}),
        ] {
            assert_eq!(refused(nothing), [": nothing was chosen to export"]);
        }
    }
}
