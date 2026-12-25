//! `media_transcribe_language` (AI-019, ADR-0077): the speech of a recording, written down by the model
//! made for its language. A model that isn't on this machine is downloaded first.
//!
//! It is an adapter of its own because starting it is the operator's yes to that download: agents and
//! assistants are given `media_transcribe`, which only says that a better model exists.

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, Health, InputError, RunContext, RunSummary,
};
use serde_json::{Value, json};

use crate::models::{Fetched, LanguageModel, STORE, fetch, size};
use crate::{MediaTranscribe, SHA256, Task, TranscribeInput, config, py_str};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../language.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("media_transcribe_language's language.toml is valid")
});

/// The share of the progress that a download takes.
const DOWNLOAD_PCT: f64 = 50.0;

/// What the catalogue holds.
pub fn adapter() -> MediaTranscribeLanguage {
    MediaTranscribeLanguage::default()
}

/// The job input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageInput {
    pub media_sha256: String,
    /// One of [`crate::MODELS`]' languages.
    pub language: String,
}

fn languages() -> Vec<&'static str> {
    crate::MODELS.iter().map(|m| m.language).collect()
}

impl AdapterInput for LanguageInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let mut errors = Vec::new();
        let mut text = |key: &str, fits: &dyn Fn(&str) -> bool, want: &str| match raw.get(key) {
            None => {
                errors.push(InputError::at(key, "Field required"));
                String::new()
            }
            Some(Value::String(text)) if fits(text) => text.clone(),
            Some(_) => {
                errors.push(InputError::at(key, want));
                String::new()
            }
        };
        let media_sha256 =
            text("media_sha256", &|t| SHA256.is_match(t), "String should match pattern '^[0-9a-f]{64}$'");
        let known = languages();
        let want = format!("Value error, there is a model of its own for: {}", known.join(", "));
        let language = text("language", &|t| known.contains(&t), &want);
        if errors.is_empty() { Ok(Self { media_sha256, language }) } else { Err(errors) }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"media_sha256": self.media_sha256, "language": self.language}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "media_sha256": {
                    "description": "Audio or a video in this case",
                    "pattern": "^[0-9a-f]{64}$",
                    "title": "Audio or video",
                    "type": "string",
                },
                "language": {
                    "description": "The spoken language; its model is downloaded the first time",
                    "enum": languages(),
                    "title": "Language",
                    "type": "string",
                },
            },
            "required": ["media_sha256", "language"],
            "title": "LanguageInput",
            "type": "object",
        })
    }
}

/// The adapter.
#[derive(Debug, Clone, Default)]
pub struct MediaTranscribeLanguage {
    transcribe: MediaTranscribe,
}

impl MediaTranscribeLanguage {
    /// The same over another [`MediaTranscribe`] (a test's stand-in engine and models).
    pub fn over(transcribe: MediaTranscribe) -> Self {
        Self { transcribe }
    }

    fn model(&self, language: &str) -> Option<&'static LanguageModel> {
        self.transcribe.models.iter().find(|m| m.language == language)
    }
}

#[async_trait]
impl Adapter for MediaTranscribeLanguage {
    type Input = LanguageInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: LanguageInput) -> Result<RunSummary, AdapterError> {
        let model = self
            .model(&input.language)
            .ok_or_else(|| AdapterError::invalid_input(format!("no model for {}", input.language)))?;
        // Before the download: a run that can't work shouldn't fetch 1.5 GB first.
        self.transcribe.media(ctx, &input.media_sha256).await?;
        self.transcribe.model_dir(ctx)?;
        self.transcribe.tool_version(ctx).await?;
        let store = ctx.shared_cache_dir(STORE)?;
        let mut from = 0.0;
        if !model.installed(&store) {
            let base = py_str(config(ctx, "download_url")?);
            if fetch(ctx, model, &base, &store, DOWNLOAD_PCT).await? == Fetched::Cancelled {
                return Ok(RunSummary {
                    message: "cancelled; the next run goes on with the download".to_owned(),
                    results: 0,
                    evidence: 0,
                    tool_version: None,
                });
            }
            ctx.log().info(
                "speech model downloaded",
                &[("language", json!(model.language)), ("size", json!(size(model.bytes())))],
            );
            from = DOWNLOAD_PCT;
        }
        let input = TranscribeInput {
            media_sha256: input.media_sha256,
            language: Some(input.language),
            task: Task::Transcribe,
        };
        self.transcribe.transcribe(ctx, input, from).await
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        self.transcribe.healthcheck(ctx).await
    }
}
