//! The live-view address and one-time tokens (UI-003, ADR-0013): the Redis half of
//! `tests/integration/test_liveview.py`. Needs the test Redis, as `tests/profiles.rs`.
#![allow(clippy::unwrap_used)]

use heimdall_browser::liveview::{self, LiveViewAddress, TOKEN_TTL_S};
use heimdall_core::new_id;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;

async fn redis() -> ConnectionManager {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait")
}

#[tokio::test]
async fn ui003_the_address_lives_as_long_as_the_run_has_a_browser() {
    let r = redis().await;
    let run = new_id();
    assert_eq!(liveview::lookup(&r, &run).await.unwrap(), None);
    let a = LiveViewAddress { host: "10.0.0.7".into(), port: 5900, profile: "yandex/1".into() };
    liveview::register(&r, &run, &a, 0.4).await.unwrap();
    assert_eq!(liveview::lookup(&r, &run).await.unwrap(), Some(a.clone()));
    let ttl: i64 = r.clone().ttl(format!("liveview:run:{run}")).await.unwrap();
    assert_eq!(ttl, 1); // max(1, int(ttl_s))
    let raw: String = r.clone().get(format!("liveview:run:{run}")).await.unwrap();
    assert_eq!(raw, r#"{"host": "10.0.0.7", "port": 5900, "profile": "yandex/1"}"#);
    liveview::forget(&r, &run).await.unwrap();
    assert_eq!(liveview::lookup(&r, &run).await.unwrap(), None);
}

#[tokio::test]
async fn ui003_a_token_works_once_for_its_run() {
    let r = redis().await;
    let run = new_id();
    let token = liveview::issue_token(&r, &run).await.unwrap();
    assert_eq!(token.len(), 43);
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    let ttl: i64 = r.clone().ttl(format!("liveview:token:{token}")).await.unwrap();
    assert!(ttl > 0 && ttl <= i64::try_from(TOKEN_TTL_S).unwrap());
    assert_eq!(liveview::redeem_token(&r, &token).await.unwrap().as_deref(), Some(run.as_str()));
    assert_eq!(liveview::redeem_token(&r, &token).await.unwrap(), None);
    assert_eq!(liveview::redeem_token(&r, "").await.unwrap(), None);
    assert_eq!(liveview::redeem_token(&r, "nope").await.unwrap(), None);
    let long = "a".repeat(129);
    let _: () = r.clone().set_ex(format!("liveview:token:{long}"), &run, 60).await.unwrap();
    assert_eq!(liveview::redeem_token(&r, &long).await.unwrap(), None); // too long to look up
}

#[tokio::test]
async fn own_host_is_an_ipv4_address() {
    let host = liveview::own_host().await;
    assert!(host.parse::<std::net::Ipv4Addr>().is_ok(), "{host}");
}
