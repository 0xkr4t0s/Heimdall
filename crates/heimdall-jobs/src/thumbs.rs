//! Thumbnail runs for reverse-search jobs (M1.9, MV-004, 06 §5). Port of `add_thumbs_run` in
//! `jobs/thumbs.py` (its `case_thumbnails` is `heimdall_fusion::store::case_thumbnails`).
//!
//! When an engine run succeeds, its hits' thumbnails that the case doesn't hold yet are fetched by
//! one `media_thumbs` run added to the same job, so the job (and its SSE stream) ends only once
//! fusion has every pHash it can get. Thumbnails already in the case, or already asked for by
//! another run of this job, aren't fetched again.

use std::collections::HashSet;

use heimdall_adapter_sdk::Registry;
use heimdall_fusion::store::case_thumbnails;
use heimdall_fusion::{HIT_KIND, THUMBS_ADAPTER};
use heimdall_store::audit::{self, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::adapter_state::adapter_state;
use crate::error::{JobError, Result};
use crate::models::{self, AdapterRun, Job};

/// `media_thumbs` takes at most this many per run.
pub const MAX_URLS: usize = 200;

/// Queues a thumbnail run for what `run` found, in the caller's transaction. None when there is
/// nothing to fetch, the job is being cancelled, or the adapter is off or not installed.
pub async fn add_thumbs_run(
    conn: &mut PgConnection,
    registry: &Registry,
    job: &Job,
    run: &AdapterRun,
) -> Result<Option<AdapterRun>> {
    if job.cancel_requested || run.adapter == THUMBS_ADAPTER {
        return Ok(None);
    }
    let Some(reg) = registry.get(THUMBS_ADAPTER) else { return Ok(None) };
    let payloads: Vec<Value> = sqlx::query_scalar!(
        "SELECT payload FROM jobs.run_result WHERE run_id = $1 AND kind = $2 ORDER BY id",
        run.id,
        HIT_KIND,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut wanted: Vec<String> = Vec::new();
    for p in &payloads {
        if let Some(Value::String(u)) = p.get("thumb_url")
            && !u.is_empty()
            && !wanted.contains(u)
        {
            wanted.push(u.clone());
        }
    }
    if wanted.is_empty() {
        return Ok(None);
    }
    let set: HashSet<String> = wanted.iter().cloned().collect();
    let mut have: HashSet<String> =
        case_thumbnails(&mut *conn, &job.case_id, &set).await?.into_keys().collect();
    let asked: Vec<Value> = sqlx::query_scalar!(
        "SELECT input FROM jobs.adapter_run WHERE job_id = $1 AND adapter = $2",
        job.id,
        THUMBS_ADAPTER,
    )
    .fetch_all(&mut *conn)
    .await?;
    for other in &asked {
        if let Some(Value::Array(urls)) = other.get("urls") {
            have.extend(urls.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    let urls: Vec<String> = wanted.into_iter().filter(|u| !have.contains(u)).take(MAX_URLS).collect();
    if urls.is_empty() {
        return Ok(None);
    }
    let state = adapter_state(&mut *conn, reg).await?;
    if !state.enabled {
        return Ok(None);
    }
    let raw = json!({"urls": urls});
    let validated = reg.adapter.validate_input(&raw).map_err(|errors| {
        JobError::Internal(format!(
            "media_thumbs refused its input: {}",
            errors.first().map(ToString::to_string).unwrap_or_default()
        ))
    })?;
    let input = reg.adapter.dump_input(&validated).unwrap_or(raw);
    let meta = reg.adapter.meta();
    let thumbs = AdapterRun::queued(
        &job.id,
        THUMBS_ADAPTER,
        &meta.version,
        &reg.config_hash,
        input,
        meta.queue_name(),
        Some(state.egress_route),
    );
    models::insert_run(&mut *conn, &thumbs).await?;
    let mut details = Map::new();
    details.insert("job_id".into(), json!(job.id));
    details.insert("adapter".into(), json!(THUMBS_ADAPTER));
    details.insert("after_run".into(), json!(run.id));
    details.insert("urls".into(), json!(urls.len()));
    audit::append(
        &mut *conn,
        Entry::new("system", "job.add_run").case(&job.case_id).subject("run", &thumbs.id).details(details),
    )
    .await?;
    Ok(Some(thumbs))
}
