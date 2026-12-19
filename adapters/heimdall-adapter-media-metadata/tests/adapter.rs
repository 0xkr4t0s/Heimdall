//! The Python tests of `media_metadata/test_adapter.py`, redone (08 §3 Media): MV-007 on a JPEG with
//! GPS and a phone-style video with a creation time, through the real ExifTool and ffprobe (CI
//! installs both), plus the pure parts on the tools' recorded JSON.
//!
//! The media and JSON in `tests/media/` are the reference's fixtures (made 2026-10-10 with
//! ImageMagick, ExifTool 12.76 and ffmpeg 6.1; how, in the reference's test module). A test that
//! needs a tool skips when it isn't installed, unless `HEIMDALL_TEST_REQUIRE_SERVICES=1` (CI).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use heimdall_adapter_media_metadata::parse::STRIPPED;
use heimdall_adapter_media_metadata::{
    Json, MetadataInput, Zone, adapter, clean_exiftool, clean_ffprobe, highlights, pyjson,
};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn media(name: &str) -> PathBuf {
    PathBuf::from(format!("{}/tests/media/{name}", env!("CARGO_MANIFEST_DIR")))
}

fn load(name: &str) -> Json {
    pyjson::loads(&std::fs::read_to_string(media(name)).unwrap()).unwrap().value
}

fn round(value: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (value * scale).round() / scale
}

fn tags(pairs: Value) -> Vec<(String, Json)> {
    let text = pairs.to_string();
    match pyjson::loads(&text).unwrap().value {
        Json::Dict(items) => items,
        _ => unreachable!(),
    }
}

// ---- pure parts ----

#[test]
fn mv007_jpeg_gps_device_software_and_dates_from_exiftool_json() {
    let tags = clean_exiftool(&load("2026-10-10_gps.exiftool.json")).unwrap();
    assert!(!tags.iter().any(|(k, _)| k == "SourceFile"));
    let found = highlights(&tags, None).unwrap();
    let gps = found.gps.unwrap();
    assert_eq!((round(gps.latitude, 5), round(gps.longitude, 5)), (48.85837, 2.29448));
    assert_eq!(gps.altitude_m, Some(35.2));
    let device = found.device.unwrap();
    assert_eq!(
        (device.make.as_deref(), device.model.as_deref()),
        (Some("Canon"), Some("Canon EOS 5D Mark IV"))
    );
    assert_eq!(device.lens.as_deref(), Some("EF24-70mm f/2.8L II USM"));
    assert_eq!(device.serial.as_deref(), Some("012345678901"));
    assert_eq!(found.software, ["Adobe Photoshop Lightroom Classic 13.0 (Windows)"]);
    // The capture time keeps its zone (OffsetTimeOriginal); ModifyDate has none in the file.
    let created = found.created.unwrap();
    assert_eq!(created.iso.as_deref(), Some("2026-10-03T14:05:06.250000+02:00"));
    assert_eq!(created.zone, Zone::Explicit);
    let modified = found.modified.unwrap();
    assert_eq!((modified.iso.as_deref(), modified.zone), (Some("2026-10-04T09:00:00"), Zone::Unknown));
    let by_tag = |tag: &str| found.timestamps.iter().find(|t| t.tag == tag).unwrap().clone();
    assert_eq!(by_tag("ExifIFD:DateTimeOriginal").iso.as_deref(), Some("2026-10-03T14:05:06+02:00"));
    assert_eq!(by_tag("Composite:GPSDateTime").role, heimdall_adapter_media_metadata::Role::Gps);
    assert_eq!(by_tag("Composite:GPSDateTime").iso.as_deref(), Some("2026-10-03T12:05:06+00:00"));
    assert!(found.warnings.is_empty());
}

#[test]
fn mv007_video_creation_time_location_and_device_from_exiftool_and_ffprobe() {
    let tags = clean_exiftool(&load("2026-10-10_phone_style.exiftool.json")).unwrap();
    let probe = Json::Dict(clean_ffprobe(&load("2026-10-10_phone_style.ffprobe.json")).unwrap());
    assert!(probe.get("format").unwrap().get("filename").is_none());
    let found = highlights(&tags, Some(&probe)).unwrap();
    let gps = found.gps.unwrap();
    assert_eq!((gps.latitude, gps.longitude), (48.8584, 2.2945));
    let device = found.device.unwrap();
    assert_eq!((device.make.as_deref(), device.model.as_deref()), (Some("Apple"), Some("iPhone 15 Pro")));
    assert!(found.software.contains(&"17.0.3".to_owned()));
    let created = found.created.unwrap();
    assert_eq!(
        (created.tag.as_str(), created.iso.as_deref()),
        ("Keys:CreationDate", Some("2026-10-03T14:05:06+02:00"))
    );
    let by_tag = |tag: &str| found.timestamps.iter().find(|t| t.tag == tag).unwrap().clone();
    // ffprobe's creation_time is parsed, and QuickTime header dates are UTC by the format's spec.
    assert_eq!(by_tag("ffprobe:format.creation_time").iso.as_deref(), Some("2026-10-03T12:05:06+00:00"));
    assert_eq!(by_tag("QuickTime:CreateDate").zone, Zone::AssumedUtc);
    assert_eq!(by_tag("QuickTime:CreateDate").iso.as_deref(), Some("2026-10-03T12:05:06+00:00"));
}

#[test]
fn mv007_location_from_ffprobe_alone() {
    let probe = Json::Dict(clean_ffprobe(&load("2026-10-10_phone_style.ffprobe.json")).unwrap());
    let found = highlights(&[], Some(&probe)).unwrap();
    let gps = found.gps.unwrap();
    assert_eq!(gps.source, "ffprobe:format.com.apple.quicktime.location.ISO6709");
    assert_eq!((gps.latitude, gps.longitude, gps.altitude_m), (48.8584, 2.2945, Some(35.0)));
    assert_eq!(found.device.unwrap().model.as_deref(), Some("iPhone 15 Pro"));
}

#[test]
fn stripped_file_and_null_island_are_flagged() {
    let found =
        highlights(&tags(json!({"File:FileType": "PNG", "Composite:ImageSize": "320 240"})), None).unwrap();
    assert!(found.gps.is_none() && found.device.is_none() && found.created.is_none());
    assert_eq!(found.warnings, [STRIPPED]);
    let zero = highlights(
        &tags(json!({"Composite:GPSLatitude": 0, "Composite:GPSLongitude": 0, "IFD0:Make": "X"})),
        None,
    )
    .unwrap();
    assert!(zero.gps.is_none() && zero.warnings.iter().any(|w| w.contains("0, 0")));
    let warned = highlights(&tags(json!({"ExifTool:Warning": "Truncated file"})), None).unwrap();
    assert_eq!(warned.warnings[0], "ExifTool: Truncated file");
}

// ---- the adapter with real ExifTool and ffprobe ----

fn installed(tool: &str, flag: &str) -> bool {
    // A probe of the test machine, not of a run: the adapter starts its tools through the tool kit.
    #[allow(clippy::disallowed_methods)]
    let found = Command::new(tool).arg(flag).output().is_ok_and(|o| o.status.success());
    if !found {
        assert!(
            std::env::var("HEIMDALL_TEST_REQUIRE_SERVICES").as_deref() != Ok("1"),
            "{tool} is not installed (apt-get install libimage-exiftool-perl ffmpeg)"
        );
    }
    found
}

fn tools() -> bool {
    installed("exiftool", "-ver") && installed("ffprobe", "-version")
}

fn context(scratch: &Path, path: &Path, mime: &str) -> (FakeContext, String) {
    let ctx = FakeContext::new(&adapter()).with_scratch(scratch.join("scratch"));
    let item = ctx.add_evidence(path, mime, "upload").unwrap();
    let sha = item.reference.sha256.to_string();
    (ctx, sha)
}

fn input(sha: &str) -> MetadataInput {
    MetadataInput::validate(&json!({ "media_sha256": sha })).unwrap()
}

#[tokio::test]
async fn mv007_evd008_image_end_to_end_with_exiftool_output_as_derived_evidence() {
    if !tools() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let jpeg = media("2026-10-10_gps.jpg");
    let (ctx, sha) = context(tmp.path(), &jpeg, "image/jpeg");
    let summary = adapter().run(&ctx, input(&sha)).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (1, 1));
    assert!(summary.tool_version.as_deref().unwrap().starts_with("ExifTool "));
    assert!(summary.message.contains("GPS"));
    let result = ctx.results().remove(0);
    assert_eq!(result["kind"], "image");
    assert_eq!(round(result["gps"]["latitude"].as_f64().unwrap(), 4), 48.8584);
    assert_eq!((result["width"].clone(), result["height"].clone()), (json!(320), json!(240)));
    assert_eq!(result["tags"]["IFD0:Model"], "Canon EOS 5D Mark IV");
    // Host paths and file dates stay out.
    assert!(!result["tags"].as_object().unwrap().keys().any(|k| k.starts_with("System:")));
    // EVD-008: the tool output is derived evidence of the image, with the tool and its arguments.
    let capture = ctx.captures().remove(0);
    assert_eq!(capture.options.derived_from.as_deref(), Some(sha.as_str()));
    assert_eq!(capture.options.mime.as_deref(), Some("application/json"));
    let transform = capture.options.transform.unwrap();
    assert_eq!(transform["tool"], "exiftool");
    assert!(transform["args"].as_array().unwrap().contains(&json!("-n")));
    let blob = ctx.blob(result["evidence"]["exiftool"].as_str().unwrap()).unwrap();
    let stored: Value = serde_json::from_slice(&blob).unwrap();
    assert_eq!(stored, result["tags"]);
    assert!(!String::from_utf8(blob).unwrap().contains(&jpeg.display().to_string()));
}

#[tokio::test]
async fn mv007_video_end_to_end_with_ffprobe() {
    if !tools() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &media("2026-10-10_phone_style.mov"), "video/quicktime");
    let summary = adapter().run(&ctx, input(&sha)).await.unwrap();
    assert_eq!(summary.evidence, 2);
    assert!(summary.tool_version.as_deref().unwrap().contains("ffprobe"));
    let result = ctx.results().remove(0);
    assert_eq!(result["kind"], "video");
    assert_eq!(result["created"]["iso"], "2026-10-03T14:05:06+02:00");
    let duration = result["duration_s"].as_f64().unwrap();
    assert!(1.9 < duration && duration < 2.2);
    assert_eq!((result["width"].clone(), result["height"].clone()), (json!(160), json!(120)));
    assert_eq!(result["codecs"], json!(["h264", "aac"]));
    assert!(result["ffprobe"]["format"].get("filename").is_none());
    let tools: Vec<Value> =
        ctx.captures().iter().map(|c| c.options.transform.as_ref().unwrap()["tool"].clone()).collect();
    assert_eq!(tools, [json!("exiftool"), json!("ffprobe")]);
}

#[tokio::test]
async fn stripped_image_still_lists_its_tags() {
    if !tools() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &media("2026-10-10_no_metadata.png"), "image/png");
    adapter().run(&ctx, input(&sha)).await.unwrap();
    let result = ctx.results().remove(0);
    assert!(result["gps"].is_null() && result["created"].is_null());
    assert_eq!(result["tags"]["File:FileType"], "PNG");
    assert!(result["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("stripped")));
}

#[tokio::test]
async fn rejects_what_is_not_media_of_the_case() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, _) = context(tmp.path(), &media("2026-10-10_gps.jpg"), "image/jpeg");
    let error = adapter().run(&ctx, input(&"0".repeat(64))).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("no evidence"));
    let note = tmp.path().join("note.txt");
    std::fs::write(&note, "not media").unwrap();
    let item = ctx.add_evidence(&note, "text/plain", "upload").unwrap();
    let error = adapter().run(&ctx, input(&item.reference.sha256.to_string())).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("not an image or video"));
}

#[tokio::test]
async fn core005_cancelled_run_stops_cleanly() {
    if !tools() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (ctx, sha) = context(tmp.path(), &media("2026-10-10_phone_style.mov"), "video/quicktime");
    ctx.cancelled.set();
    let summary = adapter().run(&ctx, input(&sha)).await.unwrap();
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.captures().is_empty() && ctx.results().is_empty());
}

#[tokio::test]
async fn healthcheck_names_both_tools() {
    if !tools() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ctx = FakeContext::new(&adapter()).with_scratch(tmp.path().join("scratch"));
    let health = adapter().healthcheck(&ctx).await;
    assert!(health.ok, "{health:?}");
    let detail = health.detail.unwrap();
    assert!(detail.starts_with("ExifTool ") && detail.contains(", ffprobe "), "{detail}");
}

// ---- canary (08 §5): the installed ExifTool and ffprobe; run with the live canaries ----

/// No external source: this checks the installed tools still read GPS from a photo and a phone
/// video, e.g. after a tool upgrade (06 §9).
#[tokio::test]
#[ignore = "live: the installed ExifTool and ffprobe"]
async fn canary() {
    for (name, mime) in
        [("2026-10-10_gps.jpg", "image/jpeg"), ("2026-10-10_phone_style.mov", "video/quicktime")]
    {
        let tmp = tempfile::tempdir().unwrap();
        let (ctx, sha) = context(tmp.path(), &media(name), mime);
        let summary = adapter().run(&ctx, input(&sha)).await.unwrap();
        let results = ctx.results();
        assert_eq!(results.len(), 1, "{name}: {}", summary.message);
        assert_eq!(round(results[0]["gps"]["latitude"].as_f64().unwrap(), 2), 48.86, "{name}");
    }
}
