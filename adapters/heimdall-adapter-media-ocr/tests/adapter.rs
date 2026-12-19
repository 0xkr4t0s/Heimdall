//! media_ocr tests (08 §3 Media), the reference's `test_adapter.py` redone: MV-016 on a sign in
//! English, Russian and Arabic, through real Tesseract (CI installs it with the eng, rus and ara
//! data; without it these are skipped locally unless `HEIMDALL_TEST_REQUIRE_SERVICES=1`), plus the
//! pure parts on its recorded TSV and the tool cache and health check on the fake Tesseract.
//!
//! Fixtures (made 2026-10-10, copied from the reference):
//! - `2026-10-10_street_sign.jpg`: 960x540, a blue sign on a striped background reading
//!   "MAIN STREET 42", "улица Ленина" and "شارع الملك فيصل".
//! - `2026-10-10_no_text_frame.jpg`: a keyframe with no text.
//! - `*.tsv`: `tesseract <image> <base> -l eng+rus+ara --psm 3 tsv` on those (Tesseract 5.3.4).
//! - `images/small.png` and `images/rot6.jpg`: the sign at 320x180 and stored turned with EXIF
//!   orientation 6, as the reference's tests make them (written by the parity generator).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr)]

use std::path::{Path, PathBuf};

use heimdall_adapter_media_ocr::{
    OcrInput, OcrText, adapter, lines_of, parse_languages, parse_tsv, scale_for, split_languages,
    tesseract_argv, text_of,
};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass, RunSummary};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SIGN_LINES: [&str; 3] = ["MAIN STREET 42", "улица Ленина", "شارع الملك فيصل"];

fn fixtures() -> PathBuf {
    PathBuf::from(format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")))
}

fn sign() -> PathBuf {
    fixtures().join("2026-10-10_street_sign.jpg")
}

/// Whether real Tesseract can run here; without it a test is skipped, unless CI requires it.
fn tesseract_here() -> bool {
    let found = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("tesseract").is_file()));
    if !found {
        assert!(
            std::env::var("HEIMDALL_TEST_REQUIRE_SERVICES").as_deref() != Ok("1"),
            "tesseract is not installed (apt-get install tesseract-ocr tesseract-ocr-eng tesseract-ocr-rus tesseract-ocr-ara)"
        );
        eprintln!("skipped: tesseract is not installed");
    }
    found
}

fn context(tmp: &Path, path: &Path, mime: &str) -> (FakeContext, String) {
    let ctx = FakeContext::new(&adapter()).with_scratch(tmp.join("scratch"));
    let sha = ctx.add_evidence(path, mime, "upload").unwrap().reference.sha256.to_string();
    (ctx, sha)
}

fn result(ctx: &FakeContext) -> OcrText {
    serde_json::from_value(ctx.results()[0].clone()).unwrap()
}

fn texts(result: &OcrText) -> Vec<&str> {
    result.lines.iter().map(|l| l.text.as_str()).collect()
}

// ---- pure parts ----

#[test]
fn mv016_lines_from_tesseract_tsv_in_three_scripts() {
    let words = parse_tsv(&std::fs::read_to_string(fixtures().join("2026-10-10_street_sign.tsv")).unwrap());
    let lines = lines_of(&words, 1.0, 40.0);
    // The bidi marks around the Arabic are gone.
    assert_eq!(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), SIGN_LINES);
    assert!(lines.iter().all(|l| l.confidence > 85.0));
    assert_eq!(lines[0].bbox, (189, 134, 583, 49));
    assert_eq!(text_of(&lines), SIGN_LINES.join("\n"));
}

#[test]
fn no_text_and_low_confidence_noise_are_dropped() {
    let no_text = std::fs::read_to_string(fixtures().join("2026-10-10_no_text_frame.tsv")).unwrap();
    assert_eq!(lines_of(&parse_tsv(&no_text), 1.0, 0.0), []);
    let header =
        "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext";
    let rows = [
        "5\t1\t1\t1\t1\t1\t10\t10\t30\t20\t22.5\tll1", // low confidence
        "5\t1\t2\t1\t1\t1\t10\t40\t30\t20\t91.0\t~—",  // no letters or digits
        "5\t1\t3\t1\t1\t1\t10\t70\t30\t20\t-1\tx",     // not a word
        "5\t1\t4\t1\t1\t1\t20\t100\t60\t20\t88.0\tOK",
    ];
    let lines = lines_of(&parse_tsv(&[header, rows[0], rows[1], rows[2], rows[3]].join("\n")), 2.0, 40.0);
    let found: Vec<_> = lines.iter().map(|l| (l.text.as_str(), l.bbox)).collect();
    assert_eq!(found, [("OK", (10, 50, 30, 10))]); // boxes scaled back
}

#[test]
fn arguments_languages_and_scaling() {
    assert_eq!(
        tesseract_argv("tesseract", "/i.png", "/o", "eng+ara", 3),
        ["tesseract", "/i.png", "/o", "-l", "eng+ara", "--psm", "3", "tsv"]
    );
    assert_eq!(split_languages("eng+rus+ara").unwrap(), ["eng", "rus", "ara"]);
    assert!(split_languages("eng; rm -rf /").unwrap_err().contains("look like eng"));
    let listing =
        "List of available languages in \"/usr/share/tesseract-ocr/5/tessdata/\" (3):\nara\neng\nosd\n";
    assert_eq!(parse_languages(listing).into_iter().collect::<Vec<_>>(), ["ara", "eng", "osd"]);
    assert_eq!(scale_for(320, 180, 480, 4), 3);
    assert_eq!(scale_for(1920, 1080, 480, 4), 1);
    assert_eq!(scale_for(40, 20, 480, 4), 4);
}

// ---- the adapter with real Tesseract ----

#[tokio::test]
async fn mv016_reads_latin_cyrillic_and_arabic() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &sign(), "image/jpeg");
    let summary = adapter().run(&ctx, OcrInput::new(&sha)).await.unwrap();
    assert!(summary.results == 1 && summary.evidence == 1);
    assert!(summary.tool_version.as_deref().unwrap().starts_with("tesseract "));
    let result = result(&ctx);
    assert_eq!(texts(&result), SIGN_LINES);
    assert_eq!(result.languages, ["eng", "rus", "ara"]);
    assert!(result.mean_confidence.unwrap() > 85.0);
}

#[tokio::test]
async fn evd008_text_is_derived_evidence_with_its_transform() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &sign(), "image/jpeg");
    adapter().run(&ctx, OcrInput::new(&sha)).await.unwrap();
    let result = result(&ctx);
    let text_sha = result.text_sha256.clone().unwrap();
    let capture = &ctx.captures()[0];
    assert_eq!(capture.options.derived_from.as_deref(), Some(sha.as_str()));
    assert_eq!(capture.options.mime.as_deref(), Some("text/plain"));
    let transform = Value::Object(capture.options.transform.clone().unwrap());
    assert_eq!((&transform["op"], &transform["tool"]), (&json!("ocr"), &json!("tesseract")));
    assert_eq!(
        transform["params"],
        json!({"languages": "eng+rus+ara", "psm": 3, "min_confidence": 40.0, "scale": 1})
    );
    let blob = ctx.blob(&text_sha).unwrap();
    assert_eq!(String::from_utf8(blob.clone()).unwrap(), format!("{}\n", result.text));
    assert_eq!(hex::encode(Sha256::digest(&blob)), text_sha);
}

#[tokio::test]
async fn small_keyframe_is_enlarged_and_boxes_are_in_its_own_pixels() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &fixtures().join("images/small.png"), "image/png");
    adapter().run(&ctx, OcrInput::new(&sha).with_languages("eng+rus")).await.unwrap();
    let result = result(&ctx);
    assert_eq!(ctx.captures()[0].options.transform.as_ref().unwrap()["params"]["scale"], json!(3));
    assert_eq!(texts(&result)[..2], SIGN_LINES[..2]);
    let (left, top, width, height) = result.lines[0].bbox;
    assert!(
        50 < left && left < 80 && 35 < top && top < 55 && width < 320 && height < 30,
        "{:?}",
        result.lines[0]
    );
}

#[tokio::test]
async fn exif_orientation_is_applied_before_reading() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &fixtures().join("images/rot6.jpg"), "image/jpeg");
    adapter().run(&ctx, OcrInput::new(&sha).with_languages("eng")).await.unwrap();
    assert_eq!(result(&ctx).lines[0].text, "MAIN STREET 42");
}

#[tokio::test]
async fn image_without_text_gives_an_empty_result_and_no_evidence() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &fixtures().join("2026-10-10_no_text_frame.jpg"), "image/jpeg");
    let summary = adapter().run(&ctx, OcrInput::new(&sha)).await.unwrap();
    let result = result(&ctx);
    assert!(result.text.is_empty() && result.text_sha256.is_none());
    assert_eq!((summary.evidence, ctx.captures().len(), summary.message.as_str()), (0, 0, "no text found"));
}

#[tokio::test]
async fn rejects_what_is_not_an_image_of_the_case_or_unknown_languages() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &sign(), "image/jpeg");
    let refused = |r: Result<RunSummary, heimdall_adapter_sdk::AdapterError>, part: &str| {
        let e = r.unwrap_err();
        assert_eq!(e.class, ErrorClass::InvalidInput);
        assert!(e.message.contains(part), "{e}");
    };
    refused(adapter().run(&ctx, OcrInput::new(&"0".repeat(64))).await, "no evidence");
    refused(
        adapter().run(&ctx, OcrInput::new(&sha).with_languages("eng+xyz")).await,
        "no Tesseract data for xyz",
    );
    let note = tmp.path().join("note.txt");
    std::fs::write(&note, "not an image").unwrap();
    let item = ctx.add_evidence(&note, "text/plain", "upload").unwrap();
    refused(adapter().run(&ctx, OcrInput::new(&item.reference.sha256.to_string())).await, "not an image");
    let broken = tmp.path().join("broken.jpg");
    std::fs::write(&broken, [&[0xFF_u8, 0xD8, 0xFF][..], &[0; 64]].concat()).unwrap();
    // Not native, so the image has to be opened.
    let item = ctx.add_evidence(&broken, "image/heic", "upload").unwrap();
    refused(
        adapter().run(&ctx, OcrInput::new(&item.reference.sha256.to_string())).await,
        "can't read this image",
    );
}

#[tokio::test]
async fn core005_cancelled_run_stops_cleanly() {
    if !tesseract_here() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &sign(), "image/jpeg");
    ctx.cancelled.set();
    let summary = adapter().run(&ctx, OcrInput::new(&sha)).await.unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.captures().is_empty() && ctx.results().is_empty());
}

// ---- the tool cache and health check, on the fake Tesseract ----

/// A context whose `tesseract_bin` is a link to the fake under its own path (the cache is keyed by
/// the binary, so each test has its own).
fn fake_context(tmp: &Path, version: Option<&str>, langs: &str) -> FakeContext {
    let scratch = tmp.join("scratch");
    std::fs::create_dir_all(scratch.join("fake")).unwrap();
    if let Some(version) = version {
        std::fs::write(scratch.join("fake/version"), version).unwrap();
    } else {
        std::fs::write(scratch.join("fake/version_rc"), "1").unwrap();
    }
    std::fs::write(scratch.join("fake/langs"), langs).unwrap();
    let bin = tmp.join("tesseract");
    // A link, not a copy: running a file just written races with other tests forking (a child holds
    // the write handle until its exec), which fails with ETXTBSY ("executable file busy").
    std::os::unix::fs::symlink(fixtures().join("fake-tesseract"), &bin).unwrap();
    let mut config = adapter().meta().config.clone();
    config.insert("tesseract_bin".to_owned(), json!(bin.to_string_lossy()));
    FakeContext::new(&adapter()).with_scratch(scratch).with_config(config)
}

#[tokio::test]
async fn nfr012_health_names_the_version_and_languages_but_osd() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx =
        fake_context(tmp.path(), Some("tesseract 5.3.4\n leptonica\n"), "List (3):\nrus\nosd\nara\neng\n");
    let health = adapter().healthcheck(&ctx).await;
    assert!(health.ok);
    assert_eq!(health.detail.as_deref(), Some("tesseract 5.3.4 (ara+eng+rus)"));
    let broken = tempfile::tempdir().unwrap();
    let health = adapter().healthcheck(&fake_context(broken.path(), None, "")).await;
    assert!(!health.ok && health.detail.unwrap().ends_with("does not start"));
    let mut config = adapter().meta().config.clone();
    config.insert("tesseract_bin".to_owned(), json!("/nonexistent/tesseract"));
    let missing = FakeContext::new(&adapter()).with_scratch(broken.path().join("s")).with_config(config);
    let health = adapter().healthcheck(&missing).await;
    assert_eq!(
        (health.ok, health.detail.as_deref()),
        (false, Some("/nonexistent/tesseract is not installed"))
    );
}

#[tokio::test]
async fn nfr012_the_version_and_languages_are_asked_once_and_an_empty_listing_again() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = fake_context(tmp.path(), Some("tesseract 5.3.4\n"), "header only\n");
    let ocr = adapter();
    assert_eq!(ocr.tool_version(&ctx).await.unwrap(), "tesseract 5.3.4");
    assert!(ocr.installed_languages(&ctx).await.unwrap().is_empty());
    let control = tmp.path().join("scratch/fake");
    std::fs::write(control.join("langs"), "header\neng\n").unwrap();
    std::fs::write(control.join("version"), "tesseract 9\n").unwrap();
    // Asked again: the empty listing was not kept. The version was.
    assert_eq!(ocr.installed_languages(&ctx).await.unwrap().into_iter().collect::<Vec<_>>(), ["eng"]);
    assert_eq!(ocr.tool_version(&ctx).await.unwrap(), "tesseract 5.3.4");
    std::fs::write(control.join("langs"), "header\nfra\n").unwrap();
    assert_eq!(ocr.installed_languages(&ctx).await.unwrap().into_iter().collect::<Vec<_>>(), ["eng"]);
}

// ---- canary (08 §5): the installed Tesseract and its language data; run with the live canaries ----

/// No external source: this checks the installed Tesseract still reads all three scripts on the
/// sign, e.g. after a tool upgrade (06 §9).
#[tokio::test]
#[ignore = "live: the installed Tesseract and its language data (canary)"]
async fn canary() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &sign(), "image/jpeg");
    let summary = adapter().run(&ctx, OcrInput::new(&sha)).await.unwrap();
    assert_eq!(ctx.results().len(), 1, "{}", summary.message);
    assert_eq!(texts(&result(&ctx)), SIGN_LINES);
}
