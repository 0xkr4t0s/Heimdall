//! The answer (AI-015): sentences, each with what it rests on, and what the cases don't hold.
//!
//! The model names its sources and code looks them up: one counts only when it is in a result that this
//! question's searches gave, and is still there. That a source was shown is all this can check; whether
//! the sentence says what the source says is for the operator, who has both beside each other.

use std::collections::BTreeSet;

use heimdall_adapter_sdk::picture_label;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::shape::{clip, texts};
use crate::store::Step;

const SENTENCES: usize = 40;
const SENTENCE: usize = 1_000;
const MISSING: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Answered,
    Partly,
    /// The cases hold no answer.
    NotHeld,
}

/// The answer as the model gives it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    pub status: Status,
    pub sentences: Vec<GivenSentence>,
    pub missing: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GivenSentence {
    pub text: String,
    pub cites: Vec<String>,
}

/// The answer as it is stored and shown. Plain text: nothing in it is a link or markup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub status: Status,
    pub sentences: Vec<Sentence>,
    /// What the cases don't hold, in the model's words; empty when nothing is missing.
    pub missing: String,
    /// Sentences taken out because nothing the model was shown stood behind them.
    pub dropped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sentence {
    pub text: String,
    pub cites: Vec<Cite>,
}

/// What a sentence rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cite {
    Entity {
        id: String,
        case_id: String,
        schema: String,
        caption: String,
    },
    Evidence {
        sha256: String,
        case_id: String,
        mime: String,
        name: Option<String>,
    },
    Note {
        id: String,
        case_id: String,
    },
    /// A search of this question, for a count and for what isn't there.
    Step {
        seq: i32,
    },
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": {"type": "string", "enum": ["answered", "partly", "not_held"]},
            "sentences": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "text": {"type": "string"},
                        "cites": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Ids of entities and notes, labels of files, searches as S1.",
                        },
                    },
                    "required": ["text", "cites"],
                    "additionalProperties": false,
                },
            },
            "missing": {
                "type": "string",
                "description": "What the cases don't hold; empty when nothing is missing.",
            },
        },
        "required": ["status", "sentences", "missing"],
        "additionalProperties": false,
    })
}

pub const DESCRIPTION: &str = "Gives the operator the answer and ends the search. Call it alone, once you have seen the results it rests on.";

/// What an answer amounts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// With every source and sentence that doesn't hold taken out.
    pub answer: Answer,
    /// What the model has to put right.
    pub errors: Vec<String>,
    /// Nothing is left of it that could be shown.
    pub empty: bool,
}

/// Holds `given` to what `steps` showed.
pub async fn check(
    conn: &mut PgConnection,
    scope: &[String],
    steps: &[Step],
    given: Given,
) -> Result<Checked, sqlx::Error> {
    let mut errors = Vec::new();
    let mut all = Vec::new();
    steps.iter().filter_map(|s| s.result.as_ref()).for_each(|r| texts(r, &mut all));
    let shown: BTreeSet<&str> = all.into_iter().collect();
    let found_any = steps.iter().any(|s| s.result.is_some());

    let given_count = given.sentences.len();
    let mut sentences = Vec::new();
    for (n, sentence) in given.sentences.into_iter().take(SENTENCES).enumerate() {
        let at = format!("sentence {}", n + 1);
        let text = sentence.text.trim().to_owned();
        if text.is_empty() {
            errors.push(format!("{at} is empty"));
            continue;
        }
        if text.chars().count() > SENTENCE {
            errors.push(format!("{at} is longer than {SENTENCE} characters"));
        }
        let mut cites = Vec::new();
        for cite in &sentence.cites {
            match look_up(conn, scope, steps, &shown, cite.trim()).await? {
                Some(cite) if !cites.contains(&cite) => cites.push(cite),
                Some(_) => {}
                None => errors.push(format!(
                    "{at} cites {:?}, which is no entity, note, file or search you were shown",
                    clip(cite, 80)
                )),
            }
        }
        if cites.is_empty() {
            if sentence.cites.is_empty() {
                errors.push(format!("{at} cites nothing"));
            }
            continue;
        }
        sentences.push(Sentence { text: clip(&text, SENTENCE), cites });
    }
    if given_count > SENTENCES {
        errors.push(format!("at most {SENTENCES} sentences"));
    }
    let missing = clip(given.missing.trim(), MISSING);
    if given.status != Status::Answered && missing.is_empty() {
        errors.push("missing has to say what the cases don't hold".to_owned());
    }
    if given.status != Status::NotHeld && given_count == 0 {
        errors.push("there is no sentence with the answer".to_owned());
    }
    if !found_any {
        errors.push("no search has given a result yet; search before you answer".to_owned());
    }
    let empty = !found_any || (given.status != Status::NotHeld && sentences.is_empty());
    let dropped = given_count - sentences.len();
    let answer = Answer { status: given.status, sentences, missing, dropped };
    Ok(Checked { answer, errors, empty })
}

/// The source `cite` names, when a search showed it and it is still there.
async fn look_up(
    conn: &mut PgConnection,
    scope: &[String],
    steps: &[Step],
    shown: &BTreeSet<&str>,
    cite: &str,
) -> Result<Option<Cite>, sqlx::Error> {
    if let Some(seq) = cite.strip_prefix('S').and_then(|n| n.parse::<i32>().ok())
        && steps.iter().any(|s| s.seq == seq && s.result.is_some())
    {
        return Ok(Some(Cite::Step { seq }));
    }
    let hash = |text: &&&str| text.len() == 64 && (**text == cite || picture_label(text) == cite);
    if let Some(sha256) = shown.iter().find(hash) {
        let item = sqlx::query!(
            "SELECT case_id, mime, original_name FROM evidence.item
             WHERE sha256 = $1 AND case_id = ANY($2) AND deleted_at IS NULL ORDER BY case_id LIMIT 1",
            sha256,
            scope
        )
        .fetch_optional(&mut *conn)
        .await?;
        return Ok(item.map(|i| Cite::Evidence {
            sha256: (*sha256).to_owned(),
            case_id: i.case_id,
            mime: i.mime,
            name: i.original_name,
        }));
    }
    if !shown.contains(cite) {
        return Ok(None);
    }
    // An entity that was merged since it was shown is cited as what it became part of.
    let entity = sqlx::query!(
        "SELECT r.id, r.case_id, r.schema, r.caption FROM graph.entity e
         JOIN graph.entity r ON r.id = coalesce(e.merged_into, e.id)
         WHERE e.id = $1 AND r.case_id = ANY($2)",
        cite,
        scope
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(e) = entity {
        return Ok(Some(Cite::Entity { id: e.id, case_id: e.case_id, schema: e.schema, caption: e.caption }));
    }
    let note =
        sqlx::query!("SELECT id, case_id FROM core.note WHERE id = $1 AND case_id = ANY($2)", cite, scope)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(note.map(|n| Cite::Note { id: n.id, case_id: n.case_id }))
}
