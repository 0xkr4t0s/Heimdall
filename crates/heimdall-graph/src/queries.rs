//! Reads over the statement store (03 §4, GRAPH-002, GRAPH-005), ported from
//! `heimdall/graph/queries.py`: entity lists, an entity with its statements, value pivots,
//! neighbourhoods and the graph view's filters. Merged-away entities (GRAPH-003/004) are left out of
//! lists, pivots and neighbourhoods; their statements show on the entity they were merged into.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_ftm::pivot_forms;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::edges::edge_schemata;
use crate::error::{GraphError, Result};
use crate::models::{Edge, Entity, Statement};
use crate::service::{cluster_of, entities_by_id, get_entity_row, roots_of};

pub const MAX_DEPTH: i64 = 3;
pub const MAX_NODES: i64 = 2000;

fn non_empty(list: Option<&[String]>) -> Option<&[String]> {
    list.filter(|l| !l.is_empty())
}

fn limit_i64(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// A case's entities, newest change first. `q` matches the caption, case-insensitively. Entities
/// known only from AI proposals (none accepted yet) aren't listed; the proposals queue shows them.
pub async fn list_entities(
    conn: &mut PgConnection,
    case_id: &str,
    schemata: Option<&[String]>,
    q: Option<&str>,
    limit: usize,
) -> Result<Vec<Entity>> {
    let pattern = q
        .filter(|q| !q.is_empty())
        .map(|q| format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
    Ok(sqlx::query_as!(
        Entity,
        r#"SELECT e.id, e.case_id, e.schema, e.base_schema, e.caption, e.fingerprint, e.merged_into,
                  e.created_at, e.updated_at
           FROM graph.entity e
           WHERE e.case_id = $1 AND e.merged_into IS NULL
             AND EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL
                         AND (st.ai_status IS NULL OR st.ai_status = 'accepted'))
             AND ($2::varchar[] IS NULL OR e.schema = ANY($2::varchar[]))
             AND ($3::text IS NULL OR e.caption ILIKE $3 ESCAPE '\')
           ORDER BY e.updated_at DESC, e.id LIMIT $4"#,
        case_id,
        non_empty(schemata) as Option<&[String]>,
        pattern,
        limit_i64(limit),
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// How many entities [`list_entities`] would list without a limit.
pub async fn count_entities(conn: &mut PgConnection, case_id: &str) -> Result<i64> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM graph.entity e
           WHERE e.case_id = $1 AND e.merged_into IS NULL
             AND EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL
                         AND (st.ai_status IS NULL OR st.ai_status = 'accepted'))"#,
        case_id,
    )
    .fetch_one(&mut *conn)
    .await?)
}

pub async fn get_entity(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    get_entity_row(conn, entity_id).await?.ok_or_else(|| GraphError::new(404, "entity not found"))
}

/// Every statement of the entity and of the entities merged into it, with provenance, AI proposals
/// included (the caller shows their status); retracted ones only on request. By property, then id.
pub async fn statements_of(
    conn: &mut PgConnection,
    entity_id: &str,
    include_retracted: bool,
) -> Result<Vec<Statement>> {
    let members = cluster_of(conn, entity_id).await?;
    Ok(sqlx::query_as!(
        Statement,
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, run_id, \
         evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, ai_meta, retracted_at \
         FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND ($2 OR retracted_at IS NULL) \
         ORDER BY prop, id",
        &members as &[String],
        include_retracted,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// An entity holding a searched value.
#[derive(Debug, Clone, PartialEq)]
pub struct PivotHit {
    pub entity: Entity,
    pub prop: String,
    pub value: String,
}

/// Entities holding `value` in any pivotable property ("all entities with this email"), in one
/// case or across cases. The value is matched in each normal form it can take (03 §3). A value held
/// by a merged entity is reported on the entity it was merged into.
pub async fn find_by_value(
    conn: &mut PgConnection,
    value: &str,
    case_id: Option<&str>,
    limit: usize,
) -> Result<Vec<PivotHit>> {
    let forms = pivot_forms(value);
    if forms.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query!(
        "SELECT DISTINCT entity_id, prop, value FROM graph.statement \
         WHERE value_norm = ANY($1::text[]) AND retracted_at IS NULL \
           AND (ai_status IS NULL OR ai_status = 'accepted') AND ($2::varchar IS NULL OR case_id = $2) \
         LIMIT $3",
        &forms,
        case_id,
        limit_i64(limit),
    )
    .fetch_all(&mut *conn)
    .await?;
    let roots = roots_of(conn, rows.iter().map(|r| r.entity_id.clone())).await?;
    let wanted: Vec<String> = roots.values().cloned().collect::<BTreeSet<_>>().into_iter().collect();
    let entities: HashMap<String, Entity> =
        entities_by_id(conn, &wanted).await?.into_iter().map(|e| (e.id.clone(), e)).collect();
    let mut hits: Vec<PivotHit> = Vec::new();
    for row in rows {
        let Some(root) = entities.get(&roots[&row.entity_id]) else { continue };
        if !hits.iter().any(|h| h.entity.id == root.id && h.prop == row.prop && h.value == row.value) {
            hits.push(PivotHit { entity: root.clone(), prop: row.prop, value: row.value });
        }
    }
    Ok(hits)
}

/// The graph view's source and time filters (GRAPH-005). An entity passes when at least one of its
/// live statements (AI proposals left out) came from one of `sources` (an adapter name, or the
/// origin `operator`/`ai`) and was last seen at or after `since`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GraphFilter {
    pub sources: Vec<String>,
    pub since: Option<OffsetDateTime>,
}

impl GraphFilter {
    pub fn active(&self) -> bool {
        !self.sources.is_empty() || self.since.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub entity: Entity,
    pub depth: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Neighbourhood {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub truncated: bool,
}

async fn edges_between(
    conn: &mut PgConnection,
    case_id: &str,
    ids: &[String],
    flt: &GraphFilter,
) -> Result<Vec<Edge>> {
    Ok(sqlx::query_as!(
        Edge,
        r#"SELECT ed.id, ed.case_id, ed.entity_id, ed.source_id, ed.target_id, ed.rel_entity_id, ed.schema, ed.prop,
                  ed.directed
           FROM graph.edge ed
           WHERE ed.case_id = $1 AND ed.source_id = ANY($2::varchar[]) AND ed.target_id = ANY($2::varchar[])
             AND (NOT $3 OR EXISTS (
               SELECT 1 FROM graph.statement st WHERE st.entity_id = ed.entity_id AND st.retracted_at IS NULL
                 AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
                 AND (cardinality($4::varchar[]) = 0 OR st.adapter = ANY($4::varchar[]) OR st.origin = ANY($4::varchar[]))
                 AND ($5::timestamptz IS NULL OR st.last_seen >= $5)))
           ORDER BY ed.id"#,
        case_id,
        ids,
        flt.active(),
        &flt.sources,
        flt.since,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// Entities within `depth` hops of `root_id` (edges walked in both directions), and the edges
/// between them. `schemata` and `flt` limit which entities the walk may reach and which edges it
/// may walk; the root always counts. At most `limit` nodes, nearest first; `truncated` says some
/// were left out.
pub async fn neighbourhood(
    conn: &mut PgConnection,
    case_id: &str,
    root_id: &str,
    depth: i64,
    schemata: Option<&[String]>,
    limit: i64,
    flt: &GraphFilter,
) -> Result<Neighbourhood> {
    match get_entity_row(conn, root_id).await? {
        Some(root) if root.case_id == case_id && root.merged_into.is_none() => {}
        _ => return Err(GraphError::new(404, "entity not found")),
    }
    let depth = i32::try_from(depth.clamp(0, MAX_DEPTH)).unwrap_or(0);
    let limit = limit.clamp(1, MAX_NODES);
    let walk_limit = i32::try_from(limit + 1).unwrap_or(i32::MAX);
    let schemata: Vec<String> = schemata.map(<[String]>::to_vec).unwrap_or_default();
    // `$6` short-cuts the source/time test when no filter is set; with one, both the entities the
    // walk reaches and the entities whose statements made the edges it walks along must pass it.
    let rows = sqlx::query!(
        r#"WITH RECURSIVE walk(id, depth) AS (
               SELECT CAST($1 AS varchar), 0
             UNION
               SELECT n.id, w.depth + 1
               FROM walk w
               JOIN graph.edge e ON e.case_id = $2 AND (e.source_id = w.id OR e.target_id = w.id)
                AND (NOT $6 OR EXISTS (
                   SELECT 1 FROM graph.statement st
                   WHERE st.entity_id = e.entity_id
                     AND st.retracted_at IS NULL
                     AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
                     AND (cardinality($7::varchar[]) = 0 OR st.adapter = ANY($7::varchar[]) OR st.origin = ANY($7::varchar[]))
                     AND (CAST($8 AS timestamptz) IS NULL OR st.last_seen >= $8)
                ))
               JOIN graph.entity n
                 ON n.id = CASE WHEN e.source_id = w.id THEN e.target_id ELSE e.source_id END
                AND n.case_id = $2
                AND n.merged_into IS NULL
                AND (cardinality($3::varchar[]) = 0 OR n.schema = ANY($3::varchar[]))
                AND (EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = n.id AND st.retracted_at IS NULL)
                  OR NOT graph.emptied_by_undo(n.id))
                AND (NOT $6 OR EXISTS (
                   SELECT 1 FROM graph.statement st
                   WHERE st.entity_id = n.id
                     AND st.retracted_at IS NULL
                     AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
                     AND (cardinality($7::varchar[]) = 0 OR st.adapter = ANY($7::varchar[]) OR st.origin = ANY($7::varchar[]))
                     AND (CAST($8 AS timestamptz) IS NULL OR st.last_seen >= $8)
                ))
               WHERE w.depth < $4::int4
           )
           SELECT id AS "id!", min(depth) AS "depth!" FROM walk GROUP BY id ORDER BY min(depth), id LIMIT $5::int4"#,
        root_id,
        case_id,
        &schemata,
        depth,
        walk_limit,
        flt.active(),
        &flt.sources,
        flt.since,
    )
    .fetch_all(&mut *conn)
    .await?;
    let cap = usize::try_from(limit).unwrap_or(usize::MAX);
    let truncated = rows.len() > cap;
    let depths: BTreeMap<String, i64> =
        rows.into_iter().take(cap).map(|r| (r.id, i64::from(r.depth))).collect();
    let ids: Vec<String> = depths.keys().cloned().collect();
    let mut nodes: Vec<Node> = entities_by_id(conn, &ids)
        .await?
        .into_iter()
        .map(|e| Node { depth: depths[&e.id], entity: e })
        .collect();
    nodes.sort_by(|a, b| (a.depth, &a.entity.id).cmp(&(b.depth, &b.entity.id)));
    let edges = edges_between(conn, case_id, &ids, flt).await?;
    Ok(Neighbourhood { nodes, edges, truncated })
}

/// The case's graph without a root, for the graph view's first look: its entities (interval
/// entities aside, they are the edges; those an undone import leaves empty too), newest change first,
/// at depth 0, and the edges between them.
pub async fn case_graph(
    conn: &mut PgConnection,
    case_id: &str,
    schemata: Option<&[String]>,
    limit: i64,
    flt: &GraphFilter,
) -> Result<Neighbourhood> {
    let limit = limit.clamp(1, MAX_NODES);
    let rows = sqlx::query_as!(
        Entity,
        r#"SELECT e.id, e.case_id, e.schema, e.base_schema, e.caption, e.fingerprint, e.merged_into,
                  e.created_at, e.updated_at
           FROM graph.entity e
           WHERE e.case_id = $1 AND e.merged_into IS NULL AND NOT (e.schema = ANY($2::varchar[]))
             AND (EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL)
                  OR NOT graph.emptied_by_undo(e.id))
             AND (NOT $3 OR EXISTS (
               SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL
                 AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
                 AND (cardinality($4::varchar[]) = 0 OR st.adapter = ANY($4::varchar[]) OR st.origin = ANY($4::varchar[]))
                 AND ($5::timestamptz IS NULL OR st.last_seen >= $5)))
             AND ($6::varchar[] IS NULL OR e.schema = ANY($6::varchar[]))
           ORDER BY e.updated_at DESC, e.id LIMIT $7"#,
        case_id,
        &edge_schemata(),
        flt.active(),
        &flt.sources,
        flt.since,
        non_empty(schemata) as Option<&[String]>,
        limit + 1,
    )
    .fetch_all(&mut *conn)
    .await?;
    let cap = usize::try_from(limit).unwrap_or(usize::MAX);
    let truncated = rows.len() > cap;
    let entities: Vec<Entity> = rows.into_iter().take(cap).collect();
    let ids: Vec<String> = entities.iter().map(|e| e.id.clone()).collect();
    let edges = edges_between(conn, case_id, &ids, flt).await?;
    Ok(Neighbourhood {
        nodes: entities.into_iter().map(|e| Node { entity: e, depth: 0 }).collect(),
        edges,
        truncated,
    })
}

/// What the graph view's filters can choose from: entity counts by schema and by source, and when
/// the case's statements were seen first and last.
#[derive(Debug, Clone, PartialEq)]
pub struct Facets {
    pub schemata: BTreeMap<String, i64>,
    pub sources: BTreeMap<String, i64>,
    pub seen_from: Option<OffsetDateTime>,
    pub seen_to: Option<OffsetDateTime>,
}

pub async fn facets(conn: &mut PgConnection, case_id: &str) -> Result<Facets> {
    let edge = edge_schemata();
    let schemata = sqlx::query!(
        r#"SELECT e.schema, count(*) AS "n!" FROM graph.entity e
           WHERE e.case_id = $1 AND e.merged_into IS NULL AND NOT (e.schema = ANY($2::varchar[]))
             AND (EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL)
                  OR NOT graph.emptied_by_undo(e.id))
           GROUP BY e.schema"#,
        case_id,
        &edge,
    )
    .fetch_all(&mut *conn)
    .await?;
    let sources = sqlx::query!(
        r#"SELECT coalesce(st.adapter, st.origin) AS "source!", count(DISTINCT st.entity_id) AS "n!"
           FROM graph.statement st
           WHERE st.case_id = $1 AND st.retracted_at IS NULL AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
             AND st.entity_id IN (SELECT e.id FROM graph.entity e WHERE e.case_id = $1 AND e.merged_into IS NULL
                                  AND NOT (e.schema = ANY($2::varchar[])))
           GROUP BY coalesce(st.adapter, st.origin)"#,
        case_id,
        &edge,
    )
    .fetch_all(&mut *conn)
    .await?;
    let seen = sqlx::query!(
        r#"SELECT min(st.last_seen) AS seen_from, max(st.last_seen) AS seen_to
           FROM graph.statement st
           WHERE st.case_id = $1 AND st.retracted_at IS NULL AND (st.ai_status IS NULL OR st.ai_status = 'accepted')
             AND st.entity_id IN (SELECT e.id FROM graph.entity e WHERE e.case_id = $1 AND e.merged_into IS NULL
                                  AND NOT (e.schema = ANY($2::varchar[])))"#,
        case_id,
        &edge,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Facets {
        schemata: schemata.into_iter().map(|r| (r.schema, r.n)).collect(),
        sources: sources.into_iter().map(|r| (r.source, r.n)).collect(),
        seen_from: seen.seen_from,
        seen_to: seen.seen_to,
    })
}
