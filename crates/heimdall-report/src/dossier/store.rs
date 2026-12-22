//! `core.dossier` and its blocks. Every function runs inside the caller's transaction.

use ::time::OffsetDateTime;
use heimdall_core::ids::new_id;
use heimdall_core::timeutil::utcnow;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_graph::routes::output::{opt_time, time};
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;

use super::block::{Block, Show};
use super::change::{Fact, facts};
use super::live::Reader;
use crate::gather::GatherError;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("case not found")]
    NoCase,
    #[error("dossier not found")]
    NoDossier,
    /// Somebody, or another tab, saved it since it was read.
    #[error("the dossier was changed since you opened it (it is at revision {now} now); load it again")]
    Stale { now: i32 },
    #[error("{}", .0.iter().map(|e| e.msg.as_str()).collect::<Vec<_>>().join("; "))]
    Invalid(Vec<FieldError>),
    #[error(transparent)]
    Gather(#[from] GatherError),
}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        Self::Gather(e.into())
    }
}

impl From<audit::AuditError> for StoreError {
    fn from(e: audit::AuditError) -> Self {
        Self::Gather(e.into())
    }
}

type Result<T, E = StoreError> = std::result::Result<T, E>;

/// A dossier without its blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Head {
    pub id: String,
    pub case_id: String,
    pub title: String,
    pub revision: i32,
    #[serde(serialize_with = "time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "time")]
    pub updated_at: OffsetDateTime,
}

/// A block where it was put.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub block: Block,
    /// When it was put in, or last marked as seen; none for text.
    pub at: Option<OffsetDateTime>,
    pub facts: Vec<Fact>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dossier {
    pub head: Head,
    pub blocks: Vec<Placed>,
}

/// A dossier in the list of its case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listed {
    pub id: String,
    pub title: String,
    pub revision: i32,
    pub blocks: i64,
    #[serde(serialize_with = "time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "time")]
    pub updated_at: OffsetDateTime,
    /// The start of its last finished export.
    #[serde(serialize_with = "opt_time")]
    pub exported_at: Option<OffsetDateTime>,
}

async fn case_exists(conn: &mut PgConnection, case_id: &str) -> Result<()> {
    let found = sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?;
    found.map(|_| ()).ok_or(StoreError::NoCase)
}

/// The case's dossiers, last changed first.
pub async fn list(conn: &mut PgConnection, case_id: &str) -> Result<Vec<Listed>> {
    case_exists(conn, case_id).await?;
    let found = sqlx::query_as!(
        Listed,
        r#"SELECT d.id, d.title, d.revision, d.created_at, d.updated_at,
                  (SELECT count(*) FROM core.dossier_block b WHERE b.dossier_id = d.id) AS "blocks!",
                  (SELECT max(j.created_at) FROM jobs.job j
                   WHERE j.case_id = d.case_id AND j.recipe = $2 AND j.status = 'succeeded'
                     AND j.input->'dossier'->>'id' = d.id) AS exported_at
           FROM core.dossier d WHERE d.case_id = $1 ORDER BY d.updated_at DESC, d.id DESC"#,
        case_id,
        crate::run::ADAPTER,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(found)
}

async fn blocks(conn: &mut PgConnection, id: &str) -> Result<Vec<Placed>> {
    let rows = sqlx::query!(
        r#"SELECT id, block, placed_at, placed FROM core.dossier_block WHERE dossier_id = $1 ORDER BY "position""#,
        id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        // Read as a request is: a block written by an older version has to fit still.
        let show =
            Show::read(&row.block, &["block".into(), row.id.as_str().into()]).map_err(StoreError::Invalid)?;
        let facts = row.placed.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        out.push(Placed { block: Block { id: row.id, show }, at: row.placed_at, facts });
    }
    Ok(out)
}

pub async fn get(conn: &mut PgConnection, id: &str) -> Result<Dossier> {
    let head = sqlx::query_as!(
        Head,
        "SELECT id, case_id, title, revision, created_at, updated_at FROM core.dossier WHERE id = $1",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(StoreError::NoDossier)?;
    Ok(Dossier { blocks: blocks(conn, id).await?, head })
}

/// [`get`], holding the row until the transaction ends.
async fn locked(conn: &mut PgConnection, id: &str) -> Result<Dossier> {
    sqlx::query_scalar!("SELECT id FROM core.dossier WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NoDossier)?;
    get(conn, id).await
}

/// Looks at each new or changed block once, which finds out whether it can be shown at all; one that
/// was there keeps what it showed when it was put in.
async fn place(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    old: Vec<Placed>,
    blocks: Vec<Block>,
    loc: &[LocPart],
) -> Result<Vec<Placed>> {
    let mut reader = Reader::new(conn, store, case_id);
    let (mut out, mut errors) = (Vec::with_capacity(blocks.len()), Vec::new());
    for (n, block) in blocks.into_iter().enumerate() {
        if !block.show.is_live() {
            out.push(Placed { block, at: None, facts: Vec::new() });
            continue;
        }
        if let Some(was) = old.iter().find(|p| p.block.id == block.id && p.block.show.same_as(&block.show)) {
            out.push(Placed { block, at: was.at, facts: was.facts.clone() });
            continue;
        }
        let at: Vec<LocPart> = loc.iter().cloned().chain([n.into()]).collect();
        match reader.read(&block.show, &at).await? {
            Ok(now) => match now.problem() {
                None => out.push(Placed { block, at: Some(utcnow()), facts: facts(&now) }),
                Some(msg) => errors.push(FieldError { loc: at, msg }),
            },
            Err(found) => errors.extend(found),
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(StoreError::Invalid(errors)) }
}

async fn write(conn: &mut PgConnection, id: &str, placed: &[Placed]) -> Result<()> {
    sqlx::query!("DELETE FROM core.dossier_block WHERE dossier_id = $1", id).execute(&mut *conn).await?;
    let ids: Vec<String> = placed.iter().map(|p| p.block.id.clone()).collect();
    let shows: Vec<Value> = placed.iter().map(|p| Value::Object(p.block.show.to_json())).collect();
    let at: Vec<Option<OffsetDateTime>> = placed.iter().map(|p| p.at).collect();
    let facts: Vec<Option<Value>> =
        placed.iter().map(|p| p.at.and_then(|_| serde_json::to_value(&p.facts).ok())).collect();
    sqlx::query!(
        r#"INSERT INTO core.dossier_block (dossier_id, id, "position", block, placed_at, placed)
           SELECT $1, x.id, x.n, x.block, x.placed_at, x.placed
           FROM unnest($2::varchar[], $3::jsonb[], $4::timestamptz[], $5::jsonb[])
                WITH ORDINALITY AS x(id, block, placed_at, placed, n)"#,
        id,
        &ids,
        &shows,
        &at as &[Option<OffsetDateTime>],
        &facts as &[Option<Value>],
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

fn entry(action: &str, head: &Head, blocks: usize) -> Entry {
    Entry::new("operator", action)
        .case(&head.case_id)
        .subject("dossier", &head.id)
        .detail("title", head.title.as_str())
        .detail("revision", head.revision)
        .detail("blocks", blocks)
}

pub async fn create(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    title: &str,
    blocks: Vec<Block>,
) -> Result<Dossier> {
    case_exists(conn, case_id).await?;
    let placed = place(conn, store, case_id, Vec::new(), blocks, &["body".into(), "blocks".into()]).await?;
    let id = new_id();
    sqlx::query!("INSERT INTO core.dossier (id, case_id, title) VALUES ($1, $2, $3)", id, case_id, title)
        .execute(&mut *conn)
        .await?;
    write(conn, &id, &placed).await?;
    let dossier = get(conn, &id).await?;
    audit::append(conn, entry("dossier.create", &dossier.head, placed.len())).await?;
    Ok(dossier)
}

/// Saves it as it stands in the editor, made from `revision`. Without a difference nothing is written.
pub async fn update(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    id: &str,
    revision: i32,
    title: &str,
    blocks: Vec<Block>,
) -> Result<Dossier> {
    let old = locked(conn, id).await?;
    if old.head.revision != revision {
        return Err(StoreError::Stale { now: old.head.revision });
    }
    if old.head.title == title && old.blocks.iter().map(|p| &p.block).eq(blocks.iter()) {
        return Ok(old);
    }
    let loc = ["body".into(), "blocks".into()];
    let placed = place(conn, store, &old.head.case_id, old.blocks, blocks, &loc).await?;
    write(conn, id, &placed).await?;
    sqlx::query!(
        "UPDATE core.dossier SET title = $2, revision = revision + 1, updated_at = now() WHERE id = $1",
        id,
        title,
    )
    .execute(&mut *conn)
    .await?;
    let dossier = get(conn, id).await?;
    audit::append(conn, entry("dossier.update", &dossier.head, placed.len())).await?;
    Ok(dossier)
}

pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<()> {
    let old = locked(conn, id).await?;
    sqlx::query!("DELETE FROM core.dossier WHERE id = $1", id).execute(&mut *conn).await?;
    audit::append(conn, entry("dossier.delete", &old.head, old.blocks.len())).await?;
    Ok(())
}

/// Takes what the block shows now as what the operator knows. It is no change of the document, so the
/// revision stays.
pub async fn mark_seen(conn: &mut PgConnection, id: &str, seen: &Placed) -> Result<()> {
    let facts = serde_json::to_value(&seen.facts).unwrap_or(Value::Null);
    sqlx::query!(
        "UPDATE core.dossier_block SET placed = $3, placed_at = $4 WHERE dossier_id = $1 AND id = $2",
        id,
        seen.block.id,
        facts,
        seen.at,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}
