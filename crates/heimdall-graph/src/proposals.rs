//! The AI proposals queue (AI-001, AI-002), ported from `heimdall/graph/proposals.py`: statements
//! an `ai` adapter wrote with `ai_status='proposed'`, waiting for the operator.
//!
//! A proposal is one entity's open AI statements from one run, addressed as `<run_id>.<entity_id>`.
//! Accepting takes all of them or a chosen subset; the rest are rejected. An edited value is the
//! operator's statement, not the model's: the AI statement is rejected and the operator's value is
//! stated with the same evidence. Accepting a relationship (an entity-typed value) also accepts the
//! proposals of the entities it points to from the same run that nothing has made live yet, so an
//! accepted edge never ends at an entity the graph doesn't show; a link to an entity that is neither
//! live nor brought along (its proposal was rejected) is refused with 409. Every decision is
//! audited (05 §3) and recorded, so that it can be undone ([`crate::decisions`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_ftm::Props;
use heimdall_store::audit::{self, Entry};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::decisions::{Action, Record};
use crate::error::{GraphError, Result};
use crate::models::{Entity, Statement};
use crate::pytext::{repr_ints, strip};
use crate::resolution::resolve_entity;
use crate::service::{
    Source, WriteOptions, cluster_of, entities_by_id, get_entity_row, lock_case, now, obj, refresh_entity,
    roots_of, write_entity,
};

pub const MAX_PROPOSALS: usize = 500;

/// One entity's open AI statements from one run.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub id: String,
    pub run_id: String,
    pub entity: Entity,
    /// The caption the entity would have with these statements accepted.
    pub preview_caption: String,
    pub adapter: Option<String>,
    pub created_at: OffsetDateTime,
    /// By property, then id.
    pub statements: Vec<Statement>,
    /// Entity-typed values: referenced entity id → its (preview) caption, in statement order.
    pub targets: Vec<(String, String)>,
}

pub fn proposal_id(run_id: &str, entity_id: &str) -> String {
    format!("{run_id}.{entity_id}")
}

pub(crate) fn split_id(pid: &str) -> Result<(&str, &str)> {
    match pid.split_once('.') {
        Some((run_id, entity_id)) if !run_id.is_empty() && !entity_id.is_empty() => Ok((run_id, entity_id)),
        _ => Err(GraphError::new(404, "proposal not found")),
    }
}

/// Captions as they would read with every open proposal accepted.
async fn previews(conn: &mut PgConnection, entity_ids: &BTreeSet<String>) -> Result<HashMap<String, String>> {
    if entity_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = entity_ids.iter().cloned().collect();
    let entities = entities_by_id(conn, &ids).await?;
    let rows = sqlx::query!(
        "SELECT entity_id, prop, value FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND \
         ((retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')) OR \
          (origin = 'ai' AND ai_status = 'proposed' AND retracted_at IS NULL)) ORDER BY id",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut values: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for row in rows {
        values.entry(row.entity_id).or_default().push((row.prop, row.value));
    }
    Ok(entities
        .into_iter()
        .map(|e| {
            let caption = heimdall_ftm::caption(&e.schema, values.get(&e.id).map_or(&[][..], Vec::as_slice))
                .unwrap_or_default();
            (e.id, caption)
        })
        .collect())
}

/// Open proposals of a case, newest first. The newest `limit` groups are chosen in SQL, so only
/// their statements are loaded.
pub async fn list_proposals(conn: &mut PgConnection, case_id: &str, limit: usize) -> Result<Vec<Proposal>> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let picked = sqlx::query!(
        r#"SELECT run_id AS "run_id!", entity_id, max(first_seen) AS newest FROM graph.statement
           WHERE case_id = $1 AND origin = 'ai' AND ai_status = 'proposed' AND retracted_at IS NULL
             AND run_id IS NOT NULL
           GROUP BY run_id, entity_id ORDER BY newest DESC, entity_id LIMIT $2"#,
        case_id,
        limit,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut groups: Vec<((String, String), Vec<Statement>)> =
        picked.into_iter().map(|r| ((r.run_id, r.entity_id), Vec::new())).collect();
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let (runs, ents): (Vec<String>, Vec<String>) =
        groups.iter().map(|((r, e), _)| (r.clone(), e.clone())).unzip();
    let statements = sqlx::query_as!(
        Statement,
        "SELECT st.id, st.key, st.entity_id, st.case_id, st.prop, st.prop_type, st.value, st.value_norm, st.lang, \
         st.origin, st.adapter, st.run_id, st.evidence_sha256, st.confidence, st.observed_at, st.first_seen, \
         st.last_seen, st.ai_status, st.ai_meta, st.retracted_at \
         FROM graph.statement st JOIN unnest($2::varchar[], $3::varchar[]) AS g(run_id, entity_id) \
           ON st.run_id = g.run_id AND st.entity_id = g.entity_id \
         WHERE st.case_id = $1 AND st.origin = 'ai' AND st.ai_status = 'proposed' AND st.retracted_at IS NULL \
         ORDER BY st.id",
        case_id,
        &runs,
        &ents,
    )
    .fetch_all(&mut *conn)
    .await?;
    for st in statements {
        let key = (st.run_id.clone().unwrap_or_default(), st.entity_id.clone());
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(st);
        }
    }
    let mut ids: BTreeSet<String> = groups.iter().map(|((_, e), _)| e.clone()).collect();
    for (_, sts) in &groups {
        ids.extend(sts.iter().filter(|st| st.prop_type == "entity").map(|st| st.value.clone()));
    }
    let previews = previews(conn, &ids).await?;
    let id_list: Vec<String> = ids.iter().cloned().collect();
    let entities: HashMap<String, Entity> =
        entities_by_id(conn, &id_list).await?.into_iter().map(|e| (e.id.clone(), e)).collect();
    let mut out = Vec::new();
    for ((run_id, entity_id), mut sts) in groups {
        let Some(entity) = entities.get(&entity_id).cloned() else { continue };
        sts.sort_by(|a, b| (&a.prop, a.id).cmp(&(&b.prop, b.id)));
        let mut targets: Vec<(String, String)> = Vec::new();
        for st in sts.iter().filter(|st| st.prop_type == "entity") {
            let caption = previews.get(&st.value).cloned().unwrap_or_else(|| st.value.clone());
            match targets.iter_mut().find(|(k, _)| *k == st.value) {
                Some(entry) => entry.1 = caption,
                None => targets.push((st.value.clone(), caption)),
            }
        }
        let Some(created_at) = sts.iter().map(|st| st.first_seen).min() else { continue };
        out.push(Proposal {
            id: proposal_id(&run_id, &entity_id),
            preview_caption: previews.get(&entity_id).cloned().unwrap_or_else(|| entity.caption.clone()),
            adapter: sts.first().and_then(|st| st.adapter.clone()),
            run_id,
            entity,
            created_at,
            statements: sts,
            targets,
        });
    }
    Ok(out)
}

/// Take the graph lock of the case an open proposal is in, before anything is read for the decision.
/// Returns the case.
async fn lock_proposal(conn: &mut PgConnection, pid: &str) -> Result<String> {
    let (run_id, entity_id) = split_id(pid)?;
    let case_id = sqlx::query_scalar!(
        "SELECT case_id FROM graph.statement WHERE run_id = $1 AND entity_id = $2 AND origin = 'ai' \
         AND ai_status = 'proposed' AND retracted_at IS NULL LIMIT 1",
        run_id,
        entity_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| GraphError::new(404, "proposal not found"))?;
    lock_case(conn, &case_id).await?;
    Ok(case_id)
}

async fn group(conn: &mut PgConnection, run_id: &str, entity_id: &str) -> Result<Vec<Statement>> {
    Ok(sqlx::query_as!(
        Statement,
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, run_id, \
         evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, ai_meta, retracted_at \
         FROM graph.statement WHERE run_id = $1 AND entity_id = $2 AND origin = 'ai' \
         AND ai_status = 'proposed' AND retracted_at IS NULL ORDER BY id FOR UPDATE",
        run_id,
        entity_id,
    )
    .fetch_all(&mut *conn)
    .await?)
}

async fn set_status(conn: &mut PgConnection, ids: &[i64], status: &str) -> Result<()> {
    if !ids.is_empty() {
        // `decided_at` lets the graph be read as it was before the operator decided (GRAPH-013).
        sqlx::query!(
            "UPDATE graph.statement SET ai_status = $2, decided_at = $3 WHERE id = ANY($1::bigint[])",
            ids,
            status,
            now(),
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Which of these entities the graph shows: those whose root (after merges) has a live statement on
/// it or on anything merged into it.
pub async fn live_entities(
    conn: &mut PgConnection,
    entity_ids: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let mut shown = BTreeSet::new();
    for (entity_id, root) in roots_of(conn, entity_ids.iter().cloned()).await? {
        let members = cluster_of(conn, &root).await?;
        let live = sqlx::query_scalar!(
            "SELECT id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND retracted_at IS NULL \
             AND (ai_status IS NULL OR ai_status = 'accepted') LIMIT 1",
            &members as &[String],
        )
        .fetch_optional(&mut *conn)
        .await?;
        if live.is_some() {
            shown.insert(entity_id);
        }
    }
    Ok(shown)
}

/// Accept the proposal, or the chosen statements of it with the operator's edits (statement id →
/// value, in the order given); the rest of it is rejected. Returns the entity.
pub async fn accept(
    conn: &mut PgConnection,
    pid: &str,
    statement_ids: Option<&[i64]>,
    edits: &[(i64, String)],
    actor: &str,
) -> Result<Entity> {
    let case_id = lock_proposal(conn, pid).await?;
    let mut record = Record::begin();
    let entity = accept_one(conn, &mut record, &case_id, pid, statement_ids, edits, actor).await?;
    record.keep(conn, &case_id, Action::Accept, actor).await?;
    Ok(entity)
}

/// [`accept`] under the case's graph lock, with what it does noted in `record` for the caller to keep.
pub(crate) async fn accept_one(
    conn: &mut PgConnection,
    record: &mut Record,
    case_id: &str,
    pid: &str,
    statement_ids: Option<&[i64]>,
    edits: &[(i64, String)],
    actor: &str,
) -> Result<Entity> {
    let (run_id, entity_id) = split_id(pid)?;
    let found = group(conn, run_id, entity_id).await?;
    if found.first().is_none_or(|st| st.case_id != case_id) {
        return Err(GraphError::new(404, "proposal not found"));
    }
    let by_id: BTreeMap<i64, &Statement> = found.iter().map(|st| (st.id, st)).collect();
    let order: Vec<i64> = found.iter().map(|st| st.id).collect();
    let chosen: Vec<i64> = match statement_ids {
        None => order.clone(),
        Some(ids) => {
            let mut out: Vec<i64> = Vec::new();
            for id in ids {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            out
        }
    };
    let unknown: Vec<String> = chosen.iter().filter(|i| !by_id.contains_key(i)).map(i64::to_string).collect();
    if !unknown.is_empty() {
        return Err(GraphError::new(
            422,
            format!("not open statements of this proposal: {}", unknown.join(", ")),
        ));
    }
    let stray: Vec<String> =
        edits.iter().filter(|(i, _)| !chosen.contains(i)).map(|(i, _)| i.to_string()).collect();
    if !stray.is_empty() {
        return Err(GraphError::new(422, format!("edits for statements not chosen: {}", stray.join(", "))));
    }
    let linked: Vec<i64> =
        edits.iter().filter(|(i, _)| by_id[i].prop_type == "entity").map(|(i, _)| *i).collect();
    if !linked.is_empty() {
        return Err(GraphError::new(
            422,
            format!("links can't be edited, only accepted or left out: {}", repr_ints(&linked)),
        ));
    }
    let blank: Vec<i64> = edits.iter().filter(|(_, v)| strip(v).is_empty()).map(|(i, _)| *i).collect();
    if !blank.is_empty() {
        return Err(GraphError::new(
            422,
            format!("an edited value can't be empty; untick the line to leave it out: {}", repr_ints(&blank)),
        ));
    }
    let edits: Vec<(i64, String)> = edits
        .iter()
        .filter(|(i, v)| strip(v) != by_id[i].value)
        .map(|(i, v)| (*i, strip(v).to_owned()))
        .collect();
    let edited = |i: &i64| edits.iter().any(|(e, _)| e == i);

    let accepted: Vec<i64> = chosen.iter().copied().filter(|i| !edited(i)).collect();
    let rejected: Vec<i64> = order.iter().copied().filter(|i| !accepted.contains(i)).collect();
    if !chosen.is_empty() {
        record.shows(conn, entity_id).await?;
    }
    set_status(conn, &accepted, "accepted").await?;
    set_status(conn, &rejected, "rejected").await?;
    record.decided(&accepted, &rejected, false);
    let entity = refresh_entity(conn, entity_id).await?;
    let member_schema =
        get_entity_row(conn, entity_id).await?.map_or_else(|| entity.schema.clone(), |m| m.schema);
    for (statement_id, value) in &edits {
        let st = by_id[statement_id];
        let source = Source {
            evidence_sha256: st.evidence_sha256.clone(),
            actor: actor.to_owned(),
            ..Source::operator()
        };
        let mut props = Props::new();
        props.set(st.prop.clone(), [value.clone()]);
        let before = operator_values(conn, st).await?;
        write_entity(
            conn,
            &entity.case_id,
            &member_schema,
            &props,
            &source,
            WriteOptions { entity_id: Some(entity_id.to_owned()), ..WriteOptions::default() },
        )
        .await?;
        for now in operator_values(conn, st).await? {
            match before.iter().find(|was| was.id == now.id) {
                None => record.stated(now.id, *statement_id, None),
                Some(was) if was.last_seen != now.last_seen => {
                    record.stated(now.id, *statement_id, Some(was.clone()));
                }
                Some(_) => {}
            }
        }
    }

    // Bring along the entities the accepted links point at (same run, nothing live yet).
    let mut also: Vec<String> = Vec::new();
    let mut pending: Vec<String> =
        accepted.iter().filter(|i| by_id[*i].prop_type == "entity").map(|i| by_id[i].value.clone()).collect();
    let mut seen: BTreeSet<String> = BTreeSet::from([entity_id.to_owned()]);
    while let Some(target) = pending.pop() {
        if !seen.insert(target.clone()) {
            continue;
        }
        if !live_entities(conn, &BTreeSet::from([target.clone()])).await?.is_empty() {
            continue;
        }
        let linked_group = group(conn, run_id, &target).await?;
        if linked_group.is_empty() {
            // Rejected, or never proposed by this run: the edge would end at an entity the graph
            // doesn't show. Nothing is written (the request's transaction rolls back).
            let name = previews(conn, &BTreeSet::from([target.clone()]))
                .await?
                .remove(&target)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| target.clone());
            return Err(GraphError::new(
                409,
                format!(
                    "this links to {name}, which isn't in the graph and has no open proposal from this \
                     extraction; untick the link to accept the rest"
                ),
            ));
        }
        let ids: Vec<i64> = linked_group.iter().map(|st| st.id).collect();
        record.shows(conn, &target).await?;
        set_status(conn, &ids, "accepted").await?;
        record.decided(&ids, &[], true);
        also.push(target);
        pending.extend(linked_group.iter().filter(|st| st.prop_type == "entity").map(|st| st.value.clone()));
    }

    let rejected_count = i64::try_from(rejected.len()).unwrap_or(0) - i64::try_from(edits.len()).unwrap_or(0);
    audit::append(
        conn,
        Entry::new(actor, "ai_proposal.accept").case(&entity.case_id).subject("entity", entity_id).details(
            obj(json!({
                "run_id": run_id,
                "accepted": accepted.len(),
                "edited": edits.len(),
                "rejected": rejected_count,
                "also_accepted": also,
            })),
        ),
    )
    .await?;
    // Accepted statements now count, so entity resolution (GRAPH-003) runs on them.
    for target in &also {
        resolve_entity(conn, target).await?;
    }
    resolve_entity(conn, entity_id).await
}

/// One of the operator's statements as it is before an edit restates it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OperatorValue {
    pub id: i64,
    pub last_seen: OffsetDateTime,
    pub confidence: f32,
    pub import_only: bool,
}

/// What the operator states of the property `st` has, on its entity and from its evidence: an edited
/// value is one of these, whatever the property's rules make of its spelling.
async fn operator_values(conn: &mut PgConnection, st: &Statement) -> Result<Vec<OperatorValue>> {
    Ok(sqlx::query_as!(
        OperatorValue,
        "SELECT id, last_seen, confidence, import_only FROM graph.statement WHERE entity_id = $1 AND prop = $2 \
         AND origin = 'operator' AND evidence_sha256 IS NOT DISTINCT FROM $3 AND retracted_at IS NULL",
        st.entity_id,
        st.prop,
        st.evidence_sha256.as_deref(),
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// Turn the whole proposal down. Its statements stay on record as rejected. Returns how many.
pub async fn reject(conn: &mut PgConnection, pid: &str, actor: &str) -> Result<usize> {
    let case_id = lock_proposal(conn, pid).await?;
    let mut record = Record::begin();
    let rejected = reject_one(conn, &mut record, &case_id, pid, actor).await?;
    record.keep(conn, &case_id, Action::Reject, actor).await?;
    Ok(rejected)
}

/// [`reject`] under the case's graph lock, noted in `record` for the caller to keep.
pub(crate) async fn reject_one(
    conn: &mut PgConnection,
    record: &mut Record,
    case_id: &str,
    pid: &str,
    actor: &str,
) -> Result<usize> {
    let (run_id, entity_id) = split_id(pid)?;
    let found = group(conn, run_id, entity_id).await?;
    let Some(first) = found.first().filter(|st| st.case_id == case_id) else {
        return Err(GraphError::new(404, "proposal not found"));
    };
    let ids: Vec<i64> = found.iter().map(|st| st.id).collect();
    set_status(conn, &ids, "rejected").await?;
    record.decided(&[], &ids, false);
    audit::append(
        conn,
        Entry::new(actor, "ai_proposal.reject")
            .case(&first.case_id)
            .subject("entity", entity_id)
            .details(obj(json!({"run_id": run_id, "rejected": found.len()}))),
    )
    .await?;
    Ok(found.len())
}
