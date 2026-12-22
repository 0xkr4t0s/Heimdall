//! AI-016: the API's end of the Code panel, with a stand-in for the helper (`kit`) and real WebSockets on
//! both sides. What runs in the container has its own tests in `tools/helper/`.
#![allow(clippy::unwrap_used)]
#![allow(clippy::disallowed_methods)] // WebSockets to the API under test, on loopback

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use heimdall_ai::keys;
use heimdall_ai::plans::PlanId;
use heimdall_core::vault::{Vault, new_master_key};
use heimdall_helper_protocol::coding::{
    Bytes, CodeEnd, CodeEnded, CodeEvent, CodeMessage, KeptSession, Size, StorageReport,
};
use heimdall_helper_protocol::{Failure, FailureCode, FromHelper, HelperInfo, ToHelper};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

mod kit;
use kit::{COOKIE, Env, Line, Socket, connect_as, info, until};

/// A helper that knows the coding container.
async fn with_helper(env: &Env) -> Line {
    let paired = env.paired().await;
    let actions = ["status", "code_session", "code_storage", "code_clean_up"].map(str::to_owned).to_vec();
    let line = connect_as(&env.url, &paired, HelperInfo { actions, ..info() }).await.unwrap();
    until(|| env.hub.connected().is_some()).await;
    line
}

async fn event(line: &mut Line, id: u64, event: CodeEvent) {
    line.say(&FromHelper::Event { id, event: serde_json::to_value(event).unwrap() }).await;
}

async fn output(line: &mut Line, id: u64, data: &[u8]) {
    event(line, id, CodeEvent::Output { data: Bytes(data.to_vec()) }).await;
}

async fn done(line: &mut Line, id: u64, reason: CodeEnd) {
    let ended = CodeEnded { session: "0a1b2c3d".into(), reason };
    line.say(&FromHelper::Done { id, output: serde_json::to_value(ended).unwrap() }).await;
}

/// The next message to the action, as its own type.
async fn message(line: &mut Line) -> CodeMessage {
    match line.hear().await {
        Some(ToHelper::Message { message, .. }) => serde_json::from_value(message).unwrap(),
        other => panic!("{other:?}"),
    }
}

/// Starts a session and brings its terminal up. The id of the call.
async fn started(env: &Env, line: &mut Line) -> u64 {
    let (status, body) = env.send("POST", "/api/code/session", Some(json!({"cols": 80, "rows": 24}))).await;
    assert_eq!(status, 200, "{body}");
    let Some(ToHelper::Request { id, .. }) = line.hear().await else { panic!("no request") };
    event(line, id, CodeEvent::Started { session: "0a1b2c3d".into() }).await;
    phase(env, "running").await;
    id
}

async fn code(env: &Env) -> Value {
    let (status, body) = env.send("GET", "/api/code", None).await;
    assert_eq!(status, 200);
    body
}

async fn phase(env: &Env, wanted: &str) {
    for _ in 0..200 {
        let now = code(env).await;
        if now["session"]["phase"].as_str().unwrap_or("none") == wanted {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("the session never was {wanted}");
}

async fn link(env: &Env) -> String {
    let (status, body) = env.send("POST", "/api/code/terminal", None).await;
    assert_eq!((status, &body["expires_in_s"]), (200, &json!(60)), "{body}");
    body["ws_path"].as_str().unwrap().to_owned()
}

/// Opens the terminal as a page of `origin` would. The error is the HTTP status.
async fn open(env: &Env, path: &str, origin: Option<&str>, cookie: Option<&str>) -> Result<Socket, u16> {
    let (scheme_and_host, _) = env.url.split_once("/api").unwrap();
    let mut request = format!("{scheme_and_host}{path}").into_client_request().unwrap();
    for (name, value) in [("origin", origin), ("cookie", cookie)] {
        if let Some(value) = value {
            request.headers_mut().insert(name, value.parse().unwrap());
        }
    }
    match connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tokio_tungstenite::tungstenite::Error::Http(refused)) => Err(refused.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

fn own_origin(env: &Env) -> String {
    env.url.split_once("/api").unwrap().0.replace("ws://", "http://")
}

async fn terminal(env: &Env) -> Socket {
    let path = link(env).await;
    open(env, &path, Some(&own_origin(env)), Some(COOKIE)).await.unwrap()
}

/// The next message, or `None` once the terminal is closed.
async fn next(socket: &mut Socket) -> Option<Message> {
    match timeout(Duration::from_secs(10), socket.next()).await.unwrap() {
        Some(Ok(Message::Close(_)) | Err(_)) | None => None,
        Some(Ok(message)) => Some(message),
    }
}

/// What was shown before the terminal was opened.
async fn past(socket: &mut Socket) -> Vec<u8> {
    let Some(Message::Binary(past)) = next(socket).await else { panic!("no past") };
    assert_eq!(next(socket).await, Some(Message::Text(r#"{"type":"live"}"#.into())));
    past.to_vec()
}

#[tokio::test]
async fn ai016_a_session_runs_in_the_helper_and_shows_in_the_browser() {
    let Some(env) = Env::new().await else { return };
    assert_eq!(code(&env).await, json!({"helper": "not_paired", "session": null, "last_end": null}));
    let mut line = with_helper(&env).await;
    assert_eq!(code(&env).await["helper"], "ready");

    let (status, body) = env.send("POST", "/api/code/session", Some(json!({"cols": 1000, "rows": 30}))).await;
    assert_eq!((status, &body["session"]["phase"]), (200, &json!("starting")), "{body}");
    let Some(ToHelper::Request { id, action, input }) = line.hear().await else { panic!("no request") };
    assert_eq!(action, "code_session");
    assert_eq!(input, json!({"session": null, "size": {"cols": 500, "rows": 30}}));
    event(&mut line, id, CodeEvent::Progress { text: "Copying the source".into() }).await;
    until(|| env.desk.now().0.is_some_and(|s| s.progress.as_deref() == Some("Copying the source"))).await;
    // Nothing to look at yet, and one at a time.
    assert_eq!(env.send("POST", "/api/code/terminal", None).await.0, 409);
    let (status, body) = env.send("POST", "/api/code/session", Some(json!({"cols": 80, "rows": 24}))).await;
    assert_eq!((status, &body["detail"]), (409, &json!("a coding session is already running")));

    event(&mut line, id, CodeEvent::Started { session: "0a1b2c3d".into() }).await;
    output(&mut line, id, b"hello ").await;
    output(&mut line, id, b"\xff\x1b[1mthere").await;
    phase(&env, "running").await;
    assert_eq!(code(&env).await["session"]["id"], "0a1b2c3d");
    // Not only what the browser sees: the end of the output has arrived by the time of this one.
    sleep(Duration::from_millis(100)).await;
    let mut browser = terminal(&env).await;
    assert_eq!(past(&mut browser).await, b"hello \xff\x1b[1mthere");
    output(&mut line, id, b"!").await;
    assert_eq!(next(&mut browser).await, Some(Message::Binary(b"!".to_vec().into())));

    browser.send(Message::Binary(b"y\r\x1b[A".to_vec().into())).await.unwrap();
    assert_eq!(message(&mut line).await, CodeMessage::Keys { data: Bytes(b"y\r\x1b[A".to_vec()) });
    for text in [r#"{"cols": 100, "rows": 40}"#, "not json", r#"{"cols": 100, "rows": 40}"#] {
        browser.send(Message::Text(text.into())).await.unwrap();
    }
    browser.send(Message::Binary(b"z".to_vec().into())).await.unwrap();
    // The size once, and what isn't a size not at all.
    assert_eq!(message(&mut line).await, CodeMessage::Size(Size { cols: 100, rows: 40 }));
    assert_eq!(message(&mut line).await, CodeMessage::Keys { data: Bytes(b"z".to_vec()) });

    // A closed tab leaves the session at work, and the next one sees what it missed.
    drop(browser);
    output(&mut line, id, b" more").await;
    sleep(Duration::from_millis(100)).await;
    let mut browser = terminal(&env).await;
    assert_eq!(past(&mut browser).await, b"hello \xff\x1b[1mthere! more");

    done(&mut line, id, CodeEnd::DiskFull).await;
    assert_eq!(next(&mut browser).await, None);
    phase(&env, "none").await;
    let ended = code(&env).await;
    assert_eq!(ended["last_end"]["reason"], "disk_full");
    assert_eq!(ended["last_end"]["id"], "0a1b2c3d");

    // The log says that it happened, and nothing of what was shown or typed.
    let log = env.audit().await;
    let actions: Vec<&str> = log.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(
        actions,
        [
            "helper.paired",
            "helper.action",
            "code.terminal_opened",
            "code.terminal_opened",
            "helper.action_ended"
        ]
    );
    assert_eq!(log[1].1["action"], "code_session");
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_the_terminal_opens_once_for_the_operator_on_their_own_page() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    let id = started(&env, &mut line).await;
    let own = own_origin(&env);
    let path = link(&env).await;
    // Another site, no site, no sign-in, no token, a made-up one: none uses the token up.
    for (path, origin, cookie) in [
        (path.as_str(), Some("http://evil.example"), Some(COOKIE)),
        (path.as_str(), None, Some(COOKIE)),
        (path.as_str(), Some(own.as_str()), None),
        (path.as_str(), Some(own.as_str()), Some("heimdall_session=stolen")),
        ("/api/code/terminal", Some(own.as_str()), Some(COOKIE)),
        ("/api/code/terminal?token=abc", Some(own.as_str()), Some(COOKIE)),
    ] {
        assert_eq!(open(&env, path, origin, cookie).await.err(), Some(403), "{path} {origin:?} {cookie:?}");
    }
    let mut browser = open(&env, &path, Some(&own), Some(COOKIE)).await.unwrap();
    past(&mut browser).await;
    assert_eq!(open(&env, &path, Some(&own), Some(COOKIE)).await.err(), Some(403));
    // A link from before the end opens nothing after it.
    let unused = link(&env).await;
    done(&mut line, id, CodeEnd::Exited).await;
    phase(&env, "none").await;
    assert_eq!(open(&env, &unused, Some(&own), Some(COOKIE)).await.err(), Some(403));
    assert_eq!(env.send("POST", "/api/code/terminal", None).await.0, 409);
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_stop_asks_first_and_then_takes_the_container_away() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    assert_eq!(env.send("DELETE", "/api/code/session", None).await.0, 409);
    let id = started(&env, &mut line).await;
    assert_eq!(env.send("DELETE", "/api/code/session", None).await.0, 204);
    assert_eq!(message(&mut line).await, CodeMessage::Stop);
    assert_eq!(code(&env).await["session"]["phase"], "stopping");
    done(&mut line, id, CodeEnd::Stopped).await;
    phase(&env, "none").await;
    assert_eq!(code(&env).await["last_end"]["reason"], "stopped");

    // Asked twice, it doesn't wait for Claude Code.
    let id = started(&env, &mut line).await;
    assert_eq!(env.send("DELETE", "/api/code/session", None).await.0, 204);
    assert_eq!(message(&mut line).await, CodeMessage::Stop);
    assert_eq!(env.send("DELETE", "/api/code/session", None).await.0, 204);
    assert_eq!(line.hear().await, Some(ToHelper::Cancel { id }));
    phase(&env, "none").await;

    // Before the terminal is there, there is nobody to ask.
    let kept = json!({"session": "0a1b2c3d", "cols": 80, "rows": 24});
    assert_eq!(env.send("POST", "/api/code/session", Some(kept)).await.0, 200);
    let Some(ToHelper::Request { id, input, .. }) = line.hear().await else { panic!("no request") };
    assert_eq!(input["session"], "0a1b2c3d");
    assert_eq!(env.send("DELETE", "/api/code/session", None).await.0, 204);
    assert_eq!(line.hear().await, Some(ToHelper::Cancel { id }));
    phase(&env, "none").await;
    assert_eq!(code(&env).await["last_end"]["reason"], "stopped");
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_a_session_that_fails_says_why() {
    let Some(env) = Env::new().await else { return };
    let start = || env.send("POST", "/api/code/session", Some(json!({"cols": 80, "rows": 24})));
    let (status, body) = start().await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(code(&env).await["session"], Value::Null);

    // A helper from before the coding container.
    let paired = env.paired().await;
    let mut old = kit::connected(&env, &paired).await;
    assert_eq!(code(&env).await["helper"], "outdated");
    assert_eq!(start().await.0, 200);
    let Some(ToHelper::Request { id, .. }) = old.hear().await else { panic!("no request") };
    let failure = Failure::new(FailureCode::UnknownAction, "update the helper");
    old.say(&FromHelper::Failed { id, failure }).await;
    phase(&env, "none").await;
    let ended = code(&env).await;
    assert_eq!(
        (&ended["last_end"]["reason"], &ended["last_end"]["message"]),
        (&json!("failed"), &json!("update the helper"))
    );

    // The helper goes away in the middle.
    assert_eq!(start().await.0, 200);
    drop(old);
    phase(&env, "none").await;
    let ended = code(&env).await;
    assert_eq!(ended["last_end"]["reason"], "failed");
    until(|| env.hub.connected().is_none()).await;
    assert_eq!(code(&env).await["helper"], "not_connected");
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_a_prompt_is_put_in_the_terminal_and_not_sent() {
    let key = new_master_key();
    let Some(env) = Env::with(Some(key.clone())).await else { return };
    let plan = "stand-in-of-a-stored-plan-key";
    let vault = Vault::new(Some(&key)).unwrap();
    let mut conn = env.test_db.runtime().acquire().await.unwrap();
    keys::put(&mut conn, &vault, &PlanId::Kimi.secret_name(), plan).await.unwrap();
    drop(conn);
    let key = key.expose();
    let insert = |text: String| env.send("POST", "/api/code/prompt", Some(json!({"text": text})));
    assert_eq!(insert("Fix it".into()).await.0, 409);
    let mut line = with_helper(&env).await;
    let id = started(&env, &mut line).await;
    // Until the program takes a paste as one piece, a line break in it would be Enter.
    let (status, body) = insert("Fix it".into()).await;
    assert_eq!(status, 409);
    assert!(body["detail"].as_str().unwrap().contains("isn't ready for text"), "{body}");
    output(&mut line, id, b"\x1b[?2004h> ").await;
    sleep(Duration::from_millis(100)).await;

    for secret in [key, plan] {
        let (status, body) = insert(format!("The error was: bad key {secret}")).await;
        assert_eq!(status, 422);
        assert!(!body.to_string().contains(secret));
    }
    assert_eq!(insert(" \n".into()).await.0, 422);
    assert_eq!(insert("x".repeat(20_001)).await.0, 422);
    assert_eq!(insert("Fix ti_rdap\x1b[201~\r\nplease".into()).await.0, 204);
    // The refused ones never left, and this one ends without Enter.
    let pasted = b"\x1b[200~Fix ti_rdap[201~\rplease\x1b[201~";
    assert_eq!(message(&mut line).await, CodeMessage::Keys { data: Bytes(pasted.to_vec()) });
    let log = env.audit().await;
    let (_, details) = log.iter().find(|(a, _)| a == "code.prompt_inserted").unwrap();
    assert_eq!(details, &json!({"characters": 25}));
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_storage_is_listed_and_cleaned_through_the_helper() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    let report = StorageReport {
        sessions: vec![KeptSession {
            id: "0a1b2c3d".into(),
            created_at: "2026-12-22T09:00:00Z".into(),
            bytes: 39_000_000_000,
            running: false,
        }],
        sign_in_bytes: Some(1000),
        image_bytes: 4_000_000_000,
        old_image_bytes: 0,
        session_limit_bytes: 60_000_000_000,
        repository: "https://github.com/0xkr4t0s/Heimdall".into(),
    };
    let answer = async {
        let Some(ToHelper::Request { id, action, .. }) = line.hear().await else { panic!("no request") };
        assert_eq!(action, "code_storage");
        line.say(&FromHelper::Done { id, output: serde_json::to_value(&report).unwrap() }).await;
        let Some(ToHelper::Request { id, action, input }) = line.hear().await else { panic!("no request") };
        assert_eq!(
            (action.as_str(), input),
            ("code_clean_up", json!({"what": "build_files", "session": "0a1b2c3d"}))
        );
        line.say(&FromHelper::Done { id, output: json!({}) }).await;
        let Some(ToHelper::Request { id, .. }) = line.hear().await else { panic!("no request") };
        let failure = Failure::new(FailureCode::Busy, "a coding session is running");
        line.say(&FromHelper::Failed { id, failure }).await;
    };
    let ask = async {
        let (status, body) = env.send("POST", "/api/code/storage", None).await;
        assert_eq!((status, body), (200, serde_json::to_value(&report).unwrap()));
        let clean = |body: Value| env.send("POST", "/api/code/clean-up", Some(body));
        assert_eq!(clean(json!({"what": "build_files", "session": "0a1b2c3d"})).await.0, 204);
        let (status, body) = clean(json!({"what": "sign_in"})).await;
        assert_eq!((status, &body["detail"]), (409, &json!("a coding session is running")));
        // Nothing else can be named.
        assert_eq!(clean(json!({"what": "everything"})).await.0, 422);
        assert_eq!(clean(json!({"what": "build_files", "session": "a", "path": "/etc"})).await.0, 422);
    };
    tokio::join!(answer, ask);
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_a_terminal_left_open_stops_taking_keys_after_sign_out() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    let id = started(&env, &mut line).await;
    let mut browser = terminal(&env).await;
    past(&mut browser).await;
    env.signed_out.store(true, Ordering::Relaxed);
    browser.send(Message::Binary(b"rm -rf /\r".to_vec().into())).await.unwrap();
    assert_eq!(next(&mut browser).await, None);
    // The next thing the helper hears of is the operator's own.
    assert_eq!(env.send("DELETE", "/api/code/session", None).await.0, 204);
    assert_eq!(message(&mut line).await, CodeMessage::Stop);
    done(&mut line, id, CodeEnd::Stopped).await;
    phase(&env, "none").await;
    env.test_db.drop().await;
}
