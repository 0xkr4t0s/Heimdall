//! INV-010 on a real database: which stored results are copies of an image or video, how they rank,
//! who posted them, and what adding an account writes. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use heimdall_core::config::FusionSettings;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_fusion::{FusionState, router};
use heimdall_store::sqlx::{self, PgPool};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tower::ServiceExt;

const PICTURE: u64 = 0x0f0f_3c3c_a5a5_9696;
/// Four bits from it.
const RECODED: u64 = PICTURE ^ 0b1111;
const OTHER: u64 = !PICTURE;

struct Case {
    test: TestDatabase,
    pool: PgPool,
    app: Router,
    results: u32,
}

impl Case {
    async fn new() -> Option<Self> {
        let test = TestDatabase::migrated().await?;
        let db = test.runtime();
        let pool = db.pool().clone();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ('c1', 'Harbour fire')"#)
            .execute(&pool)
            .await
            .unwrap();
        let state = FusionState {
            db,
            store: FilesystemBlobStore::new(std::env::temp_dir()).unwrap(),
            weights: FusionSettings::default(),
            kinds: Arc::new(|name| {
                Some(if name.starts_with("revimg") { "browser" } else { "tool" }.to_owned())
            }),
        };
        let app = Router::new().nest("/api", router(state));
        let case = Self { test, pool, app, results: 0 };
        for run in ["revimg_google_lens", "revimg_yandex", "revimg_tineye", "media_thumbs", "media_ingest"] {
            case.run(run).await;
        }
        Some(case)
    }

    /// A run named after its adapter.
    async fn run(&self, adapter: &str) {
        sqlx::query("INSERT INTO jobs.job (id, case_id, input) VALUES ('j-' || $1, 'c1', '{}')")
            .bind(adapter)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue)
             VALUES ($1, 'j-' || $1, $1, '1', 'h', '{}', 'succeeded', 'http')",
        )
        .bind(adapter)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn item(&self, sha: &str, mime: &str, phash: Option<u64>, parent: Option<&str>) {
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin,
                                        derived_from_sha256, phash)
             VALUES ($1, 'c1', 1, $2, $1 || '.bin', now(), $3, $4, $5::text::bit(64))",
        )
        .bind(sha)
        .bind(mime)
        .bind(if parent.is_some() { "derived" } else { "upload" })
        .bind(parent)
        .bind(phash.map(|p| format!("{p:064b}")))
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn delete(&self, sha: &str) {
        sqlx::query(
            "UPDATE evidence.item SET deleted_at = now(), tombstone_reason = 'test' WHERE sha256 = $1",
        )
        .bind(sha)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn result(&mut self, run: &str, kind: &str, payload: Value) {
        self.results += 1;
        sqlx::query("INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4)")
            .bind(format!("r{:03}", self.results))
            .bind(run)
            .bind(kind)
            .bind(payload)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn hit(&mut self, engine: &str, frame: &str, page: &str, more: Value) {
        let mut hit = json!({
            "engine": engine, "frame_sha256": frame, "rank": 1, "page_url": page,
            "canonical_url": heimdall_ftm::normalize::canonical_url(page), "match_type": "exact",
            "extra": {"evidence_sha256": "results-page"},
        });
        hit.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.result(&format!("revimg_{engine}"), "RevImgHit", hit).await;
    }

    /// The case's copy of a thumbnail.
    async fn thumb(&mut self, url: &str, sha: &str, phash: u64) {
        self.item(sha, "image/jpeg", Some(phash), None).await;
        self.result("media_thumbs", "Thumbnail", json!({"url": url, "sha256": sha})).await;
    }

    async fn download(&mut self, media: &str, page: &str, more: Value) {
        let mut item = json!({"media_sha256": media, "webpage_url": page, "metadata_sha256": "info"});
        item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.result("media_ingest", "MediaItem", item).await;
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
        let request = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    async fn copies(&self, sha: &str) -> Value {
        let (status, answer) = self.send("GET", &format!("/api/cases/c1/copies/{sha}"), None).await;
        assert_eq!(status, 200, "{answer}");
        conforms("CopiesOut", &answer);
        answer
    }

    /// The live statements of an entity as `prop=value`, with the adapter and evidence behind each.
    async fn stated(&self, entity: &Value) -> Vec<(String, String, String)> {
        sqlx::query_as(
            "SELECT prop || '=' || value, coalesce(adapter, origin), coalesce(evidence_sha256, '-')
             FROM graph.statement WHERE entity_id = $1 AND retracted_at IS NULL ORDER BY 1, 2",
        )
        .bind(entity.as_str().unwrap())
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
}

/// The number X gives a post made at `at`.
fn snowflake(at: &str) -> i128 {
    let at = OffsetDateTime::parse(at, &Rfc3339).unwrap();
    (at.unix_timestamp_nanos() / 1_000_000 - 1_288_834_974_657) << 22
}

fn keys(answer: &Value) -> Vec<&str> {
    answer["copies"].as_array().unwrap().iter().map(|c| c["key"].as_str().unwrap()).collect()
}

fn copy<'a>(answer: &'a Value, key: &str) -> &'a Value {
    answer["copies"].as_array().unwrap().iter().find(|c| c["key"] == key).unwrap()
}

/// Checks an answer against the crate's part of the OpenAPI document: every field it requires, none
/// it doesn't name, and its enums.
fn conforms(name: &str, answer: &Value) {
    let document = heimdall_fusion::openapi();
    let schema = json!({"$ref": format!("#/components/schemas/{name}")});
    check(&document, &schema, answer, "answer");
}

fn check(document: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return check(document, &document["components"]["schemas"][name], value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null()).unwrap();
        return check(document, wanted, value, at);
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value}");
    }
    match schema["type"].as_str().unwrap() {
        "null" => assert!(value.is_null(), "{at}"),
        "string" => assert!(value.is_string(), "{at}: {value}"),
        "boolean" => assert!(value.is_boolean(), "{at}: {value}"),
        "array" => value.as_array().unwrap().iter().for_each(|v| check(document, &schema["items"], v, at)),
        "object" => {
            let fields = value.as_object().unwrap();
            for name in schema["required"].as_array().unwrap() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, v) in fields {
                let field = schema["properties"].get(name).unwrap_or_else(|| panic!("{at}: extra {name}"));
                check(document, field, v, &format!("{at}.{name}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}

#[tokio::test]
async fn inv010_copies_rank_by_the_earliest_verified_date() {
    let Some(mut case) = Case::new().await else { return };
    case.item("photo", "image/jpeg", Some(PICTURE), None).await;
    case.item("crop", "image/jpeg", Some(PICTURE), Some("photo")).await;
    case.item("results-page", "text/html", None, None).await;
    case.item("info", "application/json", None, None).await;

    // Found on X at two addresses of one post, whose number says when it was made.
    let early = snowflake("2026-10-03T10:00:00Z");
    let post = format!("https://twitter.com/early/status/{early}");
    case.hit("google_lens", "crop", &post, json!({"page_title": "Fire", "rank": 4})).await;
    case.hit("yandex", "photo", &format!("https://x.com/early/status/{early}/photo/1"), json!({"rank": 2}))
        .await;
    // A repost, downloaded: the platform names the account that posted it first, and when.
    let repost = format!("https://x.com/reposter/status/{}", snowflake("2026-10-05T10:00:00Z"));
    case.hit("google_lens", "photo", &repost, json!({})).await;
    case.item("video", "video/mp4", None, None).await;
    case.download(
        "video",
        &repost,
        json!({"platform": "Twitter", "timestamp": "2026-10-02T09:00:00Z",
        "uploader": "The Source", "uploader_id": "source", "uploader_url": "https://twitter.com/source"}),
    )
    .await;
    // A news page dates itself before all of them; another later.
    let news = "https://news.example/fire";
    case.hit(
        "google_lens",
        "photo",
        news,
        json!({"first_seen": "2026-10-01T00:00:00Z", "page_title": "News"}),
    )
    .await;
    case.hit("google_lens", "photo", "https://late.example/", json!({"first_seen": "2026-11-01T00:00:00Z"}))
        .await;
    // Yandex doesn't say what an exact match is: a thumbnail tells, near or far.
    for (page, thumb, phash) in [
        ("https://t.me/s/channel/5", "https://img.example/near", RECODED),
        ("https://unrelated.example/", "https://img.example/far", OTHER),
    ] {
        case.thumb(thumb, &thumb.replace("https://img.example/", "thumb-"), phash).await;
        case.hit("yandex", "photo", page, json!({"match_type": "unknown", "thumb_url": thumb})).await;
    }
    // Downloads nobody searched for: one looks the same and has only a day, one doesn't.
    case.item("lookalike", "image/jpeg", Some(RECODED), None).await;
    let day = json!({"platform": "Flickr", "upload_date": "2026-10-02", "uploader_id": "77@N00", "uploader": "Ann"});
    case.download("lookalike", "https://www.flickr.com/photos/ann/1", day.clone()).await;
    case.item("unlike", "image/jpeg", Some(OTHER), None).await;
    case.download("unlike", "https://www.flickr.com/photos/ann/2", day).await;

    let answer = case.copies("photo").await;
    let early = format!("twitter:{early}");
    let repost = keys(&answer)[0].to_owned();
    let flickr = "https://www.flickr.com/photos/ann/1";
    assert_eq!(
        keys(&answer),
        [&repost, &early, flickr, news, "https://late.example/", "telegram:channel/5"].map(str::to_owned)
    );
    assert_eq!((&answer["first"], &answer["first_account"]), (&json!(repost), &json!(repost)));

    // The platform's word on time and account comes before what the address says.
    let first = copy(&answer, &repost);
    assert_eq!(first["match"], "exact");
    assert_eq!(first["media_sha256"], "video");
    let kinds: Vec<&Value> = first["dates"].as_array().unwrap().iter().map(|d| &d["kind"]).collect();
    assert_eq!(kinds, ["platform", "post_id"]);
    assert_eq!(first["dates"][0]["evidence_sha256"], "info");
    let account = &first["account"];
    assert_eq!((&account["service"], &account["username"]), (&json!("Twitter"), &json!("source")));
    assert_eq!((&account["name"], &account["confirmed"]), (&json!("The Source"), &json!(true)));
    assert_eq!((&account["entity_id"], &account["linked"]), (&Value::Null, &json!(false)));

    let second = copy(&answer, &early);
    assert_eq!(second["engines"], json!(["google_lens", "yandex"]));
    assert_eq!((&second["title"], &second["domain"]), (&json!("Fire"), &json!("x.com")));
    assert_eq!(second["dates"].as_array().unwrap().len(), 1);
    assert_eq!(second["dates"][0]["until"], "2026-10-03T10:00:00Z");
    assert_eq!(
        (&second["account"]["username"], &second["account"]["confirmed"]),
        (&json!("early"), &json!(false))
    );
    assert_eq!(second["may_be_earlier"], false);

    // A day can lie before 09:00 on it, and a page's own date before everything verified.
    assert_eq!(copy(&answer, flickr)["may_be_earlier"], true);
    assert_eq!(copy(&answer, flickr)["match"], "looks_same");
    assert_eq!(copy(&answer, news)["dates"][0]["verified"], false);
    assert_eq!(copy(&answer, news)["may_be_earlier"], true);
    assert_eq!(copy(&answer, "https://late.example/")["may_be_earlier"], false);
    let telegram = copy(&answer, "telegram:channel/5");
    assert_eq!((&telegram["match"], &telegram["dates"]), (&json!("looks_same"), &json!([])));
    assert_eq!(telegram["thumb_url"], "https://img.example/near");

    // A crop answers for its original.
    let mut of_crop = case.copies("crop").await;
    of_crop["computed_at"] = answer["computed_at"].clone();
    assert_eq!(of_crop, answer);

    // A crawl date is verified, and the page can be older than it.
    case.hit("tineye", "photo", news, json!({"first_seen": "2026-10-04T00:00:00Z"})).await;
    let answer = case.copies("photo").await;
    let crawled = copy(&answer, news);
    assert_eq!((&crawled["dates"][0]["kind"], &crawled["dates"][0]["from"]), (&json!("crawl"), &Value::Null));
    assert_eq!(keys(&answer)[3], news);
    assert_eq!(crawled["may_be_earlier"], true);

    case.delete("photo").await;
    for sha in ["photo", "crop", "nope", "info"] {
        let (status, problem) = case.send("GET", &format!("/api/cases/c1/copies/{sha}"), None).await;
        assert_eq!(
            (status, &problem["detail"]),
            (404, &json!("no such image or video in this case")),
            "{sha}"
        );
    }
    case.test.drop().await;
}

#[tokio::test]
async fn inv010_the_first_account_is_linked_to_the_media_with_its_evidence() {
    let Some(mut case) = Case::new().await else { return };
    case.item("video", "video/mp4", None, None).await;
    case.item("results-page", "text/html", None, None).await;
    case.item("info", "application/json", None, None).await;
    case.item("frame", "image/jpeg", Some(PICTURE), Some("video")).await;
    let item = json!({"platform": "TikTok", "timestamp": "2026-10-02T09:00:00Z", "uploader": "source",
                      "channel": "The Source", "uploader_id": "123"});
    let id = snowflake("2026-10-05T10:00:00Z");
    case.download("video", "https://www.tiktok.com/@source/video/7253412088251534594", item).await;
    case.hit("google_lens", "frame", &format!("https://x.com/late/status/{id}"), json!({})).await;
    case.hit("google_lens", "frame", "https://news.example/fire", json!({})).await;

    let answer = case.copies("video").await;
    let tiktok = "tiktok:7253412088251534594";
    let late = format!("twitter:{id}");
    assert_eq!(keys(&answer), [tiktok, &late, "https://news.example/fire"]);
    assert_eq!(
        (&answer["first_account"], &copy(&answer, tiktok)["match"]),
        (&json!(tiktok), &json!("same_file"))
    );

    let uri = "/api/cases/c1/copies/frame/account";
    let (status, linked) = case.send("POST", uri, Some(json!({"key": tiktok}))).await;
    assert_eq!(status, 200, "{linked}");
    conforms("AccountLinkOut", &linked);
    assert_eq!((&linked["created"], &linked["caption"]), (&json!(true), &json!("source")));
    let row = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    assert_eq!(
        case.stated(&linked["account_id"]).await,
        [
            row("name=The Source", "media_ingest", "info"),
            row("service=TikTok", "media_ingest", "info"),
            row("sourceUrl=https://www.tiktok.com/@source", "media_ingest", "info"),
            row("username=source", "media_ingest", "info"),
        ]
    );
    let media: Vec<String> = case.stated(&linked["media_id"]).await.into_iter().map(|s| s.0).collect();
    assert_eq!(media, ["contentHash=video", "fileName=video.bin", "mimeType=video/mp4"]);
    let link = case.stated(&linked["link_id"]).await;
    assert!(link.iter().all(|s| s.1 == "media_ingest" && s.2 == "info"), "{link:?}");
    let link: Vec<&str> = link.iter().map(|s| s.0.as_str()).collect();
    assert!(link.contains(&"role=posted"), "{link:?}");
    assert!(link.iter().any(|s| s.starts_with("date=")), "{link:?}");
    assert!(link.contains(&"sourceUrl=https://www.tiktok.com/@source/video/7253412088251534594"), "{link:?}");

    // Again, and it is one link; the finder shows it as done.
    let (_, again) = case.send("POST", uri, Some(json!({"key": tiktok}))).await;
    assert_eq!((&again["created"], &again["link_id"]), (&json!(false), &linked["link_id"]));
    let answer = case.copies("video").await;
    let account = &copy(&answer, tiktok)["account"];
    assert_eq!((&account["entity_id"], &account["linked"]), (&linked["account_id"], &json!(true)));
    assert_eq!(copy(&answer, &late)["account"]["linked"], false);

    // An account known only from the address, whose results page is gone.
    case.delete("results-page").await;
    let (status, other) = case.send("POST", uri, Some(json!({"key": late}))).await;
    assert_eq!(status, 200, "{other}");
    assert_eq!(other["media_id"], linked["media_id"]);
    let stated = case.stated(&other["account_id"]).await;
    assert!(stated.iter().all(|s| s.1 == "revimg_google_lens" && s.2 == "-"), "{stated:?}");
    let answer = case.copies("video").await;
    assert_eq!(copy(&answer, &late)["dates"][0]["evidence_deleted"], true);

    for (key, status, detail) in [
        ("https://news.example/fire", 422, "nothing says who posted this copy"),
        ("https://nowhere.example/", 404, "no such copy of this image or video"),
    ] {
        let (got, problem) = case.send("POST", uri, Some(json!({"key": key}))).await;
        assert_eq!((got, &problem["detail"]), (status, &json!(detail)));
    }
    assert_eq!(case.send("POST", uri, Some(json!({}))).await.0, 422);
    case.test.drop().await;
}

#[tokio::test]
async fn inv010_videos_are_copies_when_half_their_keyframes_agree() {
    let Some(mut case) = Case::new().await else { return };
    let scene = |n: u32| PICTURE.rotate_left(n * 7);
    // A black frame looks like every other one, and tells nothing.
    let black = 0;
    let videos: [(&str, &[u64]); 5] = [
        ("video", &[scene(0), scene(1), scene(2), black]),
        ("cut", &[scene(1), scene(2) ^ 0b11, black]),
        ("one-shared", &[scene(1), OTHER.rotate_left(3), black]),
        ("only-black", &[black]),
        ("no-frames", &[]),
    ];
    for (name, frames) in videos {
        case.item(name, "video/mp4", None, None).await;
        for (n, phash) in frames.iter().enumerate() {
            case.item(&format!("{name}-{n}"), "image/jpeg", Some(*phash), Some(name)).await;
        }
        let item = json!({"platform": "Youtube", "timestamp": "2026-10-02T09:00:00Z", "uploader_id": "@Ann"});
        case.download(name, &format!("https://www.youtube.com/watch?v={name}"), item).await;
    }
    let answer = case.copies("video").await;
    let mut found = keys(&answer);
    found.sort_unstable();
    assert_eq!(found, ["https://www.youtube.com/watch?v=cut", "https://www.youtube.com/watch?v=video"]);
    // The file's own page first among equals.
    assert_eq!(answer["first"], "https://www.youtube.com/watch?v=video");
    assert_eq!(answer["copies"][0]["account"]["username"], "Ann");
    case.test.drop().await;
}
