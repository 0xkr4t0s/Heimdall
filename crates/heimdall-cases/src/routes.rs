//! The case, note and search routes (docs/07 §2), ported from `api/routes/cases.py` and
//! `api/routes/search.py`.
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python routers' `RequireOperator`), security headers and fallbacks; it needs only the database
//! from the state. Each request runs in one transaction, committed when the handler succeeds and
//! rolled back on any error (`api/deps.py`). Parameters are checked in FastAPI's order (path, query,
//! body) with pydantic's messages; errors are problem details with the Python texts, and an
//! unexpected failure is Starlette's plain-text 500. Answers are written as FastAPI writes the
//! response models ([`crate::pydantic`]).

use axum::Router;
use axum::body::Body as HttpBody;
use axum::extract::{FromRef, Path, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use heimdall_http::params::{IntRule, StrRule};
use heimdall_http::problem::no_content;
use heimdall_http::{Problem, QueryParams, Validator};
use heimdall_store::Database;
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use crate::input::{Body, CaseIn, NoteIn, read_case_patch, read_note_patch};
use crate::pydantic::{Obj, float, list, string};
use crate::search::{self, Detail, Hit, KINDS, MAX_LIMIT};
use crate::service::{self, Case, CaseError, Note};

/// The routes, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new()
        .route("/cases", get(list_cases).post(create_case))
        .route("/cases/{case_id}", get(get_case).patch(update_case).delete(delete_case))
        .route("/cases/{case_id}/notes", get(list_notes).post(create_note))
        .route("/notes/{note_id}", axum::routing::patch(update_note).delete(delete_note))
        .route("/search", get(search_route))
}

/// These routes' part of the API's OpenAPI document (paths and schemas), as the frozen
/// `frontend/src/api/openapi.json` has it.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

// --- errors ---------------------------------------------------------------------------------------

/// Why a route failed: a problem with the Python text, or an unexpected failure.
#[derive(Debug)]
enum Fail {
    Problem(Problem),
    Internal,
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<CaseError> for Fail {
    fn from(err: CaseError) -> Self {
        match err {
            CaseError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => {
                tracing::error!(module = "cases", error = %other, "cases.route_failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(err: sqlx::Error) -> Self {
        CaseError::from(err).into()
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Internal Server Error",
            )
                .into_response(),
        }
    }
}

type Answer = Result<Response, Fail>;

fn json(status: StatusCode, body: String) -> Response {
    let mut response = Response::new(HttpBody::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
    response
}

async fn begin(db: &Database) -> Result<Transaction<'static, Postgres>, Fail> {
    Ok(db.begin().await?)
}

fn query(uri: &Uri) -> QueryParams {
    QueryParams::parse(uri.query().unwrap_or("").as_bytes())
}

// --- bodies ---------------------------------------------------------------------------------------

/// `CaseOut`.
pub fn case_out(case: &Case) -> String {
    Obj::new()
        .str("id", &case.id)
        .str("title", &case.title)
        .str("description", &case.description)
        .raw("tags", &list(case.tags.iter().map(|t| string(t))))
        .str("status", &case.status)
        .bool("noisy_actions", case.noisy_actions)
        .str("llm_policy", &case.llm_policy)
        .datetime("created_at", case.created_at)
        .datetime("updated_at", case.updated_at)
        .finish()
}

/// `NoteOut`.
pub fn note_out(note: &Note) -> String {
    Obj::new()
        .str("id", &note.id)
        .str("case_id", &note.case_id)
        .opt_str("entity_id", note.entity_id.as_deref())
        .str("body_md", &note.body_md)
        .datetime("created_at", note.created_at)
        .datetime("updated_at", note.updated_at)
        .finish()
}

fn page(items: impl IntoIterator<Item = String>, next_cursor: Option<&str>) -> String {
    Obj::new().raw("items", &list(items)).opt_str("next_cursor", next_cursor).finish()
}

/// `SearchHit`: every field, `null` where the kind has none.
pub fn hit_out(hit: &Hit) -> String {
    let snippet =
        list(hit.snippet.iter().map(|s| Obj::new().str("text", &s.text).bool("match", s.matched).finish()));
    let none = None::<&str>;
    let (schema, mime, op, derived, adapter, result_kind, job_id, run_id) = match &hit.detail {
        Detail::Entity { entity_schema } => {
            (entity_schema.as_deref(), none, none, none, none, none, none, none)
        }
        Detail::Note => (none, none, none, none, none, none, none, none),
        Detail::Evidence { mime, adapter, derived_from_sha256, op } => (
            none,
            mime.as_deref(),
            op.as_deref(),
            derived_from_sha256.as_deref(),
            adapter.as_deref(),
            none,
            none,
            none,
        ),
        Detail::Result { result_kind, adapter, run_id, job_id } => (
            none,
            none,
            none,
            none,
            adapter.as_deref(),
            result_kind.as_deref(),
            job_id.as_deref(),
            run_id.as_deref(),
        ),
    };
    Obj::new()
        .str("kind", &hit.kind)
        .str("id", &hit.id)
        .str("case_id", &hit.case_id)
        .str("case_title", &hit.case_title)
        .str("title", &hit.title)
        .raw("snippet", &snippet)
        .raw("rank", &float(f64::from(hit.rank)))
        .datetime("ts", hit.ts)
        .opt_str("entity_schema", schema)
        .opt_str("mime", mime)
        .opt_str("op", op)
        .opt_str("derived_from_sha256", derived)
        .opt_str("adapter", adapter)
        .opt_str("result_kind", result_kind)
        .opt_str("job_id", job_id)
        .opt_str("run_id", run_id)
        .finish()
}

// --- cursors --------------------------------------------------------------------------------------

/// What a search cursor holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorOffset {
    /// The offset of the next page.
    At(i64),
    /// An offset the reference accepts but its database driver can't send (beyond 64 bits signed):
    /// a 500 there, and here.
    TooLarge,
}

/// `_encode_cursor`: `base64(json.dumps([offset, q]))`.
pub fn encode_cursor(offset: i64, q: &str) -> String {
    heimdall_http::encode_cursor(&(offset, q))
}

/// `_decode_cursor`: the offset a cursor holds, or `None` where the reference answers 400 ("cursor
/// is not valid for this query"). It must decode to a list of two, the first a non-negative integer
/// (`true` and `false` count, as 1 and 0) and the second the same query.
pub fn decode_cursor(cursor: &str, q: &str) -> Option<CursorOffset> {
    let Value::Array(items) = heimdall_http::decode_cursor(cursor)? else { return None };
    let [offset, for_q] = items.as_slice() else { return None };
    let offset = match offset {
        Value::Bool(b) => CursorOffset::At(i64::from(*b)),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) if i >= 0 => CursorOffset::At(i),
            (None, Some(_)) => CursorOffset::TooLarge,
            _ => return None,
        },
        _ => return None,
    };
    (for_q.as_str() == Some(q)).then_some(offset)
}

// --- cases ----------------------------------------------------------------------------------------

/// `GET /cases`.
async fn list_cases(State(db): State<Database>, uri: Uri) -> Answer {
    let query = query(&uri);
    let mut v = Validator::new();
    let status = v.opt_choice(query.param("status"), &service::CASE_STATUSES);
    v.finish()?;
    let mut tx = begin(&db).await?;
    let cases = service::list_cases(&mut tx, status.as_deref()).await?;
    tx.commit().await?;
    Ok(json(StatusCode::OK, page(cases.iter().map(case_out), None)))
}

/// `POST /cases`.
async fn create_case(State(db): State<Database>, body: Body) -> Answer {
    let mut v = Validator::new();
    let input = CaseIn::read(&mut v, &body);
    v.finish()?;
    let input = input.ok_or(Fail::Internal)?;
    let mut tx = begin(&db).await?;
    let case =
        service::create_case(&mut tx, &input.title, &input.description, &input.tags, &input.llm_policy)
            .await?;
    tx.commit().await?;
    Ok(json(StatusCode::CREATED, case_out(&case)))
}

/// `GET /cases/{case_id}`.
async fn get_case(State(db): State<Database>, Path(case_id): Path<String>) -> Answer {
    let mut tx = begin(&db).await?;
    let case = service::get_case(&mut tx, &case_id).await?;
    tx.commit().await?;
    Ok(json(StatusCode::OK, case_out(&case)))
}

/// `PATCH /cases/{case_id}`.
async fn update_case(State(db): State<Database>, Path(case_id): Path<String>, body: Body) -> Answer {
    let mut v = Validator::new();
    let changes = read_case_patch(&mut v, &body);
    v.finish()?;
    let changes = changes.ok_or(Fail::Internal)?;
    let mut tx = begin(&db).await?;
    let case = service::update_case(&mut tx, &case_id, &changes).await?;
    tx.commit().await?;
    Ok(json(StatusCode::OK, case_out(&case)))
}

/// `DELETE /cases/{case_id}`: only a case without jobs or evidence.
async fn delete_case(State(db): State<Database>, Path(case_id): Path<String>) -> Answer {
    let mut tx = begin(&db).await?;
    service::delete_case(&mut tx, &case_id).await?;
    tx.commit().await?;
    Ok(no_content())
}

// --- notes ----------------------------------------------------------------------------------------

/// `GET /cases/{case_id}/notes`: the case's notes; with `entity_id`, only the notes on that entity
/// (CORE-010).
async fn list_notes(State(db): State<Database>, Path(case_id): Path<String>, uri: Uri) -> Answer {
    let query = query(&uri);
    let mut v = Validator::new();
    let entity_id = v.opt_string(query.param("entity_id"), StrRule::any());
    v.finish()?;
    let mut tx = begin(&db).await?;
    let notes = service::list_notes(&mut tx, &case_id, entity_id.as_deref()).await?;
    tx.commit().await?;
    Ok(json(StatusCode::OK, page(notes.iter().map(note_out), None)))
}

/// `POST /cases/{case_id}/notes`.
async fn create_note(State(db): State<Database>, Path(case_id): Path<String>, body: Body) -> Answer {
    let mut v = Validator::new();
    let input = NoteIn::read(&mut v, &body);
    v.finish()?;
    let input = input.ok_or(Fail::Internal)?;
    let mut tx = begin(&db).await?;
    let note = service::create_note(&mut tx, &case_id, &input.body_md, input.entity_id.as_deref()).await?;
    tx.commit().await?;
    Ok(json(StatusCode::CREATED, note_out(&note)))
}

/// `PATCH /notes/{note_id}`.
async fn update_note(State(db): State<Database>, Path(note_id): Path<String>, body: Body) -> Answer {
    let mut v = Validator::new();
    let body_md = read_note_patch(&mut v, &body);
    v.finish()?;
    let body_md = body_md.ok_or(Fail::Internal)?;
    let mut tx = begin(&db).await?;
    let note = service::update_note(&mut tx, &note_id, &body_md).await?;
    tx.commit().await?;
    Ok(json(StatusCode::OK, note_out(&note)))
}

/// `DELETE /notes/{note_id}`.
async fn delete_note(State(db): State<Database>, Path(note_id): Path<String>) -> Answer {
    let mut tx = begin(&db).await?;
    service::delete_note(&mut tx, &note_id).await?;
    tx.commit().await?;
    Ok(no_content())
}

// --- search ---------------------------------------------------------------------------------------

/// `GET /search`: entities, notes, evidence text (OCR, transcripts, page text) and job results, best
/// first (CORE-007).
async fn search_route(State(db): State<Database>, uri: Uri) -> Answer {
    let query = query(&uri);
    let mut v = Validator::new();
    let q = v.string(query.param("q"), StrRule::required().min_length(1).max_length(500));
    let case_id = v.opt_string(query.param("case_id"), StrRule::any());
    let kinds = v.opt_choices(query.params("kind"), &KINDS);
    let limit = v.int(query.param("limit"), IntRule::with_default(20).ge(1).le(MAX_LIMIT));
    let cursor = v.opt_string(query.param("cursor"), StrRule::any());
    v.finish()?;
    let offset = match cursor.as_deref() {
        Some(c) if !c.is_empty() => match decode_cursor(c, &q) {
            Some(CursorOffset::At(offset)) => offset,
            Some(CursorOffset::TooLarge) => return Err(Fail::Internal),
            None => return Err(Problem::new(400, "cursor is not valid for this query").into()),
        },
        _ => 0,
    };
    let mut tx = begin(&db).await?;
    let found = search::search(&mut tx, &q, case_id.as_deref(), kinds.as_deref(), limit, offset).await?;
    tx.commit().await?;
    let next = found.next_offset.map(|o| encode_cursor(o, &q));
    Ok(json(StatusCode::OK, page(found.items.iter().map(hit_out), next.as_deref())))
}
