//! The fusion routes, ported from `api/routes/fusion.py`: fused reverse-search results, "add to
//! graph", and the thumbnail proxy (MV-004/005/009, 06 §5, 07 §2).
//!
//! [`router`] is mounted by `heimdall-api` under `/api`, behind its operator sign-in layer (the
//! Python router's `RequireOperator`), security headers and fallbacks. Each request runs in one
//! transaction, committed when the handler succeeds and rolled back on any error (`api/deps.py`).
//! Errors are problem details with the Python texts; an unexpected failure is Starlette's
//! plain-text 500.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_core::config::FusionSettings;
use heimdall_core::timeutil::utcnow;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::file_response::FileResponse;
use heimdall_graph::GraphError;
use heimdall_graph::routes::output::{self, pydantic_time};
use heimdall_http::{LocPart, PathParams, Problem, QueryParams, RawBody, StrRule, Validator};
use heimdall_store::Database;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use crate::error::FusionError;
use crate::fuse::{FusedGroup, fuse};
use crate::store::{self, AdapterKinds, TERMINAL_RUN};

/// The longest group key and thumbnail URL the routes take.
pub const MAX_KEY: usize = 4096;

/// What the routes need.
#[derive(Clone)]
pub struct FusionState {
    /// The runtime role's pool.
    pub db: Database,
    /// Where thumbnail copies are served from.
    pub store: FilesystemBlobStore,
    /// `settings.fusion`.
    pub weights: FusionSettings,
    /// The adapter registry's kinds, for the confidence of promoted hits.
    pub kinds: Arc<AdapterKinds>,
}

/// The three routes, with their state applied.
pub fn router<S>(state: FusionState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/fusion/{job_id}", get(get_fusion))
        .route("/fusion/{job_id}/graph", post(add_to_graph))
        .route("/thumbs", get(get_thumb))
        .with_state(state)
}

// --- errors ---------------------------------------------------------------------------------------

enum Fail {
    Problem(Problem),
    Internal,
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<FusionError> for Fail {
    fn from(err: FusionError) -> Self {
        match err {
            FusionError::Graph(GraphError::Refused { status, detail }) => {
                Self::Problem(Problem::new(status, detail))
            }
            other => {
                tracing::error!(module = "fusion", error = %other, "fusion route failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(err: sqlx::Error) -> Self {
        FusionError::from(err).into()
    }
}

impl From<crate::fuse::FuseError> for Fail {
    fn from(err: crate::fuse::FuseError) -> Self {
        FusionError::from(err).into()
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal => heimdall_evidence::file_response::internal_error(),
        }
    }
}

type Answer = Result<Response, Fail>;

async fn begin(db: &Database) -> Result<Transaction<'static, Postgres>, Fail> {
    Ok(db.begin().await?)
}

async fn job_or_404(tx: &mut Transaction<'static, Postgres>, job_id: &str) -> Result<store::Job, Fail> {
    store::get_job(tx, job_id).await?.ok_or_else(|| Problem::new(404, "job not found").into())
}

// --- GET /fusion/{job_id} -----------------------------------------------------------------------

#[derive(Serialize)]
struct FusionOut<'a> {
    job_id: &'a str,
    case_id: &'a str,
    job_status: &'a str,
    hits: usize,
    /// A thumbnail run of this job hasn't finished: groups may still merge.
    thumbnails_pending: bool,
    weights: &'a FusionSettings,
    groups: &'a [FusedGroup],
    computed_at: String,
}

/// The search job's hits from every engine and frame, grouped by page and by thumbnail and ranked
/// by the MV-005 score with its breakdown. Computed on each call, so it reflects the results so far
/// while the job runs. `entity_ids` lists the group's pages already in the graph.
async fn get_fusion(State(state): State<FusionState>, path: PathParams) -> Answer {
    let job_id = path.get("job_id").unwrap_or_default().to_owned();
    let mut tx = begin(&state.db).await?;
    let job = job_or_404(&mut tx, &job_id).await?;
    let hits: Vec<_> = store::job_hits(&mut tx, &job_id).await?.into_iter().map(|h| h.hit).collect();
    let thumbs = store::thumbnails(&mut tx, &job.case_id, &hits).await?;
    let statuses = store::thumbnail_run_statuses(&mut tx, &job_id).await?;
    let mut groups = fuse(&hits, &thumbs, &state.weights)?;
    store::mark_in_graph(&mut tx, &job.case_id, &mut groups).await?;
    tx.commit().await?;
    Ok(output::json(
        StatusCode::OK,
        &FusionOut {
            job_id: &job.id,
            case_id: &job.case_id,
            job_status: &job.status,
            hits: hits.len(),
            thumbnails_pending: statuses.iter().any(|s| !TERMINAL_RUN.contains(&s.as_str())),
            weights: &state.weights,
            groups: &groups,
            computed_at: pydantic_time(utcnow()),
        },
    ))
}

// --- POST /fusion/{job_id}/graph ----------------------------------------------------------------

/// `AddToGraphIn`.
#[derive(Deserialize)]
struct AddToGraphIn {
    /// The fused group's `key`.
    key: String,
}

#[derive(Serialize)]
struct WebResultOut<'a> {
    id: &'a str,
    caption: &'a str,
    /// The entity is new; otherwise statements were added or seen again.
    created: bool,
}

#[derive(Serialize)]
struct AddToGraphOut<'a> {
    entities: Vec<WebResultOut<'a>>,
}

/// Add to graph (MV-009): each page of the fused group becomes an `HdWebResult`, with every engine
/// hit as a statement citing its run and results page. Repeating it adds nothing new.
async fn add_to_graph(State(state): State<FusionState>, path: PathParams, body: RawBody) -> Answer {
    let job_id = path.get("job_id").unwrap_or_default().to_owned();
    let mut v = Validator::new();
    let input = v.body::<AddToGraphIn>(&body);
    if let Some(input) = &input
        && let Err(msg) = StrRule::any().max_length(MAX_KEY).check(&input.key)
    {
        v.error(vec![LocPart::from("body"), LocPart::from("key")], msg);
    }
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new()).into()) };

    let mut tx = begin(&state.db).await?;
    let job = job_or_404(&mut tx, &job_id).await?;
    let stored = store::job_hits(&mut tx, &job_id).await?;
    let hits: Vec<_> = stored.iter().map(|h| h.hit.clone()).collect();
    let thumbs = store::thumbnails(&mut tx, &job.case_id, &hits).await?;
    let groups = fuse(&hits, &thumbs, &state.weights)?;
    let Some(group) = groups.iter().find(|g| g.key == input.key) else {
        return Err(Problem::new(404, "no such result group in this search").into());
    };
    let written =
        store::add_group(&mut tx, &job.case_id, group, &stored, &thumbs, state.kinds.as_ref(), "operator")
            .await?;
    tx.commit().await?;
    Ok(output::json(
        StatusCode::OK,
        &AddToGraphOut {
            entities: written
                .iter()
                .map(|w| WebResultOut { id: &w.entity.id, caption: &w.entity.caption, created: w.created })
                .collect(),
        },
    ))
}

// --- GET /thumbs --------------------------------------------------------------------------------

/// A result thumbnail from the case's copy (06 §5): the browser never contacts the engine's CDN.
/// `media_thumbs` fetched it through the egress route; 404 until it has.
async fn get_thumb(State(state): State<FusionState>, query: QueryParams, headers: HeaderMap) -> Answer {
    let mut v = Validator::new();
    let case_id = v.string(query.param("case_id"), StrRule::required());
    let url = v.string(query.param("url"), StrRule::required().max_length(MAX_KEY));
    v.finish()?;
    let mut tx = begin(&state.db).await?;
    let found = store::case_thumbnails(&mut tx, &case_id, &HashSet::from([url.clone()])).await?.remove(&url);
    let Some(item) = found.filter(|t| t.mime.starts_with("image/") && t.mime != "image/svg+xml") else {
        return Err(Problem::new(404, "no copy of this thumbnail in the case").into());
    };
    let Ok(path) = state.store.path(&item.sha256) else { return Err(Fail::Internal) };
    if !is_file(&path) {
        return Err(Problem::new(404, "the thumbnail's blob is missing").into());
    }
    tx.commit().await?;
    let response = FileResponse {
        path,
        media_type: item.mime,
        filename: None,
        disposition: "inline",
        headers: vec![
            ("Cache-Control", "private, max-age=86400, immutable".to_owned()),
            ("Content-Security-Policy", "default-src 'none'; sandbox".to_owned()),
            ("X-Content-Type-Options", "nosniff".to_owned()),
        ],
    };
    Ok(response.send(&headers).await)
}

fn is_file(path: &std::path::Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}
