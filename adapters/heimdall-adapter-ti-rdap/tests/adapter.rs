//! The Python tests of `ti_rdap/test_adapter.py`, redone (04 §8, 08 §2): `parse` on the fixtures,
//! contract tests on the SDK's `FakeContext` with a scripted transport, and the live canary.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::time::Duration;

use heimdall_adapter_sdk::context::{CaptureData, LogLevel};
use heimdall_adapter_sdk::pyjson::{self, PyJson as Py};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass, RunSummary};
use heimdall_adapter_ti_rdap::testing::{Answer, ScriptedTransport};
use heimdall_adapter_ti_rdap::{
    Failure, ParseFailure, RdapDomain, RdapInput, TiRdap, adapter, base_urls, bootstrap_services,
    parse_domain,
};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const BOOTSTRAP: &str = "https://data.iana.org/rdap/dns.json";
const REGISTRY: &str = "https://rdap.verisign.com/com/v1/domain/example.com";
const REGISTRAR: &str = "https://rdap.registrar.example/domain/EXAMPLE.COM";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn load(name: &str) -> Py {
    pyjson::loads(&fixture(name)).unwrap()
}

fn routes() -> HashMap<String, Answer> {
    HashMap::from([
        (BOOTSTRAP.to_owned(), Answer::ok(fixture("bootstrap.json"))),
        (REGISTRY.to_owned(), Answer::ok(fixture("registry_example.com.json"))),
        (REGISTRAR.to_owned(), Answer::ok(fixture("registrar_example.com.json"))),
    ])
}

fn transport(routes: HashMap<String, Answer>) -> ScriptedTransport {
    ScriptedTransport::new(routes, Answer::with_body(404, fixture("not_found.json")))
}

fn input(domain: &str) -> RdapInput {
    RdapInput::new(domain).unwrap()
}

async fn run(
    rdap: &TiRdap,
    ctx: &FakeContext,
    t: &ScriptedTransport,
    domain: &str,
) -> Result<RunSummary, heimdall_adapter_sdk::AdapterError> {
    rdap.run_with(ctx, t, input(domain)).await
}

fn ctx() -> FakeContext {
    FakeContext::new(&adapter())
}

fn config_with(key: &str, value: Value) -> Map<String, Value> {
    let mut config = ctx().config;
    config.insert(key.to_owned(), value);
    config
}

fn of_schema(ctx: &FakeContext, schema: &str) -> Vec<heimdall_adapter_sdk::testing::EmittedEntity> {
    ctx.entities().into_values().filter(|e| e.schema == schema).collect()
}

// ---------- parse ----------

#[test]
fn ti001_bootstrap_picks_the_longest_suffix_and_https_first() {
    let services = bootstrap_services(&load("bootstrap.json")).unwrap();
    assert_eq!(base_urls(&services, "www.example.com"), ["https://rdap.verisign.com/com/v1/"]);
    assert_eq!(base_urls(&services, "example.org")[0], "https://rdap.publicinterestregistry.org/rdap/");
    assert!(base_urls(&services, "example.de").is_empty());
    assert!(bootstrap_services(&pyjson::loads(br#"{"services": "nope"}"#).unwrap()).is_err());
}

#[test]
fn ti001_parse_a_thin_registry_record() {
    let record = parse_domain(&load("registry_example.com.json"), REGISTRY).unwrap();
    assert_eq!(record.ldh_name, "example.com");
    assert_eq!(record.registered_at.as_deref(), Some("1995-08-14T04:00:00Z"));
    assert_eq!(record.expires_at.as_deref(), Some("2027-08-13T04:00:00Z"));
    assert_eq!(record.changed_at.as_deref(), Some("2026-08-14T07:01:34Z"));
    assert_eq!(record.nameservers, ["a.iana-servers.net", "b.iana-servers.net"]);
    assert_eq!(record.dnssec, Some(true));
    assert_eq!(record.registrar.as_deref(), Some("Example Registrar, Inc."));
    assert_eq!(record.registrar_iana_id.as_deref(), Some("9999"));
    assert_eq!(record.abuse_email.as_deref(), Some("abuse@registrar.example"));
    assert_eq!(record.registrant, None);
    assert_eq!(record.registrar_url.as_deref(), Some(REGISTRAR));
    assert!(record.status.iter().any(|s| s == "client transfer prohibited"));
}

#[test]
fn ti001_parse_a_registrant_and_leave_out_redactions() {
    let record = parse_domain(&load("registrar_example.com.json"), REGISTRAR).unwrap();
    let registrant = record.registrant.unwrap();
    assert_eq!(registrant.org.as_deref(), Some("Example Holdings Ltd"));
    assert_eq!(registrant.email.as_deref(), Some("hostmaster@example.com"));
    assert_eq!(registrant.country.as_deref(), Some("GB"));
    assert_eq!(record.registrar_url, None, "only a self link");

    let redacted =
        parse_domain(&load("registry_redacted.example.org.json"), "https://rdap.example/x").unwrap();
    assert_eq!(redacted.registrant, None, "every value is a placeholder; the URL isn't an email");
}

#[test]
fn ti001_parse_refuses_errors_and_other_objects() {
    assert!(matches!(parse_domain(&load("not_found.json"), REGISTRY), Err(ParseFailure::Parse(_))));
    let bare = pyjson::loads(br#"{"objectClassName": "domain"}"#).unwrap();
    assert!(matches!(parse_domain(&bare, REGISTRY), Err(ParseFailure::Parse(_))));
}

// ---------- contract ----------

#[tokio::test]
async fn ti001_registration_reaches_the_graph_from_registry_and_registrar() {
    let (rdap, ctx, t) = (adapter(), ctx(), transport(routes()));
    let summary = run(&rdap, &ctx, &t, "WWW.Example.com").await.unwrap();

    assert_eq!(t.seen(), [BOOTSTRAP, REGISTRY, REGISTRAR], "the registrable domain, not the host");
    assert_eq!((summary.results, summary.evidence), (2, 2));
    assert_eq!(summary.message, "example.com: registered 1995-08-14");
    let captures = ctx.captures();
    let urls: Vec<_> = captures.iter().map(|c| c.options.source_url.clone().unwrap()).collect();
    assert_eq!(urls, [REGISTRY, REGISTRAR]);
    assert!(captures.iter().all(|c| matches!(c.data, CaptureData::Bytes(_))));
    let results: Vec<RdapDomain> =
        ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
    assert_eq!(results.len(), 2);

    let [domain] = of_schema(&ctx, "HdDomain").try_into().unwrap();
    assert_eq!(domain.props["name"], ["example.com"]);
    assert_eq!(domain.props["registrar"], ["Example Registrar, Inc."]);
    assert_eq!(domain.props["nameservers"], ["a.iana-servers.net", "b.iana-servers.net"]);
    assert!(domain.props["createdAt"][0].starts_with("1995-08-14"));
    assert!(domain.props["expiresAt"][0].starts_with("2027-08-13"));

    let [holder] = of_schema(&ctx, "Organization").try_into().unwrap();
    assert_eq!(holder.props["name"], ["Example Holdings Ltd"]);
    assert_eq!(holder.props["email"], ["hostmaster@example.com"]);
    assert_eq!(holder.props["country"], ["gb"]);
    let [link] = of_schema(&ctx, "UnknownLink").try_into().unwrap();
    assert_eq!(link.props["subject"], [holder.id.as_str()]);
    assert_eq!(link.props["object"], [domain.id.as_str()]);
    assert_eq!(link.props["role"], ["registrant"]);

    let (registry_sha, registrar_sha) = (captures[0].sha256.clone(), captures[1].sha256.clone());
    let cited: Vec<(String, String)> = ctx
        .emits()
        .iter()
        .map(|e| (e.schema.clone(), e.options.evidence.as_ref().unwrap().sha256.as_str().to_owned()))
        .collect();
    assert!(cited.contains(&("HdDomain".to_owned(), registry_sha)));
    assert!(cited.contains(&("HdDomain".to_owned(), registrar_sha.clone())));
    assert!(
        cited.contains(&("Organization".to_owned(), registrar_sha)),
        "the registrant cites the registrar's answer"
    );
}

#[tokio::test]
async fn ti001_the_bootstrap_file_is_kept_between_runs() {
    let (rdap, t) = (adapter(), transport(routes()));
    run(&rdap, &ctx(), &t, "example.com").await.unwrap();
    run(&rdap, &ctx(), &t, "example.com").await.unwrap();
    assert_eq!(t.seen().iter().filter(|u| *u == BOOTSTRAP).count(), 1);
}

#[tokio::test]
async fn ti001_registrar_failure_keeps_the_registry_record() {
    let mut r = routes();
    r.insert(REGISTRAR.to_owned(), Answer::status(503));
    let (ctx, t) = (ctx(), transport(r));
    let summary = run(&adapter(), &ctx, &t, "example.com").await.unwrap();
    assert_eq!(summary.results, 1);
    assert!(summary.message.ends_with("the registrar's record could not be read"));
    assert!(of_schema(&ctx, "Organization").is_empty());
    let warned = ctx.log_lines();
    assert_eq!(warned[0].0, LogLevel::Warning);
    assert_eq!(warned[0].1, "rdap.registrar_failed");
    assert_eq!(warned[0].2[0], ("error".to_owned(), json!("SourceUnavailable")));
}

#[tokio::test]
async fn ti001_registrar_can_be_switched_off() {
    let ctx = ctx().with_config(config_with("follow_registrar", json!("false"))); // as an env override arrives
    let t = transport(routes());
    run(&adapter(), &ctx, &t, "example.com").await.unwrap();
    assert!(!t.seen().iter().any(|u| u == REGISTRAR));
}

#[tokio::test]
async fn ti001_redirects_are_followed_but_never_to_internal_hosts() {
    let mut r = routes();
    r.insert(REGISTRY.to_owned(), Answer::redirect(302, "/com/v1/domain/EXAMPLE.COM"));
    r.insert(
        "https://rdap.verisign.com/com/v1/domain/EXAMPLE.COM".to_owned(),
        Answer::ok(fixture("registry_example.com.json")),
    );
    r.insert(REGISTRAR.to_owned(), Answer::redirect(302, "http://redis:6379/"));
    let (ctx, t) = (ctx(), transport(r));
    let summary = run(&adapter(), &ctx, &t, "example.com").await.unwrap();
    assert_eq!(summary.results, 1);
    assert!(!t.seen().iter().any(|u| u.contains("redis")));
}

#[tokio::test]
async fn ti001_unknown_domains_and_tlds_end_quietly() {
    let (rdap, ctx) = (adapter(), ctx());
    let t = transport(HashMap::from([(BOOTSTRAP.to_owned(), Answer::ok(fixture("bootstrap.json")))]));
    let summary = run(&rdap, &ctx, &t, "unregistered.com").await.unwrap();
    assert_eq!(summary.message, "unregistered.com is not registered (the registry answered 404)");
    assert!(ctx.entities().is_empty() && ctx.captures().is_empty());
    let summary = run(&rdap, &ctx, &t, "example.de").await.unwrap();
    assert_eq!(summary.message, "no RDAP service for .de");
}

#[tokio::test]
async fn ti001_an_answer_for_another_domain_is_refused() {
    let mut r = routes();
    r.insert(REGISTRY.to_owned(), Answer::ok(fixture("registry_redacted.example.org.json")));
    let (ctx, t) = (ctx(), transport(r));
    let error = run(&adapter(), &ctx, &t, "example.com").await.unwrap_err();
    assert_eq!(error.class, ErrorClass::ParseError);
    assert!(error.message.contains("not example.com"), "{error}");
    assert_eq!(ctx.captures().len(), 1, "stored, but nothing stated from it");
    assert!(ctx.entities().is_empty());
}

#[tokio::test]
async fn ti001_private_suffixes_ask_about_the_icann_registered_domain() {
    let (rdap, ctx) = (adapter(), ctx());
    let t = transport(HashMap::from([(BOOTSTRAP.to_owned(), Answer::ok(fixture("bootstrap.json")))]));
    let summary = run(&rdap, &ctx, &t, "myapp.herokuapp.com").await.unwrap();
    assert_eq!(t.seen().last().unwrap(), "https://rdap.verisign.com/com/v1/domain/herokuapp.com");
    assert_eq!(summary.message, "herokuapp.com is not registered (the registry answered 404)");
    let summary = run(&rdap, &ctx, &t, "user.github.io").await.unwrap(); // a domain, not a suffix
    assert_eq!(summary.message, "no RDAP service for .io");
}

#[tokio::test]
async fn ti001_the_registrant_is_emitted_once_per_run() {
    let mut registry: Value = serde_json::from_slice(&fixture("registry_example.com.json")).unwrap();
    registry["entities"].as_array_mut().unwrap().push(json!({
        "objectClassName": "entity",
        "roles": ["registrant"],
        "vcardArray": ["vcard", [["version", {}, "text", "4.0"], ["org", {}, "text", "Old Holdings"]]],
    }));
    let mut r = routes();
    r.insert(REGISTRY.to_owned(), Answer::ok(serde_json::to_vec(&registry).unwrap()));
    let (ctx, t) = (ctx(), transport(r));
    run(&adapter(), &ctx, &t, "example.com").await.unwrap();
    let names: Vec<_> =
        of_schema(&ctx, "Organization").into_iter().map(|h| h.props["name"].clone()).collect();
    assert_eq!(names, [["Example Holdings Ltd"]], "the registrar's, once");
    let links: Vec<_> = ctx.emits().into_iter().filter(|e| e.schema == "UnknownLink").collect();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].options.evidence.as_ref().unwrap().sha256.as_str(), ctx.captures()[1].sha256);
}

#[tokio::test]
async fn ti001_oversized_answers_and_redirects_off_https_are_refused() {
    let mut r = routes();
    r.insert(REGISTRAR.to_owned(), Answer::redirect(302, "http://rdap.registrar.example/domain/x"));
    let t = transport(r);
    let summary = run(&adapter(), &ctx(), &t, "example.com").await.unwrap();
    assert_eq!(summary.results, 1);
    assert!(!t.seen().iter().any(|u| u.starts_with("http://")));

    let ctx = ctx().with_config(config_with("max_bytes", json!("1000")));
    let error = run(&adapter(), &ctx, &transport(routes()), "example.com").await.unwrap_err();
    assert_eq!(error.class, ErrorClass::ParseError);
    assert!(error.message.contains("bigger than 1000 bytes"), "{error}");
}

#[tokio::test]
async fn ti001_errors_are_typed() {
    async fn failing(answer: Answer) -> heimdall_adapter_sdk::AdapterError {
        let t = transport(HashMap::from([
            (BOOTSTRAP.to_owned(), Answer::ok(fixture("bootstrap.json"))),
            (REGISTRY.to_owned(), answer),
        ]));
        run(&adapter(), &ctx(), &t, "example.com").await.unwrap_err()
    }
    let limited = failing(Answer::limited(Some("60"))).await;
    assert_eq!(limited.class, ErrorClass::RateLimited);
    assert_eq!(limited.retry_after, Some(Duration::from_secs(60)));
    assert_eq!(failing(Answer::status(403)).await.class, ErrorClass::Blocked);
    assert_eq!(failing(Answer::status(500)).await.class, ErrorClass::SourceUnavailable);
    assert_eq!(failing(Answer::ok(b"<html>".to_vec())).await.class, ErrorClass::ParseError);
    let suffix = run(&adapter(), &ctx(), &transport(routes()), "co.uk").await.unwrap_err();
    assert_eq!(suffix.class, ErrorClass::InvalidInput);

    let t = transport(HashMap::from([(BOOTSTRAP.to_owned(), Answer::Fail(Failure::Http("ConnectError")))]));
    let down = run(&adapter(), &ctx(), &t, "example.com").await.unwrap_err();
    assert_eq!(
        (down.class, down.message.as_str()),
        (ErrorClass::SourceUnavailable, "RDAP data.iana.org: ConnectError")
    );
}

#[test]
fn ti001_pivots_from_a_domain() {
    let rdap = adapter();
    let meta = Adapter::meta(&rdap);
    assert_eq!(meta.pivot.get("HdDomain").map(String::as_str), Some("domain"));
    let errors = RdapInput::new("not a domain").unwrap_err();
    assert!(errors[0].msg.contains("not a domain"), "{errors:?}");
}

// ---------- canary ----------

/// The reference's canary builds its own client (`httpx.AsyncClient(timeout=20)`) and asks the real
/// IANA bootstrap and Verisign RDAP for example.com. It is ported as it is: this ignored test is the
/// one place in the crate that builds a client, and it never runs in CI.
#[tokio::test]
#[ignore = "live: asks the real IANA bootstrap and Verisign RDAP for example.com"]
async fn ti001_canary_live_rdap() {
    use heimdall_adapter_sdk::reqwest::{Client, redirect::Policy};
    #[allow(clippy::disallowed_methods)] // the reference's canary client, live test only
    let build = |policy| {
        Client::builder().no_proxy().timeout(Duration::from_secs(20)).redirect(policy).build().unwrap()
    };
    let ctx = FakeContext::new(&adapter()).with_http(build(Policy::limited(20)), build(Policy::none()));
    let summary = adapter().run(&ctx, input("example.com")).await.unwrap();
    assert!(summary.results >= 1);
    let record: RdapDomain = serde_json::from_value(ctx.results()[0].clone()).unwrap();
    assert!(record.registered_at.unwrap().starts_with("1995-08-14"));
}
