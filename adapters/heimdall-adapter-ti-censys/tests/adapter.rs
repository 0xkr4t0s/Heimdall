//! `ti_censys` (TI-002): parsing, inputs, and runs against a scripted API.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use heimdall_adapter_ti_censys::{HostInput, adapter, parse};
use pretty_assertions::assert_eq;
use serde_json::json;

/// The real host over plain HTTP, so the scripted server can answer for it as the proxy.
const ENDPOINT: &str = "http://api.platform.censys.io/v3";
const TOKEN: &str = "test-token-not-real";
const IP: &str = "8.8.4.4";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn context(server: &ScriptedServer) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("endpoint".to_owned(), json!(ENDPOINT));
    config.insert("api_token".to_owned(), json!(TOKEN));
    ctx.with_config(config).with_proxy_http(&server.url())
}

async fn serve(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

async fn run(ctx: &FakeContext) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, HostInput { ip: IP.to_owned() }).await
}

#[test]
fn ti002_a_record_gives_services_programs_network_and_names() {
    let report = parse::parse_host(&fixture("host.json"), IP).unwrap();
    assert_eq!(report.asn.as_deref(), Some("AS64500"));
    assert_eq!(report.network.as_deref(), Some("Example Hosting Ltd"));
    assert_eq!(report.location.as_deref(), Some("Rotterdam, South Holland, Netherlands"));
    assert_eq!(report.operating_system.as_deref(), Some("debian_linux"));
    assert_eq!(report.names, ["mail.example.com", "harbour.example.com"]);
    assert_eq!(report.labels, ["REMOTE_ACCESS"]);
    let ports: Vec<u16> = report.services.iter().map(|s| s.port).collect();
    assert_eq!(ports, [22, 53, 443]);
    assert_eq!((&report.services[1].protocol, report.services[1].software.len()), (&None, 0));
    let web = &report.services[2];
    assert_eq!(web.software, ["nginx 1.24.0", "Example Shop"]);
    assert_eq!(web.certificate_sha256.as_deref(), Some("ab".repeat(32).as_str()));
}

#[test]
fn a_record_of_another_host_or_of_none_is_an_error_and_missing_parts_are_not() {
    for raw in [&b"<html>"[..], b"[]", b"{}", br#"{"result": {"resource": null}}"#] {
        assert!(parse::parse_host(raw, IP).is_err(), "{}", String::from_utf8_lossy(raw));
    }
    assert!(parse::parse_host(&fixture("host.json"), "8.8.8.8").is_err());
    let raw = json!({"result": {"resource": {"ip": IP, "services": [null, {"port": 70000}, {"port": 80}],
        "autonomous_system": {"asn": 0}, "location": "x", "dns": {"names": null}, "labels": null}}});
    let report = parse::parse_host(raw.to_string().as_bytes(), IP).unwrap();
    assert_eq!((report.services.len(), &report.asn, &report.location), (1, &None, &None));
}

#[test]
fn input_takes_a_public_address() {
    let stored = HostInput::validate(&json!({"ip": " 2606:2800:0220:1::1 "})).unwrap();
    assert_eq!(stored.ip, "2606:2800:220:1::1");
    assert_eq!(HostInput::validate(&stored.dump().unwrap()).unwrap(), stored);
    for bad in
        [json!([]), json!({}), json!({"ip": 5}), json!({"ip": "example.com"}), json!({"ip": "10.0.0.5"})]
    {
        assert!(HostInput::validate(&bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn ti002_a_lookup_gives_one_report_and_the_address_its_network_and_country() {
    let server = serve(Reply::ok(fixture("host.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx).await.unwrap();
    assert_eq!(summary.message, "8.8.4.4: 3 open services, network Example Hosting Ltd");
    assert_eq!((summary.results, summary.evidence, ctx.tokens()), (1, 1, 1));
    assert_eq!(server.targets(), [format!("{ENDPOINT}/global/asset/host/{IP}")]);
    let capture = &ctx.captures()[0];
    assert_eq!(ctx.blob(&capture.sha256).unwrap(), fixture("host.json"));
    assert_eq!(ctx.results()[0]["evidence_sha256"], json!(capture.sha256));

    assert_eq!(ctx.entities().len(), 1);
    let emits = ctx.emits();
    assert_eq!(emits[0].props.get("asn"), ["AS64500"]);
    assert_eq!(emits[0].props.get("asnOrg"), ["Example Hosting Ltd"]);
    // A located country is an estimate.
    assert_eq!(
        (emits[1].props.get("country"), emits[1].options.confidence),
        (&["nl".to_owned()][..], Some(0.8))
    );
}

#[tokio::test]
async fn nfr008_the_token_goes_in_a_header_and_nowhere_else() {
    let server = serve(Reply::ok(fixture("host.json"))).await;
    let ctx = context(&server);
    run(&ctx).await.unwrap();
    let request = &server.requests()[0];
    assert_eq!(request.header("authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    assert_eq!(request.header("x-organization-id"), None);
    assert!(!format!("{:?}{:?}{:?}", ctx.captures(), ctx.results(), ctx.log_lines()).contains(TOKEN));

    let mut config = ctx.config.clone();
    config.insert("organization_id".to_owned(), json!("11111111-2222-3333-4444-555555555555"));
    run(&ctx.with_config(config)).await.unwrap();
    assert!(server.requests()[1].header("x-organization-id").is_some());
}

#[tokio::test]
async fn an_unknown_address_is_an_answer_not_an_error() {
    let server = serve(Reply::status(404).body(fixture("not_found.json"))).await;
    let ctx = context(&server);
    let summary = run(&ctx).await.unwrap();
    assert_eq!(summary.message, "Censys has no record of 8.8.4.4");
    assert_eq!((summary.results, summary.evidence, ctx.emits().len()), (0, 1, 0));
}

#[tokio::test]
async fn refusals_are_typed_errors() {
    for (status, body, class, says) in [
        (401, fixture("bad_token.json"), ErrorClass::NotConfigured, "Access credentials are invalid"),
        (402, Vec::new(), ErrorClass::NotConfigured, "payment"),
        (403, Vec::new(), ErrorClass::NotConfigured, "credits"),
        (422, fixture("refused.json"), ErrorClass::InvalidInput, "validation failed"),
        (302, Vec::new(), ErrorClass::ParseError, "302"),
        (429, Vec::new(), ErrorClass::RateLimited, "429"),
        (503, Vec::new(), ErrorClass::SourceUnavailable, "503"),
    ] {
        let server = serve(Reply::status(status).body(body)).await;
        let ctx = context(&server);
        let err = run(&ctx).await.unwrap_err();
        assert_eq!(err.class, class, "{status}: {}", err.message);
        assert!(err.message.contains(says) && !err.message.contains(TOKEN), "{status}: {}", err.message);
        assert!(ctx.captures().is_empty(), "{status}");
    }
}

#[tokio::test]
async fn an_answer_that_does_not_parse_is_kept_as_evidence() {
    let server = serve(Reply::ok("<html>")).await;
    let ctx = context(&server);
    let err = run(&ctx).await.unwrap_err();
    assert_eq!((err.class, ctx.captures().len()), (ErrorClass::ParseError, 1));
}

#[tokio::test]
async fn without_a_token_or_when_cancelled_nothing_is_sent() {
    let server = serve(Reply::ok("{}")).await;
    let ctx = context(&server);
    ctx.cancelled.set();
    assert!(heimdall_adapter_sdk::is_cancelled(&run(&ctx).await.unwrap_err()));
    let ctx = FakeContext::new(&adapter()).with_proxy_http(&server.url());
    let err = run(&ctx).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert!(err.message.contains("HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN"));
    assert!(server.requests().is_empty());
}

#[test]
fn the_adapter_is_off_without_a_token_and_a_pivot_from_addresses() {
    let registry =
        |environ: &[(String, String)]| Registry::new(vec![std::sync::Arc::new(adapter())], environ).unwrap();
    let name = "HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN".to_owned();
    assert_eq!(registry(&[]).get("ti_censys").unwrap().missing_requirements, std::slice::from_ref(&name));
    let set = registry(&[(name, TOKEN.to_owned())]);
    assert_eq!(set.get("ti_censys").unwrap().config["api_token"], json!(TOKEN)); // where the run reads it
    let meta = adapter().meta().clone();
    assert_eq!(meta.pivot.get("HdIpAddress").map(String::as_str), Some("ip"));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("`ti_censys`")).unwrap();
    assert!(row.contains("1 request / s, burst 1"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (1.0, 1.0, 1));
}

#[tokio::test]
#[ignore = "live: queries api.platform.censys.io with HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN (one credit)"]
async fn canary_a_public_resolver_has_services() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert(
        "api_token".to_owned(),
        json!(std::env::var("HEIMDALL_ADAPTER__TI_CENSYS__API_TOKEN").unwrap()),
    );
    let ctx = ctx.with_config(config).with_http(client.clone(), client);
    let summary = adapter().run(&ctx, HostInput { ip: "8.8.8.8".to_owned() }).await.unwrap();
    let report = &ctx.results()[0];
    assert!(!report["services"].as_array().unwrap().is_empty(), "{}", summary.message);
    assert!(report["asn"].is_string(), "{report}");
}
