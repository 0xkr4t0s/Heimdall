//! `GET /evidence/{sha256}/tools` (UI-011): what can be run on an evidence item, and how each last
//! ended on it.

use axum::extract::State;
use axum::http::StatusCode;
use heimdall_evidence::service as evidence;
use heimdall_geoint::service::list_investigations;
use heimdall_graph::routes::output;
use heimdall_http::{PathParams, Problem, QueryParams, StrRule, Validator};
use serde_json::json;

use super::{Answer, Fail, JobsState};
use crate::evidence_tools::evidence_tools;

/// The tools that take the item, and the geolocation investigation on it: the one still in progress,
/// else the newest. `case_id` picks the case, as for the item itself.
pub(super) async fn list_evidence_tools(
    State(state): State<JobsState>,
    path: PathParams,
    query: QueryParams,
) -> Answer {
    let internal = |error: String| Fail::Internal(error);
    let mut v = Validator::new();
    let case_id = v.opt_string(query.param("case_id"), StrRule::any()).filter(|c| !c.is_empty());
    v.finish()?;
    let sha256 = path.get("sha256").unwrap_or_default();
    let mut tx = state.db.begin().await?;
    let item = evidence::find_live(&mut tx, sha256, case_id.as_deref())
        .await
        .map_err(|e| internal(e.to_string()))?
        .ok_or_else(|| Problem::new(404, "evidence not found"))?;
    let tools = evidence_tools(&mut tx, &state.registry, &item).await?;
    let mut on_it = list_investigations(&mut tx, &item.case_id, Some(&item.sha256))
        .await
        .map_err(|e| internal(e.to_string()))?;
    tx.commit().await?;
    let current = on_it.iter().position(|i| i.status != "closed").unwrap_or(0);
    let investigation = (!on_it.is_empty()).then(|| on_it.swap_remove(current).view()).transpose();
    Ok(output::json(
        StatusCode::OK,
        &json!({
            "sha256": item.sha256,
            "case_id": item.case_id,
            "tools": tools,
            "investigation": investigation.map_err(|e| internal(e.to_string()))?,
        }),
    ))
}
