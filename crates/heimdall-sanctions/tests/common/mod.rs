//! A made-up OpenSanctions behind the egress route's proxy, a case on the test Postgres, the crate's
//! routes over it, and the check of an answer against the crate's part of the OpenAPI document. Every
//! name is invented.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer, SeenRequest};
use heimdall_core::config::Settings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_ftm::Props;
use heimdall_graph::service::{Source as Stated, WriteOptions, write_entity};
use heimdall_sanctions::load::refresh_from;
use heimdall_sanctions::reference::{self, ReferenceState};
use heimdall_sanctions::source::Source;
use heimdall_sanctions::{Refreshed, SanctionsError, Which};
use heimdall_store::Database;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use tower::ServiceExt;

pub const BASE: &str = "http://data.example.org";

/// What the server publishes, by collection, and how its next answers fail.
#[derive(Default)]
pub struct Published {
    files: HashMap<String, (String, Vec<u8>, String)>,
    /// Answers given to the next requests of a file, before the real one.
    pub instead: Vec<Reply>,
}

#[derive(Clone, Default)]
pub struct Publisher(pub Arc<Mutex<Published>>);

impl Publisher {
    /// Publishes `lines` as `version` of `dataset`.
    pub fn publish(&self, dataset: &str, version: &str, lines: &[Value]) {
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let sum = hex::encode(Sha1::digest(body.as_bytes()));
        let file = (version.to_owned(), body.into_bytes(), sum);
        self.0.lock().unwrap().files.insert(dataset.to_owned(), file);
    }

    /// Makes the index name another checksum than the file has.
    pub fn spoil(&self, dataset: &str) {
        self.0.lock().unwrap().files.get_mut(dataset).unwrap().2 = "0".repeat(40);
    }

    pub fn file(&self, dataset: &str) -> Vec<u8> {
        self.0.lock().unwrap().files[dataset].1.clone()
    }

    pub fn instead(&self, replies: impl IntoIterator<Item = Reply>) {
        self.0.lock().unwrap().instead.extend(replies);
    }

    fn answer(&self, request: &SeenRequest) -> Reply {
        let mut published = self.0.lock().unwrap();
        let path = request.target.strip_prefix(BASE).unwrap_or(&request.target);
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        match parts.as_slice() {
            ["datasets", "latest", dataset, "index.json"] => {
                let Some((version, body, sum)) = published.files.get(*dataset) else {
                    return Reply::status(404);
                };
                let index = json!({
                    "name": dataset, "title": format!("List of {dataset}"), "version": version,
                    "publisher": {"name": "Example Press"}, "last_export": "2026-12-13T17:48:51",
                    "resources": [
                        {"name": "names.txt", "url": format!("{BASE}/names.txt"), "checksum": "x", "size": 1},
                        {"name": "entities.ftm.json", "url": format!("{BASE}/artifacts/{dataset}/{version}/entities.ftm.json"),
                         "checksum": sum, "size": body.len()},
                    ],
                });
                Reply::status(200).body(index.to_string())
            }
            ["artifacts", dataset, version, "entities.ftm.json"] => {
                if !published.instead.is_empty() {
                    return published.instead.remove(0);
                }
                let Some((now, body, _)) = published.files.get(*dataset) else { return Reply::status(404) };
                assert_eq!(now, version);
                match request
                    .header("range")
                    .and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse().ok())
                {
                    Some(from) => {
                        let from: usize = from;
                        Reply::status(206).body(body[from..].to_vec())
                    }
                    None => Reply::status(200).body(body.clone()),
                }
            }
            _ => Reply::status(404),
        }
    }
}

/// The server, its settings and the folder downloads go to.
pub struct World {
    pub publisher: Publisher,
    pub server: ScriptedServer,
    pub settings: Settings,
    pub dir: tempfile::TempDir,
}

pub async fn world(datasets: &[&str]) -> World {
    let publisher = Publisher::default();
    let answering = publisher.clone();
    let server = ScriptedServer::start(move |request| answering.answer(request)).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let settings = settings(dir.path(), &server.url(), datasets);
    World { publisher, server, settings, dir }
}

pub fn settings(dir: &Path, proxy: &str, datasets: &[&str]) -> Settings {
    let vars = [
        ("HEIMDALL_EVIDENCE_DIR", dir.join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_SANCTIONS__URL", BASE.to_owned()),
        ("HEIMDALL_SANCTIONS__DATASETS", json!(datasets).to_string()),
        ("HEIMDALL_REFERENCE__DATASETS", json!(datasets).to_string()),
        ("HEIMDALL_EGRESS__ROUTES", json!({"direct": {"proxy": proxy}}).to_string()),
    ];
    Settings::from_vars(vars.map(|(k, v)| (k.to_owned(), v))).unwrap()
}

impl World {
    pub async fn refresh(&self, db: &Database, which: Which) -> Result<Vec<Refreshed>, SanctionsError> {
        let source = Source::from_settings(&self.settings)?.with_first_delay(Duration::from_millis(1));
        refresh_from(db, &self.settings, &source, which, &|_| {}).await
    }

    /// Brings the reference shelf up to date, with the settings' datasets.
    pub async fn shelve(
        &self,
        db: &Database,
        which: Which,
    ) -> Result<Vec<reference::Refreshed>, SanctionsError> {
        let source = Source::from_settings(&self.settings)?.with_first_delay(Duration::from_millis(1));
        reference::load::refresh_from(db, &self.settings, &source, which, &|_| {}).await
    }

    /// The store of the case files.
    pub fn store(&self) -> FilesystemBlobStore {
        FilesystemBlobStore::new(self.dir.path().join("evidence")).unwrap()
    }

    /// Asks the routes of the shelf; with a body it is a POST.
    pub async fn ask(&self, db: &Database, uri: &str, body: Option<Value>) -> (u16, Value) {
        let state = ReferenceState { db: db.clone(), store: self.store() };
        let app: Router = Router::new().nest("/api", reference::router(state));
        let request = match body {
            Some(body) => Request::post(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => Request::get(uri).body(Body::empty()),
        };
        answer(app, request.unwrap()).await
    }

    /// How often the file of a collection was asked for.
    pub fn downloads(&self) -> usize {
        self.server.targets().iter().filter(|t| t.ends_with("entities.ftm.json")).count()
    }

    /// Nothing of a download is left behind.
    pub fn clean(&self) -> bool {
        std::fs::read_dir(self.settings.sanctions_dir()).map_or(true, |mut d| d.next().is_none())
    }
}

/// A line of the file. `properties` as FollowTheMoney has them, one value or several.
pub fn line(id: &str, schema: &str, properties: Value) -> Value {
    let properties: serde_json::Map<String, Value> = properties
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), if v.is_array() { v.clone() } else { json!([v]) }))
        .collect();
    let caption = properties.get("name").map_or(json!(id), |n| n[0].clone());
    json!({
        "id": id, "schema": schema, "caption": caption, "properties": properties,
        "datasets": ["xx_list"], "referents": [], "target": true,
        "first_seen": "2026-01-01T00:00:00", "last_seen": "2026-12-01T00:00:00", "last_change": "2026-11-01T00:00:00",
    })
}

pub async fn case(db: &Database, id: &str) {
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Harbour fire')"#)
        .bind(id)
        .execute(db.pool())
        .await
        .unwrap();
}

/// Writes an entity as the operator and returns its id.
pub async fn state(db: &Database, case: &str, schema: &str, props: Value) -> String {
    state_as(db, case, schema, props, &Stated::operator()).await
}

pub async fn state_as(db: &Database, case: &str, schema: &str, props: Value, source: &Stated) -> String {
    let mut given = Props::new();
    for (name, values) in props.as_object().unwrap() {
        given.set(name, values.as_array().unwrap().iter().map(|v| v.as_str().unwrap()));
    }
    let mut tx = db.begin().await.unwrap();
    let written = write_entity(&mut tx, case, schema, &given, source, WriteOptions::default()).await.unwrap();
    tx.commit().await.unwrap();
    written.entity.id
}

#[derive(Clone)]
struct State(Database);

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.0.clone()
    }
}

pub async fn get(db: &Database, uri: &str) -> (u16, Value) {
    let app: Router = Router::new().nest("/api", heimdall_sanctions::router()).with_state(State(db.clone()));
    answer(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

async fn answer(app: Router, request: Request<Body>) -> (u16, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

/// Holds `answer` to the document's schema `name`.
pub fn conforms(name: &str, answer: &Value) {
    let schema = json!({"$ref": format!("#/components/schemas/{name}")});
    check(&heimdall_sanctions::routes::openapi(), &schema, answer, "answer");
}

/// Checks `value` against a schema of the document: every required key, no key it doesn't name, and
/// the types and enums it uses.
fn check(document: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return check(document, &document["components"]["schemas"][name], value, at);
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
        "boolean" => assert!(value.is_boolean(), "{at}: {value}"),
        "array" => {
            for (n, v) in value.as_array().unwrap().iter().enumerate() {
                check(document, &schema["items"], v, &format!("{at}[{n}]"));
            }
        }
        "object" => {
            let fields = value.as_object().unwrap();
            if let Some(each) = schema.get("additionalProperties") {
                for (name, v) in fields {
                    check(document, each, v, &format!("{at}.{name}"));
                }
                return;
            }
            for name in schema["required"].as_array().unwrap() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, v) in fields {
                let field = schema["properties"]
                    .get(name)
                    .unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check(document, field, v, &format!("{at}.{name}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}
