//! MV-018 on a real database: which rows of a case become claims, about which media item, and what
//! the route answers. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const VIDEO: &str = "video";
const KEYFRAME: &str = "keyframe";
const PHOTO: &str = "photo";
const THUMB: &str = "thumb";
const SCREENSHOT: &str = "screenshot";
const GONE: &str = "gone";

#[derive(Clone)]
struct State(Database);

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.0.clone()
    }
}

struct Seed {
    pool: PgPool,
    results: u32,
}

impl Seed {
    async fn case(&self, id: &str) {
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Harbour fire')"#)
            .bind(id)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// `derived_from` names the original, `run` the run that saved it.
    async fn item(
        &self,
        sha: &str,
        mime: &str,
        at: &str,
        origin: &str,
        run: Option<&str>,
        parent: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin,
                                        adapter, run_id, derived_from_sha256)
             VALUES ($1, 'c1', 1, $2, $1 || '.bin', $3::text::timestamptz, $4,
                     (SELECT adapter FROM jobs.adapter_run WHERE id = $5), $5, $6)",
        )
        .bind(sha)
        .bind(mime)
        .bind(at)
        .bind(origin)
        .bind(run)
        .bind(parent)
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

    /// A run `id` of `adapter`, in a job of its own (`j-<id>`).
    async fn run(&self, id: &str, adapter: &str, investigation: Option<&str>, input: Value) {
        sqlx::query(
            "INSERT INTO jobs.job (id, case_id, input, investigation_id) VALUES ('j-' || $1, 'c1', '{}', $2)",
        )
        .bind(id)
        .bind(investigation)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, status, queue)
             VALUES ($1, 'j-' || $1, $2, '1', 'h', $3, 'succeeded', 'http')",
        )
        .bind(id)
        .bind(adapter)
        .bind(input)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Results get ids in the order they are stored, as the real ones do.
    async fn result(&mut self, run: &str, kind: &str, payload: Value) -> String {
        self.results += 1;
        let id = format!("r{:03}", self.results);
        sqlx::query("INSERT INTO jobs.run_result (id, run_id, kind, payload) VALUES ($1, $2, $3, $4)")
            .bind(&id)
            .bind(run)
            .bind(kind)
            .bind(payload)
            .execute(&self.pool)
            .await
            .unwrap();
        id
    }

    async fn investigation(&self, id: &str, subject: &str, kind: &str) {
        sqlx::query(
            "INSERT INTO geoint.investigation (id, case_id, subject_sha256, subject_kind, budget)
             VALUES ($1, 'c1', $2, $3, '{}')",
        )
        .bind(id)
        .bind(subject)
        .bind(kind)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn clue(&self, id: &str, investigation: &str, status: &str, constraints: Value) {
        sqlx::query(
            "INSERT INTO geoint.clue (id, investigation_id, type, summary, origin, status, constraints)
             VALUES ($1, $2, 'event_banner', 'A dated banner', 'operator', $3, $4)",
        )
        .bind(id)
        .bind(investigation)
        .bind(status)
        .bind(constraints)
        .execute(&self.pool)
        .await
        .unwrap();
    }
}

fn hit(frame: &str, page: &str, match_type: &str, first_seen: Option<&str>) -> Value {
    json!({
        "engine": "tineye", "frame_sha256": frame, "rank": 1, "page_url": page, "canonical_url": page,
        "page_title": "Harbour fire", "match_type": match_type, "first_seen": first_seen,
        "extra": {"evidence_sha256": "page"},
    })
}

async fn get(db: Database, uri: &str) -> (u16, Value) {
    let app: Router = Router::new().nest("/api", heimdall_timeline::router()).with_state(State(db));
    let response = app.oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

fn item<'a>(answer: &'a Value, sha: &str) -> &'a Value {
    answer["items"].as_array().unwrap().iter().find(|i| i["sha256"] == sha).unwrap()
}

fn claims<'a>(item: &'a Value, kind: &str) -> Vec<&'a Value> {
    item["claims"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).collect()
}

/// Checks `value` against a schema of the document: every required key, no key it doesn't name, and
/// the types and enums it uses.
fn check(document: &Value, schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return check(document, &document["components"]["schemas"][name], value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null());
        return check(document, wanted.unwrap_or_else(|| panic!("{at}: {value}")), value, at);
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value} isn't one of {values:?}");
    }
    match schema["type"].as_str().unwrap_or_else(|| panic!("{at}: a schema without a type")) {
        "null" => assert!(value.is_null(), "{at}"),
        "string" => assert!(value.is_string(), "{at}: {value}"),
        "boolean" => assert!(value.is_boolean(), "{at}: {value}"),
        "array" => {
            for (n, v) in value.as_array().unwrap().iter().enumerate() {
                check(document, &schema["items"], v, &format!("{at}[{n}]"));
            }
        }
        "object" => {
            let fields = value.as_object().unwrap();
            for name in schema["required"].as_array().unwrap() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, v) in fields {
                let field = schema["properties"]
                    .get(name)
                    .unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check(document, field, v, &format!("{at}.{name}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}

#[tokio::test]
async fn mv018_every_time_claim_of_the_case_is_on_its_media_item() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut seed = Seed { pool: db.pool().clone(), results: 0 };
    seed.case("c1").await;

    // A downloaded video, its keyframe and platform thumbnail, an uploaded photo, a page screenshot
    // and a photo that was deleted.
    seed.run("ingest", "media_ingest", None, json!({})).await;
    seed.run("thumbs", "media_thumbs", None, json!({})).await;
    seed.item(VIDEO, "video/mp4", "2026-10-05T08:00:00Z", "download", Some("ingest"), None).await;
    seed.item("infojson", "application/json", "2026-10-05T08:00:00Z", "download", Some("ingest"), None).await;
    seed.item(KEYFRAME, "image/jpeg", "2026-10-05T08:01:00Z", "derived", None, Some(VIDEO)).await;
    seed.item(THUMB, "image/jpeg", "2026-10-05T08:01:00Z", "download", Some("thumbs"), None).await;
    seed.item(PHOTO, "image/jpeg", "2026-09-01T12:00:00Z", "upload", None, None).await;
    seed.item("exif", "application/json", "2026-09-01T12:01:00Z", "derived", None, None).await;
    seed.item(SCREENSHOT, "image/png", "2026-10-06T00:00:00Z", "capture", None, None).await;
    seed.item(GONE, "image/jpeg", "2026-08-01T12:00:00Z", "upload", None, None).await;
    seed.item("page", "text/html", "2026-10-05T09:00:00Z", "capture", None, None).await;

    // The same page downloaded twice: one upload claim, from the newer result.
    let post = |views: i64| {
        json!({"platform": "Twitter", "timestamp": "2026-10-03T10:00:00Z", "webpage_url": "https://x.com/a/1",
               "media_sha256": VIDEO, "metadata_sha256": "infojson", "views": views})
    };
    seed.result("ingest", "MediaItem", post(1)).await;
    let newest_post = seed.result("ingest", "MediaItem", post(2)).await;

    // Metadata of the photo (its dump was deleted since) and of the keyframe, which doesn't count.
    seed.run("meta", "media_metadata", None, json!({})).await;
    let tag = "ExifIFD:DateTimeOriginal";
    for sha in [PHOTO, KEYFRAME] {
        let stamp = json!({"tag": tag, "role": "created", "raw": "x", "iso": "2026-08-30T15:00:00+00:00", "zone": "explicit"});
        let payload = json!({"media_sha256": sha, "timestamps": [stamp], "created": {"tag": tag},
                             "evidence": {"exiftool": "exif", "ffprobe": null}});
        seed.result("meta", "MediaMetadata", payload).await;
    }
    seed.delete("exif").await;
    seed.delete(GONE).await;

    // Reverse search of the keyframe: a page found twice, one that only looks alike, one undated.
    seed.run("search", "revimg_tineye", None, json!({})).await;
    let page = "https://example.org/fire";
    seed.result("search", "RevImgHit", hit(KEYFRAME, page, "exact", Some("2026-10-02T00:00:00Z"))).await;
    let earlier =
        seed.result("search", "RevImgHit", hit(KEYFRAME, page, "exact", Some("2026-10-01T20:00:00Z"))).await;
    let alike = hit(KEYFRAME, "https://example.org/alike", "visually_similar", Some("2020-01-01T00:00:00Z"));
    seed.result("search", "RevImgHit", alike).await;
    seed.result("search", "RevImgHit", hit(KEYFRAME, "https://example.org/undated", "exact", None)).await;
    seed.result("search", "RevImgHit", json!({"engine": "broken"})).await;

    // The geolocation of the keyframe: a confirmed place, a sun check there and one far away, the same
    // check outside any investigation, clues, and a street view.
    seed.investigation("inv", KEYFRAME, "frame").await;
    seed.investigation("inv-shot", SCREENSHOT, "image").await;
    sqlx::query(
        "INSERT INTO geoint.candidate (id, investigation_id, geom, status, origin)
         VALUES ('cand', 'inv', ST_SetSRID(ST_MakePoint(4.40, 51.90), 4326), 'confirmed', 'operator')",
    )
    .execute(&seed.pool)
    .await
    .unwrap();
    let ask = |lat: f64| {
        json!({"mode": "times", "latitude": lat, "longitude": 4.41,
               "time_from": "2026-09-30T00:00:00Z", "time_to": "2026-10-03T00:00:00Z"})
    };
    let sun = json!({"mode": "times", "windows_total": 1,
                     "windows": [{"time_from": "2026-10-01T09:00:00Z", "time_to": "2026-10-01T09:20:00Z"}]});
    for (run, investigation, lat) in
        [("sun", Some("inv"), 51.91), ("sun-far", Some("inv"), 40.0), ("sun-loose", None, 51.91)]
    {
        seed.run(run, "geo_suncalc", investigation, ask(lat)).await;
        seed.result(run, "SunResult", sun.clone()).await;
    }
    let range =
        json!([{"kind": "time_range", "value": {"earliest": "2026-09-20T00:00:00Z", "latest": null}}]);
    seed.clue("banner", "inv", "accepted", range.clone()).await;
    seed.clue("refused", "inv", "rejected", range).await;
    seed.run("street", "geo_streetview", Some("inv"), json!({})).await;
    let view = json!({"pano_id": "p", "capture_date": "2024-06", "source": "google", "contributed": false});
    seed.result("street", "StreetView", view.clone()).await;
    seed.result("street", "StreetView", view).await;

    let (status, answer) = get(db.clone(), "/api/cases/c1/timeline").await;
    assert_eq!(status, 200, "{answer}");

    // Originals and what was investigated, by best estimate; the keyframe, thumbnail and deleted
    // photo are not items of their own.
    let order: Vec<&str> =
        answer["items"].as_array().unwrap().iter().map(|i| i["sha256"].as_str().unwrap()).collect();
    assert_eq!(order, [PHOTO, VIDEO, SCREENSHOT]);

    let video = item(&answer, VIDEO);
    assert_eq!(video["media_kind"], "video");
    assert_eq!(video["name"], "video.bin");
    let upload = claims(video, "upload");
    assert_eq!(upload.len(), 1);
    assert_eq!(upload[0]["id"], format!("upload:{newest_post}"));
    assert_eq!(upload[0]["evidence_sha256"], "infojson");
    assert_eq!(upload[0]["job_id"], "j-ingest");
    assert_eq!(upload[0]["trust"], "medium");
    let seen = claims(video, "first_seen");
    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert_eq!(seen[0]["id"], format!("first_seen:{earlier}"));
    assert_eq!(seen[0]["evidence_sha256"], "page");
    assert_eq!(claims(video, "file_metadata").len(), 0);
    let checks = claims(video, "sun_window");
    let trust: Vec<_> =
        checks.iter().map(|c| (c["job_id"].as_str().unwrap(), c["trust"].as_str().unwrap())).collect();
    assert_eq!(trust, [("j-sun", "medium"), ("j-sun-far", "low")]);
    let clue = claims(video, "scene_clue");
    assert_eq!(clue.len(), 1);
    assert_eq!((&clue[0]["clue_id"], &clue[0]["investigation_id"]), (&json!("banner"), &json!("inv")));
    assert_eq!(claims(video, "imagery").len(), 1);
    assert_eq!(claims(video, "capture").len(), 1);

    // The clue starts the range, the crawl date ends it, and the sun check leaves only its window in
    // the days it searched: 20 to 29 September, or 1 October around 09:00 to 09:20.
    let best = &video["best"];
    assert_eq!(best["earliest"], "2026-09-20T00:00:00Z");
    assert_eq!(best["latest"], "2026-10-01T09:21:00Z");
    assert_eq!(best["windows"].as_array().unwrap().len(), 2, "{best}");
    // Both sun checks agree, and the one of low trust adds nothing the other didn't say.
    assert_eq!(video["firm"]["latest"], best["latest"]);

    // A claim outlives its evidence and says so.
    let photo = item(&answer, PHOTO);
    let exif = claims(photo, "file_metadata");
    assert_eq!(exif.len(), 1);
    assert_eq!((&exif[0]["evidence_sha256"], &exif[0]["evidence_deleted"]), (&Value::Null, &json!(true)));
    assert_eq!(photo["best"]["latest"], "2026-08-30T15:05:00Z");
    assert_eq!(photo["firm"]["latest"], "2026-09-01T12:00:00Z");

    // Investigated without any claim but its own capture.
    assert_eq!(item(&answer, SCREENSHOT)["claims"].as_array().unwrap().len(), 1);

    let document = heimdall_timeline::routes::openapi();
    let schema = json!({"$ref": "#/components/schemas/TimelineOut"});
    check(&document, &schema, &answer, "answer");
}

#[tokio::test]
async fn mv018_an_empty_case_has_an_empty_timeline_and_an_unknown_one_is_404() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    Seed { pool: db.pool().clone(), results: 0 }.case("c1").await;
    let (status, answer) = get(db.clone(), "/api/cases/c1/timeline").await;
    assert_eq!((status, &answer["items"], &answer["case_id"]), (200, &json!([]), &json!("c1")));
    let (status, problem) = get(db, "/api/cases/nope/timeline").await;
    assert_eq!((status, &problem["detail"]), (404, &json!("case not found")));
}
