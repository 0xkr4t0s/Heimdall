//! `geo_compare` over pictures as `geo_cdse` leaves them in evidence (GEO-005, 08 §2). No network.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_geo_compare::{COMPARISON_OP, CompareInput, PICTURE_OP, adapter};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary};
use heimdall_core::evidence::EvidenceFile;
use image::{Rgba, RgbaImage};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

const AREA: [f64; 4] = [13.35, 52.48, 13.45, 52.54];
const RED: [u8; 4] = [200, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 200, 255];

fn drawn(day: &str, area: [f64; 4]) -> Value {
    json!({
        "op": PICTURE_OP,
        "scene_id": format!("scene of {day}"),
        "acquired_at": format!("{day}T10:05:59.024000Z"),
        "style": "true_color",
        "bbox": area,
        "resolution_m": 10.0,
        "credit": "Contains modified Copernicus Sentinel data",
        "request": {"evalscript": "long"},
    })
}

struct Case {
    dir: TempDir,
    ctx: FakeContext,
}

impl Case {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap(), ctx: FakeContext::new(&adapter()) }
    }

    /// Puts a file with this `transform` in the case and gives its hash.
    fn file(&self, bytes: &[u8], transform: Option<Value>) -> String {
        let path = self.dir.path().join(self.ctx.evidence_items.lock().unwrap().len().to_string());
        std::fs::write(&path, bytes).unwrap();
        let added = self.ctx.add_evidence(&path, "image/png", "adapter").unwrap();
        let sha256 = added.reference.sha256.to_string();
        let item = EvidenceFile { transform: transform.map(|t| t.as_object().unwrap().clone()), ..added };
        self.ctx.evidence_items.lock().unwrap().insert(sha256.clone(), item);
        sha256
    }

    fn picture(&self, colour: [u8; 4], width: u32, transform: Value) -> String {
        let mut png = std::io::Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, width, Rgba(colour))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        self.file(&png.into_inner(), Some(transform))
    }

    async fn compare(&self, before: &str, after: &str) -> Result<RunSummary, AdapterError> {
        let input = json!({"before_sha256": before, "after_sha256": after});
        adapter().run(&self.ctx, CompareInput::validate(&input).unwrap()).await
    }
}

#[tokio::test]
async fn geo005_a_comparison_is_evidence_that_names_both_pictures() {
    let case = Case::new();
    let old = case.picture(RED, 600, drawn("2024-05-12", AREA));
    let new = case.picture(BLUE, 600, drawn("2026-06-14", AREA));
    let summary = case.compare(&old, &new).await.unwrap();
    assert_eq!(summary.message, "2024-05-12 and 2026-06-14, 763 days apart");
    assert_eq!((summary.results, summary.evidence), (1, 1));

    let [saved] = &case.ctx.captures()[..] else { panic!("one capture") };
    let options = &saved.options;
    assert_eq!(options.derived_from.as_deref(), Some(new.as_str()));
    assert_eq!(options.original_name.as_deref(), Some("before_2024-05-12_after_2026-06-14.png"));
    let transform = options.transform.as_ref().unwrap();
    assert_eq!(transform["op"], COMPARISON_OP);
    let before = json!({
        "sha256": old,
        "scene_id": "scene of 2024-05-12",
        "acquired_at": "2024-05-12T10:05:59.024000Z",
        "style": "true_color",
        "resolution_m": 10.0,
        "credit": "Contains modified Copernicus Sentinel data",
    });
    assert_eq!((&transform["before"], &transform["after"]["sha256"]), (&before, &json!(new)));

    let [result] = &case.ctx.results()[..] else { panic!("one result") };
    assert_eq!((&result["sha256"], &result["before"]), (&json!(saved.sha256), &before));
    assert_eq!((&result["bbox"], &result["days_apart"]), (&json!(AREA), &json!(763)));
    assert_eq!(result["corners"], json!([[13.35, 52.54], [13.45, 52.54], [13.45, 52.48], [13.35, 52.48]]));

    // The saved picture has the earlier one on the left.
    let sheet = image::load_from_memory(&case.ctx.blob(&saved.sha256).unwrap()).unwrap().into_rgb8();
    let at = |key: &str| u32::try_from(result["layout"][key].as_u64().unwrap()).unwrap();
    assert_eq!((sheet.width(), sheet.height()), (at("width"), at("height")));
    assert_eq!(sheet.get_pixel(at("before_x") + 5, at("picture_y") + 5).0, RED[..3]);
    assert_eq!(sheet.get_pixel(at("after_x") + 5, at("picture_y") + 5).0, BLUE[..3]);
    assert!(case.ctx.emits().is_empty());
}

#[tokio::test]
async fn the_earlier_picture_is_before_whatever_the_input_says() {
    let case = Case::new();
    let old = case.picture(RED, 300, drawn("2024-05-12", AREA));
    let new = case.picture(BLUE, 300, drawn("2026-06-14", AREA));
    case.compare(&new, &old).await.unwrap();
    case.compare(&old, &new).await.unwrap();
    let results = case.ctx.results();
    assert_eq!(results[0]["before"]["sha256"], json!(old));
    assert_eq!(results[0], results[1]);
}

#[tokio::test]
async fn pictures_of_another_grid_compare_when_the_area_is_the_same() {
    let case = Case::new();
    let old = case.picture(RED, 300, drawn("2024-05-12", AREA));
    // Half a pixel of the coarser one is 0.000167° here.
    let near = [AREA[0] + 0.0001, AREA[1], AREA[2], AREA[3]];
    let new = case.picture(BLUE, 600, drawn("2026-06-14", near));
    assert!(case.compare(&old, &new).await.is_ok());
    let off = [AREA[0] + 0.0003, AREA[1], AREA[2], AREA[3]];
    let moved = case.picture(BLUE, 601, drawn("2026-06-14", off));
    let err = case.compare(&old, &moved).await.unwrap_err();
    assert!(err.message.contains("don't show the same area"), "{err}");
}

#[tokio::test]
async fn what_can_not_be_compared_is_refused_and_leaves_nothing() {
    let case = Case::new();
    let good = case.picture(RED, 300, drawn("2024-05-12", AREA));
    let mut undated = drawn("2026-06-14", AREA);
    undated["acquired_at"] = Value::Null;
    let mut other = drawn("2026-06-14", AREA);
    other["op"] = json!("crop");
    let invalid = ErrorClass::InvalidInput;
    for (sha256, class, message) in [
        ("0".repeat(64), invalid, "no evidence 00000000 in this case"),
        (case.file(b"an upload", None), invalid, "is not a dated satellite picture"),
        (case.picture(BLUE, 301, undated), invalid, "is not a dated satellite picture"),
        (case.picture(BLUE, 302, other), invalid, "is not a dated satellite picture"),
        (case.picture(BLUE, 303, drawn("2024-05-12", AREA)), invalid, "taken at the same time"),
        (
            case.file(b"not a PNG", Some(drawn("2026-06-14", AREA))),
            ErrorClass::ParseError,
            "could not be read",
        ),
    ] {
        let err = case.compare(&good, &sha256).await.unwrap_err();
        assert_eq!(err.class, class, "{err}");
        assert!(err.message.contains(message), "{err}");
    }
    assert!(case.ctx.captures().is_empty() && case.ctx.results().is_empty());
}

#[test]
fn inputs_are_two_different_hashes() {
    let (a, b) = ("a".repeat(64), "b".repeat(64));
    let good = CompareInput::validate(&json!({"before_sha256": a, "after_sha256": b})).unwrap();
    assert_eq!(CompareInput::validate(&good.dump().unwrap()).unwrap(), good);
    for bad in [
        json!({"before_sha256": a}),
        json!({"before_sha256": a, "after_sha256": a}),
        json!({"before_sha256": a, "after_sha256": "../secret"}),
        json!({"before_sha256": a, "after_sha256": 7}),
        json!("x"),
    ] {
        assert_eq!(CompareInput::validate(&bad).unwrap_err().len(), 1, "{bad}");
    }
}

#[test]
fn the_manifest_asks_for_nothing() {
    let meta = adapter().meta().clone();
    assert_eq!((meta.name.as_str(), meta.source_key.as_str()), ("geo_compare", "geo_compare"));
    assert!(meta.requires.is_empty() && meta.config.is_empty());
}
