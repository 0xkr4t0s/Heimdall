//! What the cases hold beside the graph: the cases themselves, words in notes and files, when pictures and
//! videos were made, and the text of a file.

use async_trait::async_trait;
use heimdall_cases::search::{Hit, KINDS, MAX_LIMIT, search};
use heimdall_explore::routes::moment;
use heimdall_graph::routes::output::pydantic_time;
use heimdall_http::FieldError;
use heimdall_timeline::{MediaTimeline, case_incidents, case_timeline, media_timeline};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use super::{Found, ReadTool, ToolError, checked, typed, within, wrong};
use crate::reader::Outside;
use crate::shape::clip;

const HITS: i64 = 20;
const MOST_HITS: i64 = 50;
/// Pages of hits that are looked through for those of the question's cases.
const PAGES: i64 = 10;
const CASES: i64 = 200;
/// Characters of a file that are read at a time.
pub const PART: i32 = 40_000;

pub struct ListCases;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[async_trait]
impl ReadTool for ListCases {
    fn name(&self) -> &'static str {
        "list_cases"
    }

    fn description(&self) -> &'static str {
        "The cases this question may use, last changed first: id, title, description, tags and status."
    }

    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        typed::<Nothing>(input)?;
        Ok(input.clone())
    }

    async fn read(&self, conn: &mut PgConnection, scope: &[String], _: &Value) -> Result<Found, ToolError> {
        let rows = sqlx::query!(
            r#"SELECT id, title, description, tags, status, updated_at FROM core."case"
               WHERE id = ANY($1) ORDER BY updated_at DESC, id DESC LIMIT $2"#,
            scope,
            CASES
        )
        .fetch_all(conn)
        .await?;
        let cases: Vec<Value> = rows
            .into_iter()
            .map(|r| {
                json!({"id": r.id, "title": r.title, "description": clip(&r.description, 500), "tags": r.tags,
                       "status": r.status, "updated_at": pydantic_time(r.updated_at)})
            })
            .collect();
        Ok(json!({"total": scope.len(), "cases": cases}).into())
    }
}

pub struct SearchText;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchIn {
    text: String,
    #[serde(default)]
    kinds: Vec<String>,
    case_id: Option<String>,
    limit: Option<i64>,
}

/// The kinds searched: a tool's stored results aren't, because what counts of them is in the graph or in
/// a file.
fn searched(kind: &str) -> bool {
    kind != "result" && KINDS.contains(&kind)
}

#[async_trait]
impl ReadTool for SearchText {
    fn name(&self) -> &'static str {
        "search_text"
    }

    fn description(&self) -> &'static str {
        r#"Full-text search over entities, the operator's notes and the text of files, best match first. Takes "exact phrase", or, -without. Use it when you don't know where something stands, and for files: a hit in a file gives the file's name and label, and read_evidence says what is in it."#
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "kinds": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["entity", "note", "evidence"]},
                    "description": "Only these; all without it.",
                },
                "case_id": {"type": "string", "description": "Only this case."},
                "limit": {"type": "integer", "description": "At most 50; 20 without it."},
            },
            "required": ["text"],
            "additionalProperties": false,
        })
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        let asked: SearchIn = typed(input)?;
        if asked.text.trim().is_empty() || asked.text.chars().count() > 500 {
            return Err(wrong("text: from 1 to 500 characters"));
        }
        match asked.kinds.iter().find(|k| !searched(k)) {
            Some(kind) => {
                Err(wrong(format!("kinds: {kind} isn't searched; there are entity, note and evidence")))
            }
            None => Ok(input.clone()),
        }
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        let asked: SearchIn = checked(input)?;
        let cases = within(scope, asked.case_id.as_deref())?;
        let kinds: Vec<String> = if asked.kinds.is_empty() {
            KINDS.into_iter().filter(|k| searched(k)).map(str::to_owned).collect()
        } else {
            asked.kinds
        };
        let limit = usize::try_from(asked.limit.unwrap_or(HITS).clamp(1, MOST_HITS)).unwrap_or(1);
        // The search knows one case or all: of all, the hits in others are passed over.
        let one = cases.first().filter(|_| cases.len() == 1).map(String::as_str);
        let mut hits: Vec<Hit> = Vec::new();
        let (mut offset, mut more) = (0, false);
        for _ in 0..PAGES {
            let page = search(&mut *conn, &asked.text, one, Some(&kinds), MAX_LIMIT, offset).await?;
            hits.extend(page.items.into_iter().filter(|h| cases.contains(&h.case_id)));
            more = page.next_offset.is_some();
            match page.next_offset {
                Some(next) if hits.len() <= limit => offset = next,
                _ => break,
            }
        }
        more |= hits.len() > limit;
        hits.truncate(limit);
        let noted: Vec<String> = hits.iter().filter(|h| h.kind == "note").map(|h| h.id.clone()).collect();
        let bodies = sqlx::query!("SELECT id, body_md FROM core.note WHERE id = ANY($1)", &noted)
            .fetch_all(&mut *conn)
            .await?;
        let shown: Vec<Value> = hits
            .iter()
            .map(|hit| {
                let mut out = json!({"kind": hit.kind, "id": hit.id, "title": clip(&hit.title, 200),
                                     "case": {"id": hit.case_id, "title": hit.case_title}});
                let passage: String = hit.snippet.iter().map(|s| s.text.as_str()).collect();
                match hit.kind.as_str() {
                    "note" => {
                        let body = bodies.iter().find(|b| b.id == hit.id).map_or("", |b| b.body_md.as_str());
                        out["text"] = json!(clip(body, 2_000));
                    }
                    "entity" => out["found_in"] = json!(clip(&passage, 500)),
                    // A passage of a file would be its text, unread.
                    _ => out["found_in"] = json!("its text"),
                }
                out
            })
            .collect();
        Ok(json!({"hits": shown, "more": more}).into())
    }
}

pub struct Timeline;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimelineIn {
    case_id: String,
    about: Option<String>,
    from: Option<String>,
    to: Option<String>,
}

/// The start of what `text` names: of the day, when it is one.
fn start(text: &str) -> Result<OffsetDateTime, ToolError> {
    let end = moment(text)?;
    Ok(if text.len() == 10 { end - Duration::days(1) + Duration::microseconds(1) } else { end })
}

#[async_trait]
impl ReadTool for Timeline {
    fn name(&self) -> &'static str {
        "timeline"
    }

    fn description(&self) -> &'static str {
        "When the pictures and videos of a case were made, the earliest first: for each the best estimate, the one from trusted sources alone (firm), and every claim with who says it, how far it can be trusted and what it contradicts. Also the case's incidents. `about` asks for one file, `from` and `to` for those that can have been made between two dates."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "case_id": {"type": "string"},
                "about": {"type": "string", "description": "The label of a file."},
                "from": {"type": "string", "description": "Such as 2026-05-01."},
                "to": {"type": "string"},
            },
            "required": ["case_id"],
            "additionalProperties": false,
        })
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        let asked: TimelineIn = typed(input)?;
        for (name, at) in [("from", &asked.from), ("to", &asked.to)] {
            if let Some(at) = at {
                moment(at).map_err(|e| vec![FieldError::new(["input", name], e.to_string())])?;
            }
        }
        Ok(input.clone())
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        let asked: TimelineIn = checked(input)?;
        let case = within(scope, Some(&asked.case_id))?.remove(0);
        let mut out = json!({"case_id": case});
        let mut items: Vec<MediaTimeline> = match &asked.about {
            Some(sha256) => {
                let found = media_timeline(&mut *conn, &case, sha256).await?;
                vec![found.ok_or_else(|| {
                    ToolError::refused("that file isn't a picture or video of the case with a time")
                })?]
            }
            None => {
                let incidents =
                    case_incidents(&mut *conn, &case).await.map_err(|e| ToolError::Broken(e.to_string()))?;
                out["incidents"] = serde_json::to_value(incidents.map(|i| i.items)).unwrap_or(Value::Null);
                case_timeline(&mut *conn, &case).await?.unwrap_or_default()
            }
        };
        if let Some(from) = asked.from.as_deref().map(start).transpose()? {
            items.retain(|i| i.best.latest.is_none_or(|t| t >= from));
        }
        if let Some(to) = asked.to.as_deref().map(moment).transpose()? {
            items.retain(|i| i.best.earliest.is_none_or(|t| t <= to));
        }
        out["total"] = json!(items.len());
        out["media"] = serde_json::to_value(&items).map_err(|e| ToolError::Broken(e.to_string()))?;
        Ok(out.into())
    }
}

pub struct ReadEvidence;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadIn {
    evidence: String,
    looking_for: String,
    part: Option<i32>,
}

#[async_trait]
impl ReadTool for ReadEvidence {
    fn name(&self) -> &'static str {
        "read_evidence"
    }

    fn description(&self) -> &'static str {
        "What a file says: a page, a document, a transcript, text read off a picture. You get the passages that help with what you look for, word for word, not the whole text. `evidence` is the file's label. A long file has several parts; `parts` says how many."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "evidence": {"type": "string", "description": "The file's label, such as P-0a1b2c3d."},
                "looking_for": {"type": "string", "description": "What to look for in it, in a sentence."},
                "part": {"type": "integer", "description": "From 1; 1 without it."},
            },
            "required": ["evidence", "looking_for"],
            "additionalProperties": false,
        })
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        let asked: ReadIn = typed(input)?;
        if asked.looking_for.trim().is_empty() || asked.looking_for.chars().count() > 1_000 {
            return Err(wrong("looking_for: from 1 to 1000 characters"));
        }
        if asked.part.is_some_and(|p| !(1..=10_000).contains(&p)) {
            return Err(wrong("part: from 1"));
        }
        Ok(input.clone())
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        let asked: ReadIn = checked(input)?;
        let part = asked.part.unwrap_or(1);
        // The words the search index was made from: a page without its scripts, a transcript.
        let row = sqlx::query!(
            "SELECT case_id, mime, original_name, source_url, captured_at, length(text_content) AS chars,
                    substr(text_content, $3, $4) AS text
             FROM evidence.item
             WHERE sha256 = $1 AND case_id = ANY($2) AND deleted_at IS NULL ORDER BY case_id LIMIT 1",
            asked.evidence.to_lowercase(),
            scope,
            (part - 1) * PART + 1,
            PART
        )
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ToolError::refused("there is no such file; take a label from another result"))?;
        let chars = row.chars.unwrap_or(0);
        if chars == 0 {
            let why = format!("that file is {} and holds no text that Heimdall can read out", row.mime);
            return Err(ToolError::Refused(why));
        }
        let parts = (chars - 1) / PART + 1;
        if part > parts {
            return Err(ToolError::refused(format!("that file has {parts} parts")));
        }
        let sha256 = asked.evidence.to_lowercase();
        let result = json!({
            "case_id": row.case_id, "sha256": sha256, "mime": row.mime,
            "name": row.original_name.as_deref().map(|n| clip(n, 200)),
            "source_url": row.source_url.as_deref().map(|u| clip(u, 500)),
            "saved_at": pydantic_time(row.captured_at), "part": part, "parts": parts,
        });
        let outside = Outside {
            case_id: row.case_id,
            sha256,
            text: row.text.unwrap_or_default(),
            looking_for: asked.looking_for,
        };
        Ok(Found { result, of_all: false, outside: Some(outside) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai015_inputs_are_checked_before_they_run() {
        assert!(SearchText.check(&json!({"text": "blue van", "kinds": ["note"]})).is_ok());
        for bad in
            [json!({"text": " "}), json!({"text": "a", "kinds": ["result"]}), json!({"text": "a", "x": 1})]
        {
            assert!(SearchText.check(&bad).is_err(), "{bad}");
        }
        assert!(Timeline.check(&json!({"case_id": "c", "from": "May"})).is_err());
        assert!(
            ReadEvidence.check(&json!({"evidence": "P-00000000", "looking_for": "x", "part": 0})).is_err()
        );
        assert_eq!(start("2026-05-02").unwrap(), moment("2026-05-01").unwrap() + Duration::microseconds(1));
    }
}
