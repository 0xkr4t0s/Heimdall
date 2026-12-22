//! Evidence capture, integrity and tombstone delete (05 §2-5; EVD-001/002/004/005/007/008), ported
//! from `heimdall/evidence/service.py`.
//!
//! The blob is hashed and stored first; the metadata row and its audit record are then written in
//! the caller's transaction (05 §2.4). A failed hash check stores nothing and writes no row. Every
//! function takes the caller's connection, inside the caller's transaction.

use std::path::{Path, PathBuf};

use heimdall_core::evidence::{EvidenceRef, Sha256Hex};
use heimdall_core::timeutil::utcnow;
use heimdall_store::audit::{self, AuditError, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::blobstore::{BlobError, FilesystemBlobStore, StoredBlob};
use crate::mime::{self, MimeError};
use crate::text::{MAX_TEXT_BYTES, is_text_mime, searchable_text};

/// The ways evidence arrives (03 §4).
pub const ORIGINS: [&str; 5] = ["upload", "capture", "download", "api", "derived"];

#[derive(Debug, thiserror::Error)]
pub enum EvidenceError {
    #[error("unknown evidence origin {0:?}")]
    UnknownOrigin(String),
    #[error("derived evidence needs derived_from_sha256 and transform (EVD-008)")]
    DerivedWithoutParent,
    /// No live item with this hash in this case.
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error(transparent)]
    Mime(#[from] MimeError),
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("a blocking task failed: {0}")]
    Task(String),
}

impl EvidenceError {
    /// The hash check before the rename failed (`IntegrityError` in Python).
    pub fn is_integrity(&self) -> bool {
        matches!(self, Self::Blob(BlobError::Integrity { .. }))
    }
}

/// Where evidence came from and who brought it (EVD-002). Checked when a capture starts, as the
/// Python dataclass checks it when it is made.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Provenance {
    pub origin: String,
    /// `operator`, `system` or `adapter:<name>`.
    pub actor: String,
    pub source_url: Option<String>,
    pub original_name: Option<String>,
    pub adapter: Option<String>,
    pub adapter_version: Option<String>,
    pub run_id: Option<String>,
    pub derived_from_sha256: Option<String>,
    pub transform: Option<Map<String, Value>>,
}

impl Provenance {
    pub fn new(origin: impl Into<String>, actor: impl Into<String>) -> Self {
        Self { origin: origin.into(), actor: actor.into(), ..Self::default() }
    }

    /// Evidence made from other evidence (EVD-008): a crop, a frame, a transcript.
    pub fn derived(
        actor: impl Into<String>,
        from_sha256: impl Into<String>,
        transform: Map<String, Value>,
    ) -> Self {
        Self {
            derived_from_sha256: Some(from_sha256.into()),
            transform: Some(transform),
            ..Self::new("derived", actor)
        }
    }

    pub fn check(&self) -> Result<(), EvidenceError> {
        if !ORIGINS.contains(&self.origin.as_str()) {
            return Err(EvidenceError::UnknownOrigin(self.origin.clone()));
        }
        if self.origin == "derived" && (self.derived_from_sha256.is_none() || self.transform.is_none()) {
            return Err(EvidenceError::DerivedWithoutParent);
        }
        Ok(())
    }
}

/// A row of `evidence.item`, without the search text.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceItem {
    pub sha256: String,
    pub case_id: String,
    pub size: i64,
    pub mime: String,
    pub original_name: Option<String>,
    pub captured_at: OffsetDateTime,
    pub source_url: Option<String>,
    pub origin: String,
    pub adapter: Option<String>,
    pub adapter_version: Option<String>,
    pub run_id: Option<String>,
    pub derived_from_sha256: Option<String>,
    /// `None` is stored as JSON `null`, not SQL NULL, as SQLAlchemy stores it.
    pub transform: Option<Value>,
    /// Images: the 64-bit perceptual hash as 16 hex digits.
    pub phash: Option<String>,
    pub archive_urls: Value,
    pub deleted_at: Option<OffsetDateTime>,
    pub tombstone_reason: Option<String>,
}

impl EvidenceItem {
    pub fn reference(&self) -> Result<EvidenceRef, EvidenceError> {
        Ok(EvidenceRef {
            sha256: sha(&self.sha256)?,
            case_id: self.case_id.clone(),
            size: u64::try_from(self.size).unwrap_or_default(),
            mime: self.mime.clone(),
            phash: self.phash.clone(),
        })
    }
}

fn sha(text: &str) -> Result<Sha256Hex, EvidenceError> {
    text.parse().map_err(|_| EvidenceError::Blob(BlobError::NotADigest))
}

/// `bit(64)` text (`0101…`) as 16 hex digits.
pub(crate) fn bits_to_hex(bits: &str) -> Option<String> {
    u64::from_str_radix(bits, 2).ok().map(|v| format!("{v:016x}"))
}

/// 16 hex digits as `bit(64)` text.
pub(crate) fn hex_to_bits(hex: &str) -> Option<String> {
    u64::from_str_radix(hex, 16).ok().map(|v| format!("{v:064b}"))
}

/// What the item queries return, before the pHash is turned into hex.
pub(crate) struct ItemRow {
    pub sha256: String,
    pub case_id: String,
    pub size: i64,
    pub mime: String,
    pub original_name: Option<String>,
    pub captured_at: OffsetDateTime,
    pub source_url: Option<String>,
    pub origin: String,
    pub adapter: Option<String>,
    pub adapter_version: Option<String>,
    pub run_id: Option<String>,
    pub derived_from_sha256: Option<String>,
    pub transform: Option<Value>,
    pub phash_bits: Option<String>,
    pub archive_urls: Value,
    pub deleted_at: Option<OffsetDateTime>,
    pub tombstone_reason: Option<String>,
}

impl From<ItemRow> for EvidenceItem {
    fn from(r: ItemRow) -> Self {
        Self {
            sha256: r.sha256,
            case_id: r.case_id,
            size: r.size,
            mime: r.mime,
            original_name: r.original_name,
            captured_at: r.captured_at,
            source_url: r.source_url,
            origin: r.origin,
            adapter: r.adapter,
            adapter_version: r.adapter_version,
            run_id: r.run_id,
            derived_from_sha256: r.derived_from_sha256,
            // JSON `null` reads as `None`, as SQLAlchemy reads it.
            transform: r.transform.filter(|v| !v.is_null()),
            phash: r.phash_bits.as_deref().and_then(bits_to_hex),
            archive_urls: r.archive_urls,
            deleted_at: r.deleted_at,
            tombstone_reason: r.tombstone_reason,
        }
    }
}

/// One item by its key, deleted or not (`session.get(EvidenceItem, (sha256, case_id))`).
pub async fn get_item(
    conn: &mut PgConnection,
    sha256: &str,
    case_id: &str,
) -> Result<Option<EvidenceItem>, EvidenceError> {
    let row = sqlx::query_as!(
        ItemRow,
        "SELECT sha256, case_id, size, mime, original_name, captured_at, source_url, origin, adapter, \
         adapter_version, run_id, derived_from_sha256, transform, phash::text AS phash_bits, \
         archive_urls, deleted_at, tombstone_reason \
         FROM evidence.item WHERE sha256 = $1 AND case_id = $2",
        sha256,
        case_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(EvidenceItem::from))
}

/// A live item by hash, in the given case or in any case (the API's `_item`).
pub async fn find_live(
    conn: &mut PgConnection,
    sha256: &str,
    case_id: Option<&str>,
) -> Result<Option<EvidenceItem>, EvidenceError> {
    let row = sqlx::query_as!(
        ItemRow,
        "SELECT sha256, case_id, size, mime, original_name, captured_at, source_url, origin, adapter, \
         adapter_version, run_id, derived_from_sha256, transform, phash::text AS phash_bits, \
         archive_urls, deleted_at, tombstone_reason \
         FROM evidence.item WHERE sha256 = $1 AND deleted_at IS NULL AND ($2::varchar IS NULL OR case_id = $2) \
         LIMIT 1",
        sha256,
        case_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(EvidenceItem::from))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, EvidenceError> + Send + 'static,
) -> Result<T, EvidenceError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| EvidenceError::Task(e.to_string()))?
}

fn is_image(mime: &str) -> bool {
    mime.starts_with("image/")
}

/// The search text of a file on disk: text types up to [`MAX_TEXT_BYTES`].
fn text_of_file(path: &Path, mime: &str) -> Result<Option<String>, EvidenceError> {
    if !is_text_mime(mime) || std::fs::metadata(path)?.len() > MAX_TEXT_BYTES {
        return Ok(None);
    }
    Ok(searchable_text(mime, &std::fs::read(path)?))
}

/// Store a scratch file (consumed) as evidence for a case. `expected_sha256` is the hash taken
/// while the bytes were received; when the file no longer has it nothing is stored.
pub async fn capture_file(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    path: &Path,
    provenance: &Provenance,
    expected_sha256: Option<&str>,
) -> Result<EvidenceRef, EvidenceError> {
    provenance.check()?;
    let store = store.clone();
    let path: PathBuf = path.to_owned();
    let expected = expected_sha256.map(str::to_owned);
    let (blob, mime, phash, text) = blocking(move || {
        let mime = mime::sniff_mime(&path)?;
        // Both before put_file moves the file.
        let phash = if is_image(&mime) {
            std::fs::read(&path).ok().and_then(|raw| heimdall_imaging::phash::phash_or_none(&raw))
        } else {
            None
        };
        let text = text_of_file(&path, &mime)?;
        let blob = store.put_file(&path, expected.as_deref())?;
        Ok((blob, mime, phash, text))
    })
    .await?;
    record(conn, case_id, &blob, &mime, phash, text, provenance).await
}

/// Store bytes as evidence for a case.
pub async fn capture_bytes(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    data: Vec<u8>,
    provenance: &Provenance,
) -> Result<EvidenceRef, EvidenceError> {
    provenance.check()?;
    let store = store.clone();
    let (blob, mime, phash, text) = blocking(move || {
        let mime = mime::sniff_mime_bytes(&data)?;
        let phash = if is_image(&mime) { heimdall_imaging::phash::phash_or_none(&data) } else { None };
        let text = searchable_text(&mime, &data);
        let blob = store.put_bytes(&data)?;
        Ok((blob, mime, phash, text))
    })
    .await?;
    record(conn, case_id, &blob, &mime, phash, text, provenance).await
}

async fn record(
    conn: &mut PgConnection,
    case_id: &str,
    blob: &StoredBlob,
    mime: &str,
    phash: Option<String>,
    text: Option<String>,
    p: &Provenance,
) -> Result<EvidenceRef, EvidenceError> {
    let mut existing = get_item(conn, &blob.sha256, case_id).await?;
    if let Some(item) = &existing
        && item.deleted_at.is_none()
    {
        return item.reference();
    }
    let size = i64::try_from(blob.size).unwrap_or(i64::MAX);
    let bits = phash.as_deref().and_then(hex_to_bits);
    if existing.is_none() {
        let transform = p.transform.clone().map_or(Value::Null, Value::Object);
        // Another capture of the same bytes may be inserting this row right now. The insert waits for
        // its transaction and does nothing if that one commits; its row is then the item.
        let inserted = sqlx::query!(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, source_url, \
             origin, adapter, adapter_version, run_id, derived_from_sha256, transform, phash, text_content, \
             archive_urls) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14::text::bit(64), $15, '{}'::jsonb) \
             ON CONFLICT (sha256, case_id) DO NOTHING",
            blob.sha256,
            case_id,
            size,
            mime,
            p.original_name,
            utcnow(),
            p.source_url,
            p.origin,
            p.adapter,
            p.adapter_version,
            p.run_id,
            p.derived_from_sha256,
            transform,
            bits,
            text,
        )
        .execute(&mut *conn)
        .await?
        .rows_affected();
        if inserted == 0 {
            let item = get_item(conn, &blob.sha256, case_id).await?.ok_or(sqlx::Error::RowNotFound)?;
            if item.deleted_at.is_none() {
                return item.reference();
            }
            existing = Some(item);
        }
    }
    if existing.is_some() {
        // Captured again after a tombstone delete: the record comes back, the deletion stays in the
        // audit log.
        sqlx::query!(
            "UPDATE evidence.item SET deleted_at = NULL, tombstone_reason = NULL, \
             phash = COALESCE(phash, $3::text::bit(64)), text_content = COALESCE($4, text_content) \
             WHERE sha256 = $1 AND case_id = $2",
            blob.sha256,
            case_id,
            bits,
            text,
        )
        .execute(&mut *conn)
        .await?;
    }
    let details = json!({
        "size": blob.size,
        "mime": mime,
        "origin": p.origin,
        "source_url": p.source_url,
        "adapter": p.adapter,
        "adapter_version": p.adapter_version,
        "run_id": p.run_id,
        "derived_from": p.derived_from_sha256,
        "dedup": !blob.created,
        "restored": existing.is_some(),
    });
    let entry = Entry::new(&p.actor, "evidence.capture")
        .case(case_id)
        .subject("evidence", &blob.sha256)
        .details(object(details));
    audit::append(conn, entry).await?;
    Ok(EvidenceRef {
        sha256: sha(&blob.sha256)?,
        case_id: case_id.to_owned(),
        size: blob.size,
        mime: mime.to_owned(),
        phash,
    })
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Add a third-party archive copy to `archive_urls` (EVD-004, 05 §2.6). Metadata only: the blob and
/// its hash never change. Audited in the caller's transaction; the entry's keys go into the audit
/// details after `service` and `run_id`, and replace them when they share a name.
pub async fn record_archive(
    conn: &mut PgConnection,
    sha256: &str,
    case_id: &str,
    service: &str,
    entry: &Map<String, Value>,
    actor: &str,
    run_id: Option<&str>,
) -> Result<(), EvidenceError> {
    let item = get_item(conn, sha256, case_id).await?;
    let Some(item) = item.filter(|i| i.deleted_at.is_none()) else {
        return Err(EvidenceError::NotFound(sha256.to_owned()));
    };
    let mut urls = match item.archive_urls {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    urls.insert(service.to_owned(), Value::Object(entry.clone()));
    sqlx::query!(
        "UPDATE evidence.item SET archive_urls = $3 WHERE sha256 = $1 AND case_id = $2",
        sha256,
        case_id,
        Value::Object(urls),
    )
    .execute(&mut *conn)
    .await?;
    let mut details = Map::new();
    details.insert("service".to_owned(), json!(service));
    details.insert("run_id".to_owned(), json!(run_id));
    details.extend(entry.clone());
    let audit_entry =
        Entry::new(actor, "evidence.archive").case(case_id).subject("evidence", sha256).details(details);
    audit::append(conn, audit_entry).await?;
    Ok(())
}

/// What an integrity check found (EVD-005).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    pub sha256: String,
    pub ok: bool,
    pub observed_sha256: Option<String>,
    pub detail: Option<String>,
}

pub const BLOB_MISSING: &str = "blob file is missing";
pub const HASH_MISMATCH: &str = "content hash does not match";

/// Hash one blob again and record the check (EVD-005). A failure is logged as an error (CRITICAL in
/// Python); the caller raises the alert (`heimdall_monitors::integrity`, CORE-009).
pub async fn verify_blob(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    sha256: &str,
) -> Result<VerifyOutcome, EvidenceError> {
    let store = store.clone();
    let key = sha256.to_owned();
    let observed = blocking(move || Ok(store.verify(&key)?)).await?;
    let outcome = match &observed {
        None => VerifyOutcome {
            sha256: sha256.to_owned(),
            ok: false,
            observed_sha256: None,
            detail: Some(BLOB_MISSING.to_owned()),
        },
        Some(h) if h != sha256 => VerifyOutcome {
            sha256: sha256.to_owned(),
            ok: false,
            observed_sha256: Some(h.clone()),
            detail: Some(HASH_MISMATCH.to_owned()),
        },
        Some(h) => VerifyOutcome {
            sha256: sha256.to_owned(),
            ok: true,
            observed_sha256: Some(h.clone()),
            detail: None,
        },
    };
    sqlx::query!(
        "INSERT INTO evidence.integrity_check (sha256, checked_at, ok, observed_sha256, detail) VALUES ($1, $2, $3, $4, $5)",
        outcome.sha256,
        utcnow(),
        outcome.ok,
        outcome.observed_sha256,
        outcome.detail,
    )
    .execute(&mut *conn)
    .await?;
    if !outcome.ok {
        tracing::error!(
            module = "evidence",
            sha256,
            detail = outcome.detail.as_deref(),
            observed = observed.as_deref(),
            "evidence.integrity_failure"
        );
    }
    Ok(outcome)
}

/// Check every blob a live item refers to, in hash order.
pub async fn verify_all(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
) -> Result<Vec<VerifyOutcome>, EvidenceError> {
    let hashes = sqlx::query_scalar!(
        "SELECT DISTINCT sha256 FROM evidence.item WHERE deleted_at IS NULL ORDER BY sha256"
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::with_capacity(hashes.len());
    for h in hashes {
        out.push(verify_blob(conn, store, &h).await?);
    }
    Ok(out)
}

/// Operator-only delete (EVD-007). Keeps the row with its hash; removes the blob only when no other
/// case still uses it. Returns whether the blob file was removed.
///
/// As in Python, the blob is removed before the caller commits: if the commit then fails, the row
/// stays live and its blob is gone.
pub async fn tombstone_delete(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    sha256: &str,
    case_id: &str,
    reason: &str,
) -> Result<bool, EvidenceError> {
    let item = get_item(conn, sha256, case_id).await?;
    if item.is_none_or(|i| i.deleted_at.is_some()) {
        return Err(EvidenceError::NotFound(sha256.to_owned()));
    }
    sqlx::query!(
        "UPDATE evidence.item SET deleted_at = $3, tombstone_reason = $4 WHERE sha256 = $1 AND case_id = $2",
        sha256,
        case_id,
        utcnow(),
        reason,
    )
    .execute(&mut *conn)
    .await?;
    let others = sqlx::query_scalar!(
        "SELECT count(*) FROM evidence.item WHERE sha256 = $1 AND case_id <> $2 AND deleted_at IS NULL",
        sha256,
        case_id,
    )
    .fetch_one(&mut *conn)
    .await?
    .unwrap_or(0);
    let remove_blob = others == 0;
    let entry = Entry::new("operator", "evidence.delete")
        .case(case_id)
        .subject("evidence", sha256)
        .detail("reason", reason)
        .detail("blob_removed", remove_blob);
    audit::append(conn, entry).await?;
    if remove_blob {
        let store = store.clone();
        let key = sha256.to_owned();
        blocking(move || Ok(store.delete(&key)?)).await?;
    }
    Ok(remove_blob)
}

/// A case's live items, newest first, `limit` of them, after the `before` key
/// (`(captured_at, sha256)`) when given.
pub async fn list_items(
    conn: &mut PgConnection,
    case_id: &str,
    limit: i64,
    before: Option<(OffsetDateTime, &str)>,
) -> Result<Vec<EvidenceItem>, EvidenceError> {
    let (before_at, before_sha) = before.map_or((None, None), |(at, s)| (Some(at), Some(s)));
    let rows = sqlx::query_as!(
        ItemRow,
        "SELECT sha256, case_id, size, mime, original_name, captured_at, source_url, origin, adapter, \
         adapter_version, run_id, derived_from_sha256, transform, phash::text AS phash_bits, \
         archive_urls, deleted_at, tombstone_reason \
         FROM evidence.item WHERE case_id = $1 AND deleted_at IS NULL \
         AND ($2::timestamptz IS NULL OR (captured_at, sha256) < ($2, $3::varchar)) \
         ORDER BY captured_at DESC, sha256 DESC LIMIT $4",
        case_id,
        before_at,
        before_sha,
        limit,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(EvidenceItem::from).collect())
}

/// Fill `text_content` for text evidence captured before global search (CORE-007), up to `limit`
/// items per call. Returns how many items were looked at; 0 means none are left. An item with no
/// text (or whose blob is gone) gets `""`: looked at, nothing to index.
pub async fn index_text(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    limit: i64,
) -> Result<usize, EvidenceError> {
    let rows = sqlx::query!(
        "SELECT sha256, case_id, mime FROM evidence.item \
         WHERE text_content IS NULL AND deleted_at IS NULL \
         AND (mime LIKE 'text/%' OR mime = 'application/xhtml+xml') AND size <= $1 \
         ORDER BY captured_at, sha256 LIMIT $2",
        MAX_TEXT_BYTES as i64,
        limit,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in &rows {
        let path = store.path(&row.sha256)?;
        let mime = row.mime.clone();
        let text =
            blocking(move || if path.exists() { text_of_file(&path, &mime) } else { Ok(None) }).await?;
        sqlx::query!(
            "UPDATE evidence.item SET text_content = $3 WHERE sha256 = $1 AND case_id = $2",
            row.sha256,
            row.case_id,
            text.unwrap_or_default(),
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evd008_derived_evidence_requires_parent_and_transform() {
        let mut p = Provenance::new("derived", "system");
        p.derived_from_sha256 = Some("a".repeat(64));
        assert!(matches!(p.check(), Err(EvidenceError::DerivedWithoutParent)));
        assert!(p.check().is_err_and(|e| e.to_string().contains("EVD-008")));
        assert!(Provenance::derived("system", "a".repeat(64), Map::new()).check().is_ok());
        assert!(matches!(Provenance::new("scraped", "system").check(), Err(EvidenceError::UnknownOrigin(_))));
    }

    #[test]
    fn phash_bits_round_trip() {
        assert_eq!(hex_to_bits("8000000000000001").as_deref(), Some(&*format!("1{}1", "0".repeat(62))));
        assert_eq!(
            bits_to_hex(&hex_to_bits("8ce7f058b83a27ca").unwrap_or_default()).as_deref(),
            Some("8ce7f058b83a27ca")
        );
    }
}
