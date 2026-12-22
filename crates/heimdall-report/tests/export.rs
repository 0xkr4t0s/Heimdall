//! CORE-011 end to end on the test Postgres and Redis: an export is started through the route, run by
//! the job runner, and the ZIP it leaves is checked by `scripts/verify_export.py` as anyone else would
//! check it. The time-stamp authority is a local one, made with `openssl` for the test.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::Request;
use heimdall_adapter_sdk::Registry;
use heimdall_ai::testing::{FakeProvider, fixed_providers};
use heimdall_core::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes, tombstone_delete};
use heimdall_ftm::Props;
use heimdall_geoint::bundle::{BundleRequest, confirm_with_bundle};
use heimdall_geoint::check::{MarkIn, save_mark};
use heimdall_geoint::service::{self as geoint, NewInvestigation, Writer};
use heimdall_geoint_types::{Budget, CandidateIn, ClueIn};
use heimdall_graph::service::{Source, WriteOptions, write_entity};
use heimdall_jobs::agent::NoAgent;
use heimdall_jobs::runner::execute_run;
use heimdall_jobs::{Deps, RecordingEnqueuer};
use heimdall_report::{DraftNarrative, ExportCase, ReportState, openapi, router};
use heimdall_store::audit::{self, Entry};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

#[path = "export/dossier.rs"]
mod dossier;

const HOSTILE: &str = "Ada <script>alert(1)</script> & \"Co\"";

struct Env {
    db: TestDatabase,
    deps: Deps,
    queued: RecordingEnqueuer,
    app: Router,
    /// The case's hosted model.
    model: Arc<FakeProvider>,
    case_id: String,
    dir: tempfile::TempDir,
}

fn png(w: u32, h: u32, colour: [u8; 3]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let picture =
        image::RgbImage::from_fn(w, h, |x, _| image::Rgb(if x % 9 == 0 { [255, 255, 255] } else { colour }));
    picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

async fn env(authority: Option<(&str, &Path)>) -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let url = std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".into());
    let redis = redis::aio::ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings { evidence_dir: dir.path().join("evidence"), ..Settings::default() };
    if let Some((url, root)) = authority {
        settings.timestamp.url = Some(url.to_owned());
        settings.timestamp.ca_file = Some(root.to_owned());
        settings.timestamp.route = "direct".to_owned();
        settings.timestamp.interval_s = 0;
    }
    let settings = Arc::new(settings);
    let store = FilesystemBlobStore::new(&settings.evidence_dir).unwrap();
    let queued = RecordingEnqueuer::new();
    let export = ExportCase::new(db.runtime(), store.clone(), settings.clone());
    let draft = DraftNarrative::new(db.runtime(), store.clone());
    let model = Arc::new(FakeProvider::new(Vec::<String>::new()));
    let hosted = model.clone();
    let deps = Deps {
        db: db.runtime(),
        redis: redis.clone(),
        store: store.clone(),
        registry: Arc::new(Registry::new(vec![Arc::new(export), Arc::new(draft)], &[]).unwrap()),
        settings: settings.clone(),
        enqueuer: Arc::new(queued.clone()),
        browsers: None,
        providers: Some(Arc::new(move || {
            let providers = fixed_providers(Some(hosted.clone()), None);
            Box::pin(async move { Ok(providers) })
        })),
        tiles: None,
        skills: None,
        agent: Arc::new(NoAgent),
        recipes: Arc::new(heimdall_jobs::recipe::NoRecipes),
    };
    let state = ReportState { db: db.runtime(), redis, store, settings, enqueuer: Arc::new(queued.clone()) };
    let app = Router::new().nest("/api", router::<()>(state));
    let mut tx = db.runtime().begin().await.unwrap();
    let case = heimdall_cases::service::create_case(
        &mut tx,
        "Harbour fire",
        "private brief",
        &["private-tag".to_owned()],
        "hosted",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Some(Env { db, deps, queued, app, model, case_id: case.id, dir })
}

impl Env {
    async fn capture(&self, data: Vec<u8>, p: &Provenance) -> String {
        let mut tx = self.deps.db.begin().await.unwrap();
        let item = capture_bytes(&mut tx, &self.deps.store, &self.case_id, data, p).await.unwrap();
        tx.commit().await.unwrap();
        item.sha256.to_string()
    }

    async fn upload(&self, data: Vec<u8>, name: &str) -> String {
        let mut p = Provenance::new("upload", "operator");
        p.original_name = Some(name.to_owned());
        self.capture(data, &p).await
    }

    async fn state(&self, schema: &str, props: &[(&str, &str)], source: Source) -> String {
        let props: Props = props.iter().map(|(p, v)| (*p, [*v])).collect();
        let mut tx = self.deps.db.begin().await.unwrap();
        let options = WriteOptions { resolve: false, ..WriteOptions::default() };
        let id =
            write_entity(&mut tx, &self.case_id, schema, &props, &source, options).await.unwrap().entity.id;
        tx.commit().await.unwrap();
        id
    }

    async fn note(&self, text: &str, entity: Option<&str>) -> String {
        let mut tx = self.deps.db.begin().await.unwrap();
        let note = heimdall_cases::service::create_note(&mut tx, &self.case_id, text, entity).await.unwrap();
        tx.commit().await.unwrap();
        note.id
    }

    /// Confirms `subject` at a place, compared with `reference`: the location's entity.
    async fn locate(&self, subject: &str, reference: &str, note: &str) -> String {
        let mut tx = self.deps.db.begin().await.unwrap();
        let new = NewInvestigation {
            subject_sha256: subject.to_owned(),
            subject_kind: None,
            title: String::new(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let budget = Budget { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400_000 };
        let inv = geoint::create_investigation(&mut tx, &self.case_id, &new, &budget).await.unwrap();
        let candidate: CandidateIn = serde_json::from_value(json!({
            "geom": {"type": "Point", "coordinates": [2.2945, 48.8584]}, "radius_m": 250, "label": "Quay 4",
        }))
        .unwrap();
        let candidates =
            geoint::add_candidates(&mut tx, &inv.id, &[candidate], &Writer::operator(), None, None)
                .await
                .unwrap();
        let mut row = geoint::locked(&mut tx, &inv.id).await.unwrap();
        let payload = json!({
            "event": "challenge", "candidate_id": candidates[0].id, "assessment": "The kerb differs",
            "contradictions": [{"text": "No <b>crane</b> in 2023", "severity": "weak"}],
        });
        let payload: Map<String, Value> = payload.as_object().unwrap().clone();
        geoint::add_step(&mut tx, &mut row, "runtime", payload, None, None, &geoint::Live::default())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let request = BundleRequest {
            accuracy_m: Some(15.0),
            subject_box: Some([0.25, 0.25, 0.75, 0.75]),
            reference_sha256: Some(reference.to_owned()),
            note: note.to_owned(),
            ..BundleRequest::default()
        };
        let (view, _) =
            confirm_with_bundle(&self.deps.db, &self.deps.store, &candidates[0].id, &request).await.unwrap();
        view.entity_id.unwrap()
    }

    /// The same after a check with two clues: one the same as in `other`, one judged without a picture.
    async fn locate_checked(&self, subject: &str, reference: &str, other: &str) -> String {
        let mut tx = self.deps.db.begin().await.unwrap();
        let new = NewInvestigation {
            subject_sha256: subject.to_owned(),
            subject_kind: None,
            title: String::new(),
            mode: "autopilot".to_owned(),
            budget: None,
        };
        let budget = Budget { max_rounds: 8, max_tool_calls: 30, max_input_tokens: 400_000 };
        let inv = geoint::create_investigation(&mut tx, &self.case_id, &new, &budget).await.unwrap();
        let clues: Vec<ClueIn> = serde_json::from_value(json!([
            {"type": "street_sign", "summary": "Blue <b>kiosk</b> sign"},
            {"type": "street_sign", "summary": "A crane"},
        ]))
        .unwrap();
        let clues = geoint::add_clues(&mut tx, &inv.id, &clues, &Writer::operator(), None).await.unwrap();
        let candidate: CandidateIn = serde_json::from_value(json!({
            "geom": {"type": "Point", "coordinates": [2.2945, 48.8584]}, "radius_m": 250, "label": "Quay 4",
            "supports": [clues[0].id], "contradicts": [clues[1].id],
        }))
        .unwrap();
        let candidates =
            geoint::add_candidates(&mut tx, &inv.id, &[candidate], &Writer::operator(), None, None)
                .await
                .unwrap();
        let same = MarkIn {
            verdict: Some("same".to_owned()),
            reference_sha256: Some(other.to_owned()),
            ..MarkIn::default()
        };
        let unsure = MarkIn { verdict: Some("cant_tell".to_owned()), ..MarkIn::default() };
        for (clue, mark) in clues.iter().zip([same, unsure]) {
            save_mark(&mut tx, &candidates[0].id, &clue.id, &mark).await.unwrap();
        }
        tx.commit().await.unwrap();
        let request =
            BundleRequest { reference_sha256: Some(reference.to_owned()), ..BundleRequest::default() };
        let (view, _) =
            confirm_with_bundle(&self.deps.db, &self.deps.store, &candidates[0].id, &request).await.unwrap();
        view.entity_id.unwrap()
    }

    async fn send(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/cases/{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// Starts an export and runs it as the worker does. Returns the run's status and the export as
    /// the list shows it.
    async fn export(&self, body: Value) -> (String, Value) {
        let (status, answer) = self.send("POST", &format!("{}/export", self.case_id), &body).await;
        assert_eq!(status, 202, "{answer}");
        let runs = self.queued.take();
        assert_eq!(runs.len(), 1);
        let ended = execute_run(&self.deps, &runs[0].run_id).await.unwrap();
        let (status, list) = self.send("GET", &format!("{}/exports", self.case_id), &json!({})).await;
        assert_eq!(status, 200, "{list}");
        assert_eq!(list[0]["job_id"], answer["job_id"]);
        (ended, list[0].clone())
    }

    /// Has a narrative drafted with this answer from the model. Returns the run's status and what
    /// the route shows then.
    async fn draft(&self, choice: Value, answer: &Value) -> (String, Value) {
        self.model.push_replies([answer.to_string()]);
        let path = format!("{}/export/narrative", self.case_id);
        let (status, started) = self.send("POST", &path, &choice).await;
        assert_eq!(status, 202, "{started}");
        let (_, waiting) = self.send("GET", &path, &json!({})).await;
        assert_eq!(waiting["pending_job_id"], started["job_id"]);
        let runs = self.queued.take();
        assert_eq!((runs.len(), runs[0].queue.as_str()), (1, "ai"));
        let ended = execute_run(&self.deps, &runs[0].run_id).await.unwrap();
        let (status, shown) = self.send("GET", &path, &json!({})).await;
        assert_eq!((status, &shown["pending_job_id"]), (200, &Value::Null), "{shown}");
        check_schema(&json!({"$ref": "#/components/schemas/LatestNarrative"}), &shown, "narrative");
        (ended, shown)
    }

    /// The case file the model was given last.
    fn case_file(&self) -> String {
        self.model.prompts().last().unwrap().user.clone()
    }

    async fn exported(&self, body: Value) -> Exported {
        let (status, listed) = self.export(body).await;
        assert_eq!(status, "succeeded", "{listed}");
        let blob = |key: &str| self.deps.store.path(listed["result"][key].as_str().unwrap()).unwrap();
        Exported::read(&blob("zip_sha256"), &blob("report_sha256"), listed.clone())
    }
}

/// An export's files.
struct Exported {
    zip: PathBuf,
    listed: Value,
    files: BTreeMap<String, Vec<u8>>,
    html: String,
    manifest: Value,
}

impl Exported {
    fn read(zip: &Path, report: &Path, listed: Value) -> Self {
        let mut archive = zip::ZipArchive::new(File::open(zip).unwrap()).unwrap();
        let mut files = BTreeMap::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            files.insert(file.name().unwrap().into_owned(), data);
        }
        let html = String::from_utf8(files["report.html"].clone()).unwrap();
        assert_eq!(std::fs::read(report).unwrap(), files["report.html"]);
        let manifest = serde_json::from_slice(&files["manifest.json"]).unwrap();
        Self { zip: zip.to_owned(), listed, files, html, manifest }
    }

    fn evidence(&self) -> Vec<&str> {
        let items = self.manifest["evidence"].as_array().unwrap();
        items.iter().map(|i| i["sha256"].as_str().unwrap()).collect()
    }

    fn text(&self, name: &str) -> &str {
        std::str::from_utf8(&self.files[name]).unwrap()
    }

    fn unpack(&self, to: &Path) {
        for (name, data) in &self.files {
            let path = to.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
    }

    /// Everything a reader could find in it.
    fn all_text(&self) -> String {
        ["report.html", "manifest.json", "graph.ftm.jsonl", "audit.jsonl"].map(|n| self.text(n)).concat()
    }
}

/// The checker, run as its reader runs it.
#[allow(clippy::disallowed_methods)] // the script under test
fn verify(export: &Path, more: &[&str]) -> (i32, String) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/verify_export.py");
    let out = Command::new("python3").arg("-I").arg(script).arg(export).args(more).output().unwrap();
    let text = [out.stdout, out.stderr].map(|raw| String::from_utf8(raw).unwrap()).concat();
    (out.status.code().unwrap(), text)
}

struct World {
    ada: String,
    company: String,
    secret: String,
    location: String,
    photo: String,
    reference: String,
    page: String,
    unrelated: String,
    deleted: String,
    note: String,
}

/// A case with a bit of everything, some of it hostile and some of it private.
async fn world(env: &Env) -> World {
    let photo = env.upload(png(400, 300, [200, 40, 20]), "quay.png").await;
    let mut view = Provenance::new("capture", "adapter:geo_streetview");
    view.adapter = Some("geo_streetview".to_owned());
    view.adapter_version = Some("1.0.0".to_owned());
    view.source_url = Some("https://maps.example/view?a=1&b=<2>".to_owned());
    let reference = env.capture(png(500, 300, [20, 40, 200]), &view).await;
    let page = env.upload(b"<html><script>alert(2)</script>A page</html>".to_vec(), "page.html").await;
    let unrelated = env.upload(b"unrelated secret file".to_vec(), "unrelated.txt").await;
    let deleted = env.upload(b"a file that was deleted".to_vec(), "deleted.txt").await;

    let from = |sha256: &str| {
        let mut source = Source::operator();
        source.evidence_sha256 = Some(sha256.to_owned());
        source
    };
    let ada = env.state("Person", &[("name", HOSTILE)], from(&page)).await;
    let company = env.state("Company", &[("name", "Quay Holdings")], from(&deleted)).await;
    let secret = env.state("Person", &[("name", "Private Informant")], from(&unrelated)).await;
    env.state("Ownership", &[("owner", &ada), ("asset", &company), ("percentage", "40")], from(&page)).await;
    env.state("Associate", &[("person", &ada), ("associate", &secret)], from(&unrelated)).await;
    // What an AI proposed is not in an export until it is accepted.
    let meta = json!({"model": "claude-test"}).as_object().unwrap().clone();
    let mut ai = Source::for_run("ai_extract", "ai", "run", Some(&page), None, Some(meta));
    ai.run_id = None;
    let options =
        |id: &str| WriteOptions { entity_id: Some(id.to_owned()), resolve: false, ..WriteOptions::default() };
    let mut tx = env.deps.db.begin().await.unwrap();
    for (value, status) in [("Proposed Role", "proposed"), ("Accepted Role", "accepted")] {
        ai.ai_status = Some(status.to_owned());
        let props: Props = [("position", [value])].into_iter().collect();
        write_entity(&mut tx, &env.case_id, "Person", &props, &ai, options(&ada)).await.unwrap();
    }
    tombstone_delete(&mut tx, &env.deps.store, &deleted, &env.case_id, "not needed").await.unwrap();
    // An audit row about one entity that names another, as keeping two apart writes it.
    let apart = Entry::new("operator", "entity.keep_apart")
        .case(&env.case_id)
        .subject("entity", &ada)
        .detail("other_id", secret.as_str());
    audit::append(&mut tx, apart).await.unwrap();
    // The same in a list, as accepting a proposal writes it.
    let accepted = Entry::new("operator", "ai_proposal.accept")
        .case(&env.case_id)
        .subject("entity", &ada)
        .detail("also_accepted", json!([secret.as_str()]));
    audit::append(&mut tx, accepted).await.unwrap();
    tx.commit().await.unwrap();

    let location = env.locate(&photo, &reference, "Same <i>railing</i> and kiosk").await;
    let note = env.note("Case note\nsecond <line>", None).await;
    env.note("About the informant", Some(&secret)).await;
    World { ada, company, secret, location, photo, reference, page, unrelated, deleted, note }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core011_a_whole_case_becomes_a_report_and_a_zip_that_checks_out() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let export = env.exported(json!({"opening": "Read <me> first", "evidence": "all"})).await;

    // The files of docs/05 §7, and the list of their hashes.
    for name in ["report.html", "manifest.json", "manifest.sha256", "graph.ftm.jsonl", "audit.jsonl"] {
        assert!(export.files.contains_key(name), "{name}");
    }
    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Nothing is wrong"), "{text}");

    // Every live item is there under its hash; the deleted one is named with the reason.
    let evidence = export.evidence();
    assert_eq!(evidence.len(), 4 + 4, "four uploads, and the bundle's crop, comparison, trail and manifest");
    for sha256 in [&w.photo, &w.reference, &w.page, &w.unrelated] {
        assert!(evidence.contains(&sha256.as_str()));
    }
    assert_eq!(export.manifest["left_out"], json!([{"sha256": w.deleted, "why": "deleted from the case"}]));
    assert!(export.files.contains_key(&format!("evidence/{}.png", w.photo)));
    assert_eq!(export.manifest["audit"]["withheld"], 0);
    assert_eq!(export.manifest["audit"]["chain"]["ok"], true);

    // The report runs and loads nothing, whatever the case holds.
    let html = &export.html;
    assert!(html.contains("default-src 'none'"));
    assert!(!html.contains("<script") && !html.contains("<i>railing") && !html.contains("<b>crane"));
    for text in [
        "Ada &lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;Co&quot;",
        "Read &lt;me&gt; first",
        "Quay 4",
        "48.8584, 2.2945 ± 15",
        "Same &lt;i&gt;railing&lt;/i&gt; and kiosk",
        "The kerb differs",
        "No &lt;b&gt;crane&lt;/b&gt; in 2023",
        "https://maps.example/view?a=1&amp;b=&lt;2&gt;",
        "Accepted Role",
        "AI (claude-test), accepted by the operator",
        "second &lt;line&gt;",
        "Private Informant",
        "deleted from the case",
    ] {
        assert!(html.contains(text), "{text}");
    }
    assert!(!export.all_text().contains("Proposed Role") && !html.contains("private brief"));
    assert_eq!(html.matches("<svg").count(), 1);
    // Side by side, and a preview each for the photo, the reference, the crop and the comparison.
    assert_eq!(html.matches("src=\"data:image/").count(), 1 + 4);
    let links: Vec<&str> = html.split("href=\"").skip(1).map(|t| t.split('"').next().unwrap()).collect();
    for link in &links {
        let target = link.strip_prefix('#').unwrap_or_else(|| panic!("{link} leaves the page"));
        assert!(html.contains(&format!("id=\"{target}\"")), "{link} leads nowhere");
    }

    // Both files are evidence, listed for the case, and the export is in the audit log.
    check_schema(&json!({"$ref": "#/components/schemas/ExportOut"}), &export.listed, "export");
    let result = &export.listed["result"];
    assert_eq!(result["timestamp"], json!({"state": "off"}));
    assert_eq!(
        (&export.listed["report_available"], &export.listed["zip_available"]),
        (&json!(true), &json!(true))
    );
    let logged: Value = sqlx::query_scalar(
        "SELECT details FROM core.audit_log WHERE action = 'case.export' AND subject_id = $1",
    )
    .bind(result["zip_sha256"].as_str().unwrap())
    .fetch_one(env.deps.db.pool())
    .await
    .unwrap();
    assert_eq!(logged["report_sha256"], result["report_sha256"]);
    assert_eq!(logged["whole_case"], true);

    // The next export doesn't pack the last one, and can't be made to.
    let again = env.exported(json!({"evidence": "all"})).await;
    assert_eq!(again.evidence(), evidence);
    let (status, problem) = env
        .send("POST", &format!("{}/export", env.case_id), &json!({"evidence": [result["zip_sha256"]]}))
        .await;
    assert_eq!(status, 422);
    assert_eq!(problem["errors"][0]["loc"], json!(["body", "evidence"]));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core011_what_was_not_chosen_is_not_in_the_export() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let export = env
        .exported(json!({"title": "For the insurer", "entities": [w.ada, w.company, w.location], "notes": [w.note]}))
        .await;
    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("were left out"), "{text}");

    // Nothing of the person who wasn't chosen: no name, id, note, file or audit entry.
    let all = export.all_text();
    for private in ["Private Informant", &w.secret, "About the informant", &w.unrelated, "private brief"] {
        assert!(!all.contains(private), "{private}");
    }
    assert!(export.html.contains("For the insurer") && export.html.contains("Case: Harbour fire."));

    // The ownership between two chosen entities comes along, and the located media's entity.
    let graph: Vec<Value> =
        export.text("graph.ftm.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let mut schemata: Vec<&str> = graph.iter().map(|e| e["schema"].as_str().unwrap()).collect();
    schemata.sort_unstable();
    assert_eq!(schemata, ["Company", "HdGeolocation", "Image", "Ownership", "Person"]);

    // Cited evidence only, and the whole bundle although nobody asked for it.
    let evidence = export.evidence();
    for sha256 in [&w.page, &w.photo, &w.reference] {
        assert!(evidence.contains(&sha256.as_str()), "{sha256}");
    }
    assert_eq!(evidence.len(), 3 + 4);
    assert_eq!(export.manifest["bundles"][0]["parts"].as_array().unwrap().len(), 4);
    assert!(export.manifest["audit"]["withheld"].as_u64().unwrap() > 0);

    // "All" notes are the ones that belong to the choice, and the case's tags stay out.
    let all_notes = env.exported(json!({"entities": [w.ada]})).await;
    let all = all_notes.all_text();
    assert!(all.contains("Case note") && !all.contains("About the informant") && !all.contains(&w.secret));
    assert!(!all.contains("private-tag"));

    // Without any other evidence the bundle still comes; what the values cite is only named.
    let bare = env.exported(json!({"entities": [w.ada, w.location], "evidence": [], "notes": []})).await;
    assert_eq!(bare.evidence().len(), 2 + 4);
    assert_eq!(bare.manifest["left_out"], json!([{"sha256": w.page, "why": "not chosen for this export"}]));
    assert_eq!(verify(&bare.zip, &[]).0, 0);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core011_the_report_shows_what_the_operator_compared() {
    let Some(env) = env(None).await else { return };
    let photo = env.upload(png(400, 300, [200, 40, 20]), "quay.png").await;
    let reference = env.upload(png(500, 300, [20, 40, 200]), "view.png").await;
    let other = env.upload(png(300, 300, [20, 200, 40]), "from the street.png").await;
    let location = env.locate_checked(&photo, &reference, &other).await;
    let export = env.exported(json!({"entities": [location], "evidence": [], "notes": []})).await;
    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");

    assert!(export.html.contains("What the operator compared"));
    for mark in [
        "<b>Same</b>: <span dir=\"auto\">Blue &lt;b&gt;kiosk&lt;/b&gt; sign</span> <span class=\"hint\">(compared with ",
        "<b>Can&#39;t tell</b>: <span dir=\"auto\">A crane</span> \
         <span class=\"hint\">(speaks against the place, judged without a picture)</span>",
    ] {
        assert!(export.html.contains(mark), "{mark}");
    }
    // The picture a clue was compared with comes along, though it isn't the bundle's reference.
    assert!(export.evidence().contains(&other.as_str()));
    assert_eq!(export.manifest["left_out"], json!([]));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core011_a_changed_export_is_found_out() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let export = env.exported(json!({"evidence": "all"})).await;
    let photo = format!("evidence/{}.png", w.photo);

    // Puts the list of hashes right again after a change, as a careful forger would.
    let relist = |dir: &Path| {
        use sha2::Digest as _;
        let list: String = export
            .files
            .keys()
            .filter(|name| *name != "manifest.sha256" && dir.join(name).exists())
            .map(|name| {
                let data = std::fs::read(dir.join(name)).unwrap();
                format!("{}  {name}\n", hex::encode(sha2::Sha256::digest(data)))
            })
            .collect();
        std::fs::write(dir.join("manifest.sha256"), list).unwrap();
    };
    let replace = |dir: &Path, name: &str, from: &str, to: &str| {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        assert!(text.contains(from), "{from}");
        std::fs::write(dir.join(name), text.replacen(from, to, 1)).unwrap();
    };
    type Change<'a> = Box<dyn Fn(&Path) + 'a>;
    let changes: Vec<(&str, Change<'_>)> = vec![
        ("was changed", Box::new(|d| std::fs::write(d.join(&photo), b"other").unwrap())),
        ("is missing", Box::new(|d| std::fs::remove_file(d.join(&photo)).unwrap())),
        ("is not in manifest.sha256", Box::new(|d| std::fs::write(d.join("extra.txt"), b"x").unwrap())),
        (
            "is not the file that was captured",
            Box::new(|d| {
                std::fs::write(d.join(&photo), b"other").unwrap();
                relist(d);
            }),
        ),
        (
            "is in manifest.json but not in the export",
            Box::new(|d| {
                std::fs::remove_file(d.join(&photo)).unwrap();
                relist(d);
            }),
        ),
        (
            "the report is not the one",
            Box::new(|d| {
                replace(d, "report.html", "Harbour fire", "Harbour party");
                relist(d);
            }),
        ),
        (
            "its content doesn't give its hash",
            Box::new(|d| {
                replace(d, "audit.jsonl", "not needed", "kept");
                relist(d);
            }),
        ),
        (
            "entries, manifest.json says",
            Box::new(|d| {
                let text = std::fs::read_to_string(d.join("audit.jsonl")).unwrap();
                let rest: String = text.split_inclusive('\n').skip(1).collect();
                std::fs::write(d.join("audit.jsonl"), rest).unwrap();
                relist(d);
            }),
        ),
    ];
    let whole = env.dir.path().join("whole");
    export.unpack(&whole);
    assert_eq!(verify(&whole, &[]).0, 0);
    for (n, (finding, change)) in changes.iter().enumerate() {
        let dir = env.dir.path().join(format!("changed-{n}"));
        export.unpack(&dir);
        change(&dir);
        let (code, text) = verify(&dir, &[]);
        assert_eq!(code, 1, "{finding}: {text}");
        assert!(text.contains(finding), "{finding}: {text}");
    }
    // Something else altogether.
    assert_eq!(verify(&env.deps.store.path(&w.photo).unwrap(), &[]).0, 2);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core011_a_damaged_file_stops_the_export_before_anything_is_kept() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let count = || async {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM evidence.item")
            .fetch_one(env.deps.db.pool())
            .await
            .unwrap();
        n
    };
    let before = count().await;
    let blob = env.deps.store.path(&w.page).unwrap();
    std::fs::remove_file(&blob).unwrap();
    let (status, listed) = env.export(json!({})).await;
    assert_eq!((status.as_str(), &listed["result"]), ("failed", &Value::Null));
    assert!(listed["error"].as_str().unwrap().contains(&w.page), "{listed}");
    std::fs::write(&blob, b"someone else's page").unwrap();
    let (status, listed) = env.export(json!({})).await;
    assert_eq!(status, "failed");
    assert!(listed["error"].as_str().unwrap().contains("no longer has the hash"), "{listed}");
    assert_eq!(count().await, before);
    check_schema(&json!({"$ref": "#/components/schemas/ExportOut"}), &listed, "failed export");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core011_an_export_that_cant_be_made_is_refused_before_it_starts() {
    let Some(env) = env(None).await else { return };
    let path = format!("{}/export", env.case_id);
    for (body, field) in [
        (json!({"entities": ["nobody"]}), json!(["body", "entities"])),
        (json!({"notes": ["nothing"]}), json!(["body", "notes"])),
        (json!({"evidence": ["a".repeat(64)]}), json!(["body", "evidence"])),
        (json!({"evidence": ["A"]}), json!(["body", "evidence", 0])),
        (json!({"entities": [], "notes": []}), json!(["body"])),
        (json!([1]), json!(["body"])),
    ] {
        let (status, problem) = env.send("POST", &path, &body).await;
        assert_eq!((status, &problem["errors"][0]["loc"]), (422, &field), "{body}: {problem}");
    }
    let (status, problem) = env.send("POST", "nowhere/export", &json!({})).await;
    assert_eq!((status, &problem["detail"]), (404, &json!("case not found")));
    assert_eq!(env.send("GET", "nowhere/exports", &json!({})).await.0, 404);
    assert!(env.queued.take().is_empty());
    // An empty case has nothing to write a report about, which only the run finds out.
    let (status, listed) = env.export(json!({})).await;
    assert_eq!(status, "failed");
    assert_eq!(listed["error"], "the selection holds nothing to export");
    env.db.drop().await;
}

// ---------- the drafted narrative ----------

fn sentences(sentences: &[(&str, &[&str])]) -> Value {
    let sentences: Vec<Value> =
        sentences.iter().map(|(text, facts)| json!({"text": text, "facts": facts})).collect();
    json!({"sections": [{"title": "What happened", "paragraphs": [{"sentences": sentences}]}]})
}

/// The reference of the line of a case file that holds `text`.
fn reference(file: &str, text: &str) -> String {
    let line = file.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("{text}\n{file}"));
    line.split_whitespace().next().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ai003_a_narrative_is_drafted_edited_and_goes_into_the_report() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let checked = env.locate_checked(&w.photo, &w.reference, &w.reference).await;

    // What the model reads: the report's own contents, and nothing it leaves out.
    let (status, shown) = env.draft(json!({"focus": "the quay"}), &json!({"sections": []})).await;
    assert_eq!((status.as_str(), &shown["latest"]["text"]), ("succeeded", &json!("")));
    let file = env.case_file();
    for text in
        ["Accepted Role", "Case note second <line>", "The kerb differs", "the quay", "quay.png: image/png"]
    {
        assert!(file.contains(text), "{text}\n{file}");
    }
    for text in ["Proposed Role", "private brief", "private-tag", "verification.json"] {
        assert!(!file.contains(text), "{text}");
    }
    let of = |text: &str| reference(&file, text);
    let refs = [
        of("Company: Quay Holdings"),
        of("Accepted Role"),
        of("Case note"),
        of("The operator's reason: Same <i>railing</i>"),
        of("The operator compared: Blue <b>kiosk</b> sign: same (compared with a picture)"),
        of("quay.png: image/png"),
    ];
    assert_eq!(refs[0].chars().next(), Some('E'), "an entity's own line has no fact");

    // Sentences without a source go, and the rest is text the operator can edit.
    let answer = sentences(&[
        ("Ada <b>held</b> a role.", &[&refs[1]]),
        ("Everyone knew.", &[]),
        ("The railing matches.", &[&refs[3], &refs[4]]),
        ("The entity did it.", &[&refs[0]]),
        ("A note and a photo exist.", &[&refs[2], &refs[5]]),
    ]);
    let (_, shown) = env.draft(json!({}), &answer).await;
    let draft = &shown["latest"];
    assert_eq!(
        draft["text"],
        "## What happened\n\nAda <b>held</b> a role [1]. The railing matches [2][3]. A note and a photo exist [4][5]."
    );
    assert_eq!((&draft["sentences"], &draft["uncited"]), (&json!(3), &json!(2)));
    assert_eq!(draft["model"], "fake-model");
    assert_eq!(draft["prompt"], "report_narrative.v1");
    assert_eq!(draft["sources"][1]["entity_id"], json!(w.location));

    // Untouched, it says so. Every link of it leads somewhere, and the ZIP still checks out.
    let mut text = draft["text"].as_str().unwrap().to_owned();
    let run_id = draft["run_id"].as_str().unwrap().to_owned();
    let export = env.exported(json!({"narrative": {"run_id": run_id, "text": text}})).await;
    let part = |html: &str| {
        let from = html.find("<section id=\"narrative\"").unwrap();
        html[from..from + html[from..].find("</section>").unwrap()].to_owned()
    };
    let told = part(&export.html);
    assert!(told.contains("Drafted by an AI model (fake-model)") && told.contains("without a change"));
    for text in [
        "Ada &lt;b&gt;held&lt;/b&gt; a role <a href=\"#s1\">[1]</a>.",
        "Accepted Role",
        "AI (claude-test), accepted by the operator",
        "Same &lt;i&gt;railing&lt;/i&gt; and kiosk",
        "Blue &lt;b&gt;kiosk&lt;/b&gt; sign: same",
        "The operator's note of",
        "quay.png",
    ] {
        assert!(told.contains(text), "{text}\n{told}");
    }
    for link in export.html.split("href=\"#").skip(1).map(|t| t.split('"').next().unwrap()) {
        assert!(export.html.contains(&format!("id=\"{link}\"")), "{link} leads nowhere");
    }
    assert_eq!(verify(&export.zip, &[]).0, 0);
    assert_eq!(
        export.manifest["narrative"],
        json!({
            "drafted_by": {"provider": "anthropic", "model": "fake-model", "prompt": "report_narrative.v1"},
            "run_id": run_id, "edited": false,
        })
    );

    // Edited, the sources it still cites are numbered again.
    text = text.replace("Ada <b>held</b> a role [1]. ", "I <saw> it myself. ");
    let export = env.exported(json!({"narrative": {"run_id": run_id, "text": text}})).await;
    let told = part(&export.html);
    assert!(told.contains("changed by the operator") && told.contains("I &lt;saw&gt; it myself."), "{told}");
    assert!(told.contains("matches <a href=\"#s1\">[1]</a><a href=\"#s2\">[2]</a>"), "{told}");
    assert_eq!(told.matches("<li id=\"s").count(), 4);
    assert_eq!(export.manifest["narrative"]["edited"], true);
    let logged: Value = sqlx::query_scalar(
        "SELECT details FROM core.audit_log WHERE action = 'case.export' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(env.deps.db.pool())
    .await
    .unwrap();
    assert_eq!((&logged["narrative_run_id"], &logged["narrative_edited"]), (&json!(run_id), &json!(true)));

    // A report without one is as it was.
    let plain = env.exported(json!({})).await;
    assert!(!plain.html.contains("Narrative") && plain.manifest["narrative"].is_null());
    assert_ne!(checked, w.location);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ai003_a_narrative_cant_bring_in_what_the_report_leaves_out() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let export = format!("{}/export", env.case_id);

    // The model never reads about what wasn't chosen.
    let part = json!({"entities": [w.ada, w.company], "notes": [w.note]});
    env.draft(part.clone(), &json!({"sections": []})).await;
    let file = env.case_file();
    for text in
        ["Private Informant", &w.secret, "About the informant", "Quay 4", "unrelated.txt", "deleted.txt"]
    {
        assert!(!file.contains(text), "{text}\n{file}");
    }
    let company = reference(&file, "name: Quay Holdings");
    let note = reference(&file, "Case note");
    let answer = sentences(&[("The company is named.", &[&company]), ("The note says so.", &[&note])]);
    let (_, small) = env.draft(part.clone(), &answer).await;
    let (_, whole) = env.draft(json!({}), &answer).await;
    let used = |shown: &Value| json!({"run_id": shown["latest"]["run_id"], "text": shown["latest"]["text"]});
    let with = |choice: &Value, narrative: Value| {
        let mut body = choice.clone();
        body["narrative"] = narrative;
        body
    };

    // One drafted from the whole case could name anything in it, so a smaller report refuses it. The
    // other way round is fine.
    let (status, problem) = env.send("POST", &export, &with(&part, used(&whole))).await;
    assert_eq!((status, &problem["errors"][0]["loc"]), (422, &json!(["body", "narrative"])), "{problem}");
    assert!(problem["errors"][0]["msg"].as_str().unwrap().contains("more than this report holds"));
    env.exported(with(&json!({}), used(&small))).await;
    env.exported(with(&part, used(&small))).await;

    // A source the draft doesn't have, and a draft of nowhere.
    let run_id = &small["latest"]["run_id"];
    for (narrative, message) in [
        (json!({"run_id": run_id, "text": "It burned [7]."}), "cites [7]"),
        (json!({"run_id": run_id, "text": "It burned [0]."}), "cites [0]"),
        (json!({"run_id": "nothing", "text": "It burned."}), "not one of this case"),
    ] {
        let (status, problem) = env.send("POST", &export, &with(&part, narrative)).await;
        let found = problem["errors"][0]["msg"].as_str().unwrap();
        assert!(status == 422 && found.contains(message), "{message}: {problem}");
    }
    assert!(env.queued.take().is_empty());

    // What it cites is gone since: the report says which, and nothing is kept.
    let mut tx = env.deps.db.begin().await.unwrap();
    heimdall_cases::service::delete_note(&mut tx, &w.note).await.unwrap();
    tx.commit().await.unwrap();
    let (status, listed) = env.export(with(&json!({"entities": [w.ada, w.company]}), Value::Null)).await;
    assert_eq!(status, "succeeded", "{listed}");
    let (status, listed) = env.export(with(&json!({}), used(&small))).await;
    assert_eq!(status, "failed");
    let error = listed["error"].as_str().unwrap();
    assert!(error.contains("cites [2]") && error.contains("no longer holds"), "{error}");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ai003_the_cases_ai_policy_decides_whether_a_narrative_is_drafted() {
    let Some(env) = env(None).await else { return };
    let path = format!("{}/export/narrative", env.case_id);
    assert_eq!(env.send("GET", "nowhere/export/narrative", &json!({})).await.0, 404);
    assert_eq!(env.send("POST", "nowhere/export/narrative", &json!({})).await.0, 404);
    let empty = json!({"latest": null, "pending_job_id": null, "error": null});
    assert_eq!(env.send("GET", &path, &json!({})).await, (200, empty));
    for (body, at) in [
        (json!({"entities": ["nobody"]}), json!(["body", "entities"])),
        (json!({"focus": "x".repeat(501)}), json!(["body", "focus"])),
    ] {
        let (status, problem) = env.send("POST", &path, &body).await;
        assert_eq!((status, &problem["errors"][0]["loc"]), (422, &at), "{problem}");
    }
    // An empty case is refused before the model is asked.
    let (status, shown) = env.draft(json!({}), &json!({"sections": []})).await;
    assert_eq!(
        (status.as_str(), &shown["error"]),
        ("failed", &json!("the report would hold nothing to write about"))
    );
    assert!(env.model.prompts().is_empty());

    let policy = |to: &'static str| {
        sqlx::query("UPDATE core.\"case\" SET llm_policy = $1").bind(to).execute(env.deps.db.pool())
    };
    world(&env).await;
    // No local model is set up, and nothing is sent to the hosted one instead.
    policy("local_only").await.unwrap();
    let (status, shown) = env.draft(json!({}), &json!({"sections": []})).await;
    assert_eq!(status, "failed", "{shown}");
    assert!(env.model.prompts().is_empty());
    policy("disabled").await.unwrap();
    let (status, problem) = env.send("POST", &path, &json!({})).await;
    assert_eq!(status, 409, "{problem}");
    assert!(env.queued.take().is_empty());
    env.db.drop().await;
}

// ---------- trusted time stamps ----------

#[allow(clippy::disallowed_methods)] // the test's own authority
fn openssl(dir: &Path, args: &str) {
    let out = Command::new("openssl").current_dir(dir).args(args.split(' ')).output().unwrap();
    assert!(out.status.success(), "openssl {args}: {}", String::from_utf8_lossy(&out.stderr));
}

/// An RFC 3161 authority on this machine, with a root of its own: its address.
async fn authority(dir: &Path) -> String {
    let config = "[req]\ndistinguished_name = dn\n[dn]\n\
        [ca]\nbasicConstraints = critical, CA:TRUE\nkeyUsage = critical, keyCertSign\nsubjectKeyIdentifier = hash\n\
        [signer]\nbasicConstraints = critical, CA:FALSE\nkeyUsage = critical, digitalSignature\n\
        extendedKeyUsage = critical, timeStamping\nsubjectKeyIdentifier = hash\n\
        [tsa]\ndefault_tsa = t\n[t]\nserial = serial\nsigner_cert = signer.pem\nsigner_key = signer.key\n\
        certs = root.pem\nsigner_digest = sha256\ndefault_policy = 1.3.6.1.4.1.55555.1\ndigests = sha256\n\
        ess_cert_id_chain = no\ness_cert_id_alg = sha256\n";
    std::fs::write(dir.join("tsa.cnf"), config).unwrap();
    std::fs::write(dir.join("serial"), "01\n").unwrap();
    openssl(
        dir,
        "req -x509 -newkey rsa:2048 -nodes -keyout root.key -out root.pem -days 30 -sha256 -subj /CN=Root \
         -config tsa.cnf -extensions ca",
    );
    openssl(
        dir,
        "req -newkey rsa:2048 -nodes -keyout signer.key -out signer.csr -subj /CN=Signer -config tsa.cnf",
    );
    openssl(
        dir,
        "x509 -req -in signer.csr -CA root.pem -CAkey root.key -CAcreateserial -days 30 -sha256 \
         -extfile tsa.cnf -extensions signer -out signer.pem",
    );
    let at = dir.to_owned();
    let app = Router::new().route(
        "/tsr",
        axum::routing::post(move |query: Bytes| {
            let dir = at.clone();
            async move {
                std::fs::write(dir.join("query.tsq"), &query).unwrap();
                openssl(&dir, "ts -reply -config tsa.cnf -queryfile query.tsq -out reply.tsr");
                std::fs::read(dir.join("reply.tsr")).unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/tsr", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evd006_the_bundle_and_the_export_are_time_stamped_and_the_checker_says_so() {
    let tsa = tempfile::tempdir().unwrap();
    let url = authority(tsa.path()).await;
    let root = tsa.path().join("root.pem");
    let Some(env) = env(Some((&url, &root))).await else { return };
    let w = world(&env).await;
    let export = env.exported(json!({"entities": [w.location], "notes": []})).await;

    // The bundle's token is in the ZIP, beside what it stamps.
    let items = export.manifest["evidence"].as_array().unwrap();
    let tokens: Vec<&Value> = items.iter().filter(|i| i["transform"]["tool"] == "rfc3161").collect();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0]["derived_from"], export.manifest["bundles"][0]["manifest"]);
    assert!(tokens[0]["file"].as_str().unwrap().ends_with(".tsr"));
    assert!(export.html.contains("trusted time stamp 20"));

    // The ZIP's own token can't be in it: it is evidence beside it.
    let stamp = &export.listed["result"]["timestamp"];
    assert_eq!(stamp["state"], "stamped");
    let own = env.deps.store.path(stamp["sha256"].as_str().unwrap()).unwrap();
    let (own, root) = (own.to_str().unwrap(), root.to_str().unwrap());
    let (code, text) = verify(&export.zip, &["--stamp", own, "--root", root]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("1 trusted time stamps hold") && text.contains("the whole export existed on 20"),
        "{text}"
    );
    let (code, text) = verify(&export.zip, &["--openssl", "no-such-program"]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("needs the openssl program") && text.contains("Some checks were skipped"),
        "{text}"
    );

    // The token of something else, and a root that didn't issue it.
    let inner = env.deps.store.path(tokens[0]["sha256"].as_str().unwrap()).unwrap();
    let (code, text) = verify(&export.zip, &["--stamp", inner.to_str().unwrap(), "--root", root]);
    assert!(code == 1 && text.contains("own time stamp doesn't hold"), "{text}");
    let other = tempfile::tempdir().unwrap();
    authority(other.path()).await;
    let other = other.path().join("root.pem");
    let (code, _) = verify(&export.zip, &["--stamp", own, "--root", other.to_str().unwrap()]);
    assert_eq!(code, 1);

    // A second export finds the bundle stamped already and doesn't ask again.
    let again = env.exported(json!({"entities": [w.location], "notes": []})).await;
    let count = again.manifest["evidence"].as_array().unwrap().len();
    assert_eq!(count, items.len());
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evd006_an_authority_that_doesnt_answer_doesnt_stop_an_export() {
    let tsa = tempfile::tempdir().unwrap();
    authority(tsa.path()).await;
    let root = tsa.path().join("root.pem");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let Some(env) = env(Some((&format!("http://127.0.0.1:{port}/tsr"), &root))).await else { return };
    let w = world(&env).await;
    let export = env.exported(json!({"entities": [w.location]})).await;
    assert_eq!(export.listed["result"]["timestamp"]["state"], "failed");
    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("no trusted time stamps"), "{text}");
    env.db.drop().await;
}

/// Holds a value to the crate's part of the OpenAPI document.
fn check_schema(schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        // Another crate's part.
        if name == "CaseCitation" {
            return;
        }
        return check_schema(&openapi()["components"]["schemas"][name], value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null());
        return check_schema(wanted.unwrap_or_else(|| panic!("{at}: {value}")), value, at);
    }
    if let Some(items) = schema.get("items").filter(|_| value.is_array()) {
        for (i, item) in value.as_array().unwrap().iter().enumerate() {
            check_schema(items, item, &format!("{at}[{i}]"));
        }
        return;
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value}");
    }
    let right = match schema["type"].as_str().unwrap() {
        "null" => value.is_null(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_u64(),
        "object" => {
            let fields = value.as_object().unwrap();
            for name in schema["required"].as_array().unwrap() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, field) in fields {
                let documented = schema["properties"].get(name);
                let documented = documented.unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check_schema(documented, field, &format!("{at}.{name}"));
            }
            true
        }
        other => panic!("{at}: a {other}"),
    };
    assert!(right, "{at}: {value}");
}
