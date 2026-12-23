#![allow(clippy::unwrap_used)]
//! The policy, the providers a deployment builds and the rules every provider keeps, from the
//! Python `tests/unit/test_ai.py` and `test_ai_vision.py`. No network: what reaches a server goes
//! to nothing, or to a port where nothing listens.

use std::sync::Arc;
use std::time::Duration;

use heimdall_ai::claude::{ClaudeConfig, ClaudeProvider};
use heimdall_ai::guard::{Secrets, check_prompt};
use heimdall_ai::ollama::OllamaProvider;
use heimdall_ai::policy::{DEFAULT_POLICY, LLM_POLICIES, Providers, build_providers};
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::testing::{FakeProvider, fixed_providers};
use heimdall_ai::{AiErrorClass, LlmProvider, OutputSchema, structured};
use heimdall_core::config::{Effort, Settings};
use heimdall_core::errors::ErrorClass;
use heimdall_core::secret::Secret;
use heimdall_egress::ResolvedRoute;
use serde::Deserialize;
use serde_json::json;

const NO_ENV: [(&str, &str); 0] = [];

fn prompt() -> RenderedPrompt {
    RenderedPrompt::new("test.v1", "Be brief.", "Say hi.")
}

fn settings(vars: &[(&str, &str)]) -> Settings {
    Settings::from_vars(vars.iter().copied()).unwrap()
}

fn same(a: &Arc<dyn LlmProvider>, b: &Arc<dyn LlmProvider>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

#[tokio::test]
async fn ai006_the_policy_is_strict() {
    assert_eq!(LLM_POLICIES, ["hosted", "local_only", "disabled"]);
    assert_eq!(DEFAULT_POLICY, "hosted");
    let hosted: Arc<dyn LlmProvider> = Arc::new(FakeProvider::default());
    let local: Arc<dyn LlmProvider> = Arc::new(FakeProvider::default().local());
    let both = fixed_providers(Some(hosted.clone()), Some(local.clone()));
    assert!(same(&both.for_policy("hosted").unwrap(), &hosted));
    assert!(same(&both.for_policy("local_only").unwrap(), &local));
    assert!(same(&both.embedder_for("hosted").unwrap(), &local)); // embeddings always run locally
    for policy in ["disabled", "default", ""] {
        assert_eq!(both.for_policy(policy).unwrap_err().class, AiErrorClass::AiDisabled);
        assert_eq!(both.embedder_for(policy).unwrap_err().class, AiErrorClass::AiDisabled);
    }
    let hosted_only = fixed_providers(Some(hosted.clone()), None);
    let refused = hosted_only.for_policy("local_only").unwrap_err(); // never falls back to the hosted API
    assert_eq!(refused.class, AiErrorClass::Adapter(ErrorClass::NotConfigured));
    assert!(refused.message.contains("local-only"));
    assert_eq!(
        fixed_providers(None, Some(local.clone())).for_policy("hosted").unwrap_err().error_class(),
        "NotConfigured"
    );

    both.aclose().await;
    for p in [&hosted, &local] {
        assert!(p.as_any().downcast_ref::<FakeProvider>().unwrap().closed());
    }
}

#[tokio::test]
async fn ai006_providers_come_from_the_settings() {
    let none = build_providers(&Settings::default(), NO_ENV, None, None).unwrap();
    assert!(none.hosted.is_none() && none.local.is_none() && none.hosted_key_source.is_none());
    let s = settings(&[
        ("HEIMDALL_AI__ANTHROPIC_API_KEY", "sk-ant-x"),
        ("HEIMDALL_AI__OLLAMA_URL", "http://ollama:11434"),
    ]);
    let providers = build_providers(&s, NO_ENV, None, None).unwrap();
    let hosted = providers.hosted.as_ref().unwrap();
    assert!(hosted.as_any().is::<ClaudeProvider>() && hosted.model() == "claude-opus-5-6");
    assert!(providers.local.as_ref().unwrap().as_any().is::<OllamaProvider>());
    assert_eq!(providers.hosted_key_source.map(|k| k.as_str()), Some("environment"));
    // An unknown egress route is a config error, not a direct fallback.
    let s = settings(&[("HEIMDALL_AI__ANTHROPIC_API_KEY", "sk-ant-x"), ("HEIMDALL_AI__ROUTE", "vpn")]);
    assert_eq!(build_providers(&s, NO_ENV, None, None).unwrap_err().error_class(), "NotConfigured");
    // The vision model reaches the local provider.
    let s = settings(&[
        ("HEIMDALL_AI__OLLAMA_URL", "http://ollama:11434"),
        ("HEIMDALL_AI__OLLAMA_VISION_MODEL", "qwen2.5vl:7b"),
    ]);
    assert!(build_providers(&s, NO_ENV, None, None).unwrap().for_policy("local_only").unwrap().vision());
}

#[tokio::test]
async fn nfr008_a_key_from_settings_wins_and_is_guarded() {
    let s = settings(&[("HEIMDALL_AI__ANTHROPIC_API_KEY", "sk-ant-from-env")]);
    let stored = Secret::new("sk-ant-from-settings-1234");
    let providers = build_providers(&s, NO_ENV, Some(&stored), None).unwrap();
    let claude = providers.hosted.as_ref().unwrap().as_any().downcast_ref::<ClaudeProvider>().unwrap();
    assert_eq!(claude.api_key().expose(), stored.expose());
    assert_eq!(providers.hosted_key_source.map(|k| k.as_str()), Some("settings"));
    // The stored key is one of the secrets no prompt may carry.
    let leak = RenderedPrompt::new("p.v1", "", format!("note: {}", stored.expose()));
    assert_eq!(check_prompt(&leak, claude.secrets()).unwrap_err().error_class(), "InvalidInput");

    // A stored key that can't be decrypted fails closed: no fallback to the environment's key.
    let broken =
        build_providers(&s, NO_ENV, None, Some("the stored key can't be decrypted".to_owned())).unwrap();
    assert!(broken.hosted.is_none());
    let refused = broken.for_policy("hosted").unwrap_err();
    assert_eq!(
        (refused.error_class(), refused.message.as_str()),
        ("NotConfigured", "the stored key can't be decrypted")
    );
}

fn claude(route: ResolvedRoute, secrets: &[&str]) -> ClaudeProvider {
    ClaudeProvider::new(ClaudeConfig {
        api_key: Secret::new("sk-ant-test"),
        model: "claude-opus-5-6".to_owned(),
        route,
        secrets: secrets.iter().map(|s| (*s).to_owned()).collect::<Secrets>(),
        effort: Effort::High,
        max_tokens: 16000,
        timeout: Duration::from_secs(5),
        refusal_fallback: true,
    })
    .unwrap()
    // Nothing listens on port 1: a request that got this far would fail as unreachable.
    .with_base_url("http://127.0.0.1:1")
}

#[tokio::test]
async fn nfr008_claude_refuses_prompts_with_secrets_before_sending() {
    let provider = claude(ResolvedRoute::new("direct", None), &["hunter2-secret"]);
    let err =
        provider.complete(&RenderedPrompt::new("t.v1", "", "pw hunter2-secret"), None).await.unwrap_err();
    assert_eq!(err.error_class(), "InvalidInput");
}

#[tokio::test]
async fn claude_fails_closed_when_the_route_is_down() {
    let provider = claude(ResolvedRoute::new("vpn", Some("http://127.0.0.1:1")), &[]);
    let err = provider.complete(&prompt(), None).await.unwrap_err();
    assert_eq!(err.error_class(), "SourceUnavailable");
    assert!(err.message.contains("vpn"), "{}", err.message);
    assert_eq!(provider.embed(&["x".to_owned()]).await.unwrap_err().error_class(), "NotConfigured");
}

#[derive(Debug, Deserialize, PartialEq)]
struct Person {
    name: String,
    age: i64,
}

#[tokio::test]
async fn the_fake_provider_answers_from_its_script_and_keeps_the_vision_rule() {
    let fake = FakeProvider::new([r#"{"name": "Ada", "age": 36}"#, "not json"]);
    let schema = json!({"type": "object"});
    let out = structured::<Person>(&fake, &prompt(), "Person", &schema, None).await.unwrap();
    assert_eq!(out.data, Person { name: "Ada".to_owned(), age: 36 });
    assert_eq!(out.provenance.prompt, "test.v1");
    let err = structured::<Person>(&fake, &prompt(), "Person", &schema, None).await.unwrap_err();
    assert_eq!(
        (err.error_class(), err.message.as_str()),
        ("ParseError", "test.v1: output does not match Person")
    );
    assert_eq!(fake.prompts().len(), 2);

    let blind = FakeProvider::new(["ok"]).without_vision();
    let png =
        heimdall_imaging::prepare_image(&tiny_png(), "subject", heimdall_imaging::ImageLimits::default())
            .unwrap();
    let err = blind.complete(&prompt().with_images(vec![png]), None).await.unwrap_err();
    assert_eq!(err.error_class(), "NotConfigured");
    assert_eq!(blind.embed(&["abc".to_owned(), "é".to_owned()]).await.unwrap(), [vec![3.0], vec![1.0]]);
    let _: Providers = fixed_providers(None, None);
}

fn tiny_png() -> Vec<u8> {
    use base64::Engine;
    let data: serde_json::Value = serde_json::from_str(include_str!("fixtures/claude.json")).unwrap();
    base64::engine::general_purpose::STANDARD.decode(data["png"]["rgb"].as_str().unwrap()).unwrap()
}

/// Answers each POST with the next body and keeps the requests.
async fn answering(
    bodies: Vec<serde_json::Value>,
) -> (String, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let left = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(bodies)));
    let kept = seen.clone();
    let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
        kept.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
        let next = left.lock().unwrap().pop_front();
        async move {
            match next {
                Some(body) => (axum::http::StatusCode::OK, body.to_string()),
                None => (axum::http::StatusCode::BAD_REQUEST, "{}".to_owned()),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, seen)
}

fn answer(stop: &str, text: &str, usage: serde_json::Value) -> serde_json::Value {
    json!({"model": "claude-opus-5-6", "stop_reason": stop, "usage": usage,
           "content": [{"type": "text", "text": text}]})
}

async fn person(base: &str) -> Result<heimdall_ai::Structured<Person>, heimdall_ai::AiError> {
    let provider = claude(ResolvedRoute::new("direct", None), &[]).with_base_url(base).without_retry_delays();
    let schema = json!({"type": "object", "properties": {"name": {"type": "string"}, "age": {"type": "integer"}},
                        "required": ["name", "age"]});
    structured::<Person>(&provider, &prompt(), "Person", &schema, None).await
}

fn counted(usage: Option<heimdall_ai::Usage>) -> (Option<i64>, Option<i64>) {
    usage.map_or((None, None), |u| (u.input_tokens, u.output_tokens))
}

const ADA: &str = r#"{"name": "Ada", "age": 36}"#;

#[tokio::test]
async fn ai006_output_that_never_matched_its_schema_is_asked_for_once_more() {
    let usage = json!({"input_tokens": 100, "output_tokens": 40});
    let failed = answer("schema_enforcement_failed", r#"{"name": "A"#, usage.clone());

    let (base, seen) = answering(vec![failed.clone(), answer("end_turn", ADA, usage.clone())]).await;
    let out = person(&base).await.unwrap();
    assert_eq!(out.data.name, "Ada");
    assert_eq!(counted(Some(out.usage)), (Some(200), Some(80)), "both answers are billed");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], seen[1]);

    // Twice is the end of it, also when what came back happens to parse.
    let parses = answer("schema_enforcement_failed", ADA, usage.clone());
    let (base, seen) = answering(vec![failed.clone(), parses, answer("end_turn", ADA, usage)]).await;
    let err = person(&base).await.unwrap_err();
    assert_eq!(err.error_class(), "ParseError");
    assert!(err.message.contains("schema_enforcement_failed"), "{}", err.message);
    assert_eq!(counted(err.usage), (Some(200), Some(80)));
    assert_eq!(seen.lock().unwrap().len(), 2);

    // The second request fails: the first answer was still paid for.
    let (base, _) = answering(vec![failed]).await;
    let err = person(&base).await.unwrap_err();
    assert_eq!((err.error_class(), counted(err.usage)), ("InvalidInput", (Some(100), Some(40))));
}

#[tokio::test]
async fn ai002_the_reasoning_comes_with_the_answer_when_it_is_asked_for() {
    let mut reply = answer("end_turn", ADA, json!({"input_tokens": 100, "output_tokens": 40}));
    let summaries = json!([{"type": "thinking", "thinking": "She wrote notes.", "signature": "x"},
        {"type": "thinking", "thinking": "", "signature": "y"}, {"type": "text", "text": ADA}]);
    reply["content"] = summaries;
    let (base, seen) = answering(vec![reply.clone(), reply]).await;
    let provider =
        claude(ResolvedRoute::new("direct", None), &[]).with_base_url(&base).without_retry_delays();
    let json_schema = json!({"type": "object", "properties": {}});
    let ask = async |thinking: bool| {
        let schema = OutputSchema { name: "Person", json_schema: &json_schema, accepts: &|_| true, thinking };
        provider.structured(&prompt(), &schema, None).await.unwrap()
    };
    let out = ask(true).await;
    assert_eq!((out.thinking, &out.data["name"]), (vec!["She wrote notes.".to_owned()], &json!("Ada")));
    ask(false).await;
    // Nothing else about the request changes.
    let mut seen: Vec<serde_json::Value> = seen.lock().unwrap().clone();
    let asked = seen[0].as_object_mut().unwrap().remove("thinking");
    assert_eq!(asked, Some(json!({"type": "adaptive", "display": "summarized"})));
    assert_eq!(seen[0], seen[1]);
}

#[tokio::test]
async fn ai006_the_stop_reason_is_read_before_the_output() {
    let usage = json!({"input_tokens": 100, "output_tokens": 40});
    for (stop, class, message) in [
        ("refusal", "ModelRefused", "the model declined the request (no category)"),
        ("max_tokens", "ParseError", "the output hit max_tokens before it was complete"),
        (
            "model_context_window_exceeded",
            "ParseError",
            "the output filled the model's context window before it was complete",
        ),
        ("end_turn", "ParseError", "test.v1: output does not match Person"),
    ] {
        let (base, seen) = answering(vec![answer(stop, r#"{"name": "A"#, usage.clone())]).await;
        let err = person(&base).await.unwrap_err();
        assert_eq!((err.error_class(), err.message.as_str()), (class, message), "{stop}");
        assert_eq!(counted(err.usage), (Some(100), Some(40)), "{stop}");
        assert_eq!(seen.lock().unwrap().len(), 1, "{stop}");
    }
}

#[tokio::test]
async fn ai011_cache_tokens_count_at_what_the_answering_model_bills() {
    // 100,000 tokens read, 1,000 written, 200 plain.
    let usage = json!({"input_tokens": 200, "output_tokens": 40, "cache_creation_input_tokens": 1000,
                       "cache_read_input_tokens": 100_000});
    for (model, input) in
        [("claude-opus-5-6", 7_200), ("claude-opus-4-8", 12_200), ("claude-fable-5-2", 4_700)]
    {
        let mut body = answer("end_turn", ADA, usage.clone());
        body["model"] = json!(model);
        let (base, _) = answering(vec![body]).await;
        let out = person(&base).await.unwrap();
        assert_eq!(counted(Some(out.usage)), (Some(input), Some(40)), "{model}");
    }
}

#[test]
fn ai008_the_claude_provider_gives_its_models_picture_limits() {
    use heimdall_imaging::ImageLimits;
    let provider = claude(ResolvedRoute::new("direct", None), &[]);
    assert_eq!(provider.image_limits(), ImageLimits::CLAUDE_HIGH_RESOLUTION);
    let local = FakeProvider::default().local();
    assert_eq!(local.image_limits(), ImageLimits::default());
}
