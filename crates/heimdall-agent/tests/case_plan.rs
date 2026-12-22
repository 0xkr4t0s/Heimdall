//! A case investigation up to its plan and what runs after (AI-009, ADR-0064), in the setting of `kit`:
//! nothing runs before the operator approved a plan, and afterwards only what it names.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod kit;

use heimdall_ai::testing::ScriptedTurn;
use heimdall_core::ids::new_id;
use heimdall_store::sqlx;
use kit::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const GOAL: &str = "Find out who runs the account blue_pier.";

fn step(tool: &str, targets: &[&str]) -> Value {
    json!({"tool": tool, "purpose": format!("ask {tool}"), "targets": targets})
}

fn plan(steps: &[Value]) -> (&'static str, Value) {
    ("propose_plan", json!({"summary": "Look the name up.", "steps": steps}))
}

fn proposes(steps: &[Value]) -> ScriptedTurn {
    ScriptedTurn::calls([plan(steps)])
}

fn calls<const N: usize>(calls: [(&str, &str); N]) -> ScriptedTurn {
    ScriptedTurn::calls(calls.map(|(tool, q)| job(tool, q)))
}

async fn opened(turns: impl IntoIterator<Item = ScriptedTurn>) -> Option<Env> {
    let mut env = env(turns).await?;
    env.investigate(json!({"goal": GOAL})).await;
    Some(env)
}

impl Env {
    /// The inputs of the jobs the investigation started, oldest first.
    async fn ran(&self) -> Vec<String> {
        let sql = "SELECT input->>'q' FROM jobs.job WHERE recipe = 'geolocate_tool' ORDER BY id";
        sqlx::query_scalar(sql).fetch_all(self.db.owner().pool()).await.unwrap()
    }

    /// The plan that waits for the operator.
    async fn proposed(&self) -> Value {
        self.agent_state().await["proposed_plan"].clone()
    }

    /// Decides on the plan that waits, and carries on.
    async fn decide(&self, how: &str, mut with: Value) -> (u16, Value) {
        with["plan"] = self.proposed().await["id"].clone();
        let answer = self.request_at(&format!("plan/{how}"), "POST", &with.to_string()).await;
        self.drive().await;
        answer
    }

    async fn person(&self, name: &str) {
        let id = new_id();
        let sql =
            "INSERT INTO graph.entity (id, case_id, schema, base_schema) VALUES ($1, $2, 'Person', 'Person')";
        sqlx::query(sql).bind(&id).bind(&self.case_id).execute(self.db.owner().pool()).await.unwrap();
        sqlx::query(
            "INSERT INTO graph.statement
             (key, entity_id, case_id, prop, prop_type, value, origin, observed_at, first_seen, last_seen)
             VALUES (left($1, 40), $1, $2, 'name', 'name', $3, 'operator', now(), now(), now())",
        )
        .bind(&id)
        .bind(&self.case_id)
        .bind(name)
        .execute(self.db.owner().pool())
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_nothing_runs_before_the_plan_is_approved_and_then_only_what_it_names() {
    let steps = [step("inv_username", &["blue_pier"]), step("web_search", &["blue_pier"])];
    let Some(env) = opened([
        calls([("inv_username", "blue_pier")]),
        proposes(&steps),
        calls([("inv_username", "blue_pier"), ("web_search", "blue_pier"), ("geo_suncalc", "x")]),
        says("Nobody known."),
    ])
    .await
    else {
        return;
    };
    env.start().await;
    // Asking before there is a plan starts nothing, not even a tool that works on this machine.
    assert!(env.heard()[1].contains("there is no approved plan yet"), "{}", env.heard()[1]);
    assert_eq!(env.wait().await, ("plan".to_owned(), "Look the name up.".to_owned()));
    assert_eq!(env.ran().await, Vec::<String>::new());
    let proposed = env.proposed().await;
    assert_eq!(
        proposed["steps"][0],
        json!({"tool": "inv_username", "title": "Finder inv_username", "purpose": "ask inv_username",
               "targets": ["blue_pier"], "leaves": true, "outside": false})
    );
    // The model isn't asked again until the operator decided, and nothing goes round that.
    for route in ["resume", "next"] {
        let (status, why) = env.request_at(route, "POST", "").await;
        assert_eq!(status, 409, "{route}: {why}");
    }
    env.runtime.sweep().await.unwrap();
    env.drive().await;
    assert_eq!((env.heard().len(), env.ran().await.len()), (2, 0));

    let (status, view) = env.decide("approve", json!({"leave_out": [2], "note": "No web search."})).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(env.wait().await, ("done".to_owned(), "Nobody known.".to_owned()));
    assert_eq!(env.ran().await, ["blue_pier"]);
    let heard = env.heard();
    for part in
        [r#""decision":"approved""#, r#""left_out":[{"step":2,"tool":"web_search"}]"#, "No web search."]
    {
        assert!(heard[2].contains(part), "{part} in {}", heard[2]);
    }
    let results: Vec<&str> = heard[3].lines().collect();
    assert!(results[0].contains("found blue_pier"), "{}", results[0]);
    for refused in &results[1..3] {
        assert!(refused.starts_with("<failed: not run: ") && refused.contains("not in the approved plan"));
    }
    let agent = env.agent_state().await;
    assert_eq!(agent["plan"]["steps"].as_array().unwrap().len(), 1);
    assert_eq!(agent["proposed_plan"], Value::Null);

    // The trail has the operator's words, the audit log that there was a decision.
    let approved = env.steps("operator").await.into_iter().find(|s| s["action"] == "plan.approve").unwrap();
    assert_eq!((&approved["text"], &approved["left_out"]), (&json!("No web search."), &json!([2])));
    let logged: Value =
        sqlx::query_scalar("SELECT details FROM core.audit_log WHERE action = 'geoint.plan.approve'")
            .fetch_one(env.db.owner().pool())
            .await
            .unwrap();
    assert_eq!((&logged["tools"], logged.get("text")), (&json!(["inv_username"]), None));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_the_runtime_refuses_a_tool_the_plan_lacks_whoever_asks_for_it() {
    let Some(env) = opened([proposes(&[step("inv_username", &[])]), says("x")]).await else { return };
    env.start().await;
    // An agent that asks in rounds goes past the session, and still through the dispatch.
    let sql = "UPDATE geoint.investigation SET agent = jsonb_set(jsonb_set(agent - 'proposed_plan', '{phase}', '\"tools\"'),
               '{calls}', '[{\"id\": \"r1c1\", \"round\": 1, \"tool\": \"web_search\", \"input\": {\"q\": \"a\"}, \"status\": \"pending\"}]')
               WHERE goal IS NOT NULL";
    env.sql(sql).await;
    env.runtime.sweep().await.unwrap();
    env.drive().await;
    assert_eq!(env.ran().await, Vec::<String>::new());
    let refused = env.steps("tool_result").await;
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0]["detail"].as_str().unwrap().contains("not in a plan the operator approved"));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_a_plan_says_what_of_the_case_it_sends_and_only_that_is_released() {
    let steps = [step("inv_username", &["Jane Doering"]), step("web_search", &[])];
    let Some(env) = opened([
        proposes(&steps),
        calls([("inv_username", "Jane Doering")]),
        calls([("web_search", "Jane Doering")]),
        says("Done."),
    ])
    .await
    else {
        return;
    };
    env.person("Jane Doering").await;
    env.start().await;
    let proposed = env.proposed().await;
    let private = &proposed["steps"][0]["private"];
    assert_eq!(
        (&private[0]["kind"], &private[0]["value"]),
        (&json!("name"), &json!("Jane Doering")),
        "{proposed}"
    );
    assert_eq!(proposed["steps"][1].get("private"), None);
    env.decide("approve", json!({})).await;
    // The step it was approved for runs; another tool with the same name waits as any call does.
    assert_eq!(env.ran().await, ["Jane Doering"]);
    assert_eq!(env.wait().await.0, "private_values");
    env.resume().await;
    assert_eq!(env.wait().await.0, "done");
    assert_eq!(env.ran().await, ["Jane Doering"]);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_an_approved_plan_allows_its_outside_steps_until_they_are_withdrawn() {
    let steps = [step("revimg_test", &[]), step("fact_google", &[])];
    let Some(env) = opened([
        proposes(&steps),
        calls([("revimg_test", "a")]),
        says("One."),
        calls([("revimg_test", "b")]),
    ])
    .await
    else {
        return;
    };
    env.start().await;
    let proposed = env.proposed().await;
    assert!(proposed["steps"].as_array().unwrap().iter().all(|s| s["outside"] == true), "{proposed}");
    env.decide("approve", json!({})).await;
    assert_eq!((env.wait().await.0.as_str(), env.ran().await), ("done", vec!["a".to_owned()]));

    let (status, view) = env.request_at("outside-tools/withdraw", "POST", "").await;
    assert_eq!(status, 200, "{view}");
    env.resume().await;
    // It asks again, as for any outside tool.
    assert_eq!((env.wait().await.0.as_str(), env.ran().await), ("outside_tools", vec!["a".to_owned()]));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_a_plan_sent_back_comes_again_and_nothing_ran_between() {
    let Some(env) = opened([
        proposes(&[step("web_search", &["blue_pier"])]),
        proposes(&[step("inv_username", &["blue_pier"])]),
        says("Done."),
    ])
    .await
    else {
        return;
    };
    let none = env.request_at("plan/approve", "POST", r#"{"plan": "x"}"#).await;
    assert_eq!((none.0, none.1["detail"].as_str()), (409, Some("no plan waits for a decision")));
    env.start().await;
    let first = env.proposed().await["id"].as_str().unwrap().to_owned();
    let (status, _) = env.decide("send-back", json!({"note": "Not on the web."})).await;
    assert_eq!(status, 200);
    let heard = env.heard();
    assert!(heard[1].starts_with("<failed: ") && heard[1].contains("Not on the web."), "{}", heard[1]);
    assert_eq!(env.wait().await.0, "plan");
    assert_eq!(env.agent_state().await["plan"], Value::Null);
    assert_eq!(env.ran().await, Vec::<String>::new());

    // The operator decides on the plan they saw, and a plan has to be left of it.
    let second = env.proposed().await["id"].clone();
    let old = json!({"plan": first}).to_string();
    assert_eq!(env.request_at("plan/approve", "POST", &old).await.0, 409);
    for (body, why) in [
        (json!({"plan": second, "leave_out": [1]}), "send it back"),
        (json!({"plan": second, "leave_out": [2]}), "no step 2"),
        (json!({"plan": second, "leave_out": [0]}), "no step 0"),
        (json!({"plan": second, "note": "x".repeat(4001)}), "4000"),
        (json!({"plan": second, "run": true}), "unknown field"),
    ] {
        let (status, refused) = env.request_at("plan/approve", "POST", &body.to_string()).await;
        assert_eq!(status, 422, "{refused}");
        assert!(refused["detail"].as_str().unwrap().contains(why), "{refused}");
    }
    env.decide("approve", json!({})).await;
    assert_eq!(env.wait().await.0, "done");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_a_cancelled_investigation_waits_with_the_same_plan_again() {
    let Some(env) = opened([proposes(&[step("inv_username", &["a"])]), says("Done.")]).await else { return };
    env.start().await;
    env.runtime.cancel(&env.id).await.unwrap();
    assert_eq!(env.proposed().await, Value::Null);
    env.start().await;
    // The conversation stands at the unanswered call, so the model isn't asked for it a second time.
    assert_eq!((env.wait().await.0.as_str(), env.heard().len()), ("plan", 1));
    env.decide("approve", json!({})).await;
    assert_eq!(env.wait().await.0, "done");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_in_step_mode_the_approval_is_the_word_to_go_on() {
    let mut env = match env([proposes(&[step("inv_username", &[])]), calls([("inv_username", "a")])]).await {
        Some(env) => env,
        None => return,
    };
    env.investigate(json!({"goal": GOAL, "mode": "step"})).await;
    env.start().await;
    assert_eq!(env.wait().await.0, "plan");
    env.decide("approve", json!({})).await;
    assert_eq!((env.wait().await.0.as_str(), env.ran().await.len()), ("step", 1));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_a_plan_that_can_not_be_run_goes_back_to_the_model() {
    let Some(env) = opened([
        proposes(&[step("inv_username", &[]), step("rm", &[])]),
        ScriptedTurn::calls([plan(&[step("inv_username", &[])]), plan(&[step("web_search", &[])])]),
        says("Done."),
    ])
    .await
    else {
        return;
    };
    env.start().await;
    let heard = env.heard();
    assert!(heard[1].contains("not proposed: step 2") && heard[1].starts_with("<failed: "), "{}", heard[1]);
    // One plan at a time.
    assert_eq!(env.wait().await.0, "plan");
    assert_eq!(env.proposed().await["steps"][0]["tool"], "inv_username");
    env.decide("approve", json!({})).await;
    let last = env.heard().pop().unwrap();
    let answers: Vec<&str> = last.lines().collect();
    assert!(answers[0].contains("approved") && answers[1].starts_with("<failed: "), "{last}");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_a_geolocation_investigation_is_as_it_was() {
    let Some(env) = env([
        ScriptedTurn::calls([
            plan(&[step("inv_username", &[])]),
            ("evidence_read", json!({"evidence": "x"})),
        ]),
        calls([("inv_username", "a"), ("geo_suncalc", "b")]),
        says("Done."),
    ])
    .await
    else {
        return;
    };
    env.start().await;
    // It has none of the tools, and its own run without a plan.
    assert!(env.heard()[1].lines().take(2).all(|l| l.starts_with("<failed: ")), "{}", env.heard()[1]);
    assert_eq!((env.wait().await.0.as_str(), env.ran().await), ("done", vec!["b".to_owned()]));
    let (_, tools) = env.request_at("tools", "GET", "").await;
    assert!(!tools.to_string().contains("inv_username"), "{tools}");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_geo026_a_case_investigation_is_opened_on_a_goal_or_a_text() {
    let Some(mut env) = env([]).await else { return };
    let label = env.text("The pier opened yesterday.").await;
    let text: String = sqlx::query_scalar("SELECT sha256 FROM evidence.item WHERE mime = 'text/plain'")
        .fetch_one(env.db.owner().pool())
        .await
        .unwrap();
    assert!(text.starts_with(&label[2..]));
    let uri = format!("/cases/{}/investigations", env.case_id);
    for (body, status, why) in [
        (json!({}), 422, "goal or a text"),
        (json!({"goal": "  "}), 422, "goal or a text"),
        (json!({"goal": "x".repeat(4001)}), 422, "4000"),
        (json!({"goal": "x", "title": "x".repeat(201)}), 422, "200"),
        (json!({"goal": "x", "mode": "fast"}), 422, "step or autopilot"),
        (json!({"goal": "x", "budget": {}}), 422, "unknown field"),
        (json!({"subject_sha256": env.subject}), 422, "no text"),
        (json!({"subject_sha256": "0".repeat(64)}), 422, "not live evidence"),
    ] {
        let (got, refused) = env.call(&uri, "POST", &body).await;
        assert_eq!(got, status, "{refused}");
        assert!(refused["detail"].as_str().unwrap().contains(why), "{refused}");
    }
    assert_eq!(env.call("/cases/none/investigations", "POST", &json!({"goal": "x"})).await.0, 404);
    assert_eq!(env.call("/cases/none/investigations", "GET", &json!({})).await.0, 404);

    env.investigate(json!({"goal": GOAL})).await;
    env.investigate(json!({"subject_sha256": text, "title": "The post"})).await;
    let (_, list) = env.call(&uri, "GET", &json!({})).await;
    let items: Vec<_> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| [&i["title"], &i["subject_kind"], &i["subject_sha256"], &i["goal"], &i["status"]])
        .collect();
    assert_eq!(
        json!(items),
        json!([
            ["The post", "text", text, "Find out where and when what this text describes happened.", "open"],
            [GOAL, "goal", "", GOAL, "open"],
        ])
    );
    // Opening one runs nothing.
    assert_eq!(env.queued.take(), []);
    env.db.drop().await;
}
