//! `inv_email` (INV-004): parsing, inputs, and runs with a scripted Gravatar and a shell script in
//! place of `heimdall-holehe`.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use heimdall_adapter_inv_email::parse::{Line, Profile, Status, parse_line, parse_profile};
use heimdall_adapter_inv_email::{EmailInput, adapter, control_address};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, DynAdapter, ErrorClass, ResolvedRoute, RunSummary, is_cancelled,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const EMAIL: &str = "alice@example.com";
/// SHA-256 of [`EMAIL`].
const HASH: &str = "ff8d9819fc0e12bf0d24892e45987e249a28dce836a85cad60e28eaaa8c6d976";
/// The real host over plain HTTP, so the scripted server can answer for it as the proxy.
const API: &str = "http://api.gravatar.com/v3";

fn fixture(name: &str) -> String {
    fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// `heimdall-holehe` as a script that prints `lines`, then runs `after`.
struct Tool {
    dir: tempfile::TempDir,
}

impl Tool {
    fn new(lines: &str, after: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("lines"), lines).unwrap();
        let here = dir.path().display();
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'holehe 1.61'; exit 0; fi\n\
             printf '%s\\n' \"$@\" > {here}/args\nenv > {here}/env\ncat {here}/lines\n{after}\n"
        );
        fs::write(dir.path().join("tool"), script).unwrap();
        fs::set_permissions(dir.path().join("tool"), fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn bin(&self) -> PathBuf {
        self.dir.path().join("tool")
    }

    /// What it was started with, if it was.
    fn args(&self) -> Option<Vec<String>> {
        Some(fs::read_to_string(self.dir.path().join("args")).ok()?.lines().map(str::to_owned).collect())
    }
}

fn context(server: &ScriptedServer, tool: &Tool) -> FakeContext {
    let ctx = FakeContext::new(&adapter()).with_scratch(tool.dir.path());
    let mut config = ctx.config.clone();
    config.insert("gravatar_api".to_owned(), json!(API));
    config.insert("holehe_bin".to_owned(), json!(tool.bin()));
    ctx.with_config(config).with_proxy_http(&server.url())
}

async fn gravatar(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    Adapter::run(&adapter(), ctx, EmailInput::validate(&raw).unwrap()).await
}

// ---------- parse ----------

#[test]
fn inv004_a_profile_gives_its_public_fields_and_shown_accounts() {
    let profile = parse_profile(fixture("profile.json").as_bytes()).unwrap();
    assert_eq!(profile.username.as_deref(), Some("aliceexample"));
    assert_eq!(profile.name.as_deref(), Some("Alice Example"));
    assert_eq!(
        (profile.job_title.as_deref(), profile.company.as_deref()),
        (Some("Photographer"), Some("Example Pictures"))
    );
    let urls: Vec<&str> = profile.links.iter().map(|l| l.url.as_str()).collect();
    assert_eq!(urls, ["https://github.com/alice-example", "https://social.example.org/@alice"]);
}

#[test]
fn a_sparse_or_odd_profile_is_read_and_something_else_is_not() {
    let sparse =
        br#"{"hash": "x", "display_name": " ", "location": 3, "profile_url": "https://gravatar.com/",
        "avatar_url": "javascript:1", "verified_accounts": [null, {"url": "ftp://a.example"}, {"url": 1}]}"#;
    let expected = Profile { profile_url: Some("https://gravatar.com/".to_owned()), ..Profile::default() };
    assert_eq!(parse_profile(sparse).unwrap(), expected);
    for raw in [&b"<html>"[..], b"[]", b"{}", br#"{"error": "x"}"#] {
        assert!(parse_profile(raw).is_err());
    }
}

#[test]
fn holehe_lines_are_read_and_anything_else_is_an_error() {
    let lines: Vec<Line> = fixture("holehe.jsonl").lines().map(|l| parse_line(l).unwrap()).collect();
    assert_eq!(lines.len(), 7);
    let Line::Site(adobe) = &lines[5] else { panic!("a site") };
    assert_eq!((adobe.status, adobe.control), (Status::Registered, Some(Status::Unanswered)));
    for bad in ["", "Traceback", "{}", r#"{"type": "site", "site": "x", "status": "maybe"}"#] {
        assert!(parse_line(bad).is_err(), "{bad}");
    }
}

// ---------- input ----------

#[test]
fn inv004_the_address_is_normalised_and_only_ones_holehe_can_carry_are_taken() {
    let input =
        EmailInput::validate(&json!({"email": " Alice.B+tag@Example.COM ", "thorough": "true"})).unwrap();
    assert_eq!((input.email.as_str(), input.thorough), ("alice.b+tag@example.com", true));
    assert_eq!(EmailInput::validate(&input.dump().unwrap()).unwrap(), input);
    let idn = EmailInput::validate(&json!({"email": "a@bücher.example"})).unwrap();
    assert_eq!((idn.email.as_str(), idn.thorough), ("a@xn--bcher-kva.example", false));
    for bad in [
        json!([]),
        json!({}),
        json!({"email": 5}),
        json!({"email": "alice"}),
        json!({"email": "alice@localhost"}),
        json!({"email": "a\"b@example.com"}),
        json!({"email": "a&b@example.com"}),
        json!({"email": "a b@example.com"}),
        json!({"email": format!("{}@example.com", "a".repeat(250))}),
        json!({"email": EMAIL, "thorough": "perhaps"}),
    ] {
        assert!(EmailInput::validate(&bad).is_err(), "{bad}");
    }
    let errors = EmailInput::validate(&json!({"thorough": 7})).unwrap_err();
    assert_eq!(errors.len(), 2);
}

#[test]
fn only_a_thorough_search_is_noisy() {
    for thorough in [false, true] {
        let input = adapter().validate_input(&json!({"email": EMAIL, "thorough": thorough})).unwrap();
        assert_eq!(DynAdapter::noisy(&adapter(), &input), thorough);
    }
}

// ---------- runs ----------

#[tokio::test]
async fn inv004_accounts_come_from_gravatar_and_holehe_with_their_evidence() {
    let server = gravatar(Reply::ok(fixture("profile.json"))).await;
    let tool = Tool::new(&fixture("holehe.jsonl"), "");
    let ctx = context(&server, &tool);
    let summary = run(&ctx, json!({"email": EMAIL})).await.unwrap();

    assert_eq!(
        summary.message,
        "3 accounts for alice@example.com (1 of 5 services gave no usable answer; 1 of 5 services say yes to any \
         address)"
    );
    assert_eq!((summary.results, summary.evidence), (3, 2));
    assert_eq!(summary.tool_version.as_deref(), Some("holehe 1.61"));
    assert_eq!(server.targets(), [format!("{API}/profiles/{HASH}")]); // the hash, never the address
    assert_eq!(ctx.tokens(), 2);

    let results = ctx.results();
    let seen: Vec<(&str, &str, f64)> = results
        .iter()
        .map(|r| {
            (
                r["platform"].as_str().unwrap(),
                r["found_by"].as_str().unwrap(),
                r["confidence"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [("Gravatar", "gravatar", 1.0), ("adobe.com", "holehe", 0.4), ("twitter.com", "holehe", 0.6)]
    );
    assert_eq!(results[1]["recovery_email"], json!("a***e@example.net"));

    let captures = ctx.captures();
    assert_eq!(captures.len(), 2);
    let kept = ctx.blob(results[2]["evidence_sha256"].as_str().unwrap()).unwrap();
    assert_eq!(String::from_utf8(kept).unwrap(), fixture("holehe.jsonl"));

    let entities = ctx.entities();
    let of = |schema: &str| entities.values().filter(|e| e.schema == schema).count();
    assert_eq!((of("UserAccount"), of("HdWebResult"), of("HdProfileLink")), (3, 2, 2));
    let account = |i: usize| &entities[results[i]["entity_id"].as_str().unwrap()].props;
    assert_eq!(account(0)["username"], ["aliceexample"]);
    assert_eq!(account(0)["email"], [EMAIL]);
    assert_eq!(account(2)["username"], [EMAIL]);
    assert_eq!(account(2)["service"], ["twitter.com"]);
}

#[tokio::test]
async fn inv004_holehe_gets_a_control_address_and_loud_checks_only_when_asked() {
    let server = gravatar(Reply::status(404)).await;
    for thorough in [false, true] {
        let tool = Tool::new(&fixture("holehe.jsonl"), "");
        let ctx = context(&server, &tool);
        let summary = run(&ctx, json!({"email": EMAIL, "thorough": thorough})).await.unwrap();
        assert_eq!((summary.results, summary.evidence), (2, 1)); // no profile is not an error
        let args = tool.args().unwrap();
        let control = control_address(&ctx.run_id, EMAIL);
        let mut expected =
            vec!["--control", &control, "--timeout", "10", "--concurrency", "20", "--skip", "gravatar"];
        if thorough {
            expected.push("--loud");
        }
        expected.extend(["--", EMAIL]);
        assert_eq!(args, expected);
    }
    let control = control_address("run", EMAIL);
    assert!(control.ends_with("@example.com") && EmailInput::validate(&json!({"email": control})).is_ok());
    assert_ne!(control, control_address("other run", EMAIL));
}

#[tokio::test]
async fn one_source_that_fails_is_named_and_the_other_is_kept() {
    let tool = Tool::new(&fixture("holehe.jsonl"), "");
    let limited = gravatar(Reply::status(429)).await;
    let ctx = context(&limited, &tool);
    let summary = run(&ctx, json!({"email": EMAIL})).await.unwrap();
    assert_eq!(summary.results, 2);
    assert!(summary.message.contains("Gravatar failed: Gravatar: HTTP 429"), "{}", summary.message);

    let server = gravatar(Reply::ok(fixture("profile.json"))).await;
    let broken = Tool::new("", "echo boom >&2; exit 1");
    let ctx = context(&server, &broken);
    let summary = run(&ctx, json!({"email": EMAIL})).await.unwrap();
    assert_eq!(
        summary.message,
        "1 account for alice@example.com (holehe failed: holehe exited with 1: boom)"
    );
}

#[tokio::test]
async fn nfr008_with_no_answer_from_either_the_run_fails_and_gives_nothing() {
    let server = gravatar(Reply::status(502)).await;
    let end = |answered: u64| format!("{{\"type\": \"end\", \"requests\": 9, \"answered\": {answered}}}\n");
    let info = "{\"type\": \"info\", \"holehe\": \"1.61\", \"sites\": 0}\n";
    for (lines, class, message) in [
        (info.to_owned() + &end(0), ErrorClass::SourceUnavailable, "reached no service"),
        (info.to_owned(), ErrorClass::ParseError, "stopped before its last line"),
        ("Traceback".to_owned(), ErrorClass::ParseError, "something else than its lines"),
    ] {
        let tool = Tool::new(&lines, "");
        let ctx = context(&server, &tool);
        let e = run(&ctx, json!({"email": EMAIL})).await.unwrap_err();
        assert_eq!(e.class, class, "{}", e.message);
        assert!(e.message.contains(message), "{}", e.message);
        assert!(ctx.results().is_empty() && ctx.captures().is_empty());
    }
}

#[tokio::test]
async fn the_tool_gets_the_route_and_its_proxy_is_in_no_message() {
    let proxy = "http://user:secret@gluetun:8888";
    let server = gravatar(Reply::status(502)).await;
    let tool = Tool::new("", &format!("echo 'no answer from {proxy}' >&2; exit 3"));
    let ctx = context(&server, &tool).with_route(ResolvedRoute::new("vpn", Some(proxy)));
    let e = run(&ctx, json!({"email": EMAIL})).await.unwrap_err();
    assert_eq!(e.message, "holehe exited with 3: no answer from <proxy>");
    let env = fs::read_to_string(tool.dir.path().join("env")).unwrap();
    assert!(env.contains(&format!("HTTPS_PROXY={proxy}")));
}

#[tokio::test]
async fn core005_a_cancelled_run_asks_nobody() {
    let server = gravatar(Reply::status(404)).await;
    let tool = Tool::new(&fixture("holehe.jsonl"), "");
    let ctx = context(&server, &tool);
    ctx.cancelled.set();
    assert!(is_cancelled(&run(&ctx, json!({"email": EMAIL})).await.unwrap_err()));
    assert!(server.requests().is_empty() && tool.args().is_none());
}

#[tokio::test]
async fn a_missing_tool_is_said_by_the_health_check() {
    let server = gravatar(Reply::status(404)).await;
    let tool = Tool::new("", "");
    let ctx = context(&server, &tool);
    assert_eq!(Adapter::healthcheck(&adapter(), &ctx).await.detail.as_deref(), Some("holehe 1.61"));
    fs::remove_file(tool.bin()).unwrap();
    assert!(!Adapter::healthcheck(&adapter(), &ctx).await.ok);
}

// ---------- live ----------

/// With `heimdall-holehe` on `PATH` and an address of your own in `HEIMDALL_TEST_EMAIL`, since each
/// service is asked about it.
#[tokio::test]
#[ignore = "live: asks Gravatar and holehe's services about HEIMDALL_TEST_EMAIL"]
async fn canary_an_address_of_your_own() {
    let email = std::env::var("HEIMDALL_TEST_EMAIL").expect("HEIMDALL_TEST_EMAIL: an address of your own");
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ctx = FakeContext::new(&adapter()).with_scratch(dir.path()).with_http(client.clone(), client);
    let summary = run(&ctx, json!({"email": email})).await.unwrap();
    assert!(summary.evidence >= 1 && !summary.message.contains("failed"), "{}", summary.message);
}
