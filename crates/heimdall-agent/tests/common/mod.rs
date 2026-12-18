//! The test adapters the fixture generator registered (`fixtures/adapters.json`), built again here:
//! the round adapter runs the plan the scenario step gives it, logging what the runtime answered;
//! the scripted tools run their input's `script` one context call at a step; `media_crop` only
//! checks its input the way the pydantic model did and returns "done".
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::str::FromStr;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, ErrorClass, InputError, Registry,
    RunContext, RunSummary,
};
use heimdall_geoint_types::ToolRequest;
use regex::Regex;
use serde_json::{Map, Value, json};

pub const ADAPTERS: &str = include_str!("../fixtures/adapters.json");

static FIXTURE: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(ADAPTERS).unwrap());

/// The plan the next round runs (`PLAN[0]` in the generator).
pub static PLAN: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// What the rounds saw since the last step.
pub static LOG: Mutex<Vec<Value>> = Mutex::new(Vec::new());

fn entry(name: &str) -> &'static Value {
    FIXTURE["adapters"].as_array().unwrap().iter().find(|a| a["name"] == name).unwrap()
}

pub const ROUND: u8 = 0;
pub const SCRIPT: u8 = 1;
pub const SHA256: u8 = 2;

/// One of the reference's input models, held as the JSON its `model_dump(mode="json")` writes.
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

impl<const K: u8> AdapterInput for In<K> {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            return Err(vec![InputError::new(Vec::new(), "Input should be a valid dictionary")]);
        };
        let mut errors = Vec::new();
        let mut out = Map::new();
        match K {
            ROUND => {
                if let Some(id) = string_field(object, "investigation_id", &mut errors) {
                    out.insert("investigation_id".into(), json!(id));
                }
                match object.get("round").and_then(Value::as_i64) {
                    Some(n) if n >= 1 => {
                        out.insert("round".into(), json!(n));
                    }
                    _ => errors.push(InputError::at("round", "Input should be a valid integer")),
                }
            }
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
                let loud = object.get("loud").and_then(Value::as_bool).unwrap_or(false);
                out.insert("loud".into(), json!(loud));
                out.insert("browser".into(), object.get("browser").cloned().unwrap_or(Value::Null));
            }
            SHA256 => {
                if let Some(s) = string_field(object, "sha256", &mut errors) {
                    let pattern = "^[0-9a-f]{64}$";
                    if Regex::new(pattern).unwrap().is_match(&s) {
                        out.insert("sha256".into(), json!(s));
                    } else {
                        errors.push(InputError::at(
                            "sha256",
                            format!("String should match pattern '{pattern}'"),
                        ));
                    }
                }
            }
            _ => unreachable!(),
        }
        if errors.is_empty() { Ok(Self(out)) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        let name = match K {
            ROUND => "ai_georound",
            SCRIPT => "geo_suncalc",
            _ => "media_crop",
        };
        entry(name)["input_schema"].clone()
    }

    fn dump(&self) -> Option<Value> {
        Some(Value::Object(self.0.clone()))
    }
}

pub struct TestAdapter<const K: u8> {
    meta: AdapterMeta,
}

impl<const K: u8> TestAdapter<K> {
    pub fn new(name: &str) -> Self {
        Self { meta: AdapterMeta::from_toml(entry(name)["toml"].as_str().unwrap()).unwrap() }
    }
}

fn text(step: &Value, key: &str) -> Option<String> {
    step.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn logged(err: &AdapterError) -> (Value, Value) {
    (json!(err.error_class()), json!(err.message))
}

async fn run_round(ctx: &dyn RunContext, input: &Map<String, Value>) -> Result<RunSummary, AdapterError> {
    let own = input["investigation_id"].as_str().unwrap().to_owned();
    let plan = PLAN.lock().unwrap().clone();
    for step in plan {
        let inv = text(&step, "investigation_id").unwrap_or_else(|| own.clone());
        match step["op"].as_str().unwrap() {
            "tools" => {
                let entry = match ctx.geoint()?.tools(&inv).await {
                    Ok(tool_box) => json!({"tools": tool_box}),
                    Err(e) => {
                        let (class, message) = logged(&e);
                        json!({"tools": class, "message": message})
                    }
                };
                LOG.lock().unwrap().push(entry);
            }
            "finish" => {
                let calls: Vec<ToolRequest> = step
                    .get("calls")
                    .and_then(Value::as_array)
                    .map(|c| c.iter().map(|v| serde_json::from_value(v.clone()).unwrap()).collect())
                    .unwrap_or_default();
                let entry = match ctx.geoint()?.finish_round(&inv, calls, text(&step, "done")).await {
                    Ok(()) => json!({"finish": "ok"}),
                    Err(e) => {
                        let (class, message) = logged(&e);
                        json!({"finish": class, "message": message})
                    }
                };
                LOG.lock().unwrap().push(entry);
            }
            "fail" => {
                let class = ErrorClass::from_str(step["class"].as_str().unwrap()).unwrap();
                return Err(AdapterError::new(class, step["msg"].as_str().unwrap()));
            }
            other => panic!("unknown plan op {other}"),
        }
    }
    Ok(RunSummary { message: format!("round {}", input["round"]), ..RunSummary::default() })
}

async fn run_script(ctx: &dyn RunContext, input: &Map<String, Value>) -> Result<RunSummary, AdapterError> {
    let script = input["script"].as_array().unwrap();
    for step in script {
        match step["op"].as_str().unwrap() {
            "progress" => ctx.progress(step["pct"].as_f64().unwrap(), step["msg"].as_str().unwrap()).await?,
            "result" => {
                let kind = step.get("kind").and_then(Value::as_str).unwrap_or("TextLine");
                ctx.result_of(kind, step["payload"].clone()).await?;
            }
            "capture" => {
                let data = step["data"].as_str().unwrap().as_bytes().to_vec();
                let options = CaptureOptions { mime: text(step, "mime"), ..CaptureOptions::default() };
                ctx.capture(CaptureData::Bytes(data), options).await?;
            }
            other => panic!("unknown op {other}"),
        }
    }
    Ok(RunSummary { message: format!("ran {} steps", script.len()), ..RunSummary::default() })
}

#[async_trait]
impl<const K: u8> Adapter for TestAdapter<K> {
    type Input = In<K>;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, ctx: &dyn RunContext, input: In<K>) -> Result<RunSummary, AdapterError> {
        match K {
            ROUND => run_round(ctx, &input.0).await,
            SCRIPT => run_script(ctx, &input.0).await,
            _ => Ok(RunSummary { message: "done".into(), ..RunSummary::default() }),
        }
    }

    fn noisy(&self, input: &In<K>) -> bool {
        K == SCRIPT && input.0.get("loud").and_then(Value::as_bool).unwrap_or(false)
    }

    fn browser_of(&self, _input: &In<K>) -> Option<String> {
        None
    }
}

/// The 8 adapters, in the fixture's order.
pub fn adapters() -> Vec<Arc<dyn DynAdapter>> {
    let mut out: Vec<Arc<dyn DynAdapter>> = vec![Arc::new(TestAdapter::<ROUND>::new("ai_georound"))];
    for name in ["geo_suncalc", "geo_overpass", "web_search", "revimg_test"] {
        out.push(Arc::new(TestAdapter::<SCRIPT>::new(name)));
    }
    out.push(Arc::new(TestAdapter::<SHA256>::new("media_crop")));
    for name in ["geo_tiles", "t_echo"] {
        out.push(Arc::new(TestAdapter::<SCRIPT>::new(name)));
    }
    out
}

pub fn registry() -> Arc<Registry> {
    Arc::new(Registry::new(adapters(), &[]).unwrap())
}
