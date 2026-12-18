//! Live canary results per adapter, stored in `core.setting` (CORE-012, 08 §5). Port of
//! `jobs/canaries.py`: `scripts/run_canaries.py` runs each adapter's live canary on the host and
//! records the outcome with `heimdall canaries record` (R22); the adapter health page reads it.

use heimdall_geoint_types::datetime::PyDateTime;
use serde_json::{Map, Value};
use sqlx::PgConnection;

/// Consecutive failures that raise an alert (08 §5).
pub const ALERT_AFTER: i64 = 2;
pub const MESSAGE_MAX: usize = 500;
pub const STATUSES: [&str; 3] = ["passed", "failed", "skipped"];

pub fn canary_key(name: &str) -> String {
    format!("canary:{name}")
}

/// One adapter's result from one canary run (`CanaryOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct CanaryOutcome {
    pub adapter: String,
    pub status: String,
    pub ran_at: PyDateTime,
    pub duration_ms: i64,
    pub message: Option<String>,
}

/// What the adapter health page shows (`CanaryState`). A skipped run changes nothing but
/// `last_status` and `last_run_at`, so it neither clears nor extends a failure streak.
#[derive(Debug, Clone, PartialEq)]
pub struct CanaryState {
    pub last_status: String,
    pub last_run_at: PyDateTime,
    pub last_duration_ms: i64,
    pub last_pass_at: Option<PyDateTime>,
    pub last_failure_at: Option<PyDateTime>,
    pub consecutive_failures: i64,
    pub message: Option<String>,
}

/// A datetime as pydantic writes it in JSON mode (naive ones without an offset).
pub fn write_dt(at: &PyDateTime) -> String {
    at.to_string()
}

impl CanaryState {
    pub fn alert(&self) -> bool {
        self.consecutive_failures >= ALERT_AFTER
    }

    /// `model_dump(mode="json")`.
    pub fn to_value(&self) -> Value {
        let dt = |v: &Option<PyDateTime>| v.as_ref().map_or(Value::Null, |d| Value::String(write_dt(d)));
        let mut m = Map::new();
        m.insert("last_status".into(), self.last_status.clone().into());
        m.insert("last_run_at".into(), write_dt(&self.last_run_at).into());
        m.insert("last_duration_ms".into(), self.last_duration_ms.into());
        m.insert("last_pass_at".into(), dt(&self.last_pass_at));
        m.insert("last_failure_at".into(), dt(&self.last_failure_at));
        m.insert("consecutive_failures".into(), self.consecutive_failures.into());
        m.insert("message".into(), self.message.clone().map_or(Value::Null, Value::String));
        Value::Object(m)
    }

    /// `CanaryState.model_validate(row.value)` for the values this module writes; anything else
    /// is an error (the reference raises `ValidationError`).
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let obj = value.as_object().ok_or("canary state is not an object")?;
        let dt = |k: &str| -> Result<Option<PyDateTime>, String> {
            match obj.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => PyDateTime::from_value(v).map(Some),
            }
        };
        let int = |k: &str| obj.get(k).and_then(Value::as_i64);
        let status = obj.get("last_status").and_then(Value::as_str).ok_or("last_status")?;
        if !STATUSES.contains(&status) {
            return Err(format!("last_status {status:?}"));
        }
        Ok(Self {
            last_status: status.to_owned(),
            last_run_at: dt("last_run_at")?.ok_or("last_run_at")?,
            last_duration_ms: int("last_duration_ms").ok_or("last_duration_ms")?,
            last_pass_at: dt("last_pass_at")?,
            last_failure_at: dt("last_failure_at")?,
            consecutive_failures: if obj.contains_key("consecutive_failures") {
                int("consecutive_failures").ok_or("consecutive_failures")?
            } else {
                0
            },
            message: match obj.get("message") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return Err("message".to_owned()),
            },
        })
    }
}

/// The next state after `outcome`, given the stored one.
pub fn next_state(previous: Option<&CanaryState>, outcome: &CanaryOutcome) -> CanaryState {
    let message = outcome
        .message
        .as_deref()
        .filter(|m| !m.is_empty())
        .map(|m| m.chars().take(MESSAGE_MAX).collect::<String>());
    let mut state = CanaryState {
        last_status: outcome.status.clone(),
        last_run_at: outcome.ran_at,
        last_duration_ms: outcome.duration_ms,
        last_pass_at: previous.and_then(|p| p.last_pass_at),
        last_failure_at: previous.and_then(|p| p.last_failure_at),
        consecutive_failures: previous.map_or(0, |p| p.consecutive_failures),
        message,
    };
    match outcome.status.as_str() {
        "passed" => {
            state.last_pass_at = Some(outcome.ran_at);
            state.consecutive_failures = 0;
        }
        "failed" => {
            state.last_failure_at = Some(outcome.ran_at);
            state.consecutive_failures += 1;
        }
        _ => {}
    }
    state
}

/// The stored state, or None before the first run. A stored value that doesn't read is an error.
pub async fn canary_state(conn: &mut PgConnection, name: &str) -> Result<Option<CanaryState>, CanaryError> {
    let row = sqlx::query_scalar!("SELECT value FROM core.setting WHERE key = $1", canary_key(name))
        .fetch_optional(conn)
        .await?;
    row.map(|v| CanaryState::from_value(&v).map_err(CanaryError::Invalid)).transpose()
}

pub async fn record_canary(
    conn: &mut PgConnection,
    outcome: &CanaryOutcome,
) -> Result<CanaryState, CanaryError> {
    let previous = canary_state(&mut *conn, &outcome.adapter).await?;
    let state = next_state(previous.as_ref(), outcome);
    sqlx::query!(
        "INSERT INTO core.setting (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        canary_key(&outcome.adapter),
        state.to_value(),
    )
    .execute(conn)
    .await?;
    Ok(state)
}

#[derive(Debug, thiserror::Error)]
pub enum CanaryError {
    #[error("stored canary state does not validate: {0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}
