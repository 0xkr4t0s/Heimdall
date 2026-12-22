//! AI-016: reviewing a session's change and sending it (card K3), with a stand-in for the helper
//! (`kit`). What the helper does with the change has its own tests in `tools/helper/`.
#![allow(clippy::unwrap_used)]
#![allow(clippy::disallowed_methods)] // The stand-in helper's WebSocket to the API under test, on loopback

use std::time::Duration;

use heimdall_core::vault::new_master_key;
use heimdall_helper_protocol::change::{
    BranchState, ChangeKind, ChangeReport, ChangedFile, CheckReport, CheckStep, SentChange,
};
use heimdall_helper_protocol::{Failure, FailureCode, FromHelper, HelperInfo, ToHelper};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::sleep;

mod kit;
use kit::{Env, Line, connect_as, info, until};

async fn with_helper(env: &Env) -> Line {
    let paired = env.paired().await;
    let actions = ["code_review", "code_check", "code_pull_request"].map(str::to_owned).to_vec();
    let line = connect_as(&env.url, &paired, HelperInfo { actions, ..info() }).await.unwrap();
    until(|| env.hub.connected().is_some()).await;
    line
}

fn report(version: &str, line: &str) -> ChangeReport {
    ChangeReport {
        session: "0a1b2c3d".into(),
        version: version.into(),
        base: "b".repeat(40),
        head: "c".repeat(40),
        files: vec![ChangedFile {
            path: "src/lib.rs".into(),
            kind: ChangeKind::Modified,
            areas: vec![],
            executable: false,
            added: 1,
            removed: 0,
            diff: Some(format!("@@ -1 +1,2 @@\n one\n+{line}\n")),
            unshown: None,
        }],
        problems: vec![],
        uncommitted: vec![],
        messages: vec!["Add two".into()],
        repository: "https://github.com/me/heimdall".into(),
        target: "main".into(),
        branch: "code/0a1b2c3d".into(),
        branch_state: BranchState::New,
        author: "Ana <ana@example.org>".into(),
    }
}

/// The next request, by its name and input.
async fn request(line: &mut Line) -> (u64, String, Value) {
    match line.hear().await {
        Some(ToHelper::Request { id, action, input }) => (id, action, input),
        other => panic!("{other:?}"),
    }
}

async fn done(line: &mut Line, id: u64, output: impl serde::Serialize) {
    line.say(&FromHelper::Done { id, output: serde_json::to_value(output).unwrap() }).await;
}

/// Reviews with `report` for the helper's answer.
async fn review(env: &Env, line: &mut Line, report: &ChangeReport) -> Value {
    let answer = async {
        let (id, action, input) = request(line).await;
        assert_eq!((action.as_str(), input), ("code_review", json!({"session": "0a1b2c3d"})));
        done(line, id, report).await;
    };
    let ask = env.send("POST", "/api/code/review", Some(json!({"session": "0a1b2c3d"})));
    let ((), (status, body)) = tokio::join!(answer, ask);
    assert_eq!(status, 200, "{body}");
    body
}

fn send(version: &str, text: &str) -> Value {
    json!({"session": "0a1b2c3d", "version": version, "title": "Add two", "text": text})
}

#[tokio::test]
async fn ai016_only_a_change_that_was_shown_is_sent() {
    let key = new_master_key();
    let Some(env) = Env::with(Some(key.clone())).await else { return };
    let mut line = with_helper(&env).await;
    let ask = |body: Value| env.send("POST", "/api/code/pull-request", Some(body));
    assert_eq!(ask(send("v1", "")).await.0, 409, "nobody has seen it");

    let shown = review(&env, &mut line, &report("v1", "two")).await;
    let mut expected = serde_json::to_value(report("v1", "two")).unwrap();
    expected["holds_secret"] = json!(false);
    assert_eq!(shown, expected);
    assert_eq!(ask(send("v2", "")).await.0, 409, "another version");

    // What isn't a title, what holds a key, and what names a place of its own.
    let secret = key.expose();
    for body in [
        json!({"session": "0a1b2c3d", "version": "v1", "title": "a\nb", "text": ""}),
        send("v1", &format!("the key is {secret}")),
        json!({"session": "0a1b2c3d", "version": "v1", "title": "a", "text": "", "branch": "main"}),
    ] {
        let (status, body) = ask(body).await;
        assert_eq!(status, 422);
        assert!(!body.to_string().contains(secret));
    }

    let sent = SentChange {
        branch: "code/0a1b2c3d".into(),
        commit: "d".repeat(40),
        url: Some("https://github.com/me/heimdall/pull/7".into()),
        updated: false,
        problem: None,
        open_at: None,
    };
    let answer = async {
        let (id, action, input) = request(&mut line).await;
        assert_eq!((action.as_str(), input), ("code_pull_request", send("v1", "Why")));
        done(&mut line, id, &sent).await;
    };
    let ((), (status, body)) = tokio::join!(answer, ask(send("v1", "Why")));
    assert_eq!((status, body), (200, serde_json::to_value(&sent).unwrap()));

    // The log says what left and where to, without the words.
    let log = env.audit().await;
    let find = |action: &str| log.iter().find(|(a, _)| a == action).unwrap().1.clone();
    assert_eq!(find("code.change_accepted"), json!({"branch": "code/0a1b2c3d", "version": "v1"}));
    assert_eq!(
        find("code.change_sent"),
        json!({
            "branch": "code/0a1b2c3d",
            "commit": sent.commit,
            "pull_request": "https://github.com/me/heimdall/pull/7",
        })
    );

    // A change with one of Heimdall's keys in it is shown, and stays here.
    let shown = review(&env, &mut line, &report("v3", &format!("let key = \"{secret}\";"))).await;
    assert_eq!(shown["holds_secret"], true);
    assert_eq!(ask(send("v3", "")).await.0, 422);
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_a_refusal_of_the_helper_is_passed_on() {
    let Some(env) = Env::new().await else { return };
    let ask = || env.send("POST", "/api/code/review", Some(json!({"session": "0a1b2c3d"})));
    assert_eq!(ask().await.0, 409, "no helper");
    let mut line = with_helper(&env).await;
    for (code, expected) in [
        (FailureCode::NotAllowed, 409),
        (FailureCode::UnknownAction, 409),
        (FailureCode::RepositoryFailed, 503),
    ] {
        let answer = async {
            let (id, ..) = request(&mut line).await;
            line.say(&FromHelper::Failed { id, failure: Failure::new(code, "because") }).await;
        };
        let ((), (status, body)) = tokio::join!(answer, ask());
        assert_eq!((status, &body["detail"]), (expected, &json!("because")));
    }
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai016_checks_go_on_without_a_browser_and_can_be_stopped() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    let checks = |method: &'static str| {
        env.send(method, "/api/code/check", (method == "POST").then(|| json!({"session": "0a1b2c3d"})))
    };
    let settled = async |wanted: &dyn Fn(&Value) -> bool| {
        for _ in 0..200 {
            let (_, now) = checks("GET").await;
            if wanted(&now) {
                return now;
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("it never came to that");
    };
    assert_eq!(checks("GET").await.1, json!({"running": null, "last": null}));
    assert_eq!(checks("DELETE").await.0, 409);

    let (status, body) = checks("POST").await;
    assert_eq!((status, &body["running"]["session"]), (200, &json!("0a1b2c3d")), "{body}");
    let (id, action, input) = request(&mut line).await;
    assert_eq!((action.as_str(), input), ("code_check", json!({"session": "0a1b2c3d"})));
    assert_eq!(checks("POST").await.0, 409, "one at a time");
    line.say(&FromHelper::Event { id, event: json!({"text": "cargo fmt"}) }).await;
    settled(&|now| now["running"]["progress"] == "cargo fmt").await;
    let ended = CheckReport {
        head: "c".repeat(40),
        uncommitted: false,
        steps: vec![CheckStep { name: "cargo fmt".into(), passed: false, seconds: 3, output: "x".into() }],
    };
    done(&mut line, id, &ended).await;
    let now = settled(&|now| now["running"].is_null()).await;
    assert_eq!(now["last"]["report"], serde_json::to_value(&ended).unwrap());

    // Stopped: the helper hears of it, and what ended before stays.
    assert_eq!(checks("POST").await.0, 200);
    let (id, ..) = request(&mut line).await;
    assert_eq!(checks("DELETE").await.0, 204);
    assert!(matches!(line.hear().await, Some(ToHelper::Cancel { id: cancelled }) if cancelled == id));
    let now = checks("GET").await.1;
    assert_eq!((&now["running"], &now["last"]["session"]), (&Value::Null, &json!("0a1b2c3d")));

    // The helper goes away in the middle.
    assert_eq!(checks("POST").await.0, 200);
    request(&mut line).await;
    drop(line);
    let now = settled(&|now| now["running"].is_null()).await;
    assert_eq!(now["last"]["report"], Value::Null);
    assert!(now["last"]["message"].is_string());
    env.test_db.drop().await;
}
