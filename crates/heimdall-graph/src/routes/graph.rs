//! Entities with their statements, operator statements and the graph view (`api/routes/graph.py`,
//! GRAPH-002, GRAPH-005).

use std::collections::{BTreeMap, HashMap};

use axum::extract::State;
use axum::http::StatusCode;
use heimdall_ftm::Props;
use heimdall_http::{IntRule, PathParams, Problem, QueryParams, StrRule, Validator};
use heimdall_store::Database;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::input::{Body, EntityIn, EntityPatch, datetime};
use super::output::{self, Pairs};
use super::{Answer, begin, commit, path_param, require_case};
use crate::imports::{self, Origin};
use crate::models::{Edge, Entity, Statement};
use crate::queries::{self, GraphFilter, MAX_DEPTH, MAX_NODES};
use crate::service::{self, Source, WriteOptions};

/// The operator's audit actor and statements (03 §6: confidence 1.0).
pub(super) const OPERATOR: &str = "operator";

/// `EntityOut`.
#[derive(Serialize)]
pub(super) struct EntityOut<'a> {
    id: &'a str,
    case_id: &'a str,
    schema: &'a str,
    caption: &'a str,
    fingerprint: Option<&'a str>,
    merged_into: Option<&'a str>,
    #[serde(serialize_with = "output::time")]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "output::time")]
    updated_at: OffsetDateTime,
}

impl<'a> EntityOut<'a> {
    pub(super) fn of(e: &'a Entity) -> Self {
        Self {
            id: &e.id,
            case_id: &e.case_id,
            schema: &e.schema,
            caption: &e.caption,
            fingerprint: e.fingerprint.as_deref(),
            merged_into: e.merged_into.as_deref(),
            created_at: e.created_at,
            updated_at: e.updated_at,
        }
    }
}

/// `StatementOut`.
#[derive(Serialize)]
struct StatementOut<'a> {
    id: i64,
    entity_id: &'a str,
    prop: &'a str,
    prop_type: &'a str,
    value: &'a str,
    origin: &'a str,
    adapter: Option<&'a str>,
    run_id: Option<&'a str>,
    evidence_sha256: Option<&'a str>,
    #[serde(serialize_with = "output::real")]
    confidence: f32,
    #[serde(serialize_with = "output::time")]
    observed_at: OffsetDateTime,
    #[serde(serialize_with = "output::time")]
    first_seen: OffsetDateTime,
    #[serde(serialize_with = "output::time")]
    last_seen: OffsetDateTime,
    ai_status: Option<&'a str>,
    #[serde(serialize_with = "output::opt_jsonb")]
    ai_meta: Option<Value>,
    #[serde(serialize_with = "output::opt_time")]
    retracted_at: Option<OffsetDateTime>,
    /// The imports that state it, each with the place in its file (GRAPH-010). Only on what came from
    /// one.
    #[serde(skip_serializing_if = "Option::is_none")]
    imports: Option<&'a [Origin]>,
}

impl<'a> StatementOut<'a> {
    fn of(st: &'a Statement, origins: &'a HashMap<i64, Vec<Origin>>) -> Self {
        Self {
            id: st.id,
            entity_id: &st.entity_id,
            prop: &st.prop,
            prop_type: &st.prop_type,
            value: &st.value,
            origin: &st.origin,
            adapter: st.adapter.as_deref(),
            run_id: st.run_id.as_deref(),
            evidence_sha256: st.evidence_sha256.as_deref(),
            confidence: st.confidence,
            observed_at: st.observed_at,
            first_seen: st.first_seen,
            last_seen: st.last_seen,
            ai_status: st.ai_status.as_deref(),
            ai_meta: st.ai_meta.clone(),
            retracted_at: st.retracted_at,
            imports: origins.get(&st.id).map(Vec::as_slice),
        }
    }
}

/// `EntityDetail`: a merged-away entity shows only its own statements and names its root in
/// `merged_into`; the root shows the statements of everything merged into it.
#[derive(Serialize)]
struct EntityDetail<'a> {
    #[serde(flatten)]
    entity: EntityOut<'a>,
    properties: Pairs<'a, Vec<&'a str>>,
    statements: Vec<StatementOut<'a>>,
}

/// The entity with its live statements (`entity_detail`), as a response.
pub(super) async fn entity_detail(conn: &mut PgConnection, entity: &Entity, status: StatusCode) -> Answer {
    let statements = queries::statements_of(conn, &entity.id, false).await?;
    let ids: Vec<i64> = statements.iter().map(|st| st.id).collect();
    let origins = imports::origins(conn, &ids).await?;
    let mut properties: Vec<(String, Vec<&str>)> = Vec::new();
    for st in &statements {
        if !matches!(st.ai_status.as_deref(), None | Some("accepted")) {
            continue;
        }
        let at = match properties.iter().position(|(p, _)| *p == st.prop) {
            Some(i) => i,
            None => {
                properties.push((st.prop.clone(), Vec::new()));
                properties.len() - 1
            }
        };
        if !properties[at].1.contains(&st.value.as_str()) {
            properties[at].1.push(&st.value);
        }
    }
    let body = EntityDetail {
        entity: EntityOut::of(entity),
        properties: Pairs(&properties),
        statements: statements.iter().map(|st| StatementOut::of(st, &origins)).collect(),
    };
    Ok(output::json(status, &body))
}

fn props_of(pairs: &[(String, Vec<String>)]) -> Props {
    pairs.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

#[derive(Serialize)]
struct EntityPage<'a> {
    items: Vec<EntityOut<'a>>,
    next_cursor: Option<&'a str>,
}

/// `GET /cases/{case_id}/entities`.
pub(super) async fn list_entities(
    State(db): State<Database>,
    path: PathParams,
    query: QueryParams,
) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let schema = v.opt_strings(query.params("schema"));
    let q = v.opt_string(query.param("q"), StrRule::any().max_length(200));
    let limit = v.int(query.param("limit"), IntRule::with_default(200).ge(1).le(1000));
    v.finish()?;
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let entities = queries::list_entities(
        &mut tx,
        &case_id,
        schema.as_deref(),
        q.as_deref(),
        usize::try_from(limit).unwrap_or(1),
    )
    .await?;
    commit(tx).await?;
    Ok(output::json(
        StatusCode::OK,
        &EntityPage { items: entities.iter().map(EntityOut::of).collect(), next_cursor: None },
    ))
}

/// `POST /cases/{case_id}/entities`: operator-entered statements (confidence 1.0). An entity with a
/// strong identifier that already exists in the case gets the statements added rather than a
/// duplicate, and entity resolution runs (GRAPH-003): the answer is the entity carrying the
/// statements, which may be an older one.
pub(super) async fn create_entity(State(db): State<Database>, path: PathParams, body: Body) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let input = EntityIn::read(&mut v, &body);
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new()).into()) };
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let written = service::write_entity(
        &mut tx,
        &case_id,
        &input.schema,
        &props_of(&input.properties),
        &Source::operator(),
        WriteOptions::default(),
    )
    .await?;
    let response = entity_detail(&mut tx, &written.entity, StatusCode::CREATED).await?;
    commit(tx).await?;
    Ok(response)
}

async fn show_entity(db: &Database, entity_id: &str) -> Answer {
    let mut tx = begin(db).await?;
    let entity = queries::get_entity(&mut tx, entity_id).await?;
    let response = entity_detail(&mut tx, &entity, StatusCode::OK).await?;
    commit(tx).await?;
    Ok(response)
}

/// `GET /entities/{entity_id}`.
pub(super) async fn get_entity(State(db): State<Database>, path: PathParams) -> Answer {
    show_entity(&db, &path_param(&path, "entity_id")).await
}

/// `GET /entities/merge`: the entity route with `merge` as the id.
pub(super) async fn get_entity_named_merge(State(db): State<Database>) -> Answer {
    show_entity(&db, "merge").await
}

async fn patch_entity(db: &Database, entity_id: &str, body: &Body) -> Answer {
    let mut v = Validator::new();
    let input = EntityPatch::read(&mut v, body);
    v.finish()?;
    let Some(input) = input else { return Err(Problem::invalid(Vec::new()).into()) };
    let mut tx = begin(db).await?;
    let entity = queries::get_entity(&mut tx, entity_id).await?;
    if input.add.iter().any(|(_, values)| !values.is_empty()) {
        let opts = WriteOptions { entity_id: Some(entity.id.clone()), ..WriteOptions::default() };
        service::write_entity(
            &mut tx,
            &entity.case_id,
            &entity.schema,
            &props_of(&input.add),
            &Source::operator(),
            opts,
        )
        .await?;
    }
    for statement_id in input.retract {
        service::retract_statement(&mut tx, statement_id, OPERATOR, Some(&entity.id)).await?;
    }
    let root = service::root_of(&mut tx, entity_id).await?;
    let shown = queries::get_entity(&mut tx, &root).await?;
    let response = entity_detail(&mut tx, &shown, StatusCode::OK).await?;
    commit(tx).await?;
    Ok(response)
}

/// `PATCH /entities/{entity_id}`: add operator statements and retract statements (any origin,
/// including statements of entities merged into this one). Retracted statements stay on record
/// with their provenance. On a merged entity, added statements go to the entity it was merged into.
pub(super) async fn update_entity(State(db): State<Database>, path: PathParams, body: Body) -> Answer {
    patch_entity(&db, &path_param(&path, "entity_id"), &body).await
}

/// `PATCH /entities/merge`: the entity route with `merge` as the id.
pub(super) async fn update_entity_named_merge(State(db): State<Database>, body: Body) -> Answer {
    patch_entity(&db, "merge", &body).await
}

#[derive(Serialize)]
struct GraphNode<'a> {
    #[serde(flatten)]
    entity: EntityOut<'a>,
    depth: i64,
}

#[derive(Serialize)]
struct GraphEdge<'a> {
    source_id: &'a str,
    target_id: &'a str,
    rel_entity_id: Option<&'a str>,
    schema: &'a str,
    prop: Option<&'a str>,
    directed: bool,
}

impl<'a> GraphEdge<'a> {
    fn of(e: &'a Edge) -> Self {
        Self {
            source_id: &e.source_id,
            target_id: &e.target_id,
            rel_entity_id: e.rel_entity_id.as_deref(),
            schema: &e.schema,
            prop: e.prop.as_deref(),
            directed: e.directed,
        }
    }
}

#[derive(Serialize)]
struct GraphOut<'a> {
    nodes: Vec<GraphNode<'a>>,
    edges: Vec<GraphEdge<'a>>,
    truncated: bool,
}

/// `GET /cases/{case_id}/graph`: the neighbourhood of `root` (entities within `depth` hops, nearest
/// first, and the edges between them), or without `root` the case's entities, newest change
/// first, at depth 0. `source` and `since` keep the entities, and the edges, that have a statement
/// from those sources seen since then; the root always stays.
pub(super) async fn get_graph(State(db): State<Database>, path: PathParams, query: QueryParams) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let root = v.opt_string(query.param("root"), StrRule::any().max_length(80));
    let depth = v.int(query.param("depth"), IntRule::with_default(1).ge(0).le(MAX_DEPTH));
    let schema = v.opt_strings(query.params("schema"));
    let source = sources(&mut v, &query);
    let since = match query.get("since") {
        Some(text) => v.check(&["query", "since"], datetime(text)),
        None => None,
    };
    let limit = v.int(query.param("limit"), IntRule::with_default(500).ge(1).le(MAX_NODES));
    v.finish()?;
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let flt = GraphFilter { sources: source.unwrap_or_default(), since };
    let hood = match root {
        None => queries::case_graph(&mut tx, &case_id, schema.as_deref(), limit, &flt).await?,
        Some(root) => {
            queries::neighbourhood(&mut tx, &case_id, &root, depth, schema.as_deref(), limit, &flt).await?
        }
    };
    commit(tx).await?;
    let body = GraphOut {
        nodes: hood
            .nodes
            .iter()
            .map(|n| GraphNode { entity: EntityOut::of(&n.entity), depth: n.depth })
            .collect(),
        edges: hood.edges.iter().map(GraphEdge::of).collect(),
        truncated: hood.truncated,
    };
    Ok(output::json(StatusCode::OK, &body))
}

/// `source`: `list[str]` of at most 50 values of at most 80 characters each.
fn sources(v: &mut Validator, query: &QueryParams) -> Option<Vec<String>> {
    let raw = query.params("source").raw;
    if raw.is_empty() {
        return None;
    }
    if raw.len() > 50 {
        v.check::<()>(
            &["query", "source"],
            Err(format!("List should have at most 50 items after validation, not {}", raw.len())),
        );
        return None;
    }
    let rule = StrRule::any().max_length(80);
    let mut ok = true;
    for (i, text) in raw.iter().enumerate() {
        if let Err(msg) = rule.check(text) {
            v.error(vec!["query".into(), "source".into(), i.into()], msg);
            ok = false;
        }
    }
    ok.then(|| raw.iter().map(|s| (*s).to_owned()).collect())
}

#[derive(Serialize)]
struct GraphFacets<'a> {
    schemata: &'a BTreeMap<String, i64>,
    sources: &'a BTreeMap<String, i64>,
    #[serde(serialize_with = "output::opt_time")]
    seen_from: Option<OffsetDateTime>,
    #[serde(serialize_with = "output::opt_time")]
    seen_to: Option<OffsetDateTime>,
}

/// `GET /cases/{case_id}/graph/facets`: what the graph view's filters can pick from (GRAPH-005).
pub(super) async fn get_graph_facets(State(db): State<Database>, path: PathParams) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let f = queries::facets(&mut tx, &case_id).await?;
    commit(tx).await?;
    let body = GraphFacets {
        schemata: &f.schemata,
        sources: &f.sources,
        seen_from: f.seen_from,
        seen_to: f.seen_to,
    };
    Ok(output::json(StatusCode::OK, &body))
}
