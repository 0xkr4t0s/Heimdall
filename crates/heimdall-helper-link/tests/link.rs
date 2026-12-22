//! NFR-013: the API's end of the local helper, over a real WebSocket and the test Postgres and Redis.
//! The helper here is a stand-in made of `heimdall-helper-protocol`, so a test can also be a wrong
//! one; the real one has its own tests in `tools/helper/`.
#![allow(clippy::unwrap_used)]
#![allow(clippy::disallowed_methods)] // WebSockets to the API under test, on loopback

use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use axum::{Extension, Router};
use futures::{SinkExt, StreamExt};
use heimdall_auth::{CurrentOperator, service, totp};
use heimdall_core::config::AuthSettings;
use heimdall_core::new_id;
use heimdall_core::vault::new_master_key;
use heimdall_helper_link::{Caller, HelperState, Hub, Step, link_router, router};
use heimdall_helper_protocol::action::Limits;
use heimdall_helper_protocol::{
    Failure, FailureCode, FromHelper, Handshake, HelperInfo, Keys, Opening, PATH, PairingCode, PublicKey,
    Purpose, Reader, Status, ToHelper, Writer,
};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tower::ServiceExt;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Env {
    test_db: TestDatabase,
    hub: Hub,
    app: Router,
    url: String,
    totp_secret: String,
}

impl Env {
    async fn new() -> Option<Self> {
        Self::with_key(true).await
    }

    async fn with_key(secrets_key: bool) -> Option<Self> {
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
        let hub = Hub::new(db, secrets_key.then(new_master_key));
        let operator =
            CurrentOperator { id: new.operator.id, username, csrf_token: "c".into(), token_hash: "t".into() };
        let state = HelperState { hub: hub.clone(), redis, settings: AuthSettings::default() };
        let app = Router::new()
            .nest("/api", router(state).layer(Extension(operator)))
            .merge(link_router::<()>(hub.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}{PATH}", listener.local_addr().unwrap());
        let served = app.clone();
        tokio::spawn(async move { axum::serve(listener, served).await });
        Some(Self { test_db, hub, app, url, totp_secret: new.totp_secret })
    }

    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        let request = request.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn code(&self, steps_ahead: u64) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        totp::code_at(&self.totp_secret, now / 30 + steps_ahead).unwrap()
    }

    async fn audit(&self) -> Vec<(String, Value)> {
        // The end of a call is written just after its answer.
        sleep(Duration::from_millis(200)).await;
        heimdall_store::sqlx::query_as(
            "SELECT action, details FROM core.audit_log WHERE action LIKE 'helper.%' ORDER BY id",
        )
        .fetch_all(self.test_db.superuser().pool())
        .await
        .unwrap()
    }

    /// Pairs a stand-in through the socket, as the helper does.
    async fn paired(&self) -> Paired {
        let (code, _) = self.hub.start_pairing();
        pair(&self.url, &code).await.unwrap()
    }
}

#[derive(Clone)]
struct Paired {
    id: String,
    keys: Keys,
    api: PublicKey,
}

/// A connection past its handshake.
struct Line {
    socket: Socket,
    writer: Writer,
    reader: Reader,
}

impl Line {
    async fn say(&mut self, message: &FromHelper) {
        let sealed = self.writer.seal(message).unwrap();
        self.socket.send(Message::Binary(sealed.into())).await.unwrap();
    }

    /// The next message, or `None` when Heimdall has closed the connection.
    async fn hear(&mut self) -> Option<ToHelper> {
        loop {
            match timeout(Duration::from_secs(10), self.socket.next()).await.unwrap()? {
                Ok(Message::Binary(sealed)) => return Some(self.reader.open(&sealed).unwrap()),
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                _ => return None,
            }
        }
    }
}

fn info() -> HelperInfo {
    HelperInfo {
        name: "Studio".into(),
        platform: "linux x86_64".into(),
        version: "0.1.0".into(),
        actions: vec!["status".into()],
    }
}

/// The reason in Heimdall's close frame.
async fn refusal(socket: &mut Socket) -> String {
    loop {
        match timeout(Duration::from_secs(12), socket.next()).await.unwrap() {
            Some(Ok(Message::Close(Some(frame)))) => return frame.reason.to_string(),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            other => panic!("no refusal: {other:?}"),
        }
    }
}

async fn shake(url: &str, opening: &str, mut handshake: Handshake) -> Result<(Line, PublicKey), String> {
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

async fn pair(url: &str, code: &PairingCode) -> Result<Paired, String> {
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

async fn connect(url: &str, paired: &Paired) -> Result<Line, String> {
    let opening = Opening::new(Purpose::Connect { helper_id: paired.id.clone() }).to_text();
    let handshake = Handshake::connect_as_helper(&opening, &paired.keys, paired.api).unwrap();
    let (mut line, _) = shake(url, &opening, handshake).await?;
    line.say(&FromHelper::Hello(info())).await;
    Ok(line)
}

/// [`connect`], and wait until Heimdall lists it.
async fn connected(env: &Env, paired: &Paired) -> Line {
    let line = connect(&env.url, paired).await.unwrap();
    until(|| env.hub.connected().is_some()).await;
    line
}

async fn until(holds: impl Fn() -> bool) {
    for _ in 0..200 {
        if holds() {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("it never happened");
}

#[tokio::test]
async fn nfr013_a_helper_is_paired_from_settings_and_connects() {
    let Some(env) = Env::new().await else { return };
    let (status, body) = env.send("GET", "/api/helper", None).await;
    assert_eq!(
        (status, body),
        (
            200,
            json!({"paired": null, "connected": false, "actions": [], "pairing_expires_at": null, "problem": null})
        )
    );
    let (status, body) = env.send("POST", "/api/helper/pairing", Some(json!({"totp": env.code(0)}))).await;
    assert_eq!(status, 200, "{body}");
    let code = PairingCode::parse(body["code"].as_str().unwrap()).unwrap();
    let (_, waiting) = env.send("GET", "/api/helper", None).await;
    assert_eq!(waiting["pairing_expires_at"], body["expires_at"]);

    let paired = pair(&env.url, &code).await.unwrap();
    let mut line = connected(&env, &paired).await;
    let (_, body) = env.send("GET", "/api/helper", None).await;
    assert_eq!(body["paired"]["name"], "Studio");
    assert_eq!(body["connected"], true);
    assert_eq!(body["actions"], json!(["status"]));
    assert_eq!(body["pairing_expires_at"], Value::Null);
    // One helper at a time.
    let (status, body) = env.send("POST", "/api/helper/pairing", Some(json!({"totp": env.code(1)}))).await;
    assert_eq!((status, &body["detail"]), (409, &json!("a helper is already paired; disconnect it first")));

    // Heimdall's private key is sealed, and the helper's never came here.
    let (helper_key, sealed): (String, String) =
        heimdall_store::sqlx::query_as("SELECT helper_key, own_keys_sealed FROM core.helper")
            .fetch_one(env.test_db.superuser().pool())
            .await
            .unwrap();
    assert_eq!(helper_key, paired.keys.public().to_text());
    assert!(Keys::from_secret_text(&sealed).is_err());

    let (status, _) = env.send("DELETE", "/api/helper", None).await;
    assert_eq!(status, 204);
    assert_eq!(line.hear().await, Some(ToHelper::Forget));
    assert_eq!(line.hear().await, None);
    assert_eq!(connect(&env.url, &paired).await.err().as_deref(), Some("unknown_helper"));
    assert_eq!(env.send("DELETE", "/api/helper", None).await.0, 404);
    let actions: Vec<String> = env.audit().await.into_iter().map(|(a, _)| a).collect();
    assert_eq!(actions, ["helper.pairing_started", "helper.paired", "helper.disconnected"]);
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_pairing_needs_a_fresh_authenticator_code() {
    let Some(env) = Env::new().await else { return };
    let ask = |totp: String| env.send("POST", "/api/helper/pairing", Some(json!({"totp": totp})));
    let code = env.code(0);
    assert_eq!(ask(code.clone()).await.0, 200);
    // The same code again, a wrong one, and none.
    assert_eq!(ask(code).await.0, 422);
    assert_eq!(ask("not a code".into()).await.0, 422);
    assert_eq!(env.send("POST", "/api/helper/pairing", Some(json!({}))).await.0, 422);
    // Guessing stops, as at sign-in, even with the right code.
    for _ in 0..3 {
        assert_eq!(ask("000000x".into()).await.0, 422);
    }
    assert_eq!(ask(env.code(1)).await.0, 429);
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_pairing_needs_a_key_to_seal_with() {
    let Some(env) = Env::with_key(false).await else { return };
    let (_, body) = env.send("GET", "/api/helper", None).await;
    assert!(body["problem"].as_str().unwrap().starts_with("HEIMDALL_SECRETS_KEY is not set"));
    let code = env.code(0);
    assert_eq!(env.send("POST", "/api/helper/pairing", Some(json!({"totp": code}))).await.0, 409);
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_a_pairing_code_works_once_and_not_after_its_time() {
    let Some(env) = Env::new().await else { return };
    // None was asked for.
    assert_eq!(pair(&env.url, &PairingCode::random()).await.err().as_deref(), Some("code"));
    let (code, _) = env.hub.start_pairing();
    // A wrong one doesn't use the right one up.
    assert_eq!(pair(&env.url, &PairingCode::random()).await.err().as_deref(), Some("code"));
    // Replaced, taken back, expired.
    let (newer, _) = env.hub.start_pairing();
    assert_eq!(pair(&env.url, &code).await.err().as_deref(), Some("code"));
    assert_eq!(env.send("DELETE", "/api/helper/pairing", None).await.0, 204);
    assert_eq!(pair(&env.url, &newer).await.err().as_deref(), Some("code"));
    let (short, _) = env.hub.start_pairing_for(Duration::from_millis(1));
    sleep(Duration::from_millis(5)).await;
    assert_eq!(env.hub.pairing_until(), None);
    assert_eq!(pair(&env.url, &short).await.err().as_deref(), Some("code"));
    // Two at once with one code: one is paired.
    let (code, _) = env.hub.start_pairing();
    let (one, two) = tokio::join!(pair(&env.url, &code), pair(&env.url, &code));
    assert_eq!(usize::from(one.is_ok()) + usize::from(two.is_ok()), 1);
    // And used.
    assert_eq!(pair(&env.url, &code).await.err().as_deref(), Some("code"));
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_only_the_paired_helper_connects() {
    let Some(env) = Env::new().await else { return };
    let paired = env.paired().await;
    // Another key, for the right id and Heimdall's right key.
    let stranger = Paired { keys: Keys::generate().unwrap(), ..paired.clone() };
    assert_eq!(connect(&env.url, &stranger).await.err().as_deref(), Some("key"));
    let other = Paired { id: new_id(), ..paired.clone() };
    assert_eq!(connect(&env.url, &other).await.err().as_deref(), Some("unknown_helper"));
    // Another version of the protocol, and rubbish.
    for text in [r#"{"protocol":2,"purpose":"pair"}"#, "hello"] {
        let (mut socket, _) = connect_async(&env.url).await.unwrap();
        socket.send(Message::Text(text.into())).await.unwrap();
        assert_eq!(refusal(&mut socket).await, "protocol");
    }
    // A page in the operator's browser: it always names where it comes from.
    let mut request = env.url.as_str().into_client_request().unwrap();
    request.headers_mut().insert("origin", "http://127.0.0.1:8080".parse().unwrap());
    assert!(connect_async(request).await.is_err());
    assert!(env.hub.connected().is_none());
    connected(&env, &paired).await;
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_a_replayed_connection_is_not_the_helper() {
    let Some(env) = Env::new().await else { return };
    let paired = env.paired().await;
    // What someone listening saw the helper send: the opening, its handshake message, its hello.
    let opening = Opening::new(Purpose::Connect { helper_id: paired.id.clone() }).to_text();
    let mut handshake = Handshake::connect_as_helper(&opening, &paired.keys, paired.api).unwrap();
    let (mut socket, _) = connect_async(&env.url).await.unwrap();
    let first = handshake.write().unwrap();
    socket.send(Message::Text(opening.clone().into())).await.unwrap();
    socket.send(Message::Binary(first.clone().into())).await.unwrap();
    let Some(Ok(Message::Binary(answer))) = socket.next().await else { panic!() };
    handshake.read(&answer).unwrap();
    let (mut writer, ..) = handshake.finish().unwrap();
    let hello = writer.seal(&FromHelper::Hello(info())).unwrap();
    socket.send(Message::Binary(hello.clone().into())).await.unwrap();
    until(|| env.hub.connected().is_some()).await;
    drop(socket);
    until(|| env.hub.connected().is_none()).await;

    let (mut socket, _) = connect_async(&env.url).await.unwrap();
    socket.send(Message::Text(opening.into())).await.unwrap();
    socket.send(Message::Binary(first.into())).await.unwrap();
    let Some(Ok(Message::Binary(_))) = socket.next().await else { panic!() };
    socket.send(Message::Binary(hello.into())).await.unwrap();
    assert_eq!(refusal(&mut socket).await, "key");
    assert!(env.hub.connected().is_none());
    env.test_db.drop().await;
}

fn report() -> Value {
    let limits = Limits { memory_mb: 1, cpus: 1.0, processes: 1, scratch_mb: 1, timeout_s: 1, at_once: 1 };
    json!({"version": "0.1.0", "docker_version": "29.0.0", "docker_problem": null, "containers": 0, "limits": limits})
}

#[tokio::test]
async fn nfr013_a_call_is_answered_and_written_to_the_audit_log() {
    let Some(env) = Env::new().await else { return };
    let not_paired = env.hub.call(Caller::operator(), &Status {}).await.err().unwrap();
    assert_eq!(not_paired.code, FailureCode::NotPaired);
    let paired = env.paired().await;
    let not_connected = env.hub.call(Caller::operator(), &Status {}).await.err().unwrap();
    assert_eq!(not_connected.code, FailureCode::NotConnected);
    assert_eq!(env.send("POST", "/api/helper/status", None).await.0, 503);

    let mut line = connected(&env, &paired).await;
    let answered = async {
        let Some(ToHelper::Request { id, action, input }) = line.hear().await else { panic!() };
        assert_eq!((action.as_str(), input), ("status", json!({})));
        line.say(&FromHelper::Done { id, output: report() }).await;
        // Two at once, answered the other way round, with a part before the end.
        let Some(ToHelper::Request { id: one, .. }) = line.hear().await else { panic!() };
        let Some(ToHelper::Request { id: two, .. }) = line.hear().await else { panic!() };
        let failure = Failure::new(FailureCode::UnknownAction, "no such action");
        line.say(&FromHelper::Failed { id: two, failure }).await;
        line.say(&FromHelper::Event { id: one, event: json!("part") }).await;
        line.say(&FromHelper::Done { id: one, output: json!("all") }).await;
        // An answer to nothing is no trouble.
        line.say(&FromHelper::Done { id: 99, output: json!(1) }).await;
    };
    let asked = async {
        let (status, body) = env.send("POST", "/api/helper/status", None).await;
        assert_eq!((status, body), (200, report()));
        let caller = Caller { actor: "adapter:ai_extract".into(), case_id: Some("case-1".into()) };
        let mut one = env.hub.call_raw(caller, "one", json!({"secret": "case text"})).await.unwrap();
        let mut two = env.hub.call_raw(Caller::operator(), "two", json!({})).await.unwrap();
        assert_eq!(two.next().await.unwrap_err().code, FailureCode::UnknownAction);
        assert_eq!(one.next().await, Ok(Step::Event(json!("part"))));
        assert_eq!(one.next().await, Ok(Step::Done(json!("all"))));
    };
    tokio::join!(answered, asked);

    let log = env.audit().await;
    assert!(!format!("{log:?}").contains("case text"));
    let seen = |what: &str, action: &str| -> Vec<Value> {
        log.iter().filter(|(a, d)| a == what && d["action"] == action).map(|(_, d)| d.clone()).collect()
    };
    for (action, outcome) in [("status", "done"), ("one", "done"), ("two", "unknown_action")] {
        let (began, ended) = (seen("helper.action", action), seen("helper.action_ended", action));
        assert_eq!((began.len(), ended.len()), (1, 1), "{action}");
        assert_eq!(began[0]["request"], ended[0]["request"]);
        assert_eq!(ended[0]["outcome"], outcome);
    }
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_dropping_a_call_cancels_it_and_a_lost_connection_ends_it() {
    let Some(env) = Env::new().await else { return };
    let paired = env.paired().await;
    let mut line = connected(&env, &paired).await;
    let call = env.hub.call_raw(Caller::operator(), "long", json!({})).await.unwrap();
    let Some(ToHelper::Request { id, .. }) = line.hear().await else { panic!() };
    drop(call);
    assert_eq!(line.hear().await, Some(ToHelper::Cancel { id }));
    line.say(&FromHelper::Failed { id, failure: Failure::new(FailureCode::Cancelled, "cancelled") }).await;
    let ended = env.audit().await.pop().unwrap();
    assert_eq!((ended.0.as_str(), &ended.1["outcome"]), ("helper.action_ended", &json!("cancelled")));

    // A second connection of the same helper takes over; the first one's calls are lost.
    let mut waiting = env.hub.call_raw(Caller::operator(), "long", json!({})).await.unwrap();
    let mut newer = connect(&env.url, &paired).await.unwrap();
    assert_eq!(waiting.next().await.unwrap_err().code, FailureCode::ConnectionLost);
    assert!(matches!(line.hear().await, Some(ToHelper::Request { .. })));
    assert_eq!(line.hear().await, None);
    let mut last = env.hub.call_raw(Caller::operator(), "long", json!({})).await.unwrap();
    assert!(matches!(newer.hear().await, Some(ToHelper::Request { .. })));
    drop(newer);
    assert_eq!(last.next().await.unwrap_err().code, FailureCode::ConnectionLost);
    until(|| env.hub.connected().is_none()).await;
    let outcomes: Vec<Value> = env
        .audit()
        .await
        .into_iter()
        .filter(|(a, _)| a == "helper.action_ended")
        .map(|(_, d)| d["outcome"].clone())
        .collect();
    assert_eq!(outcomes, ["cancelled", "connection_lost", "connection_lost"]);
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_a_caller_that_falls_behind_loses_only_its_own_call() {
    let Some(env) = Env::new().await else { return };
    let paired = env.paired().await;
    let mut line = connected(&env, &paired).await;
    let mut slow = env.hub.call_raw(Caller::operator(), "flood", json!({})).await.unwrap();
    let Some(ToHelper::Request { id, .. }) = line.hear().await else { panic!() };
    for n in 0..1100 {
        line.say(&FromHelper::Event { id, event: json!(n) }).await;
    }
    assert_eq!(line.hear().await, Some(ToHelper::Cancel { id }));
    line.say(&FromHelper::Failed { id, failure: Failure::new(FailureCode::Cancelled, "cancelled") }).await;
    let mut other = env.hub.call_raw(Caller::operator(), "other", json!({})).await.unwrap();
    let Some(ToHelper::Request { id, .. }) = line.hear().await else { panic!() };
    line.say(&FromHelper::Done { id, output: json!("fine") }).await;
    assert_eq!(other.next().await, Ok(Step::Done(json!("fine"))));
    let mut parts = 0;
    let end = loop {
        match slow.next().await {
            Ok(_) => parts += 1,
            Err(failure) => break failure,
        }
    };
    assert_eq!((parts, end.code), (1024, FailureCode::Internal));
    // Too much in the other direction is refused without costing the connection.
    let big = json!("x".repeat(heimdall_helper_protocol::MAX_MESSAGE));
    let mut big = env.hub.call_raw(Caller::operator(), "big", big).await.unwrap();
    assert_eq!(big.next().await.unwrap_err().code, FailureCode::BadInput);
    assert!(env.hub.connected().is_some());
    env.test_db.drop().await;
}

#[tokio::test]
async fn nfr013_the_helper_can_disconnect_too() {
    let Some(env) = Env::new().await else { return };
    let paired = env.paired().await;
    let mut line = connected(&env, &paired).await;
    line.say(&FromHelper::Leave).await;
    assert_eq!(line.hear().await, None);
    until(|| env.hub.connected().is_none()).await;
    assert_eq!(env.send("GET", "/api/helper", None).await.1["paired"], Value::Null);
    assert_eq!(connect(&env.url, &paired).await.err().as_deref(), Some("unknown_helper"));
    let log = env.audit().await;
    assert_eq!(log.last().unwrap(), &("helper.disconnected".to_owned(), json!({"from": "helper"})));
    env.test_db.drop().await;
}
