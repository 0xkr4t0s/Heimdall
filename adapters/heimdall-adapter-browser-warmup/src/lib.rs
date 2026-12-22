//! `browser_warmup` (card A22): port of `backend/heimdall/adapters/browser_warmup/`.
//!
//! Opens a browser adapter's profile in the live view so the operator can accept consent screens and
//! do one search by hand (10-runbook §2). Run it once per engine after setup and after a profile is
//! recycled.
//!
//! The run borrows the target adapter's profile and egress route ([`Adapter::browser_of`]), so the
//! cookies it leaves behind are the ones that adapter will use. It makes no requests of its own: the
//! page it opens first is the only navigation, the rest is the operator's.

pub mod pyurl;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
    is_onion_url, require_tor,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use crate::pyurl::{URL_MAX_LENGTH, http_url};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("browser_warmup's adapter.toml is valid")
});

/// How long the operator has for the warm-up. The wait doesn't count towards `run_s`.
pub const HANDOFF_TIMEOUT_S: i64 = 1800;

/// The pattern of `adapter`, as pydantic-core runs it (the `regex` crate: `$` is the end of the
/// text, not before a final newline as in Python's `re`).
pub const ADAPTER_PATTERN: &str = r"^[a-z0-9_]{1,80}$";

static ADAPTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant pattern; the tests run it
    Regex::new(ADAPTER_PATTERN).expect("the adapter pattern compiles")
});

/// What the catalogue holds.
pub fn adapter() -> BrowserWarmup {
    BrowserWarmup
}

/// The job input (`WarmupInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarmupInput {
    /// The browser adapter to warm up.
    pub adapter: String,
    /// Page to open first, e.g. the engine; as pydantic's `HttpUrl` writes it (`str(url)`).
    pub start_url: Option<String>,
}

impl WarmupInput {
    /// An input for `adapter` with no start page.
    pub fn new(adapter: &str) -> Self {
        Self { adapter: adapter.to_owned(), start_url: None }
    }
}

fn read_adapter(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    if !ADAPTER_RE.is_match(text) {
        return Err(format!("String should match pattern '{ADAPTER_PATTERN}'"));
    }
    Ok(text.clone())
}

impl AdapterInput for WarmupInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of WarmupInput",
            )]);
        };
        let mut errors = Vec::new();
        let adapter = match object.get("adapter") {
            None => {
                errors.push(InputError::at("adapter", "Field required"));
                String::new()
            }
            Some(value) => read_adapter(value).unwrap_or_else(|msg| {
                errors.push(InputError::at("adapter", msg));
                String::new()
            }),
        };
        // `HttpUrl | None` is pydantic's nullable schema: null is None, anything else is a URL.
        let start_url = match object.get("start_url") {
            None | Some(Value::Null) => None,
            Some(value) => http_url(value).map_err(|msg| errors.push(InputError::at("start_url", msg))).ok(),
        };
        if errors.is_empty() { Ok(Self { adapter, start_url }) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "adapter": {
                    "description": "The browser adapter to warm up",
                    "pattern": ADAPTER_PATTERN,
                    "title": "Adapter",
                    "type": "string",
                },
                "start_url": {
                    "anyOf": [
                        {"format": "uri", "maxLength": URL_MAX_LENGTH, "minLength": 1, "type": "string"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "description": "Page to open first, e.g. the engine",
                    "title": "Start Url",
                },
            },
            "required": ["adapter"],
            "title": "WarmupInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        let mut out = Map::new();
        out.insert("adapter".to_owned(), Value::String(self.adapter.clone()));
        out.insert("start_url".to_owned(), self.start_url.clone().map_or(Value::Null, Value::String));
        Some(Value::Object(out))
    }
}

/// One result: the profile the operator warmed up (`<source_key>/<n>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmupResult {
    pub profile: String,
}

/// The operator's instructions on the hand-off.
pub fn handoff_reason(adapter: &str, profile: &str) -> String {
    format!(
        "Warm up the {adapter} profile ({profile}): accept any consent screens and do one search by \
         hand, then resume."
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BrowserWarmup;

#[async_trait]
impl Adapter for BrowserWarmup {
    type Input = WarmupInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    fn browser_of(&self, input: &WarmupInput) -> Option<String> {
        Some(input.adapter.clone())
    }

    async fn run(&self, ctx: &dyn RunContext, input: WarmupInput) -> Result<RunSummary, AdapterError> {
        let browser = ctx.browser()?;
        if let Some(start_url) = &input.start_url {
            if is_onion_url(start_url) {
                require_tor(ctx.egress())?; // 06 §2
            }
            browser.page().goto(start_url).await?;
        }
        ctx.needs_human(&handoff_reason(&input.adapter, browser.profile()), HANDOFF_TIMEOUT_S).await?;
        if ctx.cancelled().is_set() {
            return Ok(RunSummary {
                message: "cancelled before the warm-up was finished".to_owned(),
                ..RunSummary::default()
            });
        }
        let profile = browser.profile().to_owned();
        emit_result(ctx, &WarmupResult { profile: profile.clone() }).await?;
        Ok(RunSummary { message: format!("warmed up {profile}"), results: 1, ..RunSummary::default() })
    }
}
