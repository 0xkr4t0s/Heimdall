//! The graph's routes on a test database, with evidence files in a directory of their own.
#![allow(clippy::unwrap_used, dead_code)]

use std::fs::File;
use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_core::canonical::sha256_hex;
use heimdall_ftm::Props;
use heimdall_graph::routes::{EvidenceFiles, router, stream_router};
use heimdall_graph::service::{Source, WriteOptions, write_entity};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone)]
struct State {
    db: Database,
    files: EvidenceFiles,
}

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.db.clone()
    }
}

impl FromRef<State> for EvidenceFiles {
    fn from_ref(state: &State) -> Self {
        state.files.clone()
    }
}

pub struct Api {
    pub app: Router,
    pub db: TestDatabase,
    /// The application's and the owner's own pools. Opening one takes a while.
    pub runtime: Database,
    pub owner: Database,
    pub dir: PathBuf,
}

impl Api {
    pub async fn new() -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        let dir = std::env::temp_dir().join(format!("heimdall-stream-{}", heimdall_core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.clone();
        let files = EvidenceFiles::new(move |sha256| File::open(from.join(sha256)));
        let (runtime, owner) = (db.runtime(), db.owner());
        let app = Router::new()
            .nest("/api", router::<State>().merge(stream_router::<State>()))
            .with_state(State { db: runtime.clone(), files });
        Some(Self { app, db, runtime, owner, dir })
    }

    pub async fn drop(self) {
        std::fs::remove_dir_all(&self.dir).unwrap();
        self.db.drop().await;
    }

    pub async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, String) {
        let req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    pub async fn case(&self) -> String {
        let id = heimdall_core::new_id();
        let mut conn = self.owner.acquire().await.unwrap();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Streams')"#)
            .bind(&id)
            .execute(&mut *conn)
            .await
            .unwrap();
        id
    }

    /// The text as an evidence item of the case; returns its hash.
    pub async fn evidence(&self, case_id: &str, text: &str) -> String {
        let sha256 = sha256_hex(text);
        std::fs::write(self.dir.join(&sha256), text).unwrap();
        let mut conn = self.owner.acquire().await.unwrap();
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin, archive_urls) \
             VALUES ($1, $2, $3, 'text/plain', now(), 'upload', '{}')",
        )
        .bind(&sha256)
        .bind(case_id)
        .bind(i64::try_from(text.len()).unwrap())
        .execute(&mut *conn)
        .await
        .unwrap();
        sha256
    }

    pub async fn try_import(&self, case_id: &str, sha256: &str, source: Option<&str>) -> (u16, Value) {
        let body = json!({"evidence_sha256": sha256, "source": source});
        let (status, text) =
            self.send("POST", &format!("/api/cases/{case_id}/graph/import"), Some(body)).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    pub async fn import(&self, case_id: &str, text: &str, source: Option<&str>) -> Value {
        let sha256 = self.evidence(case_id, text).await;
        let (status, report) = self.try_import(case_id, &sha256, source).await;
        assert_eq!(status, 200, "{report}");
        report
    }

    pub async fn export(&self, case_id: &str, query: &str) -> String {
        let (status, text) =
            self.send("GET", &format!("/api/cases/{case_id}/graph/export{query}"), None).await;
        assert_eq!(status, 200, "{text}");
        text
    }

    pub async fn exported(&self, case_id: &str, query: &str) -> Vec<Value> {
        lines(&self.export(case_id, query).await)
    }

    pub async fn write(&self, case_id: &str, schema: &str, props: &[(&str, &str)], source: Source) -> String {
        let props: Props = props.iter().map(|(p, v)| (*p, [*v])).collect();
        let mut tx = self.runtime.begin().await.unwrap();
        let w = write_entity(&mut tx, case_id, schema, &props, &source, WriteOptions::default());
        let id = w.await.unwrap().entity.id;
        tx.commit().await.unwrap();
        id
    }
}

pub fn lines(text: &str) -> Vec<Value> {
    text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

pub fn stream(entities: &[Value]) -> String {
    entities.iter().map(|e| format!("{e}\n")).collect()
}
