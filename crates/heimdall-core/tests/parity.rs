//! Parity with the Python reference (ADR-0043): the fixtures in `tests/fixtures/` were written by
//! `scripts/rust_parity/core_fixtures.py` from the Python backend's own code, and this crate must
//! agree with them.

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use base64::Engine;
use heimdall_core::canonical::{canonical_json, sha256_hex};
use heimdall_core::logging::{is_secret_key, redact};
use heimdall_core::timeutil::{parse_py_isoformat, py_isoformat};
use heimdall_core::vault::{self, Vault};
use heimdall_core::{Secret, Settings};
use pretty_assertions::assert_eq;
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, UtcOffset};

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

/// Tools in `geoint.auto_tools` that Python never had.
const TOOLS_WITHOUT_REFERENCE: [&str; 3] = ["geo_overture", "geo_weather", "media_watch"];

/// The settings as the Python side dumps them, and their secrets as the Python side read them.
/// A database URL is compared as the driver takes it: the Python default names its driver.
fn dumped(settings: &Settings) -> (Value, Value, String) {
    let driver = |url: &str| url.replacen("postgresql+asyncpg://", "postgresql://", 1);
    let secret = |secret: Option<&Secret>| match secret {
        Some(secret) => Value::String(driver(secret.expose())),
        None => Value::Null,
    };
    let secrets = serde_json::json!({
        "db.url": secret(Some(&settings.db.url)),
        "db.migration_url": secret(settings.db.migration_url.as_ref()),
        "redis_url": secret(Some(&settings.redis_url)),
        "secrets_key": secret(settings.secrets_key.as_ref()),
        "ai.anthropic_api_key": secret(settings.ai.anthropic_api_key.as_ref()),
    });
    let map_dir = settings.map_dir().to_string_lossy().into_owned();
    let mut values = serde_json::to_value(settings).unwrap();
    // Newer than the reference (EVD-006, CORE-009, GEO-001, INV-006, INV-011), so Python's dump has no such sections.
    for name in ["timestamp", "alerts", "collector", "sanctions", "reference"] {
        values.as_object_mut().unwrap().remove(name);
    }
    // So are a session's budget (AI-012) and the agent of case investigations (AI-009).
    for name in ["session_max_usd", "session_max_minutes", "case_agent_adapter"] {
        values["geoint"].as_object_mut().unwrap().remove(name);
    }
    // And the streamed map (GEO-003).
    let map = values["map"].as_object_mut().unwrap();
    for name in ["stream", "stream_url", "satellite_url", "street_cache_gb", "street_refresh_days"] {
        map.remove(name);
    }
    for source in map["imagery"].as_object_mut().unwrap().values_mut() {
        source.as_object_mut().unwrap().remove("cover");
    }
    let auto_tools = values["geoint"]["auto_tools"].as_array_mut().unwrap();
    auto_tools.retain(|tool| !TOOLS_WITHOUT_REFERENCE.contains(&text(tool)));
    // The default model has moved on since the reference was frozen.
    if values["ai"]["model"] == "claude-opus-5-6" {
        values["ai"]["model"] = "claude-opus-5-5".into();
    }
    (values, secrets, map_dir)
}

fn expected(case: &Value) -> (Value, Value, String) {
    let mut secrets = case["secrets"].clone();
    for (_, value) in secrets.as_object_mut().unwrap() {
        if let Value::String(url) = value {
            *url = url.replacen("postgresql+asyncpg://", "postgresql://", 1);
        }
    }
    (case["settings"].clone(), secrets, text(&case["map_dir"]).to_owned())
}

#[test]
fn settings_defaults_match_python() {
    let fixture = fixture(include_str!("fixtures/settings.json"));
    assert_eq!(dumped(&Settings::default()), expected(&fixture["defaults"]));
    let no_vars: [(&str, &str); 0] = [];
    assert_eq!(dumped(&Settings::from_vars(no_vars).unwrap()), expected(&fixture["defaults"]));
}

#[test]
fn settings_read_the_environment_as_python_does() {
    let fixture = fixture(include_str!("fixtures/settings.json"));
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 25);
    for case in cases {
        let name = text(&case["name"]);
        let vars: Vec<(&str, &str)> =
            case["env"].as_object().unwrap().iter().map(|(key, value)| (key.as_str(), text(value))).collect();
        let loaded = Settings::from_vars(vars);
        if case.get("error").is_some() {
            assert!(loaded.is_err(), "{name}: Python refuses these variables");
        } else {
            let settings = loaded.unwrap_or_else(|err| panic!("{name}: {err}"));
            assert_eq!(dumped(&settings), expected(case), "{name}");
        }
    }
}

#[test]
fn canonical_json_matches_python() {
    let fixture = fixture(include_str!("fixtures/canonical.json"));
    let cases = fixture["values"].as_array().unwrap();
    assert!(cases.len() >= 20);
    for case in cases {
        let canonical = canonical_json(&case["value"]);
        assert_eq!(canonical, text(&case["canonical"]));
        assert_eq!(sha256_hex(&canonical), text(&case["sha256"]));
    }
}

#[test]
fn timestamps_match_python_isoformat() {
    let fixture = fixture(include_str!("fixtures/canonical.json"));
    for case in fixture["isoformat"].as_array().unwrap() {
        let micros = i128::from(case["unix_micros"].as_i64().unwrap());
        let offset =
            UtcOffset::from_whole_seconds(case["offset_s"].as_i64().unwrap().try_into().unwrap()).unwrap();
        let at = OffsetDateTime::from_unix_timestamp_nanos(micros * 1000).unwrap().to_offset(offset);
        assert_eq!(py_isoformat(at), text(&case["text"]));
        assert_eq!(parse_py_isoformat(text(&case["text"])), Some(at));
    }
}

#[test]
fn redaction_matches_python() {
    let fixture = fixture(include_str!("fixtures/redact.json"));
    for (key, redacted) in fixture["keys"].as_object().unwrap() {
        assert_eq!(is_secret_key(key), redacted.as_bool().unwrap(), "{key}");
    }
    for case in fixture["values"].as_array().unwrap() {
        assert_eq!(redact(&case["value"], None), case["redacted"]);
    }
}

fn key_from_phrase(phrase: &str) -> Secret {
    Secret::new(base64::engine::general_purpose::URL_SAFE.encode(Sha256::digest(phrase.as_bytes())))
}

#[test]
fn the_vault_opens_what_python_sealed() {
    let fixture = fixture(include_str!("fixtures/vault.json"));
    let master = key_from_phrase(text(&fixture["phrase"]));
    let vault = Vault::new(Some(&master)).unwrap();
    assert_eq!(vault.key_id, text(&fixture["id"]));

    let other = Vault::new(Some(&key_from_phrase(text(&fixture["other_phrase"])))).unwrap();
    assert_eq!(other.key_id, text(&fixture["other_id"]));

    let sealed = fixture["sealed"].as_array().unwrap();
    assert!(sealed.len() >= 10);
    for case in sealed {
        let (name, value, sealed) = (text(&case["name"]), text(&case["value"]), text(&case["sealed"]));
        assert_eq!(vault.open(name, sealed).unwrap().expose(), value);
        assert_eq!(vault::hint(value), text(&case["hint"]));
        assert!(other.open(name, sealed).is_err());
        assert!(vault.open("another_name", sealed).is_err());
    }
    for (value, hint) in fixture["hints"].as_object().unwrap() {
        assert_eq!(vault::hint(value), text(hint));
    }
    for (name, key) in fixture["setting_names"].as_object().unwrap() {
        assert_eq!(vault::setting_key(name), text(key));
    }
}
