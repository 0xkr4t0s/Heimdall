//! The reference's tests (`inv_username/test_adapter.py`), redone: parse tests on the recorded Maigret
//! and Sherlock reports, and contract tests against the reference's scripted stand-ins for both
//! tools (04 §8). Nothing here touches the network.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{bins, calls, config_with, fixtures, make_ctx, wrapper};
use heimdall_adapter_inv_username::parse::{self, AccountHit, SiteLines, Tool};
use heimdall_adapter_inv_username::{PLATFORM_ALIASES, Search, UsernameInput, adapter, workdir};
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, AdapterKind, ErrorClass, ResolvedRoute, RunContext};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const PROXY: &str = "http://user:s3cret@gluetun:8888";

fn maigret_report(name: &str) -> Vec<(pyjson::PyStr, PyJson)> {
    let raw = std::fs::read(fixtures().join(format!("2026-10-12_maigret_{name}.json"))).unwrap();
    match pyjson::loads(&raw).unwrap() {
        PyJson::Dict(pairs) => pairs,
        _ => panic!("not an object"),
    }
}

fn sherlock_csv(name: &str) -> String {
    std::fs::read_to_string(fixtures().join(format!("2026-10-12_sherlock_{name}.csv"))).unwrap()
}

fn by_platform(hits: Vec<AccountHit>) -> std::collections::BTreeMap<String, AccountHit> {
    hits.into_iter().map(|h| (h.platform.clone(), h)).collect()
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

// ---------- parse ----------

#[test]
fn inv001_maigret_hits_carry_parsed_profile_fields() {
    let hits =
        by_platform(parse::maigret_hits(&maigret_report("alice_example"), "alice_example", "username", 0));
    // The "similar" match is dropped.
    assert_eq!(hits.keys().cloned().collect::<Vec<_>>(), ["GitHub", "GitHubGist", "Launchpad", "VK"]);
    let github = &hits["GitHub"];
    assert_eq!(github.profile_url, "https://github.com/alice_example");
    assert_eq!(github.name.as_deref(), Some("Alice Example"));
    assert_eq!(github.bio.as_deref(), Some("Open source tinkerer"));
    assert_eq!(github.location.as_deref(), Some("Berlin, Germany"));
    assert_eq!(github.avatar_url.as_deref(), Some("https://avatars.githubusercontent.com/u/583231?v=4"));
    assert_eq!(github.created_at.as_deref(), Some("2014-03-02T10:11:12Z"));
    assert_eq!(github.links, ["https://alice.example.org/", "https://twitter.com/alice_example"]);
    assert_eq!(github.discovered.0, pairs(&[("alice_example", "username"), ("alice-dev", "username")]));
    assert!(github.fields.get("_extractor").is_none() && github.fields.get("username").is_none());
    assert!(hits["GitHubGist"].fields.is_empty() && hits["GitHubGist"].discovered.is_empty());
    assert_eq!(hits["VK"].discovered.0, pairs(&[("12345678", "vk_id")]));
}

#[test]
fn inv001_maigret_empty_report() {
    assert!(parse::maigret_hits(&[], "nobody", "username", 0).is_empty());
}

#[test]
fn inv001_sherlock_hits_use_maigret_platform_names() {
    let (hits, counts) = parse::sherlock_hits(&sherlock_csv("alice_example"), "alice_example", 0);
    // "Hugging Face" in Sherlock.
    assert_eq!(
        hits.iter().map(|h| h.platform.as_str()).collect::<Vec<_>>(),
        ["GitHub", "Launchpad", "HuggingFace"]
    );
    assert_eq!((counts.checked, counts.found, counts.errors), (5, 3, 1));
    assert!(hits.iter().all(|h| h.found_by == [Tool::Sherlock] && h.fields.is_empty()));
}

#[test]
fn inv001_sherlock_report_without_hits() {
    let header = "username,name,url_main,url_user,exists,http_status,response_time_s\n";
    let (hits, counts) =
        parse::sherlock_hits(&format!("{header}x,Reddit,https://r/,https://r/x,Unknown,?,\n"), "x", 0);
    assert!(hits.is_empty());
    assert_eq!(counts.error_ratio(), 1.0);
}

#[test]
fn inv001_merge_by_platform_keeps_maigret_fields() {
    let m = parse::maigret_hits(&maigret_report("alice_example"), "alice_example", "username", 0);
    let (s, _) = parse::sherlock_hits(&sherlock_csv("alice_example"), "alice_example", 0);
    // Sherlock first: Maigret's fields still win.
    let merged = by_platform(parse::merge(&[s, m].concat()));
    assert_eq!(
        merged.keys().cloned().collect::<Vec<_>>(),
        ["GitHub", "GitHubGist", "HuggingFace", "Launchpad", "VK"]
    );
    let github = &merged["GitHub"];
    assert_eq!(github.found_by, [Tool::Maigret, Tool::Sherlock]);
    assert_eq!(github.name.as_deref(), Some("Alice Example"));
    assert_eq!(github.profile_url, "https://github.com/alice_example");
    assert_eq!(github.profile_urls.get(Tool::Maigret), Some("https://github.com/alice_example"));
    assert_eq!(github.profile_urls.get(Tool::Sherlock), Some("https://www.github.com/alice_example"));
    assert_eq!(merged["HuggingFace"].found_by, [Tool::Sherlock]);
}

#[test]
fn merge_ignores_case() {
    let a = AccountHit::new("GitHub", "Alice", "https://github.com/Alice", Tool::Maigret, "Alice", 0);
    let mut b = a.clone();
    b.platform = "github".to_owned();
    b.username = "alice".to_owned();
    b.found_by = vec![Tool::Sherlock];
    assert_eq!(parse::merge(&[a, b]).len(), 1);
}

#[test]
fn site_lines_count_checks_errors_and_hits() {
    let mut lines = SiteLines::default();
    for raw in [
        "[-] Starting a search on top 4 sites from the Maigret database...",
        "[*] Checking username alice on:",
        "\x1b[1K\r\x1b[1m\x1b[32m[+] GitHubGist [GitHub]: https://gist.github.com/alice",
        " \u{251c}\u{2500}fullname: Alice",
        "[-] Reddit: Not found!",
        "[?] Twitter: Unexpected error: 403, message='Forbidden'",
        "[-] Codeberg: Proxy Error ",
        "[-] JSON simple report for alice saved in /tmp/x",
        "[!] Too many errors of type \"Unexpected\" (50.0%)",
    ] {
        parse::site_line(&parse::clean_line(raw), &mut lines);
    }
    assert_eq!(lines.total.as_ref().map(|t| t.digits.as_str()), Some("4"));
    assert_eq!((lines.checked, lines.found, lines.errors), (4, 1, 2));
    assert!(lines.error_samples[0].starts_with("Twitter: Unexpected error"));
}

#[test]
fn check_username_accepts() {
    for (raw, clean) in [("alice", "alice"), (" @Alice.B ", "Alice.B"), ("a:b", "a:b")] {
        assert_eq!(parse::check_username(raw).unwrap(), clean);
    }
}

#[test]
fn check_username_refuses() {
    let long = "x".repeat(101);
    for raw in ["", "@", "a b", "#tag", "a{?}", "a/b", "a\\b", "a\x00b", "a\x1bb", long.as_str()] {
        assert!(parse::check_username(raw).unwrap_err().contains("username"), "{raw:?}");
    }
}

#[test]
fn platform_aliases_are_names() {
    assert_eq!(PLATFORM_ALIASES["Codeberg"], "codeberg.org");
    assert!(PLATFORM_ALIASES.iter().all(|(k, v)| k != v));
}

#[test]
fn input_model() {
    let input = UsernameInput::validate(&json!({"username": "@alice"})).unwrap();
    assert_eq!(input.dump().unwrap(), json!({"username": "alice", "depth": 1, "sherlock": true}));
    assert!(UsernameInput::validate(&json!({"username": "alice", "depth": 4})).is_err());
    assert!(UsernameInput::validate(&json!({"username": "two words"})).is_err());
}

#[test]
fn graph007_pivots_from_accounts() {
    let a = adapter();
    let meta = Adapter::meta(&a);
    assert_eq!(meta.pivot.get("UserAccount").map(String::as_str), Some("username"));
    assert_eq!(meta.pivot.len(), 1);
    assert_eq!(meta.kind, AdapterKind::Tool);
    assert_eq!(meta.egress.default_route, "vpn");
}

// ---------- contract ----------

fn results(ctx: &FakeContext) -> Vec<Value> {
    ctx.results()
}

fn result_by_platform(ctx: &FakeContext) -> std::collections::BTreeMap<String, Value> {
    results(ctx).into_iter().map(|r| (r["platform"].as_str().unwrap().to_owned(), r)).collect()
}

fn accounts(
    ctx: &FakeContext,
) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>> {
    ctx.entities()
        .into_values()
        .filter(|e| e.schema == "UserAccount")
        .map(|e| (e.props["service"][0].clone(), e.props))
        .collect()
}

fn searched_ids(ctx: &FakeContext) -> Vec<String> {
    calls(ctx, "maigret")
        .iter()
        .map(|c| {
            std::fs::read_to_string(Path::new(c["cwd"].as_str().unwrap()).join("ids.txt"))
                .unwrap()
                .trim()
                .to_owned()
        })
        .collect()
}

fn logged(ctx: &FakeContext, event: &str) -> usize {
    ctx.log_lines().iter().filter(|(_, e, _)| e == event).count()
}

#[tokio::test]
async fn inv001_sweep_emits_merged_accounts_with_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    let summary = a.run(&ctx, UsernameInput::new("alice_example", 0, true)).await.unwrap();

    assert_eq!(summary.tool_version.as_deref(), Some("maigret 0.6.6, sherlock 0.16.2"));
    assert_eq!((summary.results, summary.evidence), (5, 2));
    let hits = result_by_platform(&ctx);
    assert_eq!(
        hits.keys().cloned().collect::<Vec<_>>(),
        ["GitHub", "GitHubGist", "HuggingFace", "Launchpad", "VK"]
    );
    assert_eq!(hits["GitHub"]["found_by"], json!(["maigret", "sherlock"]));
    assert!(hits.values().all(|h| h["entity_id"].is_string()));

    // The kept reports are exactly what the tools wrote.
    let maigret_sha = hits["GitHub"]["evidence"]["maigret"].as_str().unwrap().to_owned();
    let sherlock_sha = hits["GitHub"]["evidence"]["sherlock"].as_str().unwrap().to_owned();
    let kept: Value = serde_json::from_slice(&ctx.blob(&maigret_sha).unwrap()).unwrap();
    let recorded: Value = serde_json::from_slice(
        &std::fs::read(fixtures().join("2026-10-12_maigret_alice_example.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(kept, recorded);
    assert_eq!(String::from_utf8(ctx.blob(&sherlock_sha).unwrap()).unwrap(), sherlock_csv("alice_example"));

    let graph = accounts(&ctx);
    assert_eq!(graph.keys().collect::<Vec<_>>(), hits.keys().collect::<Vec<_>>());
    let github = &graph["GitHub"];
    assert_eq!(github["username"], ["alice_example"]);
    assert_eq!(github["name"], ["Alice Example"]);
    assert_eq!(github["address"], ["Berlin, Germany"]);
    // As FtM's date type keeps it.
    assert_eq!(github["createdAt"], ["2014-03-02T10:11"]);
    let mut urls = github["sourceUrl"].clone();
    urls.sort();
    assert_eq!(urls, ["https://github.com/alice_example", "https://www.github.com/alice_example"]);
    assert_eq!(graph["VK"]["country"], ["de"]);
    // "not a date" is skipped, and the rest kept.
    assert!(!graph["Launchpad"].contains_key("createdAt"));
    assert!(logged(&ctx, "inv_username.value_skipped") > 0);

    // 03 §6: parsed profiles 0.8, bare hits 0.6; each tool's statements cite its own report.
    let conf = |service: &str, sha: &str| {
        ctx.emits()
            .iter()
            .find(|e| {
                e.schema == "UserAccount"
                    && e.props.get("service") == [service.to_owned()]
                    && e.options.evidence.as_ref().is_some_and(|r| r.sha256.as_str() == sha)
            })
            .and_then(|e| e.options.confidence)
    };
    assert_eq!(conf("GitHub", &maigret_sha), Some(0.8));
    assert_eq!(conf("GitHub", &sherlock_sha), Some(0.6));
    assert_eq!(conf("GitHubGist", &maigret_sha), Some(0.6));

    // Links on the profile become web results joined to the account.
    let entities = ctx.entities();
    let pages: std::collections::BTreeMap<String, String> = entities
        .values()
        .filter(|e| e.schema == "HdWebResult")
        .map(|e| (e.props["canonicalUrl"][0].clone(), e.id.clone()))
        .collect();
    assert_eq!(
        pages.keys().collect::<Vec<_>>(),
        ["https://alice.example.org/", "https://twitter.com/alice_example"]
    );
    let mut links: Vec<(String, String)> = entities
        .values()
        .filter(|e| e.schema == "HdProfileLink")
        .map(|e| (e.props["account"][0].clone(), e.props["page"][0].clone()))
        .collect();
    links.sort();
    let account = hits["GitHub"]["entity_id"].as_str().unwrap().to_owned();
    let mut want: Vec<(String, String)> = pages.values().map(|p| (account.clone(), p.clone())).collect();
    want.sort();
    assert_eq!(links, want);

    // One rate token per tool run; the tools work offline-first and never recurse on their own.
    assert_eq!(ctx.tokens(), 2);
    let maigret = calls(&ctx, "maigret");
    assert_eq!(maigret.len(), 1);
    let argv: Vec<&str> =
        maigret[0]["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    for flag in ["--no-recursion", "--no-autoupdate", "--print-errors", "--print-not-found"] {
        assert!(argv.contains(&flag), "{flag}");
    }
    assert_eq!(searched_ids(&ctx), ["username:alice_example"]);
    let sherlock = calls(&ctx, "sherlock");
    assert_eq!(sherlock.len(), 1);
    let argv: Vec<&str> =
        sherlock[0]["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(argv.contains(&"--local"));
    assert_eq!(&argv[argv.len() - 2..], ["--", "alice_example"]);
    assert!(!argv.contains(&"--nsfw"));
}

#[tokio::test]
async fn inv002_recursion_follows_found_identifiers() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    let summary = a.run(&ctx, UsernameInput::new("alice_example", 1, true)).await.unwrap();

    assert_eq!(searched_ids(&ctx), ["username:alice_example", "username:alice-dev", "vk_id:12345678"]);
    // Usernames only.
    let sherlocked: Vec<String> = calls(&ctx, "sherlock")
        .iter()
        .map(|c| c["argv"].as_array().unwrap().last().unwrap().as_str().unwrap().to_owned())
        .collect();
    assert_eq!(sherlocked, ["alice_example", "alice-dev"]);
    assert!(summary.message.contains("3 identifiers searched"));
    let codeberg = results(&ctx).into_iter().find(|h| h["platform"] == "codeberg.org").unwrap();
    assert_eq!(codeberg["depth"], 1);
    assert_eq!(codeberg["searched"], "alice-dev");
    assert_eq!(codeberg["found_by"], json!(["maigret", "sherlock"]));
    // Depth 1 stops here.
    assert_eq!(codeberg["discovered"], json!({"alice-dev": "username", "alice3": "username"}));
}

#[tokio::test]
async fn inv002_depth_and_identifier_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    a.run(&ctx, UsernameInput::new("alice_example", 2, false)).await.unwrap();
    assert!(calls(&ctx, "sherlock").is_empty());
    assert_eq!(searched_ids(&ctx).last().unwrap(), "username:alice3");

    let a = adapter();
    let ctx = make_ctx(&a, &tmp.path().join("limited"), &[("max_identifiers", json!(2))]);
    a.run(&ctx, UsernameInput::new("alice_example", 3, false)).await.unwrap();
    assert_eq!(calls(&ctx, "maigret").len(), 2);
}

#[tokio::test]
async fn tools_get_the_route_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]).with_route(ResolvedRoute::new("vpn", Some(PROXY)));
    a.run(&ctx, UsernameInput::new("alice_example", 0, true)).await.unwrap();
    let all = [calls(&ctx, "maigret"), calls(&ctx, "sherlock")].concat();
    assert_eq!(all.len(), 2);
    for call in all {
        let argv: Vec<&str> = call["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let at = argv.iter().position(|a| *a == "--proxy").unwrap();
        assert_eq!(argv[at + 1], PROXY);
        assert_eq!(call["env"]["HTTPS_PROXY"], PROXY);
        // Nothing of the worker's environment (cargo's own variables stand in for secrets).
        let env = call["env"].as_object().unwrap();
        assert!(!env.keys().any(|k| k.starts_with("HEIMDALL_") || k.starts_with("CARGO")), "{env:?}");
    }
}

#[tokio::test]
async fn direct_route_passes_no_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    a.run(&ctx, UsernameInput::new("nobody", 0, true)).await.unwrap();
    let argv = &calls(&ctx, "maigret")[0]["argv"];
    assert!(!argv.as_array().unwrap().contains(&json!("--proxy")));
    assert!(results(&ctx).is_empty() && ctx.entities().is_empty());
}

#[tokio::test]
async fn a_failed_search_fails_closed_without_the_proxy() {
    for username in ["offline", "crash"] {
        let tmp = tempfile::tempdir().unwrap();
        let a = adapter();
        let ctx = make_ctx(&a, tmp.path(), &[]).with_route(ResolvedRoute::new("vpn", Some(PROXY)));
        let err = a.run(&ctx, UsernameInput::new(username, 0, true)).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::SourceUnavailable, "{username}");
        assert!(!err.message.contains("s3cret") && err.message.contains("<proxy>"), "{}", err.message);
        assert!(results(&ctx).is_empty());
    }
}

#[tokio::test]
async fn missing_report_is_a_parse_error() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    let err = a.run(&ctx, UsernameInput::new("noreport", 0, true)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::ParseError);
}

#[tokio::test]
async fn sherlock_failing_keeps_maigret_hits() {
    let tmp = tempfile::tempdir().unwrap();
    let (maigret, _) = bins(&tmp.path().join("bin"));
    let failing = wrapper(&tmp.path().join("bin"), "sherlock-fail", "fake_sherlock.py", &["--fail"], &[]);
    let a = adapter();
    let ctx = FakeContext::new(&a).with_scratch(tmp.path().join("scratch")).with_config(config_with(
        &maigret,
        &failing,
        &[],
    ));
    let summary = a.run(&ctx, UsernameInput::new("alice_example", 0, true)).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (4, 1));
    assert!(results(&ctx).iter().all(|h| h["found_by"] == json!(["maigret"])));
    assert!(logged(&ctx, "inv_username.sherlock_failed") > 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core005_cancel_stops_the_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let a = Arc::new(adapter());
    let ctx = Arc::new(make_ctx(&a, tmp.path(), &[]));
    let (a2, ctx2) = (a.clone(), ctx.clone());
    let task = tokio::spawn(async move { a2.run(ctx2.as_ref(), UsernameInput::new("hang", 0, true)).await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    let started = Instant::now();
    ctx.cancelled.set();
    let summary = tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap().unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn healthcheck_reports_both_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let health = a.healthcheck(&make_ctx(&a, tmp.path(), &[])).await;
    assert!(health.ok);
    assert_eq!(health.detail.as_deref(), Some("maigret 0.6.6, sherlock 0.16.2"));

    let missing = tmp.path().join("nope").to_string_lossy().into_owned();
    let a = adapter();
    let ctx = FakeContext::new(&a).with_scratch(tmp.path().join("scratch2")).with_config(config_with(
        &missing,
        "x",
        &[],
    ));
    assert!(!a.healthcheck(&ctx).await.ok);
}

#[tokio::test]
#[ignore = "live: a real sweep with the pinned tools on PATH"]
async fn live_canary() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let mut config = Adapter::meta(&a).config.clone();
    config.insert("top_sites".to_owned(), json!(50));
    let ctx = FakeContext::new(&a).with_scratch(tmp.path().join("scratch")).with_config(config);
    a.run(&ctx, UsernameInput::new("torvalds", 0, true)).await.unwrap();
    let platforms: Vec<String> =
        results(&ctx).iter().map(|h| h["platform"].as_str().unwrap().to_lowercase()).collect();
    assert!(platforms.iter().any(|p| ["github", "githubgist", "gitlab"].contains(&p.as_str())));
}

#[tokio::test]
async fn sherlock_missing_runs_maigret_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let (maigret, _) = bins(&tmp.path().join("bin"));
    let absent = tmp.path().join("not-installed").to_string_lossy().into_owned();
    let a = adapter();
    let ctx = FakeContext::new(&a).with_scratch(tmp.path().join("scratch")).with_config(config_with(
        &maigret,
        &absent,
        &[],
    ));
    let summary = a.run(&ctx, UsernameInput::new("alice_example", 0, true)).await.unwrap();
    assert_eq!(summary.tool_version.as_deref(), Some("maigret 0.6.6"));
    assert_eq!(summary.results, 4);
}

#[tokio::test]
async fn inv002_a_failing_hop_is_skipped_and_reports_never_mix() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    let summary = a.run(&ctx, UsernameInput::new("bob_example", 1, false)).await.unwrap();

    assert_eq!(
        searched_ids(&ctx),
        ["username:bob_example", "username:crash", "username:noreport", "username:a+b", "username:a_b"]
    );
    // One directory per search.
    let dirs: std::collections::BTreeSet<String> =
        calls(&ctx, "maigret").iter().map(|c| c["cwd"].as_str().unwrap().to_owned()).collect();
    assert_eq!(dirs.len(), 5);
    let found: std::collections::BTreeSet<(String, String)> = results(&ctx)
        .iter()
        .map(|h| (h["searched"].as_str().unwrap().to_owned(), h["username"].as_str().unwrap().to_owned()))
        .collect();
    // a_b's own report, not a+b's.
    let want: std::collections::BTreeSet<(String, String)> = [("bob_example", "bob_example"), ("a_b", "a_b")]
        .iter()
        .map(|(s, u)| ((*s).to_owned(), (*u).to_owned()))
        .collect();
    assert_eq!(found, want);
    assert!(summary.message.contains("searches that failed: crash, noreport"), "{}", summary.message);
    assert_eq!(logged(&ctx, "inv_username.search_failed"), 2);
    // The reports of the searches that worked.
    assert_eq!(summary.evidence, 3);
}

#[tokio::test]
async fn output_without_site_lines_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    let err = a.run(&ctx, UsernameInput::new("garbled", 0, true)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert!(err.message.contains("none of its output named a site"), "{}", err.message);
}

#[tokio::test]
async fn a_leftover_workdir_from_an_earlier_attempt_is_cleared() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path(), &[]);
    let scratch = ctx.scratch_dir().unwrap();
    let search =
        Search { value: "bob_example".to_owned(), id_type: "username".to_owned(), depth: 0, index: 0 };
    let stale = scratch.join("maigret-00").join("reports").join("report_bob_example_simple.json");
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    std::fs::write(&stale, "{}").unwrap();
    let path = workdir(&scratch, Tool::Maigret, &search).await;
    assert_eq!(path, scratch.join("maigret-00"));
    assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
}
