//! The migration runner and `adopt` against a real Postgres (ADR-0045). Each test has a database of
//! its own; without the test Postgres they pass without running (`heimdall_store::testing`).

// Helpers outside `#[test]` functions aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use heimdall_store::Database;
use heimdall_store::migrate::{
    self, ALEMBIC_HEAD, Adoption, BASELINE_VERSION, MIGRATOR, MigrationError, Status,
};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use sqlx::AssertSqlSafe;

fn all_versions() -> Vec<i64> {
    MIGRATOR.iter().map(|migration| migration.version).collect()
}

fn later_versions() -> Vec<i64> {
    all_versions().into_iter().filter(|version| *version != BASELINE_VERSION).collect()
}

/// Makes an empty database look like one the Python backend built and left at `revision`: the
/// schema of Alembic's head (the baseline, which `tests/parity.rs` proves equal to it) and
/// Alembic's own version table. No trace of sqlx.
async fn build_as_alembic(owner: &Database, revision: Option<&str>) {
    let baseline = MIGRATOR.iter().next().unwrap();
    sqlx::raw_sql(baseline.sql.clone()).execute(owner.pool()).await.unwrap();
    sqlx::raw_sql(
        "CREATE TABLE core.alembic_version (version_num VARCHAR(32) NOT NULL, \
         CONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)); \
         REVOKE ALL ON core.alembic_version FROM heimdall_app; \
         GRANT SELECT ON core.alembic_version TO heimdall_app",
    )
    .execute(owner.pool())
    .await
    .unwrap();
    if let Some(revision) = revision {
        sqlx::query("INSERT INTO core.alembic_version (version_num) VALUES ($1)")
            .bind(revision)
            .execute(owner.pool())
            .await
            .unwrap();
    }
}

async fn case_titles(db: &Database) -> Vec<String> {
    sqlx::query_scalar("SELECT title FROM core.case ORDER BY id").fetch_all(db.pool()).await.unwrap()
}

#[tokio::test]
async fn a_new_database_gets_every_migration_once() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let owner = test_db.owner();
    assert_eq!(
        migrate::status(&owner).await.unwrap(),
        Status { applied: vec![], pending: all_versions(), alembic_revision: None }
    );

    assert_eq!(migrate::run(&owner).await.unwrap(), all_versions());
    assert_eq!(
        migrate::status(&owner).await.unwrap(),
        Status { applied: all_versions(), pending: vec![], alembic_revision: None }
    );
    // Again: nothing left to do.
    assert_eq!(migrate::run(&owner).await.unwrap(), Vec::<i64>::new());
    test_db.drop().await;
}

#[tokio::test]
async fn the_runtime_role_works_in_the_schema_and_cannot_touch_the_migration_record() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    migrate::run(&test_db.owner()).await.unwrap();
    let runtime = test_db.runtime();

    sqlx::query("INSERT INTO core.case (id, title) VALUES ('01JA0000000000000000000001', 'A')")
        .execute(runtime.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE core.case SET title = 'B'").execute(runtime.pool()).await.unwrap();
    assert_eq!(case_titles(&runtime).await, ["B"]);
    sqlx::query("DELETE FROM core.case").execute(runtime.pool()).await.unwrap();

    for statement in [
        "SELECT version FROM _sqlx_migrations",
        "DELETE FROM _sqlx_migrations",
        "CREATE TABLE core.mine (id int)",
        "DROP TABLE core.case",
    ] {
        let err = sqlx::query(statement).execute(runtime.pool()).await.unwrap_err();
        let code = err.as_database_error().unwrap().code().unwrap().into_owned();
        // 42501: insufficient privilege.
        assert_eq!(code, "42501", "{statement}: {err}");
    }
    test_db.drop().await;
}

#[tokio::test]
async fn adopt_takes_over_a_database_at_alembics_head_and_keeps_its_data() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let owner = test_db.owner();
    build_as_alembic(&owner, Some(ALEMBIC_HEAD)).await;
    sqlx::query("INSERT INTO core.case (id, title) VALUES ('01JA0000000000000000000001', 'kept')")
        .execute(owner.pool())
        .await
        .unwrap();
    assert_eq!(
        migrate::status(&owner).await.unwrap(),
        Status { applied: vec![], pending: all_versions(), alembic_revision: Some(ALEMBIC_HEAD.to_owned()) }
    );

    let adoption = migrate::adopt(&owner).await.unwrap();
    assert_eq!(adoption, Adoption { already_adopted: false, ran: later_versions() });
    assert_eq!(
        migrate::status(&owner).await.unwrap(),
        Status { applied: all_versions(), pending: vec![], alembic_revision: Some(ALEMBIC_HEAD.to_owned()) }
    );
    assert_eq!(case_titles(&owner).await, ["kept"]);

    // The baseline is on record with its checksum, as if sqlx had run it, so the runner accepts it.
    let (description, checksum): (String, Vec<u8>) =
        sqlx::query_as("SELECT description, checksum FROM _sqlx_migrations WHERE version = $1")
            .bind(BASELINE_VERSION)
            .fetch_one(owner.pool())
            .await
            .unwrap();
    assert_eq!(description, "baseline");
    assert_eq!(checksum, MIGRATOR.iter().next().unwrap().checksum.to_vec());
    assert_eq!(migrate::run(&owner).await.unwrap(), Vec::<i64>::new());

    // Again: nothing changes.
    assert_eq!(migrate::adopt(&owner).await.unwrap(), Adoption { already_adopted: true, ran: vec![] });
    // The runtime role has no rights on sqlx's record here either.
    let err = sqlx::query("SELECT version FROM _sqlx_migrations")
        .execute(test_db.runtime().pool())
        .await
        .unwrap_err();
    assert_eq!(err.as_database_error().unwrap().code().unwrap(), "42501");
    test_db.drop().await;
}

#[tokio::test]
async fn adopt_refuses_a_database_that_is_not_at_alembics_head() {
    for (revision, found) in [(Some("0009"), "0009"), (Some("0012"), "0012"), (None, "base")] {
        let Some(test_db) = TestDatabase::empty().await else { return };
        let owner = test_db.owner();
        build_as_alembic(&owner, revision).await;

        let err = migrate::adopt(&owner).await.unwrap_err();
        assert!(matches!(&err, MigrationError::NotAtAlembicHead { found: at } if at == found), "{err}");
        // Nothing was recorded.
        assert_eq!(migrate::status(&owner).await.unwrap().applied, Vec::<i64>::new());
        test_db.drop().await;
    }
}

#[tokio::test]
async fn adopt_refuses_a_database_alembic_never_built() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let owner = test_db.owner();
    let err = migrate::adopt(&owner).await.unwrap_err();
    assert!(matches!(err, MigrationError::NotBuiltByAlembic), "{err}");
    assert_eq!(migrate::status(&owner).await.unwrap().applied, Vec::<i64>::new());

    // A database this runner built counts as adopted: there is nothing to take over.
    migrate::run(&owner).await.unwrap();
    assert_eq!(migrate::adopt(&owner).await.unwrap(), Adoption { already_adopted: true, ran: vec![] });
    test_db.drop().await;
}

#[tokio::test]
async fn run_refuses_a_database_the_python_backend_built() {
    let Some(test_db) = TestDatabase::empty().await else { return };
    let owner = test_db.owner();
    build_as_alembic(&owner, Some("0009")).await;

    let err = migrate::run(&owner).await.unwrap_err();
    assert!(matches!(&err, MigrationError::BuiltByAlembic { revision } if revision == "0009"), "{err}");
    assert!(err.to_string().contains("heimdall db adopt"));
    assert_eq!(migrate::status(&owner).await.unwrap().applied, Vec::<i64>::new());
    test_db.drop().await;
}

#[tokio::test]
async fn test_databases_are_separate_and_migrated() {
    let (Some(one), Some(two)) = (TestDatabase::migrated().await, TestDatabase::migrated().await) else {
        return;
    };
    assert_ne!(one.name(), two.name());
    sqlx::query("INSERT INTO core.case (id, title) VALUES ('01JA0000000000000000000001', 'one')")
        .execute(one.runtime().pool())
        .await
        .unwrap();
    assert_eq!(case_titles(&one.runtime()).await, ["one"]);
    assert_eq!(case_titles(&two.runtime()).await, Vec::<String>::new());
    assert_eq!(migrate::status(&two.owner()).await.unwrap().pending, Vec::<i64>::new());

    let name = one.name().to_owned();
    one.drop().await;
    let left: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM pg_database WHERE datname = '{name}'"
    )))
    .fetch_one(two.owner().pool())
    .await
    .unwrap();
    assert_eq!(left, 0);
    two.drop().await;
}
