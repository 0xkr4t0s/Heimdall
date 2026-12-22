//! `/cases/{case_id}/dossiers` and `/dossiers/{dossier_id}` (docs/07 §2). The document and what its
//! blocks show are two answers: the first is what the editor saves, the second is read from the case each
//! time and never comes back.

use ::time::OffsetDateTime;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_adapter_sdk::AdapterInput;
use heimdall_core::timeutil::utcnow;
use heimdall_graph::routes::output::{self, opt_time, time};
use heimdall_http::problem::{LocPart, no_content};
use heimdall_http::{FieldError, PathParams, Problem, QueryParams, RawBody};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};

use super::block::{Block, read_blocks};
use super::change::{Change, changes, facts};
use super::freeze;
use super::live::{Now, Reader};
use super::store::{self, Dossier, Placed, StoreError};
use crate::gather::GatherError;
use crate::input::{DossierPick, ExportInput, MAX_TITLE};
use crate::routes::{Shared, failed, start};
use crate::run::ADAPTER;

pub(crate) fn router() -> Router<Shared> {
    Router::new()
        .route("/cases/{case_id}/dossiers", get(list_dossiers).post(create_dossier))
        .route("/dossiers/{dossier_id}", get(get_dossier).put(save_dossier).delete(delete_dossier))
        .route("/dossiers/{dossier_id}/live", get(live_dossier))
        .route("/dossiers/{dossier_id}/blocks/{block_id}/seen", post(see_block))
        .route("/dossiers/{dossier_id}/export", post(export_dossier))
}

struct Fail(Response);

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self(problem.into_response())
    }
}

impl From<StoreError> for Fail {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NoCase | StoreError::NoDossier => Problem::new(404, e.to_string()).into(),
            StoreError::Stale { .. } => Problem::new(409, e.to_string()).into(),
            StoreError::Invalid(errors) => Problem::invalid(errors).into(),
            StoreError::Gather(e) => e.into(),
        }
    }
}

impl From<GatherError> for Fail {
    fn from(e: GatherError) -> Self {
        Self(failed(e))
    }
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Self(failed(e))
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        self.0
    }
}

type Answer = Result<Response, Fail>;

fn param<'a>(path: &'a PathParams, name: &str) -> &'a str {
    path.get(name).unwrap_or_default()
}

/// The fields of a request, and no others.
fn fields<'a>(raw: &'a RawBody, known: &[&str]) -> Result<&'a Map<String, Value>, Problem> {
    let RawBody::Json(Value::Object(fields)) = raw else {
        let error = FieldError::new(["body"], heimdall_http::body::NOT_AN_OBJECT);
        return Err(Problem::invalid(vec![error]));
    };
    match fields.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => {
            let known = known.join(", ");
            let error =
                FieldError::new(["body", key.as_str()], format!("there is no such field; there are {known}"));
            Err(Problem::invalid(vec![error]))
        }
        None => Ok(fields),
    }
}

/// The title and blocks of a dossier that is made or saved.
fn document(fields: &Map<String, Value>, blocks_default: bool) -> Result<(String, Vec<Block>), Problem> {
    let mut errors = Vec::new();
    let title = fields.get("title").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    if title.is_empty() || title.chars().count() > MAX_TITLE || title.contains('\0') {
        errors.push(FieldError::new(["body", "title"], format!("a title of 1 to {MAX_TITLE} characters")));
    }
    let none = Value::Array(Vec::new());
    let raw = match fields.get("blocks") {
        None if blocks_default => &none,
        found => found.unwrap_or(&Value::Null),
    };
    let blocks = read_blocks(raw, &["body".into(), "blocks".into()]).unwrap_or_else(|found| {
        errors.extend(found);
        Vec::new()
    });
    if errors.is_empty() { Ok((title.to_owned(), blocks)) } else { Err(Problem::invalid(errors)) }
}

fn written(dossier: &Dossier) -> Value {
    let mut out = serde_json::to_value(&dossier.head).unwrap_or(Value::Null);
    out["blocks"] = dossier.blocks.iter().map(|p| p.block.to_json()).collect();
    out
}

async fn list_dossiers(State(state): State<Shared>, path: PathParams) -> Answer {
    let mut conn = state.db.acquire().await?;
    let list = store::list(&mut conn, param(&path, "case_id")).await?;
    Ok(output::json(StatusCode::OK, &list))
}

async fn create_dossier(State(state): State<Shared>, path: PathParams, raw: RawBody) -> Answer {
    let (title, blocks) = document(fields(&raw, &["title", "blocks"])?, true)?;
    let mut tx = state.db.begin().await?;
    let made = store::create(&mut tx, &state.store, param(&path, "case_id"), &title, blocks).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::CREATED, &written(&made)))
}

async fn get_dossier(State(state): State<Shared>, path: PathParams) -> Answer {
    let mut tx = snapshot(&state).await?;
    let dossier = store::get(&mut tx, param(&path, "dossier_id")).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &written(&dossier)))
}

async fn save_dossier(State(state): State<Shared>, path: PathParams, raw: RawBody) -> Answer {
    let fields = fields(&raw, &["revision", "title", "blocks"])?;
    let (title, blocks) = document(fields, false)?;
    let revision = fields.get("revision").and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
    let revision = revision.ok_or_else(|| {
        let msg = "the revision this was made from, a whole number";
        Problem::invalid(vec![FieldError::new(["body", "revision"], msg)])
    })?;
    let mut tx = state.db.begin().await?;
    let id = param(&path, "dossier_id");
    let saved = store::update(&mut tx, &state.store, id, revision, &title, blocks).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &written(&saved)))
}

async fn delete_dossier(State(state): State<Shared>, path: PathParams) -> Answer {
    let mut tx = state.db.begin().await?;
    store::delete(&mut tx, param(&path, "dossier_id")).await?;
    tx.commit().await?;
    Ok(no_content())
}

async fn snapshot(state: &Shared) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = state.db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    Ok(tx)
}

/// What a block shows now.
#[derive(Serialize)]
struct LiveOut {
    id: String,
    kind: &'static str,
    /// None when it can't be shown.
    now: Option<Value>,
    /// Why it can't be shown, or can't be exported.
    problem: Option<String>,
    #[serde(serialize_with = "opt_time")]
    placed_at: Option<OffsetDateTime>,
    changes: Vec<Change>,
    /// Differences beside those in `changes`.
    more_changes: usize,
}

#[derive(Serialize)]
struct LiveDossier {
    id: String,
    revision: i32,
    #[serde(serialize_with = "time")]
    computed_at: OffsetDateTime,
    blocks: Vec<LiveOut>,
}

fn now_json(now: &Now) -> Option<Value> {
    match now {
        Now::Text(_) | Now::Missing(_) => None,
        Now::Entity(x) => serde_json::to_value(x).ok(),
        Now::Set(x) => serde_json::to_value(x).ok(),
        Now::Chain(x) => serde_json::to_value(x).ok(),
        Now::Map(x) => serde_json::to_value(x).ok(),
        Now::Timeline(x) => serde_json::to_value(x).ok(),
        Now::Evidence(x) => Some(json!({
            "caption": x.caption,
            "sha256": x.item.sha256,
            "name": x.item.original_name,
            "mime": x.item.mime,
            "size": x.item.size,
            "captured_at": output::pydantic_time(x.item.captured_at),
            "source_url": x.item.source_url,
            "archive_urls": x.item.archive_urls,
        })),
    }
}

fn live(placed: &Placed, now: &Now) -> LiveOut {
    let (changes, more_changes) = changes(&placed.facts, &facts(now));
    LiveOut {
        id: placed.block.id.clone(),
        kind: placed.block.show.kind(),
        now: now_json(now),
        problem: now.problem(),
        placed_at: placed.at,
        changes,
        more_changes,
    }
}

/// Every live block, or those named by `block`.
async fn live_dossier(State(state): State<Shared>, path: PathParams, query: QueryParams) -> Answer {
    let only = query.get_all("block");
    let mut tx = snapshot(&state).await?;
    let dossier = store::get(&mut tx, param(&path, "dossier_id")).await?;
    let mut blocks = Vec::new();
    let mut reader = Reader::new(&mut tx, &state.store, &dossier.head.case_id);
    for placed in &dossier.blocks {
        let wanted = only.is_empty() || only.contains(&placed.block.id.as_str());
        if wanted && placed.block.show.is_live() {
            blocks.push(live(placed, &reader.now(&placed.block).await?));
        }
    }
    tx.commit().await?;
    let Dossier { head, .. } = dossier;
    let out = LiveDossier { id: head.id, revision: head.revision, computed_at: utcnow(), blocks };
    Ok(output::json(StatusCode::OK, &out))
}

/// Compares the block from now on with what it shows now, which is the answer.
async fn see_block(State(state): State<Shared>, path: PathParams) -> Answer {
    let (id, block_id) = (param(&path, "dossier_id"), param(&path, "block_id"));
    let mut tx = state.db.begin().await?;
    let dossier = store::get(&mut tx, id).await?;
    let mut placed = dossier
        .blocks
        .into_iter()
        .find(|p| p.block.id == block_id && p.block.show.is_live())
        .ok_or_else(|| Problem::new(404, "the dossier has no such live block"))?;
    let now = Reader::new(&mut tx, &state.store, &dossier.head.case_id).now(&placed.block).await?;
    placed.facts = facts(&now);
    placed.at = Some(utcnow());
    store::mark_seen(&mut tx, id, &placed).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &live(&placed, &now)))
}

/// Starts the export (CORE-017, CORE-011). A block that can't be shown is a 422 here, not a failed job.
async fn export_dossier(State(state): State<Shared>, path: PathParams, raw: RawBody) -> Answer {
    let empty = RawBody::Json(Value::Object(Map::new()));
    let raw = if matches!(raw, RawBody::Missing | RawBody::Json(Value::Null)) { &empty } else { &raw };
    let cited = match fields(raw, &["evidence"])?.get("evidence") {
        None => false,
        Some(Value::String(text)) if text == "shown" => false,
        Some(Value::String(text)) if text == "cited" => true,
        Some(_) => {
            let error = FieldError::new(["body", "evidence"], "Input should be 'shown' or 'cited'");
            return Err(Problem::invalid(vec![error]).into());
        }
    };
    let mut tx = snapshot(&state).await?;
    let dossier = store::get(&mut tx, param(&path, "dossier_id")).await?;
    let pick = DossierPick {
        id: dossier.head.id,
        revision: dossier.head.revision,
        cited,
        blocks: dossier.blocks.into_iter().map(|p| p.block).collect(),
    };
    let refused = |loc: Vec<LocPart>, msg: String| FieldError { loc, msg };
    if pick.blocks.is_empty() {
        let error = refused(vec!["blocks".into()], "the dossier is empty".to_owned());
        return Err(Problem::invalid(vec![error]).into());
    }
    let read = freeze::read_blocks(&mut tx, &state.store, &dossier.head.case_id, &pick).await?;
    tx.commit().await?;
    if let Err(problems) = read {
        let errors = problems.into_iter().map(|(n, why)| refused(vec!["blocks".into(), n.into()], why));
        return Err(Problem::invalid(errors.collect()).into());
    }
    let input = ExportInput::of_dossier(dossier.head.title, pick);
    Ok(start(&state, dossier.head.case_id, ADAPTER, input.dump()).await)
}
