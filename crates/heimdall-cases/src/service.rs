//! Cases and notes (CORE-001, CORE-002, CORE-010), ported from `heimdall/cases/service.py`. Every
//! change is audited in the caller's transaction (CORE-006), so every function that changes a row
//! must run inside one: the audit log refuses a row outside a transaction.

use heimdall_store::audit::{self, AuditError, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::pystr;

/// The statuses a case can have (`CASE_STATUSES`).
pub const CASE_STATUSES: [&str; 2] = ["open", "archived"];
/// ADR-0010: which LLM may see the case's material (`LLM_POLICIES`).
pub const LLM_POLICIES: [&str; 3] = ["hosted", "local_only", "disabled"];

/// Why a call was refused, with the status and text the routes answer, or why it failed.
#[derive(Debug, thiserror::Error)]
pub enum CaseError {
    #[error("{detail}")]
    Refused { status: u16, detail: String },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Audit(#[from] AuditError),
}

impl CaseError {
    fn refused(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into() }
    }
}

pub type Result<T> = std::result::Result<T, CaseError>;

/// A row of `core.case`.
#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    pub id: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub status: String,
    pub noisy_actions: bool,
    pub llm_policy: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// A row of `core.note`.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub id: String,
    pub case_id: String,
    pub entity_id: Option<String>,
    pub body_md: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// The fields of a case update; `None` leaves a field as it is (`model_dump(exclude_unset=True)`
/// with `None` values skipped, as the reference does).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaseChanges {
    pub title: Option<String>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    pub noisy_actions: Option<bool>,
    pub llm_policy: Option<String>,
    pub status: Option<String>,
}

/// `_clean_tags`: stripped, lower case, empty ones dropped, each kept once in first-seen order.
pub fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(tags.len());
    for tag in tags {
        let stripped = pystr::strip(tag);
        if stripped.is_empty() {
            continue;
        }
        let tag = pystr::lower(stripped);
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

fn one_of(value: &str, allowed: &[&str], field: &str) -> Result<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(CaseError::refused(422, format!("{field} must be one of {}", allowed.join(", "))))
    }
}

fn entry(action: &str, case_id: &str, subject_type: &str, subject_id: &str, details: Value) -> Entry {
    let mut entry = Entry::new("operator", action);
    entry.case_id = Some(case_id.to_owned());
    entry.subject_type = Some(subject_type.to_owned());
    entry.subject_id = Some(subject_id.to_owned());
    entry.details = match details {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    entry
}

/// `len()` of a Python string: code points.
fn py_len(text: &str) -> usize {
    text.chars().count()
}

/// A new open case. The title is stripped, the tags cleaned.
pub async fn create_case(
    conn: &mut PgConnection,
    title: &str,
    description: &str,
    tags: &[String],
    llm_policy: &str,
) -> Result<Case> {
    let id = heimdall_core::new_id();
    let title = pystr::strip(title).to_owned();
    let tags = clean_tags(tags);
    one_of(llm_policy, &LLM_POLICIES, "llm_policy")?;
    sqlx::query!(
        r#"INSERT INTO core."case" (id, title, description, tags, status, noisy_actions, llm_policy)
           VALUES ($1, $2, $3, $4, 'open', false, $5)"#,
        id,
        title,
        description,
        &tags,
        llm_policy,
    )
    .execute(&mut *conn)
    .await?;
    let details = json!({"title": title, "tags": tags, "llm_policy": llm_policy});
    audit::append(conn, entry("case.create", &id, "case", &id, details)).await?;
    get_case(conn, &id).await
}

async fn find_case(conn: &mut PgConnection, case_id: &str) -> Result<Option<Case>> {
    let row = sqlx::query_as!(
        Case,
        r#"SELECT id, title, description, tags, status, noisy_actions, llm_policy, created_at, updated_at
           FROM core."case" WHERE id = $1"#,
        case_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row)
}

/// The case, or 404 `case not found`.
pub async fn get_case(conn: &mut PgConnection, case_id: &str) -> Result<Case> {
    find_case(conn, case_id).await?.ok_or_else(|| CaseError::refused(404, "case not found"))
}

/// Change a case. A change of status to `archived` is audited as `case.archive`, to `open` as
/// `case.reopen` (even when the case was open already), anything else as `case.update`; an update
/// that sets nothing changes nothing, `updated_at` included.
pub async fn update_case(conn: &mut PgConnection, case_id: &str, changes: &CaseChanges) -> Result<Case> {
    let mut case = get_case(conn, case_id).await?;
    let mut applied = Map::new();
    if let Some(title) = &changes.title {
        case.title = pystr::strip(title).to_owned();
        applied.insert("title".into(), json!(case.title));
    }
    if let Some(description) = &changes.description {
        case.description.clone_from(description);
        applied.insert("description_changed".into(), json!(true));
    }
    if let Some(tags) = &changes.tags {
        case.tags = clean_tags(tags);
        applied.insert("tags".into(), json!(case.tags));
    }
    if let Some(noisy) = changes.noisy_actions {
        case.noisy_actions = noisy;
        applied.insert("noisy_actions".into(), json!(noisy));
    }
    if let Some(policy) = &changes.llm_policy {
        one_of(policy, &LLM_POLICIES, "llm_policy")?;
        case.llm_policy.clone_from(policy);
        applied.insert("llm_policy".into(), json!(policy));
    }
    if let Some(status) = &changes.status {
        one_of(status, &CASE_STATUSES, "status")?;
        case.status.clone_from(status);
        applied.insert("status".into(), json!(status));
    }
    if applied.is_empty() {
        return Ok(case);
    }
    let action = match applied.get("status").and_then(Value::as_str) {
        Some("archived") => "case.archive",
        Some("open") => "case.reopen",
        _ => "case.update",
    };
    // The reference stamps the time on the client (`utcnow()`), not the transaction's `now()`.
    let now = OffsetDateTime::now_utc();
    audit::append(conn, entry(action, &case.id, "case", &case.id, Value::Object(applied))).await?;
    sqlx::query!(
        r#"UPDATE core."case" SET title = $2, description = $3, tags = $4, noisy_actions = $5,
               llm_policy = $6, status = $7, updated_at = $8
           WHERE id = $1"#,
        case.id,
        case.title,
        case.description,
        &case.tags,
        case.noisy_actions,
        case.llm_policy,
        case.status,
        now,
    )
    .execute(&mut *conn)
    .await?;
    get_case(conn, case_id).await
}

/// Hard delete, only for cases with no jobs or evidence. Evidence is immutable and stays on record
/// (EVD-007), so the jobs and evidence foreign keys refuse the delete: 409, archive it instead. The
/// audit row is written first; on a refusal the caller rolls the transaction back with it.
pub async fn delete_case(conn: &mut PgConnection, case_id: &str) -> Result<()> {
    let case = get_case(conn, case_id).await?;
    audit::append(conn, entry("case.delete", &case.id, "case", &case.id, json!({"title": case.title})))
        .await?;
    sqlx::query!("SAVEPOINT case_delete").execute(&mut *conn).await?;
    let deleted = sqlx::query!(r#"DELETE FROM core."case" WHERE id = $1"#, case.id).execute(&mut *conn).await;
    match deleted {
        Ok(_) => {
            sqlx::query!("RELEASE SAVEPOINT case_delete").execute(&mut *conn).await?;
            Ok(())
        }
        Err(sqlx::Error::Database(e)) if e.code().is_some_and(|c| c.starts_with("23")) => {
            sqlx::query!("ROLLBACK TO SAVEPOINT case_delete").execute(&mut *conn).await?;
            Err(CaseError::refused(409, "this case has jobs or evidence; archive it instead"))
        }
        Err(e) => Err(e.into()),
    }
}

/// The cases, last changed first; with `status`, only those.
pub async fn list_cases(conn: &mut PgConnection, status: Option<&str>) -> Result<Vec<Case>> {
    let status = status.filter(|s| !s.is_empty());
    let rows = sqlx::query_as!(
        Case,
        r#"SELECT id, title, description, tags, status, noisy_actions, llm_policy, created_at, updated_at
           FROM core."case" WHERE ($1::text IS NULL OR status = $1)
           ORDER BY updated_at DESC, id DESC"#,
        status
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn find_note(conn: &mut PgConnection, note_id: &str) -> Result<Option<Note>> {
    let row = sqlx::query_as!(
        Note,
        "SELECT id, case_id, entity_id, body_md, created_at, updated_at FROM core.note WHERE id = $1",
        note_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row)
}

async fn get_note(conn: &mut PgConnection, note_id: &str) -> Result<Note> {
    find_note(conn, note_id).await?.ok_or_else(|| CaseError::refused(404, "note not found"))
}

/// A note on the case, or on one of its entities (CORE-010): 404 without the case, 422 when the
/// entity isn't in this case. A merged entity still takes notes.
pub async fn create_note(
    conn: &mut PgConnection,
    case_id: &str,
    body_md: &str,
    entity_id: Option<&str>,
) -> Result<Note> {
    get_case(conn, case_id).await?;
    if let Some(entity_id) = entity_id {
        let owner = sqlx::query_scalar!("SELECT case_id FROM graph.entity WHERE id = $1", entity_id)
            .fetch_optional(&mut *conn)
            .await?;
        if owner.as_deref() != Some(case_id) {
            return Err(CaseError::refused(422, "no such entity in this case"));
        }
    }
    let id = heimdall_core::new_id();
    sqlx::query!(
        "INSERT INTO core.note (id, case_id, entity_id, body_md) VALUES ($1, $2, $3, $4)",
        id,
        case_id,
        entity_id,
        body_md
    )
    .execute(&mut *conn)
    .await?;
    let details = json!({"entity_id": entity_id, "length": py_len(body_md)});
    audit::append(conn, entry("note.create", case_id, "note", &id, details)).await?;
    get_note(conn, &id).await
}

/// Replace a note's text.
pub async fn update_note(conn: &mut PgConnection, note_id: &str, body_md: &str) -> Result<Note> {
    let note = get_note(conn, note_id).await?;
    let now = OffsetDateTime::now_utc();
    audit::append(
        conn,
        entry("note.update", &note.case_id, "note", &note.id, json!({"length": py_len(body_md)})),
    )
    .await?;
    sqlx::query!("UPDATE core.note SET body_md = $2, updated_at = $3 WHERE id = $1", note.id, body_md, now)
        .execute(&mut *conn)
        .await?;
    get_note(conn, note_id).await
}

/// Delete a note.
pub async fn delete_note(conn: &mut PgConnection, note_id: &str) -> Result<()> {
    let note = get_note(conn, note_id).await?;
    audit::append(conn, entry("note.delete", &note.case_id, "note", &note.id, Value::Null)).await?;
    sqlx::query!("DELETE FROM core.note WHERE id = $1", note.id).execute(&mut *conn).await?;
    Ok(())
}

/// The case's notes, newest first; with `entity_id`, only the notes on that entity (CORE-010).
pub async fn list_notes(
    conn: &mut PgConnection,
    case_id: &str,
    entity_id: Option<&str>,
) -> Result<Vec<Note>> {
    get_case(conn, case_id).await?;
    let rows = sqlx::query_as!(
        Note,
        r#"SELECT id, case_id, entity_id, body_md, created_at, updated_at FROM core.note
           WHERE case_id = $1 AND ($2::text IS NULL OR entity_id = $2)
           ORDER BY created_at DESC, id DESC"#,
        case_id,
        entity_id
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core001_tags_are_cleaned() {
        let tags: Vec<String> = ["Media", "media", " ", " Port "].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(clean_tags(&tags), vec!["media", "port"]);
    }
}
