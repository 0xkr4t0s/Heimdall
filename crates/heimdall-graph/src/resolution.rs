//! Entity resolution (03 §5 step 3, GRAPH-003/004), ported from `heimdall/graph/resolution.py`:
//! strong-identifier auto-merge, merge suggestions, and the operator's merge, undo and split.
//!
//! A merge never moves or rewrites a statement. The merged entity keeps its statements and gets
//! `merged_into`; the kept entity (the root) shows the statements of its whole cluster, and edges
//! that named the merged entity are rebuilt to name the root. Undo clears `merged_into` and rebuilds
//! both sides, so it restores exactly what was there before. Split is the one operation that moves
//! statements: it copies the chosen ones, with their provenance, onto a new entity and retracts the
//! originals, which stay on record.
//!
//! Pairs the operator keeps apart (a rejected suggestion, an undone merge, a split) are stored as
//! rejected suggestions, and neither auto-merge nor suggestions bring them together again.
//!
//! Strong matches merge on their own: the same strong identifier (03 §3 fingerprint), for people and
//! organisations the same email, or for organisations the same number in the same national register
//! (unless their LEIs differ). Weaker matches only become suggestions ([`RULES`]). Two
//! entities whose strong identifiers differ are never matched (accounts that share an avatar apart,
//! [`SAME_AVATAR_RULE`]), and schemata merge only when one is
//! a kind of the other.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_core::new_id;
use heimdall_store::audit::{self, Entry};
use serde_json::json;
use sqlx::PgConnection;

use crate::error::{GraphError, Result};
use crate::matching::{Matcher, Merge, Suggestion};
use crate::models::{Entity, MergeLog, MergeSuggestion};
use crate::service::{
    SAME_AVATAR, cluster_of, compatible, entities_by_id, get_entity_locked, get_entity_row, key_of,
    lock_case, now, obj, own_props_of, recompute_fingerprint, refresh_entity, refresh_roots, root_of,
    roots_of, set_fingerprint,
};

pub use crate::matching::{RULES, SAME_AVATAR_RULE};

pub const SYSTEM: &str = "system";

fn pair(a: &str, b: &str) -> (String, String) {
    if a < b { (a.to_owned(), b.to_owned()) } else { (b.to_owned(), a.to_owned()) }
}

pub(crate) async fn entity(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    get_entity_row(conn, entity_id)
        .await?
        .ok_or_else(|| GraphError::new(404, format!("no such entity: {entity_id}")))
}

async fn entity_locked(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    get_entity_locked(conn, entity_id)
        .await?
        .ok_or_else(|| GraphError::new(404, format!("no such entity: {entity_id}")))
}

pub(crate) async fn keep_apart(
    conn: &mut PgConnection,
    case_id: &str,
    a: &str,
    b: &str,
    reason: &str,
) -> Result<()> {
    let (first, second) = pair(a, b);
    sqlx::query!(
        "INSERT INTO graph.merge_suggestion (id, case_id, entity_a, entity_b, reason, score, status) \
         VALUES ($1, $2, $3, $4, $5, 0.0, 'rejected') \
         ON CONFLICT (entity_a, entity_b) DO UPDATE SET status = 'rejected', updated_at = $6",
        new_id(),
        case_id,
        first,
        second,
        reason,
        now(),
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The entities whose statements name one of `ids`, as their roots: after a merge, undo or split
/// their edges have to be rebuilt to point at the right one.
pub(crate) async fn referrers(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let holders = sqlx::query_scalar!(
        "SELECT DISTINCT entity_id FROM graph.statement WHERE prop_type = 'entity' \
         AND value = ANY($1::text[]) AND retracted_at IS NULL",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let roots: BTreeSet<String> = roots_of(conn, holders).await?.into_values().collect();
    Ok(roots.into_iter().collect())
}

async fn refresh_referrers(conn: &mut PgConnection, ids: &[String]) -> Result<()> {
    let roots = referrers(conn, ids).await?;
    refresh_roots(conn, &roots).await?;
    Ok(())
}

/// Set the schema of the entity and of everything it is merged into, from their own schemata and
/// the schemata of what is (still) merged into them.
pub(crate) async fn recompute_schema(conn: &mut PgConnection, entity_id: &str) -> Result<()> {
    let mut current = Some(entity_id.to_owned());
    while let Some(id) = current {
        let e = entity(conn, &id).await?;
        // What an undone import leaves empty has no say in what the thing is.
        let children = sqlx::query_scalar!(
            "SELECT schema FROM graph.entity WHERE merged_into = $1 AND NOT graph.emptied_by_undo(id)",
            id,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut schema = e.base_schema.clone();
        for child in children {
            schema = compatible(&schema, &child).unwrap_or(schema);
        }
        sqlx::query!("UPDATE graph.entity SET schema = $2 WHERE id = $1", id, schema)
            .execute(&mut *conn)
            .await?;
        current = e.merged_into;
    }
    Ok(())
}

/// A merge, with the entity that now shows the cluster.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub log: MergeLog,
    pub kept: Entity,
}

/// Merge `merged_id` (its whole cluster) into `kept_id`'s root (GRAPH-004). The kept entity shows
/// the more specific of the two schemata. Logged and audited; undo with [`undo_merge`].
pub async fn merge(
    conn: &mut PgConnection,
    kept_id: &str,
    merged_id: &str,
    actor: &str,
    reason: &str,
    suggestion_id: Option<&str>,
) -> Result<Merged> {
    let (merged, entry) = merge_unaudited(conn, kept_id, merged_id, actor, reason, suggestion_id).await?;
    audit::append(conn, entry).await?;
    Ok(merged)
}

/// [`merge`], with its audit row for the caller to append.
pub(crate) async fn merge_unaudited(
    conn: &mut PgConnection,
    kept_id: &str,
    merged_id: &str,
    actor: &str,
    reason: &str,
    suggestion_id: Option<&str>,
) -> Result<(Merged, Entry)> {
    let first = entity(conn, kept_id).await?;
    let second = entity(conn, merged_id).await?;
    if first.case_id != second.case_id {
        return Err(GraphError::new(422, "entities of different cases can't be merged"));
    }
    // Roots and schemata are read only under the case lock: a concurrent merge may have moved them.
    lock_case(conn, &first.case_id).await?;
    let roots = roots_of(conn, [kept_id, merged_id]).await?;
    let (kept_root, merged_root) = (roots[kept_id].clone(), roots[merged_id].clone());
    if kept_root == merged_root {
        return Err(GraphError::new(409, "these entities are already one"));
    }
    let kept = entity_locked(conn, &kept_root).await?;
    let other = entity_locked(conn, &merged_root).await?;
    let Some(schema) = compatible(&kept.schema, &other.schema) else {
        return Err(GraphError::new(
            422,
            format!("a {} can't be merged with a {}", kept.schema, other.schema),
        ));
    };

    let moved = cluster_of(conn, &other.id).await?;
    sqlx::query!("UPDATE graph.entity SET merged_into = $2 WHERE id = $1", other.id, kept.id)
        .execute(&mut *conn)
        .await?;
    sqlx::query!("UPDATE graph.entity SET schema = $2 WHERE id = $1", kept.id, schema)
        .execute(&mut *conn)
        .await?;
    let log = MergeLog {
        id: new_id(),
        case_id: kept.case_id.clone(),
        kept_id: kept.id.clone(),
        merged_id: other.id.clone(),
        actor: actor.to_owned(),
        reason: reason.to_owned(),
        suggestion_id: suggestion_id.map(str::to_owned),
        ts: now(),
        undone_at: None,
    };
    sqlx::query!(
        "INSERT INTO graph.merge_log (id, case_id, kept_id, merged_id, actor, reason, suggestion_id, ts) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        log.id,
        log.case_id,
        log.kept_id,
        log.merged_id,
        log.actor,
        log.reason,
        log.suggestion_id,
        log.ts,
    )
    .execute(&mut *conn)
    .await?;
    recompute_schema(conn, &kept.id).await?;
    let kept = refresh_entity(conn, &kept.id).await?;
    refresh_referrers(conn, &moved).await?;
    let entry = merge_entry(actor, &kept.case_id, &kept.id, &log.id, &other.id, reason, &kept.schema);
    Ok((Merged { log, kept }, entry))
}

fn merge_entry(
    actor: &str,
    case_id: &str,
    kept_id: &str,
    merge_id: &str,
    merged_id: &str,
    reason: &str,
    schema: &str,
) -> Entry {
    Entry::new(actor, "entity.merge").case(case_id).subject("entity", kept_id).details(obj(json!({
        "merge_id": merge_id,
        "merged_id": merged_id,
        "reason": reason,
        "schema": schema,
    })))
}

pub(crate) async fn get_merge_log(
    conn: &mut PgConnection,
    merge_id: &str,
    lock: bool,
) -> Result<Option<MergeLog>> {
    Ok(if lock {
        sqlx::query_as!(
            MergeLog,
            "SELECT id, case_id, kept_id, merged_id, actor, reason, suggestion_id, ts, undone_at \
             FROM graph.merge_log WHERE id = $1 FOR UPDATE",
            merge_id,
        )
        .fetch_optional(&mut *conn)
        .await?
    } else {
        sqlx::query_as!(
            MergeLog,
            "SELECT id, case_id, kept_id, merged_id, actor, reason, suggestion_id, ts, undone_at \
             FROM graph.merge_log WHERE id = $1",
            merge_id,
        )
        .fetch_optional(&mut *conn)
        .await?
    })
}

/// Undo one merge: the merged entity stands on its own again, with exactly its own statements and
/// edges, and the pair is kept apart from then on (GRAPH-004).
pub async fn undo_merge(conn: &mut PgConnection, merge_id: &str, actor: &str) -> Result<MergeLog> {
    let Some(log) = get_merge_log(conn, merge_id, false).await? else {
        return Err(GraphError::new(404, "merge not found"));
    };
    lock_case(conn, &log.case_id).await?;
    let Some(mut log) = get_merge_log(conn, merge_id, true).await? else {
        return Err(GraphError::new(404, "merge not found"));
    };
    if log.undone_at.is_some() {
        return Err(GraphError::new(409, "this merge was already undone"));
    }
    let merged = entity_locked(conn, &log.merged_id).await?;
    sqlx::query!("UPDATE graph.entity SET merged_into = NULL WHERE id = $1", merged.id)
        .execute(&mut *conn)
        .await?;
    let undone = now();
    sqlx::query!("UPDATE graph.merge_log SET undone_at = $2 WHERE id = $1", log.id, undone)
        .execute(&mut *conn)
        .await?;
    log.undone_at = Some(undone);
    recompute_schema(conn, &log.kept_id).await?;
    recompute_schema(conn, &merged.id).await?;
    refresh_entity(conn, &merged.id).await?;
    refresh_entity(conn, &log.kept_id).await?;
    // One of the two may be all that was left of the other.
    sqlx::query!(
        r#"UPDATE graph.entity SET emptied = graph.emptied_by_undo(id) WHERE id = ANY($1::varchar[])"#,
        &[root_of(conn, &log.kept_id).await?, merged.id.clone()] as &[String],
    )
    .execute(&mut *conn)
    .await?;
    let moved = cluster_of(conn, &merged.id).await?;
    refresh_referrers(conn, &moved).await?;
    keep_apart(conn, &log.case_id, &log.kept_id, &log.merged_id, "merge undone").await?;
    audit::append(
        conn,
        Entry::new(actor, "entity.merge_undo")
            .case(&log.case_id)
            .subject("entity", &log.kept_id)
            .details(obj(json!({"merge_id": log.id, "merged_id": log.merged_id}))),
    )
    .await?;
    Ok(log)
}

/// Move the chosen statements of an entity (or of anything merged into it) to a new entity of the
/// same schema. The originals are retracted and stay on record; the copies keep their provenance.
/// The two are kept apart from then on. A merged entity is detached with [`undo_merge`] instead.
pub async fn split(
    conn: &mut PgConnection,
    entity_id: &str,
    statement_ids: &[i64],
    actor: &str,
) -> Result<Entity> {
    let root_id = root_of(conn, entity_id).await?;
    let root = entity(conn, &root_id).await?;
    lock_case(conn, &root.case_id).await?;
    let members = cluster_of(conn, &root.id).await?;
    let wanted: Vec<i64> = statement_ids.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
    let chosen = sqlx::query!(
        "SELECT id, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, run_id, \
         evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, import_only \
         FROM graph.statement WHERE id = ANY($1::bigint[]) AND entity_id = ANY($2::varchar[]) \
         AND retracted_at IS NULL ORDER BY id",
        &wanted,
        &members as &[String],
    )
    .fetch_all(&mut *conn)
    .await?;
    let found: BTreeSet<i64> = chosen.iter().map(|st| st.id).collect();
    let missing: Vec<String> = wanted.iter().filter(|i| !found.contains(i)).map(i64::to_string).collect();
    if !missing.is_empty() {
        return Err(GraphError::new(422, format!("not a statement of this entity: {}", missing.join(", "))));
    }
    if chosen.is_empty() {
        return Err(GraphError::new(422, "choose the statements to split off"));
    }
    let remaining = sqlx::query_scalar!(
        "SELECT id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND retracted_at IS NULL \
         AND NOT (id = ANY($2::bigint[])) LIMIT 1",
        &members as &[String],
        &wanted,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if remaining.is_none() {
        return Err(GraphError::new(422, "leave at least one statement on the entity"));
    }

    let at = now();
    let new = Entity {
        id: format!("hd-u-{}", new_id()),
        case_id: root.case_id.clone(),
        schema: root.schema.clone(),
        base_schema: root.schema.clone(),
        caption: String::new(),
        fingerprint: None,
        merged_into: None,
        created_at: at,
        updated_at: at,
    };
    sqlx::query!(
        "INSERT INTO graph.entity (id, case_id, schema, base_schema, caption, fingerprint, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, '', NULL, $5, $5)",
        new.id,
        new.case_id,
        new.schema,
        new.base_schema,
        at,
    )
    .execute(&mut *conn)
    .await?;
    for st in &chosen {
        // As in the reference, the copy keeps every provenance field but `ai_meta`.
        let copy = sqlx::query_scalar!(
            "INSERT INTO graph.statement (key, entity_id, case_id, prop, prop_type, value, value_norm, lang, \
             origin, adapter, run_id, evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, \
             import_only) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18) RETURNING id",
            key_of(
                &new.id,
                &st.prop,
                &st.value,
                &st.origin,
                st.adapter.as_deref(),
                st.evidence_sha256.as_deref(),
                st.run_id.as_deref()
            ),
            new.id,
            st.case_id,
            st.prop,
            st.prop_type,
            st.value,
            st.value_norm,
            st.lang,
            st.origin,
            st.adapter,
            st.run_id,
            st.evidence_sha256,
            st.confidence,
            st.observed_at,
            st.first_seen,
            st.last_seen,
            st.ai_status,
            st.import_only,
        )
        .fetch_one(&mut *conn)
        .await?;
        // An import that is undone takes back the copy too.
        sqlx::query!(
            "INSERT INTO graph.import_statement (import_id, statement_id, sheet, line) \
             SELECT import_id, $2, sheet, line FROM graph.import_statement WHERE statement_id = $1",
            st.id,
            copy,
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!("UPDATE graph.statement SET retracted_at = $2 WHERE id = ANY($1::bigint[])", &wanted, at)
        .execute(&mut *conn)
        .await?;
    fill_fingerprints(conn, std::slice::from_ref(&new.id)).await?;
    let donors: BTreeSet<&str> = chosen.iter().map(|st| st.entity_id.as_str()).collect();
    for donor in donors {
        let mut donor = entity(conn, donor).await?;
        recompute_fingerprint(conn, &mut donor).await?;
    }
    refresh_entity(conn, &root.id).await?;
    let new = refresh_entity(conn, &new.id).await?;
    keep_apart(conn, &root.case_id, &root.id, &new.id, "split by the operator").await?;
    audit::append(
        conn,
        Entry::new(actor, "entity.split")
            .case(&root.case_id)
            .subject("entity", &root.id)
            .details(obj(json!({"new_id": new.id, "statement_ids": wanted}))),
    )
    .await?;
    Ok(new)
}

/// Entities created without their strong identifier (added later, or split off) get their
/// fingerprint once their statements carry one.
async fn fill_fingerprints(conn: &mut PgConnection, ids: &[String]) -> Result<()> {
    let without = sqlx::query!(
        "SELECT id, base_schema FROM graph.entity WHERE id = ANY($1::varchar[]) AND fingerprint IS NULL",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let schemata: HashMap<String, String> = without
        .into_iter()
        .filter(|e| heimdall_ftm::identity::strong_id(&e.base_schema).is_some())
        .map(|e| (e.id, e.base_schema))
        .collect();
    let ids: Vec<String> = schemata.keys().cloned().collect();
    for (id, props) in own_props_of(conn, &ids).await? {
        if let Ok(Some(fp)) = heimdall_ftm::fingerprint(&schemata[&id], &props) {
            set_fingerprint(conn, &id, Some(&fp)).await?;
        }
    }
    Ok(())
}

/// What resolution did for a set of entities.
#[derive(Default)]
pub(crate) struct Resolved {
    pub merged: usize,
    /// Pairs recorded or already open.
    pub suggested: usize,
    pub suggestions_left_out: usize,
    /// The audit rows of the merges, for the caller to append: an append holds the one lock of the
    /// audit chain until the transaction ends, so whoever has more to do keeps them for the end.
    pub audit: Vec<Entry>,
}

/// Bounds on what a load may suggest. The rules pair everything that shares a value, which for
/// thousands of rows is more than anyone reads.
#[derive(Clone, Copy)]
pub(crate) struct SuggestionLimits {
    /// A value more entities than this hold suggests nothing.
    pub shared_by: usize,
    /// The best ones that are kept.
    pub most: usize,
}

/// Run entity resolution for an entity that just got statements: merge it with any entity of the
/// case that has the same strong identifier (the older one is kept), then record weak matches as
/// suggestions. Returns the root that now carries the entity. [`crate::service::write_entity`]
/// calls it; call it again when AI proposals are accepted.
pub async fn resolve_entity(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    let case_id = entity(conn, entity_id).await?.case_id;
    lock_case(conn, &case_id).await?;
    let resolved = resolve_many(conn, &case_id, &[entity_id.to_owned()], None).await?;
    for entry in resolved.audit {
        audit::append(conn, entry).await?;
    }
    let root = root_of(conn, entity_id).await?;
    entity(conn, &root).await
}

/// [`resolve_entity`] for many entities of a case, in the order given, whose lock the caller holds.
/// Captions and edges of everything concerned are rebuilt.
pub(crate) async fn resolve_many(
    conn: &mut PgConnection,
    case_id: &str,
    ids: &[String],
    limits: Option<SuggestionLimits>,
) -> Result<Resolved> {
    fill_fingerprints(conn, ids).await?;
    let mut matcher = Matcher::new(case_id);
    matcher.add(conn, ids).await?;
    let merges = matcher.merge(conn, ids).await?;
    let audit = write_merges(conn, case_id, &merges).await?;
    let links = ids.iter().filter_map(|id| matcher.root_of(id)).filter(|root| root.schema == SAME_AVATAR);
    let links: BTreeSet<String> = links.map(|link| link.id.clone()).collect();
    matcher.add_avatars(conn, &Vec::from_iter(links)).await?;
    let mut suggestions = matcher.suggest(ids, limits.map(|l| l.shared_by));
    let mut left_out = 0;
    if let Some(limits) = limits
        && suggestions.len() > limits.most
    {
        suggestions.sort_by(|a, b| b.score.total_cmp(&a.score));
        left_out = suggestions.len() - limits.most;
        suggestions.truncate(limits.most);
    }
    write_suggestions(conn, case_id, &suggestions).await?;
    let moved: Vec<String> = merges.iter().flat_map(|m| m.moved.iter().cloned()).collect();
    let mut stale: BTreeSet<String> =
        ids.iter().filter_map(|id| matcher.root_of(id)).map(|root| root.id.clone()).collect();
    stale.extend(referrers(conn, &moved).await?);
    refresh_roots(conn, &Vec::from_iter(stale)).await?;
    Ok(Resolved { merged: merges.len(), suggested: suggestions.len(), suggestions_left_out: left_out, audit })
}

/// Ids that sort in the order given: those of one millisecond don't by themselves.
fn new_ids(n: usize) -> Vec<String> {
    let mut ids: Vec<String> = (0..n).map(|_| new_id()).collect();
    ids.sort_unstable();
    ids
}

/// Write merges to the entities and the merge log. Returns their audit rows.
pub(crate) async fn write_merges(
    conn: &mut PgConnection,
    case_id: &str,
    merges: &[Merge],
) -> Result<Vec<Entry>> {
    if merges.is_empty() {
        return Ok(Vec::new());
    }
    let ids = new_ids(merges.len());
    let kept: Vec<String> = merges.iter().map(|m| m.kept.clone()).collect();
    let merged: Vec<String> = merges.iter().map(|m| m.merged.clone()).collect();
    let reasons: Vec<String> = merges.iter().map(|m| m.reason.to_owned()).collect();
    // The last merge into an entity has its schema.
    let schemata: BTreeMap<&str, &str> =
        merges.iter().map(|m| (m.kept.as_str(), m.schema.as_str())).collect();
    let (roots, schemata): (Vec<String>, Vec<String>) =
        schemata.into_iter().map(|(id, schema)| (id.to_owned(), schema.to_owned())).unzip();
    sqlx::query!(
        "UPDATE graph.entity e SET merged_into = m.kept \
         FROM unnest($1::varchar[], $2::varchar[]) AS m(merged, kept) WHERE e.id = m.merged",
        &merged,
        &kept,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE graph.entity e SET schema = m.schema \
         FROM unnest($1::varchar[], $2::varchar[]) AS m(id, schema) WHERE e.id = m.id",
        &roots,
        &schemata,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO graph.merge_log (id, case_id, kept_id, merged_id, actor, reason, ts) \
         SELECT id, $5, kept, merged, $6, reason, $7 \
         FROM unnest($1::varchar[], $2::varchar[], $3::varchar[], $4::text[]) AS m(id, kept, merged, reason)",
        &ids,
        &kept,
        &merged,
        &reasons,
        case_id,
        SYSTEM,
        now(),
    )
    .execute(&mut *conn)
    .await?;
    let logged = merges.iter().zip(&ids);
    Ok(logged
        .map(|(m, id)| merge_entry(SYSTEM, case_id, &m.kept, id, &m.merged, m.reason, &m.schema))
        .collect())
}

/// Record weak matches as open suggestions (GRAPH-003), or raise the score of those there are.
async fn write_suggestions(conn: &mut PgConnection, case_id: &str, found: &[Suggestion]) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let ids = new_ids(found.len());
    let a: Vec<String> = found.iter().map(|s| s.a.clone()).collect();
    let b: Vec<String> = found.iter().map(|s| s.b.clone()).collect();
    let reasons: Vec<String> = found.iter().map(|s| s.reason.to_owned()).collect();
    let scores: Vec<f32> = found.iter().map(|s| s.score).collect();
    sqlx::query!(
        "INSERT INTO graph.merge_suggestion AS s (id, case_id, entity_a, entity_b, reason, score) \
         SELECT id, $6, a, b, reason, score \
         FROM unnest($1::varchar[], $2::varchar[], $3::varchar[], $4::text[], $5::real[]) AS n(id, a, b, reason, score) \
         ON CONFLICT (entity_a, entity_b) DO UPDATE \
           SET reason = excluded.reason, score = excluded.score, updated_at = $7 \
           WHERE s.status = 'open' AND s.score < excluded.score",
        &ids,
        &a,
        &b,
        &reasons,
        &scores,
        case_id,
        now(),
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

// Reads for the API

/// An open suggestion with its two entities.
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestionView {
    pub suggestion: MergeSuggestion,
    pub a: Entity,
    pub b: Entity,
}

pub(crate) async fn get_suggestion(
    conn: &mut PgConnection,
    id: &str,
    lock: bool,
) -> Result<Option<MergeSuggestion>> {
    Ok(if lock {
        sqlx::query_as!(
            MergeSuggestion,
            "SELECT id, case_id, entity_a, entity_b, reason, score, status, created_at, updated_at \
             FROM graph.merge_suggestion WHERE id = $1 FOR UPDATE",
            id,
        )
        .fetch_optional(&mut *conn)
        .await?
    } else {
        sqlx::query_as!(
            MergeSuggestion,
            "SELECT id, case_id, entity_a, entity_b, reason, score, status, created_at, updated_at \
             FROM graph.merge_suggestion WHERE id = $1",
            id,
        )
        .fetch_optional(&mut *conn)
        .await?
    })
}

/// Open suggestions whose two entities both still stand on their own, best first.
pub async fn list_suggestions(
    conn: &mut PgConnection,
    case_id: &str,
    limit: usize,
) -> Result<Vec<SuggestionView>> {
    let rows = sqlx::query_as!(
        MergeSuggestion,
        "SELECT id, case_id, entity_a, entity_b, reason, score, status, created_at, updated_at \
         FROM graph.merge_suggestion WHERE case_id = $1 AND status = 'open' \
         ORDER BY score DESC, created_at, id",
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<String> = rows
        .iter()
        .flat_map(|s| [s.entity_a.clone(), s.entity_b.clone()])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let entities: HashMap<String, Entity> =
        entities_by_id(conn, &ids).await?.into_iter().map(|e| (e.id.clone(), e)).collect();
    let mut out = Vec::new();
    for s in rows {
        let (Some(a), Some(b)) = (entities.get(&s.entity_a), entities.get(&s.entity_b)) else { continue };
        if a.merged_into.is_some() || b.merged_into.is_some() {
            continue;
        }
        let (a, b) = (a.clone(), b.clone());
        out.push(SuggestionView { suggestion: s, a, b });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// Accept (merge the two, keeping the older) or reject (keep them apart) an open suggestion.
/// Accepting a pair that is already one (merged some other way) just closes the suggestion.
pub async fn decide_suggestion(
    conn: &mut PgConnection,
    case_id: &str,
    suggestion_id: &str,
    accept: bool,
    actor: &str,
) -> Result<MergeSuggestion> {
    match get_suggestion(conn, suggestion_id, false).await? {
        Some(found) if found.case_id == case_id => {}
        _ => return Err(GraphError::new(404, "suggestion not found")),
    }
    lock_case(conn, case_id).await?;
    let Some(mut suggestion) = get_suggestion(conn, suggestion_id, true).await? else {
        return Err(GraphError::new(404, "suggestion not found"));
    };
    if suggestion.status != "open" {
        return Err(GraphError::new(409, format!("this suggestion was already {}", suggestion.status)));
    }
    let roots = roots_of(conn, [suggestion.entity_a.as_str(), suggestion.entity_b.as_str()]).await?;
    let same = roots[&suggestion.entity_a] == roots[&suggestion.entity_b];
    if !accept && same {
        return Err(GraphError::new(
            409,
            "these entities were merged already; undo that merge to keep them apart",
        ));
    }
    if accept && !same {
        let a = entity(conn, &suggestion.entity_a).await?;
        let b = entity(conn, &suggestion.entity_b).await?;
        let (kept, gone) = if (a.created_at, &a.id) <= (b.created_at, &b.id) { (a, b) } else { (b, a) };
        merge(
            conn,
            &kept.id,
            &gone.id,
            actor,
            &format!("suggestion: {}", suggestion.reason),
            Some(&suggestion.id),
        )
        .await?;
    }
    suggestion.status = if accept { "accepted" } else { "rejected" }.to_owned();
    suggestion.updated_at = now();
    sqlx::query!(
        "UPDATE graph.merge_suggestion SET status = $2, updated_at = $3 WHERE id = $1",
        suggestion.id,
        suggestion.status,
        suggestion.updated_at,
    )
    .execute(&mut *conn)
    .await?;
    if !accept {
        audit::append(
            conn,
            Entry::new(actor, "entity.keep_apart")
                .case(case_id)
                .subject("entity", &suggestion.entity_a)
                .details(obj(json!({"suggestion_id": suggestion.id, "other_id": suggestion.entity_b}))),
        )
        .await?;
    }
    Ok(suggestion)
}

/// Every merge into the entity or into anything merged into it, undone ones included, newest
/// first, with the merged entity.
pub async fn merges_of(conn: &mut PgConnection, entity_id: &str) -> Result<Vec<(MergeLog, Entity)>> {
    let members = cluster_of(conn, entity_id).await?;
    let logs = sqlx::query_as!(
        MergeLog,
        "SELECT id, case_id, kept_id, merged_id, actor, reason, suggestion_id, ts, undone_at FROM graph.merge_log \
         WHERE kept_id = ANY($1::varchar[]) OR merged_id = $2 ORDER BY ts DESC, id DESC",
        &members as &[String],
        entity_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<String> = logs.iter().map(|l| l.merged_id.clone()).collect();
    let entities: HashMap<String, Entity> =
        entities_by_id(conn, &ids).await?.into_iter().map(|e| (e.id.clone(), e)).collect();
    Ok(logs.into_iter().filter_map(|l| entities.get(&l.merged_id).cloned().map(|e| (l, e))).collect())
}
