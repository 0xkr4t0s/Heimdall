//! What the operator wants to be told about each area. The caller holds the transaction.

use heimdall_core::config::AlertSeverity;
use heimdall_graph::routes::output::{opt_time, time};
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::{Error, Result};

/// The shortest and longest silence that counts as dark, in minutes. A ship at rest is stored every ten.
pub const DARK_MIN: (i32, i32) = (30, 10_080);
/// The shortest and longest stay that counts as loitering, in minutes.
pub const LOITER_MIN: (i32, i32) = (20, 1440);

/// Whom entering, leaving and going dark is told of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    /// The aircraft and ships watched in the area's case, or outside any case. An area outside any case
    /// goes by all watches.
    #[default]
    Watched,
    Any,
}

impl Who {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Watched => "watched",
            Self::Any => "any",
        }
    }
}

/// The alerts to have on an area, checked by the routes.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAreaAlert {
    pub aircraft: bool,
    pub vessels: bool,
    pub who: Who,
    pub enter: bool,
    pub leave: bool,
    pub dark_min: Option<i32>,
    pub loiter_min: Option<i32>,
    pub severity: AlertSeverity,
}

/// The alerts on an area as the API gives them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AreaAlert {
    pub aoi_id: String,
    pub aircraft: bool,
    pub vessels: bool,
    pub who: String,
    pub enter: bool,
    pub leave: bool,
    pub dark_min: Option<i32>,
    pub loiter_min: Option<i32>,
    pub severity: String,
    /// When its positions were last looked at; `None` until the first time.
    #[serde(serialize_with = "opt_time")]
    pub checked_at: Option<OffsetDateTime>,
    #[serde(serialize_with = "time")]
    pub updated_at: OffsetDateTime,
}

/// The alerts on every area, on those of a case, or on one.
pub async fn list(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    aoi_id: Option<&str>,
) -> Result<Vec<AreaAlert>> {
    Ok(sqlx::query_as!(
        AreaAlert,
        "SELECT w.aoi_id, w.aircraft, w.vessels, w.who, w.enter, w.leave, w.dark_min, w.loiter_min, w.severity,
                w.checked_at, w.updated_at
         FROM monitors.area_alert w JOIN geo.aoi a ON a.id = w.aoi_id
         WHERE ($1::varchar IS NULL OR a.case_id = $1) AND ($2::varchar IS NULL OR w.aoi_id = $2)
         ORDER BY w.aoi_id",
        case_id,
        aoi_id
    )
    .fetch_all(conn)
    .await?)
}

/// Sets the alerts on an area, in place of those it had. What is known of who is there stays.
pub async fn set(
    conn: &mut PgConnection,
    aoi_id: &str,
    new: &NewAreaAlert,
    now: OffsetDateTime,
) -> Result<()> {
    let area = sqlx::query!("SELECT case_id FROM geo.aoi WHERE id = $1 FOR SHARE", aoi_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Error::refused(404, "area not found"))?;
    sqlx::query!(
        "INSERT INTO monitors.area_alert (aoi_id, aircraft, vessels, who, enter, leave, dark_min, loiter_min, severity)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (aoi_id) DO UPDATE SET aircraft = EXCLUDED.aircraft, vessels = EXCLUDED.vessels,
             who = EXCLUDED.who, enter = EXCLUDED.enter, leave = EXCLUDED.leave, dark_min = EXCLUDED.dark_min,
             loiter_min = EXCLUDED.loiter_min, severity = EXCLUDED.severity, updated_at = now()",
        aoi_id,
        new.aircraft,
        new.vessels,
        new.who.as_str(),
        new.enter,
        new.leave,
        new.dark_min,
        new.loiter_min,
        new.severity.as_str()
    )
    .execute(&mut *conn)
    .await?;
    // Who is silent for that long already went dark before the operator asked.
    if let Some(minutes) = new.dark_min {
        sqlx::query!(
            "UPDATE monitors.area_mover SET dark = true
             WHERE aoi_id = $1 AND inside AND NOT dark AND ts < $2::timestamptz - make_interval(mins => $3)",
            aoi_id,
            now,
            minutes
        )
        .execute(&mut *conn)
        .await?;
    }
    let details = json!({
        "aircraft": new.aircraft, "vessels": new.vessels, "who": new.who.as_str(), "enter": new.enter,
        "leave": new.leave, "dark_min": new.dark_min, "loiter_min": new.loiter_min,
        "severity": new.severity.as_str(),
    });
    record(conn, "area_alert.set", area.case_id.as_deref(), aoi_id, details).await
}

/// Ends the alerts on an area. Those raised stay.
pub async fn delete(conn: &mut PgConnection, aoi_id: &str) -> Result<()> {
    let gone = sqlx::query!(
        "DELETE FROM monitors.area_alert w USING geo.aoi a
         WHERE w.aoi_id = $1 AND a.id = w.aoi_id RETURNING a.case_id",
        aoi_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| Error::refused(404, "this area has no alerts"))?;
    record(conn, "area_alert.delete", gone.case_id.as_deref(), aoi_id, json!({})).await
}

/// Last in a transaction: it takes the audit log's lock.
async fn record(
    conn: &mut PgConnection,
    action: &str,
    case_id: Option<&str>,
    aoi_id: &str,
    details: serde_json::Value,
) -> Result<()> {
    let mut entry = Entry::new("operator", action).subject("aoi", aoi_id);
    if let Some(case_id) = case_id {
        entry = entry.case(case_id);
    }
    audit::append(conn, entry.details(details.as_object().cloned().unwrap_or_default())).await?;
    Ok(())
}
