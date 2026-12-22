//! `fact_google` (MV-010): parsing, passages, inputs, and runs against a scripted API.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_fact_google::text::{MAX_PASSAGE_CHARS, paragraphs, passages};
use heimdall_adapter_fact_google::{ENGINE, FactCheckInput, adapter, parse};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The real host over plain HTTP, so the scripted server can answer for it as the proxy.
const ENDPOINT: &str = "http://factchecktools.googleapis.com/v1alpha1";
const KEY: &str = "test-key-not-real";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn input(raw: Value) -> FactCheckInput {
    FactCheckInput::validate(&raw).unwrap()
}

fn context(server: &ScriptedServer) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("endpoint".to_owned(), json!(ENDPOINT));
    config.insert("api_key".to_owned(), json!(KEY));
    ctx.with_config(config).with_proxy_http(&server.url())
}

/// Every request answered with `reply`.
async fn serve(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

/// The two-page answer, by page token.
async fn serve_pages() -> ScriptedServer {
    ScriptedServer::start(|req| {
        let second = req.query_pairs().iter().any(|(k, v)| k == "pageToken" && v == "CAo");
        Reply::ok(fixture(if second { "search_page_2.json" } else { "search_page_1.json" }))
    })
    .await
    .unwrap()
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(raw)).await
}

fn add_text(ctx: &FakeContext, dir: &tempfile::TempDir, mime: &str, body: &str) -> String {
    let path = dir.path().join("item");
    std::fs::write(&path, body).unwrap();
    ctx.add_evidence(&path, mime, "upload").unwrap().reference.sha256.to_string()
}

/// The values of one query parameter over all requests, in order.
fn sent(server: &ScriptedServer, name: &str) -> Vec<String> {
    server
        .requests()
        .iter()
        .flat_map(|r| r.query_pairs())
        .filter(|(k, _)| k == name)
        .map(|(_, v)| v)
        .collect()
}

// ---------- parse ----------

#[test]
fn mv010_an_answer_gives_one_hit_per_review_with_publisher_and_rating() {
    let page = parse::parse_page(&fixture("search_page_1.json")).unwrap();
    assert_eq!((page.hits.len(), page.skipped, page.next.as_deref()), (3, 1, Some("CAo")));
    let first = &page.hits[0];
    assert_eq!(first.engine, ENGINE);
    assert_eq!(first.canonical_url, "https://www.checks.example.org/harbour-bridge");
    assert_eq!(first.site_name.as_deref(), Some("www.checks.example.org"));
    assert_eq!(
        (first.publisher.as_deref(), first.rating.as_deref(), first.claimant.as_deref()),
        (Some("Example Checks"), Some("False"), Some("Viral posts"))
    );
    let second = &page.hits[1];
    assert_eq!((second.publisher.as_deref(), second.title.as_deref()), (None, None));
    assert_eq!(second.publisher_site.as_deref(), Some("fakten.example.net"));
    assert_eq!(second.rating.as_deref(), Some("Größtenteils falsch"));
}

#[test]
fn mv010_an_empty_answer_is_no_hits_and_a_broken_one_is_an_error() {
    assert_eq!(parse::parse_page(b"{}").unwrap(), parse::Page::default());
    for raw in [&b"<html>"[..], b"[]", br#"{"claims": {}}"#, br#"{"claims": [{"claimReview": "x"}]}"#] {
        assert!(parse::parse_page(raw).is_err(), "{}", String::from_utf8_lossy(raw));
    }
    // Fields of the wrong type are left out; links that aren't web pages are counted.
    let raw = br#"{"claims": [null, {"text": 3, "claimReview": [
        {"url": "javascript:alert(1)"}, {"url": "https://a.example/x", "publisher": "x", "title": " "}]}]}"#;
    let page = parse::parse_page(raw).unwrap();
    assert_eq!((page.hits.len(), page.skipped), (1, 1));
    assert_eq!((&page.hits[0].claim, &page.hits[0].publisher, &page.hits[0].title), (&None, &None, &None));
}

#[test]
fn refusals_say_whether_the_key_is_at_fault() {
    let (message, about_key) = parse::parse_refusal(&fixture("2026-12-22_bad_key.json"));
    assert_eq!((message.as_str(), about_key), ("API key not valid. Please pass a valid API key.", true));
    assert!(!parse::parse_refusal(&fixture("2026-12-22_no_key.json")).1);
    assert_eq!(parse::parse_refusal(b"oops"), ("no reason given".to_owned(), false));
}

// ---------- passages ----------

fn found(mime: &str, body: &str, max: usize) -> Vec<String> {
    passages(&paragraphs(mime, body.as_bytes()).unwrap(), max)
}

#[test]
fn a_short_text_is_searched_whole_and_a_long_one_by_its_first_sentences() {
    assert_eq!(
        found("text/plain", "BREAKING\nThe harbour\nbridge collapsed! ", 3),
        ["BREAKING The harbour bridge collapsed!"]
    );
    let long = "Menu\n\nThe harbour bridge collapsed on Monday. Wow. the harbour bridge collapsed on monday. \
                It cost 3.5 million euros to build! "
        .to_owned() + &"Nobody was hurt when it fell. ".repeat(10);
    assert_eq!(
        found("text/plain", &long, 3),
        [
            "The harbour bridge collapsed on Monday.",
            "It cost 3.5 million euros to build!",
            "Nobody was hurt when it fell.",
        ]
    );
    assert_eq!(found("text/plain", &long, 1).len(), 1);
    let endless = "word ".repeat(100);
    let [cut] = &found("text/plain", &endless, 3)[..] else { panic!("one passage") };
    assert!(cut.chars().count() <= MAX_PASSAGE_CHARS && cut.ends_with("word"), "{cut}");
    let japanese = "港の橋が月曜日に崩落しました。".to_owned() + &"けが人はいませんでした。".repeat(20);
    assert_eq!(
        found("text/plain", &japanese, 2),
        ["港の橋が月曜日に崩落しました。", "けが人はいませんでした。"]
    );
}

#[test]
fn pages_and_transcripts_give_the_words_shown() {
    let page = "<!doctype html><html><head><title>Bridge collapses in the harbour &amp; port</title>\
                <style>p { color: red }</style><script>var a = 'if a < b then this is not text';</script></head>\
                <body><nav><p>Read all of our other stories</p></nav><!-- a comment that says nothing at all -->\
                <h1>Bridge</h1><p>The <b>har</b>bour bridge\ncollapsed on Monday.</p>"
        .to_owned()
        + &"<p>Nobody was hurt when it fell.</p>".repeat(10);
    assert_eq!(
        found("text/html", &page, 3),
        [
            "Bridge collapses in the harbour & port",
            "The harbour bridge collapsed on Monday.",
            "Nobody was hurt when it fell.",
        ]
    );
    // ASP.NET pages are one form.
    let form = "<form id=f><select><option>Choose one of the countries</option></select>".to_owned()
        + &"<p>The harbour bridge collapsed on Monday.</p>".repeat(10)
        + "</form>";
    assert_eq!(found("text/html", &form, 3), ["The harbour bridge collapsed on Monday."]);
    let vtt = "WEBVTT\n\nNOTE made by a machine\n\n1\n00:00.000 --> 00:02.000 align:start\n<v Ann>The harbour bridge\n\n\
               00:02.000 --> 00:04.000\ncollapsed on Monday.\n";
    assert_eq!(found("text/vtt", vtt, 3), ["The harbour bridge collapsed on Monday."]);
}

#[test]
fn a_deeply_nested_page_is_read_and_non_text_is_not() {
    let deep = "<div>".repeat(200_000) + "The harbour bridge collapsed on Monday.";
    assert_eq!(found("text/html", &deep, 3), ["The harbour bridge collapsed on Monday."]);
    assert_eq!(paragraphs("image/png", b"x"), None);
    assert_eq!(paragraphs("text/plain", b"a\0b"), None);
    assert!(found("text/plain", " 12:30 -- \n\n 99 ", 3).is_empty());
}

// ---------- input ----------

#[test]
fn input_takes_exactly_one_subject() {
    let sha = "a".repeat(64);
    let stored = input(json!({"evidence_sha256": sha.to_uppercase(), "query": "", "language": null}));
    let dump = stored.dump().unwrap();
    assert_eq!(dump["evidence_sha256"], json!(sha));
    assert_eq!((&dump["query"], &dump["max_results"]), (&Value::Null, &json!(10)));
    assert_eq!(FactCheckInput::validate(&dump).unwrap(), stored); // a stored input runs again
    let site = input(json!({"query": " a  claim ", "publisher_site": "FullFact.org", "max_results": "5"}));
    assert_eq!(site.publisher_site.as_deref(), Some("fullfact.org"));
    assert_eq!((site.dump().unwrap()["query"].clone(), site.max_results), (json!("a claim"), 5));
    for bad in [
        json!([]),
        json!({}),
        json!({"query": "  "}),
        json!({"query": "x", "evidence_sha256": sha}),
        json!({"query": "x".repeat(501)}),
        json!({"query": 5}),
        json!({"evidence_sha256": "abc"}),
        json!({"image_url": "ftp://a.example/x.jpg"}),
        json!({"image_url": "http://postgres:5432/x.jpg"}),
        json!({"image_url": "https://a.example/x.jpg", "max_age_days": 3}),
        json!({"query": "x", "language": "english please"}),
        json!({"query": "x", "publisher_site": "not a site"}),
        json!({"query": "x", "max_results": 0}),
        json!({"query": "x", "max_results": 51}),
    ] {
        assert!(FactCheckInput::validate(&bad).is_err(), "{bad}");
    }
}

// ---------- runs ----------

#[tokio::test]
async fn mv010_a_claim_gives_web_results_with_publisher_and_rating() {
    let server = serve_pages().await;
    let ctx = context(&server);
    let raw = json!({"query": "harbour bridge collapsed", "language": "en", "publisher_site": "example.org",
        "max_age_days": 90});
    let summary = run(&ctx, raw).await.unwrap();

    assert_eq!(summary.message, "4 fact checks on 3 pages for 'harbour bridge collapsed'");
    assert_eq!((summary.results, summary.evidence), (4, 2));
    let requests = server.requests();
    assert_eq!((requests.len(), ctx.tokens()), (2, 2));
    assert!(
        requests[0].target.starts_with(&format!("{ENDPOINT}/claims:search?query=harbour+bridge+collapsed&"))
    );
    assert_eq!(sent(&server, "languageCode"), ["en", "en"]);
    assert_eq!(sent(&server, "reviewPublisherSiteFilter"), ["example.org", "example.org"]);
    assert_eq!(sent(&server, "maxAgeDays"), ["90", "90"]);

    let results = ctx.results();
    let ranks: Vec<i64> = results.iter().map(|r| r["rank"].as_i64().unwrap()).collect();
    assert_eq!(ranks, [1, 2, 3, 4]);
    let captures = ctx.captures();
    assert_eq!(ctx.blob(&captures[0].sha256).unwrap(), fixture("search_page_1.json"));
    assert_eq!(results[0]["evidence_sha256"], json!(captures[0].sha256));
    assert_eq!(results[3]["evidence_sha256"], json!(captures[1].sha256));

    // One entity per article, though one article checks two claims.
    let entities = ctx.entities();
    assert_eq!(entities.len(), 3);
    assert!(ctx.emits().iter().all(|e| e.schema == "HdWebResult"));
    let first = &ctx.emits()[0].props;
    let value = |prop: &str| first.get(prop).to_vec();
    assert_eq!(value("publisher"), ["Example Checks"]);
    assert_eq!(value("domain"), ["example.org"]);
    assert_eq!(
        value("summary"),
        ["Example Checks on \"The harbour bridge collapsed on Monday\" (claimed by Viral posts): False"]
    );
}

#[tokio::test]
async fn nfr008_the_key_goes_in_a_header_and_nowhere_else() {
    let server = serve_pages().await;
    let ctx = context(&server);
    run(&ctx, json!({"query": "harbour bridge"})).await.unwrap();
    for request in server.requests() {
        assert_eq!(request.header("x-goog-api-key"), Some(KEY));
        assert!(!request.target.contains(KEY));
    }
    for capture in ctx.captures() {
        assert!(!capture.options.source_url.unwrap().contains(KEY));
    }
    assert!(!format!("{:?}{:?}", ctx.results(), ctx.log_lines()).contains(KEY));
}

#[tokio::test]
async fn max_results_stops_the_search() {
    let server = serve_pages().await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"query": "harbour bridge", "max_results": 2})).await.unwrap();
    assert_eq!((summary.results, server.requests().len()), (2, 1));
    assert_eq!(sent(&server, "pageSize"), ["2"]);
}

#[tokio::test]
async fn mv010_an_image_is_searched_by_its_address() {
    let server = serve(Reply::ok(fixture("image_search.json"))).await;
    let ctx = context(&server);
    let url = "https://img.example.org/bridge.jpg?w=1&h=2";
    let summary = run(&ctx, json!({"image_url": url})).await.unwrap();
    assert_eq!(summary.message, "1 fact check on 1 page for the image");
    assert!(server.requests()[0].target.contains("/claims:imageSearch?"));
    assert_eq!(sent(&server, "imageUri"), [url]);
    assert_eq!(
        (&ctx.results()[0]["rating"], &ctx.results()[0]["query"]),
        (&json!("Miscaptioned"), &json!(url))
    );
}

#[tokio::test]
async fn mv010_text_evidence_is_searched_by_its_passages_and_repeats_are_dropped() {
    let server = serve(Reply::ok(fixture("search_page_2.json"))).await;
    let ctx = context(&server);
    let dir = tempfile::tempdir().unwrap();
    let body =
        "The harbour bridge collapsed on Monday. ".to_owned() + &"Nobody was hurt when it fell. ".repeat(10);
    let sha = add_text(&ctx, &dir, "text/plain", &body);
    let summary = run(&ctx, json!({"evidence_sha256": sha})).await.unwrap();
    assert_eq!(
        sent(&server, "query"),
        ["The harbour bridge collapsed on Monday.", "Nobody was hurt when it fell."]
    );
    assert_eq!(summary.message, "1 fact check on 1 page for 2 passages of the text");
    assert_eq!((summary.results, summary.evidence), (1, 2));
    assert_eq!(ctx.results()[0]["source_sha256"], json!(sha));
}

#[tokio::test]
async fn a_failed_search_gives_no_result_twice_when_the_run_is_retried() {
    let body =
        "The harbour bridge collapsed on Monday. ".to_owned() + &"Nobody was hurt when it fell. ".repeat(10);
    // The second passage's search fails: a retried error leaves the results to the next attempt, any
    // other keeps what the first passage found.
    for (status, results) in [(503, 0), (429, 0), (400, 1)] {
        let server = ScriptedServer::start(move |req| {
            if req.query_pairs().iter().any(|(k, v)| k == "query" && v.starts_with("Nobody")) {
                Reply::status(status)
            } else {
                Reply::ok(fixture("search_page_2.json"))
            }
        })
        .await
        .unwrap();
        let ctx = context(&server);
        let dir = tempfile::tempdir().unwrap();
        let sha = add_text(&ctx, &dir, "text/plain", &body);
        let err = run(&ctx, json!({"evidence_sha256": sha})).await.unwrap_err();
        assert_eq!(err.retryable(), results == 0, "{status}");
        assert_eq!((ctx.results().len(), ctx.emits().len()), (results, results), "{status}");
    }
}

#[tokio::test]
async fn evidence_without_text_is_refused_before_anything_is_sent() {
    let server = serve_pages().await;
    let ctx = context(&server);
    let dir = tempfile::tempdir().unwrap();
    let image = add_text(&ctx, &dir, "image/png", "not text");
    for sha in [image, "b".repeat(64)] {
        let err = run(&ctx, json!({"evidence_sha256": sha})).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::InvalidInput, "{}", err.message);
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn nothing_found_is_not_an_error() {
    let server = serve(Reply::ok("{}")).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"query": "nobody claimed this"})).await.unwrap();
    assert_eq!(summary.message, "0 fact checks on 0 pages for 'nobody claimed this'");
    assert_eq!((summary.evidence, ctx.emits().len()), (1, 0));
}

#[tokio::test]
async fn refusals_are_typed_errors() {
    let bad_query = br#"{"error": {"code": 400, "message": "Request contains an invalid argument."}}"#;
    for (status, body, class) in [
        (400, fixture("2026-12-22_bad_key.json"), ErrorClass::NotConfigured),
        (400, bad_query.to_vec(), ErrorClass::InvalidInput),
        (403, fixture("2026-12-22_no_key.json"), ErrorClass::NotConfigured),
        (404, Vec::new(), ErrorClass::ParseError),
        (429, Vec::new(), ErrorClass::RateLimited),
        (503, Vec::new(), ErrorClass::SourceUnavailable),
    ] {
        let server = serve(Reply::status(status).body(body)).await;
        let ctx = context(&server);
        let err = run(&ctx, json!({"query": "a claim"})).await.unwrap_err();
        assert_eq!(err.class, class, "{status}: {}", err.message);
        assert!(!err.message.contains(KEY) && ctx.captures().is_empty(), "{status}");
    }
}

#[tokio::test]
async fn an_answer_that_does_not_parse_is_kept_as_evidence() {
    let server = serve(Reply::ok("<html>")).await;
    let ctx = context(&server);
    let err = run(&ctx, json!({"query": "a claim"})).await.unwrap_err();
    assert_eq!((err.class, ctx.captures().len()), (ErrorClass::ParseError, 1));
}

#[tokio::test]
async fn a_cancelled_run_sends_nothing() {
    let server = serve_pages().await;
    let ctx = context(&server);
    ctx.cancelled.set();
    assert!(heimdall_adapter_sdk::is_cancelled(&run(&ctx, json!({"query": "a claim"})).await.unwrap_err()));
    assert!(server.requests().is_empty());
}

// ---------- manifest ----------

#[test]
fn the_adapter_is_off_without_a_key_noisy_and_a_pivot_from_text() {
    let registry =
        |environ: &[(String, String)]| Registry::new(vec![std::sync::Arc::new(adapter())], environ).unwrap();
    let name = "HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY".to_owned();
    assert_eq!(registry(&[]).get("fact_google").unwrap().missing_requirements, std::slice::from_ref(&name));
    let set = registry(&[(name, KEY.to_owned())]);
    let set = set.get("fact_google").unwrap();
    assert!(set.missing_requirements.is_empty());
    assert_eq!(set.config["api_key"], json!(KEY)); // where the run reads it
    assert!(adapter().noisy(&input(json!({"query": "x"}))));
    let meta = adapter().meta().clone();
    assert_eq!(meta.pivot.get("Text").map(String::as_str), Some("evidence_sha256"));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("`fact_google`")).unwrap();
    assert!(row.contains("1 request / s, burst 3"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (1.0, 1.0, 3));
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries factchecktools.googleapis.com with HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY"]
async fn canary_a_well_known_false_claim_has_fact_checks() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert(
        "api_key".to_owned(),
        json!(std::env::var("HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY").unwrap()),
    );
    let ctx = ctx.with_config(config).with_http(client.clone(), client);
    let summary = run(&ctx, json!({"query": "5G causes coronavirus", "language": "en"})).await.unwrap();
    assert!(summary.results > 0, "{}", summary.message);
    let hit = &ctx.results()[0];
    assert!(hit["publisher"].is_string() && hit["rating"].is_string(), "{hit}");
}
