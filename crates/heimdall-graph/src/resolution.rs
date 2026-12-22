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
use crate::models::{Entity, MergeLog, MergeSuggestion};
use crate::service::{
    Audit, SAME_AVATAR, cluster_of, clusters_of, compatible, entities_by_id, get_entity_locked,
    get_entity_row, is_a, key_of, lock_case, now, obj, own_props, recompute_fingerprint, refresh_entity,
    root_of, roots_of, set_fingerprint,
};

pub const SYSTEM: &str = "system";
/// Why two companies merged that share a register number but not a fingerprint.
const SAME_NUMBER: &str = "same register number";
/// Strong merges per write; a write rarely makes more than one.
pub const MAX_ROUNDS: usize = 50;

/// Weak matches (GRAPH-003): the properties both entities must share a value of, by group.
const GROUP_OF: [(&str, &str); 7] = [
    ("name", "name"),
    ("birthDate", "birthDate"),
    ("country", "country"),
    ("jurisdiction", "country"),
    ("address", "address"),
    ("phone", "phone"),
    ("email", "email"),
];

/// The rules a weak match must meet, best first. A name alone is too common to suggest anything.
pub const RULES: [(&[&str], f32, &str); 5] = [
    (&["name", "birthDate"], 0.9, "same name and birth date"),
    (&["phone"], 0.8, "same phone number"),
    (&["email"], 0.8, "same email"),
    (&["name", "address"], 0.7, "same name and address"),
    (&["name", "country"], 0.6, "same name and country"),
];

/// The rule of [`suggest_same_avatar`]: score and reason.
pub const SAME_AVATAR_RULE: (f32, &str) = (0.6, "same avatar");

/// The properties of which every rule in [`RULES`] needs one.
const ANCHORS: [&str; 3] = ["name", "phone", "email"];

fn group_of(prop: &str) -> Option<&'static str> {
    GROUP_OF.iter().find(|(p, _)| *p == prop).map(|(_, g)| *g)
}

fn pair(a: &str, b: &str) -> (String, String) {
    if a < b { (a.to_owned(), b.to_owned()) } else { (b.to_owned(), a.to_owned()) }
}

async fn entity(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    get_entity_row(conn, entity_id)
        .await?
        .ok_or_else(|| GraphError::new(404, format!("no such entity: {entity_id}")))
}

async fn entity_locked(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    get_entity_locked(conn, entity_id)
        .await?
        .ok_or_else(|| GraphError::new(404, format!("no such entity: {entity_id}")))
}

/// True when the operator rejected, split or un-merged any pair across the two clusters.
async fn kept_apart(conn: &mut PgConnection, a: &[String], b: &[String]) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "SELECT id FROM graph.merge_suggestion WHERE status = 'rejected' AND \
         ((entity_a = ANY($1::varchar[]) AND entity_b = ANY($2::varchar[])) OR \
          (entity_a = ANY($2::varchar[]) AND entity_b = ANY($1::varchar[]))) LIMIT 1",
        a,
        b,
    )
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

async fn fingerprints(conn: &mut PgConnection, members: &[String]) -> Result<BTreeSet<String>> {
    Ok(sqlx::query_scalar!(
        r#"SELECT fingerprint AS "fingerprint!" FROM graph.entity WHERE id = ANY($1::varchar[]) AND fingerprint IS NOT NULL"#,
        members,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .filter(|fp| !fp.is_empty())
    .collect())
}

async fn keep_apart(conn: &mut PgConnection, case_id: &str, a: &str, b: &str, reason: &str) -> Result<()> {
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

/// Rebuild the edges of every entity whose statements name one of `ids`, so they point at the
/// right root after a merge, undo or split.
async fn refresh_referrers(conn: &mut PgConnection, case_id: &str, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let holders = sqlx::query_scalar!(
        "SELECT DISTINCT entity_id FROM graph.statement WHERE case_id = $1 AND prop_type = 'entity' \
         AND value = ANY($2::text[]) AND retracted_at IS NULL",
        case_id,
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let roots: BTreeSet<String> = roots_of(conn, holders).await?.into_values().collect();
    for root in roots {
        refresh_entity(conn, &root).await?;
    }
    Ok(())
}

/// Set the schema of the entity and of everything it is merged into, from their own schemata and
/// the schemata of what is (still) merged into them.
async fn recompute_schema(conn: &mut PgConnection, entity_id: &str) -> Result<()> {
    let mut current = Some(entity_id.to_owned());
    while let Some(id) = current {
        let e = entity(conn, &id).await?;
        let children = sqlx::query_scalar!("SELECT schema FROM graph.entity WHERE merged_into = $1", id)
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
    merge_audited(conn, kept_id, merged_id, actor, reason, suggestion_id, &mut Audit::Now).await
}

async fn merge_audited(
    conn: &mut PgConnection,
    kept_id: &str,
    merged_id: &str,
    actor: &str,
    reason: &str,
    suggestion_id: Option<&str>,
    audit: &mut Audit,
) -> Result<Merged> {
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
    refresh_referrers(conn, &kept.case_id, &moved).await?;
    audit
        .record(
            conn,
            Entry::new(actor, "entity.merge").case(&kept.case_id).subject("entity", &kept.id).details(obj(
                json!({
                    "merge_id": log.id,
                    "merged_id": other.id,
                    "reason": reason,
                    "schema": kept.schema,
                }),
            )),
        )
        .await?;
    Ok(Merged { log, kept })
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
    let moved = cluster_of(conn, &merged.id).await?;
    refresh_referrers(conn, &log.case_id, &moved).await?;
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
         evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status \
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
    let mut new = Entity {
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
        sqlx::query!(
            "INSERT INTO graph.statement (key, entity_id, case_id, prop, prop_type, value, value_norm, lang, \
             origin, adapter, run_id, evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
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
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!("UPDATE graph.statement SET retracted_at = $2 WHERE id = ANY($1::bigint[])", &wanted, at)
        .execute(&mut *conn)
        .await?;
    fill_fingerprint(conn, &mut new).await?;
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

/// An entity created without its strong identifier (added later, or split off) gets its
/// fingerprint once its statements carry one.
async fn fill_fingerprint(conn: &mut PgConnection, entity: &mut Entity) -> Result<()> {
    if entity.fingerprint.is_some() {
        return Ok(());
    }
    let props = own_props(conn, &entity.id).await?;
    if let Ok(Some(fp)) = heimdall_ftm::fingerprint(&entity.base_schema, &props) {
        set_fingerprint(conn, &entity.id, Some(&fp)).await?;
        entity.fingerprint = Some(fp);
    }
    Ok(())
}

async fn has_live(conn: &mut PgConnection, members: &[String]) -> Result<bool> {
    Ok(sqlx::query_scalar!(
        "SELECT id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND retracted_at IS NULL \
         AND (ai_status IS NULL OR ai_status = 'accepted') LIMIT 1",
        members,
    )
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

/// Pivot forms of the cluster's live values, by property.
async fn norms(
    conn: &mut PgConnection,
    members: &[String],
    props: &[&str],
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let props: Vec<String> = props.iter().map(|p| (*p).to_owned()).collect();
    let rows = sqlx::query!(
        r#"SELECT prop, value_norm AS "value_norm!" FROM graph.statement WHERE entity_id = ANY($1::varchar[])
           AND prop = ANY($2::varchar[]) AND value_norm IS NOT NULL AND retracted_at IS NULL
           AND (ai_status IS NULL OR ai_status = 'accepted')"#,
        members,
        &props,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        out.entry(row.prop).or_default().insert(row.value_norm);
    }
    Ok(out)
}

/// (entity, prop) of other entities in the case holding one of `norms` in the same property.
async fn holders(
    conn: &mut PgConnection,
    case_id: &str,
    norms: &BTreeMap<String, BTreeSet<String>>,
    exclude: &[String],
) -> Result<Vec<(String, String)>> {
    if norms.is_empty() {
        return Ok(Vec::new());
    }
    // One (prop, value) pair per row: the same match as Python's OR of `prop = p AND value_norm IN (...)`.
    // The values are looked up first, on their own: left to choose, Postgres reads the whole case
    // while it has no statistics for it, which is always so inside a big import.
    let (props, values): (Vec<String>, Vec<String>) =
        norms.iter().flat_map(|(p, vs)| vs.iter().map(move |v| (p.clone(), v.clone()))).unzip();
    let rows = sqlx::query!(
        r#"WITH same AS MATERIALIZED (
               SELECT entity_id, case_id, prop, value_norm FROM graph.statement
               WHERE value_norm = ANY($4::text[]) AND retracted_at IS NULL
                 AND (ai_status IS NULL OR ai_status = 'accepted')
           )
           SELECT DISTINCT st.entity_id AS "entity_id!", st.prop AS "prop!" FROM same st
           JOIN unnest($3::varchar[], $4::text[]) AS want(prop, norm) ON st.prop = want.prop AND st.value_norm = want.norm
           WHERE st.case_id = $1 AND NOT (st.entity_id = ANY($2::varchar[]))"#,
        case_id,
        exclude,
        &props,
        &values,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.entity_id, r.prop)).collect())
}

/// Which of `props` the entities `among` share a value of with `norms`, as [`holders`] gives them.
async fn sharers(
    conn: &mut PgConnection,
    norms: &BTreeMap<String, BTreeSet<String>>,
    among: &[String],
) -> Result<Vec<(String, String)>> {
    if norms.is_empty() || among.is_empty() {
        return Ok(Vec::new());
    }
    let props: Vec<String> = norms.keys().cloned().collect();
    let rows = sqlx::query!(
        r#"SELECT entity_id, prop, value_norm AS "value_norm!" FROM graph.statement
           WHERE entity_id = ANY($1::varchar[]) AND prop = ANY($2::varchar[]) AND value_norm IS NOT NULL
             AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')"#,
        among,
        &props,
    )
    .fetch_all(&mut *conn)
    .await?;
    let shared = rows.into_iter().filter(|r| norms.get(&r.prop).is_some_and(|n| n.contains(&r.value_norm)));
    Ok(shared.map(|r| (r.entity_id, r.prop)).collect())
}

/// The numbers these entities have in their countries' company registers, each read from one
/// entity's own values.
async fn register_numbers(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for id in ids {
        if let Some(number) = heimdall_ftm::register_number(&own_props(conn, id).await?) {
            out.push((id.clone(), number));
        }
    }
    Ok(out)
}

/// Companies of the case with the register number of one of `members`. An LEI is the stronger
/// identifier (03 §3), so a company known by its LEI has another fingerprint than the same company
/// known by its number alone; this is what brings the two together. A number that repeats within its
/// country (a German one, between courts) says too little for that, whichever source wrote it.
async fn same_register_number(
    conn: &mut PgConnection,
    case_id: &str,
    members: &[String],
) -> Result<Vec<String>> {
    let mine: BTreeSet<String> = register_numbers(conn, members)
        .await?
        .into_iter()
        .map(|(_, number)| number)
        .filter(|key| key.split_once(':').is_some_and(|(place, _)| heimdall_ftm::numbers_are_national(place)))
        .collect();
    if mine.is_empty() {
        return Ok(Vec::new());
    }
    // A number written with spaces or dots also finds the one stored plainly.
    let mut numbers = norms(conn, members, &["registrationNumber"]).await?;
    let plain = mine.iter().filter_map(|key| key.split_once(':')).map(|(_, number)| number.to_lowercase());
    numbers.entry("registrationNumber".to_owned()).or_default().extend(plain);
    let ids: BTreeSet<String> =
        holders(conn, case_id, &numbers, members).await?.into_iter().map(|(id, _)| id).collect();
    let found = register_numbers(conn, &ids.into_iter().collect::<Vec<_>>()).await?;
    Ok(found.into_iter().filter(|(_, number)| mine.contains(number)).map(|(id, _)| id).collect())
}

/// Another entity of the case that is the same thing by a strong identifier, with the reason.
async fn strong_match(conn: &mut PgConnection, root: &Entity) -> Result<Option<(Entity, &'static str)>> {
    let members = cluster_of(conn, &root.id).await?;
    let fps = fingerprints(conn, &members).await?;
    let mut candidates: Vec<(String, &'static str)> = Vec::new();
    let add = |candidates: &mut Vec<(String, &'static str)>, eid: String, reason: &'static str| {
        if !candidates.iter().any(|(e, _)| *e == eid) {
            candidates.push((eid, reason));
        }
    };
    if !fps.is_empty() {
        let fps_list: Vec<String> = fps.iter().cloned().collect();
        let rows = sqlx::query_scalar!(
            "SELECT id FROM graph.entity WHERE case_id = $1 AND fingerprint = ANY($2::varchar[]) \
             AND NOT (id = ANY($3::varchar[]))",
            root.case_id,
            &fps_list,
            &members as &[String],
        )
        .fetch_all(&mut *conn)
        .await?;
        for eid in rows {
            add(&mut candidates, eid, "same strong identifier");
        }
    }
    if root.schema == "LegalEntity" || is_a(&root.schema, "Organization") {
        for eid in same_register_number(conn, &root.case_id, &members).await? {
            add(&mut candidates, eid, SAME_NUMBER);
        }
    }
    if is_a(&root.schema, "LegalEntity") {
        let emails = norms(conn, &members, &["email"]).await?;
        for (eid, _) in holders(conn, &root.case_id, &emails, &members).await? {
            add(&mut candidates, eid, "same email");
        }
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    let roots = roots_of(conn, candidates.iter().map(|(e, _)| e.clone())).await?;
    let mut by_root: Vec<(String, &'static str)> = Vec::new();
    for (eid, reason) in &candidates {
        let r = &roots[eid];
        if *r != root.id && !by_root.iter().any(|(x, _)| x == r) {
            by_root.push((r.clone(), reason));
        }
    }
    let ids: Vec<String> = by_root.iter().map(|(r, _)| r.clone()).collect();
    let mut others = entities_by_id(conn, &ids).await?;
    others.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    for other in others {
        let reason = by_root.iter().find(|(r, _)| *r == other.id).map_or("", |(_, reason)| reason);
        if compatible(&root.schema, &other.schema).is_none() {
            continue;
        }
        let other_members = cluster_of(conn, &other.id).await?;
        if !has_live(conn, &other_members).await? {
            continue; // only AI proposals so far (AI-001)
        }
        if reason == "same email" {
            let theirs = fingerprints(conn, &other_members).await?;
            if !fps.is_empty() && !theirs.is_empty() && fps.is_disjoint(&theirs) {
                continue; // different strong identifiers: two things that share a mailbox
            }
        }
        if reason == SAME_NUMBER {
            let (mine, theirs) = (
                norms(conn, &members, &["leiCode"]).await?,
                norms(conn, &other_members, &["leiCode"]).await?,
            );
            if let (Some(mine), Some(theirs)) = (mine.get("leiCode"), theirs.get("leiCode"))
                && mine.is_disjoint(theirs)
            {
                continue; // two LEIs are two companies, whatever number they were filed under
            }
        }
        if kept_apart(conn, &members, &other_members).await? {
            continue;
        }
        return Ok(Some((other, reason)));
    }
    Ok(None)
}

/// Record weak matches of `root` as open suggestions (GRAPH-003).
async fn suggest(conn: &mut PgConnection, root: &Entity) -> Result<()> {
    let members = cluster_of(conn, &root.id).await?;
    let props: Vec<&str> = GROUP_OF.iter().map(|(p, _)| *p).collect();
    let mine = norms(conn, &members, &props).await?;
    if mine.is_empty() {
        return Ok(());
    }
    // Every rule needs a shared name, phone or email, so only entities sharing one are looked at for
    // the rest: in a big case thousands share a country.
    let (anchors, others): (BTreeMap<_, _>, BTreeMap<_, _>) =
        mine.into_iter().partition(|(prop, _)| ANCHORS.contains(&prop.as_str()));
    let anchored = holders(conn, &root.case_id, &anchors, &members).await?;
    let roots = roots_of(conn, anchored.iter().map(|(eid, _)| eid.clone())).await?;
    let candidates: BTreeSet<String> = roots.values().filter(|r| **r != root.id).cloned().collect();
    if candidates.is_empty() {
        return Ok(());
    }
    let clusters = clusters_of(conn, candidates).await?;
    let root_of: HashMap<&str, &str> =
        clusters.iter().flat_map(|(r, ids)| ids.iter().map(|id| (id.as_str(), r.as_str()))).collect();
    let among: Vec<String> = clusters.values().flatten().cloned().collect();
    let mut groups: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    for (eid, prop) in anchored.into_iter().chain(sharers(conn, &others, &among).await?) {
        if let (Some(root), Some(group)) = (root_of.get(eid.as_str()), group_of(&prop)) {
            groups.entry((*root).to_owned()).or_default().insert(group);
        }
    }
    let fps = fingerprints(conn, &members).await?;
    let ids: Vec<String> = groups.keys().cloned().collect();
    for other in entities_by_id(conn, &ids).await? {
        let found = &groups[&other.id];
        let Some((_, score, reason)) =
            RULES.iter().find(|(needs, _, _)| needs.iter().all(|g| found.contains(g)))
        else {
            continue;
        };
        if compatible(&root.schema, &other.schema).is_none() {
            continue;
        }
        let other_members = cluster_of(conn, &other.id).await?;
        let theirs = fingerprints(conn, &other_members).await?;
        if !fps.is_empty() && !theirs.is_empty() && fps.is_disjoint(&theirs) {
            continue;
        }
        if kept_apart(conn, &members, &other_members).await? {
            continue;
        }
        open_suggestion(conn, &root.case_id, &root.id, &other.id, reason, *score).await?;
    }
    Ok(())
}

/// Record a weak match as an open suggestion, or raise the score of the one there is.
async fn open_suggestion(
    conn: &mut PgConnection,
    case_id: &str,
    a: &str,
    b: &str,
    reason: &str,
    score: f32,
) -> Result<()> {
    let (first, second) = pair(a, b);
    sqlx::query!(
        "INSERT INTO graph.merge_suggestion AS s (id, case_id, entity_a, entity_b, reason, score) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (entity_a, entity_b) DO UPDATE \
               SET reason = excluded.reason, score = excluded.score, updated_at = $7 \
               WHERE s.status = 'open' AND s.score < excluded.score",
        new_id(),
        case_id,
        first,
        second,
        reason,
        score,
        now(),
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Suggest merging the two accounts of a live [`SAME_AVATAR`] link (INV-003). The one weak rule that
/// holds between different strong identifiers: accounts on two platforms always have those, and one
/// person using both is what a shared avatar hints at. Never merges on its own.
async fn suggest_same_avatar(conn: &mut PgConnection, link: &Entity) -> Result<()> {
    let props = own_props(conn, &link.id).await?;
    for subject in props.get("subject") {
        for object in props.get("object") {
            let roots = roots_of(conn, [subject.as_str(), object.as_str()]).await?;
            let (a, b) = (&roots[subject], &roots[object]);
            if a == b {
                continue;
            }
            let (a, b) = (entity(conn, a).await?, entity(conn, b).await?);
            let (a_members, b_members) = (cluster_of(conn, &a.id).await?, cluster_of(conn, &b.id).await?);
            if compatible(&a.schema, &b.schema).is_none()
                || !has_live(conn, &a_members).await?
                || !has_live(conn, &b_members).await?
                || kept_apart(conn, &a_members, &b_members).await?
            {
                continue;
            }
            let (score, reason) = SAME_AVATAR_RULE;
            open_suggestion(conn, &link.case_id, &a.id, &b.id, reason, score).await?;
        }
    }
    Ok(())
}

/// Run entity resolution for an entity that just got statements: merge it with any entity of the
/// case that has the same strong identifier (the older one is kept), then record weak matches as
/// suggestions. Returns the root that now carries the entity. [`crate::service::write_entity`]
/// calls it; call it again when AI proposals are accepted.
pub async fn resolve_entity(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    resolve_audited(conn, entity_id, &mut Audit::Now).await
}

/// [`resolve_entity`], with its merges audited when `audit` says.
pub(crate) async fn resolve_audited(
    conn: &mut PgConnection,
    entity_id: &str,
    audit: &mut Audit,
) -> Result<Entity> {
    let mut first = entity(conn, entity_id).await?;
    lock_case(conn, &first.case_id).await?;
    fill_fingerprint(conn, &mut first).await?;
    let root_id = root_of(conn, entity_id).await?;
    let mut root = entity(conn, &root_id).await?;
    for _ in 0..MAX_ROUNDS {
        let Some((other, reason)) = strong_match(conn, &root).await? else { break };
        let (kept, gone) = if (root.created_at, &root.id) <= (other.created_at, &other.id) {
            (&root, &other)
        } else {
            (&other, &root)
        };
        let (kept, gone) = (kept.id.clone(), gone.id.clone());
        root = merge_audited(conn, &kept, &gone, SYSTEM, reason, None, audit).await?.kept;
    }
    if root.schema == SAME_AVATAR {
        suggest_same_avatar(conn, &root).await?;
    } else {
        suggest(conn, &root).await?;
    }
    refresh_entity(conn, &root.id).await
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
