//! `core.helper`: the one paired helper.

use heimdall_helper_protocol::HelperInfo;
use heimdall_store::audit::{self, AuditError, Entry};
use sqlx::PgConnection;
use time::OffsetDateTime;

/// The paired helper.
#[derive(Debug, Clone)]
pub struct Paired {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub version: String,
    pub helper_key: String,
    pub own_keys_sealed: String,
    pub paired_at: OffsetDateTime,
    pub last_connected_at: Option<OffsetDateTime>,
}

pub async fn current(conn: &mut PgConnection) -> Result<Option<Paired>, sqlx::Error> {
    sqlx::query_as!(
        Paired,
        "SELECT id, name, platform, version, helper_key, own_keys_sealed, paired_at, last_connected_at
         FROM core.helper"
    )
    .fetch_optional(conn)
    .await
}

/// Text a helper sent about itself, fit to store and show: one line of at most `max` characters.
pub fn plain(text: &str, max: usize) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).take(max).collect();
    if text.trim().is_empty() { "unknown".to_owned() } else { text.trim().to_owned() }
}

/// Keeps a new pairing. The table holds one helper, so a second one is a unique violation.
pub async fn insert(
    conn: &mut PgConnection,
    id: &str,
    info: &HelperInfo,
    helper_key: &str,
    own_keys_sealed: &str,
) -> Result<(), AuditError> {
    let name = plain(&info.name, 80);
    sqlx::query!(
        "INSERT INTO core.helper (id, name, platform, version, helper_key, own_keys_sealed)
         VALUES ($1, $2, $3, $4, $5, $6)",
        id,
        name,
        plain(&info.platform, 80),
        plain(&info.version, 40),
        helper_key,
        own_keys_sealed,
    )
    .execute(&mut *conn)
    .await?;
    audit::append(conn, Entry::new("operator", "helper.paired").subject("helper", id).detail("name", name))
        .await?;
    Ok(())
}

/// Notes that the helper connected. False when it isn't paired any more.
pub async fn connected(conn: &mut PgConnection, id: &str, info: &HelperInfo) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE core.helper SET last_connected_at = now(), platform = $2, version = $3 WHERE id = $1",
        id,
        plain(&info.platform, 80),
        plain(&info.version, 40),
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Forgets the paired helper, or only `id` when one is given. Returns the id it had.
pub async fn delete(
    conn: &mut PgConnection,
    id: Option<&str>,
    by: &str,
) -> Result<Option<String>, AuditError> {
    let gone =
        sqlx::query_scalar!("DELETE FROM core.helper WHERE $1::text IS NULL OR id = $1 RETURNING id", id)
            .fetch_optional(&mut *conn)
            .await?;
    if let Some(id) = &gone {
        audit::append(
            conn,
            Entry::new("operator", "helper.disconnected").subject("helper", id).detail("from", by),
        )
        .await?;
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn what_a_helper_says_about_itself_is_one_short_line() {
        assert_eq!(plain(" Studio\n\u{1b}[31m Mac ", 80), "Studio[31m Mac");
        assert_eq!(plain("\n\t ", 80), "unknown");
        assert_eq!(plain("ééééé", 3), "ééé");
    }
}
