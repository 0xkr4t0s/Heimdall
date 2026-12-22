//! A dossier's blocks as data (ADR-0061): what each one shows, not what that is today.
//!
//! A block is an object with an `id` and a `kind`; the other fields are the kind's own. A new kind is a
//! new variant of [`Show`] and changes none of the old ones. Unknown kinds and fields are refused.

use std::collections::BTreeSet;

use heimdall_core::ids::new_id;
use heimdall_explore::query::Sort;
use heimdall_explore::{Chains, Set};
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MAX_BLOCKS: usize = 300;
/// Characters of one text, and of all the texts of a dossier.
pub const MAX_TEXT: usize = 50_000;
pub const MAX_TEXTS: usize = 500_000;
pub const MAX_HEADING: usize = 300;
pub const MAX_CAPTION: usize = 2_000;
pub const MAX_COLUMNS: usize = 12;
pub const MAX_ROWS: usize = 200;
/// Files named in one timeline.
pub const MAX_MEDIA: usize = 200;
const MAX_ID: usize = 80;

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub id: String,
    pub show: Show,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Show {
    Text(Text),
    Entity(OneEntity),
    Set(Table),
    Chain(Linked),
    Map(MapView),
    Evidence(OneItem),
    Timeline(Timeline),
}

/// The operator's own words. `# `, `## ` and `### ` open a heading, `- ` a line of a list, an empty
/// line a paragraph, and `**` stands around bold text. Everything else is itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub text: String,
}

/// One entity with its values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OneEntity {
    pub entity: String,
    /// Only these properties; all of them when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub props: Option<Vec<String>>,
}

/// A table of the entities of a set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heading: String,
    pub set: Set,
    /// Beside the entity's name and type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<Sort>,
    #[serde(default = "rows")]
    pub limit: usize,
}

fn rows() -> usize {
    50
}

/// How two sets are connected (GRAPH-012).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Linked {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heading: String,
    /// The question. A dossier is of one case, so `across` changes nothing here.
    pub chains: Chains,
}

/// The entities of a set that have coordinates, on a map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapView {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heading: String,
    pub set: Set,
    /// West, south, east, north; around the places when left out. West is over east across the
    /// antimeridian. What lies outside it isn't shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<[f64; 4]>,
}

/// One evidence item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OneItem {
    pub sha256: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caption: String,
}

/// When images and videos of the case were made, as its Timeline tab works it out (MV-018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timeline {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub heading: String,
    /// These; every one of the case when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Vec<String>>,
}

const KINDS: [&str; 7] = ["text", "entity", "set", "chain", "map", "evidence", "timeline"];

impl Show {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Entity(_) => "entity",
            Self::Set(_) => "set",
            Self::Chain(_) => "chain",
            Self::Map(_) => "map",
            Self::Evidence(_) => "evidence",
            Self::Timeline(_) => "timeline",
        }
    }

    /// It shows something of the case, and so changes with it.
    pub fn is_live(&self) -> bool {
        !matches!(self, Self::Text(_))
    }

    /// It shows the same thing of the case, whatever the operator wrote above or under it.
    pub fn same_as(&self, other: &Self) -> bool {
        let data = |show: &Self| {
            let mut fields = show.to_json();
            fields.remove("heading");
            fields.remove("caption");
            fields
        };
        data(self) == data(other)
    }

    /// The block without its id, as it is stored.
    pub fn to_json(&self) -> Map<String, Value> {
        let fields = match self {
            Self::Text(x) => serde_json::to_value(x),
            Self::Entity(x) => serde_json::to_value(x),
            Self::Set(x) => serde_json::to_value(x),
            Self::Chain(x) => serde_json::to_value(x),
            Self::Map(x) => serde_json::to_value(x),
            Self::Evidence(x) => serde_json::to_value(x),
            Self::Timeline(x) => serde_json::to_value(x),
        };
        let mut out = match fields {
            Ok(Value::Object(fields)) => fields,
            // Structs with text keys: nothing serde_json can't write.
            _ => Map::new(),
        };
        out.insert("kind".to_owned(), self.kind().into());
        out
    }

    /// Reads what [`Show::to_json`] wrote, or a request. An `id` in it is not looked at.
    pub fn read(value: &Value, loc: &[LocPart]) -> Result<Self, Vec<FieldError>> {
        let one = |loc: Vec<LocPart>, msg: String| vec![FieldError { loc, msg }];
        let at = |name: &str| loc.iter().cloned().chain([name.into()]).collect::<Vec<_>>();
        let Some(object) = value.as_object() else {
            return Err(one(loc.to_vec(), heimdall_http::body::NOT_AN_OBJECT.to_owned()));
        };
        let mut fields = object.clone();
        fields.remove("id");
        let kind = fields.remove("kind");
        let fields = Value::Object(fields);
        fn typed<T: DeserializeOwned>(fields: Value, loc: &[LocPart]) -> Result<T, Vec<FieldError>> {
            serde_path_to_error::deserialize::<_, T>(fields).map_err(|e| {
                let path = e.path().iter().filter_map(|segment| match segment {
                    serde_path_to_error::Segment::Seq { index } => Some(LocPart::from(*index)),
                    serde_path_to_error::Segment::Map { key } => Some(key.as_str().into()),
                    serde_path_to_error::Segment::Enum { variant } => Some(variant.as_str().into()),
                    serde_path_to_error::Segment::Unknown => None,
                });
                let loc = loc.iter().cloned().chain(path).collect();
                vec![FieldError { loc, msg: e.inner().to_string() }]
            })
        }
        let show = match kind.as_ref().and_then(Value::as_str) {
            Some("text") => Self::Text(typed(fields, loc)?),
            Some("entity") => Self::Entity(typed(fields, loc)?),
            Some("set") => Self::Set(typed(fields, loc)?),
            Some("chain") => Self::Chain(typed(fields, loc)?),
            Some("map") => Self::Map(typed(fields, loc)?),
            Some("evidence") => Self::Evidence(typed(fields, loc)?),
            Some("timeline") => Self::Timeline(typed(fields, loc)?),
            _ => return Err(one(at("kind"), format!("Input should be one of {}", KINDS.join(", ")))),
        };
        let errors = show.problems(&at);
        if errors.is_empty() { Ok(show) } else { Err(errors) }
    }

    /// What is wrong with it whatever the case holds.
    fn problems(&self, at: &impl Fn(&str) -> Vec<LocPart>) -> Vec<FieldError> {
        let mut errors = Vec::new();
        let mut error = |field: &str, msg: String| errors.push(FieldError { loc: at(field), msg });
        let long = |text: &str, max: usize| text.chars().count() > max;
        match self {
            Self::Text(x) => {
                if long(&x.text, MAX_TEXT) {
                    error("text", format!("String should have at most {MAX_TEXT} characters"));
                }
            }
            Self::Entity(x) => {
                if x.entity.is_empty() || long(&x.entity, MAX_ID) {
                    error("entity", "Input should be an id".to_owned());
                }
                if x.props.as_ref().is_some_and(|props| props.is_empty() || props.len() > 100) {
                    error("props", "from 1 to 100 properties; leave it out for all".to_owned());
                }
            }
            Self::Set(x) => {
                if long(&x.heading, MAX_HEADING) {
                    error("heading", format!("String should have at most {MAX_HEADING} characters"));
                }
                if x.columns.len() > MAX_COLUMNS {
                    error("columns", format!("at most {MAX_COLUMNS} columns"));
                }
                if !(1..=MAX_ROWS).contains(&x.limit) {
                    error("limit", format!("from 1 to {MAX_ROWS}"));
                }
            }
            Self::Chain(x) => {
                if long(&x.heading, MAX_HEADING) {
                    error("heading", format!("String should have at most {MAX_HEADING} characters"));
                }
            }
            Self::Map(x) => {
                if long(&x.heading, MAX_HEADING) {
                    error("heading", format!("String should have at most {MAX_HEADING} characters"));
                }
                if let Some([west, south, east, north]) = x.view {
                    let inside = [west, east].iter().all(|lon| (-180.0..=180.0).contains(lon))
                        && [south, north].iter().all(|lat| (-90.0..=90.0).contains(lat));
                    #[allow(clippy::float_cmp)] // the same number twice is no width
                    if !inside || south >= north || west == east {
                        error("view", "west, south, east, north in degrees, with some room in it".to_owned());
                    }
                }
            }
            Self::Evidence(x) => {
                if !is_sha256(&x.sha256) {
                    error("sha256", "Input should be a lower-case SHA-256".to_owned());
                }
                if long(&x.caption, MAX_CAPTION) {
                    error("caption", format!("String should have at most {MAX_CAPTION} characters"));
                }
            }
            Self::Timeline(x) => {
                if long(&x.heading, MAX_HEADING) {
                    error("heading", format!("String should have at most {MAX_HEADING} characters"));
                }
                if let Some(media) = &x.media {
                    if media.is_empty() || media.len() > MAX_MEDIA {
                        error("media", format!("from 1 to {MAX_MEDIA} files; leave it out for all"));
                    } else if !media.iter().all(|sha256| is_sha256(sha256)) {
                        error("media", "Input should be lower-case SHA-256 hashes".to_owned());
                    }
                }
            }
        }
        errors
    }
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Postgres keeps no null character in text or jsonb.
fn has_null(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(values) => values.iter().any(has_null),
        Value::Object(fields) => fields.iter().any(|(key, value)| key.contains('\0') || has_null(value)),
        _ => false,
    }
}

impl Block {
    pub fn to_json(&self) -> Value {
        let mut out = self.show.to_json();
        out.insert("id".to_owned(), self.id.as_str().into());
        Value::Object(out)
    }
}

/// Reads a dossier's blocks. One without an id is new and gets one; an editor sends the others' back.
pub fn read_blocks(value: &Value, loc: &[LocPart]) -> Result<Vec<Block>, Vec<FieldError>> {
    let one = |msg: String| Err(vec![FieldError { loc: loc.to_vec(), msg }]);
    let Some(list) = value.as_array() else {
        return one("Input should be a valid list".to_owned());
    };
    if list.len() > MAX_BLOCKS {
        return one(format!("List should have at most {MAX_BLOCKS} items"));
    }
    let (mut blocks, mut errors, mut ids, mut texts) = (Vec::new(), Vec::new(), BTreeSet::new(), 0);
    for (n, raw) in list.iter().enumerate() {
        let at: Vec<LocPart> = loc.iter().cloned().chain([n.into()]).collect();
        let mut error = |field: Option<&str>, msg: &str| {
            let loc = at.iter().cloned().chain(field.map(LocPart::from)).collect();
            errors.push(FieldError { loc, msg: msg.to_owned() });
        };
        if has_null(raw) {
            error(None, "String should not contain NUL");
            continue;
        }
        let id = match raw.get("id") {
            None | Some(Value::Null) => new_id(),
            Some(Value::String(id))
                if (1..=26).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric()) =>
            {
                id.clone()
            }
            Some(_) => {
                error(Some("id"), "Input should be a block's id, or left out for a new one");
                continue;
            }
        };
        if !ids.insert(id.clone()) {
            error(Some("id"), "two blocks can't have the same id");
            continue;
        }
        match Show::read(raw, &at) {
            Ok(show) => {
                if let Show::Text(text) = &show {
                    texts += text.text.chars().count();
                }
                blocks.push(Block { id, show });
            }
            Err(found) => errors.extend(found),
        }
    }
    if texts > MAX_TEXTS {
        return one(format!("the texts should have at most {MAX_TEXTS} characters together"));
    }
    if errors.is_empty() { Ok(blocks) } else { Err(errors) }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn blocks_read_back_as_they_were_written() {
        let sha = "a".repeat(64);
        let set = json!({"find": {"where": [{"type": {"is": ["Person"]}},
            {"value": {"props": ["birthDate"], "from": "1980"}}, {"value": {"props": ["amount"], "from": 1.5}}]}});
        let raw = json!([
            {"id": "b1", "kind": "text", "text": "# One\n\nTwo"},
            {"id": "b2", "kind": "entity", "entity": "e1", "props": ["name"]},
            {"id": "b3", "kind": "set", "heading": "People", "set": set, "columns": ["name"],
             "sort": [{"by": {"field": "caption"}, "desc": true}], "limit": 5},
            {"id": "b7", "kind": "chain", "heading": "How",
             "chains": {"from": {"ids": ["e1"]}, "to": set, "max_links": 3, "across": false}},
            {"id": "b4", "kind": "map", "set": {"ids": ["e1"]}, "view": [170.0, -10.0, -170.0, 10.0]},
            {"id": "b5", "kind": "evidence", "sha256": sha, "caption": "The quay"},
            {"id": "b6", "kind": "timeline"},
        ]);
        let blocks = read_blocks(&raw, &[]).unwrap();
        let again = Value::Array(blocks.iter().map(Block::to_json).collect());
        assert_eq!(again, raw);
        assert_eq!(read_blocks(&again, &[]).unwrap(), blocks);
        let kinds: Vec<&str> = blocks.iter().map(|b| b.show.kind()).collect();
        assert_eq!(kinds, KINDS);
    }

    #[test]
    fn a_new_block_gets_an_id_and_two_never_share_one() {
        let text = json!({"kind": "text", "text": ""});
        let blocks = read_blocks(&json!([text, text]), &[]).unwrap();
        assert_ne!(blocks[0].id, blocks[1].id);
        let twice = json!([{"id": "a", "kind": "text", "text": ""}, {"id": "a", "kind": "timeline"}]);
        assert_eq!(read_blocks(&twice, &[]).unwrap_err()[0].msg, "two blocks can't have the same id");
    }

    #[test]
    fn what_no_case_could_show_is_refused_where_it_stands() {
        for (raw, at) in [
            (json!({"kind": "graph"}), "0.kind"),
            (json!({"kind": "chain"}), "0"),
            (json!({"kind": "chain", "chains": {"from": {"ids": []}, "hops": 1}}), "0.chains.hops"),
            (json!({"kind": "text"}), "0"),
            (json!({"kind": "text", "text": "a\u{0}"}), "0"),
            (json!({"kind": "text", "text": "a", "by": "ai"}), "0.by"),
            (json!({"kind": "text", "text": "x".repeat(MAX_TEXT + 1)}), "0.text"),
            (json!({"kind": "entity", "entity": ""}), "0.entity"),
            (json!({"kind": "entity", "entity": "e", "props": []}), "0.props"),
            (json!({"kind": "set", "set": {"ids": []}, "limit": 201}), "0.limit"),
            (json!({"kind": "set", "set": {"all": 1}}), "0.set"),
            (json!({"kind": "map", "set": {"ids": []}, "view": [1.0, 5.0, 2.0, 5.0]}), "0.view"),
            (json!({"kind": "map", "set": {"ids": []}, "view": [1.0, 5.0, 200.0, 6.0]}), "0.view"),
            (json!({"kind": "evidence", "sha256": "ABC"}), "0.sha256"),
            (json!({"kind": "timeline", "media": []}), "0.media"),
            (json!({"id": "../x", "kind": "timeline"}), "0.id"),
            (json!("text"), "0"),
        ] {
            let errors = read_blocks(&json!([raw]), &[]).unwrap_err();
            let loc: Vec<String> = serde_json::to_value(&errors[0].loc)
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part.as_str().map_or_else(|| part.to_string(), str::to_owned))
                .collect();
            assert_eq!(loc.join("."), at, "{raw}: {}", errors[0].msg);
        }
    }
}
