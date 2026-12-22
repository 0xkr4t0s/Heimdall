#![allow(clippy::unwrap_used)]
//! EVD-006: RFC 3161 queries, the check of replies, and tokens stored as derived evidence. The replies
//! were made by OpenSSL (`fixtures/timestamp/make.sh`), so its reading of the RFC is the reference.

use std::path::PathBuf;

use heimdall_core::config::{EgressRoute, Settings};
use heimdall_core::evidence::Sha256Hex;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{self, EvidenceError, EvidenceItem, Provenance};
use heimdall_evidence::timestamp::token::{self, TokenError};
use heimdall_evidence::timestamp::{
    Authority, SWEEP_LIMIT, SWEEP_LOCK_KEY, TimestampError, stamp_item, sweep, sweep_with,
};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use rustls_pki_types::CertificateDer;
use sha2::{Digest, Sha256};
use wiremock::matchers::{body_bytes, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("fixtures/timestamp/", $name)).as_slice()
    };
}

const MANIFEST: &[u8] = fixture!("manifest.json");
const REPLIES: [(&[u8], &[u8]); 3] = [
    (fixture!("rsa.tsq"), fixture!("rsa.tsr")),
    (fixture!("ec.tsq"), fixture!("ec.tsr")),
    (fixture!("sha1.tsq"), fixture!("sha1.tsr")),
];

fn hash(data: &[u8]) -> Sha256Hex {
    hex::encode(Sha256::digest(data)).parse().unwrap()
}

fn roots(pem: &[u8]) -> Vec<CertificateDer<'static>> {
    token::roots_from_pem(pem).unwrap()
}

/// The nonce of a query OpenSSL wrote: its last integer, before the closing `certReq TRUE`.
fn nonce(query: &[u8]) -> u64 {
    let end = query.len() - 3;
    let start = query[..end].windows(34).position(|w| w[..2] == [4, 32]).unwrap() + 34;
    assert_eq!(query[start], 2);
    query[start + 2..end].iter().fold(0, |n, b| (n << 8) | u64::from(*b))
}

fn rsa_nonce() -> u64 {
    nonce(REPLIES[0].0)
}

// ---------- queries and replies ----------

#[test]
fn evd006_the_query_is_the_one_openssl_writes() {
    for (query, _) in REPLIES {
        assert_eq!(token::query(&hash(MANIFEST), nonce(query)), query);
    }
}

#[test]
fn evd006_replies_from_openssl_are_accepted() {
    let root = roots(fixture!("root.pem"));
    let mut serials = Vec::new();
    for (query, reply) in REPLIES {
        let t = token::check(reply, &hash(MANIFEST), Some(nonce(query)), &root).unwrap();
        assert_eq!(t.policy, "1.3.6.1.4.1.55555.1");
        assert_eq!(t.accuracy_us, Some(1_500_000));
        assert_eq!(t.root, root[0]);
        assert!(t.at.year() >= 2026);
        // A stored token is checked again without its nonce, also beside other roots.
        let several = [roots(fixture!("other.pem")), root.clone()].concat();
        assert_eq!(token::check(reply, &hash(MANIFEST), None, &several).unwrap(), t);
        serials.push(t.serial);
    }
    assert_eq!(serials, ["02", "03", "04"]);
}

#[test]
fn evd006_a_token_for_something_else_is_refused() {
    let root = roots(fixture!("root.pem"));
    let (query, reply) = REPLIES[0];
    let other_hash = token::check(reply, &hash(b"other"), Some(nonce(query)), &root);
    assert_eq!(other_hash, Err(TokenError::Invalid("it is for another hash")));
    // A replay: a genuine token for the same hash from an earlier query.
    let replayed = token::check(REPLIES[1].1, &hash(MANIFEST), Some(nonce(query)), &root);
    assert_eq!(replayed, Err(TokenError::Invalid("it answers another query (the nonce differs)")));
}

#[test]
fn evd006_an_untrusted_signer_is_refused() {
    for (_, reply) in REPLIES {
        let other = token::check(reply, &hash(MANIFEST), None, &roots(fixture!("other.pem")));
        assert!(matches!(other, Err(TokenError::Untrusted(_))), "{other:?}");
        assert!(matches!(token::check(reply, &hash(MANIFEST), None, &[]), Err(TokenError::Untrusted(_))));
    }
    // Below the right root and validly signed, but with a certificate for signing code.
    let wrong_use = token::check(fixture!("no_eku.tsr"), &hash(MANIFEST), None, &roots(fixture!("root.pem")));
    let Err(TokenError::Untrusted(why)) = wrong_use else { panic!("{wrong_use:?}") };
    assert!(why.contains("time stamping only"), "{why}");
}

#[test]
fn evd006_a_refusal_gives_the_authoritys_reason() {
    let refused = token::check(fixture!("rejected.tsr"), &hash(MANIFEST), None, &roots(fixture!("root.pem")));
    let reason = "status 2: Message digest algorithm is not supported.";
    assert_eq!(refused, Err(TokenError::Refused(reason.to_owned())));
}

/// Where `part` stands in `whole`.
fn find(whole: &[u8], part: &[u8]) -> usize {
    whole.windows(part.len()).position(|w| w == part).unwrap()
}

#[test]
fn evd006_no_changed_byte_goes_unnoticed_where_it_counts() {
    let root = roots(fixture!("root.pem"));
    for (_, reply) in REPLIES {
        let genuine = token::check(reply, &hash(MANIFEST), None, &root).unwrap();
        // The time, moved back a year.
        let year = genuine.at.year();
        let mut backdated = reply.to_vec();
        let at = find(reply, format!("\x18\x13{year}").as_bytes());
        backdated[at + 2..at + 6].copy_from_slice((year - 1).to_string().as_bytes());
        assert_eq!(
            token::check(&backdated, &hash(MANIFEST), None, &root),
            Err(TokenError::Invalid("its content was changed after signing"))
        );
        // Any single byte: refused, or it says the same (the unsigned parts: the CMS version numbers,
        // the signer's name, certificates the path doesn't need).
        for i in 0..reply.len() {
            let mut changed = reply.to_vec();
            changed[i] ^= 0x01;
            if let Ok(t) = token::check(&changed, &hash(MANIFEST), None, &root) {
                assert_eq!(t, genuine, "byte {i}");
            }
        }
        for len in 0..reply.len() {
            assert!(token::check(&reply[..len], &hash(MANIFEST), None, &root).is_err());
        }
    }
}

#[test]
fn evd006_root_files_are_read_or_refused() {
    let both = [fixture!("root.pem"), fixture!("other.pem")].concat();
    assert_eq!(roots(&both).len(), 2);
    for bad in ["", "not a certificate", "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"] {
        assert!(token::roots_from_pem(bad.as_bytes()).is_err(), "{bad:?}");
    }
}

// ---------- the authority ----------

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/timestamp").join(name)
}

fn settings(url: &str) -> Settings {
    let mut settings = Settings::default();
    settings.timestamp.url = Some(url.to_owned());
    settings.timestamp.ca_file = Some(fixture_path("root.pem"));
    settings.timestamp.route = "direct".to_owned();
    settings.timestamp.interval_s = 0;
    settings
}

/// An authority that answers the recorded query, `times` times.
async fn authority(times: u64) -> (MockServer, Authority) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/tsr"))
        .and(header("content-type", "application/timestamp-query"))
        .and(body_bytes(REPLIES[0].0))
        .respond_with(ResponseTemplate::new(200).set_body_raw(REPLIES[0].1, "application/timestamp-reply"))
        .expect(times)
        .mount(&server)
        .await;
    let settings = settings(&format!("{}/tsr", server.uri()));
    let authority = Authority::from_settings(&settings).unwrap().unwrap().with_nonce(rsa_nonce);
    (server, authority)
}

fn not_configured(settings: &Settings) -> String {
    match Authority::from_settings(settings) {
        Err(e) => {
            assert_eq!(e.error_class(), "NotConfigured");
            e.to_string()
        }
        Ok(_) => panic!("configured"),
    }
}

#[test]
fn evd006_off_without_a_url_and_strict_with_one() {
    assert!(Authority::from_settings(&Settings::default()).unwrap().is_none());
    assert!(Authority::from_settings(&settings(" ")).unwrap().is_none());
    for url in ["tsa.example", "ftp://tsa.example/", "https://me:hunter2@tsa.example/"] {
        let message = not_configured(&settings(url));
        assert!(message.contains("HEIMDALL_TIMESTAMP__URL") && !message.contains("hunter2"), "{message}");
    }
    let mut s = settings("https://tsa.example/tsr");
    s.timestamp.route = "vpn".to_owned();
    assert!(not_configured(&s).contains("vpn"), "never a fallback to direct");
    s.timestamp.ca_file = Some(fixture_path("manifest.json"));
    assert!(not_configured(&s).contains("no certificate"));
    s.timestamp.ca_file = None;
    assert!(not_configured(&s).contains("HEIMDALL_TIMESTAMP__CA_FILE"));
}

#[tokio::test]
async fn nfr009_nothing_is_sent_when_the_route_is_down() {
    let server = MockServer::start().await;
    let mut s = settings(&format!("{}/tsr", server.uri()));
    // A port nothing listens on: bound once, then given back.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let proxy = EgressRoute { proxy: Some(format!("http://127.0.0.1:{port}")), ..EgressRoute::default() };
    s.egress_routes.insert("vpn".to_owned(), proxy);
    s.timestamp.route = "vpn".to_owned();
    let err = Authority::from_settings(&s).unwrap().unwrap().stamp(&hash(MANIFEST)).await.unwrap_err();
    assert_eq!(err.to_string(), "egress route vpn down");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn evd006_bad_answers_are_errors() {
    for (answer, want) in [
        (ResponseTemplate::new(500), "500"),
        (ResponseTemplate::new(429), "429"),
        (ResponseTemplate::new(302).insert_header("Location", "/elsewhere"), "302"),
        (ResponseTemplate::new(200).set_body_string("<html>"), "can't be read"),
        (ResponseTemplate::new(200).set_body_bytes(vec![0x30; 300_000]), "too large"),
        (ResponseTemplate::new(200).set_body_bytes(fixture!("rejected.tsr")), "not supported"),
        // A genuine token, but not the answer to this query.
        (ResponseTemplate::new(200).set_body_bytes(REPLIES[1].1), "nonce"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(answer).expect(1).mount(&server).await;
        let authority = Authority::from_settings(&settings(&server.uri())).unwrap().unwrap();
        let err = authority.stamp(&hash(MANIFEST)).await.unwrap_err().to_string();
        assert!(err.contains(want), "{want}: {err}");
    }
}

// ---------- evidence ----------

struct Env {
    db: TestDatabase,
    pool: Database,
    store: FilesystemBlobStore,
    _dir: tempfile::TempDir,
}

async fn env() -> Option<Env> {
    let db = TestDatabase::migrated().await?;
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let pool = db.runtime();
    Some(Env { db, pool, store, _dir: dir })
}

impl Env {
    async fn case(&self) -> String {
        let id = heimdall_core::ids::new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'A')"#)
            .bind(&id)
            .execute(self.pool.pool())
            .await
            .unwrap();
        id
    }

    /// A manifest as `capture_page` captures it (or a file of another name).
    async fn capture(&self, case_id: &str, name: &str, data: &[u8]) {
        self.capture_as("capture_page", case_id, name, data).await;
    }

    async fn capture_as(&self, adapter: &str, case_id: &str, name: &str, data: &[u8]) {
        let mut p = Provenance::new("capture", format!("adapter:{adapter}"));
        p.adapter = Some(adapter.to_owned());
        p.original_name = Some(name.to_owned());
        let mut tx = self.pool.begin().await.unwrap();
        service::capture_bytes(&mut tx, &self.store, case_id, data.to_vec(), &p).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn tokens(&self, case_id: &str) -> Vec<EvidenceItem> {
        let mut conn = self.pool.acquire().await.unwrap();
        let items = service::list_items(&mut conn, case_id, 50, None).await.unwrap();
        items.into_iter().filter(|i| i.origin == "derived").collect()
    }

    async fn delete(&self, case_id: &str, sha256: &str) {
        let mut tx = self.pool.begin().await.unwrap();
        service::tombstone_delete(&mut tx, &self.store, sha256, case_id, "test").await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn evd006_a_token_is_stored_as_derived_evidence() {
    let Some(env) = env().await else { return };
    let case_id = env.case().await;
    env.capture(&case_id, "capture.json", MANIFEST).await;
    let (server, authority) = authority(1).await;
    let sha = hash(MANIFEST);
    let stored = stamp_item(&env.pool, &env.store, &authority, &sha, &case_id).await.unwrap();

    let tokens = env.tokens(&case_id).await;
    assert_eq!(tokens.len(), 1);
    let item = &tokens[0];
    assert_eq!(item.sha256, stored.sha256.as_str());
    assert_eq!(item.derived_from_sha256.as_deref(), Some(sha.as_str()));
    assert_eq!(item.original_name.as_deref(), Some("capture.json.tsr"));
    assert_eq!(item.source_url, Some(format!("{}/tsr", server.uri())));
    // The reply is kept byte for byte, and checks with nothing but what is stored.
    let reply = std::fs::read(env.store.path(&item.sha256).unwrap()).unwrap();
    assert_eq!(reply, REPLIES[0].1);
    let transform = item.transform.as_ref().unwrap();
    let root = roots(transform["root_pem"].as_str().unwrap().as_bytes());
    let t = token::check(&reply, &sha, None, &root).unwrap();
    assert_eq!(transform["tool"], "rfc3161");
    assert_eq!(transform["timestamp"], heimdall_core::timeutil::py_isoformat(t.at));
    assert_eq!(transform["serial"], "02");
    assert_eq!(transform["nonce"], format!("{:x}", rsa_nonce()));
    assert_eq!(transform["signer_sha256"], t.signer_sha256);
    assert_eq!(transform["root_sha256"], hash(&root[0]).as_str());
    assert_eq!(transform["egress_route"], "direct");

    let mut conn = env.pool.acquire().await.unwrap();
    let (action, actor): (String, String) =
        sqlx::query_as("SELECT action, actor FROM core.audit_log WHERE subject_id = $1")
            .bind(&item.sha256)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!((action.as_str(), actor.as_str()), ("evidence.capture", "system"));
    assert!(heimdall_store::audit::verify_chain(&mut conn).await.unwrap().ok);
    drop(conn);
    env.db.drop().await;
}

#[tokio::test]
async fn evd006_nothing_is_asked_for_evidence_that_isnt_there() {
    let Some(env) = env().await else { return };
    let (case_id, other) = (env.case().await, env.case().await);
    env.capture(&case_id, "capture.json", MANIFEST).await;
    let (_server, authority) = authority(0).await;
    let sha = hash(MANIFEST);
    let elsewhere = stamp_item(&env.pool, &env.store, &authority, &sha, &other).await;
    assert!(matches!(elsewhere, Err(TimestampError::Evidence(EvidenceError::NotFound(_)))));
    env.delete(&case_id, sha.as_str()).await;
    let deleted = stamp_item(&env.pool, &env.store, &authority, &sha, &case_id).await;
    assert!(matches!(deleted, Err(TimestampError::Evidence(EvidenceError::NotFound(_)))));
    env.db.drop().await;
}

#[tokio::test]
async fn evd006_the_sweep_stamps_each_manifest_once() {
    let Some(env) = env().await else { return };
    let (a, b) = (env.case().await, env.case().await);
    // Not configured: nothing happens.
    env.capture(&a, "capture.json", MANIFEST).await;
    assert_eq!(sweep(&env.pool, &env.store, &Settings::default()).await.unwrap(), 0);

    // The same manifest bytes in two cases, one captured over Tor: each gets a token. The bundle's
    // other files don't.
    let (_server, authority) = authority(2).await;
    env.capture_as("capture_onion", &b, "capture.json", MANIFEST).await;
    env.capture(&a, "page.html", b"<p>page</p>").await;
    // Another sweep is running.
    let mut lock = env.pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(SWEEP_LOCK_KEY).execute(&mut *lock).await.unwrap();
    assert_eq!(sweep_with(&env.pool, &env.store, &authority).await.unwrap(), 0);
    lock.rollback().await.unwrap();

    assert_eq!(sweep_with(&env.pool, &env.store, &authority).await.unwrap(), 2);
    assert_eq!((env.tokens(&a).await.len(), env.tokens(&b).await.len()), (1, 1));
    assert_eq!(sweep_with(&env.pool, &env.store, &authority).await.unwrap(), 0);
    // A token the operator deleted isn't fetched again.
    let token = env.tokens(&a).await.remove(0);
    env.delete(&a, &token.sha256).await;
    assert_eq!(sweep_with(&env.pool, &env.store, &authority).await.unwrap(), 0);
    env.db.drop().await;
}

#[tokio::test]
async fn evd006_a_failed_sweep_stops_and_is_taken_up_again() {
    let Some(env) = env().await else { return };
    let case_id = env.case().await;
    for i in 0..=SWEEP_LIMIT {
        env.capture(&case_id, "capture.json", format!("{{\"n\": {i}}}").as_bytes()).await;
    }
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).expect(1).mount(&server).await;
    let down = settings(&server.uri());
    let err = sweep(&env.pool, &env.store, &down).await.unwrap_err();
    assert!(err.to_string().contains("503"), "{err}");
    assert!(env.tokens(&case_id).await.is_empty());

    // The oldest is asked for first, the next time too.
    let (_server, authority) = authority(1).await;
    let newest = env.case().await;
    env.capture(&newest, "capture.json", MANIFEST).await;
    for i in 0..=SWEEP_LIMIT {
        env.delete(&case_id, hash(format!("{{\"n\": {i}}}").as_bytes()).as_str()).await;
    }
    assert_eq!(sweep_with(&env.pool, &env.store, &authority).await.unwrap(), 1);
    env.db.drop().await;
}

/// Asks the configured authority: `HEIMDALL_TIMESTAMP__URL`, `HEIMDALL_TIMESTAMP__CA_FILE` and the
/// egress settings from the environment.
#[tokio::test]
#[ignore = "live: a time-stamp authority"]
async fn live_the_configured_authority_stamps_a_hash() {
    let settings = Settings::from_env().unwrap();
    let authority = Authority::from_settings(&settings).unwrap().expect("HEIMDALL_TIMESTAMP__URL is not set");
    let stamped = authority.stamp(&hash(MANIFEST)).await.unwrap();
    let skew = heimdall_core::timeutil::utcnow() - stamped.timestamp.at;
    assert!(skew.abs() < time::Duration::minutes(5), "{skew}");
}
