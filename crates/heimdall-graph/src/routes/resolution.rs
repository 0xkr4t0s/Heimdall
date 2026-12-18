//! Entity resolution (`api/routes/resolution.py`, GRAPH-003, GRAPH-004): merge suggestions, manual
//! merge, split and undo; and cross-case matches (GRAPH-006).

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use heimdall_http::{IntRule, PathParams, Problem, QueryParams, Validator, problem};
use heimdall_store::Database;
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::graph::{EntityOut, OPERATOR, entity_detail};
use super::input::{Body, MergeIn, SplitIn};
use super::output;
use super::{begin, commit, path_param, require_case};
use crate::crosscase::{self, CrossCaseMatch, MAX_MATCHES};
use crate::error::GraphError;
use crate::models::{Entity, MergeLog};
use crate::{queries, resolution};

/// `EntityRef`.
#[derive(Serialize)]
struct EntityRef<'a> {
    id: &'a str,
    schema: &'a str,
    caption: &'a str,
}

impl<'a> EntityRef<'a> {
    fn of(e: &'a Entity) -> Self {
        Self { id: &e.id, schema: &e.schema, caption: &e.caption }
    }
}

#[derive(Serialize)]
struct SuggestionOut<'a> {
    id: &'a str,
    case_id: &'a str,
    reason: &'a str,
    #[serde(serialize_with = "output::real")]
    score: f32,
    status: &'a str,
    entity_a: EntityRef<'a>,
    entity_b: EntityRef<'a>,
    #[serde(serialize_with = "output::time")]
    created_at: OffsetDateTime,
}

#[derive(Serialize)]
struct Items<T> {
    items: Vec<T>,
}

/// `GET /cases/{case_id}/merge-suggestions`: open suggestions of entities that may be one thing,
/// best first (GRAPH-003).
pub(super) async fn list_merge_suggestions(
    State(db): State<Database>,
    path: PathParams,
    query: QueryParams,
) -> Result<Response, Problem> {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(200).ge(1).le(1000));
    v.finish()?;
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let views = resolution::list_suggestions(&mut tx, &case_id, usize::try_from(limit).unwrap_or(1)).await?;
    commit(tx).await?;
    let items = views
        .iter()
        .map(|view| SuggestionOut {
            id: &view.suggestion.id,
            case_id: &view.suggestion.case_id,
            reason: &view.suggestion.reason,
            score: view.suggestion.score,
            status: &view.suggestion.status,
            entity_a: EntityRef::of(&view.a),
            entity_b: EntityRef::of(&view.b),
            created_at: view.suggestion.created_at,
        })
        .collect();
    Ok(output::json(StatusCode::OK, &Items { items }))
}

async fn decide(db: &Database, path: &PathParams, accept: bool) -> Result<Response, Problem> {
    let case_id = path_param(path, "case_id");
    let suggestion_id = path_param(path, "suggestion_id");
    let mut tx = begin(db).await?;
    resolution::decide_suggestion(&mut tx, &case_id, &suggestion_id, accept, OPERATOR).await?;
    commit(tx).await?;
    Ok(problem::no_content())
}

/// `POST /cases/{case_id}/merge-suggestions/{suggestion_id}/accept`: merge the two entities; the
/// older one is kept.
pub(super) async fn accept_merge_suggestion(
    State(db): State<Database>,
    path: PathParams,
) -> Result<Response, Problem> {
    decide(&db, &path, true).await
}

/// `POST /cases/{case_id}/merge-suggestions/{suggestion_id}/reject`: keep the two apart; neither
/// suggestions nor auto-merge pair them again.
pub(super) async fn reject_merge_suggestion(
    State(db): State<Database>,
    path: PathParams,
) -> Result<Response, Problem> {
    decide(&db, &path, false).await
}

/// `POST /entities/merge`: merge entities into `keep` (GRAPH-004). All statements stay; each merge
/// is logged and can be undone. The schemata must be compatible.
pub(super) async fn merge_entities(State(db): State<Database>, body: Body) -> Result<Response, Problem> {
    let mut v = Validator::new();
    let input = MergeIn::read(&mut v, &body);
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new())) };
    let mut tx = begin(&db).await?;
    let mut kept = queries::get_entity(&mut tx, &input.keep).await?;
    let mut seen = BTreeSet::new();
    for other in &input.merge {
        if seen.insert(other.as_str()) {
            kept = resolution::merge(&mut tx, &kept.id, other, OPERATOR, "merged by the operator", None)
                .await?
                .kept;
        }
    }
    let response = entity_detail(&mut tx, &kept, StatusCode::OK).await?;
    commit(tx).await?;
    Ok(response)
}

/// `POST /entities/{entity_id}/split`: move the chosen statements to a new entity. The originals are
/// retracted and stay on record.
pub(super) async fn split_entity(
    State(db): State<Database>,
    path: PathParams,
    body: Body,
) -> Result<Response, Problem> {
    let entity_id = path_param(&path, "entity_id");
    let mut v = Validator::new();
    let input = SplitIn::read(&mut v, &body);
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new())) };
    let mut tx = begin(&db).await?;
    queries::get_entity(&mut tx, &entity_id).await?;
    let new = resolution::split(&mut tx, &entity_id, &input.statement_ids, OPERATOR).await?;
    commit(tx).await?;
    Ok(output::json(StatusCode::CREATED, &EntityOut::of(&new)))
}

#[derive(Serialize)]
struct MergeOut<'a> {
    id: &'a str,
    case_id: &'a str,
    kept_id: &'a str,
    merged: EntityRef<'a>,
    actor: &'a str,
    reason: &'a str,
    #[serde(serialize_with = "output::time")]
    ts: OffsetDateTime,
    #[serde(serialize_with = "output::opt_time")]
    undone_at: Option<OffsetDateTime>,
}

impl<'a> MergeOut<'a> {
    fn of(log: &'a MergeLog, merged: &'a Entity) -> Self {
        Self {
            id: &log.id,
            case_id: &log.case_id,
            kept_id: &log.kept_id,
            merged: EntityRef::of(merged),
            actor: &log.actor,
            reason: &log.reason,
            ts: log.ts,
            undone_at: log.undone_at,
        }
    }
}

/// `GET /entities/{entity_id}/merges`: the merge log of the entity and everything merged into it,
/// newest first, undone ones included.
pub(super) async fn list_merges(State(db): State<Database>, path: PathParams) -> Result<Response, Problem> {
    let entity_id = path_param(&path, "entity_id");
    let mut tx = begin(&db).await?;
    queries::get_entity(&mut tx, &entity_id).await?;
    let merges = resolution::merges_of(&mut tx, &entity_id).await?;
    commit(tx).await?;
    let items = merges.iter().map(|(log, merged)| MergeOut::of(log, merged)).collect();
    Ok(output::json(StatusCode::OK, &Items { items }))
}

/// `POST /merges/{merge_id}/undo`: the merged entity stands on its own again, exactly as before, and
/// the two are kept apart from then on.
pub(super) async fn undo_merge(State(db): State<Database>, path: PathParams) -> Result<Response, Problem> {
    let merge_id = path_param(&path, "merge_id");
    let mut tx = begin(&db).await?;
    let log = resolution::undo_merge(&mut tx, &merge_id, OPERATOR).await?;
    let merged = queries::get_entity(&mut tx, &log.merged_id).await?;
    commit(tx).await?;
    Ok(output::json(StatusCode::OK, &MergeOut::of(&log, &merged)))
}

#[derive(Serialize)]
struct CrossCaseLink<'a> {
    entity: EntityRef<'a>,
    case_id: &'a str,
    case_title: &'a str,
    reason: &'a str,
}

#[derive(Serialize)]
struct CrossCaseEntity<'a> {
    entity: EntityRef<'a>,
    matches: Vec<CrossCaseLink<'a>>,
}

#[derive(Serialize)]
struct Truncatable<T> {
    items: Vec<T>,
    truncated: bool,
}

/// The titles of the other cases the matches are in (`_links`).
async fn titles(
    conn: &mut PgConnection,
    matches: &[CrossCaseMatch],
) -> Result<BTreeMap<String, String>, Problem> {
    let ids: Vec<String> =
        matches.iter().map(|m| m.other.case_id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let rows = sqlx::query!(r#"SELECT id, title FROM core."case" WHERE id = ANY($1)"#, &ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| Problem::from(GraphError::from(e)))?;
    Ok(rows.into_iter().map(|r| (r.id, r.title)).collect())
}

fn link<'a>(m: &'a CrossCaseMatch, titles: &'a BTreeMap<String, String>) -> CrossCaseLink<'a> {
    CrossCaseLink {
        entity: EntityRef::of(&m.other),
        case_id: &m.other.case_id,
        case_title: titles.get(&m.other.case_id).map_or("", String::as_str),
        reason: m.reason,
    }
}

/// `GET /cases/{case_id}/cross-case-matches`: entities of the case that are also in other cases
/// (GRAPH-006), by caption, each with the matching entities and their cases.
pub(super) async fn list_cross_case_matches(
    State(db): State<Database>,
    path: PathParams,
) -> Result<Response, Problem> {
    let case_id = path_param(&path, "case_id");
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let found = crosscase::cross_case_matches(&mut tx, &case_id, None, MAX_MATCHES).await?;
    let titles = titles(&mut tx, &found.items).await?;
    commit(tx).await?;
    let mut grouped: Vec<CrossCaseEntity<'_>> = Vec::new();
    for m in &found.items {
        let at = match grouped.iter().position(|g| g.entity.id == m.entity.id) {
            Some(i) => i,
            None => {
                grouped.push(CrossCaseEntity { entity: EntityRef::of(&m.entity), matches: Vec::new() });
                grouped.len() - 1
            }
        };
        grouped[at].matches.push(link(m, &titles));
    }
    Ok(output::json(StatusCode::OK, &Truncatable { items: grouped, truncated: found.truncated }))
}

/// `GET /entities/{entity_id}/cross-case-matches`: entities of other cases that are the same thing
/// as this one (or the entity it was merged into), with their cases (GRAPH-006).
pub(super) async fn list_entity_cross_case_matches(
    State(db): State<Database>,
    path: PathParams,
) -> Result<Response, Problem> {
    let entity_id = path_param(&path, "entity_id");
    let mut tx = begin(&db).await?;
    let entity = queries::get_entity(&mut tx, &entity_id).await?;
    let found =
        crosscase::cross_case_matches(&mut tx, &entity.case_id, Some(&entity.id), MAX_MATCHES).await?;
    let titles = titles(&mut tx, &found.items).await?;
    commit(tx).await?;
    let items = found.items.iter().map(|m| link(m, &titles)).collect();
    Ok(output::json(StatusCode::OK, &Truncatable { items, truncated: found.truncated }))
}
