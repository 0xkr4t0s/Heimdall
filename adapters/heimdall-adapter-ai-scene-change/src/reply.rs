//! What the model answers, and what of it stands.
//!
//! `serde_json` writes the schema's properties in alphabetical order and the model answers in that
//! order, so the names are chosen to read well that way: the changes and the hidden ground first, the
//! verdict last. A change is an item of plain JSON until it is checked, so a malformed one is dropped
//! and not the answer.

use heimdall_adapter_sdk::{StructuredOutput, pystr};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::shown::{Fractions, Shown};

/// What a change is of.
pub const KINDS: [&str; 9] =
    ["building", "earthworks", "road", "clearing", "burn", "damage", "water", "vessel", "other"];
/// Changes kept, and entries of `dropped`.
pub const MAX_CHANGES: usize = 20;
/// Characters kept of each text.
const MAX_TEXT: usize = 600;
/// Characters kept of the summary.
const MAX_SUMMARY: usize = 1500;

/// The answer to `scene_change`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChangeReply {
    pub changes: Vec<Value>,
    pub hidden: Vec<Value>,
    pub not_counted: Vec<Value>,
    pub summary: String,
    pub verdict: Verdict,
}

/// The three full answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Changed,
    NoVisibleChange,
    CantTell,
}

fn object(properties: &[(&str, Value)]) -> Value {
    let names: Vec<&str> = properties.iter().map(|(name, _)| *name).collect();
    let map: serde_json::Map<String, Value> =
        properties.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
    json!({"type": "object", "properties": map, "required": names, "additionalProperties": false})
}

fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn list(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

impl StructuredOutput for ChangeReply {
    const NAME: &'static str = "ChangeReply";

    fn json_schema() -> Value {
        let pixels = || list(json!({"type": "number", "description": "left, top, right, bottom in pixels"}));
        object(&[
            (
                "changes",
                list(object(&[
                    ("after", string("What the after picture shows inside the box")),
                    ("before", string("What the before picture shows inside the box")),
                    ("box", pixels()),
                    ("confidence", json!({"type": "number", "description": "0 to 1"})),
                    ("kind", json!({"type": "string", "enum": KINDS})),
                    ("what", string("The change, one sentence")),
                ])),
            ),
            (
                "hidden",
                list(object(&[
                    ("box", pixels()),
                    ("picture", json!({"type": "string", "enum": ["before", "after"]})),
                    ("why", string("cloud, cloud shadow, haze, smoke, snow, no data, ...")),
                ])),
            ),
            ("not_counted", list(string("A difference that is only season, light, weather or tide"))),
            ("summary", string("For the investigator, plain sentences")),
            ("verdict", json!({"type": "string", "enum": ["changed", "no_visible_change", "cant_tell"]})),
        ])
    }
}

/// One change, with what each picture shows of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    pub what: String,
    pub kind: String,
    /// What the earlier picture shows there.
    pub before: String,
    pub after: String,
    /// 0 to 1, the model's own.
    pub confidence: f64,
    /// Left, top, right, bottom as fractions of either picture.
    #[serde(rename = "box")]
    pub at: Fractions,
    /// West, south, east, north.
    pub bbox: [f64; 4],
    /// Width and height on the ground, metres.
    pub size_m: [f64; 2],
}

/// Ground one picture doesn't show.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hidden {
    /// `before` or `after`.
    pub picture: String,
    pub why: String,
    #[serde(rename = "box")]
    pub at: Fractions,
}

/// The answer after the checks.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub verdict: Verdict,
    /// Why the verdict isn't the model's own.
    pub verdict_note: Option<String>,
    pub summary: String,
    pub changes: Vec<Change>,
    pub not_counted: Vec<String>,
    pub hidden: Vec<Hidden>,
    pub hidden_share: f64,
    pub dropped: Vec<String>,
}

fn text(value: Option<&Value>, max: usize) -> String {
    pystr::prefix(pystr::strip(value.and_then(Value::as_str).unwrap_or_default()), max).to_owned()
}

fn boxed(item: &Value, shown: &Shown) -> Option<Fractions> {
    let numbers: Vec<f64> = item.get("box")?.as_array()?.iter().map(Value::as_f64).collect::<Option<_>>()?;
    shown.fractions(&numbers)
}

/// A change that cites both pictures, or why it doesn't stand.
fn change(item: &Value, shown: &Shown) -> Result<Change, &'static str> {
    let field = |key| text(item.get(key), MAX_TEXT);
    let (what, before, after) = (field("what"), field("before"), field("after"));
    if what.is_empty() {
        return Err("doesn't say what changed");
    }
    if before.is_empty() || after.is_empty() {
        return Err("doesn't say what both pictures show");
    }
    let at = boxed(item, shown).ok_or("has no box inside the pictures")?;
    if !shown.both_have_data(at) {
        return Err("lies where one picture has no data");
    }
    if shown.identical(at) {
        return Err("lies where both pictures are the same");
    }
    let kind = item.get("kind").and_then(Value::as_str).filter(|k| KINDS.contains(k)).unwrap_or("other");
    let confidence = item.get("confidence").and_then(Value::as_f64).filter(|c| c.is_finite()).unwrap_or(0.0);
    Ok(Change {
        what,
        kind: kind.to_owned(),
        before,
        after,
        confidence: confidence.clamp(0.0, 1.0),
        at,
        bbox: shown.on_map(at),
        size_m: shown.size_m(at),
    })
}

fn hidden(item: &Value, shown: &Shown) -> Option<Hidden> {
    let picture = item.get("picture")?.as_str().filter(|p| ["before", "after"].contains(p))?;
    Some(Hidden {
        picture: picture.to_owned(),
        why: text(item.get("why"), MAX_TEXT),
        at: boxed(item, shown)?,
    })
}

/// Checks the answer. `sure` is the confidence one change needs for the verdict `changed`, and
/// `max_hidden` the most of the place that may be hidden for `no_visible_change`. What fails a check
/// ends in `cant_tell`, never in `no_visible_change`: an answer that fell apart is not an all-clear.
pub fn read(reply: &ChangeReply, shown: &Shown, sure: f64, max_hidden: f64) -> Reading {
    let mut dropped = Vec::new();
    let mut changes: Vec<Change> = Vec::new();
    for item in &reply.changes {
        match change(item, shown) {
            Ok(_) if changes.len() == MAX_CHANGES => dropped.push(format!("more than {MAX_CHANGES} changes")),
            Ok(change) => changes.push(change),
            Err(why) => {
                let named = pystr::prefix(&text(item.get("what"), MAX_TEXT), 80).to_owned();
                dropped.push(format!("\"{named}\" {why}"));
            }
        }
    }
    dropped.truncate(MAX_CHANGES);
    changes.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let hidden: Vec<Hidden> = reply.hidden.iter().filter_map(|h| hidden(h, shown)).collect();
    let boxes: Vec<Fractions> = hidden.iter().map(|h| h.at).collect();
    let hidden_share = shown.hidden_share(&boxes);

    let (verdict, note) = if changes.iter().any(|c| c.confidence >= sure) {
        let note = "the answer lists changes, so it counts as changed";
        (Verdict::Changed, (reply.verdict != Verdict::Changed).then(|| note.to_owned()))
    } else if !changes.is_empty() {
        let note = "it is not sure enough of any change it lists";
        (Verdict::CantTell, (reply.verdict != Verdict::CantTell).then(|| note.to_owned()))
    } else if reply.verdict == Verdict::Changed {
        (Verdict::CantTell, Some("no change it named could be tied to both pictures".to_owned()))
    } else if reply.verdict == Verdict::NoVisibleChange && !dropped.is_empty() {
        (Verdict::CantTell, Some("it named changes that could not be tied to both pictures".to_owned()))
    } else if reply.verdict == Verdict::NoVisibleChange && hidden_share > max_hidden {
        let note = format!("{:.0}% of the place is hidden in one of the pictures", hidden_share * 100.0);
        (Verdict::CantTell, Some(note))
    } else {
        (reply.verdict, None)
    };
    Reading {
        verdict,
        verdict_note: note,
        summary: pystr::prefix(pystr::strip(&reply.summary), MAX_SUMMARY).to_owned(),
        changes,
        not_counted: reply
            .not_counted
            .iter()
            .map(|v| text(Some(v), MAX_TEXT))
            .filter(|t| !t.is_empty())
            .take(MAX_CHANGES)
            .collect(),
        hidden,
        hidden_share,
        dropped,
    }
}
