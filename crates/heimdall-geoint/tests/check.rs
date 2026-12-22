//! The marks of a check (UI-008, 13 §11.3) through the routes, on a real database: saved clue by clue,
//! read back, listed in the verification bundle, and never seen by the solver.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes, tombstone_delete};
use heimdall_geoint::{GeointRoutes, NoAgent, router};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tower::ServiceExt;

struct Env {
    db: TestDatabase,
    store: FilesystemBlobStore,
    app: Router,
    case_id: String,
    subject: String,
    _dir: tempfile::TempDir,
}

fn png(colour: u8) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(40, 20, image::Rgb([colour, 0, 0]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

async fn env() -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let state = GeointRoutes {
        db: db.runtime(),
        store: store.clone(),
        default_budget: GeointRoutes::budget_of(&heimdall_core::config::GeointSettings::default()),
        agent: Arc::new(NoAgent),
    };
    let app = Router::new().nest("/api", router::<GeointRoutes>()).with_state(state);
    let mut env = Env { db, store, app, case_id: String::new(), subject: String::new(), _dir: dir };
    env.case_id = env.new_case().await;
    env.subject = env.upload(&env.case_id, png(1), "harbor.png").await;
    Some(env)
}

impl Env {
    async fn new_case(&self) -> String {
        let id = heimdall_core::new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Check')"#)
            .bind(&id)
            .execute(self.db.owner().pool())
            .await
            .unwrap();
        id
    }

    async fn upload(&self, case_id: &str, data: Vec<u8>, name: &str) -> String {
        let mut p = Provenance::new("upload", "operator");
        p.original_name = Some(name.to_owned());
        let mut tx = self.db.runtime().begin().await.unwrap();
        let item = capture_bytes(&mut tx, &self.store, case_id, data, &p).await.unwrap();
        tx.commit().await.unwrap();
        item.sha256.to_string()
    }

    async fn call(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, body: &Value) -> Value {
        let (status, answer) = self.call(method, path, body).await;
        assert!((200..300).contains(&status), "{method} {path}: {status} {answer}");
        answer
    }

    async fn investigation(&self) -> String {
        let path = format!("/cases/{}/geoint/investigations", self.case_id);
        id(&self.ok("POST", &path, &json!({"subject_sha256": self.subject})).await)
    }

    async fn clue(&self, inv: &str, body: Value) -> String {
        id(&self.ok("POST", &format!("/geoint/investigations/{inv}/clues"), &body).await)
    }

    async fn candidate(&self, inv: &str, supports: &[&String], contradicts: &[&String]) -> String {
        let body = json!({"geom": {"type": "Point", "coordinates": [10.0, 50.0]}, "radius_m": 100, "label": "Quay",
                          "supports": supports, "contradicts": contradicts});
        id(&self.ok("POST", &format!("/geoint/investigations/{inv}/candidates"), &body).await)
    }

    async fn mark(&self, candidate: &str, clue: &str, body: &Value) -> (u16, Value) {
        self.call("PUT", &format!("/geoint/candidates/{candidate}/marks/{clue}"), body).await
    }

    async fn marks(&self, candidate: &str) -> Vec<Value> {
        let answer = self.ok("GET", &format!("/geoint/candidates/{candidate}/marks"), &Value::Null).await;
        answer["items"].as_array().unwrap().clone()
    }

    async fn audited(&self) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT details FROM core.audit_log WHERE action = 'geoint.candidate.mark' ORDER BY id",
        )
        .fetch_all(self.db.owner().pool())
        .await
        .unwrap()
    }
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui008_marks_are_kept_per_clue_and_place_and_change_nothing_else() {
    let Some(env) = env().await else { return };
    let quay = env.upload(&env.case_id, png(2), "quay.png").await;
    let inv = env.investigation().await;
    let light = env.clue(&inv, json!({"type": "street_sign", "summary": "Banded lighthouse"})).await;
    let cranes = env.clue(&inv, json!({"type": "street_sign", "summary": "Two cranes"})).await;
    let place = env.candidate(&inv, &[&light], &[&cranes]).await;
    let other = env.candidate(&inv, &[&light], &[]).await;
    let state = format!("/geoint/investigations/{inv}");
    let before = env.ok("GET", &state, &Value::Null).await;
    assert_eq!(env.marks(&place).await, Vec::<Value>::new());

    // A region first, before anything is judged.
    let regions = json!({&env.subject: [0.1, 0.2, 0.3, 0.4], &quay: [0, 0, 0.5, 1]});
    let (status, drawn) =
        env.mark(&place, &light, &json!({"reference_sha256": quay, "regions": regions})).await;
    assert_eq!(status, 200, "{drawn}");
    assert_eq!((&drawn["verdict"], &drawn["marked_at"]), (&Value::Null, &Value::Null));
    assert_eq!(drawn["regions"], json!({&env.subject: [0.1, 0.2, 0.3, 0.4], &quay: [0.0, 0.0, 0.5, 1.0]}));
    assert_eq!(env.audited().await, Vec::<Value>::new(), "a region alone isn't audited");

    // Judged; then another region, which keeps the time of the verdict; then a changed mind.
    let judged = |verdict: Value| json!({"verdict": verdict, "reference_sha256": quay, "regions": regions});
    let (_, same) = env.mark(&place, &light, &judged(json!("same"))).await;
    assert!(same["marked_at"].is_string());
    let (_, moved) =
        env.mark(&place, &light, &json!({"verdict": "same", "reference_sha256": quay, "regions": {}})).await;
    assert_eq!(moved["marked_at"], same["marked_at"]);
    assert_eq!(moved["regions"], json!({}));
    let (_, differs) = env.mark(&place, &light, &judged(json!("different"))).await;
    assert_ne!(differs["marked_at"], same["marked_at"]);
    // Judged without a picture, and taken off again.
    env.mark(&place, &cranes, &json!({"verdict": "cant_tell"})).await;
    let (_, off) = env.mark(&place, &cranes, &json!({})).await;
    assert_eq!((&off["verdict"], &off["marked_at"]), (&Value::Null, &Value::Null));

    let kept = env.marks(&place).await;
    assert_eq!(kept.len(), 2);
    assert_eq!(kept.iter().find(|m| m["clue_id"] == json!(light)), Some(&differs));
    assert_eq!(env.marks(&other).await, Vec::<Value>::new(), "the same clue on another place is its own");
    let said: Vec<(Value, Value)> =
        env.audited().await.iter().map(|d| (d["clue_id"].clone(), d["verdict"].clone())).collect();
    let audited = |clue: &String, verdict: Value| (json!(clue), verdict);
    assert_eq!(
        said,
        [
            audited(&light, json!("same")),
            audited(&light, json!("different")),
            audited(&cranes, json!("cant_tell")),
            audited(&cranes, Value::Null),
        ]
    );
    // The solver's score, the clues, the trail and the investigation's own time are as they were.
    assert_eq!(env.ok("GET", &state, &Value::Null).await, before);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui008_a_mark_that_makes_no_sense_is_refused() {
    let Some(env) = env().await else { return };
    let elsewhere = env.new_case().await;
    let foreign = env.upload(&elsewhere, png(3), "foreign.png").await;
    let gone = env.upload(&env.case_id, png(4), "gone.png").await;
    let inv = env.investigation().await;
    let clue = env.clue(&inv, json!({"type": "street_sign", "summary": "Sign"})).await;
    let loose = env.clue(&inv, json!({"type": "street_sign", "summary": "Not about the place"})).await;
    let place = env.candidate(&inv, &[&clue], &[]).await;

    for (body, field) in [
        (json!({"verdict": "maybe"}), "verdict"),
        (json!({"reference_sha256": "abc"}), "reference_sha256"),
        (json!({"regions": []}), "regions"),
        (json!({"regions": {"abc": [0, 0, 1, 1]}}), "abc"),
        (json!({"regions": {&env.subject: null}}), "valid list"),
        (json!({"regions": {&env.subject: [0, 0, 1]}}), "at least 4 items"),
        (json!({"regions": {&env.subject: [0.5, 0, 0.5, 1]}}), "x0 < x1"),
        (json!({"regions": {&env.subject: [0, 0, 1.5, 1]}}), "less than or equal to 1"),
        (json!({"score": 1}), "score"),
    ] {
        let (status, answer) = env.mark(&place, &clue, &body).await;
        assert_eq!(status, 422, "{body}: {answer}");
        assert!(answer.to_string().contains(field), "{body}: {answer}");
    }
    let many: serde_json::Map<String, Value> =
        (0..101).map(|i| (format!("{i:064x}"), json!([0, 0, 1, 1]))).collect();
    let (status, answer) = env.mark(&place, &clue, &json!({"regions": many})).await;
    assert_eq!(status, 422);
    assert!(answer.to_string().contains("at most 100 items"), "{answer}");
    for (body, detail) in [
        (json!({"reference_sha256": env.subject}), "the reference is the subject itself".to_owned()),
        (json!({"reference_sha256": foreign}), format!("{foreign} is not evidence of this case")),
        (json!({"regions": {&foreign: [0, 0, 1, 1]}}), format!("{foreign} is not evidence of this case")),
    ] {
        let (status, answer) = env.mark(&place, &clue, &body).await;
        assert_eq!((status, &answer["detail"]), (422, &json!(detail)));
    }
    assert_eq!(env.mark(&place, &loose, &json!({"verdict": "same"})).await.0, 404);
    assert_eq!(env.mark("01JF0000000000000000000000", &clue, &json!({})).await.0, 404);
    assert_eq!(env.call("GET", "/geoint/candidates/nope/marks", &Value::Null).await.0, 404);
    assert_eq!(env.marks(&place).await, Vec::<Value>::new());

    // What it was compared with may have been deleted since: the mark can still be changed.
    let against = |verdict: &str| json!({"verdict": verdict, "reference_sha256": gone});
    assert_eq!(env.mark(&place, &clue, &against("same")).await.0, 200);
    let mut tx = env.db.runtime().begin().await.unwrap();
    tombstone_delete(&mut tx, &env.store, &gone, &env.case_id, "test").await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(env.mark(&place, &clue, &against("different")).await.0, 200);

    env.ok("PATCH", &format!("/geoint/investigations/{inv}"), &json!({"status": "closed"})).await;
    let (status, answer) = env.mark(&place, &clue, &against("same")).await;
    assert_eq!(status, 409, "{answer}");
    assert_eq!(env.marks(&place).await[0]["verdict"], "different");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui008_geo012_the_bundle_lists_every_mark_and_waits_for_the_last() {
    let Some(env) = env().await else { return };
    let quay = env.upload(&env.case_id, png(2), "quay.png").await;
    let view = env.upload(&env.case_id, png(3), "view.png").await;
    let frame = env.upload(&env.case_id, png(4), "frame.png").await;
    let inv = env.investigation().await;
    let clue = |summary: &str, more: Value| {
        let mut body = json!({"type": "street_sign", "summary": summary});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    let light = env.clue(&inv, clue("Banded lighthouse", json!({"bbox": [0.5, 0.25, 0.75, 0.5]}))).await;
    let palms = env.clue(&inv, clue("Palm trees", json!({}))).await;
    let cranes = env.clue(&inv, clue("Two cranes", json!({"frame_sha256": frame}))).await;
    let pier = env.clue(&inv, clue("Curved pier", json!({}))).await;
    let place = env.candidate(&inv, &[&pier, &light, &palms], &[&cranes]).await;
    // Rejected by the operator: it isn't asked about.
    env.ok("POST", &format!("/geoint/clues/{palms}/decide"), &json!({"status": "rejected"})).await;

    let confirm = format!("/geoint/candidates/{place}/confirm-with-bundle");
    let body = json!({"reference_sha256": quay, "note": "The pier bends the same way."});
    let refused = |answer: (u16, Value)| (answer.0, answer.1["detail"].as_str().unwrap().to_owned());
    let count = "SELECT count(*) FROM evidence.item";
    let items: i64 = sqlx::query_scalar(count).fetch_one(env.db.owner().pool()).await.unwrap();
    let said =
        |n: &str| (409, format!("{n} marked yet; mark each one as same, different or can't tell first"));
    assert_eq!(refused(env.call("POST", &confirm, &body).await), said("3 clues aren't"));

    let regions =
        json!({&env.subject: [0.4, 0.2, 0.8, 0.6], &quay: [0.1, 0.1, 0.2, 0.2], &view: [0, 0, 1, 1]});
    let mark = json!({"verdict": "same", "reference_sha256": quay, "regions": regions});
    assert_eq!(env.mark(&place, &light, &mark).await.0, 200);
    let mark =
        json!({"verdict": "different", "reference_sha256": view, "regions": {&frame: [0, 0, 0.5, 0.5]}});
    assert_eq!(env.mark(&place, &cranes, &mark).await.0, 200);
    // Drawn but not judged is not marked.
    let drawn = json!({"regions": {&env.subject: [0, 0, 1, 1]}});
    assert_eq!(env.mark(&place, &pier, &drawn).await.0, 200);
    assert_eq!(refused(env.call("POST", &confirm, &body).await), said("1 clue isn't"));
    let after: i64 = sqlx::query_scalar(count).fetch_one(env.db.owner().pool()).await.unwrap();
    assert_eq!(after, items, "a refusal leaves nothing behind");

    assert_eq!(env.mark(&place, &pier, &json!({"verdict": "cant_tell"})).await.0, 200);
    let answer = env.ok("POST", &confirm, &body).await;
    let sha256 = answer["bundle"]["sha256"].as_str().unwrap();
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(env.store.path(sha256).unwrap()).unwrap()).unwrap();
    assert_eq!(manifest["version"], 2);
    assert_eq!(manifest["note"], "The pier bends the same way.");
    let mut marks = manifest["marks"].clone();
    for mark in marks.as_array_mut().unwrap() {
        assert!(mark.as_object_mut().unwrap().remove("marked_at").unwrap().is_string());
    }
    let listed = |clue: &str, summary: &str, side: &str, verdict: &str, subject: Value, reference: Value| {
        json!({"clue_id": clue, "type": "street_sign", "summary": summary, "origin": "operator", "side": side,
               "verdict": verdict, "subject": subject, "reference": reference})
    };
    // In the investigation's order, with the region drawn for the check over the clue's own.
    assert_eq!(
        marks,
        json!([
            listed(
                &light,
                "Banded lighthouse",
                "supports",
                "same",
                json!({"sha256": env.subject, "region": [0.4, 0.2, 0.8, 0.6]}),
                json!({"sha256": quay, "name": "quay.png", "region": [0.1, 0.1, 0.2, 0.2]}),
            ),
            listed(
                &cranes,
                "Two cranes",
                "contradicts",
                "different",
                json!({"sha256": frame, "region": [0.0, 0.0, 0.5, 0.5]}),
                json!({"sha256": view, "name": "view.png", "region": null}),
            ),
            listed(
                &pier,
                "Curved pier",
                "supports",
                "cant_tell",
                json!({"sha256": env.subject, "region": null}),
                Value::Null,
            ),
        ])
    );
    let state = env.ok("GET", &format!("/geoint/investigations/{inv}"), &Value::Null).await;
    assert_eq!(
        state["steps"].as_array().unwrap().last().unwrap()["payload"]["marks"],
        json!([
            {"clue_id": light, "verdict": "same"},
            {"clue_id": cranes, "verdict": "different"},
            {"clue_id": pier, "verdict": "cant_tell"},
        ])
    );
    // The bundle holds them now; they stay readable and no longer change.
    let (status, late) = env.mark(&place, &pier, &json!({"verdict": "same"})).await;
    assert_eq!((status, &late["detail"]), (409, &json!("the candidate is already confirmed")));
    assert_eq!(env.marks(&place).await.len(), 3);
    env.db.drop().await;
}
