//! Parity with the Python reference (docs/08 §8): `scripts/rust_parity/egress_fixtures.py` ran
//! `core/egress.py` and `core/ratelimit.py` and wrote `fixtures/egress.json`; this crate must
//! agree with every case in it.
//!
//! Where Python lets a `ValueError` out of `urlsplit` (the fixture's `value_error`), this crate
//! returns the typed error of the neighbouring check instead; the expected class is named here.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use heimdall_core::config::BrowserSettings;
use heimdall_core::{AdapterError, ErrorClass, Settings};
use heimdall_egress::ratelimit::{LEASE_SCRIPT, TAKE_SCRIPT};
use heimdall_egress::{
    BROWSER_ARGS, DEFAULT_USER_AGENT, RateLimit, ResolvedRoute, browser_launch_options, check_public_url,
    route_for, tool_env_from,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/egress.json")).unwrap()
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn route(spec: &Value) -> ResolvedRoute {
    ResolvedRoute {
        label: text(&spec["label"]).unwrap(),
        proxy: text(&spec["proxy"]),
        locale: text(&spec["locale"]),
        timezone: text(&spec["timezone"]),
    }
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    match value {
        Value::Null => BTreeMap::new(),
        other => serde_json::from_value(other.clone()).unwrap(),
    }
}

/// The fixture's shape for what a call did. A Python `ValueError` becomes `fallback`.
fn outcome(result: Result<Value, AdapterError>) -> Value {
    match result {
        Ok(value) => json!({ "ok": value }),
        Err(err) => json!({ "error": { "class": err.class.as_str(), "message": err.message } }),
    }
}

fn expected(case: &Value, fallback: (ErrorClass, &str)) -> Value {
    if case["value_error"] == json!(true) {
        json!({ "error": { "class": fallback.0.as_str(), "message": fallback.1 } })
    } else {
        case.clone()
    }
}

#[test]
fn constants_equal_the_reference() {
    let fixture = fixture();
    assert_eq!(json!(DEFAULT_USER_AGENT), fixture["default_user_agent"]);
    assert_eq!(json!(BROWSER_ARGS), fixture["browser_args"]);
    assert_eq!(json!(TAKE_SCRIPT), fixture["ratelimit"]["take_script"]);
    assert_eq!(json!(LEASE_SCRIPT), fixture["ratelimit"]["lease_script"]);
}

#[test]
fn nfr009_route_for_reads_routes_as_python_does() {
    for case in fixture()["route_for"].as_array().unwrap() {
        let settings = Settings::from_vars(string_map(&case["env"])).unwrap();
        for (name, want) in case["results"].as_object().unwrap() {
            let got = outcome(route_for(&settings, name).map(|route| {
                json!({ "label": route.label, "proxy": route.proxy, "locale": route.locale, "timezone": route.timezone })
            }));
            assert_eq!(&got, want, "route {name:?}");
        }
    }
}

#[test]
fn nfr009_route_check_connects_where_python_connects() {
    let cases = fixture();
    let cases = cases["route_up"].as_array().unwrap();
    assert!(cases.len() >= 45);
    for case in cases {
        let route = ResolvedRoute::new("vpn", case["proxy"].as_str());
        let got = outcome(route.proxy_endpoint().map(|endpoint| {
            endpoint.map_or(Value::Null, |(host, port)| json!({ "host": host, "port": port }))
        }));
        let want = expected(
            &case["connects_to"],
            (ErrorClass::NotConfigured, "egress route vpn: proxy URL needs host and port"),
        );
        assert_eq!(got, want, "proxy {:?}", case["proxy"]);
    }
}

#[test]
fn check_public_url_refuses_what_python_refuses() {
    let cases = fixture();
    let cases = cases["public_url"].as_array().unwrap();
    assert!(cases.len() >= 130);
    for case in cases {
        let url = case["url"].as_str().unwrap();
        let got = outcome(check_public_url(url).map(|()| Value::Null));
        let want = expected(&case["result"], (ErrorClass::InvalidInput, "URL has no host"));
        assert_eq!(got, want, "url {url:?}");
    }
}

#[test]
fn tool_env_equals_the_reference() {
    for case in fixture()["tool_env"].as_array().unwrap() {
        let process_env = string_map(&case["process_env"]);
        let got = tool_env_from(
            |name| process_env.get(name).cloned(),
            &route(&case["route"]),
            case["home"].as_str().unwrap(),
            &string_map(&case["extra"]),
        );
        assert_eq!(got, string_map(&case["env"]), "case {}", case["home"]);
    }
}

#[test]
fn nfr009_browser_launch_options_equal_the_reference() {
    let cases = fixture();
    let cases = cases["browser"].as_array().unwrap();
    assert!(cases.len() >= 25);
    for case in cases {
        let browser: BrowserSettings = serde_json::from_value(case["browser"].clone()).unwrap();
        let route = route(&case["route"]);
        let got = outcome(
            browser_launch_options(&route, &browser).map(|options| serde_json::to_value(options).unwrap()),
        );
        let unsupported = format!("egress route {}: unsupported proxy for browsers", route.label);
        let mut want = expected(&case["options"], (ErrorClass::NotConfigured, &unsupported));
        // Since W2.16 the Tor route has one flag the reference never set.
        if route.is_tor()
            && let Some(args) = want.pointer_mut("/ok/args").and_then(Value::as_array_mut)
        {
            args.push(json!("--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE tor"));
        }
        assert_eq!(got, want, "route {:?}", case["route"]);
    }
}

#[test]
fn nfr005_rate_limits_send_redis_what_python_sends() {
    for case in fixture()["ratelimit"]["limits"].as_array().unwrap() {
        let limit = RateLimit {
            rate: case["rate"].as_f64().unwrap(),
            per_seconds: case["per_seconds"].as_f64().unwrap(),
            burst: u32::try_from(case["burst"].as_u64().unwrap()).unwrap(),
        };
        assert_eq!(
            limit.tokens_per_second().to_bits(),
            case["tokens_per_second"].as_f64().unwrap().to_bits()
        );
        assert_eq!(json!(limit.burst), case["capacity"]);
        assert_eq!(json!(limit.ttl_s()), case["ttl"], "ttl of {case}");
        assert_eq!(json!(limit.bucket_key("src.example")), case["key"]);
    }
}
