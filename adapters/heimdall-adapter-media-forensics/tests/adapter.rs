//! `media_forensics` on the SDK's test kit (08 §3 Media): each check becomes a result, with its
//! overlay as derived evidence.
#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use heimdall_adapter_media_forensics::{Check, ForensicCheck, ForensicsInput, adapter};
use heimdall_adapter_sdk::context::CaptureData;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, is_cancelled};
use image::RgbImage;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// Puts a file into the case; the answer is its SHA-256.
fn evidence(ctx: &FakeContext, raw: &[u8], mime: &str) -> String {
    let dir = tempfile::tempdir().unwrap().keep();
    let path = dir.join("file");
    std::fs::write(&path, raw).unwrap();
    ctx.add_evidence(&path, mime, "upload").unwrap().reference.sha256.to_string()
}

fn results(ctx: &FakeContext) -> Vec<ForensicCheck> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

/// A photo saved at 75, with a foreign piece pasted in and a piece copied, saved at 92.
fn edited() -> RgbImage {
    let mut image = resaved(&photo(480, 360, 41, 3.0), 75);
    paste(&mut image, &photo(112, 96, 42, 3.0), 40, 216);
    let piece = cut(&image, 40, 24, 104, 88);
    paste(&mut image, &piece, 320, 32);
    image
}

#[tokio::test]
async fn mv011_each_check_is_a_result_with_a_derived_overlay() {
    let ctx = FakeContext::new(&adapter());
    let sha = evidence(&ctx, &jpeg(&edited(), 92), "image/jpeg");
    let summary = adapter().run(&ctx, ForensicsInput::all(&sha)).await.unwrap();

    assert_eq!((summary.results, summary.evidence), (4, 4));
    assert_eq!(summary.message, "4 checks (advisory), 4 overlays");
    assert_eq!(summary.tool_version.as_deref(), Some("media_forensics 1.0.0"));
    assert_eq!(ctx.tokens(), 1);

    let (results, captures) = (results(&ctx), ctx.captures());
    assert_eq!(results.iter().map(|r| r.check).collect::<Vec<_>>(), Check::ALL);
    for (result, capture) in results.iter().zip(&captures) {
        assert!(result.advisory && !result.reading.is_empty() && !result.summary.is_empty());
        assert_eq!((result.image_sha256.as_str(), result.width, result.height), (sha.as_str(), 480, 360));
        assert_eq!(result.overlay_sha256.as_deref(), Some(capture.sha256.as_str()));
        // EVD-008: what it was made from, by what, and how.
        assert_eq!(capture.options.derived_from.as_deref(), Some(sha.as_str()));
        assert_eq!(capture.options.mime.as_deref(), Some("image/png"));
        let transform = capture.options.transform.clone().unwrap();
        assert_eq!(transform["op"], "forensics");
        assert_eq!(transform["check"], result.check.name());
        assert_eq!(
            (&transform["tool"], &transform["tool_version"]),
            (&json!("media_forensics"), &json!("1.0.0"))
        );
        assert!(transform["parameters"].is_object());
        let CaptureData::Bytes(png) = &capture.data else { panic!("captured bytes") };
        assert_eq!(decoded(png).dimensions(), (480, 360));
    }

    let [ela, _, copies, history] = results.as_slice() else { panic!("four results") };
    assert_eq!(ela.measurements["quality"], 90);
    assert_eq!(copies.summary, "One area appears twice.");
    assert_eq!(copies.regions.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["1a", "1b"]);
    assert!(copies.regions[0].area.x.abs_diff(40) < 12 && copies.regions[1].area.x.abs_diff(320) < 12);
    assert_eq!(history.measurements["quantisation"]["quality"], 92);
    assert_eq!(history.measurements["ghost"]["mixed"], true);
    assert!(history.summary.starts_with("This JPEG was saved at quality 92. "), "{}", history.summary);
    assert!(history.summary.ends_with("one area differs from the rest."), "{}", history.summary);
    assert!(history.regions[0].area.y.abs_diff(216) < 32, "{:?}", history.regions);
}

#[tokio::test]
async fn mv011_boxes_and_overlays_follow_the_displayed_image() {
    // Shown turned 90° clockwise: stored (x, y) is displayed at (359 - y, x).
    let ctx = FakeContext::new(&adapter());
    let sha = evidence(&ctx, &with_orientation(jpeg(&edited(), 92), 6), "image/jpeg");
    let input = ForensicsInput { error_levels: false, noise: false, ..ForensicsInput::all(&sha) };
    adapter().run(&ctx, input).await.unwrap();
    let results = results(&ctx);
    assert_eq!((results[0].width, results[0].height), (360, 480));
    let CaptureData::Bytes(png) = &ctx.captures()[0].data else { panic!("captured bytes") };
    let overlay = decoded(png);
    assert_eq!(overlay.dimensions(), (360, 480));
    for region in &results[0].regions {
        let middle = (region.area.x + region.area.width / 2, region.area.y + region.area.height / 2);
        let p = overlay.get_pixel(middle.0, middle.1).0;
        assert!(p[0] > p[2].saturating_add(40), "{} is coloured at its box's middle: {p:?}", region.label);
    }
    // The copy at (320, 32), 104 by 88, as stored.
    let copy = results[0].regions[1].area;
    assert!(copy.y.abs_diff(320) < 12 && copy.x.abs_diff(360 - 32 - 88) < 12, "{copy:?}");
}

#[tokio::test]
async fn mv011_nothing_found_leaves_no_overlay() {
    let ctx = FakeContext::new(&adapter());
    let mut png = std::io::Cursor::new(Vec::new());
    photo(320, 240, 43, 3.0).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let sha = evidence(&ctx, png.get_ref(), "image/png");
    let input = ForensicsInput { error_levels: false, noise: false, ..ForensicsInput::all(&sha) };
    let summary = adapter().run(&ctx, input).await.unwrap();
    assert_eq!(summary.message, "2 checks (advisory), 0 overlays");
    assert!(ctx.captures().is_empty());
    let summaries: Vec<String> = results(&ctx).into_iter().map(|r| r.summary).collect();
    assert_eq!(
        summaries,
        [
            "No area was found twice.",
            "The file isn't a JPEG. No trace of an earlier save at a lower quality was found."
        ]
    );
}

#[tokio::test]
async fn mv011_what_cannot_be_examined_is_refused() {
    let refused = async |raw: &[u8], mime: &str, config: Value| {
        let mut merged = adapter().meta().config.clone();
        merged.extend(config.as_object().unwrap().clone());
        let ctx = FakeContext::new(&adapter()).with_config(merged);
        let sha = evidence(&ctx, raw, mime);
        let err = adapter().run(&ctx, ForensicsInput::all(sha)).await.unwrap_err();
        assert!(ctx.captures().is_empty() && ctx.results().is_empty());
        (err.class, err.message)
    };
    let photo = jpeg(&photo(100, 80, 44, 2.0), 90);
    let (class, message) = refused(b"some text", "text/plain", json!({})).await;
    assert!(
        class == ErrorClass::InvalidInput && message.ends_with("is text/plain, not an image"),
        "{message}"
    );
    let (class, message) = refused(b"some text", "image/jpeg", json!({})).await;
    assert!(class == ErrorClass::InvalidInput && message.starts_with("can't read the image"), "{message}");
    let (class, message) = refused(&photo, "image/jpeg", json!({"max_pixels": 7999})).await;
    assert_eq!(
        (class, message.as_str()),
        (ErrorClass::InvalidInput, "the image is 100x80, too big to examine")
    );
    let small = jpeg(&RgbImage::new(100, 63), 90);
    let (class, message) = refused(&small, "image/jpeg", json!({})).await;
    assert_eq!(class, ErrorClass::InvalidInput);
    assert_eq!(message, "the image is 100x63, too small to examine (64 px a side)");
    let (class, message) = refused(&photo, "image/jpeg", json!({"ela_quality": 101})).await;
    assert_eq!(class, ErrorClass::NotConfigured);
    assert_eq!(message, "ela_quality must be a whole number from 1 to 100");

    let ctx = FakeContext::new(&adapter());
    let err = adapter().run(&ctx, ForensicsInput::all("a".repeat(64))).await.unwrap_err();
    assert_eq!(err.message, "no evidence aaaaaaaaaaaa… in this case");
}

#[tokio::test]
async fn mv011_a_cancelled_run_stops() {
    let ctx = FakeContext::new(&adapter());
    let sha = evidence(&ctx, &jpeg(&photo(100, 80, 45, 2.0), 90), "image/jpeg");
    ctx.cancelled.set();
    let err = adapter().run(&ctx, ForensicsInput::all(sha)).await.unwrap_err();
    assert!(is_cancelled(&err));
    assert!(ctx.results().is_empty());
}

#[test]
fn mv011_the_input() {
    let sha = "0".repeat(64);
    let read = |raw: Value| ForensicsInput::validate(&raw);
    assert_eq!(read(json!({"image_sha256": sha})).unwrap(), ForensicsInput::all(&sha));
    let some = read(json!({"image_sha256": sha, "noise": false, "copied_areas": "off"})).unwrap();
    assert!(some.error_levels && !some.noise && !some.copied_areas && some.jpeg_history);
    assert_eq!(read(some.dump().unwrap()).unwrap(), some);

    let messages = |raw: Value| -> Vec<String> {
        read(raw).unwrap_err().into_iter().map(|e| format!("{:?} {}", e.loc, e.msg)).collect()
    };
    let errors = messages(json!({"image_sha256": "ABC", "noise": 3}));
    assert_eq!(errors.len(), 2);
    assert!(errors[0].contains("image_sha256") && errors[0].contains("should match pattern"));
    assert!(errors[1].contains("noise") && errors[1].contains("valid boolean"));
    assert!(messages(json!({}))[0].ends_with("Field required"));
    assert!(messages(json!([]))[0].ends_with("instance of ForensicsInput"));
    let none = json!({"image_sha256": sha, "error_levels": false, "noise": false, "copied_areas": false,
                      "jpeg_history": false});
    assert!(messages(none)[0].ends_with("Choose at least one check"));

    // The new job form starts from the schema's defaults.
    let schema = ForensicsInput::json_schema();
    for check in Check::ALL {
        assert_eq!(schema["properties"][check.name()]["default"], true);
    }
}

// ---- canary (08 §5): the decoders and encoder; run with the live canaries ----

#[tokio::test]
#[ignore = "live: the canary of an adapter with no external source"]
async fn canary() {
    let ctx = FakeContext::new(&adapter());
    let sha = evidence(&ctx, &jpeg(&edited(), 92), "image/jpeg");
    assert_eq!(adapter().run(&ctx, ForensicsInput::all(sha)).await.unwrap().evidence, 4);
    assert!(Adapter::healthcheck(&adapter(), &ctx).await.ok);
}
