//! The connection pool and transactions: what `heimdall.core.db.Database` was in the Python backend.

use std::str::FromStr;
use std::time::Duration;

use heimdall_core::Secret;
use heimdall_core::config::DatabaseSettings;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Postgres, Transaction};

/// How long a caller waits for a free connection before it gets an error.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// Connections the owner role needs: migrations run one at a time.
const OWNER_POOL_SIZE: u32 = 2;

/// A pool of Postgres connections for one role.
///
/// Like the Python `Database`, building one connects to nothing: the first query does, so a
/// process starts while Postgres is still coming up and fails on use, not at start. A connection
/// is checked before it is handed out, so one the server dropped is replaced unnoticed.
#[derive(Debug, Clone)]
pub struct Database {
    pool: PgPool,
}

impl Database {
    /// The runtime role (`HEIMDALL_DB__URL`): everything but UPDATE and DELETE on the audit log.
    pub fn runtime(settings: &DatabaseSettings) -> Result<Self, sqlx::Error> {
        Self::new(&settings.connect_url(), settings.pool_size)
    }

    /// The role that owns the schema and runs migrations (`HEIMDALL_DB__MIGRATION_URL`, or the
    /// runtime URL when that isn't set).
    pub fn owner(settings: &DatabaseSettings) -> Result<Self, sqlx::Error> {
        Self::new(&settings.migration_connect_url(), OWNER_POOL_SIZE)
    }

    /// `pool_size` is the most connections the pool opens.
    pub fn new(url: &Secret, pool_size: u32) -> Result<Self, sqlx::Error> {
        Ok(Self::with_options(PgConnectOptions::from_str(url.expose())?, pool_size))
    }

    pub fn with_options(options: PgConnectOptions, pool_size: u32) -> Self {
        let pool = PgPoolOptions::new()
            .max_connections(pool_size.max(1))
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .test_before_acquire(true)
            .connect_lazy_with(options);
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// One connection, for work that needs no transaction.
    pub async fn acquire(&self) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        self.pool.acquire().await
    }

    /// A transaction: `commit()` keeps the work, and dropping it without a commit rolls it back,
    /// as leaving the Python `async with session.begin()` block by an exception did.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        self.pool.begin().await
    }

    /// Closes every connection; later use of the pool fails.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn building_a_pool_connects_to_nothing() {
        // Nothing listens on port 1, and the pool is built all the same.
        let url = Secret::new("postgresql://app:pw@127.0.0.1:1/heimdall");
        let db = Database::new(&url, 3).unwrap();
        assert_eq!(db.pool().size(), 0);
        assert_eq!(db.pool().options().get_max_connections(), 3);
        assert_eq!(db.pool().options().get_acquire_timeout(), ACQUIRE_TIMEOUT);
        assert!(db.pool().options().get_test_before_acquire());
        // A pool of no connections could never be used.
        assert_eq!(Database::new(&url, 0).unwrap().pool().options().get_max_connections(), 1);
    }

    #[tokio::test]
    async fn settings_pick_the_role() {
        let settings = DatabaseSettings {
            url: Secret::new("postgresql+asyncpg://heimdall_app:pw@db:5432/heimdall"),
            migration_url: Some(Secret::new("postgresql+asyncpg://heimdall:pw@db:5432/heimdall")),
            pool_size: 7,
            ..DatabaseSettings::default()
        };
        let runtime = Database::runtime(&settings).unwrap();
        assert_eq!(runtime.pool().connect_options().get_username(), "heimdall_app");
        assert_eq!(runtime.pool().options().get_max_connections(), 7);
        let owner = Database::owner(&settings).unwrap();
        assert_eq!(owner.pool().connect_options().get_username(), "heimdall");
        assert_eq!(owner.pool().options().get_max_connections(), OWNER_POOL_SIZE);
    }

    #[test]
    fn a_bad_url_is_refused_without_repeating_it() {
        let err = Database::new(&Secret::new("not a url with hunter2"), 1).unwrap_err();
        assert!(!err.to_string().contains("hunter2"), "{err}");
    }
}
