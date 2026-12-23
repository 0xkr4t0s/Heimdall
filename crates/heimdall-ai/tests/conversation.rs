#![allow(clippy::unwrap_used)]
//! Conversations with tools (AI-012): what Claude is sent turn after turn, against a stand-in API on
//! loopback that streams scripted replies; every way a turn can end; the ledger and the caps on a real
//! database; and the scripted provider that agent runtimes are tested with.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, StatusCode};
use heimdall_ai::claude::{ClaudeConfig, ClaudeProvider, TURN_MAX_TOKENS};
use heimdall_ai::conversation::{Conversation, Message, Opening, Part, Tool, ToolResult};
use heimdall_ai::guard::Secrets;
use heimdall_ai::ollama::OllamaProvider;
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::reply::{Outcome, Turn, TurnEvent, TurnOptions, Unfinished};
use heimdall_ai::testing::{FakeProvider, ScriptedTurn};
use heimdall_ai::turn::{Caller, TurnError, take_turn};
use heimdall_ai::{AiError, LlmProvider, Usage};
use heimdall_core::config::{Effort, Settings};
use heimdall_core::secret::Secret;
use heimdall_egress::ResolvedRoute;
use heimdall_imaging::{ImageLimits, ImagePart, prepare_image};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

// --- the stand-in API ---

enum Reply {
    /// Streamed, a few bytes at a time.
    Stream(String),
    Status(u16),
}

#[derive(Clone)]
struct Sent {
    text: String,
    beta: Option<String>,
}

impl Sent {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap()
    }

    fn messages(&self) -> Vec<Value> {
        self.json()["messages"].as_array().unwrap().clone()
    }
}

struct Api {
    base: String,
    sent: Arc<Mutex<Vec<Sent>>>,
}

impl Api {
    async fn answering(replies: Vec<Reply>) -> Self {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let left = Arc::new(Mutex::new(VecDeque::from(replies)));
        let kept = sent.clone();
        let app = axum::Router::new().fallback(move |headers: HeaderMap, body: Bytes| {
            let beta = headers.get("anthropic-beta").map(|b| b.to_str().unwrap().to_owned());
            kept.lock().unwrap().push(Sent { text: String::from_utf8(body.to_vec()).unwrap(), beta });
            let next = left.lock().unwrap().pop_front();
            async move {
                match next {
                    Some(Reply::Stream(text)) => {
                        let parts: Vec<Result<Bytes, std::io::Error>> =
                            text.as_bytes().chunks(7).map(|c| Ok(Bytes::copy_from_slice(c))).collect();
                        (StatusCode::OK, Body::from_stream(futures::stream::iter(parts)))
                    }
                    Some(Reply::Status(status)) => (StatusCode::from_u16(status).unwrap(), Body::from("{}")),
                    None => (StatusCode::BAD_REQUEST, Body::from("{}")),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { base, sent }
    }

    fn claude(&self) -> ClaudeProvider {
        self.claude_with(|_| {})
    }

    fn claude_with(&self, change: impl FnOnce(&mut ClaudeConfig)) -> ClaudeProvider {
        let mut config = ClaudeConfig {
            api_key: Secret::new("sk-ant-test"),
            model: "claude-opus-5-6".to_owned(),
            route: ResolvedRoute::new("direct", None),
            secrets: Secrets::from(["hunter2-secret".to_owned(), "quote\"d-secret".to_owned()]),
            effort: Effort::High,
            max_tokens: 16000,
            timeout: Duration::from_secs(5),
            refusal_fallback: true,
        };
        change(&mut config);
        ClaudeProvider::new(config).unwrap().with_base_url(&self.base).without_retry_delays()
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }
}

fn event(data: &str) -> String {
    let kind: Value = serde_json::from_str(data).unwrap();
    format!("event: {}\ndata: {data}\n\n", kind["type"].as_str().unwrap())
}

fn start(usage: &Value) -> String {
    let message = json!({"id": "msg_1", "type": "message", "role": "assistant", "content": [],
                         "model": "claude-opus-5-6", "stop_reason": null, "usage": usage});
    event(&json!({"type": "message_start", "message": message}).to_string())
}

/// The events of block `i`, its text in two deltas. `block` is JSON text, whose field order counts.
fn block(i: usize, block: &str) -> String {
    let value: Value = serde_json::from_str(block).unwrap();
    let delta =
        |delta: Value| event(&json!({"type": "content_block_delta", "index": i, "delta": delta}).to_string());
    let halves = |text: &str| {
        let chars: Vec<char> = text.chars().collect();
        let (a, b) = chars.split_at(chars.len() / 2);
        [a.iter().collect::<String>(), b.iter().collect()]
    };
    let mut opened = block.to_owned();
    let mut deltas = String::new();
    let mut grown = |field: &str, kind: &str| {
        let text = value[field].as_str().unwrap();
        opened = opened.replacen(&format!("\"{field}\":{}", json!(text)), &format!("\"{field}\":\"\""), 1);
        for half in halves(text) {
            deltas += &delta(json!({"type": kind, field: half}));
        }
    };
    match value["type"].as_str().unwrap() {
        "text" => grown("text", "text_delta"),
        "thinking" => {
            grown("thinking", "thinking_delta");
            grown("signature", "signature_delta");
        }
        "tool_use" => {
            let (before, input) = block.split_once("\"input\":").unwrap();
            let input = &input[..input.len() - 1];
            opened = format!("{before}\"input\":{{}}}}");
            for half in halves(input) {
                deltas += &delta(json!({"type": "input_json_delta", "partial_json": half}));
            }
        }
        _ => {}
    }
    let opened = event(&format!(r#"{{"type":"content_block_start","index":{i},"content_block":{opened}}}"#));
    opened + &deltas + &event(&json!({"type": "content_block_stop", "index": i}).to_string())
}

fn stop(reason: &str, usage: &Value) -> String {
    let delta = json!({"stop_reason": reason, "stop_details": null});
    event(&json!({"type": "message_delta", "delta": delta, "usage": usage}).to_string())
        + &event(r#"{"type":"message_stop"}"#)
}

/// A whole streamed reply that cost 100 tokens in and 40 out.
fn reply(reason: &str, blocks: &[&str]) -> Reply {
    let blocks: String = blocks.iter().enumerate().map(|(i, b)| block(i, b)).collect();
    let ping = event(r#"{"type":"ping"}"#) + &event(r#"{"type":"an_event_from_the_future","index":9}"#);
    let started = start(&json!({"input_tokens": 100, "output_tokens": 1}));
    Reply::Stream(started + &ping + &blocks + &stop(reason, &json!({"output_tokens": 40})))
}

// --- what is said ---

const THINKING: &str = r#"{"type":"thinking","thinking":"Weigh \"the\" sign → é.","signature":"c2ln+/=="}"#;
const LOOK: &str =
    r#"{"type":"tool_use","id":"toolu_1","name":"look","input":{"zoom": 2.50, "at":"left  \u00e9"}}"#;
const SEARCH: &str = r#"{"type":"tool_use","id":"toolu_2","name":"search","input":{"q":"red sign"}}"#;
const DONE: &str = r#"{"type":"text","text":"It is Oslo."}"#;

fn tool(name: &str) -> Tool {
    Tool {
        name: name.to_owned(),
        description: format!("Use {name}."),
        input_schema: json!({"type": "object", "properties": {"q": {"type": "string", "maxLength": 9}},
                             "required": ["q"]}),
    }
}

fn opened() -> Conversation {
    let prompt = RenderedPrompt::new("test.v1", "Be brief.", "Where is this?").with_images(vec![picture()]);
    Conversation::new(&prompt, &[tool("search"), tool("look")]).unwrap()
}

fn picture() -> ImagePart {
    use base64::Engine;
    let data: Value = serde_json::from_str(include_str!("fixtures/claude.json")).unwrap();
    let png = base64::engine::general_purpose::STANDARD.decode(data["png"]["rgb"].as_str().unwrap()).unwrap();
    prepare_image(&png, "subject", ImageLimits::default()).unwrap()
}

fn text(text: &str) -> Vec<Part> {
    vec![Part::text(text)]
}

fn counted(usage: Usage) -> (i64, i64) {
    (usage.input_tokens.unwrap(), usage.output_tokens.unwrap())
}

async fn turn(claude: &ClaudeProvider, conversation: &mut Conversation) -> Result<Turn, AiError> {
    claude.converse(conversation, TurnOptions::default()).await
}

/// The value without its cache breakpoints, and how many it had.
fn unmarked(value: &Value) -> (Value, usize) {
    match value {
        Value::Array(items) => {
            let (items, marks): (Vec<_>, Vec<_>) = items.iter().map(unmarked).unzip();
            (Value::Array(items), marks.iter().sum())
        }
        Value::Object(fields) => {
            let mut marks = 0;
            let mut kept = serde_json::Map::new();
            for (name, field) in fields {
                if name == "cache_control" {
                    assert_eq!(field, &json!({"type": "ephemeral", "ttl": "1h"}));
                    marks += 1;
                    continue;
                }
                let (field, inside) = unmarked(field);
                marks += inside;
                kept.insert(name.clone(), field);
            }
            (Value::Object(kept), marks)
        }
        other => (other.clone(), 0),
    }
}

// --- Claude ---

#[tokio::test]
async fn ai012_claude_holds_one_conversation_through_its_tool_calls() {
    let api = Api::answering(vec![
        reply("tool_use", &[THINKING, LOOK, SEARCH]),
        reply("tool_use", &[r#"{"type":"tool_use","id":"toolu_3","name":"search","input":{"q":"x"}}"#]),
        reply("end_turn", &[DONE]),
        reply("end_turn", &[DONE]),
    ])
    .await;
    let claude = api.claude();
    let mut conversation = opened();

    let heard = Mutex::new(Vec::new());
    let on_event = |e: TurnEvent<'_>| heard.lock().unwrap().push(format!("{e:?}"));
    let options = TurnOptions { max_tokens: None, on_event: Some(&on_event) };
    let first = claude.converse(&mut conversation, options).await.unwrap();
    let Outcome::Calls(calls) = &first.outcome else { panic!("{first:?}") };
    let made: Vec<_> = calls.iter().map(|c| (c.id.as_str(), c.name.as_str(), c.input.clone())).collect();
    assert_eq!(
        made,
        [
            ("toolu_1", "look", json!({"zoom": 2.5, "at": "left  é"})),
            ("toolu_2", "search", json!({"q": "red sign"}))
        ]
    );
    assert_eq!(first.thinking, ["Weigh \"the\" sign → é."]);
    assert_eq!((counted(first.usage), first.prompt_tokens), ((100, 40), Some(100)));
    assert_eq!(
        (first.provenance.model.as_str(), first.provenance.prompt.as_str()),
        ("claude-opus-5-6", "test.v1")
    );
    assert_eq!(heard.lock().unwrap().len(), 4, "two halves of the thinking, two calls");
    assert_eq!(&conversation.pending_calls(), calls);

    // Results in any order, with a picture, one that failed, and a note after them.
    let results = [
        ToolResult::error("toolu_2", "the search engine is down"),
        ToolResult::new("toolu_1", vec![Part::text("a sign"), Part::Image(picture())]),
    ];
    conversation.answer(&results, &text("Two tries left.")).unwrap();
    turn(&claude, &mut conversation).await.unwrap();
    conversation.answer(&[ToolResult::new("toolu_3", Vec::new())], &[]).unwrap();
    let last = turn(&claude, &mut conversation).await.unwrap();
    assert_eq!((&last.outcome, last.text.as_str()), (&Outcome::Done, "It is Oslo."));
    assert!(!conversation.awaits_model());
    conversation.say(&text("Are you sure?")).unwrap();
    turn(&claude, &mut conversation).await.unwrap();

    let sent = api.sent();
    let body = sent[0].json();
    assert_eq!(body["max_tokens"], TURN_MAX_TOKENS);
    assert_eq!(body["stream"], true);
    assert_eq!(body["thinking"], json!({"type": "adaptive", "display": "summarized"}));
    assert_eq!(body["output_config"], json!({"effort": "high"}));
    assert!(body.get("tool_choice").is_none(), "Claude 5.5 and later refuse a forced one");
    let tools = body["tools"].as_array().unwrap();
    assert_eq!((tools[0]["name"].as_str(), tools[0]["strict"].as_bool()), (Some("search"), Some(true)));
    assert_eq!(tools[0]["input_schema"]["additionalProperties"], false);
    assert!(tools[0]["input_schema"]["properties"]["q"].get("maxLength").is_none());

    // The model's blocks go back byte for byte.
    for block in [THINKING, LOOK, SEARCH] {
        assert!(sent[1].text.contains(block), "{block}");
    }
    let answer = &sent[1].messages()[2]["content"];
    assert_eq!(answer[0]["tool_use_id"], "toolu_1");
    let kinds: Vec<_> = answer[0]["content"].as_array().unwrap().iter().map(|b| b["type"].clone()).collect();
    assert_eq!(kinds, ["text", "text", "image"]);
    assert_eq!((&answer[1]["is_error"], &answer[0].get("is_error")), (&json!(true), &None));
    assert_eq!(answer[2]["text"], "Two tries left.");

    // Every request is the one before it with more at the end, but for the breakpoints, which move.
    for pair in sent.windows(2) {
        let ((before, _), (after, marks)) = (unmarked(&pair[0].json()), unmarked(&pair[1].json()));
        assert_eq!(marks, 3, "the system prompt and the last two messages to the model");
        for field in ["system", "tools", "model", "thinking", "output_config"] {
            assert_eq!(before[field], after[field]);
        }
        let (before, after) = (before["messages"].as_array().unwrap(), after["messages"].as_array().unwrap());
        assert_eq!(after.len(), before.len() + 2);
        assert_eq!(before[..], after[..before.len()]);
    }
    let messages = sent[2].messages();
    let marked: Vec<bool> = messages.iter().map(|m| unmarked(m).1 > 0).collect();
    assert_eq!(marked, [false, false, true, false, true]);
}

#[tokio::test]
async fn ai012_a_tool_with_fields_the_caller_names_keeps_them() {
    let tags =
        json!({"type": "object", "additionalProperties": {"type": "string"}, "description": "OSM tags"});
    let open = json!({"type": "object", "properties": {"where": {"anyOf": [tags, {"type": "null"}]}},
        "required": ["where"], "additionalProperties": false});
    let bare = json!({"type": "object", "properties": {"polygon": {"anyOf": [{"type": "object"}, {"type": "null"}]}},
        "required": ["polygon"], "additionalProperties": false});
    let empty = json!({"type": "object", "properties": {}, "required": []});
    let closed = json!({"type": "object", "properties": {"q": {"type": "string", "maxLength": 5}},
        "required": ["q"], "additionalProperties": false});
    let tool = |name: &str, input_schema: &Value| Tool {
        name: name.to_owned(),
        description: String::new(),
        input_schema: input_schema.clone(),
    };
    let prompt = RenderedPrompt::new("test.v1", "", "Find it.");
    let tools =
        [tool("features", &open), tool("search", &closed), tool("fires", &bare), tool("frames", &empty)];
    let mut conversation = Conversation::new(&prompt, &tools).unwrap();
    let api = Api::answering(vec![reply("end_turn", &[DONE])]).await;
    turn(&api.claude(), &mut conversation).await.unwrap();
    let body = api.sent()[0].json();
    // Strict output would close the tags, and then only `{}` fits them.
    assert_eq!((&body["tools"][0]["input_schema"], body["tools"][0].get("strict")), (&open, None));
    assert_eq!(body["tools"][1]["strict"], true);
    assert_eq!((&body["tools"][2]["input_schema"], body["tools"][2].get("strict")), (&bare, None));
    assert_eq!(body["tools"][3]["strict"], true);
}

#[tokio::test]
async fn ai012_each_way_a_turn_can_end() {
    for (reason, why, class) in [
        ("max_tokens", Unfinished::CutOff, "ParseError"),
        ("model_context_window_exceeded", Unfinished::ContextFull, "ParseError"),
        ("refusal", Unfinished::Refused, "ModelRefused"),
    ] {
        let api = Api::answering(vec![reply(reason, &[THINKING, SEARCH])]).await;
        let mut conversation = opened();
        let before = conversation.clone();
        let ended = turn(&api.claude(), &mut conversation).await.unwrap();
        let Outcome::Unfinished { why: got, error } = &ended.outcome else { panic!("{ended:?}") };
        assert_eq!((*got, error.error_class()), (why, class), "{reason}");
        assert_eq!(counted(ended.usage), (100, 40), "it is billed all the same");
        assert_eq!(conversation, before, "{reason}: thrown away, and its call isn't run");
    }

    // Where the output didn't come to match a schema it is asked for once more, and both are billed.
    let failed = || reply("schema_enforcement_failed", &[SEARCH]);
    let api = Api::answering(vec![failed(), reply("end_turn", &[DONE])]).await;
    let mut conversation = opened();
    let ended = turn(&api.claude(), &mut conversation).await.unwrap();
    assert_eq!((ended.outcome, ended.usage.output_tokens), (Outcome::Done, Some(80)));
    let sent = api.sent();
    assert_eq!((sent.len(), &sent[0].text), (2, &sent[1].text));

    let api = Api::answering(vec![failed(), failed()]).await;
    let mut conversation = opened();
    let ended = turn(&api.claude(), &mut conversation).await.unwrap();
    assert!(matches!(ended.outcome, Outcome::Unfinished { why: Unfinished::SchemaFailed, .. }));
    assert_eq!((counted(ended.usage), conversation.messages().len()), ((200, 80), 1));

    // A pause goes back as it is.
    let api = Api::answering(vec![reply("pause_turn", &[THINKING]), reply("end_turn", &[DONE])]).await;
    let mut conversation = opened();
    assert_eq!(turn(&api.claude(), &mut conversation).await.unwrap().outcome, Outcome::Paused);
    assert!(conversation.awaits_model());
    assert_eq!(turn(&api.claude(), &mut conversation).await.unwrap().outcome, Outcome::Done);
    assert!(api.sent()[1].text.contains(THINKING));

    // A turn that said nothing is no message; what is said next follows the last one.
    let blank = r#"{"type":"text","text":" \n"}"#;
    let api = Api::answering(vec![reply("end_turn", &[THINKING, blank]), reply("end_turn", &[DONE])]).await;
    let mut conversation = opened();
    let ended = turn(&api.claude(), &mut conversation).await.unwrap();
    assert_eq!((ended.outcome, conversation.messages().len()), (Outcome::Done, 1));
    conversation.say(&text("Go on.")).unwrap();
    assert_eq!(turn(&api.claude(), &mut conversation).await.unwrap().text, "It is Oslo.");

    // A reason nobody knows, and calls under a reason that says there are none: nothing is run.
    for (reason, blocks) in
        [("a_new_reason", vec![DONE]), ("end_turn", vec![SEARCH]), ("tool_use", vec![DONE])]
    {
        let api = Api::answering(vec![reply(reason, &blocks)]).await;
        let mut conversation = opened();
        let err = turn(&api.claude(), &mut conversation).await.unwrap_err();
        assert_eq!((err.error_class(), counted(err.usage.unwrap())), ("ParseError", (100, 40)), "{reason}");
        assert_eq!(conversation, opened());
    }
}

#[tokio::test]
async fn ai012_a_stream_that_breaks_off_is_asked_for_again() {
    let begun = || start(&json!({"input_tokens": 100, "output_tokens": 1})) + &block(0, DONE); // 11 characters
    let overloaded =
        || begun() + &event(r#"{"type":"error","error":{"type":"overloaded_error","message":"m"}}"#);

    // An error event and a connection that ends early; what had been written was billed.
    let api =
        Api::answering(vec![Reply::Stream(overloaded()), Reply::Stream(begun()), reply("end_turn", &[DONE])])
            .await;
    let restarts = Mutex::new(0);
    let on_event = |e: TurnEvent<'_>| *restarts.lock().unwrap() += i32::from(e == TurnEvent::Restarted);
    let options = TurnOptions { max_tokens: Some(9000), on_event: Some(&on_event) };
    let mut conversation = opened();
    let ended = api.claude().converse(&mut conversation, options).await.unwrap();
    assert_eq!(counted(ended.usage), (300, 4 + 4 + 40));
    assert_eq!((*restarts.lock().unwrap(), conversation.messages().len()), (2, 2));
    let sent = api.sent();
    assert!(sent.iter().all(|s| s.text == sent[0].text) && sent[0].json()["max_tokens"] == 9000);

    // Three times is the end of it, and the error says what was spent.
    let api = Api::answering((0..4).map(|_| Reply::Stream(overloaded())).collect()).await;
    let mut conversation = opened();
    let err = turn(&api.claude(), &mut conversation).await.unwrap_err();
    assert_eq!((counted(err.usage.unwrap()), api.sent().len()), ((300, 12), 3));
    assert_eq!(conversation, opened());

    // A refusal before the stream begins costs nothing; a server error is tried again.
    let api = Api::answering(vec![Reply::Status(529), Reply::Status(400)]).await;
    let err = turn(&api.claude(), &mut opened()).await.unwrap_err();
    assert_eq!((err.error_class(), err.usage, api.sent().len()), ("InvalidInput", None, 2));

    // An error that asking again can't mend, and a stream that makes no sense.
    let denied = begun() + &event(r#"{"type":"error","error":{"type":"invalid_request_error"}}"#);
    for stream in [denied, begun() + &block(5, DONE)] {
        let api = Api::answering(vec![Reply::Stream(stream), reply("end_turn", &[DONE])]).await;
        let err = turn(&api.claude(), &mut opened()).await.unwrap_err();
        assert_eq!((counted(err.usage.unwrap()), api.sent().len()), ((100, 4), 1));
    }
}

#[tokio::test]
async fn ai012_a_turn_another_model_took_over() {
    let first_call = SEARCH;
    let said = r#"{"type":"text","text":"Let me see. "}"#;
    let switch = r#"{"type":"fallback","from":{"model":"claude-opus-5-6"},"to":{"model":"claude-opus-5"}}"#;
    let call = r#"{"type":"tool_use","id":"toolu_9","name":"search","input":{"q":"oslo"}}"#;
    let blocks: String =
        [THINKING, said, first_call, switch, call].iter().enumerate().map(|(i, b)| block(i, b)).collect();
    let usage = json!({"input_tokens": 100, "output_tokens": 40, "cache_read_input_tokens": 1000, "iterations": [
        {"type": "message", "model": "claude-opus-5-6", "input_tokens": 0, "output_tokens": 7,
         "cache_read_input_tokens": 1000},
        {"type": "message", "model": "claude-opus-5-5", "input_tokens": 500, "output_tokens": 0},
        {"type": "fallback_message", "model": "claude-opus-5", "input_tokens": 100, "output_tokens": 40,
         "cache_read_input_tokens": 1000},
    ]});
    let taken_over =
        start(&json!({"input_tokens": 100, "output_tokens": 1})) + &blocks + &stop("tool_use", &usage);
    let api = Api::answering(vec![Reply::Stream(taken_over), reply("end_turn", &[DONE])]).await;
    let mut conversation = opened();
    let ended = turn(&api.claude(), &mut conversation).await.unwrap();
    let Outcome::Calls(calls) = &ended.outcome else { panic!("{ended:?}") };
    assert_eq!(calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["toolu_9"]);
    assert_eq!(ended.provenance.model, "claude-opus-5");
    // Each model's cache reads at its own rate: a tenth for Opus 5, a twentieth for 5.6.
    assert_eq!((counted(ended.usage), ended.prompt_tokens), ((100 + 100 + 50, 47), Some(1100)));

    // Later the setting is off; the history still needs the beta to be read.
    conversation.answer(&[ToolResult::new("toolu_9", text("found"))], &[]).unwrap();
    let plain = api.claude_with(|c| c.refusal_fallback = false);
    turn(&plain, &mut conversation).await.unwrap();
    let sent = &api.sent()[1];
    assert!(sent.beta.as_deref().is_some_and(|b| b.contains("server-side-fallback")), "{:?}", sent.beta);
    assert!(sent.json().get("fallbacks").is_none());
    let kinds: Vec<Value> =
        sent.messages()[1]["content"].as_array().unwrap().iter().map(|b| b["type"].clone()).collect();
    assert_eq!(
        kinds,
        ["text", "fallback", "tool_use"],
        "what the first model thought and called stays behind"
    );
    assert!(sent.text.contains(switch));

    let api = Api::answering(vec![reply("end_turn", &[DONE])]).await;
    turn(&api.claude_with(|c| c.refusal_fallback = false), &mut opened()).await.unwrap();
    assert_eq!(api.sent()[0].beta, None);
}

#[tokio::test]
async fn nfr008_no_part_of_a_conversation_carries_a_secret() {
    let api = Api::answering(vec![reply("tool_use", &[SEARCH])]).await;
    let claude = api.claude();
    let secret = "it says hunter2-secret";
    let refused = async |mut conversation: Conversation| {
        let before = conversation.clone();
        let err = turn(&claude, &mut conversation).await.unwrap_err();
        assert_eq!(err.error_class(), "InvalidInput");
        assert!(err.message.contains("secret") && !err.message.contains("hunter2"), "{}", err.message);
        assert_eq!(conversation, before);
    };
    let prompt = |system: &str, user: &str| RenderedPrompt::new("t.v1", system, user);
    refused(Conversation::new(&prompt(secret, "hi"), &[]).unwrap()).await;
    refused(Conversation::new(&prompt("", secret), &[]).unwrap()).await;
    // JSON writes the quote in this one as \", the model reads it as it is.
    refused(Conversation::new(&prompt("", "it says quote\"d-secret"), &[]).unwrap()).await;
    let mut leaky = tool("search");
    leaky.input_schema["properties"]["hunter2-secret"] = json!({"type": "string"});
    refused(Conversation::new(&prompt("", "hi"), &[leaky]).unwrap()).await;
    assert_eq!(api.sent().len(), 0);

    let mut conversation = opened();
    turn(&claude, &mut conversation).await.unwrap();
    let mut noted = conversation.clone();
    conversation.answer(&[ToolResult::new("toolu_2", text(secret))], &[]).unwrap();
    refused(conversation).await;
    noted.answer(&[ToolResult::new("toolu_2", text("fine"))], &text(secret)).unwrap();
    refused(noted).await;
    assert_eq!(api.sent().len(), 1);
}

#[tokio::test]
async fn ai012_what_can_not_be_sent_is_refused_first() {
    let api = Api::answering(vec![reply("end_turn", &[DONE])]).await;
    let many: Vec<Tool> = (0..21).map(|i| tool(&format!("tool_{i}"))).collect();
    let mut conversation = Conversation::new(&RenderedPrompt::new("t.v1", "", "hi"), &many).unwrap();
    let older = api.claude_with(|c| c.model = "claude-opus-5-5".to_owned());
    let err = turn(&older, &mut conversation).await.unwrap_err();
    assert!(err.message.contains("20 tools"), "{}", err.message);
    let down = api.claude_with(|c| c.route = ResolvedRoute::new("vpn", Some("http://127.0.0.1:1")));
    assert_eq!(turn(&down, &mut opened()).await.unwrap_err().error_class(), "SourceUnavailable");
    assert_eq!(api.sent().len(), 0);

    turn(&api.claude(), &mut conversation).await.unwrap();
    assert!(api.sent()[0].json().get("system").is_none());
    let err = turn(&api.claude(), &mut conversation).await.unwrap_err(); // it has answered already
    assert_eq!((err.error_class(), api.sent().len()), ("InvalidInput", 1));

    let settings = Settings::from_vars([("HEIMDALL_AI__OLLAMA_URL", "http://127.0.0.1:1")]).unwrap();
    let none: [(&str, &str); 0] = [];
    let local = heimdall_ai::policy::build_providers(&settings, none, None, None).unwrap().local.unwrap();
    assert!(local.as_any().is::<OllamaProvider>() && !local.converses());
    let err = local.converse(&mut opened(), TurnOptions::default()).await.unwrap_err();
    assert_eq!(err.error_class(), "NotConfigured");
}

// --- the history ---

#[tokio::test]
async fn ai012_a_stored_conversation_goes_on_as_it_was() {
    let api = Api::answering(vec![
        reply("tool_use", &[THINKING, LOOK]),
        reply("end_turn", &[DONE]),
        reply("end_turn", &[DONE]),
    ])
    .await;
    let claude = api.claude();
    let mut conversation = opened();
    turn(&claude, &mut conversation).await.unwrap();
    conversation.answer(&[ToolResult::new("toolu_1", text("a sign"))], &[]).unwrap();

    // Through JSON values, which sort their keys as a jsonb column reorders them.
    let whole: Value = serde_json::from_str(&serde_json::to_string(&conversation).unwrap()).unwrap();
    let mut whole: Conversation = serde_json::from_value(whole).unwrap();
    assert_eq!(whole, conversation);
    let opening: Opening =
        serde_json::from_value(serde_json::to_value(conversation.opening()).unwrap()).unwrap();
    let messages: Vec<Message> = conversation
        .messages()
        .iter()
        .map(|m| serde_json::from_value(serde_json::to_value(m).unwrap()).unwrap())
        .collect();
    let restored = Conversation::restore(opening.clone(), messages.clone()).unwrap();
    assert_eq!(restored, conversation);
    turn(&claude, &mut conversation).await.unwrap();
    turn(&claude, &mut whole).await.unwrap();
    let sent = api.sent();
    assert_eq!(sent[1].text, sent[2].text);

    // One the API would refuse isn't taken.
    for broken in [
        vec![],
        messages[..0].to_vec(),
        messages[1..].to_vec(),
        vec![messages[0].clone(), messages[2].clone()],
        {
            let mut twice = messages.clone();
            twice.push(messages[2].clone());
            twice
        },
        vec![messages[0].clone(), messages[1].clone(), messages[0].clone()],
    ] {
        let err = Conversation::restore(opening.clone(), broken).unwrap_err();
        assert_eq!(err.error_class(), "InvalidInput");
    }
    assert!(Conversation::restore(opening, messages[..2].to_vec()).is_ok(), "calls still to be answered");
}

#[tokio::test]
async fn ai012_only_what_fits_the_history_is_added() {
    let prompt = RenderedPrompt::new("t.v1", "", "hi");
    for name in ["", "with space", "é", &"x".repeat(129)] {
        assert!(Conversation::new(&prompt, &[tool(name)]).is_err(), "{name:?}");
    }
    assert!(Conversation::new(&prompt, &[tool("a"), tool("a")]).is_err());
    let list = Tool { input_schema: json!({"type": "array", "items": {"type": "string"}}), ..tool("a") };
    assert!(Conversation::new(&prompt, &[list]).is_err());
    assert!(Conversation::new(&RenderedPrompt::new("t.v1", "s", " "), &[]).is_err());

    let fake = FakeProvider::conversing([ScriptedTurn::calls([("search", json!({})), ("look", json!({}))])]);
    let mut conversation = opened();
    assert!(conversation.answer(&[], &text("x")).is_err());
    fake.converse(&mut conversation, TurnOptions::default()).await.unwrap();
    let ids: Vec<String> = conversation.pending_calls().into_iter().map(|c| c.id).collect();
    let before = conversation.clone();
    assert!(conversation.say(&text("wait")).is_err());
    let result = |id: &str| ToolResult::new(id, text("r"));
    for results in [
        vec![],
        vec![result(&ids[0])],
        vec![result(&ids[0]), result(&ids[0])],
        vec![result(&ids[0]), result(&ids[1]), result("toolu_other")],
    ] {
        assert!(conversation.answer(&results, &[]).is_err(), "{results:?}");
    }
    assert_eq!(conversation, before);
    conversation.answer(&[result(&ids[1]), result(&ids[0])], &[]).unwrap();
    assert!(conversation.awaits_model());
}

// --- the scripted provider ---

#[tokio::test]
async fn ai012_the_scripted_provider_plays_turns_and_guards_the_history() {
    let fake = FakeProvider::conversing([
        ScriptedTurn::calls([("search", json!({"q": "x"}))]).thinking("Try a search.").saying("Looking."),
        ScriptedTurn::stops("max_tokens"),
        ScriptedTurn::fails(AiError::timeout("slow")),
        ScriptedTurn::says("Oslo."),
    ]);
    let mut conversation = opened();
    let first = fake.converse(&mut conversation, TurnOptions::default()).await.unwrap();
    assert_eq!((first.text.as_str(), first.thinking.len()), ("Looking.", 1));
    let Outcome::Calls(calls) = first.outcome else { panic!() };
    conversation.answer(&[ToolResult::new(&calls[0].id, text("found"))], &[]).unwrap();
    let ended = fake.converse(&mut conversation, TurnOptions::default()).await.unwrap();
    assert!(matches!(ended.outcome, Outcome::Unfinished { why: Unfinished::CutOff, .. }));
    let err = fake.converse(&mut conversation, TurnOptions::default()).await.unwrap_err();
    assert_eq!(err.error_class(), "Timeout");
    assert_eq!(fake.conversations().last(), Some(&conversation));

    // A provider of a later process takes the conversation too, unless its past was rewritten.
    let later = FakeProvider::conversing([ScriptedTurn::says("Oslo."), ScriptedTurn::says("Yes.")]);
    let mut stored = serde_json::to_value(&conversation).unwrap();
    later.converse(&mut conversation, TurnOptions::default()).await.unwrap();
    let first_words = stored["messages"][0]["blocks"].as_array_mut().unwrap().last_mut().unwrap();
    *first_words = json!(r#"{"type":"text","text":"Where was this?"}"#);
    let mut rewritten: Conversation = serde_json::from_value(stored).unwrap();
    let err = later.converse(&mut rewritten, TurnOptions::default()).await.unwrap_err();
    assert!(err.message.contains("changed"), "{}", err.message);

    let local = FakeProvider::conversing([ScriptedTurn::says("x")]).local();
    assert!(!local.converses());
    assert!(local.converse(&mut opened(), TurnOptions::default()).await.is_err());
}

// --- the ledger ---

/// (model, input, output, pending) of every row.
async fn rows(db: &Database) -> Vec<(String, i64, i64, bool)> {
    sqlx::query_as("SELECT model, input_tokens, output_tokens, pending FROM core.ai_usage ORDER BY id")
        .fetch_all(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn ai011_each_turn_keeps_the_caps_and_is_written_down() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let case_id = heimdall_core::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Talk')"#)
        .bind(&case_id)
        .execute(db.pool())
        .await
        .unwrap();
    let mut ai = Settings::default().ai;
    let caller = Caller {
        case_id: Some(case_id),
        job_id: None,
        run_id: None,
        question_id: None,
        adapter: "ai_geolocate".to_owned(),
    };
    let words = |n: usize| RenderedPrompt::new("t.v1", "", "u".repeat(3 * n));
    let options = TurnOptions::default();

    let spent = Usage { input_tokens: Some(700), output_tokens: Some(50), cost_micros: None };
    let cut = AiError::parse_error("cut").with_usage(spent);
    let fake = FakeProvider::conversing([
        ScriptedTurn::says("One."),
        ScriptedTurn::stops("refusal"),
        ScriptedTurn::fails(cut),
        ScriptedTurn::fails(AiError::source_unavailable("down")),
    ])
    .with_usage(Usage { input_tokens: Some(1000), output_tokens: Some(100), cost_micros: None });
    let mut conversation = Conversation::new(&words(100), &[]).unwrap();
    let one = take_turn(&db, &ai, &caller, &fake, &mut conversation, options).await.unwrap();
    assert_eq!(one.text, "One.");
    conversation.say(&text("more")).unwrap();
    let refused = take_turn(&db, &ai, &caller, &fake, &mut conversation, options).await.unwrap();
    assert!(matches!(refused.outcome, Outcome::Unfinished { why: Unfinished::Refused, .. }));
    for class in ["ParseError", "SourceUnavailable"] {
        match take_turn(&db, &ai, &caller, &fake, &mut conversation, options).await {
            Err(TurnError::Ai(e)) => assert_eq!(e.error_class(), class),
            other => panic!("{other:?}"),
        }
    }
    let model = fake.model().to_owned();
    let row = |input, output| (model.clone(), input, output, false);
    // What was thrown away is paid for; the turn that never reached the model is taken out again.
    assert_eq!(rows(&db).await, [row(1000, 100), row(1000, 100), row(700, 50)]);

    // 2,950 are used. A cold conversation counts as written to the cache: 100 tokens as 200.
    ai.cap_case_tokens = Some(2950 + 200);
    let asked = fake.conversations().len();
    fake.push_turns([ScriptedTurn::says("Fits.")]);
    match take_turn(&db, &ai, &caller, &fake, &mut Conversation::new(&words(101), &[]).unwrap(), options)
        .await
    {
        Err(TurnError::Ai(e)) => assert_eq!(e.error_class(), "SpendCapReached"),
        other => panic!("{other:?}"),
    }
    assert_eq!((fake.conversations().len(), rows(&db).await.len()), (asked, 3), "refused before it is sent");

    // The one answered just now reads its 1,000 tokens from the cache at a tenth of the price, and
    // writes what is new: the model's 100 and about 2 of ours. Cold, it would need 2,204.
    ai.cap_case_tokens = Some(2950 + 100 + 2 * 102);
    take_turn(&db, &ai, &caller, &fake, &mut conversation, options).await.unwrap();

    // A turn that is dropped leaves its estimate standing.
    let api = Api::answering(Vec::new()).await;
    let stuck = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(); // accepts and never answers
    let claude = api.claude().with_base_url(format!("http://{}", stuck.local_addr().unwrap()));
    ai.cap_case_tokens = None;
    let mut dropped = Conversation::new(&words(100), &[]).unwrap();
    let running = take_turn(&db, &ai, &caller, &claude, &mut dropped, options);
    assert!(tokio::time::timeout(Duration::from_secs(1), running).await.is_err());
    assert_eq!(rows(&db).await.last().unwrap(), &("claude-opus-5-6".to_owned(), 200, 0, true));
    assert_eq!(dropped.messages().len(), 1);
    test_db.drop().await;
}
