//! Operator overrides for adapters (enabled, egress route), stored in `core.setting` (CORE-012,
//! 06 §2). Port of `jobs/adapter_state.py`.

use heimdall_adapter_sdk::RegisteredAdapter;
use serde_json::{Map, Value};
use sqlx::PgConnection;

pub fn setting_key(name: &str) -> String {
    format!("adapter:{name}")
}

/// What the operator's overrides and the adapter's manifest make of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterState {
    pub enabled: bool,
    pub egress_route: String,
    /// Why it is off, when it is.
    pub reason: Option<String>,
}

/// Python's truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `str(value)` of a JSON value read from the setting.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        other => other.to_string(),
    }
}

pub async fn read_override(conn: &mut PgConnection, name: &str) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar!("SELECT value FROM core.setting WHERE key = $1", setting_key(name))
        .fetch_optional(conn)
        .await
}

pub async fn adapter_state(
    conn: &mut PgConnection,
    reg: &RegisteredAdapter,
) -> Result<AdapterState, sqlx::Error> {
    let row = read_override(conn, reg.name()).await?;
    Ok(state_from(reg, row.as_ref()))
}

/// The state, given the stored override (None when there is no row).
pub fn state_from(reg: &RegisteredAdapter, row: Option<&Value>) -> AdapterState {
    let meta = reg.adapter.meta();
    let empty = Map::new();
    let over = row.and_then(Value::as_object).unwrap_or(&empty);
    let route = match over.get("egress_route") {
        Some(v) if truthy(v) => py_str(v),
        _ => meta.egress.default_route.clone(),
    };
    if !reg.missing_requirements.is_empty() {
        return AdapterState {
            enabled: false,
            egress_route: route,
            reason: Some(format!("missing configuration: {}", reg.missing_requirements.join(", "))),
        };
    }
    let enabled = over.get("enabled").map_or(meta.enabled_by_default, truthy);
    AdapterState { enabled, egress_route: route, reason: (!enabled).then(|| "turned off".to_owned()) }
}

/// Sets the given overrides (None leaves one as it is) and returns the stored value.
pub async fn set_adapter_override(
    conn: &mut PgConnection,
    name: &str,
    enabled: Option<bool>,
    egress_route: Option<&str>,
) -> Result<Map<String, Value>, sqlx::Error> {
    let row = read_override(conn, name).await?;
    let mut value = row.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(enabled) = enabled {
        value.insert("enabled".into(), Value::Bool(enabled));
    }
    if let Some(route) = egress_route {
        value.insert("egress_route".into(), Value::String(route.to_owned()));
    }
    sqlx::query!(
        "INSERT INTO core.setting (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        setting_key(name),
        Value::Object(value.clone()),
    )
    .execute(conn)
    .await?;
    Ok(value)
}
