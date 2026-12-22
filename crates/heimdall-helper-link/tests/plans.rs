//! AI-014: signing in to the subscriptions the helper runs, with a stand-in for the helper (`kit`). What
//! runs in the containers has its own tests in `tools/helper/`.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use heimdall_ai::plans::{HelperCaller, HelperDesk, PlanId, helper::signed_in};
use heimdall_helper_protocol::{Failure, FailureCode, FromHelper, HelperInfo, ToHelper};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::time::sleep;

mod kit;
use kit::{Env, Line, connect_as, info, until};

async fn with_helper(env: &Env) -> Line {
    let paired = env.paired().await;
    let actions = ["status", "ask", "ask_models", "ask_sign_in", "ask_sign_out"].map(str::to_owned).to_vec();
    let line = connect_as(&env.url, &paired, HelperInfo { actions, ..info() }).await.unwrap();
    until(|| env.hub.connected().is_some()).await;
    line
}

async fn state(env: &Env) -> Value {
    let (status, body) = env.send("GET", "/api/helper/sign-in", None).await;
    assert_eq!(status, 200);
    body
}

async fn when(env: &Env, holds: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        let now = state(env).await;
        if holds(&now) {
            return now;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("it never happened: {}", state(env).await);
}

async fn asked(line: &mut Line, wanted: &str) -> (u64, Value) {
    match line.hear().await {
        Some(ToHelper::Request { id, action, input }) if action == wanted => (id, input),
        other => panic!("{other:?}"),
    }
}

async fn connected(env: &Env, plan: PlanId) -> bool {
    signed_in(&mut env.test_db.runtime().acquire().await.unwrap(), plan).await.unwrap()
}

#[tokio::test]
async fn ai014_the_operator_signs_in_and_out() {
    let Some(env) = Env::new().await else { return };
    let path = "/api/helper/plans/claudecode/sign-in";
    assert_eq!(state(&env).await["helper"], "not_paired");
    assert_eq!(env.send("POST", path, Some(json!({"accept_risk": true}))).await.0, 409);
    assert_eq!(state(&env).await["running"], Value::Null);
    let mut line = with_helper(&env).await;
    // The provider's words come first.
    let (status, body) = env.send("POST", path, Some(json!({}))).await;
    assert_eq!(status, 422);
    assert!(body["detail"].as_str().unwrap().contains("Anthropic lets you"), "{body}");
    for other in ["glm", "chatgpt", "nope"] {
        let path = format!("/api/helper/plans/{other}/sign-in");
        assert_eq!(env.send("POST", &path, Some(json!({"accept_risk": true}))).await.0, 404);
    }

    let (status, body) = env.send("POST", path, Some(json!({"accept_risk": true}))).await;
    assert_eq!((status, &body["running"]["plan"]), (200, &json!("claudecode")));
    let (id, input) = asked(&mut line, "ask_sign_in").await;
    assert_eq!(input, json!({"provider": "claude"}));
    let busy = env.send("POST", "/api/helper/plans/copilot/sign-in", Some(json!({}))).await;
    assert_eq!(busy.0, 409);
    let code = json!({"code": " abc#def "});
    assert_eq!(env.send("POST", "/api/helper/sign-in/code", Some(code.clone())).await.0, 409);
    for (url, shown) in [("javascript:alert(1)", false), ("https://claude.ai/x", true)] {
        let event = json!({"type": "open", "url": url, "code": null, "wants_code": true});
        line.say(&FromHelper::Event { id, event }).await;
        line.say(&FromHelper::Event { id, event: json!({"type": "progress", "text": url}) }).await;
        let now = when(&env, |s| s["running"]["progress"] == url).await;
        assert_eq!(now["running"]["open"].is_object(), shown, "{url}");
    }
    assert_eq!(env.send("POST", "/api/helper/sign-in/code", Some(code)).await.0, 204);
    let Some(ToHelper::Message { message, .. }) = line.hear().await else { panic!("no code") };
    assert_eq!(message, json!({"code": "abc#def"}));
    assert!(!connected(&env, PlanId::ClaudeCode).await);
    line.say(&FromHelper::Done { id, output: json!({}) }).await;
    let now = when(&env, |s| s["running"].is_null()).await;
    assert_eq!(now["last_end"], json!({"plan": "claudecode", "signed_in": true, "message": null}));
    assert!(connected(&env, PlanId::ClaudeCode).await);

    let out = env.send("POST", "/api/helper/plans/claudecode/sign-out", None);
    let helper = async {
        let (id, _) = asked(&mut line, "ask_sign_out").await;
        line.say(&FromHelper::Done { id, output: json!({}) }).await;
    };
    let (out, ()) = tokio::join!(out, helper);
    assert_eq!(out, (200, json!({"deleted": true})));
    assert!(!connected(&env, PlanId::ClaudeCode).await);
    let log = env.audit().await;
    let settings: Vec<&(String, Value)> = log.iter().filter(|(a, _)| a.starts_with("settings.")).collect();
    assert_eq!(
        settings,
        [
            &("settings.ai_plan_signed_in".to_owned(), json!({"accepted_risk": true})),
            &("settings.ai_plan_signed_out".to_owned(), json!({"deleted": true})),
        ]
    );
    assert!(!log.iter().any(|(_, details)| details.to_string().contains("abc#def")));
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai014_a_sign_in_that_fails_or_is_given_up_connects_nothing() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    let path = "/api/helper/plans/copilot/sign-in";
    assert_eq!(env.send("POST", path, Some(json!({}))).await.0, 200);
    let (id, _) = asked(&mut line, "ask_sign_in").await;
    let failure = Failure::new(FailureCode::NotSignedIn, "the code ran out");
    line.say(&FromHelper::Failed { id, failure }).await;
    let now = when(&env, |s| s["last_end"].is_object()).await;
    assert_eq!(
        now["last_end"],
        json!({"plan": "copilot", "signed_in": false, "message": "the code ran out"})
    );

    assert_eq!(env.send("POST", path, Some(json!({}))).await.0, 200);
    let (id, _) = asked(&mut line, "ask_sign_in").await;
    assert_eq!(env.send("DELETE", "/api/helper/sign-in", None).await.0, 204);
    assert!(matches!(line.hear().await, Some(ToHelper::Cancel { id: stopped }) if stopped == id));
    let now = state(&env).await;
    assert_eq!((&now["running"], &now["last_end"]), (&Value::Null, &Value::Null));
    assert!(!connected(&env, PlanId::Copilot).await);
    env.test_db.drop().await;
}

#[tokio::test]
async fn ai014_a_question_goes_to_the_helper_and_is_written_down_without_its_text() {
    let Some(env) = Env::new().await else { return };
    let mut line = with_helper(&env).await;
    let caller = HelperCaller { actor: "adapter:ai_extract".into(), case_id: None };
    let desk: &dyn HelperDesk = &env.hub;
    let helper = async {
        let (id, input) = asked(&mut line, "ask").await;
        line.say(&FromHelper::Event { id, event: json!({"text": "Building"}) }).await;
        line.say(&FromHelper::Done { id, output: input }).await;
    };
    let (answer, ()) = tokio::join!(desk.call(&caller, "ask", json!({"prompt": "private"})), helper);
    assert_eq!(answer.unwrap(), json!({"prompt": "private"}));
    let log = env.audit().await;
    assert_eq!(log.iter().filter(|(_, d)| d["action"] == "ask").count(), 2);
    assert!(!log.iter().any(|(_, d)| d.to_string().contains("private")));
    env.test_db.drop().await;
}
