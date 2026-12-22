//! The drafted narrative (AI-003, AI-002): what the model returns, what is kept of it, and what
//! becomes of it in an export.
//!
//! The model gives sentences, each with the references it rests on. [`build`] drops a sentence that
//! cites nothing the case file holds and writes the rest as plain text the operator can edit, with
//! `[1]`, `[2]`… for the sources. [`check`] and [`tell`] read that text back when an export takes it:
//! the draft must have been made from no more than the export holds, and everything the text still
//! cites must be in it.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use heimdall_adapter_sdk::StructuredOutput;
use heimdall_adapter_sdk::case_kit::{CaseCitation, cite, short};
use heimdall_adapter_sdk::pystr::{self, collapse_space, strip};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::casefile::CaseFile;
use crate::gather::{Contents, GatherError};
use crate::input::{ExportInput, NarrativeText};

/// The kind of the run's result: the name of [`ReportNarrative`].
pub const KIND: &str = "ReportNarrative";
/// The adapter name of the run that drafts one.
pub const DRAFTER: &str = "report_narrative";

const MAX_SENTENCE: usize = 2_000;
const MAX_TITLE: usize = 200;
const MAX_DROPPED: usize = 50;
/// Three digits, so that `[2026]` in the operator's text stays text.
const MAX_SOURCES: usize = 999;

// ---------- the model's output ----------

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DraftSentence {
    pub text: String,
    pub facts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DraftParagraph {
    pub sentences: Vec<DraftSentence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DraftSection {
    pub title: String,
    pub paragraphs: Vec<DraftParagraph>,
}

/// What the prompt `report_narrative` asks the model for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NarrativeDraft {
    pub sections: Vec<DraftSection>,
}

impl StructuredOutput for NarrativeDraft {
    const NAME: &'static str = "NarrativeDraft";

    fn json_schema() -> Value {
        let object = |title: &str, properties: Value| {
            let required: Vec<&String> = properties.as_object().into_iter().flat_map(|o| o.keys()).collect();
            json!({"title": title, "type": "object", "required": required, "properties": properties})
        };
        let list = |of: &str| json!({"type": "array", "items": {"$ref": format!("#/$defs/{of}")}});
        let mut schema = object("NarrativeDraft", json!({"sections": list("DraftSection")}));
        schema["$defs"] = json!({
            "DraftSentence": object(
                "DraftSentence",
                json!({"text": {"type": "string"}, "facts": {"type": "array", "items": {"type": "string"}}}),
            ),
            "DraftParagraph": object("DraftParagraph", json!({"sentences": list("DraftSentence")})),
            "DraftSection": object(
                "DraftSection",
                json!({"title": {"type": "string"}, "paragraphs": list("DraftParagraph")}),
            ),
        });
        schema
    }
}

// ---------- the result ----------

/// The run's one result. It states nothing in the graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportNarrative {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub focus: String,
    /// `## ` opens a heading, an empty line a paragraph, `[1]` cites the first of `sources`.
    pub text: String,
    pub sources: Vec<CaseCitation>,
    pub sentences: usize,
    /// Sentences left out because they cited nothing the report holds.
    pub uncited: usize,
    /// What was left out, and why, each cut short.
    pub dropped: Vec<String>,
    /// How much the model read.
    pub entities: usize,
    pub notes: usize,
    pub locations: usize,
    pub files: usize,
    /// The report holds more than the model read.
    pub truncated: bool,
}

/// `[F12]` or `(F12, N3)` in a sentence: references belong in `facts`.
#[allow(clippy::expect_used)] // a constant pattern
static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s*(?:\[[EFGNPS]\d+(?:[,;\s]+[EFGNPS]\d+)*\]|\([EFGNPS]\d+(?:[,;\s]+[EFGNPS]\d+)*\))")
        .expect("a constant pattern")
});
#[allow(clippy::expect_used)] // a constant pattern
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([0-9]{1,3})\]").expect("a constant pattern"));

/// A sentence as the text can hold it: one line, no references, and nothing that reads as a source or
/// a heading of ours.
fn plain(text: &str, limit: usize) -> String {
    let one = INLINE.replace_all(text, "");
    let one = MARKER.replace_all(&one, "($1)");
    let one = collapse_space(&one);
    pystr::prefix(strip(&one).trim_start_matches(['#', ' ']), limit).to_owned()
}

/// `It burned [1][2].`: the sources go before the full stop, which is added when there is none.
fn with_sources(sentence: &str, numbers: &[usize]) -> String {
    let marks: String = numbers.iter().map(|n| format!("[{n}]")).collect();
    match sentence.char_indices().next_back() {
        Some((at, end @ ('.' | '!' | '?'))) => format!("{} {marks}{end}", &sentence[..at]),
        Some((_, '。' | '！' | '？' | '…' | '"' | '”' | '’' | ')')) => format!("{sentence} {marks}"),
        _ => format!("{sentence} {marks}."),
    }
}

/// Keeps each sentence that cites something the case file holds (AI-002).
pub fn build(
    draft: &NarrativeDraft,
    file: &CaseFile,
    provenance: &BTreeMap<String, String>,
    focus: &str,
) -> ReportNarrative {
    let mut sources: Vec<CaseCitation> = Vec::new();
    let mut dropped = Vec::new();
    let (mut sentences, mut uncited) = (0, 0);
    let mut keep = |sentence: &DraftSentence| -> Option<String> {
        let text = plain(&sentence.text, MAX_SENTENCE);
        if text.is_empty() {
            return None;
        }
        let (found, unknown) = cite(&file.briefing, &sentence.facts);
        if !unknown.is_empty() {
            dropped.push(format!("{}: unknown references {} left out", short(&text, 60), unknown.join(", ")));
        }
        let mut numbers = Vec::new();
        for citation in found {
            let at = sources.iter().position(|s| s.reference == citation.reference).or_else(|| {
                (sources.len() < MAX_SOURCES).then(|| {
                    sources.push(citation);
                    sources.len() - 1
                })
            });
            numbers.extend(at.map(|at| at + 1));
        }
        if numbers.is_empty() {
            uncited += 1;
            dropped.push(format!("{}: nothing in the report backs it", short(&text, 60)));
            return None;
        }
        sentences += 1;
        Some(with_sources(&text, &numbers))
    };
    let mut blocks = Vec::new();
    for section in &draft.sections {
        let paragraphs: Vec<String> = section
            .paragraphs
            .iter()
            .map(|p| p.sentences.iter().filter_map(&mut keep).collect::<Vec<_>>().join(" "))
            .filter(|paragraph| !paragraph.is_empty())
            .collect();
        if paragraphs.is_empty() {
            continue;
        }
        let title = plain(&section.title, MAX_TITLE);
        if !title.is_empty() {
            blocks.push(format!("## {title}"));
        }
        blocks.extend(paragraphs);
    }
    dropped.truncate(MAX_DROPPED);
    let named = |key: &str| provenance.get(key).cloned();
    ReportNarrative {
        provider: named("provider"),
        model: named("model"),
        prompt: named("prompt"),
        focus: focus.trim().to_owned(),
        text: blocks.join("\n\n"),
        sources,
        sentences,
        uncited,
        dropped,
        entities: file.briefing.entities,
        notes: file.briefing.notes,
        locations: file.locations,
        files: file.files,
        truncated: file.briefing.truncated,
    }
}

// ---------- the operator's text ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    /// A source, counted from 1.
    Cite(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading(Vec<Piece>),
    Paragraph(Vec<Piece>),
}

impl Block {
    fn pieces_mut(&mut self) -> &mut Vec<Piece> {
        match self {
            Self::Heading(pieces) | Self::Paragraph(pieces) => pieces,
        }
    }
}

fn pieces(text: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut from = 0;
    for found in MARKER.captures_iter(text) {
        let (Some(whole), Ok(number)) = (found.get(0), found[1].parse()) else { continue };
        if whole.start() > from {
            out.push(Piece::Text(text[from..whole.start()].to_owned()));
        }
        out.push(Piece::Cite(number));
        from = whole.end();
    }
    if from < text.len() {
        out.push(Piece::Text(text[from..].to_owned()));
    }
    out
}

/// Headings and paragraphs. A line break inside a paragraph stays one.
pub fn read(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut open: Vec<&str> = Vec::new();
    let close = |open: &mut Vec<&str>, blocks: &mut Vec<Block>| {
        if !open.is_empty() {
            blocks.push(Block::Paragraph(pieces(&open.join("\n"))));
            open.clear();
        }
    };
    for line in text.lines().map(str::trim) {
        let heading = line.trim_start_matches('#');
        if heading.len() < line.len() && heading.starts_with(' ') {
            close(&mut open, &mut blocks);
            blocks.push(Block::Heading(pieces(heading.trim())));
        } else if line.is_empty() {
            close(&mut open, &mut blocks);
        } else {
            open.push(line);
        }
    }
    close(&mut open, &mut blocks);
    blocks
}

/// What a source of the narrative is in the export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cited {
    /// A value of an entity, by its place in [`Contents::entities`].
    Value {
        entity: usize,
        property: usize,
        value: usize,
    },
    /// A note, by its place in [`Contents::notes`].
    Note(usize),
    /// Something about a confirmed location, and the file that says it.
    Location {
        entity_id: String,
        text: String,
        sha256: Option<String>,
    },
    File {
        sha256: String,
    },
}

/// A narrative as an export carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub run_id: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    /// The operator changed the draft.
    pub edited: bool,
    pub blocks: Vec<Block>,
    /// Those the text still cites, numbered in the order it does.
    pub sources: Vec<Cited>,
}

fn refused(message: impl Into<String>) -> GatherError {
    GatherError::Refused { field: "narrative", message: message.into() }
}

/// The draft behind the input's narrative, when it has one: it must be of this case, drafted from no
/// more than the export will hold, and have every source the text names. The route asks before it
/// starts a job, and `gather` asks again.
pub async fn check(
    conn: &mut PgConnection,
    case_id: &str,
    input: &ExportInput,
) -> Result<Option<ReportNarrative>, GatherError> {
    let Some(used) = &input.narrative else { return Ok(None) };
    let row = sqlx::query!(
        "SELECT x.payload, j.input FROM jobs.run_result x \
         JOIN jobs.adapter_run r ON r.id = x.run_id JOIN jobs.job j ON j.id = r.job_id \
         WHERE x.run_id = $1 AND x.kind = $2 AND r.adapter = $3 AND j.case_id = $4 \
         ORDER BY x.id DESC LIMIT 1",
        used.run_id,
        KIND,
        DRAFTER,
        case_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| refused("The narrative's draft is not one of this case"))?;
    let unreadable = |e: &dyn std::fmt::Display| {
        tracing::error!(module = "report", run_id = used.run_id, error = %e, "report.draft_unreadable");
        refused("The narrative's draft can't be read; draft it again")
    };
    let draft: ReportNarrative = serde_json::from_value(row.payload).map_err(|e| unreadable(&e))?;
    let from = <ExportInput as heimdall_adapter_sdk::AdapterInput>::validate(&row.input)
        .map_err(|_| unreadable(&"its choice"))?;
    if !input.covers(&from) {
        return Err(refused(
            "The narrative was drafted from more than this report holds, so it could name what you left \
             out. Draft it again from this choice",
        ));
    }
    let known = draft.sources.len();
    for mut block in read(&used.text) {
        for piece in block.pieces_mut() {
            if let Piece::Cite(n) = piece
                && !(1..=known).contains(n)
            {
                return Err(refused(format!("The narrative cites [{n}], and its draft has no such source")));
            }
        }
    }
    Ok(Some(draft))
}

/// Finds what a source stands for in the export. None when it is no longer there: a value that was
/// retracted since, a note or a file that was deleted.
fn find(contents: &Contents, source: &CaseCitation) -> Option<Cited> {
    if let Some(id) = source.statement_id {
        return contents.entities.iter().enumerate().find_map(|(entity, e)| {
            e.properties.iter().enumerate().find_map(|(property, p)| {
                let value = p.values.iter().position(|v| v.sources.iter().any(|s| s.statement_id == id))?;
                Some(Cited::Value { entity, property, value })
            })
        });
    }
    if let Some(id) = &source.note_id {
        return contents.notes.iter().position(|note| note.id == *id).map(Cited::Note);
    }
    let sha256 = source.evidence_sha256.clone();
    if sha256.as_deref().is_some_and(|sha256| contents.item(sha256).is_none()) {
        return None;
    }
    match &source.entity_id {
        Some(id) => contents.locations.iter().find(|l| l.entity_id == *id).map(|_| Cited::Location {
            entity_id: id.clone(),
            text: source.text.clone(),
            sha256,
        }),
        None => sha256.map(|sha256| Cited::File { sha256 }),
    }
}

/// The operator's text with its sources looked up in what the export holds.
pub fn tell(draft: &ReportNarrative, used: &NarrativeText, contents: &Contents) -> Result<Told, GatherError> {
    let mut blocks = read(&used.text);
    let mut numbers: HashMap<usize, usize> = HashMap::new();
    let mut sources = Vec::new();
    for piece in blocks.iter_mut().flat_map(Block::pieces_mut) {
        let Piece::Cite(n) = piece else { continue };
        let number = match numbers.get(n) {
            Some(number) => *number,
            None => {
                let source = n.checked_sub(1).and_then(|at| draft.sources.get(at));
                let cited = source.and_then(|source| find(contents, source)).ok_or_else(|| {
                    refused(format!(
                        "The narrative cites [{n}] ({}), which this report no longer holds. Take the \
                         sentence out or draft it again",
                        source.map_or("unknown", |s| pystr::prefix(&s.text, 120)),
                    ))
                })?;
                sources.push(cited);
                numbers.insert(*n, sources.len());
                sources.len()
            }
        };
        *n = number;
    }
    Ok(Told {
        run_id: used.run_id.clone(),
        provider: draft.provider.clone(),
        model: draft.model.clone(),
        prompt: draft.prompt.clone(),
        edited: used.text.trim() != draft.text.trim(),
        blocks,
        sources,
    })
}

#[cfg(test)]
mod tests {
    use heimdall_adapter_sdk::case_kit::Briefing;
    use pretty_assertions::assert_eq;

    use super::*;

    fn file() -> CaseFile {
        let fact = |reference: &str| CaseCitation {
            reference: reference.to_owned(),
            text: format!("about {reference}"),
            entity_id: None,
            caption: None,
            statement_id: None,
            note_id: None,
            evidence_sha256: None,
            source: None,
            quote: None,
        };
        let facts = ["F1", "F2", "N1", "G1", "S1"].map(fact).to_vec();
        CaseFile { briefing: Briefing { facts, ..Briefing::default() }, locations: 1, files: 1 }
    }

    fn draft(sections: Value) -> NarrativeDraft {
        serde_json::from_value(json!({"sections": sections})).unwrap()
    }

    #[test]
    fn ai002_a_sentence_without_a_source_is_left_out() {
        let made = build(
            &draft(json!([
                {"title": "## What [1] happened", "paragraphs": [
                    {"sentences": [
                        {"text": "The quay burned [F2].", "facts": ["f2", "[G1]"]},
                        {"text": "Everyone knows why.", "facts": []},
                        {"text": "It was arson.", "facts": ["F99"]},
                        {"text": "A witness\nsaw it (N1, F2)", "facts": ["N1", "F2", "F77"]},
                    ]},
                    {"sentences": [{"text": "Nobody saw it.", "facts": ["X1"]}]},
                    {"sentences": [{"text": "Was it filmed?", "facts": ["S1"]}, {"text": " ", "facts": ["F1"]}]},
                ]},
                {"title": "Empty", "paragraphs": [{"sentences": [{"text": "Made up.", "facts": []}]}]},
                {"title": "", "paragraphs": [{"sentences": [{"text": "He said \"no\"", "facts": ["F1"]}]}]},
            ])),
            &file(),
            &BTreeMap::from([("model".to_owned(), "m".to_owned())]),
            " who ",
        );
        assert_eq!(
            made.text,
            "## What (1) happened\n\nThe quay burned [1][2]. A witness saw it [3][1].\n\n\
             Was it filmed [4]?\n\nHe said \"no\" [5]"
        );
        let cited: Vec<&str> = made.sources.iter().map(|s| s.reference.as_str()).collect();
        assert_eq!(cited, ["F2", "G1", "N1", "S1", "F1"]);
        assert_eq!((made.sentences, made.uncited, made.focus.as_str()), (4, 4, "who"));
        assert!(made.dropped.iter().any(|d| d.contains("F77")), "{:?}", made.dropped);
        assert!(made.dropped.iter().any(|d| d.contains("Everyone knows why")));
    }

    #[test]
    fn the_operators_text_reads_as_headings_paragraphs_and_sources() {
        let text = |t: &str| Piece::Text(t.to_owned());
        assert_eq!(
            read("# One\nFirst [1][12].\nSame paragraph\n\n\n#hashtag in [2026] [1, 2]\n### Two [3]\n"),
            [
                Block::Heading(vec![text("One")]),
                Block::Paragraph(vec![
                    text("First "),
                    Piece::Cite(1),
                    Piece::Cite(12),
                    text(".\nSame paragraph"),
                ]),
                Block::Paragraph(vec![text("#hashtag in [2026] [1, 2]")]),
                Block::Heading(vec![text("Two "), Piece::Cite(3)]),
            ]
        );
        assert_eq!(read(" \n\n"), []);
    }

    #[test]
    fn the_schema_asks_for_every_field() {
        let schema = NarrativeDraft::json_schema();
        assert_eq!(schema["$defs"]["DraftSentence"]["required"], json!(["facts", "text"]));
        assert_eq!(schema["$defs"]["DraftSection"]["required"], json!(["paragraphs", "title"]));
        assert_eq!(schema["required"], json!(["sections"]));
    }
}
