#![allow(clippy::unwrap_used)]
//! Looking through a case's evidence (UI-010): filters, groups, stored text in parts, small
//! pictures and what happens to them when the item is deleted.

use std::path::PathBuf;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_evidence::service::{self, Provenance};
use heimdall_evidence::{EvidenceState, FilesystemBlobStore, UploadLimits, router, thumbnail};
use heimdall_http::{Problem, SessionStore, Sessions, SignedIn};
use heimdall_store::testing::TestDatabase;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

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
    store: FilesystemBlobStore,
    case: String,
    _dir: tempfile::TempDir,
}

impl Api {
    async fn new() -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        let dir = tempfile::tempdir().unwrap();
        let store = FilesystemBlobStore::new(dir.path()).unwrap();
        let app = router(EvidenceState {
            db: db.runtime(),
            store: store.clone(),
            limits: UploadLimits { video: 1 << 30, other: 1 << 30 },
            sessions: Sessions::new(OneSession),
            on_damage: |_, _| Box::pin(async { Ok(()) }),
        });
        let mut api = Self { app, db, store, case: String::new(), _dir: dir };
        api.case = api.new_case().await;
        Some(api)
    }

    async fn new_case(&self) -> String {
        let id = heimdall_core::ids::new_id();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'A case')"#)
            .bind(&id)
            .execute(self.db.runtime().pool())
            .await
            .unwrap();
        id
    }

    async fn add_to(&self, case: &str, data: &[u8], provenance: Provenance) -> String {
        let mut tx = self.db.runtime().begin().await.unwrap();
        let item =
            service::capture_bytes(&mut tx, &self.store, case, data.to_vec(), &provenance).await.unwrap();
        tx.commit().await.unwrap();
        item.sha256.to_string()
    }

    async fn add(&self, data: &[u8], provenance: Provenance) -> String {
        self.add_to(&self.case, data, provenance).await
    }

    async fn delete(&self, case: &str, sha: &str) {
        let uri = format!("/api/evidence/{sha}?case_id={case}&reason=not+needed");
        assert_eq!(self.send("DELETE", &uri, &[]).await.0, StatusCode::NO_CONTENT);
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", "heimdall_session=good")
            .header("x-csrf-token", "csrf");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec();
        (status, headers, body)
    }

    async fn json(&self, uri: &str) -> (StatusCode, Value) {
        let (status, _, body) = self.send("GET", uri, &[]).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn groups(&self, query: &str) -> Value {
        let (status, page) = self.json(&format!("/api/cases/{}/evidence/groups{query}", self.case)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page
    }

    /// The names in the list for this query, sorted.
    async fn names(&self, query: &str) -> Vec<String> {
        let (status, page) = self.json(&format!("/api/cases/{}/evidence{query}", self.case)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let mut names: Vec<String> = page["items"].as_array().unwrap().iter().map(name).collect();
        names.sort();
        names
    }

    fn kept_pictures(&self) -> usize {
        fn count(dir: PathBuf) -> usize {
            let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
            entries.map(|e| e.unwrap().path()).map(|p| if p.is_dir() { count(p) } else { 1 }).sum()
        }
        count(self.store.root().join("cache"))
    }
}

fn name(item: &Value) -> String {
    item["original_name"].as_str().unwrap().to_owned()
}

fn names_of(group: &Value) -> Vec<String> {
    group["items"].as_array().unwrap().iter().map(name).collect()
}

fn upload(name: &str) -> Provenance {
    Provenance { original_name: Some(name.into()), ..Provenance::new("upload", "operator") }
}

fn made(name: &str, from: &str, op: &str) -> Provenance {
    let transform: Map<String, Value> = json!({"op": op}).as_object().unwrap().clone();
    Provenance { original_name: Some(name.into()), ..Provenance::derived("adapter:x", from, transform) }
}

fn captured(name: &str, run: &str, url: &str) -> Provenance {
    Provenance {
        original_name: Some(name.into()),
        run_id: Some(run.into()),
        source_url: Some(url.into()),
        adapter: Some("capture_page".into()),
        ..Provenance::new("capture", "adapter:capture_page")
    }
}

/// Two pictures the scenario fixture holds.
fn pictures() -> (Vec<u8>, Vec<u8>) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scenario.json");
    let f: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let data = |i: usize| STANDARD.decode(f["ops"][i]["data"].as_str().unwrap()).unwrap();
    (data(2), data(8))
}

/// Enough of an MP4 for libmagic.
const MP4: &[u8] = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2avc1mp41\0\0\0\x08free";

const RUN: &str = "01K6RUN0000000000000000001";

#[tokio::test]
async fn ui010_the_list_by_text_kind_and_origin() {
    let Some(api) = Api::new().await else { return };
    let (photo, _) = pictures();
    let photo = api.add(&photo, upload("Harbor 100%.png")).await;
    api.add(b"The blue van left the harbour at noon.", made("ocr.txt", &photo, "ocr")).await;
    api.add(
        b"<html><body>Nothing here</body></html>",
        captured("page.html", RUN, "https://example.org/VANS"),
    )
    .await;
    api.add(b"{\"a\": 1}", captured("headers.json", RUN, "https://example.org/VANS")).await;

    let all = ["Harbor 100%.png", "headers.json", "ocr.txt", "page.html"];
    assert_eq!(api.names("").await, all);
    assert_eq!(api.names("?q=%20&kind=image&kind=text&kind=page&kind=other").await, all);
    // Words of the text as the global search reads them; a part of the name or address, any case.
    assert_eq!(api.names("?q=left+van").await, ["ocr.txt"]);
    assert_eq!(api.names("?q=harbor").await, ["Harbor 100%.png"]);
    assert_eq!(api.names("?q=EXAMPLE.org/vans").await, ["headers.json", "page.html"]);
    assert_eq!(api.names("?q=0%25").await, ["Harbor 100%.png"], "% is no wildcard");
    assert_eq!(api.names("?q=r_1").await, Vec::<String>::new());
    assert_eq!(api.names(&format!("?q={}", photo[..10].to_uppercase())).await, ["Harbor 100%.png"]);
    assert_eq!(api.names("?kind=page&kind=other").await, ["headers.json", "page.html"]);
    assert_eq!(api.names("?kind=video").await, Vec::<String>::new());
    assert_eq!(api.names("?origin=upload&origin=derived").await, ["Harbor 100%.png", "ocr.txt"]);
    assert_eq!(api.names("?origin=capture&kind=page&q=nothing").await, ["page.html"]);

    // Pages of a filtered list.
    let uri = format!("/api/cases/{}/evidence?origin=capture&limit=1", api.case);
    let (_, first) = api.json(&uri).await;
    let (_, second) = api.json(&format!("{uri}&cursor={}", first["next_cursor"].as_str().unwrap())).await;
    assert_ne!(first["items"][0]["sha256"], second["items"][0]["sha256"]);
    assert_eq!(second["next_cursor"], Value::Null);

    for (bad, at) in [("kind=picture", "kind"), ("origin=x", "origin"), ("q=a%00", "null characters")] {
        for path in ["evidence", "evidence/groups"] {
            let (status, problem) = api.json(&format!("/api/cases/{}/{path}?{bad}", api.case)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
            assert!(problem.to_string().contains(at), "{problem}");
        }
    }
    api.db.drop().await;
}

#[tokio::test]
async fn ui010_groups_hold_what_came_in_with_what_was_made_from_it() {
    let Some(api) = Api::new().await else { return };
    let (photo, crop) = pictures();
    let photo = api.add(&photo, upload("photo.png")).await;
    let shot = api.add(b"not a real picture", captured("screenshot.png", RUN, "https://a.example/")).await;
    api.add(b"<html><body>Zebra crossing</body></html>", captured("page.html", RUN, "https://a.example/"))
        .await;
    let crop = api.add(&crop, made("crop.png", &photo, "crop")).await;
    api.add("Käse und Brot 🧀".as_bytes(), made("ocr.txt", &crop, "ocr")).await;

    let page = api.groups("").await;
    assert_eq!((page["total"].as_i64(), &page["next_cursor"]), (Some(2), &Value::Null));
    let (web, own) = (&page["items"][0], &page["items"][1]);
    assert_eq!(names_of(web), ["screenshot.png", "page.html"]);
    assert_eq!((web["id"].as_str(), web["origin"].as_str()), (Some(shot.as_str()), Some("capture")));
    assert_eq!((web["run_id"].as_str(), web["source_url"].as_str()), (Some(RUN), Some("https://a.example/")));
    assert_eq!(names_of(own), ["photo.png", "crop.png", "ocr.txt"]);
    let shown = |i: usize| {
        let e = &own["items"][i];
        (e["kind"].as_str().unwrap(), e["thumbnail"].as_bool().unwrap(), e["text_length"].as_i64().unwrap())
    };
    assert_eq!([shown(0), shown(1), shown(2)], [("image", true, 0), ("image", true, 0), ("text", false, 15)]);
    assert_eq!(own["items"][2]["excerpt"], "Käse und Brot 🧀");
    assert_eq!(own["items"][2]["derived_from_sha256"], crop.as_str());

    // A match brings its whole group.
    let found = api.groups("?q=brot").await;
    assert_eq!(found["total"], 1);
    assert_eq!(names_of(&found["items"][0]), ["photo.png", "crop.png", "ocr.txt"]);
    let matches: Vec<bool> = found["items"][0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["matches"].as_bool().unwrap())
        .collect();
    assert_eq!(matches, [false, false, true]);
    assert_eq!(api.groups("?kind=video").await["total"], 0);

    // Without its original the group stays, says so and keeps its place and id.
    api.delete(&api.case, &photo).await;
    let own = &api.groups("").await["items"][1];
    assert_eq!((own["id"].as_str(), own["source_deleted"].as_bool()), (Some(photo.as_str()), Some(true)));
    assert_eq!((own["original_name"].as_str(), names_of(own).len()), (Some("photo.png"), 2));
    // Of a page capture one file can go.
    api.delete(&api.case, &shot).await;
    let web = &api.groups("").await["items"][0];
    assert_eq!((web["id"].as_str(), web["source_deleted"].as_bool()), (Some(shot.as_str()), Some(false)));
    assert_eq!(names_of(web), ["page.html"]);

    assert_eq!(
        api.json("/api/cases/01K6NOCASE0000000000000000/evidence/groups").await.0,
        StatusCode::NOT_FOUND
    );
    api.db.drop().await;
}

#[tokio::test]
async fn ui010_a_page_never_cuts_a_group() {
    let Some(api) = Api::new().await else { return };
    let mut uploads = Vec::new();
    for n in 0..5 {
        uploads.push(api.add(format!("upload {n}").as_bytes(), upload(&format!("{n}.txt"))).await);
    }
    // What is made later from an old upload stays with it and doesn't move it to the top.
    for n in 0..5 {
        api.add(format!("part {n}").as_bytes(), made(&format!("part {n}"), &uploads[1], "crop")).await;
    }
    let mut seen: Vec<Vec<String>> = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = api.groups(&format!("?limit=2&cursor={cursor}")).await;
        assert_eq!(page["total"], 5);
        seen.extend(page["items"].as_array().unwrap().iter().map(names_of));
        match page["next_cursor"].as_str() {
            Some(next) => next.clone_into(&mut cursor),
            None => break,
        }
    }
    let sizes: Vec<(String, usize)> = seen.iter().map(|g| (g[0].clone(), g.len())).collect();
    let want = [("4.txt", 1), ("3.txt", 1), ("2.txt", 1), ("1.txt", 6), ("0.txt", 1)];
    assert_eq!(sizes, want.map(|(n, size)| (n.to_owned(), size)));
    let bad = format!("/api/cases/{}/evidence/groups?cursor=nope", api.case);
    assert_eq!(api.json(&bad).await.0, StatusCode::BAD_REQUEST);
    api.db.drop().await;
}

#[tokio::test]
async fn ai002_text_comes_in_parts_counted_in_code_points() {
    let Some(api) = Api::new().await else { return };
    let text = "Zoë 🧀 mag Käse";
    let sha = api.add(text.as_bytes(), upload("note.txt")).await;
    let part = async |query: &str| {
        api.json(&format!("/api/evidence/{sha}/text?case_id={}{query}", api.case)).await.1
    };
    let whole = part("").await;
    let count = text.chars().count();
    assert_eq!((whole["text"].as_str(), whole["length"].as_u64()), (Some(text), Some(count as u64)));
    assert_eq!((whole["offset"].as_i64(), &whole["next_offset"]), (Some(0), &Value::Null));
    let first = part("&limit=5").await;
    assert_eq!((first["text"].as_str(), first["next_offset"].as_i64()), (Some("Zoë 🧀"), Some(5)));
    let rest = part("&offset=5&limit=9").await;
    assert_eq!((rest["text"].as_str(), &rest["next_offset"]), (Some(" mag Käse"), &Value::Null));
    assert_eq!(part("&offset=1000000000&limit=200000").await["text"], "");

    let (photo, _) = pictures();
    let photo = api.add(&photo, upload("photo.png")).await;
    let (status, none) = api.json(&format!("/api/evidence/{photo}/text")).await;
    assert_eq!((status, none["length"].as_i64(), none["text"].as_str()), (StatusCode::OK, Some(0), Some("")));

    let elsewhere = api.new_case().await;
    let (status, _) = api.json(&format!("/api/evidence/{sha}/text?case_id={elsewhere}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        api.json(&format!("/api/evidence/{sha}/text?limit=0")).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    api.delete(&api.case, &sha).await;
    assert_eq!(api.json(&format!("/api/evidence/{sha}/text")).await.0, StatusCode::NOT_FOUND);
    api.db.drop().await;
}

#[tokio::test]
async fn ui010_a_small_picture_is_made_once_and_goes_with_its_item() {
    let Some(api) = Api::new().await else { return };
    let (photo, other) = pictures();
    let elsewhere = api.new_case().await;
    let sha = api.add(&photo, upload("photo.png")).await;
    api.add_to(&elsewhere, &photo, upload("photo.png")).await;
    let uri = |case: &str| format!("/api/evidence/{sha}/thumbnail?case_id={case}");
    assert_eq!(api.kept_pictures(), 0);

    let (status, headers, body) = api.send("GET", &uri(&api.case), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers["content-type"].to_str().unwrap().starts_with("image/"));
    assert_eq!(headers["cache-control"], "private, no-cache");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(heimdall_imaging::phash(&body).is_ok());
    assert_eq!(api.kept_pictures(), 1);
    // No evidence came of it.
    assert_eq!(api.names("").await, ["photo.png"]);

    // The kept one is sent from then on, and a browser that has it hears that it still stands.
    let kept = api.store.thumbnail_path(&sha).unwrap();
    let marked = [&body[..], b"kept"].concat();
    std::fs::write(&kept, &marked).unwrap();
    assert_eq!(api.send("GET", &uri(&api.case), &[]).await.2, marked);
    let etag = headers["etag"].to_str().unwrap();
    let (status, headers, body) = api.send("GET", &uri(&api.case), &[("if-none-match", etag)]).await;
    assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!(headers["etag"], etag);
    // One that isn't a picture is made again.
    std::fs::write(&kept, b"").unwrap();
    assert!(!api.send("GET", &uri(&api.case), &[]).await.2.is_empty());

    // Deleted here: gone here, also for a browser that kept it; the other case still has it.
    api.delete(&api.case, &sha).await;
    let (status, _, _) = api.send("GET", &uri(&api.case), &[("if-none-match", etag)]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(api.send("GET", &uri(&elsewhere), &[]).await.0, StatusCode::OK);
    assert_eq!(api.kept_pictures(), 1);
    api.delete(&elsewhere, &sha).await;
    assert_eq!(api.kept_pictures(), 0);

    // One that finishes after the delete doesn't stay.
    api.store.put_thumbnail(&sha, b"late").unwrap();
    assert_eq!(api.kept_pictures(), 0);

    // A cache that can't be written costs nothing but time.
    std::fs::remove_dir_all(api.store.root().join("cache")).unwrap();
    std::fs::write(api.store.root().join("cache"), b"in the way").unwrap();
    let other = api.add(&other, upload("other.png")).await;
    assert_eq!(api.send("GET", &format!("/api/evidence/{other}/thumbnail"), &[]).await.0, StatusCode::OK);
    api.db.drop().await;
}

#[tokio::test]
async fn ui010_a_video_is_shown_by_a_keyframe_and_the_rest_by_none() {
    let Some(api) = Api::new().await else { return };
    let video = api.add(MP4, upload("clip.mp4")).await;
    let uri = format!("/api/evidence/{video}/thumbnail");
    let entry = async || api.groups("?kind=video").await["items"][0]["items"][0].clone();
    assert_eq!(
        (entry().await["kind"].as_str(), entry().await["thumbnail"].as_bool()),
        (Some("video"), Some(false))
    );
    assert_eq!(api.send("GET", &uri, &[]).await.0, StatusCode::NOT_FOUND);

    let (a, b) = pictures();
    let (large, small) = if a.len() > b.len() { (a, b) } else { (b, a) };
    let small = api.add(&small, made("frame_1.jpg", &video, "keyframe")).await;
    let etag = |sha: &str| format!("\"{sha}-1\"");
    let (status, headers, _) = api.send("GET", &uri, &[]).await;
    assert_eq!((status, headers["etag"].to_str().unwrap()), (StatusCode::OK, &*etag(&small)));
    let large = api.add(&large, made("frame_2.jpg", &video, "keyframe")).await;
    let (_, headers, _) = api.send("GET", &uri, &[("if-none-match", &etag(&small))]).await;
    assert_eq!(headers["etag"].to_str().unwrap(), etag(&large));
    assert_eq!(entry().await["thumbnail"], true);
    api.delete(&api.case, &large).await;
    assert_eq!(api.send("GET", &uri, &[]).await.1["etag"].to_str().unwrap(), etag(&small));

    // An image that can't be decoded, and a text.
    for (data, mime) in [
        (&b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"[..], "image/svg+xml"),
        (&b"words"[..], "text/plain"),
    ] {
        let sha = api.add(data, upload("x")).await;
        assert_eq!(api.json(&format!("/api/evidence/{sha}")).await.1["mime"], mime);
        assert_eq!(
            api.send("GET", &format!("/api/evidence/{sha}/thumbnail"), &[]).await.0,
            StatusCode::NOT_FOUND
        );
    }
    // A picture whose file is gone.
    std::fs::remove_file(api.store.path(&small).unwrap()).unwrap();
    std::fs::remove_dir_all(api.store.root().join("cache")).unwrap();
    assert_eq!(api.send("GET", &uri, &[]).await.0, StatusCode::NOT_FOUND);
    assert!(thumbnail::of_image(&api.store, "../../etc/passwd").await.is_err());
    api.db.drop().await;
}

#[tokio::test]
async fn ui010_every_route_needs_the_operator() {
    let Some(api) = Api::new().await else { return };
    let sha = "a".repeat(64);
    for uri in [
        format!("/api/cases/{}/evidence/groups", api.case),
        format!("/api/evidence/{sha}/text"),
        format!("/api/evidence/{sha}/thumbnail"),
    ] {
        let request = Request::builder().uri(&uri).body(Body::empty()).unwrap();
        let response = api.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
    }
    api.db.drop().await;
}

/// How long a case of 50,000 items takes. Run by hand:
/// `cargo test --release -p heimdall-evidence --test browse -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "measures speed"]
async fn ui010_groups_of_a_large_case() {
    let Some(api) = Api::new().await else { return };
    sqlx::query(
        "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin, \
           derived_from_sha256, text_content, archive_urls) \
         SELECT encode(sha256(n::text::bytea), 'hex'), $1, 1, 'text/plain', n || '.txt', now() + n * interval '1 s', \
           CASE WHEN n % 5 = 0 THEN 'upload' ELSE 'derived' END, \
           CASE WHEN n % 5 <> 0 THEN encode(sha256((n - n % 5)::text::bytea), 'hex') END, \
           repeat('word' || n || ' ', 500), '{}' \
         FROM generate_series(0, 49999) n",
    )
    .bind(&api.case)
    .execute(api.db.runtime().pool())
    .await
    .unwrap();
    for query in ["", "?q=word777", "?kind=text&origin=derived"] {
        let started = std::time::Instant::now();
        let page = api.groups(query).await;
        println!("{query:?}: {} groups in {:?}", page["total"], started.elapsed());
    }
    api.db.drop().await;
}
