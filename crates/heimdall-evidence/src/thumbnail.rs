//! Small pictures of evidence, for screens (UI-010, ADR-0072).
//!
//! One is made when it is first asked for and kept under `cache/` beside the evidence: it is no
//! evidence itself, has no row and no hash on record, and can be made again at any time. A video
//! shows one of its keyframes (`media_keyframes`), so its picture is that frame's. The picture of a
//! blob goes with the blob ([`FilesystemBlobStore::delete`]).

use heimdall_imaging::MediaType;
use sqlx::PgConnection;
use tokio::sync::Semaphore;

use crate::blobstore::{BlobError, FilesystemBlobStore};
use crate::browse::Kind;
use crate::service::{EvidenceError, EvidenceItem};

/// Pixels on the long edge; a long, narrow picture keeps more ([`heimdall_imaging::small_picture`]).
pub const EDGE: u32 = 480;
/// `transform.op` of a video's keyframes.
pub const KEYFRAME_OP: &str = "keyframe";

/// Pictures decoded at once. One of the largest accepted takes over a gigabyte, and a screen asks for
/// dozens together.
static DECODING: Semaphore = Semaphore::const_new(2);

/// A small picture, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub media_type: &'static str,
    pub data: Vec<u8>,
}

/// The image an item is shown by: itself, or for a video the keyframe with the most detail, which
/// is the largest file, since all are saved alike (the first one is often black). `None` when the item
/// is neither, can't be decoded (it has no pHash), or is a video without keyframes in this case.
pub async fn picture_of(conn: &mut PgConnection, item: &EvidenceItem) -> Result<Option<String>, sqlx::Error> {
    match Kind::of(&item.mime) {
        Kind::Image => Ok(item.phash.as_ref().map(|_| item.sha256.clone())),
        Kind::Video => {
            sqlx::query_scalar!(
                "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND derived_from_sha256 = $2 \
                 AND deleted_at IS NULL AND phash IS NOT NULL AND transform ->> 'op' = $3 \
                 ORDER BY size DESC, sha256 LIMIT 1",
                item.case_id,
                item.sha256,
                KEYFRAME_OP,
            )
            .fetch_optional(conn)
            .await
        }
        _ => Ok(None),
    }
}

/// The small picture of an image blob, from the cache or made now. `None` when the blob is missing or
/// can't be decoded. A cache that can't be written costs time, not the picture.
pub async fn of_image(store: &FilesystemBlobStore, sha256: &str) -> Result<Option<Thumbnail>, EvidenceError> {
    if let Some(kept) = kept(store, sha256).await? {
        return Ok(Some(kept));
    }
    let permit = DECODING.acquire().await.map_err(|e| EvidenceError::Task(e.to_string()))?;
    // Another request may have made it while this one waited.
    if let Some(kept) = kept(store, sha256).await? {
        return Ok(Some(kept));
    }
    let (store, sha256) = (store.clone(), sha256.to_owned());
    let made = tokio::task::spawn_blocking(move || {
        // Held until the work is done, also when the browser has gone.
        let _permit = permit;
        make(&store, &sha256)
    });
    made.await.map_err(|e| EvidenceError::Task(e.to_string()))?
}

fn make(store: &FilesystemBlobStore, sha256: &str) -> Result<Option<Thumbnail>, EvidenceError> {
    let Some(raw) = read_if_there(&store.path(sha256)?)? else { return Ok(None) };
    let picture = match heimdall_imaging::small_picture(&raw, EDGE) {
        Ok(picture) => picture,
        Err(e) => {
            tracing::warn!(module = "evidence", sha256, error = %e, "evidence.thumbnail_undecodable");
            return Ok(None);
        }
    };
    if let Err(e) = store.put_thumbnail(sha256, &picture.data) {
        tracing::warn!(module = "evidence", sha256, error = %e, "evidence.thumbnail_not_kept");
    }
    Ok(Some(Thumbnail { media_type: picture.media_type.as_str(), data: picture.data }))
}

async fn kept(store: &FilesystemBlobStore, sha256: &str) -> Result<Option<Thumbnail>, EvidenceError> {
    let path = store.thumbnail_path(sha256)?;
    let read = tokio::task::spawn_blocking(move || read_if_there(&path));
    let data = match read.await.map_err(|e| EvidenceError::Task(e.to_string()))? {
        Ok(Some(data)) => data,
        Ok(None) => return Ok(None),
        Err(e) => {
            tracing::warn!(module = "evidence", sha256, error = %e, "evidence.thumbnail_unreadable");
            return Ok(None);
        }
    };
    let media_type = if data.starts_with(b"\xff\xd8\xff") {
        MediaType::Jpeg
    } else if data.starts_with(b"\x89PNG") {
        MediaType::Png
    } else {
        return Ok(None); // not one of ours: made again and replaced
    };
    Ok(Some(Thumbnail { media_type: media_type.as_str(), data }))
}

fn read_if_there(path: &std::path::Path) -> Result<Option<Vec<u8>>, BlobError> {
    match std::fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
