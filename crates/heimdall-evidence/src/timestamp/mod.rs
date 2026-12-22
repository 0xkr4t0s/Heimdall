//! Trusted timestamps (EVD-006, 05 §6): an RFC 3161 authority signs an evidence item's SHA-256 with
//! the time, which shows that the item existed then without relying on this host's clock.
//!
//! The authority is configured (`HEIMDALL_TIMESTAMP__URL`, `__CA_FILE`); without it nothing here runs.
//! Only the hash is sent, through the configured egress route. The reply is checked in full
//! ([`token::check`]) before it is stored, unchanged, as evidence derived from the stamped item.
//!
//! - [`stamp_item`] stamps one live item of a case, whatever it is.
//! - [`sweep`] stamps the capture manifests that have no token yet; the default worker runs it.
//! - [`token`] builds queries and checks replies, stored ones included.

pub mod der;
pub mod token;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_core::AdapterError;
use heimdall_core::config::{Settings, TimestampSettings};
use heimdall_core::evidence::{EvidenceRef, Sha256Hex};
use heimdall_core::timeutil::{py_isoformat, utcnow};
use heimdall_egress::{
    ROUTE_CHECK_TIMEOUT, ResolvedRoute, build_sdk_http_client, ensure_route_up, route_for,
};
use heimdall_store::Database;
use rustls_pki_types::CertificateDer;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::blobstore::FilesystemBlobStore;
use crate::service::{self, EvidenceError, Provenance};
use token::{Timestamp, TokenError};

/// `transform.tool` of a stored token.
pub const TOOL: &str = "rfc3161";
/// Items one [`sweep`] stamps at most: with the default pause it is done within a minute.
pub const SWEEP_LIMIT: i64 = 3;
/// The advisory lock a sweep holds, so that two never run at once ("HETS").
pub const SWEEP_LOCK_KEY: i64 = 0x4845_5453;

const TIMEOUT: Duration = Duration::from_secs(30);
/// A reply is a few KB, with its certificates.
const MAX_REPLY: usize = 256 * 1024;
/// A token's time further from this host's clock than this is worth a warning.
const CLOCK_SKEW: time::Duration = time::Duration::MINUTE;

#[derive(Debug, thiserror::Error)]
pub enum TimestampError {
    /// The configuration, the egress route or the authority's server.
    #[error("{0}")]
    Authority(#[from] AdapterError),
    /// The authority's answer isn't a token for what was asked.
    #[error("{0}")]
    Token(#[from] TokenError),
    #[error(transparent)]
    Evidence(#[from] EvidenceError),
}

impl From<sqlx::Error> for TimestampError {
    fn from(e: sqlx::Error) -> Self {
        EvidenceError::from(e).into()
    }
}

/// The configured authority.
pub struct Authority {
    url: String,
    route: ResolvedRoute,
    client: reqwest::Client,
    roots: Vec<CertificateDer<'static>>,
    interval: Duration,
    nonce: fn() -> u64,
}

/// A reply as it was sent, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamped {
    pub reply: Vec<u8>,
    pub nonce: u64,
    pub timestamp: Timestamp,
}

impl Authority {
    /// The authority in the settings; `None` when no URL is set. A URL without root certificates, or
    /// with an unknown route, is a configuration error.
    pub fn from_settings(settings: &Settings) -> Result<Option<Self>, AdapterError> {
        let TimestampSettings { url, ca_file, route, interval_s } = &settings.timestamp;
        // `.env` files leave a setting empty to say it isn't set.
        let Some(url) = url.as_deref().map(str::trim).filter(|u| !u.is_empty()) else { return Ok(None) };
        // The URL is stored with every token, so it can't carry a password.
        let usable = reqwest::Url::parse(url).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none()
        });
        if !usable {
            return Err(AdapterError::not_configured(
                "HEIMDALL_TIMESTAMP__URL must be an http or https address without a user name",
            ));
        }
        let Some(ca_file) = ca_file.as_deref().filter(|p| !p.as_os_str().is_empty()) else {
            return Err(AdapterError::not_configured(
                "HEIMDALL_TIMESTAMP__CA_FILE is not set: the authority's root certificate (PEM) is needed to check its tokens",
            ));
        };
        let pem = std::fs::read(ca_file).map_err(|e| {
            AdapterError::not_configured(format!("HEIMDALL_TIMESTAMP__CA_FILE can't be read: {e}"))
        })?;
        let roots = token::roots_from_pem(&pem)
            .map_err(|e| AdapterError::not_configured(format!("HEIMDALL_TIMESTAMP__CA_FILE: {e}")))?;
        let route = route_for(settings, route)?;
        // No redirects: the query goes to the configured address or nowhere.
        let client = build_sdk_http_client(&route, TIMEOUT)?;
        let interval = Duration::from_secs(u64::from(*interval_s));
        Ok(Some(Self { url: url.to_owned(), route, client, roots, interval, nonce: rand::random }))
    }

    /// Uses this nonce source, so that a test can replay a recorded reply.
    #[doc(hidden)]
    pub fn with_nonce(mut self, nonce: fn() -> u64) -> Self {
        self.nonce = nonce;
        self
    }

    /// Asks for a token over the hash and checks it. Nothing is sent when the egress route is down.
    pub async fn stamp(&self, sha256: &Sha256Hex) -> Result<Stamped, TimestampError> {
        ensure_route_up(&self.route, ROUTE_CHECK_TIMEOUT).await?;
        let nonce = (self.nonce)();
        // Reading has a timeout per piece; this bounds the whole exchange.
        let reply = tokio::time::timeout(2 * TIMEOUT, self.post(token::query(sha256, nonce)))
            .await
            .map_err(|_| AdapterError::timeout("the timestamp authority took too long"))??;
        let timestamp = token::check(&reply, sha256, Some(nonce), &self.roots)?;
        let skew = utcnow() - timestamp.at;
        if skew.abs() > CLOCK_SKEW {
            tracing::warn!(module = "evidence", skew_s = skew.whole_seconds(), "timestamp.clock_skew");
        }
        Ok(Stamped { reply, nonce, timestamp })
    }

    async fn post(&self, query: Vec<u8>) -> Result<Vec<u8>, AdapterError> {
        let failed = |e: reqwest::Error| {
            if e.is_timeout() {
                AdapterError::timeout("the timestamp authority didn't answer in time")
            } else {
                AdapterError::source_unavailable(format!("timestamp authority: {}", e.without_url()))
            }
        };
        let mut response = self
            .client
            .post(&self.url)
            .header("Content-Type", "application/timestamp-query")
            .header("Accept", "application/timestamp-reply")
            .body(query)
            .send()
            .await
            .map_err(failed)?;
        let status = response.status();
        if status.as_u16() == 429 {
            return Err(AdapterError::rate_limited("the timestamp authority answered 429", None));
        }
        if !status.is_success() {
            return Err(AdapterError::source_unavailable(format!(
                "the timestamp authority answered {status}"
            )));
        }
        let mut reply = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            if reply.len() + chunk.len() > MAX_REPLY {
                return Err(AdapterError::parse_error("the timestamp authority's reply is too large"));
            }
            reply.extend_from_slice(&chunk);
        }
        Ok(reply)
    }

    /// What is recorded about a token beside it (05 §6). `root_pem` is what an offline check needs and
    /// the token doesn't hold.
    fn transform(&self, stamped: &Stamped) -> Map<String, Value> {
        let t = &stamped.timestamp;
        let transform = json!({
            "tool": TOOL,
            "hash": "sha256",
            "timestamp": py_isoformat(t.at),
            "accuracy_us": t.accuracy_us,
            "policy": t.policy,
            "serial": t.serial,
            "nonce": format!("{:x}", stamped.nonce),
            "signer_sha256": t.signer_sha256,
            "root_sha256": hex::encode(Sha256::digest(&t.root)),
            "root_pem": pem(&t.root),
            // The label, never the exit IP (06 §2).
            "egress_route": self.route.label,
        });
        match transform {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }
}

fn pem(certificate: &[u8]) -> String {
    let text = STANDARD.encode(certificate);
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at(rest.len().min(64));
        out.push_str(line);
        out.push('\n');
        rest = tail;
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

/// Stamps a live item of a case and stores the reply as evidence derived from it, audited as any
/// capture. No transaction is open while the authority is asked.
pub async fn stamp_item(
    db: &Database,
    store: &FilesystemBlobStore,
    authority: &Authority,
    sha256: &Sha256Hex,
    case_id: &str,
) -> Result<EvidenceRef, TimestampError> {
    let not_found = || EvidenceError::NotFound(sha256.as_str().to_owned());
    let live =
        |item: Option<service::EvidenceItem>| item.filter(|i| i.deleted_at.is_none()).ok_or_else(not_found);
    let mut conn = db.acquire().await?;
    live(service::get_item(&mut conn, sha256.as_str(), case_id).await?)?;
    drop(conn);

    let stamped = authority.stamp(sha256).await?;

    let mut tx = db.begin().await?;
    // Deleted meanwhile: nothing is added to it.
    let item = live(service::get_item(&mut tx, sha256.as_str(), case_id).await?)?;
    let mut provenance = Provenance::derived("system", sha256.as_str(), authority.transform(&stamped));
    provenance.source_url = Some(authority.url.clone());
    // `original_name` holds 500 characters.
    let name: String = item.original_name.as_deref().unwrap_or(sha256.as_str()).chars().take(496).collect();
    provenance.original_name = Some(format!("{name}.tsr"));
    let reference = service::capture_bytes(&mut tx, store, case_id, stamped.reply, &provenance).await?;
    tx.commit().await.map_err(EvidenceError::from)?;
    tracing::info!(
        module = "evidence",
        sha256 = sha256.as_str(),
        token = reference.sha256.as_str(),
        case_id,
        "timestamp.stored"
    );
    Ok(reference)
}

/// Stamps up to [`SWEEP_LIMIT`] capture manifests that never had a token, oldest first, with the
/// configured pause after each. Returns how many it stamped.
///
/// Does nothing when no authority is configured or another sweep is running. It stops at the first
/// failure: what is left stays unstamped and the next sweep takes it up. A token the operator deleted
/// isn't asked for again.
pub async fn sweep(
    db: &Database,
    store: &FilesystemBlobStore,
    settings: &Settings,
) -> Result<usize, TimestampError> {
    let Some(authority) = Authority::from_settings(settings)? else { return Ok(0) };
    sweep_with(db, store, &authority).await
}

/// [`sweep`] with an authority already made.
pub async fn sweep_with(
    db: &Database,
    store: &FilesystemBlobStore,
    authority: &Authority,
) -> Result<usize, TimestampError> {
    // Held until this transaction ends, which writes nothing.
    let mut lock = db.begin().await?;
    let free = sqlx::query_scalar!(r#"SELECT pg_try_advisory_xact_lock($1) AS "free!""#, SWEEP_LOCK_KEY)
        .fetch_one(&mut *lock)
        .await?;
    if !free {
        return Ok(0);
    }
    let pending = sqlx::query!(
        "SELECT i.sha256, i.case_id FROM evidence.item i \
         WHERE i.origin = 'capture' AND i.adapter IN ('capture_page', 'capture_onion') \
         AND i.original_name = 'capture.json' \
         AND i.deleted_at IS NULL \
         AND NOT EXISTS (SELECT 1 FROM evidence.item t WHERE t.case_id = i.case_id \
         AND t.derived_from_sha256 = i.sha256 AND t.transform->>'tool' = $1) \
         ORDER BY i.captured_at, i.sha256 LIMIT $2",
        TOOL,
        SWEEP_LIMIT,
    )
    .fetch_all(&mut *lock)
    .await?;
    let mut stamped = 0;
    for item in pending {
        let sha256 = item.sha256.parse::<Sha256Hex>().map_err(|_| EvidenceError::NotFound(item.sha256))?;
        match stamp_item(db, store, authority, &sha256, &item.case_id).await {
            Ok(_) => stamped += 1,
            // Deleted since the list was read.
            Err(TimestampError::Evidence(EvidenceError::NotFound(_))) => {}
            Err(e) => return Err(e),
        }
        tokio::time::sleep(authority.interval).await;
    }
    Ok(stamped)
}
