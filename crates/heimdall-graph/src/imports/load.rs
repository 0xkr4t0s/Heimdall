//! A batch stated in a case.

use std::collections::{BTreeMap, HashMap, HashSet};

use heimdall_core::new_id;
use heimdall_store::audit::{self, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use super::prepare::{Entity, Held, Prepared, Statement, ids_to_look_up, import_ids, prepare};
use super::{Batch, Import, ImportReport, get};
use crate::error::{GraphError, Result};
use crate::resolution::{SuggestionLimits, resolve_many};
use crate::service::{Origin, check_evidence, lock_case, now, obj};

/// Rows sent to the database in one statement.
pub(super) const CHUNK: usize = 5_000;

/// What one load suggests at most. A name or phone number on more rows than this is a placeholder or a
/// switchboard, and nobody goes through more pairs than that.
pub(super) const SUGGESTIONS: SuggestionLimits = SuggestionLimits { shared_by: 50, most: 2_000 };

/// What is loaded.
#[derive(Debug, Clone, Copy)]
pub struct Load<'a> {
    /// What was read, `ftm` for an entity stream: up to 20 characters.
    pub kind: &'a str,
    /// The file: a live evidence item of the case.
    pub evidence_sha256: &'a str,
    /// The name under which the ids of several files are one set of ids.
    pub source: Option<&'a str>,
}

/// State the batch's entities as the operator's (03 §5.1): origin `operator`, confidence 1.0, the file
/// as evidence, each statement linked to this import and its place in the file.
///
/// The file's ids become the case's:
/// 1. an id the case already has is that entity, so an export can be edited and brought back;
/// 2. an entity with a strong identifier (03 §3) gets the id that identifier gives it here;
/// 3. any other gets `hd-i-` + SHA-1 of (case, source, id in the file). Without a `source` it is
///    the file, so equal ids in two files are two entities; files imported under one `source`
///    share their ids, for a new edition of a dataset or a stream cut into parts.
///
/// Whatever can't be stated is left out and reported: a value its type can't hold, a property or
/// schema the model doesn't have, a reference to an entity that is neither in the file nor in the
/// case. Everything else is loaded. Loading the same file again adds nothing, but both imports then
/// state it.
///
/// Entity resolution runs once everything is stated (GRAPH-003). The caller's transaction holds the
/// case's graph lock until it ends.
pub async fn load(conn: &mut PgConnection, case_id: &str, batch: Batch, what: Load<'_>) -> Result<Import> {
    if let Some(why) = batch.why_empty() {
        return Err(GraphError::new(422, format!("no entities in this file ({why})")));
    }
    let Load { kind, evidence_sha256, source } = what;
    lock_case(conn, case_id).await?;
    check_evidence(conn, case_id, Some(evidence_sha256)).await?;
    plan_for_growth(conn).await?;
    let import_ids = import_ids(&batch, case_id, evidence_sha256, source);
    let in_case = held(conn, case_id, &ids_to_look_up(&batch, &import_ids)).await?;
    let prepared = {
        let (case_id, sha256) = (case_id.to_owned(), evidence_sha256.to_owned());
        tokio::task::spawn_blocking(move || prepare(batch, &case_id, &sha256, &import_ids, &in_case))
            .await
            .map_err(|err| sqlx::Error::Io(std::io::Error::other(err)))?
    };
    let Prepared { entities, statements, lines, skipped, problems } = prepared;

    let id = new_id();
    let at = now();
    let actor = Origin::Operator.as_str();
    sqlx::query!(
        "INSERT INTO graph.import (id, case_id, kind, evidence_sha256, source, actor, created_at, report) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, '{}')",
        id,
        case_id,
        kind,
        evidence_sha256,
        source,
        actor,
        at,
    )
    .execute(&mut *conn)
    .await?;
    let shown = shown(conn, &entities).await?;
    // Every row written is checked against the tables it points to. Those checks keep one plan: made
    // anew for each row, they take longer than the writing.
    sqlx::query("SET LOCAL plan_cache_mode = auto").execute(&mut *conn).await?;
    write_entities(conn, case_id, &entities, at).await?;
    let new = write_statements(conn, case_id, &id, evidence_sha256, &entities, &statements, at).await?;
    sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan").execute(&mut *conn).await?;

    let mut report = ImportReport {
        lines,
        skipped,
        statements: new.iter().sum(),
        problems: problems.listed,
        problems_total: problems.total,
        ..ImportReport::default()
    };
    report.problems.sort_by(|a, b| (&a.sheet, a.line).cmp(&(&b.sheet, b.line)));
    let mut touched = Vec::new();
    for (entity, new) in entities.iter().zip(&new) {
        match (shown.contains(&entity.id), new) {
            (true, 0) => report.unchanged += 1,
            (true, _) => report.updated += 1,
            (false, _) => report.created += 1,
        }
        if *new > 0 {
            touched.push(entity.id.clone());
        }
    }
    // In the order of the file: where two companies claim one number, the first gets it.
    let resolved = resolve_many(conn, case_id, &touched, Some(SUGGESTIONS)).await?;
    report.merged = resolved.merged;
    report.suggested = resolved.suggested;
    report.suggestions_left_out = resolved.suggestions_left_out;
    sqlx::query!(
        "UPDATE graph.import SET report = $2 WHERE id = $1",
        id,
        serde_json::to_value(&report).unwrap_or_default(),
    )
    .execute(&mut *conn)
    .await?;
    refresh_statistics(conn, statements.len()).await?;
    // Last, because an append holds the one lock of the audit chain until the transaction ends.
    for entry in resolved.audit {
        audit::append(conn, entry).await?;
    }
    let mut details = counts(&report);
    details.extend(obj(json!({"import_id": id, "kind": kind, "source": source})));
    let entry = Entry::new(actor, "graph.import").case(case_id).subject("evidence", evidence_sha256);
    audit::append(conn, entry.details(details)).await?;
    get(conn, &id).await
}

/// The report's numbers, without what the problems say.
fn counts(report: &ImportReport) -> Map<String, Value> {
    let mut counts = obj(serde_json::to_value(report).unwrap_or_default());
    counts.remove("problems");
    if let Some(total) = counts.remove("problems_total") {
        counts.insert("problems".to_owned(), total);
    }
    counts
}

/// Until the transaction ends, plan each query for the tables as they are now, and by index. A
/// load fills them faster than Postgres's statistics follow: a plan kept from when they were small
/// (a first import into an empty graph) reads them whole. The search indexes over text take their
/// new entries in bigger portions.
pub(super) async fn plan_for_growth(conn: &mut PgConnection) -> Result<()> {
    for setting in [
        // What this connection planned earlier, before any of this was said.
        "DISCARD PLANS",
        "SET LOCAL plan_cache_mode = force_custom_plan",
        "SET LOCAL enable_seqscan = off",
        // A plan that has to read a table whole all the same counts as so dear that Postgres would
        // compile it, which takes longer than running it.
        "SET LOCAL jit = off",
        "SET LOCAL gin_pending_list_limit = '64MB'",
        "SET LOCAL work_mem = '64MB'",
    ] {
        sqlx::query(setting).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Tell Postgres how big the tables are by now, when that changed by many rows: whoever looks at the case
/// next would else wait for minutes.
pub(super) async fn refresh_statistics(conn: &mut PgConnection, changed: usize) -> Result<()> {
    if changed >= CHUNK {
        sqlx::query("SELECT graph.refresh_statistics()").execute(&mut *conn).await?;
    }
    Ok(())
}

/// Those of `ids` the case has.
pub(super) async fn held(
    conn: &mut PgConnection,
    case_id: &str,
    ids: &[String],
) -> Result<HashMap<String, Held>> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let rows = sqlx::query!(
            r#"SELECT e.id, e.schema,
                      (e.id LIKE 'hd-i-%' AND e.merged_into IS NULL
                       AND NOT EXISTS (SELECT 1 FROM graph.entity c WHERE c.merged_into = e.id)
                       AND NOT EXISTS (SELECT 1 FROM graph.statement st
                                       WHERE st.entity_id = e.id AND st.retracted_at IS NULL)) AS "blank!"
               FROM graph.entity e WHERE e.id = ANY($1::varchar[]) AND e.case_id = $2"#,
            chunk,
            case_id,
        )
        .fetch_all(&mut *conn)
        .await?;
        out.extend(rows.into_iter().map(|r| (r.id, Held { schema: r.schema, blank: r.blank })));
    }
    Ok(out)
}

/// Those of the entities about which something is stated already.
pub(super) async fn shown(conn: &mut PgConnection, entities: &[Entity]) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for chunk in entities.chunks(CHUNK) {
        let ids: Vec<String> = chunk.iter().map(|e| e.id.clone()).collect();
        let rows = sqlx::query_scalar!(
            "SELECT DISTINCT entity_id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
             AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')",
            &ids,
        )
        .fetch_all(&mut *conn)
        .await?;
        out.extend(rows);
    }
    Ok(out)
}

async fn write_entities(
    conn: &mut PgConnection,
    case_id: &str,
    entities: &[Entity],
    at: OffsetDateTime,
) -> Result<()> {
    // An entity there already keeps its own schema, unless nothing is stated about it any more.
    for entity in entities.iter().filter(|e| e.blank) {
        sqlx::query!(
            "UPDATE graph.entity SET schema = $2, base_schema = $2 WHERE id = $1",
            entity.id,
            entity.schema,
        )
        .execute(&mut *conn)
        .await?;
    }
    let mut nth = 0;
    for chunk in entities.chunks(CHUNK) {
        let ids: Vec<String> = chunk.iter().map(|e| e.id.clone()).collect();
        let schemata: Vec<String> = chunk.iter().map(|e| e.schema.clone()).collect();
        let fingerprints: Vec<Option<String>> = chunk.iter().map(|e| e.fingerprint.clone()).collect();
        // A microsecond apart, so that "the older one is kept" goes by the order of the file.
        let made: Vec<OffsetDateTime> =
            (nth..).take(chunk.len()).map(|n| at + Duration::microseconds(n)).collect();
        nth += i64::try_from(chunk.len()).unwrap_or(0);
        sqlx::query!(
            "INSERT INTO graph.entity (id, case_id, schema, base_schema, caption, fingerprint, created_at, updated_at) \
             SELECT id, $5, schema, schema, '', fingerprint, made, made \
             FROM unnest($1::varchar[], $2::varchar[], $3::varchar[], $4::timestamptz[]) AS n(id, schema, fingerprint, made) \
             ON CONFLICT (id) DO UPDATE SET updated_at = excluded.updated_at, emptied = false",
            &ids,
            &schemata,
            &fingerprints as &[Option<String>],
            &made,
            case_id,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Write the statements and link each to the import. Returns how many are new, by entity.
async fn write_statements(
    conn: &mut PgConnection,
    case_id: &str,
    import_id: &str,
    evidence_sha256: &str,
    entities: &[Entity],
    statements: &[Statement],
    at: OffsetDateTime,
) -> Result<Vec<i64>> {
    let mut new = vec![0; entities.len()];
    for chunk in statements.chunks(CHUNK) {
        let keys: Vec<String> = chunk.iter().map(|st| st.key.clone()).collect();
        let ids: Vec<String> = chunk.iter().map(|st| entities[st.entity].id.clone()).collect();
        let props: Vec<String> = chunk.iter().map(|st| st.value.prop.clone()).collect();
        let types: Vec<String> = chunk.iter().map(|st| st.value.prop_type.name().to_owned()).collect();
        let values: Vec<String> = chunk.iter().map(|st| st.value.value.clone()).collect();
        let norms: Vec<Option<String>> = chunk.iter().map(|st| st.value.value_norm.clone()).collect();
        let written = sqlx::query!(
            r#"INSERT INTO graph.statement (key, entity_id, case_id, prop, prop_type, value, value_norm, origin,
                   evidence_sha256, confidence, observed_at, first_seen, last_seen, import_only)
               SELECT key, entity_id, $7, prop, prop_type, value, value_norm, 'operator', $8, 1.0, $9, $9, $9, true
               FROM unnest($1::varchar[], $2::varchar[], $3::varchar[], $4::varchar[], $5::text[], $6::text[])
                 WITH ORDINALITY AS n(key, entity_id, prop, prop_type, value, value_norm, at) ORDER BY at
               ON CONFLICT (key) WHERE retracted_at IS NULL DO UPDATE SET last_seen = $9, confidence = 1.0
               RETURNING id, key, (xmax = 0) AS "inserted!""#,
            &keys,
            &ids,
            &props,
            &types,
            &values,
            &norms as &[Option<String>],
            case_id,
            evidence_sha256,
            at,
        )
        .fetch_all(&mut *conn)
        .await?;
        let of: BTreeMap<&str, &Statement> = chunk.iter().map(|st| (st.key.as_str(), st)).collect();
        let (mut ids, mut sheets, mut lines) = (Vec::new(), Vec::new(), Vec::new());
        for row in written {
            let Some(statement) = of.get(row.key.as_str()) else { continue };
            new[statement.entity] += i64::from(row.inserted);
            ids.push(row.id);
            sheets.push(statement.place.sheet.as_deref().map(str::to_owned));
            lines.push(i32::try_from(statement.place.line).unwrap_or(i32::MAX));
        }
        sqlx::query!(
            "INSERT INTO graph.import_statement (import_id, statement_id, sheet, line) \
             SELECT $1, statement_id, sheet, line FROM unnest($2::bigint[], $3::text[], $4::integer[]) \
               AS n(statement_id, sheet, line)",
            import_id,
            &ids,
            &sheets as &[Option<String>],
            &lines,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(new)
}
