#![allow(clippy::unwrap_used)]
//! The evidence routes: the Python API tests (`test_api.py`: upload, list, download, verify,
//! delete, near-duplicates, paging) redone, plus the answers clients see at the edges (sign-in,
//! CSRF, a missing file field, upload caps, cursors, downloads with `Range`).

use std::path::PathBuf;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_evidence::{EvidenceState, FilesystemBlobStore, UploadLimits, router};
use heimdall_http::{Problem, SessionStore, Sessions, SignedIn};
use heimdall_store::testing::TestDatabase;
use serde_json::Value;
use tower::ServiceExt;

const PNG: &str = "89504e470d0a1a0a0000000d4948445200000001000000010806000000\
                   1f15c4890000000d49444154789c6360000002000100e221bc330000000049454e44ae426082";

#[derive(Clone)]
struct Op;

impl SignedIn for Op {
    fn csrf_token(&self) -> &str {
        "csrf"
    }
}

struct OneSession;

#[async_trait]
impl SessionStore<Op> for OneSession {
    async fn resolve(&self, token: &str) -> Result<Option<Op>, Problem> {
        Ok((token == "good").then_some(Op))
    }
}

struct Api {
    app: Router,
    db: TestDatabase,
    _dir: tempfile::TempDir,
    store: FilesystemBlobStore,
}

impl Api {
    async fn new(limits: UploadLimits) -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        let dir = tempfile::tempdir().unwrap();
        let store = FilesystemBlobStore::new(dir.path()).unwrap();
        let state = EvidenceState {
            db: db.runtime(),
            store: store.clone(),
            limits,
            sessions: Sessions::new(OneSession),
            on_damage: |_, _| Box::pin(async { Ok(()) }),
        };
        Some(Self { app: router(state), db, _dir: dir, store })
    }

    async fn default() -> Option<Self> {
        Self::new(UploadLimits { video: 4 * 1024 * 1024 * 1024, other: 100 * 1024 * 1024 }).await
    }

    async fn case(&self, title: &str) -> String {
        let id = heimdall_core::ids::new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#)
            .bind(&id)
            .bind(title)
            .execute(self.db.runtime().pool())
            .await
            .unwrap();
        id
    }

    async fn send(&self, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = self.app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec();
        (status, headers, body)
    }

    async fn json(&self, req: Request<Body>) -> (StatusCode, Value) {
        let (status, _, body) = self.send(req).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
}

fn signed(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", "heimdall_session=good")
        .header("x-csrf-token", "csrf")
}

fn get(uri: &str) -> Request<Body> {
    signed("GET", uri).body(Body::empty()).unwrap()
}

/// One form part: `(name, filename, content type, bytes)`.
type Part<'a> = (&'a str, Option<&'a str>, Option<&'a str>, &'a [u8]);

/// A multipart body with one part per entry.
fn multipart(parts: &[Part<'_>]) -> (String, Vec<u8>) {
    let boundary = "heimdall-test-boundary";
    let mut body = Vec::new();
    for (name, filename, ctype, data) in parts {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"").as_bytes());
        if let Some(f) = filename {
            body.extend(format!("; filename=\"{f}\"").as_bytes());
        }
        body.extend(b"\r\n");
        if let Some(c) = ctype {
            body.extend(format!("Content-Type: {c}\r\n").as_bytes());
        }
        body.extend(b"\r\n");
        body.extend(*data);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn upload(case_id: &str, name: &str, ctype: &str, data: &[u8]) -> Request<Body> {
    let (content_type, body) = multipart(&[("file", Some(name), Some(ctype), data)]);
    signed("POST", &format!("/api/cases/{case_id}/evidence"))
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn evd001_upload_list_download_verify_delete() {
    let Some(api) = Api::default().await else { return };
    let cid = api.case("Evidence").await;
    let png = hex::decode(PNG).unwrap();
    let (status, item) = api.json(upload(&cid, "photo.jpg", "image/jpeg", &png)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        (item["mime"].as_str(), item["origin"].as_str(), item["original_name"].as_str()),
        (Some("image/png"), Some("upload"), Some("photo.jpg"))
    );
    assert_eq!(item["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(item["transform"], Value::Null);
    assert_eq!(item["archive_urls"], serde_json::json!({}));
    assert!(item["captured_at"].as_str().unwrap().ends_with('Z'));
    let sha = item["sha256"].as_str().unwrap().to_owned();

    let (_, page) = api.json(get(&format!("/api/cases/{cid}/evidence"))).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["sha256"], sha.as_str());
    assert_eq!(page["next_cursor"], Value::Null);

    let (status, headers, body) = api.send(get(&format!("/api/evidence/{sha}/content"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png);
    assert_eq!(headers["content-security-policy"], "default-src 'none'; sandbox");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["cache-control"], "private, max-age=31536000, immutable");
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["accept-ranges"], "bytes");
    assert_eq!(headers["content-disposition"], "inline; filename=\"photo.jpg\"");
    assert_eq!(headers["content-length"], png.len().to_string().as_str());
    assert!(
        headers["etag"].to_str().unwrap().starts_with('"')
            && headers["last-modified"].to_str().unwrap().ends_with(" GMT")
    );

    let (_, verified) =
        api.json(signed("POST", &format!("/api/evidence/{sha}/verify")).body(Body::empty()).unwrap()).await;
    assert_eq!(
        verified,
        serde_json::json!({"sha256": sha, "ok": true, "observed_sha256": sha, "detail": null})
    );

    let (status, problem) = api
        .json(signed("DELETE", &format!("/api/evidence/{sha}?case_id={cid}")).body(Body::empty()).unwrap())
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"][0]["loc"], serde_json::json!(["query", "reason"]));
    let (status, headers, body) = api
        .send(
            signed("DELETE", &format!("/api/evidence/{sha}?case_id={cid}&reason=wrong+file"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(body.is_empty() && headers["content-type"] == "application/json");
    let (_, page) = api.json(get(&format!("/api/cases/{cid}/evidence"))).await;
    assert_eq!(page["items"], serde_json::json!([]));
    assert_eq!(api.json(get(&format!("/api/evidence/{sha}"))).await.0, StatusCode::NOT_FOUND);
    let (status, problem) = api
        .json(
            signed("DELETE", &format!("/api/evidence/{sha}?case_id={cid}&reason=wrong+file"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!((status, problem["detail"].as_str()), (StatusCode::NOT_FOUND, Some("evidence not found")));
    assert!(!api.store.exists(&sha));
    api.db.drop().await;
}

#[tokio::test]
async fn evd_every_route_needs_the_operator_and_changes_need_the_csrf_header() {
    let Some(api) = Api::default().await else { return };
    let cid = api.case("A").await;
    let anonymous = Request::builder().uri(format!("/api/cases/{cid}/evidence")).body(Body::empty()).unwrap();
    let (status, problem) = api.json(anonymous).await;
    assert_eq!((status, problem["detail"].as_str()), (StatusCode::UNAUTHORIZED, Some("sign in to continue")));
    let no_csrf = Request::builder()
        .method("POST")
        .uri(format!("/api/evidence/{}/verify", "a".repeat(64)))
        .header("cookie", "heimdall_session=good")
        .body(Body::empty())
        .unwrap();
    assert_eq!(api.json(no_csrf).await.0, StatusCode::FORBIDDEN);
    api.db.drop().await;
}

#[tokio::test]
async fn evd001_uploads_are_checked_as_fastapi_checks_them() {
    let Some(api) = Api::new(UploadLimits { video: 64, other: 16 }).await else { return };
    let cid = api.case("A").await;
    let post = |content_type: Option<&str>, body: Vec<u8>, case: &str| {
        let mut b = signed("POST", &format!("/api/cases/{case}/evidence"));
        if let Some(c) = content_type {
            b = b.header("content-type", c);
        }
        b.body(Body::from(body)).unwrap()
    };
    // No form, a JSON body, a text field: 422 at body.file.
    let (status, problem) = api.json(post(None, Vec::new(), &cid)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["errors"], serde_json::json!([{"loc": ["body", "file"], "msg": "Field required"}]));
    assert_eq!(
        api.json(post(Some("application/json"), b"{\"file\": 1}".to_vec(), &cid)).await.1["errors"][0]["msg"],
        "Field required"
    );
    let (_, problem) =
        api.json(post(Some("application/x-www-form-urlencoded"), b"file=str".to_vec(), &cid)).await;
    assert_eq!(problem["errors"][0]["msg"], "Value error, Expected UploadFile, received: <class 'str'>");
    // The form is checked before the case: a missing file field is 422 even for a missing case.
    assert_eq!(
        api.json(post(None, Vec::new(), "01HZX0000000000000000000ZZ")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, problem) =
        api.json(upload("01HZX0000000000000000000ZZ", "a.txt", "text/plain", b"hi")).await;
    assert_eq!((status, problem["detail"].as_str()), (StatusCode::NOT_FOUND, Some("case not found")));
    // Multipart errors are Starlette's 400s.
    let (status, problem) = api.json(post(Some("multipart/form-data"), b"x".to_vec(), &cid)).await;
    assert_eq!(
        (status, problem["detail"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Missing boundary in multipart."))
    );
    let (status, problem) =
        api.json(post(Some("multipart/form-data; boundary=zz"), b"garbage".to_vec(), &cid)).await;
    assert_eq!(
        (status, problem["detail"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Invalid multipart data."))
    );
    // The last file field wins.
    let (ctype, body) = multipart(&[
        ("file", Some("a"), Some("text/plain"), b"1"),
        ("note", None, None, b"x"),
        ("file", Some("b"), None, b"2"),
    ]);
    let (status, item) = api.json(post(Some(&ctype), body, &cid)).await;
    assert_eq!(
        (status, item["original_name"].as_str(), item["size"].as_i64()),
        (StatusCode::CREATED, Some("b"), Some(1))
    );
    // Caps: by the declared type while receiving, then only video may pass the smaller cap.
    let (status, problem) = api.json(upload(&cid, "big.txt", "text/plain", &[b'a'; 17])).await;
    assert_eq!(
        (status, problem["detail"].as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, Some("file is larger than the 0 MB limit"))
    );
    let (status, _) = api.json(upload(&cid, "fake.mp4", "video/mp4", &[b'a'; 65])).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let (status, problem) = api.json(upload(&cid, "fake.mp4", "video/mp4", &[b'a'; 40])).await;
    assert_eq!(
        (status, problem["detail"].as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, Some("only video may exceed 0 MB"))
    );
    assert_eq!(
        std::fs::read_dir(api.store.root().join("tmp")).unwrap().count(),
        0,
        "no scratch file is left"
    );
    api.db.drop().await;
}

#[tokio::test]
async fn evidence_pages_follow_their_cursor() {
    let Some(api) = Api::default().await else { return };
    let cid = api.case("Paging").await;
    for i in 0..3 {
        assert_eq!(
            api.json(upload(&cid, &format!("{i}.txt"), "text/plain", format!("file {i}").as_bytes())).await.0,
            StatusCode::CREATED
        );
    }
    let (_, first) = api.json(get(&format!("/api/cases/{cid}/evidence?limit=2"))).await;
    let cursor = first["next_cursor"].as_str().unwrap();
    let decoded: Value =
        serde_json::from_slice(&STANDARD.decode(cursor.replace('-', "+").replace('_', "/")).unwrap())
            .unwrap();
    assert!(decoded[0].as_str().unwrap().ends_with("+00:00"), "the cursor holds isoformat() text");
    let (_, second) = api.json(get(&format!("/api/cases/{cid}/evidence?limit=2&cursor={cursor}"))).await;
    let mut shas: Vec<&str> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["items"].as_array().unwrap())
        .map(|i| i["sha256"].as_str().unwrap())
        .collect();
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    assert_eq!(second["next_cursor"], Value::Null);
    shas.sort();
    shas.dedup();
    assert_eq!(shas.len(), 3);
    let (status, problem) = api.json(get(&format!("/api/cases/{cid}/evidence?cursor=nope"))).await;
    assert_eq!((status, problem["detail"].as_str()), (StatusCode::BAD_REQUEST, Some("cursor is not valid")));
    assert_eq!(
        api.json(get(&format!("/api/cases/{cid}/evidence?limit=0"))).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    api.db.drop().await;
}

#[tokio::test]
async fn mv014_near_duplicates_over_the_api() {
    let Some(api) = Api::default().await else { return };
    let here = api.case("Here").await;
    let other = api.case("Elsewhere").await;
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scenario.json");
    let f: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let picture = STANDARD.decode(f["ops"][2]["data"].as_str().unwrap()).unwrap();
    for cid in [&here, &other] {
        assert_eq!(api.json(upload(cid, "photo.png", "image/png", &picture)).await.0, StatusCode::CREATED);
    }
    let (status, found) = api.json(get(&format!("/api/cases/{here}/near-duplicates"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["total"], 1);
    let m = &found[0]["matches"][0];
    assert_eq!(
        (m["case_id"].as_str(), m["case_title"].as_str(), m["distance"].as_i64()),
        (Some(other.as_str()), Some("Elsewhere"), Some(0))
    );
    assert_eq!(
        api.json(get(&format!("/api/cases/{here}/near-duplicates?max_distance=17"))).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        api.json(get("/api/cases/01K6NOCASE0000000000000000/near-duplicates")).await.0,
        StatusCode::NOT_FOUND
    );
    api.db.drop().await;
}

#[tokio::test]
async fn evd_downloads_answer_range_requests_as_starlette_does() {
    let Some(api) = Api::default().await else { return };
    let cid = api.case("A").await;
    let data: Vec<u8> = (0..100u16).map(|i| ((i * 7 + 3) % 256) as u8).collect();
    let (_, item) = api.json(upload(&cid, "my data.bin", "application/octet-stream", &data)).await;
    let sha = item["sha256"].as_str().unwrap().to_owned();
    let uri = format!("/api/evidence/{sha}/content?case_id={cid}");
    let ranged = |range: &str| signed("GET", &uri).header("range", range).body(Body::empty()).unwrap();

    let (status, headers, body) = api.send(get(&uri)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, data);
    assert_eq!(headers["content-disposition"], "attachment; filename*=utf-8''my%20data.bin");

    let (status, headers, body) = api.send(ranged("bytes=10-19")).await;
    assert_eq!((status, &body[..]), (StatusCode::PARTIAL_CONTENT, &data[10..20]));
    assert_eq!(
        (headers["content-range"].to_str().unwrap(), headers["content-length"].to_str().unwrap()),
        ("bytes 10-19/100", "10")
    );
    let (_, _, body) = api.send(ranged("bytes=-5")).await;
    assert_eq!(body, &data[95..]);

    let (status, headers, body) = api.send(ranged("bytes=0-1,50-51")).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    let ctype = headers["content-type"].to_str().unwrap().to_owned();
    let boundary = ctype.strip_prefix("multipart/byteranges; boundary=").unwrap();
    assert_eq!(boundary.len(), 26);
    assert_eq!(headers["content-length"].to_str().unwrap(), body.len().to_string());
    let text = String::from_utf8_lossy(&body);
    assert!(text.starts_with(&format!(
        "--{boundary}\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes 0-1/100\r\n\r\n"
    )));
    assert!(text.ends_with(&format!("--{boundary}--")));

    let (status, headers, body) = api.send(ranged("bytes=200-")).await;
    assert_eq!(
        (status, headers["content-range"].to_str().unwrap(), body.len()),
        (StatusCode::RANGE_NOT_SATISFIABLE, "bytes */100", 0)
    );
    let (status, _, body) = api.send(ranged("items=0-1")).await;
    assert_eq!((status, &body[..]), (StatusCode::BAD_REQUEST, &b"Only support bytes range"[..]));
    // An If-Range that no longer matches sends the whole file.
    let stale = signed("GET", &uri)
        .header("range", "bytes=0-1")
        .header("if-range", "\"old\"")
        .body(Body::empty())
        .unwrap();
    assert_eq!(api.send(stale).await.2, data);

    // A blob gone from disk is Starlette's plain 500.
    let p = api.store.path(&sha).unwrap();
    std::fs::remove_file(p).unwrap();
    let (status, _, body) = api.send(get(&uri)).await;
    assert_eq!((status, &body[..]), (StatusCode::INTERNAL_SERVER_ERROR, &b"Internal Server Error"[..]));
    let (_, verified) =
        api.json(signed("POST", &format!("/api/evidence/{sha}/verify")).body(Body::empty()).unwrap()).await;
    assert_eq!(verified["detail"], "blob file is missing");
    api.db.drop().await;
}
