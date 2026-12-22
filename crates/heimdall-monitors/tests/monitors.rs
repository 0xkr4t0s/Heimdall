//! CORE-008 on a real database: when checks start, what they report, and what a failed one does.
//! Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{env, hit, hours};
use heimdall_jobs::models::now;
use heimdall_monitors::engine::Tick;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

#[tokio::test]
async fn core008_the_first_check_records_and_later_ones_report_what_is_new() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    let t = now();
    // Creating it started the first check, as a job any worker can take.
    let m = env.monitor(&id).await;
    assert_eq!((m["active"].clone(), m["last_ok_at"].clone()), (json!(true), Value::Null));
    assert_eq!(env.text("SELECT status || ' ' || recipe FROM jobs.job").await, "queued monitor");
    assert_eq!(env.text("SELECT actor FROM core.audit_log WHERE action = 'job.create'").await, "system");
    // Nothing to do until it ends.
    assert_eq!(env.tick(t + hours(2)).await, Tick::default());

    env.found(&id, &["https://a.example/", "https://b.example/"]).await;
    assert_eq!(env.tick(t).await, Tick { settled: 1, ..Tick::default() });
    let m = env.monitor(&id).await;
    assert_eq!((m["items"].clone(), m["job_id"].clone()), (json!(2), Value::Null));
    assert!(!m["last_ok_at"].is_null());
    assert_eq!(env.alerts().await, Vec::<Value>::new());

    // Due an hour later. A result seen twice in one answer is one page.
    assert_eq!(env.tick(t + hours(1)).await.started, 1);
    env.found(&id, &["https://b.example/", "https://c.example/", "https://c.example/"]).await;
    env.tick(t + hours(1)).await;
    let alerts = env.alerts().await;
    assert_eq!(alerts.len(), 1);
    let a = &alerts[0];
    assert_eq!(a["title"], "Quay: 1 new page");
    assert_eq!(
        (&a["kind"], &a["severity"], &a["case_title"]),
        (&json!("changes"), &json!("info"), &json!("The harbour"))
    );
    assert_eq!(a["payload"]["counts"], json!({"new": 1, "changed": 0, "gone": 0}));
    assert_eq!(
        a["payload"]["changes"],
        json!([{"change": "new", "title": "Page https://c.example/", "url": "https://c.example/",
                "evidence_sha256": "ab", "fields": [], "values": {"canonical_url": "https://c.example/"}}])
    );
    let m = env.monitor(&id).await;
    assert_eq!(
        (&m["items"], &m["unseen_alerts"], &m["last_job_id"]),
        (&json!(3), &json!(1), &a["payload"]["job_id"])
    );

    // The same again is no news.
    env.tick(t + hours(3)).await;
    env.found(&id, &["https://a.example/", "https://c.example/"]).await;
    env.tick(t + hours(3)).await;
    assert_eq!(env.alerts().await.len(), 1);
    env.test.drop().await;
}

#[tokio::test]
async fn core008_a_changed_field_is_reported_with_both_values() {
    let Some(env) = env().await else { return };
    let id = env.watch("Domain", "ti_rdap").await;
    let t = now();
    let record = |ns: Value, changed_at: &str| {
        json!({"ldh_name": "a.example", "source_url": "https://rdap.example/", "registrar": "R",
               "nameservers": ns, "changed_at": changed_at})
    };
    env.end(&id, "succeeded", None, &[("RdapDomain", record(json!(["ns1", "ns2"]), "x"))]).await;
    env.tick(t).await;
    // Another order and another time of change say nothing.
    env.tick(t + hours(1)).await;
    env.end(&id, "succeeded", None, &[("RdapDomain", record(json!(["ns2", "ns1"]), "y"))]).await;
    env.tick(t + hours(1)).await;
    assert_eq!(env.alerts().await.len(), 0);
    env.tick(t + hours(2)).await;
    env.end(&id, "succeeded", None, &[("RdapDomain", record(json!(["ns3"]), "z"))]).await;
    env.tick(t + hours(2)).await;
    let alerts = env.alerts().await;
    assert_eq!(alerts[0]["title"], "Domain: 1 registration record changed");
    assert_eq!(
        alerts[0]["payload"]["changes"][0]["fields"],
        json!([{"field": "nameservers", "before": ["ns1", "ns2"], "after": ["ns3"]}])
    );
    env.test.drop().await;
}

#[tokio::test]
async fn core008_checks_hold_back_for_the_source_and_the_queue() {
    let Some(env) = env().await else { return };
    let mut ids = Vec::new();
    for (name, adapter) in [
        ("a", "web_search"),
        ("b", "web_search"),
        ("c", "fact_google"),
        ("d", "ti_rdap"),
        ("e", "inv_username"),
    ] {
        let id = env.watch(name, adapter).await;
        env.end(&id, "succeeded", None, &[]).await;
        env.tick(now()).await;
        ids.push(id);
    }
    let later = now() + hours(5);
    // One per source, one in the browser queue, two in the default queue; the longest due first.
    assert_eq!(env.tick(later).await.started, 3);
    let mut in_flight = Vec::new();
    for id in &ids {
        in_flight.push(!env.monitor(id).await["job_id"].is_null());
    }
    assert_eq!(in_flight, [true, false, true, true, false]);
    assert_eq!(env.tick(later).await.started, 0);
    // As one ends, the next takes its place.
    env.end(&ids[0], "succeeded", None, &[]).await;
    assert_eq!(env.tick(later).await, Tick { settled: 1, started: 1, refused: 0, media: 0 });
    assert!(!env.monitor(&ids[1]).await["job_id"].is_null());
    env.test.drop().await;
}

#[tokio::test]
async fn core008_two_workers_start_a_check_once() {
    let Some(env) = env().await else { return };
    let id = env.watch("a", "web_search").await;
    env.found(&id, &[]).await;
    env.tick(now()).await;
    let later = now() + hours(2);
    let (a, b, c) = tokio::join!(env.tick(later), env.tick(later), env.tick(later));
    assert_eq!(a.started + b.started + c.started, 1);
    assert_eq!(env.text("SELECT count(*)::text FROM jobs.job").await, "2");
    // And settle it once.
    env.found(&id, &["https://a.example/"]).await;
    let (a, b, c) = tokio::join!(env.tick(later), env.tick(later), env.tick(later));
    assert_eq!(a.settled + b.settled + c.settled, 1);
    assert_eq!(env.alerts().await.len(), 1);
    env.test.drop().await;
}

#[tokio::test]
async fn core008_missed_checks_are_made_up_by_one() {
    let Some(env) = env().await else { return };
    let id = env.watch("a", "web_search").await;
    env.found(&id, &[]).await;
    env.tick(now()).await;
    let due = env.text("SELECT extract(epoch FROM next_run_at)::text FROM monitors.monitor").await;
    env.tick(now() + hours(50)).await;
    env.found(&id, &[]).await;
    assert_eq!(env.tick(now() + hours(50)).await, Tick { settled: 1, ..Tick::default() });
    // Still on its own minute of the hour.
    let next = env.text("SELECT extract(epoch FROM next_run_at)::text FROM monitors.monitor").await;
    let apart = next.parse::<f64>().unwrap() - due.parse::<f64>().unwrap();
    assert!((apart % 3600.0).abs() < 0.001, "{apart}");
    assert!(apart >= 50.0 * 3600.0, "{apart}");
    env.test.drop().await;
}

#[tokio::test]
async fn core008_a_source_that_refuses_pauses_the_monitor() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    env.failed(&id, "Blocked").await;
    env.tick(now()).await;
    let m = env.monitor(&id).await;
    assert_eq!((&m["active"], &m["paused_by"]), (&json!(false), &json!("system")));
    assert_eq!((&m["error_class"], &m["last_error"]), (&json!("Blocked"), &json!("the reason")));
    let alerts = env.alerts().await;
    assert_eq!((&alerts[0]["kind"], &alerts[0]["severity"]), (&json!("monitor"), &json!("warning")));
    assert_eq!(alerts[0]["payload"]["error_class"], "Blocked");
    assert_eq!(env.text("SELECT actor FROM core.audit_log WHERE action = 'monitor.pause'").await, "system");
    // It stays paused until the operator says so.
    assert_eq!(env.tick(now() + hours(100)).await, Tick::default());
    let (status, _) = env.call("POST", &format!("/api/monitors/{id}/check"), None).await;
    assert_eq!(status, 409);

    let uri = format!("/api/monitors/{id}");
    let (status, m) = env.call("PATCH", &uri, Some(json!({"active": true}))).await;
    assert_eq!(
        (status, &m["failures"], &m["paused_by"], &m["error_class"]),
        (200, &json!(0), &Value::Null, &Value::Null)
    );
    // Its alert is dealt with, and it is checked at once.
    assert!(!env.alerts().await[0]["seen_at"].is_null());
    assert_eq!(env.tick(now()).await.started, 1);
    env.test.drop().await;
}

#[tokio::test]
async fn core008_failures_back_off_and_raise_one_alert() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    let mut t = now();
    let mut waits = Vec::new();
    for _ in 0..5 {
        env.failed(&id, "SourceUnavailable").await;
        env.tick(t).await;
        let next = env.text("SELECT to_char(next_run_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') FROM monitors.monitor").await;
        let next =
            time::OffsetDateTime::parse(&next, &time::format_description::well_known::Rfc3339).unwrap();
        waits.push((next - t).whole_hours());
        t = next;
        assert_eq!(env.tick(t).await.started, 1);
    }
    // The first wait is what is left of the hour.
    assert!(waits[0] <= 1);
    assert_eq!(waits[1..], [2, 4, 8, 16]);
    let alerts = env.alerts().await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(
        (&alerts[0]["title"], &alerts[0]["times"]),
        (&json!("Quay: the last 3 checks failed"), &json!(1))
    );
    // It recovers by itself.
    env.found(&id, &["https://a.example/"]).await;
    env.tick(t).await;
    let m = env.monitor(&id).await;
    assert_eq!((&m["failures"], &m["last_error"], &m["unseen_alerts"]), (&json!(0), &Value::Null, &json!(0)));
    env.test.drop().await;
}

#[tokio::test]
async fn core008_a_check_that_cant_start_pauses_and_leaves_no_job() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    env.found(&id, &[]).await;
    env.tick(now()).await;
    env.adapter_off("web_search").await;
    assert_eq!(env.tick(now() + hours(2)).await, Tick { settled: 0, started: 0, refused: 1, media: 0 });
    assert_eq!(env.text("SELECT count(*)::text FROM jobs.job").await, "1");
    let m = env.monitor(&id).await;
    assert_eq!(m["paused_by"], "system");
    assert!(m["last_error"].as_str().unwrap().starts_with("adapter is off"), "{m}");
    env.test.drop().await;
}

#[tokio::test]
async fn core008_an_archived_case_rests_and_a_cancel_is_no_failure() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    env.end(&id, "cancelled", None, &[]).await;
    env.tick(now()).await;
    let m = env.monitor(&id).await;
    assert_eq!((&m["failures"], &m["active"], &m["last_ok_at"]), (&json!(0), &json!(true), &Value::Null));
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert_eq!(env.tick(now() + hours(9)).await, Tick::default());
    let (status, _) = env.call("POST", &format!("/api/monitors/{id}/check"), None).await;
    assert_eq!(status, 409);
    env.sql(r#"UPDATE core."case" SET status = 'open'"#).await;
    assert_eq!(env.tick(now() + hours(9)).await.started, 1);
    // A monitor the operator pauses during its check keeps what the check found, and stays paused.
    env.call("PATCH", &format!("/api/monitors/{id}"), Some(json!({"active": false}))).await;
    env.failed(&id, "Blocked").await;
    env.tick(now()).await;
    let m = env.monitor(&id).await;
    assert_eq!((&m["paused_by"], &m["error_class"]), (&json!("operator"), &json!("Blocked")));
    assert_eq!(env.alerts().await.len(), 0);
    env.test.drop().await;
}

#[tokio::test]
async fn core008_a_deleted_monitor_leaves_its_alerts_and_jobs() {
    let Some(env) = env().await else { return };
    let id = env.watch("Quay", "web_search").await;
    env.found(&id, &[]).await;
    env.tick(now()).await;
    env.tick(now() + hours(1)).await;
    env.end(
        &id,
        "succeeded",
        None,
        &[("WebSearchHit", hit("https://a.example/")), ("WebPageText", json!({}))],
    )
    .await;
    env.tick(now()).await;
    assert_eq!(env.call("DELETE", &format!("/api/monitors/{id}"), None).await.0, 204);
    assert_eq!(env.call("DELETE", &format!("/api/monitors/{id}"), None).await.0, 404);
    let alerts = env.alerts().await;
    assert_eq!((alerts.len(), &alerts[0]["monitor_id"]), (1, &Value::Null));
    assert_eq!(env.text("SELECT count(*)::text FROM jobs.job").await, "2");
    assert_eq!(env.text("SELECT count(*)::text FROM monitors.item").await, "0");
    env.test.drop().await;
}

#[tokio::test]
async fn ti006_a_new_certificate_is_news_and_an_old_one_that_turns_up_is_not() {
    let Some(env) = env().await else { return };
    let id = env.watch("Certificates", "ti_crtsh").await;
    // The check asks for the listing; the operator's input stays as it was given.
    assert_eq!(env.text("SELECT input ->> 'watch' FROM jobs.adapter_run").await, "true");
    assert_eq!(env.monitor(&id).await["input"], json!({"query": "Certificates"}));
    let t = now();
    let certificate = |crtsh_id: i64, serial: &str, from: time::OffsetDateTime| {
        let from = heimdall_core::timeutil::py_isoformat(from).replace("+00:00", "");
        let listing = json!({"crtsh_id": crtsh_id, "url": format!("https://crt.sh/?id={crtsh_id}"),
            "issuer": "C=US, O=Let's Encrypt, CN=R11", "serial": serial, "names": ["a.example"],
            "not_before": from, "evidence_sha256": "ab"});
        ("CtListing", listing)
    };
    env.end(&id, "succeeded", None, &[certificate(1, "0a", t - hours(1))]).await;
    env.tick(t).await;
    env.tick(t + hours(1)).await;
    let found = [
        certificate(2, "0a", t - hours(1)), // the certificate of the precertificate seen before
        certificate(3, "0b", t - hours(24 * 400)),
        certificate(4, "0c", t - hours(24 * 3)), // from before the last check, shown by crt.sh after it
    ];
    env.end(&id, "succeeded", None, &found).await;
    env.tick(t + hours(1)).await;
    let alerts = env.alerts().await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0]["title"], "Certificates: 1 new certificate");
    let changes = &alerts[0]["payload"]["changes"];
    assert_eq!(
        (&changes[0]["title"], &changes[0]["url"]),
        (&json!("a.example, from Let's Encrypt"), &json!("https://crt.sh/?id=4"))
    );
    env.test.drop().await;
}

#[tokio::test]
async fn ti006_a_changed_record_is_reported_and_a_type_without_an_answer_is_not() {
    let Some(env) = env().await else { return };
    let id = env.watch("Records", "ti_dns").await;
    let t = now();
    let set = |rrtype: &str, values: Value| {
        ("DnsRecordSet", json!({"domain": "a.example", "rrtype": rrtype, "values": values}))
    };
    let checks: [&[(&str, Value)]; 4] = [
        &[set("A", json!(["192.0.2.1"])), set("MX", json!(["10 mail.a.example"]))],
        &[set("A", json!(["192.0.2.1"]))], // no answer for MX
        &[set("A", json!([])), set("MX", json!(["10 mail.a.example"]))],
        &[set("A", json!([])), set("MX", json!(["10 mail.a.example"]))],
    ];
    for (i, results) in checks.into_iter().enumerate() {
        let at = t + hours(i64::try_from(i).unwrap());
        env.tick(at).await;
        env.end(&id, "succeeded", None, results).await;
        env.tick(at).await;
    }
    let alerts = env.alerts().await;
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0]["title"], "Records: 1 record type changed");
    assert_eq!(
        alerts[0]["payload"]["changes"],
        json!([{"change": "changed", "title": "A records of a.example", "url": null, "evidence_sha256": null,
                "fields": [{"field": "values", "before": ["192.0.2.1"], "after": []}],
                "values": {"domain": "a.example", "rrtype": "A", "values": []}}])
    );
    env.test.drop().await;
}
