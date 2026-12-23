//! The evidence routes, ported from `heimdall/api/routes/evidence.py`: upload, list, near-duplicates,
//! read, download, verify and delete. Every route needs the signed-in operator; each request runs in
//! one transaction, committed when the route succeeds and rolled back on any error, as the Python
//! `DbSession` does.
//!
//! The paths are the API's full paths (`/api/...`); `heimdall-api` merges this router with the
//! others. Responses are written as FastAPI writes their response models ([`crate::pydantic`]).

use std::path::PathBuf;
use std::pin::Pin;

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRef, FromRequest, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_core::config::Settings;
use heimdall_core::timeutil::py_isoformat;
use heimdall_http::params::{FIELD_REQUIRED, parse_qsl};
use heimdall_http::problem::no_content;
use heimdall_http::{
    FieldError, IntRule, Problem, QueryParams, Sessions, SignedIn, StrRule, Validator, require_operator,
};
use heimdall_store::Database;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::OffsetDateTime;
use tokio::io::AsyncWriteExt;

use crate::blobstore::FilesystemBlobStore;
use crate::browse::list_matching;
use crate::file_response::{FileResponse, internal_error};
use crate::neardup::{self, DEFAULT_MAX_DISTANCE, MAX_DISTANCE_LIMIT, NearDupError};
use crate::pydantic::{Obj, list};
use crate::service::{self, EvidenceError, EvidenceItem, Provenance, VerifyOutcome};
use crate::{mime, pyiso};

/// Starts of the media types a browser shows in place; anything else is downloaded.
pub const INLINE_TYPES: [&str; 2] = ["image/", "video/"];

/// The upload caps (`upload_max_bytes_video`, `upload_max_bytes_other`).
#[derive(Debug, Clone, Copy)]
pub struct UploadLimits {
    pub video: u64,
    pub other: u64,
}

impl UploadLimits {
    pub fn from_settings(settings: &Settings) -> Self {
        Self { video: settings.upload_max_bytes_video, other: settings.upload_max_bytes_other }
    }
}

/// Called with a check that failed, in its transaction. Alerts live in a higher crate, so the API
/// plugs in what raises one (`heimdall_monitors::integrity`, EVD-005).
pub type OnDamage = for<'c> fn(
    &'c mut PgConnection,
    &'c VerifyOutcome,
) -> Pin<Box<dyn Future<Output = Result<(), sqlx::Error>> + Send + 'c>>;

/// What the routes need.
pub struct EvidenceState<O> {
    pub db: Database,
    pub store: FilesystemBlobStore,
    pub limits: UploadLimits,
    pub sessions: Sessions<O>,
    pub on_damage: OnDamage,
}

impl<O> Clone for EvidenceState<O> {
    fn clone(&self) -> Self {
        Self {
            db: self.db.clone(),
            store: self.store.clone(),
            limits: self.limits,
            sessions: self.sessions.clone(),
            on_damage: self.on_damage,
        }
    }
}

impl<O> FromRef<EvidenceState<O>> for Sessions<O> {
    fn from_ref(state: &EvidenceState<O>) -> Self {
        state.sessions.clone()
    }
}

/// The evidence router, every route behind the operator check.
pub fn router<O: SignedIn>(state: EvidenceState<O>) -> Router {
    Router::new()
        .route(
            "/api/cases/{case_id}/evidence",
            get(list_evidence::<O>).post(upload_evidence::<O>).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/cases/{case_id}/evidence/groups", get(browse::list_groups::<O>))
        .route("/api/cases/{case_id}/near-duplicates", get(list_near_duplicates::<O>))
        .route("/api/evidence/{sha256}", get(get_evidence::<O>).delete(delete_evidence::<O>))
        .route("/api/evidence/{sha256}/content", get(evidence_content::<O>))
        .route("/api/evidence/{sha256}/text", get(browse::evidence_text::<O>))
        .route("/api/evidence/{sha256}/thumbnail", get(browse::evidence_thumbnail::<O>))
        .route("/api/evidence/{sha256}/verify", post(verify_evidence::<O>))
        .route_layer(axum::middleware::from_fn_with_state(state.sessions.clone(), require_operator::<O>))
        .with_state(state)
}

/// The evidence routes' part of the API's OpenAPI document (paths and schemas), as the frozen
/// `frontend/src/api/openapi.json` has it.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

// --- errors ---------------------------------------------------------------------------------------

/// A route's error: a problem response, or a failure no handler takes (Starlette's plain 500).
enum RouteError {
    Problem(Problem),
    Internal,
}

impl From<Problem> for RouteError {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<EvidenceError> for RouteError {
    fn from(e: EvidenceError) -> Self {
        tracing::error!(module = "evidence", error = %e, "evidence.route_failed");
        Self::Internal
    }
}

impl From<sqlx::Error> for RouteError {
    fn from(e: sqlx::Error) -> Self {
        EvidenceError::from(e).into()
    }
}

impl From<std::io::Error> for RouteError {
    fn from(e: std::io::Error) -> Self {
        EvidenceError::from(e).into()
    }
}

impl IntoResponse for RouteError {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal => internal_error(),
        }
    }
}

type RouteResult = Result<Response, RouteError>;

fn json(status: StatusCode, body: String) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
    response
}

/// Runs `f` in a transaction: committed when it returns `Ok`, rolled back otherwise.
macro_rules! in_transaction {
    ($db:expr, |$conn:ident| $body:expr) => {{
        let mut tx = $db.begin().await?;
        let result: RouteResult = {
            let $conn: &mut PgConnection = &mut tx;
            $body
        };
        match result {
            Ok(response) => {
                tx.commit().await?;
                Ok(response)
            }
            Err(e) => {
                // Dropping the transaction rolls it back.
                drop(tx);
                Err(e)
            }
        }
    }};
}

mod browse;

// --- bodies ---------------------------------------------------------------------------------------

/// `EvidenceOut`.
fn evidence_out(item: &EvidenceItem) -> String {
    evidence_fields(item).finish()
}

fn evidence_fields(item: &EvidenceItem) -> Obj {
    Obj::new()
        .str("sha256", &item.sha256)
        .str("case_id", &item.case_id)
        .int("size", item.size)
        .str("mime", &item.mime)
        .opt_str("original_name", item.original_name.as_deref())
        .datetime("captured_at", item.captured_at)
        .opt_str("source_url", item.source_url.as_deref())
        .str("origin", &item.origin)
        .opt_str("adapter", item.adapter.as_deref())
        .opt_str("adapter_version", item.adapter_version.as_deref())
        .opt_str("run_id", item.run_id.as_deref())
        .opt_str("derived_from_sha256", item.derived_from_sha256.as_deref())
        .value("transform", item.transform.as_ref().unwrap_or(&Value::Null))
        .opt_str("phash", item.phash.as_deref())
        .value("archive_urls", &item.archive_urls)
}

// --- cursors --------------------------------------------------------------------------------------

/// `base64(json.dumps([captured_at.isoformat(), sha256]))`.
pub fn encode_cursor(item: &EvidenceItem) -> String {
    cursor_at(item.captured_at, &item.sha256)
}

fn cursor_at(at: OffsetDateTime, sha256: &str) -> String {
    heimdall_http::encode_cursor(&(py_isoformat(at), sha256))
}

/// The `cursor` parameter; absent or empty is the first page.
fn cursor_param(cursor: Option<&str>) -> Result<Option<(OffsetDateTime, String)>, Problem> {
    let Some(cursor) = cursor.filter(|c| !c.is_empty()) else { return Ok(None) };
    decode_cursor(cursor).map(Some).ok_or_else(|| Problem::new(400, "cursor is not valid"))
}

/// The `(captured_at, sha256)` a cursor holds, or `None` where Python answers 400 ("cursor is not
/// valid"): it must decode to two things, the first a time `datetime.fromisoformat` reads. A time
/// without an offset is taken as UTC, as asyncpg takes it.
pub fn decode_cursor(cursor: &str) -> Option<(OffsetDateTime, String)> {
    let value = heimdall_http::decode_cursor(cursor)?;
    // `ts, sha = value`: a list of two, a two-key object (its keys) or a two-character string.
    let (ts, sha): (Value, Value) = match value {
        Value::Array(items) if items.len() == 2 => (items[0].clone(), items[1].clone()),
        Value::Object(map) if map.len() == 2 => {
            let keys: Vec<Value> = map.keys().map(|k| Value::String(k.clone())).collect();
            (keys[0].clone(), keys[1].clone())
        }
        Value::String(s) if s.chars().count() == 2 => {
            let mut chars = s.chars();
            let a = chars.next().map(String::from).unwrap_or_default();
            let b = chars.next().map(String::from).unwrap_or_default();
            (Value::String(a), Value::String(b))
        }
        _ => return None,
    };
    let Value::String(ts) = ts else { return None };
    let at = pyiso::fromisoformat(&ts)?;
    Some((at, py_str(&sha)))
}

/// Python's `str()` of a JSON value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if !n.is_i64() && !n.is_u64() => heimdall_core::canonical::py_float_repr(f),
            _ => n.to_string(),
        },
        other => other.to_string(),
    }
}

// --- routes ---------------------------------------------------------------------------------------

async fn case_exists(conn: &mut PgConnection, case_id: &str) -> Result<bool, sqlx::Error> {
    let found = sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

/// `GET /api/cases/{case_id}/evidence`: newest first, all of it or what `q`, `kind` and `origin` leave.
async fn list_evidence<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(case_id): Path<String>,
    uri: Uri,
) -> RouteResult {
    let query = QueryParams::parse(uri.query().unwrap_or("").as_bytes());
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(200));
    let cursor = v.opt_string(query.param("cursor"), StrRule::any());
    let filter = browse::filter_params(&query, &mut v);
    v.finish()?;
    let before = cursor_param(cursor.as_deref())?;
    in_transaction!(state.db, |conn| {
        let before = before.as_ref().map(|(at, sha)| (*at, sha.as_str()));
        let items = list_matching(conn, &case_id, &filter, limit + 1, before).await?;
        let page =
            heimdall_http::Page::from_overfetch(items, usize::try_from(limit).unwrap_or(50), encode_cursor);
        let body = Obj::new()
            .raw("items", &list(page.items.iter().map(evidence_out)))
            .opt_str("next_cursor", page.next_cursor.as_deref())
            .finish();
        Ok(json(StatusCode::OK, body))
    })
}

/// One part of an upload, streamed to a scratch file in the store.
struct UploadPart {
    tmp: PathBuf,
    size: u64,
    sha256: String,
    content_type: Option<String>,
    filename: String,
    /// Grew past its cap: the rest was counted, not kept.
    over_limit: bool,
}

/// The last `file` field of the form, as FastAPI picks it.
enum FileField {
    Missing,
    /// A field without a file name.
    Text,
    Upload(UploadPart),
}

/// Starlette's own caps on a form.
const MAX_FILES: usize = 1000;
const MAX_FIELDS: usize = 1000;
const MAX_PART_SIZE: usize = 1024 * 1024;

/// `POST /api/cases/{case_id}/evidence`: upload a file as evidence (EVD-001/002). It is hashed
/// while it is received and stored untouched.
async fn upload_evidence<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(case_id): Path<String>,
    request: Request,
) -> RouteResult {
    let field = read_form(&state, request).await?;
    upload(&state, &case_id, field).await
}

async fn upload<O>(state: &EvidenceState<O>, case_id: &str, field: FileField) -> RouteResult {
    let part = match field {
        FileField::Upload(part) => part,
        FileField::Missing => {
            return Err(Problem::invalid(vec![FieldError::new(["body", "file"], FIELD_REQUIRED)]).into());
        }
        FileField::Text => {
            let msg = "Value error, Expected UploadFile, received: <class 'str'>";
            return Err(Problem::invalid(vec![FieldError::new(["body", "file"], msg)]).into());
        }
    };
    let tmp = part.tmp.clone();
    let outcome = upload_part(state, case_id, part).await;
    let _ = tokio::fs::remove_file(&tmp).await;
    outcome
}

async fn upload_part<O>(state: &EvidenceState<O>, case_id: &str, part: UploadPart) -> RouteResult {
    in_transaction!(state.db, |conn| {
        if !case_exists(conn, case_id).await? {
            return Err(Problem::new(404, "case not found").into());
        }
        let declared_video = part.content_type.as_deref().unwrap_or("").starts_with("video/");
        let limit = if declared_video { state.limits.video } else { state.limits.other };
        if part.over_limit || part.size > limit {
            return Err(Problem::new(
                413,
                format!("file is larger than the {} MB limit", limit / (1024 * 1024)),
            )
            .into());
        }
        let tmp = part.tmp.clone();
        let sniffed = tokio::task::spawn_blocking(move || mime::sniff_mime(&tmp))
            .await
            .map_err(|e| EvidenceError::Task(e.to_string()))?;
        let sniffed = sniffed.map_err(EvidenceError::from)?;
        if !sniffed.starts_with("video/") && part.size > state.limits.other {
            return Err(Problem::new(
                413,
                format!("only video may exceed {} MB", state.limits.other / (1024 * 1024)),
            )
            .into());
        }
        let mut provenance = Provenance::new("upload", "operator");
        provenance.original_name = Some(part.filename.clone());
        let captured =
            service::capture_file(conn, &state.store, case_id, &part.tmp, &provenance, Some(&part.sha256))
                .await;
        let reference = match captured {
            Ok(r) => r,
            Err(e) if e.is_integrity() => {
                return Err(Problem::new(
                    500,
                    "the upload changed while it was being stored; nothing was saved",
                )
                .into());
            }
            Err(e) => return Err(e.into()),
        };
        let item =
            service::get_item(conn, reference.sha256.as_str(), case_id).await?.ok_or(RouteError::Internal)?;
        Ok(json(StatusCode::CREATED, evidence_out(&item)))
    })
}

/// Reads the form as Starlette does and keeps the last `file` field. A file part is streamed to a
/// scratch file in the store while it is hashed; once it is past the cap for its declared type
/// (which can only end in 413) the rest is counted and not kept.
async fn read_form<O>(state: &EvidenceState<O>, request: Request) -> Result<FileField, RouteError> {
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.as_bytes().iter().map(|&b| char::from(b)).collect::<String>());
    let content_type = content_type.unwrap_or_default();
    let (essence, params) = split_media_type(&content_type);
    if essence == "application/x-www-form-urlencoded" {
        let bytes =
            axum::body::to_bytes(request.into_body(), usize::MAX).await.map_err(|_| RouteError::Internal)?;
        let text = String::from_utf8_lossy(&bytes);
        let value = parse_qsl(&text).into_iter().filter(|(k, _)| k == "file").map(|(_, v)| v).next_back();
        return Ok(value.map_or(FileField::Missing, |_| FileField::Text));
    }
    if essence != "multipart/form-data" {
        return Ok(FileField::Missing);
    }
    if !params.iter().any(|(k, _)| k == "boundary") {
        return Err(Problem::new(400, "Missing boundary in multipart.").into());
    }
    let mut multipart = axum::extract::Multipart::from_request(request, &())
        .await
        .map_err(|_| Problem::new(400, "Invalid multipart data."))?;
    let mut last = FileField::Missing;
    let (mut files, mut fields) = (0usize, 0usize);
    let invalid = || RouteError::Problem(Problem::new(400, "Invalid multipart data."));
    loop {
        let next = multipart.next_field().await.map_err(|_| invalid())?;
        let Some(mut field) = next else { break };
        let Some(name) = field.name().map(str::to_owned) else {
            return Err(
                Problem::new(400, "The Content-Disposition header field \"name\" must be provided.").into()
            );
        };
        if let Some(filename) = field.file_name().map(str::to_owned) {
            files += 1;
            if files > MAX_FILES {
                return Err(Problem::new(
                    400,
                    format!("Too many files. Maximum number of files is {MAX_FILES}."),
                )
                .into());
            }
            let content_type = field.content_type().map(str::to_owned);
            let cap = if content_type.as_deref().unwrap_or("").starts_with("video/") {
                state.limits.video
            } else {
                state.limits.other
            };
            let tmp = state.store.temp_path()?;
            let mut out = tokio::fs::File::create(&tmp).await?;
            let mut digest = Sha256::new();
            let mut size = 0u64;
            let mut over_limit = false;
            let streamed: Result<(), RouteError> = async {
                while let Some(chunk) = field.chunk().await.map_err(|_| invalid())? {
                    size += chunk.len() as u64;
                    if size > cap {
                        over_limit = true;
                        continue;
                    }
                    digest.update(&chunk);
                    out.write_all(&chunk).await?;
                }
                out.flush().await?;
                Ok(())
            }
            .await;
            if let Err(e) = streamed {
                let _ = tokio::fs::remove_file(&tmp).await;
                discard(&mut last).await;
                return Err(e);
            }
            if name == "file" {
                discard(&mut last).await;
                last = FileField::Upload(UploadPart {
                    tmp,
                    size,
                    sha256: hex::encode(digest.finalize()),
                    content_type,
                    filename,
                    over_limit,
                });
            } else {
                let _ = tokio::fs::remove_file(&tmp).await;
            }
        } else {
            fields += 1;
            if fields > MAX_FIELDS {
                discard(&mut last).await;
                return Err(Problem::new(
                    400,
                    format!("Too many fields. Maximum number of fields is {MAX_FIELDS}."),
                )
                .into());
            }
            let mut data = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(|_| invalid())? {
                data.extend_from_slice(&chunk);
                if data.len() > MAX_PART_SIZE {
                    discard(&mut last).await;
                    return Err(Problem::new(
                        400,
                        format!("Part exceeded maximum size of {}KB.", MAX_PART_SIZE / 1024),
                    )
                    .into());
                }
            }
            if name == "file" {
                discard(&mut last).await;
                last = FileField::Text;
            }
        }
    }
    Ok(last)
}

async fn discard(field: &mut FileField) {
    if let FileField::Upload(part) = field {
        let _ = tokio::fs::remove_file(&part.tmp).await;
    }
    *field = FileField::Missing;
}

/// A media type's essence (lower case) and its parameters.
fn split_media_type(value: &str) -> (String, Vec<(String, String)>) {
    let mut parts = value.split(';');
    let essence = parts.next().unwrap_or("").trim().to_lowercase();
    let params = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().trim_matches('"').to_owned()))
        .collect();
    (essence, params)
}

/// `GET /api/cases/{case_id}/near-duplicates`: images and frames in the case that are
/// near-duplicates of other evidence in any case (MV-014).
async fn list_near_duplicates<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(case_id): Path<String>,
    uri: Uri,
) -> RouteResult {
    let query = QueryParams::parse(uri.query().unwrap_or("").as_bytes());
    let mut v = Validator::new();
    let max_distance = v.int(
        query.param("max_distance"),
        IntRule::with_default(DEFAULT_MAX_DISTANCE).ge(0).le(MAX_DISTANCE_LIMIT),
    );
    v.finish()?;
    in_transaction!(state.db, |conn| {
        if !case_exists(conn, &case_id).await? {
            return Err(Problem::new(404, "case not found").into());
        }
        let found =
            match neardup::find_for_case(conn, &case_id, max_distance, neardup::DEFAULT_PER_ITEM).await {
                Ok(found) => found,
                Err(NearDupError::Database(e)) => return Err(e.into()),
                Err(NearDupError::DistanceOutOfRange) => return Err(RouteError::Internal),
            };
        let mut case_ids: Vec<String> =
            found.iter().flat_map(|g| g.matches.iter().map(|m| m.case_id.clone())).collect();
        case_ids.sort();
        case_ids.dedup();
        let titles = sqlx::query!(r#"SELECT id, title FROM core."case" WHERE id = ANY($1)"#, &case_ids)
            .fetch_all(&mut *conn)
            .await?;
        let title =
            |id: &str| titles.iter().find(|t| t.id == id).map(|t| t.title.clone()).unwrap_or_default();
        let groups = found.iter().map(|g| {
            let matches = g.matches.iter().map(|m| {
                Obj::new()
                    .str("sha256", &m.sha256)
                    .str("case_id", &m.case_id)
                    .str("case_title", &title(&m.case_id))
                    .int("distance", m.distance)
                    .str("mime", &m.mime)
                    .opt_str("original_name", m.original_name.as_deref())
                    .datetime("captured_at", m.captured_at)
                    .str("origin", &m.origin)
                    .opt_str("derived_from_sha256", m.derived_from_sha256.as_deref())
                    .finish()
            });
            Obj::new().str("sha256", &g.sha256).int("total", g.total).raw("matches", &list(matches)).finish()
        });
        Ok(json(StatusCode::OK, list(groups)))
    })
}

/// The live item a request names (`_item`): in the given case, or in any case when `case_id` is
/// absent or empty.
async fn live_item(
    conn: &mut PgConnection,
    sha256: &str,
    case_id: Option<&str>,
) -> Result<EvidenceItem, RouteError> {
    let case_id = case_id.filter(|c| !c.is_empty());
    service::find_live(conn, sha256, case_id)
        .await?
        .ok_or_else(|| Problem::new(404, "evidence not found").into())
}

fn case_id_param(uri: &Uri) -> Result<Option<String>, RouteError> {
    let query = QueryParams::parse(uri.query().unwrap_or("").as_bytes());
    let mut v = Validator::new();
    let case_id = v.opt_string(query.param("case_id"), StrRule::any());
    v.finish()?;
    Ok(case_id)
}

/// `GET /api/evidence/{sha256}`.
async fn get_evidence<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(sha256): Path<String>,
    uri: Uri,
) -> RouteResult {
    let case_id = case_id_param(&uri)?;
    in_transaction!(state.db, |conn| {
        let item = live_item(conn, &sha256, case_id.as_deref()).await?;
        Ok(json(StatusCode::OK, evidence_out(&item)))
    })
}

/// `GET /api/evidence/{sha256}/content`: the stored bytes, never run by the browser (06 §8).
async fn evidence_content<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(sha256): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> RouteResult {
    let case_id = case_id_param(&uri)?;
    // The transaction ends before the file is sent, as the Python dependency commits first.
    let mut tx = state.db.begin().await?;
    let item = live_item(&mut tx, &sha256, case_id.as_deref()).await?;
    tx.commit().await?;
    let (mime, original_name) = (item.mime, item.original_name);
    let inline = INLINE_TYPES.iter().any(|p| mime.starts_with(p));
    let name = original_name.filter(|n| !n.is_empty()).unwrap_or_else(|| sha256.clone());
    let path = state.store.path(&sha256).map_err(EvidenceError::from)?;
    let response = FileResponse {
        path,
        media_type: mime,
        filename: Some(name),
        disposition: if inline { "inline" } else { "attachment" },
        headers: vec![
            ("X-Content-Type-Options", "nosniff".to_owned()),
            // Captured content never runs (06 §8).
            ("Content-Security-Policy", "default-src 'none'; sandbox".to_owned()),
            ("Cache-Control", "private, max-age=31536000, immutable".to_owned()),
        ],
    };
    Ok(response.send(&headers).await)
}

/// `POST /api/evidence/{sha256}/verify`: hash the stored file again now (EVD-005).
async fn verify_evidence<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(sha256): Path<String>,
) -> RouteResult {
    in_transaction!(state.db, |conn| {
        live_item(conn, &sha256, None).await?;
        let outcome = service::verify_blob(conn, &state.store, &sha256).await?;
        if !outcome.ok {
            (state.on_damage)(conn, &outcome).await?;
        }
        let body = Obj::new()
            .str("sha256", &sha256)
            .bool("ok", outcome.ok)
            .opt_str("observed_sha256", outcome.observed_sha256.as_deref())
            .opt_str("detail", outcome.detail.as_deref())
            .finish();
        Ok(json(StatusCode::OK, body))
    })
}

/// `DELETE /api/evidence/{sha256}`: delete with a reason (EVD-007). The record and its hash stay;
/// the file goes if no case uses it.
async fn delete_evidence<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(sha256): Path<String>,
    uri: Uri,
) -> RouteResult {
    let query = QueryParams::parse(uri.query().unwrap_or("").as_bytes());
    let mut v = Validator::new();
    let case_id = v.string(query.param("case_id"), StrRule::required());
    let reason = v.string(query.param("reason"), StrRule::required().min_length(3).max_length(2000));
    v.finish()?;
    in_transaction!(state.db, |conn| {
        match service::tombstone_delete(conn, &state.store, &sha256, &case_id, &reason).await {
            Ok(_) => Ok(no_content()),
            Err(EvidenceError::NotFound(_)) => Err(Problem::new(404, "evidence not found").into()),
            Err(e) => Err(e.into()),
        }
    })
}
