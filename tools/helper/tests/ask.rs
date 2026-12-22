//! AI-014: the subscriptions' containers, with a stand-in for `docker`. `tests/docker.rs` runs the real
//! images.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::FakeDocker;
use heimdall_helper::actions::Actions;
use heimdall_helper_protocol::{Failure, FailureCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

fn question() -> Value {
    json!({
        "provider": "claude", "model": "opus", "system": "Be brief.", "prompt": "What is it?",
        "pictures": [{"label": "photo 1", "media_type": "image/png", "data": "AQID"}], "effort": "high",
    })
}

async fn run(actions: &Actions, action: &str, given: Value) -> Result<Value, Failure> {
    let ((events, mut heard), (_say, messages)) = (mpsc::channel(16), mpsc::channel(1));
    tokio::spawn(async move { while heard.recv().await.is_some() {} });
    let cancel = CancellationToken::new();
    let work = actions.run(action, given, messages, &cancel, &events);
    timeout(Duration::from_secs(20), work).await.unwrap()
}

#[tokio::test]
async fn a_question_gets_a_sealed_container_with_that_providers_sign_in() {
    let done = json!({"done": {
        "text": "A cat.", "model": "claude-opus-5-6",
        "usage": {"input_tokens": 12, "output_tokens": 3}, "cut_off": false,
    }});
    let docker = FakeDocker::new().with("answer", &format!("{done}\n"));
    let answer = run(&docker.actions(&docker.settings()), "ask", question()).await.unwrap();
    assert_eq!(
        answer,
        json!({
            "text": "A cat.", "model": "claude-opus-5-6",
            "usage": {"input_tokens": 12, "output_tokens": 3}, "end": "complete",
        })
    );
    let mut asked = question();
    asked["do"] = json!("ask");
    assert_eq!(docker.asked_of_it(), [asked]);

    let log = docker.log();
    let created: Vec<&String> = log.iter().filter(|l| l.starts_with("create ")).collect();
    let [proxy, claude] = created[..] else { panic!("{created:#?}") };
    assert!(proxy.ends_with(" api.anthropic.com:443 claude.ai:443 platform.claude.com:443"), "{proxy}");
    let mounts: Vec<&str> = claude.split(' ').filter(|w| w.starts_with("--mount")).collect();
    let [mount] = mounts[..] else { panic!("{claude}") };
    assert!(mount.starts_with("--mount=type=volume,src=heimdall-helper-"), "{mount}");
    assert!(mount.ends_with("-plan-claude,dst=/sign-in"), "{mount}");
    for flag in ["--user=65534:65534", "--cap-drop=ALL", "--read-only", "--ipc=none", "--memory=2048m"] {
        assert!(claude.contains(flag), "{flag} is missing: {claude}");
    }
    // What was asked is nowhere on a command line, which other programs of the computer can see.
    assert!(!log.iter().any(|l| l.contains("What is it?") || l.contains("Be brief.")));
    assert!(docker.made().iter().all(|(_, removed)| *removed));
}

#[tokio::test]
async fn each_end_is_told_apart() {
    for (line, expected) in [
        (
            json!({"failed": {"code": "not_signed_in", "message": "m", "usage": null}}),
            FailureCode::NotSignedIn,
        ),
        (json!({"failed": {"code": "plan_limit", "message": "m", "usage": null}}), FailureCode::PlanLimit),
        (json!({"failed": {"code": "container_failed", "message": "m"}}), FailureCode::ContainerFailed),
        (json!({"failed": {"code": "internal", "message": "m"}}), FailureCode::ContainerFailed),
        (json!({"done": {"text": 5}}), FailureCode::ContainerFailed),
        (json!({"other": 1}), FailureCode::ContainerFailed),
    ] {
        let docker = FakeDocker::new().with("answer", &format!("{line}\n"));
        let failure = run(&docker.actions(&docker.settings()), "ask", question()).await.unwrap_err();
        assert_eq!(failure.code, expected, "{line}");
    }
    let usage = json!({"input_tokens": 9, "output_tokens": 1});
    for (line, end) in [
        (json!({"failed": {"code": "refused", "message": "m", "usage": usage}}), "refused"),
        (json!({"done": {"text": "", "model": null, "usage": usage, "cut_off": true}}), "cut_off"),
    ] {
        let docker = FakeDocker::new().with("answer", &format!("{line}\n"));
        let answer = run(&docker.actions(&docker.settings()), "ask", question()).await.unwrap();
        assert_eq!((&answer["end"], &answer["usage"]), (&json!(end), &usage));
    }
}

#[tokio::test]
async fn what_could_be_an_option_never_gets_to_a_container() {
    let docker = FakeDocker::new();
    let actions = docker.actions(&docker.settings());
    for (field, wrong) in [
        ("model", json!("--mcp-config=/x")),
        ("model", json!("")),
        ("effort", json!("-x")),
        ("provider", json!("codex")),
        ("pictures", json!([{"label": "a", "media_type": "text/html", "data": ""}])),
    ] {
        let mut given = question();
        given[field] = wrong;
        assert_eq!(run(&actions, "ask", given).await.unwrap_err().code, FailureCode::BadInput, "{field}");
    }
    assert!(docker.log().is_empty(), "{:#?}", docker.log());
}

#[tokio::test]
async fn a_sign_in_shows_an_address_and_takes_the_code() {
    let open = json!({"open": {"url": "https://claude.ai/x", "code": null, "wants_code": true}});
    let docker = FakeDocker::new()
        .with("answer", &format!("{open}\n"))
        .with("after", &format!("{}\n", json!({"done": {}})));
    let actions = docker.actions(&docker.settings());
    let ((events, mut heard), (say, messages)) = (mpsc::channel(16), mpsc::channel(4));
    let (running, cancel) = (Arc::clone(&actions), CancellationToken::new());
    let signing_in = tokio::spawn(async move {
        running.run("ask_sign_in", json!({"provider": "claude"}), messages, &cancel, &events).await
    });
    let shown = async {
        loop {
            let event = heard.recv().await.unwrap();
            if event["type"] == "open" {
                return event;
            }
        }
    };
    let shown = timeout(Duration::from_secs(20), shown).await.unwrap();
    assert_eq!(
        shown,
        json!({"type": "open", "url": "https://claude.ai/x", "code": null, "wants_code": true})
    );
    // Nobody asks with a sign-in that is being changed, or deletes it.
    for (action, given) in [("ask", question()), ("ask_sign_out", json!({"provider": "claude"}))] {
        assert_eq!(run(&actions, action, given).await.unwrap_err().code, FailureCode::Busy, "{action}");
    }
    say.send(json!({"code": "abc#def"})).await.unwrap();
    assert_eq!(timeout(Duration::from_secs(20), signing_in).await.unwrap().unwrap().unwrap(), json!({}));
    assert_eq!(docker.asked_of_it(), [json!({"do": "sign_in"}), json!({"code": "abc#def"})]);
    assert!(!docker.log().iter().any(|l| l.contains("abc#def")));

    run(&actions, "ask_sign_out", json!({"provider": "claude"})).await.unwrap();
    let log = docker.log();
    let removed: Vec<&String> = log.iter().filter(|l| l.starts_with("volume rm")).collect();
    assert!(matches!(removed[..], [one] if one.ends_with("-plan-claude")), "{removed:#?}");
}

#[tokio::test]
async fn a_question_waits_for_its_turn_and_can_be_called_off() {
    let docker = FakeDocker::new().with("hang", "");
    let mut settings = docker.settings();
    settings.limits.at_once = 1;
    let actions = docker.actions(&settings);
    let start = |cancel: CancellationToken| {
        let actions = Arc::clone(&actions);
        tokio::spawn(async move {
            let ((events, _heard), (_say, messages)) = (mpsc::channel(16), mpsc::channel(1));
            actions.run("ask", question(), messages, &cancel, &events).await
        })
    };
    let (first, second) = (CancellationToken::new(), CancellationToken::new());
    let running = start(first.clone());
    docker.asked("start --attach --interactive").await;
    let waiting = start(second.clone());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    second.cancel();
    assert_eq!(waiting.await.unwrap().unwrap_err().code, FailureCode::Cancelled);
    first.cancel();
    assert_eq!(running.await.unwrap().unwrap_err().code, FailureCode::Cancelled);
    assert_eq!(docker.log().iter().filter(|l| l.starts_with("create ")).count(), 2);
    assert!(docker.made().iter().all(|(_, removed)| *removed));
}
