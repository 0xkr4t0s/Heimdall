//! `ai_scene_change` over pictures as `geo_cdse` leaves them in evidence, with a scripted model
//! (GEO-031, AI-002). No network. The real model's answers are checked by `heimdall-ai-eval`'s
//! `tests/scene_change.rs`.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_ai_scene_change::picture::PICTURE_OP;
use heimdall_adapter_ai_scene_change::{SceneChangeInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary};
use heimdall_core::evidence::EvidenceFile;
use heimdall_imaging::ImageLimits;
use image::{Rgba, RgbaImage};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

/// The side the pictures are shown at: small, so that the tests are quick.
const SHOWN: u32 = 256;
const AREA: [f64; 4] = [13.0, 52.0, 13.1, 52.0616];

fn drawn(day: &str, style: &str, area: [f64; 4]) -> Value {
    json!({
        "op": PICTURE_OP, "scene_id": format!("scene of {day}"), "acquired_at": format!("{day}T10:05:59Z"),
        "style": style, "bbox": area, "resolution_m": 10.0, "credit": "Copernicus",
    })
}

struct Case {
    dir: TempDir,
    ctx: FakeContext,
}

impl Case {
    fn new(replies: impl IntoIterator<Item = Value>) -> Self {
        let llm = FakeLlm::new(replies.into_iter().map(|r| r.to_string()));
        Self::with(llm)
    }

    fn with(mut llm: FakeLlm) -> Self {
        llm.image_limits = ImageLimits::edge(SHOWN);
        Self { dir: tempfile::tempdir().unwrap(), ctx: FakeContext::new(&adapter()).with_llm(llm) }
    }

    fn file(&self, bytes: &[u8], transform: Option<Value>) -> String {
        let path = self.dir.path().join(self.ctx.evidence_items.lock().unwrap().len().to_string());
        std::fs::write(&path, bytes).unwrap();
        let added = self.ctx.add_evidence(&path, "image/png", "adapter").unwrap();
        let sha256 = added.reference.sha256.to_string();
        let item = EvidenceFile { transform: transform.map(|t| t.as_object().unwrap().clone()), ..added };
        self.ctx.evidence_items.lock().unwrap().insert(sha256.clone(), item);
        sha256
    }

    /// 128 x 128 pixels: `ground` everywhere, `other` in the left half. The last pixel differs from
    /// picture to picture, so that each has its own hash.
    fn picture(&self, ground: [u8; 4], other: [u8; 4], transform: Value) -> String {
        let mut png = std::io::Cursor::new(Vec::new());
        let mut picture = RgbaImage::from_fn(128, 128, |x, _| Rgba(if x < 64 { other } else { ground }));
        let count = u8::try_from(self.ctx.evidence_items.lock().unwrap().len()).unwrap();
        picture.get_pixel_mut(127, 127).0[2] = count;
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        self.file(&png.into_inner(), Some(transform))
    }

    /// Woods in May, the left half built over in June.
    fn site(&self) -> (String, String) {
        let old = self.picture(WOODS, WOODS, drawn("2024-05-12", "true_color", AREA));
        let new = self.picture(WOODS, ROOFS, drawn("2024-06-14", "true_color", AREA));
        (old, new)
    }

    async fn run(&self, before: &str, after: &str) -> Result<RunSummary, AdapterError> {
        let input = json!({"before_sha256": before, "after_sha256": after});
        adapter().run(&self.ctx, SceneChangeInput::validate(&input).unwrap()).await
    }

    fn calls(&self) -> usize {
        self.ctx.llm_calls().len()
    }
}

const WOODS: [u8; 4] = [10, 20, 10, 255];
const ROOFS: [u8; 4] = [200, 200, 200, 255];
const NOTHING: [u8; 4] = [0, 0, 0, 0];

/// A change in shown pixels.
fn change(at: [i32; 4], confidence: f64) -> Value {
    json!({
        "after": "a bright area", "before": "woods", "box": at, "confidence": confidence,
        "kind": "building", "what": "A site was built.",
    })
}

fn answer(verdict: &str, changes: &[Value], hidden: &[Value]) -> Value {
    json!({
        "changes": changes, "hidden": hidden, "not_counted": ["The fields are drier."],
        "summary": "In words.", "verdict": verdict,
    })
}

#[tokio::test]
async fn geo031_ai002_a_change_cites_both_pictures_and_lies_on_the_map() {
    let case = Case::new([answer("changed", &[change([0, 0, 128, 256], 0.9)], &[])]);
    let (old, new) = case.site();
    // Given the wrong way round: the earlier one is still "before".
    let summary = case.run(&new, &old).await.unwrap();
    assert_eq!(summary.message, "1 change between 2024-05-12 and 2024-06-14");
    assert_eq!((summary.results, summary.evidence), (1, 0));

    let [result] = &case.ctx.results()[..] else { panic!("one result") };
    assert_eq!((&result["verdict"], &result["verdict_note"]), (&json!("changed"), &Value::Null));
    assert_eq!((&result["before"]["sha256"], &result["after"]["sha256"]), (&json!(old), &json!(new)));
    assert_eq!((&result["days_apart"], &result["detail_m"]), (&json!(33), &json!(10.0)));
    let found = &result["changes"][0];
    assert_eq!((&found["before"], &found["after"]), (&json!("woods"), &json!("a bright area")));
    assert_eq!((&found["box"], &found["size_m"]), (&json!([0.0, 0.0, 0.5, 1.0]), &json!([640.0, 1280.0])));
    let bbox: Vec<f64> = found["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(bbox.iter().zip([13.0, 52.0, 13.05, 52.0616]).all(|(a, b)| (a - b).abs() < 1e-9), "{bbox:?}");
    assert_eq!(result["not_counted"], json!(["The fields are drier."]));
    let from = ["provider", "model", "prompt"].map(|k| result[k].as_str().unwrap().to_owned());
    assert_eq!(from, ["anthropic", "fake-model", "scene_change.v1"]);
    assert!(case.ctx.emits().is_empty() && case.ctx.captures().is_empty());

    // The model saw the earlier one first, both at one size, with the scale and no place or scene name.
    let calls = case.ctx.llm_calls();
    let labels: Vec<&str> = calls[0].images.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["before", "after"]);
    let values = &calls[0].values;
    let of = |key: &str| values[key].as_str();
    assert_eq!((of("before_date"), of("after_date"), of("days")), ("2024-05-12", "2024-06-14", "33"));
    assert_eq!((of("detail_m"), of("smallest_m"), of("detail_px")), ("10", "30", "2.0"));
    assert_eq!(of("latitude"), "52 degrees north");
    assert!(!values.values().any(|v| v.contains("13.") || v.contains("scene of")));
}

#[tokio::test]
async fn geo031_no_visible_change_and_cant_tell_are_full_answers() {
    for (verdict, says) in [
        ("no_visible_change", "No visible change between 2024-05-12 and 2024-06-14"),
        ("cant_tell", "Can't tell what changed between 2024-05-12 and 2024-06-14"),
    ] {
        let case = Case::new([answer(verdict, &[], &[])]);
        let (old, new) = case.site();
        assert_eq!(case.run(&old, &new).await.unwrap().message, says);
        let result = &case.ctx.results()[0];
        assert_eq!((&result["verdict"], &result["verdict_note"]), (&json!(verdict), &Value::Null));
        assert_eq!((&result["changes"], &result["summary"]), (&json!([]), &json!("In words.")));
    }
}

/// An answer that fails a check becomes "can't tell", never an all-clear.
#[tokio::test]
async fn geo031_what_does_not_hold_up_is_not_an_all_clear() {
    let without = |key: &str| {
        let mut c = change([0, 0, 128, 256], 0.9);
        c[key] = json!(" ");
        c
    };
    let cloud = |right| json!({"box": [0, 0, right, 256], "picture": "before", "why": "cloud"});
    let cases = [
        // (the answer, the verdict that stands, a word of the note, dropped)
        (answer("changed", &[without("before")], &[]), "cant_tell", "both pictures", 1),
        (answer("changed", &[change([400, 0, 420, 9], 0.9)], &[]), "cant_tell", "both pictures", 1),
        (answer("changed", &[change([140, 0, 256, 240], 0.9)], &[]), "cant_tell", "both pictures", 1),
        (answer("changed", &[json!("a site")], &[]), "cant_tell", "both pictures", 1),
        (answer("changed", &[], &[]), "cant_tell", "both pictures", 0),
        (answer("no_visible_change", &[without("after")], &[]), "cant_tell", "both pictures", 1),
        (answer("changed", &[change([0, 0, 128, 256], 0.3)], &[]), "cant_tell", "not sure enough", 0),
        (answer("no_visible_change", &[], &[cloud(180)]), "cant_tell", "70% of the place", 0),
        (answer("no_visible_change", &[], &[cloud(60)]), "no_visible_change", "", 0),
        (answer("no_visible_change", &[change([0, 0, 128, 256], 0.9)], &[]), "changed", "counts", 0),
        // A change beside a cloud is still a change.
        (answer("cant_tell", &[change([0, 0, 128, 256], 0.9)], &[cloud(180)]), "changed", "counts", 0),
    ];
    for (n, (reply, verdict, note, dropped)) in cases.into_iter().enumerate() {
        let case = Case::new([reply]);
        let (old, new) = case.site();
        case.run(&old, &new).await.unwrap();
        let result = &case.ctx.results()[0];
        assert_eq!(result["verdict"], verdict, "case {n}");
        assert!(result["verdict_note"].as_str().unwrap_or_default().contains(note), "case {n}: {result}");
        assert_eq!(result["dropped"].as_array().unwrap().len(), dropped, "case {n}");
    }
}

#[tokio::test]
async fn a_change_where_one_picture_has_no_data_is_dropped() {
    let case = Case::new([answer("changed", &[change([0, 0, 120, 256], 0.9)], &[])]);
    let old = case.picture(WOODS, NOTHING, drawn("2024-05-12", "true_color", AREA));
    let new = case.picture(WOODS, ROOFS, drawn("2024-06-14", "true_color", AREA));
    case.run(&old, &new).await.unwrap();
    let result = &case.ctx.results()[0];
    assert_eq!(result["verdict"], "cant_tell");
    assert_eq!(result["dropped"], json!(["\"A site was built.\" lies where one picture has no data"]));
    assert_eq!(case.ctx.llm_calls()[0].values["before_empty"], "50%");
}

#[tokio::test]
async fn pictures_without_common_ground_cost_no_model_call() {
    let case = Case::new([]);
    let old = case.picture(NOTHING, WOODS, drawn("2024-05-12", "true_color", AREA));
    let new = case.picture(WOODS, NOTHING, drawn("2024-06-14", "true_color", AREA));
    let summary = case.run(&old, &new).await.unwrap();
    assert!(summary.message.starts_with("Can't tell"));
    let result = &case.ctx.results()[0];
    assert_eq!((&result["verdict"], &result["model"]), (&json!("cant_tell"), &Value::Null));
    assert_eq!(case.calls(), 0);
}

#[tokio::test]
async fn what_can_not_be_compared_is_refused_before_the_model_is_asked() {
    let case = Case::new([]);
    let (old, new) = case.site();
    let add = |day, style, area| case.picture(WOODS, ROOFS, drawn(day, style, area));
    let elsewhere = add("2024-07-01", "true_color", [14.0, 52.0, 14.1, 52.0616]);
    let same_time = add("2024-05-12", "true_color", AREA);
    let radar = add("2024-07-02", "radar", AREA);
    let undated = case.file(b"no picture", None);
    let broken = case.file(b"not a png", Some(drawn("2024-07-03", "true_color", AREA)));
    let missing = "0".repeat(64);
    for (other, class, says) in [
        (&elsewhere, ErrorClass::InvalidInput, "same area"),
        (&same_time, ErrorClass::InvalidInput, "same time"),
        (&radar, ErrorClass::InvalidInput, "draw both the same way"),
        (&undated, ErrorClass::InvalidInput, "not a dated satellite picture"),
        (&missing, ErrorClass::InvalidInput, "no evidence"),
        (&broken, ErrorClass::ParseError, "could not be read"),
    ] {
        let error = case.run(&old, other).await.unwrap_err();
        assert_eq!(error.class, class, "{says}");
        assert!(error.message.contains(says), "{}", error.message);
    }
    assert!(case.calls() == 0 && case.ctx.results().is_empty());

    let mut blind = FakeLlm::new([]);
    blind.has_vision = false;
    let case = Case::with(blind);
    let (a, b) = case.site();
    assert_eq!((&a, &b), (&old, &new));
    assert_eq!(case.run(&a, &b).await.unwrap_err().class, ErrorClass::NotConfigured);
}

#[test]
fn the_input_is_two_different_hashes() {
    let hash = "a".repeat(64);
    let errors = |raw: Value| SceneChangeInput::validate(&raw).unwrap_err().len();
    assert_eq!(errors(json!([])), 1);
    assert_eq!(errors(json!({})), 2);
    assert_eq!(errors(json!({"before_sha256": hash, "after_sha256": "b"})), 1);
    assert_eq!(errors(json!({"before_sha256": hash, "after_sha256": hash})), 1);
}
