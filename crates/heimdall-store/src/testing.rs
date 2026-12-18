//! Scratch databases for tests: each test gets a database of its own on the test Postgres
//! (`deploy/docker-compose.test.yml`), so tests run in parallel and leave nothing behind for each
//! other. The Python tests shared one database and emptied its tables between tests.
//!
//! ```no_run
//! # async fn example() {
//! use heimdall_store::testing::TestDatabase;
//!
//! let Some(db) = TestDatabase::migrated().await else { return };
//! let runtime = db.runtime();
//! // ... the test ...
//! db.drop().await;
//! # }
//! ```
//!
//! The server is reached with the variables the Python tests use (`HEIMDALL_TEST_SUPER_URL`,
//! `HEIMDALL_TEST_OWNER_URL`, `HEIMDALL_TEST_APP_URL`), with the same defaults. When it is down,
//! the constructors return `None` and the test passes without having run; with
//! `HEIMDALL_TEST_REQUIRE_SERVICES=1`, which CI sets, they panic instead.

use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use heimdall_core::canonical::sha256_hex;
use heimdall_core::new_id;
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgConnection};

use crate::Database;
use crate::migrate::MIGRATOR;

const SUPER_URL: (&str, &str) =
    ("HEIMDALL_TEST_SUPER_URL", "postgresql://postgres:test-superuser@127.0.0.1:55432/heimdall");
const OWNER_URL: (&str, &str) =
    ("HEIMDALL_TEST_OWNER_URL", "postgresql://heimdall:test-owner@127.0.0.1:55432/heimdall");
const APP_URL: (&str, &str) =
    ("HEIMDALL_TEST_APP_URL", "postgresql://heimdall_app:test-app@127.0.0.1:55432/heimdall");
const REQUIRE_SERVICES: &str = "HEIMDALL_TEST_REQUIRE_SERVICES";

const PREFIX: &str = "heimdall_test_";
const TEMPLATE_PREFIX: &str = "heimdall_test_template_";
/// A scratch database a crashed test left behind is dropped by a later run once it is this old.
const STALE_AFTER_SECS: u64 = 3600;
/// Serialises building the template between test threads and test programs.
const TEMPLATE_LOCK: i64 = 0x4845_4D54;
const POOL_SIZE: u32 = 5;

/// A database that exists for one test.
#[derive(Debug)]
pub struct TestDatabase {
    name: String,
}

impl TestDatabase {
    /// A database with every migration applied, as [`crate::migrate::run`] leaves a new one.
    pub async fn migrated() -> Option<Self> {
        let mut admin = admin().await?;
        let template = template(&mut admin).await;
        let name = scratch_name();
        create(&mut admin, &name, Some(&template)).await;
        Some(Self { name })
    }

    /// A database as `deploy/postgres/init` leaves it: PostGIS and pg_trgm installed, owned by the
    /// owner role, the runtime role allowed to connect, and nothing else.
    pub async fn empty() -> Option<Self> {
        let mut admin = admin().await?;
        let name = scratch_name();
        create(&mut admin, &name, None).await;
        Some(Self { name })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// A pool for the runtime role, the one the application uses.
    pub fn runtime(&self) -> Database {
        Database::with_options(options(APP_URL).database(&self.name), POOL_SIZE)
    }

    /// A pool for the role that owns the schema and runs migrations.
    pub fn owner(&self) -> Database {
        Database::with_options(options(OWNER_URL).database(&self.name), POOL_SIZE)
    }

    /// A pool for the superuser, for what no Heimdall role may do (a test that tampers with the
    /// audit log has to switch its trigger off first).
    pub fn superuser(&self) -> Database {
        Database::with_options(options(SUPER_URL).database(&self.name), POOL_SIZE)
    }

    /// Drops the database, closing whatever is still connected to it.
    pub async fn drop(self) {
        if let Some(mut admin) = admin().await {
            execute(&mut admin, &format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", ident(&self.name))).await;
        }
    }
}

fn options((variable, default): (&str, &str)) -> PgConnectOptions {
    let url = std::env::var(variable).unwrap_or_else(|_| default.to_owned());
    // The Python tests' URLs name their driver; the same environment must work here.
    let url = url.replacen("postgresql+asyncpg://", "postgresql://", 1);
    PgConnectOptions::from_str(&url).unwrap_or_else(|_| panic!("{variable} is not a Postgres URL"))
}

/// A superuser connection to the server's maintenance database, or `None` when the server is down
/// and the tests may be skipped.
async fn admin() -> Option<PgConnection> {
    match options(SUPER_URL).connect().await {
        Ok(conn) => Some(conn),
        Err(err) => {
            let hint = "docker compose -f deploy/docker-compose.test.yml up -d --wait";
            if std::env::var(REQUIRE_SERVICES).is_ok_and(|value| value == "1") {
                panic!("the test Postgres is required and can't be reached ({err}): {hint}");
            }
            #[allow(clippy::print_stderr)] // a skipped test has to say so where the test runner shows it
            {
                eprintln!("skipped: the test Postgres is down ({hint})");
            }
            None
        }
    }
}

async fn execute(conn: &mut PgConnection, sql: &str) {
    if let Err(err) = sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await {
        panic!("test database setup failed at `{sql}`: {err}");
    }
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs())
}

/// `heimdall_test_<unix seconds>_<random>`: the time lets a later run recognise what is stale.
fn scratch_name() -> String {
    let id = new_id().to_lowercase();
    format!("{PREFIX}{}_{}", now_secs(), &id[10..])
}

/// Creates `name`, as a copy of `template` or as `deploy/postgres/init` would.
async fn create(admin: &mut PgConnection, name: &str, template: Option<&str>) {
    let owner = ident(options(OWNER_URL).get_username());
    let app = ident(options(APP_URL).get_username());
    let name_ident = ident(name);
    match template {
        Some(template) => {
            let sql = format!("CREATE DATABASE {name_ident} OWNER {owner} TEMPLATE {}", ident(template));
            execute(admin, &sql).await;
        }
        None => {
            execute(admin, &format!("CREATE DATABASE {name_ident} OWNER {owner}")).await;
            let mut inside = match options(SUPER_URL).database(name).connect().await {
                Ok(conn) => conn,
                Err(err) => panic!("can't connect to the new test database {name}: {err}"),
            };
            execute(&mut inside, "CREATE EXTENSION IF NOT EXISTS postgis").await;
            execute(&mut inside, "CREATE EXTENSION IF NOT EXISTS pg_trgm").await;
            close(inside).await;
        }
    }
    // Rights on a database are not copied from its template.
    execute(admin, &format!("REVOKE ALL ON DATABASE {name_ident} FROM PUBLIC")).await;
    execute(admin, &format!("GRANT CONNECT ON DATABASE {name_ident} TO {app}")).await;
}

async fn close(conn: PgConnection) {
    // A connection that fails to say goodbye is closed all the same.
    let _ = conn.close().await;
}

/// The name of a migrated database to copy, built once per set of migrations. Copying it takes a
/// fraction of the time that installing PostGIS and running the migrations does.
async fn template(admin: &mut PgConnection) -> String {
    let name = template_name();
    execute(admin, &format!("SELECT pg_advisory_lock({TEMPLATE_LOCK})")).await;
    match accepts_connections(admin, &name).await {
        Some(false) => {}
        // One an earlier version of this kit built: close it as a new one is closed.
        Some(true) => close_to_connections(admin, &name).await,
        None => {
            drop_stale(admin).await;
            // Built under another name and renamed when complete, so a half-built one is never copied.
            let building = format!("{name}_building");
            execute(admin, &format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", ident(&building))).await;
            create(admin, &building, None).await;
            let owner = Database::with_options(options(OWNER_URL).database(&building), 1);
            if let Err(err) = MIGRATOR.run(owner.pool()).await {
                panic!("the migrations don't apply to a new database: {err}");
            }
            owner.close().await;
            close_to_connections(admin, &building).await;
            execute(admin, &format!("ALTER DATABASE {} RENAME TO {}", ident(&building), ident(&name))).await;
        }
    }
    execute(admin, &format!("SELECT pg_advisory_unlock({TEMPLATE_LOCK})")).await;
    name
}

fn template_name() -> String {
    let checksums: Vec<u8> =
        MIGRATOR.iter().flat_map(|migration| migration.checksum.iter().copied()).collect();
    format!("{TEMPLATE_PREFIX}{}", &sha256_hex(checksums)[..12])
}

/// Stops the server from letting anything into `name`, and ends what is in it. Postgres refuses to
/// copy a database while a session is connected to it, and sessions arrive unasked: autovacuum,
/// and on the test image TimescaleDB, which starts a background worker in every database that
/// accepts connections. A database that accepts none can always be copied.
async fn close_to_connections(admin: &mut PgConnection, name: &str) {
    execute(admin, &format!("ALTER DATABASE {} WITH ALLOW_CONNECTIONS false", ident(name))).await;
    let ended = sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = $1")
        .bind(name)
        .execute(&mut *admin)
        .await;
    if let Err(err) = ended {
        panic!("can't end the sessions in the test database {name}: {err}");
    }
}

/// Whether `name` accepts connections; `None` when there is no such database.
async fn accepts_connections(admin: &mut PgConnection, name: &str) -> Option<bool> {
    let found: Result<Option<bool>, sqlx::Error> =
        sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname = $1")
            .bind(name)
            .fetch_optional(admin)
            .await;
    match found {
        Ok(found) => found,
        Err(err) => panic!("can't list the test server's databases: {err}"),
    }
}

async fn drop_stale(admin: &mut PgConnection) {
    let names: Vec<String> = sqlx::query_scalar("SELECT datname FROM pg_database WHERE datname LIKE $1")
        .bind(format!("{PREFIX}%"))
        .fetch_all(&mut *admin)
        .await
        .unwrap_or_default();
    let now = now_secs();
    for name in names {
        let created = name.strip_prefix(PREFIX).and_then(|rest| rest.split('_').next()?.parse::<u64>().ok());
        if created.is_some_and(|created| created + STALE_AFTER_SECS < now) {
            // Another run may be dropping it at the same moment; either way it goes.
            let sql = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", ident(&name));
            let _ = sqlx::query(AssertSqlSafe(sql)).execute(&mut *admin).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_names_carry_their_time_and_differ() {
        let name = scratch_name();
        let rest = name.strip_prefix(PREFIX).unwrap();
        let (secs, random) = rest.split_once('_').unwrap();
        assert!(secs.parse::<u64>().unwrap() > 1_700_000_000);
        assert_eq!(random.len(), 16);
        assert!(name.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'));
        assert_ne!(name, scratch_name());
        // A template is never mistaken for a stale scratch database: its "time" is not a number.
        assert!("template_0123456789ab".split('_').next().unwrap().parse::<u64>().is_err());
    }

    /// A session in the template made every copy of it fail, and on the test image TimescaleDB
    /// keeps a background worker in each database that lets it in.
    #[tokio::test]
    async fn the_template_takes_no_connections_and_still_copies() {
        let Some(first) = TestDatabase::migrated().await else { return };
        let refused = options(SUPER_URL).database(&template_name()).connect().await;
        assert!(refused.is_err(), "the template let a session in");
        let Some(second) = TestDatabase::migrated().await else { return };
        first.drop().await;
        second.drop().await;
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(ident("heimdall_app"), "\"heimdall_app\"");
        assert_eq!(ident("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn urls_written_for_the_python_tests_work() {
        let options = options(("HEIMDALL_TEST_NO_SUCH_VARIABLE", "postgresql+asyncpg://u:p@h:5/d"));
        assert_eq!(options.get_username(), "u");
        assert_eq!(options.get_host(), "h");
        assert_eq!(options.get_port(), 5);
        assert_eq!(options.get_database(), Some("d"));
    }
}
