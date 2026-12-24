#![allow(clippy::unwrap_used)]
//! The operator's subscriptions (AI-014) against a stand-in for the providers on loopback: what is sent,
//! what is made of the answers, the ChatGPT sign-in from Settings to a renewed token, and the choice of
//! a plan in place of the Claude API.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use heimdall_ai::ledger::{self, Call, LedgerError};
use heimdall_ai::plans::chatgpt::{self, AuthServer};
use heimdall_ai::plans::{
    self, Choice, HelperAccess, HelperCaller, HelperDesk, HelperProvider, ListedPrice, PlanAnswer, PlanAuth,
    PlanConfig, PlanDesk, PlanId, PlanProvider, PlanTask,
};
use heimdall_ai::policy::load_providers;
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::routes::{AiState, router};
use heimdall_ai::{AiError, LlmProvider, OutputSchema, Usage};
use heimdall_core::config::{Effort, Settings};
use heimdall_core::errors::AdapterError;
use heimdall_core::secret::Secret;
use heimdall_core::sound::{Hearing, Sound};
use heimdall_core::vault::new_master_key;
use heimdall_egress::{ResolvedRoute, build_sdk_http_client};
use heimdall_helper_protocol::{Failure, FailureCode};
use heimdall_http::{Problem, SessionStore, Sessions, SignedIn};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tower::ServiceExt;

const NO_ENV: [(&str, &str); 0] = [];
const KEY: &str = "sk-plan-0123456789abcdefWXYZ";

// --- the stand-in ---------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    auth: String,
    agent: String,
    session: String,
    body: String,
}

impl Seen {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }

    fn field(&self, name: &str) -> String {
        let mut pairs = url::form_urlencoded::parse(self.body.as_bytes());
        pairs.find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).unwrap_or_default()
    }
}

struct Inner {
    base: String,
    key: KeyPair,
    seen: Mutex<Vec<Seen>>,
    /// Answers in order: status, content type, body.
    script: Mutex<VecDeque<(u16, &'static str, String)>>,
}

#[derive(Clone)]
struct Provider(Arc<Inner>);

impl Provider {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let this = Self(Arc::new(Inner {
            base: format!("http://{}", listener.local_addr().unwrap()),
            key: KeyPair::generate(KeySize::Rsa2048).unwrap(),
            seen: Mutex::default(),
            script: Mutex::default(),
        }));
        let app = Router::new().fallback(serve).with_state(this.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        this
    }

    fn then(&self, status: u16, body: Value) -> &Self {
        self.0.script.lock().unwrap().push_back((status, "application/json", body.to_string()));
        self
    }

    fn stream(&self, events: &[Value]) -> &Self {
        let text: String = events.iter().map(|e| format!("event: x\ndata: {e}\n\n")).collect();
        self.0.script.lock().unwrap().push_back((200, "text/event-stream", text));
        self
    }

    fn says(&self, text: &str) -> &Self {
        self.stream(&[
            json!({"type": "response.output_text.delta", "delta": text}),
            json!({"type": "response.completed", "response": {
                "model": "gpt-6.2-sol-1201", "usage": {"input_tokens": 100, "output_tokens": 7}}}),
        ])
    }

    fn chats(&self, text: &str) -> &Self {
        self.then(
            200,
            json!({
                "model": "kimi-k3",
                "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text}}],
                "usage": {"prompt_tokens": 50, "completion_tokens": 5},
            }),
        )
    }

    fn seen(&self) -> Vec<Seen> {
        std::mem::take(&mut self.0.seen.lock().unwrap())
    }

    fn server(&self) -> AuthServer {
        let client = build_sdk_http_client(&direct(), Duration::from_secs(5)).unwrap();
        AuthServer::new(client).with_base_url(&self.0.base)
    }

    fn id_token(&self, claims: &Value) -> String {
        let part = |v: &Value| B64.encode(v.to_string());
        let signed = format!("{}.{}", part(&json!({"alg": "RS256", "kid": "k1"})), part(claims));
        let mut signature = vec![0; self.0.key.public_modulus_len()];
        self.0.key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature).unwrap();
        format!("{signed}.{}", B64.encode(signature))
    }
}

async fn serve(State(p): State<Provider>, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let base = &p.0.base;
    match uri.path() {
        "/.well-known/openid-configuration" => {
            return axum::Json(
                json!({"jwks_uri": format!("{base}/jwks"), "revocation_endpoint": format!("{base}/revoke")}),
            )
            .into_response();
        }
        "/jwks" => {
            let key = p.0.key.public_key();
            let (n, e) = (
                key.modulus().big_endian_without_leading_zero(),
                key.exponent().big_endian_without_leading_zero(),
            );
            return axum::Json(json!({"keys": [
                {"kty": "EC", "kid": "k1"},
                {"kty": "RSA", "kid": "k1", "n": B64.encode(n), "e": B64.encode(e)},
            ]}))
            .into_response();
        }
        _ => {}
    }
    let header = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_owned()).unwrap_or_default();
    p.0.seen.lock().unwrap().push(Seen {
        path: uri.path().to_owned(),
        auth: header("authorization"),
        agent: header("user-agent"),
        session: header("x-opencode-session"),
        body: String::from_utf8(body.to_vec()).unwrap(),
    });
    let next = p.0.script.lock().unwrap().pop_front();
    let (status, kind, text) = next.unwrap_or((500, "application/json", "{}".to_owned()));
    (StatusCode::from_u16(status).unwrap(), [("content-type", kind)], text).into_response()
}

fn direct() -> ResolvedRoute {
    ResolvedRoute::new("direct", None)
}

fn plan(id: PlanId, p: &Provider, auth: PlanAuth) -> PlanProvider {
    PlanProvider::new(PlanConfig {
        plan: id.plan(),
        model: "the-model".to_owned(),
        vision: false,
        hearing: id.sound().is_some().then_some(Hearing { max_s: 2.0 }),
        auth,
        route: direct(),
        secrets: [KEY.to_owned()].into(),
        effort: Effort::Max,
        max_tokens: 16_000,
        timeout: Duration::from_secs(5),
    })
    .unwrap()
    .with_test_server(&p.0.base)
}

fn keyed(id: PlanId, p: &Provider) -> PlanProvider {
    plan(id, p, PlanAuth::Key(Secret::new(KEY)))
}

fn prompt() -> RenderedPrompt {
    RenderedPrompt {
        id: "extract.v1".to_owned(),
        system: "Be exact.".to_owned(),
        user: "Who?".to_owned(),
        images: Vec::new(),
        sounds: Vec::new(),
    }
}

async fn who(provider: &dyn LlmProvider) -> Result<(Value, Usage), AiError> {
    let json_schema =
        json!({"type": "object", "properties": {"who": {"type": "string"}}, "required": ["who"]});
    let accepts = |v: &Value| v["who"].is_string();
    let schema =
        OutputSchema { name: "Who is it", json_schema: &json_schema, accepts: &accepts, thinking: false };
    provider.structured(&prompt(), &schema, None).await.map(|s| (s.data, s.usage))
}

fn tokens(input: i64, output: i64) -> Usage {
    Usage { input_tokens: Some(input), output_tokens: Some(output), cost_micros: None }
}

// --- the plans with a key -------------------------------------------------------------------------

#[tokio::test]
async fn ai014_a_key_plan_is_asked_over_chat_completions_under_heimdalls_name() {
    let p = Provider::start().await;
    p.chats("<think>hm</think>```json\n{\"who\":\"Ann\"}\n```");
    let (data, usage) = who(&keyed(PlanId::OpenCode, &p)).await.unwrap();
    assert_eq!((data, usage), (json!({"who": "Ann"}), tokens(50, 5)));
    let seen = p.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (seen[0].path.as_str(), seen[0].auth.as_str()),
        ("/chat/completions", format!("Bearer {KEY}").as_str())
    );
    assert!(seen[0].agent.starts_with("heimdall/"), "{}", seen[0].agent);
    assert_eq!(seen[0].session.len(), 32);
    let body = seen[0].json();
    assert_eq!((&body["model"], &body["max_tokens"]), (&json!("the-model"), &json!(16_000)));
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.starts_with("Be exact.\n\n") && system.contains(r#""required":["who"]"#), "{system}");
    assert_eq!(body["messages"][1], json!({"role": "user", "content": "Who?"}));

    p.chats("hello");
    let out = keyed(PlanId::Kimi, &p).complete(&prompt(), Some(5)).await.unwrap();
    assert_eq!(
        (out.text.as_str(), out.provenance.provider.as_str(), out.provenance.model.as_str()),
        ("hello", "kimi", "kimi-k3")
    );
    assert_eq!(p.seen()[0].session, "");
}

#[tokio::test]
async fn ai014_an_answer_off_the_schema_is_asked_for_once_more_and_both_are_counted() {
    let p = Provider::start().await;
    p.chats("no idea").chats(r#"{"who":"Bo"}"#);
    assert_eq!(who(&keyed(PlanId::OpenCode, &p)).await.unwrap(), (json!({"who": "Bo"}), tokens(100, 10)));
    let seen = p.seen();
    assert_eq!(seen[0].session, seen[1].session);

    p.chats("no idea").chats(r#"{"who":1}"#);
    let e = who(&keyed(PlanId::MiniMax, &p)).await.unwrap_err();
    assert_eq!((e.error_class(), e.usage), ("ParseError", Some(tokens(100, 10))));
}

#[tokio::test]
async fn ai014_errors_say_what_to_do_and_never_hold_the_key() {
    let p = Provider::start().await;
    let cases = [
        (
            401,
            json!({"error": {"message": format!("bad key {KEY}")}}),
            1,
            "NotConfigured",
            "check it in Settings",
        ),
        (402, json!({}), 1, "Blocked", "usage limit"),
        (403, json!({"error": {"message": format!("no {KEY}")}}), 1, "NotConfigured", "refused access"),
        (404, json!({"error": {"message": "no such model"}}), 1, "InvalidInput", "no such model"),
        (429, json!({"error": {"code": "insufficient_quota"}}), 1, "Blocked", "usage limit"),
        (429, json!({}), 3, "RateLimited", "slow down"),
        (503, json!({}), 3, "SourceUnavailable", "503"),
    ];
    for (status, body, calls, class, words) in cases {
        for _ in 0..calls {
            p.then(status, body.clone());
        }
        let e = who(&keyed(PlanId::Kimi, &p)).await.unwrap_err();
        assert_eq!((p.seen().len(), e.error_class()), (calls, class), "{status}");
        assert!(e.message.contains(words) && !e.message.contains(KEY), "{}", e.message);
    }
    let cut = json!({"choices": [{"finish_reason": "length", "message": {"content": "{"}}],
                     "usage": {"prompt_tokens": 9, "completion_tokens": 1}});
    p.then(200, cut);
    let e = who(&keyed(PlanId::Kimi, &p)).await.unwrap_err();
    assert_eq!((e.error_class(), e.usage), ("ParseError", Some(tokens(9, 1))));
}

// --- the APIs billed by the token (AI-017) --------------------------------------------------------

/// A Chat Completions answer that says who, with this `usage`.
fn billed(usage: Value) -> Value {
    json!({"model": "m", "choices": [{"finish_reason": "stop", "message": {"content": "{\"who\":\"Ann\"}"}}],
           "usage": usage})
}

#[tokio::test]
async fn ai017_each_api_is_asked_in_its_own_way() {
    let p = Provider::start().await;
    let used = json!({"prompt_tokens": 50, "completion_tokens": 5, "total_tokens": 55});
    p.then(200, billed(used.clone()));
    who(&keyed(PlanId::OpenRouter, &p)).await.unwrap();
    let seen = p.seen();
    assert!(seen[0].agent.starts_with("heimdall/"));
    let body = seen[0].json();
    assert_eq!(
        (&body["provider"], &body["reasoning"]),
        (&json!({"data_collection": "deny"}), &json!({"effort": "max"}))
    );

    for (id, effort) in [(PlanId::Gemini, "xhigh"), (PlanId::Mistral, "high")] {
        p.then(200, billed(used.clone()));
        who(&keyed(id, &p)).await.unwrap();
        let body = p.seen()[0].json();
        assert_eq!((&body["reasoning_effort"], &body["max_tokens"]), (&json!(effort), &json!(16_000)));
        assert!(body.get("provider").is_none() && body.get("reasoning").is_none());
    }

    p.says(r#"{"who":"Cy"}"#);
    assert_eq!(who(&keyed(PlanId::OpenAi, &p)).await.unwrap(), (json!({"who": "Cy"}), tokens(100, 7)));
    let seen = p.seen();
    assert_eq!(
        (seen[0].path.as_str(), seen[0].auth.as_str()),
        ("/responses", format!("Bearer {KEY}").as_str())
    );
    let body = seen[0].json();
    assert_eq!(
        (&body["store"], &body["max_output_tokens"], &body["reasoning"]["effort"]),
        (&json!(false), &json!(16_000), &json!("xhigh"))
    );

    // Mistral's reasoning comes in a part of its own.
    let parts = json!([{"type": "thinking", "thinking": [{"type": "text", "text": "hm"}]},
                       {"type": "text", "text": "{\"who\":"}, {"type": "text", "text": "\"Di\"}"}]);
    p.then(
        200,
        json!({"choices": [{"finish_reason": "stop", "message": {"content": parts}}], "usage": used}),
    );
    assert_eq!(who(&keyed(PlanId::Mistral, &p)).await.unwrap().0, json!({"who": "Di"}));
}

#[tokio::test]
async fn ai017_an_effort_the_model_doesnt_take_is_lowered_and_then_left_out() {
    let p = Provider::start().await;
    let no = json!([{"error": {"code": 400, "message": "Thinking level is not supported", "status": "INVALID_ARGUMENT"}}]);
    p.then(400, no.clone()).then(400, no.clone()).then(200, billed(json!({})));
    who(&keyed(PlanId::Gemini, &p)).await.unwrap();
    let asked: Vec<Value> = p.seen().iter().map(|s| s.json()["reasoning_effort"].clone()).collect();
    assert_eq!(asked, [json!("xhigh"), json!("high"), Value::Null]);

    // An error that isn't about it, though it says so, ends.
    p.then(400, no.clone()).then(400, no.clone()).then(400, no);
    let e = who(&keyed(PlanId::Gemini, &p)).await.unwrap_err();
    assert_eq!((e.error_class(), p.seen().len()), ("InvalidInput", 3));
    assert!(e.message.contains("Thinking level"), "{}", e.message);
}

#[tokio::test]
async fn ai017_the_bill_is_the_providers_own_where_it_gives_one() {
    let p = Provider::start().await;
    let cases = [
        // What it charged; the other company's bill counts only with the operator's own key there.
        (
            PlanId::OpenRouter,
            json!({"prompt_tokens": 50, "completion_tokens": 5, "cost": 0.0123456, "is_byok": false,
                   "cost_details": {"upstream_inference_cost": 0.01}}),
            (5, Some(12_346)),
        ),
        (
            PlanId::OpenRouter,
            json!({"prompt_tokens": 50, "completion_tokens": 5, "cost": 0.001, "is_byok": true,
                   "cost_details": {"upstream_inference_cost": 0.01}}),
            (5, Some(11_000)),
        ),
        // Gemini's reasoning is in the total only.
        (
            PlanId::Gemini,
            json!({"prompt_tokens": 50, "completion_tokens": 5, "total_tokens": 255}),
            (205, None),
        ),
    ];
    for (id, usage, (output, cost_micros)) in cases {
        p.then(200, billed(usage));
        let (_, usage) = who(&keyed(id, &p)).await.unwrap();
        assert_eq!(usage, Usage { cost_micros, ..tokens(50, output) });
    }
    // Both answers are paid for.
    let paid = json!({"prompt_tokens": 1, "completion_tokens": 1, "cost": 0.5});
    p.then(200, json!({"choices": [{"message": {"content": "no idea"}}], "usage": paid}))
        .then(200, billed(paid));
    let (_, usage) = who(&keyed(PlanId::OpenRouter, &p)).await.unwrap();
    assert_eq!(usage, Usage { cost_micros: Some(1_000_000), ..tokens(2, 2) });
}

#[tokio::test]
async fn ai017_an_answer_that_failed_part_way_is_paid_for_too() {
    let p = Provider::start().await;
    let paid = json!({"prompt_tokens": 10, "completion_tokens": 2, "cost": 0.5});
    let part_way =
        json!({"choices": [{"finish_reason": "error", "message": {"content": "{"}}], "usage": paid});
    let with_error = json!({"choices": [{"finish_reason": "error", "error": {"code": 502, "message": "m"}}], "usage": paid});
    p.then(200, part_way.clone()).then(200, with_error.clone()).then(200, billed(paid.clone()));
    let (_, usage) = who(&keyed(PlanId::OpenRouter, &p)).await.unwrap();
    assert_eq!(usage, Usage { cost_micros: Some(1_500_000), ..tokens(30, 6) });
    p.seen();

    // Also when no attempt succeeds, whatever the last one says.
    p.then(200, part_way).then(200, with_error).then(402, json!({}));
    let e = who(&keyed(PlanId::OpenRouter, &p)).await.unwrap_err();
    assert_eq!(e.error_class(), "Blocked");
    assert_eq!(e.usage, Some(Usage { cost_micros: Some(1_000_000), ..tokens(20, 4) }));
}

#[tokio::test]
async fn ai017_a_failed_answer_that_repeats_the_request_is_not_about_the_effort() {
    let p = Provider::start().await;
    let failed = json!({"type": "response.failed", "response": {
        "status": "failed", "reasoning": {"effort": "xhigh"},
        "error": {"code": "invalid_image", "message": "The image can't be read"}}});
    p.stream(&[failed]);
    let e = who(&keyed(PlanId::OpenAi, &p)).await.unwrap_err();
    assert_eq!((e.error_class(), p.seen().len()), ("InvalidInput", 1));
    assert!(e.message.contains("image"), "{}", e.message);
}

#[tokio::test]
async fn ai017_errors_of_the_apis() {
    let p = Provider::start().await;
    let part_way = json!({"choices": [{"finish_reason": "error", "message": {"content": ""}}]});
    let cases = [
        (
            PlanId::Gemini,
            400,
            json!([{"error": {"code": 400, "message": "Please pass a valid API key"}}]),
            1,
            "NotConfigured",
            "check it in Settings",
        ),
        (
            PlanId::Mistral,
            401,
            json!({"detail": "Invalid API Key"}),
            1,
            "NotConfigured",
            "check it in Settings",
        ),
        (PlanId::Mistral, 400, json!({"message": "Invalid model: x"}), 1, "InvalidInput", "Invalid model"),
        (PlanId::OpenRouter, 402, json!({}), 1, "Blocked", "credit"),
        (
            PlanId::OpenRouter,
            404,
            json!({"error": {"code": 404, "message": "No endpoints found matching your data policy"}}),
            1,
            "InvalidInput",
            "data policy",
        ),
        (
            PlanId::OpenRouter,
            403,
            json!({"error": {"code": 403, "message": "m", "metadata": {"error_type": "content_policy_violation"}}}),
            1,
            "ModelRefused",
            "declined",
        ),
        (
            PlanId::OpenRouter,
            200,
            json!({"error": {"code": 502, "message": "m"}}),
            3,
            "SourceUnavailable",
            "502",
        ),
        (PlanId::OpenRouter, 200, part_way, 3, "SourceUnavailable", "part way"),
        (PlanId::OpenAi, 401, json!({"error": {"code": "invalid_api_key"}}), 1, "NotConfigured", "check it"),
        (PlanId::OpenAi, 429, json!({"error": {"code": "insufficient_quota"}}), 1, "Blocked", "credit"),
    ];
    for (id, status, body, calls, class, words) in cases {
        for _ in 0..calls {
            p.then(status, body.clone());
        }
        let e = who(&keyed(id, &p)).await.unwrap_err();
        assert_eq!((e.error_class(), p.seen().len()), (class, calls), "{body}");
        assert!(e.message.contains(words), "{}", e.message);
    }
}

#[tokio::test]
async fn ai017_the_models_that_can_answer_with_what_they_take_and_cost() {
    let p = Provider::start().await;
    let model = |id: &str, takes: Value, gives: Value, price: Value| {
        json!({"id": id, "name": format!("The {id}"), "pricing": price,
               "architecture": {"input_modalities": takes, "output_modalities": gives}})
    };
    let price = json!({"prompt": "0.0000008", "completion": "0.00004"});
    p.then(
        200,
        json!({"data": [
            model("a/sees", json!(["text", "image", "audio"]), json!(["text"]), price.clone()),
            model("a/sees:batch", json!(["text", "image"]), json!(["text"]), price.clone()),
            model("a/paints", json!(["text"]), json!(["image"]), price),
            model("a/picks", json!(["text"]), json!(["text"]), json!({"prompt": "-1", "completion": "-1"})),
        ]}),
    );
    let listed = keyed(PlanId::OpenRouter, &p).models().await.unwrap();
    let of = |i: usize| (listed[i].id.as_str(), listed[i].vision, listed[i].price);
    assert_eq!(listed.len(), 2);
    assert_eq!([listed[0].hears, listed[1].hears], [Some(true), Some(false)]);
    assert_eq!(of(0), ("a/sees", Some(true), Some(ListedPrice { input: 0.8, output: 40.0 })));
    assert_eq!(of(1), ("a/picks", Some(false), None));

    p.then(200, json!({"data": [{"id": "models/gemini-4-neon"}, {"id": "models/gemini-embedding-2"}]}));
    let listed = keyed(PlanId::Gemini, &p).models().await.unwrap();
    assert_eq!((listed.len(), listed[0].id.as_str(), listed[0].vision), (1, "gemini-4-neon", None));

    p.then(
        200,
        json!({"data": [{"id": "see", "capabilities": {"completion_chat": true, "vision": true}},
                        {"id": "read", "capabilities": {"completion_chat": false, "vision": true}}]}),
    );
    let listed = keyed(PlanId::Mistral, &p).models().await.unwrap();
    assert_eq!((listed.len(), listed[0].vision), (1, Some(true)));
}

fn tone(seconds: usize) -> Sound {
    let samples = [7_u8, 0].repeat(16_000 * seconds);
    let size = u32::try_from(samples.len()).unwrap();
    let mut wav =
        b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data".to_vec();
    wav.extend_from_slice(&size.to_le_bytes());
    wav.extend_from_slice(&samples);
    Sound::read("S-1", &wav).unwrap()
}

#[tokio::test]
async fn ai018_sound_goes_to_the_connections_that_take_it_in_their_own_form() {
    let p = Provider::start().await;
    let heard = prompt().with_sounds(vec![tone(1)]);
    let data = base64::engine::general_purpose::STANDARD.encode(tone(1).data());

    p.says("ok");
    keyed(PlanId::OpenAi, &p).complete(&heard, None).await.unwrap();
    let content = p.seen()[0].json()["input"][0]["content"].clone();
    assert_eq!(content[0]["text"], "Recording: S-1");
    let url = format!("data:audio/wav;base64,{data}");
    assert_eq!(content[1], json!({"type": "input_audio", "audio_url": url}));
    assert_eq!(content[2]["text"], "Who?");

    for id in [PlanId::Gemini, PlanId::OpenRouter] {
        p.chats("ok");
        keyed(id, &p).complete(&heard, None).await.unwrap();
        let messages = p.seen()[0].json()["messages"].clone();
        let content = &messages.as_array().unwrap().last().unwrap()["content"];
        let part = json!({"type": "input_audio", "input_audio": {"data": data, "format": "wav"}});
        assert_eq!((&content[1], &content[2]["text"]), (&part, &json!("Who?")));
    }

    // More than it takes, or a connection that takes none: refused before anything is sent.
    let long = prompt().with_sounds(vec![tone(3)]);
    let e = keyed(PlanId::Gemini, &p).complete(&long, None).await.unwrap_err();
    assert_eq!(e.error_class(), "InvalidInput");
    for id in [PlanId::ChatGpt, PlanId::Mistral, PlanId::Kimi] {
        let e = keyed(id, &p).complete(&heard, None).await.unwrap_err();
        assert!(e.message.contains("can't take sound"), "{}", e.message);
    }
    assert!(p.seen().is_empty());
}

#[test]
fn ai018_what_hears_depends_on_the_connection_and_the_model() {
    let hears = |plan: PlanId, model: &str, said: Option<bool>| {
        Choice { plan, model: model.to_owned(), vision: true, hears: said }.hearing().is_some()
    };
    for (plan, model, said, wanted) in [
        (PlanId::OpenAi, "gpt-6.3-astra", None, true),
        (PlanId::OpenAi, "gpt-6.3-astra-2026-12-01", None, true),
        (PlanId::OpenAi, "gpt-6.3-astra-mini", None, false),
        (PlanId::OpenAi, "gpt-6.3-astra", Some(false), false),
        (PlanId::OpenAi, "gpt-7", Some(true), true),
        // The same model over the plan sign-in, whatever the operator says.
        (PlanId::ChatGpt, "gpt-6.3-astra", None, false),
        (PlanId::ChatGpt, "gpt-6.3-astra", Some(true), false),
        (PlanId::Gemini, "gemini-4-neon", None, true),
        (PlanId::OpenRouter, "a/b", None, false),
        (PlanId::OpenRouter, "a/b", Some(true), true),
        (PlanId::Mistral, "voxtral", Some(true), false),
    ] {
        assert_eq!(hears(plan, model, said), wanted, "{plan:?} {model} {said:?}");
    }
    // A choice stored before this was asked.
    let old: Choice =
        serde_json::from_value(json!({"plan": "gemini", "model": "gemini-4-neon", "vision": true})).unwrap();
    assert!(old.hearing().is_some());
}

#[tokio::test]
async fn nfr008_a_prompt_with_the_plans_key_is_not_sent() {
    let p = Provider::start().await;
    let mut leaky = prompt();
    leaky.user = format!("my key is {KEY}");
    assert!(keyed(PlanId::Glm, &p).complete(&leaky, None).await.is_err());
    assert!(p.seen().is_empty());
}

// --- the plans on the local helper ----------------------------------------------------------------

/// Stands in for the local helper: answers from a script and keeps what it was asked.
#[derive(Clone, Default)]
struct Helper(Arc<Mutex<HelperSide>>);

#[derive(Default)]
struct HelperSide {
    script: VecDeque<Result<Value, Failure>>,
    seen: Vec<(HelperCaller, String, Value)>,
}

#[async_trait]
impl HelperDesk for Helper {
    async fn call(&self, caller: &HelperCaller, action: &str, input: Value) -> Result<Value, Failure> {
        let mut side = self.0.lock().unwrap();
        side.seen.push((caller.clone(), action.to_owned(), input));
        side.script.pop_front().unwrap()
    }
}

impl Helper {
    fn then(&self, answer: Result<Value, Failure>) -> &Self {
        self.0.lock().unwrap().script.push_back(answer);
        self
    }

    fn says(&self, text: &str) -> &Self {
        self.then(Ok(json!({
            "text": text, "model": "claude-opus-5-6", "end": "complete",
            "usage": {"input_tokens": 50, "output_tokens": 5},
        })))
    }

    fn ends(&self, end: &str) -> &Self {
        self.then(Ok(json!({
            "text": "", "model": null, "end": end, "usage": {"input_tokens": 9, "output_tokens": 1},
        })))
    }

    fn seen(&self) -> Vec<(HelperCaller, String, Value)> {
        std::mem::take(&mut self.0.lock().unwrap().seen)
    }

    fn access(&self) -> HelperAccess {
        let caller = HelperCaller { actor: "adapter:ai_extract".into(), case_id: Some("c1".into()) };
        HelperAccess { desk: Arc::new(self.clone()), caller }
    }

    fn plan(&self, id: PlanId) -> HelperProvider {
        HelperProvider::new(id.plan(), self.access())
            .unwrap()
            .asking("the-model", true, Effort::Max)
            .guarding([KEY.to_owned()].into())
    }
}

#[tokio::test]
async fn ai014_a_plan_on_the_helper_is_asked_with_the_schema_and_held_to_it() {
    let helper = Helper::default();
    helper.says("no idea").says("Here:\n{\"who\":\"Ann\"}");
    let out = who(&helper.plan(PlanId::ClaudeCode)).await.unwrap();
    assert_eq!(out, (json!({"who": "Ann"}), tokens(100, 10)));
    let seen = helper.seen();
    assert_eq!(seen.len(), 2);
    let (caller, action, input) = &seen[0];
    assert_eq!((caller.case_id.as_deref(), action.as_str()), (Some("c1"), "ask"));
    assert_eq!((&input["provider"], &input["model"]), (&json!("claude"), &json!("the-model")));
    assert_eq!((&input["prompt"], &input["effort"]), (&json!("Who?"), &json!("max")));
    let system = input["system"].as_str().unwrap();
    assert!(system.starts_with("Be exact.\n\n") && system.contains(r#""required":["who"]"#), "{system}");

    helper.says("hello");
    let provider = helper.plan(PlanId::Copilot);
    let out = provider.complete(&prompt(), Some(5)).await.unwrap();
    assert_eq!(
        (out.text.as_str(), out.provenance.provider.as_str(), out.provenance.model.as_str()),
        ("hello", "copilot", "claude-opus-5-6")
    );
    // Not every model of the others takes one.
    assert_eq!(helper.seen()[0].2["effort"], Value::Null);
    assert!(provider.hosted() && !provider.converses());
}

#[tokio::test]
async fn ai014_a_failure_on_the_helper_says_what_to_do() {
    let helper = Helper::default();
    for (code, class, words) in [
        (FailureCode::NotSignedIn, "NotConfigured", "sign in again in Settings"),
        (FailureCode::PlanLimit, "Blocked", "usage limit"),
        (FailureCode::NotPaired, "NotConfigured", "local helper"),
        (FailureCode::NotConnected, "SourceUnavailable", "it broke"),
        (FailureCode::UnknownAction, "NotConfigured", "too old"),
        (FailureCode::TimedOut, "Timeout", "it broke"),
        (FailureCode::ContainerFailed, "SourceUnavailable", "it broke"),
    ] {
        helper.then(Err(Failure::new(code, "it broke")));
        let e = who(&helper.plan(PlanId::Grok)).await.unwrap_err();
        assert_eq!(e.error_class(), class, "{code:?}");
        assert!(e.message.contains(words), "{}", e.message);
    }
    helper.then(Err(Failure::new(FailureCode::ContainerFailed, format!("it said {KEY}"))));
    assert!(!who(&helper.plan(PlanId::Grok)).await.unwrap_err().message.contains(KEY));
    for (end, class) in [("cut_off", "ParseError"), ("refused", "ModelRefused")] {
        helper.ends(end);
        let e = who(&helper.plan(PlanId::Grok)).await.unwrap_err();
        assert_eq!((e.error_class(), e.usage), (class, Some(tokens(9, 1))));
    }
}

#[tokio::test]
async fn nfr008_a_prompt_with_a_secret_never_gets_to_the_helper() {
    let helper = Helper::default();
    let mut leaky = prompt();
    leaky.system = format!("my key is {KEY}");
    assert!(helper.plan(PlanId::ClaudeCode).complete(&leaky, None).await.is_err());
    let mut long = prompt();
    long.user = "x".repeat(heimdall_helper_protocol::MAX_MESSAGE);
    let e = helper.plan(PlanId::ClaudeCode).complete(&long, None).await.unwrap_err();
    assert_eq!(e.error_class(), "InvalidInput");
    assert!(helper.seen().is_empty());
}

#[tokio::test]
async fn ai014_a_plan_on_the_helper_is_chosen_once_the_operator_signed_in() {
    let Some(b) = Bench::new().await else { return };
    let choose = Some(json!({"plan": "claudecode", "model": "opus", "vision": true}));
    assert_eq!(b.send("PUT", "/api/ai/plan-choice", choose.clone(), true).await.0, StatusCode::CONFLICT);
    let key = Some(json!({"api_key": KEY, "accept_risk": true}));
    assert_eq!(b.send("PUT", "/api/ai/plans/grok/key", key, true).await.0, StatusCode::CONFLICT);
    let mut conn = b.db.acquire().await.unwrap();
    plans::helper::set_signed_in(&mut conn, PlanId::ClaudeCode, true).await.unwrap();
    let out = b.ok("PUT", "/api/ai/plan-choice", choose).await;
    let claude = out["plans"].as_array().unwrap().iter().find(|p| p["id"] == "claudecode").unwrap();
    assert_eq!(
        (&claude["connected"], &claude["connects_with"], &claude["standing"]),
        (&json!(true), &json!("helper"), &json!("unclear"))
    );

    // The list comes from the helper, and no worker is asked.
    b.helper.then(Ok(json!({"models": [{"id": "opus", "name": "Opus", "vision": true}]})));
    let models = b.ok("GET", "/api/ai/plans/claudecode/models", None).await;
    assert_eq!(
        models,
        json!({"models": [{"id": "opus", "name": "Opus", "vision": true, "hears": false, "price": null}]})
    );
    let (caller, action, input) = b.helper.seen().remove(0);
    assert_eq!((caller.actor.as_str(), action.as_str()), ("operator", "ask_models"));
    assert_eq!(input, json!({"provider": "claude"}));
    for (code, status) in
        [(FailureCode::NotSignedIn, StatusCode::CONFLICT), (FailureCode::Busy, StatusCode::BAD_GATEWAY)]
    {
        b.helper.then(Err(Failure::new(code, "no")));
        assert_eq!(b.send("GET", "/api/ai/plans/claudecode/models", None, true).await.0, status);
    }

    let load = async || load_providers(&b.db, &b.settings, NO_ENV, &b.helper.access()).await.unwrap();
    let hosted = load().await.for_policy("hosted").unwrap();
    assert_eq!((hosted.name().as_str(), hosted.model(), hosted.vision()), ("claudecode", "opus", true));
    let secrets = hosted.as_any().downcast_ref::<HelperProvider>().unwrap().secrets();
    assert!(secrets.contains(b.settings.secrets_key.as_ref().unwrap().expose()));
    // Signed out, it stops AI runs.
    assert!(plans::helper::forget_sign_in(&mut conn, PlanId::ClaudeCode).await.unwrap());
    let e = load().await.for_policy("hosted").unwrap_err();
    assert!(e.message.contains("isn't signed in"), "{}", e.message);
    drop(conn);
    b.test_db.drop().await;
}

// --- ChatGPT --------------------------------------------------------------------------------------

#[derive(Clone)]
struct Op;

impl SignedIn for Op {
    fn csrf_token(&self) -> &str {
        "csrf"
    }
}

struct OneSession;

#[async_trait]
impl SessionStore<Op> for OneSession {
    async fn resolve(&self, token: &str) -> Result<Option<Op>, Problem> {
        Ok((token == "good").then_some(Op))
    }
}

/// The worker's side, with the stand-in for OpenAI.
struct Desk {
    db: Database,
    master: Option<Secret>,
    provider: Provider,
}

#[async_trait]
impl PlanDesk for Desk {
    async fn ask(&self, task: PlanTask) -> Result<PlanAnswer, AdapterError> {
        let (db, master, server) = (&self.db, self.master.as_ref(), self.provider.server());
        let done = match task {
            PlanTask::SignIn => chatgpt::complete(db, master, &server).await.map(|()| true),
            PlanTask::Revoke => chatgpt::revoke(db, master, &server).await,
            PlanTask::Models { .. } => unreachable!(),
        };
        Ok(match done {
            Ok(confirmed) => PlanAnswer::Done { confirmed },
            Err(e) => PlanAnswer::Failed { class: e.error_class().to_owned(), message: e.message },
        })
    }
}

struct Bench {
    test_db: TestDatabase,
    db: Database,
    settings: Settings,
    provider: Provider,
    helper: Helper,
    app: Router,
}

impl Bench {
    async fn new() -> Option<Self> {
        let test_db = TestDatabase::migrated().await?;
        let db = test_db.runtime();
        let settings = Settings { secrets_key: Some(new_master_key()), ..Settings::default() };
        let provider = Provider::start().await;
        let helper = Helper::default();
        let desk = Desk { db: db.clone(), master: settings.secrets_key.clone(), provider: provider.clone() };
        let app = router(AiState {
            db: db.clone(),
            settings: Arc::new(settings.clone()),
            sessions: Sessions::new(OneSession),
            desk: Arc::new(desk),
            helper: Arc::new(helper.clone()),
        });
        Some(Self { test_db, db, settings, provider, helper, app })
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
        signed_in: bool,
    ) -> (StatusCode, String) {
        let mut req = Request::builder().method(method).uri(uri).header("host", "localhost:8099");
        if signed_in {
            req = req.header("cookie", "heimdall_session=good").header("x-csrf-token", "csrf");
        }
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn ok(&self, method: &str, uri: &str, body: Option<Value>) -> Value {
        let (status, text) = self.send(method, uri, body, true).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Start a sign-in; the query of the address OpenAI is asked at.
    async fn begin(&self) -> std::collections::HashMap<String, String> {
        let started = self.ok("POST", "/api/ai/plans/chatgpt/sign-in", None).await;
        assert_eq!(started["returns_here"], true);
        let url = url::Url::parse(started["url"].as_str().unwrap()).unwrap();
        assert_eq!(url.host_str(), Some("auth.openai.com"));
        url.query_pairs().into_owned().collect()
    }

    /// OpenAI's answer to the code: tokens named after `name`.
    fn grant(
        &self,
        asked: &std::collections::HashMap<String, String>,
        client_id: &str,
        name: &str,
        change: Value,
    ) {
        let mut claims = json!({
            "iss": "https://auth.openai.com", "aud": [client_id], "sub": "user-1", "email": "op@example.org",
            "nonce": asked["nonce"], "exp": time::OffsetDateTime::now_utc().unix_timestamp() + 600,
        });
        for (k, v) in change.as_object().unwrap() {
            claims[k] = v.clone();
        }
        self.provider.then(200, json!({
            "access_token": format!("access-{name}-0123456789"), "refresh_token": format!("refresh-{name}-0123456789"),
            "id_token": self.provider.id_token(&claims), "expires_in": 3600, "scope": asked["scope"],
        }));
    }

    async fn chatgpt(&self) -> Value {
        self.ok("GET", "/api/ai/plans", None).await["plans"][0].clone()
    }

    async fn expire(&self) {
        self.change_session(|s| s.tokens.as_mut().unwrap().expires_at = 0).await;
    }

    /// The session is sealed: change it by reading it and sealing it again.
    async fn change_session(&self, change: impl FnOnce(&mut chatgpt::Session)) {
        let mut conn = self.db.acquire().await.unwrap();
        let master = self.settings.secrets_key.as_ref();
        let mut session = chatgpt::session(&mut conn, master).await.unwrap().unwrap();
        change(&mut session);
        let vault = heimdall_core::vault::Vault::new(master).unwrap();
        let text = serde_json::to_string(&session).unwrap();
        heimdall_ai::keys::put(&mut conn, &vault, chatgpt::SESSION, &text).await.unwrap();
    }

    fn on_chatgpt(&self) -> PlanProvider {
        let auth = PlanAuth::ChatGpt { db: self.db.clone(), master: self.settings.secrets_key.clone() };
        plan(PlanId::ChatGpt, &self.provider, auth)
    }
}

#[tokio::test]
async fn ai014_chatgpt_signs_in_renews_and_signs_out() {
    let Some(b) = Bench::new().await else { return };
    let asked = b.begin().await;
    assert_eq!(asked["client_id"], "dynamic_agent_client");
    assert_eq!(asked["agent_name_hint"], "Heimdall");
    assert_eq!(asked["redirect_uri"], "http://127.0.0.1:8099/api/ai/plans/chatgpt/callback");
    assert_eq!(b.ok("GET", "/api/ai/plans", None).await["sign_in_waiting"], true);

    // Another state, or none, is turned away and leaves the sign-in waiting. Nothing is contacted.
    for query in ["code=c&client_id=oaiapp_1&state=wrong", "code=c", ""] {
        let (status, _) =
            b.send("GET", &format!("/api/ai/plans/chatgpt/callback?{query}"), None, false).await;
        assert_eq!(status, StatusCode::CONFLICT, "{query}");
    }
    assert!(b.provider.seen().is_empty());

    b.grant(&asked, "oaiapp_1", "one", json!({}));
    let back =
        format!("/api/ai/plans/chatgpt/callback?code=c0de&client_id=oaiapp_1&state={}", asked["state"]);
    let (status, page) = b.send("GET", &back, None, false).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let exchange = &b.provider.seen()[0];
    assert_eq!(
        (exchange.field("client_id"), exchange.field("code"), exchange.field("redirect_uri")),
        ("oaiapp_1".to_owned(), "c0de".to_owned(), asked["redirect_uri"].clone())
    );
    use sha2::Digest;
    let challenge = B64.encode(sha2::Sha256::digest(exchange.field("code_verifier")));
    assert_eq!(challenge, asked["code_challenge"]);
    // The answer counts once.
    assert_eq!(b.send("GET", &back, None, false).await.0, StatusCode::CONFLICT);
    let shown = b.chatgpt().await;
    assert_eq!((&shown["connected"], &shown["account"]), (&json!(true), &json!("op@example.org")));

    // Nothing readable is stored, shown or logged.
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT value::text FROM core.setting UNION ALL SELECT details::text FROM core.audit_log",
    )
    .fetch_all(b.db.pool())
    .await
    .unwrap();
    assert!(rows.iter().all(|(r,)| !r.contains("one-0123456789") && !r.contains("c0de")));

    // A call: the Responses API as plan use wants it.
    b.provider.says(r#"{"who":"Cy"}"#);
    let provider = b.on_chatgpt();
    assert_eq!(who(&provider).await.unwrap(), (json!({"who": "Cy"}), tokens(100, 7)));
    let seen = b.provider.seen();
    assert_eq!(
        (seen[0].path.as_str(), seen[0].auth.as_str()),
        ("/responses", "Bearer access-one-0123456789")
    );
    let body = seen[0].json();
    assert_eq!(
        (&body["store"], &body["stream"], &body["instructions"]),
        (&json!(false), &json!(true), &json!("Be exact."))
    );
    assert_eq!(
        (&body["reasoning"]["effort"], &body["text"]["format"]["name"]),
        (&json!("xhigh"), &json!("Who_is_it"))
    );
    assert!(body.get("max_output_tokens").is_none());

    // A token near its end is renewed once, however many runs ask at the same time.
    b.expire().await;
    b.provider.then(200, json!({"access_token": "access-two-0123456789", "refresh_token": "refresh-two-0123456789", "expires_in": 3600}));
    let (master, server) = (b.settings.secrets_key.as_ref(), b.provider.server());
    let renewals = (0..5).map(|_| chatgpt::fresh_token(&b.db, master, &server, None));
    for token in futures::future::join_all(renewals).await {
        assert_eq!(token.unwrap().expose(), "access-two-0123456789");
    }
    let seen = b.provider.seen();
    assert_eq!((seen.len(), seen[0].field("refresh_token")), (1, "refresh-one-0123456789".to_owned()));

    // A refused token is renewed and the call sent again; a server that is down ends no session.
    b.provider.then(401, json!({"detail": "no"}));
    b.provider.then(503, json!({}));
    assert_eq!(who(&provider).await.unwrap_err().error_class(), "SourceUnavailable");
    assert_eq!(b.chatgpt().await["connected"], true);
    b.provider.seen();

    // An ended grant signs out here, and says so.
    b.expire().await;
    b.provider.then(400, json!({"error": "invalid_grant"}));
    let e = who(&provider).await.unwrap_err();
    assert!(e.error_class() == "NotConfigured" && e.message.contains("sign in again"), "{}", e.message);
    assert_eq!(b.chatgpt().await["connected"], false);
    b.provider.seen();

    // The next sign-in uses the client id from the first, and its address can be pasted.
    let asked = b.begin().await;
    assert_eq!((asked["client_id"].as_str(), asked["login_hint"].as_str()), ("oaiapp_1", "op@example.org"));
    assert!(!asked.contains_key("agent_name_hint"));
    b.grant(&asked, "oaiapp_1", "three", json!({}));
    let address =
        format!("http://127.0.0.1:8099/api/ai/plans/chatgpt/callback?code=x&state={}", asked["state"]);
    b.ok("POST", "/api/ai/plans/chatgpt/finish", Some(json!({"address": address}))).await;
    assert_eq!(b.chatgpt().await["connected"], true);
    b.provider.seen();

    b.provider.then(200, json!({}));
    let out = b.ok("POST", "/api/ai/plans/chatgpt/sign-out", None).await;
    assert_eq!((&out["confirmed"], &out["plans"]["plans"][0]["connected"]), (&json!(true), &json!(false)));
    assert_eq!(b.provider.seen()[0].field("token"), "refresh-three-0123456789");
    b.ok("POST", "/api/ai/plans/chatgpt/sign-out", Some(json!({"forget": true}))).await;
    assert_eq!(b.begin().await["client_id"], "dynamic_agent_client");
    b.test_db.drop().await;
}

/// `urn:uuid:` and a version 4 UUID.
fn is_host_id(id: &str) -> bool {
    let Some(uuid) = id.strip_prefix("urn:uuid:") else { return false };
    let parts: Vec<&str> = uuid.split('-').collect();
    parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12])
        && parts.iter().all(|p| p.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        && parts[2].starts_with('4')
        && parts[3].starts_with(['8', '9', 'a', 'b'])
}

#[tokio::test]
async fn ai014_openai_is_given_a_host_id_it_takes() {
    let Some(b) = Bench::new().await else { return };
    let first = b.begin().await["ext_agent_host_id"].clone();
    assert!(is_host_id(&first), "{first}");
    assert_eq!(b.begin().await["ext_agent_host_id"], first);

    // An id from before, which OpenAI refused, is replaced once and then kept.
    b.change_session(|s| s.host_id = "AAECAwQFBgcICQoLDA0ODw".to_owned()).await;
    let second = b.begin().await["ext_agent_host_id"].clone();
    assert!(is_host_id(&second) && second != first, "{second}");
    assert_eq!(b.begin().await["ext_agent_host_id"], second);

    // One that a client is registered under is never changed.
    b.change_session(|s| {
        s.host_id = "registered".to_owned();
        s.client_id = Some("oaiapp_1".to_owned());
    })
    .await;
    assert_eq!(b.begin().await["ext_agent_host_id"], "registered");
    b.test_db.drop().await;
}

#[tokio::test]
async fn ai014_a_sign_in_that_doesnt_check_out_connects_nothing() {
    let Some(b) = Bench::new().await else { return };
    let wrong = [
        json!({"nonce": "another"}),
        json!({"aud": "someone-else"}),
        json!({"iss": "https://auth.example.org"}),
        json!({"exp": 1}),
    ];
    for change in wrong {
        let asked = b.begin().await;
        b.grant(&asked, "oaiapp_1", "bad", change.clone());
        let back =
            format!("/api/ai/plans/chatgpt/callback?code=c&client_id=oaiapp_1&state={}", asked["state"]);
        let (status, page) = b.send("GET", &back, None, false).await;
        assert!(status == StatusCode::CONFLICT && page.contains("check out"), "{change}: {page}");
        assert_eq!(b.chatgpt().await["connected"], false, "{change}");
    }
    // A token signed with another key.
    let asked = b.begin().await;
    let forger = Provider::start().await;
    let claims = json!({"iss": "https://auth.openai.com", "aud": "oaiapp_1", "sub": "u", "nonce": asked["nonce"], "exp": 9_999_999_999_i64});
    b.provider
        .then(200, json!({"access_token": "a", "refresh_token": "r", "id_token": forger.id_token(&claims)}));
    let back = format!("/api/ai/plans/chatgpt/callback?code=c&client_id=oaiapp_1&state={}", asked["state"]);
    assert_eq!(b.send("GET", &back, None, false).await.0, StatusCode::CONFLICT);
    // Signed in, but without leave to use the plan.
    let mut asked = b.begin().await;
    asked.insert("scope".to_owned(), "openid email".to_owned());
    b.grant(&asked, "oaiapp_1", "bare", json!({}));
    let back = format!("/api/ai/plans/chatgpt/callback?code=c&client_id=oaiapp_1&state={}", asked["state"]);
    let (_, page) = b.send("GET", &back, None, false).await;
    assert!(page.contains("without allowing"), "{page}");
    assert_eq!(b.chatgpt().await["connected"], false);
    b.test_db.drop().await;
}

#[tokio::test]
async fn ai014_chatgpt_failures_inside_the_stream() {
    let Some(b) = Bench::new().await else { return };
    let asked = b.begin().await;
    b.grant(&asked, "oaiapp_1", "one", json!({}));
    let back = format!("/api/ai/plans/chatgpt/callback?code=c&client_id=oaiapp_1&state={}", asked["state"]);
    b.send("GET", &back, None, false).await;
    b.provider.seen();
    let p = &b.provider;
    let failed = |code: &str| json!({"type": "response.failed", "response": {"error": {"code": code, "message": "m"}}});
    let used = json!({"input_tokens": 3, "output_tokens": 2});
    let cases = [
        (vec![failed("subscription_sharing_usage_limit_exceeded")], 1, "Blocked"),
        (vec![failed("subscription_sharing_usage_unavailable")], 3, "SourceUnavailable"),
        (vec![failed("subscription_sharing_unsupported_capability")], 1, "InvalidInput"),
        (vec![json!({"type": "response.incomplete", "response": {"usage": used}})], 1, "ParseError"),
        (
            vec![
                json!({"type": "response.refusal.done"}),
                json!({"type": "response.completed", "response": {"usage": used}}),
            ],
            1,
            "ModelRefused",
        ),
        (
            vec![json!({"type": "response.output_text.delta", "delta": "{\"who\":\"cut\"}"})],
            3,
            "SourceUnavailable",
        ),
    ];
    for (events, calls, class) in cases {
        for _ in 0..calls {
            p.stream(&events);
        }
        let e = who(&b.on_chatgpt()).await.unwrap_err();
        assert_eq!((e.error_class(), p.seen().len()), (class, calls), "{events:?}");
    }
    b.test_db.drop().await;
}

// --- Settings and the choice ----------------------------------------------------------------------

#[tokio::test]
async fn ai014_a_plan_is_chosen_in_place_of_the_claude_api_and_never_falls_back() {
    let Some(mut b) = Bench::new().await else { return };
    let key = |accept: bool| Some(json!({"api_key": KEY, "accept_risk": accept}));
    // The provider's words come first where it doesn't clearly allow this.
    for plan in ["opencode", "glm"] {
        let (status, text) = b.send("PUT", &format!("/api/ai/plans/{plan}/key"), key(false), true).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    }
    let choose = Some(json!({"plan": "glm", "model": "glm-5.4", "vision": false}));
    assert_eq!(b.send("PUT", "/api/ai/plan-choice", choose.clone(), true).await.0, StatusCode::CONFLICT);
    let out = b.ok("PUT", "/api/ai/plans/glm/key", key(true)).await;
    assert!(!out.to_string().contains(KEY));
    let glm = out["plans"].as_array().unwrap().iter().find(|p| p["id"] == "glm").unwrap();
    assert_eq!(
        (&glm["connected"], &glm["key_hint"], &glm["standing"]),
        (&json!(true), &json!("WXYZ"), &json!("ruled_out"))
    );
    let out = b.ok("PUT", "/api/ai/plan-choice", choose).await;
    assert_eq!(out["choice"], json!({"plan": "glm", "model": "glm-5.4", "vision": false, "hears": false}));
    for (path, status) in [("nope", StatusCode::NOT_FOUND), ("chatgpt", StatusCode::CONFLICT)] {
        assert_eq!(b.send("PUT", &format!("/api/ai/plans/{path}/key"), key(true), true).await.0, status);
    }
    for path in ["/api/ai/plans", "/api/ai/plans/glm/models"] {
        assert_eq!(b.send("GET", path, None, false).await.0, StatusCode::UNAUTHORIZED);
    }

    // The workers run on it, also with a Claude key at hand.
    b.settings.ai.anthropic_api_key = Some(Secret::new("sk-ant-environment-key"));
    let load = async |s: &Settings| load_providers(&b.db, s, NO_ENV, &HelperAccess::none()).await.unwrap();
    let hosted = load(&b.settings).await.for_policy("hosted").unwrap();
    assert_eq!((hosted.name().as_str(), hosted.model(), hosted.hosted()), ("glm", "glm-5.4", true));
    let glm = hosted.as_any().downcast_ref::<PlanProvider>().unwrap();
    assert!(glm.secrets().contains(KEY) && glm.secrets().contains("sk-ant-environment-key"));
    // The plan stands in for the hosted model only: a local case waits for a local model, or uses it.
    for policy in ["local_only", "disabled"] {
        assert!(load(&b.settings).await.for_policy(policy).is_err(), "{policy}");
    }
    let mut local = b.settings.clone();
    local.ai.ollama_url = Some("http://127.0.0.1:9".to_owned());
    assert_eq!(load(&local).await.for_policy("local_only").unwrap().name().as_str(), "ollama");
    // A plan that can't be used stops AI runs rather than sending the case to Anthropic.
    let other = Settings { secrets_key: Some(new_master_key()), ..b.settings.clone() };
    assert!(load(&other).await.for_policy("hosted").is_err());
    b.ok("DELETE", "/api/ai/plans/glm/key", None).await;
    let e = load(&b.settings).await.for_policy("hosted").unwrap_err();
    assert!(e.message.contains("GLM Coding Plan has no key"), "{}", e.message);
    sqlx::query("UPDATE core.setting SET value = '{\"plan\": \"later\"}' WHERE key = 'ai.plan'")
        .execute(b.db.pool())
        .await
        .unwrap();
    assert!(load(&b.settings).await.for_policy("hosted").is_err());
    assert!(b.ok("GET", "/api/ai/plans", None).await["choice_problem"].is_string());
    b.ok("DELETE", "/api/ai/plan-choice", None).await;
    assert_eq!(load(&b.settings).await.for_policy("hosted").unwrap().name().as_str(), "anthropic");

    let log: Vec<(String,)> =
        sqlx::query_as("SELECT action FROM core.audit_log ORDER BY id").fetch_all(b.db.pool()).await.unwrap();
    let log: Vec<&str> = log.iter().map(|(a,)| a.as_str()).collect();
    assert_eq!(
        log,
        [
            "settings.ai_plan_key_set",
            "settings.ai_plan_chosen",
            "settings.ai_plan_key_clear",
            "settings.ai_plan_unchosen"
        ]
    );
    b.test_db.drop().await;
}

#[tokio::test]
async fn ai011_a_plan_counts_against_the_token_caps_and_costs_nothing() {
    let Some(b) = Bench::new().await else { return };
    sqlx::query("INSERT INTO core.\"case\" (id, title) VALUES ('c1', 'Case')")
        .execute(b.test_db.owner().pool())
        .await
        .unwrap();
    let mut ai = b.settings.ai.clone();
    // No price for the model: with a dollar cap, that would refuse a Claude call.
    ai.cap_day_usd = Some(0.01);
    ai.cap_day_tokens = Some(1000);
    let call = |provider: &str| Call {
        case_id: Some("c1".to_owned()),
        job_id: None,
        run_id: None,
        question_id: None,
        adapter: "ai_extract".to_owned(),
        provider: provider.to_owned(),
        model: "gpt-6.2-sol".to_owned(),
        hosted: true,
    };
    let mut conn = b.db.begin().await.unwrap();
    assert!(matches!(
        ledger::reserve(&mut conn, &ai, &call("anthropic"), &prompt()).await,
        Err(LedgerError::SpendCapReached(_))
    ));
    let row = ledger::reserve(&mut conn, &ai, &call("chatgpt"), &prompt()).await.unwrap();
    ledger::settle(&mut conn, &ai, row, Some("gpt-6.2-sol-1201"), Some(&tokens(990, 9))).await.unwrap();
    let totals = ledger::totals(&mut conn, None, None, None).await.unwrap();
    assert_eq!((totals.hosted_tokens, totals.cost_micros, totals.unpriced_calls), (999, 0, 0));
    assert!(matches!(
        ledger::reserve(&mut conn, &ai, &call("chatgpt"), &prompt()).await,
        Err(LedgerError::SpendCapReached(_))
    ));
    drop(conn);
    b.test_db.drop().await;
}

#[tokio::test]
async fn ai017_an_api_billed_by_the_token_keeps_to_the_dollar_caps() {
    let Some(b) = Bench::new().await else { return };
    let out = b.ok("PUT", "/api/ai/plans/openrouter/key", Some(json!({"api_key": KEY}))).await;
    let row = out["plans"].as_array().unwrap().iter().find(|p| p["id"] == "openrouter").unwrap();
    assert_eq!((&row["connected"], &row["billing"]), (&json!(true), &json!("per_token")));
    assert!(!out.to_string().contains(KEY));

    // The price that comes with the choice joins the table, and the caps are about the chosen model.
    let choose =
        |price: Value| Some(json!({"plan": "openrouter", "model": "a/b", "vision": true, "price": price}));
    let (status, text) =
        b.send("PUT", "/api/ai/plan-choice", choose(json!({"input": -1, "output": 2})), true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    b.ok("PUT", "/api/ai/plan-choice", choose(Value::Null)).await;
    let usage = b.ok("GET", "/api/ai/usage", None).await;
    assert_eq!((&usage["hosted_model"], &usage["hosted_model_priced"]), (&json!("a/b"), &json!(false)));
    let cap = |prices: Value| Some(json!({"day_usd": 1.0, "prices": prices}));
    assert_eq!(
        b.send("PUT", "/api/ai/spend-limits", cap(json!({})), true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    b.ok("PUT", "/api/ai/plan-choice", choose(json!({"input": 1.0, "output": 2.0}))).await;
    let usage = b.ok("GET", "/api/ai/usage", None).await;
    assert_eq!(usage["limits"]["prices"], json!({"a/b": {"input": 1.0, "output": 2.0}}));
    b.ok("PUT", "/api/ai/spend-limits", cap(usage["limits"]["prices"].clone())).await;

    // The provider's own bill goes before the table's; without one the table counts.
    let ai = &b.settings.ai;
    let call = |model: &str| Call {
        case_id: None,
        job_id: None,
        run_id: None,
        question_id: None,
        adapter: "ai_extract".to_owned(),
        provider: "openrouter".to_owned(),
        model: model.to_owned(),
        hosted: true,
    };
    let mut conn = b.db.begin().await.unwrap();
    assert!(matches!(
        ledger::reserve(&mut conn, ai, &call("c/unpriced"), &prompt()).await,
        Err(LedgerError::SpendCapReached(_))
    ));
    // A model whose id only starts like one with a price can cost many times as much.
    assert!(matches!(
        ledger::reserve(&mut conn, ai, &call("a/b-pro"), &prompt()).await,
        Err(LedgerError::SpendCapReached(_))
    ));
    let row = ledger::reserve(&mut conn, ai, &call("a/b"), &prompt()).await.unwrap();
    ledger::settle(&mut conn, ai, row, Some("a/b-1201"), Some(&tokens(1000, 500))).await.unwrap();
    assert_eq!(ledger::totals(&mut conn, None, None, None).await.unwrap().cost_micros, 2000);
    let row = ledger::reserve(&mut conn, ai, &call("a/b"), &prompt()).await.unwrap();
    let charged = Usage { cost_micros: Some(998_000), ..tokens(10, 10) };
    ledger::settle(&mut conn, ai, row, Some("a/b"), Some(&charged)).await.unwrap();
    assert_eq!(ledger::totals(&mut conn, None, None, None).await.unwrap().cost_micros, 1_000_000);
    assert!(matches!(
        ledger::reserve(&mut conn, ai, &call("a/b"), &prompt()).await,
        Err(LedgerError::SpendCapReached(_))
    ));
    drop(conn);
    b.ok("PUT", "/api/ai/plan-choice", Some(json!({"plan": "openrouter", "model": "a/b-pro"}))).await;
    let usage = b.ok("GET", "/api/ai/usage", None).await;
    assert_eq!(usage["hosted_model_priced"], json!(false));
    assert!(usage["blocked"].as_str().unwrap().contains("no price for a/b-pro"), "{usage}");
    let (status, _) =
        b.send("PUT", "/api/ai/spend-limits", cap(usage["limits"]["prices"].clone()), true).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    b.test_db.drop().await;
}

#[tokio::test]
async fn ai017_a_full_price_table_takes_no_more_and_stays_readable() {
    let Some(b) = Bench::new().await else { return };
    b.ok("PUT", "/api/ai/plans/mistral/key", Some(json!({"api_key": KEY}))).await;
    let prices: Value = (0..50)
        .map(|i| (format!("m{i:02}x"), json!({"input": 1, "output": 1})))
        .collect::<serde_json::Map<_, _>>()
        .into();
    b.ok("PUT", "/api/ai/spend-limits", Some(json!({"prices": prices}))).await;
    let choose =
        |model: &str| Some(json!({"plan": "mistral", "model": model, "price": {"input": 2, "output": 2}}));
    let (status, text) = b.send("PUT", "/api/ai/plan-choice", choose("new"), true).await;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && text.contains("full"), "{text}");
    assert_eq!(b.ok("GET", "/api/ai/plans", None).await["choice"], Value::Null);
    b.ok("PUT", "/api/ai/plan-choice", choose("m07x")).await;
    let usage = b.ok("GET", "/api/ai/usage", None).await;
    assert_eq!(usage["limits"]["prices"]["m07x"]["input"], json!(2.0));
    b.test_db.drop().await;
}
