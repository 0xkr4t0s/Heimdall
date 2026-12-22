//! `ti_urlscan` (TI-005): inputs, parsing, and runs against a scripted urlscan.io.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_sdk::testing::{EmitCall, FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use heimdall_adapter_ti_urlscan::{UrlscanInput, adapter, parse};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The real host over plain HTTP, so the scripted server can answer for it as the proxy.
const ENDPOINT: &str = "http://urlscan.io/api/v1/search";
const KEY: &str = "test-key-not-real";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn input(raw: Value) -> UrlscanInput {
    UrlscanInput::validate(&raw).unwrap()
}

/// Three scans a request, as many as the first fixture holds.
fn context(server: &ScriptedServer) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("endpoint".to_owned(), json!(ENDPOINT));
    config.insert("api_key".to_owned(), json!(KEY));
    config.insert("page_size".to_owned(), json!("3"));
    ctx.with_config(config).with_proxy_http(&server.url())
}

async fn serve(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

/// The first page, then `second` for any request that continues it.
async fn serve_then(second: Reply) -> ScriptedServer {
    ScriptedServer::start(move |req| {
        if req.query_pairs().iter().any(|(k, _)| k == "search_after") {
            second.clone()
        } else {
            Reply::ok(fixture("search_page_1.json"))
        }
    })
    .await
    .unwrap()
}

async fn serve_pages() -> ScriptedServer {
    serve_then(Reply::ok(fixture("search_page_2.json"))).await
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(raw)).await
}

fn sent(server: &ScriptedServer, name: &str) -> Vec<String> {
    let pairs = server.requests().into_iter().flat_map(|r| r.query_pairs());
    pairs.filter(|(k, _)| k == name).map(|(_, v)| v).collect()
}

fn emitted(ctx: &FakeContext, schema: &str) -> Vec<EmitCall> {
    ctx.emits().into_iter().filter(|e| e.schema == schema).collect()
}

fn values(emits: &[EmitCall], prop: &str) -> Vec<Vec<String>> {
    emits.iter().map(|e| e.props.get(prop).to_vec()).collect()
}

// ---------- input ----------

#[test]
fn input_takes_exactly_one_subject() {
    let stored = input(json!({"domain": " Example.COM. ", "url": "", "max_age_days": "30"}));
    let dump = stored.dump().unwrap();
    assert_eq!(dump, json!({"domain": "example.com", "url": null, "max_age_days": 30, "max_results": 100}));
    assert_eq!(UrlscanInput::validate(&dump).unwrap(), stored); // a stored input runs again
    for bad in [
        json!([]),
        json!({}),
        json!({"domain": " "}),
        json!({"domain": 5}),
        json!({"domain": "example.com", "url": "https://example.com/"}),
        json!({"domain": "com"}),
        json!({"domain": "github.io"}),
        json!({"domain": "localhost"}),
        json!({"domain": "93.184.215.14"}),
        json!({"domain": "2606:2800:21f::1"}),
        json!({"domain": "example.com OR page.domain:other.com"}),
        json!({"url": "ftp://example.com/"}),
        json!({"url": "http://postgres:5432/"}),
        json!({"url": "https://user:secret@example.com/"}),
        json!({"domain": "example.com", "max_results": 0}),
        json!({"domain": "example.com", "max_results": 1001}),
        json!({"domain": "example.com", "max_age_days": 0}),
    ] {
        assert!(UrlscanInput::validate(&bad).is_err(), "{bad}");
    }
}

#[test]
fn queries_hold_the_subject_and_nothing_it_could_smuggle_in() {
    let query = |raw| input(raw).query();
    assert_eq!(
        query(json!({"domain": "my-shop.example.com", "max_age_days": 90})),
        r"(page.domain:my\-shop.example.com OR task.domain:my\-shop.example.com) AND date:>now-90d"
    );
    assert_eq!(
        query(json!({"url": "https://example.com"})),
        r#"(page.url.keyword:"https://example.com/" OR task.url.keyword:"https://example.com/" OR page.url.keyword:"https://example.com" OR task.url.keyword:"https://example.com")"#
    );
    // No slash is added after a query, and a backslash or quote can't end the quoted value.
    let odd = query(json!({"url": r#"https://example.com/a?b=\" OR *"#}));
    assert!(
        odd.starts_with(r#"(page.url.keyword:"https://example.com/a?b=\\%22%20OR%20*" OR task."#),
        "{odd}"
    );
    assert_eq!(odd.matches(" OR ").count(), 1);
}

// ---------- parse ----------

#[test]
fn ti005_an_answer_gives_one_scan_per_entry() {
    let page = parse::parse_page(&fixture("search_page_1.json")).unwrap();
    assert_eq!((page.scans.len(), page.listed, page.skipped, page.total), (3, 3, 0, Some(5)));
    assert_eq!(page.next.as_deref(), Some("1700000000003,0195a000-0000-7000-8000-000000000003"));
    let first = &page.scans[0];
    assert_eq!(
        (first.url.as_str(), first.final_url.as_str()),
        ("http://example.com/", "https://www.example.com/")
    );
    assert_eq!((first.status, first.asn.as_deref()), (Some(200), Some("AS15133")));
    assert_eq!(first.report_url, "https://urlscan.io/result/0195a000-0000-7000-8000-000000000005/");
    let second = &page.scans[1];
    assert_eq!((second.source.as_deref(), second.tags.len()), (Some("phishtank"), 2));
}

#[test]
fn ti005_a_recorded_answer_is_read() {
    let page = parse::parse_page(&fixture("2026-12-22_iana.org.json")).unwrap();
    assert_eq!((page.scans.len(), page.skipped, page.total, page.limit_days), (3, 0, Some(67), Some(30)));
    assert_eq!(page.next.as_deref(), Some("1797844611469,01a297e3-9620-777e-a3d4-01fe49dd8e82"));
    let (first, last) = (&page.scans[0], &page.scans[2]);
    assert_eq!(
        (first.url.as_str(), first.final_url.as_str()),
        ("https://iana.org/", "https://www.iana.org/")
    );
    assert_eq!((first.status, first.country.as_deref()), (Some(200), None));
    assert_eq!((first.asn.as_deref(), first.ip.as_deref()), (Some("AS13335"), Some("104.18.24.232")));
    assert_eq!((last.country.as_deref(), last.ip.as_deref()), (Some("US"), Some("2606:4700::6812:19e8")));
    assert!(page.scans.iter().all(|s| s.screenshot_url.is_some() && s.scanned_at.is_some()));
}

#[test]
fn odd_answers_are_read_as_far_as_they_go() {
    for raw in [&b"<html>"[..], b"[]", b"{}", br#"{"results": {}}"#] {
        assert!(parse::parse_page(raw).is_err(), "{}", String::from_utf8_lossy(raw));
    }
    assert_eq!(parse::parse_page(br#"{"results": []}"#).unwrap(), parse::Page::default());
    let id = "0195a000-0000-7000-8000-000000000001";
    let raw = json!({"results": [
        null,
        {"_id": "../../evil", "task": {"url": "https://a.example/"}},
        {"_id": id, "task": {"url": "javascript:alert(1)"}},
        {"_id": id, "task": {"url": "about:blank", "tags": "x"}, "sort": 7, "screenshot": "https://evil.example/x.png",
         "page": {"url": "https://a.example/x", "status": 404, "ip": "nonsense", "title": 3}},
    ]});
    let page = parse::parse_page(raw.to_string().as_bytes()).unwrap();
    assert_eq!((page.scans.len(), page.skipped, page.next), (1, 3, None));
    let scan = &page.scans[0];
    assert_eq!((scan.url.as_str(), scan.status), ("https://a.example/x", Some(404)));
    assert_eq!((&scan.ip, &scan.title, &scan.screenshot_url), (&None, &None, &None));
}

#[test]
fn refusals_give_urlscans_words() {
    let recorded = |name| parse::parse_refusal(&fixture(name));
    assert_eq!(recorded("2026-12-22_bad_key.json"), "API key supplied but not found in database!");
    assert!(recorded("2026-12-22_bad_query.json").ends_with("but end of input found."));
    assert_eq!(parse::parse_refusal(b"oops"), "no reason given");
}

// ---------- runs ----------

#[tokio::test]
async fn ti005_a_domain_gives_its_past_scans_and_the_graph() {
    let server = serve_pages().await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"domain": "example.com"})).await.unwrap();
    assert_eq!(
        summary.message,
        "4 past scans of 3 pages for 'example.com' (newest of 5); \
         urlscan.io searched only the last 1095 days"
    );
    assert_eq!((summary.results, summary.evidence, ctx.tokens()), (4, 2, 2));
    assert_eq!(sent(&server, "size"), ["3", "3"]);
    assert_eq!(sent(&server, "search_after"), ["1700000000003,0195a000-0000-7000-8000-000000000003"]);

    let captures = ctx.captures();
    assert_eq!(ctx.blob(&captures[0].sha256).unwrap(), fixture("search_page_1.json"));
    let results = ctx.results();
    let ranks: Vec<_> = results.iter().map(|r| r["rank"].as_i64().unwrap()).collect();
    assert_eq!(ranks, [1, 2, 3, 4]);
    assert_eq!(results[0]["evidence_sha256"], json!(captures[0].sha256));
    assert_eq!(results[3]["evidence_sha256"], json!(captures[1].sha256));

    // Two scans of one address are one page, first seen at the older one.
    let pages = emitted(&ctx, "HdWebResult");
    assert_eq!(
        values(&pages, "canonicalUrl").concat(),
        ["http://example.com/", "https://shop.example.com/login?next=%2F", "https://example.com/moved"]
    );
    assert_eq!(pages[0].props.get("firstSeen"), ["2025-06-01T00:00:00"]);
    assert_eq!(pages[0].props.get("url"), ["http://example.com/", "https://www.example.com/"]);
    assert_eq!(pages[0].props.get("title"), ["Example Domain", "Example Domain (old)"]);
    assert_eq!(pages[0].props.get("domain"), ["example.com"]);
    // Where the last scan was redirected to is in the page's addresses, not in the infrastructure.
    assert_eq!(pages[2].props.get("url"), ["https://example.com/moved", "https://landing.example.net/"]);
    assert_eq!(
        values(&emitted(&ctx, "HdDomain"), "name").concat(),
        ["example.com", "www.example.com", "shop.example.com"]
    );
    let addresses = emitted(&ctx, "HdIpAddress");
    assert_eq!(
        values(&addresses, "ipAddress").concat(),
        ["93.184.215.14", "2606:2800:21f:cb07:6820:80da:af6b:8b2c", "93.184.216.34"]
    );
    assert_eq!(values(&addresses, "version").concat(), ["4", "6", "4"]);
    let links = emitted(&ctx, "HdResolvesTo");
    assert_eq!(links.len(), 3);
    assert_eq!(links[0].props.get("date"), ["2026-11-20T08:00:00"]);
}

#[tokio::test]
async fn ti005_only_the_search_is_ever_asked() {
    let server = serve_pages().await;
    let ctx = context(&server);
    run(&ctx, json!({"domain": "example.com"})).await.unwrap();
    run(&ctx, json!({"url": "https://example.com/moved"})).await.unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "GET");
        assert!(request.target.starts_with(&format!("{ENDPOINT}?q=")), "{}", request.target);
    }
    assert!(!adapter().noisy(&input(json!({"domain": "example.com"}))));
}

#[tokio::test]
async fn nfr008_the_key_goes_in_a_header_and_nowhere_else() {
    let server = serve_pages().await;
    let ctx = context(&server);
    run(&ctx, json!({"domain": "example.com"})).await.unwrap();
    for request in server.requests() {
        assert_eq!(request.header("api-key"), Some(KEY));
        assert!(!request.target.contains(KEY));
    }
    for capture in ctx.captures() {
        assert!(!capture.options.source_url.unwrap().contains(KEY));
    }
    assert!(!format!("{:?}{:?}", ctx.results(), ctx.log_lines()).contains(KEY));
}

#[tokio::test]
async fn ti005_a_search_works_without_a_key() {
    for unset in [json!(null), json!(""), json!(" ")] {
        let server = serve_pages().await;
        let ctx = context(&server);
        let mut config = ctx.config.clone();
        config.insert("api_key".to_owned(), unset);
        let ctx = ctx.with_config(config);
        assert_eq!(run(&ctx, json!({"domain": "example.com"})).await.unwrap().results, 4);
        assert!(server.requests().iter().all(|r| r.header("api-key").is_none()));
    }
}

#[tokio::test]
async fn max_results_stops_the_search() {
    let server = serve_pages().await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"domain": "example.com", "max_results": 2})).await.unwrap();
    assert_eq!((summary.results, server.requests().len()), (2, 1));
    assert_eq!(sent(&server, "size"), ["2"]);
}

#[tokio::test]
async fn a_search_that_never_moves_on_ends() {
    // The same page for ever, then pages without one readable scan.
    let server = serve_then(Reply::ok(fixture("search_page_1.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"domain": "example.com"})).await.unwrap();
    assert_eq!((summary.results, server.requests().len()), (3, 2));

    let server = ScriptedServer::start(|req| {
        let n: i64 = req
            .query_pairs()
            .iter()
            .find(|(k, _)| k == "search_after")
            .map_or(0, |(_, v)| v.parse().unwrap());
        Reply::ok(json!({"results": [null, null, {"sort": [n + 1]}]}).to_string())
    })
    .await
    .unwrap();
    let ctx = context(&server);
    let summary = run(&ctx, json!({"domain": "example.com", "max_results": 9})).await.unwrap();
    assert_eq!((summary.results, server.requests().len()), (0, 5));
}

#[tokio::test]
async fn a_failed_later_page_keeps_what_was_found_and_says_so() {
    for (reply, words) in [
        (Reply::status(429), "stopped early: urlscan.io: HTTP 429"),
        (Reply::status(503), "stopped early: urlscan.io: HTTP 503"),
        (Reply::ok("<html>"), "stopped early: urlscan.io answer: not JSON"),
    ] {
        let server = serve_then(reply).await;
        let ctx = context(&server);
        let summary = run(&ctx, json!({"domain": "example.com"})).await.unwrap();
        assert!(summary.message.contains(words), "{}", summary.message);
        assert_eq!((summary.results, ctx.results().len()), (3, 3));
    }
}

#[tokio::test]
async fn nothing_found_is_not_an_error() {
    let server = serve(Reply::ok(r#"{"results": [], "total": 0, "has_more": false}"#)).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"url": "https://example.com/nobody-scanned-this"})).await.unwrap();
    assert_eq!(summary.message, "0 past scans of 0 pages for 'https://example.com/nobody-scanned-this'");
    assert_eq!((summary.evidence, ctx.emits().len()), (1, 0));
}

#[tokio::test]
async fn an_address_on_an_ip_or_served_from_a_private_one_adds_no_infrastructure() {
    let id = "0195a000-0000-7000-8000-000000000001";
    let answer = |url: &str, ip: &str| {
        let body = json!({"results": [{"_id": id, "task": {"url": url}, "page": {"url": url, "ip": ip}}]});
        Reply::ok(body.to_string())
    };
    let server = serve(answer("http://93.184.215.14/x", "93.184.215.14")).await;
    let ctx = context(&server);
    run(&ctx, json!({"url": "http://93.184.215.14/x"})).await.unwrap();
    assert_eq!((ctx.emits().len(), emitted(&ctx, "HdWebResult").len()), (1, 1));

    let server = serve(answer("https://example.com/", "127.0.0.1")).await;
    let ctx = context(&server);
    run(&ctx, json!({"domain": "example.com"})).await.unwrap();
    assert_eq!((emitted(&ctx, "HdDomain").len(), emitted(&ctx, "HdIpAddress").len()), (1, 0));
}

#[tokio::test]
async fn refusals_are_typed_errors() {
    for (status, class) in [
        (400, ErrorClass::InvalidInput),
        (401, ErrorClass::NotConfigured),
        (403, ErrorClass::Blocked),
        (301, ErrorClass::ParseError),
        (429, ErrorClass::RateLimited),
        (503, ErrorClass::SourceUnavailable),
    ] {
        let server = serve(Reply::status(status).body(r#"{"message": "no"}"#)).await;
        let ctx = context(&server);
        let err = run(&ctx, json!({"domain": "example.com"})).await.unwrap_err();
        assert_eq!(err.class, class, "{status}: {}", err.message);
        assert!(!err.message.contains(KEY) && ctx.captures().is_empty(), "{status}");
    }
}

#[tokio::test]
async fn an_answer_that_does_not_parse_is_kept_as_evidence() {
    let server = serve(Reply::ok("<html>")).await;
    let ctx = context(&server);
    let err = run(&ctx, json!({"domain": "example.com"})).await.unwrap_err();
    assert_eq!((err.class, ctx.captures().len()), (ErrorClass::ParseError, 1));
}

#[tokio::test]
async fn a_cancelled_run_sends_nothing() {
    let server = serve_pages().await;
    let ctx = context(&server);
    ctx.cancelled.set();
    let err = run(&ctx, json!({"domain": "example.com"})).await.unwrap_err();
    assert!(heimdall_adapter_sdk::is_cancelled(&err));
    assert!(server.requests().is_empty());
}

// ---------- manifest ----------

#[test]
fn the_adapter_is_on_without_a_key_and_a_pivot_from_domains_and_urls() {
    let registry =
        |environ: &[(String, String)]| Registry::new(vec![std::sync::Arc::new(adapter())], environ).unwrap();
    let name = "HEIMDALL_ADAPTER__TI_URLSCAN__API_KEY".to_owned();
    assert!(registry(&[]).get("ti_urlscan").unwrap().missing_requirements.is_empty());
    let set = registry(&[(name, KEY.to_owned())]);
    let set = set.get("ti_urlscan").unwrap();
    assert_eq!(set.config["api_key"], json!(KEY)); // where the run reads it
    let meta = adapter().meta().clone();
    for (kind, value) in [("HdDomain", "example.com"), ("Url", "https://example.com/a")] {
        input(json!({ meta.pivot.get(kind).unwrap().as_str(): value }));
    }
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("`ti_urlscan`")).unwrap();
    assert!(row.contains("1 request per 3 s, burst 3"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (1.0, 3.0, 3));
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries urlscan.io, with HEIMDALL_ADAPTER__TI_URLSCAN__API_KEY if it is set"]
async fn canary_example_com_has_past_scans() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    if let Ok(key) = std::env::var("HEIMDALL_ADAPTER__TI_URLSCAN__API_KEY") {
        config.insert("api_key".to_owned(), json!(key));
    }
    config.insert("page_size".to_owned(), json!(5));
    let ctx = ctx.with_config(config).with_http(client.clone(), client);
    let summary = run(&ctx, json!({"domain": "example.com", "max_results": 10})).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (10, 2), "{}", summary.message); // paging works
    assert!(!emitted(&ctx, "HdResolvesTo").is_empty());
    let summary = run(&ctx, json!({"url": "https://example.com/", "max_results": 5})).await.unwrap();
    assert!(summary.results > 0, "{}", summary.message);
}
