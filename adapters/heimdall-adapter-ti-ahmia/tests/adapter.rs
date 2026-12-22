//! `ti_ahmia` (TI-004): parsing, inputs, and runs against scripted engines. The scripted server
//! stands in for the Tor proxy, so it sees each request with its full address.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, ErrorClass, ResolvedRoute, RunSummary, is_cancelled,
};
use heimdall_adapter_ti_ahmia::parse::{form_fields, parse_results};
use heimdall_adapter_ti_ahmia::{OnionSearchInput, adapter};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const AHMIA: &str = "juhanurmihxlp77nkq76byazcldy2hlmovfu2epvl5ankdibsot4csyd.onion";
const MARKET: &str = "market2market2market2market2market2market2market2marketd.onion";
const FORUM: &str = "forum3xforum3xforum3xforum3xforum3xforum3xforum3xforum3d.onion";
const MIRROR: &str = "mirror4mirror4mirror4mirror4mirror4mirror4mirror4mirrord.onion";

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn input(raw: Value) -> OnionSearchInput {
    OnionSearchInput::validate(&raw).unwrap()
}

fn tor() -> ResolvedRoute {
    ResolvedRoute::new("tor", Some("socks5h://tor:9050"))
}

fn context(server: &ScriptedServer, other_engines: &str) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("other_engines".to_owned(), json!(other_engines));
    ctx.with_config(config).with_route(tor()).with_proxy_http(&server.url())
}

/// Ahmia as it behaves: a search without the start page's hidden field goes back to the start page.
fn ahmia(request: &SeenRequest, results: &str) -> Reply {
    let sent = |name: &str| request.query_pairs().iter().any(|(k, v)| k == name && !v.is_empty());
    if !request.target.contains("/search/") {
        Reply::ok(fixture("start.html"))
    } else if sent("q") && request.query_pairs().contains(&("a1b2c3".to_owned(), "d4e&5f6".to_owned())) {
        Reply::ok(fixture(results))
    } else {
        Reply::status(302).header("location", "/")
    }
}

async fn serve(answer: impl Fn(&SeenRequest) -> Reply + Send + Sync + 'static) -> ScriptedServer {
    ScriptedServer::start(answer).await.unwrap()
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(raw)).await
}

// ---------- parse ----------

#[test]
fn ti004_the_hidden_fields_of_the_search_form_are_read() {
    assert_eq!(form_fields(&fixture("start.html")), Some(vec![("a1b2c3".to_owned(), "d4e&5f6".to_owned())]));
    assert_eq!(form_fields("<form action=/search/><input name=q></form>"), Some(Vec::new()));
    assert_eq!(form_fields("<form><input name=q><input type=HIDDEN name=t>").unwrap().len(), 1);
    for other in ["", "<form><input name=email></form>", "<input name=q>"] {
        assert_eq!(form_fields(other), None, "{other}");
    }
}

#[test]
fn ti004_ahmias_results_give_a_page_and_its_onion_service_each() {
    let hits = parse_results(&fixture("results.html"), "ahmia", Some(AHMIA), 50);
    let brief: Vec<_> = hits
        .iter()
        .map(|h| (h.rank, h.canonical_url.as_str(), h.onion_address.as_str(), h.title.as_deref()))
        .collect();
    let thread = format!("http://www.{FORUM}/thread?id=7&page=2");
    assert_eq!(
        brief,
        [
            (1, format!("http://{MARKET}/").as_str(), MARKET, Some("Harbour Ledger & Co")),
            (2, thread.as_str(), FORUM, Some("Re: the ledger")),
            (3, format!("http://{FORUM}/").as_str(), FORUM, None),
        ]
    );
    assert_eq!(hits[0].description.as_deref(), Some("A ledger of the harbour, page one."));
    assert_eq!(hits[0].last_seen.as_deref(), Some("2026-12-19 10:11:12"));
    assert_eq!(
        (hits[2].description.as_deref(), hits[2].last_seen.as_deref()),
        (None, Some("2026-11-30 00:00:00"))
    );
}

#[test]
fn ti004_ahmias_recorded_pages_are_read() {
    let field = |name: &str, value: &str| Some(vec![(name.to_owned(), value.to_owned())]);
    assert_eq!(form_fields(&fixture("recorded_start.html")), field("865f6c", "3efe4e"));
    let hits = parse_results(&fixture("recorded_results.html"), "ahmia", Some(AHMIA), 50);
    let titles: Vec<_> = hits.iter().map(|h| h.title.as_deref().unwrap()).collect();
    assert_eq!(
        titles,
        [
            "Debian mirror hierarchy",
            "Index of /sf-download-mirror/Debian/",
            "Index of /sf-download-mirror/Debian/",
            "Unnecessarily complicating your Debian mirror setup for fun and frustration - DebConf 23",
            "Index of /debian Debian Archive",
            "Running Debian on a Smartphone - Debian Reunion Hamburg 2023",
        ]
    );
    let service = "2s4yqjx5ul6okpp3f2gaunr2syex5jgbfpfvhxxbbjwnrsvbk5v3qbid.onion";
    assert_eq!(hits[4].onion_address, service);
    // Ahmia doesn't encode the address it links to, whose second parameter is its own.
    assert_eq!(hits[4].url, format!("http://{service}/debian/?C=N&O=D"));
    assert_eq!(hits[4].last_seen.as_deref(), Some("Dec. 1, 2026, 11 a.m."));
    // "No description provided" and "None" are no descriptions.
    let described: Vec<_> = hits.iter().filter_map(|h| h.description.as_deref()).collect();
    assert_eq!(described, ["Debian Reunion Hamburg 2023"]);
    assert!(parse_results(&fixture("recorded_no_results.html"), "ahmia", Some(AHMIA), 50).is_empty());
}

#[test]
fn ti004_the_address_ahmia_links_to_is_taken_as_it_is() {
    let read = |href: &str| {
        let hits = parse_results(&format!("<a href=\"{href}\">x</a>"), "ahmia", Some(AHMIA), 50);
        hits.into_iter().map(|h| h.url).collect::<Vec<_>>()
    };
    let page = format!("http://{MARKET}/a%20b?x=1%262&y=2");
    let link = |term: &str| format!("/search/redirect?search_term={term}&redirect_url={page}");
    assert_eq!(read(&link("ledger")), [page.as_str()]);
    // An address among the search terms isn't the page.
    assert_eq!(read(&link(&format!("http://{FORUM}/"))), [page.as_str()]);
}

#[test]
fn ti004_another_engines_page_is_read_by_its_onion_links() {
    let hits = parse_results(&fixture("other_engine.html"), "one", None, 50);
    let brief: Vec<_> = hits.iter().map(|h| (h.onion_address.as_str(), h.title.as_deref())).collect();
    // The picture and the title link to one page; an address in a page's own link isn't a result.
    assert_eq!(brief, [(MARKET, Some("Ledger mirror")), (MIRROR, Some("Copy of the harbour ledger"))]);
    assert_eq!(parse_results(&fixture("other_engine.html"), "one", None, 1).len(), 1);
    assert_eq!(parse_results(&fixture("other_engine.html"), "one", Some(MARKET), 50).len(), 1);
}

#[test]
fn a_hostile_page_costs_no_more_than_its_size() {
    let link = format!("<a href='http://{MARKET}/'>x</a>");
    let deep = "<div>".repeat(200_000) + &link;
    assert_eq!(parse_results(&deep, "one", None, 50).len(), 1);
    for open in ["<a ", "<a href=\"", "<!--", "<script>", "</", "<p>", "<form>", "<"] {
        parse_results(&open.repeat(500_000), "one", None, 50);
        form_fields(&open.repeat(500_000));
    }
    let long = format!("<a href='http://{MARKET}/'>{}</a><p>{}</p>", "é".repeat(5000), "ü ".repeat(5000));
    let hit = &parse_results(&long, "one", None, 50)[0];
    assert_eq!(hit.title.as_ref().unwrap().chars().count(), 300);
    assert!(hit.description.as_ref().unwrap().chars().count() <= 1000);
    let endless = format!("<a href='http://{MARKET}/{}'>x</a>", "a".repeat(3000));
    assert!(parse_results(&endless, "one", None, 50).is_empty());
}

// ---------- input ----------

#[test]
fn input_is_search_terms_and_a_limit() {
    let read = input(json!({"query": " harbour \n ledger ", "max_results": "5"}));
    assert_eq!((read.query.as_str(), read.max_results), ("harbour ledger", 5));
    assert_eq!(OnionSearchInput::validate(&read.dump().unwrap()).unwrap(), read); // a stored input runs again
    assert_eq!(input(json!({"query": "x", "max_results": null})).max_results, 50);
    for bad in [
        json!("x"),
        json!({}),
        json!({"query": " "}),
        json!({"query": 5}),
        json!({"query": "x".repeat(201)}),
        json!({"query": "x", "max_results": 0}),
        json!({"query": "x", "max_results": 201}),
    ] {
        assert!(OnionSearchInput::validate(&bad).is_err(), "{bad}");
    }
}

// ---------- runs ----------

#[tokio::test]
async fn ti004_a_search_gives_pages_and_onion_services_citing_the_captured_answer() {
    let server = serve(|r| ahmia(r, "results.html")).await;
    let ctx = context(&server, "");
    let summary = run(&ctx, json!({"query": "harbour ledger"})).await.unwrap();

    assert_eq!(summary.message, "3 pages on 2 onion services for 'harbour ledger'");
    assert_eq!((summary.results, summary.evidence, ctx.tokens()), (3, 1, 2));
    let targets = server.targets();
    assert_eq!(targets[0], format!("http://{AHMIA}/"));
    assert_eq!(targets[1], format!("http://{AHMIA}/search/?q=harbour+ledger&a1b2c3=d4e%265f6"));

    let captures = ctx.captures();
    assert_eq!(ctx.blob(&captures[0].sha256).unwrap(), fixture("results.html").into_bytes());
    let results = ctx.results();
    assert_eq!(results.len(), 3);
    for hit in &results {
        assert_eq!(hit["evidence_sha256"], json!(captures[0].sha256));
        assert_eq!((&hit["engine"], &hit["query"]), (&json!("ahmia"), &json!("harbour ledger")));
    }

    let emits = ctx.emits();
    let of = |schema: &str| emits.iter().filter(|e| e.schema == schema).count();
    assert_eq!((of("HdWebResult"), of("HdOnionService")), (3, 3));
    assert_eq!(ctx.entities().len(), 5); // three pages on two services
    let service = &emits[0].props;
    assert_eq!(service.get("onionAddress").to_vec(), [MARKET]);
    assert_eq!(service.get("sourceUrl").to_vec(), [format!("http://{MARKET}/")]);
    let page = &emits[1].props;
    assert_eq!(page.get("domain").to_vec(), [MARKET]);
    assert_eq!(page.get("summary").to_vec(), ["A ledger of the harbour, page one."]);
}

#[tokio::test]
async fn ti004_no_route_but_tor_is_used() {
    let server = serve(|r| ahmia(r, "results.html")).await;
    for route in [
        ResolvedRoute::new("direct", None),
        ResolvedRoute::new("vpn", Some("http://gluetun:8888")),
        ResolvedRoute::new("tor", None),
        ResolvedRoute::new("tor", Some("http://gluetun:8888")),
    ] {
        let ctx = context(&server, "").with_route(route);
        let err = run(&ctx, json!({"query": "harbour"})).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured, "{}", err.message);
    }
    assert!(server.requests().is_empty());
    assert_eq!(adapter().meta().egress.default_route, "tor");
    assert!(adapter().noisy(&input(json!({"query": "harbour"}))));
}

#[tokio::test]
async fn ti004_tor_going_down_ends_the_run_with_nothing_kept() {
    let server = serve(|_| Reply::drop_connection()).await;
    let ctx = context(&server, "");
    let err = run(&ctx, json!({"query": "harbour"})).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable, "{}", err.message);
    assert!(ctx.results().is_empty() && ctx.emits().is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn an_empty_answer_is_a_result_and_a_changed_site_is_an_error() {
    let server = serve(|r| ahmia(r, "recorded_no_results.html")).await;
    let ctx = context(&server, "");
    let summary = run(&ctx, json!({"query": "zzzz"})).await.unwrap();
    assert_eq!((summary.message.as_str(), summary.evidence), ("0 pages on 0 onion services for 'zzzz'", 1));

    let changed = serve(|_| Reply::ok("<h1>Moved</h1>")).await;
    let err = run(&context(&changed, ""), json!({"query": "x"})).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::ParseError);
    let refused = serve(|r| {
        if r.target.contains("/search/") {
            Reply::status(302).header("location", "/")
        } else {
            Reply::ok(fixture("start.html"))
        }
    })
    .await;
    let err = run(&context(&refused, ""), json!({"query": "x"})).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert_eq!(refused.requests().len(), 2); // the redirect isn't followed
}

#[tokio::test]
async fn ti004_other_engines_are_asked_too_and_one_failing_costs_only_its_results() {
    let server = serve(|r| {
        if r.target.starts_with(&format!("http://{FORUM}/")) {
            Reply::ok(fixture("other_engine.html"))
        } else {
            Reply::status(503)
        }
    })
    .await;
    let ctx = context(&server, &format!("one=http://{FORUM}/find?s={{query}}&n=9"));
    let summary = run(&ctx, json!({"query": "a&b c"})).await.unwrap();
    assert_eq!(server.targets()[1], format!("http://{FORUM}/find?s=a%26b+c&n=9"));
    assert_eq!(summary.message, "2 pages on 2 onion services for 'a&b c'; no answer from ahmia: HTTP 503");
    assert_eq!(ctx.results()[0]["engine"], json!("one"));

    // None answered: the run fails as one that can be retried.
    let down = serve(|_| Reply::status(503)).await;
    let ctx = context(&down, &format!("one=http://{FORUM}/find?s={{query}}"));
    let err = run(&ctx, json!({"query": "x"})).await.unwrap_err();
    assert_eq!((err.class, down.requests().len()), (ErrorClass::SourceUnavailable, 2));
}

#[tokio::test]
async fn bad_engine_settings_are_named_before_anything_is_sent() {
    let server = serve(|r| ahmia(r, "results.html")).await;
    for bad in [
        "http://a.onion/?q={query}",
        "one=http://a.onion/",
        "One=http://a.onion/?q={query}",
        "ahmia=http://a.onion/?q={query}",
        "one=http://a.onion/?q={query} one=http://b.onion/?q={query}",
    ] {
        let err = run(&context(&server, bad), json!({"query": "x"})).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured, "{bad}: {}", err.message);
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_cancelled_run_asks_nothing() {
    let server = serve(|r| ahmia(r, "results.html")).await;
    let ctx = context(&server, "");
    ctx.cancelled.set();
    assert!(is_cancelled(&run(&ctx, json!({"query": "x"})).await.unwrap_err()));
    assert!(server.requests().is_empty());
}

// ---------- live ----------

/// Ahmia over a real Tor: `HEIMDALL_ADAPTER__TI_AHMIA__TOR_PROXY=socks5h://127.0.0.1:9050`.
#[tokio::test]
#[ignore = "live: Ahmia's onion service over Tor; needs HEIMDALL_ADAPTER__TI_AHMIA__TOR_PROXY"]
async fn canary_ahmia_answers_over_tor() {
    let proxy = std::env::var("HEIMDALL_ADAPTER__TI_AHMIA__TOR_PROXY").unwrap();
    let ctx = FakeContext::new(&adapter())
        .with_route(ResolvedRoute::new("tor", Some(&proxy)))
        .with_proxy_http(&proxy);
    let summary = run(&ctx, json!({"query": "library"})).await.unwrap();
    assert!(summary.results > 0, "{}", summary.message);
    let hits = ctx.results();
    assert!(hits.iter().any(|h| h["title"].is_string()) && hits.iter().any(|h| h["last_seen"].is_string()));
}
