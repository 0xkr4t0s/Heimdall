//! `secrets-key`, `openapi`, `adapters`, `canaries record` and `selectors-lock`.

use std::collections::BTreeSet;
use std::path::Path;

use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_geoint_types::lax;
use heimdall_jobs::canaries::{CanaryOutcome, STATUSES, record_canary};
use heimdall_maps::pyjson::PyJson;
use serde_json::Value;

use super::{runtime_db, settings};
use crate::pyout::{dumps_indented_sorted, ljust};
use crate::{CliError, Console};

/// `heimdall secrets-key`: 32 random bytes, URL-safe base64.
pub fn secrets_key(console: &mut Console<'_>) -> Result<u8, CliError> {
    console.echo(heimdall_core::vault::new_master_key().expose())?;
    Ok(0)
}

/// `heimdall openapi`: the API's document as `json.dumps(spec, indent=2, sort_keys=True)` wrote
/// it, which is how `frontend/src/api/openapi.json` is made. Until gate G3 the routes no crate on
/// `main` serves yet are missing from it (`heimdall-api`'s `NOT_MOUNTED`).
pub fn openapi(console: &mut Console<'_>) -> Result<u8, CliError> {
    let document = heimdall_api::openapi::DOCUMENT.as_ref().map_err(CliError::failed)?;
    console.echo(&dumps_indented_sorted(document))?;
    Ok(0)
}

/// `heimdall adapters`: one line per compiled-in adapter.
pub fn adapters(console: &mut Console<'_>, environ: &[(String, String)]) -> Result<u8, CliError> {
    let registry = heimdall_adapters::registry(environ).map_err(CliError::failed)?;
    for reg in registry.iter() {
        let meta = reg.adapter.meta();
        let state = if reg.missing_requirements.is_empty() {
            "ok".to_owned()
        } else {
            format!("missing {}", reg.missing_requirements.join(", "))
        };
        console.echo(&format!(
            "{} {} {} {} {state}",
            ljust(&meta.name, 28),
            ljust(&meta.version, 8),
            ljust(meta.kind.as_str(), 8),
            ljust(meta.queue_name(), 8)
        ))?;
    }
    Ok(0)
}

/// `TypeAdapter(list[CanaryOutcome]).validate_json(text)`: pydantic's lax JSON mode for these
/// fields. A refusal names the item and field; Python raised `ValidationError` (exit 1).
pub fn parse_outcomes(text: &str) -> Result<Vec<CanaryOutcome>, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let Value::Array(items) = value else {
        return Err("input should be a valid list".to_owned());
    };
    let mut errors = Vec::new();
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        match outcome(item) {
            Ok(o) => out.push(o),
            Err(problems) => errors.extend(problems.into_iter().map(|p| format!("{i}.{p}"))),
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(errors.join("; ")) }
}

fn outcome(item: &Value) -> Result<CanaryOutcome, Vec<String>> {
    let Value::Object(obj) = item else {
        return Err(vec!["input should be an object".to_owned()]);
    };
    let mut problems = Vec::new();
    let mut field = |name: &str| -> Option<&Value> {
        let v = obj.get(name);
        if v.is_none() {
            problems.push(format!("{name}: field required"));
        }
        v
    };
    let adapter = field("adapter").cloned();
    let status = field("status").cloned();
    let ran_at = field("ran_at").cloned();
    let duration = field("duration_ms").cloned();
    let adapter = adapter.and_then(|v| match v {
        Value::String(s) if adapter_name_ok(&s) => Some(s),
        Value::String(_) => {
            problems.push("adapter: string should match pattern '^[a-z0-9_]{1,80}$'".to_owned());
            None
        }
        _ => {
            problems.push("adapter: input should be a valid string".to_owned());
            None
        }
    });
    let status = status.and_then(|v| match v {
        Value::String(s) if STATUSES.contains(&s.as_str()) => Some(s),
        _ => {
            problems.push("status: input should be 'passed', 'failed' or 'skipped'".to_owned());
            None
        }
    });
    let ran_at = ran_at.and_then(|v| match PyDateTime::from_value(&v) {
        Ok(at) => Some(at),
        Err(e) => {
            problems.push(format!("ran_at: {e}"));
            None
        }
    });
    let duration_ms = duration.and_then(|v| match lax::int(&v) {
        Ok(n) if n >= 0 => Some(n),
        Ok(_) => {
            problems.push("duration_ms: input should be greater than or equal to 0".to_owned());
            None
        }
        Err(e) => {
            problems.push(format!("duration_ms: {e}"));
            None
        }
    });
    let message = match obj.get("message") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            problems.push("message: input should be a valid string".to_owned());
            None
        }
    };
    match (adapter, status, ran_at, duration_ms) {
        (Some(adapter), Some(status), Some(ran_at), Some(duration_ms)) if problems.is_empty() => {
            Ok(CanaryOutcome { adapter, status, ran_at, duration_ms, message })
        }
        _ => Err(problems),
    }
}

/// `^[a-z0-9_]{1,80}$` (pydantic's pattern runs on Rust's regex, so `$` is the end of the text).
fn adapter_name_ok(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `heimdall canaries record` (stdin: a JSON list of outcomes). Each adapter must be compiled in.
pub async fn canaries_record(
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    let mut text = String::new();
    console.input.read_to_string(&mut text)?;
    let outcomes = parse_outcomes(&text)
        .map_err(|e| CliError::failed(format!("canary outcomes do not validate: {e}")))?;
    let registry = heimdall_adapters::registry(environ).map_err(CliError::failed)?;
    let known: BTreeSet<&str> = registry.iter().map(|r| r.name()).collect();
    let unknown: BTreeSet<&str> =
        outcomes.iter().map(|o| o.adapter.as_str()).filter(|a| !known.contains(a)).collect();
    if !unknown.is_empty() {
        return Err(CliError::usage(format!(
            "unknown adapters: {}",
            unknown.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    let settings = settings(environ)?;
    let db = runtime_db(&settings)?;
    let recorded = async {
        let mut tx = db.begin().await.map_err(CliError::failed)?;
        for o in &outcomes {
            let state = record_canary(&mut tx, o).await.map_err(CliError::failed)?;
            let line = PyJson::object([
                ("adapter", PyJson::str(&o.adapter)),
                ("status", PyJson::str(&state.last_status)),
                ("consecutive_failures", PyJson::int(state.consecutive_failures)),
                ("alert", PyJson::Bool(state.alert())),
            ]);
            console.echo(&line.dumps(None))?;
        }
        tx.commit().await.map_err(CliError::failed)?;
        Ok::<_, CliError>(())
    }
    .await;
    db.close().await;
    recorded?;
    Ok(0)
}

/// `heimdall selectors-lock ADAPTER`: the adapter's crate is
/// `<adapters_dir>/heimdall-adapter-<name with - for _>` (docs/02 §5.1), where Python looked in
/// `heimdall/adapters/<name>`.
pub fn selectors_lock(adapter: &str, adapters_dir: &Path, console: &mut Console<'_>) -> Result<u8, CliError> {
    let directory = adapters_dir.join(format!("heimdall-adapter-{}", adapter.replace('_', "-")));
    let lock =
        heimdall_adapter_sdk::browser_kit::write_lock(&directory).map_err(|e| CliError::usage(e.message))?;
    let version = heimdall_ai::pystr::py_str_json(lock.get("version").unwrap_or(&Value::Null));
    console.echo(&format!("{adapter}: selectors version {version} locked"))?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_read_as_pydantic_reads_them() {
        let ok = parse_outcomes(
            r#"[{"adapter":"ti_dns","status":"passed","ran_at":"2026-01-02T03:04:05Z","duration_ms":"12","extra":1}]"#,
        )
        .unwrap();
        assert_eq!(ok[0].duration_ms, 12);
        assert_eq!(ok[0].message, None);
        assert!(parse_outcomes("{}").is_err());
        assert!(
            parse_outcomes(
                r#"[{"adapter":"Bad","status":"passed","ran_at":"2026-01-02T03:04:05Z","duration_ms":1}]"#
            )
            .is_err()
        );
        assert!(
            parse_outcomes(
                r#"[{"adapter":"a","status":"maybe","ran_at":"2026-01-02T03:04:05Z","duration_ms":1}]"#
            )
            .is_err()
        );
        assert!(
            parse_outcomes(
                r#"[{"adapter":"a","status":"passed","ran_at":"2026-01-02T03:04:05Z","duration_ms":-1}]"#
            )
            .is_err()
        );
        assert!(parse_outcomes(r#"[{"adapter":"a","status":"passed","duration_ms":1}]"#).is_err());
        assert!(parse_outcomes(r#"[{"adapter":"a","status":"passed","ran_at":"2026-01-02T03:04:05Z","duration_ms":1,"message":3}]"#).is_err());
    }
}
