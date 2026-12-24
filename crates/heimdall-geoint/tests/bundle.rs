//! Confirming with a verification bundle (GEO-012, 13 §7.1, 05 §2.9) through the route, on a real
//! database and blob store: what is captured, what cites it, and that a refusal leaves nothing.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes, tombstone_delete};
use heimdall_geoint::service::{self, GeointError, NewInvestigation, Writer};
use heimdall_geoint::{AgentHook, GeointRoutes, router};
use heimdall_geoint_types::{Budget, CandidateIn, ClueIn};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

#[derive(Default)]
struct StubAgent(Mutex<Vec<String>>);

impl AgentHook for StubAgent {
    fn advance<'a>(
        &'a self,
        id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), GeointError>> + Send + 'a>> {
        self.0.lock().unwrap().push(id.to_owned());
        Box::pin(async { Ok(()) })
    }
}

struct Env {
    db: TestDatabase,
    store: FilesystemBlobStore,
    agent: Arc<StubAgent>,
    app: Router,
    case_id: String,
    _dir: tempfile::TempDir,
}

fn png(w: u32, h: u32, colour: [u8; 3]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbImage::from_fn(
        w,
        h,
        |x, y| if x == 0 && y == 0 { image::Rgb([1, 2, 3]) } else { image::Rgb(colour) },
    )
    .write_to(&mut out, image::ImageFormat::Png)
    .unwrap();
    out.into_inner()
}

async fn env() -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let agent = Arc::new(StubAgent::default());
    let state = GeointRoutes {
        db: db.runtime(),
        store: store.clone(),
        default_budget: GeointRoutes::budget_of(&heimdall_core::config::GeointSettings::default()),
        agent: agent.clone(),
    };
    let app = Router::new().nest("/api", router::<GeointRoutes>()).with_state(state);
    let case_id = heimdall_core::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Bundle')"#)
        .bind(&case_id)
        .execute(db.owner().pool())
        .await
        .unwrap();
    Some(Env { db, store, agent, app, case_id, _dir: dir })
}

impl Env {
    async fn upload(&self, data: Vec<u8>, name: &str) -> String {
        let mut p = Provenance::new("upload", "operator");
        p.original_name = Some(name.to_owned());
        self.capture(data, &p).await
    }

    async fn capture(&self, data: Vec<u8>, p: &Provenance) -> String {
        let mut tx = self.db.runtime().begin().await.unwrap();
        let item = capture_bytes(&mut tx, &self.store, &self.case_id, data, p).await.unwrap();
        tx.commit().await.unwrap();
        item.sha256.to_string()
    }

    /// An investigation on `subject` with one clue and one candidate: (investigation, candidate).
    async fn open(&self, subject: &str) -> (String, String) {
        let mut tx = self.db.runtime().begin().await.unwrap();
        let new = NewInvestigation {
            subject_sha256: subject.to_owned(),
            subject_kind: None,
            title: String::new(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let budget = Budget { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400_000 };
        let inv = service::create_investigation(&mut tx, &self.case_id, &new, &budget).await.unwrap();
        let clue: ClueIn =
            serde_json::from_value(json!({"type": "street_sign", "summary": "Blue sign"})).unwrap();
        service::add_clues(&mut tx, &inv.id, &[clue], &Writer::operator(), None).await.unwrap();
        let cand: CandidateIn = serde_json::from_value(json!({
            "geom": {"type": "Point", "coordinates": [2.2945, 48.8584]}, "radius_m": 250, "label": "Tower",
        }))
        .unwrap();
        let cands = service::add_candidates(&mut tx, &inv.id, &[cand], &Writer::operator(), None, None)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        (inv.id, cands[0].id.clone())
    }

    async fn confirm(&self, candidate: &str, body: &Value) -> (u16, Value) {
        self.call("POST", &format!("/geoint/candidates/{candidate}/confirm-with-bundle"), body).await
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
        (status, serde_json::from_slice(&body).unwrap())
    }

    fn blob(&self, sha256: &str) -> Vec<u8> {
        std::fs::read(self.store.path(sha256).unwrap()).unwrap()
    }

    async fn count(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.db.owner().pool()).await.unwrap()
    }
}

fn part<'a>(bundle: &'a Value, role: &str) -> &'a Value {
    let parts = bundle["parts"].as_array().unwrap();
    parts.iter().find(|p| p["role"] == role).unwrap_or_else(|| panic!("no {role} in {parts:?}"))
}

fn sha(value: &Value) -> &str {
    value["sha256"].as_str().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geo012_a_location_is_confirmed_with_a_hashed_bundle_the_graph_cites() {
    let Some(env) = env().await else { return };
    let subject = env.upload(png(400, 200, [200, 10, 10]), "street.png").await;
    let mut view = Provenance::new("capture", "adapter:geo_streetview");
    view.adapter = Some("geo_streetview".to_owned());
    view.adapter_version = Some("1.0.0".to_owned());
    view.source_url = Some("https://maps.example/view".to_owned());
    view.transform = Some(json!({"capture_date": "2023-06"}).as_object().unwrap().clone());
    let reference = env.capture(png(800, 600, [10, 10, 200]), &view).await;
    let (inv, cand) = env.open(&subject).await;
    // The challenge pass's verdict: the last one that finished counts.
    for payload in [
        json!({"event": "challenge", "candidate_id": cand, "assessment": "older"}),
        json!({"event": "challenge", "candidate_id": cand, "assessment": "The kerb differs"}),
        json!({"event": "challenge", "candidate_id": cand, "error": "no answer"}),
        json!({"event": "challenge", "candidate_id": "another", "assessment": "not this one"}),
    ] {
        let payload: Map<String, Value> = payload.as_object().unwrap().clone();
        let mut tx = env.db.runtime().begin().await.unwrap();
        let mut row = service::locked(&mut tx, &inv).await.unwrap();
        service::add_step(&mut tx, &mut row, "runtime", payload, None, None, &service::Live::default())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let (status, answer) = env
        .confirm(
            &cand,
            &json!({"accuracy_m": 15, "subject_box": [0.25, 0.5, 0.75, 1.0], "reference_sha256": reference,
                    "reference_box": [0.0, 0.0, 0.5, 0.5], "note": " Same railing and kiosk. "}),
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    let bundle = &answer["bundle"];
    assert_eq!(answer["candidate"]["status"], "confirmed");
    assert_eq!(bundle["left_out"], json!([]));
    let roles: Vec<&str> =
        bundle["parts"].as_array().unwrap().iter().map(|p| p["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["subject_crop", "reference", "side_by_side", "trail"]);

    // Every part, and the manifest, is a blob under its own hash and a live item of the case.
    let manifest_sha = sha(bundle);
    for hash in bundle["parts"].as_array().unwrap().iter().map(sha).chain([manifest_sha]) {
        assert_eq!(hex::encode(Sha256::digest(env.blob(hash))), hash);
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM evidence.item WHERE sha256 = $1 AND case_id = $2 AND deleted_at IS NULL",
        )
        .bind(hash)
        .bind(&env.case_id)
        .fetch_one(env.db.owner().pool())
        .await
        .unwrap();
        assert_eq!(live, 1, "{hash}");
    }
    assert_eq!(sha(part(bundle, "reference")), reference);
    let crop = image::load_from_memory(&env.blob(sha(part(bundle, "subject_crop")))).unwrap();
    assert_eq!((crop.width(), crop.height()), (200, 100));
    let pair = image::load_from_memory(&env.blob(sha(part(bundle, "side_by_side")))).unwrap();
    // 200x100 enlarged 4 times; 400x300 enlarged 4 times fits 1600x1200.
    assert_eq!((pair.width(), pair.height()), (800 + 16 + 1600, 1200));

    // The manifest says what each part is and where it came from.
    let manifest: Value = serde_json::from_slice(&env.blob(manifest_sha)).unwrap();
    assert_eq!(manifest["type"], "geolocation_verification");
    assert_eq!(manifest["version"], 2);
    assert_eq!(manifest["marks"], json!([]), "the place has no clues");
    assert_eq!(
        manifest["location"],
        json!({"latitude": 48.8584, "longitude": 2.2945, "accuracy_m": 15.0, "label": "Tower"})
    );
    assert_eq!(manifest["note"], "Same railing and kiosk.");
    assert_eq!(manifest["challenge"]["assessment"], "The kerb differs");
    assert_eq!(manifest["subject"]["sha256"], json!(subject));
    assert_eq!(manifest["subject"]["name"], "street.png");
    assert_eq!(
        part(&manifest, "subject_crop")["box"],
        json!({"x": 100, "y": 100, "width": 200, "height": 100})
    );
    let shown = part(&manifest, "reference");
    assert_eq!(shown["adapter"], "geo_streetview");
    assert_eq!(shown["source_url"], "https://maps.example/view");
    assert_eq!(shown["transform"]["capture_date"], "2023-06");
    let sides = part(&manifest, "side_by_side");
    assert_eq!(sides["left"]["sha256"], part(&manifest, "subject_crop")["sha256"]);
    assert_eq!(sides["right"]["sha256"], json!(reference));
    assert_eq!(sides["right"]["box"], json!({"x": 0, "y": 0, "width": 400, "height": 300}));

    // The trail is the whole investigation as it stood before the confirmation.
    let trail: Value = serde_json::from_slice(&env.blob(sha(part(bundle, "trail")))).unwrap();
    assert_eq!(trail["investigation"]["id"], json!(inv));
    assert_eq!(trail["candidates"][0]["status"], "proposed");
    assert_eq!(trail["clues"][0]["summary"], "Blue sign");
    assert_eq!(trail["steps"].as_array().unwrap().len(), 8); // open, clue, candidate, solver, the four above
    assert_eq!(part(&manifest, "trail")["steps"], 8);

    // The parts are derived from the subject; the location and the trail's last step cite the manifest.
    let derived = env
        .count("SELECT count(*) FROM evidence.item WHERE origin = 'derived' AND transform->>'tool' = 'heimdall-geoint'")
        .await;
    assert_eq!(derived, 4);
    let cited: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT evidence_sha256 FROM graph.statement WHERE entity_id = $1")
            .bind(answer["candidate"]["entity_id"].as_str().unwrap())
            .fetch_all(env.db.owner().pool())
            .await
            .unwrap();
    assert_eq!(cited, [manifest_sha]);
    let mut conn = env.db.runtime().acquire().await.unwrap();
    let state = service::read_state(&mut conn, &inv, None, 200).await.unwrap();
    assert_eq!(state.investigation.status, "confirmed");
    let step = &state.steps.last().unwrap().payload;
    assert_eq!(step["action"], "candidate.confirm");
    assert_eq!(step["evidence_sha256"], json!(manifest_sha));
    assert_eq!(step["note"], "Same railing and kiosk.");
    assert_eq!(step["bundle"][2]["role"], "side_by_side");
    drop(conn);
    // Each capture is audited, and the agent was told to stop.
    let audited = env.count("SELECT count(*) FROM core.audit_log WHERE action = 'evidence.capture'").await;
    assert_eq!(audited, 2 + 4);
    assert_eq!(*env.agent.0.lock().unwrap(), [inv]);
    let (status, again) = env.confirm(&cand, &json!({})).await;
    assert_eq!((status, &again["detail"]), (409, &json!("the candidate is already confirmed")));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geo012_a_bundle_says_what_it_leaves_out() {
    let Some(env) = env().await else { return };
    // No reference and no region: the trail alone, and the manifest says so.
    let subject = env.upload(png(40, 20, [9, 9, 9]), "a.png").await;
    let (_, cand) = env.open(&subject).await;
    let (status, answer) = env.confirm(&cand, &json!({})).await;
    assert_eq!(status, 200, "{answer}");
    let left_out = |v: &Value| -> Vec<String> {
        let items = v["left_out"].as_array().unwrap();
        items
            .iter()
            .map(|x| format!("{}: {}", x["role"].as_str().unwrap(), x["why"].as_str().unwrap()))
            .collect()
    };
    let expected = [
        "subject_crop: no region of the subject was marked",
        "reference: no reference was chosen",
        "side_by_side: there is no reference to compare with",
    ];
    assert_eq!(left_out(&answer["bundle"]), expected);
    let manifest: Value = serde_json::from_slice(&env.blob(sha(&answer["bundle"]))).unwrap();
    assert_eq!(left_out(&manifest), expected);
    assert_eq!(manifest["location"]["accuracy_m"], 250.0); // the candidate's own radius
    assert_eq!(manifest["challenge"], Value::Null);

    // An OpenStreetMap extract is a reference too, only not one to put beside the picture.
    let extract = env.upload(br#"{"elements": [{"type": "node", "id": 1}]}"#.to_vec(), "osm.json").await;
    let (_, cand) = env.open(&subject).await;
    let (status, answer) =
        env.confirm(&cand, &json!({"reference_sha256": extract, "subject_box": [0, 0, 0.5, 0.5]})).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        left_out(&answer["bundle"]),
        ["side_by_side: the reference is application/json, not a picture"]
    );
    assert_eq!(sha(part(&answer["bundle"], "reference")), extract);

    // The whole pictures side by side.
    let photo = env.upload(png(30, 30, [90, 0, 0]), "b.png").await;
    let (_, cand) = env.open(&subject).await;
    let (status, answer) = env.confirm(&cand, &json!({"reference_sha256": photo})).await;
    assert_eq!(status, 200, "{answer}");
    let manifest: Value = serde_json::from_slice(&env.blob(sha(&answer["bundle"]))).unwrap();
    let sides = part(&manifest, "side_by_side");
    assert_eq!(sides["left"]["sha256"], json!(subject));
    assert_eq!(sides["right"]["box"], Value::Null);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geo012_a_refused_bundle_leaves_nothing_behind() {
    let Some(env) = env().await else { return };
    let subject = env.upload(png(40, 20, [9, 9, 9]), "a.png").await;
    let photo = env.upload(png(30, 30, [90, 0, 0]), "b.png").await;
    let note = env.upload(b"plain text, not a picture".to_vec(), "note.txt").await;
    let deleted = env.upload(png(31, 31, [90, 0, 0]), "gone.png").await;
    let mut tx = env.db.runtime().begin().await.unwrap();
    tombstone_delete(&mut tx, &env.store, &deleted, &env.case_id, "test").await.unwrap();
    tx.commit().await.unwrap();
    let (inv, cand) = env.open(&subject).await;
    let before = env.count("SELECT count(*) FROM evidence.item").await;

    let refused = |status: u16, body: Value, expected: &'static str| (status, body, expected);
    for (status, body, expected) in [
        refused(422, json!({"reference_sha256": subject}), "the reference is the subject itself"),
        refused(422, json!({"reference_box": [0, 0, 1, 1]}), "a region of the reference needs a reference"),
        refused(422, json!({"reference_sha256": "0".repeat(64)}), "is not live evidence of this case"),
        refused(422, json!({"reference_sha256": deleted}), "is not live evidence of this case"),
        refused(
            422,
            json!({"reference_sha256": note, "reference_box": [0, 0, 1, 1]}),
            "the reference has no region: it is text/plain, not a picture",
        ),
    ] {
        let (got, answer) = env.confirm(&cand, &body).await;
        assert_eq!(got, status, "{answer}");
        assert!(answer["detail"].as_str().unwrap().contains(expected), "{answer}");
    }
    for (body, field) in [
        (json!({"subject_box": [0.5, 0, 0.5, 1]}), "subject_box"),
        (json!({"subject_box": [0, 0, 1.5, 1]}), "subject_box"),
        (json!({"accuracy_m": 0}), "accuracy_m"),
        (json!({"evidence_sha256": subject}), "evidence_sha256"),
        (json!({"note": "x".repeat(2001)}), "note"),
    ] {
        let (got, answer) = env.confirm(&cand, &body).await;
        assert_eq!(got, 422, "{answer}");
        assert!(answer.to_string().contains(field), "{answer}");
    }
    // A file that changed on disk is not what was captured.
    let path = env.store.path(&photo).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, png(30, 30, [0, 90, 0])).unwrap();
    let (got, answer) = env.confirm(&cand, &json!({"reference_sha256": photo})).await;
    assert_eq!(got, 409, "{answer}");
    assert!(answer["detail"].as_str().unwrap().contains("no longer has the hash"), "{answer}");
    let (got, _) = env.confirm("01JF0000000000000000000000", &json!({})).await;
    assert_eq!(got, 404);

    assert_eq!(env.count("SELECT count(*) FROM evidence.item").await, before);
    assert_eq!(env.count("SELECT count(*) FROM graph.entity").await, 0);
    let mut conn = env.db.runtime().acquire().await.unwrap();
    let state = service::read_state(&mut conn, &inv, None, 200).await.unwrap();
    assert_eq!(state.candidates[0].status, "proposed");
    assert!(env.agent.0.lock().unwrap().is_empty());
    drop(conn);

    // Two confirmations at once: one wins, the other is refused, and there is one location.
    let (body, other) = (json!({"note": "first"}), json!({"note": "second"}));
    let (a, b) = tokio::join!(env.confirm(&cand, &body), env.confirm(&cand, &other));
    let mut statuses = [a.0, b.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409]);
    assert_eq!(env.count("SELECT count(*) FROM graph.entity WHERE schema = 'HdGeolocation'").await, 1);
    env.db.drop().await;
}

/// GEO-019: a video has no picture of its own, so the frame the operator compared stands for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn geo019_a_video_is_confirmed_on_one_of_its_frames() {
    let Some(env) = env().await else { return };
    // The start of an MP4, enough for its type.
    let video = env.upload(b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom".to_vec(), "trip.mp4").await;
    let transform = json!({"op": "keyframe", "timestamp_s": 15.0}).as_object().unwrap().clone();
    let mut derived = Provenance::derived("adapter:media_watch", &video, transform);
    derived.adapter = Some("media_watch".to_owned());
    derived.adapter_version = Some("1.0.0".to_owned());
    let frame = env.capture(png(400, 200, [200, 10, 10]), &derived).await;
    let other = env.upload(png(30, 30, [90, 0, 0]), "b.png").await;
    let (_, cand) = env.open(&video).await;

    for (body, why) in [
        (json!({"subject_frame_sha256": other}), "is not a frame of the subject"),
        (
            json!({"subject_frame_sha256": frame, "reference_sha256": frame}),
            "the reference is the subject itself",
        ),
    ] {
        let (status, answer) = env.confirm(&cand, &body).await;
        assert_eq!(status, 422, "{answer}");
        assert!(answer.to_string().contains(why), "{answer}");
    }

    let body =
        json!({"subject_frame_sha256": frame, "subject_box": [0, 0, 0.5, 1], "reference_sha256": other});
    let (status, answer) = env.confirm(&cand, &body).await;
    assert_eq!(status, 200, "{answer}");
    let bundle = &answer["bundle"];
    assert_eq!(bundle["left_out"], json!([]));
    let crop = sha(part(bundle, "subject_crop"));
    let cut = image::load_from_memory(&env.blob(crop)).unwrap();
    assert_eq!((cut.width(), cut.height()), (200, 200));
    let from: String = sqlx::query_scalar("SELECT derived_from_sha256 FROM evidence.item WHERE sha256 = $1")
        .bind(crop)
        .fetch_one(env.db.owner().pool())
        .await
        .unwrap();
    assert_eq!(from, frame);
    let manifest: Value = serde_json::from_slice(&env.blob(sha(bundle))).unwrap();
    assert_eq!(
        (&manifest["subject"]["sha256"], &manifest["subject_frame"]["sha256"]),
        (&json!(video), &json!(frame))
    );
    assert_eq!(manifest["subject_frame"]["transform"]["timestamp_s"], 15.0);
    env.db.drop().await;
}
