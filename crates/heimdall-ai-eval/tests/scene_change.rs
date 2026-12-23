//! `ai_scene_change` on satellite pairs with known answers (GEO-031, 08 §6.3). Offline, the pairs are
//! checked and scored with a scripted model; `live_pairs` asks the real one.
#![allow(clippy::unwrap_used, clippy::print_stdout)] // `live_pairs` prints each answer

use std::collections::BTreeMap;
use std::path::PathBuf;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{LlmReply, LlmRequest, LlmSession};
use heimdall_adapter_sdk::{Adapter, AdapterError};
use heimdall_adapters::ai_scene_change::picture::{Picture, Side, open};
use heimdall_adapters::ai_scene_change::reply::Verdict;
use heimdall_adapters::ai_scene_change::{SceneChange, Settings, adapter, compare};
use heimdall_ai::policy::build_providers;
use heimdall_ai::prompts::{Prompts, render};
use heimdall_ai::{LlmProvider, OutputSchema};
use heimdall_ai_eval::testing::{ScriptedProvider, Step};
use heimdall_imaging::{ImageLimits, prepare_image};
use pretty_assertions::assert_eq;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// One pair of `scene_corpus/manifest.jsonl`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    id: String,
    before: String,
    after: String,
    latitude: f64,
    verdicts: Vec<Verdict>,
    #[serde(rename = "where")]
    region: Option<[f64; 4]>,
    what: String,
}

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scene_corpus")
}

fn pairs() -> Vec<Pair> {
    let text = std::fs::read_to_string(folder().join("manifest.jsonl")).unwrap();
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// A picture of the corpus as the adapter reads it from evidence.
fn picture(name: &str, latitude: f64) -> Picture {
    let png = std::fs::read(folder().join("pictures").join(format!("{name}.png"))).unwrap();
    let day = name.rsplit_once('_').unwrap().1;
    let acquired_at = format!("{day}T10:00:00Z");
    Picture {
        at: OffsetDateTime::parse(&acquired_at, &Rfc3339).unwrap(),
        side: Side {
            sha256: name.to_owned(),
            scene_id: name.to_owned(),
            acquired_at,
            style: "true_color".to_owned(),
            resolution_m: 10.0,
            credit: "Contains modified Copernicus Sentinel data".to_owned(),
        },
        // About 3.2 km a side. Only the latitude reaches the model.
        bbox: [0.0, latitude - 0.0144, 0.0288 / latitude.to_radians().cos(), latitude + 0.0144],
        pixels: open(&png).unwrap(),
    }
}

/// A provider as an adapter meets it in a run, without the database: the shipped prompt, pictures
/// re-encoded as the runner does it.
struct Session<'a>(&'a dyn LlmProvider);

#[async_trait]
impl LlmSession for Session<'_> {
    async fn input_chars(&self) -> Result<Option<i64>, AdapterError> {
        Ok(self.0.input_chars())
    }

    async fn hosted(&self) -> Result<bool, AdapterError> {
        Ok(self.0.hosted())
    }

    async fn vision(&self) -> Result<bool, AdapterError> {
        Ok(self.0.vision())
    }

    async fn image_limits(&self) -> Result<ImageLimits, AdapterError> {
        Ok(self.0.image_limits())
    }

    async fn structured_value(&self, request: LlmRequest) -> Result<LlmReply<Value>, AdapterError> {
        let version = request.version.map(|v| u64::try_from(v).unwrap());
        let prompt = Prompts::shipped().load(&request.prompt, version).unwrap();
        let limits = self.0.image_limits();
        let images =
            request.images.iter().map(|i| prepare_image(&i.data, &i.label, limits).unwrap()).collect();
        let rendered = render(&prompt, &request.values).unwrap().with_images(images);
        let accepts = |_: &Value| true;
        let schema = OutputSchema {
            name: &request.schema_name,
            json_schema: &request.schema,
            accepts: &accepts,
            thinking: false,
        };
        let out = self
            .0
            .structured(&rendered, &schema, None)
            .await
            .map_err(|e| AdapterError::parse_error(e.to_string()))?;
        let provenance: BTreeMap<String, String> =
            out.provenance.as_pairs().into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        println!("  {:?} tokens in, {:?} out", out.usage.input_tokens, out.usage.output_tokens);
        Ok(LlmReply {
            data: out.data,
            thinking: out.thinking,
            provenance,
            input_tokens: out.usage.input_tokens,
            output_tokens: out.usage.output_tokens,
        })
    }
}

fn settings() -> Settings {
    Settings::read(&adapter().meta().config).unwrap()
}

async fn ask(provider: &dyn LlmProvider, pair: &Pair) -> Result<SceneChange, AdapterError> {
    let two = [&pair.before, &pair.after].map(|name| picture(name, pair.latitude));
    let [before, after] = two;
    compare(&Session(provider), before, after, settings()).await
}

/// What is wrong with an answer, None when it is right: the verdict is one of the pair's, and a change
/// that counts has its middle in the part of the picture where it happened.
fn wrong(pair: &Pair, answer: &SceneChange) -> Option<String> {
    if !pair.verdicts.contains(&answer.verdict) {
        return Some(format!("says {:?}, not {:?}", answer.verdict, pair.verdicts));
    }
    let [left, top, right, bottom] = pair.region?;
    let sure = settings().sure;
    let found = answer.changes.iter().filter(|c| c.confidence >= sure).any(|c| {
        let (x, y) = (f64::midpoint(c.at[0], c.at[2]), f64::midpoint(c.at[1], c.at[3]));
        left <= x && x <= right && top <= y && y <= bottom
    });
    (!found).then(|| "names a change somewhere else".to_owned())
}

fn reply(verdict: &str, at: Option<[f64; 4]>) -> Step {
    let changes: Vec<Value> = at
        .into_iter()
        .map(|b| {
            json!({
                "after": "a bright structure", "before": "woods", "box": b.map(|v| v * 1280.0),
                "confidence": 0.9, "kind": "building", "what": "Something was built.",
            })
        })
        .collect();
    let body = json!({
        "changes": changes, "hidden": [], "not_counted": [], "summary": "As seen.", "verdict": verdict,
    });
    Step::Reply(body.to_string())
}

#[test]
fn geo031_the_pairs_are_whole_and_cover_each_answer() {
    let pairs = pairs();
    let mut ids: Vec<&str> = pairs.iter().map(|p| p.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), pairs.len());
    let mut used = Vec::new();
    for p in &pairs {
        assert!(!p.what.is_empty() && !p.verdicts.is_empty(), "{}", p.id);
        assert_eq!(p.region.is_some(), p.verdicts == [Verdict::Changed], "{}", p.id);
        let (before, after) = (picture(&p.before, p.latitude), picture(&p.after, p.latitude));
        assert!(before.at < after.at, "{}", p.id);
        assert_eq!((before.pixels.dimensions(), after.pixels.dimensions()), ((320, 320), (320, 320)));
        used.extend([format!("{}.png", p.before), format!("{}.png", p.after)]);
    }
    for verdict in [Verdict::Changed, Verdict::NoVisibleChange, Verdict::CantTell] {
        assert!(pairs.iter().filter(|p| p.verdicts == [verdict]).count() >= 2, "{verdict:?}");
    }
    used.sort();
    used.dedup();
    let mut files: Vec<String> = std::fs::read_dir(folder().join("pictures"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, used);
}

#[tokio::test]
async fn geo031_the_check_tells_right_answers_from_wrong_ones() {
    let pairs = pairs();
    let factory = pairs.iter().find(|p| p.id == "factory").unwrap();
    let days = pairs.iter().find(|p| p.id == "two_days").unwrap();
    let script = [
        reply("changed", Some([0.35, 0.35, 0.65, 0.7])),
        reply("changed", Some([0.0, 0.7, 0.1, 0.9])),
        reply("no_visible_change", None),
        reply("no_visible_change", None),
        reply("changed", Some([0.35, 0.35, 0.65, 0.7])),
    ];
    let provider = ScriptedProvider::new(script);
    assert_eq!(wrong(factory, &ask(&provider, factory).await.unwrap()), None);
    let elsewhere = wrong(factory, &ask(&provider, factory).await.unwrap());
    assert_eq!(elsewhere.as_deref(), Some("names a change somewhere else"));
    assert!(wrong(factory, &ask(&provider, factory).await.unwrap()).unwrap().contains("NoVisibleChange"));
    assert_eq!(wrong(days, &ask(&provider, days).await.unwrap()), None);
    assert!(wrong(days, &ask(&provider, days).await.unwrap()).is_some());

    // The shipped prompt takes what the adapter gives it, and neither says which place it is.
    let prompt = &provider.prompts()[0];
    assert_eq!(prompt.id, "scene_change.v1");
    assert!(prompt.user.contains("taken on 2019-09-11") && prompt.user.contains("730 days later"));
    assert!(prompt.user.contains("3200 m wide") && prompt.user.contains("about 10 m on the ground"));
    assert!(!format!("{}{}", prompt.system, prompt.user).to_lowercase().contains("gruenheide"));
    let labels: Vec<_> = prompt.images.iter().map(|i| (i.label(), i.width(), i.height())).collect();
    assert_eq!(labels, [("before", 1280, 1280), ("after", 1280, 1280)]);
}

/// `HEIMDALL_AI__ANTHROPIC_API_KEY=... cargo test -p heimdall-ai-eval --test scene_change -- --ignored
/// --nocapture live_pairs`: every pair once, each answer printed. `HEIMDALL_SCENE_PAIRS=harvest,snow`
/// asks only those. The model and route are the worker's (`HEIMDALL_AI__MODEL`, `HEIMDALL_AI__ROUTE`,
/// `HEIMDALL_EGRESS__ROUTES`); without a hosted key, the local vision model is asked.
#[tokio::test]
#[ignore = "live: asks the configured model about eleven picture pairs, and costs money"]
async fn live_pairs() {
    let environ: Vec<(String, String)> = std::env::vars().collect();
    let config = heimdall_core::config::Settings::from_vars(environ.clone()).unwrap();
    let providers = build_providers(&config, environ, None, None).unwrap();
    let provider = providers.hosted.clone().or(providers.local.clone()).expect("no model is configured");
    let only = std::env::var("HEIMDALL_SCENE_PAIRS").unwrap_or_default();
    let mut failed = Vec::new();
    for pair in pairs().iter().filter(|p| only.is_empty() || only.split(',').any(|id| id == p.id)) {
        println!("=== {}: {}", pair.id, pair.what);
        let problem = match ask(&*provider, pair).await {
            Ok(answer) => {
                println!("{}", serde_json::to_string_pretty(&answer).unwrap());
                wrong(pair, &answer)
            }
            Err(e) => Some(format!("failed: {e}")),
        };
        println!("--- {}: {}", pair.id, problem.as_deref().unwrap_or("right"));
        failed.extend(problem.map(|p| format!("{}: {p}", pair.id)));
    }
    assert!(failed.is_empty(), "{} wrong:\n{}", failed.len(), failed.join("\n"));
}
