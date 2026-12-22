//! An entity stream stated into a case.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_core::canonical::canonical_json;
use heimdall_ftm::{PropertyType, Props, model};
use heimdall_store::audit::Entry;
use serde::Serialize;
use serde_json::json;
use sha1::{Digest, Sha1};
use sqlx::PgConnection;

use super::read::{FileEntity, ImportProblem, Stream};
use crate::error::{GraphError, Result};
use crate::pytext::{prefix, repr};
use crate::resolution::resolve_audited;
use crate::service::{self, Audit, Source, WriteOptions, lock_case, obj, write_entity_as};

/// What an import did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub evidence_sha256: String,
    /// Lines of the file that hold something.
    pub lines: usize,
    /// Entities the import made, by what the case held before it.
    pub created: usize,
    /// Entities the case already held that got statements.
    pub updated: usize,
    /// Entities the case already held with everything the file says.
    pub unchanged: usize,
    /// Lines and entities of the file that weren't imported; each has a problem.
    pub skipped: usize,
    pub statements: i64,
    /// What was left out and why: at most the first 200.
    pub problems: Vec<ImportProblem>,
    pub problems_total: usize,
}

/// An imported entity: its id in the case, the schema it is written under, and what became of it.
struct Written {
    id: String,
    schema: String,
    created: bool,
    statements: i64,
}

/// State the stream's entities as the operator's (03 §5): origin `operator`, confidence 1.0, the
/// file `evidence_sha256` as evidence. The evidence item must be live in the case.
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
/// case. Everything else is imported. Importing the same file again adds nothing.
///
/// Entity resolution runs once everything is stated (GRAPH-003).
pub async fn import(
    conn: &mut PgConnection,
    case_id: &str,
    stream: Stream,
    evidence_sha256: &str,
    source: Option<&str>,
) -> Result<ImportReport> {
    lock_case(conn, case_id).await?;
    plan_for_growth(conn).await?;
    let Stream { entities, lines, skipped, mut problems } = stream;
    let namespace = source.map_or_else(|| format!("sha256:{evidence_sha256}"), |s| format!("source:{s}"));
    let index: HashMap<&str, usize> = entities.iter().enumerate().map(|(i, e)| (e.id.as_str(), i)).collect();
    let import_ids: Vec<String> = entities.iter().map(|e| import_id(case_id, &namespace, &e.id)).collect();
    let in_case = known_ids(conn, case_id, &entities, &import_ids).await?;

    let stated_by = Source { evidence_sha256: Some(evidence_sha256.to_owned()), ..Source::operator() };
    let mut audit = Audit::Later(Vec::new());
    let mut written: Vec<Option<Written>> = Vec::new();
    written.resize_with(entities.len(), || None);
    // References that close a circle: stated once both ends exist.
    let mut late: Vec<(usize, String, usize)> = Vec::new();
    let (order, circular) = by_reference(&entities, &index);
    for at in order {
        let entity = &entities[at];
        let existing = [&entity.id, &import_ids[at]].into_iter().find_map(|id| in_case.get_key_value(id));
        let schema = match existing {
            None => entity.schema.name.as_str(),
            Some((id, held)) => match model().common_schema(held, &entity.schema.name) {
                // A more specific schema than the entity has: it keeps its own, and properties only
                // the other one has are reported.
                Ok(_) => held.as_str(),
                Err(_) => {
                    let message = format!("{id} is a {held} in this case, not a {}", entity.schema.name);
                    problems.add(entity.line, Some(&entity.id), message);
                    continue;
                }
            },
        };
        let mut props = Props::new();
        for (prop, values) in &entity.props {
            if !is_reference(entity, prop) {
                props.set(prop, values);
                continue;
            }
            let mut ids = Vec::new();
            for value in values.iter().map(|v| crate::pytext::strip(v)).filter(|v| !v.is_empty()) {
                let why = match index.get(value) {
                    Some(&to) if to == at => "is the entity itself",
                    Some(&to) if circular.contains(&(at, to)) => {
                        late.push((at, prop.clone(), to));
                        continue;
                    }
                    Some(&to) => match &written[to] {
                        Some(target) => {
                            ids.push(target.id.clone());
                            continue;
                        }
                        None => "was not imported",
                    },
                    None if in_case.contains_key(value) => {
                        ids.push(value.to_owned());
                        continue;
                    }
                    None => "is neither in the file nor in this case",
                };
                let message = format!("{prop}: {} {why}", repr(prefix(value, 200)));
                problems.add(entity.line, Some(&entity.id), message);
            }
            props.set(prop, ids);
        }
        let result = state(
            conn,
            case_id,
            schema,
            &props,
            &stated_by,
            existing.map(|(id, _)| id.as_str()),
            Some(&import_ids[at]),
            &mut audit,
            |message| problems.add(entity.line, Some(&entity.id), message),
        )
        .await?;
        written[at] = result.map(|w| Written {
            id: w.id,
            schema: schema.to_owned(),
            created: w.created,
            statements: w.statements,
        });
    }
    for (from, prop, to) in late {
        let entity = &entities[from];
        let Some(target) = written[to].as_ref().map(|t| t.id.clone()) else {
            let message = format!("{prop}: {} was not imported", repr(prefix(&entities[to].id, 200)));
            problems.add(entity.line, Some(&entity.id), message);
            continue;
        };
        let Some(holder) = &mut written[from] else { continue };
        let mut props = Props::new();
        props.set(prop, [target]);
        let id = holder.id.clone();
        let report = |message| problems.add(entity.line, Some(&entity.id), message);
        if let Some(more) =
            state(conn, case_id, &holder.schema, &props, &stated_by, Some(&id), None, &mut audit, report)
                .await?
        {
            holder.statements += more.statements;
        }
    }

    let mut report = ImportReport {
        evidence_sha256: evidence_sha256.to_owned(),
        lines,
        skipped: skipped + written.iter().filter(|w| w.is_none()).count(),
        ..ImportReport::default()
    };
    // Two entities of the file can be one in the case (the same strong identifier).
    let mut done: BTreeMap<&str, (bool, i64)> = BTreeMap::new();
    for w in written.iter().flatten() {
        let entry = done.entry(&w.id).or_default();
        *entry = (entry.0 || w.created, entry.1 + w.statements);
    }
    for (id, (created, statements)) in &done {
        match (created, statements) {
            (true, _) => report.created += 1,
            (false, 0) => report.unchanged += 1,
            (false, _) => report.updated += 1,
        }
        report.statements += statements;
        if *statements > 0 {
            resolve_audited(conn, id, &mut audit).await?;
        }
    }
    report.problems_total = problems.total;
    report.problems = problems.listed;
    report.problems.sort_by_key(|p| p.line);
    audit
        .record(
            conn,
            Entry::new(service::Origin::Operator.as_str(), "graph.import")
                .case(case_id)
                .subject("evidence", evidence_sha256)
                .details(obj(json!({
                    "source": source,
                    "lines": report.lines,
                    "created": report.created,
                    "updated": report.updated,
                    "unchanged": report.unchanged,
                    "skipped": report.skipped,
                    "statements": report.statements,
                    "problems": report.problems_total,
                }))),
        )
        .await?;
    audit.finish(conn).await?;
    Ok(report)
}

/// Until the transaction ends, plan each query for the tables as they are now, and by index. The
/// import fills them faster than Postgres's statistics follow: a plan kept from when they were small
/// (a first import into an empty graph) reads them whole for every entity.
async fn plan_for_growth(conn: &mut PgConnection) -> Result<()> {
    for setting in ["SET LOCAL plan_cache_mode = force_custom_plan", "SET LOCAL enable_seqscan = off"] {
        sqlx::query(setting).execute(&mut *conn).await?;
    }
    Ok(())
}

struct Stated {
    id: String,
    created: bool,
    statements: i64,
}

/// Write one entity without resolving it. What the graph refuses is reported, and the entity is
/// then left out (`None`); a database failure ends the import.
#[allow(clippy::too_many_arguments)]
async fn state(
    conn: &mut PgConnection,
    case_id: &str,
    schema: &str,
    props: &Props,
    source: &Source,
    entity_id: Option<&str>,
    unkeyed_id: Option<&str>,
    audit: &mut Audit,
    mut report: impl FnMut(String) + Send,
) -> Result<Option<Stated>> {
    let opts = WriteOptions {
        entity_id: entity_id.map(str::to_owned),
        unkeyed_id: unkeyed_id.map(str::to_owned),
        on_invalid: Some(&mut report),
        resolve: false,
        ..WriteOptions::default()
    };
    match write_entity_as(conn, case_id, schema, props, source, opts, audit).await {
        Ok((w, id)) => Ok(Some(Stated { id, created: w.created, statements: w.new_statements })),
        Err(GraphError::Refused { detail, .. }) => {
            report(detail);
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

fn import_id(case_id: &str, namespace: &str, id: &str) -> String {
    let key = canonical_json(&json!([case_id, "ftm", namespace, id]));
    format!("hd-i-{}", hex::encode(Sha1::digest(key.as_bytes())))
}

fn is_reference(entity: &FileEntity, prop: &str) -> bool {
    entity.schema.get(prop).is_some_and(|p| p.prop_type == PropertyType::Entity && !p.stub)
}

/// Every id the import may find in the case, with the entity's schema: the file's ids, the ids it
/// refers to and the ids an earlier import would have given.
async fn known_ids(
    conn: &mut PgConnection,
    case_id: &str,
    entities: &[FileEntity],
    import_ids: &[String],
) -> Result<HashMap<String, String>> {
    let referred = entities.iter().flat_map(|e| {
        e.props.iter().filter(|(p, _)| is_reference(e, p)).flat_map(|(_, values)| values.iter())
    });
    let wanted: BTreeSet<&str> = entities
        .iter()
        .map(|e| &e.id)
        .chain(referred)
        .chain(import_ids)
        .map(|id| crate::pytext::strip(id))
        // Only what can be one of our ids; anything else is another tool's.
        .filter(|id| id.starts_with("hd-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .collect();
    let wanted: Vec<String> = wanted.into_iter().map(str::to_owned).collect();
    let rows = sqlx::query!(
        "SELECT id, schema FROM graph.entity WHERE id = ANY($1::varchar[]) AND case_id = $2",
        &wanted,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.schema)).collect())
}

/// The entities so that each comes after those it refers to, and the references that can't be
/// kept that way because they close a circle.
fn by_reference(
    entities: &[FileEntity],
    index: &HashMap<&str, usize>,
) -> (Vec<usize>, BTreeSet<(usize, usize)>) {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Open,
        Done,
    }
    let targets: Vec<Vec<usize>> = entities
        .iter()
        .map(|e| {
            let values = e.props.iter().filter(|(p, _)| is_reference(e, p)).flat_map(|(_, v)| v);
            values.filter_map(|v| index.get(crate::pytext::strip(v)).copied()).collect()
        })
        .collect();
    let mut state = vec![State::New; entities.len()];
    let mut order = Vec::with_capacity(entities.len());
    let mut circular = BTreeSet::new();
    for start in 0..entities.len() {
        if state[start] != State::New {
            continue;
        }
        state[start] = State::Open;
        let mut stack = vec![(start, 0)];
        while let Some((at, next)) = stack.last_mut() {
            let (at, to) = (*at, targets[*at].get(*next).copied());
            *next += 1;
            match to {
                None => {
                    state[at] = State::Done;
                    order.push(at);
                    stack.pop();
                }
                Some(to) if state[to] == State::New => {
                    state[to] = State::Open;
                    stack.push((to, 0));
                }
                Some(to) if state[to] == State::Open && to != at => {
                    circular.insert((at, to));
                }
                Some(_) => {}
            }
        }
    }
    (order, circular)
}
