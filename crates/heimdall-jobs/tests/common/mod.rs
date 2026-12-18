//! The test adapters the fixture generator registered (`fixtures/adapters.json`), built again here:
//! the scripted ones run their input's `script` one context call at a step, the typed ones only
//! check their input the way the pydantic models did and return "done".
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::str::FromStr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, EmitOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, ErrorClass, InputError, Registry,
    RunContext, RunSummary,
};
use heimdall_ftm::Props;
use heimdall_store::sqlx;
use regex::Regex;
use serde_json::{Map, Value, json};

pub const ADAPTERS: &str = include_str!("../fixtures/adapters.json");

static FIXTURE: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(ADAPTERS).unwrap());

/// The pool `request_cancel` writes through (the reference's `DB_HOLDER`).
pub static DB: Mutex<Option<sqlx::PgPool>> = Mutex::new(None);

fn entry(name: &str) -> &'static Value {
    FIXTURE["adapters"].as_array().unwrap().iter().find(|a| a["name"] == name).unwrap()
}

pub const SCRIPT: u8 = 0;
pub const URL: u8 = 1;
pub const DOMAIN: u8 = 2;
pub const SHA256: u8 = 3;
pub const URLS: u8 = 4;
pub const EVIDENCE: u8 = 5;
pub const CAPTURE: u8 = 6;

/// One of the reference's input models (`ScriptIn`, `UrlIn`, ...), held as the JSON its
/// `model_dump(mode="json")` writes.
#[derive(Debug, Clone)]
pub struct In<const K: u8>(pub Map<String, Value>);

fn string_field(object: &Map<String, Value>, name: &str, errors: &mut Vec<InputError>) -> Option<String> {
    match object.get(name) {
        None => {
            errors.push(InputError::at(name, "Field required"));
            None
        }
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(InputError::at(name, "Input should be a valid string"));
            None
        }
    }
}

fn pattern_field(object: &Map<String, Value>, name: &str, pattern: &str, errors: &mut Vec<InputError>) {
    if let Some(s) = string_field(object, name, errors)
        && !Regex::new(pattern).unwrap().is_match(&s)
    {
        errors.push(InputError::at(name, format!("String should match pattern '{pattern}'")));
    }
}

fn url_field(object: &Map<String, Value>, out: &mut Map<String, Value>, errors: &mut Vec<InputError>) {
    match object.get("url") {
        None => errors.push(InputError::at("url", "Field required")),
        Some(v) => match heimdall_fusion::hits::http_url(v, "url") {
            Ok(u) => {
                out.insert("url".into(), json!(u));
            }
            Err(e) => errors.push(InputError::at("url", e.message)),
        },
    }
}

fn bool_field(
    object: &Map<String, Value>,
    name: &str,
    out: &mut Map<String, Value>,
    errors: &mut Vec<InputError>,
) {
    let value = match object.get(name) {
        None => false,
        Some(v) => match heimdall_http::body::lax::bool(v.clone()) {
            Ok(b) => b,
            Err(e) => {
                errors.push(InputError::at(name, e.to_string()));
                false
            }
        },
    };
    out.insert(name.into(), json!(value));
}

impl<const K: u8> AdapterInput for In<K> {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            return Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")]);
        };
        let mut errors = Vec::new();
        let mut out = Map::new();
        match K {
            SCRIPT => {
                if let Some(m) = string_field(object, "message", &mut errors) {
                    match m.chars().count() {
                        0 => {
                            errors.push(InputError::at("message", "String should have at least 1 character"))
                        }
                        n if n > 200 => {
                            errors
                                .push(InputError::at("message", "String should have at most 200 characters"));
                        }
                        _ => {}
                    }
                    out.insert("message".into(), json!(m));
                }
                match object.get("script") {
                    None => {
                        out.insert("script".into(), json!([]));
                    }
                    Some(Value::Array(steps)) if steps.iter().all(Value::is_object) => {
                        out.insert("script".into(), Value::Array(steps.clone()));
                    }
                    Some(_) => errors.push(InputError::at("script", "Input should be a valid list")),
                }
                bool_field(object, "loud", &mut out, &mut errors);
                match object.get("browser") {
                    None | Some(Value::Null) => {
                        out.insert("browser".into(), Value::Null);
                    }
                    Some(Value::String(s)) => {
                        out.insert("browser".into(), json!(s));
                    }
                    Some(_) => errors.push(InputError::at("browser", "Input should be a valid string")),
                }
            }
            URL => url_field(object, &mut out, &mut errors),
            DOMAIN => pattern_field(object, "domain", r"^[a-z0-9.-]+\.[a-z]{2,}$", &mut errors),
            SHA256 => pattern_field(object, "sha256", r"^[0-9a-f]{64}$", &mut errors),
            EVIDENCE => pattern_field(object, "evidence_sha256", r"^[0-9a-f]{64}$", &mut errors),
            URLS => match object.get("urls") {
                None => errors.push(InputError::at("urls", "Field required")),
                Some(Value::Array(items)) => {
                    if items.is_empty() {
                        errors.push(InputError::at(
                            "urls",
                            "List should have at least 1 item after validation, not 0",
                        ));
                    } else if items.len() > 200 {
                        errors.push(InputError::at(
                            "urls",
                            format!(
                                "List should have at most 200 items after validation, not {}",
                                items.len()
                            ),
                        ));
                    }
                    for (i, item) in items.iter().enumerate() {
                        if !item.is_string() {
                            errors.push(InputError::new(
                                vec!["urls".into(), i.into()],
                                "Input should be a valid string",
                            ));
                        }
                    }
                }
                Some(_) => errors.push(InputError::at("urls", "Input should be a valid list")),
            },
            CAPTURE => {
                url_field(object, &mut out, &mut errors);
                bool_field(object, "archive", &mut out, &mut errors);
            }
            _ => unreachable!(),
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if matches!(K, DOMAIN | SHA256 | EVIDENCE | URLS) {
            // Strings as given.
            out = object
                .iter()
                .filter(|(k, _)| matches!(k.as_str(), "domain" | "sha256" | "evidence_sha256" | "urls"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
        }
        Ok(Self(out))
    }

    fn json_schema() -> Value {
        let name = match K {
            SCRIPT => "t_echo",
            URL => "t_url",
            DOMAIN => "t_domain",
            SHA256 => "t_image",
            URLS => "media_thumbs",
            EVIDENCE => "ai_extract",
            _ => "capture_page",
        };
        entry(name)["input_schema"].clone()
    }

    fn dump(&self) -> Option<Value> {
        Some(Value::Object(self.0.clone()))
    }
}

/// A test adapter: `Scripted` when `K` is [`SCRIPT`], else `Typed`.
pub struct TestAdapter<const K: u8> {
    meta: AdapterMeta,
    noisy_field: Option<&'static str>,
}

impl<const K: u8> TestAdapter<K> {
    pub fn new(name: &str, noisy_field: Option<&'static str>) -> Self {
        let meta = AdapterMeta::from_toml(entry(name)["toml"].as_str().unwrap()).unwrap();
        Self { meta, noisy_field }
    }
}

fn text(step: &Value, key: &str) -> Option<String> {
    step.get(key).and_then(Value::as_str).map(str::to_owned)
}

async fn run_script(ctx: &dyn RunContext, input: &Map<String, Value>) -> Result<RunSummary, AdapterError> {
    let script = input["script"].as_array().unwrap();
    let mut summary = RunSummary { message: format!("ran {} steps", script.len()), ..RunSummary::default() };
    for step in script {
        match step["op"].as_str().unwrap() {
            "progress" => ctx.progress(step["pct"].as_f64().unwrap(), step["msg"].as_str().unwrap()).await?,
            "result" => {
                let kind = step.get("kind").and_then(Value::as_str).unwrap_or("TextLine");
                ctx.result_of(kind, step["payload"].clone()).await?;
            }
            "capture" => {
                let data = step["data"].as_str().unwrap().as_bytes().to_vec();
                let options = CaptureOptions {
                    mime: text(step, "mime"),
                    origin: text(step, "origin"),
                    original_name: text(step, "name"),
                    source_url: text(step, "source_url"),
                    ..CaptureOptions::default()
                };
                ctx.capture(CaptureData::Bytes(data), options).await?;
            }
            "entity" => {
                let mut props = Props::new();
                for (name, value) in step["props"].as_object().unwrap() {
                    props.set_json(name.clone(), value);
                }
                let ai = step.get("ai").and_then(Value::as_object).map(|m| {
                    m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect()
                });
                let options = EmitOptions { ai, ..EmitOptions::default() };
                ctx.emit_entity(step["schema"].as_str().unwrap(), &props, options).await?;
            }
            "fail" => {
                let class = ErrorClass::from_str(step["class"].as_str().unwrap()).unwrap();
                let mut error = AdapterError::new(class, step["msg"].as_str().unwrap());
                if class == ErrorClass::RateLimited {
                    error.retry_after =
                        step.get("retry_after").and_then(Value::as_f64).map(Duration::from_secs_f64);
                }
                return Err(error);
            }
            "crash" => panic!("Crash: {}", step["msg"].as_str().unwrap()),
            "needs_human" => {
                let timeout = step.get("timeout_s").and_then(Value::as_i64).unwrap_or(5);
                ctx.needs_human(step["reason"].as_str().unwrap(), timeout).await?;
            }
            "request_cancel" => {
                let pool = DB.lock().unwrap().clone().expect("the test set the pool");
                sqlx::query("UPDATE jobs.job SET cancel_requested = true WHERE id = $1")
                    .bind(ctx.job_id())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "tool_version" => summary.tool_version = text(step, "value"),
            other => panic!("unknown op {other}"),
        }
    }
    Ok(summary)
}

#[async_trait]
impl<const K: u8> Adapter for TestAdapter<K> {
    type Input = In<K>;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, ctx: &dyn RunContext, input: In<K>) -> Result<RunSummary, AdapterError> {
        if K == SCRIPT {
            return run_script(ctx, &input.0).await;
        }
        Ok(RunSummary { message: "done".into(), ..RunSummary::default() })
    }

    fn noisy(&self, input: &In<K>) -> bool {
        let field = if K == SCRIPT { Some("loud") } else { self.noisy_field };
        field.is_some_and(|f| input.0.get(f).and_then(Value::as_bool).unwrap_or(false))
    }

    fn browser_of(&self, input: &In<K>) -> Option<String> {
        if K != SCRIPT {
            return None;
        }
        input.0.get("browser").and_then(Value::as_str).map(str::to_owned)
    }
}

/// The 13 adapters, in the fixture's order.
pub fn adapters() -> Vec<Arc<dyn DynAdapter>> {
    let mut out: Vec<Arc<dyn DynAdapter>> = Vec::new();
    for name in ["t_echo", "t_second", "t_vpn", "t_off", "t_needs", "t_browser"] {
        out.push(Arc::new(TestAdapter::<SCRIPT>::new(name, None)));
    }
    out.push(Arc::new(TestAdapter::<URL>::new("t_url", None)));
    out.push(Arc::new(TestAdapter::<DOMAIN>::new("t_domain", None)));
    out.push(Arc::new(TestAdapter::<SHA256>::new("t_image", None)));
    out.push(Arc::new(TestAdapter::<URL>::new("t_quiet_off", None)));
    out.push(Arc::new(TestAdapter::<URLS>::new("media_thumbs", None)));
    out.push(Arc::new(TestAdapter::<EVIDENCE>::new("ai_extract", None)));
    out.push(Arc::new(TestAdapter::<CAPTURE>::new("capture_page", Some("archive"))));
    out
}

pub fn registry() -> Arc<Registry> {
    Arc::new(Registry::new(adapters(), &[]).unwrap())
}
