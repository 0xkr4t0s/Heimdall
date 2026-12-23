//! The geolocation evaluation end to end (GEO-021): the real agent runtime, runner, tools and solver
//! on the smoke corpus, with a scripted model and recorded tool calls. `record_the_smoke_corpus`
//! makes the recordings.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
use heimdall_ai::testing::{FakeProvider, ScriptedTurn, fixed_providers};
use heimdall_ai::types::Usage;
use heimdall_ai_eval::geoint_eval::score::{Photo, Report, gate};
use heimdall_ai_eval::geoint_eval::{self, BenchParts, Part, Record};
use heimdall_core::Settings;
use heimdall_geoint_types::Budget;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn smoke() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("geoint_corpus")
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

/// A prompt with its tool results in one order. They come in the order the calls ended, and a recording
/// runs several calls at once.
fn results_sorted(prompt: &str) -> String {
    let (open, close) = ("<tool_results>\n", "\n</tool_results>");
    let Some((before, rest)) = prompt.split_once(open) else { return prompt.to_owned() };
    let (results, after) = rest.split_once(close).unwrap();
    let mut calls: Vec<&str> = results.split("\n\nCall ").collect();
    calls[1..].sort_unstable();
    format!("{before}{open}{}{close}{after}", calls.join("\n\nCall "))
}

fn triage(place: &str, lat: f64, lon: f64, query: &str) -> String {
    json!({
        "assessment": "A first look.", "scene_tags": [], "skills": [],
        "guesses": [{"label": place, "lat": lat, "lon": lon, "radius_m": 100_000, "confidence": 0.3,
                     "reasoning": "It looks like it."}],
        "tool_calls": [
            {"tool": "geo_nominatim", "reason": "Where it is.", "input": json!({"query": query}).to_string()},
            {"tool": "media_crop", "reason": "A closer look.", "input": json!({
                "image_sha256": "subject", "x": 100, "y": 100, "width": 200, "height": 200}).to_string()},
        ],
    })
    .to_string()
}

fn round(place: &str, lat: f64, lon: f64, country: &str) -> String {
    json!({
        "assessment": "The search settles it.",
        "clues": [{"ref": "n1", "type": "landmark", "summary": "A known landmark", "reading": [],
            "picture": "subject", "box": [100, 100, 300, 300], "confidence": 0.9, "skill": "",
            "constraints": [{"kind": "country_in", "value": json!([country]).to_string()}]}],
        "places": [{"label": place, "lat": lat, "lon": lon, "radius_m": 200, "confidence": 0.8,
                    "supports": ["n1"], "contradicts": [], "reasoning": "It is this landmark."}],
        "tool_calls": [], "skills": [], "references": [], "work_done": true,
        "work_done_reason": "The landmark is found.",
    })
    .to_string()
}

const TOWER: &str = "Tower of Buddhist Incense, Beijing";
const PAD: &str = "Space Launch Complex 40";

/// The first photo solved; the second placed in the right country, 230 km off.
fn script() -> Vec<String> {
    vec![
        triage("Beijing", 39.9, 116.4, TOWER),
        round(TOWER, 39.9978, 116.2680, "CN"),
        triage("Florida", 28.0, -81.0, PAD),
        round("Jacksonville", 30.33, -81.66, "US"),
    ]
}

fn parts(corpus: &Path, model: &Arc<FakeProvider>, environ: Vec<(String, String)>) -> BenchParts {
    let registry = heimdall_adapters::registry(&environ).unwrap();
    // Their model calls and lookups are not in the script.
    let off: BTreeSet<Part> =
        [Part::Leads, Part::Challenge].into_iter().filter(|p| p.exists(&registry)).collect();
    BenchParts {
        corpus: corpus.to_path_buf(),
        settings: Settings::from_vars(environ.clone()).unwrap(),
        environ,
        providers: fixed_providers(Some(model.clone()), None),
        policy: "hosted".to_owned(),
        budget: Budget { max_rounds: 4, max_tool_calls: 10, max_input_tokens: 400_000 },
        outside_tools: false,
        off,
        judge: false,
        record: None,
        records: None,
    }
}

fn record(dir: &Path, id: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{id}.json"))).unwrap()).unwrap()
}

fn model(replies: Vec<String>) -> Arc<FakeProvider> {
    let usage = Usage { input_tokens: Some(1000), output_tokens: Some(100), cost_micros: None };
    Arc::new(FakeProvider::new(replies).with_usage(usage))
}

/// USD per million tokens of the scripted model.
fn prices() -> (String, String) {
    ("HEIMDALL_AI__PRICES".to_owned(), r#"{"fake-model": {"input": 10, "output": 50}}"#.to_owned())
}

/// Tests that need Postgres and Redis pass without them outside CI, as elsewhere in the workspace.
async fn services() -> bool {
    match heimdall_store::testing::TestDatabase::empty().await {
        Some(db) => {
            db.drop().await;
            true
        }
        None => false,
    }
}

async fn run(parts: BenchParts) -> Report {
    let items = geoint_eval::load(&parts.corpus).unwrap();
    geoint_eval::evaluate(parts, &items, &mut |_: &Photo| {}).await.unwrap()
}

#[tokio::test]
async fn geo021_the_smoke_corpus_runs_from_its_recordings() {
    if !services().await {
        return;
    }
    let steps = json!({"steps": [
        {"step": "Qing architecture", "verdict": "partly", "why": "It names the landmark."},
        {"step": "Kunming Lake", "verdict": "missing", "why": "Not mentioned."},
        {"step": "The tower", "verdict": "found", "why": "Named."},
        {"step": "Looking south", "verdict": "found", "why": "Named."},
    ]});
    let mut replies = script();
    replies.insert(2, steps.to_string());
    let model = model(replies);
    let kept = tempfile::tempdir().unwrap();
    let mut parts = parts(&smoke(), &model, vec![prices()]);
    parts.judge = true;
    parts.records = Some(kept.path().join("new/run"));
    let report = run(parts).await;
    let shown = serde_json::to_string_pretty(&report).unwrap();
    let (tower, pad) = (&report.photos[0], &report.photos[1]);

    assert_eq!((&tower.error, &pad.error), (&None, &None), "{shown}");
    assert_eq!(tower.stopped.as_deref(), Some("done"));
    assert_eq!(tower.not_recorded, Vec::<String>::new());
    let answer = tower.answer.as_ref().unwrap();
    assert_eq!((answer.label.as_str(), answer.countries.as_slice()), (TOWER, ["CN".to_owned()].as_slice()));
    assert!(answer.distance_km < 0.1 && tower.within(1) && tower.right_country(), "{shown}");
    assert!(!pad.within(200) && pad.within(750) && pad.right_country(), "{shown}");
    assert_eq!((tower.rounds, tower.tool_calls, tower.input_tokens, tower.output_tokens), (2, 2, 2000, 200));
    assert!((tower.reasoning.as_ref().unwrap().score - 0.625).abs() < 1e-9);
    assert_eq!(pad.reasoning, None); // no reference chain

    let summary = &report.summary;
    let metric = |name: &str| summary.metrics[name];
    assert_eq!(["within_1km", "within_25km", "within_750km", "country"].map(metric), [0.5, 0.5, 1.0, 1.0]);
    // Two photos of two calls each at $0.015; one is solved.
    assert!(
        (summary.cost_usd.unwrap() - 0.06).abs() < 1e-9 && summary.cost_per_solved_usd == summary.cost_usd
    );
    assert!(summary.prompts.iter().any(|p| p.starts_with("geolocate_triage.")), "{shown}");
    assert_eq!(gate(summary, Some(summary)), Vec::<String>::new());

    // Everything the run left is on file: the steps, the model's calls with their cost, the runs.
    let record = record(&kept.path().join("new/run"), "p001");
    assert_eq!(record["photo"], serde_json::to_value(tower).unwrap());
    let investigation = &record["investigation"];
    let kinds: Vec<&str> =
        investigation["steps"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert!(
        ["triage", "round", "tool_call", "tool_result", "solver"].iter().all(|k| kinds.contains(k)),
        "{kinds:?}"
    );
    assert_eq!(investigation["steps_total"], json!(kinds.len()));
    assert!(investigation["candidates"][0]["score_parts"].is_object());
    let calls = record["model_calls"].as_array().unwrap();
    assert_eq!(
        (calls.len(), &calls[0]["input_tokens"], &calls[0]["cost_micros"]),
        (2, &json!(1000), &json!(15000))
    );
    let ran = record["runs"].as_array().unwrap();
    assert!(ran.iter().any(|r| r["adapter"] == "geo_nominatim" && r["status"] == "succeeded"), "{ran:?}");
    assert_eq!(record["messages"], json!([]));

    // The agent saw what the recorded search found, and nothing that names the photo.
    let asked = model.prompts();
    assert!(asked[1].user.contains("116.2"), "{}", asked[1].user);
    assert!(asked.iter().take(2).all(|p| !p.user.contains("p001")), "the photo's id reached the model");
}

/// AI-012: the comparison of the two shapes is this harness with one setting changed.
#[tokio::test]
async fn ai012_geo021_a_session_is_scored_like_rounds() {
    if !services().await {
        return;
    }
    let place = json!({"label": TOWER, "lat": 39.9978, "lon": 116.2680, "radius_m": 200, "confidence": 0.8,
        "supports": [], "fits": [], "contradicts": [], "reasoning": "It is this landmark."});
    let lookup = json!({"query": TOWER, "reason": "Where it is."});
    let model = FakeProvider::conversing([
        ScriptedTurn::calls([("geo_nominatim", lookup)]),
        ScriptedTurn::calls([("add_places", json!({"places": [place]}))]),
        ScriptedTurn::says("The tower."),
    ])
    .with_usage(Usage { input_tokens: Some(1000), output_tokens: Some(100), cost_micros: None });
    // What the reader of outside text picks from the lookup: nothing.
    model.push_replies([json!({"whole": [], "quotes": [], "instructions": []}).to_string()]);
    let shape = ("HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE".to_owned(), "session".to_owned());
    let kept = tempfile::tempdir().unwrap();
    let mut parts = parts(&smoke(), &Arc::new(model), vec![prices(), shape]);
    parts.records = Some(kept.path().to_path_buf());
    let items: Vec<_> = geoint_eval::load(&parts.corpus).unwrap().into_iter().take(1).collect();
    let report = geoint_eval::evaluate(parts, &items, &mut |_: &Photo| {}).await.unwrap();
    let shown = serde_json::to_string_pretty(&report).unwrap();
    let photo = &report.photos[0];
    assert_eq!((photo.error.as_deref(), photo.stopped.as_deref()), (None, Some("done")), "{shown}");
    assert!(photo.answer.as_ref().unwrap().distance_km < 1.0, "{shown}");
    assert!(photo.not_recorded.is_empty() && photo.cost_usd.unwrap() > 0.0, "{shown}");
    assert_eq!(report.summary.prompts, ["geolocate_session.v1", "quote_outside.v1"], "{shown}");
    let messages = record(kept.path(), "p001")["messages"].as_array().unwrap().clone();
    assert!(
        messages.len() >= 6 && messages.last().unwrap().to_string().contains("The tower."),
        "{messages:?}"
    );
}

#[tokio::test]
async fn geo021_a_call_without_a_recording_fails_and_is_counted() {
    if !services().await {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    copy(&smoke(), dir.path());
    std::fs::remove_dir_all(dir.path().join("fixtures")).unwrap();
    let model = model(script());
    let report = run(parts(dir.path(), &model, vec![])).await;
    let tower = &report.photos[0];
    assert_eq!(tower.not_recorded.len(), 1);
    assert!(tower.not_recorded[0].starts_with("geo_nominatim {"), "{:?}", tower.not_recorded);
    assert!(tower.error.is_none() && tower.within(1));
    // No price for the model: the cost is unknown, not zero.
    assert_eq!((report.summary.cost_usd, report.summary.not_recorded), (None, 2));
    assert!(!dir.path().join("fixtures").exists(), "a replay wrote a recording");
}

#[tokio::test]
async fn geo021_a_recorded_call_is_answered_the_same_without_the_network() {
    if !services().await {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    copy(&smoke(), dir.path());
    std::fs::remove_dir_all(dir.path().join("fixtures")).unwrap();
    let found = json!([{"place_id": 1, "lat": "10.5", "lon": "20.25", "display_name": "Made-up place",
        "category": "tourism", "type": "attraction", "importance": 0.5, "boundingbox": ["10", "11", "20", "21"]}]);
    let server = ScriptedServer::start(move |_| {
        // Slow enough that the crop asked for after it ends first.
        let slow = std::time::Duration::from_secs(1);
        Reply::ok(found.to_string()).header("Content-Type", "application/json").delay(slow)
    })
    .await
    .unwrap();
    let environ = vec![
        (
            "HEIMDALL_EGRESS__ROUTES".to_owned(),
            json!({"direct": {}, "home": {"proxy": server.url()}}).to_string(),
        ),
        ("HEIMDALL_ADAPTER__GEO_NOMINATIM__ENDPOINT".to_owned(), "http://nominatim.example".to_owned()),
    ];
    let first = model(script());
    let mut recording = parts(dir.path(), &first, environ);
    // The adapter's own route is "vpn", which doesn't exist here: the operator's choice has to hold.
    let overrides = vec![("geo_nominatim".to_owned(), json!({"egress_route": "home"}))];
    recording.record = Some(Record { browsers: None, overrides });
    let recorded = run(recording).await;
    assert_eq!(recorded.summary.not_recorded, 0, "{}", serde_json::to_string_pretty(&recorded).unwrap());
    let sent = server.requests().len();
    assert_eq!(sent, 2);

    let second = model(script());
    let replayed = run(parts(dir.path(), &second, vec![])).await;
    assert_eq!(server.requests().len(), sent);
    assert_eq!(replayed.photos, recorded.photos);
    let text = |m: &FakeProvider| m.prompts().iter().map(|p| results_sorted(&p.user)).collect::<Vec<_>>();
    assert!(text(&second)[1].contains("Made-up place"));
    assert_eq!(text(&second), text(&first));
}

#[tokio::test]
async fn geo021_a_failed_round_is_an_error_and_not_a_guess() {
    if !services().await {
        return;
    }
    let mut replies = script();
    replies[3] = "not JSON".to_owned();
    let model = model(replies);
    let kept = tempfile::tempdir().unwrap();
    let mut parts = parts(&smoke(), &model, vec![]);
    parts.records = Some(kept.path().to_path_buf());
    let report = run(parts).await;
    let pad = &report.photos[1];
    assert!(pad.error.as_ref().unwrap().contains("ParseError"), "{:?}", pad.error);
    assert_eq!(pad.answer, None);
    assert_eq!(gate(&report.summary, None), ["1 of 2 photos could not be scored"]);
    let failed = record(kept.path(), "p002");
    assert_eq!(failed["photo"]["error"], json!(pad.error));
    assert!(failed["investigation"]["steps"].to_string().contains("round_failed"));
}

/// Fills `geoint_corpus/fixtures` with what the public services answer to the script's calls:
/// `HEIMDALL_EGRESS__ROUTES='{"direct":{},"vpn":{...}}' cargo test -p heimdall-ai-eval --test
/// geoint_eval -- --ignored record_the_smoke_corpus`.
#[tokio::test]
#[ignore = "live: asks the public map services and rewrites the smoke corpus's recordings"]
async fn record_the_smoke_corpus() {
    let _ = std::fs::remove_dir_all(smoke().join("fixtures"));
    let environ = std::env::vars().filter(|(k, _)| k.starts_with("HEIMDALL_EGRESS__")).collect();
    let model = model(script());
    let mut parts = parts(&smoke(), &model, environ);
    parts.record = Some(Record::default());
    let report = run(parts).await;
    assert_eq!((report.summary.errors, report.summary.not_recorded), (0, 0));
}
