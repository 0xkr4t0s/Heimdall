//! An investigation as one stored conversation (AI-012, ADR-0049), through the real runner, runtime and
//! database: a scripted model, the scripted agent of `heimdall_agent::testing` and two made-up tools.
//! Runs are executed one by one as they are queued, so that a test can come between any two of them;
//! [`Gate`] lets it come between the model's question and its answer. The scripted model refuses a
//! conversation whose past was changed, as the Claude API does.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, InputError, Registry, RunContext,
    RunSummary, SessionAnswer, SessionEnd, from_serde, picture_label,
};
use heimdall_agent::testing::{NAME, ScriptedAgent};
use heimdall_agent::{AgentRoutes, AgentRuntime};
use heimdall_ai::conversation::Conversation;
use heimdall_ai::prompts::RenderedPrompt;
use heimdall_ai::provider::{LlmProvider, OutputSchema};
use heimdall_ai::reply::{Turn, TurnOptions};
use heimdall_ai::testing::{FakeProvider, ScriptedTurn, fixed_providers};
use heimdall_ai::types::{AiError, Completion, ProviderName, Structured, Usage};
use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes, tombstone_delete};
use heimdall_geoint::service::{self, NewInvestigation};
use heimdall_geoint_types::{Budget, GeointState};
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_jobs::runner::{Deps, execute_run};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;

// ---------- the tools ----------

#[derive(Serialize, Deserialize)]
struct Ask {
    q: String,
}

impl AdapterInput for Ask {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        from_serde(raw)
    }

    fn json_schema() -> Value {
        json!({"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]})
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

/// Finds what it is asked for: `picture` is captured, `fail` fails, the rest is a line of text.
struct Finder(AdapterMeta);

impl Finder {
    fn tool(name: &str) -> Arc<dyn DynAdapter> {
        let toml = format!(
            "name = \"{name}\"\nversion = \"1.0.0\"\nkind = \"tool\"\ntitle = \"Finder {name}\"\n\
             inputs = []\noutputs = []\nsource_key = \"{name}\"\n\
             [rate_limit]\nrate = 1000\nper_seconds = 1\nburst = 1000\nconcurrency = 64\n\
             [timeouts]\nrun_s = 30\n[egress]\ndefault_route = \"direct\"\n"
        );
        Arc::new(Self(AdapterMeta::from_toml(&toml).unwrap()))
    }
}

#[async_trait]
impl Adapter for Finder {
    type Input = Ask;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, ctx: &dyn RunContext, input: Ask) -> Result<RunSummary, AdapterError> {
        match input.q.as_str() {
            "fail" => return Err(AdapterError::invalid_input("nothing to find there")),
            "picture" => {
                ctx.capture(CaptureData::Bytes(picture(300, 200, 7)), CaptureOptions::default()).await?;
            }
            q => ctx.result_of("TextLine", json!({"text": format!("found {q}")})).await?,
        }
        Ok(RunSummary { message: format!("asked for {}", input.q), ..RunSummary::default() })
    }
}

fn picture(width: u32, height: u32, shade: u8) -> Vec<u8> {
    let img =
        image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, shade]));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

// ---------- the model ----------

/// The scripted model, which a test can hold back between the question and the answer.
struct Gate {
    inner: FakeProvider,
    shut: AtomicBool,
    asked: Notify,
    open: Notify,
}

impl Gate {
    fn new(inner: FakeProvider) -> Arc<Self> {
        Arc::new(Self { inner, shut: AtomicBool::new(false), asked: Notify::new(), open: Notify::new() })
    }
}

#[async_trait]
impl LlmProvider for Gate {
    fn name(&self) -> ProviderName {
        self.inner.name()
    }
    fn model(&self) -> &str {
        self.inner.model()
    }
    fn hosted(&self) -> bool {
        self.inner.hosted()
    }
    fn input_chars(&self) -> Option<i64> {
        self.inner.input_chars()
    }
    fn vision(&self) -> bool {
        self.inner.vision()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    async fn complete(&self, prompt: &RenderedPrompt, max: Option<u32>) -> Result<Completion, AiError> {
        self.inner.complete(prompt, max).await
    }
    async fn structured(
        &self,
        prompt: &RenderedPrompt,
        schema: &OutputSchema<'_>,
        max: Option<u32>,
    ) -> Result<Structured, AiError> {
        self.inner.structured(prompt, schema, max).await
    }
    fn converses(&self) -> bool {
        self.inner.converses()
    }
    async fn converse(&self, talk: &mut Conversation, options: TurnOptions<'_>) -> Result<Turn, AiError> {
        if self.shut.swap(false, Ordering::SeqCst) {
            self.asked.notify_one();
            self.open.notified().await;
        }
        self.inner.converse(talk, options).await
    }
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f64>>, AiError> {
        self.inner.embed(texts).await
    }
}

fn job(tool: &str, q: &str) -> (String, Value) {
    (tool.to_owned(), json!({"q": q, "reason": format!("to find {q}")}))
}

/// A turn that asks the tool which runs without approval.
fn asks(q: &str) -> ScriptedTurn {
    ScriptedTurn::calls([job("geo_suncalc", q)])
}

fn says(text: &str) -> ScriptedTurn {
    ScriptedTurn::says(text)
}

// ---------- the setting ----------

struct Env {
    db: TestDatabase,
    deps: Deps,
    runtime: AgentRuntime,
    queued: Arc<RecordingEnqueuer>,
    agent: Arc<ScriptedAgent>,
    model: Arc<Gate>,
    case_id: String,
    subject: String,
    id: String,
    _dir: tempfile::TempDir,
}

type Change = fn(ScriptedAgent) -> ScriptedAgent;

async fn env(turns: impl IntoIterator<Item = ScriptedTurn>) -> Option<Env> {
    env_with(FakeProvider::conversing(turns), |a| a, &[]).await
}

async fn env_with(model: FakeProvider, change: Change, extra: &[(&str, &str)]) -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/9".to_owned());
    let redis = ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let mut vars: Vec<(String, String)> = [
        ("HEIMDALL_EVIDENCE_DIR", dir.path().to_str().unwrap()),
        ("HEIMDALL_GEOINT__AGENT_ADAPTER", NAME),
        ("HEIMDALL_GEOINT__AUTO_TOOLS", r#"["geo_*"]"#),
        ("HEIMDALL_AI__PRICES", r#"{"fake-model": {"input": 10, "output": 10}}"#),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .to_vec();
    vars.retain(|(k, _)| extra.iter().all(|(name, _)| name != k));
    vars.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let settings = Arc::new(Settings::from_vars(vars).unwrap());

    let database = db.runtime();
    let case_id = heimdall_core::ids::new_id();
    let mut conn = database.begin().await.unwrap();
    sqlx::query(r#"INSERT INTO core."case" (id, title, noisy_actions) VALUES ($1, 'Session', true)"#)
        .bind(&case_id)
        .execute(&mut *conn)
        .await
        .unwrap();
    let upload = Provenance::new("upload", "operator");
    let subject = capture_bytes(&mut conn, &store, &case_id, picture(1200, 800, 90), &upload).await.unwrap();
    let subject = subject.sha256.to_string();
    let new = NewInvestigation {
        subject_sha256: subject.clone(),
        subject_kind: None,
        title: "Street".to_owned(),
        mode: "autopilot".to_owned(),
        budget: None,
    };
    // Rounds and tokens for one round: a session goes by its own budget.
    let budget = Budget { max_rounds: 1, max_tool_calls: 1, max_input_tokens: 1000 };
    let id = service::create_investigation(&mut conn, &case_id, &new, &budget).await.unwrap().id;
    conn.commit().await.unwrap();

    let agent = Arc::new(change(ScriptedAgent::new([subject.clone()]).unwrap()));
    let adapters: Vec<Arc<dyn DynAdapter>> =
        vec![agent.clone(), Finder::tool("geo_suncalc"), Finder::tool("revimg_test")];
    let registry = Arc::new(Registry::new(adapters, &[]).unwrap());
    let queued = Arc::new(RecordingEnqueuer::new());
    let runtime = AgentRuntime::new(
        database.clone(),
        redis.clone(),
        queued.clone(),
        registry.clone(),
        settings.clone(),
    );
    let model = Gate::new(model);
    let deps = Deps {
        db: database,
        redis,
        store,
        registry,
        settings,
        enqueuer: queued.clone(),
        browsers: None,
        providers: None,
        tiles: None,
        skills: None,
        agent: Arc::new(runtime.clone()),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    let mut env =
        Env { db, deps, runtime, queued, agent, model: model.clone(), case_id, subject, id, _dir: dir };
    env.serve(model);
    Some(env)
}

impl Env {
    /// The hosted model from now on.
    fn serve(&mut self, model: Arc<dyn LlmProvider>) {
        self.deps.providers = Some(Arc::new(move || {
            let model = model.clone();
            Box::pin(async move { Ok(fixed_providers(Some(model), None)) })
        }));
    }

    /// Executes what is queued, and what that queues, until nothing is.
    async fn drive(&self) {
        for _ in 0..100 {
            let queued = self.queued.take();
            if queued.is_empty() {
                return;
            }
            for run in queued {
                execute_run(&self.deps, &run.run_id).await.unwrap();
            }
        }
        panic!("the investigation goes on for ever");
    }

    async fn start(&self) {
        self.runtime.start(&self.id).await.unwrap();
        self.drive().await;
    }

    async fn resume(&self) {
        self.runtime.resume(&self.id).await.unwrap();
        self.drive().await;
    }

    /// Starts the next queued run and comes back when it has put its question to the model.
    async fn until_asked(&self) -> tokio::task::JoinHandle<String> {
        self.model.shut.store(true, Ordering::SeqCst);
        let mut queued = self.queued.take();
        assert_eq!(queued.len(), 1);
        let (deps, run_id) = (self.deps.clone(), queued.remove(0).run_id);
        let run = tokio::spawn(async move { execute_run(&deps, &run_id).await.unwrap() });
        tokio::time::timeout(Duration::from_secs(20), self.model.asked.notified()).await.unwrap();
        run
    }

    /// Lets the model answer, and waits for the end of the run.
    async fn answered(&self, run: tokio::task::JoinHandle<String>) -> String {
        self.model.open.notify_one();
        run.await.unwrap()
    }

    async fn note(&self, text: &str) {
        let mut conn = self.deps.db.begin().await.unwrap();
        service::add_feedback(&mut conn, &self.id, text).await.unwrap();
        conn.commit().await.unwrap();
    }

    async fn state(&self) -> GeointState {
        let mut conn = self.deps.db.acquire().await.unwrap();
        service::read_state(&mut conn, &self.id, None, 500).await.unwrap()
    }

    /// What the investigation waits for: `(reason, detail)`.
    async fn wait(&self) -> (String, String) {
        let view = serde_json::to_value(self.state().await.investigation).unwrap();
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        (text(&view["agent"]["wait"]["reason"]), text(&view["agent"]["wait"]["detail"]))
    }

    /// The payloads of the trail's steps of a kind.
    async fn steps(&self, kind: &str) -> Vec<Value> {
        let steps =
            self.state().await.steps.iter().map(|s| serde_json::to_value(s).unwrap()).collect::<Vec<_>>();
        steps.into_iter().filter(|s| s["kind"] == kind).map(|s| s["payload"].clone()).collect()
    }

    /// Why the investigation's sessions ended, oldest first; null for the open one.
    async fn sessions(&self) -> Vec<Option<String>> {
        sqlx::query_scalar("SELECT ended_why FROM geoint.session WHERE investigation_id = $1 ORDER BY id")
            .bind(&self.id)
            .fetch_all(self.db.owner().pool())
            .await
            .unwrap()
    }

    async fn sql(&self, sql: &'static str) {
        sqlx::query(sql).execute(self.db.owner().pool()).await.unwrap();
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.db.owner().pool()).await.unwrap()
    }

    /// The last message each question ended with, as one text: pictures as `[picture]`.
    fn heard(&self) -> Vec<String> {
        self.model.inner.conversations().iter().map(last_message).collect()
    }

    async fn request(&self, method: &str, body: &str) -> (u16, Value) {
        let state = AgentRoutes { runtime: Arc::new(self.runtime.clone()) };
        let app: Router = heimdall_agent::router::<AgentRoutes>().with_state(state);
        let uri = format!("/geoint/investigations/{}/session", self.id);
        let request = Request::builder().method(method).uri(uri).body(Body::from(body.to_owned())).unwrap();
        let answer = app.oneshot(request).await.unwrap();
        let status = answer.status().as_u16();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }
}

fn last_message(talk: &Conversation) -> String {
    fn read(block: &Value) -> String {
        match block["type"].as_str().unwrap() {
            "text" => block["text"].as_str().unwrap().to_owned(),
            "image" => "[picture]".to_owned(),
            "tool_result" => {
                let failed = if block["is_error"] == true { "failed: " } else { "" };
                let parts: Vec<String> = match &block["content"] {
                    Value::Array(parts) => parts.iter().map(read).collect(),
                    other => vec![other.as_str().unwrap_or_default().to_owned()],
                };
                format!("<{failed}{}>", parts.join(" | "))
            }
            other => format!("[{other}]"),
        }
    }
    let blocks = talk.messages().last().unwrap().blocks().iter();
    blocks.map(|b| read(&b.to_value())).collect::<Vec<_>>().join("\n")
}

// ---------- one conversation ----------

#[tokio::test(flavor = "multi_thread")]
async fn ai012_an_investigation_is_one_conversation_over_the_jobs_it_starts() {
    let looks =
        ScriptedTurn::calls([("evidence_list", json!({})), ("think_about", json!({"about": "the road"}))])
            .thinking("Which pictures are there?");
    let asks = ScriptedTurn::calls([
        job("geo_suncalc", "picture"),
        job("geo_suncalc", "Opole"),
        // The same again, for another reason.
        ("geo_suncalc".to_owned(), json!({"q": "Opole", "reason": "to be sure"})),
        job("geo_suncalc", "fail"),
    ])
    .saying("The road looks Polish.");
    let model = FakeProvider::conversing([looks, asks, says("It is Opole.")])
        .with_usage(Usage { input_tokens: Some(1000), output_tokens: Some(100) });
    let with_tool: Change = |a| a.with_tool("think_about", SessionAnswer::new("Drive on the right."));
    let Some(env) = env_with(model, with_tool, &[]).await else { return };
    env.start().await;

    assert_eq!(env.wait().await, ("done".to_owned(), "It is Opole.".to_owned()));
    assert_eq!(env.agent.ends(), [SessionEnd::Asleep, SessionEnd::Done("It is Opole.".into())]);
    assert_eq!(env.agent.openings(), 1);
    assert_eq!(env.agent.called(), [("think_about".to_owned(), json!({"about": "the road"}))]);

    // Each question is the one before it and more: the scripted model checks its own reasoning too.
    let talks = env.model.inner.conversations();
    assert_eq!(talks.iter().map(|t| t.messages().len()).collect::<Vec<_>>(), [1, 3, 5]);
    assert_eq!(talks[2].messages()[..3], *talks[1].messages());
    let heard = env.heard();
    let label = picture_label(&env.subject);
    assert_eq!(heard[0], format!("Image: {label}\n[picture]\nReply with the word: ready"));
    let list: Value =
        serde_json::from_str(heard[1].lines().next().unwrap().trim_matches(['<', '>'])).unwrap();
    assert_eq!((&list["total"], &list["items"][0]["evidence"]), (&json!(1), &json!(label)));
    assert!(heard[1].contains("<Drive on the right.>"), "{}", heard[1]);
    assert!(heard[1].ends_with("Budget: $0.01 of $5.00 and 0 of 60 minutes used."), "{}", heard[1]);
    let results: Vec<&str> = heard[2].lines().collect();
    assert_eq!(results.len(), 5, "{}", heard[2]);
    assert!(
        results[0].contains("\"captured_total\":1") && results[0].contains("[picture]"),
        "{}",
        results[0]
    );
    assert!(results[1].contains("found Opole") && results[1] == results[2], "{}", results[1]);
    assert!(results[3].starts_with("<failed: ") && results[3].contains("nothing to find there"));

    // The jobs are ordinary ones, three for four calls, and the trail is a round's.
    let results = env.steps("tool_result").await;
    assert_eq!(results.len(), 3);
    assert_eq!(
        (&results[1]["input"], &results[1]["reason"]),
        (&json!({"q": "Opole"}), &json!("to find Opole"))
    );
    let rounds = env.steps("round").await;
    assert_eq!(rounds.len(), 3);
    assert_eq!((&rounds[0]["note"], &rounds[0]["round"]), (&json!("Which pictures are there?"), &json!(1)));
    assert_eq!(rounds[1]["reasoning"], "The road looks Polish.");
    assert_eq!(
        rounds[1]["tool_calls"][2],
        json!({"tool": "geo_suncalc", "input": {"q": "Opole"}, "reason": "to be sure"})
    );
    assert_eq!((&rounds[2]["reasoning"], &rounds[2]["round"]), (&json!("It is Opole."), &json!(2)));
    assert_eq!(rounds[2]["ai"]["model"], "fake-model");
    assert_eq!(env.steps("runtime").await[0]["event"], "session_opened");
    // Both pictures are noted, and every turn is in the ledger.
    assert_eq!(env.count("SELECT count(*) FROM geoint.session_picture").await, 2);
    assert_eq!(env.count("SELECT count(*) FROM core.ai_usage").await, 3);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_looking_shows_the_cases_pictures_and_no_others() {
    let Some(env) = env([]).await else { return };
    let foreign = {
        let mut conn = env.deps.db.begin().await.unwrap();
        let other = heimdall_core::ids::new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Another')"#)
            .bind(&other)
            .execute(&mut *conn)
            .await
            .unwrap();
        let upload = Provenance::new("upload", "operator");
        let item =
            capture_bytes(&mut conn, &env.deps.store, &other, picture(40, 40, 1), &upload).await.unwrap();
        let note = capture_bytes(&mut conn, &env.deps.store, &env.case_id, b"A note.".to_vec(), &upload);
        let note = note.await.unwrap().sha256.to_string();
        conn.commit().await.unwrap();
        (item.sha256.to_string(), note)
    };
    let label = picture_label(&env.subject);
    let view =
        |evidence: &str, region: Value| ("evidence_view", json!({"evidence": evidence, "region": region}));
    let region = json!({"left": 100, "top": 100, "right": 200, "bottom": 150});
    env.model.inner.push_turns([
        ScriptedTurn::calls([
            view(&label, region),
            view(&foreign.0, Value::Null),
            view(&picture_label(&foreign.1), Value::Null),
            view("the road", Value::Null),
            ("geo_overpass", json!({"q": "x"})),
        ]),
        ScriptedTurn::calls([(
            "geo_suncalc",
            json!({"q": format!("{label}[100,100,200,150]"), "reason": "a part"}),
        )]),
        ScriptedTurn::calls([("geo_suncalc", json!({"q": label, "reason": "whole"}))]),
        says("Seen."),
    ]);
    env.start().await;

    let heard = env.heard();
    let seen: Vec<&str> = heard[1].lines().collect();
    let part = format!("{label}[100,100,200,150]");
    assert!(seen[0].starts_with(&format!("<{part}, shown at ")), "{}", seen[0]);
    assert!(seen[0].contains("[picture]"));
    assert!(seen[1].starts_with("<failed: ") && !seen[1].contains("[picture]"), "{}", seen[1]);
    assert!(seen[2].starts_with("<failed: ") && seen[2].contains("not a picture"), "{}", seen[2]);
    assert!(seen[3].starts_with("<failed: ") && seen[3].contains("not the label"), "{}", seen[3]);
    // A tool that wasn't on offer is refused where every call is.
    assert!(seen[4].starts_with("<failed: "), "{}", seen[4]);
    // A tool gets the hash the label stands for, and no part that isn't evidence.
    assert!(heard[2].contains("cut it with media_crop first"), "{}", heard[2]);
    let results = env.steps("tool_result").await;
    assert_eq!(results.last().unwrap()["input"], json!({"q": env.subject}));
    // Looking leaves nothing behind.
    assert_eq!(env.count("SELECT count(*) FROM evidence.item").await, 3);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_turn_starts_no_more_jobs_than_a_round_may() {
    let many = (0..22).map(|n| job("geo_suncalc", &format!("place {n}")));
    let Some(env) = env([ScriptedTurn::calls(many), says("Enough.")]).await else { return };
    env.start().await;
    let heard = env.heard();
    let results: Vec<&str> = heard[1].lines().collect();
    assert!(results[19].contains("found place 19"));
    assert!(results[20].contains("at most 20 jobs") && results[21].starts_with("<failed: "));
    assert_eq!(env.steps("tool_result").await.len(), 20);
    assert_eq!(env.wait().await.0, "done");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_the_agent_can_send_a_conclusion_back() {
    let model = FakeProvider::conversing([says("Somewhere."), says("Opole.")]);
    let strict: Change = |a| a.sending_back(["Name a place."]);
    let Some(env) = env_with(model, strict, &[]).await else { return };
    env.start().await;
    assert_eq!(env.agent.concluded(), ["Somewhere.", "Opole."]);
    assert_eq!(env.heard()[1], "Name a place.");
    assert_eq!(env.wait().await, ("done".to_owned(), "Opole.".to_owned()));
    env.db.drop().await;
}

// ---------- resuming ----------

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_run_whose_worker_died_is_taken_up_where_it_was() {
    let Some(env) = env([asks("Opole"), says("It is Opole.")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let first = env.queued.take().remove(0);
    execute_run(&env.deps, &first.run_id).await.unwrap();
    let tool = env.queued.take().remove(0);
    execute_run(&env.deps, &tool.run_id).await.unwrap();
    // The worker dies while the model answers.
    let run = env.until_asked().await;
    run.abort();
    let _ = run.await;
    env.runtime.sweep().await.unwrap();
    assert_eq!(env.queued.take(), [], "a run that has just been alive is left alone");
    env.sql("UPDATE jobs.adapter_run SET started_at = started_at - interval '10 minutes' WHERE status = 'running'").await;
    env.runtime.sweep().await.unwrap();
    assert_eq!(env.queued.take(), [], "so is one that has long been going, but was alive just now");
    env.sql("UPDATE geoint.session SET seen_at = seen_at - interval '10 minutes'").await;
    env.runtime.sweep().await.unwrap();
    env.drive().await;

    assert_eq!(env.wait().await, ("done".to_owned(), "It is Opole.".to_owned()));
    assert_eq!(env.agent.openings(), 1);
    // The question it died on is asked again, word for word; the tool didn't run twice.
    let talks = env.model.inner.conversations();
    assert_eq!(talks.iter().map(|t| t.messages().len()).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(env.steps("tool_result").await.len(), 1);
    assert_eq!(env.count("SELECT count(*) FROM geoint.session_message").await, 4);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_run_that_died_at_its_very_end_is_repeated_without_the_model() {
    let model = FakeProvider::conversing([asks("Opole"), says("It is Opole.")]);
    let Some(env) = env_with(model, |a| a.dying_after(1), &[]).await else { return };
    env.start().await;
    // Asked for its job a second time, which ran once.
    let done = SessionEnd::Done("It is Opole.".into());
    assert_eq!(env.agent.ends(), [SessionEnd::Asleep, SessionEnd::Asleep, done.clone()]);
    assert_eq!((env.heard().len(), env.steps("tool_result").await.len()), (2, 1));
    env.db.drop().await;

    let model = FakeProvider::conversing([says("It is Opole.")]);
    let Some(env) = env_with(model, |a| a.dying_after(1), &[]).await else { return };
    env.start().await;
    assert_eq!(env.agent.ends(), [done.clone(), done]);
    assert_eq!((env.heard().len(), env.agent.concluded().len()), (1, 1));
    assert_eq!(env.wait().await.0, "done");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_run_short_of_time_leaves_the_next_turn_to_another() {
    let list = || ScriptedTurn::calls([("evidence_list", json!({}))]);
    let model = FakeProvider::conversing([list(), list(), says("Opole.")]);
    let Some(env) = env_with(model, |a| a.running_for(60.0), &[]).await else { return };
    env.start().await;
    let done = SessionEnd::Done("Opole.".into());
    assert_eq!(env.agent.ends(), [SessionEnd::Yielded, SessionEnd::Yielded, done]);
    assert_eq!((env.heard().len(), env.agent.openings()), (3, 1));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_failed_turn_loses_nothing() {
    let down = || ScriptedTurn::fails(AiError::source_unavailable("overloaded"));
    let Some(env) = env([asks("Opole"), down(), down()]).await else { return };
    env.start().await;
    let (reason, detail) = env.wait().await;
    assert_eq!(reason, "round_failed");
    assert!(detail.contains("overloaded"), "{detail}");
    env.model.inner.push_turns([says("It is Opole.")]);
    env.resume().await;
    assert_eq!(env.wait().await.0, "done");
    let talks = env.model.inner.conversations();
    assert_eq!(talks.iter().map(|t| t.messages().len()).collect::<Vec<_>>(), [1, 3, 3, 3]);
    assert_eq!(talks[1].messages(), talks[3].messages());
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_what_was_said_is_only_added_to() {
    let Some(env) = env([says("Opole.")]).await else { return };
    env.start().await;
    let changed =
        sqlx::query("UPDATE geoint.session_message SET message = '{}'").execute(env.deps.db.pool()).await;
    assert!(changed.unwrap_err().to_string().contains("only added to"));
    env.db.drop().await;
}

// ---------- the operator ----------

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_note_reaches_the_running_session_with_the_next_results() {
    let Some(env) = env([asks("Opole"), says("It is Opole.")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let run = env.until_asked().await;
    env.note("Look at the poles.").await;
    assert_eq!(env.answered(run).await, "succeeded");
    env.drive().await;
    let heard = env.heard();
    assert!(!heard[0].contains("poles"));
    let results = heard[1].find("found Opole").unwrap();
    let note = heard[1].find("A note from the operator:\nLook at the poles.").unwrap();
    assert!(results < note, "{}", heard[1]);

    // After the conclusion a note and "resume" carry the same conversation on.
    env.note("Check the church.").await;
    env.model.inner.push_turns([says("The church fits.")]);
    env.resume().await;
    assert_eq!(env.wait().await, ("done".to_owned(), "The church fits.".to_owned()));
    let last = env.heard().pop().unwrap();
    assert!(last.starts_with("The operator read your conclusion"), "{last}");
    assert!(last.contains("Check the church.") && !last.contains("poles"), "{last}");
    assert_eq!(env.agent.openings(), 1);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_pause_keeps_the_turn_and_stops_after_it() {
    let list = ScriptedTurn::calls([("evidence_list", json!({}))]);
    let Some(env) = env([list, says("It is Opole.")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let run = env.until_asked().await;
    env.runtime.pause(&env.id).await.unwrap();
    assert_eq!(env.answered(run).await, "succeeded");
    env.drive().await;
    assert_eq!(env.wait().await.0, "paused");
    assert_eq!(env.agent.ends(), [SessionEnd::Yielded]);
    assert_eq!(env.heard().len(), 1);
    env.resume().await;
    assert_eq!(env.wait().await.0, "done");
    assert!(env.heard()[1].contains("\"total\":1"));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_cancel_stops_the_turn_and_the_session_can_go_on() {
    let Some(env) = env([asks("Opole"), says("It is Opole.")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let run = env.until_asked().await;
    env.runtime.cancel(&env.id).await.unwrap();
    // It doesn't wait for the model.
    let status = tokio::time::timeout(Duration::from_secs(20), run).await.unwrap().unwrap();
    assert_eq!(status, "cancelled");
    env.drive().await;
    assert_eq!(env.heard().len(), 0);
    assert_eq!(env.sessions().await, [None]);
    env.start().await;
    assert_eq!(env.wait().await.0, "done");
    assert_eq!(env.agent.openings(), 1);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_outside_tools_wait_for_the_operator() {
    let asks = ScriptedTurn::calls([job("revimg_test", "the photo"), job("geo_suncalc", "Opole")]);
    let Some(env) = env([asks, says("It is Opole.")]).await else { return };
    env.start().await;
    assert_eq!(env.wait().await.0, "outside_tools");
    assert_eq!(env.steps("tool_result").await.len(), 1, "the other tool has run");
    assert_eq!(env.heard().len(), 1, "and the model waits for both");
    env.runtime.allow_outside_tools(&env.id).await.unwrap();
    env.drive().await;
    assert_eq!(env.wait().await.0, "done");
    let heard = &env.heard()[1];
    assert!(heard.contains("found the photo") && heard.contains("found Opole"), "{heard}");
    assert!(heard.contains("The operator allowed the tools"), "{heard}");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_declined_outside_tools_are_a_result_like_any_other() {
    let asks = ScriptedTurn::calls([job("revimg_test", "the photo")]);
    let Some(env) = env([asks, says("Without it: Opole.")]).await else { return };
    env.start().await;
    assert_eq!(env.wait().await.0, "outside_tools");
    env.resume().await;
    assert_eq!(env.wait().await.0, "done");
    let heard = &env.heard()[1];
    assert!(heard.starts_with("<failed: ") && !heard.contains("found the photo"), "{heard}");
    env.db.drop().await;
}

// ---------- the budget ----------

#[tokio::test(flavor = "multi_thread")]
async fn ai012_dollars_end_the_session_until_there_are_more() {
    // $10 for a million tokens: every turn costs $2.
    let usage = Usage { input_tokens: Some(200_000), output_tokens: Some(0) };
    let model = FakeProvider::conversing([asks("a"), asks("b"), asks("c"), says("Opole.")]).with_usage(usage);
    let Some(env) = env_with(model, |a| a, &[("HEIMDALL_GEOINT__SESSION_MAX_USD", "4")]).await else {
        return;
    };
    env.start().await;
    assert_eq!(env.wait().await, ("budget.usd".to_owned(), "$4.00 of $4.00 used".to_owned()));
    assert_eq!(env.heard().len(), 2);
    assert!(env.runtime.resume(&env.id).await.unwrap_err().to_string().contains("raise the budget"));

    let (status, view) = env.request("PATCH", r#"{"max_usd": 20}"#).await;
    assert_eq!(
        (status, &view["budget"]["max_usd"], &view["budget"]["exhausted"]),
        (200, &json!(20.0), &Value::Null)
    );
    env.resume().await;
    assert_eq!(env.wait().await.0, "done");
    // The result of the job that had ended is there, and what is left.
    assert!(env.heard()[2].contains("found b"), "{}", env.heard()[2]);
    assert!(
        env.heard()[2].ends_with("Budget: $4.00 of $20.00 and 0 of 60 minutes used."),
        "{}",
        env.heard()[2]
    );
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_minutes_count_the_runs_once_and_no_waiting() {
    let Some(env) = env([asks("a"), says("Opole."), says("Still Opole.")]).await else { return };
    env.start().await;
    // Three runs: two of an hour side by side, and one that ended long before.
    env.sql(
        "UPDATE jobs.adapter_run SET started_at = now() - interval '2 hours', finished_at = now() - interval '1 hour'",
    )
    .await;
    let (_, view) = env.request("GET", "").await;
    assert_eq!(view["budget"]["used_minutes"].as_f64().unwrap().round(), 60.0);
    assert_eq!(view["budget"]["exhausted"], "60 of 60 minutes used");
    // The tool's run waited 40 minutes of its hour for the operator, while no other was going.
    env.sql(
        "UPDATE jobs.adapter_run SET started_at = now() - interval '4 hours', finished_at = now() - interval '3 hours'
         WHERE adapter <> 'ai_scripted_session'",
    )
    .await;
    env.sql(
        "INSERT INTO jobs.run_event (job_id, run_id, ts, type, payload)
         SELECT r.job_id, r.id, now() - make_interval(mins => w.ago), 'run_status', jsonb_build_object('status', w.status)
         FROM jobs.adapter_run r, (VALUES (1, 230, 'needs_human'), (2, 190, 'running')) AS w (n, ago, status)
         WHERE r.adapter <> 'ai_scripted_session' ORDER BY w.n",
    )
    .await;
    let (_, view) = env.request("GET", "").await;
    assert_eq!(view["budget"]["used_minutes"].as_f64().unwrap().round(), 80.0);
    env.sql(
        "UPDATE jobs.adapter_run SET started_at = now() - interval '2 hours', finished_at = now() - interval '1 hour'",
    )
    .await;
    env.sql("DELETE FROM jobs.run_event WHERE payload->>'status' = 'needs_human'").await;
    env.note("Go on.").await;
    assert!(env.runtime.resume(&env.id).await.is_err());
    env.request("PATCH", r#"{"max_minutes": 61}"#).await;
    env.resume().await;
    assert_eq!(env.wait().await, ("done".to_owned(), "Still Opole.".to_owned()));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_model_without_a_price_opens_no_session() {
    let model = FakeProvider::conversing([says("Opole.")]);
    let Some(env) = env_with(model, |a| a, &[("HEIMDALL_AI__PRICES", "{}")]).await else { return };
    env.start().await;
    let (reason, detail) = env.wait().await;
    assert_eq!(reason, "round_failed");
    assert!(detail.contains("no price is set for fake-model"), "{detail}");
    assert!(env.heard().is_empty() && env.sessions().await.is_empty());
    env.db.drop().await;
}

// ---------- how a session ends ----------

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_cut_off_turn_is_taken_again_with_more_room() {
    let Some(env) = env([ScriptedTurn::stops("max_tokens"), says("Opole.")]).await else { return };
    env.start().await;
    assert_eq!(env.wait().await.0, "done");
    let talks = env.model.inner.conversations();
    assert_eq!(talks[0].messages(), talks[1].messages());
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_model_that_says_nothing_is_asked_once() {
    let nothing = || ScriptedTurn::stops("end_turn");
    let Some(env) = env([nothing(), nothing()]).await else { return };
    env.start().await;
    assert_eq!(env.wait().await, ("done".to_owned(), "The model ended without a conclusion.".to_owned()));
    assert!(env.heard()[1].contains("without saying anything"));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_full_context_goes_on_in_a_new_conversation() {
    let full = || ScriptedTurn::stops("model_context_window_exceeded");
    let Some(env) = env([asks("Opole"), full(), says("It is Opole.")]).await else { return };
    env.start().await;
    assert_eq!(env.wait().await.0, "done");
    assert_eq!(env.sessions().await, [Some("context_full".to_owned()), None]);
    assert_eq!(env.agent.openings(), 2);
    assert_eq!(env.model.inner.conversations()[2].messages().len(), 1);
    // One that is full from its first message on would never get anywhere.
    env.model.inner.push_turns([full()]);
    env.request("DELETE", "").await;
    env.resume().await;
    assert_eq!(env.wait().await.0, "round_failed");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_another_model_gets_a_conversation_of_its_own() {
    let Some(mut env) = env([asks("Opole")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let first = env.queued.take().remove(0);
    execute_run(&env.deps, &first.run_id).await.unwrap();
    let mut other = FakeProvider::conversing([says("It is Opole.")]);
    other.model = "fake-model-2".to_owned();
    env.serve(Arc::new(other));
    env.drive().await;
    assert_eq!(env.wait().await.0, "done");
    assert_eq!(env.sessions().await, [Some("model_changed".to_owned()), None]);
    let ended = &env.steps("runtime").await[1];
    assert_eq!((&ended["event"], &ended["reason"]), (&json!("session_ended"), &json!("model_changed")));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_local_model_keeps_rounds() {
    let Some(env) = env_with(FakeProvider::conversing([says("Opole.")]).local(), |a| a, &[]).await else {
        return;
    };
    env.start().await;
    let (reason, detail) = env.wait().await;
    assert_eq!(reason, "round_failed");
    assert!(detail.contains("can't hold a conversation"), "{detail}");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai012_a_policy_set_while_the_model_thinks_holds_for_the_next_turn() {
    let list = ScriptedTurn::calls([("evidence_list", json!({}))]);
    let Some(env) = env([list, says("Opole.")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let run = env.until_asked().await;
    env.sql(r#"UPDATE core."case" SET llm_policy = 'disabled'"#).await;
    assert_eq!(env.answered(run).await, "failed");
    env.drive().await;
    assert_eq!(env.heard().len(), 1);
    assert_eq!(env.wait().await.0, "round_failed");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn evd007_deleting_a_picture_takes_it_out_of_the_conversation() {
    let Some(env) = env([asks("Opole"), says("It is Opole."), says("Gone.")]).await else { return };
    env.runtime.start(&env.id).await.unwrap();
    let first = env.queued.take().remove(0);
    execute_run(&env.deps, &first.run_id).await.unwrap();
    let tool = env.queued.take().remove(0);
    execute_run(&env.deps, &tool.run_id).await.unwrap();
    // While the model looks at it.
    let run = env.until_asked().await;
    let mut conn = env.deps.db.begin().await.unwrap();
    tombstone_delete(&mut conn, &env.deps.store, &env.subject, &env.case_id, "asked to").await.unwrap();
    conn.commit().await.unwrap();
    env.answered(run).await;
    env.drive().await;

    assert_eq!(env.sessions().await[0].as_deref(), Some("evidence_deleted"));
    // Nothing of it is left, and the turn that was on its way isn't stored either.
    for table in ["message", "call", "picture"] {
        let sql = format!("SELECT count(*) FROM geoint.session_{table}");
        let left: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(env.db.owner().pool()).await.unwrap();
        assert_eq!(left, 0, "{table}");
    }
    let emptied = "SELECT count(*) FROM geoint.session WHERE opening = '{}'";
    assert_eq!(env.count(emptied).await, 1);
    // The next conversation would open with the picture, which is gone: the investigation says so.
    assert_eq!(env.wait().await.0, "round_failed");
    env.db.drop().await;
}

// ---------- the routes ----------

#[tokio::test(flavor = "multi_thread")]
async fn ai012_the_operator_reads_the_session_sets_its_budget_and_ends_it() {
    let Some(env) = env([asks("Opole"), says("It is Opole."), says("Again Opole.")]).await else { return };
    let (status, view) = env.request("GET", "").await;
    assert_eq!((status, &view["session"], &view["budget"]["max_usd"]), (200, &Value::Null, &json!(5.0)));
    assert_eq!(env.request("DELETE", "").await.0, 409);
    env.runtime.start(&env.id).await.unwrap();
    assert_eq!(env.request("DELETE", "").await.0, 409, "not while the agent runs");
    env.drive().await;

    let (_, view) = env.request("GET", "").await;
    assert_eq!((&view["session"]["messages"], &view["session"]["model"]), (&json!(4), &json!("fake-model")));
    assert_eq!(view["session"]["ended_at"], Value::Null);
    let (status, problem) = env.request("PATCH", r#"{"max_usd": -1}"#).await;
    assert_eq!(status, 422);
    assert!(problem["detail"].as_str().unwrap().starts_with("max_usd"), "{problem}");
    env.request("PATCH", r#"{"max_usd": 9, "max_minutes": 7}"#).await;
    let (_, view) = env.request("PATCH", r#"{"max_usd": null}"#).await;
    assert_eq!((&view["budget"]["max_usd"], &view["budget"]["max_minutes"]), (&json!(5.0), &json!(7)));

    let (status, view) = env.request("DELETE", "").await;
    assert_eq!((status, &view["session"]["ended_why"]), (200, &json!("operator")));
    env.resume().await;
    assert_eq!(env.agent.openings(), 2);
    assert_eq!(env.wait().await.1, "Again Opole.");
    let did: Vec<Value> = env.steps("operator").await.iter().map(|s| s["action"].clone()).collect();
    assert!(did.contains(&json!("session.budget")) && did.contains(&json!("session.end")), "{did:?}");
    let audited = "SELECT count(*) FROM core.audit_log WHERE action LIKE 'geoint.session.%'";
    assert_eq!(env.count(audited).await, 3);
    env.db.drop().await;
}
