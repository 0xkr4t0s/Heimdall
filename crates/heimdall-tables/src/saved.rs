//! Saved mappings (`graph.table_mapping`, migration 0027). They belong to no case, because the same
//! export comes up in many.

use std::collections::BTreeSet;

use heimdall_core::ids::new_id;
use heimdall_core::timeutil::utcnow;
use heimdall_store::audit::{self, Entry};
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::error::{Result, TableError};
use crate::mapping::Mapping;

#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub id: String,
    pub name: String,
    /// All columns of the table it was saved for.
    pub columns: Vec<String>,
    pub mapping: Mapping,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// What to change; `None` leaves it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Patch {
    pub name: Option<String>,
    /// The mapping with the columns of its table.
    pub mapping: Option<(Vec<String>, Mapping)>,
}

struct Row {
    id: String,
    name: String,
    columns: Value,
    mapping: Value,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl TryFrom<Row> for Saved {
    type Error = TableError;

    fn try_from(row: Row) -> Result<Self> {
        let unreadable = |error: serde_json::Error| {
            TableError::refused(409, format!("the saved mapping \"{}\" can't be read: {error}", row.name))
        };
        Ok(Self {
            columns: serde_json::from_value(row.columns).map_err(unreadable)?,
            mapping: serde_json::from_value(row.mapping).map_err(unreadable)?,
            id: row.id,
            name: row.name,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

/// The saved mappings, last changed first. One that can't be read any more is left out here, so that it
/// doesn't take the others with it.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Saved>> {
    let rows = sqlx::query_as!(
        Row,
        "SELECT id, name, columns, mapping, created_at, updated_at FROM graph.table_mapping \
         ORDER BY updated_at DESC, id DESC",
    )
    .fetch_all(&mut *conn)
    .await?;
    let read = |row: Row| {
        let id = row.id.clone();
        Saved::try_from(row).inspect_err(|error| tracing::warn!(id, %error, "tables.mapping_unreadable")).ok()
    };
    Ok(rows.into_iter().filter_map(read).collect())
}

pub async fn get(conn: &mut PgConnection, id: &str) -> Result<Saved> {
    let row = sqlx::query_as!(
        Row,
        "SELECT id, name, columns, mapping, created_at, updated_at FROM graph.table_mapping WHERE id = $1",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    row.ok_or_else(|| TableError::refused(404, "saved mapping not found"))?.try_into()
}

/// Those a table with these columns can use: first the ones saved for exactly the same columns (`true`),
/// then those whose own columns are all there.
pub async fn fitting(
    conn: &mut PgConnection,
    columns: &BTreeSet<String>,
    has_header: bool,
) -> Result<Vec<(Saved, bool)>> {
    let mut found: Vec<(Saved, bool)> = Vec::new();
    for saved in list(conn).await? {
        let same = saved.columns.iter().collect::<BTreeSet<_>>() == columns.iter().collect();
        // Without a header the names are `Column A` and so on, which any other table has too.
        let has_all = has_header && saved.mapping.used().iter().all(|name| columns.contains(*name));
        if same || has_all {
            found.push((saved, same));
        }
    }
    found.sort_by_key(|(_, same)| !same);
    Ok(found)
}

/// Saves a checked mapping, in the caller's transaction, which it audits in.
pub async fn create(
    conn: &mut PgConnection,
    name: &str,
    columns: &[String],
    mapping: &Mapping,
) -> Result<Saved> {
    let id = new_id();
    sqlx::query!(
        "INSERT INTO graph.table_mapping (id, name, columns, mapping, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $5)",
        id,
        name,
        serde_json::json!(columns),
        serde_json::json!(mapping),
        utcnow(),
    )
    .execute(&mut *conn)
    .await?;
    audit::append(conn, entry("table_mapping.create", &id).detail("name", name)).await?;
    get(conn, &id).await
}

/// Renames a saved mapping, or puts a checked one in its place, in the caller's transaction.
pub async fn update(conn: &mut PgConnection, id: &str, patch: &Patch) -> Result<Saved> {
    let mut changed: Vec<&str> = Vec::new();
    if patch.name.is_some() {
        changed.push("name");
    }
    if patch.mapping.is_some() {
        changed.push("mapping");
    }
    if changed.is_empty() {
        return get(conn, id).await;
    }
    let done = sqlx::query!(
        "UPDATE graph.table_mapping SET name = coalesce($2, name), columns = coalesce($3, columns), \
           mapping = coalesce($4, mapping), updated_at = $5 WHERE id = $1",
        id,
        patch.name,
        patch.mapping.as_ref().map(|(columns, _)| serde_json::json!(columns)),
        patch.mapping.as_ref().map(|(_, mapping)| serde_json::json!(mapping)),
        utcnow(),
    )
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Err(TableError::refused(404, "saved mapping not found"));
    }
    audit::append(conn, entry("table_mapping.update", id).detail("changed", changed)).await?;
    get(conn, id).await
}

/// Deletes a saved mapping. What was loaded with it stays, and keeps its own copy.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<()> {
    let name = sqlx::query_scalar!("DELETE FROM graph.table_mapping WHERE id = $1 RETURNING name", id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| TableError::refused(404, "saved mapping not found"))?;
    audit::append(conn, entry("table_mapping.delete", id).detail("name", name)).await?;
    Ok(())
}

fn entry(action: &str, id: &str) -> Entry {
    Entry::new("operator", action).subject("table_mapping", id)
}
