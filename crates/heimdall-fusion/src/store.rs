//! What fusion reads from the database, and "add to graph" (MV-009, GRAPH-001, M2.13): ports of
//! `jobs/promote.py` and the lookup half of `jobs/thumbs.py` (`case_thumbnails`). Queuing the
//! thumbnail runs (`add_thumbs_run`) is part of the job runner and stays with `heimdall-jobs`.
//!
//! Reverse-search hits stay in `jobs.run_result` (03 §5); the operator promotes a fused group, and
//! each page in it becomes an `HdWebResult` keyed by its canonical URL. Every hit of that page is
//! written with its own engine run as provenance (and the results page it was parsed from as
//! evidence), so the entity shows which engines found it and from which frame's search. A thumbnail
//! pHash cites the `media_thumbs` copy it was computed from. Promoting again only moves `last_seen`.
//!
//! Every function takes the caller's connection; `add_group` writes the graph, so it must run in a
//! transaction.

use std::collections::{HashMap, HashSet};

use heimdall_core::timeutil::py_isoformat;
use heimdall_ftm::Props;
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_graph::service::{WriteOptions, default_confidence};
use heimdall_graph::{Origin, Source, WriteResult, write_entity};
use sqlx::PgConnection;

use crate::error::FusionError;
use crate::fuse::{FusedGroup, THUMBS_ADAPTER, Thumb};
use crate::hits::{HIT_KIND, RevImgHit};
use crate::url::domain_of;

/// The schema a promoted page becomes.
pub const SCHEMA: &str = "HdWebResult";
/// `media_thumbs`' result: the URL as listed and the SHA-256 of its copy.
pub const THUMB_KIND: &str = "Thumbnail";
/// Run statuses that are final (`TERMINAL_RUN`).
pub const TERMINAL_RUN: [&str; 3] = ["succeeded", "failed", "cancelled"];

/// The kind of an adapter (`api`, `browser`, `ai`…) by name, as the adapter registry knows it;
/// `None` for an adapter it doesn't hold. Decides the default confidence of a hit's statements.
pub type AdapterKinds = dyn Fn(&str) -> Option<String> + Send + Sync;

/// A hit and the engine run that found it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredHit {
    pub hit: RevImgHit,
    pub run_id: String,
    pub adapter: String,
}

/// The job fusion reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub case_id: String,
    pub status: String,
}

/// A thumbnail copy the case holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseThumb {
    pub sha256: String,
    pub mime: String,
    /// 16 hex digits, `None` if it couldn't be hashed.
    pub phash: Option<String>,
    /// The `media_thumbs` run whose result named this URL (not the evidence row's own run: the case
    /// may have held the bytes before, from another URL or adapter).
    pub run_id: String,
}

pub async fn get_job(conn: &mut PgConnection, job_id: &str) -> Result<Option<Job>, sqlx::Error> {
    sqlx::query_as!(Job, "SELECT id, case_id, status FROM jobs.job WHERE id = $1", job_id)
        .fetch_optional(conn)
        .await
}

/// Every engine's hits in the job, with the run that found each, in result order. A stored hit that
/// no longer validates (an older engine version) is skipped.
pub async fn job_hits(conn: &mut PgConnection, job_id: &str) -> Result<Vec<StoredHit>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT r.payload, a.id AS run_id, a.adapter FROM jobs.run_result r \
         JOIN jobs.adapter_run a ON a.id = r.run_id \
         WHERE a.job_id = $1 AND r.kind = $2 ORDER BY r.id",
        job_id,
        HIT_KIND,
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            RevImgHit::validate(&r.payload).ok().map(|hit| StoredHit {
                hit,
                run_id: r.run_id,
                adapter: r.adapter,
            })
        })
        .collect())
}

/// The case's live copies of these thumbnail URLs, newest fetch first per URL.
///
/// Looked up through `media_thumbs`' results, not the evidence row's `source_url`: evidence is one
/// row per (sha256, case), so a thumbnail whose bytes the case already held keeps the first row's
/// `source_url` and run.
pub async fn case_thumbnails(
    conn: &mut PgConnection,
    case_id: &str,
    urls: &HashSet<String>,
) -> Result<HashMap<String, CaseThumb>, sqlx::Error> {
    if urls.is_empty() {
        return Ok(HashMap::new());
    }
    let mut wanted: Vec<String> = urls.iter().cloned().collect();
    wanted.sort();
    let rows = sqlx::query!(
        r#"SELECT r.payload ->> 'url' AS "url!", e.sha256, e.mime, e.phash::text AS phash_bits, a.id AS run_id
           FROM jobs.run_result r
           JOIN jobs.adapter_run a ON a.id = r.run_id
           JOIN jobs.job j ON j.id = a.job_id
           JOIN evidence.item e ON e.case_id = j.case_id AND e.sha256 = r.payload ->> 'sha256'
           WHERE j.case_id = $1 AND a.adapter = $2 AND r.kind = $3
             AND r.payload ->> 'url' = ANY($4) AND e.deleted_at IS NULL
           ORDER BY r.id DESC"#,
        case_id,
        THUMBS_ADAPTER,
        THUMB_KIND,
        &wanted,
    )
    .fetch_all(conn)
    .await?;
    let mut out = HashMap::new();
    for r in rows {
        out.entry(r.url).or_insert_with(|| CaseThumb {
            sha256: r.sha256,
            mime: r.mime,
            phash: r.phash_bits.as_deref().and_then(bits_to_hex),
            run_id: r.run_id,
        });
    }
    Ok(out)
}

/// `bit(64)` text as 16 hex digits.
fn bits_to_hex(bits: &str) -> Option<String> {
    u64::from_str_radix(bits, 2).ok().map(|v| format!("{v:016x}"))
}

/// The case's copies of these hits' thumbnails, by the URL the engine listed.
pub async fn thumbnails(
    conn: &mut PgConnection,
    case_id: &str,
    hits: &[RevImgHit],
) -> Result<HashMap<String, Thumb>, sqlx::Error> {
    let urls: HashSet<String> = hits.iter().filter_map(|h| h.thumb_url.clone()).collect();
    let found = case_thumbnails(conn, case_id, &urls).await?;
    Ok(found
        .into_iter()
        .map(|(url, t)| (url, Thumb { sha256: t.sha256, phash: t.phash, run_id: Some(t.run_id) }))
        .collect())
}

/// The statuses of the job's thumbnail runs.
pub async fn thumbnail_run_statuses(
    conn: &mut PgConnection,
    job_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT status FROM jobs.adapter_run WHERE job_id = $1 AND adapter = $2",
        job_id,
        THUMBS_ADAPTER
    )
    .fetch_all(conn)
    .await
}

/// The id the page's `HdWebResult` has in the case.
pub fn web_result_id(case_id: &str, url: &str) -> Result<String, FusionError> {
    let mut props = Props::new();
    props.set("canonicalUrl", [url]);
    Ok(heimdall_ftm::entity_id(case_id, SCHEMA, &props)?)
}

/// Fills each group's `entity_ids` with the web results of its pages already in the graph.
pub async fn mark_in_graph(
    conn: &mut PgConnection,
    case_id: &str,
    groups: &mut [FusedGroup],
) -> Result<(), FusionError> {
    let mut ids: HashMap<String, String> = HashMap::new();
    for url in groups.iter().flat_map(|g| g.urls.iter()) {
        if !ids.contains_key(url) {
            ids.insert(url.clone(), web_result_id(case_id, url)?);
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let mut wanted: Vec<String> = ids.values().cloned().collect();
    wanted.sort();
    wanted.dedup();
    let existing: HashSet<String> = sqlx::query_scalar!(
        "SELECT id FROM graph.entity WHERE id = ANY($1) AND case_id = $2",
        &wanted,
        case_id
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect();
    for g in groups.iter_mut() {
        g.entity_ids = g.urls.iter().map(|u| &ids[u]).filter(|id| existing.contains(*id)).cloned().collect();
    }
    Ok(())
}

/// `datetime.isoformat()`.
fn isoformat(at: &PyDateTime) -> String {
    match at.offset {
        Some(offset) => py_isoformat(at.local.assume_offset(offset)),
        None => {
            let text = py_isoformat(at.local.assume_utc());
            text.strip_suffix("+00:00").unwrap_or(&text).to_owned()
        }
    }
}

/// Writes one `HdWebResult` per page of `group`, with every hit of that page as provenance.
/// Returns one result per page, in the group's order (best page first).
pub async fn add_group(
    conn: &mut PgConnection,
    case_id: &str,
    group: &FusedGroup,
    hits: &[StoredHit],
    thumbs: &HashMap<String, Thumb>,
    kinds: &AdapterKinds,
    actor: &str,
) -> Result<Vec<WriteResult>, FusionError> {
    let live = live_evidence(conn, case_id, hits).await?;
    let mut written = Vec::new();
    for url in &group.urls {
        let mut writes: Vec<WriteResult> = Vec::new();
        let page_hits: Vec<&StoredHit> = hits.iter().filter(|h| h.hit.canonical_url == *url).collect();
        for stored in &page_hits {
            let hit = &stored.hit;
            let evidence = hit.evidence_sha256();
            let mut props = Props::new();
            props.set("canonicalUrl", [url.as_str()]);
            props.set("url", [hit.page_url.as_str()]);
            props.set("title", hit.page_title.iter().filter(|t| !t.is_empty()).cloned());
            let domain = domain_of(&hit.page_url)?;
            props.set("domain", domain.into_iter().filter(|d| !d.is_empty()));
            props.set("engines", [hit.engine.as_str()]);
            props.set("firstSeen", hit.first_seen.iter().map(isoformat));
            let kind = kinds(&stored.adapter).unwrap_or_default();
            let source = Source {
                origin: Origin::Adapter,
                actor: actor.to_owned(),
                adapter: Some(stored.adapter.clone()),
                run_id: Some(stored.run_id.clone()),
                evidence_sha256: evidence.filter(|e| live.contains(*e)).map(str::to_owned),
                confidence: default_confidence(&kind),
                ai_status: None,
                ai_meta: None,
            };
            writes.push(write_entity(conn, case_id, SCHEMA, &props, &source, WriteOptions::default()).await?);
        }
        let mut seen: Vec<&str> = Vec::new();
        for thumb_url in page_hits.iter().filter_map(|h| h.hit.thumb_url.as_deref()) {
            if seen.contains(&thumb_url) {
                continue;
            }
            seen.push(thumb_url);
            let Some(thumb) = thumbs.get(thumb_url) else { continue };
            let Some(phash) = thumb.phash.as_deref().filter(|p| !p.is_empty()) else { continue };
            let source = Source {
                origin: Origin::Adapter,
                actor: actor.to_owned(),
                adapter: Some(THUMBS_ADAPTER.to_owned()),
                run_id: thumb.run_id.clone(),
                evidence_sha256: Some(thumb.sha256.clone()),
                confidence: 1.0,
                ai_status: None,
                ai_meta: None,
            };
            let mut props = Props::new();
            props.set("canonicalUrl", [url.as_str()]);
            props.set("thumbnailPhash", [phash]);
            writes.push(write_entity(conn, case_id, SCHEMA, &props, &source, WriteOptions::default()).await?);
        }
        if let Some(last) = writes.last() {
            written.push(WriteResult {
                entity: last.entity.clone(),
                created: writes.iter().any(|w| w.created),
                new_statements: writes.iter().map(|w| w.new_statements).sum(),
            });
        }
    }
    Ok(written)
}

/// The results-page captures the hits name that are still live evidence of the case: a statement
/// can only cite those, and a tombstoned capture leaves the hit without evidence, not unwritable.
async fn live_evidence(
    conn: &mut PgConnection,
    case_id: &str,
    hits: &[StoredHit],
) -> Result<HashSet<String>, sqlx::Error> {
    let named = hits.iter().filter_map(|h| h.hit.evidence_sha256().map(str::to_owned)).collect();
    live_evidence_of(conn, case_id, named).await
}

/// Which of `named` are live evidence of the case.
pub(crate) async fn live_evidence_of(
    conn: &mut PgConnection,
    case_id: &str,
    mut named: Vec<String>,
) -> Result<HashSet<String>, sqlx::Error> {
    if named.is_empty() {
        return Ok(HashSet::new());
    }
    named.sort();
    named.dedup();
    let rows = sqlx::query_scalar!(
        "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2) AND deleted_at IS NULL",
        case_id,
        &named,
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}
