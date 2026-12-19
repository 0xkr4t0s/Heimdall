//! The browser worker's side of a browser run: lease a profile, open a session, and afterwards
//! close it, apply the recycle policy (04 §5.1) and release the lease. Port of `browser/runtime.py`.

use std::path::PathBuf;
use std::sync::Arc;

use heimdall_core::AdapterError;
use heimdall_core::config::{BrowserSettings, Settings};
use heimdall_egress::ResolvedRoute;
use redis::aio::ConnectionManager;
use tokio::sync::Mutex;

use crate::liveview::{self, LiveViewAddress};
use crate::profiles::{Profile, ProfilePool, ProfileStore};
use crate::session::{PlaywrightSession, open_session};

/// A lease outlives the longest possible run: its active time plus hand-off waits (10 min each).
pub const LEASE_SLACK_S: f64 = 2.0 * 600.0 + 120.0;

/// A browser leased for one run.
pub struct BrowserLease {
    pub profile: Profile,
    pub session: Arc<PlaywrightSession>,
    /// The run id.
    pub holder: String,
}

/// What a run's browser is started with.
#[derive(Debug, Clone)]
pub struct BrowserStart<'a> {
    pub source_key: &'a str,
    pub min_profiles: i64,
    pub route: &'a ResolvedRoute,
    pub run_id: &'a str,
    pub run_s: f64,
}

#[derive(Clone)]
pub struct BrowserRuntime {
    pub settings: BrowserSettings,
    redis: ConnectionManager,
    host: Arc<Mutex<Option<String>>>,
    pub pool: ProfilePool,
    executable: Option<PathBuf>,
}

impl BrowserRuntime {
    pub fn new(settings: &Settings, redis: ConnectionManager) -> Self {
        let browser = settings.browser.clone();
        let store = ProfileStore::new(browser.profiles_dir.clone(), browser.archive_keep_days);
        Self {
            host: Arc::new(Mutex::new(browser.live_view_host.clone())),
            pool: ProfilePool::new(store, redis.clone(), browser.clone()),
            settings: browser,
            redis,
            executable: None,
        }
    }

    /// Launch this Chromium instead of the one the Playwright driver installed (tests on a machine
    /// whose Chromium is another build). Production never sets it.
    #[must_use]
    pub fn with_executable(mut self, executable: Option<PathBuf>) -> Self {
        self.executable = executable;
        self
    }

    pub async fn start(&self, start: BrowserStart<'_>) -> Result<BrowserLease, AdapterError> {
        let ttl_s = start.run_s + LEASE_SLACK_S;
        let profile = self.pool.lease(start.source_key, start.min_profiles, start.run_id, ttl_s).await?;
        let session = match open_session(
            &profile.path,
            &profile.label(),
            start.route,
            &self.settings,
            self.executable.as_ref(),
        )
        .await
        {
            Ok(s) => s,
            Err(e) => {
                let _ = self.pool.release(&profile, start.run_id).await;
                return Err(e);
            }
        };
        let host = {
            let mut host = self.host.lock().await;
            if host.is_none() {
                *host = Some(liveview::own_host().await);
            }
            host.clone().unwrap_or_default()
        };
        let address = LiveViewAddress { host, port: self.settings.vnc_port, profile: profile.label() };
        if let Err(e) = liveview::register(&self.redis, start.run_id, &address, ttl_s).await {
            // The reference lets the error through and leaves the browser and the lease to expire.
            session.close().await;
            let _ = self.pool.release(&profile, start.run_id).await;
            return Err(AdapterError::source_unavailable(format!("redis: {e}")));
        }
        tracing::info!(
            module = "browser",
            run_id = start.run_id,
            profile = %profile.label(),
            route = %start.route.label,
            "browser.started"
        );
        Ok(BrowserLease { profile, session: Arc::new(session), holder: start.run_id.to_owned() })
    }

    /// Closes the browser, counts the run (unless `record` is false: a cancelled run doesn't count)
    /// and releases the lease, which is released whatever fails before it.
    pub async fn finish(
        &self,
        lease: BrowserLease,
        ok: bool,
        error_class: Option<&str>,
        record: bool,
    ) -> Result<(), AdapterError> {
        let result = async {
            liveview::forget(&self.redis, &lease.holder)
                .await
                .map_err(|e| AdapterError::source_unavailable(format!("redis: {e}")))?;
            lease.session.close().await;
            if record && let Some(reason) = self.pool.record(&lease.profile, ok, error_class).await? {
                tracing::info!(
                    module = "browser",
                    profile = %lease.profile.label(),
                    reason = %reason,
                    "browser.profile_recycled"
                );
            }
            Ok(())
        }
        .await;
        let released = self.pool.release(&lease.profile, &lease.holder).await;
        result.and(released)
    }
}
