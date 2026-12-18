//! The crate against what the Python reference wrote (docs/08 §8 rule 2): fixtures from
//! `scripts/rust_parity/auth_fixtures.py`, or from the directory `AUTH_PARITY_DIR` names (the
//! generator's `--seed S --out DIR`).
#![allow(clippy::unwrap_used)]

use heimdall_auth::password::{self, HashError};
use heimdall_auth::pystr::py_lower;
use heimdall_auth::routes::{delete_cookie, login_body, set_cookie};
use heimdall_auth::service::failure_key;
use heimdall_auth::totp::{self, TotpError};
use heimdall_http::RawBody;
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let dir = std::env::var("AUTH_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    let path = format!("{dir}/{name}");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn nfr002_argon2_hashes_verify_as_argon2_cffi_verifies_them() {
    let cases = fixture("argon2.json");
    let mut failures = Vec::new();
    for case in cases.as_array().unwrap() {
        let (label, hash, pw) = (
            case["label"].as_str().unwrap(),
            case["hash"].as_str().unwrap(),
            case["password"].as_str().unwrap(),
        );
        let expected = case["verify"].as_str().unwrap();
        let got = match password::verify(hash, pw) {
            Ok(true) => "ok",
            Ok(false) => "mismatch",
            Err(HashError::Invalid | HashError::NotAscii) => "invalid",
        };
        // libargon2 computes a hash of any version number; RustCrypto only 0x10 and 0x13, so
        // such a hash is invalid here where Python found it a mismatch. Both refuse the password.
        let other_version =
            hash.split('$').nth(2).is_some_and(|v| v.starts_with("v=") && v != "v=16" && v != "v=19");
        if got != expected && !(other_version && expected == "mismatch" && got == "invalid") {
            failures.push(format!("{label}: {hash:?} verify {got}, Python {expected}"));
        }
        if expected == "ok" {
            let rehash = password::needs_rehash(hash).unwrap();
            if Value::Bool(rehash) != case["needs_rehash"] {
                failures.push(format!("{label}: needs_rehash {rehash}"));
            }
        }
    }
    assert!(cases.as_array().unwrap().len() > 400);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nfr002_totp_codes_are_pyotps() {
    let data = fixture("totp.json");
    let mut failures = Vec::new();
    for case in data["codes"].as_array().unwrap() {
        let secret = case["secret"].as_str().unwrap();
        let counter = case["counter"].as_u64().unwrap();
        let got = totp::code_at(secret, counter);
        let ok = match (&got, &case["code"]) {
            (Ok(code), Value::String(expected)) => code == expected,
            (Err(TotpError::BadSecret), Value::Object(e)) => {
                matches!(e["error"].as_str(), Some("Error" | "ValueError"))
            }
            (Err(TotpError::OutOfRange), Value::Object(e)) => e["error"] == "ValueError",
            _ => false,
        };
        if !ok {
            failures.push(format!("{secret:?} at {counter}: {got:?}, Python {}", case["code"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nfr002_matching_step_is_the_references() {
    let data = fixture("totp.json");
    let mut failures = Vec::new();
    for case in data["counters"].as_array().unwrap() {
        let (secret, code) = (case["secret"].as_str().unwrap(), case["code"].as_str().unwrap());
        let now = case["now"].as_f64().unwrap();
        let last = case["last_counter"].as_i64().unwrap();
        let got = totp::matching_counter(secret, code, now, last);
        let ok = match (&got, &case["counter"]) {
            (Ok(None), Value::Null) => true,
            (Ok(Some(c)), Value::Number(n)) => n.as_i64() == Some(*c),
            (Err(TotpError::BadSecret), Value::Object(e)) => {
                matches!(e["error"].as_str(), Some("Error" | "ValueError"))
            }
            // Python's 500 for a code in other scripts' digits is a plain refusal here, on purpose:
            // such a code is refused before anything is computed, so a bad stored secret doesn't
            // fail it either.
            (Ok(None), Value::Object(_)) => !(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())),
            _ => false,
        };
        if !ok {
            failures.push(format!(
                "{secret:?} {code:?} now {now} last {last}: {got:?}, Python {}",
                case["counter"]
            ));
        }
    }
    assert!(data["counters"].as_array().unwrap().len() > 2000);
    assert!(failures.is_empty(), "{} differ:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn provisioning_uris_are_pyotps() {
    for case in fixture("totp.json")["uris"].as_array().unwrap() {
        let uri = totp::provisioning_uri(case["secret"].as_str().unwrap(), case["name"].as_str().unwrap());
        assert_eq!(uri, case["uri"].as_str().unwrap());
    }
}

#[test]
fn str_lower_is_pythons_for_every_code_point() {
    let data = fixture("totp.json");
    let lower = data["lower"].as_object().unwrap();
    let mut failures = Vec::new();
    for cp in 0..0x11_0000u32 {
        let Some(c) = char::from_u32(cp) else { continue };
        let expected =
            lower.get(&cp.to_string()).and_then(Value::as_str).map_or_else(|| c.to_string(), str::to_owned);
        let got = py_lower(&c.to_string());
        if got != expected {
            failures.push(format!("U+{cp:04X}: {got:?}, Python {expected:?}"));
        }
    }
    assert!(failures.is_empty(), "{} differ:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn failure_keys_are_the_references() {
    let mut failures = Vec::new();
    for case in fixture("totp.json")["failure_keys"].as_array().unwrap() {
        let (username, client) = (case["username"].as_str().unwrap(), case["client"].as_str().unwrap());
        let key = failure_key(username, client);
        if key != case["key"].as_str().unwrap() {
            failures.push(format!("{username:?}: {key}, Python {}", case["key"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nfr002_cookies_are_starlettes() {
    let now = time::macros::datetime!(2026-12-18 18:00:00 UTC);
    for case in fixture("http.json")["cookies"].as_array().unwrap() {
        let expected: Vec<&str> =
            case["headers"].as_array().unwrap().iter().map(|h| h.as_str().unwrap()).collect();
        let secure = case["secure"].as_bool().unwrap();
        let got = if case["kind"] == "login" {
            vec![
                set_cookie("heimdall_session", "tok-EN_123", true, secure, 43200),
                set_cookie("heimdall_csrf", "csrf-_x", false, secure, 3600),
            ]
        } else {
            vec![delete_cookie("heimdall_session", now), delete_cookie("heimdall_csrf", now)]
                .into_iter()
                .map(|c| c.replace("Fri, 18 Dec 2026 18:00:00 GMT", "{http-date}"))
                .collect()
        };
        assert_eq!(got, expected);
    }
}

#[test]
fn login_bodies_get_fastapis_errors() {
    let cases = fixture("http.json");
    for case in cases["login_bodies"].as_array().unwrap() {
        let raw = RawBody::Json(case["body"].clone());
        match (login_body(&raw), &case["errors"]) {
            (Ok(_), Value::Null) => {}
            (Err(problem), Value::Array(_)) => {
                let body: Value = serde_json::from_str(&problem.body()).unwrap();
                assert_eq!(problem.status, 422);
                assert_eq!(body["errors"], case["errors"], "{}", case["body"]);
            }
            (got, expected) => panic!("{}: {got:?}, Python {expected}", case["body"]),
        }
    }
    assert!(cases["login_bodies"].as_array().unwrap().len() > 300);
}

#[test]
fn the_openapi_part_is_the_frozen_documents() {
    let frozen: Value = serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let ours = heimdall_auth::openapi();
    let paths = ours["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 3);
    for (path, item) in paths {
        assert_eq!(item, &frozen["paths"][path], "{path}");
    }
    for (name, schema) in ours["components"]["schemas"].as_object().unwrap() {
        assert_eq!(schema, &frozen["components"]["schemas"][name], "{name}");
    }
}
