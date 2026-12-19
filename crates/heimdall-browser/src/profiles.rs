//! Persistent browser profiles (04 §5.1, 10-runbook §6). Port of `browser/profiles.py`.
//!
//! Each source key has numbered profiles in `<root>/<source_key>/<n>`. A run leases one profile for
//! its whole duration (a Redis key with a TTL), so two runs never share a profile. Recycling moves
//! the directory to `<root>/.archive` and starts a fresh one; archives are pruned after
//! `archive_keep_days`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use heimdall_adapter_sdk::pystr::repr;
use heimdall_core::AdapterError;
use heimdall_core::config::BrowserSettings;
use heimdall_core::timeutil::{parse_py_isoformat, py_isoformat, utcnow};
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, Script};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::macros::format_description;

const META: &str = "heimdall-profile.json";
/// Chromium refuses a profile whose lock names another host, and each container has a new
/// hostname. The lease guarantees no other browser has the profile open, so stale locks can go.
const CHROMIUM_LOCKS: [&str; 3] = ["SingletonLock", "SingletonCookie", "SingletonSocket"];

/// Compare-and-delete, so a run only ever releases its own lease.
const RELEASE: &str =
    "if redis.call('get', KEYS[1]) == ARGV[1] then return redis.call('del', KEYS[1]) else return 0 end";
/// Count one run; ARGV[1] is 1 when it succeeded. Returns {runs, consecutive_failures}.
const RECORD: &str = r"
local runs = redis.call('HINCRBY', KEYS[1], 'runs', 1)
local failures = 0
if ARGV[1] == '1' then
  redis.call('HSET', KEYS[1], 'consecutive_failures', 0)
else
  failures = redis.call('HINCRBY', KEYS[1], 'consecutive_failures', 1)
end
return {runs, failures}
";

/// `^[a-z0-9][a-z0-9_.-]{0,63}$` as Python's `re.match` reads it: `$` also matches before one
/// final newline, so `"yandex\n"` is a valid key there and here.
pub fn valid_source_key(key: &str) -> bool {
    let body = key.strip_suffix('\n').unwrap_or(key);
    let mut chars = body.chars();
    let Some(first) = chars.next() else { return false };
    let head = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    head(first) && body.len() <= 64 && chars.all(|c| head(c) || matches!(c, '_' | '.' | '-'))
}

/// `str.isdigit()` on a directory name, as far as `int()` can read it (ASCII digits).
fn digit_name(name: &str) -> Option<i64> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    name.parse().ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub source_key: String,
    pub index: i64,
    pub path: PathBuf,
}

impl Profile {
    /// `<source_key>/<n>`, for logs and the hand-off view.
    pub fn label(&self) -> String {
        format!("{}/{}", self.source_key, self.index)
    }
}

/// The profile directories. No Redis: the CLI uses this directly.
#[derive(Debug, Clone)]
pub struct ProfileStore {
    pub root: PathBuf,
    pub archive_keep_days: u32,
}

impl ProfileStore {
    pub fn new(root: impl Into<PathBuf>, archive_keep_days: u32) -> Self {
        Self { root: root.into(), archive_keep_days }
    }

    fn dir(&self, source_key: &str) -> Result<PathBuf, AdapterError> {
        if !valid_source_key(source_key) {
            return Err(AdapterError::invalid_input(format!("invalid source key {}", repr(source_key))));
        }
        Ok(self.root.join(source_key))
    }

    pub fn get(&self, source_key: &str, index: i64) -> Result<Profile, AdapterError> {
        Ok(Profile {
            source_key: source_key.to_owned(),
            index,
            path: self.dir(source_key)?.join(index.to_string()),
        })
    }

    pub fn indexes(&self, source_key: &str) -> Result<Vec<i64>, AdapterError> {
        let base = self.dir(source_key)?;
        if !base.is_dir() {
            return Ok(Vec::new());
        }
        let mut out: Vec<i64> = read_dir(&base)?
            .into_iter()
            .filter(|p| p.is_dir())
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).and_then(digit_name))
            .collect();
        out.sort_unstable();
        Ok(out)
    }

    pub fn source_keys(&self) -> Result<Vec<String>, AdapterError> {
        if !self.root.is_dir() {
            return Ok(Vec::new());
        }
        let mut out: Vec<String> = read_dir(&self.root)?
            .into_iter()
            .filter(|p| p.is_dir())
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
            .filter(|n| valid_source_key(n))
            .collect();
        out.sort();
        Ok(out)
    }

    /// Makes sure profiles `0..count` exist; returns every profile of the source.
    pub fn ensure(&self, source_key: &str, count: i64) -> Result<Vec<Profile>, AdapterError> {
        for index in 0..count {
            self.create(&self.get(source_key, index)?)?;
        }
        self.indexes(source_key)?.into_iter().map(|i| self.get(source_key, i)).collect()
    }

    pub fn add(&self, source_key: &str) -> Result<Profile, AdapterError> {
        let next = self.indexes(source_key)?.last().map_or(0, |last| last + 1);
        let profile = self.get(source_key, next)?;
        self.create(&profile)?;
        Ok(profile)
    }

    /// Archives the profile's directory and creates a fresh, empty one. Returns the archive path.
    pub fn recycle(&self, profile: &Profile) -> Result<Option<PathBuf>, AdapterError> {
        let mut archived = None;
        if profile.path.exists() {
            let stamp = utcnow()
                .format(format_description!("[year][month][day]T[hour][minute][second][subsecond digits:6]Z"))
                .map_err(|e| os_error(io::Error::other(e)))?;
            let target =
                self.root.join(".archive").join(format!("{}-{}-{stamp}", profile.source_key, profile.index));
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(os_error)?;
            }
            fs::rename(&profile.path, &target).map_err(os_error)?;
            archived = Some(target);
        }
        self.create(profile)?;
        self.prune_archive()?;
        Ok(archived)
    }

    /// Removes archives older than `archive_keep_days`; returns how many it took on (as the
    /// reference, an entry that can't be removed still counts).
    pub fn prune_archive(&self) -> Result<usize, AdapterError> {
        let archive = self.root.join(".archive");
        if !archive.is_dir() {
            return Ok(0);
        }
        let keep = Duration::from_secs(u64::from(self.archive_keep_days) * 86_400);
        let cutoff = SystemTime::now().checked_sub(keep).unwrap_or(SystemTime::UNIX_EPOCH);
        let mut removed = 0;
        for entry in read_dir(&archive)? {
            let modified = fs::metadata(&entry).and_then(|m| m.modified()).map_err(os_error)?;
            if modified < cutoff {
                // `shutil.rmtree(entry, ignore_errors=True)`
                let _ = fs::remove_dir_all(&entry);
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// The profile's `heimdall-profile.json`; empty when it can't be read.
    pub fn info(&self, profile: &Profile) -> Map<String, Value> {
        fs::read_to_string(profile.path.join(META))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| match v {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub fn clear_locks(&self, profile: &Profile) -> Result<(), AdapterError> {
        for name in CHROMIUM_LOCKS {
            let path = profile.path.join(name);
            // `unlink(missing_ok=True)`; the lock is often a dangling symlink, so no exists() check.
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(os_error(e)),
            }
        }
        Ok(())
    }

    fn create(&self, profile: &Profile) -> Result<(), AdapterError> {
        if profile.path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = profile.path.parent() {
            fs::create_dir_all(parent).map_err(os_error)?;
        }
        make_private_dir(&profile.path).map_err(os_error)?;
        // json.dumps with its default separators; the key is ASCII (checked above).
        let meta = format!(
            "{{\"source_key\": {}, \"index\": {}, \"created_at\": \"{}\"}}",
            Value::String(profile.source_key.clone()),
            profile.index,
            py_isoformat(utcnow())
        );
        fs::write(profile.path.join(META), meta).map_err(os_error)
    }
}

#[cfg(unix)]
fn make_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn make_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

fn read_dir(dir: &Path) -> Result<Vec<PathBuf>, AdapterError> {
    fs::read_dir(dir).map_err(os_error)?.map(|e| e.map(|e| e.path()).map_err(os_error)).collect()
}

/// A file system failure under the profiles: the reference raises `OSError` (the run ends as
/// `InternalError`); here it is `SourceUnavailable`, so a full disk doesn't read as bad input.
fn os_error(e: io::Error) -> AdapterError {
    AdapterError::source_unavailable(format!("browser profiles: {e}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProfileStats {
    pub runs: i64,
    pub consecutive_failures: i64,
}

/// Leases, run statistics and the recycle policy, shared by all browser workers through Redis.
#[derive(Clone)]
pub struct ProfilePool {
    pub store: ProfileStore,
    redis: ConnectionManager,
    pub settings: BrowserSettings,
}

fn redis_error(e: redis::RedisError) -> AdapterError {
    AdapterError::source_unavailable(format!("redis: {e}"))
}

impl ProfilePool {
    pub fn new(store: ProfileStore, redis: ConnectionManager, settings: BrowserSettings) -> Self {
        Self { store, redis, settings }
    }

    fn lease_key(p: &Profile) -> String {
        format!("browser:lease:{}:{}", p.source_key, p.index)
    }

    fn stats_key(p: &Profile) -> String {
        format!("browser:stats:{}:{}", p.source_key, p.index)
    }

    /// Takes a free profile, creating up to `min_profiles`. Waits up to `lease_wait_s` for one.
    pub async fn lease(
        &self,
        source_key: &str,
        min_profiles: i64,
        holder: &str,
        ttl_s: f64,
    ) -> Result<Profile, AdapterError> {
        let deadline = tokio::time::Instant::now() + secs(self.settings.lease_wait_s);
        let ttl = ttl_secs(ttl_s);
        loop {
            let store = self.store.clone();
            let key = source_key.to_owned();
            let profiles = blocking(move || store.ensure(&key, min_profiles.max(1))).await?;
            for profile in profiles {
                let taken: Option<String> = redis::cmd("SET")
                    .arg(Self::lease_key(&profile))
                    .arg(holder)
                    .arg("NX")
                    .arg("EX")
                    .arg(ttl)
                    .query_async(&mut self.redis.clone())
                    .await
                    .map_err(redis_error)?;
                if taken.is_some() {
                    let store = self.store.clone();
                    let p = profile.clone();
                    blocking(move || store.clear_locks(&p)).await?;
                    return Ok(profile);
                }
            }
            if tokio::time::Instant::now() > deadline {
                return Err(AdapterError::source_unavailable(format!(
                    "no free browser profile for {source_key}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub async fn release(&self, profile: &Profile, holder: &str) -> Result<(), AdapterError> {
        let _: i64 = Script::new(RELEASE)
            .key(Self::lease_key(profile))
            .arg(holder)
            .invoke_async(&mut self.redis.clone())
            .await
            .map_err(redis_error)?;
        Ok(())
    }

    pub async fn leased_by(&self, profile: &Profile) -> Result<Option<String>, AdapterError> {
        self.redis.clone().get(Self::lease_key(profile)).await.map_err(redis_error)
    }

    pub async fn stats(&self, profile: &Profile) -> Result<ProfileStats, AdapterError> {
        let raw: std::collections::HashMap<String, i64> =
            self.redis.clone().hgetall(Self::stats_key(profile)).await.map_err(redis_error)?;
        Ok(ProfileStats {
            runs: raw.get("runs").copied().unwrap_or(0),
            consecutive_failures: raw.get("consecutive_failures").copied().unwrap_or(0),
        })
    }

    /// Counts the run and recycles the profile when the policy says so. Call while holding the
    /// lease. Returns why it was recycled.
    pub async fn record(
        &self,
        profile: &Profile,
        ok: bool,
        error_class: Option<&str>,
    ) -> Result<Option<String>, AdapterError> {
        let (runs, failures): (i64, i64) = Script::new(RECORD)
            .key(Self::stats_key(profile))
            .arg(if ok { "1" } else { "0" })
            .invoke_async(&mut self.redis.clone())
            .await
            .map_err(redis_error)?;
        let reason = if error_class == Some("Blocked") {
            Some("blocked".to_owned())
        } else if failures >= i64::from(self.settings.recycle_after_failures) {
            Some(format!("{failures} failures in a row"))
        } else if runs >= i64::from(self.settings.recycle_every_runs) {
            Some(format!("{runs} runs"))
        } else {
            None
        };
        if reason.is_some() {
            self.recycle(profile).await?;
        }
        Ok(reason)
    }

    pub async fn recycle(&self, profile: &Profile) -> Result<Option<PathBuf>, AdapterError> {
        let store = self.store.clone();
        let p = profile.clone();
        let archived = blocking(move || store.recycle(&p)).await?;
        let _: i64 = self.redis.clone().del(Self::stats_key(profile)).await.map_err(redis_error)?;
        Ok(archived)
    }
}

/// `describe(store, profile)`: what `heimdall profiles list` shows for a profile.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileDescription {
    pub profile: String,
    pub created_at: Option<OffsetDateTime>,
}

pub fn describe(store: &ProfileStore, profile: &Profile) -> ProfileDescription {
    let created_at = match store.info(profile).get("created_at") {
        Some(Value::String(text)) => parse_py_isoformat(text),
        _ => None,
    };
    ProfileDescription { profile: profile.label(), created_at }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, AdapterError> + Send + 'static,
) -> Result<T, AdapterError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AdapterError::source_unavailable(format!("browser profiles: {e}")))?
}

pub(crate) fn secs(s: f64) -> Duration {
    Duration::try_from_secs_f64(s.max(0.0)).unwrap_or(Duration::MAX)
}

/// `max(1, int(ttl_s))`.
pub(crate) fn ttl_secs(ttl_s: f64) -> u64 {
    // `as` saturates and truncates toward zero, as int() does for the values that occur here.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let whole = ttl_s.trunc() as i64;
    u64::try_from(whole.max(1)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_keys_follow_the_reference_pattern() {
        for ok in ["yandex", "google_lens", "a", "0.b-c", "yandex\n", &"a".repeat(64)] {
            assert!(valid_source_key(ok), "{ok:?}");
        }
        for bad in ["", "../etc", "Yandex", "_x", "a b", "a\n\n", &"a".repeat(65), "é"] {
            assert!(!valid_source_key(bad), "{bad:?}");
        }
    }

    #[test]
    fn ttl_is_whole_seconds_at_least_one() {
        assert_eq!(ttl_secs(0.2), 1);
        assert_eq!(ttl_secs(1440.9), 1440);
        assert_eq!(ttl_secs(-5.0), 1);
    }
}
