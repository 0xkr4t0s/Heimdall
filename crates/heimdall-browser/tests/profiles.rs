//! Profiles on disk and in Redis: the profile tests of `tests/unit/test_browser.py` and the pool
//! tests of `tests/integration/test_browser.py`, ported, plus the policy edges the port adds. The
//! pool tests need the Redis of `deploy/docker-compose.test.yml` (`HEIMDALL_TEST_REDIS_URL`,
//! default `redis://127.0.0.1:56379/0`); each test uses source keys of its own.
#![allow(clippy::unwrap_used)]

use std::fs;

use heimdall_browser::profiles::{ProfilePool, ProfileStats, ProfileStore, describe};
use heimdall_core::config::BrowserSettings;
use heimdall_core::{ErrorClass, new_id};
use pretty_assertions::assert_eq;
use redis::aio::ConnectionManager;

async fn redis() -> ConnectionManager {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait")
}

fn source(name: &str) -> String {
    format!("test-{name}-{}", new_id().to_lowercase())
}

fn labels(profiles: &[heimdall_browser::Profile]) -> Vec<String> {
    profiles.iter().map(heimdall_browser::Profile::label).collect()
}

#[test]
fn profiles_are_created_added_and_recycled() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(tmp.path(), 7);
    assert_eq!(labels(&store.ensure("yandex", 2).unwrap()), ["yandex/0", "yandex/1"]);
    assert_eq!(store.add("yandex").unwrap().label(), "yandex/2");
    let profile = store.get("yandex", 0).unwrap();
    fs::write(profile.path.join("Cookies"), "old").unwrap();
    fs::write(profile.path.join("SingletonLock"), "other-host").unwrap();
    store.clear_locks(&profile).unwrap();
    assert!(!profile.path.join("SingletonLock").exists());
    let archived = store.recycle(&profile).unwrap().unwrap();
    assert_eq!(fs::read_to_string(archived.join("Cookies")).unwrap(), "old");
    assert!(profile.path.is_dir() && !profile.path.join("Cookies").exists());
    assert_eq!(store.info(&profile)["source_key"], "yandex");
    assert_eq!(store.source_keys().unwrap(), ["yandex"]); // `.archive` is not a source
}

#[test]
fn profile_source_keys_are_validated() {
    let tmp = tempfile::tempdir().unwrap();
    let err = ProfileStore::new(tmp.path(), 7).add("../etc").unwrap_err();
    assert_eq!(err.class, ErrorClass::InvalidInput);
    assert_eq!(err.message, "invalid source key '../etc'");
}

#[test]
fn the_profile_record_is_the_json_python_writes_and_describe_reads_it() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(tmp.path(), 7);
    let profile = store.add("lens").unwrap();
    let text = fs::read_to_string(profile.path.join("heimdall-profile.json")).unwrap();
    assert!(text.starts_with(r#"{"source_key": "lens", "index": 0, "created_at": ""#), "{text}");
    assert!(text.ends_with("+00:00\"}"), "{text}");
    let d = describe(&store, &profile);
    assert_eq!(d.profile, "lens/0");
    assert!(d.created_at.is_some());
    fs::write(profile.path.join("heimdall-profile.json"), "not json").unwrap();
    assert!(store.info(&profile).is_empty());
    assert_eq!(describe(&store, &profile).created_at, None);
}

#[cfg(unix)]
#[test]
fn profiles_are_private_and_stray_entries_are_ignored() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(tmp.path(), 7);
    let p = store.add("x").unwrap();
    assert_eq!(fs::metadata(&p.path).unwrap().permissions().mode() & 0o777, 0o700);
    fs::create_dir(tmp.path().join("x").join("notes")).unwrap();
    fs::write(tmp.path().join("x").join("7"), "a file, not a profile").unwrap();
    fs::create_dir(tmp.path().join("Upper")).unwrap();
    assert_eq!(store.indexes("x").unwrap(), [0]);
    assert_eq!(store.source_keys().unwrap(), ["x"]);
    // A dangling SingletonLock symlink (how Chromium writes it) is removed too.
    std::os::unix::fs::symlink("otherhost-123", p.path.join("SingletonLock")).unwrap();
    store.clear_locks(&p).unwrap();
    assert!(fs::symlink_metadata(p.path.join("SingletonLock")).is_err());
}

#[test]
fn old_archives_are_pruned() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = ProfileStore::new(tmp.path(), 7);
    let p = keep.add("x").unwrap();
    let kept = keep.recycle(&p).unwrap().unwrap();
    assert!(kept.exists());
    std::thread::sleep(std::time::Duration::from_millis(20));
    // Keeping 0 days, every archive is older than the cutoff, the new one included (a moved
    // directory keeps its time), as in the reference.
    let none = ProfileStore::new(tmp.path(), 0);
    let gone = none.recycle(&p).unwrap().unwrap();
    assert!(!gone.exists() && !kept.exists());
    assert_eq!(none.prune_archive().unwrap(), 0);
}

fn settings(tmp: &std::path::Path) -> BrowserSettings {
    BrowserSettings { profiles_dir: tmp.to_owned(), lease_wait_s: 1.0, ..BrowserSettings::default() }
}

fn pool(tmp: &std::path::Path, redis: ConnectionManager, s: BrowserSettings) -> ProfilePool {
    ProfilePool::new(ProfileStore::new(tmp, 7), redis, s)
}

#[tokio::test]
async fn a_profile_is_never_leased_twice() {
    let tmp = tempfile::tempdir().unwrap();
    let p = pool(tmp.path(), redis().await, settings(tmp.path()));
    let key = source("lease");
    let first = p.lease(&key, 1, "run-a", 60.0).await.unwrap();
    let err = p.lease(&key, 1, "run-b", 60.0).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
    assert_eq!(err.message, format!("no free browser profile for {key}"));
    p.release(&first, "run-b").await.unwrap(); // someone else's release is ignored
    assert_eq!(p.leased_by(&first).await.unwrap().as_deref(), Some("run-a"));
    p.release(&first, "run-a").await.unwrap();
    assert_eq!(p.lease(&key, 1, "run-b", 60.0).await.unwrap(), first);
}

#[tokio::test]
async fn leases_spread_over_min_profiles_and_clear_stale_locks() {
    let tmp = tempfile::tempdir().unwrap();
    let p = pool(tmp.path(), redis().await, settings(tmp.path()));
    let key = source("spread");
    let a = p.lease(&key, 2, "run-a", 60.0).await.unwrap();
    fs::write(p.store.get(&key, 1).unwrap().path.join("SingletonCookie"), "x").unwrap();
    let b = p.lease(&key, 2, "run-b", 60.0).await.unwrap();
    assert_eq!((a.index, b.index), (0, 1));
    assert!(!b.path.join("SingletonCookie").exists());
}

#[tokio::test]
async fn a_lease_waits_for_a_profile_to_come_free() {
    let tmp = tempfile::tempdir().unwrap();
    let p = pool(tmp.path(), redis().await, BrowserSettings { lease_wait_s: 5.0, ..settings(tmp.path()) });
    let key = source("wait");
    let held = p.lease(&key, 1, "run-a", 60.0).await.unwrap();
    let (p2, held2) = (p.clone(), held.clone());
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        p2.release(&held2, "run-a").await.unwrap();
    });
    assert_eq!(p.lease(&key, 1, "run-b", 60.0).await.unwrap(), held);
}

#[tokio::test]
async fn the_recycle_policy() {
    let tmp = tempfile::tempdir().unwrap();
    let s = BrowserSettings { recycle_after_failures: 2, recycle_every_runs: 3, ..settings(tmp.path()) };
    let p = pool(tmp.path(), redis().await, s);
    let key = source("policy");
    let profile = p.lease(&key, 1, "r", 60.0).await.unwrap();
    assert_eq!(p.record(&profile, false, Some("Timeout")).await.unwrap(), None);
    assert_eq!(p.stats(&profile).await.unwrap(), ProfileStats { runs: 1, consecutive_failures: 1 });
    assert_eq!(p.record(&profile, false, None).await.unwrap().as_deref(), Some("2 failures in a row"));
    assert_eq!(p.stats(&profile).await.unwrap(), ProfileStats::default()); // a fresh profile
    assert_eq!(p.record(&profile, false, None).await.unwrap(), None);
    assert_eq!(p.record(&profile, true, None).await.unwrap(), None); // success resets the streak
    assert_eq!(p.stats(&profile).await.unwrap(), ProfileStats { runs: 2, consecutive_failures: 0 });
    assert_eq!(p.record(&profile, true, None).await.unwrap().as_deref(), Some("3 runs"));
    assert_eq!(p.record(&profile, false, Some("Blocked")).await.unwrap().as_deref(), Some("blocked"));
    let archives = fs::read_dir(tmp.path().join(".archive")).unwrap().count();
    assert_eq!(archives, 3);
}
