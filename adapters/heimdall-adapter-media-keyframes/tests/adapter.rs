//! The reference's tests (`backend/heimdall/adapters/media_keyframes/test_adapter.py`) redone on the
//! Rust test kit (08 §3 Media): MV-002 on a 60 s video with 3 known scene cuts, run through real
//! ffmpeg (CI installs it), plus the pure parts on ffmpeg's recorded frame log.
//!
//! The fixture video (a copy of the reference's): four 15 s scenes (static SMPTE bars, animated
//! testsrc2, static RGB test card, slowly zooming Mandelbrot), 320x180 at 10 fps, cuts at 15, 30
//! and 45 s. The command that made it is in the reference's test module.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use heimdall_adapter_media_keyframes::parse::select_expr;
use heimdall_adapter_media_keyframes::{
    Keyframe, KeyframesInput, Reason, Selected, adapter, keep_distinct, out_time_s, parse_frame_log, reason,
};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, ErrorClass, RunSummary};
use serde_json::{Value, json};

const CUTS: [f64; 3] = [15.0, 30.0, 45.0];

fn fixtures() -> PathBuf {
    PathBuf::from(format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")))
}

fn video() -> PathBuf {
    fixtures().join("2026-10-04_four_scenes.mp4")
}

fn log() -> String {
    std::fs::read_to_string(fixtures().join("2026-10-04_four_scenes_frames.log")).unwrap()
}

// ---- pure parts ----

#[test]
fn mv002_frame_log_from_ffmpeg() {
    let frames = parse_frame_log(&log()).unwrap();
    assert_eq!(frames[0], Selected { index: 1, timestamp_s: 0.0, scene_score: Some(0.0) });
    assert_eq!(frames.iter().map(|f| f.index).collect::<Vec<_>>(), (1..=frames.len()).collect::<Vec<_>>());
    let cuts: Vec<&Selected> = frames.iter().filter(|f| reason(f, 0.3) == Reason::Scene).collect();
    assert_eq!(cuts.iter().map(|f| f.timestamp_s).collect::<Vec<_>>(), CUTS);
    assert!(cuts.iter().all(|f| f.scene_score.unwrap() > 0.7));
    assert_eq!(reason(&frames[0], 0.3), Reason::First);
    assert_eq!(reason(&frames[1], 0.3), Reason::Interval);
}

#[test]
fn mv002_select_expression_and_progress_lines() {
    assert_eq!(select_expr(2.0, 0.3), "eq(n\\,0)+gt(scene\\,0.3)+gte(t-prev_selected_t\\,2)");
    assert_eq!(out_time_s("out_time_us=15000000"), Some(15.0));
    assert_eq!(out_time_s("frame=10"), None);
}

#[test]
fn mv002_near_duplicates_are_dropped_against_every_kept_frame() {
    let hashes: Vec<String> =
        ["0000000000000000", "0000000000000003", "ffffffffffffffff", "000000000000003f", "0000000000000001"]
            .map(str::to_owned)
            .to_vec();
    // 2 bits from #0: dropped; #3 is 6 bits from #0: dropped; #4 is 1 bit from #0: dropped.
    assert_eq!(keep_distinct(&hashes, 6), [0, 2]);
    assert_eq!(keep_distinct(&hashes, 0), [0, 1, 2, 3, 4]);
}

// ---- the adapter with real ffmpeg ----

fn sha256_hex(path: &Path) -> String {
    heimdall_core::canonical::sha256_hex(std::fs::read(path).unwrap())
}

fn context(tmp: &Path) -> FakeContext {
    let ctx = FakeContext::new(&adapter()).with_scratch(tmp.join("scratch"));
    ctx.add_evidence(&video(), "video/mp4", "upload").unwrap();
    ctx
}

fn keyframes(ctx: &FakeContext) -> Vec<Keyframe> {
    ctx.results()
        .into_iter()
        .map(|r| Keyframe {
            sha256: r["sha256"].as_str().unwrap().to_owned(),
            video_sha256: r["video_sha256"].as_str().unwrap().to_owned(),
            timestamp_s: r["timestamp_s"].as_f64().unwrap(),
            reason: match r["reason"].as_str().unwrap() {
                "first" => Reason::First,
                "scene" => Reason::Scene,
                _ => Reason::Interval,
            },
            scene_score: r["scene_score"].as_f64(),
            phash: r["phash"].as_str().unwrap().to_owned(),
            width: u32::try_from(r["width"].as_u64().unwrap()).unwrap(),
            height: u32::try_from(r["height"].as_u64().unwrap()).unwrap(),
        })
        .collect()
}

async fn run(ctx: &FakeContext, input: KeyframesInput) -> RunSummary {
    adapter().run(ctx, input).await.unwrap()
}

#[tokio::test]
async fn mv002_each_scene_kept_static_scenes_once_with_timestamps() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path());
    let summary = run(&ctx, KeyframesInput::new(&sha256_hex(&video()))).await;
    let frames = keyframes(&ctx);
    assert!(!frames.is_empty());
    assert_eq!(summary.results, i64::try_from(frames.len()).unwrap());
    assert_eq!(ctx.captures().len(), frames.len());
    let times: Vec<f64> = frames.iter().map(|f| f.timestamp_s).collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]));
    // Every scene is represented, and each cut is found at its exact time.
    for start in [0.0, 15.0, 30.0, 45.0] {
        assert!(times.iter().any(|t| (start..start + 15.0).contains(t)), "{start}");
    }
    let scene: Vec<f64> =
        frames.iter().filter(|f| f.reason == Reason::Scene).map(|f| f.timestamp_s).collect();
    assert_eq!(scene, CUTS);
    // The two static scenes (bars, RGB card) are near-identical throughout: one frame each.
    assert_eq!(times.iter().filter(|t| (0.0..15.0).contains(*t)).count(), 1);
    assert_eq!(times.iter().filter(|t| (30.0..45.0).contains(*t)).count(), 1);
    assert!(summary.message.contains("dropped"));
    assert!(summary.tool_version.unwrap().starts_with("ffmpeg "));
}

#[tokio::test]
async fn evd008_frames_are_derived_evidence_with_their_transform() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path());
    let sha = sha256_hex(&video());
    run(&ctx, KeyframesInput { interval_s: Some(5.0), ..KeyframesInput::new(&sha) }).await;
    let first = ctx.captures().remove(0);
    assert_eq!(first.options.derived_from.as_deref(), Some(sha.as_str()));
    assert_eq!(first.options.mime.as_deref(), Some("image/jpeg"));
    let transform = Value::Object(first.options.transform.unwrap());
    assert_eq!(transform["op"], "keyframe");
    assert_eq!(transform["tool"], "ffmpeg");
    assert_eq!(transform["reason"], "first");
    assert_eq!(
        transform["params"],
        json!({"interval_s": 5.0, "scene_threshold": 0.3, "max_distance": 6, "jpeg_quality": 2})
    );
    assert_eq!(transform["phash"].as_str().unwrap().len(), 16);
    assert_eq!(transform["timestamp_s"], json!(0.0));
    let frame = &keyframes(&ctx)[0];
    assert_eq!((frame.width, frame.height), (320, 180));
    assert_eq!(&ctx.blob(&frame.sha256).unwrap()[..3], b"\xff\xd8\xff"); // JPEG
}

#[tokio::test]
async fn rejects_what_is_not_a_video_of_the_case() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path());
    let e = adapter().run(&ctx, KeyframesInput::new(&"0".repeat(64))).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("no evidence"), "{e:?}");

    let note = tmp.path().join("note.txt");
    std::fs::write(&note, "not a video").unwrap();
    let item = ctx.add_evidence(&note, "text/plain", "upload").unwrap();
    let e = adapter().run(&ctx, KeyframesInput::new(&item.reference.sha256.to_string())).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("not a video"), "{e:?}");

    let fake = tmp.path().join("fake.mp4");
    std::fs::write(&fake, [0u8; 1024]).unwrap();
    let item = ctx.add_evidence(&fake, "video/mp4", "upload").unwrap();
    let e = adapter().run(&ctx, KeyframesInput::new(&item.reference.sha256.to_string())).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    assert!(e.message.contains("ffprobe"), "{e:?}");
}

#[tokio::test]
async fn core005_cancelled_before_extraction_stops_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path());
    ctx.cancelled.set();
    let summary = run(&ctx, KeyframesInput::new(&sha256_hex(&video()))).await;
    assert_eq!(summary.message, "cancelled");
    assert!(ctx.captures().is_empty());
}

#[tokio::test]
async fn the_healthcheck_names_the_ffmpeg_version() {
    let tmp = tempfile::tempdir().unwrap();
    let health = adapter().healthcheck(&context(tmp.path())).await;
    assert!(health.ok && health.detail.unwrap().starts_with("ffmpeg "));
    let mut config = adapter().meta().config.clone();
    config.insert("ffmpeg_bin".into(), json!("/nonexistent/ffmpeg"));
    let ctx = FakeContext::new(&adapter()).with_scratch(tmp.path().join("s2")).with_config(config);
    let health = adapter().healthcheck(&ctx).await;
    assert!(!health.ok);
    assert_eq!(health.detail.as_deref(), Some("/nonexistent/ffmpeg is not installed"));
}

// ---- canary (08 §5): the installed ffmpeg on the scene-cut video; run with the live canaries ----

/// No external source: this checks the installed ffmpeg still finds the three cuts, e.g. after a
/// tool upgrade (06 §9).
#[tokio::test]
#[ignore = "live: the installed ffmpeg finds the three scene cuts"]
async fn canary() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = context(tmp.path());
    let summary = run(&ctx, KeyframesInput::new(&sha256_hex(&video()))).await;
    let cuts: Vec<f64> =
        keyframes(&ctx).iter().filter(|f| f.reason == Reason::Scene).map(|f| f.timestamp_s).collect();
    assert_eq!(cuts, CUTS, "{}", summary.message);
}
