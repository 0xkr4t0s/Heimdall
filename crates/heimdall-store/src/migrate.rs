//! Migrations: the SQL files in `migrations/` at the repository root, compiled into the binary and
//! run by sqlx (ADR-0045). They replace Alembic.
//!
//! The first file is the baseline, the schema exactly as Alembic left it at its head. A new
//! database gets it from [`run`]. A database the Python backend built already has that schema, so
//! [`adopt`] checks it is at Alembic's head, records the baseline as applied without running it,
//! and runs what came after.
//!
//! Every function here takes the pool of the role that owns the schema ([`Database::owner`]).
//! sqlx keeps its record in `_sqlx_migrations`, in the `public` schema, where the runtime role has
//! no rights.

use heimdall_core::config::DatabaseSettings;
use sqlx::PgConnection;
use sqlx::migrate::Migrator;

use crate::Database;

/// The migrations, in version order.
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

/// The baseline's version: `migrations/0012_baseline.sql` holds Alembic's revisions 0001 to 0012.
pub const BASELINE_VERSION: i64 = 12;

/// Alembic's head, the revision the baseline equals. 0011 was merged after 0012 and follows it.
pub const ALEMBIC_HEAD: &str = "0011";

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error(
        "this database was built by the Python backend (Alembic revision {revision}); \
         take it over with `heimdall db adopt`"
    )]
    BuiltByAlembic { revision: String },
    #[error(
        "there is no core.alembic_version table, so the Python backend did not build this database; \
         use `heimdall db migrate`"
    )]
    NotBuiltByAlembic,
    #[error(
        "the database is at Alembic revision {found}, and only its head, {ALEMBIC_HEAD}, can be adopted; \
         bring it there with the Python backend's `heimdall migrate` first"
    )]
    NotAtAlembicHead { found: String },
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Where a database stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Versions applied, in order.
    pub applied: Vec<i64>,
    /// Versions [`run`] would apply, in order.
    pub pending: Vec<i64>,
    /// The revision in `core.alembic_version` when the Python backend built the database
    /// (`base` when the table is empty).
    pub alembic_revision: Option<String>,
}

/// What [`adopt`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adoption {
    /// The baseline was recorded by an earlier call; this one only ran later migrations.
    pub already_adopted: bool,
    /// Versions this call ran, in order. The baseline is never among them: it is recorded, not run.
    pub ran: Vec<i64>,
}

/// The owner pool for the settings' migration URL.
pub fn owner(settings: &DatabaseSettings) -> Result<Database, sqlx::Error> {
    Database::owner(settings)
}

/// Applies every migration not yet applied and returns the versions it ran.
///
/// A database the Python backend built is refused: its tables exist already, so the baseline
/// can't run there. [`adopt`] takes it over.
pub async fn run(owner: &Database) -> Result<Vec<i64>, MigrationError> {
    let mut conn = owner.acquire().await?;
    let before = applied_versions(&mut conn).await?;
    if !before.contains(&BASELINE_VERSION)
        && let Some(revision) = alembic_revision(&mut conn).await?
    {
        return Err(MigrationError::BuiltByAlembic { revision });
    }
    MIGRATOR.run(&mut *conn).await?;
    newly_applied(&mut conn, &before).await
}

/// Takes over a database the Python backend built: checks it is at Alembic's head, records the
/// baseline as applied without running it, then runs the later migrations. Safe to call again.
///
/// `core.alembic_version` is left in place; nothing reads it after this.
pub async fn adopt(owner: &Database) -> Result<Adoption, MigrationError> {
    let mut conn = owner.acquire().await?;
    let before = applied_versions(&mut conn).await?;
    let already_adopted = before.contains(&BASELINE_VERSION);
    if !already_adopted {
        match alembic_revision(&mut conn).await? {
            None => return Err(MigrationError::NotBuiltByAlembic),
            Some(revision) if revision != ALEMBIC_HEAD => {
                return Err(MigrationError::NotAtAlembicHead { found: revision });
            }
            Some(_) => MIGRATOR.skip(&mut *conn, Some(BASELINE_VERSION)).await?,
        }
    }
    MIGRATOR.run(&mut *conn).await?;
    let mut ran = newly_applied(&mut conn, &before).await?;
    ran.retain(|version| *version != BASELINE_VERSION);
    Ok(Adoption { already_adopted, ran })
}

/// Which migrations are applied and which are pending. Changes nothing.
pub async fn status(owner: &Database) -> Result<Status, MigrationError> {
    let mut conn = owner.acquire().await?;
    let applied = applied_versions(&mut conn).await?;
    let pending = MIGRATOR
        .iter()
        .filter(|migration| !migration.migration_type.is_down_migration())
        .map(|migration| migration.version)
        .filter(|version| !applied.contains(version))
        .collect();
    let alembic_revision = alembic_revision(&mut conn).await?;
    Ok(Status { applied, pending, alembic_revision })
}

async fn newly_applied(conn: &mut PgConnection, before: &[i64]) -> Result<Vec<i64>, MigrationError> {
    let after = applied_versions(conn).await?;
    Ok(after.into_iter().filter(|version| !before.contains(version)).collect())
}

/// The versions sqlx has recorded; none when it has no record here yet.
async fn applied_versions(conn: &mut PgConnection) -> Result<Vec<i64>, sqlx::Error> {
    let recorded =
        sqlx::query_scalar!(r#"SELECT to_regclass('_sqlx_migrations') IS NOT NULL AS "recorded!""#)
            .fetch_one(&mut *conn)
            .await?;
    if !recorded {
        return Ok(Vec::new());
    }
    sqlx::query_scalar!("SELECT version FROM _sqlx_migrations WHERE success ORDER BY version")
        .fetch_all(&mut *conn)
        .await
}

/// The revision Alembic recorded, `None` when Alembic never touched this database. The two
/// queries aren't checked at build time: the table is not part of the schema the migrations build.
async fn alembic_revision(conn: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    let built: bool = sqlx::query_scalar("SELECT to_regclass('core.alembic_version') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    if !built {
        return Ok(None);
    }
    let revisions: Vec<String> =
        sqlx::query_scalar("SELECT version_num FROM core.alembic_version ORDER BY version_num")
            .fetch_all(&mut *conn)
            .await?;
    Ok(Some(if revisions.is_empty() { "base".to_owned() } else { revisions.join(", ") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_baseline_is_the_first_migration() {
        let versions: Vec<i64> = MIGRATOR.iter().map(|migration| migration.version).collect();
        assert_eq!(versions.first(), Some(&BASELINE_VERSION));
        assert!(versions.is_sorted());
        let baseline = MIGRATOR.iter().next().unwrap();
        assert_eq!(baseline.description, "baseline");
        // One transaction: a baseline that fails halfway leaves nothing behind.
        assert!(!baseline.no_tx);
    }

    #[test]
    fn later_migrations_take_the_reserved_numbers() {
        // 0013 to 0020 are reserved by the feature cards and 0021 by card R18 (docs/09).
        assert!(MIGRATOR.iter().skip(1).all(|migration| migration.version >= 13));
    }

    #[test]
    fn errors_tell_the_operator_what_to_run() {
        let built = MigrationError::BuiltByAlembic { revision: "0011".to_owned() }.to_string();
        assert!(built.contains("heimdall db adopt") && built.contains("0011"), "{built}");
        let behind = MigrationError::NotAtAlembicHead { found: "0009".to_owned() }.to_string();
        assert!(behind.contains("0009") && behind.contains(ALEMBIC_HEAD), "{behind}");
        assert!(MigrationError::NotBuiltByAlembic.to_string().contains("heimdall db migrate"));
    }
}
