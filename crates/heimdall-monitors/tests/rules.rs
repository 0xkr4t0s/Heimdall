//! CORE-016 on a real database: when a rule starts something, and everything that holds it back. What it
//! starts is a stand-in here; the real recipes and the agent are
//! in `heimdall-worker/tests/` (`worker.rs`, `geolocate.rs`).
//! Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use async_trait::async_trait;
use common::{Env, documented, env, hours};
use heimdall_core::config::AlertSeverity;
use heimdall_jobs::models::now;
use heimdall_jobs::service::{JobRequest, stage_job};
use heimdall_monitors::alerts::{AlertKind, NewAlert, raise};
use heimdall_monitors::looks::{self, Look, Verdict};
use heimdall_monitors::rules::engine::Tick;
use heimdall_monitors::rules::{Begun, Rules, Starter, Work};
use heimdall_monitors::{Error, Result};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

/// Starts `demo_echo` on the input. `refuse` is refused after its rows are written, `break` fails.
struct Echo<'a>(&'a Env);

#[async_trait]
impl Starter for Echo<'_> {
    async fn stage(&self, conn: &mut PgConnection, work: &Work) -> Result<Begun> {
        let mut input = work.input.clone();
        input.entry("query").or_insert_with(|| json!("the agent"));
        let request = JobRequest {
            case_id: work.case_id.clone(),
            adapters: vec!["demo_echo".to_owned()],
            input,
            actor: Some("system".to_owned()),
            ..JobRequest::default()
        };
        let staged = stage_job(conn, &self.0.registry, &request).await?;
        match work.input.get("query").and_then(Value::as_str) {
            Some("refuse") => Err(Error::refused(409, "the tool is off")),
            Some("break") => Err(Error::Internal("the disk is full".to_owned())),
            _ => Ok(Begun { staged, investigation_id: None }),
        }
    }
}

async fn tick(env: &Env, now: OffsetDateTime) -> Tick {
    let starter = Echo(env);
    let rules = Rules { db: &env.db, redis: &env.redis, enqueuer: env.enqueuer.as_ref(), starter: &starter };
    rules.tick(now).await.unwrap()
}

fn did(started: usize, skipped: usize, held: usize) -> Tick {
    Tick { started, skipped, held }
}

fn body() -> Value {
    json!({"case_id": "CASE", "name": "Look into it", "action": "recipe", "recipe": "echo",
           "input": {"depth": 2}, "take": {"query": "title"}, "run_usd": 0.5, "day_starts": 5, "day_usd": 2})
}

/// Makes a rule and turns it on; its address.
async fn rule(env: &Env, changes: Value) -> String {
    let mut new = body();
    new.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    let (status, made) = env.call("POST", "/api/rules", Some(new)).await;
    assert_eq!(status, 201, "{made}");
    let uri = format!("/api/rules/{}", made["id"].as_str().unwrap());
    let (status, on) = env.call("PATCH", &uri, Some(json!({"active": true}))).await;
    assert_eq!((status, &on["active"]), (200, &json!(true)), "{on}");
    uri
}

/// An alert with these new pages.
async fn news(env: &Env, titles: &[&str]) -> String {
    alert(env, None, json!({}), titles).await
}

async fn alert(env: &Env, monitor_id: Option<&str>, extra: Value, titles: &[&str]) -> String {
    let changes: Vec<Value> = titles
        .iter()
        .map(|t| json!({"change": "new", "title": t, "url": "https://a.example/x", "values": {}}))
        .collect();
    let mut payload = json!({"counts": {"new": titles.len()}, "changes": changes});
    payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let new = NewAlert {
        kind: AlertKind::Changes,
        severity: AlertSeverity::Info,
        title: "Found".to_owned(),
        payload,
        monitor_id,
        case_id: Some("CASE"),
        dedupe_key: None,
    };
    raise(&mut env.db.acquire().await.unwrap(), new).await.unwrap()
}

/// The starts, oldest first.
async fn starts(env: &Env) -> Vec<Value> {
    let (status, answer) = env.call("GET", "/api/rule-starts", None).await;
    assert_eq!(status, 200, "{answer}");
    documented("RuleStartsOut", &answer);
    let mut items = answer["items"].as_array().unwrap().clone();
    items.reverse();
    items
}

async fn jobs(env: &Env) -> String {
    env.text("SELECT count(*)::text FROM jobs.job").await
}

/// The alerts about rules, as title and reason.
async fn told(env: &Env) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    env.alerts()
        .await
        .iter()
        .filter(|a| a["kind"] == "rule" && a["seen_at"].is_null())
        .map(|a| (text(&a["title"]), text(&a["payload"]["error"])))
        .collect()
}

// ---------- starting ----------

#[tokio::test]
async fn core016_a_rule_is_off_at_first_and_then_starts_once_per_alert() {
    let Some(env) = env().await else { return };
    let (status, made) = env.call("POST", "/api/rules", Some(body())).await;
    assert_eq!((status, &made["active"], &made["active_since"]), (201, &json!(false), &Value::Null));
    let before = news(&env, &["Too early"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));

    let uri = format!("/api/rules/{}", made["id"].as_str().unwrap());
    env.call("PATCH", &uri, Some(json!({"active": true}))).await;
    let alert = news(&env, &["Quay", "Pier", "Mole"]).await;
    let (one, two) = tokio::join!(tick(&env, now()), tick(&env, now()));
    assert_eq!(one.started + two.started, 1);
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));

    let all = starts(&env).await;
    assert_eq!(all.len(), 1);
    let start = &all[0];
    assert_eq!((&start["alert_id"], &start["outcome"]), (&json!(alert), &json!("started")));
    assert_ne!(start["alert_id"], json!(before));
    assert_eq!((&start["input"], &start["left_out"]), (&json!({"depth": 2, "query": "Quay"}), &json!(2)));
    assert_eq!((&start["job_status"], &start["max_usd"]), (&json!("queued"), &json!(0.5)));
    // The job holds the budget, and a worker can take it.
    assert_eq!(env.text("SELECT max_cost_micros::text FROM jobs.job").await, "500000");
    let of_job = format!("/api/rule-starts?job_id={}", start["job_id"].as_str().unwrap());
    assert_eq!(env.call("GET", &of_job, None).await.1["items"][0]["id"], start["id"]);
    assert_eq!(env.call("GET", "/api/rule-starts?job_id=NONE", None).await.1["items"], json!([]));

    // Seen or not, off for a while and on again: what came in meanwhile is let be.
    env.call("PATCH", &uri, Some(json!({"active": false}))).await;
    news(&env, &["While off"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    env.call("PATCH", &uri, Some(json!({"active": true}))).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    env.test.drop().await;
}

#[tokio::test]
async fn core016_a_rule_hears_only_what_it_listens_to() {
    let Some(env) = env().await else { return };
    let (mine, other) = (env.watch("Mine", "web_search").await, env.watch("Other", "ti_rdap").await);
    let uri = rule(&env, json!({"monitor_id": mine, "take": {"query": "input.query"}})).await;
    alert(&env, Some(&other), json!({}), &["Other"]).await;
    alert(&env, None, json!({}), &["None"]).await;
    let state = NewAlert {
        kind: AlertKind::Monitor,
        severity: AlertSeverity::Warning,
        title: "Paused".to_owned(),
        payload: json!({"error": "captcha"}),
        monitor_id: Some(&mine),
        case_id: Some("CASE"),
        dedupe_key: None,
    };
    raise(&mut env.db.acquire().await.unwrap(), state).await.unwrap();
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    alert(&env, Some(&mine), json!({}), &["Mine"]).await;

    // An archived case rests, and after a day the news is old.
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    env.sql(r#"UPDATE core."case" SET status = 'open'"#).await;
    assert_eq!(tick(&env, now() + hours(25)).await, did(0, 0, 0));
    assert_eq!(tick(&env, now()).await, did(1, 0, 0));
    assert_eq!(starts(&env).await[0]["input"]["query"], "Mine");

    // An alert without what it looks at is settled too, and costs nothing.
    env.call("PATCH", &uri, Some(json!({"changes": ["changed", "gone"]}))).await;
    alert(&env, Some(&mine), json!({}), &["New"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 1, 0));
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    let last = starts(&env).await.pop().unwrap();
    assert_eq!(
        (&last["outcome"], &last["reason"]),
        (&json!("skipped"), &json!("nothing in the alert is changed or gone"))
    );
    assert_eq!(told(&env).await, []);
    env.test.drop().await;
}

#[tokio::test]
async fn core016_nothing_a_rule_started_starts_a_rule() {
    let Some(env) = env().await else { return };
    rule(&env, json!({})).await;
    rule(&env, json!({"name": "A second"})).await;
    news(&env, &["Quay"]).await;
    assert_eq!(tick(&env, now()).await, did(2, 0, 0));
    let first = starts(&env).await[0].clone();
    // The work finds something in its turn and says so.
    alert(&env, None, json!({"job_id": first["job_id"]}), &["From the work"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    let newest = env.alerts().await[0].clone();
    assert_eq!(newest["rule_start_id"], first["id"]);

    // The same from any job of an investigation a rule started, also once the rule is gone.
    env.sql(
        "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin) \
         VALUES (repeat('a', 64), 'CASE', 1, 'image/png', now(), 'upload'); \
         INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, title, status, mode, budget, used, \
                                           skills, agent) \
         VALUES ('INV', 'CASE', repeat('a', 64), 'image', 'x', 'open', 'autopilot', '{}', '{}', '{}', '{}'); \
         INSERT INTO jobs.job (id, case_id, input, investigation_id) VALUES ('CALL', 'CASE', '{}', 'INV'); \
         INSERT INTO monitors.rule_start (id, rule_name, case_id, outcome, investigation_id, max_micros, ts) \
         VALUES ('START', 'gone', 'CASE', 'started', 'INV', 0, now())",
    )
    .await;
    alert(&env, None, json!({"job_id": "CALL"}), &["From the agent"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));
    assert_eq!(env.alerts().await[0]["rule_start_id"], "START");
    // A check of a monitor is nobody's work but the monitor's.
    alert(&env, None, json!({"job_id": "UNKNOWN"}), &["From a check"]).await;
    assert_eq!(tick(&env, now()).await, did(2, 0, 0));
    env.test.drop().await;
}

// ---------- photos ----------

/// A post of a followed channel with these photos, as `capture_channel` tells of it.
fn post(n: u32, photos: &[&str]) -> (&'static str, Value) {
    let url = format!("https://t.me/harbour/{n}");
    let media: Vec<Value> = photos.iter().map(|s| json!({"kind": "image", "sha256": s.repeat(64)})).collect();
    let page = "f".repeat(64);
    (
        "ChannelPost",
        json!({"key": url, "url": url, "title": "Find this", "evidence_sha256": page, "media": media}),
    )
}

impl Env {
    /// The next check of a channel finds these posts, newest first.
    async fn posts(&self, monitor: &str, posts: &[(&str, Value)]) {
        self.sql("UPDATE monitors.monitor SET next_run_at = now()").await;
        self.tick(now()).await;
        self.end(monitor, "succeeded", None, posts).await;
        self.tick(now()).await;
    }
}

fn agent() -> Value {
    json!({"action": "agent", "recipe": null, "input": {}, "take": {"subject_sha256": "photo_sha256"}})
}

#[tokio::test]
async fn core016_the_agent_gets_each_new_photo_of_a_channel_once() {
    let Some(env) = env().await else { return };
    let channel = env.watch("Harbour", "capture_channel").await;
    let mut on_channel = agent();
    on_channel["monitor_id"] = json!(channel);
    rule(&env, on_channel.clone()).await;
    // What was there before is no news.
    env.posts(&channel, &[post(1, &["a"])]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 0));

    // Only saved, as the monitor is set to: a rule needs no search for it.
    env.posts(&channel, &[post(3, &["b", "c"]), post(2, &[])]).await;
    let payload = env.alerts().await[0]["payload"].clone();
    assert_eq!((&payload["photos"], &payload["counts"]["new"]), (&json!(2), &json!(2)));
    assert_eq!(payload["changes"][0]["photos"], json!(["b".repeat(64), "c".repeat(64)]));
    assert_eq!(payload["changes"][1].get("photos"), None);
    assert_eq!(tick(&env, now()).await, did(1, 0, 0));
    let first = starts(&env).await[0].clone();
    // The hash and nothing the post says.
    assert_eq!(
        (&first["input"], &first["left_out"]),
        (&json!({"subject_sha256": "b".repeat(64)}), &json!(1))
    );

    // A repost is passed over, and alone it starts nothing, for another rule of the case neither.
    env.posts(&channel, &[post(4, &["b", "d"])]).await;
    assert_eq!(tick(&env, now()).await, did(1, 0, 0));
    assert_eq!(starts(&env).await[1]["input"]["subject_sha256"], "d".repeat(64));
    on_channel["name"] = json!("A second");
    rule(&env, on_channel).await;
    env.posts(&channel, &[post(5, &["d"])]).await;
    env.posts(&channel, &[post(6, &[])]).await;
    assert_eq!(tick(&env, now()).await, did(0, 4, 0));
    let why: Vec<Value> = starts(&env).await[2..].iter().map(|s| s["reason"].clone()).collect();
    let repost = "a rule has had every photo in the alert located before";
    for reason in [repost, "the alert has no photo_sha256"] {
        assert_eq!(why.iter().filter(|w| *w == reason).count(), 2, "{why:?}");
    }
    assert_eq!(told(&env).await, []);

    // Two rules on one alert take a photo each, also with two workers at once.
    env.posts(&channel, &[post(7, &["1", "2"])]).await;
    let (one, two) = tokio::join!(tick(&env, now()), tick(&env, now()));
    assert_eq!(one.started + two.started, 2);
    let all = starts(&env).await;
    let mut last: Vec<&str> =
        all[6..].iter().map(|s| s["input"]["subject_sha256"].as_str().unwrap()).collect();
    last.sort_unstable();
    assert_eq!(last, ["1".repeat(64), "2".repeat(64)]);
    env.test.drop().await;
}

#[tokio::test]
async fn core016_only_a_monitor_that_finds_photos_can_give_one() {
    let Some(env) = env().await else { return };
    let (_, kinds) = env.call("GET", "/api/rule-kinds", None).await;
    assert!(kinds["sources"].as_array().unwrap().contains(&json!("photo_sha256")));
    let mut new = body();
    new.as_object_mut().unwrap().extend(agent().as_object().unwrap().clone());
    new["monitor_id"] = json!(env.watch("Quay", "web_search").await);
    let (status, answer) = env.call("POST", "/api/rules", Some(new)).await;
    assert!(status == 422 && answer.to_string().contains("results have no photos"), "{answer}");
    env.test.drop().await;
}

// ---------- limits ----------

#[tokio::test]
async fn core016_a_rule_starts_only_so_often_a_day() {
    let Some(env) = env().await else { return };
    let uri = rule(&env, json!({"day_starts": 2, "run_usd": 0, "day_usd": 0})).await;
    // Midday and the midnight after it, so that each falls into the day it means and no alert is a day old.
    let noon = now().replace_time(time::macros::time!(12:00));
    let next_day = noon + hours(12);
    // At any time of the day, the rule was made before the first tick.
    env.sql("UPDATE monitors.rule SET updated_at = date_trunc('day', now(), 'UTC')").await;
    for title in ["a", "b", "c", "d"] {
        news(&env, &[title]).await;
    }
    assert_eq!(tick(&env, noon).await, did(2, 0, 2));
    assert_eq!(jobs(&env).await, "2");
    let want = [(
        "Look into it: an alert came in and nothing was started".to_owned(),
        "its limit of 2 a day is reached (UTC)".to_owned(),
    )];
    assert_eq!(told(&env).await, want);
    // Said once, not once per alert.
    assert_eq!(env.text("SELECT times::text FROM monitors.alert WHERE kind = 'rule'").await, "1");
    // What was over the limit isn't made up for the next day.
    assert_eq!(tick(&env, next_day).await, did(0, 0, 0));
    news(&env, &["e"]).await;
    assert_eq!(tick(&env, next_day).await, did(1, 0, 0));
    // It works again, so nobody needs to look.
    assert_eq!(told(&env).await, []);
    let (_, all) = env.call("GET", "/api/rules", None).await;
    documented("RulesOut", &all);
    assert_eq!(all["items"][0]["day_starts"], 2);
    assert_eq!(env.call("DELETE", &uri, None).await.0, 204);
    let after = starts(&env).await;
    assert_eq!(after.len(), 5);
    assert!(after.iter().all(|s| s["rule_id"].is_null() && s["rule_name"] == "Look into it"));
    env.test.drop().await;
}

#[tokio::test]
async fn core016_a_day_counts_what_ended_starts_spent_and_what_running_ones_may() {
    let Some(env) = env().await else { return };
    let uri = rule(&env, json!({"run_usd": 1, "day_usd": 2})).await;
    for title in ["a", "b", "c"] {
        news(&env, &[title]).await;
    }
    assert_eq!(tick(&env, now()).await, did(2, 0, 1));
    assert_eq!(told(&env).await[0].1, "another start may spend $1.00, and $2.00 of today's $2.00 is taken");
    let today = async || {
        let (_, all) = env.call("GET", "/api/rules?case_id=CASE", None).await;
        (all["items"][0]["today_starts"].clone(), all["items"][0]["today_usd"].clone())
    };
    assert_eq!(today().await, (json!(2), json!(2.0)));

    // Both end, having spent 30 cents.
    env.sql(
        "UPDATE jobs.job SET status = 'succeeded'; \
         INSERT INTO core.ai_usage (case_id, job_id, adapter, provider, model, prompt, hosted, cost_micros) \
         SELECT 'CASE', id, 'x', 'anthropic', 'm', 'p', true, 150000 FROM jobs.job",
    )
    .await;
    assert_eq!(today().await, (json!(2), json!(0.3)));
    assert_eq!(starts(&env).await[0]["spent_usd"], 0.15);
    news(&env, &["d"]).await;
    news(&env, &["e"]).await;
    assert_eq!(tick(&env, now()).await, did(1, 0, 1));
    // The operator allows more.
    env.call("PATCH", &uri, Some(json!({"day_usd": 9.5}))).await;
    news(&env, &["f"]).await;
    assert_eq!(tick(&env, now()).await, did(1, 0, 0));
    env.test.drop().await;
}

#[tokio::test]
async fn core016_refused_work_leaves_nothing_and_is_told_once() {
    let Some(env) = env().await else { return };
    let uri = rule(&env, json!({})).await;
    news(&env, &["refuse"]).await;
    news(&env, &["refuse"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 2));
    assert_eq!(jobs(&env).await, "0");
    assert_eq!(told(&env).await[0].1, "the tool is off");
    assert_eq!(env.text("SELECT times::text FROM monitors.alert WHERE kind = 'rule'").await, "1");
    let start = &starts(&env).await[0];
    assert_eq!((&start["outcome"], &start["reason"]), (&json!("failed"), &json!("the tool is off")));
    // A refused start is no start.
    let (_, all) = env.call("GET", "/api/rules", None).await;
    assert_eq!((&all["items"][0]["today_starts"], &all["items"][0]["today_usd"]), (&json!(0), &json!(0.0)));

    // Changing the rule clears the alert. If that didn't help, it says so again.
    env.call("PATCH", &uri, Some(json!({"name": "Look again"}))).await;
    assert_eq!(told(&env).await, []);
    news(&env, &["refuse"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 1));
    assert_eq!(told(&env).await[0].1, "the tool is off");
    // So it does when it had worked in between.
    news(&env, &["Pier"]).await;
    assert_eq!(tick(&env, now()).await, did(1, 0, 0));
    assert_eq!(told(&env).await, []);
    news(&env, &["refuse"]).await;
    assert_eq!(tick(&env, now()).await, did(0, 0, 1));
    assert_eq!(told(&env).await[0].1, "the tool is off");

    // A fault of our own is no answer: it is tried again, and stops nobody else.
    news(&env, &["break"]).await;
    news(&env, &["Quay"]).await;
    assert_eq!(tick(&env, now()).await, did(1, 0, 0));
    assert_eq!((starts(&env).await.len(), jobs(&env).await.as_str()), (6, "2"));
    env.test.drop().await;
}

// ---------- routes ----------

#[tokio::test]
async fn core016_the_routes_answer_as_documented() {
    let Some(env) = env().await else { return };
    let monitor = env.watch("Quay", "web_search").await;
    let uri = rule(&env, json!({"monitor_id": monitor})).await;
    let keep = rule(&env, json!({"name": "For all"})).await;
    let change = json!({"name": " Renamed ", "take": {"query": "values.canonical_url"}, "input": {},
        "changes": ["new", "new"], "run_usd": 0.25, "day_starts": 3, "day_usd": 1});
    let (status, r) = env.call("PATCH", &uri, Some(change)).await;
    assert_eq!(status, 200, "{r}");
    documented("RuleOut", &r);
    assert_eq!(
        (&r["name"], &r["monitor_name"], &r["changes"]),
        (&json!("Renamed"), &json!("Quay"), &json!(["new"]))
    );
    assert_eq!((&r["run_usd"], &r["input"], &r["active"]), (&json!(0.25), &json!({}), &json!(true)));
    let (_, kinds) = env.call("GET", "/api/rule-kinds", None).await;
    documented("RuleKindsOut", &kinds);
    let search = kinds["values"].as_array().unwrap().iter().find(|v| v["adapter"] == "web_search").unwrap();
    assert_eq!((&kinds["alert_kinds"], &search["fields"]), (&json!(["changes"]), &json!(["canonical_url"])));
    for i in 0..3 {
        news(&env, &[&format!("n{i}")]).await;
    }
    tick(&env, now()).await;
    let (_, page) = env.call("GET", "/api/rule-starts?limit=2", None).await;
    let next = format!("/api/rule-starts?limit=2&cursor={}", page["next_cursor"].as_str().unwrap());
    let (_, rest) = env.call("GET", &next, None).await;
    assert_eq!((page["items"].as_array().unwrap().len(), rest["items"].as_array().unwrap().len()), (2, 1));
    assert_eq!(env.call("GET", "/api/rule-starts?cursor=x", None).await.0, 400);
    assert_eq!(env.call("PATCH", "/api/rules/NONE", Some(json!({}))).await.0, 404);
    assert_eq!(env.call("DELETE", "/api/rules/NONE", None).await.0, 404);

    // The rule on one monitor goes with it; it must not listen to all of them instead.
    assert_eq!(env.call("DELETE", &format!("/api/monitors/{monitor}"), None).await.0, 204);
    let (_, all) = env.call("GET", "/api/rules", None).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 1);
    assert!(keep.ends_with(all["items"][0]["id"].as_str().unwrap()));
    let actions = env
        .text("SELECT string_agg(action, ' ' ORDER BY id) FROM core.audit_log WHERE action LIKE 'rule.%'")
        .await;
    assert_eq!(
        actions,
        "rule.create rule.update rule.create rule.update rule.update rule.start rule.start rule.start rule.delete"
    );
    env.test.drop().await;
}

#[tokio::test]
async fn core016_a_rule_that_could_never_work_is_refused() {
    let Some(env) = env().await else { return };
    let monitor = env.watch("Quay", "web_search").await;
    for (field, value, want, says) in [
        ("name", json!(" "), 422, "at least 1 character"),
        ("case_id", json!("NONE"), 404, "case not found"),
        ("alert_kind", json!("rule"), 422, "choose one of changes"),
        ("alert_kind", json!("audit"), 422, "choose one of changes"),
        ("monitor_id", json!("NONE"), 422, "no such monitor"),
        ("changes", json!([]), 422, "at least one of new"),
        ("changes", json!(["moved"]), 422, "at least one of new"),
        ("action", json!("shell"), 422, "'recipe' or 'agent'"),
        ("action", json!("agent"), 422, "the agent is no recipe"),
        ("recipe", Value::Null, 422, "say which recipe"),
        ("recipe", json!("nope"), 422, "there is no recipe nope"),
        ("input", json!({"query": "x"}), 422, "fixed value already"),
        ("input", json!({"place": 1}), 422, "no such field"),
        ("input", json!({"depth": "x".repeat(11_000)}), 422, "more than a rule can hold"),
        ("take", json!({}), 422, "Field required"),
        ("take", json!({"query": "payload.title"}), 422, "choose one of evidence_sha256"),
        ("run_usd", json!(-1), 422, "greater than or equal to 0"),
        ("run_usd", json!(3), 422, "at least what one start may spend"),
        ("day_starts", json!(0), 422, "greater than or equal to 1"),
        ("day_starts", json!(101), 422, "less than or equal to 100"),
        ("day_usd", json!(1e9), 422, "less than or equal to 10000"),
    ] {
        let mut new = body();
        new[field] = value;
        let (status, answer) = env.call("POST", "/api/rules", Some(new)).await;
        assert_eq!(status, want, "{field}: {answer}");
        assert!(answer.to_string().contains(says), "{says}: {answer}");
    }
    let mut on_monitor = body();
    on_monitor["monitor_id"] = json!(monitor);
    for (source, says) in
        [("values.rating", "results have canonical_url"), ("input.q", "input has no such field")]
    {
        on_monitor["take"] = json!({"query": source});
        let (status, answer) = env.call("POST", "/api/rules", Some(on_monitor.clone())).await;
        assert!(status == 422 && answer.to_string().contains(says), "{says}: {answer}");
    }
    let agent = json!({"case_id": "CASE", "name": "n", "action": "agent", "run_usd": 1, "day_starts": 1, "day_usd": 1,
                       "take": {"subject_sha256": "evidence_sha256"}});
    for (field, value, says) in [
        ("run_usd", json!(0), "without a budget"),
        ("take", json!({"note": "title", "subject_sha256": "evidence_sha256"}), "and nothing else"),
        ("take", json!({}), "and nothing else"),
        ("input", json!({"note": "Find it"}), "and nothing else"),
    ] {
        let mut new = agent.clone();
        new[field] = value;
        let (status, answer) = env.call("POST", "/api/rules", Some(new)).await;
        assert!(status == 422 && answer.to_string().contains(says), "{says}: {answer}");
    }
    assert_eq!(env.text("SELECT count(*)::text FROM monitors.rule").await, "0");
    let (status, made) = env.call("POST", "/api/rules", Some(agent)).await;
    assert_eq!((status, &made["recipe"]), (201, &Value::Null), "{made}");
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert_eq!(env.call("POST", "/api/rules", Some(body())).await.0, 409);
    env.test.drop().await;
}

/// The recipe's own check is `echo`'s here, so the rule is written as it would be stored.
#[tokio::test]
async fn geo031_a_look_is_written_once_and_never_takes_a_change_back() {
    let Some(env) = env().await else { return };
    let monitor = env.watch("Quay", "web_search").await;
    let uri = rule(&env, json!({"monitor_id": monitor})).await;
    env.sql("UPDATE monitors.rule SET recipe = 'site_watch'").await;
    env.found(&monitor, &["https://a.example/1"]).await;
    env.tick(now()).await;
    env.sql("UPDATE monitors.monitor SET next_run_at = now()").await;
    env.tick(now()).await;
    env.found(&monitor, &["https://a.example/1", "https://a.example/2"]).await;
    env.tick(now()).await;
    let alerts = env.alerts().await;
    assert!(alerts.len() == 1 && !alerts[0]["seen_at"].is_null(), "held until it is looked at: {alerts:?}");
    assert_eq!(tick(&env, now()).await, did(1, 0, 0), "a held alert is still heard");
    let job_id = starts(&env).await[0]["job_id"].as_str().unwrap().to_owned();
    let write = async |verdict, job_id: &str| {
        let look = Look { verdict, summary: "s".into(), job_id: job_id.into(), since: None };
        looks::write(&mut env.db.acquire().await.unwrap(), &look).await.unwrap()
    };
    assert_eq!(write(Verdict::Changed, "no such job").await, None);
    assert!(write(Verdict::Changed, &job_id).await.is_some());
    assert_eq!(write(Verdict::NoVisibleChange, &job_id).await, None);
    let alert = &env.alerts().await[0];
    assert_eq!((&alert["title"], &alert["seen_at"]), (&json!("Quay: something changed"), &Value::Null));
    // The changes it had are still there, with what the look adds.
    assert_eq!(alert["payload"]["changes"][0]["url"], "https://a.example/2");
    assert_eq!(alert["payload"]["look"]["job_id"], json!(job_id));

    // With the rule off, the next one goes to the operator at once.
    env.call("PATCH", &uri, Some(json!({"active": false}))).await;
    env.sql("UPDATE monitors.monitor SET next_run_at = now()").await;
    env.tick(now()).await;
    env.found(&monitor, &["https://a.example/3"]).await;
    env.tick(now()).await;
    let alerts = env.alerts().await;
    assert_eq!((alerts.len(), &alerts[0]["seen_at"]), (2, &Value::Null));
    env.test.drop().await;
}
