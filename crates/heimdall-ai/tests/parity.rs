#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]
//! Parity with the Python reference: every fixture in `tests/fixtures/` was written by
//! `scripts/rust_parity/ai_fixtures.py` from the Python code, and this test runs the same inputs
//! through the crate. `AI_PARITY_DIR` points it at another fixture directory (the generator's
//! `--fuzz N --seed S --out DIR`).
//!
//! The provider fixtures replay the responses Python got from a mock transport through a loopback
//! server, and compare the requests the crate sent and what it made of the answers.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use base64::Engine;
use heimdall_ai::claude::{ClaudeConfig, ClaudeProvider, parse_retry_after};
use heimdall_ai::guard::{Secrets, check_prompt, secret_values};
use heimdall_ai::ledger::{Totals, estimate_tokens};
use heimdall_ai::limits::{SpendLimits, TokenPrice, refusal, usd, validate_api_key};
use heimdall_ai::ojson::OJson;
use heimdall_ai::ollama::{OllamaConfig, OllamaProvider};
use heimdall_ai::prompts::{Prompt, Prompts, RenderedPrompt, render};
use heimdall_ai::schema::transform_schema;
use heimdall_ai::{AiError, LlmProvider, OutputSchema};
use heimdall_core::config::{Effort, Settings};
use heimdall_core::secret::Secret;
use heimdall_egress::ResolvedRoute;
use heimdall_http::{FieldError, LocPart};
use heimdall_imaging::{ImagePart, prepare_image};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// A fixture from `AI_PARITY_DIR` when it has one by that name (a fuzz run writes only some),
/// else the bundled one.
fn fixture(name: &str) -> Value {
    let bundled = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    let path = std::env::var_os("AI_PARITY_DIR")
        .map(|dir| PathBuf::from(dir).join(name))
        .filter(|p| p.exists())
        .unwrap_or(bundled);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

// --- prompts --------------------------------------------------------------------------------------

fn loaded(p: &Prompt) -> Value {
    json!({
        "id": p.id(),
        "name": p.name,
        "version": p.version,
        "system": p.system,
        "user": p.user,
        "variables": p.variables().into_iter().collect::<Vec<_>>(),
    })
}

fn prompt_result(result: Result<Value, heimdall_ai::prompts::PromptError>) -> Value {
    match result {
        Ok(v) => json!({"ok": v}),
        Err(heimdall_ai::prompts::PromptError::NotUtf8(_)) => json!({"error_kind": "decode"}),
        Err(e) => json!({"error": e.to_string()}),
    }
}

#[test]
fn prompts_match_python() {
    let data = fixture("prompts.json");
    let shipped = Prompts::shipped();
    for case in data["shipped"].as_array().unwrap() {
        let file = s(&case["file"]).trim_end_matches(".md");
        let (name, version) = file.rsplit_once(".v").unwrap();
        let p = shipped.load(name, Some(version.parse().unwrap())).unwrap();
        assert_eq!(loaded(&p), case["loaded"], "{file}");
        let values: BTreeMap<String, String> =
            p.variables().into_iter().map(|v| (v.clone(), format!("<{v}>"))).collect();
        let r = render(&p, &values).unwrap();
        assert_eq!(json!({"system": r.system, "user": r.user}), case["rendered"], "{file}");
    }
    let mut ops = 0;
    for case in data["dirs"].as_array().unwrap() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in case["files"].as_object().unwrap() {
            let bytes = match content {
                Value::Null => b"=== user ===\n\xff\xfe bad".to_vec(),
                other => s(other).as_bytes().to_vec(),
            };
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        let prompts = Prompts::dir(dir.path());
        for (op, expected) in case["ops"].as_array().unwrap().iter().zip(case["results"].as_array().unwrap())
        {
            let name = s(&op["name"]);
            let version = match &op["version"] {
                Value::Null => None,
                v => match v.as_u64() {
                    Some(n) => Some(n),
                    None => continue, // beyond u64: no file can carry it
                },
            };
            let got = match s(&op["op"]) {
                "versions" => json!({"ok": prompts.versions(name)}),
                "load" => prompt_result(prompts.load(name, version).map(|p| loaded(&p))),
                _ => {
                    let values: BTreeMap<String, String> = op["values"]
                        .as_object()
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), s(v).to_owned())).collect())
                        .unwrap_or_default();
                    prompt_result(prompts.load(name, version).and_then(|p| {
                        let r = render(&p, &values)?;
                        Ok(json!({"id": r.id, "system": r.system, "user": r.user}))
                    }))
                }
            };
            assert_eq!(&got, expected, "{op} in {:?}", case["files"]);
            ops += 1;
        }
    }
    assert!(ops > 50, "{ops}");
}

/// Prompts written in Rust first, for adapters Python never had. One file per line, in name order.
const WITHOUT_REFERENCE: &[&str] = &[
    "geolocate_challenge.v1.md", // MG.7c
    "geolocate_judge.v1.md",     // MG.11a
    "geolocate_round.v1.md",     // MG.7b
    "geolocate_round.v2.md",     // MG.7c
    "geolocate_triage.v1.md",    // MG.7b
];

#[test]
fn shipped_prompts_are_the_python_files() {
    let backend = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../backend/heimdall/ai/prompts");
    if !backend.exists() {
        return; // the Python reference is gone (R26)
    }
    for (file, text) in heimdall_ai::prompts::SHIPPED {
        if WITHOUT_REFERENCE.contains(&file) {
            assert!(!backend.join(file).exists(), "{file} is in the reference");
            continue;
        }
        assert_eq!(std::fs::read_to_string(backend.join(file)).unwrap(), text, "{file}");
    }
    let count = std::fs::read_dir(&backend)
        .unwrap()
        .filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "md"))
        .count();
    assert_eq!(count + WITHOUT_REFERENCE.len(), heimdall_ai::prompts::SHIPPED.len());
}

// --- guard ----------------------------------------------------------------------------------------

fn png(kind: &str) -> Vec<u8> {
    let data = fixture("claude.json");
    base64::engine::general_purpose::STANDARD.decode(s(&data["png"][kind])).unwrap()
}

fn image(label: &str, rgba: bool) -> ImagePart {
    prepare_image(&png(if rgba { "rgba" } else { "rgb" }), label, heimdall_imaging::ImageLimits::default())
        .unwrap()
}

fn error_json(e: &AiError) -> Value {
    let mut out = json!({"class": e.error_class(), "message": e.message});
    if let Some(r) = e.retry_after {
        out["retry_after"] = json!(r.as_secs_f64());
    }
    if let Some(u) = e.usage {
        out["usage"] = json!([u.input_tokens, u.output_tokens]);
    }
    out
}

#[test]
fn guard_matches_python() {
    let data = fixture("guard.json");
    let mut compared = 0;
    for case in data["envs"].as_array().unwrap() {
        let env: Vec<(String, String)> =
            case["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), s(v).to_owned())).collect();
        // heimdall-core's default database URL has no `+asyncpg`; give Settings Python's default.
        let mut vars = env.clone();
        if !env.iter().any(|(k, _)| k == "HEIMDALL_DB__URL") {
            vars.push((
                "HEIMDALL_DB__URL".to_owned(),
                "postgresql+asyncpg://heimdall_app:heimdall_app@127.0.0.1:5432/heimdall".to_owned(),
            ));
        }
        let settings = Settings::from_vars(vars);
        if case.get("settings_error").is_some() {
            assert!(settings.is_err(), "{env:?}");
            continue;
        }
        let settings = settings.unwrap_or_else(|e| panic!("{env:?}: {e}"));
        let got = match secret_values(&settings, env.clone()) {
            Ok(found) => json!({"secrets": found.into_iter().collect::<Vec<_>>()}),
            Err(_) => json!({"error": "ValueError"}),
        };
        let mut expected = case.clone();
        expected.as_object_mut().unwrap().remove("env");
        assert_eq!(got, expected, "{env:?}");
        compared += 1;
    }
    assert!(compared > 40);
    for case in data["checks"].as_array().unwrap() {
        let parts = &case["prompt"];
        let images = parts["labels"]
            .as_array()
            .map(|labels| labels.iter().map(|l| image(s(l), false)).collect())
            .unwrap_or_default();
        let prompt = RenderedPrompt::new("t.v1", s(&parts["system"]), s(&parts["user"])).with_images(images);
        let secrets: Secrets = case["secrets"].as_array().unwrap().iter().map(|v| s(v).to_owned()).collect();
        let got = match check_prompt(&prompt, &secrets) {
            Ok(()) => json!({"ok": true}),
            Err(e) => error_json(&e),
        };
        assert_eq!(got, case["result"], "{case}");
    }
}

// --- ledger ---------------------------------------------------------------------------------------

fn price(v: &Value) -> TokenPrice {
    TokenPrice { input: v[0].as_f64().unwrap(), output: v[1].as_f64().unwrap() }
}

fn limits_from(v: &Value) -> SpendLimits {
    SpendLimits::validate(&OJson::parse(&v.to_string()).unwrap(), &[]).unwrap()
}

fn errors_json(errors: &[FieldError]) -> Value {
    let loc = |l: &LocPart| serde_json::to_value(l).unwrap();
    Value::Array(
        errors
            .iter()
            .map(|e| json!({"loc": e.loc.iter().map(loc).collect::<Vec<_>>(), "msg": e.msg}))
            .collect(),
    )
}

#[test]
fn ledger_rules_match_python() {
    let data = fixture("ledger.json");
    for case in data["price_for"].as_array().unwrap() {
        let limits = SpendLimits {
            prices: case["prices"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), price(v))).collect(),
            ..SpendLimits::default()
        };
        let got =
            limits.price_for(s(&case["model"])).map(|p| json!([p.input, p.output])).unwrap_or(Value::Null);
        assert_eq!(got, case["price"], "{case}");
    }
    for case in data["micros"].as_array().unwrap() {
        let tokens = &case["tokens"];
        let got = price(&case["price"]).micros(tokens[0].as_i64().unwrap(), tokens[1].as_i64().unwrap());
        assert_eq!(json!(got), case["micros"], "{case}");
    }
    for case in data["estimates"].as_array().unwrap() {
        let images = case["images"].as_array().unwrap();
        let chars = s(&case["system"]).chars().count()
            + s(&case["user"]).chars().count()
            + images.iter().map(|i| s(&i[2]).chars().count()).sum::<usize>();
        let sizes: Vec<(u32, u32)> =
            images.iter().map(|i| (i[0].as_u64().unwrap() as u32, i[1].as_u64().unwrap() as u32)).collect();
        let (total, image_tokens) = estimate_tokens(chars as i64, &sizes);
        assert_eq!(json!([total, image_tokens]), case["estimate"], "{case}");
    }
    for case in data["usd"].as_array().unwrap() {
        assert_eq!(usd(case["micros"].as_i64().unwrap()), s(&case["text"]), "{case}");
    }
    for case in data["refusals"].as_array().unwrap() {
        let limits = limits_from(&case["limits"]);
        let totals = |v: &Value| Totals {
            hosted_tokens: v[0].as_i64().unwrap(),
            cost_micros: v[1].as_i64().unwrap(),
            ..Totals::default()
        };
        let got = refusal(
            &limits,
            &totals(&case["case"]),
            &totals(&case["day"]),
            s(&case["model"]),
            case["input_tokens"].as_i64().unwrap(),
        );
        assert_eq!(got.map(Value::String).unwrap_or(Value::Null), case["refusal"], "{case}");
    }
    for case in data["limits"].as_array().unwrap() {
        let body = OJson::parse(s(&case["body"])).unwrap();
        match SpendLimits::validate(&body, &[LocPart::from("body")]) {
            Ok(limits) => {
                assert_eq!(limits.to_value(), case["ok"], "{case}");
                // The response form keeps the price table's order.
                let written: Value = serde_json::from_str(&limits.to_json()).unwrap();
                assert_eq!(written, case["ok"], "{case}");
                assert_eq!(json!(limits.capped()), case["capped"], "{case}");
            }
            Err(errors) => assert_eq!(errors_json(&errors), case["errors"], "{case}"),
        }
    }
    for case in data["keys"].as_array().unwrap() {
        let body = OJson::parse(s(&case["body"])).unwrap();
        match validate_api_key(&body, &[LocPart::from("body")]) {
            Ok(key) => assert_eq!(json!(key), case["ok"], "{case}"),
            Err(errors) => assert_eq!(errors_json(&errors), case["errors"], "{case}"),
        }
    }
}

// --- schema ---------------------------------------------------------------------------------------

#[test]
fn schema_transform_matches_python() {
    for case in fixture("schema.json").as_array().unwrap() {
        match transform_schema(&case["schema"]) {
            Ok(v) => assert_eq!(v, case["transformed"], "{}", case["schema"]),
            Err(e) => assert_eq!(json!(e.0), case["error"], "{}", case["schema"]),
        }
    }
}

// --- a loopback server replaying recorded responses -----------------------------------------------

#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
}

#[derive(Default)]
struct Script {
    responses: VecDeque<Value>,
    seen: Vec<Seen>,
}

type Shared = Arc<Mutex<Script>>;

async fn replay(
    State(script): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut script = script.lock().unwrap();
    script.seen.push(Seen { method, uri, headers, body });
    let Some(r) = script.responses.pop_front() else {
        let mut response = Response::new(Body::from("no response left"));
        *response.status_mut() = StatusCode::IM_A_TEAPOT;
        return response;
    };
    let mut response = Response::new(Body::from(s(&r["body"]).to_owned()));
    *response.status_mut() = StatusCode::from_u16(r["status"].as_u64().unwrap() as u16).unwrap();
    for (name, value) in r["headers"].as_object().unwrap() {
        response.headers_mut().insert(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(s(value)).unwrap(),
        );
    }
    response
}

async fn serve(responses: &Value) -> (String, Shared) {
    let script: Shared = Arc::new(Mutex::new(Script {
        responses: responses.as_array().unwrap().iter().cloned().collect(),
        seen: Vec::new(),
    }));
    let app = axum::Router::new().fallback(replay).with_state(script.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), script)
}

fn person_schema(data: &Value) -> Value {
    data["person_schema"].clone()
}

/// `Person.model_validate_json` for the texts the fixture saw, by Python's verdict on each.
fn verdict_check(verdicts: &Value) -> impl Fn(&Value) -> bool + Send + Sync + use<> {
    let known: Vec<(Value, bool)> = verdicts
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(text, ok)| Some((serde_json::from_str::<Value>(text).ok()?, ok.as_bool().unwrap())))
        .collect();
    move |value: &Value| known.iter().any(|(v, ok)| *ok && v == value)
}

fn outcome_json<T>(result: Result<T, AiError>, ok: impl FnOnce(T) -> Value) -> Value {
    match result {
        Ok(v) => json!({"ok": ok(v)}),
        Err(e) => json!({"error": error_json(&e)}),
    }
}

/// Python crashed (AttributeError, TypeError) where the crate answers ParseError: the listed
/// difference.
fn same_outcome(got: &Value, expected: &Value, unexpected_body: &str) -> bool {
    if expected["error"]["class"] == "exception" {
        return got["error"]["class"] == "ParseError" && got["error"]["message"] == unexpected_body;
    }
    got == expected
}

fn effort(name: &str) -> Effort {
    match name {
        "low" => Effort::Low,
        "medium" => Effort::Medium,
        "high" => Effort::High,
        "xhigh" => Effort::Xhigh,
        _ => Effort::Max,
    }
}

const CLAUDE_HEADERS: [&str; 5] =
    ["x-api-key", "anthropic-version", "anthropic-beta", "content-type", "accept"];

#[tokio::test]
async fn claude_provider_matches_python() {
    let data = fixture("claude.json");
    let schema = person_schema(&data);
    for case in data["cases"].as_array().unwrap() {
        let name = s(&case["name"]);
        let (base, script) = serve(&case["responses"]).await;
        let config = &case["config"];
        let provider = ClaudeProvider::new(ClaudeConfig {
            api_key: Secret::new("sk-ant-test"),
            model: "claude-opus-5-5".to_owned(),
            route: ResolvedRoute::new("direct", None),
            secrets: case["secrets"].as_array().unwrap().iter().map(|v| s(v).to_owned()).collect(),
            effort: effort(s(&config["effort"])),
            max_tokens: config["max_tokens"].as_u64().unwrap() as u32,
            timeout: Duration::from_secs(30),
            refusal_fallback: config["refusal_fallback"].as_bool().unwrap(),
        })
        .unwrap()
        .with_base_url(&base)
        .without_retry_delays();
        let images = case["images"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| image(s(&i[0]), i[1].as_bool().unwrap()))
            .collect();
        let prompt = RenderedPrompt::new("test.v1", s(&case["prompt"]["system"]), s(&case["prompt"]["user"]))
            .with_images(images);
        let max_tokens = case["call"]["max_tokens"].as_u64().map(|m| m as u32);
        let check = verdict_check(&case["verdicts"]);
        let got = if s(&case["method"]) == "complete" {
            outcome_json(
                provider.complete(&prompt, max_tokens).await,
                |c| json!({"text": c.text, "provenance": provenance(&c.provenance), "usage": [c.usage.input_tokens, c.usage.output_tokens]}),
            )
        } else {
            let out_schema = OutputSchema { name: "Person", json_schema: &schema, accepts: &check };
            outcome_json(
                provider.structured(&prompt, &out_schema, max_tokens).await,
                |c| json!({"data": c.data, "provenance": provenance(&c.provenance), "usage": [c.usage.input_tokens, c.usage.output_tokens]}),
            )
        };
        let expected_outcome = with_stop_reason_first(
            &with_cache_tokens_as_billed(&case["outcome"], &case["responses"]),
            &case["responses"],
        );
        assert!(
            same_outcome(&got, &expected_outcome, "Claude API returned an unexpected body"),
            "{name}: got {got}, Python {}",
            case["outcome"]
        );
        let seen = script.lock().unwrap().seen.clone();
        let expected = case["requests"].as_array().unwrap();
        assert_eq!(seen.len(), expected.len(), "{name}: requests");
        for (req, want) in seen.iter().zip(expected) {
            assert_eq!(req.method.as_str(), s(&want["method"]), "{name}");
            let url = format!("{base}{}", req.uri);
            assert_eq!(url.replace(&base, "https://api.anthropic.com"), s(&want["url"]), "{name}");
            let headers: serde_json::Map<String, Value> = CLAUDE_HEADERS
                .iter()
                .filter_map(|h| Some(((*h).to_owned(), json!(req.headers.get(*h)?.to_str().unwrap()))))
                .collect();
            assert_eq!(Value::Object(headers), want["headers"], "{name}");
            let mut body: Value = serde_json::from_slice(&req.body).unwrap();
            let mut want = with_cached_system(&want["json"]);
            mask_images(&mut body);
            mask_images(&mut want);
            assert_eq!(body, want, "{name}");
        }
    }
}

/// The listed difference in the request: Python sends `system` as a string, the crate as one text
/// block with a 1-hour cache breakpoint.
fn with_cached_system(body: &Value) -> Value {
    let mut body = body.clone();
    if let Some(system) = body.get("system").and_then(Value::as_str).map(str::to_owned) {
        body["system"] = json!([{
            "type": "text",
            "text": system,
            "cache_control": {"type": "ephemeral", "ttl": heimdall_ai::claude::CACHE_TTL},
        }]);
    }
    body
}

/// The body of the last response that is JSON.
fn last_answer(responses: &Value) -> Value {
    let bodies = responses.as_array().unwrap().iter().rev();
    bodies.filter_map(|r| serde_json::from_str(s(&r["body"])).ok()).next().unwrap_or(Value::Null)
}

/// The listed difference in usage: the crate counts cache tokens at what they bill, Python once each.
/// A 1-hour write bills at 2x input; a read at a twentieth on Opus 5.5, the fixtures' model.
fn with_cache_tokens_as_billed(outcome: &Value, responses: &Value) -> Value {
    let answer = last_answer(responses);
    let count = |name: &str| answer["usage"][name].as_i64().unwrap_or(0);
    let (written, read) = (count("cache_creation_input_tokens"), count("cache_read_input_tokens"));
    let mut outcome = outcome.clone();
    for side in ["ok", "error"] {
        if let Some(input) = outcome[side]["usage"][0].as_i64() {
            outcome[side]["usage"][0] = json!(input + written - read + (read + 19) / 20);
        }
    }
    outcome
}

/// The listed difference in structured calls: the crate reads the stop reason before the output, so a
/// refusal or a cut-off answer is reported as that where Python said the output didn't match, and
/// output that doesn't match keeps what it cost.
fn with_stop_reason_first(outcome: &Value, responses: &Value) -> Value {
    let mut outcome = outcome.clone();
    if !outcome["error"]["message"].as_str().is_some_and(|m| m.ends_with("output does not match Person")) {
        return outcome;
    }
    let answer = last_answer(responses);
    match answer["stop_reason"].as_str() {
        Some("refusal") => {
            outcome["error"]["class"] = json!("ModelRefused");
            outcome["error"]["message"] = json!("the model declined the request (no category)");
        }
        Some("max_tokens") => {
            outcome["error"]["message"] = json!("the output hit max_tokens before it was complete");
        }
        _ => {}
    }
    outcome["error"]["usage"] = json!([answer["usage"]["input_tokens"], answer["usage"]["output_tokens"]]);
    outcome
}

/// Image bytes come from different encoders (Pillow and the image crate): the same pixels, other
/// bytes. heimdall-imaging's own parity covers the pixels; here only their place is compared.
fn mask_images(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("base64") {
                map.insert("data".to_owned(), json!("<image>"));
            }
            if let Some(Value::Array(images)) = map.get_mut("images") {
                for image in images.iter_mut() {
                    *image = json!("<image>");
                }
            }
            map.values_mut().for_each(mask_images);
        }
        Value::Array(items) => items.iter_mut().for_each(mask_images),
        _ => {}
    }
}

fn provenance(p: &heimdall_ai::Provenance) -> Value {
    json!({"provider": p.provider.as_str(), "model": p.model, "prompt": p.prompt})
}

#[test]
fn retry_after_matches_python() {
    let data = fixture("claude.json");
    for case in data["retry_after"].as_array().unwrap() {
        let mut headers = HeaderMap::new();
        for (k, v) in case["headers"].as_object().unwrap() {
            headers
                .insert(HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(s(v)).unwrap());
        }
        let got = match parse_retry_after(&headers) {
            None => Value::Null,
            Some(f) if f.is_infinite() || f.is_nan() => json!(f.to_string()),
            Some(f) => json!(f),
        };
        assert_eq!(got, case["seconds"], "{case}");
    }
}

#[tokio::test]
async fn ollama_provider_matches_python() {
    let data = fixture("ollama.json");
    let schema = person_schema(&data);
    for case in data["cases"].as_array().unwrap() {
        let name = s(&case["name"]);
        let (base, script) = serve(&case["responses"]).await;
        let config = &case["config"];
        let configured_url = s(&config["url"]).trim_end_matches('/').to_owned();
        let provider = OllamaProvider::new(OllamaConfig {
            url: base.clone(),
            model: "llama3.1:8b".to_owned(),
            embed_model: "nomic-embed-text".to_owned(),
            vision_model: config["vision_model"].as_str().map(str::to_owned),
            secrets: case["secrets"].as_array().unwrap().iter().map(|v| s(v).to_owned()).collect(),
            max_tokens: config["max_tokens"].as_u64().unwrap() as u32,
            num_ctx: config["num_ctx"].as_u64().unwrap() as u32,
            timeout: Duration::from_secs(30),
        })
        .unwrap();
        assert_eq!(json!(provider.input_chars()), case["input_chars"], "{name}");
        let images = case["images"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| image(s(&i[0]), i[1].as_bool().unwrap()))
            .collect();
        let prompt = RenderedPrompt::new("test.v1", s(&case["prompt"]["system"]), s(&case["prompt"]["user"]))
            .with_images(images);
        let max_tokens = case["call"]["max_tokens"].as_u64().map(|m| m as u32);
        let check = verdict_check(&case["verdicts"]);
        let got = match s(&case["method"]) {
            "complete" => outcome_json(
                provider.complete(&prompt, max_tokens).await,
                |c| json!({"text": c.text, "provenance": provenance(&c.provenance), "usage": [c.usage.input_tokens, c.usage.output_tokens]}),
            ),
            "embed" => {
                let texts: Vec<String> =
                    case["texts"].as_array().unwrap().iter().map(|t| s(t).to_owned()).collect();
                outcome_json(provider.embed(&texts).await, |e| json!({"embeddings": e}))
            }
            _ => {
                let out_schema = OutputSchema { name: "Person", json_schema: &schema, accepts: &check };
                outcome_json(
                    provider.structured(&prompt, &out_schema, max_tokens).await,
                    |c| json!({"data": c.data, "provenance": provenance(&c.provenance), "usage": [c.usage.input_tokens, c.usage.output_tokens]}),
                )
            }
        };
        assert!(
            same_outcome(&got, &case["outcome"], "Ollama returned an unexpected body"),
            "{name}: got {got}, Python {}",
            case["outcome"]
        );
        let seen = script.lock().unwrap().seen.clone();
        let expected = case["requests"].as_array().unwrap();
        assert_eq!(seen.len(), expected.len(), "{name}: requests");
        for (req, want) in seen.iter().zip(expected) {
            assert_eq!(req.method.as_str(), s(&want["method"]), "{name}");
            let url = format!("{base}{}", req.uri);
            assert_eq!(url.replace(&base, &configured_url), s(&want["url"]), "{name}");
            let mut body: Value = serde_json::from_slice(&req.body).unwrap();
            let mut want = want["json"].clone();
            mask_images(&mut body);
            mask_images(&mut want);
            assert_eq!(body, want, "{name}");
        }
    }
}
