//! Near-duplicate finder (MV-014), ported from `heimdall/evidence/neardup.py`: images and frames in a
//! case that look like other evidence.
//!
//! Every image gets a 64-bit pHash at capture (03 §4, ADR-0015), so the comparison runs in Postgres
//! as `bit_count(a # b)` over all live evidence in every case. The threshold matches keyframe dedup
//! and fusion grouping (Hamming distance ≤ 6).

use sqlx::PgConnection;
use time::OffsetDateTime;

pub const DEFAULT_MAX_DISTANCE: i64 = 6;
/// Beyond this, unrelated images start to match.
pub const MAX_DISTANCE_LIMIT: i64 = 16;
pub const DEFAULT_PER_ITEM: i64 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub sha256: String,
    pub case_id: String,
    pub distance: i64,
    pub mime: String,
    pub original_name: Option<String>,
    pub captured_at: OffsetDateTime,
    pub origin: String,
    pub derived_from_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearDuplicates {
    /// The item in the case asked about.
    pub sha256: String,
    /// All matches; `matches` holds the closest `per_item`.
    pub total: i64,
    pub matches: Vec<Match>,
}

#[derive(Debug, thiserror::Error)]
pub enum NearDupError {
    #[error("max_distance must be between 0 and {MAX_DISTANCE_LIMIT}")]
    DistanceOutOfRange,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Each image in the case that has near-duplicates, closest matches first, in hash order.
///
/// Matches come from all cases, this one included; the same bytes in another case count (distance
/// 0). Deleted evidence on either side is left out.
pub async fn find_for_case(
    conn: &mut PgConnection,
    case_id: &str,
    max_distance: i64,
    per_item: i64,
) -> Result<Vec<NearDuplicates>, NearDupError> {
    if !(0..=MAX_DISTANCE_LIMIT).contains(&max_distance) {
        return Err(NearDupError::DistanceOutOfRange);
    }
    let rows = sqlx::query!(
        r#"SELECT item AS "item!", sha256 AS "sha256!", case_id AS "case_id!", distance AS "distance!",
                  mime AS "mime!", original_name, captured_at AS "captured_at!", origin AS "origin!",
                  derived_from_sha256, total AS "total!"
           FROM (
             SELECT a.sha256 AS item, b.sha256, b.case_id, bit_count(a.phash # b.phash) AS distance,
                    b.mime, b.original_name, b.captured_at, b.origin, b.derived_from_sha256,
                    row_number() OVER (PARTITION BY a.sha256
                                       ORDER BY bit_count(a.phash # b.phash), b.captured_at DESC, b.sha256, b.case_id) AS rank,
                    count(*) OVER (PARTITION BY a.sha256) AS total
             FROM evidence.item a
             JOIN evidence.item b ON b.phash IS NOT NULL AND b.deleted_at IS NULL
             WHERE a.case_id = $1 AND a.phash IS NOT NULL AND a.deleted_at IS NULL
               AND NOT (b.sha256 = a.sha256 AND b.case_id = a.case_id)
               AND bit_count(a.phash # b.phash) <= $2
           ) AS pairs
           WHERE rank <= $3
           ORDER BY item, rank"#,
        case_id,
        max_distance,
        per_item,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut found: Vec<NearDuplicates> = Vec::new();
    for r in rows {
        if found.last().is_none_or(|g| g.sha256 != r.item) {
            found.push(NearDuplicates { sha256: r.item.clone(), total: r.total, matches: Vec::new() });
        }
        if let Some(group) = found.last_mut() {
            group.matches.push(Match {
                sha256: r.sha256,
                case_id: r.case_id,
                distance: r.distance,
                mime: r.mime,
                original_name: r.original_name,
                captured_at: r.captured_at,
                origin: r.origin,
                derived_from_sha256: r.derived_from_sha256,
            });
        }
    }
    Ok(found)
}
