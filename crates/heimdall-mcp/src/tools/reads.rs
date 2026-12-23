//! What a case holds, read for a model.
//!
//! Every tool goes through [`open_to_models`]: a case whose policy keeps it from hosted models
//! (docs/06 §7, ADR-0010) is answered exactly as one that isn't there, whichever id was used to
//! reach it.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_adapter_sdk::AdapterKind;
use heimdall_adapter_sdk::context::ReadCase;
use heimdall_cases::routes::hit_out;
use heimdall_cases::service::{Case, CaseError};
use heimdall_evidence::service::EvidenceItem;
use heimdall_graph::GraphError;
use heimdall_graph::models::Entity;
use heimdall_graph::queries::{self, GraphFilter};
use heimdall_graph::routes::output::pydantic_time;
use heimdall_imaging::vision::{ImageLimits, prepare_image};
use heimdall_jobs::findings::{self, FindingsError};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{Done, Failed, MAX_ANSWER, Outcome, clip};
use crate::McpState;
use crate::access::Client;

/// The one policy that lets a case's content leave for a model this server doesn't run.
pub(crate) const HOSTED: &str = "hosted";
/// Characters of evidence text per call.
const TEXT_PART: i32 = 20_000;
/// The longest note or description that is given in full.
const MAX_NOTE: usize = 10_000;
/// Statements given for one entity.
const MAX_STATEMENTS: usize = 200;
/// The largest image file that is opened.
const MAX_IMAGE_BYTES: i64 = 64 * 1024 * 1024;

pub(crate) const NO_CASE: &str = "there is no such case, or its AI policy keeps it from hosted models";

impl From<GraphError> for Failed {
    fn from(error: GraphError) -> Self {
        match error.refusal() {
            Some((_, why)) => Self::refused(why),
            None => Self::Broken(error.to_string()),
        }
    }
}

impl From<heimdall_evidence::service::EvidenceError> for Failed {
    fn from(error: heimdall_evidence::service::EvidenceError) -> Self {
        Self::Broken(error.to_string())
    }
}

/// The case, when hosted models may see it.
pub(crate) async fn open_to_models(conn: &mut PgConnection, case_id: &str) -> Outcome<Case> {
    match heimdall_cases::service::get_case(conn, case_id).await {
        Ok(case) if case.llm_policy == HOSTED => Ok(case),
        Ok(_) => Err(Failed::refused(NO_CASE)),
        Err(CaseError::Refused { .. }) => Err(Failed::refused(NO_CASE)),
        Err(error) => Err(Failed::Broken(error.to_string())),
    }
}

/// A page's first item and how many it takes.
fn page(offset: Option<u32>, limit: Option<u32>, default: u32, max: u32) -> (usize, usize) {
    (offset.unwrap_or(0).min(1_000_000) as usize, limit.unwrap_or(default).clamp(1, max) as usize)
}

/// As many of `items` as fit an answer, at least one, and whether some were left out.
pub(crate) fn fitting(items: Vec<Value>) -> (Vec<Value>, bool) {
    let mut room = MAX_ANSWER;
    let mut kept: Vec<Value> = Vec::with_capacity(items.len());
    for item in items {
        let size = item.to_string().chars().count();
        if size > room && !kept.is_empty() {
            return (kept, true);
        }
        room = room.saturating_sub(size);
        kept.push(item);
    }
    (kept, false)
}

/// `items` from `offset`, one more than the page asked for when there is more.
fn paged(name: &str, offset: usize, limit: usize, mut items: Vec<Value>) -> Value {
    let more = items.len() > limit;
    items.truncate(limit);
    let (items, cut) = fitting(items);
    let next = (more || cut).then(|| offset + items.len());
    json!({name: items, "next_offset": next})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListCases {
    status: Option<String>,
    offset: Option<u32>,
    limit: Option<u32>,
}

pub async fn list_cases(conn: &mut PgConnection, asked: ListCases) -> Outcome<Done> {
    let (offset, limit) = page(asked.offset, asked.limit, 50, 100);
    let cases = heimdall_cases::service::list_cases(conn, asked.status.as_deref())
        .await
        .map_err(|e| Failed::Broken(e.to_string()))?;
    let items = cases
        .iter()
        .filter(|case| case.llm_policy == HOSTED)
        .skip(offset)
        .take(limit + 1)
        .map(|case| {
            json!({
                "id": case.id,
                "title": case.title,
                "description": clip(&case.description, 500),
                "tags": case.tags,
                "status": case.status,
                "updated_at": pydantic_time(case.updated_at),
            })
        })
        .collect();
    Ok(Done::json(&paged("cases", offset, limit, items)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadCaseArgs {
    case_id: String,
    max_entities: Option<u32>,
}

pub async fn read_case(
    state: &McpState,
    conn: &mut PgConnection,
    client: &Client,
    asked: ReadCaseArgs,
) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let mut entities = i64::from(asked.max_entities.unwrap_or(40).clamp(1, 150));
    loop {
        let options = ReadCase {
            max_entities: entities,
            max_statements: 15,
            max_notes: 10,
            note_chars: 2_000,
            pivots: client.runs,
        };
        let found = findings::read_case(&mut *conn, &state.registry, &case.id, options).await;
        let mut found = found.map_err(|error| match error {
            FindingsError::Adapter(error) => Failed::refused(error.to_string()),
            error => Failed::Broken(error.to_string()),
        })?;
        // A model isn't sent to other models from here.
        found.pivots.retain(|p| {
            state.registry.get(&p.adapter).is_some_and(|r| r.adapter.meta().kind != AdapterKind::Ai)
        });
        found.brief = clip(&found.brief, MAX_NOTE);
        let mut out = findings::to_json(&found);
        if let Some(out) = out.as_object_mut() {
            let runs = out.remove("pivots").unwrap_or_default();
            if client.runs {
                out.insert("suggested_runs".to_owned(), runs);
            }
            out.insert("status".to_owned(), json!(case.status));
            out.insert("tags".to_owned(), json!(case.tags));
        }
        let text = out.to_string();
        if entities == 1 || text.chars().count() <= MAX_ANSWER {
            return Ok(Done::text(text).of_case(&case.id));
        }
        entities /= 2;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchCase {
    case_id: String,
    query: String,
    kinds: Option<Vec<String>>,
    offset: Option<u32>,
    limit: Option<u32>,
}

pub async fn search_case(conn: &mut PgConnection, asked: SearchCase) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    if asked.query.trim().is_empty() || asked.query.chars().count() > 500 {
        return Err(Failed::refused("a query has 1 to 500 characters"));
    }
    let known = heimdall_cases::search::KINDS;
    if let Some(odd) = asked.kinds.iter().flatten().find(|k| !known.contains(&k.as_str())) {
        return Err(Failed::refused(format!("there is no kind {odd}; the kinds are {}", known.join(", "))));
    }
    let (offset, limit) = page(asked.offset, asked.limit, 20, 100);
    let found = heimdall_cases::search::search(
        conn,
        &asked.query,
        Some(&case.id),
        asked.kinds.as_deref(),
        limit as i64,
        offset as i64,
    )
    .await?;
    let hits: Vec<Value> =
        found.items.iter().filter_map(|hit| serde_json::from_str(&hit_out(hit)).ok()).collect();
    Ok(Done::json(&json!({"hits": hits, "next_offset": found.next_offset})).of_case(&case.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListNotes {
    case_id: String,
    entity_id: Option<String>,
    offset: Option<u32>,
    limit: Option<u32>,
}

pub async fn list_notes(conn: &mut PgConnection, asked: ListNotes) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let (offset, limit) = page(asked.offset, asked.limit, 20, 100);
    let notes = heimdall_cases::service::list_notes(conn, &case.id, asked.entity_id.as_deref())
        .await
        .map_err(|e| Failed::Broken(e.to_string()))?;
    let items = notes
        .iter()
        .skip(offset)
        .take(limit + 1)
        .map(|note| {
            json!({
                "id": note.id,
                "entity_id": note.entity_id,
                "body_md": clip(&note.body_md, MAX_NOTE),
                "created_at": pydantic_time(note.created_at),
                "updated_at": pydantic_time(note.updated_at),
            })
        })
        .collect();
    Ok(Done::json(&paged("notes", offset, limit, items)).of_case(&case.id))
}

fn entity_out(entity: &Entity) -> Value {
    json!({
        "id": entity.id,
        "schema": entity.schema,
        "caption": entity.caption,
        "updated_at": pydantic_time(entity.updated_at),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListEntities {
    case_id: String,
    schemata: Option<Vec<String>>,
    q: Option<String>,
    offset: Option<u32>,
    limit: Option<u32>,
}

pub async fn list_entities(conn: &mut PgConnection, asked: ListEntities) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let (offset, limit) = page(asked.offset, asked.limit, 50, 200);
    let found = queries::list_entities(
        conn,
        &case.id,
        asked.schemata.as_deref(),
        asked.q.as_deref(),
        offset + limit + 1,
    )
    .await?;
    let items = found.iter().skip(offset).map(entity_out).collect();
    Ok(Done::json(&paged("entities", offset, limit, items)).of_case(&case.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetEntity {
    entity_id: String,
}

pub async fn get_entity(conn: &mut PgConnection, asked: GetEntity) -> Outcome<Done> {
    const NO_ENTITY: &str = "there is no such entity, or its case's AI policy keeps it from hosted models";
    let entity = queries::get_entity(&mut *conn, &asked.entity_id).await.map_err(|e| match e.refusal() {
        Some(_) => Failed::refused(NO_ENTITY),
        None => e.into(),
    })?;
    open_to_models(conn, &entity.case_id).await.map_err(|e| match e {
        Failed::Refused(_) => Failed::refused(NO_ENTITY),
        broken => broken,
    })?;
    let statements = queries::statements_of(&mut *conn, &entity.id, false).await?;
    let live: Vec<Value> = statements
        .iter()
        .filter(|st| st.ai_status.as_deref() != Some("rejected"))
        .map(|st| {
            json!({
                "id": st.id,
                "prop": st.prop,
                "prop_type": st.prop_type,
                "value": clip(&st.value, 2_000),
                "origin": st.origin,
                "adapter": st.adapter,
                "evidence_sha256": st.evidence_sha256,
                "ai_status": st.ai_status,
                "first_seen": pydantic_time(st.first_seen),
                "last_seen": pydantic_time(st.last_seen),
            })
        })
        .collect();
    let total = live.len();
    let (statements, _) = fitting(live.into_iter().take(MAX_STATEMENTS).collect());
    let mut out = entity_out(&entity);
    out["case_id"] = json!(entity.case_id);
    out["merged_into"] = json!(entity.merged_into);
    out["statements"] = Value::Array(statements);
    out["statements_total"] = json!(total);
    Ok(Done::json(&out).of_case(&entity.case_id).on("entity", &entity.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetGraph {
    case_id: String,
    entity_id: Option<String>,
    depth: Option<u32>,
    limit: Option<u32>,
}

pub async fn get_graph(conn: &mut PgConnection, asked: GetGraph) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let depth = i64::from(asked.depth.unwrap_or(1)).clamp(1, queries::MAX_DEPTH);
    let limit = i64::from(asked.limit.unwrap_or(100).clamp(1, 300));
    let all = GraphFilter::default();
    let found = match &asked.entity_id {
        Some(root) => queries::neighbourhood(conn, &case.id, root, depth, None, limit, &all).await?,
        None => queries::case_graph(conn, &case.id, None, limit, &all).await?,
    };
    let links = found.edges.iter().map(|e| {
        json!({
            "from": e.source_id,
            "to": e.target_id,
            "schema": e.schema,
            "prop": e.prop,
            "directed": e.directed,
            "relation_entity_id": e.rel_entity_id,
        })
    });
    let (links, cut) = fitting(links.collect());
    let out = json!({
        "entities": found.nodes.iter().map(|n| json!({
            "id": n.entity.id,
            "schema": n.entity.schema,
            "caption": n.entity.caption,
            "steps": n.depth,
        })).collect::<Vec<_>>(),
        "links": links,
        "truncated": found.truncated || cut,
    });
    Ok(Done::json(&out).of_case(&case.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListEvidence {
    case_id: String,
    cursor: Option<String>,
    limit: Option<u32>,
}

fn item_out(item: &EvidenceItem) -> Value {
    json!({
        "sha256": item.sha256,
        "mime": item.mime,
        "size": item.size,
        "name": item.original_name,
        "source_url": item.source_url,
        "origin": item.origin,
        "adapter": item.adapter,
        "derived_from_sha256": item.derived_from_sha256,
        "captured_at": pydantic_time(item.captured_at),
    })
}

pub async fn list_evidence(conn: &mut PgConnection, asked: ListEvidence) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let limit = asked.limit.unwrap_or(50).clamp(1, 100) as usize;
    let before = match asked.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(cursor) => Some(
            heimdall_evidence::routes::decode_cursor(cursor)
                .ok_or_else(|| Failed::refused("that cursor isn't one from next_cursor"))?,
        ),
        None => None,
    };
    let before = before.as_ref().map(|(at, sha256)| (*at, sha256.as_str()));
    let mut items = heimdall_evidence::service::list_items(conn, &case.id, limit as i64 + 1, before).await?;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = if more { items.last().map(heimdall_evidence::routes::encode_cursor) } else { None };
    let items: Vec<Value> = items.iter().map(item_out).collect();
    Ok(Done::json(&json!({"evidence": items, "next_cursor": next})).of_case(&case.id))
}

const NO_FILE: &str = "the case has no such evidence file";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadText {
    case_id: String,
    sha256: String,
    offset: Option<u32>,
}

pub async fn read_evidence_text(conn: &mut PgConnection, asked: ReadText) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let offset = i32::try_from(asked.offset.unwrap_or(0)).unwrap_or(i32::MAX - 1).min(i32::MAX - 1);
    let sha256 = asked.sha256.to_lowercase();
    // The words the search index was made from: a page without its scripts, a transcript.
    let row = sqlx::query!(
        "SELECT mime, source_url, length(text_content) AS chars, substr(text_content, $3 + 1, $4) AS part \
         FROM evidence.item WHERE case_id = $1 AND sha256 = $2 AND deleted_at IS NULL",
        case.id,
        sha256,
        offset,
        TEXT_PART,
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| Failed::refused(NO_FILE))?;
    let chars = row.chars.unwrap_or(0);
    if chars == 0 {
        return Err(Failed::refused(format!(
            "that file is {} and holds no text that Heimdall can read out",
            row.mime
        )));
    }
    let end = offset.saturating_add(TEXT_PART);
    let out = json!({
        "sha256": sha256,
        "source_url": row.source_url,
        "mime": row.mime,
        "chars_total": chars,
        "text": row.part.unwrap_or_default(),
        "next_offset": (end < chars).then_some(end),
    });
    Ok(Done::json(&out).of_case(&case.id).on("evidence", &sha256))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewImage {
    case_id: String,
    sha256: String,
}

pub async fn view_image(state: &McpState, conn: &mut PgConnection, asked: ViewImage) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let sha256 = asked.sha256.to_lowercase();
    let item = heimdall_evidence::service::find_live(conn, &sha256, Some(&case.id))
        .await?
        .ok_or_else(|| Failed::refused(NO_FILE))?;
    if item.mime.starts_with("video/") || item.mime.starts_with("audio/") {
        return Err(Failed::refused(format!(
            "that file is {}: run the adapter media_watch on it and view the pictures it makes",
            item.mime
        )));
    }
    if !item.mime.starts_with("image/") {
        return Err(Failed::refused(format!("that file is {}, not an image", item.mime)));
    }
    if item.size > MAX_IMAGE_BYTES {
        return Err(Failed::refused("that image file is too large to show"));
    }
    let store = state.store.clone();
    let hash = sha256.clone();
    // Pixels only, re-encoded: no metadata of the file goes to a model (AI-008).
    let image = tokio::task::spawn_blocking(move || {
        let path = store.path(&hash).map_err(|e| Failed::Broken(e.to_string()))?;
        let raw = std::fs::read(path).map_err(|e| Failed::Broken(e.to_string()))?;
        prepare_image(&raw, "evidence", ImageLimits::CLAUDE_STANDARD)
            .map_err(|e| Failed::refused(format!("that image can't be shown: {e}")))
    })
    .await
    .map_err(|e| Failed::Broken(e.to_string()))??;
    let (width, height) = image.source_size();
    let about = json!({
        "sha256": sha256,
        "name": item.original_name,
        "source_url": item.source_url,
        "width": width,
        "height": height,
        "shown_width": image.width(),
        "shown_height": image.height(),
    });
    let block = json!({
        "type": "image",
        "data": STANDARD.encode(image.data()),
        "mimeType": image.media_type().as_str(),
    });
    Ok(Done::json(&about).and(block).of_case(&case.id).on("evidence", &sha256))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetTimeline {
    case_id: String,
    offset: Option<u32>,
    limit: Option<u32>,
}

pub async fn get_timeline(conn: &mut PgConnection, asked: GetTimeline) -> Outcome<Done> {
    let case = open_to_models(conn, &asked.case_id).await?;
    let (offset, limit) = page(asked.offset, asked.limit, 25, 100);
    let media = heimdall_timeline::store::case_timeline(conn, &case.id).await?.unwrap_or_default();
    let items: Result<Vec<Value>, _> =
        media.iter().skip(offset).take(limit + 1).map(serde_json::to_value).collect();
    let items = items.map_err(|e| Failed::Broken(e.to_string()))?;
    Ok(Done::json(&paged("media", offset, limit, items)).of_case(&case.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_is_too_long_ends_where_the_next_one_starts() {
        let items: Vec<Value> = (0..5).map(|_| json!("x".repeat(MAX_ANSWER / 2 - 10))).collect();
        let out = paged("items", 10, 5, items);
        assert_eq!(out["items"].as_array().map(Vec::len), Some(2));
        assert_eq!(out["next_offset"], 12);
        // One that is too long by itself still goes out, or the reader would never get past it.
        let out = paged("items", 0, 5, vec![json!("x".repeat(MAX_ANSWER * 2)), json!("y")]);
        assert_eq!((out["items"].as_array().map(Vec::len), &out["next_offset"]), (Some(1), &json!(1)));
        let out = paged("items", 0, 5, vec![json!("x")]);
        assert_eq!(out["next_offset"], Value::Null);
        let out = paged("items", 0, 1, vec![json!("x"), json!("y")]);
        assert_eq!(out["next_offset"], 1);
    }
}
