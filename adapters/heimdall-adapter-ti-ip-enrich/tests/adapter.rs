//! `ti_ip_enrich` (TI-001, TI-002): parsing, inputs, and runs against scripted sources.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::net::IpAddr;

use heimdall_adapter_sdk::testing::{EmitCall, FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use heimdall_adapter_ti_ip_enrich::{API_KEY, IpInput, TiIpEnrich, adapter, parse};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The real hosts over plain HTTP, so the scripted server can answer for them as the proxy.
const RESOLVER: &str = "http://cloudflare-dns.com/dns-query";
const OWNER: &str = "http://api.ipapi.is/";
const KEY: &str = "test-key-not-real";
const IP: &str = "216.90.108.31";

const PTR: (&str, &str) = ("31.108.90.216.in-addr.arpa", "PTR");
const ORIGIN: (&str, &str) = ("31.108.90.216.origin.asn.cymru.com", "TXT");
const AS_NAME: (&str, &str) = ("AS23028.asn.cymru.com", "TXT");

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A resolver's JSON answer with these records.
fn dns(rrtype: u64, data: &[&str]) -> Reply {
    let answer: Vec<Value> =
        data.iter().map(|d| json!({"name": "x", "type": rrtype, "TTL": 300, "data": d})).collect();
    Reply::ok(json!({"Status": 0, "TC": false, "Answer": answer}).to_string())
}

fn nxdomain() -> Reply {
    Reply::ok(json!({"Status": 3, "Authority": [{"name": "x", "type": 6, "data": "soa"}]}).to_string())
}

/// Answers by DNS question, and one for ipapi.is.
struct Sources {
    dns: HashMap<(String, String), Reply>,
    owner: Reply,
}

impl Sources {
    fn new() -> Self {
        let mut sources = Self { dns: HashMap::new(), owner: Reply::ok(fixture("owner_with_key.json")) };
        sources.set(PTR, dns(parse::PTR, &["Host.Example.com.", "spoofed.example.org."]));
        sources.set(("host.example.com", "A"), dns(parse::A, &["192.0.2.1", IP]));
        sources.set(("spoofed.example.org", "A"), dns(parse::A, &["192.0.2.7"]));
        sources.set(ORIGIN, dns(parse::TXT, &["\"23028 | 216.90.108.0/24 | US | arin | 1998-09-25\""]));
        sources.set(
            AS_NAME,
            dns(parse::TXT, &["\"23028 | US | arin | 2002-01-04 | TEAM-CYMRU - Team Cymru Inc., US\""]),
        );
        sources
    }

    fn set(&mut self, question: (&str, &str), reply: Reply) {
        self.dns.insert((question.0.to_owned(), question.1.to_owned()), reply);
    }

    fn all_dns(mut self, reply: &Reply) -> Self {
        self.dns.values_mut().for_each(|r| *r = reply.clone());
        self
    }

    fn owner(mut self, reply: Reply) -> Self {
        self.owner = reply;
        self
    }

    async fn serve(self) -> ScriptedServer {
        ScriptedServer::start(move |req| match question(req) {
            Some(asked) => self.dns.get(&asked).cloned().unwrap_or_else(nxdomain),
            None => self.owner.clone(),
        })
        .await
        .unwrap()
    }
}

fn question(req: &SeenRequest) -> Option<(String, String)> {
    let pairs: HashMap<String, String> = req.query_pairs().into_iter().collect();
    req.target.starts_with(RESOLVER).then(|| (pairs["name"].clone(), pairs["type"].clone()))
}

fn context(server: &ScriptedServer, key: Option<&str>) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.insert("resolver_url".to_owned(), json!(RESOLVER));
    config.insert("owner_url".to_owned(), json!(OWNER));
    config.extend(key.map(|key| ("api_key".to_owned(), json!(key))));
    ctx.with_config(config).with_proxy_http(&server.url())
}

async fn run_on(adapter: &TiIpEnrich, ctx: &FakeContext, ip: &str) -> Result<RunSummary, AdapterError> {
    adapter.run(ctx, IpInput::validate(&json!({"ip": ip})).unwrap()).await
}

async fn run(ctx: &FakeContext) -> Result<RunSummary, AdapterError> {
    run_on(&adapter(), ctx, IP).await
}

fn asked_owner(server: &ScriptedServer) -> usize {
    server.targets().iter().filter(|t| t.starts_with(OWNER)).count()
}

/// The values the graph got for a property of the address, each with its evidence.
fn stated(ctx: &FakeContext, prop: &str) -> Vec<(String, String)> {
    let of = |e: &EmitCall| {
        let sha = e.options.evidence.as_ref().unwrap().sha256.to_string();
        e.props.get(prop).iter().map(|v| (v.clone(), sha.clone())).collect::<Vec<_>>()
    };
    ctx.emits().iter().filter(|e| e.schema == "HdIpAddress").flat_map(of).collect()
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

// ---------- parse ----------

#[test]
fn an_address_is_spelled_backwards_to_ask_about_it() {
    assert_eq!(parse::reverse_name(ip(IP)), PTR.0);
    assert_eq!(parse::origin_name(ip(IP)), ORIGIN.0);
    let v6 = "8.8.8.8.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.6.8.4.0.6.8.4.1.0.0.2";
    assert_eq!(parse::reverse_name(ip("2001:4860:4860::8888")), format!("{v6}.ip6.arpa"));
    assert_eq!(parse::origin_name(ip("2001:4860:4860::8888")), format!("{v6}.origin6.asn.cymru.com"));
}

#[test]
fn dns_records_are_read_by_type_and_failures_are_not_empty_answers() {
    let answer = json!({"Status": 0, "Answer": [
        {"name": "a", "type": 5, "data": "31.0-63.108.90.216.in-addr.arpa."},
        {"name": "b", "type": 12, "data": "host.example.com."}, {"type": 12}, null]});
    // An address block delegated by CNAME (RFC 2317) answers with the CNAME first.
    assert_eq!(parse::dns_records(answer.to_string().as_bytes(), parse::PTR).unwrap(), ["host.example.com."]);
    let txt = json!({"Status": 0, "Answer": [
        {"type": 16, "data": r#""one " "two \"x\"""#}, {"type": 16, "data": "bare | text"}]});
    let texts = parse::dns_records(txt.to_string().as_bytes(), parse::TXT).unwrap();
    assert_eq!(texts, ["one two \"x\"", "bare | text"]);
    assert_eq!(parse::dns_records(br#"{"Status": 3}"#, parse::PTR), Ok(vec![]));
    for (code, name) in [(2, "SERVFAIL"), (5, "REFUSED"), (9, "rcode 9")] {
        let raw = json!({"Status": code}).to_string();
        let expected = Err(parse::DnsFailure::Refused(name.to_owned()));
        assert_eq!(parse::dns_records(raw.as_bytes(), parse::PTR), expected);
    }
    for raw in [&b"<html>"[..], b"[]", b"{}"] {
        assert_eq!(parse::dns_records(raw, parse::PTR), Err(parse::DnsFailure::NotDns));
    }
}

#[test]
fn ti002_the_most_specific_prefix_names_the_networks() {
    let records = [
        "3356 | 216.0.0.0/8 | US | arin | 1990-01-01",
        "23028 64500 | 216.90.108.0/24 | US | arin | 1998-09-25",
        "23028 | 216.90.108.0/24 | US | arin | 1998-09-25",
        "no prefix at all",
        "NA | 216.90.108.0/24 | |  | ",
    ]
    .map(str::to_owned);
    let found = parse::origins(&records);
    assert_eq!(found.iter().map(|n| n.asn.as_str()).collect::<Vec<_>>(), ["AS23028", "AS64500"]);
    assert_eq!(found[0].prefix.as_deref(), Some("216.90.108.0/24"));
    assert_eq!(
        (found[0].registry.as_deref(), found[0].allocated.as_deref()),
        (Some("arin"), Some("1998-09-25"))
    );
    let name = |text: &str| parse::as_name(&[text.to_owned()]);
    assert_eq!(name("1 | US | arin | 2002-01-04 | X | Y, US").as_deref(), Some("X | Y, US"));
    assert_eq!((name("1 | US"), name("1 | US | arin | | "), parse::as_name(&[])), (None, None, None));
}

#[test]
fn ti002_hosting_is_only_claimed_when_the_source_says_so() {
    let owner = |mut change: Value| {
        change["ip"] = json!(IP);
        parse::owner(change.to_string().as_bytes(), ip(IP)).unwrap()
    };
    let isp = owner(json!({"is_datacenter": false, "company": {"name": "Telco", "type": "isp"}}));
    assert_eq!((isp.hosting_provider, isp.is_hosting), (None, Some(false)));
    let host = owner(json!({"company": {"name": "Hoster", "type": "hosting"}}));
    assert_eq!((host.hosting_provider.as_deref(), host.is_hosting), (Some("Hoster"), Some(true)));
    let bare = owner(json!({"company": null, "asn": null, "is_crawler": "Googlebot"}));
    assert_eq!((bare.holder, bare.is_hosting, bare.location, bare.network), (None, None, None, None));
    assert_eq!(bare.flags, ["crawler"]);
}

#[test]
fn an_answer_about_something_else_is_refused() {
    for raw in [
        &b"<html>"[..],
        b"[]",
        b"{}",
        br#"{"ip": "192.0.2.1"}"#,
        br#"{"error": "Invalid IP Address or AS Number", "error_code": "ERR_INVALID_IP_OR_ASN"}"#,
    ] {
        assert!(parse::owner(raw, ip(IP)).is_err(), "{}", String::from_utf8_lossy(raw));
    }
}

// ---------- the input ----------

#[test]
fn the_input_is_a_public_address_as_the_graph_stores_it() {
    let read = |text: &str| IpInput::validate(&json!({"ip": text})).map(|i| i.dump().unwrap()["ip"].clone());
    assert_eq!(read(" 216.90.108.31 ").unwrap(), json!(IP));
    assert_eq!(read("2001:4860:4860:0:0:0:0:8888").unwrap(), json!("2001:4860:4860::8888"));
    assert_eq!(read("::ffff:216.90.108.31").unwrap(), json!(IP));
    for bad in ["10.0.0.1", "100.64.0.1", "127.0.0.1", "192.0.2.1", "224.0.0.1", "::1", "fe80::1", "ff02::1"]
    {
        assert!(read(bad).unwrap_err()[0].msg.contains("not a public address"), "{bad}");
    }
    for bad in ["", "example.com", "216.90.108", "216.90.108.0/24"] {
        assert!(read(bad).is_err(), "{bad}");
    }
    for bad in [json!({}), json!([]), json!({"ip": 1}), json!({"ip": null})] {
        assert!(IpInput::validate(&bad).is_err(), "{bad}");
    }
}

// ---------- runs ----------

#[tokio::test]
async fn ti002_an_address_gets_names_network_hosting_and_location() {
    let server = Sources::new().serve().await;
    let ctx = context(&server, Some(KEY));
    let summary = run(&ctx).await.unwrap();
    assert_eq!(
        summary.message,
        "216.90.108.31: AS23028 TEAM-CYMRU - Team Cymru Inc., US; hosted by HostPapa; \
         probably in Buffalo, New York, United States; name host.example.com"
    );
    assert_eq!((summary.results, summary.evidence), (1, 2));
    assert_eq!((server.requests().len(), ctx.tokens()), (6, 6));

    let captures = ctx.captures();
    let (dns_sha, owner_sha) = (captures[0].sha256.clone(), captures[1].sha256.clone());
    assert_eq!(ctx.blob(&owner_sha).unwrap(), fixture("owner_with_key.json"));
    let bundle: Value = serde_json::from_slice(&ctx.blob(&dns_sha).unwrap()).unwrap();
    assert_eq!(bundle["exchanges"].as_array().unwrap().len(), 5);
    assert_eq!(bundle["exchanges"][0]["name"], json!(PTR.0));

    let result = &ctx.results()[0];
    assert_eq!(
        result["reverse_dns"],
        json!([{"name": "host.example.com", "leads_back": true},
               {"name": "spoofed.example.org", "leads_back": false}])
    );
    assert_eq!(result["networks"][0]["prefix"], json!("216.90.108.0/24"));
    assert_eq!((&result["holder"]["name"], &result["is_hosting"]), (&json!("VPS ACE"), &json!(true)));
    assert_eq!(result["flags"], json!(["tor", "abuser"]));
    assert_eq!(result["location"]["latitude"], json!(42.88645));
    assert_eq!((&result["missing"], &result["network"]), (&json!([]), &Value::Null));
    assert_eq!(result["owner_evidence_sha256"], json!(owner_sha));

    // Each statement cites the answer it is from.
    assert_eq!(stated(&ctx, "asn"), [("AS23028".to_owned(), dns_sha.clone())]);
    assert_eq!(stated(&ctx, "hostingProvider"), [("HostPapa".to_owned(), owner_sha.clone())]);
    assert_eq!(stated(&ctx, "country"), [("us".to_owned(), owner_sha)]);
    // The name that doesn't lead back stays out of the graph.
    let entities = ctx.entities();
    let count = |schema: &str| entities.values().filter(|e| e.schema == schema).count();
    assert_eq!(
        (entities.len(), count("HdIpAddress"), count("HdDomain"), count("HdResolvesTo")),
        (3, 1, 1, 1)
    );
    let domain = ctx.emits().into_iter().find(|e| e.schema == "HdDomain").unwrap();
    assert_eq!(domain.props.get("name").to_vec(), ["host.example.com"]);
    assert_eq!(domain.props.get("registrableDomain").to_vec(), ["example.com"]);
}

#[tokio::test]
async fn ti002_without_a_key_the_run_says_hosting_is_not_known() {
    let server = Sources::new().owner(Reply::ok(fixture("2026-12-22_owner_without_key.json"))).serve().await;
    let ctx = context(&server, None);
    let summary = run(&ctx).await.unwrap();
    assert!(
        summary.message.contains("held by CenturyLink Communications, LLC; probably in Washington"),
        "{}",
        summary.message
    );
    assert!(summary.message.ends_with(&format!("is only told with {API_KEY}")), "{}", summary.message);
    assert!(server.requests().iter().all(|r| r.header("x-api-key").is_none()));
    assert!(stated(&ctx, "hostingProvider").is_empty());
    assert_eq!(stated(&ctx, "country").len(), 1); // FtM reads the country's name
    assert_eq!(ctx.results()[0]["is_hosting"], Value::Null);
    let network =
        parse::owner(&fixture("2026-12-22_owner_without_key.json"), ip(IP)).unwrap().network.unwrap();
    assert_eq!(
        (network.asn.as_str(), network.name.as_deref()),
        ("AS3561", Some("CenturyLink Communications, LLC"))
    );
}

#[tokio::test]
async fn nfr008_the_key_goes_in_a_header_and_nowhere_else() {
    for reply in [Reply::ok(fixture("owner_with_key.json")), Reply::status(403), Reply::status(500)] {
        let server = Sources::new().owner(reply).serve().await;
        let ctx = context(&server, Some(KEY));
        let summary = run(&ctx).await.unwrap();
        for request in server.requests() {
            let to_owner = request.target.starts_with(OWNER);
            assert_eq!(request.header("x-api-key"), to_owner.then_some(KEY));
            assert!(!request.target.contains(KEY));
        }
        let kept = format!("{summary:?}{:?}{:?}{:?}", ctx.results(), ctx.log_lines(), ctx.captures());
        assert!(!kept.contains(KEY));
    }
}

#[tokio::test]
async fn ti002_a_part_that_fails_does_not_cost_the_others() {
    // ipapi.is down: names and network stand.
    let server = Sources::new().owner(Reply::status(503)).serve().await;
    let ctx = context(&server, None);
    let summary = run(&ctx).await.unwrap();
    assert!(summary.message.contains("AS23028"), "{}", summary.message);
    assert!(
        summary.message.ends_with("the holder and location not known (ipapi.is: HTTP 503)"),
        "{}",
        summary.message
    );
    assert_eq!((summary.evidence, stated(&ctx, "asn").len()), (1, 1));

    // Reverse DNS often fails for good; the network is asked all the same.
    let mut sources = Sources::new();
    sources.set(PTR, Reply::ok(r#"{"Status": 2}"#));
    let server = sources.serve().await;
    let ctx = context(&server, None);
    let summary = run(&ctx).await.unwrap();
    assert!(
        summary.message.contains("reverse DNS not known (DNS resolver: SERVFAIL)"),
        "{}",
        summary.message
    );
    assert_eq!(stated(&ctx, "asn")[0].0, "AS23028");

    // DNS down: ipapi.is names the network, on its own evidence, and is asked about nothing else.
    let server = Sources::new().all_dns(&Reply::status(502)).serve().await;
    let ctx = context(&server, Some(KEY));
    let summary = run(&ctx).await.unwrap();
    assert_eq!(summary.evidence, 1);
    assert_eq!(stated(&ctx, "asn"), [("AS36352".to_owned(), ctx.captures()[0].sha256.clone())]);
    assert_eq!(ctx.results()[0]["dns_evidence_sha256"], Value::Null);
}

#[tokio::test]
async fn a_name_that_could_not_be_checked_is_neither_confirmed_nor_denied() {
    let mut sources = Sources::new();
    sources.set(("host.example.com", "A"), Reply::status(500));
    let server = sources.serve().await;
    let ctx = context(&server, Some(KEY));
    let summary = run(&ctx).await.unwrap();
    assert!(summary.message.contains("name host.example.com (not confirmed)"), "{}", summary.message);
    assert_eq!(ctx.results()[0]["reverse_dns"][0]["leads_back"], Value::Null);
    assert!(ctx.emits().iter().all(|e| e.schema == "HdIpAddress"));
}

#[tokio::test]
async fn only_max_names_names_are_checked() {
    let mut sources = Sources::new();
    let names: Vec<String> = (0..9).map(|n| format!("n{n}.example.com.")).collect();
    sources.set(PTR, dns(parse::PTR, &names.iter().map(String::as_str).collect::<Vec<_>>()));
    let server = sources.serve().await;
    let ctx = context(&server, Some(KEY));
    run(&ctx).await.unwrap();
    assert_eq!(server.requests().iter().filter_map(question).filter(|q| q.1 == "A").count(), 5);
    assert_eq!(ctx.results()[0]["reverse_dns"].as_array().unwrap().len(), 9);
}

#[tokio::test]
async fn an_address_nobody_knows_is_a_result() {
    let owner = Reply::ok(json!({"ip": IP, "is_datacenter": false}).to_string());
    let server = Sources::new().all_dns(&nxdomain()).owner(owner).serve().await;
    let ctx = context(&server, Some(KEY));
    assert_eq!(run(&ctx).await.unwrap().message, "216.90.108.31: nothing found");
    assert_eq!(ctx.entities().len(), 1);
}

#[tokio::test]
async fn ti002_an_ipv6_address_is_asked_by_its_nibbles_and_checked_by_aaaa() {
    let v6 = "2001:4860:4860::8888";
    let mut sources = Sources::new().owner(Reply::status(500));
    sources.set((&parse::reverse_name(ip(v6)), "PTR"), dns(parse::PTR, &["dns.example.net."]));
    sources.set(("dns.example.net", "AAAA"), dns(parse::AAAA, &["2001:4860:4860:0:0:0:0:8888"]));
    sources.set(
        (&parse::origin_name(ip(v6)), "TXT"),
        dns(parse::TXT, &["\"15169 | 2001:4860::/32 | US | arin | 2005-03-14\""]),
    );
    let server = sources.serve().await;
    let ctx = context(&server, None);
    run_on(&adapter(), &ctx, v6).await.unwrap();
    assert_eq!(ctx.results()[0]["reverse_dns"], json!([{"name": "dns.example.net", "leads_back": true}]));
    assert_eq!(stated(&ctx, "asn")[0].0, "AS15169");
    assert_eq!(stated(&ctx, "version")[0].0, "6");
    assert!(stated(&ctx, "asnOrg").is_empty()); // its name isn't there, the number stands
}

#[tokio::test]
async fn nothing_learnt_is_an_error_and_a_retryable_one_comes_first() {
    for (dns, owner, class) in [
        (Reply::status(502), Reply::status(500), ErrorClass::SourceUnavailable),
        (Reply::drop_connection(), Reply::status(404), ErrorClass::SourceUnavailable),
        (Reply::status(400), Reply::status(500), ErrorClass::SourceUnavailable),
        (Reply::status(429).header("retry-after", "7"), Reply::status(500), ErrorClass::RateLimited),
        (Reply::status(400), Reply::status(404), ErrorClass::NotConfigured),
        (Reply::ok("<html>"), Reply::status(404), ErrorClass::ParseError),
    ] {
        let server = Sources::new().all_dns(&dns).owner(owner.clone()).serve().await;
        let ctx = context(&server, None);
        let err = run(&ctx).await.unwrap_err();
        assert_eq!(err.class, class, "{dns:?} {owner:?}: {}", err.message);
        assert!(ctx.emits().is_empty() && ctx.results().is_empty());
        if dns.status == 429 {
            // One refusal is enough: the resolver isn't asked again in this run.
            assert_eq!(server.requests().len(), 2);
            assert_eq!(err.retry_after, Some(std::time::Duration::from_secs(7)));
        }
    }
}

#[tokio::test]
async fn nfr005_a_spent_quota_is_not_asked_again() {
    let spent = Reply::status(429).header("retry-after", "3600");
    let server = Sources::new().owner(spent).serve().await;
    let shared = adapter();
    for _ in 0..3 {
        let summary = run_on(&shared, &context(&server, None), IP).await.unwrap();
        assert!(summary.message.contains("(ipapi.is: its daily quota is spent)"), "{}", summary.message);
    }
    assert_eq!(asked_owner(&server), 1);
    // It is asked again once the time is over.
    let server = Sources::new().owner(Reply::status(429).header("retry-after", "0")).serve().await;
    let shared = adapter();
    for _ in 0..2 {
        run_on(&shared, &context(&server, None), IP).await.unwrap();
    }
    assert_eq!(asked_owner(&server), 2);
}

#[tokio::test]
async fn an_owner_answer_that_does_not_parse_is_kept_as_evidence() {
    let server = Sources::new().owner(Reply::ok("<html>")).serve().await;
    let ctx = context(&server, None);
    let summary = run(&ctx).await.unwrap();
    assert_eq!((summary.evidence, ctx.captures().len()), (2, 2));
    assert!(summary.message.ends_with("not known (ipapi.is: not JSON)"), "{}", summary.message);
    assert!(stated(&ctx, "country").is_empty());
}

#[tokio::test]
async fn a_cancelled_run_sends_nothing() {
    let server = Sources::new().serve().await;
    let ctx = context(&server, None);
    ctx.cancelled.set();
    assert!(heimdall_adapter_sdk::is_cancelled(&run(&ctx).await.unwrap_err()));
    assert!(server.requests().is_empty() && ctx.captures().is_empty());
}

// ---------- manifest ----------

#[test]
fn the_adapter_is_on_without_a_key_and_a_pivot_from_addresses() {
    let environ = [(API_KEY.to_owned(), KEY.to_owned())];
    let registry = Registry::new(vec![std::sync::Arc::new(adapter())], &environ).unwrap();
    assert_eq!(registry.get("ti_ip_enrich").unwrap().config["api_key"], json!(KEY)); // where the run reads it
    let meta = adapter().meta().clone();
    assert!(meta.requires.is_empty() && meta.enabled_by_default);
    assert_eq!(meta.pivot.get("HdIpAddress").map(String::as_str), Some("ip"));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("(bucket `ip_enrich`)")).unwrap();
    assert!(row.contains("5 requests / s, burst 10"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (5.0, 1.0, 10));
}

// ---------- canary ----------

#[tokio::test]
#[ignore = "live: queries cloudflare-dns.com and api.ipapi.is"]
async fn canary_a_public_resolver_has_a_name_a_network_and_a_holder() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    config.extend(
        std::env::var(API_KEY).ok().filter(|k| !k.is_empty()).map(|k| ("api_key".to_owned(), json!(k))),
    );
    let ctx = ctx.with_config(config).with_http(client.clone(), client);
    let summary = run_on(&adapter(), &ctx, "8.8.8.8").await.unwrap();
    for capture in ctx.captures() {
        println!("{}", String::from_utf8_lossy(&ctx.blob(&capture.sha256).unwrap()));
    }
    let result = &ctx.results()[0];
    assert_eq!(
        result["reverse_dns"][0],
        json!({"name": "dns.google", "leads_back": true}),
        "{}",
        summary.message
    );
    assert_eq!(result["networks"][0]["asn"], json!("AS15169"), "{}", summary.message);
    assert!(result["networks"][0]["name"].is_string(), "{}", summary.message);
    assert!(result["holder"]["name"].is_string() && result["location"].is_object(), "{}", summary.message);
}
