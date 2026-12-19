//! The model's output (`SummaryDraft`, structured output, ADR-0010), the result (`CaseSummary`) and
//! [`build`], which keeps each point that cites a fact the case file holds (AI-002). Pure: no I/O.

use std::collections::BTreeMap;

use heimdall_adapter_sdk::StructuredOutput;
use heimdall_adapter_sdk::case_kit::{Briefing, CaseCitation, cite, short};
use heimdall_adapter_sdk::pystr::{self, strip};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

/// Characters of a point's text that are kept.
pub const MAX_TEXT: usize = 2000;
/// Entries of `dropped` that are kept.
pub const MAX_DROPPED: usize = 50;
/// Characters of a section title that are kept.
pub const MAX_TITLE: usize = 200;
/// Characters of a point quoted in `dropped`.
pub const SHORT: usize = 60;

// ---------- the model's output ----------

/// `DraftPoint`: a point and the references (`F12`, `N3`) it cites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftPoint {
    pub text: String,
    pub facts: Vec<String>,
}

/// `DraftSection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DraftSection {
    pub title: String,
    pub points: Vec<DraftPoint>,
}

/// `SummaryDraft`: what the prompt `case_summary` asks the model for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SummaryDraft {
    pub sections: Vec<DraftSection>,
    pub open_questions: Vec<DraftPoint>,
}

// pydantic reads the output in JSON mode: a model only from an object (extra keys ignored), a list
// only from an array, a string only from a string. serde's derive would also take a struct from an
// array, so the models are read by hand.

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    object.get(name)
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn list<T>(value: &Value, read: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    value.as_array()?.iter().map(read).collect()
}

impl DraftPoint {
    fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self { text: text(field(object, "text")?)?, facts: list(field(object, "facts")?, text)? })
    }
}

impl DraftSection {
    fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            title: text(field(object, "title")?)?,
            points: list(field(object, "points")?, DraftPoint::read)?,
        })
    }
}

impl SummaryDraft {
    /// pydantic's `SummaryDraft.model_validate` on JSON: None where it raises.
    pub fn read(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        Some(Self {
            sections: list(field(object, "sections")?, DraftSection::read)?,
            open_questions: list(field(object, "open_questions")?, DraftPoint::read)?,
        })
    }
}

impl<'de> Deserialize<'de> for SummaryDraft {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::read(&value).ok_or_else(|| D::Error::custom("not a SummaryDraft"))
    }
}

impl StructuredOutput for SummaryDraft {
    const NAME: &'static str = "SummaryDraft";

    /// `SummaryDraft.model_json_schema()`.
    fn json_schema() -> Value {
        json!({
            "$defs": {
                "DraftPoint": {
                    "properties": {
                        "text": {"title": "Text", "type": "string"},
                        "facts": {"items": {"type": "string"}, "title": "Facts", "type": "array"}
                    },
                    "required": ["text", "facts"],
                    "title": "DraftPoint",
                    "type": "object"
                },
                "DraftSection": {
                    "properties": {
                        "title": {"title": "Title", "type": "string"},
                        "points": {"items": {"$ref": "#/$defs/DraftPoint"}, "title": "Points", "type": "array"}
                    },
                    "required": ["title", "points"],
                    "title": "DraftSection",
                    "type": "object"
                }
            },
            "properties": {
                "sections": {"items": {"$ref": "#/$defs/DraftSection"}, "title": "Sections", "type": "array"},
                "open_questions": {
                    "items": {"$ref": "#/$defs/DraftPoint"},
                    "title": "Open Questions",
                    "type": "array"
                }
            },
            "required": ["sections", "open_questions"],
            "title": "SummaryDraft",
            "type": "object"
        })
    }
}

// ---------- the result ----------

/// `SummaryPoint`: a point kept, with what its references stand for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryPoint {
    pub text: String,
    pub citations: Vec<CaseCitation>,
}

/// `SummarySection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummarySection {
    pub title: String,
    pub points: Vec<SummaryPoint>,
}

/// `CaseSummary`: the run's one result. It states nothing in the graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseSummary {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub focus: String,
    /// Entities the model read.
    pub entities: usize,
    pub entities_total: i64,
    /// Notes the model read.
    pub notes: usize,
    pub notes_total: i64,
    /// The case holds more than the model read.
    pub truncated: bool,
    pub sections: Vec<SummarySection>,
    pub open_questions: Vec<SummaryPoint>,
    /// Points and citations left out, and why.
    pub dropped: Vec<String>,
}

impl CaseSummary {
    /// Points kept across the sections (open questions not counted).
    pub fn points(&self) -> usize {
        self.sections.iter().map(|s| s.points.len()).sum()
    }
}

/// `build`: keep each point that cites at least one fact the case file holds (AI-002). An open
/// question may cite nothing (a gap no fact covers), but not only made-up references.
pub fn build(
    draft: &SummaryDraft,
    b: &Briefing,
    provenance: &BTreeMap<String, String>,
    entities_total: i64,
    notes_total: i64,
    focus: &str,
) -> CaseSummary {
    let mut dropped: Vec<String> = Vec::new();

    let mut keep = |point: &DraftPoint, need_citation: bool| -> Option<SummaryPoint> {
        let text = pystr::prefix(strip(&point.text), MAX_TEXT).to_owned();
        if text.is_empty() {
            return None;
        }
        let (citations, unknown) = cite(b, &point.facts);
        if !unknown.is_empty() {
            dropped.push(format!(
                "{}: unknown references {} left out",
                short(&text, SHORT),
                unknown.join(", ")
            ));
        }
        if citations.is_empty() && (need_citation || !unknown.is_empty()) {
            // Only made-up references: a sign the point is made up too, question or not.
            dropped.push(format!("{}: no fact of the case backs it", short(&text, SHORT)));
            return None;
        }
        Some(SummaryPoint { text, citations })
    };

    let mut sections = Vec::new();
    for sec in &draft.sections {
        let points: Vec<SummaryPoint> = sec.points.iter().filter_map(|p| keep(p, true)).collect();
        if !points.is_empty() {
            let title = pystr::prefix(strip(&sec.title), MAX_TITLE);
            let title = if title.is_empty() { "Findings" } else { title };
            sections.push(SummarySection { title: title.to_owned(), points });
        }
    }
    let open_questions: Vec<SummaryPoint> =
        draft.open_questions.iter().filter_map(|q| keep(q, false)).collect();
    dropped.truncate(MAX_DROPPED);
    CaseSummary {
        provider: provenance.get("provider").cloned(),
        model: provenance.get("model").cloned(),
        prompt: provenance.get("prompt").cloned(),
        focus: strip(focus).to_owned(),
        entities: b.entities,
        entities_total,
        notes: b.notes,
        notes_total,
        truncated: b.truncated,
        sections,
        open_questions,
        dropped,
    }
}
