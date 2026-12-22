//! MV-017 and EVD-008 on media signed for these tests (`tools/c2pa/examples/make_fixtures.sh`).
//!
//! The runs on the real `heimdall-c2pa` skip when it isn't on PATH, unless
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1` (CI, which builds it first). What only a stand-in can do
//! (crashes, broken output, cancellation) runs a shell script in its place.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use heimdall_adapter_media_c2pa::{C2paInput, adapter};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn media(name: &str) -> PathBuf {
    PathBuf::from(format!("{}/tests/media/{name}", env!("CARGO_MANIFEST_DIR")))
}

fn installed() -> bool {
    // A probe of the test machine, not of a run: the adapter starts its tool through the tool kit.
    #[allow(clippy::disallowed_methods)]
    let found = Command::new("heimdall-c2pa").arg("--version").output().is_ok_and(|o| o.status.success());
    assert!(
        found || std::env::var("HEIMDALL_TEST_REQUIRE_SERVICES").as_deref() != Ok("1"),
        "heimdall-c2pa is not on PATH (cargo build --manifest-path tools/c2pa/Cargo.toml)"
    );
    found
}

fn context(scratch: &Path, file: &Path, mime: &str, config: &[(&str, &str)]) -> (FakeContext, C2paInput) {
    let mut values = adapter().meta().config.clone();
    for (key, value) in config {
        values.insert((*key).to_owned(), json!(value));
    }
    let ctx = FakeContext::new(&adapter()).with_scratch(scratch.join("scratch")).with_config(values);
    let item = ctx.add_evidence(file, mime, "upload").unwrap();
    let input = C2paInput::validate(&json!({"media_sha256": item.reference.sha256.to_string()})).unwrap();
    (ctx, input)
}

struct Ran {
    result: Value,
    message: String,
    ctx: FakeContext,
    sha: String,
}

async fn run(name: &str, mime: &str, trusted: bool) -> Ran {
    let tmp = tempfile::tempdir().unwrap();
    let ca = media("test_ca.pem");
    let config = [("trust_file", if trusted { ca.to_str().unwrap() } else { "" })];
    let (ctx, input) = context(tmp.path(), &media(name), mime, &config);
    let sha = input.media_sha256.clone();
    let summary = adapter().run(&ctx, input).await.unwrap();
    assert_eq!(summary.results, 1);
    assert_eq!(summary.evidence, i64::try_from(ctx.captures().len()).unwrap());
    Ran { result: ctx.results().remove(0), message: summary.message, ctx, sha }
}

#[tokio::test]
async fn mv017_signer_actions_and_status_of_a_signed_image() {
    if !installed() {
        return;
    }
    let ran = run("signed.jpg", "image/jpeg", true).await;
    let result = &ran.result;
    assert_eq!((result["status"].clone(), result["kind"].clone()), (json!("trusted"), json!("image")));
    let manifest = &result["manifests"][0];
    assert_eq!(manifest["title"], "signed.jpg");
    assert_eq!(manifest["generator"], "Heimdall fixture maker 1.0");
    assert_eq!(manifest["signer"]["name"], "Heimdall test camera");
    assert_eq!(manifest["signer"]["organization"], "Heimdall test");
    assert_eq!(manifest["signer"]["time"], Value::Null);
    assert_eq!(
        manifest["actions"],
        json!([{
            "action": "c2pa.created",
            "when": "2026-12-01T10:00:00Z",
            "software": "Test camera 2.1",
            "source_type": "digitalCapture",
            "description": null,
        }])
    );
    assert_eq!((result["problems"].clone(), result["ai_claimed"].clone()), (json!([]), json!(false)));
    let meaning = result["meaning"].as_str().unwrap();
    assert!(meaning.contains("signer's word") && meaning.contains("revoked was not checked"), "{meaning}");
    assert_eq!(ran.message, "signed by Heimdall test camera, who is on the trust list");
}

#[tokio::test]
async fn evd008_the_whole_report_is_derived_evidence_without_host_paths() {
    if !installed() {
        return;
    }
    let ran = run("signed.jpg", "image/jpeg", true).await;
    let capture = ran.ctx.captures().remove(0);
    assert_eq!(capture.options.derived_from.as_deref(), Some(ran.sha.as_str()));
    assert_eq!(capture.options.mime.as_deref(), Some("application/json"));
    let transform = capture.options.transform.unwrap();
    assert_eq!(transform["tool"], "heimdall-c2pa");
    assert_eq!(transform["args"], json!(["--trust", "<trust file>", "--mime", "image/jpeg", "<file>"]));
    assert_eq!(transform["tool_version"], ran.result["tool"]);
    let blob = ran.ctx.blob(ran.result["evidence"].as_str().unwrap()).unwrap();
    let stored: Value = serde_json::from_slice(&blob).unwrap();
    assert_eq!(stored["state"], "trusted");
    assert!(stored["certificates"].as_str().unwrap().contains("BEGIN CERTIFICATE"));
    assert!(!String::from_utf8(blob).unwrap().contains(env!("CARGO_MANIFEST_DIR")));
}

#[tokio::test]
async fn mv017_an_unknown_signer_is_valid_and_not_trusted() {
    if !installed() {
        return;
    }
    let ran = run("signed.mp4", "video/mp4", false).await;
    assert_eq!((ran.result["status"].clone(), ran.result["kind"].clone()), (json!("valid"), json!("video")));
    assert_eq!(ran.result["problems"][0]["code"], "signingCredential.untrusted");
    assert!(ran.result["meaning"].as_str().unwrap().contains("Anyone can make such a signature"));
}

#[tokio::test]
async fn mv017_a_picture_changed_after_signing_is_invalid() {
    if !installed() {
        return;
    }
    let ran = run("tampered.jpg", "image/jpeg", true).await;
    assert_eq!(ran.result["status"], "invalid");
    assert_eq!(ran.result["problems"][0]["code"], "assertion.dataHash.mismatch");
    assert!(ran.result["meaning"].as_str().unwrap().contains("changed after signing"));
    assert_eq!(ran.message, "Content Credentials of Heimdall test camera failed their checks");
}

#[tokio::test]
async fn mv017_an_edit_shows_the_ai_claim_and_the_picture_it_came_from() {
    if !installed() {
        return;
    }
    let ran = run("edited.jpg", "image/jpeg", true).await;
    let manifests = ran.result["manifests"].as_array().unwrap();
    assert_eq!(manifests.len(), 2);
    assert_eq!(manifests[0]["ingredients"][0]["relationship"], "parentOf");
    assert_eq!(manifests[0]["ingredients"][0]["manifest"], manifests[1]["label"]);
    let actions: Vec<&str> =
        manifests[0]["actions"].as_array().unwrap().iter().map(|a| a["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["c2pa.opened", "c2pa.edited"]);
    assert_eq!(manifests[1]["actions"][0]["source_type"], "digitalCapture");
    assert_eq!(ran.result["ai_claimed"], true);
    assert!(ran.message.ends_with(", AI use declared"));
}

#[tokio::test]
async fn mv017_a_sound_edit_of_a_changed_picture_says_the_original_failed() {
    if !installed() {
        return;
    }
    let ran = run("laundered.jpg", "image/jpeg", true).await;
    // The edit's own signature holds.
    assert_eq!((ran.result["status"].clone(), ran.result["problems"].clone()), (json!("trusted"), json!([])));
    let parent = &ran.result["manifests"][0]["ingredients"][0];
    let codes: Vec<&str> =
        parent["problems"].as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap()).collect();
    assert!(codes.contains(&"assertion.dataHash.mismatch"), "{codes:?}");
    assert!(ran.result["meaning"].as_str().unwrap().contains("had already failed its own checks"));
    assert!(ran.message.contains(", made from a file that failed its checks"), "{}", ran.message);
    // The untouched original has at most a signer the editor didn't know.
    let ran = run("edited.jpg", "image/jpeg", true).await;
    assert!(!ran.result["meaning"].as_str().unwrap().contains("already failed"));
}

#[tokio::test]
async fn mv017_a_missing_manifest_proves_nothing_and_a_remote_one_is_not_fetched() {
    if !installed() {
        return;
    }
    let ran = run("plain.jpg", "image/jpeg", false).await;
    assert_eq!((ran.result["status"].clone(), ran.result["evidence"].clone()), (json!("none"), Value::Null));
    assert!(ran.result["meaning"].as_str().unwrap().contains("proves nothing"));
    assert!(ran.message.contains("proves nothing") && ran.ctx.captures().is_empty());
    let ran = run("remote.jpg", "image/jpeg", false).await;
    assert_eq!(ran.result["status"], "remote");
    assert_eq!(ran.result["remote_url"], "https://manifests.example/remote.c2pa");
    assert!(ran.ctx.captures().is_empty());
}

#[tokio::test]
async fn healthcheck_names_the_tool_and_its_trust_list() {
    if !installed() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ctx = FakeContext::new(&adapter()).with_scratch(tmp.path().join("scratch"));
    let health = adapter().healthcheck(&ctx).await;
    assert!(health.ok && health.detail.unwrap().contains("trust list 20"));
}

// ---- a script in the tool's place ----

/// A tool that answers `--version` and otherwise runs `body`.
fn script(dir: &Path, body: &str) -> String {
    let path = dir.join("tool");
    std::fs::write(&path, format!("#!/bin/sh\n[ \"$1\" = --version ] && echo fake 1 && exit 0\n{body}\n"))
        .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_str().unwrap().to_owned()
}

async fn fails(body: &str) -> (ErrorClass, String) {
    let tmp = tempfile::tempdir().unwrap();
    let bin = script(tmp.path(), body);
    let (ctx, input) = context(tmp.path(), &media("plain.jpg"), "image/jpeg", &[("c2pa_bin", &bin)]);
    let error = adapter().run(&ctx, input).await.unwrap_err();
    assert!(ctx.results().is_empty() && ctx.captures().is_empty());
    (error.class, error.message)
}

#[tokio::test]
async fn a_tool_that_fails_or_prints_something_else_fails_the_run() {
    let (class, message) = fails("echo 'trust file: gone' >&2; exit 2").await;
    assert_eq!(class, ErrorClass::ParseError);
    assert_eq!(message, "heimdall-c2pa failed (exit 2): trust file: gone");
    let (class, message) = fails("kill -SEGV $$").await;
    assert_eq!(class, ErrorClass::ParseError);
    assert!(message.contains("exit -11"), "{message}");
    for body in ["true", "echo '{\"found\": tr'", "echo null", "echo '{\"found\":true,\"state\":\"valid\"}'"]
    {
        let (class, message) = fails(body).await;
        assert_eq!((class, message.as_str()), (ErrorClass::ParseError, "unexpected heimdall-c2pa output"));
    }
    let (class, message) = fails("echo '{\"found\":false,\"reason\":\"unsupported\"}'").await;
    assert_eq!(class, ErrorClass::InvalidInput);
    assert_eq!(message, "Content Credentials can't be read from image/jpeg files");
}

#[tokio::test]
async fn a_missing_tool_is_named() {
    let tmp = tempfile::tempdir().unwrap();
    let config = [("c2pa_bin", "/nowhere/heimdall-c2pa")];
    let (ctx, input) = context(tmp.path(), &media("plain.jpg"), "image/jpeg", &config);
    let error = adapter().run(&ctx, input).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::SourceUnavailable);
    assert!(error.message.contains("is not installed"));
    let health = adapter().healthcheck(&ctx).await;
    assert!(!health.ok);
}

#[tokio::test]
async fn core005_cancelled_run_stops_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = script(tmp.path(), "sleep 60");
    let (ctx, input) = context(tmp.path(), &media("plain.jpg"), "image/jpeg", &[("c2pa_bin", &bin)]);
    ctx.cancelled.set();
    let summary = adapter().run(&ctx, input).await.unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.results().is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn rejects_what_is_not_media_of_the_case() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, input) = context(tmp.path(), &media("test_ca.pem"), "text/plain", &[]);
    let error = adapter().run(&ctx, input).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("not an image or video"));
    let absent = C2paInput { media_sha256: "0".repeat(64) };
    let error = adapter().run(&ctx, absent).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("no evidence"));
}

#[test]
fn the_input_is_a_sha256() {
    let refused = |raw: Value| C2paInput::validate(&raw).unwrap_err().len() == 1;
    assert!(refused(json!([])) && refused(json!({})) && refused(json!({"media_sha256": 1})));
    assert!(refused(json!({"media_sha256": "A".repeat(64)})));
    let input = C2paInput::validate(&json!({"media_sha256": "a".repeat(64)})).unwrap();
    assert_eq!(input.dump(), Some(json!({"media_sha256": "a".repeat(64)})));
    assert_eq!(C2paInput::json_schema()["required"], json!(["media_sha256"]));
}
