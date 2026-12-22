//! Statement writes (03 §5, GRAPH-002): the one write path for entities, used by `ctx.emit_entity`
//! and by the operator's API, ported from `heimdall/graph/service.py`. Every write is audited in
//! the same transaction (05 §3).
//!
//! Every graph change in a case (writes, merges, undo, split) first takes the case's graph lock, so
//! they run one at a time per case: entity resolution then always sees the entities an earlier write
//! created, and two merges can't deadlock over each other's rows.
//!
//! Merged entities (GRAPH-003/004) keep their own statements and point at the entity they were
//! merged into. The root of that chain carries the caption and edges of the whole cluster, and
//! references to any member resolve to the root. Writes aimed at a member stay on the member and
//! show on the root.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_core::canonical::canonical_json;
use heimdall_ftm::{CleanValue, IdentityError, PropertyType, Props, clean_props, model};
use heimdall_store::audit::{self, Entry};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::edges::{EdgeSpec, edges_for};
use crate::error::{GraphError, Result};
use crate::models::{Entity, Statement};
use crate::pytext::{prefix, repr};

/// Who stated something: an adapter, the operator, or an AI adapter (whose output is proposed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Adapter,
    Operator,
    Ai,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Adapter => "adapter",
            Self::Operator => "operator",
            Self::Ai => "ai",
        }
    }
}

/// The link between two accounts that show the same avatar (INV-003).
pub const SAME_AVATAR: &str = "HdSameAvatar";

/// Provenance shared by every statement of one write (GRAPH-002).
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub origin: Origin,
    /// The audit actor: `operator`, `adapter:<name>`.
    pub actor: String,
    pub adapter: Option<String>,
    pub run_id: Option<String>,
    pub evidence_sha256: Option<String>,
    pub confidence: f64,
    /// `proposed` for AI output until the operator accepts it (AI-001).
    pub ai_status: Option<String>,
    /// AI output: provider, model, prompt version (AI-002).
    pub ai_meta: Option<Map<String, Value>>,
}

impl Source {
    /// The operator's own statements (03 §6: confidence 1.0).
    pub fn operator() -> Self {
        Self {
            origin: Origin::Operator,
            actor: "operator".to_owned(),
            adapter: None,
            run_id: None,
            evidence_sha256: None,
            confidence: 1.0,
            ai_status: None,
            ai_meta: None,
        }
    }

    /// What `ctx.emit_entity` states with for an adapter run (`jobs/context.py`): an `ai` adapter's
    /// output is a proposal carrying its model and prompt; other kinds state as `adapter`. Without
    /// a confidence the adapter kind's default applies.
    pub fn for_run(
        adapter: &str,
        kind: &str,
        run_id: &str,
        evidence_sha256: Option<&str>,
        confidence: Option<f64>,
        ai_meta: Option<Map<String, Value>>,
    ) -> Self {
        let is_ai = kind == "ai";
        Self {
            origin: if is_ai { Origin::Ai } else { Origin::Adapter },
            actor: format!("adapter:{adapter}"),
            adapter: Some(adapter.to_owned()),
            run_id: Some(run_id.to_owned()),
            evidence_sha256: evidence_sha256.map(str::to_owned),
            confidence: confidence.unwrap_or_else(|| default_confidence(kind)),
            ai_status: is_ai.then(|| "proposed".to_owned()),
            ai_meta: if is_ai { ai_meta } else { None },
        }
    }

    fn is_proposal(&self) -> bool {
        self.ai_status.as_deref() == Some("proposed")
    }
}

/// Per property, per value as given: where in the evidence text an AI statement comes from
/// (AI-002), `{"quote", "start", "end"}`.
pub type Citations = BTreeMap<String, BTreeMap<String, Map<String, Value>>>;

/// What a write did.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteResult {
    /// The entity now showing the statements: the root, if resolution merged it.
    pub entity: Entity,
    pub created: bool,
    pub new_statements: i64,
}

/// The options of [`write_entity`] beyond the entity and its source.
pub struct WriteOptions<'a> {
    /// Add statements to this existing entity (e.g. one without a strong identifier) instead of
    /// the one the props identify.
    pub entity_id: Option<String>,
    /// The ID a new entity gets when it has no usable strong identifier, instead of a fresh `hd-u-`
    /// one ([`heimdall_ftm::record_id`]). With it, a malformed strong identifier is reported through
    /// `on_invalid` and doesn't fail the write: the value is stated, it just isn't the entity's key.
    pub unkeyed_id: Option<String>,
    /// Each AI statement's cited passage, added to its `ai_meta`.
    pub citations: Option<&'a Citations>,
    /// Values that can't be stored are reported here and skipped instead of failing the write.
    pub on_invalid: Option<&'a mut (dyn FnMut(String) + Send)>,
    /// Run entity resolution afterwards (the default).
    pub resolve: bool,
}

impl Default for WriteOptions<'_> {
    fn default() -> Self {
        Self { entity_id: None, unkeyed_id: None, citations: None, on_invalid: None, resolve: true }
    }
}

/// The confidence of an adapter's statements when it passes none (03 §6).
pub fn default_confidence(adapter_kind: &str) -> f64 {
    match adapter_kind {
        "browser" => 0.8,
        "ai" => 0.7,
        _ => 1.0,
    }
}

/// The current time as Postgres keeps it (microseconds), so a value written equals the value read.
pub(crate) fn now() -> OffsetDateTime {
    let now = heimdall_core::timeutil::utcnow();
    now - Duration::nanoseconds(i64::from(now.nanosecond() % 1000))
}

/// The statement key: one live statement per (entity, prop, value, origin, adapter, evidence).
/// Each extraction run's AI proposals are their own rows (ADR-0024), so for `ai` the run is part
/// of it.
pub fn key_of(
    entity_id: &str,
    prop: &str,
    value: &str,
    origin: &str,
    adapter: Option<&str>,
    evidence_sha256: Option<&str>,
    run_id: Option<&str>,
) -> String {
    let mut parts =
        vec![entity_id, prop, value, origin, adapter.unwrap_or(""), evidence_sha256.unwrap_or("")];
    if origin == "ai" {
        parts.push(run_id.unwrap_or(""));
    }
    let list = Value::Array(parts.into_iter().map(|p| Value::String(p.to_owned())).collect());
    hex::encode(Sha1::digest(canonical_json(&list).as_bytes()))
}

fn statement_key(entity_id: &str, value: &CleanValue, source: &Source) -> String {
    key_of(
        entity_id,
        &value.prop,
        &value.value,
        source.origin.as_str(),
        source.adapter.as_deref(),
        source.evidence_sha256.as_deref(),
        source.run_id.as_deref(),
    )
}

/// The first key of the case's graph lock ("GRAP"); the second is the case.
const GRAPH_LOCK: i32 = 0x4752_4150;

/// Serialise graph changes within one case until the transaction ends (re-entrant).
pub async fn lock_case(conn: &mut PgConnection, case_id: &str) -> Result<()> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1::int4, hashtext($2::text))", GRAPH_LOCK, case_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Each id mapped to the entity it was (transitively) merged into, or to itself. Unknown ids map
/// to themselves.
pub async fn roots_of<I, S>(conn: &mut PgConnection, ids: I) -> Result<BTreeMap<String, String>>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let wanted: Vec<String> = ids.into_iter().map(Into::into).collect::<BTreeSet<_>>().into_iter().collect();
    if wanted.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query!(
        r#"WITH RECURSIVE up(start, id, merged_into) AS (
               SELECT e.id, e.id, e.merged_into FROM graph.entity e WHERE e.id = ANY($1::varchar[])
             UNION ALL
               SELECT up.start, e.id, e.merged_into FROM up JOIN graph.entity e ON e.id = up.merged_into
           )
           SELECT start AS "start!", id AS "id!" FROM up WHERE merged_into IS NULL"#,
        &wanted as &[String],
    )
    .fetch_all(&mut *conn)
    .await?;
    let found: HashMap<String, String> = rows.into_iter().map(|r| (r.start, r.id)).collect();
    Ok(wanted
        .into_iter()
        .map(|i| {
            let root = found.get(&i).cloned().unwrap_or_else(|| i.clone());
            (i, root)
        })
        .collect())
}

pub async fn root_of(conn: &mut PgConnection, entity_id: &str) -> Result<String> {
    Ok(roots_of(conn, [entity_id]).await?.remove(entity_id).unwrap_or_else(|| entity_id.to_owned()))
}

/// The entity and everything merged into it, transitively (not what it was merged into). An
/// unknown id is its own cluster.
pub async fn cluster_of(conn: &mut PgConnection, entity_id: &str) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        r#"WITH RECURSIVE down(id) AS (
               SELECT CAST($1 AS varchar)
             UNION
               SELECT e.id FROM graph.entity e JOIN down ON e.merged_into = down.id
           )
           SELECT id AS "id!" FROM down"#,
        entity_id,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// [`cluster_of`] for several entities in one query. Unknown ids map to themselves.
pub async fn clusters_of<I, S>(conn: &mut PgConnection, roots: I) -> Result<BTreeMap<String, Vec<String>>>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let wanted: Vec<String> =
        roots.into_iter().map(Into::into).collect::<BTreeSet<_>>().into_iter().collect();
    let mut out: BTreeMap<String, Vec<String>> = wanted.iter().map(|r| (r.clone(), Vec::new())).collect();
    if !wanted.is_empty() {
        let rows = sqlx::query!(
            r#"WITH RECURSIVE down(root, id) AS (
                   SELECT e.id, e.id FROM graph.entity e WHERE e.id = ANY($1::varchar[])
                 UNION
                   SELECT down.root, e.id FROM graph.entity e JOIN down ON e.merged_into = down.id
               )
               SELECT root AS "root!", id AS "id!" FROM down"#,
            &wanted as &[String],
        )
        .fetch_all(&mut *conn)
        .await?;
        for row in rows {
            if let Some(members) = out.get_mut(&row.root) {
                members.push(row.id);
            }
        }
    }
    for (root, members) in &mut out {
        if members.is_empty() {
            members.push(root.clone());
        }
    }
    Ok(out)
}

/// The schema two merged entities show (the more specific one), or `None` when neither is a kind
/// of the other (a Person can't be merged with a Company).
pub fn compatible(a: &str, b: &str) -> Option<String> {
    model().common_schema(a, b).ok().map(|s| s.name.clone())
}

/// `model[name].is_a(other)`; false for a schema the model doesn't know.
pub(crate) fn is_a(name: &str, other: &str) -> bool {
    model().get(name).is_some_and(|s| s.is_a(other))
}

pub(crate) async fn get_entity_row(conn: &mut PgConnection, entity_id: &str) -> Result<Option<Entity>> {
    Ok(sqlx::query_as!(
        Entity,
        "SELECT id, case_id, schema, base_schema, caption, fingerprint, merged_into, created_at, updated_at \
         FROM graph.entity WHERE id = $1",
        entity_id,
    )
    .fetch_optional(&mut *conn)
    .await?)
}

pub(crate) async fn get_entity_locked(conn: &mut PgConnection, entity_id: &str) -> Result<Option<Entity>> {
    Ok(sqlx::query_as!(
        Entity,
        "SELECT id, case_id, schema, base_schema, caption, fingerprint, merged_into, created_at, updated_at \
         FROM graph.entity WHERE id = $1 FOR UPDATE",
        entity_id,
    )
    .fetch_optional(&mut *conn)
    .await?)
}

pub(crate) async fn entities_by_id(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<Entity>> {
    Ok(sqlx::query_as!(
        Entity,
        "SELECT id, case_id, schema, base_schema, caption, fingerprint, merged_into, created_at, updated_at \
         FROM graph.entity WHERE id = ANY($1::varchar[])",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?)
}

pub(crate) async fn get_statement(conn: &mut PgConnection, statement_id: i64) -> Result<Option<Statement>> {
    Ok(sqlx::query_as!(
        Statement,
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, \
         run_id, evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, ai_meta, \
         retracted_at FROM graph.statement WHERE id = $1",
        statement_id,
    )
    .fetch_optional(&mut *conn)
    .await?)
}

/// The entity's own live values by property, in the order stated (not those of entities merged
/// into it).
pub async fn own_props(conn: &mut PgConnection, entity_id: &str) -> Result<Props> {
    let rows = sqlx::query!(
        "SELECT prop, value FROM graph.statement WHERE entity_id = $1 AND retracted_at IS NULL \
         AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id",
        entity_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(group_props(rows.into_iter().map(|r| (r.prop, r.value))))
}

/// [`own_props`] of several entities; one without live values is left out.
pub(crate) async fn own_props_of(conn: &mut PgConnection, ids: &[String]) -> Result<HashMap<String, Props>> {
    let rows = sqlx::query!(
        "SELECT entity_id, prop, value FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut pairs: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for row in rows {
        pairs.entry(row.entity_id).or_default().push((row.prop, row.value));
    }
    Ok(pairs.into_iter().map(|(id, pairs)| (id, group_props(pairs))).collect())
}

pub(crate) fn group_props(pairs: impl IntoIterator<Item = (String, String)>) -> Props {
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for (prop, value) in pairs {
        match grouped.iter_mut().find(|(p, _)| *p == prop) {
            Some((_, values)) => values.push(value),
            None => grouped.push((prop, vec![value])),
        }
    }
    grouped.into_iter().collect()
}

pub(crate) async fn set_fingerprint(
    conn: &mut PgConnection,
    entity_id: &str,
    fp: Option<&str>,
) -> Result<()> {
    sqlx::query!("UPDATE graph.entity SET fingerprint = $2 WHERE id = $1", entity_id, fp)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Set the 03 §3 fingerprint from the entity's own live values, so a strong identifier that was
/// retracted or split off, or is only an AI proposal, matches nothing (GRAPH-003, GRAPH-006). A
/// re-emit of that identifier still hashes to the entity's ID and puts it back (ADR-0022).
pub async fn recompute_fingerprint(conn: &mut PgConnection, entity: &mut Entity) -> Result<()> {
    let props = own_props(conn, &entity.id).await?;
    let Ok(fp) = heimdall_ftm::fingerprint(&entity.base_schema, &props) else { return Ok(()) };
    if fp != entity.fingerprint {
        set_fingerprint(conn, &entity.id, fp.as_deref()).await?;
        entity.fingerprint = fp;
    }
    Ok(())
}

async fn check_refs(conn: &mut PgConnection, case_id: &str, values: &[CleanValue]) -> Result<()> {
    let refs: BTreeSet<String> =
        values.iter().filter(|v| v.prop_type == PropertyType::Entity).map(|v| v.value.clone()).collect();
    if refs.is_empty() {
        return Ok(());
    }
    let wanted: Vec<String> = refs.iter().cloned().collect();
    let found: HashSet<String> = sqlx::query_scalar!(
        "SELECT id FROM graph.entity WHERE id = ANY($1::varchar[]) AND case_id = $2",
        &wanted as &[String],
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let missing: Vec<&str> = refs.iter().filter(|r| !found.contains(*r)).map(String::as_str).collect();
    if !missing.is_empty() {
        return Err(GraphError::new(422, format!("no such entity in this case: {}", missing.join(", "))));
    }
    Ok(())
}

pub(crate) async fn check_evidence(
    conn: &mut PgConnection,
    case_id: &str,
    sha256: Option<&str>,
) -> Result<()> {
    let Some(sha256) = sha256 else { return Ok(()) };
    let found = sqlx::query_scalar!(
        "SELECT 1 AS one FROM evidence.item WHERE sha256 = $1 AND case_id = $2 AND deleted_at IS NULL",
        sha256,
        case_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if found.is_none() {
        return Err(GraphError::new(422, format!("no such evidence in this case: {sha256}")));
    }
    Ok(())
}

/// AI proposals leave out values the entity (with what it was merged into) already holds live,
/// from any source: there is nothing to decide about them. Reported through `on_invalid`.
async fn not_yet_live(
    conn: &mut PgConnection,
    entity_id: &str,
    values: Vec<CleanValue>,
    mut on_invalid: Option<&mut (dyn FnMut(String) + Send)>,
) -> Result<Vec<CleanValue>> {
    let root = root_of(conn, entity_id).await?;
    let members = cluster_of(conn, &root).await?;
    let props: Vec<String> =
        values.iter().map(|v| v.prop.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let live: HashSet<(String, String)> = sqlx::query!(
        "SELECT prop, value FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') \
         AND prop = ANY($2::varchar[])",
        &members as &[String],
        &props as &[String],
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.prop, r.value))
    .collect();
    let mut kept = Vec::new();
    for v in values {
        if live.contains(&(v.prop.clone(), v.value.clone())) {
            if let Some(report) = on_invalid.as_mut() {
                report(format!("{}: {} is already in the graph", v.prop, repr(prefix(&v.value, 80))));
            }
            continue;
        }
        kept.push(v);
    }
    Ok(kept)
}

fn invalid(err: impl std::fmt::Display) -> GraphError {
    GraphError::new(422, err.to_string())
}

/// Normalise `props`, find or create the entity (03 §3 ID) and add one statement per value with
/// `source` as provenance. A value already stated by the same origin, adapter and evidence only
/// moves its `last_seen` (and keeps the higher confidence). Statements for an entity that was
/// merged away stay on it, so undo gives them back to it; the entity it was merged into shows them.
///
/// Then entity resolution runs (GRAPH-003, [`crate::resolution::resolve_entity`]): a
/// strong-identifier match merges, weaker matches become suggestions. AI proposals don't resolve
/// until accepted (AI-001).
pub async fn write_entity(
    conn: &mut PgConnection,
    case_id: &str,
    schema: &str,
    props: &Props,
    source: &Source,
    opts: WriteOptions<'_>,
) -> Result<WriteResult> {
    let WriteOptions { entity_id: given_id, unkeyed_id, citations, mut on_invalid, resolve } = opts;
    let reporting = on_invalid.is_some();
    let mut sink = |message: String| {
        if let Some(report) = on_invalid.as_mut() {
            report(message);
        }
    };
    if !(0.0..=1.0).contains(&source.confidence) {
        return Err(GraphError::new(422, "confidence must be between 0 and 1"));
    }
    lock_case(conn, case_id).await?;
    let mut fingerprint: Option<String> = None;
    let values = clean_props(schema, props, reporting.then_some(&mut sink as &mut dyn FnMut(String)))
        .map_err(invalid)?;
    // The identity comes from what survived cleaning, so a dropped value can't key it.
    let cleaned;
    let props = if reporting {
        cleaned = group_props(values.iter().map(|v| (v.prop.clone(), v.value.clone())));
        &cleaned
    } else {
        props
    };
    let (entity_id, existing) = match given_id {
        None => {
            let keyed = match unkeyed_id.as_ref().map(|_| heimdall_ftm::strong_key(schema, props)) {
                None | Some(Ok(Some(_))) => true,
                Some(Ok(None)) => false,
                Some(Err(err)) => {
                    sink(format!("{err}; kept, but not used to identify the entity"));
                    false
                }
            };
            let entity_id = match unkeyed_id {
                Some(id) if !keyed => id,
                _ => heimdall_ftm::entity_id(case_id, schema, props).map_err(identity_error)?,
            };
            // An identifier that is only an AI proposal gets its fingerprint once accepted (AI-001).
            if keyed && !source.is_proposal() {
                fingerprint = heimdall_ftm::fingerprint(schema, props).map_err(identity_error)?;
            }
            let existing = get_entity_row(conn, &entity_id).await?;
            (entity_id, existing)
        }
        Some(entity_id) => {
            let existing = get_entity_row(conn, &entity_id).await?;
            match existing {
                Some(e) if e.case_id == case_id => (entity_id, Some(e)),
                _ => return Err(GraphError::new(404, "entity not found")),
            }
        }
    };
    if let Some(existing) = &existing
        && !is_a(&existing.schema, schema)
    {
        return Err(GraphError::new(
            422,
            format!("entity {entity_id} is a {}, not a {schema}", existing.schema),
        ));
    }
    let mut values = values;
    if values.is_empty() {
        return Err(GraphError::new(422, "no property values to state"));
    }
    if source.origin == Origin::Ai {
        values = not_yet_live(
            conn,
            &entity_id,
            values,
            reporting.then_some(&mut sink as &mut (dyn FnMut(String) + Send)),
        )
        .await?;
        if values.is_empty() {
            return Err(GraphError::new(409, "everything stated is already in the graph"));
        }
    }
    check_refs(conn, case_id, &values).await?;
    check_evidence(conn, case_id, source.evidence_sha256.as_deref()).await?;

    let now = now();
    let created = sqlx::query_scalar!(
        r#"INSERT INTO graph.entity (id, case_id, schema, base_schema, caption, fingerprint, created_at, updated_at)
           VALUES ($1, $2, $3, $3, '', $4, $5, $5)
           ON CONFLICT (id) DO UPDATE SET updated_at = $5, emptied = false
           RETURNING (xmax = 0) AS "inserted!""#,
        entity_id,
        case_id,
        schema,
        fingerprint,
        now,
    )
    .fetch_one(&mut *conn)
    .await?;
    let confidence = source.confidence as f32;
    let mut new = 0;
    for value in &values {
        let inserted = sqlx::query_scalar!(
            r#"INSERT INTO graph.statement (key, entity_id, case_id, prop, prop_type, value, value_norm, origin,
                   adapter, run_id, evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, ai_meta)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13, $13, $14, $15)
               ON CONFLICT (key) WHERE retracted_at IS NULL DO UPDATE
                 SET last_seen = $13, confidence = greatest(graph.statement.confidence, excluded.confidence),
                     import_only = false
               RETURNING (xmax = 0) AS "inserted!""#,
            statement_key(&entity_id, value, source),
            entity_id,
            case_id,
            value.prop,
            value.prop_type.name(),
            value.value,
            value.value_norm,
            source.origin.as_str(),
            source.adapter,
            source.run_id,
            source.evidence_sha256,
            confidence,
            now,
            source.ai_status,
            ai_meta(source, value, citations),
        )
        .fetch_one(&mut *conn)
        .await?;
        new += i64::from(inserted);
    }

    let mut entity = refresh_entity(conn, &entity_id).await?;
    if created || new > 0 {
        let props: BTreeSet<&str> = values.iter().map(|v| v.prop.as_str()).collect();
        audit::append(
            conn,
            Entry::new(&source.actor, "statement.create")
                .case(case_id)
                .subject("entity", &entity_id)
                .details(obj(json!({
                    "schema": schema,
                    "created": created,
                    "statements": new,
                    "props": props.into_iter().collect::<Vec<_>>(),
                    "run_id": source.run_id,
                    "evidence_sha256": source.evidence_sha256,
                }))),
        )
        .await?;
    }
    if resolve && !source.is_proposal() {
        entity = crate::resolution::resolve_entity(conn, &entity_id).await?;
    }
    Ok(WriteResult { entity, created, new_statements: new })
}

fn identity_error(err: IdentityError) -> GraphError {
    invalid(err)
}

pub(crate) fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn ai_meta(source: &Source, value: &CleanValue, citations: Option<&Citations>) -> Option<Value> {
    let meta = source.ai_meta.as_ref()?;
    let mut out = meta.clone();
    if let Some(cited) = citations.and_then(|c| c.get(&value.prop)).and_then(|by| by.get(&value.raw)) {
        out.extend(cited.clone());
    }
    Some(Value::Object(out))
}

/// Recompute the caption and rebuild the edges of the entity's root from the live statements of
/// its whole cluster, with references to merged entities resolved to their roots. Call after any
/// change to its statements, in the same transaction. Returns the root.
pub async fn refresh_entity(conn: &mut PgConnection, entity_id: &str) -> Result<Entity> {
    let root_id = root_of(conn, entity_id).await?;
    refresh_roots(conn, &[root_id]).await?.pop().ok_or_else(|| GraphError::new(404, "entity not found"))
}

/// Entities refreshed at a time: their statements are held in memory.
const REFRESH_CHUNK: usize = 5_000;

/// [`refresh_entity`] for many entities, given as distinct roots. Unknown ids are passed over.
pub(crate) async fn refresh_roots(conn: &mut PgConnection, roots: &[String]) -> Result<Vec<Entity>> {
    let mut out = Vec::with_capacity(roots.len());
    for chunk in roots.chunks(REFRESH_CHUNK) {
        refresh_chunk(conn, chunk, &mut out).await?;
    }
    Ok(out)
}

async fn refresh_chunk(conn: &mut PgConnection, roots: &[String], out: &mut Vec<Entity>) -> Result<()> {
    let clusters = clusters_of(conn, roots).await?;
    let members: Vec<String> = clusters.values().flatten().cloned().collect();
    let root_of: HashMap<&str, &str> =
        clusters.iter().flat_map(|(root, ids)| ids.iter().map(|id| (id.as_str(), root.as_str()))).collect();
    let rows = sqlx::query!(
        "SELECT entity_id, prop, prop_type, value FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id",
        &members as &[String],
    )
    .fetch_all(&mut *conn)
    .await?;
    let named: Vec<String> =
        rows.iter().filter(|r| r.prop_type == "entity").map(|r| r.value.clone()).collect();
    let named = roots_of(conn, named).await?;
    let mut values: HashMap<&str, Vec<(String, String)>> = HashMap::new();
    for row in rows {
        let Some(root) = root_of.get(row.entity_id.as_str()) else { continue };
        let value = if row.prop_type == "entity" {
            named.get(&row.value).cloned().unwrap_or(row.value)
        } else {
            row.value
        };
        values.entry(root).or_default().push((row.prop, value));
    }
    let mut entities = entities_by_id(conn, roots).await?;
    let place: HashMap<&str, usize> = roots.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
    entities.sort_by_key(|e| place.get(e.id.as_str()).copied());
    let at = now();
    let (mut ids, mut captions, mut stated) = (Vec::new(), Vec::new(), Vec::new());
    let mut edges = Edges::default();
    for entity in &mut entities {
        let values = values.remove(entity.id.as_str()).unwrap_or_default();
        entity.caption = heimdall_ftm::caption(&entity.schema, &values).unwrap_or_default();
        entity.updated_at = at;
        ids.push(entity.id.clone());
        captions.push(entity.caption.clone());
        stated.push(!values.is_empty());
        for edge in edges_for(&entity.schema, &entity.id, &values) {
            // Accounts merged because they share an avatar don't share it with themselves (INV-003).
            if edge.schema == SAME_AVATAR && edge.source_id == edge.target_id {
                continue;
            }
            edges.push(entity, edge);
        }
    }
    sqlx::query!(
        "UPDATE graph.entity e SET caption = n.caption, updated_at = $3, emptied = e.emptied AND NOT n.stated \
         FROM unnest($1::varchar[], $2::text[], $4::boolean[]) AS n(id, caption, stated) WHERE e.id = n.id",
        &ids as &[String],
        &captions,
        at,
        &stated,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM graph.edge WHERE entity_id = ANY($1::varchar[])", &members as &[String])
        .execute(&mut *conn)
        .await?;
    edges.insert(conn).await?;
    out.extend(entities);
    Ok(())
}

/// Rows of `graph.edge`, by column.
#[derive(Default)]
struct Edges {
    case_id: Vec<String>,
    entity_id: Vec<String>,
    source_id: Vec<String>,
    target_id: Vec<String>,
    rel_entity_id: Vec<Option<String>>,
    schema: Vec<String>,
    prop: Vec<Option<String>>,
    directed: Vec<bool>,
}

impl Edges {
    fn push(&mut self, entity: &Entity, edge: EdgeSpec) {
        self.case_id.push(entity.case_id.clone());
        self.entity_id.push(entity.id.clone());
        self.source_id.push(edge.source_id);
        self.target_id.push(edge.target_id);
        self.rel_entity_id.push(edge.rel_entity_id);
        self.schema.push(edge.schema);
        self.prop.push(edge.prop);
        self.directed.push(edge.directed);
    }

    async fn insert(self, conn: &mut PgConnection) -> Result<()> {
        if self.entity_id.is_empty() {
            return Ok(());
        }
        sqlx::query!(
            "INSERT INTO graph.edge (case_id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed) \
             SELECT case_id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed \
             FROM unnest($1::varchar[], $2::varchar[], $3::varchar[], $4::varchar[], $5::varchar[], $6::varchar[], \
                         $7::varchar[], $8::boolean[]) WITH ORDINALITY \
               AS n(case_id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed, at) \
             ORDER BY at",
            &self.case_id as &[String],
            &self.entity_id as &[String],
            &self.source_id as &[String],
            &self.target_id as &[String],
            &self.rel_entity_id as &[Option<String>],
            &self.schema as &[String],
            &self.prop as &[Option<String>],
            &self.directed,
        )
        .execute(&mut *conn)
        .await?;
        Ok(())
    }
}

/// Mark a statement retracted. It stays on record with its provenance; captions and edges stop
/// counting it. With `entity_id`, the statement must belong to that entity or one merged into it.
pub async fn retract_statement(
    conn: &mut PgConnection,
    statement_id: i64,
    actor: &str,
    entity_id: Option<&str>,
) -> Result<Statement> {
    let statement = get_statement(conn, statement_id).await?;
    let statement = match (statement, entity_id) {
        (None, _) => None,
        (Some(st), Some(eid)) => {
            if cluster_of(conn, eid).await?.contains(&st.entity_id) {
                Some(st)
            } else {
                None
            }
        }
        (Some(st), None) => Some(st),
    };
    let Some(statement) = statement else { return Err(GraphError::new(404, "statement not found")) };
    lock_case(conn, &statement.case_id).await?;
    if statement.retracted_at.is_some() {
        return Ok(statement);
    }
    sqlx::query!("UPDATE graph.statement SET retracted_at = $2 WHERE id = $1", statement_id, now())
        .execute(&mut *conn)
        .await?;
    if let Some(mut owner) = get_entity_row(conn, &statement.entity_id).await? {
        recompute_fingerprint(conn, &mut owner).await?;
    }
    refresh_entity(conn, &statement.entity_id).await?;
    audit::append(
        conn,
        Entry::new(actor, "statement.retract")
            .case(&statement.case_id)
            .subject("entity", &statement.entity_id)
            .detail("statement_id", statement_id)
            .detail("prop", statement.prop.clone()),
    )
    .await?;
    Ok(get_statement(conn, statement_id).await?.unwrap_or(statement))
}
