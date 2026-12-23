//! `heimdall geoint-eval` (GEO-021) on the smoke corpus, with a scripted model: what it prints, its
//! exit codes and the baseline it keeps.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser as _;
use heimdall_ai::testing::{FakeProvider, fixed_providers};
use heimdall_cli::commands::eval::ProviderSource;
use heimdall_cli::commands::geoint_eval::geoint_eval_with;
use heimdall_cli::{Cli, Command, Console};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn smoke() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("heimdall-ai-eval/geoint_corpus")
}

/// One round per photo, straight to a place.
fn script(places: [(f64, f64); 2]) -> Vec<String> {
    let guess = |(lat, lon): (f64, f64)| {
        json!({"assessment": "A look.", "scene_tags": [], "skills": [], "tool_calls": [], "guesses": [
            {"label": "Here", "lat": lat, "lon": lon, "radius_m": 1000, "confidence": 0.3, "reasoning": "So."}]})
        .to_string()
    };
    places.map(guess).to_vec()
}

const RIGHT: [(f64, f64); 2] = [(39.9986, 116.2680), (28.5621, -80.5772)];
const WRONG: [(f64, f64); 2] = [(48.86, 2.35), (28.5621, -80.5772)];

async fn run(args: &[&str], replies: Vec<String>) -> (u8, String) {
    // The parts MG.7c adds would ask the model more than the script answers.
    let environ: Vec<(String, String)> = ["LEADS", "CHALLENGE"]
        .iter()
        .map(|part| (format!("HEIMDALL_ADAPTER__AI_GEOLOCATE__{part}"), "false".to_owned()))
        .collect();
    let command = Cli::try_parse_from(["heimdall", "geoint-eval"].iter().chain(args)).unwrap().command;
    let Command::GeointEval(args) = command else { panic!("another command") };
    let (mut out, mut err, mut input) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
    let mut console = Console { out: &mut out, err: &mut err, input: &mut input, interactive: false };
    let providers = fixed_providers(Some(Arc::new(FakeProvider::new(replies))), None);
    let code =
        geoint_eval_with(args, &mut console, &environ, ProviderSource::Fixed(providers)).await.unwrap();
    (code, String::from_utf8(out).unwrap())
}

#[tokio::test]
async fn geo021_refusals_need_no_services() {
    let corpus = smoke().to_string_lossy().into_owned();
    let run = async |args: &[&str]| run(&[&["--corpus", &corpus], args].concat(), Vec::new()).await;
    assert_eq!(run(&["--check"]).await, (0, "ok: 2 photos\n".to_owned()));
    assert_eq!(run(&["--item", "p009"]).await, (2, "FAIL unknown photos: p009\n".to_owned()));
    let whole = "FAIL --update-baseline needs the whole corpus and nothing switched off\n".to_owned();
    assert_eq!(run(&["--item", "p001", "--update-baseline"]).await, (2, whole.clone()));
    assert_eq!(run(&["--no-match", "--update-baseline"]).await, (2, whole));
    let (code, out) = run(&["--policy", "local_only"]).await;
    assert!(code == 2 && out.starts_with("FAIL NotConfigured: "), "{out}");
    if heimdall_adapters::registry(&[]).unwrap().get("geo_match").is_none() {
        let none = "FAIL this version has no matching to switch off\n".to_owned();
        assert_eq!(run(&["--no-match"]).await, (2, none));
    }
}

#[tokio::test]
async fn geo021_a_broken_corpus_is_listed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("manifest.jsonl"), "{}\n{\"id\": 1}\n").unwrap();
    let (code, out) = run(&["--corpus", &dir.path().to_string_lossy()], Vec::new()).await;
    assert_eq!(
        (code, out.lines().filter(|l| l.starts_with("FAIL corpus: manifest.jsonl line ")).count()),
        (2, 2)
    );
}

#[tokio::test]
async fn geo021_the_gate_follows_the_stored_baseline() {
    let Some(db) = heimdall_store::testing::TestDatabase::empty().await else { return };
    db.drop().await;
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    let (corpus, baseline, report) = (smoke().to_string_lossy().into_owned(), path("b.json"), path("r.json"));
    let records = path("records");
    let common = ["--corpus", &corpus, "--baseline", &baseline, "--max-rounds", "1", "--records", &records];
    let run = async |args: &[&str], places| run(&[&common, args].concat(), script(places)).await;

    let (code, out) = run(&["--update-baseline", "--out", &report], RIGHT).await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("  p001: 0.0 km off, right country, 1 rounds, 0 tool calls\n"), "{out}");
    assert!(
        out.contains("within_1km") && out.contains(&format!("stored as the baseline: {baseline}")),
        "{out}"
    );
    assert!(out.contains("per photo solved (within 25 km): unknown (no price set)"), "{out}");
    let read = |path: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(read(&report)["summary"], read(&baseline));
    assert_eq!(read(&report)["photos"][0]["id"], "p001");
    assert!(out.contains(&format!("records: {records}\n")), "{out}");
    assert_eq!(read(&path("records/p002.json"))["photo"], read(&report)["photos"][1]);

    let (code, out) = run(&["--update-baseline"], WRONG).await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("FAIL within_25km dropped 0.500 from the baseline (1.000 -> 0.500)"), "{out}");
    assert!(out.contains("not stored as the baseline: it fails the gate"), "{out}");
    assert_eq!(read(&baseline)["metrics"]["within_25km"], json!(1.0));

    // Another budget doesn't compare, and says so instead of passing.
    let (code, out) = run(&["--max-tool-calls", "5"], RIGHT).await;
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("FAIL the baseline is for another budget; store a new one"), "{out}");

    let (code, out) = run(&["--item", "p002"], [WRONG[1], WRONG[1]]).await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("1 photos") && out.contains("no baseline compared"), "{out}");
}
