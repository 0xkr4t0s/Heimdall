//! CORE-009 on a real database: the routes, alerts that are raised again, the integrity check's
//! alerts and the webhook. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Env, env, hours};
use heimdall_core::config::{AlertSeverity, EgressRoute, Settings};
use heimdall_evidence::service::{BLOB_MISSING, HASH_MISMATCH, VerifyOutcome};
use heimdall_jobs::models::now;
use heimdall_monitors::alerts::{AlertKind, NewAlert, raise};
use heimdall_monitors::integrity::{raise_for_blobs, raise_for_chain};
use heimdall_monitors::push::push_alerts;
use heimdall_store::audit::ChainReport;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use wiremock::matchers::{body_json, body_string, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn alert(env: &Env, severity: AlertSeverity, title: &str, dedupe_key: Option<&str>) -> String {
    let new = NewAlert {
        kind: AlertKind::Changes,
        severity,
        title: title.to_owned(),
        payload: json!({}),
        monitor_id: None,
        case_id: Some("CASE"),
        dedupe_key,
    };
    raise(&mut env.db.acquire().await.unwrap(), new).await.unwrap()
}

fn titles(alerts: &[Value]) -> Vec<&str> {
    alerts.iter().map(|a| a["title"].as_str().unwrap()).collect()
}

/// Checks an answer against the crate's OpenAPI part: every required key, and none it doesn't name.
fn documented(schema: &str, value: &Value) {
    let document = heimdall_monitors::routes::openapi();
    let schema = &document["components"]["schemas"][schema];
    let properties = schema["properties"].as_object().unwrap();
    let value = value.as_object().unwrap();
    for name in schema["required"].as_array().unwrap() {
        assert!(value.contains_key(name.as_str().unwrap()), "no {name}");
    }
    for name in value.keys() {
        assert!(properties.contains_key(name), "{name} is not documented");
    }
    for (name, property) in properties {
        if let (Some(reference), Some(items)) = (property["items"]["$ref"].as_str(), value.get(name)) {
            for item in items.as_array().unwrap() {
                documented(reference.rsplit('/').next().unwrap(), item);
            }
        }
    }
}

// ---------- routes ----------

#[tokio::test]
async fn core008_the_routes_answer_as_documented() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    let uri = format!("/api/monitors/{id}");
    documented("MonitorOut", &env.monitor(&id).await);
    documented("MonitorsOut", &env.call("GET", "/api/monitors?case_id=CASE", None).await.1);
    assert_eq!(env.call("GET", "/api/monitors?case_id=OTHER", None).await.1, json!({"items": []}));
    let (_, kinds) = env.call("GET", "/api/monitor-kinds", None).await;
    documented("MonitorKindsOut", &kinds);
    let adapters: Vec<&str> =
        kinds["items"].as_array().unwrap().iter().map(|k| k["adapter"].as_str().unwrap()).collect();
    assert_eq!(adapters, ["capture_channel", "fact_google", "inv_username", "ti_rdap", "web_search"]);

    // A check asked for by hand waits for the one that runs.
    assert_eq!(env.call("POST", &format!("{uri}/check"), None).await.0, 409);
    env.found(&id, &[]).await;
    env.tick(now()).await;
    let (status, m) = env.call("POST", &format!("{uri}/check"), None).await;
    assert_eq!(status, 202, "{m}");
    assert_eq!(env.tick(now()).await.started, 1);

    let change = json!({"name": " North quay ", "every_s": 900, "severity": "critical"});
    let (status, m) = env.call("PATCH", &uri, Some(change)).await;
    assert_eq!((status, &m["name"], &m["every_s"]), (200, &json!("North quay"), &json!(900)));
    assert_eq!(m["severity"], "critical");
    assert_eq!(env.call("PATCH", "/api/monitors/NONE", Some(json!({}))).await.0, 404);
    assert_eq!(env.call("POST", "/api/monitors/NONE/check", None).await.0, 404);
    let actions = env
        .text("SELECT string_agg(action, ' ' ORDER BY id) FROM core.audit_log WHERE action LIKE 'monitor.%'")
        .await;
    assert_eq!(actions, "monitor.create monitor.update");
    env.test.drop().await;
}

#[tokio::test]
async fn core008_a_monitor_that_could_never_run_is_refused() {
    let Some(env) = env().await else { return };
    let base = json!({"case_id": "CASE", "name": "n", "adapter": "web_search", "input": {"query": "q"}, "every_s": 3600});
    for (field, value, want, says) in [
        ("name", json!("  "), 422, "at least 1 character"),
        ("every_s", json!(60), 422, "greater than or equal to 900"),
        ("every_s", json!(1e9), 422, "less than or equal to 7776000"),
        ("severity", json!("loud"), 422, "'info', 'warning' or 'critical'"),
        ("adapter", json!("demo_echo"), 422, "choose one of capture_channel"),
        ("input", json!({}), 422, "Field required"),
        ("input", json!({"query": "q", "loud": true}), 409, "noisy actions are off"),
        ("case_id", json!("NONE"), 404, "case not found"),
    ] {
        let mut body = base.clone();
        body[field] = value;
        let (status, answer) = env.call("POST", "/api/monitors", Some(body)).await;
        assert_eq!(status, want, "{field}: {answer}");
        assert!(answer.to_string().contains(says), "{says}: {answer}");
    }
    // Nothing is left behind.
    assert_eq!(env.text("SELECT count(*)::text FROM jobs.job").await, "0");
    assert_eq!(env.text("SELECT count(*)::text FROM monitors.monitor").await, "0");
    env.test.drop().await;
}

#[tokio::test]
async fn core009_alerts_are_paged_filtered_and_marked_seen() {
    let Some(env) = env().await else { return };
    let mut ids = Vec::new();
    for title in ["one", "two", "three"] {
        ids.push(alert(&env, AlertSeverity::Info, title, None).await);
    }
    let (_, page) = env.call("GET", "/api/alerts?limit=2", None).await;
    documented("AlertsOut", &page);
    assert_eq!(titles(page["items"].as_array().unwrap()), ["three", "two"]);
    assert_eq!(page["unseen_total"], 3);
    let cursor = page["next_cursor"].as_str().unwrap();
    let (_, rest) = env.call("GET", &format!("/api/alerts?limit=2&cursor={cursor}"), None).await;
    assert_eq!(titles(rest["items"].as_array().unwrap()), ["one"]);
    assert_eq!(rest["next_cursor"], Value::Null);
    assert_eq!(env.call("GET", "/api/alerts?cursor=nope", None).await.0, 400);

    let (status, done) =
        env.call("POST", "/api/alerts/seen", Some(json!({"ids": [ids[0], ids[1], "NONE"]}))).await;
    documented("AlertsSeenOut", &done);
    assert_eq!((status, done), (200, json!({"seen": 2, "unseen_total": 1})));
    let (_, unseen) = env.call("GET", "/api/alerts?seen=false&case_id=CASE", None).await;
    assert_eq!(titles(unseen["items"].as_array().unwrap()), ["three"]);
    let (_, seen) = env.call("GET", "/api/alerts?seen=true", None).await;
    assert_eq!(titles(seen["items"].as_array().unwrap()), ["two", "one"]);
    assert_eq!(env.call("GET", "/api/alerts?case_id=OTHER", None).await.1["items"], json!([]));
    env.test.drop().await;
}

#[tokio::test]
async fn core009_a_condition_that_lasts_has_one_alert_until_it_is_seen() {
    let Some(env) = env().await else { return };
    let first = alert(&env, AlertSeverity::Warning, "once", Some("k")).await;
    alert(&env, AlertSeverity::Critical, "twice", Some("k")).await;
    let alerts = env.alerts().await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(
        (&alerts[0]["title"], &alerts[0]["times"], &alerts[0]["severity"]),
        (&json!("twice"), &json!(2), &json!("critical"))
    );
    env.call("POST", "/api/alerts/seen", Some(json!({"ids": [first]}))).await;
    alert(&env, AlertSeverity::Warning, "again", Some("k")).await;
    assert_eq!(titles(&env.alerts().await), ["again", "twice"]);
    env.test.drop().await;
}

// ---------- integrity ----------

#[tokio::test]
async fn evd005_failed_files_and_a_broken_chain_raise_critical_alerts() {
    let Some(env) = env().await else { return };
    env.sql(
        "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin)
         VALUES (repeat('a', 64), 'CASE', 1, 'text/plain', now(), 'upload')",
    )
    .await;
    let outcome = |c: &str, detail: Option<&str>| VerifyOutcome {
        sha256: c.repeat(64),
        ok: detail.is_none(),
        observed_sha256: None,
        detail: detail.map(str::to_owned),
    };
    let chain = |ok| ChainReport { ok, checked: 4, broken_at_id: (!ok).then_some(5), reason: None };
    let mut conn = env.db.acquire().await.unwrap();
    // All well: nothing to say.
    raise_for_blobs(&mut conn, &[outcome("a", None), outcome("b", None)]).await.unwrap();
    raise_for_chain(&mut conn, &chain(true)).await.unwrap();
    assert_eq!(env.alerts().await.len(), 0);

    let checked = [outcome("a", Some(HASH_MISMATCH)), outcome("b", Some(BLOB_MISSING)), outcome("c", None)];
    raise_for_blobs(&mut conn, &checked).await.unwrap();
    raise_for_blobs(&mut conn, &checked).await.unwrap();
    raise_for_blobs(&mut conn, &checked[..1]).await.unwrap();
    raise_for_chain(&mut conn, &chain(false)).await.unwrap();
    drop(conn);
    let alerts = env.alerts().await;
    assert_eq!(
        titles(&alerts),
        [
            "The audit log's hash chain is broken",
            "Integrity check failed for 1 file: content hash does not match",
            "Integrity check failed for 2 files",
        ]
    );
    assert!(alerts.iter().all(|a| a["severity"] == "critical" && a["case_id"].is_null()));
    assert_eq!(alerts[0]["payload"], json!({"broken_at_id": 5, "reason": null, "checked": 4}));
    assert_eq!(alerts[2]["times"], 2);
    assert_eq!(
        alerts[2]["payload"],
        json!({"checked": 3, "failed": 2, "files": [
            {"sha256": "a".repeat(64), "detail": HASH_MISMATCH, "cases": [{"id": "CASE", "title": "The harbour"}]},
            {"sha256": "b".repeat(64), "detail": BLOB_MISSING, "cases": []},
        ]})
    );
    env.test.drop().await;
}

// ---------- webhook ----------

fn settings(url: &str, more: &[(&str, &str)]) -> Settings {
    let mut vars = vec![("HEIMDALL_ALERTS__WEBHOOK_URL", url), ("HEIMDALL_ALERTS__WEBHOOK_ROUTE", "direct")];
    vars.extend(more);
    Settings::from_vars(vars.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned()))).unwrap()
}

async fn accepts(mock: wiremock::MockBuilder) -> MockServer {
    let server = MockServer::start().await;
    mock.respond_with(ResponseTemplate::new(200)).expect(1).mount(&server).await;
    server
}

#[tokio::test]
async fn core009_ntfy_gets_a_count_and_no_details() {
    let Some(env) = env().await else { return };
    let mock = Mock::given(method("POST"))
        .and(path("/my-topic"))
        .and(header("Title", "Heimdall"))
        .and(header("Priority", "5"))
        .and(header("Authorization", "Bearer tk_1"))
        .and(body_string("2 new alerts, 1 critical"));
    let server = accepts(mock).await;
    let s = settings(&format!("{}/my-topic", server.uri()), &[("HEIMDALL_ALERTS__WEBHOOK_TOKEN", "tk_1")]);
    alert(&env, AlertSeverity::Info, "Case name: secret", None).await;
    alert(&env, AlertSeverity::Critical, "Worse", None).await;
    assert_eq!(push_alerts(&env.db, &s, now()).await.unwrap(), 2);
    // Once.
    assert_eq!(push_alerts(&env.db, &s, now() + hours(1)).await.unwrap(), 0);
    assert!(env.alerts().await.iter().all(|a| !a["pushed_at"].is_null()));
    env.test.drop().await;
}

#[tokio::test]
async fn core009_telegram_and_json_take_their_own_forms() {
    let Some(env) = env().await else { return };
    let telegram = accepts(
        Mock::given(method("POST"))
            .and(path("/bot1:abc/sendMessage"))
            .and(body_json(json!({"chat_id": "42", "text": "1 new alert\n[warning] Quay: 1 new page"}))),
    )
    .await;
    alert(&env, AlertSeverity::Warning, "Quay: 1 new page", None).await;
    let s = settings(
        &format!("{}/bot1:abc/sendMessage", telegram.uri()),
        &[
            ("HEIMDALL_ALERTS__WEBHOOK_FORMAT", "telegram"),
            ("HEIMDALL_ALERTS__TELEGRAM_CHAT_ID", "42"),
            ("HEIMDALL_ALERTS__WEBHOOK_DETAILS", "true"),
        ],
    );
    assert_eq!(push_alerts(&env.db, &s, now()).await.unwrap(), 1);

    let plain = json!({"text": "1 new alert", "severity": "info", "count": 1});
    let server = accepts(Mock::given(method("POST")).and(body_json(plain))).await;
    alert(&env, AlertSeverity::Info, "Other", None).await;
    let s = settings(&server.uri(), &[("HEIMDALL_ALERTS__WEBHOOK_FORMAT", "json")]);
    assert_eq!(push_alerts(&env.db, &s, now()).await.unwrap(), 1);
    env.test.drop().await;
}

#[tokio::test]
async fn core009_only_what_is_new_and_bad_enough_is_pushed() {
    let Some(env) = env().await else { return };
    let server = accepts(Mock::given(method("POST")).and(body_string("1 new alert"))).await;
    let old = alert(&env, AlertSeverity::Warning, "old", None).await;
    sqlx::query("UPDATE monitors.alert SET ts = now() - interval '25 hours' WHERE id = $1")
        .bind(old)
        .execute(env.db.pool())
        .await
        .unwrap();
    let seen = alert(&env, AlertSeverity::Warning, "seen", None).await;
    env.call("POST", "/api/alerts/seen", Some(json!({"ids": [seen]}))).await;
    alert(&env, AlertSeverity::Info, "minor", None).await;
    alert(&env, AlertSeverity::Warning, "this one", None).await;
    let s = settings(&server.uri(), &[("HEIMDALL_ALERTS__WEBHOOK_MIN_SEVERITY", "warning")]);
    assert_eq!(push_alerts(&env.db, &s, now()).await.unwrap(), 1);
    env.test.drop().await;
}

#[tokio::test]
async fn core009_a_failed_push_is_kept_and_tried_again_later() {
    let Some(env) = env().await else { return };
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    alert(&env, AlertSeverity::Info, "a", None).await;
    let s = settings(&format!("{}/secret-topic", server.uri()), &[]);
    let t = now();
    assert_eq!(push_alerts(&env.db, &s, t).await.unwrap(), 0);
    let a = &env.alerts().await[0];
    assert_eq!(
        (&a["push_error"], &a["pushed_at"]),
        (&json!("the webhook answered 403 Forbidden"), &Value::Null)
    );
    assert_eq!(push_alerts(&env.db, &s, t + time::Duration::minutes(1)).await.unwrap(), 0);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(push_alerts(&env.db, &s, t + time::Duration::minutes(2)).await.unwrap(), 1);
    assert_eq!(env.alerts().await[0]["push_error"], Value::Null);

    // A server that isn't there: the reason doesn't give the address away.
    alert(&env, AlertSeverity::Info, "b", None).await;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let s = settings(&format!("http://127.0.0.1:{port}/secret-topic"), &[]);
    assert_eq!(push_alerts(&env.db, &s, now()).await.unwrap(), 0);
    let error = env.alerts().await[0]["push_error"].as_str().unwrap().to_owned();
    assert!(error.starts_with("webhook: ") && !error.contains("secret-topic"), "{error}");
    env.test.drop().await;
}

#[tokio::test]
async fn nfr009_nothing_is_pushed_when_the_route_is_down_or_the_webhook_is_off() {
    let Some(env) = env().await else { return };
    alert(&env, AlertSeverity::Info, "a", None).await;
    assert_eq!(push_alerts(&env.db, &settings("", &[]), now()).await.unwrap(), 0);
    assert_eq!(env.alerts().await[0]["push_error"], Value::Null);

    let server = MockServer::start().await;
    let mut s = settings(&server.uri(), &[]);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let proxy = EgressRoute { proxy: Some(format!("http://127.0.0.1:{port}")), ..EgressRoute::default() };
    s.egress_routes.insert("vpn".to_owned(), proxy);
    s.alerts.webhook_route = "vpn".to_owned();
    assert_eq!(push_alerts(&env.db, &s, now()).await.unwrap(), 0);
    assert_eq!(env.alerts().await[0]["push_error"], "egress route vpn down");
    assert!(server.received_requests().await.unwrap().is_empty());

    // A setting that is wrong shows on the alert, without the address.
    for (url, more, says) in [
        ("ftp://topic", &[][..], "WEBHOOK_URL must be"),
        (
            "https://t.example/bot1",
            &[("HEIMDALL_ALERTS__WEBHOOK_FORMAT", "telegram")][..],
            "TELEGRAM_CHAT_ID is not set",
        ),
    ] {
        assert_eq!(push_alerts(&env.db, &settings(url, more), now()).await.unwrap(), 0);
        let error = env.alerts().await[0]["push_error"].as_str().unwrap().to_owned();
        assert!(error.contains(says) && !error.contains(url), "{error}");
    }
    env.test.drop().await;
}
