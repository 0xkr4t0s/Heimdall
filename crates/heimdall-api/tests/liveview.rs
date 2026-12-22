//! The live view for challenge hand-off (UI-003, ADR-0013), `tests/integration/test_liveview.py`
//! ported: one-time tokens and the authenticated WebSocket relay to the browser worker's VNC server.
//! A TCP echo server stands in for x11vnc, and the application is served on 127.0.0.1 so the
//! WebSocket is real. Needs the test Postgres and Redis.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use heimdall_api::AppState;
use heimdall_browser::liveview::{self, LiveViewAddress};
use heimdall_core::config::Settings;
use heimdall_core::ids::new_id;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_jobs::tile_queue::RedisTileRequester;
use heimdall_jobs::{Enqueuer, PgEnqueuer};
use heimdall_store::sqlx;
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

struct Live {
    base: String,
    http: reqwest_free::Client,
    session: String,
    csrf: String,
    db: heimdall_store::Database,
    redis: ConnectionManager,
    vnc_port: u16,
    _test_db: TestDatabase,
    _dir: tempfile::TempDir,
}

/// A small HTTP/1.1 client over a TCP socket (only `heimdall-egress` may build a reqwest client).
mod reqwest_free {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Clone)]
    pub struct Client {
        pub addr: String,
    }

    impl Client {
        /// `POST path` with these headers; the status and the body.
        pub async fn post(&self, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
            let mut stream = tokio::net::TcpStream::connect(&self.addr).await.unwrap();
            let mut req = format!(
                "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Length: 0\r\nConnection: close\r\n",
                self.addr
            );
            for (k, v) in headers {
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            req.push_str("\r\n");
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).await.unwrap();
            let text = String::from_utf8_lossy(&raw).into_owned();
            let status = text.split(' ').nth(1).unwrap().parse().unwrap();
            let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
            // Answers here are short and not chunked unless streamed; strip a chunk frame if any.
            let body = if body.contains("\r\n") && !body.starts_with('{') {
                body.lines().nth(1).unwrap_or_default().to_owned()
            } else {
                body
            };
            (status, body)
        }
    }
}

async fn echo_server() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 || sock.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

async fn live() -> Option<Live> {
    let test_db = TestDatabase::migrated().await?;
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let client = redis::Client::open(url.clone()).unwrap();
    let redis = ConnectionManager::new(client.clone()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::from_vars([
        ("HEIMDALL_EVIDENCE_DIR", dir.path().join("evidence").to_string_lossy().into_owned()),
        ("HEIMDALL_MAP__DIR", dir.path().join("map").to_string_lossy().into_owned()),
        ("HEIMDALL_REDIS_URL", url),
    ])
    .unwrap();
    std::fs::create_dir_all(&settings.evidence_dir).unwrap();
    let db = test_db.runtime();

    // An operator and a signed-in session, as the login route leaves them.
    let operator_id: String = {
        let mut tx = db.begin().await.unwrap();
        let new =
            heimdall_auth::service::create_operator(&mut tx, "operator", "correct horse battery staple")
                .await
                .unwrap();
        tx.commit().await.unwrap();
        new.operator.id
    };
    let (session, csrf) = (new_id(), new_id());
    sqlx::query("INSERT INTO core.session (token_hash, operator_id, csrf_token, last_seen_at) VALUES ($1, $2, $3, now())")
        .bind(hex::encode(Sha256::digest(session.as_bytes())))
        .bind(&operator_id)
        .bind(&csrf)
        .execute(db.pool())
        .await
        .unwrap();

    let store = FilesystemBlobStore::new(&settings.evidence_dir).unwrap();
    let enqueuer: Arc<dyn Enqueuer> = Arc::new(PgEnqueuer::new(db.clone()));
    let state = AppState::new(
        settings,
        db.clone(),
        redis.clone(),
        client,
        store,
        heimdall_adapters::registry(&[]).unwrap(),
        enqueuer,
        Arc::new(RedisTileRequester::new(redis.clone())),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(heimdall_api::serve(listener, heimdall_api::app(state), std::future::pending()));
    Some(Live {
        base: format!("http://{addr}"),
        http: reqwest_free::Client { addr },
        session,
        csrf,
        db,
        redis,
        vnc_port: echo_server().await,
        _test_db: test_db,
        _dir: dir,
    })
}

impl Live {
    async fn handoff(&self, run_id: &str) -> (u16, Value) {
        let cookie = format!("heimdall_session={}", self.session);
        let (status, body) = self
            .http
            .post(
                &format!("/api/runs/{run_id}/handoff"),
                &[("Cookie", &cookie), ("X-CSRF-Token", &self.csrf)],
            )
            .await;
        (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
    }

    async fn connect(
        &self,
        path: &str,
        origin: Option<&str>,
        cookie: bool,
    ) -> Result<
        (
            tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
            Option<String>,
        ),
        tokio_tungstenite::tungstenite::Error,
    > {
        let url = format!("ws{}{path}", self.base.strip_prefix("http").unwrap());
        let mut req = url.into_client_request().unwrap();
        let h = req.headers_mut();
        h.insert("Origin", HeaderValue::from_str(origin.unwrap_or(&self.base)).unwrap());
        h.insert("Sec-WebSocket-Protocol", HeaderValue::from_static("binary"));
        if cookie {
            h.insert("Cookie", HeaderValue::from_str(&format!("heimdall_session={}", self.session)).unwrap());
        }
        #[allow(clippy::disallowed_methods)] // to the API under test, on loopback
        let (ws, response) = tokio_tungstenite::connect_async(req).await?;
        let protocol =
            response.headers().get("sec-websocket-protocol").and_then(|v| v.to_str().ok()).map(str::to_owned);
        Ok((ws, protocol))
    }

    async fn waiting_run(&self, status: &str, register: bool) -> String {
        let case_id = new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Live view test')"#)
            .bind(&case_id)
            .execute(self.db.pool())
            .await
            .unwrap();
        let job_id = new_id();
        sqlx::query("INSERT INTO jobs.job (id, case_id, input) VALUES ($1, $2, '{}')")
            .bind(&job_id)
            .bind(&case_id)
            .execute(self.db.pool())
            .await
            .unwrap();
        let run_id = new_id();
        sqlx::query(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue) \
             VALUES ($1, $2, 'revimg_test', '1', $3, '{}', $4, 'browser')",
        )
        .bind(&run_id)
        .bind(&job_id)
        .bind("x".repeat(64))
        .bind(status)
        .execute(self.db.pool())
        .await
        .unwrap();
        if register {
            let address =
                LiveViewAddress { host: "127.0.0.1".into(), port: self.vnc_port, profile: "test/0".into() };
            liveview::register(&self.redis, &run_id, &address, 60.0).await.unwrap();
        }
        run_id
    }
}

fn forbidden(result: Result<impl Sized, tokio_tungstenite::tungstenite::Error>) -> bool {
    matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status() == 403)
}

#[tokio::test]
async fn ui003_handoff_relays_the_browser_session() {
    let Some(live) = live().await else { return };
    let run_id = live.waiting_run("needs_human", true).await;
    let (status, body) = live.handoff(&run_id).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!((body["profile"].as_str(), body["expires_in_s"].as_i64()), (Some("test/0"), Some(60)));
    assert_eq!(body["run_id"], run_id.as_str());
    let (mut ws, protocol) = live.connect(body["ws_path"].as_str().unwrap(), None, true).await.unwrap();
    assert_eq!(protocol.as_deref(), Some("binary"));
    ws.send(Message::Binary(b"RFB 003.008\n".to_vec().into())).await.unwrap();
    let echoed = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(echoed.into_data().as_ref(), b"RFB 003.008\n");
    let actions: Vec<String> = sqlx::query_scalar("SELECT action FROM core.audit_log WHERE subject_id = $1")
        .bind(&run_id)
        .fetch_all(live.db.pool())
        .await
        .unwrap();
    assert!(actions.contains(&"run.handoff".to_owned()), "{actions:?}");
}

#[tokio::test]
async fn handoff_token_works_once() {
    let Some(live) = live().await else { return };
    let run_id = live.waiting_run("needs_human", true).await;
    let path = live.handoff(&run_id).await.1["ws_path"].as_str().unwrap().to_owned();
    drop(live.connect(&path, None, true).await.unwrap());
    assert!(forbidden(live.connect(&path, None, true).await));
}

#[tokio::test]
async fn live_view_needs_session_same_origin_and_the_runs_token() {
    let Some(live) = live().await else { return };
    let run_id = live.waiting_run("needs_human", true).await;
    let other = live.waiting_run("needs_human", true).await;
    let path = |v: Value| v["ws_path"].as_str().unwrap().to_owned();
    let no_cookie = path(live.handoff(&run_id).await.1);
    assert!(forbidden(live.connect(&no_cookie, None, false).await));
    let evil = path(live.handoff(&run_id).await.1);
    assert!(forbidden(live.connect(&evil, Some("http://evil.example"), true).await));
    let others = path(live.handoff(&other).await.1).replace(&other, &run_id); // another run's token
    assert!(forbidden(live.connect(&others, None, true).await));
    assert!(forbidden(
        live.connect(&format!("/api/runs/{run_id}/live-view?token=made-up"), None, true).await
    ));
}

#[tokio::test]
async fn handoff_only_for_runs_waiting_with_a_live_browser() {
    let Some(live) = live().await else { return };
    let running = live.waiting_run("running", true).await;
    let (status, body) = live.handoff(&running).await;
    assert_eq!(status, 409);
    assert_eq!(body["detail"], "run is running, not waiting for you");
    let no_browser = live.waiting_run("needs_human", false).await;
    let (status, body) = live.handoff(&no_browser).await;
    assert_eq!(status, 409);
    assert!(body["detail"].as_str().unwrap().contains("isn't available"));
    assert_eq!(live.handoff("01NOSUCHRUN0000000000000000").await.0, 404);
}

#[tokio::test]
async fn handoff_needs_csrf() {
    let Some(live) = live().await else { return };
    let run_id = live.waiting_run("needs_human", true).await;
    let cookie = format!("heimdall_session={}", live.session);
    let (status, _) = live.http.post(&format!("/api/runs/{run_id}/handoff"), &[("Cookie", &cookie)]).await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn a_vnc_server_that_is_gone_refuses_the_socket() {
    let Some(live) = live().await else { return };
    let run_id = live.waiting_run("needs_human", false).await;
    // An address nothing listens on: the port of a listener just closed.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let address = LiveViewAddress { host: "127.0.0.1".into(), port, profile: "test/0".into() };
    liveview::register(&live.redis, &run_id, &address, 60.0).await.unwrap();
    let path = live.handoff(&run_id).await.1["ws_path"].as_str().unwrap().to_owned();
    assert!(forbidden(live.connect(&path, None, true).await));
}
