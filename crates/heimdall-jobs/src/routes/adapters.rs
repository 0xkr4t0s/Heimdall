//! `api/routes/adapters.py`: the adapter registry with state, recent health and canary results
//! (CORE-012, NFR-006), and the operator's overrides.

use axum::extract::State;
use axum::http::StatusCode;
use heimdall_adapter_sdk::pystr::repr;
use heimdall_graph::routes::output::{self, pydantic_time};
use heimdall_http::{FieldError, PathParams, Problem, RawBody, Validator};
use heimdall_store::audit::{self, Entry};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{Answer, Fail, JobsState};
use crate::adapter_state::{adapter_state, set_adapter_override};
use crate::canaries::{canary_state, write_dt};

/// Finished runs in the last this many days count towards the metrics.
pub const METRICS_WINDOW_DAYS: i64 = 7;

fn opt_time(at: Option<time::OffsetDateTime>) -> Value {
    at.map_or(Value::Null, |t| Value::String(pydantic_time(t)))
}

/// `round(x)` of a float: to the nearest integer, halves to even.
fn py_round(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `AdapterMetrics`: finished runs in the window. Cancelled runs count as runs but not in the rate.
async fn metrics(conn: &mut PgConnection, name: &str) -> Result<Value, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT count(*) AS "runs!",
                  count(*) FILTER (WHERE status = 'succeeded') AS "succeeded!",
                  count(*) FILTER (WHERE status = 'failed') AS "failed!",
                  percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM finished_at - started_at) * 1000)
                      FILTER (WHERE status = 'succeeded') AS p50,
                  percentile_cont(0.95) WITHIN GROUP (ORDER BY extract(epoch FROM finished_at - started_at) * 1000)
                      FILTER (WHERE status = 'succeeded') AS p95
           FROM jobs.adapter_run
           WHERE adapter = $1 AND status IN ('succeeded', 'failed', 'cancelled')
             AND finished_at >= now() - make_interval(days => $2::int)"#,
        name,
        METRICS_WINDOW_DAYS as i32,
    )
    .fetch_one(conn)
    .await?;
    let decided = row.succeeded + row.failed;
    let rate = if decided > 0 { json!(row.succeeded as f64 / decided as f64) } else { Value::Null };
    Ok(json!({
        "window_days": METRICS_WINDOW_DAYS,
        "runs": row.runs,
        "succeeded": row.succeeded,
        "failed": row.failed,
        "success_rate": rate,
        "latency_p50_ms": row.p50.map(py_round),
        "latency_p95_ms": row.p95.map(py_round),
    }))
}

/// `AdapterOut` for one adapter of the registry, or 404.
pub(crate) async fn describe(conn: &mut PgConnection, state: &JobsState, name: &str) -> Result<Value, Fail> {
    let Some(reg) = state.registry.get(name) else {
        return Err(Problem::new(404, format!("no adapter {}", repr(name))).into());
    };
    let meta = reg.adapter.meta();
    let st = adapter_state(&mut *conn, reg).await?;
    let last_ok = sqlx::query_scalar!(
        "SELECT max(finished_at) FROM jobs.adapter_run WHERE adapter = $1 AND status = 'succeeded'",
        name
    )
    .fetch_one(&mut *conn)
    .await?;
    let last_fail = sqlx::query!(
        "SELECT finished_at, error_class FROM jobs.adapter_run WHERE adapter = $1 AND status = 'failed' \
         ORDER BY finished_at DESC NULLS FIRST LIMIT 1",
        name
    )
    .fetch_optional(&mut *conn)
    .await?;
    let canary = canary_state(&mut *conn, name).await.map_err(|e| Fail::Internal(e.to_string()))?;
    let canary = canary.map_or(Value::Null, |c| {
        json!({
            "last_status": c.last_status,
            "last_run_at": write_dt(&c.last_run_at),
            "last_duration_ms": c.last_duration_ms,
            "last_pass_at": c.last_pass_at.as_ref().map(write_dt),
            "last_failure_at": c.last_failure_at.as_ref().map(write_dt),
            "consecutive_failures": c.consecutive_failures,
            "alert": c.alert(),
            "message": c.message,
        })
    });
    Ok(json!({
        "name": name,
        "title": meta.title,
        "version": meta.version,
        "kind": meta.kind.as_str(),
        "inputs": meta.inputs,
        "outputs": meta.outputs,
        "source_key": meta.source_key,
        "enabled": st.enabled,
        "off_reason": st.reason,
        "egress_route": st.egress_route,
        "default_route": meta.egress.default_route,
        "last_success_at": opt_time(last_ok),
        "last_failure_at": last_fail.as_ref().map_or(Value::Null, |r| opt_time(r.finished_at)),
        "last_failure_class": last_fail.as_ref().and_then(|r| r.error_class.clone()),
        "metrics": metrics(&mut *conn, name).await?,
        "canary": canary,
        "input_schema": reg.adapter.input_schema(),
    }))
}

/// The adapter registry with state, recent health and canary results (CORE-012).
pub(super) async fn list_adapters(State(state): State<JobsState>) -> Answer {
    let mut tx = state.db.begin().await?;
    let mut out = Vec::new();
    for reg in state.registry.iter() {
        out.push(describe(&mut tx, &state, reg.name()).await?);
    }
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct AdapterPatch {
    #[serde(default, deserialize_with = "heimdall_http::body::lax::opt_bool")]
    enabled: Option<bool>,
    #[serde(default)]
    egress_route: Option<String>,
}

pub(super) async fn update_adapter(State(state): State<JobsState>, path: PathParams, raw: RawBody) -> Answer {
    let name = path.get("name").unwrap_or_default().to_owned();
    let mut v = Validator::new();
    let body = v.body::<AdapterPatch>(&raw);
    v.finish()?;
    let Some(body) = body else { return Err(Problem::invalid(Vec::new()).into()) };
    if state.registry.get(&name).is_none() {
        return Err(Problem::new(404, format!("no adapter {}", repr(&name))).into());
    }
    if let Some(route) = &body.egress_route
        && !state.settings.egress_routes.contains_key(route)
    {
        return Err(Problem::new(422, format!("unknown egress route {}", repr(route)))
            .with_errors(vec![FieldError::new(["egress_route"], "not configured")])
            .into());
    }
    let mut tx = state.db.begin().await?;
    let value = set_adapter_override(&mut tx, &name, body.enabled, body.egress_route.as_deref()).await?;
    audit::append(
        &mut tx,
        Entry::new("operator", "settings.adapter").subject("adapter", &name).details(value),
    )
    .await
    .map_err(|e| Fail::Internal(e.to_string()))?;
    let out = describe(&mut tx, &state, &name).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &out))
}
