//! `/area-alerts` and `/aois/{aoi_id}/alerts` (GEO-007): what the operator wants to be told about each
//! area. The areas themselves are `heimdall-collector`'s.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, put};
use heimdall_core::config::AlertSeverity;
use heimdall_graph::routes::output;
use heimdall_http::body::{RawBody, lax};
use heimdall_http::{IntRule, PathParams, Problem, QueryParams, Validator};
use heimdall_jobs::models::now;
use serde::{Deserialize, Serialize};

use super::{Answer, MonitorsState};
use crate::areas::store::{self, AreaAlert, DARK_MIN, LOITER_MIN, NewAreaAlert, Who};

pub(super) fn router() -> Router<MonitorsState> {
    Router::new()
        .route("/area-alerts", get(list_area_alerts))
        .route("/aois/{aoi_id}/alerts", put(set_area_alert).delete(delete_area_alert))
}

#[derive(Serialize)]
struct AreaAlertsOut {
    items: Vec<AreaAlert>,
}

/// The alerts on every area, or on those of a case.
async fn list_area_alerts(State(state): State<MonitorsState>, query: QueryParams) -> Answer {
    let items = store::list(&mut *state.db.acquire().await?, query.get("case_id"), None).await?;
    Ok(output::json(StatusCode::OK, &AreaAlertsOut { items }))
}

#[derive(Deserialize)]
struct AreaAlertIn {
    #[serde(default)]
    aircraft: bool,
    #[serde(default)]
    vessels: bool,
    #[serde(default)]
    who: Who,
    #[serde(default)]
    enter: bool,
    #[serde(default)]
    leave: bool,
    #[serde(default, deserialize_with = "lax::opt_int")]
    dark_min: Option<i64>,
    #[serde(default, deserialize_with = "lax::opt_int")]
    loiter_min: Option<i64>,
    #[serde(default)]
    severity: AlertSeverity,
}

fn minutes(v: &mut Validator, field: &str, value: Option<i64>, (min, max): (i32, i32)) -> Option<i32> {
    let rule = IntRule::required().ge(i64::from(min)).le(i64::from(max));
    let checked = v.check(&["body", field], rule.check(&value?.to_string()));
    checked.and_then(|n| i32::try_from(n).ok())
}

/// Sets the alerts on an area, in place of those it had.
async fn set_area_alert(State(state): State<MonitorsState>, path: PathParams, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let new = v.body::<AreaAlertIn>(&raw).map(|input| {
        if !input.aircraft && !input.vessels {
            v.check::<()>(&["body", "aircraft"], Err("choose aircraft, ships or both".to_owned()));
        }
        if !input.enter && !input.leave && input.dark_min.is_none() && input.loiter_min.is_none() {
            v.check::<()>(&["body", "enter"], Err("choose at least one thing to be told".to_owned()));
        }
        NewAreaAlert {
            aircraft: input.aircraft,
            vessels: input.vessels,
            who: input.who,
            enter: input.enter,
            leave: input.leave,
            dark_min: minutes(&mut v, "dark_min", input.dark_min, DARK_MIN),
            loiter_min: minutes(&mut v, "loiter_min", input.loiter_min, LOITER_MIN),
            severity: input.severity,
        }
    });
    v.finish()?;
    let Some(new) = new else { return Err(Problem::invalid(Vec::new()).into()) };
    let id = path.get("aoi_id").unwrap_or_default();
    let mut tx = state.db.begin().await?;
    store::set(&mut tx, id, &new, now()).await?;
    let set = store::list(&mut tx, None, Some(id)).await?.pop();
    tx.commit().await?;
    let set = set.ok_or_else(|| Problem::new(404, "area not found"))?;
    Ok(output::json(StatusCode::OK, &set))
}

/// Ends the alerts on an area. The area and the alerts raised stay.
async fn delete_area_alert(State(state): State<MonitorsState>, path: PathParams) -> Answer {
    let mut tx = state.db.begin().await?;
    store::delete(&mut tx, path.get("aoi_id").unwrap_or_default()).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
