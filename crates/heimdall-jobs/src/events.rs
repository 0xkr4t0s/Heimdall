//! Run events: written to `jobs.run_event` in the caller's transaction, then published on the
//! Redis channel `job:{id}` after the commit (02 §6.1, 07 §4). Port of `jobs/events.py`.

use heimdall_adapter_sdk::events::{EventType, WireEvent, channel};
use heimdall_core::timeutil::py_isoformat;
use heimdall_http::pyjson::{self, Separators};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::error::{JobError, Result};
use crate::models::RunEvent;

/// `ts` as the wire writes it: `isoformat()` with `Z` for UTC.
pub fn wire_ts(ts: time::OffsetDateTime) -> String {
    py_isoformat(ts).replace("+00:00", "Z")
}

/// The event as published and as the stream sends it, its fields in the reference's order (a
/// payload's keys come out sorted: a JSON reader doesn't care).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Wire {
    pub id: i64,
    pub job_id: String,
    pub run_id: Option<String>,
    pub adapter: Option<String>,
    #[serde(rename = "type")]
    pub event_type: String,
    pub ts: String,
    pub payload: Value,
}

pub fn wire(event: &RunEvent, adapter: Option<&str>) -> Wire {
    Wire {
        id: event.id,
        job_id: event.job_id.clone(),
        run_id: event.run_id.clone(),
        adapter: adapter.map(str::to_owned),
        event_type: event.event_type.clone(),
        ts: wire_ts(event.ts),
        payload: event.payload.clone(),
    }
}

/// [`wire`] as a JSON value.
pub fn to_wire(event: &RunEvent, adapter: Option<&str>) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), event.id.into());
    out.insert("job_id".into(), event.job_id.clone().into());
    out.insert("run_id".into(), event.run_id.clone().map_or(Value::Null, Value::String));
    out.insert("adapter".into(), adapter.map_or(Value::Null, |a| Value::String(a.to_owned())));
    out.insert("type".into(), event.event_type.clone().into());
    out.insert("ts".into(), wire_ts(event.ts).into());
    out.insert("payload".into(), event.payload.clone());
    Value::Object(out)
}

/// The SDK's typed form of [`to_wire`].
pub fn wire_event(event: &RunEvent, adapter: Option<&str>) -> Option<WireEvent> {
    Some(WireEvent {
        id: event.id,
        job_id: event.job_id.clone(),
        run_id: event.run_id.clone(),
        adapter: adapter.map(str::to_owned),
        event_type: EventType::parse(&event.event_type).ok()?,
        ts: wire_ts(event.ts),
        payload: event.payload.as_object().cloned().unwrap_or_default(),
    })
}

/// Stages an event in the caller's transaction. Publish it after the commit.
pub async fn add_event(
    conn: &mut PgConnection,
    job_id: &str,
    run_id: Option<&str>,
    event_type: &str,
    payload: Value,
) -> Result<RunEvent> {
    EventType::parse(event_type).map_err(JobError::Internal)?;
    let row = sqlx::query!(
        "INSERT INTO jobs.run_event (job_id, run_id, type, payload) VALUES ($1, $2, $3, $4) RETURNING id, ts",
        job_id,
        run_id,
        event_type,
        payload,
    )
    .fetch_one(conn)
    .await?;
    Ok(RunEvent {
        id: row.id,
        job_id: job_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        ts: row.ts,
        event_type: event_type.to_owned(),
        payload,
    })
}

/// `json.dumps(to_wire(event))` on the job's channel.
pub async fn publish(redis: &ConnectionManager, event: &RunEvent, adapter: Option<&str>) -> Result<()> {
    let text = pyjson::dumps(&wire(event, adapter), Separators::Default)
        .map_err(|e| JobError::Internal(e.to_string()))?;
    let mut conn = redis.clone();
    redis::cmd("PUBLISH").arg(channel(&event.job_id)).arg(text).query_async::<i64>(&mut conn).await?;
    Ok(())
}

/// Publishes events staged by a transaction that has committed, in order.
pub async fn publish_all(redis: &ConnectionManager, events: &[(RunEvent, Option<String>)]) -> Result<()> {
    for (event, adapter) in events {
        publish(redis, event, adapter.as_deref()).await?;
    }
    Ok(())
}
