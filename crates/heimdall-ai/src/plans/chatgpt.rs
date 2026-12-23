//! Sign in with ChatGPT, as OpenAI documents it for open-source and locally hosted apps: OAuth with
//! PKCE as a public client, the first sign-in registering this deployment and later ones reusing the
//! client id it was given.
//!
//! The browser comes back to `http://127.0.0.1:<port>`, the only address OpenAI sends it to. That is
//! Heimdall itself when it runs on the operator's computer; otherwise the page doesn't load and the
//! operator pastes its address into Settings. Either way [`receive`] checks it against the sign-in the
//! operator started and seals the code away, and the worker exchanges it ([`complete`]).
//!
//! Refresh tokens can be used once. [`fresh_token`] renews under a lock and stores the new pair before
//! anything else happens, so two runs can't spend the same one.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use heimdall_core::secret::Secret;
use heimdall_core::vault::Vault;
use heimdall_store::Database;
use heimdall_store::sqlx::{self, PgConnection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use url::form_urlencoded::Serializer;

use crate::keys::{self, KeyError};
use crate::types::AiError;

/// The names the session and a sign-in under way are sealed under.
pub const SESSION: &str = "chatgpt_session";
const PENDING: &str = "chatgpt_sign_in";
pub const CALLBACK_PATH: &str = "/api/ai/plans/chatgpt/callback";

const ISSUER: &str = "https://auth.openai.com";
const AUTH_URL: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
/// Registers the app the first time it signs in; never kept as the client id.
const FIRST_CLIENT: &str = "dynamic_agent_client";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// How long a sign-in may take.
const PENDING_SECONDS: i64 = 15 * 60;
/// Renew a token that has less than this left.
const RENEW_SECONDS: i64 = 5 * 60;
/// Clock difference allowed when the ID token is read.
const LEEWAY: i64 = 60;
/// "AIGP": one refresh at a time.
const LOCK_KEY: i64 = 0x4149_4750;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// Unix seconds.
    pub expires_at: i64,
}

/// This deployment's registration with OpenAI, and its tokens while signed in. Signing out keeps the
/// registration, which the next sign-in to the same account uses.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Names this deployment to OpenAI, which takes only URNs: `urn:uuid:<version 4 UUID>`.
    pub host_id: String,
    pub client_id: Option<String>,
    /// OpenAI's id for the account, and its address to show.
    pub account: Option<String>,
    pub email: Option<String>,
    pub tokens: Option<Tokens>,
    /// Last, so that the hint the vault keeps of a value's end says nothing about it.
    version: u32,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("signed_in", &self.tokens.is_some()).finish_non_exhaustive()
    }
}

impl Session {
    fn new() -> Self {
        Self { host_id: new_host_id(), client_id: None, account: None, email: None, tokens: None, version: 1 }
    }
}

/// A sign-in that was started and not finished.
#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    state: String,
    nonce: String,
    verifier: String,
    redirect_uri: String,
    /// The client id asked with, `None` for a first sign-in.
    client_id: Option<String>,
    started_at: i64,
    /// What the browser brought back.
    code: Option<String>,
    issued_client_id: Option<String>,
    version: u32,
}

/// Why an address the browser came back with isn't taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallbackError {
    #[error("no ChatGPT sign-in is waiting, or it took longer than 15 minutes; start it again in Settings")]
    NotWaiting,
    #[error("this isn't the answer to the sign-in that was started; start it again in Settings")]
    NotOurs,
    #[error("ChatGPT access wasn't granted")]
    Denied,
    #[error("ChatGPT didn't complete the sign-in; start it again in Settings")]
    Failed,
}

#[derive(Debug, thiserror::Error)]
pub enum ReceiveError {
    #[error(transparent)]
    Callback(#[from] CallbackError),
    #[error(transparent)]
    Key(#[from] KeyError),
}

impl From<sqlx::Error> for ReceiveError {
    fn from(e: sqlx::Error) -> Self {
        Self::Key(e.into())
    }
}

fn random(bytes: usize) -> String {
    let bytes: Vec<u8> = (0..bytes).map(|_| rand::random::<u8>()).collect();
    B64URL.encode(bytes)
}

/// OpenAI refuses the sign-in when the id has another form.
const HOST_ID_PREFIX: &str = "urn:uuid:";

fn new_host_id() -> String {
    let mut bytes: [u8; 16] = rand::random();
    // Version 4, variant 1 (RFC 9562 §5.4).
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{HOST_ID_PREFIX}{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

async fn read<T: serde::de::DeserializeOwned>(
    conn: &mut PgConnection,
    master: Option<&Secret>,
    name: &str,
) -> Result<Option<T>, KeyError> {
    let Some(text) = keys::get(conn, master, name).await? else { return Ok(None) };
    let damaged = || heimdall_core::vault::VaultError::Damaged { name: name.to_owned() };
    Ok(Some(serde_json::from_str(text.expose()).map_err(|_| damaged())?))
}

async fn write<T: Serialize>(
    conn: &mut PgConnection,
    vault: &Vault,
    name: &str,
    value: &T,
) -> Result<(), KeyError> {
    let text = serde_json::to_string(value)
        .map_err(|_| heimdall_core::vault::VaultError::CannotSeal { name: name.to_owned() })?;
    keys::put(conn, vault, name, &text).await?;
    Ok(())
}

pub async fn session(conn: &mut PgConnection, master: Option<&Secret>) -> Result<Option<Session>, KeyError> {
    read(conn, master, SESSION).await
}

/// True while the browser is away at OpenAI.
pub async fn waiting(conn: &mut PgConnection, master: Option<&Secret>) -> Result<bool, sqlx::Error> {
    match read::<Pending>(conn, master, PENDING).await {
        Ok(pending) => {
            Ok(pending.is_some_and(|p| p.code.is_none() && now() - p.started_at < PENDING_SECONDS))
        }
        Err(KeyError::Vault(_)) => Ok(false),
        Err(KeyError::Database(e)) => Err(e),
    }
}

/// Start a sign-in, replacing one under way: the address to open in the operator's browser.
pub async fn begin(conn: &mut PgConnection, master: Option<&Secret>, port: u16) -> Result<String, KeyError> {
    let vault = Vault::new(master)?;
    let session = match session(conn, master).await {
        // Made by a version whose ids OpenAI refused, so nothing is registered under it.
        Ok(Some(mut session))
            if session.client_id.is_none() && !session.host_id.starts_with(HOST_ID_PREFIX) =>
        {
            session.host_id = new_host_id();
            write(conn, &vault, SESSION, &session).await?;
            session
        }
        Ok(Some(session)) => session,
        // One sealed under another HEIMDALL_SECRETS_KEY is of no use any more.
        Ok(None) | Err(KeyError::Vault(_)) => {
            let new = Session::new();
            write(conn, &vault, SESSION, &new).await?;
            new
        }
        Err(e) => return Err(e),
    };
    let pending = Pending {
        state: random(32),
        nonce: random(32),
        verifier: random(48),
        redirect_uri: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
        client_id: session.client_id.clone(),
        started_at: now(),
        code: None,
        issued_client_id: None,
        version: 1,
    };
    write(conn, &vault, PENDING, &pending).await?;
    let mut query = Serializer::new(String::new());
    query
        .append_pair("response_type", "code")
        .append_pair("client_id", pending.client_id.as_deref().unwrap_or(FIRST_CLIENT))
        .append_pair("redirect_uri", &pending.redirect_uri)
        .append_pair("scope", SCOPES)
        .append_pair("resource", RESOURCE)
        .append_pair("state", &pending.state)
        .append_pair("nonce", &pending.nonce)
        .append_pair("code_challenge", &B64URL.encode(Sha256::digest(pending.verifier.as_bytes())))
        .append_pair("code_challenge_method", "S256")
        .append_pair("ext_agent_host_id", &session.host_id);
    match (&pending.client_id, &session.email) {
        (None, _) => query.append_pair("agent_name_hint", "Heimdall"),
        (Some(_), Some(email)) => query.append_pair("login_hint", email),
        (Some(_), None) => &mut query,
    };
    Ok(format!("{AUTH_URL}/api/accounts/authorize?{}", query.finish()))
}

/// Take what the browser came back with (`query` is the address's query string) and keep its code for
/// [`complete`]. Only the answer to the sign-in under way is taken, and only once.
pub async fn receive(
    conn: &mut PgConnection,
    master: Option<&Secret>,
    query: &str,
) -> Result<(), ReceiveError> {
    let field = |name: &str| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
            .filter(|v| !v.is_empty() && v.len() <= 4096)
    };
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *conn).await?;
    let mut pending = match read::<Pending>(conn, master, PENDING).await {
        Ok(Some(p)) if p.code.is_none() && now() - p.started_at < PENDING_SECONDS => p,
        Ok(_) | Err(KeyError::Vault(_)) => return Err(CallbackError::NotWaiting.into()),
        Err(e) => return Err(e.into()),
    };
    // Compared by hash, so the time it takes says nothing about how much of it was right.
    let digest = |s: &str| Sha256::digest(s.as_bytes());
    if field("state").is_none_or(|s| digest(&s) != digest(&pending.state)) {
        return Err(CallbackError::NotOurs.into());
    }
    if let Some(error) = field("error") {
        let denied = error == "access_denied";
        return Err(if denied { CallbackError::Denied } else { CallbackError::Failed }.into());
    }
    pending.code = Some(field("code").ok_or(CallbackError::Failed)?);
    pending.issued_client_id = field("client_id").filter(|id| id != FIRST_CLIENT);
    if pending.client_id.is_none() && pending.issued_client_id.is_none() {
        return Err(CallbackError::Failed.into());
    }
    let vault = Vault::new(master).map_err(KeyError::from)?;
    write(conn, &vault, PENDING, &pending).await?;
    Ok(())
}

/// Forget a sign-in under way.
pub async fn abandon(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    keys::clear(conn, PENDING).await.map(|_| ())
}

// --- the worker's side ----------------------------------------------------------------------------

/// OpenAI's sign-in server, reached through the AI egress route.
#[derive(Debug, Clone)]
pub struct AuthServer {
    client: reqwest::Client,
    base: String,
}

/// Why a token request failed.
enum TokenError {
    /// The code or refresh token is used up, expired or revoked: only a new sign-in helps.
    Ended,
    Other(AiError),
}

fn stored(e: KeyError) -> AiError {
    match e {
        KeyError::Vault(e) => AiError::not_configured(e.to_string()),
        KeyError::Database(e) => database(e),
    }
}

fn database(e: sqlx::Error) -> AiError {
    tracing::error!(module = "ai", error = %e, "ai.plan_session_failed");
    AiError::source_unavailable("the ChatGPT sign-in can't be read from the database")
}

fn sign_in_again() -> AiError {
    AiError::not_configured("ChatGPT isn't signed in, or its access ended; sign in again in Settings")
}

fn unreadable() -> AiError {
    AiError::parse_error("ChatGPT's sign-in server gave an answer that can't be read")
}

fn unreachable(e: &reqwest::Error) -> AiError {
    if e.is_timeout() {
        AiError::timeout("ChatGPT's sign-in server timed out")
    } else {
        AiError::source_unavailable("ChatGPT's sign-in server can't be reached")
    }
}

impl AuthServer {
    pub fn new(client: reqwest::Client) -> Self {
        Self { client, base: AUTH_URL.to_owned() }
    }

    /// Talk to another server (tests).
    #[must_use]
    pub fn with_base_url(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    async fn form(&self, url: &str, fields: &[(&str, &str)]) -> Result<(u16, Value), AiError> {
        let body = Serializer::new(String::new()).extend_pairs(fields).finish();
        let response = self
            .client
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "application/json")
            .header("user-agent", super::provider::USER_AGENT)
            .body(body)
            .send()
            .await
            .map_err(|e| unreachable(&e))?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.map_err(|e| unreachable(&e))?;
        Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
    }

    async fn get(&self, url: &str) -> Result<Value, AiError> {
        let request = self.client.get(url).header("user-agent", super::provider::USER_AGENT);
        let response = request.send().await.map_err(|e| unreachable(&e))?;
        if !response.status().is_success() {
            return Err(AiError::source_unavailable("ChatGPT's sign-in server can't be reached"));
        }
        let bytes = response.bytes().await.map_err(|e| unreachable(&e))?;
        serde_json::from_slice(&bytes).map_err(|_| unreadable())
    }

    async fn token(&self, fields: &[(&str, &str)]) -> Result<Value, TokenError> {
        let url = format!("{}/api/accounts/oauth/token", self.base);
        let (status, body) = self.form(&url, fields).await.map_err(TokenError::Other)?;
        if status == 200 {
            return Ok(body);
        }
        let code = body["error"].as_str().or_else(|| body["error"]["code"].as_str()).unwrap_or("");
        Err(match code {
            "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused" => TokenError::Ended,
            _ if status >= 500 || status == 429 => TokenError::Other(AiError::source_unavailable(format!(
                "ChatGPT's sign-in server answered {status}"
            ))),
            _ => TokenError::Other(AiError::not_configured(format!(
                "ChatGPT's sign-in server refused the request ({status})"
            ))),
        })
    }
}

fn tokens(body: &Value, old_refresh: Option<&str>) -> Result<Tokens, AiError> {
    let text = |name: &str| body[name].as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    Ok(Tokens {
        access: text("access_token").ok_or_else(unreadable)?,
        refresh: text("refresh_token").or(old_refresh.map(str::to_owned)).ok_or_else(unreadable)?,
        expires_at: now() + body["expires_in"].as_i64().unwrap_or(3600),
    })
}

/// Exchange the code [`receive`] kept and store the session. The code is spent whatever comes of it.
pub async fn complete(db: &Database, master: Option<&Secret>, server: &AuthServer) -> Result<(), AiError> {
    let vault = Vault::new(master).map_err(|e| AiError::not_configured(e.to_string()))?;
    let (pending, kept) = {
        let mut tx = db.begin().await.map_err(database)?;
        let pending = read::<Pending>(&mut tx, master, PENDING).await.map_err(stored)?;
        let kept = session(&mut tx, master).await.map_err(stored)?;
        abandon(&mut tx).await.map_err(database)?;
        tx.commit().await.map_err(database)?;
        (pending, kept)
    };
    let (Some(pending), Some(mut session)) = (pending, kept) else { return Err(sign_in_again()) };
    let Some(code) = pending.code else { return Err(sign_in_again()) };
    let client_id = pending.issued_client_id.or(pending.client_id).ok_or_else(sign_in_again)?;
    let body = server
        .token(&[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", &code),
            ("code_verifier", &pending.verifier),
            ("redirect_uri", &pending.redirect_uri),
            ("resource", RESOURCE),
        ])
        .await
        .map_err(|e| match e {
            TokenError::Ended => AiError::not_configured("the ChatGPT sign-in expired; start it again"),
            TokenError::Other(e) => e,
        })?;
    let discovery = server.get(&format!("{}/.well-known/openid-configuration", server.base)).await?;
    let jwks = server.get(discovery["jwks_uri"].as_str().ok_or_else(unreadable)?).await?;
    let id_token = body["id_token"].as_str().ok_or_else(unreadable)?;
    let who = identity(id_token, &jwks, &client_id, &pending.nonce, now())
        .ok_or_else(|| AiError::not_configured("ChatGPT's proof of who signed in doesn't check out"))?;
    session.client_id = Some(client_id);
    session.account = Some(who.account);
    session.email = who.email;
    let granted = body["scope"].as_str().unwrap_or(SCOPES);
    let allowed = granted.split_whitespace().any(|s| s == PLAN_SCOPE);
    session.tokens = if allowed { Some(tokens(&body, None)?) } else { None };
    let mut tx = db.begin().await.map_err(database)?;
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *tx).await.map_err(database)?;
    write(&mut tx, &vault, SESSION, &session).await.map_err(stored)?;
    tx.commit().await.map_err(database)?;
    if !allowed {
        return Err(AiError::not_configured(
            "you signed in without allowing Heimdall to use your ChatGPT plan; sign in again and allow it",
        ));
    }
    Ok(())
}

/// A token that will last the call. `rejected` is one the API has just refused: it is renewed even when
/// it hasn't expired, unless another run has already done so.
pub async fn fresh_token(
    db: &Database,
    master: Option<&Secret>,
    server: &AuthServer,
    rejected: Option<&str>,
) -> Result<Secret, AiError> {
    let good = |t: &Tokens| t.expires_at - now() > RENEW_SECONDS && rejected != Some(t.access.as_str());
    {
        let mut conn = db.acquire().await.map_err(database)?;
        let session = session(&mut conn, master).await.map_err(stored)?;
        let tokens = session.and_then(|s| s.tokens).ok_or_else(sign_in_again)?;
        if good(&tokens) {
            return Ok(Secret::new(tokens.access));
        }
    }
    let vault = Vault::new(master).map_err(|e| AiError::not_configured(e.to_string()))?;
    let mut tx = db.begin().await.map_err(database)?;
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *tx).await.map_err(database)?;
    let mut session = session(&mut tx, master).await.map_err(stored)?.ok_or_else(sign_in_again)?;
    let (Some(old), Some(client_id)) = (session.tokens.clone(), session.client_id.clone()) else {
        return Err(sign_in_again());
    };
    if good(&old) {
        return Ok(Secret::new(old.access));
    }
    let answer = server
        .token(&[
            ("grant_type", "refresh_token"),
            ("client_id", &client_id),
            ("refresh_token", &old.refresh),
            ("resource", RESOURCE),
        ])
        .await;
    let ended = match answer {
        Ok(body) => {
            session.tokens = Some(tokens(&body, Some(&old.refresh))?);
            false
        }
        Err(TokenError::Ended) => {
            session.tokens = None;
            true
        }
        // The tokens may well be good: a server that is down ends no session.
        Err(TokenError::Other(e)) => return Err(e),
    };
    write(&mut tx, &vault, SESSION, &session).await.map_err(stored)?;
    tx.commit().await.map_err(database)?;
    match session.tokens {
        Some(tokens) if !ended => Ok(Secret::new(tokens.access)),
        _ => Err(sign_in_again()),
    }
}

/// Give the tokens back to OpenAI: whether it confirmed that. The local ones are for the caller to drop
/// ([`forget`]), confirmed or not.
pub async fn revoke(db: &Database, master: Option<&Secret>, server: &AuthServer) -> Result<bool, AiError> {
    let session = {
        let mut conn = db.acquire().await.map_err(database)?;
        session(&mut conn, master).await.map_err(stored)?
    };
    let Some(Session { client_id: Some(client_id), tokens: Some(tokens), .. }) = session else {
        return Ok(true);
    };
    let discovery = server.get(&format!("{}/.well-known/openid-configuration", server.base)).await?;
    let url = discovery["revocation_endpoint"].as_str().ok_or_else(unreadable)?;
    let fields =
        [("token", tokens.refresh.as_str()), ("token_type_hint", "refresh_token"), ("client_id", &client_id)];
    Ok(server.form(url, &fields).await?.0 == 200)
}

/// Drop the tokens, and with `registration` everything else, so that another account can sign in.
pub async fn forget(
    conn: &mut PgConnection,
    master: Option<&Secret>,
    registration: bool,
) -> Result<bool, KeyError> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *conn).await?;
    abandon(conn).await?;
    let mut session = match session(conn, master).await {
        Ok(Some(session)) if !registration => session,
        Ok(Some(_)) | Err(KeyError::Vault(_)) => return Ok(keys::clear(conn, SESSION).await?),
        Ok(None) => return Ok(false),
        Err(e) => return Err(e),
    };
    if session.tokens.take().is_none() {
        return Ok(false);
    }
    write(conn, &Vault::new(master)?, SESSION, &session).await?;
    Ok(true)
}

// --- the ID token ---------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct Identity {
    account: String,
    email: Option<String>,
}

/// Who an ID token says signed in, once its signature, issuer, audience, expiry and nonce check out.
fn identity(token: &str, jwks: &Value, client_id: &str, nonce: &str, now: i64) -> Option<Identity> {
    let (signed, signature) = token.rsplit_once('.')?;
    let (header, claims) = signed.split_once('.')?;
    let part = |text: &str| serde_json::from_slice::<Value>(&B64URL.decode(text).ok()?).ok();
    let (header, claims) = (part(header)?, part(claims)?);
    if header["alg"] != "RS256" {
        return None;
    }
    let signature = B64URL.decode(signature).ok()?;
    let keys = jwks["keys"].as_array()?;
    let verified = keys.iter().filter(|k| k["kty"] == "RSA" && k["kid"] == header["kid"]).any(|key| {
        let number = |name: &str| B64URL.decode(key[name].as_str()?).ok();
        let (Some(n), Some(e)) = (number("n"), number("e")) else { return false };
        webpki::aws_lc_rs::RSA_PKCS1_2048_8192_SHA256
            .verify_signature(&rsa_public_key(&n, &e), signed.as_bytes(), &signature)
            .is_ok()
    });
    let audience = match &claims["aud"] {
        Value::Array(all) => all.iter().any(|a| a == client_id),
        one => one == client_id,
    };
    let issuer = claims["iss"].as_str()?.trim_end_matches('/') == ISSUER;
    let current = claims["exp"].as_i64()? + LEEWAY > now;
    if !(verified && audience && issuer && current && claims["nonce"] == nonce) {
        return None;
    }
    Some(Identity {
        account: claims["sub"].as_str().filter(|s| !s.is_empty())?.to_owned(),
        email: claims["email"].as_str().map(str::to_owned),
    })
}

/// `RSAPublicKey` in DER, which the verifier takes: a sequence of two positive integers.
fn rsa_public_key(n: &[u8], e: &[u8]) -> Vec<u8> {
    fn tagged(tag: u8, content: &[u8]) -> Vec<u8> {
        let len = content.len();
        let mut out = vec![tag];
        if len < 128 {
            out.push(len as u8);
        } else {
            let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
            out.push(0x80 | bytes.len() as u8);
            out.extend(bytes);
        }
        out.extend_from_slice(content);
        out
    }
    let integer = |bytes: &[u8]| {
        let mut content: Vec<u8> = bytes.iter().copied().skip_while(|b| *b == 0).collect();
        if content.first().is_none_or(|b| b & 0x80 != 0) {
            content.insert(0, 0);
        }
        tagged(2, &content)
    };
    tagged(0x30, &[integer(n), integer(e)].concat())
}
