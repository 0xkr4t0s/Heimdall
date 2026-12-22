//! CORE-015 on a real database: the photos and videos of a followed channel's new posts, on their way
//! to the `new_video` recipe. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Env, env, hours};
use heimdall_jobs::models::now;
use heimdall_monitors::engine::Tick;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// A post with these photos, as `capture_channel` tells of it.
fn post(n: u32, photos: &[&str]) -> (&'static str, Value) {
    let media: Vec<Value> = photos.iter().map(|sha| json!({"kind": "image", "sha256": sha})).collect();
    let url = format!("https://t.me/harbour/{n}");
    ("ChannelPost", json!({"key": url, "url": url, "title": format!("Post {n}"), "media": media}))
}

impl Env {
    /// Follows a channel, and has its new photos searched and geolocated.
    async fn follow(&self, name: &str) -> String {
        let body = json!({"case_id": "CASE", "name": name, "adapter": "capture_channel",
                          "input": {"query": name}, "every_s": 3600, "media": "geolocate"});
        let (status, answer) = self.call("POST", "/api/monitors", Some(body)).await;
        assert_eq!(status, 201, "{answer}");
        answer["id"].as_str().unwrap().to_owned()
    }

    /// A check that finds these posts, newest first; what the tick that settles it did.
    async fn check(&self, id: &str, at: i64, posts: &[(&str, Value)]) -> Tick {
        let t = now() + hours(at);
        if self.monitor(id).await["job_id"].is_null() {
            self.tick(t).await;
        }
        self.end(id, "succeeded", None, posts).await;
        self.tick(t).await
    }

    /// The recipe under way ends.
    async fn recipe_done(&self) {
        self.sql("UPDATE jobs.job SET status = 'succeeded' WHERE recipe = 'new_video'").await;
    }

    async fn queued(&self) -> String {
        self.text(
            "SELECT string_agg(title || ' ' || (input ->> 'evidence_sha256') || ' ' || \
               CASE WHEN error IS NOT NULL THEN 'failed' WHEN started_at IS NULL THEN 'waiting' ELSE 'started' END, \
               ', ' ORDER BY found_at, id) FROM monitors.media",
        )
        .await
    }
}

#[tokio::test]
async fn core015_new_photos_are_searched_one_at_a_time_the_oldest_first() {
    let Some(env) = env().await else { return };
    let id = env.follow("Harbour").await;
    // What was there before is saved and no more.
    assert_eq!(env.check(&id, 0, &[post(1, &["old"])]).await.media, 0);
    assert_eq!(env.queued().await, "");

    let posts = [post(3, &["c"]), post(2, &["a", "b", "a"]), post(1, &["old"])];
    assert_eq!(env.check(&id, 1, &posts).await, Tick { settled: 1, media: 1, ..Tick::default() });
    assert_eq!(env.queued().await, "Post 2 a started, Post 2 b waiting, Post 3 c waiting");
    assert_eq!(env.monitor(&id).await["media_waiting"], 2);
    assert_eq!(env.alerts().await[0]["title"], "Harbour: 2 new posts");
    assert_eq!(
        env.text("SELECT status || ' ' || input::text FROM jobs.job WHERE recipe = 'new_video'").await,
        r#"queued {"query": "x", "geolocate": true, "evidence_sha256": "a"}"#
    );

    // The next one when it is done, not before.
    let t = now() + hours(1);
    assert_eq!(env.tick(t).await.media, 0);
    env.recipe_done().await;
    assert_eq!(env.tick(t).await.media, 1);
    env.recipe_done().await;
    assert_eq!(env.tick(t).await.media, 1);
    env.recipe_done().await;
    assert_eq!(env.tick(t).await.media, 0);
    assert_eq!(env.queued().await, "Post 2 a started, Post 2 b started, Post 3 c started");

    // The same posts again, and a repost of a photo, queue nothing.
    env.check(&id, 3, &[post(4, &["b"]), post(3, &["c"])]).await;
    assert_eq!(env.queued().await, "Post 2 a started, Post 2 b started, Post 3 c started");
    // Nor does another monitor of the case that sees the same photo.
    let other = env.follow("Mirror").await;
    env.check(&other, 0, &[]).await;
    env.check(&other, 1, &[post(9, &["c"])]).await;
    assert_eq!(env.queued().await, "Post 2 a started, Post 2 b started, Post 3 c started");
    env.test.drop().await;
}

#[tokio::test]
async fn core015_two_workers_start_one_recipe() {
    let Some(env) = env().await else { return };
    let id = env.follow("Harbour").await;
    env.check(&id, 0, &[]).await;
    env.tick(now() + hours(1)).await;
    env.end(&id, "succeeded", None, &[post(1, &["a", "b", "c"])]).await;
    let t = now() + hours(1);
    let (a, b) = tokio::join!(env.tick(t), env.tick(t));
    assert_eq!(a.media + b.media, 1);
    env.test.drop().await;
}

#[tokio::test]
async fn core015_one_that_cannot_be_started_says_so_and_the_next_goes_on() {
    let Some(env) = env().await else { return };
    let id = env.follow("Harbour").await;
    env.check(&id, 0, &[]).await;
    let tick = env.check(&id, 1, &[post(2, &["b"]), post(1, &["refused"])]).await;
    assert_eq!(tick.media, 1);
    assert_eq!(env.queued().await, "Post 1 refused failed, Post 2 b started");
    assert_eq!(env.text("SELECT count(*)::text FROM jobs.job WHERE recipe = 'new_video'").await, "1");
    let alert = env.alerts().await.into_iter().find(|a| a["kind"] == "monitor").unwrap();
    assert_eq!(alert["title"], "Harbour: a photo or video couldn't be searched");
    assert_eq!(alert["payload"]["error"], "Post 1: the file is deleted");

    // It is tried again once the operator changes something, and its alert is over.
    let uri = format!("/api/monitors/{id}");
    let (status, m) = env.call("PATCH", &uri, Some(json!({"media": "search"}))).await;
    assert_eq!((status, &m["media"], &m["media_waiting"]), (200, &json!("search"), &json!(1)));
    assert!(env.alerts().await.iter().all(|a| a["kind"] != "monitor" || !a["seen_at"].is_null()));
    env.test.drop().await;
}

#[tokio::test]
async fn core015_no_photo_leaves_unless_the_operator_chose_it() {
    let Some(env) = env().await else { return };
    let id = env.watch("Harbour", "capture_channel").await;
    assert_eq!(env.monitor(&id).await["media"], "keep");
    env.check(&id, 0, &[]).await;
    assert_eq!(env.check(&id, 1, &[post(1, &["a"])]).await.media, 0);
    assert_eq!(env.queued().await, "");
    assert_eq!(env.text("SELECT count(*)::text FROM jobs.job WHERE recipe = 'new_video'").await, "0");

    // Chosen later, it is for what comes then.
    env.call("PATCH", &format!("/api/monitors/{id}"), Some(json!({"media": "search"}))).await;
    assert_eq!(env.check(&id, 2, &[post(2, &["b"]), post(1, &["a"])]).await.media, 1);
    assert_eq!(env.queued().await, "Post 2 b started");
    env.test.drop().await;
}

#[tokio::test]
async fn core015_the_operator_decides_what_happens_to_the_photos() {
    let Some(env) = env().await else { return };
    let id = env.follow("Harbour").await;
    let uri = format!("/api/monitors/{id}");
    env.check(&id, 0, &[]).await;
    env.call("PATCH", &uri, Some(json!({"media": "search"}))).await;
    env.check(&id, 1, &[post(1, &["a", "b", "c"])]).await;
    assert_eq!(
        env.text("SELECT input ->> 'geolocate' FROM jobs.job WHERE recipe = 'new_video'").await,
        "false"
    );
    env.recipe_done().await;

    // Paused by the operator, its photos wait too; paused by Heimdall, they don't.
    let t = now() + hours(1);
    env.call("PATCH", &uri, Some(json!({"active": false}))).await;
    assert_eq!(env.tick(t).await.media, 0);
    env.sql("UPDATE monitors.monitor SET paused_by = 'system'").await;
    assert_eq!(env.tick(t).await.media, 1);
    env.recipe_done().await;
    // An archived case rests.
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert_eq!(env.tick(t).await.media, 0);
    env.sql(r#"UPDATE core."case" SET status = 'open'"#).await;

    // Kept only: nothing waits, and new ones aren't queued.
    let (_, m) = env.call("PATCH", &uri, Some(json!({"media": "keep", "active": true}))).await;
    assert_eq!((&m["media"], &m["media_waiting"]), (&json!("keep"), &json!(0)));
    env.check(&id, 3, &[post(2, &["d"])]).await;
    assert_eq!(env.queued().await, "Post 1 a started, Post 1 b started");
    env.test.drop().await;
}

#[tokio::test]
async fn core015_only_a_tool_that_finds_photos_can_do_something_with_them() {
    let Some(env) = env().await else { return };
    let body = json!({"case_id": "CASE", "name": "Quay", "adapter": "web_search", "input": {"query": "q"},
                      "every_s": 3600, "media": "search"});
    let (status, answer) = env.call("POST", "/api/monitors", Some(body)).await;
    assert_eq!((status, &answer["errors"][0]["loc"]), (422, &json!(["body", "media"])));
    let id = env.watch("Quay", "web_search").await;
    assert_eq!(env.monitor(&id).await["media"], "keep");
    let uri = format!("/api/monitors/{id}");
    assert_eq!(env.call("PATCH", &uri, Some(json!({"media": "geolocate"}))).await.0, 422);
    assert_eq!(env.call("PATCH", &uri, Some(json!({"media": "everything"}))).await.0, 422);
    let (_, kinds) = env.call("GET", "/api/monitor-kinds", None).await;
    let with: Vec<&str> = kinds["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|k| k["media"] == true)
        .map(|k| k["adapter"].as_str().unwrap())
        .collect();
    assert_eq!(with, ["capture_channel"]);
    env.test.drop().await;
}
