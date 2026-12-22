//! Who may use the MCP server: the switch and the tokens, rows of `core.setting`.
//!
//! - `mcp`: `{"enabled": bool}`. No row means off.
//! - `mcp:token:<id>`: one assistant's token, as its SHA-256. The token itself is shown once, when it
//!   is made, and isn't stored. It is 256 random bits, so a plain hash is enough.
//!
//! An MCP token opens `POST /api/mcp` and nothing else: no other route reads it, and the endpoint
//! doesn't read the operator's session.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use heimdall_core::canonical::sha256_hex;
use heimdall_core::{Secret, new_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

/// What every token starts with, so that a leaked one is recognised.
pub const TOKEN_PREFIX: &str = "hdmcp_";
/// The most tokens there can be at once.
pub const MAX_TOKENS: usize = 20;
/// The longest name of a token. With `mcp:` before it, it is an audit entry's actor.
pub const MAX_NAME: usize = 60;

const SWITCH: &str = "mcp";
const ROW_PREFIX: &str = "mcp:token:";
/// How stale `last_used_at` may be.
const USED_EVERY: Duration = Duration::minutes(1);

/// One assistant's token, without the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Client {
    pub id: String,
    /// What the operator called it. Unique among the tokens there are, whatever the case.
    pub name: String,
    /// Whether it may start and cancel jobs. Without that it only reads.
    pub runs: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// To about a minute.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
}

impl Client {
    /// The actor of its audit entries and of the jobs it starts.
    pub fn actor(&self) -> String {
        format!("{ACTOR_PREFIX}{}", self.name)
    }
}

/// What the actor of every MCP token starts with.
pub const ACTOR_PREFIX: &str = "mcp:";

/// A token's row.
#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    name: String,
    sha256: String,
    runs: bool,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    last_used_at: Option<OffsetDateTime>,
}

impl Stored {
    fn client(self, id: &str) -> Client {
        Client {
            id: id.to_owned(),
            name: self.name,
            runs: self.runs,
            created_at: self.created_at,
            last_used_at: self.last_used_at,
        }
    }
}

/// Why a token isn't made.
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

fn is_on(value: Option<&Value>) -> bool {
    value.and_then(|v| v.get("enabled")).and_then(Value::as_bool).unwrap_or(false)
}

/// Whether the server is on. It is off until the operator turns it on.
pub async fn enabled(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar!(r#"SELECT value AS "value!" FROM core.setting WHERE key = $1"#, SWITCH)
        .fetch_optional(conn)
        .await?;
    Ok(is_on(row.as_ref()))
}

/// Turns the server on or off; whether that changed it.
pub async fn set_enabled(conn: &mut PgConnection, on: bool) -> Result<bool, sqlx::Error> {
    let before = lock(&mut *conn).await?;
    sqlx::query!("UPDATE core.setting SET value = $2 WHERE key = $1", SWITCH, json!({"enabled": on}))
        .execute(conn)
        .await?;
    Ok(before != on)
}

/// Locks the switch's row until the transaction ends, so that two changes don't pass the checks of
/// [`create`] together. Returns whether the server is on.
async fn lock(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar!(
        r#"INSERT INTO core.setting (key, value) VALUES ($1, $2)
           ON CONFLICT (key) DO UPDATE SET value = core.setting.value RETURNING value AS "value!""#,
        SWITCH,
        json!({"enabled": false}),
    )
    .fetch_one(conn)
    .await?;
    Ok(is_on(Some(&row)))
}

async fn rows(conn: &mut PgConnection) -> Result<Vec<(String, Stored)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT key, value AS "value!" FROM core.setting WHERE starts_with(key, $1) ORDER BY key"#,
        ROW_PREFIX
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let id = row.key.strip_prefix(ROW_PREFIX)?.to_owned();
            match serde_json::from_value(row.value) {
                Ok(stored) => Some((id, stored)),
                // A row that can't be read opens nothing.
                Err(error) => {
                    tracing::error!(module = "mcp", client = %id, %error, "mcp.bad_client_row");
                    None
                }
            }
        })
        .collect())
}

/// The tokens, oldest first.
pub async fn clients(conn: &mut PgConnection) -> Result<Vec<Client>, sqlx::Error> {
    Ok(rows(conn).await?.into_iter().map(|(id, stored)| stored.client(&id)).collect())
}

/// Makes a token. The second value is the token, which is nowhere else.
pub async fn create(
    conn: &mut PgConnection,
    name: &str,
    runs: bool,
) -> Result<(Client, Secret), CreateError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(CreateError::Refused(format!("a name has 1 to {MAX_NAME} characters")));
    }
    lock(&mut *conn).await?;
    let there = rows(&mut *conn).await?;
    if there.len() >= MAX_TOKENS {
        return Err(CreateError::Refused(format!("there are {MAX_TOKENS} tokens already; revoke one first")));
    }
    if there.iter().any(|(_, s)| s.name.to_lowercase() == name.to_lowercase()) {
        return Err(CreateError::Refused(format!("there is a token called {name} already")));
    }
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()));
    let id = new_id();
    let stored = Stored {
        name,
        sha256: sha256_hex(token.as_bytes()),
        runs,
        created_at: OffsetDateTime::now_utc(),
        last_used_at: None,
    };
    let value = serde_json::to_value(&stored).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    sqlx::query!("INSERT INTO core.setting (key, value) VALUES ($1, $2)", format!("{ROW_PREFIX}{id}"), value)
        .execute(conn)
        .await?;
    Ok((stored.client(&id), Secret::new(token)))
}

/// Takes a token back, at once. None when there is no such token.
pub async fn revoke(conn: &mut PgConnection, id: &str) -> Result<Option<Client>, sqlx::Error> {
    let row = sqlx::query_scalar!(
        r#"DELETE FROM core.setting WHERE key = $1 RETURNING value AS "value!""#,
        format!("{ROW_PREFIX}{id}")
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|value| {
        serde_json::from_value::<Stored>(value).map_or_else(
            // An unreadable row can still be removed.
            |_| Client {
                id: id.to_owned(),
                name: String::new(),
                runs: false,
                created_at: OffsetDateTime::UNIX_EPOCH,
                last_used_at: None,
            },
            |stored| stored.client(id),
        )
    }))
}

/// Whose token this is, if anyone's.
pub async fn authenticate(conn: &mut PgConnection, token: &str) -> Result<Option<Client>, sqlx::Error> {
    if !token.starts_with(TOKEN_PREFIX) {
        return Ok(None);
    }
    // Hashes are compared, so how long that takes says nothing about the token.
    let sha256 = sha256_hex(token.as_bytes());
    let found = rows(conn).await?.into_iter().find(|(_, stored)| stored.sha256 == sha256);
    Ok(found.map(|(id, stored)| stored.client(&id)))
}

/// Notes that the token was used, at most once a minute. A token revoked meanwhile stays revoked.
pub async fn note_use(conn: &mut PgConnection, client: &Client) -> Result<(), sqlx::Error> {
    let now = OffsetDateTime::now_utc();
    if client.last_used_at.is_some_and(|at| now - at < USED_EVERY) {
        return Ok(());
    }
    let at = now.format(&time::format_description::well_known::Rfc3339).unwrap_or_default();
    sqlx::query!(
        "UPDATE core.setting SET value = jsonb_set(value, '{last_used_at}', to_jsonb($2::text)) WHERE key = $1",
        format!("{ROW_PREFIX}{}", client.id),
        at,
    )
    .execute(conn)
    .await?;
    Ok(())
}
