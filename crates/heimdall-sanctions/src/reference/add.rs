//! One record of the shelf, with its links, copied into a case.
//!
//! What is copied is written as an entity stream (docs/03 §5.1) and kept as evidence of the case; that
//! file is then loaded as an import (GRAPH-010). So every value cites a file with the dataset's own lines
//! in it, and one undo takes the record out again.

use std::collections::BTreeSet;

use heimdall_evidence::service::capture_bytes;
use heimdall_evidence::{FilesystemBlobStore, Provenance};
use heimdall_ftm::{PropertyType, model};
use heimdall_graph::GraphError;
use heimdall_graph::imports::{self, Load};
use heimdall_graph::service::root_of;
use heimdall_graph::stream;
use serde::Serialize;
use serde_json::{Map, json};
use sqlx::PgConnection;

use super::find::{Dataset, datasets};
use super::load::named;
use super::{Properties, read_properties};
use crate::Result;

/// Links copied with a record. Some firms in the Offshore Leaks have 36,000.
pub const MAX_LINKS: i64 = 200;
/// The kind of these imports.
pub const KIND: &str = "reference";

/// What adding a record did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Added {
    pub import_id: String,
    /// The entity the record is in the case now.
    pub entity_id: String,
    pub evidence_sha256: String,
    /// Links copied, and those left out because there are too many or their other end is missing.
    pub links: usize,
    pub links_left_out: usize,
    /// Entities new to the case.
    pub created: usize,
    pub statements: i64,
    /// Entities merged with others of the case, and pairs left for the operator to decide.
    pub merged: usize,
    pub suggested: usize,
}

struct Row {
    id: String,
    schema: String,
    caption: String,
    properties: Properties,
}

/// Copies the record `id` of `dataset` into the case, in the caller's transaction.
pub async fn add_record(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    dataset: &str,
    id: &str,
) -> Result<Added> {
    let missing = |what: &str| GraphError::new(404, format!("{what} not found"));
    if sqlx::query_scalar!("SELECT id FROM core.case WHERE id = $1", case_id)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Err(missing("case").into());
    }
    let dataset =
        datasets(conn).await?.into_iter().find(|d| d.name == dataset).ok_or_else(|| missing("dataset"))?;
    let record = records(conn, dataset.id, &[id.to_owned()]).await?.pop().ok_or_else(|| missing("record"))?;
    let (links, total) = links(conn, dataset.id, id).await?;

    // What the links and the record itself name.
    let mut others: BTreeSet<String> = links.iter().flat_map(|(_, ends)| ends).cloned().collect();
    if let Some(schema) = model().get(&record.schema) {
        others.extend(named(schema, &record.properties).map(str::to_owned));
    }
    others.remove(id);
    let others = records(conn, dataset.id, &others.into_iter().collect::<Vec<_>>()).await?;
    let held: BTreeSet<String> = others.iter().map(|o| o.id.clone()).chain([id.to_owned()]).collect();
    let links: Vec<Row> = links
        .into_iter()
        .filter(|(_, ends)| ends.iter().all(|end| held.contains(end)))
        .map(|(link, _)| link)
        .collect();
    let (copied, left_out) = (links.len(), total.saturating_sub(links.len()));

    // The record first: its line says which entity it became.
    let mut file = Vec::new();
    for mut row in [record].into_iter().chain(others).chain(links) {
        keep_named(&mut row, &held);
        let line = json!({
            "id": row.id, "caption": row.caption, "schema": row.schema, "properties": row.properties,
            "datasets": [dataset.name],
        });
        file.extend(line.to_string().into_bytes());
        file.push(b'\n');
    }
    let provenance = provenance(&dataset, id, copied, left_out);
    let evidence = capture_bytes(conn, store, case_id, file.clone(), &provenance).await?;
    let sha256 = evidence.sha256.to_string();
    let what = Load { kind: KIND, evidence_sha256: &sha256, source: Some(&dataset.name) };
    let import = imports::load(conn, case_id, stream::read(&file)?, what).await?;
    let entity = sqlx::query_scalar!(
        "SELECT st.entity_id FROM graph.import_statement l JOIN graph.statement st ON st.id = l.statement_id \
         WHERE l.import_id = $1 AND l.line = 1 LIMIT 1",
        import.id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| GraphError::new(422, "the record holds nothing a case can take"))?;
    Ok(Added {
        entity_id: root_of(conn, &entity).await?,
        import_id: import.id,
        evidence_sha256: sha256,
        links: copied,
        links_left_out: left_out,
        created: import.report.created,
        statements: import.report.statements,
        merged: import.report.merged,
        suggested: import.report.suggested,
    })
}

/// Which edition of which dataset the file was copied from.
fn provenance(dataset: &Dataset, id: &str, links: usize, left_out: usize) -> Provenance {
    let day = dataset.published_on.as_deref().unwrap_or(&dataset.version);
    let safe = |text: &str| -> String {
        let plain = |c: char| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' };
        text.chars().map(plain).take(100).collect()
    };
    let mut transform = Map::new();
    for (name, value) in [
        ("dataset", json!(dataset.name)),
        ("title", json!(dataset.title)),
        ("publisher", json!(dataset.publisher)),
        ("version", json!(dataset.version)),
        ("published_on", json!(dataset.published_on)),
        ("record", json!(id)),
        ("links", json!(links)),
        ("links_left_out", json!(left_out)),
    ] {
        if !value.is_null() {
            transform.insert(name.to_owned(), value);
        }
    }
    Provenance {
        source_url: Some(dataset.file_url.clone()),
        original_name: Some(format!("{}-{}-{}.ftm.jsonl", dataset.name, safe(day), safe(id))),
        transform: Some(transform),
        ..Provenance::new("download", "operator")
    }
}

/// Leaves out references to records that aren't copied along.
fn keep_named(row: &mut Row, held: &BTreeSet<String>) {
    let Some(schema) = model().get(&row.schema) else { return };
    for (name, values) in &mut row.properties {
        if schema.get(name).is_some_and(|p| p.prop_type == PropertyType::Entity) {
            values.retain(|id| held.contains(id));
        }
    }
    row.properties.retain(|_, values| !values.is_empty());
}

async fn records(conn: &mut PgConnection, dataset: i16, ids: &[String]) -> Result<Vec<Row>> {
    sqlx::query!(
        "SELECT id, schema, caption, properties FROM reference.record \
         WHERE dataset_id = $1 AND id = ANY($2::varchar[]) ORDER BY id",
        dataset,
        ids,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| {
        Ok(Row { id: r.id, schema: r.schema, caption: r.caption, properties: read_properties(r.properties)? })
    })
    .collect()
}

/// The first links of a record with every record each names, and how many there are.
async fn links(conn: &mut PgConnection, dataset: i16, id: &str) -> Result<(Vec<(Row, Vec<String>)>, usize)> {
    let rows = sqlx::query!(
        r#"SELECT id, schema, ends, properties, count(*) OVER () AS "total!" FROM reference.link
           WHERE dataset_id = $1 AND ends @> ARRAY[$2::text] ORDER BY id LIMIT $3"#,
        dataset,
        id,
        MAX_LINKS,
    )
    .fetch_all(&mut *conn)
    .await?;
    let total = rows.first().map_or(0, |r| usize::try_from(r.total).unwrap_or(0));
    let links = rows
        .into_iter()
        .map(|r| {
            let row = Row {
                id: r.id,
                schema: r.schema,
                caption: String::new(),
                properties: read_properties(r.properties)?,
            };
            Ok((row, r.ends))
        })
        .collect::<Result<_>>()?;
    Ok((links, total))
}
