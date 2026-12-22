//! The routes of the shelf (docs/07 §2), mounted by `heimdall-api` under `/api`, behind its operator
//! sign-in layer.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use heimdall_evidence::FilesystemBlobStore;
use heimdall_graph::routes::output;
use heimdall_http::body::RawBody;
use heimdall_http::{PathParams, Problem, QueryParams, StrRule, Validator};
use heimdall_store::Database;
use serde::{Deserialize, Serialize};

use super::add::add_record;
use super::find::{Dataset, Match, datasets, find_for_case, find_for_entity};
use crate::routes::{Answer, min_score, snapshot};
use crate::screen::Subject;

/// Higher than for the sanctions lists: these records seldom have a birth date or a number, so most of what
/// scores less is another person of a similar name.
const DEFAULT_MIN_SCORE: f64 = 0.8;

/// What the routes need.
#[derive(Clone)]
pub struct ReferenceState {
    pub db: Database,
    /// Where the lines copied into a case are kept as evidence.
    pub store: FilesystemBlobStore,
}

pub fn router<S>(state: ReferenceState) -> Router<S> {
    Router::new()
        .route("/entities/{entity_id}/reference", get(entity_reference))
        .route("/cases/{case_id}/reference", get(case_reference))
        .route("/cases/{case_id}/reference/records", post(add_to_case))
        .with_state(state)
}

#[derive(Serialize)]
struct EntityReference {
    entity_id: String,
    /// False for something that is neither a person nor an organisation.
    searched: bool,
    datasets: Vec<Dataset>,
    matches: Vec<Match>,
    total: usize,
    cut_short: bool,
}

/// One person or organisation of a case against the shelf.
async fn entity_reference(
    State(state): State<ReferenceState>,
    path: PathParams,
    query: QueryParams,
) -> Answer {
    let min_score = min_score(&query, DEFAULT_MIN_SCORE)?;
    let entity_id = path.get("entity_id").unwrap_or_default();
    let mut tx = snapshot(&state.db).await?;
    let datasets = datasets(&mut tx).await?;
    let found = find_for_entity(&mut tx, entity_id, min_score).await?;
    tx.commit().await?;
    let searched = found.is_some();
    let (entity_id, search) =
        found.map_or_else(|| (entity_id.to_owned(), Default::default()), |f| (f.entity.id, f.search));
    let out = EntityReference {
        entity_id,
        searched,
        datasets,
        matches: search.matches,
        total: search.total,
        cut_short: search.cut_short,
    };
    Ok(output::json(StatusCode::OK, &out))
}

#[derive(Serialize)]
struct SearchedEntity {
    entity: Subject,
    matches: Vec<Match>,
    total: usize,
    cut_short: bool,
}

#[derive(Serialize)]
struct CaseReference {
    case_id: String,
    datasets: Vec<Dataset>,
    items: Vec<SearchedEntity>,
    searched: usize,
    total: usize,
}

/// The people and organisations of a case that the shelf may hold.
async fn case_reference(State(state): State<ReferenceState>, path: PathParams, query: QueryParams) -> Answer {
    let min_score = min_score(&query, DEFAULT_MIN_SCORE)?;
    let case_id = path.get("case_id").unwrap_or_default().to_owned();
    let mut tx = snapshot(&state.db).await?;
    let datasets = datasets(&mut tx).await?;
    let found = find_for_case(&mut tx, &case_id, min_score).await?;
    tx.commit().await?;
    let found = found.ok_or_else(|| Problem::new(404, "case not found"))?;
    let items = found
        .items
        .into_iter()
        .map(|s| SearchedEntity {
            entity: s.entity,
            matches: s.search.matches,
            total: s.search.total,
            cut_short: s.search.cut_short,
        })
        .collect();
    let out = CaseReference { case_id, datasets, items, searched: found.searched, total: found.total };
    Ok(output::json(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct RecordIn {
    dataset: String,
    record: String,
}

/// Copies a record and its links into the case.
async fn add_to_case(State(state): State<ReferenceState>, path: PathParams, raw: RawBody) -> Answer {
    let case_id = path.get("case_id").unwrap_or_default();
    let mut v = Validator::new();
    let input = v.body::<RecordIn>(&raw);
    if let Some(input) = &input {
        v.check(&["body", "dataset"], StrRule::any().min_length(1).max_length(64).check(&input.dataset));
        v.check(&["body", "record"], StrRule::any().min_length(1).max_length(255).check(&input.record));
    }
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new()).into()) };
    let mut tx = state.db.begin().await?;
    let added = add_record(&mut tx, &state.store, case_id, &input.dataset, &input.record).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::CREATED, &added))
}
