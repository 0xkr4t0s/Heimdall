//! The reference's tests (`backend/heimdall/adapters/ti_dns/test_adapter.py`) redone on the Rust
//! test kit: DNS records over DoH through `ctx.http`, into the graph (TI-001). The resolver is a
//! loopback server answering with what the Python tests' resolver answers (`answers.json`).
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use std::time::Duration;

use common::{Reply, Seen};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use heimdall_adapter_ti_dns::parse::{AnswerError, DnsRecord};
use heimdall_adapter_ti_dns::{DnsInput, adapter, make_query, parse_answer, wire};
use serde_json::{Value, json};

static ANSWERS: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    let path = format!("{}/tests/fixtures/answers.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
});

/// The question's name and type.
fn question(body: &[u8]) -> (String, String) {
    let message = wire::from_wire(body).message.unwrap();
    let q = &message.question()[0];
    (q.name.to_text(true), heimdall_adapter_ti_dns::tables::rdtype_text(q.rdtype))
}

/// The fixture answering this question (an empty NOERROR answer where there is none).
fn answer_for(body: &[u8]) -> Vec<u8> {
    let (name, rrtype) = question(body);
    hex::decode(&ANSWERS[&format!("{name}_{rrtype}")]).unwrap()
}

fn servfail_for(body: &[u8]) -> Vec<u8> {
    let (name, rrtype) = question(body);
    hex::decode(&ANSWERS[&format!("{name}_{rrtype}_SERVFAIL")]).unwrap()
}

fn ok(body: Vec<u8>) -> Reply {
    Some((200, vec![("content-type".to_owned(), "application/dns-message".to_owned())], body))
}

/// The resolver of the Python tests: checks the request, answers from the fixtures.
fn fixture_reply(req: &Seen) -> Reply {
    assert_eq!(req.path, "/dns-query");
    assert_eq!(req.method, "POST");
    assert_eq!(req.content_type.as_deref(), Some("application/dns-message"));
    assert_eq!(req.accept.as_deref(), Some("application/dns-message"));
    ok(answer_for(&req.body))
}

fn fixture_records(name: &str, rrtype: &str) -> Vec<DnsRecord> {
    let query = make_query(name, rrtype);
    parse_answer(&query, &answer_for(&query)).unwrap().records
}

fn values(records: &[DnsRecord]) -> Vec<&str> {
    records.iter().map(|r| r.value.as_str()).collect()
}

fn by_schema(
    ctx: &heimdall_adapter_sdk::testing::FakeContext,
    schema: &str,
) -> Vec<BTreeMap<String, Vec<String>>> {
    ctx.entities().into_values().filter(|e| e.schema == schema).map(|e| e.props).collect()
}

// ---------- parse ----------

#[test]
fn parse_values_take_the_graphs_form() {
    assert_eq!(values(&fixture_records("example.com", "MX")), ["10 mail.example.com", "20 mx2.example.net"]);
    assert_eq!(values(&fixture_records("example.com", "AAAA")), ["2001:db8::10"]);
    assert_eq!(values(&fixture_records("example.com", "TXT")), ["v=spf1 include:_spf.example.net -all"]);
    assert_eq!(
        values(&fixture_records("example.com", "SOA")),
        ["ns.icann.org noc.dns.icann.org 2026101201 7200 3600 1209600 3600"]
    );
    assert_eq!(values(&fixture_records("example.com", "CAA")), ["0 issue \"letsencrypt.org\""]);
    assert_eq!(fixture_records("nomail.example.org", "MX")[0].value, "0 ."); // null MX (RFC 7505)
}

#[test]
fn parse_follows_a_cname_chain() {
    let records = fixture_records("www.example.com", "A");
    let found: Vec<(&str, &str, &str, i64)> =
        records.iter().map(|r| (r.name.as_str(), r.rrtype.as_str(), r.value.as_str(), r.ttl)).collect();
    assert_eq!(
        found,
        [
            ("www.example.com", "CNAME", "edge.example-cdn.net", 300),
            ("edge.example-cdn.net", "A", "192.0.2.20", 60)
        ]
    );
}

#[test]
fn parse_empty_and_nxdomain_answers() {
    let query = make_query("example.com", "CNAME");
    let empty = parse_answer(&query, &answer_for(&query)).unwrap();
    assert_eq!((empty.rcode.as_str(), empty.records.len()), ("NOERROR", 0));
    let query = make_query("nothing-here.example", "A");
    let gone = parse_answer(&query, &answer_for(&query)).unwrap();
    assert_eq!((gone.rcode.as_str(), gone.records.len()), ("NXDOMAIN", 0));
}

#[test]
fn parse_refuses_garbage_and_answers_to_another_question() {
    let query = make_query("example.com", "A");
    let AnswerError::Parse(message) = parse_answer(&query, b"<html>hello</html>").unwrap_err() else {
        panic!("not a parse error")
    };
    assert!(message.contains("not a DNS message"), "{message}");
    let other = answer_for(&make_query("example.com", "MX"));
    let AnswerError::Parse(message) = parse_answer(&query, &other).unwrap_err() else {
        panic!("not a parse error")
    };
    assert!(message.contains("does not match"), "{message}");
}

#[test]
fn input_is_normalised_and_rejects_non_domains() {
    assert_eq!(DnsInput::validate(&json!({"domain": "Example.COM."})).unwrap().domain, "example.com");
    assert_eq!(
        DnsInput::validate(&json!({"domain": "bücher.example"})).unwrap().domain,
        "xn--bcher-kva.example"
    );
    let errors = DnsInput::validate(&json!({"domain": "not a domain"})).unwrap_err();
    assert!(errors[0].msg.contains("not a domain"));
    let errors = DnsInput::validate(&json!({"domain": "example.com", "rrtypes": ["ANY"]})).unwrap_err();
    assert_eq!(serde_json::to_value(&errors).unwrap()[0]["loc"], json!(["rrtypes", 0]));
}

// ---------- contract ----------

#[tokio::test]
async fn ti001_records_reach_the_graph_with_the_answers_as_evidence() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    let summary = adapter().run(&ctx, DnsInput::new("example.com")).await.unwrap();

    assert_eq!(resolver.seen.lock().unwrap().len(), 8); // one DoH query per record type, all through ctx.http
    assert_eq!(ctx.tokens(), 8);
    assert_eq!(summary.results, 10);
    assert_eq!(summary.message, "10 records for example.com");
    assert!(ctx.results().iter().all(|r| serde_json::from_value::<DnsRecord>(r.clone()).is_ok()));

    let captures = ctx.captures();
    let [capture] = captures.as_slice() else { panic!("one capture") };
    assert_eq!(capture.options.mime.as_deref(), Some("application/json"));
    assert_eq!(capture.options.source_url.as_deref(), Some(resolver.url.as_str()));
    let CaptureData::Bytes(data) = &capture.data else { panic!("bytes") };
    let bundle: Value = serde_json::from_slice(data).unwrap();
    let types: Vec<&str> =
        bundle["exchanges"].as_array().unwrap().iter().map(|e| e["rrtype"].as_str().unwrap()).collect();
    assert_eq!(types, ["A", "AAAA", "CNAME", "MX", "NS", "TXT", "SOA", "CAA"]);
    let first = &bundle["exchanges"][0];
    let b64 = |v: &Value| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(v.as_str().unwrap()).unwrap()
    };
    assert!(!parse_answer(&b64(&first["query_b64"]), &b64(&first["answer_b64"])).unwrap().records.is_empty());
    assert!(first["answer_text"].as_str().unwrap().contains("192.0.2.10"));
    assert!(
        ctx.emits().iter().all(|e| e.options.evidence.as_ref().unwrap().sha256.as_str() == capture.sha256)
    );

    let [domain] = by_schema(&ctx, "HdDomain").try_into().unwrap();
    assert_eq!(domain["name"], ["example.com"]);
    assert_eq!(domain["registrableDomain"], ["example.com"]);
    assert_eq!(domain["nameservers"], ["a.iana-servers.net", "b.iana-servers.net"]);
    assert_eq!(by_schema(&ctx, "HdDnsRecord").len(), 10);
    let mut ips: Vec<String> =
        by_schema(&ctx, "HdIpAddress").iter().map(|ip| ip["ipAddress"][0].clone()).collect();
    ips.sort();
    assert_eq!(ips, ["192.0.2.10", "192.0.2.11", "2001:db8::10"]);
    assert_eq!(by_schema(&ctx, "HdResolvesTo").len(), 3);
}

#[tokio::test]
async fn ti001_a_cname_chain_resolves_both_names() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    adapter().run(&ctx, DnsInput::with_types("www.example.com", &["A"])).await.unwrap();
    adapter().run(&ctx, DnsInput::with_types("www.example.com", &["A"])).await.unwrap(); // a rerun adds no links
    let entities = ctx.entities();
    let domains: BTreeMap<String, String> = entities
        .values()
        .filter(|e| e.schema == "HdDomain")
        .map(|e| (e.props["name"][0].clone(), e.id.clone()))
        .collect();
    assert_eq!(
        domains.keys().map(String::as_str).collect::<Vec<_>>(),
        ["edge.example-cdn.net", "www.example.com"]
    );
    let ips: Vec<_> = entities.values().filter(|e| e.schema == "HdIpAddress").collect();
    let [ip] = ips.as_slice() else { panic!("one address") };
    let links: Vec<_> = entities.values().filter(|e| e.schema == "HdResolvesTo").collect();
    let from: BTreeSet<&String> = links.iter().map(|e| &e.props["domain"][0]).collect();
    assert_eq!(from, domains.values().collect());
    assert!(links.iter().all(|e| e.props["ipAddress"] == [ip.id.clone()]));
}

#[tokio::test]
async fn a_cname_returned_for_every_type_is_one_record() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    let summary = adapter().run(&ctx, DnsInput::with_types("www.example.com", &["A", "MX"])).await.unwrap();
    assert_eq!(summary.results, 2); // the CNAME once, the A record of its target
    assert_eq!(by_schema(&ctx, "HdDnsRecord").len(), 2);
}

#[tokio::test]
async fn a_dangling_cname_is_kept_not_called_nonexistent() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    let summary = adapter().run(&ctx, DnsInput::new("old.example.com")).await.unwrap();
    assert_eq!(resolver.seen.lock().unwrap().len(), 1); // NXDOMAIN at the end of the chain
    assert_eq!(summary.results, 1);
    assert_eq!(
        summary.message,
        "1 records for old.example.com; dangling CNAME, gone-app.example-cloud.net does not exist"
    );
    let [record] = by_schema(&ctx, "HdDnsRecord").try_into().unwrap();
    assert_eq!(
        (record["rrtype"][0].as_str(), record["value"][0].as_str()),
        ("CNAME", "gone-app.example-cloud.net")
    );
}

#[tokio::test]
async fn a_null_mx_is_a_result_but_not_a_record() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    let summary = adapter().run(&ctx, DnsInput::with_types("nomail.example.org", &["MX"])).await.unwrap();
    assert_eq!(summary.results, 1);
    assert!(by_schema(&ctx, "HdDnsRecord").is_empty());
    assert_eq!(ctx.log_lines().last().unwrap().1, "dns.record_skipped");
}

#[tokio::test]
async fn nxdomain_stops_the_run_and_emits_nothing() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    let summary = adapter().run(&ctx, DnsInput::new("nothing-here.example")).await.unwrap();
    assert_eq!(resolver.seen.lock().unwrap().len(), 1);
    assert_eq!(summary.message, "nothing-here.example does not exist (NXDOMAIN)");
    assert_eq!(ctx.captures().len(), 1);
    assert!(ctx.entities().is_empty());
}

#[tokio::test]
async fn one_failed_type_keeps_the_others() {
    let resolver = common::resolver(|req| match req.rrtype().as_str() {
        "MX" => Some((503, Vec::new(), Vec::new())),
        "TXT" => ok(servfail_for(&req.body)),
        _ => fixture_reply(req),
    })
    .await;
    let ctx = common::ctx_for(&resolver);
    let summary =
        adapter().run(&ctx, DnsInput::with_types("example.com", &["A", "MX", "TXT"])).await.unwrap();
    assert_eq!(summary.results, 2);
    assert_eq!(summary.message, "2 records for example.com; no answer for MX, TXT");
}

#[tokio::test]
async fn a_429_mid_run_stops_asking() {
    let resolver = common::resolver(|req| {
        if req.rrtype() == "MX" {
            return Some((429, vec![("Retry-After".to_owned(), "10".to_owned())], Vec::new()));
        }
        fixture_reply(req)
    })
    .await;
    let ctx = common::ctx_for(&resolver);
    let summary =
        adapter().run(&ctx, DnsInput::with_types("example.com", &["A", "MX", "NS", "TXT"])).await.unwrap();
    let seen: Vec<String> = resolver.seen.lock().unwrap().iter().map(Seen::rrtype).collect();
    assert_eq!(seen, ["A", "MX"]);
    assert_eq!(summary.results, 2);
    assert_eq!(summary.message, "2 records for example.com; rate limited, not asked: MX, NS, TXT");
}

#[tokio::test]
async fn a_redirecting_resolver_is_not_followed() {
    let resolver = common::resolver(|_| {
        Some((307, vec![("Location".to_owned(), "http://redis:6379/".to_owned())], Vec::new()))
    })
    .await;
    let ctx = common::ctx_for(&resolver);
    let err = adapter().run(&ctx, DnsInput::with_types("example.com", &["A"])).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert!(err.message.contains("redirects"), "{}", err.message);
    let seen: Vec<String> = resolver.seen.lock().unwrap().iter().map(|s| s.path.clone()).collect();
    assert_eq!(seen, ["/dns-query"]);
}

#[tokio::test]
async fn resolver_errors_are_typed() {
    async fn status(code: u16) -> heimdall_adapter_sdk::AdapterError {
        let resolver = common::resolver(move |_| {
            Some((code, vec![("Retry-After".to_owned(), "30".to_owned())], Vec::new()))
        })
        .await;
        let ctx = common::ctx_for(&resolver);
        adapter().run(&ctx, DnsInput::with_types("example.com", &["A"])).await.unwrap_err()
    }
    let limited = status(429).await;
    assert_eq!(limited.class, ErrorClass::RateLimited);
    assert_eq!(limited.retry_after, Some(Duration::from_secs(30)));
    assert_eq!(status(502).await.class, ErrorClass::SourceUnavailable);
    assert_eq!(status(415).await.class, ErrorClass::NotConfigured);

    let resolver = common::resolver(|_| None).await; // the route drops the connection
    let ctx = common::ctx_for(&resolver);
    let err = adapter().run(&ctx, DnsInput::new("example.com")).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
}

#[test]
fn pivots_from_a_domain() {
    let ti = adapter();
    assert_eq!(ti.meta().pivot.get("HdDomain").map(String::as_str), Some("domain"));
    assert!(DnsInput::validate(&json!({"domain": "example.com"})).is_ok());
}

// ---------- a monitor's check (TI-006) ----------

async fn sets(domain: &str, rrtypes: &[&str], reply: fn(&Seen) -> Reply) -> Vec<(String, Value)> {
    let resolver = common::resolver(reply).await;
    let ctx = common::ctx_for(&resolver);
    let input = DnsInput { watch: true, ..DnsInput::with_types(domain, rrtypes) };
    adapter().run(&ctx, input).await.unwrap();
    let evidence = ctx.captures()[0].sha256.clone();
    let sets = ctx.results().into_iter().filter(|r| r.get("values").is_some());
    sets.map(|r| {
        assert_eq!((&r["domain"], &r["evidence_sha256"]), (&json!(domain), &json!(evidence)));
        (r["rrtype"].as_str().unwrap().to_owned(), r["values"].clone())
    })
    .collect()
}

fn set(rrtype: &str, values: Value) -> (String, Value) {
    (rrtype.to_owned(), values)
}

#[tokio::test]
async fn ti006_a_check_gives_the_values_of_each_type() {
    assert_eq!(
        sets("example.com", &["MX", "SOA", "CNAME"], fixture_reply).await,
        [
            set("MX", json!(["10 mail.example.com", "20 mx2.example.net"])),
            // Without its serial, 2026101201.
            set("SOA", json!(["ns.icann.org noc.dns.icann.org 7200 3600 1209600 3600"])),
            set("CNAME", json!([])),
        ]
    );
    // The addresses at the end of a chain are the name's; the chain's own names aren't among them.
    assert_eq!(sets("www.example.com", &["A"], fixture_reply).await, [set("A", json!(["192.0.2.20"]))]);
}

#[tokio::test]
async fn ti006_a_type_without_an_answer_has_no_set() {
    let reply = |req: &Seen| match req.rrtype().as_str() {
        "MX" => Some((503, Vec::new(), Vec::new())),
        "TXT" => ok(servfail_for(&req.body)),
        _ => fixture_reply(req),
    };
    let found = sets("example.com", &["A", "MX", "TXT"], reply).await;
    assert_eq!(found, [set("A", json!(["192.0.2.10", "192.0.2.11"]))]);
}

#[tokio::test]
async fn ti006_a_name_that_does_not_exist_has_no_values_of_any_type() {
    assert_eq!(
        sets("nothing-here.example", &["A", "NS"], fixture_reply).await,
        [set("A", json!([])), set("NS", json!([]))]
    );
    // NXDOMAIN at the end of a chain: the CNAME is there all the same.
    assert_eq!(
        sets("old.example.com", &["A", "CNAME"], fixture_reply).await,
        [set("A", json!([])), set("CNAME", json!(["gone-app.example-cloud.net"]))]
    );
}

#[tokio::test]
async fn ti006_a_check_without_any_answer_fails() {
    let resolver = common::resolver(|req| ok(servfail_for(&req.body))).await;
    let ctx = common::ctx_for(&resolver);
    let input = DnsInput { watch: true, ..DnsInput::with_types("example.com", &["TXT"]) };
    let err = adapter().run(&ctx, input).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert_eq!(err.message, "no DNS answer about example.com (SERVFAIL)");
}

#[tokio::test]
async fn ti006_an_operators_run_has_no_sets() {
    let resolver = common::resolver(fixture_reply).await;
    let ctx = common::ctx_for(&resolver);
    adapter().run(&ctx, DnsInput::with_types("example.com", &["MX"])).await.unwrap();
    assert!(ctx.results().iter().all(|r| r.get("values").is_none()));
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: asks the public resolver in adapter.toml"]
async fn canary_live_resolver() {
    #[allow(clippy::disallowed_methods)] // the canary's own client, as the reference's canary builds one
    let client =
        || heimdall_adapter_sdk::reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap();
    let ctx = heimdall_adapter_sdk::testing::FakeContext::new(&adapter()).with_http(client(), client());
    let summary = adapter().run(&ctx, DnsInput::with_types("example.com", &["A", "NS"])).await.unwrap();
    assert!(summary.results >= 2);
    assert!(ctx.results().iter().any(|r| r["rrtype"] == "NS"));

    let ctx = heimdall_adapter_sdk::testing::FakeContext::new(&adapter()).with_http(client(), client());
    adapter().run(&ctx, DnsInput { watch: true, ..DnsInput::new("example.com") }).await.unwrap();
    let results = ctx.results();
    let sets: Vec<&Value> = results.iter().filter(|r| r.get("values").is_some()).collect();
    assert_eq!(sets.len(), 8);
    assert!(sets.iter().any(|s| s["rrtype"] == "NS" && !s["values"].as_array().unwrap().is_empty()));
}
