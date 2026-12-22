//! `capture_onion` (W2.16, TI-004): the page capture of [`crate::CapturePage`] for pages on onion
//! services.
//!
//! It takes onion addresses only, as `capture_page` takes none, so a page is never opened over the
//! wrong route by picking the wrong tool. It refuses to run on any route but Tor, whatever the
//! operator set for it, and Tor being down ends the run before a page is asked for (06 §2). It has
//! its own browser profiles and never submits a page to a web archive.

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::EmitOptions;
use heimdall_adapter_sdk::pystr::strip;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, require_tor,
};
use heimdall_ftm::Props;
use heimdall_ftm::normalize;
use serde_json::{Value, json};

use crate::CapturePage;
use crate::pyurl::{URL_MAX_LENGTH, http_url, split};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../capture_onion.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("capture_onion's capture_onion.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> CaptureOnion {
    CaptureOnion::default()
}

/// The adapter: [`CapturePage`]'s capture under its own name, settings and profiles.
#[derive(Debug, Clone, Default)]
pub struct CaptureOnion(pub CapturePage);

/// The page to capture: an http(s) address on a v3 onion service. A bare onion address means its
/// start page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnionInput {
    pub url: String,
}

/// The onion service an address is on, `<56 characters>.onion`.
fn service_of(url: &str) -> Option<String> {
    normalize::onion(&split(url).ok()?.hostname()?).ok()
}

fn read_url(value: &Value) -> Result<String, String> {
    let bare = value.as_str().map(strip).filter(|text| !text.contains([':', '/', '?', '#', '@']));
    let url = match bare.filter(|text| normalize::onion(text).is_ok()) {
        Some(address) => http_url(&json!(format!("http://{address}/")))?,
        None => http_url(value)?,
    };
    if service_of(&url).is_none() {
        return Err(
            "Input should be an address on an onion service (v3); capture_page takes others".to_owned()
        );
    }
    Ok(url)
}

impl AdapterInput for OnionInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of OnionInput",
            )]);
        };
        let url = object.get("url").ok_or_else(|| "Field required".to_owned()).and_then(read_url);
        url.map(|url| Self { url }).map_err(|message| vec![InputError::at("url", message)])
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"url": self.url}))
    }

    fn json_schema() -> Value {
        json!({
            "title": "OnionInput",
            "type": "object",
            "required": ["url"],
            "properties": {
                "url": {
                    "type": "string", "minLength": 1, "maxLength": URL_MAX_LENGTH, "title": "Onion address",
                    "description": "A page on an onion service (http://….onion/…), opened over Tor",
                },
            },
        })
    }
}

#[async_trait]
impl Adapter for CaptureOnion {
    type Input = OnionInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: OnionInput) -> Result<RunSummary, AdapterError> {
        require_tor(ctx.egress())?;
        self.0.capture_url(ctx, &META, &input.url, false).await
    }
}

/// The onion service a captured page is on; nothing for any other page. The page's title names the
/// service only when it is the start page's.
pub(crate) async fn emit_service(
    ctx: &dyn RunContext,
    url: &str,
    title: Option<&str>,
    options: EmitOptions,
) -> Result<(), AdapterError> {
    let Some(address) = service_of(url) else { return Ok(()) };
    let start =
        split(url).is_ok_and(|parts| matches!(parts.path.as_str(), "" | "/") && parts.query.is_empty());
    let mut service = Props::new();
    service
        .set("onionAddress", [address.as_str()])
        .set("sourceUrl", [format!("http://{address}/")])
        .set("title", title.filter(|_| start));
    ctx.emit_entity("HdOnionService", &service, options).await?;
    Ok(())
}
