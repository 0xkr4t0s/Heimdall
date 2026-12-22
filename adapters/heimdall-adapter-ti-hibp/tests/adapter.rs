//! `ti_hibp` (TI-003): parsing, input, and runs against a scripted API.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use heimdall_adapter_ti_hibp::{BreachInput, ROLE, SOURCE, adapter, parse};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The real host over plain HTTP, so the scripted server can answer for it as the proxy.
const ENDPOINT: &str = "http://haveibeenpwned.com/api/v3";
const KEY: &str = "test-key-not-real";
const EMAIL: &str = "alice@example.com";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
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

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, BreachInput::validate(&raw).unwrap()).await
}

// ---------- parse ----------

#[test]
fn ti003_an_answer_gives_one_hit_per_breach_newest_first() {
    let (hits, unnamed) = parse::parse_breaches(&fixture("breaches.json"), EMAIL).unwrap();
    let names: Vec<&str> = hits.iter().map(|hit| hit.name.as_str()).collect();
    assert_eq!((names, unnamed), (vec!["MadeUpShop", "ExampleForum", "BigSpamList"], 0));
    let confidence: Vec<f64> = hits.iter().map(parse::BreachHit::confidence).collect();
    assert_eq!(confidence, [0.3, 1.0, 0.6]);
    let forum = &hits[1];
    assert_eq!(
        forum.description.as_deref(),
        Some(
            "In May 2019, the Example Forum suffered a data breach. Email addresses & password hashes were \"shared\"."
        )
    );
    assert_eq!((forum.accounts, forum.data_classes.len()), (Some(1_234_567), 3));
    assert_eq!((hits[2].domain.as_deref(), hits[2].spam_list), (None, true));
}

#[test]
fn ti003_recorded_answers_are_read_with_their_flags() {
    let read = |name: &str| {
        let (mut hits, unnamed) =
            parse::parse_breaches(&fixture(&format!("2026-12-22_{name}.json")), EMAIL).unwrap();
        assert_eq!((hits.len(), unnamed), (1, 0), "{name}");
        hits.remove(0)
    };
    let adobe = read("account_exists");
    assert_eq!((adobe.name.as_str(), adobe.domain.as_deref()), ("Adobe", Some("adobe.com")));
    assert_eq!((adobe.breach_date.as_deref(), adobe.accounts), (Some("2013-10-04"), Some(152_445_165)));
    assert_eq!((adobe.confidence(), adobe.data_classes.len()), (1.0, 4));
    let description = adobe.description.unwrap();
    assert!(description.contains("disclosed much about the passwords adding"), "{description}");

    let spam = read("spam_list");
    assert_eq!((spam.title.as_deref(), spam.spam_list, spam.domain), (Some("Onliner Spambot"), true, None));
    let stealer = read("stealer_log");
    assert!(stealer.stealer_log && !stealer.spam_list);
    let unverified = read("unverified");
    assert_eq!((unverified.name.as_str(), unverified.confidence()), ("AntiPublic", 0.6));

    let refusal = parse::parse_refusal(&fixture("2026-12-22_no_plan.json"));
    assert!(refusal.starts_with("Access denied due to invalid subscription key."), "{refusal}");
}

#[test]
fn a_broken_answer_is_an_error_and_odd_fields_are_left_out() {
    for raw in [&b"<html>"[..], b"{}", b"null", b""] {
        assert!(parse::parse_breaches(raw, EMAIL).is_err(), "{}", String::from_utf8_lossy(raw));
    }
    let raw = br#"[null, {"Title": "x"}, {"Name": " "},
        {"Name": "A", "PwnCount": -1, "DataClasses": "x", "BreachDate": 3, "Description": "1 < 2 <br/> &lt;b&gt;"}]"#;
    let (hits, unnamed) = parse::parse_breaches(raw, EMAIL).unwrap();
    assert_eq!((hits.len(), unnamed), (1, 3));
    let hit = &hits[0];
    assert_eq!((hit.accounts, hit.breach_date.as_deref(), hit.data_classes.len()), (None, None, 0));
    assert_eq!(hit.description.as_deref(), Some("1 < 2 <b>"));
    assert!(!hit.verified); // it doesn't say
}

// ---------- input ----------

#[test]
fn input_is_one_normalised_address() {
    let input = BreachInput::validate(&json!({"email": " Alice.B+x@Bücher.Example "})).unwrap();
    assert_eq!((input.email.as_str(), input.include_unverified), ("alice.b+x@xn--bcher-kva.example", true));
    assert_eq!(BreachInput::validate(&input.dump().unwrap()).unwrap(), input); // a stored input runs again
    for bad in [
        json!([]),
        json!({}),
        json!({"email": null}),
        json!({"email": 5}),
        json!({"email": ""}),
        json!({"email": "alice"}),
        json!({"email": "a b@example.com"}),
        json!({"email": "a/b?c@example.com"}), // the graph can't hold it
        json!({"email": EMAIL, "include_unverified": "perhaps"}),
    ] {
        assert!(BreachInput::validate(&bad).is_err(), "{bad}");
    }
}

// ---------- runs ----------

#[tokio::test]
async fn ti003_breaches_are_entities_linked_to_the_address() {
    let server = serve(Reply::ok(fixture("breaches.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"email": EMAIL})).await.unwrap();

    assert_eq!(summary.message, "alice@example.com is in 3 breaches, 2 of them unverified");
    assert_eq!((summary.results, summary.evidence, ctx.tokens()), (3, 1, 1));
    let captures = ctx.captures();
    assert_eq!(ctx.blob(&captures[0].sha256).unwrap(), fixture("breaches.json"));
    assert!(ctx.results().iter().all(|r| r["evidence_sha256"] == json!(captures[0].sha256)));

    let emits = ctx.emits();
    let schemata: Vec<&str> = emits.iter().map(|e| e.schema.as_str()).collect();
    assert_eq!(
        schemata,
        ["LegalEntity", "HdBreach", "UnknownLink", "HdBreach", "UnknownLink", "HdBreach", "UnknownLink"]
    );
    // The holder has the address alone: a name would end up on the person it merges with.
    let holder = &ctx.entities()[&emits[0].id];
    assert_eq!(holder.props.keys().collect::<Vec<_>>(), ["email"]);
    let forum = &emits[3];
    let value = |prop: &str| forum.props.get(prop).to_vec();
    assert_eq!((value("name"), value("alias")), (vec!["ExampleForum".into()], vec!["Example Forum".into()]));
    assert_eq!((value("source"), value("breachDate")), (vec![SOURCE.into()], vec!["2019-05-01".into()]));
    assert_eq!(value("dataClasses"), ["Email addresses", "Passwords", "Usernames"]);
    assert_eq!(value("sourceUrl"), ["https://haveibeenpwned.com/Breach/ExampleForum"]);
    for pair in emits[1..].chunks(2) {
        let link = &pair[1].props;
        assert_eq!(link.get("subject"), std::slice::from_ref(&emits[0].id));
        assert_eq!(link.get("object"), std::slice::from_ref(&pair[0].id));
        assert_eq!(link.get("role"), [ROLE]);
        assert_eq!(pair[0].options.confidence, pair[1].options.confidence);
    }
    let confidence: Vec<_> = emits[1..].iter().step_by(2).map(|e| e.options.confidence.unwrap()).collect();
    assert_eq!(confidence, [0.3, 1.0, 0.6]);
}

#[tokio::test]
async fn the_request_names_the_address_and_the_client_and_the_key_stays_in_its_header() {
    let server = serve(Reply::ok(fixture("breaches.json"))).await;
    let ctx = context(&server);
    run(&ctx, json!({"email": "a+b%c@example.com", "include_unverified": false})).await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].target,
        format!(
            "{ENDPOINT}/breachedaccount/a%2Bb%25c%40example.com?truncateResponse=false&includeUnverified=false"
        )
    );
    assert_eq!(requests[0].header("hibp-api-key"), Some(KEY));
    assert_eq!(requests[0].header("user-agent"), Some("Heimdall"));
    let kept = format!("{:?}{:?}{:?}{:?}", ctx.results(), ctx.log_lines(), ctx.captures(), ctx.emits());
    assert!(!kept.contains(KEY)); // NFR-008
}

#[tokio::test]
async fn an_address_in_no_breach_is_an_answer_not_an_error() {
    let server = serve(Reply::status(404)).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"email": EMAIL})).await.unwrap();
    assert!(summary.message.starts_with("alice@example.com is in no breach"), "{}", summary.message);
    assert_eq!((summary.results, summary.evidence), (0, 0));
    assert!(ctx.emits().is_empty() && ctx.captures().is_empty());

    let server = serve(Reply::ok("[]")).await;
    let ctx = context(&server);
    let summary = run(&ctx, json!({"email": EMAIL})).await.unwrap();
    assert_eq!((summary.results, ctx.emits().len()), (0, 0));
}

#[tokio::test]
async fn refusals_are_typed_errors() {
    let said = r#"{"statusCode": 401, "message": "Access denied due to invalid hibp-api-key."}"#;
    for (status, class) in [
        (400, ErrorClass::InvalidInput),
        (401, ErrorClass::NotConfigured),
        (403, ErrorClass::Blocked),
        (302, ErrorClass::ParseError),
        (429, ErrorClass::RateLimited),
        (503, ErrorClass::SourceUnavailable),
    ] {
        let server = serve(Reply::status(status).body(said).header("retry-after", "6")).await;
        let ctx = context(&server);
        let err = run(&ctx, json!({"email": EMAIL})).await.unwrap_err();
        assert_eq!(err.class, class, "{status}: {}", err.message);
        assert!(!err.message.contains(KEY) && ctx.captures().is_empty(), "{status}");
        assert_eq!(err.message.contains("Access denied"), matches!(status, 400 | 401), "{}", err.message);
        assert_eq!(err.retry_after.map(|d| d.as_secs()), (status == 429).then_some(6)); // NFR-005
    }
}

#[tokio::test]
async fn an_answer_that_does_not_parse_is_kept_as_evidence() {
    let server = serve(Reply::ok("<html>")).await;
    let ctx = context(&server);
    let err = run(&ctx, json!({"email": EMAIL})).await.unwrap_err();
    assert_eq!((err.class, ctx.captures().len()), (ErrorClass::ParseError, 1));
}

#[tokio::test]
async fn a_cancelled_run_or_one_without_a_key_sends_nothing() {
    let server = serve(Reply::ok("[]")).await;
    let ctx = context(&server);
    ctx.cancelled.set();
    assert!(heimdall_adapter_sdk::is_cancelled(&run(&ctx, json!({"email": EMAIL})).await.unwrap_err()));
    let ctx = context(&server);
    let mut config = ctx.config.clone();
    config.insert("api_key".to_owned(), json!(" "));
    let err = run(&ctx.with_config(config), json!({"email": EMAIL})).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert!(err.message.contains("HEIMDALL_ADAPTER__TI_HIBP__API_KEY"));
    assert!(server.requests().is_empty());
}

// ---------- manifest ----------

#[test]
fn the_adapter_is_off_without_a_key_and_a_pivot_from_an_address() {
    let registry =
        |environ: &[(String, String)]| Registry::new(vec![std::sync::Arc::new(adapter())], environ).unwrap();
    let name = "HEIMDALL_ADAPTER__TI_HIBP__API_KEY".to_owned();
    assert_eq!(registry(&[]).get("ti_hibp").unwrap().missing_requirements, std::slice::from_ref(&name));
    let set = registry(&[(name, KEY.to_owned())]);
    let set = set.get("ti_hibp").unwrap();
    assert!(set.missing_requirements.is_empty());
    assert_eq!(set.config["api_key"], json!(KEY)); // where the run reads it
    assert!(!adapter().noisy(&BreachInput::validate(&json!({"email": EMAIL})).unwrap()));
    let meta = adapter().meta().clone();
    assert_eq!(meta.pivot.get("EmailAddress").map(String::as_str), Some("email"));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("`ti_hibp`")).unwrap();
    assert!(row.contains("1 request / 7 s, burst 1"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (1.0, 7.0, 1));
}

// ---------- canary ----------

/// Have I Been Pwned's own test key and addresses, so this needs no plan and names nobody.
#[tokio::test]
#[ignore = "live: queries haveibeenpwned.com with its public test key"]
async fn canary_the_test_addresses_answer_as_documented() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("api_key".to_owned(), json!("00000000000000000000000000000000"));
    let ctx = ctx.with_config(config).with_http(client.clone(), client);
    let found = run(&ctx, json!({"email": "account-exists@hibp-integration-tests.com"})).await.unwrap();
    assert!(found.results > 0, "{}", found.message);
    let hit = &ctx.results()[0];
    assert!(hit["breach_date"].is_string() && hit["verified"] == json!(true), "{hit}");
    tokio::time::sleep(std::time::Duration::from_secs(7)).await;
    let none = run(&ctx, json!({"email": "opt-out@hibp-integration-tests.com"})).await.unwrap();
    assert_eq!(none.results, 0, "{}", none.message);
}
