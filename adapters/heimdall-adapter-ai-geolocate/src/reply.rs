//! What the model answers (the reply schema of 13 §4).
//!
//! The JSON schemas keep to what structured outputs take: every key is required, nothing is a union,
//! and what has free keys (a tool's input, a constraint's value) travels as JSON in a string. Numbers
//! and lists have no limits there, so [`crate::check`] applies them. `serde_json` writes the
//! properties in alphabetical order and the model answers in that order, so the names are chosen to
//! read well that way: what was seen, then clues, then the places they point at, then what to do
//! next. The Rust types hold the items as
//! plain JSON: one malformed clue is dropped, not the round.

use heimdall_adapter_sdk::StructuredOutput;
use heimdall_geoint_types::vocab::SCENE_TAGS;
use heimdall_geoint_types::{CLUE_TYPES, CONSTRAINT_KINDS};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::challenge::SEVERITIES;
use crate::check::ELSEWHERE;

/// Round 1: what the scene is, the skills to load, the first guesses.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TriageReply {
    pub assessment: String,
    #[serde(default)]
    pub scene_tags: Vec<Value>,
    #[serde(default)]
    pub skills: Vec<Value>,
    #[serde(default)]
    pub guesses: Vec<Value>,
    #[serde(default)]
    pub tool_calls: Vec<Value>,
}

/// A later round.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RoundReply {
    pub assessment: String,
    #[serde(default)]
    pub clues: Vec<Value>,
    /// Places the listed web pages name (GEO-023).
    #[serde(default)]
    pub leads: Vec<Value>,
    #[serde(default)]
    pub places: Vec<Value>,
    #[serde(default)]
    pub tool_calls: Vec<Value>,
    #[serde(default)]
    pub skills: Vec<Value>,
    #[serde(default)]
    pub references: Vec<Value>,
    #[serde(default)]
    pub work_done: bool,
    #[serde(default)]
    pub work_done_reason: String,
}

/// The challenge pass: what speaks against one candidate (GEO-024).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChallengeReply {
    pub assessment: String,
    #[serde(default)]
    pub contradictions: Vec<Value>,
}

/// An object with every key required.
pub(crate) fn object(properties: &[(&str, Value)]) -> Value {
    let names: Vec<&str> = properties.iter().map(|(name, _)| *name).collect();
    let map: Map<String, Value> = properties.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
    json!({"type": "object", "properties": map, "required": names, "additionalProperties": false})
}

pub(crate) fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

pub(crate) fn number(description: &str) -> Value {
    json!({"type": "number", "description": description})
}

pub(crate) fn list(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

fn tool_calls() -> Value {
    list(object(&[
        ("tool", string("A tool on offer, exactly as written")),
        ("input", string("The tool's input: a JSON object, written as a string")),
        ("reason", string("What the result will decide")),
    ]))
}

/// A clue, as a round and a session's `add_clues` give it.
pub(crate) fn clue_item(picture: &str, pixels: &str) -> Value {
    let pair = object(&[("key", string("What was read")), ("value", string("The reading"))]);
    let constraint = object(&[
        ("kind", json!({"type": "string", "enum": CONSTRAINT_KINDS})),
        ("value", string("The value, as JSON in a string")),
    ]);
    object(&[
        ("ref", string("Your name for the clue: n1, n2, ...")),
        ("type", json!({"type": "string", "enum": CLUE_TYPES})),
        ("summary", string("One line")),
        ("reading", list(pair)),
        ("picture", string(picture)),
        ("box", list(number(pixels))),
        ("confidence", number("0 to 1")),
        (
            "elsewhere",
            json!({"type": "string", "enum": ELSEWHERE,
            "description": "How many other places that are still possible show the same"}),
        ),
        ("skill", string("The id of the loaded skill it was read with, or empty")),
        ("constraints", list(constraint)),
    ])
}

/// A candidate place, as a round and a session's `add_places` give it.
pub(crate) fn place_item() -> Value {
    object(&[
        ("label", string("The place, for a person")),
        ("lat", number("Latitude in degrees")),
        ("lon", number("Longitude in degrees")),
        ("radius_m", number("Uncertainty in metres")),
        ("confidence", number("0 to 1")),
        ("supports", list(string("A clue that singles this place out: C1 or n1"))),
        ("fits", list(string("A clue that many other places fit as well: C1 or n1"))),
        ("contradicts", list(string("A clue: C1 or n1"))),
        ("reasoning", string("Why here, and what speaks against it")),
    ])
}

impl StructuredOutput for TriageReply {
    const NAME: &'static str = "TriageReply";

    fn json_schema() -> Value {
        object(&[
            ("assessment", string("For the investigator, plain sentences")),
            ("scene_tags", list(json!({"type": "string", "enum": SCENE_TAGS}))),
            ("skills", list(string("A listed skill's id"))),
            (
                "guesses",
                list(object(&[
                    ("label", string("The place, for a person")),
                    ("lat", number("Latitude in degrees")),
                    ("lon", number("Longitude in degrees")),
                    ("radius_m", number("Uncertainty in metres")),
                    ("confidence", number("0 to 1")),
                    ("reasoning", string("Why here")),
                ])),
            ),
            ("tool_calls", tool_calls()),
        ])
    }
}

impl StructuredOutput for RoundReply {
    const NAME: &'static str = "RoundReply";

    fn json_schema() -> Value {
        let clue = clue_item(
            "The label of the picture it is in, or empty",
            "left, top, right, bottom in the picture's pixels",
        );
        object(&[
            ("assessment", string("For the investigator, plain sentences")),
            ("clues", list(clue)),
            (
                "leads",
                list(object(&[
                    ("country", string("ISO 3166-1 alpha-2 code of the place's country, or empty")),
                    ("confidence", number("0 to 1: that the picture was taken there")),
                    ("page", string("The label of a listed page: W-...")),
                    ("place", string("The place's name, as a map search would find it")),
                    ("quote", string("The words on the page that name the place, exactly as written")),
                    ("reasoning", string("Why the page is about this picture's place")),
                ])),
            ),
            ("places", list(place_item())),
            ("tool_calls", tool_calls()),
            ("skills", list(string("The id of a further skill to load"))),
            (
                "references",
                list(object(&[
                    ("skill", string("A loaded skill's id")),
                    ("name", string("One of its reference files")),
                ])),
            ),
            ("work_done", json!({"type": "boolean"})),
            ("work_done_reason", string("Why, or empty")),
        ])
    }
}

impl StructuredOutput for ChallengeReply {
    const NAME: &'static str = "ChallengeReply";

    fn json_schema() -> Value {
        let severities: Vec<&str> = SEVERITIES.iter().map(|(name, _)| *name).collect();
        object(&[
            ("assessment", string("For the investigator, plain sentences")),
            (
                "contradictions",
                list(object(&[
                    ("clues", list(string("A listed clue it rests on: C1"))),
                    ("picture", string("The label of the picture that shows it, or empty")),
                    ("text", string("What speaks against the place, one or two sentences")),
                    ("weight", json!({"type": "string", "enum": severities})),
                ])),
            ),
        ])
    }
}
