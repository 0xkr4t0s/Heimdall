//! UI-011 through the routes: the tools that take an evidence item, why one can't run and how its
//! last run on the item ended; and the same last run beside an entity's pivots. The adapters are
//! stand-ins under the names of real ones, whose own tests are in their crates.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, DynAdapter, InputError, Registry, RunContext,
    RunSummary,
};
use heimdall_core::config::Settings;
use heimdall_evidence::blobstore::FilesystemBlobStore;
use heimdall_jobs::adapter_state::set_adapter_override;
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::evidence_tools::{Answers, answers};
use heimdall_jobs::queue::RecordingEnqueuer;
use heimdall_jobs::routes::JobsState;
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

const CASE: &str = "01JF0000000000000000000CA1";
const OTHER: &str = "01JF0000000000000000000CA2";

/// Any object; a `domain` is stored in lower case, as `ti_dns` stores it.
struct Any(Map<String, Value>);

impl AdapterInput for Any {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let mut input = raw.as_object().cloned().unwrap_or_default();
        if let Some(domain) = input.get("domain").and_then(Value::as_str).map(str::to_lowercase) {
            input.insert("domain".into(), json!(domain));
        }
        Ok(Self(input))
    }
    fn dump(&self) -> Option<Value> {
        Some(Value::Object(self.0.clone()))
    }
    fn json_schema() -> Value {
        json!({"type": "object"})
    }
}

struct Stand(AdapterMeta);

#[async_trait]
impl Adapter for Stand {
    type Input = Any;
    fn meta(&self) -> &AdapterMeta {
        &self.0
    }
    fn noisy(&self, _: &Any) -> bool {
        self.0.name == "media_loud"
    }
    async fn run(&self, _: &dyn RunContext, _: Any) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary::default())
    }
}

fn stand(name: &str, kind: &str, rest: &str) -> Arc<dyn DynAdapter> {
    let toml = format!(
        "name = \"{name}\"\nversion = \"1.0.0\"\nkind = \"{kind}\"\ntitle = \"The {name}\"\nsource_key = \"{name}\"\n{rest}\n\
         [rate_limit]\nrate = 1\nper_seconds = 1\nburst = 1\nconcurrency = 1\n[egress]\ndefault_route = \"direct\"\n"
    );
    Arc::new(Stand(AdapterMeta::from_toml(&toml).unwrap()))
}

struct Bench {
    db: TestDatabase,
    app: Router,
    _store: tempfile::TempDir,
}

impl Bench {
    async fn new() -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        let registry = Registry::new(
            vec![
                stand("ai_extract", "ai", ""),
                stand("fact_check", "api", "requires = [\"SOME_KEY\"]\n[pivot]\nText = \"evidence_sha256\""),
                stand("media_keyframes", "tool", "[pivot]\nVideo = \"video_sha256\""),
                stand("media_loud", "tool", "[pivot]\nEvidence = \"sha256\"\nImage = \"image\""),
                stand("media_ocr", "tool", "[pivot]\nImage = \"image_sha256\""),
                stand("revimg_a", "browser", "[pivot]\nImage = \"image_sha256\""),
                stand("ti_dns", "api", "[pivot]\nHdDomain = \"domain\""),
            ],
            &[],
        )
        .unwrap();
        let url = std::env::var("HEIMDALL_TEST_REDIS_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
        let client = redis::Client::open(url).unwrap();
        let store = tempfile::tempdir().unwrap();
        let state = JobsState {
            db: db.runtime(),
            redis: redis::aio::ConnectionManager::new(client.clone())
                .await
                .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait"),
            pubsub: client,
            enqueuer: Arc::new(RecordingEnqueuer::new()),
            registry: Arc::new(registry),
            settings: Arc::new(Settings::from_vars(Vec::<(String, String)>::new()).unwrap()),
            store: FilesystemBlobStore::new(store.path()).unwrap(),
            agent: Arc::new(NoAgent),
        };
        let bench = Self { db, app: heimdall_jobs::router(state), _store: store };
        for case in [CASE, OTHER] {
            bench
                .sql(&format!(
                    r#"INSERT INTO core."case" (id, title, description, status, noisy_actions, llm_policy, created_at, updated_at)
                       VALUES ('{case}', 'c', '', 'open', false, 'hosted', now(), now())"#
                ))
                .await;
        }
        Some(bench)
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).execute(self.db.owner().pool()).await.unwrap();
    }

    async fn item(&self, case: &str, digit: &str, mime: &str) -> String {
        let sha = digit.repeat(64);
        self.sql(&format!(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin)
             VALUES ('{sha}', '{case}', 1, '{mime}', now(), 'upload')"
        ))
        .await;
        sha
    }

    /// A run, in a job of its own, with results of these kinds.
    async fn run(&self, id: &str, case: &str, adapter: &str, input: Value, status: &str, results: &[Value]) {
        self.sql(&format!(
            "INSERT INTO jobs.job (id, case_id, input, status, created_at)
             VALUES ('job-{id}', '{case}', '{{}}', 'succeeded', '2026-12-23T05:00:00Z');
             INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue, attempts,
                                           error_class, error_message, finished_at)
             VALUES ('{id}', 'job-{id}', '{adapter}', '1.0.0', '', '{input}', '{status}', 'default', 1,
                     {error}, {error}, '2026-12-23T05:00:09Z')",
            error = if status == "failed" { "'Blocked'" } else { "NULL" },
        ))
        .await;
        for (n, r) in results.iter().enumerate() {
            sqlx::query("INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4)")
                .bind(format!("{id}-{n}"))
                .bind(id)
                .bind(r["kind"].as_str().unwrap())
                .bind(&r["is"])
                .execute(self.db.owner().pool())
                .await
                .unwrap();
        }
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    async fn tools(&self, sha: &str) -> Vec<Value> {
        let (status, body) = self.get(&format!("/evidence/{sha}/tools?case_id={CASE}")).await;
        assert_eq!(status, 200, "{body}");
        body["tools"].as_array().unwrap().clone()
    }

    async fn tool(&self, sha: &str, adapter: &str) -> Value {
        self.tools(sha).await.into_iter().find(|t| t["adapter"] == adapter).unwrap()
    }
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools.iter().map(|t| t["adapter"].as_str().unwrap()).collect()
}

#[test]
fn ui011_a_tool_says_which_question_it_answers() {
    for (adapter, expected) in [
        ("geo_streetview", Answers::Place),
        ("revimg_yandex", Answers::Find),
        ("fact_google", Answers::Find),
        ("media_keyframes", Answers::Find),
        ("media_ocr", Answers::Read),
        ("ai_extract", Answers::Read),
    ] {
        assert_eq!(answers(adapter), expected, "{adapter}");
    }
}

#[tokio::test]
async fn ui011_an_item_offers_the_tools_that_take_its_type() {
    let Some(bench) = Bench::new().await else { return };
    let image = bench.item(CASE, "a", "image/png").await;
    let tools = bench.tools(&image).await;
    assert_eq!(names(&tools), ["media_loud", "media_ocr", "revimg_a"]);
    assert_eq!(
        tools[2],
        json!({
            "adapter": "revimg_a", "title": "The revimg_a", "answers": "find", "input": {"image_sha256": image},
            "recipe": null, "blocked": null, "last_run": null,
        })
    );
    // The narrower of two kinds picks the field.
    assert_eq!(tools[0]["input"], json!({"image": image}));

    let video = bench.tools(&bench.item(CASE, "b", "video/mp4").await).await;
    assert_eq!(names(&video), ["media_keyframes", "media_loud"]);
    assert_eq!(video[0]["recipe"], "reverse_video_search");

    for (digit, mime) in [("c", "text/html"), ("d", "text/plain")] {
        let text = bench.tools(&bench.item(CASE, digit, mime).await).await;
        assert_eq!(names(&text), ["ai_extract", "fact_check", "media_loud"], "{mime}");
        assert_eq!(text[0]["recipe"], "entity_extraction");
    }
    // Extraction reads it, though it is no `Text` for a pivot.
    let xhtml = bench.tools(&bench.item(CASE, "e", "application/xhtml+xml").await).await;
    assert_eq!(names(&xhtml), ["ai_extract", "media_loud"]);
    let pdf = bench.tools(&bench.item(CASE, "f", "application/pdf").await).await;
    assert_eq!(names(&pdf), ["media_loud"]);
    bench.db.drop().await;
}

#[tokio::test]
async fn ui011_a_tool_that_cant_run_says_why() {
    let Some(bench) = Bench::new().await else { return };
    let text = bench.item(CASE, "a", "text/plain").await;
    let why = async |adapter: &str| bench.tool(&text, adapter).await["blocked"].clone();
    assert_eq!(why("ai_extract").await, Value::Null);
    assert_eq!(why("fact_check").await, "missing configuration: SOME_KEY");
    assert_eq!(why("media_loud").await, "needs noisy actions on for this case");

    bench.sql(r#"UPDATE core."case" SET noisy_actions = true, llm_policy = 'disabled'"#).await;
    assert_eq!(why("media_loud").await, Value::Null);
    assert_eq!(why("ai_extract").await, "AI is turned off for this case");
    let mut conn = bench.db.runtime().acquire().await.unwrap();
    set_adapter_override(&mut conn, "media_loud", Some(false), None).await.unwrap();
    drop(conn);
    assert_eq!(why("media_loud").await, "turned off");

    bench.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert_eq!(why("fact_check").await, "the case is archived");

    let missing = |query: &str| format!("/evidence/{text}/tools{query}");
    assert_eq!(bench.get(&missing("")).await.0, 200);
    assert_eq!(bench.get(&missing(&format!("?case_id={OTHER}"))).await.0, 404);
    bench.sql("UPDATE evidence.item SET deleted_at = now(), tombstone_reason = 'x'").await;
    assert_eq!(bench.get(&missing(&format!("?case_id={CASE}"))).await.0, 404);
    bench.db.drop().await;
}

#[tokio::test]
async fn ui011_a_tool_says_how_its_last_run_on_the_item_ended() {
    let Some(bench) = Bench::new().await else { return };
    let image = bench.item(CASE, "a", "image/png").await;
    let hit = json!({"kind": "RevImgHit", "is": {"page_url": "https://a.example"}});
    // Other settings make no difference; another picture, another case and an older run do.
    let input = json!({"image_sha256": image, "max_results": 5});
    bench.run("R1", CASE, "revimg_a", input.clone(), "failed", &[]).await;
    bench.run("R2", CASE, "revimg_a", input.clone(), "succeeded", &[hit.clone(), hit.clone()]).await;
    bench.run("R3", CASE, "revimg_a", json!({"image_sha256": "b".repeat(64)}), "running", &[]).await;
    bench.run("R4", OTHER, "revimg_a", input.clone(), "running", &[]).await;
    assert_eq!(
        bench.tool(&image, "revimg_a").await["last_run"],
        json!({
            "run_id": "R2", "job_id": "job-R2", "status": "succeeded", "error_class": null, "error_message": null,
            "created_at": "2026-12-23T05:00:00Z", "finished_at": "2026-12-23T05:00:09Z",
            "results": [{"kind": "RevImgHit", "count": 2, "found": 2, "says": []}],
        })
    );
    bench.run("R5", CASE, "revimg_a", input, "failed", &[]).await;
    let last = bench.tool(&image, "revimg_a").await["last_run"].clone();
    assert_eq!((&last["status"], &last["error_class"]), (&json!("failed"), &json!("Blocked")));
    assert_eq!(last["results"], json!([]));

    // A result that says there was nothing counts as nothing found.
    let results = [
        ("OcrText", json!({"text": " \n"}), 0, vec![]),
        ("OcrText", json!({"text": "Hafen"}), 1, vec![]),
        ("Transcript", json!({"text": ""}), 0, vec![]),
        ("Transcript", json!({"text": "", "own_model": "missing"}), 0, vec!["needs_model"]),
        ("Transcript", json!({"text": "নাম", "own_model": "used"}), 1, vec![]),
        ("ExtractionResult", json!({"entities": [{}, {}, {}]}), 3, vec![]),
        ("ExtractionResult", json!({"entities": []}), 0, vec![]),
        ("ExtractionResult", json!({}), 0, vec![]),
        ("ForensicCheck", json!({"regions": []}), 0, vec![]),
        ("ForensicCheck", json!({"regions": [{"label": "1"}]}), 1, vec![]),
        ("ContentCredentials", json!({"status": "none"}), 0, vec!["none"]),
        ("ContentCredentials", json!({"status": "invalid"}), 1, vec!["invalid"]),
        ("MediaMetadata", json!({"gps": null, "device": null, "created": null, "software": []}), 0, vec![]),
        (
            "MediaMetadata",
            json!({"gps": {"lat": 1}, "device": null, "created": {"value": "x"}, "software": ["GIMP"]}),
            1,
            vec!["position", "time", "software"],
        ),
    ];
    for (n, (kind, is, found, says)) in results.into_iter().enumerate() {
        let id = format!("S{n:02}");
        let result = json!({"kind": kind, "is": is});
        bench.run(&id, CASE, "media_ocr", json!({"image_sha256": image}), "succeeded", &[result]).await;
        assert_eq!(
            bench.tool(&image, "media_ocr").await["last_run"]["results"],
            json!([{"kind": kind, "count": 1, "found": found, "says": says}]),
            "{kind} {n}"
        );
    }
    bench.db.drop().await;
}

#[tokio::test]
async fn ui011_the_geolocation_in_progress_comes_with_the_tools() {
    let Some(bench) = Bench::new().await else { return };
    let image = bench.item(CASE, "a", "image/png").await;
    let read = async || {
        bench.get(&format!("/evidence/{image}/tools?case_id={CASE}")).await.1["investigation"].clone()
    };
    assert_eq!(read().await, Value::Null);
    bench.item(OTHER, "a", "image/png").await;
    let budget = r#"{"max_rounds": 8, "max_tool_calls": 40, "max_images": 60, "max_tokens": 100000}"#;
    for (id, case, status, day) in
        [("I1", CASE, "waiting", 1), ("I2", CASE, "closed", 2), ("I3", OTHER, "open", 3)]
    {
        bench
            .sql(&format!(
                "INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, status, budget, updated_at)
                 VALUES ('{id}', '{case}', '{image}', 'image', '{status}', '{budget}', '2026-12-0{day}')"
            ))
            .await;
    }
    let found = read().await;
    assert_eq!((&found["id"], &found["status"]), (&json!("I1"), &json!("waiting")));
    bench.sql("UPDATE geoint.investigation SET status = 'closed' WHERE id = 'I1'").await;
    assert_eq!(read().await["id"], "I2", "none is in progress, so the newest");
    bench.db.drop().await;
}

#[tokio::test]
async fn ui011_a_pivot_says_how_its_last_run_on_the_value_ended() {
    let Some(bench) = Bench::new().await else { return };
    bench
        .sql(&format!(
            "INSERT INTO graph.entity (id, case_id, schema, base_schema, caption)
             VALUES ('dom', '{CASE}', 'HdDomain', 'HdDomain', 'Example.com')"
        ))
        .await;
    let pivot = async || bench.get("/entities/dom/pivots").await.1[0].clone();
    // Left out, not null, where the tool has never run: what Python recorded stays the answer.
    assert_eq!(pivot().await.get("last_run"), None);
    // The run holds the domain as the tool writes it.
    let input = json!({"domain": "example.com", "types": ["A"]});
    bench.run("R1", CASE, "ti_dns", input, "succeeded", &[]).await;
    let found = pivot().await;
    assert_eq!(found["input"], json!({"domain": "Example.com"}));
    assert_eq!((&found["last_run"]["run_id"], &found["last_run"]["results"]), (&json!("R1"), &json!([])));
    bench.db.drop().await;
}
