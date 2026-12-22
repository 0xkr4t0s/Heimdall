//! `domain_pivot` end to end with the real adapters (CORE-013): one job, one start, and the case
//! holds the domain, its certificates, its subdomains and their addresses. A server on loopback
//! plays the DNS resolvers, crt.sh, the registry and the address lookup, reached as the egress route's
//! proxy.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use common::{CASE, Env, on, statuses};
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer, SeenRequest};
use heimdall_store::sqlx;
use serde_json::json;

/// The one public address behind the domain: the others are documentation addresses, which the lookup
/// refuses.
const PUBLIC: &str = "216.90.108.31";
const CERTIFICATES: &str = "../../../adapters/heimdall-adapter-ti-crtsh/tests/fixtures";

/// The name and type a DNS message asks for, and where its question ends.
fn question(message: &[u8]) -> (String, u16, usize) {
    let (mut at, mut labels) = (12, Vec::new());
    while message[at] != 0 {
        let len = usize::from(message[at]);
        labels.push(String::from_utf8(message[at + 1..=at + len].to_vec()).unwrap());
        at += len + 1;
    }
    (labels.join("."), u16::from_be_bytes([message[at + 1], message[at + 2]]), at + 5)
}

/// The resolver's answer: one A record for a name it knows, no records for anything else.
fn resolve(query: &[u8]) -> Vec<u8> {
    let (name, rrtype, end) = question(query);
    let address = match (name.as_str(), rrtype) {
        ("example.com", 1) => Some([192, 0, 2, 1]),
        ("www.example.com", 1) => Some([192, 0, 2, 2]),
        ("cdn.example.com", 1) => Some([216, 90, 108, 31]),
        _ => None,
    };
    let mut out = query[..end].to_vec();
    out[2..12].copy_from_slice(&[0x81, 0x80, 0, 1, 0, u8::from(address.is_some()), 0, 0, 0, 0]);
    if let Some(ip) = address {
        out.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 1, 44, 0, 4]);
        out.extend(ip);
    }
    out
}

fn web(request: &SeenRequest) -> Reply {
    let fixture = |name: &str| {
        std::fs::read(format!("{}/tests/{CERTIFICATES}/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    };
    let get = |key: &str| request.query_pairs().into_iter().find(|(k, _)| k == key).map(|(_, v)| v);
    if request.target.starts_with("http://resolver.test/") {
        return Reply::ok(resolve(&request.body)).header("content-type", "application/dns-message");
    }
    if request.target.starts_with("http://names.test/") {
        // `ti_ip_enrich` asks for JSON; only the reverse name is known.
        let known = get("name").as_deref() == Some("31.108.90.216.in-addr.arpa");
        let answer = json!([{"name": "x", "type": 12, "TTL": 300, "data": "cdn.example.com."}]);
        return Reply::ok(
            if known { json!({"Status": 0, "Answer": answer}) } else { json!({"Status": 3}) }.to_string(),
        );
    }
    if request.target.starts_with("http://owner.test/") {
        return Reply::ok(fixture(
            "../../../heimdall-adapter-ti-ip-enrich/tests/fixtures/owner_with_key.json",
        ));
    }
    if request.target.starts_with("http://crt.test/") {
        return match (get("q").as_deref(), get("d").as_deref()) {
            (Some("example.com"), _) => Reply::ok(fixture("2026-10-12_q_example.com.json")),
            (Some("%.example.com"), _) => Reply::ok(fixture("2026-10-12_q_wildcard.example.com.json")),
            (_, Some("9001")) => Reply::ok(fixture("2026-10-12_cert_9001.pem")),
            (_, Some("9002")) => Reply::ok(fixture("2026-10-12_precert_9002.pem")),
            _ => Reply::status(404),
        };
    }
    match request.target.as_str() {
        "http://iana.test/dns.json" => Reply::ok(
            json!({"version": "1.0", "publication": "2026-10-01T00:00:00Z", "services": [[["com"], ["http://registry.test/"]]]})
                .to_string(),
        ),
        "http://registry.test/domain/example.com" => Reply::ok(
            json!({
                "objectClassName": "domain", "ldhName": "EXAMPLE.COM", "status": ["active"],
                "events": [{"eventAction": "registration", "eventDate": "1995-08-14T04:00:00Z"}],
            })
            .to_string(),
        )
        .header("content-type", "application/rdap+json"),
        _ => Reply::status(404),
    }
}

async fn with_the_web() -> Option<(Env, ScriptedServer)> {
    let server = ScriptedServer::start(web).await.unwrap();
    let environ = [
        ("HEIMDALL_ADAPTER__TI_DNS__RESOLVER_URL", "http://resolver.test/dns-query"),
        ("HEIMDALL_ADAPTER__TI_CRTSH__BASE_URL", "http://crt.test"),
        ("HEIMDALL_ADAPTER__TI_IP_ENRICH__RESOLVER_URL", "http://names.test/dns-query"),
        ("HEIMDALL_ADAPTER__TI_IP_ENRICH__OWNER_URL", "http://owner.test/"),
        ("HEIMDALL_ADAPTER__TI_RDAP__BOOTSTRAP_URL", "http://iana.test/dns.json"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()));
    let registry = heimdall_adapters::registry(&environ).unwrap();
    Some((on(registry, Some(&server.url())).await?, server))
}

async fn captions(env: &Env, schema: &str) -> BTreeSet<String> {
    sqlx::query_scalar("SELECT caption FROM graph.entity WHERE case_id = $1 AND schema = $2")
        .bind(CASE)
        .bind(schema)
        .fetch_all(env.db.owner().pool())
        .await
        .unwrap()
        .into_iter()
        .collect()
}

#[tokio::test]
async fn core013_domain_pivot_finds_certificates_subdomains_and_addresses_in_one_job() {
    let Some((env, _server)) = with_the_web().await else { return };
    let job = env.start("domain_pivot", json!({"domain": "Example.com."})).await.unwrap();
    env.work().await;

    let (status, state) = env.job(&job).await;
    let runs = env.runs(&job).await;
    assert_eq!(status, "succeeded", "{runs:#?} {state:#}");
    assert_eq!(state["phase"], "done");
    // The addresses are looked up by whichever tool is on, and what it refuses is named (W2.14).
    assert_eq!(statuses(&state), ["done", "done", "done"]);
    let notes = state["steps"][2]["notes"].to_string();
    assert!(notes.contains("192.0.2.1") && notes.contains("192.0.2.2") && !notes.contains(PUBLIC), "{notes}");
    let (lookups, runs): (Vec<_>, Vec<_>) = runs.into_iter().partition(|(name, ..)| name == "ti_ip_enrich");
    assert_eq!(lookups.iter().map(|(_, input, _)| &input["ip"]).collect::<Vec<_>>(), [PUBLIC]);

    let made: Vec<String> = runs
        .iter()
        .map(|(adapter, input, _)| format!("{adapter} {}", input["domain"].as_str().unwrap()))
        .collect();
    assert_eq!(
        made[..3],
        ["ti_dns example.com", "ti_rdap example.com", "ti_crtsh example.com"].map(str::to_owned)
    );
    let then: BTreeSet<&str> = made[3..].iter().map(String::as_str).collect();
    let subdomains = ["cdn", "dev", "mail", "www"].map(|s| format!("ti_dns {s}.example.com"));
    assert_eq!(then, subdomains.iter().map(String::as_str).collect());
    assert_eq!(runs.last().unwrap().1["rrtypes"], json!(["A", "AAAA", "CNAME"]));

    let domains = captions(&env, "HdDomain").await;
    for name in ["example.com", "www.example.com", "cdn.example.com", "mail.example.com", "dev.example.com"] {
        assert!(domains.contains(name), "{name} in {domains:?}");
    }
    assert!(!captions(&env, "HdCertificate").await.is_empty());
    let addresses = captions(&env, "HdIpAddress").await;
    assert_eq!(addresses.iter().map(String::as_str).collect::<Vec<_>>(), ["192.0.2.1", "192.0.2.2", PUBLIC]);
    // Every address hangs on its domain.
    let links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM graph.entity WHERE case_id = $1 AND schema = 'HdResolvesTo'",
    )
    .bind(CASE)
    .fetch_one(env.db.owner().pool())
    .await
    .unwrap();
    assert_eq!(links, 3);
    // One job, and the audit log names each step that followed the first.
    let actions = env.column("SELECT action FROM core.audit_log WHERE case_id = $1 ORDER BY id", CASE).await;
    let of = |action: &str| actions.iter().filter(|a| *a == action).count();
    assert_eq!((of("job.create"), of("recipe.step"), of("job.finish")), (1, 2, 1), "{actions:?}");
    env.db.drop().await;
}

#[tokio::test]
async fn core013_domain_pivot_says_what_it_left_out() {
    let Some((env, _server)) = with_the_web().await else { return };
    let input = json!({"domain": "example.com", "max_subdomains": 1, "max_addresses": 0});
    let job = env.start("domain_pivot", input).await.unwrap();
    env.work().await;
    let (_, state) = env.job(&job).await;
    assert_eq!(state["steps"][1]["runs"].as_array().unwrap().len(), 1);
    assert_eq!(state["steps"][1]["notes"], json!(["1 of 4 subdomains looked up"]));
    assert_eq!(state["steps"][2]["notes"], json!(["address lookups are set to 0"]));

    // What is no domain is refused at the start, in the words of the tool that knows.
    let refused = env.start("domain_pivot", json!({"domain": "not a domain"})).await.unwrap_err();
    let problem = refused.problem().unwrap();
    assert_eq!(problem.status, 422);
    assert_eq!(env.column("SELECT id FROM jobs.job WHERE case_id = $1", CASE).await, [job]);
    env.db.drop().await;
}
