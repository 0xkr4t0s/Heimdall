//! What a load would do, worked out by the code that does it, without writing anything.

use std::collections::{BTreeMap, HashMap, HashSet};

use sqlx::PgConnection;

use super::load::{CHUNK, held, shown};
use super::prepare::{Prepared, ids_to_look_up, import_ids, prepare};
use super::{Batch, ImportReport, Load, Place};
use crate::error::{GraphError, Result};
use crate::service::check_evidence;

/// An entity as a load would state it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Previewed {
    pub schema: String,
    pub caption: String,
    /// Where the file first speaks of it.
    pub place: Place,
    /// The case shows it already.
    pub known: bool,
    /// Its values by property; another entity by its caption.
    pub props: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// What [`super::load`] would report, except for merges and suggestions, which are found only once the
    /// values are in the case: `merged`, `suggested` and `suggestions_left_out` are 0.
    pub report: ImportReport,
    /// Entities by schema.
    pub schemata: BTreeMap<String, usize>,
    /// The first of them, in the order of the file.
    pub first: Vec<Previewed>,
}

/// What loading `batch` into the case would do now, with its first `most` entities of each schema.
pub async fn preview(
    conn: &mut PgConnection,
    case_id: &str,
    batch: Batch,
    what: Load<'_>,
    most: usize,
) -> Result<Preview> {
    if let Some(why) = batch.why_empty() {
        return Err(GraphError::new(422, format!("no entities in this file ({why})")));
    }
    check_evidence(conn, case_id, Some(what.evidence_sha256)).await?;
    let import_ids = import_ids(&batch, case_id, what.evidence_sha256, what.source);
    let in_case = held(conn, case_id, &ids_to_look_up(&batch, &import_ids)).await?;
    let prepared = {
        let (case_id, sha256) = (case_id.to_owned(), what.evidence_sha256.to_owned());
        tokio::task::spawn_blocking(move || prepare(batch, &case_id, &sha256, &import_ids, &in_case))
            .await
            .map_err(|err| sqlx::Error::Io(std::io::Error::other(err)))?
    };
    let Prepared { entities, statements, lines, skipped, problems } = prepared;

    let shown = shown(conn, &entities).await?;
    let mut stated: HashSet<String> = HashSet::new();
    for chunk in statements.chunks(CHUNK) {
        let keys: Vec<String> = chunk.iter().map(|st| st.key.clone()).collect();
        let live = sqlx::query_scalar!(
            "SELECT key FROM graph.statement WHERE key = ANY($1::varchar[]) AND retracted_at IS NULL",
            &keys,
        );
        stated.extend(live.fetch_all(&mut *conn).await?);
    }
    let mut new = vec![0_i64; entities.len()];
    let mut values: Vec<Vec<usize>> = vec![Vec::new(); entities.len()];
    for (at, statement) in statements.iter().enumerate() {
        new[statement.entity] += i64::from(!stated.contains(&statement.key));
        values[statement.entity].push(at);
    }
    let mut report = ImportReport {
        lines,
        skipped,
        statements: new.iter().sum(),
        problems: problems.listed,
        problems_total: problems.total,
        ..ImportReport::default()
    };
    report.problems.sort_by(|a, b| (&a.sheet, a.line).cmp(&(&b.sheet, b.line)));
    let mut schemata: BTreeMap<String, usize> = BTreeMap::new();
    let mut captions: HashMap<&str, String> = HashMap::new();
    for ((entity, new), own) in entities.iter().zip(&new).zip(&values) {
        match (shown.contains(&entity.id), new) {
            (true, 0) => report.unchanged += 1,
            (true, _) => report.updated += 1,
            (false, _) => report.created += 1,
        }
        *schemata.entry(entity.schema.clone()).or_default() += 1;
        let pairs: Vec<(&str, &str)> =
            own.iter().map(|at| (&*statements[*at].value.prop, &*statements[*at].value.value)).collect();
        let caption = heimdall_ftm::caption(&entity.schema, &pairs).unwrap_or_else(|_| entity.schema.clone());
        captions.insert(&entity.id, caption);
    }
    // Links are written after their ends; the first line decides what comes first here.
    let mut order: Vec<usize> = (0..entities.len()).filter(|at| !values[*at].is_empty()).collect();
    let first_line = |at: &usize| values[*at].iter().map(|st| statements[*st].place.line).min();
    order.sort_by_key(|at| (first_line(at), *at));
    let mut taken: HashMap<&str, usize> = HashMap::new();
    let mut first = Vec::new();
    for at in order {
        let entity = &entities[at];
        let count = taken.entry(&entity.schema).or_default();
        *count += 1;
        if *count > most {
            continue;
        }
        let mut props: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for st in &values[at] {
            let value = &statements[*st].value;
            let text = captions.get(value.value.as_str()).filter(|_| value.prop_type.name() == "entity");
            props.entry(value.prop.clone()).or_default().push(text.unwrap_or(&value.value).clone());
        }
        let place = values[at].iter().map(|st| &statements[*st].place).min_by_key(|place| place.line);
        first.push(Previewed {
            schema: entity.schema.clone(),
            caption: captions.get(entity.id.as_str()).cloned().unwrap_or_default(),
            place: place.cloned().unwrap_or(Place::line(0)),
            known: shown.contains(&entity.id),
            props,
        });
    }
    Ok(Preview { report, schemata, first })
}
