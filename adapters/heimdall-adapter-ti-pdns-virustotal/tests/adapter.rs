//! `ti_pdns_virustotal` (TI-001, TI-002): parsing, inputs, and runs against a scripted API.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use heimdall_adapter_ti_pdns_virustotal::{PassiveDnsInput, Target, adapter, parse};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The real host over plain HTTP, so the scripted server can answer for it as the proxy.
const ENDPOINT: &str = "http://www.virustotal.com/api/v3";
const KEY: &str = "test-key-not-real";
const DOMAIN: &str = "harbour.example.com";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn input(raw: Value) -> PassiveDnsInput {
    PassiveDnsInput::validate(&raw).unwrap()
}

fn context(server: &ScriptedServer) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("endpoint".to_owned(), json!(ENDPOINT));
    config.insert("api_key".to_owned(), json!(KEY));
    ctx.with_config(config).with_proxy_http(&server.url())
}

async fn serve(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

/// The first page, then `second` for its cursor.
async fn serve_pages(second: Reply) -> ScriptedServer {
    ScriptedServer::start(move |req| {
        if req.query_pairs().iter().any(|(k, v)| k == "cursor" && v == "CAoQ") {
            second.clone()
        } else {
            Reply::ok(fixture("domain_page_1.json"))
        }
    })
    .await
    .unwrap()
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(raw)).await
}

/// `n` made-up resolutions of the domain, all with a cursor.
fn full_page(n: usize) -> Vec<u8> {
    let data: Vec<Value> = (0..n)
        .map(|i| json!({"attributes": {"host_name": DOMAIN, "ip_address": format!("8.8.{}.{}", i / 250, i % 250)}}))
        .collect();
    json!({"data": data, "meta": {"count": 5000, "cursor": "more"}}).to_string().into_bytes()
}

fn emitted(ctx: &FakeContext, schema: &str, prop: &str) -> Vec<Vec<String>> {
    ctx.emits().iter().filter(|e| e.schema == schema).map(|e| e.props.get(prop).to_vec()).collect()
}

// ---------- parse ----------

#[test]
fn ti001_a_page_gives_resolutions_about_the_target_only() {
    let page = parse::parse_page(&fixture("domain_page_1.json"), &Target::Domain(DOMAIN.to_owned())).unwrap();
    assert_eq!((page.hits.len(), page.skipped, page.total), (2, 1, Some(4)));
    assert_eq!(page.cursor.as_deref(), Some("CAoQ"));
    let second = &page.hits[1];
    assert_eq!((second.rank, second.ip_address.as_str()), (2, "2606:2800:220:1:248:1893:25c8:1946"));
    assert_eq!(second.seen_at.as_deref(), Some("2026-05-28T20:26:40+00:00"));
    assert_eq!(second.resolver.as_deref(), Some("Example resolver"));
}

#[test]
fn a_broken_answer_is_an_error_and_an_odd_entry_is_left_out() {
    let target = Target::Domain("example.com".to_owned());
    for raw in [&b"<html>"[..], b"[]", b"{}", br#"{"data": {}}"#] {
        assert!(parse::parse_page(raw, &target).is_err(), "{}", String::from_utf8_lossy(raw));
    }
    let raw = json!({"data": [null, {}, {"attributes": {"host_name": 3, "ip_address": "8.8.8.8"}},
        {"attributes": {"host_name": "example.com", "ip_address": "nowhere"}},
        {"attributes": {"host_name": "notexample.com", "ip_address": "8.8.8.8"}},
        {"attributes": {"host_name": "WWW.Example.com.", "ip_address": "8.8.8.8", "date": i64::MAX}},
        {"attributes": {"host_name": "example.com", "ip_address": "::ffff:8.8.8.8", "date": "x"}}]});
    let page = parse::parse_page(raw.to_string().as_bytes(), &target).unwrap();
    assert_eq!((page.hits.len(), page.skipped), (2, 5));
    assert_eq!((page.hits[0].domain.as_str(), &page.hits[0].seen_at), ("www.example.com", &None));
    assert_eq!((page.hits[1].ip_address.as_str(), &page.hits[1].seen_at), ("8.8.8.8", &None));
    assert_eq!(parse::parse_refusal(b"oops"), "no reason given");
}

// ---------- input ----------

#[test]
fn input_takes_a_domain_or_a_public_address() {
    let domain = input(json!({"target": " Harbour.Example.COM. "}));
    assert_eq!((&domain.target, domain.max_results), (&Target::Domain(DOMAIN.to_owned()), 100));
    let ip = input(json!({"target": "2606:2800:0220:1::1", "max_results": "7"}));
    assert_eq!((&ip.target, ip.max_results), (&Target::Ip("2606:2800:220:1::1".to_owned()), 7));
    for stored in [domain, ip] {
        assert_eq!(PassiveDnsInput::validate(&stored.dump().unwrap()).unwrap(), stored);
    }
    for bad in [
        json!([]),
        json!({}),
        json!({"target": ""}),
        json!({"target": 5}),
        json!({"target": "postgres"}),
        json!({"target": "not a domain"}),
        json!({"target": "https://example.com/x"}),
        json!({"target": "../../users/me"}),
        json!({"target": "10.0.0.5"}),
        json!({"target": "::1"}),
        json!({"target": "example.com", "max_results": 0}),
        json!({"target": "example.com", "max_results": 401}),
    ] {
        assert!(PassiveDnsInput::validate(&bad).is_err(), "{bad}");
    }
}

// ---------- runs ----------

#[tokio::test]
async fn ti001_a_domains_past_addresses_reach_the_graph_with_their_dates() {
    let server = serve_pages(Reply::ok(fixture("domain_page_2.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"target": DOMAIN})).await.unwrap();
    assert_eq!(summary.message, "harbour.example.com was seen at 3 addresses");
    assert_eq!((summary.results, summary.evidence, ctx.tokens()), (3, 2, 2));
    assert_eq!(server.targets()[0], format!("{ENDPOINT}/domains/{DOMAIN}/resolutions?limit=40"));

    let results = ctx.results();
    let captures = ctx.captures();
    assert_eq!(results.iter().map(|r| r["rank"].as_i64().unwrap()).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(ctx.blob(&captures[0].sha256).unwrap(), fixture("domain_page_1.json"));
    assert_eq!(results[2]["evidence_sha256"], json!(captures[1].sha256));

    // One domain, three addresses, and a record and a link for each.
    assert_eq!(ctx.entities().len(), 1 + 3 + 3 + 3);
    assert_eq!(emitted(&ctx, "HdDomain", "registrableDomain"), [["example.com"]]);
    assert_eq!(emitted(&ctx, "HdDnsRecord", "rrtype"), [["A"], ["AAAA"], ["A"]]);
    assert_eq!(emitted(&ctx, "HdDnsRecord", "source"), [["virustotal"]; 3]);
    assert_eq!(emitted(&ctx, "HdDnsRecord", "lastSeen")[2], ["2020-09-07T09:35:48+00:00"]);
    assert_eq!(emitted(&ctx, "HdResolvesTo", "date")[2], ["2020-09-07T09:35:48+00:00"]);
    assert!(emitted(&ctx, "HdResolvesTo", "endDate").iter().all(Vec::is_empty));
}

#[tokio::test]
async fn ti002_an_address_gives_the_domains_seen_at_it() {
    let server = serve(Reply::ok(fixture("ip.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"target": "8.8.4.4"})).await.unwrap();
    assert_eq!(summary.message, "2 domains were seen at 8.8.4.4");
    assert!(server.targets()[0].contains("/ip_addresses/8.8.4.4/resolutions?"));
    assert_eq!(emitted(&ctx, "HdDomain", "name"), [["harbour.example.com"], ["shop.example.org"]]);
    assert_eq!(emitted(&ctx, "HdIpAddress", "ipAddress"), [["8.8.4.4"]]);
}

#[tokio::test]
async fn nfr008_the_key_goes_in_a_header_and_nowhere_else() {
    let server = serve_pages(Reply::ok(fixture("domain_page_2.json"))).await;
    let ctx = context(&server);
    run(&ctx, json!({"target": DOMAIN})).await.unwrap();
    for request in server.requests() {
        assert_eq!(request.header("x-apikey"), Some(KEY));
        assert!(!request.target.contains(KEY));
    }
    assert!(!format!("{:?}{:?}{:?}", ctx.captures(), ctx.results(), ctx.log_lines()).contains(KEY));
}

#[tokio::test]
async fn max_results_bounds_the_requests_whatever_the_api_offers() {
    let server = serve(Reply::ok(full_page(40))).await;
    // The scripted API repeats its page: repeats are dropped and the run still ends.
    for (max, requests, results) in [(3, 1, 3), (40, 1, 40), (41, 2, 40)] {
        let before = server.requests().len();
        let ctx = context(&server);
        let summary = run(&ctx, json!({"target": DOMAIN, "max_results": max})).await.unwrap();
        assert_eq!((server.requests().len() - before, summary.results), (requests, results), "{max}");
        assert!(summary.message.ends_with(" addresses of 5000 listed"), "{}", summary.message);
    }
}

#[tokio::test]
async fn a_spent_quota_keeps_what_was_found_and_another_failure_gives_nothing_yet() {
    let server = serve_pages(Reply::status(429)).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"target": DOMAIN})).await.unwrap();
    assert_eq!(
        summary.message,
        "harbour.example.com was seen at 2 addresses of 4 listed; the key's quota ran out"
    );
    assert_eq!(ctx.results().len(), 2);

    // The runner retries this one, and would list the first page twice.
    let server = serve_pages(Reply::status(503)).await;
    let ctx = context(&server);
    let err = run(&ctx, json!({"target": DOMAIN})).await.unwrap_err();
    assert!(err.retryable());
    assert_eq!((ctx.results().len(), ctx.emits().len()), (0, 0));
}

#[tokio::test]
async fn an_unknown_target_is_an_answer_not_an_error() {
    let server = serve(Reply::status(404).body(fixture("not_found.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"target": DOMAIN})).await.unwrap();
    assert_eq!(summary.message, "VirusTotal has no record of harbour.example.com");
    assert_eq!((summary.results, summary.evidence, ctx.emits().len()), (0, 1, 0));

    let server = serve(Reply::ok(r#"{"data": [], "meta": {"count": 0}}"#)).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"target": DOMAIN})).await.unwrap();
    assert_eq!(summary.message, "harbour.example.com was seen at 0 addresses");
}

#[tokio::test]
async fn refusals_are_typed_errors() {
    for (status, body, class) in [
        (400, Vec::new(), ErrorClass::InvalidInput),
        (401, fixture("wrong_key.json"), ErrorClass::NotConfigured),
        (403, Vec::new(), ErrorClass::NotConfigured),
        (302, Vec::new(), ErrorClass::ParseError),
        (429, Vec::new(), ErrorClass::RateLimited),
        (503, Vec::new(), ErrorClass::SourceUnavailable),
    ] {
        let server = serve(Reply::status(status).body(body)).await;
        let ctx = context(&server);
        let err = run(&ctx, json!({"target": DOMAIN})).await.unwrap_err();
        assert_eq!(err.class, class, "{status}: {}", err.message);
        assert!(!err.message.contains(KEY) && ctx.captures().is_empty(), "{status}");
    }
}

#[tokio::test]
async fn an_answer_that_does_not_parse_is_kept_as_evidence() {
    let server = serve(Reply::ok("<html>")).await;
    let ctx = context(&server);
    let err = run(&ctx, json!({"target": DOMAIN})).await.unwrap_err();
    assert_eq!((err.class, ctx.captures().len()), (ErrorClass::ParseError, 1));
}

#[tokio::test]
async fn without_a_key_or_when_cancelled_nothing_is_sent() {
    let server = serve(Reply::ok("{}")).await;
    let ctx = context(&server);
    ctx.cancelled.set();
    let err = run(&ctx, json!({"target": DOMAIN})).await.unwrap_err();
    assert!(heimdall_adapter_sdk::is_cancelled(&err));
    let ctx = FakeContext::new(&adapter()).with_proxy_http(&server.url());
    let err = run(&ctx, json!({"target": DOMAIN})).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert!(err.message.contains("HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY"));
    assert!(server.requests().is_empty());
}

// ---------- manifest ----------

#[test]
fn the_adapter_is_off_without_a_key_and_a_pivot_from_domains_and_addresses() {
    let registry =
        |environ: &[(String, String)]| Registry::new(vec![std::sync::Arc::new(adapter())], environ).unwrap();
    let name = "HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY".to_owned();
    let off = registry(&[]);
    assert_eq!(off.get("ti_pdns_virustotal").unwrap().missing_requirements, std::slice::from_ref(&name));
    let set = registry(&[(name, KEY.to_owned())]);
    let set = set.get("ti_pdns_virustotal").unwrap();
    assert!(set.missing_requirements.is_empty());
    assert_eq!(set.config["api_key"], json!(KEY)); // where the run reads it
    let meta = adapter().meta().clone();
    for kind in ["HdDomain", "HdIpAddress"] {
        assert_eq!(meta.pivot.get(kind).map(String::as_str), Some("target"));
    }
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("`ti_pdns_virustotal`")).unwrap();
    assert!(row.contains("4 requests / min, burst 4"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (4.0, 60.0, 4));
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries www.virustotal.com with HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY"]
async fn canary_a_well_known_domain_has_past_addresses() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert(
        "api_key".to_owned(),
        json!(std::env::var("HEIMDALL_ADAPTER__TI_PDNS_VIRUSTOTAL__API_KEY").unwrap()),
    );
    let ctx = ctx.with_config(config).with_http(client.clone(), client);
    // Two pages, so the cursor is checked too.
    let summary = run(&ctx, json!({"target": "example.com", "max_results": 60})).await.unwrap();
    assert!(summary.results > 0, "{}", summary.message);
    assert!(ctx.results()[0]["seen_at"].is_string(), "{}", ctx.results()[0]);
}
