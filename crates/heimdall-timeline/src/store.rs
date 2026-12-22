//! What the case holds about each media item's time, read from evidence, run results and geolocation
//! investigations, and put together. Reads only, on the caller's connection.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_fusion::THUMBS_ADAPTER;
use heimdall_fusion::copies::{CaseCopies, DateKind, Match};
use heimdall_fusion::hits::{HIT_KIND, RevImgHit};
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::claim::{self, Claim, Clue, DatedPage, Provenance, SunCheck};
use crate::estimate::{Estimate, resolve};

/// `heimdall_jobs::avatars::ADAPTER`: the avatars it downloads are no media items either (INV-003).
const AVATAR_ADAPTER: &str = "inv_avatar";

/// A sun check counts as made at the confirmed location within this distance of it: the sun is less
/// than two minutes off across it.
const NEAR_CONFIRMED_M: f64 = 25_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Video,
}

/// One media item and everything the case holds about when it was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaTimeline {
    pub sha256: String,
    pub media_kind: MediaKind,
    pub mime: String,
    pub name: Option<String>,
    pub source_url: Option<String>,
    /// From every claim that fits; the timeline is sorted by it.
    pub best: Estimate,
    /// From the claims of high and medium trust only.
    pub firm: Estimate,
    /// Most trusted first.
    pub claims: Vec<Claim>,
}

/// An image or video of the case, deleted ones included: a crop's original can be gone while the
/// crop is still there.
pub(crate) struct Item {
    pub(crate) mime: String,
    pub(crate) name: Option<String>,
    captured_at: OffsetDateTime,
    source_url: Option<String>,
    origin: String,
    from: Provenance,
    derived_from: Option<String>,
    deleted: bool,
}

pub(crate) type Items = HashMap<String, Item>;

/// The original of `sha256` when the case still has it.
pub(crate) fn live_original<'a>(items: &'a Items, sha256: &'a str) -> Option<&'a str> {
    original(items, sha256).filter(|o| items.get(*o).is_some_and(|i| !i.deleted))
}

/// The original a frame, crop or still was taken from, itself if it is one.
fn original<'a>(items: &'a Items, sha256: &'a str) -> Option<&'a str> {
    let mut at = sha256;
    // The chain can't be longer than the case has items, even if rows pointed in a circle.
    for _ in 0..=items.len() {
        match items.get(at)?.derived_from.as_deref().filter(|p| items.contains_key(*p)) {
            Some(parent) => at = parent,
            None => return Some(at),
        }
    }
    None
}

/// The case's media items with their claims, sorted by best estimate (the latest time each can have
/// been made, then the earliest); `None` when there is no such case.
///
/// A media item is an original image or video the operator uploaded or downloaded, and any other
/// (a page screenshot, a thumbnail) that was itself investigated, searched for or read for metadata.
/// Claims about a video's frames and an image's crops count for the original.
pub async fn case_timeline(
    conn: &mut PgConnection,
    case_id: &str,
) -> Result<Option<Vec<MediaTimeline>>, sqlx::Error> {
    if !case_exists(conn, case_id).await? {
        return Ok(None);
    }
    let items = media(conn, case_id).await?;
    timelines(conn, case_id, &items, &BTreeSet::new()).await.map(Some)
}

pub(crate) async fn case_exists(conn: &mut PgConnection, case_id: &str) -> Result<bool, sqlx::Error> {
    let found = sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

/// [`case_timeline`] over the case's `items`, with the originals in `also` counted as media items
/// whatever they are.
pub(crate) async fn timelines(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    also: &BTreeSet<String>,
) -> Result<Vec<MediaTimeline>, sqlx::Error> {
    let mut claims: BTreeMap<String, Vec<Claim>> = items
        .iter()
        .filter(|(_, i)| {
            i.derived_from.is_none()
                && matches!(i.origin.as_str(), "upload" | "download")
                && !matches!(i.from.adapter.as_deref(), Some(THUMBS_ADAPTER | AVATAR_ADAPTER))
        })
        .map(|(sha, _)| sha)
        .chain(also)
        .map(|sha| (sha.clone(), Vec::new()))
        .collect();

    let platforms = uploads(conn, case_id, items, &mut claims).await?;
    metadata(conn, case_id, items, &platforms, &mut claims).await?;
    first_seen(conn, case_id, items, &mut claims).await?;
    posts(conn, case_id, &mut claims).await?;
    investigations(conn, case_id, items, &mut claims).await?;
    sun_checks(conn, case_id, items, &mut claims).await?;
    clues(conn, case_id, items, &mut claims).await?;
    street_views(conn, case_id, items, &mut claims).await?;

    claims.retain(|sha, _| items.get(sha).is_some_and(|i| !i.deleted));
    drop_deleted_evidence(conn, case_id, &mut claims).await?;

    let mut out: Vec<MediaTimeline> = claims
        .into_iter()
        .filter_map(|(sha256, mut claims)| {
            let item = items.get(&sha256)?;
            claims.push(claim::capture(&sha256, item.captured_at, &item.origin, item.from.clone()));
            let resolved = resolve(&mut claims);
            claims.sort_by_key(|c| (c.trust, c.kind));
            Some(MediaTimeline {
                media_kind: if item.mime.starts_with("video/") { MediaKind::Video } else { MediaKind::Image },
                mime: item.mime.clone(),
                name: item.name.clone(),
                source_url: item.source_url.clone(),
                best: resolved.best,
                firm: resolved.firm,
                claims,
                sha256,
            })
        })
        .collect();
    // Every item has a latest time, since saving it is a claim; an unknown earliest one sorts first.
    out.sort_by(|a, b| {
        (a.best.latest, a.best.earliest, &a.sha256).cmp(&(b.best.latest, b.best.earliest, &b.sha256))
    });
    Ok(out)
}

/// The media item that the image or video `sha256` is or was taken from, with its claims.
pub async fn media_timeline(
    conn: &mut PgConnection,
    case_id: &str,
    sha256: &str,
) -> Result<Option<MediaTimeline>, sqlx::Error> {
    let Some(all) = case_timeline(conn, case_id).await? else { return Ok(None) };
    let items = media(conn, case_id).await?;
    let original = original(&items, sha256);
    Ok(all.into_iter().find(|t| Some(t.sha256.as_str()) == original))
}

/// The list of the original of `sha256`, which makes it a media item if it wasn't one yet.
fn of<'a>(
    items: &Items,
    claims: &'a mut BTreeMap<String, Vec<Claim>>,
    sha256: &str,
) -> Option<&'a mut Vec<Claim>> {
    original(items, sha256).map(|o| claims.entry(o.to_owned()).or_default())
}

pub(crate) async fn media(conn: &mut PgConnection, case_id: &str) -> Result<Items, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT e.sha256, e.mime, e.original_name, e.captured_at, e.source_url, e.origin, e.adapter, \
                e.run_id, a.job_id AS \"job_id?\", e.derived_from_sha256, e.deleted_at \
         FROM evidence.item e LEFT JOIN jobs.adapter_run a ON a.id = e.run_id \
         WHERE e.case_id = $1 AND (e.mime LIKE 'image/%' OR e.mime LIKE 'video/%')",
        case_id
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let item = Item {
                mime: r.mime,
                name: r.original_name,
                captured_at: r.captured_at,
                source_url: r.source_url,
                origin: r.origin,
                from: Provenance { adapter: r.adapter, run_id: r.run_id, job_id: r.job_id },
                derived_from: r.derived_from_sha256,
                deleted: r.deleted_at.is_some(),
            };
            (r.sha256, item)
        })
        .collect())
}

/// Upload dates, one per page the media was downloaded from (its newest download). Returns the
/// platform each item came from.
async fn uploads(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<HashMap<String, String>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (r.payload ->> 'media_sha256', page)
                  r.id, r.payload ->> 'media_sha256' AS "sha256!", r.payload, r.run_id, a.adapter, a.job_id,
                  coalesce(r.payload ->> 'webpage_url', r.payload ->> 'source_url', '') AS page
           FROM jobs.run_result r
           JOIN jobs.adapter_run a ON a.id = r.run_id
           JOIN jobs.job j ON j.id = a.job_id
           WHERE j.case_id = $1 AND r.kind = 'MediaItem' AND r.payload ->> 'media_sha256' IS NOT NULL
           ORDER BY r.payload ->> 'media_sha256', page, r.id DESC"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    let mut platforms = HashMap::new();
    for r in rows {
        if let Some(platform) = claim::platform(&r.payload) {
            platforms.insert(r.sha256.clone(), platform.to_owned());
        }
        let from = Provenance { adapter: Some(r.adapter), run_id: Some(r.run_id), job_id: Some(r.job_id) };
        if let Some(claim) = claim::upload(&r.id, &r.payload, from)
            && let Some(list) = of(items, claims, &r.sha256)
        {
            list.push(claim);
        }
    }
    Ok(platforms)
}

/// Dates in the file, from the newest metadata run of each original. A frame's or a crop's own
/// metadata describes what the tool wrote, not the media, and is left out.
async fn metadata(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    platforms: &HashMap<String, String>,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    // Without `tags` and `ffprobe`, which can be megabytes.
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (r.payload ->> 'media_sha256')
                  r.id, r.payload ->> 'media_sha256' AS "sha256!", r.run_id, a.adapter, a.job_id,
                  jsonb_build_object('timestamps', r.payload -> 'timestamps', 'created', r.payload -> 'created',
                                     'evidence', r.payload -> 'evidence') AS "payload!"
           FROM jobs.run_result r
           JOIN jobs.adapter_run a ON a.id = r.run_id
           JOIN jobs.job j ON j.id = a.job_id
           WHERE j.case_id = $1 AND r.kind = 'MediaMetadata' AND r.payload ->> 'media_sha256' IS NOT NULL
           ORDER BY r.payload ->> 'media_sha256', r.id DESC"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    for r in rows {
        if original(items, &r.sha256) != Some(r.sha256.as_str()) {
            continue;
        }
        let from = Provenance { adapter: Some(r.adapter), run_id: Some(r.run_id), job_id: Some(r.job_id) };
        let platform = platforms.get(&r.sha256).map(String::as_str);
        claims.entry(r.sha256).or_default().extend(claim::file_metadata(&r.id, &r.payload, platform, &from));
    }
    Ok(())
}

/// Dated pages with the same picture, one claim per page (its earliest date). A match that only
/// looks alike says nothing about this media.
async fn first_seen(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT r.id, r.payload, r.run_id, a.adapter, a.job_id FROM jobs.run_result r \
         JOIN jobs.adapter_run a ON a.id = r.run_id \
         JOIN jobs.job j ON j.id = a.job_id \
         WHERE j.case_id = $1 AND r.kind = $2 ORDER BY r.id",
        case_id,
        HIT_KIND
    )
    .fetch_all(conn)
    .await?;
    let mut earliest: BTreeMap<(String, String), (OffsetDateTime, DatedPage, Provenance)> = BTreeMap::new();
    for r in rows {
        let Ok(hit) = RevImgHit::validate(&r.payload) else { continue };
        // Searching for it makes a picture a media item, whatever was found.
        let Some(media) = original(items, &hit.frame_sha256).map(str::to_owned) else { continue };
        claims.entry(media.clone()).or_default();
        let Some(at) = hit.first_seen.filter(|_| hit.match_type == "exact") else { continue };
        let key = (media, hit.canonical_url.clone());
        if earliest.get(&key).is_some_and(|(seen, ..)| *seen <= at.utc()) {
            continue;
        }
        let page = DatedPage {
            result_id: r.id,
            evidence_sha256: hit.evidence_sha256().map(str::to_owned),
            engine: hit.engine,
            page_url: hit.page_url,
            title: hit.page_title.filter(|t| !t.is_empty()),
            site: hit.site_name.filter(|s| !s.is_empty()),
            first_seen: at,
        };
        let from = Provenance { adapter: Some(r.adapter), run_id: Some(r.run_id), job_id: Some(r.job_id) };
        earliest.insert(key, (at.utc(), page, from));
    }
    let mut pages: Vec<_> = earliest.into_iter().map(|((media, _), found)| (media, found)).collect();
    pages.sort_by_key(|(_, (at, ..))| *at);
    for (media, (_, page, from)) in pages {
        claims.entry(media).or_default().push(claim::first_seen(page, from));
    }
    Ok(())
}

/// When posts elsewhere that show the same picture were made (03 §9), one claim per post: the
/// platform's time where the case downloaded the post, else the time in the post's number. The pages
/// the item itself was downloaded from are [`uploads`].
async fn posts(
    conn: &mut PgConnection,
    case_id: &str,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let found = CaseCopies::read(conn, case_id, None).await?;
    for (media, list) in claims {
        for copy in found.of(media).iter().filter(|c| c.matched == Match::Exact) {
            let of_kind = |kind| copy.dates.iter().find(|d| d.kind == kind);
            if let Some(date) = of_kind(DateKind::Platform).or_else(|| of_kind(DateKind::PostId)) {
                list.push(claim::posted(copy, date));
            }
        }
    }
    Ok(())
}

/// Every investigated picture is a media item, claims or none. Investigations of a goal or a text (AI-009)
/// have no media, here and in the queries below.
async fn investigations(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let subjects = sqlx::query_scalar!(
        r#"SELECT subject_sha256 AS "subject!" FROM geoint.investigation WHERE case_id = $1 AND goal IS NULL"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    for subject in subjects {
        of(items, claims, &subject);
    }
    Ok(())
}

/// Sun checks that jobs of an investigation ran, newest first; a repeated check counts once. One the
/// operator ran outside an investigation has no media it belongs to.
async fn sun_checks(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let mut rows = sqlx::query!(
        r#"SELECT DISTINCT ON (i.id, a.input)
                  r.id, r.payload -> 'windows' AS "windows!", r.payload -> 'windows_total' AS total,
                  a.input, r.run_id, a.adapter, a.job_id, i.id AS investigation_id,
                  i.subject_sha256 AS "subject_sha256!",
                  EXISTS (
                    SELECT 1 FROM geoint.candidate c
                    WHERE c.investigation_id = i.id AND c.status = 'confirmed'
                      AND ST_DWithin(
                        c.geom::geography,
                        ST_SetSRID(ST_MakePoint((a.input ->> 'longitude')::float8,
                                                (a.input ->> 'latitude')::float8), 4326)::geography,
                        $2)
                  ) AS "confirmed!"
           FROM jobs.run_result r
           JOIN jobs.adapter_run a ON a.id = r.run_id
           JOIN jobs.job j ON j.id = a.job_id
           JOIN geoint.investigation i ON i.id = j.investigation_id AND i.goal IS NULL
           WHERE j.case_id = $1 AND r.kind = 'SunResult' AND r.payload ->> 'mode' = 'times'
             AND r.payload -> 'windows' IS NOT NULL
           ORDER BY i.id, a.input, r.id DESC"#,
        case_id,
        NEAR_CONFIRMED_M
    )
    .fetch_all(conn)
    .await?;
    rows.sort_by(|a, b| b.id.cmp(&a.id));
    for r in rows {
        let check = SunCheck {
            result_id: r.id,
            input: r.input,
            windows: r.windows,
            total: r.total.and_then(|t| t.as_i64()).unwrap_or_default(),
            place_confirmed: r.confirmed,
            investigation_id: r.investigation_id,
        };
        let from = Provenance { adapter: Some(r.adapter), run_id: Some(r.run_id), job_id: Some(r.job_id) };
        if let Some(claim) = claim::sun_window(&check, from)
            && let Some(list) = of(items, claims, &r.subject_sha256)
        {
            list.push(claim);
        }
    }
    Ok(())
}

/// Time ranges that clues give, unless the operator rejected the clue.
async fn clues(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT c.id, c.investigation_id, c.type AS kind, c.summary, c.status, c.constraints, c.run_id,
                  coalesce(c.evidence_sha256, c.frame_sha256, i.subject_sha256) AS "evidence!",
                  i.subject_sha256 AS "subject_sha256!", a.adapter AS "adapter?", a.job_id AS "job_id?"
           FROM geoint.clue c
           JOIN geoint.investigation i ON i.id = c.investigation_id AND i.goal IS NULL
           LEFT JOIN jobs.adapter_run a ON a.id = c.run_id
           WHERE i.case_id = $1 AND c.status <> 'rejected'
           ORDER BY c.id"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    for r in rows {
        let clue = Clue {
            id: r.id,
            investigation_id: r.investigation_id,
            kind: r.kind,
            summary: r.summary,
            accepted: r.status == "accepted",
            constraints: r.constraints,
            evidence_sha256: r.evidence,
        };
        let from = Provenance { adapter: r.adapter, run_id: r.run_id, job_id: r.job_id };
        if let Some(list) = of(items, claims, &r.subject_sha256) {
            list.extend(claim::scene_clues(&clue, &from));
        }
    }
    Ok(())
}

/// Dated street views that jobs of an investigation looked at, once per panorama.
async fn street_views(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (i.subject_sha256, pano)
                  r.id, r.payload, r.run_id, a.adapter, a.job_id, i.id AS investigation_id,
                  i.subject_sha256 AS "subject_sha256!", coalesce(r.payload ->> 'pano_id', r.id) AS pano
           FROM jobs.run_result r
           JOIN jobs.adapter_run a ON a.id = r.run_id
           JOIN jobs.job j ON j.id = a.job_id
           JOIN geoint.investigation i ON i.id = j.investigation_id AND i.goal IS NULL
           WHERE j.case_id = $1 AND r.kind = 'StreetView' AND r.payload ->> 'capture_date' IS NOT NULL
           ORDER BY i.subject_sha256, pano, r.id"#,
        case_id
    )
    .fetch_all(conn)
    .await?;
    for r in rows {
        let from = Provenance { adapter: Some(r.adapter), run_id: Some(r.run_id), job_id: Some(r.job_id) };
        if let Some(claim) = claim::imagery(&r.id, &r.payload, &r.investigation_id, from)
            && let Some(list) = of(items, claims, &r.subject_sha256)
        {
            list.push(claim);
        }
    }
    Ok(())
}

/// A claim cites only live evidence of the case. One whose evidence was deleted stays, and says so.
async fn drop_deleted_evidence(
    conn: &mut PgConnection,
    case_id: &str,
    claims: &mut BTreeMap<String, Vec<Claim>>,
) -> Result<(), sqlx::Error> {
    let cited: HashSet<String> =
        claims.values().flatten().filter_map(|c| c.evidence_sha256.clone()).collect();
    let cited: Vec<String> = cited.into_iter().collect();
    let live: HashSet<String> = sqlx::query_scalar!(
        "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2) AND deleted_at IS NULL",
        case_id,
        &cited
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect();
    for claim in claims.values_mut().flatten() {
        if claim.evidence_sha256.as_ref().is_some_and(|e| !live.contains(e)) {
            claim.evidence_sha256 = None;
            claim.evidence_deleted = true;
        }
    }
    Ok(())
}
