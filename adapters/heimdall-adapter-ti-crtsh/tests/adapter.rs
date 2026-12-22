//! The Python tests of `ti_crtsh/test_adapter.py`, redone on the SDK's `FakeContext` with crt.sh
//! played on loopback (04 §8, 08 §2). The JSON fixtures follow crt.sh's `output=json` shape with
//! documentation names and made-up IDs; the PEM is a throwaway self-signed certificate.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use common::{Answer, CrtShMock, context, serve};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use heimdall_adapter_ti_crtsh::{
    CrtShInput, adapter, der_of, fingerprint, host_name, is_precertificate, parse_entries, subdomains, word,
};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn apex() -> Vec<u8> {
    fixture("2026-10-12_q_example.com.json")
}

fn wildcard() -> Vec<u8> {
    fixture("2026-10-12_q_wildcard.example.com.json")
}

fn pem() -> Vec<u8> {
    fixture("2026-10-12_cert_9001.pem")
}

/// Carries the CT poison extension.
fn precert() -> Vec<u8> {
    fixture("2026-10-12_precert_9002.pem")
}

/// The live tests' own client. It takes the proxy of the environment, which the loopback one doesn't.
fn live_client() -> heimdall_adapter_sdk::reqwest::Client {
    #[allow(clippy::disallowed_methods)]
    heimdall_adapter_sdk::reqwest::Client::builder().build().unwrap()
}

/// `openssl x509 -fingerprint -sha256`.
const PEM_SHA256: &str = "6e060eb8504f062fdadc1a3c6adc730eba2b8b6b1c01d4ebbe57fc4e1aef145b";

fn input(raw: Value) -> CrtShInput {
    CrtShInput::validate(&raw).unwrap()
}

// ---- parse ----

#[test]
fn ti001_parse_entries_one_per_crtsh_id() {
    let entries = parse_entries(&apex()).unwrap();
    assert_eq!(entries.iter().map(|e| e.id).collect::<Vec<_>>(), [9001, 8001]); // 8001 is listed twice
    assert_eq!(entries[0].identities(), ["www.example.com", "example.com"]);
    assert_eq!(entries[0].not_before.unwrap().to_string(), "2026-09-20 7:32:51.0");
}

#[test]
fn ti001_subdomains_in_scope_newest_first() {
    let mut entries = parse_entries(&apex()).unwrap();
    entries.extend(parse_entries(&wildcard()).unwrap().into_iter().skip(1));
    let subs = subdomains(&entries, "example.com");
    let names: Vec<&str> = subs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "dev.example.com",  // *.dev.example.com, valid until 2027-07-01
            "mail.example.com", // listed twice on 9002 in two spellings, counted once
            "example.com",
            "www.example.com",
            "cdn.example.com",
        ]
    );
    let by_name: HashMap<&str, _> = subs.iter().map(|s| (s.name.as_str(), s)).collect();
    assert!(by_name["dev.example.com"].wildcard && !by_name["mail.example.com"].wildcard);
    assert_eq!(by_name["mail.example.com"].certificates, 1);
    let root = by_name["example.com"];
    assert!(root.wildcard && root.certificates == 2); // *.example.com on 8001
    assert_eq!(root.earliest_not_before.unwrap().year(), 2024);
    // e-mail addresses, IP addresses and other customers' names on a shared certificate are left out
    for gone in ["other-customer.net", "192.0.2.10", "sni.cdn.example-hosting.net"] {
        assert!(!by_name.contains_key(gone));
    }
}

#[test]
fn ti001_parse_empty_and_error_pages() {
    assert_eq!(parse_entries(&fixture("2026-10-12_q_empty.json")).unwrap(), []);
    assert!(parse_entries(&fixture("2026-10-12_crtsh_error.html")).is_err());
    assert!(parse_entries(br#"{"id": 1}"#).is_err());
}

#[test]
fn ti001_certificate_fingerprint_is_sha256_of_der() {
    let der = der_of(&pem()).unwrap();
    assert_eq!(fingerprint(&der), PEM_SHA256);
    assert!(!is_precertificate(&der) && is_precertificate(&der_of(&precert()).unwrap()));
    assert_eq!(der_of(&der).unwrap(), der); // already DER
    assert!(der_of(b"<html>not found</html>").is_err());
}

#[test]
fn host_names() {
    let cases: [(&str, Option<(&str, bool)>); 6] = [
        ("WWW.Example.com.", Some(("www.example.com", false))),
        ("*.example.com", Some(("example.com", true))),
        ("admin@example.com", None),
        ("192.0.2.10", None),
        ("localhost", None),
        ("foo.*.example.com", None),
    ];
    for (identity, expected) in cases {
        assert_eq!(host_name(identity), expected.map(|(n, w)| (n.to_owned(), w)), "{identity}");
    }
}

#[test]
fn input_refuses_what_is_not_a_domain() {
    for bad in ["com", "github.io", "admin@example.com", "192.0.2.10", "not a domain"] {
        let errors = CrtShInput::validate(&json!({"domain": bad})).unwrap_err();
        assert!(
            errors[0].msg.contains("not a domain") || errors[0].msg.contains("public suffix"),
            "{bad}: {}",
            errors[0].msg
        );
    }
}

#[test]
fn graph007_pivots_from_a_domain_entity() {
    let field = adapter().meta().pivot["HdDomain"].clone();
    assert_eq!(input(json!({field: "*.Example.COM."})).domain, "example.com");
}

// ---- the start of a name, and a monitor's check (TI-006) ----

#[test]
fn ti006_the_start_of_a_name_stands_in_for_a_domain() {
    for (text, read) in
        [("acme%", "acme%"), (" Acme* ", "acme%"), ("api.%", "api.%"), ("acme-pay%", "acme-pay%")]
    {
        assert_eq!(input(json!({"domain": text})).domain, read);
    }
    for bad in ["ac%", "%acme%", "%", "a b c%", "-acme%", "acme..%", "фирма%"] {
        assert_eq!(word(bad), None);
        let errors = CrtShInput::validate(&json!({"domain": bad})).unwrap_err();
        assert!(errors[0].msg.contains("the start of a name needs 3 or more"), "{bad}: {}", errors[0].msg);
    }
}

#[test]
fn ti006_a_word_is_in_scope_where_a_label_starts_with_it() {
    let entries = parse_entries(
        br#"[{"id": 1, "name_value": "acme-login.example\nwww.acmepay.example\nmyacme.example\n*.acme.test"}]"#,
    )
    .unwrap();
    let names: Vec<String> = subdomains(&entries, "acme%").into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["acme-login.example", "acme.test", "www.acmepay.example"]);
}

#[tokio::test]
async fn ti006_a_word_is_one_query_and_names_no_domain_of_its_own() {
    let mock = crtsh(&[("exam%", Answer::ok(&apex()))], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    adapter().run(&ctx, input(json!({"domain": "exam%", "max_certificates": 0}))).await.unwrap();
    let seen = mock.seen();
    assert_eq!(seen.iter().map(|p| param(p, "q").unwrap()).collect::<Vec<_>>(), ["exam%"]);
    let names: BTreeSet<String> = emits_of(&ctx, "HdDomain")
        .iter()
        .map(|e| json!(e.props.iter().collect::<Vec<_>>()).to_string())
        .collect();
    assert!(
        names.iter().any(|n| n.contains("example.com")) && !names.iter().any(|n| n.contains('%')),
        "{names:?}"
    );
}

#[tokio::test]
async fn ti006_a_monitors_check_lists_certificates_without_downloading_them() {
    let mock = crtsh(&[], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    let summary = adapter().run(&ctx, input(json!({"domain": "example.com", "watch": true}))).await.unwrap();
    let seen = mock.seen();
    assert_eq!(seen.iter().map(|p| param(p, "q")).collect::<Vec<_>>(), [Some("%.example.com")]);
    assert_eq!(param(&seen[0], "exclude"), Some("expired"));
    assert!(ctx.emits.lock().unwrap().is_empty());
    let results = ctx.results();
    assert_eq!(summary.results, i64::try_from(results.len()).unwrap());
    let first = results.iter().find(|r| r["crtsh_id"] == 9001).unwrap();
    assert_eq!(first["url"], json!(format!("{}/?id=9001", server.url())));
    assert_eq!(first["names"], json!(["www.example.com", "example.com"]));
    assert_eq!(first["evidence_sha256"], json!(ctx.captures()[0].sha256));
    assert_eq!(first["not_before"], "2026-09-20T07:32:51");
}

/// Seen on the real crt.sh on 2026-12-22: 404 for a question that it answers before and after.
#[tokio::test]
async fn ti006_a_404_for_a_question_is_worth_another_try() {
    let mock = crtsh(&[("example.com", Answer::status(404))], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    let err = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap_err();
    assert_eq!((err.class, err.message.as_str()), (ErrorClass::SourceUnavailable, "crt.sh: HTTP 404"));
}

// ---- contract ----

fn crtsh(answers: &[(&str, Answer)], certs: &[(&str, Answer)]) -> CrtShMock {
    let mut mock = CrtShMock::default();
    mock.answers.insert("example.com".to_owned(), Answer::ok(&apex()));
    mock.answers.insert("%.example.com".to_owned(), Answer::ok(&wildcard()));
    for d in ["9001", "9002", "9003", "8001"] {
        mock.certs.insert(d.to_owned(), Answer::ok(&pem()));
    }
    for (q, a) in answers {
        mock.answers.insert((*q).to_owned(), a.clone());
    }
    for (d, a) in certs {
        mock.certs.insert((*d).to_owned(), a.clone());
    }
    mock
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn emits_of(ctx: &FakeContext, schema: &str) -> Vec<heimdall_adapter_sdk::testing::EmitCall> {
    ctx.emits.lock().unwrap().iter().filter(|e| e.schema == schema).cloned().collect()
}

fn sha(e: &heimdall_adapter_sdk::testing::EmitCall) -> String {
    e.options.evidence.as_ref().unwrap().sha256.to_string()
}

#[tokio::test]
async fn ti001_contract_domains_certificates_and_links() {
    let mock = crtsh(
        &[],
        &[("9002", Answer::ok(&precert())), ("9003", Answer::status(503)), ("8001", Answer::status(404))],
    );
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    let summary = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap();

    let seen = mock.seen();
    let queries: Vec<_> = seen.iter().filter(|p| param(p, "q").is_some()).collect();
    assert_eq!(
        queries.iter().map(|p| param(p, "q").unwrap()).collect::<Vec<_>>(),
        ["example.com", "%.example.com"]
    );
    assert!(queries.iter().all(|p| param(p, "output") == Some("json")
        && param(p, "deduplicate") == Some("Y")
        && param(p, "exclude").is_none()));
    let downloads: Vec<_> = seen.iter().filter_map(|p| param(p, "d")).collect();
    assert_eq!(downloads, ["9001", "9002", "9003", "8001"]); // newest first
    // ctx.http takes the rate-limit token for each request, not the adapter (this test kit counts
    // the tokens ctx.http takes; the Python one doesn't)
    assert_eq!(ctx.tokens(), 6);

    // evidence: both JSON answers and the two certificates that came back
    let base = server.url();
    let captures = ctx.captures();
    let urls: Vec<String> = captures
        .iter()
        .map(|c| c.options.source_url.clone().unwrap().replacen(&base, "https://crt.sh", 1))
        .collect();
    assert_eq!(
        urls,
        [
            "https://crt.sh/?q=example.com&output=json&deduplicate=Y",
            "https://crt.sh/?q=%25.example.com&output=json&deduplicate=Y",
            "https://crt.sh/?d=9001",
            "https://crt.sh/?d=9002",
        ]
    );
    let shas: Vec<String> = captures.iter().map(|c| c.sha256.clone()).collect();
    let (apex_json, wildcard_json, pem_sha, precert_pem) = (&shas[0], &shas[1], &shas[2], &shas[3]);

    let results = ctx.results();
    let subs: Vec<&Value> = results.iter().filter(|r| r.get("crtsh_id").is_none()).collect();
    let certs: Vec<&Value> = results.iter().filter(|r| r.get("crtsh_id").is_some()).collect();
    let sub_names: BTreeSet<&str> = subs.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(
        sub_names,
        BTreeSet::from([
            "example.com",
            "www.example.com",
            "mail.example.com",
            "dev.example.com",
            "cdn.example.com"
        ])
    );
    let flags: Vec<(i64, bool)> = certs
        .iter()
        .map(|c| (c["crtsh_id"].as_i64().unwrap(), c["precertificate"].as_bool().unwrap()))
        .collect();
    assert_eq!(flags, [(9001, false), (9002, true)]);
    assert_eq!(certs[0]["sha256"], PEM_SHA256);
    assert_eq!(certs[0]["evidence_sha256"], json!(pem_sha));
    assert_eq!(certs[1]["evidence_sha256"], json!(precert_pem));

    let domains: HashMap<String, _> =
        emits_of(&ctx, "HdDomain").into_iter().map(|e| (e.props.get("name")[0].clone(), e)).collect();
    assert_eq!(domains.keys().map(String::as_str).collect::<BTreeSet<_>>(), sub_names);
    assert_eq!(domains["mail.example.com"].props.get("registrableDomain"), ["example.com"]);
    assert_eq!(&sha(&domains["mail.example.com"]), wildcard_json);
    assert_eq!(&sha(&domains["example.com"]), apex_json);

    // only the certificate makes the graph; its fingerprint cites the PEM, everything crt.sh's JSON
    // told us cites that answer
    let cert_emits = emits_of(&ctx, "HdCertificate");
    let (fingerprinted, listed) = (&cert_emits[0], &cert_emits[1]);
    assert_eq!(cert_emits.len(), 2);
    assert_eq!(fingerprinted.props.iter().count(), 1);
    assert_eq!(fingerprinted.props.get("sha256"), [PEM_SHA256]);
    assert_eq!(&sha(fingerprinted), pem_sha);
    assert_eq!(listed.id, fingerprinted.id);
    assert_eq!(&sha(listed), apex_json);
    let entities = ctx.entities.lock().unwrap().clone();
    let cert = &entities[&fingerprinted.id];
    assert_eq!(cert.props["sha256"], [PEM_SHA256]);
    assert_eq!(cert.props["ctLogIds"], ["crt.sh:9001"]);
    assert_eq!(cert.props["issuer"], ["C=US, O=Let's Encrypt, CN=R11"]);
    let mut sans = cert.props["sans"].clone();
    sans.sort();
    assert_eq!(sans, ["example.com", "www.example.com"]);
    assert_eq!(cert.props["notAfter"], ["2026-12-19T07:32:50"]);

    let links = emits_of(&ctx, "HdUsesCertificate");
    let linked: BTreeSet<String> = links.iter().map(|e| entities[&e.id].props["domain"][0].clone()).collect();
    assert_eq!(
        linked,
        BTreeSet::from([domains["example.com"].id.clone(), domains["www.example.com"].id.clone()])
    );
    assert!(links.iter().all(|e| e.props.get("certificate") == [fingerprinted.id.clone()]));
    assert!(links.iter().all(|e| &sha(e) == apex_json));

    assert_eq!((summary.results, summary.evidence), (7, 4));
    assert_eq!(summary.message, "4 CT entries, 5 names, 1 certificates added, 1 precertificates listed only");

    // a second run lands on the same entities, edges included
    let before: BTreeSet<String> = entities.keys().cloned().collect();
    adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap();
    let after: BTreeSet<String> = ctx.entities.lock().unwrap().keys().cloned().collect();
    assert_eq!(after, before);
}

#[tokio::test]
async fn ti001_limits_and_expired_filter() {
    let mock = crtsh(&[], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    let raw = json!({"domain": "example.com", "include_expired": false, "max_certificates": 0, "max_subdomains": 2});
    let summary = adapter().run(&ctx, input(raw)).await.unwrap();
    let seen = mock.seen();
    assert!(seen.iter().all(|p| param(p, "exclude") == Some("expired")));
    assert!(seen.iter().all(|p| param(p, "d").is_none()));
    let names: Vec<Value> = ctx.results().iter().map(|r| r["name"].clone()).collect();
    assert_eq!(names, [json!("dev.example.com"), json!("mail.example.com")]);
    assert_eq!(summary.message, "4 CT entries, 5 names (newest 2 added), 0 certificates added");
}

#[tokio::test]
async fn ti001_null_fields_are_left_out() {
    let sparse = br#"[{"id": 9001, "common_name": null, "name_value": "www.example.com", "issuer_name": null, "serial_number": null, "not_before": null, "not_after": null, "entry_timestamp": null}]"#;
    let mock = crtsh(&[("example.com", Answer::ok(sparse)), ("%.example.com", Answer::ok(sparse))], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap();
    let certs = emits_of(&ctx, "HdCertificate");
    let props: BTreeSet<&str> = certs[1].props.iter().map(|(k, _)| k).collect();
    assert_eq!(props, BTreeSet::from(["sha256", "sans", "ctLogIds"]));
}

#[tokio::test]
async fn ti001_downloads_stop_at_the_time_budget() {
    let mock = crtsh(&[], &[]);
    let server = serve(&mock).await;
    let mut config = Map::new();
    config.insert("download_budget_s".to_owned(), json!(0));
    let ctx = context(&server, Some(&config));
    let summary = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap();
    assert!(mock.seen().iter().all(|p| param(p, "d").is_none()));
    assert!(summary.message.ends_with("0 certificates added (time budget reached after 0 of 4 downloads)"));
    assert_eq!(emits_of(&ctx, "HdDomain").len(), 5); // the run still succeeds
}

#[tokio::test]
async fn ti001_no_entries_still_records_the_domain() {
    let mock = crtsh(&[("example.com", Answer::ok(b"[]")), ("%.example.com", Answer::ok(b"[]"))], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    let summary = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap();
    assert_eq!((summary.results, ctx.captures().len()), (0, 2));
    let schemas: Vec<String> = ctx.emits.lock().unwrap().iter().map(|e| e.schema.clone()).collect();
    assert_eq!(schemas, ["HdDomain"]);
}

#[tokio::test]
async fn ti001_query_failures_are_typed() {
    let error_page = Answer::ok(&fixture("2026-10-12_crtsh_error.html"));
    let mut limited = Answer::status(429);
    limited.headers.push(("Retry-After".to_owned(), "30".to_owned()));
    for (answer, class) in [
        (Answer::status(503), ErrorClass::SourceUnavailable),
        (error_page, ErrorClass::SourceUnavailable),
        (limited, ErrorClass::RateLimited),
    ] {
        let mock = crtsh(&[("example.com", answer)], &[]);
        let server = serve(&mock).await;
        let error = adapter().run(&context(&server, None), CrtShInput::new("example.com")).await.unwrap_err();
        assert_eq!(error.class, class, "{error}");
        if class == ErrorClass::RateLimited {
            assert_eq!(error.retry_after, Some(Duration::from_secs(30)));
        }
    }
}

#[tokio::test]
async fn ti001_timeouts_and_connection_errors() {
    let mut slow = Answer::ok(&apex());
    slow.delay = Some(Duration::from_secs(3));
    let mock = crtsh(&[("example.com", slow)], &[]);
    let server = serve(&mock).await;
    let mut config = Map::new();
    config.insert("query_timeout_s".to_owned(), json!(0.2));
    let error =
        adapter().run(&context(&server, Some(&config)), CrtShInput::new("example.com")).await.unwrap_err();
    assert_eq!(
        (error.class, error.message.as_str()),
        (ErrorClass::Timeout, "crt.sh did not answer within 0.2s")
    );

    // Nothing listens on a port that was just freed.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut ctx = FakeContext::new(&adapter());
    ctx.config.insert("base_url".to_owned(), json!(format!("http://127.0.0.1:{port}")));
    let ctx = ctx.with_http(live_client(), live_client());
    let error = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap_err();
    assert_eq!(
        (error.class, error.message.as_str()),
        (ErrorClass::SourceUnavailable, "crt.sh: ConnectError")
    );
}

#[tokio::test]
async fn ti001_every_certificate_download_failing_is_unavailable_but_keeps_the_domains() {
    let failing: Vec<(&str, Answer)> =
        ["9001", "9002", "9003", "8001"].map(|d| (d, Answer::status(502))).to_vec();
    let mock = crtsh(&[], &failing);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    let error = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::SourceUnavailable);
    assert_eq!(emits_of(&ctx, "HdDomain").len(), 5); // partial output is kept
}

#[tokio::test]
async fn core005_cancelled_run_stops_cleanly() {
    let mock = crtsh(&[], &[]);
    let server = serve(&mock).await;
    let ctx = context(&server, None);
    ctx.cancelled.set();
    let summary = adapter().run(&ctx, CrtShInput::new("example.com")).await.unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.results().is_empty() && ctx.captures().is_empty() && ctx.emits.lock().unwrap().is_empty());
    assert!(mock.seen().is_empty());
}

// ---- canary (08 §5) ----

/// example.com has years of CT history; at least one certificate and www should come back.
#[tokio::test]
#[ignore = "live: queries crt.sh"]
async fn canary() {
    let mut ctx = FakeContext::new(&adapter());
    ctx.config.insert("query_timeout_s".to_owned(), json!(180));
    let ctx = ctx.with_http(live_client(), live_client());
    let raw = json!({"domain": "example.com", "max_certificates": 1, "max_subdomains": 50});
    let summary = adapter().run(&ctx, input(raw)).await.unwrap();
    let results = ctx.results();
    let names: BTreeSet<&str> =
        results.iter().filter_map(|r| r.get("name").and_then(Value::as_str)).collect();
    assert!(names.contains("www.example.com") || names.contains("example.com"));
    let certs: Vec<&Value> = results.iter().filter(|r| r.get("crtsh_id").is_some()).collect();
    assert_eq!(certs.len(), 1);
    assert_eq!(certs[0]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(summary.evidence, 3);
}

#[tokio::test]
#[ignore = "live: queries crt.sh"]
async fn ti006_canary_live_start_of_a_name() {
    let mut ctx = FakeContext::new(&adapter());
    ctx.config.insert("query_timeout_s".to_owned(), json!(180));
    let ctx = ctx.with_http(live_client(), live_client());
    adapter().run(&ctx, input(json!({"domain": "crt.sh%", "watch": true}))).await.unwrap();
    let results = ctx.results();
    assert!(!results.is_empty());
    let named = |r: &Value| {
        r["names"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().to_lowercase().contains("crt.sh"))
    };
    assert!(results.iter().all(named));
    assert!(results.iter().all(|r| r["serial"].is_string() && r["not_before"].is_string()));
}
