//! Speech models of one language (AI-019, ADR-0077): the download, what `media_transcribe` says without
//! one and does with one. Small made-up models from a scripted server, the real ffmpeg, and a stand-in
//! for the engine; the engine's own part is tested in `tools/py/transcribe/`.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use heimdall_adapter_media_transcribe::language::{self, LanguageInput, MediaTranscribeLanguage};
use heimdall_adapter_media_transcribe::{
    LanguageModel, MODELS, MediaTranscribe, ModelFile, STORE, Task, TranscribeInput, adapter,
};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest, fake_tool};
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const CONFIG: &[u8] = b"{}";

fn weights() -> Vec<u8> {
    (0..200_000_u32).map(|i| (i * 7 % 251) as u8).collect()
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn small_models() -> &'static [LanguageModel] {
    let file = |name, body: &[u8]| ModelFile {
        name,
        bytes: body.len() as u64,
        sha256: leak(heimdall_core::canonical::sha256_hex(body)),
    };
    let files = Box::leak(Box::new([file("config.json", CONFIG), file("model.bin", &weights())]));
    let model = LanguageModel {
        language: "bn",
        title: "Bengali",
        repo: "someone/bengali-model",
        revision: "0123456789abcdef",
        files,
    };
    Box::leak(Box::new([model]))
}

/// The host of the models: whole files, or the part asked for.
fn serve(request: &SeenRequest) -> Reply {
    let body = if request.target.ends_with("/config.json") { CONFIG.to_vec() } else { weights() };
    match request.header("range") {
        None => Reply::ok(body),
        Some(range) => {
            let from: usize = range.trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap();
            let span = format!("bytes {from}-{}/{}", body.len() - 1, body.len());
            Reply::status(206).header("content-range", &span).body(&body[from..])
        }
    }
}

struct Bench {
    dir: tempfile::TempDir,
    models: &'static [LanguageModel],
}

impl Bench {
    /// With an engine that keeps its arguments and prints `lines`.
    fn new(lines: &[Value]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("models/small")).unwrap();
        std::fs::write(root.join("models/small/model.bin"), b"general").unwrap();
        let out: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(root.join("out.jsonl"), out.join("\n") + "\n").unwrap();
        let d = root.display();
        fake_tool(
            &root.join("engine.sh"),
            &format!(
                "if [ \"$1\" = --version ]; then echo 'faster-whisper 1.2.1'; exit 0; fi\n\
                 printf '%s\\n' \"$@\" > '{d}/argv.txt'\ncat '{d}/out.jsonl'\n"
            ),
        )
        .unwrap();
        Self { dir, models: small_models() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn model_dir(&self) -> PathBuf {
        self.models[0].dir(&self.path("cache").join(STORE))
    }

    fn general(&self) -> MediaTranscribe {
        adapter().with_engine(self.path("engine.sh").to_string_lossy()).with_models(self.models)
    }

    fn own(&self) -> MediaTranscribeLanguage {
        MediaTranscribeLanguage::over(self.general())
    }

    fn context(&self, server: Option<&ScriptedServer>) -> (FakeContext, String) {
        let mut config = language::adapter().meta().config.clone();
        config.insert("models_dir".into(), json!(self.path("models").to_string_lossy()));
        config.insert("download_url".into(), json!("http://models.example"));
        let mut ctx = FakeContext::new(&language::adapter())
            .with_scratch(self.path("scratch"))
            .with_cache(self.path("cache"))
            .with_config(config);
        if let Some(server) = server {
            ctx = ctx.with_proxy_http(&server.url());
        }
        let ogg = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/2026-10-10_harbour_speech.ogg");
        let sha = ctx.add_evidence(&ogg, "audio/ogg", "upload").unwrap().reference.sha256.to_string();
        (ctx, sha)
    }

    fn argv(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("argv.txt")).unwrap().lines().map(str::to_owned).collect()
    }
}

fn info(more: &Value) -> Value {
    let mut line = json!({"type": "info", "language": "bn", "language_probability": 0.9, "duration": 9.9});
    line.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    line
}

fn heard() -> [Value; 2] {
    [
        info(&json!({"own_model": "used"})),
        json!({"type": "segment", "start": 1.0, "end": 2.5, "text": " নাম কী?", "avg_logprob": -0.3, "no_speech_prob": 0.0}),
    ]
}

fn bengali(sha: &str) -> LanguageInput {
    LanguageInput { media_sha256: sha.to_owned(), language: "bn".to_owned() }
}

#[tokio::test]
async fn ai019_the_model_is_downloaded_once_and_writes_the_transcript() {
    let bench = Bench::new(&heard());
    let server = ScriptedServer::start(serve).await.unwrap();
    let (ctx, sha) = bench.context(Some(&server));
    let summary = bench.own().run(&ctx, bengali(&sha)).await.unwrap();
    assert_eq!((summary.results, summary.evidence), (1, 1));
    assert_eq!(std::fs::read(bench.model_dir().join("model.bin")).unwrap(), weights());

    let result = &ctx.results()[0];
    assert_eq!(result["own_model"], "used");
    assert_eq!(result["model"], "bengali-model");
    assert_eq!(result["text"], "নাম কী?");
    assert_eq!(result.get("language_models"), None);
    let transform = Value::Object(ctx.captures()[0].options.transform.clone().unwrap());
    assert_eq!(transform["model_sha256"], heimdall_core::canonical::sha256_hex(weights()));
    assert_eq!(transform["model_source"], "huggingface.co/someone/bengali-model@0123456789abcdef");
    assert_eq!(transform["params"]["beam_size"], 1);
    let own = format!("bn={}", bench.model_dir().display());
    assert!(bench.argv().windows(2).any(|w| w == ["--own-model", own.as_str()]), "{:?}", bench.argv());

    let progress = ctx.progress_calls.lock().unwrap().clone();
    assert!(progress[0].1.starts_with("Downloading the Bengali speech model"), "{progress:?}");
    assert!(progress.windows(2).all(|w| w[0].0 <= w[1].0), "{progress:?}");

    // The other adapter has it too, and no run asks for it again.
    let asked = server.requests().len();
    assert_eq!(asked, 2);
    bench.general().run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    assert!(bench.argv().contains(&own));
    bench.own().run(&ctx, bengali(&sha)).await.unwrap();
    assert_eq!(server.requests().len(), asked);
}

#[tokio::test]
async fn ai019_without_the_model_it_is_offered_and_nothing_is_kept() {
    let bench = Bench::new(&[info(&json!({"own_model": "missing", "candidates": [["bn", 0.9]]}))]);
    let (ctx, sha) = bench.context(None);
    let summary = bench.general().run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    assert!(summary.message.contains("Bengali, which needs its own speech model"), "{}", summary.message);
    assert!(bench.argv().contains(&"bn=".to_owned()));
    let result = &ctx.results()[0];
    assert_eq!(result["own_model"], "missing");
    assert_eq!(result["transcript_sha256"], Value::Null);
    assert_eq!(result.get("likely_languages"), None);
    let bytes = weights().len() + CONFIG.len();
    assert_eq!(
        result["language_models"],
        json!([{"language": "bn", "title": "Bengali", "bytes": bytes, "installed": false}])
    );
    assert!(ctx.captures().is_empty());
}

#[tokio::test]
async fn ai019_an_unsure_language_is_asked_about() {
    let unsure = info(&json!({
        "language": "mr", "language_probability": 0.22, "candidates": [["mr", 0.22], ["bn", 0.13]]
    }));
    let bench = Bench::new(&[unsure]);
    let (ctx, sha) = bench.context(None);
    bench.general().run(&ctx, TranscribeInput::new(&sha)).await.unwrap();
    let result = &ctx.results()[0];
    assert_eq!(
        result["likely_languages"],
        json!([{"language": "mr", "probability": 0.22}, {"language": "bn", "probability": 0.13}])
    );
    assert_eq!(result["language_models"][0]["language"], "bn");

    // Not when the operator named it, and not for a translation, which the general model makes.
    let named = TranscribeInput { language: Some("mr".into()), ..TranscribeInput::new(&sha) };
    bench.general().run(&ctx, named).await.unwrap();
    let translated = TranscribeInput { task: Task::Translate, ..TranscribeInput::new(&sha) };
    bench.general().run(&ctx, translated).await.unwrap();
    assert!(!bench.argv().contains(&"--own-model".to_owned()));
    for result in &ctx.results()[1..] {
        assert_eq!((result.get("likely_languages"), result.get("language_models")), (None, None));
    }
}

#[tokio::test]
async fn ai019_a_broken_download_goes_on_where_it_stopped() {
    let bench = Bench::new(&heard());
    let part = PathBuf::from(format!("{}.part", bench.model_dir().display()));
    std::fs::create_dir_all(&part).unwrap();
    std::fs::write(part.join("model.bin"), &weights()[..50_000]).unwrap();
    let older = bench.path("cache").join(STORE).join("bn-older");
    std::fs::create_dir_all(&older).unwrap();
    let calls = AtomicUsize::new(0);
    let server = ScriptedServer::start(move |r| {
        // The first answer for the weights is lost.
        if r.target.ends_with("model.bin") && calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Reply::status(503);
        }
        serve(r)
    })
    .await
    .unwrap();
    let (ctx, sha) = bench.context(Some(&server));
    bench.own().run(&ctx, bengali(&sha)).await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].header("range"), Some("bytes=50000-"));
    assert_eq!(std::fs::read(bench.model_dir().join("model.bin")).unwrap(), weights());
    assert!(!older.exists() && !part.exists());
}

#[tokio::test]
async fn ai019_a_file_that_is_not_the_expected_one_is_thrown_away() {
    let bench = Bench::new(&heard());
    let server = ScriptedServer::start(|r| {
        let mut body = weights();
        body[9] ^= 1;
        if r.target.ends_with("model.bin") { Reply::ok(body) } else { serve(r) }
    })
    .await
    .unwrap();
    let (ctx, sha) = bench.context(Some(&server));
    let e = bench.own().run(&ctx, bengali(&sha)).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::ParseError);
    assert!(e.message.contains("isn't the file that was expected"), "{e:?}");
    assert!(!bench.model_dir().exists() && ctx.results().is_empty());
    let part = PathBuf::from(format!("{}.part", bench.model_dir().display()));
    assert!(!part.join("model.bin").exists());
}

#[tokio::test]
async fn ai019_nothing_is_downloaded_for_a_run_that_cannot_work() {
    let bench = Bench::new(&heard());
    let server = ScriptedServer::start(serve).await.unwrap();
    let (ctx, sha) = bench.context(Some(&server));
    let e = bench.own().run(&ctx, bengali(&"0".repeat(64))).await.unwrap_err();
    assert_eq!(e.class, ErrorClass::InvalidInput);
    ctx.cancelled.set();
    let summary = bench.own().run(&ctx, bengali(&sha)).await.unwrap();
    assert!(summary.message.starts_with("cancelled"), "{}", summary.message);
    assert!(!bench.model_dir().exists() && ctx.results().is_empty());
}

#[test]
fn ai019_the_input_names_a_language_with_a_model() {
    let sha = "a".repeat(64);
    let ok = LanguageInput::validate(&json!({"media_sha256": sha, "language": "bn"})).unwrap();
    assert_eq!(ok, bengali(&sha));
    for bad in
        [json!({}), json!({"media_sha256": sha, "language": "en"}), json!([]), json!({"media_sha256": 1})]
    {
        assert!(LanguageInput::validate(&bad).is_err(), "{bad}");
    }
    assert_eq!(LanguageInput::json_schema()["properties"]["language"]["enum"], json!(["bn"]));
}

#[test]
fn ai019_every_model_is_pinned() {
    for m in MODELS {
        assert_eq!(m.revision.len(), 40, "{}", m.language);
        assert!(m.files.iter().any(|f| f.name == "model.bin"));
        assert!(m.files.iter().all(|f| f.sha256.len() == 64 && f.bytes > 0));
    }
}

/// The real host still has every file at its pinned revision, with the size that is expected.
#[tokio::test]
#[ignore = "live: huggingface.co"]
async fn ai019_live_the_models_are_there() {
    let client = heimdall_adapter_sdk::testing::loopback_client(true);
    for m in MODELS {
        for f in m.files {
            let url = format!("https://huggingface.co/{}/resolve/{}/{}", m.repo, m.revision, f.name);
            let answer = client.get(url).header("range", "bytes=0-0").send().await.unwrap();
            let range = answer.headers()["content-range"].to_str().unwrap().to_owned();
            assert_eq!(range, format!("bytes 0-0/{}", f.bytes), "{}", f.name);
        }
    }
}
