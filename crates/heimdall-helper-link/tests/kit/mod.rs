//! What the tests of this crate share: the routes over the test Postgres and Redis, and a stand-in for the
//! helper made of `heimdall-helper-protocol`, so a test can also be a wrong one.
#![allow(clippy::unwrap_used, dead_code, unreachable_pub)]
#![allow(clippy::disallowed_methods)] // WebSockets to the API under test, on loopback

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use axum::{Extension, Router};
use futures::{SinkExt, StreamExt};
use heimdall_auth::{CurrentOperator, service, totp};
use heimdall_core::config::{AuthSettings, Settings};
use heimdall_core::new_id;
use heimdall_core::secret::Secret;
use heimdall_core::vault::new_master_key;
use heimdall_helper_link::{
    CodeDesk, CodeState, HelperState, Hub, SignInDesk, code_router, link_router, plans_router, router,
    terminal_router,
};
use heimdall_helper_protocol::{
    FromHelper, Handshake, HelperInfo, Keys, Opening, PATH, PairingCode, PublicKey, Purpose, Reader,
    ToHelper, Writer,
};
use heimdall_http::{Problem, SessionStore, Sessions};
use heimdall_store::testing::TestDatabase;
use redis::aio::ConnectionManager;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tower::ServiceExt;

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The cookie of the one sign-in there is, while it lasts.
pub const COOKIE: &str = "heimdall_session=good";

struct SignIn {
    operator: CurrentOperator,
    ended: Arc<AtomicBool>,
}

#[async_trait]
impl SessionStore<CurrentOperator> for SignIn {
    async fn resolve(&self, token: &str) -> Result<Option<CurrentOperator>, Problem> {
        let good = token == "good" && !self.ended.load(Ordering::Relaxed);
        Ok(good.then(|| self.operator.clone()))
    }
}

pub struct Env {
    pub test_db: TestDatabase,
    pub hub: Hub,
    pub desk: CodeDesk,
    /// Set to end the operator's sign-in.
    pub signed_out: Arc<AtomicBool>,
    pub app: Router,
    pub url: String,
    pub totp_secret: String,
}

impl Env {
    pub async fn new() -> Option<Self> {
        Self::with_key(true).await
    }

    pub async fn with_key(secrets_key: bool) -> Option<Self> {
        Self::with(secrets_key.then(new_master_key)).await
    }

    pub async fn with(secrets_key: Option<Secret>) -> Option<Self> {
        let test_db = TestDatabase::migrated().await?;
        let db = test_db.runtime();
        // Redis is shared, and wrong codes are counted by name.
        let username = format!("op-{}", new_id());
        let mut tx = db.begin().await.unwrap();
        let new = service::create_operator(&mut tx, &username, "correct horse battery staple").await.unwrap();
        tx.commit().await.unwrap();
        let redis = std::env::var("HEIMDALL_TEST_REDIS_URL")
            .unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
        let redis = ConnectionManager::new(redis::Client::open(redis).unwrap()).await.unwrap();
        let hub = Hub::new(db.clone(), secrets_key.clone());
        let operator =
            CurrentOperator { id: new.operator.id, username, csrf_token: "c".into(), token_hash: "t".into() };
        let state = HelperState { hub: hub.clone(), redis, settings: AuthSettings::default() };
        let desk = CodeDesk::new(hub.clone());
        let signed_out = Arc::new(AtomicBool::new(false));
        let code = CodeState {
            desk: desk.clone(),
            db,
            settings: Arc::new(Settings { secrets_key, ..Settings::default() }),
            sessions: Sessions::new(SignIn { operator: operator.clone(), ended: signed_out.clone() }),
            sign_in_age: Duration::ZERO,
        };
        let app = Router::new()
            .nest(
                "/api",
                router(state)
                    .merge(code_router(code.clone()))
                    .merge(plans_router(SignInDesk::new(hub.clone())))
                    .layer(Extension(operator)),
            )
            .merge(link_router::<()>(hub.clone()))
            .merge(terminal_router(code));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}{PATH}", listener.local_addr().unwrap());
        let served = app.clone();
        tokio::spawn(async move { axum::serve(listener, served).await });
        Some(Self { test_db, hub, desk, signed_out, app, url, totp_secret: new.totp_secret })
    }

    pub async fn send(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        let request = request.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    pub fn code(&self, steps_ahead: u64) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        totp::code_at(&self.totp_secret, now / 30 + steps_ahead).unwrap()
    }

    pub async fn audit(&self) -> Vec<(String, Value)> {
        // The end of a call is written just after its answer.
        sleep(Duration::from_millis(200)).await;
        heimdall_store::sqlx::query_as(
            "SELECT action, details FROM core.audit_log WHERE action LIKE 'helper.%' OR action LIKE 'code.%' OR action LIKE 'settings.%' ORDER BY id",
        )
        .fetch_all(self.test_db.superuser().pool())
        .await
        .unwrap()
    }

    /// Pairs a stand-in through the socket, as the helper does.
    pub async fn paired(&self) -> Paired {
        let (code, _) = self.hub.start_pairing();
        pair(&self.url, &code).await.unwrap()
    }
}

#[derive(Clone)]
pub struct Paired {
    pub id: String,
    pub keys: Keys,
    pub api: PublicKey,
}

/// A connection past its handshake.
pub struct Line {
    pub socket: Socket,
    pub writer: Writer,
    pub reader: Reader,
}

impl Line {
    pub async fn say(&mut self, message: &FromHelper) {
        let sealed = self.writer.seal(message).unwrap();
        self.socket.send(Message::Binary(sealed.into())).await.unwrap();
    }

    /// The next message, or `None` when Heimdall has closed the connection.
    pub async fn hear(&mut self) -> Option<ToHelper> {
        loop {
            match timeout(Duration::from_secs(10), self.socket.next()).await.unwrap()? {
                Ok(Message::Binary(sealed)) => return Some(self.reader.open(&sealed).unwrap()),
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                _ => return None,
            }
        }
    }
}

pub fn info() -> HelperInfo {
    HelperInfo {
        name: "Studio".into(),
        platform: "linux x86_64".into(),
        version: "0.1.0".into(),
        actions: vec!["status".into()],
    }
}

/// The reason in Heimdall's close frame.
pub async fn refusal(socket: &mut Socket) -> String {
    loop {
        match timeout(Duration::from_secs(12), socket.next()).await.unwrap() {
            Some(Ok(Message::Close(Some(frame)))) => return frame.reason.to_string(),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            other => panic!("no refusal: {other:?}"),
        }
    }
}

pub async fn shake(url: &str, opening: &str, mut handshake: Handshake) -> Result<(Line, PublicKey), String> {
    let (mut socket, _) = connect_async(url).await.unwrap();
    socket.send(Message::Text(opening.into())).await.unwrap();
    loop {
        let message = handshake.write().unwrap();
        socket.send(Message::Binary(message.into())).await.unwrap();
        if handshake.is_finished() {
            break;
        }
        match timeout(Duration::from_secs(12), socket.next()).await.unwrap() {
            Some(Ok(Message::Binary(answer))) => handshake.read(&answer).map_err(|e| e.to_string())?,
            Some(Ok(Message::Close(Some(frame)))) => return Err(frame.reason.to_string()),
            other => panic!("{other:?}"),
        }
        if handshake.is_finished() {
            break;
        }
    }
    let (writer, reader, api) = handshake.finish().unwrap();
    Ok((Line { socket, writer, reader }, api))
}

pub async fn pair(url: &str, code: &PairingCode) -> Result<Paired, String> {
    let keys = Keys::generate().unwrap();
    let opening = Opening::new(Purpose::Pair).to_text();
    let handshake = Handshake::pair_as_helper(&opening, &keys, code).unwrap();
    let (mut line, api) = shake(url, &opening, handshake).await?;
    line.say(&FromHelper::Pair(info())).await;
    match line.socket.next().await {
        Some(Ok(Message::Binary(sealed))) => match line.reader.open(&sealed).unwrap() {
            ToHelper::Paired { helper_id } => Ok(Paired { id: helper_id, keys, api }),
            other => panic!("{other:?}"),
        },
        Some(Ok(Message::Close(Some(frame)))) => Err(frame.reason.to_string()),
        other => panic!("{other:?}"),
    }
}

pub async fn connect(url: &str, paired: &Paired) -> Result<Line, String> {
    connect_as(url, paired, info()).await
}

pub async fn connect_as(url: &str, paired: &Paired, info: HelperInfo) -> Result<Line, String> {
    let opening = Opening::new(Purpose::Connect { helper_id: paired.id.clone() }).to_text();
    let handshake = Handshake::connect_as_helper(&opening, &paired.keys, paired.api).unwrap();
    let (mut line, _) = shake(url, &opening, handshake).await?;
    line.say(&FromHelper::Hello(info)).await;
    Ok(line)
}

/// [`connect`], and wait until Heimdall lists it.
pub async fn connected(env: &Env, paired: &Paired) -> Line {
    let line = connect(&env.url, paired).await.unwrap();
    until(|| env.hub.connected().is_some()).await;
    line
}

pub async fn until(holds: impl Fn() -> bool) {
    for _ in 0..200 {
        if holds() {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("it never happened");
}
