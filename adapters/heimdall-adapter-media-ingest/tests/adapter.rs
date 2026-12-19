//! The Python adapter's tests (`media_ingest/test_adapter.py`), redone on the Rust test kit:
//! 1. `parse` on the recorded yt-dlp info JSONs and real error outputs (fixtures, 2026-10-03).
//! 2. Contract tests: the adapter drives the fake yt-dlp (`tests/fixtures/fake_ytdlp.py`) as a real
//!    process, so argv, environment, progress, cancellation and evidence capture are exercised.
//! 3. A live canary (`--ignored`): downloads a short public video through the real yt-dlp.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::{call, clients, fixtures, make_ctx, web};
use heimdall_adapter_media_ingest::{
    Classified, Downloaded, IngestInput, adapter, classify_error, item_from_info, parse_progress,
    pick_media_file, scrub_info,
};
use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, ErrorClass, ResolvedRoute, RunContext, check_public_url,
};
use heimdall_core::canonical::sha256_hex;
use serde_json::{Value, json};

const PNG: &str = "89504e470d0a1a0a0000000d4948445200000001000000010806000000\
1f15c4890000000d49444154789c6360000002000100e221bc330000000049454e44ae426082";

fn png() -> Vec<u8> {
    (0..PNG.len()).step_by(2).map(|i| u8::from_str_radix(&PNG[i..i + 2], 16).unwrap()).collect()
}

fn info(name: &str) -> PyJson {
    pyjson::loads(&std::fs::read(fixtures().join(format!("2026-10-03_{name}_info.json"))).unwrap()).unwrap()
}

fn build(name: &str, mime: &str) -> Result<heimdall_adapter_media_ingest::MediaItem, AdapterError> {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    item_from_info(
        &info(name),
        &Downloaded {
            media_sha256: &a,
            mime,
            size: 1,
            source_url: "https://example.org/v",
            metadata_sha256: Some(&b),
            tool: Some("yt-dlp 2026.08.19"),
        },
    )
}

// ---------- parse: platform metadata (MV-008) ----------

#[test]
fn mv008_twitter_metadata() {
    let item = build("twitter", "video/mp4").unwrap();
    assert_eq!(item.platform.as_deref(), Some("Twitter"));
    assert_eq!(item.uploader.as_deref(), Some("SpaceX"));
    assert_eq!(item.uploader_id.as_deref(), Some("SpaceX"));
    assert_eq!(item.uploader_url.as_deref(), Some("https://twitter.com/SpaceX"));
    assert!(item.title.as_deref().unwrap().starts_with("SpaceX - At dawn"));
    assert!(item.description.as_deref().unwrap().contains("Starship"));
    assert_eq!(item.upload_date.as_deref(), Some("2023-12-07"));
    assert_eq!(item.timestamp.as_deref(), Some("2023-12-07T18:09:33Z"));
    assert_eq!(item.webpage_url.as_deref(), Some("https://x.com/SpaceX/status/1732824684683784516"));
    assert_eq!((item.width.unwrap().as_i64(), item.height.unwrap().as_i64()), (Some(1920), Some(1080)));
    assert!((item.duration_s.unwrap() - 114.322).abs() < 1e-9);
    assert_eq!(item.like_count.unwrap().as_i64(), Some(33874));
    assert_eq!(item.repost_count.unwrap().as_i64(), Some(6572));
    assert_eq!((item.kind.as_str(), item.origin.as_str()), ("video", "download"));
}

#[test]
fn mv008_dailymotion_metadata() {
    let item = build("dailymotion", "video/mp4").unwrap();
    assert_eq!(
        (item.platform.as_deref(), item.platform_id.as_deref()),
        (Some("Dailymotion"), Some("x5kesuj"))
    );
    assert_eq!((item.uploader.as_deref(), item.uploader_id.as_deref()), (Some("Deadline"), Some("x1xm8ri")));
    assert_eq!(item.upload_date.as_deref(), Some("2017-05-01"));
    assert_eq!(item.tags, ["hollywood", "celeb", "celebrity", "movies", "red carpet"]);
    assert_eq!(item.vcodec.as_deref(), Some("avc1.42001e"));
    assert_eq!(item.acodec.as_deref(), Some("mp4a.40.2"));
}

#[test]
fn mv008_archiveorg_edge_case_sparse_metadata() {
    let item = build("archiveorg", "video/ogg").unwrap();
    assert_eq!(item.platform.as_deref(), Some("ArchiveOrg"));
    assert!(item.uploader_id.is_none() && item.uploader_url.is_none() && item.view_count.is_none());
    assert_eq!(item.upload_date.as_deref(), Some("2006-02-04"));
    assert!((item.duration_s.unwrap() - 370.2).abs() < 1e-9);
    assert!(item.tags.is_empty());
}

#[test]
fn parse_empty_info_and_bad_values() {
    let raw = pyjson::loads_str(
        r#"{"upload_date": "2023-12-07", "timestamp": "soon", "tags": "x", "width": true}"#,
    )
    .unwrap();
    let a = "a".repeat(64);
    let item = item_from_info(
        &raw,
        &Downloaded {
            media_sha256: &a,
            mime: "image/jpeg",
            size: 1,
            source_url: "https://example.org/i",
            metadata_sha256: None,
            tool: None,
        },
    )
    .unwrap();
    assert_eq!(item.kind, "image");
    assert!(
        item.upload_date.is_none()
            && item.timestamp.is_none()
            && item.tags.is_empty()
            && item.width.is_none()
    );
}

#[test]
fn parse_rejects_non_media_download() {
    assert_eq!(build("twitter", "text/html").unwrap_err().class, ErrorClass::ParseError);
}

#[test]
fn scrub_info_drops_cookies_at_any_depth() {
    let raw = info("archiveorg");
    assert!(raw.get("cookies").is_some());
    let PyJson::Dict(mut items) = raw.clone() else { panic!() };
    items.retain(|(k, _)| *k != "formats");
    items.push((
        pyjson::PyStr::new("formats"),
        pyjson::loads_str(r#"[{"cookies": "a=b", "url": "u"}]"#).unwrap(),
    ));
    let cleaned = scrub_info(&PyJson::Dict(items));
    let text =
        String::from_utf8(heimdall_adapter_media_ingest::parse::canonical_bytes(&cleaned).unwrap()).unwrap();
    assert!(!text.contains("cookies"));
    assert_eq!(cleaned.get("formats"), Some(&pyjson::loads_str(r#"[{"url": "u"}]"#).unwrap()));
    assert_eq!(cleaned.get("title"), raw.get("title"));
}

#[test]
fn parse_progress_lines() {
    assert_eq!(parse_progress("HDPROGRESS 1024 2048 NA"), Some((1024.0, Some(2048.0))));
    assert_eq!(parse_progress("HDPROGRESS 10 NA 4096.5"), Some((10.0, Some(4096.0))));
    assert_eq!(parse_progress("HDPROGRESS NA NA NA"), None);
    assert_eq!(parse_progress("[download] Destination: media.mp4"), None);
}

#[test]
fn pick_media_file_cases() {
    let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        pick_media_file(&names(&["media.info.json", "media.webm"])).unwrap().as_deref(),
        Some("media.webm")
    );
    assert_eq!(pick_media_file(&names(&["media.info.json", "media.mp4.part"])).unwrap(), None);
    let err = pick_media_file(&names(&["media.f1.mp4", "media.f2.m4a", "media.info.json"])).unwrap_err();
    assert_eq!(err.class, ErrorClass::ParseError);
}

#[test]
fn classify_real_ytdlp_errors() {
    let cases: Value =
        serde_json::from_slice(&std::fs::read(fixtures().join("2026-10-03_ytdlp_errors.json")).unwrap())
            .unwrap();
    for case in cases["cases"].as_array().unwrap() {
        let expect = case["expect"].as_str().unwrap();
        let (class, message) = match classify_error(case["stderr"].as_str().unwrap()) {
            Classified::Unsupported(m) => ("Unsupported".to_owned(), m),
            Classified::Error(e) => (e.error_class().to_owned(), e.message),
        };
        assert_eq!(class, expect, "{}", case["name"]);
        assert!(!message.starts_with("ERROR") && message.chars().count() <= 500);
    }
}

#[test]
fn check_url_refuses_internal_hosts() {
    for url in [
        "http://redis:6379/",
        "http://127.0.0.1:8080/api/health",
        "http://10.1.2.3/v.mp4",
        "http://[::1]/",
        "http://169.254.169.254/latest/meta-data",
        "http://api.internal/x",
    ] {
        assert_eq!(check_public_url(url).unwrap_err().class, ErrorClass::InvalidInput, "{url}");
    }
    check_public_url("https://x.com/SpaceX/status/1732824684683784516").unwrap();
    check_public_url("http://93.184.215.14/v.mp4").unwrap();
}

// ---------- contract ----------

fn results(ctx: &FakeContext) -> Vec<Value> {
    ctx.results()
}

#[tokio::test]
async fn mv008_download_captures_media_and_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    let summary = a.run(&ctx, IngestInput::url("https://x.com/SpaceX/status/ok")).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (1, 2));
    assert_eq!(summary.tool_version.as_deref(), Some("yt-dlp 2026.08.19"));
    assert_eq!(ctx.tokens(), 1);
    let captures = ctx.captures();
    let (media, meta) = (&captures[0], &captures[1]);
    let tiny = std::fs::read(fixtures().join("2026-10-03_tiny.mp4")).unwrap();
    assert_eq!(media.sha256, sha256_hex(&tiny));
    assert_eq!(media.options.origin.as_deref(), Some("download"));
    assert_eq!(meta.options.origin.as_deref(), Some("download"));
    assert_eq!(media.options.source_url.as_deref(), Some("https://x.com/SpaceX/status/1732824684683784516"));
    assert_eq!(media.options.original_name.as_deref(), Some("Twitter-1732820284301058052.mp4"));
    let stored = ctx.blob(&meta.sha256).unwrap();
    let stored_info: Value = serde_json::from_slice(&stored).unwrap();
    assert_eq!(stored_info["uploader"], "SpaceX");
    assert!(!String::from_utf8_lossy(&stored).contains("SECRET-SESSION")); // 06 §7

    let items = results(&ctx);
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item["media_sha256"], json!(media.sha256));
    assert_eq!(item["metadata_sha256"], json!(meta.sha256));
    assert_eq!((item["mime"].as_str(), item["kind"].as_str()), (Some("video/mp4"), Some("video")));
    assert_eq!(item["uploader"], "SpaceX");
    assert_eq!(item["source_url"], "https://x.com/SpaceX/status/ok");
    let pcts: Vec<f64> = ctx.progress_calls.lock().unwrap().iter().map(|p| p.0).collect();
    let mut sorted = pcts.clone();
    sorted.sort_by(f64::total_cmp);
    assert_eq!(pcts, sorted);
    assert_eq!(pcts.last(), Some(&100.0));
    assert!(pcts.iter().any(|p| *p > 2.0 && *p < 92.0));
}

/// NFR-008/NFR-009: the process sees the run's proxy and nothing of the worker's environment.
#[tokio::test]
async fn ytdlp_gets_scrubbed_env_and_route_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path()).with_route(ResolvedRoute::new("vpn", Some("http://gluetun:8888")));
    a.run(&ctx, IngestInput::url("https://x.com/a/status/ok")).await.unwrap();
    let rec = call(&ctx);
    let argv: Vec<&str> = rec["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let env = rec["env"].as_object().unwrap();
    let at = argv.iter().position(|a| *a == "--proxy").unwrap();
    assert_eq!(argv[at + 1], "http://gluetun:8888");
    assert_eq!(env["HTTPS_PROXY"], "http://gluetun:8888");
    assert_eq!(env["ALL_PROXY"], "http://gluetun:8888");
    // The test process has CARGO_* variables (cargo sets them); none may reach the tool.
    assert!(std::env::vars().any(|(k, _)| k.starts_with("CARGO")));
    assert!(!env.keys().any(|k| k.starts_with("CARGO") || k.starts_with("HEIMDALL_")));
    assert!(argv.contains(&"--ignore-config") && argv.contains(&"--no-playlist"));
    assert_eq!(&argv[argv.len() - 2..], ["--", "https://x.com/a/status/ok"]);
}

#[tokio::test]
async fn direct_route_forces_no_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    a.run(&ctx, IngestInput::url("https://x.com/a/status/ok")).await.unwrap();
    let rec = call(&ctx);
    let argv: Vec<&str> = rec["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let at = argv.iter().position(|a| *a == "--proxy").unwrap();
    assert_eq!(argv[at + 1], "");
    let env = rec["env"].as_object().unwrap();
    assert!(!env.contains_key("HTTPS_PROXY") && !env.contains_key("https_proxy"));
}

#[tokio::test]
async fn typed_errors() {
    for (mode, class) in [
        ("ratelimit", ErrorClass::RateLimited),
        ("bot", ErrorClass::Blocked),
        ("two", ErrorClass::ParseError),
        ("nofile", ErrorClass::ParseError),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let a = adapter();
        let ctx = make_ctx(&a, tmp.path());
        let err = a.run(&ctx, IngestInput::url(&format!("https://example.org/v/{mode}"))).await.unwrap_err();
        assert_eq!(err.class, class, "{mode}");
        assert!(ctx.results().is_empty() && ctx.captures().is_empty());
    }
}

#[tokio::test]
async fn too_large_is_invalid_input() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    let err = a.run(&ctx, IngestInput::url("https://example.org/v/toolarge")).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("max-filesize"));
}

#[tokio::test]
async fn error_messages_never_contain_the_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx =
        make_ctx(&a, tmp.path()).with_route(ResolvedRoute::new("vpn", Some("http://user:pass@gluetun:8888")));
    let err = a.run(&ctx, IngestInput::url("https://example.org/v/proxyerr")).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert!(!err.message.contains("pass@") && err.message.contains("<proxy>"));
}

async fn wait_for(mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn core005_cancel_kills_ytdlp() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    let run = a.run(&ctx, IngestInput::url("https://example.org/v/hang"));
    let watch = async {
        wait_for(|| ctx.progress_calls.lock().unwrap().last().is_some_and(|p| p.0 > 1.0)).await;
        ctx.cancelled.set();
    };
    let (summary, ()) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(run, watch) }).await.unwrap();
    let summary = summary.unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.captures().is_empty());
}

/// The runner's hard cancel (the run's future dropped) also kills the process.
#[tokio::test]
async fn hard_cancel_leaves_no_ytdlp_running() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    let scratch = tmp.path().join("scratch").join("ytdlp-call.json");
    {
        let run = a.run(&ctx, IngestInput::url("https://example.org/v/hang"));
        let watch = async {
            wait_for(|| scratch.exists()).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        tokio::select! {
            _ = run => panic!("the run should still be going"),
            () = watch => {}
        }
    }
    let pid = i32::try_from(call(&ctx)["pid"].as_i64().unwrap()).unwrap();
    // Killed: gone, or a zombie until the runtime reaps it.
    let mut dead = false;
    for _ in 0..100 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if stat.is_empty() || stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z') {
            dead = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(dead, "yt-dlp {pid} still running");
}

fn image_route(
    url: &str,
    ctype: &str,
    body: Vec<u8>,
    extra: &[(&str, &str)],
) -> HashMap<String, common::Reply> {
    let mut headers = vec![("Content-Type".to_owned(), ctype.to_owned())];
    headers.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    HashMap::from([(url.to_owned(), Some((200, headers, body)))])
}

#[tokio::test]
async fn unsupported_url_falls_back_to_direct_image() {
    let url = "http://images.example.org/unsupported";
    let server = web(image_route(url, "image/png", png(), &[("ETag", "\"x\"")])).await;
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let (follow, no_follow) = clients(&server.proxy);
    let ctx = make_ctx(&a, tmp.path()).with_http(follow, no_follow);
    let summary = a.run(&ctx, IngestInput::url(url)).await.unwrap();
    assert_eq!(summary.evidence, 2);
    let captures = ctx.captures();
    assert_eq!(ctx.blob(&captures[0].sha256).unwrap(), png());
    let descriptor: Value = serde_json::from_slice(&ctx.blob(&captures[1].sha256).unwrap()).unwrap();
    assert_eq!(descriptor["status"], 200);
    assert_eq!(descriptor["headers"]["etag"], "\"x\"");
    assert_eq!(descriptor["egress_route"], "direct");
    let item = &ctx.results()[0];
    assert_eq!((item["kind"].as_str(), item["platform"].as_str()), (Some("image"), Some("direct")));
    assert_eq!(item["mime"], "image/png");
}

#[tokio::test]
async fn unsupported_url_that_is_not_an_image() {
    let url = "http://example.org/page/unsupported";
    let server = web(image_route(url, "text/html", b"<html></html>".to_vec(), &[])).await;
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let (follow, no_follow) = clients(&server.proxy);
    let ctx = make_ctx(&a, tmp.path()).with_http(follow, no_follow);
    let err = a.run(&ctx, IngestInput::url(url)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("unsupported URL"));
    assert!(ctx.captures().is_empty());
}

#[tokio::test]
async fn direct_image_size_limit() {
    let url = "http://images.example.org/big/unsupported";
    let server = web(image_route(url, "image/png", png(), &[])).await;
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let (follow, no_follow) = clients(&server.proxy);
    let mut ctx = make_ctx(&a, tmp.path()).with_http(follow, no_follow);
    ctx.config.insert("max_image_mb".to_owned(), json!(0));
    let err = a.run(&ctx, IngestInput::url(url)).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("larger than"));
}

#[tokio::test]
async fn uploaded_video_is_described_without_network() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = FakeContext::new(&a).with_scratch(tmp.path());
    let mut ev = ctx.add_evidence(&fixtures().join("2026-10-03_tiny.mp4"), "video/mp4", "upload").unwrap();
    ev.original_name = Some("clip.mp4".to_owned());
    ctx.evidence_items.lock().unwrap().insert(ev.reference.sha256.as_str().to_owned(), ev.clone());
    let summary = a.run(&ctx, IngestInput::evidence(ev.reference.sha256.as_str())).await.unwrap();
    let item = &ctx.results()[0];
    assert_eq!(item["media_sha256"], ev.reference.sha256.as_str());
    assert_eq!(
        (item["kind"].as_str(), item["origin"].as_str(), item["title"].as_str()),
        (Some("video"), Some("upload"), Some("clip.mp4"))
    );
    assert_eq!(summary.evidence, 0);
    assert!(ctx.captures().is_empty());
    assert_eq!(ctx.tokens(), 0);
}

#[tokio::test]
async fn uploaded_non_media_and_unknown_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = FakeContext::new(&a).with_scratch(tmp.path());
    let doc = tmp.path().join("notes.txt");
    std::fs::write(&doc, "hello").unwrap();
    let ev = ctx.add_evidence(&doc, "text/plain", "upload").unwrap();
    let err = a.run(&ctx, IngestInput::evidence(ev.reference.sha256.as_str())).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert!(err.message.contains("not a video or image"));
    let err = a.run(&ctx, IngestInput::evidence(&"c".repeat(64))).await.unwrap_err();
    assert!(err.message.contains("no evidence"));
}

#[test]
fn input_needs_exactly_one_source() {
    let msg = |raw: Value| IngestInput::validate(&raw).unwrap_err()[0].msg.clone();
    assert!(msg(json!({})).contains("exactly one"));
    assert!(
        msg(json!({"url": "https://x.com/a", "evidence_sha256": "a".repeat(64)})).contains("exactly one")
    );
    assert!(msg(json!({"url": "file:///etc/passwd"})).contains("URL"));
    assert_eq!(
        IngestInput::validate(&json!({"url": "https://x.com/a b"})).unwrap().url.as_deref(),
        Some("https://x.com/a%20b")
    );
}

#[tokio::test]
async fn internal_url_rejected_before_any_work() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    let err = a.run(&ctx, IngestInput::url("http://redis:6379/")).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert_eq!(ctx.tokens(), 0);
}

#[tokio::test]
async fn healthcheck_reports_the_version() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let ctx = make_ctx(&a, tmp.path());
    let health = a.healthcheck(&ctx).await;
    assert!(health.ok);
    assert_eq!(health.detail.as_deref(), Some("yt-dlp 2026.08.19"));
    let missing = FakeContext::new(&a)
        .with_scratch(tmp.path().join("s2"))
        .with_config(common::config_with("/nonexistent/yt-dlp"));
    let health = adapter().healthcheck(&missing).await;
    assert!(!health.ok);
    assert_eq!(health.detail.as_deref(), Some("yt-dlp is not installed or does not start"));
}

// ---------- live canary ----------

/// A short, public-domain clip on a platform that serves datacenter IPs (2026-10-03).
const CANARY_URL: &str = "https://www.dailymotion.com/video/x5kesuj";

#[tokio::test]
#[ignore = "live: downloads a public video through the real yt-dlp (HEIMDALL_CANARY_PROXY=http://host:port for a route)"]
async fn canary() {
    let tmp = tempfile::tempdir().unwrap();
    let a = adapter();
    let proxy = std::env::var("HEIMDALL_CANARY_PROXY").ok();
    let ctx = FakeContext::new(&a)
        .with_scratch(tmp.path())
        .with_route(ResolvedRoute::new("canary", proxy.as_deref()));
    let summary = a.run(&ctx, IngestInput::url(CANARY_URL)).await.unwrap();
    let item = &ctx.results()[0];
    assert_eq!(summary.evidence, 2);
    assert_eq!(item["kind"], "video");
    assert!(item["uploader"].is_string() && item["upload_date"].is_string());
    let _ = RunContext::run_id(&ctx);
}
