//! The program on the signed media the adapter's tests use (examples/make_fixtures.sh makes them).

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn media(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../adapters/heimdall-adapter-media-c2pa/tests/media")
        .join(name);
    path.to_str().unwrap().to_owned()
}

fn run(args: &[&str]) -> Output {
    // The program under test, not a tool of a run (the root's clippy.toml keeps those to the tool kit).
    #[allow(clippy::disallowed_methods)]
    let mut command = Command::new(env!("CARGO_BIN_EXE_heimdall-c2pa"));
    command.args(args).output().unwrap()
}

fn read(name: &str, mime: &str, trusted: bool) -> Value {
    let (file, ca) = (media(name), media("test_ca.pem"));
    let mut args = vec!["--mime", mime, file.as_str()];
    if trusted {
        args.extend(["--trust", ca.as_str()]);
    }
    let output = run(&args);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(!text.contains("tests/media"), "no host path in the output");
    serde_json::from_str(&text).unwrap()
}

fn failures(report: &Value) -> Vec<String> {
    let codes = report["store"]["validation_results"]["activeManifest"]["failure"].as_array().unwrap();
    codes.iter().map(|c| c["code"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn mv017_a_signed_image_is_valid_and_trusted_only_on_a_known_authority() {
    let report = read("signed.jpg", "image/jpeg", false);
    assert_eq!((report["found"].clone(), report["state"].clone()), (json!(true), json!("valid")));
    assert_eq!(failures(&report), ["signingCredential.untrusted"]);
    assert!(report["certificates"].as_str().unwrap().contains("BEGIN CERTIFICATE"));
    let report = read("signed.jpg", "image/jpeg", true);
    assert_eq!(report["state"], "trusted");
    assert!(failures(&report).is_empty());
}

#[test]
fn mv017_a_changed_picture_is_invalid_even_from_a_trusted_signer() {
    let report = read("tampered.jpg", "image/jpeg", true);
    assert_eq!(report["state"], "invalid");
    assert_eq!(failures(&report), ["assertion.dataHash.mismatch"]);
}

#[test]
fn mv017_video_and_edited_pictures_are_read() {
    assert_eq!(read("signed.mp4", "video/mp4", true)["state"], "trusted");
    let report = read("edited.jpg", "image/jpeg", true);
    assert_eq!(report["state"], "trusted");
    assert_eq!(report["store"]["manifests"].as_object().unwrap().len(), 2);
}

#[test]
fn mv017_files_without_a_manifest_inside_say_why() {
    assert_eq!(read("plain.jpg", "image/jpeg", false), json!({"found": false, "reason": "none"}));
    // Named, never fetched.
    assert_eq!(
        read("remote.jpg", "image/jpeg", false),
        json!({"found": false, "reason": "remote", "remote_url": "https://manifests.example/remote.c2pa"})
    );
    assert_eq!(
        read("test_ca.pem", "video/x-matroska", false),
        json!({"found": false, "reason": "unsupported"})
    );
}

#[test]
fn a_damaged_manifest_is_unreadable_and_not_a_failure() {
    let mut bytes = std::fs::read(media("signed.jpg")).unwrap();
    // Inside the claim: a header that is damaged too leaves nothing to recognise, and reads as none.
    let at = bytes.windows(10).position(|w| w == b"c2pa.claim").unwrap();
    bytes[at + 30..at + 60].fill(0xff);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged");
    std::fs::write(&path, bytes).unwrap();
    let output = run(&["--mime", "image/jpeg", path.to_str().unwrap()]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["reason"], "unreadable", "{report}");
    assert!(!report["message"].as_str().unwrap().is_empty());
}

#[test]
fn the_same_file_gives_the_same_bytes() {
    let file = media("edited.jpg");
    let first = run(&["--mime", "image/jpeg", &file]).stdout;
    for _ in 0..5 {
        assert_eq!(run(&["--mime", "image/jpeg", &file]).stdout, first);
    }
}

#[test]
fn a_sidecar_next_to_the_file_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(media("plain.jpg"), dir.path().join("a.jpg")).unwrap();
    std::fs::write(dir.path().join("a.c2pa"), b"not a manifest").unwrap();
    let output = run(&["--mime", "image/jpeg", dir.path().join("a.jpg").to_str().unwrap()]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["reason"], "none");
}

#[test]
fn wrong_calls_exit_2_and_say_why() {
    let plain = media("plain.jpg");
    let calls: [&[&str]; 5] = [
        &[],
        &[&plain],
        &["--mime", "image/jpeg", "/nowhere"],
        &["--trust", "/nowhere", "--mime", "image/jpeg", &plain],
        &["--mime", "image/jpeg", "--bogus", &plain],
    ];
    for args in calls {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty() && !output.stderr.is_empty(), "{args:?}");
    }
    let version = String::from_utf8(run(&["--version"]).stdout).unwrap();
    assert!(version.starts_with("heimdall-c2pa ") && version.contains("trust list 20"), "{version}");
}
