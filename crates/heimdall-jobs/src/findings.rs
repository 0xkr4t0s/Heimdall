//! `ctx.read_case` for `ai` adapters (AI-003, AI-004; ADR-0026): a case's current findings, read
//! the way the graph view reads them, so a summary or a suggestion only ever sees what the
//! operator sees. AI proposals and retracted values are left out (AI-001); merged entities show on
//! the entity they were merged into (GRAPH-004). Port of `jobs/findings.py`.

use std::collections::{BTreeMap, HashMap};

use heimdall_adapter_sdk::context::{FindingEntity, FindingNote, FindingStatement, PivotOption};
use heimdall_adapter_sdk::pystr;
use heimdall_adapter_sdk::{CaseFindings, ReadCase, Registry};
use heimdall_core::AdapterError;
use heimdall_graph::models::{Entity, Statement};
use heimdall_graph::queries::{count_entities, list_entities};
use heimdall_graph::routes::output::pydantic_time;
use heimdall_graph::service::roots_of;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::adapter_state::AdapterState;
use crate::pivots::{PIVOT_TYPES, pivots_for};
use crate::pyval::{canonical, py_eq};

/// Characters of one value; longer values are cut.
pub const MAX_VALUE: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum FindingsError {
    /// What the adapter is told (`InvalidInput("case not found")`).
    #[error(transparent)]
    Adapter(AdapterError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Graph(#[from] heimdall_graph::GraphError),
}

struct CaseRow {
    title: String,
    description: String,
    noisy_actions: bool,
}

fn count(n: i64) -> usize {
    usize::try_from(n).unwrap_or(0)
}

pub async fn read_case(
    conn: &mut PgConnection,
    registry: &Registry,
    case_id: &str,
    options: ReadCase,
) -> Result<CaseFindings, FindingsError> {
    let case = sqlx::query_as!(
        CaseRow,
        r#"SELECT title, description, noisy_actions FROM core."case" WHERE id = $1"#,
        case_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| FindingsError::Adapter(AdapterError::invalid_input("case not found")))?;
    let entities = list_entities(&mut *conn, case_id, None, None, count(options.max_entities)).await?;
    let mut total = i64::try_from(entities.len()).unwrap_or(i64::MAX);
    if total == options.max_entities {
        total = count_entities(&mut *conn, case_id).await?;
    }
    let ids: Vec<String> = entities.iter().map(|e| e.id.clone()).collect();
    let kept_by_root = cluster_statements(&mut *conn, &ids, options.max_statements, &[]).await?;
    let mut found = Vec::new();
    let mut targets: Vec<String> = Vec::new();
    for entity in &entities {
        let (kept, total_live) = kept_by_root.get(&entity.id).cloned().unwrap_or_default();
        targets.extend(kept.iter().filter(|st| st.prop_type == "entity").map(|st| st.value.clone()));
        found.push(FindingEntity {
            id: entity.id.clone(),
            entity_schema: entity.schema.clone(),
            caption: entity.caption.clone(),
            statements: kept
                .iter()
                .map(|st| FindingStatement {
                    id: st.id,
                    prop: st.prop.clone(),
                    prop_type: st.prop_type.clone(),
                    value: pystr::prefix(&st.value, MAX_VALUE).to_owned(),
                    target_caption: None,
                    origin: st.origin.clone(),
                    adapter: st.adapter.clone(),
                    evidence_sha256: st.evidence_sha256.clone(),
                    quote: if st.origin == "ai" {
                        st.ai_meta
                            .as_ref()
                            .and_then(|m| m.get("quote"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    } else {
                        None
                    },
                    last_seen: st.last_seen,
                })
                .collect(),
            statements_total: total_live,
        });
    }
    let captions = captions(&mut *conn, &targets).await?;
    for fe in &mut found {
        for st in &mut fe.statements {
            if st.prop_type == "entity" {
                st.target_caption = captions.get(&st.value).cloned();
            }
        }
    }
    let notes = sqlx::query!(
        r#"SELECT id, entity_id, body_md, updated_at FROM core.note
           WHERE case_id = $1 AND length(trim(body_md)) > 0
           ORDER BY updated_at DESC, id LIMIT $2"#,
        case_id,
        options.max_notes.max(0),
    )
    .fetch_all(&mut *conn)
    .await?;
    let notes_total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM core.note WHERE case_id = $1 AND length(trim(body_md)) > 0"#,
        case_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let pivots = if options.pivots {
        pivot_options(&mut *conn, registry, case_id, case.noisy_actions, &entities).await?
    } else {
        Vec::new()
    };
    let note_chars = count(options.note_chars);
    Ok(CaseFindings {
        case_id: case_id.to_owned(),
        title: case.title,
        brief: case.description,
        entities: found,
        entities_total: total,
        notes: notes
            .into_iter()
            .map(|n| {
                let text = pystr::strip(&n.body_md);
                FindingNote {
                    id: n.id,
                    entity_id: n.entity_id,
                    text: pystr::prefix(text, note_chars).to_owned(),
                    truncated: pystr::len(text) > note_chars,
                    updated_at: n.updated_at,
                }
            })
            .collect(),
        notes_total,
        pivots,
    })
}

/// Root → (its top `limit` live statements, links first and then newest, plus every live one of
/// `types`; how many live statements it has). One query for all roots: each root's cluster (the
/// entity and everything merged into it, GRAPH-004) and its live statements (AI-001).
pub async fn cluster_statements(
    conn: &mut PgConnection,
    roots: &[String],
    limit: i64,
    types: &[&str],
) -> Result<HashMap<String, (Vec<Statement>, i64)>, sqlx::Error> {
    if roots.is_empty() {
        return Ok(HashMap::new());
    }
    let types: Vec<String> = types.iter().map(|t| (*t).to_owned()).collect();
    let rows = sqlx::query!(
        r#"WITH RECURSIVE down(root, id) AS (
               SELECT r, r FROM unnest(CAST($1 AS varchar[])) AS r
             UNION
               SELECT down.root, e.id FROM graph.entity e JOIN down ON e.merged_into = down.id
           ),
           ranked AS (
               SELECT s.id, down.root,
                      row_number() OVER (
                          PARTITION BY down.root
                          ORDER BY (s.prop_type <> 'entity'), s.last_seen DESC, s.prop, s.id
                      ) AS rn,
                      count(*) OVER (PARTITION BY down.root) AS total,
                      s.prop_type
               FROM graph.statement s JOIN down ON s.entity_id = down.id
               WHERE s.retracted_at IS NULL AND (s.ai_status IS NULL OR s.ai_status = 'accepted')
           )
           SELECT id AS "id!", root AS "root!", total AS "total!" FROM ranked
           WHERE rn <= $2 OR prop_type = ANY(CAST($3 AS varchar[]))"#,
        roots,
        limit,
        &types,
    )
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let by_id: HashMap<i64, Statement> = sqlx::query_as!(
        Statement,
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, run_id, \
         evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, ai_meta, retracted_at \
         FROM graph.statement WHERE id = ANY($1)",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|st| (st.id, st))
    .collect();
    let mut out: HashMap<String, (Vec<Statement>, i64)> = HashMap::new();
    for r in rows {
        let Some(st) = by_id.get(&r.id) else { continue };
        let entry = out.entry(r.root).or_default();
        entry.0.push(st.clone());
        entry.1 = r.total;
    }
    for (stmts, _) in out.values_mut() {
        stmts.sort_by(|a, b| {
            (a.prop_type != "entity")
                .cmp(&(b.prop_type != "entity"))
                .then(b.last_seen.cmp(&a.last_seen))
                .then(a.prop.cmp(&b.prop))
                .then(a.id.cmp(&b.id))
        });
    }
    Ok(out)
}

/// Entity ID → the caption of the entity it resolves to (a merged one shows its root).
async fn captions(
    conn: &mut PgConnection,
    ids: &[String],
) -> Result<BTreeMap<String, String>, FindingsError> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let roots = roots_of(&mut *conn, ids.iter().cloned()).await?;
    let wanted: Vec<String> = roots.values().cloned().collect();
    let by_id: HashMap<String, String> =
        sqlx::query!("SELECT id, caption FROM graph.entity WHERE id = ANY($1)", &wanted)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| (r.id, r.caption))
            .collect();
    Ok(roots.into_iter().map(|(id, root)| (id, by_id.get(&root).cloned().unwrap_or_default())).collect())
}

/// Every enabled pivot from the entities that hasn't run in the case yet. A run that failed
/// doesn't count as run; one queued, running or finished does.
async fn pivot_options(
    conn: &mut PgConnection,
    registry: &Registry,
    case_id: &str,
    noisy_actions: bool,
    entities: &[Entity],
) -> Result<Vec<PivotOption>, FindingsError> {
    let mut options: Vec<((String, String), PivotOption)> = Vec::new();
    // Only URLs and evidence hashes become pivot values besides the caption.
    let ids: Vec<String> = entities.iter().map(|e| e.id.clone()).collect();
    let found = cluster_statements(&mut *conn, &ids, 0, &PIVOT_TYPES).await?;
    let mut states: HashMap<String, AdapterState> = HashMap::new();
    for entity in entities {
        let statements = found.get(&entity.id).map(|(s, _)| s.clone()).unwrap_or_default();
        for p in pivots_for(&mut *conn, registry, entity, Some(&statements), &mut states).await? {
            if !p.enabled || (p.noisy && !noisy_actions) {
                continue;
            }
            let key = (p.adapter.clone(), canonical(&Value::Object(p.input.clone())));
            if !options.iter().any(|(k, _)| *k == key) {
                options.push((
                    key,
                    PivotOption {
                        adapter: p.adapter,
                        title: p.title,
                        kind: p.kind,
                        value: p.value,
                        input: p.input,
                        entity_id: entity.id.clone(),
                        noisy: p.noisy,
                    },
                ));
            }
        }
    }
    if options.is_empty() {
        return Ok(Vec::new());
    }
    let mut adapters: Vec<String> = options.iter().map(|((a, _), _)| a.clone()).collect();
    adapters.dedup();
    let done = sqlx::query!(
        "SELECT a.adapter, a.input FROM jobs.adapter_run a JOIN jobs.job j ON j.id = a.job_id \
         WHERE j.case_id = $1 AND a.adapter = ANY($2) AND a.status <> 'failed'",
        case_id,
        &adapters,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(options
        .into_iter()
        .map(|(_, opt)| opt)
        .filter(|opt| {
            !done.iter().any(|row| {
                row.adapter == opt.adapter && row.input.as_object().is_some_and(|inp| covers(inp, &opt.input))
            })
        })
        .collect())
}

/// A run took this input: every field of `wanted` has the same value in the run's input (a
/// missing field reads as `null`, as `dict.get` gives `None`).
pub fn covers(run_input: &Map<String, Value>, wanted: &Map<String, Value>) -> bool {
    wanted.iter().all(|(k, v)| py_eq(run_input.get(k).unwrap_or(&Value::Null), v))
}

/// `CaseFindings.model_dump(mode="json")`.
pub fn to_json(found: &CaseFindings) -> Value {
    json!({
        "case_id": found.case_id,
        "title": found.title,
        "brief": found.brief,
        "entities": found.entities.iter().map(|e| json!({
            "id": e.id,
            "entity_schema": e.entity_schema,
            "caption": e.caption,
            "statements": e.statements.iter().map(|s| json!({
                "id": s.id,
                "prop": s.prop,
                "prop_type": s.prop_type,
                "value": s.value,
                "target_caption": s.target_caption,
                "origin": s.origin,
                "adapter": s.adapter,
                "evidence_sha256": s.evidence_sha256,
                "quote": s.quote,
                "last_seen": pydantic_time(s.last_seen),
            })).collect::<Vec<_>>(),
            "statements_total": e.statements_total,
        })).collect::<Vec<_>>(),
        "entities_total": found.entities_total,
        "notes": found.notes.iter().map(|n| json!({
            "id": n.id,
            "entity_id": n.entity_id,
            "text": n.text,
            "truncated": n.truncated,
            "updated_at": pydantic_time(n.updated_at),
        })).collect::<Vec<_>>(),
        "notes_total": found.notes_total,
        "pivots": found.pivots.iter().map(|p| json!({
            "adapter": p.adapter,
            "title": p.title,
            "kind": p.kind,
            "value": p.value,
            "input": p.input,
            "entity_id": p.entity_id,
            "noisy": p.noisy,
        })).collect::<Vec<_>>(),
    })
}
