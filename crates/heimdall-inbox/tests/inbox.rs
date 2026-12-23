//! UI-007 on a real database: what waits, runs and ended, through the route. Skipped without the
//! test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

#[derive(Clone)]
struct State(Database);

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.0.clone()
    }
}

async fn get(db: &Database, uri: &str) -> (u16, Value) {
    let app: Router = Router::new().nest("/api", heimdall_inbox::router()).with_state(State(db.clone()));
    let response = app.oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

/// The inbox since the start of the seeded day, held to the crate's OpenAPI part.
async fn inbox(db: &Database) -> Value {
    let (status, answer) = get(db, "/api/inbox?since=2026-12-01T00:00:00Z").await;
    assert_eq!(status, 200, "{answer}");
    let schema = json!({"$ref": "#/components/schemas/InboxOut"});
    check(&heimdall_inbox::routes::openapi(), &schema, &answer, "answer");
    answer
}

/// Checks `value` against a schema of the document: every required key, no key it doesn't name, and
/// the types and enums it uses.
fn check(document: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return check(document, &document["components"]["schemas"][name], value, at);
    }
    if schema["oneOf"].is_array() {
        let kind = value["kind"].as_str().unwrap();
        return check(document, &json!({"$ref": schema["discriminator"]["mapping"][kind]}), value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null());
        return check(document, wanted.unwrap_or_else(|| panic!("{at}: {value}")), value, at);
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value} isn't one of {values:?}");
    }
    match schema["type"].as_str().unwrap_or_else(|| panic!("{at}: a schema without a type")) {
        "null" => assert!(value.is_null(), "{at}"),
        "integer" => assert!(value.is_i64(), "{at}: {value}"),
        "number" => assert!(value.is_number(), "{at}: {value}"),
        "string" => assert!(value.is_string(), "{at}: {value}"),
        "array" => {
            for (n, v) in value.as_array().unwrap().iter().enumerate() {
                check(document, &schema["items"], v, &format!("{at}[{n}]"));
            }
        }
        "object" => {
            for name in schema["required"].as_array().into_iter().flatten() {
                assert!(value.get(name.as_str().unwrap()).is_some(), "{at}: no {name}");
            }
            for (name, v) in value.as_object().unwrap() {
                let field = schema["properties"].get(name).or_else(|| schema.get("additionalProperties"));
                let field = field.unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check(document, field, v, &format!("{at}.{name}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect()
}

struct Seed(PgPool);

impl Seed {
    async fn sql(&self, sql: &'static str, args: &[&str]) {
        let mut query = sqlx::query(sql);
        for arg in args {
            query = query.bind((*arg).to_owned());
        }
        query.execute(&self.0).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    async fn case(&self, id: &str, title: &str, status: &str) {
        self.sql(r#"INSERT INTO core."case" (id, title, status) VALUES ($1, $2, $3)"#, &[id, title, status])
            .await;
    }

    async fn photo(&self, sha: &str, case: &str, name: &str) {
        self.sql(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin)
             VALUES ($1, $2, 1, 'image/webp', $3, now(), 'upload')",
            &[sha, case, name],
        )
        .await;
    }

    /// A job made at `at` that ended at `end`; `""` for no end or investigation.
    async fn job(
        &self,
        id: &str,
        case: &str,
        status: &str,
        (at, end): (&str, &str),
        inv: &str,
        input: &Value,
    ) {
        self.sql(
            "INSERT INTO jobs.job (id, case_id, status, created_at, finished_at, investigation_id, input)
             VALUES ($1, $2, $3, $4::text::timestamptz, nullif($5, '')::timestamptz, nullif($6, ''), $7::text::jsonb)",
            &[id, case, status, at, end, inv, &input.to_string()],
        )
        .await;
    }

    async fn run(&self, id: &str, job: &str, adapter: &str, status: &str, input: &Value) {
        self.sql(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue)
             VALUES ($1, $2, $3, '1', 'h', $5::text::jsonb, $4, 'http')",
            &[id, job, adapter, status, &input.to_string()],
        )
        .await;
    }

    /// What `ctx.needs_human` writes with the run's status.
    async fn asked(&self, job: &str, run: &str, at: &str, reason: &str) {
        let payload = json!({"status": "needs_human", "reason": reason, "timeout_s": 600});
        self.sql(
            "INSERT INTO jobs.run_event (job_id, run_id, ts, type, payload)
             VALUES ($1, $2, $3::text::timestamptz, 'run_status', $4::text::jsonb)",
            &[job, run, at, &payload.to_string()],
        )
        .await;
    }

    async fn investigation(&self, id: &str, case: &str, subject: &str, status: &str, agent: &Value) {
        self.sql(
            "INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, title, status, budget,
                                               agent, updated_at)
             VALUES ($1, $2, $3, 'image', 'Where is ' || $1, $4, '{}', $5::text::jsonb, '2026-12-02T12:00:00Z')",
            &[id, case, subject, status, &agent.to_string()],
        )
        .await;
    }

    async fn candidate(&self, id: &str, inv: &str, status: &str, rank: &str, score: &str) {
        self.sql(
            "INSERT INTO geoint.candidate (id, investigation_id, geom, label, status, rank, score, origin)
             VALUES ($1, $2, ST_SetSRID(ST_MakePoint(4.4, 51.9), 4326), 'Quay ' || $1, $3,
                     nullif($4, '')::int, nullif($5, '')::real, 'ai')",
            &[id, inv, status, rank, score],
        )
        .await;
    }

    async fn entity(&self, id: &str, case: &str, schema: &str) {
        self.sql(
            "INSERT INTO graph.entity (id, case_id, schema, base_schema, caption) VALUES ($1, $2, $3, $3, 'The ' || $1)",
            &[id, case, schema],
        )
        .await;
    }

    async fn statement(&self, entity: &str, case: &str, run: &str, origin: &str, ai_status: &str, at: &str) {
        self.sql(
            "INSERT INTO graph.statement (key, entity_id, case_id, prop, prop_type, value, origin, adapter, run_id,
                                          ai_status, observed_at, first_seen, last_seen)
             VALUES (left(gen_random_uuid()::text, 40), $1, $2, 'name', 'name', $1, $4, 'ai_extract', $3,
                     nullif($5, ''), $6::text::timestamptz, $6::text::timestamptz, $6::text::timestamptz)",
            &[entity, case, run, origin, ai_status, at],
        )
        .await;
    }

    async fn suggestion(&self, id: &str, case: &str, a: &str, b: &str, status: &str) {
        self.sql(
            "INSERT INTO graph.merge_suggestion (id, case_id, entity_a, entity_b, reason, score, status, created_at)
             VALUES ($1, $2, $3, $4, 'same name and country', 0.5, $5, '2026-12-02T08:00:00Z')",
            &[id, case, a, b, status],
        )
        .await;
    }
}

async fn seeded(db: &Database) -> Seed {
    let seed = Seed(db.pool().clone());
    seed.case("c1", "Port Verra", "open").await;
    seed.case("c2", "Rooftop video", "open").await;
    seed.case("old", "Put away", "archived").await;
    seed
}

#[tokio::test]
async fn ui007_a_run_that_needs_a_person_waits_with_its_reason_and_deadline() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    let (photo, other) = ("a".repeat(64), "b".repeat(64));
    seed.photo(&photo, "c1", "harbor.webp").await;
    let none = json!({});

    // Stopped twice: the second time counts. Another run of the same job still works.
    let input = json!({"frame_sha256": photo});
    let each = json!({"each": [{"frame_sha256": photo}, {"frame_sha256": other}]});
    seed.job("j1", "c1", "running", ("2026-12-02T09:00:00Z", ""), "", &each).await;
    seed.run("r1", "j1", "revimg_yandex", "needs_human", &input).await;
    seed.run("r2", "j1", "revimg_tineye", "running", &input).await;
    seed.run("r3", "j1", "revimg_tineye", "succeeded", &input).await;
    seed.asked("j1", "r1", "2026-12-02T09:01:00Z", "first page").await;
    seed.asked("j1", "r1", "2026-12-02T09:20:00Z", "second page").await;
    seed.asked("j1", "r3", "2026-12-02T09:30:00Z", "another run's").await;
    // In an archived case, asked earlier, and nothing else of its job is left to do.
    seed.job("j2", "old", "running", ("2026-12-02T08:00:00Z", ""), "", &none).await;
    seed.run("r4", "j2", "capture_page", "needs_human", &none).await;
    seed.asked("j2", "r4", "2026-12-02T08:01:00Z", "a check").await;
    // Being cancelled: nothing to do any more.
    seed.job("j3", "c1", "running", ("2026-12-02T07:00:00Z", ""), "", &none).await;
    seed.run("r5", "j3", "capture_page", "needs_human", &none).await;
    seed.sql("UPDATE jobs.job SET cancel_requested = true WHERE id = $1", &["j3"]).await;

    let answer = inbox(&db).await;
    assert_eq!(ids(&answer["waiting"]), ["run:r4", "run:r1"]);
    assert_eq!(answer["waiting_total"], 2);
    assert_eq!(
        answer["waiting"][1],
        json!({
            "kind": "run", "id": "run:r1", "case": {"id": "c1", "title": "Port Verra"},
            "since": "2026-12-02T09:20:00Z", "expires_at": "2026-12-02T09:30:00Z",
            "run_id": "r1", "job_id": "j1", "investigation_id": null, "adapter": "revimg_yandex",
            "reason": "second page",
            "about": {"evidence": {"sha256": photo, "name": "harbor.webp"}, "evidence_total": 1, "text": null},
        })
    );
    // The job goes on beside its stopped run; the one that only waits isn't running.
    assert_eq!(ids(&answer["running"]), ["job:j1"]);
    let job = &answer["running"][0];
    assert_eq!(job["adapters"], json!(["revimg_tineye", "revimg_yandex"]));
    assert_eq!((&job["runs"], &job["runs_ended"]), (&json!(3), &json!(1)));
    assert_eq!(job["about"]["evidence_total"], 2);
}

#[tokio::test]
async fn ui007_a_recipe_that_asks_for_a_choice_waits_and_is_not_running() {
    use heimdall_jobs::recipe::{Choice, Phase, Question, RecipeState};
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    let state = |phase| {
        let options = ["a", "b"].map(|c| Choice { value: c.repeat(64), label: "0:01.0".to_owned() });
        let (step, prompt) = ("frames".to_owned(), "Pick the frames to search.".to_owned());
        let question = Question { step, prompt, min: 1, max: 2, options: options.to_vec() };
        let state = RecipeState {
            phase,
            input: serde_json::Map::new(),
            steps: Vec::new(),
            question: (phase == Phase::Waiting).then_some(question),
        };
        serde_json::to_string(&state).unwrap()
    };
    let input = json!({"url": "https://video.example/1"});
    for (job, case, status, phase) in [
        ("j1", "c1", "running", Phase::Waiting),
        ("j2", "c1", "running", Phase::Running),
        ("j3", "c1", "cancelled", Phase::Cancelled),
        // Its answer would be refused.
        ("j4", "old", "running", Phase::Waiting),
    ] {
        seed.job(job, case, status, ("2026-12-02T09:00:00Z", ""), "", &input).await;
        seed.sql(
            "UPDATE jobs.job SET recipe = 'new_video', recipe_state = $2::text::jsonb WHERE id = $1",
            &[job, &state(phase)],
        )
        .await;
        let going = if phase == Phase::Running { "running" } else { "succeeded" };
        seed.run(&format!("r{job}"), job, "media_ingest", going, &input).await;
    }
    seed.sql(
        "INSERT INTO jobs.run_event (job_id, ts, type, payload)
         VALUES ($1, '2026-12-02T09:05:00Z', 'waiting_for_input', '{}')",
        &["j1"],
    )
    .await;

    let answer = inbox(&db).await;
    assert_eq!(answer["waiting_total"], 1);
    assert_eq!(
        answer["waiting"],
        json!([{
            "kind": "recipe", "id": "recipe:j1", "case": {"id": "c1", "title": "Port Verra"},
            "since": "2026-12-02T09:05:00Z", "job_id": "j1", "recipe": "new_video",
            "prompt": "Pick the frames to search.", "options": 2,
            "about": {"evidence": null, "evidence_total": 0, "text": "https://video.example/1"},
        }])
    );
    assert_eq!(ids(&answer["running"]), ["job:j2"]);
}

#[tokio::test]
async fn ui007_an_investigation_waits_with_its_reason_and_its_best_open_place() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    let photo = "a".repeat(64);
    seed.photo(&photo, "c1", "harbor.webp").await;
    seed.photo(&photo, "c2", "still.webp").await;
    seed.photo(&photo, "old", "harbor.webp").await;
    let wait = |reason: &str, since: &str, tools: Value| json!({"round": 3, "wait": {"reason": reason, "detail": "why", "tools": tools, "since": since}});
    let done = wait("done", "2026-12-02T10:00:00Z", json!([]));
    seed.investigation("done", "c1", &photo, "waiting", &done).await;
    seed.candidate("a", "done", "eliminated", "1", "0.9").await;
    seed.candidate("b", "done", "proposed", "3", "0.5").await;
    seed.candidate("c", "done", "proposed", "2", "0.25").await;
    seed.candidate("d", "done", "proposed", "", "").await;
    let mut held = wait("outside_tools", "2026-12-02T09:00:00+00:00", json!(["revimg_yandex"]));
    let call =
        |id: &str, state: &str| json!({"id": id, "round": 3, "tool": "t", "input": {}, "state": state});
    held["calls"] = json!([call("3.1", "held"), call("3.2", "held"), call("3.3", "requested")]);
    seed.investigation("held", "c2", &photo, "waiting", &held).await;
    // A state nobody can read still waits, since the investigation last changed.
    seed.investigation("odd", "c1", &photo, "waiting", &json!({"wait": {"reason": "new one"}})).await;
    seed.investigation("put-away", "old", &photo, "waiting", &done).await;
    seed.investigation("confirmed", "c1", &photo, "confirmed", &json!({})).await;
    // Those of a goal or a text (AI-009): a goal has no evidence.
    seed.investigation("goal", "c1", &photo, "waiting", &wait("plan", "2026-12-02T11:00:00Z", json!([])))
        .await;
    seed.sql(
        "UPDATE geoint.investigation SET subject_kind = 'goal', subject_sha256 = NULL, goal = 'Who?' WHERE id = $1",
        &["goal"],
    )
    .await;
    seed.investigation("post", "c1", &photo, "running", &json!({"round": 1, "phase": "round"})).await;
    seed.sql(
        "UPDATE geoint.investigation SET subject_kind = 'text', goal = 'Where?' WHERE id = $1",
        &["post"],
    )
    .await;
    seed.sql(
        "INSERT INTO geoint.step (investigation_id, seq, kind, payload, ts) VALUES
         ($1, 1, 'operator', '{\"action\": \"agent.start\"}', '2026-12-02T11:00:00Z'),
         ($1, 2, 'operator', '{\"action\": \"plan.approve\"}', '2026-12-02T11:10:00Z')",
        &["post"],
    )
    .await;

    // Two at work, one of them held up by a page only a person can pass.
    let at_work = json!({"round": 2, "phase": "tools"});
    seed.investigation("busy", "c1", &photo, "running", &at_work).await;
    seed.sql(
        "INSERT INTO geoint.step (investigation_id, seq, kind, payload, ts) VALUES
         ($1, 1, 'operator', '{\"action\": \"agent.start\"}', '2026-12-02T11:00:00Z'),
         ($1, 2, 'operator', '{\"action\": \"feedback\"}', '2026-12-02T11:30:00Z')",
        &["busy"],
    )
    .await;
    seed.investigation("stuck", "c1", &photo, "running", &at_work).await;
    seed.job("j1", "c1", "running", ("2026-12-02T11:00:00Z", ""), "stuck", &json!({})).await;
    seed.run("r1", "j1", "web_search", "needs_human", &json!({"query": "quay"})).await;
    // Its rounds and tool calls aren't jobs of their own.
    seed.job("j2", "c1", "running", ("2026-12-02T11:00:00Z", ""), "busy", &json!({})).await;
    seed.run("r2", "j2", "geo_overpass", "running", &json!({})).await;
    seed.job("j3", "c1", "failed", ("2026-12-02T11:00:00Z", "2026-12-02T11:01:00Z"), "busy", &json!({}))
        .await;

    let answer = inbox(&db).await;
    assert_eq!(
        ids(&answer["waiting"]),
        ["run:r1", "investigation:held", "investigation:done", "investigation:goal", "investigation:odd"]
    );
    assert_eq!(answer["waiting_total"], 5);
    let run = &answer["waiting"][0];
    assert_eq!((&run["investigation_id"], &run["about"]["text"]), (&json!("stuck"), &json!("quay")));
    let held = &answer["waiting"][1];
    assert_eq!((&held["reason"], &held["held_calls"]), (&json!("outside_tools"), &json!(2)));
    assert_eq!((&held["tools"], &held["leading"]), (&json!(["revimg_yandex"]), &Value::Null));
    // The same photo under the name this case gave it.
    assert_eq!(held["subject"], json!({"sha256": photo, "name": "still.webp"}));
    assert_eq!(
        answer["waiting"][2],
        json!({
            "kind": "investigation", "id": "investigation:done", "case": {"id": "c1", "title": "Port Verra"},
            "since": "2026-12-02T10:00:00Z", "investigation_id": "done", "title": "Where is done",
            "subject": {"sha256": photo, "name": "harbor.webp"}, "goal": null, "reason": "done", "detail": "why",
            "tools": [], "held_calls": 0, "open_candidates": 3,
            "leading": {"candidate_id": "c", "label": "Quay c", "score": 0.25},
        })
    );
    let goal = &answer["waiting"][3];
    assert_eq!((&goal["subject"], &goal["goal"]), (&Value::Null, &json!("Who?")));
    assert_eq!(goal["reason"], "plan");
    let odd = &answer["waiting"][4];
    assert_eq!((&odd["reason"], &odd["since"]), (&Value::Null, &json!("2026-12-02T12:00:00Z")));

    assert_eq!(ids(&answer["running"]), ["investigation:busy", "investigation:post"]);
    let post = &answer["running"][1];
    assert_eq!((&post["goal"], &post["since"]), (&json!("Where?"), &json!("2026-12-02T11:10:00Z")));
    assert_eq!(post["subject"], json!({"sha256": photo, "name": "harbor.webp"}));
    let busy = &answer["running"][0];
    assert_eq!((&busy["since"], &busy["phase"]), (&json!("2026-12-02T11:00:00Z"), &json!("tools")));
    assert_eq!(answer["finished_total"], 0);
}

#[tokio::test]
async fn ui007_proposals_wait_by_run_and_merge_suggestions_one_by_one() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    let page = "a".repeat(64);
    seed.photo(&page, "c1", "capture.txt").await;
    let input = json!({"evidence_sha256": page});
    let (early, late) = ("2026-12-02T09:00:00Z", "2026-12-02T10:00:00Z");
    seed.job("j1", "c1", "succeeded", ("2026-11-02T09:00:00Z", "2026-11-02T09:01:00Z"), "", &input).await;
    seed.run("r1", "j1", "ai_extract", "succeeded", &input).await;
    // One by the agent of an investigation (AI-009).
    seed.photo(&page, "c2", "capture.txt").await;
    seed.investigation("inv", "c2", &page, "open", &json!({})).await;
    for (job, run, case, inv) in [("j0", "r0", "c2", "inv"), ("j9", "r9", "old", "")] {
        seed.job(job, case, "succeeded", (early, early), inv, &json!({})).await;
        seed.run(run, job, "ai_extract", "succeeded", &json!({})).await;
    }
    for (id, case, schema) in [
        ("e1", "c1", "UserAccount"),
        ("e2", "c1", "Address"),
        ("e3", "c1", "Address"),
        ("e4", "c1", "Person"),
        ("e5", "c1", "Person"),
        ("x1", "c2", "Person"),
        ("o1", "old", "Person"),
        ("o2", "old", "Person"),
    ] {
        seed.entity(id, case, schema).await;
    }
    for (entity, at) in [("e3", late), ("e1", late), ("e2", early), ("e2", late)] {
        seed.statement(entity, "c1", "r1", "ai", "proposed", at).await;
    }
    // Decided, stated by a tool, withdrawn, or in an archived case.
    seed.statement("e4", "c1", "r1", "ai", "accepted", early).await;
    seed.statement("e4", "c1", "r1", "adapter", "", early).await;
    seed.statement("e5", "c1", "r1", "ai", "proposed", early).await;
    seed.sql("UPDATE graph.statement SET retracted_at = now() WHERE entity_id = $1", &["e5"]).await;
    seed.statement("o1", "old", "r9", "ai", "proposed", early).await;
    seed.statement("x1", "c2", "r0", "ai", "proposed", late).await;

    seed.suggestion("s1", "c1", "e4", "e5", "open").await;
    seed.suggestion("s2", "c1", "e1", "e4", "rejected").await;
    seed.suggestion("s3", "c1", "e2", "e3", "open").await;
    seed.suggestion("s4", "old", "o1", "o2", "open").await;
    seed.sql("UPDATE graph.entity SET merged_into = 'e2' WHERE id = $1", &["e3"]).await;

    let answer = inbox(&db).await;
    assert_eq!(ids(&answer["waiting"]), ["proposals:r1", "proposals:r0", "merge:s1"]);
    assert_eq!(
        answer["waiting"][0],
        json!({
            "kind": "proposals", "id": "proposals:r1", "case": {"id": "c1", "title": "Port Verra"},
            "since": early, "run_id": "r1", "job_id": "j1", "investigation_id": null,
            "adapter": "ai_extract",
            "about": {"evidence": {"sha256": page, "name": "capture.txt"}, "evidence_total": 1, "text": null},
            "proposal_ids": ["r1.e1", "r1.e2", "r1.e3"], "schemas": {"Address": 2, "UserAccount": 1},
            "statements": 4,
        })
    );
    assert_eq!(answer["waiting"][1]["investigation_id"], "inv");
    // The same proposals the case's own list has.
    let mut conn = db.acquire().await.unwrap();
    let mut listed: Vec<String> = heimdall_graph::proposals::list_proposals(&mut conn, "c1", 500)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    listed.sort();
    assert_eq!(answer["waiting"][0]["proposal_ids"], json!(listed));

    assert_eq!(
        answer["waiting"][2],
        json!({
            "kind": "merge", "id": "merge:s1", "case": {"id": "c1", "title": "Port Verra"},
            "since": "2026-12-02T08:00:00Z", "suggestion_id": "s1", "reason": "same name and country",
            "score": 0.5, "a": {"id": "e4", "schema": "Person", "caption": "The e4"},
            "b": {"id": "e5", "schema": "Person", "caption": "The e5"},
        })
    );
}

#[tokio::test]
async fn core009_unseen_alerts_wait_by_monitor_and_checks_are_not_listed() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    let (early, late) = ("2026-12-02T09:00:00Z", "2026-12-02T10:00:00Z");
    seed.sql(
        "INSERT INTO monitors.monitor (id, case_id, name, adapter, input, every_s, severity, next_run_at)
         VALUES ($1, 'c1', 'Quay', 'web_search', '{}', 3600, 'info', now())",
        &["m1"],
    )
    .await;
    for (id, monitor, case, kind, severity, key, at, seen) in [
        ("a1", "m1", "c1", "changes", "warning", "", early, ""),
        ("a2", "m1", "c1", "changes", "info", "", late, ""),
        ("a3", "m1", "c1", "changes", "critical", "", late, late),
        ("a4", "", "", "integrity", "critical", "integrity:blobs", late, ""),
        // Its monitor is deleted.
        ("a5", "", "c2", "changes", "info", "", early, ""),
        ("a6", "", "old", "changes", "critical", "", early, ""),
        // What happens in one area (GEO-007) is one thing.
        ("a7", "", "c2", "area", "info", "", "2026-12-02T08:00:00Z", ""),
        ("a8", "", "c2", "area", "info", "", "2026-12-02T08:05:00Z", ""),
    ] {
        seed.sql(
            "INSERT INTO monitors.alert (id, monitor_id, case_id, kind, severity, dedupe_key, ts, seen_at, title)
             VALUES ($1, nullif($2, ''), nullif($3, ''), $4, $5, nullif($6, ''), $7::text::timestamptz,
                     nullif($8, '')::timestamptz, 'Alert ' || $1)",
            &[id, monitor, case, kind, severity, key, at, seen],
        )
        .await;
    }
    seed.sql(
        "UPDATE monitors.alert SET payload = jsonb_build_object('area_id', $1::text) WHERE kind = 'area'",
        &["AREA"],
    )
    .await;
    for (job, status, end) in [("j1", "running", ""), ("j2", "failed", late)] {
        seed.job(job, "c1", status, (early, end), "", &json!({})).await;
        seed.run(&format!("r{job}"), job, "web_search", status, &json!({})).await;
        seed.sql("UPDATE jobs.job SET recipe = 'monitor' WHERE id = $1", &[job]).await;
    }

    let answer = inbox(&db).await;
    assert_eq!(ids(&answer["waiting"]), ["alerts:integrity:blobs", "alerts:m1", "alerts:AREA", "alerts:a5"]);
    assert_eq!(answer["waiting"][2]["alert_ids"], json!(["a8", "a7"]));
    assert_eq!(answer["waiting_total"], 4);
    assert_eq!(answer["waiting"][0]["case"], Value::Null);
    assert_eq!(
        answer["waiting"][1],
        json!({
            "kind": "alerts", "id": "alerts:m1", "case": {"id": "c1", "title": "Port Verra"}, "since": late,
            "monitor_id": "m1", "alert_kind": "changes", "title": "Alert a2", "severity": "warning",
            "alert_ids": ["a2", "a1"], "alerts": 2,
        })
    );
    assert_eq!((&answer["running_total"], &answer["finished_total"]), (&json!(0), &json!(0)));
}

#[tokio::test]
async fn ui007_what_ended_is_listed_since_the_time_asked_for_with_its_failures() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    let lookup = json!({"domain": "port.example"});
    for (job, status, end) in [
        ("j1", "partial", "2026-12-02T09:00:00Z"),
        ("j2", "succeeded", "2026-12-02T10:00:00Z"),
        ("j3", "failed", "2026-11-30T23:59:59Z"),
        ("j4", "cancelled", "2026-12-01T00:00:01Z"),
    ] {
        seed.job(job, "c1", status, ("2026-11-30T09:00:00Z", end), "", &lookup).await;
    }
    seed.run("r1", "j1", "ti_crtsh", "succeeded", &lookup).await;
    seed.run("r2", "j1", "ti_rdap", "failed", &lookup).await;
    seed.sql(
        "UPDATE jobs.adapter_run SET error_class = 'RateLimited', error_message = repeat('é', 600) WHERE id = $1",
        &["r2"],
    )
    .await;
    for id in ["x1", "x2"] {
        seed.sql(
            "INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, 'r1', 'Cert', '{}')",
            &[id],
        )
        .await;
    }

    let answer = inbox(&db).await;
    assert_eq!(ids(&answer["finished"]), ["job:j2", "job:j1", "job:j4"]);
    assert_eq!((&answer["finished_total"], &answer["since"]), (&json!(3), &json!("2026-12-01T00:00:00Z")));
    let partial = &answer["finished"][1];
    assert_eq!((&partial["status"], &partial["results"]), (&json!("partial"), &json!(2)));
    assert_eq!(partial["adapters"], json!(["ti_crtsh", "ti_rdap"]));
    assert_eq!(partial["about"]["text"], "port.example");
    assert_eq!(
        partial["failures"],
        json!([{"run_id": "r2", "adapter": "ti_rdap", "error_class": "RateLimited", "error_message": "é".repeat(500)}])
    );
    assert_eq!((&answer["waiting_total"], &answer["running_total"]), (&json!(0), &json!(0)));

    // Without a time: the last day.
    seed.sql("UPDATE jobs.job SET finished_at = now() - interval '23 hours' WHERE id = $1", &["j3"]).await;
    seed.sql("UPDATE jobs.job SET finished_at = now() - interval '25 hours' WHERE id = $1", &["j2"]).await;
    let (_, day) = get(&db, "/api/inbox").await;
    assert!(ids(&day["finished"]).contains(&"job:j3"));
    assert!(!ids(&day["finished"]).contains(&"job:j2"));

    let (status, refused) = get(&db, "/api/inbox?since=yesterday").await;
    assert_eq!((status, &refused["errors"][0]["loc"]), (422, &json!(["query", "since"])));
}

#[tokio::test]
async fn ui007_a_long_list_is_cut_and_its_total_is_not() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let seed = seeded(&db).await;
    seed.sql(
        "INSERT INTO graph.entity (id, case_id, schema, base_schema)
         SELECT 'e' || lpad(n::text, 4, '0'), $1, 'Person', 'Person' FROM generate_series(1, 251) n",
        &["c1"],
    )
    .await;
    seed.sql(
        "INSERT INTO graph.merge_suggestion (id, case_id, entity_a, entity_b, reason, score)
         SELECT 's' || n, $1, 'e0001', 'e' || lpad(n::text, 4, '0'), 'same name', 0.4 FROM generate_series(2, 251) n",
        &["c1"],
    )
    .await;
    let answer = inbox(&db).await;
    assert_eq!(answer["waiting"].as_array().unwrap().len(), 200);
    assert_eq!(answer["waiting_total"], 250);
}
