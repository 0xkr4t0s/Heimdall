//! The Anthropic key entered in Settings (ADR-0028): its row of `core.setting`, sealed with
//! `heimdall_core::vault`. Ported from the database half of `heimdall/core/vault.py` (`put`,
//! `clear`, `info`, `get`); the cipher lives in heimdall-core.

use heimdall_core::secret::Secret;
use heimdall_core::vault::{self, StoredInfo, Vault, VaultError};
use heimdall_store::sqlx::{self, PgConnection};
use serde_json::Value;
use time::OffsetDateTime;

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

async fn row(conn: &mut PgConnection, name: &str) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT value AS "value!" FROM core.setting WHERE key = $1"#,
        vault::setting_key(name)
    )
    .fetch_optional(conn)
    .await
}

/// Store `value` sealed under `name`, replacing what was there.
pub async fn put(
    conn: &mut PgConnection,
    vault: &Vault,
    name: &str,
    value: &str,
) -> Result<StoredInfo, KeyError> {
    let now = OffsetDateTime::now_utc();
    let stored = vault.store(name, value, now)?;
    let json = serde_json::to_value(&stored).map_err(|_| VaultError::CannotSeal { name: name.to_owned() })?;
    sqlx::query!(
        "INSERT INTO core.setting (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        vault::setting_key(name),
        json,
    )
    .execute(conn)
    .await?;
    Ok(StoredInfo { hint: stored.hint, updated_at: Some(now), readable: true })
}

/// Remove the stored value; whether there was one.
pub async fn clear(conn: &mut PgConnection, name: &str) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!("DELETE FROM core.setting WHERE key = $1", vault::setting_key(name))
        .execute(conn)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// What Settings may show about a stored key: never the value. Readable means it decrypts now.
pub async fn info(
    conn: &mut PgConnection,
    master: Option<&Secret>,
    name: &str,
) -> Result<Option<StoredInfo>, sqlx::Error> {
    Ok(row(conn, name).await?.map(|value| vault::info(master, name, &value)))
}

/// The stored value, for the provider layer only. `None` when nothing is stored.
pub async fn get(
    conn: &mut PgConnection,
    master: Option<&Secret>,
    name: &str,
) -> Result<Option<Secret>, KeyError> {
    match row(conn, name).await? {
        None => Ok(None),
        Some(value) => Ok(Some(vault::open_row(master, name, &value)?)),
    }
}
